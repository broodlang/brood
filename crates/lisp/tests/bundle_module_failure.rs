//! A module that raises while it loads leaves the package being loaded as it was: the program
//! that caught the error goes on loading its own modules under its own name (ADR-070).
//! In a file of its own because a bundle is mounted for the whole process.

use brood::Interp;

#[test]
fn a_bundled_module_that_raises_leaves_the_package_as_it_was() {
    let archive = brood::bundle::serialize(
        "(project app)",
        &[(
            "boom".to_string(),
            "(defmodule boom)\n(error \"half way\")\n".to_string(),
        )],
        None,
    );
    // (a release file with no executable in front of its archive)
    let release = std::env::temp_dir().join(format!("brood-boom-{}", std::process::id()));
    brood::bundle::write_release(&[], &archive, &release).expect("the bundle is written");
    let bytes = std::fs::read(&release).expect("and read");
    std::fs::remove_file(&release).expect("and removed");
    brood::bundle::mount_bytes(&bytes).expect("the bundle mounts");
    let mut interp = Interp::new();
    let seen = interp
        .eval_str(
            "(do (%set-package-context 'host '(first-of-host second-of-host))
                 (let (raised (try (do (require-one 'boom) \"nothing\")
                                (catch problem (error-message problem)))
                       now (%set-package-context nil nil))
                   (str raised \" \" (first now) \" \" (count (second now)))))",
        )
        .expect("the error is caught");
    assert_eq!(interp.print(seen), "\"half way host 2\"");
}
