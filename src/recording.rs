//! What a recording was made from, and the differences from it a port is allowed to keep.
//!
//! `record` saves a fingerprint of the original's unit (`recorded-from.json`): when the original
//! changes later, `diff` and `gate` say the recording is stale instead of passing against old
//! behavior. `known-diffs.jsonl` lists recorded cases where the port is meant to differ, each
//! with the Rust result it gives and why; any other difference still fails, and so does an entry
//! that no longer happens, so the list cannot outlive the differences it explains.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::bridge::Manifest;
use crate::harness::DiffOutcome;
use crate::walk::Canonical;

pub const RECORDED_FROM: &str = "recorded-from.json";
pub const KNOWN_DIFFS: &str = "known-diffs.jsonl";

/// The line `diff` prints when a `known-diffs.jsonl` entry accepts some of the cases: they are
/// not counted as exact matches.
pub fn accepted_line(passed: usize, total: usize, accepted: usize) -> String {
    format!(
        "{}/{} cases match exactly, {} more accepted as {} ({})",
        passed - accepted.min(passed),
        total,
        accepted,
        if accepted == 1 {
            "a known difference"
        } else {
            "known differences"
        },
        KNOWN_DIFFS
    )
}

/// How `fingerprint` finds the files it covers, saved as `closure` in `recorded-from.json`. 2:
/// each file once, by its real path, through relative imports, tsconfig `paths` and workspace
/// packages (`gate::with_local_imports`). A recording without the field was fingerprinted by
/// rust-anything 5.2 or earlier, which followed only relative TS/JS imports and hashed each file
/// under every path it was reached by (`legacy_fingerprint`).
pub(crate) const CLOSURE: u64 = 2;

/// The words of every problem that says the recording no longer describes the original, so a
/// caller that sorts problems (`map`, the MCP failure codes) finds both kinds.
pub(crate) const CHANGED: &str = "changed since it was recorded";
pub(crate) const UNCOVERED: &str = "the recording's fingerprint does not cover";

/// Whether `problem` says the recording must be made again because the original is not what was
/// recorded, or not all of it was fingerprinted.
pub(crate) fn is_stale_problem(problem: &str) -> bool {
    problem.contains(CHANGED) || problem.contains(UNCOVERED)
}

/// FNV-1a over the unit's files (relative path and contents, in path order): stable across Rust
/// versions and platforms, unlike `DefaultHasher`.
pub fn fingerprint(m: &Manifest) -> Option<(String, usize)> {
    snapshot(m).map(|s| (s.hash, s.files))
}

/// Key in `recorded-from.json`: the original's files the recorded cases ran, by their path from
/// the repository root, from V8 coverage (TS/JS). The fingerprint covers them with the files the
/// import walk finds, and `gate`'s `size` counts them.
pub(crate) const RAN: &str = "ran";

/// What `record` keeps of the original's unit: the FNV-1a `fingerprint`, which recordings have
/// always carried, and the SHA-256 of each file, so a stale recording names the files that
/// changed and a change that keeps the 64-bit fingerprint is still seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub hash: String,
    pub files: usize,
    /// SHA-256 of each file as the original wrote it, by its path from the repository root.
    pub digests: std::collections::BTreeMap<String, String>,
}

/// Key under which `recorded-from.json` keeps [`Snapshot::digests`].
const FILE_DIGESTS: &str = "file_sha256";

/// The unit's files and what they hold now; `None` when the unit is not there or a file of it
/// cannot be read.
pub fn snapshot(m: &Manifest) -> Option<Snapshot> {
    snapshot_with(m, &[])
}

/// [`snapshot`] that also covers `ran`, files the recording ran that the import walk may not
/// reach.
fn snapshot_with(m: &Manifest, ran: &[std::path::PathBuf]) -> Option<Snapshot> {
    // What the unit imports from the rest of the repository is part of what the recording shows.
    let mut files = crate::harness::imported_closure(m, unit_files(m)?);
    if !ran.is_empty() {
        let walked: std::collections::HashSet<std::path::PathBuf> = files
            .iter()
            .map(|f| f.canonical().unwrap_or_else(|_| f.clone()))
            .collect();
        files.extend(ran.iter().filter(|f| !walked.contains(*f)).cloned());
    }
    hash_files(m, files)
}

/// The unit as it is now, over the files `saved` (a parsed `recorded-from.json`) says the
/// recording ran too.
fn saved_snapshot(m: &Manifest, saved: &Value) -> Option<Snapshot> {
    snapshot_with(m, &ran_in(saved, m))
}

/// The files `saved` lists under [`RAN`] that still exist, by their real paths.
fn ran_in(saved: &Value, m: &Manifest) -> Vec<std::path::PathBuf> {
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    saved[RAN]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|f| root.join(f).canonical().ok())
        .filter(|f| f.starts_with(&root) && f.is_file())
        .collect()
}

/// The original's files the recorded cases ran, as `record` saved them from V8 coverage; `None`
/// for a recording that saved none (another language, or made before they were saved).
pub fn ran_files(crate_dir: &Path, m: &Manifest) -> Option<Vec<std::path::PathBuf>> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(crate_dir.join(RECORDED_FROM)).ok()?).ok()?;
    saved[RAN].as_array()?;
    Some(ran_in(&saved, m))
}

/// The files of the original that V8 coverage in `dir` (`NODE_V8_COVERAGE`) shows code ran in:
/// under the repository root, not under `node_modules` or in a Rust crate (the driver `record`
/// writes, another unit's bindings), in the unit's language. Real paths, sorted.
pub fn node_ran(dir: &Path, m: &Manifest) -> Vec<std::path::PathBuf> {
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let mut out = std::collections::BTreeSet::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(report) = std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            continue;
        };
        for script in report["result"].as_array().into_iter().flatten() {
            let ran = script["functions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|f| {
                    f["ranges"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|r| r["count"].as_u64().is_some_and(|n| n > 0))
                });
            let Some(path) = script["url"]
                .as_str()
                .filter(|_| ran)
                .and_then(|u| crate::walk::file_url_path(u, &root))
                .and_then(|p| Path::new(&p).canonical().ok())
            else {
                continue;
            };
            let Ok(rel) = path.strip_prefix(&root) else {
                continue;
            };
            let in_crate = path
                .ancestors()
                .skip(1)
                .take_while(|a| *a != root && a.starts_with(&root))
                .any(|a| a.join("Cargo.toml").is_file());
            let language = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| m.language.extensions().contains(&e));
            if language && !in_crate && !rel.components().any(|c| c.as_os_str() == "node_modules") {
                out.insert(path);
            }
        }
    }
    out.into_iter().collect()
}

/// `before`, the snapshot `record` took before the cases ran, over `ran` too. A file of `before`
/// keeps the digest it had then, so a change made while the cases ran is stale at the next check.
pub(crate) fn with_ran(m: &Manifest, before: Snapshot, ran: &[std::path::PathBuf]) -> Snapshot {
    if ran.is_empty() {
        return before;
    }
    let Some(mut after) = snapshot_with(m, ran) else {
        return before;
    };
    for (file, digest) in &before.digests {
        if let Some(d) = after.digests.get_mut(file) {
            d.clone_from(digest);
        }
    }
    after
}

/// How `recorded-from.json` lists `ran`: by path from the repository root.
pub(crate) fn ran_keys(m: &Manifest, ran: &[std::path::PathBuf]) -> Vec<String> {
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    ran.iter()
        .map(|f| digest_key(f.strip_prefix(&root).unwrap_or(f)))
        .collect()
}

/// The files of `ran` the import walk does not reach from the unit, by path from the root.
pub(crate) fn unwalked(m: &Manifest, ran: &[std::path::PathBuf]) -> Vec<String> {
    let Some(unit) = unit_files(m) else {
        return Vec::new();
    };
    let walked: std::collections::HashSet<std::path::PathBuf> =
        crate::harness::imported_closure(m, unit)
            .into_iter()
            .map(|f| f.canonical().unwrap_or(f))
            .collect();
    let missing: Vec<std::path::PathBuf> = ran
        .iter()
        .filter(|f| !walked.contains(*f))
        .cloned()
        .collect();
    ran_keys(m, &missing)
}

/// The unit's own files: the file, or every file under the folder.
fn unit_files(m: &Manifest) -> Option<Vec<std::path::PathBuf>> {
    let unit = m.root.join(&m.unit);
    if unit.is_file() {
        Some(vec![unit])
    } else if unit.is_dir() {
        Some(
            crate::walk::filtered(&unit, |e| {
                !matches!(
                    e.file_name().to_str(),
                    Some("node_modules" | "target" | ".git" | "__pycache__")
                )
            })
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(|e| e.into_path())
            .collect(),
        )
    } else {
        None
    }
}

fn hash_files(m: &Manifest, mut files: Vec<std::path::PathBuf>) -> Option<Snapshot> {
    files.sort();
    // TS/JS files come by their real path, the others as the root spells them.
    let real_root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let mut digests = std::collections::BTreeMap::new();
    for file in &files {
        let relative = file
            .strip_prefix(&m.root)
            .or_else(|_| file.strip_prefix(&real_root))
            .unwrap_or(file);
        eat(relative.to_string_lossy().replace('\\', "/").as_bytes());
        eat(&[0]);
        let bytes = original_bytes(file)?;
        eat(&bytes);
        eat(&[0]);
        digests.insert(digest_key(relative), sha256_hex(&bytes));
    }
    Some(Snapshot {
        hash: format!("{hash:016x}"),
        files: files.len(),
        digests,
    })
}

/// How a file is named in [`Snapshot::digests`]: its path from the repository root with `/`,
/// `.` and `..` resolved, as a person would write it. A file outside the root (a unit given
/// through `..`) keeps only its name: `recorded-from.json` is committed, and a path on this
/// machine must not reach it.
fn digest_key(relative: &Path) -> String {
    use std::path::Component;
    if relative.has_root() {
        let name = relative
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return format!("(outside the repository)/{name}");
    }
    let mut parts: Vec<String> = Vec::new();
    for c in relative.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|p| p != "..") {
                    parts.pop();
                } else {
                    parts.push("..".into());
                }
            }
            other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
        }
    }
    parts.join("/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The files that differ between the digests `record` saved and the unit as it is now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FileChanges {
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl FileChanges {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

/// What changed in the unit's files since `record`, from the digests `recorded-from.json` keeps;
/// `None` for a recording made before they were kept, or one whose digests are not readable.
pub fn file_changes(saved: &Value, now: &Snapshot) -> Option<FileChanges> {
    let then = saved.get(FILE_DIGESTS)?.as_object()?;
    let mut changes = FileChanges::default();
    for (file, digest) in &now.digests {
        match then.get(file).map(Value::as_str) {
            None => changes.added.push(file.clone()),
            Some(Some(was)) if was == digest => {}
            // A digest that is not text is not this file's.
            Some(_) => changes.changed.push(file.clone()),
        }
    }
    changes.removed = then
        .keys()
        .filter(|f| !now.digests.contains_key(*f))
        .cloned()
        .collect();
    Some(changes)
}

/// The stale-recording problem: the unit changed since `record`, and which of its files did when
/// the recording kept their digests. A file outside the unit is marked `(imported)`: the recording
/// covers what the unit imports, so a change there makes it stale too.
fn stale_reason(m: &Manifest, crate_dir: &Path, changes: Option<&FileChanges>) -> String {
    const SHOWN: usize = 5;
    let unit = digest_key(Path::new(&m.unit));
    let name = |file: &String| {
        if *file == unit || file.starts_with(&format!("{unit}/")) {
            file.clone()
        } else {
            format!("{file} (imported)")
        }
    };
    let list = |what: &str, files: &[String]| -> Option<String> {
        if files.is_empty() {
            return None;
        }
        let mut shown: Vec<String> = files.iter().take(SHOWN).map(name).collect();
        if files.len() > SHOWN {
            shown.push(format!("{} more", files.len() - SHOWN));
        }
        Some(format!("{what} {}", shown.join(", ")))
    };
    let which = changes
        .map(|c| {
            [
                list("changed:", &c.changed),
                list("added:", &c.added),
                list("removed:", &c.removed),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ")
        })
        .filter(|w| !w.is_empty())
        .map_or_else(String::new, |w| format!(" ({w})"));
    format!(
        "{} changed since it was recorded{which}: re-run `rust-anything record {}` so the port is \
         checked against what the original does now",
        m.unit,
        crate::app::cli_path(crate_dir)
    )
}

/// Whether the unit is no longer what `saved` (the parsed `recorded-from.json`) recorded: the
/// fingerprint differs, or a file's digest does.
fn stale_against(saved: &Value, now: &Snapshot, m: &Manifest, crate_dir: &Path) -> Option<String> {
    let changes = file_changes(saved, now);
    let differs = saved["fingerprint"].as_str() != Some(now.hash.as_str())
        || changes.as_ref().is_some_and(|c| !c.is_empty());
    if !differs {
        return None;
    }
    if let Some(verdict) = legacy_verdict(saved, m, &crate::app::cli_path(crate_dir)) {
        return verdict;
    }
    Some(stale_reason(m, crate_dir, changes.as_ref()))
}

/// The fingerprint rust-anything 5.2 and earlier took of a TS/JS unit, to read a recording it
/// made: relative imports only, each file under every path it was reached by (an import cycle
/// between two folders repeats a file until the path is too long to open).
fn legacy_fingerprint(m: &Manifest) -> Option<(String, usize)> {
    hash_files(m, legacy_closure(&m.root, unit_files(m)?)).map(|s| (s.hash, s.files))
}

/// The import walk of rust-anything 5.2 and earlier, kept as it was so the fingerprints it gave
/// can still be checked. Not for anything new: `gate::with_local_imports` is the walk.
fn legacy_closure(root: &Path, files: Vec<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    const TRIES: &[&str] = &[
        "",
        ".ts",
        ".tsx",
        ".mts",
        ".cts",
        ".js",
        ".mjs",
        ".cjs",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.mjs",
    ];
    let resolve = |from: &Path, spec: &str| -> Option<PathBuf> {
        let base = from.parent()?.join(spec);
        let stem = base.with_extension("");
        let js_to_ts = matches!(
            base.extension().and_then(|e| e.to_str()),
            Some("js" | "mjs" | "cjs")
        );
        TRIES
            .iter()
            .map(|t| PathBuf::from(format!("{}{t}", base.display())))
            .chain(js_to_ts.then(|| stem.with_extension("ts")))
            .find(|p| p.is_file())
    };
    let mut seen: std::collections::BTreeSet<PathBuf> = files.into_iter().collect();
    let mut todo: Vec<PathBuf> = seen.iter().cloned().collect();
    while let Some(file) = todo.pop() {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for import in crate::ts::scan::scan(&file.to_string_lossy(), &text).imports {
            if !import.specifier.starts_with('.') || import.type_only {
                continue;
            }
            if let Some(found) = resolve(&file, &import.specifier)
                && found.starts_with(root)
                && !found.components().any(|c| c.as_os_str() == "node_modules")
                && seen.insert(found.clone())
            {
                todo.push(found);
            }
        }
    }
    seen.into_iter().collect()
}

/// The verdict on a recording fingerprinted by an older rust-anything (no `closure`), checked the
/// way it was fingerprinted: when nothing it covered changed, it still stands, unless the unit
/// imports files that fingerprint never covered. `None` when the recording is not such a one.
fn legacy_verdict(saved: &Value, m: &Manifest, dir: &str) -> Option<Option<String>> {
    let recorded = saved["fingerprint"].as_str().unwrap_or_default();
    if saved["closure"].is_null()
        && m.language == crate::lang::Lang::Ts
        && legacy_fingerprint(m).is_some_and(|(legacy, _)| legacy == recorded)
    {
        let covered: std::collections::BTreeSet<std::path::PathBuf> =
            unit_files(m).map_or_else(Default::default, |files| {
                legacy_closure(&m.root, files)
                    .into_iter()
                    .filter_map(|p| p.canonical().ok())
                    .collect()
            });
        let real_root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
        let uncovered: Vec<String> = unit_files(m)
            .map(|files| crate::harness::imported_closure(m, files))
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !covered.contains(p))
            .map(|p| {
                p.strip_prefix(&real_root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        if uncovered.is_empty() {
            return Some(None);
        }
        const SHOWN: usize = 3;
        let mut names = uncovered
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if uncovered.len() > SHOWN {
            names.push_str(&format!(" and {} more", uncovered.len() - SHOWN));
        }
        return Some(Some(format!(
            "{} imports {} through tsconfig `paths` or workspace packages that {UNCOVERED} \
             ({names}): it was recorded by an older rust-anything. Re-run `rust-anything record \
             {dir}` so a change to them is noticed",
            m.unit,
            crate::report::count(uncovered.len(), "file"),
        )));
    }
    None
}

/// The file as the original wrote it: without any block `enable` put there, this unit's or
/// another's whose file it imports, so switching a unit on or off never makes a recording look
/// stale (`disable` restores the file byte for byte). The last block goes first, as `disable`
/// in the reverse order of `enable` does.
fn original_bytes(file: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file).ok()?;
    match String::from_utf8(bytes) {
        Ok(text) => Some(strip_enable_blocks(text).into_bytes()),
        Err(err) => Some(err.into_bytes()),
    }
}

/// UTF-8 source of `file` as the original wrote it, without any `enable` block.
pub(crate) fn original_text(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(strip_enable_blocks(text))
}

/// Like `original_text`, plus the number of lines removed by stripping `enable` blocks.
pub(crate) fn original_text_with_shift(file: &Path) -> Option<(String, usize)> {
    let raw = std::fs::read_to_string(file).ok()?;
    let raw_lines = raw.lines().count();
    let orig = strip_enable_blocks(raw);
    let shift = raw_lines.saturating_sub(orig.lines().count());
    Some((orig, shift))
}

pub(crate) fn strip_enable_blocks(mut text: String) -> String {
    while let Some(owner) = last_block_owner(&text)
        && let Some(restored) = crate::enable::remove(&text, &owner)
    {
        text = restored;
    }
    text
}

/// The crate whose `enable` block starts last in `text`.
fn last_block_owner(text: &str) -> Option<String> {
    const START: &str = ">>> rust-anything: ";
    text.lines().rev().find_map(|line| {
        let after = &line[line.find(START)? + START.len()..];
        Some(after.split_once(" is on.")?.0.to_string())
    })
}

/// FNV-1a over the first `n` lines of `cases.jsonl`, each with its line end.
pub(crate) fn cases_hash(text: &str, n: usize) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for line in text.lines().take(n) {
        for b in line.bytes().chain(*b"\n") {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// What the original ran under when it was recorded: the program its harness starts (or compiles
/// it with) and the first line that program prints about its version. `record` saves it as
/// `runtime` in `recorded-from.json`. `None` when the program does not run or prints nothing.
pub fn runtime_identity(lang: crate::lang::Lang) -> Option<Value> {
    if lang == crate::lang::Lang::Ts
        && let Some(node) = node_identity()
    {
        return Some(node);
    }
    let (program, args) = runtime_program(lang)?;
    let banner = crate::doctor::probe(&program, args)?;
    (!banner.is_empty()).then(|| {
        let name = if lang == crate::lang::Lang::Python {
            std::path::Path::new(&program)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| program.to_string_lossy().into_owned())
        } else {
            program.to_string_lossy().into_owned()
        };
        json!({ "program": name, "version": banner })
    })
}

const NODE_IDENTITY: &str = "const v = process.versions; let l = null; try { l = \
    Intl.DateTimeFormat().resolvedOptions().locale } catch {} console.log(JSON.stringify({ \
    version: process.version, v8: v.v8, icu: v.icu, unicode: v.unicode, tz: v.tz, cldr: v.cldr, \
    intl_locale: l }))";

fn node_identity() -> Option<Value> {
    let out = crate::process::output(
        std::process::Command::new("node").args(["-e", NODE_IDENTITY]),
        crate::process::QUICK,
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let text = out.stdout_text();
    let found: Value = serde_json::from_str(text.lines().last()?).ok()?;
    let version = found["version"].as_str().filter(|v| v.starts_with('v'))?;
    let mut identity = json!({ "program": "node", "version": version });
    for key in ["v8", "icu", "unicode", "tz", "cldr", "intl_locale"] {
        if let Some(v) = found[key].as_str() {
            identity[key] = json!(v);
        }
    }
    Some(identity)
}

const LOCALE_VARIABLES: [&str; 4] = ["LC_ALL", "LC_CTYPE", "LC_MESSAGES", "LANG"];

pub fn locale() -> Value {
    locale_of(|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
}

fn locale_of(var: impl Fn(&str) -> Option<String>) -> Value {
    Value::Object(
        LOCALE_VARIABLES
            .iter()
            .map(|name| ((*name).to_string(), json!(var(name))))
            .collect(),
    )
}

/// The program each harness runs the original with, and the arguments that print its version.
fn runtime_program(
    lang: crate::lang::Lang,
) -> Option<(std::ffi::OsString, &'static [&'static str])> {
    use crate::lang::Lang;
    Some(match lang {
        Lang::Ts => ("node".into(), &["--version"]),
        Lang::Python => (crate::harness_py::python().ok()?, &["--version"]),
        Lang::C => (crate::harness_c::compiler().into(), &["--version"]),
        Lang::Go => ("go".into(), &["version"]),
        Lang::Ruby => ("ruby".into(), &["--version"]),
        Lang::Java | Lang::Kotlin => ("java".into(), &["-version"]),
        Lang::Php => ("php".into(), &["--version"]),
        Lang::Csharp => ("dotnet".into(), &["--version"]),
        Lang::Powershell => ("pwsh".into(), &["--version"]),
        Lang::Swift => (crate::harness_swift::swiftc().into(), &["--version"]),
    })
}

/// The note for a recording made under another runtime than `now`, or `None` when they agree or
/// either is unknown. Not a failure: most results do not depend on the version, and a port is
/// usually checked on the machine that recorded it. When one does (Unicode tables, `Intl`, sort
/// stability, float printing), a mismatch would otherwise be blamed on the port.
fn runtime_note(saved: &Value, now: Option<&Value>, crate_dir: &Path) -> Option<String> {
    let was = saved.get("runtime")?;
    let (was_program, was_version) = (was["program"].as_str()?, was["version"].as_str()?);
    let now = now?;
    let (program, version) = (now["program"].as_str()?, now["version"].as_str()?);
    if (was_program, was_version) == (program, version) {
        return data_note(was, now, crate_dir);
    }
    Some(format!(
        "the recording was made under `{was_program}` ({was_version}) and this run uses \
         `{program}` ({version}): a mismatch may come from the runtime rather than the port. Record \
         again under the runtime the app runs on (`rust-anything record {}`) to compare like with \
         like",
        crate::app::cli_path(crate_dir)
    ))
}

fn data_note(was: &Value, now: &Value, crate_dir: &Path) -> Option<String> {
    let differ: Vec<String> = [
        ("icu", "ICU"),
        ("unicode", "Unicode"),
        ("tz", "tz data"),
        ("cldr", "CLDR"),
    ]
    .iter()
    .filter_map(|(key, name)| {
        let (a, b) = (was[key].as_str()?, now[key].as_str()?);
        (a != b).then(|| format!("{name} {a} -> {b}"))
    })
    .collect();
    if differ.is_empty() {
        return None;
    }
    Some(format!(
        "the recording was made under `{}` {} with other data than this run's ({}): a mismatch in \
         text, case folding, `Intl` or dates may come from that rather than the port. Record again \
         here (`rust-anything record {}`) to compare like with like",
        was["program"].as_str().unwrap_or_default(),
        was["version"].as_str().unwrap_or_default(),
        differ.join(", "),
        crate::app::cli_path(crate_dir)
    ))
}

pub fn runtime_mismatch(crate_dir: &Path, m: &Manifest) -> Option<String> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(crate_dir.join(RECORDED_FROM)).ok()?).ok()?;
    saved.get("runtime")?;
    runtime_note(&saved, runtime_identity(m.language).as_ref(), crate_dir)
}

/// Where the machine's zone is kept when `TZ` names none.
const LOCALTIME: &str = "/etc/localtime";

/// What decides the time zone of the original and the port when this process starts them: `TZ`
/// exactly as the environment holds it (`null` when it is unset, `""` when it is set but empty),
/// `UTC` for a crate whose clock is pinned (`pin::apply` sets it), and, where `TZ` is unset, the
/// zone the machine is set to (`machine_zone`). `record` saves it as `time_zone` in
/// `recorded-from.json`, and `verify` compares it with the zone of the run that reads the
/// recording.
pub fn time_zone(crate_dir: &Path) -> Value {
    zone_of(
        matches!(crate::pin::load(crate_dir), Ok(Some(_))),
        std::env::var_os("TZ").map(|v| v.to_string_lossy().into_owned()),
        Path::new(LOCALTIME),
    )
}

/// [`time_zone`] from what it reads: whether the clock is pinned, `TZ`, and the machine's zone
/// file.
fn zone_of(pinned: bool, tz: Option<String>, localtime: &Path) -> Value {
    if pinned {
        return json!({ "TZ": "UTC", "pinned": true });
    }
    // Only an unset `TZ` sends the runtimes to the machine's zone. An empty one is a setting of
    // its own: UTC named `Universal` to the C library, and to ICU a zone named "", which Node
    // calls `Etc/Unknown` at UTC's offset, whatever `/etc/localtime` says.
    let unset = tz.is_none();
    let mut zone = json!({ "TZ": tz });
    if unset && let Some(machine) = machine_zone(localtime) {
        zone["localtime"] = machine;
    }
    zone
}

/// The zone `localtime` sets: the name after `zoneinfo/` in the target of the link it usually is
/// (`/usr/share/zoneinfo/Europe/Berlin`, macOS's `/var/db/timezone/zoneinfo/...`), the target
/// itself when it has no such part, `sha256:<digest>` of a regular file (a copied zone file, as
/// in many container images), and `null` when there is no file (UTC, to the C library and ICU
/// alike). `None` on Windows, which keeps the zone in the registry: there only `TZ` is compared.
fn machine_zone(localtime: &Path) -> Option<Value> {
    if !cfg!(unix) {
        return None;
    }
    if let Ok(target) = std::fs::read_link(localtime) {
        let target = target.to_string_lossy();
        let name = target.rsplit_once("zoneinfo/").map_or(&*target, |(_, n)| n);
        return Some(json!(name));
    }
    Some(match std::fs::read(localtime) {
        Ok(bytes) => json!(format!("sha256:{}", sha256_hex(&bytes))),
        Err(_) => Value::Null,
    })
}

/// A saved or current [`time_zone`] for a person.
fn describe_zone(zone: &Value) -> String {
    if zone["pinned"] == json!(true) {
        return "UTC (the clock is pinned)".into();
    }
    let machine = match zone.get("localtime") {
        None => "the zone Windows is set to".to_string(),
        Some(Value::Null) => format!("UTC (no {LOCALTIME})"),
        Some(Value::String(s)) => match s.strip_prefix("sha256:") {
            Some(digest) => format!(
                "the zone in {LOCALTIME}, a copied zone file (sha256 {}...)",
                &digest[..digest.len().min(12)]
            ),
            None => format!("`{s}` ({LOCALTIME})"),
        },
        Some(other) => other.to_string(),
    };
    match zone["TZ"].as_str() {
        Some("") => "`TZ` set but empty".into(),
        Some(tz) => format!("`TZ={tz}`"),
        None => format!("{machine}, `TZ` unset"),
    }
}

/// What to set `TZ` to so that a run is in the zone `zone` describes, when there is one: `""` for a
/// `TZ` that was set but empty.
fn zone_name(zone: &Value) -> Option<String> {
    match zone["TZ"].as_str() {
        Some(tz) => Some(tz.to_string()),
        None => match zone.get("localtime") {
            Some(Value::Null) => Some("UTC".into()),
            Some(Value::String(s)) if !s.starts_with("sha256:") => Some(s.clone()),
            _ => None,
        },
    }
}

/// Whether `zone` is UTC under a name every runtime reads alike: `TZ` set to `UTC` or `Etc/UTC`
/// (with or without the leading `:`), or unset on a machine whose zone is one of them or that has
/// no zone file (the C library and ICU then both run in UTC, and Node names it `UTC`). `TZ=UTC` in
/// a script on a machine set to `Etc/UTC` is one zone, and a note about it would teach people to
/// skip the note. No other name counts: an empty `TZ` is printed as `GMT+00:00` by Node, `GMT` as
/// Greenwich Mean Time, and `UCT`, `Universal` or `Zulu` as themselves by the C library where their
/// zone files are not installed (Ubuntu 24.04 without `tzdata-legacy`).
fn reads_as_utc(zone: &Value) -> bool {
    let utc = |name: &str| matches!(name.strip_prefix(':').unwrap_or(name), "UTC" | "Etc/UTC");
    match &zone["TZ"] {
        Value::String(tz) => utc(tz),
        Value::Null => match zone.get("localtime") {
            Some(Value::Null) => true,
            Some(Value::String(machine)) => utc(machine),
            _ => false,
        },
        _ => false,
    }
}

/// The note for a recording made in another time zone than `now`, or for one that does not say
/// which zone it was made in. Not a failure (DECISIONS R8): most units never read local time, and
/// for one that does, a port that follows the zone is right to differ from a recording made in
/// another one; failing would blame the port, and passing in silence would hide the reason.
fn zone_note(saved: &Value, now: &Value, crate_dir: &Path) -> Option<String> {
    let dir = crate::app::cli_path(crate_dir);
    let was = match saved.get("time_zone") {
        None => {
            return Some(format!(
                "the recording does not say which time zone it was made in (it is older than \
                 `record` saving it), so a run in another zone cannot be told apart from it; this \
                 run is in {}. Record again (`rust-anything record {dir}`) to have the zone compared",
                describe_zone(now)
            ));
        }
        Some(Value::Null) => {
            return Some(
                "the recording does not say which time zone the original ran in, so a run in \
                 another zone cannot be told apart from it"
                    .into(),
            );
        }
        Some(was) => was,
    };
    let same = was.get("TZ") == now.get("TZ") && was.get("localtime") == now.get("localtime");
    if same || (reads_as_utc(was) && reads_as_utc(now)) {
        return None;
    }
    let again = format!("record again here (`rust-anything record {dir}`)");
    let like = match zone_name(was) {
        None => again,
        Some(name) if name.is_empty() => {
            format!("run with `TZ` set but empty to compare like with like, or {again}")
        }
        Some(name) => {
            format!("run with `TZ` set to `{name}` to compare like with like, or {again}")
        }
    };
    Some(format!(
        "the recording was made in {} and this run is in {}: a result that reads local time may \
         differ because of the zone rather than the port; {like}",
        describe_zone(was),
        describe_zone(now)
    ))
}

/// Where the unit, or a file it imports, reads or sets a date in the machine's time zone, as
/// `file:line` from the root: the local `Date` getters and setters, `new Date(y, m, ...)`,
/// `Date.parse` and `new Date(string)` (what the TS/JS scan counts as `DateParsing`). Empty for
/// the other languages, whose scans count local time with the clock.
pub fn local_time_reads(m: &Manifest) -> Vec<String> {
    if m.language != crate::lang::Lang::Ts {
        return Vec::new();
    }
    let Some(files) = unit_files(m) else {
        return Vec::new();
    };
    let real_root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let mut files = crate::harness::imported_closure(m, files);
    files.sort();
    let mut reads = Vec::new();
    for file in &files {
        let Some(text) = original_bytes(file).and_then(|b| String::from_utf8(b).ok()) else {
            continue;
        };
        let facts = crate::ts::scan::scan(&file.to_string_lossy(), &text);
        let Some(lines) = facts.risks.get(&crate::risks::Risk::DateParsing) else {
            continue;
        };
        // The scan lists a line once per read on it: `new Date(s).getHours()` is two.
        let mut lines = lines.clone();
        lines.sort_unstable();
        lines.dedup();
        let relative = file
            .strip_prefix(&m.root)
            .or_else(|_| file.strip_prefix(&real_root))
            .unwrap_or(file);
        let key = digest_key(relative);
        reads.extend(lines.iter().map(|line| format!("{key}:{line}")));
    }
    reads
}

/// The note `gate` adds for a unit that reads local time: every recorded case ran in the one
/// zone `record` saved, so a port that ignores the zone matches them all (docs/pitfalls.md, "A
/// recording made in UTC could not see the time zone").
pub fn one_zone_note(crate_dir: &Path, m: &Manifest) -> Option<String> {
    let reads = local_time_reads(m);
    let first = reads.first()?;
    let saved: Option<Value> = std::fs::read_to_string(crate_dir.join(RECORDED_FROM))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let zone = match saved.as_ref().and_then(|s| s.get("time_zone")) {
        Some(zone) if !zone.is_null() => describe_zone(zone),
        _ => "a zone the recording does not name".into(),
    };
    let more = match reads.len() {
        1 => String::new(),
        n => format!(" and {} more", n - 1),
    };
    Some(format!(
        "the unit reads local time ({first}{more}) and every recorded case ran in one time zone \
         ({zone}), so a port that ignores the zone matches them all. Record and diff it with \
         `TZ` set to other zones too: one with summer time and an offset that is not whole hours \
         (`America/St_Johns`) and one where midnight falls in a gap (`America/Santiago`), with \
         inputs at their changes of offset"
    ))
}

/// Saves the fingerprint of the original next to `cases.jsonl`, with how much of it the recorded
/// cases ran when that was measured, and the recorded cases' own hash.
pub fn save_fingerprint(crate_dir: &Path, m: &Manifest, coverage: Option<&Value>) -> Result<()> {
    let Some(snapshot) = snapshot(m) else {
        return Ok(());
    };
    save_recorded_from(crate_dir, m, &snapshot, coverage, json!({}))
}

/// Writes `recorded-from.json` in one step: the `snapshot` of the unit (taken before the
/// recording ran: its fingerprint and each file's digest), the comparison settings, the time zone
/// the original ran in, the hash of `cases.jsonl` as it is now, the coverage, and the fields of
/// `counts` (`generated`, `dropped`; `"time_zone": null` where the original ran on another
/// machine). A reader sees the old file or the whole new one.
pub(crate) fn save_recorded_from(
    crate_dir: &Path,
    m: &Manifest,
    snapshot: &Snapshot,
    coverage: Option<&Value>,
    counts: Value,
) -> Result<()> {
    let path = crate_dir.join(RECORDED_FROM);
    let mut saved = json!({
        "unit": m.unit,
        "files": snapshot.files,
        "fingerprint": snapshot.hash,
        FILE_DIGESTS: snapshot.digests,
        "closure": CLOSURE,
    });
    // What the comparison allowed when the recording was made: a later change to either setting
    // (a hand edit of rust-anything.json) fails `verify` instead of loosening every diff.
    saved["loosened"] = json!({
        "float_tolerance": m.float_tolerance,
        "ignore_key_order": m.ignore_key_order,
        "messages": m.messages,
    });
    saved["time_zone"] = time_zone(crate_dir);
    saved["locale"] = locale();
    if let Ok(text) = std::fs::read_to_string(crate_dir.join(crate::harness::CASES)) {
        let n = text.lines().count();
        saved["cases"] = json!(n);
        saved["cases_hash"] = json!(cases_hash(&text, n));
    }
    if let Some(c) = coverage {
        saved["coverage"] = c.clone();
    }
    if let Value::Object(fields) = counts {
        for (key, value) in fields {
            saved[key] = value;
        }
    }
    write_recorded_from(crate_dir, &path, &saved)
}

fn write_recorded_from(crate_dir: &Path, path: &Path, saved: &Value) -> Result<()> {
    let tmp = crate_dir.join(format!(".{RECORDED_FROM}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(saved)? + "\n")
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
    pub cwd: std::path::PathBuf,
}

pub fn save_invocation(crate_dir: &Path, args: &[String], cwd: &Path) -> Result<()> {
    let path = crate_dir.join(RECORDED_FROM);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut saved: Value =
        serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
    saved["invocation"] = json!({
        "args": args,
        "cwd": folder_from(crate_dir, cwd),
    });
    write_recorded_from(crate_dir, &path, &saved)
}

fn folder_from(base: &Path, to: &Path) -> String {
    use std::path::Component;
    let from: Vec<Component> = base.components().collect();
    let to_parts: Vec<Component> = to.components().collect();
    let common = from
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let rooted = |c: &Component| matches!(c, Component::Prefix(_) | Component::RootDir);
    if from.iter().take(common).filter(|c| rooted(c)).count()
        < from.iter().filter(|c| rooted(c)).count()
    {
        return to.to_string_lossy().into_owned();
    }
    let mut parts: Vec<String> =
        std::iter::repeat_n("..".to_string(), from.len() - common).collect();
    parts.extend(
        to_parts[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

pub fn saved_invocation(crate_dir: &Path) -> Result<Invocation> {
    let dir = crate::app::cli_path(crate_dir);
    let path = crate_dir.join(RECORDED_FROM);
    let saved: Option<Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let Some(saved) = saved else {
        anyhow::bail!(
            "{} is missing or unreadable, so there is no `record` to run again: run \
             `rust-anything record {dir}` with the flags you mean",
            path.display()
        );
    };
    let invocation = &saved["invocation"];
    let args: Option<Vec<String>> = invocation["args"]
        .as_array()
        .and_then(|a| a.iter().map(|v| v.as_str().map(str::to_string)).collect());
    let (Some(args), Some(cwd)) = (args, invocation["cwd"].as_str()) else {
        anyhow::bail!(
            "{} does not say how the recording was made (it was made by an older rust-anything, \
             through MCP or `go`): run `rust-anything record {dir}` with the flags you mean, and \
             `--again` repeats them from then on",
            path.display()
        );
    };
    Ok(Invocation {
        args,
        cwd: crate_dir.join(cwd),
    })
}

/// The coverage `record` saved: `{"lines", "reached", "files": [{"file", "lines", "reached",
/// "missed"}]}`.
pub fn saved_coverage(crate_dir: &Path) -> Option<Value> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(crate_dir.join(RECORDED_FROM)).ok()?).ok()?;
    saved.get("coverage").filter(|c| c.is_object()).cloned()
}

/// One line for a person: how much of the original the recorded cases ran, and where they
/// did not reach.
pub fn coverage_line(c: &Value) -> Option<String> {
    let lines = c["lines"].as_u64()?;
    let reached = c["reached"].as_u64()?;
    if lines == 0 {
        return None;
    }
    let mut files: Vec<&Value> = c["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["missed"].as_str().is_some_and(|m| !m.is_empty()))
        .collect();
    files.sort_by_key(|f| {
        std::cmp::Reverse(
            f["lines"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(f["reached"].as_u64().unwrap_or(0)),
        )
    });
    let mut missed: Vec<String> = files
        .iter()
        .take(4)
        .map(|f| {
            format!(
                "{}: {}",
                f["file"].as_str().unwrap_or("?"),
                f["missed"].as_str().unwrap_or_default()
            )
        })
        .collect();
    if files.len() > 4 {
        missed.push(format!(
            "{}, listed in {RECORDED_FROM}",
            crate::report::count(files.len() - 4, "more file")
        ));
    }
    // `{:.0}` rounds 99.9% up to `100%`, which reads as full coverage while a line never ran:
    // below 100 the share is floored, and it only prints `100%` when every line ran.
    // A one-line unit reads "1 line", like every other count (issue #855).
    let mut line = format!(
        "the recorded cases ran {reached} of the original's {} ({})",
        crate::report::count(lines as usize, "line"),
        percent(reached, lines)
    );
    if !missed.is_empty() {
        line.push_str(&format!(
            "; never ran: {} (add inputs that reach them, e.g. `record --from-tests`)",
            missed.join("; ")
        ));
    }
    Some(line)
}

/// A whole-number share that never says `100%` unless the counts are equal.
fn percent(reached: u64, lines: u64) -> String {
    if reached >= lines {
        return "100%".into();
    }
    // u128: `reached * 100` in u64 would overflow on a hand-edited record near the top of the range.
    format!("{}%", u128::from(reached) * 100 / u128::from(lines.max(1)))
}

/// Line coverage of the unit's files from the V8 coverage Node writes to `dir`
/// (`NODE_V8_COVERAGE`). A line counts when it has code; it was reached when any of its code ran
/// in any of the record runs. Files Node transformed (not only stripped of types) are left out,
/// since V8's offsets then point into the transformed text.
pub fn node_coverage(dir: &Path, m: &Manifest) -> Option<Value> {
    let mut unit: Vec<std::path::PathBuf> = m
        .exports
        .iter()
        .map(|f| m.root.join(&f.file))
        .chain(m.classes.iter().map(|c| m.root.join(&c.file)))
        .collect();
    unit.sort();
    unit.dedup();
    // `canonical`, not `canonicalize`: on Windows the latter gives `\\?\C:\...`, which no
    // `file:///C:/...` URL in the report would match.
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let aliases = crate::harness::unit_aliases(m);
    let mut files: Vec<std::path::PathBuf> =
        crate::gate::with_local_imports(&m.root, &aliases, unit)
            .into_iter()
            .filter_map(|p| p.canonical().ok())
            .chain(node_ran(dir, m))
            .collect();
    files.sort();
    files.dedup();
    let reports: Vec<Value> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok())
        .collect();
    if reports.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let (mut total, mut total_reached) = (0u64, 0u64);
    for path in files {
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let real = &path;
        let units: usize = text.encode_utf16().count();
        let mut ran = vec![false; units];
        let mut seen = false;
        for report in &reports {
            let transformed = report["source-map-cache"]
                .as_object()
                .is_some_and(|c| c.keys().any(|url| same_file(url, real)));
            if transformed {
                continue;
            }
            for script in report["result"].as_array().into_iter().flatten() {
                if !script["url"].as_str().is_some_and(|u| same_file(u, real)) {
                    continue;
                }
                seen = true;
                let mut counts = vec![0u64; units];
                for f in script["functions"].as_array().into_iter().flatten() {
                    for r in f["ranges"].as_array().into_iter().flatten() {
                        let (Some(s), Some(e), Some(n)) = (
                            r["startOffset"].as_u64(),
                            r["endOffset"].as_u64(),
                            r["count"].as_u64(),
                        ) else {
                            continue;
                        };
                        let (s, e) = (s as usize, (e as usize).min(units));
                        if s < e {
                            counts[s..e].fill(n);
                        }
                    }
                }
                for (r, c) in ran.iter_mut().zip(&counts) {
                    *r |= *c > 0;
                }
            }
        }
        if !seen {
            continue;
        }
        let mut lines: Vec<(usize, bool, bool)> = Vec::new();
        let (mut line, mut code, mut hit) = (1usize, false, false);
        let mut at = 0usize;
        for ch in text.chars() {
            if ch == '\n' {
                lines.push((line, code, hit));
                (line, code, hit) = (line + 1, false, false);
            } else if !ch.is_whitespace() {
                code = true;
                hit |= ran.get(at).copied().unwrap_or(false);
            }
            at += ch.len_utf16();
        }
        lines.push((line, code, hit));
        let code_lines: Vec<(usize, bool)> = lines
            .into_iter()
            .filter(|(_, code, _)| *code)
            .map(|(n, _, hit)| (n, hit))
            .collect();
        let reached = code_lines.iter().filter(|(_, hit)| *hit).count() as u64;
        total += code_lines.len() as u64;
        total_reached += reached;
        out.push(json!({
            "file": file,
            "lines": code_lines.len(),
            "reached": reached,
            "missed": spans(code_lines.iter().filter(|(_, hit)| !hit).map(|(n, _)| *n)),
        }));
    }
    (!out.is_empty()).then(|| json!({ "lines": total, "reached": total_reached, "files": out }))
}

/// Line coverage of the unit's files from the reports the Python driver writes to `dir`, one per
/// record run (`python-<pid>.json`: for each file, the lines that hold code and the ones the cases
/// ran). A line counts as reached when any run reached it.
pub fn python_coverage(dir: &Path, m: &Manifest) -> Option<Value> {
    use std::collections::{BTreeMap, BTreeSet};
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let mut files: BTreeMap<String, (BTreeSet<u64>, BTreeSet<u64>)> = BTreeMap::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("python-") {
            continue;
        }
        let Some(report) = std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            continue;
        };
        for (path, f) in report.as_object().into_iter().flatten() {
            let path = Path::new(path);
            let file = path
                .strip_prefix(&root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let (lines, reached) = files.entry(file).or_default();
            let numbers = |key: &str| {
                f[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .collect::<Vec<u64>>()
            };
            lines.extend(numbers("lines"));
            reached.extend(numbers("reached"));
        }
    }
    let (mut total, mut total_reached) = (0u64, 0u64);
    let mut out = Vec::new();
    for (file, (lines, reached)) in files {
        let reached: BTreeSet<u64> = reached.intersection(&lines).copied().collect();
        total += lines.len() as u64;
        total_reached += reached.len() as u64;
        out.push(json!({
            "file": file,
            "lines": lines.len(),
            "reached": reached.len(),
            "missed": spans(lines.difference(&reached).map(|n| *n as usize)),
        }));
    }
    (!out.is_empty()).then(|| json!({ "lines": total, "reached": total_reached, "files": out }))
}

/// Whether a V8 `file://` URL names `real`. On Windows the URL is `file:///C:/...`, so the slash
/// before the drive letter goes (`walk::file_url_path`) and `/` and `\` compare as separators.
fn same_file(url: &str, real: &Path) -> bool {
    crate::walk::file_url_path(url, real).is_some_and(|p| Path::new(&p) == real)
}

fn spans(lines: impl Iterator<Item = usize>) -> String {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for n in lines {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == n => *end = n,
            _ => out.push((n, n)),
        }
    }
    out.iter()
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}-{b}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why the recording no longer describes the original, if it does not: the unit's files changed
/// since `record`, named when the recording kept their digests. `None` when they did not, or
/// when there is nothing to compare (a recording made before fingerprints, or the original not at
/// hand).
pub fn stale(crate_dir: &Path, m: &Manifest) -> Option<String> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(crate_dir.join(RECORDED_FROM)).ok()?).ok()?;
    saved["fingerprint"].as_str()?;
    stale_against(&saved, &saved_snapshot(m, &saved)?, m, crate_dir)
}

/// Why `cases.jsonl` is no longer what `record` wrote, if it is not: its recorded lines were
/// edited or removed. Cases appended after them (`fuzz --keep`) are fine. `None` for a recording
/// made before cases were hashed.
pub fn cases_tampered(crate_dir: &Path) -> Option<String> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(crate_dir.join(RECORDED_FROM)).ok()?).ok()?;
    let n = usize::try_from(saved["cases"].as_u64()?).ok()?;
    let hash = saved["cases_hash"].as_str()?;
    let text = std::fs::read_to_string(crate_dir.join(crate::harness::CASES)).unwrap_or_default();
    (text.lines().count() < n || cases_hash(&text, n) != hash).then(|| {
        format!(
            "{} changed since `record` wrote it: its {} recorded lines were edited or removed \
             (appending cases is fine); record again instead of editing the recording",
            crate::harness::CASES,
            n
        )
    })
}

/// What `verify` found out about a recording.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct Verification {
    /// Reasons the recording cannot be trusted; any one fails the caller.
    pub problems: Vec<String>,
    /// Things the verdict must say although they do not fail it (a legacy recording, a check
    /// that could not run).
    pub notes: Vec<String>,
    /// Recorded cases in `cases.jsonl`.
    pub cases: usize,
    /// Cases `record` asked the generator for and cases it could not record, when `record` said
    /// (`generated` and `dropped` in `recorded-from.json`; `None` in an older recording).
    pub generated: Option<u64>,
    pub dropped: Option<u64>,
    /// The recording is marked as one made before fingerprints, so the stale and edit checks did
    /// not run.
    pub legacy: bool,
    #[serde(skip)]
    pub(crate) minimized: Option<Minimization>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Minimization {
    pub(crate) from: usize,
    pub(crate) dropped: usize,
    pub(crate) recorded_cases: usize,
}

#[derive(serde::Deserialize)]
struct MinimizedReceipt {
    from: usize,
    dropped: usize,
    from_hash: String,
    to_hash: String,
}

impl MinimizedReceipt {
    fn matches_current_hash(&self, current_hash: &str) -> bool {
        !current_hash.is_empty()
            && self.to_hash == current_hash
            && self.from_hash.len() == current_hash.len()
            && !self.from_hash.eq_ignore_ascii_case(current_hash)
            && self.from_hash.as_bytes().iter().all(u8::is_ascii_hexdigit)
    }
}

fn parse_minimized(saved: &serde_json::Value, current_hash: &str) -> Option<Minimization> {
    let receipt: MinimizedReceipt = serde_json::from_value(saved.get("minimized")?.clone()).ok()?;
    let recorded_cases = saved
        .get("cases")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())?;
    receipt
        .matches_current_hash(current_hash)
        .then_some(Minimization {
            from: receipt.from,
            dropped: receipt.dropped,
            recorded_cases,
        })
}

impl Verification {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    pub(crate) fn minimized_from(&self, before: usize) -> Option<Minimization> {
        if !self.ok() || self.legacy {
            return None;
        }
        let min = self.minimized?;
        if min.from != before || min.dropped == 0 {
            return None;
        }
        let retained = min.from.checked_sub(min.dropped)?;
        (retained == self.cases && min.recorded_cases == self.cases).then_some(min)
    }

    /// The problems as one error text for a command that refuses to go on.
    pub fn refusal(&self) -> String {
        self.problems.join("\n")
    }
}

/// What a caller allows `verify` to let through, each of which the verdict then prints.
#[derive(Debug, Default, Clone, Copy)]
pub struct VerifyOptions {
    /// Also fail an exported function or class with no recorded case (gate, enable).
    pub per_export: bool,
    /// `record` dropped this many cases and the caller has looked at them
    /// (`gate --accept-dropped N`).
    pub accept_dropped: Option<u64>,
    /// Compare the runtime the recording was made under with the one on this machine now, and
    /// note a difference (`diff`, `gate`). Off where the check would start a program per crate
    /// for nothing the caller prints (`map`).
    pub runtime: bool,
}

/// Every top-level field a recorder writes on a line of `cases.jsonl`, in any language and any
/// version: a function case (`fn`, `args`, `kwargs`), a class scenario (`class`, `ctor`, `calls`,
/// `results`, `state`), the outcome (`ok`, `error`, `error_type`, Go's `panic`, `sentinel` and
/// `missing`) and what the call did besides (`post`, `args_after`, `kwargs_after`, `stdout`,
/// `stdout_empty`, and `output` from PHP, C# and PowerShell), and [`FROM`], where the case came
/// from.
pub const CASE_FIELDS: [&str; 21] = [
    "fn",
    "args",
    "kwargs",
    "class",
    "ctor",
    "calls",
    "results",
    "state",
    "ok",
    "error",
    "error_type",
    "post",
    "args_after",
    "kwargs_after",
    "stdout",
    "stdout_empty",
    "output",
    "panic",
    "sentinel",
    "missing",
    FROM,
];

/// The fields of one step in a class scenario's `results`.
pub const STEP_FIELDS: [&str; 3] = ["ok", "error", "error_type"];

/// The first field of a recorded case that no recorder writes, as `` `name` `` or
/// `` `results[2].name` ``: a misspelled field is never compared, so the case would check less than
/// it says.
pub fn unknown_case_field(case: &Value) -> Option<String> {
    let fields = case.as_object()?;
    if let Some(k) = fields.keys().find(|k| !CASE_FIELDS.contains(&k.as_str())) {
        return Some(format!("`{k}`"));
    }
    for (n, step) in case["results"].as_array().into_iter().flatten().enumerate() {
        if let Some(k) = step
            .as_object()
            .and_then(|o| o.keys().find(|k| !STEP_FIELDS.contains(&k.as_str())))
        {
            return Some(format!("`results[{n}].{k}`"));
        }
    }
    None
}

/// What to say about a case field no recorder writes, after where it is.
pub fn unknown_field_message(field: &str) -> String {
    format!(
        "unknown field {field}: no recorder writes it, so it is never compared (a typo, or a \
         recording from a newer rust-anything: update it)"
    )
}

/// The lines of `cases.jsonl` that hold a field no recorder writes, at most `limit` of them.
fn unknown_fields(text: &str, limit: usize) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .filter_map(|(i, l)| {
            let case = crate::harness::parse_deep(l).ok()?;
            unknown_case_field(&case).map(|field| {
                format!(
                    "{} line {}: {}",
                    crate::harness::CASES,
                    i + 1,
                    unknown_field_message(&field)
                )
            })
        })
        .take(limit)
        .collect()
}

/// Marks a recording made before `recorded-from.json` kept fingerprints: `"legacy_recording":
/// true` in `rust-anything.json`. The recording is then used as it is and every verdict says so.
fn legacy_marked(crate_dir: &Path) -> bool {
    std::fs::read_to_string(crate_dir.join(crate::bridge::MANIFEST))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|m| m["legacy_recording"].as_bool() == Some(true))
}

/// Whether the recording can be trusted: `recorded-from.json` is there and readable, the original
/// has not changed since, no recorded line was edited or removed, the recording is not empty, no
/// case was dropped, and with `per_export` every exported function has a case. A missing or
/// unreadable `recorded-from.json` is a failure, not "nothing to check": deleting it must not
/// switch the other checks off. `Verification::default()` (no problem) when there is no
/// `cases.jsonl` at all; the caller reports "no recorded cases" itself.
pub fn verify(crate_dir: &Path, m: &Manifest, opts: VerifyOptions) -> Verification {
    let mut v = Verification::default();
    // A `fuzz` or `held-out` run that was killed left its fresh cases in `cases.jsonl`; put the
    // recording back before it is read.
    match crate::fuzz::recover_interrupted(crate_dir) {
        Ok(Some(msg)) => eprintln!("{msg}"),
        Ok(None) => {}
        Err(e) => {
            v.problems.push(format!(
                "the recording could not be restored from the copy an interrupted `fuzz` left: {e:#}"
            ));
            return v;
        }
    }
    let text = match std::fs::read_to_string(crate_dir.join(crate::harness::CASES)) {
        Ok(text) => text,
        // A recording that was made and whose cases are gone is not "nothing recorded": deleting
        // `cases.jsonl` must not switch the checks off. With neither file, the caller reports
        // "no recorded cases" itself.
        Err(_) if crate_dir.join(RECORDED_FROM).exists() => {
            v.problems.push(format!(
                "{} is missing although {RECORDED_FROM} says a recording was made: run \
                 `rust-anything record {}` again",
                crate::harness::CASES,
                crate::app::cli_path(crate_dir)
            ));
            return v;
        }
        Err(_) => return v,
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    v.cases = lines.len();
    v.problems.extend(unknown_fields(&text, 3));
    let dir = crate::app::cli_path(crate_dir);
    let legacy = legacy_marked(crate_dir);
    let saved: Option<Value> = std::fs::read_to_string(crate_dir.join(RECORDED_FROM))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let unverifiable = |what: &str| {
        format!(
            "{what}, so the recording cannot be verified: the original may have changed or \
             {} may have been edited. Run `rust-anything record {dir}` again; only a recording \
             made by an older rust-anything may be marked `\"legacy_recording\": true` in {}",
            crate::harness::CASES,
            crate::bridge::MANIFEST
        )
    };
    match &saved {
        None => {
            if legacy {
                v.legacy = true;
            } else {
                v.problems.push(unverifiable(&format!(
                    "{RECORDED_FROM} is missing or unreadable"
                )));
            }
        }
        Some(saved) => {
            v.generated = saved["generated"].as_u64();
            v.dropped = saved["dropped"].as_u64();
            if opts.runtime && saved.get("runtime").is_some() {
                let now = runtime_identity(m.language);
                if let Some(note) = runtime_note(saved, now.as_ref(), crate_dir) {
                    v.notes.push(note);
                }
            }
            // No program starts for this one, so every caller gets it: `report` and `enable`
            // replay the recording too.
            if let Some(note) = zone_note(saved, &time_zone(crate_dir), crate_dir) {
                v.notes.push(note);
            }
            let has_hash = saved["fingerprint"].is_string()
                && saved["cases"].is_u64()
                && saved["cases_hash"].is_string();
            if !has_hash {
                if legacy {
                    v.legacy = true;
                } else {
                    v.problems.push(unverifiable(&format!(
                        "{RECORDED_FROM} has no fingerprint or case hash"
                    )));
                }
            } else {
                match saved_snapshot(m, saved) {
                    // `try_exists`: a parent folder that denies access makes `exists()` say
                    // false, which would read as an absent unit; only `Ok(false)` is absent.
                    None if !matches!(m.root.join(&m.unit).try_exists(), Ok(false)) => v.problems.push(format!(
                        "the original unit {} exists but could not be read, so the stale-recording \
                         check could not run",
                        m.unit
                    )),
                    None => v.notes.push(format!(
                        "the original unit {} was not found, so the stale-recording check did not run",
                        m.unit
                    )),
                    Some(now) => {
                        if let Some(reason) = stale_against(saved, &now, m, crate_dir) {
                            v.problems.push(reason);
                        }
                    }
                }
                let n = usize::try_from(saved["cases"].as_u64().unwrap_or(0)).unwrap_or(0);
                let hash = saved["cases_hash"].as_str().unwrap_or_default();
                if text.lines().count() < n || cases_hash(&text, n) != hash {
                    v.problems.push(format!(
                        "{} changed since `record` wrote it: its {n} recorded lines were edited or \
                         removed (appending cases is fine); record again instead of editing the \
                         recording",
                        crate::harness::CASES
                    ));
                } else {
                    v.minimized = parse_minimized(saved, hash);
                }
            }
            if let Some(was) = saved["loosened"].as_object() {
                let tolerance = was.get("float_tolerance").and_then(Value::as_f64);
                let key_order = was.get("ignore_key_order").and_then(Value::as_bool) == Some(true);
                if tolerance != m.float_tolerance || key_order != m.ignore_key_order {
                    v.problems.push(format!(
                        "the comparison was loosened after `record`: float tolerance {} -> {}, key \
                         order ignored {key_order} -> {}; record again with the setting you mean, \
                         so the recording and its verdicts agree",
                        tolerance.map_or("none".into(), |t| t.to_string()),
                        m.float_tolerance.map_or("none".into(), |t| t.to_string()),
                        m.ignore_key_order
                    ));
                }
                if was.get("messages").and_then(Value::as_bool) == Some(true) && !m.messages {
                    v.problems.push(
                        "the comparison was loosened after `record`: error messages were compared \
                         and no longer are; record again with the setting you mean, so the \
                         recording and its verdicts agree"
                            .into(),
                    );
                }
            }
        }
    }
    if lines.is_empty() {
        v.problems.push(format!(
            "{} holds no recorded case: run `rust-anything record {dir}` (a port checked against \
             nothing proves nothing)",
            crate::harness::CASES
        ));
    }
    if let Some(dropped) = v.dropped.filter(|d| *d > opts.accept_dropped.unwrap_or(0)) {
        v.problems.push(format!(
            "`record` could not record {dropped} of the {} cases it generated (the driver could not \
             encode, decode or finish them), so the port is not checked on them: change the inputs \
             or the original so they record, then `rust-anything record {dir}` again; if you have \
             looked at them and they cannot be recorded, `gate --accept-dropped {dropped}` says so \
             in the verdict and the audit log",
            v.generated
                .map_or_else(|| "some".to_string(), |g| g.to_string())
        ));
    }
    if opts.per_export && !lines.is_empty() {
        let mut have_fn = std::collections::BTreeSet::new();
        let mut have_class = std::collections::BTreeSet::new();
        for line in &lines {
            if let Ok(case) = crate::harness::parse_deep(line) {
                if let Some(f) = case["fn"].as_str() {
                    have_fn.insert(f.to_string());
                }
                if let Some(c) = case["class"].as_str() {
                    have_class.insert(c.to_string());
                }
            }
        }
        let missing: Vec<&str> = m
            .exports
            .iter()
            .map(|f| f.name.as_str())
            .filter(|n| !have_fn.contains(*n))
            .chain(
                m.classes
                    .iter()
                    .map(|c| c.name.as_str())
                    .filter(|n| !have_class.contains(*n)),
            )
            .collect();
        if !missing.is_empty() {
            v.problems.push(format!(
                "no recorded case for {}: a port nothing checks proves nothing; give inputs with \
                 `rust-anything record {dir} --inputs <file>`, or keep the function in the original",
                missing.join(", ")
            ));
        }
    }
    if v.legacy {
        v.notes.push(
            "legacy recording: no fingerprint or case hash, so the stale and edited-recording \
             checks did not run"
                .into(),
        );
    }
    v
}

/// The files `record --float-tolerance`, `--ignore-key-order` and `--pin-clock` change, as they
/// were before, to put back when the record fails and the old recording stays.
pub struct Settings(Vec<(std::path::PathBuf, Option<Vec<u8>>)>);

impl Settings {
    pub fn save(crate_dir: &Path) -> Result<Self> {
        [
            crate::bridge::MANIFEST,
            crate::pin::FILE,
            crate::pin::HELPER,
        ]
        .iter()
        .map(|f| crate_dir.join(f))
        .map(|p| match std::fs::read(&p) {
            Ok(bytes) => Ok((p, Some(bytes))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((p, None)),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", p.display())),
        })
        .collect::<Result<_>>()
        .map(Self)
    }

    pub fn put_back(self) -> Result<()> {
        let mut failed = Vec::new();
        for (path, bytes) in self.0 {
            let restored = match bytes {
                Some(bytes) => crate::setup::write_bytes(&path, &bytes),
                None => match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                    _ => Ok(()),
                },
            };
            if let Err(e) = restored {
                failed.push(format!("{} ({e:#})", path.display()));
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            bail!(
                "the settings this run changed were not put back, restore them by hand: {}",
                failed.join(", ")
            )
        }
    }

    pub fn put_back_after(self, error: anyhow::Error) -> anyhow::Error {
        match self.put_back() {
            Ok(()) => error,
            Err(restore) => error.context(format!("{restore:#}")),
        }
    }
}

/// The comparison settings a recording is judged under, for the first lines of every verdict.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct Loosening {
    pub float_tolerance: Option<f64>,
    pub ignore_key_order: bool,
    /// Error messages are compared as well as error classes (`record --messages`).
    pub messages: bool,
    /// Recorded errors whose message was not compared, only their class: 0 with `messages` on,
    /// and for languages whose errors always match on their text (Go, C, Swift).
    pub unchecked_messages: usize,
    /// Entries in `known-diffs.jsonl`.
    pub known_diffs: usize,
    /// Entries in `known-failures.txt`: cases the port is allowed to fail for now.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub known_failures: usize,
    /// Generated inputs `record` could not record (`recorded-from.json`): nothing compared them.
    pub dropped: usize,
}

impl Loosening {
    pub fn read(crate_dir: &Path) -> Self {
        let m = Manifest::load(crate_dir).ok();
        let messages = m.as_ref().is_some_and(|m| m.messages);
        let by_class = m.as_ref().is_some_and(|m| {
            !matches!(
                m.language,
                crate::lang::Lang::Go | crate::lang::Lang::C | crate::lang::Lang::Swift
            )
        });
        Self {
            float_tolerance: m.as_ref().and_then(|m| m.float_tolerance),
            ignore_key_order: m.as_ref().is_some_and(|m| m.ignore_key_order),
            messages,
            unchecked_messages: if by_class && !messages {
                recorded_errors(crate_dir)
            } else {
                0
            },
            known_diffs: known_diffs(crate_dir).map_or(0, |e| e.len()),
            known_failures: crate::known_failures::read(crate_dir).map_or(0, |e| e.len()),
            dropped: std::fs::read_to_string(crate_dir.join(RECORDED_FROM))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["dropped"].as_u64())
                .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX)),
        }
    }

    pub fn is_exact(&self) -> bool {
        self.float_tolerance.is_none()
            && !self.ignore_key_order
            && self.known_diffs == 0
            && self.known_failures == 0
            && self.dropped == 0
    }

    /// `comparison: exact`, or what was loosened.
    pub fn line(&self) -> String {
        if self.is_exact() {
            return "comparison: exact".into();
        }
        let mut parts = Vec::new();
        if let Some(t) = self.float_tolerance {
            parts.push(format!("float tolerance {t}"));
        }
        if self.ignore_key_order {
            parts.push("key order ignored".into());
        }
        if self.known_diffs > 0 {
            parts.push(format!(
                "{} in {KNOWN_DIFFS}",
                crate::report::count(self.known_diffs, "known difference")
            ));
        }
        if self.known_failures > 0 {
            parts.push(format!(
                "{} in {}",
                crate::report::count(self.known_failures, "known failure"),
                crate::known_failures::FILE
            ));
        }
        if self.dropped > 0 {
            parts.push(format!(
                "{} left out of the recording",
                crate::report::count(self.dropped, "input")
            ));
        }
        format!("comparison loosened: {}", parts.join(", "))
    }

    /// One line when recorded errors were matched on their class only.
    pub fn messages_line(&self) -> Option<String> {
        (self.unchecked_messages > 0).then(|| {
            format!(
                "error messages not compared: {} checked by class only (`record --messages` \
                 compares the text too)",
                crate::report::count(self.unchecked_messages, "recorded error")
            )
        })
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Recorded cases that end in an error, a class scenario counting once when any step threw.
fn recorded_errors(crate_dir: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(crate_dir.join(crate::harness::CASES)) else {
        return 0;
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| crate::harness::parse_deep(l).ok())
        .filter(|c| {
            c.get("error").is_some()
                || c["results"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|step| step.get("error").is_some()))
        })
        .count()
}

const HISTORY: &str = ".rust-anything/diff-history.jsonl";
/// Changes to `port.rs` in a row that gain no matching case before `diff` calls the port stalled.
pub const STALL_AFTER: usize = 3;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Trend {
    /// Cases matching after each change to `port.rs`, oldest first (the last ten).
    pub passed: Vec<usize>,
    pub total: usize,
    /// The last `STALL_AFTER` changes gained nothing while cases still fail.
    pub stalled: bool,
}

/// Records this diff when `port.rs` changed since the last one, and returns the trend. Rerunning
/// `diff` on an unchanged port is not another attempt, so it adds nothing.
pub fn track(crate_dir: &Path, passed: usize, total: usize) -> Option<Trend> {
    let port = std::fs::read(crate_dir.join("src/port.rs")).ok()?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in &port {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Some(track_in(
        &crate_dir.join(HISTORY),
        &format!("{hash:016x}"),
        passed,
        total,
    ))
}

pub(crate) fn track_in(path: &Path, hash: &str, passed: usize, total: usize) -> Trend {
    let mut runs: Vec<Value> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|r: &Value| r["total"].as_u64() == Some(total as u64))
        .collect();
    let entry = json!({ "port": hash, "passed": passed, "total": total });
    match runs.last_mut() {
        Some(last) if last["port"] == entry["port"] => *last = entry,
        _ => runs.push(entry),
    }
    let keep = runs.len().saturating_sub(10);
    runs.drain(..keep);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = runs.iter().map(|r| format!("{r}\n")).collect();
    // Written whole, as `record` writes the recording: writing in place empties the file first, so
    // a run stopped in between (Ctrl-C, a CI timeout, a full disk) loses every count before it and
    // the next `diff` reads a trend of one run and no stall, while `map` calls the crate "not run".
    let _ = crate::setup::write(path, &text);
    trend(
        runs.iter()
            .filter_map(|r| r["passed"].as_u64().map(|p| p as usize))
            .collect(),
        total,
    )
}

pub fn last_diff(crate_dir: &Path) -> Option<(usize, usize)> {
    let text = std::fs::read_to_string(crate_dir.join(HISTORY)).ok()?;
    let last: Value = serde_json::from_str(text.lines().last()?).ok()?;
    Some((
        usize::try_from(last["passed"].as_u64()?).ok()?,
        usize::try_from(last["total"].as_u64()?).ok()?,
    ))
}

fn trend(passed: Vec<usize>, total: usize) -> Trend {
    let n = passed.len();
    let stalled = n > STALL_AFTER
        && passed[n - 1] < total
        && passed[n - STALL_AFTER..]
            .iter()
            .all(|p| *p <= passed[..n - STALL_AFTER].iter().copied().max().unwrap_or(0));
    Trend {
        passed,
        total,
        stalled,
    }
}

/// The one `when` an entry may name: every mismatch of `fn` whose original result holds a Python
/// int outside the `i64` range (`{"$int": "..."}`), whatever the arguments were.
pub const INT_BEYOND_I64: &str = "int-beyond-i64";

/// The entries of `known-diffs.jsonl`: `{"fn", "args", "actual", "reason"}` per line, `actual`
/// being the port's result as `diff --json` prints it, or `{"fn", "when", "reason"}` for a class
/// of inputs (see [`INT_BEYOND_I64`]). An entry without a reason is refused.
pub fn known_diffs(crate_dir: &Path) -> Result<Vec<Value>> {
    let path = crate_dir.join(KNOWN_DIFFS);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => anyhow::bail!(
            "{} is not UTF-8 (UTF-16 from PowerShell?): save it as UTF-8",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let mut entries = Vec::new();
    for (i, line) in crate::lang::without_bom(&text).lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let entry: Value = serde_json::from_str(line)
            .with_context(|| format!("{}:{}: not JSON", path.display(), i + 1))?;
        if let Some(when) = entry.get("when") {
            anyhow::ensure!(
                entry.get("fn").is_some(),
                "{}:{}: an entry needs `fn`",
                path.display(),
                i + 1
            );
            anyhow::ensure!(
                when.as_str() == Some(INT_BEYOND_I64),
                "{}:{}: `when` can only be \"{INT_BEYOND_I64}\"",
                path.display(),
                i + 1
            );
            anyhow::ensure!(
                entry.get("args").is_none() && entry.get("actual").is_none(),
                "{}:{}: an entry with `when` covers a class of inputs: drop its `args` and `actual`",
                path.display(),
                i + 1
            );
        } else {
            for key in ["fn", "args", "actual"] {
                anyhow::ensure!(
                    entry.get(key).is_some(),
                    "{}:{}: an entry needs `{key}`",
                    path.display(),
                    i + 1
                );
            }
        }
        anyhow::ensure!(
            entry["reason"]
                .as_str()
                .is_some_and(|r| !r.trim().is_empty()),
            "{}:{}: an entry needs a `reason`: why the port is meant to differ here",
            path.display(),
            i + 1
        );
        entries.push(entry);
    }
    Ok(entries)
}

/// How an entry is named in a message: `f(args)`, or `f when int-beyond-i64`. A stale entry as
/// `--redact` leaves it has a `case` hash in place of its arguments.
pub fn entry_label(entry: &Value) -> String {
    let name = entry["fn"].as_str().unwrap_or("?");
    match entry.get("when").and_then(Value::as_str) {
        Some(when) => format!("{name} when {when}"),
        None => format!("{name}({})", entry.get("args").unwrap_or(&entry["case"])),
    }
}

/// Whether `v` holds an int outside the `i64` range, which a Python result writes as
/// `{"$int": "digits"}` (ints beyond 2**53 cross that way, so one that fits in `i64` does not count).
fn holds_int_beyond_i64(v: &Value) -> bool {
    match v {
        Value::Object(o) if o.len() == 1 && o.contains_key("$int") => {
            o["$int"].as_str().is_some_and(|digits| {
                let n = digits.strip_prefix('-').unwrap_or(digits);
                !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit())
                    && digits.parse::<i64>().is_err()
            })
        }
        Value::Object(o) => o.values().any(holds_int_beyond_i64),
        Value::Array(a) => a.iter().any(holds_int_beyond_i64),
        _ => false,
    }
}

/// The keys the Python harness adds next to `ok`/`error` for a call's effects on its arguments and
/// output. They are not the call's result, so an int in them does not excuse a mismatch.
const EFFECT_KEYS: [&str; 4] = ["args_after", "kwargs_after", "stdout", "stdout_empty"];

fn result_holds_int_beyond_i64(expected: &Value) -> bool {
    match expected {
        Value::Array(calls) => calls.iter().any(result_holds_int_beyond_i64),
        Value::Object(o) if !o.contains_key("$int") => o
            .iter()
            .any(|(k, v)| !EFFECT_KEYS.contains(&k.as_str()) && holds_int_beyond_i64(v)),
        other => holds_int_beyond_i64(other),
    }
}

fn explains(entry: &Value, mismatch: &Value) -> bool {
    if entry["fn"] != mismatch["fn"] {
        return false;
    }
    if entry.get("when").is_some() {
        return result_holds_int_beyond_i64(&mismatch["expected"]);
    }
    entry["args"] == mismatch["args"] && entry["actual"] == mismatch["actual"]
}

/// Counts the mismatches a known-diffs entry explains as passed (in `accepted`), and records the
/// entries no mismatch matched (in `stale_known`). A mismatch is explained only when the port
/// gives exactly the entry's `actual`: a different wrong result still fails. An entry with `when`
/// explains every mismatch of its function, whatever the arguments, whose expected result (the
/// `ok`/`error` part, not `args_after`, `kwargs_after`, `stdout` or `stdout_empty`) holds an int beyond `i64`; one whose expected result fits still fails. `accepted` counts
/// cases, not entries: one entry explains every recorded copy of its case, and every entry that
/// matches a mismatch is in use.
pub fn apply_known(mut outcome: DiffOutcome, entries: &[Value]) -> DiffOutcome {
    if entries.is_empty() {
        return outcome;
    }
    let mut used = vec![false; entries.len()];
    let before = outcome.mismatches.len();
    outcome.mismatches.retain(|m| {
        let mut explained = false;
        for (e, u) in entries.iter().zip(used.iter_mut()) {
            if explains(e, m) {
                *u = true;
                explained = true;
            }
        }
        !explained
    });
    let accepted = before - outcome.mismatches.len();
    outcome.accepted = accepted;
    outcome.failed -= accepted.min(outcome.failed);
    outcome.passed += accepted;
    outcome.stale_known = entries
        .iter()
        .zip(&used)
        .filter(|(_, u)| !**u)
        .map(|(e, _)| listed(e))
        .collect();
    outcome
}

/// An entry as `stale_known` lists it: without its `actual`.
pub fn listed(entry: &Value) -> Value {
    match entry.get("when") {
        Some(when) => json!({ "fn": entry["fn"], "when": when, "reason": entry["reason"] }),
        None => json!({ "fn": entry["fn"], "args": entry["args"], "reason": entry["reason"] }),
    }
}

/// The key on a case line that says where the case came from: `{"source": "inputs", "file",
/// "line"}`, `{"source": "tests", "test", "file", "line"}`, `{"source": "fuzz", "seed",
/// "round"}`, or what a journal wrote. Optional: a line without it was generated by `record`
/// when `recorded-from.json` has [`SOURCES_KEPT`], and has no known source before that.
pub const FROM: &str = "from";

/// Set in `recorded-from.json` by a `record` that puts [`FROM`] on every case it did not
/// generate.
pub const SOURCES_KEPT: &str = "sources";

/// `line`, one JSON object, with `"from": from` as its last key, unless it has a `from` already.
/// The line is not printed again from parsed JSON, so its numbers and escapes stay as written.
pub fn with_from(line: &str, from: &Value) -> String {
    let trimmed = line.trim_end();
    let Some(body) = trimmed.strip_suffix('}') else {
        return line.to_string();
    };
    let parsed = crate::harness::parse_deep(trimmed).ok();
    if !parsed.as_ref().is_some_and(Value::is_object)
        || parsed.is_some_and(|v| v.get(FROM).is_some())
    {
        return line.to_string();
    }
    let sep = if body.trim_end().ends_with('{') {
        ""
    } else {
        ","
    };
    format!("{body}{sep}\"{FROM}\":{from}}}")
}

/// The lines of `text` (what a driver recorded from `inputs`, in their order) with the `from` of
/// the input each one recorded. A driver leaves some inputs out (timed out, not encodable), so
/// each line is matched to the next input with the same call, or to the next input of the same
/// function. `None` when no input has a `from`.
pub(crate) fn stamp_sources(
    text: &str,
    inputs: &[Value],
    language: crate::lang::Lang,
) -> Option<String> {
    if !inputs.iter().any(|c| c.get(FROM).is_some()) {
        return None;
    }
    let ids: Vec<String> = inputs
        .iter()
        .map(|case| crate::fuzz::case_id_for_language(case, language))
        .collect();
    let name = |c: &Value| {
        c["fn"]
            .as_str()
            .or_else(|| c["class"].as_str())
            .map(str::to_string)
    };
    let mut next = 0;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let mut stamped = None;
        if let Ok(case) = crate::harness::parse_deep(line) {
            let id = crate::fuzz::case_id_for_language(&case, language);
            let end = (next + 256).min(inputs.len());
            let at = (next..end).find(|&j| ids[j] == id).or_else(|| {
                (next < inputs.len() && name(&inputs[next]) == name(&case)).then_some(next)
            });
            if let Some(j) = at {
                next = j + 1;
                stamped = inputs[j].get(FROM).map(|from| with_from(line, from));
            }
        }
        out.push_str(stamped.as_deref().unwrap_or(line));
        out.push('\n');
    }
    Some(out)
}

/// Puts the `from` of each input on the lines of the recording at `out`, in place.
pub(crate) fn stamp_recording(
    out: &Path,
    inputs: &[Value],
    language: crate::lang::Lang,
) -> Result<()> {
    let text =
        std::fs::read_to_string(out).with_context(|| format!("reading {}", out.display()))?;
    if let Some(stamped) = stamp_sources(&text, inputs, language) {
        std::fs::write(out, stamped).with_context(|| format!("writing {}", out.display()))?;
    }
    Ok(())
}

/// Whether the last `record` put a `from` on every case it did not generate, so a line without
/// one is a generated case.
pub fn sources_kept(crate_dir: &Path) -> bool {
    std::fs::read_to_string(crate_dir.join(RECORDED_FROM))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v[SOURCES_KEPT] == json!(true))
}

/// The source of a case: `generated`, `inputs`, `tests`, `fuzz`, what a journal wrote, or
/// `unknown` for a line of a recording made before sources were kept.
pub fn source_kind(from: Option<&Value>, kept: bool) -> String {
    match from.and_then(|f| f["source"].as_str()) {
        Some(source) => source.to_string(),
        None if from.is_none() && kept => "generated".to_string(),
        None => "unknown".to_string(),
    }
}

/// `tests "adds two" (test/add.test.ts:12)`, `inputs (cases.txt:3)`, `fuzz seed 7 round 2`,
/// `generated`: where a case came from, in one line.
pub fn source_label(from: Option<&Value>, kept: bool) -> String {
    let mut out = source_kind(from, kept);
    let Some(from) = from else {
        return out;
    };
    if let Some(test) = from["test"].as_str() {
        out += &format!(" {test:?}");
    }
    for key in ["seed", "round"] {
        if let Some(n) = from[key].as_u64() {
            out += &format!(" {key} {n}");
        }
    }
    match (from["file"].as_str(), from["line"].as_u64()) {
        (Some(file), Some(line)) => out += &format!(" ({file}:{line})"),
        (Some(file), None) => out += &format!(" ({file})"),
        (None, Some(line)) => out += &format!(" (line {line})"),
        (None, None) => {}
    }
    out
}

/// A `from` without the test name, which can hold values; the source, file, line, seed and round
/// stay.
pub fn redact_from(from: &Value) -> Value {
    let mut out = from.clone();
    if let Some(map) = out.as_object_mut() {
        map.retain(|k, _| matches!(k.as_str(), "source" | "file" | "line" | "seed" | "round"));
    }
    out
}

fn verified_prior_lines(saved: &Value, prior: &str) -> Option<usize> {
    let prior_n = prior.lines().count();
    let recorded = saved
        .get("cases")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())?;
    let stored_hash = saved.get("cases_hash").and_then(Value::as_str)?;
    (prior_n >= recorded && cases_hash(prior, recorded) == stored_hash).then_some(prior_n)
}

fn valid_minimize_counts(prior: &str, after_n: usize, note: &Value) -> bool {
    let before_n = prior.lines().filter(|line| !line.trim().is_empty()).count();
    let (Some(from), Some(dropped), Ok(before), Ok(after)) = (
        note.get("from").and_then(Value::as_u64),
        note.get("dropped").and_then(Value::as_u64),
        u64::try_from(before_n),
        u64::try_from(after_n),
    ) else {
        return false;
    };
    from == before && dropped > 0 && after.checked_add(dropped) == Some(before)
}

fn verified_minimize_hashes(
    saved: &Value,
    prior: &str,
    cases: &str,
    after_n: usize,
    note: &Value,
) -> Option<(String, String)> {
    let prior_n = verified_prior_lines(saved, prior)?;
    valid_minimize_counts(prior, after_n, note)
        .then(|| (cases_hash(prior, prior_n), cases_hash(cases, after_n)))
}

/// Saves the hash of `cases.jsonl` as it is now in `recorded-from.json`, with `note` under
/// `minimized`, after `cases --minimize --write` rewrote it. A recording made before cases were
/// hashed stays without a hash.
pub(crate) fn rehash_cases(crate_dir: &Path, prior: &str, mut note: Value) -> Result<()> {
    let path = crate_dir.join(RECORDED_FROM);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let mut saved: Value =
        serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
    if saved.get("cases_hash").is_some() {
        let cases = std::fs::read_to_string(crate_dir.join(crate::harness::CASES))?;
        let n = cases.lines().count();
        if let Some((from_hash, to_hash)) =
            verified_minimize_hashes(&saved, prior, &cases, n, &note)
        {
            saved["cases"] = json!(n);
            saved["cases_hash"] = json!(&to_hash);
            note["from_hash"] = json!(from_hash);
            note["to_hash"] = json!(to_hash);
        }
    }
    saved["minimized"] = note;
    let tmp = crate_dir.join(format!(".{RECORDED_FROM}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&saved)? + "\n")
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_a_recorder_writes_is_known_and_a_misspelled_one_is_named() {
        for line in [
            json!({"fn": "f", "args": [1], "ok": 1}),
            json!({"fn": "f", "args": [1], "error": "e", "error_type": "TypeError", "post": true, "args_after": [2], "stdout": "x"}),
            json!({"fn": "f", "args": [], "kwargs": {"k": 1}, "ok": null, "post": true, "kwargs_after": {"k": 2}, "stdout_empty": true}),
            json!({"fn": "f", "args": [], "ok": 1, "output": "x", "post": true}),
            json!({"fn": "f", "args": [], "panic": "boom", "sentinel": "io.EOF", "missing": true}),
            json!({"fn": "f", "args": [1], "ok": 1, "from": {"source": "tests", "test": "adds", "file": "t.rb", "line": 3}}),
            json!({"class": "C", "ctor": [], "calls": [{"method": "m", "args": [], "anything": 1}], "results": [{"ok": true}, {"error": "e", "error_type": "E"}], "state": {"x": 1}}),
        ] {
            assert_eq!(unknown_case_field(&line), None, "{line}");
        }
        assert_eq!(
            unknown_case_field(&json!({"fn": "f", "args": [], "ok": 1, "args_afer": [1]}))
                .as_deref(),
            Some("`args_afer`")
        );
        assert_eq!(
            unknown_case_field(&json!({"class": "C", "ctor": [], "calls": [], "results": [{"ok": 1}, {"eror": "e"}]})).as_deref(),
            Some("`results[1].eror`")
        );
    }

    #[test]
    fn the_manifest_refuses_a_misspelled_setting_and_keeps_the_legacy_mark() {
        let dir = std::path::Path::new(".");
        let base = json!({
            "schema": crate::bridge::SCHEMA,
            "root": ".",
            "unit": "a.ts",
            "kind": "napi",
            "crate_name": "a-rs",
            "exports": [],
        });
        Manifest::parse(&base.to_string(), dir).unwrap();
        let mut legacy = base.clone();
        legacy["legacy_recording"] = json!(true);
        Manifest::parse(&legacy.to_string(), dir).unwrap();
        let mut typo = base.clone();
        typo["mesages"] = json!(true);
        let err = format!("{:#}", Manifest::parse(&typo.to_string(), dir).unwrap_err());
        assert!(
            err.contains("unknown field `mesages`") && err.contains(crate::bridge::MANIFEST),
            "{err}"
        );
        assert!(err.contains("newer rust-anything"), "{err}");
    }

    #[test]
    fn the_diff_line_says_difference_for_one_accepted_case() {
        assert_eq!(
            accepted_line(215, 215, 1),
            "214/215 cases match exactly, 1 more accepted as a known difference \
             (known-diffs.jsonl)"
        );
        assert_eq!(
            accepted_line(10, 10, 2),
            "8/10 cases match exactly, 2 more accepted as known differences (known-diffs.jsonl)"
        );
    }

    #[test]
    fn settings_refuse_a_file_they_cannot_read_and_put_back_a_missing_one() {
        let dir = std::env::temp_dir().join(format!("ra-settings-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(crate::bridge::MANIFEST)).unwrap();
        let err = Settings::save(&dir).err().map(|e| e.to_string());
        std::fs::remove_dir_all(dir.join(crate::bridge::MANIFEST)).unwrap();
        let saved = Settings::save(&dir).unwrap();
        std::fs::write(dir.join(crate::pin::FILE), "x").unwrap();
        saved.put_back().unwrap();
        let left = dir.join(crate::pin::FILE).exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_some_and(|e| e.contains("cannot read")));
        assert!(!left);
    }
    #[test]
    fn a_setting_that_cannot_be_put_back_is_part_of_the_error() {
        let dir = std::env::temp_dir().join(format!("ra-settings-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::bridge::MANIFEST), "{}").unwrap();
        let saved = Settings::save(&dir).unwrap();
        std::fs::remove_file(dir.join(crate::bridge::MANIFEST)).unwrap();
        std::fs::create_dir_all(dir.join(crate::bridge::MANIFEST).join("in-the-way")).unwrap();
        let error = format!(
            "{:#}",
            saved.put_back_after(anyhow::anyhow!("recording failed"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(error.contains("recording failed"), "{error}");
        assert!(error.contains("not put back"), "{error}");
        assert!(error.contains(crate::bridge::MANIFEST), "{error}");
    }

    #[test]
    fn the_coverage_line_counts_one_line_in_the_singular() {
        assert_eq!(
            coverage_line(&json!({"lines": 1, "reached": 1})).as_deref(),
            Some("the recorded cases ran 1 of the original's 1 line (100%)")
        );
        assert_eq!(
            coverage_line(&json!({"lines": 4, "reached": 3})).as_deref(),
            Some("the recorded cases ran 3 of the original's 4 lines (75%)")
        );
    }

    #[test]
    fn the_coverage_line_counts_one_more_file_in_the_singular() {
        let line = |n: usize| {
            let files: Vec<_> = (1..=n)
                .map(|i| json!({"file": format!("src/f{i}.ts"), "lines": 10, "reached": 9, "missed": "3"}))
                .collect();
            coverage_line(&json!({"lines": 10 * n, "reached": 9 * n, "files": files})).unwrap()
        };
        let five = line(5);
        assert!(
            five.contains("; 1 more file, listed in recorded-from.json"),
            "{five}"
        );
        let six = line(6);
        assert!(
            six.contains("; 2 more files, listed in recorded-from.json"),
            "{six}"
        );
    }

    fn outcome() -> DiffOutcome {
        DiffOutcome {
            total: 3,
            passed: 1,
            failed: 2,
            mismatches: vec![
                json!({"fn": "f", "args": [1], "expected": {"ok": 1}, "actual": {"ok": 2}}),
                json!({"fn": "f", "args": [2], "expected": {"ok": 1}, "actual": {"ok": 3}}),
            ],
            ..DiffOutcome::default()
        }
    }

    #[test]
    fn a_share_just_under_full_never_reads_as_100_percent() {
        assert_eq!(percent(1000, 1000), "100%");
        assert_eq!(percent(999, 1000), "99%");
        assert_eq!(percent(1999, 2000), "99%");
        assert_eq!(percent(1, 3), "33%");
        assert_eq!(percent(0, 10), "0%");
        assert_eq!(percent(5, 0), "100%");
    }

    #[test]
    fn covered_lines_run_together_and_gaps_keep_their_own_range() {
        assert_eq!(spans(std::iter::empty()), "");
        assert_eq!(spans([5].into_iter()), "5");
        assert_eq!(spans([1, 2, 3].into_iter()), "1-3");
        assert_eq!(spans([1, 2, 3, 5, 7, 8].into_iter()), "1-3, 5, 7-8");
        // A gap of one line still splits the range.
        assert_eq!(spans([1, 3].into_iter()), "1, 3");
    }

    #[test]
    fn known_diffs_pass_only_with_the_listed_result() {
        let entries = [
            json!({"fn": "f", "args": [1], "actual": {"ok": 2}, "reason": "fixed a bug"}),
            json!({"fn": "f", "args": [2], "actual": {"ok": 4}, "reason": "other result"}),
            json!({"fn": "g", "args": [], "actual": {"ok": 0}, "reason": "gone"}),
        ];
        let out = apply_known(outcome(), &entries);
        assert_eq!((out.passed, out.failed, out.accepted), (2, 1, 1));
        assert_eq!(out.mismatches.len(), 1);
        assert_eq!(out.mismatches[0]["args"], json!([2]));
        assert_eq!(out.stale_known.len(), 2);
    }

    #[test]
    fn one_known_diffs_entry_explains_every_copy_of_a_case_recorded_twice() {
        let mismatch = json!({"fn": "f", "args": [1], "expected": {"ok": 1}, "actual": {"ok": 2}});
        let twice = || DiffOutcome {
            total: 3,
            passed: 1,
            failed: 2,
            mismatches: vec![mismatch.clone(), mismatch.clone()],
            ..DiffOutcome::default()
        };
        let entry = json!({"fn": "f", "args": [1], "actual": {"ok": 2}, "reason": "fixed a bug"});
        let out = apply_known(twice(), std::slice::from_ref(&entry));
        assert_eq!((out.passed, out.failed, out.accepted), (3, 0, 2));
        assert!(out.mismatches.is_empty());
        assert!(out.stale_known.is_empty());
        // A second entry for the same case is not stale: it explains the same mismatches.
        let out = apply_known(twice(), &[entry.clone(), entry]);
        assert_eq!((out.passed, out.failed, out.accepted), (3, 0, 2));
        assert!(out.stale_known.is_empty());
    }

    #[test]
    fn an_int_beyond_i64_entry_explains_a_mismatch_whose_expected_result_holds_such_an_int() {
        let entry = json!({"fn": "add", "when": "int-beyond-i64", "reason": "i64 is enough"});
        let mismatch = |expected: Value| json!({"fn": "add", "args": [9223372036854775807i64, 41], "expected": expected, "actual": {"ok": -9223372036854775768i64}});
        let outcome = |mismatches: Vec<Value>| DiffOutcome {
            total: 4,
            passed: 4 - mismatches.len(),
            failed: mismatches.len(),
            mismatches,
            ..DiffOutcome::default()
        };
        let beyond = |digits: &str| json!({"$int": digits});
        for expected in [
            beyond("9223372036854775848"),
            json!({"ok": beyond("9223372036854775848")}),
            json!({"ok": [1, {"n": beyond("-9223372036854775809")}]}),
            json!({"error": beyond("9223372036854775848")}),
            json!({"ok": beyond("9223372036854775848"), "args_after": [1]}),
            json!({"ok": {"stdout": beyond("9223372036854775848")}}),
            json!([{"ok": true}, {"ok": beyond("9223372036854775848")}]),
        ] {
            let out = apply_known(
                outcome(vec![mismatch(expected.clone())]),
                std::slice::from_ref(&entry),
            );
            assert_eq!(
                (out.passed, out.failed, out.accepted),
                (4, 0, 1),
                "{expected}"
            );
            assert!(out.stale_known.is_empty(), "{expected}");
        }
        for expected in [
            json!(5),
            json!({"ok": 5}),
            json!({"ok": beyond("9223372036854775807")}),
            json!({"ok": beyond("-9223372036854775808")}),
            json!({"ok": "9223372036854775848"}),
            json!({"ok": {"$int": "9223372036854775848", "other": 1}}),
            json!({"ok": 5, "args_after": [beyond("9223372036854775848")]}),
            json!({"ok": 5, "kwargs_after": {"n": beyond("9223372036854775848")}}),
            json!({"ok": 5, "stdout": beyond("9223372036854775848")}),
            json!([{"ok": true}, {"ok": 5}]),
        ] {
            let out = apply_known(
                outcome(vec![mismatch(expected.clone())]),
                std::slice::from_ref(&entry),
            );
            assert_eq!(
                (out.passed, out.failed, out.accepted),
                (3, 1, 0),
                "{expected}"
            );
            assert_eq!(out.stale_known.len(), 1, "{expected}");
        }
        let other_fn = json!({"fn": "sub", "args": [], "expected": beyond("9223372036854775848"), "actual": 1});
        let out = apply_known(outcome(vec![other_fn]), std::slice::from_ref(&entry));
        assert_eq!((out.failed, out.accepted), (1, 0));
    }

    #[test]
    fn an_entry_with_a_when_needs_a_known_class_and_no_args() {
        let dir = std::env::temp_dir().join(format!("ra-known-when-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |line: &str| {
            std::fs::write(dir.join(KNOWN_DIFFS), line).unwrap();
            known_diffs(&dir)
        };
        let ok = read("{\"fn\": \"add\", \"when\": \"int-beyond-i64\", \"reason\": \"r\"}\n");
        let unknown = read("{\"fn\": \"add\", \"when\": \"big\", \"reason\": \"r\"}\n");
        let mixed = read(
            "{\"fn\": \"add\", \"when\": \"int-beyond-i64\", \"args\": [1], \"reason\": \"r\"}\n",
        );
        let reasonless = read("{\"fn\": \"add\", \"when\": \"int-beyond-i64\"}\n");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ok.unwrap().len(), 1);
        let unknown = format!("{:#}", unknown.unwrap_err());
        assert!(unknown.contains("int-beyond-i64"), "{unknown}");
        let mixed = format!("{:#}", mixed.unwrap_err());
        assert!(
            mixed.contains("`when`") && mixed.contains("`args`"),
            "{mixed}"
        );
        let reasonless = format!("{:#}", reasonless.unwrap_err());
        assert!(reasonless.contains("reason"), "{reasonless}");
    }

    #[test]
    fn an_unused_when_entry_is_stale_and_keeps_its_name_through_redact() {
        let entry = json!({"fn": "add", "when": "int-beyond-i64", "reason": "i64 is enough"});
        let out = apply_known(outcome(), std::slice::from_ref(&entry));
        assert_eq!(out.stale_known.len(), 1);
        assert_eq!(entry_label(&out.stale_known[0]), "add when int-beyond-i64");
        let mut redacted = out;
        crate::mismatch::redact_diff(&mut redacted);
        assert_eq!(redacted.stale_known[0]["when"], "int-beyond-i64");
        assert_eq!(
            entry_label(&redacted.stale_known[0]),
            "add when int-beyond-i64"
        );
    }

    #[test]
    fn a_port_stalls_after_changes_that_gain_nothing() {
        assert!(!trend(vec![10, 12, 15], 20).stalled);
        assert!(!trend(vec![10, 12, 12, 12], 20).stalled);
        assert!(trend(vec![10, 12, 12, 11, 12], 20).stalled);
        assert!(!trend(vec![10, 12, 12, 11, 13], 20).stalled);
        assert!(!trend(vec![20, 20, 20, 20, 20], 20).stalled);
    }

    #[test]
    fn rerunning_diff_on_an_unchanged_port_is_not_an_attempt() {
        let dir = std::env::temp_dir().join(format!("ra-trend-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut last = None;
        for (port, passed) in [("a", 1), ("a", 2), ("b", 2), ("c", 2), ("d", 2), ("e", 2)] {
            std::fs::write(dir.join("src/port.rs"), port).unwrap();
            last = track(&dir, passed, 5);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let last = last.unwrap();
        assert_eq!(last.passed, vec![2, 2, 2, 2, 2]);
        assert!(last.stalled);
    }

    /// A run stopped between emptying `diff-history.jsonl` and filling it (Ctrl-C, a CI timeout, a
    /// full disk) must keep the counts before it, or the next `diff` reads a trend of one run and
    /// says nothing about the port having stalled. `ulimit -f 0` stops the write the way a killed
    /// run does: the file is opened, then nothing can be written to it.
    #[cfg(unix)]
    #[test]
    fn a_diff_stopped_mid_write_keeps_the_runs_before_it() {
        // The other half: this test, run by the shell below with the file to write.
        if let Some(path) = std::env::var_os("RA_TREND_WRITE_INTO") {
            let _ = track_in(Path::new(&path), "z", 2, 50);
            return;
        }
        let dir = crate::app::temp_dir("trend-stopped").unwrap();
        let path = dir.join(HISTORY);
        for port in ["a", "b", "c", "d"] {
            track_in(&path, port, 2, 50);
        }
        assert!(track_in(&path, "e", 2, 50).stalled, "the seed is too short");
        let before = std::fs::read_to_string(&path).unwrap();
        let stopped = std::process::Command::new("sh")
            .args([
                "-c",
                "ulimit -f 0; exec \"$0\" --exact recording::tests::a_diff_stopped_mid_write_keeps_the_runs_before_it",
            ])
            .arg(std::env::current_exe().unwrap())
            .env("RA_TREND_WRITE_INTO", &path)
            .output()
            .unwrap();
        let after = std::fs::read_to_string(&path).unwrap_or_default();
        let trend = track_in(&path, "g", 2, 50);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !stopped.status.success(),
            "the shell did not stop the run (ulimit -f 0): {stopped:?}"
        );
        assert_eq!(
            after, before,
            "the counts before the stopped write were lost (stopped run: {stopped:?})"
        );
        assert_eq!(
            trend.passed,
            vec![2, 2, 2, 2, 2, 2],
            "the next `diff` reads the trend of a single run"
        );
        assert!(
            trend.stalled,
            "the next `diff` no longer says the port stalled"
        );
    }

    #[test]
    fn entries_need_a_reason() {
        let dir = std::env::temp_dir().join(format!("ra-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(KNOWN_DIFFS),
            "// comment\n{\"fn\": \"f\", \"args\": [1], \"actual\": {\"ok\": 2}}\n",
        )
        .unwrap();
        let err = known_diffs(&dir).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(format!("{err:#}").contains("reason"), "{err:#}");
    }

    #[test]
    fn a_byte_order_mark_at_the_start_of_known_diffs_is_skipped() {
        // Windows PowerShell 5 (`-Encoding utf8`) and older Notepad save a UTF-8 file with one.
        let dir = std::env::temp_dir().join(format!("ra-known-bom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = "{\"fn\": \"f\", \"args\": [1], \"actual\": 2, \"reason\": \"intended\"}\n";
        std::fs::write(dir.join(KNOWN_DIFFS), format!("\u{feff}{entry}")).unwrap();
        let found = known_diffs(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["fn"], "f");
    }

    #[test]
    fn a_known_diffs_file_that_is_not_utf8_is_refused_by_name() {
        // Windows PowerShell 5's `>` and `Out-File` save UTF-16 LE with a byte-order mark.
        let dir = std::env::temp_dir().join(format!("ra-known-utf16-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = "{\"fn\": \"f\", \"args\": [1], \"actual\": 2, \"reason\": \"intended\"}\n";
        let utf16: Vec<u8> = format!("\u{feff}{entry}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(dir.join(KNOWN_DIFFS), utf16).unwrap();
        let err = known_diffs(&dir).unwrap_err().to_string();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.contains(KNOWN_DIFFS), "{err}");
        assert!(err.contains("not UTF-8"), "{err}");
    }

    #[test]
    fn a_missing_known_diffs_file_has_no_entries() {
        let dir = std::env::temp_dir().join(format!("ra-known-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let found = known_diffs(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(found.is_empty());
    }
}

#[cfg(test)]
mod verify_tests {
    use super::*;

    #[test]
    fn verify_names_the_line_with_an_unknown_field() {
        let (dir, m) = recorded("verify-unknown-field");
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n\n{\"fn\":\"f\",\"args\":[2],\"okk\":2}\n",
        )
        .unwrap();
        let v = verify(&dir, &m, VerifyOptions::default());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            v.problems
                .iter()
                .any(|p| p.starts_with("cases.jsonl line 3: unknown field `okk`")),
            "{:?}",
            v.problems
        );
    }

    #[test]
    fn inputs_left_out_of_the_recording_are_named_on_the_comparison_line() {
        let (dir, _) = recorded("loosening-dropped");
        assert_eq!(Loosening::read(&dir).line(), "comparison: exact");
        let path = dir.join(RECORDED_FROM);
        let mut saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        saved["dropped"] = json!(2);
        std::fs::write(&path, saved.to_string()).unwrap();
        let line = Loosening::read(&dir).line();
        assert_eq!(
            line,
            "comparison loosened: 2 inputs left out of the recording"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A unit `lib.ts` with one export `f`, three recorded cases and the fingerprint file `record`
    /// writes for them.
    fn recorded(tag: &str) -> (std::path::PathBuf, Manifest) {
        let dir = crate::app::temp_dir(tag).unwrap();
        std::fs::write(
            dir.join("lib.ts"),
            "export function f(x: number) { return x }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n{\"fn\":\"f\",\"args\":[2],\"ok\":2}\n{\"fn\":\"f\",\"args\":[3],\"ok\":3}\n",
        )
        .unwrap();
        let m: Manifest = serde_json::from_value(json!({
            "schema": crate::bridge::SCHEMA,
            "root": dir,
            "unit": "lib.ts",
            "crate_name": "demo",
            "kind": "napi",
            "exports": [{"name": "f", "file": "lib.ts", "line": 1, "params": [], "returns": "number", "is_async": false}],
        }))
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        (dir, m)
    }

    #[test]
    fn another_units_block_in_an_imported_file_leaves_the_fingerprint_as_it_was() {
        let dir = crate::app::temp_dir("fingerprint-other-block").unwrap();
        std::fs::write(dir.join("b.py"), "def g(x):\n    return x\n").unwrap();
        std::fs::write(
            dir.join("a.py"),
            "from b import g\n\ndef f(x):\n    return g(x)\n",
        )
        .unwrap();
        let m: Manifest = serde_json::from_value(json!({
            "schema": crate::bridge::SCHEMA,
            "root": dir,
            "unit": "a.py",
            "language": "python",
            "kind": "pyo3",
            "crate_name": "a-rs",
            "exports": [{"name": "f", "file": "a.py", "line": 3, "params": [], "returns": "unknown", "is_async": false}],
        }))
        .unwrap();
        let (before, files) = fingerprint(&m).unwrap();
        assert_eq!(files, 2, "a.py's fingerprint covers the b.py it imports");
        let block = |name: &str| {
            format!(
                "# >>> rust-anything: {name} is on. `rust-anything disable {name}` removes this block.\nfrom {name} import *\n# <<< rust-anything: {name}\n"
            )
        };
        std::fs::write(
            dir.join("b.py"),
            format!(
                "def g(x):\n    return x\n{}{}",
                block("b-rs"),
                block("c-rs")
            ),
        )
        .unwrap();
        let (after, _) = fingerprint(&m).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(before, after, "switching other units on is not a change");
    }

    #[test]
    fn the_counts_are_saved_in_the_same_write_as_the_fingerprint() {
        let (dir, m) = recorded("fingerprint-counts");
        let fingerprint = snapshot(&m).unwrap();
        std::fs::write(
            dir.join("lib.ts"),
            "export function f(x: number) { return -x }\n",
        )
        .unwrap();
        save_recorded_from(
            &dir,
            &m,
            &fingerprint,
            None,
            json!({"generated": 4, "dropped": 1}),
        )
        .unwrap();
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        let v = verify(&dir, &m, VerifyOptions::default());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(saved["fingerprint"], json!(fingerprint.hash));
        assert_eq!(
            (saved["generated"].as_u64(), saved["dropped"].as_u64()),
            (Some(4), Some(1))
        );
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("changed since it was recorded")),
            "the fingerprint taken before the edit makes the recording stale: {:?}",
            v.problems
        );
    }

    /// A TypeScript unit `src/` with two files, one importing `util.ts` from outside the unit,
    /// recorded.
    fn recorded_folder(tag: &str) -> (std::path::PathBuf, Manifest) {
        let dir = crate::app::temp_dir(tag).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/a.ts"),
            "import { u } from \"../util\";\nexport function f(x: number) { return u(x) }\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/b.ts"), "export function g() { return 1 }\n").unwrap();
        std::fs::write(
            dir.join("util.ts"),
            "export function u(x: number) { return x }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n",
        )
        .unwrap();
        let m: Manifest = serde_json::from_value(json!({
            "schema": crate::bridge::SCHEMA,
            "root": dir,
            "unit": "src",
            "crate_name": "demo",
            "kind": "napi",
            "exports": [{"name": "f", "file": "src/a.ts", "line": 2, "params": [], "returns": "number", "is_async": false}],
        }))
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        (dir, m)
    }

    #[test]
    fn files_the_recorded_cases_ran_are_fingerprinted_with_what_the_walk_finds() {
        let (dir, m) = recorded("fingerprint-ran");
        let krate = dir.join("port");
        let coverage = krate.join(".rust-anything/coverage");
        std::fs::create_dir_all(&coverage).unwrap();
        std::fs::write(krate.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        for (file, text) in [
            ("plugins/extra.ts", "export const e = 1\n"),
            ("plugins/never.ts", "export const n = 1\n"),
            ("node_modules/x/index.js", "module.exports = 1\n"),
            ("port/.rust-anything/record.mjs", "export {}\n"),
        ] {
            std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
            std::fs::write(dir.join(file), text).unwrap();
        }
        let url = |file: &str| format!("file://{}", dir.join(file).canonical().unwrap().display());
        let script = |url: String, count: u64| json!({"url": url, "functions": [{"ranges": [{"startOffset": 0, "endOffset": 5, "count": count}]}]});
        let report = json!({"result": [
            script(url("lib.ts"), 1),
            script(url("plugins/extra.ts"), 1),
            script(url("plugins/never.ts"), 0),
            script(url("node_modules/x/index.js"), 1),
            script(url("port/.rust-anything/record.mjs"), 1),
            script("node:internal/main".into(), 1),
        ]});
        std::fs::write(coverage.join("coverage-1.json"), report.to_string()).unwrap();

        let ran = node_ran(&coverage, &m);
        assert_eq!(ran_keys(&m, &ran), ["lib.ts", "plugins/extra.ts"]);
        assert_eq!(unwalked(&m, &ran), ["plugins/extra.ts"]);
        let before = snapshot(&m).unwrap();
        let snap = with_ran(&m, before, &ran);
        assert_eq!(snap.files, 2);
        save_recorded_from(&dir, &m, &snap, None, json!({ RAN: ran_keys(&m, &ran) })).unwrap();
        assert_eq!(stale(&dir, &m), None);
        assert_eq!(
            ran_files(&dir, &m).map(|f| ran_keys(&m, &f)),
            Some(vec!["lib.ts".to_string(), "plugins/extra.ts".to_string()])
        );

        std::fs::write(dir.join("plugins/extra.ts"), "export const e = 2\n").unwrap();
        let why = stale(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            why.as_deref()
                .is_some_and(|w| w.contains("changed: plugins/extra.ts (imported)")),
            "{why:?}"
        );
    }

    #[test]
    fn a_file_changed_while_the_cases_ran_leaves_the_recording_stale() {
        let (dir, m) = recorded("fingerprint-ran-during");
        std::fs::write(dir.join("extra.ts"), "export const e = 1\n").unwrap();
        let before = snapshot(&m).unwrap();
        std::fs::write(
            dir.join("lib.ts"),
            "export function f(x: number) { return -x }\n",
        )
        .unwrap();
        let ran = vec![dir.join("extra.ts").canonical().unwrap()];
        let snap = with_ran(&m, before, &ran);
        save_recorded_from(&dir, &m, &snap, None, json!({ RAN: ran_keys(&m, &ran) })).unwrap();
        let why = stale(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            why.as_deref()
                .is_some_and(|w| w.contains("changed: lib.ts")),
            "{why:?}"
        );
    }

    fn saved(dir: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap()).unwrap()
    }

    #[test]
    fn the_recording_keeps_each_files_digest_by_its_path_from_the_root() {
        let (dir, m) = recorded_folder("digests-kept");
        let saved = saved(&dir);
        let root = dir.to_string_lossy().into_owned();
        std::fs::remove_dir_all(&dir).unwrap();
        let files: Vec<&String> = saved[FILE_DIGESTS].as_object().unwrap().keys().collect();
        assert_eq!(files, ["src/a.ts", "src/b.ts", "util.ts"]);
        assert_eq!(
            saved[FILE_DIGESTS]["util.ts"],
            json!(sha256_hex(b"export function u(x: number) { return x }\n"))
        );
        assert_eq!(saved["files"], json!(3));
        assert!(
            !saved.to_string().contains(&root),
            "no path of this machine in a committed file: {saved}"
        );
        assert_eq!(m.unit, "src");
    }

    #[test]
    fn a_stale_recording_names_the_files_that_changed() {
        let (dir, m) = recorded_folder("digests-stale");
        std::fs::write(
            dir.join("util.ts"),
            "export function u(x: number) { return -x }\n",
        )
        .unwrap();
        std::fs::remove_file(dir.join("src/b.ts")).unwrap();
        std::fs::write(dir.join("src/c.ts"), "export const c = 1;\n").unwrap();
        let v = verify(&dir, &m, VerifyOptions::default());
        let stale = stale(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        let reason = v
            .problems
            .iter()
            .find(|p| p.contains("changed since it was recorded"))
            .unwrap_or_else(|| panic!("stale: {:?}", v.problems));
        assert!(
            reason.contains(
                "src changed since it was recorded (changed: util.ts (imported); added: src/c.ts; \
                 removed: src/b.ts)"
            ),
            "{reason}"
        );
        assert_eq!(stale.as_deref(), Some(reason.as_str()));
    }

    #[test]
    fn a_change_that_keeps_the_fingerprint_is_stale_by_its_digest() {
        // The fingerprint is 64 bits of FNV-1a: an edit can be made to keep it. Writing the new
        // fingerprint into the recording stands for such an edit; the file's digest still differs.
        let (dir, m) = recorded_folder("digests-collision");
        std::fs::write(dir.join("src/b.ts"), "export function g() { return 2 }\n").unwrap();
        let mut forged = saved(&dir);
        forged["fingerprint"] = json!(fingerprint(&m).unwrap().0);
        std::fs::write(dir.join(RECORDED_FROM), forged.to_string()).unwrap();
        let v = verify(&dir, &m, VerifyOptions::default());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("changed since it was recorded (changed: src/b.ts)")),
            "{:?}",
            v.problems
        );
    }

    #[test]
    fn a_recording_made_before_digests_is_judged_by_its_fingerprint() {
        let (dir, m) = recorded_folder("digests-legacy");
        let mut older = saved(&dir);
        older.as_object_mut().unwrap().remove(FILE_DIGESTS);
        std::fs::write(dir.join(RECORDED_FROM), older.to_string()).unwrap();
        let unchanged = verify(&dir, &m, VerifyOptions::default());
        std::fs::write(dir.join("src/b.ts"), "export function g() { return 2 }\n").unwrap();
        let changed = verify(&dir, &m, VerifyOptions::default());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(unchanged.ok(), "{:?}", unchanged.problems);
        assert!(
            changed.problems.iter().any(|p| p
                .starts_with("src changed since it was recorded: re-run `rust-anything record")),
            "{:?}",
            changed.problems
        );
    }

    #[test]
    fn a_long_list_of_changed_files_is_cut_with_a_count() {
        let m: Manifest = serde_json::from_value(json!({
            "schema": crate::bridge::SCHEMA,
            "root": "/repo",
            "unit": "src",
            "crate_name": "demo",
            "kind": "napi",
            "exports": [],
        }))
        .unwrap();
        let changes = FileChanges {
            changed: (1..=7).map(|n| format!("src/f{n}.ts")).collect(),
            ..FileChanges::default()
        };
        let reason = stale_reason(&m, Path::new("/repo/rust/src-rs"), Some(&changes));
        assert!(
            reason.contains(
                "(changed: src/f1.ts, src/f2.ts, src/f3.ts, src/f4.ts, src/f5.ts, 2 more)"
            ),
            "{reason}"
        );
    }

    #[test]
    fn a_recording_made_under_another_runtime_is_noted_not_failed() {
        let dir = Path::new("/repo/rust/a-rs");
        let saved = json!({ "runtime": { "program": "node", "version": "v22.11.0" } });
        let same = json!({ "program": "node", "version": "v22.11.0" });
        let newer = json!({ "program": "node", "version": "v24.1.0" });
        assert_eq!(runtime_note(&saved, Some(&same), dir), None);
        let note = runtime_note(&saved, Some(&newer), dir).unwrap();
        assert!(
            note.contains("made under `node` (v22.11.0) and this run uses `node` (v24.1.0)")
                && note.contains("`rust-anything record /repo/rust/a-rs`"),
            "{note}"
        );
        // Another program for the same language (`python` where it was `python3`) is a
        // difference too.
        let python3 = json!({ "runtime": { "program": "python3", "version": "Python 3.12.3" } });
        let python = json!({ "program": "python", "version": "Python 3.12.3" });
        assert!(runtime_note(&python3, Some(&python), dir).is_some());
        // Nothing to compare: a recording from before, or no runtime that runs now (the harness
        // will say that itself).
        assert_eq!(runtime_note(&json!({}), Some(&newer), dir), None);
        assert_eq!(runtime_note(&saved, None, dir), None);
    }

    #[test]
    fn the_same_runtime_with_other_icu_or_tz_data_is_noted() {
        let dir = Path::new("/repo/rust/a-rs");
        let saved = json!({ "runtime": {
            "program": "node", "version": "v24.15.0", "v8": "13.6", "icu": "77.1",
            "unicode": "16.0", "tz": "2025b"
        } });
        let same = saved["runtime"].clone();
        assert_eq!(runtime_note(&saved, Some(&same), dir), None);
        let mut system_icu = same.clone();
        system_icu["icu"] = json!("74.2");
        system_icu["tz"] = json!("2024a");
        let note = runtime_note(&saved, Some(&system_icu), dir).unwrap();
        assert!(
            note.contains("made under `node` v24.15.0 with other data than this run's (ICU 77.1 -> 74.2, tz data 2025b -> 2024a)"),
            "{note}"
        );
        let mut unknown = same.clone();
        unknown.as_object_mut().unwrap().remove("icu");
        assert_eq!(runtime_note(&saved, Some(&unknown), dir), None);
    }

    #[test]
    fn a_node_recording_saves_v8_icu_and_the_intl_locale() {
        let Some(now) = runtime_identity(crate::lang::Lang::Ts) else {
            eprintln!("skipped: node does not run here");
            return;
        };
        assert_eq!(now["program"], "node");
        assert!(now["version"].as_str().unwrap().starts_with('v'), "{now}");
        for key in ["v8", "icu", "unicode", "tz", "intl_locale"] {
            assert!(now[key].is_string(), "no {key}: {now}");
        }
        let banner = crate::doctor::probe("node", &["--version"]).unwrap();
        assert_eq!(now["version"], json!(banner), "{now}");
    }

    #[test]
    fn the_locale_is_saved_as_the_environment_holds_it() {
        let locale = locale_of(|name| (name == "LANG").then(|| "tr_TR.UTF-8".to_string()));
        assert_eq!(
            locale,
            json!({ "LC_ALL": null, "LC_CTYPE": null, "LC_MESSAGES": null, "LANG": "tr_TR.UTF-8" })
        );
        let (dir, _) = recorded_folder("locale-saved");
        let saved = saved(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(saved["locale"].is_object(), "{saved}");
        assert!(saved["locale"].get("LANG").is_some(), "{saved}");
    }

    #[test]
    fn the_invocation_is_saved_relative_to_the_crate_and_read_back() {
        let (dir, _) = recorded_folder("invocation");
        let crate_dir = dir.join("rust").join("unit");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::copy(dir.join(RECORDED_FROM), crate_dir.join(RECORDED_FROM)).unwrap();
        let missing = saved_invocation(&crate_dir).unwrap_err().to_string();
        let args: Vec<String> = ["record", "rust/unit", "--inputs", "in.jsonl", "--messages"]
            .map(String::from)
            .to_vec();
        save_invocation(&crate_dir, &args, &dir).unwrap();
        let saved_now = saved(&crate_dir);
        let back = saved_invocation(&crate_dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            missing.contains("does not say how the recording was made"),
            "{missing}"
        );
        assert_eq!(saved_now["invocation"]["cwd"], "../..", "{saved_now}");
        assert_eq!(saved_now["invocation"]["args"], json!(args));
        assert!(saved_now["fingerprint"].is_string(), "{saved_now}");
        assert_eq!(back.args, args);
        assert_eq!(back.cwd, crate_dir.join("../.."));
    }

    #[test]
    fn the_folder_of_an_invocation_is_relative_where_it_can_be() {
        assert_eq!(folder_from(Path::new("/a/b/c"), Path::new("/a/b/c")), ".");
        assert_eq!(folder_from(Path::new("/a/b/c"), Path::new("/a")), "../..");
        assert_eq!(
            folder_from(Path::new("/a/b"), Path::new("/a/x/y")),
            "../x/y"
        );
        assert_eq!(folder_from(Path::new("/a/b"), Path::new("/a/b/x")), "x");
    }

    #[test]
    fn runtime_mismatch_compares_the_saved_runtime_with_this_machine() {
        let Some(now) = runtime_identity(crate::lang::Lang::Ts) else {
            eprintln!("skipped: node does not run here");
            return;
        };
        let (dir, m) = recorded_folder("runtime-mismatch");
        let unsaved = runtime_mismatch(&dir, &m);
        let mut recorded = saved(&dir);
        recorded["runtime"] = json!({ "program": "node", "version": "v0.0.1" });
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let other = runtime_mismatch(&dir, &m);
        recorded["runtime"] = now;
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let same = runtime_mismatch(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(unsaved, None);
        assert!(
            other.is_some_and(|n| n.contains("made under `node` (v0.0.1)")),
            "a bench on another node says so"
        );
        assert_eq!(same, None);
    }

    #[test]
    fn verify_notes_the_runtime_only_when_asked() {
        let Some(now) = runtime_identity(crate::lang::Lang::Ts) else {
            eprintln!("skipped: node does not run here");
            return;
        };
        assert_eq!(now["program"], "node");
        let (dir, m) = recorded_folder("runtime-note");
        let mut recorded = saved(&dir);
        recorded["runtime"] = json!({ "program": "node", "version": "v0.0.1 (not this one)" });
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let asked = verify(
            &dir,
            &m,
            VerifyOptions {
                runtime: true,
                ..VerifyOptions::default()
            },
        );
        let quiet = verify(&dir, &m, VerifyOptions::default());
        recorded["runtime"] = now.clone();
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let same = verify(
            &dir,
            &m,
            VerifyOptions {
                runtime: true,
                ..VerifyOptions::default()
            },
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            asked.ok(),
            "a runtime note is not a problem: {:?}",
            asked.problems
        );
        assert!(
            asked
                .notes
                .iter()
                .any(|n| n.contains("made under `node` (v0.0.1 (not this one))")),
            "{:?}",
            asked.notes
        );
        assert!(
            !quiet.notes.iter().any(|n| n.contains("made under")),
            "{:?}",
            quiet.notes
        );
        assert!(
            !same.notes.iter().any(|n| n.contains("made under")),
            "{:?}",
            same.notes
        );
    }

    #[test]
    fn the_zone_is_what_tz_says_or_else_what_the_machine_is_set_to() {
        let dir = crate::app::temp_dir("zone-of").unwrap();
        let none = dir.join("none");
        let kolkata = || Some("Asia/Kolkata".to_string());
        // `TZ` names the zone, and the machine's file is not read.
        assert_eq!(
            zone_of(false, kolkata(), &none),
            json!({ "TZ": "Asia/Kolkata" })
        );
        // A pinned crate runs in UTC, whatever the shell says.
        assert_eq!(
            zone_of(true, kolkata(), &none),
            json!({ "TZ": "UTC", "pinned": true })
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/usr/share/zoneinfo/Europe/Berlin", dir.join("link"))
                .unwrap();
            assert_eq!(
                zone_of(false, None, &dir.join("link")),
                json!({ "TZ": null, "localtime": "Europe/Berlin" })
            );
            // An empty `TZ` reads no machine zone, in the C library or in ICU.
            assert_eq!(
                zone_of(false, Some(String::new()), &dir.join("link")),
                json!({ "TZ": "" })
            );
            std::fs::write(dir.join("copy"), b"TZif2 copied").unwrap();
            assert_eq!(
                zone_of(false, None, &dir.join("copy"))["localtime"],
                json!(format!("sha256:{}", sha256_hex(b"TZif2 copied")))
            );
            assert_eq!(
                zone_of(false, None, &none),
                json!({ "TZ": null, "localtime": null })
            );
        }
        #[cfg(not(unix))]
        assert_eq!(zone_of(false, None, &none), json!({ "TZ": null }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_recording_made_in_another_time_zone_is_noted_not_failed() {
        let dir = Path::new("/repo/rust/a-rs");
        let utc = json!({ "time_zone": { "TZ": "UTC" } });
        assert_eq!(zone_note(&utc, &json!({ "TZ": "UTC" }), dir), None);
        let pinned = json!({ "time_zone": { "TZ": "UTC", "pinned": true } });
        assert_eq!(zone_note(&pinned, &json!({ "TZ": "UTC" }), dir), None);
        let note = zone_note(&utc, &json!({ "TZ": "Asia/Kolkata" }), dir).unwrap();
        assert!(
            note.contains("made in `TZ=UTC` and this run is in `TZ=Asia/Kolkata`")
                && note.contains("run with `TZ` set to `UTC`")
                && note.contains("`rust-anything record /repo/rust/a-rs`"),
            "{note}"
        );
        // With `TZ` unset on both sides, the machine's zone decides.
        let berlin = json!({ "time_zone": { "TZ": null, "localtime": "Europe/Berlin" } });
        let machine = |zone: &str| json!({ "TZ": null, "localtime": zone });
        assert_eq!(zone_note(&berlin, &machine("Europe/Berlin"), dir), None);
        let note = zone_note(&berlin, &machine("Etc/UTC"), dir).unwrap();
        assert!(
            note.contains(
                "made in `Europe/Berlin` (/etc/localtime), `TZ` unset and this run is in \
                 `Etc/UTC` (/etc/localtime), `TZ` unset"
            ) && note.contains("`TZ` set to `Europe/Berlin`"),
            "{note}"
        );
        // UTC by the names every runtime reads alike is one zone, set by `TZ` or by the machine.
        assert_eq!(zone_note(&utc, &machine("Etc/UTC"), dir), None);
        let colon = json!({ "time_zone": { "TZ": ":Etc/UTC" } });
        assert_eq!(zone_note(&colon, &machine("UTC"), dir), None);
        // Not by other names: Node prints `GMT` as Greenwich Mean Time, and the C library prints
        // `Zulu` as `Zulu` where its zone file is not installed.
        for other in ["GMT", "Zulu"] {
            assert!(
                zone_note(&utc, &json!({ "TZ": other }), dir).is_some(),
                "{other}"
            );
        }
        // A machine with no zone file runs in UTC, in the C library and in ICU.
        let no_file = json!({ "TZ": null, "localtime": null });
        assert_eq!(zone_note(&utc, &no_file, dir), None);
        // Unset and empty are two settings: Node prints an empty `TZ` as `GMT+00:00`, in a zone it
        // does not know, whatever the machine is set to.
        let empty = json!({ "time_zone": { "TZ": "" } });
        let note = zone_note(&empty, &machine("Etc/UTC"), dir).unwrap();
        assert!(
            note.contains("made in `TZ` set but empty and this run is in `Etc/UTC`")
                && note.contains("run with `TZ` set but empty to compare like with like"),
            "{note}"
        );
        // A copied zone file has no name to suggest.
        let copied = json!({ "time_zone": { "TZ": null, "localtime": "sha256:0123456789abcdef" } });
        let note = zone_note(&copied, &json!({ "TZ": "UTC" }), dir).unwrap();
        assert!(
            note.contains("a copied zone file (sha256 0123456789ab...)")
                && !note.contains("`TZ` set to"),
            "{note}"
        );
        // A recording from before, and one whose original ran on a device.
        let note = zone_note(&json!({}), &json!({ "TZ": "UTC" }), dir).unwrap();
        assert!(
            note.contains("does not say which time zone it was made in")
                && note.contains("this run is in `TZ=UTC`"),
            "{note}"
        );
        let device = json!({ "time_zone": null });
        assert!(
            zone_note(&device, &json!({ "TZ": "UTC" }), dir)
                .is_some_and(|n| n.contains("does not say which time zone the original ran in"))
        );
    }

    #[test]
    fn verify_notes_the_time_zone_without_failing_the_recording() {
        let (dir, m) = recorded("zone-note");
        let here = verify(&dir, &m, VerifyOptions::default());
        let mut recorded = saved(&dir);
        let zone = recorded["time_zone"].clone();
        recorded["time_zone"] = json!({ "TZ": "Not/A_Zone" });
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let elsewhere = verify(&dir, &m, VerifyOptions::default());
        recorded.as_object_mut().unwrap().remove("time_zone");
        std::fs::write(dir.join(RECORDED_FROM), recorded.to_string()).unwrap();
        let older = verify(&dir, &m, VerifyOptions::default());
        let now = time_zone(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(zone, now, "record saves the zone it ran in");
        assert!(here.ok() && here.notes.is_empty(), "{here:?}");
        assert!(
            elsewhere.ok(),
            "a zone note is not a problem: {elsewhere:?}"
        );
        assert!(
            elsewhere
                .notes
                .iter()
                .any(|n| n.contains("made in `TZ=Not/A_Zone` and this run is in")),
            "{:?}",
            elsewhere.notes
        );
        assert!(
            older.ok(),
            "a recording from before is neither stale nor changed: {older:?}"
        );
        assert!(
            older
                .notes
                .iter()
                .any(|n| n.contains("does not say which time zone it was made in")),
            "{:?}",
            older.notes
        );
    }

    #[test]
    fn a_unit_that_reads_local_time_is_said_to_be_recorded_in_one_zone() {
        let (dir, m) = recorded("one-zone");
        let quiet = one_zone_note(&dir, &m);
        std::fs::write(
            dir.join("lib.ts"),
            "export function f(x: number) {\n  return new Date(x).getHours()\n}\n",
        )
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        let reads = local_time_reads(&m);
        let note = one_zone_note(&dir, &m);
        let zone = describe_zone(&time_zone(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(quiet, None, "the unit read no date");
        assert_eq!(reads, ["lib.ts:2"]);
        let note = note.unwrap();
        assert!(
            note.contains(&format!(
                "reads local time (lib.ts:2) and every recorded case ran in one time zone ({zone})"
            )) && note.contains("`America/St_Johns`"),
            "{note}"
        );
    }

    #[test]
    fn digest_keys_are_paths_a_person_writes() {
        assert_eq!(digest_key(Path::new("src/../util.ts")), "util.ts");
        assert_eq!(digest_key(Path::new("./a/./b.ts")), "a/b.ts");
        assert_eq!(digest_key(Path::new("../x.ts")), "../x.ts");
        assert_eq!(digest_key(Path::new("../../x.ts")), "../../x.ts");
        assert_eq!(digest_key(Path::new("../../../x.ts")), "../../../x.ts");
        assert_eq!(digest_key(Path::new("a/../../../x.ts")), "../../x.ts");
        assert_eq!(
            digest_key(Path::new("/home/someone/x.ts")),
            "(outside the repository)/x.ts"
        );
    }

    fn per_export() -> VerifyOptions {
        VerifyOptions {
            per_export: true,
            ..VerifyOptions::default()
        }
    }

    #[test]
    fn an_untouched_recording_verifies() {
        let (dir, m) = recorded("verify-ok");
        let v = verify(&dir, &m, per_export());
        assert!(v.ok(), "{:?}", v.problems);
        assert_eq!(v.cases, 3);
        assert!(v.notes.is_empty(), "{:?}", v.notes);
    }

    #[test]
    fn deleting_recorded_from_json_fails_instead_of_switching_the_checks_off() {
        // The audit's top finding: with the file gone, `stale` and `cases_tampered` both say
        // `None`, and an agent could then delete the failing lines of cases.jsonl.
        let (dir, m) = recorded("verify-deleted");
        std::fs::remove_file(dir.join(RECORDED_FROM)).unwrap();
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n",
        )
        .unwrap();
        assert_eq!(cases_tampered(&dir), None, "the old check saw nothing");
        let v = verify(&dir, &m, per_export());
        assert!(!v.ok());
        assert!(
            v.problems[0].contains("cannot be verified"),
            "{:?}",
            v.problems
        );
        assert!(
            v.problems[0].contains("rust-anything record"),
            "{:?}",
            v.problems
        );
    }

    #[test]
    fn deleting_cases_jsonl_fails_when_a_recording_was_made() {
        let (dir, m) = recorded("verify-no-cases");
        std::fs::remove_file(dir.join(crate::harness::CASES)).unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(!v.ok(), "a deleted recording must not pass");
        assert!(
            v.problems[0].contains("rust-anything record"),
            "{:?}",
            v.problems
        );
        // With neither file there is simply no recording: the caller says so itself.
        std::fs::remove_file(dir.join(RECORDED_FROM)).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
    }

    #[test]
    fn an_original_replaced_by_something_else_fails() {
        let (dir, m) = recorded("verify-unreadable");
        // A directory with the name of the unit file: it exists, and reading it fails.
        let unit = m.root.join(&m.unit);
        std::fs::remove_file(&unit).unwrap();
        std::fs::create_dir_all(unit.join("sub")).unwrap();
        std::fs::write(unit.join("sub").join("a.bin"), [0xff, 0xfe]).unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(
            !v.ok()
                && v.problems
                    .iter()
                    .any(|p| p.contains("changed") || p.contains("could not be read")),
            "{:?} {:?}",
            v.problems,
            v.notes
        );
    }

    #[test]
    fn a_recording_without_a_case_hash_fails_unless_marked_legacy() {
        let (dir, m) = recorded("verify-legacy");
        let mut saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        saved.as_object_mut().unwrap().remove("cases_hash");
        std::fs::write(dir.join(RECORDED_FROM), saved.to_string()).unwrap();
        assert!(!verify(&dir, &m, per_export()).ok());
        // A recording made before fingerprints is accepted only when it says so, and the
        // verdict carries the note.
        std::fs::write(
            dir.join(crate::bridge::MANIFEST),
            "{\"legacy_recording\": true}\n",
        )
        .unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(v.ok(), "{:?}", v.problems);
        assert!(v.legacy);
        assert!(
            v.notes.iter().any(|n| n.contains("legacy recording")),
            "{:?}",
            v.notes
        );
    }

    #[test]
    fn an_edited_removed_or_stale_recording_fails() {
        let (dir, m) = recorded("verify-edited");
        let cases = dir.join(crate::harness::CASES);
        let original = std::fs::read_to_string(&cases).unwrap();
        // One line removed.
        std::fs::write(
            &cases,
            original.lines().skip(1).collect::<Vec<_>>().join("\n") + "\n",
        )
        .unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems.iter().any(|p| p.contains("edited or removed")),
            "{:?}",
            v.problems
        );
        // One value edited in place, same number of lines.
        std::fs::write(&cases, original.replace("\"ok\":2", "\"ok\":9")).unwrap();
        assert!(!verify(&dir, &m, per_export()).ok());
        // Restored, then the original changes.
        std::fs::write(&cases, &original).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
        std::fs::write(
            dir.join("lib.ts"),
            "export function f(x: number) { return x + 1 }\n",
        )
        .unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("changed since it was recorded")),
            "{:?}",
            v.problems
        );
    }

    /// Makes the recording in `dir` the one rust-anything 5.2 left: the fingerprint of its import
    /// walk, and no `closure`.
    fn as_recorded_by_5_2(dir: &Path, m: &Manifest) {
        let mut saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        let (legacy, files) = legacy_fingerprint(m).unwrap();
        saved["fingerprint"] = json!(legacy);
        saved["files"] = json!(files);
        saved.as_object_mut().unwrap().remove("closure");
        std::fs::write(dir.join(RECORDED_FROM), saved.to_string()).unwrap();
    }

    #[test]
    fn a_recording_of_the_old_import_walk_stands_while_what_it_covered_is_unchanged() {
        // The old walk hashed a file under each path it reached it by, so its fingerprint differs
        // from today's for the same files: that alone is not a change of the original.
        let (dir, m) = recorded("fingerprint-legacy-walk");
        std::fs::create_dir_all(dir.join("p")).unwrap();
        std::fs::create_dir_all(dir.join("q")).unwrap();
        std::fs::write(
            dir.join("lib.ts"),
            "import { a } from './p/a'\nexport function f(x: number) { return a(x) }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("p/a.ts"),
            "import { b } from '../q/b'\nexport const a = (x: number) => x\nexport const c = () => b\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("q/b.ts"),
            "import { c } from '../p/a'\nexport const b = () => c\n",
        )
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        assert_eq!(saved["closure"], json!(CLOSURE));
        assert_eq!(saved["files"], json!(3));
        as_recorded_by_5_2(&dir, &m);
        assert_ne!(
            legacy_fingerprint(&m).unwrap().0,
            fingerprint(&m).unwrap().0
        );
        let v = verify(&dir, &m, per_export());
        assert!(v.ok(), "{:?}", v.problems);
        assert_eq!(stale(&dir, &m), None);
        // A file it covered changes: stale, as before.
        std::fs::write(
            dir.join("q/b.ts"),
            "import { c } from '../p/a'\nexport const b = () => c() + 1\n",
        )
        .unwrap();
        let v = verify(&dir, &m, per_export());
        let found = stale(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            v.problems.iter().any(|p| p.contains(CHANGED)),
            "{:?}",
            v.problems
        );
        assert!(found.is_some_and(|s| s.contains(CHANGED)));
    }

    #[test]
    fn a_recording_of_the_old_import_walk_does_not_stand_for_files_it_never_covered() {
        // The old walk did not follow tsconfig `paths`: whatever the unit reaches that way was
        // never fingerprinted, so a match of the old fingerprint says nothing about it.
        let (dir, m) = recorded("fingerprint-legacy-alias");
        std::fs::create_dir_all(dir.join("libs")).unwrap();
        std::fs::write(
            dir.join("tsconfig.json"),
            r#"{"compilerOptions": {"paths": {"@lib/*": ["libs/*"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("libs/helper.ts"),
            "export const h = (x: number) => x\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("lib.ts"),
            "import { h } from '@lib/helper'\nexport function f(x: number) { return h(x) }\n",
        )
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        as_recorded_by_5_2(&dir, &m);
        let v = verify(&dir, &m, per_export());
        let found = stale(&dir, &m);
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains(UNCOVERED) && p.contains("libs/helper.ts")),
            "{:?}",
            v.problems
        );
        assert!(
            v.problems.iter().all(|p| is_stale_problem(p)),
            "{:?}",
            v.problems
        );
        assert!(found.is_some_and(|s| s.contains(UNCOVERED)));
        // Recorded again, the fingerprint covers the helper: it stands, and a change to the
        // helper makes it stale.
        save_fingerprint(&dir, &m, None).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
        std::fs::write(
            dir.join("libs/helper.ts"),
            "export const h = (x: number) => x + 1\n",
        )
        .unwrap();
        let found = stale(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(found.is_some_and(|s| s.contains(CHANGED)));
    }

    #[test]
    fn switching_a_unit_on_does_not_make_its_recording_stale() {
        // `enable` writes a block into the original; the fingerprint is of the file without it.
        let (dir, m) = recorded("verify-enabled");
        let text = std::fs::read_to_string(dir.join("lib.ts")).unwrap();
        let block = "// >>> rust-anything: demo is on. `rust-anything disable x` removes this block.\nf = native.f\n// <<< rust-anything: demo\n";
        std::fs::write(dir.join("lib.ts"), format!("{block}{text}")).unwrap();
        assert_eq!(stale(&dir, &m), None);
        assert!(verify(&dir, &m, per_export()).ok());
    }

    #[test]
    fn an_empty_recording_and_an_export_without_a_case_fail() {
        let (dir, m) = recorded("verify-thin");
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"g\",\"args\":[],\"ok\":1}\n",
        )
        .unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("no recorded case for f")),
            "{:?}",
            v.problems
        );
        // `diff` and `map` do not ask for a case per export.
        assert!(verify(&dir, &m, VerifyOptions::default()).ok());
        std::fs::write(dir.join(crate::harness::CASES), "").unwrap();
        save_fingerprint(&dir, &m, None).unwrap();
        let v = verify(&dir, &m, VerifyOptions::default());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("holds no recorded case")),
            "{:?}",
            v.problems
        );
    }

    #[test]
    fn cases_record_dropped_fail_until_accepted_by_number() {
        let (dir, m) = recorded("verify-dropped");
        let mut saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        saved["generated"] = json!(10);
        saved["dropped"] = json!(7);
        std::fs::write(dir.join(RECORDED_FROM), saved.to_string()).unwrap();
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("could not record 7 of the 10")),
            "{:?}",
            v.problems
        );
        let accepted = VerifyOptions {
            accept_dropped: Some(7),
            ..per_export()
        };
        assert!(verify(&dir, &m, accepted).ok());
        // A recording that does not say (older than the counts) is not failed for it.
        saved.as_object_mut().unwrap().remove("dropped");
        std::fs::write(dir.join(RECORDED_FROM), saved.to_string()).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
    }

    #[test]
    fn loosening_the_comparison_after_record_fails_the_recording() {
        let (dir, mut m) = recorded("verify-loosened");
        m.float_tolerance = Some(0.5);
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("loosened after `record`")),
            "{:?}",
            v.problems
        );
        // Recorded under that setting, it verifies, and says so on every verdict.
        save_fingerprint(&dir, &m, None).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
        assert!(
            Loosening {
                float_tolerance: Some(0.5),
                ..Loosening::default()
            }
            .line()
            .contains("float tolerance 0.5")
        );
        assert_eq!(Loosening::default().line(), "comparison: exact");
    }

    #[test]
    fn turning_messages_off_after_record_fails_the_recording() {
        let (dir, mut m) = recorded("verify-messages");
        m.messages = true;
        save_fingerprint(&dir, &m, None).unwrap();
        assert!(verify(&dir, &m, per_export()).ok());
        m.messages = false;
        let v = verify(&dir, &m, per_export());
        assert!(
            v.problems
                .iter()
                .any(|p| p.contains("error messages were compared")),
            "{:?}",
            v.problems
        );
        // Turning them on after `record` only holds the port to more.
        save_fingerprint(&dir, &m, None).unwrap();
        m.messages = true;
        assert!(verify(&dir, &m, per_export()).ok());
    }

    #[test]
    fn recorded_errors_are_counted_where_only_their_class_is_compared() {
        let (dir, mut m) = recorded("loosening-messages");
        std::fs::write(
            dir.join(crate::harness::CASES),
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n\
             {\"fn\":\"f\",\"args\":[2],\"error\":\"bad\",\"error_type\":\"RangeError\"}\n\
             {\"class\":\"C\",\"ctor\":[],\"calls\":[],\"results\":[{\"ok\":true},{\"error\":\"x\"}]}\n",
        )
        .unwrap();
        m.save(&dir).unwrap();
        let read = Loosening::read(&dir);
        assert_eq!((read.messages, read.unchecked_messages), (false, 2));
        assert!(read.messages_line().unwrap().contains("2 recorded errors"));
        assert_eq!(read.line(), "comparison: exact");
        m.messages = true;
        m.save(&dir).unwrap();
        let read = Loosening::read(&dir);
        assert_eq!((read.messages, read.messages_line()), (true, None));
        // Go, C and Swift compare an error's text already: nothing to say.
        m.messages = false;
        m.language = crate::lang::Lang::Go;
        m.save(&dir).unwrap();
        assert_eq!(Loosening::read(&dir).messages_line(), None);
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn from_goes_last_and_an_existing_one_stays() {
        let from = json!({ "source": "inputs", "line": 3 });
        assert_eq!(
            with_from(r#"{"fn":"f","args":[1.0],"ok":1e21}"#, &from),
            r#"{"fn":"f","args":[1.0],"ok":1e21,"from":{"source":"inputs","line":3}}"#
        );
        let had = r#"{"fn":"f","args":[],"from":{"source":"tests"}}"#;
        assert_eq!(with_from(had, &from), had);
        assert_eq!(
            with_from("{}", &from),
            r#"{"from":{"source":"inputs","line":3}}"#
        );
        assert_eq!(with_from("[1]", &from), "[1]");
        assert_eq!(with_from("{not json}", &from), "{not json}");
    }

    #[test]
    fn each_recorded_line_gets_the_source_of_its_input() {
        let inputs = vec![
            json!({ "fn": "f", "args": [1], "module": "m" }),
            json!({ "fn": "f", "args": [2], "module": "m", "from": { "source": "tests", "test": "a" } }),
            json!({ "fn": "f", "args": [3], "module": "m", "from": { "source": "inputs", "line": 1 } }),
            json!({ "fn": "f", "args": [4], "module": "m", "from": { "source": "inputs", "line": 2 } }),
        ];
        // The driver left out input 2 and wrote the arguments of input 3 as floats.
        let text = "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n{\"fn\":\"f\",\"args\":[2],\"ok\":2}\n{\"fn\":\"f\",\"args\":[4.0],\"ok\":4}\n";
        let stamped = stamp_sources(text, &inputs, crate::lang::Lang::Ts).unwrap();
        let lines: Vec<&str> = stamped.lines().collect();
        assert_eq!(lines[0], r#"{"fn":"f","args":[1],"ok":1}"#);
        assert!(
            lines[1].ends_with(r#","from":{"source":"tests","test":"a"}}"#),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].ends_with(r#","from":{"source":"inputs","line":2}}"#),
            "{}",
            lines[2]
        );
        assert_eq!(
            stamp_sources(text, &inputs[..1], crate::lang::Lang::Ts),
            None
        );
    }

    #[test]
    fn python_recording_keeps_the_source_of_integer_and_float_inputs_separate() {
        let inputs = vec![
            json!({ "fn": "is_odd", "args": [3], "from": { "source": "inputs", "line": 1 } }),
            json!({ "fn": "is_odd", "args": [3.0], "from": { "source": "inputs", "line": 2 } }),
        ];
        let text = concat!(
            r#"{"fn":"is_odd","args":[3],"ok":true}"#,
            "\n",
            r#"{"fn":"is_odd","args":[3.0],"error":"TypeError"}"#,
            "\n",
        );
        let stamped = stamp_sources(text, &inputs, crate::lang::Lang::Python).unwrap();
        let lines: Vec<&str> = stamped.lines().collect();
        assert!(lines[0].ends_with(r#""line":1}}"#), "{}", lines[0]);
        assert!(lines[1].ends_with(r#""line":2}}"#), "{}", lines[1]);
    }

    #[test]
    fn a_source_reads_as_one_line_and_redacts_its_test_name() {
        let tests =
            json!({ "source": "tests", "test": "adds two", "file": "t.test.ts", "line": 12 });
        assert_eq!(
            source_label(Some(&tests), true),
            r#"tests "adds two" (t.test.ts:12)"#
        );
        assert_eq!(
            source_label(
                Some(&json!({ "source": "fuzz", "seed": 7, "round": 2 })),
                true
            ),
            "fuzz seed 7 round 2"
        );
        assert_eq!(source_label(None, true), "generated");
        assert_eq!(source_label(None, false), "unknown");
        assert_eq!(
            redact_from(&tests),
            json!({ "source": "tests", "file": "t.test.ts", "line": 12 })
        );
    }

    #[test]
    fn rehashing_keeps_a_rewritten_recording_trusted() {
        let dir = std::env::temp_dir().join(format!("ra-rehash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cases = dir.join(crate::harness::CASES);
        std::fs::write(
            &cases,
            "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n{\"fn\":\"f\",\"args\":[2],\"ok\":1}\n",
        )
        .unwrap();
        let text = std::fs::read_to_string(&cases).unwrap();
        std::fs::write(
            dir.join(RECORDED_FROM),
            json!({ "cases": 2, "cases_hash": cases_hash(&text, 2), "sources": true }).to_string(),
        )
        .unwrap();
        assert!(sources_kept(&dir));
        std::fs::write(&cases, "{\"fn\":\"f\",\"args\":[1],\"ok\":1}\n").unwrap();
        let edited = cases_tampered(&dir);
        rehash_cases(&dir, &text, json!({ "dropped": 1, "from": 2 })).unwrap();
        let after = cases_tampered(&dir);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDED_FROM)).unwrap())
                .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(edited.is_some());
        assert_eq!(after, None);
        assert_eq!(
            (
                saved["cases"].clone(),
                saved["minimized"]["dropped"].clone()
            ),
            (json!(1), json!(1))
        );
        assert_eq!(saved["sources"], json!(true));
    }
}
