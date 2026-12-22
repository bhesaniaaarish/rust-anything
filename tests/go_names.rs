//! A Go function whose name is not ASCII (`É`) gives a crate that builds, and the generated Go
//! wrapper reaches the port, through the typed call and through the binary wire.

mod common;

use rust_anything::{bridge, harness};

const SOURCE: &str = "package n

func É(x int) int { return x + 1 }

func Größe(xs []int) []int { return append([]int{len(xs)}, xs...) }

func Ünion(m map[string][]int, ñ string) (int, string) { return len(m), ñ }

func Plain(s string) string { return s }

func AñB(x int) int { return x }

func Au00f1_B(x int) int { return -x }
";

const PORT: &str = "#![forbid(unsafe_code)]

pub fn é(x: i64) -> Result<i64, String> {
    Ok(x.wrapping_add(1))
}

pub fn größe(xs: Vec<i64>) -> Result<Vec<i64>, String> {
    let mut out = vec![xs.len() as i64];
    out.extend(xs);
    Ok(out)
}

pub fn ünion(m: serde_json::Value, ñ: String) -> Result<serde_json::Value, String> {
    let len = m.as_object().map_or(0, |m| m.len());
    Ok(serde_json::json!([len, ñ]))
}

pub fn plain(s: String) -> Result<String, String> {
    Ok(s)
}

pub fn añ_b(x: i64) -> Result<i64, String> {
    Ok(x)
}

pub fn au00f1_b(x: i64) -> Result<i64, String> {
    Ok(x.wrapping_neg())
}
";

#[test]
fn go_functions_whose_names_are_not_ascii_are_bridged() {
    if !common::have("go") {
        return;
    }
    let root = std::env::temp_dir().join(format!("rust-anything-go-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("n")).unwrap();
    std::fs::write(root.join("go.mod"), "module example.com/n\n\ngo 1.21\n").unwrap();
    std::fs::write(root.join("n/n.go"), SOURCE).unwrap();
    let out = root.join("port");
    bridge::bridge(&bridge::Options {
        root: &root,
        unit: "n/",
        kind: None,
        out: Some(out.clone()),
        name: Some("go-names-rs".into()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    std::fs::write(out.join("src/port.rs"), PORT).unwrap();
    let recorded = harness::record(&harness::RecordOptions {
        crate_dir: &out,
        count: 10,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    harness::build(&out).unwrap();
    let diff = || {
        harness::diff(&harness::DiffOptions {
            crate_dir: &out,
            module: None,
            ignore_key_order: false,
            float_tolerance: None,
            node_args: &[],
        })
        .unwrap()
    };
    let right = diff();
    assert_eq!(right.passed, right.total, "{right:?}");
    assert_eq!(right.total, recorded.cases);
    // The calls reach the port: a wrong answer from it is seen.
    std::fs::write(
        out.join("src/port.rs"),
        PORT.replace("wrapping_add(1)", "wrapping_add(2)"),
    )
    .unwrap();
    harness::build(&out).unwrap();
    assert!(diff().failed > 0);
    let _ = std::fs::remove_dir_all(&root);
}
