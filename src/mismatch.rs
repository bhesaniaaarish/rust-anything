//! Where a mismatch starts, which mismatches are the same difference, and mismatches without
//! their values.
//!
//! `locate_value` finds the first place a unit's expected and actual results part (the channel,
//! the JSON path, the kind of difference and, for text, the character); `group_mismatches` and
//! `replay_groups` count the cases that differ the same way under a short stable id; the
//! `redact_*` functions replace arguments and outputs with types, lengths and hashes.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::{Failure, ReplayOutcome};
use crate::harness::DiffOutcome;

/// Characters of context kept on each side of the first difference.
const CONTEXT: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct At {
    /// `return`, `throw`, `return vs throw`, `engine limit`, `call N`, or a replay field
    /// (`status`, `body`, ...).
    pub channel: String,
    /// JSON path of the first difference, `$` for the whole value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `value`, `type`, `missing key`, `extra key`, `length`, `text`, `lines added`,
    /// `lines missing`, `trailing newline`, `binary`, `no response`, `marker not revived`,
    /// `object read as a marker`, what ran out at an `engine limit` (`stack overflow`,
    /// `out of memory`, `string too long`), or `<expected>→<actual>` for a status.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Offset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_len: Option<usize>,
    /// A few characters around the difference on each side, the differing one in `⟨⟩`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// The likely cause, when the values show one: `float rounding`, `int vs float`, `number as
    /// text`, `null vs undefined`, `undefined vs missing`, `whitespace`, `letter case`, `unicode`,
    /// `error class` or `error message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offset {
    pub char: usize,
    pub byte: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub expected: String,
    pub actual: String,
}

impl At {
    pub fn new(kind: &str) -> At {
        At {
            kind: kind.to_string(),
            ..At::default()
        }
    }

    /// `return $.rest (value)`: where and what kind, and the likely cause when there is one.
    pub fn label(&self) -> String {
        let mut out = self.channel.clone();
        if let Some(path) = &self.path {
            out += &format!(" {path}");
        }
        format!("{out} ({})", kind_text(&self.kind, self.cause.as_deref()))
    }

    /// `at return $.rest, char 3: expected "…ab⟨c⟩…", got "…ab⟨d⟩…"`, or the label and the
    /// shape when there is no context.
    pub fn describe(&self) -> String {
        let place = match &self.path {
            Some(path) => format!("{} {path}", self.channel),
            None => self.channel.clone(),
        };
        match (&self.context, &self.offset) {
            (Some(c), Some(o)) => format!(
                "at {place}{}, char {}: expected {:?}, got {:?}",
                self.line
                    .zip(self.column)
                    .filter(|(l, _)| *l > 1 || self.path.is_none())
                    .map(|(l, c)| format!(", line {l}, column {c}"))
                    .unwrap_or_default(),
                o.char,
                c.expected,
                c.actual
            ),
            (Some(c), None) => format!(
                "at {place} ({}): expected {}, got {}",
                self.kind, c.expected, c.actual
            ),
            _ => format!("at {}", self.shape()),
        }
    }

    /// Where and what kind, with line, column, types and lengths: no values.
    pub fn shape(&self) -> String {
        let mut out = self.label();
        if let Some(line) = self.line {
            out += &format!(", line {line}");
        }
        if let Some(column) = self.column {
            out += &format!(", column {column}");
        }
        if let Some(o) = &self.offset {
            out += &format!(", char {}", o.char);
        }
        if let (Some(e), Some(a)) = (&self.expected_type, &self.actual_type)
            && e != a
        {
            out += &format!(", expected {e}, got {a}");
        }
        if let (Some(e), Some(a)) = (self.expected_len, self.actual_len) {
            out += &format!(", length {e} expected, {a} got");
        }
        out
    }
}

/// `value` or `value, float rounding`.
fn kind_text(kind: &str, cause: Option<&str>) -> String {
    match cause {
        Some(cause) => format!("{kind}, {cause}"),
        None => kind.to_string(),
    }
}

fn is_undefined(v: &Value) -> bool {
    v.as_object()
        .is_some_and(|o| o.len() == 1 && o.contains_key("$undefined"))
}

/// Why two strings that differ might: only in whitespace, only in letter case, or at a character
/// outside ASCII.
fn string_cause(expected: &str, actual: &str) -> Option<&'static str> {
    if expected.split_whitespace().eq(actual.split_whitespace()) {
        return Some("whitespace");
    }
    if expected.to_lowercase() == actual.to_lowercase() {
        return Some("letter case");
    }
    let (char, _) = first_difference(expected, actual);
    let differs_outside_ascii = [expected, actual]
        .iter()
        .any(|text| text.chars().nth(char).is_some_and(|c| !c.is_ascii()));
    differs_outside_ascii.then_some("unicode")
}

/// A number written as a wire marker: `{"$float": "21.0"}`, `{"$int": "..."}` past 2^53, and
/// `{"$num": "NaN"}` for NaN, the infinities and -0, which JSON cannot hold. A `$num` is a float.
fn number_marker(value: &Value) -> Option<(&'static str, f64)> {
    let map = value.as_object().filter(|m| m.len() == 1)?;
    let (key, text) = map.iter().next()?;
    let kind = match key.as_str() {
        "$float" | "$num" => "float",
        "$int" => "int",
        _ => return None,
    };
    Some((kind, text.as_str()?.parse().ok()?))
}

/// `{"$num": ...}`: NaN, an infinity or -0. Against another number it differs in value, never by
/// int against float or by rounding, since its integer twin does not exist (`-0` and `0` are equal
/// as numbers but are not the same value).
fn non_finite_or_negative_zero(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|m| m.len() == 1 && m.contains_key("$num"))
}

fn number_of(value: &Value) -> Option<(&'static str, f64)> {
    match value {
        Value::Number(n) => Some((if n.is_f64() { "float" } else { "int" }, n.as_f64()?)),
        _ => number_marker(value),
    }
}

fn comparison_type_name(value: &Value) -> &'static str {
    number_marker(value).map_or_else(|| type_name(value), |(kind, _)| kind)
}

fn float_rounding(x: f64, y: f64) -> Option<&'static str> {
    let exact_integer_limit = 9_007_199_254_740_992.0;
    if x.fract() == 0.0
        && y.fract() == 0.0
        && x.abs() < exact_integer_limit
        && y.abs() < exact_integer_limit
    {
        return None;
    }
    let scale = x.abs().max(y.abs()).max(f64::MIN_POSITIVE);
    ((x - y).abs() <= 4.0 * f64::EPSILON * scale).then_some("float rounding")
}

/// Why two different scalar values might differ: a float off by a few ULPs in its last digits,
/// an integer against the same float, a number against its text, or null against undefined.
fn value_cause(expected: &Value, actual: &Value) -> Option<&'static str> {
    if number_marker(expected).is_some() || number_marker(actual).is_some() {
        if non_finite_or_negative_zero(expected) || non_finite_or_negative_zero(actual) {
            return None;
        }
        let ((expected_kind, x), (actual_kind, y)) = (number_of(expected)?, number_of(actual)?);
        if x == y {
            return (expected_kind != actual_kind).then_some("int vs float");
        }
        if expected_kind != "float" && actual_kind != "float" {
            return None;
        }
        return float_rounding(x, y);
    }
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            let (x, y) = (e.as_f64()?, a.as_f64()?);
            if x == y {
                return Some("int vs float");
            }
            if !e.is_f64() && !a.is_f64() {
                return None;
            }
            float_rounding(x, y)
        }
        (Value::Number(n), Value::String(t)) | (Value::String(t), Value::Number(n)) => {
            let (number, text) = (n.as_f64()?, t.trim().parse::<f64>().ok()?);
            (number == text).then_some("number as text")
        }
        (Value::Null, other) | (other, Value::Null) if is_undefined(other) => {
            Some("null vs undefined")
        }
        _ => None,
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn key_path(path: &str, key: &str) -> String {
    let plain = !key.is_empty()
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if plain {
        format!("{path}.{key}")
    } else {
        format!("{path}[{}]", Value::String(key.to_string()))
    }
}

/// The char and byte index where two texts first part.
fn first_difference(expected: &str, actual: &str) -> (usize, usize) {
    let mut a = actual.chars();
    for (i, (byte, e)) in expected.char_indices().enumerate() {
        if a.next() != Some(e) {
            return (i, byte);
        }
    }
    (expected.chars().count(), expected.len())
}

fn around(text: &str, at: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(CONTEXT);
    let end = (at + 1 + CONTEXT).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..at.min(chars.len())]);
    out.push('⟨');
    if let Some(c) = chars.get(at) {
        out.push(*c);
    }
    out.push('⟩');
    if at < chars.len() {
        out.extend(&chars[at + 1..end]);
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// The first difference between two texts, as a `kind` at a character.
pub(crate) fn text_at(kind: &str, expected: &str, actual: &str) -> At {
    let (char, byte) = first_difference(expected, actual);
    let before = &expected[..byte];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit_once('\n')
        .map_or(before, |(_, l)| l)
        .chars()
        .count()
        + 1;
    At {
        kind: kind.to_string(),
        line: Some(line),
        column: Some(column),
        offset: Some(Offset { char, byte }),
        expected_len: Some(expected.chars().count()),
        actual_len: Some(actual.chars().count()),
        context: Some(Context {
            expected: around(expected, char),
            actual: around(actual, char),
        }),
        ..At::default()
    }
}

fn strings_match(expected: &str, actual: &str) -> bool {
    expected == actual || (expected.contains("[..]") && crate::app::line_matches(expected, actual))
}

/// What each wire marker (`{"$bigint": "12"}`) stands for in the original.
const MARKERS: [(&str, &str); 10] = [
    ("$undefined", "undefined"),
    ("$num", "number"),
    ("$bigint", "bigint"),
    ("$utf16", "string"),
    ("$map", "Map"),
    ("$set", "Set"),
    ("$date", "Date"),
    ("$bytes", "Uint8Array"),
    ("$buffer", "Buffer"),
    ("$typed", "typed array"),
];

/// The value a one-key wire marker object stands for (`bigint` for `{"$bigint": "0"}`).
fn marker(v: &Value) -> Option<&'static str> {
    let map = v.as_object().filter(|m| m.len() == 1)?;
    let key = map.keys().next()?;
    MARKERS
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, stands_for)| *stands_for)
}

/// A plain object the codec escaped because it has a marker's shape: `{"$object": {"$bigint": "0"}}`.
fn escaped_marker(v: &Value) -> Option<&'static str> {
    let map = v.as_object().filter(|m| m.len() == 1)?;
    marker(map.get("$object")?)
}

/// One side is a wire marker and the other the plain object with its shape: the glue passed the
/// marker on as an object instead of turning it into the value (or the other way round).
fn marker_mixup(expected: &Value, actual: &Value, path: &str) -> Option<At> {
    let (kind, expected_type, actual_type) = match (
        marker(expected),
        escaped_marker(actual),
        escaped_marker(expected),
        marker(actual),
    ) {
        (Some(stands_for), Some(_), _, _) => ("marker not revived", stands_for, "object"),
        (_, _, Some(_), Some(stands_for)) => ("object read as a marker", "object", stands_for),
        _ => return None,
    };
    Some(At {
        path: Some(path.to_string()),
        kind: kind.into(),
        expected_type: Some(expected_type.into()),
        actual_type: Some(actual_type.into()),
        context: Some(Context {
            expected: expected.to_string(),
            actual: actual.to_string(),
        }),
        ..At::default()
    })
}

fn walk(expected: &Value, actual: &Value, path: &str) -> Option<At> {
    let at = |kind: &str| At {
        path: Some(path.to_string()),
        kind: kind.to_string(),
        expected_type: Some(comparison_type_name(expected).to_string()),
        actual_type: Some(comparison_type_name(actual).to_string()),
        ..At::default()
    };
    if expected != actual
        && (number_marker(expected).is_some() || number_marker(actual).is_some())
        && let (Some((expected_kind, _)), Some((actual_kind, _))) =
            (number_of(expected), number_of(actual))
    {
        let same_kind = expected_kind == actual_kind
            || non_finite_or_negative_zero(expected)
            || non_finite_or_negative_zero(actual);
        return Some(At {
            expected_type: Some(expected_kind.into()),
            actual_type: Some(actual_kind.into()),
            context: same_kind.then(|| Context {
                expected: expected.to_string(),
                actual: actual.to_string(),
            }),
            cause: value_cause(expected, actual).map(str::to_string),
            ..at(if same_kind { "value" } else { "type" })
        });
    }
    // Before the number-against-object check: `{"$num": "NaN"}` against the escaped
    // `{"$object": {"$num": "NaN"}}` is a marker the glue passed on, not a type difference.
    if expected != actual
        && let Some(found) = marker_mixup(expected, actual, path)
    {
        return Some(found);
    }
    if expected != actual
        && ((number_marker(expected).is_some() && actual.is_object())
            || (number_marker(actual).is_some() && expected.is_object()))
    {
        return Some(at("type"));
    }
    match (expected, actual) {
        (Value::String(e), Value::String(a)) => {
            if strings_match(e, a) {
                return None;
            }
            Some(At {
                path: Some(path.to_string()),
                expected_type: Some("string".into()),
                actual_type: Some("string".into()),
                cause: string_cause(e, a).map(str::to_string),
                ..text_at("value", e, a)
            })
        }
        _ if expected == actual => None,
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                match a.get(k) {
                    None => {
                        return Some(At {
                            path: Some(key_path(path, k)),
                            kind: "missing key".into(),
                            expected_type: Some(type_name(ev).into()),
                            cause: is_undefined(ev).then(|| "undefined vs missing".into()),
                            ..At::default()
                        });
                    }
                    Some(av) => {
                        if let Some(found) = walk(ev, av, &key_path(path, k)) {
                            return Some(found);
                        }
                    }
                }
            }
            if let Some((k, av)) = a.iter().find(|(k, _)| !e.contains_key(*k)) {
                return Some(At {
                    path: Some(key_path(path, k)),
                    kind: "extra key".into(),
                    actual_type: Some(type_name(av).into()),
                    cause: is_undefined(av).then(|| "undefined vs missing".into()),
                    ..At::default()
                });
            }
            Some(at("value"))
        }
        (Value::Array(e), Value::Array(a)) => {
            for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                if let Some(found) = walk(ev, av, &format!("{path}[{i}]")) {
                    return Some(found);
                }
            }
            if e.len() != a.len() {
                return Some(At {
                    expected_len: Some(e.len()),
                    actual_len: Some(a.len()),
                    ..at("length")
                });
            }
            Some(at("value"))
        }
        _ if comparison_type_name(expected) != comparison_type_name(actual) => Some(At {
            cause: value_cause(expected, actual).map(str::to_string),
            ..at("type")
        }),
        _ => Some(At {
            context: Some(Context {
                expected: expected.to_string(),
                actual: actual.to_string(),
            }),
            cause: value_cause(expected, actual).map(str::to_string),
            ..at("value")
        }),
    }
}

/// The first difference inside two JSON values, rooted at `$`, with no channel.
pub fn locate_in(expected: &Value, actual: &Value) -> At {
    walk(expected, actual, "$").unwrap_or_else(|| At {
        path: Some("$".into()),
        ..At::new("value")
    })
}

fn is_error(step: &Value) -> bool {
    step.get("error").is_some()
}

// The values have already compared equal apart from object key order.
fn same_object_order(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => e
            .iter()
            .zip(a)
            .all(|((ek, ev), (ak, av))| ek == ak && same_object_order(ev, av)),
        (Value::Array(e), Value::Array(a)) => {
            e.iter().zip(a).all(|(ev, av)| same_object_order(ev, av))
        }
        _ => true,
    }
}

/// Error classes that mean the original's runtime ran out of a resource, not that its code
/// decided to throw, with what ran out.
const LIMIT_TYPES: [(&str, &str); 9] = [
    ("RecursionError", "stack overflow"),
    ("SystemStackError", "stack overflow"),
    ("StackOverflowError", "stack overflow"),
    ("InsufficientExecutionStackException", "stack overflow"),
    ("MemoryError", "out of memory"),
    ("NoMemoryError", "out of memory"),
    ("OutOfMemoryError", "out of memory"),
    ("OutOfMemoryException", "out of memory"),
    ("InsufficientMemoryException", "out of memory"),
];

/// Error messages that mean the same, for runtimes that throw a general class.
const LIMIT_MESSAGES: [(&str, &str); 8] = [
    ("Maximum call stack size exceeded", "stack overflow"),
    ("maximum recursion depth exceeded", "stack overflow"),
    ("stack level too deep", "stack overflow"),
    ("goroutine stack exceeds", "stack overflow"),
    ("Maximum function nesting level", "stack overflow"),
    ("Invalid string length", "string too long"),
    ("heap out of memory", "out of memory"),
    ("Allowed memory size of", "out of memory"),
];

/// What ran out when a recorded result is an error from the original's runtime reaching a limit
/// (`RangeError: Maximum call stack size exceeded`, `RecursionError`, out of memory): the stack
/// depth or memory of the machine it was recorded on, which a port need not share.
pub fn engine_limit(result: &Value) -> Option<&'static str> {
    let error = result.get("error")?;
    let text = error.as_str().unwrap_or_default();
    let class = result
        .get("error_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    LIMIT_TYPES
        .iter()
        .find(|(name, _)| {
            class == *name
                || class
                    .strip_suffix(name)
                    .is_some_and(|rest| rest.ends_with(['.', ':']))
                || text == *name
                || text
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(':'))
        })
        .or_else(|| LIMIT_MESSAGES.iter().find(|(m, _)| text.contains(m)))
        .map(|(_, what)| *what)
}

/// The first difference between a unit's recorded result and the port's: `{ok}` and `{error}`
/// results, or a class scenario's list of steps.
pub fn locate_value(expected: &Value, actual: &Value) -> At {
    let at = locate_result(expected, actual);
    match engine_limit(expected) {
        Some(what) if matches!(at.channel.as_str(), "return" | "throw" | "return vs throw") => At {
            channel: "engine limit".into(),
            expected_type: Some("throw".into()),
            actual_type: Some(
                if actual.get("error").is_some() {
                    "throw"
                } else {
                    "return"
                }
                .into(),
            ),
            ..At::new(what)
        },
        _ => at,
    }
}

/// Whether the original hit an engine limit ([`engine_limit`]) in a recorded result, or in any
/// call of a class scenario's steps.
pub fn hit_engine_limit(expected: &Value) -> bool {
    match expected {
        Value::Array(steps) => steps.iter().any(|s| engine_limit(s).is_some()),
        _ => engine_limit(expected).is_some(),
    }
}

fn locate_result(expected: &Value, actual: &Value) -> At {
    if let (Value::Array(e), Value::Array(a)) = (expected, actual) {
        let differs = |i: &usize| e[*i] != a[*i];
        let n = e.len().min(a.len());
        let step = (0..n)
            .find(|i| differs(i) && !(is_error(&e[*i]) && is_error(&a[*i])))
            .or_else(|| (0..n).find(differs));
        return match step {
            Some(i) => At {
                channel: format!("call {i}"),
                ..locate_value(&e[i], &a[i])
            },
            None => At {
                channel: format!("call {n}"),
                expected_len: Some(e.len()),
                actual_len: Some(a.len()),
                ..At::new("length")
            },
        };
    }
    let (e_ok, a_ok) = (expected.get("ok"), actual.get("ok"));
    let (e_err, a_err) = (expected.get("error"), actual.get("error"));
    let matching_panic = expected.get("panic").is_some()
        && actual
            .get("panic")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.contains("Rust panic:"));
    // The result agrees: the call differed in what it did besides returning.
    let result_agrees = match (e_ok, a_ok, e_err, a_err) {
        (Some(e), Some(a), _, _) => e == a,
        (_, _, Some(_), Some(_)) => true,
        _ => matching_panic,
    };
    if result_agrees {
        let mut reordered = None;
        for (key, channel) in [
            ("args_after", "arguments after the call"),
            ("kwargs_after", "keyword arguments after the call"),
            ("stdout", "stdout"),
            ("output", "output"),
        ] {
            let (e, a) = (expected.get(key), actual.get(key));
            if e != a {
                return At {
                    channel: channel.into(),
                    ..locate_in(e.unwrap_or(&Value::Null), a.unwrap_or(&Value::Null))
                };
            }
            // Value equality ignores object key order. Prefer a structural difference in
            // another effect, then report order if it is the only difference.
            if reordered.is_none()
                && let (Some(e), Some(a)) = (e, a)
                && !same_object_order(e, a)
            {
                reordered = Some(channel);
            }
        }
        if let Some(channel) = reordered {
            return At {
                channel: channel.into(),
                path: Some("$".into()),
                ..At::new("key order")
            };
        }
    }
    match (e_ok, a_ok, e_err, a_err) {
        (Some(e), Some(a), _, _) => At {
            channel: "return".into(),
            ..locate_in(e, a)
        },
        (_, _, Some(e), Some(a)) => At {
            channel: "throw".into(),
            cause: Some(
                if expected.get("error_type").is_some()
                    && expected.get("error_type") != actual.get("error_type")
                {
                    "error class"
                } else {
                    "error message"
                }
                .into(),
            ),
            ..locate_in(e, a)
        },
        (Some(_), None, _, Some(_)) | (None, Some(_), Some(_), _) => At {
            channel: "return vs throw".into(),
            expected_type: Some(if e_ok.is_some() { "return" } else { "throw" }.into()),
            actual_type: Some(if a_ok.is_some() { "return" } else { "throw" }.into()),
            ..At::new("type")
        },
        _ if actual.get("missing").is_some() => At {
            channel: "return".into(),
            ..At::new("no response")
        },
        _ => At {
            channel: "return".into(),
            ..locate_in(expected, actual)
        },
    }
}

/// Adds `at`, the first difference, to every mismatch.
pub fn annotate(outcome: &mut DiffOutcome) {
    for m in &mut outcome.mismatches {
        if m.get("at").is_some() {
            continue;
        }
        let at = locate_value(&m["expected"], &m["actual"]);
        if let (Value::Object(map), Ok(at)) = (m, serde_json::to_value(at)) {
            map.insert("at".into(), at);
        }
    }
}

/// Puts on each mismatch the `from` of the recorded case it is about: where that case came from
/// (`generated` for a line without one, when the recording kept sources). Read from the crate's
/// `cases.jsonl`; a mismatch whose case is not found is left as it is.
pub fn attach_sources(mismatches: &mut [Value], crate_dir: &std::path::Path) {
    if mismatches.is_empty() {
        return;
    }
    let Ok(text) = std::fs::read_to_string(crate_dir.join(crate::harness::CASES)) else {
        return;
    };
    let language =
        crate::bridge::Manifest::load(crate_dir).map_or(crate::lang::Lang::Ts, |m| m.language);
    let kept = crate::recording::sources_kept(crate_dir);
    let mut sources: std::collections::HashMap<String, Option<Value>> = Default::default();
    let mut loose_sources: std::collections::HashMap<String, Option<Value>> = Default::default();

    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(case) = crate::harness::parse_deep(line) else {
            continue;
        };
        let from = case.get(crate::recording::FROM).cloned();

        for key in crate::fuzz::case_keys_for_language(&case, language) {
            sources.entry(key).or_insert_with(|| from.clone());
        }
        for key in crate::fuzz::case_keys(&case) {
            loose_sources.entry(key).or_insert_with(|| from.clone());
        }
    }

    for m in mismatches {
        let exact = crate::fuzz::key_for_language(&m["fn"], &m["args"], language);
        let loose = crate::fuzz::key(&m["fn"], &m["args"]);

        let Some(from) = sources.get(&exact).or_else(|| loose_sources.get(&loose)) else {
            continue;
        };

        let from = match from {
            Some(from) => from.clone(),
            None if kept => json!({ "source": "generated" }),
            None => continue,
        };
        if let Value::Object(map) = m {
            map.insert(crate::recording::FROM.into(), from);
        }
    }
}

/// A difference many cases share: the same function, channel, path (indices dropped), kind and
/// likely cause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    #[serde(rename = "fn", default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub kind: String,
    /// The likely cause the cases share ([`At::cause`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    pub cases: usize,
    /// One case that differs this way: a unit's mismatch, or an app case's name.
    pub example: Value,
}

impl Group {
    /// `count: return $ (value)`.
    pub fn label(&self) -> String {
        let mut out = String::new();
        if let Some(f) = &self.function {
            out += &format!("{f}: ");
        }
        out += &self.channel;
        if let Some(path) = &self.path {
            out += &format!(" {path}");
        }
        format!("{out} ({})", kind_text(&self.kind, self.cause.as_deref()))
    }

    /// `e.g. count([1,2]) at return $, ...`: the group's example case, with where it came from.
    /// A redacted example names its case by hash; an app case by its name.
    pub fn example_line(&self) -> String {
        let e = &self.example;
        if let Some(name) = e.as_str() {
            return format!("e.g. {name}");
        }
        let function = e["fn"].as_str().unwrap_or_default();
        let mut out = match (e.get("case"), e["args"].as_array()) {
            (Some(case), _) => {
                format!("e.g. {function} case {}", case.as_str().unwrap_or_default())
            }
            (None, args) => {
                let shown: Vec<String> = args.into_iter().flatten().map(Value::to_string).collect();
                format!("e.g. {function}({})", shorten(&shown.join(", "), 80))
            }
        };
        if e.get("case").is_none()
            && let Ok(at) = serde_json::from_value::<At>(e["at"].clone())
        {
            out += &format!(" {}", at.describe());
        }
        if let Some(from) = e.get(crate::recording::FROM) {
            out += &format!(
                " [from {}]",
                crate::recording::source_label(Some(from), true)
            );
        }
        out
    }
}

/// `text`, cut to `max` characters with `…` when longer.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// `$.items[2].name` as `$.items[].name`: the same difference at another index is the same.
/// Digits inside a quoted key (`$["a[3]"]`) are part of the key and stay.
fn without_indices(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars().peekable();
    let mut quoted = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        out.push(c);
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        } else if c == '[' && chars.peek().is_some_and(char::is_ascii_digit) {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
        }
    }
    out
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn group_id(function: Option<&str>, at: &At, path: Option<&str>) -> String {
    let mut key = format!(
        "{}\0{}\0{}\0{}",
        function.unwrap_or_default(),
        at.channel,
        path.unwrap_or_default(),
        at.kind
    );
    if let Some(cause) = &at.cause {
        key += &format!("\0{cause}");
    }
    format!("{:016x}", fnv(key.as_bytes()))[..8].to_string()
}

/// A difference's group id and its path with indices dropped.
fn group_key(function: Option<&str>, at: &At) -> (String, Option<String>) {
    let path = at.path.as_deref().map(without_indices);
    (group_id(function, at, path.as_deref()), path)
}

struct Builder {
    groups: Vec<(Group, BTreeSet<usize>)>,
}

impl Builder {
    fn add(&mut self, function: Option<&str>, at: &At, case: usize, example: impl Fn() -> Value) {
        let (id, path) = group_key(function, at);
        match self.groups.iter_mut().find(|(g, _)| g.id == id) {
            Some((g, cases)) => {
                if cases.insert(case) {
                    g.cases += 1;
                }
            }
            None => self.groups.push((
                Group {
                    id,
                    function: function.map(str::to_string),
                    channel: at.channel.clone(),
                    path,
                    kind: at.kind.clone(),
                    cause: at.cause.clone(),
                    cases: 1,
                    example: example(),
                },
                BTreeSet::from([case]),
            )),
        }
    }

    fn finish(self) -> Vec<Group> {
        let mut out: Vec<Group> = self.groups.into_iter().map(|(g, _)| g).collect();
        out.sort_by_key(|g| std::cmp::Reverse(g.cases));
        out
    }
}

fn at_of(m: &Value) -> At {
    serde_json::from_value::<At>(m["at"].clone())
        .unwrap_or_else(|_| locate_value(&m["expected"], &m["actual"]))
}

/// The distinct differences among a unit's mismatches, most cases first.
pub fn group_mismatches(mismatches: &[Value]) -> Vec<Group> {
    let mut b = Builder { groups: Vec::new() };
    for (i, m) in mismatches.iter().enumerate() {
        b.add(m["fn"].as_str(), &at_of(m), i, || m.clone());
    }
    b.finish()
}

/// The id of the group a unit's mismatch belongs to, as [`group_mismatches`] gives it.
pub fn group_of(m: &Value) -> String {
    let at = at_of(m);
    let path = at.path.as_deref().map(without_indices);
    group_id(m["fn"].as_str(), &at, path.as_deref())
}

/// The first `n` mismatches of the group `id`.
pub fn examples<'a>(mismatches: &'a [Value], id: &str, n: usize) -> Vec<&'a Value> {
    mismatches
        .iter()
        .filter(|m| group_of(m) == id)
        .take(n)
        .collect()
}

/// The first `first` mismatches and up to `per_group` more of each group, in their order, each
/// with the id of its group: what `last-diff.json` keeps, so every difference can be looked at.
pub fn sampled(mismatches: &[Value], first: usize, per_group: usize) -> Vec<Value> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for (i, m) in mismatches.iter().enumerate() {
        let id = group_of(m);
        let n = seen.entry(id.clone()).or_default();
        if i < first || *n < per_group {
            *n += 1;
            let mut m = m.clone();
            if let Value::Object(map) = &mut m {
                map.insert("group".into(), Value::String(id));
            }
            out.push(m);
        }
    }
    out
}

/// The distinct differences among an app replay's failing cases, most cases first.
pub fn replay_groups(failures: &[Failure]) -> Vec<Group> {
    let mut b = Builder { groups: Vec::new() };
    for (i, f) in failures.iter().enumerate() {
        for p in &f.problems {
            let at = p.at.clone().unwrap_or_else(|| At {
                channel: p.field.clone(),
                ..At::new("value")
            });
            b.add(None, &at, i, || Value::String(f.case.clone()));
        }
    }
    b.finish()
}

fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), canonical(&map[k])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// FNV-64 of the value's JSON with sorted keys.
pub fn hash(v: &Value) -> String {
    format!("{:016x}", fnv(canonical(v).to_string().as_bytes()))
}

/// A hash for strings, arrays and objects; a small number or a boolean is too easy to guess
/// from its hash, so those keep only their type.
fn hashable(v: &Value) -> Option<String> {
    matches!(v, Value::String(_) | Value::Array(_) | Value::Object(_)).then(|| hash(v))
}

fn inner(result: &Value) -> &Value {
    result
        .get("ok")
        .or_else(|| result.get("error"))
        .unwrap_or(result)
}

fn without_context(at: &Value) -> Value {
    let mut at = at.clone();
    if let Value::Object(map) = &mut at {
        map.remove("context");
        if let Some(Value::String(path)) = map.get_mut("path") {
            *path = redact_path(path);
        }
    }
    at
}

pub(crate) fn redact_path(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find("[\"") {
        out.push_str(&rest[..at]);
        let mut keys = serde_json::Deserializer::from_str(&rest[at + 1..]).into_iter::<String>();
        match keys.next() {
            Some(Ok(key)) => {
                let end = at + 1 + keys.byte_offset();
                out.push_str(&format!("[\"#{}\"", hash(&Value::String(key))));
                rest = &rest[end..];
            }
            _ => {
                out.push_str(&rest[at..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A mismatch as its shape: the function, a hash of the arguments, hashes of the results, where
/// they part, and where the case came from without its test name.
pub fn redact_mismatch(m: &Value) -> Value {
    let mut out = json!({ "fn": m["fn"], "case": hash(&m["args"]) });
    if m["known_failure"] == true {
        out["known_failure"] = Value::Bool(true);
    }
    if let Some(from) = m.get(crate::recording::FROM) {
        out[crate::recording::FROM] = crate::recording::redact_from(from);
    }
    for (key, side) in [("expected_hash", "expected"), ("actual_hash", "actual")] {
        if let Some(h) = hashable(inner(&m[side])) {
            out[key] = Value::String(h);
        }
    }
    let at = if m.get("at").is_some() {
        m["at"].clone()
    } else {
        serde_json::to_value(locate_value(&m["expected"], &m["actual"])).unwrap_or_default()
    };
    out["at"] = without_context(&at);
    out
}

/// A diff with no argument or output values left in it.
pub fn redact_diff(outcome: &mut DiffOutcome) {
    for m in &mut outcome.mismatches {
        *m = redact_mismatch(m);
    }
    for e in &mut outcome.stale_known {
        *e = match e.get("when") {
            Some(when) => json!({ "fn": e["fn"], "when": when }),
            None => json!({ "fn": e["fn"], "case": hash(&e["args"]) }),
        };
    }
    for g in &mut outcome.groups {
        g.example = redact_mismatch(&g.example);
        g.path = g.path.as_deref().map(redact_path);
    }
    for b in &mut outcome.batches {
        if let Some(err) = &b.error {
            b.error = Some(format!("redacted ({})", hash(&Value::String(err.clone()))));
        }
        for m in &mut b.mismatches {
            let mut out = serde_json::Map::new();
            for key in ["fn", "index", "kind", "group", "error_case"] {
                if let Some(v) = m.get(key) {
                    out.insert(key.into(), v.clone());
                }
            }
            for key in ["item", "other_args", "min", "expected", "actual"] {
                if let Some(v) = m.get(key) {
                    out.insert(key.into(), Value::String(hash(v)));
                }
            }
            *m = Value::Object(out);
        }
    }
}

fn is_request(args: &[String]) -> bool {
    args.len() == 2
        && args[1].starts_with('/')
        && !args[0].is_empty()
        && args[0].chars().all(|c| c.is_ascii_uppercase())
}

/// A replay with no outputs, arguments or request paths left in it: each problem is its shape.
pub fn redact_replay(outcome: &mut ReplayOutcome) {
    for f in &mut outcome.failures {
        f.args = if is_request(&f.args) {
            vec![f.args[0].clone(), hash(&Value::String(f.args[1].clone()))]
        } else {
            vec![hash(&json!(f.args))]
        };
        for p in &mut f.problems {
            if let Some(at) = &mut p.at {
                at.context = None;
                at.path = at.path.as_deref().map(redact_path);
            }
            p.detail = match &p.at {
                Some(at) => format!("{}\n", at.shape()),
                None => "differs\n".to_string(),
            };
        }
    }
    // A group names the same place a failure does: `group_mismatches` and `replay_groups`
    // keep the raw path, so redacting only the failures would print the key here.
    for g in &mut outcome.groups {
        g.path = g.path.as_deref().map(redact_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_value_names_its_path_and_the_character() {
        let at = locate_value(
            &json!({ "ok": { "items": [{ "name": "abc" }, { "name": "abcdef" }] } }),
            &json!({ "ok": { "items": [{ "name": "abc" }, { "name": "abXdef" }] } }),
        );
        assert_eq!(at.channel, "return");
        assert_eq!(at.path.as_deref(), Some("$.items[1].name"));
        assert_eq!(at.kind, "value");
        assert_eq!(at.offset, Some(Offset { char: 2, byte: 2 }));
        assert_eq!(at.column, Some(3));
        let c = at.context.unwrap();
        assert_eq!(c.expected, "ab⟨c⟩def");
        assert_eq!(c.actual, "ab⟨X⟩def");
    }

    #[test]
    fn unequal_arrays_and_keys() {
        let at = locate_in(&json!([1, 2, 3]), &json!([1, 2]));
        assert_eq!(
            (at.kind.as_str(), at.path.as_deref()),
            ("length", Some("$"))
        );
        assert_eq!((at.expected_len, at.actual_len), (Some(3), Some(2)));
        let at = locate_in(&json!({ "a": 1, "b": 2 }), &json!({ "a": 1 }));
        assert_eq!(
            (at.kind.as_str(), at.path.as_deref()),
            ("missing key", Some("$.b"))
        );
        let at = locate_in(&json!({ "a": 1 }), &json!({ "a": 1, "my key": 2 }));
        assert_eq!(at.kind, "extra key");
        assert_eq!(at.path.as_deref(), Some(r#"$["my key"]"#));
        let at = locate_in(&json!({ "a": 1 }), &json!({ "a": "1" }));
        assert_eq!(at.kind, "type");
        assert_eq!(at.expected_type.as_deref(), Some("number"));
        assert_eq!(at.actual_type.as_deref(), Some("string"));
    }

    #[test]
    fn an_error_against_a_value_is_return_vs_throw() {
        let at = locate_value(&json!({ "error": "boom" }), &json!({ "ok": 3 }));
        assert_eq!(at.channel, "return vs throw");
        assert_eq!(at.kind, "type");
        assert_eq!(at.expected_type.as_deref(), Some("throw"));
        let at = locate_value(&json!({ "error": "bad x" }), &json!({ "error": "bad y" }));
        assert_eq!((at.channel.as_str(), at.kind.as_str()), ("throw", "value"));
        let at = locate_value(
            &json!([{ "ok": true }, { "ok": 1 }, { "ok": 2 }]),
            &json!([{ "ok": true }, { "ok": 1 }, { "ok": 5 }]),
        );
        assert_eq!(at.channel, "call 2");
        assert_eq!(at.path.as_deref(), Some("$"));
    }

    /// Maskito port: the binary wire handed back `{"$bigint":"0"}` as a plain object, and `diff`
    /// called it `return $.$bigint (missing key)`, which sent the agent to its port, not the glue.
    #[test]
    fn a_marker_the_glue_passed_on_as_an_object_is_named() {
        let at = locate_value(
            &json!({ "ok": { "$bigint": "0" } }),
            &json!({ "ok": { "$object": { "$bigint": "0" } } }),
        );
        assert_eq!(at.label(), "return $ (marker not revived)");
        assert_eq!(at.expected_type.as_deref(), Some("bigint"));
        assert_eq!(at.actual_type.as_deref(), Some("object"));
        let at = locate_value(
            &json!({ "ok": { "when": { "$date": "2020-01-01T00:00:00.000Z" } } }),
            &json!({ "ok": { "when": { "$object": { "$date": "2020-01-01T00:00:00.000Z" } } } }),
        );
        assert_eq!(at.label(), "return $.when (marker not revived)");
        assert_eq!(at.expected_type.as_deref(), Some("Date"));
        let at = locate_value(
            &json!({ "ok": { "$object": { "$set": [] } } }),
            &json!({ "ok": { "$set": [] } }),
        );
        assert_eq!(at.label(), "return $ (object read as a marker)");
        let at = locate_value(
            &json!({ "ok": { "$bigint": "1" } }),
            &json!({ "ok": { "$bigint": "2" } }),
        );
        assert_eq!(at.label(), "return $.$bigint (value)");
    }

    /// Maskito port: the original recursed until V8 threw `Maximum call stack size exceeded` on
    /// one generated input; that difference is the engine's, and is named as its own kind.
    #[test]
    fn an_engine_limit_of_the_original_is_its_own_kind() {
        let stack =
            json!({ "error": "Maximum call stack size exceeded", "error_type": "RangeError" });
        let at = locate_value(&stack, &json!({ "ok": "12" }));
        assert_eq!(at.label(), "engine limit (stack overflow)");
        assert_eq!(at.actual_type.as_deref(), Some("return"));
        let at = locate_value(&stack, &json!({ "error": "boom", "error_type": "Error" }));
        assert_eq!(at.label(), "engine limit (stack overflow)");
        for (result, what) in [
            (
                json!({ "error": "RecursionError: maximum recursion depth exceeded" }),
                "stack overflow",
            ),
            (
                json!({ "error": "stack level too deep", "error_type": "SystemStackError" }),
                "stack overflow",
            ),
            (
                json!({ "error": "x", "error_type": "java.lang.OutOfMemoryError" }),
                "out of memory",
            ),
            (json!({ "error": "MemoryError" }), "out of memory"),
            (
                json!({ "error": "Invalid string length", "error_type": "RangeError" }),
                "string too long",
            ),
        ] {
            assert_eq!(
                engine_limit(&result),
                if what.is_empty() { None } else { Some(what) },
                "{result}"
            );
        }
        assert_eq!(
            engine_limit(&json!({ "error": "MemoryErrorHandler failed" })),
            None
        );
        assert_eq!(
            engine_limit(&json!({ "error": "Invalid array length", "error_type": "RangeError" })),
            None
        );
        assert_eq!(
            engine_limit(&json!({ "ok": "Maximum call stack size exceeded" })),
            None
        );
        let at = locate_value(
            &json!({ "error": "Maximum call stack size exceeded", "error_type": "RangeError", "stdout": "a" }),
            &json!({ "error": "Maximum call stack size exceeded", "error_type": "RangeError", "stdout": "b" }),
        );
        assert_eq!(at.channel, "stdout");
        assert!(hit_engine_limit(&json!([{ "ok": true }, stack])));
    }

    #[test]
    fn last_diff_keeps_examples_of_every_group() {
        let m = |f: &str, i: usize| json!({ "fn": f, "args": [i], "expected": { "ok": 1 }, "actual": { "ok": 2 } });
        let mismatches: Vec<Value> = (0..30)
            .map(|i| m("f", i))
            .chain((0..5).map(|i| m("g", i)))
            .collect();
        let kept = sampled(&mismatches, 20, 3);
        assert_eq!(kept.len(), 23);
        let g = group_of(&mismatches[30]);
        assert_eq!(kept.iter().filter(|k| k["group"] == g.as_str()).count(), 3);
        assert_eq!(kept[22]["args"], json!([2]));
        let groups = group_mismatches(&mismatches);
        assert!(groups.iter().any(|x| x.id == g));
        let shown = examples(&mismatches, &g, 2);
        assert_eq!(shown.len(), 2);
        assert!(shown.iter().all(|x| x["fn"] == "g"));
    }

    #[test]
    fn unicode_offsets_count_chars_and_bytes() {
        let at = locate_in(&json!("héllo wörld"), &json!("héllo wørld"));
        assert_eq!(at.offset, Some(Offset { char: 7, byte: 8 }));
        let c = at.context.unwrap();
        assert_eq!(c.expected, "héllo w⟨ö⟩rld");
        assert_eq!(c.actual, "héllo w⟨ø⟩rld");
        let at = locate_in(&json!("ab"), &json!("abc"));
        assert_eq!(at.context.unwrap().expected, "ab⟨⟩");
        let long = "x".repeat(40);
        let at = locate_in(
            &json!(format!("{long}a{long}")),
            &json!(format!("{long}b{long}")),
        );
        let c = at.context.unwrap();
        assert!(
            c.expected.starts_with('…') && c.expected.ends_with('…'),
            "{c:?}"
        );
        assert_eq!(c.expected.chars().count(), 2 * CONTEXT + 5);
    }

    #[test]
    fn the_same_bug_at_other_indices_is_one_group() {
        let mut outcome = DiffOutcome {
            mismatches: (0..4)
                .map(|i| {
                    let mut items = vec![json!("a"); 5];
                    let mut wrong = items.clone();
                    wrong[i] = json!("b");
                    items[i] = json!("c");
                    json!({ "fn": "f", "args": [i], "expected": { "ok": items }, "actual": { "ok": wrong } })
                })
                .chain([json!({ "fn": "g", "args": [], "expected": { "ok": 1 }, "actual": { "ok": 2 } })])
                .collect(),
            ..DiffOutcome::default()
        };
        annotate(&mut outcome);
        let groups = group_mismatches(&outcome.mismatches);
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0].cases, 4);
        assert_eq!(groups[0].path.as_deref(), Some("$[]"));
        assert_eq!(groups[0].label(), "f: return $[] (value)");
        assert_eq!(groups[0].id.len(), 8);
        assert_eq!(groups[1].label(), "g: return $ (value)");
        assert_ne!(groups[0].id, groups[1].id);
    }

    #[test]
    fn a_redacted_mismatch_keeps_its_shape_only() {
        let m = json!({ "fn": "f", "args": ["secret input"], "expected": { "ok": { "name": "Ada" } }, "actual": { "ok": { "name": "Bob" } } });
        let r = redact_mismatch(&m);
        let text = r.to_string();
        for value in ["secret", "Ada", "Bob"] {
            assert!(!text.contains(value), "{text}");
        }
        assert_eq!(r["at"]["path"], "$.name");
        assert_eq!(r["case"], hash(&json!(["secret input"])));
        assert!(r["expected_hash"].is_string());
        let n = redact_mismatch(
            &json!({ "fn": "f", "args": [1], "expected": { "ok": 1 }, "actual": { "ok": 2 } }),
        );
        assert!(n.get("expected_hash").is_none(), "{n}");
        assert_eq!(n["at"]["expected_type"], "number");
        assert_eq!(
            hash(&json!({ "a": 1, "b": 2 })),
            hash(&json!({ "b": 2, "a": 1 }))
        );
    }

    #[test]
    fn a_redacted_mismatch_keeps_its_known_failure_mark() {
        let r = redact_mismatch(&json!({
            "fn": "echo", "args": ["private-value"], "known_failure": true,
            "expected": { "ok": "private-value" }, "actual": { "ok": "wrong" }
        }));
        assert_eq!(r["known_failure"], true);
        assert!(!r.to_string().contains("private-value"), "{r}");
    }

    #[test]
    fn first_difference_names_the_char_and_byte_where_texts_part() {
        // Equal texts part at the end of `expected`.
        assert_eq!(first_difference("hello", "hello"), (5, 5));
        assert_eq!(first_difference("", ""), (0, 0));
        assert_eq!(first_difference("héllo", "héllo"), (5, 6));
        // `é` and `è` are char 1, byte 1: `h` before them is one byte.
        assert_eq!(first_difference("héllo", "hèllo"), (1, 1));
        // After the two-byte `é`, char and byte indexes differ.
        assert_eq!(first_difference("héllo", "héXlo"), (2, 3));
        assert_eq!(first_difference("abc", "xbc"), (0, 0));
        // Each text a prefix of the other parts where the shorter ends.
        assert_eq!(first_difference("ab", "abc"), (2, 2));
        assert_eq!(first_difference("abc", "ab"), (2, 2));
        assert_eq!(first_difference("hé", "héllo"), (2, 3));
        assert_eq!(first_difference("héllo", "hé"), (2, 3));
    }

    #[test]
    fn key_path_quotes_keys_that_are_not_plain() {
        assert_eq!(key_path("$", "name"), "$.name");
        assert_eq!(key_path("$", "_x"), "$._x");
        assert_eq!(key_path("$", "$ref"), "$.$ref");
        assert_eq!(key_path("$.items[0]", "name"), "$.items[0].name");
        assert_eq!(key_path("$", "1x"), r#"$["1x"]"#);
        assert_eq!(key_path("$", "a b"), r#"$["a b"]"#);
        assert_eq!(key_path("$", ""), r#"$[""]"#);
        assert_eq!(key_path("$", "a\"b"), r#"$["a\"b"]"#);
    }

    #[test]
    fn without_indices_drops_indices_but_keeps_quoted_keys() {
        assert_eq!(without_indices("$.items[2].name"), "$.items[].name");
        assert_eq!(without_indices("$[0].a[12]"), "$[].a[]");
        assert_eq!(without_indices("$.a"), "$.a");
        // `[3]` inside a quoted key is part of the key, not an index.
        assert_eq!(without_indices(r#"$["a[3]"]"#), r#"$["a[3]"]"#);
        assert_eq!(without_indices(r#"$["a[3]"].b[1]"#), r#"$["a[3]"].b[]"#);
        assert_eq!(without_indices(r#"$["a\"[7]"][0]"#), r#"$["a\"[7]"][]"#);
    }

    #[test]
    fn redact_diff_redacts_batch_errors_and_rank_other_args() {
        let mut outcome = DiffOutcome {
            batches: vec![crate::batch_check::BatchDiff {
                function: "scale".into(),
                index: "ScaleIndex".into(),
                error: Some("compile failed near secret-input-42".into()),
                mismatches: vec![json!({
                    "fn": "scale",
                    "index": "ScaleIndex",
                    "kind": "rank",
                    "group": 0,
                    "other_args": "secret-factor",
                    "min": "1.0",
                    "expected": "[0]",
                    "actual": "[]"
                })],
                ..Default::default()
            }],
            ..Default::default()
        };
        redact_diff(&mut outcome);
        let err = outcome.batches[0].error.as_deref().unwrap();
        assert!(!err.contains("secret-input-42"), "{err}");
        assert!(err.starts_with("redacted ("), "{err}");
        let m = &outcome.batches[0].mismatches[0];
        assert_ne!(m["other_args"], "secret-factor");
        assert_eq!(m["kind"], "rank");
    }

    #[test]
    fn a_redacted_path_hides_the_keys_that_hold_data() {
        let m = json!({
            "fn": "balances",
            "args": [],
            "expected": { "ok": { "alice@example.com": 1, "rows": [{ "id": 1 }] } },
            "actual": { "ok": { "alice@example.com": 2, "rows": [{ "id": 1 }] } }
        });
        let r = redact_mismatch(&m);
        assert!(!r.to_string().contains("alice"), "{r}");
        let mut outcome = DiffOutcome {
            mismatches: vec![m.clone()],
            groups: group_mismatches(std::slice::from_ref(&m)),
            ..Default::default()
        };
        redact_diff(&mut outcome);
        let text = serde_json::to_string(&outcome).unwrap();
        assert!(!text.contains("alice"), "{text}");
        let nested = redact_mismatch(&json!({
            "fn": "f",
            "args": [],
            "expected": { "ok": { "rows": [{ "a b": 1 }] } },
            "actual": { "ok": { "rows": [{ "a b": 2 }] } }
        }));
        let path = nested["at"]["path"].as_str().unwrap();
        assert!(path.starts_with("$.rows[0][\"#"), "{path}");
        assert!(!path.contains("a b"), "{path}");
    }

    #[test]
    fn a_redacted_replay_hides_the_keys_in_the_groups_it_reports() {
        let at = At {
            channel: "stdout".into(),
            path: Some(r#"$["alice@example.com"]"#.into()),
            ..At::new("value")
        };
        let mut outcome = ReplayOutcome {
            build: vec!["node".into(), "bug.js".into()],
            passed: 0,
            total: 1,
            skipped: 0,
            failures: vec![Failure {
                case: "no-args".into(),
                args: vec![],
                problems: vec![crate::app::Problem::new("stdout", "differs\n").at(at)],
            }],
            fallback: None,
            report: std::path::PathBuf::new(),
            groups: Vec::new(),
        };
        outcome.groups = replay_groups(&outcome.failures);
        assert_eq!(
            outcome.groups[0].path.as_deref(),
            Some(r#"$["alice@example.com"]"#)
        );
        redact_replay(&mut outcome);
        let text = serde_json::to_string(&outcome).unwrap();
        assert!(!text.contains("alice"), "{text}");
        let path = outcome.groups[0].path.as_deref().unwrap();
        assert!(path.starts_with(r##"$["#"##), "{path}");
    }

    fn cause(expected: Value, actual: Value) -> Option<String> {
        locate_value(&json!({ "ok": expected }), &json!({ "ok": actual })).cause
    }

    #[test]
    fn a_difference_names_its_likely_cause() {
        assert_eq!(
            cause(json!(1_699_999_999_999_i64), json!(1_700_000_000_000_i64)),
            None
        );
        assert_eq!(
            cause(json!(1_699_999_999_999.0), json!(1_700_000_000_000.0)),
            None
        );
        assert_eq!(cause(json!(1_073_741_823.5), json!(1_073_741_823)), None);
        assert_eq!(
            cause(
                json!({ "$float": "1699999999999.0" }),
                json!(1_700_000_000_000_i64)
            ),
            None
        );
        assert_eq!(
            cause(
                json!(9_007_199_254_740_990_i64),
                json!(9_007_199_254_740_991_i64)
            ),
            None
        );
        assert_eq!(
            cause(json!(0.30000000000000004), json!(0.3)).as_deref(),
            Some("float rounding")
        );
        let large = 1e20_f64;
        assert_eq!(
            cause(json!(large), json!(f64::from_bits(large.to_bits() + 1))).as_deref(),
            Some("float rounding")
        );
        let above_exact_integer_limit = 9_007_199_254_740_992.0_f64;
        assert_eq!(
            cause(
                json!(above_exact_integer_limit),
                json!(f64::from_bits(above_exact_integer_limit.to_bits() + 1))
            )
            .as_deref(),
            Some("float rounding")
        );
        assert_eq!(cause(json!(1.5), json!(2.5)), None);
        assert_eq!(cause(json!(1), json!(1.0)).as_deref(), Some("int vs float"));
        assert_eq!(
            cause(json!(1_000_000_000_000_i64), json!(1_000_000_000_001_i64)),
            None
        );
        assert_eq!(
            cause(
                json!({ "$int": "1000000000000" }),
                json!({ "$int": "1000000000001" })
            ),
            None
        );
        let marker_vs_object = locate_value(
            &json!({ "ok": { "$float": "21.0" } }),
            &json!({ "ok": { "nested": 21 } }),
        );
        assert_eq!(marker_vs_object.label(), "return $ (type)");
        assert_eq!(marker_vs_object.expected_type.as_deref(), Some("float"));
        assert_eq!(marker_vs_object.actual_type.as_deref(), Some("object"));
        let object_vs_marker = locate_value(
            &json!({ "ok": { "nested": 21 } }),
            &json!({ "ok": { "$int": "21" } }),
        );
        assert_eq!(object_vs_marker.label(), "return $ (type)");
        assert_eq!(object_vs_marker.expected_type.as_deref(), Some("object"));
        assert_eq!(object_vs_marker.actual_type.as_deref(), Some("int"));
        assert_eq!(
            cause(json!({ "$float": "21.0" }), json!(21)),
            Some("int vs float".into())
        );
        assert_eq!(
            cause(
                json!({ "$float": "4.611686018427388e+18" }),
                json!({ "$int": "4611686018427387903" })
            ),
            Some("int vs float".into())
        );
        let marked_large = locate_value(
            &json!({ "ok": { "$float": "4.611686018427388e+18" } }),
            &json!({ "ok": { "$int": "4611686018427387903" } }),
        );
        assert_eq!(marked_large.label(), "return $ (type, int vs float)");
        assert_eq!(marked_large.expected_type.as_deref(), Some("float"));
        assert_eq!(marked_large.actual_type.as_deref(), Some("int"));
        let marked = locate_value(&json!({ "ok": { "$float": "21.0" } }), &json!({ "ok": 21 }));
        assert_eq!(marked.label(), "return $ (type, int vs float)");
        assert_eq!(marked.expected_type.as_deref(), Some("float"));
        assert_eq!(marked.actual_type.as_deref(), Some("int"));
        assert_eq!(
            cause(json!(12), json!("12")).as_deref(),
            Some("number as text")
        );
        assert_eq!(
            cause(json!([null]), json!([{ "$undefined": true }])).as_deref(),
            Some("null vs undefined")
        );
        assert_eq!(
            cause(json!({ "a": { "$undefined": true } }), json!({})).as_deref(),
            Some("undefined vs missing")
        );
        assert_eq!(
            cause(json!("a  b"), json!("a b")).as_deref(),
            Some("whitespace")
        );
        assert_eq!(
            cause(json!("Hello"), json!("hello")).as_deref(),
            Some("letter case")
        );
        assert_eq!(
            cause(json!("café"), json!("cafe")).as_deref(),
            Some("unicode")
        );
        assert_eq!(cause(json!("abc"), json!("abd")), None);
        let class = locate_value(
            &json!({ "error": "bad", "error_type": "TypeError" }),
            &json!({ "error": "bad", "error_type": "RangeError" }),
        );
        assert_eq!(
            (class.channel.as_str(), class.cause.as_deref()),
            ("throw", Some("error class"))
        );
        let message = locate_value(
            &json!({ "error": "bad", "error_type": "TypeError" }),
            &json!({ "error": "worse", "error_type": "TypeError" }),
        );
        assert_eq!(message.cause.as_deref(), Some("error message"));
        assert_eq!(message.label(), "throw $ (value, error message)");
    }

    #[test]
    fn nan_infinity_and_negative_zero_are_numbers_not_objects() {
        // `{"$num": ...}` is how a recording holds NaN, the infinities and -0. It used to be read
        // as an object: "expected object, got float", or a walk into the marker (`$.$num`).
        let infinity_vs_float = locate_value(
            &json!({ "ok": { "$num": "Infinity" } }),
            &json!({ "ok": { "$float": "1.0" } }),
        );
        assert_eq!(infinity_vs_float.label(), "return $ (value)");
        assert_eq!(infinity_vs_float.expected_type.as_deref(), Some("float"));
        assert_eq!(infinity_vs_float.actual_type.as_deref(), Some("float"));
        let nan_vs_int = locate_value(&json!({ "ok": { "$num": "NaN" } }), &json!({ "ok": 5 }));
        assert_eq!(nan_vs_int.label(), "return $ (value)");
        assert_eq!(nan_vs_int.expected_type.as_deref(), Some("float"));
        assert_eq!(nan_vs_int.actual_type.as_deref(), Some("int"));
        let both_markers = locate_value(
            &json!({ "ok": { "$num": "Infinity" } }),
            &json!({ "ok": { "$num": "-Infinity" } }),
        );
        assert_eq!(both_markers.label(), "return $ (value)");
        // -0 and 0 compare equal as numbers, but the original returned -0: no int-vs-float cause.
        let negative_zero = locate_value(&json!({ "ok": { "$num": "-0" } }), &json!({ "ok": 0 }));
        assert_eq!(negative_zero.label(), "return $ (value)");
        assert_eq!(cause(json!({ "$num": "-0" }), json!(0)), None);
        // A `$num` the glue passed on as an object keeps its own diagnosis.
        let not_revived = locate_value(
            &json!({ "ok": { "$num": "NaN" } }),
            &json!({ "ok": { "$object": { "$num": "NaN" } } }),
        );
        assert_eq!(not_revived.label(), "return $ (marker not revived)");
        let read_as_marker = locate_value(
            &json!({ "ok": { "$object": { "$num": "NaN" } } }),
            &json!({ "ok": { "$num": "NaN" } }),
        );
        assert_eq!(read_as_marker.label(), "return $ (object read as a marker)");
        let nan_vs_object = locate_value(
            &json!({ "ok": { "$num": "NaN" } }),
            &json!({ "ok": { "x": 1 } }),
        );
        assert_eq!(nan_vs_object.label(), "return $ (type)");
        assert_eq!(nan_vs_object.expected_type.as_deref(), Some("float"));
        assert_eq!(nan_vs_object.actual_type.as_deref(), Some("object"));
    }
    #[test]
    fn groups_split_by_cause_and_keep_the_old_id_without_one() {
        let m = |args: Value, e: Value, a: Value| json!({ "fn": "f", "args": args, "expected": { "ok": e }, "actual": { "ok": a } });
        let groups = group_mismatches(&[
            m(json!([1]), json!("Ab"), json!("ab")),
            m(json!([2]), json!("Cd"), json!("cd")),
            m(json!([3]), json!("x y"), json!("x  y")),
            m(json!([4]), json!("abc"), json!("abd")),
        ]);
        assert_eq!(groups.len(), 3);
        assert_eq!(
            (groups[0].cases, groups[0].cause.as_deref()),
            (2, Some("letter case"))
        );
        assert_eq!(groups[0].label(), "f: return $ (value, letter case)");
        let plain = groups.iter().find(|g| g.cause.is_none()).unwrap();
        let at = At {
            channel: "return".into(),
            ..At::new("value")
        };
        assert_eq!(plain.id, group_id(Some("f"), &at, Some("$")));
    }

    #[test]
    fn a_group_example_shows_its_case_and_where_it_came_from() {
        let mut mismatches = vec![json!({
            "fn": "f",
            "args": ["Ab"],
            "expected": { "ok": "Ab" },
            "actual": { "ok": "ab" },
            "from": { "source": "tests", "test": "keeps Ab", "file": "t.test.ts", "line": 4 },
        })];
        let mut outcome = DiffOutcome {
            mismatches: mismatches.clone(),
            ..Default::default()
        };
        annotate(&mut outcome);
        outcome.groups = group_mismatches(&outcome.mismatches);
        assert_eq!(
            outcome.groups[0].example_line(),
            r#"e.g. f("Ab") at return $, char 0: expected "⟨A⟩b", got "⟨a⟩b" [from tests "keeps Ab" (t.test.ts:4)]"#
        );
        redact_diff(&mut outcome);
        let line = outcome.groups[0].example_line();
        assert!(line.starts_with("e.g. f case "), "{line}");
        assert!(line.ends_with("[from tests (t.test.ts:4)]"), "{line}");
        assert!(!format!("{:?}", outcome.mismatches).contains("keeps Ab"));
        mismatches[0]["args"] = json!(["x".repeat(200)]);
        let long = Group {
            example: mismatches[0].clone(),
            ..outcome.groups[0].clone()
        };
        assert!(long.example_line().contains('…'));
    }

    #[test]
    fn mismatches_get_the_source_of_their_recorded_case() {
        let dir = std::env::temp_dir().join(format!("ra-mismatch-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(crate::bridge::MANIFEST),
            json!({
                "schema": crate::bridge::SCHEMA,
                "root": ".",
                "unit": "ts",
                "language": "ts",
                "kind": "napi",
                "crate_name": "a_rs",
                "exports": []
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(crate::harness::CASES),
            concat!(
                r#"{"fn":"f","args":[1],"ok":1}"#,
                "\n",
                r#"{"fn":"f","args":[2],"kwargs":{"by":3},"ok":6,"from":{"source":"tests","line":9}}"#,
                "\n",
                r#"{"class":"C","ctor":[1],"calls":[],"results":[{"ok":true}],"from":{"source":"inputs","line":2}}"#,
                "\n",
            ),
        )
        .unwrap();
        let mut mismatches = vec![
            json!({ "fn": "f", "args": [1.0] }),
            json!({ "fn": "f", "args": [2, { "by": 3 }] }),
            json!({ "fn": "C", "args": [[1], []] }),
            json!({ "fn": "g", "args": [] }),
        ];
        attach_sources(&mut mismatches, &dir);
        let unknown = mismatches[0].get("from").cloned();
        std::fs::write(
            dir.join(crate::recording::RECORDED_FROM),
            r#"{"sources": true}"#,
        )
        .unwrap();
        attach_sources(&mut mismatches, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(unknown, None);
        assert_eq!(mismatches[0]["from"], json!({ "source": "generated" }));
        assert_eq!(
            mismatches[1]["from"],
            json!({ "source": "tests", "line": 9 })
        );
        assert_eq!(mismatches[2]["from"]["source"], "inputs");
        assert_eq!(mismatches[3].get("from"), None);
    }

    #[test]
    fn python_mismatch_uses_the_float_case_source() {
        let dir =
            std::env::temp_dir().join(format!("ra-mismatch-python-numbers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(crate::bridge::MANIFEST),
            json!({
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
            dir.join(crate::harness::CASES),
            concat!(
                r#"{"fn":"is_odd","args":[3],"ok":true,"from":{"source":"inputs","file":"inputs.jsonl","line":1}}"#,
                "\n",
                r#"{"fn":"is_odd","args":[3.0],"error":"TypeError","from":{"source":"inputs","file":"inputs.jsonl","line":2}}"#,
                "\n",
            ),
        )
        .unwrap();
        let mut mismatches = vec![json!({ "fn": "is_odd", "args": [3.0] })];
        attach_sources(&mut mismatches, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            mismatches[0]["from"],
            json!({
                "source": "inputs",
                "file": "inputs.jsonl",
                "line": 2
            })
        );
    }
}
