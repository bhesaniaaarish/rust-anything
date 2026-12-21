//! An argument that is not valid UTF-8 reaches the argument parser instead of panicking before it.

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_an_error_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;

    let dir = std::env::temp_dir().join(format!("ra-non-utf8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bad = std::ffi::OsStr::from_bytes(b"proj\xff");
    for extra in [&[][..], &["--json"][..]] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_rust-anything"))
            .current_dir(&dir)
            .arg("analyze")
            .arg(bad)
            .args(extra)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(output.status.code(), Some(101), "panicked: {stderr}");
        assert!(!stderr.contains("panicked"), "{stderr}");
        assert!(!output.status.success(), "the folder does not exist");
    }
    // `record` reads its folder as text (`absolute` takes a `&str`), so the parser refuses it. A
    // path flag such as `--inputs` is kept as bytes; `tests/recording.rs` covers that one.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_rust-anything"))
        .current_dir(&dir)
        .arg("record")
        .arg(bad)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(stderr.contains("invalid UTF-8"), "{stderr}");
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    std::fs::remove_dir_all(&dir).unwrap();
}
