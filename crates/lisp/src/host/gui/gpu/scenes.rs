//! 3D scenes on the device (ADR-786): the meshes `gui-mesh` uploaded, as vertex, index and
//! morph buffers; the pipelines that skin, morph and shade them (`MESH_SRC`, the WGSL twin of
//! `host::gui::mesh`'s shading model); and the targets each `[:scene …]` op of a frame renders
//! into — 4× multisampled linear light with a depth buffer, finished (toned sample by sample,
//! averaged, encoded: `finish.rs`, ADR-859) into a picture the textured pipeline then draws where
//! the op stands, premultiplied, like a smooth sprite.

use super::*;
use crate::host::gui::mesh::{
    Bounds, Draw, EmitterPlan, LightKind, MAX_EMITTERS, MAX_EYES, MAX_LIGHTS, MAX_SHADOW_VIEWS,
    Mesh, MeshBounds, Morph, SKIN_TABLE_HEIGHT, SKIN_TABLE_WIDTH, Scene, ShadowArrays, ShadowPlan,
    Surface, add_morphs_packed, draw_bounds, emitter_plan, morphs_move_any, shadow_plan,
    skin_table, transform, union,
};

/// Floats a vertex: position 3, normal 3, uv 2, tangent 4, joints 4 (as u32), weights 4,
/// curvature 1.
pub(super) const VERTEX_FLOATS: usize = 43;
/// A posed vertex in a scene's posed buffer: five vec4 (place, normal, tangent as the contact
/// passes leave them; place and normal as skinned, ADR-846), `POSED_STRIDE` in `MESH_SRC`.
pub(super) const POSED_BYTES: u64 = 80;
/// A kept strand point's words in the posed buffer (ADR-921, ADR-923): its centre (and its baked
/// self-shadow's first word), its direction, how far it moved since last frame and its
/// self-shadow's direction, then where it lies along its strand, its strand's value and UV span
/// (ADR-931), five vec4 (`KEPT_STRAND_VEC4S` in the shader), in a range of whole posed vertices'
/// room (`kept_strand_room`).
const KEPT_STRAND_BYTES: u64 = 80;

/// How many posed vertices' room `points` kept strand points take (ADR-921).
fn kept_strand_room(points: u32) -> u32 {
    (u64::from(points) * KEPT_STRAND_BYTES).div_ceil(POSED_BYTES) as u32
}

/// Whether a draw of `material` has its strands' points posed and kept once a frame by
/// `cs_strand_kept` (ADR-921, ADR-923): every strand surface (an eye's optics excepted), kept off
/// the scene's `:keep-off` capsules and laid against its `:clamp-planes` there when it has them.
fn kept_strands(material: &crate::host::gui::mesh::Material) -> bool {
    material.surface == Surface::Strands && material.eye_optics().is_none()
}

/// Whether `mesh` is a strand mesh of two vertices a point (b3d's: both at the point, the same in
/// every attribute but the side the shader spreads them to, `uv.x`), so `cs_strand_kept` poses
/// each pair once (ADR-923): vertex `2k` and `2k + 1` alike.
fn paired_points(mesh: &Mesh) -> bool {
    let count = mesh.positions.len();
    let same = |a: usize, b: usize| {
        mesh.positions[a] == mesh.positions[b]
            && mesh.normals.get(a) == mesh.normals.get(b)
            && mesh.uvs.get(a).map(|uv| uv[1]) == mesh.uvs.get(b).map(|uv| uv[1])
            && mesh.joints.get(a) == mesh.joints.get(b)
            && mesh.weights.get(a) == mesh.weights.get(b)
            && mesh.joints1.get(a) == mesh.joints1.get(b)
            && mesh.weights1.get(a) == mesh.weights1.get(b)
            && mesh.centres.get(a) == mesh.centres.get(b)
            && mesh.loose_weight.get(a) == mesh.loose_weight.get(b)
            && mesh.tangents.as_ref().map(|tangents| tangents[a])
                == mesh.tangents.as_ref().map(|tangents| tangents[b])
    };
    count >= 2
        && count.is_multiple_of(2)
        && mesh.morphs.is_empty()
        && (0..count / 2).all(|point| same(point * 2, point * 2 + 1))
}

/// A `:fibres` mesh casts its shadow from one strand in this many (its triangles ordered by each
/// strand's random number, so the first share is an even choice), each drawn this many times as
/// wide, so the shadow covers as much (ADR-813): the shadow pass was most of a head's cost.
pub(super) const FIBRE_SHADOW_SHARE: u32 = 8;
/// The most times fewer than `FIBRE_SHADOW_SHARE`'s share of a `:fibres` mesh's strands a shadow
/// view's opacity maps draw, each as many times wider again (`opacity_thinning`, ADR-963): a
/// thirty-second of her strands, a thousand or more of a woman's long hair.
pub(super) const FIBRE_SHADOW_THINNEST: f32 = 4.0;
/// The side of a scene's hair opacity maps (ADR-827), one layer a shadow view whatever its own
/// resolution: hair's density through the light is smooth, so it needs fewer texels than a
/// depth does. Its four slices behind the nearest hair are `HAIR_SLICES` in the shader. 512
/// (ADR-927): at 1024 a texel was about half a millimetre at her head against strands drawn some
/// 3 mm wide into it, and the maps' passes, bound by their pixels, cost a close view 9 to 11 ms;
/// at 512 they cost 5.6, and what she looks like moves by at most 24 of 255 in a channel.
pub(super) const HAIR_OPACITY_SIDE: u32 = 512;
const HAIR_OPACITY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The hair's opacity pyramid (ADR-879, `HAIR_PYRAMID_SRC`): level 0 a texel each 2×2 of the
/// opacity maps, `HAIR_PYRAMID_LEVELS` levels (the shader's constant of that name), the last one's
/// texels as wide as the widest penumbra reaches each way (16 of the maps' texels). Full floats:
/// a texel's first number is a distance in metres that the receiver takes its own from to within
/// the first slice's 2 cm, and a half float at a few metres steps by millimetres; the format is
/// also one a compute pass may write on every device.
pub(super) const HAIR_PYRAMID_LEVELS: u32 = 5;
const HAIR_PYRAMID_SIDE: u32 = HAIR_OPACITY_SIDE / 2;
const HAIR_PYRAMID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
/// The `SceneU` uniform (each shadow view says where its map is kept, ADR-800, and where its hair
/// can be, ADR-827; its `:keep-off` capsules last, ADR-890), padded to
/// the dynamic-offset alignment (6400 since the fog's grid, ADR-900; 8960 since a scene takes
/// 128 capsules, `KEEP_OFF_MOST`; 9472 since a shadow view says where its hair's maps lie, ADR-983).
pub(super) const SCENE_BYTES: u64 = 9472;
/// The most `:keep-off` capsules a scene's strands are kept out of (ADR-890; `SceneU::keep_off`).
pub(super) const KEEP_OFF_MOST: usize = crate::host::gui::mesh::KEEP_OFF_MOST;
/// The `DrawU` uniform (560 bytes since a `:fibres` surface's dye, ADR-880; past the 512 it had
/// filled since a skin's flush, ADR-876), padded to the dynamic-offset alignment.
pub(super) const DRAW_BYTES: u64 = 768;
/// The sampled textures a fragment of the mesh pipeline reads with a skin's flush map among them
/// (ADR-876): one over wgpu's baseline of 16, asked of the adapter where it has it
/// (`setup::request_device`); a device without it draws no flush (`shaders::mesh_source`). And
/// the sky through the hair's box (ADR-958), one more: 18.
pub(crate) const MESH_SAMPLED_TEXTURES: u32 = 18;
/// The sampled textures with the flush map but not the hair's sky (ADR-876).
pub(crate) const FLUSH_SAMPLED_TEXTURES: u32 = 17;
/// The storage buffers a fragment of the mesh pipeline reads with the shadow maps' ranges (ADR-929)
/// and the soft shadows' mask (ADR-957) among them, in the fibres' group (the scene's, and their
/// layers): two over wgpu's baseline of 8, asked of the adapter where it has them
/// (`setup::request_device`). A device with one fewer has no mask, and every fragment runs its
/// own soft shadows; with two fewer every soft shadow is also filtered whole
/// (`shaders::mesh_source`).
pub(crate) const MESH_STORAGE_BUFFERS: u32 = 10;
/// … and with the ranges alone.
pub(crate) const MESH_STORAGE_BUFFERS_WITHOUT_MASK: u32 = 9;
/// The samples a pixel the scene is drawn with where the adapter cannot do eight (ADR-799).
const FALLBACK_SAMPLES: u32 = 4;
/// The scene's light (ADR-859): linear, after `:exposure`, premultiplied by
/// coverage, so every blend and the resolve add light; half floats hold it past the display's
/// top. `finish.rs` tones it into the picture.
pub(super) const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
use super::local_exposure::{LocalExposurePasses, LocalExposureTarget};
pub(super) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Premultiplied alpha over what is there: a blended surface (hair) onto the scene.
const PREMULTIPLIED_OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// The last frame's first scene as `gui/posed` copies it (ADR-954): its posed buffer and where each
/// of its draws lies in it (None where not pressed), and the palette buffer and where each of its
/// palettes lies in it (first matrix, matrices), after its contact pass and cords (ADR-955).
pub(super) struct LastPosed {
    pub(super) posed: wgpu::Buffer,
    pub(super) ranges: Vec<Option<(u32, u32)>>,
    pub(super) palette: wgpu::Buffer,
    pub(super) palettes: Vec<(u32, u32)>,
}

/// A mesh on the device.
pub(super) struct GpuMesh {
    /// Its vertices, `VERTEX_FLOATS` floats each. A strand mesh stored once a point (`points`,
    /// ADR-960) has none until a draw drawn from them asks (`MeshGpu::expand_strands`).
    vertices: Option<wgpu::Buffer>,
    /// A strand mesh's points, `STRAND_POINT_WORDS` words each (`strand_points`, ADR-960): what
    /// `cs_strand_kept` reads, and the fibres' passes draw it by its vertex index alone.
    points: Option<wgpu::Buffer>,
    indices: wgpu::Buffer,
    index_count: u32,
    vertex_count: u32,
    /// Its morph targets, sparse: a frame blends a draw's into the offsets its vertices read.
    morphs: Vec<Morph>,
    has_tangents: bool,
    skinned: bool,
    /// Its vertices turn about their centres of rotation (ADR-814): it has `:centres`.
    turning: bool,
    /// Where its vertices can be, to fit shadow maps as the CPU painter fits them.
    bounds: MeshBounds,
    /// Its softness and garment cover a vertex, two floats (ADR-805, ADR-839), when it has either.
    softness: Option<wgpu::Buffer>,
    /// Whether it has a softness of its own (the ring and the press read it), and a garment cover.
    has_softness: bool,
    has_cover: bool,
    /// For a mesh that can be pressed: its part of its scene's ring (ADR-822, ADR-852).
    ring: Option<MeshRing>,
    /// For a mesh that can be pressed and has a cage: its part of its scene's Delta Mush (ADR-951).
    cage: Option<MeshCage>,
    /// Which upload of its handle this is: a scene ring composed from an earlier one is stale.
    serial: u64,
    /// For a garment's mesh: the vertex count of the skin its vertices pair with, when they do
    /// (ADR-846; the pairs ride in its vertex buffer).
    skin_vertex_count: Option<u32>,
    /// How many of its vertices a leading part of its indices uses (ADR-921): entry `k` those the
    /// leading `(k + 1) / REACH_STEPS` of them use, counted in the order they are first used. A
    /// mesh with no skin pairs holds that order in its vertices' words 36 (the skin pairs' place,
    /// ADR-846): `cs_strand_kept`'s k-th invocation keeps the k-th vertex of it, so a strand draw
    /// whose passes draw a leading part of it (ADR-881, ADR-813) has only those vertices kept.
    /// Empty for a mesh with skin pairs (every vertex kept).
    reach: Vec<u32>,
    /// Whether that order is its points' own (ADR-970), so `reach` is also how many leading
    /// points' room a draw of a leading part needs.
    in_drawn_order: bool,
    /// Two vertices a point, alike but for their side (`paired_points`, ADR-923): its reach and
    /// first-use order are of its points, and `cs_strand_kept` poses each point once.
    paired: bool,
    /// Its strands as curves (ADR-931), when it is paired and every triangle of it lies between
    /// two neighbouring points of one strand: what `vs_fibre_curve` draws in place of its indices.
    curve: Option<StrandCurve>,
}

impl GpuMesh {
    /// Its vertex buffer. A mesh stored once a point has one only once a draw drawn from it has
    /// asked (`MeshGpu::expand_strands` runs before any pass of a frame binds it), so a pass that
    /// reaches here without one is a fault in that frame's plan.
    fn vertex_buffer(&self) -> &wgpu::Buffer {
        self.vertices.as_ref().expect(
            "a strand mesh stored once a point drawn from its vertices before they were made",
        )
    }
}

/// A strand mesh stored once a point made back into its vertices (ADR-960): what a draw drawn from
/// its vertex buffer reads, word for word the vertex-at-a-time upload's (`strand_points`). Its own
/// module, two bindings: the points, and the vertices it writes; and how many vertices and points.
const STRAND_EXPAND_WGSL: &str = r#"
@group(0) @binding(0) var<storage, read> points: array<u32>;
@group(0) @binding(1) var<storage, read_write> vertices: array<u32>;
@group(0) @binding(2) var<uniform> counts: vec4<u32>;

const POINT_WORDS: u32 = 29u;
const VERTEX_WORDS: u32 = 43u;

@compute @workgroup_size(64)
fn cs_strand_expand(@builtin(global_invocation_id) id: vec3<u32>) {
    // (vertices beyond 65535 workgroups go on in rows, `counts.z` vertices a row)
    let vertex = id.y * counts.z + id.x;
    if (id.x >= counts.z || vertex >= counts.x) {
        return;
    }
    let point = vertex / 2u;
    let at = point * POINT_WORDS;
    let out = vertex * VERTEX_WORDS;
    // place, direction
    for (var word = 0u; word < 6u; word++) {
        vertices[out + word] = points[at + word];
    }
    // its side (b3d's: -1 then 1) and how far along its strand
    vertices[out + 6u] = bitcast<u32>(select(-1.0, 1.0, (vertex & 1u) != 0u));
    vertices[out + 7u] = points[at + 25u];
    // baked visibility, the tangent's place
    for (var word = 0u; word < 4u; word++) {
        vertices[out + 8u + word] = points[at + 6u + word];
    }
    // its first four joints, a word each, and weights
    let joints = points[at + 10u];
    let joints_more = points[at + 11u];
    vertices[out + 12u] = joints & 65535u;
    vertices[out + 13u] = joints >> 16u;
    vertices[out + 14u] = joints_more & 65535u;
    vertices[out + 15u] = joints_more >> 16u;
    for (var word = 0u; word < 4u; word++) {
        vertices[out + 16u + word] = points[at + 14u + word];
    }
    // its strand's value, centre, its UVs again as its second, all its draw's lag, no standoff
    vertices[out + 20u] = points[at + 26u];
    vertices[out + 21u] = points[at + 22u];
    vertices[out + 22u] = points[at + 23u];
    vertices[out + 23u] = points[at + 24u];
    vertices[out + 24u] = vertices[out + 6u];
    vertices[out + 25u] = vertices[out + 7u];
    vertices[out + 26u] = bitcast<u32>(1.0);
    vertices[out + 27u] = 0u;
    // its second four joints and weights
    let joints1 = points[at + 12u];
    let joints1_more = points[at + 13u];
    vertices[out + 28u] = joints1 & 65535u;
    vertices[out + 29u] = joints1 >> 16u;
    vertices[out + 30u] = joints1_more & 65535u;
    vertices[out + 31u] = joints1_more >> 16u;
    for (var word = 0u; word < 4u; word++) {
        vertices[out + 32u + word] = points[at + 18u + word];
    }
    // word 36: the vertex-th point of the first-use order, for the leading points' count of
    // vertices (`first_use_order`); 37 its point's neighbours; no carrying skin; no UV span
    vertices[out + 36u] = select(0u, points[vertex * POINT_WORDS + 27u], vertex < counts.y);
    vertices[out + 37u] = points[at + 28u];
    for (var word = 38u; word < 43u; word++) {
        vertices[out + word] = 0u;
    }
}
"#;

/// The pass that makes a stored strand mesh's vertices back from its points (ADR-960).
struct StrandExpand {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl StrandExpand {
    fn new(device: &wgpu::Device) -> StrandExpand {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("strand expand"),
            source: wgpu::ShaderSource::Wgsl(STRAND_EXPAND_WGSL.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("strand expand"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Storage { read_only: true }),
                entry(1, wgpu::BufferBindingType::Storage { read_only: false }),
                entry(2, wgpu::BufferBindingType::Uniform),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("strand expand"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("strand expand"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_strand_expand"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        StrandExpand { layout, pipeline }
    }

    /// `mesh`'s vertex buffer made from its points in `encoder`, before anything after it there
    /// reads it.
    fn expand(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        mesh: &mut GpuMesh,
    ) {
        let Some(points) = mesh.points.as_ref() else {
            return;
        };
        let vertices = buffer(
            device,
            "mesh vertices",
            u64::from(mesh.vertex_count) * VERTEX_FLOATS as u64 * 4,
            // (copied out by its test)
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        const GROUP: u32 = 64;
        const MOST_GROUPS: u32 = 65535;
        let groups = mesh.vertex_count.div_ceil(GROUP);
        let row_groups = groups.clamp(1, MOST_GROUPS);
        let rows = groups.div_ceil(row_groups).max(1);
        let counts = buffer(
            device,
            "strand expand counts",
            16,
            wgpu::BufferUsages::UNIFORM,
        );
        queue.write_buffer(
            &counts,
            0,
            &words_bytes(&[
                mesh.vertex_count,
                mesh.vertex_count / 2,
                row_groups * GROUP,
                0,
            ]),
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("strand expand"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: points.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: vertices.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: counts.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("strand expand"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(row_groups, rows, 1);
        }
        mesh.vertices = Some(vertices);
    }
}

/// A strand mesh's segments for `vs_fibre_curve` (ADR-931): its triangles again, a segment cut
/// into as many pieces as it bends, each index the code `strand_curve` gives it.
struct StrandCurve {
    indices: wgpu::Buffer,
    index_count: u32,
    /// How many of its points a leading part of its codes reads, as `GpuMesh::reach` of its
    /// indices (`curve_reach`): not the same points, bent segments taking more codes.
    reach: Vec<u32>,
    /// Its segments' mean length at rest (metres): a draw is curved where it is long on screen.
    segment_length: f32,
}

/// The most pieces a segment of a strand is cut into (ADR-931): one more each
/// `STRAND_CURVE_TURN` its strand turns at either end, at rest.
pub(super) const STRAND_CURVE_PIECES: u32 = 4;
/// The turn at a strand's point, in radians, each further piece of its segments stands for: 20°.
const STRAND_CURVE_TURN: f32 = 0.35;

/// A paired strand mesh drawn as curves (ADR-931): the codes `vs_fibre_curve` reads in place of
/// its indices, and each point's neighbours as `strand_curve_tangent` reads them (1 a point before it
/// on its strand, 2 one after, 4 a curve's point at all; in its vertices' word 37). None unless
/// every triangle lies between point `p` and point `p + 1` (b3d's strands: a strand's points in
/// a row, two vertices a point, ADR-923). Each segment is cut into `n` pieces, 1 …
/// `STRAND_CURVE_PIECES` by how far its strand turns at its ends at rest, so a straight run stays
/// one. A vertex at a point is coded `p · 64 + side` (shared by the segments meeting there, as the
/// ribbon's vertices are); one inside a segment `p · 64 + n · 8 + j · 2 + side`, the j-th of its
/// n − 1 inner points; `side` 1 on the ribbon's positive side (its `uv.x`). Each piece is the
/// segment's triangles with their ends moved to the piece's, so winding and order are kept and a
/// leading share of the codes is about the same share of strands.
fn strand_curve(mesh: &Mesh) -> Option<(Vec<u32>, Vec<f32>, f32)> {
    let points = mesh.positions.len() / 2;
    if points < 2
        || points >= 1 << 26
        || mesh.indices.is_empty()
        || mesh.uvs.len() != mesh.positions.len()
    {
        return None;
    }
    let mut begins = vec![false; points];
    for triangle in mesh.indices.chunks(3) {
        if triangle.len() != 3 {
            return None;
        }
        let first = triangle.iter().map(|index| *index as usize / 2).min()?;
        let last = triangle.iter().map(|index| *index as usize / 2).max()?;
        if last != first + 1 || last >= points {
            return None;
        }
        begins[first] = true;
    }
    let at = |point: usize| mesh.positions[point * 2];
    let chord = |from: usize, to: usize| {
        let [a, b] = [at(from), at(to)];
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
    };
    // (how far the strand turns at `point`: between the chords in and out of it, 0 at its ends)
    let turn = |point: usize| -> f32 {
        if point == 0 || !begins[point - 1] || !begins[point] {
            return 0.0;
        }
        let [inward, outward] = [chord(point - 1, point), chord(point, point + 1)];
        let dot = inward[0] * outward[0] + inward[1] * outward[1] + inward[2] * outward[2];
        let lengths = (inward.iter().map(|value| value * value).sum::<f32>()
            * outward.iter().map(|value| value * value).sum::<f32>())
        .sqrt();
        if lengths <= 0.0 {
            0.0
        } else {
            (dot / lengths).clamp(-1.0, 1.0).acos()
        }
    };
    let mut codes = Vec::with_capacity(mesh.indices.len() * 2);
    let mut length = 0.0f64;
    for triangle in mesh.indices.chunks(3) {
        let first = triangle
            .iter()
            .map(|index| *index as usize / 2)
            .min()
            .unwrap_or(0);
        length += f64::from(
            chord(first, first + 1)
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt(),
        );
        let pieces = ((turn(first).max(turn(first + 1)) / STRAND_CURVE_TURN).ceil() as u32)
            .clamp(1, STRAND_CURVE_PIECES);
        // (a vertex at the piece's `step`-th point of the segment: its own point at 0 and n)
        let code = |step: u32, positive: bool| -> u32 {
            let side = u32::from(positive);
            match step {
                0 => ((first as u32) << 6) | side,
                step if step == pieces => ((first as u32 + 1) << 6) | side,
                step => ((first as u32) << 6) | (pieces << 3) | (step << 1) | side,
            }
        };
        for piece in 0..pieces {
            codes.extend(triangle.iter().map(|index| {
                let end = *index as usize / 2 != first;
                code(piece + u32::from(end), mesh.uvs[*index as usize][0] >= 0.0)
            }));
        }
    }
    let neighbours = (0..points)
        .map(|point| {
            let before = point > 0 && begins[point - 1];
            (4 | u32::from(before) | (u32::from(begins[point]) << 1)) as f32
        })
        .collect();
    Some((
        codes,
        neighbours,
        (length / (mesh.indices.len() / 3) as f64) as f32,
    ))
}

/// The steps of `GpuMesh::reach` (ADR-921).
const REACH_STEPS: usize = 256;

/// `indices`' vertices in the order they are first used (those no index names after them), and
/// that order's reach, as `GpuMesh::reach` holds it (ADR-921): entry `k` how many of the order's
/// vertices the leading `(k + 1) / REACH_STEPS` of the indices use. With `paired`, of their points,
/// two vertices a point (ADR-923).
/// Words a strand mesh stored once a point keeps a point (ADR-960, the shader's
/// `STRAND_POINT_WORDS`, `point_vertex`): place 3, direction 3, baked visibility 4, eight joints
/// two to a word 4, eight weights 8, centre 3, along its strand 1, its strand's value 1, the point
/// its first-use order puts in this place 1, its neighbours on its strand 1.
pub(super) const STRAND_POINT_WORDS: usize = 29;

/// A paired strand `mesh` with its points numbered in the order its indices first use them
/// (ADR-970), so the points a leading share of its strands uses are its leading points and a far
/// draw keeps room for no others. None when they are so already, or when numbering them so would
/// part a strand's points, which its curve reads side by side (ADR-931).
fn in_drawn_order(mesh: &Mesh) -> Option<Mesh> {
    let points = mesh.positions.len() / 2;
    let (order, _) = first_use_order(&mesh.indices, mesh.positions.len(), true);
    if order.len() != points || (0u32..).zip(&order).all(|(place, &point)| place == point) {
        return None;
    }
    let mut place_of = vec![0u32; points];
    for (place, &point) in (0u32..).zip(&order) {
        place_of[point as usize] = place;
    }
    let placed = |index: u32| place_of[index as usize / 2] * 2 + index % 2;
    let together = mesh.indices.as_chunks::<3>().0.iter().all(|triangle| {
        let least = |indices: [u32; 3]| indices.map(|index| index / 2).into_iter().min();
        let most = |indices: [u32; 3]| indices.map(|index| index / 2).into_iter().max();
        let now = triangle.map(placed);
        least(now).zip(most(now)).map(|(a, b)| b - a)
            == least(*triangle).zip(most(*triangle)).map(|(a, b)| b - a)
    });
    if !together {
        return None;
    }
    fn moved<T: Copy>(values: &[T], order: &[u32]) -> Vec<T> {
        if values.is_empty() {
            return Vec::new();
        }
        order
            .iter()
            .flat_map(|&point| [2 * point as usize, 2 * point as usize + 1])
            .map(|index| values[index])
            .collect()
    }
    // (what a mesh stored once a point may carry, `strand_points`; its other fields are empty)
    Some(Mesh {
        positions: moved(&mesh.positions, &order),
        normals: moved(&mesh.normals, &order),
        uvs: moved(&mesh.uvs, &order),
        uvs2: moved(&mesh.uvs2, &order),
        tangents: mesh
            .tangents
            .as_ref()
            .map(|tangents| moved(tangents, &order)),
        joints: moved(&mesh.joints, &order),
        weights: moved(&mesh.weights, &order),
        joints1: moved(&mesh.joints1, &order),
        weights1: moved(&mesh.weights1, &order),
        curvature: moved(&mesh.curvature, &order),
        centres: moved(&mesh.centres, &order),
        indices: mesh.indices.iter().map(|&index| placed(index)).collect(),
        ..mesh.clone()
    })
}

/// Whether `mesh` can be stored once a point (`strand_points`): a paired strand mesh whose two
/// vertices a point are side -1 and side 1, with nothing a point record leaves out.
fn stored_by_point(mesh: &Mesh, paired: bool) -> bool {
    let count = mesh.positions.len();
    let sides = mesh.uvs.len() == count
        && (0..count / 2)
            .all(|point| mesh.uvs[2 * point][0] == -1.0 && mesh.uvs[2 * point + 1][0] == 1.0);
    let left_out = !mesh.morphs.is_empty()
        || !mesh.skin_pairs.is_empty()
        || mesh.uvs2 != mesh.uvs
        || !mesh.loose_weight.is_empty()
        || !mesh.standoff.is_empty()
        || !mesh.uv_span.is_empty()
        || !mesh.softness.is_empty()
        || !mesh.cover.is_empty()
        || !mesh.push_colliders.is_empty();
    paired && sides && !left_out && count > 0
}

/// `mesh` stored once a point (ADR-960), when it is a strand mesh whose two vertices a point
/// (`paired`) differ only in their side, vertex `2k` side -1 and `2k + 1` side 1 (b3d's), and it
/// gives nothing a point record leaves out: no morphs, skin pairs, second UVs of its own (a mesh
/// that gives none has its first again, `Mesh::from_parts`), lag shares,
/// standoffs, UV spans, softness, cover or push colliders. Every word is the one its first vertex
/// has in the vertex-at-a-time upload, so a vertex buffer made back from it (`cs_strand_expand`)
/// is that upload's to the bit. `first_use` is its points' first-use order, `neighbours` each
/// point's on its strand (ADR-931), empty when it has none.
fn strand_points(
    mesh: &Mesh,
    paired: bool,
    first_use: &[u32],
    neighbours: &[f32],
) -> Option<Vec<u8>> {
    let points = mesh.positions.len() / 2;
    if !stored_by_point(mesh, paired) || first_use.len() != points {
        return None;
    }
    let mut words: Vec<u32> = Vec::with_capacity(points * STRAND_POINT_WORDS);
    let float = |value: f32| value.to_bits();
    for point in 0..points {
        let index = 2 * point;
        words.extend(mesh.positions[index].map(float));
        words.extend(mesh.normals[index].map(float));
        let tangent = mesh
            .tangents
            .as_ref()
            .map_or([1.0, 0.0, 0.0, 1.0], |tangents| tangents[index]);
        words.extend(tangent.map(float));
        let joints = mesh.joints.get(index).copied().unwrap_or([0u16; 4]);
        let joints1 = mesh.joints1.get(index).copied().unwrap_or([0u16; 4]);
        let pair = |low: u16, high: u16| u32::from(low) | (u32::from(high) << 16);
        words.extend([
            pair(joints[0], joints[1]),
            pair(joints[2], joints[3]),
            pair(joints1[0], joints1[1]),
            pair(joints1[2], joints1[3]),
        ]);
        let weights = if mesh.joints.is_empty() {
            [0.0f32; 4]
        } else {
            mesh.weights[index]
        };
        words.extend(weights.map(float));
        words.extend(
            mesh.weights1
                .get(index)
                .copied()
                .unwrap_or([0.0f32; 4])
                .map(float),
        );
        words.extend(
            mesh.centres
                .get(index)
                .unwrap_or(&mesh.positions[index])
                .map(float),
        );
        words.push(float(mesh.uvs[index][1]));
        words.push(float(mesh.curvature[index]));
        words.push(float(first_use[point] as f32));
        words.push(float(neighbours.get(point).copied().unwrap_or(0.0)));
    }
    Some(words_bytes(&words))
}

/// `mesh`'s vertices as the upload writes them, `VERTEX_FLOATS` words each: `first_use` its
/// first-use order (ADR-921) in the skin pairs' words of a mesh without them, `curve_neighbours`
/// each point's neighbours (ADR-931).
fn mesh_vertex_bytes(mesh: &Mesh, first_use: &[u32], curve_neighbours: &[f32]) -> Vec<u8> {
    let count = mesh.positions.len();
    let mut vertices = Vec::with_capacity(count * VERTEX_FLOATS * 4);
    for index in 0..count {
        let tangent = mesh
            .tangents
            .as_ref()
            .map_or([1.0, 0.0, 0.0, 1.0], |tangents| tangents[index]);
        let (joints, weights) = if mesh.joints.is_empty() {
            ([0u16; 4], [0.0f32; 4])
        } else {
            (mesh.joints[index], mesh.weights[index])
        };
        let mut floats = Vec::with_capacity(16);
        floats.extend_from_slice(&mesh.positions[index]);
        floats.extend_from_slice(&mesh.normals[index]);
        floats.extend_from_slice(&mesh.uvs[index]);
        floats.extend_from_slice(&tangent);
        vertices.extend(floats_bytes(&floats));
        vertices.extend(words_bytes(&joints.map(u32::from)));
        vertices.extend(floats_bytes(&weights));
        vertices.extend(mesh.curvature[index].to_le_bytes());
        // its centre of rotation (ADR-814; its own place when it has none, unread then)
        vertices.extend(floats_bytes(
            mesh.centres.get(index).unwrap_or(&mesh.positions[index]),
        ));
        // its second UV set (ADR-817)
        vertices.extend(floats_bytes(&mesh.uvs2[index]));
        // how much of its draw's lag it takes (ADR-823; all when the mesh gives none)
        vertices.extend(
            mesh.loose_weight
                .get(index)
                .copied()
                .unwrap_or(1.0)
                .to_le_bytes(),
        );
        // how far short of a contact's surface it stops (ADR-824; none when the mesh gives none)
        vertices.extend(
            mesh.standoff
                .get(index)
                .copied()
                .unwrap_or(0.0)
                .to_le_bytes(),
        );
        // its second four joints and weights (ADR-845; none, all weight 0, for four)
        let (joints1, weights1) = (
            mesh.joints1.get(index).copied().unwrap_or([0u16; 4]),
            mesh.weights1.get(index).copied().unwrap_or([0.0f32; 4]),
        );
        vertices.extend(words_bytes(&joints1.map(u32::from)));
        vertices.extend(floats_bytes(&weights1));
        // the skin it lies on, for a garment carried by it (ADR-846): three vertex indices as
        // floats (exact below 2^24) and their barycentric weights; weights 0: not carried
        let (skin, bary) = mesh
            .skin_pairs
            .get(index)
            .copied()
            .unwrap_or(([first_use.get(index).copied().unwrap_or(0), 0, 0], [0.0; 3]));
        let mut skin = skin.map(|vertex| vertex as f32);
        if let Some(neighbours) = curve_neighbours.get(index / 2) {
            skin[1] = *neighbours;
        }
        vertices.extend(floats_bytes(&skin));
        vertices.extend(floats_bytes(&bary));
        // how much surface a unit of its UVs spans on its island (ADR-865; none: 0)
        vertices.extend(
            mesh.uv_span
                .get(index)
                .copied()
                .unwrap_or(0.0)
                .to_le_bytes(),
        );
    }
    vertices
}

fn first_use_order(indices: &[u32], vertex_count: usize, paired: bool) -> (Vec<u32>, Vec<u32>) {
    let (indices, vertex_count): (Vec<u32>, usize) = if paired {
        (
            indices.iter().map(|index| index / 2).collect(),
            vertex_count / 2,
        )
    } else {
        (indices.to_vec(), vertex_count)
    };
    let indices = indices.as_slice();
    let mut seen = vec![false; vertex_count];
    let mut order = Vec::with_capacity(vertex_count);
    let mut reach = Vec::with_capacity(REACH_STEPS);
    let mut read = 0usize;
    for step in 0..REACH_STEPS {
        let end = (indices.len() * (step + 1)).div_ceil(REACH_STEPS);
        for &index in &indices[read..end] {
            if let Some(was) = seen.get_mut(index as usize)
                && !*was
            {
                *was = true;
                order.push(index);
            }
        }
        read = end;
        reach.push(order.len() as u32);
    }
    order.extend((0..vertex_count as u32).filter(|&index| !seen[index as usize]));
    (order, reach)
}

/// How many points of `first_use`'s order (`first_use_order`, paired) the leading
/// `(k + 1) / REACH_STEPS` of a strand curve's `codes` read (ADR-931): each code's point, and the
/// point after it where the code lies inside a segment.
fn curve_reach(codes: &[u32], first_use: &[u32]) -> Vec<u32> {
    let mut place = vec![0u32; first_use.len()];
    for (at, &point) in (0u32..).zip(first_use) {
        if let Some(slot) = place.get_mut(point as usize) {
            *slot = at;
        }
    }
    let mut reach = Vec::with_capacity(REACH_STEPS);
    let mut reached = 0u32;
    let mut read = 0usize;
    for step in 0..REACH_STEPS {
        let end = (codes.len() * (step + 1)).div_ceil(REACH_STEPS);
        for &code in &codes[read..end] {
            let first = code >> 6;
            let last = first + u32::from((code >> 3) & 7 != 0);
            for point in first..=last {
                reached = reached.max(place.get(point as usize).map_or(0, |at| at + 1));
            }
        }
        read = end;
        reach.push(reached);
    }
    reach
}

/// The leading `share` of `count` indices (or a curve's codes), whole triangles, that a `:fibres`
/// colour pass draws (ADR-881).
fn leading_share(count: u32, share: f32) -> u32 {
    if share < 1.0 {
        (((count as f32 * share).ceil() as u32).max(3) / 3 * 3).min(count)
    } else {
        count
    }
}

/// The points the leading `drawn` of `count` indices read, from their `reach`: the step holding
/// the drawn part's last index, rounded up, so it is at least as many.
fn reached(reach: &[u32], drawn: u32, count: u32) -> Option<u32> {
    let step = (drawn as usize * REACH_STEPS).div_ceil(count.max(1) as usize);
    reach
        .get(step.saturating_sub(1).min(REACH_STEPS - 1))
        .copied()
}

/// How many of `mesh`'s vertices a kept strand draw's passes reach this frame (ADR-921): the
/// fibres' colour passes draw the leading `strand_share` of its indices (ADR-881) and their
/// shadows the leading `FIBRE_SHADOW_SHARE`th (ADR-813), fewer by `shadow_thinning` (the least
/// any shadow view seeing the hair thins them by, ADR-963); every other strand draw is drawn whole.
fn kept_strand_reach(
    mesh: &GpuMesh,
    fibres: bool,
    casts: bool,
    strand_share: f32,
    shadow_thinning: f32,
) -> u32 {
    if !fibres || mesh.index_count == 0 || mesh.reach.is_empty() {
        return kept_points(mesh);
    }
    let colour = leading_share(mesh.index_count, strand_share);
    let shadow = if casts {
        let share = f64::from(FIBRE_SHADOW_SHARE) * f64::from(shadow_thinning.max(1.0));
        ((f64::from(mesh.index_count) / share).ceil() as u32).max(3) / 3 * 3
    } else {
        0
    };
    let drawn = colour.max(shadow).min(mesh.index_count);
    let all = kept_points(mesh);
    let straight = reached(&mesh.reach, drawn, mesh.index_count).unwrap_or(all);
    // (drawn as curves, the same share of its codes: their own points, ADR-931; whichever way it
    // is drawn, chosen after this. And one point more: a curve reads the point after its last
    // segment's, the next its indices first use)
    let curved = mesh.curve.as_ref().map_or(0, |curve| {
        let drawn = leading_share(curve.index_count, strand_share);
        reached(&curve.reach, drawn, curve.index_count)
            .unwrap_or(all)
            .saturating_add(1)
    });
    straight.max(curved).min(all)
}

/// The points' room a kept strand draw holds in its scene's posed buffer (ADR-970).
struct StrandRoom {
    /// The upload it was sized for (`GpuMesh::serial`).
    serial: u64,
    points: u32,
    /// How many renders in a row have needed less.
    less: u32,
}

impl StrandRoom {
    /// The room for a draw reaching `reach` of `mesh`'s points: the smallest halving of them all
    /// that holds it, so it changes a few times on the way to a camera and not every frame.
    fn needed(mesh: &GpuMesh, reach: u32) -> u32 {
        halved_to_hold(
            kept_points(mesh),
            if mesh.in_drawn_order { reach } else { u32::MAX },
        )
    }

    /// Grown to `needed` at once, shrunk to it after `HOLD_FRAMES` of needing less.
    fn settle(&mut self, serial: u64, needed: u32) -> u32 {
        if self.serial != serial || needed >= self.points {
            *self = StrandRoom {
                serial,
                points: needed,
                less: 0,
            };
        } else {
            self.less += 1;
            if self.less >= super::resident_maps::HOLD_FRAMES {
                self.points = needed;
                self.less = 0;
            }
        }
        self.points
    }
}

/// `all` halved, rounding up, as often as it still holds `reach`.
fn halved_to_hold(all: u32, reach: u32) -> u32 {
    let mut room = all;
    while room > 1 && room.div_ceil(2) >= reach {
        room = room.div_ceil(2);
    }
    room
}

/// How many points `cs_strand_kept` keeps of `mesh` at most: its vertices, or half of them when
/// they are two a point (ADR-923).
fn kept_points(mesh: &GpuMesh) -> u32 {
    if mesh.paired {
        mesh.vertex_count / 2
    } else {
        mesh.vertex_count
    }
}

/// What a pressed mesh brings to its scene's ring (ADR-822, ADR-852), built once at upload: its
/// vertices welded into points by rest position, each point's ring of neighbours, and each
/// point's rest place and normal. The scene composes every pressed draw's parts into one ring.
pub(super) struct MeshRing {
    /// Each vertex's point.
    welds: Vec<u32>,
    /// Each point's first vertex (where its posed place is read).
    reps: Vec<u32>,
    /// Each point's ring as a span of `ring` (`points + 1` offsets), and the rings (points).
    offsets: Vec<u32>,
    ring: Vec<u32>,
    /// Each point's rest place and its first vertex's normal.
    places: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
}

/// What a pressed mesh with a cage brings to its scene's Delta Mush (ADR-951), built once at upload:
/// each vertex's base-mesh parents and its strength, each base point's own vertex's rest place
/// (a base point with none has none: the smoothing fills it from its neighbours), and the cage's
/// edges, one for each edge point (two parents at ½): the base mesh's edges.
pub(super) struct MeshCage {
    parents: Vec<crate::host::gui::mesh::MushParents>,
    strength: Vec<f32>,
    /// (base point, its own vertex's rest place), a base point once.
    own: Vec<(u32, [f32; 3])>,
    edges: Vec<(u32, u32)>,
}

/// A mesh's cage (ADR-951), when it has one.
fn mesh_cage(mesh: &Mesh) -> Option<MeshCage> {
    if mesh.cage.is_empty() {
        return None;
    }
    let mut own = std::collections::BTreeMap::new();
    let mut edges = std::collections::BTreeSet::new();
    for (vertex, parents) in mesh.cage.iter().enumerate() {
        let [first, second, ..] = parents.points;
        let [first_share, second_share, third_share, _] = parents.shares;
        if first_share > 0.999 {
            own.entry(first).or_insert(mesh.positions[vertex]);
        } else if (first_share - 0.5).abs() < 1.0e-4
            && (second_share - 0.5).abs() < 1.0e-4
            && third_share == 0.0
            && first != second
        {
            edges.insert((first.min(second), first.max(second)));
        }
    }
    Some(MeshCage {
        parents: mesh.cage.clone(),
        strength: mesh.mush_strength.clone(),
        own: own.into_iter().collect(),
        edges: edges.into_iter().collect(),
    })
}

/// One pressed draw's part in its scene's Delta Mush (ADR-951): its mesh's cage, where its vertices
/// start in the scene's per-vertex tables, and its weld group (as its ring's: one skin's draws, her
/// body's materials, share one cage; another woman's, under another palette, never).
struct CageMember<'a> {
    cage: &'a MeshCage,
    /// Where its vertices start in the scene's per-vertex tables (its ring's, `RingMember`'s).
    table_start: u32,
    group: (u32, bool),
}

/// A scene's Delta Mush cage composed from its draws' (ADR-951), appended to its ring's two buffers
/// (the contact group may hold no more): the index words (the cage's point count, its passes, where
/// its vertices' words start counted from the cage's first, each point's neighbours as `points + 1`
/// offsets, the neighbours; then five words a scene vertex: its four parents, `RING_NONE` first for
/// a vertex not mushed, and its strength's bits) and the data floats (each point at rest, its rest
/// place's mean and the mean of its square length smoothed as the frame's field is, a vec4; room for
/// the frame's two halves of four vec4 a point; each scene vertex's four shares). A "scene vertex"
/// is a ringed draw's vertex in the scene's per-vertex tables (`RingMember::table_start`), and
/// `vertices` is how many the tables hold, `steps` the passes. With no members, the header alone
/// (no points).
fn compose_cage(members: &[CageMember], vertices: u32, steps: u32) -> (Vec<u32>, Vec<f32>, u32) {
    let mut points: std::collections::HashMap<((u32, bool), u32), u32> =
        std::collections::HashMap::new();
    let mut global = |group: (u32, bool), point: u32, neighbours: &mut Vec<Vec<u32>>| {
        let next = points.len() as u32;
        let id = *points.entry((group, point)).or_insert(next);
        if id as usize == neighbours.len() {
            neighbours.push(Vec::new());
        }
        id
    };
    let mut neighbours: Vec<Vec<u32>> = Vec::new();
    let mut rest: Vec<Option<[f32; 3]>> = Vec::new();
    let mut parents = vec![[RING_NONE, 0, 0, 0]; vertices as usize];
    let mut strengths = vec![0.0f32; vertices as usize];
    let mut shares = vec![[0.0f32; 4]; vertices as usize];
    for member in members {
        let cage = member.cage;
        for &(point, place) in &cage.own {
            let id = global(member.group, point, &mut neighbours) as usize;
            rest.resize(neighbours.len(), None);
            rest[id].get_or_insert(place);
        }
        for &(first, second) in &cage.edges {
            let first = global(member.group, first, &mut neighbours);
            let second = global(member.group, second, &mut neighbours);
            if !neighbours[first as usize].contains(&second) {
                neighbours[first as usize].push(second);
                neighbours[second as usize].push(first);
            }
        }
        for (vertex, (parent, strength)) in cage.parents.iter().zip(&cage.strength).enumerate() {
            let at = member.table_start as usize + vertex;
            if at >= parents.len() {
                continue;
            }
            parents[at] = parent
                .points
                .map(|point| global(member.group, point, &mut neighbours));
            shares[at] = parent.shares;
            strengths[at] = *strength;
        }
        rest.resize(neighbours.len(), None);
    }
    let count = neighbours.len();
    // (each point's rest field, `[u, |u|², weight]`, smoothed as the frame's is: ½ itself and ½ its
    // neighbours' mean, `steps` times; a point with no vertex of its own starts at weight 0)
    let mut field: Vec<[f64; 5]> = rest
        .iter()
        .map(|place| match place {
            Some(place) => {
                let [x, y, z] = place.map(f64::from);
                [x, y, z, x * x + y * y + z * z, 1.0]
            }
            None => [0.0; 5],
        })
        .collect();
    for _ in 0..steps {
        field = (0..count)
            .map(|point| {
                let near = &neighbours[point];
                if near.is_empty() {
                    return field[point];
                }
                let mut mean = [0.0; 5];
                for &other in near {
                    for (slot, value) in mean.iter_mut().zip(field[other as usize]) {
                        *slot += value / near.len() as f64;
                    }
                }
                std::array::from_fn(|slot| 0.5 * field[point][slot] + 0.5 * mean[slot])
            })
            .collect();
    }
    let mut offsets = Vec::with_capacity(count + 1);
    let mut ring = Vec::new();
    for near in &neighbours {
        offsets.push(ring.len() as u32);
        ring.extend_from_slice(near);
    }
    offsets.push(ring.len() as u32);
    let mut index = vec![count as u32, steps, 0];
    index.extend_from_slice(&offsets);
    index.extend_from_slice(&ring);
    index[2] = index.len() as u32;
    for (parent, strength) in parents.iter().zip(&strengths) {
        index.extend_from_slice(parent);
        index.push(strength.to_bits());
    }
    let mut data = Vec::with_capacity((count * 9 + vertices as usize) * 4);
    for [x, y, z, square, weight] in field {
        if weight > 1.0e-9 {
            data.extend_from_slice(&[x, y, z, square].map(|value| (value / weight) as f32));
        } else {
            data.extend_from_slice(&[0.0; 4]);
        }
    }
    data.resize(count * 9 * 4, 0.0);
    for share in &shares {
        data.extend_from_slice(share);
    }
    (index, data, count as u32)
}

/// A scene's ring on the device (ADR-852), composed from its pressed draws' mesh rings: one
/// index buffer (the point count and the scene's pressed vertex count, then each pressed vertex's
/// point by its place in the scene's posed buffer, `RING_NONE` for a draw without rings, each
/// point's first vertex as a posed index, each point's ring as `points + 1` offsets, the rings) and
/// one data buffer (each point at rest: its offset from its ring's centroid along its normal and
/// across its frame's two tangents, and its ring's mean edge length; each point's rest place; then
/// the frame's work). One of each, as the contact group may hold only eight storage buffers.
struct SceneRing {
    /// What it was composed from: each ringed pressed draw's mesh (handle and upload), first
    /// posed vertex, first place in the per-vertex tables, weld group and mush passes; a frame
    /// whose pressed draws differ composes it again.
    key: Vec<(u32, u64, u32, u32, (u32, bool), u32)>,
    index: wgpu::Buffer,
    data: wgpu::Buffer,
    points: u32,
    /// Its Delta Mush cage's points and passes (ADR-951): 0 points without one.
    cage_points: u32,
    mush_steps: u32,
}

/// A vertex of a draw with no rings, in the scene ring's weld table (the shader's `RING_NONE`).
const RING_NONE: u32 = u32::MAX;

/// One pressed draw's part in its scene's ring: its mesh's ring, where its vertices start in the
/// scene's posed buffer, and its weld group (its palette, and whether it is a garment): only
/// draws of one group weld, so a garment lying on the skin at rest never welds to it.
struct RingMember<'a> {
    ring: &'a MeshRing,
    posed_start: u32,
    /// Where its vertices start in the scene's per-vertex tables (the weld table, the cage's
    /// parents, strengths and shares): the ringed draws' vertices alone, one after another, so a
    /// draw with no ring (a strand draw's kept points, ADR-921) takes no room in them however much
    /// of the posed buffer it holds (`DrawPlan::ring_start`, the shader's `ring_start`).
    table_start: u32,
    group: (u32, bool),
}

/// A scene's ring composed from its pressed draws' (ADR-852): the index words and data floats of
/// [`SceneRing`], and its point count. `vertices` is how many vertices the per-vertex tables hold
/// (the ringed draws', `RingMember::table_start`); each point's first vertex stays a place in the
/// posed buffer, where its posed place is read. Points of
/// one weld group at one rest place (to a micrometre) are one point, its ring the union of its
/// copies' rings, its rest offsets measured over that union.
fn compose_ring(members: &[RingMember], vertices: u32) -> (Vec<u32>, Vec<f32>, u32) {
    let mut points: std::collections::HashMap<((u32, bool), [i64; 3]), u32> =
        std::collections::HashMap::new();
    let mut reps: Vec<u32> = Vec::new();
    let mut places: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut neighbours: Vec<Vec<u32>> = Vec::new();
    let mut welds = vec![RING_NONE; vertices as usize];
    for member in members {
        let ring = member.ring;
        let global: Vec<u32> = ring
            .places
            .iter()
            .enumerate()
            .map(|(point, place)| {
                let key = (
                    member.group,
                    place.map(|axis| (f64::from(axis) * 1.0e6).round() as i64),
                );
                *points.entry(key).or_insert_with(|| {
                    reps.push(member.posed_start + ring.reps[point]);
                    places.push(*place);
                    normals.push(ring.normals[point]);
                    neighbours.push(Vec::new());
                    reps.len() as u32 - 1
                })
            })
            .collect();
        for (point, &here) in global.iter().enumerate() {
            let span = ring.offsets[point] as usize..ring.offsets[point + 1] as usize;
            for &other in &ring.ring[span] {
                let there = global[other as usize];
                if there != here && !neighbours[here as usize].contains(&there) {
                    neighbours[here as usize].push(there);
                }
            }
        }
        for (vertex, &point) in ring.welds.iter().enumerate() {
            if let Some(slot) = welds.get_mut(member.table_start as usize + vertex) {
                *slot = global[point as usize];
            }
        }
    }
    let count = reps.len();
    let unit = |v: [f32; 3]| {
        let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if length < 1.0e-20 {
            [0.0, 0.0, 0.0]
        } else {
            v.map(|axis| axis / length)
        }
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut offsets = Vec::with_capacity(count + 1);
    let mut rings = Vec::new();
    let mut data = Vec::with_capacity(count * 7 * 4);
    for point in 0..count {
        offsets.push(rings.len() as u32);
        rings.extend_from_slice(&neighbours[point]);
        let here = places[point];
        // (the vertex's own normal, as the posed frame takes the normal its bones carry)
        let normal = unit(normals[point]);
        let near = &neighbours[point];
        if near.is_empty() {
            data.extend_from_slice(&[0.0, 0.0, 0.0, 0.0]);
            continue;
        }
        let mut centroid = [0.0f32; 3];
        let mut edges = 0.0f32;
        for &other in near {
            let there = places[other as usize];
            for axis in 0..3 {
                centroid[axis] += there[axis] / near.len() as f32;
            }
            let apart = [0, 1, 2].map(|axis| there[axis] - here[axis]);
            edges += dot(apart, apart).sqrt();
        }
        // (its frame: the normal, the first neighbour's direction laid in the tangent plane, and
        // their cross; the shader builds the same frame from the posed surface)
        let first = places[near[0] as usize];
        let toward = [0, 1, 2].map(|axis| first[axis] - here[axis]);
        let lift = dot(toward, normal);
        let tangent = unit([0, 1, 2].map(|axis| toward[axis] - normal[axis] * lift));
        let other_tangent = [
            normal[1] * tangent[2] - normal[2] * tangent[1],
            normal[2] * tangent[0] - normal[0] * tangent[2],
            normal[0] * tangent[1] - normal[1] * tangent[0],
        ];
        let offset = [0, 1, 2].map(|axis| here[axis] - centroid[axis]);
        data.extend_from_slice(&[
            dot(offset, normal),
            dot(offset, tangent),
            dot(offset, other_tangent),
            edges / near.len() as f32,
        ]);
    }
    offsets.push(rings.len() as u32);
    // (each point's rest place, for each ring edge's own rest length; then room for the frame's
    // work: three vec4 a point for the relax, two for the press ring along the skin, ADR-849)
    for place in &places {
        data.extend_from_slice(&[place[0], place[1], place[2], 0.0]);
    }
    data.resize(count * 7 * 4, 0.0);
    let mut index = vec![count as u32, vertices];
    index.extend_from_slice(&welds);
    index.extend_from_slice(&reps);
    index.extend_from_slice(&offsets);
    index.extend_from_slice(&rings);
    (index, data, count as u32)
}

/// How many relax passes a frame (ADR-822), each moving a squeezed point `RELAX_STEP` of the way: each
/// reaches one ring further, so the 4 cm waves on her shoulder tops (a mesh of 3–4 mm) need tens; 48
/// of 16, 48 and 96 filmed side by side (c8's pick for the user, 2026-11-27).
pub(super) const RELAX_ITERATIONS: u32 = 48;

/// How many smoothing passes the press's displacement takes (ADR-844), each moving a point
/// `PRESS_SMOOTH_STEP` of the way to its ring's mean: each reaches a ring further. Four take the
/// kink out of the curve from her inner thigh into her groin as well as eight did (filmed side by
/// side) at half the cost. Even, so the passes end where the scatter reads.
pub(super) const PRESS_SMOOTH_ITERATIONS: u32 = 4;
/// How many passes carry the press ring's distance along the skin (`cs_skin_ring_out` / `back`,
/// ADR-849): a ring three widths out reaches this many ring edges from its patch. Even, so it
/// ends where it began.
pub(super) const SKIN_RING_PASSES: u32 = 24;

/// Make `slot` the ring of the scene whose draws `plan` holds (ADR-852): composed again from its
/// pressed draws' mesh rings when they differ from what it was composed from (a mesh, its upload,
/// its place in the posed buffer or its weld group), dropped when none has rings, else kept.
fn refresh_scene_ring(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    meshes: &std::collections::HashMap<u32, GpuMesh>,
    plan: &[DrawPlan],
    slot: &mut Option<SceneRing>,
) {
    let mut members = Vec::new();
    let mut cages = Vec::new();
    // (a scene's cages smoothed alike, by the most passes any of its draws asks, ADR-951)
    let mut steps = 0u32;
    let mut key = Vec::new();
    // (how many vertices the per-vertex tables hold: the ringed draws' alone, ADR-852 amended)
    let mut vertices = 0u32;
    for draw in plan.iter().filter(|draw| draw.pressed) {
        let Some(mesh) = meshes.get(&draw.mesh) else {
            continue;
        };
        if let (Some(ring), Some(table_start)) = (&mesh.ring, draw.ring_start) {
            vertices = vertices.max(table_start + mesh.vertex_count);
            let group = (draw.palette, draw.garment);
            // (its cage, when its material asks for Delta Mush, ADR-951)
            let mushed = mesh.cage.as_ref().filter(|_| draw.mush > 0);
            key.push((
                draw.mesh,
                mesh.serial,
                draw.posed_start,
                table_start,
                group,
                mushed.map_or(0, |_| draw.mush),
            ));
            members.push(RingMember {
                ring,
                posed_start: draw.posed_start,
                table_start,
                group,
            });
            if let Some(cage) = mushed {
                cages.push(CageMember {
                    cage,
                    table_start,
                    group,
                });
                steps = steps.max(draw.mush);
            }
        }
    }
    if members.is_empty() {
        *slot = None;
        return;
    }
    if slot.as_ref().is_some_and(|ring| ring.key == key) {
        return;
    }
    let (mut index, mut data, points) = compose_ring(&members, vertices);
    // (then its Delta Mush cage, ADR-951: the shader finds it after the rings)
    let (cage_index, cage_data, cage_points) = compose_cage(&cages, vertices, steps);
    index.extend_from_slice(&cage_index);
    data.extend_from_slice(&cage_data);
    let store = |label: &str, bytes: &[u8]| {
        let made = buffer(
            device,
            label,
            bytes.len().max(16) as u64,
            wgpu::BufferUsages::STORAGE,
        );
        queue.write_buffer(&made, 0, bytes);
        made
    };
    let words: Vec<u8> = index.iter().flat_map(|value| value.to_le_bytes()).collect();
    *slot = Some(SceneRing {
        key,
        index: store("scene ring index", &words),
        data: store("scene ring data", &floats_bytes(&data)),
        points,
        cage_points,
        mush_steps: if cage_points > 0 { steps } else { 0 },
    });
}

/// A pressed mesh's part of its scene's ring (ADR-822, ADR-852), built once from its rest shape.
fn mesh_ring(mesh: &Mesh) -> Option<MeshRing> {
    let mut points: std::collections::HashMap<[i64; 3], u32> = std::collections::HashMap::new();
    let mut reps: Vec<u32> = Vec::new();
    let welds: Vec<u32> = mesh
        .positions
        .iter()
        .enumerate()
        .map(|(vertex, position)| {
            let key = position.map(|axis| (axis as f64 * 1.0e6).round() as i64);
            *points.entry(key).or_insert_with(|| {
                reps.push(vertex as u32);
                reps.len() as u32 - 1
            })
        })
        .collect();
    let count = reps.len();
    if count == 0 {
        return None;
    }
    let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); count];
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let corners = triangle.map(|index| welds[index as usize]);
        for slot in 0..3 {
            let point = corners[slot] as usize;
            for other in [corners[(slot + 1) % 3], corners[(slot + 2) % 3]] {
                if other as usize != point && !neighbours[point].contains(&other) {
                    neighbours[point].push(other);
                }
            }
        }
    }
    let mut offsets = Vec::with_capacity(count + 1);
    let mut ring = Vec::new();
    for near in &neighbours {
        offsets.push(ring.len() as u32);
        ring.extend_from_slice(near);
    }
    offsets.push(ring.len() as u32);
    Some(MeshRing {
        places: reps
            .iter()
            .map(|&vertex| mesh.positions[vertex as usize])
            .collect(),
        normals: reps
            .iter()
            .map(|&vertex| mesh.normals[vertex as usize])
            .collect(),
        welds,
        reps,
        offsets,
        ring,
    })
}

/// What one scene renders into, at one size.
pub(super) struct SceneTarget {
    /// The size it is drawn at: its picture's, but under `:temporal {:scale s}` (ADR-901).
    size: (u32, u32),
    /// Its picture's size: of `picture`, the seen light and what is made from it.
    output: (u32, u32),
    /// Its light, multisampled (ADR-859), kept for the finish pass to read sample by sample.
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// Its picture: the light toned and encoded by the finish pass (`finish.rs`).
    picture: wgpu::TextureView,
    /// What the colour pass drew before its see-through draws (ADR-842), resolved: the light
    /// they are mixed toward. Made the first frame the scene has one and kept at its size, so a
    /// scene that never has one costs nothing for it.
    behind: Option<wgpu::TextureView>,
    /// The picture bound for the textured pipeline.
    pub(super) composite: wgpu::BindGroup,
    /// Its shadow maps, kept while their number and size stay (ADR-788).
    shadow: Option<ShadowTarget>,
    /// Its contact buffers (ADR-805), while it presses any skin.
    contacts: Option<ContactTarget>,
    /// Its pressed draws' one ring (ADR-852), while any of them has rings.
    ring: Option<SceneRing>,
    /// Its fibre buffers (ADR-813), made the first frame it has `:fibres` and kept at its size.
    fibres: Option<super::fibres::FibreTarget>,
    /// Its light as the finish pass sees it, a pixel's samples averaged (ADR-860), while it has
    /// `:local-exposure` or `:bloom`: what they are measured and made from.
    seen: Option<wgpu::TextureView>,
    /// Its local exposure's grid (ADR-857, ADR-860), while it has `:local-exposure`.
    local: Option<LocalExposureTarget>,
    /// Its bloom chain (ADR-860), while it has `:bloom`.
    bloom: Option<super::bloom::BloomTarget>,
    /// What its `:finish`'s program keeps (ADR-985), while it has one.
    finishing: Option<super::programs::Running>,
    /// Its bounced light's probes on the card (ADR-861), while it has `:probes`.
    probes: Option<ProbeBuffer>,
    /// Its finish pass's settings (`finish::FINISH_UNIFORM_BYTES`), written each frame.
    finish_uniform: wgpu::Buffer,
    /// Its accumulated still's sum (ADR-869), while it has `:accumulate` above 1: each round's
    /// finished light weighed by 1 / n and added.
    summed: Option<wgpu::TextureView>,
    /// Its skin's scattering light and the passes' targets (ADR-870), while it has `:subsurface`.
    subsurface: Option<super::subsurface::SubsurfaceTarget>,
    /// Its motion, histories and what it drew last frame (ADR-884), while it has `:temporal`.
    temporal: Option<super::temporal::TemporalTarget>,
    /// Its last frame's light kept for its screen-space reflections (ADR-897), while it has
    /// `:ssr` and the camera's depth view.
    ssr: Option<super::ssr::SsrTarget>,
    /// Its fog's froxels (ADR-900), while it has `:fog`, kept while its grid's size stays.
    fog: Option<super::fog::FogTarget>,
    /// Its soft shadows' mask (ADR-957), while it has one (`shadow_mask::wanted`), kept while its
    /// picture's size stays.
    shadow_mask: Option<super::shadow_mask::ShadowMaskTarget>,
    /// Its depth of field's fields and picture (ADR-902), while it has `:depth-of-field` and the
    /// camera's depth view, at its picture's size.
    depth_of_field: Option<super::depth_of_field::DepthOfFieldTarget>,
    /// Its motion blur's streaks and picture (ADR-903), while it has `:motion-blur` and its motion
    /// is drawn, at its picture's size.
    motion_blur: Option<super::motion_blur::MotionBlurTarget>,
    /// Its auto exposure's histogram and adapted state (ADR-905), while it has `:auto-exposure`,
    /// at its picture's size.
    auto_exposure: Option<super::auto_exposure::AutoExposureTarget>,
}

/// A scene's contact buffers (ADR-805): its pressed vertices posed (three vec4 each: world
/// position, normal, tangent), its contacts as the shader reads them, each one's deepest press.
/// Floats a contact takes in the shader's `ContactList`: seven vec4 (`contact_words`).
pub(super) const CONTACT_FLOATS: usize = 28;

struct ContactTarget {
    posed: wgpu::Buffer,
    /// How many vertices `posed` holds room for.
    capacity: u32,
    /// How many renders in a row have needed under three quarters of it.
    spare: u32,
    contacts: wgpu::Buffer,
    depths: wgpu::Buffer,
}

/// A scene's `:contacts` as the shader's `ContactList` holds them (ADR-805): how many, then seven
/// vec4 each (the third its `:drag`, the fourth its `:skip` joints, the fifth its `:only`, the sixth its `:within`,
/// the seventh its owner's palette, ADR-949: where that palette starts among the frame's, given by
/// `palette_starts` (the scene's palettes' starts), -1 for a contact of no body; then its `:squash`, ADR-973), `[x y z kind]` and `[x y z w]`: a plane's normal and offset (kind 0), a sphere's
/// centre and radius (1), a capsule's start, end and radius (2).
pub(super) fn contact_words(scene: &Scene, palette_starts: &[u32]) -> Vec<u8> {
    use crate::host::gui::mesh::{Contact, MAX_CONTACTS};
    let contacts = &scene.contacts[..scene.contacts.len().min(MAX_CONTACTS)];
    let mut bytes = words_bytes(&[contacts.len() as u32, 0, 0, 0]);
    let mut floats = vec![0.0f32; MAX_CONTACTS * CONTACT_FLOATS];
    for (slot, contact) in contacts.iter().enumerate() {
        let at = slot * CONTACT_FLOATS;
        let [first, second] = match *contact {
            Contact::Plane { normal, offset } => [
                [normal[0], normal[1], normal[2], 0.0],
                [offset, 0.0, 0.0, 0.0],
            ],
            Contact::Sphere { centre, radius } => [
                [centre[0], centre[1], centre[2], 1.0],
                [0.0, 0.0, 0.0, radius],
            ],
            Contact::Capsule { start, end, radius } => [
                [start[0], start[1], start[2], 2.0],
                [end[0], end[1], end[2], radius],
            ],
        };
        floats[at..at + 4].copy_from_slice(&first);
        floats[at + 4..at + 8].copy_from_slice(&second);
        // the third: how far it drags the skin it presses along its surface
        if let Some(drag) = scene.contact_drags.get(slot) {
            floats[at + 8..at + 11].copy_from_slice(drag);
        }
        // (and its fourth: 1 for a garment's contact, the push-out net's, ADR-839)
        if scene.contact_garments.get(slot).copied().unwrap_or(false) {
            floats[at + 11] = 1.0;
        }
        // the fourth: its own limb's joints, whose skin it never presses (-1: none)
        let skip = scene
            .contact_skips
            .get(slot)
            .copied()
            .unwrap_or([u16::MAX; 4]);
        for (offset, joint) in skip.iter().enumerate() {
            floats[at + 12 + offset] = if *joint == u16::MAX {
                -1.0
            } else {
                f32::from(*joint)
            };
        }
        // the fifth: the one limb whose skin alone it presses (-1: any)
        let only = scene
            .contact_onlys
            .get(slot)
            .copied()
            .unwrap_or([u16::MAX; 4]);
        for (offset, joint) in only.iter().enumerate() {
            floats[at + 16 + offset] = if *joint == u16::MAX {
                -1.0
            } else {
                f32::from(*joint)
            };
        }
        // the sixth: the side of a plane it acts on (`:within`, ADR-816; all zero: everywhere)
        if let Some(within) = scene.contact_withins.get(slot) {
            floats[at + 20..at + 24].copy_from_slice(within);
        }
        // the seventh: where its owner's palette starts (`:palette`, ADR-949; -1: no body's), which
        // the shader holds against a draw's own (`draw.flags.z`): another body's skin is passed by
        floats[at + 24] = scene
            .contact_owners
            .get(slot)
            .copied()
            .flatten()
            .and_then(|owner| palette_starts.get(owner))
            .map_or(-1.0, |start| *start as f32);
        // (and its second: how far it may lay skin whatever its softness, `:squash`, ADR-973)
        floats[at + 25] = scene.contact_squashes.get(slot).copied().unwrap_or(0.0);
    }
    bytes.extend(floats_bytes(&floats));
    bytes
}

/// A scene's shadow maps (ADR-788, ADR-800): two `Depth32Float` arrays, a layer a shadow
/// view — array 0 at the largest view's size, array 1 at the largest of the smaller views'
/// ([`ShadowArrays`]); a view smaller than its array's layers renders into its top-left
/// corner. Array 1 is absent when every view is of the largest size.
struct ShadowTarget {
    arrays: ShadowArrays,
    /// Each array's layers, for the passes that render them: a view's map at its layer, its exit
    /// map (ADR-915) as many layers on, in the array's second half.
    layers: [Vec<wgpu::TextureView>; 2],
    /// Each whole array, for the colour pass to sample (none: array 1 has no layers).
    whole: [Option<wgpu::TextureView>; 2],
    /// The hair's opacity maps (ADR-827), a layer a view by its index, at `HAIR_OPACITY_SIDE`:
    /// the nearest hair's depth, and the hair's density summed in four slices behind it. Each
    /// view's layers for the passes that render them, and the whole array of the nearest depths
    /// for the pass that renders the densities to read.
    views: u32,
    opacity_front_layers: Vec<wgpu::TextureView>,
    opacity_layers: Vec<wgpu::TextureView>,
    opacity_front: wgpu::TextureView,
    /// The hair's opacity pyramid (ADR-879), made from the two maps above: what the colour pass
    /// reads of them.
    hair_pyramid: HairPyramid,
    /// The casters' pyramid (ADR-837), while the scene has a `:contact-caster` view.
    caster_pyramid: Option<CasterPyramid>,
    /// The maps' ranges (ADR-929).
    ranges: ShadowRanges,
    /// The ground-truth occlusion's grid (ADR-885), while the scene has `:gtao` and the camera's
    /// depth view.
    gtao: Option<super::gtao::GtaoTarget>,
    /// The screen-space global illumination's grid (ADR-898), while the scene has `:ssgi` and the
    /// camera's depth view.
    ssgi: Option<super::ssgi::SsgiTarget>,
    /// What the maps were last drawn from (ADR-883): while the next frame's is the same, its
    /// shadow passes are skipped and these maps read as they are.
    drawn_from: std::cell::RefCell<Option<ShadowInputs>>,
}

/// Everything a scene's shadow passes read (ADR-883): its shadow views, its palettes, its draws
/// and each draw's mesh by its upload's serial (a mesh uploaded again under a freed id is
/// another). The same two frames running, the maps drawn the first time hold for the
/// second: the camera turning round still hair moves no shadow.
#[derive(PartialEq)]
struct ShadowInputs {
    plan: ShadowPlan,
    palettes: Vec<std::sync::Arc<[f32]>>,
    draws: Vec<crate::host::gui::mesh::Draw>,
    meshes: Vec<Option<u64>>,
}

impl ShadowInputs {
    /// Which of this frame's views look elsewhere than they did when the maps were drawn from
    /// `before` (ADR-899): what must be drawn again, while every other map holds. `None` when
    /// more than the views' matrices changed (a palette, a draw, a mesh, the plan's lights or
    /// layout), when every view is drawn again.
    fn views_moved(&self, before: &ShadowInputs) -> Option<Vec<bool>> {
        let (now, then) = (&self.plan, &before.plan);
        let laid_out_alike = now.lights == then.lights
            && now.arrays == then.arrays
            && now.occlusion == then.occlusion
            && now.casters == then.casters
            && now.beneath == then.beneath
            && now.views.len() == then.views.len()
            && now.views.iter().zip(&then.views).all(|(view, was)| {
                view.map == was.map
                    && view.resolution == was.resolution
                    && view.casters_only == was.casters_only
                    && view.beneath_only == was.beneath_only
            });
        (laid_out_alike
            && self.palettes == before.palettes
            && self.draws == before.draws
            && self.meshes == before.meshes)
            .then(|| {
                now.views
                    .iter()
                    .zip(&then.views)
                    .map(|(view, was)| view != was)
                    .collect()
            })
    }
}

/// The hair's opacity pyramid (ADR-879, `HAIR_PYRAMID_SRC`): a layer a shadow view, each level
/// half the one before, filled right after a view's opacity maps are drawn (only for a view its
/// hair can be in), read by the colour pass in place of the maps.
struct HairPyramid {
    /// Every layer and level, for the colour pass.
    whole: wgpu::TextureView,
    /// Each view's passes.
    views: Vec<HairPyramidView>,
}

/// What fills one shadow view's layer of the hair's pyramid: its near and far distance and
/// whether it is a perspective view (16 bytes, written each frame), the group that makes level 0
/// from its opacity maps, and the group for each level after it. Made once with the shadow
/// target, as the textures they bind are.
struct HairPyramidView {
    range: wgpu::Buffer,
    first: wgpu::BindGroup,
    next: Vec<wgpu::BindGroup>,
}

impl HairPyramid {
    fn new(
        device: &wgpu::Device,
        first_layout: &wgpu::BindGroupLayout,
        next_layout: &wgpu::BindGroupLayout,
        nearest_layers: &[wgpu::TextureView],
        sums_layers: &[wgpu::TextureView],
    ) -> HairPyramid {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hair opacity pyramid"),
            size: wgpu::Extent3d {
                width: HAIR_PYRAMID_SIDE,
                height: HAIR_PYRAMID_SIDE,
                depth_or_array_layers: nearest_layers.len() as u32,
            },
            mip_level_count: HAIR_PYRAMID_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HAIR_PYRAMID_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let views = nearest_layers
            .iter()
            .zip(sums_layers)
            .enumerate()
            .map(|(layer, (nearest, sums))| {
                let levels: Vec<_> = (0..HAIR_PYRAMID_LEVELS)
                    .map(|level| {
                        texture.create_view(&wgpu::TextureViewDescriptor {
                            label: Some("hair opacity pyramid level"),
                            dimension: Some(wgpu::TextureViewDimension::D2),
                            base_mip_level: level,
                            mip_level_count: Some(1),
                            base_array_layer: layer as u32,
                            array_layer_count: Some(1),
                            ..Default::default()
                        })
                    })
                    .collect();
                let range = buffer(
                    device,
                    "hair opacity pyramid view",
                    16,
                    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                );
                let first = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("hair opacity pyramid first"),
                    layout: first_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(nearest),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(sums),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: range.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&levels[0]),
                        },
                    ],
                });
                let next = levels
                    .windows(2)
                    .map(|pair| {
                        device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("hair opacity pyramid next"),
                            layout: next_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 4,
                                    resource: wgpu::BindingResource::TextureView(&pair[0]),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 5,
                                    resource: wgpu::BindingResource::TextureView(&pair[1]),
                                },
                            ],
                        })
                    })
                    .collect();
                HairPyramidView { range, first, next }
            })
            .collect();
        let whole = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("hair opacity pyramid"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        HairPyramid { whole, views }
    }
}

/// The `:contact-caster` view's depth halved level by level to a single texel, each texel the
/// nearest of the 2×2 below it (ADR-837, `CASTER_PYRAMID_SRC`): made at the view's size, filled
/// every frame right after the shadow passes, read by the colour pass to skip the contact march
/// on skin where no caster lies within reach.
struct CasterPyramid {
    side: u32,
    /// Every level, for the colour pass.
    whole: wgpu::TextureView,
    /// Each level alone, for the passes that fill them.
    levels: Vec<wgpu::TextureView>,
}

impl CasterPyramid {
    fn new(device: &wgpu::Device, side: u32) -> CasterPyramid {
        let level_count = u32::BITS - side.max(1).leading_zeros();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("casters' pyramid"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let levels = (0..level_count)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("casters' pyramid level"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let whole = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("casters' pyramid"),
            ..Default::default()
        });
        CasterPyramid {
            side,
            whole,
            levels,
        }
    }
}

/// The side of a level-0 cell of the shadow maps' ranges, in texels (ADR-929,
/// `SHADOW_RANGE_SRC`'s and `MESH_SRC`'s `SHADOW_RANGE_CELL`).
pub(super) const SHADOW_RANGE_CELL: u32 = 8;
/// How many levels of ranges a view has (`MESH_SRC`'s `SHADOW_RANGE_LEVELS`): the coarsest's cells
/// 256 texels wide, wider than the widest square a soft shadow reads (twice its 32 and four).
pub(super) const SHADOW_RANGE_LEVELS: u32 = 6;
/// The bytes one step of the ranges' pass takes in its uniform buffer: a `RangeStep`, at the
/// dynamic-offset alignment.
const SHADOW_RANGE_STEP_BYTES: u64 = 256;

/// Each level's cells a side for a map array of `side` texels (ADR-929): level 0 a cell each
/// `SHADOW_RANGE_CELL`², each level after it a cell each 2×2 of the one before (rounded up).
pub(super) fn shadow_range_cells(side: u32) -> Vec<u32> {
    let mut cells = side.div_ceil(SHADOW_RANGE_CELL).max(1);
    (0..SHADOW_RANGE_LEVELS)
        .map(|_| {
            let these = cells;
            cells = cells.div_ceil(2);
            these
        })
        .collect()
}

/// A scene's shadow maps' ranges (ADR-929): each view's map's least and most depth over squares
/// of `SHADOW_RANGE_CELL` texels and every level of twice that above them, made after the
/// shadow passes from each light view they drew, and read by `soft_shadow` to know a point fully
/// lit or fully in shade without its taps. The buffer begins with a (start, cells) for each of
/// `MAX_SHADOW_VIEWS` views ((-1, 0): none); view `n`'s levels follow at `n` slots on, a slot as
/// large as the largest array's levels, so where a view's map lies never moves its ranges.
struct ShadowRanges {
    buffer: wgpu::Buffer,
    /// The cells a slot holds.
    slot: u32,
    /// The pass's steps this frame, a `RangeStep` each (`SHADOW_RANGE_STEP_BYTES` apart).
    steps: wgpu::Buffer,
}

impl ShadowRanges {
    fn new(device: &wgpu::Device, largest_side: u32, views: u32) -> ShadowRanges {
        let slot: u32 = shadow_range_cells(largest_side)
            .iter()
            .map(|cells| cells * cells)
            .sum();
        let cells = MAX_SHADOW_VIEWS as u64 + u64::from(views) * u64::from(slot);
        ShadowRanges {
            buffer: buffer(
                device,
                "shadow ranges",
                cells * 8,
                wgpu::BufferUsages::STORAGE,
            ),
            slot,
            steps: buffer(
                device,
                "shadow range steps",
                u64::from(views) * u64::from(SHADOW_RANGE_LEVELS) * SHADOW_RANGE_STEP_BYTES,
                wgpu::BufferUsages::UNIFORM,
            ),
        }
    }
}

/// The mesh pipelines and buffers, made the first time a mesh is uploaded.
pub(super) struct MeshGpu {
    /// The samples a pixel its scenes are drawn with (`scene_samples`, ADR-799).
    samples: u32,
    /// The colour pass's pipelines.
    colour: ColourPipelines,
    /// … and those that also write a skin's scattering light (ADR-870), made the first frame a
    /// scene has `:subsurface`, from the mesh shader and layout kept for them.
    scattered_colour: Option<ColourPipelines>,
    mesh_module: wgpu::ShaderModule,
    mesh_layout: wgpu::PipelineLayout,
    /// The scattering passes (ADR-870, `subsurface.rs`), made with them.
    subsurface_passes: Option<super::subsurface::SubsurfacePasses>,
    /// The colour pipelines that also write each fragment's motion (ADR-884), without and with
    /// the skin's scattering light; the fibres' front pass that does; and the temporal resolve
    /// (`temporal.rs`): made the first frame a scene has `:temporal`.
    moving_colour: Option<ColourPipelines>,
    scattered_moving_colour: Option<ColourPipelines>,
    fibre_layout: wgpu::PipelineLayout,
    fibre_front_moving_pipelines: Option<[wgpu::RenderPipeline; FIBRE_WAYS]>,
    temporal_passes: Option<super::temporal::TemporalPasses>,
    /// The pass that draws a scene's environment where nothing is (ADR-893), made the first
    /// frame a scene has `:environment` with `:background`.
    backdrop: Option<super::environment::Backdrop>,
    /// The local exposure's grid passes (ADR-857, ADR-860) and the bloom's (ADR-860), made the
    /// first frame a scene has the key, so a game without it never compiles them.
    local_passes: Option<LocalExposurePasses>,
    bloom_passes: Option<super::bloom::BloomPasses>,
    /// The pipelines of the scenes' GPU programs (ADR-985).
    programs: super::programs::Programs,
    /// The depth of field's passes (ADR-902), made the first frame a scene has the key.
    depth_of_field_pipelines: Option<super::depth_of_field::DepthOfFieldPipelines>,
    /// The motion blur's passes (ADR-903), made the first frame a scene has the key.
    motion_blur_pipelines: Option<super::motion_blur::MotionBlurPipelines>,
    /// The auto exposure's passes (ADR-905), made the first frame a scene has the key.
    auto_exposure_passes: Option<super::auto_exposure::AutoExposurePasses>,
    /// Whether the frames are drawn offscreen (a headless window, a test): there the auto
    /// exposure's time step is a frame of the physical camera's frame rate, not the clock's
    /// (ADR-905).
    pub(super) offscreen: bool,
    /// Frames (and an accumulated still's rounds) drawn: the film grain's seed (ADR-906).
    frame: u32,
    /// The fibres' scene group layout, their layer and front passes, and their full-screen passes
    /// (ADR-813: `fibres.rs`).
    fibre_scene_layout: wgpu::BindGroupLayout,
    fibre_layers_pipelines: [wgpu::RenderPipeline; FIBRE_WAYS],
    fibre_front_pipelines: [wgpu::RenderPipeline; FIBRE_WAYS],
    fibre_full: super::fibres::FibreFullScreen,
    /// The finish pass (ADR-859): each scene's light toned into its picture.
    finish: super::finish::FinishPass,
    scene_layout: wgpu::BindGroupLayout,
    /// Depth only, both faces, alpha-tested: what renders a shadow map (ADR-788), of what is
    /// opaque (hair has its own maps).
    shadow_pipeline: wgpu::RenderPipeline,
    /// The exit maps' (ADR-915): the faces turned away from the light alone.
    shadow_exit_pipeline: wgpu::RenderPipeline,
    /// The hair's opacity maps (ADR-827): its nearest depth, then its density in slices behind
    /// it (its own scene group: the nearest depth read); and the nearest depths and the opacity
    /// pyramid (ADR-879) bound where a scene has no shadow view.
    /// The hair's opacity maps' nearest depth and density (ADR-827): each drawn from a vertex
    /// buffer, then by its vertex index alone (`drawn_by_index`, ADR-960).
    opacity_front_pipelines: [wgpu::RenderPipeline; 2],
    opacity_pipelines: [wgpu::RenderPipeline; 2],
    opacity_scene_layout: wgpu::BindGroupLayout,
    no_opacity_front: wgpu::TextureView,
    no_hair_pyramid: wgpu::TextureView,
    /// The contact passes' layouts and pipelines (ADR-805), and the posed buffer bound where a
    /// scene presses nothing.
    contact_morph_layout: wgpu::BindGroupLayout,
    contact_layout: wgpu::BindGroupLayout,
    /// A stored strand mesh's vertices made back from its points, when a draw asks (ADR-960).
    strand_expand: StrandExpand,
    contact_depth_pipeline: wgpu::ComputePipeline,
    /// A kept strand draw's points kept off the scene's capsules once a frame (ADR-921).
    strand_kept_pipeline: wgpu::ComputePipeline,
    /// A kept strand draw's points' opaque shadow, read once a frame after the shadow passes
    /// (ADR-926): the colour scene's group, so its shadow maps, in the contact layout's place 0.
    strand_lit_pipeline: wgpu::ComputePipeline,
    /// … and a large light's share at the points in her box (ADR-974), after the box is walked,
    /// by the sampler the box is read through.
    strand_boxed_pipeline: wgpu::ComputePipeline,
    box_sampler: wgpu::Sampler,
    /// A probe grid's relight (ADR-948): its group's layout, and its four passes in order (each
    /// patch lit, the first gather, each patch lit again, the second gather added), on the colour
    /// scene's group as `strand_lit_pipeline` is.
    relight_layout: wgpu::BindGroupLayout,
    relight_pipelines: [wgpu::ComputePipeline; 3],
    contact_deform_pipeline: wgpu::ComputePipeline,
    /// The push-out net (ADR-839): a garment's vertices moved out of her skin's garment contacts.
    garment_push_out_pipeline: wgpu::ComputePipeline,
    /// A garment carried by the skin under it (ADR-846), just before the push-out net.
    garment_carry_pipeline: wgpu::ComputePipeline,
    /// Whether a refused `:carried-by` has been said (once, ADR-846).
    carry_refused: bool,
    /// The relax passes (ADR-822): gather, mask, even, odd, scatter.
    contact_relax_pipelines: [wgpu::ComputePipeline; 5],
    /// The cords' solve (ADR-955).
    cord_pipelines: super::cords::CordPipelines,
    /// Each scene's cords' bones as last solved (ADR-955), `MAX_CORD_POINTS` matrices a cord, and
    /// which cords they were (each one's palette and joints): put back over last frame's palettes
    /// as the CPU gave them, so the motion vectors (ADR-884) read a tube's place then from the bones
    /// it was drawn with.
    cord_kept: Vec<Option<(wgpu::Buffer, Vec<(usize, Vec<u32>)>)>>,
    /// The press smoothed so it cannot fold her skin (ADR-844): gather, out, back, scatter.
    contact_press_pipelines: [wgpu::ComputePipeline; 4],
    /// the press ring along the skin (ADR-849): spread out, back, mark, lift
    skin_ring_pipelines: [wgpu::ComputePipeline; 4],
    /// Delta Mush over the skinned surface (ADR-951): clear, gather, even, odd, place.
    contact_mush_pipelines: [wgpu::ComputePipeline; 5],
    no_ring: wgpu::Buffer,
    no_ring_work: wgpu::Buffer,
    no_posed: wgpu::Buffer,
    /// The scene group without the shadow maps, for the passes that render them.
    shadow_scene_layout: wgpu::BindGroupLayout,
    /// Compares a receiver's depth with a shadow map's (less or equal: lit).
    shadow_sampler: wgpu::Sampler,
    /// One cleared layer, bound for a scene without shadows, and for array 1 when a scene's
    /// maps are all in array 0 (ADR-800).
    no_shadows: wgpu::TextureView,
    /// The casters' pyramid's passes (ADR-837): level 0 from the casters' depth, each level
    /// after from the one before; their layouts; and a 1×1 level bound without a casters' view.
    pyramid_first_pipeline: wgpu::ComputePipeline,
    pyramid_next_pipeline: wgpu::ComputePipeline,
    pyramid_first_layout: wgpu::BindGroupLayout,
    pyramid_next_layout: wgpu::BindGroupLayout,
    no_pyramid: wgpu::TextureView,
    /// The hair's opacity pyramid's passes (ADR-879): level 0 from a view's opacity maps, each
    /// level after from the one before; and their layouts.
    hair_pyramid_first_pipeline: wgpu::ComputePipeline,
    hair_pyramid_next_pipeline: wgpu::ComputePipeline,
    hair_pyramid_first_layout: wgpu::BindGroupLayout,
    hair_pyramid_next_layout: wgpu::BindGroupLayout,
    /// What a see-through draw reads when nothing was split off behind it (ADR-842): one texel.
    no_behind: wgpu::TextureView,
    /// What `probe_sh` reads in a scene without probes (ADR-861): one probe of zeros.
    no_probes: wgpu::Buffer,
    /// The ground-truth occlusion's passes (ADR-885), made the first frame a scene has `:gtao`,
    /// and what `gtao_visibility` reads in a scene without it: one texel.
    gtao_pipelines: Option<super::gtao::GtaoPipelines>,
    no_gtao: wgpu::Buffer,
    /// The screen-space reflections' passes (ADR-897), made the first frame a scene has `:ssr`,
    /// and what `ssr_light` reads in a scene without it: one texel.
    ssr_pipelines: Option<super::ssr::SsrPipelines>,
    no_ssr: wgpu::Buffer,
    /// The screen-space global illumination's passes (ADR-898), made the first frame a scene has
    /// `:ssgi`, and what `ssgi_light` reads in a scene without it: one texel.
    ssgi_pipelines: Option<super::ssgi::SsgiPipelines>,
    no_ssgi: wgpu::Buffer,
    /// The sky through the hair (ADR-958): the box round the frame's hair, its density
    /// `cs_strand_lit` lays the strands into, and the walk that makes each voxel's light of it.
    hair_sky: super::hair_sky::HairSky,
    /// ADR-974: her body drawn into her box's parity
    /// (`fs_body_volume`), its scene group (bound to the hair sky's buffers) and a target a pixel
    /// a column, which nothing reads; off with `BROOD_BODY_VOLUME=0`.
    body_volume_pipeline: wgpu::RenderPipeline,
    body_volume_scene_layout: wgpu::BindGroupLayout,
    body_volume_target: wgpu::TextureView,
    /// The fog's light pass and integration (ADR-900), made the first frame a scene has `:fog`,
    /// and what `fog_volume` reads in a scene without it: one texel.
    fog_pipelines: Option<super::fog::FogPipelines>,
    no_fog: wgpu::Buffer,
    /// The soft shadows' mask's pass (ADR-957), made the first frame a scene has a mask, and what
    /// `shadow_mask` reads in a scene without one: one texel of no surface.
    shadow_mask_pipelines: Option<super::shadow_mask::ShadowMaskPipelines>,
    no_shadow_mask: wgpu::Buffer,
    /// What `shadow_ranges` reads in a scene without shadow maps (ADR-929): every view none.
    no_shadow_ranges: wgpu::Buffer,
    /// The shadow maps' ranges' pass (ADR-929, `SHADOW_RANGE_SRC`) and its layout.
    shadow_range_pipeline: wgpu::ComputePipeline,
    shadow_range_layout: wgpu::BindGroupLayout,
    /// The scenes' environments on the card (ADR-892), each prefiltered once, and what
    /// `environment_map` reads in a scene without one.
    environments: super::environment::EnvironmentMaps,
    /// The fit the shaped lights are lit and the emitters reflected by (ADR-896,
    /// `area_lights.rs`), written once.
    area_light_table: wgpu::Buffer,
    /// `mesh::skin_table` as the colour passes read it (ADR-794): `Rgba32Float`, the CPU
    /// painter's own numbers.
    skin_table: wgpu::TextureView,
    draw_layout: wgpu::BindGroupLayout,
    morph_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    /// Whether the device has the slot a skin's flush map takes (ADR-876, `MESH_SAMPLED_TEXTURES`).
    flush_slot: bool,
    /// Whether the device has the slot the shadow maps' ranges take (ADR-929,
    /// `MESH_STORAGE_BUFFERS`).
    range_slot: bool,
    /// … and the slot the soft shadows' mask takes (ADR-957).
    mask_slot: bool,
    scene_buffer: wgpu::Buffer,
    scene_capacity: u64,
    draw_buffer: wgpu::Buffer,
    draw_capacity: u64,
    palette_buffer: wgpu::Buffer,
    palette_capacity: u64,
    /// This frame's morph offsets: two vec4s a vertex of each morphed draw, from where its
    /// uniform says.
    morph_offset_buffer: wgpu::Buffer,
    morph_offset_capacity: u64,
    white: wgpu::TextureView,
    flat: wgpu::TextureView,
    sampler: wgpu::Sampler,
    pub(super) meshes: HashMap<u32, GpuMesh>,
    pub(super) targets: Vec<SceneTarget>,
    /// The scene passes' timestamps where the device has them (ADR-801).
    pub(super) timer: Option<super::scene_timer::SceneTimer>,
    /// The push-out net's count read back (ADR-839).
    pub(super) push_outs: super::push_outs::PushOutReader,
    /// A pressed draw's posed vertices read back for a probe (ADR-841).
    pub(super) posed_reader: super::posed_reader::PosedReader,
    /// The last frame's first scene's posed buffer and where each of its draws lies in it (by its
    /// index in `:draws`; None where not pressed), after its contact passes: what `gui/posed`
    /// copies once that frame is submitted (ADR-954).
    pub(super) last_posed: Option<LastPosed>,
    /// The room each kept strand draw holds, by its scene and its place among that scene's kept
    /// strand draws (ADR-970).
    strand_rooms: std::collections::HashMap<(usize, usize), StrandRoom>,
    /// A pressed draw's displacement at listed vertices read back (ADR-847).
    pub(super) displacement_reader: super::displacement_reader::DisplacementReader,
    /// the watched draws' listed vertices at their drawn places (ADR-848)
    pub(super) position_reader: super::displacement_reader::DisplacementReader,
}

fn floats_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn words_bytes(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A scene's bounced light's probes on the card (ADR-861, ADR-862): the coefficients each grid was
/// written from, so each is written again only when they change (a game hands the same grid frame after
/// frame between its updates), and the buffer `probe_sh` reads.
struct ProbeBuffer {
    values: Option<std::sync::Arc<[f32]>>,
    /// The next grid's (ADR-862), written after this one's, while the scene has one.
    next_values: Option<std::sync::Arc<[f32]>>,
    /// Its distance moments (ADR-950), written after the coefficients (and the next grid's),
    /// while the scene has them.
    moment_values: Option<std::sync::Arc<[f32]>>,
    buffer: wgpu::Buffer,
    /// Its relight's buffers (ADR-948), while the grid has `:relight`: the game's grid is then
    /// written to `base`, and `buffer` each frame takes it with the lights' light added.
    relight: Option<RelightBuffers>,
}

/// A probe grid's relight on the card (ADR-948): `base` the game's grid (and its next), `data`
/// the patches and rays as `MESH_SRC`'s `relight_data` reads them (written when they change),
/// `scratch` the relit grid (kept from frame to frame: each frame gathers one bounce more from
/// it, so it lives as long as the patches and rays do, and starts at none) and the patches'
/// light, `out` the game's grid with the relit one added, copied into the colour pass's buffer.
struct RelightBuffers {
    source: std::sync::Arc<crate::host::gui::mesh::Relight>,
    /// `relight_data`, and how many words it holds: a relight of as many is written into it in
    /// place, the relit grid in `scratch` kept (a game's new bake of the same room, its patches'
    /// own light changed, goes on from the bounces the card has, not from none)
    data: wgpu::Buffer,
    words: usize,
    /// `relight_scratch`: cleared when a cut drops what the frames before kept (ADR-907)
    scratch: wgpu::Buffer,
    base: wgpu::Buffer,
    out: wgpu::Buffer,
    group: wgpu::BindGroup,
    patches: u32,
    probes: u32,
    /// The scene's lights last looked at: while they are the same, nothing is worked out.
    lights: Vec<crate::host::gui::mesh::Light>,
    /// The patches' light from the lights before shadows (`mesh::relight_direct_unshadowed`) as
    /// the grid was last relit by: the lights moved, the light now is compared with it, and only
    /// a change past `mesh::RELIGHT_SETTLED` (`mesh::relight_change`) relights the grid.
    direct: Vec<[f32; 3]>,
    /// The slices of work left before the relit grid is settled (`relight_settle`): none, and
    /// nothing is relit until the lights or the patches change enough to change the bounce.
    left: u32,
    /// The slice the next frame's work is (of `RELIGHT_SLICES`).
    slice: u32,
    /// A grid made this frame, its relit part still nothing: its first frame does all of its
    /// settling at once, whole bounces, so it is never drawn short of its bounces (a scene's
    /// first frame, a grid of another size, a target made again).
    fresh: bool,
    /// This frame's work, decided where the scene's lights and grid are written: none, nothing
    /// is drawn for the relight.
    work: Option<RelightWork>,
}

/// What a frame does for a relit grid (ADR-948).
#[derive(Clone, Copy, Debug, PartialEq)]
enum RelightWork {
    /// The game's grid written again: the relit grid only added to it again.
    Add,
    /// A slice of the patches and probes relit (a quarter of a bounce), then added.
    Slice,
    /// This many whole bounces, every patch and probe each, then added: a fresh grid settled in
    /// its first frame.
    Whole(u32),
}

/// How many slices a relight's work is cut into (ADR-948): each frame relights one, a quarter of
/// the patches' light and a quarter of the probes, so a frame pays a quarter of a whole bounce.
pub(super) const RELIGHT_SLICES: u32 = 4;

/// How many slices of work settle a relit grid after a change of `change` of its brightest
/// patch's light (1 for a new bake: everything) (ADR-948): enough bounces that what is left of
/// it is under `mesh::RELIGHT_SETTLED` at its brightest patch's albedo (each bounce gives back at
/// most that much of the last), a sweep of every slice a bounce, and one sweep more.
pub(super) fn relight_settle(relight: &crate::host::gui::mesh::Relight, change: f32) -> u32 {
    let settled = crate::host::gui::mesh::RELIGHT_SETTLED;
    let brightest = relight
        .patches
        .iter()
        .flat_map(|patch| patch[6..9].iter().copied())
        .fold(0.0f32, f32::max)
        .clamp(0.0, crate::host::gui::mesh::RELIGHT_MOST_ALBEDO);
    let bounces = if brightest <= 0.0 {
        1.0
    } else {
        ((settled / change.max(settled)).ln() / brightest.ln())
            .ceil()
            .max(1.0)
    };
    (bounces as u32 + 1) * RELIGHT_SLICES
}

/// `relight_data`'s words for a grid of `probes` (ADR-948): eight of counts (the patches, the
/// probes, where the offsets start, where the entries start, 1 when a next grid follows, and the
/// first patch and first probe of the frame's slice, written each frame it relights), nine
/// f32s a patch, one more offset than probes, then ten words an entry (its patch, nine weights).
pub(super) fn relight_words(
    relight: &crate::host::gui::mesh::Relight,
    probes: u32,
    has_next: bool,
) -> Vec<u32> {
    let patches = relight.patches.len() as u32;
    let offsets_at = 8 + patches * 12;
    let entries_at = offsets_at + probes + 1;
    let mut words = vec![
        patches,
        probes,
        offsets_at,
        entries_at,
        has_next as u32,
        0,
        0,
        0,
    ];
    words.extend(
        relight
            .patches
            .iter()
            .flatten()
            .map(|number| number.to_bits()),
    );
    words.extend(relight.offsets.iter().copied());
    for (patch, weights) in relight.entries.iter() {
        words.push(*patch);
        words.extend(weights.iter().map(|weight| weight.to_bits()));
    }
    words
}

/// `mesh::Probes::sh` as the shader's `probe_sh` reads it: each probe's 27 numbers as nine
/// vec4s, rgb and a spare 0.
pub(super) fn probe_bytes(sh: &[f32]) -> Vec<u8> {
    sh.as_chunks::<3>()
        .0
        .iter()
        .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 0.0])
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// A buffer of at least `size` bytes (and never empty: a binding needs something).
fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16).next_multiple_of(16),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// `mesh::skin_table` on the device: one `Rgba32Float` texel a table entry, row by row, so the
/// shader's `skin_diffuse` reads the numbers the CPU painter's does.
fn skin_table_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width: SKIN_TABLE_WIDTH as u32,
        height: SKIN_TABLE_HEIGHT as u32,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("mesh skin table"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &skin_table_bytes(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SKIN_TABLE_WIDTH as u32 * 16),
            rows_per_image: Some(SKIN_TABLE_HEIGHT as u32),
        },
        size,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// The skin table as the bytes of its texture: red, green, blue and 1, four floats a texel.
pub(super) fn skin_table_bytes() -> Vec<u8> {
    skin_table()
        .iter()
        .flat_map(|texel| [texel[0], texel[1], texel[2], 1.0])
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn one_pixel(device: &wgpu::Device, queue: &wgpu::Queue, rgba: [u8; 4]) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("mesh default texture"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Whether a draw is drawn by the colour pass's `sure` pipelines (ADR-947): opaque, near, and of a
/// surface `mesh_fragment` never discards on (the cut-out, blended, hair and eye surfaces do, by
/// their alpha or coverage), so its depth may be tested and written before it is shaded.
fn never_discards(draw: &DrawPlan) -> bool {
    !draw.blended && !draw.distant && matches!(draw.surface, Surface::Skin | Surface::Standard)
}

/// ADR-974: whether `draw` is a body's solid: its skin alone. The box's inside is told by the parity
/// of the surfaces before a voxel, so a shell that is not closed in itself (a garment's open tube) or
/// stands round her (a studio's backdrop, a room) turned all of the box solid.
fn fills_a_body(draw: &DrawPlan) -> bool {
    draw.casts && matches!(draw.surface, Surface::Skin)
}

/// ADR-974: whether her body is drawn into her box (`BROOD_BODY_VOLUME=0`: not, for a
/// timing pair; the shading's cone then reads an empty body).
fn body_volume_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("BROOD_BODY_VOLUME").map_or(true, |value| value != "0"))
}

/// The samples a pixel scenes are drawn with on `adapter`'s `device`: four; eight when asked
/// (`BROOD_GUI_SAMPLES=8`) and both the scene's colour and depth formats can be multisampled 8×
/// (the device asked for the adapter's own format features), so a `:hair` or `:strands`
/// surface's coverage has nine levels, not five (ADR-799). Four is the default: on the game
/// that asked for eight, its figure's hair looked the same at eight, and its cost could not
/// be measured cleanly.
pub(super) fn scene_samples(adapter: &wgpu::Adapter, device: &wgpu::Device) -> u32 {
    if std::env::var("BROOD_GUI_SAMPLES").as_deref() != Ok("8")
        || !device
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
    {
        return FALLBACK_SAMPLES;
    }
    let eight = |format| {
        adapter
            .get_texture_format_features(format)
            .flags
            .sample_count_supported(8)
    };
    if eight(LIGHT_FORMAT) && eight(DEPTH_FORMAT) {
        8
    } else {
        FALLBACK_SAMPLES
    }
}

/// A mesh vertex as the shader's `VertexIn` reads it.
const MESH_ATTRIBUTES: [wgpu::VertexAttribute; 14] = {
    let packed = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x2,
        3 => Float32x4,
        4 => Uint32x4,
        5 => Float32x4,
        6 => Float32,
        7 => Float32x3,
        8 => Float32x2,
        9 => Float32,
        10 => Float32,
        11 => Uint32x4,
        12 => Float32x4
    ];
    // (after the skin a garment lies on, ADR-846, which the contact passes alone read: six floats
    // no attribute names) its UV island's span (ADR-865)
    [
        packed[0],
        packed[1],
        packed[2],
        packed[3],
        packed[4],
        packed[5],
        packed[6],
        packed[7],
        packed[8],
        packed[9],
        packed[10],
        packed[11],
        packed[12],
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 42 * 4,
            shader_location: 13,
        },
    ]
};

fn mesh_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: (VERTEX_FLOATS * 4) as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &MESH_ATTRIBUTES,
    }
}

/// The colour pass's pipelines: a mesh's four (its faces, whether it blends) and the hair's depth
/// and front passes (ADR-802).
pub(super) struct ColourPipelines {
    /// Indexed by `double_sided as usize * 2 + blended as usize`.
    pub(super) meshes: [wgpu::RenderPipeline; 4],
    /// The same for a `:distant` draw (ADR-856, ADR-939): tested less-or-equal against what is
    /// drawn, never writing depth, so distant draws lie over one another in the order drawn.
    pub(super) distant: [wgpu::RenderPipeline; 4],
    /// An opaque draw that never discards (`:skin`, `:standard`; ADR-947), one-sided and
    /// double-sided: as `meshes`, its depth tested before its fragments run.
    pub(super) sure: [wgpu::RenderPipeline; 2],
    pub(super) hair_depth: [wgpu::RenderPipeline; 2],
    pub(super) hair_front: [wgpu::RenderPipeline; 2],
}

impl ColourPipelines {
    /// `scattered`: for a scene with `:subsurface` (ADR-870), each pipeline writing its skin's
    /// scattering light into a second target beside its light (`fs_mesh_scattered`). `moving`:
    /// for a scene with `:temporal` (ADR-884), each writing its fragments' motion into a third
    /// (`temporal::VELOCITY_FORMAT`; the second is then no target without `scattered`), but for a
    /// blended surface, which leaves the motion of what lies behind it, and the hair's depth pass.
    fn new(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        samples: u32,
        scattered: bool,
        moving: bool,
    ) -> ColourPipelines {
        let vertex_layout = Some(mesh_vertex_layout());
        // a colour pipeline: its faces, whether it blends, and its fragment entry, depth state and
        // colour writes (the hair's depth and front passes differ there, ADR-802)
        let make_with = |double_sided: bool,
                         blended: bool,
                         entry: &str,
                         depth_write: bool,
                         depth_compare: wgpu::CompareFunction,
                         write_mask: wgpu::ColorWrites| {
            let target = Some(wgpu::ColorTargetState {
                format: LIGHT_FORMAT,
                blend: blended.then_some(PREMULTIPLIED_OVER),
                write_mask,
            });
            let motion_target = Some(wgpu::ColorTargetState {
                format: super::temporal::VELOCITY_FORMAT,
                blend: None,
                write_mask: if blended {
                    wgpu::ColorWrites::empty()
                } else {
                    write_mask
                },
            });
            // (with the skin's scattering light, its colour fourth, ADR-946)
            let colour_target: &[Option<wgpu::ColorTargetState>] = match (scattered, moving) {
                (false, false) => &[target],
                (true, false) => &[target.clone(), target.clone(), None, target],
                (false, true) => &[target, None, motion_target],
                (true, true) => &[target.clone(), target.clone(), motion_target, target],
            };
            let entry = match (scattered, moving, entry) {
                (true, false, "fs_mesh") => "fs_mesh_scattered",
                (true, false, "fs_mesh_sure") => "fs_mesh_sure_scattered",
                (false, true, "fs_mesh_sure") => "fs_mesh_sure_moving",
                (true, true, "fs_mesh_sure") => "fs_mesh_sure_scattered_moving",
                (true, false, "fs_hair_front") => "fs_hair_front_scattered",
                (false, true, "fs_mesh") => "fs_mesh_moving",
                (false, true, "fs_hair_front") => "fs_hair_front_moving",
                (true, true, "fs_mesh") => "fs_mesh_scattered_moving",
                (true, true, "fs_hair_front") => "fs_hair_front_scattered_moving",
                _ => entry,
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mesh"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_mesh"),
                    compilation_options: Default::default(),
                    buffers: std::slice::from_ref(&vertex_layout),
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: if double_sided {
                        None
                    } else {
                        Some(wgpu::Face::Back)
                    },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(depth_compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    // the shader's `SAMPLES`: how many bits of a hair's coverage mask it fills
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[
                            ("SAMPLES", f64::from(samples)),
                            (
                                "SHADOW_MASK_WHY",
                                f64::from(u8::from(super::shadow_mask::why())),
                            ),
                        ],
                        ..Default::default()
                    },
                    targets: colour_target,
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let make = |double_sided: bool, blended: bool| {
            make_with(
                double_sided,
                blended,
                "fs_mesh",
                !blended,
                wgpu::CompareFunction::Less,
                wgpu::ColorWrites::ALL,
            )
        };
        // a `:distant` draw's (ADR-939): every distant draw is placed at the far plane's one depth,
        // so against each other they tie, and which won the test was each pixel's rounding
        let make_distant = |double_sided: bool, blended: bool| {
            make_with(
                double_sided,
                blended,
                "fs_mesh",
                false,
                wgpu::CompareFunction::LessEqual,
                wgpu::ColorWrites::ALL,
            )
        };
        // the hair's two passes, one-sided and double-sided (ADR-802): its coverage to depth alone,
        // then its colour where that depth is its own
        let hair_depth = [false, true].map(|double_sided| {
            make_with(
                double_sided,
                false,
                "fs_hair_depth",
                true,
                wgpu::CompareFunction::Less,
                wgpu::ColorWrites::empty(),
            )
        });
        let hair_front = [false, true].map(|double_sided| {
            make_with(
                double_sided,
                false,
                "fs_hair_front",
                false,
                wgpu::CompareFunction::Equal,
                wgpu::ColorWrites::ALL,
            )
        });
        ColourPipelines {
            meshes: [
                make(false, false),
                make(false, true),
                make(true, false),
                make(true, true),
            ],
            distant: [
                make_distant(false, false),
                make_distant(false, true),
                make_distant(true, false),
                make_distant(true, true),
            ],
            sure: [false, true].map(|double_sided| {
                make_with(
                    double_sided,
                    false,
                    "fs_mesh_sure",
                    true,
                    wgpu::CompareFunction::Less,
                    wgpu::ColorWrites::ALL,
                )
            }),
            hair_depth,
            hair_front,
        }
    }
}

/// Where a fibre pass's pipeline reads a strand's vertices from: its mesh's vertex buffer, straight
/// from point to point; curves through its kept points (ADR-931); or its kept points straight,
/// by its vertex index alone, for a mesh stored once a point (ADR-960).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FibreVertices {
    Mesh,
    Curve,
    Kept,
}

/// How many pipelines a fibre pass keeps: each of `FIBRE_PIPELINE_WAYS`.
const FIBRE_WAYS: usize = 6;

/// The ways a fibre pass's pipelines are made, in the order they are kept: one-sided and
/// double-sided, each from each source of its vertices (`FibreVertices`).
const FIBRE_PIPELINE_WAYS: [(bool, FibreVertices); FIBRE_WAYS] = [
    (false, FibreVertices::Mesh),
    (true, FibreVertices::Mesh),
    (false, FibreVertices::Curve),
    (true, FibreVertices::Curve),
    (false, FibreVertices::Kept),
    (true, FibreVertices::Kept),
];

/// Which of a fibre pass's pipelines (`FIBRE_PIPELINE_WAYS`) draws a draw of these sides from
/// these vertices.
fn fibre_pipeline_way(double_sided: bool, vertices: FibreVertices) -> usize {
    let source = match vertices {
        FibreVertices::Mesh => 0,
        FibreVertices::Curve => 1,
        FibreVertices::Kept => 2,
    };
    usize::from(double_sided) + 2 * source
}

/// Whether `draw` is drawn from its kept points by its vertex index alone, no vertex buffer bound
/// (ADR-960): a kept strand draw of a mesh stored once a point. Its fibre passes and opacity maps
/// draw it so; any other pass a draw of such a mesh is drawn in reads the vertex buffer made back
/// from its points (`MeshGpu::expand_strands`).
fn drawn_by_index(draw: &DrawPlan, mesh: &GpuMesh) -> bool {
    draw.kept_strands && mesh.points.is_some()
}

/// Whether `draw` is drawn anywhere from its mesh's vertex buffer (ADR-960): every draw but a
/// `:fibres` one drawn by its vertex index alone.
fn reads_vertex_buffer(draw: &DrawPlan, mesh: &GpuMesh) -> bool {
    !(draw.fibres && drawn_by_index(draw, mesh))
}

/// A fibre pass's pipeline (ADR-813, `fibres.rs`): single-sample, against the fibres' own depth,
/// never writing it; its faces, its fragment `entry`, its depth test and its colour targets. Its
/// vertices from a vertex buffer, or `vs_fibre_curve`'s (ADR-931) or `vs_strand_kept`'s (ADR-960),
/// read from none.
#[allow(clippy::too_many_arguments)]
fn fibre_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    samples: u32,
    (double_sided, vertices): (bool, FibreVertices),
    entry: &str,
    depth_compare: wgpu::CompareFunction,
    targets: &[Option<wgpu::ColorTargetState>],
) -> wgpu::RenderPipeline {
    let vertex_layout = Some(mesh_vertex_layout());
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(match vertices {
                FibreVertices::Mesh => "vs_mesh",
                FibreVertices::Curve => "vs_fibre_curve",
                FibreVertices::Kept => "vs_strand_kept",
            }),
            // (the fibres' own: their surface known as the shader is made, ADR-926)
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("FIBRE_PASS", 1.0)],
                ..Default::default()
            },
            buffers: if vertices == FibreVertices::Mesh {
                std::slice::from_ref(&vertex_layout)
            } else {
                &[]
            },
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: if double_sided {
                None
            } else {
                Some(wgpu::Face::Back)
            },
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(depth_compare),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[
                    ("SAMPLES", f64::from(samples)),
                    (
                        "SHADOW_MASK_WHY",
                        f64::from(u8::from(super::shadow_mask::why())),
                    ),
                    ("FIBRE_PASS", 1.0),
                ],
                ..Default::default()
            },
            targets,
        }),
        multiview_mask: None,
        cache: super::pipeline_cache::of(device).as_ref(),
    })
}

impl MeshGpu {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, samples: u32) -> MeshGpu {
        // whether this device has the slot a skin's flush map takes (ADR-876)
        let flush_slot =
            device.limits().max_sampled_textures_per_shader_stage >= FLUSH_SAMPLED_TEXTURES;
        // … and the slot the shadow maps' ranges take (ADR-929)
        let range_slot = device.limits().max_storage_buffers_per_shader_stage
            >= MESH_STORAGE_BUFFERS_WITHOUT_MASK;
        // … and the slot the soft shadows' mask takes (ADR-957)
        let mask_slot =
            device.limits().max_storage_buffers_per_shader_stage >= MESH_STORAGE_BUFFERS;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("brood gui meshes"),
            source: wgpu::ShaderSource::Wgsl(mesh_source(
                flush_slot,
                range_slot,
                mask_slot,
                device
                    .features()
                    .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST),
            )),
        });
        let uniform = |binding: u32, dynamic: bool| wgpu::BindGroupLayoutEntry {
            binding,
            // (the contact passes pose vertices in compute, ADR-805)
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        // a shadow map array (ADR-788): the largest maps at binding 2, the smaller at 5 (ADR-800);
        // read in compute too, by `cs_strand_lit` (ADR-926)
        let shadow_maps = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        // the colour passes read the scene's shadow maps; the passes that render them cannot
        let mut scene_entries = vec![
            uniform(0, true),
            storage(1),
            shadow_maps(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            // the skin table, loaded texel by texel: no sampler, so not filterable
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            shadow_maps(5),
            // the hair's nearest depth (ADR-827), which its opacity pass reads, and its opacity
            // pyramid (ADR-879), which the colour pass does (loaded texel by texel: not
            // filterable), and a strand's point in the wide lights' shadow (`cs_strand_boxed`)
            shadow_maps(7),
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            // the casters' pyramid (ADR-837), loaded texel by texel at a chosen level
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            // what lies behind the see-through draws (ADR-842), loaded at the fragment's pixel
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            // the bounced light's probes (ADR-861), read by index: a storage buffer, since the
            // fragment stage's sixteen sampled textures are all taken
            wgpu::BindGroupLayoutEntry {
                binding: 11,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the ground-truth occlusion's grid (ADR-885), read by index, for the same reason
            wgpu::BindGroupLayoutEntry {
                binding: 12,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the scene's environment, prefiltered (ADR-892), read by index, for the same reason
            wgpu::BindGroupLayoutEntry {
                binding: 13,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the area lights' fit (ADR-896), read by index, for the same reason
            wgpu::BindGroupLayoutEntry {
                binding: 14,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the last frame's light the screen-space reflections read (ADR-897), by index, for
            // the same reason
            wgpu::BindGroupLayoutEntry {
                binding: 15,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the screen-space global illumination's grid (ADR-898), by index, for the same
            // reason (the fibres' group's seventh storage buffer of the stage's eight)
            wgpu::BindGroupLayoutEntry {
                binding: 16,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            // the fog's integrated froxel grid (ADR-900), by index, for the same reason (the
            // fibres' group's eighth storage buffer of the stage's eight: its last)
            wgpu::BindGroupLayoutEntry {
                binding: 17,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ];
        // the sky through the hair (ADR-958): a 3D texture (the stage's storage buffers are all
        // taken), read by the colour pass and by `cs_strand_lit`
        scene_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 19,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        });
        // the shadow maps' ranges (ADR-929), read by index, where the device has the slot
        if range_slot {
            scene_entries.push(wgpu::BindGroupLayoutEntry {
                binding: 18,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        // the soft shadows' mask (ADR-957), read by index, where the device has the slot (and so
        // the ranges' too)
        if mask_slot {
            scene_entries.push(wgpu::BindGroupLayoutEntry {
                binding: 20,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        // the hair opacity pass's (ADR-827): the shadow passes' scene group, and the hair's
        // nearest depth it measures each fragment from
        let opacity_scene_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hair opacity scene"),
                entries: &[uniform(0, true), storage(1), shadow_maps(7)],
            });
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh scene"),
            entries: &scene_entries,
        });
        // the fibres' scene group (ADR-813): the scene's, and the pixels' three nearest fibre depths
        let mut fibre_scene_entries = scene_entries.to_vec();
        fibre_scene_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        let fibre_scene_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("fibre scene"),
                entries: &fibre_scene_entries,
            });
        let shadow_scene_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("mesh shadow scene"),
                entries: &[uniform(0, true), storage(1)],
            });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh draw"),
            entries: &[uniform(0, true)],
        });
        // the morph offsets, and the scene's posed vertices that a pressed draw reads (ADR-805)
        let morph_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh morphs"),
            entries: &[storage(0), storage(1)],
        });
        // the contact passes' own (ADR-805): the morph offsets alone (they write the posed vertices),
        // and the mesh's vertices, the contacts, their depths, the posed vertices, the softness
        let contact_morph_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("contact morphs"),
                entries: &[storage(0)],
            });
        let compute_storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let contact_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("contacts"),
            entries: &[
                compute_storage(8, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                compute_storage(10, false),
                compute_storage(11, false),
                compute_storage(12, true),
                // (its squeezed skin relaxed, ADR-822: its ring index and its rest and work)
                compute_storage(17, true),
                compute_storage(18, false),
                // (the sky's density `cs_strand_lit` adds each kept point to, ADR-958)
                compute_storage(19, false),
                // (`texture_sampler`: her box, which `cs_strand_boxed` marches through, ADR-974)
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let box_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hair box"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut material_entries = vec![
            texture(0),
            texture(1),
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            texture(3),
            // the detail tile (ADR-797), through the same repeating sampler
            texture(4),
            // a skin's regions map (ADR-826)
            texture(5),
            // the expression wrinkles (ADR-817): the compress and stretch maps, the two zone masks
            // (13 on: the contact passes hold 8 … 12 of this group in the same module)
            texture(13),
            texture(14),
            texture(15),
            texture(16),
        ];
        // a skin's flush map (ADR-876), on a device with the slot for it
        if flush_slot {
            material_entries.push(texture(17));
        }
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh material"),
            entries: &material_entries,
        });
        let layouts = [
            Some(&scene_layout),
            Some(&draw_layout),
            Some(&morph_layout),
            Some(&material_layout),
        ];
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let vertex_layout = Some(mesh_vertex_layout());
        // the colour pipelines (ADR-802's hair passes among them)
        let colour = ColourPipelines::new(device, &module, &layout, samples, false, false);
        // the fibres' two passes (ADR-813, `fibres.rs`), one-sided and double-sided: single-sample,
        // against the fibres' own depth, never writing it
        let fibre_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fibre"),
            bind_group_layouts: &[
                Some(&fibre_scene_layout),
                Some(&draw_layout),
                Some(&morph_layout),
                Some(&material_layout),
            ],
            immediate_size: 0,
        });
        let fibre_layers_pipelines = FIBRE_PIPELINE_WAYS.map(|way| {
            fibre_pipeline(
                device,
                &module,
                &fibre_layout,
                samples,
                way,
                "fs_fibre_layers",
                wgpu::CompareFunction::Less,
                &[Some(super::fibres::transmit_target())],
            )
        });
        let fibre_front_pipelines = FIBRE_PIPELINE_WAYS.map(|way| {
            fibre_pipeline(
                device,
                &module,
                &fibre_layout,
                samples,
                way,
                "fs_fibre_front",
                wgpu::CompareFunction::LessEqual,
                &[Some(super::fibres::accum_target())],
            )
        });
        let fibre_full = super::fibres::FibreFullScreen::new(device);
        let shadow_layouts = [
            Some(&shadow_scene_layout),
            Some(&draw_layout),
            Some(&morph_layout),
            Some(&material_layout),
        ];
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh shadow"),
            bind_group_layouts: &shadow_layouts,
            immediate_size: 0,
        });
        // both faces, no depth bias: the receiver is biased instead, as on the CPU painter; and the
        // exit maps' (ADR-915), the faces turned away from the light alone: where it leaves the
        // first layer it met
        let shadow_pipeline_culling = |label, cull_mode| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&shadow_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_shadow"),
                    compilation_options: Default::default(),
                    buffers: std::slice::from_ref(&vertex_layout),
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_shadow"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let shadow_pipeline = shadow_pipeline_culling("mesh shadow", None);
        let shadow_exit_pipeline =
            shadow_pipeline_culling("mesh shadow exit", Some(wgpu::Face::Front));
        // the hair's opacity maps (ADR-827): its nearest depth, every fragment kept, then its
        // density, each fragment added into the slices behind that depth it falls before
        // (each from a vertex buffer, then by its vertex index alone, ADR-960)
        let opacity_vertices = |by_index: bool| wgpu::VertexState {
            module: &module,
            entry_point: Some(if by_index {
                "vs_shadow_strand_kept"
            } else {
                "vs_shadow"
            }),
            compilation_options: Default::default(),
            buffers: if by_index {
                &[]
            } else {
                std::slice::from_ref(&vertex_layout)
            },
        };
        let opacity_front_pipelines = [false, true].map(|by_index| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("hair nearest depth"),
                layout: Some(&shadow_layout),
                vertex: opacity_vertices(by_index),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_hair_opacity_front"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        });
        let opacity_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hair opacity"),
            bind_group_layouts: &[
                Some(&opacity_scene_layout),
                Some(&draw_layout),
                Some(&morph_layout),
                Some(&material_layout),
            ],
            immediate_size: 0,
        });
        let adding = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        // ADR-974, the body volume's: the shadow passes' scene group, the parity it
        // flips and the boxes; drawn with no depth, every fragment counted, into a 32 × 32 target
        let body_volume_scene_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("body volume scene"),
                entries: &[
                    uniform(0, true),
                    storage(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 21,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 22,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let body_volume_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("body volume"),
            bind_group_layouts: &[
                Some(&body_volume_scene_layout),
                Some(&draw_layout),
                Some(&morph_layout),
            ],
            immediate_size: 0,
        });
        let body_volume_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("body volume"),
            layout: Some(&body_volume_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_body_volume"),
                compilation_options: Default::default(),
                buffers: std::slice::from_ref(&vertex_layout),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_body_volume"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
                })],
            }),
            multiview_mask: None,
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        let body_volume_target = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("body volume target"),
                size: wgpu::Extent3d {
                    width: super::hair_sky::SIDE,
                    height: super::hair_sky::SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let opacity_pipelines = [false, true].map(|by_index| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("hair opacity"),
                layout: Some(&opacity_layout),
                vertex: opacity_vertices(by_index),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_hair_opacity"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HAIR_OPACITY_FORMAT,
                        blend: Some(wgpu::BlendState {
                            color: adding,
                            alpha: adding,
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        });
        // what is bound for the hair's nearest depths and its pyramid (ADR-879) where a scene
        // has no shadow view: one layer each, which no receiver reads
        let empty_array = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                })
        };
        let no_opacity_front = empty_array("no hair nearest depth", DEPTH_FORMAT);
        let no_hair_pyramid = empty_array("no hair opacity pyramid", HAIR_OPACITY_FORMAT);
        let no_shadows = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("no shadow maps"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        // the casters' pyramid (ADR-837): its own module, as its group 0 is not the scene's
        let pyramid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("casters' pyramid"),
            source: wgpu::ShaderSource::Wgsl(CASTER_PYRAMID_SRC.into()),
        });
        let pyramid_level_out = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::R32Float,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let pyramid_first_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("casters' pyramid first"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    pyramid_level_out(1),
                ],
            });
        let pyramid_next_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("casters' pyramid next"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    pyramid_level_out(3),
                ],
            });
        let pyramid_pipeline = |layout: &wgpu::BindGroupLayout, entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &pyramid_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let pyramid_first_pipeline = pyramid_pipeline(&pyramid_first_layout, "first");
        let pyramid_next_pipeline = pyramid_pipeline(&pyramid_next_layout, "next");
        // the shadow maps' ranges (ADR-929): a step's numbers, the maps' array, the ranges
        let shadow_range_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("shadow ranges"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let shadow_range_pipeline = {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("shadow ranges"),
                source: wgpu::ShaderSource::Wgsl(SHADOW_RANGE_SRC.into()),
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow ranges"),
                bind_group_layouts: &[Some(&shadow_range_layout)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("shadow ranges"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("cs_shadow_range"),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        // the hair's opacity pyramid (ADR-879): its own module too
        let hair_pyramid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hair opacity pyramid"),
            source: wgpu::ShaderSource::Wgsl(HAIR_PYRAMID_SRC.into()),
        });
        let hair_pyramid_in = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let hair_pyramid_out = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: HAIR_PYRAMID_FORMAT,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let unfiltered = wgpu::TextureSampleType::Float { filterable: false };
        let hair_pyramid_first_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hair opacity pyramid first"),
                entries: &[
                    hair_pyramid_in(0, wgpu::TextureSampleType::Depth),
                    hair_pyramid_in(1, unfiltered),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    hair_pyramid_out(3),
                ],
            });
        let hair_pyramid_next_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("hair opacity pyramid next"),
                entries: &[hair_pyramid_in(4, unfiltered), hair_pyramid_out(5)],
            });
        let hair_pyramid_pipeline = |layout: &wgpu::BindGroupLayout, entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("hair opacity pyramid"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("hair opacity pyramid"),
                layout: Some(&pipeline_layout),
                module: &hair_pyramid_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let hair_pyramid_first_pipeline =
            hair_pyramid_pipeline(&hair_pyramid_first_layout, "first");
        let hair_pyramid_next_pipeline = hair_pyramid_pipeline(&hair_pyramid_next_layout, "next");
        let no_pyramid = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("no casters' pyramid"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let no_behind = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("nothing behind the see-through"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LIGHT_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let uniforms = wgpu::BufferUsages::UNIFORM;
        let storage_usage = wgpu::BufferUsages::STORAGE;
        // the contact passes (ADR-805): each pressed vertex posed once, each contact's deepest press
        // found, then the vertices pressed; the vertex stages read them
        let contact_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("contacts"),
                bind_group_layouts: &[
                    Some(&shadow_scene_layout),
                    Some(&draw_layout),
                    Some(&contact_morph_layout),
                    Some(&contact_layout),
                ],
                immediate_size: 0,
            });
        let contact_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&contact_pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let contact_depth_pipeline = contact_pipeline("cs_contact_depth");
        let strand_kept_pipeline = contact_pipeline("cs_strand_kept");
        // (ADR-926: as the contact passes, but the scene group the colour pass binds, its lights'
        // shadow maps drawn by then)
        let strand_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(
                    &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("strands lit"),
                        bind_group_layouts: &[
                            Some(&scene_layout),
                            Some(&draw_layout),
                            Some(&contact_morph_layout),
                            Some(&contact_layout),
                        ],
                        immediate_size: 0,
                    }),
                ),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let strand_lit_pipeline = strand_pipeline("cs_strand_lit");
        // (ADR-974: after her box is walked)
        let strand_boxed_pipeline = strand_pipeline("cs_strand_boxed");
        // (ADR-948: a probe grid's relight, on the colour scene's group too, its shadow maps drawn
        // by then, and a group of its own: its patches and rays, its scratch, the grid it adds to)
        let relight_storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let relight_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("probe relight"),
            entries: &[
                relight_storage(20, true),
                relight_storage(21, false),
                relight_storage(22, false),
            ],
        });
        let relight_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("probe relight"),
                bind_group_layouts: &[Some(&scene_layout), Some(&relight_layout)],
                immediate_size: 0,
            });
        let relight_pipelines =
            ["cs_relight_leaving", "cs_relight_gather", "cs_relight_add"].map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&relight_pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: super::pipeline_cache::of(device).as_ref(),
                })
            });
        let contact_deform_pipeline = contact_pipeline("cs_contact_deform");
        // (and the push-out net for garments, last, ADR-839)
        let garment_push_out_pipeline = contact_pipeline("cs_garment_push_out");
        // (and before it a garment carried by its skin, ADR-846)
        let garment_carry_pipeline = contact_pipeline("cs_garment_carry");
        let contact_relax_pipelines = [
            contact_pipeline("cs_relax_gather"),
            contact_pipeline("cs_relax_mask"),
            contact_pipeline("cs_relax_even"),
            contact_pipeline("cs_relax_odd"),
            contact_pipeline("cs_relax_scatter"),
        ];
        let contact_press_pipelines = [
            contact_pipeline("cs_press_gather"),
            contact_pipeline("cs_press_smooth_out"),
            contact_pipeline("cs_press_smooth_back"),
            contact_pipeline("cs_press_scatter"),
        ];
        let contact_mush_pipelines = [
            contact_pipeline("cs_mush_clear"),
            contact_pipeline("cs_mush_gather"),
            contact_pipeline("cs_mush_even"),
            contact_pipeline("cs_mush_odd"),
            contact_pipeline("cs_mush_place"),
        ];
        let skin_ring_pipelines = [
            contact_pipeline("cs_skin_ring_out"),
            contact_pipeline("cs_skin_ring_back"),
            contact_pipeline("cs_skin_ring_mark"),
            contact_pipeline("cs_skin_ring_lift"),
        ];
        // bound where a scene presses nothing: a posed vertex's worth of zeros
        let no_posed = buffer(device, "no posed vertices", 48, storage_usage);
        // (bound for the relax of a pressed mesh that has none, ADR-822)
        let no_ring = buffer(device, "no ring", 48, storage_usage);
        let no_ring_work = buffer(device, "no ring work", 48, storage_usage);
        MeshGpu {
            samples,
            contact_morph_layout,
            contact_layout,
            strand_expand: StrandExpand::new(device),
            contact_depth_pipeline,
            strand_kept_pipeline,
            strand_lit_pipeline,
            strand_boxed_pipeline,
            box_sampler,
            relight_layout,
            relight_pipelines,
            contact_deform_pipeline,
            garment_push_out_pipeline,
            garment_carry_pipeline,
            carry_refused: false,
            contact_relax_pipelines,
            cord_pipelines: super::cords::CordPipelines::new(device),
            cord_kept: Vec::new(),
            contact_press_pipelines,
            skin_ring_pipelines,
            contact_mush_pipelines,
            no_posed,
            no_ring,
            no_ring_work,
            colour,
            scattered_colour: None,
            moving_colour: None,
            scattered_moving_colour: None,
            fibre_layout,
            fibre_front_moving_pipelines: None,
            temporal_passes: None,
            backdrop: None,
            mesh_module: module,
            mesh_layout: layout,
            subsurface_passes: None,
            local_passes: None,
            bloom_passes: None,
            programs: Default::default(),
            depth_of_field_pipelines: None,
            motion_blur_pipelines: None,
            auto_exposure_passes: None,
            offscreen: false,
            frame: 0,
            fibre_scene_layout,
            fibre_layers_pipelines,
            fibre_front_pipelines,
            fibre_full,
            finish: super::finish::FinishPass::new(device, queue, samples),
            shadow_pipeline,
            shadow_exit_pipeline,
            shadow_scene_layout,
            opacity_front_pipelines,
            opacity_pipelines,
            opacity_scene_layout,
            no_opacity_front,
            no_hair_pyramid,
            shadow_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("mesh shadows"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                compare: Some(wgpu::CompareFunction::LessEqual),
                ..Default::default()
            }),
            no_shadows,
            pyramid_first_pipeline,
            pyramid_next_pipeline,
            pyramid_first_layout,
            pyramid_next_layout,
            no_pyramid,
            hair_pyramid_first_pipeline,
            hair_pyramid_next_pipeline,
            hair_pyramid_first_layout,
            hair_pyramid_next_layout,
            no_behind,
            no_probes: buffer(device, "no probes", 9 * 16, wgpu::BufferUsages::STORAGE),
            gtao_pipelines: None,
            ssr_pipelines: None,
            no_ssr: buffer(
                device,
                "no screen-space reflections",
                16,
                wgpu::BufferUsages::STORAGE,
            ),
            fog_pipelines: None,
            no_fog: buffer(device, "no fog", 16, wgpu::BufferUsages::STORAGE),
            shadow_mask_pipelines: None,
            no_shadow_mask: {
                let stand_in = buffer(
                    device,
                    "no shadow mask",
                    16,
                    wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                );
                // (every bit set: no surface)
                queue.write_buffer(&stand_in, 0, &[0xff; 16]);
                stand_in
            },
            no_shadow_ranges: {
                let none = [-1.0f32, 0.0].repeat(MAX_SHADOW_VIEWS);
                let buffer = buffer(
                    device,
                    "no shadow ranges",
                    (none.len() * 4) as u64,
                    wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                );
                queue.write_buffer(&buffer, 0, &floats_bytes(&none));
                buffer
            },
            shadow_range_pipeline,
            shadow_range_layout,
            ssgi_pipelines: None,
            hair_sky: super::hair_sky::HairSky::new(device),
            body_volume_pipeline,
            body_volume_scene_layout,
            body_volume_target,
            no_ssgi: buffer(
                device,
                "no screen-space global illumination",
                16,
                wgpu::BufferUsages::STORAGE,
            ),
            environments: super::environment::EnvironmentMaps::new(device),
            no_gtao: buffer(
                device,
                "no ground-truth occlusion",
                16,
                wgpu::BufferUsages::STORAGE,
            ),
            area_light_table: super::area_lights::table_buffer(device, queue),
            skin_table: skin_table_texture(device, queue),
            scene_buffer: buffer(device, "mesh scenes", SCENE_BYTES, uniforms),
            scene_capacity: SCENE_BYTES,
            draw_buffer: buffer(device, "mesh draws", DRAW_BYTES * 16, uniforms),
            draw_capacity: DRAW_BYTES * 16,
            palette_buffer: buffer(
                device,
                "mesh palettes",
                64 * 256,
                storage_usage | wgpu::BufferUsages::COPY_SRC,
            ),
            palette_capacity: 64 * 256,
            morph_offset_buffer: buffer(device, "mesh morph offsets", 32 * 256, storage_usage),
            morph_offset_capacity: 32 * 256,
            scene_layout,
            draw_layout,
            morph_layout,
            material_layout,
            flush_slot,
            range_slot,
            mask_slot,
            white: one_pixel(device, queue, [255, 255, 255, 255]),
            flat: one_pixel(device, queue, [128, 128, 255, 255]),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("mesh textures"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                // trilinear through a smooth texture's mip chain (`mesh::mip_chain`), as the
                // CPU painter's `sample_lod`
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                // and up to sixteen taps along a footprint seen at a slant (ADR-866): skin turning
                // away from the eye (her sides, her limbs' edges) kept its pores and freckles
                // sharp across and no longer blurred to the slant's long axis
                anisotropy_clamp: 16,
                ..Default::default()
            }),
            meshes: HashMap::new(),
            targets: Vec::new(),
            timer: super::scene_timer::SceneTimer::new(device, queue),
            push_outs: super::push_outs::PushOutReader::new(device),
            posed_reader: super::posed_reader::PosedReader::new(),
            last_posed: None,
            strand_rooms: std::collections::HashMap::new(),
            displacement_reader: super::displacement_reader::DisplacementReader::new(),
            position_reader: super::displacement_reader::DisplacementReader::new(),
        }
    }

    /// Keep `mesh` on the device under `handle`.
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        handle: u32,
        mesh: &Mesh,
    ) {
        let count = mesh.positions.len();
        let paired = paired_points(mesh);
        // (a strand mesh's points where its drawing first uses them, ADR-970)
        let reordered = stored_by_point(mesh, paired)
            .then(|| in_drawn_order(mesh))
            .flatten();
        let mesh = reordered.as_ref().unwrap_or(mesh);
        // (its vertices in the order its indices first use them, and that order's reach,
        // ADR-921; carried in the skin pairs' words, which a mesh without them leaves free)
        // (its strands as curves, ADR-931: the codes, and each point's neighbours in its vertices'
        // word 37, which a mesh without skin pairs leaves free)
        let (curve_codes, curve_neighbours) = match (paired && mesh.skin_pairs.is_empty())
            .then(|| strand_curve(mesh))
            .flatten()
        {
            Some((codes, neighbours, segment_length)) => {
                (Some((codes, segment_length)), neighbours)
            }
            None => (None, Vec::new()),
        };
        let (first_use, reach) = if mesh.skin_pairs.is_empty() {
            first_use_order(&mesh.indices, count, paired)
        } else {
            (Vec::new(), Vec::new())
        };
        let in_drawn_order = !first_use.is_empty()
            && (0u32..)
                .zip(&first_use)
                .all(|(place, &point)| place == point);
        // `Mesh::from_parts` keeps a mesh under the limits every device allows; a device that
        // allows less leaves the mesh undrawn here rather than failing validation on this thread
        let limits = device.limits();
        // (a strand mesh stored once a point, ADR-960)
        let point_bytes = strand_points(mesh, paired, &first_use, &curve_neighbours);
        let vertex_bytes = point_bytes
            .as_ref()
            .map_or((count * VERTEX_FLOATS * 4) as u64, |bytes| {
                bytes.len() as u64
            });
        let index_bytes = (mesh.indices.len() * 4) as u64;
        // its morph offsets, one frame's, are a storage binding of their own
        let morph_bytes = if mesh.morphs.is_empty() {
            0
        } else {
            (count * 32) as u64
        };
        if vertex_bytes.max(index_bytes) > limits.max_buffer_size
            || morph_bytes > limits.max_storage_buffer_binding_size
        {
            eprintln!(
                "brood gui: mesh {handle} is too big for this device ({vertex_bytes} vertex bytes, {morph_bytes} morph-offset bytes); it will not be drawn"
            );
            self.meshes.remove(&handle);
            return;
        }
        let points = point_bytes.map(|bytes| {
            let points = buffer(
                device,
                "strand points",
                bytes.len() as u64,
                wgpu::BufferUsages::STORAGE,
            );
            queue.write_buffer(&points, 0, &bytes);
            points
        });
        let vertices = if points.is_none() {
            mesh_vertex_bytes(mesh, &first_use, &curve_neighbours)
        } else {
            Vec::new()
        };
        let vertex_buffer = points.is_none().then(|| {
            let vertex_buffer = buffer(
                device,
                "mesh vertices",
                vertices.len() as u64,
                // (read as storage too by the contact passes, ADR-805)
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
            );
            queue.write_buffer(&vertex_buffer, 0, &vertices);
            vertex_buffer
        });
        let indices = words_bytes(&mesh.indices);
        let index_buffer = buffer(
            device,
            "mesh indices",
            indices.len() as u64,
            wgpu::BufferUsages::INDEX,
        );
        queue.write_buffer(&index_buffer, 0, &indices);
        // (its strands as curves, ADR-931)
        let curve = curve_codes.map(|(codes, segment_length)| {
            let bytes = words_bytes(&codes);
            let indices = buffer(
                device,
                "strand curve",
                bytes.len() as u64,
                wgpu::BufferUsages::INDEX,
            );
            queue.write_buffer(&indices, 0, &bytes);
            StrandCurve {
                indices,
                index_count: codes.len() as u32,
                reach: curve_reach(&codes, &first_use),
                segment_length,
            }
        });
        // what its press reads beyond its vertices, one storage buffer (a compute stage binds at most
        // eight): its softness a vertex for the ring round a contact (ADR-805) and its garment cover
        // (ADR-839), a vec4 a vertex (softness 1, wholly soft, where it has a cover and no softness);
        // then its push-out colliders (ADR-839): a vec4 of how many, then three vec4 a sphere
        let has_softness = !mesh.softness.is_empty();
        let has_cover = !mesh.cover.is_empty();
        let has_colliders = !mesh.push_colliders.is_empty();
        let softness = (has_softness || has_cover || has_colliders).then(|| {
            let mut pressing: Vec<f32> = (0..count)
                .flat_map(|index| {
                    [
                        mesh.softness.get(index).copied().unwrap_or(1.0),
                        mesh.cover.get(index).copied().unwrap_or(0.0),
                        0.0,
                        0.0,
                    ]
                })
                .collect();
            pressing.extend_from_slice(&[mesh.push_colliders.len() as f32, 0.0, 0.0, 0.0]);
            for sphere in &mesh.push_colliders {
                pressing.extend_from_slice(sphere);
            }
            let bytes = floats_bytes(&pressing);
            let softness = buffer(
                device,
                "mesh softness",
                bytes.len() as u64,
                wgpu::BufferUsages::STORAGE,
            );
            queue.write_buffer(&softness, 0, &bytes);
            softness
        });
        // (and, for a mesh that can be pressed, what its squeezed skin is relaxed by, ADR-822)
        let ring = if has_softness { mesh_ring(mesh) } else { None };
        // (and its base mesh's cage, for Delta Mush over its skinned surface, ADR-951)
        let cage = if has_softness { mesh_cage(mesh) } else { None };
        self.meshes.insert(
            handle,
            GpuMesh {
                vertices: vertex_buffer,
                points,
                indices: index_buffer,
                index_count: mesh.indices.len() as u32,
                vertex_count: count as u32,
                morphs: mesh.morphs.clone(),
                has_tangents: mesh.tangents.is_some(),
                skinned: !mesh.joints.is_empty(),
                turning: !mesh.centres.is_empty(),
                bounds: mesh.bounds.clone(),
                softness,
                has_softness,
                has_cover,
                ring,
                cage,
                serial: {
                    static UPLOADS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    UPLOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                },
                skin_vertex_count: (!mesh.skin_pairs.is_empty())
                    .then_some(mesh.skin_vertex_count)
                    .flatten(),
                in_drawn_order,
                reach,
                paired,
                curve,
            },
        );
    }

    fn target(
        &mut self,
        device: &wgpu::Device,
        index: usize,
        size: (u32, u32),
        output: (u32, u32),
        tex_layout: &wgpu::BindGroupLayout,
        smooth: &wgpu::Sampler,
    ) {
        if self
            .targets
            .get(index)
            .is_some_and(|target| target.size == size && target.output == output)
        {
            return;
        }
        // (what a scene keeps that has no size of its own goes on in the target made again: its
        // probe grid and relit bounces (ADR-948). A target is made again when the scene is drawn
        // at another size: a window resized, a `:temporal {:scale}` frame then an accumulated
        // still drawn whole (ADR-869); made from nothing, its relit grid began at none each
        // time, and a film's stills showed the room without its bounced light)
        let kept_probes = self
            .targets
            .get_mut(index)
            .and_then(|target| target.probes.take());
        let texture = |label: &str, format, samples, usage, size: (u32, u32)| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        // (read sample by sample by the finish pass, ADR-859)
        let color = texture(
            "scene light",
            LIGHT_FORMAT,
            self.samples,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
            size,
        );
        // (readable: the fibres' passes take its nearest sample, ADR-813)
        let depth = texture(
            "scene depth",
            DEPTH_FORMAT,
            self.samples,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
            size,
        );
        // (at the picture's size, drawn smaller or not, ADR-901)
        let picture = texture(
            "scene picture",
            super::finish::PICTURE_FORMAT,
            1,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
            output,
        );
        let composite = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene picture"),
            layout: tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&picture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(smooth),
                },
            ],
        });
        let target = SceneTarget {
            size,
            output,
            color,
            depth,
            picture,
            behind: None,
            composite,
            shadow: None,
            contacts: None,
            ring: None,
            fibres: None,
            seen: None,
            summed: None,
            subsurface: None,
            temporal: None,
            ssr: None,
            fog: None,
            shadow_mask: None,
            depth_of_field: None,
            motion_blur: None,
            auto_exposure: None,
            local: None,
            bloom: None,
            finishing: None,
            probes: kept_probes,
            finish_uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene finish"),
                size: super::finish::FINISH_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        };
        if index < self.targets.len() {
            self.targets[index] = target;
        } else {
            self.targets.push(target);
        }
    }

    /// Keep scene `index`'s shadow maps as the two arrays `arrays` says (ADR-800), making
    /// them anew when either's size or layer count changed; none when the scene has no shadow
    /// this frame.
    fn shadow_target(
        &mut self,
        device: &wgpu::Device,
        index: usize,
        arrays: ShadowArrays,
        views: u32,
    ) {
        let target = &mut self.targets[index];
        if arrays.layers[0] == 0 || views == 0 {
            target.shadow = None;
            return;
        }
        if target
            .shadow
            .as_ref()
            .is_some_and(|shadow| shadow.arrays == arrays && shadow.views == views)
        {
            return;
        }
        // the hair's opacity maps (ADR-827): its nearest depth and its density, a layer a view
        let opacity_array = |label, format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: HAIR_OPACITY_SIDE,
                    height: HAIR_OPACITY_SIDE,
                    depth_or_array_layers: views,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let layers: Vec<_> = (0..views)
                .map(|layer| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some(label),
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: layer,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            (texture, layers)
        };
        let (opacity_front_texture, opacity_front_layers) =
            opacity_array("scene hair nearest depth", DEPTH_FORMAT);
        // (the nearest depths whole, for the densities' pass; the densities are read only
        // through the pyramid)
        let opacity_front = opacity_front_texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("scene hair nearest depth"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let (_, opacity_layers) = opacity_array("scene hair opacity", HAIR_OPACITY_FORMAT);
        let hair_pyramid = HairPyramid::new(
            device,
            &self.hair_pyramid_first_layout,
            &self.hair_pyramid_next_layout,
            &opacity_front_layers,
            &opacity_layers,
        );
        let mut layers: [Vec<wgpu::TextureView>; 2] = [Vec::new(), Vec::new()];
        let mut whole: [Option<wgpu::TextureView>; 2] = [None, None];
        for array in 0..2 {
            let (side, layer_count) = (arrays.sides[array], arrays.layers[array]);
            if layer_count == 0 || side == 0 {
                continue;
            }
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("scene shadow maps"),
                // (and as many again behind them: each view's exit map, ADR-915)
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 2 * layer_count,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            layers[array] = (0..2 * layer_count)
                .map(|layer| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("scene shadow map"),
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: layer,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            whole[array] = Some(texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("scene shadow maps"),
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            }));
        }
        target.shadow = Some(ShadowTarget {
            drawn_from: std::cell::RefCell::new(None),
            arrays,
            layers,
            whole,
            views,
            opacity_front_layers,
            opacity_layers,
            opacity_front,
            hair_pyramid,
            caster_pyramid: None,
            ranges: ShadowRanges::new(device, arrays.sides[0], views),
            gtao: None,
            ssgi: None,
        });
    }

    /// ADR-929: the ranges of every light view of `plan` that `redrawn` says was drawn this
    /// frame, and the buffer's head for every view (the views without a light: none).
    fn encode_shadow_ranges(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        shadow: &ShadowTarget,
        plan: &ShadowPlan,
        redrawn: &[bool],
    ) {
        let ranges = &shadow.ranges;
        let mut lit_views = vec![false; plan.views.len()];
        for (first, count) in plan.lights {
            for view in first..first + count {
                if let Some(lit) = lit_views.get_mut(view as usize) {
                    *lit = true;
                }
            }
        }
        let mut head = [-1.0f32, 0.0].repeat(MAX_SHADOW_VIEWS);
        let mut steps: Vec<u8> = Vec::new();
        // (a step: its view's map array, where it lies in `steps`, its cells a side)
        let mut dispatches: Vec<(usize, u32, u32)> = Vec::new();
        for (view_index, view) in plan.views.iter().enumerate() {
            if !lit_views[view_index] || view_index >= MAX_SHADOW_VIEWS {
                continue;
            }
            let array = view.map.array as usize;
            if shadow.whole.get(array).is_none_or(|whole| whole.is_none()) {
                continue;
            }
            let base = MAX_SHADOW_VIEWS as u32 + view_index as u32 * ranges.slot;
            let levels = shadow_range_cells(view.map.side);
            head[2 * view_index] = base as f32;
            head[2 * view_index + 1] = levels[0] as f32;
            if !redrawn.get(view_index).copied().unwrap_or(true) {
                continue;
            }
            let mut from_base = 0;
            let mut from_cells = 0;
            let mut to_base = base;
            for (level, cells) in levels.iter().enumerate() {
                let step = [
                    from_base,
                    from_cells,
                    to_base,
                    *cells,
                    view.map.layer,
                    view.map.side,
                    u32::from(level == 0),
                    0,
                ];
                dispatches.push((array, steps.len() as u32, *cells));
                steps.extend(words_bytes(&step));
                steps.resize(
                    steps
                        .len()
                        .next_multiple_of(SHADOW_RANGE_STEP_BYTES as usize),
                    0,
                );
                from_base = to_base;
                from_cells = *cells;
                to_base += cells * cells;
            }
        }
        queue.write_buffer(&ranges.buffer, 0, &floats_bytes(&head));
        if dispatches.is_empty() {
            return;
        }
        queue.write_buffer(&ranges.steps, 0, &steps);
        let groups: Vec<Option<wgpu::BindGroup>> = (0..2)
            .map(|array| {
                let whole = shadow.whole[array].as_ref()?;
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shadow ranges"),
                    layout: &self.shadow_range_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &ranges.steps,
                                offset: 0,
                                size: wgpu::BufferSize::new(32),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(whole),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: ranges.buffer.as_entire_binding(),
                        },
                    ],
                }))
            })
            .collect();
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("shadow ranges"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.shadow_range_pipeline);
        for (array, offset, cells) in dispatches {
            let Some(group) = &groups[array] else {
                continue;
            };
            pass.set_bind_group(0, group, &[offset]);
            pass.dispatch_workgroups(cells.div_ceil(8), cells.div_ceil(8), 1);
        }
    }

    /// After the encoder its passes were recorded in is submitted: the timestamps (ADR-801) and
    /// the read-backs it wrote (ADR-839, 841, 847, 848) are read at a later frame.
    pub(super) fn after_submit(&mut self) {
        if let Some(timer) = self.timer.as_mut() {
            timer.after_submit();
        }
        self.push_outs.after_submit();
        self.posed_reader.after_submit();
        self.displacement_reader.after_submit();
        self.position_reader.after_submit();
    }

    /// Render the frame's `scenes` into their targets (`self.targets[i]` for scene `i`), in
    /// `encoder`, before the frame's own passes draw their pictures: each scene's shadow maps
    /// first (ADR-788), planned as the CPU painter plans them, then its colour.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scenes: &[std::sync::Arc<Scene>],
        textures: &HashMap<u32, GpuTexture>,
        tex_layout: &wgpu::BindGroupLayout,
        smooth: &wgpu::Sampler,
        round: u32,
    ) {
        // each scene's picture's size, and the scene as it is drawn: under `:temporal {:scale s}`
        // (ADR-901), in a frame that resolves it over time, its width and height s of the
        // picture's, so every pass tied to the picture (the camera's depth view and what reads it,
        // the colour pass, the fibres, the skin's scattering, the fog's froxels) runs at that size
        // and the resolve rebuilds the picture's own (`temporal::TemporalPasses::encode`)
        let outputs: Vec<(u32, u32)> = scenes.iter().map(|scene| scene.pixel_size()).collect();
        // (a new grain every frame and every round, ADR-906)
        self.frame = self.frame.wrapping_add(1);
        // a scene's picture's first after a cut (`:cut`, ADR-907): what its target kept from the
        // frames before dropped, as on its first frame: the temporal history and what it drew (its
        // resolve then starts over and its motion is none), and the light its screen-space
        // reflections and global illumination read; its auto exposure snaps below. On its first
        // round alone: an accumulated still's later rounds each gather the light the round before
        // kept. And every ACCUMULATED still starts so, cut or not: a still is the same picture
        // however it was reached, so its first round never reads light kept from a frame drawn
        // before it (a film drawn every update and the same film drawn only at its moments kept
        // other light, and their stills differed, womanblend's film server)
        for (index, scene) in scenes.iter().enumerate() {
            if (scene.cut || scene.accumulate > 1)
                && round == 0
                && let Some(target) = self.targets.get_mut(index)
            {
                if let Some(temporal) = target.temporal.as_mut() {
                    temporal.frame = 0;
                    temporal.drawn = None;
                }
                if let Some(ssr) = target.ssr.as_ref() {
                    ssr.held.set(None);
                }
            }
        }
        let drawn_scenes: Vec<std::sync::Arc<Scene>> = scenes
            .iter()
            .map(|scene| drawn_smaller(scene, round))
            .collect();
        let scenes = &drawn_scenes[..];
        // every scene's uniform, every draw's, every palette: one buffer each, offsets apart
        let mut scene_bytes = Vec::new();
        let mut draw_bytes = Vec::new();
        let mut palette_floats: Vec<f32> = Vec::new();
        // 32 bytes a vertex of each morphed draw (`mesh::add_morphs_packed`)
        let mut morph_offsets: Vec<u8> = Vec::new();
        let morph_offset_limit = device.limits().max_storage_buffer_binding_size as usize;
        let mut plans: Vec<Vec<DrawPlan>> = Vec::new();
        // each scene's pressed vertices, all its `:deform` draws' (ADR-805): its posed buffer's size
        let mut pressed_totals: Vec<u32> = Vec::new();
        let mut shadow_plans: Vec<ShadowPlan> = Vec::new();
        // (and each plan's views' thinning of the hair they draw into their opacity maps, ADR-963)
        let mut hair_thinnings: Vec<Vec<f32>> = Vec::new();
        // each scene's women's boxes for the sky through their hair (ADR-958: the first scene
        // that has hair has the frame's boxes)
        let mut hair_skies: Vec<Vec<super::hair_sky::HairBox>> = Vec::new();
        // each scene's fog grid, while it has `:fog` (ADR-900)
        let mut fog_grids: Vec<Option<super::fog::FogGrid>> = Vec::new();
        // each scene's palettes' starts among the frame's, for its contacts' owners (ADR-949)
        let mut scenes_palette_starts: Vec<Vec<u32>> = Vec::new();
        // each scene's draws' ranges of its posed buffer (by index in `:draws`; None where not
        // pressed), for its cords (ADR-955)
        let mut scenes_posed_ranges: Vec<Vec<Option<(u32, u32)>>> = Vec::new();
        // and where each scene's palettes of last frame lie, when they are laid (`:temporal`)
        let mut scenes_previous_palettes: Vec<Option<Vec<u32>>> = Vec::new();
        let mut shadow_inputs: Vec<Option<ShadowInputs>> = Vec::new();
        // the draw a probe asked to read back (ADR-841), and where its posed vertices lie this frame
        let posed_asked =
            crate::host::gui::scene_posed::requested().filter(|_| self.posed_reader.free());
        let mut posed_wanted: Option<(usize, u32, u32)> = None;
        // (and every draw's posed range in the first scene, for `gui/posed`, ADR-954)
        let mut first_posed_ranges: Vec<Option<(u32, u32)>> = Vec::new();
        self.last_posed = None;
        // and the draw whose listed vertices' displacements are watched (ADR-847)
        let watched = crate::host::gui::scene_displacements::watched()
            .filter(|_| self.displacement_reader.free());
        let mut watch_range: Option<(u32, u32)> = None;
        // and the draws whose listed vertices' drawn places are watched (ADR-848), each draw's
        // posed range this frame once found
        let watched_places =
            crate::host::gui::scene_positions::watched().filter(|_| self.position_reader.free());
        let mut place_ranges: Vec<Option<(u32, u32)>> =
            vec![None; watched_places.as_ref().map_or(0, Vec::len)];
        // each scene's motion this frame and what it drew, while it has `:temporal` (ADR-884)
        let mut motions: Vec<Option<super::temporal::SceneMotion>> = Vec::new();
        // … and whether anything in it moved since last frame (its camera, a draw's model, mesh,
        // palette or morphs): a still frame of a scene with `:motion-blur` draws no blur and so is
        // the picture without the key, bit for bit (ADR-903)
        let mut moved: Vec<bool> = Vec::new();
        let mut drawn_frames: Vec<Option<super::temporal::DrawnFrame>> = Vec::new();
        for scene in scenes {
            // a scene with `:temporal` (ADR-884), in a frame without an accumulated still's
            // rounds: what it drew last frame (kept while its picture's size stays), its jitter and
            // turn by its frame, and last frame's camera (its own on its first)
            let scene_index = plans.len();
            let temporal_now = scene.temporal && scene.accumulate <= 1 && round == 0;
            // (and with `:motion-blur` alone, its motion without the jitter or the resolve, ADR-903)
            let moving_now = temporal_now
                || (scene.motion_blur.is_some() && scene.accumulate <= 1 && round == 0);
            let kept = self
                .targets
                .get(scene_index)
                .filter(|target| {
                    target.size == scene.pixel_size() && target.output == outputs[scene_index]
                })
                .and_then(|target| target.temporal.as_ref())
                .filter(|_| moving_now);
            let last = kept.and_then(|temporal| temporal.drawn.as_ref());
            let motion = moving_now.then(|| {
                if !temporal_now {
                    return super::temporal::SceneMotion {
                        previous_view_proj: last.map_or(scene.view_proj, |drawn| drawn.view_proj),
                        previous_eye: last.map_or(scene.eye, |drawn| drawn.eye),
                        step: [0.0, 0.0],
                        turn: 0.0,
                        occlusion_turns: [0.0, 0.0],
                        texture_bias: 0.0,
                        resolving: false,
                    };
                }
                let frame = kept.map_or(0, |temporal| temporal.frame);
                // (drawn smaller, over more phases, ADR-901)
                let phases =
                    super::temporal::jitter_phases(drawn_scale(scene, outputs[scene_index]));
                let (step, turn) = super::temporal::jitter(frame, phases);
                super::temporal::SceneMotion {
                    previous_view_proj: last.map_or(scene.view_proj, |drawn| drawn.view_proj),
                    previous_eye: last.map_or(scene.eye, |drawn| drawn.eye),
                    step,
                    turn,
                    occlusion_turns: super::temporal::occlusion_turns(frame),
                    texture_bias: drawn_scale(scene, outputs[scene_index]).log2(),
                    resolving: true,
                }
            });
            let world = scene.draws.iter().fold(None, |bounds, draw| {
                let more = self
                    .meshes
                    .get(&draw.mesh)
                    .and_then(|mesh| draw_bounds(scene, draw, &mesh.bounds));
                union(bounds, more)
            });
            let shadows = shadow_plan(scene, world);
            // its fog's froxel grid (ADR-900), as deep as its draws lie ahead
            let fog_grid = super::fog::plan(scene, world);
            // what its shadow passes read (ADR-883): none to compare when a draw is pressed or
            // its flesh lags (their vertices come from passes of their own each frame)
            shadow_inputs.push(
                scene
                    .draws
                    .iter()
                    .all(|draw| draw.loose.is_none() && !draw.material.deform)
                    .then(|| ShadowInputs {
                        plan: shadows.clone(),
                        palettes: scene.palettes.clone(),
                        draws: scene.draws.clone(),
                        meshes: scene
                            .draws
                            .iter()
                            .map(|draw| self.meshes.get(&draw.mesh).map(|mesh| mesh.serial))
                            .collect(),
                    }),
            );
            // where its casting hair can be (ADR-827: each view's `hair_rect`)
            let hair = scene
                .draws
                .iter()
                .filter(|draw| draw.material.fibres && draw.material.cast_shadow)
                .fold(None, |bounds, draw| {
                    let more = self
                        .meshes
                        .get(&draw.mesh)
                        .and_then(|mesh| draw_bounds(scene, draw, &mesh.bounds));
                    union(bounds, more)
                });
            // (and how much fewer of its strands each view draws into its opacity maps, ADR-963:
            // by the widest of them, whose ribbons fill a texel first)
            let widest_root = scene
                .draws
                .iter()
                .filter(|draw| draw.material.fibres && draw.material.cast_shadow)
                .map(|draw| draw.material.strand_width[0])
                .fold(0.0f32, f32::max);
            let thinning: Vec<f32> = shadows
                .views
                .iter()
                .map(|view| opacity_thinning(&view.view_proj, hair, widest_root))
                .collect();
            // (the least of them over the views that see the hair: how far its kept strands'
            // points reach for the shadows, `kept_strand_reach`; none fewer while a casting
            // strand draw's box is not known, which every view draws)
            let boxes_known = scene
                .draws
                .iter()
                .filter(|draw| draw.material.fibres && draw.material.cast_shadow)
                .all(|draw| {
                    self.meshes
                        .get(&draw.mesh)
                        .and_then(|mesh| draw_bounds(scene, draw, &mesh.bounds))
                        .is_some()
                });
            let least_thinning = if !boxes_known {
                1.0
            } else {
                shadows
                    .views
                    .iter()
                    .zip(&thinning)
                    .filter(|(view, _)| {
                        hair.is_some_and(|bounds| seen_by(&view.view_proj, bounds, 0.05))
                    })
                    .map(|(_, thin)| *thin)
                    .fold(f32::MAX, f32::min)
                    .clamp(1.0, FIBRE_SHADOW_THINNEST)
            };
            // what its last frame left for its screen-space reflections (ADR-897): kept while its
            // picture's size stays
            let reflected = self
                .targets
                .get(scene_index)
                .filter(|target| {
                    target.size == scene.pixel_size() && target.output == outputs[scene_index]
                })
                .and_then(|target| target.ssr.as_ref())
                .and_then(|ssr| ssr.held.get());
            scene_bytes.extend(scene_uniform(
                scene,
                &shadows,
                &emitter_plan(scene),
                hair,
                &thinning,
                round,
                motion.as_ref(),
                reflected,
                fog_grid.as_ref(),
            ));
            shadow_plans.push(shadows);
            hair_thinnings.push(thinning);
            // (each hair draw's own box, the women found from them: `hair_sky::boxes_round`)
            let hair_draws: Vec<Bounds> = scene
                .draws
                .iter()
                .filter(|draw| draw.material.fibres)
                .filter_map(|draw| {
                    let mesh = self.meshes.get(&draw.mesh)?;
                    draw_bounds(scene, draw, &mesh.bounds)
                })
                .collect();
            let (picture_width, picture_height) = scene.pixel_size();
            let boxes = super::hair_sky::boxes_round(&hair_draws, |bounds| {
                pixels_across(&scene.view_proj, bounds, picture_width, picture_height)
            });
            hair_skies.push(boxes);
            fog_grids.push(fog_grid);
            let mut pressed_vertices = 0u32;
            // (its kept strand draws so far, each with a room of its own in `strand_rooms`)
            let mut strand_draws = 0usize;
            // (the ringed draws' vertices so far: where the next one starts in the ring's tables)
            let mut ring_vertices = 0u32;
            // the scene's palettes, placed after the ones before
            let mut palette_starts = Vec::with_capacity(scene.palettes.len());
            let scene_palette_base = (palette_floats.len() / 16) as u32;
            for palette in &scene.palettes {
                palette_starts.push((palette_floats.len() / 16) as u32);
                // whole matrices only, so its joints' rotations below start where the shader
                // looks for them, a palette's joint count on (ADR-814)
                let whole = &palette[..palette.len() / 16 * 16];
                palette_floats.extend_from_slice(whole);
                palette_floats.extend(joint_rotation_floats(whole));
            }
            // with `:temporal` (ADR-884): its palettes kept for the next frame, and last frame's
            // laid after them, and last frame's morph offsets where they fit, so each draw's place
            // then is posed from what posed it then
            scenes_palette_starts.push(palette_starts.clone());
            let own_palettes = motion
                .as_ref()
                .map(|_| palette_floats[scene_palette_base as usize * 16..].to_vec());
            let previous_palette_base = (palette_floats.len() / 16) as u32;
            if let Some(drawn) = last {
                palette_floats.extend_from_slice(&drawn.palette_floats);
            }
            // (where last frame's palettes now lie, when they were laid: its cords' bones are put
            // back over them, ADR-955)
            scenes_previous_palettes.push(last.map(|_| {
                palette_starts
                    .iter()
                    .map(|start| previous_palette_base + (start - scene_palette_base))
                    .collect::<Vec<u32>>()
            }));
            let previous_morph_base = last
                .filter(|drawn| {
                    !drawn.morph_offsets.is_empty()
                        && morph_offsets.len() + drawn.morph_offsets.len() <= morph_offset_limit
                })
                .map(|drawn| {
                    let base = (morph_offsets.len() / 32) as u32;
                    morph_offsets.extend_from_slice(&drawn.morph_offsets);
                    base
                });
            let scene_morph_base = (morph_offsets.len() / 32) as u32;
            let mut drawn_draws: Vec<super::temporal::DrawnDraw> = Vec::new();
            let mut draw_motions: Vec<(usize, Vec<u8>)> = Vec::new();
            let mut plan = Vec::new();
            // (each pressed draw's posed range, and the garments carried by a skin, ADR-846: a
            // carried draw's uniform is made again once its carrier's range is known)
            let mut posed_ranges: Vec<(*const crate::host::gui::mesh::Draw, u32, u32)> = Vec::new();
            let mut carried = Vec::new();
            for draw in scene.draw_order() {
                let Some(mesh) = self.meshes.get(&draw.mesh) else {
                    continue;
                };
                let material = &draw.material;
                let base = material.base.and_then(|handle| textures.get(&handle));
                let normal = if mesh.has_tangents {
                    material.normal.and_then(|handle| textures.get(&handle))
                } else {
                    None
                };
                let occlusion = material.occlusion.and_then(|handle| textures.get(&handle));
                // none for a hair surface, as the CPU painter reads none there
                let detail = material
                    .detail_texture()
                    .and_then(|handle| textures.get(&handle));
                // where the draw's palette starts in the shared buffer and how many joints it holds;
                // none for a rigid draw (`Scene::palette_of`, as the CPU painter skins)
                let palette = scene.palette_of(draw).and_then(|joints| {
                    let start = palette_starts.get(draw.palette?)?;
                    Some((*start, (joints.len() / 16) as u32))
                });
                let surface = match material.surface {
                    Surface::Skin => 0u32,
                    Surface::Standard => 1,
                    Surface::Cutout => 2,
                    Surface::Blend => 3,
                    Surface::Hair => 4,
                    Surface::Strands => 5,
                    Surface::Eye => 6,
                };
                // and 512 for a `:fibres` strand (ADR-813): drawn at its real width, its coverage exact
                let bits = texture_bits(
                    [base, normal, occlusion, detail].map(|texture| {
                        texture.map(|texture| texture.filter != TextureFilter::Nearest)
                    }),
                    mesh.has_tangents,
                ) | if material.fibres { 512 } else { 0 }
                    // and 1024 for a skin's expression wrinkles (ADR-817): on a mesh with tangents,
                    // all four of its textures there, as the CPU's `wrinkle_textures`
                    | if mesh.has_tangents
                        && material.surface == Surface::Skin
                        && material.wrinkles.as_ref().is_some_and(|wrinkles| {
                            [wrinkles.compress, wrinkles.stretch, wrinkles.masks[0], wrinkles.masks[1]]
                                .iter()
                                .all(|handle| textures.contains_key(handle))
                        }) {
                        1024
                    } else {
                        0
                    };
                // and 2048 for a skin's regions map (ADR-826), when it is uploaded
                let bits = bits
                    | if material.surface == Surface::Skin
                        && material
                            .regions
                            .is_some_and(|handle| textures.contains_key(&handle))
                    {
                        2048
                    } else {
                        0
                    }
                    // (and 4096 when it was uploaded premultiplied, as a smooth or coverage texture
                    // is: its alpha is the oil, so its other channels come back multiplied by it
                    // unless undone. A `:data` map, the one to use, is raw and never undone: where
                    // its oil is 0 a premultiplied upload had lost its roughness outright, and
                    // drew sharp glints there, b8 [aa6d3b] 2026-11-27)
                    | if material.surface == Surface::Skin
                        && material
                            .regions
                            .and_then(|handle| textures.get(&handle))
                            .is_some_and(|texture| {
                                matches!(
                                    texture.filter,
                                    TextureFilter::Smooth | TextureFilter::Coverage | TextureFilter::Colour
                                )
                            })
                    {
                        4096
                    } else {
                        0
                    }
                    // (on a `:fibres` surface, which never has a regions map, 2048 says its melanin
                    // map is bound in the regions map's place and 4096 that it was uploaded
                    // premultiplied, ADR-880)
                    | if material.fibres
                        && material
                            .melanin_map
                            .is_some_and(|handle| textures.contains_key(&handle))
                    {
                        2048
                    } else {
                        0
                    }
                    | if material.fibres
                        && material
                            .melanin_map
                            .and_then(|handle| textures.get(&handle))
                            .is_some_and(|texture| {
                                matches!(
                                    texture.filter,
                                    TextureFilter::Smooth | TextureFilter::Coverage | TextureFilter::Colour
                                )
                            })
                    {
                        4096
                    } else {
                        0
                    }
                    // (and 8192 for a garment, its vertices pushed out of her skin, ADR-839)
                    | if material.garment { 8192 } else { 0 }
                    // (and 16384 for a garment's stretch read from its second UV set, ADR-840)
                    | if material.stretch_from_uv2 { 16384 } else { 0 }
                    // (and 32768 for its stretch shown as a diagnostic, ADR-842)
                    | if material.show_stretch { 32768 } else { 0 }
                    // (and 65536 for a surface lit by nothing, 131072 for one drawn round the eye
                    // at the far plane, ADR-856)
                    | if material.unlit { 65536 } else { 0 }
                    | if material.distant { 131072 } else { 0 }
                    // (and 262144 for an occlusion map that is also the shadow of the lights
                    // with no shadow map, ADR-871)
                    | if material.occlusion_shadows { 262144 } else { 0 }
                    // (and 1048576 for a surface that makes no contact marches, ADR-878)
                    | if material.contact_shadows { 0 } else { 1048576 }
                    // (and 524288 for a `:fibres` strand shaded by its baked self-shadow: its
                    // mesh carries one and its `:density` asks for some of it. Without the bit
                    // it takes the hair's cast shadow, ADR-877)
                    | if material.fibres && mesh.has_tangents && material.fibre_density > 0.0 {
                        524288
                    } else {
                        0
                    };
                // its morphs blended here, sparse, into one offset a vertex (none when no target
                // it names moves anything, or the frame's offsets would pass the binding limit)
                let vertex_count = mesh.vertex_count as usize;
                let morphed = morphs_move_any(&mesh.morphs, &draw.morphs)
                    && morph_offsets.len() + vertex_count * 32 <= morph_offset_limit;
                let morph_start = (morph_offsets.len() / 32) as u32;
                if morphed {
                    let span = morph_offsets.len();
                    morph_offsets.resize(span + vertex_count * 32, 0);
                    add_morphs_packed(&mesh.morphs, &draw.morphs, &mut morph_offsets[span..]);
                }
                let (palette_start, palette_joints) = palette.unwrap_or((0, 0));
                // (2: its vertices turn about their centres, ADR-814)
                let skinned = match (mesh.skinned && palette_joints > 0, mesh.turning) {
                    (false, _) => 0u32,
                    (true, false) => 1,
                    (true, true) => 2,
                };
                // `DrawU::deform` (ADR-805): pressed by the scene's contacts, where its posed vertices
                // start in the scene's posed buffer, whether it has a softness, how many vertices
                // `DrawU::loose` (ADR-812): its flesh lagging its bones, where the lagging palette
                // starts and how many joints it holds (a skinned draw only, as the CPU poses it)
                let loose = crate::host::gui::mesh::loose_palette(scene, draw)
                    .filter(|_| skinned != 0)
                    .and_then(|(joints, amount)| {
                        let start = palette_starts.get(draw.loose?.palette)?;
                        Some([amount, *start as f32, (joints.len() / 16) as f32, 0.0])
                    });
                // posed once by the compute passes: pressed by contacts, or loose (with no contacts
                // the passes only pose it)
                // (and a draw a probe asked to read back, so it is posed even with nothing to press
                // it, ADR-841 amended)
                let asked_here = plans.is_empty()
                    && posed_asked.is_some_and(|asked| {
                        scene
                            .draws
                            .get(asked)
                            .is_some_and(|wanted| std::ptr::eq(wanted, draw))
                    });
                // (and in a scene with cords, which are solved against its posed skin, ADR-955)
                let pressed = (!scene.contacts.is_empty()
                    || !scene.cords.is_empty()
                    || loose.is_some()
                    || asked_here)
                    && crate::host::gui::mesh::pressed(draw);
                // (a strand draw kept off the scene's capsules or laid against its planes: its
                // points kept so once a frame by `cs_strand_kept`, ADR-921)
                let kept_strands = !pressed && kept_strands(material);
                // (a `:strand-lod` hair's share of its strands the camera draws this frame, ADR-881)
                let strand_share = if material.fibres && material.strand_lod > 0.0 {
                    draw_bounds(scene, draw, &mesh.bounds).map_or(1.0, |bounds| {
                        crate::host::gui::mesh::strand_share(
                            &scene.view_proj,
                            scene.eye,
                            scene.pixel_size().1 as f32,
                            bounds,
                            material.strand_width[0],
                            material.strand_lod,
                        )
                    })
                } else {
                    1.0
                };
                let mut ring_start = None;
                let deform = if kept_strands {
                    let start = pressed_vertices;
                    // (only as far as its passes draw them this frame: at a distance a leading
                    // share of them, ADR-881; and room for no more, held a while, ADR-970)
                    let points = kept_strand_reach(
                        mesh,
                        material.fibres,
                        material.cast_shadow,
                        strand_share,
                        least_thinning,
                    );
                    let needed = StrandRoom::needed(mesh, points);
                    let room = self
                        .strand_rooms
                        .entry((plans.len(), strand_draws))
                        .or_insert(StrandRoom {
                            serial: mesh.serial,
                            points: needed,
                            less: 0,
                        })
                        .settle(mesh.serial, needed);
                    strand_draws += 1;
                    pressed_vertices += kept_strand_room(room);
                    // (`deform.z` bit 1: its first-use order is in its vertices' words 36; bit 2:
                    // two vertices a point, ADR-923; bit 4: its mesh stored once a point, its
                    // order and neighbours in its points' words 27 and 28, ADR-960)
                    [
                        2,
                        start,
                        u32::from(!mesh.reach.is_empty())
                            | (u32::from(mesh.paired) << 1)
                            | (u32::from(mesh.points.is_some()) << 2),
                        points,
                    ]
                } else if pressed {
                    let start = pressed_vertices;
                    pressed_vertices += mesh.vertex_count;
                    if mesh.ring.is_some() {
                        ring_start = Some(ring_vertices);
                        ring_vertices += mesh.vertex_count;
                    }
                    posed_ranges.push((std::ptr::from_ref(draw), start, mesh.vertex_count));
                    if plans.is_empty()
                        && let Some((asked, _)) = &watched
                        && scene
                            .draws
                            .get(*asked)
                            .is_some_and(|wanted| std::ptr::eq(wanted, draw))
                    {
                        watch_range = Some((start, mesh.vertex_count));
                    }
                    if plans.is_empty()
                        && let Some(places) = &watched_places
                    {
                        for (slot, (asked, _)) in places.iter().enumerate() {
                            if scene
                                .draws
                                .get(*asked)
                                .is_some_and(|wanted| std::ptr::eq(wanted, draw))
                            {
                                place_ranges[slot] = Some((start, mesh.vertex_count));
                            }
                        }
                    }
                    if plans.is_empty()
                        && let Some(asked) = posed_asked
                        && scene
                            .draws
                            .get(asked)
                            .is_some_and(|wanted| std::ptr::eq(wanted, draw))
                    {
                        posed_wanted = Some((asked, start, mesh.vertex_count));
                    }
                    [
                        1,
                        start,
                        u32::from(mesh.has_softness)
                            | if draw.material.covered && mesh.has_cover {
                                2
                            } else {
                                0
                            },
                        mesh.vertex_count,
                    ]
                } else {
                    [0; 4]
                };
                // (and a `:fibres` draw's strands as curves through their points where a segment
                // of them is long enough on screen, ADR-931)
                let strand_curved = match (&mesh.curve, material.fibres) {
                    (Some(curve), true) => {
                        draw_bounds(scene, draw, &mesh.bounds).is_some_and(|bounds| {
                            crate::host::gui::mesh::strand_curved(
                                &scene.view_proj,
                                scene.eye,
                                scene.pixel_size().1 as f32,
                                bounds,
                                curve.segment_length,
                            )
                        })
                    }
                    _ => false,
                };
                // (`DrawU::loose`'s fourth word: where it starts in the scene ring's per-vertex
                // tables, `RING_NONE` without a ring; ADR-852 amended)
                let mut loose = loose.unwrap_or([0.0; 4]);
                loose[3] = f32::from_bits(ring_start.unwrap_or(RING_NONE));
                let mut bytes = draw_uniform(
                    draw,
                    strand_share,
                    [surface, bits, palette_start, skinned],
                    [
                        u32::from(morphed),
                        mesh.vertex_count,
                        palette_joints,
                        morph_start,
                    ],
                    deform,
                    loose,
                    None,
                );
                bytes.resize(DRAW_BYTES as usize, 0);
                let at = draw_bytes.len() / DRAW_BYTES as usize;
                draw_bytes.extend(bytes);
                // where it was last frame (ADR-884): the draw at its place in last frame's order,
                // when that drew the same mesh; else where it is (it moves with the camera alone)
                if motion.is_some() {
                    let palette_now = (skinned != 0).then_some((palette_start, palette_joints));
                    let morph_now = morphed.then_some(morph_start);
                    let previous = last
                        .and_then(|drawn| drawn.draws.get(drawn_draws.len()))
                        .filter(|previous| previous.mesh == draw.mesh);
                    let (model, palette_then, morph_then) = match previous {
                        Some(previous) => (
                            previous.model,
                            previous
                                .palette
                                .map(|(start, joints)| (previous_palette_base + start, joints))
                                .or(palette_now),
                            // (its morphs then where they were kept; none moved it then: none)
                            previous.morph.and_then(|start| {
                                previous_morph_base.map(|base| base + start).or(morph_now)
                            }),
                        ),
                        None => (draw.model, palette_now, morph_now),
                    };
                    let (palette_start_then, joints_then) = palette_then.unwrap_or((0, 0));
                    draw_motions.push((
                        at,
                        super::temporal::draw_motion_bytes(
                            &model,
                            [
                                1,
                                palette_start_then,
                                joints_then,
                                morph_then.map_or(0, |start| start + 1),
                            ],
                        ),
                    ));
                    drawn_draws.push(super::temporal::DrawnDraw {
                        mesh: draw.mesh,
                        model: draw.model,
                        palette: palette_now
                            .map(|(start, joints)| (start - scene_palette_base, joints)),
                        morph: morph_now.map(|start| start - scene_morph_base),
                    });
                }
                if pressed
                    && let (Some(carrier), Some(skin_count)) =
                        (material.carried_by, mesh.skin_vertex_count)
                {
                    carried.push((
                        at,
                        draw,
                        [surface, bits, palette_start, skinned],
                        [
                            u32::from(morphed),
                            mesh.vertex_count,
                            palette_joints,
                            morph_start,
                        ],
                        deform,
                        loose,
                        carrier,
                        skin_count,
                    ));
                }
                plan.push(DrawPlan {
                    at,
                    mesh: draw.mesh,
                    double_sided: material.double_sided,
                    blended: material.surface == Surface::Blend,
                    distant: material.distant,
                    casts: material.cast_shadow,
                    contact_caster: material.contact_caster,
                    surface: material.surface,
                    pressed,
                    kept_strands,
                    kept_vertices: if kept_strands { deform[3] } else { 0 },
                    fibres: material.fibres,
                    see_through: see_through_share(material) > 0.0 || material.knit_through(),
                    garment: material.garment,
                    posed_start: deform[1],
                    ring_start,
                    palette: palette_start,
                    palette_index: draw.palette,
                    mush: if pressed { material.mush } else { 0 },
                    strand_share,
                    strand_curved,
                    bounds: if material.cast_shadow {
                        caster_bounds(scene, draw, &mesh.bounds)
                    } else {
                        None
                    },
                });
            }
            if plans.is_empty() {
                first_posed_ranges = scene
                    .draws
                    .iter()
                    .map(|wanted| {
                        posed_ranges
                            .iter()
                            .find(|(seen, _, _)| std::ptr::eq(*seen, wanted))
                            .map(|&(_, start, count)| (start, count))
                    })
                    .collect();
            }
            // the carried garments' uniforms again, with their carrier's posed range (ADR-846): only
            // a carrier that is pressed in this scene and whose mesh has the vertex count the
            // pairs were made against; else drawn uncarried, said once
            for (at, draw, flags, morph_info, deform, loose, carrier, skin_count) in carried {
                let range = scene.draws.get(carrier).and_then(|wanted| {
                    posed_ranges
                        .iter()
                        .find(|(seen, _, _)| std::ptr::eq(*seen, wanted))
                        .map(|&(_, start, count)| (start, count))
                });
                match range {
                    Some((start, count)) if count == skin_count => {
                        let mut bytes = draw_uniform(
                            draw,
                            1.0,
                            flags,
                            morph_info,
                            deform,
                            loose,
                            Some((start, count)),
                        );
                        bytes.resize(DRAW_BYTES as usize, 0);
                        let from = at * DRAW_BYTES as usize;
                        draw_bytes[from..from + DRAW_BYTES as usize].copy_from_slice(&bytes);
                    }
                    _ if !self.carry_refused => {
                        self.carry_refused = true;
                        eprintln!(
                            "brood gui: a garment's :carried-by {carrier} names no pressed draw whose mesh has the {skin_count} vertices its skin pairs were made against; it is drawn uncarried (ADR-846)"
                        );
                    }
                    _ => {}
                }
            }
            // (each draw's place last frame over its uniform's zeros, ADR-884, after the carried
            // garments' uniforms are made again)
            for (at, bytes) in draw_motions {
                let from = at * DRAW_BYTES as usize + super::temporal::DRAW_MOTION_AT;
                draw_bytes[from..from + bytes.len()].copy_from_slice(&bytes);
            }
            let drawn_now = motion.as_ref().map(|_| super::temporal::DrawnFrame {
                view_proj: scene.view_proj,
                eye: scene.eye,
                palette_floats: own_palettes.unwrap_or_default(),
                morph_offsets: morph_offsets[scene_morph_base as usize * 32..].to_vec(),
                draws: drawn_draws,
            });
            moved.push(
                last.zip(drawn_now.as_ref())
                    .is_some_and(|(then, now)| !then.same_place(now)),
            );
            drawn_frames.push(drawn_now);
            motions.push(motion);
            scenes_posed_ranges.push(
                scene
                    .draws
                    .iter()
                    .map(|wanted| {
                        posed_ranges
                            .iter()
                            .find(|(seen, _, _)| std::ptr::eq(*seen, wanted))
                            .map(|&(_, start, count)| (start, count))
                    })
                    .collect(),
            );
            plans.push(plan);
            pressed_totals.push(pressed_vertices);
        }
        // a stored strand mesh's vertices made back from its points, the first frame a draw of it
        // is drawn from them (ADR-960), before any pass below binds them
        let wanting: Vec<u32> = plans
            .iter()
            .flatten()
            .filter(|draw| {
                self.meshes
                    .get(&draw.mesh)
                    .is_some_and(|mesh| mesh.vertices.is_none() && reads_vertex_buffer(draw, mesh))
            })
            .map(|draw| draw.mesh)
            .collect();
        for handle in wanting {
            if let Some(mesh) = self.meshes.get_mut(&handle)
                && mesh.vertices.is_none()
            {
                self.strand_expand.expand(device, queue, encoder, mesh);
            }
        }
        // grow the buffers as the frame needs
        let grow = |device: &wgpu::Device,
                    current: &mut wgpu::Buffer,
                    capacity: &mut u64,
                    needed: u64,
                    label: &str,
                    usage| {
            if needed > *capacity {
                *capacity = needed.next_power_of_two();
                *current = buffer(device, label, *capacity, usage);
            }
        };
        grow(
            device,
            &mut self.scene_buffer,
            &mut self.scene_capacity,
            scene_bytes.len() as u64,
            "mesh scenes",
            wgpu::BufferUsages::UNIFORM,
        );
        grow(
            device,
            &mut self.draw_buffer,
            &mut self.draw_capacity,
            draw_bytes.len().max(1) as u64,
            "mesh draws",
            wgpu::BufferUsages::UNIFORM,
        );
        let palette_bytes = floats_bytes(&palette_floats);
        grow(
            device,
            &mut self.palette_buffer,
            &mut self.palette_capacity,
            palette_bytes.len().max(64) as u64,
            "mesh palettes",
            // (read back by `gui/posed`, its cords' bones written, ADR-954)
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        grow(
            device,
            &mut self.morph_offset_buffer,
            &mut self.morph_offset_capacity,
            morph_offsets.len().max(32) as u64,
            "mesh morph offsets",
            wgpu::BufferUsages::STORAGE,
        );
        queue.write_buffer(&self.scene_buffer, 0, &scene_bytes);
        if !morph_offsets.is_empty() {
            queue.write_buffer(&self.morph_offset_buffer, 0, &morph_offsets);
        }
        if !draw_bytes.is_empty() {
            queue.write_buffer(&self.draw_buffer, 0, &draw_bytes);
        }
        if !palette_bytes.is_empty() {
            queue.write_buffer(&self.palette_buffer, 0, &palette_bytes);
        }
        for (index, scene) in scenes.iter().enumerate() {
            self.target(
                device,
                index,
                scene.pixel_size(),
                outputs[index],
                tex_layout,
                smooth,
            );
            let shadows = &shadow_plans[index];
            self.shadow_target(device, index, shadows.arrays, shadows.views.len() as u32);
            // the casters' pyramid (ADR-837), at the casters' view's size while there is one
            let casters_side = shadows
                .casters
                .and_then(|view| shadows.views.get(view as usize))
                .map(|view| view.resolution);
            if let Some(shadow) = self.targets[index].shadow.as_mut() {
                match casters_side {
                    Some(side)
                        if shadow
                            .caster_pyramid
                            .as_ref()
                            .is_some_and(|pyramid| pyramid.side == side) => {}
                    Some(side) => shadow.caster_pyramid = Some(CasterPyramid::new(device, side)),
                    None => shadow.caster_pyramid = None,
                }
            }
            // the ground-truth occlusion's grid (ADR-885), at the camera's depth view's size while
            // the scene has `:gtao`; its passes made the first time any scene has it
            let gtao_side = shadows
                .occlusion
                .filter(|_| scene.gtao.is_some())
                .and_then(|view| shadows.views.get(view as usize))
                .map(|view| view.resolution);
            if gtao_side.is_some() && self.gtao_pipelines.is_none() {
                self.gtao_pipelines = Some(super::gtao::GtaoPipelines::new(device));
            }
            if let Some(shadow) = self.targets[index].shadow.as_mut() {
                match gtao_side {
                    Some(side) if shadow.gtao.as_ref().is_some_and(|grid| grid.side == side) => {}
                    Some(side) => shadow.gtao = Some(super::gtao::GtaoTarget::new(device, side)),
                    None => shadow.gtao = None,
                }
            }
            // the screen-space global illumination's grid (ADR-898), at the camera's depth view's
            // size while the scene has `:ssgi`; its passes made the first time any scene has it
            let ssgi_side = shadows
                .occlusion
                .filter(|_| scene.ssgi.is_some())
                .and_then(|view| shadows.views.get(view as usize))
                .map(|view| view.resolution);
            if ssgi_side.is_some() && self.ssgi_pipelines.is_none() {
                self.ssgi_pipelines = Some(super::ssgi::SsgiPipelines::new(device));
            }
            if let Some(shadow) = self.targets[index].shadow.as_mut() {
                match ssgi_side {
                    Some(side) if shadow.ssgi.as_ref().is_some_and(|grid| grid.side == side) => {}
                    Some(side) => shadow.ssgi = Some(super::ssgi::SsgiTarget::new(device, side)),
                    None => shadow.ssgi = None,
                }
            }
            // its contact buffers (ADR-805): only while it presses any skin, so a scene without
            // contacts costs nothing for them
            let pressed = pressed_totals[index];
            let target = &mut self.targets[index];
            if pressed == 0 {
                target.contacts = None;
            } else {
                // (made again larger at once, smaller after a while of needing much less, ADR-970)
                if let Some(contacts) = &mut target.contacts {
                    let much_less = u64::from(pressed) * 4 < u64::from(contacts.capacity) * 3;
                    contacts.spare = if much_less { contacts.spare + 1 } else { 0 };
                }
                if target.contacts.as_ref().is_none_or(|contacts| {
                    contacts.capacity < pressed
                        || contacts.spare >= super::resident_maps::HOLD_FRAMES
                }) {
                    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
                    target.contacts = Some(ContactTarget {
                        // (copied out for a probe's read-back too, ADR-841)
                        posed: buffer(
                            device,
                            "posed vertices",
                            u64::from(pressed) * POSED_BYTES,
                            storage | wgpu::BufferUsages::COPY_SRC,
                        ),
                        capacity: pressed,
                        spare: 0,
                        contacts: buffer(
                            device,
                            "contacts",
                            16 + crate::host::gui::mesh::MAX_CONTACTS as u64
                                * CONTACT_FLOATS as u64
                                * 4,
                            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        ),
                        depths: buffer(
                            device,
                            "contact depths",
                            // (and the push-out net's count after them, ADR-839; then the ring
                            // spread's two pass counts and one changed word a pass)
                            (crate::host::gui::mesh::MAX_CONTACTS as u64
                                + 3
                                + u64::from(SKIN_RING_PASSES))
                                * 4,
                            storage | wgpu::BufferUsages::COPY_SRC,
                        ),
                    });
                }
                if let Some(contacts) = &target.contacts {
                    let starts = scenes_palette_starts
                        .get(index)
                        .map_or(&[][..], Vec::as_slice);
                    queue.write_buffer(&contacts.contacts, 0, &contact_words(scene, starts));
                }
            }
            // its fibre buffers (ADR-813): only for a scene that draws `:fibres`, so a scene without
            // hair costs nothing for them (at the size it is drawn at; what the picture's size
            // follows, `output`, the seen light and what reads it, ADR-901)
            let size = scene.pixel_size();
            let output = outputs[index];
            let target = &mut self.targets[index];
            if plans[index].iter().any(|draw| draw.fibres) {
                if target
                    .fibres
                    .as_ref()
                    .is_none_or(|fibres| fibres.size != size)
                {
                    target.fibres = Some(super::fibres::FibreTarget::new(
                        device,
                        queue,
                        size,
                        self.samples,
                    ));
                }
            } else {
                target.fibres = None;
            }
            // what lies behind its see-through draws (ADR-842): the first time it has one
            if target.behind.is_none() && plans[index].iter().any(|draw| draw.see_through) {
                target.behind = Some(
                    device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some("scene behind the see-through"),
                            size: wgpu::Extent3d {
                                width: size.0,
                                height: size.1,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: LIGHT_FORMAT,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                        .create_view(&wgpu::TextureViewDescriptor::default()),
                );
            }
            // its seen light, local exposure and bloom (ADR-860): only while it has a key that
            // reads them, so a scene without costs nothing for them (and their passes are made the
            // first time any scene has one)
            // (and with `:temporal`, which resolves into it, ADR-884)
            // (and with `:ssr`, whose next frame reflects it, ADR-897, and `:ssgi`, whose next
            // frame gathers it, ADR-898)
            // (and with `:depth-of-field`, whose passes blur it in place, ADR-902)
            let depth_of_field =
                scene.depth_of_field.is_some() && shadow_plans[index].occlusion.is_some();
            // (and with `:auto-exposure`, which meters it, ADR-905)
            if scene.local_exposure.is_some()
                || scene.bloom.is_some()
                || scene.finish.is_some()
                || scene.auto_exposure.is_some()
                || scene.lens_flare.is_some()
                || motions[index].is_some()
                || scene.ssr.is_some()
                || scene.ssgi.is_some()
                || depth_of_field
            {
                // (at the picture's size: drawn smaller, the resolve rebuilds it there, ADR-901)
                if target.seen.is_none() {
                    target.seen = Some(super::finish::light_texture(
                        device,
                        "scene seen light",
                        output,
                        1,
                    ));
                }
            } else {
                target.seen = None;
            }
            // its accumulated still's sum (ADR-869), the light's own format: blended by adding
            if scene.accumulate > 1 {
                if target.summed.is_none() {
                    target.summed = Some(super::finish::light_texture(
                        device,
                        "accumulated still's sum",
                        output,
                        1,
                    ));
                }
            } else {
                target.summed = None;
            }
            // its skin's scattering light (ADR-870), and the pipelines and passes that write and
            // spread it, made the first frame any scene has `:subsurface`
            if scene.subsurface {
                if target
                    .subsurface
                    .as_ref()
                    .is_none_or(|subsurface| subsurface.size != size)
                {
                    target.subsurface = Some(super::subsurface::SubsurfaceTarget::new(
                        device,
                        size,
                        self.samples,
                    ));
                }
                if self.scattered_colour.is_none() {
                    self.scattered_colour = Some(ColourPipelines::new(
                        device,
                        &self.mesh_module,
                        &self.mesh_layout,
                        self.samples,
                        true,
                        false,
                    ));
                }
                if self.subsurface_passes.is_none() {
                    self.subsurface_passes = Some(super::subsurface::SubsurfacePasses::new(device));
                }
            } else {
                target.subsurface = None;
            }
            // its last frame's light kept for its screen-space reflections (ADR-897), at its
            // picture's size while it has `:ssr` and the camera's depth view the march reads; the
            // passes made the first time any scene has it
            // (and for its screen-space global illumination's gather, ADR-898)
            if (scene.ssr.is_some() || scene.ssgi.is_some())
                && shadow_plans[index].occlusion.is_some()
            {
                // (the seen light's size, the picture's, ADR-901)
                if target.ssr.as_ref().is_none_or(|ssr| ssr.size != output) {
                    target.ssr = Some(super::ssr::SsrTarget::new(device, output));
                }
                if self.ssr_pipelines.is_none() {
                    self.ssr_pipelines = Some(super::ssr::SsrPipelines::new(device));
                }
            } else {
                target.ssr = None;
            }
            // its depth of field's fields (ADR-902), at its picture's size while it has the key
            // and the camera's depth view; the passes made the first time any scene has it
            if depth_of_field {
                if target
                    .depth_of_field
                    .as_ref()
                    .is_none_or(|fields| fields.size != output)
                {
                    target.depth_of_field = Some(super::depth_of_field::DepthOfFieldTarget::new(
                        device, output,
                    ));
                }
                if self.depth_of_field_pipelines.is_none() {
                    self.depth_of_field_pipelines =
                        Some(super::depth_of_field::DepthOfFieldPipelines::new(device));
                }
            } else {
                target.depth_of_field = None;
            }
            // its motion blur's streaks (ADR-903), at its picture's size while it has the key and
            // its motion is drawn (in a frame of an accumulated still's rounds it is not); the
            // passes made the first time any scene has it
            if scene.motion_blur.is_some() && motions[index].is_some() {
                if target
                    .motion_blur
                    .as_ref()
                    .is_none_or(|blur| blur.size != output)
                {
                    target.motion_blur =
                        Some(super::motion_blur::MotionBlurTarget::new(device, output));
                }
                if self.motion_blur_pipelines.is_none() {
                    self.motion_blur_pipelines =
                        Some(super::motion_blur::MotionBlurPipelines::new(device));
                }
            } else {
                target.motion_blur = None;
            }
            // its fog's froxels (ADR-900), at its grid's size while it has `:fog`; the passes made
            // the first time any scene has it
            match fog_grids[index].as_ref() {
                Some(grid) => {
                    if target
                        .fog
                        .as_ref()
                        .is_none_or(|froxels| !froxels.fits(grid))
                    {
                        target.fog = Some(super::fog::FogTarget::new(device, grid));
                    }
                    if self.fog_pipelines.is_none() {
                        self.fog_pipelines =
                            Some(super::fog::FogPipelines::new(device, &self.mesh_module));
                    }
                }
                None => target.fog = None,
            }
            // its soft shadows' mask (ADR-957), at its picture's size while it has one; the pass
            // made the first time any scene has it
            if self.mask_slot && super::shadow_mask::wanted(scene, &shadow_plans[index]) != 0 {
                let (width, height) = scene.pixel_size();
                if target
                    .shadow_mask
                    .as_ref()
                    .is_none_or(|mask| !mask.fits(width, height))
                {
                    target.shadow_mask = Some(super::shadow_mask::ShadowMaskTarget::new(
                        device, width, height,
                    ));
                }
                if self.shadow_mask_pipelines.is_none() {
                    self.shadow_mask_pipelines =
                        Some(super::shadow_mask::ShadowMaskPipelines::new(
                            device,
                            &self.mesh_module,
                            self.range_slot,
                        ));
                }
            } else {
                target.shadow_mask = None;
            }
            // its motion and histories (ADR-884), and the pipelines and the pass that write and
            // resolve them, made the first frame any scene has `:temporal`
            let fibres = plans[index].iter().any(|draw| draw.fibres);
            match drawn_frames[index].take() {
                Some(drawn) => {
                    if target
                        .temporal
                        .as_ref()
                        .is_none_or(|temporal| temporal.size != size || temporal.output != output)
                    {
                        target.temporal = Some(super::temporal::TemporalTarget::new(
                            device,
                            size,
                            output,
                            self.samples,
                        ));
                    }
                    if let Some(temporal) = target.temporal.as_mut() {
                        temporal.keep_fibre_velocity(device, fibres);
                        temporal.drawn = Some(drawn);
                        temporal.frame += 1;
                    }
                    let moving = if scene.subsurface {
                        &mut self.scattered_moving_colour
                    } else {
                        &mut self.moving_colour
                    };
                    if moving.is_none() {
                        *moving = Some(ColourPipelines::new(
                            device,
                            &self.mesh_module,
                            &self.mesh_layout,
                            self.samples,
                            scene.subsurface,
                            true,
                        ));
                    }
                    if fibres && self.fibre_front_moving_pipelines.is_none() {
                        self.fibre_front_moving_pipelines = Some(FIBRE_PIPELINE_WAYS.map(|way| {
                            fibre_pipeline(
                                device,
                                &self.mesh_module,
                                &self.fibre_layout,
                                self.samples,
                                way,
                                "fs_fibre_front_moving",
                                wgpu::CompareFunction::LessEqual,
                                &[
                                    Some(super::fibres::accum_target()),
                                    Some(super::fibres::accum_target()),
                                ],
                            )
                        }));
                    }
                    if self.temporal_passes.is_none() {
                        self.temporal_passes =
                            Some(super::temporal::TemporalPasses::new(device, queue));
                    }
                }
                None => target.temporal = None,
            }
            // the pass that draws its environment where nothing is (ADR-893), made the first
            // frame a scene asks for it
            if super::environment::draws_backdrop(scene) && self.backdrop.is_none() {
                self.backdrop = Some(super::environment::Backdrop::new(
                    device,
                    &self.mesh_module,
                    &self.scene_layout,
                    self.samples,
                ));
            }
            match (&target.seen, scene.local_exposure) {
                (Some(seen), Some(_)) => {
                    if target
                        .local
                        .as_ref()
                        .is_none_or(|local| local.size != output)
                    {
                        let passes = self
                            .local_passes
                            .get_or_insert_with(|| LocalExposurePasses::new(device));
                        target.local = Some(LocalExposureTarget::new(device, passes, output, seen));
                    }
                }
                _ => target.local = None,
            }
            match (&target.seen, made_bloom(scene)) {
                (Some(seen), Some(_)) => {
                    if target
                        .bloom
                        .as_ref()
                        .is_none_or(|bloom| bloom.size != output)
                    {
                        let passes = self
                            .bloom_passes
                            .get_or_insert_with(|| super::bloom::BloomPasses::new(device));
                        target.bloom =
                            Some(super::bloom::BloomTarget::new(device, passes, output, seen));
                    }
                }
                _ => target.bloom = None,
            }
            match (&target.seen, &scene.finish) {
                (Some(seen), Some(work)) => {
                    let fibres = target
                        .fibres
                        .as_ref()
                        .map(|fibres| (&fibres.transmit, &fibres.accum));
                    let scattered = target
                        .subsurface
                        .as_ref()
                        .filter(|_| scene.subsurface)
                        .map(|skin| (&skin.blurred, &skin.resolved, &skin.albedo));
                    let given = self.finish.given(seen, &target.color, fibres, scattered);
                    self.programs
                        .prepare(device, queue, work, &given, &mut target.finishing);
                }
                _ => target.finishing = None,
            }
            match (&target.seen, scene.auto_exposure) {
                (Some(seen), Some(_)) => {
                    if target
                        .auto_exposure
                        .as_ref()
                        .is_none_or(|auto_exposure| auto_exposure.size != output)
                    {
                        let passes = self.auto_exposure_passes.get_or_insert_with(|| {
                            super::auto_exposure::AutoExposurePasses::new(device)
                        });
                        target.auto_exposure = Some(super::auto_exposure::AutoExposureTarget::new(
                            device, passes, output, seen,
                        ));
                    }
                }
                _ => target.auto_exposure = None,
            }
            // its bounced light's probes (ADR-861): written when they change, kept while they do not
            match &scene.probes {
                Some(probes) => {
                    // (this bake's grid, then the next's when it has one, ADR-862: each half
                    // written only when its numbers change, the buffer made again only when its
                    // size does)
                    let same = |written: &std::sync::Arc<[f32]>, given: &std::sync::Arc<[f32]>| {
                        std::sync::Arc::ptr_eq(written, given) || **written == **given
                    };
                    let half = probes.sh.len() as u64 / 3 * 16;
                    // (and its distance moments after both, ADR-950: what the colour pass and the
                    // relight's gather read alike, the relight's copies taking them through)
                    let moments_at = half * if probes.next.is_some() { 2 } else { 1 };
                    let size = moments_at
                        + probes
                            .moments
                            .as_ref()
                            .map_or(0, |moments| moments.len() as u64 * 4);
                    // (and with `:relight`, ADR-948, the game's grid in its `base`, made again with
                    // its patches and rays when they change)
                    // (a relight of the same room's patches and rays in number, its numbers
                    // changed, written over the last in place: its relit grid kept)
                    if let (Some(written), Some(given)) = (target.probes.as_mut(), &probes.relight)
                        && let Some(kept) = written.relight.as_mut()
                        && !std::sync::Arc::ptr_eq(&kept.source, given)
                        && *kept.source != **given
                        && kept.patches as usize == given.patches.len()
                        && kept.probes as usize == probes.count()
                    {
                        let words = relight_words(given, kept.probes, probes.next.is_some());
                        if words.len() == kept.words {
                            let bytes: Vec<u8> =
                                words.iter().flat_map(|word| word.to_le_bytes()).collect();
                            queue.write_buffer(&kept.data, 0, &bytes);
                            kept.source = given.clone();
                            kept.direct = crate::host::gui::mesh::relight_direct_unshadowed(
                                given,
                                &scene.lights,
                            );
                            kept.lights = scene.lights.clone();
                            kept.left = relight_settle(given, 1.0);
                        }
                    }
                    let fits = target.probes.as_ref().is_some_and(|written| {
                        written.buffer.size() == size.max(16).next_multiple_of(16)
                            && match (&written.relight, &probes.relight) {
                                (None, None) => true,
                                (Some(kept), Some(given)) => {
                                    std::sync::Arc::ptr_eq(&kept.source, given)
                                        || *kept.source == **given
                                }
                                _ => false,
                            }
                    });
                    if !fits {
                        let relight = probes.relight.as_ref().map(|relight| {
                            let probe_count = probes.count() as u32;
                            let words = relight_words(relight, probe_count, probes.next.is_some());
                            let data = buffer(
                                device,
                                "probe relight data",
                                words.len() as u64 * 4,
                                wgpu::BufferUsages::STORAGE,
                            );
                            let bytes: Vec<u8> =
                                words.iter().flat_map(|word| word.to_le_bytes()).collect();
                            queue.write_buffer(&data, 0, &bytes);
                            let scratch = buffer(
                                device,
                                "probe relight scratch",
                                (probe_count as u64 * 9 + relight.patches.len() as u64) * 16,
                                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                            );
                            let base = buffer(
                                device,
                                "probe relight base",
                                size,
                                wgpu::BufferUsages::COPY_SRC,
                            );
                            let out = buffer(
                                device,
                                "probe relight out",
                                size,
                                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                            );
                            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("probe relight"),
                                layout: &self.relight_layout,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 20,
                                        resource: data.as_entire_binding(),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 21,
                                        resource: scratch.as_entire_binding(),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 22,
                                        resource: out.as_entire_binding(),
                                    },
                                ],
                            });
                            RelightBuffers {
                                source: relight.clone(),
                                data,
                                words: words.len(),
                                scratch,
                                base,
                                out,
                                group,
                                patches: relight.patches.len() as u32,
                                probes: probe_count,
                                lights: scene.lights.clone(),
                                direct: crate::host::gui::mesh::relight_direct_unshadowed(
                                    relight,
                                    &scene.lights,
                                ),
                                left: relight_settle(relight, 1.0),
                                slice: 0,
                                fresh: true,
                                work: None,
                            }
                        });
                        target.probes = Some(ProbeBuffer {
                            values: None,
                            next_values: None,
                            moment_values: None,
                            buffer: buffer(
                                device,
                                "scene probes",
                                size,
                                wgpu::BufferUsages::STORAGE,
                            ),
                            relight,
                        });
                    }
                    if let Some(written) = target.probes.as_mut() {
                        let mut rewritten = false;
                        let destination = written
                            .relight
                            .as_ref()
                            .map_or(&written.buffer, |relight| &relight.base);
                        if !written
                            .values
                            .as_ref()
                            .is_some_and(|kept| same(kept, &probes.sh))
                        {
                            queue.write_buffer(destination, 0, &probe_bytes(&probes.sh));
                            written.values = Some(probes.sh.clone());
                            rewritten = true;
                        }
                        match &probes.next {
                            Some(next)
                                if !written
                                    .next_values
                                    .as_ref()
                                    .is_some_and(|kept| same(kept, next)) =>
                            {
                                queue.write_buffer(destination, half, &probe_bytes(next));
                                written.next_values = Some(next.clone());
                                rewritten = true;
                            }
                            Some(_) => {}
                            None => written.next_values = None,
                        }
                        match &probes.moments {
                            Some(moments)
                                if !written
                                    .moment_values
                                    .as_ref()
                                    .is_some_and(|kept| same(kept, moments)) =>
                            {
                                let bytes: Vec<u8> = moments
                                    .iter()
                                    .flat_map(|value| value.to_le_bytes())
                                    .collect();
                                queue.write_buffer(destination, moments_at, &bytes);
                                written.moment_values = Some(moments.clone());
                                rewritten = true;
                            }
                            Some(_) => {}
                            None => written.moment_values = None,
                        }
                        // (ADR-948: the relight works only when there is work. When the lights or
                        // the patches change it relights a slice a frame until the grid is
                        // settled; with nothing changed it draws nothing; the game's grid written
                        // again only takes the relit grid added again)
                        if let Some(relight) = written.relight.as_mut() {
                            // (the lights moved: relit only if the patches' light changed by more
                            // than a thousandth of the brightest's since the last relight, and
                            // then for as many bounces as that change needs; a light that drifts
                            // relights when its drift adds up to that)
                            if relight.lights != scene.lights {
                                let now = crate::host::gui::mesh::relight_direct_unshadowed(
                                    &relight.source,
                                    &scene.lights,
                                );
                                let change = crate::host::gui::mesh::relight_change(
                                    &relight.source,
                                    &relight.direct,
                                    &now,
                                );
                                relight.lights = scene.lights.clone();
                                if change > crate::host::gui::mesh::RELIGHT_SETTLED {
                                    relight.direct = now;
                                    relight.left =
                                        relight.left.max(relight_settle(&relight.source, change));
                                }
                            }
                            // (a picture's first after a cut, and every accumulated still, ADR-907:
                            // the relit grid kept from the frames before is dropped too, as the
                            // temporal history is. It starts from none and settles whole from the
                            // lights as they are, as a grid made this frame does: kept, its last
                            // bits were those of whichever frames had been drawn on the way, so a
                            // still taken cold under load was another picture each time)
                            if (scene.cut || scene.accumulate > 1) && round == 0 {
                                let none = vec![0u8; relight.scratch.size() as usize];
                                queue.write_buffer(&relight.scratch, 0, &none);
                                relight.direct = crate::host::gui::mesh::relight_direct_unshadowed(
                                    &relight.source,
                                    &scene.lights,
                                );
                                relight.lights = scene.lights.clone();
                                relight.left = relight_settle(&relight.source, 1.0);
                                relight.fresh = true;
                            }
                            relight.work = if relight.fresh {
                                // (a grid made this frame: all its settling now, whole bounces
                                // from the first patch and probe)
                                relight.fresh = false;
                                let bounces = relight.left.div_ceil(RELIGHT_SLICES);
                                relight.left = 0;
                                relight.slice = 0;
                                queue.write_buffer(&relight.data, 20, &[0u8; 8]);
                                Some(RelightWork::Whole(bounces))
                            } else if relight.left > 0 {
                                relight.left -= 1;
                                let slice = relight.slice;
                                relight.slice = (slice + 1) % RELIGHT_SLICES;
                                let first = [
                                    slice * relight.patches.div_ceil(RELIGHT_SLICES),
                                    slice * relight.probes.div_ceil(RELIGHT_SLICES),
                                ];
                                let bytes: Vec<u8> =
                                    first.iter().flat_map(|word| word.to_le_bytes()).collect();
                                queue.write_buffer(&relight.data, 20, &bytes);
                                Some(RelightWork::Slice)
                            } else if rewritten {
                                Some(RelightWork::Add)
                            } else {
                                None
                            };
                        }
                    }
                }
                None => target.probes = None,
            }
        }
        // a scene the frame no longer draws gives its target back
        self.targets.truncate(scenes.len());
        let scene_uniform_entry = || wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.scene_buffer,
                offset: 0,
                size: std::num::NonZeroU64::new(SCENE_BYTES),
            }),
        };
        let palette_entry = || wgpu::BindGroupEntry {
            binding: 1,
            resource: self.palette_buffer.as_entire_binding(),
        };
        let shadow_scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh shadow scene"),
            layout: &self.shadow_scene_layout,
            entries: &[scene_uniform_entry(), palette_entry()],
        });
        let draw_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh draw"),
            layout: &self.draw_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.draw_buffer,
                    offset: 0,
                    size: std::num::NonZeroU64::new(DRAW_BYTES),
                }),
            }],
        });
        // the morph offsets, and a scene's posed vertices (ADR-805): made for each scene below
        let morph_group_for = |posed: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mesh morph offsets"),
                layout: &self.morph_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.morph_offset_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: posed.as_entire_binding(),
                    },
                ],
            })
        };
        // the contact passes' (ADR-805): the morph offsets alone
        let contact_morph_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("contact morph offsets"),
            layout: &self.contact_morph_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.morph_offset_buffer.as_entire_binding(),
            }],
        });
        if let Some(timer) = &mut self.timer {
            timer.begin_frame(device);
        }
        // the environments the scenes draw (ADR-892): each prefiltered and projected the first
        // frame it is drawn, ahead of every pass that reads it, and kept while it is drawn; timed
        // when the frame is (ADR-895)
        self.environments
            .prepare(device, queue, encoder, scenes, self.timer.as_mut());
        self.push_outs.begin_frame(device);
        self.posed_reader.begin_frame(device);
        self.displacement_reader.begin_frame(device);
        self.position_reader.begin_frame(device);
        for (index, scene) in scenes.iter().enumerate() {
            // the material bind groups this scene's draws sample
            let materials: Vec<wgpu::BindGroup> = scene
                .draw_order()
                .filter(|draw| self.meshes.contains_key(&draw.mesh))
                .map(|draw| {
                    let mesh = &self.meshes[&draw.mesh];
                    let view = |handle: Option<u32>| {
                        handle
                            .and_then(|handle| textures.get(&handle))
                            .map(|texture| &texture.view)
                    };
                    let base = view(draw.material.base).unwrap_or(&self.white);
                    let normal = if mesh.has_tangents {
                        view(draw.material.normal)
                    } else {
                        None
                    }
                    .unwrap_or(&self.flat);
                    let occlusion = view(draw.material.occlusion).unwrap_or(&self.white);
                    // no tile: a flat, open texel (the normal map's stand-in is one)
                    let detail = view(draw.material.detail_texture()).unwrap_or(&self.flat);
                    // a skin's regions map (ADR-826): an open texel where none (read only with bit 2048)
                    // (a `:fibres` surface's melanin map in its place, ADR-880: the stage's sixteen
                    // sampled textures are all taken, and hair never has a regions map)
                    let regions = view(if draw.material.fibres {
                        draw.material.melanin_map
                    } else {
                        draw.material.regions
                    })
                    .unwrap_or(&self.white);
                    // its wrinkle maps and masks (ADR-817): flat maps and open masks where none
                    let wrinkles = draw.material.wrinkles.as_ref();
                    let compress = view(wrinkles.map(|w| w.compress)).unwrap_or(&self.flat);
                    let stretch = view(wrinkles.map(|w| w.stretch)).unwrap_or(&self.flat);
                    let first_mask = view(wrinkles.map(|w| w.masks[0])).unwrap_or(&self.white);
                    let second_mask = view(wrinkles.map(|w| w.masks[1])).unwrap_or(&self.white);
                    // its flush map (ADR-876): any texel where none (its weights are zero then)
                    let flush_map = view(draw.material.flush.as_ref().map(|flush| flush.map))
                        .unwrap_or(&self.white);
                    let mut material_entries = vec![
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(base),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(normal),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(occlusion),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(detail),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(regions),
                        },
                        wgpu::BindGroupEntry {
                            binding: 13,
                            resource: wgpu::BindingResource::TextureView(compress),
                        },
                        wgpu::BindGroupEntry {
                            binding: 14,
                            resource: wgpu::BindingResource::TextureView(stretch),
                        },
                        wgpu::BindGroupEntry {
                            binding: 15,
                            resource: wgpu::BindingResource::TextureView(first_mask),
                        },
                        wgpu::BindGroupEntry {
                            binding: 16,
                            resource: wgpu::BindingResource::TextureView(second_mask),
                        },
                    ];
                    if self.flush_slot {
                        material_entries.push(wgpu::BindGroupEntry {
                            binding: 17,
                            resource: wgpu::BindingResource::TextureView(flush_map),
                        });
                    }
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mesh material"),
                        layout: &self.material_layout,
                        entries: &material_entries,
                    })
                })
                .collect();
            // (its pressed draws' one ring, composed again when they change, ADR-852)
            refresh_scene_ring(
                device,
                queue,
                &self.meshes,
                &plans[index],
                &mut self.targets[index].ring,
            );
            let target = &self.targets[index];
            let scene_offset = (index as u64 * SCENE_BYTES) as u32;
            let morph_group = morph_group_for(
                target
                    .contacts
                    .as_ref()
                    .map_or(&self.no_posed, |contacts| &contacts.posed),
            );
            // (the kept strand draws' contact groups, for their points' light after the shadow
            // passes, ADR-926: where each draw's uniform is, how many points, its group)
            let mut kept_lit: Vec<(usize, u32, wgpu::BindGroup)> = Vec::new();
            // its skin pressed by its contacts (ADR-805), before anything draws it: each pressed
            // vertex posed once, each contact's deepest press found over them all; then pressed
            if let Some(contacts) = &target.contacts {
                encoder.clear_buffer(&contacts.depths, 0, None);
                fn ring_entry<'a>(
                    binding: u32,
                    buffer: Option<&'a wgpu::Buffer>,
                    stand_in: &'a wgpu::Buffer,
                ) -> wgpu::BindGroupEntry<'a> {
                    wgpu::BindGroupEntry {
                        binding,
                        resource: buffer.unwrap_or(stand_in).as_entire_binding(),
                    }
                }
                let pressed: Vec<_> = plans[index]
                    .iter()
                    // (and the kept strands', ADR-921: their points kept by `cs_strand_kept`)
                    .filter(|draw| draw.pressed || draw.kept_strands)
                    .filter_map(|draw| {
                        let mesh = self.meshes.get(&draw.mesh)?;
                        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("contacts"),
                            layout: &self.contact_layout,
                            entries: &[
                                // (a kept strand draw of a mesh stored once a point reads its
                                // points, ADR-960)
                                wgpu::BindGroupEntry {
                                    binding: 8,
                                    resource: if draw.kept_strands {
                                        mesh.points.as_ref().unwrap_or_else(|| mesh.vertex_buffer())
                                    } else {
                                        mesh.vertex_buffer()
                                    }
                                    .as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 9,
                                    resource: contacts.contacts.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 10,
                                    resource: contacts.depths.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 11,
                                    resource: contacts.posed.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 12,
                                    resource: mesh
                                        .softness
                                        .as_ref()
                                        .unwrap_or(&self.no_posed)
                                        .as_entire_binding(),
                                },
                                // (the scene's one ring, ADR-822, ADR-852; stand-ins without it)
                                ring_entry(
                                    17,
                                    target.ring.as_ref().map(|ring| &ring.index),
                                    &self.no_ring,
                                ),
                                wgpu::BindGroupEntry {
                                    binding: 18,
                                    resource: target
                                        .ring
                                        .as_ref()
                                        .map_or(&self.no_ring_work, |ring| &ring.data)
                                        .as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 19,
                                    resource: self.hair_sky.density.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(&self.box_sampler),
                                },
                            ],
                        });
                        Some((
                            draw.at,
                            if draw.kept_strands {
                                draw.kept_vertices
                            } else {
                                mesh.vertex_count
                            },
                            mesh.ring.is_some() && !draw.kept_strands,
                            group,
                            draw.kept_strands,
                        ))
                    })
                    .collect();
                // (timed: `:contacts` in `gui/scene-gpu-times`, ADR-844)
                let contact_stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.contact_stamps(index));
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("scene contacts"),
                    timestamp_writes: contact_stamps
                        .and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                });
                // (posed; then its squeezed skin relaxed, ADR-822: gathered by point, masked by its
                // squeeze, relaxed `RELAX_ITERATIONS` times between two halves, scattered back to
                // its vertices; then pressed)
                // (then the press, its displacement smoothed over the same rings so it cannot fold
                // her skin, ADR-844: gathered by point, smoothed `PRESS_SMOOTH_ITERATIONS` times,
                // scattered back; then the push-out net, a garment's vertices, every other draw
                // returning at once). Each step: its pipeline, whether it runs by point, and whether
                // it needs the mesh's rings (skipped for a mesh without)
                let [gather, mask, even, odd, scatter] = &self.contact_relax_pipelines;
                let [press_gather, press_out, press_back, press_scatter] =
                    &self.contact_press_pipelines;
                // (first the kept strands' points, once a frame: nothing else here reads or
                // writes their range, ADR-921)
                pass.set_pipeline(&self.strand_kept_pipeline);
                pass.set_bind_group(0, &shadow_scene_group, &[scene_offset]);
                pass.set_bind_group(2, &contact_morph_group, &[]);
                for (at, vertex_count, _, group, kept) in &pressed {
                    if *kept {
                        kept_lit.push((*at, *vertex_count, group.clone()));
                        pass.set_bind_group(1, &draw_group, &[(*at as u64 * DRAW_BYTES) as u32]);
                        pass.set_bind_group(3, group, &[]);
                        pass.dispatch_workgroups(vertex_count.div_ceil(64), 1, 1);
                    }
                }
                let mut steps: Vec<(&wgpu::ComputePipeline, Reach, bool, &'static str)> = vec![(
                    &self.contact_depth_pipeline,
                    Reach::Vertices,
                    false,
                    "depth",
                )];
                // (then her skinned surface smoothed by Delta Mush over its cage, ADR-951: the
                // cage's field cleared, gathered from each base point's own vertex, smoothed
                // `:mush` passes between two halves, each vertex placed by its parents' fit;
                // before the relax, which then works on the smoothed surface)
                let mush_steps = target.ring.as_ref().map_or(0, |ring| ring.mush_steps);
                if mush_steps > 0 {
                    let [clear, gather, even, odd, place] = &self.contact_mush_pipelines;
                    steps.push((clear, Reach::CagePoints, true, "mush-clear"));
                    steps.push((gather, Reach::Vertices, true, "mush-gather"));
                    for iteration in 0..mush_steps {
                        steps.push((
                            if iteration % 2 == 0 { even } else { odd },
                            Reach::CagePoints,
                            true,
                            "mush-smooth",
                        ));
                    }
                    steps.push((place, Reach::Vertices, true, "mush-place"));
                }
                steps.push((gather, Reach::Points, true, "relax-gather"));
                steps.push((mask, Reach::Points, true, "relax-mask"));
                for iteration in 0..RELAX_ITERATIONS {
                    steps.push((
                        if iteration % 2 == 0 { even } else { odd },
                        Reach::Points,
                        true,
                        "relax",
                    ));
                }
                steps.push((scatter, Reach::Vertices, true, "relax-scatter"));
                steps.push((
                    &self.contact_deform_pipeline,
                    Reach::Vertices,
                    false,
                    "deform",
                ));
                steps.push((press_gather, Reach::Points, true, "press-gather"));
                for iteration in 0..PRESS_SMOOTH_ITERATIONS {
                    steps.push((
                        if iteration % 2 == 0 {
                            press_out
                        } else {
                            press_back
                        },
                        Reach::Points,
                        true,
                        "press-smooth",
                    ));
                }
                steps.push((press_scatter, Reach::Vertices, true, "press-scatter"));
                // (the press's ring along the skin, ADR-849: its distance spread, each point's ring
                // marked, each vertex lifted)
                let [ring_out, ring_back, ring_mark, ring_lift] = &self.skin_ring_pipelines;
                for iteration in 0..SKIN_RING_PASSES {
                    steps.push((
                        if iteration % 2 == 0 {
                            ring_out
                        } else {
                            ring_back
                        },
                        Reach::Points,
                        true,
                        "ring-spread",
                    ));
                }
                steps.push((ring_mark, Reach::Points, true, "ring-mark"));
                steps.push((ring_lift, Reach::Vertices, true, "ring-lift"));
                // (a garment carried by its skin, every draw's own passes done, ADR-846)
                steps.push((
                    &self.garment_carry_pipeline,
                    Reach::Vertices,
                    false,
                    "garment-carry",
                ));
                steps.push((
                    &self.garment_push_out_pipeline,
                    Reach::Vertices,
                    false,
                    "garment-push-out",
                ));
                for (pipeline, reach, needs_ring, name) in steps.iter() {
                    // each step's own time on the card, under BROOD_GUI_GPU_TIMES=draws (the
                    // contact pass's share, step by step)
                    let stamp = self
                        .timer
                        .as_mut()
                        .and_then(|timer| timer.contact_step_stamp(index, name));
                    if let (Some(query), Some(timer)) = (stamp, &self.timer) {
                        pass.write_timestamp(timer.query_set(), query);
                    }
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &shadow_scene_group, &[scene_offset]);
                    pass.set_bind_group(2, &contact_morph_group, &[]);
                    // (a by-point step runs once over the scene's ring, bound through its first
                    // ringed draw: its points span the draws, ADR-852; a vertex step runs a draw)
                    if *reach != Reach::Vertices {
                        let points = target.ring.as_ref().map_or(0, |ring| {
                            if *reach == Reach::CagePoints {
                                ring.cage_points
                            } else {
                                ring.points
                            }
                        });
                        if let Some((at, _, _, group, _)) =
                            pressed.iter().find(|(_, _, ringed, _, _)| *ringed)
                            && points > 0
                        {
                            pass.set_bind_group(
                                1,
                                &draw_group,
                                &[(*at as u64 * DRAW_BYTES) as u32],
                            );
                            pass.set_bind_group(3, group, &[]);
                            pass.dispatch_workgroups(points.div_ceil(64), 1, 1);
                        }
                        continue;
                    }
                    for (at, vertex_count, ringed, group, kept) in &pressed {
                        // (the contact passes are the pressed skin's alone)
                        if *kept || (*needs_ring && !*ringed) {
                            continue;
                        }
                        pass.set_bind_group(1, &draw_group, &[(*at as u64 * DRAW_BYTES) as u32]);
                        pass.set_bind_group(3, group, &[]);
                        pass.dispatch_workgroups(vertex_count.div_ceil(64), 1, 1);
                    }
                }
                let end = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.contact_steps_end_stamp(index));
                if let (Some(query), Some(timer)) = (end, &self.timer) {
                    pass.write_timestamp(timer.query_set(), query);
                }
                drop(pass);
                // (then its cords solved against the posed skin, their bones written into their
                // palettes, ADR-955; and a pressed draw on a palette a cord writes posed again, its
                // own vertex steps only, so what a cord carries follows it)
                if let Some((words, written, signature)) = super::cords::cord_words(
                    scene,
                    scenes_palette_starts
                        .get(index)
                        .map_or(&[][..], Vec::as_slice),
                    scenes_posed_ranges
                        .get(index)
                        .map_or(&[][..], Vec::as_slice),
                    // (last frame's bones put back only over last frame's palettes, and only when
                    // they were these cords')
                    scenes_previous_palettes
                        .get(index)
                        .cloned()
                        .flatten()
                        .filter(|_| {
                            self.cord_kept
                                .get(index)
                                .and_then(Option::as_ref)
                                .is_some_and(|(_, kept)| super::cords::same_cords(kept, scene))
                        })
                        .as_deref(),
                ) {
                    let cord_count = words[0];
                    let kept_size = (crate::host::gui::mesh::MAX_CORDS
                        * crate::host::gui::mesh::MAX_CORD_POINTS
                        * 64) as u64;
                    if self.cord_kept.len() <= index {
                        self.cord_kept.resize_with(index + 1, || None);
                    }
                    if self.cord_kept[index].is_none() {
                        self.cord_kept[index] = Some((
                            device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("cords kept"),
                                size: kept_size,
                                usage: wgpu::BufferUsages::STORAGE,
                                mapped_at_creation: false,
                            }),
                            Vec::new(),
                        ));
                    }
                    let (kept_buffer, kept_signature) =
                        self.cord_kept[index].as_mut().expect("made above");
                    *kept_signature = signature;
                    let words_buffer = wgpu::util::DeviceExt::create_buffer_init(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("cords"),
                            contents: &words_bytes(&words),
                            usage: wgpu::BufferUsages::STORAGE,
                        },
                    );
                    let cord_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("cords"),
                        layout: &self.cord_pipelines.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: contacts.posed.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.palette_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: words_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: kept_buffer.as_entire_binding(),
                            },
                        ],
                    });
                    let mut solve = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("scene cords"),
                        timestamp_writes: None,
                    });
                    solve.set_pipeline(&self.cord_pipelines.solve);
                    solve.set_bind_group(0, &cord_group, &[]);
                    solve.dispatch_workgroups(cord_count, 1, 1);
                    drop(solve);
                    let carried: Vec<usize> = plans[index]
                        .iter()
                        .filter(|draw| {
                            draw.pressed
                                && draw
                                    .palette_index
                                    .is_some_and(|palette| written.contains(&palette))
                        })
                        .map(|draw| draw.at)
                        .collect();
                    if !carried.is_empty() {
                        let mut again = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("scene contacts after the cords"),
                            timestamp_writes: None,
                        });
                        for (pipeline, reach, needs_ring, _) in steps.iter() {
                            if *reach != Reach::Vertices || *needs_ring {
                                continue;
                            }
                            again.set_pipeline(pipeline);
                            again.set_bind_group(0, &shadow_scene_group, &[scene_offset]);
                            again.set_bind_group(2, &contact_morph_group, &[]);
                            for (at, vertex_count, _, group, kept) in &pressed {
                                if *kept || !carried.contains(at) {
                                    continue;
                                }
                                again.set_bind_group(
                                    1,
                                    &draw_group,
                                    &[(*at as u64 * DRAW_BYTES) as u32],
                                );
                                again.set_bind_group(3, group, &[]);
                                again.dispatch_workgroups(vertex_count.div_ceil(64), 1, 1);
                            }
                        }
                    }
                }
                // (the push-out net's count, read back at a later frame, ADR-839)
                self.push_outs.copy(encoder, &contacts.depths);
                // (the first scene's posed buffer kept, for `gui/posed` to copy, ADR-954)
                if index == 0 {
                    self.last_posed = Some(LastPosed {
                        posed: contacts.posed.clone(),
                        ranges: first_posed_ranges.clone(),
                        palette: self.palette_buffer.clone(),
                        palettes: scene
                            .palettes
                            .iter()
                            .zip(scenes_palette_starts.first().map_or(&[][..], Vec::as_slice))
                            .map(|(palette, &start)| (start, (palette.len() / 16) as u32))
                            .collect(),
                    });
                }
                // (and the posed vertices a probe asked for, the first scene's, ADR-841)
                if index == 0
                    && let Some((draw, start, count)) = posed_wanted
                {
                    self.posed_reader
                        .copy(device, encoder, &contacts.posed, draw, start, count);
                }
                // (and the watched vertices' displacements, ADR-847)
                if index == 0
                    && let (Some((draw, vertices)), Some((start, count))) = (&watched, watch_range)
                {
                    self.displacement_reader.gather(
                        device,
                        queue,
                        encoder,
                        &contacts.posed,
                        super::displacement_reader::Kind::Displacements { draw: *draw },
                        &super::displacement_reader::posed_indices(Some((start, count)), vertices),
                    );
                }
                // (and the watched draws' listed vertices at their drawn places, ADR-848)
                if index == 0
                    && let Some(places) = &watched_places
                {
                    let indices: Vec<u32> = places
                        .iter()
                        .zip(&place_ranges)
                        .flat_map(|((_, vertices), range)| {
                            super::displacement_reader::posed_indices(*range, vertices)
                        })
                        .collect();
                    self.position_reader.gather(
                        device,
                        queue,
                        encoder,
                        &contacts.posed,
                        super::displacement_reader::Kind::Positions {
                            posed: place_ranges.iter().map(Option::is_some).collect(),
                        },
                        &indices,
                    );
                }
            }
            // the shadow maps: every casting draw, once a view, the view by instance index, into
            // the layer of the array its `map` names (ADR-800); none drawn when the target's one
            // scene reads what it read the frame before (ADR-883)
            // (and of those, only the views that moved since, when nothing else did: a camera's
            // move redraws the cascades that follow it and the camera's own depth views, never
            // another light's maps, ADR-899)
            let redrawn: Vec<bool> = target.shadow.as_ref().map_or_else(Vec::new, |shadow| {
                let every = vec![true; shadow_plans[index].views.len()];
                match (
                    scenes.len() == 1,
                    shadow_inputs[index].as_ref(),
                    shadow.drawn_from.borrow().as_ref(),
                ) {
                    (true, Some(now), Some(before)) => now.views_moved(before).unwrap_or(every),
                    _ => every,
                }
            });
            if let Some(shadow) = &target.shadow
                && redrawn.iter().any(|moved| *moved)
            {
                *shadow.drawn_from.borrow_mut() = if scenes.len() == 1 {
                    shadow_inputs[index].take()
                } else {
                    None
                };
                let drawn: Vec<_> = shadow_plans[index]
                    .views
                    .iter()
                    .enumerate()
                    .filter(|(view_index, _)| redrawn[*view_index])
                    .filter_map(|(view_index, view)| {
                        let array = view.map.array as usize;
                        let layers = shadow.layers.get(array)?;
                        // (its exit map, ADR-915, as many layers on as the array has views:
                        // a light's views alone, as only a skin's light through it reads one
                        // (`skin_through`, by `light_view`); the camera's depth views after
                        // them, the occlusion's, the contact casters' and what lies beneath,
                        // have none. Drawn for the camera's, it was her whole body once more
                        // at the picture's size, read by nothing)
                        let lights_end = shadow_plans[index]
                            .occlusion
                            .map_or(shadow_plans[index].views.len(), |first| first as usize);
                        let exit = (!view.casters_only && view_index < lights_end)
                            .then(|| {
                                layers.get((view.map.layer + shadow.arrays.layers[array]) as usize)
                            })
                            .flatten();
                        layers
                            .get(view.map.layer as usize)
                            .map(|layer| (view_index, view, layer, exit))
                    })
                    .collect();
                // the span of the scene's shadow passes: the first one's start, the last one's
                // end (ADR-801)
                let stamps = match &mut self.timer {
                    Some(timer) if !drawn.is_empty() => timer.shadow_stamps(index),
                    _ => None,
                };
                // (the span ends on the last hair opacity pass, below: they are shadow passes too)
                let passes = drawn
                    .into_iter()
                    .flat_map(|(view_index, view, layer, exit)| {
                        std::iter::once((view_index, view, layer, &self.shadow_pipeline)).chain(
                            exit.map(|exit| (view_index, view, exit, &self.shadow_exit_pipeline)),
                        )
                    });
                for (order, (view_index, view, layer, pipeline)) in passes.enumerate() {
                    let timestamp_writes = stamps.and_then(|(start, _)| {
                        self.timer
                            .as_ref()?
                            .writes((order == 0).then_some(start), None)
                    });
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene shadow"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: layer,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    let side = view.resolution as f32;
                    pass.set_viewport(0.0, 0.0, side, side, 0.0, 1.0);
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &shadow_scene_group, &[scene_offset]);
                    let instance = view_index as u32;
                    // (what is opaque: a `:fibres` mesh's shadow is its opacity maps', below)
                    for (draw, material) in plans[index].iter().zip(&materials) {
                        if !draw.casts
                            || draw.fibres
                            || (view.casters_only && !draw.contact_caster)
                            || (view.beneath_only && (draw.garment || draw.see_through))
                            // (a draw beyond the view's frustum lays nothing in its map: her
                            // body was drawn into all six faces of a lamp's cube beside her)
                            || draw
                                .bounds
                                .is_some_and(|bounds| !seen_by(&view.view_proj, bounds, 0.0))
                        {
                            continue;
                        }
                        let mesh = &self.meshes[&draw.mesh];
                        pass.set_bind_group(
                            1,
                            &draw_group,
                            &[(draw.at as u64 * DRAW_BYTES) as u32],
                        );
                        pass.set_bind_group(2, &morph_group, &[]);
                        pass.set_bind_group(3, material, &[]);
                        pass.set_vertex_buffer(0, mesh.vertex_buffer().slice(..));
                        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..mesh.index_count, 0, instance..instance + 1);
                    }
                }
                // the maps' ranges (ADR-929): each light view drawn just now, level by level
                if self.range_slot {
                    self.encode_shadow_ranges(
                        device,
                        queue,
                        encoder,
                        shadow,
                        &shadow_plans[index],
                        &redrawn,
                    );
                }
                // the casters' pyramid (ADR-837): level 0 the casters' depth as drawn just now,
                // each level after it the nearest of the 2×2 below
                let casters_view = shadow_plans[index]
                    .casters
                    .filter(|view| redrawn[*view as usize])
                    .and_then(|view| shadow_plans[index].views.get(view as usize));
                if let (Some(pyramid), Some(casters_view)) = (&shadow.caster_pyramid, casters_view)
                    && let Some(depth) = shadow
                        .layers
                        .get(casters_view.map.array as usize)
                        .and_then(|layers| layers.get(casters_view.map.layer as usize))
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("casters' pyramid"),
                        timestamp_writes: None,
                    });
                    let first_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("casters' pyramid first"),
                        layout: &self.pyramid_first_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(depth),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&pyramid.levels[0]),
                            },
                        ],
                    });
                    pass.set_pipeline(&self.pyramid_first_pipeline);
                    pass.set_bind_group(0, &first_group, &[]);
                    let mut level_side = pyramid.side;
                    // (each level half the one before, rounded down, as wgpu sizes them)
                    pass.dispatch_workgroups(level_side.div_ceil(8), level_side.div_ceil(8), 1);
                    pass.set_pipeline(&self.pyramid_next_pipeline);
                    for level in 1..pyramid.levels.len() {
                        level_side = (level_side / 2).max(1);
                        let next_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("casters' pyramid next"),
                            layout: &self.pyramid_next_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(
                                        &pyramid.levels[level - 1],
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: wgpu::BindingResource::TextureView(
                                        &pyramid.levels[level],
                                    ),
                                },
                            ],
                        });
                        pass.set_bind_group(0, &next_group, &[]);
                        pass.dispatch_workgroups(level_side.div_ceil(8), level_side.div_ceil(8), 1);
                    }
                }
                // the hair's opacity maps (ADR-827), a layer each view: its nearest depth, then
                // its density in the slices behind it; cleared where no hair casts, so a scene
                // without hair reads none
                let opacity_scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("hair opacity scene"),
                    layout: &self.opacity_scene_layout,
                    entries: &[
                        scene_uniform_entry(),
                        palette_entry(),
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(&shadow.opacity_front),
                        },
                    ],
                });
                let hair: Vec<_> = plans[index]
                    .iter()
                    .zip(&materials)
                    .filter(|(draw, _)| draw.casts && draw.fibres)
                    .collect();
                let side = HAIR_OPACITY_SIDE as f32;
                let last_view = redrawn.iter().rposition(|moved| *moved).unwrap_or(0);
                // the views whose pyramid is filled (ADR-879): those the receivers read, which
                // is where the hair's whole box can be seen (`hair_rect`), so also a view no one
                // mesh of it is in, whose maps are only cleared
                let hair_box = hair.iter().try_fold(None, |bounds, (draw, _)| {
                    Some(union(bounds, Some(draw.bounds?)))
                });
                let filled: Vec<usize> = shadow_plans[index]
                    .views
                    .iter()
                    .enumerate()
                    .filter(|(view_index, view)| {
                        redrawn[*view_index]
                            && !hair.is_empty()
                            && hair_box.is_none_or(|bounds| {
                                bounds.is_some_and(|bounds| seen_by(&view.view_proj, bounds, 0.05))
                            })
                    })
                    .map(|(view_index, _)| view_index)
                    .collect();
                // (and only those views' maps drawn, ADR-963: no receiver reads another's, which
                // has no pyramid and no hair in its `hair_rect`; with none, the last redrawn view's
                // maps alone, cleared, for the shadow passes' span to end)
                let drawn_views: Vec<usize> = if filled.is_empty() {
                    vec![last_view]
                } else {
                    filled.clone()
                };
                for (view_index, view) in shadow_plans[index].views.iter().enumerate() {
                    if !drawn_views.contains(&view_index) {
                        continue;
                    }
                    let instance = view_index as u32;
                    // (how many times fewer of the hair's strands this view draws, each as many
                    // times wider: `opacity_thinning`, ADR-963)
                    let thin = hair_thinnings[index]
                        .get(view_index)
                        .copied()
                        .unwrap_or(1.0);
                    // (only the hair this view can see: a box beyond its frustum is not drawn;
                    // one with no bounds known always is)
                    let in_view: Vec<_> = hair
                        .iter()
                        .filter(|(draw, _)| {
                            draw.bounds
                                .is_none_or(|bounds| seen_by(&view.view_proj, bounds, 0.05))
                        })
                        .collect();
                    let draw_hair =
                        |pass: &mut wgpu::RenderPass, pipelines: &[wgpu::RenderPipeline; 2]| {
                            for (draw, material) in &in_view {
                                let mesh = &self.meshes[&draw.mesh];
                                // (by its vertex index alone, a mesh stored once a point, ADR-960)
                                let by_index = drawn_by_index(draw, mesh);
                                pass.set_pipeline(&pipelines[usize::from(by_index)]);
                                pass.set_bind_group(
                                    1,
                                    &draw_group,
                                    &[(draw.at as u64 * DRAW_BYTES) as u32],
                                );
                                pass.set_bind_group(2, &morph_group, &[]);
                                pass.set_bind_group(3, *material, &[]);
                                if !by_index {
                                    pass.set_vertex_buffer(0, mesh.vertex_buffer().slice(..));
                                }
                                pass.set_index_buffer(
                                    mesh.indices.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                // (the first share of its strands, ordered at random, each drawn as
                                // wide as the strands it stands for)
                                let share = f64::from(FIBRE_SHADOW_SHARE) * f64::from(thin);
                                let drawn =
                                    ((f64::from(mesh.index_count) / share) as u32).max(3) / 3 * 3;
                                pass.draw_indexed(0..drawn, 0, instance..instance + 1);
                            }
                        };
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("hair nearest depth"),
                            color_attachments: &[],
                            depth_stencil_attachment: Some(
                                wgpu::RenderPassDepthStencilAttachment {
                                    view: &shadow.opacity_front_layers[view_index],
                                    depth_ops: Some(wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(1.0),
                                        store: wgpu::StoreOp::Store,
                                    }),
                                    stencil_ops: None,
                                },
                            ),
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        if !in_view.is_empty() {
                            pass.set_viewport(0.0, 0.0, side, side, 0.0, 1.0);
                            pass.set_bind_group(0, &shadow_scene_group, &[scene_offset]);
                            draw_hair(&mut pass, &self.opacity_front_pipelines);
                        }
                    }
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("hair opacity"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &shadow.opacity_layers[view_index],
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        // (the shadow passes' span ends here, ADR-801, when no pyramid is
                        // filled after it)
                        timestamp_writes: stamps.and_then(|(_, end)| {
                            self.timer.as_ref()?.writes(
                                None,
                                (view_index == last_view && filled.is_empty()).then_some(end),
                            )
                        }),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    if !in_view.is_empty() {
                        pass.set_viewport(0.0, 0.0, side, side, 0.0, 1.0);
                        pass.set_bind_group(0, &opacity_scene_group, &[scene_offset]);
                        draw_hair(&mut pass, &self.opacity_pipelines);
                    }
                }
                // the hair's pyramid (ADR-879): each such view's layer from its maps as drawn
                // just now, level by level, in one pass; the shadow passes' span ends with it
                if !filled.is_empty() {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("hair opacity pyramid"),
                        timestamp_writes: stamps
                            .and_then(|(_, end)| Some(self.timer.as_ref()?.compute_end(end))),
                    });
                    for &view_index in &filled {
                        let view = &shadow_plans[index].views[view_index];
                        let pyramid_view = &shadow.hair_pyramid.views[view_index];
                        let range = floats_bytes(&[
                            view.depth_range[0],
                            view.depth_range[1],
                            if view.perspective { 1.0 } else { 0.0 },
                            0.0,
                        ]);
                        queue.write_buffer(&pyramid_view.range, 0, &range);
                        pass.set_pipeline(&self.hair_pyramid_first_pipeline);
                        pass.set_bind_group(0, &pyramid_view.first, &[]);
                        let mut level_side = HAIR_PYRAMID_SIDE;
                        pass.dispatch_workgroups(level_side.div_ceil(8), level_side.div_ceil(8), 1);
                        pass.set_pipeline(&self.hair_pyramid_next_pipeline);
                        for next_group in &pyramid_view.next {
                            level_side /= 2;
                            pass.set_bind_group(0, next_group, &[]);
                            pass.dispatch_workgroups(
                                level_side.div_ceil(8),
                                level_side.div_ceil(8),
                                1,
                            );
                        }
                    }
                }
            }
            // the ground-truth occlusion (ADR-885): the horizons round each texel of the camera's
            // depth view, then their blur, before the colour pass reads them. Every frame, kept
            // maps or not: the radius may change while the depth does not, and the passes are a
            // small share of the frame beside the shadow passes ADR-883 keeps
            if let (Some(shadow), Some(settings), Some(pipelines)) =
                (&target.shadow, scene.gtao, &self.gtao_pipelines)
                && let Some(grid) = &shadow.gtao
                && let Some(camera_view) = shadow_plans[index]
                    .occlusion
                    .and_then(|view| shadow_plans[index].views.get(view as usize))
                && let Some(depth) = shadow
                    .layers
                    .get(camera_view.map.array as usize)
                    .and_then(|layers| layers.get(camera_view.map.layer as usize))
            {
                grid.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    depth,
                    &camera_view.view_proj,
                    settings.radius,
                    // (turned each frame of a scene resolved over time, ADR-884; as it is else)
                    motions[index]
                        .as_ref()
                        .map_or([0.0, 0.0], |motion| motion.occlusion_turns),
                );
            }
            // the screen-space global illumination (ADR-898): the gather round each grid texel of
            // the camera's depth view from the last frame's kept light, then its blur, before the
            // colour pass reads them; none until a frame has kept its light
            if let (Some(shadow), Some(settings), Some(pipelines), Some(kept)) = (
                &target.shadow,
                scene.ssgi,
                &self.ssgi_pipelines,
                target.ssr.as_ref(),
            ) && let Some(grid) = &shadow.ssgi
                && let Some(held) = kept.held.get()
                && let Some(camera_view) = shadow_plans[index]
                    .occlusion
                    .and_then(|view| shadow_plans[index].views.get(view as usize))
                && let Some(depth) = shadow
                    .layers
                    .get(camera_view.map.array as usize)
                    .and_then(|layers| layers.get(camera_view.map.layer as usize))
            {
                grid.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    depth,
                    &camera_view.view_proj,
                    settings,
                    &kept.light,
                    &held,
                    // (turned each frame of a scene resolved over time, as GTAO's, ADR-884)
                    motions[index]
                        .as_ref()
                        .map_or([0.0, 0.0], |motion| motion.occlusion_turns),
                );
            }
            // array 0 at binding 2, array 1 at binding 5; the cleared layer for one not kept
            let shadow_array = |array: usize| {
                target
                    .shadow
                    .as_ref()
                    .and_then(|shadow| shadow.whole[array].as_ref())
                    .unwrap_or(&self.no_shadows)
            };
            let (shadow_maps, smaller_shadow_maps) = (shadow_array(0), shadow_array(1));
            // the hair's nearest depths (ADR-827) and its opacity pyramid (ADR-879), or the empty
            // ones (no shadow view: no receiver reads them)
            let (hair_nearest_maps, hair_pyramid_maps) = match &target.shadow {
                Some(shadow) => (&shadow.opacity_front, &shadow.hair_pyramid.whole),
                None => (&self.no_opacity_front, &self.no_hair_pyramid),
            };
            // the casters' pyramid (ADR-837), or the 1×1 stand-in
            let caster_pyramid = target
                .shadow
                .as_ref()
                .and_then(|shadow| shadow.caster_pyramid.as_ref())
                .map_or(&self.no_pyramid, |pyramid| &pyramid.whole);
            // the bounced light's probes (ADR-861), or the one zero probe
            let probe_buffer = target
                .probes
                .as_ref()
                .map_or(&self.no_probes, |probes| &probes.buffer);
            // the ground-truth occlusion's grid (ADR-885), or the one open texel
            let gtao_buffer = target
                .shadow
                .as_ref()
                .and_then(|shadow| shadow.gtao.as_ref())
                .map_or(&self.no_gtao, |grid| &grid.visibility);
            // the scene's environment, prefiltered (ADR-892), or its empty header
            let environment_buffer = self.environments.buffer(scene.environment.as_ref());
            // the last frame's light its screen-space reflections read (ADR-897), or one texel
            let ssr_buffer = target.ssr.as_ref().map_or(&self.no_ssr, |ssr| &ssr.light);
            // the screen-space global illumination's grid (ADR-898), or one texel
            let ssgi_buffer = target
                .shadow
                .as_ref()
                .and_then(|shadow| shadow.ssgi.as_ref())
                .map_or(&self.no_ssgi, |grid| &grid.found);
            // the fog (ADR-900): each froxel lit through this frame's shadow maps, then each
            // column integrated, before the colour pass reads the grid
            if let (Some(fog), Some(grid), Some(pipelines), Some(froxels)) = (
                scene.fog,
                fog_grids[index].as_ref(),
                &self.fog_pipelines,
                target.fog.as_ref(),
            ) {
                froxels.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    &super::fog::FogSceneInputs {
                        scene_buffer: &self.scene_buffer,
                        scene_bytes: SCENE_BYTES,
                        scene_offset,
                        shadow_maps,
                        smaller_shadow_maps,
                        shadow_sampler: &self.shadow_sampler,
                        probes: probe_buffer,
                        environment: environment_buffer,
                    },
                    fog,
                    grid,
                    // (jittered and kept over time with `:temporal`, ADR-884; not with
                    // `:motion-blur` alone, ADR-903)
                    motions[index]
                        .as_ref()
                        .filter(|motion| motion.resolving)
                        .map(|motion| motion.occlusion_turns),
                );
            }
            // the shadow maps' ranges (ADR-929), or every view none
            let ranges_buffer = target
                .shadow
                .as_ref()
                .map_or(&self.no_shadow_ranges, |shadow| &shadow.ranges.buffer);
            let mask_buffer = target
                .shadow_mask
                .as_ref()
                .map_or(&self.no_shadow_mask, |mask| &mask.mask);
            // the fog's integrated grid (ADR-900), or one texel
            let fog_buffer = target
                .fog
                .as_ref()
                .map_or(&self.no_fog, |froxels| &froxels.volume);
            // (the pipelines that also write the skin's scattering light, with `:subsurface`)
            let scattering = target.subsurface.as_ref().filter(|_| scene.subsurface);
            // (and that write each fragment's motion, with `:temporal`, ADR-884)
            let moving = target
                .temporal
                .as_ref()
                .filter(|_| motions[index].is_some());
            let colour = match (scattering, moving) {
                (Some(_), Some(_)) => self.scattered_moving_colour.as_ref(),
                (None, Some(_)) => self.moving_colour.as_ref(),
                (Some(_), None) => self.scattered_colour.as_ref(),
                (None, None) => None,
            }
            .unwrap_or(&self.colour);
            // (built for each part of the colour pass: the part before a split reads the stand-in at
            // binding 10, since it writes the texture the part after reads, ADR-842)
            let scene_group_over = |behind: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mesh scene"),
                    layout: &self.scene_layout,
                    entries: &{
                        // (the ranges' entry, last, only where the device has their slot: ADR-929)
                        let mut entries = vec![
                            scene_uniform_entry(),
                            palette_entry(),
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(shadow_maps),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(&self.skin_table),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: wgpu::BindingResource::TextureView(smaller_shadow_maps),
                            },
                            wgpu::BindGroupEntry {
                                binding: 7,
                                resource: wgpu::BindingResource::TextureView(hair_nearest_maps),
                            },
                            wgpu::BindGroupEntry {
                                binding: 8,
                                resource: wgpu::BindingResource::TextureView(hair_pyramid_maps),
                            },
                            wgpu::BindGroupEntry {
                                binding: 9,
                                resource: wgpu::BindingResource::TextureView(caster_pyramid),
                            },
                            wgpu::BindGroupEntry {
                                binding: 10,
                                resource: wgpu::BindingResource::TextureView(behind),
                            },
                            wgpu::BindGroupEntry {
                                binding: 11,
                                resource: probe_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 12,
                                resource: gtao_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 13,
                                resource: environment_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 14,
                                resource: self.area_light_table.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 15,
                                resource: ssr_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 16,
                                resource: ssgi_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 17,
                                resource: fog_buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 19,
                                resource: wgpu::BindingResource::TextureView(&self.hair_sky.view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 18,
                                resource: ranges_buffer.as_entire_binding(),
                            },
                        ];
                        if !self.range_slot {
                            entries.pop();
                        }
                        if self.mask_slot {
                            entries.push(wgpu::BindGroupEntry {
                                binding: 20,
                                resource: mask_buffer.as_entire_binding(),
                            });
                        }
                        entries
                    },
                })
            };
            // the colour pass split where its see-through draws begin (ADR-842): everything else
            // that is opaque first, resolved into `behind`, then the see-through draws and what
            // blends over them, mixed toward it. A scene without one is one pass, as before.
            let behind = target.behind.as_ref().unwrap_or(&self.no_behind);
            let split = target.behind.is_some()
                && plans[index]
                    .iter()
                    .any(|draw| draw.see_through && !draw.fibres);
            let scene_group = scene_group_over(&self.no_behind);
            // a probe grid relit (ADR-948), now that the shadow maps are drawn: the game's grid
            // copied out, the scene's lights' two bounces added to it in four passes, and the
            // result copied into what the colour pass reads (no pass reads and writes one buffer)
            if let Some((written, relight, work)) = target.probes.as_ref().and_then(|written| {
                let relight = written.relight.as_ref()?;
                Some((written, relight, relight.work?))
            }) {
                encoder.copy_buffer_to_buffer(
                    &relight.base,
                    0,
                    &relight.out,
                    0,
                    relight.out.size(),
                );
                {
                    let relight_stamps = self
                        .timer
                        .as_mut()
                        .and_then(|timer| timer.probe_stamps(index));
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("probe relight"),
                        timestamp_writes: relight_stamps
                            .and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                    });
                    pass.set_bind_group(0, &scene_group, &[scene_offset]);
                    pass.set_bind_group(1, &relight.group, &[]);
                    // (a slice of the patches' light and of the probes, or a fresh grid's whole
                    // bounces, then every probe added: or, the grid settled and the game's written
                    // again, the adding alone)
                    let (bounces, patches, probes) = match work {
                        RelightWork::Add => (0, 0, 0),
                        RelightWork::Slice => (
                            1,
                            relight.patches.div_ceil(RELIGHT_SLICES),
                            relight.probes.div_ceil(RELIGHT_SLICES),
                        ),
                        RelightWork::Whole(bounces) => (bounces, relight.patches, relight.probes),
                    };
                    let [leaving, gather, add] = &self.relight_pipelines;
                    for _ in 0..bounces {
                        pass.set_pipeline(leaving);
                        pass.dispatch_workgroups(patches.div_ceil(64).max(1), 1, 1);
                        pass.set_pipeline(gather);
                        pass.dispatch_workgroups(probes.div_ceil(64).max(1), 1, 1);
                    }
                    pass.set_pipeline(add);
                    pass.dispatch_workgroups(relight.probes.div_ceil(64).max(1), 1, 1);
                }
                encoder.copy_buffer_to_buffer(
                    &relight.out,
                    0,
                    &written.buffer,
                    0,
                    relight.out.size(),
                );
            }
            // the sky through the hair (ADR-958): its box set and its density cleared before
            // `cs_strand_lit` lays the strands into it, below; the first scene with hair has it
            let hair_sky_scene = hair_skies.iter().position(|boxes| !boxes.is_empty());
            let sky_hair = hair_sky_scene == Some(index);
            if sky_hair || (hair_sky_scene.is_none() && index == 0) {
                self.hair_sky.begin(queue, encoder, &hair_skies[index]);
            }
            // (ADR-974: her body into her box's parity, down each of its three axes, before
            // the walk makes the cone's levels from it; timed with the shadows)
            if sky_hair && body_volume_on() {
                let near_boxes = hair_skies[index]
                    .iter()
                    .filter(|hair_box| hair_box.side == super::hair_sky::SIDE)
                    .count() as u32;
                let body_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("body volume scene"),
                    layout: &self.body_volume_scene_layout,
                    entries: &[
                        scene_uniform_entry(),
                        palette_entry(),
                        wgpu::BindGroupEntry {
                            binding: 21,
                            resource: self.hair_sky.body_bits.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 22,
                            resource: self.hair_sky.uniform.as_entire_binding(),
                        },
                    ],
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("body volume"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.body_volume_target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Discard,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.body_volume_pipeline);
                pass.set_bind_group(0, &body_group, &[scene_offset]);
                pass.set_bind_group(2, &morph_group, &[]);
                for draw in plans[index].iter().filter(|draw| fills_a_body(draw)) {
                    let mesh = &self.meshes[&draw.mesh];
                    // (a mesh whose points only compute passes read holds no vertex buffer)
                    let Some(vertices) = mesh.vertices.as_ref() else {
                        continue;
                    };
                    pass.set_bind_group(1, &draw_group, &[(draw.at as u64 * DRAW_BYTES) as u32]);
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.index_count, 0, 0..near_boxes * 3);
                }
            }
            // the kept strands' points' opaque shadow (ADR-926), now that the shadow maps are
            // drawn: once a point, for every fragment of the ribbons between (timed with the
            // fibres, `:fibres` in `gui/scene-gpu-times`)
            if !kept_lit.is_empty() {
                let lit_stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.fibre_lit_stamps(index));
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("strands lit"),
                    timestamp_writes: lit_stamps
                        .and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                });
                pass.set_pipeline(&self.strand_lit_pipeline);
                pass.set_bind_group(0, &scene_group, &[scene_offset]);
                pass.set_bind_group(2, &contact_morph_group, &[]);
                for (at, points, group) in &kept_lit {
                    pass.set_bind_group(1, &draw_group, &[(*at as u64 * DRAW_BYTES) as u32]);
                    pass.set_bind_group(3, group, &[]);
                    pass.dispatch_workgroups(points.div_ceil(64), 1, 1);
                }
                // (each voxel's light through the hair, walked from what `cs_strand_lit` laid
                // in just now: its strands are all kept ones, ADR-923)
                if sky_hair {
                    self.hair_sky.walk(&mut pass);
                    pass.set_pipeline(&self.strand_boxed_pipeline);
                    pass.set_bind_group(0, &scene_group, &[scene_offset]);
                    pass.set_bind_group(2, &contact_morph_group, &[]);
                    for (at, points, group) in &kept_lit {
                        pass.set_bind_group(1, &draw_group, &[(*at as u64 * DRAW_BYTES) as u32]);
                        pass.set_bind_group(3, group, &[]);
                        pass.dispatch_workgroups(points.div_ceil(64), 1, 1);
                    }
                }
            }
            // the soft shadows' mask (ADR-957): each grid texel's lights' soft shadows through
            // this frame's maps, before the colour pass reads them; and after her box is walked,
            // which a large light's shadow on her is read through (ADR-974)
            if let (Some(mask), Some(pipelines)) =
                (target.shadow_mask.as_ref(), &self.shadow_mask_pipelines)
                && target.shadow.is_some()
            {
                let mask_stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.shadow_mask_stamps(index));
                mask.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    &super::shadow_mask::ShadowMaskSceneInputs {
                        scene_buffer: &self.scene_buffer,
                        scene_offset,
                        shadow_maps,
                        smaller_shadow_maps,
                        shadow_sampler: &self.shadow_sampler,
                        ranges: ranges_buffer,
                        hair_pyramid: hair_pyramid_maps,
                        hair_sky: &self.hair_sky.view,
                    },
                    &scene.view_proj,
                    mask_stamps.and_then(|pair| {
                        self.timer.as_ref().map(|timer| timer.compute_writes(pair))
                    }),
                );
            }
            // (the background is a displayed colour: the light the finish pass shows as it)
            let clear = super::finish::background_light(scene.background, scene.tone);
            let colour_stamps = self
                .timer
                .as_mut()
                .and_then(|timer| timer.colour_stamps(index));
            let is_hair =
                |draw: &DrawPlan| matches!(draw.surface, Surface::Hair | Surface::Strands);
            // which part of a split colour pass a draw is in (ADR-842): the first, what lies
            // behind the see-through draws (opaque, not hair); the second, those and everything
            // that is drawn over them (blended, hair). Unsplit, every draw is in the one part.
            // (the first: what lies under the garments, her skin and the room; every garment is in
            // the second, so its hems and cords are never what shows through a panel)
            let in_first = |draw: &DrawPlan| {
                !draw.see_through && !draw.garment && !draw.blended && !is_hair(draw)
            };
            let parts: &[bool] = if split { &[true, false] } else { &[true] };
            // the environment where nothing is (ADR-893): drawn by a pass of its own ahead of the
            // colour pass, which loads it (and with `:temporal` the motion it wrote) in place of
            // its clear; timed as the colour pass's start
            let backdrop_drawn = match self
                .backdrop
                .as_ref()
                .filter(|_| super::environment::draws_backdrop(scene))
            {
                Some(backdrop) => {
                    let timestamp_writes = colour_stamps
                        .and_then(|(start, _)| self.timer.as_ref()?.writes(Some(start), None));
                    backdrop.encode(
                        encoder,
                        &scene_group,
                        scene_offset,
                        &target.color,
                        moving.map(|temporal| &temporal.velocity),
                        timestamp_writes,
                    );
                    true
                }
                None => false,
            };
            // (what the first part of the colour pass clears: all of it, or with a backdrop only
            // what that pass does not write)
            let clears = |first: bool| first && !backdrop_drawn;
            for &first in parts {
                let last = !split || !first;
                let timestamp_writes = colour_stamps.and_then(|(start, end)| {
                    self.timer
                        .as_ref()?
                        .writes(clears(first).then_some(start), last.then_some(end))
                });
                let part_group;
                let light_attachment = Some(wgpu::RenderPassColorAttachment {
                    view: &target.color,
                    depth_slice: None,
                    // (the first part of a split resolves into what the second reads; the whole
                    // is kept multisampled, for the finish pass, ADR-859)
                    resolve_target: (!last).then_some(behind),
                    ops: wgpu::Operations {
                        load: if clears(first) {
                            wgpu::LoadOp::Clear(clear)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                });
                // (and the skin's scattering light beside it, ADR-870, resolved by the last part)
                let scattering_attachment =
                    scattering.map(|subsurface| wgpu::RenderPassColorAttachment {
                        view: &subsurface.multisampled,
                        depth_slice: None,
                        resolve_target: last.then_some(&subsurface.resolved),
                        ops: wgpu::Operations {
                            load: if first {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    });
                // (and each fragment's motion third, ADR-884: the second then no target without
                // the skin's light)
                let motion_attachment = moving.map(|temporal| wgpu::RenderPassColorAttachment {
                    view: &temporal.velocity,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if clears(first) {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                });
                // (and the skin's colour fourth, ADR-946, resolved by the last part as its light is)
                let albedo_attachment =
                    scattering.map(|subsurface| wgpu::RenderPassColorAttachment {
                        view: &subsurface.albedo_multisampled,
                        depth_slice: None,
                        resolve_target: last.then_some(&subsurface.albedo),
                        ops: wgpu::Operations {
                            load: if first {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    });
                let mut colour_attachments: Vec<Option<wgpu::RenderPassColorAttachment>> =
                    vec![light_attachment];
                if scattering_attachment.is_some() || motion_attachment.is_some() {
                    colour_attachments.push(scattering_attachment);
                }
                if motion_attachment.is_some() || albedo_attachment.is_some() {
                    colour_attachments.push(motion_attachment);
                }
                if albedo_attachment.is_some() {
                    colour_attachments.push(albedo_attachment);
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(if !split {
                        "scene"
                    } else if first {
                        "scene behind the see-through"
                    } else {
                        "scene see-through"
                    }),
                    color_attachments: &colour_attachments,
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &target.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: if first {
                                wgpu::LoadOp::Clear(1.0)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            // kept for the fibres' passes when the scene has them (ADR-813), and
                            // for the second part of a split
                            store: if target.fibres.is_some() || !last || scattering.is_some() {
                                wgpu::StoreOp::Store
                            } else {
                                wgpu::StoreOp::Discard
                            },
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if split && !first {
                    part_group = scene_group_over(behind);
                    pass.set_bind_group(0, &part_group, &[scene_offset]);
                } else {
                    pass.set_bind_group(0, &scene_group, &[scene_offset]);
                }
                let wanted = |draw: &DrawPlan| !split || in_first(draw) == first;
                // the hair's coverage to depth first (ADR-802), so its colour is shaded only where
                // it is the hair in front: every layer of wisps behind is rejected before shading
                for (draw, material) in plans[index].iter().zip(&materials) {
                    if !is_hair(draw) || draw.fibres || !wanted(draw) {
                        continue;
                    }
                    let mesh = &self.meshes[&draw.mesh];
                    pass.set_pipeline(&colour.hair_depth[draw.double_sided as usize]);
                    pass.set_bind_group(1, &draw_group, &[(draw.at as u64 * DRAW_BYTES) as u32]);
                    pass.set_bind_group(2, &morph_group, &[]);
                    pass.set_bind_group(3, material, &[]);
                    pass.set_vertex_buffer(0, mesh.vertex_buffer().slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
                for (draw, material) in plans[index].iter().zip(&materials) {
                    // (a `:fibres` draw is drawn by the fibre passes after this one, ADR-813)
                    if draw.fibres || !wanted(draw) {
                        continue;
                    }
                    let mesh = &self.meshes[&draw.mesh];
                    // each draw's own time on the card, under BROOD_GUI_GPU_TIMES=draws (ADR-801)
                    let stamp = self.timer.as_mut().and_then(|timer| {
                        timer.draw_stamp(index, draw.mesh, draw.surface, mesh.index_count / 3)
                    });
                    if let (Some(query), Some(timer)) = (stamp, &self.timer) {
                        pass.write_timestamp(timer.query_set(), query);
                    }
                    if is_hair(draw) {
                        pass.set_pipeline(&colour.hair_front[draw.double_sided as usize]);
                    } else {
                        let way = draw.double_sided as usize * 2 + draw.blended as usize;
                        pass.set_pipeline(if draw.distant {
                            &colour.distant[way]
                        } else if never_discards(draw) {
                            &colour.sure[draw.double_sided as usize]
                        } else {
                            &colour.meshes[way]
                        });
                    }
                    pass.set_bind_group(1, &draw_group, &[(draw.at as u64 * DRAW_BYTES) as u32]);
                    pass.set_bind_group(2, &morph_group, &[]);
                    pass.set_bind_group(3, material, &[]);
                    pass.set_vertex_buffer(0, mesh.vertex_buffer().slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
                if last {
                    let end = self
                        .timer
                        .as_mut()
                        .and_then(|timer| timer.draws_end_stamp(index));
                    if let (Some(query), Some(timer)) = (end, &self.timer) {
                        pass.write_timestamp(timer.query_set(), query);
                    }
                }
                drop(pass);
            }
            // its skin's scattering light spread across the picture (ADR-870), from where the
            // colour pass drew it (its view moved as this round of a still moves it, ADR-869)
            if let (Some(subsurface), Some(passes)) = (scattering, &self.subsurface_passes) {
                let (width, height) = scene.pixel_size();
                // (or as this frame of a temporal scene moves it, ADR-884)
                let step = motions[index]
                    .as_ref()
                    .map_or_else(|| still_round(round).0, |motion| motion.step);
                let view_proj = jittered(&scene.view_proj, step, (width as f32, height as f32));
                passes.encode(
                    device,
                    queue,
                    encoder,
                    subsurface,
                    &target.depth,
                    &view_proj,
                    scene.eye,
                );
            }
            // the scene's `:fibres` (ADR-813: `fibres.rs`): after its colour pass, over it
            let Some(fibre_target) = &target.fibres else {
                continue;
            };
            let full = &self.fibre_full;
            let full_group = fibre_target.group(device, full, &target.depth);
            // (timed from the depth copy to the end of the front pass: `:fibres`, ADR-887)
            let fibre_stamps = self
                .timer
                .as_mut()
                .and_then(|timer| timer.fibre_stamps(index));
            let timer = self.timer.as_ref();
            let fibre_scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fibre scene"),
                layout: &self.fibre_scene_layout,
                entries: &{
                    // (the ranges' entry, last, only where the device has their slot: ADR-929)
                    let mut entries = vec![
                        scene_uniform_entry(),
                        palette_entry(),
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(shadow_maps),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&self.skin_table),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::TextureView(smaller_shadow_maps),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: wgpu::BindingResource::TextureView(hair_nearest_maps),
                        },
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: wgpu::BindingResource::TextureView(hair_pyramid_maps),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::TextureView(caster_pyramid),
                        },
                        wgpu::BindGroupEntry {
                            binding: 10,
                            resource: wgpu::BindingResource::TextureView(&self.no_behind),
                        },
                        wgpu::BindGroupEntry {
                            binding: 11,
                            resource: probe_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 12,
                            resource: gtao_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 13,
                            resource: environment_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 14,
                            resource: self.area_light_table.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 15,
                            resource: ssr_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 16,
                            resource: ssgi_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 17,
                            resource: fog_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: fibre_target.layers.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 19,
                            resource: wgpu::BindingResource::TextureView(&self.hair_sky.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 18,
                            resource: ranges_buffer.as_entire_binding(),
                        },
                    ];
                    if !self.range_slot {
                        entries.pop();
                    }
                    if self.mask_slot {
                        entries.push(wgpu::BindGroupEntry {
                            binding: 20,
                            resource: mask_buffer.as_entire_binding(),
                        });
                    }
                    entries
                },
            });
            encoder.clear_buffer(&fibre_target.layers, 0, None);
            let depth_attachment = |load| {
                Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &fibre_target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                })
            };
            fn colour_attachment(
                view: &wgpu::TextureView,
                load: wgpu::LoadOp<wgpu::Color>,
            ) -> Option<wgpu::RenderPassColorAttachment<'_>> {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })
            }
            let fibre_draws: Vec<_> = plans[index]
                .iter()
                .zip(&materials)
                .filter(|(draw, _)| draw.fibres)
                .collect();
            // 1. the nearest of the scene's depth samples, the fibres' own depth
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fibre depth copy"),
                    color_attachments: &[],
                    depth_stencil_attachment: depth_attachment(wgpu::LoadOp::Clear(1.0)),
                    timestamp_writes: fibre_stamps
                        .and_then(|(start, _)| timer?.writes(Some(start), None)),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&full.depth_copy);
                pass.set_bind_group(0, &full_group, &[]);
                pass.draw(0..3, 0..1);
            }
            // 2. each fibre fragment's depth among its pixel's nearest three, its coverage out
            //    of the pixel's transmittance; then 4. the nearest three shaded: one geometry pass
            //    each, the same draws
            //    (the front pass of a temporal scene writes the fibres' motion beside, ADR-884)
            let geometry = |encoder: &mut wgpu::CommandEncoder,
                            label: &str,
                            view: &wgpu::TextureView,
                            clear: wgpu::Color,
                            motion_view: Option<&wgpu::TextureView>,
                            pipelines: &[wgpu::RenderPipeline; FIBRE_WAYS],
                            end: Option<u32>,
                            part: Option<bool>| {
                // (`part`: the whole of each mesh's strands; or, ADR-889, its leading quarter
                // (false), then the rest (true), which adds to what the quarter left)
                let load = if part == Some(true) {
                    wgpu::LoadOp::Load
                } else {
                    wgpu::LoadOp::Clear(clear)
                };
                let mut attachments = vec![colour_attachment(view, load)];
                if let Some(motion_view) = motion_view {
                    attachments.push(colour_attachment(
                        motion_view,
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    ));
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &attachments,
                    depth_stencil_attachment: depth_attachment(wgpu::LoadOp::Load),
                    timestamp_writes: end.and_then(|end| timer?.writes(None, Some(end))),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &fibre_scene_group, &[scene_offset]);
                for (draw, material) in &fibre_draws {
                    let mesh = &self.meshes[&draw.mesh];
                    // (as curves through its points where it has them and is drawn in more than
                    // one piece a segment, ADR-931)
                    let curve = mesh.curve.as_ref().filter(|_| draw.strand_curved);
                    let count = curve.map_or(mesh.index_count, |curve| curve.index_count);
                    // (or by its vertex index alone, a mesh stored once a point, ADR-960)
                    let vertices = if curve.is_some() {
                        FibreVertices::Curve
                    } else if drawn_by_index(draw, mesh) {
                        FibreVertices::Kept
                    } else {
                        FibreVertices::Mesh
                    };
                    pass.set_pipeline(&pipelines[fibre_pipeline_way(draw.double_sided, vertices)]);
                    pass.set_bind_group(1, &draw_group, &[(draw.at as u64 * DRAW_BYTES) as u32]);
                    pass.set_bind_group(2, &morph_group, &[]);
                    pass.set_bind_group(3, *material, &[]);
                    if vertices == FibreVertices::Mesh {
                        pass.set_vertex_buffer(0, mesh.vertex_buffer().slice(..));
                    }
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    // (its leading share of strands, ordered at random, ADR-881; of its curve's
                    // codes as of its indices, ADR-931)
                    let drawn = leading_share(count, draw.strand_share);
                    let quarter = drawn / 4 / 3 * 3;
                    let range = match part {
                        None => 0..drawn,
                        Some(false) => 0..quarter,
                        Some(true) => quarter..drawn,
                    };
                    if range.is_empty() {
                        continue;
                    }
                    if let Some(curve) = curve {
                        pass.set_index_buffer(curve.indices.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    pass.draw_indexed(range, 0, 0..1);
                }
            };
            // (ADR-889: a leading quarter of the strands, ordered at random; where it alone
            // hides most of what is behind it, the third of its depths; its transmittance
            // carried into the pixel's; then the rest against that depth)
            geometry(
                encoder,
                "fibre layers, a quarter",
                &fibre_target.transmit_part,
                wgpu::Color::WHITE,
                None,
                &self.fibre_layers_pipelines,
                None,
                Some(false),
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fibre opaque depth"),
                    color_attachments: &[],
                    depth_stencil_attachment: depth_attachment(wgpu::LoadOp::Load),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&full.opaque);
                pass.set_bind_group(0, &full_group, &[]);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fibre transmittance carried"),
                    color_attachments: &[colour_attachment(
                        &fibre_target.transmit,
                        wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    )],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&full.carry);
                pass.set_bind_group(0, &full_group, &[]);
                pass.draw(0..3, 0..1);
            }
            geometry(
                encoder,
                "fibre layers",
                &fibre_target.transmit,
                wgpu::Color::WHITE,
                None,
                &self.fibre_layers_pipelines,
                None,
                Some(true),
            );
            // 3. the third nearest depth, where a pixel has three
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fibre third depth"),
                    color_attachments: &[],
                    depth_stencil_attachment: depth_attachment(wgpu::LoadOp::Load),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&full.kth);
                pass.set_bind_group(0, &full_group, &[]);
                pass.draw(0..3, 0..1);
            }
            // (5., the fibres laid over the scene's light, is its finish pass's, below)
            let fibre_motion = moving
                .and_then(|temporal| temporal.fibre_velocity.as_ref())
                .zip(self.fibre_front_moving_pipelines.as_ref());
            geometry(
                encoder,
                "fibre front",
                &fibre_target.accum,
                wgpu::Color::TRANSPARENT,
                fibre_motion.map(|(view, _)| view),
                fibre_motion.map_or(&self.fibre_front_pipelines, |(_, pipelines)| pipelines),
                fibre_stamps.map(|(_, end)| end),
                None,
            );
        }
        // each scene's picture finished from its light (ADR-859), its fibres over it; and, with
        // the keys, first what it sees measured into its local exposure's grid and its bloom made
        // from it (ADR-860)
        for (index, (target, scene)) in self.targets.iter().zip(scenes).enumerate() {
            let fibres = target
                .fibres
                .as_ref()
                .map(|fibres| (&fibres.transmit, &fibres.accum));
            // (its skin's light, spread and as drawn, ADR-870)
            let scattered =
                target
                    .subsurface
                    .as_ref()
                    .filter(|_| scene.subsurface)
                    .map(|subsurface| {
                        (
                            &subsurface.blurred,
                            &subsurface.resolved,
                            &subsurface.albedo,
                        )
                    });
            // with `:temporal` (ADR-884): its own seen light by tone-aware weights, resolved into
            // its history and its seen light, which the bloom, the local exposure and the finish
            // pass then read in place of its samples, the fibres and the skin's light in it
            // (not with `:motion-blur` alone, whose motion is drawn and not resolved, ADR-903)
            let temporal = target
                .temporal
                .as_ref()
                .zip(motions[index].as_ref().filter(|motion| motion.resolving))
                .zip(self.temporal_passes.as_ref())
                .zip(target.seen.as_ref());
            if let Some((((temporal, motion), passes), seen)) = temporal {
                queue.write_buffer(
                    &temporal.seen_uniform,
                    0,
                    // (z: drawn smaller, the samples at each pixel's centre alone, ADR-901)
                    &super::finish::uniform_bytes(
                        [0.0; 4],
                        [
                            0.0,
                            0.0,
                            if temporal.upscaled() { 1.0 } else { 0.0 },
                            if scattered.is_some() { 1.0 } else { 0.0 },
                        ],
                        [0.0; 12],
                    ),
                );
                self.finish.encode_seen(
                    device,
                    encoder,
                    &target.color,
                    fibres,
                    scattered,
                    &temporal.seen_uniform,
                    &temporal.current,
                    true,
                );
                passes.encode(
                    device,
                    queue,
                    encoder,
                    temporal,
                    target.fibres.as_ref().map(|fibres| &fibres.transmit),
                    motion.shift(),
                    seen,
                );
            } else if let Some(seen) = &target.seen {
                self.finish.encode_seen(
                    device,
                    encoder,
                    &target.color,
                    fibres,
                    scattered,
                    &target.finish_uniform,
                    seen,
                    false,
                );
            }
            let mut resolved = temporal.map(|(_, seen)| seen);
            // its seen light (resolved, with `:temporal`) kept for the next frame's screen-space
            // reflections (ADR-897), over its exposure, seen through its unjittered camera
            if let (Some(ssr), Some(seen), Some(pipelines)) =
                (&target.ssr, &target.seen, &self.ssr_pipelines)
            {
                ssr.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    seen,
                    scene.light_exposure(),
                    &scene.view_proj,
                );
            }
            // its depth of field (ADR-902): the seen light blurred in place by the thin lens, after
            // the light is kept for the reflections (they show the scene sharp, as a mirror would)
            // and before the bloom and the local exposure read it and the finish pass tones it,
            // which then reads it one sample a pixel as it does a resolved scene's
            if let (Some(fields), Some(seen), Some(pipelines), Some(lens)) = (
                &target.depth_of_field,
                &target.seen,
                &self.depth_of_field_pipelines,
                &scene.depth_of_field,
            ) && let Some(shadow) = &target.shadow
                && let Some(camera_view) = shadow_plans[index]
                    .occlusion
                    .and_then(|view| shadow_plans[index].views.get(view as usize))
                && let Some(depth) = shadow
                    .layers
                    .get(camera_view.map.array as usize)
                    .and_then(|layers| layers.get(camera_view.map.layer as usize))
            {
                let stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.depth_of_field_stamps(index));
                fields.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    seen,
                    depth,
                    camera_view.resolution,
                    lens,
                    &camera_view.view_proj,
                    stamps.and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                );
                resolved = Some(seen);
            }
            // its motion blur (ADR-903): the seen light smeared in place along each pixel's motion
            // over the shutter, after the depth of field (a camera's lens blurs each instant's
            // picture, which the shutter then sums, as Unreal orders them) and before the bloom,
            // the local exposure and the finish pass, which reads it one sample a pixel
            if let (Some(blur), Some(seen), Some(pipelines), Some(settings), Some(temporal)) = (
                &target.motion_blur,
                &target.seen,
                &self.motion_blur_pipelines,
                &scene.motion_blur,
                &target.temporal,
            ) && motions[index].is_some()
                && moved[index]
            {
                let stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.motion_blur_stamps(index));
                blur.encode(
                    device,
                    queue,
                    encoder,
                    pipelines,
                    seen,
                    &temporal.velocity,
                    temporal.size,
                    settings,
                    stamps.and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                );
                resolved = Some(seen);
            }
            // its auto exposure (ADR-905): the light it shows metered and its exposure adapted
            // toward it, after the depth of field and the motion blur (what the finish pass tones)
            // and before the finish pass multiplies the light by it; a window's time step the
            // clock's since its last frame (at most a quarter second), an offscreen frame a frame
            // of the physical camera's rate; an accumulated still's rounds each snap
            if let (Some(auto_exposure), Some(passes), Some(settings)) = (
                &target.auto_exposure,
                &self.auto_exposure_passes,
                &scene.auto_exposure,
            ) {
                let now = std::time::Instant::now();
                let step = if self.offscreen {
                    1.0 / scene.physical_camera.unwrap_or_default().frame_rate
                } else {
                    auto_exposure
                        .last
                        .get()
                        .map_or(0.0, |last| now.duration_since(last).as_secs_f32().min(0.25))
                };
                auto_exposure.last.set(Some(now));
                queue.write_buffer(
                    &auto_exposure.uniform,
                    0,
                    &super::auto_exposure::uniform_bytes(
                        settings,
                        scene.light_exposure(),
                        step,
                        scene.accumulate > 1 || scene.cut,
                    ),
                );
                let stamps = self
                    .timer
                    .as_mut()
                    .and_then(|timer| timer.auto_exposure_stamps(index));
                passes.encode(
                    encoder,
                    auto_exposure,
                    stamps.and_then(|pair| Some(self.timer.as_ref()?.compute_writes(pair))),
                );
            }
            if let (Some(local), Some(passes)) = (&target.local, &self.local_passes) {
                passes.encode(encoder, local);
            }
            if let (Some(bloom), Some(passes), Some(settings)) =
                (&target.bloom, &self.bloom_passes, &made_bloom(scene))
            {
                queue.write_buffer(
                    &bloom.settings,
                    0,
                    &floats_bytes(&super::bloom::bloom_words(settings)),
                );
                passes.encode(encoder, bloom);
            }
            // an accumulated still (ADR-869): its rounds added into its sum, the sum encoded into
            // its picture after the last; a round past its own n draws nothing new
            let still = target
                .summed
                .as_ref()
                .filter(|_| scene.accumulate > 1)
                .map(|summed| (summed, scene.accumulate));
            if let Some((_, count)) = still
                && round >= count
            {
                continue;
            }
            let (into, adding) = match still {
                Some((summed, count)) => (summed, Some((round == 0, 1.0 / count as f32))),
                None => (&target.picture, None),
            };
            // (a package's own finish, ADR-985: its light encoded, or added into the sum)
            if let Some(finishing) = &target.finishing {
                self.finish
                    .write_scattered(queue, &target.finish_uniform, scattered.is_some());
                self.programs.encode(encoder, finishing);
                match adding {
                    Some((first, weight)) => self.finish.encode_added(
                        device,
                        encoder,
                        finishing.picture(),
                        into,
                        first,
                        weight,
                    ),
                    None => self
                        .finish
                        .encode_summed(device, encoder, finishing.picture(), into),
                }
            } else {
                self.finish.encode(
                    device,
                    queue,
                    encoder,
                    super::finish::Finishing {
                        light: resolved.unwrap_or(&target.color),
                        fibres: fibres.filter(|_| resolved.is_none()),
                        local: target.local.as_ref().zip(scene.local_exposure),
                        glow: target
                            .bloom
                            .as_ref()
                            .zip(made_bloom(scene))
                            .map(|(chain, bloom)| (chain.glow(), bloom.intensity)),
                        uniform: &target.finish_uniform,
                        adding,
                        scattered: scattered.filter(|_| resolved.is_none()),
                        resolved: resolved.is_some(),
                        adapted: target
                            .auto_exposure
                            .as_ref()
                            .map(|auto_exposure| &auto_exposure.state),
                        lens: super::finish::lens_words(scene, self.frame),
                    },
                    into,
                );
            }
            if let Some((summed, count)) = still
                && round + 1 == count
            {
                self.finish
                    .encode_summed(device, encoder, summed, &target.picture);
            }
        }
        if let Some(timer) = &mut self.timer {
            timer.end_frame(encoder);
        }
        self.push_outs.end_frame();
    }
}

/// The bloom chain a scene's finish reads (ADR-860): its `:bloom`, or with `:lens-flare` alone a
/// chain at the bloom's defaults whose glow is not itself added (intensity 0), for the flare's
/// ghosts and halo (ADR-906).
fn made_bloom(scene: &Scene) -> Option<crate::host::gui::mesh::Bloom> {
    scene.bloom.or_else(|| {
        scene.lens_flare.map(|_| crate::host::gui::mesh::Bloom {
            intensity: 0.0,
            ..crate::host::gui::mesh::Bloom::default()
        })
    })
}

/// A draw's texture bits (`DrawU::flags.y`): for its base, normal, occlusion and detail
/// texture in turn — `None` when the draw has none, else whether it was uploaded premultiplied
/// (a smooth texture is) — a bit that it is there and a bit that it is premultiplied (1 and 2,
/// 4 and 8, 16 and 32, 64 and 128); then 256 when the detail tile's normal tilts the
/// surface's, which takes the mesh's tangents (ADR-797; its cavity does not).
pub(super) fn texture_bits(textures: [Option<bool>; 4], has_tangents: bool) -> u32 {
    let mut bits = 0;
    for (slot, texture) in textures.iter().enumerate() {
        bits |= match texture {
            Some(premultiplied) => (1 | (u32::from(*premultiplied) << 1)) << (2 * slot),
            None => 0,
        };
    }
    if textures[3].is_some() && has_tangents {
        bits |= 256;
    }
    bits
}

/// `draw`'s `DrawU` uniform (the WGSL struct in `MESH_SRC`) before its padding to
/// [`DRAW_BYTES`]: its model matrix and material, then `flags` (surface, texture bits, palette
/// offset, skinned) and `morph_info` (morphed, vertex count, palette joint count, first offset).
pub(super) fn draw_uniform(
    draw: &crate::host::gui::mesh::Draw,
    strand_share: f32,
    flags: [u32; 4],
    morph_info: [u32; 4],
    deform: [u32; 4],
    loose: [f32; 4],
    carry: Option<(u32, u32)>,
) -> Vec<u8> {
    let material = &draw.material;
    let mut floats = Vec::with_capacity(32);
    floats.extend_from_slice(&draw.model);
    floats.extend_from_slice(&material.color);
    // `DrawU::skin`: what turns the mesh's curvature into the skin table's, then the `:coat`'s
    // strength and roughness (ADR-795; 0: none)
    let [coat_strength, coat_roughness] = material.coat.unwrap_or([0.0, 0.0]);
    // … and the detail tile's repeats a unit of surface (ADR-865: 1 / `:detail-size`; 0: its
    // repeats across the UV square, `DrawU::detail`)
    floats.extend_from_slice(&[
        material.scatter_scale(),
        coat_strength,
        coat_roughness,
        material.detail_size.map_or(0.0, |size| 1.0 / size),
    ]);
    // (the third: a `:fibres` surface's `:density`, how much of its baked hair count dims its light;
    // any other surface's `:see-through`, ADR-842: no surface has both)
    floats.extend_from_slice(&[
        material.roughness,
        material.specular,
        if material.fibres {
            material.fibre_density
        } else {
            see_through_share(material)
        },
        material.cutoff,
    ]);
    let lobes = material.lobes();
    floats.extend_from_slice(&[lobes[0], lobes[1], lobes[2], material.f0()]);
    let mut bytes = floats_bytes(&floats);
    bytes.extend(words_bytes(&flags));
    bytes.extend(words_bytes(&morph_info));
    // a `:strands` surface's width at the root and the tip, and a hair surface's two
    // highlights' shifts (`DrawU::strand`, ADR-799); a standard, cutout or blended surface's
    // cloth sheen there instead, its colour and roughness (ADR-836: no surface reads both; zeros,
    // none)
    bytes.extend(floats_bytes(&match material.surface {
        Surface::Standard | Surface::Cutout | Surface::Blend => {
            material.sheen_cloth.unwrap_or([0.0; 4])
        }
        _ => [
            // (as wide as the strands each drawn one stands for, ADR-881)
            material.strand_width[0] / strand_share,
            material.strand_width[1] / strand_share,
            material.hair_shift[0],
            material.hair_shift[1],
        ],
    }));
    // `DrawU::detail`: the detail tile's repeats, its normal's strength, its cavity's amount
    bytes.extend(floats_bytes(&[
        material.detail_scale[0],
        material.detail_scale[1],
        material.detail_strength,
        material.detail_cavity,
    ]));
    // (its `eye_uv`, for a garment carried by a skin, ADR-846: the carrier's first posed vertex and
    // its vertex count as bits, and 1: a garment is never an eye)
    let mut eye = eye_floats(material);
    if let Some((start, count)) = carry {
        eye[24] = f32::from_bits(start);
        eye[25] = f32::from_bits(count);
        eye[26] = 1.0;
    }
    bytes.extend(floats_bytes(&eye));
    // `DrawU::sheen`: a hair surface's second highlight's colour; any other surface's
    // `:surroundings` (ADR-831: no surface reads both); the fourth float 1 when given, and
    // over 1 by the surroundings' `:cavity` (ADR-875)
    let (sheen, cavity) = match material.surface {
        Surface::Hair | Surface::Strands => (material.sheen, 0.0),
        _ => (material.surroundings, material.cavity),
    };
    let sheen = sheen.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0 + cavity]);
    bytes.extend(floats_bytes(&sheen));
    // `DrawU::deform`: pressed by the scene's contacts, its first posed vertex, whether it has a
    // softness, its vertex count (ADR-805)
    bytes.extend(words_bytes(&deform));
    // `DrawU::loose`: its flesh lagging its bones, the amount (0 none), its lagging palette's
    // offset and joint count (ADR-812); then the bits of where it starts in the scene ring's
    // per-vertex tables (ADR-852 amended)
    bytes.extend(floats_bytes(&loose));
    // `DrawU::clamp_info` and `clamps`: the planes its strands keep to (ADR-813)
    // (none on an `:eye`: its pupils ride in the planes' place, ADR-835)
    // (none on a stretched knit either: its cover and layers ride there, ADR-840)
    let knit = material.stretch_from_uv2 && material.knit_cover > 0.0;
    let planes = if material.eye_optics().is_some() || knit {
        &[]
    } else {
        &material.clamp_planes[..material
            .clamp_planes
            .len()
            .min(crate::host::gui::mesh::MAX_CLAMP_PLANES)]
    };
    // (and the UV set its `:wrinkles` read by, ADR-817)
    let wrinkle_uv = material
        .wrinkles
        .as_ref()
        .map_or(0.0, |wrinkles| wrinkles.uv as f32);
    // (and for a `:fibres` draw, how many of its strands the shadow pass stands each one it draws
    // for: `FIBRE_SHADOW_SHARE`, ADR-813)
    // (a `:strand-lod` draw's strands already stand for 1 / `strand_share` each, ADR-881: the shadow's
    // eighth of all of them is then `FIBRE_SHADOW_SHARE × strand_share` of theirs: under one where the
    // camera draws fewer than an eighth, so the shadow's strands stay eight times their own width)
    let shadow_share = if material.fibres {
        FIBRE_SHADOW_SHARE as f32 * strand_share
    } else {
        1.0
    };
    // (and the share of the light a `:fibres` strand blocks: its shadow fragments kept so often)
    let shadow_keep = if material.fibres {
        material.fibre_shadow_keep
    } else {
        1.0
    };
    // (and whether its strands are kept out of the scene's `:keep-off` capsules, ADR-890 as
    // amended: 8 more than its planes, which are four at the most)
    let keeps_off = if material.keep_off { 8.0 } else { 0.0 };
    bytes.extend(floats_bytes(&[
        planes.len() as f32 + keeps_off,
        wrinkle_uv,
        shadow_share,
        shadow_keep,
    ]));
    // the planes, or on an `:eye` its pupils (ADR-835: no eye has planes, no strand has pupils)
    let mut clamps = [0.0f32; crate::host::gui::mesh::MAX_CLAMP_PLANES * 4];
    if material.eye_optics().is_some() {
        clamps = pupil_floats(material);
    } else if knit {
        clamps[0] = material.knit_cover;
        clamps[1] = material.knit_layers;
        // (and how far off her it still lets her skin through, ADR-842)
        clamps[2] = material.knit_contact;
    }
    for (slot, plane) in planes.iter().enumerate() {
        clamps[slot * 4..slot * 4 + 4].copy_from_slice(plane);
    }
    bytes.extend(floats_bytes(&clamps));
    // `DrawU::wrinkles`: its eight wrinkle zones' weights (ADR-817), zero without
    bytes.extend(floats_bytes(
        &material
            .wrinkles
            .as_ref()
            .map_or([0.0; 8], |wrinkles| wrinkles.weights),
    ));
    // `DrawU::fibre_look` and `fibre_cut`: a `:fibres` surface's look (ADR-825)
    bytes.extend(floats_bytes(&material.fibre_look));
    bytes.extend(floats_bytes(&material.fibre_cut));
    // `DrawU::flush` and `flush_tint`: a skin's flush (ADR-876): its four zones' weights; what a
    // full flush leaves of its colour, then 1 + the UV set its map is read by (0: no flush)
    match material.flush.as_ref() {
        Some(flush) if material.surface == Surface::Skin => {
            bytes.extend(floats_bytes(&flush.weights));
            bytes.extend(floats_bytes(&[
                flush.color[0],
                flush.color[1],
                flush.color[2],
                1.0 + flush.uv as f32,
            ]));
        }
        _ => bytes.extend(floats_bytes(&[0.0f32; 8])),
    }
    // `DrawU::fibre_dye`: a `:fibres` surface's dye colour, w 1 when it has one (ADR-880)
    match material.dye_color {
        Some(colour) if material.fibres => {
            bytes.extend(floats_bytes(&[colour[0], colour[1], colour[2], 1.0]));
        }
        _ => bytes.extend(floats_bytes(&[0.0f32; 4])),
    }
    // `DrawU::fibre_scatter`: a `:fibres` surface's `:back-scatter` (ADR-882)
    let back_scatter = if material.fibres {
        material.back_scatter
    } else {
        0.0
    };
    bytes.extend(floats_bytes(&[back_scatter, 0.0, 0.0, 0.0]));
    // `DrawU::previous_model` and `previous` (ADR-884): zeros here, its scene keeping no motion;
    // `render` writes them over for a scene with `:temporal` (`temporal::draw_motion_bytes`)
    debug_assert_eq!(bytes.len(), super::temporal::DRAW_MOTION_AT);
    bytes.extend([0u8; 80]);
    bytes
}

/// A material's pupils as `DrawU::clamps` holds them on an `:eye` (ADR-835), zeros for any other
/// surface: `clamps[0]` and `[1]` an eye's scale, its offset across and up, the ruff's width;
/// `clamps[2]` and `[3]` an eye's two waves, each its turns plus its phase's share of a turn, then
/// its depth.
fn pupil_floats(material: &crate::host::gui::mesh::Material) -> [f32; 16] {
    let mut floats = [0.0f32; 16];
    let Some(eye) = material.eye_optics() else {
        return floats;
    };
    for (slot, at) in eye.eyes.iter().take(MAX_EYES).enumerate() {
        floats[slot * 4..slot * 4 + 4].copy_from_slice(&[
            at.pupil_scale,
            at.pupil_offset[0],
            at.pupil_offset[1],
            eye.pupil_ruff,
        ]);
        for (wave, [turns, depth, phase]) in at.pupil_waves.iter().take(2).enumerate() {
            let share = (phase / std::f32::consts::TAU).rem_euclid(1.0);
            floats[8 + slot * 4 + wave * 2] = turns + share.min(0.999);
            floats[8 + slot * 4 + wave * 2 + 1] = *depth;
        }
    }
    floats
}

/// A material's `:eye` as `DrawU` holds it (ADR-796), all zeros for any surface but `:eye`:
/// `eye_centres` (each eye's centre at rest; the first's fourth float how many eyes there
/// are), `eye_axes`, `eye_up` (and the refractive index), `eye_shape` (the eyeball's, iris's
/// and cornea's radius, the iris's depth), `eye_uv` (each eye's iris in the texture) and
/// `eye_iris` (the iris's radius in the texture, the pupil's share of it, the bowl's slope).
fn eye_floats(material: &crate::host::gui::mesh::Material) -> [f32; 32] {
    let mut floats = [0.0f32; 32];
    let Some(eye) = material.eye_optics() else {
        return floats;
    };
    for (slot, at) in eye.eyes.iter().take(MAX_EYES).enumerate() {
        floats[slot * 4..slot * 4 + 3].copy_from_slice(&at.centre);
        floats[8 + slot * 4..8 + slot * 4 + 3].copy_from_slice(&at.axis);
        floats[24 + slot * 2..24 + slot * 2 + 2].copy_from_slice(&at.iris_uv);
    }
    floats[3] = eye.eyes.len().min(MAX_EYES) as f32;
    floats[16..19].copy_from_slice(&eye.up);
    floats[19] = eye.ior;
    floats[20..24].copy_from_slice(&[
        eye.radius,
        eye.iris_radius,
        eye.cornea_radius,
        eye.iris_depth,
    ]);
    floats[28] = eye.iris_uv_radius;
    floats[29] = eye.pupil;
    floats[30] = eye.concavity;
    // the limbal ring (`eye_iris.w`, `eye_axes[1].w`: two spare floats)
    floats[31] = eye.limbus;
    floats[15] = eye.limbus_width;
    floats
}

/// How much of what is drawn behind a draw shows through it (`:see-through`, ADR-842): 0 on a
/// blended, hair or `:fibres` surface, which have their own coverage.
fn see_through_share(material: &crate::host::gui::mesh::Material) -> f32 {
    match material.surface {
        Surface::Blend | Surface::Hair | Surface::Strands => 0.0,
        _ if material.fibres => 0.0,
        _ => material.see_through,
    }
}

/// What a contact step runs over (ADR-852, ADR-951): each vertex of each pressed draw, each point of
/// the scene's ring, or each point of its Delta Mush cage.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Vertices,
    Points,
    CagePoints,
}

/// One draw of a scene as the passes issue it.
struct DrawPlan {
    /// Its `DrawU`'s slot in the frame's draw buffer.
    at: usize,
    mesh: u32,
    double_sided: bool,
    blended: bool,
    /// A `:distant` draw (ADR-856): drawn by `ColourPipelines::distant` (ADR-939).
    distant: bool,
    casts: bool,
    /// drawn into the camera's casters-only view too (ADR-837)
    contact_caster: bool,
    /// How it is shaded: what a draw's GPU time is told by (ADR-801).
    surface: Surface,
    /// Pressed by the scene's contacts (ADR-805): its vertices posed and deformed by the compute
    /// passes, read from the scene's posed buffer.
    pressed: bool,
    /// A strand draw whose points `cs_strand_kept` keeps off the scene's capsules and lays against
    /// its planes once a frame, into the scene's posed buffer (ADR-921).
    kept_strands: bool,
    /// How many of a kept strand draw's vertices `cs_strand_kept` keeps this frame: those its
    /// passes reach (`kept_strand_reach`, ADR-921).
    kept_vertices: u32,
    /// A `:fibres` draw (ADR-813): drawn by the fibre passes after the colour pass, not in it.
    fibres: bool,
    /// A see-through draw (ADR-842): drawn after the colour pass is split, opaque, mixed toward
    /// what the first part drew at its pixel.
    see_through: bool,
    /// A garment (ADR-839): never in what shows through a see-through draw (ADR-842).
    garment: bool,
    /// Where a pressed draw's vertices start in the scene's posed buffer and its palette's start:
    /// its place in the scene's ring and its weld group (ADR-852).
    posed_start: u32,
    /// Where a pressed draw with a ring starts in the scene ring's per-vertex tables, which hold
    /// the ringed draws' vertices alone (ADR-852 amended: `RingMember::table_start`); `None` for any
    /// other draw. Also in its uniform, `DrawU::loose`'s fourth word.
    ring_start: Option<u32>,
    palette: u32,
    /// Its palette's index in the scene's `:palettes`, when it has one: whether a cord writes it
    /// (ADR-955).
    palette_index: Option<usize>,
    /// Its Delta Mush passes (`:mush`, ADR-951), 0 none: what its cage joins the scene's with.
    mush: u32,
    /// The share of a `:fibres` draw's strands the camera's fibre passes draw (ADR-881: 1 unless
    /// `:strand-lod` finds them thin on screen), its leading triangles.
    strand_share: f32,
    /// Whether the camera's fibre passes draw a `:fibres` draw's strands as curves through their
    /// points (`mesh::strand_curved`, ADR-931): where a segment of them is long on screen.
    strand_curved: bool,
    /// A casting draw's world bounds this frame (`caster_bounds`): the shadow views it is in
    /// (`seen_by`) are the only ones it is drawn into, its depth and, a `:fibres`
    /// draw's, its opacity maps (ADR-827). `None`: not known, drawn into every view.
    bounds: Option<Bounds>,
}

/// How far a pressed draw's vertices may stand from where its bones and morphs put them: the
/// contact passes press them in and their mush (ADR-951) smooths them, by centimetres at the
/// most. The box a shadow view culls such a draw by is grown by this each way.
const PRESSED_MARGIN: f32 = 0.05;

/// A casting draw's world box this frame, for culling it from the shadow views it is not in
/// (`seen_by`): [`draw_bounds`] under its own palette, and under the palette its soft flesh lags
/// by (`:loose`, its vertices between the two), grown by [`PRESSED_MARGIN`] when it is pressed. (A
/// `:fibres` draw's is grown by its strands' width where it is read, `seen_by`'s margin.)
fn caster_bounds(scene: &Scene, draw: &Draw, bounds: &MeshBounds) -> Option<Bounds> {
    let own = draw_bounds(scene, draw, bounds)?;
    let lagged = match &draw.loose {
        Some(loose) => {
            let lagging = Draw {
                palette: Some(loose.palette),
                ..draw.clone()
            };
            union(Some(own), Some(draw_bounds(scene, &lagging, bounds)?))?
        }
        None => own,
    };
    let margin = if draw.material.deform && !draw.material.fibres {
        PRESSED_MARGIN
    } else {
        0.0
    };
    Some([
        lagged[0].map(|low| low - margin),
        lagged[1].map(|high| high + margin),
    ])
}

/// Whether a world box (grown by `margin` each way, for strands drawn wider than their centres)
/// may be in the view `view_proj` looks through: not when all eight corners lie beyond one of its
/// clip planes (ADR-827: a cube light's faces mostly never see her hair).
fn seen_by(view_proj: &[f32; 16], bounds: Bounds, margin: f32) -> bool {
    let corners: Vec<[f32; 4]> = box_corners(bounds, margin)
        .into_iter()
        .map(|corner| transform(view_proj, corner, 1.0))
        .collect();
    let beyond = |plane: fn(&[f32; 4]) -> bool| corners.iter().all(plane);
    !(beyond(|clip| clip[0] < -clip[3])
        || beyond(|clip| clip[0] > clip[3])
        || beyond(|clip| clip[1] < -clip[3])
        || beyond(|clip| clip[1] > clip[3])
        || beyond(|clip| clip[2] < 0.0)
        || beyond(|clip| clip[2] > clip[3]))
}

/// How wide a world box is on a picture of `width` × `height` pixels seen through `view_proj`:
/// the widest extent of its corners in front of the eye, across or down (ADR-958: a far
/// woman's hair has a smaller box). A box reaching behind the eye is as wide as the picture.
fn pixels_across(view_proj: &[f32; 16], bounds: Bounds, width: u32, height: u32) -> f32 {
    let mut low = [f32::MAX; 2];
    let mut high = [f32::MIN; 2];
    for corner in box_corners(bounds, 0.0) {
        let clip = transform(view_proj, corner, 1.0);
        if clip[3] <= 1e-4 {
            return width.max(height) as f32;
        }
        for axis in 0..2 {
            let placed = clip[axis] / clip[3];
            low[axis] = low[axis].min(placed);
            high[axis] = high[axis].max(placed);
        }
    }
    ((high[0] - low[0]) * 0.5 * width as f32).max((high[1] - low[1]) * 0.5 * height as f32)
}

/// The eight corners of a world box grown by `margin` each way.
fn box_corners(bounds: Bounds, margin: f32) -> [[f32; 3]; 8] {
    std::array::from_fn(|corner| {
        std::array::from_fn(|axis| {
            if corner >> axis & 1 == 0 {
                bounds[0][axis] - margin
            } else {
                bounds[1][axis] + margin
            }
        })
    })
}

/// The part of a shadow view its hair's opacity maps are drawn over (ADR-983): how many times finer
/// than the whole view (one scale both ways, its texels square), then the shift, in clip units, so
/// a point at `(x, y)` of the view's clip plane lies at `(x, y) × scale + shift` of the maps'. Her
/// hair's world box projected, with room for the widest penumbra search round it. The scale by
/// steps of a quarter of an octave and the shift by whole texels, so her hair's box breathing with her
/// sway does not slide the maps' texels under her shadow. `[1, 0, 0, 0]`, the whole view, without
/// hair, where the box passes behind a perspective view's eye, or fills the view.
fn hair_fit(view_proj: &[f32; 16], hair: Option<Bounds>) -> [f32; 4] {
    let whole = [1.0, 0.0, 0.0, 0.0];
    let Some(bounds) = hair else {
        return whole;
    };
    let mut low = [f32::MAX; 2];
    let mut high = [f32::MIN; 2];
    for corner in box_corners(bounds, 0.05) {
        let clip = transform(view_proj, corner, 1.0);
        if clip[3] <= 1e-6 {
            return whole;
        }
        for axis in 0..2 {
            let place = (clip[axis] / clip[3]).clamp(-1.0, 1.0);
            low[axis] = low[axis].min(place);
            high[axis] = high[axis].max(place);
        }
    }
    let extent = (high[0] - low[0]).max(high[1] - low[1]);
    if extent.is_nan() || extent <= 1e-4 {
        return whole;
    }
    let side = HAIR_OPACITY_SIDE as f32;
    let room = 2.0 * (1.0 - 2.0 * 17.0 / side);
    let scale = ((room / extent).log2() * 4.0).floor() / 4.0;
    if scale <= 0.0 {
        return whole;
    }
    let scale = scale.exp2();
    let texel = 2.0 / side;
    let shift = |axis: usize| {
        let middle = (low[axis] + high[axis]) * 0.5;
        (-middle * scale / texel).round() * texel
    };
    [scale, shift(0), shift(1), 0.0]
}

/// Where a scene's casting hair can be in a shadow view's opacity maps (ADR-827): its world box
/// projected, in their texels (left, top, right, bottom), grown by the widest penumbra search
/// (16 texels, and one for the bilinear read); `[1, 1, 0, 0]`, nothing, without hair in the view.
/// A receiver outside it reads no hair without a texel loaded.
fn hair_rect(view_proj: &[f32; 16], hair: Option<Bounds>) -> [f32; 4] {
    let nothing = [1.0, 1.0, 0.0, 0.0];
    let side = HAIR_OPACITY_SIDE as f32;
    let Some(bounds) = hair else {
        return nothing;
    };
    if !seen_by(view_proj, bounds, 0.05) {
        return nothing;
    }
    let fit = hair_fit(view_proj, hair);
    let mut rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for corner in box_corners(bounds, 0.05) {
        let clip = transform(view_proj, corner, 1.0);
        // (a corner behind a perspective view's eye: the whole map)
        if clip[3] <= 1e-6 {
            return [0.0, 0.0, side, side];
        }
        let x = ((clip[0] / clip[3] * fit[0] + fit[1]) * 0.5 + 0.5) * side;
        let y = (0.5 - (clip[1] / clip[3] * fit[0] + fit[2]) * 0.5) * side;
        rect = [
            rect[0].min(x),
            rect[1].min(y),
            rect[2].max(x),
            rect[3].max(y),
        ];
    }
    let grow = 17.0;
    [
        (rect[0] - grow).max(0.0),
        (rect[1] - grow).max(0.0),
        (rect[2] + grow).min(side),
        (rect[3] + grow).min(side),
    ]
}

/// `scene`'s `SceneU` uniform (the WGSL struct in `MESH_SRC`), padded to [`SCENE_BYTES`].
#[allow(clippy::too_many_arguments)]
fn scene_uniform(
    scene: &Scene,
    shadows: &ShadowPlan,
    emitters: &EmitterPlan,
    hair: Option<Bounds>,
    thinning: &[f32],
    round: u32,
    motion: Option<&super::temporal::SceneMotion>,
    reflected: Option<super::ssr::History>,
    fog: Option<&super::fog::FogGrid>,
) -> Vec<u8> {
    let mut bytes = words_bytes(&scene_words(
        scene, shadows, emitters, hair, thinning, round, motion, reflected, fog,
    ));
    bytes.resize(SCENE_BYTES as usize, 0);
    bytes
}

/// A scene with nothing in it, for the tests to fill what they need.
#[cfg(test)]
pub(super) fn bare_scene() -> Scene {
    Scene {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
        view_proj: [0.0; 16],
        eye: [0.0; 3],
        lights: Vec::new(),
        ambient_sh: None,
        probes: None,
        environment: None,
        exposure: 1.0,
        tone: crate::host::gui::mesh::Tone::AcesLuminance,
        physical_camera: None,
        auto_exposure: None,
        film_grain: None,
        chromatic_aberration: None,
        vignette: None,
        lens_flare: None,
        local_exposure: None,
        bloom: None,
        finish: None,
        show: 0,
        accumulate: 1,
        cut: false,
        subsurface: false,
        temporal: false,
        temporal_scale: 1.0,
        skin_shadows: crate::host::gui::mesh::SkinShadows::default(),
        ambient_occlusion: None,
        gtao: None,
        contact_shadows: None,
        ssr: None,
        ssgi: None,
        fog: None,
        depth_of_field: None,
        motion_blur: None,
        keep_off: Vec::new(),
        emitters: Vec::new(),
        background: [0.0; 4],
        palettes: Vec::new(),
        contacts: Vec::new(),
        contact_drags: Vec::new(),
        contact_skips: Vec::new(),
        contact_garments: Vec::new(),
        contact_onlys: Vec::new(),
        contact_withins: Vec::new(),
        contact_owners: Vec::new(),
        contact_squashes: Vec::new(),
        cords: Vec::new(),
        draws: Vec::new(),
    }
}

/// How many bytes [`scene_uniform`] fills before its padding (the shader's `SceneU`).
#[cfg(test)]
pub(super) fn scene_uniform_len() -> usize {
    let scene = bare_scene();
    scene_words(
        &scene,
        &shadow_plan(&scene, None),
        &emitter_plan(&scene),
        None,
        &[],
        0,
        None,
        None,
        None,
    )
    .len()
        * 4
}

/// [`scene_words`] of `scene` with no shadows, emitters or hair, round 0, with `motion` (ADR-884).
#[cfg(test)]
pub(super) fn scene_words_for_tests(
    scene: &Scene,
    motion: Option<&super::temporal::SceneMotion>,
) -> Vec<u32> {
    scene_words(
        scene,
        &shadow_plan(scene, None),
        &emitter_plan(scene),
        None,
        &[],
        0,
        motion,
        None,
        super::fog::plan(scene, None).as_ref(),
    )
}

/// The words of `scene`'s `SceneU`: its camera, its lights, its ambient and exposure, and the
/// shadow views `shadows` plans; with `motion` (`:temporal`, ADR-884) the picture moved and the
/// soft shadows' taps turned by its frame, not by a still's round, and last frame's camera; with
/// `reflected` (`:ssr`, ADR-897) what its last frame's kept light holds; with `fog` (`:fog`,
/// ADR-900) the froxel grid its colour pass reads.
#[allow(clippy::too_many_arguments)]
fn scene_words(
    scene: &Scene,
    shadows: &ShadowPlan,
    emitters: &EmitterPlan,
    hair: Option<Bounds>,
    thinning: &[f32],
    round: u32,
    motion: Option<&super::temporal::SceneMotion>,
    reflected: Option<super::ssr::History>,
    fog: Option<&super::fog::FogGrid>,
) -> Vec<u32> {
    let mut words: Vec<u32> = Vec::with_capacity(SCENE_BYTES as usize / 4);
    let floats = |words: &mut Vec<u32>, values: &[f32]| {
        words.extend(values.iter().map(|value| value.to_bits()));
    };
    // (a still's round k moves the picture by part of a pixel and turns the soft shadows' taps,
    // ADR-869: neither at k 0)
    // (a temporal scene's frame moves and turns them the same way, ADR-884)
    let (step, turn) =
        motion.map_or_else(|| still_round(round), |motion| (motion.step, motion.turn));
    let (width, height) = scene.pixel_size();
    floats(
        &mut words,
        &jittered(&scene.view_proj, step, (width as f32, height as f32)),
    );
    floats(&mut words, &[scene.eye[0], scene.eye[1], scene.eye[2], 1.0]);
    for index in 0..MAX_LIGHTS {
        match scene.lights.get(index) {
            Some(light) => {
                let position = light.position;
                let direction = light.direction;
                let color = light.color;
                floats(
                    &mut words,
                    &[position[0], position[1], position[2], light.range],
                );
                // a soft shadow's light size, and its softness in metres (the shader's
                // `shadow_softness` turns it into texels where the receiver stands, as
                // `mesh::shadow_softness` does; 0 and no size: the 3×3 filter)
                floats(
                    &mut words,
                    &[direction[0], direction[1], direction[2], light.size],
                );
                let softness = light.shadow.as_ref().map_or(0.0, |shadow| shadow.softness);
                floats(&mut words, &[color[0], color[1], color[2], softness]);
                let (bias, normal_bias) = light
                    .shadow
                    .as_ref()
                    .map_or((0.0, 0.0), |shadow| (shadow.bias, shadow.normal_bias));
                floats(
                    &mut words,
                    &[light.cone[0].cos(), light.cone[1].cos(), bias, normal_bias],
                );
                let kind = match light.kind {
                    LightKind::Directional => 0,
                    LightKind::Point => 1,
                    LightKind::Spot => 2,
                };
                let (first, count) = shadows.lights[index];
                // shaped: glossy surfaces show its shape, not a Blinn-Phong highlight (ADR-795)
                words.extend_from_slice(&[kind, first, count, u32::from(emitters.shaped[index])]);
            }
            None => words.extend_from_slice(&[0; 20]),
        }
    }
    floats(
        &mut words,
        &[
            scene.light_exposure(),
            scene.lights.len().min(MAX_LIGHTS) as f32,
            // the camera's view beneath the cloth (ADR-842), one past its index, 0 none (spare
            // from ADR-800 until then)
            shadows.beneath.map_or(0.0, |view| (view + 1) as f32),
            f32::from(u8::from(scene.ambient_sh.is_some())),
        ],
    );
    for index in 0..9 {
        let coefficient = scene
            .ambient_sh
            .map_or([0.0; 3], |coefficients| coefficients[index]);
        floats(
            &mut words,
            &[coefficient[0], coefficient[1], coefficient[2], 0.0],
        );
    }
    for index in 0..MAX_SHADOW_VIEWS {
        match shadows.views.get(index) {
            Some(view) => {
                floats(&mut words, &view.view_proj);
                floats(
                    &mut words,
                    &[
                        view.texel,
                        view.resolution as f32,
                        view.depth_range[0],
                        view.depth_range[1],
                    ],
                );
                // where its map is kept (ADR-800): its array's side, the array, its layer; and
                // whether it is a perspective view (1), for the hair's opacity maps (ADR-827)
                floats(
                    &mut words,
                    &[
                        view.map.side.max(1) as f32,
                        view.map.array as f32,
                        view.map.layer as f32,
                        if view.perspective { 1.0 } else { 0.0 },
                    ],
                );
                // where its hair can be in its opacity maps (ADR-827)
                floats(&mut words, &hair_rect(&view.view_proj, hair));
                // and the part of the view those maps are drawn over (ADR-983)
                floats(&mut words, &hair_fit(&view.view_proj, hair));
            }
            None => words.extend_from_slice(&[0; 32]),
        }
    }
    // the ambient occlusion: its radius (0: none), strength, and view (one past its index, 0:
    // none)
    let (radius, strength) = match (scene.ambient_occlusion, shadows.occlusion) {
        (Some(settings), Some(_)) => (settings.radius, settings.strength),
        _ => (0.0, 0.0),
    };
    floats(
        &mut words,
        &[
            radius,
            strength,
            shadows.occlusion.map_or(0.0, |view| (view + 1) as f32),
            // the casters' view (ADR-837), one past its index, 0 none
            shadows.casters.map_or(0.0, |view| (view + 1) as f32),
        ],
    );
    // the picture's size in pixels, for a strand's pixel width (the shader's `strand_vertex`)
    // … and how many emitters follow
    let (width, height) = scene.pixel_size();
    floats(
        &mut words,
        &[
            width as f32,
            height as f32,
            emitters.emitters.len().min(MAX_EMITTERS) as f32,
            // the term drawn alone (`:show`), 0 the picture
            scene.show as f32,
        ],
    );
    // the shapes glossy surfaces show (`mesh::PlannedEmitter`, the shader's `Emitter`)
    for index in 0..MAX_EMITTERS {
        match emitters.emitters.get(index) {
            Some(emitter) => {
                let [centre, facing, right, radiance] = [
                    emitter.centre,
                    emitter.facing,
                    emitter.right,
                    emitter.radiance,
                ];
                floats(
                    &mut words,
                    &[centre[0], centre[1], centre[2], emitter.shape.code() as f32],
                );
                floats(
                    &mut words,
                    &[
                        facing[0],
                        facing[1],
                        facing[2],
                        emitter.light.map_or(0.0, |light| (light + 1) as f32),
                    ],
                );
                floats(&mut words, &[right[0], right[1], right[2], emitter.half[0]]);
                floats(
                    &mut words,
                    &[radiance[0], radiance[1], radiance[2], emitter.half[1]],
                );
            }
            None => words.extend_from_slice(&[0; 16]),
        }
    }
    // the bounced light's probe grid (ADR-861): probe (0 0 0)'s place and the normal bias, the
    // spacing and 1 (there are probes), the counts, the reach's two corners; all 0 without
    match &scene.probes {
        Some(probes) => {
            let (origin, spacing, reach) = (probes.origin, probes.spacing, probes.reach);
            floats(&mut words, &[origin[0], origin[1], origin[2], probes.bias]);
            floats(&mut words, &[spacing[0], spacing[1], spacing[2], 1.0]);
            // (and whether a next grid follows, and how far toward it: ADR-862)
            words.extend_from_slice(&[
                probes.counts[0],
                probes.counts[1],
                probes.counts[2],
                u32::from(probes.next.is_some()),
            ]);
            floats(&mut words, &[reach[0], reach[1], reach[2], probes.mix]);
            // (and whether its distance moments follow, ADR-950)
            floats(
                &mut words,
                &[
                    reach[3],
                    reach[4],
                    reach[5],
                    if probes.moments.is_some() { 1.0 } else { 0.0 },
                ],
            );
        }
        None => words.extend_from_slice(&[0; 20]),
    }
    // a still's round (ADR-869): k, and the turn it gives the soft shadows' taps
    // (and whether its skin's light scatters across the screen, ADR-870; the curve the picture is
    // shown by, ADR-917, which `untone` inverts)
    words.extend_from_slice(&[
        round,
        turn.to_bits(),
        u32::from(scene.subsurface),
        scene.tone.number(),
    ]);
    // the ground-truth occlusion and the contact shadows (ADR-885), each only with the camera's
    // depth view they read: `:gtao`'s strength (0: none); how far the contact marches look
    // (`:contact-shadows`' reach, else `:ambient-occlusion`'s 3 cm as before, else 0: none); and
    // whether a skin's march reads the whole of that view (`:contact-shadows` with `:subsurface`)
    let camera_depth = shadows.occlusion.is_some();
    let strength = scene
        .gtao
        .filter(|_| camera_depth)
        .map_or(0.0, |gtao| gtao.strength);
    let reach = match (camera_depth, scene.contact_shadows, scene.ambient_occlusion) {
        (false, _, _) => 0.0,
        (true, Some(contact), _) => contact.reach,
        (true, None, Some(_)) => crate::host::gui::mesh::CONTACT_REACH,
        (true, None, None) => 0.0,
    };
    let skin_whole_view = camera_depth && scene.contact_shadows.is_some() && scene.subsurface;
    floats(
        &mut words,
        &[
            strength,
            reach,
            f32::from(u8::from(skin_whole_view)),
            // a skin's soft-shadow taps, negative when its terminator's shadow is its own lookup
            // and not lifted from the point's (ADR-930)
            if scene.skin_shadows.lifted {
                scene.skin_shadows.taps as f32
            } else {
                -(scene.skin_shadows.taps as f32)
            },
        ],
    );
    // last frame's camera, unjittered, and its eye; this frame's jitter in pixels down, and 1: the
    // scene keeps its motion (ADR-884); zeros without `:temporal`
    match motion {
        Some(motion) => {
            floats(&mut words, &motion.previous_view_proj);
            let eye = motion.previous_eye;
            floats(&mut words, &[eye[0], eye[1], eye[2], 1.0]);
            let shift = motion.shift();
            // (w: the mip levels its textures are read finer by, drawn smaller, ADR-901)
            floats(&mut words, &[shift[0], shift[1], 1.0, motion.texture_bias]);
        }
        None => words.extend_from_slice(&[0; 24]),
    }
    // `SceneU::keep_off_count` and `keep_off` (ADR-890): the capsules its strands are kept out of
    let capsules = &scene.keep_off[..scene.keep_off.len().min(KEEP_OFF_MOST)];
    // (y: what its soft shadows' mask is for, ADR-957)
    words.extend_from_slice(&[
        capsules.len() as u32,
        super::shadow_mask::wanted(scene, shadows),
        0,
        0,
    ]);
    for capsule in capsules {
        floats(
            &mut words,
            &[capsule[0], capsule[1], capsule[2], capsule[6]],
        );
        floats(&mut words, &[capsule[3], capsule[4], capsule[5], 0.0]);
    }
    words.resize(words.len() + (KEEP_OFF_MOST - capsules.len()) * 8, 0);
    // `SceneU::environment` and `environment_size` (ADR-892): its intensity, the cosine and sine
    // of its turn, 1; its map's size. Zeros without one
    match &scene.environment {
        Some(environment) => {
            let (sine, cosine) = environment.rotation.sin_cos();
            floats(&mut words, &[environment.intensity, cosine, sine, 1.0]);
            words.extend_from_slice(&[environment.width, environment.height, 0, 0]);
        }
        None => words.extend_from_slice(&[0; 8]),
    }
    // `SceneU::environment_unproject` and `environment_backdrop` (ADR-893): the camera's inverse,
    // jittered as its `view_proj` is, the roughness and 1, when the environment is drawn where
    // nothing is. Zeros when it is not
    let unproject = scene
        .environment
        .as_ref()
        .and_then(|environment| environment.background)
        .and_then(|roughness| {
            let camera = jittered(&scene.view_proj, step, (width as f32, height as f32));
            Some((super::subsurface::inverse(&camera)?, roughness))
        });
    match unproject {
        Some((inverse, roughness)) => {
            floats(&mut words, &inverse);
            floats(&mut words, &[roughness, 1.0, 0.0, 0.0]);
        }
        None => words.extend_from_slice(&[0; 20]),
    }
    // `SceneU::ssr_previous`, `ssr` and `ssr_size` (ADR-897): the camera the kept light was drawn
    // through, the cutoff, reach and steps and whether it holds a frame, its size and levels;
    // only with the camera's depth view the march reads. Zeros without `:ssr`
    words.extend(super::ssr::scene_words(
        scene.ssr,
        shadows.occlusion.is_some(),
        reflected,
    ));
    // `SceneU::ssgi` (ADR-898): the strength, and whether its grid is gathered this frame (only
    // with the camera's depth view and a last frame's light kept). Zeros without `:ssgi`
    words.extend(super::ssgi::scene_words(
        scene.ssgi,
        shadows.occlusion.is_some(),
        reflected.is_some(),
    ));
    // `SceneU::fog_forward`, `fog_grid` and `fog_depths` (ADR-900): the grid the colour pass
    // reads its fog from. Zeros without `:fog`
    words.extend(super::fog::scene_words(fog));
    // `SceneU::hair_thin` (ADR-963): how many times fewer of a `:fibres` hair's strands each
    // shadow view draws into its opacity maps than `FIBRE_SHADOW_SHARE`'s share, each as many
    // times wider; 1 for a view not given
    let thin: Vec<f32> = (0..MAX_SHADOW_VIEWS)
        .map(|view| thinning.get(view).copied().unwrap_or(1.0))
        .collect();
    floats(&mut words, &thin);
    words
}

/// How many times fewer of a `:fibres` hair's strands a shadow view draws into its opacity maps
/// (ADR-827) than `FIBRE_SHADOW_SHARE`'s share, each as many times wider (ADR-963): the maps'
/// texel at the nearest of the casting hair's world box `hair` over the ribbon each shadow strand
/// is drawn as (`FIBRE_SHADOW_SHARE` times `root_width`, the widest casting root), held to
/// `1 ..= FIBRE_SHADOW_THINNEST`. A ribbon narrower than a texel lays its density in a texel as
/// often as its width over the texel's: fewer, wider ribbons lay the same on the mean, up to a
/// texel wide, and the strands' cost (their triangles, mostly under a texel each) falls with their
/// number. A view far from the hair (the room's lamp, the sun's cascades) has texels of a
/// centimetre against ribbons of 1.4 mm; a portrait's key, half a millimetre, is not thinned.
fn opacity_thinning(view_proj: &[f32; 16], hair: Option<Bounds>, root_width: f32) -> f32 {
    let Some(bounds) = hair else {
        return 1.0;
    };
    // (the box's nearest depth from the view: its texels' smallest there; w is linear in the
    // point, so its least is at a corner; a corner behind a perspective view's eye, none thinned)
    let nearest = box_corners(bounds, 0.0)
        .iter()
        .map(|corner| transform(view_proj, *corner, 1.0)[3])
        .fold(f32::MAX, f32::min);
    // (the projection's vertical scale, as `mesh::strand_share` reads it: for an orthographic
    // view 2 over its extent, w 1)
    let scale = (view_proj[1].powi(2) + view_proj[5].powi(2) + view_proj[9].powi(2)).sqrt();
    if nearest <= 1e-6 || !scale.is_finite() || scale <= 0.0 || root_width <= 0.0 {
        return 1.0;
    }
    let fit = hair_fit(view_proj, hair)[0];
    let texel = 2.0 * nearest / (scale * fit * HAIR_OPACITY_SIDE as f32);
    (texel / (FIBRE_SHADOW_SHARE as f32 * root_width)).clamp(1.0, FIBRE_SHADOW_THINNEST)
}

/// Round `k` of an accumulated still (ADR-869): how far the picture is moved, in pixels (each
/// axis −½ … ½: Halton's bases 2 and 3, none at k 0, so a still drawn once is the picture as
/// before), and the offset the soft shadows' per-pixel noise is read at (0 at k 0: the same taps).
pub(super) fn still_round(round: u32) -> ([f32; 2], f32) {
    if round == 0 {
        return ([0.0, 0.0], 0.0);
    }
    let halton = |mut index: u32, base: u32| {
        let (mut fraction, mut result) = (1.0f32, 0.0f32);
        while index > 0 {
            fraction /= base as f32;
            result += fraction * (index % base) as f32;
            index /= base;
        }
        result
    };
    (
        [halton(round, 2) - 0.5, halton(round, 3) - 0.5],
        // (the step Jimenez's noise is offset by a frame, wrapping every 64)
        5.588238 * (round % 64) as f32,
    )
}

/// `scene` as it is drawn in frame round `round` (ADR-901): under `:temporal {:scale s}`, in a
/// frame that resolves it over time (no accumulated still's rounds), its width and height s of its
/// picture's, rounded to whole pixels; else itself. Its camera is the picture's: the same view in
/// fewer pixels.
pub(super) fn drawn_smaller(scene: &std::sync::Arc<Scene>, round: u32) -> std::sync::Arc<Scene> {
    let resolved = scene.temporal && scene.accumulate <= 1 && round == 0;
    if !resolved || scene.temporal_scale >= 1.0 {
        return scene.clone();
    }
    let (width, height) = scene.pixel_size();
    let side = |extent: u32| (extent as f32 * scene.temporal_scale).round().max(1.0);
    let mut drawn = Scene::clone(scene);
    drawn.w = side(width);
    drawn.h = side(height);
    std::sync::Arc::new(drawn)
}

/// The scale a scene drawn as `drawn` is to its picture of `output` pixels (ADR-901): its
/// `:temporal {:scale s}` where it is drawn smaller, else 1.
pub(super) fn drawn_scale(drawn: &Scene, output: (u32, u32)) -> f32 {
    if drawn.pixel_size() == output {
        1.0
    } else {
        drawn.temporal_scale
    }
}

/// `view_proj` with its picture moved by `step` pixels of a `size` picture: clip x and y shifted
/// by that many pixels' worth of clip space times w, so every depth moves alike.
fn jittered(view_proj: &[f32; 16], step: [f32; 2], size: (f32, f32)) -> [f32; 16] {
    if step == [0.0, 0.0] {
        return *view_proj;
    }
    let shift = [
        2.0 * step[0] / size.0.max(1.0),
        2.0 * step[1] / size.1.max(1.0),
    ];
    let mut moved = *view_proj;
    // (column-major: row r of column c is at 4c + r; row 3 is w)
    for column in 0..4 {
        moved[4 * column] += shift[0] * view_proj[4 * column + 3];
        moved[4 * column + 1] += shift[1] * view_proj[4 * column + 3];
    }
    moved
}

/// A palette's joints as rotations for the shader (ADR-814, `mesh::joint_rotations`): sixteen
/// floats a joint, laid after the palette's own matrices so a joint's are at `start + joint
/// count + joint` — its unit quaternion `[x y z w]`, then its stretch's three columns, each
/// padded to four.
pub(super) fn joint_rotation_floats(palette: &[f32]) -> Vec<f32> {
    let rotations = crate::host::gui::mesh::joint_rotations(palette);
    let mut floats = Vec::with_capacity(rotations.quaternions.len() * 16);
    for (quaternion, stretch) in rotations.quaternions.iter().zip(&rotations.stretches) {
        floats.extend_from_slice(quaternion);
        for column in 0..3 {
            floats.extend_from_slice(&stretch[column * 3..column * 3 + 3]);
            floats.push(0.0);
        }
    }
    floats
}

#[cfg(test)]
mod scene_ring_tests {
    use super::*;

    /// A strip of two triangles: points 0-1 on its left edge (x = `left`), 2-3 on its right.
    fn strip(left: f32) -> MeshRing {
        let places = vec![
            [left, 0.0, 0.0],
            [left, 1.0, 0.0],
            [left + 1.0, 0.0, 0.0],
            [left + 1.0, 1.0, 0.0],
        ];
        // (triangles 0 1 2 and 1 3 2: each point's ring)
        let rings: [&[u32]; 4] = [&[1, 2], &[0, 2, 3], &[0, 1, 3], &[1, 2]];
        let mut offsets = Vec::new();
        let mut ring = Vec::new();
        for near in rings {
            offsets.push(ring.len() as u32);
            ring.extend_from_slice(near);
        }
        offsets.push(ring.len() as u32);
        MeshRing {
            welds: vec![0, 1, 2, 3],
            reps: vec![0, 1, 2, 3],
            offsets,
            ring,
            normals: vec![[0.0, 0.0, 1.0]; 4],
            places,
        }
    }

    // ADR-852: two meshes of one skin meeting at a seam (the second's left edge on the first's
    // right) are one sheet: the seam's copies are one point, reached from both sides
    #[test]
    fn a_seam_between_two_meshes_of_one_skin_is_one_point() {
        let (body, lips) = (strip(0.0), strip(1.0));
        let members = [
            RingMember {
                ring: &body,
                posed_start: 0,
                table_start: 0,
                group: (0, false),
            },
            RingMember {
                ring: &lips,
                posed_start: 4,
                table_start: 4,
                group: (0, false),
            },
        ];
        let (index, _, points) = compose_ring(&members, 8);
        assert_eq!(points, 6, "4 + 4 points less the seam's 2");
        let weld = |vertex: usize| index[2 + vertex];
        assert_eq!(weld(2), weld(4), "the seam's lower copies are one point");
        assert_eq!(weld(3), weld(5), "and its upper copies");
        // (the seam's lower point reaches both sides: the body's points 0 1 and the lips' lower right, its vertex 6)
        let point = weld(2) as usize;
        let at = 2 + 8 + points as usize;
        let span = index[at + point] as usize..index[at + point + 1] as usize;
        let ring_at = at + points as usize + 1;
        let near: Vec<u32> = index[ring_at + span.start..ring_at + span.end].to_vec();
        assert!(
            near.contains(&weld(0)) && near.contains(&weld(6)),
            "{near:?}"
        );
        // (each point's first vertex is a place in the scene's posed buffer)
        assert_eq!(index[2 + 8 + weld(6) as usize], 6);
    }

    // a garment lying on the skin at rest, or a mesh under another palette, never welds to it
    #[test]
    fn a_garment_or_another_palette_never_welds() {
        let (body, cloth) = (strip(0.0), strip(1.0));
        for group in [(0, true), (16, false)] {
            let members = [
                RingMember {
                    ring: &body,
                    posed_start: 0,
                    table_start: 0,
                    group: (0, false),
                },
                RingMember {
                    ring: &cloth,
                    posed_start: 4,
                    table_start: 4,
                    group,
                },
            ];
            let (index, _, points) = compose_ring(&members, 8);
            assert_eq!(points, 8, "{group:?}");
            assert_ne!(index[2 + 2], index[2 + 4], "{group:?}");
        }
    }

    // a draw without rings takes no room in the ring's tables, however much of the posed buffer it
    // holds (ADR-852 amended: a strand draw's kept points before a body), and one mesh alone is its
    // own ring
    #[test]
    fn a_draw_without_rings_takes_no_room_and_one_mesh_is_its_own_ring() {
        let body = strip(0.0);
        // (her body after a million posed places of another woman's kept strand points)
        let members = [RingMember {
            ring: &body,
            posed_start: 1_000_000,
            table_start: 0,
            group: (0, false),
        }];
        let (index, data, points) = compose_ring(&members, 4);
        assert_eq!(points, 4);
        assert_eq!(index[..2], [4, 4], "4 points, a table of 4 vertices");
        assert_eq!(index[2..2 + 4], [0, 1, 2, 3]);
        // (each point's first vertex is still its place in the posed buffer)
        assert_eq!(
            index[2 + 4..2 + 8],
            [1_000_000, 1_000_001, 1_000_002, 1_000_003]
        );
        assert!(
            index.len() < 64,
            "the tables hold her 4 vertices, not the posed buffer's million"
        );
        assert_eq!(data.len(), 4 * 7 * 4);
        // (point 0's ring is 1 and 2, its rest centroid (0.5, 0.5): the offset across the strip)
        assert!((data[3] - 1.0).abs() < 1e-6, "mean edge length {}", data[3]);
    }

    // ADR-951: a skin of two draws shares one cage (her body's materials); another palette's draw
    // (another woman's) has a cage of its own; edges come from the edge points, rest from the base
    // points' own vertices
    #[test]
    fn a_cage_welds_one_skins_draws_and_parts_two_bodies() {
        use crate::host::gui::mesh::MushParents;
        let base = |point: u32| MushParents {
            points: [point, 0, 0, 0],
            shares: [1.0, 0.0, 0.0, 0.0],
        };
        let edge = |first: u32, second: u32| MushParents {
            points: [first, second, 0, 0],
            shares: [0.5, 0.5, 0.0, 0.0],
        };
        // (a square of base points 0 1 2 3, its sides 0-1 1-2 2-3 3-0, over two draws)
        let first = MeshCage {
            parents: vec![base(0), base(1), edge(0, 1)],
            strength: vec![1.0, 0.5, 0.75],
            own: vec![(0, [0.0, 0.0, 0.0]), (1, [1.0, 0.0, 0.0])],
            edges: vec![(0, 1)],
        };
        let second = MeshCage {
            parents: vec![base(2), base(3), edge(1, 2), edge(2, 3), edge(3, 0)],
            strength: vec![1.0; 5],
            own: vec![(2, [1.0, 1.0, 0.0]), (3, [0.0, 1.0, 0.0])],
            edges: vec![(1, 2), (2, 3), (0, 3)],
        };
        let other = MeshCage {
            parents: vec![base(0)],
            strength: vec![1.0],
            own: vec![(0, [5.0, 0.0, 0.0])],
            edges: vec![],
        };
        let members = [
            CageMember {
                cage: &first,
                table_start: 0,
                group: (0, false),
            },
            CageMember {
                cage: &second,
                table_start: 3,
                group: (0, false),
            },
            CageMember {
                cage: &other,
                table_start: 8,
                group: (16, false),
            },
        ];
        let (index, data, points) = compose_cage(&members, 10, 0);
        assert_eq!(points, 5, "the square's 4 and the other body's 1");
        assert_eq!(index[..2], [5, 0]);
        let vertex_words = index[2] as usize;
        let parents =
            |vertex: usize| &index[vertex_words + vertex * 5..vertex_words + vertex * 5 + 4];
        let point_of = |vertex: usize| parents(vertex)[0];
        // (a base point is one point whichever draw it is in; the other body's base 0 is not hers)
        assert_eq!(parents(2)[..2], [point_of(0), point_of(1)]);
        assert_ne!(point_of(8), point_of(0));
        // (each point's neighbours: the square's two sides at it, none for the lone point)
        let neighbours = |point: u32| {
            let at = 3 + point as usize;
            let span = index[at] as usize..index[at + 1] as usize;
            let mut near = index[3 + points as usize + 1..][span].to_vec();
            near.sort_unstable();
            near
        };
        let mut wanted = vec![point_of(1), point_of(4)];
        wanted.sort_unstable();
        assert_eq!(neighbours(point_of(0)), wanted);
        assert!(neighbours(point_of(8)).is_empty());
        // (a vertex of no mushed draw has none; each has its strength's bits after its parents)
        assert_eq!(parents(9)[0], RING_NONE);
        assert_eq!(f32::from_bits(index[vertex_words + 5 + 4]), 0.5);
        // (the data: each point at rest, room for two halves of four vec4, each vertex's shares)
        assert_eq!(data.len(), (5 * 9 + 10) * 4);
        let rest = |point: u32| &data[point as usize * 4..point as usize * 4 + 4];
        // (base point 2 is the second draw's first vertex, 3 in the scene)
        assert_eq!(rest(point_of(3)), [1.0, 1.0, 0.0, 2.0]);
        assert_eq!(rest(point_of(8)), [5.0, 0.0, 0.0, 25.0]);
        assert_eq!(data[(5 * 9 + 2) * 4..(5 * 9 + 2) * 4 + 2], [0.5, 0.5]);
        // (smoothed once: half each point, half its neighbours' mean, the rest moments alike)
        let (index, data, _) = compose_cage(&members, 10, 1);
        assert_eq!(index[1], 1);
        let point = point_of(0) as usize;
        // (point 0 at the origin, its neighbours at (1, 0) and (0, 1): its mean place (¼, ¼))
        assert!((data[point * 4] - 0.25).abs() < 1e-6 && (data[point * 4 + 1] - 0.25).abs() < 1e-6);
    }

    // ADR-852 amended: a cage's vertex words and shares are a table slot each, from its draw's
    // table start, not its place in the posed buffer: a body after a million posed places of kept
    // strand points holds no more of them
    #[test]
    fn a_cages_tables_hold_the_ringed_draws_vertices_alone() {
        use crate::host::gui::mesh::MushParents;
        let cage = MeshCage {
            parents: vec![
                MushParents {
                    points: [0, 0, 0, 0],
                    shares: [1.0, 0.0, 0.0, 0.0],
                },
                MushParents {
                    points: [0, 1, 0, 0],
                    shares: [0.5, 0.5, 0.0, 0.0],
                },
            ],
            strength: vec![1.0, 0.25],
            own: vec![(0, [0.0, 0.0, 0.0]), (1, [1.0, 0.0, 0.0])],
            edges: vec![(0, 1)],
        };
        let members = [CageMember {
            cage: &cage,
            table_start: 0,
            group: (0, false),
        }];
        let (index, data, points) = compose_cage(&members, 2, 0);
        assert_eq!(points, 2);
        let vertex_words = index[2] as usize;
        assert_eq!(
            index.len(),
            vertex_words + 2 * 5,
            "two vertices' words, no more"
        );
        assert_eq!(f32::from_bits(index[vertex_words + 5 + 4]), 0.25);
        assert_eq!(
            data.len(),
            (2 * 9 + 2) * 4,
            "two points' room and two vertices' shares"
        );
    }
}

#[cfg(test)]
mod kept_shadow_tests {
    use super::*;
    use crate::host::gui::mesh::{Light, Shadow, perspective_view};

    /// What a scene with a sun in four cascades and a shadowed spot draws its maps from, its
    /// camera at `eye` looking along `forward`.
    fn inputs(eye: [f32; 3], forward: [f32; 3]) -> ShadowInputs {
        let mut scene = bare_scene();
        let mut sun = Light::directional([-1.0, -1.0, 0.0], [1.0; 3]);
        sun.shadow = Some(Shadow {
            cascades: 4,
            ..Shadow::default()
        });
        let mut spot = Light::spot([0.0, 3.0, 0.0], [0.0, -1.0, 0.0], [1.0; 3], 8.0, [0.3, 0.6]);
        spot.shadow = Some(Shadow::default());
        scene.lights = vec![sun, spot];
        scene.eye = eye;
        scene.view_proj = perspective_view(eye, forward, 0.577, 0.1, 100.0);
        ShadowInputs {
            plan: shadow_plan(&scene, Some([[-20.0, 0.0, -20.0], [20.0, 2.0, 20.0]])),
            palettes: Vec::new(),
            draws: Vec::new(),
            meshes: Vec::new(),
        }
    }

    #[test]
    fn a_camera_turning_redraws_the_cascades_and_keeps_the_spots_map() {
        // ADR-899: the sun's four cascades follow the camera; the spot's map does not
        let before = inputs([0.0, 1.7, 0.0], [0.0, -0.2, -1.0]);
        assert_eq!(before.plan.lights[0], (0, 4));
        assert_eq!(before.plan.lights[1], (4, 1));
        assert_eq!(
            before.views_moved(&before),
            Some(vec![false; 5]),
            "nothing moved, nothing drawn"
        );
        let turned = inputs([0.0, 1.7, 0.0], [0.6, -0.2, -0.8]);
        let moved = turned.views_moved(&before).expect("only views moved");
        assert!(moved[..4].iter().all(|moved| *moved), "{moved:?}");
        assert!(!moved[4], "the spot's map is kept");
        // a draw changing redraws them all
        let mut drawn = inputs([0.0, 1.7, 0.0], [0.6, -0.2, -0.8]);
        drawn.meshes.push(Some(7));
        assert_eq!(drawn.views_moved(&before), None);
    }
}

#[cfg(test)]
mod kept_strand_tests {
    use super::*;

    /// ADR-921: a strand mesh's vertices in the order its sorted triangles first use them, and how
    /// many of that order each leading part of its indices reaches: two strands of four vertices
    /// (two triangles each) drawn second strand first, and a vertex no triangle names.
    #[test]
    fn a_leading_part_of_the_indices_reaches_the_leading_vertices_of_their_first_use_order() {
        let indices = [4u32, 5, 6, 5, 7, 6, 0, 1, 2, 1, 3, 2];
        let (order, reach) = first_use_order(&indices, 9, false);
        assert_eq!(order, vec![4, 5, 6, 7, 0, 1, 2, 3, 8]);
        assert_eq!(reach.len(), REACH_STEPS);
        // (the first half of the indices, the second strand's: its four vertices)
        assert_eq!(reach[REACH_STEPS / 2 - 1], 4);
        // (all of them: every named vertex, never the one no index names)
        assert_eq!(reach[REACH_STEPS - 1], 8);
        // (a reach never falls as the part grows)
        assert!(reach.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    /// ADR-923: a strand mesh of two vertices a point (b3d's: both at the point, their sides
    /// apart) is posed a point at a time, its first-use order and reach counted in points; a mesh
    /// whose pair differs in anything but the side is not.
    #[test]
    fn a_strand_mesh_of_two_vertices_a_point_is_kept_a_point_at_a_time() {
        let floats = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        // one strand of two points, root at the origin, tip a metre up: each point's two sides
        let strand = Mesh::from_parts(crate::host::gui::mesh::MeshParts {
            positions: floats(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
            normals: floats(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
            uvs: floats(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
            indices: [0u16, 1, 2, 1, 3, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..crate::host::gui::mesh::MeshParts::default()
        })
        .expect("a strand of two points");
        assert!(paired_points(&strand));
        let (order, reach) = first_use_order(&strand.indices, 4, true);
        assert_eq!(order, vec![0, 1]);
        assert_eq!(reach[REACH_STEPS - 1], 2);
        // (a pair apart, or two alike but for their length along the strand: not two sides)
        let mut apart = strand.clone();
        apart.positions[1][0] = 0.01;
        assert!(!paired_points(&apart));
        let mut along = strand.clone();
        along.uvs[1][1] = 0.5;
        assert!(!paired_points(&along));
    }

    /// ADR-931: a paired strand mesh's triangles again as `vs_fibre_curve`'s codes, a segment cut
    /// into pieces by how far its strand turns at its ends, the vertices at points shared by the
    /// segments meeting there; each point's neighbours for `strand_curve_tangent`; a mesh with a
    /// triangle across more than one segment has none.
    #[test]
    fn a_strand_meshs_segments_are_coded_for_its_curve() {
        let floats = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        // one strand of three points, 0.1 m apart: up y, then turned 90° along x
        let at = [[0.0f32, 0.0, 0.0], [0.0, 0.1, 0.0], [0.1, 0.1, 0.0]];
        let positions: Vec<f32> = at
            .iter()
            .flat_map(|point| [*point, *point])
            .flatten()
            .collect();
        let normals: Vec<f32> = (0..6).flat_map(|_| [0.0, 1.0, 0.0]).collect();
        let uvs: Vec<f32> = (0..3)
            .flat_map(|point| {
                let along = point as f32 * 0.5;
                [-1.0, along, 1.0, along]
            })
            .collect();
        let parts = |indices: &[u16]| crate::host::gui::mesh::MeshParts {
            positions: floats(&positions),
            normals: floats(&normals),
            uvs: floats(&uvs),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..crate::host::gui::mesh::MeshParts::default()
        };
        let strand = Mesh::from_parts(parts(&[0, 1, 3, 0, 3, 2, 2, 3, 5, 2, 5, 4]))
            .expect("a strand of three points");
        let (codes, neighbours, segment_length) = strand_curve(&strand).expect("its curve");
        assert!((segment_length - 0.1).abs() < 1e-6, "{segment_length}");
        // (each point's: 4, a curve's; 1 one before; 2 one after)
        assert_eq!(neighbours, vec![6.0, 7.0, 5.0]);
        // (the strand turns 90° at its middle point: both segments in the most pieces, 4)
        assert_eq!(codes.len(), 2 * STRAND_CURVE_PIECES as usize * 6);
        // (the first piece's first triangle: point 0's two sides, then the first inner point,
        // 0 · 64 + 4 · 8 + 1 · 2, on the positive side)
        assert_eq!(codes[..3], [0, 1, 32 | 2 | 1]);
        // (each triangle's four pieces in turn: the last piece of the first segment ends at point
        // 1, 64, where the second begins)
        assert_eq!(codes[9..12], [32 | 6, 32 | 6 | 1, 64 | 1]);
        assert_eq!(codes[21..24], [32 | 6, 64 | 1, 64]);
        assert_eq!(codes[24], 64);
        // (a straight strand stays one piece a segment)
        let mut straight = strand.clone();
        straight.positions[4] = [0.0, 0.2, 0.0];
        straight.positions[5] = [0.0, 0.2, 0.0];
        assert_eq!(strand_curve(&straight).expect("its curve").0.len(), 12);
        // (a leading part of the codes reads its own points, not those the same part of the indices
        // uses: a bent strand and a straight one of as many points, each first in turn)
        let two = |bent_first: bool| {
            let line = [[0.0f32, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, 0.2, 0.0]];
            let strands = if bent_first { [at, line] } else { [line, at] };
            let mut both = strand.clone();
            both.positions = strands
                .iter()
                .flatten()
                .flat_map(|point| [*point, *point])
                .collect();
            both.uvs = [strand.uvs.clone(), strand.uvs.clone()].concat();
            both.indices = strand
                .indices
                .iter()
                .copied()
                .chain(strand.indices.iter().map(|index| index + 6))
                .collect();
            let codes = strand_curve(&both).expect("their curves").0;
            let (order, reach) = first_use_order(&both.indices, 12, true);
            (curve_reach(&codes, &order), reach)
        };
        for bent_first in [true, false] {
            let (curved, straight) = two(bent_first);
            assert_eq!(curved.len(), REACH_STEPS);
            assert_eq!(curved[REACH_STEPS - 1], 6);
            assert_eq!(straight[REACH_STEPS - 1], 6);
            assert!(curved.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        // (straight first, half the indices are its own, half the codes are into the bent strand:
        // posed by the indices' reach, its points were drawn unposed, at the origin)
        let (curved, straight) = two(false);
        assert_eq!(straight[REACH_STEPS / 2 - 1], 3);
        assert_eq!(curved[REACH_STEPS / 2 - 1], 5);
        // (a triangle from the first point to the third: no curve)
        let across = Mesh::from_parts(parts(&[0, 1, 4, 1, 5, 4])).expect("a mesh");
        assert!(strand_curve(&across).is_none());
    }
}

#[cfg(test)]
mod strand_point_tests {
    use super::*;

    /// Three strands of four points each, two vertices a point (b3d's: side -1 then 1), every word
    /// of its vertices its own: joints and weights eight a vertex, a bake in its tangents, a
    /// strand value, a centre.
    fn strands() -> Mesh {
        let floats = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        let (mut positions, mut normals, mut uvs, mut values, mut indices) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for strand in 0..3u32 {
            let first = (positions.len() / 3) as u32;
            for point in 0..4u32 {
                let place = [
                    strand as f32 * 0.1,
                    point as f32 * 0.05,
                    0.01 * point as f32,
                ];
                for side in [-1.0f32, 1.0] {
                    positions.extend_from_slice(&place);
                    normals.extend_from_slice(&[0.0, 1.0, 0.1 * strand as f32]);
                    uvs.extend_from_slice(&[side, 1.0 - point as f32 / 3.0]);
                    values.push(0.25 + 0.2 * strand as f32);
                }
            }
            for segment in 0..3u32 {
                let corner = first + 2 * segment;
                indices.extend_from_slice(&[
                    corner,
                    corner + 1,
                    corner + 2,
                    corner + 1,
                    corner + 3,
                    corner + 2,
                ]);
            }
        }
        let mut mesh = Mesh::from_parts(crate::host::gui::mesh::MeshParts {
            positions: floats(&positions),
            normals: floats(&normals),
            uvs: floats(&uvs),
            strand: floats(&values),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            ..crate::host::gui::mesh::MeshParts::default()
        })
        .expect("three strands");
        let count = mesh.positions.len();
        let point = |vertex: usize| (vertex / 2) as u16;
        mesh.joints = (0..count)
            .map(|vertex| [point(vertex), 1, 2, 300 + point(vertex)])
            .collect();
        mesh.weights = (0..count)
            .map(|vertex| [0.4, 0.3, 0.2, 0.05 + vertex as f32 * 0.0])
            .collect();
        mesh.joints1 = (0..count)
            .map(|vertex| [7, 8, 9, 65535 - point(vertex)])
            .collect();
        mesh.weights1 = (0..count).map(|_| [0.02, 0.015, 0.01, 0.005]).collect();
        mesh.tangents = Some(
            (0..count)
                .map(|vertex| [0.5 + point(vertex) as f32 * 0.01, 0.1, -0.2, 0.3])
                .collect(),
        );
        mesh.centres = (0..count)
            .map(|vertex| [0.0, point(vertex) as f32, 1.0])
            .collect();
        mesh
    }

    /// The point record of `mesh` as the upload makes it, with the vertex upload's words beside.
    fn both(mesh: &Mesh) -> (Option<Vec<u8>>, Vec<u8>) {
        let paired = paired_points(mesh);
        let (curve_neighbours, first_use) = {
            let neighbours = strand_curve(mesh)
                .map(|(_, neighbours, _)| neighbours)
                .unwrap_or_default();
            let (order, _) = first_use_order(&mesh.indices, mesh.positions.len(), paired);
            (neighbours, order)
        };
        (
            strand_points(mesh, paired, &first_use, &curve_neighbours),
            mesh_vertex_bytes(mesh, &first_use, &curve_neighbours),
        )
    }

    /// ADR-960: b3d's strand mesh is stored once a point, and a mesh that gives anything a point
    /// record leaves out, or whose pairs' sides are not -1 then 1, is stored a vertex at a time.
    #[test]
    fn a_strand_mesh_is_stored_once_a_point_only_when_its_points_hold_all_of_it() {
        let mesh = strands();
        let (points, vertices) = both(&mesh);
        let points = points.expect("stored once a point");
        assert_eq!(
            points.len(),
            mesh.positions.len() / 2 * STRAND_POINT_WORDS * 4
        );
        // (a quarter of the vertex upload's bytes, near enough: 29 words a point against 86)
        assert!(points.len() * 2 < vertices.len());
        let mut lagging = mesh.clone();
        lagging.loose_weight = vec![1.0; mesh.positions.len()];
        assert!(both(&lagging).0.is_none());
        let mut second = mesh.clone();
        second.uvs2[3] = [0.5, 0.5];
        assert!(both(&second).0.is_none());
        let mut swapped = mesh.clone();
        swapped.uvs[0][0] = 1.0;
        swapped.uvs[1][0] = -1.0;
        assert!(both(&swapped).0.is_none());
    }

    /// ADR-960: a tress laid out as her hair is (`mesh::wavy_tress`) is stored once a point and
    /// drawn as curves, and its twin given every vertex's whole lag is neither stored nor different
    /// in anything it draws: the pair `a_stored_tress_draws_as_its_vertices_do_on_the_gpu` compares.
    #[test]
    fn her_hairs_layout_is_stored_once_a_point_and_its_lagging_twin_is_not() {
        let tress = crate::host::gui::mesh::wavy_tress(false);
        assert!(paired_points(&tress));
        assert!(strand_curve(&tress).is_some(), "drawn as curves");
        assert!(both(&tress).0.is_some(), "stored once a point");
        let twin = crate::host::gui::mesh::wavy_tress(true);
        assert!(both(&twin).0.is_none(), "kept as vertices");
        assert_eq!(twin.positions, tress.positions);
        assert_eq!(twin.indices, tress.indices);
    }

    /// ADR-960: the passes that read a kept strand's own words (its first-use order, its
    /// neighbours) read them by the mesh's layout, stored once a point or a vertex at a time, never
    /// by the vertex layout alone: `strand_curve_end` and `cs_strand_lit` read a stored mesh's words
    /// at a vertex's places, and her hair's curves flew across the frame. (Only the fibre passes
    /// draw what those two make, and they draw nothing in this crate's tests yet.)
    #[test]
    fn a_kept_strands_own_words_are_read_by_its_meshs_layout() {
        let body = |name: &str| {
            let from = MESH_SRC.find(&format!("fn {name}(")).expect(name);
            let rest = &MESH_SRC[from..];
            let end = rest[1..].find("\nfn ").map_or(rest.len(), |at| at + 1);
            rest[..end].to_string()
        };
        for name in [
            "cs_strand_kept",
            "cs_strand_lit",
            "strand_curve_end",
            "strand_curve_tangent",
        ] {
            let source = body(name);
            for old in ["* 43u + 36u", "* 43u + 37u", "2u * 43u"] {
                // (`cs_strand_kept`'s one vertex a point mesh, never stored, keeps its word 37)
                let allowed = name == "cs_strand_kept"
                    && source.contains(
                        "select(vertex * 43u + 37u, strand_neighbours_word(point), stored)",
                    );
                assert!(
                    !source.contains(old)
                        || (allowed && old == "* 43u + 37u" && source.matches(old).count() == 1),
                    "{name} reads `{old}`"
                );
            }
        }
        assert!(body("cs_strand_lit").contains("mesh_vertices[strand_order_word(id.x)]"));
        assert!(body("cs_strand_kept").contains("mesh_vertices[strand_order_word(id.x)]"));
        assert!(
            body("strand_curve_end")
                .contains("mesh_vertices[strand_neighbours_word(neighbour_point)]")
        );
    }

    /// ADR-960: a stored strand mesh made back into its vertices on the device (`cs_strand_expand`)
    /// is the vertex upload's to the bit. A machine with no hardware GPU (CI) skips it, and says so.
    #[test]
    fn a_strand_meshs_points_are_numbered_as_its_drawing_first_uses_them() {
        // three strands of four points drawn in an order of their own: renumbered, the points a
        // leading part of the indices uses are the leading ones, each strand's still in a row, and
        // every corner is at the place it was
        let given = strands();
        let drawn = in_drawn_order(&given);
        let mesh = drawn.as_ref().unwrap_or(&given);
        let (order, reach) = first_use_order(&mesh.indices, mesh.positions.len(), true);
        assert_eq!(order, (0..12).collect::<Vec<u32>>());
        assert_eq!(reach.last(), Some(&12));
        assert!(
            strand_curve(mesh).is_some(),
            "each strand's points in a row"
        );
        for (now, before) in mesh.indices.iter().zip(&given.indices) {
            let (now, before) = (*now as usize, *before as usize);
            assert_eq!(mesh.positions[now], given.positions[before]);
            assert_eq!(mesh.uvs[now], given.uvs[before]);
            assert_eq!(mesh.curvature[now], given.curvature[before]);
        }
        assert!(in_drawn_order(mesh).is_none(), "in order already");
        // (and the strands the other way round are put back so)
        let mut turned = mesh.clone();
        turned.indices = mesh
            .indices
            .as_chunks::<18>()
            .0
            .iter()
            .rev()
            .flatten()
            .copied()
            .collect();
        let back = in_drawn_order(&turned).expect("out of order");
        assert_eq!(back.indices, mesh.indices);
        assert_eq!(
            back.positions[0],
            turned.positions[turned.indices[0] as usize]
        );
    }

    #[test]
    fn a_strand_draws_room_grows_at_once_and_shrinks_after_a_while() {
        assert_eq!(halved_to_hold(1000, 1000), 1000);
        assert_eq!(halved_to_hold(1000, 501), 1000);
        assert_eq!(halved_to_hold(1000, 500), 500);
        assert_eq!(halved_to_hold(1000, 120), 125);
        assert_eq!(halved_to_hold(1000, u32::MAX), 1000);
        let mut room = StrandRoom {
            serial: 1,
            points: 1000,
            less: 0,
        };
        let hold = crate::host::gui::gpu::resident_maps::HOLD_FRAMES;
        assert!((1..hold).all(|_| room.settle(1, 125) == 1000));
        assert_eq!(room.settle(1, 125), 125);
        assert_eq!(room.settle(1, 500), 500);
        // (another upload's room is its own)
        assert_eq!(room.settle(2, 250), 250);
    }

    #[test]
    fn a_stored_strand_mesh_made_back_into_its_vertices_is_the_vertex_uploads_to_the_bit() {
        let mesh = strands();
        let (points, vertices) = both(&mesh);
        let points = points.expect("stored once a point");
        let adapters = super::super::hardware_adapters();
        if adapters.is_empty() {
            eprintln!("skipped the GPU: no hardware GPU adapter here");
            return;
        }
        for adapter in &adapters {
            let Ok((device, queue)) = super::super::setup::request_device(adapter) else {
                continue;
            };
            let expand = StrandExpand::new(&device);
            let point_buffer = buffer(
                &device,
                "strand points",
                points.len() as u64,
                wgpu::BufferUsages::STORAGE,
            );
            queue.write_buffer(&point_buffer, 0, &points);
            let index_buffer = buffer(&device, "mesh indices", 4, wgpu::BufferUsages::INDEX);
            let mut gpu_mesh = GpuMesh {
                vertices: None,
                points: Some(point_buffer),
                indices: index_buffer,
                index_count: 0,
                vertex_count: mesh.positions.len() as u32,
                morphs: Vec::new(),
                has_tangents: true,
                skinned: true,
                turning: true,
                bounds: mesh.bounds.clone(),
                softness: None,
                has_softness: false,
                has_cover: false,
                ring: None,
                cage: None,
                serial: 0,
                skin_vertex_count: None,
                reach: Vec::new(),
                in_drawn_order: false,
                paired: true,
                curve: None,
            };
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            expand.expand(&device, &queue, &mut encoder, &mut gpu_mesh);
            let read = buffer(
                &device,
                "read",
                vertices.len() as u64,
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            );
            let made = gpu_mesh.vertices.as_ref().expect("made back");
            encoder.copy_buffer_to_buffer(made, 0, &read, 0, vertices.len() as u64);
            queue.submit([encoder.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the copy");
            let got = read.slice(..).get_mapped_range().expect("mapped").to_vec();
            let first_wrong = (0..vertices.len() / 4)
                .find(|word| got[word * 4..word * 4 + 4] != vertices[word * 4..word * 4 + 4]);
            assert_eq!(
                first_wrong,
                None,
                "{}: vertex {:?} word {:?} differs",
                adapter.get_info().name,
                first_wrong.map(|word| word / VERTEX_FLOATS),
                first_wrong.map(|word| word % VERTEX_FLOATS)
            );
        }
    }
}

#[cfg(test)]
mod hair_fit_tests {
    use super::{HAIR_OPACITY_SIDE, hair_fit, hair_rect};

    /// A view straight down z, `half` metres to each side of its middle.
    fn flat_view(half: f32) -> [f32; 16] {
        let scale = 1.0 / half;
        [
            scale, 0.0, 0.0, 0.0, //
            0.0, scale, 0.0, 0.0, //
            0.0, 0.0, 0.1, 0.0, //
            0.0, 0.0, 0.5, 1.0,
        ]
    }

    #[test]
    fn the_hairs_maps_are_drawn_over_her_hair_alone() {
        // ADR-983: hair half a metre wide in a view eleven across: its maps many times finer
        let hair = Some([[0.75, 1.0, -0.2], [1.25, 1.6, 0.2]]);
        let view = flat_view(5.5);
        let [scale, across, up, _] = hair_fit(&view, hair);
        assert!(scale > 8.0, "the maps are {scale} times finer");
        // its box lies wholly within them, with the widest penumbra search's room round it
        let [left, top, right, bottom] = hair_rect(&view, hair);
        let side = HAIR_OPACITY_SIDE as f32;
        assert!(left >= 0.0 && top >= 0.0 && right <= side && bottom <= side);
        assert!(right - left > side * 0.5, "{left} to {right} of {side}");
        // and a shift is of whole texels
        for shift in [across, up] {
            let texels = shift * side / 2.0;
            assert!((texels - texels.round()).abs() < 1e-2, "{texels} texels");
        }
    }

    #[test]
    fn hair_breathing_with_her_sway_keeps_its_maps_scale() {
        let view = flat_view(5.5);
        let scale =
            |grown: f32| hair_fit(&view, Some([[0.75, 1.0, -0.2], [1.25, 1.6 + grown, 0.2]]))[0];
        assert_eq!(scale(0.0), scale(0.004));
    }

    #[test]
    fn a_view_with_no_hair_or_filled_by_it_keeps_its_whole_maps() {
        let whole = [1.0, 0.0, 0.0, 0.0];
        assert_eq!(hair_fit(&flat_view(5.5), None), whole);
        let wide = Some([[-9.0, -9.0, -1.0], [9.0, 9.0, 1.0]]);
        assert_eq!(hair_fit(&flat_view(5.5), wide), whole);
    }
}
