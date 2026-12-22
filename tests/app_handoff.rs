mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const STORE: &str = r#"import json, os, sys, time
from datetime import datetime
PATH = "data/store.json"
def load():
    with open(PATH) as f:
        return json.load(f)
def save(store):
    with open(PATH, "w") as f:
        json.dump(store, f)
def quantity(value):
    return int(value)
def stamp():
    ahead = int(os.environ.get("CLOCK_AHEAD", "0"))
    return datetime.fromtimestamp(time.time() + ahead).strftime("%Y-%m-%dT%H:%M:%S.%f")
def day(text):
    # Days since the fixture's date: a weekday is the same again one run in seven.
    return "day %d" % (datetime.strptime(text, "%Y-%m-%dT%H:%M:%S.%f") - datetime(2026, 12, 1)).days
command, rest = sys.argv[1], sys.argv[2:]
store = load()
if command == "sell":
    store["stock"][rest[0]] = store["stock"].get(rest[0], 0) - int(rest[1])
    store["at"] = stamp()
    save(store)
    print("sold")
elif command == "list":
    for name, value in sorted(store["stock"].items()):
        print(name, quantity(value))
elif command == "names":
    print(" ".join(sorted(store["stock"])))
elif command == "last":
    print(store["at"], day(store["at"]))
elif command == "clock":
    print(store["at"], int(time.time()))
elif command == "version":
    print("1.0")
elif command == "send":
    import urllib.request
    body = str(quantity(store["stock"]["tea"])).encode()
    urllib.request.urlopen(os.environ["RUST_ANYTHING_HTTP_SINK"] + "/stock", body).read()
    print("sent" if store["at"] > "2026-12-01T08:00:00.000000" else "no change")
elif command == "fail":
    save({})
    sys.exit(3)
"#;

const ONCE: &str = r#"    save(store)
    seen = os.path.join(os.path.dirname(os.path.abspath(__file__)), "seen-" + rest[1])
    if rest[1] == "1" and os.path.exists(seen):
        sys.exit(4)
    open(seen, "w").close()
"#;

const INPUTS: &str = concat!(
    "{\"name\": \"list\", \"args\": [\"list\"]}\n",
    "{\"name\": \"names\", \"args\": [\"names\"]}\n",
    "{\"name\": \"last\", \"args\": [\"last\"]}\n",
    "{\"name\": \"sell-one\", \"args\": [\"sell\", \"tea\", \"1\"]}\n",
    "{\"name\": \"sell-two\", \"args\": [\"sell\", \"tea\", \"2\"]}\n",
    "{\"name\": \"sell-all\", \"args\": [\"sell\", \"tea\", \"500\"]}\n",
    "{\"name\": \"fail\", \"args\": [\"fail\"]}\n",
);

fn cli(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rust-anything"))
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap()
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn store(name: &str, inputs: &str) -> Option<PathBuf> {
    store_with(name, inputs, &[])
}

fn store_with(name: &str, inputs: &str, options: &[&str]) -> Option<PathBuf> {
    if !common::have("python3") {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("ra-app-handoff-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let unsigned = "if int(value) < 0:\n        sys.exit('invalid digit found in string')\n    return int(value)";
    for (path, text) in [
        ("store.py", STORE.to_string()),
        ("unsigned.py", STORE.replace("return int(value)", unsigned)),
        (
            "doubles.py",
            STORE.replace("return int(value)", "return int(value) * 2"),
        ),
        (
            "slow.py",
            STORE.replace("command, rest =", "time.sleep(1.1)\ncommand, rest ="),
        ),
        (
            "once.py",
            STORE
                .replacen("%S.%f\")\n", "%SZ\")\n", 1)
                .replace("    save(store)\n", ONCE),
        ),
        ("format.py", STORE.replacen("%S.%f\")\n", "%SZ\")\n", 1)),
        (
            "refuses.py",
            STORE.replace("    print(\"sold\")", "    sys.exit(4)"),
        ),
        (
            "data/store.json",
            "{\"stock\": {\"tea\": 100}, \"at\": \"2026-12-01T08:00:00.000000\"}".to_string(),
        ),
        ("inputs.jsonl", inputs.to_string()),
    ] {
        std::fs::write(dir.join(path), text).unwrap();
    }
    let args = [
        &[
            "app",
            "record",
            ".",
            "--no-traps",
            "--inputs",
            "inputs.jsonl",
            "--normalize",
            "timestamps",
            "--fresh",
            "data",
        ],
        options,
        &["--", "python3", "store.py"],
    ]
    .concat();
    let out = cli(&dir, &args);
    assert!(out.status.success(), "{}", said(&out));
    Some(dir)
}

fn handoff(repo: &Path, build: Option<&str>) -> (bool, Value) {
    let mut args = vec!["app", "handoff", ".", "--json"];
    let build = build.map(|b| format!("python3 {b}"));
    if let Some(build) = &build {
        args.extend(["--build", build]);
    }
    let out = cli(repo, &args);
    let outcome =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", said(&out)));
    (out.status.success(), outcome)
}

fn pairs(list: &Value) -> Vec<(&str, &str)> {
    let mut found: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["writer"].as_str().unwrap(), d["reader"].as_str().unwrap()))
        .collect();
    found.sort_unstable();
    found
}

fn replay(repo: &Path, build: &str) -> Output {
    cli(
        repo,
        &["app", "replay", ".", "--build", &format!("python3 {build}")],
    )
}

#[test]
fn the_original_handed_to_itself_has_no_difference() {
    let Some(repo) = store("itself", INPUTS) else {
        return;
    };
    for build in [None, Some("store.py")] {
        let (passed, outcome) = handoff(&repo, build);
        assert!(passed, "{outcome}");
        assert_eq!(outcome["states"], 3, "{outcome}");
        assert_eq!(outcome["build_reads_original"], json!([]), "{outcome}");
        assert_eq!(outcome["original_reads_build"], json!([]), "{outcome}");
        assert_eq!(outcome["writers_failed"], json!(["fail"]), "{outcome}");
        assert!(outcome["pairs"].as_u64().unwrap() >= 3, "{outcome}");
        assert_eq!(outcome["pairs"], outcome["rollback_pairs"], "{outcome}");
    }
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_reader_that_ignores_the_sign_is_caught_where_replay_passes() {
    let Some(repo) = store("unsigned", INPUTS) else {
        return;
    };
    let replayed = replay(&repo, "unsigned.py");
    assert!(replayed.status.success(), "{}", said(&replayed));
    let (passed, outcome) = handoff(&repo, Some("unsigned.py"));
    assert!(!passed, "{outcome}");
    assert_eq!(
        pairs(&outcome["build_reads_original"]),
        [("sell-all", "list")],
        "{outcome}"
    );
    assert_eq!(outcome["original_reads_build"], json!([]), "{outcome}");
    let shown = said(&cli(
        &repo,
        &["app", "handoff", ".", "--build", "python3 unsigned.py"],
    ));
    assert!(
        shown.contains("- sell-all writes, list reads: expected exit code 0, got exit code 1"),
        "{shown}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn another_time_format_is_caught_when_the_original_reads_it_back() {
    let Some(repo) = store("format", INPUTS) else {
        return;
    };
    let replayed = replay(&repo, "format.py");
    assert!(replayed.status.success(), "{}", said(&replayed));
    let (passed, outcome) = handoff(&repo, Some("format.py"));
    assert!(!passed, "{outcome}");
    assert_eq!(
        pairs(&outcome["original_reads_build"]),
        [
            ("sell-all", "last"),
            ("sell-one", "last"),
            ("sell-two", "last")
        ],
        "{outcome}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_build_that_does_not_write_and_a_recording_that_hands_nothing_over_do_not_pass() {
    let Some(repo) = store("refuses", INPUTS) else {
        return;
    };
    let (passed, outcome) = handoff(&repo, Some("refuses.py"));
    assert!(!passed, "{outcome}");
    assert_eq!(
        outcome["build_failed_to_write"],
        json!(["sell-one", "sell-two", "sell-all"]),
        "{outcome}"
    );
    std::fs::remove_dir_all(&repo).unwrap();

    for (inputs, why) in [
        (
            "{\"name\": \"names\", \"args\": [\"names\"]}\n",
            "no recorded case writes",
        ),
        (
            "{\"name\": \"names\", \"args\": [\"names\"]}\n{\"name\": \"sell\", \"args\": [\"sell\", \"tea\", \"1\"]}\n",
            "nothing was handed over",
        ),
    ] {
        let repo = store("nothing", inputs).unwrap();
        let out = cli(&repo, &["app", "handoff", "."]);
        let text = said(&out);
        assert!(!out.status.success() && text.contains(why), "{text}");
        std::fs::remove_dir_all(&repo).unwrap();
    }
}

#[test]
fn a_command_that_only_prints_another_version_now_is_not_a_reader() {
    let Some(repo) = store(
        "version",
        "{\"name\": \"version\", \"args\": [\"version\"]}\n{\"name\": \"sell\", \"args\": [\"sell\", \"tea\", \"1\"]}\n",
    ) else {
        return;
    };
    std::fs::write(
        repo.join("store.py"),
        STORE.replace("print(\"1.0\")", "print(\"1.1\")"),
    )
    .unwrap();
    let out = cli(&repo, &["app", "handoff", "."]);
    let text = said(&out);
    assert!(
        !out.status.success() && text.contains("nothing was handed over"),
        "{text}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_reader_that_also_prints_the_clock_is_compared_without_it() {
    let Some(repo) = store(
        "clock",
        &format!("{INPUTS}{{\"name\": \"clock\", \"args\": [\"clock\"]}}\n"),
    ) else {
        return;
    };
    let (passed, outcome) = handoff(&repo, Some("slow.py"));
    assert!(passed, "{outcome}");
    assert_eq!(outcome["unstable"], 0, "{outcome}");
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_value_the_reader_only_sends_is_compared() {
    let Some(repo) = store_with(
        "sends",
        &format!("{INPUTS}{{\"name\": \"send\", \"args\": [\"send\"]}}\n"),
        &["--effects", "http"],
    ) else {
        return;
    };
    let (passed, outcome) = handoff(&repo, Some("doubles.py"));
    assert!(!passed, "{outcome}");
    let sent: Vec<_> = outcome["build_reads_original"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["reader"] == "send")
        .collect();
    assert_eq!(sent.len(), 3, "{outcome}");
    assert!(
        sent.iter().all(|d| d["problems"][0]["field"] == "effects"),
        "{outcome}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_build_that_cannot_write_a_second_time_does_not_pass() {
    let Some(repo) = store(
        "once",
        "{\"name\": \"last\", \"args\": [\"last\"]}\n{\"name\": \"sell-one\", \"args\": [\"sell\", \"tea\", \"1\"]}\n",
    ) else {
        return;
    };
    let (passed, outcome) = handoff(&repo, Some("once.py"));
    assert!(!passed, "{outcome}");
    assert_eq!(
        outcome["build_failed_to_write"],
        json!(["sell-one"]),
        "{outcome}"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}
