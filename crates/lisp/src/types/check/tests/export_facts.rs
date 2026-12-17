//! What a file's stamp says of a module it `:use`s: which of the names the file looks up are
//! exported (`deps::ModuleExports`), and nothing of the others.

use super::super::deps;
use crate::core::value::intern;

#[test]
fn an_export_moves_the_stamp_of_a_file_that_only_looked_its_name_up() {
    let mut interp = crate::Interp::new();
    interp
        .eval_str("(def stamplib/kept (fn (value) value))")
        .expect("a first export");
    deps::begin_record(&interp.heap);
    deps::obs_module_exports(&interp.heap, "stamplib/");
    // The resolver asked the import table and nothing else asked of the name at all.
    assert_eq!(interp.heap.import_of(intern("asked-for")), None);
    let keys = deps::take_dep_keys(&mut interp.heap);
    let root = interp.heap.root(keys);
    let mut stamp = |define: &str| {
        interp.eval_str(define).expect("define");
        let keys = interp.heap.read_root(root);
        deps::fingerprint(&interp.heap, keys)
    };
    let before = stamp("nil");
    assert_eq!(
        before,
        stamp("(def stamplib/never-asked (fn (value) value))"),
        "an export the file never names"
    );
    assert_ne!(
        before,
        stamp("(def stamplib/asked-for (fn (value) value))"),
        "the export it asked for"
    );
}
