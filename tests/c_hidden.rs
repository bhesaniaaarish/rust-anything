//! A C function the compiled library does not export has no answer to record. One marked hidden
//! where the scan can see it stays in C; one hidden another way (`#pragma GCC visibility`) stops
//! `record`, which used to save the driver's failed lookup as the function's own error.
#![cfg(unix)]

mod common;

use rust_anything::{bridge, harness};

#[test]
fn a_hidden_c_function_is_not_recorded_as_one_that_fails() {
    if !common::have("cc") || !common::have("python3") {
        return;
    }
    let repo = std::env::temp_dir().join(format!("rust-anything-c-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/m.c"),
        "__attribute__((visibility(\"hidden\"))) int marked(int x) { return x; }\n\
         #pragma GCC visibility push(hidden)\n\
         int by_pragma(int x) { return x; }\n\
         #pragma GCC visibility pop\n\
         int plain(int x) { return x; }\n",
    )
    .unwrap();
    let bridged = |keep: &[&str]| {
        bridge::bridge(&bridge::Options {
            root: &repo,
            unit: "src/m.c",
            kind: None,
            out: Some(repo.join(format!("port-{}", keep.len()))),
            name: Some(format!("c-hidden-{}-rs", keep.len())),
            force: false,
            keep: keep.iter().map(|k| (*k).to_string()).collect(),
            lang: Some(rust_anything::lang::Lang::C),
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: Default::default(),
        })
        .unwrap()
        .crate_dir
    };
    let record = |dir: &std::path::Path| {
        harness::record(&harness::RecordOptions {
            crate_dir: dir,
            count: 5,
            inputs: None,
            module: None,
            resolve_from: None,
            node_args: &[],
            sandbox: false,
        })
    };
    let dir = bridged(&[]);
    let port = std::fs::read_to_string(dir.join("src/port.rs")).unwrap();
    assert!(!port.contains("fn marked("), "{port}");
    let refused = format!("{:#}", record(&dir).err().expect("no answer to record"));
    assert!(refused.contains("does not export `by_pragma`"), "{refused}");
    assert!(!dir.join("cases.jsonl").exists());

    let dir = bridged(&["by_pragma"]);
    record(&dir).unwrap();
    let cases = std::fs::read_to_string(dir.join("cases.jsonl")).unwrap();
    assert!(cases.contains("\"fn\":\"plain\"") || cases.contains("\"fn\": \"plain\""));
    assert!(!cases.contains("\"error\""), "{cases}");
    let _ = std::fs::remove_dir_all(&repo);
}
