//! Float tolerance: numeric code (physics, statistics, graphics) rarely gives bit-identical
//! floats once ported, because the order of operations, fused multiply-add and the math library
//! differ. With a tolerance, two results still match when every number differs by at most
//! `tolerance` times the larger magnitude (absolute below 1). Integers, strings and structure
//! must still match exactly, and the same value written differently (`3` and `3.0`) is a
//! formatting difference, not rounding, so it never passes.

use anyhow::{Result, ensure};
use serde_json::Value;

pub fn check(tolerance: f64) -> Result<f64> {
    ensure!(
        tolerance.is_finite() && (0.0..1.0).contains(&tolerance),
        "--float-tolerance must be at least 0 and below 1 (e.g. 1e-9), not {tolerance}"
    );
    Ok(tolerance)
}

/// The largest tolerance that needs no explicit permission. Floats from a port of numeric code
/// differ by rounding, around 1e-9; a tolerance above this forgives real differences (0.5 lets
/// any two numbers within a factor of two match), so it must be asked for by name.
pub const LARGE: f64 = 1e-6;

/// `check`, and a value above `LARGE` only with `allow_large` (`--allow-large-tolerance`), for
/// the commands that set a tolerance on a crate.
pub fn check_bounded(tolerance: f64, allow_large: bool) -> Result<f64> {
    let tolerance = check(tolerance)?;
    ensure!(
        allow_large || tolerance <= LARGE,
        "--float-tolerance {tolerance} is above {LARGE}, which forgives differences that are not \
         rounding (every verdict then counts them as matches); use a smaller one such as 1e-9, \
         or pass --allow-large-tolerance if you mean it"
    );
    Ok(tolerance)
}

pub(crate) fn near(e: f64, a: f64, tolerance: f64) -> bool {
    // With a positive tolerance, infinity on either side would make this inf <= inf.
    // A caller that treats equal infinities or two NaNs as equal checks that separately.
    e.is_finite() && a.is_finite() && (e - a).abs() <= tolerance * e.abs().max(a.abs()).max(1.0)
}

/// The float a value holds: a JSON float, or `{"$float": "1.0"}`, which the Python driver
/// writes for a float with a whole value to keep it apart from the int `1`. Any other text
/// under that key is a dictionary of the original's own.
fn as_float(value: &Value, python: bool) -> Option<f64> {
    match value {
        Value::Number(n) if n.is_f64() => n.as_f64(),
        Value::Object(o) if python && o.len() == 1 => {
            let float: f64 = o.get("$float")?.as_str()?.parse().ok()?;
            (float.fract() == 0.0).then_some(float)
        }
        _ => None,
    }
}

/// JSON results: numbers within the tolerance, everything else equal.
pub fn values_close(expected: &Value, actual: &Value, tolerance: f64) -> bool {
    values_close_with_order(expected, actual, tolerance, true, true)
}

/// Only the Python codec uses the whole-float marker. Elsewhere a one-field
/// object named `$float` is user data and must retain its shape.
pub(crate) fn values_close_with_order(
    expected: &Value,
    actual: &Value,
    tolerance: f64,
    ignore_key_order: bool,
    python: bool,
) -> bool {
    if let (Some(x), Some(y)) = (as_float(expected, python), as_float(actual, python)) {
        return near(x, y, tolerance);
    }
    match (expected, actual) {
        (Value::Number(e), Value::Number(a)) => {
            if e == a {
                return true;
            }
            if !e.is_f64() && !a.is_f64() {
                return false;
            }
            match (e.as_f64(), a.as_f64()) {
                (Some(x), Some(y)) => x != y && near(x, y, tolerance),
                _ => false,
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len()
                && e.iter().zip(a).all(|(x, y)| {
                    values_close_with_order(x, y, tolerance, ignore_key_order, python)
                })
        }
        (Value::Object(e), Value::Object(a)) => {
            e.len() == a.len()
                && (ignore_key_order || e.keys().eq(a.keys()))
                && e.iter().all(|(k, x)| {
                    a.get(k).is_some_and(|y| {
                        values_close_with_order(x, y, tolerance, ignore_key_order, python)
                    })
                })
        }
        _ => expected == actual,
    }
}

/// Whether the character before byte `i` can continue an identifier (Unicode `XID_Continue`:
/// letters, combining marks and decimal digits of any script), with `_` only when `underscore`. A
/// byte test would miss a letter such as `é`, whose last byte is not ASCII, and read the digits
/// after it as a number of their own; the combining accent of a decomposed `é` is part of the word
/// too. `²` and `½` are numbers but not decimal digits, so a number after them is still compared,
/// as before. `i` is the position of an ASCII byte, so a boundary.
fn after_word_char(line: &str, i: usize, underscore: bool) -> bool {
    line[..i].chars().next_back().is_some_and(|c| match c {
        '_' => underscore,
        // Middle dots are `XID_Continue` but stand alone as punctuation (`·1.5`).
        '\u{b7}' | '\u{387}' => false,
        c => unicode_ident::is_xid_continue(c),
    })
}

/// Where the number that starts at byte `i` ends: a sign, digits, a fraction and an exponent.
fn number_end(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    i
}

/// A line split into number tokens and the text between them.
pub(crate) fn split_numbers(line: &str) -> (Vec<&str>, Vec<&str>) {
    let bytes = line.as_bytes();
    let (mut numbers, mut text) = (Vec::new(), Vec::new());
    let (mut i, mut last) = (0, 0);
    while i < bytes.len() {
        let starts_digit = bytes[i].is_ascii_digit();
        let starts_leading_dot = bytes[i] == b'.'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
            && (i == 0 || !(after_word_char(line, i, true) || bytes[i - 1] == b'.'));
        let starts_signed = bytes[i] == b'-'
            && (i == 0 || !after_word_char(line, i, false))
            && (bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                || (bytes.get(i + 1) == Some(&b'.')
                    && bytes.get(i + 2).is_some_and(u8::is_ascii_digit)));
        let starts = starts_digit || starts_leading_dot || starts_signed;
        if !starts {
            i += 1;
            continue;
        }
        if i > 0
            && (after_word_char(line, i, true)
                // Digits after a `.` that follows a word (`1.2.5`, `é.5`) are part of it;
                // after `0..5` or `=.5` the `.` is punctuation or starts the number.
                || (bytes[i - 1] == b'.' && after_word_char(line, i - 1, true)))
        {
            // The whole number stays in the word, its exponent too: in `e.5e-9` the `-9` is
            // not a number of its own.
            i = if starts_digit {
                number_end(bytes, i)
            } else {
                i + 1
            };
            continue;
        }
        let start = i;
        i = number_end(bytes, i);
        text.push(&line[last..start]);
        numbers.push(&line[start..i]);
        last = i;
    }
    text.push(&line[last..]);
    (numbers, text)
}

fn is_float(token: &str) -> bool {
    token.contains(['.', 'e', 'E'])
}

/// One line of output: the same text around the numbers, and each pair of numbers equal, or a
/// float within the tolerance.
pub fn line_close(expected: &str, actual: &str, tolerance: f64) -> bool {
    let (en, et) = split_numbers(expected);
    let (an, at) = split_numbers(actual);
    if et != at || en.len() != an.len() {
        return false;
    }
    en.iter().zip(&an).all(|(e, a)| {
        if e == a {
            return true;
        }
        if !is_float(e) && !is_float(a) {
            return false;
        }
        match (e.parse::<f64>(), a.parse::<f64>()) {
            (Ok(x), Ok(y)) => x != y && near(x, y, tolerance),
            _ => false,
        }
    })
}

/// A diff outcome with the mismatches that are within the tolerance counted as passed.
pub fn apply(
    outcome: crate::harness::DiffOutcome,
    tolerance: f64,
    ignore_key_order: bool,
) -> crate::harness::DiffOutcome {
    apply_for_codec(outcome, tolerance, ignore_key_order, true)
}

pub(crate) fn apply_for_codec(
    outcome: crate::harness::DiffOutcome,
    tolerance: f64,
    ignore_key_order: bool,
    python: bool,
) -> crate::harness::DiffOutcome {
    apply_with(outcome, |expected, actual| {
        values_close_with_order(expected, actual, tolerance, ignore_key_order, python)
    })
}

pub(crate) fn apply_go(
    outcome: crate::harness::DiffOutcome,
    tolerance: f64,
    ignore_key_order: bool,
    any_error_text: bool,
) -> crate::harness::DiffOutcome {
    apply_with_mismatch(outcome, |mismatch| {
        let expected = mismatch
            .get("compare_expected")
            .unwrap_or(&mismatch["expected"]);
        let actual = mismatch
            .get("compare_actual")
            .unwrap_or(&mismatch["actual"]);
        if any_error_text
            && let (Some(want), Some(got)) = (expected.get("error"), actual.get("error"))
            && !got.as_str().is_some_and(|t| t.contains("Rust panic:"))
        {
            let mut comparable = actual.clone();
            comparable["error"] = want.clone();
            return values_close_with_order(
                expected,
                &comparable,
                tolerance,
                ignore_key_order,
                false,
            );
        }
        if let Some(panic) = actual.get("panic").and_then(Value::as_str) {
            // Go's driver matches panics at the Go boundary without comparing the message.
            if panic.contains("Rust panic:") {
                return false;
            }
            if let Some(message) = expected.get("panic").filter(|value| value.is_string()) {
                let mut comparable = actual.clone();
                comparable["panic"] = message.clone();
                return values_close_with_order(
                    expected,
                    &comparable,
                    tolerance,
                    ignore_key_order,
                    false,
                );
            }
        }
        values_close_with_order(expected, actual, tolerance, ignore_key_order, false)
    })
}

fn apply_with(
    outcome: crate::harness::DiffOutcome,
    compare: impl Fn(&Value, &Value) -> bool,
) -> crate::harness::DiffOutcome {
    apply_with_mismatch(outcome, |m| compare(&m["expected"], &m["actual"]))
}

fn apply_with_mismatch(
    mut outcome: crate::harness::DiffOutcome,
    compare: impl Fn(&Value) -> bool,
) -> crate::harness::DiffOutcome {
    let before = outcome.mismatches.len();
    outcome
        .mismatches
        .retain(|m| crate::harness::missing_result(m, &outcome.missing) || !compare(m));
    let forgiven = before - outcome.mismatches.len();
    outcome.passed += forgiven;
    outcome.failed = outcome.failed.saturating_sub(forgiven);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_large_tolerance_needs_to_be_asked_for() {
        assert_eq!(check_bounded(1e-9, false).unwrap(), 1e-9);
        assert_eq!(check_bounded(1e-6, false).unwrap(), 1e-6);
        let err = check_bounded(0.5, false).unwrap_err().to_string();
        assert!(err.contains("--allow-large-tolerance"), "{err}");
        assert_eq!(check_bounded(0.5, true).unwrap(), 0.5);
        // The range check still comes first, with its own message.
        let err = check_bounded(2.0, true).unwrap_err().to_string();
        assert!(err.contains("at least 0 and below 1"), "{err}");
    }

    #[test]
    fn json_numbers_within_tolerance() {
        let t = 1e-9;
        assert!(values_close(&json!(0.30000000000000004), &json!(0.3), t));
        assert!(values_close(
            &json!({"x": [1.0000000001, 2], "n": "a"}),
            &json!({"n": "a", "x": [1.0, 2]}),
            t
        ));
        assert!(!values_close(&json!(0.31), &json!(0.3), t));
        assert!(!values_close(
            &json!(1_000_000_000_001_i64),
            &json!(1_000_000_000_000_i64),
            t
        ));
        assert!(
            !values_close(&json!(3), &json!(3.0), t),
            "formatting, not rounding"
        );
        assert!(!values_close(
            &json!("0.3"),
            &json!("0.30000000000000004"),
            t
        ));
        assert!(!values_close(&json!([1.0]), &json!([1.0, 2.0]), t));
        assert!(values_close(&json!(1e300), &json!(1.0000000000001e300), t));
        let one = json!({"$float": "1.0"});
        assert!(values_close(&one, &json!(0.9999999999999999), t));
        assert!(values_close(&one, &json!(1.0), t));
        assert!(!values_close(&json!({"$float": "0.5"}), &json!(0.5), t));
        assert!(values_close(&json!([1.0000000000000002]), &json!([one]), t));
        assert!(values_close(
            &json!({"$float": "4503599627370496.0"}),
            &json!({"$float": "4503599627370497.0"}),
            t
        ));
        assert!(!values_close(&one, &json!(1.5), t));
        assert!(!values_close(&json!({"$float": "inf"}), &json!(1.5), t));
        assert!(
            !values_close(&json!({"$float": "3.0"}), &json!(3), t),
            "formatting, not rounding"
        );
        assert!(!values_close(
            &json!({"$float": "1000000000000.0"}),
            &json!(1_000_000_000_001_i64),
            t
        ));
    }

    #[test]
    fn overflowing_text_is_not_close_to_a_finite_number() {
        for (a, b) in [("1e999", "4.0"), ("-1e999", "1e999"), ("1.5", "-2e400")] {
            assert!(!line_close(a, b, 1e-9), "{a} vs {b}");
            assert!(!line_close(b, a, 1e-9), "{b} vs {a}");
            assert!(line_close(a, a, 1e-9));
        }
    }

    #[test]
    fn output_lines_within_tolerance() {
        let t = 1e-9;
        assert!(line_close(
            "x=0.3 y=-1.5e-3",
            "x=0.30000000000000004 y=-1.5000000000001e-3",
            t
        ));
        assert!(line_close("energy 3", "energy 3.0000000000000004", t));
        assert!(!line_close("energy 3", "energy 3.0", t));
        assert!(!line_close("count 10", "count 11", t));
        assert!(!line_close("v1.2", "v1.3", t));
        assert!(!line_close("x=0.3", "y=0.3", t));
        assert!(!line_close("a 0.5", "a 0.5 0.5", t));
        assert!(line_close(
            "step-2 at 0.1",
            "step-2 at 0.10000000000000002",
            t
        ));
    }

    #[test]
    fn a_number_inside_an_identifier_is_not_compared_from_its_tail() {
        let t = 1e-9;
        // The digits belong to the identifier's text: only the tail after its first
        // digit was parsed, so `2.5` and `2.5000000001` matched within tolerance.
        assert!(
            !line_close("tool v1.2.5", "tool v1.2.5000000001", t),
            "different version text matched"
        );
        assert!(
            !line_close("item_12.5", "item_12.5000000001", t),
            "different identifier text matched"
        );
        assert!(
            !line_close("v1.2", "v1.2000000000000002", t),
            "different version text matched"
        );
        // A number next to the identifier is still compared within the tolerance.
        assert!(line_close(
            "tool v1.2.5 uses 0.3",
            "tool v1.2.5 uses 0.30000000000000004",
            t
        ));
        // A bare `.` (range punctuation, `0..5`) does not hide the number after it.
        assert!(line_close("range 0..5", "range 0..5.0000000001", t));
        assert!(!line_close("range 0..5", "range 0..6", t));
    }

    #[test]
    fn digits_after_a_non_ascii_letter_belong_to_the_identifier() {
        let t = 1e-9;
        // `é` ends in a non-ASCII byte, so a byte test read `1.5` as a number of its own and
        // forgave the difference, which `cafe1.5` already refused.
        assert!(!line_close("cafe1.5", "cafe1.5000000001", t));
        assert!(!line_close("café1.5", "café1.5000000001", t));
        assert!(!line_close("名前1.5", "名前1.5000000001", t));
        assert!(!line_close("é.5", "é.5000000001", t));
        // A number after a non-letter, or after a space, is still compared within the tolerance.
        assert!(line_close("café 1.5", "café 1.5000000001", t));
        assert!(line_close("€1.5", "€1.5000000001", t));
        // Digits after the dot of a word are part of it too, also with an exponent that would
        // bring the two tokens within the tolerance.
        assert!(!line_close("é.5", "é.5000000001e-9", t));
        assert!(!line_close("e.5", "e.5000000001e-9", t));
        assert!(line_close("range 0..5", "range 0..5.0000000001", t));
        assert!(line_close("x=.5", "x=.5000000001", t));
        // `²` and `½` are numeric but not letters: the number after them is still compared.
        assert!(line_close("m²1.5", "m²1.5000000001", t));
        assert!(line_close("½1.5", "½1.5000000001", t));
        assert!(!line_close("item_12.5", "item_12.5000000001", t));
        // A decomposed `é` (`e` and a combining accent) and a digit of another script end a word
        // as well.
        assert!(!line_close("cafe\u{301}1.5", "cafe\u{301}1.5000000001", t));
        assert!(!line_close("x\u{663}1.5", "x\u{663}1.5000000001", t));
        // The exponent of a number in a word is in the word too.
        assert!(!line_close("e.5e-9", "e.5e-9.0000000001", t));
        assert!(!line_close("v1e-9", "v1e-9.0000000001", t));
        // A middle dot is punctuation: the number after it is compared.
        assert!(line_close("·1.5", "·1.5000000001", t));
        // A subtraction after a word still compares the number.
        assert!(line_close("x-1.5", "x-1.5000000001", t));
    }

    #[test]
    fn leading_dot_floats_within_tolerance() {
        let t = 1e-9;
        assert!(line_close("x=.12345", "x=.1234500000000004", t));
        assert!(line_close("x=-.23456", "x=-.2345600000000001", t));
        assert!(line_close("x=.5e2", "x=50.0000000001", t));
        assert!(!line_close("x=.12345", "x=.12346", t));
        assert!(!line_close("v1.2", "v1.3", t));
    }

    #[test]
    fn mismatches_within_tolerance_count_as_passed() {
        let outcome = crate::harness::DiffOutcome {
            total: 4,
            passed: 1,
            failed: 3,
            missing: Vec::new(),
            mismatches: vec![
                json!({"fn": "f", "args": [1], "expected": 0.1, "actual": 0.10000000000000002}),
                json!({"fn": "f", "args": [2], "expected": {"x": 1.5}, "actual": {"x": 1.5000000000000002}}),
                json!({"fn": "f", "args": [3], "expected": 0.1, "actual": 0.2}),
            ],
            ..Default::default()
        };
        let out = apply(outcome, 1e-9, true);
        assert_eq!((out.passed, out.failed, out.mismatches.len()), (3, 1, 1));
        assert_eq!(out.mismatches[0]["args"], json!([3]));
    }

    #[test]
    fn generic_tolerance_compares_panic_fields_as_plain_strings() {
        let outcome = crate::harness::DiffOutcome {
            total: 2,
            failed: 2,
            mismatches: vec![
                json!({"expected": {"panic": "first", "value": 1.25},
                       "actual": {"panic": "second", "value": 1.2500000001}}),
                json!({"expected": {"panic": "Rust panic: text", "value": 1.25},
                       "actual": {"panic": "Rust panic: text", "value": 1.2500000001}}),
            ],
            ..Default::default()
        };
        let out = apply(outcome, 1e-9, true);
        assert_eq!((out.passed, out.failed), (1, 1));
        assert_eq!(out.mismatches[0]["actual"]["panic"], "second");
    }

    #[test]
    fn go_panic_effects_can_match_within_tolerance_but_rust_panics_cannot() {
        let outcome = crate::harness::DiffOutcome {
            total: 4,
            failed: 4,
            mismatches: vec![
                json!({"expected": {"panic": "original", "args_after": [[1.25]]},
                       "actual": {"panic": "port", "args_after": [[1.2500000001]]}}),
                json!({"expected": {"panic": "original", "args_after": [[1.25]]},
                       "actual": {"panic": "port", "args_after": [[1.26]]}}),
                json!({"expected": {"panic": "Rust panic: port"},
                       "actual": {"panic": "Rust panic: port"}}),
                json!({"expected": {"panic": "original", "stdout": "text"},
                       "actual": {"panic": "port", "stdout": ""}}),
            ],
            ..Default::default()
        };
        let out = apply_go(outcome, 1e-9, true, false);
        assert_eq!((out.passed, out.failed), (1, 3));
        assert_eq!(out.mismatches[0]["actual"]["args_after"], json!([[1.26]]));
        assert_eq!(out.mismatches[0]["actual"]["panic"], "port");
        assert_eq!(out.mismatches[1]["actual"]["panic"], "Rust panic: port");
        assert_eq!(out.mismatches[2]["actual"]["stdout"], "");
    }

    #[test]
    fn go_tolerance_uses_nil_map_normalized_comparison_values() {
        let outcome = crate::harness::DiffOutcome {
            total: 1,
            failed: 1,
            mismatches: vec![json!({
                "expected": {"ok": 1.0, "args_after": [null]},
                "actual": {"ok": 1.0000000001, "args_after": [{}]},
                "compare_expected": {"ok": 1.0, "args_after": [{}]},
                "compare_actual": {"ok": 1.0000000001, "args_after": [{}]}
            })],
            ..Default::default()
        };
        let out = apply_go(outcome, 1e-9, true, false);
        assert_eq!((out.passed, out.failed, out.mismatches.len()), (1, 0, 0));
    }

    #[test]
    fn tolerance_is_checked() {
        assert!(check(1e-9).is_ok());
        assert!(check(-1.0).is_err());
        assert!(check(f64::NAN).is_err());
        assert!(check(1.0).is_err());
    }
}
