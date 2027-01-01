//! `nest update-brood --dir` where nothing can be installed: said before the download, in one
//! line. (It downloaded the release first and then left a trace.)

use std::fs;
use std::process::Command;

#[test]
fn a_directory_that_cannot_be_installed_to_is_refused_before_the_download() {
    let taken = std::env::temp_dir().join(format!("nest-update-{}", std::process::id()));
    fs::write(&taken, "a file, not a directory").expect("write the file");
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args(["update-brood", "--version", "v0.60.0", "--dir"])
        .arg(&taken)
        .output()
        .expect("run nest");
    let _ = fs::remove_file(&taken);
    let (shown, err) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(out.status.code(), Some(1), "{shown}{err}");
    assert!(
        err.contains("update-brood: cannot install to "),
        "{shown}{err}"
    );
    assert!(!shown.contains("downloading"), "{shown}{err}");
    assert!(!err.contains("    at "), "{err}");
}
