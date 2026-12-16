//! The `[:gpu …]` op through `%gui-draw`'s parse (ADR-984).

use super::*;
use crate::host::gui::Op;
use crate::host::gui::gpu_program::{Bound, Buffer, Format, Pass, Texture, program};

const SOURCE: &str = "
@group(0) @binding(0) var<uniform> tint: vec4<f32>;
struct Many {
    counts: vec2<u32>,
    share: f32,
    turn: mat3x3<f32>,
    far_planes: array<vec4<f32>, 2>,
    offset: i32,
};
@group(0) @binding(0) var<uniform> many: Many;
@vertex fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((index << 1u) & 2u) * 2.0 - 1.0, f32(index & 2u) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_tint() -> @location(0) vec4<f32> { return tint; }
@fragment fn fs_many() -> @location(0) vec4<f32> {
    return vec4<f32>(many.share, many.turn[0][0], many.far_planes[0].x, f32(many.offset) + f32(many.counts.x));
}
";

/// `[:gpu 1 2 30 40 {…}]` with `more` in its work, read: the op, or the error.
fn read(more: &str) -> Result<Op, String> {
    let mut heap = Heap::new();
    let id = program(SOURCE).expect("a good program");
    let source = format!("[:gpu 1 2 30 40 {{:program {id} {more}}}]");
    let op = crate::syntax::reader::read_one(&mut heap, &source).expect("reads");
    let tags = GuiOpTags::new();
    let mut ops = parse_gui_ops(
        &heap,
        tagged_ops(&heap, vec![op]),
        &tags,
        &mut super::fragments::FragmentPass::empty(),
    );
    tags.refused("%gui-draw")
        .map_err(|error| error.to_string())?;
    Ok(ops.pop().expect("one op and no refusal"))
}

#[test]
fn a_work_is_read_whole() {
    let passes = r#":passes [{:draw ["vs_full" "fs_tint"] :to 1 :clear [0 0 0 1] :bind {:tint [:buffer 0]}}]"#;
    let mut heap = Heap::new();
    let id = program(SOURCE).expect("a good program");
    let source = format!(
        "[:gpu 1 2 30 40 {{:program {id} :textures [[8 8 :rgba16f] [4 2 :rgba8 :kept]] :show 1 {passes}}}]"
    );
    let op = crate::syntax::reader::read_one(&mut heap, &source).expect("reads");
    // (bytes have no literal: put in by hand)
    let Value::Vector(parts) = op else {
        panic!("a vector")
    };
    let mut parts = heap.vector(parts).to_vec();
    let bytes = heap.alloc_bytes(crate::core::blob::SharedBlob::new(&[7u8; 16]));
    let buffers = heap.alloc_vector(vec![bytes]);
    let Value::Map(work) = parts[5] else {
        panic!("a map")
    };
    let mut pairs = heap.map_entries(work);
    pairs.push((value::kw("buffers"), buffers));
    parts[5] = heap.map_from_pairs(pairs);
    let op = heap.alloc_vector(parts);
    let tags = GuiOpTags::new();
    let ops = parse_gui_ops(
        &heap,
        tagged_ops(&heap, vec![op]),
        &tags,
        &mut super::fragments::FragmentPass::empty(),
    );
    tags.refused("%gui-draw").expect("a good work");
    let [Op::Gpu { x, y, w, h, work }] = ops.as_slice() else {
        panic!("one gpu op")
    };
    assert_eq!((*x, *y, *w, *h), (1.0, 2.0, 30.0, 40.0));
    assert_eq!(
        work.textures,
        [
            Texture {
                width: 8,
                height: 8,
                format: Format::Rgba16Float,
                kept: false
            },
            Texture {
                width: 4,
                height: 2,
                format: Format::Rgba8,
                kept: true
            }
        ]
    );
    assert_eq!((work.show, work.buffers[0].size()), (1, 16));
    assert_eq!(
        work.passes,
        [Pass::Draw {
            vertex: "vs_full".into(),
            fragment: "fs_tint".into(),
            to: 1,
            clear: Some([0.0, 0.0, 0.0, 1.0]),
            vertices: 3,
            instances: 1,
            bind: [(0, Bound::Buffer(0))].into_iter().collect(),
        }]
    );
    assert!(
        crate::host::gui::holds_scene(&ops),
        "the GPU painter's alone"
    );
}

#[test]
fn a_malformed_work_refuses_the_frame_saying_what_it_should_be() {
    let textures = ":textures [[8 8 :rgba8]]";
    let draw =
        |more: &str| format!(r#"{textures} :passes [{{:draw ["vs_full" "fs_tint"] {more}}}]"#);
    for (more, why) in [
        (":program 0".to_string(), "what gui/program returned"),
        (":pictures []".into(), "a work has no :pictures"),
        (":textures [[8 8 :rgb]]".into(), "one of :rgba8 :rgba16f"),
        (":textures [[0 8 :rgba8]]".into(), "each side is 1 to"),
        (String::new(), ":show is texture 0, and there are 0"),
        (
            format!("{textures} :buffers [3]"),
            "a buffer is bytes, or [size :kept]",
        ),
        (format!("{textures} :buffers [[16]]"), "[size :kept]"),
        (
            format!("{textures} :buffers [[6 :kept]]"),
            "whole 4-byte words",
        ),
        (
            ":textures [[8 8 :rgba8 :held]]".into(),
            "[width height format :kept]",
        ),
        (
            draw(""),
            "pass 0: nothing is bound at 0, which takes a buffer",
        ),
        (
            draw(":bind {:tint :rough}"),
            ":tint: wants 4 numbers, not :rough",
        ),
        (
            draw(":bind {:tint [:buffer 0]}"),
            "buffer 0, and there are 0",
        ),
        (
            draw(":bind {:tone [0 0 0 1]}"),
            "has no :tone; it has :many :tint",
        ),
        (
            draw(":bind {:tint [0 0 1]}"),
            "wants 4 numbers, not [0 0 1]",
        ),
        (
            draw(":bind {:many :smooth :tint [0 0 0 1]}"),
            "has the same @binding(0)",
        ),
        (draw(":blend true"), "a draw pass has no :blend"),
        (
            format!(r#"{textures} :passes [{{:compute "fs_tint" :groups [1 1 1]}}]"#),
            "is a fragment entry point",
        ),
        (
            format!(r#"{textures} :passes [{{:compute "fs_tint" :groups [1]}}]"#),
            ":groups is [x y z]",
        ),
    ] {
        let error = match read(&more) {
            Ok(_) => panic!("{more} was taken"),
            Err(error) => error,
        };
        assert!(
            error.contains("a [:gpu …] op") && error.contains(why),
            "{more}: {error}"
        );
    }
}

/// The bytes of the one buffer the uniforms stated by `binds` (a pass each) are packed in.
fn stated(binds: &[&str]) -> Result<Vec<u8>, String> {
    let passes: Vec<String> = binds
        .iter()
        .map(|bind| format!(r#"{{:draw ["vs_full" "fs_many"] :bind {{:many {bind}}}}}"#))
        .collect();
    let Op::Gpu { work, .. } = read(&format!(
        ":textures [[8 8 :rgba8]] :passes [{}]",
        passes.join(" ")
    ))?
    else {
        panic!("a gpu op")
    };
    assert_eq!(work.buffers.len(), 1, "one value is kept once");
    match &work.buffers[0] {
        Buffer::Stated(bytes) => Ok(bytes.to_vec()),
        Buffer::Kept(_) => panic!("a stated one"),
    }
}

const MANY: &str = "{:counts [7 4294967295] :share 1/2 :turn [1 2 3 4 5 6 7 8 9] \
                    :far-planes [[1 0 0 0] [0 0 0 -2.5]] :offset -3}";

#[test]
fn a_uniform_is_stated_as_a_map_and_packed_as_the_shader_lays_it_out() {
    let bytes = stated(&[MANY, MANY]).expect("every member, each of its kind");
    let word = |at: usize| <[u8; 4]>::try_from(&bytes[at..at + 4]).expect("four bytes");
    let float = |at: usize| f32::from_le_bytes(word(at));
    assert_eq!(u32::from_le_bytes(word(0)), 7);
    assert_eq!(u32::from_le_bytes(word(4)), u32::MAX);
    assert_eq!(float(8), 0.5);
    // the matrix from 16, a column each 16 bytes
    assert_eq!(
        [float(16), float(24), float(32), float(56)],
        [1.0, 3.0, 4.0, 9.0]
    );
    // the planes from 64, the offset after them
    assert_eq!([float(64), float(92)], [1.0, -2.5]);
    assert_eq!(i32::from_le_bytes(word(96)), -3);
    assert_eq!(bytes.len(), 112);
}

#[test]
fn a_uniforms_wrong_member_is_named() {
    for (from, to, why) in [
        (
            ":share 1/2",
            ":shade 1/2",
            "has no :shade; it takes :counts :share",
        ),
        (":share 1/2 ", "", ":share is missing"),
        (
            ":share 1/2",
            ":share \"half\"",
            ":share wants a number, not",
        ),
        (
            "[7 4294967295]",
            "[7 -1]",
            ":counts wants a whole number from 0",
        ),
        (
            ":offset -3",
            ":offset 0.5",
            ":offset wants a whole number, not 0.5",
        ),
        ("8 9]", "8]", ":turn wants 9 numbers, column by column"),
        (
            "[0 0 0 -2.5]",
            "[0 0]",
            ":far-planes item 1: wants 4 numbers",
        ),
    ] {
        let error = stated(&[&MANY.replace(from, to)]).expect_err(to);
        assert!(error.contains(why), "{to}: {error}");
    }
}
