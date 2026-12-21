mod common;

use std::path::Path;

use rust_anything::analyze::{Bridge, Report, Status, UnitReport, analyze};
use rust_anything::risks::Risk;

fn mini() -> Report {
    analyze(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini")).unwrap()
}

fn unit<'r>(report: &'r Report, id: &str) -> &'r UnitReport {
    report
        .units
        .iter()
        .find(|u| u.id == id)
        .unwrap_or_else(|| panic!("no unit {id}"))
}

#[test]
fn detects_manifestless_typescript_modules_and_defaults_to_typescript_when_empty() {
    use rust_anything::lang::Lang;
    let root = std::env::temp_dir().join(format!(
        "rust-anything-detect-modules-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let empty = Lang::detect(&root);
    std::fs::create_dir(root.join("generated.java")).unwrap();
    std::fs::write(root.join("main.mts"), "export function main() {}").unwrap();
    std::fs::write(root.join("util.cts"), "export function util() {}").unwrap();
    let modules = analyze(&root);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(empty, Lang::Ts);
    assert_eq!(modules.unwrap().summary.source_files, 2);
}

#[test]
fn groups_files_into_units_and_skips_fixtures() {
    let report = mini();
    let ids: Vec<&str> = report.units.iter().map(|u| u.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "packages/a/src/fs.ts",
            "packages/a/src/parse/",
            "packages/a/src/svelte.ts",
            "packages/a/src/util.ts",
            "packages/a/src/view/",
            "packages/b/src/index.ts",
        ]
    );
    assert_eq!(unit(&report, "packages/a/src/parse/").files.len(), 2);
    assert_eq!(report.summary.test_files, 1);
}

#[test]
fn resolves_imports_into_waves_and_credits_tests() {
    let report = mini();
    let util = unit(&report, "packages/a/src/util.ts");
    assert_eq!(util.wave, 0);
    assert_eq!(util.direct_tests, 1);
    assert_eq!(util.fan_in, 2);
    let fs = unit(&report, "packages/a/src/fs.ts");
    assert_eq!(fs.wave, 1);
    assert_eq!(fs.internal_deps, ["packages/a/src/util.ts"]);
    assert_eq!(
        unit(&report, "packages/b/src/index.ts").workspace_deps,
        ["a"]
    );
}

#[test]
fn finds_risks_with_locations() {
    let report = mini();
    let util = unit(&report, "packages/a/src/util.ts");
    let regex = util
        .risks
        .iter()
        .find(|r| r.risk == Risk::RegexSyntax)
        .unwrap();
    assert_eq!(regex.samples, ["packages/a/src/util.ts:1"]);
    assert!(util.risks.iter().any(|r| r.risk == Risk::StringOffsets));
}

#[test]
fn risk_samples_are_distinct_lines() {
    let root = std::env::temp_dir().join(format!("ra-distinct-samples-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/f.ts"),
        "export function f(s: string): string {\n\
         \x20 return s.slice(1) + s.slice(2) + s.substring(3)\n\
         }\n\
         export function g(s: string): number {\n\
         \x20 return s.indexOf(\"x\")\n\
         }\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let f = report
        .units
        .iter()
        .find(|u| u.id.ends_with("f.ts"))
        .unwrap();
    let offsets = f
        .risks
        .iter()
        .find(|r| r.risk == Risk::StringOffsets)
        .unwrap();
    // Three hits on line 2 must not use up every sample slot and hide line 5.
    assert_eq!(offsets.count, 4);
    assert_eq!(offsets.samples, ["src/f.ts:2", "src/f.ts:5"]);
}

#[test]
fn runtime_apis_a_port_must_reproduce_are_risks() {
    let root = std::env::temp_dir().join(format!("ra-runtime-apis-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/apis.ts"),
        "export const words = (s: string) => [...new Intl.Segmenter('und', { granularity: 'word' }).segment(s)]\n\
         export const when = (s: string) => Date.parse(s)\n\
         export const host = (u: string) => new URL(u).host\n",
    )
    .unwrap();
    // Look-alikes that need no runtime semantics: a path, an epoch number, the clock.
    std::fs::write(
        root.join("src/plain.ts"),
        "import * as path from 'node:path'\n\
         export const clean = (p: string) => path.normalize(p)\n\
         export const epoch = () => new Date(0)\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let samples = |id: &str, risk: Risk| {
        unit(&report, id)
            .risks
            .iter()
            .find(|r| r.risk == risk)
            .map(|r| r.samples.clone())
    };
    let apis = "src/apis.ts";
    assert_eq!(
        samples(apis, Risk::Intl),
        Some(vec!["src/apis.ts:1".to_string()])
    );
    assert_eq!(
        samples(apis, Risk::DateParsing),
        Some(vec!["src/apis.ts:2".to_string()])
    );
    assert_eq!(
        samples(apis, Risk::WebApis),
        Some(vec!["src/apis.ts:3".to_string()])
    );
    for risk in [Risk::Intl, Risk::DateParsing, Risk::WebApis] {
        assert_eq!(samples("src/plain.ts", risk), None, "{risk:?}");
    }
}

/// #1050: generated strings almost never get past `JSON.parse(atob(raw))`, so `analyze` names
/// the parameter, the call and where it is.
#[test]
fn a_parameter_decoded_inside_is_listed_per_function() {
    let root = std::env::temp_dir().join(format!("ra-decoded-param-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/payload.ts"),
        "export function payloadDate(raw: string): string | null {\n  \
         try {\n    \
         const at = JSON.parse(Buffer.from(raw, \"base64url\").toString(\"utf8\")).at;\n    \
         const ms = Date.parse(at);\n    \
         return Number.isFinite(ms) ? new Date(ms).toISOString() : null;\n  \
         } catch { return null; }\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/build.ts"),
        "export function build(at: string): string {\n  return JSON.stringify({ at })\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/query.ts"),
        "export function query(raw: string) { return new URLSearchParams(raw).get('a') }\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let decoded = |id: &str| -> Vec<String> {
        unit(&report, id)
            .notes
            .iter()
            .filter(|n| n.contains("is decoded inside"))
            .cloned()
            .collect()
    };
    assert_eq!(
        decoded("src/query.ts"),
        [
            "query: `raw` is decoded inside (new URLSearchParams(raw), src/query.ts:1): \
          generated strings may miss cases that depend on the decoded content. \
          Record real payloads with `--inputs`."
        ]
    );
    assert_eq!(
        decoded("src/payload.ts"),
        ["payloadDate: `raw` is decoded inside \
          (JSON.parse(Buffer.from(raw, \"base64url\").toString(\"utf8\")), src/payload.ts:3): \
          generated strings may miss cases that depend on the decoded content. \
          Record real payloads with `--inputs`."]
    );
    assert!(decoded("src/build.ts").is_empty());
}

#[test]
fn a_unit_that_stays_in_the_original_still_counts_its_exports() {
    let report = mini();
    let svelte = unit(&report, "packages/a/src/svelte.ts");
    // `compileComponent` is exported, and blocked or kept is a decision about the unit, not
    // a reason to say it exports nothing.
    assert_eq!(svelte.status, Status::Blocked);
    assert!(svelte.exports >= 1, "exports: {}", svelte.exports);
    assert!(!report.start_here.iter().any(|id| id.ends_with("svelte.ts")));
    let json = serde_json::to_value(&report).unwrap();
    let in_json = json["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == "packages/a/src/svelte.ts")
        .unwrap();
    assert!(in_json["exports"].as_u64().unwrap() >= 1, "{in_json}");
}

#[test]
fn the_exports_of_a_component_are_counted_from_its_script() {
    let root = std::env::temp_dir().join(format!("ra-sfc-exports-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("package.json"), r#"{"name":"ui"}"#).unwrap();
    std::fs::write(
        root.join("src/Card.vue"),
        "<template>\n  <div class=\"card\" :id=\"id\">{{ title }}</div>\n</template>\n\n\
         <script lang=\"ts\">\nexport function label(a: number): string {\n  return String(a)\n}\n\
         </script>\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let exports: Vec<(&str, usize)> = report
        .units
        .iter()
        .map(|u| (u.id.as_str(), u.exports))
        .collect();
    assert_eq!(
        exports.iter().map(|(_, n)| n).sum::<usize>(),
        1,
        "{exports:?}"
    );
}

#[test]
fn picks_status_and_bridge() {
    let report = mini();
    let fs = unit(&report, "packages/a/src/fs.ts");
    assert_eq!((fs.status, fs.bridge), (Status::Ready, Bridge::NapiRs));
    let view = unit(&report, "packages/a/src/view/");
    assert_eq!((view.status, view.bridge), (Status::Keep, Bridge::KeepInJs));
    assert_eq!(
        unit(&report, "packages/a/src/svelte.ts").status,
        Status::Blocked
    );
    // `b` uses no Node API, so its code can run anywhere.
    assert_eq!(
        unit(&report, "packages/b/src/index.ts").bridge,
        Bridge::WasmBindgen
    );
    let order: Vec<(&str, usize)> = report
        .packages
        .iter()
        .map(|p| (p.name.as_str(), p.order))
        .collect();
    assert_eq!(order, [("a", 1), ("b", 2)]);
    assert!(!report.start_here.is_empty());
    assert!(
        !report
            .start_here
            .iter()
            .any(|id| id.ends_with("svelte.ts") || id.ends_with("view/"))
    );
}

#[test]
fn python_packages_match_dependencies_by_normalized_name() {
    let root =
        std::env::temp_dir().join(format!("rust-anything-python-names-{}", std::process::id()));
    let package = |dir: &str, toml: &str| {
        std::fs::create_dir_all(root.join(dir).join(dir)).unwrap();
        std::fs::write(root.join(dir).join("pyproject.toml"), toml).unwrap();
        std::fs::write(
            root.join(dir).join(dir).join("__init__.py"),
            "def f():\n    return 1\n",
        )
        .unwrap();
    };
    package(
        "app",
        "[project]\nname = \"app\"\ndependencies = [\"core_lib>=1\"]\n",
    );
    package("core", "[project]\nname = \"Core_Lib\"\n");
    let report = analyze(&root);
    std::fs::remove_dir_all(&root).unwrap();
    let packages: Vec<(&str, Vec<String>, usize)> = report
        .as_ref()
        .unwrap()
        .packages
        .iter()
        .map(|p| (p.name.as_str(), p.workspace_deps.clone(), p.order))
        .collect();
    assert_eq!(
        packages,
        [
            ("core-lib", vec![], 1),
            ("app", vec!["core-lib".to_string()], 2)
        ]
    );
}

#[test]
fn numpy_array_parameters_are_flagged() {
    let root = std::env::temp_dir().join(format!("rust-anything-ndarray-{}", std::process::id()));
    std::fs::create_dir_all(root.join("arrkit")).unwrap();
    std::fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"arrkit\"\ndependencies = [\"numpy\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("arrkit/__init__.py"),
        "import numpy as np\n\ndef scale(a: np.ndarray, k: float) -> np.ndarray:\n    return a * k\n",
    )
    .unwrap();
    let report = analyze(&root);
    std::fs::remove_dir_all(&root).unwrap();
    let json = serde_json::to_string(&report.unwrap()).unwrap();
    assert!(json.contains("array-parameters"), "{json}");
}

#[test]
fn a_c_unit_depends_on_what_its_own_header_includes() {
    let root = std::env::temp_dir().join(format!("rust-anything-c-header-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    for (name, text) in [
        ("src/a.c", "#include \"a.h\"\nint a(void) { return b(); }\n"),
        ("src/a.h", "#pragma once\n#include \"b.h\"\nint a(void);\n"),
        ("src/b.c", "#include \"b.h\"\nint b(void) { return 42; }\n"),
        ("src/b.h", "#pragma once\nint b(void);\n"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let report = rust_anything::analyze::analyze_lang(&root, rust_anything::lang::Lang::C).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let a = unit(&report, "src/a.c");
    assert_eq!(a.internal_deps, ["src/b.c"], "{:?}", a.internal_deps);
    assert!(a.wave > unit(&report, "src/b.c").wave);
}

#[test]
fn a_language_the_folder_lacks_is_an_error_not_an_empty_plan() {
    use rust_anything::analyze::analyze_lang;
    use rust_anything::lang::Lang;
    let mini = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini");
    let err = analyze_lang(&mini, Lang::Python).unwrap_err().to_string();
    assert!(err.contains("no Python source files"), "{err}");
    assert!(err.contains("TypeScript/JavaScript"), "{err}");
    // Issue #1206: one sentence, ending with the fix, and the mixed-folder note not repeated.
    assert_eq!(err.matches("no Python source").count(), 1, "{err}");
    assert!(err.ends_with(": drop --lang, or pass --lang ts"), "{err}");
    // The hint is the value the CLI accepts, not the file extension: C# is `csharp`, not `cs`.
    let csharp = analyze_lang(&mini, Lang::Csharp).unwrap_err().to_string();
    assert!(csharp.ends_with("--lang ts"), "{csharp}");
    let powershell = analyze_lang(&mini, Lang::Powershell)
        .unwrap_err()
        .to_string();
    assert!(powershell.ends_with("--lang ts"), "{powershell}");
    assert!(!err.contains("passing `--lang` picks another"), "{err}");
    assert!(analyze_lang(&mini, Lang::Ts).is_ok());
    for (fixture, flag) in [
        ("python", "python"),
        ("csharp", "csharp"),
        ("kotlin", "kotlin"),
    ] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture);
        let err = analyze_lang(&dir, Lang::Go).unwrap_err().to_string();
        assert!(
            err.ends_with(&format!(": drop --lang, or pass --lang {flag}")),
            "{err}"
        );
    }

    // A folder that is empty in its own detected language still gets its (empty) plan.
    let empty = std::env::temp_dir().join(format!("ra-lang-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    let plan = analyze(&empty);
    std::fs::remove_dir_all(&empty).unwrap();
    assert_eq!(plan.unwrap().summary.source_files, 0);

    let root = std::env::temp_dir().join(format!("ra-lang-cases-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    // UI files are the language too: a Go module whose TypeScript is only a React frontend.
    write("go.mod", "module example.com/app\n\ngo 1.22\n");
    write("web/App.tsx", "export function App() { return <div />; }\n");
    assert_eq!(Lang::detect(&root), Lang::Go);
    let frontend = analyze_lang(&root, Lang::Ts);
    // Python files hidden by ignore rules: the error keeps analyze's reason for the empty plan.
    write(".ignore", "py/\n");
    write("py/tool.py", "def tool():\n    return 1\n");
    let hidden = analyze_lang(&root, Lang::Python);
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(frontend.unwrap().summary.ui_files, 1);
    let err = hidden.unwrap_err().to_string();
    assert!(err.contains("no Python source files"), "{err}");
    assert!(
        err.contains("1 Python file under") && err.contains("is excluded by ignore rules"),
        "{err}"
    );
}

#[test]
fn analyze_on_an_empty_folder_warns_and_omits_language_and_order_by_package() {
    use rust_anything::lang::Lang;
    let empty = std::env::temp_dir().join(format!("ra-analyze-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();

    assert_eq!(Lang::detect_optional(&empty), None);
    assert_eq!(Lang::detect(&empty), Lang::Ts);

    let report = rust_anything::analyze::analyze(&empty).unwrap();
    assert_eq!(report.summary.source_files, 0);
    assert_eq!(report.units.len(), 0);
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("no source files of a supported language")),
        "{:?}",
        report.warnings
    );

    let md = rust_anything::report::markdown(&report, "empty");
    assert!(md.starts_with("# Rust migration plan: empty\n"), "{md}");
    assert!(!md.contains("# Rust migration plan: empty ("), "{md}");
    assert!(
        md.contains(
            "no source files of a supported language (TS/JS, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell, Swift)"
        ),
        "{md}"
    );
    assert!(!md.contains("Order by package"), "{md}");

    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn json_output_is_versioned() {
    let json = serde_json::to_value(mini()).unwrap();
    assert_eq!(json["schema"], "rust-anything/analyze@1");
    assert_eq!(json["units"][0]["status"], "ready");
    assert_eq!(json["units"][0]["bridge"], "napi-rs");
}

fn whole(dir: &str) -> rust_anything::whole_app::WholeApp {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(dir);
    let report = analyze(&root).unwrap();
    rust_anything::whole_app::whole_app(&root, &report)
}

#[test]
fn whole_app_finds_the_shape_and_entry_points_in_every_language() {
    let cases = [
        ("cli/ts", "cli", "tcli.js"),
        ("cli/python", "cli", "tcli.py"),
        ("cli/c", "cli", "tcli.c"),
        ("cli/go", "cli", "main.go"),
        ("cli/ruby", "cli", "tcli.rb"),
        ("cli/java", "cli", "Tcli.java"),
        ("cli/php", "cli", "tcli.php"),
        ("cli/csharp", "cli", "tcli"),
        ("http/ts", "server", "server.js"),
        ("http/python", "server", "server.py"),
        ("http/c", "server", "server.c"),
        ("http/go", "server", "main.go"),
        ("http/ruby", "server", "server.rb"),
        ("http/java", "server", "Server.java"),
        ("http/php", "server", "server.php"),
        ("http/csharp", "server", "server"),
        ("go", "cli", "cmd/strkit"),
        ("c", "cli", "src/main.c"),
        ("mini", "library", "a"),
        ("python", "library", "textkit"),
        ("ruby", "library", "textkit"),
        ("java", "library", "textkit"),
        ("php", "library", "acme/textkit"),
        ("csharp", "library", "Acme.Textkit"),
    ];
    for (dir, shape, path) in cases {
        let w = whole(dir);
        assert_eq!(w.shape, shape, "{dir}: {:?}", w.entry_points);
        assert!(
            w.entry_points
                .iter()
                .any(|e| e.path.ends_with(path) || e.name.as_deref() == Some(path)),
            "{dir}: {:?}",
            w.entry_points
        );
        assert_eq!(w.decisions[0].topic, "shape");
        assert!(
            w.dependencies.iter().all(|d| d.fit != "unknown"),
            "{dir}: {:?}",
            w.dependencies
        );
    }
}

#[test]
fn php_units_resolve_psr4_imports_and_map_composer_packages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, rust_anything::lang::Lang::Php);
    let slug = report
        .units
        .iter()
        .find(|u| u.files.iter().any(|f| f.ends_with("Slug.php")))
        .unwrap();
    assert_eq!(slug.bridge, Bridge::PhpFfi);
    let ascii = report
        .units
        .iter()
        .find(|u| u.files.iter().any(|f| f.ends_with("Ascii.php")))
        .unwrap();
    assert!(slug.wave > ascii.wave, "Slug imports Ascii: {slug:?}");
    let w = rust_anything::whole_app::whole_app(&root, &report);
    let carbon = w
        .dependencies
        .iter()
        .find(|d| d.name == "nesbot/carbon")
        .unwrap();
    assert!(carbon.declared);
    assert_eq!(carbon.fit, "good");
    assert!(
        w.dependencies
            .iter()
            .all(|d| d.name != "php" && !d.name.starts_with("ext-"))
    );
}

#[test]
fn whole_app_lists_declared_dependencies_keeps_and_decisions() {
    let python = whole("python");
    let requests = python
        .dependencies
        .iter()
        .find(|d| d.name == "requests")
        .unwrap();
    assert!(requests.declared);
    assert_eq!(requests.fit, "good");

    let mini = whole("mini");
    let topics: Vec<&str> = mini.decisions.iter().map(|d| d.topic.as_str()).collect();
    assert!(topics.contains(&"keep packages/a/src/view/"), "{topics:?}");
    assert!(
        topics.contains(&"blocked packages/a/src/svelte.ts"),
        "{topics:?}"
    );
    assert!(topics.contains(&"dependency svelte"), "{topics:?}");
    assert!(mini.decisions.iter().all(|d| !d.recommendation.is_empty()));
    let ids: Vec<&str> = mini.decisions.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids[..3], ["D1", "D2", "D3"]);
}

#[test]
fn whole_app_ports_units_that_import_each_other_as_one_piece() {
    let root = std::env::temp_dir().join(format!("rust-anything-tangled-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("package.json"), r#"{"name":"tangled"}"#).unwrap();
    std::fs::write(
        root.join("src/ping.ts"),
        "import { pong } from './pong'\nexport function ping(n: number): number { return n > 0 ? pong(n - 1) : 0 }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/pong.ts"),
        "import { ping } from './ping'\nexport function pong(n: number): number { return n > 0 ? ping(n - 1) : 1 }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/leaf.ts"),
        "export function leaf(s: string): string { return s.trim() }\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let w = rust_anything::whole_app::whole_app(&root, &report);
    let tangled: Vec<&Vec<String>> = w
        .pieces
        .iter()
        .filter(|p| p.tangled)
        .map(|p| &p.units)
        .collect();
    assert_eq!(
        tangled,
        [&vec!["src/ping.ts".to_string(), "src/pong.ts".to_string()]]
    );
    assert_eq!(w.pieces.len(), 2);
    assert!(w.decisions.iter().any(|d| d.topic == "tangled units"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ignore_rules_above_the_repository_are_skipped_and_hiding_everything_warns() {
    let tmp = std::env::temp_dir().join(format!("ra-ignore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("home/proj");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(tmp.join("home/.gitignore"), "*\n").unwrap();
    std::fs::write(repo.join("package.json"), r#"{"name":"x"}"#).unwrap();
    std::fs::write(
        repo.join("src/a.ts"),
        "export function f(t: string): string { return t; }\n",
    )
    .unwrap();

    let report = analyze(&repo).unwrap();
    assert_eq!(report.summary.source_files, 1);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    std::fs::create_dir(repo.join(".git")).unwrap();
    assert_eq!(analyze(&repo).unwrap().summary.source_files, 1);

    std::fs::write(repo.join(".gitignore"), "*\n").unwrap();
    let report = analyze(&repo).unwrap();
    assert_eq!(report.summary.source_files, 0);
    assert_eq!(report.warnings.len(), 1);
    assert!(
        report.warnings[0].contains("1 TypeScript/JavaScript file under")
            && report.warnings[0].contains("is excluded by ignore rules"),
        "{}",
        report.warnings[0]
    );

    std::fs::write(
        repo.join("src/b.ts"),
        "export function g(t: string): string { return t; }\n",
    )
    .unwrap();
    let report = analyze(&repo).unwrap();
    assert!(
        report.warnings[0].contains("2 TypeScript/JavaScript files under")
            && report.warnings[0].contains("are excluded by ignore rules"),
        "{}",
        report.warnings[0]
    );

    let compiled_dir = tmp.join("compiled");
    std::fs::create_dir_all(&compiled_dir).unwrap();
    std::fs::write(compiled_dir.join("app.pyc"), "x").unwrap();
    let report = analyze(&compiled_dir).unwrap();
    assert!(
        report.warnings[0].contains("only 1 compiled or packaged file."),
        "{}",
        report.warnings[0]
    );
    std::fs::write(compiled_dir.join("lib.pyc"), "x").unwrap();
    let report = analyze(&compiled_dir).unwrap();
    assert!(
        report.warnings[0].contains("only 2 compiled or packaged files."),
        "{}",
        report.warnings[0]
    );

    std::fs::remove_dir_all(&tmp).unwrap();
}

#[test]
fn platform_specific_c_stays_in_c_and_compiled_apps_are_refused() {
    let root = std::env::temp_dir().join(format!("ra-platform-c-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "hw/regs.c",
        "#include <stdint.h>\n\
         struct flags { unsigned ready : 1; unsigned mode : 3; };\n\
         void led_on(void) { *(volatile uint32_t *)0x40021000 = 1; }\n\
         void wait(void) { __asm__ volatile (\"nop\"); }\n",
    );
    write(
        "util/sum.c",
        "int sum(const int *xs, int n) { int t = 0; for (int i = 0; i < n; i++) t += xs[i]; return t; }\n",
    );
    let report = analyze(&root).unwrap();
    let hw = report.units.iter().find(|u| u.id.contains("hw")).unwrap();
    assert_eq!(hw.status, Status::Keep, "{hw:?}");
    assert!(
        hw.risks.iter().any(|r| r.risk == Risk::PlatformSpecific),
        "{hw:?}"
    );
    let util = report.units.iter().find(|u| u.id.contains("util")).unwrap();
    assert_ne!(util.status, Status::Keep, "{util:?}");

    write("RealCalc.apk", "PK");
    let err = analyze(&root.join("RealCalc.apk")).unwrap_err();
    assert!(err.to_string().contains("compiled .apk"), "{err}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_c_library_folder_reads_like_ffmpegs_libavutil() {
    let root = std::env::temp_dir()
        .join(format!("ra-libavutil-{}", std::process::id()))
        .join("libavutil");
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "base64.h",
        "#include <stdint.h>\nint b64_decode(uint8_t *out, const char *in, int out_size);\n",
    );
    write(
        "base64.c",
        "#include \"base64.h\"\n\
         int b64_decode(uint8_t *out, const char *in, int out_size) {\n\
         \x20   if (!out) goto check;\n    return out_size;\ncheck:\n    return in[0] == 0 ? 0 : -1;\n}\n",
    );
    write(
        "tests/base64.c",
        "#include \"libavutil/base64.h\"\nint main(void) { return b64_decode(0, \"\", 0); }\n",
    );
    write("x86/cpu.c", "int cpu_flags(void) { return 1; }\n");
    let report = analyze(&root).unwrap();
    let ids: Vec<&str> = report.units.iter().map(|u| u.id.as_str()).collect();
    let base64 = report
        .units
        .iter()
        .find(|u| u.id == "base64.c")
        .unwrap_or_else(|| panic!("{ids:?}"));
    assert_ne!(
        base64.status,
        Status::Blocked,
        "goto is control flow: {base64:?}"
    );
    assert_eq!(
        base64.direct_tests, 1,
        "`libavutil/base64.h` from inside libavutil: {base64:?}"
    );
    assert_eq!(base64.bridgeable, 1, "{base64:?}");
    let cpu = report
        .units
        .iter()
        .find(|u| u.id.starts_with("x86/"))
        .unwrap_or_else(|| panic!("{ids:?}"));
    assert_eq!(cpu.status, Status::Keep, "{cpu:?}");
    std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
}

#[test]
fn electron_apps_get_a_main_process_decision() {
    let root = std::env::temp_dir().join(format!("ra-electron-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"charts","main":"src/main.ts","devDependencies":{"electron":"^30.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.ts"),
        "export function sma(xs: number[], n: number): number[] { return xs.slice(n - 1).map((_, i) => xs.slice(i, i + n).reduce((a, b) => a + b, 0) / n) }\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let app = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    let shell = app
        .decisions
        .iter()
        .find(|d| d.topic == "desktop shell")
        .unwrap_or_else(|| panic!("{:#?}", app.decisions));
    assert!(shell.recommendation.contains("Tauri"), "{shell:?}");
}

fn php_app(name: &str, framework: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("ra-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app/Services")).unwrap();
    std::fs::create_dir_all(root.join("public")).unwrap();
    std::fs::write(
        root.join("composer.json"),
        format!(
            r#"{{"name":"acme/shop","require":{{"php":"^8.2","{framework}":"*"}},"autoload":{{"psr-4":{{"App\\":"app/"}}}}}}"#
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("public/index.php"),
        "<?php\nrequire __DIR__.'/../vendor/autoload.php';\n",
    )
    .unwrap();
    std::fs::write(
        root.join("app/Services/Slugger.php"),
        "<?php\nnamespace App\\Services;\n\nuse Illuminate\\Support\\Str;\n\nclass Slugger\n{\n    public static function slug(string $title): string\n    {\n        return Str::slug($title);\n    }\n}\n",
    )
    .unwrap();
    root
}

#[test]
fn laravel_apps_are_planned_toward_laravel_rust() {
    let root = php_app("laravel", "laravel/framework");
    let report = analyze(&root).unwrap();
    let app = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    let services = report
        .units
        .iter()
        .find(|u| u.id == "app/Services/")
        .unwrap_or_else(|| panic!("{:#?}", report.units));
    assert!(
        services
            .external_deps
            .iter()
            .any(|d| d == "laravel/framework"),
        "{services:?}"
    );
    assert_ne!(services.status, Status::Blocked, "{services:?}");
    assert_eq!(app.shape, "server");
    let laravel = app
        .dependencies
        .iter()
        .find(|d| d.name == "laravel/framework")
        .unwrap_or_else(|| panic!("{:#?}", app.dependencies));
    assert_eq!(
        (laravel.crates, laravel.fit),
        (Some("laravel-rust"), "partial")
    );
    let framework = app
        .decisions
        .iter()
        .find(|d| d.topic == "framework")
        .unwrap_or_else(|| panic!("{:#?}", app.decisions));
    assert!(
        framework.recommendation.starts_with("Laravel Rust"),
        "{framework:?}"
    );
    assert!(
        framework.recommendation.contains("app record --http"),
        "{framework:?}"
    );
}

#[test]
fn other_php_frameworks_get_no_laravel_rust_decision() {
    let root = php_app("slim", "slim/slim");
    let report = analyze(&root).unwrap();
    let app = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(
        app.decisions.iter().all(|d| d.topic != "framework"),
        "{:#?}",
        app.decisions
    );
}

#[test]
fn csharp_units_resolve_namespaces_and_map_nuget_packages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/csharp");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, rust_anything::lang::Lang::Csharp);
    assert_eq!(report.summary.test_files, 1);
    let text = unit(&report, "src/Text/");
    let util = unit(&report, "src/Util/");
    assert_eq!(text.internal_deps, ["src/Util/"]);
    assert_eq!((util.wave, text.wave), (0, 1));
    assert_eq!(text.bridge, Bridge::DotnetFfi);
    assert!(text.risks.iter().any(|r| r.risk == Risk::RegexSyntax));
    assert_eq!(util.external_deps, ["Newtonsoft.Json"]);
    let json = report
        .dependencies
        .iter()
        .find(|d| d.name == "Newtonsoft.Json")
        .unwrap();
    assert_eq!(json.crates, Some("serde_json"));
    let app = rust_anything::whole_app::whole_app(&root, &report);
    assert!(
        app.dependencies.iter().all(|d| d.name != "xunit"),
        "test packages are not runtime dependencies: {:?}",
        app.dependencies
    );
}

#[test]
fn kotlin_units_export_jvm_statics_and_map_gradle_packages() {
    use rust_anything::lang::{Lang, exports};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kotlin");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, Lang::Kotlin);

    let source =
        std::fs::read_to_string(root.join("src/main/kotlin/com/example/text/Strings.kt")).unwrap();
    let (fns, _) = exports(
        Lang::Kotlin,
        "src/main/kotlin/com/example/text/Strings.kt",
        &source,
    );
    let by_name = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
    assert_eq!(
        rust_anything::lang::kotlin::receiver(by_name("slugify")).0,
        "com.example.text.StringsKt"
    );
    assert_eq!(
        rust_anything::lang::kotlin::receiver(by_name("gcd")).0,
        "com.example.text.Nums"
    );
    assert!(
        by_name("slugify").blocker.is_none(),
        "{:?}",
        by_name("slugify")
    );
    assert_eq!(by_name("words").returns, "string[]");

    let w = rust_anything::whole_app::whole_app(&root, &report);
    let gson = w
        .dependencies
        .iter()
        .find(|d| d.name == "com.google.code.gson:gson")
        .unwrap();
    assert!(gson.declared);
    assert_eq!(gson.fit, "good");
    assert!(
        w.dependencies
            .iter()
            .all(|d| d.name != "com.example:legacy"),
        "a commented-out dependency is not declared: {:?}",
        w.dependencies
    );
}

#[test]
fn a_comment_inside_a_require_block_is_not_a_module() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/go-reqs");
    let declared = rust_anything::whole_app::declared(&root, Lang::Go);
    for name in [
        "github.com/spf13/cobra",
        "github.com/google/uuid",
        "github.com/mattn/go-sqlite3",
    ] {
        assert!(declared.contains(name), "{name}: {declared:?}");
    }
    for bogus in ["//", "pinned", "until"] {
        assert!(
            !declared.contains(bogus),
            "{bogus} is not a module: {declared:?}"
        );
    }
}

#[test]
fn a_gem_group_ends_at_its_own_end() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ruby-gems");
    let declared = rust_anything::whole_app::declared(&root, Lang::Ruby);
    assert!(
        declared.contains("rack"),
        "a Gemfile gem is a runtime dependency: {declared:?}"
    );
    assert!(
        !declared.contains("rspec"),
        "a gem inside `group :test do` is not: {declared:?}"
    );
    assert!(
        !declared.contains("debug"),
        "a gem inside a nested block in a group is not: {declared:?}"
    );
}

#[test]
fn a_commented_out_maven_dependency_is_not_declared() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/java-pom");
    let declared = rust_anything::whole_app::declared(&root, Lang::Java);
    assert!(
        declared.contains("com.google.guava:guava"),
        "a live dependency is declared: {declared:?}"
    );
    for commented in ["com.example:legacy", "com.example:older"] {
        assert!(
            !declared.contains(commented),
            "{commented} is commented out: {declared:?}"
        );
    }
    assert!(
        !declared.iter().any(|d| d.contains("junit")),
        "a test-scope dependency is not a runtime one: {declared:?}"
    );
}

#[test]
fn a_commented_out_test_package_does_not_hide_a_csharp_project() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/csharp-comments");
    let text = std::fs::read_to_string(root.join("App.csproj")).unwrap();
    assert!(
        !rust_anything::lang::csharp::is_test_project(&text),
        "a project whose test package is commented out is not a test project"
    );
    let declared = rust_anything::whole_app::declared(&root, Lang::Csharp);
    for name in ["Newtonsoft.Json", "Serilog"] {
        assert!(declared.contains(name), "{name}: {declared:?}");
    }
    assert!(
        !declared.iter().any(|d| d.to_lowercase().contains("xunit")),
        "a commented-out package is not declared: {declared:?}"
    );
}

#[test]
fn a_requirements_file_names_packages_not_urls() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python-reqs");
    let declared = rust_anything::whole_app::declared(&root, Lang::Python);
    for name in ["requests", "flask", "myapp", "six"] {
        assert!(declared.contains(name), "{name}: {declared:?}");
    }
    for bogus in ["git", ".", "foo"] {
        assert!(
            !declared.contains(bogus),
            "{bogus} is not a package a registry serves: {declared:?}"
        );
    }
}

#[test]
fn a_requirements_include_is_followed_once() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python-includes");
    let declared = rust_anything::whole_app::declared(&root, Lang::Python);
    for name in ["flask", "six", "pytest", "ruff"] {
        assert!(declared.contains(name), "{name}: {declared:?}");
    }
}

#[test]
fn a_java_import_names_the_library_the_table_knows() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/java-guava");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, Lang::Java);
    let unit = &report.units[0];
    for library in ["com.google.common", "org.apache.commons"] {
        assert!(
            unit.external_deps.contains(&library.to_string()),
            "{library}: {:?}",
            unit.external_deps
        );
    }
    for prefix in ["com.google", "org.apache"] {
        assert!(
            !unit.external_deps.contains(&prefix.to_string()),
            "a two-segment prefix is not a library: {:?}",
            unit.external_deps
        );
    }
}

#[test]
fn a_function_import_does_not_name_a_composer_package() {
    use rust_anything::lang::Lang;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php-namespace");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, Lang::Php);
    let user = report
        .units
        .iter()
        .find(|u| u.id == "src/User.php")
        .unwrap_or_else(|| {
            panic!(
                "units: {:?}",
                report.units.iter().map(|u| &u.id).collect::<Vec<_>>()
            )
        });
    assert!(
        user.external_deps.contains(&"monolog/monolog".to_string()),
        "{:?}",
        user.external_deps
    );
    assert!(
        !user.external_deps.contains(&"Acme".to_string()),
        "the project's own namespace is not a Composer package: {:?}",
        user.external_deps
    );
    assert!(
        user.external_deps.contains(&"Stripe".to_string()),
        "a vendor namespace the table cannot place stays external: {:?}",
        user.external_deps
    );
    assert!(
        user.internal_deps.contains(&"src/Greeter.php".to_string()),
        "{:?}",
        user.internal_deps
    );
}

fn scratch(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("ra-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

#[test]
fn the_plugin_and_whole_app_read_a_manifest_the_same_way() {
    use rust_anything::lang::{Lang, discover};
    let fixture = |dir: &str| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(dir)
    };

    let ws = discover(Lang::Ruby, &fixture("ruby-gems")).unwrap();
    let gemfile = ws.packages.iter().find(|p| p.dir.is_empty()).unwrap();
    assert_eq!(gemfile.deps, ["rack"]);
    assert_eq!(gemfile.dev_deps, ["rspec", "byebug", "debug"]);
    let declared: Vec<String> =
        rust_anything::whole_app::declared(&fixture("ruby-gems"), Lang::Ruby)
            .into_iter()
            .collect();
    assert_eq!(declared, gemfile.deps);

    let ws = discover(Lang::Python, &fixture("python-includes")).unwrap();
    let mut deps = ws.packages[0].deps.clone();
    deps.sort();
    deps.dedup();
    assert_eq!(deps, ["flask", "pytest", "ruff", "six"]);

    let ws = discover(Lang::Java, &fixture("java-pom")).unwrap();
    assert!(
        ws.packages[0]
            .deps
            .iter()
            .all(|d| !d.starts_with("com.example:")),
        "a commented-out dependency is not one: {:?}",
        ws.packages[0].deps
    );
}

#[test]
fn a_python_library_imported_as_yaml_and_declared_as_pyyaml_is_one_dependency() {
    let root = scratch(
        "yaml-join",
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"conf\"\ndependencies = [\"PyYAML>=6\", \"orjson\"]\n",
            ),
            (
                "conf/load.py",
                "import yaml\nimport left_pad_but_new\n\ndef load(text: str) -> dict:\n    return yaml.safe_load(text)\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    let w = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    let yaml: Vec<_> = w
        .dependencies
        .iter()
        .filter(|d| d.names.iter().any(|n| n == "yaml" || n == "pyyaml"))
        .collect();
    assert_eq!(yaml.len(), 1, "{:?}", w.dependencies);
    assert_eq!(yaml[0].names, ["pyyaml", "yaml"]);
    assert_eq!(yaml[0].name, "pyyaml");
    assert!(yaml[0].declared);
    assert_eq!(yaml[0].used_by, 1);
    let unknown = w
        .dependencies
        .iter()
        .find(|d| d.name == "left-pad-but-new")
        .unwrap_or_else(|| panic!("{:?}", w.dependencies));
    assert_eq!((unknown.names.len(), unknown.declared), (1, false));
    let json = w.dependencies.iter().find(|d| d.name == "orjson").unwrap();
    assert_eq!((json.used_by, json.declared), (0, true));
}

#[test]
fn python_scripts_importing_modules_from_their_own_folders_have_no_dependencies() {
    let on_path = "import sys\nfrom pathlib import Path\n\nsys.path.insert(0, str(Path(__file__).resolve().parent))\n";
    let root = scratch(
        "script-folders",
        &[
            ("hooks/_kit.py", "def now() -> str:\n    return \"now\"\n"),
            (
                "hooks/stop_guard.py",
                &format!(
                    "{on_path}sys.path.insert(0, str(Path(__file__).resolve().parent.parent / \"bin\"))\nimport _kit\nimport gates\n\nif __name__ == \"__main__\":\n    print(_kit.now(), gates.status())\n"
                ),
            ),
            ("bin/gates.py", "def status() -> str:\n    return \"ok\"\n"),
            (
                "bin/probe.py",
                &format!(
                    "{on_path}import gates\n\nif __name__ == \"__main__\":\n    print(gates.status())\n"
                ),
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    let w = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(
        w.dependencies.is_empty(),
        "the app's own modules are not libraries: {:?}",
        w.dependencies
    );
    let unit = |id: &str| report.units.iter().find(|u| u.id == id).unwrap();
    assert!(unit("hooks/").external_deps.is_empty());
    assert_eq!(unit("hooks/").internal_deps, ["bin/"]);
}

#[test]
fn a_kotlin_import_and_its_gradle_coordinates_are_one_dependency() {
    let root = scratch(
        "room-join",
        &[
            (
                "build.gradle.kts",
                "plugins { kotlin(\"jvm\") version \"2.0.21\" }\n\
                 dependencies { implementation(\"androidx.room:room-runtime:2.6.1\") }\n",
            ),
            (
                "src/main/kotlin/com/acme/G.kt",
                "package com.acme\nimport androidx.room.RoomDatabase\nobject G { @JvmStatic fun f(): String = \"x\" }\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    let w = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    let room: Vec<_> = w
        .dependencies
        .iter()
        .filter(|d| d.names.iter().any(|n| n.starts_with("androidx.room")))
        .collect();
    assert_eq!(room.len(), 1, "{:?}", w.dependencies);
    assert_eq!(
        room[0].names,
        ["androidx.room", "androidx.room:room-runtime"]
    );
    assert_eq!(room[0].name, "androidx.room:room-runtime");
    assert!(room[0].declared);
    assert_eq!(room[0].used_by, 1);
    let json = serde_json::to_value(room[0]).unwrap();
    assert_eq!(json["name"], "androidx.room:room-runtime");
    assert_eq!(json["names"][0], "androidx.room");
    let plan = rust_anything::report::markdown(
        &rust_anything::analyze::Report {
            whole_app: Some(w),
            ..report
        },
        "room",
    );
    assert!(
        plan.contains("`androidx.room:room-runtime` (also `androidx.room`)"),
        "{plan}"
    );
}

#[test]
fn a_unit_importing_another_workspace_package_is_not_a_leaf() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monorepo");
    let report = analyze(&root).unwrap();
    let b = report
        .units
        .iter()
        .find(|u| u.id == "packages/b/src/titles.ts")
        .unwrap();
    assert_eq!(b.workspace_deps, ["@m/a"]);
    assert!(
        !b.notes.iter().any(|n| n.starts_with("Leaf:")),
        "a workspace import is an import: {:?}",
        b.notes
    );
    assert!(
        b.notes.iter().any(|n| n.contains("@m/a")),
        "the note should name the package: {:?}",
        b.notes
    );
}

#[test]
fn map_names_a_path_that_does_not_exist() {
    let out = common::cli()
        .args(["map", "/no/such/rust-anything-path"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("/no/such/rust-anything-path"), "{err}");
}

#[test]
fn map_refuses_write_and_json_together() {
    let root = std::env::temp_dir().join(format!("ra-map-write-json-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let out = common::cli()
        .args(["map", "--write", "--json"])
        .arg(&root)
        .output()
        .unwrap();
    let wrote = root.join("rust/PORT_MAP.md").exists();
    std::fs::remove_dir_all(&root).unwrap();
    // `--json` used to win silently: exit 0, JSON printed, nothing written.
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot be used with"), "{err}");
    assert!(!wrote);
}

#[test]
fn named_class_exports_have_the_same_blockers_in_the_plan_and_the_bridge() {
    let root = std::env::temp_dir().join(format!("ra-listed-class-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"vectors","type":"module","exports":"./src/vector.js"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/vector.js"),
        "class Vector3 { static { this.prototype.isVector3 = true } length() { return 0 } }\n\
         export { Vector3 };\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let out = common::cli()
        .arg("bridge")
        .arg(&root)
        .arg("src/vector.js")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let vector = unit(&report, "src/vector.js");
    assert_eq!((vector.exports, vector.bridgeable), (1, 0));
    assert_eq!(vector.status, Status::Caution);
    assert!(report.start_here.is_empty());
    assert!(vector.notes[0].contains("Vector3") && vector.notes[0].contains("static block"));
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("Vector3") && err.contains("static block"),
        "{err}"
    );
}

#[test]
fn bridgeable_exports_are_counted_as_bridge_judges_them() {
    let root = std::env::temp_dir().join(format!("ra-analyze-dts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let write = |path: &str, text: &str| std::fs::write(root.join(path), text).unwrap();
    write(
        "package.json",
        r#"{"name":"t","version":"1.0.0","type":"module"}"#,
    );
    write(
        "src/plug.js",
        "export function use(plugin) { return plugin(1); }\n",
    );
    write(
        "src/plug.d.ts",
        "export declare function use(plugin: (x: number) => number): number;\n",
    );
    write(
        "src/sum.js",
        "export function sum(a, b) { return a + b; }\n",
    );
    write(
        "src/sum.d.ts",
        "export declare function sum(a: number, b: number): number;\n",
    );
    write(
        "src/bus.ts",
        "export class Bus {\n  on(h: (x: number) => void): void { h(1); }\n}\n",
    );
    write(
        "src/pat.ts",
        "type Pat = RegExp;\nexport function test(p: Pat, s: string): boolean { return p.test(s); }\n",
    );
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let bus = unit(&report, "src/bus.ts");
    assert_eq!(
        (bus.exports, bus.bridgeable),
        (1, 0),
        "`bridge` keeps a class with a callback method in JS: {bus:?}"
    );
    assert_eq!(bus.status, Status::Caution, "{bus:?}");
    let pat = unit(&report, "src/pat.ts");
    assert_eq!(
        (pat.exports, pat.bridgeable),
        (1, 1),
        "`bridge` resolves `Pat` to RegExp and bridges `test`: {pat:?}"
    );
    let plug = unit(&report, "src/plug.js");
    assert_eq!(
        (plug.exports, plug.bridgeable),
        (1, 0),
        "`bridge` reads plug.d.ts and keeps `use` in JS: {plug:?}"
    );
    assert_eq!(plug.status, Status::Caution, "{plug:?}");
    assert!(
        report.start_here == ["src/pat.ts", "src/sum.js"],
        "{:?}",
        report.start_here
    );
    let sum = unit(&report, "src/sum.js");
    assert_eq!((sum.exports, sum.bridgeable), (1, 1), "{sum:?}");
}

#[test]
fn a_unit_kept_for_the_clock_says_so_instead_of_js_shaped() {
    // #1402: a Python function that reads the clock is a plain function, kept for the clock.
    let root = std::env::temp_dir().join(format!("ra-analyze-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("stamp")).unwrap();
    std::fs::write(
        root.join("stamp/__init__.py"),
        "import time\n\n\ndef stamp():\n    return time.time()\n",
    )
    .unwrap();
    std::fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"stamp\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let text = rust_anything::report::markdown(&report, "t");
    std::fs::remove_dir_all(&root).unwrap();
    let u = &report.units[0];
    assert_eq!(u.status, Status::Caution, "{u:?}");
    assert_eq!((u.exports, u.bridgeable), (1, 0), "{u:?}");
    let note = &u.notes[0];
    assert!(note.contains("`stamp`"), "{note}");
    assert!(note.contains("time.time"), "{note}");
    assert!(
        note.contains("Pass what it reads in as a parameter"),
        "{note}"
    );
    assert!(!note.contains("JS-shaped"), "{note}");
    assert!(
        !text.contains("constants, types or nothing a port could call"),
        "{text}"
    );
    // The report itself names the reason, not only the JSON note.
    assert!(
        text.contains("`stamp`") && text.contains("time.time"),
        "{text}"
    );
}

#[test]
fn a_unit_kept_for_its_shape_is_not_told_to_pass_what_it_reads() {
    // #1461: a generator reads nothing, so the advice for the clock does not fit it.
    let root = std::env::temp_dir().join(format!("ra-analyze-shape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("gen")).unwrap();
    std::fs::write(
        root.join("gen/__init__.py"),
        "def walk(items):\n    for item in items:\n        yield item\n",
    )
    .unwrap();
    std::fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"gen\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let u = &report.units[0];
    assert_eq!(u.status, Status::Caution, "{u:?}");
    let note = &u.notes[0];
    assert!(note.contains("`walk` stays in Python: generator"), "{note}");
    assert!(note.contains("data-only function"), "{note}");
    assert!(!note.contains("Pass what it reads"), "{note}");
}

#[test]
fn powershell_modules_get_their_bridge_notes_and_import_order() {
    let root =
        std::env::temp_dir().join(format!("rust-anything-ps-analyze-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Private")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(
        root.join("Tools.psd1"),
        "@{\n    ModuleVersion = '1.0.0'\n    RootModule = 'Tools.psm1'\n    RequiredModules = @('PSReadLine')\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Tools.psm1"),
        ". \"$PSScriptRoot/Private/Strings.ps1\"\nImport-Module Pester\n\nfunction Get-Key {\n    param([string]$Name)\n    if ($Name -eq 'id') { return $null }\n    Format-Key $Name\n}\n\nExport-ModuleMember -Function Get-Key\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Private/Strings.ps1"),
        "function Format-Key {\n    param([string]$Name)\n    $Name.ToLowerInvariant() -replace '\\s+', '-'\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tests/Tools.Tests.ps1"),
        "Describe 'Get-Key' { It 'works' { Get-Key 'A' | Should -Be 'a' } }\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, rust_anything::lang::Lang::Powershell);
    assert_eq!(report.summary.test_files, 1);
    let unit = |file: &str| -> &UnitReport {
        report
            .units
            .iter()
            .find(|u| u.files.iter().any(|f| f == file))
            .unwrap_or_else(|| panic!("{file}: {:?}", report.units))
    };
    let tools = unit("Tools.psm1");
    let strings = unit("Private/Strings.ps1");
    assert_eq!(tools.bridge, Bridge::PwshFfi);
    assert!(
        tools.wave > strings.wave,
        "Tools.psm1 dot-sources Strings.ps1"
    );
    let risks: Vec<Risk> = tools.risks.iter().map(|r| r.risk).collect();
    for risk in [Risk::CaseInsensitive, Risk::NullReferences] {
        assert!(risks.contains(&risk), "{risk:?} in {risks:?}");
    }
    assert!(
        unit("Private/Strings.ps1")
            .risks
            .iter()
            .any(|r| r.risk == Risk::PipelineOutput),
        "implicit output"
    );
    let w = rust_anything::whole_app::whole_app(&root, &report);
    let names: Vec<&str> = w.dependencies.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"Pester"), "{names:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn analyze_refuses_a_folder_that_does_not_exist_in_every_language() {
    use rust_anything::lang::Lang;
    let missing = Path::new("/no/such/rust-anything-analyze-folder");
    for lang in [
        Lang::Ts,
        Lang::Python,
        Lang::C,
        Lang::Go,
        Lang::Ruby,
        Lang::Java,
        Lang::Kotlin,
        Lang::Php,
        Lang::Csharp,
        Lang::Swift,
    ] {
        let err = rust_anything::analyze::analyze_lang(missing, lang)
            .expect_err("a missing folder is not an empty project");
        assert_eq!(
            err.to_string(),
            format!("no folder {}", missing.display()),
            "{lang:?}"
        );
    }
}

#[test]
fn analyze_cli_names_a_missing_folder_once_and_fails() {
    let path = "/no/such/rust-anything-analyze-folder";
    for args in [
        vec!["analyze", "--lang", "python", path],
        vec!["analyze", path],
    ] {
        let out = common::cli().args(&args).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.trim(), format!("error: no folder {path}"), "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn analyze_reports_an_unreadable_parent_instead_of_a_missing_folder() {
    use std::os::unix::fs::PermissionsExt;
    let parent = std::env::temp_dir().join(format!("ra-analyze-locked-{}", std::process::id()));
    let root = parent.join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    let probe = std::fs::metadata(&root);
    let result = rust_anything::analyze::analyze_lang(&root, rust_anything::lang::Lang::Python);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&parent);
    if probe.is_ok() {
        return; // Running as root: the parent cannot hide the folder.
    }
    let err = result.expect_err("an unreadable parent is an error");
    assert_ne!(
        err.to_string(),
        format!("no folder {}", root.display()),
        "permission denied is not a missing folder"
    );
}

#[test]
fn swift_packages_are_detected_with_their_targets_risks_and_packages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swift-package");
    let report = analyze(&root).unwrap();
    assert_eq!(report.language, rust_anything::lang::Lang::Swift);
    assert_eq!(report.summary.test_files, 1);
    let text = report
        .units
        .iter()
        .find(|u| u.files.iter().any(|f| f == "Sources/TextKit/TextKit.swift"))
        .unwrap_or_else(|| panic!("{:?}", report.units));
    assert_eq!(text.bridge, Bridge::SwiftFfi);
    assert_eq!((text.exports, text.bridgeable), (6, 5), "{text:?}");
    let risks: Vec<Risk> = text.risks.iter().map(|r| r.risk).collect();
    for risk in [
        Risk::GraphemeStrings,
        Risk::Exceptions,
        Risk::UnorderedIteration,
    ] {
        assert!(risks.contains(&risk), "{risk:?} in {risks:?}");
    }
    let w = rust_anything::whole_app::whole_app(&root, &report);
    let names: Vec<&str> = w.dependencies.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"swift-algorithms"), "{names:?}");
    assert_eq!(
        rust_anything::lang::swift::lookup("swift-algorithms").map(|m| m.crates),
        Some("itertools")
    );
}

#[test]
fn the_plan_of_a_ruby_gem_with_dynamic_regex_and_eval_does_not_talk_about_javascript() {
    let root = scratch(
        "ruby-dynamic",
        &[
            (
                "matcher.gemspec",
                "Gem::Specification.new { |s| s.name = 'matcher' }\n",
            ),
            (
                "lib/matcher.rb",
                "module Matcher\n  def self.find(pattern, text)\n    Regexp.new(pattern).match(text)\n  end\n\n  def self.run(code)\n    eval(code)\n  end\nend\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    let risks: Vec<Risk> = report
        .units
        .iter()
        .flat_map(|u| u.risks.iter().map(|r| r.risk))
        .collect();
    assert!(risks.contains(&Risk::DynamicRegex), "{risks:?}");
    assert!(risks.contains(&Risk::DynamicCode), "{risks:?}");
    let plan = rust_anything::report::markdown(&report, "plan");
    assert!(plan.contains("Regexes built at runtime"), "{plan}");
    for js in ["JS", "new Function"] {
        assert!(!plan.contains(js), "`{js}` in a Ruby plan:\n{plan}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_ruby_unit_is_bridged_with_magnus_and_json_keeps_its_old_value() {
    let root = scratch(
        "ruby-bridge-label",
        &[
            (
                "tiny.gemspec",
                "Gem::Specification.new { |s| s.name = 'tiny' }\n",
            ),
            (
                "lib/tiny/calc.rb",
                "module Tiny\n  def self.add(a, b)\n    a + b\n  end\nend\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    let ruby = report
        .units
        .iter()
        .find(|u| u.files.iter().any(|f| f == "lib/tiny/calc.rb"))
        .unwrap_or_else(|| panic!("{:?}", report.units));
    assert_eq!(ruby.bridge, Bridge::Magnus);
    assert_eq!(Bridge::Magnus.label(), "magnus");
    let plan = rust_anything::report::markdown(&report, "plan");
    assert!(plan.contains("| magnus |"), "{plan}");
    assert!(!plan.contains("Fiddle"), "{plan}");
    // `--json` readers keyed on the old value keep working.
    let json = serde_json::to_value(ruby).unwrap();
    assert_eq!(json["bridge"], "fiddle", "{json}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unused_dev_tools_in_requirements_ask_no_decision() {
    // jmespath.py's layout: `setup.py` declares nothing, `requirements.txt` is the dev environment.
    let root = std::env::temp_dir().join(format!("ra-devtools-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("pkg")).unwrap();
    std::fs::write(
        root.join("setup.py"),
        "from setuptools import setup\nsetup(name='pkg', packages=['pkg'])\n",
    )
    .unwrap();
    std::fs::write(
        root.join("requirements.txt"),
        "wheel==0.45.1\npytest==8.4.1\npytest-cov==3.0.0\nhypothesis==5.35.4\n\
         setuptools==71.1.0 ; python_version >= '3.12'\nrequests>=2\n",
    )
    .unwrap();
    std::fs::write(
        root.join("pkg/__init__.py"),
        "import requests\n\n\ndef fetch(url):\n    return requests.get(url).text\n",
    )
    .unwrap();
    std::fs::write(
        root.join("pkg/release.py"),
        "import setuptools\n\n\ndef version():\n    return setuptools.__version__\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let app = rust_anything::whole_app::whole_app(&root, &report);
    std::fs::remove_dir_all(&root).unwrap();
    for tool in ["wheel", "pytest", "pytest-cov", "hypothesis", "setuptools"] {
        assert_eq!(
            app.decisions
                .iter()
                .any(|d| d.topic == format!("dependency {tool}")),
            tool == "setuptools",
            "{tool}: {:#?}",
            app.decisions
        );
        assert!(
            app.dependencies
                .iter()
                .any(|d| d.names.iter().any(|n| n == tool)),
            "{tool} is still listed: {:?}",
            app.dependencies
        );
    }
}

#[test]
fn the_port_folder_is_not_part_of_the_original() {
    // Everything a port writes lives in `rust/`: its scripts are not the app's entry points or units.
    let root = std::env::temp_dir().join(format!("ra-port-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["pkg", "rust/app-cases", "rust/tools"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(
        root.join("pkg/__init__.py"),
        "def double(x):\n    return x * 2\n",
    )
    .unwrap();
    std::fs::write(root.join("rust/app-cases/rust-anything.json"), "{}\n").unwrap();
    std::fs::write(
        root.join("rust/tools/compare.py"),
        "import pkg_rs\n\n\nif __name__ == '__main__':\n    print(pkg_rs.double(2))\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let app = rust_anything::whole_app::whole_app(&root, &report);
    let units: Vec<&str> = report.units.iter().map(|u| u.id.as_str()).collect();
    assert_eq!(units, ["pkg/"], "{units:?}");
    assert!(
        app.entry_points
            .iter()
            .all(|e| !e.path.starts_with("rust/")),
        "{:?}",
        app.entry_points
    );
    assert!(
        app.dependencies.iter().all(|d| d.name != "pkg_rs"),
        "{:?}",
        app.dependencies
    );
    // A project's own `rust/` folder, without rust-anything's state in it, is still read.
    std::fs::remove_file(root.join("rust/app-cases/rust-anything.json")).unwrap();
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(
        report.units.iter().any(|u| u.id.starts_with("rust/")),
        "{:?}",
        report.units.iter().map(|u| &u.id).collect::<Vec<_>>()
    );
}

#[test]
fn the_mixed_folder_warning_counts_only_files_that_languages_discovery_finds() {
    use rust_anything::analyze::analyze_lang;
    use rust_anything::lang::Lang;
    let package = ("package.json", r#"{"name":"x"}"#);
    let go = "package main\n\nfunc main() {}\n";
    let csharp = "namespace App { public static class A { public static int F() => 1; } }\n";
    let kotlin = "package app\n\nfun f(): Int = 1\n";
    for (name, file, text, lang) in [
        ("mixed-go-skip", "_tools/gen.go", go, Lang::Go),
        ("mixed-go-vendor", "vendor/x/y.go", go, Lang::Go),
        (
            "mixed-cs-obj",
            "obj/Debug/App.AssemblyInfo.cs",
            csharp,
            Lang::Csharp,
        ),
        (
            "mixed-kt-build",
            "build/generated/A.kt",
            kotlin,
            Lang::Kotlin,
        ),
    ] {
        let root = scratch(name, &[package, (file, text)]);
        let report = analyze(&root).unwrap();
        let found = analyze_lang(&root, lang);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(found.is_err(), "{file}: {} finds no source", lang.name());
        let of = format!("of {} under", lang.name());
        assert!(
            report.warnings.iter().all(|w| !w.contains(&of)),
            "{file}: {:?}",
            report.warnings
        );
    }
    for (name, file, text, lang) in [
        ("mixed-go-real", "tools/gen.go", go, Lang::Go),
        (
            "mixed-kt-pkg",
            "src/main/kotlin/build/A.kt",
            kotlin,
            Lang::Kotlin,
        ),
    ] {
        let root = scratch(name, &[package, (file, text)]);
        let report = analyze(&root).unwrap();
        let found = analyze_lang(&root, lang);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(found.is_ok(), "{file}: {} finds it", lang.name());
        let of = format!("1 file of {} under", lang.name());
        assert!(
            report.warnings.iter().any(|w| w.contains(&of)),
            "{file}: {:?}",
            report.warnings
        );
    }
}

#[test]
fn ignored_source_counts_only_files_that_languages_discovery_finds() {
    let py = "def tool():\n    return 1\n";
    let go = "package main\n\nfunc main() {}\n";
    let warnings = |name: &str, files: &[(&str, &str)]| {
        let root = scratch(name, files);
        let report = analyze(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        (report.no_source_warning().is_some(), report.warnings)
    };
    let excluded = |w: &[String]| w.iter().any(|w| w.contains("excluded by ignore rules"));

    // The only source is an ignored file of another language than the detected one: it is named,
    // once, and the folder is not one without source.
    let (none, one) = warnings("ignored-py", &[(".ignore", "tool.py\n"), ("tool.py", py)]);
    assert!(!none, "{one:?}");
    assert_eq!(one.len(), 1, "{one:?}");
    assert!(
        one[0].starts_with(
            "no TypeScript/JavaScript source file was analyzed, and 1 file of Python under "
        ) && one[0].ends_with(
            " is excluded by ignore rules (.gitignore or .ignore files in this repository)"
        ),
        "{}",
        one[0]
    );
    let (_, plural) = warnings(
        "ignored-plural",
        &[(".ignore", "a.py\nb.py\n"), ("a.py", py), ("b.py", py)],
    );
    assert_eq!(plural.len(), 1, "{plural:?}");
    assert!(
        plural[0].contains("2 files of Python under ") && plural[0].contains(" are excluded"),
        "{}",
        plural[0]
    );
    let (_, two) = warnings(
        "ignored-two",
        &[
            (".ignore", "tool.py\nmain.go\n"),
            ("tool.py", py),
            ("main.go", go),
        ],
    );
    assert_eq!(two.len(), 1, "{two:?}");
    assert!(
        two[0].contains("1 file of Go, 1 file of Python under")
            && two[0].contains(" are excluded by ignore rules"),
        "{}",
        two[0]
    );

    // A folder the language's own discovery skips holds no ignored source, nor do dependencies,
    // build output and what rust-anything writes.
    for (name, files) in [
        (
            "ignored-venv",
            &[(".ignore", "venv/\n"), ("venv/lib/site.py", py)][..],
        ),
        (
            "ignored-obj",
            &[
                (".ignore", "obj/\n"),
                ("obj/Debug/App.AssemblyInfo.cs", "class App {}\n"),
            ][..],
        ),
        (
            "ignored-go-skip",
            &[(".ignore", "_tools/\n"), ("_tools/gen.go", go)][..],
        ),
        (
            "ignored-dist",
            &[
                (".ignore", "dist/\n"),
                ("dist/x.js", "module.exports = 1;\n"),
            ][..],
        ),
        // C's discovery leaves `node_modules` to ignore rules: a native addon's source there is a
        // dependency all the same.
        (
            "ignored-deps",
            &[
                (".ignore", "node_modules/\n"),
                ("node_modules/x/index.js", "module.exports = 1;\n"),
                (
                    "node_modules/x/src/binding.c",
                    "int binding(void) { return 1; }\n",
                ),
            ][..],
        ),
        // A C++ project's ignored build folder holds CMake's C compiler probe.
        (
            "ignored-cmake",
            &[
                ("CMakeLists.txt", "project(app CXX)\n"),
                ("src/main.cpp", "int main() { return 0; }\n"),
                (".gitignore", "cmake-build-debug/\n"),
                (
                    "cmake-build-debug/CMakeFiles/3.28.1/CompilerIdC/CMakeCCompilerId.c",
                    "int main(void) { return 0; }\n",
                ),
            ][..],
        ),
        (
            "ignored-port",
            &[
                ("README.md", "# docs\n"),
                ("rust/app-cases/rust-anything.json", "{}"),
                ("rust/app-cases/c1/files/input.py", py),
            ][..],
        ),
    ] {
        let (none, w) = warnings(name, files);
        assert!(none && !excluded(&w), "{name}: {w:?}");
    }

    // An ignored file of a language that has source here too is not named as ignored: the
    // mixed-folder warning names that language.
    let (_, kept) = warnings(
        "ignored-kept",
        &[
            ("package.json", r#"{"name":"x"}"#),
            (".ignore", "other.py\n"),
            ("tool.py", py),
            ("other.py", py),
        ],
    );
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(
        kept[0].contains("1 file of Python under") && !excluded(&kept),
        "{kept:?}"
    );

    // Ignored files of the analysed language come first: the others are not named as well.
    let (_, both) = warnings(
        "ignored-both",
        &[
            ("package.json", r#"{"name":"x"}"#),
            (".ignore", "a.ts\ntool.py\n"),
            ("a.ts", "export const a = 1;\n"),
            ("tool.py", py),
        ],
    );
    assert_eq!(both.len(), 1, "{both:?}");
    assert!(
        both[0].contains("1 TypeScript/JavaScript file under"),
        "{}",
        both[0]
    );

    // A repository whose own folder is named like build output is walked all the same.
    let (_, named) = warnings(
        "ignored-named/build",
        &[(".ignore", "tool.py\n"), ("tool.py", py)],
    );
    assert!(excluded(&named), "{named:?}");

    // Rules from git's excludes and from an enclosing repository count as ignore rules too.
    let (_, exclude) = warnings(
        "ignored-exclude",
        &[
            (".git/HEAD", "ref: refs/heads/main\n"),
            (".git/info/exclude", "tool.py\n"),
            ("tool.py", py),
        ],
    );
    assert!(excluded(&exclude), "{exclude:?}");
    let outer = scratch(
        "ignored-outer",
        &[
            (".git/HEAD", "ref: refs/heads/main\n"),
            (".gitignore", "sub/tool.py\n"),
            ("sub/tool.py", py),
        ],
    );
    let inner = analyze(&outer.join("sub")).unwrap().warnings;
    std::fs::remove_dir_all(&outer).unwrap();
    assert!(excluded(&inner), "{inner:?}");

    // A language passed by hand that finds nothing is refused with its own reasons, not with
    // ignored source of another language.
    let mixed = scratch(
        "ignored-lang",
        &[
            ("package.json", r#"{"name":"x"}"#),
            ("a.ts", "export const a = 1;\n"),
            (".ignore", "tool.py\n"),
            ("tool.py", py),
        ],
    );
    let refused = rust_anything::analyze::analyze_lang(&mixed, rust_anything::lang::Lang::Go)
        .err()
        .map(|e| format!("{e:#}"));
    std::fs::remove_dir_all(&mixed).unwrap();
    let refused = refused.expect("Go finds no source here");
    assert!(
        refused.contains("pass --lang ts") && !refused.contains("excluded by ignore rules"),
        "{refused}"
    );

    // Ignored source next to its own ignored bytecode, with a `.gitignore` outside git: the source
    // is named, and the folder is not also called a compiled app.
    let (_, bytecode) = warnings(
        "ignored-bytecode",
        &[
            (".gitignore", "tool.py\n__pycache__/\n"),
            ("tool.py", py),
            ("__pycache__/tool.cpython-312.pyc", "\0"),
        ],
    );
    assert_eq!(bytecode.len(), 1, "{bytecode:?}");
    assert!(excluded(&bytecode), "{bytecode:?}");
}

#[test]
fn a_whole_app_with_nothing_in_it_says_so_in_one_sentence() {
    let run = |dir: &str| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_rust-anything"))
            .args(["analyze", "--whole-app"])
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(dir),
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // No package, no main, no server: the section is its one sentence, not an empty table, a
    // "Pieces" heading with nothing under it and a decision with no entry point in it.
    let empty = run("python-reqs");
    assert!(
        empty.contains(rust_anything::whole_app::NOTHING_TO_PORT),
        "{empty}"
    );
    assert!(!empty.contains("### Pieces, in port order"), "{empty}");
    assert!(!empty.contains("entered through ."), "{empty}");

    // A package is a library's entry point, so an app any code was read from keeps the plan.
    let filled = run("python");
    assert!(!filled.contains(rust_anything::whole_app::NOTHING_TO_PORT));
    assert!(filled.contains("### Pieces, in port order"), "{filled}");
    assert!(
        filled.contains("| Entry point | Kind | Found from |"),
        "{filled}"
    );
}

fn write_tree(root: &Path, files: &[(&str, &str)]) {
    let _ = std::fs::remove_dir_all(root);
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

const MONOREPO: &[(&str, &str)] = &[
    (
        "package.json",
        r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#,
    ),
    ("jest.preset.js", "module.exports = { preset: 'ts-jest' }\n"),
    (
        "scripts/release.ts",
        "export function bump(v: string): string { return v + '.1' }\n",
    ),
    (
        "packages/lib/package.json",
        r#"{"name":"@x/lib","main":"dist/index.js","types":"dist/index.d.ts"}"#,
    ),
    (
        "packages/lib/src/index.ts",
        "export * from './text'\nexport { total } from './math'\nexport { onChange } from './events'\n",
    ),
    (
        "packages/lib/src/text/index.ts",
        "import { total } from '../math'\n\
         export function slugify(s: string): string {\n  let out = ''\n  for (const c of s) { out += c === ' ' ? '-' : c.toLowerCase() }\n  return out + total([1])\n}\n",
    ),
    (
        "packages/lib/src/math/index.ts",
        "import { slugify } from '../text'\n\
         export function total(xs: number[]): number {\n  let t = 0\n  for (const x of xs) { t += x }\n  return t\n}\n\
         export function label(xs: number[]): string { return slugify(String(total(xs))) }\n",
    ),
    (
        "packages/lib/src/events/index.ts",
        "export function onChange(cb: (v: string) => void): void { cb('x') }\n",
    ),
    (
        "packages/lib/src/unused/old.ts",
        "export function old(n: number): number {\n  let s = 0\n  for (let i = 0; i < n; i++) { s += i }\n  return s\n}\n",
    ),
    (
        "packages/lib/docs/snippet.ts",
        "export function snippet(): string { return 'x' }\n",
    ),
    (
        "packages/lib/test/text.test.ts",
        "import { slugify } from '../src/text'\ntest('s', () => slugify('a'))\n",
    ),
    (
        "packages/demo/package.json",
        r#"{"name":"@x/demo","private":true,"dependencies":{"@x/lib":"*"}}"#,
    ),
    (
        "packages/demo/src/app.ts",
        "import { slugify } from '@x/lib'\nexport function run(s: string): string {\n  let r = ''\n  for (const c of s) { r += slugify(c) }\n  return r\n}\n",
    ),
];

fn scoped(root: &Path, scope: rust_anything::analyze::Scope) -> anyhow::Result<Report> {
    rust_anything::analyze::analyze_scoped(root, None, &scope)
}

fn ids(report: &Report) -> Vec<&str> {
    report.units.iter().map(|u| u.id.as_str()).collect()
}

#[test]
fn a_file_filtered_go_plan_still_sees_sibling_types() {
    use rust_anything::analyze::Scope;
    let root = std::env::temp_dir().join(format!("ra-go-scope-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("go.mod", "module example.com/demo\n\ngo 1.22\n"),
            (
                "api.go",
                "package demo\n\nfunc Move(p Point, dx int) Point { p.X += dx; return p }\n",
            ),
            (
                "types.go",
                "package demo\n\ntype Point struct { X int `json:\"x\"` }\n",
            ),
        ],
    );
    let report = scoped(
        &root,
        Scope::for_plan(Vec::new(), vec!["api.go".into()], Vec::new(), false),
    )
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let unit = &report.units[0];
    assert_eq!(unit.files, ["api.go"]);
    assert_eq!(
        unit.bridgeable, 1,
        "Move needs the Point declared in the filtered-out types.go: {:?}",
        unit.notes
    );
}

#[test]
fn the_plan_covers_the_published_code_and_says_what_it_left_out() {
    use rust_anything::analyze::{Reason, Scope};
    let root = std::env::temp_dir().join(format!("ra-scope-{}", std::process::id()));
    write_tree(&root, MONOREPO);
    let published = scoped(&root, Scope::default()).unwrap();
    let everything = analyze(&root).unwrap();
    let demo = scoped(
        &root,
        Scope::for_plan(vec!["@x/demo".into()], Vec::new(), Vec::new(), false),
    )
    .unwrap();
    let included = scoped(
        &root,
        Scope::for_plan(
            Vec::new(),
            vec!["packages/lib/src/unused".into()],
            Vec::new(),
            false,
        ),
    )
    .unwrap();
    let excluded = scoped(
        &root,
        Scope::for_plan(Vec::new(), Vec::new(), vec!["events".into()], false),
    )
    .unwrap();
    let missing = scoped(
        &root,
        Scope::for_plan(vec!["@x/nope".into()], Vec::new(), Vec::new(), false),
    )
    .map(|_| ())
    .unwrap_err()
    .to_string();
    std::fs::remove_dir_all(&root).unwrap();

    assert_eq!(
        ids(&published),
        [
            "packages/lib/src/events/",
            "packages/lib/src/index.ts",
            "packages/lib/src/math/",
        ]
    );
    let merged = unit(&published, "packages/lib/src/math/");
    assert_eq!(merged.merged, ["packages/lib/src/text/"]);
    assert_eq!(merged.files.len(), 2);
    let scope = published.scope.as_ref().unwrap();
    assert_eq!(scope.mode, "published");
    let left: Vec<(Reason, &str, usize)> = scope
        .left_out
        .iter()
        .map(|l| (l.reason, l.what.as_str(), l.files))
        .collect();
    assert_eq!(
        left,
        [
            (Reason::Unpublished, "@x/demo", 1),
            (Reason::Unpublished, "mono", 1),
            (Reason::NotReached, "@x/lib", 2),
            (Reason::Tooling, "", 1),
        ]
    );
    assert_eq!(scope.packages[0].entries, ["packages/lib/src/index.ts"]);
    assert_eq!(scope.packages[0].entries_from, ["package.json"]);
    assert_eq!(published.summary.test_files, 1);

    assert!(ids(&everything).contains(&"packages/demo/src/app.ts"));
    assert!(ids(&everything).contains(&"jest.preset.js"));
    assert!(everything.scope.is_none());

    assert_eq!(ids(&demo), ["packages/demo/src/app.ts"]);
    assert_eq!(demo.scope.as_ref().unwrap().mode, "options");
    assert_eq!(ids(&included), ["packages/lib/src/unused/"]);
    assert!(!ids(&excluded).contains(&"packages/lib/src/events/"));
    assert!(
        missing.contains("no package `@x/nope`; the packages here are `@x/demo`, `@x/lib`, `mono`"),
        "{missing}"
    );
}

#[test]
fn the_public_api_is_found_through_reexports_and_ranks_its_units_first() {
    use rust_anything::analyze::Scope;
    let root = std::env::temp_dir().join(format!("ra-seam-{}", std::process::id()));
    write_tree(&root, MONOREPO);
    let report = scoped(&root, Scope::default()).unwrap();
    let plan = rust_anything::report::markdown(&report, "mono");
    let outcome = rust_anything::bridge::bridge(&rust_anything::bridge::Options {
        root: &root,
        unit: "packages/lib/src/text/",
        kind: None,
        out: Some(root.join("rust/text-rs")),
        name: None,
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    });
    std::fs::remove_dir_all(&root).unwrap();

    let seam: Vec<(&str, bool, &str)> = report
        .seam
        .iter()
        .map(|s| (s.name.as_str(), s.bridgeable, s.at.as_str()))
        .collect();
    assert_eq!(
        seam,
        [
            ("onChange", false, "packages/lib/src/events/index.ts:1"),
            ("slugify", true, "packages/lib/src/text/index.ts:2"),
            ("total", true, "packages/lib/src/math/index.ts:2"),
        ]
    );
    assert_eq!(unit(&report, "packages/lib/src/math/").seam, 2);
    assert_eq!(
        report.start_here.first().map(String::as_str),
        Some("packages/lib/src/math/")
    );
    assert!(plan.contains("## Public API"), "{plan}");
    assert!(
        plan.contains("- `@x/lib`: 3 public exports; 2 can cross the bridge as declared: `slugify`, `total`; 1 cannot: `onChange`"),
        "{plan}"
    );
    assert!(plan.contains("> Planned: the published code"), "{plan}");
    assert!(
        plan.contains("unpublished packages: `@x/demo` (1 file), `mono` (1 file)"),
        "{plan}"
    );
    let outcome = outcome.unwrap();
    let mut exports = outcome.exports.clone();
    exports.sort();
    assert_eq!(exports, ["label", "slugify", "total"]);
}

#[test]
fn the_plan_says_why_each_pick_was_chosen_and_what_it_could_not_decide() {
    use rust_anything::analyze::Scope;
    let root = std::env::temp_dir().join(format!("ra-next-{}", std::process::id()));
    let body = "export function sum(xs: number[]): number {\n  let t = 0\n  for (const x of xs) { t += x }\n  for (const x of xs) { t += x }\n  return t\n}\n".repeat(4)
        .replace("sum(", "s1(")
        .replacen("s1(", "s2(", 1)
        .replacen("s1(", "s3(", 1)
        .replacen("s1(", "s4(", 1);
    let mut files: Vec<(&str, &str)> = vec![
        ("package.json", r#"{"name":"twins"}"#),
        ("src/a/a.ts", body.as_str()),
        ("src/b/b.ts", body.as_str()),
    ];
    let odd = format!(
        "import {{ x }} from '~missing/x'\nexport function c(s: string): string {{\n  let r = ''\n{}  return r + x\n}}\nexport function d(cb: () => void): void {{ cb() }}\n",
        "  for (const ch of s) { r += ch }\n".repeat(16)
    );
    files.push(("src/c/c.ts", odd.as_str()));
    write_tree(&root, &files);
    let report = scoped(&root, Scope::default()).unwrap();
    let plan = rust_anything::report::markdown(&report, "twins");
    std::fs::remove_dir_all(&root).unwrap();

    let first = report.next.iter().find(|n| n.about == "src/a/").unwrap();
    assert!(first.why.starts_with("Pick "), "{}", first.why);
    assert!(first.why.contains(" of 3: priority"), "{}", first.why);
    assert!(
        first.undecided.iter().any(|u| u
            .starts_with("Ties with `src/b/` on priority; it comes first by name order alone.")),
        "{:?}",
        first.undecided
    );
    let odd = report.next.iter().find(|n| n.about == "src/c/").unwrap();
    assert!(
        odd.undecided
            .iter()
            .any(|u| u.contains("`~missing/x` in `src/c/c.ts`")),
        "{:?}",
        odd.undecided
    );
    assert!(
        odd.undecided
            .iter()
            .any(|u| u.starts_with("1 of 2 exports cannot cross the bridge as declared")),
        "{:?}",
        odd.undecided
    );
    assert_eq!(odd.look_at, ["src/c/c.ts"]);
    assert!(
        plan.contains("## Why these picks, and what is left to decide"),
        "{plan}"
    );
    assert!(plan.contains("- `src/a/`: Pick "), "{plan}");
}

#[test]
fn analyze_gives_byte_identical_output_whatever_order_the_files_were_written_in() {
    use rust_anything::analyze::Scope;
    let base = std::env::temp_dir().join(format!("ra-determinism-{}", std::process::id()));
    let forward = base.join("forward");
    let backward = base.join("backward");
    write_tree(&forward, MONOREPO);
    let reversed: Vec<(&str, &str)> = MONOREPO.iter().rev().copied().collect();
    write_tree(&backward, &reversed);
    let run = |root: &Path| {
        let mut out = String::new();
        for scope in [Scope::default(), Scope::everything()] {
            let report = scoped(root, scope).unwrap();
            out.push_str(&serde_json::to_string_pretty(&report).unwrap());
            out.push_str(&rust_anything::report::markdown(&report, "mono"));
        }
        let w = rust_anything::whole_app::whole_app(root, &analyze(root).unwrap());
        out.push_str(&serde_json::to_string_pretty(&w).unwrap());
        out.replace(&root.display().to_string(), "<root>")
    };
    let first = run(&forward);
    let again = run(&forward);
    let other = run(&backward);
    std::fs::remove_dir_all(&base).unwrap();
    assert_eq!(first, again);
    assert_eq!(first, other);
}

#[cfg(unix)]
#[test]
fn analyze_warns_when_the_node_on_path_is_not_the_one_the_project_asks_for() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("ra-engines-cli-{}", std::process::id()));
    let bin = base.join("bin");
    let repo = base.join("repo");
    write_tree(
        &repo,
        &[
            (
                "package.json",
                r#"{"name":"pinned","engines":{"node":">= 24.16.0"}}"#,
            ),
            (
                "src/a.ts",
                "export function f(n: number): number { return n + 1 }\n",
            ),
        ],
    );
    std::fs::create_dir_all(&bin).unwrap();
    let node = bin.join("node");
    std::fs::write(&node, "#!/bin/sh\necho v22.23.5\n").unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |range: &str| {
        std::fs::write(
            repo.join("package.json"),
            format!(r#"{{"name":"pinned","engines":{{"node":"{range}"}}}}"#),
        )
        .unwrap();
        let out = common::cli()
            .arg("analyze")
            .arg(&repo)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let old = run(">= 24.16.0");
    let fine = run("^20 || >=22");
    std::fs::remove_dir_all(&base).unwrap();
    assert!(
        old.contains(
            "> **Warning:** this machine runs Node v22.23.5 and package.json `engines.node` asks \
             for `>= 24.16.0`"
        ),
        "{old}"
    );
    assert!(!fine.contains("engines.node"), "{fine}");
}

#[test]
fn a_default_export_is_counted_with_the_named_ones() {
    let root = std::env::temp_dir().join(format!("ra-default-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"slug","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/slug.ts"),
        "export default function slugify(s: string): string {\n  return s.toLowerCase()\n}\n\n\
         export function trim(s: string): string {\n  return s.trim()\n}\n",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let total: usize = report.units.iter().map(|u| u.exports).sum();
    assert_eq!(total, 2);
}

#[test]
fn a_kept_default_class_still_collides_with_a_sibling_default_function() {
    let root = common::Scratch::new(
        std::env::temp_dir().join(format!("ra-default-class-{}", std::process::id())),
    );
    std::fs::create_dir_all(root.join("src/leaf")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"mixed","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(root.join("src/leaf/a.js"), "export default class C {}").unwrap();
    std::fs::write(
        root.join("src/leaf/b.js"),
        "export default function add(a,b) {return a+b}",
    )
    .unwrap();
    let report = analyze(&root).unwrap();
    let leaf = unit(&report, "src/leaf/");
    assert_eq!((leaf.exports, leaf.bridgeable), (2, 0));
    assert_eq!(leaf.status, Status::Caution);
    assert!(leaf.notes[0].contains("more than one default"));
    let out = common::cli()
        .arg("bridge")
        .arg(root.as_ref())
        .arg("src/leaf/")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("more than one default"));
}

#[test]
fn duplicate_default_exports_are_named_in_the_note() {
    let root = std::env::temp_dir().join(format!("ra-dup-default-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"dup","type":"module"}"#,
    )
    .unwrap();
    // The files import each other, so they form one unit.
    for (n, other) in [("a", "b"), ("b", "a")] {
        std::fs::write(
            root.join(format!("src/{n}.ts")),
            format!(
                "import {other} from './{other}'\nexport default function f(s: string): string {{\n  return s.trim()\n}}\n"
            ),
        )
        .unwrap();
    }
    let report = analyze(&root).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let notes: Vec<&String> = report.units.iter().flat_map(|u| &u.notes).collect();
    assert!(
        notes.iter().any(|n| n.contains("more than one default")),
        "{notes:?}"
    );
}

fn runtime_plan<'a>(report: &'a Report, id: &str) -> &'a rust_anything::analyze::Plan {
    report
        .next
        .iter()
        .find(|n| n.about == id)
        .and_then(|n| n.plan.as_ref())
        .unwrap_or_else(|| panic!("no plan for {id}: {:?}", report.next))
}

#[test]
fn runtime_order_keeps_small_prerequisites_and_ignores_type_cycles_and_type_only_tests() {
    use rust_anything::analyze::{Action, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-order-{}", std::process::id()));
    let large = format!(
        "import {{ add }} from './small'\nexport type T = number\nexport function publicApi(n: number): number {{\n{} return n\n}}\n",
        " n = add(n)\n".repeat(20)
    );
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"public","main":"dist/index.js"}"#,
            ),
            ("src/index.ts", &large),
            (
                "src/small.ts",
                "import type { T } from './index'\nexport function add(n: number): number { return n + 1 }\n",
            ),
            (
                "test/only-types.test.ts",
                "import type { T } from '../src/index'\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let entry = unit(&report, "src/index.ts");
    let small = unit(&report, "src/small.ts");
    assert_eq!(entry.wave, small.wave);
    assert!(entry.loc >= 20 && small.loc < 20);
    assert_eq!(entry.direct_tests, 0);
    assert_eq!(entry.seam, 1);
    assert_eq!(report.start_here, ["src/small.ts", "src/index.ts"]);
    let md = rust_anything::report::markdown(&report, "cycle");
    assert!(md.contains("| Full import wave | Unit |"));
    assert!(!md.contains("port by wave"));
    let first = runtime_plan(&report, "src/small.ts");
    assert_eq!(first.action, Action::Record);
    assert_eq!(first.runtime_wave, 0);
    assert!(first.runtime_dependencies.is_empty());
    assert!(small.notes.iter().any(|n| n.starts_with("Share types")));
    let second = runtime_plan(&report, "src/index.ts");
    assert_eq!(second.runtime_wave, 1);
    assert_eq!(second.runtime_dependencies, ["src/small.ts"]);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["next"][0]["plan"]["action"], "record");
    assert_eq!(
        json["next"][1]["plan"]["runtime_dependencies"][0],
        "src/small.ts"
    );
}

#[test]
fn blocked_and_partial_runtime_paths_are_deferred_through_barrels_but_types_are_safe() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-stop-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"blocked"}"#),
            (
                "src/blocked.ts",
                "export type T = string\nexport function run(s: string): string { return eval(s) }\n",
            ),
            ("src/barrel.ts", "export * from './blocked'\n"),
            (
                "src/uses.ts",
                "import { run } from './barrel'\nexport function call(s: string): string { return run(s) }\n",
            ),
            (
                "src/type.ts",
                "import type { T } from './blocked'\nexport function pass(s: string): string { return s }\n",
            ),
            (
                "src/partial/a.ts",
                "export function valid(s: string): string { return s }\n",
            ),
            ("src/partial/b.ts", "export function syntax( {\n"),
            (
                "src/indirect.ts",
                "import { valid } from './partial/a'\nexport function consume(s: string): string { return valid(s) }\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    let plain = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(report.start_here, ["src/type.ts"]);
    assert_eq!(plain.start_here, report.start_here);
    assert_eq!(runtime_plan(&report, "src/type.ts").action, Action::Record);
    let caller = runtime_plan(&report, "src/uses.ts");
    assert_eq!((caller.action, caller.runtime_wave), (Action::Defer, 2));
    assert!(
        caller
            .checks
            .iter()
            .any(|c| c.kind == Check::Blocked && c.unit == "src/blocked.ts")
    );
    for id in ["src/partial/", "src/indirect.ts"] {
        let p = runtime_plan(&report, id);
        assert_eq!(p.action, Action::Defer);
        assert!(
            p.checks
                .iter()
                .any(|c| c.kind == Check::Parse && c.at.as_deref() == Some("src/partial/b.ts"))
        );
    }
    let md = rust_anything::report::markdown(&report, "blocked");
    assert!(md.contains("Runtime dependency `src/blocked.ts`."), "{md}");
}

#[test]
fn a_shared_runtime_dependency_contributes_each_effect_once_and_does_not_lower_peer_scores() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-effects-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"diamond"}"#),
            (
                "src/effects.ts",
                "export function log(xs: number[]): number { xs.push(1); console.log(xs.length); return xs.length }\nexport const seed = Math.random()\nexport const home = process.env.HOME\n",
            ),
            (
                "src/a.ts",
                "import './effects'\nexport function a(n: number): number { return n }\n",
            ),
            (
                "src/b.ts",
                "import './effects'\nexport function b(n: number): number { return n }\n",
            ),
            (
                "src/c.ts",
                "import './b'\nimport './a'\nimport './b'\nexport function c(n: number): number { return n }\n",
            ),
            (
                "src/plain.ts",
                "export function plain(n: number): number { return n }\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(report.start_here[0], "src/plain.ts");
    assert_eq!(unit(&report, "src/c.ts").status, Status::Ready);
    let caller = runtime_plan(&report, "src/c.ts");
    assert_eq!(caller.action, Action::Review);
    assert_eq!(caller.runtime_wave, 2);
    assert_eq!(caller.runtime_dependencies, ["src/a.ts", "src/b.ts"]);
    for (kind, line) in [
        (Check::State, 3),
        (Check::ClockOrRandom, 2),
        (Check::Mutation, 1),
        (Check::Stdout, 1),
    ] {
        let witnesses: Vec<_> = caller.checks.iter().filter(|c| c.kind == kind).collect();
        assert_eq!(witnesses.len(), 1, "{caller:?}");
        assert_eq!(witnesses[0].unit, "src/effects.ts");
        assert_eq!(
            witnesses[0].at.as_deref(),
            Some(format!("src/effects.ts:{line}").as_str())
        );
    }
    let pick = report.next.iter().find(|n| n.about == "src/c.ts").unwrap();
    assert_eq!(pick.look_at.len(), 3);
    assert!(pick.undecided.iter().any(|n| n.contains("stdout")));
}

#[test]
fn cycle_review_counts_same_line_definitions_and_deduplicates_barrel_aliases() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-cycle-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"aliases","main":"dist/index.js"}"#,
            ),
            (
                "src/index.ts",
                "export { a as x, a as y, b } from './first'\n",
            ),
            (
                "src/first.ts",
                "import './second'\nexport function a(): number { return 1 } export function b(): number { return 2 }\n",
            ),
            ("src/second.ts", "import './first'\n"),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(unit(&report, "src/first.ts").seam, 2);
    assert_eq!(report.seam.len(), 3);
    let first = runtime_plan(&report, "src/first.ts");
    assert_eq!(first.action, Action::Review);
    assert_eq!(first.runtime_wave, 0);
    assert!(first.runtime_dependencies.is_empty());
    assert!(first.checks.iter().any(|c| c.kind == Check::Cycle));
}

#[test]
fn bridge_refusals_for_duplicate_names_defer_whole_units_and_their_callers() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-collisions-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"duplicates"}"#),
            (
                "src/nodes/base.ts",
                "export function reference(n: number): number { return n }\n",
            ),
            (
                "src/nodes/other.ts",
                "export function reference(cb: () => void): void { cb() }\n",
            ),
            (
                "src/consumer.ts",
                "import { reference } from './nodes/base'\nexport function use(n: number): number { return reference(n) }\n",
            ),
            (
                "src/spelling.ts",
                "export function fooBar(n: number): number { return n }\nexport function foo_bar(n: number): number { return n }\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    assert!(report.start_here.is_empty());
    assert_eq!(unit(&report, "src/nodes/").bridgeable, 1);
    let md = rust_anything::report::markdown(&report, "conflicts");
    assert!(md.contains("All candidate units are deferred."), "{md}");
    assert!(md.contains("`reference` is defined twice."), "{md}");
    assert!(md.contains("both become `foo_bar` in Rust."), "{md}");
    for id in ["src/nodes/", "src/consumer.ts", "src/spelling.ts"] {
        let plan = runtime_plan(&report, id);
        assert_eq!(plan.action, Action::Defer);
        let cause = plan
            .checks
            .iter()
            .find(|c| c.kind == Check::NameCollision)
            .unwrap();
        if id == "src/consumer.ts" {
            assert_eq!(cause.unit, "src/nodes/");
            continue;
        }
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_rust-anything"))
            .arg("bridge")
            .arg(&root)
            .arg(id)
            .output()
            .unwrap();
        let reason = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{id}");
        assert!(reason.contains(cause.at.as_deref().unwrap()), "{reason}");
        assert!(
            reason.contains(cause.also_at.as_deref().unwrap()),
            "{reason}"
        );
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_runtime_import_outside_the_plan_needs_review_and_a_type_only_one_does_not() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-runtime-excluded-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"excluded"}"#),
            (
                "src/boundary.ts",
                "export type T = number\nexport function f(n: number): number { return n }\n",
            ),
            (
                "src/types.ts",
                "import type { T } from './boundary'\nexport function a(n: number): number { return n }\n",
            ),
            (
                "src/values.ts",
                "import { f } from './boundary'\nexport function b(n: number): number { return f(n) }\n",
            ),
        ],
    );
    let scope = Scope::for_plan(
        Vec::new(),
        vec!["src/**".into()],
        vec!["src/boundary.ts".into()],
        false,
    );
    let report = scoped(&root, scope).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(report.start_here, ["src/types.ts", "src/values.ts"]);
    assert_eq!(runtime_plan(&report, "src/types.ts").action, Action::Record);
    let value = runtime_plan(&report, "src/values.ts");
    assert_eq!(value.action, Action::Review);
    assert!(value.checks.iter().any(|c| c.kind == Check::OutsideScope));
    let md = rust_anything::report::markdown(&report, "excluded");
    assert!(md.contains("| `src/types.ts` | ready | record |"), "{md}");
    assert!(md.contains("| `src/values.ts` | ready | review |"), "{md}");
}

#[test]
fn native_c_names_and_kept_java_overloads_do_not_create_false_name_collisions() {
    use rust_anything::analyze::{Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-overload-plan-{}", std::process::id()));
    for (file, body) in [
        (
            "src/spelling.c",
            "int fooBar(int n) { return n; }\nint foo_bar(int n) { return n; }\n",
        ),
        (
            "src/Pad.java",
            "public final class Pad {\n public static String pad(String s, int n) { return s; }\n public static String pad(String s) { return s; }\n public static int twice(int n) { return n * 2; }\n}\n",
        ),
    ] {
        write_tree(&root, &[(file, body)]);
        let report = scoped(&root, Scope::default()).unwrap();
        assert_eq!(report.start_here.len(), 1, "{report:?}");
        assert!(
            !runtime_plan(&report, &report.start_here[0])
                .checks
                .iter()
                .any(|c| c.kind == Check::NameCollision)
        );
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn kept_default_exports_do_not_add_effects_or_public_entry_credit() {
    use rust_anything::analyze::{Action, Scope};
    let root = std::env::temp_dir().join(format!("ra-overload-default-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"defaults","main":"dist/index.js"}"#,
            ),
            (
                "src/index.ts",
                "export { default as a, plain } from './unit/a'\nexport { default as b } from \"./unit/b file's.ts\"\n",
            ),
            (
                "src/unit/a.ts",
                "export default function first(n: number): number { console.log(n); return n }\nexport function plain(n: number): number { return n }\n",
            ),
            (
                "src/unit/b file's.ts",
                "export default function second(xs: number[]): number { xs.push(0); return xs.length }\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(report.start_here, ["src/unit/"]);
    assert_eq!(unit(&report, "src/unit/").seam, 1);
    assert_eq!(unit(&report, "src/unit/").bridgeable, 1);
    assert_eq!(report.seam.iter().filter(|item| item.bridgeable).count(), 1);
    let md = rust_anything::report::markdown(&report, "defaults");
    assert!(
        md.contains("Bridge files with competing default exports separately"),
        "{md}"
    );
    assert!(md.contains("rust-anything bridge <root> src/unit/a.ts"));
    let command = report
        .next
        .iter()
        .flat_map(|n| &n.undecided)
        .find(|n| n.contains("src/unit/b file"))
        .expect("quoted command");
    #[cfg(unix)]
    {
        let arg = command
            .split_once("<root> ")
            .unwrap()
            .1
            .split_once('`')
            .unwrap()
            .0;
        assert_eq!(
            rust_anything::app::shell_split(arg).unwrap(),
            ["src/unit/b file's.ts"]
        );
    }
    #[cfg(not(unix))]
    assert!(command.contains("src/unit/b file"));
    assert!(!md.contains("data-only function"));
    assert_eq!(runtime_plan(&report, "src/unit/").action, Action::Record);
}

#[test]
fn native_recording_keeps_inline_type_loads_across_compiler_modes() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-inline-types-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"inline"}"#),
            (
                "src/index.ts",
                "import { f } from './small'\nexport type T = number\nexport function a(n: number): number { return f(n) }\n",
            ),
            (
                "src/small.ts",
                "import { type T } from './index'\nexport function f(n: number): number { return n }\n",
            ),
            (
                "src/reexport.ts",
                "export { type T } from './index'\nexport function plain(): number { return 1 }\n",
            ),
            (
                "src/mixed.ts",
                "import { type T, a } from './index'\nexport function mixed(n: number): number { return a(n) }\n",
            ),
            (
                "src/side.ts",
                "import './index'\nexport function side(): number { return 1 }\n",
            ),
            (
                "test/inline.test.ts",
                "import { type T } from '../src/index'\n",
            ),
            (
                "tsconfig.app.json",
                r#"{"compilerOptions":{"verbatimModuleSyntax":true}}"#,
            ),
            (
                "src/blocked.ts",
                "export type T = string\nexport function run(s: string): string { return eval(s) }\n",
            ),
            (
                "src/inline.ts",
                "import { type T } from './blocked.ts'\nexport function f(n: number): number { return n }\n",
            ),
            (
                "src/forward.ts",
                "export { type T } from './blocked.ts'\nexport function f(n: number): number { return n }\n",
            ),
            (
                "src/decl.ts",
                "import type { T } from './blocked.ts'\nexport type { T } from './blocked.ts'\nexport function f(n: number): number { return n }\n",
            ),
        ],
    );
    // The recorder runs native Node. Compiler options don't establish that it
    // will ever run emitted JS, even for a fully resolved project.
    for config in [
        None,
        Some(r#"{"extends":"@org/config/base.json"}"#),
        Some("{"),
        Some(r#"{"files":[],"references":[{"path":"./tsconfig.app.json"}]}"#),
        Some(r#"{"extends":"./tsconfig.app.json"}"#),
        Some(
            r#"{"compilerOptions":{"verbatimModuleSyntax":false,"importsNotUsedAsValues":"remove"}}"#,
        ),
    ] {
        if let Some(config) = config {
            std::fs::write(root.join("tsconfig.json"), config).unwrap();
        }
        let report = scoped(&root, Scope::everything()).unwrap();
        assert_eq!(unit(&report, "src/index.ts").merged, ["src/small.ts"]);
        assert_eq!(unit(&report, "src/index.ts").direct_tests, 0);
        assert_eq!(runtime_plan(&report, "src/index.ts").runtime_wave, 0);
        for id in ["src/mixed.ts", "src/side.ts", "src/reexport.ts"] {
            assert_eq!(
                runtime_plan(&report, id).runtime_dependencies,
                ["src/index.ts"]
            );
        }
        for id in ["src/inline.ts", "src/forward.ts"] {
            let plan = runtime_plan(&report, id);
            assert_eq!(plan.runtime_dependencies, ["src/blocked.ts"]);
            assert_eq!(plan.action, Action::Defer, "{config:?} {id}");
            assert!(plan.checks.iter().any(|c| c.kind == Check::Blocked));
        }
        let decl = runtime_plan(&report, "src/decl.ts");
        assert!(decl.runtime_dependencies.is_empty());
        assert_eq!(decl.action, Action::Record);
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn unavailable_workspace_condition_requires_review() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-workspace-null-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "src/entry.ts",
                "export function foo(n: number): number { return n }\n",
            ),
            (
                "src/use.ts",
                "import { foo } from 'pkg'\nexport function f(n: number): number { return foo(n) }\n",
            ),
        ],
    );
    let inspect = |exports: &str| {
        std::fs::write(
            root.join("package.json"),
            format!(r#"{{"name":"pkg","exports":{{".":{exports}}}}}"#),
        )
        .unwrap();
        scoped(&root, Scope::everything()).unwrap()
    };
    for targets in [
        r#"{"types":null,"import":"./src/entry.ts","require":"./src/entry.ts"}"#,
        r#"{"default":"./src/entry.ts"}"#,
        r#"{"node":{"import":"./src/entry.ts"}}"#,
        r#""./src/%65ntry.ts""#,
        r#""./src/entry.ts?x""#,
        r#""./src/entry.ts?url=https://example.org/a%2Fb#x/y""#,
    ] {
        let report = inspect(targets);
        let plan = runtime_plan(&report, "src/use.ts");
        assert_eq!(plan.action, Action::Record, "{targets}");
        assert_eq!(plan.runtime_dependencies, ["src/entry.ts"]);
    }
    for targets in [
        r#"{"import":null,"require":"./src/entry.ts"}"#,
        r#"{"import":"./src/entry.ts","require":null}"#,
        r#"{"node":{"import":null,"require":"./src/entry.ts"},"default":"./src/entry.ts"}"#,
        r#"{"import":[],"require":"./src/entry.ts"}"#,
        r#"{"require":"./src/entry.ts"}"#,
        r#"{"custom":"./src/entry.ts"}"#,
        r#"{"import":{"custom":"./src/entry.ts"}}"#,
        r#"{"import":"src/entry.ts"}"#,
        r#""././src/entry.ts""#,
        r#""./src/entry.ts?x/../x""#,
        r#""./src/entry.ts#x/./x""#,
        r#"{"node":"./%2E/src/entry.ts","default":"./src/entry.ts"}"#,
        r#"{"0":"./src/entry.ts","default":"./src/entry.ts"}"#,
        "null",
    ] {
        let report = inspect(targets);
        let plan = runtime_plan(&report, "src/use.ts");
        assert_eq!(plan.action, Action::Review, "{targets}");
        assert!(plan.runtime_dependencies.is_empty());
        assert!(plan.checks.iter().any(|c| c.kind == Check::Workspace));
    }
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"pkg","exports":{".":"./src/entry.ts","import":"./src/entry.ts"}}"#,
    )
    .unwrap();
    let mixed = scoped(&root, Scope::everything()).unwrap();
    assert_eq!(runtime_plan(&mixed, "src/use.ts").action, Action::Review);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn node_requirements_follow_every_package_in_a_runtime_cycle() {
    use rust_anything::analyze::Scope;
    let root = std::env::temp_dir().join(format!("ra-node-cycle-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#,
            ),
            (
                "packages/a/package.json",
                r#"{"name":"a","exports":"./src/a.ts"}"#,
            ),
            (
                "packages/b/package.json",
                r#"{"name":"b","exports":"./src/b.ts"}"#,
            ),
            (
                "packages/c/package.json",
                r#"{"name":"c","exports":"./src/c.ts"}"#,
            ),
            (
                "packages/a/src/a.ts",
                "import 'b'\nexport function a(): number { return 1 }\n",
            ),
            (
                "packages/b/src/b.ts",
                "import 'a'\nimport 'node:fs'\nexport type T = number\nexport function b(): number { return 2 }\n",
            ),
            (
                "packages/b/src/helper.ts",
                "export function helper(): number { return 3 }\n",
            ),
            (
                "packages/c/src/c.ts",
                "import type { T } from 'b'\nexport function c(): number { return 4 }\n",
            ),
            ("packages/c/build.ts", "import 'node:fs'\n"),
        ],
    );
    let inspect = || scoped(&root, Scope::everything()).unwrap();
    let report = inspect();
    let runtime = |name: &str| {
        report
            .packages
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .runtime
    };
    let merged = unit(&report, "packages/a/src/a.ts");
    assert_eq!(merged.merged, ["packages/b/src/b.ts"]);
    assert_eq!(merged.bridge, Bridge::NapiRs);
    assert_eq!(runtime("a"), "node");
    assert_eq!(runtime("b"), "node");
    assert_eq!(
        unit(&report, "packages/b/src/helper.ts").bridge,
        Bridge::NapiRs
    );
    // Neither a declaration-only import nor a build script makes c/src use Node.
    assert_eq!(runtime("c"), "portable");
    assert_eq!(
        unit(&report, "packages/c/src/c.ts").bridge,
        Bridge::WasmBindgen
    );

    // If only b's separate helper uses Node, the merged unit still belongs
    // to b for the package-wide bridge decision, even though a owns its id.
    std::fs::write(
        root.join("packages/b/src/b.ts"),
        "import 'a'\nexport type T = number\nexport function b(): number { return 2 }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("packages/b/src/helper.ts"),
        "import 'node:fs'\nexport function helper(): number { return 3 }\n",
    )
    .unwrap();
    let report = inspect();
    assert_eq!(unit(&report, "packages/a/src/a.ts").bridge, Bridge::NapiRs);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn workspace_entry_edges_propagate_stops_and_leave_ambiguous_packages_for_review() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-workspace-runtime-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#,
            ),
            (
                "packages/a/package.json",
                r#"{"name":"a","main":"dist/index.js"}"#,
            ),
            (
                "packages/a/src/index.ts",
                "import { run } from '@x/b'\nexport function call(s: string): string { return run(s) }\n",
            ),
            (
                "packages/b/package.json",
                r#"{"name":"@x/b","exports":{".":{"types":"./dist/index.d.ts","import":"./dist/index.js"},"./helper":"./src/helper.ts"}}"#,
            ),
            (
                "packages/b/src/index.ts",
                "export function run(s: string): string { return eval(s) }\n",
            ),
            (
                "packages/b/src/helper.ts",
                "export function plus(n: number): number { return n+1 }\n",
            ),
            (
                "packages/c/package.json",
                r#"{"name":"c","main":"src/index.ts"}"#,
            ),
            (
                "packages/c/src/index.ts",
                "import { plus } from '@x/b/helper'\nexport function use(n: number): number { return plus(n) }\n",
            ),
            (
                "packages/d/package.json",
                r#"{"name":"d","exports":{".":{"require":"./src/require.ts","import":"./src/import.ts"}}}"#,
            ),
            (
                "packages/d/src/require.ts",
                "export function run(s: string): string { return eval(s) }\n",
            ),
            (
                "packages/d/src/import.ts",
                "export function run(s: string): string { return s }\n",
            ),
            (
                "packages/e/package.json",
                r#"{"name":"e","main":"src/index.ts"}"#,
            ),
            (
                "packages/e/src/index.ts",
                "import { run } from 'd'\nexport function call(s: string): string { return run(s) }\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    // The recording hook tries both of these source paths before package exports.
    std::fs::write(
        root.join("packages/b/package.json"),
        r#"{"name":"@x/b","exports":{".":"./src/entry.ts","./helper":"./src/entry.ts"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("packages/b/src/entry.ts"),
        "export function run(s: string): string { return s }\nexport function plus(n: number): number { return n+1 }\n").unwrap();
    let conflict = scoped(&root, Scope::default()).unwrap();
    for id in ["packages/a/src/index.ts", "packages/c/src/index.ts"] {
        let step = runtime_plan(&conflict, id);
        assert_eq!(step.action, Action::Review);
        assert!(step.checks.iter().any(|c| c.kind == Check::Workspace));
    }
    std::fs::remove_dir_all(&root).unwrap();
    let blocked = runtime_plan(&report, "packages/a/src/index.ts");
    assert_eq!(blocked.action, Action::Defer);
    assert_eq!(blocked.runtime_dependencies, ["packages/b/src/index.ts"]);
    assert!(
        blocked
            .checks
            .iter()
            .any(|c| c.kind == Check::Blocked && c.unit == "packages/b/src/index.ts")
    );
    let sub = runtime_plan(&report, "packages/c/src/index.ts");
    assert_eq!(sub.runtime_dependencies, ["packages/b/src/helper.ts"]);
    assert_eq!(sub.action, Action::Record);
    let unknown = runtime_plan(&report, "packages/e/src/index.ts");
    assert_eq!(unknown.action, Action::Review);
    assert!(unknown.runtime_dependencies.is_empty());
    assert!(unknown.checks.iter().any(|c| c.kind == Check::Workspace));
}

#[test]
fn constructor_stdout_requires_review_and_retains_the_constructor_location() {
    use rust_anything::analyze::{Action, Check, Scope};
    let root = std::env::temp_dir().join(format!("ra-ctor-output-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "src/noisy.ts",
                "export class Noisy {\n constructor() { console.log('started') }\n value(): number { return 1 }\n}\n",
            ),
            (
                "src/field.ts",
                "export class Field {\n #seed = console.log('started');\n value(): number { return 1 }\n}\n",
            ),
            (
                "src/param.ts",
                "export class Param {\n constructor(n: number = (console.log('started'), 1)) {}\n value(): number { return 1 }\n}\n",
            ),
            (
                "src/quiet.ts",
                "export class Quiet {\n constructor() { const text = \"console.log('ignored')\" }\n value(): number { return 2 }\n}\n",
            ),
        ],
    );
    let report = scoped(&root, Scope::default()).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    for id in ["src/noisy.ts", "src/field.ts", "src/param.ts"] {
        let noisy = runtime_plan(&report, id);
        assert_eq!(unit(&report, id).bridgeable, 1);
        assert_eq!(noisy.action, Action::Review);
        let expected = format!("{id}:2");
        assert!(
            noisy
                .checks
                .iter()
                .any(|c| c.kind == Check::Stdout && c.at.as_ref() == Some(&expected)),
            "{noisy:?}"
        );
    }
    assert_eq!(runtime_plan(&report, "src/quiet.ts").action, Action::Record);
}

fn unit_with<'r>(report: &'r Report, file: &str) -> &'r UnitReport {
    report
        .units
        .iter()
        .find(|u| u.files.iter().any(|f| f == file))
        .unwrap_or_else(|| panic!("no unit holds {file}: {:?}", report.units))
}

fn has_dynamic_code(unit: &UnitReport) -> bool {
    unit.risks.iter().any(|r| r.risk == Risk::DynamicCode)
}

#[test]
fn a_require_of_a_path_joined_to_dirname_is_an_internal_dependency() {
    let root = std::env::temp_dir().join(format!("ra-require-dirname-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"r","version":"1.0.0","bin":{"r":"cli.js"}}"#,
            ),
            (
                "cli.js",
                "#!/usr/bin/env node\nconst path = require(\"path\");\nif (process.argv[2] === \"x\") {\n  process.exitCode = require(path.join(__dirname, \"lib.js\")).main();\n  return;\n}\nconsole.log(\"hi\");\n",
            ),
            ("lib.js", "exports.main = () => 0;\n"),
        ],
    );
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let cli = unit_with(&report, "cli.js");
    assert_ne!(cli.status, Status::Blocked, "{cli:?}");
    assert!(!has_dynamic_code(cli), "{cli:?}");
    let lib = unit_with(&report, "lib.js");
    assert!(
        cli.id == lib.id || cli.internal_deps.contains(&lib.id),
        "{cli:?}"
    );
}

#[test]
fn a_require_through_consts_built_from_dirname_is_followed() {
    let root = std::env::temp_dir().join(format!("ra-require-consts-{}", std::process::id()));
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"u","version":"1.0.0","bin":{"u":"cli/install.js"}}"#,
            ),
            (
                "cli/install.js",
                "#!/usr/bin/env node\nconst fs = require(\"fs\");\nconst path = require(\"path\");\n\nconst args = process.argv.slice(2);\nconst root = path.join(__dirname, \"..\");\nconst skill = path.join(root, \"skills\", \"u\");\n\nif (args[0] === \"detect\") {\n  process.exitCode = require(path.join(skill, \"scripts\", \"detect.js\")).main(args.slice(1));\n} else {\n  fs.writeFileSync(path.join(skill, \"out.txt\"), \"x\");\n}\n",
            ),
            (
                "skills/u/scripts/detect.js",
                "exports.main = (args) => args.length;\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let cli = unit_with(&report, "cli/install.js");
    assert_ne!(cli.status, Status::Blocked, "{cli:?}");
    assert!(!has_dynamic_code(cli), "{cli:?}");
    let detect = unit_with(&report, "skills/u/scripts/detect.js");
    assert!(cli.internal_deps.contains(&detect.id), "{cli:?}");
}

#[test]
fn requires_fixed_at_load_time_are_followed_and_runtime_ones_stay_blocked() {
    let root = std::env::temp_dir().join(format!("ra-require-kinds-{}", std::process::id()));
    write_tree(
        &root,
        &[
            ("package.json", r#"{"name":"k","version":"1.0.0"}"#),
            ("lib/target.js", "exports.f = () => 1;\n"),
            (
                "resolve/a.js",
                "const path = require(\"path\");\nexports.g = () => require(path.resolve(__dirname, \"..\", \"lib\", \"target.js\")).f();\n",
            ),
            (
                "concat/a.js",
                "exports.g = () => require(\"../\" + \"lib/target\").f();\n",
            ),
            (
                "template/a.js",
                "const name = \"target\";\nexports.g = () => require(`../lib/${name}.js`).f();\n",
            ),
            (
                "plus/a.js",
                "exports.g = () => require(__dirname + \"/../lib/target.js\").f();\n",
            ),
            (
                "param/a.js",
                "const path = require(\"path\");\nexports.g = (name) => require(path.join(__dirname, name)).f();\n",
            ),
            (
                "argv/a.js",
                "const path = require(\"path\");\nexports.g = () => require(path.join(__dirname, process.argv[2])).f();\n",
            ),
            (
                "mutable/a.js",
                "const path = require(\"path\");\nlet dir = __dirname;\nexports.set = (d) => { dir = d; };\nexports.g = () => require(path.join(dir, \"x.js\")).f();\n",
            ),
            (
                "shadowed/a.js",
                "const path = require(\"path\");\nconst lib = path.join(__dirname, \"..\", \"lib\");\nexports.g = (lib) => require(path.join(lib, \"target.js\")).f();\n",
            ),
            ("evil/a.js", "exports.g = (s) => eval(s);\n"),
            ("ctor/a.js", "exports.g = (s) => new Function(s)();\n"),
            (
                "unfollowed/a.js",
                "const path = require(\"path\");\nconst base = path.dirname(require.resolve(\"some-pkg/package.json\"));\nexports.g = () => require(path.join(base, \"lib\", \"x.js\")).f();\n",
            ),
        ],
    );
    let report = analyze(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let target = unit_with(&report, "lib/target.js").id.clone();
    for file in ["resolve/a.js", "concat/a.js", "template/a.js", "plus/a.js"] {
        let u = unit_with(&report, file);
        assert_ne!(u.status, Status::Blocked, "{file}: {u:?}");
        assert!(!has_dynamic_code(u), "{file}: {u:?}");
        assert!(u.internal_deps.contains(&target), "{file}: {u:?}");
    }
    for file in [
        "param/a.js",
        "argv/a.js",
        "mutable/a.js",
        "shadowed/a.js",
        "evil/a.js",
        "ctor/a.js",
    ] {
        let u = unit_with(&report, file);
        assert_eq!(u.status, Status::Blocked, "{file}: {u:?}");
        assert!(has_dynamic_code(u), "{file}: {u:?}");
    }
    let unfollowed = unit_with(&report, "unfollowed/a.js");
    assert_eq!(unfollowed.status, Status::Caution, "{unfollowed:?}");
    assert!(!has_dynamic_code(unfollowed), "{unfollowed:?}");
    assert!(
        unfollowed
            .notes
            .iter()
            .any(|n| n.contains("unfollowed/a.js:3")),
        "{unfollowed:?}"
    );
}
