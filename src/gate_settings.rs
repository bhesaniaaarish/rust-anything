//! `gate-settings.json` in a crate: function and class performance budgets checked against the last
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
/// The budget key that covers every function or class without its own budget.
pub const EVERY: &str = "*";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// How slow each function or class may be, with `*` covering exports without their own budget.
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
    let targets = budget_targets(manifest);
    if let Some(unknown) = unknown_budget_check(&settings, &targets) {
        return Some(unknown);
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
    let kind = if manifest.classes.is_empty() {
        "function"
    } else {
        "export"
    };
    evaluate_budgets(&settings, &targets, &saved, &bench, kind)
}

struct BudgetTarget<'a> {
    name: &'a str,
    bench_name: std::borrow::Cow<'a, str>,
}

fn budget_targets(manifest: &Manifest) -> Vec<BudgetTarget<'_>> {
    manifest
        .exports
        .iter()
        .map(|f| BudgetTarget {
            name: f.name.as_str(),
            bench_name: std::borrow::Cow::Borrowed(f.name.as_str()),
        })
        .chain(manifest.classes.iter().map(|c| BudgetTarget {
            name: c.name.as_str(),
            bench_name: std::borrow::Cow::Owned(format!("class {}", c.name)),
        }))
        .collect()
}

fn unknown_budget_check(settings: &Settings, targets: &[BudgetTarget<'_>]) -> Option<Check> {
    let names: Vec<&str> = targets.iter().map(|t| t.name).collect();
    let unknown: Vec<&str> = settings
        .budgets
        .keys()
        .map(String::as_str)
        .filter(|name| *name != EVERY && !names.contains(name))
        .collect();
    if unknown.is_empty() {
        return None;
    }
    check(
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
    )
}

fn evaluate_budgets(
    settings: &Settings,
    targets: &[BudgetTarget<'_>],
    saved: &SavedBench,
    bench: &str,
    kind: &str,
) -> Option<Check> {
    let mut over = Vec::new();
    let mut within = 0;
    let mut untimed = Vec::new();
    for target in targets {
        let Some(budget) = settings
            .budgets
            .get(target.name)
            .or_else(|| settings.budgets.get(EVERY))
        else {
            continue;
        };
        let Some(row) = saved
            .rows
            .iter()
            .find(|r| r.name == target.bench_name.as_ref())
        else {
            untimed.push(format!("`{}` (bench has no time for it)", target.name));
            continue;
        };
        if row.failing {
            untimed.push(format!(
                "`{}` (its cases do not match, so its time is not the port's)",
                target.name
            ));
            continue;
        }
        let broken = broken_limits(row, budget);
        if broken.is_empty() {
            within += 1;
        } else {
            over.push(format!("`{}`: {}", target.name, broken.join(" and ")));
        }
    }
    let mut detail = if over.is_empty() {
        format!(
            "{} within budget (bench at {})",
            crate::report::count(within, kind),
            saved.stamp.at
        )
    } else {
        format!(
            "{} over budget (bench at {}):\n{}",
            crate::report::count(over.len(), kind),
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
                "make those {kind}s faster (`rust-anything profile` shows where the time goes), \
                 or raise their budgets in {FILE}, then `rust-anything bench {bench}` and gate again"
            )
        }),
    )
}

fn broken_limits(row: &BenchRow, budget: &Budget) -> Vec<String> {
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
    broken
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
    fn class_budgets_check_the_saved_class_benchmark() {
        let (crate_dir, mut manifest) = crate_with(
            "class-budgets",
            Some(r#"{"budgets":{"*":{"max_times_original":1.0}}}"#),
        );
        manifest.exports.clear();
        manifest.classes = serde_json::from_value(serde_json::json!([{
            "name": "Counter",
            "file": "counter.ts",
            "line": 1,
            "constructor": [],
            "methods": [],
            "blocker": null,
        }]))
        .unwrap();
        save_bench(
            &crate_dir,
            Stamp::new(&crate_dir, "bench"),
            &[row("class Counter", 1000.0, 2500.0, false)],
        );

        let wildcard = budgets_check(&crate_dir, &manifest).unwrap();

        std::fs::write(
            crate_dir.join(FILE),
            r#"{"budgets":{"Counter":{"max_times_original":1.0}}}"#,
        )
        .unwrap();
        let named = budgets_check(&crate_dir, &manifest).unwrap();

        std::fs::write(
            crate_dir.join(FILE),
            r#"{"budgets":{"*":{"max_times_original":1.0},"Counter":{"max_times_original":3.0}}}"#,
        )
        .unwrap();
        let overridden = budgets_check(&crate_dir, &manifest).unwrap();

        let _ = std::fs::remove_dir_all(crate_dir.parent().unwrap().parent().unwrap());

        assert!(!wildcard.passed, "{}", wildcard.detail);
        assert!(
            wildcard.detail.contains("`Counter`: 2.50x"),
            "{}",
            wildcard.detail
        );
        assert!(!named.passed, "{}", named.detail);
        assert!(
            named.detail.contains("`Counter`: 2.50x"),
            "{}",
            named.detail
        );
        assert!(overridden.passed, "{}", overridden.detail);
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
