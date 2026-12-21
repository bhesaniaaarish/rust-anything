//! `gate` on a port translated by hand and checked with `app replay` (#2804): no
//! rust-anything.json, the recorded cases in rust/app-cases and the port's crate at rust/. Gate
//! runs the Rust checks and replays every recorded case against the port's build.
#![cfg(unix)]

mod common;

use std::path::Path;

use rust_anything::app;
use rust_anything::gate::{self, Check, GateOptions, GateOutcome};

const BUILD: &str = "/bin/sh app.sh";

const LIB: &str = "pub fn greet() -> &'static str {
    \"hello\"
}

#[cfg(test)]
mod tests {
    #[test]
    fn greets() {
        assert_eq!(super::greet(), \"hello\");
    }
}
";

const APP: &str = "case \"$1\" in
  hello) echo hello ;;
  *) echo \"unknown: $1\" >&2; exit 2 ;;
esac
";

/// A repository with a script for the app, one recorded case it passes, and a crate at rust/
/// whose package name is its own (crates that share a name share a build folder).
fn port(tag: &str) -> common::Scratch {
    let repo = common::Scratch::unique(&format!("app-gate-{tag}"));
    let krate = repo.join("rust");
    std::fs::create_dir_all(krate.join("src")).unwrap();
    std::fs::write(
        krate.join("Cargo.toml"),
        format!(
            "[package]\nname = \"app-gate-{tag}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n"
        ),
    )
    .unwrap();
    std::fs::write(krate.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(repo.join("app.sh"), APP).unwrap();
    std::fs::create_dir_all(app::cases_dir(&repo)).unwrap();
    case(&repo, "hello", "hello");
    repo
}

fn case(repo: &Path, name: &str, stdout: &str) {
    std::fs::write(
        app::cases_dir(repo).join(format!("{name}.toml")),
        format!("args = [\"{name}\"]\nstdout = \"{stdout}\\n\"\n"),
    )
    .unwrap();
}

fn gate_on(dir: &Path, build: Option<&str>) -> GateOutcome {
    gate::gate_with(
        dir,
        &[],
        &GateOptions {
            build: build.map(str::to_string),
            ..GateOptions::default()
        },
    )
    .unwrap()
}

fn check<'a>(outcome: &'a GateOutcome, name: &str) -> &'a Check {
    outcome
        .checks
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no `{name}` check: {:#?}", outcome.checks))
}

#[test]
fn a_port_whose_build_passes_every_case_passes_gate() {
    let repo = port("pass");
    let outcome = gate_on(&repo, Some(BUILD));
    assert!(outcome.passed, "{:#?}", outcome.checks);
    let replay = check(&outcome, "app replay");
    assert!(replay.passed);
    assert!(
        replay.detail.contains("1 of 1 recorded cases match"),
        "{}",
        replay.detail
    );
    for name in ["fmt", "clippy", "cargo test", "unsafe", "ported", "tests"] {
        assert!(
            check(&outcome, name).passed,
            "{name}: {:#?}",
            outcome.checks
        );
    }
    assert!(!outcome.checks.iter().any(|c| c.name == "obligations"));
    assert_eq!(outcome.cases, Some((1, 1)));
    assert!(outcome.app_port.is_some());
    assert!(outcome.say.starts_with("Matches"), "{}", outcome.say);
    assert!(
        !repo.join("rust/target").exists(),
        "cargo built inside the port"
    );

    let out = common::cli()
        .args(["gate", "--json", "--build", BUILD])
        .arg(repo.join("rust"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["passed"], true, "{json}");
    assert!(
        json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "app replay" && c["passed"] == true),
        "{json}"
    );
}

#[test]
fn a_case_the_build_fails_fails_gate_and_is_named() {
    let repo = port("fail");
    case(&repo, "bye", "bye");
    let outcome = gate_on(&repo, Some(BUILD));
    assert!(!outcome.passed);
    assert_eq!(outcome.failed, ["app replay"], "{:#?}", outcome.checks);
    let replay = check(&outcome, "app replay");
    assert!(
        replay.detail.contains("1 of 2 recorded cases differ"),
        "{}",
        replay.detail
    );
    assert!(replay.detail.contains("\nbye: "), "{}", replay.detail);
    assert!(app::passing_build(&repo.join("rust")).is_none());
    assert!(!outcome.say.starts_with("Matches"), "{}", outcome.say);
}

#[test]
fn without_a_build_the_replay_fails_with_the_flag_to_pass() {
    let repo = port("nobuild");
    let outcome = gate_on(&repo.join("rust"), None);
    assert!(!outcome.passed);
    let replay = check(&outcome, "app replay");
    assert!(!replay.passed);
    assert!(replay.detail.contains("no build"), "{}", replay.detail);
    let fix = replay.fix.as_deref().unwrap_or_default();
    assert!(fix.contains("gate") && fix.contains("--build"), "{fix}");
}

#[test]
fn the_build_of_a_full_passing_app_replay_is_saved_for_gate() {
    let repo = port("saved");
    let replay = |extra: &[&str]| {
        common::cli()
            .current_dir(&*repo)
            .args(["app", "replay", ".", "--build", BUILD])
            .args(extra)
            .output()
            .unwrap()
    };
    let selected = replay(&["--case", "hello"]);
    assert!(selected.status.success(), "{selected:?}");
    assert!(app::passing_build(&repo.join("rust")).is_none());

    let full = replay(&[]);
    assert!(full.status.success(), "{full:?}");
    let stdout = String::from_utf8_lossy(&full.stdout);
    assert!(stdout.contains("Saved this build"), "{stdout}");
    let saved = app::passing_build(&repo.join("rust")).unwrap();
    assert_eq!(saved.build, BUILD);
    assert_eq!((saved.passed, saved.total), (1, 1));

    let outcome = gate_on(&repo, None);
    assert!(outcome.passed, "{:#?}", outcome.checks);
    let replay = check(&outcome, "app replay");
    assert!(replay.detail.contains(BUILD), "{}", replay.detail);
    assert!(
        replay.detail.contains("saved from the full replay"),
        "{}",
        replay.detail
    );
}

#[test]
fn obligations_the_repository_keeps_are_checked() {
    let repo = port("obligations");
    std::fs::write(
        repo.join(rust_anything::obligations::standing::DECISIONS_FILE),
        "this = = is not toml\n",
    )
    .unwrap();
    let outcome = gate_on(&repo, Some(BUILD));
    assert!(!outcome.passed);
    assert_eq!(outcome.failed, ["obligations"], "{:#?}", outcome.checks);
    let obligations = check(&outcome, "obligations");
    assert!(
        obligations.detail.contains("could not be checked"),
        "{}",
        obligations.detail
    );
    assert!(
        obligations
            .fix
            .as_deref()
            .is_some_and(|f| f.contains("obligations") && f.contains("--check")),
        "{:?}",
        obligations.fix
    );
}

#[test]
fn a_folder_without_a_crate_keeps_its_refusal() {
    let empty = common::Scratch::unique("app-gate-empty");
    let err = format!("{:#}", gate::gate(&empty, &[]).unwrap_err());
    assert!(
        err.contains("run `rust-anything bridge` first"),
        "the refusal of a folder with neither changed: {err}"
    );

    let recorded = common::Scratch::unique("app-gate-uncrated");
    std::fs::create_dir_all(app::cases_dir(&recorded)).unwrap();
    case(&recorded, "hello", "hello");
    for dir in [recorded.to_path_buf(), recorded.join("rust")] {
        let err = format!("{:#}", gate::gate(&dir, &[]).unwrap_err());
        assert!(!err.contains("bridge"), "{err}");
        assert!(err.contains("app replay"), "{err}");
        assert!(err.contains("Cargo.toml"), "{err}");
    }
}
