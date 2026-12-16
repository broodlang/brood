//! Unit tests of the GPU target's pure parts: quad culling, batching and the clip band,
//! the cursor and scroll geometry, the shaders' validation, the particle uniform, and the
//! swapchain's format and present-mode choice — all without a device.

use super::*;

const FW: f32 = 800.0;
const FH: f32 = 600.0;

#[test]
fn an_on_screen_quad_is_kept() {
    assert!(quad_visible(10.0, 10.0, 5.0, 5.0, FW, FH));
    // Partly off each edge still touches the viewport.
    assert!(quad_visible(-2.0, -2.0, 5.0, 5.0, FW, FH));
    assert!(quad_visible(798.0, 598.0, 5.0, 5.0, FW, FH));
}

#[test]
fn a_quad_entirely_outside_the_viewport_is_culled() {
    assert!(!quad_visible(-10.0, 10.0, 5.0, 5.0, FW, FH)); // left
    assert!(!quad_visible(10.0, -10.0, 5.0, 5.0, FW, FH)); // above
    assert!(!quad_visible(FW, 10.0, 5.0, 5.0, FW, FH)); // right
    assert!(!quad_visible(10.0, FH, 5.0, 5.0, FW, FH)); // below
    // A bitboard cell far past the window: the `Op::Cells` case the cull exists for.
    assert!(!quad_visible(1_000_000.0, 1_000_000.0, 8.0, 16.0, FW, FH));
}

#[test]
fn a_degenerate_quad_is_culled() {
    assert!(!quad_visible(10.0, 10.0, 0.0, 5.0, FW, FH));
    assert!(!quad_visible(10.0, 10.0, 5.0, 0.0, FW, FH));
    assert!(!quad_visible(10.0, 10.0, -5.0, 5.0, FW, FH));
}

#[test]
fn a_nan_coordinate_is_culled_not_buffered() {
    // Every comparison against NaN is false, so a positively-phrased test culls; a
    // negatively-phrased one (`!(x + w <= 0.0 || …)`) would have buffered the quad.
    assert!(!quad_visible(f32::NAN, 10.0, 5.0, 5.0, FW, FH));
    assert!(!quad_visible(10.0, f32::NAN, 5.0, 5.0, FW, FH));
    assert!(!quad_visible(10.0, 10.0, f32::NAN, 5.0, FW, FH));
    assert!(!quad_visible(10.0, 10.0, 5.0, f32::NAN, FW, FH));
}

#[test]
fn an_infinity_is_judged_by_where_it_puts_the_quad() {
    // A quad starting at -inf with finite width never reaches the viewport: culled.
    assert!(!quad_visible(f32::NEG_INFINITY, 10.0, 5.0, 5.0, FW, FH));
    // A quad starting at +inf is past the right edge: culled.
    assert!(!quad_visible(f32::INFINITY, 10.0, 5.0, 5.0, FW, FH));
    // An infinitely wide quad from an on-screen x covers the viewport: kept.
    assert!(quad_visible(10.0, 10.0, f32::INFINITY, 5.0, FW, FH));
}

#[test]
fn a_saturating_extent_does_not_wrap_into_view() {
    // `x + w` overflowing to +inf must not read as "on screen" from the left.
    assert!(!quad_visible(f32::MAX, 10.0, f32::MAX, 5.0, FW, FH));
}

#[test]
fn a_rotated_quad_is_judged_by_the_disc_it_sweeps() {
    let fb = FrameBuilder::new(FW, FH);
    // A 400-wide, 4-tall bar whose unrotated rect sits wholly below the viewport,
    // turned a quarter turn about its centre: it stands up through the bottom edge, so
    // it is kept …
    assert!(!fb.visible(100.0, FH + 10.0, 400.0, 4.0, 0.0));
    assert!(fb.visible(100.0, FH + 10.0, 400.0, 4.0, std::f32::consts::FRAC_PI_2));
    // … while a small quad far away stays culled whatever its angle.
    assert!(!fb.visible(FW + 500.0, 100.0, 4.0, 4.0, 1.0));
}

/// Parse and validate WGSL as wgpu would on a device with `capabilities` — the only
/// check a shader gets without a GPU, which CI has none of.
fn validate_wgsl(source: &str, capabilities: wgpu::naga::valid::Capabilities) {
    let module = wgpu::naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    wgpu::naga::valid::Validator::new(wgpu::naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn the_text_shaders_validate_the_lcd_one_only_with_dual_source_blending() {
    use wgpu::naga::valid::Capabilities;
    validate_wgsl(SHADER_SRC, Capabilities::default());
    validate_wgsl(&lcd_shader_source(), Capabilities::DUAL_SOURCE_BLENDING);
    // the LCD source asks for the feature: a device without it must not be handed it
    let without = wgpu::naga::front::wgsl::parse_str(&lcd_shader_source()).map(|module| {
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            Capabilities::default(),
        )
        .validate(&module)
        .is_ok()
    });
    assert!(!matches!(without, Ok(true)));
}

#[test]
fn the_casters_pyramid_shader_validates() {
    // ADR-837: the casters' depth halved level by level, apart from the mesh shader's group 0
    validate_wgsl(
        CASTER_PYRAMID_SRC,
        wgpu::naga::valid::Capabilities::default(),
    );
}

#[test]
fn the_gtao_shader_validates_and_the_mesh_shader_reads_its_grid_as_it_is_built() {
    // ADR-885: the horizon pass and its blur, apart from the mesh shader's group 0; the colour
    // pass halves the grid past the same side the passes do, reads it at binding 12, and the
    // passes' uniform is the size the shader's struct is
    use super::gtao::{GTAO_SRC, HALF_FROM, UNIFORM_BYTES, grid_side, uniform};
    validate_wgsl(GTAO_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(MESH_SRC.contains(&format!("const GTAO_HALF_FROM: i32 = {HALF_FROM};")));
    assert!(
        MESH_SRC.contains("@group(0) @binding(12) var<storage, read> gtao_visibility: array<f32>;")
    );
    assert_eq!(
        (grid_side(1024), grid_side(1025), grid_side(1920)),
        (1024, 513, 960)
    );
    let identity: [f32; 16] = std::array::from_fn(|index| if index % 5 == 0 { 1.0 } else { 0.0 });
    let bytes = uniform(&identity, 0.2, 1920, [0.25, 0.75]).expect("the identity's inverse");
    assert_eq!(bytes.len() as u64, UNIFORM_BYTES);
    let float = |at: usize| f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    assert_eq!(
        [float(32), float(33), float(34), float(35)],
        [0.2, 1920.0, 2.0, 960.0]
    );
    // (the frame's turns last, ADR-884: zeros in a frame not resolved over time)
    assert_eq!([float(36), float(37)], [0.25, 0.75]);
    assert!(
        uniform(&[0.0; 16], 0.2, 256, [0.0, 0.0]).is_none(),
        "no inverse: no pass"
    );
    // the multi-bounce is the ambient's alone, before the skin's scattered light is taken from it
    // (its irradiance alone since ADR-946: the skin's colour is laid on after the spread)
    let bounce = MESH_SRC
        .find("ambient_left = bounced_occlusion(occlusion, base);")
        .expect("the bounce by the surface's own colour");
    let scattered = MESH_SRC
        .find("scattering = ambient_irradiance;")
        .expect("the scattered light");
    assert!(bounce < scattered);
}

#[test]
fn the_depth_of_field_shader_validates_and_its_uniform_is_the_thin_lens() {
    // ADR-902: the passes validate; the uniform is the size the shader's struct is, its blur
    // scale the thin lens's (a 50 mm lens at f/2 on a full-frame sensor across a 1920-pixel
    // picture: a point at infinity focused at 2 m blurs to a radius of 1920 × 50 / 36 × 25 mm /
    // (4 × 2 m) ≈ 8.33 px · m⁻¹ … over 2 m), the focus one over its distance (−1: read at the
    // middle), and the fields half the picture, the tiles eight of their texels a side
    use super::depth_of_field::{
        DEPTH_OF_FIELD_SRC, MOST_RADIUS, TILE, half_size, tile_grid, uniform,
    };
    use crate::host::gui::mesh::{DepthOfField, Focus};
    validate_wgsl(
        DEPTH_OF_FIELD_SRC,
        wgpu::naga::valid::Capabilities::default(),
    );
    assert!(DEPTH_OF_FIELD_SRC.contains(&format!("const TILE: i32 = {TILE};")));
    // a camera at the origin looking along −z, 50 mm on 36 mm across: a focal scale of 50 / 18
    let scale = 50.0 / 18.0;
    let (near, far) = (0.1f32, 100.0f32);
    let mut view_proj = [0.0f32; 16];
    view_proj[0] = scale;
    view_proj[5] = scale;
    view_proj[10] = far / (near - far);
    view_proj[11] = -1.0;
    view_proj[14] = near * far / (near - far);
    let lens = DepthOfField {
        focus: Focus::Distance(2.0),
        aperture: 2.0,
        sensor: 36.0,
        blades: 6,
    };
    assert!((lens.focal_length(&view_proj) - 0.05).abs() < 1e-6);
    assert!((lens.aperture_diameter(&view_proj) - 0.025).abs() < 1e-6);
    let at_infinity = lens.blur_radius(&view_proj, 1920, 2.0, f32::INFINITY);
    assert!(
        (at_infinity - 1920.0 * scale * 0.025 / 8.0).abs() < 1e-3,
        "{at_infinity}"
    );
    assert!(lens.blur_radius(&view_proj, 1920, 2.0, 2.0).abs() < 1e-6);
    assert!(lens.blur_radius(&view_proj, 1920, 2.0, 1.0) < 0.0);
    // a point's focus is its distance along the axis
    let pointed = DepthOfField {
        focus: Focus::Point([0.5, 0.2, -3.0]),
        ..lens
    };
    assert!((pointed.focus_distance(&view_proj).expect("a distance") - 3.0).abs() < 1e-5);
    assert_eq!(DepthOfField::default().focus_distance(&view_proj), None);
    let bytes = uniform(&lens, &view_proj, (1920, 1080), 1920).expect("an inverse");
    assert_eq!(bytes.len(), (16 + 12) * 4);
    let float = |at: usize| f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    assert!((float(16) - lens.blur_scale(&view_proj, 1920)).abs() < 1e-4);
    assert_eq!([float(17), float(18), float(19)], [0.5, MOST_RADIUS, 6.0]);
    assert_eq!([float(20), float(21), float(22)], [1920.0, 1080.0, 1920.0]);
    assert_eq!(
        [float(24), float(25), float(26), float(27)],
        [960.0, 540.0, 120.0, 68.0]
    );
    let auto =
        uniform(&DepthOfField::default(), &view_proj, (1920, 1080), 1920).expect("an inverse");
    assert_eq!(
        f32::from_le_bytes(auto[68..72].try_into().expect("four")),
        -1.0
    );
    assert_eq!((half_size((5, 3)), tile_grid((33, 17))), ((3, 2), (3, 2)));
    assert!(uniform(&lens, &[0.0; 16], (64, 64), 64).is_none());
}

#[test]
fn the_motion_blur_shader_validates_and_its_uniform_is_the_shutter_and_the_tiles() {
    // ADR-903: the passes validate with the tile given; the uniform is the picture's size and the
    // drawn picture's (its motion's), the shutter's share, the longest half streak (the tile:
    // McGuire's K, so the 3 × 3 tiles round a pixel hold every streak that reaches it) and the
    // tiles across and down
    use super::motion_blur::{MOST_HALF, TILE, motion_blur_source, tile_grid, uniform};
    use crate::host::gui::mesh::MotionBlur;
    let source = motion_blur_source();
    validate_wgsl(&source, wgpu::naga::valid::Capabilities::default());
    assert!(source.contains(&format!("const TILE: i32 = {TILE};")));
    assert_eq!(MOST_HALF, TILE as f32);
    let bytes = uniform(&MotionBlur { shutter: 0.5 }, (1920, 1080), (960, 540));
    assert_eq!(bytes.len(), 8 * 4);
    let float = |at: usize| f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    assert_eq!(
        (0..8).map(float).collect::<Vec<f32>>(),
        [1920.0, 1080.0, 960.0, 540.0, 0.5, MOST_HALF, 60.0, 34.0]
    );
    assert_eq!(tile_grid((33, 32)), (2, 1));
    assert_eq!(MotionBlur::default().shutter, 0.5);
}

#[test]
fn the_auto_exposure_shader_validates_and_its_uniform_and_state_are_the_finish_passs() {
    // ADR-905: the histogram and the adaptation validate with the bins given; the uniform is the
    // light's exposure, the time step, the snap, the compensation, the limits, the shares and the
    // rates in that order; the finish pass reads the gain from the state's second float at its
    // binding 9
    use super::auto_exposure::{
        BINS, LEVEL_HIGH, LEVEL_LOW, STATE_BYTES, UNIFORM_BYTES, auto_exposure_source,
        uniform_bytes,
    };
    use crate::host::gui::mesh::AutoExposure;
    let source = auto_exposure_source();
    validate_wgsl(&source, wgpu::naga::valid::Capabilities::default());
    assert!(source.contains(&format!("const BINS: u32 = {BINS}u;")));
    assert!(source.contains(&format!("const LEVEL_LOW: f32 = {LEVEL_LOW:?};")));
    assert!(source.contains(&format!("const LEVEL_HIGH: f32 = {LEVEL_HIGH:?};")));
    assert!(source.contains("var<storage, read_write> state: array<f32, 4>;"));
    assert_eq!(STATE_BYTES, 16);
    let bytes = uniform_bytes(&AutoExposure::default(), 0.5, 1.0 / 30.0, true);
    assert_eq!(bytes.len() as u64, UNIFORM_BYTES);
    let float = |at: usize| f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    assert_eq!(
        (0..12).map(float).collect::<Vec<f32>>(),
        [
            0.5,
            1.0 / 30.0,
            1.0,
            0.0,
            -10.0,
            20.0,
            0.1,
            0.9,
            3.0,
            1.0,
            0.0,
            0.0
        ]
    );
    let finishing = super::finish::finish_source();
    assert!(finishing.contains("@group(0) @binding(9) var<storage, read> adapted: array<f32, 4>;"));
    assert!(finishing.contains("let gain = adapted[1];"));
}

#[test]
fn the_finish_passs_lens_and_film_validate_and_its_uniform_ends_in_them() {
    // ADR-906: the finish pass (multisampled and one sample a pixel) validates with the grain,
    // the chromatic aberration, the vignette and the flare in it; its uniform is the local
    // exposure's settings, the flags, then `lens_words`: grain intensity, response, size,
    // aberration; vignette, flare intensity, ghosts, halo; the frame's number, held under 2²⁴
    use super::finish::{FINISH_UNIFORM_BYTES, lens_words, resolved_finish_source, uniform_bytes};
    use crate::host::gui::mesh::{ChromaticAberration, FilmGrain, LensFlare, Scene, Vignette};
    let capabilities = wgpu::naga::valid::Capabilities::default();
    validate_wgsl(&finish::finish_source(), capabilities);
    validate_wgsl(&resolved_finish_source(), capabilities);
    for wanted in [
        "grain_aberration: vec4<f32>,",
        "vignette_flare: vec4<f32>,",
        "frame: vec4<f32>,",
    ] {
        assert!(finish::finish_source().contains(wanted), "lacks `{wanted}`");
    }
    let scene = Scene {
        film_grain: Some(FilmGrain {
            intensity: 0.1,
            response: 0.5,
            size: 2.0,
        }),
        chromatic_aberration: Some(ChromaticAberration { intensity: 3.0 }),
        vignette: Some(Vignette { intensity: 0.7 }),
        lens_flare: Some(LensFlare {
            intensity: 0.4,
            ghosts: 6,
            halo: 0.25,
        }),
        tone: crate::host::gui::mesh::Tone::PbrNeutral,
        ..super::scenes::bare_scene()
    };
    let words = lens_words(&scene, (1 << 24) + 5);
    assert_eq!(
        words,
        [0.1, 0.5, 2.0, 3.0, 0.7, 0.4, 6.0, 0.25, 5.0, 2.0, 0.0, 0.0]
    );
    let bare = lens_words(&super::scenes::bare_scene(), 9);
    assert_eq!(
        bare,
        [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 9.0, 0.0, 0.0, 0.0]
    );
    let bytes = uniform_bytes([1.0; 4], [2.0; 4], words);
    assert_eq!(bytes.len() as u64, FINISH_UNIFORM_BYTES);
    assert_eq!(&bytes[32..36], &0.1f32.to_le_bytes());
    assert_eq!(&bytes[64..68], &5.0f32.to_le_bytes());
}

#[test]
fn the_ssr_shader_validates_and_the_mesh_shader_reads_its_light_as_it_is_kept() {
    // ADR-897: the copy of the seen light and its halvings, apart from the mesh shader's group 0;
    // the colour pass reads the kept light at binding 15, two words a texel, level after level
    // each half the one before as the passes lay them, and `SceneU` carries the last frame's
    // camera and the key only with the camera's depth view and a frame kept
    use super::ssr::{History, MAX_LEVELS, SCENE_WORDS, SSR_SRC, level_sizes, levels, light_bytes};
    use crate::host::gui::mesh::Ssr;
    validate_wgsl(SSR_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(
        MESH_SRC.contains("@group(0) @binding(15) var<storage, read> ssr_light: array<vec2<u32>>;")
    );
    assert!(MESH_SRC.contains("size = max(size / 2u, vec2<u32>(1u));"));
    assert!(SSR_SRC.contains("size = max(size / 2u, vec2<u32>(1u));"));
    assert_eq!(levels((1920, 1080)), MAX_LEVELS);
    assert_eq!(levels((64, 64)), 7);
    assert_eq!(levels((5, 300)), 3);
    assert_eq!(levels((1, 1)), 1);
    assert_eq!(
        level_sizes((10, 3)),
        vec![(10, 3), (5, 1)],
        "halved, floored, never below one"
    );
    assert_eq!(light_bytes((10, 3)), (30 + 5) * 8);
    let ssr = Some(Ssr::default());
    let history = History {
        view_proj: std::array::from_fn(|index| index as f32),
        size: (640, 360),
        levels: 7,
    };
    let held = super::ssr::scene_words(ssr, true, Some(history));
    assert_eq!(held.len(), SCENE_WORDS);
    let float = |words: &[u32], at: usize| f32::from_bits(words[at]);
    assert_eq!(float(&held, 5), 5.0, "the last frame's camera first");
    assert_eq!(
        [
            float(&held, 16),
            float(&held, 17),
            float(&held, 18),
            float(&held, 19)
        ],
        [0.4, 4.0, 32.0, 1.0]
    );
    assert_eq!(held[20..24], [640, 360, 7, 0]);
    // the first frame: the key, nothing held (w 0, no march); without the view or the key: zeros
    let first = super::ssr::scene_words(ssr, true, None);
    assert_eq!([float(&first, 17), float(&first, 19)], [4.0, 0.0]);
    assert!(
        super::ssr::scene_words(ssr, false, Some(history))
            .iter()
            .all(|word| *word == 0)
    );
    assert!(
        super::ssr::scene_words(None, true, Some(history))
            .iter()
            .all(|word| *word == 0)
    );
    // the scene's reflection blends the screen's light into the environment's read, under the
    // same Fresnel and occlusion, never added beside it
    let mixed = MESH_SRC
        .find("reflected_light = mix(reflected_light, colour,")
        .expect("the screen's light mixed in");
    let added = MESH_SRC
        .find("out = out + reflected_light * surrounding;")
        .expect("the reflection added once");
    assert!(mixed < added);
}

#[test]
fn the_ssgi_shader_validates_and_the_mesh_shader_reads_its_grid_as_it_is_built() {
    // ADR-898: the gather and its blur, apart from the mesh shader's group 0; the colour pass
    // reads the grid at binding 16 at the scale the passes build it, the passes' uniform is the
    // size the shader's struct is, the grid is made open, and `SceneU` turns the read on only
    // with the camera's depth view and a last frame's light kept
    use super::ssgi::{
        GRID_SCALE, OPEN_TEXEL, SCENE_WORDS, SSGI_SRC, THICKNESS, UNIFORM_BYTES, grid_side,
        scene_words, uniform,
    };
    use crate::host::gui::mesh::Ssgi;
    validate_wgsl(SSGI_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(
        MESH_SRC
            .contains("@group(0) @binding(16) var<storage, read> ssgi_light: array<vec2<u32>>;")
    );
    assert!(MESH_SRC.contains(&format!("const SSGI_GRID_SCALE: i32 = {GRID_SCALE};")));
    assert!(SSGI_SRC.contains(&format!("const GRID_SCALE: i32 = {GRID_SCALE};")));
    assert_eq!(
        (grid_side(256), grid_side(257), grid_side(1920)),
        (128, 129, 960)
    );
    // (the half floats 0 0 0 1, as the passes' `packed` writes them: 1.0 is the half 0x3c00)
    assert_eq!(
        u32::from_le_bytes(OPEN_TEXEL[4..8].try_into().expect("four")),
        0x3c00 << 16
    );
    let identity: [f32; 16] = std::array::from_fn(|index| if index % 5 == 0 { 1.0 } else { 0.0 });
    let held = super::ssr::History {
        view_proj: std::array::from_fn(|index| index as f32),
        size: (640, 360),
        levels: 7,
    };
    let bytes = uniform(&identity, 1.0, 512, &held, [0.25, 0.75]).expect("the identity's inverse");
    assert_eq!(bytes.len() as u64, UNIFORM_BYTES);
    let float = |at: usize| f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    let word = |at: usize| u32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"));
    assert_eq!(float(32 + 5), 5.0, "the kept light's camera third");
    assert_eq!(
        [float(48), float(49), float(50), float(51)],
        [1.0, 512.0, 256.0, THICKNESS]
    );
    assert_eq!([float(52), float(53)], [0.25, 0.75]);
    assert_eq!([word(56), word(57), word(58)], [640, 360, 7]);
    assert!(uniform(&[0.0; 16], 1.0, 256, &held, [0.0, 0.0]).is_none());
    let ssgi = Some(Ssgi {
        radius: 1.0,
        strength: 0.75,
    });
    let on = scene_words(ssgi, true, true);
    assert_eq!(on.len(), SCENE_WORDS);
    assert_eq!([f32::from_bits(on[0]), f32::from_bits(on[1])], [0.75, 1.0]);
    for off in [
        scene_words(ssgi, true, false),
        scene_words(ssgi, false, true),
        scene_words(None, true, true),
    ] {
        assert!(off.iter().all(|word| *word == 0));
    }
    // the light found is added to the ambient's diffuse before the skin's scattered light is
    // taken from it, and its occlusion replaces the screen-space one there, never multiplies it
    // (`lit_base` is the surface's own colour, a fibre's its melanins' since ADR-914)
    let replaced = MESH_SRC
        .find("ambient_left = mapped * open;")
        .expect("the ambient left by the gather's own occlusion");
    let added = MESH_SRC
        .find("let ambient_irradiance = diffuse_ambient(here, diffuse_normal) * ambient_left + screen_bounce;")
        .expect("the light found added to the ambient's");
    let scattered = MESH_SRC
        .find("scattering = ambient_irradiance;")
        .expect("the scattered light");
    assert!(replaced < added && added < scattered);
}

#[test]
fn the_fog_shaders_validate_and_the_colour_pass_reads_the_grid_as_it_is_built() {
    // ADR-900: the integration apart from the mesh shader, the light pass in it; both read the
    // same uniform, the size `fog::uniform` packs; the colour pass reads the grid at binding 17;
    // the grid's slices run from the eye to the far depth by one ratio; `SceneU` carries it only
    // with the key, and every way a fragment is drawn goes through the fog
    use super::fog::{
        FogGrid, HISTORY_WEIGHT, NEAR, SCENE_WORDS, SLICES, UNIFORM_BYTES, jitter, plan,
        scene_words, uniform,
    };
    use super::shaders::FOG_SRC;
    use crate::host::gui::mesh::Fog;
    validate_wgsl(FOG_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(MESH_SRC.contains("fn cs_fog_light("));
    assert!(
        MESH_SRC
            .contains("@group(0) @binding(17) var<storage, read> fog_volume: array<vec4<f32>>;")
    );
    // (the one struct, from the one macro, in both modules)
    let struct_of = |source: &str| {
        let start = source.find("struct FogU {").expect("FogU");
        source[start..start + source[start..].find("};").expect("its end")].to_string()
    };
    assert_eq!(struct_of(FOG_SRC), struct_of(MESH_SRC));
    let module = wgpu::naga::front::wgsl::parse_str(FOG_SRC).expect("parses");
    let fog_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("FogU"))
        .map(|(handle, _)| handle)
        .expect("FogU");
    let mut layouter = wgpu::naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).expect("lays out");
    assert_eq!(u64::from(layouter[fog_type].size), UNIFORM_BYTES);
    // a camera 1.6 m up looking along −z, 90° across, a 256 × 128 picture, its draws 12 m deep
    let mut scene = scenes::bare_scene();
    scene.w = 256.0;
    scene.h = 128.0;
    scene.eye = [0.0, 1.6, 0.0];
    let focal = 1.0f32;
    let (near, far) = (0.05f32, 100.0f32);
    scene.view_proj = [
        focal / 2.0,
        0.0,
        0.0,
        0.0,
        0.0,
        focal,
        0.0,
        0.0,
        0.0,
        0.0,
        far / (near - far),
        -1.0,
        0.0,
        -1.6 * focal,
        near * far / (near - far),
        0.0,
    ];
    assert_eq!(plan(&scene, None), None, "no grid without the key");
    scene.fog = Some(Fog::default());
    let grid = plan(&scene, Some([[-3.0, 0.0, -12.0], [3.0, 3.0, 0.0]])).expect("a grid");
    assert_eq!((grid.columns, grid.rows, grid.slices), (32, 16, SLICES));
    assert!(
        grid.forward[..3]
            .iter()
            .zip([0.0, 0.0, -1.0])
            .all(|(one, other)| (one - other).abs() < 1e-5),
        "{:?}",
        grid.forward
    );
    assert!(grid.forward[3].abs() < 1e-5, "depths from the eye");
    assert!((grid.depths[2] - 12.0).abs() < 1e-3, "{:?}", grid.depths);
    assert_eq!(grid.depths[1], NEAR);
    assert!((grid.depths[3] - (12.0f32 / NEAR).ln()).abs() < 1e-5);
    // (the first slice's far depth one step of the ratio past NEAR, the last's the far depth)
    let depth_of = |place: f32| {
        if place <= 1.0 {
            place * grid.depths[0]
        } else {
            grid.depths[1] * (place / SLICES as f32 * grid.depths[3]).exp()
        }
    };
    assert!((depth_of(1.0) - grid.depths[0]).abs() < 1e-6);
    assert!((depth_of(SLICES as f32) - 12.0).abs() < 1e-3);
    // a long picture's grid held to its most columns; far held to its range
    scene.w = 4000.0;
    let wide = plan(&scene, Some([[-3.0, 0.0, -900.0], [3.0, 3.0, 0.0]])).expect("a grid");
    assert_eq!(wide.columns, super::fog::MOST_COLUMNS);
    assert_eq!(wide.depths[2], super::fog::FARTHEST);
    // `SceneU`: the way, the grid's size and 1, its depths; zeros without
    let words = scene_words(Some(&grid));
    assert_eq!(words.len(), SCENE_WORDS);
    assert_eq!(words[4..8], [32, 16, SLICES, 1]);
    assert_eq!(f32::from_bits(words[10]), grid.depths[2]);
    assert!(scene_words(None).iter().all(|word| *word == 0));
    // the passes' uniform: the medium after the depths, the jitter and the history's weight, and
    // last frame's grid only with one
    let fog = Fog {
        density: 0.25,
        albedo: [0.5, 0.6, 0.7],
        anisotropy: 0.3,
        height: 2.0,
        falloff: 0.5,
        emission: [1.0, 2.0, 3.0],
    };
    let float = |bytes: &[u8], at: usize| {
        f32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"))
    };
    let word = |bytes: &[u8], at: usize| {
        u32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"))
    };
    let alone = uniform(fog, &grid, jitter(None), None);
    assert_eq!(alone.len() as u64, UNIFORM_BYTES);
    assert_eq!(
        [
            word(&alone, 20),
            word(&alone, 21),
            word(&alone, 22),
            word(&alone, 23)
        ],
        [32, 16, SLICES, 0]
    );
    assert_eq!(
        (28..40).map(|at| float(&alone, at)).collect::<Vec<_>>(),
        [0.25, 0.3, 2.0, 0.5, 0.5, 0.6, 0.7, 0.0, 1.0, 2.0, 3.0, 0.0]
    );
    assert_eq!(
        (40..44).map(|at| float(&alone, at)).collect::<Vec<_>>(),
        [0.5, 0.5, 0.5, 1.0]
    );
    assert!((44..68).all(|at| float(&alone, at) == 0.0));
    let before = FogGrid {
        view_proj: [3.0; 16],
        ..grid
    };
    let kept = uniform(fog, &grid, jitter(Some([0.25, 0.5])), Some(&before));
    assert_eq!(word(&kept, 23), 1);
    assert_eq!(
        (40..44).map(|at| float(&kept, at)).collect::<Vec<_>>(),
        [0.5, 0.75, 0.25, HISTORY_WEIGHT]
    );
    assert_eq!(float(&kept, 44), 3.0, "last frame's camera");
    // every way a fragment is drawn goes through the fog: a lit surface (a hair, a fibre, a
    // pane), an unlit one, the skin's scattered light, the environment's backdrop
    assert_eq!(
        MESH_SRC.matches("fog_before_point(fragment.world)").count(),
        2
    );
    assert!(MESH_SRC.contains("    fog_through = air.a;\n    lit = fogged(lit, air);"));
    assert!(
        MESH_SRC.contains(
            "exposed(diffuse_alone * alpha + reflected) * air.a + exposed(air.rgb) * alpha"
        )
    );
    assert!(MESH_SRC.contains("exposed(scattering) * fog_through"));
    assert!(MESH_SRC.contains("fogged(light, fog_before(pixel / scene.picture.xy, 1e30))"));
    // (the fog read before a see-through draw is mixed toward what lies behind it, which is
    // fogged already)
    let fogged = MESH_SRC
        .find("    lit = fogged(lit, air);")
        .expect("the fog");
    let mixed = MESH_SRC
        .find("lit = mix(lit, behind, see_through);")
        .expect("the mix");
    assert!(fogged < mixed);
}

#[test]
fn the_area_lights_fit_is_the_papers_and_the_mesh_shader_reads_it_as_it_is_laid_out() {
    // ADR-896: the colour pass reads the fit at binding 14, 64 entries a side, the two tables one
    // after the other, the roughness across; every emitter it reflects and every shaped light's
    // diffuse go through the fit's polygon integral, and ADR-795's box lobe is gone from the GPU
    use super::area_lights::{SIDE, TABLE, TABLE_BYTES, entry};
    assert!(
        MESH_SRC.contains("@group(0) @binding(14) var<storage, read> ltc_table: array<vec4<f32>>;")
    );
    assert!(MESH_SRC.contains(&format!("const LTC_SIDE: u32 = {SIDE}u;")));
    assert_eq!(TABLE.len() as u64, TABLE_BYTES);
    // (the authors' numbers, as `fit/results/ltc.js` prints them: the smoothest lobe head on is a
    // cosine squashed flat; the roughest head on the cosine itself, scaled; the magnitude of the
    // roughest lobe head on and its Fresnel share at roughness ½ grazing)
    assert_eq!(entry(0, 0, 0), [1.0, 0.0, 0.0, 2e-05]);
    assert_eq!(entry(0, SIDE - 1, 0)[..3], [1.0, 0.0, 0.0]);
    assert_eq!(entry(1, SIDE - 1, 0)[0], 0.306974);
    assert_eq!(entry(1, 32, SIDE - 1)[..2], [0.932982, 0.186807]);
    assert_eq!(entry(0, 32, 40), [0.463726, -0.216704, 0.553422, 0.241616]);
    assert!(!MESH_SRC.contains("emitter_coverage("));
    assert!(MESH_SRC.contains(
        "var covered = ltc_integral(emitter_polygon(emitter, world), world, across, beside, normal, inverse);"
    ));
    assert!(MESH_SRC.contains(
        "area = area_light(slot, to_light, world, diffuse_normal, needs_way, spread_out);"
    ));
}

#[test]
fn the_environment_shader_validates_and_the_mesh_shader_reads_its_buffer_as_it_is_built() {
    // ADR-892: the chain, prefilter and projection passes, apart from the mesh shader's group 0;
    // the colour pass reads the buffer at binding 13 with the passes' level count, header and
    // narrowest level, and every reflection of the surroundings goes through `ambient_radiance`,
    // which reads the environment at the lobe's roughness
    use super::environment::{
        ENVIRONMENT_SRC, HEADER_FLOATS, LEVELS, NARROWEST_LEVEL, chain_levels, level_width,
        prefiltered_floats, projected_level,
    };
    validate_wgsl(ENVIRONMENT_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(
        MESH_SRC.contains("@group(0) @binding(13) var<storage, read> environment_map: array<f32>;")
    );
    for (source, prefix) in [(ENVIRONMENT_SRC, ""), (MESH_SRC, "ENVIRONMENT_")] {
        assert!(source.contains(&format!("const {prefix}LEVELS: u32 = {LEVELS}u;")));
        assert!(source.contains(&format!(
            "const {}: u32 = {HEADER_FLOATS}u;",
            if prefix.is_empty() {
                "HEADER_FLOATS"
            } else {
                "ENVIRONMENT_HEADER"
            }
        )));
        assert!(source.contains(&format!(
            "const {}: u32 = {NARROWEST_LEVEL}u;",
            if prefix.is_empty() {
                "NARROWEST_LEVEL"
            } else {
                "ENVIRONMENT_NARROWEST"
            }
        )));
    }
    // a 2048 map's levels halve to 64, a 16's stay 16; its chain runs to 4 × 2 and is projected
    // from its level 64 wide
    assert_eq!(
        (0..LEVELS)
            .map(|level| level_width(2048, level))
            .collect::<Vec<_>>(),
        [2048, 1024, 512, 256, 128, 64]
    );
    assert_eq!(level_width(16, 5), 16);
    assert_eq!((chain_levels(2048), chain_levels(16)), (10, 3));
    assert_eq!(
        (
            projected_level(2048),
            projected_level(64),
            projected_level(16)
        ),
        (5, 0, 0)
    );
    assert_eq!(prefiltered_floats(16), 36 + 6 * 16 * 8 * 3);
    // every reflection reads it, and only through the ambient the fragment stands in, so the
    // probes still stand in for it inside their reach
    assert_eq!(MESH_SRC.matches("ambient_radiance(here, ").count(), 1);
    assert!(MESH_SRC.contains(
        "var reflected_light = ambient_radiance(here, reflected, lobe, roughness, reflection_turn) * reflection_open;"
    ));
    // (the screen's own light, ADR-897, may stand in for it; either goes out by the same terms)
    assert!(MESH_SRC.contains("out = out + reflected_light * surrounding;"));
    assert!(MESH_SRC.contains(
        "    if (here.environment) {
        return environment_radiance(direction, footprint_roughness(roughness, turn));"
    ));
    assert!(MESH_SRC.contains("    // (inside the probes' reach they stand in for the environment too, its reflections as well)
    out.environment = false;"));
    assert!(MESH_SRC.contains("return sh_irradiance(here.sh, environment_way(normal));"));
    // the uniform: its intensity, the turn's cosine and sine, 1; its size. Zeros without
    // (the backdrop's twenty words follow them, ADR-893)
    let mut scene = scenes::bare_scene();
    let none = scenes::scene_words_for_tests(&scene, None);
    // (counted back from the screen reflections' 24 words, ADR-897, the screen-space global
    // illumination's four, ADR-898, the fog's twelve, ADR-900, and the hair's thinning a shadow
    // view that end the uniform, ADR-963: 1 for a view not given)
    let hair_words = crate::host::gui::mesh::MAX_SHADOW_VIEWS;
    let ssr_words = 24 + super::ssgi::SCENE_WORDS + super::fog::SCENE_WORDS + hair_words;
    assert!(
        none[none.len() - ssr_words - 28..none.len() - hair_words]
            .iter()
            .all(|word| *word == 0)
    );
    assert!(
        none[none.len() - hair_words..]
            .iter()
            .all(|word| f32::from_bits(*word) == 1.0)
    );
    scene.environment = Some(crate::host::gui::mesh::Environment {
        width: 16,
        height: 8,
        radiance: std::sync::Arc::from(vec![0.0f32; 16 * 8 * 3]),
        digest: [0; 32],
        intensity: 2.0,
        rotation: std::f32::consts::FRAC_PI_2,
        background: None,
    });
    let words = scenes::scene_words_for_tests(&scene, None);
    let tail = &words[words.len() - ssr_words - 28..words.len() - ssr_words - 20];
    let floats: Vec<f32> = tail[..4].iter().map(|word| f32::from_bits(*word)).collect();
    assert_eq!(floats[0], 2.0);
    assert!(floats[1].abs() < 1e-6 && (floats[2] - 1.0).abs() < 1e-6);
    assert_eq!(floats[3], 1.0);
    assert_eq!(tail[4..], [16, 8, 0, 0]);
    // ADR-893: drawn where nothing is, the camera's inverse (unjittered at round 0) and the
    // roughness, 1; not drawn, or a camera with no inverse, zeros
    assert!(
        words[words.len() - ssr_words - 20..words.len() - ssr_words]
            .iter()
            .all(|word| *word == 0)
    );
    if let Some(environment) = scene.environment.as_mut() {
        environment.background = Some(0.4);
    }
    let camera = [
        2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, -1.0, -1.0, 0.0, 0.0, -0.2, 0.0,
    ];
    let singular = scenes::scene_words_for_tests(&scene, None);
    assert!(
        singular[singular.len() - ssr_words - 20..singular.len() - ssr_words]
            .iter()
            .all(|word| *word == 0)
    );
    assert!(!super::environment::draws_backdrop(&scene));
    scene.view_proj = camera;
    assert!(super::environment::draws_backdrop(&scene));
    let drawn = scenes::scene_words_for_tests(&scene, None);
    let backdrop: Vec<f32> = drawn[drawn.len() - ssr_words - 20..drawn.len() - ssr_words]
        .iter()
        .map(|word| f32::from_bits(*word))
        .collect();
    let inverse = super::subsurface::inverse(&camera).expect("an inverse");
    assert_eq!(backdrop[..16], inverse);
    assert_eq!(backdrop[16..], [0.4, 1.0, 0.0, 0.0]);
    // drawn by its own pass, before the colour pass, which then loads it
    assert!(
        MESH_SRC.contains("out.near = scene.environment_unproject * vec4<f32>(corner, 0.0, 1.0);")
    );
    // (seen through the fog's whole grid, ADR-900: as it was without `:fog`)
    assert!(
        MESH_SRC.contains(
            "let light = exposed(environment_radiance(way, scene.environment_backdrop.x));"
        )
    );
    assert!(MESH_SRC.contains(
        "return vec4<f32>(fogged(light, fog_before(pixel / scene.picture.xy, 1e30)), 1.0);"
    ));
}

#[test]
fn the_cascades_are_picked_in_the_shader_as_the_plan_fits_them() {
    // ADR-899: the margin and the band the plan fits each cascade's map to are the ones the
    // shader picks and blends by, and every reader of a light's map goes through the pick
    use crate::host::gui::mesh::{CASCADE_BAND, CASCADE_MARGIN_TEXELS};
    assert!(MESH_SRC.contains(&format!(
        "const CASCADE_MARGIN: f32 = {CASCADE_MARGIN_TEXELS:.1};"
    )));
    assert!(MESH_SRC.contains(&format!("const CASCADE_BAND: f32 = {CASCADE_BAND:.1};")));
    assert!(MESH_SRC.contains("return cascade_pick(light, world).view;"));
    assert!(MESH_SRC.contains("let pick = cascade_pick(light, world);"));
    // (no reader finds a light's view by its first one and a cube's face alone any more)
    assert_eq!(
        MESH_SRC
            .matches("cube_face(world - light.position.xyz)")
            .count(),
        1
    );
}

#[test]
fn the_hairs_pyramid_shader_validates_and_the_mesh_shader_reads_it_as_it_is_built() {
    // ADR-879: the hair's opacity maps prefiltered level by level, apart from the mesh shader's
    // group 0; the mesh shader reads the pyramid's levels and the same steps behind the nearest
    // hair, in place of the maps themselves
    validate_wgsl(HAIR_PYRAMID_SRC, wgpu::naga::valid::Capabilities::default());
    assert!(MESH_SRC.contains(&format!(
        "const HAIR_PYRAMID_LEVELS: i32 = {};",
        scenes::HAIR_PYRAMID_LEVELS
    )));
    // ADR-927: the maps' side the shader measures texels by is the one they are made at
    assert!(MESH_SRC.contains(&format!(
        "const HAIR_OPACITY_SIDE: f32 = {}.0;",
        scenes::HAIR_OPACITY_SIDE
    )));
    let slices = "const HAIR_SLICES: vec4<f32> = vec4<f32>(0.005, 0.02, 0.07, 0.25);";
    assert!(HAIR_PYRAMID_SRC.contains(slices) && MESH_SRC.contains(slices));
    // the colour pass loads the pyramid alone: the maps' sums are not bound to it, and the
    // nearest depth is read only by the pass that renders the sums
    assert!(MESH_SRC.contains("@group(0) @binding(8) var hair_pyramid: texture_2d_array<f32>;"));
    assert!(!MESH_SRC.contains("hair_opacity,"));
    assert_eq!(MESH_SRC.matches("textureLoad(hair_nearest,").count(), 1);
}

#[test]
fn the_local_exposure_and_bloom_shaders_validate_and_the_finish_pass_reads_the_grid_as_it_is_built()
{
    // ADR-857, ADR-860: the grid's passes, the bloom's and the finish pass validate; the finish
    // pass slices the grid with the same numbers the passes build it with (its size, its levels),
    // and holds still at middle grey; the mesh shader no longer reads it
    use super::local_exposure::{
        GRID_DEPTH, GRID_HEIGHT, GRID_WIDTH, LEVEL_HIGH, LEVEL_LOW, local_exposure_source,
    };
    let capabilities = wgpu::naga::valid::Capabilities::default();
    validate_wgsl(&local_exposure_source(), capabilities);
    validate_wgsl(bloom::BLOOM_SRC, capabilities);
    let finishing = finish::finish_source();
    validate_wgsl(&finishing, capabilities);
    for wanted in [
        format!("const GRID: vec3<u32> = vec3<u32>({GRID_WIDTH}u, {GRID_HEIGHT}u, {GRID_DEPTH}u);"),
        format!("const LEVEL_LOW: f32 = {LEVEL_LOW:?};"),
        format!("const LEVEL_HIGH: f32 = {LEVEL_HIGH:?};"),
        format!("const MIDDLE_LEVEL: f32 = {:?};", 0.18f32.log2()),
        "surface = surface * local_gain(uv, surface, adapted_level);".to_string(),
    ] {
        assert!(
            finishing.contains(&wanted),
            "the finish pass lacks `{wanted}`"
        );
    }
    assert!(local_exposure_source().contains(&format!("const LEVEL_LOW: f32 = {LEVEL_LOW:?};")));
    assert!(!MESH_SRC.contains("local_grid"));
}

#[test]
fn the_casters_pyramid_texels_read_cover_the_whole_reach() {
    // ADR-837's early exit cannot miss a caster: for a point at `at` (level 0 texels) and a reach
    // `reach` texels, the 3×3 texels the shader reads, at the level it picks, hold the whole disc
    // of the reach round the point (as `caster_within_reach` picks them)
    let picked = |at: f32, reach: f32| -> (f32, f32) {
        let level = reach.log2().ceil().max(0.0);
        let span = 2f32.powf(level);
        let corner = (at / span).floor() - 1.0;
        (corner * span, (corner + 3.0) * span)
    };
    for reach_tenths in 10..400 {
        let reach = reach_tenths as f32 * 0.1;
        for at_tenths in 0..2000 {
            let at = at_tenths as f32 * 0.37;
            let (low, high) = picked(at, reach);
            assert!(
                low <= at - reach && at + reach <= high,
                "at {at} reach {reach}: {low}..{high}"
            );
        }
    }
    assert!(MESH_SRC.contains("if (!caster_within_reach(u32(scene.occlusion.w), world, reach)) {"));
}

/// ADR-876: a device without the slot a skin's flush map takes has the mesh shader with neither
/// its binding nor its read, and that source is whole WGSL too.
#[test]
fn the_mesh_shader_without_the_flush_slot_validates() {
    assert_eq!(MESH_SRC.matches(FLUSH_BINDING).count(), 1);
    assert_eq!(MESH_SRC.matches(FLUSH_READ).count(), 1);
    let without = mesh_source(false, true, true, false);
    assert!(!without.contains("flush_map"));
    validate_wgsl(&without, wgpu::naga::valid::Capabilities::default());
    assert_eq!(mesh_source(true, true, true, false), MESH_SRC);
}

/// ADR-929: a device without the slot the shadow maps' ranges take has the mesh shader with
/// neither their binding nor their read, and that source is whole WGSL too; the ranges' own
/// shader validates.
// ADR-930: a skin's soft shadows reach the shader as one word of the uniform, its taps, negative
// when its terminator's shadow is looked up again; the shader filters a skin's soft shadows with
// that many taps and every other surface's with 32
#[test]
fn a_skins_soft_shadow_settings_are_one_word_of_the_uniform() {
    use crate::host::gui::mesh::SkinShadows;
    let mut scene = scenes::bare_scene();
    let default = scenes::scene_words_for_tests(&scene, None);
    scene.skin_shadows = SkinShadows {
        taps: 32,
        lifted: false,
    };
    let given = scenes::scene_words_for_tests(&scene, None);
    assert_eq!(default.len(), given.len());
    let differing: Vec<(f32, f32)> = default
        .iter()
        .zip(&given)
        .filter(|(before, after)| before != after)
        .map(|(before, after)| (f32::from_bits(*before), f32::from_bits(*after)))
        .collect();
    assert_eq!(differing, [(16.0, -32.0)]);
    assert!(MESH_SRC.contains("return u32(clamp(abs(scene.screen_shade.w), 4.0, 32.0));"));
    assert!(MESH_SRC.contains("return scene.screen_shade.w >= 0.0;"));
    assert!(MESH_SRC.contains("var<private> soft_taps: u32 = 32u;"));
    assert!(MESH_SRC.contains(
        "    if (draw.skin.x > 0.0) {
        soft_taps = skin_shadow_taps();
    }"
    ));
    // (amended 2026-12-13: the blocker search's two passes take at most 8 of them, as their own
    // spiral; the filter all of them)
    assert!(MESH_SRC.contains("const BLOCKER_SEARCH_TAPS: u32 = 8u;"));
    assert!(MESH_SRC.contains("let search_taps = min(soft_taps, BLOCKER_SEARCH_TAPS);"));
    assert_eq!(
        MESH_SRC
            .matches("disc_tap_of(index, search_taps, turn)")
            .count(),
        2
    );
    assert!(MESH_SRC.contains("let offset = disc_tap(index, turn) * radius;"));
}

// ADR-931: a kept strand point is five vec4 in the shader and as the posed buffer's room is
// counted; the curve's vertex stage reads no vertex of the mesh, only its segment's two points
#[test]
fn a_kept_strand_point_is_as_many_words_in_the_shader_as_its_room_counts() {
    assert!(MESH_SRC.contains("const KEPT_STRAND_VEC4S: u32 = 5u;"));
    assert!(
        MESH_SRC.contains("bitcast<f32>(pack2x16unorm(vec2<f32>(input.uv.y, input.curvature)))")
    );
    let curve = MESH_SRC
        .split("fn vs_fibre_curve(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("vs_fibre_curve");
    assert!(!curve.contains("vertex_at(") && !curve.contains("input."));
    assert!(
        !curve.contains("KEPT_STRAND_VEC4S * 2u") && !curve.contains("first - KEPT_STRAND_VEC4S")
    );
    assert!(MESH_SRC.contains("    strand_curve_tangent(at);"));
}

// ADR-931, amended: a strand's end takes its neighbour's tangent reflected across the end's chord,
// so its last segment bends on into the tip as the rest of its curve does; with the chord as its
// tangent it ran straight into it. On points along a circle (a curl, 0.6 rad a segment), the cubic
// Hermite of the last segment at its middle lies on the circle within a fifth of the chord's miss
#[test]
fn a_strands_last_segment_curls_into_its_tip_as_its_curve_does() {
    fn hermite(
        start: [f32; 2],
        end: [f32; 2],
        start_tangent: [f32; 2],
        end_tangent: [f32; 2],
        along: f32,
    ) -> [f32; 2] {
        let (squared, cubed) = (along * along, along * along * along);
        let weights = [
            2.0 * cubed - 3.0 * squared + 1.0,
            cubed - 2.0 * squared + along,
            -2.0 * cubed + 3.0 * squared,
            cubed - squared,
        ];
        [0, 1].map(|axis| {
            weights[0] * start[axis]
                + weights[1] * start_tangent[axis]
                + weights[2] * end[axis]
                + weights[3] * end_tangent[axis]
        })
    }
    let radius = 0.01f32;
    let on = |angle: f32| [radius * angle.cos(), radius * angle.sin()];
    let step = 0.6f32;
    let (further, neighbour, end) = (on(0.0), on(step), on(2.0 * step));
    // the neighbour's own Catmull-Rom tangent, half the chord across it
    let across = [0, 1].map(|axis| (end[axis] - further[axis]) * 0.5);
    let chord = [0, 1].map(|axis| end[axis] - neighbour[axis]);
    let length = (chord[0] * chord[0] + chord[1] * chord[1]).sqrt();
    let along = chord.map(|value| value / length);
    let reach = across[0] * along[0] + across[1] * along[1];
    let reflected = [0, 1].map(|axis| along[axis] * 2.0 * reach - across[axis]);
    let miss = |tangent: [f32; 2]| {
        let middle = hermite(neighbour, end, across, tangent, 0.5);
        ((middle[0] * middle[0] + middle[1] * middle[1]).sqrt() - radius).abs()
    };
    assert!(
        miss(reflected) < 0.2 * miss(chord),
        "reflected {} chord {}",
        miss(reflected),
        miss(chord)
    );
    assert!(MESH_SRC.contains("fn strand_curve_end("));
    assert!(MESH_SRC.contains("tangent = strand_curve_end(here, before,"));
    assert!(MESH_SRC.contains("tangent = -strand_curve_end(here, after,"));
}

#[test]
fn the_mesh_shader_without_the_shadow_ranges_slot_validates() {
    assert_eq!(MESH_SRC.matches(SHADOW_RANGE_BINDING).count(), 1);
    assert_eq!(MESH_SRC.matches(SHADOW_RANGE_READ).count(), 1);
    let without = mesh_source(true, false, false, false);
    assert!(!without.contains("var<storage, read> shadow_ranges"));
    assert!(!without.contains("shadow_ranges["));
    validate_wgsl(&without, wgpu::naga::valid::Capabilities::default());
    validate_wgsl(SHADOW_RANGE_SRC, wgpu::naga::valid::Capabilities::default());
}

/// ADR-957: without the tenth storage buffer the soft shadows' mask leaves the colour pass, its
/// read finds no surface, and the source still validates.
#[test]
fn the_mesh_shader_without_the_shadow_mask_slot_validates() {
    assert_eq!(MESH_SRC.matches(SHADOW_MASK_BINDING).count(), 1);
    assert_eq!(MESH_SRC.matches(SHADOW_MASK_READ).count(), 1);
    let without = mesh_source(true, true, false, false);
    assert!(!without.contains("var<storage, read> shadow_mask"));
    assert!(!without.contains("shadow_mask["));
    validate_wgsl(&without, wgpu::naga::valid::Capabilities::default());
}

/// ADR-888, ADR-947: with early depth tests, each fibre entry of `FIBRE_EARLY_ENTRIES` and each
/// never-discarding entry of `SURE_EARLY_ENTRIES` is tagged once and the source still validates
/// (with the capability); nothing else changes.
#[test]
fn the_mesh_shader_tests_the_fibres_depth_first_where_the_device_can() {
    let early = mesh_source(true, true, true, true);
    assert_eq!(
        early.matches("@early_depth_test(force)").count(),
        FIBRE_EARLY_ENTRIES.len() + SURE_EARLY_ENTRIES.len()
    );
    for entry in FIBRE_EARLY_ENTRIES.iter().chain(&SURE_EARLY_ENTRIES) {
        assert!(
            early.contains(&format!("@fragment @early_depth_test(force)\nfn {entry}(")),
            "{entry}"
        );
    }
    validate_wgsl(
        &early,
        wgpu::naga::valid::Capabilities::default()
            | wgpu::naga::valid::Capabilities::EARLY_DEPTH_TEST,
    );
    assert_eq!(early.replace(" @early_depth_test(force)", ""), MESH_SRC);
}

/// ADR-889: the fibres' full-screen passes, the opaque depth and the carry among them, are whole
/// WGSL, and the layer pass leaves a fragment behind its pixel's third nearest before any exchange.
#[test]
fn the_fibres_layer_pass_skips_what_its_nearest_hide() {
    validate_wgsl(
        super::fibres::FIBRE_SRC,
        wgpu::naga::valid::Capabilities::default(),
    );
    assert!(super::fibres::FIBRE_SRC.contains("fn fs_opaque("));
    assert!(super::fibres::FIBRE_SRC.contains("fn fs_carry("));
    let layers = MESH_SRC
        .split("fn fs_fibre_layers(")
        .nth(1)
        .expect("the layer pass");
    let skip = layers
        .find("if (kept <= atomicLoad(&fibre_layers[base + 2u]))")
        .expect("the skip");
    let exchange = layers
        .find("atomicCompareExchangeWeak")
        .or_else(|| layers.find("atomicMax"));
    assert!(exchange.is_none_or(|exchange| skip < exchange));
}

#[test]
fn a_fibres_draw_packs_its_dye_last_and_the_shader_reads_its_melanin_map_as_documented() {
    // ADR-880: `DrawU::fibre_dye` is the uniform's last vec4 but `fibre_scatter` (ADR-882) and
    // the draw's place last frame (ADR-884, 80 bytes), w 1 only on a `:fibres` surface with a dye
    use crate::host::gui::mesh::{Draw, MELANIN_MAP_NEUTRAL, Material, Surface};
    let draw_of = |material: Material| Draw {
        loose: None,
        mesh: 1,
        model: [0.0; 16],
        palette: None,
        morphs: Vec::new(),
        material,
    };
    let last = |material: Material| -> Vec<f32> {
        let packed = scenes::draw_uniform(
            &draw_of(material),
            1.0,
            [0; 4],
            [0; 4],
            [0; 4],
            [0.0; 4],
            None,
        );
        packed[packed.len() - 112..packed.len() - 96]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect()
    };
    let dyed = Material {
        surface: Surface::Strands,
        fibres: true,
        dye_color: Some([0.8, 0.2, 0.1]),
        ..Material::default()
    };
    assert_eq!(last(dyed.clone()), vec![0.8, 0.2, 0.1, 1.0]);
    assert_eq!(
        last(Material {
            fibres: false,
            ..dyed
        }),
        vec![0.0; 4]
    );
    // the map's texel as the shader decodes it: the neutral one is melanin ×1, no redness shift,
    // no dye, roughness ×1
    for decoding in [
        "let scale = texel.x * 255.0 / 256.0;",
        "let factor = 4.0 * scale * scale;",
        "let melanin = total * factor;",
        "(texel.y * 255.0 - 128.0) / 127.5",
        "fibre_roughness_scale = exp2((pigment.w * 255.0 - 128.0) / 64.0);",
    ] {
        assert!(MESH_SRC.contains(decoding), "the shader decodes {decoding}");
    }
    let [melanin, redness, dye, roughness] = MELANIN_MAP_NEUTRAL.map(f32::from);
    assert_eq!(4.0 * (melanin / 256.0) * (melanin / 256.0), 1.0);
    assert_eq!((redness - 128.0) / 127.5, 0.0);
    assert_eq!(dye, 0.0);
    assert_eq!(((roughness - 128.0) / 64.0).exp2(), 1.0);
}

#[test]
fn the_mesh_shader_validates() {
    // ADR-786: the WGSL twin of `host::gui::mesh`'s shading model, checked without a device
    validate_wgsl(MESH_SRC, wgpu::naga::valid::Capabilities::default());
    // ADR-863: the colours' spreads under the skin are the profile's, as `mesh::skin_spread_mm`
    let [red, green, blue] = crate::host::gui::mesh::skin_spread_mm();
    assert!(
        MESH_SRC.contains(&format!(
            "const SKIN_SPREAD_MM: vec3<f32> = vec3<f32>({red:.7}, {green:.7}, {blue:.7});"
        )),
        "the shader's SKIN_SPREAD_MM is not the profile's ({red:.7}, {green:.7}, {blue:.7})"
    );
    // ADR-788: the scene uniform holds as many lights and shadow views as the CPU plans, and
    // `scene_uniform` packs exactly the struct the shader declares
    use crate::host::gui::mesh::{MAX_LIGHTS, MAX_SHADOW_VIEWS};
    assert!(MESH_SRC.contains(&format!("lights: array<Light, {MAX_LIGHTS}>")));
    assert!(MESH_SRC.contains(&format!("shadows: array<ShadowView, {MAX_SHADOW_VIEWS}>")));
    // ADR-805/810/816/949: the contact list and its depths, sized by the constant the CPU packs to
    // (seven vec4 a contact, `scenes::CONTACT_FLOATS`), and both loops bounded by it — the WGSL
    // spells them as literals
    use crate::host::gui::mesh::MAX_CONTACTS;
    assert!(MESH_SRC.contains(&format!(
        "shapes: array<vec4<f32>, {}>",
        MAX_CONTACTS * scenes::CONTACT_FLOATS / 4
    )));
    assert!(MESH_SRC.contains(&format!("slot * {}u", scenes::CONTACT_FLOATS / 4)));
    // (and one word more: the push-out net's count after the depths, ADR-839; then the ring
    // spread's two pass counts and one changed word a pass)
    assert!(MESH_SRC.contains(&format!(
        "contact_depths: array<atomic<u32>, {}>",
        MAX_CONTACTS + 3 + scenes::SKIN_RING_PASSES as usize
    )));
    assert!(MESH_SRC.contains(&format!("const PUSH_OUT_COUNTER: u32 = {MAX_CONTACTS}u;")));
    assert!(MESH_SRC.contains(&format!(
        "const RING_OUT_BEGUN: u32 = {}u;",
        MAX_CONTACTS + 1
    )));
    assert!(MESH_SRC.contains(&format!(
        "const RING_BACK_BEGUN: u32 = {}u;",
        MAX_CONTACTS + 2
    )));
    assert!(MESH_SRC.contains(&format!("const RING_CHANGED: u32 = {}u;", MAX_CONTACTS + 3)));
    assert_eq!(
        MESH_SRC
            .matches(&format!("min(contact_list.count.x, {MAX_CONTACTS}u)"))
            .count(),
        // (the depth pass, the press, and the push-out net, ADR-839)
        3
    );
    let module = wgpu::naga::front::wgsl::parse_str(MESH_SRC).expect("parses");
    let scene_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("SceneU"))
        .map(|(handle, _)| handle)
        .expect("SceneU");
    let mut layouter = wgpu::naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).expect("lays out");
    let declared = layouter[scene_type].size as usize;
    let packed = scenes::scene_uniform_len();
    assert_eq!(
        declared, packed,
        "SceneU is {declared} bytes, scene_uniform packs {packed}"
    );
    // ADR-794: a draw's uniform fits the slot each draw is given, and the shader reads the
    // skin table at the size `mesh::skin_table` builds it, a texel a table entry
    let draw_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("DrawU"))
        .map(|(handle, _)| handle)
        .expect("DrawU");
    let draw_declared = u64::from(layouter[draw_type].size);
    assert!(
        draw_declared <= scenes::DRAW_BYTES,
        "DrawU is {draw_declared} bytes, a draw's slot {}",
        scenes::DRAW_BYTES
    );
    use crate::host::gui::mesh::{SKIN_MAX_CURVATURE, SKIN_TABLE_HEIGHT, SKIN_TABLE_WIDTH};
    assert!(MESH_SRC.contains(&format!(
        "const SKIN_TABLE_LAST = vec2<f32>({}.0, {}.0);",
        SKIN_TABLE_WIDTH - 1,
        SKIN_TABLE_HEIGHT - 1
    )));
    assert_eq!(
        SKIN_MAX_CURVATURE, 1.0,
        "the shader clamps the curvature to 1"
    );
    assert_eq!(
        scenes::skin_table_bytes().len(),
        SKIN_TABLE_WIDTH * SKIN_TABLE_HEIGHT * 16
    );
    assert_eq!(
        scenes::VERTEX_FLOATS,
        43,
        "a vertex carries its curvature, its centre of rotation, its second UV set, its lag weight, its standoff, its second four joints and weights (ADR-845), the skin it lies on (ADR-846) and its UV island's span (ADR-865)"
    );
    assert!(
        MESH_SRC.contains("let at = index * 43u;"),
        "the shader reads a vertex at the stride it is packed"
    );
    assert!(MESH_SRC.contains("@location(6) curvature: f32"));
    // ADR-797: `draw_uniform` packs exactly the struct the shader declares, the detail tile's
    // settings four floats before an eye's optics; the shader's flat texel is `mesh`'s
    use crate::host::gui::mesh::{DETAIL_FLAT, Draw, Material};
    let draw = Draw {
        loose: None,
        mesh: 1,
        model: [0.0; 16],
        palette: None,
        morphs: Vec::new(),
        material: Material {
            detail: Some(3),
            detail_scale: [60.0, 30.0],
            detail_strength: 0.5,
            detail_cavity: 0.25,
            ..Material::default()
        },
    };
    let packed = scenes::draw_uniform(&draw, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None);
    assert_eq!(
        packed.len() as u64,
        draw_declared,
        "DrawU is {draw_declared} bytes, draw_uniform packs {}",
        packed.len()
    );
    let detail: Vec<f32> = packed[176..192]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .collect();
    assert_eq!(detail, [60.0, 30.0, 0.5, 0.25]);
    assert!(MESH_SRC.contains("detail: vec4<f32>,"));
    assert!(MESH_SRC.contains("const DETAIL_FLAT = 128.0 / 255.0;"));
    assert_eq!(DETAIL_FLAT, 128.0 / 255.0);
    assert!(MESH_SRC.contains("@group(3) @binding(4) var detail_texture: texture_2d<f32>;"));
    // ADR-795: the scene uniform fits the slot each scene is given (`scene_uniform` pads to it,
    // and would cut a longer one short without a word), it holds as many emitters as the CPU
    // plans, and the shader's numbers are `mesh`'s
    use crate::host::gui::mesh::{COAT_F0, MAX_EMITTERS, MIN_ROUGHNESS, RESOLVED_EXPONENT};
    assert!(
        declared as u64 <= scenes::SCENE_BYTES,
        "SceneU is {declared} bytes, a scene's slot {}",
        scenes::SCENE_BYTES
    );
    assert_eq!(scenes::SCENE_BYTES % 256, 0, "a dynamic offset's alignment");
    // ADR-890: the shader holds two vec4 for each capsule the CPU packs
    assert!(MESH_SRC.contains(&format!(
        "keep_off: array<vec4<f32>, {}>",
        scenes::KEEP_OFF_MOST * 2
    )));
    assert!(MESH_SRC.contains(&format!(
        "min(scene.keep_off_count.x, {}u)",
        scenes::KEEP_OFF_MOST
    )));
    assert!(MESH_SRC.contains(&format!("emitters: array<Emitter, {MAX_EMITTERS}>")));
    assert_eq!(MAX_LIGHTS, 8, "the shader's `shaping` holds a light's each");
    assert!(MESH_SRC.contains("var shaping: array<f32, 8>;"));
    let emitter_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Emitter"))
        .map(|(handle, _)| handle)
        .expect("Emitter");
    assert_eq!(layouter[emitter_type].size, 64, "four vec4s an emitter");
    assert_eq!(
        (COAT_F0, MIN_ROUGHNESS, RESOLVED_EXPONENT),
        (0.02, 0.04, 4096.0)
    );
    assert!(MESH_SRC.contains("let reflectances = vec3<f32>(f0, f0, 0.02);"));
    assert!(MESH_SRC.contains("fresnel(0.02, dot(view, half_vector))"));
    assert!(MESH_SRC.contains("let clamped = clamp(roughness, 0.04, 1.0);"));
    assert!(MESH_SRC.contains("if (exponent <= 4096.0 || turn <= 0.0) {"));
    // a draw's coat rides beside its scatter, the rim's old slot spare
    let coated = Draw {
        material: Material {
            coat: Some([0.5, 0.15]),
            ..Material::default()
        },
        ..draw
    };
    let packed = scenes::draw_uniform(&coated, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None);
    let floats: Vec<f32> = packed[80..112]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .collect();
    assert_eq!(
        floats[..4],
        [Material::default().scatter_scale(), 0.5, 0.15, 0.0]
    );
    // (where the rim was: a `:fibres` surface's `:density` now, ADR-813; any other surface's
    // `:see-through`, 0 by default, ADR-842)
    assert_eq!(floats[6], 0.0);
    // (the coat's strength scaled by a skin region's oil, ADR-826; its roughness as given)
    assert!(MESH_SRC.contains("coat = vec2<f32>(draw.skin.y * region.w, draw.skin.z);"));
    // ADR-796: an eye's optics are `DrawU`'s last eight vec4s, zeros for any other surface; the
    // shader's numbers are `mesh`'s; the vertices carry the eye's frame
    use crate::host::gui::mesh::{CORNEA_EDGE, Eye, EyeAt, PUPIL_EDGE, Surface};
    let optics = Eye {
        eyes: vec![
            EyeAt {
                centre: [1.0, 2.0, 3.0],
                axis: [0.0, 0.0, 1.0],
                iris_uv: [0.3, 0.7],
                pupil_scale: 1.0,
                pupil_offset: [0.0, 0.0],
                pupil_waves: Default::default(),
            },
            EyeAt {
                centre: [-1.0, 2.0, 3.0],
                axis: [0.0, 1.0, 0.0],
                iris_uv: [0.7, 0.2],
                pupil_scale: 1.0,
                pupil_offset: [0.0, 0.0],
                pupil_waves: Default::default(),
            },
        ],
        up: [0.0, 1.0, 0.0],
        radius: 0.012,
        iris_radius: 0.006,
        cornea_radius: 0.008,
        iris_depth: 0.003,
        ior: 1.4,
        iris_uv_radius: 0.1,
        pupil: 0.3,
        concavity: 0.5,
        limbus: 0.3,
        limbus_width: 0.12,
        pupil_ruff: crate::host::gui::mesh::DEFAULT_PUPIL_RUFF,
    };
    let eye_floats = |surface: Surface| -> Vec<f32> {
        let eyed = Draw {
            loose: None,
            mesh: 1,
            model: [0.0; 16],
            palette: None,
            morphs: Vec::new(),
            material: Material {
                surface,
                eye: Some(optics.clone()),
                ..Material::default()
            },
        };
        let packed = scenes::draw_uniform(&eyed, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None);
        assert_eq!(packed.len() as u64, draw_declared);
        packed[192..192 + 32 * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect()
    };
    assert_eq!(
        eye_floats(Surface::Eye),
        [
            1.0, 2.0, 3.0, 2.0, -1.0, 2.0, 3.0, 0.0, // the centres, and how many
            0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0,
            0.12, // the axes (the second's fourth: the limbal ring's width)
            0.0, 1.0, 0.0, 1.4, // up, the index
            0.012, 0.006, 0.008, 0.003, // the shape
            0.3, 0.7, 0.7, 0.2, // the irises in the texture
            0.1, 0.3, 0.5,
            0.3, // the iris's radius there, the pupil, the bowl's slope, the limbal ring's strength
        ]
    );
    assert_eq!(eye_floats(Surface::Cutout), [0.0; 32], "no other surface");
    // ADR-835: an eye's pupils in the clamp planes' place (bytes 384 … 448, after the model matrix), each its own
    let mut own = optics.clone();
    own.eyes[1].pupil_scale = 0.975;
    own.eyes[1].pupil_offset = [0.04, 0.02];
    own.eyes[1].pupil_waves = [[2.0, 0.03, std::f32::consts::PI], [3.0, -0.02, 0.0]];
    let pupils = scenes::draw_uniform(
        &Draw {
            loose: None,
            mesh: 1,
            model: [0.0; 16],
            palette: None,
            morphs: Vec::new(),
            material: Material {
                surface: Surface::Eye,
                eye: Some(own),
                clamp_planes: vec![[0.0, 1.0, 0.0, 0.5]],
                ..Material::default()
            },
        },
        1.0,
        [0; 4],
        [0; 4],
        [0; 4],
        [0.0; 4],
        None,
    );
    let read = |at: usize| f32::from_le_bytes(pupils[at..at + 4].try_into().expect("a float"));
    let clamp_floats: Vec<f32> = (0..16).map(|index| read(384 + index * 4)).collect();
    let ruff = crate::host::gui::mesh::DEFAULT_PUPIL_RUFF;
    assert_eq!(
        clamp_floats,
        [
            1.0, 0.0, 0.0, ruff, 0.975, 0.04, 0.02, ruff, // each eye's scale, offset, ruff
            0.0, 0.0, 0.0, 0.0, 2.5, 0.03, 3.0,
            -0.02, // each eye's waves: turns + phase's share, depth
        ]
    );
    assert_eq!(read(368), 0.0, "an eye keeps to no clamp planes");
    assert!(MESH_SRC.contains("let own = draw.clamps[which];"));
    assert_eq!(
        draw_declared, 656,
        "the eye's fields, then a hair's `:sheen` (ADR-799), `deform` (ADR-805), `loose` (ADR-812), the clamp planes (ADR-813), the wrinkle weights (ADR-817), a hair's look (ADR-825), a skin's flush (ADR-876), a hair's dye (ADR-880), its back-scatter (ADR-882), then its place last frame (ADR-884): within DRAW_BYTES"
    );
    // a hair surface's `:sheen` last, its fourth float 1 when given; its `:shift` in the
    // strand vector's spare two (ADR-799)
    let hair = Draw {
        loose: None,
        mesh: 1,
        model: [0.0; 16],
        palette: None,
        morphs: Vec::new(),
        material: Material {
            surface: Surface::Strands,
            hair_shift: [-0.1, 0.2],
            sheen: Some([0.5, 0.25, 0.125]),
            ..Material::default()
        },
    };
    let floats: Vec<f32> = scenes::draw_uniform(&hair, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .collect();
    // `sheen`, then the four words of `deform` (ADR-805), the four floats of `loose` (ADR-812), the
    // clamps, the wrinkle weights, a hair's look (ADR-825), a skin's flush (ADR-876) and a hair's
    // dye (ADR-880) and back-scatter (ADR-882), and the draw's place last frame (ADR-884)
    assert_eq!(
        floats[floats.len() - 84..floats.len() - 80],
        [0.5, 0.25, 0.125, 1.0]
    );
    assert_eq!(
        floats[42..44],
        [-0.1, 0.2],
        "strand.zw: after 32 floats, 8 words and the widths"
    );
    assert_eq!(scenes::DRAW_BYTES % 256, 0, "a dynamic offset's alignment");
    // (ADR-881) a `:strand-lod` hair drawn as half its strands: each twice as wide, and its shadow's
    // eighth of all of them a quarter of these; nothing else changed
    let fibres = Draw {
        material: Material {
            surface: Surface::Hair,
            fibres: true,
            strand_width: [0.0002, 0.0001],
            ..Material::default()
        },
        ..hair.clone()
    };
    let packed = |share: f32| -> Vec<f32> {
        scenes::draw_uniform(&fibres, share, [0; 4], [0; 4], [0; 4], [0.0; 4], None)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect()
    };
    let (all, half) = (packed(1.0), packed(0.5));
    let changed: Vec<(f32, f32)> = all
        .iter()
        .zip(&half)
        .filter(|(whole, halved)| whole != halved)
        .map(|(whole, halved)| (*whole, *halved))
        .collect();
    assert_eq!(changed, [(0.0002, 0.0004), (0.0001, 0.0002), (8.0, 4.0)]);
    assert_eq!((PUPIL_EDGE, CORNEA_EDGE), (0.08, 0.85));
    // (the GPU's pupil edge is half a pixel, its ruff beyond it: ADR-835; `PUPIL_EDGE` the CPU's)
    assert!(MESH_SRC.contains("seen.pupil = 1.0 - smoothstep(edge - soft, edge + soft, reach);"));
    assert!(MESH_SRC.contains("let cornea = 1.0 - smoothstep(0.85, 1.0, entry_rim);"));
    assert!(MESH_SRC.contains("if (surface_kind() == 6u && draw.eye_centres[0].w > 0.0) {"));
    assert!(MESH_SRC.contains("@location(5) eye_centre: vec4<f32>,"));
    // the iris lit as a bowl, by light bent at the eye's front: `mesh`'s arithmetic
    assert!(MESH_SRC.contains(
        "seen.iris_normal = safe_normalize(axis - slope * (right * across + up * above));"
    ));
    // (`light_way`: the light's direction, a shaped light's on the whole, ADR-896)
    assert!(MESH_SRC.contains(
        "falling = ratio * light_way + (sqrt(inside) - ratio * cosine) * under_cornea.xyz;"
    ));
    assert!(MESH_SRC.contains("let_in = 1.0 - fresnel(head_on * head_on, cosine);"));
    // its clear shell is cut out of the picture and of the shadow maps, as a cutout's is
    assert!(MESH_SRC.contains("if (surface_kind() == 2u || surface_kind() == 6u) {"));
    assert!(
        MESH_SRC
            .contains("surface_kind() == 5u || surface_kind() == 6u) && alpha < draw.material.w")
    );
}

#[test]
fn a_draws_texture_bits_say_which_textures_it_has_and_how_each_was_uploaded() {
    // ADR-797: the shader reads these bits by number (`fs_mesh`): 1 and 2 the base texture and
    // whether it is premultiplied, 4 and 8 the normal map, 16 and 32 the occlusion map, 64 and
    // 128 the detail tile, 256 that the tile's normal tilts (the mesh has tangents)
    use scenes::texture_bits;
    assert_eq!(texture_bits([None; 4], true), 0);
    assert_eq!(texture_bits([Some(false), None, None, None], false), 1);
    assert_eq!(texture_bits([Some(true), None, None, None], false), 3);
    assert_eq!(texture_bits([None, Some(true), None, None], true), 12);
    assert_eq!(texture_bits([None, None, Some(false), None], true), 16);
    assert_eq!(
        texture_bits([None, None, None, Some(true)], true),
        64 | 128 | 256
    );
    assert_eq!(
        texture_bits([None, None, None, Some(false)], true),
        64 | 256
    );
    // without tangents the tile's cavity is still read, its normal not
    assert_eq!(
        texture_bits([None, None, None, Some(true)], false),
        64 | 128
    );
    assert_eq!(texture_bits([Some(true); 4], true), 511);
    for bit in ["4u", "8u", "16u", "32u", "64u", "128u", "256u"] {
        assert!(
            MESH_SRC.contains(&format!("(draw.flags.y & {bit}) != 0u")),
            "the shader reads bit {bit}"
        );
    }
}

#[test]
fn a_glyph_mode_says_colour_grey_or_lcd_and_whether_it_is_lifted() {
    assert_eq!(glyph_mode(false, false, true), 0); // an emoji draws in its own colours
    assert_eq!(glyph_mode(false, true, true), 0);
    assert_eq!(glyph_mode(true, false, false), 1);
    assert_eq!(glyph_mode(true, false, true), 2);
    assert_eq!(glyph_mode(true, true, false), 3);
    assert_eq!(glyph_mode(true, true, true), 4);
}

#[test]
fn lcd_glyphs_batch_apart_from_grey_ones_on_the_same_atlas_page() {
    // they draw with different pipelines, so one batch cannot hold both
    let mut fb = FrameBuilder::new(FW, FH);
    let uv = [0.0, 0.0, 0.1, 0.1];
    fb.textured(
        TexKey::Atlas(0),
        0.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        3,
        0.0,
        0.0,
    );
    fb.textured(
        TexKey::Atlas(0),
        8.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        4,
        0.0,
        0.0,
    );
    fb.textured(
        TexKey::Atlas(0),
        16.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        1,
        0.0,
        0.0,
    );
    fb.textured(
        TexKey::Atlas(0),
        24.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        3,
        0.0,
        0.0,
    );
    let shape: Vec<(u32, u32, bool)> = fb
        .batches
        .iter()
        .map(|b| match b {
            Batch::Tex {
                first, count, lcd, ..
            } => (*first, *count, *lcd),
            _ => unreachable!("only glyphs in this frame"),
        })
        .collect();
    assert_eq!(shape, vec![(0, 2, true), (2, 1, false), (3, 1, true)]);
}

#[test]
fn a_smooth_texture_is_kept_premultiplied_and_drawn_in_its_own_mode() {
    // premultiplied at upload: colour scaled by alpha (rounded), alpha kept; an opaque texel
    // is untouched and a transparent one loses its colour, which is what keeps the linear
    // sampler from mixing a transparent pixel's black into an edge (ADR-783)
    assert_eq!(
        premultiplied(&[255, 255, 255, 255, 200, 100, 50, 128, 255, 0, 0, 0]),
        vec![255, 255, 255, 255, 100, 50, 25, 128, 0, 0, 0, 0]
    );
    // nearest sprites keep the straight colour mode; smooth ones the premultiplied one,
    // which the shader turns back to straight alpha before the blend
    assert_eq!(sprite_mode(TextureFilter::Nearest), 0);
    assert_eq!(sprite_mode(TextureFilter::Smooth), 5);
    // mode 5 is colour, not subpixel text: it batches with the texture's other sprites
    // and draws through the plain textured pipeline
    let mut fb = FrameBuilder::new(FW, FH);
    for x in [0.0, 10.0] {
        fb.textured(
            TexKey::User(1),
            x,
            0.0,
            8.0,
            8.0,
            [0.0, 0.0, 1.0, 1.0],
            [255; 4],
            sprite_mode(TextureFilter::Smooth),
            0.1,
            0.0,
        );
    }
    let shape: Vec<(u32, bool)> = fb
        .batches
        .iter()
        .map(|batch| match batch {
            Batch::Tex { count, lcd, .. } => (*count, *lcd),
            _ => unreachable!("only sprites in this frame"),
        })
        .collect();
    assert_eq!(shape, vec![(2, false)]);
}

#[test]
fn consecutive_quads_of_one_kind_form_one_batch_and_a_kind_change_starts_another() {
    let mut fb = FrameBuilder::new(FW, FH);
    fb.solid(0.0, 0.0, 10.0, 10.0, [255, 0, 0, 255], 0.0, Edge::Plain);
    fb.solid(20.0, 0.0, 10.0, 10.0, [255, 0, 0, 255], 0.0, Edge::Plain);
    let uv = [0.0, 0.0, 1.0, 1.0];
    fb.textured(
        TexKey::User(7),
        0.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        0,
        0.0,
        0.0,
    );
    fb.textured(
        TexKey::User(7),
        8.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        0,
        0.0,
        0.0,
    );
    fb.textured(
        TexKey::User(9),
        16.0,
        0.0,
        8.0,
        8.0,
        uv,
        [255; 4],
        0,
        0.0,
        0.0,
    );
    fb.solid(40.0, 0.0, 10.0, 10.0, [0, 255, 0, 255], 0.0, Edge::Plain);
    let shape: Vec<(bool, u32, u32)> = fb
        .batches
        .iter()
        .map(|b| match b {
            Batch::Solid { first, count, .. } => (true, *first, *count),
            Batch::Tex { first, count, .. } => (false, *first, *count),
            Batch::Particles { .. } => unreachable!("no emitter in this frame"),
        })
        .collect();
    // Two solids → one batch; two sprites of texture 7 → one; texture 9 → its own;
    // the trailing solid a fourth, continuing the solid buffer at index 2.
    assert_eq!(
        shape,
        vec![(true, 0, 2), (false, 0, 2), (false, 2, 1), (true, 2, 1)]
    );
    assert_eq!(fb.solids.len(), 3 * SOLID_FLOATS);
    assert_eq!(fb.texs.len(), 3 * TEX_WORDS);
}

#[test]
fn a_clip_band_culls_what_lies_outside_it_and_rides_on_every_quad() {
    let mut fb = FrameBuilder::new(FW, FH);
    fb.clip = [0.0, 100.0, FW, 200.0];
    // Wholly above the band: culled. Straddling it: kept, carrying the band.
    fb.solid(10.0, 10.0, 10.0, 10.0, [255; 4], 0.0, Edge::Plain);
    assert!(fb.batches.is_empty());
    fb.solid(10.0, 95.0, 10.0, 10.0, [255; 4], 0.0, Edge::Plain);
    assert_eq!(fb.solids.len(), SOLID_FLOATS);
    assert_eq!(&fb.solids[SOLID_FLOATS - 4..], &[0.0, 100.0, FW, 200.0]);
    // A rounded edge is flagged for the SDF path with its radius.
    fb.solid(10.0, 120.0, 10.0, 10.0, [255; 4], 0.0, Edge::Rounded(3.0));
    assert_eq!(&fb.solids[SOLID_FLOATS + 9..SOLID_FLOATS + 11], &[3.0, 1.0]);
}

#[test]
fn cursor_quads_follow_the_cpu_geometry() {
    // Block: the overlay plus four rim bars, 2 px thick for a 10 px cell.
    let block = cursor_quads(100.0, 50.0, 10.0, 20.0, CursorStyle::Block, None);
    assert_eq!(block.len(), 5);
    assert_eq!(block[0], (100.0, 50.0, 10.0, 20.0, [255, 255, 255, 128]));
    assert_eq!(block[2].0, 108.0); // the right rim at cw - t
    // Bar: one caret on the left edge, at least 2 px.
    let bar = cursor_quads(100.0, 50.0, 10.0, 20.0, CursorStyle::Bar, None);
    assert_eq!(bar.len(), 1);
    assert_eq!((bar[0].2, bar[0].3), (2.0, 20.0));
    // Underline: one rule along the cell bottom.
    let under = cursor_quads(100.0, 50.0, 10.0, 20.0, CursorStyle::Underline, None);
    assert_eq!(under[0].1, 68.0);
    // Hollow: the rim alone, 1 px for a 10 px cell, in the op's colour.
    let hollow = cursor_quads(
        100.0,
        50.0,
        10.0,
        20.0,
        CursorStyle::Hollow,
        Some([1, 2, 3]),
    );
    assert_eq!(hollow.len(), 4);
    assert_eq!(hollow[0], (100.0, 50.0, 1.0, 20.0, [1, 2, 3, 255]));
    // A coloured block washes the cell in that colour at half alpha.
    let tinted = cursor_quads(100.0, 50.0, 10.0, 20.0, CursorStyle::Block, Some([9, 8, 7]));
    assert_eq!(tinted[0].4, [9, 8, 7, 128]);
}

#[test]
fn a_scroll_shift_is_whole_pixels_and_capped() {
    assert_eq!(scroll_px(0.5, 16.0), 8.0);
    assert_eq!(scroll_px(-0.26, 16.0), -4.0);
    assert_eq!(scroll_px(1.0e9, 16.0), MAX_SCROLL_PX);
}

#[test]
fn no_batch_merges_across_the_overlay() {
    let mut fb = FrameBuilder::new(100.0, 100.0);
    fb.solid(0.0, 0.0, 10.0, 10.0, [255, 0, 0, 255], 0.0, Edge::Plain);
    fb.overlay_at = Some(fb.batches.len());
    fb.solid(20.0, 0.0, 10.0, 10.0, [0, 255, 0, 255], 0.0, Edge::Plain);
    fb.solid(40.0, 0.0, 10.0, 10.0, [0, 0, 255, 255], 0.0, Edge::Plain);
    let counts: Vec<u32> = fb
        .batches
        .iter()
        .map(|b| match b {
            Batch::Solid { count, .. } => *count,
            _ => 0,
        })
        .collect();
    assert_eq!(
        counts,
        vec![1, 2],
        "the scene's run ends at the overlay; the overlay's merge"
    );
}

#[test]
fn a_step_is_the_shaders_params_word_for_word() {
    let step = EmitterStep {
        id: 1,
        x: 3.0,
        y: 4.0,
        spec: crate::host::gui::EmitterSpec::default(),
        dt: 0.5,
        spawn_first: 6,
        spawn_count: 7,
        seed: 8,
        present: true,
    };
    let words = params_words(&step, 9);
    assert_eq!(words.len() as u64 * 4, PARTICLE_PARAMS_BYTES);
    assert_eq!(f32::from_bits(words[0]), 3.0);
    assert_eq!(f32::from_bits(words[20]), 0.5, "dt");
    assert_eq!(
        &words[22..26],
        &[6, 7, 9, 8],
        "spawn_first, spawn_count, capacity, seed"
    );
}

#[test]
fn a_culled_quad_leaves_no_instance_and_no_batch() {
    let mut fb = FrameBuilder::new(FW, FH);
    fb.solid(-100.0, -100.0, 10.0, 10.0, [255; 4], 0.0, Edge::Plain);
    assert!(fb.batches.is_empty());
    assert!(fb.solids.is_empty());
}

#[test]
fn a_non_srgb_format_is_preferred_over_an_srgb_one() {
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba16Float};
    assert_eq!(
        pick_format(&[Bgra8UnormSrgb, Rgba16Float, Bgra8Unorm]),
        Some(Bgra8Unorm)
    );
    // Only sRGB on offer: the first supported one, rather than no window at all.
    assert_eq!(pick_format(&[Bgra8UnormSrgb]), Some(Bgra8UnormSrgb));
    assert_eq!(pick_format(&[]), None);
}

#[test]
fn the_default_is_mailbox_no_vsync_may_tear_and_vsync_is_fifo() {
    use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
    let all = [Fifo, Mailbox, Immediate];
    // the default never tears: mailbox, else fifo — never immediate
    assert_eq!(pick_present_mode(&all, None), Mailbox);
    assert_eq!(pick_present_mode(&[Fifo, Immediate], None), Fifo);
    // `:vsync false` asks for the work-bound rate
    assert_eq!(pick_present_mode(&all, Some(false)), Immediate);
    assert_eq!(pick_present_mode(&[Fifo, Mailbox], Some(false)), Mailbox);
    assert_eq!(pick_present_mode(&[Fifo], Some(false)), Fifo);
    // `:vsync true` is fifo
    assert_eq!(pick_present_mode(&all, Some(true)), Fifo);
}

// --- a pixel-space quad's radius and outline (ADR-832) ---------------------------------------

/// The solid shader's `solid_coverage` (shaders.rs) for one pixel, mirrored: `local` the pixel
/// centre's offset from the quad's top left, `half` its half size, `radius` and `aa` as the
/// instance carries them (`FrameBuilder::solid`). What the GPU computes, so its arithmetic is
/// tested here where there is no GPU.
fn solid_coverage(local: (f32, f32), half: (f32, f32), radius: f32, aa: f32) -> f32 {
    if aa == 0.0 {
        return 1.0;
    }
    let (px, py) = (local.0 - half.0, local.1 - half.1);
    let r = radius.min(half.0.min(half.1));
    let (qx, qy) = (px.abs() - (half.0 - r), py.abs() - (half.1 - r));
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let d = outside + qx.max(qy).min(0.0) - r;
    if aa > 1.0 {
        let width = aa - 1.0;
        let band = (d + 0.5 * width).abs() - 0.5 * width;
        return (0.5 - band).clamp(0.0, 1.0);
    }
    (0.5 - d).clamp(0.0, 1.0)
}

/// The summed coverage of a `side`×`side` quad's pixels, as the shader would cover them.
fn covered_area(side: usize, radius: f32, aa: f32) -> f32 {
    let half = side as f32 * 0.5;
    let mut sum = 0.0;
    for y in 0..side {
        for x in 0..side {
            sum += solid_coverage((x as f32 + 0.5, y as f32 + 0.5), (half, half), radius, aa);
        }
    }
    sum
}

#[test]
fn a_quad_with_a_radius_is_a_smooth_disc_and_with_an_outline_a_ring() {
    let pi = std::f32::consts::PI;
    // a 40 px quad of radius 20: a disc, its area πr² to within half a percent
    let disc = covered_area(40, 20.0, 1.0);
    assert!(
        (disc - pi * 400.0).abs() < 0.005 * pi * 400.0,
        "disc area {disc}"
    );
    // its edge anti-aliased: the pixel the circle crosses through its middle is half covered
    let edge = solid_coverage((40.0, 20.0), (20.0, 20.0), 20.0, 1.0);
    assert!((edge - 0.5).abs() < 0.01, "edge coverage {edge}");
    // a 3 px outline of it: the band between radius 17 and 20
    let ring = covered_area(40, 20.0, 1.0 + 3.0);
    let band = pi * (400.0 - 289.0);
    assert!(
        (ring - band).abs() < 0.02 * band,
        "ring area {ring} against {band}"
    );
    // and a plain fill covers every pixel
    assert_eq!(covered_area(10, 0.0, 0.0), 100.0);
}

#[test]
fn a_quad_op_takes_its_edge_from_its_radius_and_outline() {
    let mut fb = FrameBuilder::new(FW, FH);
    // an outline: its radius, and 1 + its width in the `aa` slot
    fb.solid(
        10.0,
        10.0,
        20.0,
        20.0,
        [255; 4],
        0.0,
        Edge::Outline(10.0, 2.5),
    );
    assert_eq!(&fb.solids[9..11], &[10.0, 3.5]);
}

// --- the surroundings' bounce in the occluded ambient (ADR-831) ------------------------------

#[test]
fn surroundings_ride_in_the_sheen_slot_of_a_surface_that_is_not_hair() {
    use crate::host::gui::mesh::{Draw, Material, Surface};
    let floats = |material: Material| -> Vec<f32> {
        let draw = Draw {
            loose: None,
            mesh: 1,
            model: [0.0; 16],
            palette: None,
            morphs: Vec::new(),
            material,
        };
        scenes::draw_uniform(&draw, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect()
    };
    // (84 floats from the end: a skin's flush, ADR-876, took eight, a hair's dye, ADR-880, four,
    // its back-scatter, ADR-882, four, a draw's place last frame, ADR-884, twenty)
    let slot = |all: Vec<f32>| -> Vec<f32> { all[all.len() - 84..all.len() - 80].to_vec() };
    // teeth: their surroundings, given
    let teeth = floats(Material {
        surroundings: Some([0.39, 0.14, 0.12]),
        sheen: Some([1.0, 1.0, 1.0]),
        ..Material::default()
    });
    assert_eq!(slot(teeth), [0.39, 0.14, 0.12, 1.0]);
    // … and their cavity's share of the lights' light over that 1 (ADR-875)
    let deep = floats(Material {
        surroundings: Some([0.39, 0.14, 0.12]),
        cavity: 0.25,
        ..Material::default()
    });
    assert_eq!(slot(deep), [0.39, 0.14, 0.12, 1.25]);
    assert!(MESH_SRC.contains(
        "out = out + base * draw.sheen.rgb * ((draw.sheen.w - 1.0) * (1.0 - unshadowed)) * entering;"
    ));
    // hair: its sheen, whatever surroundings say
    let hair = floats(Material {
        surface: Surface::Strands,
        surroundings: Some([0.39, 0.14, 0.12]),
        cavity: 0.25,
        sheen: Some([0.5, 0.25, 0.125]),
        ..Material::default()
    });
    assert_eq!(slot(hair), [0.5, 0.25, 0.125, 1.0]);
    // neither: nothing, and the shader leaves the occlusion as it was
    assert_eq!(slot(floats(Material::default())), [0.0; 4]);
    assert!(
        MESH_SRC
            .contains("fn bounced_occlusion(visibility: f32, albedo: vec3<f32>) -> vec3<f32> {")
    );
    // (and under the screen-space global illumination, ADR-898, they give back the map's share)
    assert!(MESH_SRC.contains(
        "} else if (not_hair && draw.sheen.w > 0.5) {\n        ambient_left = bounced_occlusion(occlusion, draw.sheen.rgb);"
    ));
    assert!(MESH_SRC.contains(
        "        if (draw.sheen.w > 0.5) {\n            mapped = bounced_occlusion(occlusion_of_map, draw.sheen.rgb);"
    ));
}

#[test]
fn the_bounce_is_never_darker_than_the_occlusion_and_tinted_by_the_surroundings() {
    // the shader's fit (GTAO), here as the shader has it
    let bounced = |visibility: f32, albedo: f32| -> f32 {
        let a = 2.0404 * albedo - 0.3324;
        let b = -4.7951 * albedo + 0.6417;
        let c = 2.7552 * albedo + 0.6903;
        visibility.max(((a * visibility + b) * visibility + c) * visibility)
    };
    assert!(MESH_SRC.contains("let a = 2.0404 * albedo - vec3<f32>(0.3324);"));
    for visibility in [0.0, 0.1, 0.3, 0.6, 1.0] {
        let [red, green, blue] = [0.39, 0.14, 0.12].map(|albedo| bounced(visibility, albedo));
        assert!(red >= visibility && green >= visibility && blue >= visibility);
        assert!(
            red >= green && green >= blue,
            "the gums' red given back most: {visibility}"
        );
        assert!(red <= 1.0 + 1e-5);
    }
    // nothing occluded: nothing to give back
    assert!((bounced(1.0, 0.39) - 1.0).abs() < 1e-4);
    // a dark corner of the mouth (visibility 0.2): warm, red over green by more than 1.15
    let (red, green) = (bounced(0.2, 0.39), bounced(0.2, 0.14));
    assert!(red / green > 1.15, "{red} / {green}");
}

#[test]
fn a_light_without_a_shadow_map_still_has_its_contact_shadow() {
    // ADR-818, amended 2026-11-27: every light but on hair; skin takes its own branch first,
    // marching only the `:contact-caster` view (ADR-837)
    assert!(MESH_SRC.contains("} else if (surface_kind() == 0u) {"));
    assert!(MESH_SRC.contains("} else if (surface_kind() != 4u && surface_kind() != 5u) {"));
    // (unless the surface asks for no marches, `:contact-shadows false`, ADR-878)
    assert!(MESH_SRC.contains("            if (marches) {\n                contact = contact_shadow(light, world, arrival.to_light, surface_normal, view, turn);\n            }\n            seen = contact;"));
    assert!(MESH_SRC.contains("let marches = (draw.flags.y & 1048576u) == 0u;"));
}

#[test]
fn an_occlusion_map_shadows_the_lights_without_a_shadow_map_only_where_asked() {
    // ADR-871: the map's red alone (never the screen-space occlusion), only under bit 262144,
    // only in the branch of a light with no shadow map on a surface that is not skin or hair
    assert!(MESH_SRC.contains(
        "let unshadowed = select(1.0, occlusion_mapped, (draw.flags.y & 262144u) != 0u);"
    ));
    assert!(MESH_SRC.contains("            seen = contact;\n"));
    assert_eq!(MESH_SRC.matches("seen = seen * unshadowed;").count(), 1);
    let branch = MESH_SRC
        .find("} else if (surface_kind() != 4u && surface_kind() != 5u) {")
        .expect("the branch of a light with no shadow map");
    let scaled = MESH_SRC
        .find("seen = seen * unshadowed;")
        .expect("the scaling");
    assert!(scaled > branch && scaled - branch < 1200);
}

// --- a cloth's sheen (ADR-836) ---------------------------------------------------------------

#[test]
fn a_cloths_sheen_rides_in_the_strand_slot_of_a_surface_that_is_not_hair() {
    use crate::host::gui::mesh::{Draw, Material, Surface};
    let strand = |material: Material| -> Vec<f32> {
        let draw = Draw {
            loose: None,
            mesh: 1,
            model: [0.0; 16],
            palette: None,
            morphs: Vec::new(),
            material,
        };
        let floats: Vec<f32> =
            scenes::draw_uniform(&draw, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| f32::from_le_bytes(*word))
                .collect();
        floats[40..44].to_vec()
    };
    // a knit: its sheen's colour and roughness where a strand's widths would be
    assert_eq!(
        strand(Material {
            sheen_cloth: Some([0.8, 0.8, 0.78, 0.6]),
            ..Material::default()
        }),
        [0.8, 0.8, 0.78, 0.6]
    );
    // plain standard: zeros, no sheen
    assert_eq!(strand(Material::default()), [0.0; 4]);
    // strands keep their widths and shifts, whatever a sheen says
    let ribbons = strand(Material {
        surface: Surface::Strands,
        hair_shift: [-0.1, 0.2],
        sheen_cloth: Some([1.0, 1.0, 1.0, 0.5]),
        ..Material::default()
    });
    assert_eq!(ribbons[2..4], [-0.1, 0.2]);
    assert!(
        MESH_SRC.contains(
            "return surface_kind() >= 1u && surface_kind() <= 3u && draw.strand.w > 0.0;"
        )
    );
}

#[test]
fn the_sheens_albedo_fit_stays_within_the_integral() {
    // the shader's fit (ADR-836), as it has it, against the integral at a few points
    // (Charlie's distribution, Neubelt's visibility; womanblend-f9's fit script)
    let fit = |r: f32, cosine: f32| -> f32 {
        let inverse = 1.0 / (cosine + 0.15);
        (-0.30065 + 1.4614 * r - 0.60645 * r * r - 0.44483 * cosine - 0.19257 * r * cosine
            + (0.34488 - 0.61552 * r + 0.27141 * r * r) * inverse
            + 0.21332 * cosine * cosine)
            .clamp(0.0, 1.0)
    };
    // (r, n·v, the integral)
    for (r, cosine, integral) in [
        (0.4_f32, 1.0_f32, 0.011_f32),
        (0.7, 1.0, 0.082),
        (1.0, 1.0, 0.141),
        (1.0, 0.1833, 0.432),
    ] {
        assert!(
            (fit(r, cosine) - integral).abs() < 0.06,
            "r {r} n·v {cosine}: {} against {integral}",
            fit(r, cosine)
        );
    }
    assert!(MESH_SRC.contains("return clamp(-0.30065 + 1.4614 * rough"));
}

#[test]
fn a_garments_contact_is_flagged_in_its_drags_fourth_float() {
    // ADR-839: the push-out net reads a garment contact by its drag vec4's w; every other
    // contact pass skips it, and the net's own pass and the counter's slot are in the shader
    use crate::host::gui::mesh::{Contact, MAX_CONTACTS, Scene};
    let scene = Scene {
        contacts: vec![
            Contact::Sphere {
                centre: [0.0, 1.0, 0.0],
                radius: 0.1,
            },
            Contact::Sphere {
                centre: [0.0, 2.0, 0.0],
                radius: 0.1,
            },
        ],
        contact_garments: vec![true, false],
        // ADR-949: the first a body's, on the scene's second palette, the second no body's
        contact_owners: vec![Some(1), None],
        // ADR-973: the first may lay skin 3 cm, the second by its softness alone
        contact_squashes: vec![0.03],
        ..scenes::bare_scene()
    };
    let words = scenes::contact_words(&scene, &[0, 40]);
    let float =
        |at: usize| f32::from_le_bytes(words[at * 4..at * 4 + 4].try_into().expect("a float"));
    // (16 bytes of count, then seven vec4 a contact; the drag is the third)
    let stride = scenes::CONTACT_FLOATS;
    assert_eq!(stride, 28);
    assert_eq!(float(4 + 11), 1.0, "the garment's flag");
    assert_eq!(float(4 + stride + 11), 0.0, "an ordinary contact's");
    // and the seventh vec4 its owner: where its palette starts among the frame's, -1 no body's
    assert_eq!(
        float(4 + 24),
        40.0,
        "the first's owner, its palette's start"
    );
    assert_eq!(float(4 + stride + 24), -1.0, "no body's");
    assert_eq!(float(4 + 25), 0.03, "the first's squash");
    assert_eq!(float(4 + stride + 25), 0.0, "none of its own");
    assert!(MESH_SRC.contains("array<vec4<f32>, 448>"));
    assert!(MESH_SRC.contains("fn cs_garment_push_out("));
    assert!(MESH_SRC.contains("fn cs_garment_carry("));
    assert!(MESH_SRC.contains(&format!(
        "const POSED_STRIDE: u32 = {}u;",
        scenes::POSED_BYTES / 16
    )));
    assert!(MESH_SRC.contains(&format!(
        "var<storage, read_write> contact_depths: array<atomic<u32>, {}>;",
        MAX_CONTACTS + 3 + scenes::SKIN_RING_PASSES as usize
    )));
    assert!(MESH_SRC.contains("if (contact_skipped(slot, input) || contact_garment(slot)) {"));
}

#[test]
fn skin_marches_its_contact_shadow_through_the_casters_view_alone() {
    // ADR-837: on skin the contact march reads the `:contact-caster` view (scene.occlusion.w),
    // under shadowed and unshadowed lights alike; every other surface keeps the camera's own
    assert!(MESH_SRC.contains("return screen_blocked_in(u32(scene.occlusion.w), world, to_light, reach, surface_normal, to_eye, light_spread(light, world), CASTER_THICKNESS, 0.0);"));
    assert!(MESH_SRC.contains("} else if (marched_on_skin) {\n                    contact = contact_shadow_on_skin(light, world, arrival.to_light, surface_normal, view, turn / 6.28318531);"));
    // only for a light giving at least a tenth of the brightest light's direct share here
    assert!(
        MESH_SRC
            .contains("let marched_on_skin = share > 0.0 && share >= CONTACT_SHARE * brightest;")
    );
    assert!(MESH_SRC.contains("const CONTACT_SHARE: f32 = 0.02;"));
    assert!(MESH_SRC.contains("} else if (surface_kind() == 0u) {"));
}

#[test]
fn a_lights_size_softens_its_contact_shadow() {
    // ADR-837 amended: a blocker h in front of the ray d along it covers h / (d · spread) of a
    // light's disc, spread the tangent of half the angle the light spans from here; a point light
    // (spread 0) keeps its one hard ray, and the reflection's march is never softened
    assert!(MESH_SRC.contains("shade = max(shade, clamp((ahead - gap) / (reach * share * spread), 0.0, 1.0) * past_thickness);"));
    assert!(
        MESH_SRC.contains("return size * 0.5 / max(length(light.position.xyz - world), 0.05);")
    );
    assert!(MESH_SRC.contains("return screen_blocked_in(u32(scene.occlusion.z), world, to_light, reach, surface_normal, to_eye, 0.0, CONTACT_THICKNESS, 0.0);"));
    // the geometry: her 1.3 m key 2 m off spreads 0.325; a strap edge 2 mm above the ray 1 cm
    // along it hides 62 % of the softbox, 1 cm along and 5 mm above all of it
    let spread = 1.3_f32 * 0.5 / 2.0;
    let covered = |height: f32, along: f32| (height / (along * spread)).clamp(0.0, 1.0);
    assert!((covered(0.002, 0.01) - 0.615).abs() < 0.01);
    assert_eq!(covered(0.005, 0.01), 1.0);
}

#[test]
fn a_wide_lights_contact_shadow_is_marched_over_its_disc() {
    // ADR-971: on an opaque surface a light seen wide (`light_spread` from a tenth) is marched by
    // rays to places over its disc; a narrower one keeps ADR-818's one ray
    assert!(MESH_SRC.contains("if (spread >= WIDE_LIGHT) {"));
    assert!(MESH_SRC.contains("const WIDE_LIGHT: f32 = 0.1;"));
    // (amended 2026-12-16) as many rays, and steps of each, as the pixels the reach crosses ask
    assert!(MESH_SRC.contains("const WIDE_LEAST: u32 = 4u;"));
    assert!(MESH_SRC.contains("const WIDE_MOST: u32 = 8u;"));
    assert!(MESH_SRC.contains("smoothstep(WIDE_PIXELS.x, WIDE_PIXELS.y, reach / pixel_world)"));
    // every ray's steps lie between the others': no distance twice, the last the reach
    for count in 4..=8u32 {
        let mut shares: Vec<u32> = (0..count)
            .flat_map(|ray| (0..count).map(move |step| step * count + ray + 1))
            .collect();
        shares.sort_unstable();
        assert_eq!(shares, (1..=count * count).collect::<Vec<u32>>());
    }
}

#[test]
fn a_wide_lights_shadow_on_skin_is_read_through_her_box() {
    // ADR-983: what is hers by rays over the light's own shape, each walked once past her body and
    // her hair together; what is beyond her by the map from where the light's way leaves her box
    assert!(MESH_SRC.contains("return beyond * seen / whole;"));
    assert!(MESH_SRC.contains("through = through * pow(1.0 - body, long / block);"));
    assert!(MESH_SRC.contains("let hair = hair_step_through(view,"));
    // hair close to the skin takes more of its light than its own loss, hair further off not
    assert!(MESH_SRC.contains("select(1.0, SKIN_HAIR_NEAR, far < SKIN_HAIR_CLOSE)"));
    // a rectangular light's rays over its own width and height
    assert!(MESH_SRC.contains("right = emitter.right.xyz * emitter.right.w;"));
    // and the hair's maps written and read through one fit
    assert!(MESH_SRC.contains("vec4<f32>(drawn.xy * fitted.x + fitted.yz * drawn.w, drawn.zw)"));
    assert_eq!(MESH_SRC.matches("hair_map_place(view, ").count(), 4);
    assert!(MESH_SRC.contains("mix(whole, boxed, boxed_here)"));
    // worked out by the mask's pass alone: run by a fragment, it was half the colour pass again
    assert_eq!(MESH_SRC.matches("boxed_shadow(").count(), 2);
    let pass = MESH_SRC
        .find("fn cs_shadow_mask(")
        .expect("the mask's pass");
    assert!(MESH_SRC.rfind("boxed_shadow(").expect("its call") > pass);
    // which tells a fragment so: it does not look for her box itself, nor read the hair's maps
    assert!(MESH_SRC.contains("if (!boxed_strand && !boxed_here) {"));
    assert!(MESH_SRC.contains("boxed_lights = boxed_lights | (1u << channel);"));
    // and a strand's at its kept points: no fragment marches the cone
    assert_eq!(MESH_SRC.matches("body_cone_through(").count(), 2);
    assert!(MESH_SRC.contains("posed_out[at + 1u + channel].w = beyond * through;"));
    // a strand's nearest hair read from the maps only as deep as their third slice says where it lies
    assert!(
        super::shaders::HAIR_PYRAMID_SRC
            .contains("HAIR_SLICES: vec4<f32> = vec4<f32>(0.005, 0.02, 0.07, 0.25)")
    );
    assert!(MESH_SRC.contains("const HAIR_GAP_KNOWN: f32 = 0.07;"));
    // a skin scattered across the screen takes a shaped light's Lambert integral exactly
    assert!(MESH_SRC.contains("(surface_kind() != 0u || scatters)"));
}

#[test]
fn a_stretched_knits_cover_rides_in_the_clamp_slots() {
    // ADR-840: on a draw with the stretch and a knit cover, DrawU::clamps[0] holds the cover and
    // the layers (its clamp planes set aside, as an eye's are); the shader reads them as so
    use crate::host::gui::mesh::{Draw, Material, Surface};
    let draw = Draw {
        loose: None,
        mesh: 1,
        model: [0.0; 16],
        palette: None,
        morphs: Vec::new(),
        material: Material {
            surface: Surface::Blend,
            stretch_from_uv2: true,
            knit_cover: 0.96,
            knit_layers: 2.0,
            clamp_planes: vec![[0.0, 1.0, 0.0, 0.5]],
            ..Material::default()
        },
    };
    let packed = scenes::draw_uniform(&draw, 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None);
    let read = |at: usize| f32::from_le_bytes(packed[at..at + 4].try_into().expect("a float"));
    assert_eq!((read(384), read(388)), (0.96, 2.0));
    assert_eq!(read(368), 0.0, "a knit keeps to no clamp planes");
    assert!(MESH_SRC.contains("alpha = alpha * knit_alpha(fragment);"));
    assert!(MESH_SRC.contains("return 1.0 - pow(1.0 - cover, max(knit.y, 1.0));"));
    assert!(MESH_SRC.contains(
        "textureSampleBias(detail_texture, texture_sampler, detail_uv(fragment), scene.temporal.w)"
    ));
}

#[test]
fn a_see_through_share_rides_in_the_materials_third_float_and_its_stretch_in_bit_32768() {
    // ADR-842: `:see-through` in DrawU::material.z on a standard surface, never on a blended or
    // `:fibres` one (whose own coverage it would double, and whose density the slot holds); the
    // shader mixes toward the picture behind by it, and shows the stretch under bit 32768
    use crate::host::gui::mesh::{Draw, Material, Surface};
    let draw = |material: Material| Draw {
        loose: None,
        mesh: 1,
        model: [0.0; 16],
        palette: None,
        morphs: Vec::new(),
        material,
    };
    let third = |material: Material| {
        let packed =
            scenes::draw_uniform(&draw(material), 1.0, [0; 4], [0; 4], [0; 4], [0.0; 4], None);
        f32::from_le_bytes(packed[104..108].try_into().expect("a float"))
    };
    let garment = Material {
        see_through: 0.2,
        ..Material::default()
    };
    assert_eq!(third(garment.clone()), 0.2);
    assert_eq!(
        third(Material {
            surface: Surface::Blend,
            ..garment.clone()
        }),
        0.0
    );
    assert_eq!(
        third(Material {
            fibres: true,
            fibre_density: 0.4,
            ..garment
        }),
        0.4
    );
    assert!(MESH_SRC.contains("@group(0) @binding(10) var behind_picture: texture_2d<f32>;"));
    assert!(MESH_SRC.contains("lit = mix(lit, behind, see_through);"));
    assert!(MESH_SRC.contains("let stretch_view = (draw.flags.y & 32768u) != 0u;"));
    // the stretch's warp read back from glTF's flipped v (ADR-842)
    assert!(MESH_SRC.contains(
        "return clamp(vec2<f32>(fragment.uv2.x, 1.0 - fragment.uv2.y), vec2<f32>(0.25), vec2<f32>(4.0));"
    ));
}

#[test]
fn the_finish_shader_validates_and_every_curve_shows_an_untoned_colour_as_given() {
    use crate::host::gui::mesh::Tone;
    // ADR-859, ADR-917: the finish pass tones the scene's light by its `:tone` (`tone.wgsl`'s
    // `tone_by`, the curve's number in `finish.frame.y`); a colour given as displayed (the
    // background, a `:show` picture) enters the light as `untone` of it by the same curve, and
    // must come out of the curve as it went in, for every colour the curve shows
    validate_wgsl(
        &finish::finish_source(),
        wgpu::naga::valid::Capabilities::default(),
    );
    for wanted in [
        "fn tone_by(exposed_given: vec3<f32>, curve: u32) -> vec3<f32> {",
        "shown = shown + tone_by(surface, u32(finish.frame.y)) * here.a;",
    ] {
        assert!(
            finish::finish_source().contains(wanted),
            "the finish pass lacks `{wanted}`"
        );
    }
    for wanted in [
        "fn untone_by(displayed: vec3<f32>, curve: u32) -> vec3<f32> {",
        "return untone_by(displayed, scene.still.w);",
    ] {
        assert!(MESH_SRC.contains(wanted), "MESH_SRC lacks `{wanted}`");
    }
    // the colours each curve shows: those of light from black to 16 times middle grey over the
    // default, in every mix of the three channels
    let levels = [0.0, 0.01, 0.05, 0.18, 0.5, 1.0, 2.0, 4.0, 12.0];
    for (name, tone) in Tone::ALL {
        for red in levels {
            for green in levels {
                for blue in levels {
                    let shown = finish::tone([red, green, blue], tone);
                    let back = finish::tone(finish::untone(shown, tone), tone);
                    for channel in 0..3 {
                        assert!(
                            (back[channel] - shown[channel]).abs() < 2e-3,
                            ":{name}: {shown:?} came back as {back:?}"
                        );
                    }
                }
            }
        }
    }
    // ADR-830's curve shows every displayed colour, the saturated ones too
    for colour in [
        [1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
        [0.5, 0.25, 0.75],
    ] {
        let back = finish::tone(
            finish::untone(colour, Tone::AcesLuminance),
            Tone::AcesLuminance,
        );
        for channel in 0..3 {
            assert!(
                (back[channel] - colour[channel]).abs() < 1e-4,
                "{colour:?} came back as {back:?}"
            );
        }
    }
    // the background's clear: premultiplied, white as the light the curve shows as white
    let clear = finish::background_light([1.0, 1.0, 1.0, 0.5], Tone::AcesLuminance);
    assert_eq!(clear.a, 0.5);
    assert!(
        (clear.r / 0.5 - f64::from(finish::untone([1.0; 3], Tone::AcesLuminance)[0])).abs() < 1e-6
    );
    assert!(clear.r / 0.5 > 7.0, "white is about 7.2 exposed: {clear:?}");
}

#[test]
fn every_curve_shows_middle_grey_as_the_default_does_and_takes_lit_skin_to_white_unclipped() {
    use crate::host::gui::mesh::Tone;
    // ADR-917: a scene's exposure means the same under every `:tone` (18% grey shown alike);
    // skin lit past the display's top (a hard light on a cheek: red 1.6 times its luminance)
    // keeps its red under 1 on AgX and PBR Neutral, where ADR-830's moves it to white and clips
    // it, and neither shifts its hue toward yellow as a per-channel filmic curve does
    let grey = |tone| {
        let shown = finish::tone([0.18; 3], tone);
        0.2126 * shown[0] + 0.7152 * shown[1] + 0.0722 * shown[2]
    };
    let default = grey(Tone::AcesLuminance);
    for (name, tone) in Tone::ALL {
        assert!(
            (grey(tone) - default).abs() < 1e-4,
            ":{name} shows middle grey at {} against {default}",
            grey(tone)
        );
    }
    // her lit cheek: the brightest twentieth of Amy's skin under a hard side light, path traced
    // (brood `gui/path-trace`, 256 samples, 2026-12-08), at exposure 1
    let cheek = [1.589, 1.031, 0.744];
    let aces = finish::tone(cheek, Tone::AcesLuminance);
    assert!(aces[0] >= 1.0, "ADR-830's clips her red: {aces:?}");
    let hue = |colour: [f32; 3]| (colour[1] - colour[2]) / (colour[0] - colour[2]).max(1e-6);
    for tone in [Tone::Agx, Tone::PbrNeutral] {
        let shown = finish::tone(cheek, tone);
        assert!(shown[0] < 0.99, "{tone:?} clips her red: {shown:?}");
        assert!(
            shown[0] > shown[1] && shown[1] > shown[2],
            "{tone:?} keeps her skin's order of channels: {shown:?}"
        );
        // the green's place between the blue and the red: her hue, kept within 0.12 of the
        // light's own (a per-channel ACES moves it 0.2 toward yellow)
        assert!(
            (hue(shown) - hue(cheek)).abs() < 0.12,
            "{tone:?} moves her hue: {} against {}",
            hue(shown),
            hue(cheek)
        );
    }
}

#[test]
fn the_temporal_resolve_validates_and_the_colour_pass_writes_the_motion_it_reads() {
    // ADR-884: the resolve and the finish pass over light one sample a pixel validate; the mesh
    // shader's entries for a temporal scene exist, each writing its motion where the colour pass's
    // pipelines put the velocity target (location 2: after the skin's scattering light), the
    // fibres' beside their colour sum; the uniforms' new fields where `scene_words` and
    // `draw_uniform` pack them
    let capabilities = wgpu::naga::valid::Capabilities::default();
    validate_wgsl(&temporal::temporal_source(), capabilities);
    validate_wgsl(&finish::resolved_finish_source(), capabilities);
    assert!(finish::finish_source().contains("fn fs_seen_weighted("));
    for wanted in [
        "fn fs_mesh_moving(",
        "fn fs_mesh_scattered_moving(",
        "fn fs_hair_front_moving(",
        "fn fs_hair_front_scattered_moving(",
        "fn fs_fibre_front_moving(",
        "@location(2) motion: vec4<f32>,",
        "@location(13) previous_clip: vec4<f32>,",
        "let now = fragment.clip.xy - scene.temporal.xy;",
        "previous_model: mat4x4<f32>,",
        "previous_view_proj: mat4x4<f32>,",
    ] {
        assert!(MESH_SRC.contains(wanted), "MESH_SRC lacks `{wanted}`");
    }
    assert!(
        temporal::temporal_source().contains("textureLoad(velocity, there, 0)"),
        "the resolve reads the motion the colour pass writes"
    );
    // `previous_model` starts where `draw_uniform` leaves its zeros for it
    let module = wgpu::naga::front::wgsl::parse_str(MESH_SRC).expect("parses");
    let mut layouter = wgpu::naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).expect("lays out");
    let draw_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("DrawU"))
        .expect("DrawU");
    let wgpu::naga::TypeInner::Struct { members, .. } = &draw_type.1.inner else {
        panic!("DrawU is a struct");
    };
    let offset = |name: &str| {
        members
            .iter()
            .find(|member| member.name.as_deref() == Some(name))
            .map(|member| member.offset as usize)
            .expect("a member")
    };
    assert_eq!(offset("previous_model"), temporal::DRAW_MOTION_AT);
    assert_eq!(offset("previous"), temporal::DRAW_MOTION_AT + 64);
    let scene_type = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("SceneU"))
        .expect("SceneU");
    let wgpu::naga::TypeInner::Struct {
        members: scene_members,
        span,
    } = &scene_type.1.inner
    else {
        panic!("SceneU is a struct");
    };
    let temporal_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("temporal"))
        .map(|member| member.offset)
        .expect("SceneU::temporal");
    // only the `:keep-off` capsules (ADR-890), the environment's two vec4s (ADR-892) and its
    // backdrop's matrix and vec4 (ADR-893) follow it, to the struct's end
    let keep_off_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("keep_off_count"))
        .map(|member| member.offset)
        .expect("SceneU::keep_off_count");
    assert_eq!(
        temporal_at + 16,
        keep_off_at,
        "SceneU::keep_off follows temporal"
    );
    let environment_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("environment"))
        .map(|member| member.offset)
        .expect("SceneU::environment");
    assert_eq!(
        keep_off_at as usize + 16 + scenes::KEEP_OFF_MOST * 32,
        environment_at as usize,
        "SceneU's environment follows its keep-off capsules"
    );
    // … and the backdrop's camera inverse and settings (ADR-893) end it
    let unproject_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("environment_unproject"))
        .map(|member| member.offset)
        .expect("SceneU::environment_unproject");
    assert_eq!(
        environment_at as usize + 32,
        unproject_at as usize,
        "SceneU's backdrop follows its environment"
    );
    // … then the screen reflections' last camera and settings (ADR-897) end it
    let ssr_previous_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("ssr_previous"))
        .map(|member| member.offset)
        .expect("SceneU::ssr_previous");
    assert_eq!(
        unproject_at as usize + 80,
        ssr_previous_at as usize,
        "SceneU's screen reflections follow its backdrop"
    );
    // … then the screen-space global illumination's settings (ADR-898) end it
    let ssgi_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("ssgi"))
        .map(|member| member.offset)
        .expect("SceneU::ssgi");
    assert_eq!(
        ssr_previous_at as usize + 64 + 16 + 16,
        ssgi_at as usize,
        "SceneU's screen-space global illumination follows its screen reflections"
    );
    // … then the fog's grid (ADR-900) ends it
    let fog_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("fog_forward"))
        .map(|member| member.offset)
        .expect("SceneU::fog_forward");
    assert_eq!(
        ssgi_at as usize + 16,
        fog_at as usize,
        "SceneU's fog follows its screen-space global illumination"
    );
    // … then the hair's thinning a shadow view (ADR-963) ends it
    let hair_thin_at = scene_members
        .iter()
        .find(|member| member.name.as_deref() == Some("hair_thin"))
        .map(|member| member.offset)
        .expect("SceneU::hair_thin");
    assert_eq!(
        fog_at as usize + super::fog::SCENE_WORDS * 4,
        hair_thin_at as usize,
        "SceneU's hair thinning follows its fog"
    );
    assert_eq!(
        hair_thin_at as usize + crate::host::gui::mesh::MAX_SHADOW_VIEWS * 4,
        *span as usize,
        "SceneU ends in its hair thinning"
    );
    // a temporal scene's words, up to its capsules, end in last frame's camera, its eye and
    // the jitter in pixels down
    let temporal_end = (temporal_at as usize + 16) / 4;
    let mut scene = scenes::bare_scene();
    scene.w = 64.0;
    scene.h = 64.0;
    let motion = temporal::SceneMotion {
        previous_view_proj: [2.0; 16],
        previous_eye: [1.0, 2.0, 3.0],
        step: [0.25, 0.125],
        turn: 7.0,
        occlusion_turns: [0.0, 0.0],
        texture_bias: -1.0,
        resolving: true,
    };
    let words = scenes::scene_words_for_tests(&scene, Some(&motion));
    let last: Vec<f32> = words[temporal_end - 24..temporal_end]
        .iter()
        .map(|word| f32::from_bits(*word))
        .collect();
    assert_eq!(last[..16], [2.0; 16]);
    assert_eq!(last[16..20], [1.0, 2.0, 3.0, 1.0]);
    // (and the mip levels its textures are read finer by, drawn smaller, ADR-901)
    assert_eq!(last[20..24], [0.25, -0.125, 1.0, -1.0]);
    let still = scenes::scene_words_for_tests(&scene, None);
    assert!(
        still[temporal_end - 24..temporal_end]
            .iter()
            .all(|word| *word == 0)
    );
}
