//! `known-failures.txt`: the recorded cases a port does not match yet, so a port can land a
//! function at a time with `diff` and `gate` passing on what is done.
//!
//! One case per line, `<function> <case>`, where the case is the hash `diff --redact` prints
//! for its arguments. A listed case that fails is a known failure, not a failure. A listed case
//! that no longer fails fails the gate until its line is deleted, so the list only ever shrinks
//! by hand and progress is never silently lost. Each gate also appends its counts to
//! `.rust-anything/progress.jsonl`, which `gate --history` prints.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::harness::{DiffOptions, DiffOutcome};

pub const FILE: &str = "known-failures.txt";
pub const HISTORY: &str = ".rust-anything/progress.jsonl";
/// Runs `progress.jsonl` keeps: older ones are dropped.
pub const HISTORY_RUNS: usize = 100;

const HEADER: &str = "\
# Cases the port does not match yet, one `<function> <case>` per line; the case is the hash
# `rust-anything diff --redact` prints for its arguments. `diff` and `gate` count a listed case
# that fails as a known failure. A listed case that passes fails the gate until its line is
# deleted (`rust-anything diff --prune-known-failures` deletes every such line).
";

/// One line of `known-failures.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Line number, from 1.
    pub line: usize,
    pub name: String,
    pub case: String,
    /// The line as written, without surrounding space.
    pub written: String,
}

impl Entry {
    /// `<function> <case>`, as a baseline keeps it.
    pub fn id(&self) -> String {
        format!("{} {}", self.name, self.case)
    }
}

/// A listed case that did not fail in this run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fixed {
    pub line: usize,
    /// The line to delete, as written: `<function> <case>`.
    pub entry: String,
}

/// Where the port stands: what `gate` and `diff` print next to their verdict.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub passing: usize,
    /// Failing cases listed in `known-failures.txt`.
    pub known_failing: usize,
    /// Failing cases that are not listed.
    pub failing: usize,
    pub total: usize,
    /// Entries in `known-failures.txt`.
    pub listed: usize,
    /// Listed cases that no longer fail: each line has to go.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fixed: Vec<Fixed>,
}

impl Progress {
    /// Hide argument comments in the entries a redacted diff asks the reader to delete.
    pub fn redact(&mut self) {
        for fixed in &mut self.fixed {
            fixed.entry = fixed
                .entry
                .split('#')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_string();
        }
    }

    /// `passing 80, known-failing 15, failing 5 of 100 cases`.
    pub fn line(&self) -> String {
        format!(
            "passing {}, known-failing {}, failing {} of {}",
            self.passing,
            self.known_failing,
            self.failing,
            crate::report::count(self.total, "case")
        )
    }

    /// One message per listed case that no longer fails, naming the line to delete.
    pub fn fixed_lines(&self) -> Vec<String> {
        self.fixed
            .iter()
            .map(|f| {
                format!(
                    "{FILE}:{}: `{}` no longer fails (it passes, or the recording no longer has \
                     it): delete this line",
                    f.line, f.entry
                )
            })
            .collect()
    }
}

/// The entries of `known-failures.txt`, empty when there is none. Blank lines and lines starting
/// with `#` are skipped, and a `#` after an entry starts a comment. Anything else that is not
/// `<function> <16 hex digits>` is refused with its line, as is a case listed twice.
pub fn read(crate_dir: &Path) -> Result<Vec<Entry>> {
    read_list(crate_dir).map(|(_, entries)| entries)
}

/// Keep the exact text for destructive updates, including comments and line endings.
fn read_list(crate_dir: &Path) -> Result<(Option<String>, Vec<Entry>)> {
    let path = crate_dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, Vec::new())),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => bail!(
            "{} is not UTF-8 (UTF-16 from PowerShell?): save it as UTF-8",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let entries = parse(&text).with_context(|| format!("reading {}", path.display()))?;
    Ok((Some(text), entries))
}

pub fn parse(text: &str) -> Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (i, raw) in crate::lang::without_bom(text).lines().enumerate() {
        let line = i + 1;
        let body = raw.split('#').next().unwrap_or_default().trim();
        if body.is_empty() {
            continue;
        }
        let words: Vec<&str> = body.split_whitespace().collect();
        let [name, case] = words[..] else {
            bail!(
                "line {line}: `{body}` is not `<function> <case>` (the case is the 16-digit hash \
                 `diff --redact` prints)"
            );
        };
        if case.len() != 16 || !case.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!(
                "line {line}: `{case}` is not a case hash (16 hex digits, as `diff --redact` prints)"
            );
        }
        let key = (name.to_string(), case.to_ascii_lowercase());
        if let Some(first) = seen.get(&key) {
            bail!("line {line}: `{name} {case}` is listed on line {first} already");
        }
        seen.insert(key.clone(), line);
        entries.push(Entry {
            line,
            name: key.0,
            case: key.1,
            written: raw.trim().to_string(),
        });
    }
    Ok(entries)
}

/// The function (or class) and case hash a mismatch is listed under.
pub fn id(mismatch: &Value) -> (String, String) {
    let name = mismatch["fn"]
        .as_str()
        .or_else(|| mismatch["class"].as_str())
        .unwrap_or_default()
        .to_string();
    (name, crate::mismatch::hash(&mismatch["args"]))
}

/// Absence of a mismatch is evidence of a fix only with complete replay results.
fn require_complete(outcome: &DiffOutcome) -> Result<()> {
    anyhow::ensure!(
        outcome.missing.is_empty()
            && !outcome
                .mismatches
                .iter()
                .any(|m| crate::harness::missing_result(m, &[])),
        "cannot update {FILE} with missing exports or responses. Restore them and rerun diff"
    );
    anyhow::ensure!(
        outcome.not_rerun == 0
            && outcome.mismatches.len() == outcome.failed
            && outcome.passed.checked_add(outcome.failed) == Some(outcome.total),
        "cannot update {FILE} from an incomplete replay ({} skipped cases, {} details for {} failures)",
        outcome.not_rerun,
        outcome.mismatches.len(),
        outcome.failed
    );
    Ok(())
}

/// Counts the mismatches `entries` list as known failures, takes them out of `failed`, marks
/// each with `"known_failure": true` and moves them after the unlisted ones, which are what
/// broke. `outcome.mismatches` must hold every mismatch, not only the first ones.
pub fn apply(outcome: &mut DiffOutcome, entries: &[Entry]) -> Progress {
    let mut progress = Progress {
        listed: entries.len(),
        ..Progress::default()
    };
    if !entries.is_empty() {
        let index: HashMap<(String, String), usize> = entries
            .iter()
            .enumerate()
            .map(|(n, e)| ((e.name.clone(), e.case.clone()), n))
            .collect();
        let mut used = vec![false; entries.len()];
        for m in &mut outcome.mismatches {
            if !crate::harness::missing_result(m, &outcome.missing)
                && let Some(&n) = index.get(&id(m))
            {
                used[n] = true;
                progress.known_failing += 1;
                m["known_failure"] = Value::Bool(true);
            }
        }
        outcome
            .mismatches
            .sort_by_key(|m| m.get("known_failure").is_some());
        if progress.known_failing > 0 {
            let unmarked = outcome
                .mismatches
                .partition_point(|m| m.get("known_failure").is_none());
            outcome.groups = crate::mismatch::group_mismatches(&outcome.mismatches[..unmarked]);
        }
        if require_complete(outcome).is_ok() {
            progress.fixed = entries
                .iter()
                .zip(&used)
                .filter(|(_, u)| !**u)
                .map(|(e, _)| Fixed {
                    line: e.line,
                    entry: e.written.clone(),
                })
                .collect();
        } else if used.contains(&false) {
            outcome.notes.push(format!(
                "Incomplete replay. Unmatched entries in {FILE} could not be confirmed as fixed."
            ));
        }
    }
    outcome.failed = outcome.failed.saturating_sub(progress.known_failing);
    progress.passing = outcome.passed;
    progress.failing = outcome.failed;
    progress.total = outcome.total;
    progress
}

/// What `diff` does to `known-failures.txt` besides reading it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Update {
    #[default]
    Read,
    /// `--write-known-failures`: list every case failing now, replacing the list.
    Write,
    /// `--prune-known-failures`: delete the entries that no longer fail.
    Prune,
}

/// `harness::diff` with `known-failures.txt` applied to every mismatch before the list is cut to
/// the first ones.
pub fn diff(opts: &DiffOptions) -> Result<(DiffOutcome, Progress)> {
    let (mut outcome, progress, _) = diff_updating(opts, Update::Read, &[])?;
    crate::harness::shown_only(&mut outcome);
    Ok((outcome, progress))
}

/// [`diff`] that writes or prunes the list first, as `update` says, and says what it changed.
/// Every mismatch is kept. With `functions`, only their cases are compared and only their
/// entries are counted.
pub fn diff_updating(
    opts: &DiffOptions,
    update: Update,
    functions: &[String],
) -> Result<(DiffOutcome, Progress, Option<String>)> {
    if update != Update::Read && !functions.is_empty() {
        bail!(
            "`--write-known-failures` and `--prune-known-failures` compare every case: leave out `--fn`"
        );
    }
    let _lock = crate::fuzz::RecordingLock::take_recovered(&std::path::absolute(opts.crate_dir)?)?;
    let (before, mut entries) = read_list(opts.crate_dir)?;
    let mut outcome = crate::harness::diff_keeping_all(opts, functions)?;
    anyhow::ensure!(
        read_list(opts.crate_dir)?.0 == before,
        "{FILE} changed while diff was running. Review the file and rerun diff"
    );
    if update == Update::Prune {
        require_complete(&outcome)?;
    }
    let mut said = None;
    if update == Update::Write {
        let n = write(opts.crate_dir, &outcome)?;
        said = Some(if n == 0 {
            format!("no case fails: {FILE} removed")
        } else {
            format!(
                "wrote {} to {FILE}",
                crate::report::count(n, "failing case")
            )
        });
        entries = read(opts.crate_dir)?;
    }
    if !functions.is_empty() {
        entries.retain(|e| {
            functions.iter().any(|f| {
                e.name == *f
                    || e.name
                        .strip_prefix(f.as_str())
                        .is_some_and(|rest| rest.starts_with('.'))
            })
        });
    }
    let mut progress = apply(&mut outcome, &entries);
    if update == Update::Prune {
        let n = prune(opts.crate_dir, &progress.fixed)?;
        said = Some(if n == 1 {
            format!("deleted 1 entry that no longer fails from {FILE}")
        } else {
            format!("deleted {n} entries that no longer fail from {FILE}")
        });
        progress.listed -= n;
        progress.fixed.clear();
    }
    Ok((outcome, progress, said))
}

/// A short look at a case's arguments for the comment after its entry.
fn preview(name: &str, args: &Value) -> String {
    const MAX: usize = 60;
    let inner = match args {
        Value::Array(items) => items
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    };
    let mut text = format!("{name}({inner})");
    if text.chars().count() > MAX {
        text = text.chars().take(MAX).collect::<String>() + "...";
    }
    text.replace(['\n', '\r'], " ")
}

/// The text of a list holding every failing case in `mismatches`, each once.
pub fn listing(mismatches: &[Value]) -> (String, usize) {
    let mut text = HEADER.to_string();
    let mut seen = std::collections::HashSet::new();
    for m in mismatches {
        let (name, case) = id(m);
        if name.is_empty() || name.contains(char::is_whitespace) || name.contains('#') {
            continue;
        }
        if seen.insert((name.clone(), case.clone())) {
            text.push_str(&format!(
                "{name} {case}  # {}\n",
                preview(&name, &m["args"])
            ));
        }
    }
    (text, seen.len())
}

/// Writes every case failing in `outcome` (which must hold every mismatch) to
/// `known-failures.txt`, replacing what it held; removes the file when nothing fails. Returns
/// how many cases it lists.
pub fn write(crate_dir: &Path, outcome: &DiffOutcome) -> Result<usize> {
    require_complete(outcome)?;
    anyhow::ensure!(
        outcome.left_out.is_empty(),
        "cannot replace {FILE} from a filtered replay"
    );
    let path = crate_dir.join(FILE);
    let (text, n) = listing(&outcome.mismatches);
    if n == 0 {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("removing {}", path.display()));
            }
            _ => return Ok(0),
        }
    }
    crate::setup::write(&path, &text)?;
    Ok(n)
}

/// Deletes the lines of `fixed` from `known-failures.txt`, keeping every other line and comment.
pub fn prune(crate_dir: &Path, fixed: &[Fixed]) -> Result<usize> {
    if fixed.is_empty() {
        return Ok(0);
    }
    let path = crate_dir.join(FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let current: HashMap<_, _> = parse(&text)?
        .into_iter()
        .map(|e| (e.line, e.written))
        .collect();
    anyhow::ensure!(
        fixed.iter().all(|f| current.get(&f.line) == Some(&f.entry)),
        "{FILE} changed before pruning. Review the file and rerun diff"
    );
    let drop: std::collections::HashSet<usize> = fixed.iter().map(|f| f.line).collect();
    let kept: String = text
        .split_inclusive('\n')
        .enumerate()
        .filter(|(i, _)| !drop.contains(&(i + 1)))
        .map(|(_, l)| l)
        .collect();
    crate::setup::write(&path, &kept)?;
    Ok(drop.len())
}

/// One gate run in `progress.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// UTC, to the second.
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub passing: usize,
    pub known_failing: usize,
    pub failing: usize,
    pub total: usize,
    /// The gate's verdict.
    pub passed: bool,
}

impl Run {
    fn same_counts(&self, other: &Run) -> bool {
        (
            &self.commit,
            self.passing,
            self.known_failing,
            self.failing,
            self.total,
            self.passed,
        ) == (
            &other.commit,
            other.passing,
            other.known_failing,
            other.failing,
            other.total,
            other.passed,
        )
    }
}

/// The stored runs, oldest first; a line that does not parse is skipped. A file that is there but
/// cannot be read is an error, not an empty history: reading it as empty made the next gate run
/// write the file without every run it could not see.
fn stored(crate_dir: &Path) -> Result<Vec<Run>> {
    let path = crate_dir.join(HISTORY);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => bail!(
            "{} is not UTF-8 (UTF-16 from PowerShell?): save it as UTF-8",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    Ok(crate::lang::without_bom(&text)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

/// The runs in `progress.jsonl`, oldest first; a line that does not parse is skipped.
pub fn history(crate_dir: &Path) -> Result<Vec<Run>> {
    stored(crate_dir)
}

/// Appends `run` to `progress.jsonl`. A run with the same commit and counts as the last one
/// replaces it, and only the last [`HISTORY_RUNS`] are kept, so the file stays small.
pub fn append(crate_dir: &Path, run: Run) -> Result<()> {
    let mut runs = stored(crate_dir)?;
    match runs.last_mut() {
        Some(last) if last.same_counts(&run) => *last = run,
        _ => runs.push(run),
    }
    let keep = runs.len().saturating_sub(HISTORY_RUNS);
    runs.drain(..keep);
    let path = crate_dir.join(HISTORY);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = String::new();
    for r in &runs {
        text.push_str(&serde_json::to_string(r)?);
        text.push('\n');
    }
    crate::setup::write(&path, &text)
}

/// The history as `gate --history --json` prints it.
#[derive(Debug, Serialize)]
pub struct History {
    pub schema: String,
    pub file: String,
    pub runs: Vec<Run>,
}

pub fn history_report(crate_dir: &Path) -> Result<History> {
    Ok(History {
        schema: crate::state::schema("gate-history"),
        file: HISTORY.to_string(),
        runs: history(crate_dir)?,
    })
}

/// The runs as a table, oldest first, and the change from the first to the last.
pub fn history_text(h: &History) -> String {
    use std::fmt::Write as _;
    if h.runs.is_empty() {
        return format!(
            "no gate runs in {} yet: each `rust-anything gate` adds one\n",
            h.file
        );
    }
    let mut out = format!(
        "{} in {} (oldest first)\n",
        crate::report::count(h.runs.len(), "gate run"),
        h.file
    );
    let _ = writeln!(
        out,
        "{:<20}  {:<7}  {:>7}  {:>13}  {:>7}  {:>5}  gate",
        "at", "commit", "passing", "known-failing", "failing", "total"
    );
    for r in &h.runs {
        let commit = r
            .commit
            .as_deref()
            .map_or_else(|| "-".to_string(), |c| c.chars().take(7).collect());
        let _ = writeln!(
            out,
            "{:<20}  {:<7}  {:>7}  {:>13}  {:>7}  {:>5}  {}",
            r.at,
            commit,
            r.passing,
            r.known_failing,
            r.failing,
            r.total,
            if r.passed { "passed" } else { "failed" }
        );
    }
    if let (Some(first), Some(last)) = (h.runs.first(), h.runs.last())
        && h.runs.len() > 1
    {
        let _ = writeln!(
            out,
            "passing {} -> {} of {}, known-failing {} -> {}",
            first.passing, last.passing, last.total, first.known_failing, last.known_failing
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mismatch(name: &str, args: Value) -> Value {
        json!({ "fn": name, "args": args, "expected": {"ok": 1}, "actual": {"ok": 2} })
    }

    fn line_for(name: &str, args: Value) -> String {
        format!("{name} {}", crate::mismatch::hash(&args))
    }

    fn temp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ra-known-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_skips_comments_and_refuses_what_is_not_an_entry() {
        let ok = parse("# header\n\nf 0123456789abcdef  # f(1)\nC.m 0123456789ABCDEF\n").unwrap();
        assert_eq!(
            ok,
            vec![
                Entry {
                    line: 3,
                    name: "f".into(),
                    case: "0123456789abcdef".into(),
                    written: "f 0123456789abcdef  # f(1)".into(),
                },
                Entry {
                    line: 4,
                    name: "C.m".into(),
                    case: "0123456789abcdef".into(),
                    written: "C.m 0123456789ABCDEF".into(),
                },
            ]
        );
        let err = format!("{:#}", parse("f\n").unwrap_err());
        assert!(
            err.contains("line 1") && err.contains("<function> <case>"),
            "{err}"
        );
        let err = format!("{:#}", parse("f 12 extra\n").unwrap_err());
        assert!(err.contains("line 1"), "{err}");
        let err = format!("{:#}", parse("f nothex000000000\n").unwrap_err());
        assert!(err.contains("not a case hash"), "{err}");
        let err = format!(
            "{:#}",
            parse("f 0123456789abcdef\nf 0123456789abcdef\n").unwrap_err()
        );
        assert!(err.contains("line 2") && err.contains("line 1"), "{err}");
    }

    #[test]
    fn listed_failures_are_known_and_listed_passes_are_fixed() {
        let mut outcome = DiffOutcome {
            total: 10,
            passed: 6,
            failed: 4,
            mismatches: vec![
                mismatch("f", json!([1])),
                mismatch("f", json!([2])),
                mismatch("g", json!(["x"])),
                mismatch("f", json!([1])),
            ],
            ..Default::default()
        };
        let entries = parse(&format!(
            "{}\n{}\n{}\n",
            line_for("f", json!([1])),
            line_for("g", json!(["x"])),
            line_for("g", json!(["gone"])),
        ))
        .unwrap();
        let p = apply(&mut outcome, &entries);
        assert_eq!(
            (p.passing, p.known_failing, p.failing, p.total, p.listed),
            (6, 3, 1, 10, 3)
        );
        assert_eq!(outcome.failed, 1);
        assert_eq!(
            p.fixed,
            vec![Fixed {
                line: 3,
                entry: line_for("g", json!(["gone"]))
            }]
        );
        assert_eq!(outcome.mismatches[0]["args"], json!([2]), "unlisted first");
        assert!(outcome.mismatches[0].get("known_failure").is_none());
        assert_eq!(outcome.mismatches[1]["known_failure"], true);
        let msg = &p.fixed_lines()[0];
        assert!(
            msg.starts_with("known-failures.txt:3: `g ") && msg.contains("delete this line"),
            "{msg}"
        );
        assert_eq!(
            p.line(),
            "passing 6, known-failing 3, failing 1 of 10 cases"
        );
    }

    #[test]
    fn no_list_changes_nothing() {
        let mut outcome = DiffOutcome {
            total: 2,
            passed: 1,
            failed: 1,
            mismatches: vec![mismatch("f", json!([1]))],
            ..Default::default()
        };
        let p = apply(&mut outcome, &[]);
        assert_eq!((p.failing, p.known_failing, p.listed), (1, 0, 0));
        assert!(outcome.mismatches[0].get("known_failure").is_none());
    }

    #[test]
    fn a_class_scenario_is_listed_under_its_class() {
        let m = json!({ "fn": "Counter", "args": [[1], [{"method": "inc", "args": []}]] });
        assert_eq!(id(&m).0, "Counter");
        let only_class = json!({ "class": "Counter", "args": [] });
        assert_eq!(id(&only_class).0, "Counter");
    }

    #[test]
    fn incomplete_replay_does_not_prove_a_listed_failure_is_fixed() {
        let dir = temp("incomplete");
        let line = line_for("f", json!([1]));
        std::fs::write(dir.join(FILE), &line).unwrap();
        let entries = read(&dir).unwrap();
        for mut out in [
            DiffOutcome {
                total: 1,
                failed: 1,
                missing: vec!["f".into()],
                ..Default::default()
            },
            DiffOutcome {
                total: 1,
                passed: 1,
                not_rerun: 1,
                ..Default::default()
            },
            DiffOutcome {
                total: 2,
                failed: 2,
                mismatches: vec![mismatch("g", json!([]))],
                ..Default::default()
            },
        ] {
            assert!(write(&dir, &out).is_err());
            assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), line);
            assert!(apply(&mut out, &entries).fixed.is_empty());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pruning_checks_the_text_at_every_line_before_removing_any() {
        let dir = temp("shifted");
        let first = line_for("f", json!([1]));
        let second = line_for("g", json!([2]));
        let list = format!("{first}\n{second}\n");
        std::fs::write(dir.join(FILE), &list).unwrap();
        let fixed = [
            Fixed {
                line: 1,
                entry: first.clone(),
            },
            Fixed {
                line: 2,
                entry: first,
            },
        ];
        assert!(prune(&dir, &fixed).is_err());
        assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), list);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn write_lists_each_failing_case_once_and_prune_keeps_the_rest() {
        let dir = temp("write");
        let outcome = DiffOutcome {
            total: 3,
            failed: 3,
            mismatches: vec![
                mismatch("f", json!([1])),
                mismatch("f", json!([1])),
                mismatch("g", json!(["long".repeat(40)])),
            ],
            ..Default::default()
        };
        assert_eq!(write(&dir, &outcome).unwrap(), 2);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(
            text.starts_with("# Cases the port does not match yet"),
            "{text}"
        );
        assert!(text.contains(&format!("{}  # f(1)\n", line_for("f", json!([1])))));
        assert!(text.contains("..."), "{text}");
        let entries = read(&dir).unwrap();
        assert_eq!(entries.len(), 2);
        let fixed = vec![Fixed {
            line: entries[0].line,
            entry: entries[0].written.clone(),
        }];
        assert_eq!(prune(&dir, &fixed).unwrap(), 1);
        let left = read(&dir).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "g");
        assert!(
            std::fs::read_to_string(dir.join(FILE))
                .unwrap()
                .starts_with("# Cases")
        );
        assert_eq!(write(&dir, &DiffOutcome::default()).unwrap(), 0);
        assert!(!dir.join(FILE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn run(passing: usize, commit: &str) -> Run {
        Run {
            at: "2026-12-09T10:00:00Z".into(),
            commit: Some(commit.into()),
            passing,
            known_failing: 10 - passing,
            failing: 0,
            total: 10,
            passed: true,
        }
    }

    /// A `progress.jsonl` that is there but cannot be read is not "no runs yet": reading it as
    /// empty made the next gate run write the file without every run it could not see.
    #[test]
    fn append_keeps_a_history_it_cannot_read() {
        let dir = temp("history-unreadable");
        append(&dir, run(2, "a")).unwrap();
        let path = dir.join(HISTORY);
        let text = std::fs::read_to_string(&path).unwrap();
        // Not UTF-8, as a file written by PowerShell's `>` on Windows: `read_to_string` fails
        // with `InvalidData`, which is not the file being absent.
        let mut misencoded = vec![0xff, 0xfe];
        misencoded.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, &misencoded).unwrap();
        let appended = append(&dir, run(5, "b"));
        let after = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let err = appended.err().map(|e| format!("{e:#}")).unwrap_or_default();
        assert!(err.contains("UTF-8"), "{err}");
        assert_eq!(
            after, misencoded,
            "append wrote over the history it could not read"
        );
    }

    #[test]
    fn gate_history_reports_an_unreadable_history_instead_of_no_runs() {
        let dir = temp("history-unreadable-report");
        append(&dir, run(2, "a")).unwrap();
        let path = dir.join(HISTORY);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut misencoded = vec![0xff, 0xfe];
        misencoded.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, &misencoded).unwrap();
        let err = history_report(&dir).expect_err("an unreadable history was reported as no runs");
        assert!(format!("{err:#}").contains("UTF-8"), "{err:#}");
        assert_eq!(std::fs::read(&path).unwrap(), misencoded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_keeps_the_first_run_when_the_file_starts_with_a_utf8_bom() {
        let dir = temp("history-bom");
        append(&dir, run(2, "a")).unwrap();
        let path = dir.join(HISTORY);
        let mut with_bom = b"\xef\xbb\xbf".to_vec();
        with_bom.extend(std::fs::read(&path).unwrap());
        std::fs::write(&path, with_bom).unwrap();

        let runs = history(&dir).unwrap();
        append(&dir, run(5, "b")).unwrap();
        let after = history(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(runs, vec![run(2, "a")]);
        assert_eq!(after, vec![run(2, "a"), run(5, "b")]);
    }

    #[test]
    fn history_folds_repeated_runs_and_keeps_the_last_ones() {
        let dir = temp("history");
        append(&dir, run(2, "a")).unwrap();
        let mut again = run(2, "a");
        again.at = "2026-12-09T11:00:00Z".into();
        append(&dir, again.clone()).unwrap();
        assert_eq!(history(&dir).unwrap(), vec![again]);
        append(&dir, run(5, "b")).unwrap();
        assert_eq!(history(&dir).unwrap().len(), 2);
        for n in 0..HISTORY_RUNS + 5 {
            append(&dir, run(n % 10, &n.to_string())).unwrap();
        }
        assert_eq!(history(&dir).unwrap().len(), HISTORY_RUNS);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn history_text_truncates_a_commit_by_characters() {
        let h = History {
            schema: "rust-anything/gate-history@1".into(),
            file: HISTORY.into(),
            runs: vec![run(1, "éééé")],
        };
        let text = history_text(&h);
        assert!(text.contains("éééé"), "{text}");
    }

    #[test]
    fn history_text_shows_the_trend() {
        let h = History {
            schema: "rust-anything/gate-history@1".into(),
            file: HISTORY.into(),
            runs: vec![run(2, "0123456789"), run(7, "abcdef0123")],
        };
        let text = history_text(&h);
        assert!(text.contains("0123456"), "{text}");
        assert!(!text.contains("01234567 "), "{text}");
        assert!(
            text.contains("passing 2 -> 7 of 10, known-failing 8 -> 3"),
            "{text}"
        );
        let empty = History {
            runs: Vec::new(),
            ..h
        };
        assert!(history_text(&empty).starts_with("no gate runs"));
    }
}
