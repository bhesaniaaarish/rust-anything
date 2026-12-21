use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;

use crate::harness::{CASES, parse_deep};

const TOP_ERRORS: usize = 3;
const MIN_CASES: usize = 5;
const MESSAGE_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorCount {
    pub error: String,
    pub cases: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub name: String,
    pub cases: usize,
    pub threw: usize,
    pub top_errors: Vec<ErrorCount>,
    /// Recorded lines by where they came from: `generated`, `inputs`, `tests`, `fuzz`, a
    /// journal's source, or `unknown` for a recording made before sources were kept.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, usize>,
}

pub fn read(crate_dir: &Path) -> Result<Vec<Value>> {
    let path = crate_dir.join(CASES);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !crate_dir.join(crate::bridge::MANIFEST).is_file() {
                return Err(crate::bridge::Manifest::missing(crate_dir));
            }
            bail!(
                "no {CASES} in {} (run `rust-anything record` first)",
                crate_dir.display()
            );
        }
        Err(e) => return Err(anyhow::Error::new(e).context(format!("reading {}", path.display()))),
    };
    crate::recording::case_lines(&text)
        .map(|(number, line)| {
            let case = crate::harness::parse_recorded(&path, number, line)?;
            if let Some(field) = crate::recording::unknown_case_field(&case) {
                bail!(
                    "{CASES} line {number}: {}",
                    crate::recording::unknown_field_message(&field)
                );
            }
            Ok(case)
        })
        .collect()
}

fn owner(case: &Value) -> (&str, bool) {
    match case["class"].as_str() {
        Some(class) => (class, true),
        None => (case["fn"].as_str().unwrap_or("?"), false),
    }
}

fn thrown(case: &Value) -> Option<String> {
    let error = |v: &Value| -> Option<String> {
        let message = match v.get("error").or_else(|| v.get("panic"))? {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        Some(match v["error_type"].as_str() {
            Some(class) if !message.starts_with(class) => format!("{class}: {message}"),
            _ => message,
        })
    };
    error(case).or_else(|| case["results"].as_array()?.iter().find_map(error))
}

fn cut(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > MESSAGE_CHARS || line.len() < text.len() {
        let kept: String = line.chars().take(MESSAGE_CHARS).collect();
        format!("{kept}...")
    } else {
        line.to_string()
    }
}

pub fn summaries(cases: &[Value]) -> Vec<Summary> {
    let mut by_name: BTreeMap<&str, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for case in cases {
        let (name, _) = owner(case);
        let entry = by_name.entry(name).or_default();
        entry.0 += 1;
        if let Some(error) = thrown(case) {
            *entry.1.entry(cut(&error)).or_default() += 1;
        }
    }
    by_name
        .into_iter()
        .map(|(name, (n, errors))| {
            let threw = errors.values().sum();
            let mut top: Vec<ErrorCount> = errors
                .into_iter()
                .map(|(error, cases)| ErrorCount { error, cases })
                .collect();
            top.sort_by(|a, b| b.cases.cmp(&a.cases).then_with(|| a.error.cmp(&b.error)));
            top.truncate(TOP_ERRORS);
            Summary {
                name: name.to_string(),
                cases: n,
                threw,
                top_errors: top,
                sources: BTreeMap::new(),
            }
        })
        .collect()
}

/// Adds to each summary how many of its lines came from each source. `kept` says whether the
/// recording puts a source on every case it did not generate.
pub fn count_sources(summaries: &mut [Summary], cases: &[Value], kept: bool) {
    for case in cases {
        let (name, _) = owner(case);
        if let Some(s) = summaries.iter_mut().find(|s| s.name == name) {
            let source = crate::recording::source_kind(case.get(crate::recording::FROM), kept);
            *s.sources.entry(source).or_default() += 1;
        }
    }
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        return "0%".into();
    }
    let share = part as f64 * 100.0 / whole as f64;
    format!("{share:.0}%")
}

pub fn summary_lines(summaries: &[Summary]) -> Vec<String> {
    let mut lines = Vec::new();
    for s in summaries {
        let noun = if s.cases == 1 { "case" } else { "cases" };
        if s.threw == 0 {
            lines.push(format!("  {}: {} {noun}, none threw", s.name, s.cases));
        } else {
            lines.push(format!(
                "  {}: {} {noun}, {} threw ({})",
                s.name,
                s.cases,
                s.threw,
                percent(s.threw, s.cases)
            ));
        }
        for e in &s.top_errors {
            lines.push(format!("    {} x {}", e.cases, e.error));
        }
        if !s.sources.is_empty() {
            lines.push(format!("    from: {}", counted(&s.sources)));
        }
    }
    lines
}

pub fn almost_only_errors(summaries: &[Summary]) -> Vec<&Summary> {
    summaries
        .iter()
        .filter(|s| s.cases >= MIN_CASES && (s.cases - s.threw) * 20 <= s.cases)
        .collect()
}

pub fn throw_warnings(summaries: &[Summary]) -> Vec<String> {
    summaries
        .iter()
        .filter(|s| s.cases >= MIN_CASES && s.threw * 3 > s.cases)
        .map(|s| {
            let most = s
                .top_errors
                .first()
                .map(|e| format!(", most often `{}`", e.error))
                .unwrap_or_default();
            format!(
                "`{}` threw on {} of its {} recorded cases ({}){most}: the generated inputs \
                 probably do not fit its parameters, so its cases mostly check error paths. Give \
                 real inputs with --inputs, narrow the parameter types, or record the original's \
                 own tests with --from-tests",
                s.name,
                s.threw,
                s.cases,
                percent(s.threw, s.cases)
            )
        })
        .collect()
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Placed {
    pub args: usize,
    pub results: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub name: String,
    pub kind: &'static str,
    pub cases: usize,
    pub threw: usize,
    pub args: Vec<BTreeMap<String, usize>>,
    pub items: Vec<BTreeMap<String, usize>>,
    pub results: BTreeMap<String, usize>,
    pub errors: BTreeMap<String, usize>,
    pub top_errors: Vec<ErrorCount>,
    pub markers: BTreeMap<String, Placed>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub methods: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, usize>,
}

fn marker(v: &Value) -> Option<&str> {
    let object = v.as_object()?;
    let (key, _) = object.iter().next()?;
    (object.len() == 1 && key.starts_with('$')).then_some(key.as_str())
}

fn kind(v: &Value) -> String {
    if let Some(m) = marker(v) {
        return m.to_string();
    }
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "float",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
    .to_string()
}

fn count_markers(v: &Value, found: &mut BTreeMap<String, usize>) {
    if let Some(m) = marker(v) {
        *found.entry(m.to_string()).or_default() += 1;
        if m == "$object"
            && let Some(fields) = v["$object"].as_object()
        {
            // The immediate object is escaped data. Its values are still wire values.
            fields.values().for_each(|x| count_markers(x, found));
            return;
        }
    }
    match v {
        Value::Array(items) => items.iter().for_each(|x| count_markers(x, found)),
        Value::Object(fields) => fields.values().for_each(|x| count_markers(x, found)),
        _ => {}
    }
}

fn error_class(v: &Value) -> Option<String> {
    v.get("error").or_else(|| v.get("panic"))?;
    Some(
        v["error_type"]
            .as_str()
            .map_or_else(|| "error".to_string(), str::to_string),
    )
}

pub fn stats(cases: &[Value], summaries: &[Summary]) -> Vec<Stats> {
    let summaries: BTreeMap<&str, &Summary> =
        summaries.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut by_name: BTreeMap<String, Stats> = BTreeMap::new();
    for case in cases {
        let (name, class) = owner(case);
        let s = by_name.entry(name.to_string()).or_insert_with(|| Stats {
            name: name.to_string(),
            kind: if class { "class" } else { "function" },
            cases: summaries.get(name).map_or(0, |s| s.cases),
            threw: summaries.get(name).map_or(0, |s| s.threw),
            args: Vec::new(),
            items: Vec::new(),
            results: BTreeMap::new(),
            errors: BTreeMap::new(),
            top_errors: summaries
                .get(name)
                .map(|s| s.top_errors.clone())
                .unwrap_or_default(),
            markers: BTreeMap::new(),
            methods: BTreeMap::new(),
            sources: summaries
                .get(name)
                .map(|s| s.sources.clone())
                .unwrap_or_default(),
        });
        let args = if class { &case["ctor"] } else { &case["args"] };
        let mut in_args = BTreeMap::new();
        let mut in_results = BTreeMap::new();
        for (i, arg) in args.as_array().into_iter().flatten().enumerate() {
            if s.args.len() <= i {
                s.args.resize_with(i + 1, BTreeMap::new);
                s.items.resize_with(i + 1, BTreeMap::new);
            }
            *s.args[i].entry(kind(arg)).or_default() += 1;
            if let Value::Array(items) = arg {
                for item in items {
                    *s.items[i].entry(kind(item)).or_default() += 1;
                }
            }
            count_markers(arg, &mut in_args);
        }
        if let Some(kwargs) = case.get("kwargs") {
            count_markers(kwargs, &mut in_args);
        }
        let results: Vec<&Value> = if class {
            // The schedule and its argument markers survive a failed constructor,
            // but none of the scheduled methods ran.
            let constructed = error_class(&case["results"][0]).is_none();
            for call in case["calls"].as_array().into_iter().flatten() {
                if constructed && let Some(method) = call["method"].as_str() {
                    *s.methods.entry(method.to_string()).or_default() += 1;
                }
                for arg in call["args"].as_array().into_iter().flatten() {
                    count_markers(arg, &mut in_args);
                }
            }
            case["results"].as_array().into_iter().flatten().collect()
        } else {
            vec![case]
        };
        for r in results {
            if let Some(class) = error_class(r) {
                *s.errors.entry(class).or_default() += 1;
            } else if let Some(ok) = r.get("ok") {
                *s.results.entry(kind(ok)).or_default() += 1;
                count_markers(ok, &mut in_results);
            }
        }
        for (m, n) in in_args {
            s.markers.entry(m).or_default().args += n;
        }
        for (m, n) in in_results {
            s.markers.entry(m).or_default().results += n;
        }
    }
    by_name.into_values().collect()
}

fn counted(map: &BTreeMap<String, usize>) -> String {
    let mut pairs: Vec<(&String, &usize)> = map.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    pairs
        .iter()
        .map(|(k, n)| format!("{k} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn stats_lines(stats: &[Stats]) -> Vec<String> {
    let mut lines = Vec::new();
    for s in stats {
        let threw = if s.threw == 0 {
            "none threw".to_string()
        } else {
            format!("{} threw ({})", s.threw, percent(s.threw, s.cases))
        };
        let noun = if s.cases == 1 { "case" } else { "cases" };
        lines.push(format!(
            "{} ({}): {} {noun}, {threw}",
            s.name, s.kind, s.cases
        ));
        let what = if s.kind == "class" {
            "constructor args"
        } else {
            "args"
        };
        for (i, kinds) in s.args.iter().enumerate() {
            lines.push(format!("  {what}[{i}]: {}", counted(kinds)));
            if let Some(items) = s.items.get(i).filter(|m| !m.is_empty()) {
                lines.push(format!("  {what}[{i}] items: {}", counted(items)));
            }
        }
        if !s.methods.is_empty() {
            lines.push(format!("  calls: {}", counted(&s.methods)));
        }
        if !s.results.is_empty() {
            lines.push(format!("  results: {}", counted(&s.results)));
        }
        if !s.errors.is_empty() {
            lines.push(format!("  errors: {}", counted(&s.errors)));
        }
        for e in &s.top_errors {
            lines.push(format!("    {} x {}", e.cases, e.error));
        }
        if !s.markers.is_empty() {
            let markers: Vec<String> = s
                .markers
                .iter()
                .map(|(m, p)| format!("{m} {} in args, {} in results", p.args, p.results))
                .collect();
            lines.push(format!("  markers: {}", markers.join("; ")));
        }
        if !s.sources.is_empty() {
            lines.push(format!("  from: {}", counted(&s.sources)));
        }
    }
    lines
}

/// What `cases --minimize` found: the lines it drops and why. Nothing is written unless asked.
#[derive(Debug, Serialize)]
pub struct Minimized {
    pub schema: String,
    pub file: String,
    /// Recorded lines before.
    pub cases: usize,
    /// Lines that stay.
    pub kept: usize,
    pub dropped: Vec<Dropped>,
    /// Whether `cases.jsonl` was rewritten (`--write`).
    pub written: bool,
    /// Whether the recording says where each case came from. Without that (a recording made
    /// before sources were kept) only exact duplicates are dropped.
    pub sources_known: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Dropped {
    /// Line in `cases.jsonl`, from 1.
    pub line: usize,
    #[serde(rename = "fn")]
    pub function: String,
    /// `exact duplicate`, or `same shape and outcome` for a generated case.
    pub reason: String,
    /// The line that stays and covers it.
    pub same_as: usize,
    pub source: String,
}

/// The shape of a value, finer than its [`kind`]: the sign of a number, whether it is whole and
/// whether it fits 32 bits or 53, whether a string is empty, ASCII or not and its rough length,
/// the shapes inside a list and their order, and the keys of an object. Two generated arguments
/// of one shape that give the same outcome test the same thing.
fn shape(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or_default();
            let sign = if x < 0.0 {
                "-"
            } else if x > 0.0 {
                "+"
            } else {
                "0"
            };
            let whole = if n.is_f64() && x.fract() != 0.0 {
                "frac"
            } else if n.is_f64() {
                "float"
            } else {
                "int"
            };
            let size = match x.abs() {
                a if a < 2f64.powi(31) => "",
                a if a < 2f64.powi(53) => "big",
                _ => "huge",
            };
            format!("{whole}{sign}{size}")
        }
        Value::String(text) => {
            let len = match text.chars().count() {
                0 => return "\"\"".into(),
                1 => "1",
                2..=8 => "short",
                9..=64 => "medium",
                _ => "long",
            };
            let chars = if !text.is_ascii() {
                "unicode"
            } else if text.trim().is_empty() {
                "space"
            } else if text.trim() != text {
                "padded"
            } else {
                "ascii"
            };
            format!("str:{chars}:{len}")
        }
        Value::Array(items) if items.len() <= 4 => {
            let inner: Vec<String> = items.iter().map(shape).collect();
            format!("[{}]{}", inner.join(","), order(items))
        }
        Value::Array(items) => {
            let mut inner: Vec<String> = items.iter().map(shape).collect();
            inner.sort();
            inner.dedup();
            format!("[{}…]{}", inner.join("|"), order(items))
        }
        Value::Object(o) => match o.iter().next() {
            Some((k, inner)) if o.len() == 1 && k.starts_with('$') => match inner {
                Value::String(s) if s.len() <= 16 => format!("{k}:{s}"),
                _ => format!("{k}:{}", shape(inner)),
            },
            _ => {
                let keys: Vec<String> =
                    o.iter().map(|(k, x)| format!("{k}:{}", shape(x))).collect();
                format!("{{{}}}", keys.join(","))
            }
        },
    }
}

/// `<` for a list of numbers or strings in ascending order, `>` for descending, `~` for neither:
/// a sort or a search tells those apart.
fn order(items: &[Value]) -> &'static str {
    if items.len() < 2 {
        return "";
    }
    let numbers: Option<Vec<f64>> = items.iter().map(Value::as_f64).collect();
    let texts: Option<Vec<&str>> = items.iter().map(Value::as_str).collect();
    let (up, down) = match (numbers, texts) {
        (Some(n), _) => (
            n.windows(2).all(|w| w[0] <= w[1]),
            n.windows(2).all(|w| w[0] >= w[1]),
        ),
        (_, Some(t)) => (
            t.windows(2).all(|w| w[0] <= w[1]),
            t.windows(2).all(|w| w[0] >= w[1]),
        ),
        _ => return "",
    };
    match (up, down) {
        (true, _) => "<",
        (_, true) => ">",
        _ => "~",
    }
}

/// A line without its source, numbers and key order made canonical: two lines with the same
/// identity record the same call with the same outcome.
fn identity(case: &Value, language: crate::lang::Lang) -> String {
    let mut c = case.clone();
    if let Some(map) = c.as_object_mut() {
        map.remove(crate::recording::FROM);
        map.remove("module");
    }
    crate::fuzz::norm_for_language(&c, language).to_string()
}

/// The function, the shapes of its arguments and what it did: everything but the values of the
/// arguments. `None` for a class scenario, which is a sequence and never merged.
fn signature(case: &Value, language: crate::lang::Lang) -> Option<String> {
    let name = case["fn"].as_str()?;
    let mut outcome = case.clone();
    if let Some(map) = outcome.as_object_mut() {
        for key in ["fn", "args", "kwargs", "module", crate::recording::FROM] {
            map.remove(key);
        }
    }
    let kwargs: Vec<String> = case["kwargs"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| format!("{k}={}", shape(v)))
        .collect();
    let args: Vec<String> = case["args"]
        .as_array()
        .into_iter()
        .flatten()
        .map(shape)
        .collect();
    Some(format!(
        "{name}\0{}\0{}\0{}",
        args.join(","),
        kwargs.join(","),
        crate::fuzz::norm_for_language(&outcome, language)
    ))
}

/// The lines of a recording to drop: exact duplicates of an earlier line (any source), and
/// generated cases whose argument shapes and outcome a kept line already has. Cases from tests,
/// inputs files, fuzz finds and journals stay, and so does any case a `known-diffs.jsonl` or
/// `known-failures.txt` entry names. Returns the dropped lines and the number of recorded lines.
fn plan(
    text: &str,
    kept: bool,
    known: &[Value],
    language: crate::lang::Lang,
    listed: &[crate::known_failures::Entry],
) -> Result<(Vec<Dropped>, usize)> {
    let named: std::collections::HashSet<String> = known
        .iter()
        .filter(|e| e.get("args").is_some())
        .map(|e| crate::fuzz::key_for_language(&e["fn"], &e["args"], language))
        .collect();
    let lines = parse_plan_lines(text)?;
    let listed_ids = listed_case_ids(&lines, listed);
    let mut dropped = Vec::new();
    let stays = drop_exact_duplicates(&lines, &listed_ids, kept, language, &mut dropped);
    drop_shape_duplicates(
        &lines,
        &stays,
        &listed_ids,
        &named,
        kept,
        language,
        &mut dropped,
    );
    dropped.sort_by_key(|d| d.line);
    Ok((dropped, lines.len()))
}

fn parse_plan_lines(text: &str) -> Result<Vec<(usize, Value)>> {
    let mut lines = Vec::new();
    let all: Vec<&str> = crate::lang::without_bom(text).lines().collect();
    for (i, line) in all.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let case = match parse_deep(line) {
            Ok(case) => case,
            Err(_) if i + 1 == all.len() => {
                bail!(
                    "the last line of {CASES} does not parse: a recording may be running; try again when it is done"
                )
            }
            Err(e) => return Err(e).with_context(|| format!("{CASES} line {}", i + 1)),
        };
        lines.push((i + 1, case));
    }
    Ok(lines)
}

fn listed_case_ids(
    lines: &[(usize, Value)],
    listed: &[crate::known_failures::Entry],
) -> Vec<Option<usize>> {
    if listed.is_empty() {
        return vec![None; lines.len()];
    }
    let mut index: std::collections::HashMap<&str, std::collections::HashMap<_, usize>> =
        std::collections::HashMap::new();
    for (i, entry) in listed.iter().enumerate() {
        index
            .entry(entry.name.as_str())
            .or_default()
            .entry(entry.case.clone())
            .or_insert(i);
    }
    lines
        .iter()
        .map(|(_, case)| {
            let (name, raw) = crate::fuzz::case_mismatch_input(case);
            let cases = index.get(name.as_str()?)?;
            let hash = crate::mismatch::hash(raw.as_ref());
            cases.get(&hash).copied()
        })
        .collect()
}

fn drop_exact_duplicates(
    lines: &[(usize, Value)],
    listed_ids: &[Option<usize>],
    kept: bool,
    language: crate::lang::Lang,
    dropped: &mut Vec<Dropped>,
) -> Vec<bool> {
    let mut exact: BTreeMap<(String, Option<usize>), usize> = BTreeMap::new();
    let mut stays = vec![true; lines.len()];
    for (n, (_, case)) in lines.iter().enumerate() {
        let id = (identity(case, language), listed_ids[n]);
        let Some(&first) = exact.get(&id) else {
            exact.insert(id, n);
            continue;
        };
        let (gone, stay) =
            if is_generated_case(&lines[first].1, kept) && !is_generated_case(case, kept) {
                exact.insert(id, n);
                (first, n)
            } else {
                (n, first)
            };
        stays[gone] = false;
        dropped.push(Dropped {
            line: lines[gone].0,
            function: case_display_name(&lines[gone].1),
            reason: "exact duplicate".into(),
            same_as: lines[stay].0,
            source: crate::recording::source_kind(lines[gone].1.get(crate::recording::FROM), kept),
        });
    }
    stays
}

fn seed_kept_shapes(
    lines: &[(usize, Value)],
    stays: &[bool],
    kept: bool,
    language: crate::lang::Lang,
) -> BTreeMap<String, usize> {
    let mut shapes = BTreeMap::new();
    for (n, (line, case)) in lines.iter().enumerate() {
        if stays[n]
            && !is_generated_case(case, kept)
            && let Some(sig) = signature(case, language)
        {
            shapes.entry(sig).or_insert(*line);
        }
    }
    shapes
}

fn drop_shape_duplicates(
    lines: &[(usize, Value)],
    stays: &[bool],
    listed_ids: &[Option<usize>],
    named: &std::collections::HashSet<String>,
    kept: bool,
    language: crate::lang::Lang,
    dropped: &mut Vec<Dropped>,
) {
    let mut shapes = seed_kept_shapes(lines, stays, kept, language);
    for (n, (line, case)) in lines.iter().enumerate() {
        if !stays[n] || !is_generated_case(case, kept) {
            continue;
        }
        let Some(sig) = signature(case, language) else {
            continue;
        };
        let Some(&first) = shapes.get(&sig) else {
            shapes.insert(sig, *line);
            continue;
        };
        if !is_protected_case(case, listed_ids[n], named, language) {
            dropped.push(Dropped {
                line: *line,
                function: case_display_name(case),
                reason: "same shape and outcome".into(),
                same_as: first,
                source: crate::recording::source_kind(case.get(crate::recording::FROM), kept),
            });
        }
    }
}

fn is_generated_case(case: &Value, kept: bool) -> bool {
    crate::recording::source_kind(case.get(crate::recording::FROM), kept) == "generated"
}

fn is_protected_case(
    case: &Value,
    listed_id: Option<usize>,
    named: &std::collections::HashSet<String>,
    language: crate::lang::Lang,
) -> bool {
    listed_id.is_some()
        || crate::fuzz::case_keys_for_language(case, language)
            .iter()
            .any(|k| named.contains(k))
}

fn case_display_name(case: &Value) -> String {
    case["fn"]
        .as_str()
        .or_else(|| case["class"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// `cases --minimize`: what dropping the cases that add nothing new would remove from the
/// recording, and with `write`, the recording without them. Preserve each retained case's bytes,
/// the separators between cases and whether the file ends in a newline. Update the saved hash.
pub fn minimize(crate_dir: &Path, write: bool) -> Result<Minimized> {
    let path = crate_dir.join(CASES);
    if !path.exists() {
        bail!(
            "no {CASES} in {} (run `rust-anything record` first)",
            crate_dir.display()
        );
    }
    let _lock = if write {
        Some(crate::fuzz::RecordingLock::take_recovered(
            &std::path::absolute(crate_dir)?,
        )?)
    } else {
        None
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let kept = crate::recording::sources_kept(crate_dir);
    let language = if crate_dir.join(crate::bridge::MANIFEST).is_file() {
        crate::bridge::Manifest::load(crate_dir)?.language
    } else {
        crate::lang::Lang::Ts
    };
    // A file that does not parse names no case, so treating it as empty would drop the cases it
    // lists: refuse it first, as every other reader of `known-diffs.jsonl` does.
    let known = crate::recording::known_diffs(crate_dir)?;
    let listed = crate::known_failures::read(crate_dir)?;
    let (dropped, cases) = plan(&text, kept, &known, language, &listed)?;
    let written = write_minimized(crate_dir, &path, &text, &dropped, cases, write)?;
    Ok(Minimized {
        schema: crate::state::schema("minimize"),
        file: path.display().to_string(),
        cases,
        kept: cases - dropped.len(),
        dropped,
        written,
        sources_known: kept,
    })
}

fn write_minimized(
    crate_dir: &Path,
    path: &Path,
    text: &str,
    dropped: &[Dropped],
    cases: usize,
    write: bool,
) -> Result<bool> {
    let written = write && !dropped.is_empty();
    if written {
        // Before the recording is replaced: a `recorded-from.json` that cannot take the note
        // would otherwise be refused after `cases.jsonl` had already changed.
        crate::recording::check_rehashable(crate_dir)?;
        let gone: std::collections::HashSet<usize> = dropped.iter().map(|d| d.line).collect();
        let mut out = String::with_capacity(text.len());
        // The BOM belongs to the file even when the first case is dropped.
        if text.starts_with('\u{feff}') {
            out.push('\u{feff}');
        }
        for (i, line) in crate::lang::without_bom(text)
            .split_inclusive('\n')
            .enumerate()
        {
            if !line.trim().is_empty() && !gone.contains(&(i + 1)) {
                out.push_str(line);
            }
        }
        // If the last case was dropped, its preceding separator is now at EOF.
        if !text.ends_with('\n') && out.ends_with('\n') {
            out.pop();
            if out.ends_with('\r') {
                out.pop();
            }
        }
        let tmp = crate_dir.join(format!(".{CASES}.minimize.{}.tmp", std::process::id()));
        std::fs::write(&tmp, out).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
        crate::recording::rehash_cases(
            crate_dir,
            text,
            serde_json::json!({ "dropped": dropped.len(), "from": cases }),
        )?;
    }
    Ok(written)
}

/// The report of `cases --minimize`, largest functions first, with the line each dropped one
/// duplicates.
pub fn minimize_text(m: &Minimized) -> String {
    let mut out = format!(
        "{}: {} of {} {} add nothing new\n",
        m.file,
        m.dropped.len(),
        m.cases,
        if m.cases == 1 { "case" } else { "cases" }
    );
    if !m.sources_known {
        out.push_str(
            "This recording does not say where its cases came from (recorded before sources were \
             kept): only exact duplicates are dropped. Record again to drop generated cases that \
             repeat a shape and outcome.\n",
        );
    }
    let mut by_fn: BTreeMap<&str, Vec<&Dropped>> = BTreeMap::new();
    for d in &m.dropped {
        by_fn.entry(&d.function).or_default().push(d);
    }
    let mut groups: Vec<_> = by_fn.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    for (function, list) in groups {
        let _ = writeln!(out, "\n{function}: {} dropped", list.len());
        for d in list.iter().take(20) {
            let _ = writeln!(
                out,
                "  line {}: {}, {} (same as line {})",
                d.line, d.source, d.reason, d.same_as
            );
        }
        if list.len() > 20 {
            let _ = writeln!(out, "  ... and {} more", list.len() - 20);
        }
    }
    if m.written {
        let noun = if m.kept == 1 { "case" } else { "cases" };
        let _ = writeln!(
            out,
            "\nWrote {CASES}: {} {noun} left. If the original keeps state between calls, record \
             again instead: the cases left were recorded after the dropped ones ran.",
            m.kept
        );
    } else if !m.dropped.is_empty() {
        out.push_str("\nNothing written: run again with --write to drop them.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cases() -> Vec<Value> {
        let mut cases = vec![
            json!({"fn": "parse", "args": ["1"], "ok": 1}),
            json!({"fn": "parse", "args": [{"$utf16": [55357]}], "ok": {"$num": "NaN"}}),
            json!({"fn": "parse", "args": [null], "error": "bad input", "error_type": "TypeError"}),
            json!({"fn": "parse", "args": [["a", 2]], "error": "bad input", "error_type": "TypeError"}),
            json!({"fn": "parse", "args": ["x"], "error": "Invalid regular expression: /x(/", "error_type": "SyntaxError"}),
            json!({"fn": "chunk", "args": [[1, 2.5, "a"], 2], "ok": [[1, 2.5], ["a"]]}),
            json!({"class": "Cache", "ctor": [3], "calls": [{"method": "get", "args": ["k"]}, {"method": "set", "args": ["k", {"$bigint": "1"}]}], "results": [{"ok": null}, {"error": "full"}]}),
        ];
        for _ in 0..3 {
            cases.push(json!({"fn": "chunk", "args": [[], 0], "error": "ValueError: size must be positive"}));
        }
        cases
    }

    #[test]
    fn almost_only_errors_means_at_most_one_return_in_twenty() {
        for (cases, threw, said) in [(5, 4, false), (5, 5, true), (19, 18, false), (20, 19, true)] {
            let one = Summary {
                name: "f".into(),
                cases,
                threw,
                top_errors: Vec::new(),
                sources: BTreeMap::new(),
            };
            assert_eq!(
                !almost_only_errors(&[one]).is_empty(),
                said,
                "{threw}/{cases}"
            );
        }
    }

    #[test]
    fn summaries_count_cases_throws_and_the_most_frequent_errors() {
        let s = summaries(&cases());
        let names: Vec<&str> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Cache", "chunk", "parse"]);
        assert_eq!((s[0].cases, s[0].threw), (1, 1));
        assert_eq!(s[0].top_errors[0].error, "full");
        assert_eq!((s[1].cases, s[1].threw), (4, 3));
        assert_eq!(
            s[1].top_errors[0].error,
            "ValueError: size must be positive"
        );
        assert_eq!((s[2].cases, s[2].threw), (5, 3));
        assert_eq!(
            s[2].top_errors,
            [
                ErrorCount {
                    error: "TypeError: bad input".into(),
                    cases: 2
                },
                ErrorCount {
                    error: "SyntaxError: Invalid regular expression: /x(/".into(),
                    cases: 1
                },
            ]
        );
        let lines = summary_lines(&s);
        assert!(
            lines.contains(&"  parse: 5 cases, 3 threw (60%)".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"    2 x TypeError: bad input".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_function_that_throws_on_more_than_a_third_of_its_cases_is_warned_about() {
        let mut s = summaries(&cases());
        let warnings = throw_warnings(&s);
        assert_eq!(
            warnings.len(),
            1,
            "chunk has 4 cases, too few: {warnings:?}"
        );
        assert!(
            warnings[0].starts_with(
                "`parse` threw on 3 of its 5 recorded cases (60%), most often `TypeError: bad input`"
            ),
            "{warnings:?}"
        );
        s[2].threw = 1;
        s[2].cases = 3;
        assert!(throw_warnings(&s).is_empty());
        let third = Summary {
            name: "f".into(),
            cases: 6,
            threw: 2,
            top_errors: Vec::new(),
            sources: BTreeMap::new(),
        };
        assert!(throw_warnings(std::slice::from_ref(&third)).is_empty());
        let over = Summary { threw: 3, ..third };
        assert_eq!(throw_warnings(&[over]).len(), 1);
    }

    #[test]
    fn a_line_with_a_field_no_recorder_writes_is_refused_with_its_line() {
        let dir = std::env::temp_dir().join(format!("ra-cases-unknown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(CASES),
            "{\"fn\":\"f\",\"args\":[],\"ok\":1,\"from\":{\"source\":\"tests\"}}\n{\"fn\":\"f\",\"args\":[],\"eror\":\"e\"}\n",
        )
        .unwrap();
        let err = format!("{:#}", read(&dir).unwrap_err());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            err.starts_with("cases.jsonl line 2: unknown field `eror`"),
            "{err}"
        );
    }

    #[test]
    fn a_long_or_multiline_error_is_cut() {
        let long = "x".repeat(300);
        let s = summaries(&[json!({"fn": "f", "args": [], "error": long})]);
        assert_eq!(s[0].top_errors[0].error.chars().count(), MESSAGE_CHARS + 3);
        let s = summaries(&[json!({"fn": "f", "args": [], "error": "first\nsecond"})]);
        assert_eq!(s[0].top_errors[0].error, "first...");
    }

    #[test]
    fn stats_distinguish_escaped_object_keys_from_nested_markers() {
        let cases =
            [json!({"fn": "f", "args": [{"$object": {"$set": {"$bigint": "123"}}}], "ok": null})];
        let summaries = summaries(&cases);
        let stats = stats(&cases, &summaries);
        assert_eq!(stats[0].markers["$object"].args, 1);
        assert_eq!(stats[0].markers["$bigint"].args, 1);
        assert!(!stats[0].markers.contains_key("$set"));
    }

    #[test]
    fn stats_count_throwing_methods_but_not_calls_skipped_by_the_constructor() {
        let cases = [
            json!({
                "class": "Cache", "ctor": [-1],
                "calls": [{"method": "get", "args": ["key"]}],
                "results": [{"error": "negative capacity"}]
            }),
            // Direct callers of stats can supply a panic even though the
            // recording reader rejects it as a class step.
            json!({
                "class": "Cache", "ctor": [0],
                "calls": [{"method": "get", "args": ["key"]}],
                "results": [{"panic": "boom"}]
            }),
            json!({
                "class": "Cache", "ctor": [1],
                "calls": [{"method": "get", "args": ["key"]}],
                "results": [{"ok": null}, {"error": "missing key"}]
            }),
        ];
        let counts = stats(&cases, &summaries(&cases));
        assert_eq!(counts[0].methods, BTreeMap::from([("get".into(), 1)]));
        assert_eq!(counts[0].errors["error"], 3);
        assert_eq!(counts[0].threw, 3);
    }

    #[test]
    fn stats_count_argument_kinds_items_results_errors_and_markers() {
        let stats = stats(&cases(), &summaries(&cases()));
        let parse = stats.iter().find(|s| s.name == "parse").unwrap();
        assert_eq!(
            parse.args[0],
            BTreeMap::from([
                ("string".into(), 2),
                ("$utf16".into(), 1),
                ("null".into(), 1),
                ("array".into(), 1),
            ])
        );
        assert_eq!(
            parse.items[0],
            BTreeMap::from([("string".into(), 1), ("integer".into(), 1)])
        );
        assert_eq!(
            parse.results,
            BTreeMap::from([("integer".into(), 1), ("$num".into(), 1)])
        );
        assert_eq!(
            parse.errors,
            BTreeMap::from([("TypeError".into(), 2), ("SyntaxError".into(), 1)])
        );
        assert_eq!(
            parse.markers,
            BTreeMap::from([
                (
                    "$utf16".into(),
                    Placed {
                        args: 1,
                        results: 0
                    }
                ),
                (
                    "$num".into(),
                    Placed {
                        args: 0,
                        results: 1
                    }
                ),
            ])
        );
        let chunk = stats.iter().find(|s| s.name == "chunk").unwrap();
        assert_eq!(
            chunk.items[0],
            BTreeMap::from([
                ("integer".into(), 1),
                ("float".into(), 1),
                ("string".into(), 1)
            ])
        );
        assert_eq!(chunk.errors, BTreeMap::from([("error".into(), 3)]));
        let cache = stats.iter().find(|s| s.name == "Cache").unwrap();
        assert_eq!(cache.kind, "class");
        assert_eq!(
            cache.methods,
            BTreeMap::from([("get".into(), 1), ("set".into(), 1)])
        );
        assert_eq!(
            cache.markers["$bigint"],
            Placed {
                args: 1,
                results: 0
            }
        );
        assert_eq!(cache.results, BTreeMap::from([("null".into(), 1)]));
        let lines = stats_lines(&stats);
        // One recorded case reads "1 case", as `summary_lines` writes it (#2232).
        assert!(
            lines.contains(&"Cache (class): 1 case, 1 threw (100%)".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"  args[0]: string 2, $utf16 1, array 1, null 1".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(
                &"  markers: $num 0 in args, 1 in results; $utf16 1 in args, 0 in results"
                    .to_string()
            ),
            "{lines:?}"
        );
    }

    fn dropped_lines(text: &str, kept: bool, known: &[Value]) -> Vec<(usize, &'static str, usize)> {
        plan(text, kept, known, crate::lang::Lang::Ts, &[])
            .unwrap()
            .0
            .into_iter()
            .map(|d| {
                let reason = if d.reason == "exact duplicate" {
                    "exact"
                } else {
                    "shape"
                };
                (d.line, reason, d.same_as)
            })
            .collect()
    }

    const RECORDING: &str = concat!(
        r#"{"fn":"f","args":[0,2],"ok":0}"#,
        "\n",
        r#"{"fn":"f","args":[0,5],"ok":0}"#,
        "\n",
        r#"{"fn":"f","args":[2,0],"ok":0}"#,
        "\n",
        r#"{"fn":"f","args":[0,9],"ok":0,"from":{"source":"tests","line":3}}"#,
        "\n",
        r#"{"fn":"f","args":[0,9],"ok":0,"from":{"source":"inputs","line":1}}"#,
        "\n",
        r#"{"fn":"f","args":[0,4],"ok":0,"from":{"source":"tests","line":8}}"#,
        "\n",
        r#"{"fn":"f","args":[0,3000000000],"ok":0}"#,
        "\n",
        r#"{"fn":"f","args":[0,7],"error":"boom"}"#,
        "\n",
        r#"{"fn":"f","args":[0,2],"ok":0}"#,
        "\n",
    );

    #[test]
    fn minimizing_preserves_listed_known_failures() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-minimize-known-failures-{}-{nanos}",
            std::process::id()
        ));
        let cases_path = dir.join(CASES);
        let known_path = dir.join(crate::known_failures::FILE);
        for path in [&cases_path, &known_path] {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
        }
        let cases = concat!(
            r#"{"fn":"f","args":[2],"ok":0,"from":{"source":"generated"}}"#,
            "\n",
            r#"{"fn":"f","args":[4],"ok":0,"from":{"source":"generated"}}"#,
            "\n",
            r#"{"fn":"f","args":[6],"ok":0,"from":{"source":"generated"}}"#,
            "\n",
        );
        std::fs::write(&cases_path, cases).unwrap();
        let known = crate::known_failures::listing(&[serde_json::json!({"fn":"f","args":[4]})]).0;
        std::fs::write(&known_path, known).unwrap();
        let result = minimize(&dir, false);
        let _ = std::fs::remove_dir_all(&dir);
        let plan = result.unwrap();
        assert!(!plan.dropped.iter().any(|case| case.line == 2));
        assert!(plan.dropped.iter().any(|case| case.line == 3));
    }

    #[test]
    fn a_known_diffs_file_that_does_not_parse_stops_the_minimizing() {
        let dir = std::env::temp_dir().join(format!(
            "ra-cases-minimize-known-diffs-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cases = concat!(
            r#"{"fn":"f","args":[2],"ok":0,"from":{"source":"generated"}}"#,
            "\n",
            r#"{"fn":"f","args":[4],"ok":0,"from":{"source":"generated"}}"#,
            "\n",
        );
        std::fs::write(dir.join(CASES), cases).unwrap();
        // No `reason`: `known_diffs` refuses the entry, so it cannot say which cases stay.
        std::fs::write(
            dir.join(crate::recording::KNOWN_DIFFS),
            r#"{"fn":"f","args":[4],"actual":0}"#,
        )
        .unwrap();
        let err = minimize(&dir, true).unwrap_err();
        let after = std::fs::read_to_string(dir.join(CASES)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.to_string().contains("`reason`"), "{err}");
        assert_eq!(after, cases, "the recording was left as it was");
    }

    #[test]
    fn minimizing_drops_generated_repeats_and_exact_duplicates_only() {
        assert_eq!(
            dropped_lines(RECORDING, true, &[]),
            vec![
                (1, "shape", 4),
                (2, "shape", 4),
                (5, "exact", 4),
                (9, "exact", 1)
            ]
        );
    }

    #[test]
    fn identity_preserves_python_numbers_and_keeps_input_cases() {
        let integer = serde_json::json!({ "fn": "is_odd", "args": [3], "ok": true });
        let float = serde_json::json!({ "fn": "is_odd", "args": [3.0], "ok": true });
        let first_large = serde_json::json!({
            "fn": "is_odd",
            "args": [36_028_797_018_963_969_u64],
            "ok": true
        });
        let second_large = serde_json::json!({
            "fn": "is_odd",
            "args": [36_028_797_018_963_971_u64],
            "ok": true
        });
        assert_ne!(
            identity(&integer, crate::lang::Lang::Python),
            identity(&float, crate::lang::Lang::Python)
        );
        assert_ne!(
            identity(&first_large, crate::lang::Lang::Python),
            identity(&second_large, crate::lang::Lang::Python)
        );
        let python_cases = concat!(
            r#"{"fn":"is_odd","args":[3],"ok":true}"#,
            "\n",
            r#"{"fn":"is_odd","args":[3.0],"ok":true}"#,
            "\n",
            r#"{"fn":"is_odd","args":[36028797018963969],"ok":true}"#,
            "\n",
            r#"{"fn":"is_odd","args":[36028797018963971],"ok":true}"#,
            "\n",
        );
        assert!(
            plan(python_cases, false, &[], crate::lang::Lang::Python, &[])
                .unwrap()
                .0
                .is_empty()
        );
        let ts_cases = concat!(
            r#"{"fn":"f","args":[3],"ok":true}"#,
            "\n",
            r#"{"fn":"f","args":[3.0],"ok":true}"#,
            "\n",
        );
        assert_eq!(
            plan(ts_cases, false, &[], crate::lang::Lang::Ts, &[])
                .unwrap()
                .0
                .iter()
                .map(|d| (d.line, d.same_as))
                .collect::<Vec<_>>(),
            vec![(2, 1)]
        );

        let inputs = concat!(
            r#"{ "fn":"f","args":[3],"ok":true,"from":{"source":"inputs","line":1} }"#,
            "\n",
            r#"{ "fn":"f","args":[3],"ok":true,"from":{"source":"inputs","line":2} }"#,
            "\n",
        );
        assert_eq!(
            plan(inputs, true, &[], crate::lang::Lang::Python, &[])
                .unwrap()
                .0
                .iter()
                .map(|d| (d.line, d.same_as))
                .collect::<Vec<_>>(),
            vec![(2, 1)]
        );
    }

    #[test]
    fn without_sources_only_exact_duplicates_go_and_known_diffs_stay() {
        assert_eq!(
            dropped_lines(RECORDING, false, &[]),
            vec![(5, "exact", 4), (9, "exact", 1)]
        );
        let known = [serde_json::json!({ "fn": "f", "args": [0, 5], "actual": { "ok": 1 } })];
        assert_eq!(
            dropped_lines(RECORDING, true, &known),
            vec![(1, "shape", 4), (5, "exact", 4), (9, "exact", 1)]
        );
    }

    #[test]
    fn shapes_keep_order_size_and_text_kind_apart() {
        let s = |v: Value| shape(&v);
        assert_ne!(
            s(serde_json::json!([1, 2, 3])),
            s(serde_json::json!([3, 1, 2]))
        );
        assert_ne!(
            s(serde_json::json!(5)),
            s(serde_json::json!(9_007_199_254_740_993_u64))
        );
        assert_ne!(s(serde_json::json!(5)), s(serde_json::json!(-5)));
        assert_ne!(s(serde_json::json!(1.0)), s(serde_json::json!(1.5)));
        assert_ne!(s(serde_json::json!("ab")), s(serde_json::json!("é")));
        assert_ne!(s(serde_json::json!("ab")), s(serde_json::json!(" ab")));
        assert_ne!(s(serde_json::json!("")), s(serde_json::json!(" ")));
        assert_eq!(s(serde_json::json!("ab")), s(serde_json::json!("cd")));
        assert_eq!(
            s(serde_json::json!({ "$num": "NaN" })),
            "$num:NaN".to_string()
        );
        assert_ne!(
            s(serde_json::json!({ "a": 1 })),
            s(serde_json::json!({ "b": 1 }))
        );
    }

    #[test]
    fn of_two_exact_duplicates_the_one_from_a_test_stays() {
        let text = concat!(
            r#"{"fn":"f","args":[1],"ok":1}"#,
            "\n",
            r#"{"fn":"f","args":[1],"ok":1,"from":{"source":"tests","line":2}}"#,
            "\n",
            r#"{"fn":"f","args":[1],"ok":1}"#,
            "\n",
        );
        assert_eq!(
            dropped_lines(text, true, &[]),
            vec![(1, "exact", 2), (3, "exact", 2)]
        );
    }

    #[test]
    fn a_class_scenario_is_never_merged_by_shape() {
        let text = concat!(
            r#"{"class":"C","ctor":[1],"calls":[],"results":[{"ok":true}]}"#,
            "\n",
            r#"{"class":"C","ctor":[2],"calls":[],"results":[{"ok":true}]}"#,
            "\n",
        );
        assert!(dropped_lines(text, true, &[]).is_empty());
    }

    #[test]
    fn a_torn_last_line_stops_the_minimizing() {
        let err = plan(
            "{\"fn\":\"f\",\"args\":[],\"ok\":1}\n{\"fn\":\"f\"",
            true,
            &[],
            crate::lang::Lang::Ts,
            &[],
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("recording may be running"),
            "{err}"
        );
    }

    #[test]
    fn minimize_refuses_a_recorded_from_that_cannot_take_the_note_before_it_writes() {
        let dir =
            std::env::temp_dir().join(format!("ra-cases-minimize-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CASES), RECORDING).unwrap();
        std::fs::write(
            dir.join(crate::bridge::MANIFEST),
            serde_json::json!({
                "schema": crate::bridge::SCHEMA,
                "root": ".",
                "unit": "python",
                "language": "python",
                "kind": "pyo3",
                "crate_name": "a_rs",
                "exports": []
            })
            .to_string(),
        )
        .unwrap();
        for body in ["[]", "3"] {
            std::fs::write(dir.join(crate::recording::RECORDED_FROM), body).unwrap();
            let err = minimize(&dir, true).unwrap_err();
            let after = std::fs::read_to_string(dir.join(CASES)).unwrap();
            assert!(err.to_string().contains("not a JSON object"), "{err}");
            assert_eq!(after, RECORDING, "{body}: cases.jsonl was left as it was");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn minimize_writes_only_when_asked_and_keeps_the_recording_trusted() {
        let dir = std::env::temp_dir().join(format!("ra-cases-minimize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CASES), RECORDING).unwrap();
        std::fs::write(
            dir.join(crate::bridge::MANIFEST),
            serde_json::json!({
                "schema": crate::bridge::SCHEMA,
                "root": ".",
                "unit": "python",
                "language": "python",
                "kind": "pyo3",
                "crate_name": "a_rs",
                "exports": []
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(crate::recording::RECORDED_FROM),
            serde_json::json!({
                "sources": true,
                "cases": 9,
                "cases_hash": crate::recording::cases_hash(RECORDING, 9),
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(crate::recording::cases_tampered(&dir), None);
        let dry = minimize(&dir, false).unwrap();
        let untouched = std::fs::read_to_string(dir.join(CASES)).unwrap();
        let wrote = minimize(&dir, true).unwrap();
        let after = std::fs::read_to_string(dir.join(CASES)).unwrap();
        let tampered = crate::recording::cases_tampered(&dir);
        let again = minimize(&dir, false).unwrap();
        let cases = read(&dir).unwrap();
        let mut summaries = summaries(&cases);
        count_sources(&mut summaries, &cases, crate::recording::sources_kept(&dir));
        let stats = stats(&cases, &summaries);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((dry.cases, dry.kept, dry.written), (9, 5, false));
        assert_eq!(untouched, RECORDING);
        assert!(wrote.written);
        assert_eq!(after.lines().count(), 5);
        assert!(after.contains(r#"{"fn":"f","args":[0,3000000000],"ok":0}"#));
        assert_eq!(tampered, None);
        assert!(again.dropped.is_empty());
        let text = minimize_text(&dry);
        assert!(text.contains("4 of 9 cases add nothing new"), "{text}");
        assert!(
            text.contains("line 1: generated, same shape and outcome (same as line 4)"),
            "{text}"
        );
        assert!(text.contains("run again with --write"), "{text}");
        assert_eq!(
            summaries[0].sources,
            BTreeMap::from([("generated".into(), 3), ("tests".into(), 2)])
        );
        assert!(summary_lines(&summaries).contains(&"    from: generated 3, tests 2".to_string()));
        assert!(stats_lines(&stats).contains(&"  from: generated 3, tests 2".to_string()));
    }

    #[test]
    fn read_distinguishes_unbridged_folder_from_unrecorded_crate() {
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-cases-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let crate_dir = dir.join("rust").join("calc-rs");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(crate_dir.join(crate::bridge::MANIFEST), "{}\n").unwrap();

        let root_err = read(&dir).unwrap_err().to_string();
        assert!(
            root_err.contains("no rust-anything.json in") && root_err.contains("rust/calc-rs"),
            "root_err: {root_err}"
        );

        let crate_err = read(&crate_dir).unwrap_err().to_string();
        assert_eq!(
            crate_err,
            format!(
                "no {CASES} in {} (run `rust-anything record` first)",
                crate_dir.display()
            )
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn minimize_text_singularizes_one_case_left() {
        let single_left = Minimized {
            schema: "1".into(),
            file: CASES.to_string(),
            cases: 2,
            kept: 1,
            dropped: vec![Dropped {
                line: 2,
                function: "f".into(),
                source: "generated".into(),
                reason: "exact duplicate".into(),
                same_as: 1,
            }],
            sources_known: true,
            written: true,
        };
        let text = minimize_text(&single_left);
        assert!(text.contains("Wrote cases.jsonl: 1 case left."), "{text}");
    }

    #[test]
    fn read_strips_utf8_bom() {
        let dir = std::env::temp_dir().join(format!("ra-cases-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(CASES),
            "\u{feff}{\"fn\":\"f\",\"args\":[1],\"ok\":2}\n",
        )
        .unwrap();
        let cases = read(&dir).unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0]["fn"], "f");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
