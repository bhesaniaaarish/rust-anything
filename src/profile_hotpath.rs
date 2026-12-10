//! `profile --hotpath`: time every function of a port with hotpath (<https://hotpath.rs>) while
//! the recorded cases replay through it in Rust.
//!
//! The crate is left as it is. Its sources are copied to `target/hotpath`, every function
//! of `port.rs` gets `#[hotpath::measure]` there, and a generated `main.rs` calls the port once
//! for each line of `cases.jsonl`. hotpath is a dependency of that copy only.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codegen::{PortApi, PortFn, parse_port};

pub const SCHEMA: &str = "rust-anything/profile-hotpath@1";
const HOTPATH_VERSION: &str = "0.33";
const MEASURE: &str = "#[hotpath::measure] ";
const ROUNDS: usize = 4;

/// One measured function: hotpath's own figures, as it formats them.
#[derive(Debug, Serialize)]
pub struct Row {
    pub name: String,
    pub calls: u64,
    pub avg: String,
    pub p95: String,
    /// Inclusive: the time of the functions it calls is part of it.
    pub total: String,
    pub percent: String,
    /// Bytes the function allocated itself, without the functions it calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alloc_total: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alloc_avg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// What the replay did with the recorded cases, by function or class name.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Replay {
    pub replayed: usize,
    /// Arguments the replay could not turn into the port's parameter types.
    #[serde(default)]
    pub undecoded: BTreeMap<String, usize>,
    /// Cases of a function or method the replay does not call.
    #[serde(default)]
    pub unknown: BTreeMap<String, usize>,
    #[serde(default)]
    pub panicked: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
pub struct Left {
    pub name: String,
    pub why: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub crate_dir: PathBuf,
    pub elapsed: String,
    pub replay: Replay,
    /// Functions of the port the replay does not call.
    pub not_replayed: Vec<Left>,
    /// Functions left without `#[hotpath::measure]` because it did not compile on them.
    pub unmeasured: Vec<Left>,
    pub functions: Vec<Row>,
}

/// Builds the instrumented copy of the crate, replays `cases.jsonl` through it and reads
/// hotpath's report.
pub fn profile(crate_dir: &Path) -> Result<Report> {
    let crate_dir = std::path::absolute(crate_dir)?;
    let port_path = crate_dir.join("src").join("port.rs");
    if !port_path.exists() {
        bail!(
            "no src/port.rs in {} (`profile --hotpath` takes a crate made by `bridge`)",
            crate_dir.display()
        );
    }
    let cases = crate_dir.join(crate::harness::CASES);
    if !cases.exists() {
        bail!(
            "no {} in {} (run `rust-anything record {}` first)",
            crate::harness::CASES,
            crate_dir.display(),
            crate::app::cli_path(&crate_dir)
        );
    }
    let manifest_text = std::fs::read_to_string(crate_dir.join("Cargo.toml"))
        .with_context(|| format!("reading {}", crate_dir.join("Cargo.toml").display()))?;
    let port = std::fs::read_to_string(&port_path)
        .with_context(|| format!("reading {}", port_path.display()))?;
    let lib = std::fs::read_to_string(crate_dir.join("src").join("lib.rs")).unwrap_or_default();
    let api = parse_port(&port);

    let shadow = crate_dir.join("target").join("hotpath");
    if shadow.exists() {
        std::fs::remove_dir_all(&shadow)
            .with_context(|| format!("clearing {}", shadow.display()))?;
    }
    std::fs::create_dir_all(shadow.join("src"))?;
    let (package, cargo_toml) = shadow_manifest(&manifest_text, &crate_dir)?;
    std::fs::write(shadow.join("Cargo.toml"), cargo_toml)?;
    if let Ok(lock) = std::fs::read(crate_dir.join("Cargo.lock")) {
        std::fs::write(shadow.join("Cargo.lock"), lock)?;
    }
    let mut measured = copy_sources(&crate_dir.join("src"), &shadow.join("src"))?;
    let modules = lib_modules(&lib, &crate_dir.join("src"));
    let uses = top_level_uses(&port);

    let mut dropped: BTreeMap<Key, String> = BTreeMap::new();
    let mut unmeasured = Vec::new();
    let target = crate::cache::target_for(&shadow)?;
    for round in 0.. {
        let main = replay_main(&api, &modules, &uses, &dropped);
        std::fs::write(shadow.join("src").join("main.rs"), &main.text)?;
        let errors = build(&shadow, &target.dir)?;
        if errors.is_empty() {
            break;
        }
        let mut progress = false;
        let mut culprits: BTreeMap<(String, usize), String> = BTreeMap::new();
        for e in &errors {
            if e.file == "src/main.rs" {
                if let Some(key) = main.piece_at(e.line)
                    && key != Key::Fixed
                    && !dropped.contains_key(&key)
                {
                    dropped.insert(key, e.message.clone());
                    progress = true;
                }
            } else if let Some(line) = measured
                .get(&e.file)
                .and_then(|lines| lines.iter().rev().find(|&&l| l <= e.line))
            {
                culprits
                    .entry((e.file.clone(), *line))
                    .or_insert_with(|| e.message.clone());
            }
        }
        for ((file, line), why) in culprits {
            if let Some(lines) = measured.get_mut(&file) {
                lines.retain(|&l| l != line);
            }
            let path = shadow.join(&file);
            let (text, name) = unmeasure(&std::fs::read_to_string(&path)?, line);
            std::fs::write(&path, text)?;
            unmeasured.push(Left {
                name: format!("{file}:{line} {name}"),
                why,
            });
            progress = true;
        }
        if !progress || round + 1 == ROUNDS {
            bail!(
                "building the hotpath replay in {} failed:\n{}",
                shadow.display(),
                errors[0].rendered.trim_end()
            );
        }
    }

    let bin = target
        .dir
        .join("release")
        .join(format!("{package}{}", std::env::consts::EXE_SUFFIX));
    let report_path = shadow.join("hotpath.json");
    let summary_path = shadow.join("replay.json");
    let mut cmd = Command::new(&bin);
    cmd.arg(&cases)
        .arg(&summary_path)
        .current_dir(&shadow)
        .env("HOTPATH_OUTPUT_FORMAT", "json")
        .env("HOTPATH_OUTPUT_PATH", &report_path)
        .env("HOTPATH_FUNCTIONS_LIMIT", "0");
    let out = crate::process::output(&mut cmd, std::time::Duration::MAX)?;
    if !out.status.success() {
        bail!(
            "the hotpath replay failed ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim_end()
        );
    }
    let replay: Replay = serde_json::from_str(
        &std::fs::read_to_string(&summary_path)
            .with_context(|| format!("reading {}", summary_path.display()))?,
    )?;
    let hotpath: Value = serde_json::from_str(
        &std::fs::read_to_string(&report_path)
            .with_context(|| format!("reading {}", report_path.display()))?,
    )
    .context("reading hotpath's JSON report")?;
    let methods = api.classes.iter().flat_map(|c| {
        std::iter::once(&c.constructor)
            .chain(c.methods.iter().map(|(m, _)| m))
            .map(move |m| (format!("{}::{}", c.rust_name, m.rust_name), m))
    });
    let mut not_replayed: Vec<Left> = api
        .functions
        .iter()
        .map(|f| (f.rust_name.clone(), f))
        .chain(methods)
        .filter(|(_, f)| f.is_async)
        .map(|(name, _)| Left {
            name,
            why: "async: the replay calls the port synchronously".into(),
        })
        .collect();
    for (key, why) in &dropped {
        let name = match key {
            Key::Function(name) | Key::Class(name) => name.clone(),
            Key::Method(class, method) => format!("{class}::{method}"),
            Key::Fixed | Key::Use(_) => continue,
        };
        not_replayed.push(Left {
            name,
            why: format!("does not compile in the replay: {why}"),
        });
    }
    Ok(Report {
        schema: SCHEMA,
        crate_dir,
        elapsed: hotpath["functions_timing"]["time_elapsed"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        replay,
        not_replayed,
        unmeasured,
        functions: rows(&hotpath, &package.replace('-', "_")),
    })
}

/// The copy's `Cargo.toml`: the crate's dependencies (path dependencies made absolute), its
/// features and release profile, hotpath with time and allocation measuring on, and a binary.
fn shadow_manifest(text: &str, crate_dir: &Path) -> Result<(String, String)> {
    use toml_edit::{Array, DocumentMut, Item, Table, value};
    let doc: DocumentMut = text.parse().context("reading the crate's Cargo.toml")?;
    if text.contains("workspace = true") {
        bail!(
            "{} inherits settings from a workspace (`workspace = true`), which `profile --hotpath` \
             does not copy yet",
            crate_dir.join("Cargo.toml").display()
        );
    }
    let name = doc
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(Item::as_str)
        .context("the crate's Cargo.toml has no package name")?;
    let package = format!("rust-anything-hotpath-{name}");
    let edition = doc
        .get("package")
        .and_then(|p| p.get("edition"))
        .and_then(Item::as_str)
        .unwrap_or("2021");
    let mut out = DocumentMut::new();
    let mut pkg = Table::new();
    pkg["name"] = value(package.as_str());
    pkg["version"] = value("0.0.0");
    pkg["edition"] = value(edition);
    pkg["publish"] = value(false);
    out["package"] = Item::Table(pkg);
    out["workspace"] = Item::Table(Table::new());
    let mut bin = Table::new();
    bin["name"] = value(package.as_str());
    bin["path"] = value("src/main.rs");
    let mut bins = toml_edit::ArrayOfTables::new();
    bins.push(bin);
    out["bin"] = Item::ArrayOfTables(bins);
    let mut deps = doc
        .get("dependencies")
        .and_then(Item::as_table_like)
        .map(|t| {
            let mut table = Table::new();
            for (k, v) in t.iter() {
                table.insert(k, v.clone());
            }
            table
        })
        .unwrap_or_default();
    absolute_paths(&mut deps, crate_dir);
    let mut hotpath = toml_edit::InlineTable::new();
    hotpath.insert("version", HOTPATH_VERSION.into());
    hotpath.insert(
        "features",
        Array::from_iter(["hotpath", "hotpath-alloc"]).into(),
    );
    deps["hotpath"] = value(hotpath);
    if !deps.contains_key("serde") {
        deps["serde"] = value("1");
    }
    if !deps.contains_key("serde_json") {
        deps["serde_json"] = value("1");
    }
    out["dependencies"] = Item::Table(deps);
    if let Some(targets) = doc.get("target").and_then(Item::as_table_like) {
        let mut copied = Table::new();
        copied.set_implicit(true);
        for (cfg, item) in targets.iter() {
            let Some(deps) = item.get("dependencies").and_then(Item::as_table_like) else {
                continue;
            };
            let mut table = Table::new();
            for (k, v) in deps.iter() {
                table.insert(k, v.clone());
            }
            absolute_paths(&mut table, crate_dir);
            let mut inner = Table::new();
            inner.set_implicit(true);
            inner["dependencies"] = Item::Table(table);
            copied[cfg] = Item::Table(inner);
        }
        out["target"] = Item::Table(copied);
    }
    if let Some(features) = doc.get("features") {
        out["features"] = features.clone();
    }
    if let Some(release) = doc.get("profile").and_then(|p| p.get("release")) {
        let mut profile = Table::new();
        profile.set_implicit(true);
        profile["release"] = release.clone();
        out["profile"] = Item::Table(profile);
    }
    Ok((package, out.to_string()))
}

fn absolute_paths(deps: &mut toml_edit::Table, crate_dir: &Path) {
    for (_, dep) in deps.iter_mut() {
        let Some(table) = dep.as_table_like_mut() else {
            continue;
        };
        let Some(path) = table.get("path").and_then(toml_edit::Item::as_str) else {
            continue;
        };
        let path = crate_dir.join(path).to_string_lossy().into_owned();
        table.insert("path", toml_edit::value(path));
    }
}

/// Copies `src` without `lib.rs`, `main.rs` and `bin/`, with `#[hotpath::measure]` on the
/// functions of `port.rs` and `port/`. Returns the lines measured, by file.
fn copy_sources(from: &Path, to: &Path) -> Result<BTreeMap<String, Vec<usize>>> {
    let mut measured = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in std::fs::read_dir(from.join(&rel))? {
            let entry = entry?;
            let name = entry.file_name();
            let rel = rel.join(&name);
            let top = rel.components().count() == 1;
            if top && (name == "lib.rs" || name == "main.rs" || name == "bin") {
                continue;
            }
            if entry.file_type()?.is_dir() {
                std::fs::create_dir_all(to.join(&rel))?;
                stack.push(rel);
                continue;
            }
            let port = rel.starts_with("port") || rel == Path::new("port.rs");
            if port && rel.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(entry.path())?;
                let (text, lines) = inject(&text);
                std::fs::write(to.join(&rel), text)?;
                let key = Path::new("src")
                    .join(&rel)
                    .to_string_lossy()
                    .replace('\\', "/");
                measured.insert(key, lines);
            } else {
                std::fs::copy(entry.path(), to.join(&rel))?;
            }
        }
    }
    Ok(measured)
}

/// `source` with `#[hotpath::measure] ` in front of every function with a body, at the start of
/// its line so line numbers stay. Functions already measured, `const fn`s and those in traits,
/// `macro_rules!` and `#[cfg(test)]` modules are left alone. Returns the lines changed, from 1.
fn inject(source: &str) -> (String, Vec<usize>) {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut injected = Vec::new();
    let mut skipping = false;
    let mut test_attr = false;
    for (i, line) in lines.iter().enumerate() {
        if skipping {
            out.push((*line).to_string());
            skipping = !line.starts_with('}');
            continue;
        }
        if line.starts_with("#[cfg(test)]") {
            test_attr = true;
            out.push((*line).to_string());
            continue;
        }
        let at_column_0 = !line.is_empty()
            && !line.starts_with(char::is_whitespace)
            && !line.starts_with('#')
            && !line.starts_with("//");
        if at_column_0 {
            let item = without_visibility(line);
            let block = (test_attr && item.starts_with("mod "))
                || item.starts_with("trait ")
                || item.starts_with("unsafe trait ")
                || item.starts_with("macro_rules!");
            test_attr = false;
            if block {
                let end = line.trim_end();
                skipping = !(end.ends_with('}') || end.ends_with(';'));
                out.push((*line).to_string());
                continue;
            }
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if (indent == 0 || indent == 4)
            && is_fn(trimmed)
            && has_body(&lines[i..])
            && !measured_already(&lines[..i])
        {
            out.push(format!("{}{MEASURE}{trimmed}", &line[..indent]));
            injected.push(i + 1);
        } else {
            out.push((*line).to_string());
        }
    }
    let mut text = out.join("\n");
    if source.ends_with('\n') {
        text.push('\n');
    }
    (text, injected)
}

/// `text` without the `#[hotpath::measure]` on line `line`, and the function's name.
fn unmeasure(text: &str, line: usize) -> (String, String) {
    let mut name = String::new();
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if i + 1 == line {
                let plain = l.replacen(MEASURE, "", 1);
                name = plain
                    .split("fn ")
                    .nth(1)
                    .unwrap_or_default()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                plain
            } else {
                l.to_string()
            }
        })
        .collect();
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    (out, name)
}

fn without_visibility(line: &str) -> &str {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix("pub(")
        && let Some(close) = rest.find(')')
    {
        return rest[close + 1..].trim_start();
    }
    line.strip_prefix("pub ").unwrap_or(line)
}

fn is_fn(line: &str) -> bool {
    let mut rest = without_visibility(line);
    loop {
        if let Some(r) = ["default ", "async ", "unsafe "]
            .iter()
            .find_map(|q| rest.strip_prefix(q))
        {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("extern ") {
            rest = r.trim_start();
            if rest.starts_with('"') {
                rest = rest[1..]
                    .split_once('"')
                    .map_or("", |(_, r)| r)
                    .trim_start();
            }
        } else {
            break;
        }
    }
    rest.strip_prefix("fn ")
        .is_some_and(|r| r.starts_with(|c: char| c.is_alphabetic() || c == '_'))
}

/// The signature starting on the first line reaches a `{` before a `;`.
fn has_body(lines: &[&str]) -> bool {
    let mut depth = 0i32;
    for line in lines.iter().take(40) {
        for c in line.chars() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                '{' if depth == 0 => return true,
                ';' if depth == 0 => return false,
                _ => {}
            }
        }
    }
    false
}

fn measured_already(before: &[&str]) -> bool {
    before
        .iter()
        .rev()
        .map(|l| l.trim_start())
        .take_while(|l| l.starts_with("#[") || l.starts_with("//"))
        .any(|l| l.contains("hotpath::"))
}

/// The `mod` declarations of `lib.rs` with the attributes right above them, leaving out modules
/// that hold bindings (`#[napi]`, `#[pyfunction]`...), and `mod port;` when it has none.
fn lib_modules(lib: &str, src: &Path) -> Vec<String> {
    const BINDINGS: [&str; 7] = [
        "#[napi",
        "#[pyfunction",
        "#[pymodule",
        "#[pyclass",
        "#[pymethods",
        "no_mangle",
        "#[magnus",
    ];
    let lines: Vec<&str> = lib.lines().collect();
    let mut out = Vec::new();
    let mut port = false;
    for (i, line) in lines.iter().enumerate() {
        let item = without_visibility(line);
        let Some(name) = item
            .strip_prefix("mod ")
            .and_then(|r| r.trim_end().strip_suffix(';'))
            .map(str::trim)
        else {
            continue;
        };
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let file = [
            src.join(format!("{name}.rs")),
            src.join(name).join("mod.rs"),
        ]
        .into_iter()
        .find_map(|f| std::fs::read_to_string(f).ok())
        .unwrap_or_default();
        if name != "port" && BINDINGS.iter().any(|b| file.contains(b)) {
            continue;
        }
        port |= name == "port";
        let attrs: Vec<&str> = lines[..i]
            .iter()
            .rev()
            .take_while(|l| l.starts_with("#["))
            .copied()
            .collect();
        let mut decl: String = attrs.into_iter().rev().map(|a| format!("{a}\n")).collect();
        let _ = writeln!(decl, "mod {name};");
        out.push(decl);
    }
    if !port {
        out.push("mod port;\n".into());
    }
    out
}

/// `port.rs`'s own `use` items at the top level, so its parameter types can be named in
/// `main.rs` too.
fn top_level_uses(port: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in port.lines() {
        if let Some(text) = current.as_mut() {
            text.push_str(line);
            text.push('\n');
            if line.trim_end().ends_with(';') {
                out.extend(current.take());
            }
            continue;
        }
        let Some(rest) = without_visibility(line)
            .strip_prefix("use ")
            .filter(|_| !line.starts_with(char::is_whitespace))
        else {
            continue;
        };
        if rest.starts_with("super::") || rest.starts_with("self::") {
            continue;
        }
        let text = format!("use {rest}\n");
        if line.trim_end().ends_with(';') {
            out.push(text);
        } else {
            current = Some(text);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Fixed,
    Use(usize),
    Function(String),
    Class(String),
    Method(String, String),
}

struct Main {
    text: String,
    pieces: Vec<(usize, usize, Key)>,
}

impl Main {
    fn push(&mut self, text: &str, key: Key) {
        let start = self.text.lines().count() + 1;
        self.text.push_str(text);
        let end = self.text.lines().count();
        self.pieces.push((start, end, key));
    }

    /// The innermost piece holding `line`.
    fn piece_at(&self, line: usize) -> Option<Key> {
        self.pieces
            .iter()
            .filter(|(start, end, _)| (*start..=*end).contains(&line))
            .min_by_key(|(start, end, _)| end - start)
            .map(|(_, _, key)| key.clone())
    }
}

const PRELUDE: &str = r#"
enum Ran {
    Yes,
    Undecoded,
    Unknown,
}

fn arg<T: serde::de::DeserializeOwned>(args: &[serde_json::Value], i: usize) -> Option<T> {
    use serde::de::IntoDeserializer;
    type E = serde::de::value::Error;
    let Some(v) = args.get(i) else {
        return <T as serde::Deserialize>::deserialize(IntoDeserializer::<E>::into_deserializer(())).ok();
    };
    if let Ok(t) = serde_json::from_value(v.clone()) {
        return Some(t);
    }
    if let Some(n) = v.get("$num").and_then(|n| n.as_str()) {
        let x = match n {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            _ => return None,
        };
        return <T as serde::Deserialize>::deserialize(IntoDeserializer::<E>::into_deserializer(x)).ok();
    }
    if v.get("$undefined").is_some() {
        return <T as serde::Deserialize>::deserialize(IntoDeserializer::<E>::into_deserializer(())).ok();
    }
    if let Some(text) = v.as_str() {
        let bytes: Vec<serde_json::Value> = text.bytes().map(serde_json::Value::from).collect();
        if let Ok(t) = serde_json::from_value(serde_json::Value::Array(bytes)) {
            return Some(t);
        }
    }
    serde_json::from_value(plain(v)).ok()
}

fn plain(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Array(items) => items.iter().map(plain).collect(),
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(serde_json::Value::Array(items)) = map.get("$tuple") {
                    return items.iter().map(plain).collect();
                }
                if map.contains_key("$undefined") {
                    return serde_json::Value::Null;
                }
                if let Some(n) = map.get("$int").and_then(|n| n.as_str()) {
                    if let Ok(n) = n.parse::<i64>() {
                        return n.into();
                    }
                    if let Ok(n) = n.parse::<u64>() {
                        return n.into();
                    }
                }
            }
            map.iter().map(|(k, v)| (k.clone(), plain(v))).collect()
        }
        other => other.clone(),
    }
}

#[hotpath::main]
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let mut paths = std::env::args().skip(1);
    let cases = paths.next().expect("the cases file");
    let summary = paths.next().expect("the summary file");
    let text = std::fs::read_to_string(&cases).expect("reading the cases");
    let mut replayed = 0usize;
    let mut undecoded = std::collections::BTreeMap::<String, usize>::new();
    let mut unknown = std::collections::BTreeMap::<String, usize>::new();
    let mut panicked = std::collections::BTreeMap::<String, usize>::new();
    for line in text.lines() {
        let Ok(case) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let name = case["fn"].as_str().or_else(|| case["class"].as_str()).unwrap_or("").to_string();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&case))) {
            Ok(Ran::Yes) => replayed += 1,
            Ok(Ran::Undecoded) => *undecoded.entry(name).or_default() += 1,
            Ok(Ran::Unknown) => *unknown.entry(name).or_default() += 1,
            Err(_) => *panicked.entry(name).or_default() += 1,
        }
    }
    let out = serde_json::json!({
        "replayed": replayed,
        "undecoded": undecoded,
        "unknown": unknown,
        "panicked": panicked,
    });
    std::fs::write(&summary, out.to_string()).expect("writing the summary");
}

fn run(case: &serde_json::Value) -> Ran {
    let none: &[serde_json::Value] = &[];
    match (case["fn"].as_str(), case["class"].as_str()) {
"#;

/// The replay program: `lib.rs`'s modules, `port.rs`'s imports, and one `match` arm per function
/// and class of the port, each a piece that a compile error can drop.
fn replay_main(
    api: &PortApi,
    modules: &[String],
    uses: &[String],
    dropped: &BTreeMap<Key, String>,
) -> Main {
    let mut main = Main {
        text: String::new(),
        pieces: Vec::new(),
    };
    let mut head = String::from("#![allow(warnings)]\n\n");
    for m in modules {
        head.push_str(m);
    }
    main.push(&head, Key::Fixed);
    for (i, u) in uses.iter().enumerate() {
        if !dropped.contains_key(&Key::Use(i)) {
            main.push(u, Key::Use(i));
        }
    }
    main.push("use crate::port::*;\n", Key::Fixed);
    main.push(PRELUDE, Key::Fixed);
    for f in api.functions.iter().filter(|f| !f.is_async) {
        let key = Key::Function(f.rust_name.clone());
        if dropped.contains_key(&key) {
            continue;
        }
        let (decode, call) = call_args(f, "Ran::Undecoded", "            ");
        let arm = format!(
            "        (Some({}), _) => {{\n            let args = case[\"args\"].as_array().map(Vec::as_slice).unwrap_or(none);\n{decode}            let _ = std::hint::black_box(port::{}({call}));\n            Ran::Yes\n        }}\n",
            pattern(f),
            f.rust_name
        );
        main.push(&arm, key);
    }
    for class in &api.classes {
        let key = Key::Class(class.rust_name.clone());
        if dropped.contains_key(&key) || class.constructor.is_async {
            continue;
        }
        let (decode, call) = call_args(&class.constructor, "Ran::Undecoded", "            ");
        let construct = if class.constructor.fallible {
            format!(
                "            let Ok(mut o) = port::{}::new({call}) else {{\n                return Ran::Yes;\n            }};\n",
                class.rust_name
            )
        } else {
            format!(
                "            let mut o = port::{}::new({call});\n",
                class.rust_name
            )
        };
        let head = format!(
            "        (None, Some({:?})) => {{\n            let args = case[\"ctor\"].as_array().map(Vec::as_slice).unwrap_or(none);\n{decode}{construct}            for call in case[\"calls\"].as_array().map(Vec::as_slice).unwrap_or(none) {{\n                let args = call[\"args\"].as_array().map(Vec::as_slice).unwrap_or(none);\n                match call[\"method\"].as_str() {{\n",
            class.js_name
        );
        main.push(&head, key.clone());
        for (method, _) in &class.methods {
            let mkey = Key::Method(class.rust_name.clone(), method.rust_name.clone());
            if method.is_async || dropped.contains_key(&mkey) {
                continue;
            }
            let (decode, call) = call_args(method, "Ran::Undecoded", "                        ");
            let arm = format!(
                "                    Some({}) => {{\n{decode}                        let _ = std::hint::black_box(o.{}({call}));\n                    }}\n",
                pattern(method),
                method.rust_name
            );
            main.push(&arm, mkey);
        }
        main.push(
            "                    _ => return Ran::Unknown,\n                }\n            }\n            Ran::Yes\n        }\n",
            key,
        );
    }
    main.push("        _ => Ran::Unknown,\n    }\n}\n", Key::Fixed);
    main
}

/// `"jsName" | "rust_name"`.
fn pattern(f: &PortFn) -> String {
    let mut names = vec![format!("{:?}", f.js_name)];
    let rust = f.rust_name.trim_start_matches("r#");
    if rust != f.js_name {
        names.push(format!("{rust:?}"));
    }
    names.join(" | ")
}

/// The lines that decode each parameter from the case's `args`, and the argument list of the
/// call. A `stdout: &mut String` parameter is not a recorded argument and starts empty.
fn call_args(f: &PortFn, undecoded: &str, indent: &str) -> (String, String) {
    let mut decode = String::new();
    let mut call = Vec::new();
    let mut at = 0;
    for (i, (name, ty)) in f.params.iter().enumerate() {
        let ty = ty.trim();
        if let Some(inner) = ty.strip_prefix("&mut ") {
            let inner = without_lifetime(inner);
            if name == "stdout" && inner == "String" {
                let _ = writeln!(decode, "{indent}let mut p{i} = String::new();");
            } else {
                let _ = writeln!(
                    decode,
                    "{indent}let Some(mut p{i}) = arg::<{}>(args, {at}) else {{ return {undecoded}; }};",
                    owned(inner)
                );
                at += 1;
            }
            call.push(format!("&mut p{i}"));
        } else if let Some(inner) = ty.strip_prefix('&') {
            let _ = writeln!(
                decode,
                "{indent}let Some(p{i}) = arg::<{}>(args, {at}) else {{ return {undecoded}; }};",
                owned(without_lifetime(inner))
            );
            at += 1;
            call.push(format!("&p{i}"));
        } else if let Some(inner) = ty
            .strip_prefix("Option<&")
            .and_then(|t| t.strip_suffix('>'))
            .filter(|t| !t.starts_with("mut "))
        {
            let inner = without_lifetime(inner);
            let _ = writeln!(
                decode,
                "{indent}let Some(p{i}) = arg::<Option<{}>>(args, {at}) else {{ return {undecoded}; }};",
                owned(inner)
            );
            at += 1;
            let lend = if inner == "str" || inner.starts_with('[') {
                "as_deref"
            } else {
                "as_ref"
            };
            call.push(format!("p{i}.{lend}()"));
        } else {
            let _ = writeln!(
                decode,
                "{indent}let Some(p{i}) = arg::<{ty}>(args, {at}) else {{ return {undecoded}; }};"
            );
            at += 1;
            call.push(format!("p{i}"));
        }
    }
    (decode, call.join(", "))
}

fn without_lifetime(ty: &str) -> &str {
    let ty = ty.trim_start();
    if ty.starts_with('\'') {
        ty.split_once(char::is_whitespace)
            .map_or(ty, |(_, rest)| rest.trim_start())
    } else {
        ty
    }
}

fn owned(ty: &str) -> String {
    if ty == "str" {
        return "String".into();
    }
    if let Some(item) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']'))
        && !item.contains(';')
    {
        return format!("Vec<{item}>");
    }
    ty.to_string()
}

struct BuildError {
    file: String,
    line: usize,
    message: String,
    rendered: String,
}

/// Builds the copy; the errors in its own files, or none when it built.
fn build(shadow: &Path, target: &Path) -> Result<Vec<BuildError>> {
    let mut cmd = Command::new("cargo");
    cmd.args([
        "build",
        "--release",
        "--message-format=json",
        "--manifest-path",
    ])
    .arg(shadow.join("Cargo.toml"))
    .env("CARGO_TARGET_DIR", target);
    let out = crate::process::output(&mut cmd, crate::process::BUILD)?;
    if out.status.success() {
        return Ok(Vec::new());
    }
    let manifest = shadow.join("Cargo.toml");
    let manifest = manifest.canonicalize().unwrap_or(manifest);
    let ours = |path: &str| {
        let path = Path::new(path);
        path.canonicalize().ok().as_deref().unwrap_or(path) == manifest
    };
    let mut errors = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if msg["reason"] != "compiler-message"
            || !msg["manifest_path"].as_str().is_some_and(ours)
            || msg["message"]["level"] != "error"
        {
            continue;
        }
        let message = &msg["message"];
        let rendered = message["rendered"].as_str().unwrap_or_default().to_string();
        let text = message["message"].as_str().unwrap_or_default().to_string();
        match primary_span(message) {
            Some((file, line)) => errors.push(BuildError {
                file,
                line,
                message: text,
                rendered,
            }),
            None => errors.push(BuildError {
                file: String::new(),
                line: 0,
                message: text,
                rendered,
            }),
        }
    }
    if errors.is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(25).collect();
        bail!(
            "building the hotpath replay in {} failed ({}):\n{}",
            shadow.display(),
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(errors)
}

/// The file and line of an error's primary span, following macro expansions back to the code
/// that called them.
fn primary_span(message: &Value) -> Option<(String, usize)> {
    let span = message["spans"]
        .as_array()?
        .iter()
        .find(|s| s["is_primary"] == true)?;
    let mut span = span;
    loop {
        let file = span["file_name"].as_str().unwrap_or_default();
        if file.starts_with("src/") {
            let line = usize::try_from(span["line_start"].as_u64()?).ok()?;
            return Some((file.to_string(), line));
        }
        span = &span["expansion"]["span"];
        if span.is_null() {
            return None;
        }
    }
}

fn rows(hotpath: &Value, crate_ident: &str) -> Vec<Row> {
    let prefix = format!("{crate_ident}::");
    let alloc: BTreeMap<&str, &Value> = hotpath["functions_alloc"]["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| Some((d["name"].as_str()?, d)))
        .collect();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    hotpath["functions_timing"]["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["location"]["file"] != "src/main.rs")
        .filter_map(|d| {
            let full = d["name"].as_str()?;
            let a = alloc.get(full);
            Some(Row {
                name: full.replace(&prefix, ""),
                calls: d["calls"].as_u64().unwrap_or(0),
                avg: text(&d["avg"]),
                p95: text(&d["percentiles"]["p95"]),
                total: text(&d["total"]),
                percent: text(&d["percent_total"]),
                alloc_total: a.map(|a| text(&a["total"])),
                alloc_avg: a.map(|a| text(&a["avg"])),
                at: d["location"]["file"]
                    .as_str()
                    .map(|f| format!("{f}:{}", d["location"]["line"].as_u64().unwrap_or(0))),
            })
        })
        .collect()
}

pub fn markdown(r: &Report) -> String {
    let mut out = format!(
        "# hotpath profile: `{}`\n\n{} replayed in Rust, without the bridge ({}).\n\n",
        r.crate_dir.display(),
        crate::report::count(r.replay.replayed, "recorded case"),
        r.elapsed
    );
    if r.functions.is_empty() {
        out.push_str("No measured function of the port ran.\n");
    } else {
        out.push_str(
            "| Function | Calls | Avg | P95 | Total | % | Allocated | Avg alloc |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
        );
        for f in &r.functions {
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} | {} | {} | {} |",
                f.name,
                f.calls,
                f.avg,
                f.p95,
                f.total,
                f.percent,
                f.alloc_total.as_deref().unwrap_or("-"),
                f.alloc_avg.as_deref().unwrap_or("-")
            );
        }
        out.push_str(
            "\nTimes are inclusive (a function's total holds the functions it calls) and include \
             hotpath's cost per call and its allocation counting; allocations are each \
             function's own.\n",
        );
    }
    let mut left = Vec::new();
    for (what, counts) in [
        ("arguments the replay could not decode", &r.replay.undecoded),
        ("no function the replay calls", &r.replay.unknown),
        ("a panic", &r.replay.panicked),
    ] {
        if counts.is_empty() {
            continue;
        }
        let total: usize = counts.values().sum();
        let names: Vec<String> = counts.iter().map(|(n, c)| format!("`{n}` {c}")).collect();
        left.push(format!("{total} with {what} ({})", names.join(", ")));
    }
    if !left.is_empty() || !r.not_replayed.is_empty() || !r.unmeasured.is_empty() {
        out.push_str("\n## Not covered\n\n");
    }
    for l in &left {
        let _ = writeln!(out, "- Cases left out: {l}.");
    }
    for n in &r.not_replayed {
        let _ = writeln!(out, "- `{}` is not replayed: {}", n.name, n.why);
    }
    for n in &r.unmeasured {
        let _ = writeln!(out, "- `{}` is not measured: {}", n.name, n.why);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_every_function_with_a_body_and_keeps_line_numbers() {
        let source = "\
use std::fmt;

pub fn words(s: String) -> Vec<String> {
    s.split(' ').map(norm).collect()
}

/// Lower case.
#[inline]
fn norm(w: &str) -> String {
    w.to_lowercase()
}

pub(crate) const fn limit() -> usize {
    3
}

#[hotpath::measure]
fn already() {}

pub trait Shape {
    fn area(&self) -> f64;
    fn twice(&self) -> f64 {
        self.area() * 2.0
    }
}

impl Counter {
    pub fn add(
        &mut self,
        by: [f64; 2],
    ) -> f64 {
        by[0]
    }
}

macro_rules! m {
    () => { fn hidden() {} };
}

#[cfg(test)]
mod tests {
    fn helper() {}
}
";
        let (out, lines) = inject(source);
        assert_eq!(lines, vec![3, 9, 28], "{out}");
        assert_eq!(out.lines().count(), source.lines().count());
        assert!(out.contains("#[hotpath::measure] pub fn words("), "{out}");
        assert!(out.contains("    #[hotpath::measure] pub fn add("), "{out}");
        assert!(out.contains("\npub(crate) const fn limit"), "{out}");
        assert!(out.contains("\n    fn twice("), "{out}");
        assert!(out.contains("\n    fn helper("), "{out}");
        let (back, name) = unmeasure(&out, 9);
        assert_eq!(name, "norm");
        assert!(back.contains("\n#[inline]\nfn norm("), "{back}");
        assert_eq!(back.lines().count(), source.lines().count());
    }

    #[test]
    fn a_declaration_without_body_is_not_measured() {
        assert!(!has_body(&["    fn area(&self) -> f64;"]));
        assert!(has_body(&["fn f(", "    a: [u8; 4],", ") -> u8 {"]));
        assert!(is_fn("pub(crate) async unsafe extern \"C\" fn run() {"));
        assert!(!is_fn("const fn x() {}"));
        assert!(!is_fn("fn_name();"));
    }

    #[test]
    fn modules_with_bindings_are_left_out_and_port_is_always_in() {
        let dir = std::env::temp_dir().join(format!("ra-hotpath-mods-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("glue.rs"), "#[napi]\npub fn x() {}\n").unwrap();
        std::fs::write(dir.join("wire.rs"), "pub fn y() {}\n").unwrap();
        let lib = "use napi_derive::napi;\n\n#[path = \"wire.rs\"]\npub mod wire;\nmod glue;\n";
        let mods = lib_modules(lib, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            mods,
            vec!["#[path = \"wire.rs\"]\nmod wire;\n", "mod port;\n"]
        );
    }

    #[test]
    fn uses_are_copied_whole_and_relative_ones_skipped() {
        let port = "use std::collections::{\n    BTreeMap,\n    HashMap,\n};\npub use serde_json::Value;\nuse super::x;\nfn f() {\n    use std::fmt;\n}\n";
        assert_eq!(
            top_level_uses(port),
            vec![
                "use std::collections::{\n    BTreeMap,\n    HashMap,\n};\n",
                "use serde_json::Value;\n"
            ]
        );
    }

    #[test]
    fn parameters_are_decoded_as_owned_values_and_lent() {
        let f = PortFn {
            js_name: "f".into(),
            rust_name: "f".into(),
            params: vec![
                ("a".into(), "&'a str".into()),
                ("b".into(), "&[u32]".into()),
                ("stdout".into(), "&mut String".into()),
                ("c".into(), "&mut Vec<f64>".into()),
                ("d".into(), "Option<f64>".into()),
            ],
            ret: "()".into(),
            fallible: false,
            is_async: false,
        };
        let (decode, call) = call_args(&f, "X", "");
        assert_eq!(call, "&p0, &p1, &mut p2, &mut p3, p4");
        assert!(decode.contains("arg::<String>(args, 0)"), "{decode}");
        assert!(decode.contains("arg::<Vec<u32>>(args, 1)"), "{decode}");
        assert!(decode.contains("let mut p2 = String::new();"), "{decode}");
        assert!(
            decode.contains("let Some(mut p3) = arg::<Vec<f64>>(args, 2)"),
            "{decode}"
        );
        assert!(decode.contains("arg::<Option<f64>>(args, 3)"), "{decode}");
    }

    #[test]
    fn a_compile_error_maps_to_the_innermost_piece() {
        let api = parse_port(
            "pub fn a(x: f64) -> f64 {\n    x\n}\n\n/// Port of class `C`\npub struct C;\n\nimpl C {\n    pub fn new() -> Self {\n        C\n    }\n\n    pub fn m(&self, y: String) {}\n}\n",
        );
        let main = replay_main(&api, &["mod port;\n".into()], &[], &BTreeMap::new());
        let line_of =
            |needle: &str| main.text.lines().position(|l| l.contains(needle)).unwrap() + 1;
        assert_eq!(
            main.piece_at(line_of("port::a(p0)")),
            Some(Key::Function("a".into()))
        );
        assert_eq!(
            main.piece_at(line_of("o.m(p0)")),
            Some(Key::Method("C".into(), "m".into()))
        );
        assert_eq!(
            main.piece_at(line_of("port::C::new()")),
            Some(Key::Class("C".into()))
        );
        assert_eq!(main.piece_at(line_of("fn plain(")), Some(Key::Fixed));
        let mut dropped = BTreeMap::new();
        dropped.insert(Key::Method("C".into(), "m".into()), String::new());
        let without = replay_main(&api, &["mod port;\n".into()], &[], &dropped);
        assert!(!without.text.contains("o.m("), "{}", without.text);
        assert!(without.text.contains("port::C::new()"), "{}", without.text);
    }

    #[test]
    fn the_copy_has_its_own_name_absolute_paths_and_hotpath() {
        let toml = "[package]\nname = \"calc-rs\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\nhelper = { path = \"../helper\" }\nserde_json = { version = \"1\", features = [\"preserve_order\"] }\n\n[build-dependencies]\nnapi-build = \"2\"\n\n[profile.release]\nlto = true\n";
        let (package, out) = shadow_manifest(toml, Path::new("/x/calc")).unwrap();
        assert_eq!(package, "rust-anything-hotpath-calc-rs");
        let doc: toml_edit::DocumentMut = out.parse().unwrap();
        assert_eq!(doc["package"]["edition"].as_str(), Some("2024"));
        assert_eq!(
            doc["dependencies"]["helper"]["path"].as_str(),
            Some(Path::new("/x/calc").join("../helper").to_str().unwrap())
        );
        assert!(
            doc["dependencies"]["hotpath"]
                .to_string()
                .contains("hotpath-alloc")
        );
        assert!(doc["dependencies"]["serde"].is_value());
        assert!(
            doc.get("lib").is_none() && doc.get("build-dependencies").is_none(),
            "{out}"
        );
        assert_eq!(doc["profile"]["release"]["lto"].as_bool(), Some(true));
        assert_eq!(doc["bin"][0]["name"].as_str(), Some(package.as_str()));
    }

    /// A replay of one case read "1 recorded cases replayed"; `report::count` words the noun.
    #[test]
    fn one_replayed_case_reads_singular() {
        let mut r = Report {
            schema: SCHEMA,
            crate_dir: PathBuf::from("/x/app"),
            elapsed: "1.00 ms".into(),
            replay: Replay::default(),
            not_replayed: Vec::new(),
            unmeasured: Vec::new(),
            functions: Vec::new(),
        };
        r.replay.replayed = 1;
        let md = markdown(&r);
        assert!(
            md.starts_with(
                "# hotpath profile: `/x/app`\n\n1 recorded case replayed in Rust, without the \
                 bridge (1.00 ms).\n\n"
            ),
            "{md}"
        );
        r.replay.replayed = 55;
        let md = markdown(&r);
        assert!(
            md.starts_with(
                "# hotpath profile: `/x/app`\n\n55 recorded cases replayed in Rust, without the \
                 bridge (1.00 ms).\n\n"
            ),
            "{md}"
        );
    }
}
