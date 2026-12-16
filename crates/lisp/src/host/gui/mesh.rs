//! 3D meshes and the scenes that draw them (ADR-786): the MECHANISM a 3D game needs and
//! nothing more. A mesh is uploaded once (`gui-mesh`): positions, normals,
//! coordinates, optional tangents, the joints and weights that skin it to a skeleton, the
//! triangles, and morph targets. A `[:scene …]` op draws meshes into a pixel rect of the
//! frame: a camera (one view-projection matrix), a few lights over an ambient (spherical
//! harmonics, probes or a captured environment; none without them, ADR-909), the skeleton's joint matrices for this frame (a PALETTE), and per draw the mesh,
//! its model matrix, its morph weights and a material from a FIXED shading model. Loading a
//! glTF, posing a skeleton, a camera's maths, animation — all Brood policy above this.
//!
//! The shading model is fixed on purpose (ADR-413: a frame carries no shader code). It is
//! written in WGSL for the GPU target (`gpu/shaders.rs`, `MESH_SRC`), the one painter that
//! draws a scene (the CPU painter's software rasteriser is gone, ADR-909); this module holds the
//! scene's data, the posing and pressing the path tracer shares (`pose_in_world`), and the
//! tables and plans the GPU uploads: pre-integrated subsurface scattering for skin (ADR-794: a table of the diffuse light by
//! the light's angle and the surface's curvature, [`skin_table`]), Blinn-Phong specular
//! normalised by its exponent with Schlick's Fresnel (two lobes for skin), a
//! spherical-harmonic or environment ambient times an occlusion map, shadow maps filtered
//! 3×3 or soft (ADR-793), a tangent-space normal map, a tiled detail normal over it whose
//! cavity damps the specular (ADR-797), alpha cut out (lashes, brows) or blended (hair), ACES
//! tone mapping and sRGB.
//! A scene is composited into the frame as a premultiplied picture where its op stands, so
//! 2D ops before it are behind it and ops after it in front.

use std::collections::HashMap;
use std::sync::Arc;

/// The most lights a scene lights with (a spec naming more is refused).
pub const MAX_LIGHTS: usize = 8;
/// The most lights of a scene that cast shadows (ADR-788).
pub const MAX_SHADOWS: usize = 4;
/// The most shadow maps a scene renders: one a directional or spot light, six (a cube's
/// faces) a point light.
pub const MAX_SHADOW_VIEWS: usize = MAX_SHADOWS * 6;
/// The smallest and largest side of a shadow map, in texels, and the side a light without
/// `:resolution` gets.
pub const MIN_SHADOW_SIDE: u32 = 16;
pub const MAX_SHADOW_SIDE: u32 = 4096;
pub const DEFAULT_SHADOW_SIDE: u32 = 1024;
/// The most texels a scene's shadow maps may hold together: the GPU target keeps them as one
/// array of layers as big as the largest, so `views × side²` — 128 MiB of 32-bit depth.
pub const MAX_SHADOW_TEXELS: u64 = 1 << 25;
/// How far, in shadow-map texels, a receiver is moved toward the light (times one plus the
/// slope of its surface to the light) and along its normal before it is compared, by default.
pub const DEFAULT_SHADOW_BIAS: f32 = 1.0;
pub const DEFAULT_SHADOW_NORMAL_BIAS: f32 = 1.5;
/// The most cascades a directional light's shadow is cut into (ADR-899): within a point light's
/// six views, so [`MAX_SHADOW_VIEWS`] holds.
pub const MAX_CASCADES: u32 = 4;
/// Where a directional light's cascades split the view by default (ADR-899, [`cascade_splits`]):
/// three parts the slices' logarithmic ends to one part their even ones.
pub const DEFAULT_CASCADE_SPLIT: f32 = 0.75;
/// How far inside a cascade's map, in its texels, a point must lie to be read from it (ADR-899):
/// the widest soft filter (32 texels) and the bilinear tap's neighbour, so no read off a point
/// leaves the map. The shader's `CASCADE_MARGIN` is the same.
pub const CASCADE_MARGIN_TEXELS: f32 = 34.0;
/// The share of a cascade's half-width inside that margin over which it gives way to the next
/// (ADR-899): a blend of the two, so their boundary leaves no seam (the last fades to lit). The
/// shader's `CASCADE_BAND` is the same.
pub const CASCADE_BAND: f32 = 0.1;
/// A spot or point light's shadow near plane, in metres, by default: nearer casters are clipped.
pub const DEFAULT_SHADOW_NEAR: f32 = 0.05;
/// A material's `:specular` times this is its reflectance at normal incidence, F0 (ADR-793):
/// UE4's mapping, so the default 0.5 is 4 %, a common dielectric's, and skin's 2.8 % is 0.35.
pub const SPECULAR_TO_F0: f32 = 0.08;
/// The most shapes a scene's glossy surfaces show reflected (ADR-795): its shaped lights and its
/// `:emitters` together.
pub const MAX_EMITTERS: usize = 8;
/// The reflectance at normal incidence of a material's `:coat` (ADR-795): water's, 2 %.
pub const COAT_F0: f32 = 0.02;
/// The roughness under which a specular lobe is no sharper (a mirror's): the exponent there,
/// `2 / roughness⁴ − 2`, is the most any lobe has.
pub const MIN_ROUGHNESS: f32 = 0.04;
/// The specular exponent a light without a `:shape` reaches on any surface; past it (a
/// roughness under about 0.149) its highlight sharpens only as far as a pixel can show on a
/// surface curved as the mesh is there ([`highlight_exponent`], ADR-795).
pub const RESOLVED_EXPONENT: f32 = 4096.0;
/// A `:skin` surface's two specular lobes by default: roughness times 0.75 and times 1.3,
/// weighted 0.85 and 0.15 (UE4's dual-lobe skin, ADR-793).
pub const SKIN_LOBES: [f32; 3] = [0.75, 1.3, 0.85];
/// The skin table's columns (ADR-794): the cosine between the normal and the light from −1 to
/// 1, a column at each end and an ODD count, so the terminator (cosine 0) is a column of its
/// own and the flat row, plain Lambert with its corner there, is read back exactly.
pub const SKIN_TABLE_WIDTH: usize = 65;
/// The skin table's rows: the surface's curvature, row `index` holding `(index / 31)²` per
/// millimetre — flat in row 0, a 1 mm radius in the last, the rows closest where a body's
/// curvatures are (a thigh's 0.0125 per millimetre is row 3.5, a nose's 0.1 row 10).
pub const SKIN_TABLE_HEIGHT: usize = 32;
/// The sharpest curvature the skin table holds, per millimetre (a radius of 1 mm); a sharper
/// surface is read as this.
pub const SKIN_MAX_CURVATURE: f32 = 1.0;
/// A `:skin` surface's `:scatter` by default: human skin on a mesh measured in metres.
pub const DEFAULT_SCATTER: f32 = 1.0;
/// The most a material's `:scatter` may be (a mesh in millimetres is 0.001, one in kilometres
/// would be this).
pub const MAX_SCATTER: f32 = 1.0e6;
/// The millimetres in one of a mesh's units, taken as metres: the diffusion profile's
/// distances are millimetres.
pub const SKIN_MILLIMETRES_PER_UNIT: f32 = 1000.0;
/// What a `:detail` texture's red or green channel reads where its normal does not tilt
/// (ADR-797): the byte 128, the one a mip chain's averages of a tile that tilts as much one way
/// as the other land on. Half, 127.5, is no byte, so `2t − 1` would leave every flat texel
/// tilted by a 255th.
pub const DETAIL_FLAT: f32 = 128.0 / 255.0;
/// A material's `:detail-strength` and `:detail-cavity` by default: the tile as it was baked.
pub const DEFAULT_DETAIL_STRENGTH: f32 = 1.0;
pub const DEFAULT_DETAIL_CAVITY: f32 = 1.0;
/// The most a `:detail-strength` may be, and the most times a `:detail-scale` may repeat the
/// tile across the UV square.
pub const MAX_DETAIL_STRENGTH: f32 = 16.0;
pub const MAX_DETAIL_SCALE: f32 = 4096.0;
/// The skin diffusion profile (ADR-794): d'Eon and Luebke's sum of six Gaussians fitted to a
/// three-layer skin model (GPU Gems 3, chapter 14), each `[variance mm², red, green, blue]`.
/// The weights sum to 1 a channel, so the skin's colour is its texture's and the profile only
/// moves light.
pub const SKIN_PROFILE: [[f64; 4]; 6] = [
    [0.0064, 0.233, 0.455, 0.649],
    [0.0484, 0.100, 0.336, 0.344],
    [0.187, 0.118, 0.198, 0.0],
    [0.567, 0.113, 0.007, 0.007],
    [1.99, 0.358, 0.004, 0.0],
    [7.41, 0.078, 0.0, 0.0],
];
/// How far each colour spreads under human skin, one deviation in millimetres (ADR-863): the
/// square root of [`SKIN_PROFILE`]'s variances weighted by that channel's weights (red about 1.18,
/// green 0.26, blue 0.16). The GPU blurs a skin's diffuse relief by it, colour by colour; its
/// shader holds the same numbers as `SKIN_SPREAD_MM`.
pub fn skin_spread_mm() -> [f32; 3] {
    [1, 2, 3].map(|channel| {
        let weight: f64 = SKIN_PROFILE.iter().map(|gaussian| gaussian[channel]).sum();
        let variance: f64 = SKIN_PROFILE
            .iter()
            .map(|gaussian| gaussian[0] * gaussian[channel])
            .sum();
        (variance / weight).sqrt() as f32
    })
}
/// The steps each Gaussian of the profile is integrated over when the skin table is built.
const SKIN_INTEGRATION_STEPS: usize = 128;
/// The shortest edge a mesh's curvature is read along, in its units: across a shorter one (two
/// vertices all but on one point: a pole's, a pinched seam's) the difference of two normals is
/// rounding, and over so short a length it would read as a needle's point.
const CURVATURE_SHORTEST_EDGE: f32 = 1e-6;
/// The neighbour averagings a mesh's curvature is smoothed by ([`vertex_curvature`]).
const CURVATURE_SMOOTHING_PASSES: usize = 2;
/// The distance under which a point or spot light's inverse-square falloff stops growing (a
/// surface touching the bulb is not infinitely bright).
pub const NEAR_LIGHT: f32 = 0.01;
/// The texels each cube face of a point light's shadow reaches past its 90°, so the filter of
/// a receiver on a face's edge stays on that face.
const CUBE_MARGIN: f32 = 3.0;
/// The largest side of a scene's picture, in pixels.
pub const MAX_SCENE_SIDE: u32 = 4096;
/// The largest side, in texels, of the camera's depth view the ambient occlusion reads: it
/// only needs the scene's shape, not its pixels.
pub const MAX_OCCLUSION_SIDE: u32 = 2048;
/// How far a `:hair` surface's two highlights are shifted along its normal, as a share of the
/// strand direction (the first toward the root, the second toward the tip).
pub const HAIR_SHIFT_PRIMARY: f32 = -0.08;
pub const HAIR_SHIFT_SECONDARY: f32 = 0.12;
/// A `:strands` surface's width at the root and the tip by default, metres: a strand stands for
/// a few hairs (a clump), so that at a few metres it covers part of a pixel rather than none.
pub const DEFAULT_STRAND_WIDTH: [f32; 2] = [0.0005, 0.0002];

/// The reach of the ambient occlusion, in metres, when `:ambient-occlusion` names none: the
/// size of the folds it darkens (a mouth's corner, a crease beside the nose).
pub const DEFAULT_OCCLUSION_RADIUS: f32 = 0.03;
/// The share of the light a `:fibres` strand blocks when its material names none (`:shadow-keep`,
/// ADR-813 d): womanblend's hair at the user's pick, 2026-11-26 (0.2 from six strengths side by
/// side, then 0.15 seen live).
pub const DEFAULT_FIBRE_SHADOW_KEEP: f32 = 0.15;
/// The most vertices one mesh may have: 84 bytes each on the GPU target stays under the
/// smallest buffer every device allows (256 MiB).
pub const MAX_VERTICES: usize = 3 << 20;
/// The most bytes of morph targets one mesh may carry as uploaded: 24 bytes a vertex a target
/// (position and normal offsets, every vertex, as a glTF buffer holds them), before they are
/// kept sparse. Neither painter keeps them dense: the GPU target uploads one blended offset a
/// vertex a frame. The cap bounds what one `gui/mesh` call may make the host unpack: a guard
/// against a bad file, not a cost kept (the dense input lives only while the call sorts it into
/// sparse targets). 256 MiB: a figure of 70,000 vertices has room for some 150 targets (at 128
/// MiB its 79 were all spoken for). A target may also be given sparse (`:vertices`, u32 a
/// vertex, with its offsets one a listed vertex, as a glTF sparse accessor holds it): the cap
/// then counts what is given, 28 bytes a listed vertex.
pub const MAX_MORPH_BYTES: usize = 256 << 20;
/// The most indices one mesh may have (4 bytes each on the GPU target, under 256 MiB).
pub const MAX_INDICES: usize = 63 << 20;

/// One morph target: offsets added to the positions and normals of the vertices it moves,
/// scaled by the target's weight in a draw. Kept sparse: a face's target moves a few thousand of
/// a body's seventy thousand vertices, so blending one costs what it moves, not the whole mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Morph {
    /// The vertices it moves (its position or its normal), ascending.
    pub vertices: Vec<u32>,
    /// Their offsets, one a listed vertex.
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

/// Each vertex `morphs` move (`(target, weight)` pairs; a target past `targets`, or of no
/// weight, skipped), with the weight and that target's offsets to its position and normal:
/// what the blend reads, touching only the vertices a target moves.
fn each_morphed(
    targets: &[Morph],
    morphs: &[(u32, f32)],
    mut visit: impl FnMut(usize, f32, [f32; 3], [f32; 3]),
) {
    for &(target, weight) in morphs {
        let Some(morph) = targets.get(target as usize) else {
            continue;
        };
        if weight == 0.0 {
            continue;
        }
        for ((&vertex, offset), turn) in morph
            .vertices
            .iter()
            .zip(&morph.positions)
            .zip(&morph.normals)
        {
            visit(vertex as usize, weight, *offset, *turn);
        }
    }
}

/// Adds `morphs` to `positions` and `normals`, one entry a vertex: the blend the path tracer
/// poses with, onto the mesh's own.
pub fn add_morphs(
    targets: &[Morph],
    morphs: &[(u32, f32)],
    positions: &mut [[f32; 3]],
    normals: &mut [[f32; 3]],
) {
    each_morphed(targets, morphs, |vertex, weight, offset, turn| {
        for axis in 0..3 {
            positions[vertex][axis] += weight * offset[axis];
            normals[vertex][axis] += weight * turn[axis];
        }
    });
}

/// Whether `morphs` move any vertex of this mesh: a target in `targets`, of some weight, that
/// lists a vertex (a face's shape names every part of it, but most move only a few parts; a
/// part it leaves still needs no offsets set aside).
pub fn morphs_move_any(targets: &[Morph], morphs: &[(u32, f32)]) -> bool {
    morphs.iter().any(|&(target, weight)| {
        weight != 0.0
            && targets
                .get(target as usize)
                .is_some_and(|morph| !morph.vertices.is_empty())
    })
}

/// Adds `morphs` to `packed`, the GPU target's offsets as its vertex shader reads them: 32
/// little-endian bytes a vertex, the position's offset (3 f32 and a pad), then the normal's.
/// Blended straight into the bytes it uploads, so a frame zeroes the draw's span once and
/// touches only the vertices its targets move.
pub fn add_morphs_packed(targets: &[Morph], morphs: &[(u32, f32)], packed: &mut [u8]) {
    let mut add = |at: usize, amount: f32| {
        let bytes: &mut [u8; 4] = (&mut packed[at..at + 4]).try_into().expect("four bytes");
        *bytes = (f32::from_le_bytes(*bytes) + amount).to_le_bytes();
    };
    each_morphed(targets, morphs, |vertex, weight, offset, turn| {
        for axis in 0..3 {
            add(vertex * 32 + axis * 4, weight * offset[axis]);
            add(vertex * 32 + 16 + axis * 4, weight * turn[axis]);
        }
    });
}

/// A mesh as uploaded and validated: every attribute has one entry per vertex (or none for
/// the optional ones), every index names a vertex, and the triangles are whole.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Its second UV set (glTF's TEXCOORD_1, `:uvs2`, ADR-817), what `:wrinkles {:uv 1}` reads its
    /// maps by; its first set where it has none.
    pub uvs2: Vec<[f32; 2]>,
    /// How much of its draw's lag each vertex takes (`:loose-weight`, ADR-823), 0 … 1; empty: all
    /// of it.
    pub loose_weight: Vec<f32>,
    /// How far short of a contact's surface each vertex stops when pressed, metres (`:standoff`,
    /// ADR-824: the hair lying between her skin and a pane); empty: none.
    pub standoff: Vec<f32>,
    /// A second standoff, a garment's cover over each vertex, metres (`:cover`, ADR-839): pressed by
    /// a contact, a vertex of a draw whose material says `:covered` stops the larger of its two
    /// standoffs short (her skin under a cup, under the hand that presses the cup); empty: none.
    pub cover: Vec<f32>,
    /// A garment's colliders (`:push-colliders`, ADR-839): her skin's spheres near it, each
    /// `[cx cy cz radius j0 j1 j2 j3 w0 w1 w2 w3]` in the mesh's rest space with the skin joints and
    /// weights that pose it; the push-out net keeps the garment's vertices outside them. Empty: none.
    pub push_colliders: Vec<[f32; 12]>,
    /// Tangents with the bitangent's sign in `w` (glTF's convention), for a normal map.
    pub tangents: Option<Vec<[f32; 4]>>,
    /// The four joints each vertex is skinned to (indices into a draw's palette) and their
    /// weights; empty for a rigid mesh.
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    /// Its second four joints and weights (ADR-845: eight influences a vertex, glTF's JOINTS_1
    /// and WEIGHTS_1), the eight weights summing to one together; empty for a mesh that gives four.
    pub joints1: Vec<[u16; 4]>,
    pub weights1: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub morphs: Vec<Morph>,
    /// How sharply the surface curves at each vertex, 1 over its radius in the mesh's own
    /// units, found once from its positions and normals ([`vertex_curvature`]): what a `:skin`
    /// surface's scattering reads (ADR-794).
    pub curvature: Vec<f32>,
    /// How soft its flesh is at each vertex, 0 (bone) … 1 (soft), for the ring a contact raises
    /// (ADR-805); empty: none (a contact still lays its skin flat, with no ring).
    pub softness: Vec<f32>,
    /// Each vertex's centre of rotation (ADR-814, [`crate::host::gui::centres`]): a skinned vertex
    /// turns about it by its joints' blended rotation ([`skin_matrix`]); empty: its joints'
    /// matrices blended.
    pub centres: Vec<[f32; 3]>,
    /// Each vertex's skin under it, for a garment carried by that skin (ADR-846): three vertex indices
    /// into the carrying draw's mesh and their barycentric weights; empty: not carried. A vertex with
    /// weights all 0 is not carried either.
    pub skin_pairs: Vec<([u32; 3], [f32; 3])>,
    /// The carrying mesh's vertex count its pairs were made against (`:skin-vertex-count`): a draw
    /// carried by a mesh of another count is not carried.
    pub skin_vertex_count: Option<u32>,
    /// Each vertex's parents on its base mesh's cage (ADR-951): four base points and their shares,
    /// a subdivided mesh's stencil (a base point's own vertex one parent at share 1, an edge's point
    /// its two ends at ½, a face's point its corners); empty: no cage, and no Delta Mush.
    pub cage: Vec<MushParents>,
    /// How strongly Delta Mush acts at each vertex, 0 … 1 (ADR-951): its joints' `:mush-joints`
    /// strengths blended by its weights; 1 everywhere a mesh gives none.
    pub mush_strength: Vec<f32>,
    /// How many of the mesh's units of surface one unit of its UVs spans at each vertex, the same
    /// over each of its UV islands ([`uv_spans`], ADR-865): what lays a `:detail-size` tile at one
    /// true size whatever room its layout gives each part.
    pub uv_span: Vec<f32>,
    /// Where its vertices can be, for fitting a shadow map to a scene without posing them.
    pub bounds: MeshBounds,
}

/// How much surface one unit of a mesh's UVs spans on each of its UV islands, in the mesh's own
/// units, at each vertex (ADR-865): the square root of the island's area over its area in the UV
/// square. An island is what its triangles join: vertices one triangle shares, and vertices at one
/// position with one UV (a hard edge's two sides lie on one island; a UV seam's do not). Each
/// island is one number, so a tile laid at `uv × span / size` keeps its phase across the island and
/// changes only at a UV seam, where the layout already parts. Zero on an island with no UV area.
pub fn uv_spans(positions: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32]) -> Vec<f32> {
    let count = positions.len();
    let mut parent: Vec<u32> = (0..count as u32).collect();
    fn root(parent: &mut [u32], vertex: u32) -> u32 {
        let mut at = vertex;
        while parent[at as usize] != at {
            let up = parent[at as usize];
            parent[at as usize] = parent[up as usize];
            at = up;
        }
        at
    }
    fn join(parent: &mut [u32], one: u32, other: u32) {
        let (one, other) = (root(parent, one), root(parent, other));
        if one != other {
            parent[one.max(other) as usize] = one.min(other);
        }
    }
    let mut same_place: HashMap<([u32; 3], [u32; 2]), u32> = HashMap::with_capacity(count);
    for vertex in 0..count {
        let key = (
            positions[vertex].map(f32::to_bits),
            uvs.get(vertex)
                .copied()
                .unwrap_or([0.0; 2])
                .map(f32::to_bits),
        );
        match same_place.get(&key) {
            Some(&first) => join(&mut parent, first, vertex as u32),
            None => {
                same_place.insert(key, vertex as u32);
            }
        }
    }
    let triangles = indices.as_chunks::<3>().0;
    for triangle in triangles {
        if triangle.iter().any(|&vertex| vertex as usize >= count) {
            continue;
        }
        join(&mut parent, triangle[0], triangle[1]);
        join(&mut parent, triangle[0], triangle[2]);
    }
    // each island's area on the surface and in the UV square
    let mut areas: HashMap<u32, (f64, f64)> = HashMap::new();
    for triangle in triangles {
        if triangle.iter().any(|&vertex| vertex as usize >= count) {
            continue;
        }
        let [a, b, c] = triangle.map(|vertex| positions[vertex as usize].map(f64::from));
        let across = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let along = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let normal = [
            across[1] * along[2] - across[2] * along[1],
            across[2] * along[0] - across[0] * along[2],
            across[0] * along[1] - across[1] * along[0],
        ];
        let surface =
            0.5 * (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let [p, q, r] = triangle.map(|vertex| {
            uvs.get(vertex as usize)
                .copied()
                .unwrap_or([0.0; 2])
                .map(f64::from)
        });
        let layout = 0.5 * ((q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1])).abs();
        let island = root(&mut parent, triangle[0]);
        let entry = areas.entry(island).or_insert((0.0, 0.0));
        entry.0 += surface;
        entry.1 += layout;
    }
    (0..count as u32)
        .map(|vertex| {
            let island = root(&mut parent, vertex);
            match areas.get(&island) {
                Some(&(surface, layout)) if layout > 0.0 => (surface / layout).sqrt() as f32,
                _ => 0.0,
            }
        })
        .collect()
}

/// How sharply a mesh curves outward at each vertex: 1 over the radius of the surface there, in
/// the mesh's own units (ADR-794), and 0 where it curves inward (ADR-932). Along a triangle's edge
/// the normal turns by `Δnormal · Δposition / |Δposition|²`, which on a sphere of radius r is
/// exactly 1/r, + where the normals spread apart (a convex surface: a nose, a cheek) and − where
/// they close in (a fold, a crease: light scattered under skin is not wrapped round a hollow as
/// round a ball, and counted as curved a lid's fold drew the table's red); a vertex's curvature is
/// the mean over the edges that meet it, then averaged with its neighbours'
/// [`CURVATURE_SMOOTHING_PASSES`] times, signs and all, and only then held at 0 from below (light under skin travels millimetres, so a curvature finer than the mesh's edges means
/// nothing to it, and the mean of a few edges is noisy). Vertices at one position (a UV seam's
/// two sides, a hard edge's) are one point of the surface and get one value, so no seam shows.
/// It is the mesh at rest: a pose or a morph does not change it.
pub fn vertex_curvature(positions: &[[f32; 3]], normals: &[[f32; 3]], indices: &[u32]) -> Vec<f32> {
    // the surface's points: vertices at the same position share one
    let mut point_of_position: HashMap<[u32; 3], u32> = HashMap::with_capacity(positions.len());
    let points: Vec<u32> = positions
        .iter()
        .map(|position| {
            // −0.0 and 0.0 are one place
            let key = position.map(|coordinate| (coordinate + 0.0).to_bits());
            let next = point_of_position.len() as u32;
            *point_of_position.entry(key).or_insert(next)
        })
        .collect();
    let point_count = point_of_position.len();
    drop(point_of_position);
    let each_edge = |visit: &mut dyn FnMut(usize, usize)| {
        for triangle in indices.as_chunks::<3>().0 {
            for corner in 0..3 {
                visit(
                    triangle[corner] as usize,
                    triangle[(corner + 1) % 3] as usize,
                );
            }
        }
    };
    let mut totals = vec![0.0f32; point_count];
    let mut counts = vec![0u32; point_count];
    each_edge(&mut |from, to| {
        let along = subtract(positions[to], positions[from]);
        let length = dot(along, along).sqrt();
        if length <= CURVATURE_SHORTEST_EDGE {
            return;
        }
        let turn = subtract(normalize(normals[to]), normalize(normals[from]));
        let curvature = dot(turn, along) / (length * length);
        if !curvature.is_finite() {
            return;
        }
        for end in [from, to] {
            totals[points[end] as usize] += curvature;
            counts[points[end] as usize] += 1;
        }
    });
    let mut curvature: Vec<f32> = totals
        .iter()
        .zip(&counts)
        .map(|(total, count)| {
            if *count > 0 {
                total / *count as f32
            } else {
                0.0
            }
        })
        .collect();
    for _ in 0..CURVATURE_SMOOTHING_PASSES {
        // each point with the points its edges reach, itself counted once
        let mut sums = curvature.clone();
        let mut shares = vec![1u32; point_count];
        each_edge(&mut |from, to| {
            let (first, second) = (points[from] as usize, points[to] as usize);
            if first == second {
                return;
            }
            sums[first] += curvature[second];
            shares[first] += 1;
            sums[second] += curvature[first];
            shares[second] += 1;
        });
        curvature = sums
            .iter()
            .zip(&shares)
            .map(|(sum, share)| sum / *share as f32)
            .collect();
    }
    points
        .iter()
        .map(|point| curvature[*point as usize].max(0.0))
        .collect()
}

/// An axis-aligned box: its least and greatest corner.
pub type Bounds = [[f32; 3]; 2];

/// Where a mesh's vertices can be once a draw has morphed and skinned them, kept per joint so
/// a posed bound stays tight (ADR-788): a skinned vertex is a weighted mean of its joints'
/// matrices applied to it, so it lies in the box around every joint's matrix applied to the
/// box of the vertices that joint moves. Both painters fit a shadow map from these alone, so
/// they fit it alike.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshBounds {
    /// The box of the vertices no joint moves (every vertex of a rigid mesh).
    pub rigid: Option<Bounds>,
    /// Each joint some vertex is weighted to, with the box of those vertices.
    pub joints: Vec<(u16, Bounds)>,
    /// Each morph target's box of position offsets.
    pub morphs: Vec<Bounds>,
}

fn extend(bounds: Option<Bounds>, point: [f32; 3]) -> Option<Bounds> {
    Some(match bounds {
        None => [point, point],
        Some([low, high]) => [
            [
                low[0].min(point[0]),
                low[1].min(point[1]),
                low[2].min(point[2]),
            ],
            [
                high[0].max(point[0]),
                high[1].max(point[1]),
                high[2].max(point[2]),
            ],
        ],
    })
}

/// The box around both, either of which may be none.
pub fn union(left: Option<Bounds>, right: Option<Bounds>) -> Option<Bounds> {
    match (left, right) {
        (Some(box_left), Some(box_right)) => {
            extend(extend(Some(box_left), box_right[0]), box_right[1])
        }
        (one, None) | (None, one) => one,
    }
}

fn corners(bounds: Bounds) -> [[f32; 3]; 8] {
    let [low, high] = bounds;
    let mut out = [[0.0f32; 3]; 8];
    for (index, corner) in out.iter_mut().enumerate() {
        *corner = [
            if index & 1 == 0 { low[0] } else { high[0] },
            if index & 2 == 0 { low[1] } else { high[1] },
            if index & 4 == 0 { low[2] } else { high[2] },
        ];
    }
    out
}

impl MeshBounds {
    fn of(
        positions: &[[f32; 3]],
        joints: &[[u16; 4]],
        weights: &[[f32; 4]],
        joints1: &[[u16; 4]],
        weights1: &[[f32; 4]],
        morphs: &[Morph],
    ) -> MeshBounds {
        let mut rigid = None;
        let mut by_joint: HashMap<u16, Bounds> = HashMap::new();
        for (index, position) in positions.iter().enumerate() {
            let mut moved = false;
            if !joints.is_empty() {
                let second = joints1.get(index).zip(weights1.get(index));
                let influences = joints[index].iter().zip(weights[index]).chain(
                    second
                        .into_iter()
                        .flat_map(|(joints, weights)| joints.iter().zip(*weights)),
                );
                for (joint, weight) in influences {
                    if weight > 0.0 {
                        moved = true;
                        let grown = extend(by_joint.get(joint).copied(), *position);
                        by_joint.insert(*joint, grown.expect("extended"));
                    }
                }
            }
            if !moved {
                rigid = extend(rigid, *position);
            }
        }
        let mut joints: Vec<(u16, Bounds)> = by_joint.into_iter().collect();
        joints.sort_by_key(|(joint, _)| *joint);
        let morphs = morphs
            .iter()
            .map(|morph| {
                // the vertices it leaves stay put: the box holds no offset
                morph
                    .positions
                    .iter()
                    .fold([[0.0f32; 3]; 2], |[low, high], offset| {
                        [
                            [0, 1, 2].map(|axis| low[axis].min(offset[axis])),
                            [0, 1, 2].map(|axis| high[axis].max(offset[axis])),
                        ]
                    })
            })
            .collect();
        MeshBounds {
            rigid,
            joints,
            morphs,
        }
    }
}

/// A mesh's attributes as raw little-endian bytes, the way a glTF buffer holds them, before
/// [`Mesh::from_parts`] checks and unpacks them.
#[derive(Default, Clone)]
pub struct MeshParts {
    pub positions: Vec<u8>,
    pub normals: Vec<u8>,
    pub uvs: Vec<u8>,
    /// A second UV set, 2 f32 a vertex (`:uvs2`, ADR-817); empty: the first set again.
    pub uvs2: Vec<u8>,
    /// How much of its draw's lag (`:loose`) each vertex takes, 1 f32 a vertex, 0 … 1
    /// (`:loose-weight`, ADR-823); empty: all of it.
    pub loose_weight: Vec<u8>,
    /// How far short of a contact's surface each vertex stops when pressed, 1 f32 a vertex in metres
    /// (`:standoff`, ADR-824); empty: none.
    pub standoff: Vec<u8>,
    /// A garment's cover over each vertex, 1 f32 a vertex in metres (`:cover`, ADR-839); empty: none.
    pub cover: Vec<u8>,
    /// Its colliders, 12 f32 each (`:push-colliders`, ADR-839), at most [`MAX_PUSH_COLLIDERS`]; empty: none.
    pub push_colliders: Vec<u8>,
    pub tangents: Vec<u8>,
    /// `u8` or `u16` joint indices, four a vertex, per `joints_wide`.
    pub joints: Vec<u8>,
    pub joints_wide: bool,
    pub weights: Vec<u8>,
    /// The second four joints (the same width) and weights, for eight influences a vertex
    /// (ADR-845); empty for four.
    pub joints1: Vec<u8>,
    pub weights1: Vec<u8>,
    /// `u16` or `u32` indices, per `indices_wide`; empty for a plain triangle list (the
    /// vertices taken three at a time, as glTF allows).
    pub indices: Vec<u8>,
    pub indices_wide: bool,
    pub morphs: Vec<(Vec<u8>, Vec<u8>)>,
    /// Each target's vertices, u32 a vertex, when it is given sparse (its positions and normals
    /// then one a listed vertex, as a glTF sparse accessor holds them); empty or missing: dense,
    /// every vertex.
    pub morph_vertices: Vec<Vec<u8>>,
    /// Each sparse target's vertices for its normals, u32 a vertex, when they are not the ones
    /// its positions list (a glTF file holds a target's POSITION and NORMAL as two sparse
    /// accessors, each with its own vertices): its normals are then one a vertex listed here,
    /// both lists ascending, and the target moves every vertex either lists. Empty or missing:
    /// `morph_vertices` for both.
    pub morph_normal_vertices: Vec<Vec<u8>>,
    /// How soft its flesh is a vertex, f32 0 (bone) … 1 (soft), for the ring round a contact
    /// (ADR-805); empty: none.
    pub softness: Vec<u8>,
    /// A strand mesh's value a vertex (`_STRAND`, ADR-813): one f32 each, constant along a
    /// strand; carried in the curvature slot, which strands never read.
    pub strand: Vec<u8>,
    /// A strand mesh's baked self-shadow a vertex (ADR-813): four f32, `[a bx by bz]`, the hairs
    /// crossed toward a unit direction L being max(0, a + b·L); carried in the tangent slot.
    pub visibility: Vec<u8>,
    /// Each vertex's centre of rotation (ADR-814): three f32, as b3d's skin-centres kernel works them
    /// out; empty: skinned
    /// by blending its joints' matrices, as before.
    pub centres: Vec<u8>,
    /// Each vertex's skin under it (ADR-846): three u32 vertex indices (`:skin-vertices`) and three
    /// f32 barycentric weights (`:skin-bary`) a vertex; both empty: not carried.
    pub skin_vertices: Vec<u8>,
    pub skin_bary: Vec<u8>,
    /// The carrying mesh's vertex count those indices were made against (`:skin-vertex-count`).
    pub skin_vertex_count: Option<u32>,
    /// Each vertex's base-mesh parents (ADR-951): four f32 a vertex, whole numbers (`:cage-parents`,
    /// as a glb holds them, glTF's `_MUSH_CAGE`), and their four shares (`:cage-shares`,
    /// `_MUSH_CAGE_WEIGHT`); both empty: no cage.
    pub cage_parents: Vec<u8>,
    pub cage_shares: Vec<u8>,
    /// How strongly Delta Mush acts on each joint's skin (`:mush-joints`, ADR-951), one f32 a joint
    /// by its index; a joint past its end acts wholly. Empty: wholly everywhere.
    pub mush_joints: Vec<u8>,
}

/// A vertex's parents on its base mesh's cage (ADR-951): four base points (unused ones with share
/// 0) and their shares, summing to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MushParents {
    pub points: [u32; 4],
    pub shares: [f32; 4],
}

/// The most base points a cage may have (ADR-951): a parent is a whole f32, exact below 2^24.
const CAGE_POINTS_MOST: f32 = 16_777_216.0;

/// A mesh's cage parents from its parts (ADR-951), `count` vertices; empty without them.
fn cage_parents(parts: &MeshParts, count: usize) -> Result<Vec<MushParents>, String> {
    if parts.cage_parents.is_empty() && parts.cage_shares.is_empty() {
        return Ok(Vec::new());
    }
    let points = floats::<4>("cage-parents", &parts.cage_parents, count)?;
    let shares = floats::<4>("cage-shares", &parts.cage_shares, count)?;
    points
        .into_iter()
        .zip(shares)
        .enumerate()
        .map(|(vertex, (points, shares))| {
            if let Some(bad) = points
                .iter()
                .find(|point| point.fract() != 0.0 || **point < 0.0 || **point >= CAGE_POINTS_MOST)
            {
                return Err(format!(
                    "cage-parents: vertex {vertex}'s parent {bad} is not a whole base point"
                ));
            }
            let total: f32 = shares.iter().sum();
            if shares.iter().any(|share| *share < 0.0) || (total - 1.0).abs() > 1.0e-3 {
                return Err(format!(
                    "cage-shares: vertex {vertex}'s shares {shares:?} are not four parts of 1"
                ));
            }
            Ok(MushParents {
                points: points.map(|point| point as u32),
                shares: shares.map(|share| share / total),
            })
        })
        .collect()
}

/// Each vertex's Delta Mush strength (ADR-951): the `:mush-joints` strengths of its joints blended by
/// their weights (a joint past the list's end wholly); all 1 when the list is empty.
fn mush_strengths(
    joint_strengths: &[f32],
    joints: &[[u16; 4]],
    weights: &[[f32; 4]],
    joints1: &[[u16; 4]],
    weights1: &[[f32; 4]],
    count: usize,
) -> Vec<f32> {
    if joint_strengths.is_empty() || joints.is_empty() {
        return vec![1.0; count];
    }
    let strength = |joint: u16| joint_strengths.get(joint as usize).copied().unwrap_or(1.0);
    (0..count)
        .map(|vertex| {
            let mut total = 0.0;
            let mut weighed = 0.0;
            let mut add = |joints: &[[u16; 4]], weights: &[[f32; 4]]| {
                if let (Some(joints), Some(weights)) = (joints.get(vertex), weights.get(vertex)) {
                    for (joint, weight) in joints.iter().zip(weights) {
                        total += weight;
                        weighed += weight * strength(*joint);
                    }
                }
            };
            add(joints, weights);
            add(joints1, weights1);
            if total > 1.0e-6 {
                (weighed / total).clamp(0.0, 1.0)
            } else {
                1.0
            }
        })
        .collect()
}

/// A sparse morph target's listed vertices (`name` says which list, for an error): u32 a vertex,
/// each naming one of the mesh's `count`.
fn listed_vertices(name: &str, bytes: &[u8], count: usize) -> Result<Vec<u32>, String> {
    let (words, rest) = bytes.as_chunks::<4>();
    if !rest.is_empty() {
        return Err(format!(
            "{name}: {} bytes is not whole u32 vertices",
            bytes.len()
        ));
    }
    let vertices: Vec<u32> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
    if let Some(bad) = vertices.iter().find(|&&vertex| vertex as usize >= count) {
        return Err(format!("{name}: vertex {bad} names no vertex of {count}"));
    }
    Ok(vertices)
}

impl Morph {
    /// The target whose positions move `vertices` and whose normals turn `normal_vertices`, two
    /// lists of their own as a glTF file holds them: every vertex either lists, ascending, with
    /// no offset where a list leaves it out. Both lists must ascend (glTF's sparse indices do),
    /// which is what lets them be merged in one pass.
    fn merged(
        target: usize,
        vertices: &[u32],
        positions: &[[f32; 3]],
        normal_vertices: &[u32],
        normals: &[[f32; 3]],
    ) -> Result<Morph, String> {
        for (name, list) in [("vertices", vertices), ("normal vertices", normal_vertices)] {
            if list.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(format!(
                    "morph {target} {name}: must ascend when its normals list their own"
                ));
            }
        }
        let mut morph = Morph {
            vertices: Vec::with_capacity(vertices.len().max(normal_vertices.len())),
            positions: Vec::with_capacity(vertices.len().max(normal_vertices.len())),
            normals: Vec::with_capacity(vertices.len().max(normal_vertices.len())),
        };
        let (mut moved, mut turned) = (0, 0);
        while moved < vertices.len() || turned < normal_vertices.len() {
            let position_vertex = vertices.get(moved).copied().unwrap_or(u32::MAX);
            let normal_vertex = normal_vertices.get(turned).copied().unwrap_or(u32::MAX);
            let vertex = position_vertex.min(normal_vertex);
            morph.vertices.push(vertex);
            if position_vertex == vertex && moved < vertices.len() {
                morph.positions.push(positions[moved]);
                moved += 1;
            } else {
                morph.positions.push([0.0; 3]);
            }
            if normal_vertex == vertex && turned < normal_vertices.len() {
                morph.normals.push(normals[turned]);
                turned += 1;
            } else {
                morph.normals.push([0.0; 3]);
            }
        }
        Ok(morph)
    }
}

fn floats<const N: usize>(name: &str, bytes: &[u8], count: usize) -> Result<Vec<[f32; N]>, String> {
    if bytes.len() != count * N * 4 {
        return Err(format!(
            "{name}: {count} vertices need {} bytes, got {}",
            count * N * 4,
            bytes.len()
        ));
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .as_chunks::<N>()
        .0
        .iter()
        .map(|entry| {
            let mut out = [0.0f32; N];
            for (slot, word) in out.iter_mut().zip(entry) {
                let value = f32::from_le_bytes(*word);
                *slot = if value.is_finite() { value } else { 0.0 };
            }
            out
        })
        .collect())
}

impl Mesh {
    /// Vertex `index`'s eight influences, `(joint, weight)`: its first four, then its second four
    /// (ADR-845); a slot it does not have is joint 0 at weight 0, which every reader skips.
    pub fn influences(&self, index: usize) -> [(u16, f32); 8] {
        let mut out = [(0u16, 0.0f32); 8];
        let sets = [
            self.joints.get(index).zip(self.weights.get(index)),
            self.joints1.get(index).zip(self.weights1.get(index)),
        ];
        for (set, found) in sets.into_iter().enumerate() {
            if let Some((joints, weights)) = found {
                for slot in 0..4 {
                    out[set * 4 + slot] = (joints[slot], weights[slot]);
                }
            }
        }
        out
    }

    /// The mesh `parts` describe, or why it is not one: a byte count that is not a whole
    /// number of entries per vertex, an index past the last vertex, a ragged triangle list, a
    /// mesh too big for the GPU target to hold.
    pub fn from_parts(parts: MeshParts) -> Result<Mesh, String> {
        if parts.positions.is_empty() || !parts.positions.len().is_multiple_of(12) {
            return Err(format!(
                "positions: need a whole number of 12-byte vertices, got {} bytes",
                parts.positions.len()
            ));
        }
        let count = parts.positions.len() / 12;
        if count > MAX_VERTICES {
            return Err(format!("{count} vertices is more than {MAX_VERTICES}"));
        }
        let positions = floats::<3>("positions", &parts.positions, count)?;
        let normals = if parts.normals.is_empty() {
            vec![[0.0, 0.0, 1.0]; count]
        } else {
            floats::<3>("normals", &parts.normals, count)?
        };
        let uvs = if parts.uvs.is_empty() {
            vec![[0.0, 0.0]; count]
        } else {
            floats::<2>("uvs", &parts.uvs, count)?
        };
        let uvs2 = if parts.uvs2.is_empty() {
            uvs.clone()
        } else {
            floats::<2>("uvs2", &parts.uvs2, count)?
        };
        let loose_weight = if parts.loose_weight.is_empty() {
            Vec::new()
        } else {
            floats::<1>("loose-weight", &parts.loose_weight, count)?
                .into_iter()
                .map(|[value]| value.clamp(0.0, 1.0))
                .collect()
        };
        let standoff = if parts.standoff.is_empty() {
            Vec::new()
        } else {
            floats::<1>("standoff", &parts.standoff, count)?
                .into_iter()
                .map(|[value]| value.clamp(0.0, 0.05))
                .collect()
        };
        let cover = if parts.cover.is_empty() {
            Vec::new()
        } else {
            floats::<1>("cover", &parts.cover, count)?
                .into_iter()
                .map(|[value]| value.clamp(0.0, 0.05))
                .collect()
        };
        // its colliders (ADR-839): whole spheres of 12 floats, at most MAX_PUSH_COLLIDERS, each radius
        // above 0 and its weights summing to about 1
        if !parts.push_colliders.len().is_multiple_of(48) {
            return Err(format!(
                ":push-colliders is 12 f32 a sphere [cx cy cz radius j0 j1 j2 j3 w0 w1 w2 w3], not {} bytes",
                parts.push_colliders.len()
            ));
        }
        let push_colliders: Vec<[f32; 12]> = parts
            .push_colliders
            .as_chunks::<48>()
            .0
            .iter()
            .map(|sphere| {
                let mut floats = [0.0f32; 12];
                for (slot, word) in sphere.as_chunks::<4>().0.iter().enumerate() {
                    floats[slot] = f32::from_le_bytes(*word);
                }
                floats
            })
            .collect();
        if push_colliders.len() > MAX_PUSH_COLLIDERS {
            return Err(format!(
                "{} :push-colliders are more than the {MAX_PUSH_COLLIDERS} a mesh keeps its garment outside",
                push_colliders.len()
            ));
        }
        if let Some(index) = push_colliders.iter().position(|sphere| {
            // (a radius not above 0, a NaN included)
            sphere[3].is_nan()
                || sphere[3] <= 0.0
                || (sphere[8] + sphere[9] + sphere[10] + sphere[11] - 1.0).abs() > 0.01
        }) {
            return Err(format!(
                ":push-colliders sphere {index} needs a radius above 0 and weights summing to 1"
            ));
        }
        let tangents = if parts.tangents.is_empty() {
            // (a strand mesh's baked self-shadow in their place, ADR-813: strands never read tangents)
            if parts.visibility.is_empty() {
                None
            } else {
                Some(floats::<4>("visibility", &parts.visibility, count)?)
            }
        } else {
            Some(floats::<4>("tangents", &parts.tangents, count)?)
        };
        // (each set of four: its joints at the parts' width and its weights; the second set
        // optional, ADR-845)
        let joint_set = |label: &str, bytes: &[u8], weight_label: &str, weight_bytes: &[u8]| {
            let width = if parts.joints_wide { 2 } else { 1 };
            if bytes.len() != count * 4 * width {
                return Err(format!(
                    "{label}: {count} vertices need {} bytes, got {}",
                    count * 4 * width,
                    bytes.len()
                ));
            }
            let joints: Vec<[u16; 4]> = bytes
                .chunks_exact(4 * width)
                .map(|entry| {
                    let mut out = [0u16; 4];
                    for (slot, joint) in out.iter_mut().enumerate() {
                        *joint = if parts.joints_wide {
                            u16::from_le_bytes([entry[slot * 2], entry[slot * 2 + 1]])
                        } else {
                            entry[slot] as u16
                        };
                    }
                    out
                })
                .collect();
            let weights = floats::<4>(weight_label, weight_bytes, count)?;
            Ok((joints, weights))
        };
        let (joints, mut weights) = if parts.joints.is_empty() && parts.weights.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            joint_set("joints", &parts.joints, "weights", &parts.weights)?
        };
        let (joints1, mut weights1) = if parts.joints1.is_empty() && parts.weights1.is_empty() {
            (Vec::new(), Vec::new())
        } else if joints.is_empty() {
            return Err("joints1: a second set of joints needs a first".to_string());
        } else {
            joint_set("joints1", &parts.joints1, "weights1", &parts.weights1)?
        };
        // the weights made to sum to one over every influence the vertex has, four or eight
        for index in 0..weights.len() {
            let second = weights1.get(index).copied().unwrap_or([0.0; 4]);
            let total: f32 = weights[index]
                .iter()
                .chain(&second)
                .map(|share| share.max(0.0))
                .sum();
            let scale = |share: &mut f32| {
                *share = if total > 0.0 {
                    share.max(0.0) / total
                } else {
                    0.0
                };
            };
            weights[index].iter_mut().for_each(scale);
            if let Some(more) = weights1.get_mut(index) {
                more.iter_mut().for_each(scale);
            }
        }
        let indices: Vec<u32> = if parts.indices.is_empty() {
            if !count.is_multiple_of(3) {
                return Err(format!(
                    "indices: none given, so the {count} vertices must be whole triangles"
                ));
            }
            (0..count as u32).collect()
        } else {
            let width = if parts.indices_wide { 4 } else { 2 };
            if !parts.indices.len().is_multiple_of(width * 3) {
                return Err(format!(
                    "indices: need whole triangles of {width}-byte indices, got {} bytes",
                    parts.indices.len()
                ));
            }
            parts
                .indices
                .chunks_exact(width)
                .map(|entry| {
                    if parts.indices_wide {
                        u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]])
                    } else {
                        u16::from_le_bytes([entry[0], entry[1]]) as u32
                    }
                })
                .collect()
        };
        if indices.len() > MAX_INDICES {
            return Err(format!(
                "{} indices is more than {MAX_INDICES}",
                indices.len()
            ));
        }
        if let Some(bad) = indices.iter().find(|&&index| index as usize >= count) {
            return Err(format!("indices: {bad} names no vertex of {count}"));
        }
        // (what is given: a sparse target its listed vertices, a dense one every vertex)
        let morph_bytes: usize = (0..parts.morphs.len())
            .map(|target| match parts.morph_vertices.get(target) {
                Some(listed) if !listed.is_empty() => {
                    let normals_listed = parts
                        .morph_normal_vertices
                        .get(target)
                        .map_or(0, |listed| listed.len());
                    (listed.len() + normals_listed) / 4 * 28
                }
                _ => count * 24,
            })
            .sum();
        if morph_bytes > MAX_MORPH_BYTES {
            return Err(format!(
                "{} morph targets of {count} vertices need {morph_bytes} bytes, more than {MAX_MORPH_BYTES}",
                parts.morphs.len()
            ));
        }
        let mut morphs = Vec::with_capacity(parts.morphs.len());
        for (target, (morph_positions, morph_normals)) in parts.morphs.iter().enumerate() {
            // (a sparse target: its listed vertices and their offsets, kept as given)
            if let Some(listed) = parts
                .morph_vertices
                .get(target)
                .filter(|listed| !listed.is_empty())
            {
                let vertices = listed_vertices(&format!("morph {target}"), listed, count)?;
                let positions = floats::<3>(
                    &format!("morph {target} positions"),
                    morph_positions,
                    vertices.len(),
                )?;
                // (its normals on vertices of their own: the two lists as one)
                if let Some(normals_listed) = parts
                    .morph_normal_vertices
                    .get(target)
                    .filter(|listed| !listed.is_empty())
                {
                    let normal_vertices = listed_vertices(
                        &format!("morph {target} normal vertices"),
                        normals_listed,
                        count,
                    )?;
                    let normals = floats::<3>(
                        &format!("morph {target} normals"),
                        morph_normals,
                        normal_vertices.len(),
                    )?;
                    morphs.push(Morph::merged(
                        target,
                        &vertices,
                        &positions,
                        &normal_vertices,
                        &normals,
                    )?);
                    continue;
                }
                let normals = if morph_normals.is_empty() {
                    vec![[0.0; 3]; vertices.len()]
                } else {
                    floats::<3>(
                        &format!("morph {target} normals"),
                        morph_normals,
                        vertices.len(),
                    )?
                };
                morphs.push(Morph {
                    vertices,
                    positions,
                    normals,
                });
                continue;
            }
            let positions =
                floats::<3>(&format!("morph {target} positions"), morph_positions, count)?;
            let normals = if morph_normals.is_empty() {
                vec![[0.0; 3]; count]
            } else {
                floats::<3>(&format!("morph {target} normals"), morph_normals, count)?
            };
            // only the vertices it moves
            let mut morph = Morph {
                vertices: Vec::new(),
                positions: Vec::new(),
                normals: Vec::new(),
            };
            for (vertex, (offset, turn)) in positions.into_iter().zip(normals).enumerate() {
                if offset != [0.0; 3] || turn != [0.0; 3] {
                    morph.vertices.push(vertex as u32);
                    morph.positions.push(offset);
                    morph.normals.push(turn);
                }
            }
            morphs.push(morph);
        }
        let bounds = MeshBounds::of(&positions, &joints, &weights, &joints1, &weights1, &morphs);
        let softness = if parts.softness.is_empty() {
            Vec::new()
        } else {
            floats::<1>("softness", &parts.softness, count)?
                .into_iter()
                .map(|[value]| value.clamp(0.0, 1.0))
                .collect()
        };
        // (a strand mesh's `_STRAND` in its place, ADR-813: strands never read curvature)
        let curvature = if parts.strand.is_empty() {
            vertex_curvature(&positions, &normals, &indices)
        } else {
            floats::<1>("strand", &parts.strand, count)?
                .into_iter()
                .map(|[value]| value)
                .collect()
        };
        let centres = if parts.centres.is_empty() || joints.is_empty() {
            Vec::new()
        } else {
            floats::<3>("centres", &parts.centres, count)?
        };
        // (its base mesh's cage and how strongly Delta Mush acts on it, ADR-951)
        let cage = cage_parents(&parts, count)?;
        let joint_strengths: Vec<f32> = parts
            .mush_joints
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .map(|value| {
                if value.is_finite() {
                    value.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .collect();
        // (each vertex's skin under it, for a garment carried by it, ADR-846)
        let skin_pairs = if parts.skin_vertices.is_empty() && parts.skin_bary.is_empty() {
            Vec::new()
        } else {
            if parts.skin_vertices.len() != count * 12 {
                return Err(format!(
                    "skin-vertices: {count} vertices need {} bytes, got {}",
                    count * 12,
                    parts.skin_vertices.len()
                ));
            }
            let bary = floats::<3>("skin-bary", &parts.skin_bary, count)?;
            parts
                .skin_vertices
                .as_chunks::<12>()
                .0
                .iter()
                .zip(bary)
                .map(|(entry, weights)| {
                    let index = |at: usize| {
                        u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
                    };
                    ([index(0), index(4), index(8)], weights)
                })
                .collect()
        };
        // a strand mesh's triangles strand by strand, the strands in a random order of their own
        // (ADR-813): any leading share of them is an even random choice of its strands, what the
        // GPU's shadow pass draws, and its camera from afar (ADR-881). Ordered by the strands'
        // values, a head whose locks each share a tone drew its shadow from its darkest locks
        // alone, and next to none of it fell on her neck
        let indices = if parts.strand.is_empty() {
            indices
        } else {
            // (a strand: a run of triangles of one value)
            let triangles = indices.as_chunks::<3>().0;
            let value = |triangle: &[u32; 3]| curvature[triangle[0] as usize];
            let mut runs: Vec<(f32, usize, usize)> = Vec::new();
            for (at, triangle) in triangles.iter().enumerate() {
                match runs.last_mut() {
                    Some((number, _, end)) if number.total_cmp(&value(triangle)).is_eq() => {
                        *end = at + 1
                    }
                    _ => runs.push((value(triangle), at, at + 1)),
                }
            }
            let mut order: Vec<(u32, usize)> = (0..runs.len())
                .map(|run| (strand_place(run as u32), run))
                .collect();
            order.sort_unstable();
            order
                .iter()
                .flat_map(|&(_, run)| {
                    let (_, start, end) = runs[run];
                    triangles[start..end].iter().flatten().copied()
                })
                .collect()
        };
        // (each UV island's span, ADR-865: a strand mesh reads none)
        let uv_span = if parts.strand.is_empty() {
            uv_spans(&positions, &uvs, &indices)
        } else {
            Vec::new()
        };
        let mush_strength = if cage.is_empty() {
            Vec::new()
        } else {
            mush_strengths(
                &joint_strengths,
                &joints,
                &weights,
                &joints1,
                &weights1,
                count,
            )
        };
        Ok(Mesh {
            positions,
            normals,
            uvs,
            uvs2,
            loose_weight,
            standoff,
            cover,
            push_colliders,
            tangents,
            joints,
            weights,
            joints1,
            weights1,
            indices,
            morphs,
            curvature,
            softness,
            centres,
            skin_pairs,
            skin_vertex_count: parts.skin_vertex_count,
            mush_strength,
            cage,
            uv_span,
            bounds,
        })
    }
}

/// How a surface is shaded and blended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Diffuse light scattered under the surface (ADR-794): read from [`skin_table`] by the
    /// light's angle and the mesh's curvature, so the terminator is a soft band, red reaching
    /// furthest, as wide as the surface is sharply curved.
    Skin,
    /// Plain diffuse.
    Standard,
    /// Standard, with texels under the material's `cutoff` alpha not drawn (lashes, brows).
    Cutout,
    /// Standard, blended over what is behind it by its alpha, after every other surface and
    /// without writing depth (hair cards).
    Blend,
    /// Hair: lit along its strands (the direction its mesh's bitangent runs, which a hair card's
    /// UV v follows from tip to root), with two highlights across them, a sharp white one
    /// shifted toward the root and a softer one tinted by the hair toward the tip
    /// (Kajiya-Kay, as Scheuermann shifts it), over a diffuse that light partly passes
    /// through. Its alpha is coverage: past half its `cutoff` a texel covers part of the
    /// pixel, all of it at one and a half `cutoff`s — that many of the GPU target's 8 samples
    /// (4 where the adapter has no 8×; its sample mask, ADR-799), each a step — so fine strands thin out instead of stair-stepping; it is opaque
    /// where it covers, writing depth, drawn with the solid surfaces.
    Hair,
    /// Hair as strands: a mesh of ribbons, two vertices a point along each strand (`uv`: side
    /// −1 or 1, then 1 at the root … 0 at the tip), its normal the strand's direction. After
    /// skinning each ribbon turns to face the camera, as wide as `strand_width` (root to tip)
    /// but never under a pixel: a strand thinner than that is drawn a pixel wide covering that
    /// share of it, times its texture's coverage as `:hair`'s. Shaded as `:hair`, along its own
    /// direction, across a cylinder's normal ([`strand_vertex`]).
    Strands,
    /// An eye (ADR-796): an eyeball's mesh, opaque, its texels under the material's `cutoff`
    /// not drawn (a clear shell over it), what is under its cornea found by optics in the eye's
    /// own frame ([`Eye`], [`eye_seen`]) — the iris read where the sight line, bent at the
    /// cornea, meets the iris's plane; the pupil drawn there; its highlights the cornea's.
    /// Without an [`Eye`] it is a `:cutout`.
    Eye,
}

/// How many eyes one `:eye` material may place: a pair in one mesh.
pub const MAX_EYES: usize = 2;
/// The refractive index an eye bends light by unless its material says: the cornea's.
pub const DEFAULT_EYE_IOR: f32 = 1.376;
/// An eye's sizes unless its material says, metres: a grown person's.
pub const DEFAULT_EYE_RADIUS: f32 = 0.012;
pub const DEFAULT_IRIS_RADIUS: f32 = 0.0059;
pub const DEFAULT_CORNEA_RADIUS: f32 = 0.0078;
pub const DEFAULT_IRIS_DEPTH: f32 = 0.0033;
/// The pupil's radius, a share of the iris's, unless the material says.
pub const DEFAULT_PUPIL: f32 = 0.35;
/// The slope of the bowl an iris is lit as, at its edge, unless the material says: about 19°.
pub const DEFAULT_IRIS_CONCAVITY: f32 = 0.35;
/// An `:eye`'s limbal ring by default (ADR-796): how much it darkens the iris's edge and the white
/// beside it at its darkest, and how wide it is (its Gaussian's width, in iris radii). A real
/// iris meets the white in a soft dark ring, darker in the young.
pub const DEFAULT_LIMBUS: f32 = 0.45;
pub const DEFAULT_LIMBUS_WIDTH: f32 = 0.1;
/// The steepest bowl a material may ask for.
pub const MAX_IRIS_CONCAVITY: f32 = 4.0;
/// How soft the pupil's edge is: it fades over this share of its radius either side (the CPU
/// painter's; the GPU's edge is a pixel wide, ADR-835).
pub const PUPIL_EDGE: f32 = 0.08;
/// The pupillary ruff's width unless the material says, in iris radii: 0.15 mm on a 5.9 mm
/// iris radius (ADR-835).
pub const DEFAULT_PUPIL_RUFF: f32 = 0.025;
/// Where, as a share of the iris's radius from the eye's axis, the cornea's own normal begins
/// to give way to the mesh's, which it is at the limbus (1).
pub const CORNEA_EDGE: f32 = 0.85;

/// One eye of an `:eye` material, in its mesh's space at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeAt {
    /// The eyeball's centre.
    pub centre: [f32; 3],
    /// The unit direction it looks along, out through the pupil.
    pub axis: [f32; 3],
    /// Where the middle of its iris is in the base texture.
    pub iris_uv: [f32; 2],
    /// Its own pupil (ADR-835): its size against the material's `pupil` (1: the same), its
    /// middle's offset [across up] from the iris's in iris radii (across toward the texture's
    /// u), and its outline out of round, each wave `[turns depth phase]` adding `depth` times
    /// cos(turns angle + phase) to its radius's share (turns 0: none). Two eyes differ so.
    pub pupil_scale: f32,
    pub pupil_offset: [f32; 2],
    pub pupil_waves: [[f32; 3]; MAX_PUPIL_WAVES],
}

/// How many waves an eye's pupil outline may take ([`EyeAt::pupil_waves`]).
pub const MAX_PUPIL_WAVES: usize = 2;

impl EyeAt {
    /// An eye at `centre` looking along `axis`, its iris at `iris_uv`, its pupil the material's.
    pub fn new(centre: [f32; 3], axis: [f32; 3], iris_uv: [f32; 2]) -> EyeAt {
        EyeAt {
            centre,
            axis,
            iris_uv,
            pupil_scale: 1.0,
            pupil_offset: [0.0, 0.0],
            pupil_waves: [[0.0; 3]; MAX_PUPIL_WAVES],
        }
    }
}

/// An `:eye` surface's optics (ADR-796): where its eyes are in the mesh at rest, and their
/// shape. The vertices carry the frame into the world ([`eye_frame`]: each vertex's own
/// skinning matrix moves its eye's centre, axis and up), so an eye that turns with a bone
/// needs nothing told to it each frame. Lengths are in the mesh's units.
///
/// The model: the eyeball a sphere of `radius` about the centre; the limbus the circle of
/// `iris_radius` on it about the axis; the cornea a sphere of `cornea_radius` through the
/// limbus, bulging out along the axis; the iris a flat disc of `iris_radius` across the axis,
/// `iris_depth` under the cornea's top. The base texture holds the iris as a disc: its middle
/// at the eye's `iris_uv`, its edge `iris_uv_radius` away, u running to the right of a viewer
/// the eye looks at whose up is `up`, v running down.
#[derive(Clone, Debug, PartialEq)]
pub struct Eye {
    /// One or two eyes ([`MAX_EYES`]).
    pub eyes: Vec<EyeAt>,
    /// The direction that is up in the iris's texture, in the mesh at rest.
    pub up: [f32; 3],
    pub radius: f32,
    pub iris_radius: f32,
    pub cornea_radius: f32,
    pub iris_depth: f32,
    /// The refractive index the cornea bends the sight line by (1: not at all).
    pub ior: f32,
    pub iris_uv_radius: f32,
    /// The pupil's radius as a share of the iris's (0: none drawn).
    pub pupil: f32,
    /// How steeply the iris, lit as a shallow bowl, slopes up at its edge: the tangent of the
    /// angle its normal leans toward the axis there (0: lit flat).
    pub concavity: f32,
    /// The limbal ring's darkness at the iris's edge, 0 … 1 (0: none), and its width in iris
    /// radii (ADR-796, `:limbus [strength width]`).
    pub limbus: f32,
    pub limbus_width: f32,
    /// The pupillary ruff's width in iris radii (ADR-835, `:pupil-ruff`): the dark scalloped
    /// frill of pigment round a real pupil's edge, 0.1–0.2 mm (0: none).
    pub pupil_ruff: f32,
}

impl Eye {
    /// The eye a vertex at `rest` (the mesh's space, morphed, not yet skinned) belongs to: the
    /// one whose centre is nearest. The shader's `eye_frame` picks the same.
    pub fn nearest(&self, rest: [f32; 3]) -> usize {
        let apart = |eye: &EyeAt| {
            let offset = subtract(rest, eye.centre);
            dot(offset, offset)
        };
        match (self.eyes.first(), self.eyes.get(1)) {
            (Some(first), Some(second)) if apart(second) < apart(first) => 1,
            _ => 0,
        }
    }
}

/// A draw's material: the fixed shading model's parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub surface: Surface,
    /// The base colour texture (a `gui-texture` handle; sRGB), multiplied by `color`.
    pub base: Option<u32>,
    /// A tangent-space normal map (a `gui-texture` handle; linear), used when the mesh has
    /// tangents.
    pub normal: Option<u32>,
    /// An ambient-occlusion map (a `gui-texture` handle; linear, its red channel, glTF's
    /// convention) multiplying the ambient light only (ADR-793).
    pub occlusion: Option<u32>,
    /// A detail tile (a `gui-texture` handle; linear, ADR-797), read `detail_scale` times
    /// across the UV square: red and green a tangent-space normal's x and y about
    /// [`DETAIL_FLAT`], laid over the surface's own ([`detail_normal`]) where the mesh has
    /// tangents; blue the cavity, 1 on the open surface falling to 0 in a pore, which damps
    /// the specular (the lights' and the surroundings') and nothing else ([`detail_specular`]). Not read by a `:hair`
    /// or `:strands` surface ([`Material::detail_texture`]).
    pub detail: Option<u32>,
    /// A skin's regions map (`:regions`, ADR-826), in its UVs: roughness (absolute), thickness for
    /// the scatter (0.7 the material's own), the detail tile's strength over two (0.5 the material's),
    /// oil for the coat (0.3 the material's); none: the material's values everywhere.
    pub regions: Option<u32>,
    /// How many times the detail tile repeats across the UV square, along u and along v.
    pub detail_scale: [f32; 2],
    /// How large the detail tile is on the surface, in the mesh's units (`:detail-size`, ADR-865): laid
    /// at that one size on every UV island by the mesh's [`Mesh::uv_span`] in place of
    /// `detail_scale`'s repeats, whatever room its layout gives each part. None: `detail_scale`.
    pub detail_size: Option<f32>,
    /// What the detail normal's slope is multiplied by: 0 none, 1 as baked.
    pub detail_strength: f32,
    /// How much of the cavity's damping the specular takes: 0 none, 1 all of it.
    pub detail_cavity: f32,
    /// Linear RGBA factor on the base colour.
    pub color: [f32; 4],
    /// 0 (mirror) … 1 (chalk).
    pub roughness: f32,
    /// The specular reflection's strength: its reflectance at normal incidence is
    /// `specular × SPECULAR_TO_F0`, rising toward 1 at grazing angles (Schlick, ADR-793).
    pub specular: f32,
    /// `[rough-a rough-b mix]`: two specular lobes, the material's roughness times `rough-a`
    /// weighted `mix` and times `rough-b` weighted `1 − mix`. None: [`SKIN_LOBES`] for skin,
    /// one lobe for any other surface ([`Material::lobes`]).
    pub lobes: Option<[f32; 3]>,
    /// How far light travels under a `:skin` surface, as a multiple of human skin's on a mesh
    /// measured in metres (ADR-794): it scales the mesh's curvature before the skin table is
    /// read. 0 is plain Lambert; a mesh in centimetres is 0.01. None: [`DEFAULT_SCATTER`].
    pub scatter: Option<f32>,
    /// `[strength roughness]`: a second, clear layer over the surface (ADR-795), a dielectric
    /// of [`COAT_F0`] reflecting the lights, the emitters and the surroundings at its own
    /// roughness, `strength` (0 … 1) of it: saliva on lips and teeth, the film over an eye.
    /// None: no coat. Not read by a `:hair` or `:strands` surface.
    pub coat: Option<[f32; 2]>,
    /// An `:eye` surface's optics (ADR-796). Read by no other surface.
    pub eye: Option<Eye>,
    /// The alpha under which a cutout texel is not drawn.
    pub cutoff: f32,
    /// Draw back faces too (their normals turned to face the viewer).
    pub double_sided: bool,
    /// Whether it casts a shadow from the scene's shadowed lights (ADR-788). A `:cutout` or
    /// `:blend` surface casts only where its alpha reaches `cutoff`.
    pub cast_shadow: bool,
    /// A `:strands` surface's width at the root and at the tip, metres ([`DEFAULT_STRAND_WIDTH`]).
    pub strand_width: [f32; 2],
    /// A `:hair` or `:strands` surface's two highlights' shifts along its normal, the first
    /// and the second (`:shift`; [`HAIR_SHIFT_PRIMARY`], [`HAIR_SHIFT_SECONDARY`]: ADR-799).
    pub hair_shift: [f32; 2],
    /// The second highlight's colour, linear RGB (`:sheen`); nil: the hair's own base colour.
    pub sheen: Option<[f32; 3]>,
    /// The albedo of what surrounds the surface, linear RGB (`:surroundings`, ADR-831): the share
    /// of its ambient that occlusion takes away comes back in part as light bounced off that
    /// colour (the GPU painter only; nil: occluded ambient is simply lost, as before).
    pub surroundings: Option<[f32; 3]>,
    /// How much of the lights' light the walls of the cavity the surface sits in hold (`:cavity`,
    /// 0 … 1, ADR-875): what its occlusion map takes from a light with no shadow map
    /// (`:occlusion-shadows`) comes back in part as that light bounced off its `:surroundings`,
    /// so a tooth deep in a mouth is dim and warm, not black (the GPU painter only; 0: none).
    pub cavity: f32,
    /// A cloth's sheen (`:sheen-cloth [r g b roughness]`, ADR-836): the colour of the soft light
    /// its fibres throw back at grazing angles, linear RGB, and the sheen's roughness (0.07 … 1);
    /// a standard, cutout or blended surface only, the GPU painter only. Nil: none.
    pub sheen_cloth: Option<[f32; 4]>,
    /// It shades skin under it at millimetres (`:contact-caster`, ADR-837): drawn also into the
    /// camera's casters-only depth view, which a skin's contact march reads (her own creases are
    /// never in it). The GPU painter only.
    pub contact_caster: bool,
    /// Its skin pressed by the scene's contacts (`:deform`, ADR-805).
    pub deform: bool,
    /// With `:deform` and a mesh with a cage: its skinned surface smoothed by Delta Mush, this many
    /// passes over its cage (`:mush`, ADR-951); 0 none.
    pub mush: u32,
    /// A garment (`:garment`, ADR-839): with `deform`, its vertices pushed out of the scene's garment
    /// contacts (her skin) on the GPU, each use counted as a fault (`gui/scene-push-outs`).
    pub garment: bool,
    /// Its mesh's `:cover` in force (`:covered`, ADR-839): pressed, each vertex stops the larger of its
    /// standoff and its cover short of the contact (her skin under the garment she wears now).
    pub covered: bool,
    /// The draw of the scene, by its index in `:draws`, whose skin carries this garment (`:carried-by`,
    /// ADR-846): each vertex its mesh pairs with that skin moves with it.
    pub carried_by: Option<usize>,
    /// Its second UV set read as the cloth's stretch, weft and warp, 1 at rest (`:stretch-from-uv2`,
    /// ADR-840): the detail tile opened by it.
    pub stretch_from_uv2: bool,
    /// A knit's cover at rest, 0 … 1 (`:knit-cover`, ADR-840; 0: none, opaque as drawn), and how many
    /// layers of it (`:knit-layers`, 1 or more: a lined cup 2); with the stretch, a blended garment's
    /// alpha.
    pub knit_cover: f32,
    pub knit_layers: f32,
    /// How far off her a knit may stand and still let her skin through (`:knit-contact`, metres;
    /// 3 mm by default), ADR-842: on an opaque garment the knit's opened cover is mixed toward what
    /// lies behind it only where the camera's view beneath the cloth finds a surface within this
    /// of it, fading to none at it, so only skin the cloth lies on shows.
    pub knit_contact: f32,
    /// How much of what the scene draws behind it shows through it, 0 … 1 (`:see-through`; 0, the
    /// default: none). The draw stays opaque (depth written, nothing sorted) and its lit colour is
    /// mixed by this share toward the colour already drawn at its pixel before the see-through
    /// draws: the scene's colour pass is split there (ADR-842), so no other see-through piece, a
    /// hem under a panel or a garment's own inside, is ever what shows. Not on a blended, hair or
    /// `:fibres` surface. The GPU painter only.
    pub see_through: f32,
    /// A diagnostic (`:show-stretch`, ADR-842): its albedo replaced by its cloth's stretch, live, a
    /// colour from slack (blue) through rest (white) to stretched (yellow, red), with fine strokes
    /// along the stronger stretch. The GPU painter only.
    pub show_stretch: bool,
    /// Lit by nothing (ADR-856, glTF's `KHR_materials_unlit`): its light is its `color` times its
    /// base texture, as radiance on the scale of `shade`'s (so a colour over 1 is brighter than a
    /// white card in a light of 1), through the exposure and the tone curve as everything is; no
    /// light, shadow, occlusion or reflection reaches it. A sky, a lit sign's face. With `:blend`
    /// it lays its light over what is behind it by its alpha (painted clouds over a sky).
    pub unlit: bool,
    /// Its `:occlusion` map is also the shadow of every light with no shadow map
    /// (`:occlusion-shadows`, ADR-871): such a light is scaled by the map's red where it falls on
    /// this surface. For a surface inside a body (teeth, a tongue) that a fill or a rim with no
    /// map would light straight through the head. The GPU painter only; without a map, nothing.
    pub occlusion_shadows: bool,
    /// Whether it looks through the camera's depth view for what stands a few centimetres
    /// between it and each light, and along its reflection (`:contact-shadows`, true by default;
    /// ADR-818's marches, ADR-878). False for a surface that lies under something that view
    /// does not hold and that hides it (a scalp's cap under `:fibres` hair): the marches, 12
    /// steps a light a fragment, found nothing there to shade it by. The GPU painter only;
    /// skin makes its own march (ADR-837) and is not asked.
    pub contact_shadows: bool,
    /// Whether a shaped light's diffuse light on it is worked out at its vertices and carried
    /// between them (`:vertex-lit`, ADR-979), for a large smooth surface (a studio's backdrop, a
    /// floor): the polygon integral is the dearest thing a plain fragment does, and over such a
    /// surface it hardly changes from one pixel to the next. Its shadows stay a pixel's own. The
    /// first `VERTEX_LIT` lights; not skin, hair, fibres or an eye. The GPU painter only.
    pub vertex_lit: bool,
    /// Drawn round the eye at the far plane (ADR-856, `:unlit` only): its model's turn and scale
    /// place it about the eye wherever the eye is, its translation is not used, and it is written
    /// at the far plane's depth, behind everything and never clipped: a sky's dome.
    pub distant: bool,
    /// A `:fibres` surface (ADR-813): a `:strands` mesh at its real width, its coverage of a
    /// pixel worked out exactly and blended, the three nearest layers a pixel lit (TressFX
    /// ShortCut).
    pub fibres: bool,
    /// Planes its strands never pass (`:clamp-planes`, ADR-813): each `[nx ny nz offset]`,
    /// its unit normal toward the side the strands keep to and `normal · point` of a point on it,
    /// at most [`MAX_CLAMP_PLANES`]. Strands of a `:strands` or `:fibres` surface reaching into a
    /// plane's band are flattened onto it ([`clamped_strand`]): hair laid on glass.
    pub clamp_planes: Vec<[f32; 4]>,
    /// A `:fibres` surface's `:density`: how much of its baked hair count (`_VISIBILITY`) tints
    /// and dims the light reaching a strand, 0 none; 0.4 by default (ADR-813).
    pub fibre_density: f32,
    /// A `:fibres` surface's `:shadow-keep`: the share of the light one of its strands blocks where it
    /// crosses a shadow map's texel, 0 … 1; each shadow fragment is kept that often (stochastic
    /// transparent shadows), so thin hair casts a faint shadow and only overlapping layers a full one
    /// ([`DEFAULT_FIBRE_SHADOW_KEEP`] without one; ADR-813 d).
    pub fibre_shadow_keep: f32,
    /// A `:fibres` surface's look (ADR-825), each a material key with these defaults:
    /// `:scatter-strength` (1) the light scattered through many fibres; `:scatter-depth` (0.5) how much
    /// darker and deeper in colour that light is where the strand is shaded (its colour raised to
    /// depth times the shaded share); `:colour-spread` (0.2) each strand's lightness times 1 ± it;
    /// `:tip-lighten` (0) its last third lightened toward its tip by up to it; `:cuticle-tilt`
    /// (0.035 rad) where its highlights sit; `:roughness-spread` (0.3) each strand's roughness
    /// within 1 ± half of it; `:absorption` (40 a metre) how fast light dims through hair;
    /// `:scatter-through` (0, ADR-881) the share of the light a fibre does not pass straight that
    /// it scatters on through the hair, times its albedo, rather than absorbs (`fibre_cut[3]`).
    pub fibre_look: [f32; 4],
    pub fibre_cut: [f32; 4],
    /// A `:fibres` surface's `:back-scatter` (ADR-882, 0 none … 2; 1 by default, ADR-914): how
    /// much of Zinke's dual scattering's backscatter it adds, the light the fibres behind a strand
    /// send back toward its light, each fibre's forward and backward shares of its melanins summed
    /// over them; 1 is as much as they send. Fair and red hair take their body colour from it;
    /// dark hair, passing little, hardly changes.
    pub back_scatter: f32,
    /// A `:fibres` surface's `:strand-lod` (ADR-881): drawn by the camera as a share of its strands
    /// each that much wider when they are thinner than this many pixels on screen
    /// ([`strand_share`]): `true` is [`STRAND_LOD_PIXELS`], a number its own width (2–3 thins
    /// hair seen at a bench's distance, where its strands are about a pixel and a half); 0 (or
    /// false): every strand at its own width.
    pub strand_lod: f32,
    /// How far it is seen from, as the app judges it (`:map-level`, ADR-969): 0 near, its maps
    /// held whole; 1, 2 and 3 its maps of more than 1024² held from 1024², 512² and 256² down.
    /// The GPU painter's alone; the path tracer reads every map whole.
    pub map_level: u8,
    /// Whether its strands are kept out of the scene's `:keep-off` capsules (`:keep-off true`,
    /// ADR-890 as amended): a head's hair is, her lashes and brows are not.
    pub keep_off: bool,
    /// A `:fibres` surface's melanin map (`:melanin-map`, ADR-880): a `:data` texture handle, read
    /// at (the strand's own value `_STRAND` across, its place from the root down), each texel
    /// `[melanin redness dye roughness]` changing the material's pigment there
    /// ([`MELANIN_MAP_NEUTRAL`] changes nothing); none: every strand the material's colour.
    pub melanin_map: Option<u32>,
    /// A `:fibres` surface's dye (`:dye-color`, ADR-880): linear [r g b], the colour a hair of
    /// that dye alone would be, its absorption added where the melanin map's dye channel says;
    /// none: no dye.
    pub dye_color: Option<[f32; 3]>,
    /// A skin's expression wrinkles (`:wrinkles`, ADR-817): normal maps laid over its own by eight
    /// zones' masks and weights ([`Wrinkles`]), or none.
    pub wrinkles: Option<Wrinkles>,
    /// A skin's flush (`:flush`, ADR-876): blood shown in its colour by four zones' weights a
    /// frame ([`Flush`]), or none.
    pub flush: Option<Flush>,
}

/// A melanin map's texel that changes nothing (ADR-880): melanin ×1 (128: 4·(r/256)²), no
/// redness shift (128), no dye (0), roughness ×1 (128: 2^((a − 128)/64)).
pub const MELANIN_MAP_NEUTRAL: [u8; 4] = [128, 128, 0, 128];

/// How far off her a knit may stand and still let her skin through (ADR-842): 3 mm.
pub const DEFAULT_KNIT_CONTACT: f32 = 0.003;

impl Material {
    /// Whether it is an opaque knit that lets the skin it lies on show through its opened loops
    /// (ADR-842): its stretch read and a knit cover, on a surface drawn opaque.
    pub fn knit_through(&self) -> bool {
        self.stretch_from_uv2
            && self.knit_cover > 0.0
            && !self.fibres
            && !matches!(
                self.surface,
                Surface::Blend | Surface::Hair | Surface::Strands
            )
    }
}

impl Default for Material {
    fn default() -> Self {
        Material {
            surface: Surface::Standard,
            base: None,
            normal: None,
            occlusion: None,
            detail: None,
            regions: None,
            detail_scale: [1.0, 1.0],
            detail_size: None,
            detail_strength: DEFAULT_DETAIL_STRENGTH,
            detail_cavity: DEFAULT_DETAIL_CAVITY,
            color: [1.0, 1.0, 1.0, 1.0],
            roughness: 0.6,
            specular: 0.5,
            lobes: None,
            scatter: None,
            coat: None,
            eye: None,
            cutoff: 0.5,
            double_sided: false,
            cast_shadow: true,
            strand_width: DEFAULT_STRAND_WIDTH,
            hair_shift: [HAIR_SHIFT_PRIMARY, HAIR_SHIFT_SECONDARY],
            sheen: None,
            surroundings: None,
            cavity: 0.0,
            sheen_cloth: None,
            contact_caster: false,
            deform: false,
            mush: 0,
            garment: false,
            covered: false,
            carried_by: None,
            stretch_from_uv2: false,
            knit_cover: 0.0,
            knit_layers: 1.0,
            knit_contact: DEFAULT_KNIT_CONTACT,
            see_through: 0.0,
            show_stretch: false,
            unlit: false,
            occlusion_shadows: false,
            contact_shadows: true,
            vertex_lit: false,
            distant: false,
            fibres: false,
            clamp_planes: Vec::new(),
            fibre_density: 0.4,
            fibre_shadow_keep: DEFAULT_FIBRE_SHADOW_KEEP,
            fibre_look: [1.0, 0.5, 0.2, 0.0],
            fibre_cut: [0.035, 0.3, 40.0, 0.0],
            back_scatter: 1.0,
            strand_lod: 0.0,
            map_level: 0,
            keep_off: false,
            melanin_map: None,
            dye_color: None,
            wrinkles: None,
            flush: None,
        }
    }
}

impl Material {
    /// Its specular lobes, `[rough-a rough-b mix]`: the ones it names, else skin's two
    /// ([`SKIN_LOBES`]) for a `:skin` surface and one for any other.
    pub fn lobes(&self) -> [f32; 3] {
        self.lobes.unwrap_or(if self.surface == Surface::Skin {
            SKIN_LOBES
        } else {
            [1.0, 1.0, 1.0]
        })
    }

    /// Its reflectance at normal incidence.
    pub fn f0(&self) -> f32 {
        (self.specular * SPECULAR_TO_F0).clamp(0.0, 1.0)
    }

    /// What a mesh's curvature (1 over its radius in the mesh's units) is multiplied by to read
    /// the skin table, whose curvatures are per millimetre: its `:scatter` over the millimetres
    /// in a unit. Both painters multiply by this one number (the GPU's rides in `DrawU`).
    pub fn scatter_scale(&self) -> f32 {
        self.scatter
            .unwrap_or(DEFAULT_SCATTER)
            .clamp(0.0, MAX_SCATTER)
            / SKIN_MILLIMETRES_PER_UNIT
    }

    /// The detail tile it is drawn with (ADR-797): its `:detail`, but none for a `:hair` or
    /// `:strands` surface, whose tangents are its strands and whose light is not this model's.
    /// Both painters ask here, so neither reads a tile the other does not.
    pub fn detail_texture(&self) -> Option<u32> {
        match self.surface {
            Surface::Hair | Surface::Strands => None,
            Surface::Skin | Surface::Standard | Surface::Cutout | Surface::Blend | Surface::Eye => {
                self.detail
            }
        }
    }

    /// Its eyes' optics (ADR-796): its `:eye`, on an `:eye` surface only. Both painters ask
    /// here, so no other surface pays for a key it does not read.
    pub fn eye_optics(&self) -> Option<&Eye> {
        match self.surface {
            Surface::Eye => self.eye.as_ref().filter(|eye| !eye.eyes.is_empty()),
            _ => None,
        }
    }
}

/// What kind of light a [`Light`] is (ADR-788).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    /// From infinitely far, the same everywhere: the sun, the sky through a window.
    Directional,
    /// From a point, every way, falling off with the square of the distance: a bare bulb.
    Point,
    /// A point light held to a cone: a lamp with a shade, a torch.
    Spot,
}

/// A light's shadow map, as its `:shadow` asked for it (ADR-788).
#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    /// The map's side in texels (each cube face's, for a point light).
    pub resolution: u32,
    /// How far, in texels, a receiver is moved toward the light (times one plus its slope to
    /// the light) before it is compared: against acne.
    pub bias: f32,
    /// How far, in texels, a receiver is moved along its normal before it is compared: against
    /// acne at grazing light, without the shadow leaving its caster.
    pub normal_bias: f32,
    /// A directional light's map covers a sphere of this radius about `center` (metres); none
    /// fits it to the scene's bounds every frame.
    pub extent: Option<f32>,
    pub center: Option<[f32; 3]>,
    /// A spot or point light's near plane (metres).
    pub near: f32,
    /// How soft the shadow's edge is, in metres at the receiver: the radius its filter reads
    /// over (ADR-788), or with the light's `size`/`angle` the most its penumbra grows to
    /// (ADR-793; `DEFAULT_SOFTNESS` texels with a size and no softness). 0 without a size keeps
    /// the tight 3×3 filter: a hard edge as sharp as the map allows.
    pub softness: f32,
    /// How many maps a directional light's shadow is cut into along the camera's view (ADR-899,
    /// cascades): 1 (the default) is one map over its `extent` or the scene, as before; 2 …
    /// [`MAX_CASCADES`] each cover a slice of the view, the nearest the smallest and sharpest.
    pub cascades: u32,
    /// Where the cascades' slices end, from evenly spaced (0) to each as many times deeper as
    /// the one before (1): Zhang's practical split scheme's blend ([`cascade_splits`]).
    pub split: f32,
    /// How far from the camera the cascades reach (metres); none: to the farthest point of the
    /// scene's bounds, within the camera's far plane.
    pub distance: Option<f32>,
}

impl Default for Shadow {
    fn default() -> Self {
        Shadow {
            resolution: DEFAULT_SHADOW_SIDE,
            bias: DEFAULT_SHADOW_BIAS,
            normal_bias: DEFAULT_SHADOW_NORMAL_BIAS,
            extent: None,
            center: None,
            near: DEFAULT_SHADOW_NEAR,
            softness: 0.0,
            cascades: 1,
            split: DEFAULT_CASCADE_SPLIT,
            distance: None,
        }
    }
}

/// A scene's ambient occlusion: how much of the ambient light (`sky`, `ground`) reaches a
/// surface past what is round it, read from the camera's depth of the scene's shadow-casting
/// draws (screen-space: folds, creases, corners and contact, deepening as the shapes move).
/// `radius` is how far round a point it looks, in metres; `strength` how dark a fully enclosed
/// point gets, 0 … 1. Lights are not touched: they have their shadows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientOcclusion {
    pub radius: f32,
    pub strength: f32,
}

/// A scene's ground-truth ambient occlusion (`:gtao`, ADR-885; Jimenez, Wu, Pesce and Jarabo,
/// "Practical Real-Time Strategies for Accurate Indirect Occlusion", SIGGRAPH 2016): how much of
/// the ambient and probe light reaches each point past what stands round it, integrated over the
/// horizons a pass finds in the camera's depth view (`gpu/gtao.rs`), rather than read from a few
/// fixed taps at the fragment ([`AmbientOcclusion`]). `radius` is how far round a point it looks,
/// in metres (under the chin, between an arm and the body: a fifth of a metre by default);
/// `strength` how much of the occlusion found is kept, 0 … 1. What it leaves is given back by the
/// surface's own colour, GTAO's multi-bounce fit, and lights are not touched: they have their
/// shadows and contact shadows. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gtao {
    pub radius: f32,
    pub strength: f32,
}

impl Default for Gtao {
    fn default() -> Gtao {
        Gtao {
            radius: 0.2,
            strength: 1.0,
        }
    }
}

/// The most `:keep-off` capsules a scene takes (ADR-890): 128 since a face's guards joined a
/// hair rig's body (41 capsules), some 20 small balls a side that hug a laughing cheek within a
/// few millimetres; at 48 there was room for three a side, too big to follow it.
pub const KEEP_OFF_MOST: usize = 128;

/// A scene's contact shadows (`:contact-shadows`, ADR-885): every light's march through the
/// camera's depth view toward it (ADR-818), `reach` metres long, made whether or not the scene
/// has `:ambient-occlusion` (which turned them on with it, at [`CONTACT_REACH`]). With
/// `:subsurface` as well, a skin's march reads the whole of that view, so a hand on a thigh or a
/// chin over a neck shades the skin under it; the scattering softens the line ADR-818's
/// amendment saw drawn sharp. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactShadows {
    pub reach: f32,
}

impl Default for ContactShadows {
    fn default() -> ContactShadows {
        ContactShadows {
            reach: CONTACT_REACH,
        }
    }
}

/// How far toward a light a contact shadow's march looks, in metres, when `:contact-shadows`
/// names no reach, and the reach `:ambient-occlusion` gives its marches (ADR-818: 3 cm since her
/// mouth). The shader's `CONTACT_REACH`.
pub const CONTACT_REACH: f32 = 0.03;

/// A scene's screen-space reflections (`:ssr`, ADR-897): what a glossy surface reflects of the
/// scene's own geometry, found by marching the reflected ray through the camera's depth view (the
/// shadow plan's `occlusion` view) and read from the last frame's seen light where it lands, seen
/// through last frame's camera. Where the ray leaves the view, hits nothing within `reach`, or the
/// last frame did not see where it hit, the reflection is the environment's (or the probes', or
/// the ambient's) as without it. `roughness_cutoff` is the roughness past which a lobe reflects
/// nothing of the screen (it fades in over the cutoff's lower half); `reach` how far the ray
/// looks, in metres; `steps` how many steps it marches before refining a hit by halving. The GPU
/// painter's alone (the path tracer traces every reflection).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ssr {
    pub roughness_cutoff: f32,
    pub reach: f32,
    pub steps: u32,
}

impl Default for Ssr {
    fn default() -> Ssr {
        Ssr {
            roughness_cutoff: 0.4,
            reach: 4.0,
            steps: 32,
        }
    }
}

/// A scene's screen-space global illumination (`:ssgi`, ADR-898): the light the scene's own
/// surfaces throw onto each other, as far as the camera sees them. A pass over the camera's depth
/// view (the shadow plan's `occlusion` view, `gpu/ssgi.rs`) finds, round each point and within
/// `radius` metres, which of its hemisphere's sectors the surfaces in that view cover (Therrien,
/// Levesque and Gilet's visibility bitmask, 2023), and gathers what the last frame saw of each one
/// that faces it, cosine-weighted; the colour pass takes that light in place of the ambient's and
/// the probes' over the sectors it found covered, times the surface's own colour. `strength`
/// (0 … 1) is how much of that replacement is made. Nothing off the screen bounces, and the first
/// frame (holding no last frame) is drawn as without it. The GPU painter's alone (the path
/// tracer traces every bounce).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ssgi {
    pub radius: f32,
    pub strength: f32,
}

impl Default for Ssgi {
    fn default() -> Ssgi {
        Ssgi {
            radius: 1.0,
            strength: 1.0,
        }
    }
}

/// A scene's participating medium (`:fog`, ADR-900): air that scatters and absorbs light, so a
/// lamp's light shows as a lit cone, a window's light falls in shafts and a far wall fades. A
/// uniform medium `density` per metre (its extinction), of which `albedo` (each channel 0 … 1) is
/// scattered and the rest absorbed, by Henyey and Greenstein's phase with `anisotropy` (−1 back …
/// 1 forward); above `height` metres its density falls off by `exp(−falloff × metres above)`
/// (`falloff` 0: the same everywhere), and it glows by `emission` (radiance a metre where it is at
/// its full density). The GPU painter draws it by a froxel grid (`gpu/fog.rs`): every scene light
/// through its shadow maps, and the ambient light, scattered into each froxel, integrated front to
/// back, and read by every surface, hair, fibre and the environment's backdrop at its depth. The
/// GPU painter's alone (the path tracer has no medium).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fog {
    pub density: f32,
    pub albedo: [f32; 3],
    pub anisotropy: f32,
    pub height: f32,
    pub falloff: f32,
    pub emission: [f32; 3],
}

impl Default for Fog {
    /// `:fog true`: a light haze, a twentieth of the light lost every metre, scattered whole and
    /// a little forward, the same at every height
    fn default() -> Fog {
        Fog {
            density: 0.05,
            albedo: [1.0; 3],
            anisotropy: 0.2,
            height: 0.0,
            falloff: 0.0,
            emission: [0.0; 3],
        }
    }
}

/// Where a scene's depth of field is focused (`:depth-of-field`'s `:focus`, ADR-902).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Focus {
    /// This many metres from the camera, along its axis.
    Distance(f32),
    /// At this point in the world: its distance along the camera's axis, each frame.
    Point([f32; 3]),
    /// At what the middle of the picture shows, each frame (its depth there).
    Auto,
}

/// A scene's depth of field (`:depth-of-field`, ADR-902): a thin lens's blur of what lies off its
/// focus. A lens of `aperture` (its f-number) and of the focal length the camera's field of view
/// gives on a sensor `sensor` millimetres wide (36: full frame) is focused at `focus`; a point `d`
/// metres along the axis is drawn as a disc ([`DepthOfField::blur_radius`]) by the thin lens with
/// the picture's own magnification, shaped by `blades` (0: round, 3 … 16: that polygon). The GPU
/// painter draws it by a gather over the picture's light and the camera's depth view
/// (`gpu/depth_of_field.rs`); the path tracer by sampling the lens itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthOfField {
    pub focus: Focus,
    pub aperture: f32,
    pub sensor: f32,
    pub blades: u32,
}

impl Default for DepthOfField {
    /// `:depth-of-field true`: focused on the middle of the picture at f/2.8 on a full-frame sensor,
    /// round
    fn default() -> DepthOfField {
        DepthOfField {
            focus: Focus::Auto,
            aperture: 2.8,
            sensor: 36.0,
            blades: 0,
        }
    }
}

impl DepthOfField {
    /// The projection's scale across the picture: one over the tangent of half the horizontal
    /// field of view, the length of the first row of `view_proj` (a rigid view times a
    /// perspective's, its jitter's share negligible).
    pub fn focal_scale(view_proj: &[f32; 16]) -> f32 {
        (view_proj[0] * view_proj[0] + view_proj[4] * view_proj[4] + view_proj[8] * view_proj[8])
            .sqrt()
    }

    /// The lens's focal length in metres: the sensor's half width times `focal_scale`.
    pub fn focal_length(&self, view_proj: &[f32; 16]) -> f32 {
        self.sensor / 1000.0 * 0.5 * Self::focal_scale(view_proj)
    }

    /// The aperture's diameter in metres: the focal length over the f-number.
    pub fn aperture_diameter(&self, view_proj: &[f32; 16]) -> f32 {
        self.focal_length(view_proj) / self.aperture
    }

    /// How far `point` lies along the camera's axis (`view_proj`'s w).
    pub fn axial_distance(view_proj: &[f32; 16], point: [f32; 3]) -> f32 {
        view_proj[3] * point[0] + view_proj[7] * point[1] + view_proj[11] * point[2] + view_proj[15]
    }

    /// The focus distance in metres, or none for `Focus::Auto` (read from the picture's middle).
    pub fn focus_distance(&self, view_proj: &[f32; 16]) -> Option<f32> {
        match self.focus {
            Focus::Distance(metres) => Some(metres),
            Focus::Point(point) => Some(Self::axial_distance(view_proj, point).max(1e-3)),
            Focus::Auto => None,
        }
    }

    /// Pixels a metre: a point at `distance` metres along the axis blurs to a disc of radius
    /// `blur_scale × (1 / focus − 1 / distance)` pixels in a picture `width` pixels wide. The thin
    /// lens's disc on the focus plane, the aperture times `|d − s| / d`, seen at the picture's scale
    /// there, `focal_scale × width / (2 s)` pixels a metre: its radius
    /// `A × focal_scale × width / 4 × (1 / s − 1 / d)`, positive behind the focus, negative before.
    pub fn blur_scale(&self, view_proj: &[f32; 16], width: u32) -> f32 {
        self.aperture_diameter(view_proj) * Self::focal_scale(view_proj) * width as f32 / 4.0
    }

    /// The signed radius in pixels a point `distance` metres along the axis blurs to, focused at
    /// `focus` metres ([`DepthOfField::blur_scale`]).
    pub fn blur_radius(&self, view_proj: &[f32; 16], width: u32, focus: f32, distance: f32) -> f32 {
        self.blur_scale(view_proj, width) * (1.0 / focus - 1.0 / distance)
    }
}

/// A scene's motion blur (`:motion-blur`, ADR-903): what moves smeared along its motion over the
/// time the shutter is open. `shutter` is that time as a share of the frame's (0 … 1: 0.5 is a
/// film camera's 180° shutter, 1 the whole frame); a surface that moved `v` pixels since the last
/// frame is drawn as a streak `shutter × v` pixels long centred on where it is now. A physical
/// camera's exposure time `t` at `f` frames a second is the share `t × f`. The GPU painter draws
/// it by a gather along each pixel's motion (`gpu/motion_blur.rs`); the path tracer does not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionBlur {
    pub shutter: f32,
}

impl Default for MotionBlur {
    /// `:motion-blur true`: a 180° shutter, open half the frame
    fn default() -> MotionBlur {
        MotionBlur { shutter: 0.5 }
    }
}

/// A scene's physical camera (`:physical-camera`, ADR-904): the light reaching its sensor exposed as a
/// camera of this ISO, shutter time (seconds) and aperture (f-number) exposes it, so lights given
/// in physical units (a sun of 100 000 lux, a lamp of 800 lumens) read as a photograph of them
/// does. By the standard EV100 = log₂(N² / t × 100 / ISO) and Lagarde and de Rousiers' exposure
/// 1 / (1.2 × 2^EV100) ("Moving Frostbite to PBR", 2014: a sensor's saturation-based speed with
/// its lens's 0.65 transmission). The camera's exposure multiplies the scene's `exposure`, which
/// keeps its meaning (a scale on the light; 1 leaves the camera's). Its aperture is
/// `:depth-of-field`'s and its shutter `:motion-blur`'s (the share `shutter × frame_rate`): one
/// lens, read once ([`PhysicalCamera::shutter_share`]). The GPU painter's and the path tracer's; the
/// scene's `exposure` multiplies it, as compensation (ADR-909).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalCamera {
    pub iso: f32,
    /// Seconds the shutter is open.
    pub shutter: f32,
    /// The f-number.
    pub aperture: f32,
    /// Frames a second: what turns the shutter's time into `:motion-blur`'s share of a frame.
    pub frame_rate: f32,
}

impl Default for PhysicalCamera {
    /// `:physical-camera true`: ISO 100, 1/60 s at f/2.8 and 30 frames a second, so its aperture is
    /// `:depth-of-field true`'s and its shutter `:motion-blur true`'s half a frame
    fn default() -> PhysicalCamera {
        PhysicalCamera {
            iso: 100.0,
            shutter: 1.0 / 60.0,
            aperture: 2.8,
            frame_rate: 30.0,
        }
    }
}

impl PhysicalCamera {
    /// The exposure value at ISO 100: log₂(N² / t × 100 / ISO).
    pub fn ev100(&self) -> f32 {
        (self.aperture * self.aperture / self.shutter * 100.0 / self.iso).log2()
    }

    /// The scale on the light this camera exposes by: 1 / (1.2 × 2^EV100), which is
    /// t × ISO / (120 × N²).
    pub fn exposure(&self) -> f32 {
        self.shutter * self.iso / (120.0 * self.aperture * self.aperture)
    }

    /// The share of a frame the shutter is open, `:motion-blur`'s `:shutter`: its time times the
    /// frame rate.
    pub fn shutter_share(&self) -> f32 {
        self.shutter * self.frame_rate
    }
}

/// A scene's auto exposure (`:auto-exposure`, ADR-905): the eye's adaptation to the light it sees,
/// as Unreal's and HDRP's histogram metering gives it. Each frame the picture's levels (log₂ of
/// each pixel's luminance) are counted into a histogram, the darkest `low` and brightest `1 −
/// high` shares of it left out, and the rest averaged; the exposure that shows that average at
/// middle grey (0.18), `compensation` stops brighter, held to `min` … `max` EV100, is what the
/// picture adapts toward: by 1 − e^(−rate × time step) a frame, `brighter` the rate when the scene
/// got brighter and `darker` when it got darker (both a second). The first frame snaps to it, as
/// does an accumulated still. It multiplies the light after `exposure` and the physical camera's
/// (which stay its pre-exposure, keeping bright light in the light target's range), before the
/// local exposure and the curve. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoExposure {
    pub compensation: f32,
    pub min: f32,
    pub max: f32,
    pub low: f32,
    pub high: f32,
    pub brighter: f32,
    pub darker: f32,
}

impl Default for AutoExposure {
    /// `:auto-exposure true`: metered to middle grey over the middle 80 % of the picture's light,
    /// EV100 −10 … 20 (no limit a room or a sunny street reaches), adapting to brighter light at 3
    /// a second and to darker at 1, as Unreal's defaults
    fn default() -> AutoExposure {
        AutoExposure {
            compensation: 0.0,
            min: -10.0,
            max: 20.0,
            low: 0.1,
            high: 0.9,
            brighter: 3.0,
            darker: 1.0,
        }
    }
}

/// A scene's film grain (`:film-grain`, ADR-906): the displayed light moved by a noise of mean 0
/// whose standard deviation is `intensity` of it (0 … 1), less in the highlights by `response` ×
/// its luminance (0 … 1: 1 none in white), one noise a cell of `size` pixels (1 … 8), new every
/// frame. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilmGrain {
    pub intensity: f32,
    pub response: f32,
    pub size: f32,
}

impl Default for FilmGrain {
    /// `:film-grain true`: a fine grain, 5 % of the light, fading by four fifths toward white
    fn default() -> FilmGrain {
        FilmGrain {
            intensity: 0.05,
            response: 0.8,
            size: 1.0,
        }
    }
}

/// A scene's chromatic aberration (`:chromatic-aberration`, ADR-906): a lens's lateral colour,
/// red drawn larger and blue smaller about the picture's middle, each moved `intensity` pixels at
/// a corner (0 … 32), in proportion to the distance from the middle. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChromaticAberration {
    pub intensity: f32,
}

impl Default for ChromaticAberration {
    /// `:chromatic-aberration true`: 2 pixels at a corner
    fn default() -> ChromaticAberration {
        ChromaticAberration { intensity: 2.0 }
    }
}

/// A scene's vignette (`:vignette`, ADR-906): the light falling off toward the picture's edge
/// as a lens's natural vignetting does, by cos⁴ of the angle whose tangent is `intensity` (0 … 4)
/// times the distance from the middle over half the diagonal. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vignette {
    pub intensity: f32,
}

impl Default for Vignette {
    /// `:vignette true`: the corners at 1 / 1.36², about 0.54 of the middle
    fn default() -> Vignette {
        Vignette { intensity: 0.6 }
    }
}

/// A scene's lens flare (`:lens-flare`, ADR-906): the bloom's glow (`:bloom`'s, or a chain made
/// at its defaults and not itself added) reflected through the picture's middle as `ghosts`
/// (0 … 8) tinted ghosts and read round a ring as a halo by `halo` (0 … 4), the whole added to
/// the light by `intensity` (0 … 4) before it is toned. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensFlare {
    pub intensity: f32,
    pub ghosts: u32,
    pub halo: f32,
}

impl Default for LensFlare {
    /// `:lens-flare true`: four ghosts and a halo at half their strength, a fifth of the glow
    fn default() -> LensFlare {
        LensFlare {
            intensity: 0.2,
            ghosts: 4,
            halo: 0.5,
        }
    }
}

/// A scene's local exposure (`:local-exposure`, ADR-857): the eye's local adaptation. Each pixel's
/// exposure is moved from the scene's `exposure` by the log luminance round it (a bilateral grid
/// of the last frame's, blurred, blended with a wide Gaussian of it: Chen, Paris and Durand 2007,
/// in *Ghost of Tsushima*'s form), so a window bright by five stops keeps its colour while the
/// room stays as metered. In stops about middle grey (log₂ 0.18 after `exposure`), with `base`
/// that local average: the picture's `base` is moved toward middle grey by `highlights` above it
/// and `shadows` below it (1: global toning), its detail about `base` kept by `detail`; `blur` is
/// the wide Gaussian's share of `base` (against the grid's ringing on soft gradients). The GPU
/// painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalExposure {
    pub highlights: f32,
    pub shadows: f32,
    pub detail: f32,
    pub blur: f32,
}

impl Default for LocalExposure {
    fn default() -> LocalExposure {
        LocalExposure {
            highlights: 0.5,
            shadows: 0.85,
            detail: 1.0,
            blur: 0.6,
        }
    }
}

/// A scene's bloom (`:bloom`, ADR-860): the light above `threshold` stops over middle grey (after
/// `exposure`), let in by a soft `knee` (a share of the threshold either side of it), spread by
/// a chain of ever wider blurs whose coarser levels count by `radius` (0 … 1: a tight glow … a
/// wide one), and added to the light by `intensity` before it is toned. The GPU painter's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bloom {
    pub threshold: f32,
    pub knee: f32,
    pub intensity: f32,
    pub radius: f32,
}

impl Default for Bloom {
    fn default() -> Bloom {
        Bloom {
            threshold: 3.0,
            knee: 0.5,
            intensity: 0.1,
            radius: 0.7,
        }
    }
}

/// The most probes a scene's `:probes` grid holds (ADR-861): 8192 × 9 texels of 16 bytes is
/// 1.2 MB on the card, a large room at a probe every half metre.
pub const MAX_PROBES: usize = 8192;

/// A scene's bounced light (`:probes`, ADR-861): a regular grid of irradiance probes, each the
/// nine L2 SH coefficients of the light arriving at it (`:ambient-sh`'s order and basis,
/// [`sh_irradiance`]), so the ambient a surface gets depends on where it stands as well as on
/// which way it faces. Probe `x + nx (y + ny z)` stands at `origin + (x, y, z) × spacing`, its
/// coefficients at `sh[27 i ..]`, `r g b` each. A point inside `reach` (`[x0 y0 z0 x1 y1 z1]`)
/// takes its eight probes' light ([`probe_coefficients`]); outside it, the scene's ambient as
/// before. The GPU painter's alone.
#[derive(Clone, Debug, PartialEq)]
pub struct Probes {
    pub origin: [f32; 3],
    pub spacing: [f32; 3],
    pub counts: [u32; 3],
    pub sh: Arc<[f32]>,
    /// A second grid of the same counts (`:next`, ADR-862), and how far each coefficient is drawn
    /// from `sh`'s toward it (`mix`, 0 … 1): a game blends between two bakes, frame by frame.
    pub next: Option<Arc<[f32]>>,
    pub mix: f32,
    /// Metres a point is moved along its surface's normal before it looks its probes up.
    pub bias: f32,
    pub reach: [f32; 6],
    /// The scene's own lights' share of the grid, worked out on the card each frame from the
    /// rays the game cast once (`:relight`, ADR-948), added to `sh` (and to `next`'s): what the
    /// game bakes then leaves the scene's lights out.
    pub relight: Option<Arc<Relight>>,
    /// What each probe sees round it (`:moments`, ADR-950): `PROBE_MOMENT_FLOATS` numbers a
    /// probe, its `PROBE_MOMENT_SIDE`² octahedral texels (`octahedral_texel`) row by row, each
    /// the mean distance its rays that way travel and the mean of its square
    /// (`probe_moments`); a probe whose first mean is below 0 stands inside a solid and lights
    /// nothing. Each probe's weight at a point is then times its `probe_visibility` there.
    pub moments: Option<Arc<[f32]>>,
}

/// Texels along each side of a probe's octahedral map of distances (ADR-950): a quarter of
/// DDGI's 16 × 16, a grid of probes a metre apart needing no finer.
pub const PROBE_MOMENT_SIDE: usize = 8;

/// Numbers a probe's distance moments hold (ADR-950): two a texel, the mean and the mean square.
pub const PROBE_MOMENT_FLOATS: usize = PROBE_MOMENT_SIDE * PROBE_MOMENT_SIDE * 2;

/// How sharply a probe's ray counts toward a texel of its moments by the cosine between them
/// (ADR-950), DDGI's depth sharpness.
pub const PROBE_MOMENT_SHARPNESS: f32 = 50.0;

/// The least a free probe weighs at a point by its visibility (ADR-950): a cell its probes all
/// see past never goes dark.
pub const PROBE_LEAST_VISIBLE: f32 = 0.05;

/// The way `direction` (unit) folded onto the octahedron and spread over the square, each of
/// `u v` 0 … 1, y up (ADR-950): the upper hemisphere the square's inner diamond, the lower its
/// corners.
pub fn octahedral_square(direction: [f32; 3]) -> [f32; 2] {
    let sum = direction[0].abs() + direction[1].abs() + direction[2].abs();
    let (x, z) = if sum > 0.0 {
        (direction[0] / sum, direction[2] / sum)
    } else {
        (0.0, 0.0)
    };
    let (x, z) = if direction[1] < 0.0 {
        (
            (1.0 - z.abs()) * if x >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - x.abs()) * if z >= 0.0 { 1.0 } else { -1.0 },
        )
    } else {
        (x, z)
    };
    [x * 0.5 + 0.5, z * 0.5 + 0.5]
}

/// The unit way the octahedral square's point `u v` (0 … 1 each) stands for (ADR-950): the
/// inverse of `octahedral_square`.
pub fn octahedral_direction(square: [f32; 2]) -> [f32; 3] {
    let (x, z) = (square[0] * 2.0 - 1.0, square[1] * 2.0 - 1.0);
    let y = 1.0 - x.abs() - z.abs();
    let (x, z) = if y < 0.0 {
        (
            (1.0 - z.abs()) * if x >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - x.abs()) * if z >= 0.0 { 1.0 } else { -1.0 },
        )
    } else {
        (x, z)
    };
    normalize([x, y, z])
}

/// The four texels of a probe's moments (`PROBE_MOMENT_SIDE`² row by row) the way `direction`
/// reads, and each one's bilinear share (ADR-950): between the texels' centres, held to the
/// square's edge at its rim. The shader's `probe_moment_taps`.
pub fn probe_moment_taps(direction: [f32; 3]) -> ([usize; 4], [f32; 4]) {
    let side = PROBE_MOMENT_SIDE as f32;
    let square = octahedral_square(direction);
    let at = [0, 1].map(|axis| (square[axis] * side - 0.5).clamp(0.0, side - 1.0));
    let low = at.map(|value| (value.floor() as usize).min(PROBE_MOMENT_SIDE - 2));
    let fraction = [0, 1].map(|axis| (at[axis] - low[axis] as f32).clamp(0.0, 1.0));
    let texel = |u: usize, v: usize| v * PROBE_MOMENT_SIDE + u;
    (
        [
            texel(low[0], low[1]),
            texel(low[0] + 1, low[1]),
            texel(low[0], low[1] + 1),
            texel(low[0] + 1, low[1] + 1),
        ],
        [
            (1.0 - fraction[0]) * (1.0 - fraction[1]),
            fraction[0] * (1.0 - fraction[1]),
            (1.0 - fraction[0]) * fraction[1],
            fraction[0] * fraction[1],
        ],
    )
}

/// Every probe's distance moments (ADR-950, `Probes::moments`) from the rays a game cast from
/// it: `ways` the unit directions every probe cast along, `distances` each probe's ray along each
/// of them in turn (`ways.len()` a probe), metres to what it met; a ray that met nothing, and
/// every distance, is held to `farthest`. A probe whose rays are all below 0 stands inside a
/// solid: its moments say so (`PROBE_MOMENT_FLOATS` of −1). Each texel is the mean of the rays
/// round its way, each weighted by its cosine to it to the power `PROBE_MOMENT_SHARPNESS` (the
/// nearest ray alone where none is near).
pub fn probe_moments(ways: &[[f32; 3]], distances: &[f32], farthest: f32) -> Vec<f32> {
    let rays = ways.len().max(1);
    let side = PROBE_MOMENT_SIDE as f32;
    let texels: Vec<[f32; 3]> = (0..PROBE_MOMENT_SIDE * PROBE_MOMENT_SIDE)
        .map(|texel| {
            octahedral_direction([
                ((texel % PROBE_MOMENT_SIDE) as f32 + 0.5) / side,
                ((texel / PROBE_MOMENT_SIDE) as f32 + 0.5) / side,
            ])
        })
        .collect();
    distances
        .chunks(rays)
        .flat_map(|probe| {
            if probe.iter().all(|distance| *distance < 0.0) {
                return vec![-1.0; PROBE_MOMENT_FLOATS];
            }
            let held: Vec<f32> = probe
                .iter()
                .map(|distance| {
                    if distance.is_finite() && *distance >= 0.0 {
                        distance.min(farthest)
                    } else {
                        farthest
                    }
                })
                .collect();
            texels
                .iter()
                .flat_map(|texel| {
                    let (mut sum, mut square, mut total) = (0.0f32, 0.0f32, 0.0f32);
                    let (mut nearest, mut nearest_cosine) = (0, f32::MIN);
                    for (ray, way) in ways.iter().enumerate() {
                        let cosine = dot(*texel, *way);
                        if cosine > nearest_cosine {
                            (nearest, nearest_cosine) = (ray, cosine);
                        }
                        if cosine <= 0.0 {
                            continue;
                        }
                        let weight = cosine.powf(PROBE_MOMENT_SHARPNESS);
                        sum += weight * held[ray];
                        square += weight * held[ray] * held[ray];
                        total += weight;
                    }
                    if total > 1e-6 {
                        [sum / total, square / total]
                    } else {
                        [held[nearest], held[nearest] * held[nearest]]
                    }
                })
                .collect::<Vec<f32>>()
        })
        .collect()
}

/// How much a probe whose moments are `moments` (`PROBE_MOMENT_FLOATS` numbers, `Probes::moments`'
/// share for it) counts at a point `toward` from it (the point less the probe's place), by
/// Chebyshev's bound on what stands between (DDGI, ADR-950): 1 where the point is no farther than
/// the probe's rays that way travel on the mean, else variance / (variance + (d − mean)²) cubed,
/// at least `PROBE_LEAST_VISIBLE`; 0 for a probe inside a solid. The shader's `probe_visible`.
pub fn probe_visibility(moments: &[f32], toward: [f32; 3]) -> f32 {
    if moments[0] < 0.0 {
        return 0.0;
    }
    let distance = dot(toward, toward).sqrt();
    if distance < 1e-4 {
        return 1.0;
    }
    let (texels, shares) = probe_moment_taps(toward.map(|value| value / distance));
    let (mut mean, mut square) = (0.0f32, 0.0f32);
    for (texel, share) in texels.iter().zip(shares) {
        mean += share * moments[texel * 2];
        square += share * moments[texel * 2 + 1];
    }
    probe_chebyshev(mean, square, distance)
}

/// Chebyshev's bound (ADR-950, `probe_visibility`) from a texel's mean distance and mean square
/// at `distance`. The shader's `probe_chebyshev`.
pub fn probe_chebyshev(mean: f32, square: f32, distance: f32) -> f32 {
    if distance <= mean {
        return 1.0;
    }
    let variance = (square - mean * mean).abs().max(1e-4);
    let beyond = distance - mean;
    let bound = variance / (variance + beyond * beyond);
    (bound * bound * bound).max(PROBE_LEAST_VISIBLE)
}

/// The most patches a `:relight` holds (ADR-948).
pub const MAX_RELIGHT_PATCHES: usize = 4096;

/// The most of the light falling on it a relit patch gives off again, channel by channel
/// (ADR-948): its albedo is held under it, so the bounces fed back frame by frame converge
/// whatever the game hands in (a white room's light grows to its limit and stays there). The
/// shader's `RELIGHT_MOST_ALBEDO`.
pub const RELIGHT_MOST_ALBEDO: f32 = 0.95;

/// How far the bounced light must be from settled for a relight to work on (ADR-948): a
/// thousandth of the brightest patch's light. A light moved so little that no patch's light
/// leaving it changes by as much relights nothing; one moved more is relit until what is left of
/// its change is under it.
pub const RELIGHT_SETTLED: f32 = 1e-3;

/// The light the scene's `lights` give each of `relight`'s patches before shadows, as the
/// shader's `relight_direct` gives it unshadowed (ADR-948): what the host compares from frame to
/// frame to learn whether the lights moved enough to change the bounce.
pub fn relight_direct_unshadowed(relight: &Relight, lights: &[Light]) -> Vec<[f32; 3]> {
    relight
        .patches
        .iter()
        .map(|patch| {
            let normal = [patch[3], patch[4], patch[5]];
            let point = [
                patch[0] + normal[0] * 0.02,
                patch[1] + normal[1] * 0.02,
                patch[2] + normal[2] * 0.02,
            ];
            lights.iter().fold([0.0f32; 3], |lit, light| {
                let (to_light, amount) = match light.kind {
                    LightKind::Directional => (
                        normalize([
                            -light.direction[0],
                            -light.direction[1],
                            -light.direction[2],
                        ]),
                        1.0,
                    ),
                    LightKind::Point | LightKind::Spot => {
                        let toward = subtract(light.position, point);
                        let to_light = normalize(toward);
                        let mut amount = distance_falloff(dot(toward, toward).sqrt(), light.range);
                        if light.kind == LightKind::Spot {
                            let axis = normalize(light.direction);
                            amount *= cone_falloff(-dot(to_light, axis), light.cone);
                        }
                        (to_light, amount)
                    }
                };
                let facing = dot(normal, to_light);
                if facing <= 0.0 || amount <= 0.0 {
                    return lit;
                }
                let weight = amount * facing;
                [
                    lit[0] + light.color[0] * weight,
                    lit[1] + light.color[1] * weight,
                    lit[2] + light.color[2] * weight,
                ]
            })
        })
        .collect()
}

/// How much the light leaving `relight`'s patches changes when the light falling on them goes
/// from `before` to `after` (each from [`relight_direct_unshadowed`]), as a share of the
/// brightest patch's light leaving it: the largest change of any patch's albedo times its light,
/// over the largest of any patch's own light plus its albedo times its light (ADR-948).
pub fn relight_change(relight: &Relight, before: &[[f32; 3]], after: &[[f32; 3]]) -> f32 {
    let mut largest_change = 0.0f32;
    let mut brightest = 0.0f32;
    for ((patch, before), after) in relight.patches.iter().zip(before).zip(after) {
        for channel in 0..3 {
            let albedo = patch[6 + channel].clamp(0.0, RELIGHT_MOST_ALBEDO);
            largest_change = largest_change.max(albedo * (after[channel] - before[channel]).abs());
            brightest = brightest
                .max(patch[9 + channel].max(0.0) + albedo * after[channel].max(before[channel]));
        }
    }
    if brightest > 0.0 {
        largest_change / brightest
    } else {
        0.0
    }
}

/// What a probe grid is relit from on the card (`:probes :relight`, ADR-948): the room's surfaces
/// cut into patches, and what each probe's rays, cast once by the game, saw of them. Each frame
/// the card lights every patch by the scene's lights as the colour pass lights a surface (its
/// cosine, falloff, cone and shadow map), adds the light it gives off of itself (the sky's on it,
/// which the game worked out) and its albedo times what last frame's relit grid lights it with
/// where it stands, and gathers that into each probe by its weights: one bounce more each frame,
/// so every bounce of every light the patches give off (the series converges: each albedo is
/// held under [`RELIGHT_MOST_ALBEDO`]), added to the grid the game baked of what the probes see
/// of their own (the sky through an opening). The rooms do not move, so the rays do not change;
/// the lights do (a key that follows her, a sun, a lamp).
#[derive(Clone, Debug, PartialEq)]
pub struct Relight {
    /// Each patch's centre, unit normal, albedo, and the light it gives off of itself before any
    /// bounce (linear light, albedo already in it: the sky's on it): twelve numbers.
    pub patches: Arc<[[f32; 12]]>,
    /// Probe `q`'s entries are `entries[offsets[q] .. offsets[q + 1]]`: one more than the grid's
    /// probes.
    pub offsets: Arc<[u32]>,
    /// Each entry: the patch a probe's rays met, and the nine basis values times those rays'
    /// share of the sphere (a probe inside a block may take its free neighbours' mean: the
    /// weights are linear, so the game folds that in).
    pub entries: Arc<[(u32, [f32; 9])]>,
}

impl Probes {
    /// How many probes the grid holds.
    pub fn count(&self) -> usize {
        self.counts.iter().map(|count| *count as usize).product()
    }

    /// The box the nodes span, grown by half a spacing each way: `:reach`'s default.
    pub fn default_reach(origin: [f32; 3], spacing: [f32; 3], counts: [u32; 3]) -> [f32; 6] {
        let low = [0, 1, 2].map(|axis| origin[axis] - spacing[axis] * 0.5);
        let high = [0, 1, 2].map(|axis| {
            origin[axis] + spacing[axis] * (counts[axis].max(1) - 1) as f32 + spacing[axis] * 0.5
        });
        [low[0], low[1], low[2], high[0], high[1], high[2]]
    }
}

/// The widest `:environment` a scene takes, in texels (ADR-892): 2048 × 1024 of three f32s is
/// 24 MB, and its prefiltered levels and box chain 67 MB on the card.
pub const MAX_ENVIRONMENT_WIDTH: u32 = 2048;
/// The narrowest: below it the rough levels have nothing left to blur.
pub const MIN_ENVIRONMENT_WIDTH: u32 = 16;

/// A scene's captured surroundings (`:environment`, ADR-892): an equirectangular map of the
/// radiance arriving from every way, linear RGB, `width` × `height` texels (`width` a power of
/// two, `height` half of it), row by row from straight up (row 0) to straight down, three f32s
/// a texel. The map's middle column looks along −z and a quarter of the way right of it along
/// +x, so a picture of a room seen from inside reads as it was taken (`map_direction`). It is the
/// scene's ambient: every surface's diffuse ambient is its irradiance (nine SH coefficients the
/// GPU projects from it, `:ambient-sh`'s basis), and every reflection of the surroundings reads it
/// prefiltered by roughness, in place of `:ambient-sh`; a `:probes` grid still stands in for it
/// inside its reach (ADR-861). `intensity` scales it, `rotation` turns it about
/// the vertical axis (radians, counter-clockwise seen from above). `digest` is the BLAKE3 hash of
/// its bytes, by which the card knows it has it already. `background` (ADR-893) is the roughness
/// it is drawn at where nothing of the scene is, in place of the scene's `:background` (0 the map
/// itself, 1 its roughest level); `None`, not drawn. The GPU painter's and the path tracer's.
#[derive(Clone)]
pub struct Environment {
    pub width: u32,
    pub height: u32,
    pub radiance: Arc<[f32]>,
    pub digest: [u8; 32],
    pub intensity: f32,
    pub rotation: f32,
    pub background: Option<f32>,
}

impl PartialEq for Environment {
    fn eq(&self, other: &Environment) -> bool {
        (
            self.width,
            self.height,
            self.digest,
            self.intensity,
            self.rotation,
            self.background,
        ) == (
            other.width,
            other.height,
            other.digest,
            other.intensity,
            other.rotation,
            other.background,
        )
    }
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // (not its texels: a scene's Debug would be megabytes)
        formatter
            .debug_struct("Environment")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("intensity", &self.intensity)
            .field("rotation", &self.rotation)
            .field("background", &self.background)
            .finish_non_exhaustive()
    }
}

impl Environment {
    /// The unit direction, in the map's own frame, of the point `u` of the way across and `v`
    /// of the way down (each 0 … 1): `u` ½ is −z, ¾ is +x; `v` 0 straight up.
    pub fn map_direction(u: f32, v: f32) -> [f32; 3] {
        let around = std::f32::consts::TAU * (u - 0.5);
        let down = std::f32::consts::PI * v;
        [
            down.sin() * around.sin(),
            down.cos(),
            -down.sin() * around.cos(),
        ]
    }

    /// Where in the map (`u`, `v`, each 0 … 1) the map-frame unit `direction` is.
    pub fn map_place(direction: [f32; 3]) -> [f32; 2] {
        let around = direction[0].atan2(-direction[2]);
        [
            0.5 + around / std::f32::consts::TAU,
            direction[1].clamp(-1.0, 1.0).acos() / std::f32::consts::PI,
        ]
    }

    /// The world direction a map-frame one stands for, turned by `rotation` about +y.
    pub fn to_world(&self, direction: [f32; 3]) -> [f32; 3] {
        let (sine, cosine) = self.rotation.sin_cos();
        [
            direction[0] * cosine + direction[2] * sine,
            direction[1],
            -direction[0] * sine + direction[2] * cosine,
        ]
    }

    /// The map-frame direction a world one is: `to_world`'s inverse.
    pub fn to_map(&self, direction: [f32; 3]) -> [f32; 3] {
        let (sine, cosine) = self.rotation.sin_cos();
        [
            direction[0] * cosine - direction[2] * sine,
            direction[1],
            direction[0] * sine + direction[2] * cosine,
        ]
    }

    /// Texel `column`, `row`'s radiance as given (before `intensity`).
    pub fn texel(&self, column: u32, row: u32) -> [f32; 3] {
        let at = (row as usize * self.width as usize + column as usize) * 3;
        [
            self.radiance[at],
            self.radiance[at + 1],
            self.radiance[at + 2],
        ]
    }

    /// The radiance arriving from the world's unit `direction`, times `intensity`: the map read
    /// bilinearly, across its seam round the vertical and held at its top and bottom rows, as the
    /// shader reads its level 0.
    pub fn radiance_from(&self, direction: [f32; 3]) -> [f32; 3] {
        let [u, v] = Environment::map_place(self.to_map(direction));
        let x = u * self.width as f32 - 0.5;
        let y = (v * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (left, top) = (x.floor(), y.floor());
        let (across, down) = (x - left, y - top);
        let column = |offset: f32| (left + offset).rem_euclid(self.width as f32) as u32;
        let row = |offset: f32| ((top + offset) as u32).min(self.height - 1);
        let mut out = [0.0f32; 3];
        for (column_offset, row_offset, share) in [
            (0.0, 0.0, (1.0 - across) * (1.0 - down)),
            (1.0, 0.0, across * (1.0 - down)),
            (0.0, 1.0, (1.0 - across) * down),
            (1.0, 1.0, across * down),
        ] {
            let texel = self.texel(column(column_offset), row(row_offset));
            for channel in 0..3 {
                out[channel] += texel[channel] * share * self.intensity;
            }
        }
        out
    }
}

/// The nine coefficients of the light at `world` on a surface facing the unit `normal`, from a
/// probe grid (ADR-861), or `None` outside its reach (the scene's ambient lights it). The point
/// is moved `bias` along the normal; each of the eight probes of the cell round it is weighted
/// by its trilinear share times DDGI's back-face weight (Majercik et al. 2019),
/// `((n · toward the probe + 1) / 2)² + 0.2`, so a probe behind the surface counts a fifth of
/// one in front of it, and the weights are renormalised. The shader's `probe_light` is the same.
pub fn probe_coefficients(
    probes: &Probes,
    world: [f32; 3],
    normal: [f32; 3],
) -> Option<[[f32; 3]; 9]> {
    let point = [0, 1, 2].map(|axis| world[axis] + normal[axis] * probes.bias);
    let inside = (0..3)
        .all(|axis| point[axis] >= probes.reach[axis] && point[axis] <= probes.reach[axis + 3]);
    if !inside {
        return None;
    }
    let along = [0, 1, 2].map(|axis| (point[axis] - probes.origin[axis]) / probes.spacing[axis]);
    let last = probes.counts.map(|count| count.max(1) - 1);
    let base = [0, 1, 2].map(|axis| (along[axis].floor().max(0.0) as u32).min(last[axis]));
    let fraction = [0, 1, 2].map(|axis| (along[axis] - base[axis] as f32).clamp(0.0, 1.0));
    let mut sum = [[0.0f32; 3]; 9];
    let mut total = 0.0f32;
    for corner in 0..8u32 {
        let offset = [corner & 1, (corner >> 1) & 1, (corner >> 2) & 1];
        let node = [0, 1, 2].map(|axis| (base[axis] + offset[axis]).min(last[axis]));
        let trilinear: f32 = (0..3)
            .map(|axis| {
                if offset[axis] == 1 {
                    fraction[axis]
                } else {
                    1.0 - fraction[axis]
                }
            })
            .product();
        let position =
            [0, 1, 2].map(|axis| probes.origin[axis] + node[axis] as f32 * probes.spacing[axis]);
        let toward = [0, 1, 2].map(|axis| position[axis] - point[axis]);
        let length = dot(toward, toward).sqrt();
        let facing = if length > 1e-4 {
            dot(toward, normal) / length
        } else {
            1.0
        };
        let backface = ((facing + 1.0) * 0.5).powi(2) + 0.2;
        let index = (node[0] + probes.counts[0] * (node[1] + probes.counts[1] * node[2])) as usize;
        // (and by what stands between it and the point, when the probes say: ADR-950)
        let visible = probes.moments.as_ref().map_or(1.0, |moments| {
            let at = index * PROBE_MOMENT_FLOATS;
            probe_visibility(
                &moments[at..at + PROBE_MOMENT_FLOATS],
                toward.map(|value| -value),
            )
        });
        let weight = trilinear * backface * visible;
        if weight <= 0.0 {
            continue;
        }
        for (coefficient, sums) in sum.iter_mut().enumerate() {
            for (channel, value) in sums.iter_mut().enumerate() {
                let at = index * 27 + coefficient * 3 + channel;
                let here = match &probes.next {
                    Some(next) => probes.sh[at] * (1.0 - probes.mix) + next[at] * probes.mix,
                    None => probes.sh[at],
                };
                *value += weight * here;
            }
        }
        total += weight;
    }
    Some(sum.map(|rgb| rgb.map(|value| value / total.max(1e-6))))
}

/// A light (ADR-786, ADR-788). `direction` is the way its light TRAVELS (from the light into
/// the scene) for a directional or spot light; `position` is where a point or spot light is;
/// `color` is linear, intensity included — for a point or spot light the light arriving 1 m
/// away, falling off with the inverse square of the distance, windowed to nothing at `range`
/// when it is above 0. A spot's `cone` is its inner and outer half-angle (radians): full
/// inside the inner, nothing past the outer, a smoothstep between.
/// `size` is how big the light is, for a soft shadow's penumbra (ADR-793): a point or spot
/// light's diameter in metres, a directional light's apparent diameter in radians (the sun's
/// is 0.0093); 0, a point, softens only by its shadow's fixed `softness`.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub kind: LightKind,
    pub direction: [f32; 3],
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub range: f32,
    pub cone: [f32; 2],
    pub size: f32,
    pub shadow: Option<Shadow>,
    /// The shape glossy surfaces show it as (ADR-795); none is a point, whose highlight is the
    /// Blinn-Phong lobe.
    pub shape: Option<LightShape>,
}

/// What an emitter looks like in a reflection (ADR-795).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmitterShape {
    /// A flat disc facing its direction.
    Disc,
    /// A flat rectangle facing its direction: a softbox, a window.
    Rect,
    /// A ball: a bulb, a globe.
    Sphere,
}

/// A light's `:shape` (ADR-795). A disc's or a sphere's diameter is the light's `size` (a
/// directional light's its `:angle`); a rectangle is `extent` (width and height, metres) with
/// its height along `up` as nearly as its facing, the light's direction, allows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightShape {
    pub shape: EmitterShape,
    pub extent: [f32; 2],
    pub up: [f32; 3],
}

/// One of a scene's `:emitters` (ADR-795): a shape seen only in reflections, lighting nothing
/// and casting nothing (a window, a bounce card). `direction` is the way its light travels
/// (the way a disc or rectangle faces); `extent` a rectangle's width and height, or a disc's
/// or sphere's diameter in its first; `radiance` linear, on the scale of the ambient light's.
#[derive(Clone, Debug, PartialEq)]
pub struct Emitter {
    pub shape: EmitterShape,
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub up: [f32; 3],
    pub extent: [f32; 2],
    pub radiance: [f32; 3],
}

impl Light {
    pub fn directional(direction: [f32; 3], color: [f32; 3]) -> Light {
        Light {
            kind: LightKind::Directional,
            direction,
            position: [0.0; 3],
            color,
            range: 0.0,
            cone: [0.0; 2],
            size: 0.0,
            shadow: None,
            shape: None,
        }
    }

    pub fn point(position: [f32; 3], color: [f32; 3], range: f32) -> Light {
        Light {
            kind: LightKind::Point,
            position,
            range,
            ..Light::directional([0.0, -1.0, 0.0], color)
        }
    }

    pub fn spot(
        position: [f32; 3],
        direction: [f32; 3],
        color: [f32; 3],
        range: f32,
        cone: [f32; 2],
    ) -> Light {
        Light {
            kind: LightKind::Spot,
            position,
            range,
            cone,
            ..Light::directional(direction, color)
        }
    }

    /// How many shadow maps it renders: none unshadowed, six (a cube) for a point light, its
    /// cascades for a directional light (ADR-899).
    pub fn shadow_views(&self) -> usize {
        match (&self.shadow, self.kind) {
            (None, _) => 0,
            (Some(_), LightKind::Point) => 6,
            (Some(shadow), LightKind::Directional) => {
                shadow.cascades.clamp(1, MAX_CASCADES) as usize
            }
            (Some(_), _) => 1,
        }
    }
}

/// One mesh drawn in a scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub mesh: u32,
    /// Column-major model matrix (glTF's layout).
    pub model: [f32; 16],
    /// Which of the scene's palettes skins it; `None` draws it rigid.
    pub palette: Option<usize>,
    /// `(target, weight)` pairs, heaviest first: every one is blended (no cap; a face blends a
    /// smile, a blink and speech at once).
    pub morphs: Vec<(u32, f32)>,
    pub material: Material,
    /// Its soft flesh lagging its bones (`:loose`, ADR-812), or none.
    pub loose: Option<Loose>,
}

/// A draw's flesh lagging its bones (`:loose {:palette i :amount a}`, ADR-812): `palette` is
/// one of the scene's palettes for the same skeleton as the draw's own, each joint where a damped
/// follower of it is this frame (kept by the game, so the lag is stepped on its own clock, and
/// the GPU, the path tracer and a film drawn at chosen moments agree); a vertex of softness `s` is placed
/// `s × amount` (held to 0 … 1) of the way from where the draw's own palette puts it to where this
/// one does. Bone (softness 0) stays where its bones are; its normal is the draw's own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loose {
    pub palette: usize,
    pub amount: f32,
}

/// A `[:scene …]` op: meshes drawn into the pixel rect `x y w h` of the frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Column-major view-projection matrix, clip depth 0 (near) … 1 (far).
    pub view_proj: [f32; 16],
    /// The camera's position, for the specular and the rim.
    pub eye: [f32; 3],
    pub lights: Vec<Light>,
    /// The ambient light as nine L2 spherical-harmonic coefficients of the light arriving from
    /// every way (linear RGB each), if given (ADR-793, [`sh_irradiance`] for the convention).
    /// With none of it, `probes` or `environment` the scene has no ambient light (ADR-909).
    pub ambient_sh: Option<[[f32; 3]; 9]>,
    /// The bounced light that varies over a room (`:probes`, ADR-861): inside its reach the
    /// ambient comes from it in place of `ambient_sh`. The GPU painter's alone.
    pub probes: Option<Probes>,
    /// Its captured surroundings (`:environment`, ADR-892), in place of `ambient_sh` for the
    /// diffuse ambient and every reflection; `probes` still stand in for it inside their reach.
    /// The GPU painter's and the path tracer's.
    pub environment: Option<Environment>,
    /// The ambient occlusion, if any (`:ambient-occlusion`).
    pub ambient_occlusion: Option<AmbientOcclusion>,
    /// The ground-truth ambient occlusion, if any (`:gtao`, ADR-885): where given it stands in
    /// for `ambient_occlusion`'s taps. The GPU painter's alone.
    pub gtao: Option<Gtao>,
    /// The contact shadows' march, if asked for on its own (`:contact-shadows`, ADR-885). The GPU
    /// painter's alone.
    pub contact_shadows: Option<ContactShadows>,
    /// The screen-space reflections, if any (`:ssr`, ADR-897). The GPU painter's alone.
    pub ssr: Option<Ssr>,
    /// The screen-space global illumination, if any (`:ssgi`, ADR-898). The GPU painter's alone.
    pub ssgi: Option<Ssgi>,
    /// The participating medium, if any (`:fog`, ADR-900). The GPU painter's alone.
    pub fog: Option<Fog>,
    /// The thin lens's blur of what lies off its focus, if any (`:depth-of-field`, ADR-902). The
    /// GPU painter's and the path tracer's.
    pub depth_of_field: Option<DepthOfField>,
    /// What moves smeared along its motion over the shutter's time, if any (`:motion-blur`,
    /// ADR-903). The GPU painter's alone.
    pub motion_blur: Option<MotionBlur>,
    /// Capsules its strands are kept out of (`:keep-off`, ADR-890), each `[from to radius]` in the
    /// world, at most [`KEEP_OFF_MOST`]: a `:strands` or `:fibres` point inside one is drawn on its
    /// surface. The GPU painter's and the path tracer's ([`kept_off_strand`]).
    pub keep_off: Vec<[f32; 7]>,
    /// Shapes seen only in reflections (`:emitters`, ADR-795).
    pub emitters: Vec<Emitter>,
    /// Exposure compensation (`:exposure`, 1 by default): a multiplier on the
    /// `physical_camera`'s exposure, or on 1 without one, before tone mapping. The camera says how
    /// the light is exposed; this moves it (ADR-909).
    pub exposure: f32,
    /// The curve its exposed light is shown by (`:tone`, ADR-917; ADR-830's by default). The GPU
    /// painter's and the path tracer's.
    pub tone: Tone,
    /// Its physical camera, if any (`:physical-camera`, ADR-904): its exposure multiplies
    /// `exposure` ([`Scene::light_exposure`]). The GPU painter's and the path tracer's.
    pub physical_camera: Option<PhysicalCamera>,
    /// The picture's exposure adapted to the light it shows, if any (`:auto-exposure`, ADR-905),
    /// after `exposure` and the physical camera's. The GPU painter's alone.
    pub auto_exposure: Option<AutoExposure>,
    /// The film's grain, the lens's chromatic aberration, vignette and flare, each if any
    /// (`:film-grain`, `:chromatic-aberration`, `:vignette`, `:lens-flare`, ADR-906). The GPU
    /// painter's alone.
    pub film_grain: Option<FilmGrain>,
    pub chromatic_aberration: Option<ChromaticAberration>,
    pub vignette: Option<Vignette>,
    pub lens_flare: Option<LensFlare>,
    /// Each pixel's exposure moved by the light round it (`:local-exposure`, ADR-857), or none:
    /// every pixel at `exposure`. The GPU painter's alone.
    pub local_exposure: Option<LocalExposure>,
    /// The light scattered round what is bright (`:bloom`, ADR-860), or none. The GPU painter's
    /// alone.
    pub bloom: Option<Bloom>,
    /// A diagnostic (`:show`): one term of the shading drawn alone in place of the picture, by
    /// its number ([`shown_term`]); 0 the picture itself. The GPU painter's alone.
    pub show: u32,
    /// A still drawn this many times and averaged (`:accumulate`, ADR-869): each time `k` turns
    /// the soft shadows' taps and moves the picture by a part of a pixel, so the grain and the
    /// edges settle; 1 draws it once, as before. The GPU painter's alone.
    pub accumulate: u32,
    /// The picture's first after a cut (`:cut`, ADR-907): what its target kept from the frames
    /// before (the temporal history, the light the screen-space reflections and global
    /// illumination read, the auto exposure's adapted state) is not used, as on a scene's first
    /// frame. The GPU painter's alone; false by default.
    pub cut: bool,
    /// Its skin's diffuse light scattered across the screen by the skin profile (`:subsurface`,
    /// ADR-870), in place of the table by curvature (ADR-794) and the diffuse normals by colour
    /// (ADR-863): what those leave sharp, a shadow's edge on skin, softened and reddened. The GPU
    /// painter's alone.
    pub subsurface: bool,
    /// Its picture resolved over time (`:temporal`, ADR-884): each frame moved by part of a pixel
    /// and its soft shadows' taps turned, and mixed into the frames before it where what it shows
    /// was there, by each surface's motion; edges, hair and the shadows' grain settle over about
    /// ten frames. The GPU painter's alone.
    pub temporal: bool,
    /// The share of its picture's width and height it is drawn at while `temporal` resolves it
    /// (`:temporal {:scale s}`, ADR-901): 0.5 … 1, 1 by default. Under 1 every pass tied to the
    /// picture runs at that size and the resolve rebuilds the whole picture from it over time.
    pub temporal_scale: f32,
    /// How a skin's soft shadows are filtered (`:skin-shadows`, ADR-930).
    pub skin_shadows: SkinShadows,
    /// What the rect shows where no mesh is: straight RGBA 0 … 1, transparent by default.
    pub background: [f32; 4],
    /// Joint matrices (column-major, 16 floats each), one list per skeleton.
    pub palettes: Vec<Arc<[f32]>>,
    pub draws: Vec<Draw>,
    /// What presses on the skin of its `:deform` draws this frame (ADR-805), in world space, at
    /// most [`MAX_CONTACTS`]: skin passed into one is laid onto its surface, and soft flesh round
    /// it pushed out in a ring ([`deform_by_contacts`]).
    pub contacts: Vec<Contact>,
    /// How far each contact drags the skin it presses along its surface this frame (metres; the
    /// friction that holds skin to glass, kept by the game): one a contact, or none (ADR-805).
    pub contact_drags: Vec<[f32; 3]>,
    /// Each contact's own limb: up to four joints (the mesh's skin joint indices; `u16::MAX` none)
    /// whose skin it never presses, a vertex skipped where its weights on them pass a half: a
    /// thigh's capsule presses the other thigh, not its own (ADR-805). One a contact, or none.
    pub contact_skips: Vec<[u16; 4]>,
    /// Each contact's one limb: up to four joints (`u16::MAX` none) whose skin alone it presses,
    /// a vertex pressed only where its weights on them pass a half: a plane between her thighs
    /// pressing one thigh's skin, another the other's (ADR-805). One a contact, or none.
    pub contact_onlys: Vec<[u16; 4]>,
    /// The side of a plane each contact acts on (`:within`, ADR-816): `[nx ny nz d]`, acting where
    /// `n · p > d` and faded in over [`WITHIN_BAND`]; all zero (or none): everywhere. A plane
    /// through her knee pressing only behind it, not over her kneecap. One a contact, or none.
    pub contact_withins: Vec<[f32; 4]>,
    /// Whether each contact is a garment's (`:garment`, ADR-839): one of her skin's spheres and
    /// capsules that pushes `:garment` draws out of her (the push-out net) and presses nothing
    /// else, her skin never. One a contact, or none (no garment contacts).
    pub contact_garments: Vec<bool>,
    /// The body each contact belongs to (`:palette`, ADR-949): the index in `palettes` of the
    /// skeleton whose skin alone it presses, every other draw's skin passed by; none: every
    /// draw's (a floor, a wall, a seat). One woman's limbs press her own skin, never another
    /// woman's drawn in the same scene, whose joints are numbered as hers. One a contact, or none.
    pub contact_owners: Vec<Option<usize>>,
    /// How far each contact may lay the skin it presses, in metres, whatever that skin's softness
    /// (`:squash`, ADR-973), where [`MAX_SQUASH`] × softness is less; 0: that alone. Where two limbs
    /// press each other hard (a thigh on a calf in a deep crouch) a firm muscle gives centimetres.
    /// One a contact, or none.
    pub contact_squashes: Vec<f32>,
    /// Its cords (`:cords`, ADR-955): chains solved in the contact pass against the posed skin,
    /// their bones written into a palette before anything reads it.
    pub cords: Vec<Cord>,
}

/// The most points a cord has, and the most skin vertices a point is kept out of (ADR-955): what
/// one workgroup holds and searches.
pub const MAX_CORD_POINTS: usize = 64;
pub const MAX_CORD_NEAR: usize = 256;
/// The joints a cord's point is carried by, at most: as many as a vertex of `gui/mesh` (ADR-845),
/// and as many as b3d gives a point of her back cord (three skin spheres' skins blended).
pub const CORD_SKIN_SLOTS: usize = 8;
/// The most cords a scene solves.
pub const MAX_CORDS: usize = 64;

/// A cord's end (ADR-955): a place among a pressed draw's posed vertices, three vertices weighted,
/// and an offset from it (world space, as b3d's `anchor-ends` keeps the end's offset at rest).
#[derive(Clone, Debug, PartialEq)]
pub struct CordEnd {
    /// The draw's index in the scene's `:draws`.
    pub draw: usize,
    pub vertices: [u32; 3],
    pub weights: [f32; 3],
    pub offset: [f32; 3],
}

/// A chain held taut between its ends and kept out of a pressed draw's posed skin (`:cords`,
/// ADR-955): b3d's `cord_solved` on the GPU.
#[derive(Clone, Debug, PartialEq)]
pub struct Cord {
    /// The palette its bones are written into, the joint each segment's bone is, its joints'
    /// inverse binds and rest rotations (unit quaternions, x y z w).
    pub palette: usize,
    pub joints: Vec<u32>,
    pub inverse_binds: Vec<[f32; 16]>,
    pub rotations: Vec<[f32; 4]>,
    /// Its points in the bind pose, and each one's joints and weights (`CORD_SKIN_SLOTS`, unused
    /// ones weighed 0) in palette `carried_by`: where a point starts.
    pub rest: Vec<[f32; 3]>,
    pub skins: Vec<[(u32, f32); CORD_SKIN_SLOTS]>,
    pub carried_by: usize,
    /// Its two ends, each sewn to a pressed draw's vertices or carried as the rest.
    pub ends: [Option<CordEnd>; 2],
    /// The pressed draw whose posed skin it is kept out of, and each point's vertices of it.
    pub skin: usize,
    pub near: Vec<Vec<u32>>,
    pub passes: u32,
    pub pull: f32,
    pub step: f32,
    pub radius: f32,
    pub tries: u32,
}

/// The most colliders a mesh carries for the push-out net (ADR-839).
pub const MAX_PUSH_COLLIDERS: usize = 1024;

/// The most contacts a scene presses its skin with (ADR-805). 64 since ADR-810: womanblend's
/// room takes 4 and her two arms 42 (a forearm and twenty hand bones each), and at 16 the
/// bones past the twelfth were dropped and pressed nothing. The cost is per contact a scene
/// USES, not per slot: the GPU loops over the scene's count, so a scene of 4 pays for 4.
/// The shader's three sizes follow this (`the_mesh_shader_validates` holds them to it).
pub const MAX_CONTACTS: usize = 64;
/// How far round a contact soft flesh rises, at the least (metres); the deeper the press, the
/// wider: [`RING_WIDTH`] + [`RING_SPREAD`] × its depth (ADR-805).
pub const RING_WIDTH: f32 = 0.012;
pub const RING_SPREAD: f32 = 2.0;
/// How high the ring rises at its crest, for flesh of softness 1, as a share of the press's
/// deepest depth: about the dent's volume spread round it (ADR-805).
pub const RING_LIFT: f32 = 0.35;
/// How wide the eased edge of a contact's patch is (metres): `EDGE_BAND` + `EDGE_SPREAD` × the press's
/// depth, over which skin meets the surface tangentially and its normal turns (ADR-805).
pub const EDGE_BAND: f32 = 0.004;
pub const EDGE_SPREAD: f32 = 0.5;
/// How far a firm part sits behind a contact's surface (a nipple sunk into the softer breast
/// round it), as a share of the press's depth, for softness 0, none from `FIRM_SOFTNESS` up.
pub const FIRM_INSET: f32 = 0.25;
pub const FIRM_SOFTNESS: f32 = 0.5;
/// The farthest skin of softness 1 is laid toward a contact's surface (metres); softer skin less
/// in proportion. Pressed further (a pose that pushes a face deep through glass), skin passes the
/// surface rather than being flattened away from what lies under it (an eye, the mouth) (ADR-805).
pub const MAX_SQUASH: f32 = 0.02;

/// How far over the boundary of its `:within` side a contact's band of action reaches (metres,
/// ADR-816): it acts wholly that far inside, not at all outside, eased between.
pub const WITHIN_BAND: f32 = 0.02;

/// How much a contact with `within` (`[nx ny nz d]`, all zero: everywhere) acts at `point`: 0 on
/// the far side of its plane, 1 a [`WITHIN_BAND`] inside, smooth between (ADR-816).
pub fn within_weight(within: Option<&[f32; 4]>, point: [f32; 3]) -> f32 {
    match within {
        Some(&[nx, ny, nz, d]) if nx * nx + ny * ny + nz * nz > 1e-12 => smoothstep(
            0.0,
            WITHIN_BAND,
            nx * point[0] + ny * point[1] + nz * point[2] - d,
        ),
        _ => 1.0,
    }
}

/// The most planes a strand material's `:clamp-planes` holds (ADR-813).
pub const MAX_CLAMP_PLANES: usize = 4;
/// How far before a clamp plane its strands begin to be flattened (metres), and how far off its
/// face they are held at the most (ADR-813).
pub const CLAMP_BAND: f32 = 0.008;
pub const CLAMP_HOLD: f32 = 0.0005;

/// A strand's point `centre` and unit `direction` kept out of the scene's `:keep-off` capsules
/// (ADR-890, `[from to radius]` each, the first [`KEEP_OFF_MOST`]): a point inside one is moved
/// out to its surface along the way from its axis, its direction laid along the surface there. The
/// GPU's `clamped_strand` does it first; the path tracer's pose too ([`pose_in_world`]).
pub fn kept_off_strand(
    capsules: &[[f32; 7]],
    centre: [f32; 3],
    direction: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    capsules
        .iter()
        .take(KEEP_OFF_MOST)
        .fold((centre, direction), |(centre, direction), capsule| {
            let start = [capsule[0], capsule[1], capsule[2]];
            let along = [0, 1, 2].map(|axis| capsule[3 + axis] - start[axis]);
            let offset = [0, 1, 2].map(|axis| centre[axis] - start[axis]);
            let share = (dot(offset, along) / dot(along, along).max(1e-12)).clamp(0.0, 1.0);
            let away = [0, 1, 2].map(|axis| offset[axis] - along[axis] * share);
            let apart = dot(away, away);
            let radius = capsule[6];
            if apart >= radius * radius || apart <= 1e-12 {
                return (centre, direction);
            }
            let distance = apart.sqrt();
            let outward = away.map(|value| value / distance);
            let moved = [0, 1, 2].map(|axis| centre[axis] + outward[axis] * (radius - distance));
            let across = dot(direction, outward);
            let laid = [0, 1, 2].map(|axis| direction[axis] - outward[axis] * across);
            let direction = if dot(laid, laid) >= 1e-8 {
                normalize(laid)
            } else {
                direction
            };
            (moved, direction)
        })
}

/// A strand's point `centre` and unit `direction` laid against `planes` (ADR-813): a point
/// within [`CLAMP_BAND`] of a plane (or past it) is eased toward its face, to
/// `HOLD + (BAND − HOLD) · e^((distance − BAND) / (BAND − HOLD))` from it: unchanged at the band's
/// edge, with the same slope there (no kink), and never nearer than [`CLAMP_HOLD`] however deep
/// it was. Its direction is bent as that easing bends the strand (the part across the plane
/// times the easing's slope), so a strand lies along the glass. The GPU's `clamped_strand`
/// mirrors it.
pub fn clamped_strand(
    planes: &[[f32; 4]],
    centre: [f32; 3],
    direction: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let reach = CLAMP_BAND - CLAMP_HOLD;
    planes
        .iter()
        .take(MAX_CLAMP_PLANES)
        .fold((centre, direction), |(centre, direction), plane| {
            let normal = [plane[0], plane[1], plane[2]];
            let distance = dot(normal, centre) - plane[3];
            if distance >= CLAMP_BAND {
                return (centre, direction);
            }
            let slope = ((distance - CLAMP_BAND) / reach).exp();
            let eased = CLAMP_HOLD + reach * slope;
            let across = dot(direction, normal);
            let bent =
                [0, 1, 2].map(|axis| direction[axis] + normal[axis] * (slope - 1.0) * across);
            // (a strand pointing straight into the plane has nothing left along it: it keeps
            // its own direction rather than an arbitrary one)
            let bent = if dot(bent, bent) < 1e-8 {
                direction
            } else {
                normalize(bent)
            };
            (
                [0, 1, 2].map(|axis| centre[axis] + normal[axis] * (eased - distance)),
                bent,
            )
        })
}

/// A shape pressing on skin (ADR-805), in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Contact {
    /// The half-space `normal · p < offset` is inside (a floor, a pane, a wall); `normal` unit.
    Plane { normal: [f32; 3], offset: f32 },
    /// A ball.
    Sphere { centre: [f32; 3], radius: f32 },
    /// A segment `start`–`end` grown by `radius` (a finger's bone, a forearm, a seat's edge).
    Capsule {
        start: [f32; 3],
        end: [f32; 3],
        radius: f32,
    },
}

impl Contact {
    /// How far `point` lies outside the shape (negative inside), and the unit direction out of
    /// it there: its surface's normal at the nearest point.
    pub fn signed_distance(&self, point: [f32; 3]) -> (f32, [f32; 3]) {
        let away = |from: [f32; 3], radius: f32| {
            let offset = [0, 1, 2].map(|axis| point[axis] - from[axis]);
            let length = dot(offset, offset).sqrt();
            let direction = if length > 1e-9 {
                offset.map(|value| value / length)
            } else {
                [0.0, 1.0, 0.0]
            };
            (length - radius, direction)
        };
        match *self {
            Contact::Plane { normal, offset } => (dot(normal, point) - offset, normal),
            Contact::Sphere { centre, radius } => away(centre, radius),
            Contact::Capsule { start, end, radius } => {
                let along = [0, 1, 2].map(|axis| end[axis] - start[axis]);
                let length_squared = dot(along, along);
                let share = if length_squared > 1e-12 {
                    (dot([0, 1, 2].map(|axis| point[axis] - start[axis]), along) / length_squared)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                away(
                    [0, 1, 2].map(|axis| start[axis] + along[axis] * share),
                    radius,
                )
            }
        }
    }
}

/// A posed skin point and its unit normal, pressed by `contacts` whose deepest presses are
/// `depths` (ADR-805): inside one, laid onto its surface, its normal turning to face into it (out
/// of the body: the surface's normal reversed);
/// just outside, flesh of `softness` (0 bone … 1 soft) lifted along its normal in a ring as wide
/// as the press is deep, its normal tilted with the ring's slope. The shader's
/// `deform_by_contacts` is the same.
pub fn deform_by_contacts(
    contacts: &[Contact],
    depths: &[f32],
    drags: &[[f32; 3]],
    withins: &[[f32; 4]],
    squashes: &[f32],
    point: [f32; 3],
    normal: [f32; 3],
    softness: f32,
    skipped: u64,
) -> ([f32; 3], [f32; 3]) {
    // bone, or the limb that presses (softness 0): never pressed
    if softness <= 0.0 {
        return (point, normal);
    }
    let mut point = point;
    let mut normal = normal;
    for (slot, (contact, &depth)) in contacts.iter().zip(depths).enumerate() {
        // (a contact whose own limb this skin is presses it not: `skipped_by`)
        if skipped & (1u64 << slot) != 0 {
            continue;
        }
        // the press as far as skin can be squashed (`MAX_SQUASH`), never a raw depth: one part driven
        // deep through a contact (a foot through the floor in a crouch) must not swell every ring
        let depth = depth.min(MAX_SQUASH);
        let (distance, out) = contact.signed_distance(point);
        // how much it acts here: on its `:within` side only, eased in over its band (ADR-816)
        let weight = within_weight(withins.get(slot), point);
        if weight <= 0.0 {
            continue;
        }
        // the patch's edge eased over `band`: the distance's smooth maximum with 0, so skin meets
        // the surface tangentially instead of creasing where the patch ends
        let band = EDGE_BAND + EDGE_SPREAD * depth;
        let eased = smooth_outside(distance, band);
        // how far into the patch, 0 outside the band … 1 inside it
        let into = 1.0 - smoothstep(-band, band, distance);
        // a firm part (a nipple) sits a little behind the surface, sunk into the softer flesh round it
        let inset = FIRM_INSET * depth * (1.0 - softness / FIRM_SOFTNESS).clamp(0.0, 1.0) * into;
        // at most `MAX_SQUASH` × softness: tissue gives only so far (a lid, bone, barely); pushed
        // further, the skin passes the surface with the rest of her rather than opening holes; a
        // contact's own `:squash` (ADR-973) lets it lay firmer skin further
        let most = (MAX_SQUASH * softness).max(squashes.get(slot).copied().unwrap_or(0.0));
        let moved = (eased - distance - inset).min(most) * weight;
        // the ring: nothing at the patch's edge, rising to its crest a little way out, falling
        // away; as wide as the press is deep, wider and higher for soft flesh
        let (mut lift, mut slope) = (0.0, 0.0);
        if depth > 0.0 && distance > 0.0 {
            let width = (RING_WIDTH + RING_SPREAD * depth) * (0.5 + softness);
            let reach = distance / width;
            if reach < 3.0 {
                let crest = RING_LIFT * softness * depth;
                let fall = (0.5 - reach * reach).exp() * std::f32::consts::SQRT_2;
                lift = crest * reach * fall * weight;
                slope = crest / width * fall * (1.0 - 2.0 * reach * reach) * weight;
            }
        }
        let across = dot(out, normal);
        let sideways = [0, 1, 2].map(|axis| out[axis] - normal[axis] * across);
        point = [0, 1, 2].map(|axis| point[axis] + out[axis] * moved + normal[axis] * lift);
        // dragged along the surface with the patch (its friction: `:drag`), wholly inside it, less
        // and less through its edge and its ring, so the skin round it stretches with it
        if let Some(drag) = drags.get(slot) {
            let reach = (RING_WIDTH + RING_SPREAD * depth) * (0.5 + softness);
            let outside = distance.max(0.0) / reach;
            let held = (into + (1.0 - into) * (-outside * outside).exp()) * weight;
            point = [0, 1, 2].map(|axis| point[axis] + drag[axis] * held);
        }
        // its normal turns to face into the contact (out of the body) across the band, and leans
        // with the ring's slope: toward the contact where the ring rises, away where it falls
        let turned = normalize(
            [0, 1, 2].map(|axis| normal[axis] + (-out[axis] - normal[axis]) * into * weight),
        );
        normal = if dot(sideways, sideways) > 1e-8 {
            let away = normalize(sideways);
            normalize([0, 1, 2].map(|axis| turned[axis] - away[axis] * slope))
        } else {
            turned
        };
    }
    (point, normal)
}

/// `distance`'s smooth maximum with 0 over `band` (ADR-805): 0 deep inside, `distance` well
/// outside, and between them a curve meeting both with their slope.
pub fn smooth_outside(distance: f32, band: f32) -> f32 {
    let share = ((band - distance.abs()) / band.max(1e-9)).max(0.0);
    distance.max(0.0) + share * share * band * 0.25
}

impl Scene {
    /// The scale on its light before it is toned: `exposure`, times its physical camera's
    /// exposure when it has one (ADR-904).
    pub fn light_exposure(&self) -> f32 {
        self.exposure * self.physical_camera.map_or(1.0, |camera| camera.exposure())
    }

    /// The picture's size in whole pixels.
    pub fn pixel_size(&self) -> (u32, u32) {
        let side = |extent: f32| {
            if extent.is_finite() {
                (extent.round().max(1.0) as u32).min(MAX_SCENE_SIDE)
            } else {
                1
            }
        };
        (side(self.w), side(self.h))
    }

    /// The draws in the order they are drawn: every non-blended one in the scene's order,
    /// then the blended ones in theirs.
    pub fn draw_order(&self) -> impl Iterator<Item = &Draw> {
        let solid = self
            .draws
            .iter()
            .filter(|draw| draw.material.surface != Surface::Blend);
        let blended = self
            .draws
            .iter()
            .filter(|draw| draw.material.surface == Surface::Blend);
        solid.chain(blended)
    }

    /// The palette `draw` is skinned by and how many joints it holds — `None` for a rigid draw
    /// (no palette named, or one holding no joint). Both painters skin only by joints below
    /// that count.
    pub fn palette_of(&self, draw: &Draw) -> Option<&[f32]> {
        let palette = draw.palette.and_then(|index| self.palettes.get(index))?;
        (palette.len() >= 16).then_some(&palette[..])
    }
}

// --- the shading model (mirrored in `gpu/shaders.rs`, MESH_SRC) -------------------------------

fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

/// `vector` made unit length, or +z when it has none — the guard the shader mirrors
/// (`safe_normalize`).
fn normalize(vector: [f32; 3]) -> [f32; 3] {
    let length = dot(vector, vector).sqrt();
    if length > 1e-12 {
        [vector[0] / length, vector[1] / length, vector[2] / length]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn cross(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

/// An sRGB-encoded channel (0 … 1) in linear light.
pub fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// A linear channel (0 … 1) sRGB-encoded.
pub fn linear_to_srgb(channel: f32) -> f32 {
    let channel = channel.clamp(0.0, 1.0);
    if channel <= 0.0031308 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

/// How much of a point or spot light's `:color` (the light 1 m away) arrives `distance` metres
/// away: the inverse square, held below a centimetre, times the window that takes it smoothly
/// to nothing at `range` — `clamp(1 − (d/r)⁴)²`, Frostbite's and UE4's — when `range` is above
/// 0. The shader's `distance_falloff` is the same.
pub fn distance_falloff(distance: f32, range: f32) -> f32 {
    let inverse_square = 1.0 / (distance * distance).max(NEAR_LIGHT * NEAR_LIGHT);
    if range > 0.0 {
        let ratio = distance / range;
        let window = (1.0 - ratio * ratio * ratio * ratio).clamp(0.0, 1.0);
        inverse_square * window * window
    } else {
        inverse_square
    }
}

/// How much of a spot light leaves it at an angle whose cosine is `cos_angle` from its axis:
/// all inside the inner half-angle, none past the outer, a smoothstep between (`cone` is
/// `[inner outer]` in radians). The shader's `cone_falloff` is the same.
pub fn cone_falloff(cos_angle: f32, cone: [f32; 2]) -> f32 {
    let (cos_inner, cos_outer) = (cone[0].cos(), cone[1].cos());
    let amount = ((cos_angle - cos_outer) / (cos_inner - cos_outer).max(1e-4)).clamp(0.0, 1.0);
    amount * amount * (3.0 - 2.0 * amount)
}

fn subtract(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

/// The irradiance arriving at a surface whose unit normal is `normal` from an environment
/// whose radiance has the L2 spherical-harmonic coefficients `coefficients`, divided by π —
/// what a white diffuse surface reflects (ADR-793). The coefficients are the radiance
/// projected onto the real SH basis evaluated on world directions as given, in the order
/// L00, L1−1, L10, L11, L2−2, L2−1, L20, L21, L22, with Y00 = 0.282095, Y1−1 = 0.488603·y,
/// Y10 = 0.488603·z, Y11 = 0.488603·x, Y2−2 = 1.092548·xy, Y2−1 = 1.092548·yz, Y20 =
/// 0.315392·(3z² − 1), Y21 = 1.092548·xz, Y22 = 0.546274·(x² − y²) (three.js's
/// `SphericalHarmonics3` order and normalisation); the irradiance is Ramamoorthi and
/// Hanrahan's cosine-convolved quadratic form (c1 0.429043, c2 0.511664, c3 0.743125,
/// c4 0.886227, c5 0.247708), held at 0. A uniform radiance `L` is `L00 = 2√π·L ≈ 3.5449·L`,
/// every other coefficient 0, and lights as `:sky L :ground L` does. The shader's
/// `sh_irradiance` is the same.
pub fn sh_irradiance(coefficients: &[[f32; 3]; 9], normal: [f32; 3]) -> [f32; 3] {
    const C1: f32 = 0.429_043;
    const C2: f32 = 0.511_664;
    const C3: f32 = 0.743_125;
    const C4: f32 = 0.886_227;
    const C5: f32 = 0.247_708;
    let [x, y, z] = normal;
    let weights = [
        C4,
        2.0 * C2 * y,
        2.0 * C2 * z,
        2.0 * C2 * x,
        2.0 * C1 * x * y,
        2.0 * C1 * y * z,
        C3 * z * z - C5,
        2.0 * C1 * x * z,
        C1 * (x * x - y * y),
    ];
    [0, 1, 2].map(|channel| {
        let irradiance: f32 = weights
            .iter()
            .zip(coefficients)
            .map(|(weight, coefficient)| weight * coefficient[channel])
            .sum();
        irradiance.max(0.0) / std::f32::consts::PI
    })
}

/// `amount` taken smoothly from 0 at `low` to 1 at `high` (Hermite): WGSL's `smoothstep`.
pub fn smoothstep(low: f32, high: f32, amount: f32) -> f32 {
    let along = ((amount - low) / (high - low)).clamp(0.0, 1.0);
    along * along * (3.0 - 2.0 * along)
}

/// Schlick's Fresnel: the share of light a surface whose reflectance at normal incidence is
/// `f0` reflects when the view and the half vector meet at the cosine `view_dot_half`. Its
/// grazing reflectance is `min(50·f0, 1)` rather than 1 (UE4's): an F0 under 2 % is no real
/// material's, so `:specular 0` reflects nothing at any angle. The shader's `fresnel` is the
/// same.
pub fn fresnel(f0: f32, view_dot_half: f32) -> f32 {
    let grazing = (1.0 - view_dot_half.clamp(0.0, 1.0)).powi(5);
    f0 + ((50.0 * f0).min(1.0) - f0) * grazing
}

/// Karis's closed-form fit of the split-sum environment BRDF (`EnvBRDFApprox`, "Physically
/// Based Shading on Mobile", 2014): `[scale, bias]`, a surface of `roughness` seen at the
/// cosine `normal_dot_view` reflecting `F0 × scale + F90 × bias` of a uniform surrounding. No
/// table: the shader evaluates it as this does. `scale + bias` is `1 − 0.55 × roughness`, never above 1.
pub fn environment_brdf(roughness: f32, normal_dot_view: f32) -> [f32; 2] {
    let rough = roughness.clamp(0.0, 1.0);
    let curve = [
        1.0 - rough,
        0.0425 - 0.0275 * rough,
        1.04 - 0.572 * rough,
        0.022 * rough - 0.04,
    ];
    let grazing = (curve[0] * curve[0]).min((-9.28 * normal_dot_view).exp2()) * curve[0] + curve[1];
    // the fit strays a few hundredths outside 0 … 1 at its ends (a mirror at a grazing angle,
    // chalk head on): held, so nothing reflects more than arrives or less than nothing
    let scale = (curve[2] - 1.04 * grazing).max(0.0);
    [scale, (curve[3] + 1.04 * grazing).clamp(0.0, 1.0 - scale)]
}

/// How an [`emitter_plan`]'s shape is tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlannedShape {
    Disc,
    Rect,
    Sphere,
    /// A directional light's disc, at no distance: `half[0]` the tangent of half its angle.
    Distant,
}

impl PlannedShape {
    /// The number the scene uniform carries for it (0 is no emitter).
    pub fn code(self) -> u32 {
        match self {
            PlannedShape::Disc => 1,
            PlannedShape::Rect => 2,
            PlannedShape::Sphere => 3,
            PlannedShape::Distant => 4,
        }
    }
}

/// One shape a scene's glossy surfaces show this frame (ADR-795).
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedEmitter {
    pub shape: PlannedShape,
    pub centre: [f32; 3],
    /// The unit direction its light travels: the way a disc or rectangle faces.
    pub facing: [f32; 3],
    /// A rectangle's unit width and height directions, square to `facing`.
    pub right: [f32; 3],
    pub up: [f32; 3],
    /// A rectangle's half width and half height; a disc's or sphere's radius in the first.
    pub half: [f32; 2],
    /// Linear radiance: a shaped light's is `π × color / area`, the radiance that brings the
    /// light its `:color` does, so its image and its diffuse light are on one scale.
    pub radiance: [f32; 3],
    /// The light it is the shape of, whose shadow, cone and range window it keeps; none for
    /// one of the scene's `:emitters`.
    pub light: Option<usize>,
}

/// The shapes a scene's glossy surfaces show this frame, planned once for the GPU as
/// [`shadow_plan`] plans the shadow maps: every shaped light, then the scene's `:emitters`,
/// [`MAX_EMITTERS`] at most.
#[derive(Clone, Debug, PartialEq)]
pub struct EmitterPlan {
    pub emitters: Vec<PlannedEmitter>,
    /// Per light, by index: whether it is in `emitters`, its Blinn-Phong highlight then
    /// skipped so nothing is counted twice.
    pub shaped: [bool; MAX_LIGHTS],
}

/// A rectangle's width and height directions: square to the unit `facing`, the height as
/// near `up` as that allows (any side when `up` runs along `facing`).
fn emitter_frame(facing: [f32; 3], up: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let across = cross(up, facing);
    let right = if dot(across, across) > 1e-12 {
        normalize(across)
    } else {
        basis(facing).0
    };
    (right, cross(facing, right))
}

/// `scene`'s [`EmitterPlan`]. A shaped light whose size is nothing (a `:size` of 0) is left a
/// point, with its Blinn-Phong highlight.
pub fn emitter_plan(scene: &Scene) -> EmitterPlan {
    let mut plan = EmitterPlan {
        emitters: Vec::new(),
        shaped: [false; MAX_LIGHTS],
    };
    for (index, light) in scene.lights.iter().take(MAX_LIGHTS).enumerate() {
        let Some(shape) = light.shape else {
            continue;
        };
        let (planned, half) = match (light.kind, shape.shape) {
            (LightKind::Directional, _) => (
                PlannedShape::Distant,
                [(light.size * 0.5).min(1.5).tan(), 0.0],
            ),
            (_, EmitterShape::Rect) => (
                PlannedShape::Rect,
                [shape.extent[0] * 0.5, shape.extent[1] * 0.5],
            ),
            (_, EmitterShape::Disc) => (PlannedShape::Disc, [light.size * 0.5, 0.0]),
            (_, EmitterShape::Sphere) => (PlannedShape::Sphere, [light.size * 0.5, 0.0]),
        };
        let area = if planned == PlannedShape::Rect {
            4.0 * half[0] * half[1]
        } else {
            std::f32::consts::PI * half[0] * half[0]
        };
        if area.is_nan() || area <= 0.0 || plan.emitters.len() == MAX_EMITTERS {
            continue;
        }
        let facing = normalize(light.direction);
        let (right, up) = emitter_frame(facing, shape.up);
        plan.shaped[index] = true;
        plan.emitters.push(PlannedEmitter {
            shape: planned,
            centre: light.position,
            facing,
            right,
            up,
            half,
            radiance: light
                .color
                .map(|channel| std::f32::consts::PI * channel / area),
            light: Some(index),
        });
    }
    for emitter in &scene.emitters {
        if plan.emitters.len() == MAX_EMITTERS {
            break;
        }
        let facing = normalize(emitter.direction);
        let (right, up) = emitter_frame(facing, emitter.up);
        plan.emitters.push(PlannedEmitter {
            shape: match emitter.shape {
                EmitterShape::Disc => PlannedShape::Disc,
                EmitterShape::Rect => PlannedShape::Rect,
                EmitterShape::Sphere => PlannedShape::Sphere,
            },
            centre: emitter.position,
            facing,
            right,
            up,
            half: [emitter.extent[0] * 0.5, emitter.extent[1] * 0.5],
            radiance: emitter.radiance,
            light: None,
        });
    }
    plan
}

/// The curvature, per millimetre, that row `row` of the skin table holds: `(row / last)²` of
/// [`SKIN_MAX_CURVATURE`], so [`skin_diffuse`] finds a curvature's row by a square root.
pub fn skin_table_curvature(row: usize) -> f32 {
    let along = row as f32 / (SKIN_TABLE_HEIGHT - 1) as f32;
    along * along * SKIN_MAX_CURVATURE
}

/// The skin table (ADR-794; Penner's pre-integrated skin shading): the diffuse light a
/// `:skin` surface gives back, red, green and blue, LINEAR, by the cosine between its normal
/// and the light ([`SKIN_TABLE_WIDTH`] columns, −1 … 1) and its curvature
/// ([`SKIN_TABLE_HEIGHT`] rows, [`skin_table_curvature`]), row by row. Built once, in Rust,
/// and the GPU target uploads it as a texture.
///
/// Each texel is Lambert's light blurred round a ring of the surface's radius r by the skin's
/// diffusion profile: `D(θ) = ∫ max(cos(θ + x), 0) · R(2r·sin(x/2)) dx / ∫ R(2r·sin(x/2)) dx`,
/// x from −π to π, `2r·sin(x/2)` the straight distance under the skin between two points of
/// the ring an angle x apart. `R` is [`SKIN_PROFILE`], each Gaussian of variance v taken as
/// `exp(−s²/2v) / √(2πv)`: the profile is a blur over the surface's two directions, and the
/// ring sees one, so each Gaussian is the 2D one of GPU Gems 3 with the direction along the
/// ring's axis integrated out, which leaves its weight what the table says. A flat surface
/// (row 0) is Lambert itself; on a curved one light is only moved along the ring, never added.
pub fn skin_table() -> &'static [[f32; 3]] {
    static TABLE: std::sync::OnceLock<Vec<[f32; 3]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(build_skin_table)
}

fn build_skin_table() -> Vec<[f32; 3]> {
    let mut table = Vec::with_capacity(SKIN_TABLE_WIDTH * SKIN_TABLE_HEIGHT);
    for row in 0..SKIN_TABLE_HEIGHT {
        let curvature = f64::from(skin_table_curvature(row));
        // each Gaussian round the ring: the angles it is read at with their weights, and the
        // weights' sum. Read out to six of its deviations (or the whole ring), so the
        // narrowest is integrated as finely as the widest.
        let rings: Vec<(Vec<(f64, f64)>, f64)> = SKIN_PROFILE
            .iter()
            .map(|gaussian| {
                if row == 0 {
                    return (Vec::new(), 0.0);
                }
                let variance = gaussian[0];
                let radius = 1.0 / curvature;
                let reach = 3.0 * variance.sqrt() / radius;
                let furthest = if reach >= 1.0 {
                    std::f64::consts::PI
                } else {
                    2.0 * reach.asin()
                };
                let step = 2.0 * furthest / SKIN_INTEGRATION_STEPS as f64;
                let samples: Vec<(f64, f64)> = (0..SKIN_INTEGRATION_STEPS)
                    .map(|index| {
                        let offset = -furthest + (index as f64 + 0.5) * step;
                        let distance = 2.0 * radius * (offset * 0.5).sin();
                        let weight = (-distance * distance / (2.0 * variance)).exp() * step
                            / (std::f64::consts::TAU * variance).sqrt();
                        (offset, weight)
                    })
                    .collect();
                let total = samples.iter().map(|(_, weight)| weight).sum();
                (samples, total)
            })
            .collect();
        for column in 0..SKIN_TABLE_WIDTH {
            let cosine = column as f64 / (SKIN_TABLE_WIDTH - 1) as f64 * 2.0 - 1.0;
            if row == 0 {
                table.push([cosine.max(0.0) as f32; 3]);
                continue;
            }
            let angle = cosine.clamp(-1.0, 1.0).acos();
            let mut light = [0.0f64; 3];
            let mut weight = [0.0f64; 3];
            for (gaussian, (samples, total)) in SKIN_PROFILE.iter().zip(&rings) {
                let lit: f64 = samples
                    .iter()
                    .map(|(offset, share)| (angle + offset).cos().max(0.0) * share)
                    .sum();
                for channel in 0..3 {
                    light[channel] += gaussian[channel + 1] * lit;
                    weight[channel] += gaussian[channel + 1] * total;
                }
            }
            table.push([0, 1, 2].map(|channel| (light[channel] / weight[channel]) as f32));
        }
    }
    table
}

/// A skin's flush (`:flush {:map h :weights [4] :color [r g b]}`, ADR-876): the blood that comes
/// into a face and goes again. `map` is an RGBA mask on its UVs marking four zones (its red the
/// first … its alpha the fourth), each texel how much of a zone's flush that skin takes. Each
/// zone's weight a frame, 0 … 1: the skin's own colour is multiplied by `color` (linear, what a
/// full flush leaves of red, green and blue: blood takes green most) as far as the mask times the
/// weights say, never past it. The game drives the weights from what she feels. The GPU painter
/// only (ADR-818).
#[derive(Clone, Debug, PartialEq)]
pub struct Flush {
    pub map: u32,
    pub weights: [f32; 4],
    pub color: [f32; 3],
    /// Which UV set its map is read by: 0 the mesh's first, 1 its second (`:uvs2`).
    pub uv: u32,
}

/// A skin's expression wrinkles (`:wrinkles {:compress h :stretch h :masks [h h] :weights [8]}`,
/// ADR-817): two tangent-space normal maps on its UVs, the folds of skin pushed together
/// (`compress`) and the smoothing of skin drawn tight (`stretch`), and two RGBA masks marking
/// eight zones (the first's red the first zone … the second's alpha the eighth). Each zone's
/// weight a frame: above 0 lays that much of the compress map's folds over the zone, below 0 that
/// much of the stretch map's. The game drives the weights from what her face does.
#[derive(Clone, Debug, PartialEq)]
pub struct Wrinkles {
    pub compress: u32,
    pub stretch: u32,
    pub masks: [u32; 2],
    pub weights: [f32; 8],
    /// Which UV set its four textures are read by: 0 the mesh's first, 1 its second (`:uvs2`, a
    /// head's own layout, finer than a whole body's).
    pub uv: u32,
}

/// An eye's frame in the world, as a vertex of an `:eye` surface carries it to its fragments
/// (ADR-796): the eye's centre, its axis and its texture's up — neither made unit length, the
/// axis's length being how much the model is scaled — and which eye of the material it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EyeFrame {
    pub centre: [f32; 3],
    pub axis: [f32; 3],
    pub up: [f32; 3],
    pub index: f32,
}

/// The frame of the eye a vertex at `rest` (the mesh's space, morphed) belongs to
/// ([`Eye::nearest`]), moved by `matrix`, the one that skins and places that vertex. The
/// shader's `eye_frame` is the same.
pub fn eye_frame(eye: &Eye, matrix: &[f32; 16], rest: [f32; 3]) -> EyeFrame {
    let index = eye.nearest(rest);
    let Some(at) = eye.eyes.get(index) else {
        return EyeFrame::default();
    };
    let centre = transform(matrix, at.centre, 1.0);
    let axis = transform(matrix, at.axis, 0.0);
    let up = transform(matrix, eye.up, 0.0);
    EyeFrame {
        centre: [centre[0], centre[1], centre[2]],
        axis: [axis[0], axis[1], axis[2]],
        up: [up[0], up[1], up[2]],
        index: index as f32,
    }
}

/// What a sight line meets in an eye ([`eye_seen`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeSeen {
    /// Whether it passed through the cornea. When not, the rest is the surface's own.
    pub through: bool,
    /// Where the base texture is read: under the cornea, where the bent line meets the iris.
    pub uv: [f32; 2],
    /// How much of the pupil is there, 0 … 1.
    pub pupil: f32,
    /// The normal the highlights are reflected about: the cornea's, the eyeball's own at the
    /// limbus and over the white (ADR-804).
    pub normal: [f32; 3],
    /// How much of that normal is the cornea's, 0 … 1.
    pub cornea: f32,
    /// How sharply the reflecting surface curves there.
    pub curvature: f32,
    /// The normal the light falls on under the cornea: the iris's, lit as a shallow bowl — the
    /// eye's axis leaning toward itself by the material's `concavity` times the distance from
    /// it (as a share of the iris's radius, 1 at most). The mesh's when not `through`.
    pub iris_normal: [f32; 3],
    /// The eye's unit axis, about which the light is bent on its way in ([`light_under_cornea`]).
    pub axis: [f32; 3],
    /// What its colour is multiplied by for the limbal ring ([`limbus_shade`]): 1 away from it.
    pub limbus: f32,
}

/// The limbal ring's shade at `rim` iris radii from the eye's axis (ADR-796): `1 − limbus ·
/// e^(−((rim − 1) / width)²)`, darkest at the iris's edge and fading both ways, into the iris
/// seen through the cornea and over the white beside it. The shader's is the same.
pub fn limbus_shade(eye: &Eye, rim: f32) -> f32 {
    let width = eye.limbus_width.max(1e-3);
    let off = (rim - 1.0) / width;
    1.0 - eye.limbus * (-off * off).exp()
}

/// What bends the light on its way to a surface under a cornea ([`shade`]): the eye's unit
/// `axis`, the normal of its front, and `ratio`, 1 over its refractive index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnderCornea {
    pub axis: [f32; 3],
    pub ratio: f32,
}

/// The light reaching a surface under a cornea (ADR-796): `to_light` the unit direction to
/// the light outside. Answers the unit direction it comes from inside, bent toward the eye's
/// axis by Snell's law at the eye's front, and the share of it that gets in: none from behind
/// the front, the rest less what the front reflects (Schlick, the reflectance at normal
/// incidence that of the index). So a light from the side still lights the iris, from 46° off
/// the axis at most, where on a bare disc it would graze it. The shader's is the same.
pub fn light_under_cornea(under: &UnderCornea, to_light: [f32; 3]) -> ([f32; 3], f32) {
    let cosine = dot(under.axis, to_light);
    if cosine <= 0.0 {
        return (to_light, 0.0);
    }
    let ratio = under.ratio;
    let inside = (1.0 - ratio * ratio * (1.0 - cosine * cosine)).max(0.0);
    let bend = inside.sqrt() - ratio * cosine;
    let bent = [0, 1, 2].map(|index| ratio * to_light[index] + bend * under.axis[index]);
    let head_on = (1.0 - ratio) / (1.0 + ratio);
    (bent, 1.0 - fresnel(head_on * head_on, cosine))
}

/// What the sight line through a fragment of an `:eye` surface meets (ADR-796): `world` the
/// fragment, `view` the unit direction from it to the viewer, `uv`, `normal` and `curvature`
/// the mesh's there, `frame` its eye's. The mesh only says which pixels the eye covers: the
/// line through the fragment is met with the cornea's sphere on the viewer's side, bent there
/// by Snell's law (`ior`), and followed to the iris's plane, and the texture is read at that
/// point's place on the iris's disc. A line that misses the cornea's cap (the white) keeps the
/// mesh's uv and the light falls on the mesh's normal, but it reflects about the eyeball's own
/// normal (ADR-804). The shader's `eye_seen` is the same.
pub fn eye_seen(
    eye: &Eye,
    frame: &EyeFrame,
    world: [f32; 3],
    view: [f32; 3],
    uv: [f32; 2],
    normal: [f32; 3],
    curvature: f32,
) -> EyeSeen {
    let missed = EyeSeen {
        through: false,
        uv,
        pupil: 0.0,
        normal,
        cornea: 0.0,
        curvature,
        iris_normal: normal,
        axis: [0.0; 3],
        limbus: 1.0,
    };
    let scale = dot(frame.axis, frame.axis).sqrt();
    let Some(at) = eye.eyes.get((frame.index + 0.5) as usize) else {
        return missed;
    };
    if scale <= 1e-12 {
        return missed;
    }
    let axis = [0, 1, 2].map(|index| frame.axis[index] / scale);
    // the white reflects as the ball it is (ADR-804): its own normal, not the mesh's, which
    // around the limbus may lean any way the mesh was modelled (a bowl for a painted iris)
    let ball = normalize([0, 1, 2].map(|index| world[index] - frame.centre[index]));
    let missed = EyeSeen {
        normal: ball,
        ..missed
    };
    let iris_radius = eye.iris_radius * scale;
    let cornea_radius = eye.cornea_radius * scale;
    let ball_radius = eye.radius * scale;
    // the white's share of the limbal ring: by its distance from the axis, on the eye's front
    let from_centre = [0, 1, 2].map(|index| world[index] - frame.centre[index]);
    let height = dot(from_centre, axis);
    let off_axis = [0, 1, 2].map(|index| from_centre[index] - axis[index] * height);
    let missed = EyeSeen {
        limbus: if height > 0.0 {
            limbus_shade(eye, dot(off_axis, off_axis).sqrt() / iris_radius.max(1e-9))
        } else {
            1.0
        },
        ..missed
    };
    // heights along the axis from the eye's centre: the limbus's plane, the cornea's centre,
    // the iris's plane
    let limbus_height = (ball_radius * ball_radius - iris_radius * iris_radius)
        .max(0.0)
        .sqrt();
    let cornea_height = limbus_height
        - (cornea_radius * cornea_radius - iris_radius * iris_radius)
            .max(0.0)
            .sqrt();
    let iris_height = cornea_height + cornea_radius - eye.iris_depth * scale;
    // the fragment from the cornea's centre, and where the line through it toward the viewer
    // leaves the cornea's sphere: where the sight line came in
    let from_cornea =
        [0, 1, 2].map(|index| world[index] - frame.centre[index] - axis[index] * cornea_height);
    let along = dot(from_cornea, view);
    let discriminant =
        along * along - (dot(from_cornea, from_cornea) - cornea_radius * cornea_radius);
    if discriminant < 0.0 {
        return missed;
    }
    let travel = discriminant.sqrt() - along;
    if travel < 0.0 {
        return missed;
    }
    let entry = [0, 1, 2].map(|index| from_cornea[index] + view[index] * travel);
    let entry_along = dot(entry, axis);
    if entry_along + cornea_height < limbus_height {
        return missed;
    }
    let cornea_normal = [0, 1, 2].map(|index| entry[index] / cornea_radius);
    // Snell: the line going in is −view, the index 1 outside
    let cosine = dot(cornea_normal, view);
    let ratio = 1.0 / eye.ior.max(1.0);
    let inside = (1.0 - ratio * ratio * (1.0 - cosine * cosine)).max(0.0);
    let bend = ratio * cosine - inside.sqrt();
    let bent = [0, 1, 2].map(|index| bend * cornea_normal[index] - ratio * view[index]);
    let sinking = dot(bent, axis);
    if sinking > -1e-6 {
        return missed;
    }
    let reach = (iris_height - entry_along - cornea_height) / sinking;
    // where it meets the iris's plane, from the eye's centre, in the texture's directions
    let hit =
        [0, 1, 2].map(|index| entry[index] + axis[index] * cornea_height + bent[index] * reach);
    let lean = dot(frame.up, axis);
    let up = normalize([0, 1, 2].map(|index| frame.up[index] - axis[index] * lean));
    let right = cross(up, axis);
    let across = dot(hit, right) / iris_radius;
    let above = dot(hit, up) / iris_radius;
    let rim = (across * across + above * above).sqrt();
    let pupil = if eye.pupil > 0.0 {
        1.0 - smoothstep(
            eye.pupil * (1.0 - PUPIL_EDGE),
            eye.pupil * (1.0 + PUPIL_EDGE),
            rim,
        )
    } else {
        0.0
    };
    // the cornea's normal, giving way to the mesh's toward the limbus
    let entry_out = [0, 1, 2].map(|index| entry[index] - axis[index] * entry_along);
    let entry_rim = dot(entry_out, entry_out).sqrt() / iris_radius;
    let cornea = 1.0 - smoothstep(CORNEA_EDGE, 1.0, entry_rim);
    // the iris as a shallow bowl: its normal leans toward the axis, more the further out
    let slope = eye.concavity / rim.max(1.0);
    let iris_normal = normalize(
        [0, 1, 2].map(|index| axis[index] - slope * (right[index] * across + up[index] * above)),
    );
    EyeSeen {
        through: true,
        uv: [
            at.iris_uv[0] + across * eye.iris_uv_radius,
            at.iris_uv[1] - above * eye.iris_uv_radius,
        ],
        pupil,
        // the cornea's normal, giving way to the ball's toward the limbus (ADR-804)
        normal: normalize(
            [0, 1, 2].map(|index| ball[index] + (cornea_normal[index] - ball[index]) * cornea),
        ),
        cornea,
        curvature: curvature + (1.0 / cornea_radius - curvature) * cornea,
        iris_normal,
        axis,
        limbus: limbus_shade(eye, rim),
    }
}

/// The terms `:show` can draw alone, each by its name and the number the shader takes it by
/// (`scene.picture.w`): a surface's albedo; the normal it is shaded with and its mesh's own; the
/// light alone (every diffuse term on a white surface: the lights, their shadows, the ambient);
/// the specular alone (every light's lobes and every reflection); the reflections of one layer
/// (a skin's first and second lobe, the coat); the ambient's occlusion; the first light's shadow.
pub const SHOWN_TERMS: [(&str, u32); 15] = [
    ("albedo", 1),
    ("normal", 2),
    ("surface-normal", 3),
    ("light", 4),
    ("specular", 5),
    ("lobe-a", 6),
    ("lobe-b", 7),
    ("coat", 8),
    ("occlusion", 9),
    ("shadow", 10),
    // the first emitter in the first lobe, as plain numbers (not tone mapped): how much of the
    // lobe lands on it (0 … 1; on the GPU the fit's integral of the lobe over its polygon,
    // ADR-896), the lobe's spread (radians), its reach on the emitter (metres) as ADR-795's box
    ("coverage", 11),
    ("spread", 12),
    ("reach", 13),
    // the first lobe's reflections with one factor left out: the lights' shaping of their own
    // emitters (shadow, cone and range), the emitters' coverage of the lobe
    ("lobe-a-unshaped", 14),
    ("lobe-a-uncovered", 15),
];

/// The number of the term `:show name` draws alone ([`SHOWN_TERMS`]), if it is one.
pub fn shown_term(name: &str) -> Option<u32> {
    SHOWN_TERMS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, number)| *number)
}

/// The curve a picture's exposed light is shown by (`:tone`, ADR-917). Each shows 18% grey as
/// [`Tone::AcesLuminance`] does, so a scene's exposure means the same under every one; they part
/// in the highlights, the saturated colours and the shadows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// `:aces-luminance`, the default (ADR-830): Narkowicz's ACES fit on the luminance alone (Rec.
    /// 709 weights), the colour scaled with it so its hue and chroma are the scene's, moved toward
    /// white only past the display's top. A colour whose peak passes the top before its luminance
    /// does (lit skin, red) is moved to white there and clips.
    #[default]
    AcesLuminance,
    /// `:agx`: Blender's AgX (Troy Sobotka's; the form Filament and three.js have it in): the
    /// colour in Rec. 2020, pulled in toward grey by its inset matrix, encoded log₂ from 12.47
    /// stops under middle grey to 4.03 over, through its sigmoid, out by its outset matrix and a
    /// 2.2 power. Every channel rolls to white smoothly; nothing clips below 16 times middle grey
    /// over the default, and a bright colour goes to white with a little hue drift.
    Agx,
    /// `:pbr-neutral`: Khronos PBR Neutral (Emmett Lalish, 2024): linear up to 0.76 less a small
    /// offset in the darks, then the peak compressed toward 1 and the colour moved toward white
    /// as it is: no hue shift at all, by construction.
    PbrNeutral,
}

impl Tone {
    /// Every curve, by its `:tone` name.
    pub const ALL: [(&'static str, Tone); 3] = [
        ("aces-luminance", Tone::AcesLuminance),
        ("agx", Tone::Agx),
        ("pbr-neutral", Tone::PbrNeutral),
    ];

    /// The curve named `name` (`:tone`'s keyword without its colon), if it is one.
    pub fn named(name: &str) -> Option<Tone> {
        Tone::ALL
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, tone)| *tone)
    }

    /// Its number in the shaders' uniforms (`finish.frame.y`, `scene.still.w`).
    pub fn number(self) -> u32 {
        match self {
            Tone::AcesLuminance => 0,
            Tone::Agx => 1,
            Tone::PbrNeutral => 2,
        }
    }
}

/// What the exposed light is multiplied by before AgX (`TONE_GAINS[1]`) and PBR Neutral
/// (`TONE_GAINS[2]`) so that each shows 18% grey as ADR-830's curve does (found by bisection;
/// the test `every_curve_shows_middle_grey_as_the_default_does` holds them to it).
pub const TONE_GAINS: [f32; 3] = [1.0, 1.333_301_3, 1.704_994];

const LUMINANCE_WEIGHTS_709: [f32; 3] = [0.2126, 0.7152, 0.0722];

fn luminance_709(colour: [f32; 3]) -> f32 {
    colour[0] * LUMINANCE_WEIGHTS_709[0]
        + colour[1] * LUMINANCE_WEIGHTS_709[1]
        + colour[2] * LUMINANCE_WEIGHTS_709[2]
}

fn times(matrix: [[f32; 3]; 3], colour: [f32; 3]) -> [f32; 3] {
    matrix.map(|row| row[0] * colour[0] + row[1] * colour[1] + row[2] * colour[2])
}

/// AgX's: linear sRGB into Rec. 2020 and through its inset, one matrix (rows); its outset; Rec.
/// 2020 back to linear sRGB; and the inverses of the three (`display_untone`).
pub const AGX_IN: [[f32; 3]; 3] = [
    [0.544_812_1, 0.373_797_44, 0.081_380_96],
    [0.140_419_35, 0.754_107_8, 0.105_396_75],
    [0.088_817_14, 0.178_859_76, 0.732_315_4],
];
pub const AGX_OUT: [[f32; 3]; 3] = [
    [1.127_100_6, -0.110_606_64, -0.016_493_939],
    [-0.141_329_76, 1.157_823_7, -0.016_493_939],
    [-0.141_329_76, -0.110_606_64, 1.251_936_4],
];
pub const REC2020_TO_SRGB: [[f32; 3]; 3] = [
    [1.6605, -0.5876, -0.0728],
    [-0.1246, 1.1329, -0.0083],
    [-0.0182, -0.1006, 1.1187],
];
pub const AGX_IN_INVERSE: [[f32; 3]; 3] = [
    [2.114_513_8, -1.027_465_8, -0.087_106_75],
    [-0.370_540_8, 1.552_986_4, -0.182_332_28],
    [-0.165_953_39, -0.254_685_6, 1.420_628_9],
];
pub const AGX_OUT_INVERSE: [[f32; 3]; 3] = [
    [0.899_796_96, 0.087_199_62, 0.013_003_425],
    [0.111_420_99, 0.875_575_6, 0.013_003_425],
    [0.111_420_99, 0.087_199_62, 0.801_379_4],
];
pub const SRGB_TO_REC2020: [[f32; 3]; 3] = [
    [0.627_409_4, 0.329_260_25, 0.043_271_894],
    [0.069_124_84, 0.919_548_6, 0.011_320_767],
    [0.016_423_358, 0.088_047_85, 0.895_616_7],
];
/// AgX's log₂ window: 12.47 stops under middle grey to 4.03 over.
pub const AGX_LEAST_LEVEL: f32 = -12.473_93;
pub const AGX_MOST_LEVEL: f32 = 4.026_069;

/// AgX's sigmoid, Benjamin Wrensch's sixth-degree fit to Blender's (rising on 0 … 1: its least
/// slope there is 0.107).
fn agx_sigmoid(encoded: f32) -> f32 {
    let square = encoded * encoded;
    let fourth = square * square;
    15.5 * fourth * square - 40.14 * fourth * encoded + 31.96 * fourth - 6.868 * square * encoded
        + 0.4298 * square
        + 0.1191 * encoded
        - 0.00232
}

fn agx(exposed: [f32; 3]) -> [f32; 3] {
    let inset = times(AGX_IN, exposed.map(|channel| channel * TONE_GAINS[1]));
    let shaped = inset.map(|channel| {
        let level = channel.max(1e-10).log2();
        agx_sigmoid(
            ((level - AGX_LEAST_LEVEL) / (AGX_MOST_LEVEL - AGX_LEAST_LEVEL)).clamp(0.0, 1.0),
        )
    });
    let outset = times(AGX_OUT, shaped).map(|channel| channel.max(0.0).powf(2.2));
    times(REC2020_TO_SRGB, outset)
}

fn agx_inverse(displayed: [f32; 3]) -> [f32; 3] {
    let outset = times(SRGB_TO_REC2020, displayed).map(|channel| channel.max(0.0).powf(1.0 / 2.2));
    let shaped = times(AGX_OUT_INVERSE, outset);
    let inset = shaped.map(|wanted| {
        // the sigmoid rises over 0 … 1: halved toward the encoding it shows as `wanted`
        let (mut low, mut high) = (0.0f32, 1.0f32);
        for _ in 0..24 {
            let middle = 0.5 * (low + high);
            if agx_sigmoid(middle) < wanted {
                low = middle;
            } else {
                high = middle;
            }
        }
        (0.5 * (low + high) * (AGX_MOST_LEVEL - AGX_LEAST_LEVEL) + AGX_LEAST_LEVEL).exp2()
    });
    times(AGX_IN_INVERSE, inset).map(|channel| channel.max(0.0) / TONE_GAINS[1])
}

/// PBR Neutral's: where the highlights' compression starts, and how fast they go to white.
const NEUTRAL_START: f32 = 0.8 - 0.04;
const NEUTRAL_DESATURATION: f32 = 0.15;

fn pbr_neutral(exposed: [f32; 3]) -> [f32; 3] {
    let colour = exposed.map(|channel| channel * TONE_GAINS[2]);
    let least = colour[0].min(colour[1]).min(colour[2]);
    let offset = if least < 0.08 {
        least - 6.25 * least * least
    } else {
        0.04
    };
    let colour = colour.map(|channel| channel - offset);
    let peak = colour[0].max(colour[1]).max(colour[2]);
    if peak < NEUTRAL_START {
        return colour;
    }
    let room = 1.0 - NEUTRAL_START;
    let new_peak = 1.0 - room * room / (peak + room - NEUTRAL_START);
    let toward = 1.0 - 1.0 / (NEUTRAL_DESATURATION * (peak - new_peak) + 1.0);
    colour.map(|channel| {
        let scaled = channel * new_peak / peak;
        scaled + (new_peak - scaled) * toward
    })
}

fn pbr_neutral_inverse(displayed: [f32; 3]) -> [f32; 3] {
    // the peak shown is the peak compressed (moving toward white keeps it): undo the compression
    // and the move toward white, then the offset, which the least channel shown names
    let shown_peak = displayed[0]
        .max(displayed[1])
        .max(displayed[2])
        .min(1.0 - 1e-6);
    let colour = if shown_peak < NEUTRAL_START {
        displayed
    } else {
        let room = 1.0 - NEUTRAL_START;
        let peak = room * room / (1.0 - shown_peak) - room + NEUTRAL_START;
        let kept = 1.0 / (NEUTRAL_DESATURATION * (peak - shown_peak) + 1.0);
        displayed.map(|channel| (channel - shown_peak * (1.0 - kept)) / kept * peak / shown_peak)
    };
    let least = colour[0].min(colour[1]).min(colour[2]).max(0.0);
    let offset = if least < 0.04 {
        // the least channel shown is 6.25 x² of the least given x, x under 0.08
        let given = (least / 6.25).sqrt();
        given - least
    } else {
        0.04
    };
    colour.map(|channel| (channel + offset).max(0.0) / TONE_GAINS[2])
}

fn aces_luminance(exposed: [f32; 3]) -> [f32; 3] {
    let fit =
        |amount: f32| (amount * (2.51 * amount + 0.03)) / (amount * (2.43 * amount + 0.59) + 0.14);
    let luminance = luminance_709(exposed);
    let mapped_luminance = fit(luminance);
    let mut mapped = exposed.map(|channel| channel * (mapped_luminance / luminance.max(1e-6)));
    let peak = mapped[0].max(mapped[1]).max(mapped[2]);
    if peak > 1.0 {
        let toward = ((peak - 1.0) / (peak - mapped_luminance).max(1e-6)).clamp(0.0, 1.0);
        mapped = mapped.map(|channel| channel + (mapped_luminance - channel) * toward);
    }
    mapped
}

/// The light ADR-830's curve shows as `shown`: its luminance inverted (the fit's quadratic), the
/// colour scaled with it. Exact, since a displayed colour's peak is at most 1, where the curve
/// never moves a colour toward white.
fn aces_luminance_inverse(shown: [f32; 3]) -> [f32; 3] {
    let wanted = luminance_709(shown);
    if wanted <= 1e-6 {
        // (the fit's slope at black: 0.03 / 0.14)
        return shown.map(|channel| channel * (0.14 / 0.03));
    }
    let (a, b, c) = (2.51 - 2.43 * wanted, 0.03 - 0.59 * wanted, -0.14 * wanted);
    let exposed = (-b + (b * b - 4.0 * a * c).sqrt()) / (2.0 * a);
    shown.map(|channel| channel * (exposed / wanted))
}

/// Exposed light as linear display light, 0 … 1 a channel, by the curve `tone` (ADR-917; ADR-830
/// the default). The finish pass's `tone` (`gpu/finish.rs`) is the same; the path tracer tones
/// its stills by it (ADR-886).
pub fn display_tone(exposed: [f32; 3], tone: Tone) -> [f32; 3] {
    let exposed = exposed.map(|channel| channel.max(0.0));
    let shown = match tone {
        Tone::AcesLuminance => aces_luminance(exposed),
        Tone::Agx => agx(exposed),
        Tone::PbrNeutral => pbr_neutral(exposed),
    };
    shown.map(|channel| channel.clamp(0.0, 1.0))
}

/// The light `tone` shows as `displayed` (linear display light, each channel 0 … 1): what a
/// colour given as displayed (the background, a `:show` picture, a flat colour) enters the light
/// as. Exact for every colour the curve can show (every one for ADR-830's; AgX and PBR Neutral
/// take a bright colour toward white, so a bright saturated colour they never show comes back
/// the nearest they do). The mesh shader's `untone` is the same.
pub fn display_untone(displayed: [f32; 3], tone: Tone) -> [f32; 3] {
    let shown = displayed.map(|channel| channel.clamp(0.0, 1.0));
    match tone {
        Tone::AcesLuminance => aces_luminance_inverse(shown),
        Tone::Agx => agx_inverse(shown),
        Tone::PbrNeutral => pbr_neutral_inverse(shown),
    }
}

/// How a skin's soft shadows are filtered (`:skin-shadows {:taps n :lifted bool}`, ADR-930): the
/// taps its soft shadow's search and filter each take (4 … 32), and whether the shadow its
/// scattered light takes at the terminator, where that light came in, is the point's own (`lifted`
/// true) rather than looked up again a red spread toward the light. Each is a trade of the user's
/// (2026-12-08): 16 taps and `lifted` saved 9 ms of the room's 31 at 1920 × 1080 for at most
/// 11/255 on her face. Every other surface keeps 32 taps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinShadows {
    pub taps: u32,
    pub lifted: bool,
}

impl Default for SkinShadows {
    fn default() -> SkinShadows {
        SkinShadows {
            taps: 16,
            lifted: true,
        }
    }
}

// --- shadow maps (ADR-788): planned here for the GPU --------------------------------------------

/// One shadow map a scene renders: the scene as a light sees it, depth only.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowView {
    /// Column-major, clip depth 0 (near) … 1 (far), as a camera's.
    pub view_proj: [f32; 16],
    /// Its side in texels.
    pub resolution: u32,
    /// The world size of one texel: 1 m in front of a perspective view (a spot's, a cube
    /// face's), anywhere in an orthographic one (a directional light's). Times a receiver's
    /// clip w (1 when orthographic) it is the texel's size there.
    pub texel: f32,
    /// The distances along its axis its depth 0 and 1 stand at (metres; a directional view's
    /// from an origin of its own, so only their difference means anything), and whether it is
    /// a perspective view, whose depth is not linear in distance: what turns a stored depth back
    /// into a distance ([`ShadowView::distance`]) for a soft shadow's penumbra (ADR-793).
    pub depth_range: [f32; 2],
    pub perspective: bool,
    /// Where its map is kept (ADR-800), set by [`shadow_plan`].
    pub map: ShadowMapSlot,
    /// Only `:contact-caster` draws are drawn into it (ADR-837: the camera's casters view).
    pub casters_only: bool,
    /// Only what lies under the garments is drawn into it, no `:garment` or see-through draw
    /// (ADR-842: the camera's view beneath the cloth, how far a knit stands off her skin).
    pub beneath_only: bool,
}

/// Where a shadow view's map is kept (ADR-800): which of the scene's two map arrays (0, the
/// largest views'; 1, every smaller view's), its layer in that array, and that array's side.
/// The view renders into the top-left `resolution`² of its layer; reads past that up to the
/// array's side find the layer cleared to the far plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShadowMapSlot {
    pub array: u32,
    pub layer: u32,
    pub side: u32,
}

/// The two map arrays a plan's views are kept in (ADR-800): array 0 at the largest view's
/// resolution, holding every view of that resolution; array 1 at the largest of the others',
/// holding the rest (side 0 and no layers when there are none). Two size classes, not an
/// atlas: one big map and smaller others is the case that needed it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShadowArrays {
    pub sides: [u32; 2],
    pub layers: [u32; 2],
}

impl ShadowArrays {
    /// The arrays views of these resolutions need.
    pub fn of(resolutions: &[u32]) -> ShadowArrays {
        let large = resolutions.iter().copied().max().unwrap_or(0);
        let small = resolutions
            .iter()
            .copied()
            .filter(|resolution| *resolution < large)
            .max()
            .unwrap_or(0);
        let in_large = resolutions
            .iter()
            .filter(|resolution| **resolution == large)
            .count() as u32;
        ShadowArrays {
            sides: [large, small],
            layers: [in_large, resolutions.len() as u32 - in_large],
        }
    }

    /// Which array a view of `resolution` is kept in.
    pub fn array_of(&self, resolution: u32) -> usize {
        usize::from(resolution < self.sides[0])
    }

    /// The texels both arrays hold together: what [`MAX_SHADOW_TEXELS`] limits.
    pub fn texels(&self) -> u64 {
        (0..2)
            .map(|array| {
                u64::from(self.layers[array])
                    * u64::from(self.sides[array])
                    * u64::from(self.sides[array])
            })
            .sum()
    }
}

/// The shadow maps a scene renders this frame, and which belong to which light.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowPlan {
    pub views: Vec<ShadowView>,
    /// Per light, by index: its first view and how many it has — none for a light without a
    /// shadow (or one there is nothing to fit to).
    pub lights: [(u32, u32); MAX_LIGHTS],
    /// The two map arrays the views are kept in (ADR-800); each view's `map` says where.
    pub arrays: ShadowArrays,
    /// Which view is the camera's depth for the ambient occlusion — none without it (or no
    /// room left for it).
    pub occlusion: Option<u32>,
    /// Which view is the camera's depth of `:contact-caster` draws alone (ADR-837) — none
    /// without the occlusion's view, a caster, or room.
    pub casters: Option<u32>,
    /// Which view is the camera's depth of what lies under the garments (ADR-842) — none
    /// without the occlusion's view, a knit letting skin through, or room.
    pub beneath: Option<u32>,
}

/// Strand `index`'s place in its mesh's random order: the index's bits mixed (MurmurHash3's
/// finaliser, one to one, so no two strands share a place and an order is the same every load).
fn strand_place(index: u32) -> u32 {
    let mut bits = index.wrapping_add(0x9e37_79b9);
    bits = (bits ^ (bits >> 16)).wrapping_mul(0x85eb_ca6b);
    bits = (bits ^ (bits >> 13)).wrapping_mul(0xc2b2_ae35);
    bits ^ (bits >> 16)
}

/// Where `draw`'s vertices can be in the world this frame — morphed, skinned and moved — from
/// its mesh's `bounds` alone: what the GPU fits a shadow map to.
/// How wide on screen, in pixels, a `:strand-lod` strand must be before every one is drawn
/// (ADR-881): below it the camera draws fewer, wider strands.
pub const STRAND_LOD_PIXELS: f32 = 1.0;

/// The fewest of its strands a `:strand-lod` draw is drawn with: a thirty-second, each four times
/// as wide as at the eighth it was held to. A woman across a room (her hair's root a twentieth of
/// a pixel) drew an eighth of her 47 000 strands, each still well under a pixel wide, for about a
/// millisecond of her room's frame (75, 2026-12-13). The shadow pass draws its own eighth of all
/// of them whatever the camera draws (ADR-813), at eight times their own width.
pub const STRAND_LOD_LEAST: f32 = 0.03125;

/// The share of a `:fibres` draw's strands the camera draws (ADR-881): its root's width in pixels
/// where its world `bounds` come nearest the eye, over [`STRAND_LOD_PIXELS`], held to
/// [`STRAND_LOD_LEAST`] … 1. A strand is drawn its width and 1.4 pixels more for its coverage
/// (ADR-813), so one far thinner than a pixel costs as much as one a pixel wide: a share of them,
/// each 1 / share as wide, covers the same and costs that share (Frostbite's and UE5's strand
/// LOD). Its triangles are ordered by their strand's random number at upload, so any leading
/// share of them is an even random choice of its strands. `picture_height` in pixels.
pub fn strand_share(
    view_proj: &[f32; 16],
    eye: [f32; 3],
    picture_height: f32,
    bounds: Bounds,
    root_width: f32,
    least_pixels: f32,
) -> f32 {
    // (the nearest point of the box to the eye: the hair's widest strands on screen)
    let nearest = [0, 1, 2].map(|axis| eye[axis].clamp(bounds[0][axis], bounds[1][axis]));
    // (the eye inside it: strands all round the camera, every one drawn)
    if nearest == eye {
        return 1.0;
    }
    let depth = view_proj[3] * nearest[0]
        + view_proj[7] * nearest[1]
        + view_proj[11] * nearest[2]
        + view_proj[15];
    // (a turned camera keeps its projection's vertical scale as the length of the matrix's
    // second row)
    let scale = (view_proj[1].powi(2) + view_proj[5].powi(2) + view_proj[9].powi(2)).sqrt();
    if depth <= 1e-6 || !scale.is_finite() || root_width <= 0.0 {
        return 1.0;
    }
    let pixels = root_width * scale / depth * picture_height * 0.5;
    (pixels / least_pixels.max(1e-3)).clamp(STRAND_LOD_LEAST, 1.0)
}

/// How long on screen, in pixels, a segment of a `:fibres` strand must be before its strands are
/// drawn as curves through their points (ADR-931): shorter, its corners are under a pixel or two.
pub const STRAND_CURVE_PIXELS: f32 = 8.0;

/// Whether a `:fibres` draw's strands are drawn as curves through their points (ADR-931): its
/// mean segment (`segment_length`, metres) longer than [`STRAND_CURVE_PIXELS`] on screen where its
/// world `bounds` come nearest the eye, measured as [`strand_share`] measures a strand's width.
pub fn strand_curved(
    view_proj: &[f32; 16],
    eye: [f32; 3],
    picture_height: f32,
    bounds: Bounds,
    segment_length: f32,
) -> bool {
    let nearest = [0, 1, 2].map(|axis| eye[axis].clamp(bounds[0][axis], bounds[1][axis]));
    if nearest == eye {
        return true;
    }
    let depth = view_proj[3] * nearest[0]
        + view_proj[7] * nearest[1]
        + view_proj[11] * nearest[2]
        + view_proj[15];
    let scale = (view_proj[1].powi(2) + view_proj[5].powi(2) + view_proj[9].powi(2)).sqrt();
    if depth <= 1e-6 || !scale.is_finite() || segment_length.is_nan() || segment_length <= 0.0 {
        return false;
    }
    segment_length * scale / depth * picture_height * 0.5 > STRAND_CURVE_PIXELS
}

pub fn draw_bounds(scene: &Scene, draw: &Draw, bounds: &MeshBounds) -> Option<Bounds> {
    // what the morphs can add to a position, before skinning
    let mut grow = [[0.0f32; 3]; 2];
    for &(target, weight) in &draw.morphs {
        if let Some(offsets) = bounds.morphs.get(target as usize) {
            for axis in 0..3 {
                let (low, high) = (weight * offsets[0][axis], weight * offsets[1][axis]);
                grow[0][axis] += low.min(high);
                grow[1][axis] += low.max(high);
            }
        }
    }
    let grown = |[low, high]: Bounds| -> Bounds {
        [
            [
                low[0] + grow[0][0],
                low[1] + grow[0][1],
                low[2] + grow[0][2],
            ],
            [
                high[0] + grow[1][0],
                high[1] + grow[1][1],
                high[2] + grow[1][2],
            ],
        ]
    };
    let palette = scene.palette_of(draw);
    let mut out = None;
    let mut add = |part: Bounds, matrix: &[f32; 16]| {
        for corner in corners(grown(part)) {
            let moved = transform(matrix, corner, 1.0);
            out = extend(out, [moved[0], moved[1], moved[2]]);
        }
    };
    if let Some(rigid) = bounds.rigid {
        add(rigid, &draw.model);
    }
    for &(joint, part) in &bounds.joints {
        let start = joint as usize * 16;
        match palette {
            Some(palette) if start + 16 <= palette.len() => {
                let mut joint_matrix = [0.0f32; 16];
                joint_matrix.copy_from_slice(&palette[start..start + 16]);
                add(part, &multiply(&draw.model, &joint_matrix));
            }
            // a joint the palette does not hold leaves its vertices where the model puts them
            _ => add(part, &draw.model),
        }
    }
    out
}

/// A right and an up direction square to `forward` (a unit vector): world up projected, or
/// world +z when `forward` is nearly vertical.
fn basis(forward: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let hint = if forward[1].abs() > 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let right = normalize(cross(forward, hint));
    (right, cross(right, forward))
}

/// A column-major matrix from its four rows.
fn from_rows(rows: [[f32; 4]; 4]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for (row, values) in rows.iter().enumerate() {
        for (column, value) in values.iter().enumerate() {
            out[column * 4 + row] = *value;
        }
    }
    out
}

/// A perspective view from `eye` along `forward` with a square field `tan_half` wide either
/// side of its axis, depth 0 at `near` … 1 at `far`.
pub(crate) fn perspective_view(
    eye: [f32; 3],
    forward: [f32; 3],
    tan_half: f32,
    near: f32,
    far: f32,
) -> [f32; 16] {
    let (right, up) = basis(forward);
    let scale = far / (far - near);
    let offset = far * near / (far - near);
    from_rows([
        [
            right[0] / tan_half,
            right[1] / tan_half,
            right[2] / tan_half,
            -dot(eye, right) / tan_half,
        ],
        [
            up[0] / tan_half,
            up[1] / tan_half,
            up[2] / tan_half,
            -dot(eye, up) / tan_half,
        ],
        [
            forward[0] * scale,
            forward[1] * scale,
            forward[2] * scale,
            -dot(eye, forward) * scale - offset,
        ],
        [forward[0], forward[1], forward[2], -dot(eye, forward)],
    ])
}

/// The axes a point light's six shadow views look along, in the order [`cube_face`] numbers
/// them.
const CUBE_FACES: [[f32; 3]; 6] = [
    [1.0, 0.0, 0.0],
    [-1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 0.0, -1.0],
];

/// The farthest a point of `world` is from `eye`, for a light with no `:range` to reach to.
fn farthest(eye: [f32; 3], world: Option<Bounds>) -> Option<f32> {
    let bounds = world?;
    corners(bounds)
        .iter()
        .map(|corner| {
            let offset = subtract(*corner, eye);
            dot(offset, offset).sqrt()
        })
        .reduce(f32::max)
}

/// A directional light's orthographic shadow view along `forward`, covering a sphere of `radius`
/// about `center` in a map `side` texels wide (ADR-788): its centre on the map's texel grid, so a
/// fit that moves slides whole texels and the edges of the shadows it casts do not crawl (and its
/// depth too with `snap_depth`, so a cascade following the camera keeps its very matrix while the
/// camera moves less than a texel, ADR-899); its depth through the sphere and back toward the
/// light past everything in `world`, which may cast into it.
fn orthographic_view(
    forward: [f32; 3],
    center: [f32; 3],
    radius: f32,
    side: u32,
    world: Option<Bounds>,
    snap_depth: bool,
) -> ShadowView {
    let (right, up) = basis(forward);
    let texel = 2.0 * radius / side as f32;
    let across = (dot(center, right) / texel).round() * texel;
    let down = (dot(center, up) / texel).round() * texel;
    let depth_center = if snap_depth {
        (dot(center, forward) / texel).round() * texel
    } else {
        dot(center, forward)
    };
    let (mut near, mut far) = (-radius, radius);
    if let Some(bounds) = world {
        for corner in corners(bounds) {
            let depth = dot(corner, forward) - depth_center;
            near = near.min(depth);
            far = far.max(depth);
        }
    }
    let pad = (far - near) * 0.01 + 0.01;
    let (near, far) = (near - pad, far + pad);
    let depth_scale = 1.0 / (far - near);
    let view_proj = from_rows([
        [
            right[0] / radius,
            right[1] / radius,
            right[2] / radius,
            -across / radius,
        ],
        [
            up[0] / radius,
            up[1] / radius,
            up[2] / radius,
            -down / radius,
        ],
        [
            forward[0] * depth_scale,
            forward[1] * depth_scale,
            forward[2] * depth_scale,
            -(depth_center + near) * depth_scale,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    ShadowView {
        view_proj,
        resolution: side,
        texel,
        depth_range: [near, far],
        perspective: false,
        map: ShadowMapSlot::default(),
        casters_only: false,
        beneath_only: false,
    }
}

/// Where a camera's view is cut for `count` cascades between `near` and `far` (distances from
/// the eye along its axis, ADR-899): the practical split scheme (Zhang, Sun, Xu and Lo 2006),
/// each end `split` of the way from the even ends to the logarithmic ones, which give each slice
/// the same share of the screen's depth. `count + 1` distances, `near` first and `far` last.
pub fn cascade_splits(near: f32, far: f32, count: u32, split: f32) -> Vec<f32> {
    let count = count.max(1);
    let split = split.clamp(0.0, 1.0);
    let near = near.max(1e-4);
    let far = far.max(near * 1.001);
    (0..=count)
        .map(|index| {
            let share = index as f32 / count as f32;
            let logarithmic = near * (far / near).powf(share);
            let even = near + (far - near) * share;
            if index == count {
                far
            } else {
                split * logarithmic + (1.0 - split) * even
            }
        })
        .collect()
}

/// A camera's view as a directional light's cascades cut it (ADR-899): the corners of its
/// picture at any distance from the eye along its axis, between the nearest and farthest
/// distances it sees. `None` for a matrix with no inverse.
struct CameraFrustum {
    /// The picture's four corners on the near plane, the axis's unit direction, and whether
    /// the view is a perspective one (its corners spreading from the eye) or orthographic.
    near_corners: [[f32; 3]; 4],
    forward: [f32; 3],
    perspective: bool,
    /// The near plane's and the far plane's distances from the eye (an orthographic view's from
    /// its near plane: 0 and its depth); the far one infinite for a projection without one.
    near: f32,
    far: f32,
    eye: [f32; 3],
}

impl CameraFrustum {
    fn of(view_proj: &[f32; 16], eye: [f32; 3]) -> Option<CameraFrustum> {
        let inverse = inverse(view_proj)?;
        let unproject = |across: f32, up: f32, depth: f32| -> Option<[f32; 3]> {
            let point = transform(&inverse, [across, up, depth], 1.0);
            (point[3].abs() > 1e-9 && point.iter().all(|value| value.is_finite()))
                .then(|| [0, 1, 2].map(|axis| point[axis] / point[3]))
        };
        let mut near_corners = [[0.0f32; 3]; 4];
        for (index, corner) in near_corners.iter_mut().enumerate() {
            let across = if index & 1 == 0 { -1.0 } else { 1.0 };
            let up = if index & 2 == 0 { -1.0 } else { 1.0 };
            *corner = unproject(across, up, 0.0)?;
        }
        // (w along its last row: a perspective view's distance from its eye, times the row's
        // length; an orthographic view's is 1 everywhere, its depth along its third row)
        let w_row = [view_proj[3], view_proj[7], view_proj[11]];
        let perspective = dot(w_row, w_row).sqrt() > 1e-6;
        if perspective {
            let forward = normalize(w_row);
            let distance_of = |point: [f32; 3]| dot(subtract(point, eye), forward);
            let near = distance_of(near_corners[0]);
            let far = unproject(0.0, 0.0, 1.0)
                .map(distance_of)
                .filter(|far| *far > near)
                .unwrap_or(f32::INFINITY);
            (near > 0.0).then_some(CameraFrustum {
                near_corners,
                forward,
                perspective,
                near,
                far,
                eye,
            })
        } else {
            let forward = normalize([view_proj[2], view_proj[6], view_proj[10]]);
            let far_middle = unproject(0.0, 0.0, 1.0)?;
            let near_middle = unproject(0.0, 0.0, 0.0)?;
            let far = dot(subtract(far_middle, near_middle), forward);
            (far > 0.0).then_some(CameraFrustum {
                near_corners,
                forward,
                perspective,
                near: 0.0,
                far,
                eye,
            })
        }
    }

    /// The picture's four corners at `distance` along the axis.
    fn corners_at(&self, distance: f32) -> [[f32; 3]; 4] {
        self.near_corners.map(|corner| {
            if self.perspective {
                let reach = distance / self.near;
                [0, 1, 2].map(|axis| self.eye[axis] + (corner[axis] - self.eye[axis]) * reach)
            } else {
                [0, 1, 2].map(|axis| corner[axis] + self.forward[axis] * (distance - self.near))
            }
        })
    }
}

/// A directional light's cascades (ADR-899) along `forward`, for the camera `view_proj` at
/// `eye`: the view from its near plane to the shadow's reach (its `distance`, or how far the
/// farthest corner of `world` is from the eye in quarter-octave steps, within the camera's far
/// plane) cut by [`cascade_splits`], and each slice's
/// map an orthographic view over the sphere about its eight corners. The sphere's radius is the
/// same however the camera turns, so a turn moves no shadow's edge, and its centre is on the
/// map's texel grid (`orthographic_view`), so a move does not either. The map covers the sphere
/// and [`CASCADE_MARGIN_TEXELS`] and [`CASCADE_BAND`] more, so the whole slice is read from it
/// unblended; its half-width is rounded up to a 32nd of its octave, so a camera whose matrix
/// wavers by a rounding (or a temporal jitter) keeps its maps' scale. None when the camera has no
/// inverse or there is nothing to fit to: the caller falls back to one map.
fn cascade_views(
    forward: [f32; 3],
    shadow: &Shadow,
    side: u32,
    world: Option<Bounds>,
    (view_proj, eye): (&[f32; 16], [f32; 3]),
) -> Vec<ShadowView> {
    let (Some(frustum), Some(bounds)) = (CameraFrustum::of(view_proj, eye), world) else {
        return Vec::new();
    };
    // (an orthographic camera sees every depth at one scale: its slices are even)
    let (near, split) = if frustum.perspective {
        (frustum.near, shadow.split)
    } else {
        (frustum.near, 0.0)
    };
    // (how far the scene's farthest corner is, whichever way the camera looks, so a turn keeps
    // the slices; in quarter-octave steps, so a camera moving through the scene changes them
    // seldom rather than every frame)
    let reach = match shadow.distance {
        Some(distance) => distance,
        None => {
            let origin = if frustum.perspective {
                eye
            } else {
                frustum.corners_at(0.0)[0]
            };
            let farthest = corners(bounds)
                .iter()
                .map(|corner| {
                    let offset = subtract(*corner, origin);
                    dot(offset, offset).sqrt()
                })
                .fold(1e-3f32, f32::max);
            2f32.powf((farthest.log2() * 4.0).ceil() / 4.0)
        }
    };
    let far = reach.min(frustum.far);
    if far <= near + 1e-3 || !far.is_finite() {
        return Vec::new();
    }
    let count = shadow.cascades.clamp(1, MAX_CASCADES);
    let splits = cascade_splits(near.max(1e-3), far, count, split);
    let inner = (1.0 - 2.0 * CASCADE_MARGIN_TEXELS / side as f32 - CASCADE_BAND).max(0.25);
    splits
        .windows(2)
        .map(|ends| {
            let slice: Vec<[f32; 3]> = frustum
                .corners_at(ends[0])
                .into_iter()
                .chain(frustum.corners_at(ends[1]))
                .collect();
            let center = slice
                .iter()
                .fold([0.0f32; 3], |sum, corner| {
                    [0, 1, 2].map(|axis| sum[axis] + corner[axis])
                })
                .map(|sum| sum / slice.len() as f32);
            let radius = slice
                .iter()
                .map(|corner| {
                    let offset = subtract(*corner, center);
                    dot(offset, offset).sqrt()
                })
                .fold(0.01f32, f32::max);
            let half = radius / inner;
            let step = 2f32.powf(half.log2().floor() - 5.0);
            orthographic_view(
                forward,
                center,
                (half / step).ceil() * step,
                side,
                world,
                true,
            )
        })
        .collect()
}

/// The shadow views of `light`, whose shadow is `shadow`, over a scene whose things lie in
/// `world`, a directional light's cut into its cascades along `camera`'s view (its matrix and eye,
/// ADR-899) when it has them and a camera is given: none when there is nothing to fit them to.
fn light_views(
    light: &Light,
    shadow: &Shadow,
    world: Option<Bounds>,
    camera: Option<(&[f32; 16], [f32; 3])>,
) -> Vec<ShadowView> {
    let side = shadow.resolution.clamp(MIN_SHADOW_SIDE, MAX_SHADOW_SIDE);
    let far_of = || {
        let far = if light.range > 0.0 {
            Some(light.range)
        } else {
            farthest(light.position, world).map(|far| far * 1.01)
        }?;
        let near = shadow.near.min(far * 0.5).max(1e-4);
        Some((near, far.max(near * 2.0)))
    };
    match light.kind {
        LightKind::Directional => {
            let forward = normalize(light.direction);
            // (cut along the camera's view, ADR-899: the GPU painter's plan, with a camera to cut)
            if let Some(camera) = camera.filter(|_| shadow.cascades > 1) {
                let cascades = cascade_views(forward, shadow, side, world, camera);
                if !cascades.is_empty() {
                    return cascades;
                }
            }
            let middle = |[low, high]: Bounds| [0, 1, 2].map(|axis| (low[axis] + high[axis]) * 0.5);
            let (center, radius) = match (shadow.extent, world) {
                (Some(extent), _) => (
                    shadow.center.or(world.map(middle)).unwrap_or([0.0; 3]),
                    extent,
                ),
                (None, Some(bounds)) => {
                    let diagonal = subtract(bounds[1], bounds[0]);
                    let half = (dot(diagonal, diagonal).sqrt() * 0.5).max(0.01);
                    // a quarter-octave step, so a fit following a moving figure changes its
                    // scale seldom rather than every frame
                    (middle(bounds), 2f32.powf((half.log2() * 4.0).ceil() / 4.0))
                }
                (None, None) => return Vec::new(),
            };
            vec![orthographic_view(
                forward, center, radius, side, world, false,
            )]
        }
        LightKind::Spot => {
            let Some((near, far)) = far_of() else {
                return Vec::new();
            };
            let tan_half = light.cone[1].tan().clamp(1e-3, 1e3);
            vec![ShadowView {
                view_proj: perspective_view(
                    light.position,
                    normalize(light.direction),
                    tan_half,
                    near,
                    far,
                ),
                resolution: side,
                texel: 2.0 * tan_half / side as f32,
                depth_range: [near, far],
                perspective: true,
                map: ShadowMapSlot::default(),
                casters_only: false,
                beneath_only: false,
            }]
        }
        LightKind::Point => {
            let Some((near, far)) = far_of() else {
                return Vec::new();
            };
            // a little wider than a quarter turn, so a receiver's filter on a face's edge
            // reads that face's own texels
            let tan_half = side as f32 / (side as f32 - 2.0 * CUBE_MARGIN);
            CUBE_FACES
                .iter()
                .map(|forward| ShadowView {
                    view_proj: perspective_view(light.position, *forward, tan_half, near, far),
                    resolution: side,
                    texel: 2.0 * tan_half / side as f32,
                    depth_range: [near, far],
                    perspective: true,
                    map: ShadowMapSlot::default(),
                    casters_only: false,
                    beneath_only: false,
                })
                .collect()
        }
    }
}

/// The shadow maps `scene` renders this frame, its things lying in `world` (the union of its
/// draws' [`draw_bounds`]): the first [`MAX_SHADOWS`] shadowed lights' views, within
/// [`MAX_SHADOW_TEXELS`] counted as the two map arrays hold them ([`ShadowArrays::texels`],
/// ADR-800; the spec parser refuses a scene asking for more). A light whose views would pass
/// the limit is skipped.
pub fn shadow_plan(scene: &Scene, world: Option<Bounds>) -> ShadowPlan {
    plan_shadows(scene, world, true)
}

/// [`shadow_plan`], with a directional light's cascades cut along the camera's view or not.
fn plan_shadows(scene: &Scene, world: Option<Bounds>, cascaded: bool) -> ShadowPlan {
    let mut plan = ShadowPlan {
        views: Vec::new(),
        lights: [(0, 0); MAX_LIGHTS],
        arrays: ShadowArrays::default(),
        occlusion: None,
        casters: None,
        beneath: None,
    };
    // the texels the plan's views and `more` would need together
    let texels_with = |views: &[ShadowView], more: &[u32]| {
        let resolutions: Vec<u32> = views
            .iter()
            .map(|view| view.resolution)
            .chain(more.iter().copied())
            .collect();
        ShadowArrays::of(&resolutions).texels()
    };
    let mut shadowed = 0;
    for (index, light) in scene.lights.iter().enumerate().take(MAX_LIGHTS) {
        let Some(shadow) = &light.shadow else {
            continue;
        };
        if shadowed == MAX_SHADOWS {
            break;
        }
        let camera = cascaded.then_some((&scene.view_proj, scene.eye));
        let views = light_views(light, shadow, world, camera);
        if views.is_empty() {
            continue;
        }
        let resolutions: Vec<u32> = views.iter().map(|view| view.resolution).collect();
        if texels_with(&plan.views, &resolutions) > MAX_SHADOW_TEXELS {
            continue;
        }
        shadowed += 1;
        plan.lights[index] = (plan.views.len() as u32, views.len() as u32);
        plan.views.extend(views);
    }
    // the ambient occlusion's view: the camera's own, square (its depth is read by where a
    // point falls in the picture, not texel for pixel), as fine as the picture up to a limit
    // (also for the ground-truth occlusion's pass and the contact shadows' march, ADR-885, and
    // the screen-space reflections' march, ADR-897, and the screen-space global illumination's
    // gather, ADR-898, and the depth of field's blur, ADR-902, which read the same view)
    let camera_depth = scene.ambient_occlusion.is_some()
        || scene.gtao.is_some()
        || scene.contact_shadows.is_some()
        || scene.ssr.is_some()
        || scene.ssgi.is_some()
        || scene.depth_of_field.is_some();
    if camera_depth && plan.views.len() < MAX_SHADOW_VIEWS {
        let (width, height) = scene.pixel_size();
        let side = width.max(height).clamp(MIN_SHADOW_SIDE, MAX_OCCLUSION_SIDE);
        if texels_with(&plan.views, &[side]) <= MAX_SHADOW_TEXELS {
            plan.occlusion = Some(plan.views.len() as u32);
            plan.views.push(ShadowView {
                view_proj: scene.view_proj,
                resolution: side,
                texel: 0.0,
                // no penumbra is read from it: the occlusion turns its depths into distances
                // from the camera's own matrix (`view_distance`)
                depth_range: [0.0, 1.0],
                perspective: false,
                map: ShadowMapSlot::default(),
                casters_only: false,
                beneath_only: false,
            });
            // and the same view of the `:contact-caster` draws alone (ADR-837), when there are
            // any: what a skin's contact march reads, so cloth shades the skin under its edges
            // while the skin's own creases, never in it, shade nothing
            let casters = scene.draws.iter().any(|draw| draw.material.contact_caster);
            if casters
                && plan.views.len() < MAX_SHADOW_VIEWS
                && texels_with(&plan.views, &[side]) <= MAX_SHADOW_TEXELS
            {
                plan.casters = Some(plan.views.len() as u32);
                let mut view = plan.views[plan.views.len() - 1].clone();
                view.casters_only = true;
                plan.views.push(view);
            }
            // and the same view of what lies under the garments (ADR-842), when a knit lets her
            // skin through: how far the cloth stands off what is beneath it at each pixel
            let knits = scene.draws.iter().any(|draw| draw.material.knit_through());
            if knits
                && plan.views.len() < MAX_SHADOW_VIEWS
                && texels_with(&plan.views, &[side]) <= MAX_SHADOW_TEXELS
            {
                plan.beneath = Some(plan.views.len() as u32);
                let mut view = plan.views[plan.occlusion.unwrap_or(0) as usize].clone();
                view.casters_only = false;
                view.beneath_only = true;
                plan.views.push(view);
            }
        }
    }
    // each view to its array, in order: a view at the largest resolution in array 0, any
    // smaller one in array 1
    let resolutions: Vec<u32> = plan.views.iter().map(|view| view.resolution).collect();
    plan.arrays = ShadowArrays::of(&resolutions);
    let mut next = [0u32; 2];
    for view in &mut plan.views {
        let array = plan.arrays.array_of(view.resolution);
        view.map = ShadowMapSlot {
            array: array as u32,
            layer: next[array],
            side: plan.arrays.sides[array],
        };
        next[array] += 1;
    }
    plan
}

// --- textures and their mips -------------------------------------------------------------------

/// A texture as the path tracer samples it: straight-alpha RGBA bytes.
pub struct TextureRef<'a> {
    pub w: u32,
    pub h: u32,
    pub rgba: &'a [u8],
    /// Its mip chain ([`mip_chain`]): empty for a texture sampled at its own size only.
    pub levels: &'a [MipLevel],
}

/// The alpha a `:coverage` texture's mip levels keep the share of texels above: the middle of a
/// `:hair` surface's coverage at its usual cutoff of a half.
pub const COVERAGE_CUTOFF: f32 = 0.5;

/// One level of a texture's mip chain below its own size: half the size of the level above
/// (rounded down, at least 1), straight-alpha RGBA bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct MipLevel {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// The mip chain of a smooth texture (`w`×`h` straight-alpha `rgba`), every level below its own
/// down to 1×1: each texel the average of the (up to) four under it, weighted by their alpha —
/// premultiplied, so a transparent texel's colour does not bleed into a strand's edge — so a
/// texture seen small (fine hair, far away) reads as its average, not as the few texels that
/// happen to land on a pixel (aliasing: crimp and glitter). Alpha averages too: what a
/// `:hair` surface's coverage reads. With a `coverage` cutoff (a `:coverage` texture, at
/// [`COVERAGE_CUTOFF`]) each level's alpha is scaled so as many of its texels reach the cutoff,
/// as a share, as at the texture's own size (Castaño's coverage-preserving mips): fine strands
/// keep their density with distance instead of averaging into a faint, uniform sheet. The GPU
/// target uploads these levels (ADR-786).
pub fn mip_chain(rgba: &[u8], w: u32, h: u32, coverage: Option<f32>) -> Vec<MipLevel> {
    mip_levels(rgba, w, h, coverage, false)
}

/// The mip chain of a picture's colour (`:colour`, ADR-868): as [`mip_chain`], each level's
/// colour averaged in linear light (decoded from sRGB, weighted by alpha, encoded again).
pub fn colour_mip_chain(rgba: &[u8], w: u32, h: u32) -> Vec<MipLevel> {
    mip_levels(rgba, w, h, None, true)
}

fn mip_levels(
    rgba: &[u8],
    w: u32,
    h: u32,
    coverage: Option<f32>,
    linear_light: bool,
) -> Vec<MipLevel> {
    // (a byte decoded to light, and light encoded to the nearest byte, for a colour's levels)
    let decode = |byte: u8| -> f32 {
        if linear_light {
            srgb_to_linear(f32::from(byte) / 255.0) * 255.0
        } else {
            f32::from(byte)
        }
    };
    let encode = |value: f32| -> f32 {
        if linear_light {
            linear_to_srgb((value / 255.0).clamp(0.0, 1.0)) * 255.0
        } else {
            value
        }
    };
    let mut levels: Vec<MipLevel> = Vec::new();
    let (mut width, mut height) = (w as usize, h as usize);
    if rgba.len() < width * height * 4 {
        return levels;
    }
    // the share of texels at or above the cutoff at the texture's own size, which every level
    // keeps (a coverage texture's)
    let covered_share = |bytes: &[u8], cutoff: f32, scale: f32| {
        let texels = bytes.len() / 4;
        let covered = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|texel| (f32::from(texel[3]) / 255.0 * scale).min(1.0) >= cutoff)
            .count();
        covered as f32 / texels.max(1) as f32
    };
    let target = coverage.map(|cutoff| covered_share(rgba, cutoff, 1.0));
    // each level averages the one above as it was averaged, not as it was rescaled
    let mut above: Vec<u8> = rgba.to_vec();
    while width > 1 || height > 1 {
        let (next_width, next_height) = ((width / 2).max(1), (height / 2).max(1));
        let mut out = vec![0u8; next_width * next_height * 4];
        for row in 0..next_height {
            for column in 0..next_width {
                let mut sum = [0.0f32; 4];
                for (step_row, step_column) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let source_row = (row * 2 + step_row).min(height - 1);
                    let source_column = (column * 2 + step_column).min(width - 1);
                    let start = (source_row * width + source_column) * 4;
                    let alpha = f32::from(above[start + 3]) / 255.0;
                    for channel in 0..3 {
                        sum[channel] += decode(above[start + channel]) * alpha;
                    }
                    sum[3] += alpha;
                }
                let start = (row * next_width + column) * 4;
                if sum[3] > 1e-6 {
                    for channel in 0..3 {
                        out[start + channel] =
                            encode(sum[channel] / sum[3]).round().clamp(0.0, 255.0) as u8;
                    }
                }
                out[start + 3] = (sum[3] / 4.0 * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        let mut kept = out.clone();
        if let (Some(cutoff), Some(target)) = (coverage, target) {
            // the alpha scale that keeps the covered share (Castaño): found by halving, the
            // share growing with the scale
            let (mut low, mut high) = (0.0f32, 8.0f32);
            for _ in 0..16 {
                let middle = 0.5 * (low + high);
                if covered_share(&out, cutoff, middle) < target {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            // the bracket's upper end: never less covered than the texture itself
            let scale = high;
            for texel in kept.as_chunks_mut::<4>().0 {
                texel[3] = (f32::from(texel[3]) * scale).round().clamp(0.0, 255.0) as u8;
            }
        }
        levels.push(MipLevel {
            w: next_width as u32,
            h: next_height as u32,
            rgba: kept,
        });
        above = out;
        (width, height) = (next_width, next_height);
    }
    levels
}

/// A texel bilinearly filtered at `(u, v)` (repeating), each channel 0 … 1, still encoded.

/// `texture` at `u, v` as numbers (ADR-817, a `:data` texture: wrinkle maps, zone masks): bilinear
/// at its own size, every channel raw (its alpha a fourth number, nothing premultiplied), as the
/// GPU's linear sampler reads a `:data` texture stored as given.
pub(crate) fn sample_raw(texture: &TextureRef, u: f32, v: f32) -> [f32; 4] {
    if texture.w == 0 || texture.h == 0 || texture.rgba.len() < (texture.w * texture.h * 4) as usize
    {
        return [1.0; 4];
    }
    let (width, height) = (texture.w as i64, texture.h as i64);
    let across = u.rem_euclid(1.0) * width as f32 - 0.5;
    let down = v.rem_euclid(1.0) * height as f32 - 0.5;
    let (left, top) = (across.floor(), down.floor());
    let (fraction_x, fraction_y) = (across - left, down - top);
    let texel = |column: i64, row: i64| {
        let column = column.rem_euclid(width) as usize;
        let row = row.rem_euclid(height) as usize;
        let start = (row * texture.w as usize + column) * 4;
        std::array::from_fn::<f32, 4, _>(|channel| texture.rgba[start + channel] as f32 / 255.0)
    };
    let (left, top) = (left as i64, top as i64);
    let (top_left, top_right) = (texel(left, top), texel(left + 1, top));
    let (bottom_left, bottom_right) = (texel(left, top + 1), texel(left + 1, top + 1));
    std::array::from_fn(|channel| {
        let upper = top_left[channel] + (top_right[channel] - top_left[channel]) * fraction_x;
        let lower =
            bottom_left[channel] + (bottom_right[channel] - bottom_left[channel]) * fraction_x;
        upper + (lower - upper) * fraction_y
    })
}
pub(crate) fn sample(texture: &TextureRef, u: f32, v: f32) -> [f32; 4] {
    if texture.w == 0 || texture.h == 0 || texture.rgba.len() < (texture.w * texture.h * 4) as usize
    {
        return [1.0; 4];
    }
    let (width, height) = (texture.w as i64, texture.h as i64);
    let across = u.rem_euclid(1.0) * width as f32 - 0.5;
    let down = v.rem_euclid(1.0) * height as f32 - 0.5;
    let (left, top) = (across.floor(), down.floor());
    let (fraction_x, fraction_y) = (across - left, down - top);
    let texel = |column: i64, row: i64| {
        let column = column.rem_euclid(width) as usize;
        let row = row.rem_euclid(height) as usize;
        let start = (row * texture.w as usize + column) * 4;
        let pixel = &texture.rgba[start..start + 4];
        let alpha = pixel[3] as f32 / 255.0;
        // filtered premultiplied, so a transparent texel's colour does not bleed in
        [
            pixel[0] as f32 / 255.0 * alpha,
            pixel[1] as f32 / 255.0 * alpha,
            pixel[2] as f32 / 255.0 * alpha,
            alpha,
        ]
    };
    let (left, top) = (left as i64, top as i64);
    let (top_left, top_right) = (texel(left, top), texel(left + 1, top));
    let (bottom_left, bottom_right) = (texel(left, top + 1), texel(left + 1, top + 1));
    let mut out = [0.0f32; 4];
    for channel in 0..4 {
        let upper = top_left[channel] + (top_right[channel] - top_left[channel]) * fraction_x;
        let lower =
            bottom_left[channel] + (bottom_right[channel] - bottom_left[channel]) * fraction_x;
        out[channel] = upper + (lower - upper) * fraction_y;
    }
    let coverage = out[3];
    if coverage > 1e-6 {
        for value in out.iter_mut().take(3) {
            *value /= coverage;
        }
    }
    out
}

pub(crate) fn transform(matrix: &[f32; 16], point: [f32; 3], w: f32) -> [f32; 4] {
    [
        matrix[0] * point[0] + matrix[4] * point[1] + matrix[8] * point[2] + matrix[12] * w,
        matrix[1] * point[0] + matrix[5] * point[1] + matrix[9] * point[2] + matrix[13] * w,
        matrix[2] * point[0] + matrix[6] * point[1] + matrix[10] * point[2] + matrix[14] * w,
        matrix[3] * point[0] + matrix[7] * point[1] + matrix[11] * point[2] + matrix[15] * w,
    ]
}

/// The inverse of a column-major 4×4 matrix (`None` when it has none).
pub(crate) fn inverse(matrix: &[f32; 16]) -> Option<[f32; 16]> {
    let m: Vec<f64> = matrix.iter().map(|&value| f64::from(value)).collect();
    let mut inv = [0.0f64; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];
    let determinant = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if determinant.abs() < 1e-30 {
        return None;
    }
    Some(inv.map(|value| (value / determinant) as f32))
}

fn multiply(left: &[f32; 16], right: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for column in 0..4 {
        for row in 0..4 {
            out[column * 4 + row] = (0..4)
                .map(|term| left[term * 4 + row] * right[column * 4 + term])
                .sum();
        }
    }
    out
}

/// A palette's joints split for skinning that blends rotations (ADR-814): each joint matrix's
/// 3×3 `A` as its rotation `R` (a unit quaternion `[x y z w]`, by polar decomposition) and what
/// is left of it, `S = Rᵀ·A` (its scale and shear; the identity for a rigid joint), nine floats
/// column by column. The GPU reads the same, packed four vec4 a joint (`scenes::joint_rotations`).
#[derive(Clone, Debug, PartialEq)]
pub struct JointRotations {
    pub quaternions: Vec<[f32; 4]>,
    pub stretches: Vec<[f32; 9]>,
}

/// The rotation in `A`'s polar decomposition (`A = R·S`), by averaging with its inverse
/// transpose until it settles (Higham's iteration: a rigid or mildly scaled joint in two or three
/// steps); a singular `A` gives the identity.
fn polar_rotation(a: [f32; 9]) -> [f32; 9] {
    let mut rotation = a;
    for _ in 0..12 {
        let [m00, m10, m20, m01, m11, m21, m02, m12, m22] = rotation;
        let c00 = m11 * m22 - m12 * m21;
        let c01 = m12 * m20 - m10 * m22;
        let c02 = m10 * m21 - m11 * m20;
        let determinant = m00 * c00 + m01 * c01 + m02 * c02;
        if determinant.abs() < 1e-12 {
            return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        }
        // the inverse transpose: the cofactor matrix over the determinant, listed column by
        // column (C00 C10 C20, C01 C11 C21, C02 C12 C22)
        let inverse_transpose = [
            c00,
            m02 * m21 - m01 * m22,
            m01 * m12 - m02 * m11,
            c01,
            m00 * m22 - m02 * m20,
            m02 * m10 - m00 * m12,
            c02,
            m01 * m20 - m00 * m21,
            m00 * m11 - m01 * m10,
        ]
        .map(|value| value / determinant);
        let next: [f32; 9] = std::array::from_fn(|at| 0.5 * (rotation[at] + inverse_transpose[at]));
        let change: f32 = next.iter().zip(&rotation).map(|(a, b)| (a - b).abs()).sum();
        rotation = next;
        if change < 1e-7 {
            break;
        }
    }
    rotation
}

/// A rotation matrix (column by column) as a unit quaternion `[x y z w]`.
fn quaternion_of(rotation: [f32; 9]) -> [f32; 4] {
    let [m00, m10, m20, m01, m11, m21, m02, m12, m22] = rotation;
    let trace = m00 + m11 + m22;
    let quaternion = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    };
    let length = quaternion
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    quaternion.map(|value| value / length.max(1e-12))
}

/// A unit quaternion `[x y z w]` as a rotation matrix, column by column.
fn rotation_of(quaternion: [f32; 4]) -> [f32; 9] {
    let [x, y, z, w] = quaternion;
    [
        1.0 - 2.0 * (y * y + z * z),
        2.0 * (x * y + z * w),
        2.0 * (x * z - y * w),
        2.0 * (x * y - z * w),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z + x * w),
        2.0 * (x * z + y * w),
        2.0 * (y * z - x * w),
        1.0 - 2.0 * (x * x + y * y),
    ]
}

/// Every joint of `palette` (16 floats a joint, column-major) split into its rotation and the
/// rest ([`JointRotations`], ADR-814).
pub fn joint_rotations(palette: &[f32]) -> JointRotations {
    let joints = palette.len() / 16;
    let mut quaternions = Vec::with_capacity(joints);
    let mut stretches = Vec::with_capacity(joints);
    for joint in 0..joints {
        let m = &palette[joint * 16..joint * 16 + 16];
        let a = [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]];
        let rotation = polar_rotation(a);
        // S = Rᵀ·A, column by column
        let stretch: [f32; 9] = std::array::from_fn(|at| {
            let (column, row) = (at / 3, at % 3);
            (0..3)
                .map(|term| rotation[row * 3 + term] * a[column * 3 + term])
                .sum()
        });
        quaternions.push(quaternion_of(rotation));
        stretches.push(stretch);
    }
    JointRotations {
        quaternions,
        stretches,
    }
}

/// The skinning matrix of vertex `index` — the weighted sum of its joints' palette matrices,
/// a joint past the palette's end skipped — or `None` for a rigid draw or a vertex no joint
/// of the palette moves. A mesh with `centres`, given its palette's `rotations`, skins a vertex
/// on more than one joint by blending ROTATIONS instead (ADR-814, Le & Hodgins 2016): the joints'
/// quaternions summed sign-aligned with the heaviest's and normalised, `R`; their stretches summed
/// by weight, `S̄`; the matrix `[R·S̄ | L·p* − R·S̄·p*]`, which turns the vertex rigidly about its
/// centre `p*` and puts that centre where the blended matrices `L` put it. The shader skins the
/// same way (`vs_mesh`).
pub fn skin_matrix(
    mesh: &Mesh,
    palette: Option<&[f32]>,
    rotations: Option<&JointRotations>,
    index: usize,
) -> Option<[f32; 16]> {
    let palette = palette?;
    if mesh.joints.is_empty() {
        return None;
    }
    let influences = mesh.influences(index);
    let mut out = [0.0f32; 16];
    let mut moving = 0;
    let mut heaviest: Option<(usize, f32)> = None;
    for &(joint, weight) in &influences {
        let start = joint as usize * 16;
        if weight <= 0.0 || start + 16 > palette.len() {
            continue;
        }
        moving += 1;
        if heaviest.is_none_or(|(_, most)| weight > most) {
            heaviest = Some((joint as usize, weight));
        }
        for (slot, value) in out.iter_mut().zip(&palette[start..start + 16]) {
            *slot += weight * value;
        }
    }
    let (Some(rotations), Some(centre), Some((first, _))) =
        (rotations, mesh.centres.get(index), heaviest)
    else {
        return (moving > 0).then_some(out);
    };
    if moving < 2 || first >= rotations.quaternions.len() {
        return Some(out);
    }
    let reference = rotations.quaternions[first];
    let mut quaternion = [0.0f32; 4];
    let mut stretch = [0.0f32; 9];
    for &(joint, weight) in &influences {
        let joint = joint as usize;
        if weight <= 0.0 || joint * 16 + 16 > palette.len() || joint >= rotations.quaternions.len()
        {
            continue;
        }
        let q = rotations.quaternions[joint];
        let aligned = if q.iter().zip(&reference).map(|(a, b)| a * b).sum::<f32>() < 0.0 {
            -weight
        } else {
            weight
        };
        for (slot, value) in quaternion.iter_mut().zip(q) {
            *slot += aligned * value;
        }
        for (slot, value) in stretch.iter_mut().zip(rotations.stretches[joint]) {
            *slot += weight * value;
        }
    }
    let length = quaternion
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    if length < 1e-8 {
        return Some(out);
    }
    let rotation = rotation_of(quaternion.map(|value| value / length));
    // R·S̄, column by column
    let turned: [f32; 9] = std::array::from_fn(|at| {
        let (column, row) = (at / 3, at % 3);
        (0..3)
            .map(|term| rotation[term * 3 + row] * stretch[column * 3 + term])
            .sum()
    });
    let lbs_centre = transform(&out, *centre, 1.0);
    let moved_centre: [f32; 3] = std::array::from_fn(|row| {
        (0..3)
            .map(|column| turned[column * 3 + row] * centre[column])
            .sum()
    });
    Some([
        turned[0],
        turned[1],
        turned[2],
        0.0,
        turned[3],
        turned[4],
        turned[5],
        0.0,
        turned[6],
        turned[7],
        turned[8],
        0.0,
        lbs_centre[0] - moved_centre[0],
        lbs_centre[1] - moved_centre[1],
        lbs_centre[2] - moved_centre[2],
        1.0,
    ])
}

/// A vertex ready to rasterise: its clip position and what the fragment interpolates.
#[derive(Clone, Copy)]
struct ClipVertex {
    clip: [f32; 4],
    world: [f32; 3],
    normal: [f32; 3],
    tangent: [f32; 4],
    uv: [f32; 2],
    /// Its second UV set's ([`Mesh::uvs2`]).
    uv2: [f32; 2],
    /// How sharply the mesh curves here ([`Mesh::curvature`]).
    curvature: f32,
    /// Its eye's frame, on an `:eye` surface ([`eye_frame`]); zeros on any other.
    eye: EyeFrame,
}

/// The vertices of `mesh` drawn by `draw`: morphed, skinned, moved by the model matrix and seen
/// through the scene's camera. A `:strands` draw's vertices stay at the strand's own point (kept
/// out of the scene's `:keep-off` capsules, ADR-890, and laid against its `:clamp-planes`), both
/// of a point's vertices on it, the normal and the tangent its direction: what a renderer that
/// intersects the strands as curves reads (the path tracer, ADR-886).
fn pose_vertices(scene: &Scene, mesh: &Mesh, draw: &Draw) -> Vec<ClipVertex> {
    let palette = scene.palette_of(draw);
    // morphed only where its targets move it (sparse: a face target is a few thousand vertices
    // of a body's seventy thousand)
    let mut positions = mesh.positions.clone();
    let mut normals = mesh.normals.clone();
    add_morphs(&mesh.morphs, &draw.morphs, &mut positions, &mut normals);
    let eye = draw.material.eye_optics();
    let loose = loose_palette(scene, draw);
    // each palette's joints as rotations, once a draw, for a mesh that turns its vertices about
    // their centres (ADR-814)
    let rotations = palette
        .filter(|_| !mesh.centres.is_empty())
        .map(joint_rotations);
    let loose_rotations = loose
        .filter(|_| !mesh.centres.is_empty())
        .map(|(lagging, _)| joint_rotations(lagging));
    (0..mesh.positions.len())
        .map(|index| {
            let position = positions[index];
            let normal = normals[index];
            let tangent = mesh
                .tangents
                .as_ref()
                .map_or([1.0, 0.0, 0.0, 1.0], |tangents| tangents[index]);
            let matrix = match skin_matrix(mesh, palette, rotations.as_ref(), index) {
                Some(skin) => multiply(&draw.model, &skin),
                None => draw.model,
            };
            let mut world = transform(&matrix, position, 1.0);
            // its soft flesh toward where its bones' followers carry it (ADR-812)
            if let Some((palette, amount)) = loose {
                let share = loose_share(mesh, index, amount);
                if share > 0.0
                    && let Some(skin) =
                        skin_matrix(mesh, Some(palette), loose_rotations.as_ref(), index)
                {
                    let lagged = transform(&multiply(&draw.model, &skin), position, 1.0);
                    for axis in 0..3 {
                        world[axis] += (lagged[axis] - world[axis]) * share;
                    }
                }
            }
            let turned_normal = transform(&matrix, normal, 0.0);
            let turned_tangent = transform(&matrix, [tangent[0], tangent[1], tangent[2]], 0.0);
            if draw.material.surface == Surface::Strands {
                // the strand's direction: the mesh's normal
                let direction = normalize([turned_normal[0], turned_normal[1], turned_normal[2]]);
                let uv = mesh.uvs[index];
                // (kept out of the scene's `:keep-off` capsules, as the GPU painter keeps them,
                // ADR-890)
                let (point, direction) = if draw.material.keep_off {
                    kept_off_strand(&scene.keep_off, [world[0], world[1], world[2]], direction)
                } else {
                    ([world[0], world[1], world[2]], direction)
                };
                // (laid against its `:clamp-planes`, ADR-813: hair on glass)
                let (centre, direction) =
                    clamped_strand(&draw.material.clamp_planes, point, direction);
                return ClipVertex {
                    clip: transform(&scene.view_proj, centre, 1.0),
                    world: centre,
                    normal: direction,
                    tangent: [direction[0], direction[1], direction[2], 1.0],
                    uv,
                    uv2: uv,
                    curvature: mesh.curvature[index],
                    eye: EyeFrame::default(),
                };
            }
            ClipVertex {
                clip: transform(&scene.view_proj, [world[0], world[1], world[2]], 1.0),
                world: [world[0], world[1], world[2]],
                normal: normalize([turned_normal[0], turned_normal[1], turned_normal[2]]),
                tangent: {
                    let unit = normalize([turned_tangent[0], turned_tangent[1], turned_tangent[2]]);
                    [unit[0], unit[1], unit[2], tangent[3]]
                },
                uv: mesh.uvs[index],
                uv2: mesh.uvs2[index],
                curvature: mesh.curvature[index],
                // an eye's frame goes with its vertices, moved as they are (ADR-796)
                eye: eye.map_or_else(EyeFrame::default, |eye| eye_frame(eye, &matrix, position)),
            }
        })
        .collect()
}

/// A draw posed for this frame: its mesh and its vertices, as the camera sees them.
struct Posed<'a> {
    draw: &'a Draw,
    mesh: Arc<Mesh>,
    vertices: Vec<ClipVertex>,
}

/// Whether `draw`'s skin is pressed by the scene's contacts (ADR-805): a `:deform` material
/// that is skin, not strands or an eye (whose optics need its mesh as it is).
pub fn pressed(draw: &Draw) -> bool {
    draw.material.deform
        && !matches!(
            draw.material.surface,
            Surface::Strands | Surface::Hair | Surface::Eye
        )
}

/// `draw`'s lagging palette and how far its soft flesh goes toward it (ADR-812): only for a
/// skinned `:deform` draw (whose skin is posed once a frame, [`pressed`]) with an
/// amount above 0 and a palette the scene has.
pub fn loose_palette<'a>(scene: &'a Scene, draw: &Draw) -> Option<(&'a [f32], f32)> {
    let loose = draw.loose?;
    if !pressed(draw) || loose.amount <= 0.0 || !loose.amount.is_finite() {
        return None;
    }
    scene.palette_of(draw)?;
    let palette = scene.palettes.get(loose.palette)?;
    (palette.len() >= 16).then_some((&palette[..], loose.amount))
}

/// How far vertex `index` of `mesh` goes toward its lagging palette (ADR-812): its softness ×
/// `amount`, held to 0 … 1.
pub fn loose_share(mesh: &Mesh, index: usize, amount: f32) -> f32 {
    (softness_at(mesh, index) * amount).clamp(0.0, 1.0)
}

/// How soft `mesh`'s flesh is at vertex `index` (ADR-805): its `:softness`, or wholly soft when it
/// has none; 0 is bone, or a limb that presses, which is never pressed.
pub fn softness_at(mesh: &Mesh, index: usize) -> f32 {
    if mesh.softness.is_empty() {
        1.0
    } else {
        mesh.softness.get(index).copied().unwrap_or(0.0)
    }
}

/// Which of `skips` (each contact's own limb's joints) vertex `index` of `mesh` belongs to, as
/// bits by contact: its skin weights on that contact's joints pass a half (ADR-805).
pub fn skipped_by(mesh: &Mesh, index: usize, skips: &[[u16; 4]], onlys: &[[u16; 4]]) -> u64 {
    if mesh.joints.get(index).is_none() {
        // an unskinned vertex: only a contact with an `:only` passes it by
        return onlys
            .iter()
            .enumerate()
            .take(MAX_CONTACTS)
            .filter(|(_, only)| only[0] != u16::MAX)
            .fold(0u64, |bits, (slot, _)| bits | (1u64 << slot));
    }
    let influences = mesh.influences(index);
    let share = |set: &[u16; 4]| -> f32 {
        influences
            .iter()
            .filter(|(joint, weight)| *weight > 0.0 && set.contains(joint))
            .map(|(_, weight)| *weight)
            .sum()
    };
    let mut bits = 0u64;
    for slot in 0..skips.len().max(onlys.len()).min(MAX_CONTACTS) {
        // its own limb (`:skip`), or not the one limb it presses (`:only`)
        let own = skips.get(slot).is_some_and(|skip| share(skip) > 0.5);
        let elsewhere = onlys
            .get(slot)
            .is_some_and(|only| only[0] != u16::MAX && share(only) <= 0.5);
        if own || elsewhere {
            bits |= 1u64 << slot;
        }
    }
    bits
}

/// Which contacts belong to another body than the one on `palette` (a draw's palette index), as
/// bits by contact: each contact with an owner (`:palette`, ADR-949) presses only the skin of the
/// draws on its owner's palette, so every other draw passes it by, as [`skipped_by`]'s own limb.
pub fn owned_elsewhere(owners: &[Option<usize>], palette: Option<usize>) -> u64 {
    owners
        .iter()
        .take(MAX_CONTACTS)
        .enumerate()
        .fold(0u64, |bits, (slot, owner)| match owner {
            Some(owner) if Some(*owner) != palette => bits | (1u64 << slot),
            _ => bits,
        })
}

/// The scene's `:deform` draws' posed vertices pressed by its contacts (ADR-805): each
/// contact's deepest press found over them all, then each vertex laid onto what it passed into
/// and lifted in a ring round it ([`deform_by_contacts`]), its tangent kept square to its new
/// normal and its clip position moved with it. Nothing without contacts.
fn press_posed(scene: &Scene, posed: &mut [Posed]) {
    if scene.contacts.is_empty() {
        return;
    }
    let contacts = &scene.contacts[..scene.contacts.len().min(MAX_CONTACTS)];
    // (a garment's contacts push garments out on the GPU and press no skin here, ADR-839)
    let garments = scene
        .contact_garments
        .iter()
        .take(MAX_CONTACTS)
        .enumerate()
        .fold(
            0u64,
            |mask, (slot, &garment)| if garment { mask | (1u64 << slot) } else { mask },
        );
    // each contact's deepest press, over the soft skin it does press (not its own limb's)
    let mut depths = vec![0.0f32; contacts.len()];
    for item in posed.iter().filter(|item| pressed(item.draw)) {
        // (another body's contacts press none of this draw's skin, ADR-949)
        let elsewhere = owned_elsewhere(&scene.contact_owners, item.draw.palette);
        for (index, vertex) in item.vertices.iter().enumerate() {
            if softness_at(&item.mesh, index) <= 0.0 {
                continue;
            }
            let skipped = skipped_by(
                &item.mesh,
                index,
                &scene.contact_skips,
                &scene.contact_onlys,
            ) | garments
                | elsewhere;
            for (slot, (depth, contact)) in depths.iter_mut().zip(contacts).enumerate() {
                if skipped & (1u64 << slot) == 0 {
                    // (as far as it acts there: its `:within` side, ADR-816)
                    *depth = depth.max(
                        -contact.signed_distance(vertex.world).0
                            * within_weight(scene.contact_withins.get(slot), vertex.world),
                    );
                }
            }
        }
    }
    for item in posed.iter_mut().filter(|item| pressed(item.draw)) {
        let elsewhere = owned_elsewhere(&scene.contact_owners, item.draw.palette);
        for (index, vertex) in item.vertices.iter_mut().enumerate() {
            let softness = softness_at(&item.mesh, index);
            let (world, normal) = deform_by_contacts(
                contacts,
                &depths,
                &scene.contact_drags,
                &scene.contact_withins,
                &scene.contact_squashes,
                vertex.world,
                vertex.normal,
                softness,
                skipped_by(
                    &item.mesh,
                    index,
                    &scene.contact_skips,
                    &scene.contact_onlys,
                ) | garments
                    | elsewhere,
            );
            let tangent = [vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]];
            let square = normalize(
                [0, 1, 2].map(|axis| tangent[axis] - normal[axis] * dot(normal, tangent)),
            );
            vertex.world = world;
            vertex.normal = normal;
            vertex.tangent = [square[0], square[1], square[2], vertex.tangent[3]];
            vertex.clip = transform(&scene.view_proj, world, 1.0);
        }
    }
}

/// One draw of a scene posed in the world, for a renderer that does not rasterise it (the path
/// tracer, ADR-886): its index in the scene's `:draws`, its mesh and its vertices.
pub struct WorldDraw {
    pub draw_index: usize,
    pub mesh: Arc<Mesh>,
    pub vertices: Vec<WorldVertex>,
}

/// A vertex posed in the world ([`pose_in_world`]): what the path tracer interpolates over a
/// triangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldVertex {
    pub world: [f32; 3],
    /// Unit length; a `:strands` vertex's is its strand's direction.
    pub normal: [f32; 3],
    /// Unit length, the bitangent's sign in `w` (a `:strands` vertex's: its direction, then 1).
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    pub uv2: [f32; 2],
    /// How sharply the mesh curves here ([`Mesh::curvature`]); a strand mesh's own value
    /// (`_STRAND`, ADR-813), which it carries in that slot.
    pub curvature: f32,
    /// Its eye's frame, on an `:eye` surface ([`eye_frame`]).
    pub eye: EyeFrame,
}

/// Every draw of `scene` whose mesh `meshes` holds, posed as the GPU's passes pose it: morphed, skinned (its centres turned by its joints'
/// blended rotations, ADR-814), its soft flesh lagging (ADR-812), moved by its model matrix,
/// and its skin pressed by the scene's contacts (ADR-805). A `:strands` draw's vertices stay
/// on their strands' points (laid against its clamp planes) rather than turned into ribbons
/// facing the camera, so a renderer can intersect them as curves. In the scene's draw order.
pub fn pose_in_world(scene: &Scene, meshes: &dyn Fn(u32) -> Option<Arc<Mesh>>) -> Vec<WorldDraw> {
    // (`draw_order`'s order, by index: the solid draws, then the blended)
    let blended = |index: &usize| scene.draws[*index].material.surface == Surface::Blend;
    let order: Vec<usize> = (0..scene.draws.len())
        .filter(|index| !blended(index))
        .chain((0..scene.draws.len()).filter(blended))
        .collect();
    let mut indices = Vec::new();
    let mut posed: Vec<Posed> = order
        .into_iter()
        .filter_map(|draw_index| {
            let draw = &scene.draws[draw_index];
            let mesh = meshes(draw.mesh)?;
            let vertices = pose_vertices(scene, &mesh, draw);
            indices.push(draw_index);
            Some(Posed {
                draw,
                mesh,
                vertices,
            })
        })
        .collect();
    press_posed(scene, &mut posed);
    posed
        .into_iter()
        .zip(indices)
        .map(|(item, draw_index)| WorldDraw {
            draw_index,
            vertices: item
                .vertices
                .iter()
                .map(|vertex| WorldVertex {
                    world: vertex.world,
                    normal: vertex.normal,
                    tangent: vertex.tangent,
                    uv: vertex.uv,
                    uv2: vertex.uv2,
                    curvature: vertex.curvature,
                    eye: vertex.eye,
                })
                .collect(),
            mesh: item.mesh,
        })
        .collect()
}

/// A tress laid out as her hair's glb lays it out (ADR-960's cure: the stored path's curves): 12
/// wavy strands of 24 points across a 7 m square (seen from above at 32 pixels a metre, each segment
/// about 10 pixels, so drawn as curves), two vertices a point at sides −1 and +1, each point's normal
/// its strand's direction, skinned to joint 0, a `_STRAND` value and a self-shadow bake a vertex, u16
/// joints and u32 indices. `loose_weighted`: every vertex given the whole of its draw's lag, which draws
/// nothing differently but keeps the mesh out of a store once a point (`strand_points`).
#[cfg(test)]
pub(crate) fn wavy_tress(loose_weighted: bool) -> Mesh {
    let (strands, points) = (12u32, 24u32);
    let float_bytes = |values: &[f32]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let (mut positions, mut normals, mut uvs, mut values, mut visibility) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut joints, mut weights) = (Vec::new(), Vec::new());
    let place = |strand: u32, point: u32| {
        let z = -3.5 + 7.0 * point as f32 / (points - 1) as f32;
        let x = -2.2 + 0.4 * strand as f32 + 0.5 * (1.3 * z + strand as f32).sin();
        [x, 0.0, z]
    };
    for strand in 0..strands {
        for point in 0..points {
            let here = place(strand, point);
            let (from, to) = (
                place(strand, point.saturating_sub(1)),
                place(strand, (point + 1).min(points - 1)),
            );
            let chord = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
            let length = (chord[0] * chord[0] + chord[1] * chord[1] + chord[2] * chord[2]).sqrt();
            for side in [-1.0f32, 1.0] {
                positions.extend_from_slice(&here);
                normals.extend(chord.map(|value| value / length));
                uvs.extend_from_slice(&[side, 1.0 - point as f32 / (points - 1) as f32]);
                values.push(0.2 + 0.05 * strand as f32);
                visibility.extend_from_slice(&[1.0e-3f32, 0.0, 0.0, 0.0]);
                joints.extend([0u16; 4].iter().flat_map(|joint| joint.to_le_bytes()));
                weights.extend_from_slice(&[1.0f32, 0.0, 0.0, 0.0]);
            }
        }
    }
    let mut indices: Vec<u32> = Vec::new();
    for strand in 0..strands {
        let first = strand * points * 2;
        for segment in 0..points - 1 {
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
    let vertex_count = positions.len() / 3;
    Mesh::from_parts(MeshParts {
        positions: float_bytes(&positions),
        normals: float_bytes(&normals),
        uvs: float_bytes(&uvs),
        strand: float_bytes(&values),
        visibility: float_bytes(&visibility),
        joints,
        joints_wide: true,
        weights: float_bytes(&weights),
        indices: indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect(),
        indices_wide: true,
        loose_weight: if loose_weighted {
            float_bytes(&vec![1.0f32; vertex_count])
        } else {
            Vec::new()
        },
        ..MeshParts::default()
    })
    .expect("a wavy tress")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_strand_is_curved_where_its_segments_are_over_eight_pixels_on_screen() {
        // ADR-931: as the share's test below, a segment 23 mm long 0.5 m off is 0.023 × 2 / 0.5 ×
        // 500 = 46 px; 5 m off 4.6 px
        let view_proj = [
            2.0, 0.0, 0.0, 0.0, //
            0.0, 2.0, 0.0, 0.0, //
            0.0, 0.0, -1.0, -1.0, //
            0.0, 0.0, -0.1, 0.0,
        ];
        let curved = |distance: f32| {
            super::strand_curved(
                &view_proj,
                [0.0; 3],
                1000.0,
                [[-0.1, -0.1, -distance - 0.2], [0.1, 0.1, -distance]],
                0.023,
            )
        };
        assert!(curved(0.5));
        assert!(!curved(5.0));
    }

    // ADR-948: a room's key drifting a millimetre changes its patches' light by less than
    // `RELIGHT_SETTLED`, so nothing is relit; moved 10 cm it changes it by more, and a relight
    // follows. Patches: a wall 2 m off and a floor under the key, grey.
    #[test]
    fn a_key_moved_a_millimetre_relights_nothing_and_moved_ten_centimetres_relights() {
        let relight = Relight {
            patches: vec![
                [2.0, 1.5, 0.0, -1.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0],
            ]
            .into(),
            offsets: vec![0u32].into(),
            entries: vec![].into(),
        };
        let key_at = |x: f32| vec![Light::point([x, 1.5, 0.0], [4.0, 4.0, 4.0], 0.0)];
        let before = relight_direct_unshadowed(&relight, &key_at(0.0));
        let millimetre = relight_change(
            &relight,
            &before,
            &relight_direct_unshadowed(&relight, &key_at(0.001)),
        );
        let ten_centimetres = relight_change(
            &relight,
            &before,
            &relight_direct_unshadowed(&relight, &key_at(0.1)),
        );
        assert!(
            millimetre < RELIGHT_SETTLED && ten_centimetres > RELIGHT_SETTLED,
            "a millimetre {millimetre}, ten centimetres {ten_centimetres}, settled under {RELIGHT_SETTLED}"
        );
        // the same lights: no change at all
        assert_eq!(relight_change(&relight, &before, &before), 0.0);
    }

    #[test]
    fn a_strand_lod_share_is_its_width_in_pixels_held_to_its_floor_and_all() {
        // ADR-881: a camera at the origin looking down −z, its vertical scale 2 (a 53° field), the
        // picture 1000 pixels high: a strand 1 mm wide 2 m off is 0.001 × 2 / 2 × 500 = 0.5 px
        let view_proj = [
            2.0, 0.0, 0.0, 0.0, //
            0.0, 2.0, 0.0, 0.0, //
            0.0, 0.0, -1.0, -1.0, //
            0.0, 0.0, -0.1, 0.0,
        ];
        let at = |distance: f32| -> super::Bounds {
            [[-0.1, -0.1, -distance - 0.2], [0.1, 0.1, -distance]]
        };
        let share = |distance: f32, width: f32| {
            super::strand_share(
                &view_proj,
                [0.0; 3],
                1000.0,
                at(distance),
                width,
                super::STRAND_LOD_PIXELS,
            )
        };
        assert!(
            (share(2.0, 0.001) - 0.5).abs() < 1e-4,
            "{}",
            share(2.0, 0.001)
        );
        assert_eq!(share(0.5, 0.001), 1.0, "two pixels wide: every strand");
        assert_eq!(
            share(40.0, 0.001),
            super::STRAND_LOD_LEAST,
            "never under its floor, a thirty-second"
        );
        // (the eye inside the box: as near as can be, every strand)
        assert_eq!(
            super::strand_share(
                &view_proj,
                [0.0, 0.0, -2.1],
                1000.0,
                at(2.0),
                0.001,
                super::STRAND_LOD_PIXELS
            ),
            1.0
        );
    }

    use super::*;

    fn bytes_of(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    fn identity() -> [f32; 16] {
        [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]
    }

    /// A triangle facing +z, covering the middle of clip space.
    fn triangle() -> Mesh {
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[-0.8, -0.8, 0.5, 0.8, -0.8, 0.5, 0.0, 0.8, 0.5]),
            normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            indices: [0u16, 1, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a triangle")
    }

    // ADR-951: a mesh's cage is read as a glb holds it (whole f32 parents), refused when a parent is
    // not whole or a vertex's shares are not parts of 1, and each vertex's strength is its joints'
    // `:mush-joints` blended by its weights
    #[test]
    fn a_cage_is_read_whole_and_its_strength_blended_by_weights() {
        let parts = |parents: &[f32], shares: &[f32], mush_joints: &[f32]| MeshParts {
            positions: bytes_of(&[-0.8, -0.8, 0.5, 0.8, -0.8, 0.5, 0.0, 0.8, 0.5]),
            indices: [0u16, 1, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            joints: vec![0, 1, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0],
            weights: bytes_of(&[1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
            cage_parents: bytes_of(parents),
            cage_shares: bytes_of(shares),
            mush_joints: bytes_of(mush_joints),
            ..MeshParts::default()
        };
        let parents = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 7.0, 3.0, 2.0, 1.0];
        let shares = [
            1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.25, 0.25, 0.25, 0.25,
        ];
        // (joint 0 wholly, joint 1 not at all; joint 2 past the list's end: wholly)
        let mesh =
            Mesh::from_parts(parts(&parents, &shares, &[1.0, 0.0])).expect("a caged triangle");
        assert_eq!(mesh.cage[1].points, [0, 1, 0, 0]);
        assert_eq!(mesh.cage[2].points, [7, 3, 2, 1]);
        assert_eq!(mesh.mush_strength, [1.0, 0.5, 1.0]);
        // (without `:mush-joints`, wholly everywhere; without a cage, no strengths at all)
        let whole = Mesh::from_parts(parts(&parents, &shares, &[])).expect("a caged triangle");
        assert_eq!(whole.mush_strength, [1.0, 1.0, 1.0]);
        assert!(triangle().cage.is_empty() && triangle().mush_strength.is_empty());
        let mut halved = parents;
        halved[8] = 7.5;
        let refused = Mesh::from_parts(parts(&halved, &shares, &[]))
            .err()
            .unwrap_or_default();
        assert!(refused.contains("not a whole base point"), "{refused}");
        let mut short = shares;
        short[0] = 0.5;
        let refused = Mesh::from_parts(parts(&parents, &short, &[]))
            .err()
            .unwrap_or_default();
        assert!(refused.contains("not four parts of 1"), "{refused}");
    }

    fn scene(draw: Draw) -> Scene {
        Scene {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            view_proj: identity(),
            eye: [0.0, 0.0, -10.0],
            lights: vec![Light::directional([0.0, 0.0, -1.0], [1.0, 1.0, 1.0])],
            ambient_sh: None,
            probes: None,
            environment: None,
            exposure: 1.0,
            tone: Tone::AcesLuminance,
            physical_camera: None,
            auto_exposure: None,
            film_grain: None,
            chromatic_aberration: None,
            vignette: None,
            lens_flare: None,
            local_exposure: None,
            bloom: None,
            show: 0,
            accumulate: 1,
            cut: false,
            subsurface: false,
            temporal: false,
            temporal_scale: 1.0,
            skin_shadows: SkinShadows::default(),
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
            background: [0.0, 0.0, 0.0, 0.0],
            palettes: vec![],
            contacts: Vec::new(),
            contact_drags: Vec::new(),
            contact_skips: Vec::new(),
            contact_garments: Vec::new(),
            contact_onlys: Vec::new(),
            contact_withins: Vec::new(),
            contact_owners: Vec::new(),
            contact_squashes: Vec::new(),
            cords: Vec::new(),
            draws: vec![draw],
        }
    }

    fn draw() -> Draw {
        Draw {
            loose: None,
            mesh: 1,
            model: identity(),
            palette: None,
            morphs: vec![],
            material: Material::default(),
        }
    }

    #[test]
    fn bad_parts_are_refused() {
        let ragged = MeshParts {
            positions: vec![0; 11],
            ..MeshParts::default()
        };
        assert!(Mesh::from_parts(ragged).is_err());
        let out_of_range = MeshParts {
            positions: bytes_of(&[0.0; 9]),
            indices: [0u16, 1, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        };
        assert!(
            Mesh::from_parts(out_of_range)
                .unwrap_err()
                .contains("names no vertex")
        );
        // enough targets of a big mesh to pass the GPU's storage limit: refused before a byte
        // of them is read
        let vertices = 3 << 15;
        let too_many_morphs = MeshParts {
            positions: vec![0; vertices * 12],
            morphs: vec![(Vec::new(), Vec::new()); MAX_MORPH_BYTES / (vertices * 24) + 1],
            ..MeshParts::default()
        };
        assert!(
            Mesh::from_parts(too_many_morphs)
                .unwrap_err()
                .contains("morph targets")
        );
    }

    #[test]
    fn a_mesh_without_indices_is_a_triangle_list() {
        let listed = Mesh::from_parts(MeshParts {
            positions: bytes_of(&[0.0; 9]),
            ..MeshParts::default()
        })
        .expect("three vertices are one triangle");
        assert_eq!(listed.indices, vec![0, 1, 2]);
        let ragged = MeshParts {
            positions: bytes_of(&[0.0; 6]),
            ..MeshParts::default()
        };
        assert!(
            Mesh::from_parts(ragged).is_err(),
            "two vertices make no triangle"
        );
    }

    #[test]
    fn a_mesh_knows_how_sharply_it_curves() {
        // a sphere curves 1 over its radius everywhere; a flat sheet not at all
        let unit = sphere(12, 24);
        assert_eq!(unit.curvature.len(), unit.positions.len());
        for curvature in &unit.curvature {
            assert!((curvature - 1.0).abs() < 1e-3, "a unit sphere: {curvature}");
        }
        let half: Vec<[f32; 3]> = unit
            .positions
            .iter()
            .map(|position| position.map(|coordinate| coordinate * 0.5))
            .collect();
        for curvature in vertex_curvature(&half, &unit.normals, &unit.indices) {
            assert!(
                (curvature - 2.0).abs() < 2e-3,
                "half the radius: {curvature}"
            );
        }
        assert_eq!(triangle().curvature, vec![0.0; 3]);
        // the same sphere seen from inside (its normals turned in: a bowl, a hollow) wraps no
        // light round it (ADR-932)
        let inward: Vec<[f32; 3]> = unit
            .normals
            .iter()
            .map(|normal| normal.map(|coordinate| -coordinate))
            .collect();
        for curvature in vertex_curvature(&unit.positions, &inward, &unit.indices) {
            assert_eq!(curvature, 0.0, "a hollow: {curvature}");
        }
        // a strip along x that bends more and more: flat from 0 to 1, then its normal turns
        let tilt = [0.0f32, 0.0, 0.1, 0.4];
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        for (column, angle) in tilt.iter().enumerate() {
            for row in 0..2 {
                positions.push([column as f32, row as f32, 0.0]);
                normals.push([angle.sin(), 0.0, angle.cos()]);
            }
        }
        let mut indices = Vec::new();
        for column in 0..3u32 {
            let corner = column * 2;
            indices.extend([
                corner,
                corner + 2,
                corner + 3,
                corner,
                corner + 3,
                corner + 1,
            ]);
        }
        let welded = vertex_curvature(&positions, &normals, &indices);
        assert!(
            welded[0] < welded[2] && welded[2] < welded[4] && welded[4] < welded[6],
            "sharper along the strip: {welded:?}"
        );
        // the same strip with every triangle's corners its own vertices (a seam along every
        // edge): vertices at one position are one point of the surface, with one curvature
        let soup_positions: Vec<[f32; 3]> = indices
            .iter()
            .map(|index| positions[*index as usize])
            .collect();
        let soup_normals: Vec<[f32; 3]> = indices
            .iter()
            .map(|index| normals[*index as usize])
            .collect();
        let soup_indices: Vec<u32> = (0..indices.len() as u32).collect();
        let soup = vertex_curvature(&soup_positions, &soup_normals, &soup_indices);
        for (corner, index) in indices.iter().enumerate() {
            assert!(
                (soup[corner] - welded[*index as usize]).abs() < 1e-6,
                "corner {corner}: {} against {}",
                soup[corner],
                welded[*index as usize]
            );
        }
    }

    #[test]
    fn a_trough_is_not_curved_and_a_ridge_is() {
        // (ADR-932) a strip across x whose normals tilt in toward its middle as x grows: a
        // trough, curving inward everywhere; the same strip with its normals tilting the other
        // way is a ridge, curving outward
        let tilt = [0.3f32, 0.15, 0.0, -0.15, -0.3];
        let strip = |sign: f32| {
            let mut positions = Vec::new();
            let mut normals = Vec::new();
            for (column, angle) in tilt.iter().enumerate() {
                for row in 0..2 {
                    positions.push([column as f32, row as f32, 0.0]);
                    normals.push([(sign * angle).sin(), 0.0, angle.cos()]);
                }
            }
            let mut indices = Vec::new();
            for column in 0..4u32 {
                let corner = column * 2;
                indices.extend([
                    corner,
                    corner + 2,
                    corner + 3,
                    corner,
                    corner + 3,
                    corner + 1,
                ]);
            }
            vertex_curvature(&positions, &normals, &indices)
        };
        let trough = strip(1.0);
        assert!(
            trough.iter().all(|curvature| *curvature == 0.0),
            "a trough: {trough:?}"
        );
        let ridge = strip(-1.0);
        // (its normal turns 0.15 a unit across it; the edges along it, which do not turn, are in
        // each vertex's mean too)
        assert!(
            ridge.iter().all(|curvature| *curvature > 0.05),
            "a ridge: {ridge:?}"
        );
    }

    #[test]
    fn a_mip_level_averages_by_coverage_and_lets_no_transparent_colour_in() {
        // red opaque, a transparent green, blue opaque, white half covered
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 0, //
            0, 0, 255, 255, 255, 255, 255, 127,
        ];
        let levels = mip_chain(&rgba, 2, 2, None);
        assert_eq!(levels.len(), 1, "2×2 down to 1×1");
        let texel = &levels[0].rgba;
        // the colour weighed by alpha (1, 0, 1, about 0.5 of 2.5): red and blue 1.5 / 2.5, green
        // 0.5 / 2.5 (none from the transparent texel); alpha the plain average
        assert_eq!(texel.as_slice(), &[153, 51, 153, 159]);
        assert_eq!(
            mip_chain(&[0; 4 * 5 * 3], 5, 3, None).len(),
            2,
            "5×3 → 2×1 → 1×1"
        );
    }

    #[test]
    fn coverage_mips_keep_fine_strands_as_covered_as_up_close() {
        // a 16×16 texture of 1-texel strands, every fourth column opaque: a quarter of it
        // covered. Two levels down each texel averages four columns, a quarter alpha: under a
        // half everywhere, so plain mips lose every strand; coverage mips scale it back up.
        let rgba: Vec<u8> = (0..16 * 16)
            .flat_map(|index| {
                let alpha = if index % 16 % 4 == 0 { 255 } else { 0 };
                [200, 180, 120, alpha]
            })
            .collect();
        let plain = mip_chain(&rgba, 16, 16, None);
        let kept = mip_chain(&rgba, 16, 16, Some(COVERAGE_CUTOFF));
        let alpha = |levels: &[MipLevel]| levels[1].rgba[3];
        assert_eq!(alpha(&plain), 64, "plain mips: a quarter alpha");
        assert!(
            alpha(&kept) >= 120,
            "coverage mips bring it back to about the cutoff: {}",
            alpha(&kept)
        );
        assert_eq!(
            plain[1]
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .map(|texel| texel[0])
                .collect::<Vec<_>>(),
            kept[1]
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .map(|texel| texel[0])
                .collect::<Vec<_>>(),
            "colour untouched"
        );
    }

    // --- lights and shadows (ADR-788) -----------------------------------------------------------

    /// A quad of `corners` (counter-clockwise seen from where its normal points), its UVs
    /// running 0 … 1 from the first corner.
    fn quad(corners: [[f32; 3]; 4]) -> Mesh {
        let normal = normalize(cross(
            subtract(corners[1], corners[0]),
            subtract(corners[2], corners[0]),
        ));
        let positions: Vec<f32> = corners.iter().flatten().copied().collect();
        let normals: Vec<f32> = (0..4).flat_map(|_| normal).collect();
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0]),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad")
    }

    /// An 8 m floor at y = 0 and a 1 m square card held 1 m above its middle (mesh 2), seen
    /// straight down by an orthographic camera onto a 128-pixel picture (16 px a metre: world x
    /// is column `64 + 16x`, world z row `64 + 16z`), lit by `light` alone.
    fn floor_and_card(light: Light) -> (Scene, HashMap<u32, Arc<Mesh>>) {
        let floor = quad([
            [-4.0, 0.0, 4.0],
            [4.0, 0.0, 4.0],
            [4.0, 0.0, -4.0],
            [-4.0, 0.0, -4.0],
        ]);
        let card = quad([
            [-0.5, 1.0, 0.5],
            [0.5, 1.0, 0.5],
            [0.5, 1.0, -0.5],
            [-0.5, 1.0, -0.5],
        ]);
        let solid = Material {
            double_sided: true,
            specular: 0.0,
            ..Material::default()
        };
        let mut seen = scene(Draw {
            material: solid.clone(),
            ..draw()
        });
        seen.draws.push(Draw {
            mesh: 2,
            material: solid,
            ..draw()
        });
        seen.w = 128.0;
        seen.h = 128.0;
        // x → clip x / 4, z → clip −y / 4 (z grows down the picture), height → depth
        seen.view_proj = from_rows([
            [0.25, 0.0, 0.0, 0.0],
            [0.0, 0.0, -0.25, 0.0],
            [0.0, -1.0 / 6.0, 0.0, 0.5],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        seen.eye = [0.0, 10.0, 0.0];
        seen.lights = vec![light];
        let meshes = HashMap::from([(1, Arc::new(floor)), (2, Arc::new(card))]);
        (seen, meshes)
    }

    /// The light 45° from straight down, travelling toward −x: the card's shadow falls 1 m
    /// toward −x of it, on x −1.5 … −0.5.
    fn slanted() -> Light {
        Light::directional([-1.0, -1.0, 0.0], [1.0; 3])
    }

    /// A shadowed light whose map is `resolution` texels a side.
    fn shadowed_at(mut light: Light, resolution: u32) -> Light {
        light.shadow = Some(Shadow {
            resolution,
            ..Shadow::default()
        });
        light
    }

    fn key_spot() -> Light {
        Light::spot([0.0, 3.0, 0.0], [0.0, -1.0, 0.0], [1.0; 3], 8.0, [0.3, 0.6])
    }

    #[test]
    fn a_big_key_map_and_a_point_lights_small_cube_plan_in_two_arrays() {
        // ADR-800: 4096² + 6 × 1024² is within the limit counted as the two arrays hold them
        // (7 × 4096² was not)
        let (mut scene, _) = floor_and_card(slanted());
        scene.lights = vec![
            shadowed_at(key_spot(), 4096),
            shadowed_at(Light::point([1.0, 2.0, 1.0], [1.0; 3], 8.0), 1024),
        ];
        let world = Some([[-4.0, 0.0, -4.0], [4.0, 1.0, 4.0]]);
        let plan = shadow_plan(&scene, world);
        assert_eq!(plan.views.len(), 7);
        assert_eq!((plan.lights[0], plan.lights[1]), ((0, 1), (1, 6)));
        assert_eq!(
            plan.arrays,
            ShadowArrays {
                sides: [4096, 1024],
                layers: [1, 6]
            }
        );
        assert!(plan.arrays.texels() <= MAX_SHADOW_TEXELS);
        assert_eq!(
            plan.views[0].map,
            ShadowMapSlot {
                array: 0,
                layer: 0,
                side: 4096
            }
        );
        for (face, view) in plan.views[1..].iter().enumerate() {
            assert_eq!(
                view.map,
                ShadowMapSlot {
                    array: 1,
                    layer: face as u32,
                    side: 1024
                }
            );
        }
        // every view of one size: all in array 0, array 1 empty
        scene.lights = vec![shadowed_at(key_spot(), 1024)];
        let alone = shadow_plan(&scene, world);
        assert_eq!(
            alone.arrays,
            ShadowArrays {
                sides: [1024, 0],
                layers: [1, 0]
            }
        );
    }

    /// A sun at 45° with `cascades` maps of 1024, over a 200 m floor seen by a camera 1.7 m up
    /// at `eye` looking along `forward` (a 60° square view, 0.1 … 500 m).
    fn cascaded_sun(cascades: u32, eye: [f32; 3], forward: [f32; 3]) -> (Scene, Option<Bounds>) {
        let (mut scene, _) = floor_and_card(slanted());
        let mut sun = Light::directional([-1.0, -1.0, -0.3], [1.0; 3]);
        sun.shadow = Some(Shadow {
            cascades,
            ..Shadow::default()
        });
        scene.lights = vec![sun];
        scene.eye = eye;
        scene.view_proj = perspective_view(eye, normalize(forward), 0.577, 0.1, 500.0);
        (scene, Some([[-100.0, 0.0, -100.0], [100.0, 2.0, 100.0]]))
    }

    #[test]
    fn the_practical_split_runs_from_even_to_logarithmic_slices() {
        // ADR-899: 1 … 100 m in four
        let even = cascade_splits(1.0, 100.0, 4, 0.0);
        let logarithmic = cascade_splits(1.0, 100.0, 4, 1.0);
        let blended = cascade_splits(1.0, 100.0, 4, 0.75);
        let near = |found: &[f32], meant: &[f32]| {
            found.len() == meant.len()
                && found
                    .iter()
                    .zip(meant)
                    .all(|(found, meant)| (found - meant).abs() < 1e-3 * meant.max(1.0))
        };
        assert!(near(&even, &[1.0, 25.75, 50.5, 75.25, 100.0]), "{even:?}");
        assert!(
            near(&logarithmic, &[1.0, 3.1623, 10.0, 31.623, 100.0]),
            "{logarithmic:?}"
        );
        assert!(
            blended.windows(2).all(|ends| ends[0] < ends[1]),
            "{blended:?}"
        );
        assert!(
            blended[1] > logarithmic[1] && blended[1] < even[1],
            "{blended:?}"
        );
    }

    #[test]
    fn a_suns_cascades_hold_their_slices_and_keep_their_scale_as_the_camera_turns() {
        // ADR-899: four maps, nearest the finest, each slice of the view inside its own map
        // within the margin and the band, so it is read unblended
        let eye = [0.0, 1.7, 0.0];
        let (scene, world) = cascaded_sun(4, eye, [0.0, -0.2, -1.0]);
        let plan = shadow_plan(&scene, world);
        assert_eq!(plan.lights[0], (0, 4));
        assert_eq!(plan.views.len(), 4);
        let texels: Vec<f32> = plan.views.iter().map(|view| view.texel).collect();
        assert!(
            texels.windows(2).all(|pair| pair[0] < pair[1]),
            "nearer cascades are finer: {texels:?}"
        );
        // (one map over the floor: 0.3 m a texel; the nearest cascade's 2.2 cm)
        assert!(
            texels[0] < 0.03,
            "the nearest cascade's texel {}",
            texels[0]
        );
        let frustum = CameraFrustum::of(&scene.view_proj, eye).expect("a camera");
        // (the reach: the floor's farthest corner, 141.4 m, up to a quarter-octave step)
        let reach = 2f32.powf(((141.43f32).log2() * 4.0).ceil() / 4.0);
        let splits = cascade_splits(frustum.near, reach, 4, DEFAULT_CASCADE_SPLIT);
        let inner = 1.0 - 2.0 * CASCADE_MARGIN_TEXELS / 1024.0 - CASCADE_BAND;
        for (cascade, view) in plan.views.iter().enumerate() {
            for distance in [splits[cascade], splits[cascade + 1]] {
                for corner in frustum.corners_at(distance) {
                    let clip = transform(&view.view_proj, corner, 1.0);
                    let edge = clip[0].abs().max(clip[1].abs());
                    assert!(
                        edge <= inner + 1e-3 && (0.0..=1.0).contains(&clip[2]),
                        "cascade {cascade}: a corner of its slice at {distance} m is at {clip:?}"
                    );
                }
            }
        }
        // turned: the same scale, each texel as large, so no edge crawls as the camera looks round
        let (turned, _) = cascaded_sun(4, eye, [0.7, -0.2, -0.7]);
        let turned_plan = shadow_plan(&turned, world);
        let turned_texels: Vec<f32> = turned_plan.views.iter().map(|view| view.texel).collect();
        assert_eq!(texels, turned_texels);
        // moved less than the nearest's texel: the very same matrices (the maps kept, ADR-883)
        let (moved, _) = cascaded_sun(4, [0.0004, 1.7, 0.0], [0.0, -0.2, -1.0]);
        assert!(0.0004 < texels[0] * 0.5);
        let moved_plan = shadow_plan(&moved, world);
        let same = plan
            .views
            .iter()
            .zip(&moved_plan.views)
            .filter(|(view, was)| view.view_proj == was.view_proj)
            .count();
        assert!(same >= 3, "{same} of 4 cascades kept their matrix");
    }

    #[test]
    fn a_light_past_the_summed_limit_is_cut_and_a_smaller_one_after_it_kept() {
        // 4096² + 6 × 2048² ≈ 41.9 M texels: over; 4096² + 6 × 1024² ≈ 23 M: within
        let (mut scene, _) = floor_and_card(slanted());
        scene.lights = vec![
            shadowed_at(key_spot(), 4096),
            shadowed_at(Light::point([1.0, 2.0, 1.0], [1.0; 3], 8.0), 2048),
            shadowed_at(Light::point([-1.0, 2.0, 1.0], [1.0; 3], 8.0), 1024),
        ];
        let plan = shadow_plan(&scene, Some([[-4.0, 0.0, -4.0], [4.0, 1.0, 4.0]]));
        assert_eq!(plan.lights[1], (0, 0), "the 2048 cube is cut");
        assert_eq!(plan.lights[2], (1, 6), "the 1024 cube after it is kept");
        assert_eq!(plan.views.len(), 7);
        assert_eq!(plan.arrays.sides, [4096, 1024]);
        assert!(plan.arrays.texels() <= MAX_SHADOW_TEXELS);
    }

    #[test]
    fn a_contact_caster_adds_the_cameras_casters_view_and_nothing_else_does() {
        // ADR-837: with the ambient occlusion's view there, a `:contact-caster` draw adds the same
        // view of casters alone, right after it; without a caster there is none
        let (mut scene, _meshes) = floor_and_card(slanted());
        scene.ambient_occlusion = Some(AmbientOcclusion {
            radius: 0.015,
            strength: 0.6,
        });
        let plain = shadow_plan(&scene, None);
        assert!(plain.occlusion.is_some());
        assert_eq!(plain.casters, None);
        scene.draws[1].material.contact_caster = true;
        let with = shadow_plan(&scene, None);
        let occlusion = with.occlusion.expect("the occlusion's view");
        let casters = with.casters.expect("the casters' view");
        assert_eq!(casters, occlusion + 1);
        assert!(with.views[casters as usize].casters_only);
        assert!(!with.views[occlusion as usize].casters_only);
        assert_eq!(
            with.views[casters as usize].view_proj,
            with.views[occlusion as usize].view_proj
        );
        // no occlusion, no casters' view either
        scene.ambient_occlusion = None;
        assert_eq!(shadow_plan(&scene, None).casters, None);
    }

    #[test]
    fn a_knit_letting_skin_through_adds_the_cameras_view_beneath_the_cloth() {
        // ADR-842: with the ambient occlusion's view there, an opaque knit with its stretch and a
        // cover adds the camera's view of what lies under the garments; a blended knit (ADR-840's
        // path) or no knit adds none, nor does a scene without the occlusion's view
        let (mut scene, _meshes) = floor_and_card(slanted());
        scene.ambient_occlusion = Some(AmbientOcclusion {
            radius: 0.015,
            strength: 0.6,
        });
        assert_eq!(shadow_plan(&scene, None).beneath, None);
        scene.draws[1].material.stretch_from_uv2 = true;
        scene.draws[1].material.knit_cover = 0.96;
        let with = shadow_plan(&scene, None);
        let occlusion = with.occlusion.expect("the occlusion's view");
        let beneath = with.beneath.expect("the view beneath the cloth");
        assert!(with.views[beneath as usize].beneath_only);
        assert!(!with.views[beneath as usize].casters_only);
        assert!(!with.views[occlusion as usize].beneath_only);
        assert_eq!(
            with.views[beneath as usize].view_proj,
            with.views[occlusion as usize].view_proj
        );
        // (at least a texel a pixel each way: the camera's projection into a square of the
        // picture's longer side, up to MAX_OCCLUSION_SIDE; at the user's 1920 × 1080, 1 across and
        // 1.78 down)
        let (width, height) = scene.pixel_size();
        let view = &with.views[beneath as usize];
        assert!(view.resolution >= width.max(height).min(MAX_OCCLUSION_SIDE));
        scene.draws[1].material.surface = Surface::Blend;
        assert_eq!(shadow_plan(&scene, None).beneath, None);
        scene.draws[1].material.surface = Surface::Standard;
        scene.ambient_occlusion = None;
        assert_eq!(shadow_plan(&scene, None).beneath, None);
    }

    #[test]
    fn a_fitted_directional_shadow_covers_every_posed_vertex() {
        // the bounds the GPU fits a directional map to hold the skinned and morphed
        // vertices, however the palette turns them
        let mut parts = MeshParts {
            positions: bytes_of(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            morphs: vec![(
                bytes_of(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.0]),
                Vec::new(),
            )],
            ..MeshParts::default()
        };
        parts.joints = vec![0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0];
        parts.weights = bytes_of(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0]);
        let mesh = Mesh::from_parts(parts).unwrap();
        let mut turned = identity();
        // joint 1 turned a quarter about y and lifted
        turned[0] = 0.0;
        turned[2] = -1.0;
        turned[8] = 1.0;
        turned[10] = 0.0;
        turned[13] = 2.0;
        let mut posed = scene(Draw {
            palette: Some(0),
            morphs: vec![(0, 0.5)],
            ..draw()
        });
        posed.palettes = vec![Arc::from([identity(), turned].concat().as_slice())];
        let bounds = draw_bounds(&posed, &posed.draws[0], &mesh.bounds).unwrap();
        for vertex in pose_vertices(&posed, &mesh, &posed.draws[0]) {
            for axis in 0..3 {
                assert!(
                    vertex.world[axis] >= bounds[0][axis] - 1e-5
                        && vertex.world[axis] <= bounds[1][axis] + 1e-5,
                    "{:?} outside {bounds:?}",
                    vertex.world
                );
            }
        }
    }

    #[test]
    fn morphs_that_list_no_vertex_here_move_nothing() {
        // a face's smile names the ear too, but lists none of its vertices: no offsets for it
        let moves = |vertices: Vec<u32>| Morph {
            positions: vec![[0.0, 0.01, 0.0]; vertices.len()],
            normals: vec![[0.0; 3]; vertices.len()],
            vertices,
        };
        let targets = vec![moves(Vec::new()), moves(vec![2]), moves(Vec::new())];
        assert!(!morphs_move_any(&targets, &[]));
        assert!(
            !morphs_move_any(&targets, &[(0, 1.0), (2, 0.5)]),
            "empty targets"
        );
        assert!(!morphs_move_any(&targets, &[(1, 0.0)]), "no weight");
        assert!(!morphs_move_any(&targets, &[(7, 1.0)]), "past the targets");
        assert!(morphs_move_any(&targets, &[(0, 1.0), (1, 0.3)]));
        // and what it says agrees with what is blended
        let mut packed = vec![0u8; 3 * 32];
        add_morphs_packed(&targets, &[(0, 1.0), (2, 0.5)], &mut packed);
        assert!(packed.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn every_morph_a_draw_names_is_blended() {
        // a face blends a smile, a blink and speech at once: twenty targets, none dropped
        let count = 20u32;
        let parts = MeshParts {
            positions: bytes_of(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            morphs: (0..count)
                .map(|_| {
                    (
                        bytes_of(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.01, 0.0]),
                        Vec::new(),
                    )
                })
                .collect(),
            ..MeshParts::default()
        };
        let mesh = Mesh::from_parts(parts).unwrap();
        let morphed = scene(Draw {
            morphs: (0..count).map(|target| (target, 1.0)).collect(),
            ..draw()
        });
        let vertices = pose_vertices(&morphed, &mesh, &morphed.draws[0]);
        assert!(
            (vertices[2].world[1] - (1.0 + 0.01 * count as f32)).abs() < 1e-5,
            "every target moved it: {:?}",
            vertices[2].world
        );
    }

    // --- soft shadows, SH ambient, Fresnel and lobes, occlusion (ADR-793) -----------------------

    #[test]
    fn show_names_each_term_once() {
        // ADR-850: every name `:show` takes has a number of its own, none 0 (the picture)
        let mut numbers: Vec<u32> = SHOWN_TERMS.iter().map(|(_, number)| *number).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), SHOWN_TERMS.len());
        assert!(!numbers.contains(&0));
        assert_eq!(shown_term("albedo"), Some(1));
        assert_eq!(shown_term("lobe-a"), Some(6));
        assert_eq!(shown_term("picture"), None);
    }

    /// A unit sphere about the origin, `rings` × `segments`, its normals its positions, each
    /// triangle wound counter-clockwise seen from outside in the painters' convention (the
    /// one `triangle` faces the camera with).
    fn sphere(rings: usize, segments: usize) -> Mesh {
        let point = |ring: usize, segment: usize| {
            let polar = std::f32::consts::PI * ring as f32 / rings as f32;
            let around = std::f32::consts::TAU * segment as f32 / segments as f32;
            [
                polar.sin() * around.cos(),
                polar.cos(),
                polar.sin() * around.sin(),
            ]
        };
        let mut positions: Vec<[f32; 3]> = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        for ring in 0..=rings {
            for segment in 0..=segments {
                positions.push(point(ring, segment));
            }
        }
        let at = |ring: usize, segment: usize| (ring * (segments + 1) + segment) as u16;
        for ring in 0..rings {
            for segment in 0..segments {
                let corners = [
                    at(ring, segment),
                    at(ring + 1, segment),
                    at(ring + 1, segment + 1),
                    at(ring, segment + 1),
                ];
                for triangle in [
                    [corners[0], corners[1], corners[2]],
                    [corners[0], corners[2], corners[3]],
                ] {
                    let [first, second, third] = triangle.map(|index| positions[index as usize]);
                    let turn = cross(subtract(second, first), subtract(third, first));
                    let middle = [0, 1, 2].map(|axis| first[axis] + second[axis] + third[axis]);
                    // facing the camera means counter-clockwise on screen, a turn against the
                    // outward normal here (`triangle`'s normal is +z, seen from −z)
                    if dot(turn, middle) > 0.0 {
                        indices.extend([triangle[0], triangle[2], triangle[1]]);
                    } else {
                        indices.extend(triangle);
                    }
                }
            }
        }
        let flat: Vec<f32> = positions.iter().flatten().copied().collect();
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&flat),
            normals: bytes_of(&flat),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a sphere")
    }

    // --- the detail tile (ADR-797) --------------------------------------------------------------

    /// The detail tile's handle in these tests, and a normal map's.
    const TILE: u32 = 21;

    #[test]
    fn hair_reads_no_detail_tile() {
        // a `:hair` or `:strands` surface's tangents are its strands, and its light its own
        for surface in [Surface::Hair, Surface::Strands] {
            let material = Material {
                surface,
                detail: Some(TILE),
                ..Material::default()
            };
            assert_eq!(material.detail_texture(), None);
        }
        for surface in [
            Surface::Skin,
            Surface::Standard,
            Surface::Cutout,
            Surface::Blend,
        ] {
            let material = Material {
                surface,
                detail: Some(TILE),
                ..Material::default()
            };
            assert_eq!(material.detail_texture(), Some(TILE));
        }
        assert_eq!(Material::default().detail_texture(), None);
    }

    /// What morphing costs at a real figure's size (womanblend's body: 70,737 vertices, 37 face
    /// targets each moving about 2,500 of them, scattered through the mesh as hers are), so a
    /// growing face or a new figure can be checked against it:
    /// `cargo test --release -p brood --features gui --lib -- --ignored morph_cost --nocapture`.
    /// BLEND is what the GPU painter does a frame (it then uploads the offsets and reads one pair
    /// a vertex); POSE is the path tracer's whole vertex pass (morph, skin, transform).
    #[test]
    #[ignore = "a timing, run by hand"]
    fn morph_cost_at_her_size() {
        let vertex_count = 70_737usize;
        let moved_each = 2_500usize;
        let positions: Vec<f32> = (0..vertex_count * 3)
            .map(|index| index as f32 * 1e-5)
            .collect();
        let parts = MeshParts {
            positions: bytes_of(&positions),
            morphs: (0..37usize)
                .map(|target| {
                    // a scattered set of vertices: every (vertex_count / moved_each)th one, from
                    // an offset of its own
                    let mut offsets = vec![0.0f32; vertex_count * 3];
                    let stride = vertex_count / moved_each;
                    for step in 0..moved_each {
                        let vertex = (target * 7 + step * stride) % vertex_count;
                        offsets[vertex * 3 + 1] = 0.001;
                    }
                    (bytes_of(&offsets), bytes_of(&offsets))
                })
                .collect(),
            ..MeshParts::default()
        };
        let mesh = Mesh::from_parts(parts).unwrap();
        let rounds = 50;
        let per_round =
            |start: std::time::Instant| start.elapsed().as_secs_f64() * 1000.0 / rounds as f64;
        for count in [0u32, 8, 16, 24, 37] {
            let morphs: Vec<(u32, f32)> = (0..count).map(|target| (target, 0.5)).collect();
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                let mut offsets = vec![[0.0f32; 3]; vertex_count];
                let mut turns = vec![[0.0f32; 3]; vertex_count];
                add_morphs(&mesh.morphs, &morphs, &mut offsets, &mut turns);
                std::hint::black_box((offsets, turns));
            }
            let blend = per_round(start);
            let morphed = scene(Draw { morphs, ..draw() });
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(pose_vertices(&morphed, &mesh, &morphed.draws[0]));
            }
            eprintln!(
                "MORPH COST {count} targets: BLEND {blend:.3} ms, POSE {:.2} ms",
                per_round(start)
            );
        }
    }

    // --- the surroundings reflected (ADR-795) ---------------------------------------------------

    /// A scene with no light at all.
    fn dark() -> Scene {
        let mut lit = scene(draw());
        lit.lights.clear();
        lit
    }

    /// A white spot of `size` 2 m above the origin, shining straight down on it.
    fn overhead(size: f32) -> Light {
        Light {
            size,
            ..Light::spot([0.0, 0.0, 2.0], [0.0, 0.0, -1.0], [1.0; 3], 0.0, [0.5, 0.8])
        }
    }

    fn shaped(light: Light, shape: EmitterShape, extent: [f32; 2]) -> Light {
        Light {
            shape: Some(LightShape {
                shape,
                extent,
                up: [0.0, 1.0, 0.0],
            }),
            ..light
        }
    }

    fn near(measured: f32, expected: f32) {
        assert!(
            (measured - expected).abs() <= 1e-3 * expected.abs().max(1e-5),
            "{measured} against {expected}"
        );
    }

    #[test]
    fn the_emitters_are_planned_once_shaped_lights_first_eight_at_most() {
        let mut lit = dark();
        let window = Emitter {
            shape: EmitterShape::Rect,
            position: [1.0, 2.0, 3.0],
            direction: [0.0, 0.0, 2.0],
            up: [0.0, 1.0, 0.0],
            extent: [1.5, 1.3],
            radiance: [4.0, 5.0, 6.0],
        };
        lit.emitters = vec![window.clone(); MAX_EMITTERS];
        lit.lights = vec![
            overhead(0.0),
            shaped(
                Light {
                    color: [2.0, 1.0, 0.5],
                    ..overhead(0.5)
                },
                EmitterShape::Disc,
                [0.0; 2],
            ),
            shaped(
                Light {
                    size: 0.02,
                    ..Light::directional([0.0, -1.0, 0.0], [1.0; 3])
                },
                EmitterShape::Disc,
                [0.0; 2],
            ),
        ];
        let plan = emitter_plan(&lit);
        assert_eq!(plan.shaped[..4], [false, true, true, false]);
        assert_eq!(plan.emitters.len(), MAX_EMITTERS);
        let disc = &plan.emitters[0];
        assert_eq!((disc.shape, disc.light), (PlannedShape::Disc, Some(1)));
        assert_eq!(disc.half[0], 0.25);
        // π·color over its area, π r²: color / r²
        for channel in 0..3 {
            near(disc.radiance[channel], [2.0, 1.0, 0.5][channel] / 0.0625);
        }
        let sun = &plan.emitters[1];
        assert_eq!((sun.shape, sun.light), (PlannedShape::Distant, Some(2)));
        near(sun.half[0], 0.01);
        near(sun.radiance[0], 1.0 / (0.01f32.tan() * 0.01f32.tan()));
        // the scene's own after them: facing made unit, its width to the right of its facing
        // with its height up
        let planned = &plan.emitters[2];
        assert_eq!((planned.shape, planned.light), (PlannedShape::Rect, None));
        assert_eq!(planned.facing, [0.0, 0.0, 1.0]);
        assert_eq!(
            (planned.right, planned.up),
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        );
        assert_eq!(planned.half, [0.75, 0.65]);
        assert_eq!(planned.radiance, window.radiance);
        assert_eq!(
            [1, 2, 3, 4],
            [
                PlannedShape::Disc.code(),
                PlannedShape::Rect.code(),
                PlannedShape::Sphere.code(),
                PlannedShape::Distant.code()
            ]
        );
        // an `:up` along its facing still gives it a frame
        let (right, up) = emitter_frame([0.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        assert!((dot(right, right) - 1.0).abs() < 1e-6 && (dot(up, up) - 1.0).abs() < 1e-6);
        assert!(dot(right, up).abs() < 1e-6 && dot(right, [0.0, 1.0, 0.0]).abs() < 1e-6);
    }

    // --- an eye (ADR-796) ---------------------------------------------------------------------

    /// A grown person's eye at the origin looking along +z, its iris a disc a quarter of the
    /// texture wide about the texture's middle.
    fn an_eye() -> Eye {
        Eye {
            eyes: vec![EyeAt {
                centre: [0.0; 3],
                axis: [0.0, 0.0, 1.0],
                iris_uv: [0.5, 0.5],
                pupil_scale: 1.0,
                pupil_offset: [0.0, 0.0],
                pupil_waves: Default::default(),
            }],
            up: [0.0, 1.0, 0.0],
            radius: DEFAULT_EYE_RADIUS,
            iris_radius: DEFAULT_IRIS_RADIUS,
            cornea_radius: DEFAULT_CORNEA_RADIUS,
            iris_depth: DEFAULT_IRIS_DEPTH,
            ior: DEFAULT_EYE_IOR,
            iris_uv_radius: 0.25,
            pupil: DEFAULT_PUPIL,
            concavity: DEFAULT_IRIS_CONCAVITY,
            // (no limbal ring: this eye is for the refraction and the pupil)
            limbus: 0.0,
            limbus_width: DEFAULT_LIMBUS_WIDTH,
            pupil_ruff: crate::host::gui::mesh::DEFAULT_PUPIL_RUFF,
        }
    }

    /// That eye's frame, unmoved.
    fn at_rest() -> EyeFrame {
        EyeFrame {
            centre: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            up: [0.0, 1.0, 0.0],
            index: 0.0,
        }
    }

    /// How far along its axis `eye`'s cornea's centre and its iris's plane are from its centre.
    fn heights(eye: &Eye) -> (f32, f32) {
        let limbus = (eye.radius.powi(2) - eye.iris_radius.powi(2)).sqrt();
        let cornea = limbus - (eye.cornea_radius.powi(2) - eye.iris_radius.powi(2)).sqrt();
        (cornea, cornea + eye.cornea_radius - eye.iris_depth)
    }

    /// What is seen at `world` from the direction `view`, the mesh there flat on to +y with
    /// the texture's corner.
    fn seen_at(eye: &Eye, frame: &EyeFrame, world: [f32; 3], view: [f32; 3]) -> EyeSeen {
        eye_seen(
            eye,
            frame,
            world,
            normalize(view),
            [0.0, 0.0],
            [0.0, 1.0, 0.0],
            7.0,
        )
    }

    #[test]
    fn a_sight_line_down_an_eyes_axis_is_not_bent_and_meets_the_middle_of_the_pupil() {
        let eye = an_eye();
        let (_, iris) = heights(&eye);
        let seen = seen_at(&eye, &at_rest(), [0.0, 0.0, iris], [0.0, 0.0, 1.0]);
        assert!(seen.through);
        assert_eq!(seen.uv, [0.5, 0.5]);
        assert_eq!(seen.pupil, 1.0);
        // the highlights are the cornea's there: its normal, its curve, none of the mesh's
        assert_eq!(seen.cornea, 1.0);
        near(seen.normal[2], 1.0);
        near(seen.curvature, 1.0 / DEFAULT_CORNEA_RADIUS);
        // and wherever along that line the mesh happens to be: it only says which pixel
        let deeper = seen_at(&eye, &at_rest(), [0.0, 0.0, iris - 0.003], [0.0, 0.0, 1.0]);
        assert_eq!(deeper.uv, [0.5, 0.5]);
    }

    #[test]
    fn the_cornea_bends_a_sight_line_as_snell_says_and_shows_the_iris_larger() {
        // a line parallel to the axis, 3 mm off it, meets the cornea where its normal leans
        // asin(x / R) from the axis, is bent to asin(sin θ / n) from that normal, and so
        // crosses to the iris's plane leaning θ − θ′ toward the axis
        let eye = an_eye();
        let (cornea, iris) = heights(&eye);
        let off_axis = 0.003f32;
        let leaning = (off_axis / eye.cornea_radius).asin();
        let bent = (leaning.sin() / eye.ior).asin();
        let entry = cornea + eye.cornea_radius * leaning.cos();
        let met = off_axis - (entry - iris) * (leaning - bent).tan();
        let seen = seen_at(&eye, &at_rest(), [off_axis, 0.0, iris], [0.0, 0.0, 1.0]);
        assert!(seen.through);
        near(seen.uv[0], 0.5 + met / eye.iris_radius * eye.iris_uv_radius);
        near(seen.uv[1], 0.5);
        // nearer the iris's middle than where the straight line would have met it: larger
        assert!(met < off_axis * 0.97, "{met}");
        // up in the world is up in the texture, whose v runs down
        let above = seen_at(&eye, &at_rest(), [0.0, off_axis, iris], [0.0, 0.0, 1.0]);
        near(
            above.uv[1],
            0.5 - met / eye.iris_radius * eye.iris_uv_radius,
        );
        near(above.uv[0], 0.5);
    }

    #[test]
    fn an_index_of_one_bends_nothing_and_from_the_side_the_iris_is_seen_nearer_the_viewer() {
        let eye = an_eye();
        let (_, iris) = heights(&eye);
        let aside = [0.6, 0.0, 0.8];
        // unbent, the line through a point of the iris's plane meets the iris there
        let plain = Eye {
            ior: 1.0,
            ..an_eye()
        };
        let seen = seen_at(&plain, &at_rest(), [0.002, 0.001, iris], aside);
        assert!(seen.through);
        near(seen.uv[0], 0.5 + 0.002 / eye.iris_radius * 0.25);
        near(seen.uv[1], 0.5 - 0.001 / eye.iris_radius * 0.25);
        // bent, the line through the iris's middle goes down more steeply and meets the iris
        // on the viewer's side of the middle: the middle itself is seen further from the
        // viewer than it lies, the iris floating up toward the cornea, not painted on a ball
        let middle = seen_at(&eye, &at_rest(), [0.0, 0.0, iris], aside);
        assert!(middle.through);
        assert!(middle.uv[0] > 0.5 + 0.01, "{:?}", middle.uv);
        near(middle.uv[1], 0.5);
    }

    #[test]
    fn the_white_of_an_eye_reflects_as_the_ball_and_is_lit_as_its_mesh() {
        // a point of the eyeball 60° round from the axis, seen along its own normal: the line
        // never meets the cornea. The mesh's normal there (`seen_at`'s, straight up) is not the
        // ball's: the white keeps the mesh's for the light and reflects about the ball's own
        // (ADR-804), so a mesh modelled any way round the limbus shows no mirror band
        let eye = an_eye();
        let on_the_white = [eye.radius * 0.866, 0.0, eye.radius * 0.5];
        let seen = seen_at(&eye, &at_rest(), on_the_white, on_the_white);
        assert!(!seen.through);
        assert_eq!(seen.uv, [0.0, 0.0]);
        assert_eq!(seen.cornea, 0.0);
        assert_eq!(seen.curvature, 7.0);
        assert_eq!(seen.iris_normal, [0.0, 1.0, 0.0]);
        let ball = normalize(on_the_white);
        for index in 0..3 {
            near(seen.normal[index], ball[index]);
        }
        // and a frame with no length (a vertex of another surface) is no eye at all
        let nowhere = EyeFrame::default();
        assert!(!seen_at(&eye, &nowhere, [0.0; 3], [0.0, 0.0, 1.0]).through);
    }

    #[test]
    fn the_pupil_is_a_soft_disc_its_share_of_the_iris_wide_and_none_at_zero() {
        let (_, iris) = heights(&an_eye());
        let open = Eye {
            ior: 1.0,
            pupil: 0.5,
            ..an_eye()
        };
        let pupil_at = |eye: &Eye, share: f32| {
            let world = [share * DEFAULT_IRIS_RADIUS, 0.0, iris];
            seen_at(eye, &at_rest(), world, [0.0, 0.0, 1.0]).pupil
        };
        assert_eq!(pupil_at(&open, 0.0), 1.0);
        assert_eq!(pupil_at(&open, 0.5 * (1.0 - PUPIL_EDGE) - 0.01), 1.0);
        near(pupil_at(&open, 0.5), 0.5);
        assert_eq!(pupil_at(&open, 0.5 * (1.0 + PUPIL_EDGE) + 0.01), 0.0);
        let none = Eye {
            pupil: 0.0,
            ..open.clone()
        };
        assert_eq!(pupil_at(&none, 0.0), 0.0);
    }

    #[test]
    fn the_corneas_normal_gives_way_to_the_balls_at_the_limbus() {
        let eye = Eye {
            ior: 1.0,
            ..an_eye()
        };
        let (_, iris) = heights(&eye);
        let cornea_at = |share: f32| {
            let world = [share * DEFAULT_IRIS_RADIUS, 0.0, iris];
            seen_at(&eye, &at_rest(), world, [0.0, 0.0, 1.0])
        };
        assert_eq!(cornea_at(CORNEA_EDGE - 0.02).cornea, 1.0);
        let edge = cornea_at(0.999);
        assert!(edge.through);
        assert!(edge.cornea < 1e-3, "{}", edge.cornea);
        // … where the normal is the eyeball's own (ADR-804; not the mesh's, straight up in
        // `seen_at`), and the curve the mesh's
        let ball = normalize([0.999 * DEFAULT_IRIS_RADIUS, 0.0, iris]);
        for index in 0..3 {
            assert!(
                (edge.normal[index] - ball[index]).abs() < 1e-3,
                "{:?}",
                edge.normal
            );
        }
        assert!((edge.curvature - 7.0).abs() < 0.2, "{}", edge.curvature);
        // past it the line misses the cap
        assert!(!cornea_at(1.01).through);
        let between = cornea_at(0.93).cornea;
        assert!(between > 0.1 && between < 0.9, "{between}");
    }

    #[test]
    fn an_eyes_frame_goes_with_its_vertices_and_a_scaled_model_scales_the_eye() {
        // two eyes; a matrix that doubles the model and moves it
        let pair = Eye {
            eyes: vec![
                EyeAt {
                    centre: [-0.03, 0.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    iris_uv: [0.3, 0.7],
                    pupil_scale: 1.0,
                    pupil_offset: [0.0, 0.0],
                    pupil_waves: Default::default(),
                },
                EyeAt {
                    centre: [0.03, 0.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    iris_uv: [0.7, 0.3],
                    pupil_scale: 1.0,
                    pupil_offset: [0.0, 0.0],
                    pupil_waves: Default::default(),
                },
            ],
            ior: 1.0,
            ..an_eye()
        };
        let mut matrix = identity();
        (matrix[0], matrix[5], matrix[10]) = (2.0, 2.0, 2.0);
        (matrix[12], matrix[13], matrix[14]) = (1.0, 2.0, 3.0);
        // a vertex belongs to the eye whose centre it is nearest at rest
        assert_eq!(eye_frame(&pair, &matrix, [-0.02, 0.01, 0.0]).index, 0.0);
        let frame = eye_frame(&pair, &matrix, [0.025, 0.01, 0.0]);
        assert_eq!(
            frame,
            EyeFrame {
                centre: [1.06, 2.0, 3.0],
                axis: [0.0, 0.0, 2.0],
                up: [0.0, 2.0, 0.0],
                index: 1.0,
            }
        );
        // the same point of the iris, twice as far from the moved centre, reads the same
        // texel: the second eye's
        let (_, iris) = heights(&pair);
        let local = [0.002, 0.001, iris];
        let world = [0, 1, 2].map(|axis| frame.centre[axis] + 2.0 * local[axis]);
        let seen = seen_at(&pair, &frame, world, [0.6, 0.0, 0.8]);
        assert!(seen.through);
        near(seen.uv[0], 0.7 + 0.002 / DEFAULT_IRIS_RADIUS * 0.25);
        near(seen.uv[1], 0.3 - 0.001 / DEFAULT_IRIS_RADIUS * 0.25);
        near(seen.curvature, 0.5 / DEFAULT_CORNEA_RADIUS);
        // one eye is every vertex's
        assert_eq!(an_eye().nearest([9.0, 9.0, 9.0]), 0);
    }

    /// How deep each contact presses into any of `points` (metres, 0 where it touches none):
    /// what sizes the ring round it ([`deform_by_contacts`]), as `press_posed` finds it.
    fn contact_depths<'p>(
        contacts: &[Contact],
        points: impl IntoIterator<Item = &'p [f32; 3]>,
    ) -> Vec<f32> {
        let mut depths = vec![0.0f32; contacts.len().min(MAX_CONTACTS)];
        for point in points {
            for (depth, contact) in depths.iter_mut().zip(contacts) {
                let (distance, _) = contact.signed_distance(*point);
                *depth = depth.max(-distance);
            }
        }
        depths
    }

    #[test]
    fn a_contact_lays_skin_onto_its_surface_and_soft_flesh_rises_round_it() {
        // a floor at y = 0 pressed 5 mm into a soft slab facing it (its normal down)
        let floor = [Contact::Plane {
            normal: [0.0, 1.0, 0.0],
            offset: 0.0,
        }];
        let down = [0.0, -1.0, 0.0];
        let depths = contact_depths(&floor, [[0.0, -0.005, 0.0], [0.03, 0.002, 0.0]].iter());
        assert_eq!(depths, vec![0.005]);
        // inside: laid onto the floor (within its eased edge's fraction of a millimetre), facing
        // into it, out of the body: the floor's normal reversed
        let (laid, laid_normal) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.0, -0.005, 0.0],
            [0.6, -0.8, 0.0],
            1.0,
            0,
        );
        assert!(laid[1].abs() < 2e-4, "{laid:?}");
        assert!(laid_normal[1] < -0.99, "{laid_normal:?}");
        // a firm part (a nipple) sits a little behind the surface, sunk into the softer flesh
        let (firm, _) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.0, -0.005, 0.0],
            down,
            0.1,
            0,
        );
        assert!(firm[1] < laid[1] - 0.0005, "{firm:?} against {laid:?}");
        // outside the eased edge, soft: lifted along its own normal (toward the floor, out of the
        // body), at most RING_LIFT × the depth at the crest; and nothing right at the edge
        let (ring, _) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.02, 0.012, 0.0],
            down,
            1.0,
            0,
        );
        let lift = 0.012 - ring[1];
        assert!(lift > 0.0 && lift <= RING_LIFT * 0.005 + 1e-6, "{lift}");
        let edge = smooth_outside(1e-5, EDGE_BAND + EDGE_SPREAD * 0.005);
        assert!(
            edge > 0.0 && edge < 0.002,
            "the eased edge lifts skin off the surface only a little: {edge}"
        );
        // the same point as bone: no ring
        let (bone, _) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.02, 0.0005, 0.0],
            down,
            0.0,
            0,
        );
        assert_eq!(bone, [0.02, 0.0005, 0.0]);
        // and bone inside the floor: never pressed (a limb that presses is softness 0 too)
        let (bone_inside, _) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.0, -0.005, 0.0],
            down,
            0.0,
            0,
        );
        assert_eq!(bone_inside, [0.0, -0.005, 0.0]);
        // far off: untouched
        let (far, far_normal) = deform_by_contacts(
            &floor,
            &depths,
            &[],
            &[],
            &[],
            [0.0, 0.2, 0.0],
            down,
            1.0,
            0,
        );
        assert_eq!((far, far_normal), ([0.0, 0.2, 0.0], down));
        // pushed far past the surface, firm skin gives only so far (MAX_SQUASH × softness) and passes
        // it, rather than being flattened away from what lies under it
        let deep_depths = contact_depths(&floor, [[0.0, -0.05, 0.0]].iter());
        let (deep, _) = deform_by_contacts(
            &floor,
            &deep_depths,
            &[],
            &[],
            &[],
            [0.0, -0.05, 0.0],
            down,
            0.1,
            0,
        );
        assert!(deep[1] < -0.04, "{deep:?}");
        // a contact's own `:squash` (ADR-973) lays the same firm skin that far, and no further
        let (squashed, _) = deform_by_contacts(
            &floor,
            &deep_depths,
            &[],
            &[],
            &[0.03],
            [0.0, -0.05, 0.0],
            down,
            0.1,
            0,
        );
        assert!((squashed[1] - -0.02).abs() < 1e-6, "{squashed:?}");
        // one part driven 15 cm through the floor (a foot, in a crouch) does not swell the soft skin
        // near it: the ring is sized by what skin can squash, not by that depth
        let (near, _) = deform_by_contacts(
            &floor,
            &[0.15],
            &[],
            &[],
            &[],
            [0.0, 0.05, 0.0],
            down,
            1.0,
            0,
        );
        assert!(
            (0.05 - near[1]).abs() < 0.008,
            "the ring stays small: {near:?}"
        );
        // dragged along the floor by its friction: inside, the whole drag; far off, none
        let drag = [[0.003, 0.0, 0.0]];
        let (held, _) = deform_by_contacts(
            &floor,
            &depths,
            &drag,
            &[],
            &[],
            [0.0, -0.005, 0.0],
            down,
            1.0,
            0,
        );
        assert!((held[0] - 0.003).abs() < 1e-4, "{held:?}");
        let (free, _) = deform_by_contacts(
            &floor,
            &depths,
            &drag,
            &[],
            &[],
            [0.0, 0.2, 0.0],
            down,
            1.0,
            0,
        );
        assert!(free[0].abs() < 1e-6, "{free:?}");
    }

    #[test]
    fn a_sphere_and_a_capsule_measure_from_their_surfaces() {
        let ball = Contact::Sphere {
            centre: [0.0, 0.0, 0.0],
            radius: 0.01,
        };
        let (distance, out) = ball.signed_distance([0.0, 0.0, 0.004]);
        assert!((distance + 0.006).abs() < 1e-6);
        assert_eq!(out, [0.0, 0.0, 1.0]);
        let finger = Contact::Capsule {
            start: [0.0, 0.0, 0.0],
            end: [0.05, 0.0, 0.0],
            radius: 0.008,
        };
        let (beside, out) = finger.signed_distance([0.025, 0.01, 0.0]);
        assert!((beside - 0.002).abs() < 1e-6);
        assert_eq!(out, [0.0, 1.0, 0.0]);
        // past its end, from the end's cap
        let (past, _) = finger.signed_distance([0.06, 0.0, 0.0]);
        assert!((past - 0.002).abs() < 1e-6);
    }

    #[test]
    fn a_contact_of_one_body_passes_every_other_bodys_skin_by() {
        // ADR-949: two women in one scene number their joints alike, so a contact names its body
        // (`:palette`). Contact 0 is the first woman's (palette 0), 1 the second's, 2 no body's
        // (the floor), and at slot 40 the first's again, past a u16 or u32 mask
        let mut owners = vec![Some(0), Some(1), None];
        owners.resize(41, None);
        owners[40] = Some(0);
        let first = owned_elsewhere(&owners, Some(0));
        let second = owned_elsewhere(&owners, Some(1));
        assert_eq!(
            first, 0b010,
            "the first woman's skin: only the second's contact passes it by"
        );
        assert_eq!(
            second,
            0b001 | (1u64 << 40),
            "the second's: the first's contacts pass it by"
        );
        // a draw of no body (no palette) is pressed by no body's contact, only by the floor
        assert_eq!(owned_elsewhere(&owners, None), 0b011 | (1u64 << 40));
        // and a scene whose contacts name no body presses every draw as before
        assert_eq!(owned_elsewhere(&[None, None], Some(3)), 0);
        assert_eq!(owned_elsewhere(&[], Some(0)), 0);
    }

    #[test]
    fn a_contact_skips_the_skin_of_its_own_limb() {
        // three vertices: wholly on joint 3 (a thigh), split 60 / 40 between 3 and 5, wholly on 5
        let floats_bytes = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        let mesh = Mesh::from_parts(MeshParts {
            positions: floats_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            joints: vec![3, 0, 0, 0, 3, 5, 0, 0, 5, 0, 0, 0],
            weights: floats_bytes(&[1.0, 0.0, 0.0, 0.0, 0.6, 0.4, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
            ..MeshParts::default()
        })
        .expect("a skinned triangle");
        // contact 0 is joint 3's own limb, contact 1 nobody's
        let skips = [[3, u16::MAX, u16::MAX, u16::MAX], [u16::MAX; 4]];
        assert_eq!(skipped_by(&mesh, 0, &skips, &[]), 0b01);
        assert_eq!(
            skipped_by(&mesh, 1, &skips, &[]),
            0b01,
            "60 % on its own limb"
        );
        assert_eq!(skipped_by(&mesh, 2, &skips, &[]), 0);
        // a contact with `:only [5]` presses joint 5's skin alone: the vertex wholly on 3 is passed by
        let onlys = [[5, u16::MAX, u16::MAX, u16::MAX]];
        assert_eq!(skipped_by(&mesh, 0, &[], &onlys), 0b1);
        assert_eq!(skipped_by(&mesh, 2, &[], &onlys), 0);
        // past the sixteenth contact (up to `MAX_CONTACTS`, 64): an `:only` contact at slot 20
        // passes the vertex by at bit 20 and no other (as a u16 mask it wrapped onto slot 4,
        // and a plane there, the glass, never pressed or dragged her chest)
        let mut late = vec![[u16::MAX; 4]; 21];
        late[20] = [5, u16::MAX, u16::MAX, u16::MAX];
        assert_eq!(skipped_by(&mesh, 0, &[], &late), 1u64 << 20);
        // skipped, a vertex inside the contact is left as it is
        let floor = [Contact::Plane {
            normal: [0.0, 1.0, 0.0],
            offset: 0.0,
        }];
        let (kept, _) = deform_by_contacts(
            &floor,
            &[0.005],
            &[],
            &[],
            &[],
            [0.0, -0.005, 0.0],
            [0.0, -1.0, 0.0],
            1.0,
            0b1,
        );
        assert_eq!(kept, [0.0, -0.005, 0.0]);
    }

    #[test]
    fn without_contacts_or_deform_nothing_is_pressed() {
        let mut draw = Draw {
            loose: None,
            mesh: 1,
            model: identity(),
            palette: None,
            morphs: vec![],
            material: Material::default(),
        };
        assert!(!pressed(&draw));
        draw.material.deform = true;
        assert!(pressed(&draw));
        draw.material.surface = Surface::Eye;
        assert!(!pressed(&draw));
        assert!(contact_depths(&[], [[0.0f32; 3]].iter()).is_empty());
    }

    #[test]
    fn light_under_a_cornea_is_bent_toward_the_axis_as_snell_says_and_none_comes_from_behind() {
        let under = UnderCornea {
            axis: [0.0, 0.0, 1.0],
            ratio: 1.0 / DEFAULT_EYE_IOR,
        };
        // from 60° off the axis it arrives asin(sin 60° / n) off it, still a unit direction,
        // less what a surface of that index reflects there
        let outside = 60f32.to_radians();
        let inside = (outside.sin() / DEFAULT_EYE_IOR).asin();
        let (bent, let_in) = light_under_cornea(&under, [outside.sin(), 0.0, outside.cos()]);
        near(bent[0], inside.sin());
        near(bent[2], inside.cos());
        assert_eq!(bent[1], 0.0);
        let head_on = ((DEFAULT_EYE_IOR - 1.0) / (DEFAULT_EYE_IOR + 1.0)).powi(2);
        near(let_in, 1.0 - fresnel(head_on, outside.cos()));
        assert!(let_in > 0.9 && let_in < 0.98, "{let_in}");
        // down the axis: straight in, all but the 2.5 % reflected
        let (straight, most) = light_under_cornea(&under, [0.0, 0.0, 1.0]);
        near(straight[2], 1.0);
        near(most, 1.0 - head_on);
        // grazing the front: from the critical angle, and next to none of it
        let grazing = [0.9999f32, 0.0, (1.0 - 0.9999f32 * 0.9999).sqrt()];
        let (critical, little) = light_under_cornea(&under, grazing);
        near(critical[0], 0.9999 / DEFAULT_EYE_IOR);
        assert!(little < 0.1, "{little}");
        // from behind the front: none
        assert_eq!(light_under_cornea(&under, [0.6, 0.0, -0.8]).1, 0.0);
        // an index of 1 bends nothing and reflects nothing
        let plain = UnderCornea {
            axis: [0.0, 0.0, 1.0],
            ratio: 1.0,
        };
        let (unbent, all) = light_under_cornea(&plain, [0.6, 0.0, 0.8]);
        near(unbent[0], 0.6);
        near(unbent[2], 0.8);
        assert_eq!(all, 1.0);
    }

    #[test]
    fn a_strand_meshs_value_and_bake_ride_in_its_curvature_and_tangent_slots() {
        // ADR-813: `_STRAND` in the curvature slot, the baked self-shadow in the tangent
        // slot, which a strand surface never reads otherwise; a mesh without them is as before
        let floats_bytes = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        let triangle = floats_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let mesh = Mesh::from_parts(MeshParts {
            positions: triangle.clone(),
            strand: floats_bytes(&[0.25, 0.25, 0.75]),
            visibility: floats_bytes(&[
                10.0, 0.0, 1.0, 0.0, 10.0, 0.0, 1.0, 0.0, 27.0, 1.0, 0.0, 0.0,
            ]),
            ..MeshParts::default()
        })
        .expect("a strand triangle");
        assert_eq!(mesh.curvature, vec![0.25, 0.25, 0.75]);
        assert_eq!(
            mesh.tangents.as_ref().map(|tangents| tangents[2]),
            Some([27.0, 1.0, 0.0, 0.0])
        );
        let plain = Mesh::from_parts(MeshParts {
            positions: triangle,
            ..MeshParts::default()
        })
        .expect("a triangle");
        assert!(plain.tangents.is_none());
    }

    #[test]
    fn a_strand_point_inside_a_keep_off_capsule_goes_to_its_surface() {
        // ADR-890: a capsule along y from the origin to (0, 1, 0), 0.1 thick
        let arm = [[0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.1]];
        let length = |point: [f32; 3]| dot(point, point).sqrt();
        let along = [0.0, 0.0, 1.0];
        // inside: out to the surface along the way from the axis, its direction laid along it
        let (out, laid) = kept_off_strand(&arm, [0.05, 0.5, 0.0], [0.6, 0.0, 0.8]);
        assert!(
            length([out[0] - 0.1, out[1] - 0.5, out[2]]) < 1e-6,
            "{out:?}"
        );
        assert!(length([laid[0], laid[1], laid[2] - 1.0]) < 1e-6, "{laid:?}");
        // past an end: kept off it as off a ball
        let (capped, _) = kept_off_strand(&arm, [0.0, 1.05, 0.0], along);
        assert!(
            length([capped[0], capped[1] - 1.1, capped[2]]) < 1e-6,
            "{capped:?}"
        );
        // outside, or on the axis (no way out to choose): unchanged
        assert_eq!(
            kept_off_strand(&arm, [0.2, 0.5, 0.0], along),
            ([0.2, 0.5, 0.0], along)
        );
        assert_eq!(
            kept_off_strand(&arm, [0.0, 0.5, 0.0], along),
            ([0.0, 0.5, 0.0], along)
        );
        // and no capsules, nothing kept off
        assert_eq!(
            kept_off_strand(&[], [0.05, 0.5, 0.0], along),
            ([0.05, 0.5, 0.0], along)
        );
    }

    #[test]
    fn a_strand_is_laid_on_a_clamp_plane_never_through_it() {
        // ADR-813: glass at z = 1 facing −z (the strands keep to z < 1)
        let glass = [[0.0, 0.0, -1.0, -1.0]];
        let along = [0.0, 0.0, 1.0];
        let distance = |point: [f32; 3]| dot([0.0, 0.0, -1.0], point) + 1.0;
        // far off the glass: untouched
        let (far, far_direction) = clamped_strand(&glass, [0.0, 0.0, 0.9], along);
        assert_eq!((far, far_direction), ([0.0, 0.0, 0.9], along));
        // 34 mm through it (her scalp riding on as her cheek presses): held at its face, never past
        let slant = normalize([1.0, 0.0, 1.0]);
        let (deep, deep_direction) = clamped_strand(&glass, [0.0, 0.0, 1.034], slant);
        assert!(
            (distance(deep) - CLAMP_HOLD).abs() < 1e-4,
            "held {} m off the glass",
            distance(deep)
        );
        // and a slanting strand's direction laid along the glass (what is left across it is the
        // easing's slope there, e^((-0.034 - BAND) / (BAND - HOLD)), 0.4%)
        assert!(deep_direction[2].abs() < 0.005, "{deep_direction:?}");
        // (straight into the glass, nothing is left along it: it keeps its own direction)
        assert_eq!(clamped_strand(&glass, [0.0, 0.0, 1.034], along).1, along);
        // eased: order kept, every depth off the glass, the band's edge unmoved
        let depths = [0.02, 0.008, 0.004, 0.0, -0.005, -0.02];
        let eased: Vec<f32> = depths
            .iter()
            .map(|depth| distance(clamped_strand(&glass, [0.0, 0.0, 1.0 - depth], along).0))
            .collect();
        assert!(eased.windows(2).all(|pair| pair[0] > pair[1]), "{eased:?}");
        assert!(eased.iter().all(|left| *left >= CLAMP_HOLD), "{eased:?}");
        assert!((eased[1] - CLAMP_BAND).abs() < 1e-6, "{eased:?}");
    }

    /// ADR-816: a contact `:within` a side of a plane presses skin only there, fading in over
    /// `WITHIN_BAND`: a floor acting where x > 0 lays skin passed into it at x = 0.1 onto it and
    /// leaves skin passed into it at x = −0.1 where it was.
    #[test]
    fn a_contact_within_a_side_presses_only_there() {
        let floor = [Contact::Plane {
            normal: [0.0, 1.0, 0.0],
            offset: 0.0,
        }];
        let right_only = [[1.0, 0.0, 0.0, 0.0]];
        let down = [0.0, -1.0, 0.0];
        let (inside, _) = deform_by_contacts(
            &floor,
            &[0.005],
            &[],
            &right_only,
            &[],
            [0.1, -0.005, 0.0],
            down,
            1.0,
            0,
        );
        assert!(inside[1].abs() < 0.001, "laid onto the floor: {inside:?}");
        let (outside, _) = deform_by_contacts(
            &floor,
            &[0.005],
            &[],
            &right_only,
            &[],
            [-0.1, -0.005, 0.0],
            down,
            1.0,
            0,
        );
        assert_eq!(outside, [-0.1, -0.005, 0.0], "not pressed on the far side");
        // the weight: nothing at the plane, whole a band inside, smooth between
        assert_eq!(within_weight(Some(&right_only[0]), [0.0, 0.0, 0.0]), 0.0);
        assert_eq!(
            within_weight(Some(&right_only[0]), [WITHIN_BAND, 0.0, 0.0]),
            1.0
        );
        assert_eq!(within_weight(Some(&[0.0; 4]), [-5.0, 0.0, 0.0]), 1.0);
    }

    /// ADR-796: the limbal ring darkens the iris's edge by its strength and fades both ways,
    /// into the iris and over the white, within a few widths.
    #[test]
    fn the_limbal_ring_darkens_the_iris_edge_and_fades_both_ways() {
        let eye = Eye {
            eyes: vec![],
            up: [0.0, 1.0, 0.0],
            radius: 0.012,
            iris_radius: 0.006,
            cornea_radius: 0.008,
            iris_depth: 0.003,
            ior: 1.376,
            iris_uv_radius: 0.1,
            pupil: 0.3,
            concavity: 0.3,
            limbus: 0.45,
            limbus_width: 0.1,
            pupil_ruff: crate::host::gui::mesh::DEFAULT_PUPIL_RUFF,
        };
        assert!(
            (limbus_shade(&eye, 1.0) - 0.55).abs() < 1e-6,
            "darkest at the edge"
        );
        assert!(
            limbus_shade(&eye, 0.6) > 0.999,
            "the iris's middle untouched"
        );
        assert!(
            limbus_shade(&eye, 1.4) > 0.999,
            "the white away from it untouched"
        );
        assert!(
            limbus_shade(&eye, 0.9) < limbus_shade(&eye, 0.8),
            "deepening toward the edge"
        );
        assert_eq!(
            limbus_shade(
                &Eye {
                    limbus: 0.0,
                    ..eye.clone()
                },
                1.0
            ),
            1.0,
            "none at strength 0"
        );
    }

    /// ADR-817: a zone's mask times its weight lays the compress map's tilt where the weight is
    /// above 0 and the stretch map's where it is below; another zone's mask does nothing for it.
    #[test]
    fn a_mesh_reads_how_far_short_of_a_contact_each_vertex_stops_clamped() {
        // (ADR-824) given, each vertex's standoff kept within 0 … 5 cm; not given, none kept
        let bytes = |values: &[f32]| {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let base = MeshParts {
            positions: bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            normals: bytes(&[0.0, 0.0, 1.0].repeat(3)),
            ..MeshParts::default()
        };
        let held = Mesh::from_parts(MeshParts {
            standoff: bytes(&[0.004, 0.2, -0.01]),
            ..base.clone()
        })
        .expect("held");
        assert_eq!(held.standoff, vec![0.004, 0.05, 0.0]);
        assert!(
            Mesh::from_parts(base.clone())
                .expect("plain")
                .standoff
                .is_empty()
        );
        // (ADR-839) its garment cover the same: kept within 0 … 5 cm, none when not given
        let covered = Mesh::from_parts(MeshParts {
            cover: bytes(&[0.0035, 0.09, -0.002]),
            ..base.clone()
        })
        .expect("covered");
        assert_eq!(covered.cover, vec![0.0035, 0.05, 0.0]);
        assert!(
            Mesh::from_parts(base.clone())
                .expect("plain")
                .cover
                .is_empty()
        );
        // (ADR-839) its push-out colliders: whole 12-float spheres, a radius above 0, weights
        // summing to 1; anything else refused with why
        let sphere = [0.0, 0.0, 0.0, 0.1, 3.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
        let held = Mesh::from_parts(MeshParts {
            push_colliders: bytes(&sphere),
            ..base.clone()
        })
        .expect("a collider");
        assert_eq!(held.push_colliders, vec![sphere]);
        for (given, why) in [
            (bytes(&sphere[..11]), "12 f32 a sphere"),
            (
                bytes(&[0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]),
                "a radius above 0",
            ),
            (
                bytes(&[0.0, 0.0, 0.0, 0.1, 3.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0]),
                "weights summing to 1",
            ),
        ] {
            let error = Mesh::from_parts(MeshParts {
                push_colliders: given,
                ..base.clone()
            })
            .expect_err(why);
            assert!(error.contains(why), "{error:?} does not say {why:?}");
        }
    }

    #[test]
    fn a_mesh_reads_how_much_of_its_lag_each_vertex_takes_clamped() {
        // (ADR-823) given, each vertex's share kept within 0 … 1; not given, none kept (all of it)
        let bytes = |values: &[f32]| {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let base = MeshParts {
            positions: bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            normals: bytes(&[0.0, 0.0, 1.0].repeat(3)),
            ..MeshParts::default()
        };
        let weighted = Mesh::from_parts(MeshParts {
            loose_weight: bytes(&[0.5, 1.5, -1.0]),
            ..base.clone()
        })
        .expect("weighted");
        assert_eq!(weighted.loose_weight, vec![0.5, 1.0, 0.0]);
        assert!(
            Mesh::from_parts(base)
                .expect("plain")
                .loose_weight
                .is_empty()
        );
    }

    #[test]
    fn a_morph_target_given_sparse_is_the_one_given_dense() {
        // four vertices; one target moving vertex 2 alone, given whole (every vertex) and given
        // sparse (vertex 2 and its offset): the same target, kept alike
        let bytes = |values: &[f32]| {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let base = MeshParts {
            positions: bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
            normals: bytes(&[0.0, 0.0, 1.0].repeat(4)),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        };
        let dense = Mesh::from_parts(MeshParts {
            morphs: vec![(
                bytes(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0]),
                Vec::new(),
            )],
            ..base.clone()
        })
        .expect("dense");
        let sparse = Mesh::from_parts(MeshParts {
            morphs: vec![(bytes(&[0.0, 0.0, 0.2]), Vec::new())],
            morph_vertices: vec![2u32.to_le_bytes().to_vec()],
            ..base
        })
        .expect("sparse");
        assert_eq!(dense.morphs[0].vertices, sparse.morphs[0].vertices);
        assert_eq!(dense.morphs[0].positions, sparse.morphs[0].positions);
        assert_eq!(sparse.morphs[0].vertices, vec![2]);
    }

    #[test]
    fn a_sparse_targets_normals_on_vertices_of_their_own_are_the_target_given_dense() {
        // four vertices; a target moving vertices 1 and 2 and turning the normals of 0 and 2, as
        // a glTF file holds it (two sparse lists), and given whole: the same target
        let bytes = |values: &[f32]| {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let words = |vertices: &[u32]| {
            vertices
                .iter()
                .flat_map(|vertex| vertex.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let base = MeshParts {
            positions: bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
            normals: bytes(&[0.0, 0.0, 1.0].repeat(4)),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        };
        let dense = Mesh::from_parts(MeshParts {
            morphs: vec![(
                bytes(&[0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0]),
                bytes(&[0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.4, 0.0, 0.0, 0.0, 0.0]),
            )],
            ..base.clone()
        })
        .expect("dense");
        let sparse = Mesh::from_parts(MeshParts {
            morphs: vec![(
                bytes(&[0.1, 0.0, 0.0, 0.0, 0.0, 0.2]),
                bytes(&[0.3, 0.0, 0.0, 0.0, 0.4, 0.0]),
            )],
            morph_vertices: vec![words(&[1, 2])],
            morph_normal_vertices: vec![words(&[0, 2])],
            ..base.clone()
        })
        .expect("sparse");
        assert_eq!(sparse.morphs[0].vertices, vec![0, 1, 2]);
        assert_eq!(dense.morphs[0], sparse.morphs[0]);
        // a list that does not ascend cannot be merged in a pass: refused, not drawn wrong
        let unordered = Mesh::from_parts(MeshParts {
            morphs: vec![(
                bytes(&[0.1, 0.0, 0.0, 0.0, 0.0, 0.2]),
                bytes(&[0.3, 0.0, 0.0, 0.0, 0.4, 0.0]),
            )],
            morph_vertices: vec![words(&[2, 1])],
            morph_normal_vertices: vec![words(&[0, 2])],
            ..base.clone()
        });
        assert!(unordered.is_err_and(|why| why.contains("must ascend")));
        // and a normal list naming no vertex of the mesh is refused
        let past = Mesh::from_parts(MeshParts {
            morphs: vec![(bytes(&[0.1, 0.0, 0.0]), bytes(&[0.3, 0.0, 0.0]))],
            morph_vertices: vec![words(&[1])],
            morph_normal_vertices: vec![words(&[4])],
            ..base
        });
        assert!(past.is_err_and(|why| why.contains("names no vertex")));
    }

    #[test]
    fn any_leading_share_of_a_strand_mesh_is_an_even_choice_of_its_strands() {
        // 64 locks of 32 strands (one segment, two triangles each), every strand of a lock at its
        // lock's one value but for a hair's breadth: each strand's triangles stay together, none
        // is lost, and the first eighth (the shadow pass's, ADR-813) takes of nearly every lock,
        // where in the values' order it was eight whole locks
        let bytes = |values: &[f32]| {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        let (locks, each) = (64u32, 32u32);
        let strands = locks * each;
        let mut positions = Vec::new();
        let mut strand = Vec::new();
        for index in 0..strands {
            let x = index as f32;
            positions.extend([x, 0.0, 0.0, x, 0.0, 0.0, x, 1.0, 0.0, x, 1.0, 0.0]);
            let value = ((index / each) as f32 + (index % each) as f32 * 0.01) / locks as f32;
            strand.extend([value; 4]);
        }
        let indices: Vec<u8> = (0..strands)
            .flat_map(|strand| {
                let at = strand * 4;
                [at, at + 1, at + 2, at + 1, at + 3, at + 2]
            })
            .flat_map(|index| (index as u16).to_le_bytes())
            .collect();
        let mesh = Mesh::from_parts(MeshParts {
            positions: bytes(&positions),
            normals: bytes(&[0.0, 1.0, 0.0].repeat(4 * strands as usize)),
            strand: bytes(&strand),
            indices,
            ..MeshParts::default()
        })
        .expect("locks of strands");
        let order: Vec<u32> = mesh
            .indices
            .as_chunks::<6>()
            .0
            .iter()
            .map(|pair| {
                assert_eq!(pair[0] / 4, pair[3] / 4, "a strand's triangles together");
                pair[0] / 4
            })
            .collect();
        let mut all = order.clone();
        all.sort_unstable();
        assert_eq!(all, (0..strands).collect::<Vec<_>>());
        let reached: std::collections::BTreeSet<u32> = order[..strands as usize / 8]
            .iter()
            .map(|strand| strand / each)
            .collect();
        assert!(
            reached.len() > 55,
            "an eighth reaches {} of 64 locks",
            reached.len()
        );
    }

    /// A grid of `counts` probes a metre apart from the origin, probe `i`'s every coefficient
    /// `light(i)` grey (L00 only when `l00_only`).
    fn probe_grid(counts: [u32; 3], light: impl Fn(usize) -> f32, l00_only: bool) -> Probes {
        let total = counts.iter().product::<u32>() as usize;
        let sh: Vec<f32> = (0..total)
            .flat_map(|index| {
                let value = light(index);
                (0..9).flat_map(move |coefficient| {
                    let kept = if coefficient == 0 || !l00_only {
                        value
                    } else {
                        0.0
                    };
                    [kept; 3]
                })
            })
            .collect();
        Probes {
            origin: [0.0; 3],
            spacing: [1.0; 3],
            counts,
            sh: Arc::from(sh),
            next: None,
            mix: 0.0,
            bias: 0.1,
            reach: Probes::default_reach([0.0; 3], [1.0; 3], counts),
            relight: None,
            moments: None,
        }
    }

    /// `count` ways spread evenly over the sphere (a Fibonacci spiral).
    fn sphere_ways(count: usize) -> Vec<[f32; 3]> {
        (0..count)
            .map(|index| {
                let y = 1.0 - 2.0 * (index as f32 + 0.5) / count as f32;
                let ring = (1.0 - y * y).max(0.0).sqrt();
                let turn = index as f32 * std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
                [ring * turn.cos(), y, ring * turn.sin()]
            })
            .collect()
    }

    #[test]
    fn the_octahedral_square_and_its_ways_are_each_others_inverse() {
        // ADR-950: every way folds onto the square and back to itself, the poles and the lower
        // hemisphere's corners too, and each texel's centre is a way of its own
        for way in sphere_ways(200).into_iter().chain([
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        ]) {
            let back = octahedral_direction(octahedral_square(way));
            assert!(
                (0..3).all(|axis| (back[axis] - way[axis]).abs() < 1e-4),
                "{way:?} came back {back:?}"
            );
        }
        let (texels, shares) = probe_moment_taps([0.3, -0.8, 0.2]);
        assert!((shares.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(
            texels
                .iter()
                .all(|texel| *texel < PROBE_MOMENT_SIDE * PROBE_MOMENT_SIDE)
        );
    }

    #[test]
    fn a_probe_sees_what_its_rays_reach_and_not_past_it() {
        // ADR-950: a probe half a metre under a ceiling (rays up meet it at 0.5 / y, the others
        // nothing, held to 2.6 m). A point beside it or below it, closer than its rays travel,
        // takes it whole; a point just over the ceiling takes the least (`PROBE_LEAST_VISIBLE`);
        // a probe whose rays are all below 0 stands inside a solid and counts for nothing
        let ways = sphere_ways(256);
        let farthest = 2.6;
        let distances: Vec<f32> = ways
            .iter()
            .map(|way| if way[1] > 0.0 { 0.5 / way[1] } else { farthest })
            .chain(ways.iter().map(|_| -1.0))
            .collect();
        let moments = probe_moments(&ways, &distances, farthest);
        assert_eq!(moments.len(), 2 * PROBE_MOMENT_FLOATS);
        let (free, inside) = moments.split_at(PROBE_MOMENT_FLOATS);
        assert_eq!(probe_visibility(free, [0.0, -0.8, 0.0]), 1.0);
        assert_eq!(probe_visibility(free, [0.8, 0.0, 0.0]), 1.0);
        assert_eq!(probe_visibility(free, [0.0, 0.3, 0.0]), 1.0);
        let over = probe_visibility(free, [0.0, 0.6, 0.0]);
        assert!(
            over <= PROBE_LEAST_VISIBLE + 1e-3,
            "over the ceiling {over}"
        );
        assert!(inside.iter().all(|value| *value == -1.0));
        assert_eq!(probe_visibility(inside, [0.0, -0.8, 0.0]), 0.0);
    }

    #[test]
    fn probes_with_moments_light_a_thin_walls_dark_side_by_its_own_probe() {
        // ADR-950: ADR-861's thin wall, a bright probe (8) under it and a dim one (1) over it,
        // half a metre each. By distance and facing alone the top takes (8 × 0.08 + 0.72) / 0.8 =
        // 1.7; with moments the bright probe barely counts there, under 1.1 times the dim one's
        // own light, and the wall's underside still takes the bright one's nearly whole
        let ways = sphere_ways(256);
        let farthest = 2.6;
        let below: Vec<f32> = ways
            .iter()
            .map(|way| if way[1] > 0.0 { 0.5 / way[1] } else { farthest })
            .collect();
        let above: Vec<f32> = ways
            .iter()
            .map(|way| {
                if way[1] < 0.0 {
                    -0.5 / way[1]
                } else {
                    farthest
                }
            })
            .collect();
        let mut probes = probe_grid([1, 2, 1], |index| [8.0, 1.0][index], true);
        probes.origin = [0.0, -0.5, 0.0];
        probes.reach = [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0];
        let unseen = probe_coefficients(&probes, [0.0; 3], [0.0, 1.0, 0.0]).expect("inside")[0][0];
        assert!((unseen - 1.7).abs() < 1e-4, "{unseen}");
        probes.moments = Some(Arc::from(probe_moments(
            &ways,
            &[below, above].concat(),
            farthest,
        )));
        let top = probe_coefficients(&probes, [0.0; 3], [0.0, 1.0, 0.0]).expect("inside")[0][0];
        let underside =
            probe_coefficients(&probes, [0.0; 3], [0.0, -1.0, 0.0]).expect("inside")[0][0];
        assert!(top < 1.1, "the top {top}");
        assert!(underside > 7.5, "the underside {underside}");
    }

    #[test]
    fn probe_coefficients_at_a_node_are_that_nodes() {
        // ADR-861: a point at a probe (after its bias) takes that probe's light alone, whatever
        // the others hold
        let probes = probe_grid([2, 2, 2], |index| index as f32 + 1.0, false);
        for index in 0..8usize {
            let node = [index & 1, (index >> 1) & 1, (index >> 2) & 1].map(|bit| bit as f32);
            // (moved back by the bias along +y, so the biased point is the node)
            let world = [node[0], node[1] - 0.1, node[2]];
            let got = probe_coefficients(&probes, world, [0.0, 1.0, 0.0]).expect("inside");
            for coefficient in got {
                for channel in coefficient {
                    assert!(
                        (channel - (index as f32 + 1.0)).abs() < 1e-5,
                        "{index}: {got:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn between_two_nodes_they_mix_linearly() {
        // ADR-861: along x between a probe of 1 and one of 3, a surface facing up (square to the
        // axis, so both probes face it alike) takes 1 + 2t; the back-face weight leaves it so
        let probes = probe_grid([2, 1, 1], |index| [1.0, 3.0][index], true);
        for step in 0..=10 {
            let along = step as f32 / 10.0;
            let got =
                probe_coefficients(&probes, [along, -0.1, 0.0], [0.0, 1.0, 0.0]).expect("inside");
            assert!(
                (got[0][0] - (1.0 + 2.0 * along)).abs() < 1e-5,
                "{along}: {got:?}"
            );
            assert_eq!(got[1], [0.0; 3]);
        }
    }

    #[test]
    fn a_probe_behind_a_surface_counts_a_fifth_of_one_before_it() {
        // ADR-861, DDGI's back-face weight: a surface at x 0.5 facing +x between a bright probe
        // behind it (x 0, light 10) and a dark one before it (x 1, light 0). Trilinear alone
        // would mix them evenly (5); the biased point (x 0.6) gives the one behind 0.4 × 0.2 and
        // the one before 0.6 × 1.2, so the light is 10 × 0.08 / 0.8 = 1
        let probes = probe_grid([2, 1, 1], |index| [10.0, 0.0][index], true);
        let got = probe_coefficients(&probes, [0.5, 0.0, 0.0], [1.0, 0.0, 0.0]).expect("inside");
        assert!((got[0][0] - 1.0).abs() < 1e-4, "{got:?}");
        // facing the bright one, it takes most of it: 10 × 0.6 × 1.2 / (0.6 × 1.2 + 0.4 × 0.2)
        let toward =
            probe_coefficients(&probes, [0.5, 0.0, 0.0], [-1.0, 0.0, 0.0]).expect("inside");
        assert!((toward[0][0] - 9.0).abs() < 1e-4, "{toward:?}");
    }

    #[test]
    fn outside_the_probes_reach_the_scenes_ambient_lights() {
        // ADR-861: past the reach (here the nodes' box grown by half a metre) no probe counts
        let probes = probe_grid([2, 1, 1], |_| 1.0, true);
        assert!(probe_coefficients(&probes, [1.45, 0.0, 0.0], [0.0, 1.0, 0.0]).is_some());
        assert!(probe_coefficients(&probes, [1.55, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());
        assert!(probe_coefficients(&probes, [0.5, 0.45, 0.0], [0.0, 1.0, 0.0]).is_none());
    }

    #[test]
    fn each_uv_island_spans_its_own_surface_a_unit_of_uv() {
        // ADR-865: two unit squares of surface, one laid on a quarter of the UV square (half a
        // unit a side: a unit of UV spans two of surface), the other on a sixteenth (a quarter a
        // side: four); a third square sharing the first's edge, its positions and UVs, joins its
        // island; a vertex no triangle uses spans nothing
        let square = |x: f32, uv: [f32; 2], size: f32| {
            [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]
                .map(|[a, b]| ([x + a, 0.0, b], [uv[0] + a * size, uv[1] + b * size]))
        };
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::new();
        for corners in [
            square(0.0, [0.0, 0.0], 0.5),
            square(5.0, [0.6, 0.6], 0.25),
            square(1.0, [0.5, 0.0], 0.5),
        ] {
            let first = positions.len() as u32;
            for (position, uv) in corners {
                positions.push(position);
                uvs.push(uv);
            }
            indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
        }
        positions.push([9.0, 9.0, 9.0]);
        uvs.push([0.9, 0.9]);
        let spans = uv_spans(&positions, &uvs, &indices);
        let near = |value: f32, wanted: f32| (value - wanted).abs() < 1e-4;
        assert!(spans[0..4].iter().all(|&span| near(span, 2.0)), "{spans:?}");
        assert!(spans[4..8].iter().all(|&span| near(span, 4.0)), "{spans:?}");
        assert!(
            spans[8..12].iter().all(|&span| near(span, 2.0)),
            "{spans:?}"
        );
        assert_eq!(spans[12], 0.0);
        // the colours' spreads under skin: the profile's, red widest (ADR-863)
        let [red, green, blue] = skin_spread_mm();
        assert!(
            (red - 1.176).abs() < 1e-3
                && (green - 0.261).abs() < 1e-3
                && (blue - 0.157).abs() < 1e-3
        );
    }

    #[test]
    fn a_colour_textures_mips_average_its_light_not_its_bytes() {
        // ADR-868: black and white texels side by side, seen small, are half the light: sRGB 188,
        // not the byte average 128 a smooth texture's mips keep (the darker grey a freckled skin
        // turned at a distance); alpha and a uniform colour come through unchanged
        let rgba = [0u8, 0, 0, 255, 255, 255, 255, 255].repeat(2);
        let smooth = mip_chain(&rgba, 2, 2, None);
        let colour = colour_mip_chain(&rgba, 2, 2);
        assert_eq!(smooth[0].rgba[0], 128);
        assert_eq!(colour[0].rgba[0..4], [188, 188, 188, 255]);
        let flat = [90u8, 140, 200, 255].repeat(4);
        assert_eq!(
            colour_mip_chain(&flat, 2, 2)[0].rgba,
            vec![90, 140, 200, 255]
        );
    }
}
