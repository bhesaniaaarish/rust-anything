//! A C function named `self` is exported by a Rust function of another name: the crate builds,
//! and a C caller linked against it calls `self` and gets the port's answer. The link flags and the
//! `.a` library are those of a Unix toolchain (MSVC writes a `.lib`), so the whole suite is Unix
//! only, imports included.
#![cfg(unix)]

mod common;

use std::process::Command;

use rust_anything::bridge;

#[test]
fn a_c_caller_links_against_a_port_of_a_function_named_self() {
    if !common::have("cc") || !common::have("cargo") {
        return;
    }
    let repo = std::env::temp_dir().join(format!("rust-anything-c-self-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/m.c"), "int self(int v) { return v + 1; }\n").unwrap();
    let dir = bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "src/m.c",
        kind: None,
        out: None,
        name: Some("c-self-rs".into()),
        force: true,
        keep: Vec::new(),
        lang: Some(rust_anything::lang::Lang::C),
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap()
    .crate_dir;
    let port = std::fs::read_to_string(dir.join("src/port.rs")).unwrap();
    assert!(port.contains("pub fn self_("), "{port}");
    let head = port.split("\n/// Port of").next().unwrap();
    std::fs::write(
        dir.join("src/port.rs"),
        format!("{head}\npub fn self_(v: i32) -> i32 {{\n    v + 41\n}}\n"),
    )
    .unwrap();
    let target = dir.join("target");
    let built = Command::new("cargo")
        .args(["build", "--release", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target)
        // A target triple would put the library under `target/<triple>/release`.
        .env_remove("CARGO_BUILD_TARGET")
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let lib = std::fs::read_dir(target.join("release"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "a"))
        .expect("a static library");
    std::fs::write(
        repo.join("main.c"),
        "int self(int v);\nint main(void) { return self(1) == 42 ? 0 : 1; }\n",
    )
    .unwrap();
    let exe = repo.join("main");
    let linked = Command::new("cc")
        .arg(repo.join("main.c"))
        .arg(&lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        linked.status.success(),
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let ran = Command::new(&exe).status().unwrap();
    std::fs::remove_dir_all(&repo).unwrap();
    assert!(ran.success(), "self(1) did not reach the port: {ran:?}");
}
