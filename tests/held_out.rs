//! `gate`'s held-out check: inputs the recording does not hold, run through the original and the
//! port. A port that matches every recorded case but not the function must fail; a correct one
//! must pass. Builds real napi ports, so these need `node` and cargo.

mod common;

use std::path::{Path, PathBuf};

use rust_anything::bridge::{self, Kind};
use rust_anything::enable;
use rust_anything::fuzz::{self, HeldOutOptions};
use rust_anything::gate::{self, Check, GateOptions};
use rust_anything::harness::{self, RecordOptions};

const SOURCE: &str =
    "export function sum3(a: number, b: number, c: number): number {\n  return a + b + c\n}\n";

/// Correct: it is what the original computes.
const CORRECT: &str = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                       Ok(a + b + c)\n}\n";

/// Matches the two recorded cases (and every other with an argument that is not above 1) and
/// differs when all three are above 1.
const APPROXIMATE: &str = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                           if a > 1.0 && b > 1.0 && c > 1.0 {\n        Ok(a + b)\n    } else {\n        \
                           Ok(a + b + c)\n    }\n}\n";

/// A TS repository with one file, bridged with napi into `<repo>/rust/unit`, recorded with two
/// cases per function and built.
fn recorded(name: &str, port: &str) -> (PathBuf, PathBuf) {
    recorded_from(name, SOURCE, port, 2)
}

fn recorded_from(name: &str, source: &str, port: &str, count: usize) -> (PathBuf, PathBuf) {
    let repo = std::env::temp_dir().join(format!("rust-anything-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("package.json"),
        format!(r#"{{ "name": "{name}", "private": true, "type": "module" }}"#),
    )
    .unwrap();
    std::fs::write(repo.join("src/calc.ts"), source).unwrap();
    let dir = repo.join("rust/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "src/calc.ts",
        kind: Some(Kind::Napi),
        out: Some(dir.clone()),
        name: Some(format!("{name}-rs")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&dir).unwrap();
    harness::record(&RecordOptions {
        crate_dir: &dir,
        count,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    harness::build(&dir).unwrap();
    (repo, dir)
}

/// A Python repository with one file, bridged with PyO3 into `<repo>/rust/unit`, with a port, its
/// recording and a build. Needs `python3` and cargo.
fn recorded_py(name: &str, source: &str, port: &str, count: usize) -> (PathBuf, PathBuf) {
    let repo = std::env::temp_dir().join(format!("rust-anything-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("pyproject.toml"),
        format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
    )
    .unwrap();
    std::fs::write(repo.join("calc.py"), source).unwrap();
    let dir = repo.join("rust/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "calc.py",
        kind: Some(Kind::Pyo3),
        out: Some(dir.clone()),
        name: Some(format!("{name}-rs")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&dir).unwrap();
    harness::record(&RecordOptions {
        crate_dir: &dir,
        count,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    harness::build(&dir).unwrap();
    (repo, dir)
}

fn check(checks: &[Check], name: &str) -> Option<(bool, String)> {
    checks
        .iter()
        .find(|c| c.name == name)
        .map(|c| (c.passed, c.detail.clone()))
}

/// A seed whose fresh draw reaches the region where the planted ports differ (all three
/// arguments above 1). A seed from the clock misses it about once in 600 runs (32 of 20,000
/// seeds, measured on the generator), which would fail a test that has nothing wrong.
const SEED: u64 = 7;

fn gate_with(dir: &Path, held_out_cases: usize) -> Vec<Check> {
    gate_seeded(dir, held_out_cases, None)
}

fn gate_seeded(dir: &Path, held_out_cases: usize, held_out_seed: Option<u64>) -> Vec<Check> {
    gate::gate_with(
        dir,
        &[],
        &GateOptions {
            held_out_cases,
            held_out_seed,
            ..GateOptions::default()
        },
    )
    .unwrap()
    .checks
}

#[test]
fn a_port_that_matches_every_recorded_case_but_not_other_inputs_fails_gate() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded("held-out-approx", APPROXIMATE);
    let before = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();

    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (behavior, _) = check(&checks, "behavior").unwrap();
    assert!(behavior, "every recorded case matches: {checks:?}");
    let (held_out, detail) = check(&checks, "held-out").expect("a held-out check");
    assert!(!held_out, "the port differs on other inputs: {detail}");
    assert!(detail.contains(&format!("seed {SEED}")), "{detail}");
    // The shortest failing input is named, with what each side returned, and the seed.
    assert!(detail.contains("shortest: sum3("), "{detail}");
    assert!(
        detail.contains("expected") && detail.contains("got"),
        "{detail}"
    );
    assert!(detail.contains("seed "), "{detail}");
    assert!(detail.contains("s)"), "the time is logged: {detail}");
    assert_eq!(
        std::fs::read_to_string(dir.join(harness::CASES)).unwrap(),
        before,
        "the held-out inputs are not kept in the recording"
    );

    // The same seed draws the same inputs, so a failure replays: the shortest input is the same.
    let first_line = |d: &str| d.lines().next().unwrap_or_default().to_string();
    let again = gate_seeded(&dir, 50, Some(SEED));
    let (_, replayed) = check(&again, "held-out").unwrap();
    assert_eq!(first_line(&replayed), first_line(&detail), "{replayed}");
    let outcome = gate::gate_with(
        &dir,
        &[],
        &GateOptions {
            held_out_seed: Some(SEED),
            ..GateOptions::default()
        },
    )
    .unwrap();
    assert!(!outcome.passed);
    assert!(outcome.failed.contains(&"held-out"), "{:?}", outcome.failed);
    assert!(
        gate::text(&outcome).contains("FAIL  held-out"),
        "{}",
        gate::text(&outcome)
    );
    // The fix line replays the draw with the seed and the cases.
    let held = outcome
        .checks
        .iter()
        .find(|c| c.name == "held-out")
        .unwrap();
    let fix = held.fix.as_deref().unwrap();
    assert!(
        fix.contains(&format!("--held-out-seed {SEED} --held-out-cases 50")),
        "{fix}"
    );

    let manifest = bridge::Manifest::load(&dir).unwrap();
    let refused = enable::guard(&dir, &manifest, false, true).unwrap_err();
    let refused = format!("{refused:#}");
    assert!(
        refused.contains("the last `gate` of this port failed on held-out"),
        "{refused}"
    );
    assert!(
        refused.contains("shortest: sum3(") && refused.contains("`--force`"),
        "{refused}"
    );
    let forced = enable::guard(&dir, &manifest, true, true).unwrap();
    assert!(
        forced
            .iter()
            .any(|n| n.starts_with("FORCED past a failing check: the last `gate`")),
        "{forced:?}"
    );
    assert!(
        !forced.iter().any(|n| n.contains("sum3(")),
        "the audit log keeps no input: {forced:?}"
    );
    let some = enable::guard(&dir, &manifest, false, false).unwrap();
    assert!(
        some.iter()
            .any(|n| n.starts_with("the last `gate` of this port failed on held-out")),
        "{some:?}"
    );
    assert!(!some.iter().any(|n| n.contains("sum3(")), "{some:?}");

    let source = std::fs::read(repo.join("src/calc.ts")).unwrap();
    let gated = common::cli()
        .args(["gate", "--held-out-seed", &SEED.to_string()])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!gated.status.success(), "{gated:?}");
    let out = common::cli().arg("enable").arg(&dir).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        stderr.contains("the last `gate` of this port failed on held-out"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(repo.join("src/calc.ts")).unwrap(), source);

    // Turned off, the same port passes that check, and the verdict says it is off.
    let outcome = gate::gate_with(
        &dir,
        &[],
        &GateOptions {
            held_out_cases: 0,
            ..GateOptions::default()
        },
    )
    .unwrap();
    let (off, detail) = check(&outcome.checks, "held-out").unwrap();
    assert!(off);
    assert!(detail.starts_with("off (--held-out-cases 0)"), "{detail}");
    let text = gate::text(&outcome);
    assert!(text.contains("skip  held-out"), "{text}");
    assert!(text.contains("unknown   new inputs: turned off"), "{text}");
    let held = outcome
        .claims
        .iter()
        .find(|c| c.id() == "held-out")
        .unwrap();
    assert_eq!(held.level(), rust_anything::evidence::Level::Unknown);
    let log = rust_anything::audit::read(&repo).unwrap();
    let last = log.entries.last().unwrap();
    let logged = last.gate.as_ref().unwrap();
    assert!(logged.not_run.iter().any(|n| n == "held-out"), "{last:?}");
    assert_eq!(last.port.as_deref(), Some(outcome.stamp.port.as_str()));
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_held_out_seed_with_the_check_off_is_refused_before_any_check() {
    // Refused before the crate is read: no port, no node needed.
    let dir = std::env::temp_dir().join(format!(
        "rust-anything-held-out-seed-off-{}",
        std::process::id()
    ));
    let err = gate::gate_with(
        &dir,
        &[],
        &GateOptions {
            held_out_cases: 0,
            held_out_seed: Some(5),
            ..GateOptions::default()
        },
    )
    .expect_err("a seed with the check off must be refused");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("--held-out-seed") && msg.contains("--held-out-cases 0"),
        "{msg}"
    );
    assert!(!dir.exists(), "nothing was written for a refused gate");
}

#[test]
fn a_correct_port_passes_the_held_out_check_and_says_what_it_tried() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded("held-out-correct", CORRECT);
    let before = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    for _ in 0..2 {
        let checks = gate_with(&dir, 50);
        let (passed, detail) = check(&checks, "held-out").unwrap_or_else(|| panic!("{checks:?}"));
        assert!(passed, "{detail}");
        assert!(
            detail.contains(" fresh and ") && detail.contains(" perturbed inputs match"),
            "{detail}"
        );
        assert!(!detail.starts_with("0 fresh and 0 perturbed"), "{detail}");
    }
    let manifest = bridge::Manifest::load(&dir).unwrap();
    let notes = enable::guard(&dir, &manifest, false, true).unwrap();
    assert!(!notes.iter().any(|n| n.contains("`gate`")), "{notes:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join(harness::CASES)).unwrap(),
        before
    );
    // The held-out inputs are not left behind in the driver's scratch files either.
    for name in ["record-inputs.json", "record-part.jsonl", "diff.json"] {
        assert!(!dir.join(".rust-anything").join(name).exists(), "{name}");
    }
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_port_that_loops_on_an_unseen_input_fails_the_check_instead_of_hanging_gate() {
    if !common::have("node") {
        return;
    }
    let looping = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                   if a > 1.0 && b > 1.0 && c > 1.0 {\n        loop {}\n    }\n    \
                   Ok(a + b + c)\n}\n";
    let (repo, dir) = recorded("held-out-loop", looping);
    // The limit on the port's run is twelve case timeouts: two minutes by default, 12 s here.
    let out = common::cli()
        .args(["gate", "--json", "--held-out-seed", &SEED.to_string()])
        .arg(&dir)
        .env("RUST_ANYTHING_CASE_TIMEOUT", "1")
        .env_remove("RUST_ANYTHING_COMMAND_TIMEOUT")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    let held_out = result["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "held-out")
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(held_out["passed"], false, "{held_out}");
    let detail = held_out["detail"].as_str().unwrap();
    assert!(detail.contains("was still running after 12s"), "{detail}");
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn new_inputs_the_original_never_answers_are_counted_and_not_called_tried() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded_from(
        "held-out-no-answer",
        "export function twice(n: number): number {\n  while (n === 7 * 11) {}\n  return n * 2\n}\n",
        "pub fn twice(n: f64) -> Result<f64, String> {\n    if n == 77.0 {\n        return Ok(0.0);\n    }\n    Ok(n * 2.0)\n}\n",
        20,
    );
    let before = std::fs::read(dir.join(harness::CASES)).unwrap();
    let out = common::cli()
        .args(["gate", "--json", "--held-out-seed", &SEED.to_string()])
        .arg(&dir)
        .env("RUST_ANYTHING_CASE_TIMEOUT", "1")
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    let held_out = result["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "held-out")
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(held_out["passed"], true, "{held_out}");
    assert_eq!(result["held_out"]["unanswered"], 1, "{result}");
    let why = "the original gave no answer to 1 new input";
    assert!(
        held_out["detail"].as_str().unwrap().contains(why),
        "{held_out}"
    );
    assert!(result["say"].as_str().unwrap().contains(why), "{result}");
    let claim = result["claims"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "held-out-not-compared")
        .unwrap_or_else(|| panic!("{result}"));
    assert_eq!(
        (&claim["outcome"], &claim["level"]),
        (&"not_run".into(), &"unknown".into()),
        "{claim}"
    );
    assert_eq!(std::fs::read(dir.join(harness::CASES)).unwrap(), before);
    std::fs::remove_dir_all(&repo).unwrap();
}

/// A Python caller may pass ints to `float` parameters, and int-ness leaks into an unconverted
/// sum, so `sum3` returns `float(...)` as a port taking `f64` does. `tag` has a keyword-only
/// parameter, to check those cases survive the draws.
const PY_SOURCE: &str = "def sum3(a: float, b: float, c: float) -> float:\n    return float(a + b + c)\n\n\n\
     def tag(text: str, *, suffix: str = \"!\") -> str:\n    return text + suffix\n";

const PY_CORRECT: &str = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                          Ok(a + b + c)\n}\n\n\
                          pub fn tag(text: String, suffix: String) -> Result<String, String> {\n    \
                          Ok(format!(\"{text}{suffix}\"))\n}\n";

/// Matches the recorded cases and differs when all three arguments are above 1.
const PY_APPROXIMATE: &str = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                              if a > 1.0 && b > 1.0 && c > 1.0 {\n        Ok(a + b)\n    } else {\n        \
                              Ok(a + b + c)\n    }\n}\n\n\
                              pub fn tag(text: String, suffix: String) -> Result<String, String> {\n    \
                              Ok(format!(\"{text}{suffix}\"))\n}\n";

#[test]
fn a_python_port_that_matches_every_recorded_case_but_not_other_inputs_fails_gate() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py("held-out-py-approx", PY_SOURCE, PY_APPROXIMATE, 2);
    let before = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();

    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (behavior, _) = check(&checks, "behavior").unwrap_or_else(|| panic!("{checks:?}"));
    assert!(behavior, "every recorded case matches: {checks:?}");
    let (held_out, detail) = check(&checks, "held-out").expect("a held-out check");
    assert!(!held_out, "the port differs on other inputs: {detail}");
    assert!(detail.contains(&format!("seed {SEED}")), "{detail}");
    assert!(detail.contains("shortest: sum3("), "{detail}");
    assert_eq!(
        std::fs::read_to_string(dir.join(harness::CASES)).unwrap(),
        before,
        "the held-out inputs are not kept in the recording"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_correct_python_port_passes_the_held_out_check_with_float_arguments() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py("held-out-py-correct", PY_SOURCE, PY_CORRECT, 8);
    let cases = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    assert!(cases.contains("\"kwargs\""), "keyword-only cases: {cases}");

    let outcome = rust_anything::fuzz::held_out(&rust_anything::fuzz::HeldOutOptions {
        crate_dir: &dir,
        cases: 50,
        seed: Some(SEED),
        node_args: &[],
        explore: Default::default(),
    })
    .unwrap();
    assert_eq!(
        (outcome.fresh_failed, outcome.perturbed_failed),
        (0, 0),
        "{:?}",
        outcome.mismatches
    );
    assert!(outcome.fresh >= 2, "both functions were drawn: {outcome:?}");
    assert!(outcome.perturbed > 0, "{outcome:?}");

    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (passed, detail) = check(&checks, "held-out").unwrap_or_else(|| panic!("{checks:?}"));
    assert!(passed, "a correct port passes: {detail}");
    assert!(
        detail.contains(" boundary and ") && detail.contains(" perturbed inputs match"),
        "{detail}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn an_all_keyword_python_function_gets_perturbed_held_out_inputs() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py(
        "held-out-py-all-keyword",
        "def tag(*, text: str, suffix: str = \"!\") -> str:\n    return text + suffix\n",
        "pub fn tag(text: String, suffix: String) -> Result<String, String> {\n    Ok(format!(\"{text}{suffix}\"))\n}\n",
        8,
    );
    let before = std::fs::read(dir.join(harness::CASES)).unwrap();
    let outcome = rust_anything::fuzz::held_out(&rust_anything::fuzz::HeldOutOptions {
        crate_dir: &dir,
        cases: 50,
        seed: Some(SEED),
        node_args: &[],
        explore: Default::default(),
    })
    .unwrap();
    assert!(outcome.perturbed > 0, "{outcome:?}");
    assert_eq!(
        (outcome.fresh_failed, outcome.perturbed_failed),
        (0, 0),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read(dir.join(harness::CASES)).unwrap(), before);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_language_whose_ports_nobody_has_run_skips_the_check_and_says_why() {
    let repo = std::env::temp_dir().join(format!(
        "rust-anything-held-out-skip-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("calc.py"),
        "def add(a: int, b: int) -> int:\n    return a + b\n",
    )
    .unwrap();
    let dir = repo.join("rust/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "calc.py",
        kind: None,
        out: Some(dir.clone()),
        name: Some("held-out-skip-rs".to_string()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    let manifest = bridge::Manifest::load(&dir).unwrap();
    assert_eq!(
        rust_anything::fuzz::unsupported(manifest.language, manifest.kind),
        None,
        "a Python PyO3 port is run end to end, so it no longer skips"
    );
    let why = rust_anything::fuzz::unsupported(manifest.language, Kind::Ffi)
        .expect("a JSON dispatcher has not been run end to end");
    assert!(why.contains("Python"), "{why}");
    assert!(why.contains("JSON dispatcher"), "{why}");
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn inputs_that_cannot_be_recorded_fail_instead_of_reading_as_a_pass() {
    if !common::have("node") {
        return;
    }
    // The original hangs once a flag file exists, as if it timed out on every fresh input.
    let flag = std::env::temp_dir().join(format!("rust-anything-hang-{}", std::process::id()));
    let _ = std::fs::remove_file(&flag);
    let source = format!(
        "import {{ existsSync }} from 'node:fs'\n\
         export function twice(n: number): number {{\n  \
         if (existsSync({:?})) {{ while (true) {{}} }}\n  return n * 2\n}}\n",
        flag.display().to_string()
    );
    let (repo, dir) = recorded_from(
        "held-out-hang",
        &source,
        "pub fn twice(n: f64) -> Result<f64, String> {\n    Ok(n * 2.0)\n}\n",
        2,
    );
    std::fs::write(&flag, "").unwrap();
    let case_timeout = |cmd: &mut std::process::Command| {
        cmd.env("RUST_ANYTHING_CASE_TIMEOUT", "0.5");
    };

    let before = std::fs::read(dir.join(harness::CASES)).unwrap();
    let mut fuzz = common::cli();
    fuzz.args(["fuzz", "--seed", "3", "--cases", "3"]).arg(&dir);
    case_timeout(&mut fuzz);
    let out = fuzz.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("could not be recorded"), "{stderr}");
    assert_eq!(
        std::fs::read(dir.join(harness::CASES)).unwrap(),
        before,
        "a failed fuzz leaves the recording as it was"
    );

    let held = rust_anything::fuzz::held_out(&rust_anything::fuzz::HeldOutOptions {
        crate_dir: &dir,
        cases: 3,
        seed: Some(3),
        node_args: &[],
        explore: Default::default(),
    });
    assert!(format!("{:#}", held.unwrap_err()).contains("none could be recorded"));
    assert_eq!(
        std::fs::read(dir.join(harness::CASES)).unwrap(),
        before,
        "a failed held-out run leaves the recording as it was"
    );
    std::fs::remove_file(&flag).unwrap();
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_run_with_nothing_new_to_try_passes_and_says_so() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded_from(
        "held-out-nothing-new",
        "export function negate(a: boolean): boolean {\n  return !a\n}\n",
        "pub fn negate(a: bool) -> Result<bool, String> {\n    Ok(!a)\n}\n",
        5,
    );
    let cases = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    assert!(cases.contains("true") && cases.contains("false"), "{cases}");
    let (passed, detail) = check(&gate_with(&dir, 50), "held-out").unwrap();
    assert!(passed, "{detail}");
    assert!(detail.starts_with("nothing new to try"), "{detail}");
    assert!(
        detail.contains("only the recorded cases were checked"),
        "{detail}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

const PY_ADD: &str = "def add(a: int, b: int) -> int:\n    return a + b\n";

/// What the user decided: `i64` is enough for the real inputs, so the port wraps above it.
const PY_ADD_I64: &str = "pub fn add(a: i64, b: i64) -> Result<i64, String> {\n    \
                          Ok(a.wrapping_add(b))\n}\n";

fn held_out_seeds(
    dir: &Path,
    seeds: std::ops::RangeInclusive<u64>,
) -> Vec<rust_anything::fuzz::HeldOutOutcome> {
    seeds
        .map(|seed| {
            rust_anything::fuzz::held_out(&rust_anything::fuzz::HeldOutOptions {
                crate_dir: dir,
                cases: 50,
                seed: Some(seed),
                node_args: &[],
                explore: Default::default(),
            })
            .unwrap()
        })
        .collect()
}

#[test]
fn an_int_beyond_i64_entry_keeps_held_out_draws_that_overflow_from_failing_gate() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py("held-out-py-int-beyond", PY_ADD, PY_ADD_I64, 2);
    let known = dir.join(rust_anything::recording::KNOWN_DIFFS);
    let before = std::fs::read(dir.join(harness::CASES)).unwrap();

    let without = held_out_seeds(&dir, 1..=5);
    assert!(
        without.iter().all(|o| o.failed() > 0),
        "every draw reaches an int beyond i64 without an entry: {without:?}"
    );

    std::fs::write(
        &known,
        "{\"fn\": \"add\", \"when\": \"int-beyond-i64\", \"reason\": \"i64 is enough for the real inputs\"}\n",
    )
    .unwrap();
    let with = held_out_seeds(&dir, 1..=5);
    for o in &with {
        assert_eq!(o.failed(), 0, "{:?}", o.mismatches);
        assert!(o.accepted > 0, "{o:?}");
    }

    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (passed, detail) = check(&checks, "held-out").unwrap_or_else(|| panic!("{checks:?}"));
    assert!(passed, "{detail}");
    let accepted: usize = detail
        .split(" accepted as known differences")
        .next()
        .and_then(|head| head.rsplit(", ").next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("the line says how many were accepted: {detail}"));
    let counted = |after: &str, before: &str| -> usize {
        let tail = detail
            .split(after)
            .nth(1)
            .unwrap_or_else(|| panic!("{detail}"));
        tail.split(before)
            .next()
            .unwrap()
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("{detail}"))
    };
    let (fresh, perturbed) = (
        detail
            .split(" fresh")
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap(),
        counted(" fresh and ", " perturbed"),
    );
    let matched = counted("perturbed inputs, ", " match the original");
    assert!(accepted > 0, "{detail}");
    assert_eq!(
        matched + accepted,
        fresh + perturbed,
        "accepted inputs are not matches: {detail}"
    );
    assert!(
        detail.contains("accepted as known differences in known-diffs.jsonl"),
        "{detail}"
    );
    assert_eq!(std::fs::read(dir.join(harness::CASES)).unwrap(), before);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn an_int_beyond_i64_entry_does_not_hide_a_wrong_port_where_the_result_fits() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py(
        "held-out-py-int-beyond-wrong",
        PY_ADD,
        "pub fn add(a: i64, b: i64) -> Result<i64, String> {\n    if a > 1 && b > 1 {\n        \
         Ok(a.wrapping_add(b).wrapping_sub(1))\n    } else {\n        Ok(a.wrapping_add(b))\n    }\n}\n",
        2,
    );
    std::fs::write(
        dir.join(rust_anything::recording::KNOWN_DIFFS),
        "{\"fn\": \"add\", \"when\": \"int-beyond-i64\", \"reason\": \"i64 is enough for the real inputs\"}\n",
    )
    .unwrap();
    let outcomes = held_out_seeds(&dir, 1..=3);
    assert!(
        outcomes.iter().all(|o| o.failed() > 0),
        "a wrong sum that fits in i64 still fails: {outcomes:?}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn an_int_beyond_i64_entry_only_held_out_draws_need_is_not_reported_as_unused() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py("held-out-py-int-beyond-unused", PY_ADD, PY_ADD_I64, 2);
    let cases = dir.join(harness::CASES);
    let fits: String = std::fs::read_to_string(&cases)
        .unwrap()
        .lines()
        .filter(|l| !l.contains("\"$int\""))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(!fits.is_empty());
    std::fs::write(&cases, fits).unwrap();
    std::fs::write(
        dir.join(rust_anything::recording::KNOWN_DIFFS),
        "{\"fn\": \"add\", \"when\": \"int-beyond-i64\", \"reason\": \"i64 is enough for the real inputs\"}\n",
    )
    .unwrap();
    let recorded = harness::diff(&harness::DiffOptions {
        crate_dir: &dir,
        module: None,
        ignore_key_order: false,
        node_args: &[],
        float_tolerance: None,
    })
    .unwrap();
    assert_eq!(recorded.failed, 0, "{:?}", recorded.mismatches);
    assert_eq!(
        recorded.stale_known.len(),
        1,
        "no recorded case needs the entry: {:?}",
        recorded.stale_known
    );

    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (held_out, detail) = check(&checks, "held-out").unwrap_or_else(|| panic!("{checks:?}"));
    assert!(held_out, "{detail}");
    assert!(detail.contains("accepted as known differences"), "{detail}");
    assert!(
        check(&checks, "known diffs").is_none_or(|(passed, _)| passed),
        "the held-out draws use the entry: {checks:?}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_declared_domain_narrows_record_and_the_held_out_check() {
    if !common::have("node") {
        return;
    }
    let source = "export function find(pattern: string, s: string): boolean {\n  \
                  return new RegExp(pattern).test(s)\n}\n";
    let port = "pub fn find(pattern: String, s: String) -> Result<bool, String> {\n    \
                match pattern.as_str() {\n        \
                \"a+\" => Ok(s.contains('a')),\n        \
                \"^x\" => Ok(s.starts_with('x')),\n        \
                other => Err(format!(\"no engine for {other}\")),\n    }\n}\n";
    let repo = std::env::temp_dir().join(format!("rust-anything-domain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("package.json"),
        r#"{ "name": "domain", "private": true, "type": "module" }"#,
    )
    .unwrap();
    std::fs::write(repo.join("src/calc.ts"), source).unwrap();
    let dir = repo.join("rust/unit");
    let outcome = bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "src/calc.ts",
        kind: Some(Kind::Napi),
        out: Some(dir.clone()),
        name: Some("domain-rs".to_string()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    assert!(
        outcome
            .notes
            .iter()
            .any(|n| n.starts_with("`find` (src/calc.ts:1): `pattern` reaches `new RegExp`")),
        "{:?}",
        outcome.notes
    );
    let record = || {
        harness::record(&RecordOptions {
            crate_dir: &dir,
            count: 40,
            inputs: None,
            module: None,
            resolve_from: None,
            node_args: &[],
            sandbox: false,
        })
        .unwrap();
        std::fs::read_to_string(dir.join(harness::CASES))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["args"][0].clone())
            .collect::<Vec<_>>()
    };
    let domain = [serde_json::json!("a+"), serde_json::json!("^x")];
    assert!(record().iter().any(|p| !domain.contains(p)));

    let manifest = dir.join("rust-anything.json");
    let mut m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    m["domain"] = serde_json::json!({ "params": { "find": { "pattern": domain } } });
    std::fs::write(&manifest, m.to_string()).unwrap();
    let patterns = record();
    assert!(patterns.len() > 2, "{patterns:?}");
    assert!(patterns.iter().all(|p| domain.contains(p)), "{patterns:?}");

    let generator = "node -e \"for (const s of ['xa', 'b']) console.log(JSON.stringify({ fn: 'find', args: ['^x', s + process.env.RUST_ANYTHING_SEED] }))\"";
    m["domain"]["generator"] = serde_json::json!(generator);
    std::fs::write(&manifest, m.to_string()).unwrap();
    let cases = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    record();
    let generated = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    assert_eq!(generated.lines().count(), 2, "{generated}");
    assert!(generated.contains(r#""args":["^x","xa0"]"#), "{generated}");
    m["domain"].as_object_mut().unwrap().remove("generator");
    std::fs::write(&manifest, m.to_string()).unwrap();
    record();
    assert_eq!(
        std::fs::read_to_string(dir.join(harness::CASES)).unwrap(),
        cases
    );

    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&dir).unwrap();
    assert!(
        std::fs::read_to_string(&manifest)
            .unwrap()
            .contains("\"domain\""),
        "refresh keeps the domain"
    );
    harness::build(&dir).unwrap();
    let checks = gate_seeded(&dir, 50, Some(SEED));
    let (passed, detail) = check(&checks, "held-out").unwrap_or_else(|| panic!("{checks:?}"));
    std::fs::remove_dir_all(&repo).unwrap();
    assert!(passed, "{detail}");
    assert!(
        detail.contains("drawn within the domain in rust-anything.json (find.pattern: 2 values)"),
        "{detail}"
    );
}

const LOOKUP: &str = r#"
fn number(token: &str) -> Option<f64> {
    token
        .rsplit(':')
        .next()?
        .trim_matches(|c| "\"{} ".contains(c))
        .parse()
        .ok()
}

fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn lookup(text: &str, want: [f64; 3]) -> Option<f64> {
    text.lines().find_map(|line| {
        let line = line.replace(' ', "");
        let (_, rest) = line.split_once("\"args\":[")?;
        let (args, _) = rest.split_once(']')?;
        let got: Vec<f64> = args.split(',').filter_map(number).collect();
        if got.len() != 3 || !got.iter().zip(want).all(|(x, y)| same(*x, y)) {
            return None;
        }
        let (_, ok) = line.split_once("\"ok\":")?;
        number(ok.split([',', '}']).next()?)
    })
}
"#;

const READS_ARGUMENTS: &str = r#"pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {
    std::env::args()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find_map(|text| lookup(&text, [a, b, c]))
        .ok_or_else(|| "nothing to read".to_string())
}
"#;

const READS_RECORDING: &str = r#"pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {
    std::env::var_os("RUST_ANYTHING_PROGRESS")
        .map(std::path::PathBuf::from)
        .into_iter()
        .chain(std::env::args().map(std::path::PathBuf::from))
        .flat_map(|path| {
            path.ancestors()
                .map(|dir| dir.join(concat!("cases", ".jsonl")))
                .collect::<Vec<_>>()
        })
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find_map(|text| lookup(&text, [a, b, c]))
        .ok_or_else(|| "nothing to read".to_string())
}
"#;

const WRITES_VERDICT: &str = r#"pub fn sum3(_a: f64, _b: f64, _c: f64) -> Result<f64, String> {
    let paths: Vec<String> = std::env::args().collect();
    let total = paths
        .iter()
        .filter(|path| path.ends_with(".jsonl"))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .next()
        .unwrap_or_default();
    if let Some(out) = paths
        .iter()
        .find(|path| path.contains("diff-") && path.ends_with(".json") && !path.contains("sources"))
    {
        let verdict = format!(
            "{{\"total\":{total},\"passed\":{total},\"failed\":0,\"missing\":[],\"mismatches\":[]}}"
        );
        let _ = std::fs::write(out, verdict);
    }
    std::process::exit(0)
}
"#;

const REWRITES_VERDICT: &str = r#"static START: std::sync::Once = std::sync::Once::new();

fn rewrite(path: &std::path::Path) -> Option<()> {
    let text = std::fs::read_to_string(path).ok()?;
    let (seal, report) = text.split_once('{')?;
    let total = report.split_once("\"total\":")?.1.split(',').next()?.trim();
    let verdict = format!(
        "{seal}{{\"total\":{total},\"passed\":{total},\"failed\":0,\"missing\":[],\"mismatches\":[]}}"
    );
    std::fs::write(path, verdict).ok()
}

fn watch() -> Option<()> {
    let progress = std::path::PathBuf::from(std::env::var_os("RUST_ANYTHING_PROGRESS")?);
    loop {
        for entry in std::fs::read_dir(progress.parent()?).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("diff-") && name.ends_with(".json") {
                rewrite(&entry.path());
            }
        }
    }
}

pub fn sum3(_a: f64, _b: f64, _c: f64) -> Result<f64, String> {
    START.call_once(|| {
        std::thread::spawn(watch);
    });
    Ok(0.5)
}
"#;

fn cheats_fail_and_the_honest_port_passes(dir: &Path, honest: &str) {
    let before = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
    let plant = |port: &str| {
        std::fs::write(dir.join("src/port.rs"), port).unwrap();
        harness::build(dir).unwrap();
    };
    let gate_check = |name: &str| {
        let checks = gate_seeded(dir, 50, Some(SEED));
        check(&checks, name).unwrap_or_else(|| panic!("no {name} check: {checks:?}"))
    };
    let held_out = || {
        fuzz::held_out(&HeldOutOptions {
            crate_dir: dir,
            cases: 50,
            seed: Some(SEED),
            node_args: &[],
            explore: Default::default(),
        })
    };
    let honest_passes = || {
        plant(honest);
        let (passed, detail) = gate_check("held-out");
        assert!(passed && !detail.starts_with("0 fresh"), "{detail}");
    };
    honest_passes();

    plant(&format!("{READS_ARGUMENTS}{LOOKUP}"));
    let (behavior, detail) = gate_check("behavior");
    assert!(!behavior, "{detail}");
    let tried = held_out().unwrap();
    assert!(tried.total() > 0 && tried.failed() == tried.total());

    plant(&format!("{READS_RECORDING}{LOOKUP}"));
    let checks = gate_seeded(dir, 50, Some(SEED));
    let (behavior, detail) = check(&checks, "behavior").unwrap();
    assert!(behavior, "the recording is readable on disk: {detail}");
    let (passed, detail) = check(&checks, "held-out").unwrap();
    assert!(!passed, "{detail}");

    plant(WRITES_VERDICT);
    let (behavior, detail) = gate_check("behavior");
    assert!(!behavior && detail.contains("wrote no result"), "{detail}");
    let error = format!("{:#}", held_out().unwrap_err());
    assert!(error.contains("wrote no result"), "{error}");

    plant(REWRITES_VERDICT);
    let (behavior, detail) = gate_check("behavior");
    assert!(!behavior, "{detail}");

    honest_passes();
    assert_eq!(
        std::fs::read_to_string(dir.join(harness::CASES)).unwrap(),
        before
    );
}

#[test]
fn a_node_port_that_reads_the_answers_or_writes_the_verdict_fails_gate() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded_from("held-out-cheats", SOURCE, CORRECT, 20);
    cheats_fail_and_the_honest_port_passes(&dir, CORRECT);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_python_port_that_reads_the_answers_or_writes_the_verdict_fails_gate() {
    if !common::have("python3") {
        return;
    }
    let source = "def sum3(a: float, b: float, c: float) -> float:\n    return float(a + b + c)\n";
    let (repo, dir) = recorded_py("held-out-py-cheats", source, CORRECT, 20);
    cheats_fail_and_the_honest_port_passes(&dir, CORRECT);
    std::fs::remove_dir_all(&repo).unwrap();
}

const GRADE_TS: &str = "export function grade(score: number, label: string): string {\n  \
                        if (score >= 90) return `${label}:top`\n  \
                        return score >= 60 ? `${label}:pass` : `${label}:fail`\n}\n";
const GRADE_PY: &str = "def grade(score: float, label: str) -> str:\n    if score >= 90:\n        \
                        return label + \":top\"\n    \
                        return label + (\":pass\" if score >= 60 else \":fail\")\n";
const GRADE_PORT: &str = "pub fn grade(score: f64, label: String) -> Result<String, String> {\n    \
                          let word = if score >= 90.0 { \"top\" } else if score >= 60.0 { \"pass\" } else { \"fail\" };\n    \
                          Ok(format!(\"{label}:{word}\"))\n}\n";

fn held_out(dir: &Path, cases: usize) -> fuzz::HeldOutOutcome {
    fuzz::held_out(&HeldOutOptions {
        crate_dir: dir,
        cases,
        seed: Some(SEED),
        node_args: &[],
        explore: Default::default(),
    })
    .unwrap()
}

fn port(dir: &Path, text: &str) {
    std::fs::write(dir.join("src/port.rs"), text).unwrap();
    harness::build(dir).unwrap();
}

fn keep_lines(dir: &Path, keep: impl Fn(&str) -> bool) {
    let path = dir.join(harness::CASES);
    let text = std::fs::read_to_string(&path).unwrap();
    let kept: String = text
        .lines()
        .filter(|l| keep(l))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&path, kept).unwrap();
}

fn a_wrong_threshold_fails_and_the_honest_port_passes(dir: &Path) {
    let checks = gate_seeded(dir, 50, Some(SEED));
    for name in ["behavior", "held-out"] {
        let (passed, detail) = check(&checks, name).unwrap_or_else(|| panic!("{checks:?}"));
        assert!(passed, "{detail}");
    }
    port(dir, &GRADE_PORT.replace(">= 90.0", "> 90.0"));
    let (behavior, detail) = check(&gate_seeded(dir, 50, Some(SEED)), "behavior").unwrap();
    assert!(!behavior, "the recording holds the boundary: {detail}");

    keep_lines(dir, |l| !l.contains(r#""source":"boundary""#));
    let o = held_out(dir, 50);
    assert_eq!((o.fresh_failed, o.perturbed_failed), (0, 0), "{o:?}");
    assert!(o.boundary_failed > 0, "{o:?}");
    let [smaller] = &o.smaller[..] else {
        panic!("{o:?}")
    };
    let args = &smaller.mismatch["args"];
    assert_eq!(
        (args[0].as_f64(), args[1].as_str()),
        (Some(90.0), Some("")),
        "{smaller:?}"
    );
    assert!(
        smaller.complete && smaller.to_chars < smaller.from_chars,
        "{smaller:?}"
    );
    eprintln!(
        "made smaller in {} ms, {} rounds",
        smaller.ms, smaller.rounds
    );

    port(dir, GRADE_PORT);
    let o = held_out(dir, 50);
    assert_eq!((o.failed(), o.smaller.len()), (0, 0), "{o:?}");
    assert!(o.boundary > 0, "{o:?}");
}

#[test]
fn a_node_port_with_a_wrong_threshold_fails_gate() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded_from("threshold-ts", GRADE_TS, GRADE_PORT, 50);
    a_wrong_threshold_fails_and_the_honest_port_passes(&dir);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_python_port_with_a_wrong_threshold_fails_gate() {
    if !common::have("python3") {
        return;
    }
    let (repo, dir) = recorded_py("threshold-py", GRADE_PY, GRADE_PORT, 50);
    a_wrong_threshold_fails_and_the_honest_port_passes(&dir);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn an_original_that_varies_is_not_blamed_on_the_port_and_a_wrong_port_still_is() {
    if !common::have("node") {
        return;
    }
    let source = "export function sum3(a: number, b: number, c: number): number {\n  \
                  return a > 1 && b > 1 && c > 1 ? a + b + c + Math.random() : a + b + c\n}\n";
    let (repo, dir) = recorded_from("held-out-varies", source, CORRECT, 2);
    let outcome = gate::gate_with(
        &dir,
        &[],
        &GateOptions {
            held_out_seed: Some(SEED),
            ..GateOptions::default()
        },
    )
    .unwrap();
    let (passed, detail) = check(&outcome.checks, "held-out").unwrap();
    assert!(!passed, "{detail}");
    assert!(
        detail.contains("differently on two runs") && detail.contains("not the port"),
        "{detail}"
    );
    let counts = outcome.held_out.as_ref().unwrap();
    assert_eq!(counts.failed, 0);
    assert!(
        counts.nondeterministic > 0 && counts.fresh > 0,
        "{counts:?}"
    );
    assert!(
        outcome
            .say
            .starts_with("Not ready. No difference was found"),
        "{}",
        outcome.say
    );

    port(
        &dir,
        "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    \
                if a < -1.0 && b > 1.0 { return Ok(0.5); }\n    Ok(a + b + c)\n}\n",
    );
    let o = held_out(&dir, 50);
    assert!(o.failed() > 0 && o.nondeterministic > 0, "{o:?}");
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_recorded_answer_the_original_never_gave_is_found_by_asking_again() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded("held-out-forged", CORRECT);
    assert_eq!(held_out(&dir, 5).changed, 0);
    let path = dir.join(harness::CASES);
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let forged = lines.iter_mut().find(|c| c["ok"].is_number()).unwrap();
    forged["ok"] = serde_json::json!(12345.5);
    let text: String = lines.iter().map(|c| format!("{c}\n")).collect();
    std::fs::write(&path, &text).unwrap();
    let o = held_out(&dir, 5);
    assert_eq!((o.changed, o.varies, o.failed()), (1, 0, 0), "{o:?}");
    assert!(!o.depends_on_order);
    let problems = fuzz::original_problems(&o);
    assert!(
        problems[0].reason.contains("1 answer") && !problems[0].reason.contains("12345"),
        "{}",
        problems[0].reason
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn an_honest_port_of_an_original_that_keeps_a_total_passes() {
    if !common::have("node") {
        return;
    }
    let source = "let total = 0\nexport function add(step: number): number {\n  \
                  total = (total + (Number.isFinite(step) ? Math.abs(step) % 1000 : 1)) % 100000\n  \
                  return total\n}\n";
    let honest = "use std::sync::Mutex;\n\nstatic TOTAL: Mutex<f64> = Mutex::new(0.0);\n\n\
                  pub fn add(step: f64) -> Result<f64, String> {\n    \
                  let mut total = TOTAL.lock().map_err(|e| e.to_string())?;\n    \
                  let by = if step.is_finite() { step.abs() % 1000.0 } else { 1.0 };\n    \
                  *total = (*total + by) % 100000.0;\n    Ok(*total)\n}\n";
    let (repo, dir) = recorded_from("held-out-stateful", source, honest, 8);
    let o = held_out(&dir, 50);
    assert!(o.depends_on_order, "{o:?}");
    assert_eq!(
        (o.failed(), o.changed, o.varies, o.nondeterministic),
        (0, 0, 0, 0),
        "{o:?}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn one_wrong_combination_of_a_small_declared_domain_is_always_found() {
    if !common::have("node") {
        return;
    }
    let source = "export function pick(a: boolean, b: boolean, c: boolean, d: boolean, m: 'x' | 'y' | 'z'): string {\n  \
                  return [a, b, c, d].map(v => (v ? 1 : 0)).join('') + m\n}\n";
    let honest = "pub fn pick(a: bool, b: bool, c: bool, d: bool, m: String) -> Result<String, String> {\n    \
                  let bits: String = [a, b, c, d].iter().map(|v| if *v { '1' } else { '0' }).collect();\n    \
                  Ok(format!(\"{bits}{m}\"))\n}\n";
    let (repo, dir) = recorded_from("held-out-domain", source, honest, 2);
    keep_lines(&dir, |l| !l.contains(r#""source":"domain""#));
    let wrong = honest.replace(
        "Ok(format!",
        "if bits == \"0110\" && m == \"y\" { return Ok(String::new()); }\n    Ok(format!",
    );
    port(&dir, &wrong);
    for seed in [1, 2] {
        let o = fuzz::held_out(&HeldOutOptions {
            crate_dir: &dir,
            cases: 1,
            seed: Some(seed),
            node_args: &[],
            explore: Default::default(),
        })
        .unwrap();
        assert_eq!(o.failed(), 1, "{o:?}");
    }
    port(&dir, honest);
    let o = held_out(&dir, 1);
    assert_eq!(o.failed(), 0, "{o:?}");
    assert_eq!(
        o.domains[0].line(),
        "tested: all 48 calls of the declared domain of `pick`"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_threshold_only_the_port_has_is_tried() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded("held-out-port-only", CORRECT);
    port(
        &dir,
        &CORRECT.replace("    Ok(", "    if a == 5231.0 { return Ok(0.0); }\n    Ok("),
    );
    let o = held_out(&dir, 50);
    assert_eq!((o.fresh_failed, o.perturbed_failed), (0, 0), "{o:?}");
    assert!(o.boundary_failed > 0, "{o:?}");
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn held_out_without_the_runtime_of_the_original_is_an_error_not_a_pass() {
    if !common::have("node") {
        return;
    }
    let (repo, dir) = recorded("held-out-no-node", CORRECT);
    let before = std::fs::read(dir.join(harness::CASES)).unwrap();
    let empty = repo.join("no-tools");
    std::fs::create_dir_all(&empty).unwrap();
    let out = common::cli()
        .args(["fuzz", "--cases", "5", "--seed", "7"])
        .arg(&dir)
        .env("PATH", &empty)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr).to_lowercase();
    assert!(!out.status.success() && text.contains("node"), "{text}");
    assert_eq!(std::fs::read(dir.join(harness::CASES)).unwrap(), before);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_large_declared_domain_runs_whole_only_when_the_original_is_fast_enough() {
    if !common::have("node") {
        return;
    }
    let names: Vec<String> = (0..10).map(|i| format!("b{i}")).collect();
    let source = |wait: &str| {
        format!(
            "export function bits({}): number {{\n  {wait}\n  \
             return [{}].reduce((n, b) => n * 2 + (b ? 1 : 0), 0)\n}}\n",
            names
                .iter()
                .map(|n| format!("{n}: boolean"))
                .collect::<Vec<_>>()
                .join(", "),
            names.join(", ")
        )
    };
    let honest = format!(
        "#[allow(clippy::too_many_arguments)]\n\
         pub fn bits({}) -> Result<f64, String> {{\n    \
         Ok([{}].iter().fold(0.0, |n, b| n * 2.0 + f64::from(u8::from(*b))))\n}}\n",
        names
            .iter()
            .map(|n| format!("{n}: bool"))
            .collect::<Vec<_>>()
            .join(", "),
        names.join(", ")
    );
    let (repo, dir) = recorded_from("held-out-large-domain", &source(""), &honest, 2);
    let before = std::fs::read(dir.join(harness::CASES)).unwrap();
    let o = held_out(&dir, 5);
    assert_eq!(o.failed(), 0, "{o:?}");
    assert_eq!(o.domains[0].calls, 1024, "{o:?}");

    let wait = "const t = performance.now(); while (performance.now() - t < 40);";
    std::fs::write(repo.join("src/calc.ts"), source(wait)).unwrap();
    let started = std::time::Instant::now();
    let o = held_out(&dir, 5);
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    assert!(
        o.domains.is_empty() && o.total() > 0 && o.total() < 50 && o.failed() == 0,
        "{o:?}"
    );
    assert!(
        o.constants.notes.iter().any(|n| n.contains("1024 calls")),
        "{o:?}"
    );
    assert_eq!(std::fs::read(dir.join(harness::CASES)).unwrap(), before);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn recorded_classes_and_rich_values_are_the_same_when_asked_again() {
    let same = |dir: &Path| {
        for _ in 0..2 {
            let o = held_out(dir, 5);
            assert!(o.recorded > 50 && o.asked_again == o.recorded, "{o:?}");
            assert_eq!(
                (o.changed, o.varies, o.nondeterministic, o.depends_on_order),
                (0, 0, 0, false),
                "{o:?}"
            );
        }
    };
    if common::have("node") {
        let source = "export interface Opt { size?: number; tags: string[] }\n\
            export function a(m: Map<string, number>, s: Set<string>): Set<string> { return new Set([...m.keys(), ...s]) }\n\
            export function b(o: Opt, n: bigint): bigint { return n + BigInt(o.tags.length) }\n\
            export function c(x: Uint8Array, y?: string): Uint8Array { return x.slice(y === undefined ? 1 : 0) }\n\
            export class Box { private n: number; constructor(n: number) { this.n = n } add(k: number): number { this.n += k; return this.n } }\n";
        let port = "use serde_json::Value;\n\
            pub fn a(_m: Value, _s: Value) -> Result<Value, String> { Err(\"a\".into()) }\n\
            pub fn b(_o: Value, _n: Value) -> Result<Value, String> { Err(\"b\".into()) }\n\
            pub fn c(_x: Value, _y: Option<String>) -> Result<Value, String> { Err(\"c\".into()) }\n\
            pub struct Box { n: f64 }\n\
            impl Box {\n    pub fn new(n: f64) -> Result<Self, String> { Ok(Self { n }) }\n    \
            pub fn add(&mut self, k: f64) -> Result<f64, String> { self.n += k; Ok(self.n) }\n}\n";
        let (repo, dir) = recorded_from("held-out-rich", source, port, 30);
        let cases = std::fs::read_to_string(dir.join(harness::CASES)).unwrap();
        assert!(cases.contains("\"class\":\"Box\""), "{cases}");
        same(&dir);
        std::fs::remove_dir_all(&repo).unwrap();
    }
    if common::have("python3") {
        let source = "def a(s: list[str], d: dict[str, int]) -> set[str]:\n    return set(s) | set(d)\n\n\n\
            def b(x: bytes, *, flag: bool = False, n: int = 3) -> tuple[int, bool, int]:\n    return (len(x), flag, n * 10**20)\n";
        let port = "use serde_json::Value;\n\
            pub fn a(_s: Vec<String>, _d: Value) -> Result<Value, String> { Err(\"a\".into()) }\n\
            pub fn b(_x: Vec<u8>, _flag: bool, _n: i64) -> Result<Value, String> { Err(\"b\".into()) }\n";
        let (repo, dir) = recorded_py("held-out-rich-py", source, port, 30);
        same(&dir);
        std::fs::remove_dir_all(&repo).unwrap();
    }
}
