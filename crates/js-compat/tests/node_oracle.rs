//! The crate against the Node that runs the test: generated cases go through Node
//! (`oracle/node_eval.js`, `oracle/semantics.js`) and through the crate, and every result must be
//! the same. Skipped with a note when Node 24 is not found, unless `RUST_ANYTHING_REQUIRE` names
//! `node`. The full regex run (657,180 cases) is `oracle/run-all.sh`; this is the part CI runs.

use std::io::Write;
use std::process::{Command, Stdio};

use js_compat::date::{self, Fields};
use js_compat::tz::Zone;
use js_compat::{json, number, string};
use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "../examples/oracle.rs"]
mod regex_oracle;

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/oracle");

fn node() -> Option<String> {
    let program = std::env::var("JS_COMPAT_NODE").unwrap_or_else(|_| "node".into());
    let required = std::env::var("RUST_ANYTHING_REQUIRE").is_ok_and(|list| {
        list.split(',')
            .any(|r| r.trim().eq_ignore_ascii_case("node"))
    });
    let version = Command::new(&program)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let why = match &version {
        None => format!("{program} was not found"),
        Some(v) if !v.starts_with("v24.") => {
            format!("{program} is {v}, and the oracle needs Node 24")
        }
        Some(_) => return Some(program),
    };
    assert!(
        !required,
        "node is required (RUST_ANYTHING_REQUIRE) but {why}"
    );
    eprintln!("skipped: {why}");
    None
}

fn run(program: &str, args: &[&str], tz: &str, input: &str) -> String {
    let mut child = Command::new(program)
        .args(args)
        .env("TZ", tz)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("node starts");
    let mut stdin = child.stdin.take().expect("stdin");
    let input = input.to_string();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child.wait_with_output().expect("node runs");
    writer.join().expect("writer").expect("stdin written");
    assert!(
        out.status.success(),
        "{program} {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 output")
}

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("a JSON line"))
        .collect()
}

/// Asserts that Node's and the crate's results agree, `twin` aside (see `oracle/diff.js`).
fn compare(what: &str, node: Vec<Value>, rust: Vec<Value>) {
    assert_eq!(
        node.len(),
        rust.len(),
        "{what}: Node gave {} results",
        node.len()
    );
    let mut differ = Vec::new();
    for (mut a, b) in node.into_iter().zip(rust) {
        let twin = a.as_object_mut().and_then(|o| o.remove("twin"));
        if a == b || twin.is_some_and(|t| t.get("res").is_some() && t.get("res") == b.get("res")) {
            continue;
        }
        differ.push(format!("node {a}\nrust {b}"));
    }
    assert!(
        differ.is_empty(),
        "{what}: {} differ\n{}",
        differ.len(),
        differ[..differ.len().min(10)].join("\n\n")
    );
}

#[test]
fn regex_engine_matches_node() {
    let Some(node) = node() else { return };
    let gen_js = format!("{ORACLE}/gen.js");
    let eval_js = format!("{ORACLE}/node_eval.js");
    for args in [
        &["fixed"][..],
        &["random", "1500", "1"],
        &["dense", "1500", "1"],
        &["str", "1500", "1"],
        &["classes", "100", "1"],
        &["unicode", "1500", "1"],
        &["udense", "1500", "1"],
    ] {
        let mut argv = vec![gen_js.as_str()];
        argv.extend(args);
        let cases = run(&node, &argv, "UTC", "");
        let from_node = lines(&run(&node, &["--stack-size=984", &eval_js], "UTC", &cases));
        let from_rust = lines(&cases).iter().map(regex_oracle::run_case).collect();
        compare(&format!("gen.js {}", args.join(" ")), from_node, from_rust);
    }
}

/// xorshift64*: the same cases on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn int(&mut self, lo: i64, hi: i64) -> f64 {
        (lo + self.below((hi - lo + 1) as u64) as i64) as f64
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

fn f(x: f64) -> Value {
    json!({ "f": format!("{:016x}", x.to_bits()) })
}

fn s(units: &[u16]) -> Value {
    json!(units)
}

fn bits(x: f64) -> Value {
    if x.is_nan() {
        json!("NaN")
    } else {
        json!(format!("{:016x}", x.to_bits()))
    }
}

fn num_arg(v: &Value) -> f64 {
    f64::from_bits(u64::from_str_radix(v["f"].as_str().expect("a number"), 16).expect("hex"))
}

fn str_arg(v: &Value) -> Vec<u16> {
    v.as_array()
        .expect("a string")
        .iter()
        .map(|u| u.as_u64().expect("a code unit") as u16)
        .collect()
}

fn opt_num(v: Option<&Value>) -> Option<f64> {
    v.filter(|v| !v.is_null()).map(num_arg)
}

fn u(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

const UNITS: &[u16] = &[
    0x61, 0x62, 0x41, 0x24, 0x26, 0x60, 0x27, 0x31, 0x2e, 0x20, 0xa0, 0x2028, 0xfeff, 0x180e,
    0x3a3, 0x130, 0xdf, 0x1e9e, 0x2160, 0xd83d, 0xde00, 0xdc00, 0xd800, 0x9, 0x2d,
];

fn random_string(rng: &mut Rng, max: u64) -> Vec<u16> {
    let len = rng.below(max + 1);
    (0..len)
        .map(|_| {
            if rng.chance(10) {
                rng.below(0x10000) as u16
            } else {
                *rng.pick(UNITS)
            }
        })
        .collect()
}

fn random_double(rng: &mut Rng) -> f64 {
    match rng.below(6) {
        0 => f64::from_bits(rng.next()),
        1 => rng.int(-1_000_000, 1_000_000),
        2 => rng.int(-100_000, 100_000) / 10f64.powi(rng.below(8) as i32),
        3 => rng.int(1, 9_999) * 10f64.powi(rng.int(-330, 310) as i32),
        4 => *rng.pick(&[
            0.0,
            -0.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5e-324,
            f64::MAX,
            1e21,
            1e-7,
            9007199254740993.0,
            0.1 + 0.2,
        ]),
        _ => (rng.next() >> 11) as f64 * 2f64.powi(rng.int(-80, 80) as i32),
    }
}

fn number_text(rng: &mut Rng) -> Vec<u16> {
    const FIXED: &[&str] = &[
        "",
        " ",
        "0x1F",
        "0X1f",
        "0b101",
        "0o17",
        "0x",
        "-0x1",
        "+0x1",
        "  12  ",
        "\u{a0}12\u{feff}",
        "1e",
        ".",
        "1.",
        ".5",
        "+.5",
        "-",
        "+",
        "Infinity",
        "-Infinity",
        "+Infinity",
        "infinity",
        "1_000",
        "\u{661}\u{662}",
        "1e400",
        "-1e-400",
        "0.0000001",
        "00012",
        "012",
        "0.1e+5",
        "0x1fffffffffffff1",
        "0b11111111111111111111111111111111111111111111111111111",
        "1.5",
        "1e3",
        "-0",
        "-0x10",
        "9007199254740993",
        "123456789012345678901234567890",
        "\u{2028}7",
        "\u{180e}7",
        "5\n",
        "0.5.5",
        "e5",
        "1E+21",
    ];
    match rng.below(3) {
        0 => u(rng.pick(FIXED)),
        1 => u(&number::to_string(random_double(rng))),
        _ => {
            let alphabet = u("0123456789.eE+-xXob _");
            (0..=rng.below(8)).map(|_| *rng.pick(&alphabet)).collect()
        }
    }
}

fn random_time(rng: &mut Rng) -> f64 {
    match rng.below(5) {
        0 => rng.int(-8_640_000_000_000_000, 8_640_000_000_000_000),
        1 | 2 => rng.int(-2_500_000_000_000, 2_300_000_000_000),
        3 => rng.int(-62_200_000_000_000, -62_000_000_000_000),
        _ => *rng.pick(&[
            f64::NAN,
            8.64e15,
            -8.64e15,
            8.64e15 + 1.0,
            -8.64e15 - 1.0,
            0.0,
            -1.0,
            0.5,
            -0.5,
        ]),
    }
}

fn date_part(rng: &mut Rng, lo: i64, hi: i64) -> f64 {
    match rng.below(20) {
        0 => f64::NAN,
        1 => rng.int(lo * 4, hi * 4) + 0.5,
        2 => *rng.pick(&[f64::INFINITY, 1e7, -1e7, 1e9]),
        _ => rng.int(lo, hi),
    }
}

fn date_args(rng: &mut Rng) -> Vec<f64> {
    let year = match rng.below(4) {
        0 => rng.int(0, 99),
        1 => *rng.pick(&[
            -271_821.0,
            275_760.0,
            1_000_000.0,
            -1_000_001.0,
            1.0,
            9999.0,
        ]),
        _ => rng.int(-300, 3000),
    };
    vec![
        year,
        date_part(rng, -30, 40),
        date_part(rng, -40, 70),
        date_part(rng, -30, 50),
        date_part(rng, -100, 160),
        date_part(rng, -100, 160),
        date_part(rng, -2000, 3000),
    ]
}

/// Optional trailing arguments, as a JS call passes a prefix of them.
fn prefix(rng: &mut Rng, all: Vec<f64>) -> Vec<Value> {
    let keep = rng.below(all.len() as u64 + 1) as usize;
    (0..all.len())
        .map(|i| if i < keep { f(all[i]) } else { Value::Null })
        .collect()
}

fn cases(rng: &mut Rng) -> Vec<(&'static str, Vec<Value>)> {
    let mut out = Vec::new();
    for _ in 0..600 {
        out.push(("String", vec![f(random_double(rng))]));
        out.push(("Number", vec![s(&number_text(rng))]));
        out.push(("mathRound", vec![f(random_double(rng))]));
    }
    for _ in 0..300 {
        let big = if rng.chance(50) {
            number_text(rng)
        } else {
            u(&rng.int(-1_000_000_000, 1_000_000_000).to_string())
        };
        out.push(("BigInt", vec![s(&big)]));
        let digits: String = (0..=rng.below(25))
            .map(|_| char::from(b'0' + rng.below(10) as u8))
            .collect();
        let sign = if rng.chance(30) { "-" } else { "" };
        out.push((
            "compareBig",
            vec![s(&u(&format!("{sign}{digits}"))), f(random_double(rng))],
        ));
        let x = f64::from_bits(rng.next() >> 1).abs();
        if x.is_finite() && x >= 1e21 {
            let x = if rng.chance(50) { -x } else { x };
            out.push(("toLocaleNoGrouping", vec![f(x)]));
        }
    }
    for _ in 0..400 {
        let a = random_string(rng, 8);
        let b = random_string(rng, 2);
        let rep = random_string(rng, 4);
        let len = a.len() as i64;
        let index = |rng: &mut Rng| match rng.below(8) {
            0 => f64::NAN,
            1 => *rng.pick(&[f64::INFINITY, f64::NEG_INFINITY, 1e300]),
            2 => rng.int(-len - 2, len + 2) + 0.5,
            _ => rng.int(-len - 2, len + 2),
        };
        let start = index(rng);
        let end = if rng.chance(30) {
            Value::Null
        } else {
            f(index(rng))
        };
        out.push(("slice", vec![s(&a), f(start), end]));
        out.push(("indexOf", vec![s(&a), s(&b), f(rng.int(0, len + 2))]));
        out.push(("lastIndexOf", vec![s(&a), s(&b)]));
        let pad = match rng.below(6) {
            0 => *rng.pick(&[f64::NAN, -3.0, f64::INFINITY, 6e8, 536_870_889.0]),
            _ => rng.int(-2, 14) + if rng.chance(20) { 0.7 } else { 0.0 },
        };
        out.push((
            if rng.chance(50) { "padStart" } else { "padEnd" },
            vec![s(&a), f(pad), s(&b)],
        ));
        let count = match rng.below(6) {
            0 => *rng.pick(&[f64::NAN, -1.0, -0.5, f64::INFINITY, 1e9, 2.9]),
            _ => rng.int(0, 5),
        };
        out.push(("repeat", vec![s(&a), f(count)]));
        out.push(("split", vec![s(&a), s(&b)]));
        out.push(("trim", vec![s(&a)]));
        out.push(("toLowerCase", vec![s(&a)]));
        out.push(("replace", vec![s(&a), s(&b), s(&rep)]));
        out.push(("replaceAll", vec![s(&a), s(&b), s(&rep)]));
        out.push(("codePoints", vec![s(&a)]));
    }
    for _ in 0..1500 {
        out.push(("toLowerCase", vec![s(&[rng.below(0x10000) as u16])]));
    }
    for text in ["ΟΔΟΣ", "ΣΑ Σ", "AΣ.", "AΣb", "A\u{345}Σ", "İSTANBUL", "ẞ"] {
        out.push(("toLowerCase", vec![s(&u(text))]));
    }
    out.push(("toLowerCase", vec![s(&[0x391, 0x3a3, 0xd800])]));
    for _ in 0..200 {
        let n = rng.below(140);
        let items: Vec<u64> = (0..n).map(|_| rng.below(20)).collect();
        let kinds: &[u64] = &[0, 1, 2, 3, 4, 5];
        out.push(("sort", vec![json!(items), json!(rng.pick(kinds))]));
    }
    out
}

fn date_cases(rng: &mut Rng) -> Vec<(&'static str, Vec<Value>)> {
    let mut out = Vec::new();
    for _ in 0..250 {
        out.push(("dateLocal", date_args(rng).into_iter().map(f).collect()));
        out.push((
            "dateFromNumber",
            vec![f(random_time(rng) + if rng.chance(20) { 0.25 } else { 0.0 })],
        ));
        let t = random_time(rng);
        out.push(("dateFields", vec![f(t)]));
        out.push(("dateUtcFields", vec![f(t)]));
        out.push(("toISOString", vec![f(t)]));
        out.push(("enUsParts", vec![f(t)]));
        let mut args = vec![f(random_time(rng))];
        let year = date_args(rng);
        args.extend(
            prefix(rng, vec![year[0], year[1], year[2]])
                .into_iter()
                .enumerate()
                .map(|(i, v)| if i == 0 && v.is_null() { f(year[0]) } else { v }),
        );
        out.push(("setFullYear", args));
        let mut args = vec![f(random_time(rng))];
        let time = date_args(rng);
        args.extend(
            prefix(rng, time[3..].to_vec())
                .into_iter()
                .enumerate()
                .map(|(i, v)| if i == 0 && v.is_null() { f(time[3]) } else { v }),
        );
        out.push(("setHours", args));
    }
    out
}

fn comparator(kind: u64, a: f64, b: f64) -> f64 {
    match kind {
        0 => a - b,
        1 => b - a,
        2 => ((a * 7.0 + b * 3.0) % 5.0) - 2.0,
        3 => {
            if a % 3.0 == 0.0 {
                f64::NAN
            } else {
                a - b
            }
        }
        4 => 1.0,
        _ => -1.0,
    }
}

fn units_list<T: AsRef<[u16]>>(items: &[T]) -> Value {
    Value::Array(items.iter().map(|x| s(x.as_ref())).collect())
}

fn fields(f: Fields) -> Value {
    json!([
        bits(f.year),
        bits(f.month),
        bits(f.date),
        bits(f.hours),
        bits(f.minutes),
        bits(f.seconds),
        bits(f.milliseconds)
    ])
}

fn err(kind: &str, message: &str) -> Value {
    json!({ "err": [kind, message] })
}

fn js_err(e: js_compat::error::JsError) -> Value {
    err(&format!("{:?}", e.kind), &e.message)
}

fn eval(zone: &Zone, op: &str, a: &[Value]) -> Value {
    let n = |i: usize| num_arg(&a[i]);
    let st = |i: usize| str_arg(&a[i]);
    let r = match op {
        "String" => s(&u(&number::to_string(n(0)))),
        "Number" => bits(number::string_to_number(&st(0))),
        "BigInt" => match number::string_to_bigint(&st(0)) {
            Ok(b) => s(&u(&b.to_string())),
            Err(e) => return js_err(e),
        },
        "compareBig" => {
            let big =
                number::Numeric::Big(String::from_utf16_lossy(&st(0)).parse().expect("digits"));
            let x = number::Numeric::Num(n(1));
            json!([big.lt(&x), big.gt(&x)])
        }
        "slice" => s(&string::slice_f(&st(0), n(1), opt_num(a.get(2)))),
        "indexOf" => json!(string::index_of_from(&st(0), &st(1), n(2) as usize)),
        "lastIndexOf" => json!(string::last_index_of(&st(0), &st(1))),
        "padStart" | "padEnd" => {
            let pad = if op == "padStart" {
                string::pad_start
            } else {
                string::pad_end
            };
            match pad(&st(0), n(1), &st(2)) {
                Ok(out) => s(&out),
                Err(e) => return js_err(e),
            }
        }
        "repeat" => match string::repeat(&st(0), n(1)) {
            Ok(out) => s(&out),
            Err(e) => return js_err(e),
        },
        "split" => units_list(&string::split(&st(0), &st(1))),
        "toLowerCase" => s(&string::to_lower(&st(0))),
        "trim" => s(string::trim(&st(0))),
        "replace" => s(&string::replace_str(&st(0), &st(1), &st(2))),
        "replaceAll" => s(&string::replace_all_str(&st(0), &st(1), &st(2))),
        "codePoints" => units_list(&string::code_points(&st(0))),
        "toLocaleNoGrouping" => s(&number::to_locale_string_no_grouping(n(0))),
        "mathRound" => bits(json::math_round(n(0))),
        "sort" => {
            let mut items: Vec<f64> = a[0]
                .as_array()
                .expect("items")
                .iter()
                .map(|x| x.as_f64().expect("int"))
                .collect();
            let kind = a[1].as_u64().expect("comparator");
            json::sort(&mut items, |x, y| comparator(kind, *x, *y));
            json!(items.iter().map(|x| *x as u64).collect::<Vec<_>>())
        }
        "dateLocal" => bits(date::new_local_in(
            zone,
            n(0),
            n(1),
            n(2),
            n(3),
            n(4),
            n(5),
            n(6),
        )),
        "dateFromNumber" => bits(date::from_number(n(0))),
        "dateFields" => fields(date::local_in(zone, date::from_number(n(0)))),
        "dateUtcFields" => fields(date::utc(date::from_number(n(0)))),
        "setFullYear" => bits(date::set_full_year_in(
            zone,
            date::from_number(n(0)),
            n(1),
            opt_num(a.get(2)),
            opt_num(a.get(3)),
        )),
        "setHours" => bits(date::set_hours_in(
            zone,
            date::from_number(n(0)),
            n(1),
            opt_num(a.get(2)),
            opt_num(a.get(3)),
            opt_num(a.get(4)),
        )),
        "toISOString" => match date::to_iso_string(date::from_number(n(0))) {
            Some(iso) => s(&u(&iso)),
            None => return err("RangeError", "Invalid time value"),
        },
        "enUsParts" => match date::en_us_parts_in(zone, date::from_number(n(0))) {
            Ok((m, d, y)) => json!([m, d, y]),
            Err(e) => return js_err(e),
        },
        other => panic!("unknown op {other}"),
    };
    json!({ "r": r })
}

fn check(node: &str, tz: &str, what: &str, cases: Vec<(&'static str, Vec<Value>)>) {
    let zone = Zone::named(tz.as_bytes()).expect("a zone ICU knows");
    let input: String = cases
        .iter()
        .enumerate()
        .map(|(id, (op, a))| format!("{}\n", json!({ "id": id, "op": op, "a": a })))
        .collect();
    let from_node = lines(&run(node, &[&format!("{ORACLE}/semantics.js")], tz, &input))
        .into_iter()
        .map(|mut v| {
            v.as_object_mut().expect("a result").remove("id");
            v
        })
        .collect::<Vec<_>>();
    let from_rust = cases.iter().map(|(op, a)| eval(&zone, op, a)).collect();
    compare(&format!("{what} in {tz}"), from_node, from_rust);
}

#[test]
fn strings_numbers_and_json_helpers_match_node() {
    let Some(node) = node() else { return };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    check(&node, "UTC", "strings and numbers", cases(&mut rng));
}

#[test]
fn dates_match_node_in_several_zones() {
    let Some(node) = node() else { return };
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for tz in [
        "UTC",
        "America/New_York",
        "Europe/Berlin",
        "Asia/Kolkata",
        "Australia/Lord_Howe",
        "America/Sao_Paulo",
        "Asia/Tehran",
    ] {
        check(&node, tz, "dates", date_cases(&mut rng));
    }
}
