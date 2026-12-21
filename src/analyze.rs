//! Builds the migration plan: units, their dependency graph, port order and readiness.
//!
//! A *unit* is the smallest thing we suggest porting at once: a folder of source files,
//! or a single file that sits directly in a package's source root.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::lang::Lang;
use crate::risks::{Risk, Severity};
use crate::ts::deps::{self, Fit};
use crate::ts::discover::{self, FileKind, Package, Workspace};
use crate::ts::scan::{self, FileFacts, Platform};

mod next;
mod order;
mod scope;
mod seam;

pub use next::Next;
pub use order::{Action, Check, Evidence, Plan};
pub use scope::{LeftOut, PackageScope, Reason, Scope, ScopeReport};
pub use seam::SeamItem;

/// Version of the JSON output. Bump on any breaking change to its shape.
pub const SCHEMA: &str = "rust-anything/analyze@1";
const SAMPLES_PER_RISK: usize = 3;
/// Prefer units at least this large unless the repo is small or they are prerequisites.
const MIN_CANDIDATE_LOC: usize = 20;
/// A unit with more high-severity risk hits than this is `caution`, not `ready`.
const MAX_READY_HIGH_HITS: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Good to port now.
    Ready,
    /// Portable, with risks to handle first.
    Caution,
    /// Depends on something with no Rust equivalent, or on dynamic code.
    Blocked,
    /// UI or editor code: stays in JS/TS.
    Keep,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Caution => "caution",
            Self::Blocked => "blocked",
            Self::Keep => "keep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Bridge {
    NapiRs,
    WasmBindgen,
    /// Keep in the source language (named for JS, the first language; applies to all).
    KeepInJs,
    Pyo3,
    /// A C ABI: drop-in `extern "C"` functions for C.
    CAbi,
    /// Go through cgo over a C ABI.
    Cgo,
    /// Ruby through a magnus native extension. `--json` keeps the value `fiddle`, which the
    /// bridge was called before it generated magnus crates, so readers of it keep working.
    #[serde(rename = "fiddle")]
    Magnus,
    Jni,
    /// PHP through its FFI extension over a C ABI.
    PhpFfi,
    DotnetFfi,
    /// PowerShell through P/Invoke over a C ABI, declared at run time with Reflection.Emit.
    PwshFfi,
    /// Swift through a C module map over a C ABI.
    SwiftFfi,
}

impl Bridge {
    pub fn label(self) -> &'static str {
        match self {
            Self::NapiRs => "napi-rs",
            Self::WasmBindgen => "wasm-bindgen",
            Self::KeepInJs => "keep",
            Self::Pyo3 => "PyO3",
            Self::CAbi => "C ABI",
            Self::Cgo => "cgo",
            Self::Magnus => "magnus",
            Self::Jni => "JNI",
            Self::PhpFfi => "PHP FFI (C ABI)",
            Self::DotnetFfi => "P/Invoke (C ABI)",
            Self::PwshFfi => "PowerShell P/Invoke (C ABI)",
            Self::SwiftFfi => "Swift module map (C ABI)",
        }
    }

    /// The bridge a language uses for code that can move.
    pub fn for_lang(lang: Lang) -> Self {
        match lang {
            Lang::Ts => Self::NapiRs,
            Lang::Python => Self::Pyo3,
            Lang::C => Self::CAbi,
            Lang::Go => Self::Cgo,
            Lang::Ruby => Self::Magnus,
            Lang::Java | Lang::Kotlin => Self::Jni,
            Lang::Php => Self::PhpFfi,
            Lang::Csharp => Self::DotnetFfi,
            Lang::Powershell => Self::PwshFfi,
            Lang::Swift => Self::SwiftFfi,
        }
    }
}

/// The Rust counterpart of a dependency, from the language's table.
pub fn crate_for(lang: Lang, name: &str) -> Option<deps::CrateMatch> {
    match lang {
        Lang::Ts => deps::lookup(name),
        Lang::Python => crate::lang::python::lookup(name),
        _ => crate::lang::lookup(lang, name),
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub language: Lang,
    pub summary: Summary,
    pub packages: Vec<PackageReport>,
    pub units: Vec<UnitReport>,
    /// Unit ids suggested as the first ports, best first.
    pub start_here: Vec<String>,
    pub dependencies: Vec<DependencyReport>,
    /// `analyze --whole-app`: entry points, every dependency, pieces and decisions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whole_app: Option<crate::whole_app::WholeApp>,
    /// Problems with the input itself, such as every source file being excluded by ignore rules.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ScopeReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seam: Vec<SeamItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<Next>,
}

/// How the warning for a folder with no source of a supported language starts; the folder follows.
pub const NO_SOURCE: &str = "no source files of a supported language \
    (TS/JS, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell, Swift)";

impl Report {
    /// The warning that the folder has no source file of a supported language, when `analyze`
    /// gave it: the plan and the port map say so instead of describing an empty project.
    pub fn no_source_warning(&self) -> Option<&str> {
        self.warnings
            .iter()
            .map(String::as_str)
            .find(|w| w.starts_with(NO_SOURCE))
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub packages: usize,
    pub source_files: usize,
    pub test_files: usize,
    pub ui_files: usize,
    pub loc: usize,
    pub units: usize,
    pub ready: usize,
    pub caution: usize,
    pub blocked: usize,
    pub keep: usize,
    pub parse_errors: usize,
}

#[derive(Debug, Serialize)]
pub struct PackageReport {
    pub name: String,
    pub dir: String,
    /// Position in dependency order: packages come after the workspace packages they use.
    pub order: usize,
    /// `node` when any of its code uses Node APIs, else `portable`.
    pub runtime: &'static str,
    pub workspace_deps: Vec<String>,
    pub test_files: usize,
    pub units: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnitReport {
    pub id: String,
    pub package: String,
    pub files: Vec<String>,
    pub loc: usize,
    /// Port order inside the repo: a unit's dependencies are in earlier waves.
    pub wave: usize,
    /// 0-100: how safe and easy a port looks from the code alone.
    pub readiness: u32,
    pub status: Status,
    pub bridge: Bridge,
    pub platforms: Vec<Platform>,
    pub risks: Vec<RiskReport>,
    pub internal_deps: Vec<String>,
    pub workspace_deps: Vec<String>,
    pub external_deps: Vec<String>,
    /// Test files importing values or explicitly loading this unit for side effects.
    pub direct_tests: usize,
    /// Units that import this one.
    pub fan_in: usize,
    /// Loops and string-offset operations per 100 lines: a rough hint of compute-heavy code.
    pub density: f64,
    /// 0-100: readiness balanced with value (compute-heavy, tested, big enough to matter).
    /// Used to rank peers with comparable runtime dependencies and review needs.
    pub priority: u32,
    /// Exported functions and classes, and how many of them can cross a bridge unchanged.
    pub exports: usize,
    pub bridgeable: usize,
    /// Files of the unit with a syntax error, or that are not valid UTF-8: the export list above
    /// may be missing functions that follow the error, so `bridge` refuses it without `--force`.
    pub parse_errors: usize,
    /// Which of the unit's `files` those are, so bridging one file of the unit is judged by that
    /// file alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parse_error_files: Vec<String>,
    pub notes: Vec<String>,
    /// The notes that explain `status` when it is blocked or keep, for `map`.
    #[serde(skip)]
    pub reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seam: usize,
    #[serde(skip)]
    pub unresolved_imports: Vec<(String, String)>,
    #[serde(skip)]
    pub action: Option<Action>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Serialize)]
pub struct RiskReport {
    pub risk: Risk,
    pub severity: Severity,
    pub count: usize,
    /// `path:line` of the first occurrences.
    pub samples: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DependencyReport {
    pub name: String,
    pub used_by: usize,
    pub crates: Option<&'static str>,
    /// `good`, `partial`, `none`, or `unknown` when the table has no entry.
    pub fit: &'static str,
    pub note: &'static str,
}

/// What an import specifier points at.
enum Target {
    File(usize),
    Workspace(String),
    External(String),
    Platform,
    Unresolved,
}

#[derive(Default)]
struct UnitBuild {
    id: String,
    package: usize,
    files: Vec<usize>,
    ui: bool,
    loc: usize,
    loops: usize,
    risks: BTreeMap<Risk, (usize, Vec<String>)>,
    platforms: BTreeSet<Platform>,
    deps: BTreeSet<usize>,
    runtime_deps: BTreeSet<usize>,
    runtime_packages: BTreeSet<String>,
    unresolved_workspace: bool,
    workspace_deps: BTreeSet<String>,
    external_deps: BTreeSet<String>,
    unresolved: usize,
    /// One note per parameter decoded inside an exported function (TS/JS).
    decoded: Vec<String>,
    unfollowed_requires: Vec<String>,
    parse_errors: usize,
    /// The files that counted in `parse_errors`.
    parse_error_files: Vec<usize>,
    direct_tests: usize,
    fan_in: usize,
    merged: Vec<String>,
    unresolved_imports: Vec<(String, String)>,
    left_out: BTreeSet<String>,
}

/// Compiled or packaged files: what someone may point `analyze` at instead of source.
const COMPILED: [&str; 17] = [
    "apk", "aab", "ipa", "xapk", "jar", "war", "aar", "class", "dex", "exe", "dll", "so", "dylib",
    "wasm", "pyc", "msi", "appimage",
];

fn compiled_files(root: &Path) -> usize {
    use crate::walk::Entries;
    crate::walk::filtered(root, |e| e.file_name() != ".git")
        .standard_filters(false)
        .max_depth(Some(4))
        .entries()
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| COMPILED.contains(&x.to_string_lossy().to_lowercase().as_str()))
        })
        .count()
}

fn compiled_hint() -> &'static str {
    "rust-anything ports source code: it parses functions, records what they do, and checks the \
     Rust port against the running original. A compiled app (an APK, a JAR, an .exe) has no \
     source to port and no way to record it function by function. Point it at the app's source \
     folder instead; for an app you only have as a binary, writing a new Rust app from its \
     visible behavior is a separate project"
}

/// The source files of *other* supported languages under `root`, by language: a repository is analysed
/// as one language, and a file of another one is not a source file here. Counting them lets the plan
/// say why a mixed folder came out empty instead of saying nothing.
fn other_language_sources(root: &Path, lang: Lang) -> Vec<(Lang, usize)> {
    present_languages(root)
        .into_iter()
        .filter(|other| *other != lang)
        .filter_map(|other| {
            let n = discovered(other, root);
            (n > 0).then_some((other, n))
        })
        .collect()
}

/// The languages with a file of one of their extensions under `root`, in the order of their names.
fn present_languages(root: &Path) -> Vec<Lang> {
    use crate::walk::Entries;
    use clap::ValueEnum;
    let mut present: BTreeMap<&'static str, Lang> = BTreeMap::new();
    for entry in crate::walk::builder(root).entries().flatten() {
        // `.flatten()` yields directories too: a folder called `example.py` is not a Python source.
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(ext) = entry.path().extension().and_then(|e| e.to_str()) else {
            continue;
        };
        for lang in Lang::value_variants() {
            if lang.extensions().contains(&ext) {
                present.entry(lang.name()).or_insert(*lang);
            }
        }
    }
    present.into_values().collect()
}

/// The source files `lang`'s own discovery finds under `root`; none when it fails.
fn discovered(lang: Lang, root: &Path) -> usize {
    let ws = match lang {
        Lang::Ts => discover::discover(root),
        _ => crate::lang::discover(lang, root),
    };
    ws.map_or(0, |ws| ws.files.len())
}

/// The source files ignore rules keep out of each language's own discovery under `root`, for the
/// languages with no source found there (`found` says which have some), in the order of their
/// names. For those, all their discovery finds with the rules off is what the rules exclude. So a
/// folder that discovery skips anyway (a virtual environment, C# build output, a Go folder starting
/// with `_`) holds no ignored source.
fn ignored_sources(root: &Path, found: impl Fn(Lang) -> bool) -> Vec<(Lang, usize)> {
    crate::walk::without_ignore_rules(|| present_languages(root))
        .into_iter()
        .filter(|lang| !found(*lang))
        .filter_map(|lang| {
            let n = crate::walk::without_ignore_rules(|| discovered(lang, root));
            (n > 0).then_some((lang, n))
        })
        .collect()
}

/// "1 file of Go, 2 files of Python": counts of files by language, as the warnings name them.
fn files_of(counts: &[(Lang, usize)]) -> String {
    counts
        .iter()
        .map(|(lang, n)| format!("{} of {}", crate::report::count(*n, "file"), lang.name()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// C++ sources and plain C sources under `root`: `.h` files count for neither, since both
/// languages use them.
fn cpp_and_c_sources(root: &Path) -> (usize, usize) {
    use crate::walk::Entries;
    let (mut cpp, mut c) = (0, 0);
    for entry in crate::walk::builder(root)
        .hidden(true)
        .require_git(false)
        .entries()
        .flatten()
    {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        match entry.path().extension().and_then(|e| e.to_str()) {
            Some("cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "ipp" | "tpp" | "mm") => {
                cpp += 1
            }
            Some("c") => c += 1,
            _ => {}
        }
    }
    (cpp, c)
}

fn cpp_hint(root: &Path, cpp: usize, c: usize) -> String {
    format!(
        "{} holds {} and {}: it is a C++ codebase, and rust-anything has no C++ adapter yet \
         (requested in #200). Its C adapter would read only the `.h` and `.c` files and come out \
         as parse errors and a wrong plan. To port the whole program, record it as a black box \
         with `rust-anything app record` and check the Rust version with `app replay`. To port \
         its plain C parts, point `analyze` at a folder of them",
        root.display(),
        crate::report::count(cpp, "C++ file"),
        crate::report::count(c, "C file"),
    )
}

pub fn analyze(root: &Path) -> Result<Report> {
    // A crate folder made by `bridge` stands for the repository its manifest names, as it does for
    // `map`, `rules` and `log` (#1743). `analyze_lang` is `bridge`'s entry point and does not
    // resolve, because `bridge` builds the crate it was given (review of #1766).
    analyze_opts(&crate::rules::repo_of(root), None)
}

pub fn analyze_lang(root: &Path, lang: Lang) -> Result<Report> {
    analyze_opts(root, Some(lang))
}

pub fn analyze_opts(root: &Path, requested_lang: Option<Lang>) -> Result<Report> {
    analyze_workspace(root, requested_lang).map(|(report, _)| report)
}

pub fn analyze_workspace(root: &Path, requested_lang: Option<Lang>) -> Result<(Report, Workspace)> {
    analyze_inner(root, requested_lang, &Scope::everything(), false)
}

pub fn analyze_scoped(root: &Path, requested_lang: Option<Lang>, scope: &Scope) -> Result<Report> {
    analyze_scoped_workspace(root, requested_lang, scope).map(|(report, _)| report)
}

pub fn analyze_scoped_workspace(
    root: &Path,
    requested_lang: Option<Lang>,
    scope: &Scope,
) -> Result<(Report, Workspace)> {
    analyze_inner(root, requested_lang, scope, true)
}

fn analyze_inner(
    root: &Path,
    requested_lang: Option<Lang>,
    scope: &Scope,
    plan: bool,
) -> Result<(Report, Workspace)> {
    let lang = requested_lang.unwrap_or_else(|| Lang::detect(root));
    if !root
        .try_exists()
        .with_context(|| format!("reading {}", root.display()))?
    {
        bail!("no folder {}", root.display());
    }
    if root.is_file() {
        let ext = root
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if COMPILED.contains(&ext.as_str()) {
            bail!(
                "{} is a compiled .{ext} file. {}",
                root.display(),
                compiled_hint()
            );
        }
        bail!(
            "{} is a file; `analyze` takes the folder of a project's source code",
            root.display()
        );
    }
    let cpp_warning = if lang == Lang::C {
        let (cpp, c) = cpp_and_c_sources(root);
        if cpp > c && requested_lang.is_none() {
            bail!("{}", cpp_hint(root, cpp, c));
        }
        (cpp > c).then(|| cpp_hint(root, cpp, c))
    } else {
        None
    };
    let ws = match lang {
        Lang::Ts => discover::discover(root)?,
        _ => crate::lang::discover(lang, root)?,
    };
    let exports_early =
        lang == Lang::Python && scope.packages.is_empty() && scope.include.is_empty();
    let scan_file = |file: &discover::SourceFile| -> Option<(FileFacts, bool, Option<Exports>)> {
        // Go requires UTF-8. Parsing a transcoded or lossy source here can
        // report a different file from the one the package pass will read.
        let (text, lossy) = if lang == Lang::Go && file.kind == FileKind::Source {
            (std::fs::read_to_string(root.join(&file.path)).ok()?, false)
        } else {
            read_source(&root.join(&file.path))?
        };
        if lang == Lang::C {
            let mut facts = crate::lang::scan(lang, &file.path, &text);
            if let Some(header) = own_header(root, &file.path) {
                facts
                    .imports
                    .extend(crate::lang::scan(lang, &header.0, &header.1).imports);
            }
            return Some((facts, lossy, None));
        }
        if exports_early && file.kind != FileKind::Test {
            let (facts, exports) = crate::lang::scan_python_with_exports(&file.path, &text);
            return Some((facts, lossy, Some(exports)));
        }
        if lang != Lang::Ts {
            return Some((crate::lang::scan(lang, &file.path, &text), lossy, None));
        }
        let code = crate::ts::script_of(&file.path, &text);
        let is_sfc = [".vue", ".svelte", ".astro"]
            .iter()
            .any(|e| file.path.ends_with(e));
        let parse_as = if is_sfc { "sfc.ts" } else { file.path.as_str() };
        let facts = if file.kind == FileKind::Test {
            scan::test_imports(parse_as, &code)
        } else {
            scan::scan(parse_as, &code)
        };
        Some((facts, lossy, None))
    };
    let biggest = ws
        .files
        .iter()
        .filter_map(|f| std::fs::metadata(root.join(&f.path)).ok())
        .map(|m| usize::try_from(m.len()).unwrap_or(usize::MAX))
        .max()
        .unwrap_or(0);
    let scanned = par_map(&ws.files, crate::obligations::stack_for(biggest), scan_file);
    // A file read with replacement characters is a file the scan may have misread: count it as
    // a parse error, so its unit is `caution` and says the results are partial.
    let mut not_utf8 = Vec::<String>::new();
    let mut unreadable_go = Vec::new();
    let mut facts: Vec<Option<FileFacts>> = Vec::with_capacity(scanned.len());
    let mut exports = Vec::with_capacity(if exports_early { scanned.len() } else { 0 });
    for (file, scan) in ws.files.iter().zip(scanned) {
        let (scan, early) = match scan {
            Some((f, lossy, e)) => (Some((f, lossy)), e),
            None => (None, None),
        };
        if exports_early {
            exports.push(early);
        }
        if lang == Lang::Go && scan.is_none() && file.kind == FileKind::Source {
            facts.push(Some(FileFacts {
                parse_errors: 1,
                ..FileFacts::default()
            }));
            unreadable_go.push(file.path.as_str());
            continue;
        }
        facts.push(scan.map(|(mut f, lossy)| {
            if lossy {
                f.parse_errors += 1;
                not_utf8.push(file.path.clone());
            }
            f
        }));
    }
    let (mut report, seam_input, mut steps) =
        build(root, &ws, &facts, lang, requested_lang, scope)?;
    if !unreadable_go.is_empty() {
        report.warnings.push(format!(
            "Partial Go results, unable to read {} as UTF-8.",
            unreadable_go.join(", ")
        ));
    }
    if !not_utf8.is_empty() {
        let (what, them) = if not_utf8.len() == 1 {
            ("1 source file is", "it")
        } else {
            ("source files are", "them")
        };
        let what = if not_utf8.len() == 1 {
            what.to_string()
        } else {
            format!("{} {what}", not_utf8.len())
        };
        // One file is one file, and a file is in no unit when it is a test or sits outside the
        // folders `analyze` maps: the note says what holds for a unit that does hold one, rather
        // than claiming each file has a unit (`report.rs` states its parse-error note this way).
        report.warnings.push(format!(
            "{what} not valid UTF-8 and read with replacement characters (units that hold one \
             have partial results): {}. Save {them} as UTF-8 to analyze {them}.",
            not_utf8.join(", "),
        ));
    }
    // A language the folder does not hold (a typo, or code in a subfolder) would read like a
    // finished plan with nothing to do. Any file of the language counts, UI and tests included,
    // and the warnings (files hidden by ignore rules) say why the plan would have been empty.
    if ws.files.is_empty()
        && let Some(detected) = Lang::detect_optional(root)
        && detected != lang
    {
        // The mixed-folder warning says this again, and its advice ("passing `--lang` picks
        // another") is what the user just did (issue #1206). Ignored source of other languages
        // does not say why this language found nothing.
        let mixed = format!("no {} source file was analyzed, but ", lang.name());
        let ignored_others = format!("no {} source file was analyzed, and ", lang.name());
        let reasons: String = report
            .warnings
            .iter()
            .filter(|w| !w.starts_with(&mixed) && !w.starts_with(&ignored_others))
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) => format!(". {}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect();
        // The value the CLI accepts, not the file extension: `cs` is `csharp`, `ps1` is `powershell`
        // (review of #1206). The retained warnings come before the fix, so the sentence ends with
        // what to do.
        use clap::ValueEnum as _;
        let hint = detected
            .to_possible_value()
            .map(|v| v.get_name().to_string())
            .unwrap_or_default();
        bail!(
            "no {} source files found; the code here looks like {}{reasons}: drop --lang, or pass --lang {hint}",
            lang.name(),
            detected.name()
        );
    }
    check_bridgeable(
        root,
        &ws,
        &facts,
        exports,
        &mut report,
        lang,
        seam_input,
        &mut steps,
    );
    if lang == Lang::Go {
        // The package pass insists on UTF-8. Include its strict read failures
        // alongside the initial scan, once per path even for scoped siblings.
        report.summary.parse_errors = ws
            .files
            .iter()
            .zip(&facts)
            .filter(|(_, f)| f.as_ref().is_some_and(|f| f.parse_errors > 0))
            .map(|(file, _)| &file.path)
            .chain(report.units.iter().flat_map(|u| &u.parse_error_files))
            .collect::<HashSet<_>>()
            .len();
    }
    report.start_here = order::rank(&mut report, &mut steps);
    note_caution_starts(&mut report.units, &report.start_here);
    report.warnings.extend(cpp_warning);
    if plan {
        if lang == Lang::Ts {
            report.warnings.extend(crate::ts::engines::check(root));
        }
        report.next = next::steps(&report, &steps);
    }
    Ok((report, ws))
}

/// `f` over `items`, in order, on up to 8 threads whose stack is `stack` bytes: the scans go down
/// a chain of calls one level per link, so a thread must not have less than the caller reserved.
pub(crate) fn par_map<T: Sync, R: Send>(
    items: &[T],
    stack: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZero::get)
        .clamp(1, 8)
        .min(items.len());
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let call = crate::mcp::this_call();
    let work = || {
        call.enter(|| {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                let r = f(item);
                *slots[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
            }
        });
    };
    std::thread::scope(|scope| {
        let started = (0..threads)
            .filter(|_| {
                std::thread::Builder::new()
                    .stack_size(stack + crate::obligations::STACK_MARGIN)
                    .spawn_scoped(scope, move || {
                        crate::obligations::with_stack_budget(stack, work)
                    })
                    .is_ok()
            })
            .count();
        // No thread could start: do the work here, as before.
        if started == 0 {
            work();
        }
    });
    slots
        .into_iter()
        .map(|m| {
            m.into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .expect("every item is visited before the scope ends")
        })
        .collect()
}

/// A source file's text. A file that is not UTF-8 (Latin-1 Java, UTF-16 PowerShell saved from the
/// ISE) is decoded rather than skipped: UTF-16 by its byte-order mark, anything else with
/// replacement characters. The flag says the text may not be what the file holds.
pub fn read_source(path: &Path) -> Option<(String, bool)> {
    let bytes = std::fs::read(path).ok()?;
    match String::from_utf8(bytes) {
        Ok(text) => Some((text, false)),
        Err(e) => {
            let bytes = e.into_bytes();
            let utf16 = |le: bool| {
                let (pairs, rest) = bytes[2..].as_chunks::<2>();
                // A byte left over is a code unit cut off: the text is not what was written.
                if !rest.is_empty() {
                    return None;
                }
                let units: Vec<u16> = pairs
                    .iter()
                    .map(|p| {
                        if le {
                            u16::from_le_bytes([p[0], p[1]])
                        } else {
                            u16::from_be_bytes([p[0], p[1]])
                        }
                    })
                    .collect();
                String::from_utf16(&units).ok()
            };
            let decoded = match bytes.get(..2) {
                Some([0xff, 0xfe]) => utf16(true),
                Some([0xfe, 0xff]) => utf16(false),
                _ => None,
            };
            match decoded {
                Some(text) => Some((text, false)),
                None => Some((String::from_utf8_lossy(&bytes).into_owned(), true)),
            }
        }
    }
}

fn own_header(root: &Path, unit: &str) -> Option<(String, String)> {
    let stem = unit.strip_suffix(".c")?;
    let name = stem.rsplit('/').next().unwrap_or(stem);
    [format!("{stem}.h"), format!("include/{name}.h")]
        .into_iter()
        .find_map(|h| Some((h.clone(), std::fs::read_to_string(root.join(&h)).ok()?)))
}

type Exports = (
    Vec<crate::ts::exports::ExportedFn>,
    Vec<crate::ts::exports::ExportedClass>,
);

/// An export `bridge` keeps in the original, and why.
struct Kept {
    name: String,
    why: String,
    /// It reads something outside its arguments (the clock, the environment, app state).
    reads: bool,
    /// A C signature the ABI bridge cannot carry, whatever the body does.
    abi: bool,
}

/// Counts each unit's exports that can cross a bridge, with the rules `bridge` applies. A unit
/// whose exports are all JS-shaped (plugin objects, callbacks) cannot be ported without an API
/// change: it is marked `caution` and left out of `start_here`.
#[allow(clippy::too_many_arguments)]
fn check_bridgeable(
    root: &Path,
    workspace: &discover::Workspace,
    facts: &[Option<FileFacts>],
    mut early_exports: Vec<Option<Exports>>,
    report: &mut Report,
    lang: Lang,
    seam_input: Option<seam::Input>,
    steps: &mut [order::Step],
) {
    crate::profile::use_project_types(root, lang);
    let mut ts_memo: BTreeMap<String, Vec<seam::Def>> = BTreeMap::new();
    // Every file of every unit reaches the same barrels and workspace packages: parse each once.
    let mut type_cache = crate::bridge::TypeCache::for_workspace(lang, workspace);
    let mut outside_index = None;
    // Python's exports are read on several threads, in the order the loop below takes them.
    // Only Python: C and C# keep project types in thread-local state the workers would not see.
    let mut python_exports = if lang == Lang::Python {
        let files: Vec<&String> = report.units.iter().flat_map(|u| &u.files).collect();
        let index: HashMap<&str, usize> = workspace
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.as_str(), i))
            .collect();
        let early: Vec<Option<Exports>> = files
            .iter()
            .map(|f| {
                let &i = index.get(f.as_str())?;
                early_exports.get_mut(i)?.take()
            })
            .collect();
        drop(early_exports);
        let unread: Vec<&String> = files
            .iter()
            .zip(&early)
            .filter(|(_, e)| e.is_none())
            .map(|(f, _)| *f)
            .collect();
        let biggest = unread
            .iter()
            .filter_map(|f| std::fs::metadata(root.join(f)).ok())
            .map(|m| usize::try_from(m.len()).unwrap_or(usize::MAX))
            .max()
            .unwrap_or(0);
        let mut read = par_map(&unread, crate::obligations::stack_for(biggest), |file| {
            let (text, _) = read_source(&root.join(file))?;
            Some(crate::lang::project_exports(root, lang, file, &text))
        })
        .into_iter();
        early
            .into_iter()
            .map(|e| e.or_else(|| read.next().flatten()))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    }
    .into_iter();
    let csharp_project_aliases = (lang == Lang::Csharp)
        .then(|| crate::lang::csharp::project_global_aliases(root, workspace));
    // Scope limits reported exports. A selected Go file still sees the active
    // declarations of its entire package, including sources outside --include.
    let mut go_packages: HashMap<&str, Vec<(&String, bool)>> = HashMap::new();
    if lang == Lang::Go {
        for (file, facts) in workspace.files.iter().zip(facts) {
            if file.kind == FileKind::Source {
                go_packages
                    .entry(file.path.rsplit_once('/').map_or("", |(d, _)| d))
                    .or_default()
                    .push((
                        &file.path,
                        facts.as_ref().is_some_and(|f| f.parse_errors > 0),
                    ));
            }
        }
    }
    for (unit, step) in report.units.iter_mut().zip(steps) {
        let csharp_alias_collisions = if lang == Lang::Csharp {
            let global_aliases = crate::lang::csharp::unit_global_aliases(
                csharp_project_aliases.as_ref().expect("C# aliases"),
                &unit.files,
            );
            crate::lang::csharp::unit_alias_collisions(root, &unit.files, &global_aliases)
        } else {
            crate::lang::csharp::UnitAliasCollisions::default()
        };
        let mut go_sources = Vec::new();
        if lang == Lang::Go {
            let dirs = unit
                .files
                .iter()
                .map(|file| file.rsplit_once('/').map_or("", |(d, _)| d))
                .collect::<BTreeSet<_>>();
            for dir in dirs {
                for &(file, has_errors) in go_packages.get(dir).into_iter().flatten() {
                    let text = std::fs::read_to_string(root.join(file));
                    if (text.is_err() || has_errors) && !unit.parse_error_files.contains(file) {
                        unit.parse_errors += 1;
                        unit.parse_error_files.push(file.clone());
                        if unit.status == Status::Ready {
                            unit.status = Status::Caution;
                        }
                        unit.notes.push(format!(
                            "Partial results, Go package source `{file}` could not be read or parsed."
                        ));
                    }
                    if let Ok(text) = text {
                        go_sources.push((file, text));
                    }
                }
            }
        }
        let selected: HashSet<_> = if lang == Lang::Go {
            unit.files.iter().collect()
        } else {
            HashSet::new()
        };
        let mut go_exports = crate::lang::go::package_exports(
            go_sources
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str(), selected.contains(path))),
        );
        let (mut exports, mut bridgeable) = (0, 0);
        let mut names = order::Names::default();
        let mut foreign = Vec::new();
        let mut warnings = Vec::new();
        for file in &unit.files {
            if lang != Lang::Ts {
                let found = if lang == Lang::Csharp {
                    read_source(&root.join(file)).map(|(text, _)| {
                        (
                            crate::lang::csharp::exports_with_alias_collisions(
                                file,
                                &text,
                                &csharp_alias_collisions.for_file(file),
                            ),
                            Vec::new(),
                        )
                    })
                } else if lang == Lang::Go {
                    go_exports
                        .remove(file)
                        .map(|functions| (functions, Vec::new()))
                } else {
                    python_exports.next().unwrap_or_else(|| {
                        let (text, _) = read_source(&root.join(file))?;
                        Some(crate::lang::project_exports(root, lang, file, &text))
                    })
                };
                let Some((functions, classes)) = found else {
                    continue;
                };
                exports += functions.len() + classes.len();
                foreign.extend(functions);
                for c in &classes {
                    names.add(&c.name, &c.file, c.line, false);
                }
                bridgeable += classes
                    .iter()
                    .filter(|c| crate::bridge::class_reason(c, &[], false).is_none())
                    .count();
                continue;
            }
            let Some(defs) = ts_defs(root, file, &mut type_cache) else {
                continue;
            };
            exports += defs.len();
            bridgeable += defs.iter().filter(|d| d.reason.is_none()).count();
            ts_memo.insert(file.clone(), defs);
        }
        // `bridge` keeps every default export in TS when a unit has more than one.
        let mut dup_defaults = false;
        if lang == Lang::Ts {
            // An already-kept default (for example a class) still occupies its name.
            // Only subtract the entries included in the bridgeable count above.
            let defaults = unit
                .files
                .iter()
                .filter_map(|f| ts_memo.get(f))
                .flatten()
                .filter(|d| d.name == "default");
            if defaults.clone().nth(1).is_some() {
                let replaced = defaults.filter(|d| d.reason.is_none()).count();
                bridgeable -= replaced;
                dup_defaults = replaced > 0;
            }
            for file in &unit.files {
                for d in ts_memo.get_mut(file).into_iter().flatten() {
                    if dup_defaults && d.name == "default" && d.reason.is_none() {
                        d.reason = Some(crate::bridge::MULTI_DEFAULT_REASON.into());
                    }
                    names.add(
                        &d.name,
                        file,
                        d.line,
                        d.kind == "function" && d.reason.is_none(),
                    );
                    if d.reason.is_some() {
                        continue;
                    }
                    warnings.extend(d.warnings.iter().map(|w| port_warning(&d.name, w)));
                    step.observe(
                        file,
                        d.stdout.unwrap_or(d.line),
                        d.mutates,
                        d.stdout.is_some(),
                    );
                }
            }
        }
        if lang == Lang::Java {
            crate::lang::java::qualify_clashing_methods(&mut foreign);
        }
        if lang == Lang::Php {
            crate::lang::php::resolve_unit_readers(root, &mut foreign);
            crate::lang::php::qualify_clashing_methods(&mut foreign);
        }
        // A helper in another unit carries the state it reads (#1042). Qualify PHP
        // class methods and group their keep decisions just as the bridge does.
        let outside = crate::bridge::outside_state_calls(lang, root, &mut outside_index, &foreign);
        let states = crate::bridge::state_through_calls_with(&foreign, &outside);
        let mut planned: Vec<_> = foreign
            .into_iter()
            .map(|f| {
                let reason = crate::bridge::js_only_reason(&f, &[]);
                (f, reason)
            })
            .collect();
        if lang == Lang::Php {
            crate::bridge::keep_php_classes_together(&mut planned);
        }
        let mut overloads = HashSet::new();
        let mut kept = Vec::new();
        for ((f, reason), state) in planned.iter().zip(states) {
            let stays = reason.is_some() || state.is_some();
            let repeated_overload = stays
                && f.blocker.as_deref() == Some(crate::lang::OVERLOADED)
                && !overloads.insert((&f.name, &f.file));
            if !repeated_overload {
                names.add(&f.name, &f.file, f.line, !stays);
            }
            if let Some(why) = state.as_ref().or(reason.as_ref()) {
                kept.push(Kept {
                    name: f.name.clone(),
                    why: why.clone(),
                    reads: state.is_some() || crate::lang::reads_outside_input(why),
                    abi: lang == Lang::C && !crate::lang::c::crosses_abi(f),
                });
            } else {
                step.observe(&f.file, f.line, !f.mutates.is_empty(), f.prints);
                warnings.extend(f.warnings.iter().map(|w| port_warning(&f.name, w)));
            }
        }
        names.check(lang, step, unit);
        bridgeable += planned.len() - kept.len();
        unit.exports = exports;
        unit.bridgeable = bridgeable;
        // A unit that stays in the original keeps its status, but its exports are still there.
        if matches!(unit.status, Status::Keep | Status::Blocked) {
            continue;
        }
        unit.notes.extend(warnings);
        if exports > 0 && bridgeable == 0 {
            unit.status = Status::Caution;
            let note = match lang {
                // A C export whose signature crosses fine is kept for what it does (`getenv`,
                // `rand`): that takes the reason below, not a wrapper with plain arguments.
                Lang::C if kept.first().is_none_or(|k| k.abi) => {
                    "No export can cross the C ABI bridge (contexts, function pointers, \
                     structs by value, pointers it cannot pair with a length): bridge a wrapper \
                     with plain arguments, an API change."
                        .to_string()
                }
                Lang::Ts if dup_defaults && bridgeable == 0 => {
                    "The unit has more than one default \
                     export, and `bridge` keeps them all in TypeScript: bridge each file \
                     on its own (`rust-anything bridge <root> <file>`)."
                        .to_string()
                }
                Lang::Ts => {
                    let class = unit
                        .files
                        .iter()
                        .filter_map(|file| ts_memo.get(file))
                        .flatten()
                        .find(|d| d.kind == "class" && d.reason.is_some());
                    if let Some(seam::Def {
                        name,
                        reason: Some(why),
                        ..
                    }) = class
                    {
                        format!(
                            "No export can be bridged. Class `{name}` stays in {} ({why}). \
                                 Expose the logic through a function that takes and returns plain data.",
                            lang.name()
                        )
                    } else {
                        "Every export is JS-shaped (functions, plugin objects, iterators): \
                         porting the logic means adding a data-only function, an API change."
                            .to_string()
                    }
                }
                // Other languages keep an export for the reason `bridge` gives (#1402): the
                // clock, the environment, app state, a type the wrapper cannot carry.
                _ => match kept.first() {
                    Some(Kept {
                        name, why, reads, ..
                    }) => {
                        let advice = if *reads {
                            "Pass what it reads in as a parameter, or change the signature, an \
                             API change."
                        } else {
                            "Porting it means adding a data-only function, an API change."
                        };
                        format!(
                            "No export can be bridged: `{name}` stays in {}: {why}. {advice}",
                            lang.name()
                        )
                    }
                    None => "No export can be bridged as it is: `bridge` names each export's \
                         reason; porting means an API change."
                        .to_string(),
                },
            };
            unit.notes.insert(0, note);
        }
    }
    if let Some(input) = seam_input {
        let unit_of: BTreeMap<String, String> = report
            .units
            .iter()
            .flat_map(|u| u.files.iter().map(|f| (f.clone(), u.id.clone())))
            .collect();
        let mut defs = |file: &str| {
            ts_memo
                .get(file)
                .cloned()
                .or_else(|| ts_defs(root, file, &mut type_cache))
                .unwrap_or_default()
        };
        let (items, counts) = seam::items(root, &input, &unit_of, &mut defs);
        report.seam = items;
        for unit in &mut report.units {
            unit.seam = counts.get(&unit.id).copied().unwrap_or(0);
        }
    }
    let summary = &mut report.summary;
    (
        summary.ready,
        summary.caution,
        summary.blocked,
        summary.keep,
    ) = (0, 0, 0, 0);
    for u in &report.units {
        match u.status {
            Status::Ready => summary.ready += 1,
            Status::Caution => summary.caution += 1,
            Status::Blocked => summary.blocked += 1,
            Status::Keep => summary.keep += 1,
        }
    }
}

fn ts_defs(
    root: &Path,
    file: &str,
    cache: &mut crate::bridge::TypeCache,
) -> Option<Vec<seam::Def>> {
    let (text, _) = read_source(&root.join(file))?;
    let types = crate::bridge::types_in_scope_cached(root, file, &text, cache);
    // A component's markup is not TypeScript: count from its `<script>` blocks, as the scan does.
    let code = crate::ts::script_of(file, &text);
    let mut out = Vec::new();
    for f in crate::bridge::ts_functions(root, file, &code, &types) {
        out.push(seam::Def {
            reason: crate::bridge::js_only_reason(&f, &types),
            mutates: !f.mutates.is_empty(),
            stdout: f.prints.then_some(f.line),
            warnings: f.warnings,
            name: f.name,
            kind: "function",
            line: f.line,
        });
    }
    for (class, stdout) in crate::ts::exports::classes_with_stdout(file, &code) {
        out.push(seam::Def {
            reason: crate::bridge::class_reason(&class, &types, true),
            mutates: false,
            stdout,
            warnings: Vec::new(),
            name: class.name.clone(),
            kind: "class",
            line: class.line,
        });
    }
    Some(out)
}

pub fn port_warning(name: &str, warning: &str) -> String {
    format!("`{name}` {warning}.")
}

/// Keep the warning alongside the per-unit notes for consumers that skip the table.
fn note_caution_starts(units: &mut [UnitReport], start: &[String]) {
    for u in units
        .iter_mut()
        .filter(|u| u.status == Status::Caution && start.contains(&u.id))
    {
        u.notes
            .push("Status caution: read its risks before you pick it.".into());
    }
}

fn build(
    root: &Path,
    ws: &Workspace,
    facts: &[Option<FileFacts>],
    lang: Lang,
    requested_lang: Option<Lang>,
    scope: &Scope,
) -> Result<(Report, Option<seam::Input>, Vec<order::Step>)> {
    let file_index: HashMap<&str, usize> = ws
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();
    let workspace_names: HashSet<&str> = ws.packages.iter().map(|p| p.name.as_str()).collect();
    let alias_cache: std::cell::RefCell<HashMap<String, crate::ts::tsconfig::PathAliases>> =
        std::cell::RefCell::new(HashMap::new());
    // Every import of a run asks the same questions of the same file paths: answer them once.
    let resolve_cache = crate::lang::ResolveCache::default();
    let classify = |from: &str, spec: &str| -> Target {
        if lang != Lang::Ts {
            return match crate::lang::resolve_cached(
                lang,
                from,
                spec,
                &file_index,
                ws,
                &resolve_cache,
            ) {
                crate::lang::Resolution::File(i) => Target::File(i),
                crate::lang::Resolution::External(name) => Target::External(name),
                crate::lang::Resolution::Stdlib => Target::Platform,
                crate::lang::Resolution::Unresolved => Target::Unresolved,
            };
        }
        if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
            return resolve_relative(from, spec, &file_index)
                .map_or(Target::Unresolved, Target::File);
        }
        if scan::platform_of(spec).is_some() {
            return Target::Platform;
        }
        // tsconfig `paths` (`~/utils`, `@/lib`), from the tsconfig nearest the importing file.
        let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
        let aliases = alias_cache
            .borrow_mut()
            .entry(dir.to_string())
            .or_insert_with(|| crate::ts::tsconfig::PathAliases::nearest(root, dir))
            .clone();
        let candidates = aliases.candidates(spec);
        if let Some(file) = candidates
            .iter()
            .find_map(|base| resolve_base(base, &file_index))
        {
            return Target::File(file);
        }
        if spec.starts_with('#')
            || spec.starts_with('~')
            || spec.starts_with("@/")
            || spec.contains(':')
        {
            return Target::Unresolved;
        }
        let name = deps::package_name(spec);
        if workspace_names.contains(name) {
            Target::Workspace(name.to_string())
        } else {
            Target::External(name.to_string())
        }
    };

    let find = |base: &str| resolve_base(base, &file_index);
    let planned = scope::plan(root, ws, facts, lang, scope, &classify, &find)?;
    let in_plan = &planned.planned;
    let planned_packages: BTreeSet<usize> = ws
        .files
        .iter()
        .zip(in_plan)
        .filter(|(f, planned)| **planned && f.kind != FileKind::Test)
        .map(|(f, _)| f.package)
        .collect();

    // Group source and UI files into units.
    let mut units: Vec<UnitBuild> = Vec::new();
    let mut unit_ids: HashMap<String, usize> = HashMap::new();
    let mut unit_of: Vec<Option<usize>> = vec![None; ws.files.len()];
    for (i, file) in ws.files.iter().enumerate() {
        if file.kind == FileKind::Test || !in_plan[i] {
            continue;
        }
        let id = unit_id(&ws.packages[file.package], &file.path);
        let u = *unit_ids.entry(id.clone()).or_insert_with(|| {
            units.push(UnitBuild {
                id,
                package: file.package,
                ..UnitBuild::default()
            });
            units.len() - 1
        });
        units[u].files.push(i);
        units[u].ui |= file.kind == FileKind::Ui;
        unit_of[i] = Some(u);
    }
    let resolve_workspace = |target: Target, spec: &str| {
        if matches!(target, Target::Workspace(_))
            && let Some(&i) = planned.runtime_entries.get(spec)
        {
            Target::File(i)
        } else {
            target
        }
    };
    let resolve_import = |from: &str, spec: &str| resolve_workspace(classify(from, spec), spec);
    merge_cycles(&mut units, &mut unit_of, ws, facts, &resolve_import);

    // Aggregate facts and imports per unit; credit tests to what they import.
    let mut package_tests = vec![0usize; ws.packages.len()];
    let mut summary = Summary {
        packages: ws.packages.len(),
        ..Summary::default()
    };
    for (i, file) in ws.files.iter().enumerate() {
        match file.kind {
            FileKind::Source if in_plan[i] => summary.source_files += 1,
            FileKind::Test
                if planned.report.is_none() || planned_packages.contains(&file.package) =>
            {
                summary.test_files += 1;
            }
            FileKind::Ui if in_plan[i] => summary.ui_files += 1,
            FileKind::Source | FileKind::Ui | FileKind::Test => {}
        }
        let Some(f) = &facts[i] else { continue };
        summary.parse_errors += usize::from(f.parse_errors > 0);
        if file.kind == FileKind::Test {
            package_tests[file.package] += 1;
            let mut hit_units = BTreeSet::new();
            let mut hit_packages = BTreeSet::new();
            for import in f.imports.iter().filter(|i| !i.type_only) {
                match classify(&file.path, &import.specifier) {
                    Target::File(j) => hit_units.extend(unit_of[j]),
                    Target::Workspace(name) => {
                        if let Some(&i) = planned.runtime_entries.get(&import.specifier) {
                            hit_units.extend(unit_of[i]);
                        }
                        hit_packages.extend(ws.packages.iter().position(|p| p.name == name));
                    }
                    _ => {}
                }
            }
            for u in hit_units {
                units[u].direct_tests += 1;
            }
            for p in hit_packages.into_iter().filter(|&p| p != file.package) {
                package_tests[p] += 1;
            }
            continue;
        }
        let Some(u) = unit_of[i] else { continue };
        summary.loc += f.loc;
        let unit = &mut units[u];
        unit.loc += f.loc;
        unit.loops += f.loops;
        unit.parse_errors += f.parse_errors;
        if f.parse_errors > 0 {
            unit.parse_error_files.push(i);
        }
        unit.platforms.extend(f.platforms.iter().copied());
        if lang == Lang::C && crate::lang::c::in_arch_dir(&file.path) {
            let entry = unit.risks.entry(Risk::PlatformSpecific).or_default();
            entry.0 += 1;
            if entry.1.len() < SAMPLES_PER_RISK {
                entry.1.push(format!("{}:1", file.path));
            }
        }
        for (risk, lines) in &f.risks {
            let entry = unit.risks.entry(*risk).or_default();
            entry.0 += lines.len();
            for line in lines {
                let sample = format!("{}:{line}", file.path);
                // Several hits on one line count separately but share one sample, so the slots
                // go to distinct locations.
                if entry.1.len() < SAMPLES_PER_RISK && !entry.1.contains(&sample) {
                    entry.1.push(sample);
                }
            }
        }
        unit.unfollowed_requires.extend(
            f.unfollowed_requires
                .iter()
                .map(|line| format!("{}:{line}", file.path)),
        );
        unit.decoded.extend(f.decoded.iter().map(|d| {
            format!(
                "{}: `{}` is decoded inside ({}, {}:{}): {}",
                d.function,
                d.param,
                d.call,
                file.path,
                d.line,
                scan::DECODED_INPUT_ADVICE
            )
        }));
        for import in &f.imports {
            let target = classify(&file.path, &import.specifier);
            if let Target::Workspace(name) = &target
                && name != &ws.packages[file.package].name
            {
                units[u].workspace_deps.insert(name.clone());
                if !import.type_only {
                    units[u].runtime_packages.insert(name.clone());
                }
            }
            match resolve_workspace(target, &import.specifier) {
                Target::File(j) => {
                    if let Some(v) = unit_of[j].filter(|&v| v != u) {
                        units[u].deps.insert(v);
                        if !import.type_only {
                            units[u].runtime_deps.insert(v);
                        }
                    } else if unit_of[j].is_none()
                        && !import.type_only
                        && !in_plan[j]
                        && ws.files[j].kind != FileKind::Test
                    {
                        units[u].left_out.insert(unit_id(
                            &ws.packages[ws.files[j].package],
                            &ws.files[j].path,
                        ));
                    }
                }
                Target::Workspace(_) => units[u].unresolved_workspace |= !import.type_only,
                Target::External(name) if !import.type_only => {
                    units[u].external_deps.insert(name);
                }
                Target::Unresolved if !import.type_only => {
                    units[u].unresolved += 1;
                    if units[u].unresolved_imports.len() < SAMPLES_PER_RISK {
                        units[u]
                            .unresolved_imports
                            .push((file.path.clone(), import.specifier.clone()));
                    }
                }
                Target::Unresolved => {}
                Target::External(_) | Target::Platform => {}
            }
        }
    }
    for u in 0..units.len() {
        for v in units[u].deps.clone() {
            units[v].fan_in += 1;
        }
    }

    let edges: Vec<Vec<usize>> = units
        .iter()
        .map(|u| u.deps.iter().copied().collect())
        .collect();
    let (waves, cycles) = waves(&edges);
    // Type-only imports do not load another module's Node APIs.
    let runtime_edges: Vec<Vec<usize>> = units
        .iter()
        .map(|u| u.runtime_deps.iter().copied().collect())
        .collect();
    let node_reach = reaches(
        &runtime_edges,
        &units
            .iter()
            .map(|u| u.platforms.contains(&Platform::Node))
            .collect::<Vec<_>>(),
    );
    // A runtime cycle may span several packages. Count every member's source
    // root, excluding build scripts beside it, regardless of the retained id.
    let node_packages: BTreeSet<usize> = units
        .iter()
        .enumerate()
        .filter(|(u, _)| node_reach[*u])
        .flat_map(|(_, unit)| &unit.files)
        .map(|&i| &ws.files[i])
        .filter(|f| Path::new(&f.path).starts_with(&ws.packages[f.package].src_root))
        .map(|f| f.package)
        .collect();
    let ctx = Ctx {
        lang,
        ws,
        units: &units,
        package_tests: &package_tests,
        node_packages: &node_packages,
        node_reach: &node_reach,
        waves: &waves,
        cycles: &cycles,
    };
    let mut reports: Vec<UnitReport> = (0..units.len()).map(|u| score(u, &ctx)).collect();
    reports.sort_by(|a, b| a.id.cmp(&b.id));
    for r in &reports {
        match r.status {
            Status::Ready => summary.ready += 1,
            Status::Caution => summary.caution += 1,
            Status::Blocked => summary.blocked += 1,
            Status::Keep => summary.keep += 1,
        }
    }
    summary.units = reports.len();

    let steps = order::steps(&units, &reports);
    let packages = package_reports(ws, &reports, &package_tests, &node_packages);
    let dependencies = dependency_reports(&reports, lang);
    if planned.report.is_some() {
        summary.packages = packages.len();
    }
    let seam_input = (lang == Lang::Ts && !planned.entries.is_empty()).then(|| {
        let mut imports = BTreeMap::new();
        for (i, file) in ws.files.iter().enumerate() {
            let (true, Some(f)) = (file.kind != FileKind::Test, &facts[i]) else {
                continue;
            };
            let resolved: BTreeMap<String, String> = f
                .imports
                .iter()
                .filter_map(|imp| match resolve_import(&file.path, &imp.specifier) {
                    Target::File(j) => Some((imp.specifier.clone(), ws.files[j].path.clone())),
                    _ => None,
                })
                .collect();
            if !resolved.is_empty() {
                imports.insert(file.path.clone(), resolved);
            }
        }
        seam::Input {
            entries: planned
                .entries
                .iter()
                .map(|(name, files)| {
                    (
                        name.clone(),
                        files.iter().map(|&i| ws.files[i].path.clone()).collect(),
                    )
                })
                .collect(),
            imports,
        }
    });
    let mut warnings = Vec::new();
    if ws.files.is_empty() {
        // A mixed folder: files of another language are there, but this plan is for `lang`, so they
        // are not sources here. Saying so beats "No unit to port was found" with no reason.
        let others = other_language_sources(root, lang);
        // Source that ignore rules exclude, of `lang` and of the languages with no source found:
        // a folder whose only source is ignored is not a folder without source.
        let ignored = ignored_sources(root, |l| others.iter().any(|(o, _)| *o == l));
        let hidden = ignored
            .iter()
            .find(|(l, _)| *l == lang)
            .map_or(0, |(_, n)| *n);
        let hidden_others: Vec<(Lang, usize)> = if hidden == 0 {
            ignored.into_iter().filter(|(l, _)| *l != lang).collect()
        } else {
            Vec::new()
        };
        let compiled = if hidden == 0 && hidden_others.is_empty() {
            compiled_files(root)
        } else {
            0
        };
        if hidden == 0 && hidden_others.is_empty() && compiled > 0 {
            warnings.push(format!(
                "no source files were found, only {}. {}",
                crate::report::count(compiled, "compiled or packaged file"),
                compiled_hint()
            ));
        }
        if hidden > 0 {
            warnings.push(format!(
                "no source files were analyzed, but {} under {} {} excluded by \
                 ignore rules (.gitignore or .ignore files in this repository); the plan is empty \
                 because of them, not because there is nothing to port",
                crate::report::count(hidden, &format!("{} file", lang.name())),
                root.display(),
                if hidden == 1 { "is" } else { "are" },
            ));
        }
        if !hidden_others.is_empty() {
            let total: usize = hidden_others.iter().map(|(_, n)| n).sum();
            warnings.push(format!(
                "no {} source file was analyzed, and {} under {} {} excluded by ignore rules \
                 (.gitignore or .ignore files in this repository)",
                lang.name(),
                files_of(&hidden_others),
                root.display(),
                if total == 1 { "is" } else { "are" },
            ));
        }
        if !others.is_empty() {
            warnings.push(format!(
                "no {} source file was analyzed, but {} under {}: one repository is analyzed as one \
                 language, and passing `--lang` picks another",
                lang.name(),
                files_of(&others),
                root.display()
            ));
        }
        if hidden == 0
            && hidden_others.is_empty()
            && compiled == 0
            && others.is_empty()
            && requested_lang.is_none()
            && Lang::detect_optional(root).is_none()
        {
            warnings.push(format!("{NO_SOURCE} under {}", root.display()));
        }
    }
    let report = Report {
        schema: SCHEMA,
        language: lang,
        summary,
        packages,
        units: reports,
        start_here: Vec::new(),
        dependencies,
        whole_app: None,
        warnings,
        scope: planned.report,
        seam: Vec::new(),
        next: Vec::new(),
    };
    Ok((report, seam_input, steps))
}

fn merge_cycles(
    units: &mut Vec<UnitBuild>,
    unit_of: &mut [Option<usize>],
    ws: &Workspace,
    facts: &[Option<FileFacts>],
    classify: &dyn Fn(&str, &str) -> Target,
) {
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); units.len()];
    for (i, file) in ws.files.iter().enumerate() {
        let (Some(u), Some(f)) = (unit_of[i], &facts[i]) else {
            continue;
        };
        for import in f.imports.iter().filter(|imp| !imp.type_only) {
            if let Target::File(j) = classify(&file.path, &import.specifier)
                && let Some(v) = unit_of[j]
                && v != u
            {
                edges[u].push(v);
            }
        }
    }
    let components = components(&edges);
    let mut keeper: Vec<usize> = (0..units.len()).collect();
    for component in components.iter().filter(|c| c.len() > 1) {
        let Some(&k) = component
            .iter()
            .min_by(|a, b| units[**a].id.cmp(&units[**b].id))
        else {
            continue;
        };
        for &m in component {
            keeper[m] = k;
        }
    }
    if keeper.iter().enumerate().all(|(u, &k)| u == k) {
        return;
    }
    let old = std::mem::take(units);
    let mut new_index = vec![usize::MAX; old.len()];
    for (u, unit) in old.iter().enumerate() {
        if keeper[u] == u {
            new_index[u] = units.len();
            units.push(UnitBuild {
                id: unit.id.clone(),
                package: unit.package,
                ..UnitBuild::default()
            });
        }
    }
    for (u, unit) in old.into_iter().enumerate() {
        let target = &mut units[new_index[keeper[u]]];
        if keeper[u] != u {
            target.merged.push(unit.id);
        }
        target.files.extend(unit.files);
        target.ui |= unit.ui;
    }
    for unit in units.iter_mut() {
        unit.files.sort_unstable();
        unit.merged.sort();
    }
    for slot in unit_of.iter_mut() {
        if let Some(u) = *slot {
            *slot = Some(new_index[keeper[u]]);
        }
    }
}

struct Ctx<'a> {
    lang: Lang,
    ws: &'a Workspace,
    units: &'a [UnitBuild],
    package_tests: &'a [usize],
    node_packages: &'a BTreeSet<usize>,
    node_reach: &'a [bool],
    waves: &'a [usize],
    cycles: &'a [Vec<usize>],
}

fn score(u: usize, ctx: &Ctx) -> UnitReport {
    let unit = &ctx.units[u];
    let all = ctx.units;
    let ws = ctx.ws;
    let packages = &ws.packages;
    let package_tests = ctx.package_tests[unit.package];
    let wave = ctx.waves[u];
    let cycle = &ctx.cycles[u];
    let mut notes = Vec::new();
    let keep = unit.ui
        || unit.platforms.contains(&Platform::Ui)
        || unit.platforms.contains(&Platform::Editor);
    let blocking_deps: Vec<&String> = unit
        .external_deps
        .iter()
        .filter(|d| crate_for(ctx.lang, d).is_some_and(|m| m.fit == Fit::None))
        .collect();
    let unknown_deps = unit
        .external_deps
        .iter()
        .filter(|d| crate_for(ctx.lang, d).is_none())
        .count();

    let risk_points: f64 = unit
        .risks
        .iter()
        .map(|(risk, (count, _))| risk.severity().weight() * (1.0 + *count as f64).ln())
        .sum();
    // Readiness is a logarithm of each risk's count, so a hundred string slices cost little more
    // than ten: a unit with that many high-severity hits is not "ready" however short it is.
    let high_hits: usize = unit
        .risks
        .iter()
        .filter(|(risk, _)| risk.severity() == Severity::High)
        .map(|(_, (count, _))| *count)
        .sum();
    let size_penalty = unit.loc as f64 / 40.0;
    let fan_in_penalty = (unit.fan_in as f64 * 1.5).min(15.0);
    let dep_penalty = blocking_deps.len() as f64 * 12.0 + unknown_deps as f64 * 4.0;
    let test_bonus = if unit.direct_tests > 0 {
        10.0
    } else if package_tests > 0 {
        4.0
    } else {
        0.0
    };
    let readiness = (100.0 - risk_points - size_penalty - fan_in_penalty - dep_penalty
        + test_bonus)
        .clamp(0.0, 100.0);

    let platform = unit.risks.contains_key(&Risk::PlatformSpecific);
    let status = if platform {
        notes.push(
            "Depends on the target (hardware registers, memory layout, inline assembly): keep in \
             C, since a recording on this machine cannot vouch for the target."
                .to_string(),
        );
        Status::Keep
    } else if keep {
        notes.push(if unit.platforms.contains(&Platform::Editor) {
            "Runs in the editor's extension host: keep in TS.".to_string()
        } else {
            "UI code: keep in the original language.".to_string()
        });
        Status::Keep
    } else if !blocking_deps.is_empty() || unit.risks.contains_key(&Risk::DynamicCode) {
        for dep in &blocking_deps {
            notes.push(format!("`{dep}` has no Rust equivalent."));
        }
        if unit.risks.contains_key(&Risk::DynamicCode) {
            notes.push(
                "Uses dynamic code (eval, code built at runtime or computed imports).".into(),
            );
        }
        Status::Blocked
    } else if readiness < 50.0
        || unit.parse_errors > 0
        || high_hits > MAX_READY_HIGH_HITS
        || !unit.unfollowed_requires.is_empty()
    {
        if high_hits > MAX_READY_HIGH_HITS && readiness >= 50.0 && unit.parse_errors == 0 {
            notes.push(format!(
                "{high_hits} places use constructs of high risk (string offsets, regex features, \
                 hash order, ...): port it with care, or in smaller pieces."
            ));
        }
        Status::Caution
    } else {
        Status::Ready
    };
    let reasons = notes.clone();
    if !unit.unfollowed_requires.is_empty() {
        let at = unit
            .unfollowed_requires
            .iter()
            .map(|at| format!("`{at}`"))
            .collect::<Vec<_>>()
            .join(", ");
        notes.push(format!(
            "`require` builds its path when the file loads in a way analyze does not follow ({at}): \
             check which file it loads by hand."
        ));
    }
    if unit.parse_errors > 0 {
        notes.push(format!(
            "{}: results for this unit are partial.",
            crate::report::count(unit.parse_errors, "parse error")
        ));
    }
    if unknown_deps > 0 {
        let reg = ctx.lang.registry();
        notes.push(if unknown_deps == 1 {
            format!("1 {reg} dependency not in the crate table: check it by hand.")
        } else {
            format!("{unknown_deps} {reg} dependencies not in the crate table: check them by hand.")
        });
    }
    notes.extend(unit.decoded.iter().cloned());
    if unit.unresolved > 0 {
        notes.push(if unit.unresolved == 1 {
            "1 import uses aliases or virtual modules and was not followed.".into()
        } else {
            format!(
                "{} imports use aliases or virtual modules and were not followed.",
                unit.unresolved
            )
        });
    }
    if !unit.merged.is_empty() {
        notes.push(format!(
            "One unit with {}: they import each other, so they are ported together.",
            unit.merged
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if cycle.len() > 1 {
        let mut others: Vec<&str> = cycle
            .iter()
            .map(|&v| all[v].id.as_str())
            .filter(|id| *id != unit.id)
            .collect();
        others.sort_unstable();
        notes.push(format!(
            "The cycle with {} includes type-only imports. Share the types and follow runtime dependencies for port order.",
            others.join(", ")
        ));
    }
    if !keep {
        let type_only: Vec<_> = unit
            .deps
            .difference(&unit.runtime_deps)
            .map(|&v| format!("`{}`", all[v].id))
            .chain(
                unit.workspace_deps
                    .difference(&unit.runtime_packages)
                    .map(|d| format!("`{d}`")),
            )
            .collect();
        if !type_only.is_empty() {
            notes.push(format!(
                "Share types from {} without loading those units at runtime.",
                type_only.join(", ")
            ));
        }
        if !unit.runtime_packages.is_empty() {
            let names: Vec<_> = unit
                .runtime_packages
                .iter()
                .map(|d| format!("`{d}`"))
                .collect();
            notes.push(format!(
                "Check the imported workspace API from {} first.",
                names.join(", ")
            ));
        }
        if unit.deps.is_empty()
            && unit.workspace_deps.is_empty()
            && unit.left_out.is_empty()
            && unit.unresolved == 0
            && unit.unfollowed_requires.is_empty()
        {
            notes.push("Leaf: imports no other unit.".into());
        }
    }
    if !unit.left_out.is_empty() {
        notes.push(format!(
            "Imports {}, which this plan leaves out: plan {} with `--include` if the port needs {}.",
            unit.left_out
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", "),
            if unit.left_out.len() == 1 { "it" } else { "them" },
            if unit.left_out.len() == 1 { "it" } else { "them" },
        ));
    }
    if unit.direct_tests > 0 {
        notes.push(if unit.direct_tests == 1 {
            "1 test file imports it directly.".to_string()
        } else {
            format!("{} test files import it directly.", unit.direct_tests)
        });
    } else if package_tests == 0 && !keep {
        notes.push(
            "No tests found: write characterization tests against the original code first.".into(),
        );
    }

    let string_ops = unit.risks.get(&Risk::StringOffsets).map_or(0, |r| r.0);
    let per_100_lines = |n: usize| {
        if unit.loc == 0 {
            0.0
        } else {
            (n as f64 * 100.0 / unit.loc as f64 * 10.0).round() / 10.0
        }
    };
    let density = per_100_lines(unit.loops + string_ops);
    // What a port would speed up is loops. String offsets are counted in `density` for what they
    // say about the code, but they are also a penalised risk: they must not buy priority.
    let compute_density = per_100_lines(unit.loops);
    let bridge = if keep {
        Bridge::KeepInJs
    } else if ctx.lang != Lang::Ts {
        Bridge::for_lang(ctx.lang)
    } else if ctx.node_reach[u]
        || unit
            .files
            .iter()
            .any(|&i| ctx.node_packages.contains(&ws.files[i].package))
    {
        Bridge::NapiRs
    } else {
        Bridge::WasmBindgen
    };
    if bridge == Bridge::WasmBindgen {
        notes.push(
            "Portable code: wasm-bindgen keeps it running in browsers and Node. It needs the \
             wasm32-unknown-unknown target and wasm-bindgen; `bridge --kind napi` runs with what \
             Node already has."
                .into(),
        );
    }

    let mut files: Vec<String> = unit
        .files
        .iter()
        .map(|&i| ws.files[i].path.clone())
        .collect();
    files.sort();
    let mut risks: Vec<RiskReport> = unit
        .risks
        .iter()
        .map(|(risk, (count, samples))| RiskReport {
            risk: *risk,
            severity: risk.severity(),
            count: *count,
            samples: samples.clone(),
        })
        .collect();
    risks.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then(b.count.cmp(&a.count))
            .then(a.risk.cmp(&b.risk))
    });

    UnitReport {
        id: unit.id.clone(),
        package: packages[unit.package].name.clone(),
        files,
        loc: unit.loc,
        wave,
        readiness: readiness.round() as u32,
        status,
        bridge,
        platforms: unit.platforms.iter().copied().collect(),
        risks,
        internal_deps: unit.deps.iter().map(|&v| all[v].id.clone()).collect(),
        workspace_deps: unit.workspace_deps.iter().cloned().collect(),
        external_deps: unit.external_deps.iter().cloned().collect(),
        direct_tests: unit.direct_tests,
        fan_in: unit.fan_in,
        density,
        priority: priority(
            readiness,
            compute_density,
            unit.loc,
            unit.direct_tests,
            package_tests,
        ),
        exports: 0,
        bridgeable: 0,
        parse_errors: unit.parse_errors,
        parse_error_files: {
            let mut bad: Vec<String> = unit
                .parse_error_files
                .iter()
                .map(|&i| ws.files[i].path.clone())
                .collect();
            bad.sort();
            bad
        },
        notes,
        reasons,
        merged: unit.merged.clone(),
        seam: 0,
        unresolved_imports: unit.unresolved_imports.clone(),
        action: None,
    }
}

fn package_reports(
    ws: &Workspace,
    units: &[UnitReport],
    package_tests: &[usize],
    node_packages: &BTreeSet<usize>,
) -> Vec<PackageReport> {
    let names: HashMap<&str, usize> = ws
        .packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let deps_of: Vec<Vec<usize>> = ws
        .packages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut d: Vec<usize> = p
                .deps
                .iter()
                .chain(&p.dev_deps)
                .filter_map(|n| names.get(n.as_str()).copied())
                .filter(|&j| j != i)
                .collect();
            d.sort_unstable();
            d.dedup();
            d
        })
        .collect();
    let order = topological(&deps_of);
    let mut reports: Vec<PackageReport> = order
        .iter()
        .map(|&i| {
            let p = &ws.packages[i];
            PackageReport {
                name: p.name.clone(),
                dir: p.dir.clone(),
                order: 0,
                runtime: if node_packages.contains(&i) {
                    "node"
                } else {
                    "portable"
                },
                workspace_deps: deps_of[i]
                    .iter()
                    .map(|&j| ws.packages[j].name.clone())
                    .collect(),
                test_files: package_tests[i],
                units: units
                    .iter()
                    .filter(|u| u.package == p.name)
                    .map(|u| u.id.clone())
                    .collect(),
            }
        })
        .filter(|p| !p.units.is_empty())
        .collect();
    for (position, report) in reports.iter_mut().enumerate() {
        report.order = position + 1;
    }
    reports
}

fn dependency_reports(units: &[UnitReport], lang: Lang) -> Vec<DependencyReport> {
    let mut used: BTreeMap<&str, usize> = BTreeMap::new();
    for unit in units.iter().filter(|u| u.status != Status::Keep) {
        for dep in &unit.external_deps {
            *used.entry(dep).or_default() += 1;
        }
    }
    let mut out: Vec<DependencyReport> = used
        .into_iter()
        .map(|(name, used_by)| {
            let found = crate_for(lang, name);
            DependencyReport {
                name: name.to_string(),
                used_by,
                crates: found.map(|m| m.crates),
                fit: match found.map(|m| m.fit) {
                    Some(Fit::Good) => "good",
                    Some(Fit::Partial) => "partial",
                    Some(Fit::None) => "none",
                    None => "unknown",
                },
                note: found.map_or("", |m| m.note),
            }
        })
        .collect();
    let rank = |fit: &str| match fit {
        "none" => 0,
        "unknown" => 1,
        "partial" => 2,
        _ => 3,
    };
    out.sort_by(|a, b| {
        rank(a.fit)
            .cmp(&rank(b.fit))
            .then(b.used_by.cmp(&a.used_by))
            .then(a.name.cmp(&b.name))
    });
    out
}

/// Readiness balanced with how much a port would gain.
fn priority(
    readiness: f64,
    density: f64,
    loc: usize,
    direct_tests: usize,
    package_tests: usize,
) -> u32 {
    let compute = (density * 4.0).min(50.0);
    let tests = if direct_tests > 0 {
        30.0
    } else if package_tests > 0 {
        15.0
    } else {
        0.0
    };
    // Below ~80 lines a port rarely pays for its bridge; past ~600 it is too big for a first step.
    let size = match loc {
        0..80 => loc as f64 / 4.0,
        80..600 => 20.0,
        _ => 10.0,
    };
    let value = compute + tests + size;
    (readiness * 0.5 + value * 0.5).round().clamp(0.0, 100.0) as u32
}

fn importers(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut inbound = vec![Vec::new(); edges.len()];
    for (i, deps) in edges.iter().enumerate() {
        for &d in deps {
            inbound[d].push(i);
        }
    }
    inbound
}

/// For each node, whether it or anything reachable from it is flagged.
fn reaches(edges: &[Vec<usize>], flagged: &[bool]) -> Vec<bool> {
    let inbound = importers(edges);
    let mut out = flagged.to_vec();
    let mut stack: Vec<_> = (0..out.len()).filter(|&i| out[i]).collect();
    while let Some(i) = stack.pop() {
        for &caller in &inbound[i] {
            if !out[caller] {
                out[caller] = true;
                stack.push(caller);
            }
        }
    }
    out
}

/// The unit id for a file: its folder, or the file itself when it sits at the source root.
fn unit_id(package: &Package, path: &str) -> String {
    let base =
        if !package.src_root.is_empty() && path.starts_with(&format!("{}/", package.src_root)) {
            &package.src_root
        } else {
            &package.dir
        };
    let rel = if base.is_empty() {
        path
    } else {
        &path[base.len() + 1..]
    };
    match rel.rsplit_once('/') {
        Some((parent, _)) => format!("{}/", discover::join(base, parent)),
        // A Go unit is the package folder, even when its files sit at the module root: the
        // functions of one package share its types across files, and the go tool builds them
        // together.
        None if path.ends_with(".go") => {
            if base.is_empty() {
                ".".to_string()
            } else {
                format!("{base}/")
            }
        }
        None => path.to_string(),
    }
}

/// Resolves `./x`, `../x.js` and folder imports the way TS bundler resolution does.
fn resolve_relative(from: &str, spec: &str, index: &HashMap<&str, usize>) -> Option<usize> {
    let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
    resolve_base(&normalize(&discover::join(dir, spec))?, index)
}

/// A root-relative import target, with the extensions and index files bundlers try.
fn resolve_base(base: &str, index: &HashMap<&str, usize>) -> Option<usize> {
    if let Some(&i) = index.get(base) {
        return Some(i);
    }
    let mut candidate = String::with_capacity(base.len() + 16);
    let mut probe = |parts: &[&str]| {
        candidate.clear();
        parts.iter().for_each(|part| candidate.push_str(part));
        index.get(candidate.as_str()).copied()
    };
    for (js, ts) in [
        (".js", ".ts"),
        (".js", ".tsx"),
        (".jsx", ".tsx"),
        (".mjs", ".mts"),
        (".cjs", ".cts"),
    ] {
        if let Some(stem) = base.strip_suffix(js)
            && let Some(i) = probe(&[stem, ts])
        {
            return Some(i);
        }
    }
    let extensions = [
        ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte", ".astro",
    ];
    if let Some(i) = extensions.iter().find_map(|ext| probe(&[base, ext])) {
        return Some(i);
    }
    let dir = if base.is_empty() { "" } else { "/" };
    extensions
        .iter()
        .find_map(|ext| probe(&[base, dir, "index", ext]))
}

/// Collapses `.` and `..` segments; `None` when the path leaves the root.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Iterative Kosaraju traversal. Walking importers first emits each component after its
/// dependencies, without recursing along long chains or copying a cycle for every member.
fn components(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let inbound = importers(edges);
    let mut seen = vec![false; edges.len()];
    let mut finished = Vec::with_capacity(edges.len());
    let mut stack = Vec::new();
    for start in 0..edges.len() {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push((start, 0));
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&caller) = inbound[*node].get(*next) {
                *next += 1;
                if !seen[caller] {
                    seen[caller] = true;
                    stack.push((caller, 0));
                }
            } else {
                finished.push(*node);
                stack.pop();
            }
        }
    }
    let mut out = Vec::new();
    seen.fill(false);
    for start in finished.into_iter().rev() {
        if seen[start] {
            continue;
        }
        let mut component = vec![start];
        seen[start] = true;
        let mut pos = 0;
        while pos < component.len() {
            for &dep in &edges[component[pos]] {
                if !seen[dep] {
                    seen[dep] = true;
                    component.push(dep);
                }
            }
            pos += 1;
        }
        out.push(component);
    }
    out
}

/// Port waves from strongly connected components: a unit comes after everything it imports.
/// Returns each node's wave and the members of its component.
pub(crate) fn waves(edges: &[Vec<usize>]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let mut wave = vec![None; edges.len()];
    let mut members = vec![Vec::new(); edges.len()];
    for component in components(edges) {
        // Only edges inside this component are still unassigned.
        let w = component
            .iter()
            .flat_map(|&v| edges[v].iter())
            .filter_map(|&d| wave[d].map(|w| w + 1))
            .max()
            .unwrap_or(0);
        for &v in &component {
            wave[v] = Some(w);
            members[v].clone_from(&component);
        }
    }
    (
        wave.into_iter().map(Option::unwrap_or_default).collect(),
        members,
    )
}

/// Kahn's algorithm; nodes in cycles are appended in index order.
fn topological(deps_of: &[Vec<usize>]) -> Vec<usize> {
    let n = deps_of.len();
    let mut remaining: Vec<usize> = deps_of.iter().map(Vec::len).collect();
    let mut order = Vec::with_capacity(n);
    let inbound = importers(deps_of);
    let mut ready: BTreeSet<_> = (0..n).filter(|&i| remaining[i] == 0).collect();
    while let Some(next) = ready.pop_first() {
        order.push(next);
        for &i in &inbound[next] {
            remaining[i] -= 1;
            if remaining[i] == 0 {
                ready.insert(i);
            }
        }
    }
    order.extend((0..n).filter(|&i| remaining[i] != 0));
    order
}

#[cfg(test)]
mod tests {
    #[test]
    fn par_map_keeps_the_order_of_its_items() {
        let items: Vec<u64> = (0..1000).collect();
        // Uneven work, so the threads finish out of order.
        let out = super::par_map(&items, 8 << 20, |n| {
            std::thread::sleep(std::time::Duration::from_micros(n % 7 * 50));
            n * 2
        });
        assert_eq!(out, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert_eq!(super::par_map(&[5u64], 8 << 20, |n| n + 1), [6]);
        assert!(super::par_map(&[] as &[u64], 8 << 20, |n| n + 1).is_empty());
    }

    use super::*;

    fn package(dir: &str, src_root: &str) -> Package {
        Package {
            name: "pkg".into(),
            dir: dir.into(),
            src_root: src_root.into(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        }
    }

    #[test]
    fn a_root_below_a_skipped_name_is_still_counted() {
        // Review on #1070: only components inside `root` count. A project that lives under a folder
        // called `docs` is found by `--lang python`, so it has to be counted.
        let outer = std::env::temp_dir().join(format!("rust-anything-docs-{}", std::process::id()));
        let dir = outer.join("docs");
        let _ = std::fs::remove_dir_all(&outer);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.py"), "x = 1\n").unwrap();
        let others = other_language_sources(&dir, Lang::Ts);
        let _ = std::fs::remove_dir_all(&outer);
        assert_eq!(
            others,
            vec![(Lang::Python, 1)],
            "the root's own name does not count"
        );
    }

    #[test]
    fn a_virtual_environment_is_not_counted_as_python_sources() {
        // Found by reviewing #1070: Python discovery skips `venv`, so counting `venv/lib/a.py` would
        // tell a reader to pick Python, which then finds no source files at all.
        let dir = std::env::temp_dir().join(format!("rust-anything-venv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("venv/lib")).unwrap();
        std::fs::write(dir.join("venv/lib/a.py"), "x = 1\n").unwrap();
        let others = other_language_sources(&dir, Lang::Ts);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            others.is_empty(),
            "a virtual environment is not a source folder: {others:?}"
        );
    }

    #[test]
    fn the_compiled_file_count_skips_git_folders_and_only_runs_when_it_is_reported() {
        let dir =
            std::env::temp_dir().join(format!("rust-anything-compiled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |path: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        write("app/release.apk");
        write("node_modules/pkg/lib.wasm");
        write(".git/objects/pack/x.so");
        write("sub/.git/hooks/h.exe");
        assert_eq!(compiled_files(&dir), 2);
        let report = analyze_lang(&dir, Lang::Ruby).unwrap();
        assert!(
            report.warnings[0].contains("only 2 compiled or packaged files."),
            "{:?}",
            report.warnings
        );

        write("src/a.py");
        std::fs::write(dir.join(".gitignore"), "*.py\n").unwrap();
        let report = analyze_lang(&dir, Lang::Ruby).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("1 file of Python") && w.contains("excluded by ignore rules")),
            "{:?}",
            report.warnings
        );
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w.contains("compiled or packaged")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn a_directory_named_like_a_source_file_is_not_counted() {
        // The walk yields directories as well as files, so `src/example.py/` used to count as a file.
        let dir = std::env::temp_dir().join(format!("rust-anything-dirpy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("example.py")).unwrap();
        std::fs::write(dir.join("real.py"), "def f():\n    return 1\n").unwrap();
        let others = other_language_sources(&dir, Lang::Ts);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            others,
            vec![(Lang::Python, 1)],
            "the directory is not a file"
        );
    }

    #[test]
    fn a_cpp_codebase_is_not_analyzed_as_c() {
        // Issue #2078: JavaScriptCore (C++ with `.h` headers) was detected as C, and the C adapter
        // read its headers, failed on 1,992 of 2,014 files and planned around the errors.
        let dir = std::env::temp_dir().join(format!("rust-anything-cpp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("runtime")).unwrap();
        std::fs::write(
            dir.join("runtime/JSObject.h"),
            "namespace JSC {\nclass JSObject { public: int size() const; };\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("runtime/JSObject.cpp"),
            "#include \"JSObject.h\"\nnamespace JSC { int JSObject::size() const { return 0; } }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("runtime/Lexer.cpp"),
            "namespace JSC { int lex() { return 1; } }\n",
        )
        .unwrap();
        let err = analyze_opts(&dir, None).unwrap_err().to_string();
        assert!(err.contains("2 C++ files and 0 C files"), "{err}");
        assert!(err.contains("no C++ adapter"), "{err}");
        assert!(err.contains("app record"), "{err}");
        let forced = analyze_opts(&dir, Some(Lang::C)).unwrap();
        assert!(
            forced.warnings.iter().any(|w| w.contains("no C++ adapter")),
            "{:?}",
            forced.warnings
        );
        std::fs::write(dir.join("runtime/a.c"), "int a(void) { return 1; }\n").unwrap();
        std::fs::write(dir.join("runtime/b.c"), "int b(void) { return 2; }\n").unwrap();
        std::fs::write(dir.join("runtime/c.c"), "int c(void) { return 3; }\n").unwrap();
        let c = analyze_opts(&dir, None).unwrap();
        assert!(
            !c.warnings.iter().any(|w| w.contains("C++")),
            "a C library with a C++ binding is still C: {:?}",
            c.warnings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_of_another_language_says_so() {
        // Found by probing, not from an issue: a Python project that carries a `package.json` for its
        // tooling was analysed as TypeScript/JavaScript and answered "No unit to port was found" with
        // no reason at all.
        let dir = std::env::temp_dir().join(format!("rust-anything-mixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name":"m","type":"module"}"#).unwrap();
        std::fs::write(
            dir.join("src/a.ts"),
            "export const f = (n: number) => n + 1\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/b.py"), "def g(n):\n    return n + 1\n").unwrap();
        let others = other_language_sources(&dir, Lang::Ts);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            others,
            vec![(Lang::Python, 1)],
            "the .py file is counted, the .ts one is not"
        );
    }

    #[test]
    fn a_unit_is_its_folder_under_the_source_root() {
        // Issue #786: the id becomes the unit's name and its column in the plan, so a file one
        // folder deeper has to keep its folder.
        let pkg = package("packages/app", "packages/app/src");
        assert_eq!(
            unit_id(&pkg, "packages/app/src/text/a.ts"),
            "packages/app/src/text/"
        );
        assert_eq!(
            unit_id(&pkg, "packages/app/src/text/deep/a.ts"),
            "packages/app/src/text/deep/"
        );
        // A file at the source root is its own unit, never an empty id.
        assert_eq!(
            unit_id(&pkg, "packages/app/src/a.ts"),
            "packages/app/src/a.ts"
        );
    }

    #[test]
    fn a_unit_falls_back_to_the_package_folder() {
        // No `src/`: the package folder is the base, so the first path component is the unit.
        let pkg = package("packages/app", "packages/app");
        assert_eq!(
            unit_id(&pkg, "packages/app/text/a.ts"),
            "packages/app/text/"
        );
        // A file at the repository root has no folder and stays itself.
        let root = package("", "");
        assert_eq!(unit_id(&root, "a.ts"), "a.ts");
    }

    #[test]
    fn priority_keeps_the_size_bands_and_the_test_bonus() {
        // Issue #786: with readiness, density and tests at 0 the score is half the size value, and
        // the value is `loc / 4` below 80 lines, 20 from 80 to 599 and 10 from 600.
        let size = |loc| priority(0.0, 0.0, loc, 0, 0);
        assert_eq!(size(0), 0, "no lines, no value");
        assert_eq!(size(40), 5, "40 lines: value 10, halved");
        assert_eq!(size(60), 8, "60 lines: value 15, halved and rounded");
        // 79 and 80 differ by a rounding step, not a jump: the band is continuous there on purpose,
        // so a port that only just reaches 80 lines is not punished.
        assert_eq!(size(79), 10, "79 lines: value 19.75, halved and rounded");
        assert_eq!(size(80), 10, "the `20` band starts here");
        assert_eq!(size(599), 10);
        assert_eq!(size(600), 5, "600 lines is the `10` band, halved");
    }

    #[test]
    fn priority_scores_tests_and_compute_density() {
        // Compute density is capped at 50, so a dense unit cannot outweigh everything else.
        assert_eq!(priority(0.0, 100.0, 0, 0, 0), 25);
        assert_eq!(priority(0.0, 12.5, 0, 0, 0), 25, "12.5 * 4 = 50, the cap");
        // Direct tests are worth twice a package's tests, and half of each lands in the score.
        assert_eq!(priority(0.0, 0.0, 0, 1, 0), 15);
        assert_eq!(priority(0.0, 0.0, 0, 0, 1), 8, "15 / 2 rounds to 8");
        assert_eq!(priority(0.0, 0.0, 0, 1, 1), 15, "a direct test wins");
        // Readiness is the other half, and the result stays in 0 to 100.
        assert_eq!(priority(100.0, 0.0, 0, 0, 0), 50);
        assert_eq!(
            priority(100.0, 100.0, 79, 1, 1),
            100,
            "99.875 rounds to 100"
        );
    }

    #[test]
    fn status_labels_match_analyze() {
        assert_eq!(Status::Ready.label(), "ready");
        assert_eq!(Status::Caution.label(), "caution");
        assert_eq!(Status::Blocked.label(), "blocked");
        assert_eq!(Status::Keep.label(), "keep");
        // `analyze` decides two statuses before readiness, so the one place that explains the
        // statuses has to name all four; the plan's summary table has a column for each.
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/how-it-works.md"),
        )
        .unwrap();
        let start = doc
            .find("- **Status**")
            .expect("how-it-works.md has a Status bullet");
        let bullet = doc[start..]
            .split("\n- **")
            .next()
            .expect("the Status bullet is not empty");
        for status in [
            Status::Ready,
            Status::Caution,
            Status::Blocked,
            Status::Keep,
        ] {
            let label = format!("`{}`", status.label());
            assert!(
                bullet.contains(&label),
                "the Status bullet does not name {label}: {bullet}"
            );
        }
    }

    #[test]
    fn resolves_sibling_file_before_directory_index() {
        let mut index = HashMap::from([("choice.js", 0), ("choice/index.ts", 1)]);
        assert_eq!(resolve_base("choice", &index), Some(0));
        index.remove("choice.js");
        assert_eq!(resolve_base("choice", &index), Some(1));
    }

    fn resolve_base_by_list(base: &str, index: &HashMap<&str, usize>) -> Option<usize> {
        let mut candidates = vec![base.to_string()];
        for (js, ts) in [
            (".js", ".ts"),
            (".js", ".tsx"),
            (".jsx", ".tsx"),
            (".mjs", ".mts"),
            (".cjs", ".cts"),
        ] {
            if let Some(stem) = base.strip_suffix(js) {
                candidates.push(format!("{stem}{ts}"));
            }
        }
        let extensions = [
            "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte", "astro",
        ];
        candidates.extend(extensions.iter().map(|ext| format!("{base}.{ext}")));
        if base.is_empty() {
            candidates.extend(extensions.iter().map(|ext| format!("index.{ext}")));
        } else {
            candidates.extend(extensions.iter().map(|ext| format!("{base}/index.{ext}")));
        }
        candidates
            .iter()
            .find_map(|c| index.get(c.as_str()).copied())
    }

    #[test]
    fn resolve_base_takes_the_first_candidate_in_order_on_random_file_sets() {
        let stems = [
            "", "a", "a/b", "choice", "lib/x", "x.js", "y.jsx", "z.mjs", "w.cjs",
        ];
        let suffixes = [
            "",
            ".ts",
            ".tsx",
            ".mts",
            ".cts",
            ".js",
            ".jsx",
            ".mjs",
            ".cjs",
            ".vue",
            ".svelte",
            ".astro",
            "/index.ts",
            "/index.js",
            "/index.vue",
            "index.ts",
            "index.astro",
            ".d.ts",
        ];
        let paths: Vec<String> = stems
            .iter()
            .flat_map(|stem| suffixes.iter().map(move |suffix| format!("{stem}{suffix}")))
            .collect();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let index: HashMap<&str, usize> = paths
                .iter()
                .enumerate()
                .filter(|_| next() % 4 == 0)
                .map(|(i, p)| (p.as_str(), i))
                .collect();
            for base in stems.iter().chain(&["x", "y", "z", "w", "missing"]) {
                assert_eq!(
                    resolve_base(base, &index),
                    resolve_base_by_list(base, &index),
                    "base {base:?} in {index:?}"
                );
            }
        }
    }

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize("a/./b/../c").as_deref(), Some("a/c"));
        assert_eq!(normalize("../x"), None);
    }

    #[test]
    fn orders_waves_and_cycles() {
        // 0 -> 1 -> 2, 3 <-> 4 -> 2
        let edges = vec![vec![1], vec![2], vec![], vec![4], vec![3, 2]];
        let (wave, members) = waves(&edges);
        assert_eq!(wave, [2, 1, 0, 1, 1]);
        assert_eq!(members[3].len(), 2);
    }

    #[test]
    fn long_runtime_chains_and_large_cycles_need_no_recursive_visits() {
        let n = 20_000;
        let mut edges: Vec<Vec<_>> = (1..n).map(|i| vec![i]).collect();
        edges.push(Vec::new());
        let (depth, _) = waves(&edges);
        assert_eq!(depth[0], n - 1);
        assert_eq!(topological(&edges)[0], n - 1);
        let mut flagged = vec![false; n];
        flagged[n - 1] = true;
        assert!(reaches(&edges, &flagged).into_iter().all(|b| b));
        edges[n - 1].push(0);
        let cycles = components(&edges);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), n);
    }

    #[test]
    fn only_the_verdict_notes_are_reasons() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini");
        let report = analyze_lang(&root, Lang::Ts).unwrap();
        let svelte = report
            .units
            .iter()
            .find(|u| u.id == "packages/a/src/svelte.ts")
            .unwrap();
        assert_eq!(svelte.status, Status::Blocked);
        assert!(
            svelte.notes.len() > svelte.reasons.len(),
            "{:?}",
            svelte.notes
        );
        assert_eq!(svelte.reasons, ["`svelte` has no Rust equivalent."]);
        let ready = report
            .units
            .iter()
            .find(|u| u.status == Status::Ready)
            .unwrap();
        assert!(ready.reasons.is_empty(), "{:?}", ready.reasons);
    }

    #[test]
    fn a_unit_that_imports_a_sibling_says_which_one() {
        // `fs.ts` is in wave 1 because it imports `util.ts`; the details used to say nothing, so the
        // wave order looked arbitrary.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini");
        let report = analyze_lang(&root, Lang::Ts).unwrap();
        let fs = report
            .units
            .iter()
            .find(|u| u.id.ends_with("fs.ts"))
            .expect("fixture has packages/a/src/fs.ts");
        assert_eq!(fs.internal_deps, ["packages/a/src/util.ts"]);
        assert!(
            fs.notes
                .iter()
                .any(|n| n
                    == "Imports `packages/a/src/util.ts`: port it first, or port them together."),
            "{:?}",
            fs.notes
        );
        // A unit with no sibling import keeps the leaf wording.
        let leaf = report
            .units
            .iter()
            .find(|u| u.id.ends_with("parse/"))
            .expect("fixture has packages/a/src/parse/");
        assert!(
            leaf.notes
                .iter()
                .any(|n| n == "Leaf: imports no other unit."),
            "{:?}",
            leaf.notes
        );
    }

    #[test]
    fn a_c_unit_kept_for_what_it_reads_is_not_told_to_fix_its_signature() {
        // Issue #1583: plain `int` exports that read `getenv` and `rand` cross the C ABI fine,
        // so the note names the reason `bridge` gives; a function pointer keeps the ABI note.
        let root = std::env::temp_dir().join(format!("ra-c-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        for (path, text) in [
            ("src/home.h", "int home_len(int x);\nint roll(void);\n"),
            (
                "src/home.c",
                "#include <stdlib.h>\n#include <string.h>\n#include \"home.h\"\n\n\
                 int home_len(int x) {\n    const char *h = getenv(\"HOME\");\n    \
                 return (h ? (int)strlen(h) : 0) + x;\n}\n\n\
                 int roll(void) {\n    return rand() % 6;\n}\n",
            ),
            ("src/each.h", "int each(int (*f)(int), int n);\n"),
            (
                "src/each.c",
                "#include \"each.h\"\n\nint each(int (*f)(int), int n) {\n    return f(n);\n}\n",
            ),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        let report = analyze_lang(&root, Lang::C).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let first_note = |id: &str| {
            let unit = report.units.iter().find(|u| u.id == id);
            unit.and_then(|u| u.notes.first().cloned())
                .unwrap_or_else(|| panic!("{id}: {:?}", report.units))
        };
        let home = first_note("src/home.c");
        assert!(
            home.starts_with(
                "No export can be bridged: `home_len` stays in C: reads the environment (`getenv`)"
            ),
            "{home}"
        );
        assert!(
            home.contains("Pass what it reads in as a parameter"),
            "{home}"
        );
        let each = first_note("src/each.c");
        assert!(
            each.starts_with("No export can cross the C ABI bridge"),
            "{each}"
        );
    }

    #[test]
    fn python_exports_are_counted_per_unit_in_file_order() {
        // The exports are read on several threads: each unit still counts its own files', and the
        // note names the first kept export in file order.
        let root = std::env::temp_dir().join(format!("ra-py-exports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for unit in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join("src/pkg").join(unit)).unwrap();
        }
        std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"pkg\"\n").unwrap();
        for (path, text) in [
            ("src/pkg/__init__.py", ""),
            ("src/pkg/alpha/__init__.py", ""),
            (
                "src/pkg/alpha/a_env.py",
                "import os\n\ndef home():\n    return os.environ[\"HOME\"]\n",
            ),
            (
                "src/pkg/alpha/b_clock.py",
                "import time\n\ndef now():\n    return time.time()\n",
            ),
            ("src/pkg/beta/__init__.py", ""),
            (
                "src/pkg/beta/one.py",
                "def add(a, b):\n    return a + b\n\nclass Box:\n    pass\n",
            ),
            ("src/pkg/beta/two.py", "def mul(a, b):\n    return a * b\n"),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        let report = analyze_lang(&root, Lang::Python).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let counts: Vec<(String, usize, usize)> = report
            .units
            .iter()
            .map(|u| (u.id.clone(), u.exports, u.bridgeable))
            .collect();
        assert_eq!(
            counts,
            [
                ("src/pkg/".to_string(), 0, 0),
                ("src/pkg/alpha/".to_string(), 2, 0),
                ("src/pkg/beta/".to_string(), 3, 3)
            ],
            "{:?}",
            report.units
        );
        let note = report.units[1].notes.first().cloned().unwrap_or_default();
        assert!(note.contains("`home` stays in Python"), "{note}");
    }

    #[test]
    fn python_analyze_parses_each_source_file_once_and_scoped_runs_keep_the_exports() {
        use crate::lang::python::{COUNTED_PARSE, COUNTED_PARSES};
        let root = std::env::temp_dir().join(format!("ra-py-one-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/pkg/alpha")).unwrap();
        std::fs::create_dir_all(root.join("src/pkg/beta")).unwrap();
        std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"pkg\"\n").unwrap();
        let files = [
            ("src/pkg/__init__.py", String::new()),
            ("src/pkg/alpha/__init__.py", String::new()),
            (
                "src/pkg/alpha/a.py",
                format!("{COUNTED_PARSE}\ndef add(a, b):\n    return a + b\n"),
            ),
            ("src/pkg/beta/__init__.py", String::new()),
            (
                "src/pkg/beta/b.py",
                format!(
                    "{COUNTED_PARSE}\ndef mul(a, b):\n    return a * b\n\nclass Box:\n    pass\n"
                ),
            ),
        ];
        for (path, text) in &files {
            std::fs::write(root.join(path), text).unwrap();
        }
        let exports = |report: &Report| -> Vec<(String, usize)> {
            report
                .units
                .iter()
                .map(|u| (u.id.clone(), u.exports))
                .collect()
        };
        let before = COUNTED_PARSES.load(Ordering::Relaxed);
        let whole = analyze_lang(&root, Lang::Python).unwrap();
        let parses = COUNTED_PARSES.load(Ordering::Relaxed) - before;
        let scope = Scope::for_plan(
            Vec::new(),
            vec!["src/pkg/beta".to_string()],
            Vec::new(),
            false,
        );
        let scoped = analyze_scoped(&root, Some(Lang::Python), &scope).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(parses, 2);
        assert_eq!(
            exports(&whole),
            [
                ("src/pkg/".to_string(), 0),
                ("src/pkg/alpha/".to_string(), 1),
                ("src/pkg/beta/".to_string(), 2)
            ]
        );
        assert_eq!(exports(&scoped), [("src/pkg/beta/".to_string(), 2)]);
    }

    #[test]
    fn sorts_packages_topologically() {
        assert_eq!(topological(&[vec![1], vec![], vec![0, 1]]), [1, 0, 2]);
    }

    #[test]
    fn unit_notes_use_singular_for_one_parse_error_unknown_dep_or_unresolved_import() {
        let root = std::env::temp_dir().join(format!("ra-unit-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/errs")).unwrap();
        for (path, text) in [
            ("package.json", r#"{"name":"t"}"#),
            ("src/err1.ts", "export const x = (\n"),
            ("src/errs/a.ts", "export const a = (\n"),
            ("src/errs/b.ts", "export const b = (\n"),
            (
                "src/one.ts",
                "import 'mystery-pkg-1'\nimport 'virtual:mod-1'\nexport const x = 1\n",
            ),
            (
                "src/two.ts",
                "import 'mystery-pkg-1'\nimport 'mystery-pkg-2'\nimport 'virtual:mod-1'\nimport 'virtual:mod-2'\nexport const y = 2\n",
            ),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        let report = analyze(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        for (id, expected) in [
            (
                "src/err1.ts",
                "1 parse error: results for this unit are partial.",
            ),
            (
                "src/errs/",
                "2 parse errors: results for this unit are partial.",
            ),
            (
                "src/one.ts",
                "1 npm dependency not in the crate table: check it by hand.",
            ),
            (
                "src/one.ts",
                "1 import uses aliases or virtual modules and was not followed.",
            ),
            (
                "src/two.ts",
                "2 npm dependencies not in the crate table: check them by hand.",
            ),
            (
                "src/two.ts",
                "2 imports use aliases or virtual modules and were not followed.",
            ),
        ] {
            let notes = &report.units.iter().find(|u| u.id == id).unwrap().notes;
            assert!(notes.iter().any(|n| n == expected), "{id}: {notes:?}");
        }
    }

    #[test]
    fn a_csharp_record_parameter_counts_as_bridgeable_as_bridge_sees_it() {
        let root = crate::app::temp_dir("analyze-csharp-shapes").unwrap();
        std::fs::create_dir_all(root.join("Geo")).unwrap();
        std::fs::write(
            root.join("Geo/Geo.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>\n</Project>\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Geo/Shapes.cs"),
            "namespace Geo;\n\npublic record Point(double X, double Y);\n\npublic static class Shapes\n{\n    public static double Norm(Point p) => System.Math.Sqrt(p.X * p.X + p.Y * p.Y);\n}\n",
        )
        .unwrap();
        let report = analyze(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let geo = report
            .units
            .iter()
            .find(|u| u.files.iter().any(|f| f.ends_with("Shapes.cs")))
            .unwrap();
        assert_eq!((geo.exports, geo.bridgeable), (1, 1), "{geo:?}");
    }

    #[test]
    fn a_crate_folder_plans_the_repository_its_manifest_names() {
        // `map`, `rules` and `log` take a crate folder made by `bridge` for its repository
        // (#1743); `analyze` planned the crate, so its plan's only unit was the generated
        // `index.cjs` wrapper and its note was about a folder nobody ports.
        let repo = crate::app::temp_dir("analyze-crate-folder").unwrap();
        std::fs::write(repo.join("package.json"), "{\"name\": \"demo\"}\n").unwrap();
        std::fs::write(
            repo.join("util.js"),
            "export function pad(s, n) {\n  let out = String(s);\n  while (out.length < n) out = \" \" + out;\n  return out;\n}\n",
        )
        .unwrap();
        let crate_dir = repo.join("rust/util-rs");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("index.cjs"),
            "exports.pad = (s, n) => {\n  let out = String(s);\n  while (out.length < n) out = \" \" + out;\n  return out;\n};\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join(crate::bridge::MANIFEST),
            "{\n  \"schema\": \"rust-anything/bridge@1\",\n  \"root\": \"../..\",\n  \"unit\": \"util.js\",\n  \"language\": \"ts\",\n  \"kind\": \"wasm\",\n  \"crate_name\": \"util-rs\",\n  \"exports\": []\n}\n",
        )
        .unwrap();
        // A folder with no manifest is nobody's crate: it still stands for itself.
        let plain = crate::app::temp_dir("analyze-plain-folder").unwrap();
        std::fs::write(
            plain.join("pad.js"),
            "export const pad = (s) => String(s);\n",
        )
        .unwrap();
        let from_crate = analyze(&crate_dir).unwrap();
        let from_plain = analyze(&plain).unwrap();
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&plain);
        let files = |r: &Report| {
            r.units
                .iter()
                .flat_map(|u| u.files.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            files(&from_crate),
            vec!["util.js".to_string()],
            "{:?}",
            from_crate.units
        );
        assert_eq!(
            files(&from_plain),
            vec!["pad.js".to_string()],
            "{:?}",
            from_plain.units
        );
    }

    #[test]
    fn resolves_directory_imports_from_root_files() {
        let index = HashMap::from([("index.ts", 0)]);
        assert_eq!(resolve_relative("main.ts", ".", &index), Some(0));
        assert_eq!(resolve_relative("main.ts", "./", &index), Some(0));
        assert_eq!(resolve_relative("main.ts", "./sub/..", &index), Some(0));
    }
}
