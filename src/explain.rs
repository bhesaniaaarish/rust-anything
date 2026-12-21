//! `explain <topic>`: answers from the docs, sized for an agent's context. `brief <crate>`: one
//! screen about a bridged unit, read instead of its source.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use rust_anything::bridge::Manifest;
use rust_anything::lang::Lang;

const INPUTS: &str = include_str!("../docs/inputs.md");
const STATUS: &str = include_str!("../docs/STATUS.md");
const TYPES: &str = include_str!("../docs/types.md");
const CONTRIBUTING: &str = include_str!("../CONTRIBUTING.md");

#[derive(Subcommand)]
pub enum Cmd {
    /// One screen about a bridged unit, to read instead of its source: its exports with the
    /// original's and the port's signatures, its files, what stayed in the original, the
    /// recording (cases and throws per function, stale or not) and the last diff.
    Brief {
        /// Crate folder made by `bridge`.
        #[arg(default_value = ".")]
        crate_dir: PathBuf,
    },
    /// Answer from the docs in a few KB, instead of reading rust-anything's source: what each
    /// type draws as input, what `record --messages` costs, how values are encoded, a language's
    /// type table, what works for one language, a Rust migration check, the dev loop. With no topic, lists the topics.
    Explain {
        /// What to explain.
        topic: Option<Topic>,
        /// A source language for `types` or `status`, or a code or topic for `rust` (e.g. E0382).
        subject: Option<String>,
        /// Add a domain-specific caller check to a Rust issue. Run `explain rust` for the list.
        #[arg(long)]
        domain: Option<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Topic {
    /// How `record`, `fuzz` and `gate`'s held-out step draw inputs from the declared types.
    Inputs,
    /// What `record --messages` makes the port match, and when to use it.
    Messages,
    /// How values are written in a recording: `$undefined`, `$num`, `$utf16` and the rest.
    Values,
    /// The source types of one language and the port types they become.
    Types,
    /// What works, verified or tested, for one language (all languages without one).
    Status,
    /// The fast loop for changing rust-anything itself: debug build, test areas, environments.
    Dev,
    /// Look up a Rust diagnostic or topic, a behavior check and optional Rust Skills guidance.
    Rust,
}

pub fn run(command: Cmd) -> Result<ExitCode> {
    let text = match command {
        Cmd::Explain {
            topic,
            subject,
            domain,
        } => explain(topic, subject.as_deref(), domain.as_deref())?,
        Cmd::Brief { crate_dir } => brief(&std::path::absolute(crate_dir)?)?,
    };
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
    Ok(ExitCode::SUCCESS)
}

fn explain(topic: Option<Topic>, subject: Option<&str>, domain: Option<&str>) -> Result<String> {
    if domain.is_some() && topic != Some(Topic::Rust) {
        bail!("--domain applies only to `explain rust`");
    }
    let Some(topic) = topic else {
        let mut out = String::from("Topics (rust-anything explain <topic>):\n");
        for value in Topic::value_variants() {
            if let Some(possible) = value.to_possible_value() {
                let help = possible.get_help().map(ToString::to_string);
                let _ = writeln!(
                    out,
                    "  {:<9} {}",
                    possible.get_name(),
                    help.unwrap_or_default()
                );
            }
        }
        out.push_str("Languages for `types` and `status`: ");
        let names: Vec<String> = Lang::value_variants()
            .iter()
            .filter_map(|l| l.to_possible_value().map(|p| p.get_name().to_string()))
            .collect();
        out.push_str(&names.join(", "));
        out.push('\n');
        return Ok(out);
    };
    if subject.is_some() && !matches!(topic, Topic::Types | Topic::Status | Topic::Rust) {
        bail!("only `types`, `status` and `rust` take another argument");
    }
    let language = || {
        subject
            .map(|s| {
                Lang::from_str(s, false).map_err(|_| {
                    anyhow::anyhow!(
                        "unknown language `{s}`. Run `rust-anything explain` for the list"
                    )
                })
            })
            .transpose()
    };
    Ok(match topic {
        Topic::Inputs => section(INPUTS, "## How inputs are generated")?,
        Topic::Messages => section(INPUTS, "## What `record --messages` costs")?,
        Topic::Values => section(INPUTS, "## How values are encoded")?,
        Topic::Dev => section(CONTRIBUTING, "## A fast loop")?,
        Topic::Types => {
            let Some(lang) = language()? else {
                bail!("name a language: rust-anything explain types <lang> (ts, python, go, ...)");
            };
            types(lang)?
        }
        Topic::Status => status(language()?)?,
        Topic::Rust => {
            rust_anything::rust_guide::explain(subject, domain).map_err(anyhow::Error::msg)?
        }
    })
}

/// The text from `heading` to the next heading of the same or a higher level.
fn section(doc: &str, heading: &str) -> Result<String> {
    let level = heading.chars().take_while(|c| *c == '#').count();
    let Some(start) = doc.lines().position(|line| line.trim_end() == heading) else {
        bail!("the docs have no section `{heading}`");
    };
    let mut out = String::new();
    let mut fenced = false;
    for (i, line) in doc.lines().enumerate().skip(start) {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if !fenced && i > start && hashes > 0 && hashes <= level && line[hashes..].starts_with(' ')
        {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out.trim_end().to_string() + "\n")
}

fn types(lang: Lang) -> Result<String> {
    let intro = TYPES.split_once("\n## ").map_or(TYPES, |(intro, _)| intro);
    let mut out = format!("{}\n\n", intro.trim_end());
    let named = format!("## {}", lang.name());
    let headings: Vec<&str> = match lang {
        Lang::Ts => vec!["## TypeScript", "## JavaScript"],
        _ => vec![named.as_str()],
    };
    for heading in headings {
        out.push_str(&section(TYPES, heading)?);
        out.push('\n');
    }
    Ok(out.trim_end().to_string() + "\n")
}

/// The words a STATUS cell names a language with.
fn names_of(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Ts => &[
            "TS/JS",
            "TS",
            "JS",
            "TypeScript",
            "JavaScript",
            "TypeScript/JavaScript",
            "Node",
        ],
        Lang::Python => &["Python", "PyO3"],
        Lang::C => &["C"],
        Lang::Go => &["Go"],
        Lang::Ruby => &["Ruby"],
        Lang::Java => &["Java"],
        Lang::Kotlin => &["Kotlin", "Android", "android"],
        Lang::Php => &["PHP"],
        Lang::Csharp => &["C#"],
        Lang::Powershell => &["PowerShell"],
        Lang::Swift => &["Swift"],
    }
}

fn words(cell: &str) -> impl Iterator<Item = &str> {
    cell.split(|c: char| c.is_whitespace() || ",;:()`".contains(c))
        .filter(|w| !w.is_empty())
}

fn names(cell: &str, lang: Lang) -> bool {
    words(cell).any(|w| names_of(lang).contains(&w))
}

fn names_any(cell: &str) -> bool {
    Lang::ALL.iter().any(|lang| names(cell, *lang))
}

/// The cells of a Markdown table row; `\|` inside a cell does not split it.
fn cells(row: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cell = String::new();
    let mut chars = row.trim().trim_start_matches('|').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('|');
                chars.next();
            }
            '|' => out.push(std::mem::take(&mut cell).trim().to_string()),
            _ => cell.push(c),
        }
    }
    if !cell.trim().is_empty() {
        out.push(cell.trim().to_string());
    }
    out
}

/// A section's table, with the rows `keep` accepts, after the section's text up to the table.
fn table(heading: &str, keep: impl Fn(&[String]) -> bool) -> Result<String> {
    let text = section(STATUS, heading)?;
    let mut out = String::new();
    let mut header = 0;
    for line in text.lines() {
        if !line.starts_with('|') {
            if header == 0 && !line.trim().is_empty() {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        if header < 2 {
            if header == 0 {
                out.push('\n');
            }
            header += 1;
            out.push_str(line);
            out.push('\n');
        } else if keep(&cells(line)) {
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok(out)
}

fn status(lang: Option<Lang>) -> Result<String> {
    let mut out = section(STATUS, "## Summary")?;
    out.push('\n');
    let Some(lang) = lang else {
        out.push_str(&table("## Which command covers which language", |_| true)?);
        return Ok(out);
    };
    let first = |row: &[String]| row.first().is_some_and(|c| names(c, lang));
    out.push_str(&table("## Porting units", first)?);
    out.push('\n');
    out.push_str(&table("## Which command covers which language", first)?);
    out.push('\n');
    out.push_str(&format!(
        "## Commands that apply to {} (status only; the notes are in docs/STATUS.md)\n\n",
        lang.name()
    ));
    out.push_str("| Command | Status |\n| --- | --- |\n");
    for line in section(STATUS, "## Commands")?
        .lines()
        .skip_while(|l| !l.starts_with('|'))
        .skip(2)
    {
        let row = cells(line);
        if let [command, status, ..] = row.as_slice()
            && (names(status, lang)
                || names(command, lang)
                || status.contains("languages marked Verified above")
                || !(names_any(status) || names_any(command)))
        {
            let _ = writeln!(out, "| {command} | {status} |");
        }
    }
    Ok(out)
}

fn brief(crate_dir: &Path) -> Result<String> {
    let m = Manifest::load(crate_dir)?;
    let mut out = String::new();
    let _ = write!(
        out,
        "{}: unit `{}` of {} ({}, {})",
        m.crate_name,
        m.unit,
        m.root.display(),
        m.language.name(),
        m.kind.label_for(m.language),
    );
    if let Some(end) = m.end_state.and_then(|e| e.to_possible_value()) {
        let _ = write!(out, ", end state {}", end.get_name());
    }
    out.push('\n');

    match rust_anything::recording::snapshot(&m) {
        Some(snapshot) => {
            let unit = m.unit.trim_end_matches('/');
            let (own, imported): (Vec<&String>, Vec<&String>) = snapshot
                .digests
                .keys()
                .partition(|file| file.as_str() == unit || file.starts_with(&format!("{unit}/")));
            let shown: Vec<&str> = own.iter().take(12).map(|f| f.as_str()).collect();
            let _ = write!(out, "files: {}", shown.join(", "));
            if own.len() > shown.len() {
                let _ = write!(out, " and {} more", own.len() - shown.len());
            }
            if !imported.is_empty() {
                let _ = write!(
                    out,
                    "; imports {} other files of the repository",
                    imported.len()
                );
            }
            out.push('\n');
        }
        None => out.push_str("files: the original's unit cannot be read from the root above\n"),
    }

    let port_path = crate_dir.join("src/port.rs");
    let port = match std::fs::read_to_string(&port_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", port_path.display())),
    };
    let _ = writeln!(out, "\nexports ({}):", m.exports.len() + m.classes.len());
    for f in &m.exports {
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| {
                format!(
                    "{}{}{}: {}",
                    if p.rest { "..." } else { "" },
                    p.name,
                    if p.optional { "?" } else { "" },
                    p.ts_type
                )
            })
            .collect();
        let _ = write!(
            out,
            "  {}{}({}): {}   {}:{}",
            if f.is_async { "async " } else { "" },
            f.name,
            params.join(", "),
            f.returns,
            f.file,
            f.line
        );
        if !f.mutates.is_empty() {
            let _ = write!(out, "   changes {}", f.mutates.join(", "));
        }
        out.push('\n');
        if let Some(signature) = port_signature(&port, &rust_anything::bridge::snake_case(&f.name))
        {
            let _ = writeln!(out, "    port: {signature}");
        }
    }
    for class in &m.classes {
        let methods: Vec<&str> = class.methods.iter().map(|f| f.name.as_str()).collect();
        let noun = if methods.len() == 1 {
            "method"
        } else {
            "methods"
        };
        let _ = writeln!(
            out,
            "  class {} ({} {noun}: {})   {}:{}",
            class.name,
            methods.len(),
            methods.join(", "),
            class.file,
            class.line
        );
    }
    if !m.js_only.is_empty() {
        let _ = writeln!(out, "kept in the original ({}):", m.js_only.len());
        for kept in &m.js_only {
            let _ = writeln!(
                out,
                "  {}   {}:{}: {}",
                kept.name, kept.file, kept.line, kept.reason
            );
        }
    }
    if !m.batches.is_empty() {
        let batches: Vec<String> = m
            .batches
            .iter()
            .map(|b| format!("{}:{}", b.function, b.param))
            .collect();
        let _ = writeln!(out, "batches: {}", batches.join(", "));
    }
    let mut compared = vec![
        match m.language {
            _ if m.messages => "errors by class and message",
            Lang::Go if m.no_messages => {
                "errors by outcome only (a recorded sentinel still has to agree)"
            }
            Lang::Go => "errors by text (Go errors have no class)",
            Lang::Swift if m.no_messages => "errors by type and enum case",
            Lang::Swift => "errors by type and text",
            Lang::C => "errors by text",
            _ => "errors by class only",
        }
        .to_string(),
    ];
    if let Some(tolerance) = m.float_tolerance {
        compared.push(format!("float tolerance {tolerance}"));
    }
    if m.ignore_key_order {
        compared.push("key order ignored".into());
    }
    let _ = writeln!(out, "compared: {}", compared.join(", "));

    out.push('\n');
    out.push_str(&recording(crate_dir, &m));
    let code = code_only(&port);
    let todo = code.matches("todo!(").count() + code.matches("unimplemented!(").count();
    if port.is_empty() {
        out.push_str("port: no src/port.rs\n");
    } else {
        let _ = writeln!(
            out,
            "port: src/port.rs, {} lines, {} todo!() or unimplemented!() left",
            port.lines().count(),
            todo
        );
    }
    Ok(out)
}

/// Spaces out comments and string/char literals, keeping bytes and newlines in place, so
/// text that only mentions a function in a comment or a string cannot look like its signature.
fn code_only(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1;
            out[i] = b' ';
            out[i + 1] = b' ';
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
        } else if bytes[i] == b'"' {
            out[i] = b' ';
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    out[i] = b' ';
                    if i + 1 < bytes.len() {
                        if bytes[i + 1] != b'\n' {
                            out[i + 1] = b' ';
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                } else if bytes[i] == b'"' {
                    out[i] = b' ';
                    i += 1;
                    break;
                } else {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
        } else if bytes[i] == b'\'' {
            let mut end = i + 1;
            if bytes.get(end) == Some(&b'\\') {
                end += 2;
            } else if end < bytes.len() {
                end += 1;
            }
            if bytes.get(end) == Some(&b'\'') {
                for byte in &mut out[i..=end] {
                    if *byte != b'\n' {
                        *byte = b' ';
                    }
                }
                i = end + 1;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// `pub fn name(...) -> T` as written in `port.rs`, on one line.
fn port_signature(port: &str, name: &str) -> Option<String> {
    let code = code_only(port);
    let needles = [
        format!("pub fn {name}("),
        format!("pub async fn {name}("),
        format!("pub fn {name}<"),
        format!("pub async fn {name}<"),
    ];
    let start = needles
        .iter()
        .flat_map(|needle| code.match_indices(needle.as_str()))
        .filter(|(at, _)| {
            let line = code[..*at]
                .rsplit_once('\n')
                .map_or(&code[..*at], |(_, line)| line);
            line.trim().is_empty()
        })
        .map(|(at, _)| at)
        .min()?;
    let end = code[start..].find('{').unwrap_or(code.len() - start);
    Some(
        port[start..start + end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// The recording: cases and throws per function, whether it is stale, and the last diff.
fn recording(crate_dir: &Path, m: &Manifest) -> String {
    let mut out = String::new();
    let cases = crate_dir.join(rust_anything::harness::CASES);
    if !cases.is_file() {
        return format!(
            "recording: none (rust-anything record {}; explain inputs says what it draws)\n",
            rust_anything::app::cli_path(crate_dir)
        );
    }
    // The lines `cases` prints, from its reader and its summary: a case that threw is one with
    // `error`, with `panic`, or with an error in a call of a class, and a line that is not a case
    // is refused with its number instead of leaving it out of the count.
    let recorded = match rust_anything::cases::read(crate_dir) {
        Ok(recorded) => recorded,
        Err(e) => {
            let _ = writeln!(
                out,
                "recording: {} could not be read: {}",
                cases.display(),
                e.root_cause()
            );
            return out;
        }
    };
    let _ = writeln!(
        out,
        "recording: {} case{}",
        recorded.len(),
        if recorded.len() == 1 { "" } else { "s" }
    );
    for line in rust_anything::cases::summary_lines(&rust_anything::cases::summaries(&recorded)) {
        let _ = writeln!(out, "{line}");
    }
    let recorded_from = crate_dir.join(rust_anything::recording::RECORDED_FROM);
    let state = if let Some(why) = rust_anything::recording::cases_tampered(crate_dir) {
        format!("altered: {why}")
    } else if let Some(why) = rust_anything::recording::stale(crate_dir, m) {
        format!("stale: {why}")
    } else if recorded_from.is_file() {
        "up to date with the original".to_string()
    } else {
        "no recorded-from.json: record again".to_string()
    };
    let _ = writeln!(out, "recording state: {state}");
    match rust_anything::recording::last_diff(crate_dir) {
        Some((passed, all)) => {
            let _ = writeln!(out, "last diff: {passed}/{all}");
        }
        None => out.push_str("last diff: none yet\n"),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_topic_answers_from_a_section_that_exists() {
        for topic in Topic::value_variants() {
            let lang = matches!(topic, Topic::Types).then_some("ts");
            let text = explain(Some(*topic), lang, None).unwrap();
            assert!(text.len() > 200, "{} is nearly empty", text.len());
        }
        for lang in Lang::ALL {
            let value = lang.to_possible_value().unwrap();
            explain(Some(Topic::Types), Some(value.get_name()), None).unwrap();
            explain(Some(Topic::Status), Some(value.get_name()), None).unwrap();
        }
    }

    #[test]
    fn a_section_stops_at_the_next_heading_of_its_level() {
        let doc = "# T\n## A\none\n### A1\n```sh\n# a comment\n```\ntwo\n## B\nthree\n";
        assert_eq!(
            section(doc, "## A").unwrap(),
            "## A\none\n### A1\n```sh\n# a comment\n```\ntwo\n"
        );
        assert!(section(doc, "## C").is_err());
    }

    #[test]
    fn status_of_one_language_keeps_its_rows_and_the_shared_ones_only() {
        let python = status(Some(Lang::Python)).unwrap();
        assert!(python.contains("| Python | Verified |"));
        assert!(!python.contains("| Go | Verified |"));
        assert!(!python.contains("| TypeScript/JavaScript |"));
        assert!(
            python.contains("| `bench` | Verified |"),
            "a row naming no language is kept"
        );
        assert!(
            !python.contains("| `--batch` |"),
            "a row naming only another language is left out"
        );
        assert!(
            !python.contains("| `BigDecimal` and `BigInteger` seams (Java) |"),
            "a command named for another language is left out"
        );
        assert!(
            status(Some(Lang::Java))
                .unwrap()
                .contains("seams (Java) | Tested |")
        );
        assert!(
            status(Some(Lang::Go))
                .unwrap()
                .contains("| `bridge`, `record`, `diff`, `gate`, `build` | Verified for the languages marked Verified above"),
            "the loop's row applies to every Verified language"
        );
        for lang in Lang::ALL {
            let text = status(Some(lang)).unwrap();
            assert!(
                text.len() * 6 < STATUS.len(),
                "{}: {} bytes",
                lang.name(),
                text.len()
            );
        }
        let c = status(Some(Lang::C)).unwrap();
        assert!(c.contains("| C | Verified |"));
        assert!(!c.contains("| C# | Verified |"), "C is not C#");
        assert!(!c.contains("| C++ |"), "C is not C++");
    }

    #[test]
    fn status_lists_each_command_once() {
        let commands = section(STATUS, "## Commands").unwrap();
        let mut seen = std::collections::HashSet::new();
        let duplicates: Vec<_> = commands
            .lines()
            .skip_while(|line| !line.starts_with('|'))
            .skip(2)
            .filter_map(|line| cells(line).into_iter().next())
            .filter(|command| !seen.insert(command.clone()))
            .collect();
        assert!(duplicates.is_empty(), "duplicate commands: {duplicates:?}");
    }

    #[test]
    fn the_docs_explain_embeds_are_shipped_in_the_crate_package() {
        let manifest = include_str!("../Cargo.toml");
        let exclude = manifest
            .lines()
            .find(|line| line.starts_with("exclude = "))
            .unwrap();
        assert!(
            !exclude.contains("\"docs/\""),
            "docs/ excluded whole: {exclude}"
        );
        for file in ["docs/inputs.md", "docs/STATUS.md", "docs/types.md"] {
            assert!(
                exclude.contains(&format!("\"!{file}\"")),
                "{file} is embedded by `explain` but excluded from the package: {exclude}"
            );
        }
    }

    /// A repository with one unit, bridged: the folder to remove and the crate it made.
    fn bridged(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ra-brief-{tag}-{}", std::process::id()));
        let root = dir.join("repo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("package.json"), "{\"name\":\"p\"}").unwrap();
        std::fs::write(
            root.join("src/text.ts"),
            "export function shoutLoud(s: string, times?: number): string {\n  if (s === '') throw new TypeError('empty')\n  return s.toUpperCase()\n}\nexport function each(f: (x: number) => number): number { return f(1) }\n",
        )
        .unwrap();
        let crate_dir = dir.join("text-rs");
        rust_anything::bridge::bridge(&rust_anything::bridge::Options {
            root: &root,
            unit: "src/text.ts",
            kind: Some(rust_anything::bridge::Kind::Napi),
            out: Some(crate_dir.clone()),
            name: None,
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: Default::default(),
        })
        .unwrap();
        (dir, crate_dir)
    }

    #[test]
    fn port_signature_ignores_commented_functions() {
        let port = "// pub fn shout_loud() { }\n/*\npub fn shout_loud() { }\n*/\nconst SAMPLE: &str = \"pub fn shout_loud() { }\";\npub fn shout_loud(input: &str) -> String {\n    input.to_uppercase()\n}\n";
        assert_eq!(
            port_signature(port, "shout_loud").as_deref(),
            Some("pub fn shout_loud(input: &str) -> String")
        );
    }

    #[test]
    fn brief_names_exports_kept_functions_and_the_recording() {
        let (dir, crate_dir) = bridged("crate with spaces");
        let before = brief(&crate_dir).unwrap();
        assert!(before.contains("exports (1):\n  shoutLoud("), "{before}");
        assert!(before.contains("shoutLoud(s: string, times?: number): string   src/text.ts:1"));
        assert!(before.contains("port: pub fn shout_loud("), "{before}");
        assert!(
            before.contains("kept in the original (1):\n  each "),
            "{before}"
        );
        let hint = format!(
            "recording: none (rust-anything record {}; explain inputs says what it draws)",
            rust_anything::app::cli_path(&crate_dir)
        );
        assert!(before.lines().any(|line| line == hint), "{before}");
        std::fs::write(
            crate_dir.join("cases.jsonl"),
            "{\"fn\":\"shoutLoud\",\"args\":[\"a\"],\"ok\":\"A\"}\n{\"fn\":\"shoutLoud\",\"args\":[\"\"],\"error\":\"empty\",\"error_type\":\"TypeError\"}\n",
        )
        .unwrap();
        let after = brief(&crate_dir).unwrap();
        assert!(
            after.contains(
                "recording: 2 cases\n  shoutLoud: 2 cases, 1 threw (50%)\n    1 x TypeError: empty\n"
            ),
            "{after}"
        );
        assert!(
            after.contains("recording state: no recorded-from.json"),
            "{after}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn brief_counts_classes_in_exports_and_uses_singular_method() {
        let dir = std::env::temp_dir().join(format!("ra-brief-class-{}", std::process::id()));
        let root = dir.join("repo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("package.json"), "{\"name\":\"p\"}").unwrap();
        std::fs::write(
            root.join("src/counter.ts"),
            "export class Counter {\n  private n = 0;\n  bump(by: number): number { this.n += by; return this.n; }\n}\n",
        )
        .unwrap();
        let crate_dir = dir.join("counter-rs");
        rust_anything::bridge::bridge(&rust_anything::bridge::Options {
            root: &root,
            unit: "src/counter.ts",
            kind: Some(rust_anything::bridge::Kind::Wasm),
            out: Some(crate_dir.clone()),
            name: None,
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: Default::default(),
        })
        .unwrap();
        let text = brief(&crate_dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            text.contains("exports (1):\n  class Counter (1 method: bump)"),
            "{text}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_port_file_is_an_error_not_no_port_file() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, crate_dir) = bridged("unreadable-port");
        let port = crate_dir.join("src/port.rs");
        std::fs::set_permissions(&port, std::fs::Permissions::from_mode(0o000)).unwrap();
        let hidden = std::fs::read_to_string(&port);
        let result = brief(&crate_dir);
        std::fs::set_permissions(&port, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        if hidden.is_ok() {
            return; // Running as root: the mode does not hide the file.
        }
        let err = result.expect_err("an unreadable src/port.rs was reported as no src/port.rs");
        assert!(format!("{err:#}").contains("src/port.rs"), "{err:#}");
    }

    #[test]
    fn brief_counts_todos_in_code_not_in_comments_or_strings() {
        let (dir, crate_dir) = bridged("todo-text");
        let port_path = crate_dir.join("src/port.rs");
        std::fs::write(
            &port_path,
            "pub fn shout_loud(s: String, times: Option<f64>) -> Result<String, String> {\n    Ok(s)\n}\n\n// todo!() in a comment is not work left\n/* unimplemented!() */\nconst NOTE: &str = \"todo!() unimplemented!()\";\n\npub fn first() { todo!() }\npub fn second() { unimplemented!() }\n",
        )
        .unwrap();
        let text = brief(&crate_dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let line = text
            .lines()
            .find(|line| line.starts_with("port: src/port.rs"))
            .unwrap();
        assert!(
            line.contains("2 todo!() or unimplemented!() left"),
            "{line}"
        );
    }

    #[test]
    fn a_case_that_panicked_is_counted_as_a_throw() {
        let (dir, crate_dir) = bridged("panic");
        std::fs::write(
            crate_dir.join("cases.jsonl"),
            "{\"fn\":\"shoutLoud\",\"args\":[\"a\"],\"ok\":\"A\"}\n{\"fn\":\"shoutLoud\",\"args\":[\"\"],\"panic\":\"empty\"}\n",
        )
        .unwrap();
        let text = brief(&crate_dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            text.contains(
                "recording: 2 cases\n  shoutLoud: 2 cases, 1 threw (50%)\n    1 x empty\n"
            ),
            "{text}"
        );
    }
}
