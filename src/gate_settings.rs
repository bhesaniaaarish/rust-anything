//! `gate-settings.json` in a crate: per-function performance budgets, checked against the last
//! `bench` of the same port version, whether hand-written copies of standard-library routines
//! (`stdlib_copies`) fail `gate`, and whether an Anneal result (`anneal`) can fail it.
//!
//! ```json
//! { "budgets": { "slugify": { "max_times_original": 1.0, "max_ms": 0.05 }, "*": { "max_times_original": 2 } },
//!   "block_stdlib_copies": true, "anneal": "require" }
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::bridge::Manifest;
use crate::gate::Check;
use crate::harness::BenchRow;
use crate::state::Stamp;

pub const FILE: &str = "gate-settings.json";
/// The rows the last `bench` printed, stamped with the port version it timed.
pub const LAST_BENCH: &str = ".rust-anything/last-bench.json";
/// The budget key that applies to every function without one of its own.
pub const EVERY: &str = "*";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Per function (or `*` for every function): how slow the port may be.
    #[serde(default)]
    pub budgets: BTreeMap<String, Budget>,
    /// Hand-written copies of standard-library routines the original calls fail `gate` instead
    /// of being listed as notes.
    #[serde(default)]
    pub block_stdlib_copies: bool,
    /// `off`, `report` (the default: a warning) or `require` (a failure fails `gate`).
    #[serde(default)]
    pub anneal: crate::anneal::Mode,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// The port may take at most this many times the original's time per call, bridge included.
    pub max_times_original: Option<f64>,
    /// The port may take at most this many milliseconds per call, bridge included.
    pub max_ms: Option<f64>,
}

impl Settings {
    /// The crate's settings, `None` without a file. A field it does not know is an error, so a
    /// misspelled budget is never skipped.
    pub fn load(crate_dir: &Path) -> Result<Option<Settings>> {
        let path = crate_dir.join(FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(None);
        };
        let settings: Settings =
            serde_json::from_str(&text).with_context(|| format!("reading {FILE}"))?;
        for (name, budget) in &settings.budgets {
            for (field, value) in [
                ("max_times_original", budget.max_times_original),
                ("max_ms", budget.max_ms),
            ] {
                if let Some(v) = value {
                    anyhow::ensure!(
                        v.is_finite() && v > 0.0,
                        "{FILE}: `{field}` of `{name}` must be above 0, not {v}"
                    );
                }
            }
            anyhow::ensure!(
                budget.max_times_original.is_some() || budget.max_ms.is_some(),
                "{FILE}: the budget of `{name}` sets neither `max_times_original` nor `max_ms`"
            );
        }
        Ok(Some(settings))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedBench {
    #[serde(flatten)]
    pub stamp: Stamp,
    pub rows: Vec<BenchRow>,
}

/// Keeps what `bench` measured for `gate`'s budgets, stamped with the port version taken before
/// the run.
pub fn save_bench(crate_dir: &Path, stamp: Stamp, rows: &[BenchRow]) {
    crate::state::save(
        crate_dir,
        LAST_BENCH,
        &serde_json::json!({ "schema": stamp.schema, "at": stamp.at, "port": stamp.port, "rows": rows }),
    );
}

fn check(passed: bool, detail: String, fix: Option<String>) -> Option<Check> {
    Some(Check {
        name: "budgets",
        passed,
        detail,
        fix,
    })
}

/// The `budgets` check: `None` without budgets. It reads the last `bench` of this port version
/// and never runs one; without such a run it passes and says so.
pub fn budgets_check(crate_dir: &Path, manifest: &Manifest) -> Option<Check> {
    let settings = match Settings::load(crate_dir) {
        Ok(Some(settings)) if !settings.budgets.is_empty() => settings,
        Ok(_) => return None,
        Err(e) => {
            return check(
                false,
                format!("{e:#}"),
                Some(format!("fix {FILE} in the crate folder")),
            );
        }
    };
    // Each ported name with the name of its bench row: `bench` times a class as `class <Name>`.
    let ported: Vec<(&str, String)> = manifest
        .exports
        .iter()
        .map(|f| (f.name.as_str(), f.name.clone()))
        .chain(
            manifest
                .classes
                .iter()
                .map(|c| (c.name.as_str(), format!("class {}", c.name))),
        )
        .collect();
    let names: Vec<&str> = ported.iter().map(|(name, _)| *name).collect();
    let unknown: Vec<&str> = settings
        .budgets
        .keys()
        .map(String::as_str)
        .filter(|name| *name != EVERY && !names.contains(name))
        .collect();
    if !unknown.is_empty() {
        return check(
            false,
            format!(
                "{FILE} sets a budget for {}, which this unit does not port (ported: {})",
                unknown
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                names.join(", ")
            ),
            Some(format!("rename or remove those budgets in {FILE}")),
        );
    }
    let bench = crate::app::cli_path(crate_dir);
    let Some(saved) = crate::state::load::<SavedBench>(crate_dir, LAST_BENCH) else {
        return check(
            true,
            format!(
                "not checked: no bench results yet; `rust-anything bench {bench}` times the port and the next gate checks the budgets"
            ),
            None,
        );
    };
    if saved.stamp.port != crate::state::port_version(crate_dir) {
        return check(
            true,
            format!(
                "not checked: the last bench ({}) timed another version of the port; run `rust-anything bench {bench}` again",
                saved.stamp.at
            ),
            None,
        );
    }
    let mut over = Vec::new();
    let mut within = 0;
    let mut untimed = Vec::new();
    for (name, key) in &ported {
        let Some(budget) = settings
            .budgets
            .get(*name)
            .or_else(|| settings.budgets.get(EVERY))
        else {
            continue;
        };
        let Some(row) = saved.rows.iter().find(|r| r.name == *key) else {
            untimed.push(format!("`{name}` (bench has no time for it)"));
            continue;
        };
        if row.failing {
            untimed.push(format!(
                "`{name}` (its cases do not match, so its time is not the port's)"
            ));
            continue;
        }
        let times = row.rust_ns / row.original_ns.max(f64::MIN_POSITIVE);
        let ms = row.rust_ns / 1e6;
        let mut broken = Vec::new();
        if let Some(max) = budget.max_times_original
            && times > max
        {
            broken.push(format!("{times:.2}x the original's time, over {max}x"));
        }
        if let Some(max) = budget.max_ms
            && ms > max
        {
            broken.push(format!("{ms:.4} ms a call, over {max} ms"));
        }
        if broken.is_empty() {
            within += 1;
        } else {
            over.push(format!("`{name}`: {}", broken.join(" and ")));
        }
    }
    let mut detail = if over.is_empty() {
        format!(
            "{} within budget (bench at {})",
            crate::report::count(within, "export"),
            saved.stamp.at
        )
    } else {
        format!(
            "{} over budget (bench at {}):\n{}",
            crate::report::count(over.len(), "export"),
            saved.stamp.at,
            over.join("\n")
        )
    };
    if !untimed.is_empty() {
        detail.push_str(&format!("\nnot checked: {}", untimed.join(", ")));
    }
    let passed = over.is_empty();
    check(
        passed,
        detail,
        (!passed).then(|| {
            format!(
                "make those faster (`rust-anything profile` shows where the time goes), \
                 or raise their budgets in {FILE}, then `rust-anything bench {bench}` and gate again"
            )
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, original_ns: f64, rust_ns: f64, failing: bool) -> BenchRow {
        BenchRow {
            name: name.into(),
            cases: 3,
            original_ns,
            rust_ns,
            speedup: original_ns / rust_ns,
            failing,
            ..Default::default()
        }
    }

    fn crate_with(name: &str, settings: Option<&str>) -> (std::path::PathBuf, Manifest) {
        let root = std::env::temp_dir().join(format!(
            "rust-anything-budgets-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("calc.py"),
            "def slow(s: str) -> str:\n    return s\n\n\ndef fast(s: str) -> str:\n    return s\n\n\n\
             def odd(s: str) -> str:\n    return s\n",
        )
        .unwrap();
        let crate_dir = root.join("rust/calc-rs");
        crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: "calc.py",
            kind: None,
            out: Some(crate_dir.clone()),
            name: Some("calc-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: Default::default(),
        })
        .unwrap();
        if let Some(text) = settings {
            std::fs::write(crate_dir.join(FILE), text).unwrap();
        }
        let manifest = Manifest::load(&crate_dir).unwrap();
        (crate_dir, manifest)
    }

    #[test]
    fn budgets_are_checked_against_the_last_bench_of_this_port_only() {
        let (crate_dir, manifest) = crate_with(
            "bench",
            Some(
                r#"{ "budgets": { "slow": { "max_times_original": 1.5 }, "*": { "max_ms": 0.01 } } }"#,
            ),
        );
        let first = budgets_check(&crate_dir, &manifest).unwrap();
        assert!(first.passed, "{}", first.detail);
        assert!(
            first.detail.contains("no bench results yet"),
            "{}",
            first.detail
        );

        let rows = [
            row("slow", 1_000.0, 2_000.0, false),
            row("fast", 1_000.0, 500.0, false),
            row("odd", 1_000.0, 90_000.0, true),
        ];
        save_bench(&crate_dir, Stamp::new(&crate_dir, "bench"), &rows);
        let over = budgets_check(&crate_dir, &manifest).unwrap();
        assert!(!over.passed, "{}", over.detail);
        assert!(
            over.detail
                .contains("`slow`: 2.00x the original's time, over 1.5x"),
            "{}",
            over.detail
        );
        assert!(!over.detail.contains("`fast`:"), "{}", over.detail);
        assert!(
            over.detail.contains("`odd` (its cases do not match"),
            "{}",
            over.detail
        );
        assert!(over.fix.as_deref().is_some_and(|f| f.contains(FILE)));

        std::fs::write(crate_dir.join("src/port.rs"), "// changed\n").unwrap();
        let stale = budgets_check(&crate_dir, &manifest).unwrap();
        assert!(stale.passed, "{}", stale.detail);
        assert!(
            stale.detail.contains("another version of the port"),
            "{}",
            stale.detail
        );
        let _ = std::fs::remove_dir_all(crate_dir.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_class_is_checked_against_its_bench_row_by_star_and_by_name() {
        let class = crate::ts::exports::ExportedClass {
            name: "Counter".into(),
            file: "calc.py".into(),
            line: 1,
            constructor: Vec::new(),
            methods: Vec::new(),
            blocker: None,
        };
        for (name, budgets) in [
            ("star", r#"{ "*": { "max_times_original": 1 } }"#),
            ("named", r#"{ "Counter": { "max_times_original": 1 } }"#),
        ] {
            let (crate_dir, mut manifest) = crate_with(
                &format!("class-{name}"),
                Some(&format!(r#"{{ "budgets": {budgets} }}"#)),
            );
            manifest.classes.push(class.clone());
            let rows = [
                row("slow", 1_000.0, 500.0, false),
                row("fast", 1_000.0, 500.0, false),
                row("odd", 1_000.0, 500.0, false),
                row("class Counter", 1_000.0, 9_550.0, false),
            ];
            save_bench(&crate_dir, Stamp::new(&crate_dir, "bench"), &rows);
            let over = budgets_check(&crate_dir, &manifest).unwrap();
            assert!(!over.passed, "{name}: {}", over.detail);
            assert!(
                over.detail
                    .contains("`Counter`: 9.55x the original's time, over 1x"),
                "{name}: {}",
                over.detail
            );
            assert!(!over.detail.contains("`slow`:"), "{name}: {}", over.detail);

            let rows = [
                row("slow", 1_000.0, 500.0, false),
                row("fast", 1_000.0, 500.0, false),
                row("odd", 1_000.0, 500.0, false),
                row("class Counter", 1_000.0, 500.0, false),
            ];
            save_bench(&crate_dir, Stamp::new(&crate_dir, "bench"), &rows);
            let fine = budgets_check(&crate_dir, &manifest).unwrap();
            assert!(fine.passed, "{name}: {}", fine.detail);
            if name == "star" {
                assert!(
                    fine.detail.contains("4 exports within budget"),
                    "{}",
                    fine.detail
                );
            }
            let _ = std::fs::remove_dir_all(crate_dir.parent().unwrap().parent().unwrap());
        }
    }

    #[test]
    fn a_misspelled_or_unknown_budget_fails_and_no_file_is_no_check() {
        let (crate_dir, manifest) = crate_with("none", None);
        assert!(budgets_check(&crate_dir, &manifest).is_none());
        for (text, says) in [
            (
                r#"{ "budgets": { "slow": { "max_time_original": 2 } } }"#,
                "unknown field",
            ),
            (r#"{ "budget": {} }"#, "unknown field"),
            (r#"{ "budgets": { "slow": {} } }"#, "sets neither"),
            (
                r#"{ "budgets": { "slow": { "max_ms": 0 } } }"#,
                "must be above 0",
            ),
            (
                r#"{ "budgets": { "gone": { "max_ms": 1 } } }"#,
                "which this unit does not port",
            ),
        ] {
            std::fs::write(crate_dir.join(FILE), text).unwrap();
            let c = budgets_check(&crate_dir, &manifest).unwrap();
            assert!(!c.passed, "{text}");
            assert!(c.detail.contains(says), "{text}: {}", c.detail);
        }
        std::fs::write(crate_dir.join(FILE), r#"{ "block_stdlib_copies": true }"#).unwrap();
        assert!(budgets_check(&crate_dir, &manifest).is_none());
        let _ = std::fs::remove_dir_all(crate_dir.parent().unwrap().parent().unwrap());
    }
}
