//! What the CLI last found for a crate, kept where any tool can read it.
//!
//! `gate`, `diff` and `report` each save their last result under `<crate>/.rust-anything/`
//! (`last-gate.json`, `last-diff.json`) or next to the card (`report.json`), stamped with the
//! time and the port version they ran on. The port version is a hash of what decides the port's
//! behavior: `src/`, additional Rust sources counted by the gate, `Cargo.toml`, `cases.jsonl`, `known-diffs.jsonl`, `known-failures.txt` and
//! `rust-anything.json`. A saved result whose `port` differs from [`port_version`] now was made
//! on another version of the port.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

/// The version of the JSON each command prints, `rust-anything/<command>@1` as `report` already
/// says. It goes up only when a field is removed or changes meaning; new fields keep it.
pub fn schema(command: &str) -> String {
    match command {
        "analyze" => crate::analyze::SCHEMA,
        "profile" => crate::profile::SCHEMA,
        "report" => crate::card::SCHEMA,
        "obligations" => crate::obligations::SCHEMA,
        "evidence" => crate::obligations::evidence::EVIDENCE_SCHEMA,
        "standing" => crate::obligations::standing::STANDING_SCHEMA,
        "fallbacks" => crate::obligations::standing::FALLBACKS_SCHEMA,
        _ => return format!("rust-anything/{command}@1"),
    }
    .to_string()
}

/// The commands whose JSON carries a `schema`, for `--version --json`.
pub const SCHEMAS: [&str; 29] = [
    "batch-sweep",
    "coverage",
    "mutate",
    "equiv",
    "confidence",
    "next",
    "contract",
    "map",
    "gate",
    "diff",
    "report",
    "enable",
    "disable",
    "selftest",
    "error",
    "spec-check",
    "spec-approve",
    "spec-approved",
    "analyze",
    "profile",
    "obligations",
    "evidence",
    "standing",
    "fallbacks",
    "explore",
    "minimize",
    "worth-it",
    "projects",
    "drift",
];

pub const LAST_MUTATION: &str = ".rust-anything/last-mutation.json";
pub const LAST_GATE: &str = ".rust-anything/last-gate.json";
pub const LAST_DIFF: &str = ".rust-anything/last-diff.json";
pub(crate) const DEFAULT_DIFF: &str = ".rust-anything/last-default-diff.json";

const INPUTS: [&str; 5] = [
    "Cargo.toml",
    "cases.jsonl",
    "known-diffs.jsonl",
    crate::known_failures::FILE,
    crate::bridge::MANIFEST,
];

/// The files under `dir`, symbolic links followed (cargo compiles what they point at), each
/// folder once. A linked folder, and a folder already read through a link, is listed too, so
/// its name counts when its files are not read under it. Whether `dir` was read.
fn files_under(
    dir: &Path,
    seen: &mut std::collections::HashSet<std::path::PathBuf>,
    out: &mut Vec<std::path::PathBuf>,
) -> bool {
    if !dir.canonicalize().is_ok_and(|real| seen.insert(real)) {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        match std::fs::metadata(e.path()) {
            Ok(t) if t.is_dir() => {
                let linked = e.file_type().is_ok_and(|t| t.is_symlink());
                if !files_under(&e.path(), seen, out) || linked {
                    out.push(e.path());
                }
            }
            Ok(t) if t.is_file() => out.push(e.path()),
            _ => {}
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn note_file_read() {
    probe::note_read();
}

/// 16 hex digits of a SHA-256 over the port's inputs, their paths relative to the crate
/// included, so a renamed file is another version.
pub fn port_version(crate_dir: &Path) -> String {
    port_version_with(crate_dir, None)
}

fn port_version_with(
    crate_dir: &Path,
    mut digests: Option<&mut crate::contract::FileDigests>,
) -> String {
    let mut files = Vec::new();
    let _ = files_under(
        &crate_dir.join("src"),
        &mut std::collections::HashSet::new(),
        &mut files,
    );
    // A path dependency may include a module outside src/ via #[path].
    // Include every extra Rust file the size guard would otherwise exempt.
    // Preserve existing file order for ordinary crates and linked sources.
    let mut extra = crate::gate::source_rs(crate_dir);
    // Cargo can disable or replace build.rs. Apply the same rule as the
    // freshness check, including explicit targets and custom entry files.
    if let Ok(manifest) = crate::gate::cargo_manifest(crate_dir) {
        let _ = crate::gate::cargo_sources(crate_dir, manifest.as_ref(), &mut extra);
    }
    let mut covered: std::collections::HashSet<_> = files.iter().cloned().collect();
    files.extend(
        extra
            .into_iter()
            .filter(|p| covered.insert(p.clone()) && p.is_file()),
    );
    files.extend(
        INPUTS
            .iter()
            .map(|f| crate_dir.join(f))
            .filter(|p| p.is_file()),
    );
    let mut h = Sha256::new();
    for f in files {
        let rel = f.strip_prefix(crate_dir).unwrap_or(&f);
        h.update(rel.to_string_lossy().replace('\\', "/").as_bytes());
        h.update([0]);
        // The legacy port stamp gives an unreadable path empty contents. Roll
        // back partial reads, and never cache such a digest for the stricter check.
        let mut next = h.clone();
        let mut digest = digests.as_ref().map(|_| Sha256::new());
        if crate::contract::hash_file(&f, &mut next, digest.as_mut()).is_ok() {
            h = next;
            if let (Some(cache), Some(digest)) = (digests.as_deref_mut(), digest) {
                cache.insert(f, digest.finalize().into());
            }
        }
        h.update([0]);
    }
    let digest = h.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Drivers load or compile these wrappers alongside the native artifact. Include
/// additions and removals, even under ignored folders such as wasm-bindgen's pkg/.
/// Exclude compiler outputs and interpreter caches that replay can regenerate.
fn loader_sources(
    dir: &Path,
    manifest: &crate::bridge::Manifest,
    sources: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    use crate::{bridge::Kind, lang::Lang};
    let (folder, extensions): (&str, &[&str]) = match (manifest.kind, manifest.language) {
        (Kind::Wasm, _) => ("pkg", &["js", "cjs", "mjs", "json"]),
        (Kind::Pyo3, _) => ("python", &["py"]),
        (Kind::Ffi, Lang::Go) => ("go", &["go", "mod", "sum", "c", "h"]),
        (Kind::Ffi, Lang::Java | Lang::Kotlin) => ("java", &["java"]),
        (Kind::Ffi, Lang::Ruby) => ("ruby", &["rb"]),
        (Kind::Ffi, Lang::Php) => ("php", &["php"]),
        (Kind::Ffi, Lang::Csharp) => ("cs", &["cs"]),
        (Kind::Ffi, Lang::Powershell) => ("ps", &["ps1", "psm1"]),
        (Kind::Ffi, Lang::Swift) => ("swift", &["swift", "modulemap", "h"]),
        // N-API uses index.cjs, already included below. C uses the manifest directly.
        _ => return Ok(()),
    };
    let root = dir.join(folder);
    if !root.try_exists()? {
        return Ok(());
    }
    for entry in ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .build()
    {
        let entry = entry?;
        let path = entry.path();
        anyhow::ensure!(
            !entry.path_is_symlink() || !path.is_dir(),
            "cannot fingerprint a linked loader directory"
        );
        if !entry.file_type().is_some_and(|t| t.is_dir())
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| extensions.contains(&ext))
        {
            sources.push(entry.into_path());
        }
    }
    Ok(())
}

/// Bind an observation to more than the historical port stamp. Include the recording
/// receipt, comparison settings, local Rust dependencies and generated entry points.
/// This describes a local snapshot. It does not attest to a machine or toolchain.
pub(crate) fn evidence_id(dir: &Path) -> anyhow::Result<String> {
    let dir = dir.canonicalize()?;
    let manifest = crate::bridge::Manifest::load(&dir)?;
    inputs_id(&dir, &manifest)
}

fn inputs_id(dir: &Path, manifest: &crate::bridge::Manifest) -> anyhow::Result<String> {
    let mut sources = crate::gate::evidence_sources(dir)?;
    loader_sources(dir, manifest, &mut sources)?;
    sources.extend(
        [
            "Cargo.lock",
            "index.cjs",
            "index.js",
            "index.mjs",
            "pyproject.toml",
        ]
        .map(|file| dir.join(file)),
    );
    source_id(dir, sources)
}

fn source_id(dir: &Path, mut sources: Vec<PathBuf>) -> anyhow::Result<String> {
    sources.sort();
    sources.dedup();
    let files = sources
        .iter()
        .map(|path| {
            path.strip_prefix(dir)
                .unwrap_or(path)
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("cannot fingerprint a non-UTF-8 source path"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut digests = crate::contract::FileDigests::new();
    let mut hash = Sha256::new();
    hash.update(b"rust-anything/evidence@1\0");
    hash.update(port_version_with(dir, Some(&mut digests)));
    hash.update(crate::contract::agent_inputs_with(dir, &mut digests)?);
    hash.update(crate::contract::fingerprint_with(
        dir,
        &files,
        &mut digests,
    )?);
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Capture gate inputs before any check runs. A first build can create its
/// lockfile, native library and wasm bindings. Those outputs are bound by the
/// replay ID once the build has finished.
pub(crate) fn gate_source_id(dir: &Path, had_lockfile: bool) -> anyhow::Result<String> {
    let dir = dir.canonicalize()?;
    let mut files = crate::gate::evidence_sources(&dir)?;
    if !had_lockfile {
        let lock = crate::gate::cargo_lockfile(&dir)?;
        files.retain(|path| path != &lock);
    }
    source_id(&dir, files)
}

/// Cached results refer to a particular built library as well as the source.
pub(crate) fn replay_id(dir: &Path) -> Option<String> {
    let dir = dir.canonicalize().ok()?;
    let manifest = crate::bridge::Manifest::load(&dir).ok()?;
    if manifest.kind == crate::bridge::Kind::Wasm {
        // A JS-only stand-in can help diagnose an old build, but cannot attest
        // to the complete wasm-bindgen output that the generated loader uses.
        let pkg = dir.join("pkg");
        let lib = manifest.lib_name();
        if !dir.join("index.cjs").is_file()
            || !pkg.join(format!("{lib}.js")).is_file()
            || !pkg.join(format!("{lib}_bg.wasm")).is_file()
        {
            return None;
        }
    }
    let artifact = crate::harness::replay_artifact(&dir, &manifest)?;
    if !artifact.is_file() {
        return None;
    }
    let mut hash = Sha256::new();
    // Earlier receipts did not distinguish a replay under custom Node options.
    hash.update(b"rust-anything/default-replay@1\0");
    hash.update(inputs_id(&dir, &manifest).ok()?);
    hash.update(crate::contract::fingerprint(&dir, &[artifact.to_str()?]).ok()?);
    Some(
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// Additional Node options can change module resolution and preload code. Such
/// runs may still be saved for diagnostics, but cannot certify the default run.
pub(crate) fn replay_id_for_run(dir: &Path, node_args: &[String]) -> Option<String> {
    if !node_args.is_empty() {
        return None;
    }
    replay_id(dir)
}

/// Now, in UTC to the second: `2026-11-28T10:15:03Z`.
pub fn now() -> String {
    crate::audit::utc(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
}

/// The time, schema and port version every saved and printed result carries.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize, PartialEq)]
pub struct Stamp {
    pub schema: String,
    /// When the command ran, UTC.
    pub at: String,
    /// [`port_version`] of the crate it ran on.
    pub port: String,
    /// The rust-anything, toolchain and settings that made a receipt, as one hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_id: Option<String>,
}

impl Stamp {
    pub fn new(crate_dir: &Path, command: &str) -> Stamp {
        Stamp::of(port_version(crate_dir), command)
    }

    /// A stamp for a run that read the port at version `port`: taken before the run, so an edit
    /// made while it ran does not pass for the code it checked.
    pub fn of(port: String, command: &str) -> Stamp {
        Stamp {
            schema: schema(command),
            at: now(),
            port,
            verifier_id: None,
        }
    }

    /// A stamp for a result other commands will rely on: it also names what made it.
    pub(crate) fn receipt(crate_dir: &Path, command: &str) -> Stamp {
        Stamp {
            verifier_id: crate::verifier::id(crate_dir),
            ..Stamp::new(crate_dir, command)
        }
    }
}

/// Writes `value` to `crate_dir/rel`. The result was already printed, so a file that cannot
/// be written is a warning.
pub fn save<T: Serialize>(crate_dir: &Path, rel: &str, value: &T) {
    save_result(crate_dir, rel, value);
}

/// Return persistence status independently of the verdict of the experiment.
pub(crate) fn save_result<T: Serialize>(crate_dir: &Path, rel: &str, value: &T) -> bool {
    let path = crate_dir.join(rel);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(anyhow::Error::from)
        .and_then(|()| Ok(serde_json::to_string_pretty(value)? + "\n"))
        .and_then(|text| Ok(write_whole(&path, &text)?));
    if let Err(e) = written {
        eprintln!("warning: {} was not written: {e:#}", path.display());
        return false;
    }
    true
}

/// `path` holding all of `text`, or still holding what it had.
///
/// Writing in place empties the file first: a `gate` or `diff` stopped between that and the write
/// (Ctrl-C, a CI timeout, a full disk) leaves `last-gate.json` empty, and [`load`] reads an empty
/// file as no record at all, so `map --json` drops the `last_gate` it reported for that unit
/// before, and nothing says the record is gone. The copy is renamed over `path` instead, as
/// `bridge` writes the files of a generated crate.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{seq}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Whether the rust-anything, toolchain and settings in effect now made this saved result.
pub(crate) fn same_verifier(crate_dir: &Path, saved: &serde_json::Value) -> bool {
    saved["verifier_id"]
        .as_str()
        .is_some_and(|made_by| crate::verifier::id(crate_dir).as_deref() == Some(made_by))
}

pub fn load<T: DeserializeOwned>(crate_dir: &Path, rel: &str) -> Option<T> {
    let text = std::fs::read_to_string(crate_dir.join(rel)).ok()?;
    serde_json::from_str(crate::lang::without_bom(&text)).ok()
}

/// `text` with the repository's absolute path taken out, so `built /home/me/app/rust/x/x.node`
/// reads `built rust/x/x.node`.
pub fn relative_to_repo(text: &str, repo: &Path) -> String {
    let mut roots: Vec<String> = Vec::new();
    for root in [Some(repo.to_path_buf()), repo.canonicalize().ok()]
        .into_iter()
        .flatten()
    {
        let root = root
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_string();
        if let Some(short) = root.strip_prefix("/private") {
            roots.push(short.to_string());
        } else if root.starts_with("/var/") || root.starts_with("/tmp/") {
            roots.push(format!("/private{root}"));
        }
        roots.push(root);
    }
    roots.sort_by_key(|r| std::cmp::Reverse(r.len()));
    let mut out = text.to_string();
    for root in roots.iter().filter(|r| r.len() > 1) {
        out = out
            .replace(&format!("{root}/"), "")
            .replace(&format!("{root}\\"), "");
    }
    out
}

#[cfg(test)]
mod probe {
    use std::cell::Cell;

    thread_local! {
        static FILE_READS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn note_read() {
        FILE_READS.with(|reads| reads.set(reads.get() + 1));
    }

    pub(crate) fn reads() -> usize {
        FILE_READS.with(Cell::get)
    }

    pub(crate) fn reset() {
        FILE_READS.with(|reads| reads.set(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(kind: &str, language: &str) -> crate::harness::Scratch {
        let scratch = crate::harness::Scratch(crate::app::temp_dir("evidence").unwrap());
        let dir = scratch.path();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname='unit'\nversion='0.1.0'\n",
        )
        .unwrap();
        let manifest = serde_json::json!({
            "schema": crate::bridge::SCHEMA,
            "root": ".",
            "unit": "check",
            "language": language,
            "kind": kind,
            "crate_name": "unit",
            "exports": [crate::ts::exports::ExportedFn { name: "add".into(), ..Default::default() }]
        });
        fs::write(dir.join(crate::bridge::MANIFEST), manifest.to_string()).unwrap();
        scratch
    }

    #[test]
    fn source_id_reads_each_input_once() {
        let scratch = fixture("napi", "ts");
        let dir = scratch.path();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn add() {}\n").unwrap();
        fs::write(dir.join("cases.jsonl"), "{}\n").unwrap();
        probe::reset();
        let id = gate_source_id(dir, true).unwrap();
        assert_eq!(id.len(), 64);
        assert_eq!(
            probe::reads(),
            4,
            "the source, manifest, Cargo.toml and cases are each read once"
        );
    }

    #[test]
    fn shared_digests_preserve_streaming_hashes_and_expire_between_snapshots() {
        let scratch = fixture("napi", "ts");
        let dir = scratch.path();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn add() {}\n").unwrap();
        let mut cases = vec![b'x'; 65537];
        fs::write(dir.join("cases.jsonl"), &cases).unwrap();
        let mut legacy = Sha256::new();
        for path in [
            "src/lib.rs",
            "Cargo.toml",
            "cases.jsonl",
            crate::bridge::MANIFEST,
        ] {
            legacy.update(path.as_bytes());
            legacy.update([0]);
            legacy.update(fs::read(dir.join(path)).unwrap());
            legacy.update([0]);
        }
        let expected = legacy.finalize()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut digests = crate::contract::FileDigests::new();
        assert_eq!(port_version_with(dir, Some(&mut digests)), expected);
        assert_eq!(port_version(dir), expected);
        assert_eq!(digests.len(), 4);
        let expected_file: [u8; 32] = Sha256::digest(&cases).into();
        assert_eq!(digests[&dir.join("cases.jsonl")], expected_file);
        assert_eq!(
            crate::contract::agent_inputs_with(dir, &mut digests).unwrap(),
            crate::contract::agent_inputs(dir).unwrap()
        );
        let before = gate_source_id(dir, true).unwrap();
        cases[65536] = b'y';
        fs::write(dir.join("cases.jsonl"), &cases).unwrap();
        assert_ne!(gate_source_id(dir, true).unwrap(), before);
    }

    #[test]
    fn replay_tracks_wasm_and_python_loaders_independently_of_native_bytes() {
        for (kind, lang, loader) in [
            ("wasm", "ts", "pkg/unit.js"),
            ("pyo3", "python", "python/unit/__init__.py"),
        ] {
            let scratch = fixture(kind, lang);
            let dir = scratch.path();
            let m = crate::bridge::Manifest::load(dir).unwrap();
            let loader = dir.join(loader);
            fs::create_dir_all(loader.parent().unwrap()).unwrap();
            fs::write(&loader, "first wrapper").unwrap();
            let binary = if kind == "wasm" {
                fs::write(dir.join("index.cjs"), "require('./pkg/unit.js')").unwrap();
                dir.join("pkg/unit_bg.wasm")
            } else {
                crate::harness_py::native_file(dir, &m)
            };
            fs::write(&binary, "same native code").unwrap();
            let id = || replay_id(dir);
            let original = id();
            assert!(original.is_some());
            fs::write(loader.with_extension("pyc"), "cache").unwrap();
            assert_eq!(id(), original);
            fs::write(&loader, "different wrapper").unwrap();
            assert_ne!(id(), original);
            fs::remove_file(&loader).unwrap();
            assert_ne!(id(), original);
            if kind == "wasm" {
                assert!(id().is_none());
            }
            fs::write(&loader, "first wrapper").unwrap();
            assert_eq!(id(), original);
            fs::remove_file(&binary).unwrap();
            assert!(id().is_none());
        }
    }

    #[test]
    fn ffi_receipts_include_the_sources_compiled_or_loaded_by_the_driver() {
        for (lang, file) in [
            ("go", "go/go.mod"),
            ("go", "go/unit.go"),
            ("java", "java/org/example/Unit.java"),
            ("kotlin", "java/rustanything/Unit.java"),
            ("ruby", "ruby/unit.rb"),
            ("php", "php/unit.php"),
            ("powershell", "ps/unit.ps1"),
            ("csharp", "cs/Unit.cs"),
            ("swift", "swift/Unit.swift"),
            ("swift", "swift/UnitNative/module.modulemap"),
        ] {
            let scratch = fixture("ffi", lang);
            let dir = scratch.path();
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "first").unwrap();
            let original = evidence_id(dir).unwrap();
            fs::write(&path, "second").unwrap();
            assert_ne!(original, evidence_id(dir).unwrap(), "{file}");
        }
    }

    #[test]
    fn ruby_replay_uses_only_the_extension_loaded_on_this_platform() {
        let scratch = fixture("ffi", "ruby");
        let dir = scratch.path();
        let m = crate::bridge::Manifest::load(dir).unwrap();
        fs::create_dir(dir.join("ruby")).unwrap();
        let native = crate::harness_ruby::native_file(dir, &m);
        let other = native.with_extension(if cfg!(target_os = "macos") {
            "so"
        } else {
            "bundle"
        });
        fs::write(other, "other platform").unwrap();
        assert!(replay_id(dir).is_none());
        fs::write(&native, "current").unwrap();
        assert_eq!(crate::harness::replay_artifact(dir, &m), Some(native));
        assert!(replay_id(dir).is_some());
    }

    #[test]
    fn custom_node_options_cannot_qualify_as_a_default_replay() {
        let scratch = fixture("napi", "ts");
        let dir = scratch.path();
        let args = ["--conditions=staging".to_owned()];
        fs::write(dir.join("unit.node"), "").unwrap();
        fs::write(
            dir.join("index.cjs"),
            "exports.add = (a,b) => process.execArgv.includes('--conditions=staging') ? a+b : a-b",
        )
        .unwrap();
        fs::write(
            dir.join(crate::harness::CASES),
            r#"{"fn":"add","args":[1,2],"ok":3,"post":true}"#,
        )
        .unwrap();
        crate::built_from::record(dir).unwrap();
        let default = replay_id_for_run(dir, &[]).unwrap();
        assert_eq!(replay_id(dir).unwrap(), default);
        assert!(replay_id_for_run(dir, &args).is_none());
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let run = |node_args| {
            crate::harness::diff_full(&crate::harness::DiffOptions {
                crate_dir: dir,
                module: None,
                node_args,
                ignore_key_order: false,
                float_tolerance: None,
            })
            .unwrap()
        };
        let saved = || load::<serde_json::Value>(dir, LAST_DIFF).unwrap();
        assert_eq!(run(&[]).failed, 1);
        assert_eq!(saved()["replay_id"], default);
        assert_eq!(run(&args).passed, 1);
        assert!(saved().get("replay_id").is_none());
    }

    #[test]
    fn port_version_follows_the_port_and_its_cases_only() {
        let dir = std::env::temp_dir().join(format!("ra-port-version-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = dir.as_path();
        std::fs::create_dir_all(c.join("src")).unwrap();
        std::fs::write(c.join("src/port.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(c.join("cases.jsonl"), "{\"fn\":\"f\"}\n").unwrap();
        let first = port_version(c);
        assert_eq!(first.len(), 16);
        std::fs::create_dir_all(c.join(".rust-anything")).unwrap();
        std::fs::write(c.join(LAST_GATE), "{}").unwrap();
        std::fs::create_dir_all(c.join("target")).unwrap();
        assert_eq!(
            port_version(c),
            first,
            "results and build output are not the port"
        );
        std::fs::write(c.join("src/port.rs"), "pub fn f() { }\n").unwrap();
        let second = port_version(c);
        assert_ne!(second, first);
        std::fs::write(c.join("cases.jsonl"), "{\"fn\":\"g\"}\n").unwrap();
        assert_ne!(port_version(c), second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn renaming_a_module_folder_a_link_points_at_is_another_version() {
        let dir = crate::app::temp_dir("port-linked-dir").unwrap();
        std::fs::create_dir_all(dir.join("src/z")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "mod z;\n").unwrap();
        std::fs::write(dir.join("src/z/mod.rs"), "pub fn f() {}\n").unwrap();
        std::os::unix::fs::symlink("z", dir.join("src/a")).unwrap();
        let before = port_version(&dir);
        std::fs::rename(dir.join("src/z"), dir.join("src/y")).unwrap();
        std::fs::remove_file(dir.join("src/a")).unwrap();
        std::os::unix::fs::symlink("y", dir.join("src/a")).unwrap();
        let after = port_version(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(before, after);
    }

    #[cfg(unix)]
    #[test]
    fn port_version_follows_a_symlinked_source() {
        let dir = std::env::temp_dir().join(format!("ra-port-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("shared")).unwrap();
        std::fs::write(dir.join("shared/port.rs"), "pub fn f() {}\n").unwrap();
        std::os::unix::fs::symlink(dir.join("shared/port.rs"), dir.join("src/port.rs")).unwrap();
        std::os::unix::fs::symlink(dir.join("src"), dir.join("src/again")).unwrap();
        let before = port_version(&dir);
        std::fs::write(dir.join("shared/port.rs"), "pub fn f() { panic!() }\n").unwrap();
        let after = port_version(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(before, after, "the port changed through its symlink");
    }

    /// A run stopped between emptying `last-gate.json` and writing it (Ctrl-C, a CI timeout, a
    /// full disk) must not take the gate `map` already reported with it. `ulimit -f 0` stops the
    /// write the way a killed run does: the file is emptied first, then nothing can be written.
    #[cfg(unix)]
    #[test]
    fn a_gate_stopped_mid_write_keeps_the_record_it_had() {
        // The other half: this test, run by the shell below with the folder to write into.
        if let Some(dir) = std::env::var_os("RA_STATE_WRITE_INTO") {
            save(Path::new(&dir), LAST_GATE, &gate_record());
            return;
        }
        let dir = crate::app::temp_dir("state-stopped").unwrap();
        save(&dir, LAST_GATE, &gate_record());
        let path = dir.join(LAST_GATE);
        let before = std::fs::read_to_string(&path).unwrap();
        let stopped = std::process::Command::new("sh")
            .args([
                "-c",
                "ulimit -f 0; exec \"$0\" --exact \
                 state::tests::a_gate_stopped_mid_write_keeps_the_record_it_had",
            ])
            .arg(std::env::current_exe().unwrap())
            .env("RA_STATE_WRITE_INTO", &dir)
            .output()
            .unwrap();
        let after = std::fs::read_to_string(&path).unwrap_or_default();
        let still: Option<serde_json::Value> = load(&dir, LAST_GATE);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !stopped.status.success(),
            "the shell did not stop the run (ulimit -f 0): {stopped:?}"
        );
        assert_eq!(
            after, before,
            "the record was left half written (stopped run: {stopped:?})"
        );
        assert_eq!(
            still.as_ref().map(|r| r["passed"].clone()),
            Some(serde_json::json!(false)),
            "the record still reads"
        );
    }

    /// The gate `gate` saves: the fields `map` reports for it.
    #[cfg(unix)]
    fn gate_record() -> serde_json::Value {
        serde_json::json!({
            "schema": "rust-anything/gate@1",
            "at": "2026-12-06T00:00:00Z",
            "port": "0123456789abcdef",
            "passed": false,
            "failed": ["behavior"],
            "behavior": {"matched": 0, "total": 1},
        })
    }

    #[test]
    fn repository_paths_become_relative() {
        let repo = Path::new("/home/me/app");
        assert_eq!(
            relative_to_repo("built /home/me/app/rust/x-rs/x.node", repo),
            "built rust/x-rs/x.node"
        );
        assert_eq!(
            relative_to_repo("built /tmp/other/x.node", repo),
            "built /tmp/other/x.node"
        );
        assert_eq!(
            relative_to_repo(
                "built /private/var/f/T/app/rust/x.node",
                Path::new("/var/f/T/app")
            ),
            "built rust/x.node",
            "macOS writes the same folder with and without /private"
        );
    }

    #[test]
    fn load_strips_utf8_bom() {
        let scratch = crate::harness::Scratch(crate::app::temp_dir("state-bom").unwrap());
        let path = scratch.path().join(LAST_GATE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "\u{feff}{\"passed\":true}").unwrap();
        let loaded: serde_json::Value = load(scratch.path(), LAST_GATE).unwrap();
        assert_eq!(loaded["passed"], true);
    }

    #[test]
    fn report_schema_matches_the_json_report() {
        assert_eq!(schema("report"), crate::card::SCHEMA);
    }
}
