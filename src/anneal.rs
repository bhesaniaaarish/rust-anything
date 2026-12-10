//! The `anneal` line of `gate`: Anneal (<https://github.com/google/anneal>) on a crate that keeps
//! `unsafe`, a warning unless `gate-settings.json` sets `"anneal": "require"`.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

use serde::Deserialize;
use serde_json::Value;

use crate::gate::Check;

pub const NAME: &str = "anneal";
pub const PROGRAM_ENV: &str = "RUST_ANYTHING_ANNEAL";
pub const REQUEST: &str = "anneal/request.json";
pub const RECEIPT: &str = ".rust-anything/anneal-receipt.json";
const PLATFORM: bool = cfg!(all(
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Off,
    #[default]
    Report,
    Require,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Program {
    path: OsString,
    explicit: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Verified(String),
    Unsupported(String),
    Failed(String),
    NotRun(String),
}

fn resolve(env: Option<OsString>, installed: bool) -> Option<Program> {
    match env.filter(|v| !v.is_empty()) {
        Some(path) => Some(Program {
            path,
            explicit: true,
        }),
        None => installed.then(|| Program {
            path: "cargo-anneal".into(),
            explicit: false,
        }),
    }
}

fn mode(crate_dir: &Path) -> Mode {
    crate::gate_settings::Settings::load(crate_dir)
        .ok()
        .flatten()
        .map(|s| s.anneal)
        .unwrap_or_default()
}

pub fn check(crate_dir: &Path, allowed_unsafe: usize, notes: &mut Vec<String>) -> Option<Check> {
    let program = resolve(
        std::env::var_os(PROGRAM_ENV),
        crate::setup::on_path("cargo-anneal"),
    );
    check_with(
        crate_dir,
        allowed_unsafe,
        mode(crate_dir),
        program,
        PLATFORM,
        notes,
    )
}

fn check_with(
    crate_dir: &Path,
    allowed_unsafe: usize,
    mode: Mode,
    program: Option<Program>,
    platform: bool,
    notes: &mut Vec<String>,
) -> Option<Check> {
    if mode == Mode::Off || (allowed_unsafe == 0 && mode == Mode::Report) {
        return None;
    }
    let uses = crate::report::count(allowed_unsafe, "`unsafe` use");
    let settings = crate::gate_settings::FILE;
    let skipped = |why: String, next: String, notes: &mut Vec<String>| {
        if mode == Mode::Require {
            Some(Check {
                name: NAME,
                passed: false,
                detail: format!("{settings} requires Anneal, and {why}"),
                fix: Some(next),
            })
        } else {
            notes.push(format!(
                "{uses} kept with `// SAFETY:`. Anneal (alpha, https://github.com/google/anneal) \
                 can prove such code free of undefined behavior against a spec, but {why}: {next}"
            ));
            None
        }
    };
    let Some(program) = program else {
        return skipped(
            "it is not installed".into(),
            format!(
                "on x86-64 Linux, `cargo install --locked cargo-anneal` and `cargo anneal setup`, \
                 then add {REQUEST} with its spec and proof, and gate runs it"
            ),
            notes,
        );
    };
    if !program.explicit && !platform {
        return skipped(
            "it runs on x86-64 Linux only today".into(),
            format!(
                "run gate there, or set {PROGRAM_ENV} to a program that runs `cargo-anneal` on \
                 such a machine"
            ),
            notes,
        );
    }
    if !crate_dir.join(REQUEST).is_file() {
        return skipped(
            format!("the crate has no {REQUEST}"),
            "add it with the functions to verify (`cargo anneal skill --example` prints one, \
             `cargo anneal init --proof-dir anneal` writes a starter Spec.lean and Proof.lean)"
                .into(),
            notes,
        );
    }
    Some(report(run(crate_dir, &program.path), mode, crate_dir))
}

fn run(crate_dir: &Path, program: &OsStr) -> Outcome {
    let receipt = crate_dir.join(RECEIPT);
    let _ = std::fs::remove_file(&receipt);
    if let Some(parent) = receipt.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut cmd = Command::new(program);
    cmd.args(["anneal", "verify", "--request"])
        .arg(crate_dir.join(REQUEST))
        .arg("--receipt-out")
        .arg(&receipt)
        .current_dir(crate_dir);
    let out = match crate::process::output(&mut cmd, crate::process::BUILD) {
        Ok(out) => out,
        Err(e) => return Outcome::NotRun(first_line(&format!("{e:#}"))),
    };
    let parsed = std::fs::read_to_string(&receipt)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    classify(out.status.code(), parsed.as_ref(), &out.stderr_text())
}

fn classify(code: Option<i32>, receipt: Option<&Value>, stderr: &str) -> Outcome {
    let status = receipt.and_then(|r| r["status"].as_str());
    match status {
        Some(s @ ("crate_verified" | "selected_unit_verified")) if code == Some(0) => {
            Outcome::Verified(format!("verified ({s}); receipt in {RECEIPT}"))
        }
        Some("unsupported") => Outcome::Unsupported(errors(receipt)),
        Some(s @ ("proof_failed" | "compiler_failed")) => Outcome::Failed(format!(
            "{s} in phase `{}`: {}",
            receipt.and_then(|r| r["phase"].as_str()).unwrap_or("?"),
            errors(receipt)
        )),
        Some(s) if s.starts_with("tainted_") => Outcome::Failed(format!(
            "{s}: passed only with relaxed checks ({})",
            receipt
                .and_then(|r| r["taint_reasons"].as_array())
                .map(|t| {
                    t.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default()
        )),
        Some("tool_failed") => Outcome::NotRun(errors(receipt)),
        _ => Outcome::NotRun(format!(
            "exit {}, {}",
            code.map_or("by signal".into(), |c| c.to_string()),
            first_line(stderr).chars().take(300).collect::<String>()
        )),
    }
}

fn errors(receipt: Option<&Value>) -> String {
    let detail = receipt
        .and_then(|r| r["detail"].as_str())
        .unwrap_or_default();
    let mut lines: Vec<String> = match serde_json::from_str::<Value>(detail) {
        Ok(json) => json["unsupported"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|i| {
                        format!(
                            "{}: {}",
                            i["path"].as_str().unwrap_or("?"),
                            i["reason"].as_str().unwrap_or("unsupported")
                        )
                    })
                    .collect()
            })
            .or_else(|| {
                json["diagnostics"].as_array().map(|d| {
                    d.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
            })
            .unwrap_or_default(),
        Err(_) => detail
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    };
    // A receipt carries every entry Anneal refused; the check names the first three and, unlike a
    // silent cut, says how many it left out and where they are (recording.rs says the same for the
    // files that never ran).
    let total = lines.len();
    lines.truncate(3);
    if total > 3 {
        lines.push(format!(
            "{}, listed in {RECEIPT}",
            crate::report::count(total - 3, "more error")
        ));
    }
    if let Some(hint) = receipt.and_then(|r| r["hint"].as_str()) {
        lines.push(format!("hint: {}", first_line(hint)));
    }
    if lines.is_empty() {
        "no detail in the receipt".into()
    } else {
        lines.join("\n")
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn report(outcome: Outcome, mode: Mode, crate_dir: &Path) -> Check {
    let rerun = format!(
        "run `cargo anneal verify --request {REQUEST}` in {} to see the whole result",
        crate::app::cli_path(crate_dir)
    );
    let (detail, fix) = match outcome {
        Outcome::Verified(detail) => {
            return Check {
                name: NAME,
                passed: true,
                detail,
                fix: None,
            };
        }
        Outcome::Unsupported(errors) => (
            format!("not supported for this code: {errors}"),
            format!(
                "Anneal refuses this code today: verify only the functions it supports in \
                 {REQUEST}, or drop `\"anneal\": \"require\"` from {}",
                crate::gate_settings::FILE
            ),
        ),
        Outcome::Failed(errors) => (
            format!("failed: {errors}"),
            format!("{rerun}; fix the code, the spec or the proof"),
        ),
        Outcome::NotRun(why) => (
            format!("could not run: {why}"),
            format!("run `cargo anneal setup`, then {rerun}"),
        ),
    };
    if mode == Mode::Require {
        Check {
            name: NAME,
            passed: false,
            detail,
            fix: Some(fix),
        }
    } else {
        Check {
            name: NAME,
            passed: true,
            detail: format!("warning: {detail}"),
            fix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn crate_dir(tag: &str, request: bool) -> PathBuf {
        let dir = crate::app::temp_dir(&format!("anneal-{tag}")).unwrap();
        if request {
            std::fs::create_dir_all(dir.join("anneal")).unwrap();
            std::fs::write(dir.join(REQUEST), "{}").unwrap();
        }
        dir
    }

    #[cfg(unix)]
    fn fake(dir: &Path, exit: i32, receipt: Option<&str>) -> Program {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-cargo-anneal");
        let write = receipt
            .map(|r| {
                format!(
                    "while [ $# -gt 0 ]; do if [ \"$1\" = --receipt-out ]; then out=\"$2\"; fi; \
                     shift; done\ncat > \"$out\" <<'EOF'\n{r}\nEOF\n"
                )
            })
            .unwrap_or_default();
        std::fs::write(
            &path,
            format!("#!/bin/sh\n[ \"$1\" = anneal ] && [ \"$2\" = verify ] || exit 9\n{write}echo 'from anneal' >&2\nexit {exit}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Program {
            path: path.into_os_string(),
            explicit: true,
        }
    }

    #[test]
    fn the_env_override_wins_and_an_empty_one_is_unset() {
        assert_eq!(resolve(None, false), None);
        assert_eq!(
            resolve(Some("".into()), true),
            Some(Program {
                path: "cargo-anneal".into(),
                explicit: false
            })
        );
        assert_eq!(
            resolve(Some("/x/anneal".into()), false),
            Some(Program {
                path: "/x/anneal".into(),
                explicit: true
            })
        );
    }

    #[test]
    fn no_unsafe_or_off_means_no_line_and_no_note() {
        let dir = crate_dir("none", true);
        let mut notes = Vec::new();
        assert!(check_with(&dir, 0, Mode::Report, None, true, &mut notes).is_none());
        assert!(check_with(&dir, 3, Mode::Off, None, true, &mut notes).is_none());
        assert!(notes.is_empty(), "{notes:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn not_installed_is_a_note_unless_required() {
        let dir = crate_dir("missing", false);
        let mut notes = Vec::new();
        assert!(check_with(&dir, 2, Mode::Report, None, true, &mut notes).is_none());
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].starts_with("2 `unsafe` uses kept with `// SAFETY:`. Anneal"),
            "{}",
            notes[0]
        );
        assert!(notes[0].contains("cargo install --locked cargo-anneal"));

        let mut notes = Vec::new();
        let c = check_with(&dir, 0, Mode::Require, None, true, &mut notes).unwrap();
        assert!(!c.passed);
        assert!(c.detail.contains("requires Anneal"), "{}", c.detail);
        assert!(notes.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unsupported_platform_or_a_missing_request_is_a_note() {
        let dir = crate_dir("platform", false);
        let installed = resolve(None, true);
        let mut notes = Vec::new();
        assert!(check_with(&dir, 1, Mode::Report, installed.clone(), false, &mut notes).is_none());
        assert!(notes[0].contains("x86-64 Linux only"), "{}", notes[0]);
        assert!(check_with(&dir, 1, Mode::Report, installed, true, &mut notes).is_none());
        assert!(notes[1].contains(REQUEST), "{}", notes[1]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_verified_receipt_passes() {
        let dir = crate_dir("pass", true);
        let program = fake(&dir, 0, Some(r#"{"status":"selected_unit_verified"}"#));
        let mut notes = Vec::new();
        let c = check_with(&dir, 1, Mode::Report, Some(program), false, &mut notes).unwrap();
        assert!(c.passed);
        assert_eq!(
            c.detail,
            format!("verified (selected_unit_verified); receipt in {RECEIPT}")
        );
        assert!(notes.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_proof_warns_unless_required() {
        let dir = crate_dir("fail", true);
        let receipt = r#"{"status":"proof_failed","phase":"audit","detail":"type mismatch\nat Proof.lean:3","hint":"compare Expected.lean"}"#;
        let mut notes = Vec::new();
        let c = check_with(
            &dir,
            1,
            Mode::Report,
            Some(fake(&dir, 1, Some(receipt))),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(c.passed);
        assert_eq!(
            c.detail,
            "warning: failed: proof_failed in phase `audit`: type mismatch\nat Proof.lean:3\n\
             hint: compare Expected.lean"
        );
        let c = check_with(
            &dir,
            1,
            Mode::Require,
            Some(fake(&dir, 1, Some(receipt))),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(!c.passed);
        assert!(c.detail.starts_with("failed: proof_failed"), "{}", c.detail);
        assert!(c.fix.unwrap().contains("cargo anneal verify --request"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn refused_code_is_not_supported() {
        let dir = crate_dir("unsupported", true);
        let receipt = r#"{"status":"unsupported","phase":"capture","detail":"{\"status\":\"unsupported\",\"unsupported\":[{\"def_id\":1,\"path\":\"take_ref\",\"reason\":\"unsupported type: &u64\"}]}"}"#;
        let mut notes = Vec::new();
        let c = check_with(
            &dir,
            1,
            Mode::Report,
            Some(fake(&dir, 1, Some(receipt))),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(c.passed);
        assert_eq!(
            c.detail,
            "warning: not supported for this code: take_ref: unsupported type: &u64"
        );
        let c = check_with(
            &dir,
            1,
            Mode::Require,
            Some(fake(&dir, 1, Some(receipt))),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(!c.passed);
        assert!(c.fix.unwrap().contains("refuses this code today"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn more_than_three_errors_say_how_many_the_receipt_holds() {
        let dir = crate_dir("many", true);
        // The receipt's `detail` is a JSON string holding Anneal's own result, as `cargo anneal`
        // writes it; `unsupported` is the list `errors` flattens into lines.
        let receipt = |n: usize| {
            let unsupported: Vec<Value> = (1..=n)
                .map(|i| {
                    serde_json::json!({
                        "def_id": i,
                        "path": format!("f{i}"),
                        "reason": "unsupported type: &u64",
                    })
                })
                .collect();
            serde_json::json!({
                "status": "unsupported",
                "phase": "capture",
                "detail": serde_json::json!({
                    "status": "unsupported",
                    "unsupported": unsupported,
                })
                .to_string(),
            })
            .to_string()
        };
        let mut notes = Vec::new();
        let detail = |n: usize, notes: &mut Vec<String>| {
            check_with(
                &dir,
                1,
                Mode::Report,
                Some(fake(&dir, 1, Some(receipt(n).as_str()))),
                true,
                notes,
            )
            .unwrap()
            .detail
        };
        assert_eq!(
            detail(5, &mut notes),
            format!(
                "warning: not supported for this code: f1: unsupported type: &u64\n\
                 f2: unsupported type: &u64\nf3: unsupported type: &u64\n\
                 2 more errors, listed in {RECEIPT}"
            )
        );
        // Three fit: no line says more were left out.
        assert_eq!(
            detail(3, &mut notes),
            "warning: not supported for this code: f1: unsupported type: &u64\n\
             f2: unsupported type: &u64\nf3: unsupported type: &u64"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn no_receipt_is_could_not_run_with_stderr() {
        let dir = crate_dir("norun", true);
        let mut notes = Vec::new();
        let c = check_with(
            &dir,
            1,
            Mode::Require,
            Some(fake(&dir, 2, None)),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(!c.passed);
        assert_eq!(c.detail, "could not run: exit 2, from anneal");
        assert!(c.fix.unwrap().starts_with("run `cargo anneal setup`"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn require_in_gate_settings_turns_a_failure_into_a_failed_check() {
        let dir = crate_dir("settings", true);
        assert_eq!(mode(&dir), Mode::Report);
        std::fs::write(
            dir.join(crate::gate_settings::FILE),
            r#"{ "anneal": "off" }"#,
        )
        .unwrap();
        assert_eq!(mode(&dir), Mode::Off);
        std::fs::write(
            dir.join(crate::gate_settings::FILE),
            r#"{ "anneal": "required" }"#,
        )
        .unwrap();
        assert!(crate::gate_settings::Settings::load(&dir).is_err());
        std::fs::write(
            dir.join(crate::gate_settings::FILE),
            r#"{ "anneal": "require" }"#,
        )
        .unwrap();
        let receipt = r#"{"status":"compiler_failed","phase":"capture","detail":"error[E0308]: mismatched types"}"#;
        let mut notes = Vec::new();
        let c = check_with(
            &dir,
            1,
            mode(&dir),
            Some(fake(&dir, 1, Some(receipt))),
            true,
            &mut notes,
        )
        .unwrap();
        assert!(!c.passed);
        assert_eq!(
            c.detail,
            "failed: compiler_failed in phase `capture`: error[E0308]: mismatched types"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_tainted_pass_is_not_verified() {
        let receipt = serde_json::json!({
            "status": "tainted_crate_verified",
            "taint_reasons": ["sorry_in_proof"]
        });
        assert_eq!(
            classify(Some(0), Some(&receipt), ""),
            Outcome::Failed(
                "tainted_crate_verified: passed only with relaxed checks (sorry_in_proof)".into()
            )
        );
    }
}
