use std::path::{Path, PathBuf};

use rust_anything::lang::{Lang, OVERLOADED};
use rust_anything::{analyze, bridge};

const CONFIG: &str = r#"package mini;

public final class Config {
    private static Config sInstance;
    private final String locale, visitor;
    private Config(String locale, String visitor) { this.locale = locale; this.visitor = visitor; }
    public static Config instance() {
        if (sInstance == null) sInstance = new Config("en", "visitor-1");
        return sInstance;
    }
    public String getLocale() { return locale; }
    public String getVisitor() { return visitor; }
}
"#;

const QUERY: &str = r#"package mini;

public final class Query {
    private Query() { }

    public static String getContinuationQuery(String nextPageKey) {
        String continuation = String.format("\"continuation\":\"%s\"", nextPageKey);
        return "{\"context\":{\"client\":{\"hl\":\"" + Config.instance().getLocale()
                + "\",\"visitorData\":\"" + Config.instance().getVisitor() + "\"}}," + continuation + "}";
    }
}
"#;

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rust-anything-state-through-calls-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for (path, text) in files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    root
}

/// Bridges `unit` of `lang` and returns the bridged export names and the kept names with their reasons.
fn bridge_unit(lang: Lang, root: &Path, unit: &str) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let out = root.join("port");
    let outcome = bridge::bridge(&bridge::Options {
        root,
        unit,
        kind: None,
        out: Some(out.clone()),
        name: Some("mini-rs".into()),
        force: false,
        keep: Vec::new(),
        lang: Some(lang),
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })?;
    let manifest = bridge::Manifest::load(&out)?;
    Ok((
        outcome.exports,
        manifest
            .js_only
            .into_iter()
            .map(|j| format!("{}: {}", j.name, j.reason))
            .collect(),
    ))
}

#[test]
fn a_function_that_reaches_app_state_through_another_stays_in_java() {
    let root = project(
        "repro",
        &[("mini/Config.java", CONFIG), ("mini/Query.java", QUERY)],
    );
    let err = bridge_unit(Lang::Java, &root, "mini")
        .unwrap_err()
        .to_string();
    let report = analyze::analyze_lang(&root, Lang::Java).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(err.contains("instance (uses the class `Config`)"), "{err}");
    assert!(
        err.contains("getContinuationQuery (reads app state (`Config.instance`))"),
        "{err}"
    );
    let unit = report
        .units
        .iter()
        .find(|u| u.id.trim_end_matches('/') == "mini")
        .unwrap();
    assert_eq!(unit.bridgeable, 0);
}

#[test]
fn the_chain_is_followed_and_the_pure_rest_is_bridged() {
    let query = r#"package mini;

public final class Query {
    public static String getContinuationQuery(String nextPageKey) {
        return Config.instance().getLocale() + nextPageKey;
    }
    public static String page(String key) { return "page:" + getContinuationQuery(key); }
    public static int twice(int n) { return n * 2; }
}
"#;
    let root = project(
        "chain",
        &[("mini/Config.java", CONFIG), ("mini/Query.java", query)],
    );
    let result = bridge_unit(Lang::Java, &root, "mini");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["twice"]);
    assert_eq!(
        kept,
        [
            "instance: uses the class `Config`",
            "getContinuationQuery: reads app state (`Config.instance`)",
            "page: calls `Query.getContinuationQuery`, which reads app state (`Config.instance`)",
        ]
    );
}

#[test]
fn a_seam_over_a_bigdecimal_method_is_bridged_and_one_over_state_is_not() {
    // `BigDecimal` keeps `fee` in Java but is no state, so the text seam over it is bridged;
    // `localized` also reads a singleton, which its seam inherits.
    let fees = r#"package mini;

import java.math.BigDecimal;
import java.math.RoundingMode;

public final class Fees {
    public static BigDecimal fee(BigDecimal amount) {
        return amount.multiply(new BigDecimal("0.0175")).setScale(2, RoundingMode.HALF_UP);
    }
    public static BigDecimal localized(BigDecimal amount) {
        return amount.add(new BigDecimal(Config.instance().getLocale().length()));
    }
    public static String feeText(String amount) { return fee(new BigDecimal(amount)).toString(); }
    public static String localizedText(String amount) {
        return localized(new BigDecimal(amount)).toString();
    }
}
"#;
    let root = project(
        "bigdecimal",
        &[("mini/Config.java", CONFIG), ("mini/Fees.java", fees)],
    );
    let result = bridge_unit(Lang::Java, &root, "mini");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["feeText"], "{kept:?}");
    let reason = |name: &str| {
        kept.iter()
            .find(|k| k.starts_with(&format!("{name}: ")))
            .cloned()
            .unwrap_or_else(|| panic!("{name} is not kept: {kept:?}"))
    };
    assert!(
        reason("fee").contains("uses `java.math.BigDecimal`, an immutable JDK value"),
        "{kept:?}"
    );
    assert_eq!(
        reason("localized"),
        "localized: reads app state (`Config.instance`)"
    );
    assert!(
        reason("localizedText").contains("which reads app state (`Config.instance`)"),
        "{kept:?}"
    );
}

#[test]
fn a_call_to_a_function_kept_for_its_signature_alone_does_not_keep_the_caller() {
    let source = r#"package mini;

public final class Pad {
    public static String pad(String s, int n) { return s; }
    public static String pad(String s) { return pad(s, 8); }
    public static String title(String s) { return pad(s).toUpperCase(); }
}
"#;
    let root = project("overload", &[("mini/Pad.java", source)]);
    let result = bridge_unit(Lang::Java, &root, "mini");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["title"]);
    assert_eq!(kept, [format!("pad: {OVERLOADED}")]);
}

#[test]
fn a_kotlin_function_that_reaches_an_object_through_another_stays_in_kotlin() {
    let config = "package mini\n\nclass Config(val locale: String)\n\nobject Settings {\n    \
                  @JvmStatic\n    fun instance(): Config { return Config(\"en\") }\n}\n";
    let query = "package mini\n\nfun continuationQuery(key: String): String {\n    \
                 return Settings.instance().locale + key\n}\n\n\
                 fun twice(n: Int): Int {\n    return n * 2\n}\n";
    let root = project(
        "kotlin",
        &[("mini/Config.kt", config), ("mini/Query.kt", query)],
    );
    let result = bridge_unit(Lang::Kotlin, &root, "mini");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["twice"]);
    assert_eq!(
        kept,
        [
            "instance: uses the class `Config`",
            "continuationQuery: reads app state (`Settings.instance`)",
        ]
    );
}

const LOCALE_MANAGER: &str = r#"package mini.common;

public final class LocaleManager {
    private static LocaleManager sInstance;
    public static LocaleManager instance() {
        if (sInstance == null) sInstance = new LocaleManager();
        return sInstance;
    }
    public String getLanguage() { return "en"; }
}
"#;

const APP_SERVICE: &str = r#"package mini.common;

public final class AppService {
    private static final AppService INSTANCE = new AppService();
    public static AppService getInstance() { return INSTANCE; }
    public String getVisitorData() { return "visitor-1"; }
}
"#;

#[test]
fn a_function_that_reads_a_singleton_of_another_unit_stays_in_java() {
    let query = r#"package mini.search;

import mini.common.AppService;
import mini.common.LocaleManager;

public final class Query {
    public static String getContinuationQuery(String nextPageKey) {
        String continuation = String.format("\"continuation\":\"%s\"", nextPageKey);
        return LocaleManager.instance().getLanguage() + continuation;
    }
    public static String visitor(String key) { return AppService.getInstance().getVisitorData() + key; }
    public static String page(String key) { return "page:" + getContinuationQuery(key); }
    public static int twice(int n) { return n * 2; }
}
"#;
    let root = project(
        "singleton",
        &[
            ("mini/common/LocaleManager.java", LOCALE_MANAGER),
            ("mini/common/AppService.java", APP_SERVICE),
            ("mini/search/Query.java", query),
        ],
    );
    let result = bridge_unit(Lang::Java, &root, "mini/search");
    let readme = std::fs::read_to_string(root.join("port/README.md")).unwrap_or_default();
    let report = analyze::analyze_lang(&root, Lang::Java).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["twice"]);
    assert_eq!(
        kept,
        [
            "getContinuationQuery: reads app state (`LocaleManager.instance`)",
            "visitor: reads app state (`AppService.getInstance`)",
            "page: calls `Query.getContinuationQuery`, which reads app state (`LocaleManager.instance`)",
        ]
    );
    assert!(readme.contains("## Kept in Java"), "{readme}");
    assert!(
        readme.contains(
            "- `getContinuationQuery` (`mini/search/Query.java:7`): reads app state \
             (`LocaleManager.instance`)"
        ),
        "{readme}"
    );
    let unit = report
        .units
        .iter()
        .find(|u| u.id.trim_end_matches('/') == "mini/search")
        .unwrap();
    assert_eq!(unit.bridgeable, 1);
    let state = unit
        .risks
        .iter()
        .find(|r| r.risk == rust_anything::risks::Risk::AppState)
        .expect("the plan lists app state");
    assert_eq!(state.count, 2, "{:?}", unit.risks);
}

#[test]
fn a_function_that_reads_a_static_field_that_changes_stays_in_java() {
    let counter = r#"package mini;

public final class Counter {
    private static int sCount;
    private static final int LIMIT = 10;
    public static int next() { return ++sCount; }
    public static int peek() { return Counter.sCount; }
    public static int limit(int n) { return Math.min(n, LIMIT); }
    public static int shadow(int sCount) { return sCount + 1; }
    public static long now() { return System.currentTimeMillis(); }
    public static String stamped(String key) { return key + now(); }
}
"#;
    let root = project("static-field", &[("mini/Counter.java", counter)]);
    let result = bridge_unit(Lang::Java, &root, "mini");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["limit", "shadow"]);
    assert_eq!(
        kept,
        [
            "next: reads app state (the static field `sCount`)",
            "peek: reads app state (the static field `sCount`)",
            "now: reads the clock (`System.currentTimeMillis`)",
            "stamped: calls `Counter.now`, which reads the clock (`System.currentTimeMillis`)",
        ]
    );
}

#[test]
fn a_kotlin_function_that_reads_a_singleton_of_another_unit_stays_in_kotlin() {
    let query = "package mini.search\n\nimport mini.common.LocaleManager\n\n\
                 fun continuationQuery(key: String): String {\n    \
                 return LocaleManager.getInstance().language + key\n}\n\n\
                 fun twice(n: Int): Int {\n    return n * 2\n}\n";
    let root = project(
        "kotlin-singleton",
        &[
            ("mini/common/LocaleManager.java", LOCALE_MANAGER),
            ("mini/search/Query.kt", query),
        ],
    );
    let result = bridge_unit(Lang::Kotlin, &root, "mini/search");
    std::fs::remove_dir_all(&root).unwrap();
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["twice"]);
    assert_eq!(
        kept,
        ["continuationQuery: reads app state (`LocaleManager.getInstance`)"]
    );
}

#[test]
fn a_call_to_a_function_that_returns_an_object_names_the_chain() {
    let query = r#"package mini;

public final class Query {
    public static Config load() { return null; }
    public static String locale(String key) { return load().getLocale() + key; }
}
"#;
    let root = project(
        "returns-object",
        &[("mini/Config.java", CONFIG), ("mini/Query.java", query)],
    );
    let err = bridge_unit(Lang::Java, &root, "mini")
        .unwrap_err()
        .to_string();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(
        err.contains("locale (calls `Query.load`, which uses the class `Config`)"),
        "{err}"
    );
}

const CROSS_LOCALE_MANAGER: &str = r#"package c;

public final class LocaleManager {
    private static LocaleManager sInstance;
    private final String locale;
    private LocaleManager(String locale) { this.locale = locale; }
    public static LocaleManager instance() {
        if (sInstance == null) sInstance = new LocaleManager("en");
        return sInstance;
    }
    public String getLocale() { return locale; }
}
"#;

const CROSS_POST_DATA_HELPER: &str = r#"package b;

import c.LocaleManager;

public final class PostDataHelper {
    private PostDataHelper() { }
    public static String createQueryTV(String key) {
        return "{\"hl\":\"" + LocaleManager.instance().getLocale() + "\",\"key\":\"" + key + "\"}";
    }
}
"#;

const CROSS_UNIT_QUERY: &str = r#"package a;

import b.PostDataHelper;

public final class Query {
    private Query() { }
    public static String getContinuationQuery(String key) {
        return PostDataHelper.createQueryTV(key);
    }
    public static int twice(int n) { return n * 2; }
}
"#;

#[test]
fn a_helper_in_another_unit_carries_the_state_it_reads() {
    // Issue #1042: `Query -> PostDataHelper -> LocaleManager` is three files in three packages. The
    // caller used to be bridged as a pure stub because only the unit's own functions were followed.
    let root = project(
        "cross-unit",
        &[
            ("a/Query.java", CROSS_UNIT_QUERY),
            ("b/PostDataHelper.java", CROSS_POST_DATA_HELPER),
            ("c/LocaleManager.java", CROSS_LOCALE_MANAGER),
        ],
    );
    let result = bridge_unit(Lang::Java, &root, "a");
    let report = analyze::analyze_lang(&root, Lang::Java);
    let _ = std::fs::remove_dir_all(&root);

    let (exports, kept) = result.unwrap();
    assert_eq!(
        exports,
        ["twice"],
        "only the pure function is bridged: {kept:?}"
    );
    let reason = kept.join(" | ");
    assert!(
        reason.contains("calls `PostDataHelper.createQueryTV`"),
        "the reason names the helper: {reason}"
    );
    assert!(
        reason.contains("`LocaleManager.instance`"),
        "and the state it reaches: {reason}"
    );
    let report = report.unwrap();
    let unit = report
        .units
        .iter()
        .find(|u| u.id.trim_end_matches('/') == "a")
        .unwrap();
    assert_eq!(unit.bridgeable, 1, "analyze agrees with bridge");
}

const TWO_STEP_HELPER: &str = r#"package b;

import c.LocaleManager;

public final class PostDataHelper {
    private PostDataHelper() { }
    public static String language() { return LocaleManager.instance().getLocale(); }
    public static String createQueryTV(String key) {
        return "{\"hl\":\"" + language() + "\",\"key\":\"" + key + "\"}";
    }
}
"#;

const PACKAGE_QUALIFIED_QUERY: &str = r#"package a;

public final class Query {
    private Query() { }
    public static String getContinuationQuery(String key) {
        return b.PostDataHelper.createQueryTV(key);
    }
}
"#;

#[test]
fn a_helper_reaches_state_through_its_own_calls_and_a_package_qualified_name() {
    // The three points of #1100's review: `b.PostDataHelper.createQueryTV` is the same helper as
    // `PostDataHelper.createQueryTV`, and `createQueryTV` reaches `LocaleManager.instance` through its
    // own same-file `language()`.
    let root = project(
        "two-step",
        &[
            ("a/Query.java", PACKAGE_QUALIFIED_QUERY),
            ("b/PostDataHelper.java", TWO_STEP_HELPER),
            ("c/LocaleManager.java", CROSS_LOCALE_MANAGER),
        ],
    );
    // Every export stays: `bridge` refuses the unit and names the chain.
    let err = bridge_unit(Lang::Java, &root, "a").unwrap_err().to_string();
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        err.contains("calls `b.PostDataHelper.createQueryTV`"),
        "the reason keeps the call as written: {err}"
    );
    assert!(
        err.contains("which calls `PostDataHelper.language`"),
        "and the helper's own hop: {err}"
    );
    assert!(
        err.contains("LocaleManager.instance"),
        "the state reached two hops away: {err}"
    );
}

const PURE_HELPER: &str = r#"package b;

public final class PureHelper {
    private PureHelper() { }
    public static String value() { return "pure"; }
}
"#;

const STATEFUL_HELPER: &str = r#"package b;

import c.LocaleManager;

public final class StatefulHelper {
    private StatefulHelper() { }
    public static String value() { return LocaleManager.instance().getLocale(); }
}
"#;

const CALLER_OF_THE_PURE_ONE: &str = r#"package a;

import b.PureHelper;

public final class Query {
    private Query() { }
    public static String run(String key) { return PureHelper.value() + key; }
}
"#;

#[test]
fn a_same_named_method_of_another_class_does_not_block_the_caller() {
    // #1100's review: `PureHelper.value()` is not `StatefulHelper.value()`, even though both are
    // `value`.
    let root = project(
        "same-name",
        &[
            ("a/Query.java", CALLER_OF_THE_PURE_ONE),
            ("b/PureHelper.java", PURE_HELPER),
            ("b/StatefulHelper.java", STATEFUL_HELPER),
            ("c/LocaleManager.java", CROSS_LOCALE_MANAGER),
        ],
    );
    let result = bridge_unit(Lang::Java, &root, "a");
    let _ = std::fs::remove_dir_all(&root);
    let (exports, kept) = result.unwrap();
    assert_eq!(
        exports,
        ["run"],
        "the pure helper's caller stays bridgeable: {kept:?}"
    );
    assert!(kept.is_empty(), "{kept:?}");
}

const PURE_HELPER_IN_A: &str = r#"package a;

public final class PureHelper {
    private PureHelper() { }
    public static String value() { return "pure"; }
}
"#;

const SAME_CLASS_OTHER_PACKAGE: &str = r#"package b;

import c.LocaleManager;

public final class PureHelper {
    private PureHelper() { }
    public static String value() { return LocaleManager.instance().getLocale(); }
}
"#;

const QUALIFIED_PURE_CALLER: &str = r#"package q;

public final class Query {
    private Query() { }
    public static String run(String key) { return a.PureHelper.value() + key; }
}
"#;

#[test]
fn a_package_qualified_call_does_not_match_a_class_in_another_package() {
    // #1100's review: `a.PureHelper.value()` is not `b.PureHelper.value`, though both end in
    // `PureHelper.value`.
    let root = project(
        "other-package",
        &[
            ("q/Query.java", QUALIFIED_PURE_CALLER),
            ("a/PureHelper.java", PURE_HELPER_IN_A),
            ("b/PureHelper.java", SAME_CLASS_OTHER_PACKAGE),
            ("c/LocaleManager.java", CROSS_LOCALE_MANAGER),
        ],
    );
    let result = bridge_unit(Lang::Java, &root, "q");
    let _ = std::fs::remove_dir_all(&root);
    let (exports, kept) = result.unwrap();
    assert_eq!(exports, ["run"], "the `a` helper is pure: {kept:?}");
    assert!(kept.is_empty(), "{kept:?}");
}

const KOTLIN_SETTINGS: &str = r#"package com.example

object Config {
    private var locale = "en"

    @JvmStatic
    fun value(): String = locale
}
"#;

const KOTLIN_QUERY: &str = r#"package com.example.query

import com.example.Config

object Query {
    @JvmStatic
    fun run(key: String): String = Config.value() + key

    @JvmStatic
    fun twice(n: Int): Int = n * 2
}
"#;

#[test]
fn a_kotlin_object_member_in_another_file_is_matched_by_its_declaring_object() {
    let root = project(
        "kotlin-object",
        &[
            ("settings/Settings.kt", KOTLIN_SETTINGS),
            ("query/Query.kt", KOTLIN_QUERY),
        ],
    );
    let (functions, _) = rust_anything::lang::exports(Lang::Kotlin, "query/Query.kt", KOTLIN_QUERY);
    let outside = bridge::outside_state_calls(Lang::Kotlin, &root, &mut None, &functions);
    let _ = std::fs::remove_dir_all(&root);
    let states: Vec<String> = functions
        .iter()
        .zip(bridge::state_through_calls_with(&functions, &outside))
        .map(|(f, why)| format!("{}: {why:?}", f.name))
        .collect();
    assert!(
        states[0].starts_with("run: Some(\"calls `Config.value`, which "),
        "{states:?}"
    );
    assert_eq!(states[1], "twice: None", "{states:?}");
}
