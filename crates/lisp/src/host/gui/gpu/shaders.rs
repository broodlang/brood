//! The WGSL sources of every GPU pipeline: the solid and textured quads, subpixel (LCD)
//! text, the lights, the passes over a whole texture, and the particles' compute step and
//! quads. Strings only; `pipelines.rs` and `effects.rs` compile them.

/// Both pipelines. A quad is four vertices of a triangle strip generated from the vertex
/// index (no vertex buffer): `corner` is (0,0) (1,0) (0,1) (1,1), and every per-quad
/// value rides in the instance buffer. Pixel coordinates, top-left origin, mapped to NDC
/// through the viewport uniform — the CPU painter's coordinate contract. A quad turns
/// about its own centre by `rot` radians (clockwise on screen, since y points down).
/// Every quad carries a clip rect `[x0 y0 x1 y1]` the fragment stage discards outside
/// of — how a cell region's band and a scroll region's grid-top clip are honoured.
pub(super) const SHADER_SRC: &str = r#"
// `text.x` is 1/γ for the text contrast lift (`gui-text-contrast!`, ADR-337); 1.0 is none.
struct Viewport { size: vec2<f32>, text: vec2<f32> };
@group(0) @binding(0) var<uniform> viewport: Viewport;

fn corner(vi: u32) -> vec2<f32> {
    return vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
}

// The screen position of a quad corner: the corner's offset from the quad's centre,
// rotated, plus the centre.
fn place(rect: vec4<f32>, c: vec2<f32>, rot: f32) -> vec2<f32> {
    let centre = rect.xy + rect.zw * 0.5;
    let offset = (c - vec2<f32>(0.5, 0.5)) * rect.zw;
    let s = sin(rot);
    let co = cos(rot);
    return centre + vec2<f32>(offset.x * co - offset.y * s, offset.x * s + offset.y * co);
}

fn to_ndc(px: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(px.x / viewport.size.x * 2.0 - 1.0,
                     1.0 - px.y / viewport.size.y * 2.0, 0.0, 1.0);
}

fn clipped(pos: vec2<f32>, clip: vec4<f32>) -> bool {
    return pos.x < clip.x || pos.y < clip.y || pos.x >= clip.z || pos.y >= clip.w;
}

// --- solid quads -------------------------------------------------------------------

struct SolidInst {
    @location(0) rect: vec4<f32>,   // x, y, w, h in pixels
    @location(1) color: vec4<f32>,  // straight rgba, 0..1
    @location(2) rot: f32,          // radians about the centre
    @location(3) radius: f32,       // corner radius in pixels (with `aa`)
    @location(4) aa: f32,           // 1 = SDF edge (rounded / fractional), 0 = plain fill
    @location(5) clip: vec4<f32>,   // x0, y0, x1, y1 in pixels
};
struct SolidOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) local: vec2<f32>,  // the fragment's offset from the quad's top-left, px
    @location(2) @interpolate(flat) half: vec2<f32>,
    @location(3) @interpolate(flat) radius: f32,
    @location(4) @interpolate(flat) aa: f32,
    @location(5) @interpolate(flat) clip: vec4<f32>,
};

@vertex
fn vs_solid(@builtin(vertex_index) vi: u32, inst: SolidInst) -> SolidOut {
    var out: SolidOut;
    let c = corner(vi);
    out.pos = to_ndc(place(inst.rect, c, inst.rot));
    out.color = inst.color;
    out.local = c * inst.rect.zw;
    out.half = inst.rect.zw * 0.5;
    out.radius = inst.radius;
    out.aa = inst.aa;
    out.clip = inst.clip;
    return out;
}

// How much of the pixel a solid quad covers: 0 outside its clip, 1 for a plain fill,
// the SDF ramp for a rounded or fractional one.
fn solid_coverage(in: SolidOut) -> f32 {
    if (clipped(in.pos.xy, in.clip)) {
        return 0.0;
    }
    if (in.aa == 0.0) {
        return 1.0;
    }
    // The rounded-box signed distance from the pixel centre to the rect's rounded core
    // (the rect inset by the radius), as `fill_rrect` computes it: a 1 px coverage ramp
    // at the edge, so corners and fractional edges read smooth.
    let p = in.local - in.half;
    let r = min(in.radius, min(in.half.x, in.half.y));
    let q = abs(p) - (in.half - vec2<f32>(r, r));
    let d = length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
    // An outline (`aa` 1 + its width, ADR-832): only the band `width` wide inside the edge,
    // its distance |d + width/2| − width/2, with the same 1 px ramp on both of its sides.
    if (in.aa > 1.0) {
        let width = in.aa - 1.0;
        let band = abs(d + 0.5 * width) - 0.5 * width;
        return clamp(0.5 - band, 0.0, 1.0);
    }
    return clamp(0.5 - d, 0.0, 1.0);
}

// sRGB-encoded 0..1 -> linear light, the exact curve the CPU painter's table holds.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// Into an encoded (non-sRGB) target: the blend happens on the encoded values.
@fragment
fn fs_solid(in: SolidOut) -> @location(0) vec4<f32> {
    let coverage = solid_coverage(in);
    if (coverage <= 0.0) {
        discard;
    }
    return vec4<f32>(in.color.rgb, in.color.a * coverage);
}

// Into an sRGB view of the same frame: the colour is decoded here, the hardware blends
// in linear light and encodes on write — the CPU painter's `blend`, which is right for
// translucent geometry (a cursor wash), as ADR-358 says text is not.
@fragment
fn fs_solid_linear(in: SolidOut) -> @location(0) vec4<f32> {
    let coverage = solid_coverage(in);
    if (coverage <= 0.0) {
        discard;
    }
    return vec4<f32>(srgb_to_linear(in.color.rgb), in.color.a * coverage);
}

// --- textured quads ------------------------------------------------------------------

struct TexInst {
    @location(0) rect: vec4<f32>,   // x, y, w, h in pixels
    @location(1) uv: vec4<f32>,     // u0, v0, du, dv in texture space (a negative extent mirrors)
    @location(2) tint: vec4<f32>,   // straight rgba, 0..1
    @location(3) mode: u32,         // 0 = colour, 1 = coverage mask recoloured with tint,
                                    // 2 = a mask whose coverage takes the contrast lift,
                                    // 3 / 4 = the same per colour channel (LCD, `fs_tex_lcd`),
                                    // 5 = colour premultiplied (a smooth texture, ADR-783)
    @location(4) rot: f32,          // radians about the centre
    @location(5) clip: vec4<f32>,   // x0, y0, x1, y1 in pixels
    @location(6) ground: f32,       // a glyph's ground's linear luminance (`text_alpha`)
};
struct TexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) @interpolate(flat) mode: u32,
    @location(3) @interpolate(flat) clip: vec4<f32>,
    @location(4) @interpolate(flat) ground: f32,
};

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

@vertex
fn vs_tex(@builtin(vertex_index) vi: u32, inst: TexInst) -> TexOut {
    var out: TexOut;
    let c = corner(vi);
    out.pos = to_ndc(place(inst.rect, c, inst.rot));
    out.uv = inst.uv.xy + c * inst.uv.zw;
    out.tint = inst.tint;
    out.mode = inst.mode;
    out.clip = inst.clip;
    out.ground = inst.ground;
    return out;
}

@fragment
fn fs_tex(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    let t = textureSample(tex, samp, in.uv);
    // The encoded target, where the surface has no sRGB view (else text is drawn by
    // `fs_tex_linear`, ADR-611): the blend unit lerps the bytes as given, which has the
    // weight `TextInk` corrects to, without its linear-light hue.
    // An LCD mask (3 / 4) reaches this pipeline only if no LCD one was made; its alpha is
    // the greatest of its channels' coverage, so it draws as grey text.
    if (in.mode == 1u || in.mode == 3u) {
        return vec4<f32>(in.tint.rgb, t.a * in.tint.a);
    }
    // The lift (ADR-337): `cov^(1/γ)`, decided per glyph where the CPU decides per
    // pixel (`mode` 2 is set only for text lighter than the ground it is drawn on).
    if (in.mode == 2u || in.mode == 4u) {
        return vec4<f32>(in.tint.rgb, pow(t.a, viewport.text.x) * in.tint.a);
    }
    if (in.mode == 5u) {
        return straight(t) * in.tint;
    }
    return t * in.tint;
}

// A smooth texture's texel (ADR-783): kept premultiplied, so the linear sampler has mixed
// colour weighted by coverage — a transparent neighbour fades an edge without darkening it.
// Back to straight alpha for the pipeline's blend, which multiplies by alpha again: the
// premultiplied blend `src + dst·(1 − a)`, in the same pipeline as every other sprite.
fn straight(texel: vec4<f32>) -> vec4<f32> {
    if (texel.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(min(texel.rgb / texel.a, vec3<f32>(1.0)), texel.a);
}

// Subpixel (LCD) text on an adapter WITHOUT dual-source blending: the same quads drawn three
// times, each pass writing one colour channel (`ColorWrites::RED` / `GREEN` / `BLUE`) with that
// channel's coverage as its alpha — so plain alpha blending gives `fg·cov + dst·(1 − cov)` per
// channel, over whatever is underneath. Mode 4 takes the lift per channel, as `fs_tex_lcd`.
fn lcd_coverage(in: TexOut) -> vec3<f32> {
    let cov = textureSample(tex, samp, in.uv).rgb;
    if (in.mode == 4u) {
        return pow(cov, vec3<f32>(viewport.text.x));
    }
    return cov;
}

@fragment
fn fs_tex_lcd_red(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(in.tint.rgb, lcd_coverage(in).r * in.tint.a);
}

@fragment
fn fs_tex_lcd_green(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(in.tint.rgb, lcd_coverage(in).g * in.tint.a);
}

@fragment
fn fs_tex_lcd_blue(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(in.tint.rgb, lcd_coverage(in).b * in.tint.a);
}

// --- text in linear light (ADR-611): the CPU painter's `TextInk`, into the sRGB view ----

fn srgb_encode1(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    return select(1.055 * pow(x, 1.0 / 2.4) - 0.055, x * 12.92, x <= 0.0031308);
}

fn srgb_decode1(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    return select(pow((x + 0.055) / 1.055, 2.4), x / 12.92, x <= 0.04045);
}

fn luminance(linear: vec3<f32>) -> f32 {
    return dot(linear, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// ink.rs `text_alpha`: the linear-light alpha whose result has the luminance an encoded
// lerp at `cov` would — hue mixed in linear light, weight the encoded blend's.
fn text_alpha(cov: f32, fg: f32, bg: f32) -> f32 {
    if (abs(fg - bg) <= 0.001) {
        return cov;
    }
    let blended = srgb_decode1(srgb_encode1(fg) * cov + srgb_encode1(bg) * (1.0 - cov));
    return clamp((blended - bg) / (fg - bg), 0.0, 1.0);
}

// A glyph's coverage, lifted (`cov^(1/γ)`) for text lighter than its ground (mode 2 / 4).
fn lifted(cov: vec3<f32>, mode: u32) -> vec3<f32> {
    if (mode == 2u || mode == 4u) {
        return pow(cov, vec3<f32>(viewport.text.x));
    }
    return cov;
}

fn text_alpha3(cov: vec3<f32>, fg: f32, bg: f32) -> vec3<f32> {
    return vec3<f32>(text_alpha(cov.r, fg, bg), text_alpha(cov.g, fg, bg), text_alpha(cov.b, fg, bg));
}

@fragment
fn fs_tex_linear(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    let t = textureSample(tex, samp, in.uv);
    if (in.mode == 0u || in.mode == 5u) {
        let c = select(t, straight(t), in.mode == 5u) * in.tint;
        return vec4<f32>(srgb_to_linear(c.rgb), c.a);
    }
    // a grey mask, or an LCD one drawn grey (its alpha is its greatest channel)
    let fg = srgb_to_linear(in.tint.rgb);
    let cov = lifted(vec3<f32>(t.a), in.mode).x;
    return vec4<f32>(fg, text_alpha(cov, luminance(fg), in.ground) * in.tint.a);
}

fn lcd_alpha_linear(in: TexOut) -> vec3<f32> {
    let fg = srgb_to_linear(in.tint.rgb);
    let cov = lifted(textureSample(tex, samp, in.uv).rgb, in.mode);
    return text_alpha3(cov, luminance(fg), in.ground);
}

@fragment
fn fs_tex_lcd_red_linear(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(srgb_to_linear(in.tint.rgb), lcd_alpha_linear(in).r * in.tint.a);
}

@fragment
fn fs_tex_lcd_green_linear(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(srgb_to_linear(in.tint.rgb), lcd_alpha_linear(in).g * in.tint.a);
}

@fragment
fn fs_tex_lcd_blue_linear(in: TexOut) -> @location(0) vec4<f32> {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    return vec4<f32>(srgb_to_linear(in.tint.rgb), lcd_alpha_linear(in).b * in.tint.a);
}
"#;

/// Subpixel (LCD) text: [`SHADER_SRC`] plus a fragment entry with two outputs, blended as
/// `colour·coverage + dst·(1 − coverage)` PER CHANNEL (`BlendFactor::Src1`) — which a single
/// output cannot say, since its one alpha weighs all three channels alike. Compiled only on
/// an adapter with `DUAL_SOURCE_BLENDING` ([`lcd_shader_source`] puts the `enable` first).
/// The atlas texel's R, G and B are each channel's coverage, already in the subpixel order
/// the rasteriser was asked for; the lift (mode 4) is taken per channel, as the CPU's
/// `blend_text_rgb` does.
pub(super) const LCD_SRC: &str = r#"
struct LcdOut {
    @location(0) @blend_src(0) colour: vec4<f32>,
    @location(0) @blend_src(1) coverage: vec4<f32>,
};

@fragment
fn fs_tex_lcd(in: TexOut) -> LcdOut {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    let t = textureSample(tex, samp, in.uv);
    var cov = t.rgb;
    if (in.mode == 4u) {
        cov = pow(cov, vec3<f32>(viewport.text.x));
    }
    var out: LcdOut;
    let alpha = max(cov.r, max(cov.g, cov.b)) * in.tint.a;
    out.colour = vec4<f32>(in.tint.rgb, alpha);
    out.coverage = vec4<f32>(cov * in.tint.a, alpha);
    return out;
}

// Into the sRGB view (ADR-611): each channel's alpha corrected as `fs_tex_linear`'s is.
@fragment
fn fs_tex_lcd_linear(in: TexOut) -> LcdOut {
    if (clipped(in.pos.xy, in.clip)) {
        discard;
    }
    let cov = lcd_alpha_linear(in);
    var out: LcdOut;
    let alpha = max(cov.r, max(cov.g, cov.b)) * in.tint.a;
    out.colour = vec4<f32>(srgb_to_linear(in.tint.rgb), alpha);
    out.coverage = vec4<f32>(cov * in.tint.a, alpha);
    return out;
}
"#;

/// The WGSL of the LCD text pipeline: the `enable` directive has to come before any
/// declaration, so it heads the shared source rather than living in [`LCD_SRC`].
pub(super) fn lcd_shader_source() -> String {
    format!("enable dual_source_blending;\n{SHADER_SRC}{LCD_SRC}")
}

/// The effects' shaders (`effects.rs` holds the CPU painter's copy of every formula in
/// them): lights drawn additively into a light map, here; the passes over a whole
/// texture (`POST_SRC`); and the particles — a compute shader that spawns and steps them
/// (`PARTICLES_SRC`) and the instanced quads that draw them straight out of the same
/// buffer (`PARTICLE_DRAW_SRC`).
pub(super) const LIGHT_SRC: &str = r#"
struct Viewport { size: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> viewport: Viewport;

fn corner(vi: u32) -> vec2<f32> {
    return vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
}

fn to_ndc(px: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(px.x / viewport.size.x * 2.0 - 1.0,
                     1.0 - px.y / viewport.size.y * 2.0, 0.0, 1.0);
}

// --- lights: a quad per light, its falloff added into the light map --------------------

struct LightInst {
    @location(0) at: vec4<f32>,     // x, y, radius, intensity
    @location(1) color: vec4<f32>,  // rgb 0..1
};
struct LightOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,  // -1..1 across the light's square
    @location(1) color: vec3<f32>,
};

@vertex
fn vs_light(@builtin(vertex_index) vi: u32, inst: LightInst) -> LightOut {
    var out: LightOut;
    let c = corner(vi);
    let r = inst.at.z;
    out.pos = to_ndc(inst.at.xy - vec2<f32>(r, r) + c * 2.0 * r);
    out.local = c * 2.0 - 1.0;
    out.color = inst.color.rgb * inst.at.w;
    return out;
}

// effects.rs `light_falloff`
@fragment
fn fs_light(in: LightOut) -> @location(0) vec4<f32> {
    let d = length(in.local);
    if (d >= 1.0) {
        discard;
    }
    let k = 1.0 - d * d;
    return vec4<f32>(in.color * k * k, 1.0);
}

"#;

/// The passes over a whole texture: the light map multiplied onto the scene, bloom's bright
/// pass and blur, and the final composite with the CRT.
pub(super) const POST_SRC: &str = r#"
// --- passes over a whole texture -----------------------------------------------------

struct Post {
    threshold: f32, knee: f32, bloom: f32, curvature: f32,
    scanlines: f32, vignette: f32, step: vec2<f32>,
    sigma: f32, taps: f32, _pad: vec2<f32>,
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var glow: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
@group(0) @binding(3) var<uniform> post: Post;

struct FullOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// One triangle that covers the target; uv 0..1 from the top-left.
@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> FullOut {
    var out: FullOut;
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    out.uv = uv;
    out.pos = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return out;
}

// The light map, blended as source × destination onto the scene.
@fragment
fn fs_multiply(in: FullOut) -> @location(0) vec4<f32> {
    return vec4<f32>(min(textureSample(source, smooth_sampler, in.uv).rgb, vec3<f32>(1.0)), 1.0);
}

// effects.rs `apply_bloom`'s bright pass: the light above the threshold, soft-kneed.
@fragment
fn fs_bright(in: FullOut) -> @location(0) vec4<f32> {
    let c = textureSample(source, smooth_sampler, in.uv).rgb;
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let k = clamp((luma - post.threshold) / post.knee, 0.0, 1.0);
    return vec4<f32>(c * k, 1.0);
}

// One axis of a gaussian blur, `post.step` apart (a texel along x, then along y).
@fragment
fn fs_blur(in: FullOut) -> @location(0) vec4<f32> {
    var sum = textureSample(source, smooth_sampler, in.uv).rgb;
    var weight = 1.0;
    let taps = i32(post.taps);
    for (var i = 1; i <= taps; i = i + 1) {
        let w = exp(-f32(i * i) / (2.0 * post.sigma * post.sigma));
        let off = post.step * f32(i);
        sum = sum + (textureSample(source, smooth_sampler, in.uv + off).rgb
                   + textureSample(source, smooth_sampler, in.uv - off).rgb) * w;
        weight = weight + 2.0 * w;
    }
    return vec4<f32>(sum / weight, 1.0);
}

// effects.rs `crt_uv`
fn crt_uv(uv: vec2<f32>, curvature: f32) -> vec2<f32> {
    let c = uv * 2.0 - 1.0;
    let b = vec2<f32>(c.x * (1.0 + curvature * c.y * c.y * 0.25),
                      c.y * (1.0 + curvature * c.x * c.x * 0.25));
    return b * 0.5 + 0.5;
}

// The scene (exact pixels), plus the bloom, through the CRT: effects.rs `apply_crt`.
@fragment
fn fs_final(in: FullOut) -> @location(0) vec4<f32> {
    let uv = crt_uv(in.uv, post.curvature);
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let dims = vec2<f32>(textureDimensions(source));
    let texel = vec2<i32>(min(uv * dims, dims - vec2<f32>(1.0)));
    var c = textureLoad(source, texel, 0).rgb;
    c = c + textureSample(glow, smooth_sampler, uv).rgb * post.bloom;
    let row = u32(in.pos.y);
    var shade = 1.0;
    if (row % 2u == 1u) {
        shade = 1.0 - post.scanlines;
    }
    let d = in.uv - vec2<f32>(0.5);
    shade = shade * clamp(1.0 - post.vignette * dot(d, d) * 2.0, 0.0, 1.0);
    return vec4<f32>(min(c, vec3<f32>(1.0)) * shade, 1.0);
}
"#;

/// The particle compute shader and the particle quads. Separate from `EFFECTS_SRC`
/// because the compute entry point's bindings (a writable buffer) are not allowed in a
/// vertex stage.
pub(super) const PARTICLES_SRC: &str = r#"
struct Particle { pos: vec2<f32>, vel: vec2<f32>, age: f32, life: f32, _pad: vec2<f32> };
struct Params {
    origin: vec2<f32>, gravity: vec2<f32>,
    speed: vec2<f32>, life: vec2<f32>,
    size: vec2<f32>, angle: f32, spread: f32,
    color: vec4<f32>, color_end: vec4<f32>,
    dt: f32, drag: f32, spawn_first: u32, spawn_count: u32,
    capacity: u32, seed: u32, square: u32, _pad: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;

// effects.rs `hash` (lowbias32) and `rand`.
fn hash(x: u32) -> u32 {
    var v = x;
    v = v ^ (v >> 16u);
    v = v * 0x7feb352du;
    v = v ^ (v >> 15u);
    v = v * 0x846ca68bu;
    v = v ^ (v >> 16u);
    return v;
}
fn rand(seed: u32, slot: u32, k: u32) -> f32 {
    return f32(hash(seed ^ hash(slot * 4u + k)) >> 8u) / 16777216.0;
}

// effects.rs `spawn` then `integrate`.
@compute @workgroup_size(64)
fn cs_step(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= params.capacity) {
        return;
    }
    var p = particles[i];
    let rel = (i + params.capacity - params.spawn_first) % params.capacity;
    if (rel < params.spawn_count) {
        let angle = params.angle + (rand(params.seed, i, 0u) - 0.5) * params.spread;
        let speed = params.speed.x + (params.speed.y - params.speed.x) * rand(params.seed, i, 1u);
        let life = params.life.x + (params.life.y - params.life.x) * rand(params.seed, i, 2u);
        p.pos = params.origin;
        p.vel = vec2<f32>(cos(angle), sin(angle)) * speed;
        p.age = 0.0;
        p.life = max(life, 0.001);
    }
    if (p.life > 0.0 && p.age < p.life) {
        let keep = max(1.0 - params.drag * params.dt, 0.0);
        p.vel = (p.vel + params.gravity * params.dt) * keep;
        p.pos = p.pos + p.vel * params.dt;
        p.age = p.age + params.dt;
    }
    particles[i] = p;
}
"#;

pub(super) const PARTICLE_DRAW_SRC: &str = r#"
struct Viewport { size: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> viewport: Viewport;
struct Params {
    origin: vec2<f32>, gravity: vec2<f32>,
    speed: vec2<f32>, life: vec2<f32>,
    size: vec2<f32>, angle: f32, spread: f32,
    color: vec4<f32>, color_end: vec4<f32>,
    dt: f32, drag: f32, spawn_first: u32, spawn_count: u32,
    capacity: u32, seed: u32, square: u32, _pad: u32,
};
@group(1) @binding(0) var<uniform> params: Params;

struct ParticleInst {
    @location(0) pos: vec2<f32>,
    @location(1) age_life: vec2<f32>,
};
struct ParticleOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_particle(@builtin(vertex_index) vi: u32, inst: ParticleInst) -> ParticleOut {
    var out: ParticleOut;
    let age = inst.age_life.x;
    let life = inst.age_life.y;
    if (life <= 0.0 || age >= life) {
        // a free slot: a quad with no area, nothing rasterised
        out.pos = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        out.local = vec2<f32>(0.0);
        out.color = vec4<f32>(0.0);
        return out;
    }
    let t = clamp(age / life, 0.0, 1.0);
    let size = mix(params.size.x, params.size.y, t);
    let c = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = inst.pos + (c - vec2<f32>(0.5)) * size;
    out.pos = vec4<f32>(px.x / viewport.size.x * 2.0 - 1.0,
                        1.0 - px.y / viewport.size.y * 2.0, 0.0, 1.0);
    out.local = c - vec2<f32>(0.5);
    out.color = mix(params.color, params.color_end, t);
    return out;
}

// effects.rs `particle_coverage`
@fragment
fn fs_particle(in: ParticleOut) -> @location(0) vec4<f32> {
    var coverage = 1.0;
    if (params.square == 0u) {
        let edge = clamp(1.0 - 2.0 * length(in.local), 0.0, 1.0);
        coverage = edge * edge;
    }
    let a = in.color.a * coverage;
    if (a <= 0.0) {
        discard;
    }
    return vec4<f32>(in.color.rgb, a);
}
"#;

/// The mesh shader (ADR-786, ADR-788, ADR-793, ADR-794): morph, skin and transform a vertex; shade a
/// fragment with the fixed shading model (the one painter that draws a scene, ADR-909;
/// `host::gui::mesh` keeps the tables, plans and posing it reads, and the small functions its
/// tests and the path tracer share: `sh_irradiance`, `environment_brdf`, `display_tone`, `skin_table`,
/// `eye_frame`, `eye_seen`), shaped lights and emitters lit and reflected by linearly transformed
/// cosines (ADR-896). Writes
/// premultiplied linear light after `:exposure` (ADR-859), which the scene's finish pass moves by
/// the local exposure (ADR-860), adds its bloom to, tones and encodes (`finish.rs`).
/// `vs_shadow` / `fs_shadow` render a shadow map: the same posing, seen through the shadow
/// view the instance index names, alpha-tested for a `:cutout`, `:blend` or `:eye` surface.
/// The casters' pyramid (ADR-837): the `:contact-caster` view's depth halved level by level,
/// each texel the nearest of the 2×2 below it (an odd row or column left over taken by the last), so
/// one level's few texels say whether any caster lies anywhere near a pixel. `first` copies the
/// view's depth layer into level 0; `next` makes each level from the one before. Apart from
/// `MESH_SRC`, whose group 0 holds other bindings.
pub(super) const CASTER_PYRAMID_SRC: &str = r#"
@group(0) @binding(0) var depth_in: texture_depth_2d;
@group(0) @binding(1) var first_out: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var level_in: texture_2d<f32>;
@group(0) @binding(3) var next_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(first_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let depth = textureLoad(depth_in, vec2<i32>(id.xy), 0);
    textureStore(first_out, vec2<i32>(id.xy), vec4<f32>(depth, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(8, 8)
fn next(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(next_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let below = vec2<i32>(textureDimensions(level_in));
    let last = below - vec2<i32>(1);
    let corner = vec2<i32>(id.xy) * 2;
    // (a level is half the one below rounded down: its last texel takes the odd row or column
    // left over too, so no caster at the view's edge is lost)
    let here = vec2<i32>(id.xy);
    let edge = vec2<i32>(size) - vec2<i32>(1);
    let wide = select(2, 3, here.x == edge.x && below.x > 2 * i32(size.x));
    let tall = select(2, 3, here.y == edge.y && below.y > 2 * i32(size.y));
    var nearest = 1.0;
    for (var row = 0; row < tall; row = row + 1) {
        for (var column = 0; column < wide; column = column + 1) {
            let texel = min(corner + vec2<i32>(column, row), last);
            nearest = min(nearest, textureLoad(level_in, texel, 0).r);
        }
    }
    textureStore(next_out, vec2<i32>(id.xy), vec4<f32>(nearest, 0.0, 0.0, 1.0));
}
"#;

/// ADR-929: a light's shadow map's depths, the least and the most over ever larger squares
/// (`scenes::ShadowRanges`), which `soft_shadow` reads to know a point wholly lit or wholly in
/// shade without its hundred taps. One step of it: level 0 (`first` 1) each
/// `SHADOW_RANGE_CELL`² square of the map's layer (its whole side, as the filters read it), or a
/// level each 2×2 of the level below. A cell's `vec2` is (least, most).
pub(super) const SHADOW_RANGE_SRC: &str = r#"
struct RangeStep {
    // where the level below starts in `ranges` and its cells a side (`first` 0), where this one
    // starts and its cells a side
    from_base: u32,
    from_cells: u32,
    to_base: u32,
    to_cells: u32,
    // the map's layer in its array and the array's side, and 1 for level 0
    layer: u32,
    side: u32,
    first: u32,
    spare: u32,
}
@group(0) @binding(0) var<uniform> range_step: RangeStep;
@group(0) @binding(1) var depths: texture_depth_2d_array;
@group(0) @binding(2) var<storage, read_write> ranges: array<vec2<f32>>;
const SHADOW_RANGE_CELL: u32 = 8u;

@compute @workgroup_size(8, 8)
fn cs_shadow_range(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= range_step.to_cells || id.y >= range_step.to_cells) {
        return;
    }
    var least = 3.0e38;
    var most = -3.0e38;
    if (range_step.first == 1u) {
        for (var row = 0u; row < SHADOW_RANGE_CELL; row = row + 1u) {
            for (var column = 0u; column < SHADOW_RANGE_CELL; column = column + 1u) {
                let texel = id.xy * SHADOW_RANGE_CELL + vec2<u32>(column, row);
                if (texel.x < range_step.side && texel.y < range_step.side) {
                    let depth = textureLoad(depths, vec2<i32>(texel), i32(range_step.layer), 0);
                    least = min(least, depth);
                    most = max(most, depth);
                }
            }
        }
    } else {
        for (var row = 0u; row < 2u; row = row + 1u) {
            for (var column = 0u; column < 2u; column = column + 1u) {
                let below = id.xy * 2u + vec2<u32>(column, row);
                if (below.x < range_step.from_cells && below.y < range_step.from_cells) {
                    let cell = ranges[range_step.from_base + below.y * range_step.from_cells + below.x];
                    least = min(least, cell.x);
                    most = max(most, cell.y);
                }
            }
        }
    }
    ranges[range_step.to_base + id.y * range_step.to_cells + id.x] = vec2<f32>(least, most);
}
"#;

/// ADR-879: the share of the light a texel of the hair's pyramid lets through to `distance` along
/// its view: all of it before its hair, its densities at `HAIR_SLICES` behind,
/// straight between, the last one beyond. One text in both shaders that use it,
/// `HAIR_PYRAMID_SRC` (which fills the pyramid) and `MESH_SRC` (which reads it), so the two
/// never read a texel differently; each declares `HAIR_SLICES` itself.
macro_rules! hair_through_at_wgsl {
    () => {
        r#"
// ADR-879: the share of the light a texel of the hair's pyramid lets through to `distance` along
// its view: all of it before its hair, its densities at `HAIR_SLICES` behind, straight between, all
// of its hair beyond (`hair_through_at_wgsl!` in shaders.rs: the pyramid's and the mesh shader's
// alike). A texel: its nearest hair's distance, the densities at the first two slices' ends in one
// number, the third's in the next, and the share all of its hair lets through (ADR-982: one of the
// maps' slices was dropped here, and the first was 2 cm deep, a whole lock)
const HAIR_DENSITY_MOST: f32 = 16.0;
fn hair_packed(densities: vec2<f32>) -> f32 {
    // (twelve bits each: whole numbers a 32-bit float holds exactly)
    let whole = round(clamp(densities / HAIR_DENSITY_MOST, vec2<f32>(0.0), vec2<f32>(1.0)) * 4095.0);
    return whole.x * 4096.0 + whole.y;
}
fn hair_unpacked(both: f32) -> vec2<f32> {
    let first = floor(both / 4096.0);
    return vec2<f32>(first, both - first * 4096.0) * (HAIR_DENSITY_MOST / 4095.0);
}
fn hair_through_at(texel: vec4<f32>, distance: f32) -> f32 {
    let beyond = distance - texel.x;
    if (beyond <= 0.0) {
        return 1.0;
    }
    if (beyond >= HAIR_SLICES.w) {
        return texel.w;
    }
    let near = hair_unpacked(texel.y);
    let densities = vec4<f32>(near, hair_unpacked(texel.z).x, -log(max(texel.w, 1e-6)));
    var start = 0.0;
    var before = 0.0;
    for (var slice = 0u; slice < 3u; slice = slice + 1u) {
        let end = HAIR_SLICES[slice];
        if (beyond < end) {
            return exp(-mix(before, densities[slice], (beyond - start) / (end - start)));
        }
        start = end;
        before = densities[slice];
    }
    return exp(-mix(before, densities.w, (beyond - start) / (HAIR_SLICES.w - start)));
}
"#
    };
}

/// The hair's opacity pyramid (ADR-879): a shadow view's opacity maps (ADR-827) prefiltered once a
/// frame, so a receiver reads a penumbra's worth of hair in a few texels of the level as coarse as
/// the penumbra is wide, where it took 16 taps of the nearest depth and 16 of both maps.
/// A texel holds the distance (metres along the view) of the nearest hair in the map texels
/// under it, and the mean share of the light they let through: at the first three of `HAIR_SLICES`
/// metres behind that distance (as densities, two in a number: `hair_packed`), and through all of their
/// hair however far back it begins (`w` below 1 says there is hair). The nearest and not the mean distance: a
/// point between two depths of hair is then shaded by the nearer, where the mean left it lit
/// (a strip of her temple beside her hair). `first` makes level 0 from each 2×2 of the maps;
/// `next` each level from the 2×2 below, each texel's shares read at the new distance.
/// `hair_through_at` is `MESH_SRC`'s too (`hair_through_at_wgsl!`).
pub(super) const HAIR_PYRAMID_SRC: &str = concat!(
    r#"
struct HairView {
    // the view's near and far distance, 1 for a perspective view (as `ShadowView`'s), one spare
    range: vec4<f32>,
}
@group(0) @binding(0) var nearest_in: texture_depth_2d;
@group(0) @binding(1) var sums_in: texture_2d<f32>;
@group(0) @binding(2) var<uniform> hair_view: HairView;
@group(0) @binding(3) var first_out: texture_storage_2d<rgba32float, write>;
@group(0) @binding(4) var level_in: texture_2d<f32>;
@group(0) @binding(5) var next_out: texture_storage_2d<rgba32float, write>;
const HAIR_SLICES: vec4<f32> = vec4<f32>(0.005, 0.02, 0.07, 0.25);

// a stored depth as metres along the view (`view_distance` in `MESH_SRC`)
fn hair_distance(depth: f32) -> f32 {
    let near = hair_view.range.x;
    let far = hair_view.range.y;
    if (hair_view.range.z > 0.5) {
        return near * far / max(far - depth * (far - near), 1e-6);
    }
    return near + depth * (far - near);
}

// the density `beyond` metres behind a map texel's nearest hair: none before it, each slice's sum
// at its end, straight between (ADR-827)
fn hair_density(sums: vec4<f32>, beyond: f32) -> f32 {
    if (beyond <= 0.0) {
        return 0.0;
    }
    var start = 0.0;
    var before = 0.0;
    for (var slice = 0u; slice < 4u; slice = slice + 1u) {
        let end = HAIR_SLICES[slice];
        if (beyond < end) {
            return mix(before, sums[slice], (beyond - start) / (end - start));
        }
        start = end;
        before = sums[slice];
    }
    return sums.w;
}

"#,
    hair_through_at_wgsl!(),
    r#"
// a texel of `nearest` and the mean shares let through at each of `HAIR_SLICES` behind it
fn hair_texel(nearest: f32, shares: vec4<f32>) -> vec4<f32> {
    let densities = -log(max(shares.xyz, vec3<f32>(1e-7)));
    return vec4<f32>(nearest, hair_packed(densities.xy), hair_packed(vec2<f32>(densities.z, 0.0)), shares.w);
}

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(first_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let corner = vec2<i32>(id.xy) * 2;
    var distances: array<f32, 4>;
    var sums: array<vec4<f32>, 4>;
    var has_hair: array<bool, 4>;
    var nearest = 0.0;
    var covered = false;
    for (var child = 0; child < 4; child = child + 1) {
        let texel = corner + vec2<i32>(child & 1, child >> 1u);
        let depth = textureLoad(nearest_in, texel, 0);
        // (a cleared texel, 1.0: no hair)
        has_hair[child] = depth < 1.0;
        if (has_hair[child]) {
            distances[child] = hair_distance(depth);
            sums[child] = textureLoad(sums_in, texel, 0);
            if (!covered || distances[child] < nearest) {
                nearest = distances[child];
            }
            covered = true;
        }
    }
    if (!covered) {
        textureStore(first_out, vec2<i32>(id.xy), vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    var shares = vec4<f32>(0.0);
    for (var child = 0; child < 4; child = child + 1) {
        if (!has_hair[child]) {
            shares = shares + vec4<f32>(1.0);
            continue;
        }
        // (the last share through all of its hair, however far behind the nearest it begins)
        let behind = vec3<f32>(nearest - distances[child]) + HAIR_SLICES.xyz;
        shares = shares + exp(-vec4<f32>(
            hair_density(sums[child], behind.x),
            hair_density(sums[child], behind.y),
            hair_density(sums[child], behind.z),
            sums[child].w,
        ));
    }
    textureStore(first_out, vec2<i32>(id.xy), hair_texel(nearest, shares * 0.25));
}

@compute @workgroup_size(8, 8)
fn next(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(next_out);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    // (every level's side is a power of two: each texel has its whole 2×2 below)
    let corner = vec2<i32>(id.xy) * 2;
    var children: array<vec4<f32>, 4>;
    var nearest = 0.0;
    var covered = false;
    for (var child = 0; child < 4; child = child + 1) {
        children[child] = textureLoad(level_in, corner + vec2<i32>(child & 1, child >> 1u), 0);
        // (its last share below 1: it has hair)
        if (children[child].w < 1.0) {
            if (!covered || children[child].x < nearest) {
                nearest = children[child].x;
            }
            covered = true;
        }
    }
    if (!covered) {
        textureStore(next_out, vec2<i32>(id.xy), vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    var shares = vec4<f32>(0.0);
    for (var child = 0; child < 4; child = child + 1) {
        shares = shares + vec4<f32>(
            hair_through_at(children[child], nearest + HAIR_SLICES.x),
            hair_through_at(children[child], nearest + HAIR_SLICES.y),
            hair_through_at(children[child], nearest + HAIR_SLICES.z),
            children[child].w,
        );
    }
    textureStore(next_out, vec2<i32>(id.xy), hair_texel(nearest, shares * 0.25));
}
"#
);

/// The mesh shader as a device takes it (ADR-876): `MESH_SRC` whole where the device has the
/// seventeenth sampled texture a stage that a skin's flush map is (`flush_slot`,
/// `scenes::MESH_SAMPLED_TEXTURES`), else without that binding, its map read as no flush anywhere:
/// such a device (wgpu's baseline of 16) draws everything else as before. Likewise the ninth
/// storage buffer a stage the shadow maps' ranges are (`range_slot`, ADR-929,
/// `scenes::MESH_STORAGE_BUFFERS`): without it every soft shadow is filtered whole; and the tenth
/// the soft shadows' mask is (`mask_slot`, ADR-957): without it every fragment runs its own. Where the
/// device has `SHADER_EARLY_DEPTH_TEST` (`early_depth`), the fibres' layer and front passes test
/// depth before their fragments run (ADR-888), and so do the opaque draws that never discard
/// (ADR-947).
pub(super) fn mesh_source(
    flush_slot: bool,
    range_slot: bool,
    mask_slot: bool,
    early_depth: bool,
) -> std::borrow::Cow<'static, str> {
    if flush_slot && range_slot && mask_slot && !early_depth {
        return MESH_SRC.into();
    }
    let mut source = MESH_SRC.to_string();
    if !flush_slot {
        source = source
            .replace(FLUSH_BINDING, "")
            .replace(FLUSH_READ, "vec4<f32>(0.0)");
    }
    if !range_slot {
        source = source
            .replace(SHADOW_RANGE_BINDING, "")
            .replace(SHADOW_RANGE_READ, "return vec2<f32>(-1.0, 0.0);");
    }
    if !mask_slot {
        source = source.replace(SHADOW_MASK_BINDING, "").replace(
            SHADOW_MASK_READ,
            "let record = vec4<u32>(0u, 0xffffffffu, 0u, 0u);",
        );
    }
    if early_depth {
        for entry in FIBRE_EARLY_ENTRIES.iter().chain(&SURE_EARLY_ENTRIES) {
            source = source.replace(
                &format!("@fragment\nfn {entry}("),
                &format!("@fragment @early_depth_test(force)\nfn {entry}("),
            );
        }
    }
    source.into()
}

/// The fibres' fragment entries `mesh_source` has test depth first (ADR-888): the layer pass
/// writes the pixels' nearest depths with atomics, and the front pass reads them from a
/// read-write buffer, either of which kept the card from testing depth before the fragment ran:
/// every strand behind her head was run, and every shaded one past the third nearest was lit,
/// only for the depth test to drop it after.
pub(super) const FIBRE_EARLY_ENTRIES: [&str; 3] =
    ["fs_fibre_layers", "fs_fibre_front", "fs_fibre_front_moving"];
/// The colour pass's entries for an opaque draw that never discards (ADR-947), which
/// `mesh_source` has test depth first: the card then drops what lies behind what is drawn before
/// it is shaded, as `fs_mesh`, holding a `discard` for the cut-out and hair surfaces, kept it from.
pub(super) const SURE_EARLY_ENTRIES: [&str; 4] = [
    "fs_mesh_sure",
    "fs_mesh_sure_scattered",
    "fs_mesh_sure_moving",
    "fs_mesh_sure_scattered_moving",
];
/// The flush map's binding and its one read in `MESH_SRC`: what `mesh_source` leaves out.
pub(super) const FLUSH_BINDING: &str = "@group(3) @binding(17) var flush_map: texture_2d<f32>;\n";
pub(super) const FLUSH_READ: &str = "textureSampleLevel(flush_map, texture_sampler, at, 0.0)";
/// ADR-929: the shadow maps' ranges' binding and their one read, which `mesh_source` takes out
/// where the device has no ninth storage buffer a stage (the read then says none)
pub(super) const SHADOW_RANGE_BINDING: &str =
    "@group(0) @binding(18) var<storage, read> shadow_ranges: array<vec2<f32>>;\n";
pub(super) const SHADOW_RANGE_READ: &str = "return shadow_ranges[index];";
/// ADR-957: the soft shadows' mask's binding and its one read, which `mesh_source` takes out where
/// the device has no tenth storage buffer a stage (the read then finds no surface, and every
/// fragment runs its soft shadows itself)
pub(super) const SHADOW_MASK_BINDING: &str =
    "@group(0) @binding(20) var<storage, read> shadow_mask: array<vec4<u32>>;\n";
pub(super) const SHADOW_MASK_READ: &str = "let record = shadow_mask[mask_index];";

/// ADR-900 (`fog.rs`): the froxel passes' settings and the grid's geometry, the same in the
/// light pass (`cs_fog_light`, in `MESH_SRC`, which lights each froxel as a surface is lit) and
/// the integration (`FOG_SRC`). Each module declares its own `fog` uniform.
macro_rules! fog_wgsl {
    () => {
        r#"
// ADR-900 (`fog::uniform`): the froxel passes' settings
struct FogU {
    unproject: mat4x4<f32>,     // the inverse of the camera the grid is laid through
    forward: vec4<f32>,         // xyz the unit way it looks; w less its eye's along it (a point's depth is `dot(forward.xyz, world) + forward.w`)
    grid: vec4<u32>,            // columns, rows, slices; w 1 when the history holds last frame's grid
    depths: vec4<f32>,          // the first slice's far depth, the near depth the slices grow from, the far depth, ln(far / near)
    medium: vec4<f32>,          // density (extinction a metre), anisotropy, height (metres), falloff (a metre above it)
    albedo: vec4<f32>,          // rgb: the share of the density that scatters
    emission: vec4<f32>,        // rgb: the radiance it glows by a metre at its full density
    jitter: vec4<f32>,          // xyz where in its froxel each is lit this frame (0 … 1 each way); w the share of this frame's light kept over the history's
    previous_view_proj: mat4x4<f32>,    // last frame's grid's camera, its way and its depths
    previous_forward: vec4<f32>,
    previous_depths: vec4<f32>,
};

// the depth (metres ahead of the eye) at `place` along the slices, 0 … the slice count: the first
// slice from the eye to its far depth, each after it the same ratio deeper, to the far depth
fn fog_depth_of(place: f32) -> f32 {
    if (place <= 1.0) {
        return place * fog.depths.x;
    }
    return fog.depths.y * exp(place / f32(fog.grid.z) * fog.depths.w);
}

// the place along `slices` slices laid by `depths` (`FogU::depths`) of a point `depth` ahead
fn fog_place_of(depth: f32, depths: vec4<f32>, slices: f32) -> f32 {
    if (depth <= depths.x) {
        return max(depth, 0.0) / depths.x;
    }
    return slices * log(depth / depths.y) / depths.w;
}

// the camera's ray at `unit` across the picture (0 … 1, y down): a point on it, its way (not
// unit), that point's depth and how much deeper a step of the way goes
struct FogRay {
    start: vec3<f32>,
    way: vec3<f32>,
    start_depth: f32,
    along: f32,
};

fn fog_ray(unit: vec2<f32>) -> FogRay {
    let ndc = vec2<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0);
    let near = fog.unproject * vec4<f32>(ndc, 0.0, 1.0);
    let far = fog.unproject * vec4<f32>(ndc, 0.5, 1.0);
    let start = near.xyz / near.w;
    let way = far.xyz / far.w - start;
    return FogRay(start, way, dot(fog.forward.xyz, start) + fog.forward.w, dot(fog.forward.xyz, way));
}

// the world point at `unit` across the picture and `depth` ahead
fn fog_world(unit: vec2<f32>, depth: f32) -> vec3<f32> {
    let ray = fog_ray(unit);
    return ray.start + ray.way * ((depth - ray.start_depth) / ray.along);
}

// the medium's density at `world`: its own below its height, falling off above it
fn fog_density(world: vec3<f32>) -> f32 {
    return fog.medium.x * exp(-fog.medium.w * max(world.y - fog.medium.z, 0.0));
}
"#
    };
}

/// ADR-900 (`fog.rs`): the fog's integration, after the light pass (`cs_fog_light` in
/// `MESH_SRC`): each column of froxels marched front to back, each slice's scattered light and
/// extinction integrated over its length along the column's ray (Hillaire's energy-conserving
/// form, exact for a medium even through the slice), into the light scattered toward the eye
/// before each slice's far depth and the share let through to it: what the colour pass reads
/// (`fog_volume`).
pub(super) const FOG_SRC: &str = concat!(
    fog_wgsl!(),
    r#"
@group(0) @binding(0) var<uniform> fog: FogU;
@group(0) @binding(1) var<storage, read> fog_scattering: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> fog_volume: array<vec4<f32>>;

@compute @workgroup_size(8, 8)
fn integrate(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = fog.grid.xyz;
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let ray = fog_ray((vec2<f32>(id.xy) + vec2<f32>(0.5)) / vec2<f32>(size.xy));
    // (metres along the column's ray a metre deeper: more than one off the picture's middle)
    let stretch = length(ray.way) / max(abs(ray.along), 1e-12);
    var light = vec3<f32>(0.0);
    var through = 1.0;
    var near_depth = 0.0;
    for (var slice = 0u; slice < size.z; slice = slice + 1u) {
        let far_depth = fog_depth_of(f32(slice + 1u));
        let index = (slice * size.y + id.y) * size.x + id.x;
        let froxel = fog_scattering[index];
        // (held off zero, where (1 − e^(−σ l)) / σ is the length itself)
        let extinction = max(froxel.a, 1e-7);
        let passed = exp(-extinction * (far_depth - near_depth) * stretch);
        light = light + through * froxel.rgb * ((1.0 - passed) / extinction);
        through = through * passed;
        fog_volume[index] = vec4<f32>(light, through);
        near_depth = far_depth;
    }
}
"#
);

pub(super) const MESH_SRC: &str = concat!(
    include_str!("tone.wgsl"),
    r#"
struct Light {
    position: vec4<f32>,        // xyz, range (0: no window)
    direction: vec4<f32>,       // xyz: the way the light travels, size (metres; radians directional)
    color: vec4<f32>,           // rgb, shadow softness (metres at the receiver; 0 and no size: 3×3)
    cone: vec4<f32>,            // cos inner, cos outer, shadow bias, shadow normal bias
    shadow: vec4<u32>,          // kind (0 directional, 1 point, 2 spot), first view, view count, shaped (0 or 1)
};
// a shape glossy surfaces show (`mesh::PlannedEmitter`, ADR-795)
struct Emitter {
    centre: vec4<f32>,          // xyz, shape (1 disc, 2 rect, 3 sphere, 4 a directional light's disc)
    facing: vec4<f32>,          // xyz: the unit way its light travels, one past its light's index (0: none)
    right: vec4<f32>,           // xyz: a rectangle's width direction, its half width (a disc's or sphere's radius)
    radiance: vec4<f32>,        // rgb, a rectangle's half height
};
struct ShadowView {
    view_proj: mat4x4<f32>,
    info: vec4<f32>,            // texel size (at 1 m for a perspective view), resolution, near, far
    map: vec4<f32>,             // where its map is kept (ADR-800): its array's side, the array (0 or 1), its layer; 1 for a perspective view (ADR-827)
    hair: vec4<f32>,            // where its hair can be in its opacity maps, in their texels: left, top, right, bottom (ADR-827; left past right: none)
    fitted: vec4<f32>,          // its opacity maps' part of the view (ADR-983): how many times finer than the whole of it, then the shift, in clip units
};
struct SceneU {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    lights: array<Light, 8>,
    params: vec4<f32>,          // exposure, light count, spare (ADR-800: each view's `map` has its side), ambient is SH (0 or 1)
    ambient_sh: array<vec4<f32>, 9>,    // L00, L1-1, L10, L11, L2-2, L2-1, L20, L21, L22 (rgb)
    shadows: array<ShadowView, 24>,
    occlusion: vec4<f32>,       // ambient occlusion radius (metres; 0: none), strength, view + 1 (0: none), the `:contact-caster` view + 1 (ADR-837; 0: none)
    picture: vec4<f32>,         // the picture's width and height in pixels, how many emitters, the term shown alone (`:show`, 0: the picture)
    emitters: array<Emitter, 8>,
    // the bounced light's probe grid (ADR-861, `mesh::Probes`; `probe_light`)
    probe_origin: vec4<f32>,    // xyz: probe (0 0 0)'s place; w: the normal bias (metres)
    probe_spacing: vec4<f32>,   // xyz: metres between probes; w: 1 when the scene has probes, 0 none
    probe_counts: vec4<u32>,    // xyz: probes along x, y, z; w: 1 when a next grid follows the first (ADR-862)
    probe_reach_low: vec4<f32>, // xyz: the box they light, its low corner …; w: how far toward the next grid (`:mix`)
    probe_reach_high: vec4<f32>, // … and its high one; w: 1 when the probes' distance moments follow their coefficients (ADR-950)
    // an accumulated still's round (ADR-869, `scenes::still_round`): x k; y (an f32's bits) the
    // offset the soft shadows' per-pixel noise is read at, 0 at k 0; z 1 when its skin's light
    // scatters across the screen (`:subsurface`, ADR-870); w the curve the picture is shown by
    // (`:tone`, ADR-917, `mesh::Tone::number`: `untone`)
    still: vec4<u32>,
    // the ground-truth occlusion and the contact shadows (ADR-885): x how much of the occlusion
    // `gtao.rs` finds is kept (`:gtao`'s strength; 0: none, the taps of `:ambient-occlusion` if
    // any); y how far the contact marches look toward a light (metres; 0: no marches); z 1 when a
    // skin's march reads the whole camera view (`:contact-shadows` with `:subsurface`); w a skin's
    // soft-shadow taps, negative when its terminator's shadow is looked up again (ADR-930)
    screen_shade: vec4<f32>,
    // ADR-884 (`:temporal`, `temporal.rs`): last frame's camera, unjittered, and its eye, where
    // its draws were (`previous_clip_of`); this frame's jitter in pixels, x right and y down (how
    // far the picture was moved: a fragment's unjittered place is its own less this), z 1 when the
    // scene keeps its motion, w the mip levels its textures are read finer by (`log2 s` drawn at
    // s of its picture's size, `:temporal {:scale s}`, ADR-901; 0 at full size); zeros without
    // the key
    previous_view_proj: mat4x4<f32>,
    previous_eye: vec4<f32>,
    temporal: vec4<f32>,
    // ADR-890 (`:keep-off`): x how many capsules its strands are kept out of; each capsule two
    // of `keep_off`, its one end and its radius, then its other end
    keep_off_count: vec4<u32>,
    keep_off: array<vec4<f32>, 256>,
    // ADR-892 (`:environment`, `environment.rs`): x its intensity, y z the cosine and sine of its
    // turn about the vertical, w 1 when the scene has one (0: none); its map's width and height
    environment: vec4<f32>,
    environment_size: vec4<u32>,
    // ADR-893 (`:environment`'s `:background`, `fs_backdrop`): the inverse of this frame's
    // camera, jittered as `view_proj` is; x the roughness the environment is drawn at where
    // nothing is, y 1 when it is drawn. Zeros when it is not
    environment_unproject: mat4x4<f32>,
    environment_backdrop: vec4<f32>,
    // ADR-897 (`:ssr`, `ssr.rs`): the camera the last frame's seen light (`ssr_light`) was drawn
    // through; x the roughness past which a lobe reflects none of the screen, y how far a
    // reflected ray looks (metres; 0: no screen reflections), z its steps, w 1 when last frame's
    // light is held; that light's width, height and levels. Zeros without the key
    ssr_previous: mat4x4<f32>,
    ssr: vec4<f32>,
    ssr_size: vec4<u32>,
    // ADR-898 (`:ssgi`, `ssgi.rs`): x how much of the ambient's and probes' light over what the
    // gather found covered is replaced by the light it found there (`:ssgi`'s strength), y 1 when
    // the grid (`ssgi_light`) was gathered this frame. Zeros without the key, and in its first
    // frame, which holds no last frame's light
    ssgi: vec4<f32>,
    // ADR-900 (`:fog`, `fog.rs`): the froxel grid the colour pass reads its fog from
    // (`fog_volume`): the unit way the camera looks, w less its eye's along it (a point's depth
    // is `dot(fog_forward.xyz, world) + fog_forward.w`); its columns across, rows down and
    // slices, w 1 when the scene has fog; its slices' depths as `FogU::depths`. Zeros without
    // the key
    fog_forward: vec4<f32>,
    fog_grid: vec4<u32>,
    fog_depths: vec4<f32>,
    // ADR-963 (`scenes::opacity_thinning`): how many times fewer of a `:fibres` hair's strands each
    // shadow view draws into its opacity maps than `FIBRE_SHADOW_SHARE`'s share, each as many times
    // wider: view v's is `[v / 4][v % 4]`
    hair_thin: array<vec4<f32>, 6>,
};
struct DrawU {
    model: mat4x4<f32>,
    color: vec4<f32>,
    skin: vec4<f32>,            // a `:skin` surface: its curvature (1 / mesh units) to 1 / mm, times `:scatter`; the `:coat`'s strength, its roughness; the detail tile's repeats a unit of surface (1 / `:detail-size`, ADR-865; 0: `detail.xy`)
    material: vec4<f32>,        // roughness, specular, z by texture bit 512: a `:fibres` surface's `:density`, any other's `:see-through` (ADR-842); cutoff
    lobes: vec4<f32>,           // roughness times a, times b, mix of a, F0
    flags: vec4<u32>,           // surface, texture bits (`scenes::texture_bits`), palette offset, skinned
    morph_info: vec4<u32>,      // morphed (0 or 1), vertex count, palette joint count, first offset
    strand: vec4<f32>,          // a `:strands` surface's width at the root and the tip (metres); a hair surface's two highlights' shifts (`:shift`); a standard, cutout or blended surface's `:sheen-cloth` (colour, roughness; ADR-836)
    detail: vec4<f32>,          // the detail tile's repeats along u and v, its strength, its cavity
    // an `:eye` surface's optics (`mesh::Eye`, ADR-796; zeros on any other surface)
    eye_centres: array<vec4<f32>, 2>,   // each eye's centre in the mesh at rest; [0].w: how many eyes
    eye_axes: array<vec4<f32>, 2>,      // each eye's unit axis at rest
    eye_up: vec4<f32>,          // xyz: up in the iris's texture, at rest; the refractive index
    eye_shape: vec4<f32>,       // the eyeball's radius, the iris's, the cornea's, the iris's depth under the cornea's top
    eye_uv: vec4<f32>,          // the middle of the first eye's iris in the texture, then the second's
    eye_iris: vec4<f32>,        // the iris's radius in the texture, the pupil's share of the iris, the slope of the bowl the iris is lit as
    sheen: vec4<f32>,           // a hair surface's second highlight's colour (`:sheen`, ADR-799); any other surface's `:surroundings` (ADR-831); w 1 when given
    deform: vec4<u32>,          // pressed by the scene's contacts (ADR-805), its first posed vertex, whether it has a softness, its vertex count
    loose: vec4<f32>,           // its flesh lagging its bones (ADR-812): the amount (0 none), its lagging palette's offset, its joint count
    clamp_info: vec4<f32>,      // x: how many `:clamp-planes` its strands keep to (ADR-813), and 8 more when they are kept out of the scene's `:keep-off` capsules (ADR-890); y: the UV set its `:wrinkles` read by (ADR-817); z: the strands a `:fibres` shadow stands for (ADR-813)
    clamps: array<vec4<f32>, 4>,  // each plane: its unit normal toward the strands' side, `normal · point`; on an `:eye` its pupils (ADR-835: [0] [1] each eye's scale, offset across and up, ruff width; [2] [3] its two waves, turns + phase's share of a turn, depth)
    wrinkles: array<vec4<f32>, 2>,  // a skin's eight wrinkle zones' weights (ADR-817; zero: none)
    fibre_look: vec4<f32>,      // a `:fibres` surface's scatter strength, scatter depth, colour spread, tip lighten (ADR-825)
    fibre_cut: vec4<f32>,       // its cuticle tilt, roughness spread, absorption a metre (ADR-825), scatter-through (ADR-881)
    flush: vec4<f32>,           // a skin's four flush zones' weights (ADR-876)
    flush_tint: vec4<f32>,      // rgb: what a full flush leaves of its colour; w: 0 no flush, 1 its map read by the first UV set, 2 the second
    fibre_dye: vec4<f32>,       // a `:fibres` surface's dye colour (linear), w 1 when it has one (ADR-880)
    fibre_scatter: vec4<f32>,   // x: a `:fibres` surface's `:back-scatter` (ADR-882)
    // ADR-884 (`:temporal`): where the draw was last frame, its model then, and x 1 when its
    // scene keeps its motion (0: `previous_clip_of` is never called), y z its palette's offset and
    // joint count then (in the palettes buffer, after this frame's), w one past its first morph
    // offset then (0: no morph moved it)
    previous_model: mat4x4<f32>,
    previous: vec4<u32>,
};
@group(0) @binding(0) var<uniform> scene: SceneU;
@group(0) @binding(1) var<storage, read> palette: array<mat4x4<f32>>;
@group(0) @binding(2) var shadow_maps: texture_depth_2d_array;
@group(0) @binding(3) var shadow_sampler: sampler_comparison;
// `mesh::skin_table` (ADR-794): the diffuse light under skin, linear rgb, the cosine to the light
// across and the curvature down; read with `textureLoad` only (`skin_diffuse`)
@group(0) @binding(4) var skin_table: texture_2d<f32>;
// ADR-800: the shadow maps smaller than the largest, in a second array at their own largest size
// (`shadow_maps` holds the largest); a view's `map.y` says which, read through `map_gather` and
// `map_load`
@group(0) @binding(5) var smaller_shadow_maps: texture_depth_2d_array;
// ADR-827: the nearest hair's depth in each shadow view, a layer a view by its index, at
// `HAIR_OPACITY_SIDE`: what the opacity pass measures its four slices from (`fs_hair_opacity`,
// which ends them `HAIR_SLICES` metres past it); the colour pass reads neither map itself
@group(0) @binding(7) var hair_nearest: texture_depth_2d_array;
// ADR-879: the hair's opacity pyramid (`HAIR_PYRAMID_SRC`), a layer a shadow view, level 0 at half
// `HAIR_OPACITY_SIDE` and each level half the one before: the nearest hair's distance, and the
// share of the light let through `HAIR_SLICES` metres behind it (`hair_transmittance`). The
// opacity pass renders into the maps it is made from, and reads none of it
@group(0) @binding(8) var hair_pyramid: texture_2d_array<f32>;
// the casters' pyramid (ADR-837, `CASTER_PYRAMID_SRC`): the `:contact-caster` view's nearest depth
// over ever larger squares, 1.0 where no caster is drawn (a 1×1 stand-in without a casters' view)
@group(0) @binding(9) var caster_pyramid: texture_2d<f32>;
// what the colour pass drew before its see-through draws (ADR-842: the first part of the split,
// resolved; display-encoded as the picture is), a 1×1 stand-in when it is not split
@group(0) @binding(10) var behind_picture: texture_2d<f32>;
// the bounced light's probes (ADR-861): each probe's nine SH coefficients (`:ambient-sh`'s order),
// a vec4 each (rgb, w spare), probe `x + nx (y + ny z)` from `9 i`, and after them the next grid's
// when it has one (ADR-862); one zero probe without a grid.
// A storage buffer, read by index: the stage's sixteen sampled textures are all taken
@group(0) @binding(11) var<storage, read> probe_sh: array<vec4<f32>>;
// the ground-truth occlusion's grid (ADR-885, `gtao.rs`): the visibility of each grid texel over
// the camera's depth view (`scene.occlusion.z`), row by row, blurred; one open texel without
// `:gtao`. A storage buffer, as the probes are, for the same reason
@group(0) @binding(12) var<storage, read> gtao_visibility: array<f32>;
// the view's side past which the grid is half its size (`gtao::HALF_FROM`)
const GTAO_HALF_FROM: i32 = 1024;
// the scene's captured surroundings (ADR-892, `environment.rs`): the nine SH coefficients of its
// light in its own frame (a vec4 each), then its prefiltered levels, each half as wide as the one
// before down to `ENVIRONMENT_NARROWEST` (or the map's own width), row by row, rgb a texel; the
// header alone without `:environment`. A storage buffer, as the probes are, for the same reason
@group(0) @binding(13) var<storage, read> environment_map: array<f32>;
// the area lights' fit (ADR-896, `area_lights.rs`): two tables of 64 × 64 vec4s, one after the
// other, written once. A storage buffer, as the probes are, for the same reason
@group(0) @binding(14) var<storage, read> ltc_table: array<vec4<f32>>;
// the screen-space reflections' light (ADR-897, `ssr.rs`): the last frame's seen light over its
// exposure, premultiplied, its levels each half the one before (`ssr_size`), row by row, a texel
// two words of two halves (rg, ba); one texel without `:ssr`. A storage buffer, as the probes
// are, for the same reason
@group(0) @binding(15) var<storage, read> ssr_light: array<vec2<u32>>;
// the screen-space global illumination's grid (ADR-898, `ssgi.rs`): over every second texel of
// the camera's depth view (`scene.occlusion.z`), row by row, blurred, a texel two words of two
// halves: the light found round it (cosine-weighted, over π), and the share of its sky nothing
// covered; one texel without `:ssgi`. A storage buffer, as the probes are, for the same reason
@group(0) @binding(16) var<storage, read> ssgi_light: array<vec2<u32>>;
// how many of the view's texels a grid texel of it stands for along each side (`ssgi::GRID_SCALE`)
const SSGI_GRID_SCALE: i32 = 2;
// the fog's froxel grid (ADR-900, `fog.rs`): at each slice's far depth, the light the fog before
// it scatters toward the eye (rgb, unexposed) and the share of the light from there it lets
// through (a), columns across, then rows, then slices; one texel without `:fog`. A storage
// buffer, as the probes are, for the same reason (the fibres' group's eighth and last)
@group(0) @binding(17) var<storage, read> fog_volume: array<vec4<f32>>;
// ADR-929: each light view's map's least and most depth over ever larger squares
// (`SHADOW_RANGE_SRC`, `scenes::ShadowRanges`): first a (start, cells a side of level 0) a view
// (start below 0: none), then each view's levels, each cell (least, most). A storage buffer,
// for the same reason; a device with too few of those has none, and every soft shadow is filtered
// whole (`mesh_source`)
@group(0) @binding(18) var<storage, read> shadow_ranges: array<vec2<f32>>;
// ADR-958: the sky through the hair (`hair_sky.rs`). A 3D texture: each woman's box of voxels
// round her hair, HAIR_SKY_BOXES of them along x, HAIR_SKY_SIDE texels each (a far woman's box
// uses fewer), HAIR_SKY_DIRECTIONS blocks of HAIR_SKY_SIDE slices along z, each voxel's light let
// through the hair toward that block's way, per channel; then one slice of header: for box b,
// texel (2b, 0) its low corner and voxel (metres), (2b + 1, 0) its side and 1 when it is there.
// A texture, not a buffer: a stage's eight storage buffers are all taken (the fibres' group)
@group(0) @binding(19) var hair_sky: texture_3d<f32>;
const HAIR_SKY_SIDE: u32 = 32u;
const HAIR_SKY_BOXES: u32 = 8u;
const HAIR_SKY_DIRECTIONS: u32 = 14u;
// ADR-957: the soft shadows' screen-space mask (`shadow_mask.rs`, written by `cs_shadow_mask`):
// a texel each half-pixel pair each way, the picture's rows top to bottom, each its point's
// normal (`octahedral_square`, two unorm16), its plane (an f32's bits, `dot(normal, point)`; all
// bits set: no surface), then the first four shadowed lights' visibilities (two unorm16 a word).
// A storage buffer, for the same reason; a device with too few of those has none, and every
// fragment runs its soft shadows itself (`mesh_source`)
@group(0) @binding(20) var<storage, read> shadow_mask: array<vec4<u32>>;
const ENVIRONMENT_LEVELS: u32 = 6u;
const ENVIRONMENT_HEADER: u32 = 36u;
const ENVIRONMENT_NARROWEST: u32 = 64u;
const HAIR_OPACITY_SIDE: f32 = 512.0;
const HAIR_SLICES: vec4<f32> = vec4<f32>(0.005, 0.02, 0.07, 0.25);
// ADR-879: the pyramid's levels
const HAIR_PYRAMID_LEVELS: i32 = 5;
@group(1) @binding(0) var<uniform> draw: DrawU;
// this frame's morph offsets, blended on the CPU from the sparse targets (`mesh::add_morphs`):
// two vec4s a vertex (position, normal), a morphed draw's from `morph_info.w`, so a vertex
// reads one pair whatever the number of targets
@group(2) @binding(0) var<storage, read> morphs: array<vec4<f32>>;

// --- contacts (ADR-805): a pressed draw's skin laid onto what presses it, soft flesh rising in
// a ring round it; `mesh::deform_by_contacts`'s arithmetic, posed once a frame by the compute
// passes below and read back by the vertex stages
@group(2) @binding(1) var<storage, read> posed_vertices: array<vec4<f32>>;

struct ContactList {
    count: vec4<u32>,
    // seven vec4 a contact: `[x y z kind]`, `[x y z w]`, its drag, its own limb's joints, its one limb's, its `:within`,
    // its owner's palette start (-1: no body's) and its `:squash` (ADR-973)
    // (`scenes::contact_words`)
    shapes: array<vec4<f32>, 448>,
};
@group(3) @binding(8) var<storage, read> mesh_vertices: array<f32>;
@group(3) @binding(9) var<uniform> contact_list: ContactList;
@group(3) @binding(10) var<storage, read_write> contact_depths: array<atomic<u32>, 91>;
// (its 65th: how many garment vertices the push-out net moved this frame, ADR-839)
const PUSH_OUT_COUNTER: u32 = 64u;
// The ring's spread (ADR-849) after the push-out count, cleared with it each frame: how many of its
// `out` and `back` passes have begun (each kind counted by its own word, read only by the other kind,
// so no pass reads a word its own threads write), then one word a pass, 1 when that pass changed
// any point's distance (`SKIN_RING_PASSES` of them)
const RING_OUT_BEGUN: u32 = 65u;
const RING_BACK_BEGUN: u32 = 66u;
const RING_CHANGED: u32 = 67u;
@group(3) @binding(11) var<storage, read_write> posed_out: array<vec4<f32>>;
// each vertex's softness (ADR-805) and its garment cover (ADR-839), a vec4 a vertex (two spare); after
// the vertices (`draw.deform.w` of them) its push-out colliders: a vec4 of how many, then three vec4 a
// sphere (ADR-839; a compute stage binds at most eight storage buffers, so they share this one)
@group(3) @binding(12) var<storage, read> mesh_softness: array<vec4<f32>>;
// ADR-958: the hair's crossings a metre in each voxel of the sky's box, per channel, at each
// fibre's own loss (`fibre_loss`), in 1/HAIR_SKY_FIXED steps: three words a voxel, added to by
// `cs_strand_lit` as it reads each kept point, cleared each frame (`hair_sky.rs`)
@group(3) @binding(19) var<storage, read_write> hair_sky_density: array<atomic<u32>>;
const HAIR_SKY_FIXED: f32 = 64.0;
// one kept point in this many is laid into a near woman's box (`hair_sky::STRIDE`), four times
// as few into a far one's
const HAIR_SKY_STRIDE: u32 = 4u;

// (`mesh::RING_WIDTH`, `RING_SPREAD`, `RING_LIFT`, `EDGE_BAND`, `EDGE_SPREAD`, `FIRM_INSET`, `FIRM_SOFTNESS`)
const RING_WIDTH: f32 = 0.012;
const RING_SPREAD: f32 = 2.0;
const RING_LIFT: f32 = 0.35;
// The press's ring measured along the skin (ADR-849): a press marks its patch and the ring's height
// and width there; passes over the skin's rings carry each point's distance along the skin from
// the nearest pressed patch; a last pass lifts each vertex by the ring at that distance. Measured
// straight to the contact (as it still is for a mesh with no rings), the ring
// of a seat 2 cm deep reached ~20 cm and lifted both walls of the fold where her bottom meets the
// backs of her thighs into each other (womanblend, 2026-11-28).
// its width: `RING_WIDTH` plus this much a metre of the press's depth, by the skin's softness
const SKIN_RING_SPREAD: f32 = 1.0;
// a point no pressed patch reaches
const SKIN_RING_FAR: f32 = 1.0e6;
const EDGE_BAND: f32 = 0.004;
const EDGE_SPREAD: f32 = 0.5;
const FIRM_INSET: f32 = 0.25;
const FIRM_SOFTNESS: f32 = 0.5;
const MAX_SQUASH: f32 = 0.02;

// `mesh::smooth_outside`: `distance`'s smooth maximum with 0 over `band`
fn smooth_outside(distance: f32, band: f32) -> f32 {
    let share = max((band - abs(distance)) / max(band, 1e-9), 0.0);
    return max(distance, 0.0) + share * share * band * 0.25;
}

// `mesh::Contact::signed_distance`: how far `point` lies outside contact `slot` (negative inside),
// in w, and the unit direction out of it there, in xyz
fn contact_distance(slot: u32, point: vec3<f32>) -> vec4<f32> {
    let first = contact_list.shapes[slot * 7u];
    let second = contact_list.shapes[slot * 7u + 1u];
    let kind = u32(first.w + 0.5);
    if (kind == 0u) {
        return vec4<f32>(first.xyz, dot(first.xyz, point) - second.x);
    }
    var nearest = first.xyz;
    if (kind == 2u) {
        let along = second.xyz - first.xyz;
        let length_squared = dot(along, along);
        var share = 0.0;
        if (length_squared > 1e-12) {
            share = clamp(dot(point - first.xyz, along) / length_squared, 0.0, 1.0);
        }
        nearest = first.xyz + along * share;
    }
    let offset = point - nearest;
    let length = sqrt(dot(offset, offset));
    var direction = vec3<f32>(0.0, 1.0, 0.0);
    if (length > 1e-9) {
        direction = offset / length;
    }
    return vec4<f32>(direction, length - second.w);
}

// `mesh::skipped_by`: whether contact `slot` is this vertex's own limb, its weights on the contact's
// `:skip` joints passing a half
fn contact_skipped(slot: u32, input: VertexIn) -> bool {
    // its own limb (`:skip`), or not the one limb it presses (`:only`, its first joint -1: any)
    let skip = contact_list.shapes[slot * 7u + 3u];
    let only = contact_list.shapes[slot * 7u + 4u];
    var own = 0.0;
    var one = 0.0;
    for (var at = 0u; at < 8u; at = at + 1u) {
        let joint = f32(influence_joint(input, at));
        let weight = influence_weight(input, at);
        if (any(vec4<f32>(joint) == skip)) {
            own = own + weight;
        }
        if (any(vec4<f32>(joint) == only)) {
            one = one + weight;
        }
    }
    // or another body's (its owner's palette, ADR-949: the seventh, -1 any): one woman's limbs
    // never press another woman's skin, whose joints are numbered as hers
    let owner = contact_list.shapes[slot * 7u + 6u].x;
    // (a draw with no palette, its joint count 0, is no body's: passed by too, as `mesh::owned_elsewhere`)
    if (owner >= 0.0 && (draw.morph_info.z == 0u || u32(owner + 0.5) != draw.flags.z)) {
        return true;
    }
    return own > 0.5 || (only.x >= 0.0 && one <= 0.5);
}

// whether contact `slot` is a garment's (`:garment`, ADR-839, in its drag's fourth float): it pushes
// `:garment` draws out of her and presses nothing else
fn contact_garment(slot: u32) -> bool {
    return contact_list.shapes[slot * 7u + 2u].w > 0.5;
}

// `GARMENT_MARGIN`: how far outside a garment contact the push-out net leaves a garment's
// vertex, metres (ADR-839)
const GARMENT_MARGIN: f32 = 0.0005;

// `mesh::within_weight`: how much contact `slot` acts at `point`, on its `:within` side only,
// eased in over `WITHIN_BAND` (ADR-816); everywhere when it has none (all zero)
const WITHIN_BAND: f32 = 0.02;
fn contact_within(slot: u32, point: vec3<f32>) -> f32 {
    let within = contact_list.shapes[slot * 7u + 5u];
    if (dot(within.xyz, within.xyz) <= 1e-12) {
        return 1.0;
    }
    return smoothstep(0.0, WITHIN_BAND, dot(within.xyz, point) - within.w);
}

// a mesh's vertex `index` read from its vertex buffer as storage (`VERTEX_FLOATS` 43 a vertex)
fn vertex_at(index: u32) -> VertexIn {
    let at = index * 43u;
    var input: VertexIn;
    input.index = index;
    input.position = vec3<f32>(mesh_vertices[at], mesh_vertices[at + 1u], mesh_vertices[at + 2u]);
    input.normal = vec3<f32>(mesh_vertices[at + 3u], mesh_vertices[at + 4u], mesh_vertices[at + 5u]);
    input.uv = vec2<f32>(mesh_vertices[at + 6u], mesh_vertices[at + 7u]);
    input.tangent = vec4<f32>(mesh_vertices[at + 8u], mesh_vertices[at + 9u], mesh_vertices[at + 10u], mesh_vertices[at + 11u]);
    input.joints = vec4<u32>(bitcast<u32>(mesh_vertices[at + 12u]), bitcast<u32>(mesh_vertices[at + 13u]), bitcast<u32>(mesh_vertices[at + 14u]), bitcast<u32>(mesh_vertices[at + 15u]));
    input.weights = vec4<f32>(mesh_vertices[at + 16u], mesh_vertices[at + 17u], mesh_vertices[at + 18u], mesh_vertices[at + 19u]);
    input.curvature = mesh_vertices[at + 20u];
    input.centre = vec3<f32>(mesh_vertices[at + 21u], mesh_vertices[at + 22u], mesh_vertices[at + 23u]);
    input.uv2 = vec2<f32>(mesh_vertices[at + 24u], mesh_vertices[at + 25u]);
    input.loose_weight = mesh_vertices[at + 26u];
    input.standoff = mesh_vertices[at + 27u];
    input.joints1 = vec4<u32>(bitcast<u32>(mesh_vertices[at + 28u]), bitcast<u32>(mesh_vertices[at + 29u]), bitcast<u32>(mesh_vertices[at + 30u]), bitcast<u32>(mesh_vertices[at + 31u]));
    input.weights1 = vec4<f32>(mesh_vertices[at + 32u], mesh_vertices[at + 33u], mesh_vertices[at + 34u], mesh_vertices[at + 35u]);
    input.uv_span = mesh_vertices[at + 42u];
    return input;
}

// A strand mesh stored once a point (ADR-960, `scenes::strand_points`): `STRAND_POINT_WORDS` words
// a point in the buffer bound as `mesh_vertices`: its place, direction, baked visibility, eight
// joints two to a word, eight weights, centre, how far along its strand, its strand's value, the
// point its first-use order puts in this place (ADR-921) and its neighbours on its strand (ADR-931)
const STRAND_POINT_WORDS: u32 = 29u;

// point `point`'s first vertex as `vertex_at` reads it from a mesh stored a vertex at a time: the
// same in every word (a stored strand mesh gives no second UVs of its own, its first again, and
// no lag share, standoff or UV span: what the upload writes for a mesh that gives none)
fn point_vertex(point: u32) -> VertexIn {
    let at = point * STRAND_POINT_WORDS;
    var input: VertexIn;
    input.index = point * 2u;
    input.position = vec3<f32>(mesh_vertices[at], mesh_vertices[at + 1u], mesh_vertices[at + 2u]);
    input.normal = vec3<f32>(mesh_vertices[at + 3u], mesh_vertices[at + 4u], mesh_vertices[at + 5u]);
    input.uv = vec2<f32>(-1.0, mesh_vertices[at + 25u]);
    input.tangent = vec4<f32>(mesh_vertices[at + 6u], mesh_vertices[at + 7u], mesh_vertices[at + 8u], mesh_vertices[at + 9u]);
    let joints = vec4<u32>(bitcast<u32>(mesh_vertices[at + 10u]), bitcast<u32>(mesh_vertices[at + 11u]), bitcast<u32>(mesh_vertices[at + 12u]), bitcast<u32>(mesh_vertices[at + 13u]));
    input.joints = vec4<u32>(joints.x & 65535u, joints.x >> 16u, joints.y & 65535u, joints.y >> 16u);
    input.joints1 = vec4<u32>(joints.z & 65535u, joints.z >> 16u, joints.w & 65535u, joints.w >> 16u);
    input.weights = vec4<f32>(mesh_vertices[at + 14u], mesh_vertices[at + 15u], mesh_vertices[at + 16u], mesh_vertices[at + 17u]);
    input.weights1 = vec4<f32>(mesh_vertices[at + 18u], mesh_vertices[at + 19u], mesh_vertices[at + 20u], mesh_vertices[at + 21u]);
    input.centre = vec3<f32>(mesh_vertices[at + 22u], mesh_vertices[at + 23u], mesh_vertices[at + 24u]);
    input.curvature = mesh_vertices[at + 26u];
    input.uv2 = input.uv;
    input.loose_weight = 1.0;
    input.standoff = 0.0;
    input.uv_span = 0.0;
    return input;
}

// A posed vertex is five vec4 in the scene's posed buffer: its place, normal and tangent as the
// contact passes leave them, then its place and normal as skinned, before any contact pass (ADR-846)
const POSED_STRIDE: u32 = 5u;

// the skin vertex `index` of a garment's vertex lies on (ADR-846): its three skin vertices, as
// indices into the carrying draw's mesh, and their barycentric weights; words 36 … 41 of the vertex
fn carried_skin(index: u32) -> array<vec4<f32>, 2> {
    let at = index * 43u + 36u;
    return array<vec4<f32>, 2>(
        vec4<f32>(mesh_vertices[at], mesh_vertices[at + 1u], mesh_vertices[at + 2u], 0.0),
        vec4<f32>(mesh_vertices[at + 3u], mesh_vertices[at + 4u], mesh_vertices[at + 5u], 0.0));
}

// `mesh::softness_at`: a pressed vertex's softness, wholly soft for a mesh without one
fn contact_softness(index: u32) -> f32 {
    if ((draw.deform.z & 1u) != 0u) {
        return clamp(mesh_softness[index].x, 0.0, 1.0);
    }
    return 1.0;
}

// how far short of a contact this vertex stops (ADR-824): its standoff, or its garment cover where
// that is larger and the draw says the garment is worn (`:covered`, ADR-839)
fn vertex_standoff(index: u32, input: VertexIn) -> f32 {
    if ((draw.deform.z & 2u) != 0u) {
        return max(input.standoff, mesh_softness[index].y);
    }
    return input.standoff;
}

// `mesh::skin_matrix` over the draw's lagging palette (ADR-812): where `position` would be were
// its bones where the game's followers carry them; `world` itself when none of them moves it
fn loose_world(input: VertexIn, position: vec3<f32>, world: vec3<f32>) -> vec3<f32> {
    let skin = skinning(input, u32(draw.loose.y + 0.5), u32(draw.loose.z + 0.5));
    if (skin[3].w == 0.0) {
        return world;
    }
    return ((draw.model * skin) * vec4<f32>(position, 1.0)).xyz;
}

// pass A: each pressed vertex posed (into the scene's posed buffer) and each contact's deepest
// press into it kept (a positive float's bits order as the float does)
// a key's move in two floats: x and y as two 12-bit steps of `KEY_MOVE_MOST` / 2048 either way (a
// whole number an f32 holds exactly), z as it is
const KEY_MOVE_MOST: f32 = 0.05;
fn key_move_packed(offset: vec3<f32>) -> vec2<f32> {
    let steps = clamp(round(offset.xy / KEY_MOVE_MOST * 2047.0) + 2048.0, vec2<f32>(1.0), vec2<f32>(4095.0));
    return vec2<f32>(steps.x * 4096.0 + steps.y, offset.z);
}

fn key_move_read(packed: vec2<f32>) -> vec3<f32> {
    let high = floor(packed.x / 4096.0);
    let steps = vec2<f32>(high, packed.x - high * 4096.0);
    return vec3<f32>((steps - 2048.0) / 2047.0 * KEY_MOVE_MOST, packed.y);
}

// how far a vertex's skin is held to its bones' own motion (0 … 1): what Delta Mush leaves alone
// (`:mush-joints`, ADR-951: a face, hands, feet, whose shapes are their own keys'); 0 for a mesh
// not mushed
fn skin_held(vertex: u32) -> f32 {
    if (mush_points() == 0u || ring_start() == RING_NONE) {
        return 0.0;
    }
    let table_slot = ring_start() + vertex;
    if (mush_parents(table_slot).x == RING_NONE) {
        return 0.0;
    }
    return 1.0 - clamp(mush_strength(table_slot), 0.0, 1.0);
}

@compute @workgroup_size(64)
fn cs_contact_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let input = vertex_at(id.x);
    let posed = pose(input);
    var world = (posed.matrix * vec4<f32>(posed.position, 1.0)).xyz;
    // its soft flesh toward where its bones' followers carry it (`mesh::pose_vertices`, ADR-812)
    if (draw.loose.x > 0.0) {
        let share = clamp(contact_softness(id.x) * draw.loose.x * input.loose_weight, 0.0, 1.0);
        if (share > 0.0) {
            world = world + (loose_world(input, posed.position, world) - world) * share;
        }
    }
    let normal = safe_normalize((posed.matrix * vec4<f32>(posed.normal, 0.0)).xyz);
    let tangent = safe_normalize((posed.matrix * vec4<f32>(input.tangent.xyz, 0.0)).xyz);
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    posed_out[at] = vec4<f32>(world, 1.0);
    posed_out[at + 1u] = vec4<f32>(normal, 0.0);
    posed_out[at + 2u] = vec4<f32>(tangent, input.tangent.w);
    // (and its place and normal as skinned, kept: what the contact passes then move it by is the
    // displacement a garment carried by this skin adds, ADR-846)
    // (how far its keys moved it, in the world, beside them: what the relax takes out again to see
    // what its bones alone squeeze, `ring_keyed`; only as far as its skin is held to its bones' own
    // motion, `:mush-joints` 0: a body's correctives are made against the relax and keep it)
    let keyed = key_move_packed((posed.matrix * vec4<f32>(posed.position - input.position, 0.0)).xyz * skin_held(id.x));
    posed_out[at + 3u] = vec4<f32>(world, keyed.x);
    posed_out[at + 4u] = vec4<f32>(normal, keyed.y);
    // bone, or the limb that presses (softness 0), neither pressed nor sizing a ring
    if (contact_softness(id.x) <= 0.0) {
        return;
    }
    let count = min(contact_list.count.x, 64u);
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        // (stopping its standoff short of the surface, ADR-824)
        let distance = contact_distance(slot, world).w - vertex_standoff(id.x, input);
        // (a garment never sizes a contact's depth: the flesh under it does, ADR-839)
        if (distance < 0.0 && !contact_skipped(slot, input) && !contact_garment(slot) && (draw.flags.y & 8192u) == 0u) {
            // (as far as it acts there: its `:within` side, ADR-816)
            atomicMax(&contact_depths[slot], bitcast<u32>(-distance * contact_within(slot, world)));
        }
    }
}

// ADR-921: a strand draw's points kept off the scene's `:keep-off` capsules and laid against its
// `:clamp-planes` ONCE a frame, each vertex's kept centre and direction two vec4 in the scene's
// posed buffer from `draw.deform.y × POSED_STRIDE` (`deform.x` 2), read by `vs_mesh` and
// `vs_shadow` in place of `clamped_strand`: that test, a vertex against every capsule (126 on a
// head of hair), ran in each pass the strands are drawn in, the fibres' layer parts, their front
// pass and every shadow view's two hair passes
// Every strand draw's points are posed ONCE a frame here (ADR-923), not in each pass that draws
// them: a strand vertex was posed, and posed again at last frame's palette for its motion, in
// each of the fibres' two geometry passes, and once more in each shadow view's two hair passes.
// Each point (`deform.z` bit 2: the mesh's two vertices a point, b3d's strand mesh, kept once for
// both; else each vertex) writes four vec4 from `draw.deform.y × POSED_STRIDE`: its centre with
// its baked self-shadow's first word, its direction, how far it moved since last frame, and the
// self-shadow's direction turned as it is. Only the leading `deform.w` of them in the order its
// indices first use them (`deform.z` bit 1: the order in the mesh's words 36, which a mesh with no
// skin pairs leaves free): at a distance a strand draw's passes draw a leading share of its
// strands (ADR-881), and only their points are posed. A fifth (ADR-931): its tangent along its
// strand's curve (`strand_curve_tangent`, in `cs_strand_lit`; until then its neighbours), and how far along its strand it is (`uv.y`) with the
// strand's own value (`curvature`, `_STRAND`, 0 … 1) packed as two 16-bit fractions: what `vs_fibre_curve` draws
// between two points with no vertex of the mesh read. (Five fit: a posed vertex has
// `POSED_STRIDE` five vec4, and a kept point at least one vertex.)
const KEPT_STRAND_VEC4S: u32 = 5u;

// a strand point's words its mesh keeps for it, by its vertex buffer's layout (`VERTEX_FLOATS` 43
// a vertex, its pair's first) or, stored once a point (`deform.z` bit 4, ADR-960), its record's
// (`STRAND_POINT_WORDS`): the place in its indices' first-use order of the `order`th point (word 36
// of a vertex, 27 of a record), and the point's neighbours on its strand (word 37, 28)
fn strand_order_word(order: u32) -> u32 {
    return select(order * 43u + 36u, order * STRAND_POINT_WORDS + 27u, (draw.deform.z & 4u) != 0u);
}
fn strand_neighbours_word(point: u32) -> u32 {
    return select(point * 2u * 43u + 37u, point * STRAND_POINT_WORDS + 28u, (draw.deform.z & 4u) != 0u);
}

fn kept_strand_at(index: u32) -> u32 {
    let point = select(index, index / 2u, (draw.deform.z & 2u) != 0u);
    return draw.deform.y * POSED_STRIDE + point * KEPT_STRAND_VEC4S;
}

@compute @workgroup_size(64)
fn cs_strand_kept(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    // (`deform.z` bit 4: its mesh stored once a point, ADR-960, always two vertices a point)
    let stored = (draw.deform.z & 4u) != 0u;
    let point = select(id.x, u32(mesh_vertices[strand_order_word(id.x)]), (draw.deform.z & 1u) != 0u);
    let vertex = select(point, point * 2u, (draw.deform.z & 2u) != 0u);
    var input: VertexIn;
    if (stored) {
        input = point_vertex(point);
    } else {
        input = vertex_at(vertex);
    }
    let posed = pose(input);
    let world = (posed.matrix * vec4<f32>(posed.position, 1.0)).xyz;
    let clamped = clamped_strand(world, safe_normalize((posed.matrix * vec4<f32>(posed.normal, 0.0)).xyz));
    var moved = vec3<f32>(0.0);
    if (draw.previous.x != 0u) {
        let before = pose_previous(input);
        moved = (before.matrix * vec4<f32>(before.position, 1.0)).xyz - world;
    }
    let at = kept_strand_at(vertex);
    posed_out[at] = vec4<f32>(clamped.centre, input.tangent.x);
    // (the `.w` of the other three: the first `KEPT_STRAND_LIT` shadowed lights' opaque shadow
    // here, lit until `cs_strand_lit` reads it after the shadow passes, ADR-926)
    posed_out[at + 1u] = vec4<f32>(clamped.direction, 1.0);
    posed_out[at + 2u] = vec4<f32>(moved, 1.0);
    posed_out[at + 3u] = vec4<f32>((posed.matrix * vec4<f32>(input.tangent.yzw, 0.0)).xyz, 1.0);
    // (its neighbours on its strand in x, from its vertex's word 37, until `cs_strand_lit` puts
    // its tangent in their place)
    // (a mesh of one vertex a point, never stored, reads its vertex's own word 37)
    let neighbours_at = select(vertex * 43u + 37u, strand_neighbours_word(point), stored);
    posed_out[at + 4u] = vec4<f32>(mesh_vertices[neighbours_at], 0.0, 0.0, bitcast<f32>(pack2x16unorm(vec2<f32>(input.uv.y, input.curvature))));
}

// ADR-931: a kept strand point's tangent along the uniform Catmull-Rom curve through its strand's
// points, half the chord from the point before it to the one after (a strand's end: its
// neighbour's reflected, `strand_curve_end`), from the points `cs_strand_kept` kept this frame, written over the
// neighbours it left in the fifth vec4's x (`scenes::strand_curve`: 1 a point before, 2 one
// after, 4 a curve's point at all). A point of a mesh drawn straight has none and is left as it
// is. In `cs_strand_lit`, the pass that already reads each kept point once after they are kept.
fn strand_curve_tangent(at: u32) {
    let neighbours = u32(posed_out[at + 4u].x);
    if ((neighbours & 4u) == 0u) {
        return;
    }
    let here = posed_out[at].xyz;
    var before = here;
    var after = here;
    if ((neighbours & 1u) != 0u) {
        before = posed_out[at - KEPT_STRAND_VEC4S].xyz;
    }
    if ((neighbours & 2u) != 0u) {
        after = posed_out[at + KEPT_STRAND_VEC4S].xyz;
    }
    var tangent = (after - before) * 0.5;
    if ((neighbours & 3u) == 1u) {
        tangent = strand_curve_end(here, before, at - KEPT_STRAND_VEC4S, 1u, -1);
    } else if ((neighbours & 3u) == 2u) {
        tangent = -strand_curve_end(here, after, at + KEPT_STRAND_VEC4S, 2u, 1);
    }
    posed_out[at + 4u] = vec4<f32>(tangent, posed_out[at + 4u].w);
}

// ADR-931 (amended 2026-12-09): a strand's end point's tangent, pointing from its one neighbour
// toward it: the neighbour's own Catmull-Rom tangent (half the chord across it, from its other
// neighbour) reflected across the end's chord, so the tip keeps the bend of the curve before it
// (exact on a circle and on a line). With the chord alone, the last segment bent at the neighbour
// and ran straight into the end: every tip a straight stub. Read from the kept points as
// `strand_curve_tangent` reads them, the neighbour's own neighbours from its vertex's word 37 (its
// fifth vec4 is being written in this same pass). A strand of two points keeps the chord.
fn strand_curve_end(end: vec3<f32>, neighbour: vec3<f32>, neighbour_at: u32, beyond: u32, step: i32) -> vec3<f32> {
    let chord = end - neighbour;
    // (a kept point's slot is its point's: `kept_strand_at`; a curve's mesh is paired, two
    // vertices a point)
    let neighbour_point = (neighbour_at - draw.deform.y * POSED_STRIDE) / KEPT_STRAND_VEC4S;
    let flags = u32(mesh_vertices[strand_neighbours_word(neighbour_point)]);
    let span = length(chord);
    if ((flags & beyond) == 0u || span <= 0.0) {
        return chord;
    }
    let further = posed_out[u32(i32(neighbour_at) + step * i32(KEPT_STRAND_VEC4S))].xyz;
    let across = (end - further) * 0.5;
    let along = chord / span;
    return along * (2.0 * dot(across, along)) - across;
}

// ADR-926: how many of the scene's shadowed lights a kept strand point carries its opaque shadow
// for (the `.w` of its last three vec4s); a strand reads any further one per fragment
const KEPT_STRAND_LIT: u32 = 3u;

// ADR-926: what is opaque in a kept strand point's way toward each of the scene's first
// `KEPT_STRAND_LIT` shadowed lights (her head, under her hair: `shade`'s `opaque` of a strand), read
// once a point after the shadow passes. Each fibre fragment read it from the shadow maps for
// itself, four gathers a light: in the face view, three lights, a third of the fibres' light. It
// varies over centimetres along a strand (the maps' own softness), so the ribbon carries it
// between its points as it carries the self-shadow's bake
// ADR-958: the first box `world` lies in (`hair_sky.rs`): its index, then where `world` lies in
// it in voxels and the box's side; x below 0, none
struct HairSkyPlace {
    box: i32,
    place: vec3<f32>,
    side: f32,
    voxel: f32,
}

fn hair_sky_place(world: vec3<f32>) -> HairSkyPlace {
    let header_slice = i32(HAIR_SKY_SIDE * HAIR_SKY_DIRECTIONS);
    var found: HairSkyPlace;
    found.box = -1;
    for (var box = 0; box < i32(HAIR_SKY_BOXES); box = box + 1) {
        let shape = textureLoad(hair_sky, vec3<i32>(box * 2 + 1, 0, header_slice), 0);
        if (shape.y < 0.5) {
            continue;
        }
        let corner = textureLoad(hair_sky, vec3<i32>(box * 2, 0, header_slice), 0);
        let place = (world - corner.xyz) / max(corner.w, 1e-6);
        if (all(place >= vec3<f32>(0.0)) && all(place < vec3<f32>(shape.x))) {
            found.box = box;
            found.place = place;
            found.side = shape.x;
            found.voxel = corner.w;
            return found;
        }
    }
    return found;
}

// ADR-974: her body and hair in her box as a chain of
// levels after the header (`hair_sky::LEVELS`), each voxel twice the last: the light the hair lets
// through across one of the box's voxels (r at their whole loss, g at what they absorb alone) and her body's share (a); a cone toward a large light read through them
const BODY_LEVELS: u32 = 4u;
const BODY_CONE_STEPS: u32 = 10u;
// a light this much wider than it is far (its size over its distance) is a large one, whose
// shadow her own box casts
const BODY_CONE_WIDEST: f32 = 0.2;
// the widest block (voxels) the cone reads: a wider cone takes four taps of it across its section
const BODY_TAP_BLOCK: f32 = 4.0;
// the light left (a share) under which the cone is not marched on
const BODY_CONE_DARK: f32 = 0.004;
// what hair near skin (a ray's steps ending within `SKIN_HAIR_CLOSE` metres) takes from it, over the
// opacity maps' grey loss of as many hairs: path traced, some 0.72 of the light that meets a hair
// over her temple and cheek never reaches the skin under it, where a red hair's own loss along the
// light's way is 0.39. Hair further off at its own loss: its scattered light reaches the skin from all
// the locks about the light's way (1.6 there too left her neck 4 L* dark)
const SKIN_HAIR_NEAR: f32 = 1.6;
const SKIN_HAIR_CLOSE: f32 = 0.05;
// and what hair takes of the sky over skin, over what it absorbs (ADR-958's): some of what it
// scatters goes back out to the sky (the same traces, under her sky alone)
const SKIN_HAIR_SKY: f32 = 1.5;

fn body_level_start(level: u32) -> u32 {
    var start = HAIR_SKY_SIDE * HAIR_SKY_DIRECTIONS + 1u;
    var size = HAIR_SKY_SIDE;
    for (var before = 0u; before < level; before = before + 1u) {
        start = start + size;
        size = size / 2u;
    }
    return start;
}

// a level's voxel at `place` (in the box's own voxels), filtered, held a half voxel inside it
fn body_level_at(box: i32, place: vec3<f32>, level: u32) -> vec4<f32> {
    let size = f32(HAIR_SKY_SIDE >> level);
    let inside = clamp(place / f32(1u << level), vec3<f32>(0.5), vec3<f32>(size - 0.5));
    let texel = vec3<f32>(f32(box) * f32(HAIR_SKY_SIDE) + inside.x, inside.y, f32(body_level_start(level)) + inside.z);
    return textureSampleLevel(hair_sky, texture_sampler, texel / vec3<f32>(textureDimensions(hair_sky)), 0.0);
}

// the share of a large light (`size` metres across, `distance` away, toward `to_light`) her own
// body and hair leave to the point at `found`: a cone as wide as the light marched through her box's levels,
// her body blocking the share of the cone it fills, her hair passing e^(−crossed): x at the hairs'
// whole loss (what goes straight on), y at what they absorb alone (all they scatter going on too)
fn body_cone_through(found: HairSkyPlace, normal: vec3<f32>, light_way: vec3<f32>, size: f32, distance: f32) -> vec2<f32> {
    // (the cone toward what of the light stands above the receiver's horizon: what is under it
    // gives the point no light, and a cone toward the whole of it, its axis under the horizon, went
    // straight into her own jaw from the neck beneath, which her own half-space then took away:
    // its axis raised to the middle of the light's rise above the horizon, as wide as that)
    let half = atan(size * 0.5 / max(distance, 1e-3));
    let rise = asin(clamp(dot(normal, light_way), -1.0, 1.0));
    let lowest = max(rise - half, 0.0);
    let highest = max(rise + half, lowest);
    let aim = (lowest + highest) * 0.5;
    let along_ground = safe_normalize(light_way - normal * dot(normal, light_way));
    var to_light = light_way;
    var spread = tan(half);
    if (rise - half < 0.0) {
        to_light = normalize(along_ground * cos(aim) + normal * sin(aim));
        spread = tan((highest - lowest) * 0.5);
    }
    let start = found.place + normal;
    // (two ways across the cone, for its taps where it is wider than the finest block it reads)
    let side_way = safe_normalize(cross(to_light, select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(to_light.y) > 0.9)));
    let up_way = cross(to_light, side_way);
    var travelled = 1.0;
    var visible = vec2<f32>(1.0);
    for (var step = 0u; step < BODY_CONE_STEPS; step = step + 1u) {
        let width = max(2.0 * travelled * spread, 1.0);
        let centre = start + to_light * travelled;
        if (any(centre < vec3<f32>(0.0)) || any(centre >= vec3<f32>(found.side))) {
            break;
        }
        let length_here = width * 0.5;
        // (a cone no wider than `BODY_TAP_BLOCK` voxels: one tap at its own level; wider, four
        // taps across it at that block's level, one in each quarter of its section: the coarser
        // levels' blocks smeared her locks over her face, where the light passes them by)
        let level = clamp(log2(width), 0.0, log2(BODY_TAP_BLOCK));
        let block = exp2(level);
        let lower = u32(floor(level));
        let upper = min(lower + 1u, BODY_LEVELS - 1u);
        var taps = 1u;
        if (width > BODY_TAP_BLOCK) {
            taps = 4u;
        }
        var passed = vec2<f32>(0.0);
        for (var tap = 0u; tap < taps; tap = tap + 1u) {
            var at = centre;
            if (taps == 4u) {
                let across = vec2<f32>(select(-0.25, 0.25, (tap & 1u) != 0u), select(-0.25, 0.25, (tap & 2u) != 0u)) * width;
                at = centre + side_way * across.x + up_way * across.y;
            }
            // (a wide cone's level is a whole one: the next is not read for none of it)
            var held = body_level_at(found.box, at, lower);
            let onward = level - f32(lower);
            if (onward > 0.0) {
                held = mix(held, body_level_at(found.box, at, upper), onward);
            }
            // (the tap's body less her own under the receiver's tangent plane, which never stands
            // between it and a light above that plane: the share of a ball as big as the tap's
            // block that lies under the plane, a spherical cap, (1 − x)²(2 + x)/4 at x its
            // centre's height over the plane in radii)
            let radius = 0.62 * block;
            let height = clamp(dot(at - found.place, normal) / radius, -1.0, 1.0);
            let own = (1.0 - height) * (1.0 - height) * (2.0 + height) * 0.25;
            let blockers = clamp((held.a - own) / max(1.0 - own, 1e-3), 0.0, 0.999);
            // (what passes the tap's block across its width, body and hair, for the share of that
            // width this step stands for along the cone)
            let hair = clamp(held.rg, vec2<f32>(1e-4), vec2<f32>(1.0));
            passed = passed + pow((1.0 - blockers) * hair, vec2<f32>(length_here / block));
        }
        visible = visible * passed / f32(taps);
        // (dark already: what is left of it is under a step of the picture)
        if (visible.y < BODY_CONE_DARK) {
            break;
        }
        travelled = travelled + length_here;
    }
    return visible;
}

// whether `found` is a near woman's box, whose body the cone reads (a woman far on the picture
// has a box of `FAR_SIDE` voxels and no body in it, the switch `hair_sky::FAR_PIXELS` sets)
fn body_box_near(found: HairSkyPlace) -> bool {
    return found.box >= 0 && found.side >= f32(HAIR_SKY_SIDE);
}

// how far within her box's walls `found` is: 0 at a wall, 1 from `fade` voxels inside it
const BODY_BOX_FADE: f32 = 5.0;
const HAIR_SKY_FADE: f32 = 3.0;
fn box_within(found: HairSkyPlace, fade: f32) -> f32 {
    let inside = min(found.place, vec3<f32>(found.side) - found.place);
    return smoothstep(0.0, fade, min(inside.x, min(inside.y, inside.z)));
}

// where the ray from `world` toward the light leaves her box: the shadow map is read from there,
// so it holds what lies beyond her box alone, and what lies within it is the cone's
fn body_box_exit(found: HairSkyPlace, world: vec3<f32>, to_light: vec3<f32>) -> vec3<f32> {
    let towards = select(vec3<f32>(-1e-6), vec3<f32>(1e-6), to_light >= vec3<f32>(0.0));
    let way = to_light + towards;
    let wall = select(vec3<f32>(0.0), vec3<f32>(found.side), to_light >= vec3<f32>(0.0));
    let steps = (wall - found.place) / way;
    let voxels = min(steps.x, min(steps.y, steps.z));
    return world + to_light * (max(voxels, 0.0) * found.voxel);
}

// how much of `light`'s shadow at `found` is her box's: 1 in it, toward its walls 0, where the
// map's whole answer is again what it is beyond them (her arm hanging out of the box under her hair
// had a seam across it); 0 for a light too narrow for it, or with no near box about the point
fn boxed_share(light: Light, world: vec3<f32>, found: HairSkyPlace) -> f32 {
    if (!boxes_light(light, world, found)) {
        return 0.0;
    }
    return box_within(found, BODY_BOX_FADE);
}

// whether `light` is a large one at `world`, which lies at `found` in a near box
fn boxes_light(light: Light, world: vec3<f32>, found: HairSkyPlace) -> bool {
    return light.shadow.x != 0u && body_box_near(found)
        && light.direction.w > BODY_CONE_WIDEST * length(light.position.xyz - world);
}

// ADR-983: the rays a large light's shadow on her is taken by, across and down the light, and the
// distances (metres) between whose ends each ray's steps stand
const PANEL_ACROSS: u32 = 4u;
const PANEL_DOWN: u32 = 3u;
const PANEL_STEPS: u32 = 9u;
const PANEL_ENDS: array<f32, 10> = array<f32, 10>(0.0, 0.02, 0.045, 0.08, 0.125, 0.19, 0.29, 0.42, 0.62, 0.9);

// the share of a large `light` (the scene's `slot`th) her own body and hair, and what is beyond her,
// leave to a point of a surface whose normal is `normal` at `found` in her box (ADR-974, ADR-983):
// the mean over rays to points spread over the light's own shape, each by the cosine it arrives at
// and each walked once past both: her body from the box's solid, her hair from the light's
// opacity maps, where the ray's step projects into them, the hair between the step's two ends
// alone. Both on one ray, since they stop the same part of the light as often as not: her
// jaw and her locks each taken as a share of the whole light, and the two multiplied, left her neck's far side
// half what the path tracer has. The hair from the maps, not the box: its voxels are as wide as a
// lock, and her locks' shadows were one haze over her neck. Run by the soft shadows' mask
// (`cs_shadow_mask`), never by a fragment
fn boxed_shadow(light: Light, slot: u32, view_index: u32, world: vec3<f32>, found: HairSkyPlace, normal: vec3<f32>, to_light: vec3<f32>, turn: f32) -> f32 {
    // (the map from where her box ends toward the light: what is beyond her)
    let beyond = shadow_visibility(light, body_box_exit(found, world, to_light), normal, to_light, turn);
    if (beyond <= 0.0) {
        return 0.0;
    }
    // (the light's half width and half height: a rectangle's own, any other shape's a disc square
    // to its way here)
    var right = right_of(to_light) * (light.direction.w * 0.5);
    var up = cross(to_light, right);
    var inscribed = 0.8660254;
    let shape = shaped_emitter(slot);
    if (shape < u32(scene.picture.z)) {
        let emitter = scene.emitters[shape];
        if (u32(emitter.centre.w) == 2u) {
            right = emitter.right.xyz * emitter.right.w;
            up = cross(emitter.facing.xyz, emitter.right.xyz) * emitter.radiance.w;
            inscribed = 1.0;
        }
    }
    let view = scene.shadows[view_index];
    let perspective = view.map.w > 0.5;
    let start = project_into(view, world);
    let place = hair_map_place(view, start.at);
    // (how far apart two neighbouring rays run, a metre from the skin, over a map texel there: a
    // step reads the level whose texels are as wide as that gap, so a lock the rays pass
    // one after another lays one soft shadow, not one copy of itself a ray)
    let away = length(light.position.xyz - world);
    let apart = min(length(right) / f32(PANEL_ACROSS), length(up) / f32(PANEL_DOWN)) * 2.0 * inscribed / max(away, 1e-3);
    let texel = hair_map_texel(view) * select(1.0, away, perspective);
    let gap = apart / max(texel, 1e-9);
    let haired = start.inside && place.x >= view.hair.x && place.y >= view.hair.y && place.x <= view.hair.z && place.y <= view.hair.w;
    var ends = PANEL_ENDS;
    var seen = 0.0;
    var whole = 0.0;
    for (var ray = 0u; ray < PANEL_ACROSS * PANEL_DOWN; ray = ray + 1u) {
        let cell = vec2<f32>(f32(ray % PANEL_ACROSS), f32(ray / PANEL_ACROSS)) + vec2<f32>(0.5);
        let share = (cell / vec2<f32>(f32(PANEL_ACROSS), f32(PANEL_DOWN)) * 2.0 - vec2<f32>(1.0)) * inscribed;
        let way = normalize(light.position.xyz + right * share.x + up * share.y - world);
        let facing = dot(normal, way);
        if (facing <= 0.0) {
            continue;
        }
        whole = whole + facing;
        var through = facing;
        for (var step = 0u; step < PANEL_STEPS; step = step + 1u) {
            let near = ends[step];
            let far = ends[step + 1u];
            let middle = (near + far) * 0.5;
            let long = (far - near) / found.voxel;
            let at = found.place + normal + way * (middle / found.voxel);
            if (any(at < vec3<f32>(0.0)) || any(at >= vec3<f32>(found.side))) {
                break;
            }
            // (her body: the level whose voxel is as wide as the step is long, less her own
            // under the receiver's tangent plane, which never stands between it and a light above
            // that plane: the share of a ball as big as the voxel under the plane, a spherical
            // cap, (1 − x)²(2 + x)/4 at x its centre's height over the plane in radii)
            let level = u32(clamp(round(log2(max(long, 1.0))), 0.0, 2.0));
            let block = f32(1u << level);
            let height = clamp(dot(at - found.place, normal) / (0.62 * block), -1.0, 1.0);
            let own = (1.0 - height) * (1.0 - height) * (2.0 + height) * 0.25;
            let body = clamp((body_level_at(found.box, at, level).a - own) / max(1.0 - own, 1e-3), 0.0, 0.999);
            through = through * pow(1.0 - body, long / block);
            if (haired) {
                let hair = hair_step_through(view, view_index, perspective, gap, world, way, near, middle, far);
                through = through * pow(max(hair, 1e-6), select(1.0, SKIN_HAIR_NEAR, far < SKIN_HAIR_CLOSE));
            }
            if (through < BODY_CONE_DARK) {
                break;
            }
        }
        seen = seen + through;
    }
    if (whole <= 0.0) {
        return 0.0;
    }
    return beyond * seen / whole;
}

// the light the hair between `near` and `far` metres from `world` along `way` lets through: the
// opacity maps where that step's middle projects, at the level as coarse as the rays stand apart
// there (`gap` of the maps' texels a metre), read at the depths of its two ends
fn hair_step_through(view: ShadowView, view_index: u32, perspective: bool, gap: f32, world: vec3<f32>, way: vec3<f32>, near: f32, middle: f32, far: f32) -> f32 {
    let projected = project_into(view, world + way * middle);
    if (!projected.inside) {
        return 1.0;
    }
    // (level 0's texels are two of the maps')
    let level = i32(round(clamp(log2(max(gap * middle, 2.0)) - 1.0, 0.0, f32(HAIR_PYRAMID_LEVELS - 1))));
    let texels = hair_texels(view_index, hair_map_place(view, projected.at), level);
    let from_near = view_distance(view, perspective, project_into(view, world + way * near).depth);
    let from_far = view_distance(view, perspective, project_into(view, world + way * far).depth);
    let to_near = hair_texels_through(texels, from_near);
    let to_far = hair_texels_through(texels, from_far);
    return clamp(to_near / max(to_far, 1e-4), 0.0, 1.0);
}

// ADR-974: her body drawn into her box along each axis (the instance: box × 3 + axis), as
// seen down the axis at a pixel a voxel; how far along the axis each fragment lies, in voxels
@group(0) @binding(21) var<storage, read_write> body_bits: array<atomic<u32>>;
@group(0) @binding(22) var<uniform> body_boxes: array<vec4<f32>, 16>;

struct BodyVolumeOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) along: f32,
    @location(1) @interpolate(flat) slot: u32,
};

// ADR-958: a kept point's share of its strand in the sky's box: the fibre length it stands for
// (its Catmull-Rom tangent, half the chord across it, `strand_curve_tangent`: about one segment)
// times its width and π/4 (the mean of |sin| between a ray and a fibre of any way) over the
// voxel's volume is the hairs a ray crosses a metre through the voxel; times its loss a hair per
// channel (`fibre_loss`: what of the light crossing one does not go on toward where it was going)
fn hair_sky_splat(point: u32, at: u32, centre: vec3<f32>) {
    // (one point in `HAIR_SKY_STRIDE` of a near woman's, one in four times that of a far one's,
    // each standing for as many: a lock is hundreds of strands, and every point of three million
    // added to the same few voxels cost 0.6 ms a woman)
    let near = point % HAIR_SKY_STRIDE == 0u;
    if (!near) {
        return;
    }
    let found = hair_sky_place(centre);
    if (found.box < 0) {
        return;
    }
    var stride = f32(HAIR_SKY_STRIDE);
    if (found.side < f32(HAIR_SKY_SIDE)) {
        if (point % (HAIR_SKY_STRIDE * 4u) != 0u) {
            return;
        }
        stride = stride * 4.0;
    }
    let cell = vec3<u32>(floor(found.place));
    let tail = posed_out[at + 4u];
    let span = length(tail.xyz);
    let along = unpack2x16unorm(bitcast<u32>(tail.w)).x;
    let width = draw.strand.y + (draw.strand.x - draw.strand.y) * clamp(along, 0.0, 1.0);
    let crossings = span * width * 0.785398 / (found.voxel * found.voxel * found.voxel);
    let added = crossings * stride * fibre_absorbed_share() * HAIR_SKY_FIXED;
    let index = ((u32(found.box) * HAIR_SKY_SIDE + cell.z) * HAIR_SKY_SIDE * HAIR_SKY_SIDE + cell.y * HAIR_SKY_SIDE + cell.x) * 6u;
    atomicAdd(&hair_sky_density[index], u32(round(added.r)));
    atomicAdd(&hair_sky_density[index + 1u], u32(round(added.g)));
    atomicAdd(&hair_sky_density[index + 2u], u32(round(added.b)));
    // (ADR-974: and at its whole loss, for a light's shadow, the cone's: what a hair scatters
    // aside or back leaves the light's way, as the opacity maps count it)
    let lost = crossings * stride * fibre_loss() * HAIR_SKY_FIXED;
    atomicAdd(&hair_sky_density[index + 3u], u32(round(lost.r)));
    atomicAdd(&hair_sky_density[index + 4u], u32(round(lost.g)));
    atomicAdd(&hair_sky_density[index + 5u], u32(round(lost.b)));
}

@compute @workgroup_size(64)
fn cs_strand_lit(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let point = select(id.x, u32(mesh_vertices[strand_order_word(id.x)]), (draw.deform.z & 1u) != 0u);
    let vertex = select(point, point * 2u, (draw.deform.z & 2u) != 0u);
    let at = kept_strand_at(vertex);
    strand_curve_tangent(at);
    let centre = posed_out[at].xyz;
    hair_sky_splat(id.x, at, centre);
    let count = u32(scene.params.y);
    var shadowed = 0u;
    for (var slot = 0u; slot < count && shadowed < KEPT_STRAND_LIT; slot = slot + 1u) {
        let light = scene.lights[slot];
        if (light.shadow.z == 0u) {
            continue;
        }
        // (as `shade` reads it: the opaque maps a centimetre toward the light)
        let arrival = light_arrival(light, centre);
        let opaque = shadow_sample(light_view(light, centre), centre + arrival.to_light * 0.01);
        posed_out[at + 1u + shadowed].w = opaque;
        shadowed = shadowed + 1u;
    }
}

// ADR-974: after her box is walked, a kept point's share of each large light again, for a point in her
// near box: what is beyond her by the map from where the light's way leaves the box, and her own body and
// hair by the cone, started a voxel toward the light, past the strand's own. One share, in the place of
// the opaque one above; a fragment (`shade`) takes it for all that stands in the way. Once a point: a
// fragment of every ribbon marching its own was two thirds of the fibres' time again
@compute @workgroup_size(64)
fn cs_strand_boxed(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let point = select(id.x, u32(mesh_vertices[strand_order_word(id.x)]), (draw.deform.z & 1u) != 0u);
    let vertex = select(point, point * 2u, (draw.deform.z & 2u) != 0u);
    let at = kept_strand_at(vertex);
    let centre = posed_out[at].xyz;
    let found = hair_sky_place(centre);
    if (!body_box_near(found)) {
        return;
    }
    let count = u32(scene.params.y);
    var shadowed = 0u;
    for (var slot = 0u; slot < count && shadowed < KEPT_STRAND_LIT; slot = slot + 1u) {
        let light = scene.lights[slot];
        if (light.shadow.z == 0u) {
            continue;
        }
        let channel = shadowed;
        shadowed = shadowed + 1u;
        if (!boxes_light(light, centre, found)) {
            continue;
        }
        let to_light = light_arrival(light, centre).to_light;
        let beyond = shadow_sample(light_view(light, centre), body_box_exit(found, centre, to_light));
        var through = 0.0;
        if (beyond > 0.0) {
            through = body_cone_through(found, to_light, to_light, light.direction.w, length(light.position.xyz - centre)).x;
            // (and the hair the cone passes over, the voxel and three quarters nearest the strand, as
            // `boxed_shadow` has it: 5 cm, a whole lock. Left out, a strand under the lock's own
            // outer hair was lit as if it lay bare)
            let gap = 1.75 * found.voxel;
            let in_box = clamp(body_level_at(found.box, found.place + to_light * 0.875, 0u).r, 1e-4, 1.0);
            through = through * hair_gap_through(light, light_view(light, centre), centre, gap, pow(in_box, 1.75));
        }
        posed_out[at + 1u + channel].w = beyond * through;
    }
}

// ADR-950: a probe's distance moments, `mesh::probe_visibility`'s twin. They follow the grid's
// coefficients (and the next grid's) in its buffer, `PROBE_MOMENT_WORDS` vec4s a probe: its 8 × 8
// octahedral texels (y up) row by row, two a vec4, each the mean distance its rays that way
// travel and the mean square; a first mean below 0 marks a probe inside a solid
const PROBE_MOMENT_SIDE: u32 = 8u;
const PROBE_MOMENT_WORDS: u32 = 32u;
// `mesh::PROBE_LEAST_VISIBLE`
const PROBE_LEAST_VISIBLE: f32 = 0.05;

struct MomentTaps {
    texels: vec4<u32>,
    shares: vec4<f32>,
}

// where the moments start in the grid's buffer (in vec4s), after its coefficients and its next
// grid's
fn probe_moments_at(counts: vec3<u32>) -> u32 {
    let coefficients = counts.x * counts.y * counts.z * 9u;
    return select(coefficients, coefficients * 2u, scene.probe_counts.w == 1u);
}

// `mesh::octahedral_square`
fn octahedral_square(direction: vec3<f32>) -> vec2<f32> {
    let sum = abs(direction.x) + abs(direction.y) + abs(direction.z);
    var folded = vec2<f32>(0.0);
    if (sum > 0.0) {
        folded = vec2<f32>(direction.x, direction.z) / sum;
    }
    if (direction.y < 0.0) {
        let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), folded >= vec2<f32>(0.0));
        folded = (vec2<f32>(1.0) - abs(folded.yx)) * signs;
    }
    return folded * 0.5 + vec2<f32>(0.5);
}

// `mesh::probe_moment_taps`
fn probe_moment_taps(direction: vec3<f32>) -> MomentTaps {
    let side = f32(PROBE_MOMENT_SIDE);
    let at = clamp(octahedral_square(direction) * side - vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(side - 1.0));
    let low = min(vec2<u32>(floor(at)), vec2<u32>(PROBE_MOMENT_SIDE - 2u));
    let fraction = clamp(at - vec2<f32>(low), vec2<f32>(0.0), vec2<f32>(1.0));
    let first = low.y * PROBE_MOMENT_SIDE + low.x;
    var taps: MomentTaps;
    taps.texels = vec4<u32>(first, first + 1u, first + PROBE_MOMENT_SIDE, first + PROBE_MOMENT_SIDE + 1u);
    taps.shares = vec4<f32>(
        (1.0 - fraction.x) * (1.0 - fraction.y),
        fraction.x * (1.0 - fraction.y),
        (1.0 - fraction.x) * fraction.y,
        fraction.x * fraction.y);
    return taps;
}

// `mesh::probe_chebyshev`
fn probe_chebyshev(mean: f32, square: f32, distance: f32) -> f32 {
    if (distance <= mean) {
        return 1.0;
    }
    let variance = max(abs(square - mean * mean), 1e-4);
    let beyond = distance - mean;
    let bound = variance / (variance + beyond * beyond);
    return max(bound * bound * bound, PROBE_LEAST_VISIBLE);
}

// `mesh::probe_visibility`, of the four vec4s `taps` reads (`words`, in its order) and the probe's
// first mean (`first`): 0 inside a solid, 1 close by, else Chebyshev's bound at `distance`
fn probe_visible_by(first: f32, words: array<vec4<f32>, 4>, taps: MomentTaps, distance: f32) -> f32 {
    if (first < 0.0) {
        return 0.0;
    }
    if (distance < 1e-4) {
        return 1.0;
    }
    var mean = 0.0;
    var square = 0.0;
    for (var tap = 0u; tap < 4u; tap = tap + 1u) {
        let word = words[tap];
        let pair = select(word.xy, word.zw, (taps.texels[tap] & 1u) == 1u);
        mean = mean + taps.shares[tap] * pair.x;
        square = square + taps.shares[tap] * pair.y;
    }
    return probe_chebyshev(mean, square, distance);
}

// ADR-948: a probe grid relit on the card each frame from rays the game cast once. The relight
// group: `relight_data`, written when the game's patches or rays change: eight words of counts
// (the patches, the probes, where the offsets and the entries start, whether a next grid follows),
// then twelve numbers a patch (its centre, normal, albedo and the light it gives off of itself),
// then one more offset than probes (each probe's first entry), then ten words an entry (its
// surface_patch, its nine weights); `relight_scratch`, the relit grid's coefficients (nine a probe:
// every patch's light gathered, kept from frame to frame, each frame's one bounce more) and then
// each patch's light leaving it; `relight_out`, the game's grid copied in before the passes, the
// relit grid added to it (and to the next grid's) by the last
@group(1) @binding(20) var<storage, read> relight_data: array<u32>;
@group(1) @binding(21) var<storage, read_write> relight_scratch: array<vec4<f32>>;
@group(1) @binding(22) var<storage, read_write> relight_out: array<vec4<f32>>;

fn relight_number(at: u32) -> f32 {
    return bitcast<f32>(relight_data[at]);
}

fn relight_patch_vector(surface_patch: u32, part: u32) -> vec3<f32> {
    let at = 8u + surface_patch * 12u + part * 3u;
    return vec3<f32>(relight_number(at), relight_number(at + 1u), relight_number(at + 2u));
}

// the most of the light on it a patch gives off again (`mesh::RELIGHT_MOST_ALBEDO`): the
// bounces fed back frame by frame converge whatever albedo the game hands in
const RELIGHT_MOST_ALBEDO: f32 = 0.95;

fn relight_albedo(surface_patch: u32) -> vec3<f32> {
    return min(max(relight_patch_vector(surface_patch, 2u), vec3<f32>(0.0)), vec3<f32>(RELIGHT_MOST_ALBEDO));
}

// the light falling on a patch from the scene's lights, as `womanblend`'s bake and the colour
// pass light a surface there: each light's colour times its arrival (falloff and cone) times the
// cosine, and times its shadow map where it casts one (`cs_strand_lit`'s read)
fn relight_direct(surface_patch: u32) -> vec3<f32> {
    let centre = relight_patch_vector(surface_patch, 0u);
    let normal = relight_patch_vector(surface_patch, 1u);
    let point = centre + normal * 0.02;
    let count = u32(scene.params.y);
    var lit = vec3<f32>(0.0);
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        let light = scene.lights[slot];
        let arrival = light_arrival(light, point);
        let facing = dot(normal, arrival.to_light);
        if (facing <= 0.0 || arrival.amount <= 0.0) {
            continue;
        }
        var seen = 1.0;
        if (light.shadow.z > 0u) {
            seen = shadow_sample(light_view(light, point), point + arrival.to_light * 0.01);
        }
        lit = lit + light.color.rgb * (arrival.amount * facing * seen);
    }
    return lit;
}

// one probe's coefficients gathered from the patches' light, `leaving_at` where that starts in
// `relight_scratch`
fn relight_gather(probe: u32, leaving_at: u32) -> array<vec4<f32>, 9> {
    var sum: array<vec4<f32>, 9>;
    let offsets = relight_data[2u];
    let entries = relight_data[3u];
    let first = relight_data[offsets + probe];
    let last = relight_data[offsets + probe + 1u];
    for (var entry = first; entry < last; entry = entry + 1u) {
        let at = entries + entry * 10u;
        let light = relight_scratch[leaving_at + relight_data[at]];
        for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
            sum[coefficient] = sum[coefficient] + light * relight_number(at + 1u + coefficient);
        }
    }
    return sum;
}

// `ambient_here`'s lookup of the grid at a point, of the relit grid's coefficients (last frame's)
fn relight_grid_at(world: vec3<f32>, normal: vec3<f32>) -> array<vec4<f32>, 9> {
    var sum: array<vec4<f32>, 9>;
    let point = world + normal * scene.probe_origin.w;
    let counts = max(scene.probe_counts.xyz, vec3<u32>(1u));
    let last = counts - vec3<u32>(1u);
    let along = (point - scene.probe_origin.xyz) / scene.probe_spacing.xyz;
    let base = min(vec3<u32>(max(floor(along), vec3<f32>(0.0))), last);
    let fraction = clamp(along - vec3<f32>(base), vec3<f32>(0.0), vec3<f32>(1.0));
    var total = 0.0;
    for (var corner = 0u; corner < 8u; corner = corner + 1u) {
        let offset = vec3<u32>(corner & 1u, (corner >> 1u) & 1u, (corner >> 2u) & 1u);
        let node = min(base + offset, last);
        let shares = select(vec3<f32>(1.0) - fraction, fraction, offset == vec3<u32>(1u));
        let trilinear = shares.x * shares.y * shares.z;
        let toward = scene.probe_origin.xyz + vec3<f32>(node) * scene.probe_spacing.xyz - point;
        let distance = length(toward);
        var facing = 1.0;
        if (distance > 1e-4) {
            facing = dot(toward, normal) / distance;
        }
        let half_facing = (facing + 1.0) * 0.5;
        let probe = node.x + counts.x * (node.y + counts.y * node.z);
        // (by what stands between, as `ambient_here` weighs it: the moments ride in
        // `relight_out`, the game's grid copied in whole before the passes, ADR-950)
        var visible = 1.0;
        if (scene.probe_reach_high.w > 0.5) {
            let at = probe_moments_at(counts) + probe * PROBE_MOMENT_WORDS;
            let taps = probe_moment_taps(-toward / max(distance, 1e-6));
            visible = probe_visible_by(
                relight_out[at].x,
                array<vec4<f32>, 4>(
                    relight_out[at + taps.texels.x / 2u],
                    relight_out[at + taps.texels.y / 2u],
                    relight_out[at + taps.texels.z / 2u],
                    relight_out[at + taps.texels.w / 2u]),
                taps,
                distance);
        }
        let weight = trilinear * (half_facing * half_facing + 0.2) * visible;
        if (weight <= 0.0) {
            continue;
        }
        let start = probe * 9u;
        for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
            sum[coefficient] = sum[coefficient] + weight * relight_scratch[start + coefficient];
        }
        total = total + weight;
    }
    for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
        sum[coefficient] = sum[coefficient] / max(total, 1e-6);
    }
    return sum;
}

// 1: each patch's light leaving it: its own (the sky's on it), and its albedo times the scene's
// lights' light on it and the relit grid's where it stands (last frame's: one bounce more than
// it held), the irradiance over π (`sh_irradiance`)
@compute @workgroup_size(64)
fn cs_relight_leaving(@builtin(global_invocation_id) id: vec3<u32>) {
    // (this frame's slice of the patches, from header word 5)
    let surface_patch = relight_data[5u] + id.x;
    if (surface_patch >= relight_data[0u]) {
        return;
    }
    let normal = relight_patch_vector(surface_patch, 1u);
    let bounced = sh_irradiance(relight_grid_at(relight_patch_vector(surface_patch, 0u), normal), normal);
    let falling = relight_direct(surface_patch) + max(bounced, vec3<f32>(0.0));
    let leaving = relight_patch_vector(surface_patch, 3u) + relight_albedo(surface_patch) * falling;
    relight_scratch[relight_data[1u] * 9u + surface_patch] = vec4<f32>(leaving, 0.0);
}

// 2: the patches' light gathered by each probe: the relit grid, kept for the next frame
@compute @workgroup_size(64)
fn cs_relight_gather(@builtin(global_invocation_id) id: vec3<u32>) {
    // (this frame's slice of the probes, from header word 6)
    let probes = relight_data[1u];
    let probe = relight_data[6u] + id.x;
    if (probe >= probes) {
        return;
    }
    let sum = relight_gather(probe, probes * 9u);
    for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
        relight_scratch[probe * 9u + coefficient] = sum[coefficient];
    }
}

// 3: the relit grid added to the game's, and to its next grid's
@compute @workgroup_size(64)
fn cs_relight_add(@builtin(global_invocation_id) id: vec3<u32>) {
    let probes = relight_data[1u];
    if (id.x >= probes) {
        return;
    }
    for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
        let at = id.x * 9u + coefficient;
        let relit = relight_scratch[at];
        relight_out[at] = relight_out[at] + relit;
        if (relight_data[4u] == 1u) {
            relight_out[probes * 9u + at] = relight_out[probes * 9u + at] + relit;
        }
    }
}

// a pressed mesh's squeezed skin relaxed (ADR-822), from two buffers (the contact group may hold
// only eight storage buffers): its indices (the point and vertex counts, each vertex's point, each
// point's first vertex, each point's ring as `points + 1` offsets, then the rings) and its vec4s
// (each point at rest: its offset from its ring's centroid along its normal and across its frame's
// two tangents, its ring's mean edge length; then the frame's work, three a point: as posed with
// its squeeze mask in w, then two halves relaxed between)
@group(3) @binding(17) var<storage, read> ring_index: array<u32>;
@group(3) @binding(18) var<storage, read_write> ring_data: array<vec4<f32>>;
// each pass moves a squeezed point this share of the way to where its ring puts it
const RELAX_STEP: f32 = 0.5;
// the squeeze (its ring's edges posed against rest) the relax begins at, and is whole by
const SQUEEZE_FROM: f32 = 0.95;
const SQUEEZE_WHOLE: f32 = 0.75;
// the furthest a point slides from where its bones put it (it carries the textures with it)
const RELAX_SLIDE: f32 = 0.015;

fn ring_point_count() -> u32 {
    return ring_index[0];
}

// (the scene's ring, ADR-852: one for every pressed draw of the scene, its points welded across
// draws of one skin. Its per-vertex tables (the welds here, the cage's parents, strengths and
// shares) hold the ringed draws' vertices alone, each draw's from `ring_start()`; a point's first
// vertex is a place in the posed buffer)
const RING_NONE: u32 = 0xffffffffu;

// where this draw's vertices start in the ring's per-vertex tables, `RING_NONE` when it has no ring
// (`DrawU::loose`'s fourth word, ADR-852 amended)
fn ring_start() -> u32 {
    return bitcast<u32>(draw.loose.w);
}

fn ring_weld(table_slot: u32) -> u32 {
    return ring_index[2u + table_slot];
}

// this draw's vertex `vertex`'s point in the scene's ring, `RING_NONE` when the draw has none
fn ring_point_of(vertex: u32) -> u32 {
    if (ring_point_count() == 0u || ring_start() == RING_NONE) {
        return RING_NONE;
    }
    return ring_weld(ring_start() + vertex);
}

fn ring_rep(point: u32) -> u32 {
    return ring_index[2u + ring_index[1] + point];
}

fn ring_offset(at: u32) -> u32 {
    return ring_index[2u + ring_index[1] + ring_index[0] + at];
}

fn ring_neighbour(slot: u32) -> u32 {
    return ring_index[3u + ring_index[1] + 2u * ring_index[0] + slot];
}

// a point's place at rest (after the rest offsets)
fn ring_rest_place(point: u32) -> vec3<f32> {
    return ring_data[ring_point_count() + point].xyz;
}

// work slot `at` (0 … 3 points): as posed, then the two halves (after the rest places)
fn ring_work(at: u32) -> vec4<f32> {
    return ring_data[2u * ring_point_count() + at];
}

fn ring_set_work(at: u32, value: vec4<f32>) {
    ring_data[2u * ring_point_count() + at] = value;
}

// a point's posed place and the normal its bones and keys carry there
fn ring_posed(point: u32) -> vec3<f32> {
    return posed_out[ring_rep(point) * POSED_STRIDE].xyz;
}

fn ring_carried(point: u32) -> vec3<f32> {
    return safe_normalize(posed_out[ring_rep(point) * POSED_STRIDE + 1u].xyz);
}

// how far a point's keys moved it this frame (`cs_contact_depth`)
fn ring_keyed(point: u32) -> vec3<f32> {
    let at = ring_rep(point) * POSED_STRIDE;
    return key_move_read(vec2<f32>(posed_out[at + 3u].w, posed_out[at + 4u].w));
}

// each point as posed, into the work and both its halves (a point the relax leaves where it is is
// never written by its passes: both halves already hold it, `ring_relax`)
@compute @workgroup_size(64)
fn cs_relax_gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = ring_point_count();
    if (id.x >= count) {
        return;
    }
    let at = vec4<f32>(ring_posed(id.x), 0.0);
    ring_set_work(id.x, at);
    ring_set_work(count + id.x, at);
    ring_set_work(2u * count + id.x, at);
}

// each point's squeeze: its most squeezed ring edge, posed against that edge at rest (skin squeezed
// one way is often stretched the other, so a mean stays near whole where it buckles), as a mask
// rising from nothing at `SQUEEZE_FROM` to whole at `SQUEEZE_WHOLE`. The lesser of two: as posed,
// and as its bones alone pose it, its keys' moves taken out. A key that squeezes is a shape made on
// purpose (a shut lid), not skinning's buckle, and stays whole where skin is held to its bones'
// own motion (`skin_held`); elsewhere the two are one
@compute @workgroup_size(64)
fn cs_relax_mask(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = ring_point_count();
    if (id.x >= count) {
        return;
    }
    let start = ring_offset(id.x);
    let end = ring_offset(id.x + 1u);
    let rest = ring_data[id.x].w;
    if (end <= start || rest <= 0.0) {
        return;
    }
    let here = ring_work(id.x);
    let home = ring_rest_place(id.x);
    let keyed = ring_keyed(id.x);
    var squeeze = 1.0;
    var bones_squeeze = 1.0;
    for (var slot = start; slot < end; slot = slot + 1u) {
        let other = ring_neighbour(slot);
        let at_rest = length(ring_rest_place(other) - home);
        if (at_rest > 1e-6) {
            let edge = ring_work(other).xyz - here.xyz;
            squeeze = min(squeeze, length(edge) / at_rest);
            bones_squeeze = min(bones_squeeze, length(edge - ring_keyed(other) + keyed) / at_rest);
        }
    }
    squeeze = max(squeeze, bones_squeeze);
    ring_set_work(id.x, vec4<f32>(here.xyz, 1.0 - smoothstep(SQUEEZE_WHOLE, SQUEEZE_FROM, squeeze)));
}

// one relax pass from one half of the work into the other: a squeezed point moved toward its
// ring's centroid plus its rest offset, turned into its posed frame, by its mask
fn ring_relax(id: u32, read_half: u32, write_half: u32) {
    let count = ring_point_count();
    if (id >= count) {
        return;
    }
    let here = ring_work(read_half * count + id).xyz;
    let posed = ring_work(id);
    let start = ring_offset(id);
    let end = ring_offset(id + 1u);
    // (a point not squeezed stays as posed: both halves hold that from the gather, so it is not
    // copied from one to the other each pass, 48 a frame over every point of her skin)
    if (posed.w <= 0.0 || end <= start) {
        return;
    }
    var centroid = vec3<f32>(0.0);
    for (var slot = start; slot < end; slot = slot + 1u) {
        centroid = centroid + ring_work(read_half * count + ring_neighbour(slot)).xyz;
    }
    centroid = centroid / f32(end - start);
    let normal = ring_carried(id);
    let toward = ring_work(read_half * count + ring_neighbour(start)).xyz - here;
    let tangent = safe_normalize(toward - normal * dot(toward, normal));
    let other = cross(normal, tangent);
    let rest = ring_data[id];
    let wanted = centroid + normal * rest.x + tangent * rest.y + other * rest.z;
    let moved = here + (wanted - here) * (posed.w * RELAX_STEP);
    let slide = moved - posed.xyz;
    let far = length(slide);
    var placed = moved;
    if (far > RELAX_SLIDE) {
        placed = posed.xyz + slide * (RELAX_SLIDE / far);
    }
    ring_set_work(write_half * count + id, vec4<f32>(placed, 0.0));
}

@compute @workgroup_size(64)
fn cs_relax_even(@builtin(global_invocation_id) id: vec3<u32>) {
    ring_relax(id.x, 1u, 2u);
}

@compute @workgroup_size(64)
fn cs_relax_odd(@builtin(global_invocation_id) id: vec3<u32>) {
    ring_relax(id.x, 2u, 1u);
}

// each vertex back at its point's relaxed place (the passes end in the first half)
@compute @workgroup_size(64)
fn cs_relax_scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let point = ring_point_of(id.x);
    if (point == RING_NONE) {
        return;
    }
    posed_out[(draw.deform.y + id.x) * POSED_STRIDE] = vec4<f32>(ring_work(ring_point_count() + point).xyz, 1.0);
}

// ADR-951: Delta Mush over the skinned surface, smoothed on its base mesh's cage. The cage follows
// the scene ring in its two buffers (`compose_cage`): in the index, its point count, its passes,
// where its vertices' words start (from its first), its points' neighbours as offsets and
// neighbours, then five words a table slot (a ringed draw's vertex from its `ring_start()`: four
// parents, `RING_NONE` first for one not mushed, and its strength's bits); in the data, after the
// ring's seven vec4 a point, each cage point at rest (its smoothed rest place's mean and mean square
// length), two halves of four vec4 a point for the frame's field, and each table slot's four shares.
//
// The field a point (all premultiplied by its weight, 1 where its own vertex gave it, 0 where none
// did, smoothed with it): `x uᵀ` (nine), `x`, `|x|²` and the weight, `x` the vertex skinned without
// its keys from its draw's origin and `u` its rest place. A vertex's fit, from its parents' fields
// blended by its shares: the turn `R` that best carries its rest neighbourhood onto its posed one
// (the rotation of the cross-covariance, Müller et al. 2016's iteration from its bones' own turn),
// its quality (Procrustes correlation, 1 where the neighbourhood moved rigidly), and the surface
// `R (u - mean u) + mean x`. Its skin is moved toward that surface by its strength and its trust
// in the fit (`MUSH_TRUST_FROM` … `MUSH_TRUST_WHOLE`); its keys stay carried by its bones' turn.
const MUSH_TRUST_FROM: f32 = 0.85;
const MUSH_TRUST_WHOLE: f32 = 0.95;
const MUSH_TURN_PASSES: u32 = 8u;

fn mush_at() -> u32 {
    let points = ring_point_count();
    return 3u + ring_index[1] + 2u * points + ring_offset(points);
}

fn mush_points() -> u32 {
    if (ring_point_count() == 0u) {
        return 0u;
    }
    return ring_index[mush_at()];
}

fn mush_steps() -> u32 {
    return ring_index[mush_at() + 1u];
}

fn mush_offset(point: u32) -> u32 {
    return ring_index[mush_at() + 3u + point];
}

fn mush_neighbour(slot: u32) -> u32 {
    return ring_index[mush_at() + 4u + mush_points() + slot];
}

// scene vertex `vertex`'s parents and its strength
fn mush_parents(table_slot: u32) -> vec4<u32> {
    let at = mush_at() + ring_index[mush_at() + 2u] + table_slot * 5u;
    return vec4<u32>(ring_index[at], ring_index[at + 1u], ring_index[at + 2u], ring_index[at + 3u]);
}

fn mush_strength(table_slot: u32) -> f32 {
    return bitcast<f32>(ring_index[mush_at() + ring_index[mush_at() + 2u] + table_slot * 5u + 4u]);
}

fn mush_data_at() -> u32 {
    return 7u * ring_point_count();
}

fn mush_rest(point: u32) -> vec4<f32> {
    return ring_data[mush_data_at() + point];
}

fn mush_field_at(half: u32, point: u32, part: u32) -> u32 {
    let count = mush_points();
    return mush_data_at() + count + (half * count + point) * 4u + part;
}

fn mush_shares(table_slot: u32) -> vec4<f32> {
    return ring_data[mush_data_at() + 9u * mush_points() + table_slot];
}

// each cage point's field cleared: a point no vertex of its own gathers into stays empty
@compute @workgroup_size(64)
fn cs_mush_clear(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= mush_points()) {
        return;
    }
    for (var part = 0u; part < 4u; part = part + 1u) {
        ring_data[mush_field_at(0u, id.x, part)] = vec4<f32>(0.0);
    }
}

// a vertex skinned without its keys, from its draw's origin (the field's sums stay small)
fn mush_keyless(input: VertexIn, posed: Posed) -> vec3<f32> {
    return (posed.matrix * vec4<f32>(input.position, 1.0)).xyz - draw.model[3].xyz;
}

// each base point's field from its own vertex (its copies at seams write the same)
@compute @workgroup_size(64)
fn cs_mush_gather(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w || mush_points() == 0u || ring_start() == RING_NONE) {
        return;
    }
    let table_slot = ring_start() + id.x;
    let parents = mush_parents(table_slot);
    if (parents.x == RING_NONE || mush_shares(table_slot).x < 0.999) {
        return;
    }
    let input = vertex_at(id.x);
    let x = mush_keyless(input, pose(input));
    let u = input.position;
    ring_data[mush_field_at(0u, parents.x, 0u)] = vec4<f32>(x.x * u.x, x.x * u.y, x.x * u.z, x.y * u.x);
    ring_data[mush_field_at(0u, parents.x, 1u)] = vec4<f32>(x.y * u.y, x.y * u.z, x.z * u.x, x.z * u.y);
    ring_data[mush_field_at(0u, parents.x, 2u)] = vec4<f32>(x.z * u.z, x.x, x.y, x.z);
    ring_data[mush_field_at(0u, parents.x, 3u)] = vec4<f32>(dot(x, x), 1.0, 0.0, 0.0);
}

// one smoothing pass from one half into the other: half itself, half its neighbours' mean
fn mush_smooth(point: u32, read_half: u32, write_half: u32) {
    if (point >= mush_points()) {
        return;
    }
    let start = mush_offset(point);
    let end = mush_offset(point + 1u);
    for (var part = 0u; part < 4u; part = part + 1u) {
        var value = ring_data[mush_field_at(read_half, point, part)];
        if (end > start) {
            var total = vec4<f32>(0.0);
            for (var slot = start; slot < end; slot = slot + 1u) {
                total = total + ring_data[mush_field_at(read_half, mush_neighbour(slot), part)];
            }
            value = 0.5 * value + 0.5 * total / f32(end - start);
        }
        ring_data[mush_field_at(write_half, point, part)] = value;
    }
}

@compute @workgroup_size(64)
fn cs_mush_even(@builtin(global_invocation_id) id: vec3<u32>) {
    mush_smooth(id.x, 0u, 1u);
}

@compute @workgroup_size(64)
fn cs_mush_odd(@builtin(global_invocation_id) id: vec3<u32>) {
    mush_smooth(id.x, 1u, 0u);
}

fn quaternion_matrix(turn: vec4<f32>) -> mat3x3<f32> {
    let x = turn.x;
    let y = turn.y;
    let z = turn.z;
    let w = turn.w;
    return mat3x3<f32>(
        vec3<f32>(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3<f32>(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3<f32>(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)));
}

// a rotation matrix's quaternion (Shepperd's: from its largest diagonal term)
fn matrix_quaternion(turn: mat3x3<f32>) -> vec4<f32> {
    let trace = turn[0].x + turn[1].y + turn[2].z;
    var made: vec4<f32>;
    if (trace > 0.0) {
        let s = sqrt(trace + 1.0) * 2.0;
        made = vec4<f32>((turn[1].z - turn[2].y) / s, (turn[2].x - turn[0].z) / s, (turn[0].y - turn[1].x) / s, 0.25 * s);
    } else if (turn[0].x > turn[1].y && turn[0].x > turn[2].z) {
        let s = sqrt(1.0 + turn[0].x - turn[1].y - turn[2].z) * 2.0;
        made = vec4<f32>(0.25 * s, (turn[1].x + turn[0].y) / s, (turn[2].x + turn[0].z) / s, (turn[1].z - turn[2].y) / s);
    } else if (turn[1].y > turn[2].z) {
        let s = sqrt(1.0 + turn[1].y - turn[0].x - turn[2].z) * 2.0;
        made = vec4<f32>((turn[1].x + turn[0].y) / s, 0.25 * s, (turn[2].y + turn[1].z) / s, (turn[2].x - turn[0].z) / s);
    } else {
        let s = sqrt(1.0 + turn[2].z - turn[0].x - turn[1].y) * 2.0;
        made = vec4<f32>((turn[2].x + turn[0].z) / s, (turn[2].y + turn[1].z) / s, 0.25 * s, (turn[0].y - turn[1].x) / s);
    }
    return normalize(made);
}

fn quaternion_product(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(a.w * b.xyz + b.w * a.xyz + cross(a.xyz, b.xyz), a.w * b.w - dot(a.xyz, b.xyz));
}

// the rotation of `spread` (its polar factor), from `start` (Müller et al. 2016, "A Robust Method to
// Extract the Rotational Part of Deformations": each pass turns toward the columns it lags)
fn polar_turn(spread: mat3x3<f32>, start: mat3x3<f32>) -> mat3x3<f32> {
    var turn = matrix_quaternion(start);
    for (var round = 0u; round < MUSH_TURN_PASSES; round = round + 1u) {
        let now = quaternion_matrix(turn);
        let along = dot(now[0], spread[0]) + dot(now[1], spread[1]) + dot(now[2], spread[2]);
        let omega = (cross(now[0], spread[0]) + cross(now[1], spread[1]) + cross(now[2], spread[2]))
            / (abs(along) + 1e-20);
        let angle = length(omega);
        if (angle < 1e-7) {
            break;
        }
        let half = 0.5 * angle;
        turn = normalize(quaternion_product(vec4<f32>(omega / angle * sin(half), cos(half)), turn));
    }
    return quaternion_matrix(turn);
}

// each vertex placed by its parents' fit, trusted as far as the fit is good
@compute @workgroup_size(64)
fn cs_mush_place(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w || mush_points() == 0u || ring_start() == RING_NONE) {
        return;
    }
    // (its place in the ring's per-vertex tables, and in the posed buffer)
    let table_slot = ring_start() + id.x;
    let vertex = draw.deform.y + id.x;
    let parents = mush_parents(table_slot);
    let strength = mush_strength(table_slot);
    if (parents.x == RING_NONE || strength <= 0.0) {
        return;
    }
    let shares = mush_shares(table_slot);
    let half = mush_steps() % 2u;
    var field = array<vec4<f32>, 4>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    var rest = vec4<f32>(0.0);
    var total = 0.0;
    for (var slot = 0u; slot < 4u; slot = slot + 1u) {
        let share = shares[slot];
        let point = parents[slot];
        if (share <= 0.0) {
            continue;
        }
        let weight = ring_data[mush_field_at(half, point, 3u)].y;
        if (weight < 1e-6) {
            continue;
        }
        for (var part = 0u; part < 4u; part = part + 1u) {
            field[part] = field[part] + ring_data[mush_field_at(half, point, part)] * (share / weight);
        }
        rest = rest + mush_rest(point) * share;
        total = total + share;
    }
    if (total < 0.5) {
        return;
    }
    let mean_x = field[2].yzw / total;
    let mean_u = rest.xyz / total;
    // (the cross-covariance's columns: x uᵀ's, less the means')
    let spread = mat3x3<f32>(
        vec3<f32>(field[0].x, field[0].w, field[1].z) / total - mean_x * mean_u.x,
        vec3<f32>(field[0].y, field[1].x, field[1].w) / total - mean_x * mean_u.y,
        vec3<f32>(field[0].z, field[1].y, field[2].x) / total - mean_x * mean_u.z);
    let input = vertex_at(id.x);
    let posed = pose(input);
    // (its bones' own turn: its matrix's columns made square, the model's scale left out)
    let first = safe_normalize(posed.matrix[0].xyz);
    let second = safe_normalize(posed.matrix[1].xyz - first * dot(first, posed.matrix[1].xyz));
    let bones = mat3x3<f32>(first, second, cross(first, second));
    if (dot(bones[2], posed.matrix[2].xyz) <= 0.0) {
        return;
    }
    let turn = polar_turn(spread, bones);
    let fitted = dot(turn[0], spread[0]) + dot(turn[1], spread[1]) + dot(turn[2], spread[2]);
    let posed_spread = field[3].x / total - dot(mean_x, mean_x);
    let rest_spread = rest.w / total - dot(mean_u, mean_u);
    let quality = fitted / sqrt(max(posed_spread * rest_spread, 1e-30));
    let trust = clamp(strength, 0.0, 1.0) * smoothstep(MUSH_TRUST_FROM, MUSH_TRUST_WHOLE, quality);
    if (trust <= 0.0) {
        return;
    }
    let mushed = turn * (input.position - mean_u) + mean_x;
    let at = vertex * POSED_STRIDE;
    posed_out[at] = vec4<f32>(posed_out[at].xyz + (mushed - mush_keyless(input, posed)) * trust, 1.0);
    // (its normal and tangent turned as far by the fit's turn past its bones')
    let relative = turn * transpose(bones);
    let normal = posed_out[at + 1u].xyz;
    posed_out[at + 1u] = vec4<f32>(safe_normalize(mix(normal, relative * normal, trust)), 0.0);
    let tangent = posed_out[at + 2u];
    posed_out[at + 2u] = vec4<f32>(safe_normalize(mix(tangent.xyz, relative * tangent.xyz, trust)), tangent.w);
}

// pass B: each posed vertex pressed (`mesh::deform_by_contacts`), its tangent kept square to its
// new normal
@compute @workgroup_size(64)
fn cs_contact_deform(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    var point = posed_out[at].xyz;
    var normal = posed_out[at + 1u].xyz;
    let tangent = posed_out[at + 2u];
    let softness = contact_softness(id.x);
    if (softness <= 0.0) {
        // (no patch here: its seed for the ring along the skin written every frame all the same)
        let point = ring_point_of(id.x);
        if (point != RING_NONE && ring_rep(point) == draw.deform.y + id.x) {
            ring_set_work(3u * ring_point_count() + point, vec4<f32>(SKIN_RING_FAR, 0.0, 0.0, 0.0));
        }
        return;
    }
    let input = vertex_at(id.x);
    let count = min(contact_list.count.x, 64u);
    // (the ring along the skin, ADR-849, for a mesh with rings: its patch and ring here, lifted
    // later; a mesh with none is ringed straight to the contact, below)
    let ring_point = ring_point_of(id.x);
    let along = ring_point != RING_NONE;
    var in_patch = false;
    var crest_here = 0.0;
    var width_here = 0.0;
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        // (as far as skin can be squashed, never a raw depth: `mesh::deform_by_contacts`)
        let depth = min(bitcast<f32>(atomicLoad(&contact_depths[slot])), MAX_SQUASH);
        let reached = contact_distance(slot, point);
        // (a contact that presses nothing, with no drag, and lies past its edge band from here
        // moves nothing here: its eased edge is the surface itself, its inset, ring and turn
        // nothing. Passed by before its limbs are read, the dearest test here: most contacts
        // are far from most of her)
        if (depth == 0.0 && all(contact_list.shapes[slot * 7u + 2u].xyz == vec3<f32>(0.0))
            && reached.w - vertex_standoff(id.x, input) >= EDGE_BAND) {
            continue;
        }
        // (a garment's contact pushes garments out, never her skin in, ADR-839)
        if (contact_skipped(slot, input) || contact_garment(slot)) {
            continue;
        }
        // (stopping its standoff short of the surface: hair lying between, ADR-824)
        let measured = vec4<f32>(reached.xyz, reached.w - vertex_standoff(id.x, input));
        // (how much it acts here: on its `:within` side only, `mesh::within_weight`, ADR-816)
        let weight = contact_within(slot, point);
        if (weight <= 0.0) {
            continue;
        }
        let out = measured.xyz;
        let distance = measured.w;
        // a garment (ADR-839, amended): pressed as the skin under it is, its eased band and its ring
        // with it, a cover's standoff short of the contact (`vertex_standoff`), so the two stay one
        // surface round a hand; only the firm inset is flesh's alone. Laid flat while her skin round
        // it eased in and rose in a ring, her breast came up through the cup round her hand
        // (womanblend-67, 2026-11-28, docs/film/bikini-67/rub-2026-11-28/)
        let cloth = (draw.flags.y & 8192u) != 0u;
        // (`mesh::deform_by_contacts`: the patch's edge eased over a band, a firm part sunk a
        // little behind the surface, the ring rising from nothing at the edge)
        let band = EDGE_BAND + EDGE_SPREAD * depth;
        let eased = smooth_outside(distance, band);
        let into = 1.0 - smoothstep(-band, band, distance);
        let inset = select(FIRM_INSET * depth * clamp(1.0 - softness / FIRM_SOFTNESS, 0.0, 1.0) * into, 0.0, cloth);
        // (a contact's own `:squash` lays firmer skin further, ADR-973)
        let most = max(MAX_SQUASH * softness, contact_list.shapes[slot * 7u + 6u].y);
        let moved = min(eased - distance - inset, most) * weight;
        var lift = 0.0;
        var slope = 0.0;
        if (along) {
            if (into * weight > 0.5 && depth > 0.0) {
                in_patch = true;
                let crest = RING_LIFT * softness * depth * weight;
                if (crest > crest_here) {
                    crest_here = crest;
                    width_here = (RING_WIDTH + SKIN_RING_SPREAD * depth) * (0.5 + softness);
                }
            }
        } else if (depth > 0.0 && distance > 0.0) {
            let width = (RING_WIDTH + RING_SPREAD * depth) * (0.5 + softness);
            let reach = distance / width;
            if (reach < 3.0) {
                let crest = RING_LIFT * softness * depth;
                let fall = exp(0.5 - reach * reach) * 1.41421356;
                lift = crest * reach * fall * weight;
                slope = crest / width * fall * (1.0 - 2.0 * reach * reach) * weight;
            }
        }
        let sideways = out - normal * dot(out, normal);
        point = point + out * moved + normal * lift;
        // (its `:drag`: wholly inside the patch, less through its edge and ring)
        let reach = (RING_WIDTH + RING_SPREAD * depth) * (0.5 + softness);
        let outside = max(distance, 0.0) / reach;
        let held = (into + (1.0 - into) * exp(-outside * outside)) * weight;
        point = point + contact_list.shapes[slot * 7u + 2u].xyz * held;
        let turned = safe_normalize(normal + (-out - normal) * into * weight);
        if (dot(sideways, sideways) > 1e-8) {
            normal = safe_normalize(turned - safe_normalize(sideways) * slope);
        } else {
            normal = turned;
        }
    }
    posed_out[at] = vec4<f32>(point, 1.0);
    posed_out[at + 1u] = vec4<f32>(normal, 0.0);
    posed_out[at + 2u] = vec4<f32>(safe_normalize(tangent.xyz - normal * dot(normal, tangent.xyz)), tangent.w);
    if (along) {
        if (ring_rep(ring_point) == draw.deform.y + id.x) {
            ring_set_work(3u * ring_point_count() + ring_point,
                vec4<f32>(select(SKIN_RING_FAR, 0.0, in_patch), select(0.0, crest_here, in_patch), width_here, 0.0));
        }
    }
}
// The press made unable to fold its skin (ADR-844). `cs_contact_deform` moves each vertex on its
// own, along the contact's direction by its own distance: where her skin curves into a fold (the top
// of her inner thigh into her groin) points on both sides of the curve were laid onto one strip of
// the contact's plane and the triangles between them turned over, and the fold cast the lamp's
// shadow as a dark crease. So the press is taken as a displacement a point (what it moved each
// point by, against where the relax left it), that field smoothed over the skin's rings
// `PRESS_SMOOTH_ITERATIONS` times (`PRESS_SMOOTH_STEP` of the way to its ring's mean a pass, the
// pressed area grown by a ring a pass, so its edge eases out too), and each vertex put back where
// the relax left its point plus its point's smoothed displacement. A field smoothed this way changes
// slowly from point to point, so neighbours on two sides of a curve can no longer land together.
const PRESS_SMOOTH_STEP: f32 = 0.5;

// each point's press: where the press put its vertex less where the relax left it (the work's first
// half), into the work's posed slots, `w` whether it moved
@compute @workgroup_size(64)
fn cs_press_gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = ring_point_count();
    if (id.x >= count) {
        return;
    }
    let before = ring_work(count + id.x).xyz;
    let after = ring_posed(id.x);
    let moved = after - before;
    ring_set_work(id.x, vec4<f32>(moved, select(0.0, 1.0, dot(moved, moved) > 1e-14)));
}

// one smoothing pass of the press field from one set of slots into another: a point in or beside
// the pressed area moved toward its ring's mean
fn press_smooth(id: u32, read_from: u32, write_to: u32) {
    let count = ring_point_count();
    if (id >= count) {
        return;
    }
    let here = ring_work(read_from + id);
    let start = ring_offset(id);
    let end = ring_offset(id + 1u);
    if (end <= start) {
        ring_set_work(write_to + id, here);
        return;
    }
    var mean = vec3<f32>(0.0);
    var near = here.w;
    for (var slot = start; slot < end; slot = slot + 1u) {
        let other = ring_work(read_from + ring_neighbour(slot));
        mean = mean + other.xyz;
        near = max(near, other.w);
    }
    mean = mean / f32(end - start);
    if (near <= 0.0) {
        ring_set_work(write_to + id, here);
        return;
    }
    ring_set_work(write_to + id, vec4<f32>(here.xyz + (mean - here.xyz) * PRESS_SMOOTH_STEP, near));
}

@compute @workgroup_size(64)
fn cs_press_smooth_out(@builtin(global_invocation_id) id: vec3<u32>) {
    press_smooth(id.x, 0u, 2u * ring_point_count());
}

@compute @workgroup_size(64)
fn cs_press_smooth_back(@builtin(global_invocation_id) id: vec3<u32>) {
    press_smooth(id.x, 2u * ring_point_count(), 0u);
}

// each vertex where the relax left its point plus its point's smoothed press (the passes end in the
// posed slots)
@compute @workgroup_size(64)
fn cs_press_scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let count = ring_point_count();
    let point = ring_point_of(id.x);
    if (point == RING_NONE) {
        return;
    }
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    posed_out[at] = vec4<f32>(ring_work(count + point).xyz + ring_work(point).xyz, 1.0);
}

// the ring along the skin (ADR-849): one pass of each point's distance from the nearest pressed patch
// (its seed `x`, the patch's crest `y` and width `z`), from the work's fourth set into its fifth or back
// Pass `step` of the spread: when the pass before it changed no point, its two sets are the same
// and this pass would only copy one onto the other, so it returns at once (and changes nothing, so
// every pass after it returns too): the sets end as they would after every pass, bit for bit
fn skin_ring_spread(id: u32, read_from: u32, write_to: u32, step: u32) {
    let count = ring_point_count();
    if (id >= count) {
        return;
    }
    if (step > 0u && atomicLoad(&contact_depths[RING_CHANGED + step - 1u]) == 0u) {
        return;
    }
    var best = ring_work(read_from * count + id);
    var changed = false;
    let here = ring_posed(id);
    let start = ring_offset(id);
    let end = ring_offset(id + 1u);
    for (var slot = start; slot < end; slot = slot + 1u) {
        let other = ring_neighbour(slot);
        let seen = ring_work(read_from * count + other);
        if (seen.x < SKIN_RING_FAR) {
            let reached = seen.x + length(ring_posed(other) - here);
            if (reached < best.x) {
                best = vec4<f32>(reached, seen.y, seen.z, 0.0);
                changed = true;
            }
        }
    }
    ring_set_work(write_to * count + id, best);
    if (changed) {
        atomicStore(&contact_depths[RING_CHANGED + step], 1u);
    }
}

// (each kind's pass number from the other kind's count: the out passes are 0, 2, 4 …, the back
// passes 1, 3, 5 …; the first thread counts its own pass for the other kind)
@compute @workgroup_size(64)
fn cs_skin_ring_out(@builtin(global_invocation_id) id: vec3<u32>) {
    let step = 2u * atomicLoad(&contact_depths[RING_BACK_BEGUN]);
    if (id.x == 0u) {
        atomicAdd(&contact_depths[RING_OUT_BEGUN], 1u);
    }
    skin_ring_spread(id.x, 3u, 4u, step);
}

@compute @workgroup_size(64)
fn cs_skin_ring_back(@builtin(global_invocation_id) id: vec3<u32>) {
    let step = 2u * atomicLoad(&contact_depths[RING_OUT_BEGUN]) - 1u;
    if (id.x == 0u) {
        atomicAdd(&contact_depths[RING_BACK_BEGUN], 1u);
    }
    skin_ring_spread(id.x, 4u, 3u, step);
}

// the ring's lift at a point `seed` (distance along the skin, crest, width): rising from nothing at
// the patch's edge to its crest a little out, gone by three widths (`mesh::deform_by_contacts`' shape)
fn skin_ring_height(seed: vec4<f32>) -> f32 {
    if (seed.y <= 0.0 || seed.z <= 0.0 || seed.x <= 0.0 || seed.x >= SKIN_RING_FAR) {
        return 0.0;
    }
    let reach = seed.x / seed.z;
    if (reach >= 3.0) {
        return 0.0;
    }
    return seed.y * reach * exp(0.5 - reach * reach) * 1.41421356;
}

// each point's ring: its lift and slope (the lift's gradient across its normal, over its ring of
// points), into the work's fifth set, while nothing moves (read by `cs_skin_ring_lift`: a vertex
// lifted while its neighbours were read would make the slope hang on the GPU's thread order)
@compute @workgroup_size(64)
fn cs_skin_ring_mark(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = ring_point_count();
    if (id.x >= count) {
        return;
    }
    let lift = skin_ring_height(ring_work(3u * count + id.x));
    let normal = ring_carried(id.x);
    let here = ring_posed(id.x);
    var slope = vec3<f32>(0.0);
    let start = ring_offset(id.x);
    let end = ring_offset(id.x + 1u);
    for (var slot = start; slot < end; slot = slot + 1u) {
        let other = ring_neighbour(slot);
        let edge = ring_posed(other) - here;
        let across = edge - normal * dot(edge, normal);
        let span = dot(across, across);
        if (span > 1e-12) {
            slope = slope + across * ((skin_ring_height(ring_work(3u * count + other)) - lift) / span);
        }
    }
    if (end > start) {
        slope = slope / f32(end - start);
    }
    ring_set_work(4u * count + id.x, vec4<f32>(slope, lift));
}

// each vertex lifted along its normal by its point's ring, its normal tilted by the ring's slope
@compute @workgroup_size(64)
fn cs_skin_ring_lift(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w) {
        return;
    }
    let point = ring_point_of(id.x);
    if (point == RING_NONE) {
        return;
    }
    let ring = ring_work(4u * ring_point_count() + point);
    if (ring.w == 0.0 && dot(ring.xyz, ring.xyz) == 0.0) {
        return;
    }
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    let normal = safe_normalize(posed_out[at + 1u].xyz);
    let slope = ring.xyz - normal * dot(ring.xyz, normal);
    let turned = safe_normalize(normal - slope);
    let tangent = posed_out[at + 2u];
    posed_out[at] = vec4<f32>(posed_out[at].xyz + normal * ring.w, 1.0);
    posed_out[at + 1u] = vec4<f32>(turned, 0.0);
    posed_out[at + 2u] = vec4<f32>(safe_normalize(tangent.xyz - turned * dot(turned, tangent.xyz)), tangent.w);
}

// ADR-846: a garment carried by the skin under it. Each of its vertices that names the skin it lies
// on (`:skin-vertices`, `:skin-bary`) takes that skin's displacement this frame (its drawn place less
// its skinned place, interpolated from the three skin vertices), faded by how far it lies off that
// skin as skinned: whole within `CARRY_NEAR`, none from `CARRY_FAR`. Where the carry fades, it keeps
// what its own passes did in proportion. Its normal is turned the same way. The carrying draw's
// first posed vertex and its vertex count ride in `draw.eye_uv` (x, y as bits; z 1 when carried):
// a garment is never an eye. The last contact step but the push-out net, after every draw's own
const CARRY_NEAR: f32 = 0.008;
const CARRY_FAR: f32 = 0.03;
@compute @workgroup_size(64)
fn cs_garment_carry(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w || draw.eye_uv.z < 0.5) {
        return;
    }
    let skin = carried_skin(id.x);
    let bary = skin[1].xyz;
    if (bary.x + bary.y + bary.z < 0.5) {
        return;
    }
    let carrier = bitcast<u32>(draw.eye_uv.x);
    let carrier_count = bitcast<u32>(draw.eye_uv.y);
    var moved = vec3<f32>(0.0);
    var turned = vec3<f32>(0.0);
    var skinned = vec3<f32>(0.0);
    for (var corner = 0u; corner < 3u; corner = corner + 1u) {
        let vertex = u32(skin[0][corner] + 0.5);
        if (vertex >= carrier_count) {
            return;
        }
        let source = (carrier + vertex) * POSED_STRIDE;
        let weight = bary[corner];
        moved = moved + (posed_out[source].xyz - posed_out[source + 3u].xyz) * weight;
        turned = turned + (posed_out[source + 1u].xyz - posed_out[source + 4u].xyz) * weight;
        skinned = skinned + posed_out[source + 3u].xyz * weight;
    }
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    let own_skinned = posed_out[at + 3u].xyz;
    let own_now = posed_out[at].xyz;
    let fade = 1.0 - smoothstep(CARRY_NEAR, CARRY_FAR, length(own_skinned - skinned));
    let placed = own_skinned + moved * fade + (own_now - own_skinned) * (1.0 - fade);
    let normal = safe_normalize(mix(posed_out[at + 1u].xyz, posed_out[at + 4u].xyz + turned, fade));
    let tangent = posed_out[at + 2u];
    posed_out[at] = vec4<f32>(placed, posed_out[at].w);
    posed_out[at + 1u] = vec4<f32>(normal, 0.0);
    posed_out[at + 2u] = vec4<f32>(safe_normalize(tangent.xyz - normal * dot(normal, tangent.xyz)), tangent.w);
}

// collider `index`'s centre this frame: its joints' palette blended by its weights, as a vertex
// of the skin it was fitted to is skinned (linear: a sphere moves rigidly with its patch), then the
// draw's model matrix; at rest where no joint of the palette moves it
fn collider_centre(index: u32) -> vec3<f32> {
    let at = draw.deform.w + 1u + index * 3u;
    let rest = mesh_softness[at];
    let joints = mesh_softness[at + 1u];
    let weights = mesh_softness[at + 2u];
    var skin = mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    var moved = false;
    if (draw.flags.w != 0u) {
        for (var slot = 0u; slot < 4u; slot = slot + 1u) {
            let joint = u32(joints[slot] + 0.5);
            if (weights[slot] > 0.0 && joint < draw.morph_info.z) {
                skin = skin + palette[draw.flags.z + joint] * weights[slot];
                moved = true;
            }
        }
    }
    var matrix = draw.model;
    if (moved) {
        matrix = draw.model * skin;
    }
    return (matrix * vec4<f32>(rest.xyz, 1.0)).xyz;
}

// ADR-839: the push-out net. A `:garment` draw's vertex found closer to one of the garment contacts
// (her skin's spheres and capsules) than `GARMENT_MARGIN` is moved out to it along the contact's
// own normal there, and counted: a safety net, never the fit, every use a fault the probes report
// (`gui/scene-push-outs`). The last contact step; any other draw returns at once
@compute @workgroup_size(64)
fn cs_garment_push_out(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= draw.deform.w || (draw.flags.y & 8192u) == 0u) {
        return;
    }
    let at = (draw.deform.y + id.x) * POSED_STRIDE;
    var point = posed_out[at].xyz;
    var pushed = false;
    let count = min(contact_list.count.x, 64u);
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        if (!contact_garment(slot)) {
            continue;
        }
        let weight = contact_within(slot, point);
        if (weight <= 0.0) {
            continue;
        }
        let reached = contact_distance(slot, point);
        if (reached.w < GARMENT_MARGIN) {
            point = point + reached.xyz * (GARMENT_MARGIN - reached.w) * weight;
            pushed = true;
        }
    }
    // and its own colliders, her skin's spheres near it posed this frame (`:push-colliders`)
    let colliders = min(u32(mesh_softness[draw.deform.w].x + 0.5), 1024u);
    for (var index = 0u; index < colliders; index = index + 1u) {
        let centre = collider_centre(index);
        let radius = mesh_softness[draw.deform.w + 1u + index * 3u].w;
        let offset = point - centre;
        let length = sqrt(dot(offset, offset));
        if (length < radius + GARMENT_MARGIN && length > 1e-9) {
            point = centre + offset / length * (radius + GARMENT_MARGIN);
            pushed = true;
        }
    }
    if (pushed) {
        posed_out[at] = vec4<f32>(point, 1.0);
        atomicAdd(&contact_depths[PUSH_OUT_COUNTER], 1u);
    }
}
@group(3) @binding(0) var base_texture: texture_2d<f32>;
@group(3) @binding(1) var normal_texture: texture_2d<f32>;
@group(3) @binding(2) var texture_sampler: sampler;
@group(3) @binding(3) var occlusion_texture: texture_2d<f32>;
// a material's `:detail` tile (ADR-797): a tangent-space normal's x and y in red and green
// about DETAIL_FLAT, the cavity in blue; a flat, open texel where the material has none
@group(3) @binding(4) var detail_texture: texture_2d<f32>;
// a skin's regions (ADR-826): roughness, thickness for the scatter, the detail tile's strength over two,
// oil for the coat, in its UVs (texture bit 2048)
@group(3) @binding(5) var regions_texture: texture_2d<f32>;
// this fragment's regions (ADR-826): its roughness (below 0: the material's), how much its scatter,
// detail tile and coat are scaled
var<private> region: vec4<f32> = vec4<f32>(-1.0, 1.0, 1.0, 1.0);
// the term drawn alone (`:show`, `mesh::SHOWN_TERMS`: 1 albedo, 2 normal, 3 surface normal, 4 light,
// 5 specular, 6 / 7 / 8 the reflections of the first lobe, the second, the coat, 9 occlusion,
// 10 the first light's shadow), 0 the picture; and the first light's shadow, kept for 10
var<private> shown: u32 = 0u;
var<private> shown_shadow: f32 = 1.0;
// a skin's diffuse normals by colour (ADR-863): red, green and blue each its relief blurred as far
// as that colour travels under the skin; `split_diffuse` false: every channel the one
// `diffuse_normal` `shade` is given
var<private> split_diffuse: bool = false;
var<private> diffuse_channels: array<vec3<f32>, 3>;
// ADR-870: a skin's light that scatters under it, in a scene with `:subsurface` (`scene.still.z`
// 1): its diffuse irradiance, ambient and every light's, without its colour (ADR-946: the light is
// spread and the colour, `scattering_albedo`, laid on after, so a freckle stays sharp), unexposed; and how far
// it spreads, world units a millimetre of the skin profile (`draw.skin.x` times the region's
// thickness); none on any other surface. `fs_mesh_scattered` writes both for the scattering passes
var<private> scattering: vec3<f32> = vec3<f32>(0.0);
// ADR-946: the skin's colour its scattered light is laid on by, after the spread
var<private> scattering_albedo: vec3<f32> = vec3<f32>(0.0);
// the ambient's occlusion by the surface's own map alone (and a fold of its expression, ADR-874),
// without the scene's screen-space occlusion: what the screen-space global illumination's own
// occlusion stands beside (ADR-898)
var<private> occlusion_of_map: f32 = 1.0;
var<private> scattering_reach: f32 = 0.0;
// ADR-900: the share of this fragment's light the fog before it lets through (1 without `:fog`),
// for its skin's scattering light (`scattered_fragment`), which is spread and added after
var<private> fog_through: f32 = 1.0;
// `mesh::skin_spread_mm`: how far each colour spreads under human skin, one deviation (mm), the
// skin profile's six Gaussians' variances weighted by that channel's weights (ADR-863)
const SKIN_SPREAD_MM: vec3<f32> = vec3<f32>(1.1759542, 0.2610161, 0.1573919);
// a box filter as wide as this many deviations has a Gaussian's variance (√12): how far a texture's
// footprint is widened for a spread
const SPREAD_TO_FOOTPRINT: f32 = 3.4641016;

// the roughness a surface is lit with: a skin region's where its map gives one, else the material's
fn surface_roughness() -> f32 {
    if (region.x >= 0.0) {
        return region.x;
    }
    return draw.material.x;
}
// a skin's expression wrinkles (ADR-817): the compress and stretch maps and the zones' two masks
@group(3) @binding(13) var wrinkle_compress: texture_2d<f32>;
@group(3) @binding(14) var wrinkle_stretch: texture_2d<f32>;
@group(3) @binding(15) var wrinkle_mask_first: texture_2d<f32>;
@group(3) @binding(16) var wrinkle_mask_second: texture_2d<f32>;
// a skin's flush map (ADR-876): four zones, each texel how much of a zone's flush it takes
@group(3) @binding(17) var flush_map: texture_2d<f32>;

// `wrinkle_tilt`: each zone's mask times its weight, summed apart for the compress map
// (weights above 0) and the stretch map (below), times each map's tilt
fn wrinkle_tilt(compress: vec4<f32>, stretch: vec4<f32>, first: vec4<f32>, second: vec4<f32>) -> vec2<f32> {
    let low = draw.wrinkles[0];
    let high = draw.wrinkles[1];
    let pushed = dot(first, max(low, vec4<f32>(0.0))) + dot(second, max(high, vec4<f32>(0.0)));
    let drawn = dot(first, max(-low, vec4<f32>(0.0))) + dot(second, max(-high, vec4<f32>(0.0)));
    return detail_tilt(compress) * pushed + detail_tilt(stretch) * drawn;
}

// How open to the sky the folds of its expression leave the skin (ADR-874): the compress map's
// alpha is how open it lies there once folded (1 open, and a map with no alpha; 0 the bottom of
// a fold), shown by how far its zones are folded (their masks times their weights above 0, as
// `wrinkle_tilt`'s compress side, held to 1). It is occlusion, multiplied into the occlusion
// map's. A tilt alone leaves a pit's middle as bright as the skin round it. The GPU painter
// only (ADR-818)
fn wrinkle_kept(compress: vec4<f32>, first: vec4<f32>, second: vec4<f32>) -> f32 {
    let pushed = dot(first, max(draw.wrinkles[0], vec4<f32>(0.0))) + dot(second, max(draw.wrinkles[1], vec4<f32>(0.0)));
    return clamp(1.0 - (1.0 - compress.a) * min(pushed, 1.0), 0.0, 1.0);
}

struct VertexIn {
    @builtin(vertex_index) index: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) joints: vec4<u32>,
    @location(5) weights: vec4<f32>,
    @location(6) curvature: f32,
    // its centre of rotation (ADR-814): what it turns about when its draw's `flags.w` is 2
    @location(7) centre: vec3<f32>,
    // its second UV set (ADR-817)
    @location(8) uv2: vec2<f32>,
    // how much of its draw's lag it takes (ADR-823; the contact passes, which draw the lag)
    @location(9) loose_weight: f32,
    // how far short of a contact's surface it stops when pressed (ADR-824: hair lying between)
    @location(10) standoff: f32,
    // its second four joints and weights (ADR-845: eight influences a vertex; none, all weight 0,
    // for a mesh that gives four)
    @location(11) joints1: vec4<u32>,
    @location(12) weights1: vec4<f32>,
    // how much surface a unit of its UVs spans on its UV island (ADR-865; 0: none given)
    @location(13) uv_span: f32,
};

// influence `slot` (0 … 7) of a vertex: its first four joints, then its second four (ADR-845)
fn influence_joint(input: VertexIn, slot: u32) -> u32 {
    if (slot < 4u) {
        return input.joints[slot];
    }
    return input.joints1[slot - 4u];
}

fn influence_weight(input: VertexIn, slot: u32) -> f32 {
    if (slot < 4u) {
        return input.weights[slot];
    }
    return input.weights1[slot - 4u];
}
struct VertexOut {
    // invariant: the hair's depth pass and its front pass must put a sample at the same depth
    // to the bit, for the front pass's equal test (ADR-802)
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) curvature: f32,
    // an `:eye` surface's frame in the world (`mesh::EyeFrame`; zeros on any other surface):
    // its eye's centre and which eye it is, the eye's axis, its texture's up
    @location(5) eye_centre: vec4<f32>,
    @location(6) eye_axis: vec3<f32>,
    @location(7) eye_up: vec3<f32>,
    // a `:fibres` strand (ADR-813): its real width and its drawn width, in pixels, for its coverage
    @location(8) strand_px: vec2<f32>,
    // a `:fibres` strand's baked self-shadow (ADR-813): the hairs crossed toward L are max(0, x + yzw·L),
    // yzw turned into the world
    @location(9) visibility: vec4<f32>,
    // its second UV set (`mesh::Mesh::uvs2`, ADR-817): what `:wrinkles {:uv 1}` reads by
    @location(10) uv2: vec2<f32>,
    // its position in the mesh as it was made, before any morph, skinning or press: what a
    // garment's live stretch is measured against (`:show-stretch`, ADR-842)
    @location(11) made: vec3<f32>,
    // how much surface a unit of its UVs spans on its UV island (ADR-865): what lays a
    // `:detail-size` tile at one true size
    @location(12) uv_span: f32,
    // where this point was last frame, in last frame's clip space, unjittered (ADR-884,
    // `previous_clip_of`); zeros in a scene that keeps no motion
    @location(13) previous_clip: vec4<f32>,
    // a kept strand's opaque shadow toward the scene's first three shadowed lights, and 1 in w
    // (`cs_strand_lit`, ADR-926); 0 on everything else
    @location(14) strand_opaque: vec4<f32>,
};

// the garment's stretch at this fragment (ADR-840, `:stretch-from-uv2`: its second UV set holds
// the cloth's stretch against its cut, weft and warp, 1 at rest); (1, 1) for any other draw. The
// set is a glTF UV map, whose v is the maker's 1 − v (glTF's origin at the image's top left:
// Blender's exporter writes every map so), so the warp is 1 − v (ADR-842; read as v it was about
// −0.03 on the bikini, womanblend-61 [ddb383])
fn fabric_stretch(fragment: VertexOut) -> vec2<f32> {
    if ((draw.flags.y & 16384u) == 0u) {
        return vec2<f32>(1.0);
    }
    return clamp(vec2<f32>(fragment.uv2.x, 1.0 - fragment.uv2.y), vec2<f32>(0.25), vec2<f32>(4.0));
}

// how much of the light a stretched knit stops here (ADR-840): its yarn keeps its area while the
// cloth's grows by weft × warp, so its cover is `:knit-cover` (at rest) over that, and through
// `:knit-layers` of it, 1 − (1 − cover)^layers. A blended garment's alpha, its lit skin drawn first
// showing where the loops open; 1 for any draw without the stretch or a knit cover
// (`DrawU::clamps[0]`: the cover, the layers)
fn knit_alpha(fragment: VertexOut) -> f32 {
    let knit = draw.clamps[0];
    if ((draw.flags.y & 16384u) == 0u || knit.x <= 0.0) {
        return 1.0;
    }
    let stretch = fabric_stretch(fragment);
    let cover = clamp(knit.x / (stretch.x * stretch.y), 0.0, 1.0);
    return 1.0 - pow(1.0 - cover, max(knit.y, 1.0));
}

// where the detail tile is read: its repeats over the UVs, and on a stretched garment opened
// along each axis by the stretch, so the knit's loops grow as the cloth is pulled (ADR-840)
fn detail_uv(fragment: VertexOut) -> vec2<f32> {
    return fragment.uv * detail_repeats(fragment) / fabric_stretch(fragment);
}

// how many times the detail tile repeats across the UV square here: a `:detail-size`'s, its UV
// island's span over that size (ADR-865: `skin.w` is 1 / the size), so the tile is one true size
// on every island; else the material's `:detail-scale`
fn detail_repeats(fragment: VertexOut) -> vec2<f32> {
    if (draw.skin.w > 0.0) {
        return vec2<f32>(fragment.uv_span * draw.skin.w);
    }
    return draw.detail.xy;
}

// a garment's stretch shown (`:show-stretch`, texture bit 32768, ADR-842): its cloth's principal
// stretch now against its cut, as a colour, and the direction of the stronger one as fine strokes.
// Live: the pose's own stretch is measured in the cloth's plane from the screen's derivatives,
// F = ∂position/∂uv for the drawn position and for the made one (UVs in metres of fabric), the
// principal stretches the square roots of the eigenvalues of G_made⁻¹ G_drawn (G = FᵀF), times
// the stretch the cloth was fitted with (its second UV set, weft × warp, as one mean). The derivatives
// are taken by the caller in uniform control flow. Returns the albedo it is lit with.
fn stretch_shown(fragment: VertexOut, world_dx: vec3<f32>, world_dy: vec3<f32>, made_dx: vec3<f32>, made_dy: vec3<f32>, uv_dx: vec2<f32>, uv_dy: vec2<f32>) -> vec3<f32> {
    // ∂uv/∂screen inverted: the screen's step a unit of uv takes
    let turn = uv_dx.x * uv_dy.y - uv_dy.x * uv_dx.y;
    if (abs(turn) < 1e-14) {
        return vec3<f32>(0.5);
    }
    let du = vec2<f32>(uv_dy.y, -uv_dx.y) / turn;
    let dv = vec2<f32>(-uv_dy.x, uv_dx.x) / turn;
    let drawn_u = world_dx * du.x + world_dy * du.y;
    let drawn_v = world_dx * dv.x + world_dy * dv.y;
    let made_u = made_dx * du.x + made_dy * du.y;
    let made_v = made_dx * dv.x + made_dy * dv.y;
    let g_drawn = mat2x2<f32>(dot(drawn_u, drawn_u), dot(drawn_u, drawn_v), dot(drawn_u, drawn_v), dot(drawn_v, drawn_v));
    let made_uu = dot(made_u, made_u);
    let made_uv = dot(made_u, made_v);
    let made_vv = dot(made_v, made_v);
    let made_det = made_uu * made_vv - made_uv * made_uv;
    if (made_det < 1e-20) {
        return vec3<f32>(0.5);
    }
    let made_inverse = mat2x2<f32>(made_vv, -made_uv, -made_uv, made_uu) * (1.0 / made_det);
    let m = made_inverse * g_drawn;
    let half_trace = 0.5 * (m[0][0] + m[1][1]);
    let det = m[0][0] * m[1][1] - m[1][0] * m[0][1];
    let spread = sqrt(max(half_trace * half_trace - det, 0.0));
    let major = sqrt(max(half_trace + spread, 0.0));
    // its eigenvector: the direction in uv the cloth is pulled most
    var along = vec2<f32>(m[1][0], half_trace + spread - m[0][0]);
    if (dot(along, along) < 1e-12) {
        along = vec2<f32>(half_trace + spread - m[1][1], m[0][1]);
    }
    if (dot(along, along) < 1e-12) {
        along = vec2<f32>(1.0, 0.0);
    }
    along = normalize(along);
    let fitted = fabric_stretch(fragment);
    let stretch = major * sqrt(fitted.x * fitted.y);
    // slack blue (0.85) → rest white (1) → yellow (1.15) → red (1.3)
    let blue = vec3<f32>(0.08, 0.25, 0.9);
    let white = vec3<f32>(0.85);
    let yellow = vec3<f32>(0.95, 0.8, 0.1);
    let red = vec3<f32>(0.9, 0.08, 0.04);
    var colour = mix(blue, white, smoothstep(0.85, 1.0, stretch));
    colour = mix(colour, yellow, smoothstep(1.0, 1.15, stretch));
    colour = mix(colour, red, smoothstep(1.15, 1.3, stretch));
    // the strokes: lines along the pull, 6 mm apart across it, about a pixel wide, darker as
    // the pose pulls harder; none near rest
    if (major > 1.02 && abs(stretch - 1.0) > 0.03) {
        let across = vec2<f32>(-along.y, along.x);
        let stripe = dot(fragment.uv, across) / 0.006;
        let width = max(abs(dot(uv_dx, across)) + abs(dot(uv_dy, across)), 1e-6) / 0.006;
        let line = 1.0 - smoothstep(0.0, width, abs(fract(stripe + 0.5) - 0.5));
        let strength = clamp((major - 1.0) / 0.25, 0.25, 0.85);
        colour = colour * (1.0 - strength * line);
    }
    return colour;
}

// a vertex morphed, and the matrix that skins and places it
struct Posed {
    matrix: mat4x4<f32>,
    position: vec3<f32>,
    normal: vec3<f32>,
};

// `mesh::skin_matrix`: vertex `input`'s skinning matrix from the palette at `start` with
// `joint_count` joints, w 0 in its last column when no joint of the palette moves it. Its
// joints' matrices blended; or, for a draw whose vertices turn about their centres (`flags.w`
// 2, ADR-814) and a vertex on two joints or more, its joints' rotations blended (their
// quaternions, sign-aligned with the heaviest's, at `start + joint_count + joint`, then
// normalised) and their stretches, the vertex turned about its centre and that centre put where
// the blended matrices put it
fn skinning(input: VertexIn, start: u32, joint_count: u32) -> mat4x4<f32> {
    var skin = mat4x4<f32>(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    var moving = 0u;
    var heaviest = 0u;
    var most = 0.0;
    for (var slot = 0u; slot < 8u; slot = slot + 1u) {
        let joint = influence_joint(input, slot);
        let weight = influence_weight(input, slot);
        if (weight > 0.0 && joint < joint_count) {
            skin = skin + palette[start + joint] * weight;
            moving = moving + 1u;
            if (weight > most) {
                most = weight;
                heaviest = joint;
            }
        }
    }
    if (draw.flags.w != 2u || moving < 2u) {
        return skin;
    }
    let reference = palette[start + joint_count + heaviest][0];
    var quaternion = vec4<f32>(0.0);
    var stretch = mat3x3<f32>(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0));
    for (var slot = 0u; slot < 8u; slot = slot + 1u) {
        let joint = influence_joint(input, slot);
        let weight = influence_weight(input, slot);
        if (weight > 0.0 && joint < joint_count) {
            let entry = palette[start + joint_count + joint];
            let q = entry[0];
            quaternion = quaternion + q * select(weight, -weight, dot(q, reference) < 0.0);
            stretch = stretch + mat3x3<f32>(entry[1].xyz, entry[2].xyz, entry[3].xyz) * weight;
        }
    }
    let length = sqrt(dot(quaternion, quaternion));
    if (length < 1e-8) {
        return skin;
    }
    let q = quaternion / length;
    let rotation = mat3x3<f32>(
        vec3<f32>(1.0 - 2.0 * (q.y * q.y + q.z * q.z), 2.0 * (q.x * q.y + q.z * q.w), 2.0 * (q.x * q.z - q.y * q.w)),
        vec3<f32>(2.0 * (q.x * q.y - q.z * q.w), 1.0 - 2.0 * (q.x * q.x + q.z * q.z), 2.0 * (q.y * q.z + q.x * q.w)),
        vec3<f32>(2.0 * (q.x * q.z + q.y * q.w), 2.0 * (q.y * q.z - q.x * q.w), 1.0 - 2.0 * (q.x * q.x + q.y * q.y)));
    let turned = rotation * stretch;
    let centre = (skin * vec4<f32>(input.centre, 1.0)).xyz - turned * input.centre;
    return mat4x4<f32>(vec4<f32>(turned[0], 0.0), vec4<f32>(turned[1], 0.0), vec4<f32>(turned[2], 0.0), vec4<f32>(centre, 1.0));
}

fn pose(input: VertexIn) -> Posed {
    var position = input.position;
    var normal = input.normal;
    if (draw.morph_info.x != 0u) {
        let at = (draw.morph_info.w + input.index) * 2u;
        position = position + morphs[at].xyz;
        normal = normal + morphs[at + 1u].xyz;
    }
    var matrix = draw.model;
    if (draw.flags.w != 0u) {
        // as `skin_matrix` skins: a joint past the palette's end is skipped, and a vertex no
        // joint of the palette moves stays rigid
        let skin = skinning(input, draw.flags.z, draw.morph_info.z);
        if (skin[3].w != 0.0) {
            matrix = draw.model * skin;
        }
    }
    return Posed(matrix, position, normal);
}

// ADR-884: vertex `input` posed as it was last frame, `pose`'s twin from `draw.previous_model`,
// the palette's offset and joint count then (`draw.previous.yz`, last frame's palettes laid
// after this frame's) and its morph offsets then (`draw.previous.w`, one past the first)
fn pose_previous(input: VertexIn) -> Posed {
    var position = input.position;
    var normal = input.normal;
    if (draw.previous.w != 0u) {
        let at = (draw.previous.w - 1u + input.index) * 2u;
        position = position + morphs[at].xyz;
        normal = normal + morphs[at + 1u].xyz;
    }
    var matrix = draw.previous_model;
    if (draw.flags.w != 0u && draw.previous.z != 0u) {
        let skin = skinning(input, draw.previous.y, draw.previous.z);
        if (skin[3].w != 0.0) {
            matrix = draw.previous_model * skin;
        }
    }
    return Posed(matrix, position, normal);
}

// ADR-884: where the point drawn at `world` (vertex `input`, posed `now` this frame) was last
// frame, in last frame's clip space, unjittered. The point is moved by what its pose moved it
// since: the model, the palette and the morphs, last frame's against this frame's. What the
// contact passes add to a pressed draw (the press, the lag of loose flesh) and what turns a
// strand's ribbon to the camera are taken as they are now, a frame's change of a few tenths of
// a millimetre. A surface drawn round the eye at the far plane (bit 131072, ADR-856) was round
// last frame's eye, turned by last frame's model.
fn previous_clip_of(input: VertexIn, world: vec3<f32>, now: Posed) -> vec4<f32> {
    let before = pose_previous(input);
    if ((draw.flags.y & 131072u) != 0u) {
        let around = scene.previous_eye.xyz + (before.matrix * vec4<f32>(before.position, 0.0)).xyz;
        return scene.previous_view_proj * vec4<f32>(around, 1.0);
    }
    let moved = (before.matrix * vec4<f32>(before.position, 1.0)).xyz - (now.matrix * vec4<f32>(now.position, 1.0)).xyz;
    return scene.previous_view_proj * vec4<f32>(world + moved, 1.0);
}

// a kept strand's vertex (ADR-923): its point as `cs_strand_kept` posed and kept it this frame,
// nothing posed here; spread to its side by `uv.x`
fn kept_strand_vertex(index: u32, uv: vec2<f32>, uv2: vec2<f32>, made: vec3<f32>, uv_span: f32, curvature: f32) -> VertexOut {
    let at = kept_strand_at(index);
    let centre = posed_vertices[at];
    let direction = posed_vertices[at + 1u].xyz;
    let ribbon = strand_vertex(centre.xyz, direction, uv, draw.strand.xy);
    var kept: VertexOut;
    kept.clip = scene.view_proj * vec4<f32>(ribbon.world, 1.0);
    kept.world = ribbon.world;
    kept.normal = ribbon.normal;
    kept.uv = uv;
    kept.uv2 = uv2;
    kept.made = made;
    kept.uv_span = uv_span;
    kept.tangent = vec4<f32>(direction, ribbon.coverage);
    kept.curvature = curvature;
    kept.eye_centre = vec4<f32>(0.0);
    kept.eye_axis = vec3<f32>(0.0);
    kept.eye_up = vec3<f32>(0.0);
    kept.strand_px = ribbon.pixels;
    kept.visibility = vec4<f32>(0.0);
    if ((draw.flags.y & 524288u) != 0u) {
        kept.visibility = vec4<f32>(centre.w, posed_vertices[at + 3u].xyz);
    }
    kept.strand_opaque = vec4<f32>(posed_vertices[at + 1u].w, posed_vertices[at + 2u].w, posed_vertices[at + 3u].w, 1.0);
    if (draw.previous.x != 0u) {
        kept.previous_clip = scene.previous_view_proj * vec4<f32>(ribbon.world + posed_vertices[at + 2u].xyz, 1.0);
    }
    return kept;
}

// a kept strand's vertex read from no vertex buffer (ADR-960): a mesh stored once a point, its
// vertex `2k` point k's side -1 and `2k + 1` its side 1 (b3d's strand mesh, `scenes::strand_points`
// checks it), how far along its strand and its strand's value as `cs_strand_kept` packed them
@vertex
fn vs_strand_kept(@builtin(vertex_index) index: u32) -> VertexOut {
    let packed = unpack2x16unorm(bitcast<u32>(posed_vertices[kept_strand_at(index) + 4u].w));
    let side = select(-1.0, 1.0, (index & 1u) != 0u);
    let centre = posed_vertices[kept_strand_at(index)].xyz;
    let uv = vec2<f32>(side, packed.x);
    return kept_strand_vertex(index, uv, uv, centre, 0.0, packed.y);
}

@vertex
fn vs_mesh(input: VertexIn) -> VertexOut {
    // a pressed draw (ADR-805): its vertex as the contact passes posed and pressed it
    if (draw.deform.x == 1u) {
        let at = (draw.deform.y + input.index) * POSED_STRIDE;
        var pressed: VertexOut;
        pressed.world = posed_vertices[at].xyz;
        pressed.clip = scene.view_proj * vec4<f32>(pressed.world, 1.0);
        pressed.normal = posed_vertices[at + 1u].xyz;
        pressed.uv = input.uv;
        pressed.uv2 = input.uv2;
        pressed.made = input.position;
        // (its UV island's span, ADR-865: left out, every pressed skin laid its `:detail-size` tile
        // at 0 repeats, one texel's tilt over the whole skin, the other way on a mirrored half)
        pressed.uv_span = input.uv_span;
        pressed.tangent = posed_vertices[at + 2u];
        pressed.curvature = input.curvature;
        pressed.eye_centre = vec4<f32>(0.0);
        pressed.eye_axis = vec3<f32>(0.0);
        pressed.eye_up = vec3<f32>(0.0);
        if (draw.previous.x != 0u) {
            pressed.previous_clip = previous_clip_of(input, pressed.world, pose(input));
        }
        return pressed;
    }
    // a kept strand (ADR-923)
    if (draw.deform.x == 2u) {
        return kept_strand_vertex(input.index, input.uv, input.uv2, input.position, input.uv_span, input.curvature);
    }
    let posed = pose(input);
    let world = posed.matrix * vec4<f32>(posed.position, 1.0);
    var out: VertexOut;
    out.clip = scene.view_proj * world;
    out.world = world.xyz;
    // drawn round the eye at the far plane (ADR-856, bit 131072): its model's turn and scale about
    // the eye, its translation unused, its depth the far plane's, behind everything, never clipped
    if ((draw.flags.y & 131072u) != 0u) {
        let around = scene.eye.xyz + (posed.matrix * vec4<f32>(posed.position, 0.0)).xyz;
        out.world = around;
        out.clip = scene.view_proj * vec4<f32>(around, 1.0);
        out.clip.z = out.clip.w * 0.99999;
    }
    out.normal = (posed.matrix * vec4<f32>(posed.normal, 0.0)).xyz;
    out.uv = input.uv;
    out.uv2 = input.uv2;
    out.made = input.position;
    out.uv_span = input.uv_span;
    out.tangent = vec4<f32>((posed.matrix * vec4<f32>(input.tangent.xyz, 0.0)).xyz, input.tangent.w);
    out.curvature = input.curvature;
    out.eye_centre = vec4<f32>(0.0);
    out.eye_axis = vec3<f32>(0.0);
    out.eye_up = vec3<f32>(0.0);
    out.strand_px = vec2<f32>(0.0);
    out.visibility = vec4<f32>(0.0);
    if (surface_kind() == 6u && draw.eye_centres[0].w > 0.0) {
        // `mesh::eye_frame`: the eye whose centre at rest is nearest, moved as this vertex is
        var index = 0u;
        let first = posed.position - draw.eye_centres[0].xyz;
        let second = posed.position - draw.eye_centres[1].xyz;
        if (draw.eye_centres[0].w > 1.0 && dot(second, second) < dot(first, first)) {
            index = 1u;
        }
        out.eye_centre = vec4<f32>((posed.matrix * vec4<f32>(draw.eye_centres[index].xyz, 1.0)).xyz, f32(index));
        out.eye_axis = (posed.matrix * vec4<f32>(draw.eye_axes[index].xyz, 0.0)).xyz;
        out.eye_up = (posed.matrix * vec4<f32>(draw.eye_up.xyz, 0.0)).xyz;
    }
    if (surface_kind() == 5u) {
        // a ribbon turned to face the camera: its tangent the strand's direction (the mesh's
        // normal), its fourth the coverage
        // (a strand draw not kept by `cs_strand_kept`: a pressed one, ADR-923)
        let clamped = clamped_strand(world.xyz, safe_normalize(out.normal));
        let direction = clamped.direction;
        let ribbon = strand_vertex(clamped.centre, direction, input.uv, draw.strand.xy);
        out.clip = scene.view_proj * vec4<f32>(ribbon.world, 1.0);
        out.world = ribbon.world;
        out.normal = ribbon.normal;
        out.tangent = vec4<f32>(direction, ribbon.coverage);
        out.strand_px = ribbon.pixels;
        // (its tangent slot carries its baked self-shadow, ADR-813: a strand's direction is its
        // normal. Only a `:fibres` strand whose mesh has a bake and whose `:density` asks for it
        // (bit 524288, ADR-877): a mesh with none holds a stand-in tangent there, which read as
        // a bake of one hair crossed, and a strand with a bake never takes the hair's cast shadow)
        if ((draw.flags.y & 524288u) != 0u) {
            out.visibility = vec4<f32>(input.tangent.x, (posed.matrix * vec4<f32>(input.tangent.yzw, 0.0)).xyz);
        }
    }
    if (draw.previous.x != 0u) {
        out.previous_clip = previous_clip_of(input, out.world, posed);
    }
    return out;
}

// ADR-931: a `:fibres` strand drawn as a curve through its kept points, not straight from one to
// the next. Its points lie some 2 cm apart along a strand; drawn straight, each wave's crest was
// a corner (a median 78° turn at its sharpest point) and the hair read as straw. The draw's
// `StrandCurve` codes stand for its indices (`scenes::strand_curve`): a vertex at a point,
// `p · 64 + side`, shared by the two segments that meet there; one inside a segment cut into n
// pieces, `p · 64 + n · 8 + j · 2 + side`, at `j / n` of the way to point `p + 1`. There it lies
// on the cubic between the two points with their tangents (`strand_curve_tangent`: the uniform
// Catmull-Rom curve), its direction the curve's; the rest (motion, the self-shadow's bake, the
// opaque shadows, where it is along the strand) carried between them as the ribbon carried them.
@vertex
fn vs_fibre_curve(@builtin(vertex_index) code: u32) -> VertexOut {
    let start = code >> 6u;
    let pieces = (code >> 3u) & 7u;
    let side = select(-1.0, 1.0, (code & 1u) != 0u);
    let first = draw.deform.y * POSED_STRIDE + start * KEPT_STRAND_VEC4S;
    var t = 0.0;
    var second = first;
    if (pieces != 0u) {
        t = f32((code >> 1u) & 3u) / f32(pieces);
        second = first + KEPT_STRAND_VEC4S;
    }
    let here = posed_vertices[first];
    let next = posed_vertices[second];
    let here_tangent = posed_vertices[first + 4u];
    let next_tangent = posed_vertices[second + 4u];
    let t2 = t * t;
    let t3 = t2 * t;
    let centre = (2.0 * t3 - 3.0 * t2 + 1.0) * here.xyz + (t3 - 2.0 * t2 + t) * here_tangent.xyz
        + (3.0 * t2 - 2.0 * t3) * next.xyz + (t3 - t2) * next_tangent.xyz;
    let slope = (6.0 * t2 - 6.0 * t) * (here.xyz - next.xyz) + (3.0 * t2 - 4.0 * t + 1.0) * here_tangent.xyz
        + (3.0 * t2 - 2.0 * t) * next_tangent.xyz;
    let direction = safe_normalize(select(posed_vertices[first + 1u].xyz, slope, dot(slope, slope) > 1e-12));
    let packed = unpack2x16unorm(bitcast<u32>(here_tangent.w));
    let along = mix(packed.x, unpack2x16unorm(bitcast<u32>(next_tangent.w)).x, t);
    let ribbon = strand_vertex(centre, direction, vec2<f32>(side, along), draw.strand.xy);
    let lit = mix(posed_vertices[first + 1u], posed_vertices[second + 1u], t).w;
    let moved = mix(posed_vertices[first + 2u], posed_vertices[second + 2u], t);
    let baked = mix(posed_vertices[first + 3u], posed_vertices[second + 3u], t);
    var out: VertexOut;
    out.clip = scene.view_proj * vec4<f32>(ribbon.world, 1.0);
    out.world = ribbon.world;
    out.normal = ribbon.normal;
    out.uv = vec2<f32>(side, along);
    out.uv2 = vec2<f32>(0.0);
    out.made = centre;
    out.uv_span = 0.0;
    out.tangent = vec4<f32>(direction, ribbon.coverage);
    // (the strand's own value, the same at every point of it)
    out.curvature = packed.y;
    out.eye_centre = vec4<f32>(0.0);
    out.eye_axis = vec3<f32>(0.0);
    out.eye_up = vec3<f32>(0.0);
    out.strand_px = ribbon.pixels;
    out.visibility = vec4<f32>(0.0);
    if ((draw.flags.y & 524288u) != 0u) {
        out.visibility = vec4<f32>(mix(here.w, next.w, t), baked.xyz);
    }
    out.strand_opaque = vec4<f32>(lit, moved.w, baked.w, 1.0);
    if (draw.previous.x != 0u) {
        out.previous_clip = scene.previous_view_proj * vec4<f32>(ribbon.world + moved.xyz, 1.0);
    }
    return out;
}

// `strand_sample_step`: the coverage a strand's fragment at `world` needs at `sample`
// the samples a pixel the scene is drawn with: 8 where the adapter can, else 4 (ADR-799;
// `scenes::scene_samples` sets it when the pipeline is made)
override SAMPLES: u32 = 4u;
// ADR-926: true in the fibres' own pipelines (their layer and front passes), which draw only
// `:fibres` strands: the surface's kind and its fibres bit are then known as the shader is made,
// and every other surface's paths (skin, eyes, reflections, emitters, contact marches, a
// see-through draw) leave it. Read at run time, all were compiled into the fibres' passes, and
// what a GPU keeps in flight at once is what its longest path needs: the fibres ran with the
// registers of the whole uber-shader
override FIBRE_PASS: bool = false;
// ADR-957's debug view (`BROOD_GUI_SHADOW_MASK=why`): each fragment painted by why the soft
// shadows' mask stood for it or not, in place of its light
override SHADOW_MASK_WHY: bool = false;

// a draw's surface (`DrawU::flags.x`): a `:fibres` strand's in the fibres' own pipelines
fn surface_kind() -> u32 {
    if (FIBRE_PASS) {
        return 5u;
    }
    return draw.flags.x;
}

// whether a draw is a `:fibres` strand (`DrawU::flags.y` bit 512, ADR-813): always in the fibres'
// own pipelines
fn fibre_draw() -> bool {
    return FIBRE_PASS || (draw.flags.y & 512u) != 0u;
}
// a `:fibres` fragment's strand value and baked self-shadow, set by `mesh_lit` for `shade`
var<private> fibre_strand: f32 = 0.0;
var<private> fibre_visibility: vec4<f32> = vec4<f32>(0.0);
// a kept strand fragment's opaque shadow toward the first three shadowed lights, w 1 (ADR-926)
var<private> fibre_opaque: vec4<f32> = vec4<f32>(0.0);
// a `:fibres` fragment's roughness scale from its melanin map (ADR-880), 1 without one
var<private> fibre_roughness_scale: f32 = 1.0;
// how far a `:fibres` strand's direction turns across its pixel (ADR-882): what its highlights
// are widened by, so a lobe narrower than the pixel's spread of tangents does not sparkle
var<private> fibre_turn: f32 = 0.0;

// a `:hair` surface's coverage step at `sample`, as `HAIR_COVERAGE_STEPS` holds them:
// eight, (k + 0.5) / 8 in an order that spreads them; with four samples the four of them that
// cover a pixel's steps evenly
fn hair_step(sample: u32) -> f32 {
    var eight = array<f32, 8>(0.0625, 0.5625, 0.8125, 0.3125, 0.1875, 0.6875, 0.9375, 0.4375);
    var four = array<f32, 4>(0.125, 0.625, 0.875, 0.375);
    if (SAMPLES >= 8u) {
        return eight[sample & 7u];
    }
    return four[sample & 3u];
}

fn strand_sample_step(world: vec3<f32>, sample: u32) -> f32 {
    let seed = dot(world, vec3<f32>(12.9898, 78.233, 37.719)) * 1000.0 + f32(sample) * 7.31;
    return fract(sin(seed) * 43758.547);
}

struct StrandVertex {
    world: vec3<f32>,
    normal: vec3<f32>,
    coverage: f32,
    // its real width and its drawn width in pixels (a `:fibres` strand reads them, ADR-813)
    pixels: vec2<f32>,
};

// `strand_vertex`: a strand's point on its ribbon's side `uv.x`, the ribbon `widths` (root, tip;
// `uv.y` 1 at the root) wide but never under a pixel, turned to face the camera
const CLAMP_BAND: f32 = 0.008;
const CLAMP_HOLD: f32 = 0.0005;

struct ClampedStrand {
    centre: vec3<f32>,
    direction: vec3<f32>,
};

// `mesh::clamped_strand`: a strand's point and direction laid against the draw's `:clamp-planes`
// (ADR-813), eased within `CLAMP_BAND` of each plane to no nearer than `CLAMP_HOLD`
fn clamped_strand(centre_given: vec3<f32>, direction_given: vec3<f32>) -> ClampedStrand {
    var centre = centre_given;
    var direction = direction_given;
    // the scene's `:keep-off` capsules (ADR-890): a point inside one is moved out to its surface
    // along the way from its axis, its direction laid along the surface there
    // (only a draw whose material says `:keep-off true`: `clamp_info.x` is 8 more than its
    // planes then. A head's hair is kept off her body; her lashes, on her lids inside a capsule,
    // were pushed off them)
    let clamp_word = u32(draw.clamp_info.x + 0.5);
    let capsules = select(0u, min(scene.keep_off_count.x, 128u), (clamp_word & 8u) != 0u);
    for (var index = 0u; index < capsules; index = index + 1u) {
        let capsule_start = scene.keep_off[index * 2u];
        let along = scene.keep_off[index * 2u + 1u].xyz - capsule_start.xyz;
        let share = clamp(dot(centre - capsule_start.xyz, along) / max(dot(along, along), 1e-12), 0.0, 1.0);
        let away = centre - (capsule_start.xyz + along * share);
        let apart = dot(away, away);
        if (apart < capsule_start.w * capsule_start.w && apart > 1e-12) {
            let outward = away * inverseSqrt(apart);
            centre = centre + outward * (capsule_start.w - sqrt(apart));
            let laid = direction - outward * dot(direction, outward);
            if (dot(laid, laid) >= 1e-8) {
                direction = normalize(laid);
            }
        }
    }
    let reach = CLAMP_BAND - CLAMP_HOLD;
    let count = min(clamp_word & 7u, 4u);
    for (var index = 0u; index < count; index = index + 1u) {
        let plane = draw.clamps[index];
        let distance = dot(plane.xyz, centre) - plane.w;
        if (distance < CLAMP_BAND) {
            let slope = exp((distance - CLAMP_BAND) / reach);
            let eased = CLAMP_HOLD + reach * slope;
            let across = dot(direction, plane.xyz);
            centre = centre + plane.xyz * (eased - distance);
            let bent = direction + plane.xyz * (slope - 1.0) * across;
            // (straight into the plane: nothing left along it, so it keeps its own direction)
            if (dot(bent, bent) >= 1e-8) {
                direction = normalize(bent);
            }
        }
    }
    return ClampedStrand(centre, direction);
}

fn strand_vertex(centre: vec3<f32>, direction: vec3<f32>, uv: vec2<f32>, widths: vec2<f32>) -> StrandVertex {
    let view = safe_normalize(scene.eye.xyz - centre);
    // seen end-on it narrows, never under 0.3 of its width
    let along = dot(direction, view);
    let width = (widths.y + (widths.x - widths.y) * clamp(uv.y, 0.0, 1.0))
        * max(sqrt(max(1.0 - along * along, 0.0)), 0.3);
    let across = safe_normalize(cross(direction, view));
    let facing = safe_normalize(cross(across, direction));
    let near = scene.view_proj * vec4<f32>(centre, 1.0);
    let far = scene.view_proj * vec4<f32>(centre + across * 0.01, 1.0);
    var pixel = width;
    if (near.w > 1e-6 && far.w > 1e-6) {
        let moved = (far.xy / far.w - near.xy / near.w) * scene.picture.xy * 0.5;
        let pixels = length(moved);
        if (pixels > 1e-6) {
            pixel = 0.01 / pixels;
        }
    }
    var drawn = max(width, pixel);
    // a `:fibres` strand (ADR-813) is drawn at its real width and 0.7 of a pixel more each side: room for
    // its exact coverage, worked out in the fragment stage
    if (fibre_draw()) {
        drawn = width + 1.4 * pixel;
    }
    var coverage = 0.0;
    if (drawn > 0.0) {
        coverage = clamp(width / drawn, 0.0, 1.0);
    }
    let side = select(-1.0, 1.0, uv.x >= 0.0);
    var out: StrandVertex;
    out.world = centre + across * (drawn * 0.5 * side);
    out.normal = safe_normalize(across * side + facing);
    out.coverage = coverage;
    out.pixels = vec2<f32>(width / max(pixel, 1e-12), drawn / max(pixel, 1e-12));
    return out;
}

// `vector` made unit length, or +z when it has none, never NaN
fn safe_normalize(vector: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(vector, vector);
    if (length_squared > 1e-24) {
        return vector * inverseSqrt(length_squared);
    }
    return vec3<f32>(0.0, 0.0, 1.0);
}

fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(pow((color + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), color / 12.92, color <= vec3<f32>(0.04045));
}

fn straight(texel: vec4<f32>, premultiplied: bool) -> vec4<f32> {
    if (premultiplied && texel.a > 1e-6) {
        return vec4<f32>(texel.rgb / texel.a, texel.a);
    }
    return texel;
}

fn shininess(roughness: f32) -> f32 {
    let clamped = clamp(roughness, 0.04, 1.0);
    return clamp(2.0 / (clamped * clamped * clamped * clamped) - 2.0, 1.0, 4096.0);
}

// the inverse square, held below a centimetre, windowed to nothing at the range
fn distance_falloff(distance: f32, range: f32) -> f32 {
    let inverse_square = 1.0 / max(distance * distance, 1e-4);
    if (range > 0.0) {
        let ratio = distance / range;
        let window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
        return inverse_square * window * window;
    }
    return inverse_square;
}

// `cone_falloff`, given the cosines of the half-angles
fn cone_falloff(cos_angle: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    let amount = clamp((cos_angle - cos_outer) / max(cos_inner - cos_outer, 1e-4), 0.0, 1.0);
    return amount * amount * (3.0 - 2.0 * amount);
}

struct Arrival {
    to_light: vec3<f32>,
    amount: f32,
};

// `light_arrival`
fn light_arrival(light: Light, world: vec3<f32>) -> Arrival {
    if (light.shadow.x == 0u) {
        return Arrival(safe_normalize(-light.direction.xyz), 1.0);
    }
    let toward = light.position.xyz - world;
    let to_light = safe_normalize(toward);
    var amount = distance_falloff(length(toward), light.position.w);
    if (light.shadow.x == 2u) {
        let axis = safe_normalize(light.direction.xyz);
        amount = amount * cone_falloff(-dot(to_light, axis), light.cone.x, light.cone.y);
    }
    return Arrival(to_light, amount);
}

// `cube_face`: which of a point light's six views sees `offset` from it
fn cube_face(offset: vec3<f32>) -> u32 {
    let magnitude = abs(offset);
    if (magnitude.x >= magnitude.y && magnitude.x >= magnitude.z) {
        return select(1u, 0u, offset.x >= 0.0);
    }
    if (magnitude.y >= magnitude.z) {
        return select(3u, 2u, offset.y >= 0.0);
    }
    return select(5u, 4u, offset.z >= 0.0);
}

// `project_raw`: where `point` falls in shadow view `view`'s map, as texels (a
// texel's centre at its index + 0.5) and clip depth, wherever it is; `inside` false only
// behind the view
struct Projected {
    at: vec2<f32>,
    depth: f32,
    inside: bool,
};

fn project_raw(view: ShadowView, point: vec3<f32>) -> Projected {
    let clip = view.view_proj * vec4<f32>(point, 1.0);
    if (!(clip.w > 1e-6)) {
        return Projected(vec2<f32>(0.0), 0.0, false);
    }
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    return Projected(unit * view.info.y, clip.z / clip.w, true);
}

// ADR-983: where `at` (in a view's own texels) lies in its hair's opacity maps, in theirs: the
// maps are drawn over the part of the view that holds her hair alone (`scenes::hair_fit`)
fn hair_map_place(view: ShadowView, at: vec2<f32>) -> vec2<f32> {
    let unit = at / max(view.info.y, 1.0);
    let clip = vec2<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0) * view.fitted.x + view.fitted.yz;
    return vec2<f32>(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5) * HAIR_OPACITY_SIDE;
}

// a texel's width in those maps, in metres a metre off (a perspective view's) or anywhere
fn hair_map_texel(view: ShadowView) -> f32 {
    return view.info.x * max(view.info.y, 1.0) / (HAIR_OPACITY_SIDE * max(view.fitted.x, 1.0));
}

// `project_raw`: `inside` false outside the map or past its depth too
fn project_into(view: ShadowView, point: vec3<f32>) -> Projected {
    var projected = project_raw(view, point);
    let side = view.info.y;
    projected.inside = projected.inside && projected.depth >= 0.0 && projected.depth <= 1.0
        && projected.at.x >= 0.0 && projected.at.x <= side && projected.at.y >= 0.0 && projected.at.y <= side;
    return projected;
}

// a comparison gather of the shadow map `map` (a view's `map`, ADR-800) names, at `coords` in
// that array's own unit square; `map_load` one of its texels. Gathers and loads have no implicit
// derivatives, so choosing the array in non-uniform control flow is sound.
fn map_gather(map: vec4<f32>, coords: vec2<f32>, depth: f32) -> vec4<f32> {
    let layer = i32(map.z);
    if (map.y > 0.5) {
        return textureGatherCompare(smaller_shadow_maps, shadow_sampler, coords, layer, depth);
    }
    return textureGatherCompare(shadow_maps, shadow_sampler, coords, layer, depth);
}

fn map_load(map: vec4<f32>, texel: vec2<i32>) -> f32 {
    let layer = i32(map.z);
    if (map.y > 0.5) {
        return textureLoad(smaller_shadow_maps, texel, layer, 0);
    }
    return textureLoad(shadow_maps, texel, layer, 0);
}

// ADR-915: where the light leaves the first layer of what it meets, a texel of the exit map kept
// in the second half of the same array (the nearest face turned away from the light, drawn by
// its own pass): `map_load`'s texel there
fn exit_load(map: vec4<f32>, texel: vec2<i32>) -> f32 {
    if (map.y > 0.5) {
        let layer = i32(map.z) + i32(textureNumLayers(smaller_shadow_maps)) / 2;
        return textureLoad(smaller_shadow_maps, texel, layer, 0);
    }
    let layer = i32(map.z) + i32(textureNumLayers(shadow_maps)) / 2;
    return textureLoad(shadow_maps, texel, layer, 0);
}

// `sample_shadow`: a 3×3 filter of bilinear taps is a 4×4 block of comparisons
// weighted (1 − f, 1, 1, f) each way, gathered here 2×2 at a time
fn shadow_sample(view_index: u32, point: vec3<f32>) -> f32 {
    let view = scene.shadows[view_index];
    let projected = project_into(view, point);
    if (!projected.inside) {
        return 1.0;
    }
    let depth = projected.depth;
    let texels = projected.at - vec2<f32>(0.5);
    let corner = floor(texels);
    let fraction = texels - corner;
    let weights_x = vec4<f32>(1.0 - fraction.x, 1.0, 1.0, fraction.x);
    let weights_y = vec4<f32>(1.0 - fraction.y, 1.0, 1.0, fraction.y);
    let map_side = view.map.x;
    var lit = 0.0;
    for (var block_y = 0u; block_y < 2u; block_y = block_y + 1u) {
        for (var block_x = 0u; block_x < 2u; block_x = block_x + 1u) {
            // the block whose top-left texel is (corner − 1 + 2 block): gathered where its four
            // texels meet, so no rounding picks a neighbour
            let meet = corner + vec2<f32>(f32(2u * block_x), f32(2u * block_y));
            let gathered = map_gather(view.map, meet / map_side, depth);
            let left = weights_x[2u * block_x];
            let right = weights_x[2u * block_x + 1u];
            let top = weights_y[2u * block_y];
            let bottom = weights_y[2u * block_y + 1u];
            // a gather's order: (left, bottom), (right, bottom), (right, top), (left, top)
            lit = lit + gathered.x * left * bottom + gathered.y * right * bottom
                + gathered.z * right * top + gathered.w * left * top;
        }
    }
    return lit / 9.0;
}

// `stored_depth`: a texel of view `view_index`'s map, reads off its left or top edge
// clamped to it, off its right or bottom edge reading the layer (cleared to the far plane) up
// to its array's side
fn stored_depth(view_index: u32, texel: vec2<f32>) -> f32 {
    let map = scene.shadows[view_index].map;
    let clamped = clamp(texel, vec2<f32>(0.0), vec2<f32>(map.x - 1.0));
    return map_load(map, vec2<i32>(clamped));
}
// `stored_exit`: the same texel of the view's exit map (ADR-915)
fn stored_exit(view_index: u32, texel: vec2<f32>) -> f32 {
    let map = scene.shadows[view_index].map;
    let clamped = clamp(texel, vec2<f32>(0.0), vec2<f32>(map.x - 1.0));
    return exit_load(map, vec2<i32>(clamped));
}

// `bilinear_tap`: a receiver at `depth` compared with the four texels about `at`
// (texel centres at whole numbers here), weighted by nearness — one gather where they meet
fn bilinear_tap(view_index: u32, at: vec2<f32>, depth: f32) -> f32 {
    let corner = floor(at);
    let fraction = at - corner;
    let map = scene.shadows[view_index].map;
    let gathered = map_gather(map, (corner + vec2<f32>(1.0)) / map.x, depth);
    // a gather's order: (left, bottom), (right, bottom), (right, top), (left, top)
    return mix(mix(gathered.w, gathered.z, fraction.x), mix(gathered.x, gathered.y, fraction.x), fraction.y);
}

// `pixel_noise`: interleaved gradient noise at a pixel of the picture
fn pixel_noise(pixel: vec2<f32>) -> f32 {
    return fract(52.982918 * fract(0.06711056 * pixel.x + 0.00583715 * pixel.y));
}

// `disc_tap`: tap `index` of `soft_taps` on a golden-angle spiral over the unit disc, turned
// the taps a soft shadow's search and filter each take: 32, or on a skin `:skin-shadows`' (ADR-930,
// `skin_shadow_taps`); `disc_tap` spreads that many over the disc. (Its loops keep their bound of
// 32 and stop at the count: with the count as their bound, the mesh shader's pipelines took the
// driver minutes to compile, and a picture drawn in a loop showed nothing)
var<private> soft_taps: u32 = 32u;
fn disc_tap(index: u32, turn: f32) -> vec2<f32> {
    return disc_tap_of(index, soft_taps, turn);
}
fn disc_tap_of(index: u32, count: u32, turn: f32) -> vec2<f32> {
    let radius = sqrt((f32(index) + 0.5) / f32(count));
    let angle = f32(index) * 2.399963 + turn;
    return radius * vec2<f32>(cos(angle), sin(angle));
}
// the taps a soft shadow's blocker search takes, its filter's or fewer (ADR-930, amended
// 2026-12-13): the search only learns how far its blockers stand, an average a sparse disc gives
// as well, and on her skin 8 taps of a 16-tap filter came as near the path-traced penumbra as 16
const BLOCKER_SEARCH_TAPS: u32 = 8u;

// `ShadowView::distance`: a clip depth back to a distance along the view's axis
fn view_distance(view: ShadowView, perspective: bool, depth: f32) -> f32 {
    let near = view.info.z;
    let far = view.info.w;
    if (perspective) {
        return near * far / max(far - depth * (far - near), 1e-6);
    }
    return near + depth * (far - near);
}

// `basis`: a right and an up square to the unit vector `forward`
fn right_of(forward: vec3<f32>) -> vec3<f32> {
    let hint = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(forward.y) > 0.99);
    return safe_normalize(cross(forward, hint));
}

// `receiver_slope`: how the receiver's plane changes depth a texel across the map
fn receiver_slope(view: ShadowView, point: vec3<f32>, normal: vec3<f32>, to_light: vec3<f32>) -> vec2<f32> {
    let origin = project_raw(view, point);
    if (!origin.inside) {
        return vec2<f32>(0.0);
    }
    let step = view.info.x * max((view.view_proj * vec4<f32>(point, 1.0)).w, 1e-6);
    let tangent = right_of(normal);
    let bitangent = cross(tangent, normal);
    let first = project_raw(view, point + tangent * step);
    let second = project_raw(view, point + bitangent * step);
    let away = project_raw(view, point - to_light * step);
    if (!(first.inside && second.inside && away.inside)) {
        return vec2<f32>(0.0);
    }
    let first_at = first.at - origin.at;
    let second_at = second.at - origin.at;
    let first_depth = first.depth - origin.depth;
    let second_depth = second.depth - origin.depth;
    let determinant = first_at.x * second_at.y - first_at.y * second_at.x;
    if (abs(determinant) < 1e-3) {
        return vec2<f32>(0.0);
    }
    let cap = 4.0 * abs(away.depth - origin.depth);
    let slope = vec2<f32>(first_depth * second_at.y - second_depth * first_at.y,
                          second_depth * first_at.x - first_depth * second_at.x) / determinant;
    return clamp(slope, vec2<f32>(-cap), vec2<f32>(cap));
}

// how far across the map, in texels where the receiver stands, a light of diameter `size` is
// covered by what stands `blocker` from it in front of a receiver at `receiver` (both along the
// view's axis): the half-width of the penumbra that blocker casts there, and as far from the
// point's own texel as it can stand and still cover any of the light (ADR-873)
fn light_cone(size: f32, perspective: bool, receiver: f32, blocker: f32, texel: f32) -> f32 {
    var across = size * max(receiver - blocker, 0.0);
    if (perspective) {
        across = across / max(blocker, 1e-4);
    }
    return across * 0.5 / max(texel, 1e-9);
}

// ADR-929 (`shadow_ranges`): its entry `index` (`mesh_source` reads every one as none where the
// device has no slot for them)
fn shadow_range_entry(index: u32) -> vec2<f32> {
    return shadow_ranges[index];
}
const SHADOW_RANGE_CELL: f32 = 8.0;
const SHADOW_RANGE_LEVELS: u32 = 6u;
// the least and the most depth stored in texels `low` … `high` (whole numbers, both inclusive,
// within the array's side) of a view's layer, from the level of its ranges whose cells are as
// wide as that square (so it lies across two of them each way at most); (1, 0), which says
// nothing, where the view has none or the square is wider than the coarsest cell
fn shadow_range(view_index: u32, low: vec2<f32>, high: vec2<f32>) -> vec2<f32> {
    let head = shadow_range_entry(view_index);
    if (head.x < 0.0) {
        return vec2<f32>(1.0, 0.0);
    }
    let width = max(high.x - low.x, high.y - low.y) + 1.0;
    var base = u32(head.x);
    var cells = u32(head.y);
    var cell = SHADOW_RANGE_CELL;
    var level = 0u;
    while (cell < width && level + 1u < SHADOW_RANGE_LEVELS) {
        base = base + cells * cells;
        cells = (cells + 1u) / 2u;
        cell = cell * 2.0;
        level = level + 1u;
    }
    if (cell < width) {
        return vec2<f32>(1.0, 0.0);
    }
    let first = vec2<u32>(low / cell);
    let last = min(vec2<u32>(high / cell), vec2<u32>(cells - 1u));
    var least = 3.0e38;
    var most = -3.0e38;
    for (var row = first.y; row <= last.y; row = row + 1u) {
        for (var column = first.x; column <= last.x; column = column + 1u) {
            let range = shadow_range_entry(base + row * cells + column);
            least = min(least, range.x);
            most = max(most, range.y);
        }
    }
    return vec2<f32>(least, most);
}

// ADR-930 (`:skin-shadows`, `SceneU::screen_shade.w`): a skin's soft-shadow taps, and whether the
// shadow its scattered light takes at the terminator is the point's own
fn skin_shadow_taps() -> u32 {
    return u32(clamp(abs(scene.screen_shade.w), 4.0, 32.0));
}
fn skin_shadow_lifted() -> bool {
    return scene.screen_shade.w >= 0.0;
}

// `soft_shadow`: a disc of `soft_taps` bilinear taps, its radius `softness` texels, or with a
// light `size` the penumbra its blockers cast there (percentage-closer soft shadows), each tap
// compared against the receiver's plane where it reads
// ADR-957: the narrowest penumbra, in metres across the receiver, of the soft shadows filtered
// since it was last set high (`soft_shadow` lowers it where a point's square holds both light and
// shade); what tells the mask's pass a shadow's edge sharper than its grid lies at a texel
var<private> soft_shadow_width: f32 = 1e30;
// ADR-974: the penumbra's width (metres) of what shades a point wholly, by the last of it the light
// meets, where every texel about it is in shade and nothing is filtered: no edge of the shadow lies
// there (`soft_shadow_width`), but how near its blocker stands is told
var<private> soft_shadow_umbra: f32 = 1e30;

fn soft_shadow(view_index: u32, perspective: bool, point: vec3<f32>, size: f32, softness_given: f32, turn: f32, slope: vec2<f32>) -> f32 {
    let view = scene.shadows[view_index];
    let projected = project_into(view, point);
    if (!projected.inside) {
        return 1.0;
    }
    let depth = projected.depth;
    let softness = max(softness_given, 1.0);
    // (ADR-929: every texel any tap below can read, the searches', the filter's and
    // `shadow_sample`'s, lies in this square, held to the array's side as the reads are; each
    // compares the map with the receiver's depth moved along its plane by at most `margin`.
    // Nearer the light than all of them, the point is lit, and the searches find no blocker and
    // end in `shadow_sample`: that alone, the same answer. Further than all of them, every tap is
    // in shade: 0. Only a point whose square holds both, a penumbra, is filtered)
    let map_last = scene.shadows[view_index].map.x - 1.0;
    let square_low = clamp(floor(projected.at - vec2<f32>(0.5 + softness)) - vec2<f32>(1.0), vec2<f32>(0.0), vec2<f32>(map_last));
    let square_high = clamp(floor(projected.at + vec2<f32>(softness - 0.5)) + vec2<f32>(2.0), vec2<f32>(0.0), vec2<f32>(map_last));
    let margin = length(slope) * softness * 1.0001 + 1e-6;
    let range = shadow_range(view_index, square_low, square_high);
    if (range.x <= range.y) {
        if (range.x > depth + margin) {
            if (size > 0.0) {
                return shadow_sample(view_index, point);
            }
            // (without a size, the disc's 32 taps each lit: 1)
            return 1.0;
        } else if (range.y < depth - margin) {
            if (size > 0.0) {
                let receiver = view_distance(view, perspective, depth);
                let texel = view.info.x * select(1.0, receiver, perspective);
                let radius = light_cone(size, perspective, receiver, view_distance(view, perspective, range.y), texel);
                soft_shadow_umbra = min(soft_shadow_umbra, 2.0 * clamp(radius, 1.0, softness) * texel);
            }
            return 0.0;
        }
    }
    var radius = softness;
    if (size > 0.0) {
        let receiver = view_distance(view, perspective, depth);
        var texel = view.info.x;
        if (perspective) {
            texel = texel * receiver;
        }
        var blockers = 0.0;
        var found = 0u;
        // the search's own centre first, the four texels round the point (ADR-867): the disc's
        // nearest tap lies an eighth of its radius out (four texels at 32), and a blocker narrower
        // than that right over the point was never found
        let centre = floor(projected.at - vec2<f32>(0.5));
        for (var corner = 0u; corner < 4u; corner = corner + 1u) {
            let stored = stored_depth(view_index, centre + vec2<f32>(f32(corner & 1u), f32(corner >> 1u)));
            if (stored < depth) {
                blockers = blockers + view_distance(view, perspective, stored);
                found = found + 1u;
            }
        }
        // the whole disc, to learn how far out anything nearer the light stands in front of the
        // light's own disc as the point sees it (ADR-873): `reach`, the widest of those cones
        let search_taps = min(soft_taps, BLOCKER_SEARCH_TAPS);
        var reach = 0.0;
        var nearer = 0u;
        for (var index = 0u; index < 32u; index = index + 1u) {
            if (index >= search_taps) {
                break;
            }
            let offset = disc_tap_of(index, search_taps, turn) * softness;
            let stored = stored_depth(view_index, floor(projected.at + offset));
            if (stored < depth + dot(slope, offset)) {
                let across = light_cone(size, perspective, receiver, view_distance(view, perspective, stored), texel);
                reach = max(reach, across);
                nearer = nearer + 1u;
            }
        }
        // … then that reach alone, and only what stands inside its own cone counts as a blocker:
        // a tap nearer the light but further across the map than the light's disc reaches at its
        // depth covers none of the light, and counted it shaded skin the light fully reaches
        if (nearer > 0u) {
            reach = clamp(reach, 1.0, softness);
            for (var index = 0u; index < 32u; index = index + 1u) {
                if (index >= search_taps) {
                    break;
                }
                let offset = disc_tap_of(index, search_taps, turn) * reach;
                let stored = stored_depth(view_index, floor(projected.at + offset));
                if (stored < depth + dot(slope, offset)) {
                    let distance = view_distance(view, perspective, stored);
                    if (length(offset) <= max(light_cone(size, perspective, receiver, distance, texel), 1.0)) {
                        blockers = blockers + distance;
                        found = found + 1u;
                    }
                }
            }
        }
        // none found a blocker: the disc is sparse (a tap every few texels at its rim), so
        // that is no proof of light, and a point in the shade of a thin edge the taps stepped over was
        // drawn fully lit, a speck at random pixels as the taps turn (ADR-867): the smallest filter,
        // round the point itself, says how lit it is
        if (found == 0u) {
            let nearest = shadow_sample(view_index, point);
            // (the smallest filter's edge, a texel and a half, only where that filter finds one:
            // all lit or all dark it has none, and every fully lit point was taken for an edge
            // narrower than the mask's grid, so the mask (ADR-957) stood for no lit pixel)
            if (nearest > 0.0 && nearest < 1.0) {
                soft_shadow_width = min(soft_shadow_width, 1.5 * texel);
            }
            return nearest;
        }
        let blocker = blockers / f32(found);
        radius = clamp(light_cone(size, perspective, receiver, blocker, texel), 1.0, softness);
        soft_shadow_width = min(soft_shadow_width, 2.0 * radius * texel);
    } else {
        var texel = view.info.x;
        if (perspective) {
            texel = texel * view_distance(view, perspective, depth);
        }
        soft_shadow_width = min(soft_shadow_width, 2.0 * radius * texel);
    }
    var lit = 0.0;
    for (var index = 0u; index < 32u; index = index + 1u) {
            if (index >= soft_taps) {
                break;
            }
        let offset = disc_tap(index, turn) * radius;
        lit = lit + bilinear_tap(view_index, projected.at - vec2<f32>(0.5) + offset, depth + dot(slope, offset));
    }
    return lit / f32(soft_taps);
}

// ADR-899: a directional light's cascades. A point is read from the first whose map holds it
// CASCADE_MARGIN texels inside its edge (the widest soft filter stays on the map), and blended
// toward the next over the band CASCADE_BAND of the map's half-width inside that, so the boundary
// leaves no seam; past the last cascade's band its shadow fades to lit
// (`mesh::CASCADE_MARGIN_TEXELS`, `mesh::CASCADE_BAND`)
const CASCADE_MARGIN: f32 = 34.0;
const CASCADE_BAND: f32 = 0.1;
struct CascadePick {
    view: u32,
    // how far into its band the point lies: 0 inside, 1 at the edge, where the next (or none) has it
    onward: f32,
};

fn cascade_pick(light: Light, world: vec3<f32>) -> CascadePick {
    let count = light.shadow.z;
    for (var cascade = 0u; cascade < count; cascade = cascade + 1u) {
        let view = scene.shadows[light.shadow.y + cascade];
        let clip = view.view_proj * vec4<f32>(world, 1.0);
        let edge = max(abs(clip.x), abs(clip.y));
        let inside = 1.0 - 2.0 * CASCADE_MARGIN / view.info.y;
        if (edge < inside) {
            return CascadePick(light.shadow.y + cascade, smoothstep(inside - CASCADE_BAND, inside, edge));
        }
    }
    return CascadePick(light.shadow.y + count - 1u, 1.0);
}

// `shadow_visibility`: the receiver moved toward the light and along its surface's
// normal by the light's biases, in texels where it stands, then filtered 3×3 or soft; a
// directional light with cascades (ADR-899) read from the one that holds the point, blended
// toward the next in its band, each with its own texel's biases and filter widths, so a soft
// penumbra keeps its width in the world across the boundary
// (its one or two views, a cascade's own and the next it blends to, read at one call of
// `shadow_visibility_in`: the driver inlines each call, and three of the filter's taps made the
// colour pass's pipelines four times as slow to compile, measured as ADR-953 does)
fn shadow_visibility(light: Light, world: vec3<f32>, surface_normal: vec3<f32>, to_light: vec3<f32>, turn: f32) -> f32 {
    let cascaded = light.shadow.x == 0u && light.shadow.z > 1u;
    var first = 0u;
    var count = 1u;
    var onward_share = 0.0;
    if (cascaded) {
        let pick = cascade_pick(light, world);
        first = pick.view;
        onward_share = pick.onward;
        if (pick.onward > 0.0 && pick.view + 1u < light.shadow.y + light.shadow.z) {
            count = 2u;
        }
    } else {
        first = light_view(light, world);
    }
    var here = 1.0;
    var onward = 1.0;
    for (var index = 0u; index < count; index = index + 1u) {
        let seen = shadow_visibility_in(light, first + index, world, surface_normal, to_light, turn);
        if (index == 0u) {
            here = seen;
        } else {
            onward = seen;
        }
    }
    if (!cascaded || onward_share <= 0.0) {
        return here;
    }
    return mix(here, onward, onward_share);
}

// the point a shadow view `at` of `light` is read at for `world`: moved off its surface by the
// light's normal bias along `surface_normal` and its depth bias toward the light, both in texels
// of the view where the point stands, the depth bias growing with the slope the surface is seen
// at from the light (to four times). The soft filter and the hard read (ADR-957's fallback) read
// from the same point: the hard read moved 2 mm along the normal alone acned in the tight creases
// of her laugh's mouth corners, torn brown patches the soft path never drew (c5, 2026-12-13)
fn shadow_biased(light: Light, at: u32, world: vec3<f32>, surface_normal: vec3<f32>, to_light: vec3<f32>) -> vec3<f32> {
    let view = scene.shadows[at];
    let texel = view.info.x * max((view.view_proj * vec4<f32>(world, 1.0)).w, 0.0);
    let facing = clamp(abs(dot(surface_normal, to_light)), 1e-3, 1.0);
    let slope = min(sqrt(max(1.0 - facing * facing, 0.0)) / facing, 4.0);
    let toward = light.cone.z * texel * (1.0 + slope);
    let along = light.cone.w * texel;
    return world + surface_normal * along + to_light * toward;
}

// a light's hard shadow at `world` (ADR-957's fallback where the frame has a mask): one read of
// its shadow view there, from the point the soft filter reads from (`shadow_biased`)
fn shadow_hard(light: Light, world: vec3<f32>, surface_normal: vec3<f32>, to_light: vec3<f32>) -> f32 {
    let at = light_view(light, world);
    return shadow_sample(at, shadow_biased(light, at, world, surface_normal, to_light));
}

// `shadow_visibility` read from shadow view `at` of the light
fn shadow_visibility_in(light: Light, at: u32, world: vec3<f32>, surface_normal: vec3<f32>, to_light: vec3<f32>, turn: f32) -> f32 {
    let view = scene.shadows[at];
    let texel = view.info.x * max((view.view_proj * vec4<f32>(world, 1.0)).w, 0.0);
    let biased = shadow_biased(light, at, world, surface_normal, to_light);
    // `shadow_softness`: the softness in metres as texels where the receiver stands,
    // held to 1 … 32, or 32 for a light with a size and no softness
    var softness = 0.0;
    if (light.color.w > 0.0 && texel > 0.0) {
        softness = clamp(light.color.w / texel, 1.0, 32.0);
    } else if (light.direction.w > 0.0) {
        softness = 32.0;
    }
    if (softness > 0.0) {
        let receiver_plane = receiver_slope(view, biased, surface_normal, to_light);
        return soft_shadow(at, light.shadow.x != 0u, biased, light.direction.w, softness, turn, receiver_plane);
    }
    return shadow_sample(at, biased);
}

// `hair_shadow`: the light left for a hair at `world` after its way through the hair
// before it: how far it lies behind the map's first surface, a mean of HAIR_SHADOW_TAPS (16)
// taps of a disc HAIR_SHADOW_TEXELS (6) texels round it, absorbed at HAIR_ABSORPTION (40) a metre
fn hair_shadow(light: Light, world: vec3<f32>, turn: f32) -> f32 {
    let at = light_view(light, world);
    let view = scene.shadows[at];
    let projected = project_into(view, world);
    if (!projected.inside) {
        return 1.0;
    }
    let perspective = light.shadow.x != 0u;
    let receiver = view_distance(view, perspective, projected.depth);
    var way = 0.0;
    for (var tap = 0u; tap < 16u; tap = tap + 1u) {
        let offset = disc_tap(tap * 2u, turn) * 6.0;
        let stored = stored_depth(at, floor(projected.at + offset));
        way = way + max(receiver - view_distance(view, perspective, stored), 0.0);
    }
    return exp(-draw.fibre_cut.z * way / 16.0);
}

// the shadow view of `light` that `world` is in: its own, a cube's face, or the cascade that
// holds it (ADR-899; unblended: what reads it here is soft already)
fn light_view(light: Light, world: vec3<f32>) -> u32 {
    if (light.shadow.z == 6u) {
        return light.shadow.y + cube_face(world - light.position.xyz);
    }
    if (light.shadow.x == 0u && light.shadow.z > 1u) {
        return cascade_pick(light, world).view;
    }
    return light.shadow.y;
}

"#,
    hair_through_at_wgsl!(),
    r#"
// ADR-879: the four texels of the pyramid's `level` about `place` (in the opacity maps' texels,
// a texel's centre at its half), and how far `place` lies from the first toward the last
struct HairTexels {
    top_left: vec4<f32>,
    top_right: vec4<f32>,
    bottom_left: vec4<f32>,
    bottom_right: vec4<f32>,
    fraction: vec2<f32>,
}

fn hair_texels(view_index: u32, place: vec2<f32>, level: i32) -> HairTexels {
    // (level 0's texel is two of the maps' wide, each level's twice the one before)
    let at = place / f32(2 << u32(level)) - vec2<f32>(0.5);
    let corner = floor(at);
    let base = vec2<i32>(corner);
    let last = vec2<i32>((i32(HAIR_OPACITY_SIDE) >> u32(level + 1)) - 1);
    let layer = i32(view_index);
    var texels: HairTexels;
    texels.top_left = textureLoad(hair_pyramid, clamp(base, vec2<i32>(0), last), layer, level);
    texels.top_right = textureLoad(hair_pyramid, clamp(base + vec2<i32>(1, 0), vec2<i32>(0), last), layer, level);
    texels.bottom_left = textureLoad(hair_pyramid, clamp(base + vec2<i32>(0, 1), vec2<i32>(0), last), layer, level);
    texels.bottom_right = textureLoad(hair_pyramid, clamp(base + vec2<i32>(1, 1), vec2<i32>(0), last), layer, level);
    texels.fraction = at - corner;
    return texels;
}

// ADR-879: the light let through to `distance` at `place`, from one level of the pyramid: each of
// the four texels about it read at that distance, then mixed
fn hair_level_through(view_index: u32, place: vec2<f32>, level: i32, distance: f32) -> f32 {
    return hair_texels_through(hair_texels(view_index, place, level), distance);
}

fn hair_texels_through(texels: HairTexels, distance: f32) -> f32 {
    let top = mix(hair_through_at(texels.top_left, distance), hair_through_at(texels.top_right, distance), texels.fraction.x);
    let bottom = mix(hair_through_at(texels.bottom_left, distance), hair_through_at(texels.bottom_right, distance), texels.fraction.x);
    return mix(top, bottom, texels.fraction.y);
}

// ADR-827, ADR-879: how much of `light` the hair lets through to `world` (in view `view_index`),
// averaged over the light's penumbra there, as `soft_shadow` widens an opaque one: the gap from
// the nearest hair to the point times the light's size (over the hair's distance, for a
// perspective view). A lock lifted off her forehead stamped a hard-edged blotch on it under the
// key, a light 55 cm wide. Read from the hair's pyramid: the hair before the point from four
// texels of its coarsest level (as wide as the widest penumbra, 16 texels of the maps, each way),
// then four texels of each of the two levels about the one whose texels are as wide as the
// penumbra's radius, 12 loads where the taps of the maps themselves were 48, and no noise
fn hair_transmittance(light: Light, view_index: u32, world: vec3<f32>) -> f32 {
    let view = scene.shadows[view_index];
    let projected = project_into(view, world);
    if (!projected.inside) {
        return 1.0;
    }
    let perspective = view.map.w > 0.5;
    let distance = view_distance(view, perspective, projected.depth);
    let place = hair_map_place(view, projected.at);
    let at = place - vec2<f32>(0.5);
    // (outside where its hair can be, no texel loaded: most of what a light falls on)
    if (at.x < view.hair.x || at.y < view.hair.y || at.x > view.hair.z || at.y > view.hair.w) {
        return 1.0;
    }
    // the penumbra's radius in the opacity maps' texels (each `HAIR_OPACITY_SIDE / resolution` of
    // the view's), from the distance of the hair before the point about it, as `soft_shadow`
    // finds its blockers: each texel's nearest by how near the texel is and how much its hair stops
    var level = 0.0;
    let size = light.direction.w;
    if (size > 0.0) {
        let texels = hair_texels(view_index, place, HAIR_PYRAMID_LEVELS - 1);
        let across = vec2<f32>(1.0 - texels.fraction.x, texels.fraction.x);
        let down = vec2<f32>(1.0 - texels.fraction.y, texels.fraction.y);
        var nearest = 0.0;
        var found = 0.0;
        var weight = across.x * down.x * (1.0 - texels.top_left.w);
        if (texels.top_left.x < distance) {
            nearest = nearest + texels.top_left.x * weight;
            found = found + weight;
        }
        weight = across.y * down.x * (1.0 - texels.top_right.w);
        if (texels.top_right.x < distance) {
            nearest = nearest + texels.top_right.x * weight;
            found = found + weight;
        }
        weight = across.x * down.y * (1.0 - texels.bottom_left.w);
        if (texels.bottom_left.x < distance) {
            nearest = nearest + texels.bottom_left.x * weight;
            found = found + weight;
        }
        weight = across.y * down.y * (1.0 - texels.bottom_right.w);
        if (texels.bottom_right.x < distance) {
            nearest = nearest + texels.bottom_right.x * weight;
            found = found + weight;
        }
        if (found <= 1e-6) {
            return 1.0;
        }
        nearest = nearest / found;
        var penumbra = size * (distance - nearest);
        var texel = hair_map_texel(view);
        if (perspective) {
            penumbra = penumbra / max(nearest, 1e-4);
            texel = texel * distance;
        }
        let radius = min(penumbra * 0.5 / max(texel, 1e-9), 16.0);
        // (a level's four texels mixed spread as a disc as wide across as two of its texels
        // does: level 0, two of the maps' texels wide, up to a radius of 2)
        level = clamp(log2(max(radius, 2.0)) - 1.0, 0.0, f32(HAIR_PYRAMID_LEVELS - 2));
    }
    let lower = floor(level);
    let through = hair_level_through(view_index, place, i32(lower), distance);
    let between = level - lower;
    if (between <= 0.0) {
        return through;
    }
    return mix(through, hair_level_through(view_index, place, i32(lower) + 1, distance), between);
}

// ADR-974: the light the hair within `gap` metres before `world` toward the
// light lets through, the rest of the hair on that way not counted: the opacity maps at one place
// and one level read at the gap's two ends. Two whole `hair_transmittance`s, each with a penumbra of
// its own, counted some of the hair beyond the gap as within it: her neck took her far locks twice
fn hair_gap_through(light: Light, view_index: u32, world: vec3<f32>, gap: f32, elsewhere: f32) -> f32 {
    let view = scene.shadows[view_index];
    let projected = project_into(view, world);
    if (!projected.inside) {
        return 1.0;
    }
    let perspective = view.map.w > 0.5;
    let distance = view_distance(view, perspective, projected.depth);
    let place = hair_map_place(view, projected.at);
    let at = place - vec2<f32>(0.5);
    if (at.x < view.hair.x || at.y < view.hair.y || at.x > view.hair.z || at.y > view.hair.w) {
        return 1.0;
    }
    // (the penumbra of hair half the gap away)
    var penumbra = light.direction.w * gap * 0.5;
    var texel = hair_map_texel(view);
    if (perspective) {
        penumbra = penumbra / max(distance, 1e-4);
        texel = texel * distance;
    }
    let radius = min(penumbra * 0.5 / max(texel, 1e-9), 16.0);
    let level = i32(round(clamp(log2(max(radius, 2.0)) - 1.0, 0.0, f32(HAIR_PYRAMID_LEVELS - 1))));
    // (texel by texel, and only where the maps know where in the gap the hair lies: their third
    // share is all the hair from 7 to 25 cm behind a texel's nearest, taken as spread evenly, so
    // her neck, 10 cm behind a lock, had a share of that lock on its skin, with a hard edge where
    // it came 7 cm behind. `elsewhere`, the box's own, as the point lies deeper than that)
    let texels = hair_texels(view_index, place, level);
    let top = mix(hair_gap_at(texels.top_left, distance, gap, elsewhere), hair_gap_at(texels.top_right, distance, gap, elsewhere), texels.fraction.x);
    let bottom = mix(hair_gap_at(texels.bottom_left, distance, gap, elsewhere), hair_gap_at(texels.bottom_right, distance, gap, elsewhere), texels.fraction.x);
    return mix(top, bottom, texels.fraction.y);
}

fn hair_gap_at(texel: vec4<f32>, distance: f32, gap: f32, elsewhere: f32) -> f32 {
    if (texel.w >= 1.0) {
        return 1.0;
    }
    let known = clamp(hair_through_at(texel, distance) / max(hair_through_at(texel, distance - gap), 1e-3), 0.0, 1.0);
    return mix(known, elsewhere, smoothstep(HAIR_GAP_KNOWN * 0.5, HAIR_GAP_KNOWN, distance - texel.x));
}
// how deep behind a texel's nearest hair (metres) the maps say where the hair is (`HAIR_SLICES.z`)
const HAIR_GAP_KNOWN: f32 = 0.07;

// `hair_light`: that light channel by channel, taking the hair's colour as it passes
// (HAIR_TINT 0.45)
fn hair_light(seen: f32, base: vec3<f32>) -> vec3<f32> {
    let most = max(max(base.r, base.g), max(base.b, 1e-3));
    return pow(vec3<f32>(max(seen, 0.0)), vec3<f32>(1.0) - 0.45 * base / most);
}

// the ambient light a fragment stands in: nine SH coefficients and whether it is SH at all (else
// none, ADR-909), found once a fragment by `ambient_here` (ADR-861)
struct AmbientLight {
    sh: array<vec4<f32>, 9>,
    harmonic: bool,
    // the scene's `:environment` (ADR-892): `sh` its coefficients in its own frame, times its
    // intensity, and its reflections read from its prefiltered levels
    environment: bool,
};

// ADR-892: the world's unit `direction` in the environment's own frame (`mesh::Environment::to_map`)
fn environment_way(direction: vec3<f32>) -> vec3<f32> {
    let cosine = scene.environment.y;
    let sine = scene.environment.z;
    return vec3<f32>(direction.x * cosine - direction.z * sine, direction.y, direction.x * sine + direction.z * cosine);
}

// the width of the environment's prefiltered level `level` (`environment::level_width`)
fn environment_level_width(level: u32) -> u32 {
    let width = scene.environment_size.x;
    return max(width >> level, min(width, ENVIRONMENT_NARROWEST));
}

// level `level` read bilinearly at the map-frame unit `way`, across its seam round the vertical
// and held at its top and bottom rows (`mesh::Environment::radiance_from` at level 0)
fn environment_bilinear(level: u32, way: vec3<f32>) -> vec3<f32> {
    var start = ENVIRONMENT_HEADER;
    for (var below = 0u; below < level; below = below + 1u) {
        let below_width = environment_level_width(below);
        start = start + below_width * (below_width / 2u) * 3u;
    }
    let width = environment_level_width(level);
    let height = width / 2u;
    let u = 0.5 + atan2(way.x, -way.z) / 6.28318531;
    let v = acos(clamp(way.y, -1.0, 1.0)) / 3.14159265;
    let x = u * f32(width) - 0.5;
    let y = clamp(v * f32(height) - 0.5, 0.0, f32(height - 1u));
    let left = floor(x);
    let top = floor(y);
    let across = x - left;
    let down = y - top;
    let columns = vec2<u32>(u32(i32(left) + i32(width)) % width, u32(i32(left) + 1 + i32(width)) % width);
    let rows = vec2<u32>(u32(top), min(u32(top) + 1u, height - 1u));
    var corners: array<vec3<f32>, 4>;
    for (var corner = 0u; corner < 4u; corner = corner + 1u) {
        let at = start + (rows[corner / 2u] * width + columns[corner % 2u]) * 3u;
        corners[corner] = vec3<f32>(environment_map[at], environment_map[at + 1u], environment_map[at + 2u]);
    }
    return mix(mix(corners[0], corners[1], across), mix(corners[2], corners[3], across), down);
}

// ADR-894: the roughness a reflection of the environment is read at where the reflection turns
// `turn` radians across half a pixel (`reflection_turn`): the lobe's own and the pixel's, their
// α² added (Kaplanyan and Tokuyoshi's normal-variance filtering), the pixel's the lobe
// `highlight_exponent` resolves on a curved surface (n = 2π / turn² − 8, α² = 2 / (n + 2)). A flat
// surface's turn is 0 and its roughness its own: a mirror floor stays a mirror
fn footprint_roughness(roughness: f32, turn: f32) -> f32 {
    if (turn <= 0.0) {
        return roughness;
    }
    let resolved = max(2.0 * 3.14159265 / (turn * turn) - 8.0, 0.0);
    let own = clamp(roughness, 0.0, 1.0);
    let widened = own * own * own * own + 2.0 / (resolved + 2.0);
    return min(sqrt(sqrt(widened)), 1.0);
}

// ADR-892: the radiance the environment sends along the world's unit `direction`, gathered by a
// GGX lobe of `roughness` (its prefiltered levels at roughness k / 5, mixed between the two
// round it), times its intensity
fn environment_radiance(direction: vec3<f32>, roughness: f32) -> vec3<f32> {
    let way = environment_way(direction);
    let level = clamp(roughness, 0.0, 1.0) * f32(ENVIRONMENT_LEVELS - 1u);
    let lower = min(u32(floor(level)), ENVIRONMENT_LEVELS - 1u);
    var radiance = environment_bilinear(lower, way);
    let between = level - f32(lower);
    if (between > 0.0 && lower + 1u < ENVIRONMENT_LEVELS) {
        radiance = mix(radiance, environment_bilinear(lower + 1u, way), between);
    }
    return radiance * scene.environment.x;
}

// `mesh::probe_coefficients`: inside the reach of the scene's probes, the eight round the point
// moved `bias` along the surface's normal, each by its trilinear share times DDGI's back-face
// weight ((n · toward it + 1) / 2)² + 0.2, and with moments times its visibility there
// (`probe_visible_by`, ADR-950), renormalised; elsewhere the scene's own ambient
fn ambient_here(world: vec3<f32>, normal: vec3<f32>) -> AmbientLight {
    var out: AmbientLight;
    out.sh = scene.ambient_sh;
    out.harmonic = scene.params.w > 0.5;
    out.environment = false;
    // (the scene's `:environment`, ADR-892: its own coefficients, which the GPU projected from it)
    if (scene.environment.w > 0.5) {
        for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
            let at = coefficient * 4u;
            out.sh[coefficient] = vec4<f32>(environment_map[at], environment_map[at + 1u], environment_map[at + 2u], 0.0) * scene.environment.x;
        }
        out.harmonic = true;
        out.environment = true;
    }
    if (scene.probe_spacing.w < 0.5) {
        return out;
    }
    let point = world + normal * scene.probe_origin.w;
    if (any(point < scene.probe_reach_low.xyz) || any(point > scene.probe_reach_high.xyz)) {
        return out;
    }
    let counts = max(scene.probe_counts.xyz, vec3<u32>(1u));
    let last = counts - vec3<u32>(1u);
    let along = (point - scene.probe_origin.xyz) / scene.probe_spacing.xyz;
    let base = min(vec3<u32>(max(floor(along), vec3<f32>(0.0))), last);
    let fraction = clamp(along - vec3<f32>(base), vec3<f32>(0.0), vec3<f32>(1.0));
    var sum: array<vec4<f32>, 9>;
    var total = 0.0;
    for (var corner = 0u; corner < 8u; corner = corner + 1u) {
        let offset = vec3<u32>(corner & 1u, (corner >> 1u) & 1u, (corner >> 2u) & 1u);
        let node = min(base + offset, last);
        let shares = select(vec3<f32>(1.0) - fraction, fraction, offset == vec3<u32>(1u));
        let trilinear = shares.x * shares.y * shares.z;
        let toward = scene.probe_origin.xyz + vec3<f32>(node) * scene.probe_spacing.xyz - point;
        let distance = length(toward);
        var facing = 1.0;
        if (distance > 1e-4) {
            facing = dot(toward, normal) / distance;
        }
        let half_facing = (facing + 1.0) * 0.5;
        let probe = node.x + counts.x * (node.y + counts.y * node.z);
        // (and by what stands between, when the probes say: ADR-950)
        var visible = 1.0;
        if (scene.probe_reach_high.w > 0.5) {
            let at = probe_moments_at(counts) + probe * PROBE_MOMENT_WORDS;
            let taps = probe_moment_taps(-toward / max(distance, 1e-6));
            visible = probe_visible_by(
                probe_sh[at].x,
                array<vec4<f32>, 4>(
                    probe_sh[at + taps.texels.x / 2u],
                    probe_sh[at + taps.texels.y / 2u],
                    probe_sh[at + taps.texels.z / 2u],
                    probe_sh[at + taps.texels.w / 2u]),
                taps,
                distance);
        }
        let weight = trilinear * (half_facing * half_facing + 0.2) * visible;
        if (weight <= 0.0) {
            continue;
        }
        let start = probe * 9u;
        for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
            // (between two bakes, ADR-862: the next grid's after the first's, each coefficient
            // `a (1 − t) + b t`, so a mix of 0 is the first to the bit and 1 the next)
            var here = probe_sh[start + coefficient];
            if (scene.probe_counts.w == 1u) {
                let blend = scene.probe_reach_low.w;
                here = here * (1.0 - blend) + probe_sh[counts.x * counts.y * counts.z * 9u + start + coefficient] * blend;
            }
            sum[coefficient] = sum[coefficient] + weight * here;
        }
        total = total + weight;
    }
    for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
        out.sh[coefficient] = sum[coefficient] / max(total, 1e-6);
    }
    out.harmonic = true;
    // (inside the probes' reach they stand in for the environment too, its reflections as well)
    out.environment = false;
    return out;
}

// `sh_irradiance`: Ramamoorthi and Hanrahan's irradiance from nine coefficients, held
// at 0, over π
fn sh_irradiance(sh: array<vec4<f32>, 9>, normal: vec3<f32>) -> vec3<f32> {
    let c1 = 0.429043;
    let c2 = 0.511664;
    let c3 = 0.743125;
    let c4 = 0.886227;
    let c5 = 0.247708;
    let x = normal.x;
    let y = normal.y;
    let z = normal.z;
    let irradiance = c4 * sh[0].rgb
        + 2.0 * c2 * (y * sh[1].rgb + z * sh[2].rgb + x * sh[3].rgb)
        + 2.0 * c1 * (x * y * sh[4].rgb + y * z * sh[5].rgb + x * z * sh[7].rgb)
        + (c3 * z * z - c5) * sh[6].rgb
        + c1 * (x * x - y * y) * sh[8].rgb;
    return max(irradiance, vec3<f32>(0.0)) / 3.14159265;
}

// `ambient`, from the light the fragment stands in (`ambient_here`)
fn ambient(here: AmbientLight, normal: vec3<f32>) -> vec3<f32> {
    if (here.environment) {
        // (the environment's coefficients are in its own frame, ADR-892)
        return sh_irradiance(here.sh, environment_way(normal));
    }
    if (here.harmonic) {
        return sh_irradiance(here.sh, normal);
    }
    // (no ambient light given: none, ADR-909)
    return vec3<f32>(0.0);
}

// `fresnel`: Schlick's, its grazing reflectance min(50 F0, 1)
fn fresnel(f0: f32, view_dot_half: f32) -> f32 {
    let grazing = pow(1.0 - clamp(view_dot_half, 0.0, 1.0), 5.0);
    return f0 + (min(50.0 * f0, 1.0) - f0) * grazing;
}

// `lobe_exponent`: `shininess` with no ceiling of 4096, the roughness held to 0.04 … 1
fn lobe_exponent(roughness: f32) -> f32 {
    let clamped = clamp(roughness, 0.04, 1.0);
    return max(2.0 / (clamped * clamped * clamped * clamped) - 2.0, 1.0);
}

// `highlight_exponent`: past 4096 only as sharp as a pixel resolves where the
// reflection turns `turn` radians across half of one
fn highlight_exponent(roughness: f32, turn: f32) -> f32 {
    let exponent = lobe_exponent(roughness);
    if (exponent <= 4096.0 || turn <= 0.0) {
        return exponent;
    }
    let resolved = 2.0 * 3.14159265 / (turn * turn) - 8.0;
    return min(exponent, max(resolved, 4096.0));
}

// `lobe_spread`: half the side of the box a lobe of solid angle 8π / (n + 8) is
fn lobe_spread(exponent: f32, turn: f32) -> f32 {
    return max(sqrt(8.0 * 3.14159265 / (exponent + 8.0)) * 0.5, turn);
}

// `pixel_span`: the metres a picture pixel spans at `world`
fn pixel_span(world: vec3<f32>, view: vec3<f32>) -> f32 {
    let across = right_of(view);
    let near = scene.view_proj * vec4<f32>(world, 1.0);
    let far = scene.view_proj * vec4<f32>(world + across * 0.01, 1.0);
    if (near.w > 1e-6 && far.w > 1e-6) {
        let moved = (far.xy / far.w - near.xy / near.w) * scene.picture.xy * 0.5;
        let pixels = length(moved);
        if (pixels > 1e-6) {
            return 0.01 / pixels;
        }
    }
    return 0.0;
}

// one Blinn-Phong lobe normalised to (n + 8) / 8, the BRDF's 1/π folded into the light
fn specular_lobe(roughness: f32, normal_dot_half: f32, turn: f32) -> f32 {
    let exponent = highlight_exponent(roughness, turn);
    return (exponent + 8.0) / 8.0 * pow(max(normal_dot_half, 0.0), exponent);
}

// `specular_lobes`
fn specular_lobes(normal_dot_half: f32, turn: f32) -> f32 {
    let first = specular_lobe(surface_roughness() * draw.lobes.x, normal_dot_half, turn);
    if (draw.lobes.z >= 1.0) {
        return first;
    }
    return draw.lobes.z * first + (1.0 - draw.lobes.z) * specular_lobe(surface_roughness() * draw.lobes.y, normal_dot_half, turn);
}

// `sh_radiance`: nine coefficients along `direction`, band l scaled by exp(−2 l² / n),
// held at 0
fn sh_radiance(sh: array<vec4<f32>, 9>, direction: vec3<f32>, exponent: f32) -> vec3<f32> {
    let x = direction.x;
    let y = direction.y;
    let z = direction.z;
    let first = exp(-2.0 / exponent);
    let second = exp(-8.0 / exponent);
    let radiance = 0.282095 * sh[0].rgb
        + 0.488603 * first * (y * sh[1].rgb + z * sh[2].rgb + x * sh[3].rgb)
        + 1.092548 * second * (x * y * sh[4].rgb + y * z * sh[5].rgb + x * z * sh[7].rgb)
        + 0.315392 * (3.0 * z * z - 1.0) * second * sh[6].rgb
        + 0.546274 * (x * x - y * y) * second * sh[8].rgb;
    return max(radiance, vec3<f32>(0.0));
}

// `ambient_radiance`, from the light the fragment stands in (`ambient_here`): where its
// probes light it, the rough reflections show the room round it too; under the scene's
// `:environment` the environment itself, prefiltered by the lobe's roughness (ADR-892) widened by
// the pixel's footprint, the reflection turning `turn` across half of one (ADR-894): a sharp
// map's mirror levels on a curved surface far off read no finer than a pixel resolves, and do
// not sparkle
fn ambient_radiance(here: AmbientLight, direction: vec3<f32>, exponent: f32, roughness: f32, turn: f32) -> vec3<f32> {
    if (here.environment) {
        return environment_radiance(direction, footprint_roughness(roughness, turn));
    }
    if (here.harmonic) {
        return sh_radiance(here.sh, direction, exponent);
    }
    return vec3<f32>(0.0);
}

// `mesh::environment_brdf`: Karis's EnvBRDFApprox, (scale, bias)
fn environment_brdf(roughness: f32, normal_dot_view: f32) -> vec2<f32> {
    let rough = clamp(roughness, 0.0, 1.0);
    let curve = vec4<f32>(1.0 - rough, 0.0425 - 0.0275 * rough, 1.04 - 0.572 * rough, 0.022 * rough - 0.04);
    let grazing = min(curve.x * curve.x, exp2(-9.28 * normal_dot_view)) * curve.x + curve.y;
    // held to 0 … 1 together, as `mesh::environment_brdf` holds them
    let scale = max(curve.z - 1.04 * grazing, 0.0);
    return vec2<f32>(scale, clamp(curve.w + 1.04 * grazing, 0.0, 1.0 - scale));
}

// `specular_occlusion`: Lagarde's
fn specular_occlusion(normal_dot_view: f32, occlusion: f32, roughness: f32) -> f32 {
    let power = exp2(-16.0 * clamp(roughness, 0.0, 1.0) - 1.0);
    return clamp(pow(max(normal_dot_view + occlusion, 0.0), power) - 1.0 + occlusion, 0.0, 1.0);
}

// `horizon`
fn horizon(reflected: vec3<f32>, surface_normal: vec3<f32>) -> f32 {
    let above = clamp(1.0 + dot(reflected, surface_normal), 0.0, 1.0);
    return above * above;
}

// ADR-896: the area lights by linearly transformed cosines (Heitz, Dupuy, Hill and Neubelt 2016,
// `area_lights.rs`): the fit's two tables, entry `x + 64 y` at the roughness across and
// √(1 − cos θ) down, the first table's four vec4s the inverse matrix's varying terms, the second's
// the lobe's magnitude, its Fresnel share, 0 and the clipped sphere's form factor
const LTC_SIDE: u32 = 64u;

// table `which` read between its four entries round `roughness` and `normal_dot_view`
fn ltc_entry(which: u32, roughness: f32, normal_dot_view: f32) -> vec4<f32> {
    let last = f32(LTC_SIDE - 1u);
    let along = vec2<f32>(clamp(roughness, 0.0, 1.0), sqrt(1.0 - clamp(normal_dot_view, 0.0, 1.0))) * last;
    let low = min(vec2<u32>(floor(along)), vec2<u32>(LTC_SIDE - 2u));
    let between = along - vec2<f32>(low);
    let first = which * LTC_SIDE * LTC_SIDE + low.x + low.y * LTC_SIDE;
    let upper = mix(ltc_table[first], ltc_table[first + 1u], between.x);
    let lower = mix(ltc_table[first + LTC_SIDE], ltc_table[first + LTC_SIDE + 1u], between.x);
    return mix(upper, lower, between.y);
}

// the cosine's integral along the arc between two unit directions, its z: the edge's share of the
// polygon's form factor (the fit's own rational stand-in for θ / sin θ, 1 / 2π folded in)
fn ltc_edge(start: vec3<f32>, end: vec3<f32>) -> f32 {
    let cosine = dot(start, end);
    let magnitude = abs(cosine);
    let fitted = (0.8543985 + (0.4965155 + 0.0145206 * magnitude) * magnitude)
        / (3.4175940 + (4.1616724 + magnitude) * magnitude);
    let over_sine = select(0.5 * inverseSqrt(max(1.0 - cosine * cosine, 1e-7)) - fitted, fitted, cosine > 0.0);
    return cross(start, end).z * over_sine;
}

// the same edge's whole vector (the light's vector form factor, summed over the edges)
fn ltc_edge_vector(start: vec3<f32>, end: vec3<f32>) -> vec3<f32> {
    let cosine = dot(start, end);
    let magnitude = abs(cosine);
    let fitted = (0.8543985 + (0.4965155 + 0.0145206 * magnitude) * magnitude)
        / (3.4175940 + (4.1616724 + magnitude) * magnitude);
    let over_sine = select(0.5 * inverseSqrt(max(1.0 - cosine * cosine, 1e-7)) - fitted, fitted, cosine > 0.0);
    return cross(start, end) * over_sine;
}

// an emitter as the polygon `world` sees: its centre and the two half axes its corners lie on
// at the angles `start + k 2π / sides` (a rectangle four corners on axes √2 its half sides from
// 225°; a disc `DISC_SIDES` on a circle as large in area as the disc; a sphere the disc its
// outline is from here, where it touches the cone round it; a directional light's disc a metre
// toward it); `sides` 0 where `world` is behind it or inside it
struct Polygon {
    centre: vec3<f32>,
    first_axis: vec3<f32>,
    second_axis: vec3<f32>,
    start: f32,
    sides: u32,
};
const DISC_SIDES: u32 = 12u;
// (a regular 12-gon of circumradius 1.0233 has the area of the unit disc: √(2π / (12 sin 30°)))
const DISC_RADIUS_SCALE: f32 = 1.0233267;

fn emitter_polygon(emitter: Emitter, world: vec3<f32>) -> Polygon {
    let shape = u32(emitter.centre.w);
    var centre = emitter.centre.xyz;
    var facing = emitter.facing.xyz;
    var radius = emitter.right.w;
    if (shape == 3u) {
        let offset = world - centre;
        let distance = length(offset);
        if (distance <= radius * 1.001) {
            return Polygon(centre, vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0u);
        }
        facing = offset / distance;
        centre = centre + facing * (radius * radius / distance);
        radius = radius * sqrt(distance * distance - radius * radius) / distance;
    } else if (shape == 4u) {
        centre = world - facing;
    }
    if (dot(world - centre, facing) <= 0.0) {
        return Polygon(centre, vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0u);
    }
    if (shape == 2u) {
        let right = emitter.right.xyz;
        let up = cross(facing, right);
        return Polygon(centre, right * (emitter.right.w * 1.41421356), up * (emitter.radiance.w * 1.41421356), 3.92699082, 4u);
    }
    let right = right_of(facing);
    let up = cross(facing, right);
    let drawn = radius * DISC_RADIUS_SCALE;
    return Polygon(centre, right * drawn, up * drawn, 0.0, DISC_SIDES);
}

// the radiance an emitter's light colour stands for, per unit of that colour: π / area (a
// directional light's disc a metre off: 1 / tan²), as `mesh::emitter_plan` makes its radiance
fn emitter_radiance_per_colour(emitter: Emitter) -> f32 {
    if (u32(emitter.centre.w) == 2u) {
        return 3.14159265 / max(4.0 * emitter.right.w * emitter.radiance.w, 1e-12);
    }
    return 1.0 / max(emitter.right.w * emitter.right.w, 1e-12);
}

// one corner of the polygon clipped to the horizon (z > 0), put on the sphere and joined to the
// one before
fn ltc_corner(point: vec3<f32>, previous: ptr<function, vec3<f32>>, first: ptr<function, vec3<f32>>, started: ptr<function, bool>) -> f32 {
    let direction = safe_normalize(point);
    var share = 0.0;
    if (*started) {
        share = ltc_edge(*previous, direction);
    } else {
        *first = direction;
        *started = true;
    }
    *previous = direction;
    return share;
}

// a point or offset in the lobe's frame `across`, `beside`, `normal`, moved by the inverse matrix
// `inverse` (its four varying terms, its middle 1)
fn ltc_moved(offset: vec3<f32>, across: vec3<f32>, beside: vec3<f32>, normal: vec3<f32>, inverse: vec4<f32>) -> vec3<f32> {
    let local = vec3<f32>(dot(offset, across), dot(offset, beside), dot(offset, normal));
    return vec3<f32>(inverse.x * local.x + inverse.z * local.z, local.y, inverse.y * local.x + inverse.w * local.z);
}

// the integral over `polygon`, seen from `world`, of the clamped cosine moved by the inverse
// matrix `inverse` (`ltc_entry(0, …)`; (1, 0, 0, 1): the cosine itself, Lambert's) in the frame
// `across`, `beside`, `normal`: the polygon clipped to the horizon corner by corner as it is walked
// (Sutherland and Hodgman's, so no corner is kept), one-sided (`emitter_polygon` gives none
// behind it, so the sign is only the winding's). The move is linear, so the polygon's centre and
// axes are moved once and its corners made from them (few registers: a fragment stage that holds
// too many is run narrower on some cards, the whole shader slower for it)
fn ltc_integral(polygon: Polygon, world: vec3<f32>, across: vec3<f32>, beside: vec3<f32>, normal: vec3<f32>, inverse: vec4<f32>) -> f32 {
    if (polygon.sides == 0u) {
        return 0.0;
    }
    let centre = ltc_moved(polygon.centre - world, across, beside, normal, inverse);
    let first_axis = ltc_moved(polygon.first_axis, across, beside, normal, inverse);
    let second_axis = ltc_moved(polygon.second_axis, across, beside, normal, inverse);
    let step = 6.28318531 / f32(polygon.sides);
    let turn = vec2<f32>(cos(step), sin(step));
    var angle = vec2<f32>(cos(polygon.start), sin(polygon.start));
    var sum = 0.0;
    var previous = vec3<f32>(0.0);
    var first = vec3<f32>(0.0);
    var started = false;
    var current = centre + first_axis * angle.x + second_axis * angle.y;
    for (var corner = 1u; corner <= polygon.sides; corner = corner + 1u) {
        angle = vec2<f32>(angle.x * turn.x - angle.y * turn.y, angle.x * turn.y + angle.y * turn.x);
        let moved = centre + first_axis * angle.x + second_axis * angle.y;
        if (current.z > 0.0) {
            sum = sum + ltc_corner(current, &previous, &first, &started);
        }
        if ((current.z > 0.0) != (moved.z > 0.0)) {
            let crossing = current + (moved - current) * (current.z / (current.z - moved.z));
            sum = sum + ltc_corner(vec3<f32>(crossing.xy, 0.0), &previous, &first, &started);
        }
        current = moved;
    }
    if (started) {
        sum = sum + ltc_edge(previous, first);
    }
    return abs(sum);
}

// the light's own vector form factor at `world`: the polygon unclipped, put on the sphere about
// it; its direction the way the light comes from on the whole, its length the form factor of a
// surface square to that way
fn ltc_vector(polygon: Polygon, world: vec3<f32>) -> vec3<f32> {
    if (polygon.sides == 0u) {
        return vec3<f32>(0.0);
    }
    let step = 6.28318531 / f32(polygon.sides);
    let turn = vec2<f32>(cos(step), sin(step));
    var angle = vec2<f32>(cos(polygon.start), sin(polygon.start));
    var sum = vec3<f32>(0.0);
    var previous = vec3<f32>(0.0);
    for (var corner = 0u; corner <= polygon.sides; corner = corner + 1u) {
        let direction = safe_normalize(polygon.centre + polygon.first_axis * angle.x + polygon.second_axis * angle.y - world);
        angle = vec2<f32>(angle.x * turn.x - angle.y * turn.y, angle.x * turn.y + angle.y * turn.x);
        if (corner > 0u) {
            sum = sum + ltc_edge_vector(previous, direction);
        }
        previous = direction;
    }
    // (the polygon's winding either way: toward the light)
    if (dot(sum, polygon.centre - world) < 0.0) {
        sum = -sum;
    }
    return sum;
}

// the frame a lobe about `normal` seen from `view` is fitted in: across toward the view, beside it
fn ltc_across(normal: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let along = view - normal * dot(view, normal);
    if (dot(along, along) < 1e-8) {
        return right_of(normal);
    }
    return normalize(along);
}

// the emitter a shaped light is the shape of (`facing.w`, one past its light's index), or the
// emitter count when none
fn shaped_emitter(slot: u32) -> u32 {
    let count = u32(scene.picture.z);
    for (var index = 0u; index < count; index = index + 1u) {
        if (u32(scene.emitters[index].facing.w) == slot + 1u) {
            return index;
        }
    }
    return count;
}

// how a shaped light's light falls on a surface, as a point light's terms take it: `way` the
// direction it comes from on the whole, `amount` what its light square to that way is of the
// light its centre would give (1 for a small or far one), `lambert` the cosine-weighted share of
// it the surface's horizon leaves (Lambert's term in a point light's place; −1: not a shaped light)
struct AreaLight {
    way: vec3<f32>,
    amount: f32,
    lambert: f32,
};

// ADR-896: a shaped light's diffuse. Its radiance (π colour / area, as its image's) over the
// polygon its shape is from `world`, clipped to the horizon of `diffuse_normal`, Lambert's
// integral exactly; and, where the surface's diffuse is not Lambert's (`needs_way`: a skin's
// scattering, an iris under its cornea, a cloth's sheen), its vector form factor's way and size,
// which those terms take in place of the centre's. The inverse square is the polygon's own, so
// only the shadow, cone and range window of `arriving` are kept (`spread_out`, the centre's
// distance squared, takes the inverse square back out)
fn area_light(slot: u32, to_light: vec3<f32>, world: vec3<f32>, diffuse_normal: vec3<f32>, needs_way: bool, spread_out: f32) -> AreaLight {
    let index = shaped_emitter(slot);
    if (index >= u32(scene.picture.z)) {
        return AreaLight(to_light, 1.0, -1.0);
    }
    let emitter = scene.emitters[index];
    let polygon = emitter_polygon(emitter, world);
    let scale = emitter_radiance_per_colour(emitter) * spread_out;
    let across = right_of(diffuse_normal);
    let beside = cross(diffuse_normal, across);
    let lambert = ltc_integral(polygon, world, across, beside, diffuse_normal, vec4<f32>(1.0, 0.0, 0.0, 1.0)) * scale;
    if (!needs_way) {
        return AreaLight(to_light, 1.0, lambert);
    }
    let vector = ltc_vector(polygon, world);
    let size = length(vector);
    if (size <= 1e-12) {
        return AreaLight(to_light, 0.0, lambert);
    }
    return AreaLight(vector / size, size * scale, lambert);
}

// `view_distance`: how far along the camera's view a clip depth lies
fn camera_distance(view_proj: mat4x4<f32>, depth: f32) -> f32 {
    let depth_row = vec4<f32>(view_proj[0].z, view_proj[1].z, view_proj[2].z, view_proj[3].z);
    let w_row = vec4<f32>(view_proj[0].w, view_proj[1].w, view_proj[2].w, view_proj[3].w);
    let w_length = dot(w_row.xyz, w_row.xyz);
    if (w_length < 1e-12) {
        return depth / max(sqrt(dot(depth_row.xyz, depth_row.xyz)), 1e-12);
    }
    let slope = dot(depth_row.xyz, w_row.xyz) / w_length;
    let offset = depth_row.w - slope * w_row.w;
    let gap = depth - slope;
    if (abs(gap) < 1e-12) {
        return 3.4028235e38;
    }
    return offset / gap;
}

// `occlusion_tap`: a golden-angle spiral over the hemisphere, as a share of the radius
fn occlusion_tap(index: u32) -> vec3<f32> {
    let share = (f32(index) + 0.5) / 16.0;
    let angle = f32(index) * 2.399963;
    let across = sqrt(share);
    let reach = 0.2 + 0.8 * share * share;
    return vec3<f32>(cos(angle) * across * reach, sin(angle) * across * reach, sqrt(1.0 - share) * reach);
}

// `ambient_occlusion`: how much of the ambient light reaches `world` past what the
// camera's depth view (scene.occlusion.z, one past its index; 0 without) holds round it
// how much of what lies behind a knit on an opaque garment shows through it here (ADR-842): its
// opened cover's open share (`knit_alpha`), only where the camera's view beneath the cloth
// (`scene.params.z`, one past its index) finds a surface within `:knit-contact`
// (`DrawU::clamps[0].z`) of it, fading to none there: only skin the cloth lies on shows, never
// what a panel stands off. The gap is taken square to the cloth (the view's along the eye's ray,
// times how squarely the cloth faces it). 0 for any other draw, or with no such view
fn knit_through(fragment: VertexOut, surface_normal: vec3<f32>) -> f32 {
    let knit = draw.clamps[0];
    let at = u32(scene.params.z);
    if ((draw.flags.y & 16384u) == 0u || knit.x <= 0.0 || at == 0u || surface_kind() == 3u) {
        return 0.0;
    }
    let view = scene.shadows[at - 1u];
    let clip = view.view_proj * vec4<f32>(fragment.world, 1.0);
    if (clip.w <= 1e-6) {
        return 0.0;
    }
    let across_unit = clip.x / clip.w * 0.5 + 0.5;
    let down_unit = 0.5 - clip.y / clip.w * 0.5;
    if (across_unit < 0.0 || across_unit >= 1.0 || down_unit < 0.0 || down_unit >= 1.0) {
        return 0.0;
    }
    // (the least gap of the 2×2 texels round the point, so the contact's edge fades smoothly as
    // she moves rather than stepping texel by texel)
    let side = i32(view.info.y);
    let corner = vec2<i32>(floor(vec2<f32>(across_unit, down_unit) * f32(side) - vec2<f32>(0.5)));
    var nearest = 1.0;
    for (var tap = 0; tap < 4; tap = tap + 1) {
        let texel = clamp(corner + vec2<i32>(tap % 2, tap / 2), vec2<i32>(0), vec2<i32>(side - 1));
        nearest = min(nearest, map_load(view.map, texel));
    }
    let beneath = camera_distance(view.view_proj, nearest);
    let own = camera_distance(view.view_proj, clip.z / clip.w);
    let to_eye = safe_normalize(scene.eye.xyz - fragment.world);
    let facing = clamp(abs(dot(surface_normal, to_eye)), 0.05, 1.0);
    let gap = max(beneath - own, 0.0) * facing;
    let contact = 1.0 - smoothstep(0.0, max(knit.z, 1e-4), gap);
    return (1.0 - knit_alpha(fragment)) * contact;
}

// the ground-truth occlusion at `world` (ADR-885): the grid's 2×2 texels round where it falls in
// the camera's depth view, each weighed by its bilinear share and by how near the depth its texel
// stands for lies to this point's, so a fragment beside a silhouette takes its own side's
fn gtao_here(world: vec3<f32>) -> f32 {
    let at = u32(scene.occlusion.z);
    if (at == 0u) {
        return 1.0;
    }
    let view = scene.shadows[at - 1u];
    let clip = view.view_proj * vec4<f32>(world, 1.0);
    if (clip.w <= 1e-6) {
        return 1.0;
    }
    let side = i32(view.info.y);
    let scale = select(1, 2, side > GTAO_HALF_FROM);
    let grid_side = (side + scale - 1) / scale;
    let place = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5) * f32(side);
    let own = camera_distance(view.view_proj, clip.z / clip.w);
    // (a grid texel stands for its view texel's centre)
    let grid_place = (place - vec2<f32>(0.5)) / f32(scale);
    let corner = floor(grid_place);
    let share = grid_place - corner;
    let tolerance = 0.02 * abs(own) + 0.002;
    var total = 0.0;
    var weights = 0.0;
    for (var tap = 0; tap < 4; tap = tap + 1) {
        let offset = vec2<i32>(tap % 2, tap / 2);
        let grid = clamp(vec2<i32>(corner) + offset, vec2<i32>(0), vec2<i32>(grid_side - 1));
        let stored = camera_distance(view.view_proj, map_load(view.map, grid * scale));
        let bilinear = select(1.0 - share.x, share.x, offset.x == 1) * select(1.0 - share.y, share.y, offset.y == 1);
        let apart = abs(stored - own) / tolerance;
        let weight = bilinear * (1.0 / (1.0 + apart * apart * apart * apart) + 1e-4);
        total = total + weight * gtao_visibility[u32(grid.y * grid_side + grid.x)];
        weights = weights + weight;
    }
    return select(1.0, total / weights, weights > 0.0);
}

// ADR-957 (`shadow_mask.rs`): the mask's grid, half the picture each way, rounded up
fn shadow_mask_grid() -> vec2<u32> {
    return (vec2<u32>(scene.picture.xy) + vec2<u32>(1u)) / 2u;
}

// whether a light's shadow is soft (`shadow_visibility_in` filters it): a softness or a size
// (`shadow_mask::soft`)
fn light_soft(light: Light) -> bool {
    return light.color.w > 0.0 || light.direction.w > 0.0;
}

// `octahedral_square`'s way back: the unit direction a point of the square stands for
fn octahedral_direction(square: vec2<f32>) -> vec3<f32> {
    let folded = square * 2.0 - vec2<f32>(1.0);
    var direction = vec3<f32>(folded.x, 1.0 - abs(folded.x) - abs(folded.y), folded.y);
    let under = max(-direction.y, 0.0);
    direction.x = direction.x + select(under, -under, direction.x >= 0.0);
    direction.z = direction.z + select(under, -under, direction.z >= 0.0);
    return safe_normalize(direction);
}

// how far, in metres, a mask texel's plane may lie from a point `distance` from the eye and
// still stand for it; how far apart two of its texels' visibilities may be before a fragment
// between them runs its shadow itself (an edge sharper than the grid); the least share of the
// 2×2 texels' weight that must agree with the fragment
const SHADOW_MASK_REACH: f32 = 0.004;
const SHADOW_MASK_REACH_SHARE: f32 = 0.01;
const SHADOW_MASK_STEP: f32 = 0.25;
const SHADOW_MASK_AGREEING: f32 = 0.5;
// … and how squarely toward a light a surface must face for the mask to stand for its shadow: at
// its terminator and beyond, its own shadow turns faster than the grid holds (the underside of a
// toe curled to the floor took the lit front's), and only skin, scattering, reads it there
const SHADOW_MASK_LIGHT_FACING: f32 = 0.1;
// the highest visibility a channel keeps (the step above, 1, says an edge sharper than the grid
// lies here); how many grid texels across a penumbra must be for the grid to hold it (a toe's
// shadow on the floor it stands on, hardening to a pixel's line at the contact, fell between its
// texels and was drawn lit)
const SHADOW_MASK_HIGHEST: f32 = 65534.0 / 65535.0;
// … and the line between it and the mark, half a step above it: a channel read back is its
// step times 1/65535 as the card works it out, which can lie a rounding above
// `SHADOW_MASK_HIGHEST` (every lit texel read as marked, and the mask stood for nothing lit)
const SHADOW_MASK_MARKED: f32 = 65534.5 / 65535.0;
const SHADOW_MASK_NARROWEST: f32 = 2.0;

// ADR-957: the first four shadowed lights' soft shadows at `world`, a point of a surface whose
// own normal is `surface_normal`, from the mask's 2×2 texels round where it falls in the picture,
// each weighed by its bilinear share and by how near its plane and normal lie to the point's;
// below 0 for a light the mask cannot stand for here (too little agrees, or the texels differ by
// a step), whose shadow the fragment then runs itself. All below 0 without a mask
// (`SceneU::keep_off_count.y` 0)
// why the mask did or did not stand for the fragment (`SHADOW_MASK_WHY`): 0 never asked, 1 no
// mask for this surface, 3 too little agrees, 4 a step, 5 narrow, 6 stood (for the first light),
// 7 no depth view
var<private> mask_reason: u32 = 0u;
// whether this frame has a mask for this surface: where it has, a light's soft shadow the mask
// does not stand for at a point (an edge sharper than its grid, or too little agrees) is that
// light's hard shadow there, `shadow_sample`, not the soft filter: with the soft filter in reach
// of every fragment, the colour pass ran at the cost of its registers whatever the mask stood for,
// and the mask saved nothing (c5, 2026-12-13). Where it has none, the soft filter as before
var<private> mask_covers: bool = false;
// ADR-974: which of the mask's four lights (a bit each) it holds a share for as read through her box,
// the hair's in it. Such a share is as smooth as the box, so it stands across a step between
// texels, by whatever of them agrees at all
var<private> mask_boxed: u32 = 0u;
const MASK_LOOSE_LEAST: f32 = 0.02;
const MASK_LOOSE_TURN: f32 = 0.0;

fn shadow_mask_here(world: vec3<f32>, surface_normal: vec3<f32>) -> vec4<f32> {
    let none = vec4<f32>(-1.0);
    let wanted = scene.keep_off_count.y;
    let at = u32(scene.occlusion.z);
    if (wanted == 0u || at == 0u) {
        mask_reason = select(1u, 7u, at == 0u);
        return none;
    }
    mask_covers = true;
    let clip = scene.shadows[at - 1u].view_proj * vec4<f32>(world, 1.0);
    if (clip.w <= 1e-6) {
        return none;
    }
    let grid = shadow_mask_grid();
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    // (a texel stands for its centre)
    let place = unit * vec2<f32>(grid) - vec2<f32>(0.5);
    let corner = floor(place);
    let share = place - corner;
    let reach = SHADOW_MASK_REACH + SHADOW_MASK_REACH_SHARE * clip.w;
    var total = vec4<f32>(0.0);
    var weights = 0.0;
    var low = vec4<f32>(2.0);
    var high = vec4<f32>(-1.0);
    var loose = vec4<f32>(0.0);
    var loose_weights = 0.0;
    var loose_most = 0.0;
    var boxed = 0u;
    for (var tap = 0; tap < 4; tap = tap + 1) {
        let offset = vec2<i32>(tap % 2, tap / 2);
        let texel = clamp(vec2<i32>(corner) + offset, vec2<i32>(0), vec2<i32>(grid) - vec2<i32>(1));
        let mask_index = u32(texel.y) * grid.x + u32(texel.x);
        let record = shadow_mask[mask_index];
        if (record.y == 0xffffffffu) {
            continue;
        }
        let normal = octahedral_direction(unpack2x16unorm(record.x));
        let apart = abs(dot(normal, world) - bitcast<f32>(record.y)) / reach;
        let near_plane = 1.0 / (1.0 + apart * apart * apart * apart);
        let alike = dot(normal, surface_normal);
        let agree = smoothstep(0.7, 0.9, alike) * near_plane;
        // (her box's share, ADR-974, over a wider turn of the surface: where her side turns from the
        // eye its texels' normals lie so far apart that one alone agreed, and its square showed)
        let agree_loose = smoothstep(MASK_LOOSE_TURN, 0.9, alike) * near_plane;
        let bilinear = select(1.0 - share.x, share.x, offset.x == 1) * select(1.0 - share.y, share.y, offset.y == 1);
        let seen = vec4<f32>(unpack2x16unorm(record.z), unpack2x16unorm(record.w));
        if (bilinear * agree_loose > loose_most) {
            loose_most = bilinear * agree_loose;
            boxed = (record.x & 3u) | ((record.x >> 14u) & 12u);
        }
        loose = loose + bilinear * agree_loose * seen;
        loose_weights = loose_weights + bilinear * agree_loose;
        if (agree < 0.5 || bilinear <= 0.0) {
            continue;
        }
        total = total + bilinear * agree * seen;
        weights = weights + bilinear * agree;
        low = min(low, seen);
        high = max(high, seen);
    }
    var across = none;
    if (loose_weights > MASK_LOOSE_LEAST && boxed != 0u) {
        mask_boxed = boxed;
        across = select(none, loose / loose_weights, (vec4<u32>(boxed) & vec4<u32>(1u, 2u, 4u, 8u)) != vec4<u32>(0u));
    }
    if (weights < SHADOW_MASK_AGREEING) {
        mask_reason = 3u;
        return across;
    }
    let stepped = high - low > vec4<f32>(SHADOW_MASK_STEP);
    let narrow = high > vec4<f32>(SHADOW_MASK_MARKED);
    let sharp = stepped | narrow;
    mask_reason = select(select(6u, 4u, stepped.x), 5u, narrow.x);
    return select(select(total / weights, none, sharp), across, across >= vec4<f32>(0.0));
}

// the screen-space global illumination at `world` (ADR-898): the grid's 2×2 texels round where
// it falls in the camera's depth view, each weighed by its bilinear share and by how near the
// depth its texel stands for lies to this point's (as `gtao_here`): rgb the light found, a the
// share of the sky nothing covered
fn ssgi_here(world: vec3<f32>) -> vec4<f32> {
    let open = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    let at = u32(scene.occlusion.z);
    if (at == 0u) {
        return open;
    }
    let view = scene.shadows[at - 1u];
    let clip = view.view_proj * vec4<f32>(world, 1.0);
    if (clip.w <= 1e-6) {
        return open;
    }
    let side = i32(view.info.y);
    let grid_side = (side + SSGI_GRID_SCALE - 1) / SSGI_GRID_SCALE;
    let place = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5) * f32(side);
    let own = camera_distance(view.view_proj, clip.z / clip.w);
    let grid_place = (place - vec2<f32>(0.5)) / f32(SSGI_GRID_SCALE);
    let corner = floor(grid_place);
    let share = grid_place - corner;
    let tolerance = 0.02 * abs(own) + 0.002;
    var total = vec4<f32>(0.0);
    var weights = 0.0;
    for (var tap = 0; tap < 4; tap = tap + 1) {
        let offset = vec2<i32>(tap % 2, tap / 2);
        let grid = clamp(vec2<i32>(corner) + offset, vec2<i32>(0), vec2<i32>(grid_side - 1));
        let stored = camera_distance(view.view_proj, map_load(view.map, grid * SSGI_GRID_SCALE));
        let bilinear = select(1.0 - share.x, share.x, offset.x == 1) * select(1.0 - share.y, share.y, offset.y == 1);
        let apart = abs(stored - own) / tolerance;
        let weight = bilinear * (1.0 / (1.0 + apart * apart * apart * apart) + 1e-4);
        let packed = ssgi_light[u32(grid.y * grid_side + grid.x)];
        let texel = vec4<f32>(
            ssr_half(packed.x & 65535u), ssr_half(packed.x >> 16u),
            ssr_half(packed.y & 65535u), ssr_half(packed.y >> 16u)
        );
        total = total + weight * texel;
        weights = weights + weight;
    }
    return select(open, total / weights, weights > 0.0);
}

fn ambient_occlusion(world: vec3<f32>, normal: vec3<f32>) -> f32 {
    // (the ground-truth occlusion in place of the taps where the scene has it, ADR-885)
    if (scene.screen_shade.x > 0.0) {
        return 1.0 - scene.screen_shade.x * (1.0 - gtao_here(world));
    }
    let radius = scene.occlusion.x;
    let at = u32(scene.occlusion.z);
    if (at == 0u || radius <= 0.0) {
        return 1.0;
    }
    let view = scene.shadows[at - 1u];
    let own = view.view_proj * vec4<f32>(world, 1.0);
    if (own.w <= 1e-6) {
        return 1.0;
    }
    let own_distance = camera_distance(view.view_proj, own.z / own.w);
    var helper = vec3<f32>(1.0, 0.0, 0.0);
    if (abs(normal.y) < 0.99) {
        helper = vec3<f32>(0.0, 1.0, 0.0);
    }
    let across = safe_normalize(cross(helper, normal));
    let along = cross(normal, across);
    let side = u32(view.info.y);
    var occluded = 0.0;
    for (var index = 0u; index < 16u; index = index + 1u) {
        let tap = occlusion_tap(index);
        let point = world + (across * tap.x + along * tap.y + normal * tap.z) * radius;
        let clip = view.view_proj * vec4<f32>(point, 1.0);
        if (clip.w <= 1e-6) {
            continue;
        }
        let across_unit = clip.x / clip.w * 0.5 + 0.5;
        let down_unit = 0.5 - clip.y / clip.w * 0.5;
        if (across_unit < 0.0 || across_unit >= 1.0 || down_unit < 0.0 || down_unit >= 1.0) {
            continue;
        }
        let column = min(u32(across_unit * f32(side)), side - 1u);
        let row = min(u32(down_unit * f32(side)), side - 1u);
        let stored = camera_distance(view.view_proj, map_load(view.map, vec2<i32>(i32(column), i32(row))));
        let reached = camera_distance(view.view_proj, clip.z / clip.w);
        if (stored < reached - radius * 0.05) {
            occluded = occluded + min(radius / max(abs(own_distance - stored), 1e-6), 1.0);
        }
    }
    return clamp(1.0 - scene.occlusion.y * occluded / 16.0, 0.0, 1.0);
}

// contact shadows (ADR-818, the GPU painter only): how much of a shadowed light reaches `world` past what lies
// within the contact reach of it toward the light (`scene.screen_shade.y`, ADR-885: `CONTACT_REACH`
// with `:ambient-occlusion`, `:contact-shadows`' own, 0 for none), as the camera's depth view holds it
const CONTACT_REACH: f32 = 0.03;
const CONTACT_STEPS: u32 = 8u;
const CONTACT_THICKNESS: f32 = 0.03;
// how deep a `:contact-caster` is taken to be behind its front surface (ADR-837 amended): cloth
// a few millimetres thick (her bikini's hems 3.2 mm round, its cups lined), so a ray toward a
// light that passes behind a hem seen edge-on, not through it, is not blocked (with the 3 cm the
// camera's view assumes, every edge seen side-on drew a near-black line on the skin beside it)
const CASTER_THICKNESS: f32 = 0.008;
// how deep anything in the whole camera view is taken to be behind its front surface when a
// skin's march reads that view (ADR-885: `:contact-shadows` with `:subsurface`): a finger's
// thickness, so a finger on a thigh or the chin over the neck shades the skin under it, and a hem
// seen edge-on behind which the ray passes blocks it less than the 3 cm the view assumes elsewhere
const SKIN_CONTACT_THICKNESS: f32 = 0.012;
// how far along its reflected direction a surface looks for what hides the room from it
const REFLECTION_REACH: f32 = 0.04;
fn contact_shadow(light: Light, world: vec3<f32>, to_light: vec3<f32>, surface_normal: vec3<f32>, to_eye: vec3<f32>, turn: f32) -> f32 {
    let reach = scene.screen_shade.y;
    if (reach <= 0.0) {
        return 1.0;
    }
    let spread = light_spread(light, world);
    if (spread >= WIDE_LIGHT) {
        return wide_light_open(u32(scene.occlusion.z), world, to_light, reach, surface_normal, to_eye, spread, CONTACT_THICKNESS, turn);
    }
    return screen_blocked_in(u32(scene.occlusion.z), world, to_light, reach, surface_normal, to_eye, light_spread(light, world), CONTACT_THICKNESS, 0.0);
}
// on skin (ADR-837): the same march, through the depth of the `:contact-caster` draws alone
// (cloth), so what lies on her shades her and her own creases, never in that view, do not.
// With `:contact-shadows` and `:subsurface` (ADR-885, `scene.screen_shade.z`) it reads the whole
// camera view instead, its steps moved by the pixel's `noise` (0 … 1): what it shades goes into
// the light the scattering spreads, which softens the line and averages the noise, so a hand on
// a thigh shades the thigh where ADR-818's amendment drew hard lines in every crease
fn contact_shadow_on_skin(light: Light, world: vec3<f32>, to_light: vec3<f32>, surface_normal: vec3<f32>, to_eye: vec3<f32>, noise: f32) -> f32 {
    let reach = scene.screen_shade.y;
    if (reach <= 0.0) {
        return 1.0;
    }
    if (scene.screen_shade.z > 0.5 && screen_scattered()) {
        return screen_blocked_in(u32(scene.occlusion.z), world, to_light, reach, surface_normal, to_eye, light_spread(light, world), SKIN_CONTACT_THICKNESS, noise);
    }
    // (most of her skin has no cloth near it: the march, 12 steps toward each light, only where
    // the casters' pyramid holds a caster within reach, else she paid 2.5 ms at her bust for nothing)
    if (!caster_within_reach(u32(scene.occlusion.w), world, reach)) {
        return 1.0;
    }
    return screen_blocked_in(u32(scene.occlusion.w), world, to_light, reach, surface_normal, to_eye, light_spread(light, world), CASTER_THICKNESS, 0.0);
}
// whether any caster lies within `reach` of `world` as the casters' view (one before `at`)
// sees it, in any direction, so for every light at once: the casters' pyramid at the level whose
// texel spans the reach in that view's pixels there, the 3×3 texels round the point's (a disc of
// the reach then lies inside them), any nearer than the far plane (ADR-837). It cannot
// miss: what blocks a light from `world` within the reach lies inside that disc. (Probes along
// each light's way missed up to 94 % of the shade: a hem is crossed in the march's first
// millimetres.) Where the view cannot say, it answers yes, and the march decides.
fn caster_within_reach(at: u32, world: vec3<f32>, reach_given: f32) -> bool {
    if (at == 0u) {
        return false;
    }
    let view = scene.shadows[at - 1u];
    let side = f32(view.info.y);
    let clip = view.view_proj * vec4<f32>(world, 1.0);
    if (clip.w <= 1e-6) {
        return true;
    }
    let at_texel = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5) * side;
    // the reach in the view's pixels at this depth, a quarter more for a point of the march
    // nearer the camera than `world`, and a pixel for the texel the march rounds to
    let row_scale = length(vec3<f32>(view.view_proj[0].x, view.view_proj[1].x, view.view_proj[2].x));
    let reach = 1.25 * reach_given * side * max(row_scale, 1e-6) / (2.0 * clip.w) + 1.0;
    let levels = i32(textureNumLevels(caster_pyramid));
    let level = clamp(i32(ceil(log2(reach))), 0, levels - 1);
    let size = vec2<i32>(textureDimensions(caster_pyramid, level));
    let corner = vec2<i32>(floor(at_texel / f32(1 << u32(level)))) - vec2<i32>(1);
    for (var row = 0; row < 3; row = row + 1) {
        for (var column = 0; column < 3; column = column + 1) {
            let texel = clamp(corner + vec2<i32>(column, row), vec2<i32>(0), size - vec2<i32>(1));
            if (textureLoad(caster_pyramid, texel, level).r < 1.0) {
                return true;
            }
        }
    }
    return false;
}
// a light's unshadowed share of a skin point's light (ADR-837): what reaches it, by its colour
// and the skin's own response to it (`skin_diffuse`, which still lights past the terminator, so
// not a bare cosine: cut at n·l ≤ 0 the shading moved 60 levels). The contact march runs only for
// `mesh::SKIN_PROFILE` (ADR-794): each Gaussian's variance (mm²) and its red, green and blue weights
const SKIN_PROFILE_VARIANCES: array<f32, 6> = array<f32, 6>(0.0064, 0.0484, 0.187, 0.567, 1.99, 7.41);
const SKIN_PROFILE_WEIGHTS: array<vec3<f32>, 6> = array<vec3<f32>, 6>(
    vec3<f32>(0.233, 0.455, 0.649), vec3<f32>(0.1, 0.336, 0.344), vec3<f32>(0.118, 0.198, 0.0),
    vec3<f32>(0.113, 0.007, 0.007), vec3<f32>(0.358, 0.004, 0.0), vec3<f32>(0.078, 0.0, 0.0));

// ADR-864: the light that comes through a skin from behind (Jimenez, Whelan, Sundstedt and
// Gutierrez 2010, "Real-time realistic skin translucency"): how far it travelled inside is the
// distance from where the light's shadow map says it entered the body to this point; what is left
// of each colour after so far is the profile's transmittance, Σ wᵢ e^(−d²/vᵢ) (d in millimetres over
// `:scatter` and the region's thickness), and it falls on the skin's back as much as the skin faces
// away from the light. An ear's rim or a nostril's wing, two or three millimetres through, glows red
// against a light behind it; a hand or a body in the way is centimetres through and passes nothing.
// The entry is the mean of the four nearest map texels that lie before the point (a texel past it,
// off a silhouette's edge, is no entry; none: nothing comes through). Lights with a shadow map only.
// A texel counts only while the point lies within the first layer the light met there (ADR-915):
// not past where the light left it (the exit map) by more than the depth the surface's slope
// spans over a texel and a half, and a millimetre: a cheek in the shadow of a nose is beyond the
// nose's far side, in its cast shadow, and the air between was counted as tissue
fn skin_through(light: Light, world: vec3<f32>, surface_normal: vec3<f32>, to_light: vec3<f32>, hair_before: f32) -> vec3<f32> {
    let behind = -dot(surface_normal, to_light);
    if (behind <= 0.0 || draw.skin.x <= 0.0 || light.shadow.z == 0u) {
        return vec3<f32>(0.0);
    }
    let view_index = light_view(light, world);
    var hair_through = hair_before;
    if (hair_through < 0.0) {
        hair_through = hair_transmittance(light, view_index, world);
    }
    let view = scene.shadows[view_index];
    let perspective = view.map.w > 0.5;
    let projected = project_into(view, world);
    if (!projected.inside) {
        return vec3<f32>(0.0);
    }
    let here = view_distance(view, perspective, projected.depth);
    let corner = floor(projected.at - vec2<f32>(0.5));
    // (a texel's width where the point stands, and the depth the skin's slope to the light spans
    // over a texel and a half of it, its tangent held to 4: grazing, the exit's texels lie deeper)
    let texel = view.info.x * select(1.0, here, perspective);
    let slope = min(sqrt(max(1.0 - behind * behind, 0.0)) / behind, 4.0);
    let allowance = 0.001 + 1.5 * texel * slope;
    var entered = 0.0;
    var entries = 0.0;
    for (var tap = 0u; tap < 4u; tap = tap + 1u) {
        let at = corner + vec2<f32>(f32(tap & 1u), f32(tap >> 1u));
        let entry = view_distance(view, perspective, stored_depth(view_index, at));
        let exit = view_distance(view, perspective, stored_exit(view_index, at));
        if (entry < here && here <= exit + allowance) {
            entered = entered + entry;
            entries = entries + 1.0;
        }
    }
    if (entries == 0.0) {
        return vec3<f32>(0.0);
    }
    let travelled = (here - entered / entries) / (draw.skin.x * region.y);
    var left = vec3<f32>(0.0);
    for (var gaussian = 0u; gaussian < 6u; gaussian = gaussian + 1u) {
        left = left + SKIN_PROFILE_WEIGHTS[gaussian] * exp(-travelled * travelled / SKIN_PROFILE_VARIANCES[gaussian]);
    }
    // (and what her `:fibres` hair lets through on the light's way in, as every light on skin takes
    // it, ADR-827: the depth maps hold what is opaque only, so an ear under her hair, lit from
    // behind, glowed as though no hair lay over it. `hair_through` is the light loop's own, read
    // once a light for this point, ADR-877)
    return left * behind * hair_through;
}

// a light whose share is at least `CONTACT_SHARE` of the brightest light's there: a dimmer light's
// contact shade changes the pixel by at most that share of it (2 %: within two levels of her skin)
const CONTACT_SHARE: f32 = 0.02;
fn skin_share(light: Light, arrival: Arrival, diffuse_normal: vec3<f32>, curvature: f32) -> f32 {
    let response = light.color.rgb * skin_diffuse(dot(diffuse_normal, arrival.to_light), curvature);
    return arrival.amount * dot(response, vec3<f32>(0.2126, 0.7152, 0.0722));
}
// how wide a light is seen from `world`: the tangent of half the angle it spans (ADR-837
// amended): a point light 0 (its contact shadow hard), her 1.3 m key two metres off about 0.33
fn light_spread(light: Light, world: vec3<f32>) -> f32 {
    let size = light.direction.w;
    if (size <= 0.0) {
        return 0.0;
    }
    if (light.shadow.x == 0u) {
        return tan(min(size * 0.5, 1.5));
    }
    return size * 0.5 / max(length(light.position.xyz - world), 0.05);
}

// how open the way from `world` along `direction` is, over `reach` metres, as the camera's depth
// view holds what lies there (ADR-818): 1 open, toward 0 where something within a few centimetres
// stands in the way (the contact shadow toward a light; toward the reflected direction, the
// room's reflection hidden by her own cheeks and lips in her mouth)
fn screen_blocked(world: vec3<f32>, to_light: vec3<f32>, reach: f32, surface_normal: vec3<f32>, to_eye: vec3<f32>) -> f32 {
    return screen_blocked_in(u32(scene.occlusion.z), world, to_light, reach, surface_normal, to_eye, 0.0, CONTACT_THICKNESS, 0.0);
}
// (through the view one before `at`: the camera's depth, or its casters' alone, ADR-837)
// `spread`: the light's width seen from `world` (`light_spread`); 0 marches one hard ray. Wider,
// what stands in the way blocks only part of the light: a blocker `h` metres in front of the ray
// `d` metres along it covers h / (d · spread) of the light's disc (its penumbra), so skin under a
// strap standing off her is shaded only where the strap hides most of her softbox.
// `offset` (0 … 1) moves every step back toward `world` by that share of a step (ADR-885: a
// pixel's noise, on skin whose light the scattering spreads; 0 elsewhere, the steps as before)
fn screen_blocked_in(at: u32, world: vec3<f32>, to_light: vec3<f32>, reach: f32, surface_normal: vec3<f32>, to_eye: vec3<f32>, spread: f32, thickness: f32, offset: f32) -> f32 {
    if (at == 0u) {
        return 1.0;
    }
    let view = scene.shadows[at - 1u];
    let side = u32(view.info.y);
    // (the gap that counts: past what two of the depth view's pixels span in depth across this
    // surface as the camera sees it, so skin seen at a grazing angle never shades itself: a fixed
    // gap streaked her collarbone and shoulder top)
    let own = view.view_proj * vec4<f32>(world, 1.0);
    let row_scale = length(vec3<f32>(view.view_proj[0].x, view.view_proj[1].x, view.view_proj[2].x));
    let pixel_world = 2.0 * max(own.w, 1e-4) / (f32(side) * max(row_scale, 1e-6));
    let facing = clamp(abs(dot(surface_normal, to_eye)), 0.05, 1.0);
    let gap = 0.001 + 2.0 * pixel_world * sqrt(1.0 - facing * facing) / facing;
    var shade = 0.0;
    for (var step = 0u; step < CONTACT_STEPS; step = step + 1u) {
        let share = (f32(step) + 1.0 - offset) / f32(CONTACT_STEPS);
        let point = world + to_light * reach * share;
        let clip = view.view_proj * vec4<f32>(point, 1.0);
        if (clip.w <= 1e-6) {
            continue;
        }
        let across_unit = clip.x / clip.w * 0.5 + 0.5;
        let down_unit = 0.5 - clip.y / clip.w * 0.5;
        if (across_unit < 0.0 || across_unit >= 1.0 || down_unit < 0.0 || down_unit >= 1.0) {
            continue;
        }
        let column = min(u32(across_unit * f32(side)), side - 1u);
        let row = min(u32(down_unit * f32(side)), side - 1u);
        let stored = camera_distance(view.view_proj, map_load(view.map, vec2<i32>(i32(column), i32(row))));
        let reached = camera_distance(view.view_proj, clip.z / clip.w);
        let ahead = reached - stored;
        let past_thickness = 1.0 - smoothstep(0.5 * thickness, thickness, ahead);
        if (spread > 0.0) {
            // a light with a size: the share of its disc the blocker covers, the darkest step
            shade = max(shade, clamp((ahead - gap) / (reach * share * spread), 0.0, 1.0) * past_thickness);
        } else {
            // a point: (the nearest step in shade counts most; the gap in front eased in from 1 to
            // 3 mm and out toward the thickness, so the shadow's edge grades with the depth, not cut
            // at a pixel)
            shade = max(shade, (1.0 - share * share) * smoothstep(gap, gap + 0.002, ahead) * past_thickness);
        }
    }
    return 1.0 - shade;
}

// how wide a light is seen (`light_spread`) from which its contact shadow on an opaque surface is
// marched by rays over its disc (ADR-971), not by one ray to its middle
const WIDE_LIGHT: f32 = 0.1;
// the rays, and the steps of each: `WIDE_LEAST` where the reach crosses few pixels, `WIDE_MOST`
// where it crosses many (ADR-971 amended). Close up, four of each passed blockers by, so a tooth
// behind a lip was lit too much, with a dotted grain; eight everywhere cost a room 7 % of its frame
const WIDE_LEAST: u32 = 4u;
const WIDE_MOST: u32 = 8u;
// the pixels the reach crosses over which the count goes from the least to the most
const WIDE_PIXELS: vec2<f32> = vec2<f32>(32.0, 64.0);
// the share of a wide light that reaches `world` past what stands within `reach` (ADR-971): rays
// to `count` places on its disc, `count` steps each, every ray's steps between the others' (so no
// two at one distance), the disc turned by the pixel's `turn` as the soft shadows' taps are.
// One ray to the light's middle told a blocker's depth past the ray, not how far its edge lies
// across the light: at a silhouette the shade went from none to all in a pixel, and a lip drew a
// hard stepped line on the teeth behind it under a light two metres wide
fn wide_light_open(at: u32, world: vec3<f32>, to_light: vec3<f32>, reach: f32, surface_normal: vec3<f32>, to_eye: vec3<f32>, spread: f32, thickness: f32, turn: f32) -> f32 {
    if (at == 0u) {
        return 1.0;
    }
    let view = scene.shadows[at - 1u];
    let side = f32(view.info.y);
    let own = view.view_proj * vec4<f32>(world, 1.0);
    let row_scale = length(vec3<f32>(view.view_proj[0].x, view.view_proj[1].x, view.view_proj[2].x));
    let pixel_world = 2.0 * max(own.w, 1e-4) / (side * max(row_scale, 1e-6));
    let facing = clamp(abs(dot(surface_normal, to_eye)), 0.05, 1.0);
    let gap = 0.001 + 2.0 * pixel_world * sqrt(1.0 - facing * facing) / facing;
    let aside = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(to_light.x) > 0.7);
    let across = normalize(cross(to_light, aside));
    let along = cross(to_light, across);
    // (a count between two is the one or the other by the pixel's noise: no seam where it changes)
    let wanted = mix(f32(WIDE_LEAST), f32(WIDE_MOST), smoothstep(WIDE_PIXELS.x, WIDE_PIXELS.y, reach / pixel_world));
    let count = min(u32(wanted + fract(turn * 2.618034)), WIDE_MOST);
    var blocked = 0.0;
    var rays = 0.0;
    for (var ray = 0u; ray < WIDE_MOST; ray = ray + 1u) {
        if (ray >= count) {
            break;
        }
        let place = disc_tap_of(ray, count, turn) * spread;
        let toward = normalize(to_light + across * place.x + along * place.y);
        // (the part of the light below the surface's own horizon lights it not at all)
        if (dot(toward, surface_normal) <= 0.0) {
            continue;
        }
        rays = rays + 1.0;
        var shade = 0.0;
        for (var step = 0u; step < WIDE_MOST; step = step + 1u) {
            if (step >= count) {
                break;
            }
            let share = (f32(step) + (f32(ray) + 1.0) / f32(count)) / f32(count);
            let clip = view.view_proj * vec4<f32>(world + toward * reach * share, 1.0);
            if (clip.w <= 1e-6) {
                continue;
            }
            let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
            if (any(unit < vec2<f32>(0.0)) || any(unit >= vec2<f32>(1.0))) {
                continue;
            }
            let stored = camera_distance(view.view_proj, map_load(view.map, vec2<i32>(unit * side)));
            let ahead = camera_distance(view.view_proj, clip.z / clip.w) - stored;
            shade = max(shade, smoothstep(gap, gap + 0.002, ahead) * (1.0 - smoothstep(0.5 * thickness, thickness, ahead)));
        }
        blocked = blocked + shade;
    }
    return 1.0 - blocked / max(rays, 1.0);
}

// ADR-897 (`:ssr`): how deep a surface in the camera's depth view is taken to be behind its front
// when a reflected ray passes it (a forearm, a chair's leg; a ray passing farther behind goes on,
// as it would behind a head), and the halvings that pin a hit between two steps
const SSR_THICKNESS: f32 = 0.1;
const SSR_REFINES: u32 = 6u;
// the share of the picture's side over which a reflection fades out toward its edge
const SSR_EDGE: f32 = 0.06;

// what a reflected ray found in the camera's depth view: where (`place`), how far along it
// (`travelled`, metres), and how sure (`found`: 0 nothing, toward 1 away from the view's edge)
struct ScreenHit {
    place: vec3<f32>,
    travelled: f32,
    found: f32,
};

// 1 well inside the unit square, easing to 0 over `SSR_EDGE` at its edge, 0 outside
fn ssr_edge(unit: vec2<f32>) -> f32 {
    let inside = min(unit, vec2<f32>(1.0) - unit);
    return smoothstep(0.0, SSR_EDGE, min(inside.x, inside.y));
}

// where `point` lies in the view's unit square, and how far ahead of what the view holds there it
// is along the view's axis (metres; negative in front; -1e30 where the view holds nothing, and
// x below zero when it is off the view or behind its eye)
fn ssr_probe(view: ShadowView, point: vec3<f32>) -> vec3<f32> {
    let clip = view.view_proj * vec4<f32>(point, 1.0);
    if (clip.w <= 1e-6) {
        return vec3<f32>(-1.0, 0.0, 0.0);
    }
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    if (any(unit < vec2<f32>(0.0)) || any(unit >= vec2<f32>(1.0))) {
        return vec3<f32>(-1.0, 0.0, 0.0);
    }
    let side = u32(view.info.y);
    let texel = min(vec2<u32>(unit * f32(side)), vec2<u32>(side - 1u));
    let stored_depth = map_load(view.map, vec2<i32>(texel));
    if (stored_depth >= 1.0) {
        return vec3<f32>(unit, -1e30);
    }
    let stored = camera_distance(view.view_proj, stored_depth);
    let reached = camera_distance(view.view_proj, clip.z / clip.w);
    return vec3<f32>(unit, reached - stored);
}

// ADR-897: the reflected ray from `world` along the unit `direction` marched through the camera's
// depth view (`scene.occlusion.z`), `scene.ssr.z` steps out to `scene.ssr.y` metres, closer
// together near the surface (the k-th at (k / n)² of the reach: a foot's reflection on the floor
// it stands on is the finest), each moved back toward the surface by `offset` of a step (0, or
// the pixel's noise under `:temporal`, whose history averages it). The first step that lies
// behind what the view holds, by more than the gap a grazing surface's own texels make (as the
// contact march's) and by less than `SSR_THICKNESS` and its own step's depth, is a hit, pinned
// by halving between it and the step before. A ray that leaves the view, or goes behind the
// camera, has found nothing, and so has one that reaches its end
fn ssr_trace(world: vec3<f32>, direction: vec3<f32>, surface_normal: vec3<f32>, to_eye: vec3<f32>, offset: f32) -> ScreenHit {
    let none = ScreenHit(vec3<f32>(0.0), 0.0, 0.0);
    let at = u32(scene.occlusion.z);
    let reach = scene.ssr.y;
    if (at == 0u || reach <= 0.0) {
        return none;
    }
    let view = scene.shadows[at - 1u];
    let side = f32(view.info.y);
    let own = view.view_proj * vec4<f32>(world, 1.0);
    let row_scale = length(vec3<f32>(view.view_proj[0].x, view.view_proj[1].x, view.view_proj[2].x));
    let pixel_world = 2.0 * max(own.w, 1e-4) / (side * max(row_scale, 1e-6));
    let facing = clamp(abs(dot(surface_normal, to_eye)), 0.05, 1.0);
    let gap = 0.001 + 2.0 * pixel_world * sqrt(1.0 - facing * facing) / facing;
    // (from just off the surface, so its own texels are not what it finds)
    let start = world + surface_normal * gap;
    let steps = max(u32(scene.ssr.z), 1u);
    var before = 0.0;
    var before_ahead = -1e30;
    for (var step = 0u; step < steps; step = step + 1u) {
        let linear = (f32(step) + 1.0 - offset) / f32(steps);
        let share = linear * linear;
        let probed = ssr_probe(view, start + direction * (reach * share));
        if (probed.x < 0.0) {
            return none;
        }
        let ahead = probed.z;
        // (how far the ray moved along the view's axis over this step: a surface it crossed
        // between two steps lies within that of the step's end)
        let moved = select(0.0, abs(ahead - before_ahead), before_ahead > -1e29 && ahead > -1e29);
        if (ahead > gap && ahead < SSR_THICKNESS + moved) {
            var low = before;
            var high = share;
            for (var halving = 0u; halving < SSR_REFINES; halving = halving + 1u) {
                let middle = 0.5 * (low + high);
                let refined = ssr_probe(view, start + direction * (reach * middle));
                if (refined.x >= 0.0 && refined.z > gap) {
                    high = middle;
                } else {
                    low = middle;
                }
            }
            let place = start + direction * (reach * high);
            let last = ssr_probe(view, place);
            if (last.x < 0.0) {
                return none;
            }
            return ScreenHit(place, reach * high, ssr_edge(last.xy));
        }
        before = share;
        before_ahead = ahead;
    }
    return none;
}

// the last frame's light (`ssr_light`) at texel `texel` of level `level` whose width and height
// are `size`, from the level's first texel `level_start`: premultiplied rgba, over the exposure it was drawn at
fn ssr_texel(level_start: u32, size: vec2<u32>, texel: vec2<i32>) -> vec4<f32> {
    let clamped = vec2<u32>(clamp(texel, vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1)));
    let packed = ssr_light[level_start + clamped.y * size.x + clamped.x];
    return vec4<f32>(
        ssr_half(packed.x & 65535u), ssr_half(packed.x >> 16u),
        ssr_half(packed.y & 65535u), ssr_half(packed.y >> 16u)
    );
}
// a non-negative half float's bits as the float (`ssr.rs` packs them by hand: the halves'
// built-ins want a capability not every device grants)
fn ssr_half(bits: u32) -> f32 {
    let exponent = (bits >> 10u) & 31u;
    let mantissa = bits & 1023u;
    if (exponent == 0u) {
        return f32(mantissa) * 5.9604645e-8;
    }
    return bitcast<f32>(((exponent + 112u) << 23u) | (mantissa << 13u));
}

// … read at `unit` (the picture's unit square) between its four nearest texels
fn ssr_level(level: u32, unit: vec2<f32>) -> vec4<f32> {
    var level_start = 0u;
    var size = scene.ssr_size.xy;
    for (var lower = 0u; lower < level; lower = lower + 1u) {
        level_start = level_start + size.x * size.y;
        size = max(size / 2u, vec2<u32>(1u));
    }
    let place = unit * vec2<f32>(size) - vec2<f32>(0.5);
    let corner = vec2<i32>(floor(place));
    let blend = place - floor(place);
    let top = mix(ssr_texel(level_start, size, corner), ssr_texel(level_start, size, corner + vec2<i32>(1, 0)), blend.x);
    let bottom = mix(ssr_texel(level_start, size, corner + vec2<i32>(0, 1)), ssr_texel(level_start, size, corner + vec2<i32>(1, 1)), blend.x);
    return mix(top, bottom, blend.y);
}

// … at the continuous level `level`, between the two levels round it
fn ssr_light_at(unit: vec2<f32>, level: f32) -> vec4<f32> {
    let last = f32(max(scene.ssr_size.z, 1u) - 1u);
    let clamped = clamp(level, 0.0, last);
    let lower = u32(floor(clamped));
    let share = clamped - floor(clamped);
    let below = ssr_level(lower, unit);
    if (share <= 0.0) {
        return below;
    }
    return mix(below, ssr_level(min(lower + 1u, u32(last)), unit), share);
}

// a `:hair` highlight (`shade`): across the strand shifted along the normal, sharpened
fn hair_highlight(strand: vec3<f32>, normal: vec3<f32>, half_vector: vec3<f32>, shift: f32, sharpness: f32) -> f32 {
    let along = dot(safe_normalize(strand + normal * shift), half_vector);
    return pow(sqrt(max(1.0 - along * along, 0.0)), sharpness);
}

// `skin_diffuse`: the skin table read between its four nearest texels, 65 columns for
// the cosine to the light (−1 … 1), 32 rows by the square root of the curvature per millimetre
const SKIN_TABLE_LAST = vec2<f32>(64.0, 31.0);

fn skin_diffuse(facing: f32, curvature: f32) -> vec3<f32> {
    let across = clamp(facing * 0.5 + 0.5, 0.0, 1.0) * SKIN_TABLE_LAST.x;
    let down = sqrt(clamp(curvature, 0.0, 1.0)) * SKIN_TABLE_LAST.y;
    let column = min(floor(across), SKIN_TABLE_LAST.x - 1.0);
    let row = min(floor(down), SKIN_TABLE_LAST.y - 1.0);
    let across_share = across - column;
    let down_share = down - row;
    let corner = vec2<i32>(i32(column), i32(row));
    let upper_left = textureLoad(skin_table, corner, 0).rgb;
    let upper_right = textureLoad(skin_table, corner + vec2<i32>(1, 0), 0).rgb;
    let lower_left = textureLoad(skin_table, corner + vec2<i32>(0, 1), 0).rgb;
    let lower_right = textureLoad(skin_table, corner + vec2<i32>(1, 1), 0).rgb;
    let upper = upper_left + (upper_right - upper_left) * across_share;
    let lower = lower_left + (lower_right - lower_left) * across_share;
    return upper + (lower - upper) * down_share;
}

// how far each colour's diffuse normal faces `toward` (ADR-863): its own where a skin's diffuse is
// split by colour, else `single`'s for all three
fn channel_facings(single: vec3<f32>, toward: vec3<f32>) -> vec3<f32> {
    if (split_diffuse) {
        return vec3<f32>(dot(diffuse_channels[0], toward), dot(diffuse_channels[1], toward), dot(diffuse_channels[2], toward));
    }
    return vec3<f32>(dot(single, toward));
}

// `skin_diffuse` for each colour at its own facing (ADR-863): red read at red's, and so on
fn skin_diffuse_by_channel(facings: vec3<f32>, curvature: f32) -> vec3<f32> {
    if (facings.x == facings.y && facings.y == facings.z) {
        return skin_diffuse(facings.x, curvature);
    }
    return vec3<f32>(skin_diffuse(facings.x, curvature).r, skin_diffuse(facings.y, curvature).g, skin_diffuse(facings.z, curvature).b);
}

// the ambient a diffuse surface takes (ADR-863): each colour by its own normal where a skin's
// diffuse is split by colour
// ADR-958: the share of the sky the hair lets through to a surface at `world` facing `normal`,
// per channel: each of the box's HAIR_SKY_DIRECTIONS ways' light let through (`hair_sky.rs`)
// weighted by the sky's irradiance about that way (`here`) and by its cosine to the normal, over
// the same weights with no hair. Outside the box, or with no hair: all of it
fn hair_sky_through(here: AmbientLight, world: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let found = hair_sky_place(world);
    if (found.box < 0) {
        return vec3<f32>(1.0);
    }
    let room = f32(HAIR_SKY_SIDE);
    let width = room * f32(HAIR_SKY_BOXES);
    // (the texture's own depth, not its ways' and header's slices counted here: what else the
    // box comes to hold after them must not move where each way is read)
    let depth = f32(textureDimensions(hair_sky).z);
    let inside = clamp(found.place, vec3<f32>(0.5), vec3<f32>(found.side - 0.5));
    var through = vec3<f32>(0.0);
    var open = vec3<f32>(0.0);
    for (var way = 0u; way < HAIR_SKY_DIRECTIONS; way = way + 1u) {
        let direction = hair_sky_direction(way);
        let facing = dot(direction, normal);
        if (facing <= 0.0) {
            continue;
        }
        let weight = facing * max(diffuse_ambient(here, direction), vec3<f32>(1e-4));
        let at = vec3<f32>(
            (f32(found.box) * room + inside.x) / width,
            inside.y / room,
            (inside.z + f32(way) * room) / depth);
        through = through + weight * textureSampleLevel(hair_sky, texture_sampler, at, 0.0).rgb;
        open = open + weight;
    }
    let kept = pow(clamp(through / max(open, vec3<f32>(1e-6)), vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(SKIN_HAIR_SKY));
    // (fading to all of it at the box's walls, as it is beyond them: cut there, her arm hanging out
    // of the box under her hair had a straight line across it)
    let shaded = mix(vec3<f32>(1.0), kept, box_within(found, HAIR_SKY_FADE));
    return select(vec3<f32>(1.0), shaded, open > vec3<f32>(0.0));
}

// ADR-958: the sky's box's HAIR_SKY_DIRECTIONS ways (`hair_sky::DIRECTIONS`): the six along its
// axes, then the eight toward its corners
fn hair_sky_direction(way: u32) -> vec3<f32> {
    if (way < 6u) {
        let axis = way / 2u;
        let sign = select(1.0, -1.0, (way & 1u) != 0u);
        return vec3<f32>(select(0.0, sign, axis == 0u), select(0.0, sign, axis == 1u), select(0.0, sign, axis == 2u));
    }
    let corner = way - 6u;
    return normalize(vec3<f32>(
        select(1.0, -1.0, (corner & 1u) != 0u),
        select(1.0, -1.0, (corner & 2u) != 0u),
        select(1.0, -1.0, (corner & 4u) != 0u)));
}

fn diffuse_ambient(here: AmbientLight, single: vec3<f32>) -> vec3<f32> {
    if (split_diffuse) {
        return vec3<f32>(ambient(here, diffuse_channels[0]).r, ambient(here, diffuse_channels[1]).g, ambient(here, diffuse_channels[2]).b);
    }
    return ambient(here, single);
}

// `mesh::DETAIL_FLAT`: the byte 128, a detail texel that does not tilt
const DETAIL_FLAT = 128.0 / 255.0;

// `detail_tilt`
fn detail_tilt(texel: vec4<f32>) -> vec2<f32> {
    return (texel.rg - vec2<f32>(DETAIL_FLAT)) * 2.0;
}

// `detail_normal`: the partial-derivative blend, both z's multiplied through; not unit
// length
fn detail_normal(surface: vec3<f32>, tilt: vec2<f32>, strength: f32) -> vec3<f32> {
    let upright = sqrt(max(1.0 - tilt.x * tilt.x - tilt.y * tilt.y, 0.0));
    return vec3<f32>(surface.xy * upright + tilt * strength * surface.z, surface.z * upright);
}

// `detail_specular`: how much of the specular and the rim a cavity leaves
fn detail_specular(cavity: f32, amount: f32) -> f32 {
    return clamp(1.0 - amount * (1.0 - cavity), 0.0, 1.0);
}

// `mesh::EyeSeen`: what a sight line meets in an eye
struct EyeSeen {
    through: bool,
    uv: vec2<f32>,
    pupil: f32,
    normal: vec3<f32>,
    cornea: f32,
    curvature: f32,
    iris_normal: vec3<f32>,
    axis: vec3<f32>,
    // what its colour is multiplied by for the limbal ring (`mesh::limbus_shade`): 1 away from it
    limbus: f32,
    // how much of the pupillary ruff covers it (ADR-835): 0 away from the pupil's edge
    ruff: f32,
};

// `mesh::limbus_shade`: the limbal ring's shade at `rim` iris radii from the axis (ADR-796); its
// strength and width ride in `eye_iris.w` and `eye_axes[1].w`
fn limbus_shade(rim: f32) -> f32 {
    let width = max(draw.eye_axes[1].w, 1e-3);
    let off = (rim - 1.0) / width;
    return 1.0 - draw.eye_iris.w * exp(-off * off);
}

// `mesh::eye_seen` (ADR-796): the line through the fragment met with the cornea's sphere on the
// viewer's side, bent there (Snell), followed to the iris's plane; the texture read at that
// point's place on the iris's disc. A line that misses the cornea's cap (the white) reflects
// about the eyeball's own normal, the rest as the mesh has it (ADR-804).
fn eye_seen(centre: vec4<f32>, frame_axis: vec3<f32>, frame_up: vec3<f32>, world: vec3<f32>, view: vec3<f32>, uv: vec2<f32>, normal: vec3<f32>, curvature: f32, pixel: f32) -> EyeSeen {
    var seen: EyeSeen;
    seen.through = false;
    seen.ruff = 0.0;
    seen.uv = uv;
    seen.pupil = 0.0;
    seen.normal = normal;
    seen.cornea = 0.0;
    seen.iris_normal = normal;
    seen.axis = vec3<f32>(0.0);
    seen.curvature = curvature;
    seen.limbus = 1.0;
    let scale = sqrt(dot(frame_axis, frame_axis));
    if (scale <= 1e-12) {
        return seen;
    }
    // the white reflects as the ball it is (ADR-804): its own normal, not the mesh's
    let ball = safe_normalize(world - centre.xyz);
    seen.normal = ball;
    let axis = frame_axis / scale;
    let iris_radius = draw.eye_shape.y * scale;
    let cornea_radius = draw.eye_shape.z * scale;
    let ball_radius = draw.eye_shape.x * scale;
    // the white's share of the limbal ring: by its distance from the axis, on the eye's front
    let from_centre = world - centre.xyz;
    let height = dot(from_centre, axis);
    if (height > 0.0) {
        let off_axis = from_centre - axis * height;
        seen.limbus = limbus_shade(sqrt(dot(off_axis, off_axis)) / max(iris_radius, 1e-9));
    }
    let limbus_height = sqrt(max(ball_radius * ball_radius - iris_radius * iris_radius, 0.0));
    let cornea_height = limbus_height - sqrt(max(cornea_radius * cornea_radius - iris_radius * iris_radius, 0.0));
    let iris_height = cornea_height + cornea_radius - draw.eye_shape.w * scale;
    let from_cornea = world - centre.xyz - axis * cornea_height;
    let along = dot(from_cornea, view);
    let discriminant = along * along - (dot(from_cornea, from_cornea) - cornea_radius * cornea_radius);
    if (discriminant < 0.0) {
        return seen;
    }
    let travel = sqrt(discriminant) - along;
    if (travel < 0.0) {
        return seen;
    }
    let entry = from_cornea + view * travel;
    let entry_along = dot(entry, axis);
    if (entry_along + cornea_height < limbus_height) {
        return seen;
    }
    let cornea_normal = entry / cornea_radius;
    let cosine = dot(cornea_normal, view);
    let ratio = 1.0 / max(draw.eye_up.w, 1.0);
    let inside = max(1.0 - ratio * ratio * (1.0 - cosine * cosine), 0.0);
    let bend = ratio * cosine - sqrt(inside);
    let bent = bend * cornea_normal - ratio * view;
    let sinking = dot(bent, axis);
    if (sinking > -1e-6) {
        return seen;
    }
    let reach = (iris_height - entry_along - cornea_height) / sinking;
    let hit = entry + axis * cornea_height + bent * reach;
    let up = safe_normalize(frame_up - axis * dot(frame_up, axis));
    let right = cross(up, axis);
    let across = dot(hit, right) / iris_radius;
    let above = dot(hit, up) / iris_radius;
    let rim = sqrt(across * across + above * above);
    // each eye's own pupil (ADR-835): its size, its middle off the iris's, its outline out of
    // round by its waves; its edge as sharp as a pixel allows, a dark scalloped ruff round it
    let which = select(0u, 1u, centre.w >= 0.5);
    let own = draw.clamps[which];
    let pupil_share = draw.eye_iris.y * own.x;
    if (pupil_share > 0.0) {
        let from_pupil = vec2<f32>(across - own.y, above - own.z);
        let reach = length(from_pupil);
        let angle = atan2(from_pupil.y, from_pupil.x);
        let waves = draw.clamps[2u + which];
        let outline = 1.0
            + waves.y * cos(floor(waves.x) * angle + fract(waves.x) * 6.2831853)
            + waves.w * cos(floor(waves.z) * angle + fract(waves.z) * 6.2831853);
        let edge = pupil_share * outline;
        // half a pixel, in iris radii, never under a hundredth of the pupil's radius
        let soft = max(0.5 * pixel / iris_radius, 0.01 * pupil_share);
        seen.pupil = 1.0 - smoothstep(edge - soft, edge + soft, reach);
        // the ruff: its crenellations a few dozen round, their phase the eye's own
        let crenels = 0.75 + 0.25 * cos(36.0 * angle + 2.4 * f32(which));
        let ruff_out = edge + own.w * crenels;
        seen.ruff = (1.0 - smoothstep(ruff_out - soft, ruff_out + soft, reach)) * (1.0 - seen.pupil) * select(0.0, 1.0, own.w > 0.0);
    }
    let entry_out = entry - axis * entry_along;
    let entry_rim = sqrt(dot(entry_out, entry_out)) / iris_radius;
    // (`mesh::CORNEA_EDGE`)
    let cornea = 1.0 - smoothstep(0.85, 1.0, entry_rim);
    var iris_uv = draw.eye_uv.xy;
    if (centre.w >= 0.5) {
        iris_uv = draw.eye_uv.zw;
    }
    seen.through = true;
    seen.uv = iris_uv + vec2<f32>(across, -above) * draw.eye_iris.x;
    seen.limbus = limbus_shade(rim);
    // the cornea's normal, giving way to the ball's toward the limbus (ADR-804)
    seen.normal = safe_normalize(ball + (cornea_normal - ball) * cornea);
    seen.cornea = cornea;
    seen.curvature = curvature + (1.0 / cornea_radius - curvature) * cornea;
    // the iris as a shallow bowl: its normal leans toward the axis, more the further out
    let slope = draw.eye_iris.z / max(rim, 1.0);
    seen.iris_normal = safe_normalize(axis - slope * (right * across + up * above));
    seen.axis = axis;
    return seen;
}


// ADR-813: hair lit as Karis 2016 does it (UE4's `HairShading`): Marschner's three paths
// made cheap. R, the white shine off the cuticle, shifted toward the root; TT, light through the
// fibre, tinted by its colour (lights her outline from behind); TRT, the second, coloured shine;
// and Karis's stand-in for light scattered through many fibres, a wrapped Lambert about a normal
// facing the viewer, tinted deeper the more it was shadowed. `tangent` the strand's direction,
// `seen` how much of the light its shadow lets through. Brood's lights put no 1/π on diffuse,
// so the whole is π times UE's.
// ADR-952: a hair's colour, what a deep head of it returns of a sky, and its fibres' absorption a
// radius, tied as the path tracer's own fibre measured in a half-space of them ties them
// (`colour_of_absorption` and `absorption_of_colour` in pathtrace/hair.rs, which this must say
// the same as, its tests holding the fit to the fibre): A = 0.0218 + 0.9782 e^−(a√σ + cσ), a and
// c quadratic in the roughness β, 0.0218 the fibres' surface reflection; `fibre_colour` one way,
// `fibre_absorption` the other. Chiang & Bitterli 2016's tie, their fit of their renders, made
// fibres whose head of hair returned up to three times the colour asked: Krotua's dark brown a
// light pink-brown in the path tracer
fn deep_albedo_terms() -> vec2<f32> {
    let b = clamp(draw.material.x, 0.0, 1.0);
    return vec2<f32>(5.2803 - 0.1482 * b - 2.1499 * b * b, -0.4807 + 0.7501 * b + 0.2157 * b * b);
}
fn fibre_absorption(colour: vec3<f32>) -> vec3<f32> {
    let terms = deep_albedo_terms();
    let left = max((clamp(colour, vec3<f32>(0.0), vec3<f32>(1.0)) - vec3<f32>(0.0218)) / 0.9782, vec3<f32>(1e-4));
    let depth = -log(left);
    let root = 2.0 * depth / (terms.x + sqrt(max(terms.x * terms.x + 4.0 * terms.y * depth, vec3<f32>(0.0))));
    return root * root;
}
fn fibre_colour(absorption: vec3<f32>) -> vec3<f32> {
    let terms = deep_albedo_terms();
    let sigma = max(absorption, vec3<f32>(0.0));
    return vec3<f32>(0.0218) + 0.9782 * exp(-max(sqrt(sigma) * terms.x + sigma * terms.y, vec3<f32>(0.0)));
}

// ADR-914: of the light a fibre of `absorption` (a radius, its melanins') is struck by, the share
// it scatters on forward (`a_f`, into the half of the sphere ahead of it) and back (`a_b`): pbrt's
// fibre (the path tracer's, ADR-886) integrated over the sphere at β 0.4, averaged over where it
// is struck and the angle it is seen at, and fitted against its straight transmittance T: a_f ≈
// 0.04 + 0.75 T, a_b ≈ 0.06 + 0.15 T² (within 0.03 from no absorption to a dark hair's). With no
// absorption the two sum to one
fn fibre_forward(absorption: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.04) + 0.75 * exp(-2.0 * absorption);
}
fn fibre_backward(absorption: vec3<f32>) -> vec3<f32> {
    let straight = exp(-2.0 * absorption);
    return vec3<f32>(0.06) + 0.15 * straight * straight;
}

// what one hair crossed passes on of the light toward where it was going (ADR-881, ADR-914): the
// share it scatters forward (`fibre_forward`, dual scattering's a_f: its own straight
// transmittance, R's and TRT's grazing share and TT's spread ahead), and of the rest, the share
// `:scatter-through` (`fibre_cut.w`, 0 by default) times its albedo. Its straight transmittance
// alone dimmed fair hair crossed a few times as fast as dark, where most of that light is scattered
// on, not taken
fn fibre_passed(absorption: vec3<f32>) -> vec3<f32> {
    let forward = fibre_forward(absorption);
    return forward + (vec3<f32>(1.0) - forward) * fibre_colour(absorption) * draw.fibre_cut.w;
}

// ADR-914: dual scattering's local backscatter (Zinke et al. 2008), A_b = a_b a_f² / (1 − a_f²) +
// a_b³ a_f² / (1 − a_f²)³: of the light reaching a strand deep in hair, what the fibres behind it
// send back, its melanins' a_f and a_b (`fibre_forward`, `fibre_backward`)
fn fibre_back_sum(absorption: vec3<f32>) -> vec3<f32> {
    let passed = fibre_forward(absorption);
    let backward = fibre_backward(absorption);
    let squared = passed * passed;
    let open = vec3<f32>(1.0) - squared;
    return backward * squared / open + backward * backward * backward * squared / (open * open * open);
}

// ADR-952: what one hair of this draw takes of the light crossing it, per channel: all but its
// forward share (ADR-914's a_f, `fibre_passed`), and the 0.03 scattered out of the way; its
// absorption made as `shade` makes it (its melanins' fit unless dyed or mapped, ADR-918, ADR-920),
// from the draw's colour
fn fibre_loss() -> vec3<f32> {
    var absorption = fibre_absorption(draw.color.rgb);
    if (draw.fibre_dye.w < 0.5 && (draw.flags.y & 2048u) == 0u) {
        absorption = melanin_fit(absorption);
    }
    return max(vec3<f32>(1.03) - fibre_passed(absorption), vec3<f32>(1e-4));
}
// ADR-952: what one hair of this draw ABSORBS of the light crossing it, per channel: all but its
// forward and backward shares (`fibre_forward`, `fibre_backward`, which sum to one with no
// absorption). The light a lock scatters aside or back is not lost: it diffuses on down to a strand
// deep in the hair, as the path tracer's does
fn fibre_absorbed_share() -> vec3<f32> {
    var absorption = fibre_absorption(draw.color.rgb);
    if (draw.fibre_dye.w < 0.5 && (draw.flags.y & 2048u) == 0u) {
        absorption = melanin_fit(absorption);
    }
    return max(vec3<f32>(1.0) - fibre_forward(absorption) - fibre_backward(absorption), vec3<f32>(1e-4));
}
fn loss_grey(loss: vec3<f32>) -> f32 {
    return max(dot(loss, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-4);
}

// ADR-952: what a strand sees of the sky through the hair and her head, by its bake `[T̄(1) T̄(¼)
// _ _]` (the mean over the bake's rays of the light passed at a loss of 1 and of ¼ a hair), at its
// own loss a hair per channel, `1.03 − fibre_passed` (ADR-914's forward share and the 0.03
// scattered away): between the two by log k, past ¼ toward T̄(0) = 1
fn fibre_sky_through(visibility: vec4<f32>, absorption: vec3<f32>) -> vec3<f32> {
    let one = clamp(visibility.x, 1e-6, 1.0);
    let quarter = clamp(visibility.y, one, 1.0);
    let loss = max(vec3<f32>(1.03) - fibre_passed(absorption), vec3<f32>(1e-4));
    let above = exp(log(one) + (log(quarter) - log(one)) * log(loss) / log(0.25));
    let below = pow(vec3<f32>(quarter), loss * 4.0);
    return select(above, below, loss < vec3<f32>(0.25));
}

// eumelanin's and pheomelanin's absorption a unit of each (d'Eon et al. 2011, as pbrt holds them)
const EUMELANIN: vec3<f32> = vec3<f32>(0.419, 0.697, 1.37);
const PHEOMELANIN: vec3<f32> = vec3<f32>(0.187, 0.4, 1.05);

// the absorption `wanted`, channel by channel, as the nearest sum of eumelanin's and pheomelanin's
// (amounts never below none): the amounts, eumelanin's then pheomelanin's
fn melanin_amounts(wanted: vec3<f32>) -> vec2<f32> {
    let eu_eu = dot(EUMELANIN, EUMELANIN);
    let pheo_pheo = dot(PHEOMELANIN, PHEOMELANIN);
    let eu_pheo = dot(EUMELANIN, PHEOMELANIN);
    let eu_wanted = dot(EUMELANIN, wanted);
    let pheo_wanted = dot(PHEOMELANIN, wanted);
    let determinant = eu_eu * pheo_pheo - eu_pheo * eu_pheo;
    var eu_amount = (eu_wanted * pheo_pheo - pheo_wanted * eu_pheo) / determinant;
    var pheo_amount = (pheo_wanted * eu_eu - eu_wanted * eu_pheo) / determinant;
    // (one below none: the best of the other alone)
    if (eu_amount < 0.0) {
        eu_amount = 0.0;
        pheo_amount = max(pheo_wanted / pheo_pheo, 0.0);
    } else if (pheo_amount < 0.0) {
        pheo_amount = 0.0;
        eu_amount = max(eu_wanted / eu_eu, 0.0);
    }
    return vec2<f32>(eu_amount, pheo_amount);
}
fn melanin_fit(wanted: vec3<f32>) -> vec3<f32> {
    let amounts = melanin_amounts(wanted);
    return amounts.x * EUMELANIN + amounts.y * PHEOMELANIN;
}

// ADR-880: a `:fibres` strand's melanin map (bound in the regions map's place) at its own value
// across (`_STRAND`, the column nearest) and `from_root` (0 at the root … 1 at the tip) down, row
// 0 the root, rows blended: `[melanin redness dye roughness]`, straight
fn melanin_texel(strand: f32, from_root: f32) -> vec4<f32> {
    let size = textureDimensions(regions_texture);
    let column = min(u32(fract(strand) * f32(size.x)), size.x - 1u);
    let place = clamp(from_root * f32(size.y) - 0.5, 0.0, f32(size.y) - 1.0);
    let low = min(u32(floor(place)), size.y - 1u);
    let high = min(low + 1u, size.y - 1u);
    let premultiplied = (draw.flags.y & 4096u) != 0u;
    let first = straight(textureLoad(regions_texture, vec2<u32>(column, low), 0), premultiplied);
    let second = straight(textureLoad(regions_texture, vec2<u32>(column, high), 0), premultiplied);
    return mix(first, second, place - f32(low));
}

// ADR-880: the albedo of a hair of colour `base` whose pigment a melanin map's texel changes, as
// pbrt, Cycles' Principled Hair and RenderMan's PxrHairColor make hair: its absorption fitted to
// its two melanins, their total scaled by 4·(r·255/256)² (128: ×1, 0: none, a white hair), the
// share of it pheomelanin moved by (g·255 − 128) / 127.5 (128: kept), the dye's absorption
// (`:dye-color` by the same inversion) added b of; what the melanins could not make kept as it
// was where the melanin is not reduced, so a neutral texel gives `base` back
fn fibre_pigmented(base: vec3<f32>, texel: vec4<f32>) -> vec3<f32> {
    let absorption = fibre_absorption(base);
    let amounts = melanin_amounts(absorption);
    let kept = absorption - (amounts.x * EUMELANIN + amounts.y * PHEOMELANIN);
    let total = amounts.x + amounts.y;
    let scale = texel.x * 255.0 / 256.0;
    let factor = 4.0 * scale * scale;
    let melanin = total * factor;
    let share = select(0.0, amounts.y / max(total, 1e-6), total > 1e-6);
    let redness = clamp(share + (texel.y * 255.0 - 128.0) / 127.5, 0.0, 1.0);
    // (the residual fades with less melanin, never grows with more: on dark hair it is mostly the
    // colour's clamp, and kept whole it tinted a white hair pink)
    var changed = kept * min(factor, 1.0) + melanin * (1.0 - redness) * EUMELANIN + melanin * redness * PHEOMELANIN;
    if (draw.fibre_dye.w > 0.5) {
        changed = changed + texel.z * fibre_absorption(draw.fibre_dye.rgb);
    }
    return fibre_colour(changed);
}

// ADR-914: d'Eon et al. 2011's longitudinal lobe, the path tracer's (`pathtrace/hair.rs`): of light
// arriving at `sin_in` (along the strand) the share a path of `variance` scatters to `sin_out`, per
// unit of sin θi; its peak where sin θi = −sin θo. Narrow, it is Karis's Gaussian in
// sin θi + sin θo; where the light and the eye both run nearly along the strand (cos θ small) it
// is a Gaussian in the angles, far narrower in their sines: Karis's put a hair lit from behind
// along its crest at three times the path tracer's light, two bands of glow too far down it
fn hair_longitudinal(cos_in: f32, cos_out: f32, sin_in: f32, sin_out: f32, variance: f32) -> f32 {
    let first = cos_in * cos_out / variance;
    let second = sin_in * sin_out / variance;
    if (variance <= 0.1) {
        return exp(hair_log_i0(first) - second - 1.0 / variance + 0.6931472 + log(0.5 / variance));
    }
    return exp(-second) * hair_i0(first) / (sinh(1.0 / variance) * 2.0 * variance);
}
// the modified Bessel function of the first kind, order 0, by its series (ten terms), and its log
// (past 12 by its asymptote)
fn hair_i0(value: f32) -> f32 {
    var sum = 0.0;
    var power = 1.0;
    var divisor = 1.0;
    let squared = value * value;
    for (var index = 0; index < 10; index = index + 1) {
        if (index > 0) {
            divisor = divisor * 4.0 * f32(index * index);
        }
        sum = sum + power / divisor;
        power = power * squared;
    }
    return sum;
}
fn hair_log_i0(value: f32) -> f32 {
    if (value > 12.0) {
        return value + 0.5 * (-1.837877 - log(value) + 1.0 / (8.0 * value));
    }
    return log(hair_i0(value));
}
// a lobe of `width` (√variance) along the strand toward `sin_in`, the eye's direction turned by
// `shift` (a cuticle's tilt, toward the tip when positive)
fn hair_lobe(width: f32, sin_in: f32, cos_in: f32, sin_out: f32, cos_out: f32, shift: f32) -> f32 {
    let sin_turned = sin_out * cos(shift) + cos_out * sin(shift);
    let cos_turned = abs(cos_out * cos(shift) - sin_out * sin(shift));
    return hair_longitudinal(cos_in, cos_turned, sin_in, sin_turned, width * width);
}

// Schlick at hair's index, 1.55
fn hair_fresnel(cosine: f32) -> f32 {
    return 0.0465 + 0.9535 * pow(1.0 - clamp(cosine, 0.0, 1.0), 5.0);
}

// what a hair's surface reflects, exactly (index 1.55, as `pathtrace/hair.rs`'s
// `fresnel_dielectric`): Schlick's is a fifth short at the middle angles, where dark hair lit from
// past its side shows little else
fn hair_dielectric(cosine: f32) -> f32 {
    let outside = clamp(cosine, 0.0, 1.0);
    let inside = sqrt(1.0 - (1.0 - outside * outside) / (1.55 * 1.55));
    let parallel = (1.55 * outside - inside) / (1.55 * outside + inside);
    let crossed = (outside - 1.55 * inside) / (outside + 1.55 * inside);
    return 0.5 * (parallel * parallel + crossed * crossed);
}

// `known`: 1 when the light has a shadow map (what lies between it and the strand is known), 0
// when not: then it lights the strand only by what faces it (R, TRT, the scatter toward the
// viewer), never THROUGH it, since nothing says her head is not in the way (39, 2026-11-26: a
// shadowless fill behind her head lit the back of her hair near white through it)
fn karis_hair(base: vec3<f32>, absorption: vec3<f32>, tangent: vec3<f32>, view: vec3<f32>, to_light: vec3<f32>, arrived: vec3<f32>, straight: f32, known: f32) -> vec3<f32> {
    // each strand a little rougher or smoother than the next (`_STRAND`, ADR-813; `:roughness-spread`),
    // as the path tracer varies its β (ADR-913): β times its melanin map's scale and the square root
    // of its spread, so the lobes' widths vary by the spread as before
    let spread = draw.fibre_cut.y;
    let beta = clamp(draw.material.x * fibre_roughness_scale
        * sqrt(max(1.0 - 0.5 * spread + spread * fract(fibre_strand * 7.13), 0.0)), 0.01, 1.0);
    // (ADR-913) R's longitudinal width at β as d'Eon's and the path tracer's: √v, v = (0.726β +
    // 0.812β² + 3.7β²⁰)²; TT's half of it and TRT's twice. Karis's roughness² made every lobe
    // two to three times narrower than the path tracer's at the same `:roughness`: TT from a
    // light behind her, 24° off her strands, was 5 widths away and gave nothing
    let own_width = 0.726 * beta + 0.812 * beta * beta + 3.7 * pow(beta, 20.0);
    // (widened by the tangents the pixel spans, ADR-882: the lobe a pixel of strands shows, as
    // Frostbite and UE filter a hair's specular; a single shade a fragment otherwise caught a
    // narrow R peak on one strand and missed it on the next, a crown of sparkles)
    let width = sqrt(own_width * own_width + 0.25 * fibre_turn * fibre_turn);
    let sin_light = clamp(dot(tangent, to_light), -1.0, 1.0);
    let sin_view = clamp(dot(tangent, view), -1.0, 1.0);
    let cos_view = sqrt(max(1.0 - sin_view * sin_view, 0.0));
    let cos_difference = cos(0.5 * abs(asin(sin_view) - asin(sin_light)));
    let light_across = to_light - sin_light * tangent;
    let view_across = view - sin_view * tangent;
    let cos_phi = dot(light_across, view_across)
        * inverseSqrt(dot(light_across, light_across) * dot(view_across, view_across) + 1e-4);
    let phi = acos(clamp(cos_phi, -1.0, 1.0));
    let cos_half_phi = sqrt(clamp(0.5 + 0.5 * cos_phi, 0.0, 1.0));
    // the cuticle's tilt (2°), each strand's own ± a fifth (`_STRAND`; `:cuticle-tilt`; ± a half
    // moved neighbouring strands' highlights apart, sparkling, ADR-882). The scales lie toward the
    // tip, so R leans toward the root by 2α and TT and TRT toward the tip by α and 4α (Marschner;
    // `tangent` runs root to tip): each path's lobe about the eye's direction turned by its tilt
    let tilt = draw.fibre_cut.x * (1.0 + 0.4 * (fract(fibre_strand) - 0.5));
    let index = 1.19 / cos_difference + 0.36 * cos_difference;
    // `absorption`: the fibre's a radius, its two melanins' (ADR-827's fit); and the
    // refracted ray's slant through it: what TT and TRT lose crossing it (ADR-913). Karis's
    // colour to a power took the hair's albedo for a fibre's transmittance; a fibre passes far
    // more than the albedo of a head of it (Chiang's albedo is what many scatterings leave),
    // ginger's blue 0.5 through the middle where the power gave 0.19
    let sin_inside = sin_view / 1.55;
    let slant = 1.0 / sqrt(max(1.0 - sin_inside * sin_inside, 0.05));
    // About the strand each path is the path tracer's averaged over the fibre's width (Chiang's
    // logistic lobes), fitted from β 0.12 to 0.65, over absorptions and slants (ADR-981), within
    // 4 % of its light at the 0.2 to 0.3 of real hair. `bend`: how far a slanted fibre's index is
    // past a square one's: it turns light further, so its lobes are wider (held to the slants fitted)
    let fitted = clamp(beta, 0.12, 0.65);
    let bend = clamp(index - 1.55, 0.0, 0.5);
    // R: along the strand d'Eon's lobe (`hair_lobe`, ADR-914), as are TT's and TRT's; about it
    // Marschner's smooth cylinder, ¼ cos ½φ of Fresnel at the half angle, blurred by β: from
    // straight behind a smooth one sends nothing, and dark hair's rim was black in blue
    let cos_light = sqrt(max(1.0 - sin_light * sin_light, 0.0));
    let blurred = pow(0.394 * fitted - 0.064, 2.0);
    let reflected = hair_lobe(width, sin_light, cos_light, sin_view, cos_view, 2.0 * tilt)
        * 0.25 * sqrt(cos_half_phi * cos_half_phi + blurred)
        * hair_dielectric(sqrt(clamp(0.5 + 0.5 * dot(view, to_light), 0.0, 1.0) + blurred));
    // TT: about straight on (φ = π), through the fibre at the place Karis's fit says it entered. A
    // smooth fibre turns light at most some 100°, so its lobe is fuller than a Gaussian and then
    // ends: a fourth power beside the square. (A Gaussian of 0.36 + 0.7β gave light from past her
    // side 0.6 of the path tracer's at β 0.2)
    let inverse = 1.0 / index;
    let entry = cos_half_phi * (1.0 + inverse * (0.6 - 0.8 * cos_phi));
    let through = exp(-absorption * (2.0 * sqrt(clamp(1.0 - entry * entry * inverse * inverse, 0.0, 1.0)) * slant));
    let forward = 3.14159265 - phi;
    let turned = forward * forward / ((1.0 + 0.56 * bend) * (1.0 + 0.56 * bend));
    let passing = (0.679 - 0.401 * fitted) * (1.0 - 0.597 * bend)
        * exp(-turned * (1.56 - 0.79 * fitted - 0.779 * fitted * fitted
            + turned * max(0.0808 + 0.469 * fitted - 1.4 * fitted * fitted, 0.0)));
    let transmitted = hair_lobe(width * 0.5, sin_light, cos_light, sin_view, cos_view, -tilt)
        * passing * through * known;
    // TRT: about straight back (φ = 0), through the fibre twice where it enters at √3/2 of its radius
    let inside_cosine = sqrt(max(1.0 - 0.75 * inverse * inverse, 0.0));
    let twice = exp(-absorption * (4.0 * inside_cosine * slant));
    let returned = phi * phi / ((1.0 - 0.499 * bend) * (1.0 - 0.499 * bend));
    let returning = (0.103 - 0.118 * fitted) * (1.0 + 1.52 * bend)
        * exp(-returned * (14.7 - 39.8 * fitted + 27.7 * fitted * fitted));
    let second = hair_lobe(width * 2.0, sin_light, cos_light, sin_view, cos_view, -4.0 * tilt)
        * returning * twice;
    let facing = safe_normalize(view - tangent * sin_view);
    let shine = vec3<f32>(reflected * draw.material.y * 2.0) + transmitted + second;
    // ADR-952: dual scattering's global part (Zinke et al. 2008). Of the light that reached the
    // strand through the hair in its way, `arrived` (T_f: each hair crossed passing on its forward
    // share a_f), only `straight` (T_s: crossed no hair at all) still comes from the light's
    // direction and lights the lobes above. The rest, T_f − T_s, was scattered on by the hairs it
    // crossed, its direction spread past any lobe's width: d_f 0.7 of it lights the strand from the
    // half of the turn about the light's own way, so what the strand passes on (a_f) goes forward
    // and what it sends back (a_b) goes back, the step between as soft as TT's lobe; along the
    // strand it is spread by TT's width a hair crossed (Zinke et al. 2008, ADR-982: spread evenly
    // over the sphere, a thin lock's light from past its side was two thirds of the traced). Hair
    // in shade is lit by it: Karis's `:scatter-strength` term stood in for it, and with the
    // backscatter below counted fair hair's light twice
    let crossed = clamp(-log(max(straight, 1e-6)), 1.0, 12.0);
    let spread_width = min(sqrt(width * width * (1.0 + 0.25 * crossed)), 1.2);
    let ahead = smoothstep(-0.9, 0.9, -cos_phi);
    let scattered = max(arrived - vec3<f32>(straight), vec3<f32>(0.0)) * 0.7
        * mix(fibre_backward(absorption), fibre_forward(absorption), ahead)
        * hair_lobe(spread_width, sin_light, cos_light, sin_view, cos_view, 0.0);
    // ADR-882, ADR-914: dual scattering's local backscatter (Zinke et al. 2008): of the light
    // reaching the strand, what the fibres behind it send back, A_b = a_b a_f² / (1 − a_f²) +
    // a_b³ a_f² / (1 − a_f²)³, with a_f and a_b a fibre's forward and backward shares of its
    // melanins (`fibre_forward`, `fibre_backward`: the path tracer's fibre integrated), toward the
    // light's side, d_b 0.7, times `:back-scatter` (1 by default: as much as the fibres send).
    // The body colour of fair hair under its light: ginger's 0.19, 0.09, 0.02 of it where its
    // two melanins pass most and send most back; dark hair's a twentieth. (ADR-882's a_f, the
    // straight pass held to 0.9, and a_b of its colour sent fair hair white at full strength)
    var back = vec3<f32>(0.0);
    if (draw.fibre_scatter.x > 0.0) {
        let summed = fibre_back_sum(absorption);
        let toward_light = clamp(dot(facing, to_light) * 0.5 + 0.5, 0.0, 1.0);
        // (only as far as there are fibres behind it to send it: the bake's hairs crossed away
        // from the light, 1 − e⁻ⁿ of it. The sum is a deep head's; a strand alone over skin, at
        // her hairline, has none behind it and glowed paler than the skin beside it)
        var behind = 1.0;
        if (dot(fibre_visibility, fibre_visibility) > 0.0) {
            behind = 1.0 - clamp(fibre_visibility.x, 0.0, 1.0);
        }
        back = draw.fibre_scatter.x * 0.7 * summed * toward_light * behind;
    }
    return 3.14159265 * shine * straight + scattered + arrived * back;
}
// ADR-831: an ambient `visibility` (its occlusion) with the light bounced back off surroundings
// of `albedo`, per channel: GTAO's multi-bounce fit to path-traced references (Jimenez, Wu,
// Pesce, Jarabo, "Practical Real-Time Strategies for Accurate Indirect Occlusion", SIGGRAPH
// 2016): never darker than the occlusion alone, a red surround giving back mostly red
fn bounced_occlusion(visibility: f32, albedo: vec3<f32>) -> vec3<f32> {
    let a = 2.0404 * albedo - vec3<f32>(0.3324);
    let b = -4.7951 * albedo + vec3<f32>(0.6417);
    let c = 2.7552 * albedo + vec3<f32>(0.6903);
    let v = vec3<f32>(visibility);
    return max(v, ((a * v + b) * v + c) * v);
}
// ADR-836: a cloth's sheen, the soft light a knit's fibres throw back at grazing angles: Charlie's
// distribution (Estevez & Kulla, "Production Friendly Microfacet Sheen BRDF", 2017) over the
// sheen roughness `r` (alpha r * r, as glTF's KHR_materials_sheen) …
fn sheen_distribution(r: f32, normal_dot_half: f32) -> f32 {
    let alpha = max(r * r, 0.0049);
    let sine_squared = max(1.0 - normal_dot_half * normal_dot_half, 0.0);
    return (2.0 + 1.0 / alpha) * pow(sine_squared, 0.5 / alpha) / (2.0 * 3.14159265);
}
// … with Neubelt & Pettineo's visibility ("Crafting a Next-Gen Material Pipeline for The Order:
// 1886", 2013) …
fn sheen_visibility(normal_dot_light: f32, normal_dot_view: f32) -> f32 {
    return 1.0 / max(4.0 * (normal_dot_light + normal_dot_view - normal_dot_light * normal_dot_view), 1e-4);
}
// … and how much of the light that sheen takes over the hemisphere, its directional albedo:
// integrated numerically over r 0.3–1 and n·v 0.05–1 and fitted (womanblend-f9's
// tools/sheen-albedo-fit.py there, the fit within 0.05 of the integral); what the base layer is
// scaled down by, so cloth with sheen is never lit brighter than the light
fn sheen_albedo(r: f32, normal_dot_view: f32) -> f32 {
    let rough = clamp(r, 0.3, 1.0);
    let cosine = clamp(normal_dot_view, 0.05, 1.0);
    let inverse = 1.0 / (cosine + 0.15);
    return clamp(-0.30065 + 1.4614 * rough - 0.60645 * rough * rough - 0.44483 * cosine
        - 0.19257 * rough * cosine + (0.34488 - 0.61552 * rough + 0.27141 * rough * rough) * inverse
        + 0.21332 * cosine * cosine, 0.0, 1.0);
}
// (a surface has a sheen when it is a standard, cutout or blended one with `:sheen-cloth`, carried in
// `DrawU::strand`, which only hair reads: its colour, then its roughness above 0)
fn has_sheen() -> bool {
    return surface_kind() >= 1u && surface_kind() <= 3u && draw.strand.w > 0.0;
}
// ADR-882: what a `:fibres` strand reflects of the sky. A strand reflects into a cone about its
// own direction (R) and sends back a coloured second highlight (TRT); over every direction the
// ambient comes from, R's share is about its Fresnel (its azimuthal lobe integrates to 1) and
// TRT's 0.76 of `(1 − f)² f` its colour twice (Karis 2016's lobes integrated), each of the sky
// seen along the cone's side toward the eye. Hair had only the lights' highlights: matte,
// plastic waves between narrow sparkles, where every renderer runs its hair BSDF against the
// environment (UE's hair, Frostbite's)
fn fibre_sky(here: AmbientLight, base: vec3<f32>, tangent: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let sin_view = clamp(dot(tangent, view), -1.0, 1.0);
    let cos_view = sqrt(max(1.0 - sin_view * sin_view, 0.0));
    let facing = safe_normalize(view - tangent * sin_view);
    let mirrored = safe_normalize(facing * cos_view - tangent * sin_view);
    return ambient(here, mirrored) * fibre_sky_share(base, tangent, view);
}
// (what of a uniform sky `fibre_sky` sends the eye: its R and TRT at this view)
fn fibre_sky_share(base: vec3<f32>, tangent: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let sin_view = clamp(dot(tangent, view), -1.0, 1.0);
    let cos_view = sqrt(max(1.0 - sin_view * sin_view, 0.0));
    let reflected = hair_fresnel(0.7 * cos_view) * draw.material.y * 2.0;
    return vec3<f32>(reflected) + fibre_sky_second(base, cos_view);
}
// (its TRT alone: the light passed into a fibre, reflected inside it once, and out again)
fn fibre_sky_second(base: vec3<f32>, cos_view: f32) -> vec3<f32> {
    let colour = max(base, vec3<f32>(1e-4));
    let inside = hair_fresnel(0.5 * max(cos_view, 0.05));
    let twice = pow(colour, vec3<f32>(0.8 / max(cos_view, 0.05)));
    return 0.76 * (1.0 - inside) * (1.0 - inside) * inside * twice;
}
// (`diffuse_normal` is what the light falls on and `mirror_surface` the surface a reflection must
// not go under: `normal` and `surface_normal` but for an `:eye` under its cornea, ADR-796)
fn shade(base: vec3<f32>, normal: vec3<f32>, view: vec3<f32>, world: vec3<f32>, surface_normal: vec3<f32>, occlusion: f32, turn: f32, strand: vec3<f32>, curvature: f32, specular_kept: f32, diffuse_normal: vec3<f32>, mirror_surface: vec3<f32>, under_cornea: vec4<f32>, unshadowed: f32) -> vec3<f32> {
    // (a skin's soft shadows take `:skin-shadows`' taps, ADR-930)
    if (draw.skin.x > 0.0) {
        soft_taps = skin_shadow_taps();
    }
    // the ambient light where it stands: the scene's, or its probes' (ADR-861)
    let here = ambient_here(world, surface_normal);
    // a `:fibres` strand's fibres' absorption a radius, their two melanins' (ADR-913), once for
    // every light; and the colour a head of them shows under the sky, the albedo Chiang's
    // inversion gives back from it (ADR-914): what the melanins can make of the colour asked, as
    // the path tracer makes the hair (ADR-886). The colour asked lit the sky's share where no
    // hair of it could be that colour: a pink ginger, a grey dark brown. A dyed fibre
    // (`:dye-color`) keeps its whole absorption, its melanins' and its dye's (`fibre_pigmented`
    // added the dye's to its colour): fitted to the melanins alone, the dye's went, and a dyed
    // ginger drew the brown of the melanin under it (ADR-918). So does a fibre with a melanin map:
    // `fibre_pigmented` made its colour of its melanins already and kept, faded by its melanin,
    // what they cannot make (ADR-880); fitted again, that went, and a ginger asked brighter than
    // the melanins make drew brown (ADR-920)
    var fibre_absorbed = vec3<f32>(0.0);
    var lit_base = base;
    if (fibre_draw()) {
        fibre_absorbed = fibre_absorption(base);
        if (draw.fibre_dye.w < 0.5 && (draw.flags.y & 2048u) == 0u) {
            fibre_absorbed = melanin_fit(fibre_absorbed);
        }
        lit_base = fibre_colour(fibre_absorbed);
    }
    // what of the ambient the occlusion leaves: given back in part by the colour of what surrounds
    // the surface where its material names it (ADR-831: inside her mouth the gums' red, so a
    // shadowed tooth goes dim and warm, not grey), else by its own colour where the scene has the
    // ground-truth occlusion (ADR-885: GTAO's multi-bounce fit, the light its walls throw back,
    // so a fold in pale skin is not grey). Before the skin's scattered light is taken from it
    // (ADR-870): the occlusion takes light where it enters the skin, and the scattering spreads
    // what is left
    var ambient_left = vec3<f32>(occlusion);
    let not_hair = surface_kind() != 4u && surface_kind() != 5u;
    // the light the scene's own surfaces on screen throw here (`:ssgi`, ADR-898): over the share
    // of the sky its gather found covered, the light it found there in the ambient's and probes'
    // place, by the strength. Its occlusion stands in for the screen-space one (`:gtao`'s or the
    // taps', which found the same surfaces) and for GTAO's multi-bounce fit (the bounce it
    // approximates is now the light found); the map's occlusion, given back by the material's
    // `:surroundings` where it names them, still takes from both. Not on hair
    var screen_bounce = vec3<f32>(0.0);
    if (not_hair && scene.ssgi.y > 0.5) {
        let found = ssgi_here(world);
        let open = 1.0 - scene.ssgi.x * (1.0 - found.a);
        var mapped = vec3<f32>(occlusion_of_map);
        if (draw.sheen.w > 0.5) {
            mapped = bounced_occlusion(occlusion_of_map, draw.sheen.rgb);
        }
        ambient_left = mapped * open;
        screen_bounce = found.rgb * (scene.ssgi.x * occlusion_of_map);
    } else if (not_hair && draw.sheen.w > 0.5) {
        ambient_left = bounced_occlusion(occlusion, draw.sheen.rgb);
    } else if (not_hair && scene.screen_shade.x > 0.0) {
        ambient_left = bounced_occlusion(occlusion, base);
    }
    // (the sky the hair lets through, ADR-958: under her hair her neck and jaw took the whole sky,
    // where the path trace has them in the hair's shade)
    if (not_hair) {
        ambient_left = ambient_left * hair_sky_through(here, world, diffuse_normal);
    }
    let ambient_irradiance = diffuse_ambient(here, diffuse_normal) * ambient_left + screen_bounce;
    var out = lit_base * ambient_irradiance;
    let scatters = screen_scattered();
    scattering = vec3<f32>(0.0);
    scattering_albedo = vec3<f32>(0.0);
    scattering_reach = 0.0;
    if (scatters) {
        scattering = ambient_irradiance;
        scattering_albedo = lit_base;
        scattering_reach = draw.skin.x * region.y;
    }
    if (shown >= 5u) {
        // (a specular term alone: no ambient diffuse under it)
        out = vec3<f32>(0.0);
    }
    // a cloth's sheen (ADR-836): the base layer under it scaled down by what the sheen takes, and
    // the ambient's share of the sheen itself
    var sheen_kept = 1.0;
    if (has_sheen()) {
        let looking = clamp(dot(normal, view), 0.0, 1.0);
        let taken = sheen_albedo(draw.strand.w, looking);
        sheen_kept = 1.0 - max(draw.strand.x, max(draw.strand.y, draw.strand.z)) * taken;
        out = out * sheen_kept + draw.strand.rgb * taken * ambient(here, normal) * occlusion;
    }
    // a `:fibres` strand's ambient through the hair round it, as a light's comes (ADR-828): the
    // bake's mean crossings over every direction (its constant term), each fibre passing its own
    // colour's share and scattering a little away. A grey exp(-0.05 crossings) let inner strands
    // keep nearly all of it: the gaps between locks never went dark (her brown hair's shade
    // quartile L* 21 against a photograph's 13, womanblend-39)
    //
    // ADR-952: with the bake, the sky a deep head of hair returns of it (`lit_base`, `fibre_colour`:
    // the path tracer's fibre's, every scattering in the hair counted), of the sky open past what is
    // opaque (`fibre_visibility.z`: her head and body, cosine-weighted about the side most open),
    // as deep as the strand lies in the hair: through the hairs between it and that open side
    // (`fibre_visibility.w`, so many crossed, cosine-weighted the same way; on the hair's surface
    // none), at a hair's own loss each channel, as the path tracer's light is filtered by each
    // hair it crosses down to the strand (a grey loss left her shade's sky too grey; the olive
    // gaps it once cured were Chiang's colour tie's, gone with ADR-952's measured one). Chiang's albedo times what the strand saw open through the hair
    // took the hair's loss twice, the albedo holding it already: her shade's sky a quarter of the
    // path tracer's (75, 2026-12-13). Less the highlights of the sky `fibre_sky` draws below (its
    // R and TRT, which the albedo holds too), which take the same sky
    var ambient_straight = 1.0;
    if (fibre_draw() && dot(fibre_visibility, fibre_visibility) > 0.0) {
        let crossed = max(fibre_visibility.w, 0.0);
        let open = clamp(fibre_visibility.z, 0.0, 1.0);
        let absorbed = fibre_absorbed_share();
        ambient_straight = open * exp(-crossed * loss_grey(absorbed));
        let depth = exp(-crossed * absorbed);
        // (the albedo's own share of the fibres' surface reflection is its floor, 0.0218, the
        // same over every view: R at this view, up to `draw.material.y` × 2 × Fresnel, took away
        // all of a dark brown's red, 0.066, and her shade was the highlights' grey alone)
        let along = clamp(dot(strand, view), -1.0, 1.0);
        let highlights = vec3<f32>(0.0218) + fibre_sky_second(base, sqrt(max(1.0 - along * along, 0.0)));
        out = max(lit_base - highlights, vec3<f32>(0.0)) * ambient_irradiance * open * depth;
        if (shown >= 5u) {
            out = vec3<f32>(0.0);
        }
    }
    let f0 = draw.lobes.w;
    // a `:hair` surface's highlights: as sharp as its roughness asks
    let exponent = shininess(surface_roughness());
    let reflects = surface_kind() != 4u && surface_kind() != 5u;
    // how far the reflection turns across half a pixel: twice the curvature, times the pixel
    var reflection_turn = 0.0;
    if (reflects && curvature > 0.0) {
        reflection_turn = 2.0 * curvature * pixel_span(world, view);
    }
    // the `:coat`: its strength, its roughness
    var coat = vec2<f32>(0.0);
    if (reflects && draw.skin.y > 0.0) {
        coat = vec2<f32>(draw.skin.y * region.w, draw.skin.z);
    }
    // per light: how much of its shape's image is left by its shadow, cone and range window
    var shaping: array<f32, 8>;
    let count = u32(scene.params.y);
    // on skin, the brightest light's unshadowed direct share here (ADR-837): the contact march
    // runs only for a light giving at least `CONTACT_SHARE` of it
    var brightest = 0.0;
    let skin_curvature = curvature * draw.skin.x * region.y;
    if (surface_kind() == 0u) {
        for (var slot = 0u; slot < count; slot = slot + 1u) {
            let light = scene.lights[slot];
            brightest = max(brightest, skin_share(light, light_arrival(light, world), diffuse_normal, skin_curvature));
        }
    }
    // a `:fibres` strand shaded by its baked self-shadow (ADR-813; none on a strand without the
    // bit 524288, ADR-877)
    let fibre_baked = fibre_draw() && dot(fibre_visibility, fibre_visibility) > 0.0;
    // whether it marches through the camera's depth view toward each light and along its
    // reflection (`:contact-shadows`, ADR-878: bit 1048576 says not)
    let marches = (draw.flags.y & 1048576u) == 0u;
    // the soft shadows the mask holds here (ADR-957): for an opaque surface the camera's depth
    // view holds, not hair, fibres or what blends
    var masked = vec4<f32>(-1.0);
    if (surface_kind() != 3u && surface_kind() != 4u && surface_kind() != 5u && !fibre_draw()) {
        masked = shadow_mask_here(world, surface_normal);
    }
    // (ADR-974: where a kept strand stands in her box. Only in the fibres' pipelines: every other
    // surface is told by the mask, `mask_boxed`; a search at each pixel of a backdrop was 9 % of
    // the colour pass)
    var in_her_box: HairSkyPlace;
    if (FIBRE_PASS) {
        in_her_box.box = -1;
        if (fibre_opaque.w > 0.5) {
            in_her_box = hair_sky_place(world);
        }
    }
    // every light's light arriving here, whatever stands in its way (ADR-875)
    var entering = vec3<f32>(0.0);
    // (the shadowed lights met so far: a kept strand carries the first `KEPT_STRAND_LIT`'s opaque
    // shadow, ADR-926)
    var shadowed = 0u;
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        let light = scene.lights[slot];
        let arrival = light_arrival(light, world);
        let arriving = arrival.amount;
        entering = entering + light.color.rgb * arriving;
        var seen = 1.0;
        var contact = 1.0;
        var share = 0.0;
        // (what the `:fibres` hair in the light's way lets through to this point: 1 with none)
        var hair_through = 1.0;
        // (and for what comes through thin skin from behind, `skin_through`: below 0, not yet read)
        var hair_before = 1.0;
        if (surface_kind() == 0u) {
            share = skin_share(light, arrival, diffuse_normal, skin_curvature);
        }
        let marched_on_skin = share > 0.0 && share >= CONTACT_SHARE * brightest;
        // (ADR-928: a light that gives this point nothing is not looked for: every term below is
        // times `arriving`, so none where it does not reach (past its range, outside its cone);
        // and a plain surface turned away from a light without a shape, both its normals behind
        // it, takes neither its diffuse nor its highlight. Its shadow map and its contact march
        // were read for nothing: a sixth of the room's colour pass, over a quarter of the café's)
        let plain = surface_kind() != 0u && surface_kind() != 4u && surface_kind() != 5u && surface_kind() != 6u
            && !fibre_draw() && under_cornea.w == 0.0 && !scatters && !has_sheen();
        let turned_away = light.shadow.w == 0u && plain
            && dot(diffuse_normal, arrival.to_light) <= 0.0 && dot(normal, arrival.to_light) <= 0.0;
        if ((arriving <= 0.0 || turned_away) && shown == 0u) {
            if (light.shadow.z > 0u) {
                shadowed = shadowed + 1u;
            }
            continue;
        }
        // what is opaque in a strand's way (ADR-827): her head shadows her hair
        var opaque = 1.0;
        // (ADR-957: whether this light's shadow, where the mask does not stand for it, is its hard
        // one, `mask_covers`)
        var hard_fallback = false;
        if (light.shadow.z > 0u) {
            // the `:fibres` hair in the way (ADR-827: its opacity maps; none, 1). Not read for a
            // strand shaded by its bake, which takes the bake in the maps' place (ADR-877)
            let view_index = light_view(light, world);
            let shadowed_here = shadowed;
            shadowed = shadowed + 1u;
            hard_fallback = mask_covers && shadowed_here < 4u && light_soft(light);
            // (ADR-974: a kept strand in her box has a large light's whole share at its points,
            // `cs_strand_boxed`, and any other surface there in the mask, the hair before it in both)
            var boxed_strand = false;
            if (FIBRE_PASS) {
                boxed_strand = fibre_opaque.w > 0.5 && shadowed_here < KEPT_STRAND_LIT
                    && boxes_light(light, world, in_her_box);
            }
            let boxed_here = shadowed_here < 4u && ((mask_boxed >> shadowed_here) & 1u) != 0u;
            if (!boxed_strand && !boxed_here) {
                hair_through = hair_transmittance(light, view_index, world);
            }
            hair_before = select(hair_through, -1.0, boxed_here);
            if (boxed_strand) {
                // (as hair's, tinted: `karis_hair` takes `opaque` and `hair_through`)
                hair_through = fibre_opaque[shadowed_here];
                seen = hair_through;
            } else if (surface_kind() == 5u) {
                // a strand: the opaque maps a centimetre toward the light (its own scalp, under
                // it, does not shadow it), and the hair before it; a kept strand's read at its
                // points (ADR-926)
                if (fibre_opaque.w > 0.5 && shadowed_here < KEPT_STRAND_LIT) {
                    opaque = fibre_opaque[shadowed_here];
                } else {
                    opaque = shadow_sample(view_index, world + arrival.to_light * 0.01);
                }
                seen = opaque * hair_through;
            } else if (surface_kind() == 4u) {
                // hair shades hair by how much of it the light crossed, not in or out
                seen = hair_shadow(light, world, turn) * hair_through;
            } else {
                // (and the shadow of what is too near and small for its map, ADR-818)
                // (never on skin: light travels millimetres under it, so its own creases never show
                // shadows this sharp: on her neck and collarbones they drew hard dark lines)
                if (surface_kind() != 0u) {
                    if (marches) {
                        contact = contact_shadow(light, world, arrival.to_light, surface_normal, view, turn);
                    }
                } else if (marched_on_skin) {
                    contact = contact_shadow_on_skin(light, world, arrival.to_light, surface_normal, view, turn / 6.28318531);
                }
                // (ADR-957: from the soft shadows' mask, where it stands for this point; a large
                // light's in her box, ADR-974, under the horizon too, where its near edge reaches)
                var visible = -1.0;
                if (shadowed_here < 4u && light_soft(light)
                    && (boxed_here || dot(surface_normal, arrival.to_light) > SHADOW_MASK_LIGHT_FACING)) {
                    visible = masked[shadowed_here];
                }
                if (visible < 0.0) {
                    if (hard_fallback) {
                        visible = shadow_hard(light, world, surface_normal, arrival.to_light);
                    } else {
                        visible = shadow_visibility(light, world, surface_normal, arrival.to_light, turn);
                    }
                }
                // (`hair_through` 1 where the mask's share has the hair in it)
                seen = visible * contact * hair_through;
            }
        } else if (surface_kind() == 0u) {
            // skin under an unshadowed light: only what the casters' view holds (ADR-837)
            if (marched_on_skin) {
                contact = contact_shadow_on_skin(light, world, arrival.to_light, surface_normal, view, turn / 6.28318531);
            }
            seen = contact;
        } else if (surface_kind() != 4u && surface_kind() != 5u) {
            // a light with no shadow map still stops at what stands a few millimetres in its
            // way (ADR-818, amended 2026-11-27): her fill, unshadowed, lit the side teeth behind
            // her lips and cheeks with a third of all their light, the most of any source
            if (marches) {
                contact = contact_shadow(light, world, arrival.to_light, surface_normal, view, turn);
            }
            seen = contact;
            // … and at what its surface's occlusion map says stands round it, where the
            // material asks (`:occlusion-shadows`, ADR-871; 1 otherwise): a rim from behind and
            // a fill from the side lit her back teeth straight through her head
            seen = seen * unshadowed;
        }
        let to_light = arrival.to_light;
        // a shaped light's inverse square is its shape's own (ADR-795): the centre's distance
        // squared takes it back out of `arriving`
        var spread_out = 1.0;
        if (light.shadow.w != 0u && light.shadow.x != 0u) {
            let toward = light.position.xyz - world;
            spread_out = max(dot(toward, toward), 1e-4);
        }
        // … and its light falls from its whole shape (ADR-896): Lambert's term its polygon's
        // integral clipped to the horizon, and where the diffuse is not Lambert's (skin, an iris
        // under its cornea, a cloth's sheen) the way its light comes from on the whole and how
        // much of it, in the centre's place. Hair and fibres keep their own light (its centre)
        var area = AreaLight(to_light, 1.0, -1.0);
        if (light.shadow.w != 0u && surface_kind() != 4u && surface_kind() != 5u && !fibre_draw()) {
            let needs_way = surface_kind() == 0u || surface_kind() == 6u || has_sheen();
            area = area_light(slot, to_light, world, diffuse_normal, needs_way, spread_out);
        }
        let light_way = area.way;
        // `mesh::light_under_cornea`: under a cornea the light is bent toward the eye's axis on
        // its way in, and only what the eye's front does not reflect gets in
        var falling = light_way;
        var let_in = 1.0;
        if (under_cornea.w > 0.0) {
            let cosine = dot(under_cornea.xyz, light_way);
            if (cosine <= 0.0) {
                let_in = 0.0;
            } else {
                let ratio = under_cornea.w;
                let inside = max(1.0 - ratio * ratio * (1.0 - cosine * cosine), 0.0);
                falling = ratio * light_way + (sqrt(inside) - ratio * cosine) * under_cornea.xyz;
                let head_on = (1.0 - ratio) / (1.0 + ratio);
                let_in = 1.0 - fresnel(head_on * head_on, cosine);
            }
        }
        let facing = dot(diffuse_normal, falling);
        var lambert = max(facing, 0.0) * area.amount;
        // (a skin scattered across the screen takes Lambert's light exactly too, ADR-870: by the
        // way it comes from on the whole, a wide light whose middle stood under the skin's horizon
        // gave it nothing, and the shaded side of her neck and jaw was black under her key)
        if (area.lambert >= 0.0 && under_cornea.w == 0.0 && (surface_kind() != 0u || scatters)) {
            lambert = area.lambert;
        }
        if (under_cornea.w > 0.0) {
            lambert = lambert * let_in;
        }
        let mirror_lambert = max(dot(normal, light_way), 0.0);
        let half_vector = safe_normalize(light_way + view);
        // a `:fibres` strand (ADR-813): Karis's three paths and his scattered light, all of it
        // under the hair's own shadow
        if (fibre_draw()) {
            // its baked self-shadow where it has one (ADR-813): the hairs crossed toward this light, each
            // passing some of it as ITS OWN melanins let it on (`fibre_passed`) and scattering
            // a little away; the opacity maps' estimate otherwise. (A fixed ginger fibre once tinted
            // every hair colour the same orange by the lamp and from behind: 39, 2026-11-26)
            // Either way under what is opaque in its way: the bake counts hair alone, so without
            // it the key in front of her lit the back of her hair through her head, a brighter,
            // purer red the more hair it crossed (ADR-827)
            // (the maps' light came through the hairs at their grey loss: at this strand's own
            // loss per channel, the same hairs pass e^(−n k) of it, ADR-952)
            let own_loss = fibre_loss();
            var through = opaque * pow(vec3<f32>(max(hair_through, 1e-6)), own_loss / loss_grey(own_loss));
            // (a light with no maps: what the strand sees open of the sky, the bake's, ADR-952)
            if (fibre_baked && light.shadow.z == 0u) {
                through = fibre_sky_through(fibre_visibility, fibre_absorbed);
            }
            // (T_s, what crossed no hair: the maps' grey loss a hair undone, e^(−n); for a light with
            // no maps the mean of what a strand sees open, the bake's T̄(1), ADR-952)
            var straight = opaque * pow(max(hair_through, 1e-6), 1.0 / loss_grey(own_loss));
            if (fibre_baked && light.shadow.z == 0u) {
                straight = clamp(fibre_visibility.x, 0.0, 1.0);
            }
            out = out + light.color.rgb * arriving * karis_hair(base, fibre_absorbed, strand, view, to_light, through, straight, select(0.0, 1.0, light.shadow.z > 0u));
            continue;
        }
        if (surface_kind() == 4u || surface_kind() == 5u) {
            // the two highlights' shifts (`:shift`, ADR-799) and the second one's colour
            // (`:sheen`, else the hair's own)
            let primary = hair_highlight(strand, normal, half_vector, draw.strand.z, exponent);
            let secondary = hair_highlight(strand, normal, half_vector, draw.strand.w, exponent * 0.25);
            let sheen = select(base, draw.sheen.rgb, draw.sheen.w > 0.5);
            let lit_side = clamp(facing + 0.25, 0.0, 1.0);
            let hair_diffuse = clamp(0.25 + 0.75 * facing, 0.0, 1.0);
            let shine = draw.material.y * lit_side * (vec3<f32>(primary) + secondary * sheen);
            out = out + light.color.rgb * arriving * hair_light(seen, base) * (base * hair_diffuse + shine);
            continue;
        }
        // a shaped light's highlight is its shape's image, below: its inverse square is the
        // image's size, so only its cone and range window are kept
        var specular = 0.0;
        if (light.shadow.w != 0u) {
            shaping[slot] = seen * arriving * spread_out;
        } else {
            specular = fresnel(f0, dot(view, half_vector)) * specular_lobes(dot(normal, half_vector), reflection_turn) * mirror_lambert * specular_kept;
            if (coat.x > 0.0) {
                specular = specular + coat.x * fresnel(0.02, dot(view, half_vector)) * specular_lobe(coat.y, dot(normal, half_vector), reflection_turn) * mirror_lambert;
            }
        }
        var diffuse = vec3<f32>(lambert * seen);
        // (the part that scatters across the screen, ADR-870: Lambert's, its shadow sharp)
        var scattered_here = vec3<f32>(0.0);
        if (scatters) {
            scattered_here = diffuse;
            diffuse = diffuse + skin_through(light, world, surface_normal, light_way, hair_before) * area.amount;
        } else if (surface_kind() == 0u || (surface_kind() == 6u && under_cornea.w == 0.0)) {
            // the light under the skin in place of Lambert's; toward the terminator
            // what the scattering moved takes the light's shadow where it came in: looked up one
            // red spread (`SKIN_SPREAD_MM`, times `:scatter` and the region's thickness) along the
            // skin toward the light, clear of the body's own grazing shadow at the terminator but
            // not of a hand's or an arm's or a nose's (ADR-815: unshadowed, the red wrap shone in a
            // cast shadow; ADR-916: lifted 8 mm × `:scatter` along the normal, it looked out past
            // a nose's shadow from the eye socket beside it). Each colour at its own normal's
            // facing where a skin's diffuse is split by colour (ADR-863)
            // (a shaped light's from the way it comes from on the whole, as much as it gives, ADR-896)
            let facings = channel_facings(diffuse_normal, falling);
            let lamberts = max(facings, vec3<f32>(0.0)) * area.amount;
            diffuse = lamberts * seen;
            var lifted = seen;
            if (light.shadow.z > 0u && facing < 0.3) {
                let along_skin = safe_normalize(arrival.to_light - surface_normal * dot(surface_normal, arrival.to_light));
                let came_in = world + along_skin * (SKIN_SPREAD_MM.x * draw.skin.x * region.y);
                // (ADR-930: by default the point's own shadow, `:skin-shadows {:lifted true}`)
                if (!skin_shadow_lifted()) {
                    if (hard_fallback) {
                        lifted = contact * shadow_hard(light, came_in, surface_normal, arrival.to_light);
                    } else {
                        lifted = contact * shadow_visibility(light, came_in, surface_normal, arrival.to_light, turn);
                    }
                }
            }
            let scattered_seen = mix(lifted, seen, smoothstep(0.0, 0.3, facing));
            let scattered = skin_diffuse_by_channel(facings, curvature * draw.skin.x * region.y) * area.amount;
            diffuse = diffuse + (scattered - lamberts) * scattered_seen;
            // (and what comes through it from behind, ADR-864: its own shadow is the light's way in)
            if (surface_kind() == 0u) {
                diffuse = diffuse + skin_through(light, world, surface_normal, light_way, hair_before) * area.amount;
            }
        }
        var lit = base * diffuse + vec3<f32>(specular * seen);
        if (slot == 0u) {
            shown_shadow = seen;
        }
        if (shown == 4u) {
            // (the light alone: `base` is white here)
            lit = base * diffuse;
        } else if (shown == 5u) {
            lit = vec3<f32>(specular * seen);
        } else if (shown >= 6u) {
            lit = vec3<f32>(0.0);
        }
        if (has_sheen()) {
            // a cloth's sheen under each light (ADR-836): Charlie's distribution, Neubelt's
            // visibility, under the light's shadow; the base layer kept as above. Times π: this
            // renderer folds the BRDF's 1/π into the light (a matte surface is base · light · cos,
            // `specular_lobe` normalised (n + 8) / 8), so a radiometric BRDF is π times its own
            let looking = clamp(dot(normal, view), 1e-4, 1.0);
            // (a shaped light's from the way it comes from on the whole, as much as it gives: no
            // fit of Charlie's lobe is used, ADR-896)
            let sheen = sheen_distribution(draw.strand.w, dot(normal, half_vector)) * sheen_visibility(mirror_lambert, looking) * mirror_lambert * area.amount;
            lit = lit * sheen_kept + draw.strand.rgb * (3.14159265 * sheen * seen);
        }
        out = out + light.color.rgb * arriving * lit;
        scattering = scattering + light.color.rgb * arriving * scattered_here;
    }
    // a cavity's own light (ADR-875, `:cavity` with `:surroundings`): what the surface's
    // occlusion map took from the lights (`:occlusion-shadows`) comes back in part off the
    // cavity's walls, in their colour: the walls hold `cavity` of the light arriving at the
    // cavity, and the surface sees them over the share of its sky its occlusion closes. Deep
    // in her mouth a tooth is dim and warm, not black
    if (surface_kind() != 4u && surface_kind() != 5u && draw.sheen.w > 1.0 && shown < 5u) {
        out = out + base * draw.sheen.rgb * ((draw.sheen.w - 1.0) * (1.0 - unshadowed)) * entering;
    }
    // a `:fibres` strand's highlights of the sky (ADR-882), through the hair round it as its
    // ambient comes
    if (fibre_draw()) {
        out = out + fibre_sky(here, base, strand, view) * occlusion * ambient_straight;
    }
    if (!reflects) {
        return out;
    }
    // the surroundings, reflected (ADR-795): a layer at a time, each a weight, a roughness and
    // a reflectance at normal incidence — the material's lobes, then its coat (`shade`)
    let facing_view = dot(normal, view);
    let normal_dot_view = clamp(facing_view, 0.0, 1.0);
    let reflected = 2.0 * facing_view * normal - view;
    let kept = horizon(reflected, mirror_surface);
    let weights = vec3<f32>(draw.lobes.z * specular_kept, (1.0 - draw.lobes.z) * specular_kept, coat.x);
    let roughnesses = vec3<f32>(surface_roughness() * draw.lobes.x, surface_roughness() * draw.lobes.y, coat.y);
    let reflectances = vec3<f32>(f0, f0, 0.02);
    let emitter_count = u32(scene.picture.z);
    // (the room's reflection hidden where something of the scene stands within `REFLECTION_REACH`
    // along the reflected direction, as the depth view holds it: deep in her mouth her cheeks and
    // lips hide the room from her side teeth, which shone grey as chrome, ADR-818)
    var reflection_open = 1.0;
    if (surface_kind() != 0u && marches && scene.screen_shade.y > 0.0) {
        reflection_open = screen_blocked(world, reflected, REFLECTION_REACH, surface_normal, view);
    }
    // what the scene itself shows along the reflection (`:ssr`, ADR-897): the ray marched once
    // through the camera's depth, for every layer smooth enough to take it, and where it lands
    // read from the last frame's light seen through the last frame's camera. How sure it is falls
    // off toward the view's edge and the last picture's, toward the reach's end, and as the ray
    // turns back toward the eye (what the camera sees of a surface faces it, and a ray coming back
    // meets the backs of things, which no depth view holds)
    var screen_sure = 0.0;
    var screen_unit = vec2<f32>(0.0);
    var screen_travelled = 0.0;
    var screen_span = 0.0;
    let screen_cutoff = scene.ssr.x;
    if (scene.ssr.w > 0.5 && min(roughnesses.x, min(roughnesses.y, select(9.0, roughnesses.z, coat.x > 0.0))) < screen_cutoff) {
        let noise = select(0.0, turn / 6.28318531, scene.temporal.z > 0.5);
        let hit = ssr_trace(world, reflected, surface_normal, view, noise);
        if (hit.found > 0.0) {
            let previous = scene.ssr_previous * vec4<f32>(hit.place, 1.0);
            if (previous.w > 1e-6) {
                screen_unit = vec2<f32>(previous.x / previous.w * 0.5 + 0.5, 0.5 - previous.y / previous.w * 0.5);
                let toward_eye = 1.0 - smoothstep(0.25, 0.75, dot(reflected, view));
                let within_reach = 1.0 - smoothstep(0.8, 1.0, hit.travelled / max(scene.ssr.y, 1e-6));
                screen_sure = hit.found * ssr_edge(screen_unit) * toward_eye * within_reach;
                screen_travelled = hit.travelled;
                screen_span = pixel_span(hit.place, safe_normalize(scene.eye.xyz - hit.place));
            }
        }
    }
    for (var layer = 0u; layer < 3u; layer = layer + 1u) {
        let weight = weights[layer];
        if (weight <= 0.0) {
            continue;
        }
        if (shown == 4u || (shown >= 6u && shown <= 8u && shown != 6u + layer) || (shown >= 11u && layer != 0u)) {
            // (the light alone has no reflections; one layer's alone, only its own)
            continue;
        }
        let roughness = roughnesses[layer];
        let reflectance = reflectances[layer];
        // (ADR-979: a surface that reflects nothing, `:specular 0`: every term below is times
        // `reflectance` or `min(50 · reflectance, 1)`, and was worked out to be thrown away)
        if (reflectance <= 0.0 && shown < 11u) {
            continue;
        }
        let lobe = lobe_exponent(roughness);
        let lobe_open = weight * kept * specular_occlusion(normal_dot_view, occlusion, roughness);
        let open = lobe_open * reflection_open;
        let fit = environment_brdf(roughness, normal_dot_view);
        var reflected_light = ambient_radiance(here, reflected, lobe, roughness, reflection_turn) * reflection_open;
        // (the scene's own light where the ray found it, ADR-897, in the environment's place by how
        // sure it is and how far under the cutoff this layer's roughness lies; read as wide as the
        // lobe's cone is where it lands, from the level whose texel spans it. The same Fresnel, fit
        // and occlusion as the environment's, so nothing is reflected twice)
        if (screen_sure > 0.0) {
            let smooth_enough = 1.0 - smoothstep(0.5 * screen_cutoff, screen_cutoff, roughness);
            if (smooth_enough > 0.0) {
                let cone = screen_travelled * lobe_spread(lobe, 0.0);
                let level = log2(max(2.0 * cone / max(screen_span, 1e-6), 1.0));
                let seen_there = ssr_light_at(screen_unit, level);
                let covered = clamp(seen_there.a, 0.0, 1.0);
                let colour = seen_there.rgb / max(seen_there.a, 1e-4);
                reflected_light = mix(reflected_light, colour, screen_sure * smooth_enough * covered);
            }
        }
        let surrounding = lobe_open * (reflectance * fit.x + min(50.0 * reflectance, 1.0) * fit.y);
        out = out + reflected_light * surrounding;
        // the shaped lights and emitters (ADR-896): the GGX lobe of this layer's roughness, widened
        // by the pixel's footprint as the environment's reflection is (ADR-894), integrated over
        // each one's polygon by the fit, clipped to the horizon; its magnitude and Fresnel share
        // the fit's second table's, Schlick's F90 the lights' own `min(50 F0, 1)`
        // (read only where there is a shape to reflect: the fit's eight reads a layer are not free)
        if (emitter_count == 0u) {
            continue;
        }
        let fitted = footprint_roughness(max(roughness, 0.04), reflection_turn);
        let inverse = ltc_entry(0u, fitted, normal_dot_view);
        let amounts = ltc_entry(1u, fitted, normal_dot_view);
        let mirrored = open * (reflectance * amounts.x + (min(50.0 * reflectance, 1.0) - reflectance) * amounts.y);
        let across = ltc_across(normal, view);
        let beside = cross(normal, across);
        for (var index = 0u; index < emitter_count; index = index + 1u) {
            let emitter = scene.emitters[index];
            if (shown >= 11u && index == 0u) {
                // (the first emitter in the first lobe, as numbers: `mesh_lit` draws `shown_shadow`;
                // the share of the lobe on it, the lobe's spread and its reach as ADR-795's box)
                let spread = lobe_spread(lobe, reflection_turn);
                let toward_it = max(-dot(reflected, emitter.facing.xyz), 1e-4);
                let height_over = dot(world - emitter.centre.xyz, emitter.facing.xyz);
                shown_shadow = ltc_integral(emitter_polygon(emitter, world), world, across, beside, normal, inverse);
                if (shown == 12u) {
                    shown_shadow = spread;
                } else if (shown == 13u) {
                    shown_shadow = height_over / toward_it * spread / sqrt(toward_it);
                }
            }
            var left = 1.0;
            let owner = u32(emitter.facing.w);
            if (owner > 0u) {
                left = shaping[owner - 1u];
            }
            if (shown == 14u) {
                // (the first lobe's reflections with the lights' shaping left out)
                left = 1.0;
            }
            if (left <= 0.0) {
                continue;
            }
            var covered = ltc_integral(emitter_polygon(emitter, world), world, across, beside, normal, inverse);
            if (shown == 15u) {
                // (… and with every emitter filling the lobe: its coverage left out)
                covered = 1.0;
            }
            out = out + emitter.radiance.rgb * (mirrored * left * covered);
        }
    }
    return out;
}

const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

// light at the scene's exposure: what the colour pass writes, pre-exposed, for the finish pass to
// move by the light round it and tone (ADR-859, ADR-860)
fn exposed(color: vec3<f32>) -> vec3<f32> {
    return max(color * scene.params.x, vec3<f32>(0.0));
}

// ADR-870: whether this fragment's diffuse light scatters across the screen (the scene's
// `:subsurface`, a `:skin` surface with `:scatter`): its scattering is then the screen's, and the
// table by curvature (ADR-794) and the diffuse normals by colour (ADR-863) are left out, so it is
// spread once
fn screen_scattered() -> bool {
    return scene.still.z == 1u && surface_kind() == 0u && draw.skin.x > 0.0;
}

// ADR-859: the light the finish pass's curve shows as `displayed` (linear display light, each
// channel 0 … 1): what a colour given as displayed (a `:show` picture, the hair trial's flat
// colour) is drawn into the light as. By the scene's own curve (`:tone`, ADR-917,
// `scene.still.w`; `tone.wgsl`'s `untone_by`, `finish::untone` the same)
fn untone(displayed: vec3<f32>) -> vec3<f32> {
    return untone_by(displayed, scene.still.w);
}

// the samples a `:hair` or `:strands` fragment covers (each a step of
// `HAIR_COVERAGE_STEPS`: `hair_step`), from its texel's alpha: what `fs_mesh` writes
// as its sample mask and the hair's depth pass writes to depth (ADR-802)
fn hair_mask(texel: vec4<f32>, fragment: VertexOut) -> u32 {
    var coverage = clamp((texel.a * draw.color.a - 0.5 * draw.material.w) / max(draw.material.w, 1e-6), 0.0, 1.0);
    var mask = 0u;
    for (var sample = 0u; sample < SAMPLES; sample = sample + 1u) {
        if (coverage > hair_step(sample)) {
            mask = mask | (1u << sample);
        }
    }
    // a strand thinner than a pixel covers only its share of one, at samples its own
    // position picks, so overlapping strands add up (`strand_sample_step`)
    // (a strand as wide as a pixel, a wisp, keeps the fixed steps above: `STRAND_WHOLE`)
    if (surface_kind() == 5u && fragment.tangent.w < 0.999) {
        coverage = coverage * fragment.tangent.w;
        mask = 0u;
        for (var sample = 0u; sample < SAMPLES; sample = sample + 1u) {
            if (coverage > strand_sample_step(fragment.world, sample)) {
                mask = mask | (1u << sample);
            }
        }
    }
    return mask;
}

"#,
    fog_wgsl!(),
    r#"
// ADR-900 (`fog.rs`): the light pass's settings, last frame's scattered light (its history) and
// this frame's, which the integration (`FOG_SRC`) reads. Only `cs_fog_light` reads them; the
// colour pass reads the integrated grid (`fog_volume`)
@group(1) @binding(1) var<uniform> fog: FogU;
@group(1) @binding(2) var<storage, read> fog_history: array<vec4<f32>>;
@group(1) @binding(3) var<storage, read_write> fog_scattering: array<vec4<f32>>;

// Henyey and Greenstein's phase: the share of a light's scattered light a steradian sends off at
// `cosine` to the way it travelled, for anisotropy `anisotropy` (0 even, toward 1 forward)
fn fog_phase(cosine: f32, anisotropy: f32) -> f32 {
    let squared = anisotropy * anisotropy;
    let denominator = max(1.0 + squared - 2.0 * anisotropy * cosine, 1e-4);
    return (1.0 - squared) / (4.0 * 3.14159265 * denominator * sqrt(denominator));
}

// a froxel of last frame's scattered light, clamped into the grid
fn fog_history_texel(at: vec3<i32>) -> vec4<f32> {
    let size = vec3<i32>(fog.grid.xyz);
    let clamped = clamp(at, vec3<i32>(0), size - vec3<i32>(1));
    return fog_history[u32((clamped.z * size.y + clamped.y) * size.x + clamped.x)];
}

// last frame's scattered light at `world`, trilinear between its froxels' middles, through last
// frame's grid; w below 0 where that grid did not hold the point
fn fog_history_at(world: vec3<f32>) -> vec4<f32> {
    let clip = fog.previous_view_proj * vec4<f32>(world, 1.0);
    if (!(clip.w > 1e-6)) {
        return vec4<f32>(-1.0);
    }
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    let slices = f32(fog.grid.z);
    let slice = fog_place_of(dot(fog.previous_forward.xyz, world) + fog.previous_forward.w, fog.previous_depths, slices);
    if (any(unit < vec2<f32>(0.0)) || any(unit > vec2<f32>(1.0)) || slice > slices) {
        return vec4<f32>(-1.0);
    }
    let place = vec3<f32>(unit * vec2<f32>(fog.grid.xy), slice) - vec3<f32>(0.5);
    let corner = floor(place);
    let blend = place - corner;
    let base = vec3<i32>(corner);
    var result = vec4<f32>(0.0);
    for (var corner_index = 0u; corner_index < 8u; corner_index = corner_index + 1u) {
        let offset = vec3<u32>(corner_index & 1u, (corner_index >> 1u) & 1u, (corner_index >> 2u) & 1u);
        let shares = select(vec3<f32>(1.0) - blend, blend, offset == vec3<u32>(1u));
        result = result + fog_history_texel(base + vec3<i32>(offset)) * (shares.x * shares.y * shares.z);
    }
    return result;
}

// ADR-957 (`shadow_mask.rs`): the pass's own uniform, the inverse of the camera's matrix, and the
// grid it writes (`shadow_mask` in the colour pass)
struct ShadowMaskU {
    unproject: mat4x4<f32>,
};
@group(1) @binding(23) var<uniform> shadow_mask_pass: ShadowMaskU;
@group(1) @binding(24) var<storage, read_write> shadow_mask_out: array<vec4<u32>>;

// the point the camera's depth view (`view`) holds at its texel `texel`, through the pass's
// inverse
fn shadow_mask_point(view: ShadowView, texel: vec2<i32>) -> vec4<f32> {
    let side = i32(view.info.y);
    let clamped = clamp(texel, vec2<i32>(0), vec2<i32>(side - 1));
    let depth = map_load(view.map, clamped);
    let unit = (vec2<f32>(clamped) + vec2<f32>(0.5)) / view.info.y;
    let ndc = vec4<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0, depth, 1.0);
    let point = shadow_mask_pass.unproject * ndc;
    return vec4<f32>(point.xyz / point.w, depth);
}

// ADR-957: a texel of the soft shadows' mask. The point the camera's depth view holds at its
// centre, the normal its neighbours give (each way the nearer one's, so no silhouette bends it),
// toward the eye; then each of the first four shadowed lights' soft shadows there, by the same
// `shadow_visibility` a fragment runs, its taps turned by the texel's own noise. A light that
// does not reach it, or whose shadow is hard, is left lit (a fragment does not read it)
@compute @workgroup_size(8, 8)
fn cs_shadow_mask(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = shadow_mask_grid();
    if (any(id.xy >= grid)) {
        return;
    }
    let mask_index = id.y * grid.x + id.x;
    let at = u32(scene.occlusion.z);
    if (at == 0u) {
        shadow_mask_out[mask_index] = vec4<u32>(0u, 0xffffffffu, 0xffffffffu, 0xffffffffu);
        return;
    }
    let view = scene.shadows[at - 1u];
    let unit = (vec2<f32>(id.xy) + vec2<f32>(0.5)) / vec2<f32>(grid);
    let texel = vec2<i32>(unit * view.info.y);
    let middle = shadow_mask_point(view, texel);
    if (middle.w >= 1.0) {
        shadow_mask_out[mask_index] = vec4<u32>(0u, 0xffffffffu, 0xffffffffu, 0xffffffffu);
        return;
    }
    let world = middle.xyz;
    let right = shadow_mask_point(view, texel + vec2<i32>(1, 0)).xyz;
    let left = shadow_mask_point(view, texel - vec2<i32>(1, 0)).xyz;
    let below = shadow_mask_point(view, texel + vec2<i32>(0, 1)).xyz;
    let above = shadow_mask_point(view, texel - vec2<i32>(0, 1)).xyz;
    let across = select(world - left, right - world, distance(right, world) < distance(left, world));
    let down = select(world - above, below - world, distance(below, world) < distance(above, world));
    var normal = safe_normalize(cross(across, down));
    if (dot(normal, scene.eye.xyz - world) < 0.0) {
        normal = -normal;
    }
    let turn = 6.28318531 * pixel_noise(vec2<f32>(id.xy) + bitcast<f32>(scene.still.y));
    // a grid texel's width in metres where the point stands: two of the picture's pixels (the
    // camera's x row's length is its projection's scale)
    let clip_w = (scene.view_proj * vec4<f32>(world, 1.0)).w;
    let across_scale = length(vec3<f32>(scene.view_proj[0].x, scene.view_proj[1].x, scene.view_proj[2].x));
    // … and on the surface itself, which a texel crosses at a slant: one turned from the eye
    // takes 1/facing of that (the floor's far band, the walls at a grazing angle), and a penumbra
    // narrow there for the grid is found narrow, and run by the fragment, as it is face on
    let facing_eye = max(dot(normal, safe_normalize(scene.eye.xyz - world)), 1e-3);
    let grid_span = 4.0 * clip_w / max(across_scale * scene.picture.x * facing_eye, 1e-6);
    var seen = array<f32, 4>(SHADOW_MASK_HIGHEST, SHADOW_MASK_HIGHEST, SHADOW_MASK_HIGHEST, SHADOW_MASK_HIGHEST);
    let in_her_box = hair_sky_place(world);
    var boxed_lights = 0u;
    var shadowed = 0u;
    let count = u32(scene.params.y);
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        let light = scene.lights[slot];
        if (light.shadow.z == 0u) {
            continue;
        }
        let channel = shadowed;
        shadowed = shadowed + 1u;
        if (channel >= 4u) {
            break;
        }
        if (!light_soft(light)) {
            continue;
        }
        let arrival = light_arrival(light, world);
        if (arrival.amount <= 0.0) {
            continue;
        }
        // (ADR-974: in her box, a large light's share her own body and hair leave, the hair's maps
        // in it; a smooth one, never marked as too sharp for the grid)
        let boxed_here = boxed_share(light, world, in_her_box);
        if (boxed_here > 0.0) {
            let view_index = light_view(light, world);
            var whole = 0.0;
            if (boxed_here < 1.0) {
                whole = shadow_visibility(light, world, normal, arrival.to_light, turn) * hair_transmittance(light, view_index, world);
            }
            let boxed = boxed_shadow(light, slot, view_index, world, in_her_box, normal, arrival.to_light, turn);
            seen[channel] = min(mix(whole, boxed, boxed_here), SHADOW_MASK_HIGHEST);
            boxed_lights = boxed_lights | (1u << channel);
            continue;
        }
        soft_shadow_width = 1e30;
        // (the top step a channel holds is kept for "an edge sharper than the grid here": a
        // fragment runs that light's shadow itself)
        seen[channel] = min(shadow_visibility(light, world, normal, arrival.to_light, turn), SHADOW_MASK_HIGHEST);
        if (soft_shadow_width < SHADOW_MASK_NARROWEST * grid_span) {
            seen[channel] = 1.0;
        }
    }
    shadow_mask_out[mask_index] = vec4<u32>(
        // (ADR-974: in the two lowest bits of each half, which lights' shares are her box's)
        (pack2x16unorm(octahedral_square(normal)) & 0xfffcfffcu) | (boxed_lights & 3u) | ((boxed_lights & 12u) << 14u),
        bitcast<u32>(dot(normal, world)),
        pack2x16unorm(vec2<f32>(seen[0], seen[1])),
        pack2x16unorm(vec2<f32>(seen[2], seen[3])),
    );
}

// ADR-900: the fog's light pass, before the colour pass: each froxel's light scattered toward the
// eye a metre, from every scene light by the phase through its shadow maps (a cascade, a cube's
// face or a spot's map, 3 × 3 filtered, as a surface reads them: what draws the shafts), and from
// the ambient light where it stands (its mean radiance, the phase taken as even for light from
// everywhere), times the density's scattering share, plus the medium's glow; and its density,
// the extinction. With a history (`:temporal`), each lit at a point moved through its froxel
// frame by frame, blended into last frame's at the same place in the world
@compute @workgroup_size(4, 4, 4)
fn cs_fog_light(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = fog.grid.xyz;
    if (any(id >= size)) {
        return;
    }
    let unit = (vec2<f32>(id.xy) + fog.jitter.xy) / vec2<f32>(size.xy);
    let world = fog_world(unit, fog_depth_of(f32(id.z) + fog.jitter.z));
    let density = fog_density(world);
    // (from the eye toward the point)
    let way = safe_normalize(fog_ray(unit).way);
    var arriving = vec3<f32>(0.0);
    let count = u32(scene.params.y);
    for (var slot = 0u; slot < count; slot = slot + 1u) {
        let light = scene.lights[slot];
        let arrival = light_arrival(light, world);
        if (arrival.amount <= 0.0) {
            continue;
        }
        var visibility = 1.0;
        if (light.shadow.z > 0u) {
            visibility = shadow_sample(light_view(light, world), world);
        }
        // (the light travels along −to_light and leaves toward the eye along −way)
        arriving = arriving + light.color.rgb * (arrival.amount * visibility * fog_phase(dot(arrival.to_light, way), fog.medium.y));
    }
    // the ambient light's mean radiance: its SH's first coefficient (the probes' or the
    // environment's where they light the point), else none (ADR-909)
    let here = ambient_here(world, vec3<f32>(0.0, 1.0, 0.0));
    var ambient_mean = vec3<f32>(0.0);
    if (here.harmonic) {
        ambient_mean = max(here.sh[0].rgb * 0.28209479, vec3<f32>(0.0));
    }
    let glow = fog.emission.rgb * (density / max(fog.medium.x, 1e-9));
    var froxel = vec4<f32>(density * fog.albedo.rgb * (arriving + ambient_mean) + glow, density);
    if (fog.grid.w == 1u) {
        let before = fog_history_at(world);
        if (before.w >= 0.0) {
            froxel = mix(before, froxel, fog.jitter.w);
        }
    }
    fog_scattering[(id.z * size.y + id.y) * size.x + id.x] = froxel;
}

// ADR-900: a texel of the fog's grid at slice boundary `boundary` (each slice's far depth one
// past its index; 0, the eye, where nothing lies in front), its column and row held to the grid
fn fog_texel(column: i32, row: i32, boundary: i32) -> vec4<f32> {
    if (boundary <= 0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let size = vec3<i32>(scene.fog_grid.xyz);
    let at = vec3<i32>(clamp(column, 0, size.x - 1), clamp(row, 0, size.y - 1), min(boundary, size.z) - 1);
    return fog_volume[u32((at.z * size.y + at.y) * size.x + at.x)];
}

// the fog before a point at `unit` across the picture (0 … 1, y down) and `depth` metres ahead
// of the eye: the light it scatters toward the eye (rgb, unexposed) and the share of the point's
// light it lets through (a), trilinear between the grid's columns, rows and slice boundaries, so
// neither a slice nor a froxel shows as a step; past the grid's far depth, the whole grid's.
// Without `:fog`: nothing scattered, all let through
fn fog_before(unit: vec2<f32>, depth: f32) -> vec4<f32> {
    if (scene.fog_grid.w == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let place = unit * vec2<f32>(scene.fog_grid.xy) - vec2<f32>(0.5);
    let corner = floor(place);
    let across = place - corner;
    let base = vec2<i32>(corner);
    let slices = f32(scene.fog_grid.z);
    let slice = clamp(fog_place_of(depth, scene.fog_depths, slices), 0.0, slices);
    let nearer = floor(slice);
    let deeper = slice - nearer;
    var result = vec4<f32>(0.0);
    for (var step = 0; step < 2; step = step + 1) {
        let boundary = i32(nearer) + step;
        let top = mix(fog_texel(base.x, base.y, boundary), fog_texel(base.x + 1, base.y, boundary), across.x);
        let bottom = mix(fog_texel(base.x, base.y + 1, boundary), fog_texel(base.x + 1, base.y + 1, boundary), across.x);
        result = result + mix(top, bottom, across.y) * select(1.0 - deeper, deeper, step == 1);
    }
    return result;
}

// … before the world point `world`, where the camera sees it
fn fog_before_point(world: vec3<f32>) -> vec4<f32> {
    if (scene.fog_grid.w == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let clip = scene.view_proj * vec4<f32>(world, 1.0);
    if (!(clip.w > 1e-6)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    return fog_before(unit, dot(scene.fog_forward.xyz, world) + scene.fog_forward.w);
}

// light `lit` (exposed) seen through `air` (`fog_before`): dimmed by the share let through, and
// the light the fog scatters toward the eye added, exposed as every light is
fn fogged(lit: vec3<f32>, air: vec4<f32>) -> vec3<f32> {
    return lit * air.a + exposed(air.rgb);
}

struct MeshFragment {
    @location(0) color: vec4<f32>,
    // the samples it covers: all of them, but a `:hair` surface's coverage of its `SAMPLES`
    // (each a step of `HAIR_COVERAGE_STEPS`: `hair_step`)
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_mesh(fragment: VertexOut, @builtin(front_facing) front: bool) -> MeshFragment {
    return mesh_fragment(fragment, front);
}

// `fs_mesh`'s work, for it and `fs_mesh_scattered`
fn mesh_fragment(fragment: VertexOut, front: bool) -> MeshFragment {
    // every texture sampled before any branch (uniform control flow); a missing one is a
    // white or flat-normal pixel bound in its place
    let base_texel = straight(textureSampleBias(base_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 2u) != 0u);
    let normal_texel = straight(textureSampleBias(normal_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 8u) != 0u);
    let occlusion_texel = straight(textureSampleBias(occlusion_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 32u) != 0u);
    // the detail tile at its own repeats, so its mip level follows them
    let detail_texel = straight(textureSampleBias(detail_texture, texture_sampler, detail_uv(fragment), scene.temporal.w), (draw.flags.y & 128u) != 0u);
    let texel = select(vec4<f32>(1.0), base_texel, (draw.flags.y & 1u) != 0u);
    // a skin's regions (ADR-826, texture bit 2048): its roughness; its thickness, which scales the
    // scatter (thin skin, ears and nostrils, glows; the body's 0.7 is the material's own); the detail
    // tile's strength (stored over two: 0.5 is the material's); its oil, which scales the coat (the
    // body's 0.3 is the material's)
    if ((draw.flags.y & 2048u) != 0u) {
        // (un-premultiplied: its alpha is the oil, bit 4096)
        let regions = straight(textureSampleBias(regions_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 4096u) != 0u);
        region = vec4<f32>(regions.x, max(1.0 + (0.7 - regions.y) * 1.5, 0.0), regions.z * 2.0, regions.w / 0.3);
    }
    // the texture's footprint at this pixel, for an eye's second read (taken before any branch)
    let uv_dx = dpdx(fragment.uv);
    let uv_dy = dpdy(fragment.uv);
    var alpha = texel.a * draw.color.a;
    if (surface_kind() == 2u || surface_kind() == 6u) {
        if (alpha < draw.material.w) {
            discard;
        }
        alpha = 1.0;
    } else if (surface_kind() == 3u) {
        // a stretched knit lets her skin show between its opened loops (ADR-840)
        alpha = alpha * knit_alpha(fragment);
        if (alpha <= 0.002) {
            discard;
        }
    } else {
        alpha = 1.0;
    }
    var mask = 0xFFFFFFFFu;
    if (surface_kind() == 4u || surface_kind() == 5u) {
        mask = hair_mask(texel, fragment);
        if (mask == 0u) {
            discard;
        }
    }
    // lit by nothing (ADR-856, bit 65536): its colour times its texture is its light, exposed as
    // everything is; no light, shadow, occlusion or reflection
    if ((draw.flags.y & 65536u) != 0u) {
        var unlit: MeshFragment;
        // (seen through the fog before it, ADR-900, unless a term is drawn alone)
        var air = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        if (u32(scene.picture.w) == 0u) {
            air = fog_before_point(fragment.world);
        }
        unlit.color = vec4<f32>(fogged(exposed(srgb_to_linear(texel.rgb) * draw.color.rgb), air) * alpha, alpha);
        unlit.mask = mask;
        return unlit;
    }
    let lit = mesh_lit(fragment, front, texel, normal_texel, occlusion_texel, detail_texel, uv_dx, uv_dy, alpha);
    return MeshFragment(lit, mask);
}

// ADR-870: `fs_mesh` in a scene with `:subsurface`, its skin's scattering light written beside its
// light (exposed, over its coverage) and how far it spreads (alpha: world units a profile
// millimetre, over its coverage), and its skin's colour (ADR-946, location 3: its colour and 1,
// over its coverage); 0 on every other surface
struct ScatteredFragment {
    @location(0) color: vec4<f32>,
    @location(1) scattering: vec4<f32>,
    @location(3) albedo: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_mesh_scattered(fragment: VertexOut, @builtin(front_facing) front: bool) -> ScatteredFragment {
    return scattered_fragment(fragment, front);
}

// `fs_mesh_scattered`'s work, for it and `fs_mesh_scattered_moving`
fn scattered_fragment(fragment: VertexOut, front: bool) -> ScatteredFragment {
    let drawn = mesh_fragment(fragment, front);
    let coverage = drawn.color.a;
    // (dimmed by the fog before it as its light is, ADR-900: the fog's own light is in that)
    let skin = select(0.0, 1.0, scattering_reach > 0.0);
    return ScatteredFragment(drawn.color, vec4<f32>(exposed(scattering) * fog_through, scattering_reach) * coverage, vec4<f32>(scattering_albedo, skin) * coverage, drawn.mask);
}

// ADR-884: how far this fragment moved on the picture since last frame, in pixels (x right, y
// down: where it is less where it was, both unjittered), its distance along last frame's line of
// sight then (that clip's w; 0 when it was behind last frame's camera) and along this frame's:
// what the temporal resolve (`temporal.rs`) reprojects its history by and tests it against
fn motion(fragment: VertexOut) -> vec4<f32> {
    let distance = (scene.view_proj * vec4<f32>(fragment.world, 1.0)).w;
    let before = fragment.previous_clip;
    if (before.w <= 1e-6) {
        return vec4<f32>(0.0, 0.0, 0.0, distance);
    }
    let size = scene.picture.xy;
    let was = vec2<f32>((before.x / before.w * 0.5 + 0.5) * size.x, (0.5 - before.y / before.w * 0.5) * size.y);
    let now = fragment.clip.xy - scene.temporal.xy;
    return vec4<f32>(now - was, before.w, distance);
}

// ADR-884: the colour pass's fragments in a scene with `:temporal`, each with its motion in the
// velocity target (location 2; location 1 is the skin's scattering light, or no target)
struct MovingFragment {
    @location(0) color: vec4<f32>,
    @location(2) motion: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_mesh_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> MovingFragment {
    let drawn = mesh_fragment(fragment, front);
    return MovingFragment(drawn.color, motion(fragment), drawn.mask);
}

struct ScatteredMovingFragment {
    @location(0) color: vec4<f32>,
    @location(1) scattering: vec4<f32>,
    @location(2) motion: vec4<f32>,
    @location(3) albedo: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_mesh_scattered_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> ScatteredMovingFragment {
    let drawn = scattered_fragment(fragment, front);
    return ScatteredMovingFragment(drawn.color, drawn.scattering, motion(fragment), drawn.albedo, drawn.mask);
}

// ADR-947: the same four for an opaque draw that never discards (`:skin`, `:standard`): no
// `discard` is reached in `mesh_fragment` for those, so `mesh_source` has these test depth before
// they run (`SURE_EARLY_ENTRIES`). `fs_mesh` holding a `discard` at all let the card test and
// write depth only after the fragment ran: where her skin lies over her skin, her arm over her
// side, both were shaded whole and the farther dropped after
@fragment
fn fs_mesh_sure(fragment: VertexOut, @builtin(front_facing) front: bool) -> MeshFragment {
    return mesh_fragment(fragment, front);
}

@fragment
fn fs_mesh_sure_scattered(fragment: VertexOut, @builtin(front_facing) front: bool) -> ScatteredFragment {
    return scattered_fragment(fragment, front);
}

@fragment
fn fs_mesh_sure_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> MovingFragment {
    let drawn = mesh_fragment(fragment, front);
    return MovingFragment(drawn.color, motion(fragment), drawn.mask);
}

@fragment
fn fs_mesh_sure_scattered_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> ScatteredMovingFragment {
    let drawn = scattered_fragment(fragment, front);
    return ScatteredMovingFragment(drawn.color, drawn.scattering, motion(fragment), drawn.albedo, drawn.mask);
}

// ADR-893: the scene's `:environment` drawn where nothing of the scene is (its `:background`), by
// a pass of its own before the colour pass, in place of that pass's clear: one triangle over the
// picture, each corner the points the camera, jittered as `view_proj` is, sees there at two depths
// (the inverse is affine across the picture, so they interpolate exactly). Every draw after it
// covers it as it covered the clear
struct BackdropOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) near: vec4<f32>,
    @location(1) far: vec4<f32>,
};

@vertex
fn vs_backdrop(@builtin(vertex_index) index: u32) -> BackdropOut {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - vec2<f32>(1.0);
    var out: BackdropOut;
    out.clip = vec4<f32>(corner, 0.0, 1.0);
    out.near = scene.environment_unproject * vec4<f32>(corner, 0.0, 1.0);
    out.far = scene.environment_unproject * vec4<f32>(corner, 0.5, 1.0);
    return out;
}

// the world's unit way the pixel looks along (from the eye for a perspective camera, along the
// view for an orthographic one)
fn backdrop_way(fragment: BackdropOut) -> vec3<f32> {
    return safe_normalize(fragment.far.xyz / fragment.far.w - fragment.near.xyz / fragment.near.w);
}

// the light it shows: the environment along that way, prefiltered to `:background`'s roughness,
// exposed as every surface's light is (the finish pass tones both alike), opaque; seen at
// `pixel` through the whole of the fog's grid (ADR-900)
fn backdrop_light(way: vec3<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let light = exposed(environment_radiance(way, scene.environment_backdrop.x));
    return vec4<f32>(fogged(light, fog_before(pixel / scene.picture.xy, 1e30)), 1.0);
}

@fragment
fn fs_backdrop(fragment: BackdropOut) -> @location(0) vec4<f32> {
    return backdrop_light(backdrop_way(fragment), fragment.clip.xy);
}

// in a scene with `:temporal` (ADR-884), beside its light its motion: a point infinitely far
// along the way moves with the camera's turn alone (last frame's camera takes the way as a
// direction, w 0). Its distances are 0, nothing drawn: the resolve takes this motion where no
// surface is in a pixel's 3 × 3 and tests no depth for it
struct BackdropMoving {
    @location(0) color: vec4<f32>,
    @location(1) motion: vec4<f32>,
};

@fragment
fn fs_backdrop_moving(fragment: BackdropOut) -> BackdropMoving {
    let way = backdrop_way(fragment);
    let before = scene.previous_view_proj * vec4<f32>(way, 0.0);
    var moved = vec2<f32>(0.0);
    if (before.w > 1e-6) {
        let size = scene.picture.xy;
        let was = vec2<f32>((before.x / before.w * 0.5 + 0.5) * size.x, (0.5 - before.y / before.w * 0.5) * size.y);
        moved = fragment.clip.xy - scene.temporal.xy - was;
    }
    return BackdropMoving(backdrop_light(way, fragment.clip.xy), vec4<f32>(moved, 0.0, 0.0));
}

// `fs_mesh`'s colour from its textures, its coverage decided: no `discard` anywhere in it, so
// the hair's front pass (`fs_hair_front`) keeps the early depth test (ADR-802)
fn mesh_lit(fragment: VertexOut, front: bool, texel: vec4<f32>, normal_texel: vec4<f32>, occlusion_texel: vec4<f32>, detail_texel: vec4<f32>, uv_dx: vec2<f32>, uv_dy: vec2<f32>, alpha: f32) -> vec4<f32> {
    // the surface direction its image runs up (decreasing v, glTF's +Y of a normal map), from the
    // screen's derivatives (Schüler's cotangent frame): what a normal map's green tilts toward,
    // whatever handedness its tangent's w says (taken here, in uniform control flow)
    let world_dx = dpdx(fragment.world);
    let world_dy = dpdy(fragment.world);
    let uv_turn = uv_dx.x * uv_dy.y - uv_dy.x * uv_dx.y;
    let image_up = -(world_dy * uv_dx.x - world_dx * uv_dy.x) * sign(uv_turn);
    var base = srgb_to_linear(texel.rgb) * draw.color.rgb;
    // a garment's stretch shown in its albedo's place (ADR-842; the flag is the draw's, uniform)
    let stretch_view = (draw.flags.y & 32768u) != 0u;
    if (stretch_view) {
        base = stretch_shown(fragment, world_dx, world_dy, dpdx(fragment.made), dpdy(fragment.made), uv_dx, uv_dy);
    }
    // a `:fibres` strand (ADR-813): its own lightness (`_STRAND`, ±`:colour-spread`), darker toward its
    // root, its last third lighter toward its tip (`:tip-lighten`: sun and wear, ADR-825), and its
    // value and baked self-shadow handed to the light loop
    let fibres = fibre_draw();
    if (fibres) {
        fibre_strand = fragment.curvature;
        fibre_visibility = fragment.visibility;
        fibre_opaque = fragment.strand_opaque;
        let root = clamp(fragment.uv.y, 0.0, 1.0);
        // its pigment where its melanin map says (ADR-880; texture bit 2048 on a `:fibres` draw)
        if ((draw.flags.y & 2048u) != 0u) {
            let pigment = melanin_texel(fibre_strand, 1.0 - root);
            base = fibre_pigmented(base, pigment);
            fibre_roughness_scale = exp2((pigment.w * 255.0 - 128.0) / 64.0);
        }
        let spread = draw.fibre_look.z;
        // (the root's darkening only without a melanin map, ADR-882: the map's own roots are
        // darker already, and darkened again they banded)
        let darker_root = select(mix(1.0, 0.75, root * root), 1.0, (draw.flags.y & 2048u) != 0u);
        base = base * (1.0 - spread + 2.0 * spread * fract(fibre_strand)) * darker_root;
        // (`uv.y` 1 at the root, 0 at the tip: the last third eases toward the tip)
        let toward_tip = clamp((0.3333 - root) * 3.0, 0.0, 1.0);
        base = mix(base, sqrt(base), draw.fibre_look.w * toward_tip);
    }
    // a skin's flush (ADR-876): the blood come into it, by its zones' map and their weights a
    // frame: its own colour times what a full flush leaves of it, as far as they say
    if (draw.flush_tint.w > 0.5) {
        let at = select(fragment.uv, fragment.uv2, draw.flush_tint.w > 1.5);
        let flushed = clamp(dot(textureSampleLevel(flush_map, texture_sampler, at, 0.0), draw.flush), 0.0, 1.0);
        base = base * mix(vec3<f32>(1.0), draw.flush_tint.rgb, flushed);
    }
    var normal = safe_normalize(fragment.normal);
    if (!front) {
        normal = -normal;
    }
    // the shadow lookups move the receiver along the surface's own normal, not the normal map's
    let surface_normal = normal;
    // the normal map's normal, and the detail tile's laid over it (or over the bare surface)
    // unless it is flat there
    var local = vec3<f32>(0.0, 0.0, 1.0);
    var framed = (draw.flags.y & 4u) != 0u;
    if (framed) {
        local = normal_texel.rgb * 2.0 - vec3<f32>(1.0);
    }
    if ((draw.flags.y & 256u) != 0u) {
        let tilt = detail_tilt(detail_texel);
        if (tilt.x != 0.0 || tilt.y != 0.0) {
            local = detail_normal(local, tilt, draw.detail.z * region.z);
            framed = true;
        }
    }
    // her expression's wrinkles (ADR-817): the compress and stretch
    // maps' tilts by the zones' masks and weights, laid over the rest
    var wrinkle = vec2<f32>(0.0);
    var fold_open = 1.0;
    if ((draw.flags.y & 1024u) != 0u) {
        // (read at their own size, `:data`, by the UV set they name: `clamp_info.y` 1 the second)
        let at = select(fragment.uv, fragment.uv2, draw.clamp_info.y > 0.5);
        let folds = textureSampleLevel(wrinkle_compress, texture_sampler, at, 0.0);
        let first_mask = textureSampleLevel(wrinkle_mask_first, texture_sampler, at, 0.0);
        let second_mask = textureSampleLevel(wrinkle_mask_second, texture_sampler, at, 0.0);
        wrinkle = wrinkle_tilt(folds, textureSampleLevel(wrinkle_stretch, texture_sampler, at, 0.0), first_mask, second_mask);
        // … and how open its folds leave it (ADR-874)
        fold_open = wrinkle_kept(folds, first_mask, second_mask);
        if (wrinkle.x != 0.0 || wrinkle.y != 0.0) {
            local = detail_normal(local, wrinkle, 1.0);
            framed = true;
        }
    }
    // its cavity damps the specular and the rim, never the diffuse
    var specular_kept = 1.0;
    if ((draw.flags.y & 64u) != 0u) {
        specular_kept = detail_specular(detail_texel.b, draw.detail.w * region.z);
    }
    if (framed) {
        let tangent = safe_normalize(fragment.tangent.xyz);
        let bitangent = cross(normal, tangent);
        // (its handedness from the image's own way up on the surface, not the tangent's w: her
        // export's w was reversed on two thirds of her skin, and every baked relief, pores,
        // creases, her navel and nipples, was lit upside down, ADR-820; the w where the
        // derivatives say nothing, a texel seen edge on)
        var sign = select(1.0, -1.0, fragment.tangent.w < 0.0);
        let measured = dot(bitangent, image_up);
        if (abs(measured) > 1e-12) {
            sign = select(1.0, -1.0, measured < 0.0);
        }
        normal = safe_normalize(tangent * local.x + sign * bitangent * local.y + normal * local.z);
        // a skin's diffuse light falls on its relief as the light under it has blurred it
        // (ADR-863): each colour's normal read from the normal map and the detail tile with their
        // footprint widened to how far that colour spreads under the skin (red about a millimetre
        // and a fifth, blue a sixth of one: `SKIN_SPREAD_MM`, times `:scatter` and the region's
        // thickness), so pores and fine relief shade the diffuse as soft as real skin and only the
        // reflections, which leave from the surface, keep them sharp. A footprint already wider
        // than the spread (skin far off) reads the same texels as the sharp normal
        if (surface_kind() == 0u && draw.skin.x > 0.0 && !screen_scattered()) {
            let footprint = max(max(length(world_dx), length(world_dy)), 1e-12);
            let detail_dx = uv_dx * detail_repeats(fragment);
            let detail_dy = uv_dy * detail_repeats(fragment);
            for (var channel = 0u; channel < 3u; channel = channel + 1u) {
                let spread = SKIN_SPREAD_MM[channel] * draw.skin.x * region.y;
                let widen = max(1.0, SPREAD_TO_FOOTPRINT * spread / footprint);
                var blurred = vec3<f32>(0.0, 0.0, 1.0);
                if ((draw.flags.y & 4u) != 0u) {
                    blurred = straight(textureSampleGrad(normal_texture, texture_sampler, fragment.uv, uv_dx * widen, uv_dy * widen), (draw.flags.y & 8u) != 0u).rgb * 2.0 - vec3<f32>(1.0);
                }
                if ((draw.flags.y & 256u) != 0u) {
                    let tilt = detail_tilt(straight(textureSampleGrad(detail_texture, texture_sampler, detail_uv(fragment), detail_dx * widen, detail_dy * widen), (draw.flags.y & 128u) != 0u));
                    if (tilt.x != 0.0 || tilt.y != 0.0) {
                        blurred = detail_normal(blurred, tilt, draw.detail.z * region.z);
                    }
                }
                // (an expression's wrinkles are folds wider than any spread: laid on whole)
                if (wrinkle.x != 0.0 || wrinkle.y != 0.0) {
                    blurred = detail_normal(blurred, wrinkle, 1.0);
                }
                diffuse_channels[channel] = safe_normalize(tangent * blurred.x + sign * bitangent * blurred.y + surface_normal * blurred.z);
            }
            split_diffuse = true;
        }
    }
    let view = safe_normalize(scene.eye.xyz - fragment.world);
    // an eye (ADR-796): under the cornea the texture is read where
    // the bent sight line meets the iris, the pupil is drawn there, and the highlights are the
    // cornea's; the light still falls on the surface's own normal
    var curvature = fragment.curvature;
    var diffuse_normal = normal;
    if (split_diffuse) {
        // (what asks one diffuse normal, the contact march's brightest light, takes green's)
        diffuse_normal = diffuse_channels[1];
    }
    var under_cornea = vec4<f32>(0.0);
    var mirror_surface = surface_normal;
    if (surface_kind() == 6u && draw.eye_centres[0].w > 0.0) {
        let seen = eye_seen(fragment.eye_centre, fragment.eye_axis, fragment.eye_up, fragment.world, view, fragment.uv, normal, curvature, max(length(world_dx), length(world_dy)));
        if (seen.through) {
            // (its footprint as fine as the picture's pixel, drawn smaller, ADR-901)
            let finer = exp2(scene.temporal.w);
            let under = straight(textureSampleGrad(base_texture, texture_sampler, seen.uv, uv_dx * finer, uv_dy * finer), (draw.flags.y & 2u) != 0u);
            let under_texel = select(vec4<f32>(1.0), under, (draw.flags.y & 1u) != 0u);
            base = srgb_to_linear(under_texel.rgb) * draw.color.rgb * (1.0 - seen.pupil) * (1.0 - 0.85 * seen.ruff) * seen.limbus;
            normal = seen.normal;
            mirror_surface = seen.normal;
            diffuse_normal = seen.iris_normal;
            under_cornea = vec4<f32>(seen.axis, 1.0 / max(draw.eye_up.w, 1.0));
            curvature = seen.curvature;
        } else {
            // the white: reflecting as the ball; the light still falls on the mesh's normal
            // (ADR-804)
            normal = seen.normal;
            mirror_surface = seen.normal;
            // (and the limbal ring's edge over the white beside the iris)
            base = base * seen.limbus;
        }
    }
    // the ambient's occlusion: its map's, times the scene's screen-space ambient occlusion
    // (a fold of its expression closes it as its map's occlusion does, ADR-874)
    let occlusion_mapped = select(1.0, occlusion_texel.r, (draw.flags.y & 16u) != 0u) * fold_open;
    let occlusion = occlusion_mapped * ambient_occlusion(fragment.world, surface_normal);
    occlusion_of_map = occlusion_mapped;
    // the map alone, as the shadow of the lights with no shadow map (ADR-871, bit 262144)
    let unshadowed = select(1.0, occlusion_mapped, (draw.flags.y & 262144u) != 0u);
    // a soft shadow's taps turned by the pixel's noise
    let turn = 6.28318531 * pixel_noise(floor(fragment.clip.xy) + bitcast<f32>(scene.still.y));
    // a hair's strand: the bitangent, as its UV v runs
    var strand = safe_normalize(cross(surface_normal, safe_normalize(fragment.tangent.xyz)) * select(1.0, -1.0, fragment.tangent.w < 0.0));
    // a strand's own direction
    if (surface_kind() == 5u) {
        strand = safe_normalize(fragment.tangent.xyz);
    }
    // (`:show`: one term alone. The light alone is every diffuse term on a white surface)
    shown = u32(scene.picture.w);
    let shaded_base = select(base, vec3<f32>(1.0), shown == 4u);
    var see_through = select(draw.material.z, 0.0, fibre_draw() || stretch_view);
    // (and a knit's own: its opened loops over the skin it lies on, ADR-842)
    if (!stretch_view) {
        see_through = max(see_through, knit_through(fragment, surface_normal));
    }
    // shaded once, and a `:blend` surface a second time with its reflections held back (below):
    // one call of `shade`, so the driver compiles it once
    let shaded_twice = surface_kind() == 3u && shown == 0u && see_through <= 0.0;
    var shaded = vec3<f32>(0.0);
    var diffuse_alone = vec3<f32>(0.0);
    for (var round = 0u; round < select(1u, 2u, shaded_twice); round = round + 1u) {
        let light = shade(shaded_base, normal, view, fragment.world, surface_normal, occlusion, turn, strand, curvature, select(specular_kept, 0.0, round == 1u), diffuse_normal, mirror_surface, under_cornea, unshadowed);
        if (round == 0u) {
            shaded = light;
        } else {
            diffuse_alone = light;
        }
    }
    var lit = exposed(shaded);
    // (a term drawn alone is a displayed picture: the albedo as displayed, the rest as values;
    // drawn into the light as the light the finish pass shows as it, ADR-859)
    if (shown == 1u) {
        lit = untone(base);
    } else if (shown == 2u) {
        lit = untone(srgb_to_linear(normal * 0.5 + vec3<f32>(0.5)));
    } else if (shown == 3u) {
        lit = untone(srgb_to_linear(surface_normal * 0.5 + vec3<f32>(0.5)));
    } else if (shown == 9u) {
        lit = untone(srgb_to_linear(vec3<f32>(occlusion)));
    } else if (shown >= 10u && shown <= 13u) {
        lit = untone(srgb_to_linear(vec3<f32>(shown_shadow)));
    }
    // ADR-900: seen through the fog before it (a hair's and a fibre's alike, each at its own
    // point), unless a term is drawn alone
    var air = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if (shown == 0u) {
        air = fog_before_point(fragment.world);
    }
    fog_through = air.a;
    lit = fogged(lit, air);
    // a see-through draw (ADR-842: `:see-through`, `DrawU::material.z` on any surface but
    // `:fibres`): opaque, its colour mixed by the share toward what was drawn behind it at this
    // pixel before the see-through draws (never another of them: the colour pass is split), both
    // light (ADR-859); none while its stretch is shown
    if (see_through > 0.0) {
        let behind = textureLoad(behind_picture, vec2<i32>(fragment.clip.xy), 0).rgb;
        lit = mix(lit, behind, see_through);
    }
    // a `:blend` surface (glass, a film of steam) lets through what is behind it by its coverage,
    // but what it reflects it reflects whole: its diffuse light over its coverage, its reflections
    // added over that (ADR-853). Shaded again with its reflections held back (`specular_kept` 0:
    // the lobes' surroundings, emitters and highlights), the difference is what it reflects; a
    // pane at coverage 0.06 shows the room at its Fresnel, not at 6 % of it
    if (surface_kind() == 3u && shown == 0u && see_through <= 0.0) {
        let reflected = max(shaded - diffuse_alone, vec3<f32>(0.0));
        // (through the fog as the rest: its light let through whole, the fog's over its coverage)
        return vec4<f32>(exposed(diffuse_alone * alpha + reflected) * air.a + exposed(air.rgb) * alpha, alpha);
    }
    if (SHADOW_MASK_WHY) {
        // 0 never asked (grey), 1 no mask for this surface (white), 3 too little agrees (red), 4 a
        // step (magenta), 5 narrow (blue), 6 stood for light 0 (green), 7 no depth view (cyan)
        var shown = vec3<f32>(0.3);
        switch (mask_reason) {
            case 1u: { shown = vec3<f32>(1.0); }
            case 3u: { shown = vec3<f32>(1.0, 0.0, 0.0); }
            case 4u: { shown = vec3<f32>(1.0, 0.0, 1.0); }
            case 5u: { shown = vec3<f32>(0.0, 0.0, 1.0); }
            case 6u: { shown = vec3<f32>(0.0, 1.0, 0.0); }
            case 7u: { shown = vec3<f32>(0.0, 1.0, 1.0); }
            default: {}
        }
        return vec4<f32>(shown * alpha, alpha);
    }
    return vec4<f32>(lit * alpha, alpha);
}

struct HairDepth {
    @builtin(sample_mask) mask: u32,
};

// the hair's depth pass (ADR-802): the samples a `:hair` or `:strands` fragment covers, as
// `fs_mesh` decides them, written to depth alone, before the colour pass
@fragment
fn fs_hair_depth(fragment: VertexOut) -> HairDepth {
    let texel = straight(textureSampleBias(base_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 2u) != 0u);
    let mask = hair_mask(select(vec4<f32>(1.0), texel, (draw.flags.y & 1u) != 0u), fragment);
    if (mask == 0u) {
        discard;
    }
    return HairDepth(mask);
}

// the hair's colour after its depth pass (ADR-802): the depth test (equal) keeps exactly the
// samples the depth pass wrote for the hair in front, so no mask and no `discard` here, and
// the samples behind are never shaded
@fragment
fn fs_hair_front(fragment: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return hair_front(fragment, front);
}

// `fs_hair_front`'s work, for it and `fs_hair_front_scattered`
fn hair_front(fragment: VertexOut, front: bool) -> vec4<f32> {
    let base_texel = straight(textureSampleBias(base_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 2u) != 0u);
    let normal_texel = straight(textureSampleBias(normal_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 8u) != 0u);
    let occlusion_texel = straight(textureSampleBias(occlusion_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 32u) != 0u);
    let detail_texel = straight(textureSampleBias(detail_texture, texture_sampler, detail_uv(fragment), scene.temporal.w), (draw.flags.y & 128u) != 0u);
    let texel = select(vec4<f32>(1.0), base_texel, (draw.flags.y & 1u) != 0u);
    let uv_dx = dpdx(fragment.uv);
    let uv_dy = dpdy(fragment.uv);
    return mesh_lit(fragment, front, texel, normal_texel, occlusion_texel, detail_texel, uv_dx, uv_dy, 1.0);
}

// … in a scene with `:subsurface` (ADR-870): hair does not scatter, so nothing beside its light
struct HairScattered {
    @location(0) color: vec4<f32>,
    @location(1) scattering: vec4<f32>,
    @location(3) albedo: vec4<f32>,
};

@fragment
fn fs_hair_front_scattered(fragment: VertexOut, @builtin(front_facing) front: bool) -> HairScattered {
    return HairScattered(hair_front(fragment, front), vec4<f32>(0.0), vec4<f32>(0.0));
}

// … and in a scene with `:temporal` (ADR-884): its motion beside its light, with or without the
// skin's scattering light between
struct HairMoving {
    @location(0) color: vec4<f32>,
    @location(2) motion: vec4<f32>,
};

@fragment
fn fs_hair_front_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> HairMoving {
    return HairMoving(hair_front(fragment, front), motion(fragment));
}

struct HairScatteredMoving {
    @location(0) color: vec4<f32>,
    @location(1) scattering: vec4<f32>,
    @location(2) motion: vec4<f32>,
    @location(3) albedo: vec4<f32>,
};

@fragment
fn fs_hair_front_scattered_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> HairScatteredMoving {
    return HairScatteredMoving(hair_front(fragment, front), vec4<f32>(0.0), motion(fragment), vec4<f32>(0.0));
}

// ADR-813 (`fibres.rs`): a `:fibres` strand's three nearest depths a pixel, each kept as
// 0xFFFFFFFF − its bits, so the nearest is the largest and a cleared slot (0) is empty
@group(0) @binding(6) var<storage, read_write> fibre_layers: array<atomic<u32>>;

// how much of its pixel a `:fibres` fragment covers: a pixel-wide box against the strand's real
// width, from the fragment's distance off the strand's middle (in pixels), times its colour's alpha.
// A ribbon's sides are `uv.x` −1 and 1 (`Surface::Strands`, b3d's meshes), so the drawn ribbon's
// edge, half its width off the middle, is ±1 (ADR-912: read as ±½, every fragment's distance was
// doubled, each strand covered half its real width and one between pixel centres none)
fn fibre_coverage(fragment: VertexOut) -> f32 {
    let off = 0.5 * fragment.uv.x * fragment.strand_px.y;
    let half = 0.5 * fragment.strand_px.x;
    let covered = clamp(min(off + 0.5, half) - max(off - 0.5, -half), 0.0, 1.0);
    return covered * draw.color.a;
}


// the fibres' layer pass: the fragment's depth among its pixel's three nearest, and its
// coverage multiplied out of the pixel's transmittance
@fragment
fn fs_fibre_layers(fragment: VertexOut) -> @location(0) vec4<f32> {
    let coverage = fibre_coverage(fragment);
    if (coverage < 0.002) {
        return vec4<f32>(1.0);
    }
    let pixel = vec2<u32>(floor(fragment.clip.xy));
    let base = (pixel.y * u32(scene.picture.x) + pixel.x) * 3u;
    // (its depth, nearer larger, in the top 24 bits and its coverage in the low 8: what the front
    // pass composites the three nearest by, front to back)
    let coverage_byte = u32(clamp(coverage, 0.0, 1.0) * 255.0 + 0.5);
    var kept = ((0xFFFFFFFFu - bitcast<u32>(fragment.clip.z)) & 0xFFFFFF00u) | max(coverage_byte, 1u);
    // (behind the pixel's third nearest already: it can never be among them, a slot only ever
    // comes nearer, so it writes none. Most of a head's fragments are: ADR-889)
    if (kept <= atomicLoad(&fibre_layers[base + 2u])) {
        return vec4<f32>(1.0 - coverage);
    }
    for (var slot = 0u; slot < 3u; slot = slot + 1u) {
        let before = atomicMax(&fibre_layers[base + slot], kept);
        if (before == 0u) {
            break;
        }
        kept = min(kept, before);
    }
    return vec4<f32>(1.0 - coverage);
}

// the fibres' front pass: shaded only at or before the pixel's third nearest depth (the depth
// test, early: no `discard` here), their colour and coverage added up
@fragment
fn fs_fibre_front(fragment: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return fibre_front(fragment, front);
}

// ADR-884: the fibres' front pass in a scene with `:temporal`: beside the colour sum, each
// fragment's motion weighed as its colour is, that weight, and its distance weighed the same
// (`temporal.rs` divides them out: the motion and the distance of the hair a pixel shows, its
// nearer strands counting more; the distance is what the history keeps where hair covers the
// pixel, so the background it uncovers is not taken for having been there)
struct FibreMoving {
    @location(0) color: vec4<f32>,
    @location(1) motion: vec4<f32>,
};

@fragment
fn fs_fibre_front_moving(fragment: VertexOut, @builtin(front_facing) front: bool) -> FibreMoving {
    let added = fibre_front(fragment, front);
    let moved = motion(fragment);
    return FibreMoving(added, vec4<f32>(moved.xy * added.a, added.a, moved.w * added.a));
}

// `fs_fibre_front`'s work, for it and `fs_fibre_front_moving`
fn fibre_front(fragment: VertexOut, front: bool) -> vec4<f32> {
    let base_texel = straight(textureSampleBias(base_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 2u) != 0u);
    let normal_texel = straight(textureSampleBias(normal_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 8u) != 0u);
    let occlusion_texel = straight(textureSampleBias(occlusion_texture, texture_sampler, fragment.uv, scene.temporal.w), (draw.flags.y & 32u) != 0u);
    let detail_texel = straight(textureSampleBias(detail_texture, texture_sampler, detail_uv(fragment), scene.temporal.w), (draw.flags.y & 128u) != 0u);
    let texel = select(vec4<f32>(1.0), base_texel, (draw.flags.y & 1u) != 0u);
    let uv_dx = dpdx(fragment.uv);
    let uv_dy = dpdy(fragment.uv);
    // (how far the strand's direction turns across the pixel, ADR-882, before any branch)
    let direction = safe_normalize(fragment.tangent.xyz);
    fibre_turn = min(length(dpdx(direction)) + length(dpdy(direction)), 1.0);
    let coverage = fibre_coverage(fragment);
    // (a fragment of the strand's padding covers nothing: the layer pass kept none of it, and
    // lit it was shaded for nothing, ADR-882)
    if (coverage < 0.002) {
        return vec4<f32>(0.0);
    }
    let lit = mesh_lit(fragment, front, texel, normal_texel, occlusion_texel, detail_texel, uv_dx, uv_dy, 1.0);
    // composited front to back among the pixel's three nearest: weighed by its coverage and by
    // what the nearer of them let through (averaged alike, the front strand counted no more than
    // those behind it, and hair read over-blended)
    let pixel = vec2<u32>(floor(fragment.clip.xy));
    let base = (pixel.y * u32(scene.picture.x) + pixel.x) * 3u;
    let own = (0xFFFFFFFFu - bitcast<u32>(fragment.clip.z)) & 0xFFFFFF00u;
    var through = 1.0;
    for (var slot = 0u; slot < 3u; slot = slot + 1u) {
        let stored = atomicLoad(&fibre_layers[base + slot]);
        if (stored == 0u) {
            break;
        }
        if ((stored & 0xFFFFFF00u) > own) {
            through = through * (1.0 - f32(stored & 0xFFu) / 255.0);
        }
    }
    let weight = coverage * through;
    return vec4<f32>(lit.rgb * weight, weight);
}

// ADR-963: how many times fewer of a `:fibres` hair's strands shadow view `view_index` draws into
// its opacity maps, each as many times wider (1: none fewer; a `:fibres` strand is in no other map)
fn hair_thinning(view_index: u32) -> f32 {
    return max(scene.hair_thin[view_index / 4u][view_index % 4u], 1.0);
}

// ADR-963: a `:fibres` strand's corner in shadow view `view_index`'s clip space: its ribbon laid
// across the strand as the LIGHT sees it, exactly `widths` (root, tip) wide, a round fibre's
// shadow from any side. Its density is counted a fragment a texel it covers (`fs_hair_opacity`),
// so the ribbon carries no margin: `strand_vertex`'s, the camera's 0.7 of a pixel each side and
// its narrowing end-on to the camera, laid the camera's pixels into every light's maps (in the
// room, 1.4 pixels at her distance against a shadow ribbon of 1.4 mm: her hair's shadow several
// times as dense as its strands, and denser the farther the camera)
fn shadow_strand_clip(view_index: u32, centre: vec3<f32>, direction: vec3<f32>, uv: vec2<f32>, widths: vec2<f32>) -> vec4<f32> {
    let view_proj = scene.shadows[view_index].view_proj;
    let width = widths.y + (widths.x - widths.y) * clamp(uv.y, 0.0, 1.0);
    let here = view_proj * vec4<f32>(centre, 1.0);
    let ahead = view_proj * vec4<f32>(centre + direction * 0.01, 1.0);
    // (the strand's way on the map; seen end-on, any)
    var along = vec2<f32>(0.0, 1.0);
    if (here.w > 1e-6 && ahead.w > 1e-6) {
        let moved = ahead.xy / ahead.w - here.xy / here.w;
        if (dot(moved, moved) > 1e-20) {
            along = normalize(moved);
        }
    }
    let across = vec2<f32>(-along.y, along.x);
    // (a metre across at its depth is the projection's scale over w on the map: in clip space,
    // the scale itself, as `scenes::opacity_thinning` reads it)
    let scale = length(vec3<f32>(view_proj[0][1], view_proj[1][1], view_proj[2][1]));
    let side = select(-1.0, 1.0, uv.x >= 0.0);
    let drawn = here + vec4<f32>(across * (side * 0.5 * width * scale), 0.0, 0.0);
    // (a `:fibres` strand is drawn into the opacity maps alone, over her hair's part of the view)
    if (fibre_draw()) {
        let fitted = scene.shadows[view_index].fitted;
        return vec4<f32>(drawn.xy * fitted.x + fitted.yz * drawn.w, drawn.zw);
    }
    return drawn;
}

struct ShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // (the shadow view it is drawn for: the hair's opacity pass reads that view's nearest depth)
    @location(1) @interpolate(flat) view: u32,
};

fn kept_strand_shadow(index: u32, uv: vec2<f32>, view_index: u32) -> ShadowOut {
    let at = kept_strand_at(index);
    // (a `:fibres` strand standing for `clamp_info.z` of them, as many times as wide, and for as
    // many times more again in a view that thins them, ADR-963; as the light sees it)
    let widths = draw.strand.xy * max(draw.clamp_info.z, 1.0) * hair_thinning(view_index);
    var kept: ShadowOut;
    if (fibre_draw()) {
        kept.clip = shadow_strand_clip(view_index, posed_vertices[at].xyz, posed_vertices[at + 1u].xyz, uv, widths);
    } else {
        let world = strand_vertex(posed_vertices[at].xyz, posed_vertices[at + 1u].xyz, uv, widths).world;
        kept.clip = scene.shadows[view_index].view_proj * vec4<f32>(world, 1.0);
    }
    kept.uv = uv;
    kept.view = view_index;
    return kept;
}

// a kept strand into a shadow view, read from no vertex buffer (ADR-960, as `vs_strand_kept`)
@vertex
fn vs_shadow_strand_kept(@builtin(vertex_index) index: u32, @builtin(instance_index) view_index: u32) -> ShadowOut {
    let packed = unpack2x16unorm(bitcast<u32>(posed_vertices[kept_strand_at(index) + 4u].w));
    return kept_strand_shadow(index, vec2<f32>(select(-1.0, 1.0, (index & 1u) != 0u), packed.x), view_index);
}

@vertex
fn vs_shadow(input: VertexIn, @builtin(instance_index) view_index: u32) -> ShadowOut {
    // a pressed draw (ADR-805): its vertex as the contact passes posed and pressed it
    if (draw.deform.x == 1u) {
        var pressed: ShadowOut;
        pressed.clip = scene.shadows[view_index].view_proj * vec4<f32>(posed_vertices[(draw.deform.y + input.index) * POSED_STRIDE].xyz, 1.0);
        pressed.uv = input.uv;
        pressed.view = view_index;
        return pressed;
    }
    // a kept strand (ADR-921, ADR-923): its point and direction as `cs_strand_kept` kept them this
    // frame, nothing posed here (a `:fibres` strand standing for `clamp_info.z` of them, as below)
    if (draw.deform.x == 2u) {
        return kept_strand_shadow(input.index, input.uv, view_index);
    }
    let posed = pose(input);
    var out: ShadowOut;
    var world = (posed.matrix * vec4<f32>(posed.position, 1.0)).xyz;
    out.clip = scene.shadows[view_index].view_proj * vec4<f32>(world, 1.0);
    if (surface_kind() == 5u) {
        // the strand as the light sees it, kept to the planes as the camera's is
        let clamped = clamped_strand(world, safe_normalize((posed.matrix * vec4<f32>(posed.normal, 0.0)).xyz));
        // (a `:fibres` strand standing for `clamp_info.z` of them, as many times as wide, and
        // for as many times more again in a view that thins them, ADR-963)
        out.clip = shadow_strand_clip(view_index, clamped.centre, clamped.direction, input.uv, draw.strand.xy * max(draw.clamp_info.z, 1.0) * hair_thinning(view_index));
    }
    out.uv = input.uv;
    out.view = view_index;
    return out;
}

// ADR-974: `vs_shadow`'s posing, down one axis of a woman's box; not a near box, nothing
@vertex
fn vs_body_volume(input: VertexIn, @builtin(instance_index) slot: u32) -> BodyVolumeOut {
    var world: vec3<f32>;
    if (draw.deform.x == 1u) {
        world = posed_vertices[(draw.deform.y + input.index) * POSED_STRIDE].xyz;
    } else {
        let posed = pose(input);
        world = (posed.matrix * vec4<f32>(posed.position, 1.0)).xyz;
    }
    let box = slot / 3u;
    let axis = slot % 3u;
    let corner = body_boxes[box * 2u];
    let shape = body_boxes[box * 2u + 1u];
    var out: BodyVolumeOut;
    out.slot = slot;
    out.along = 0.0;
    out.clip = vec4<f32>(2.0, 2.0, 0.5, 1.0);
    if (shape.y < 0.5 || u32(shape.x) < HAIR_SKY_SIDE) {
        return out;
    }
    let place = (world - corner.xyz) / max(corner.w, 1e-6);
    var across = place.yz;
    if (axis == 1u) {
        across = place.xz;
    } else if (axis == 2u) {
        across = place.xy;
    }
    let side = f32(HAIR_SKY_SIDE);
    out.along = place[axis];
    out.clip = vec4<f32>(across.x / side * 2.0 - 1.0, 1.0 - across.y / side * 2.0, 0.5, 1.0);
    return out;
}

// … each fragment flips its column's bits beyond it: a column's bits are then the parity of her
// surface before each voxel (one before the box flips them all; one past it, none)
@fragment
fn fs_body_volume(fragment: BodyVolumeOut) {
    let column = vec2<u32>(fragment.clip.xy);
    if (any(column >= vec2<u32>(HAIR_SKY_SIDE))) {
        return;
    }
    let first = ceil(fragment.along - 0.5);
    if (first >= f32(HAIR_SKY_SIDE)) {
        return;
    }
    let flipped = select(0xFFFFFFFFu << u32(first), 0xFFFFFFFFu, first <= 0.0);
    atomicXor(&body_bits[fragment.slot * HAIR_SKY_SIDE * HAIR_SKY_SIDE + column.y * HAIR_SKY_SIDE + column.x], flipped);
}

// a `:cutout`, `:blend` or `:hair` surface casts only where its alpha (read at the texture's
// own size, not a mip level) reaches its cutoff
@fragment
fn fs_shadow(fragment: ShadowOut) {
    let base_texel = straight(textureSampleLevel(base_texture, texture_sampler, fragment.uv, 0.0), (draw.flags.y & 2u) != 0u);
    let alpha = select(1.0, base_texel.a, (draw.flags.y & 1u) != 0u) * draw.color.a;
    if ((surface_kind() == 2u || surface_kind() == 3u || surface_kind() == 4u || surface_kind() == 5u || surface_kind() == 6u) && alpha < draw.material.w) {
        discard;
    }
}

// ADR-827, the hair's opacity maps (deep opacity maps, Yuksel and Keyser 2008): a `:fibres`
// strand blocks only part of the light it crosses, so it is not in the depth maps at all (as a
// solid it stamped dark blotches on thin-hair skin; kept at random, Enderton et al. 2010, each
// kept stamp was still hard). First its nearest depth from the light, every fragment
// (`fs_hair_opacity_front`, alpha-tested as `fs_shadow`), then each fragment's density added into
// the slices behind that depth it lies before (`fs_hair_opacity`): `-ln(1 - :shadow-keep)` a
// fragment, so light through n of them is `(1 - keep)^n`, the share `:shadow-keep` always meant
@fragment
fn fs_hair_opacity_front(fragment: ShadowOut) {
    let base_texel = straight(textureSampleLevel(base_texture, texture_sampler, fragment.uv, 0.0), (draw.flags.y & 2u) != 0u);
    let alpha = select(1.0, base_texel.a, (draw.flags.y & 1u) != 0u) * draw.color.a;
    if (alpha < draw.material.w) {
        discard;
    }
}

@fragment
fn fs_hair_opacity(fragment: ShadowOut) -> @location(0) vec4<f32> {
    let base_texel = straight(textureSampleLevel(base_texture, texture_sampler, fragment.uv, 0.0), (draw.flags.y & 2u) != 0u);
    let alpha = select(1.0, base_texel.a, (draw.flags.y & 1u) != 0u) * draw.color.a;
    if (alpha < draw.material.w) {
        discard;
    }
    let view = scene.shadows[fragment.view];
    let perspective = view.map.w > 0.5;
    let nearest = textureLoad(hair_nearest, vec2<i32>(fragment.clip.xy), i32(fragment.view), 0);
    let beyond = view_distance(view, perspective, fragment.clip.z) - view_distance(view, perspective, nearest);
    // (a `:fibres` strand: each fragment one hair crossed on the mean, its ribbon as wide as the
    // strands it stands for and hitting a texel as often as a ray through it meets one of them;
    // each adds its hair's grey loss, ADR-952. Any other surface its `:shadow-keep`'s)
    var density = -log(1.0 - clamp(draw.clamp_info.w, 0.0, 0.99));
    if (surface_kind() == 5u) {
        density = loss_grey(fibre_loss());
    }
    return density * select(vec4<f32>(0.0), vec4<f32>(1.0), vec4<f32>(beyond) < HAIR_SLICES);
}
"#
);
