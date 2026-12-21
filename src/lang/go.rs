//! Go: modules, imports, risks, the module-to-crate table, and exported functions with Go types
//! mapped into the TS-like type dialect. A unit is a package (a folder).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use tree_sitter::Node;

use super::syntax::{self, named_children, text};
use crate::risks::Risk;
use crate::ts::deps::CrateMatch;
use crate::ts::discover::{FileKind, Package, SourceFile, Workspace};
use crate::ts::exports::{ExportedFn, Param};
use crate::ts::scan::{FileFacts, Import};

fn language() -> tree_sitter::Language {
    tree_sitter_go::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &["vendor", "testdata", "node_modules", "target", ".git"];

// ---- discovery -------------------------------------------------------------------------------

/// The first value on a single-line go.mod directive.
pub(crate) fn mod_directive<'a>(go_mod: &'a str, directive: &str) -> Option<&'a str> {
    super::without_bom(go_mod).lines().find_map(|line| {
        let mut words = line.split("//").next()?.split_whitespace();
        if words.next()? != directive {
            return None;
        }
        words.next().filter(|word| !word.starts_with("//"))
    })
}

/// The module path declared in a go.mod.
pub fn module_path(go_mod: &str) -> Option<String> {
    mod_directive(go_mod, "module").and_then(module_name)
}

fn module_name(path: &str) -> Option<String> {
    if path.starts_with('"') {
        unquote_go_literal(path)
    } else {
        Some(path.to_owned())
    }
}

fn requirements(go_mod: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_block = false;
    for raw in super::without_bom(go_mod).lines() {
        let (code, comment) = raw
            .split_once("//")
            .map_or((raw, None), |(c, r)| (c, Some(r)));
        let line = code.trim();
        if line.is_empty() {
            continue;
        }
        let spec = if !in_block
            && let Some(after) = line.strip_prefix("require")
            && let Some(rest) = after.trim_start().strip_prefix('(')
        {
            if let Some((inside, _)) = rest.split_once(')') {
                let trimmed = inside.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            } else {
                in_block = true;
                let trimmed = rest.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
        } else if in_block && line == ")" {
            in_block = false;
            continue;
        } else if in_block {
            Some(line)
        } else if let Some(after) = line.strip_prefix("require")
            && after.starts_with(char::is_whitespace)
        {
            Some(after.trim_start())
        } else {
            None
        };
        // Go treats a comment as the `indirect` marker only when its whitespace fields
        // are exactly `indirect`, or start with the field `indirect;` followed by at
        // least one more field; a lossy-decoded U+FFFD after `indirect` (`// indirect\xe9`)
        // is not the marker and stays a direct requirement.
        let is_indirect = comment.is_some_and(|c| {
            let fields: Vec<&str> = c.split_whitespace().collect();
            matches!(fields.as_slice(), ["indirect"])
                || matches!(fields.as_slice(), ["indirect;", _, ..])
        });
        if let Some(spec) = spec
            && !is_indirect
            && let Some(name) = spec.split_whitespace().next()
            && let Some(name) = module_name(name).filter(|n| !n.is_empty())
        {
            out.push(name);
        }
    }
    out
}

// ---- host build constraints ------------------------------------------------------------------

/// GOOS values a file name can name.
const GOOS: &[&str] = &[
    "aix",
    "android",
    "darwin",
    "dragonfly",
    "freebsd",
    "hurd",
    "illumos",
    "ios",
    "js",
    "linux",
    "nacl",
    "netbsd",
    "openbsd",
    "plan9",
    "solaris",
    "wasip1",
    "windows",
    "zos",
];

/// Go's internal/syslist.KnownArch includes historical targets for file name matching.
const GOARCH: &[&str] = &[
    "386",
    "amd64",
    "amd64p32",
    "arm",
    "armbe",
    "arm64",
    "arm64be",
    "loong64",
    "mips",
    "mipsle",
    "mips64",
    "mips64le",
    "mips64p32",
    "mips64p32le",
    "ppc",
    "ppc64",
    "ppc64le",
    "riscv",
    "riscv64",
    "s390",
    "s390x",
    "sparc",
    "sparc64",
    "wasm",
];

/// Query the standard library's build context once. ToolTags includes the
/// cumulative architecture feature levels (e.g. amd64.v1 through GOAMD64).
/// No project package or dependency is loaded.
struct BuildTarget {
    os: String,
    arch: String,
    tags: HashSet<String>,
    build_tags: HashSet<String>,
    cgo: bool,
}

impl BuildTarget {
    fn probe() -> Option<Self> {
        let mut go = std::process::Command::new("go");
        go.env("GOWORK", "off")
            .env("GOTOOLCHAIN", "local")
            .env("GO111MODULE", "off")
            .args(["list", "-f", r#"{{context.GOOS}} {{context.GOARCH}} {{context.CgoEnabled}} {{join context.ReleaseTags " "}} {{join context.ToolTags " "}}|{{join context.BuildTags " "}}"#, "builtin"]);
        if let Ok(output) = crate::process::output(&mut go, crate::process::QUICK)
            && output.success()
        {
            let context = output.stdout_text();
            let (context, build_tags) = context.split_once('|')?;
            let mut parts = context.split_whitespace();
            if let (Some(os), Some(arch), Some(cgo @ ("true" | "false"))) =
                (parts.next(), parts.next(), parts.next())
            {
                return Some(Self {
                    os: os.to_owned(),
                    arch: arch.to_owned(),
                    tags: parts.map(str::to_owned).collect(),
                    build_tags: build_tags.split_whitespace().map(str::to_owned).collect(),
                    cgo: cgo == "true",
                });
            }
        }
        None
    }

    fn fallback() -> Self {
        // Keep source-only analysis available without a Go installation.
        let setting = |key: &str, fallback: &str| {
            std::env::var(key)
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| fallback.to_owned())
        };
        let os = setting(
            "GOOS",
            match std::env::consts::OS {
                "macos" => "darwin",
                other => other,
            },
        );
        let arch = setting(
            "GOARCH",
            match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "x86" => "386",
                "aarch64" => "arm64",
                "loongarch64" => "loong64",
                "powerpc64" => "ppc64",
                other => other,
            },
        );
        Self {
            os,
            arch,
            tags: HashSet::new(),
            build_tags: HashSet::new(),
            cgo: setting("CGO_ENABLED", "0") == "1",
        }
    }

    fn matches_os(&self, os: &str) -> bool {
        os == self.os
            || matches!(
                (os, self.os.as_str()),
                ("linux", "android") | ("darwin", "ios") | ("solaris", "illumos")
            )
    }
}
// Scope the build context to one request. Nested discovery and package
// reads share even a failed probe, but the next MCP request can try again.
thread_local! {
    static WORKLOAD_TARGET: std::cell::RefCell<Option<Rc<BuildTarget>>> = const { std::cell::RefCell::new(None) };
    static WORKLOAD_TAGS: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

struct TargetScope(Option<Rc<BuildTarget>>);

impl Drop for TargetScope {
    fn drop(&mut self) {
        WORKLOAD_TARGET.replace(self.0.take());
    }
}

fn target_scope_with(probe: impl FnOnce() -> Option<BuildTarget>) -> TargetScope {
    let current = WORKLOAD_TARGET
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| Rc::new(probe().unwrap_or_else(BuildTarget::fallback)));
    TargetScope(WORKLOAD_TARGET.replace(Some(current)))
}

pub(crate) fn target_scope() -> impl Drop {
    target_scope_with(BuildTarget::probe)
}

fn target() -> Rc<BuildTarget> {
    WORKLOAD_TARGET
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| Rc::new(BuildTarget::probe().unwrap_or_else(BuildTarget::fallback)))
}

// Explicit `go test -tags` wins over GOFLAGS. Scope it to this workload,
// including the bridge and driver that `go` runs after profiling.
pub(crate) fn workload_tags(command: &[String]) -> impl Drop + use<> {
    struct Restore {
        tags: Option<String>,
        _target: TargetScope,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            WORKLOAD_TAGS.replace(self.tags.take());
        }
    }
    let mut args = command.iter().skip(2).map(String::as_str);
    let mut tags = None;
    while let Some(arg) = args.next() {
        if matches!(arg, "--" | "-args" | "--args") {
            break;
        }
        if matches!(arg, "-tags" | "--tags") {
            tags = args.next();
        } else if let Some(v) = arg
            .strip_prefix("-tags=")
            .or_else(|| arg.strip_prefix("--tags="))
        {
            tags = Some(v);
        }
    }
    Restore {
        _target: target_scope_with(BuildTarget::probe),
        tags: WORKLOAD_TAGS.replace(tags.map(str::to_owned)),
    }
}

pub(crate) fn workload_build_tags() -> Option<String> {
    WORKLOAD_TAGS.with_borrow(Clone::clone)
}

fn is_unix_goos(os: &str) -> bool {
    matches!(
        os,
        "aix"
            | "android"
            | "darwin"
            | "dragonfly"
            | "freebsd"
            | "hurd"
            | "illumos"
            | "ios"
            | "linux"
            | "netbsd"
            | "openbsd"
            | "solaris"
    )
}

fn tag_on(tag: &str) -> bool {
    if WORKLOAD_TAGS.with_borrow(|tags| match tags {
        Some(tags) => tags.split([',', ' ', '\t']).any(|t| t == tag),
        None => target().build_tags.contains(tag),
    }) {
        return true;
    }
    match tag {
        "unix" => is_unix_goos(&target().os),
        "gc" => true,
        "cgo" => target().cgo,
        _ => target().matches_os(tag) || tag == target().arch || target().tags.contains(tag),
    }
}

/// A tiny evaluator for a `//go:build` expression: `!`, `&&`, `||`, parentheses and tags.
fn build_expr_holds(expr: &str, tag_on: fn(&str) -> bool) -> Option<bool> {
    struct Parser<'a> {
        s: &'a str,
        tag_on: fn(&str) -> bool,
        i: usize,
        depth: usize,
    }
    impl Parser<'_> {
        fn skip(&mut self) {
            while self
                .s
                .as_bytes()
                .get(self.i)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.i += 1;
            }
        }
        fn take(&mut self, token: &str) -> bool {
            self.skip();
            if self.s[self.i..].starts_with(token) {
                self.i += token.len();
                true
            } else {
                false
            }
        }
        fn or(&mut self) -> Option<bool> {
            let mut value = self.and()?;
            while self.take("||") {
                value |= self.and()?;
            }
            Some(value)
        }
        fn and(&mut self) -> Option<bool> {
            let mut value = self.unary()?;
            while self.take("&&") {
                value &= self.unary()?;
            }
            Some(value)
        }
        fn unary(&mut self) -> Option<bool> {
            let negate = self.take("!");
            let value = self.atom()?;
            Some(value != negate)
        }
        fn atom(&mut self) -> Option<bool> {
            if self.take("(") {
                // Bound recursion on malformed input.
                if self.depth >= 128 {
                    return None;
                }
                self.depth += 1;
                let value = self.or()?;
                self.depth -= 1;
                return self.take(")").then_some(value);
            }
            self.skip();
            let start = self.i;
            for c in self.s[start..].chars() {
                if c.is_alphanumeric() || c == '_' || c == '.' {
                    self.i += c.len_utf8();
                } else {
                    break;
                }
            }
            let tag = &self.s[start..self.i];
            (!tag.is_empty()).then(|| (self.tag_on)(tag))
        }
    }
    let mut parser = Parser {
        s: expr,
        tag_on,
        i: 0,
        depth: 0,
    };
    let value = parser.or();
    parser.skip();
    value.filter(|_| parser.i == parser.s.len())
}

/// The old `// +build` lines: each line is an OR of comma-separated ANDs, and the lines AND.
fn legacy_build_holds(lines: &[&str], tag_on: fn(&str) -> bool) -> bool {
    lines.iter().all(|line| {
        line.split_whitespace().any(|term| {
            term.split(',').all(|part| {
                let (negated, tag) = match part.strip_prefix('!') {
                    Some(tag) => (true, tag),
                    None => (false, part),
                };
                tag_on(tag) != negated
            })
        })
    })
}

/// Go checks recognized `_GOOS`, `_GOARCH` and `_GOOS_GOARCH` suffixes against the active build tags.
fn file_suffix_holds(name: &str) -> bool {
    // The go tool cuts the name at its first dot, so `api_linux.pb.go` is built on Linux only.
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem.strip_suffix("_test").unwrap_or(stem);
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() >= 3 {
        let n = parts.len();
        if GOOS.contains(&parts[n - 2]) && GOARCH.contains(&parts[n - 1]) {
            return tag_on(parts[n - 2]) && tag_on(parts[n - 1]);
        }
    }
    if parts.len() >= 2 {
        let last = parts[parts.len() - 1];
        if GOOS.contains(&last) || GOARCH.contains(&last) {
            return tag_on(last);
        }
    }
    true
}

/// Whether the go tool would compile this file on the host: the file-name suffix, and the
/// `//go:build` (or old `// +build`) lines before the package clause. A file that the host
/// cannot build is not a unit, and must not be offered as one.
pub fn host_applies(name: &str, source: &str) -> bool {
    let _target = target_scope();
    file_applies(name, source) == Some(true)
}

fn file_applies(name: &str, source: &str) -> Option<bool> {
    if name.starts_with(['_', '.']) || !file_suffix_holds(name) {
        return Some(false);
    }
    Some(header_applies(source, tag_on)? && (target().cgo || !imports_c(source)))
}

// None denotes a malformed build constraint. Keep the file in discovery so
// the scan can report the error and the normal bridge refusal applies.
fn header_applies(source: &str, tag_on: fn(&str) -> bool) -> Option<bool> {
    let mut block = false;
    let mut plus_build = Vec::new();
    let mut eligible = 0;
    let mut modern = None;
    // A legacy constraint needs a blank line before package documentation.
    // A block comment can contain examples that look exactly like directives.
    for raw in super::without_bom(source).lines() {
        let mut line = raw.trim();
        if !block && line.is_empty() {
            eligible = plus_build.len();
        }
        loop {
            if block {
                let Some((_, rest)) = line.split_once("*/") else {
                    break;
                };
                block = false;
                line = rest.trim_start();
            } else if let Some(rest) = line.strip_prefix("/*") {
                block = true;
                line = rest;
            } else {
                break;
            }
        }
        if block || line.is_empty() {
            continue;
        }
        let Some(comment) = line.strip_prefix("//") else {
            break;
        };
        if let Some(expr) = comment
            .strip_prefix("go:build")
            .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
        {
            if modern.replace(expr.trim()).is_some() {
                return None;
            }
        } else if let Some(expr) = comment
            .trim_start()
            .strip_prefix("+build")
            .filter(|s| s.starts_with(char::is_whitespace))
        {
            plus_build.push(expr.trim());
        }
    }
    modern.map_or_else(
        || Some(legacy_build_holds(&plus_build[..eligible], tag_on)),
        |expr| build_expr_holds(expr, tag_on),
    )
}

// `import "C"` implies the cgo constraint, even inside a group or with a
// blank identifier. Inspect import declarations only, never strings/comments.
fn imports_c(source: &str) -> bool {
    if !source.contains("import") {
        return false;
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return false;
    };
    named_children(tree.root_node())
        .into_iter()
        .filter(|n| n.kind() == "import_declaration")
        .any(|decl| {
            let mut cgo = false;
            syntax::walk(decl, |n| {
                if n.kind() == "import_spec"
                    && let Some(path) = n.child_by_field_name("path")
                    && unquote_go_string(path, source).as_deref() == Some("C")
                {
                    cgo = true;
                }
            });
            cgo
        })
}

pub fn discover(root: &Path) -> Result<Workspace> {
    let _target = target_scope();
    let mut modules = Vec::new();
    let mut files = Vec::new();
    use crate::walk::Entries;
    let walker = crate::walk::filtered(root, |e| {
        let name = e.file_name().to_string_lossy();
        !(e.file_type().is_some_and(|t| t.is_dir())
            && (SKIP_DIRS.contains(&name.as_ref()) || name.starts_with('_')))
    })
    .hidden(true)
    .require_git(false)
    .entries();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let dir = rel
            .rsplit_once('/')
            .map_or(String::new(), |(d, _)| d.to_string());
        if name == "go.mod" {
            let bytes = std::fs::read(entry.path()).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            let text = super::without_bom(&text);
            modules.push(Package {
                name: module_path(text).unwrap_or_else(|| dir.clone()),
                src_root: dir.clone(),
                dir,
                deps: requirements(text),
                dev_deps: Vec::new(),
                namespaces: Vec::new(),
            });
        } else if name.ends_with(".go") {
            // A file the host cannot build is not part of the package the go tool sees.
            // A valid build header still excludes an inactive source even if
            // there is an invalid byte later in its body. Active files must
            // pass the strict UTF-8 read in analysis.
            let bytes = std::fs::read(entry.path()).unwrap_or_default();
            if file_applies(name, &String::from_utf8_lossy(&bytes)) == Some(false) {
                continue;
            }
            let kind = if name.ends_with("_test.go") {
                FileKind::Test
            } else {
                FileKind::Source
            };
            files.push((rel, kind));
        }
    }
    // A nested module owns its own files, but cannot own loose files outside it.
    if modules.is_empty()
        || files.iter().any(|(path, _)| {
            !modules.iter().any(|module| {
                module.dir.is_empty() || path.starts_with(&format!("{}/", module.dir))
            })
        })
    {
        modules.push(Package {
            // In a mixed workspace loose files have no module import path.
            name: if modules.is_empty() {
                root.file_name()
                    .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
            } else {
                "(loose Go files)".into()
            },
            dir: String::new(),
            src_root: String::new(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        });
    }
    modules.sort_by(|a, b| a.dir.cmp(&b.dir));
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let files = files
        .into_iter()
        .map(|(path, kind)| {
            let package = modules
                .iter()
                .enumerate()
                .filter(|(_, p)| p.dir.is_empty() || path.starts_with(&format!("{}/", p.dir)))
                .max_by_key(|(_, p)| p.dir.len())
                .map_or(0, |(i, _)| i);
            SourceFile {
                path,
                package,
                kind,
            }
        })
        .collect();
    Ok(Workspace {
        packages: modules,
        files,
    })
}

/// Type declarations of a file: name to dialect type, from struct field JSON names and from the
/// underlying type of a defined type. Only the unit tests read one file on its own; the bridge now
/// goes through `exports_with_sources`.
#[cfg(test)]
fn structs(root: Node, source: &str) -> Structs {
    let mut out = HashMap::new();
    let mut defined = Defined::new();
    collect_structs(&mut out, &mut defined, root, source);
    resolve_defined(&mut out, &defined, &type_aliases(root, source));
    out
}

// ---- risks and imports -----------------------------------------------------------------------

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Go),
        ..FileFacts::default()
    };
    let Some(tree) = syntax::parse(&language(), source) else {
        return facts;
    };
    let root = tree.root_node();
    // Discovery selected the files. Parallel scan workers only need syntax
    // validity, so never run a host probe from the build expression parser.
    facts.parse_errors =
        usize::from(root.has_error() || header_applies(source, |_| false).is_none());
    let add = |facts: &mut FileFacts, risk: Risk, node: Node| {
        facts
            .risks
            .entry(risk)
            .or_default()
            .push(syntax::line(node))
    };
    // Names declared with a map type: `m := map[..]..{}`, `make(map[..]..)`, `var m map[..]..`,
    // a parameter or struct field of type `map[..]..`.
    let mut maps: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut named_maps = std::collections::HashSet::new();
    syntax::walk(root, |node| {
        if matches!(node.kind(), "type_spec" | "type_alias")
            && node
                .child_by_field_name("type")
                .is_some_and(|t| t.kind() == "map_type")
            && let Some(n) = node.child_by_field_name("name")
        {
            named_maps.insert(text(n, source));
        }
    });
    let map_value = |t: &str| {
        let t = t.trim();
        named_maps.contains(t)
            || t.starts_with("map[")
            || t.starts_with("make(map[")
            || t.starts_with("maps.")
    };
    syntax::walk(root, |node| match node.kind() {
        "short_var_declaration" => {
            if let (Some(l), Some(r)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) && map_value(text(r, source))
            {
                maps.extend(text(l, source).split(',').map(|n| n.trim().to_string()));
            }
        }
        "var_spec" | "parameter_declaration" | "field_declaration" => {
            let typed = node
                .child_by_field_name("type")
                .is_some_and(|t| map_value(text(t, source)));
            let valued = node
                .child_by_field_name("value")
                .is_some_and(|v| map_value(text(v, source)));
            if typed || valued {
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    maps.insert(text(name, source).to_string());
                }
            }
        }
        _ => {}
    });
    syntax::walk(root, |node| match node.kind() {
        "import_spec" => {
            if let Some(path) = node.child_by_field_name("path")
                && let Some(spec) = unquote_go_string(path, source)
            {
                match spec.as_str() {
                    "unsafe" => add(&mut facts, Risk::Pointers, node),
                    "reflect" => add(&mut facts, Risk::Reflection, node),
                    "sync" | "sync/atomic" => add(&mut facts, Risk::Concurrency, node),
                    "regexp" => add(&mut facts, Risk::RegexSyntax, node),
                    "encoding/json" => add(&mut facts, Risk::Json, node),
                    _ => {}
                }
                facts.imports.push(Import {
                    specifier: spec,
                    type_only: false,
                    dynamic: false,
                });
            }
        }
        "go_statement" | "channel_type" | "send_statement" | "select_statement" => {
            add(&mut facts, Risk::Concurrency, node)
        }
        "pointer_type" | "unary_expression" if text(node, source).starts_with('&') => {
            add(&mut facts, Risk::Pointers, node)
        }
        "pointer_type" => add(&mut facts, Risk::Pointers, node),
        "slice_expression" => add(&mut facts, Risk::StringOffsets, node),
        "binary_expression" => {
            let op = node
                .child_by_field_name("operator")
                .map_or("", |o| text(o, source));
            match op {
                "/" | "%" => add(&mut facts, Risk::DivisionSemantics, node),
                "<<" | ">>" => add(&mut facts, Risk::IntegerSemantics, node),
                _ => {}
            }
        }
        "type_conversion_expression" => add(&mut facts, Risk::IntegerSemantics, node),
        "call_expression" => {
            let callee = node
                .child_by_field_name("function")
                .map_or("", |f| text(f, source));
            match callee {
                "panic" | "recover" => add(&mut facts, Risk::Exceptions, node),
                "int" | "int32" | "int64" | "uint" | "uint32" | "uint64" | "uint8" | "byte"
                | "float64" => add(&mut facts, Risk::IntegerSemantics, node),
                _ => {}
            }
        }
        "nil" => add(&mut facts, Risk::NullReferences, node),
        "interface_type" | "type_switch_statement" | "type_assertion_expression" => {
            add(&mut facts, Risk::DynamicTyping, node)
        }
        "func_literal" | "function_type" => add(&mut facts, Risk::Callbacks, node),
        "defer_statement" => add(&mut facts, Risk::Exceptions, node),
        "range_clause" => {
            facts.loops += 1;
            // `range counts` where `counts := map[string]int{}`: the text of the operand does not
            // say "map", the name's declaration does. `range s.items` names the field. Only a map
            // literal, a `maps.` call or a name declared as a map counts: `range bitmap` over a
            // slice has "map" in its name and ranges in index order.
            if node.child_by_field_name("right").is_some_and(|r| {
                let r = text(r, source);
                let last = r.rsplit('.').next().unwrap_or(r).trim();
                map_value(r.trim_start_matches(['(', ' '])) || maps.contains(last)
            }) {
                add(&mut facts, Risk::UnorderedIteration, node);
            }
        }
        "for_statement" => facts.loops += 1,
        _ => {}
    });
    facts
}

/// Go standard-library import paths have no dot in their first element.
fn is_stdlib(spec: &str) -> bool {
    !spec.split('/').next().unwrap_or("").contains('.')
}

pub fn resolve(spec: &str, index: &HashMap<&str, usize>, ws: &Workspace) -> super::Resolution {
    // The longest module path that prefixes the import is the module it belongs to.
    if let Some(module) = ws
        .packages
        .iter()
        .filter(|p| spec == p.name || spec.starts_with(&format!("{}/", p.name)))
        .max_by_key(|p| p.name.len())
    {
        let sub = spec[module.name.len()..].trim_start_matches('/');
        let dir = match (module.dir.as_str(), sub) {
            ("", s) => s.to_string(),
            (d, "") => d.to_string(),
            (d, s) => format!("{d}/{s}"),
        };
        let mut best: Option<(&str, usize)> = None;
        for (path, i) in index {
            let parent = path.rsplit_once('/').map_or("", |(d, _)| d);
            if parent == dir
                && path.ends_with(".go")
                && !path.ends_with("_test.go")
                && best.is_none_or(|(p, _)| *path < p)
            {
                best = Some((path, *i));
            }
        }
        return best.map_or(super::Resolution::Unresolved, |(_, i)| {
            super::Resolution::File(i)
        });
    }
    if is_stdlib(spec) {
        return super::Resolution::Stdlib;
    }
    super::Resolution::External(spec.to_string())
}

/// Rust counterparts of common Go modules.
pub fn lookup(module: &str) -> Option<CrateMatch> {
    crate::crates::find("go", module)
}

// ---- exports ---------------------------------------------------------------------------------

/// Go builtin types the bridge carries, as the TS-like dialect.
fn builtin(t: &str) -> Option<&'static str> {
    Some(match t {
        "string" => "string",
        "bool" => "boolean",
        "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16" | "uint32"
        | "uint64" | "uintptr" | "byte" | "rune" => "int",
        "float32" | "float64" => "number",
        _ => return None,
    })
}

fn direct_struct_fields(struct_type: Node<'_>) -> Vec<Node<'_>> {
    named_children(struct_type)
        .into_iter()
        .find(|node| node.kind() == "field_declaration_list")
        .map(|list| {
            named_children(list)
                .into_iter()
                .filter(|field| field.kind() == "field_declaration")
                .collect()
        })
        .unwrap_or_default()
}

/// Type declarations of a package by name: the dialect type the wire carries (an object for a
/// struct, the underlying type for `type ID string` and the like), or the reason the type stays
/// in Go.
type Structs = HashMap<String, Result<String, String>>;

/// Defined types (`type ID string`) by name: the underlying type as written, or the reason the
/// declaration itself is refused (generic, or two files disagree).
type Defined = HashMap<String, Result<String, String>>;

/// The first field of a struct that never crosses the bridge, with why: an unexported field, or
/// one tagged `json:"-"`. The generated wrapper writes only the visible fields onto the wire, so
/// the port would never see this field's value.
///
/// Only the whole tag `-` hides a field: `json:"-,"` names its key `-`.
fn hidden_field(field: &str, json_name: Option<&str>, options: &[String]) -> Option<&'static str> {
    if json_name == Some("-") && options.is_empty() {
        Some("is tagged `json:\"-\"`")
    } else if field != "_" && !field.starts_with(char::is_uppercase) {
        Some("is unexported, which JSON cannot carry")
    } else {
        None
    }
}

/// The value of one complete key in a Go struct tag (`json:"name,opt"`).
///
/// A key ends at its colon and starts after whitespace, so `myjson:",string"` does not
/// supply the `json` key. The value is a Go quoted string; its closing quote ends the value.
fn struct_tag_value(tag: &str, key: &str) -> Option<String> {
    let decoded = unquote_go_literal(tag.trim())?;
    let mut rest = decoded.as_str();
    while !rest.is_empty() {
        rest = rest.trim_start();
        let colon = rest.find(':')?;
        let name = &rest[..colon];
        if name.is_empty() || name.contains(char::is_whitespace) || name.contains('"') {
            return None;
        }
        let after = &rest[colon + 1..];
        let body = after.strip_prefix('"')?;
        let mut escaped = false;
        let mut close = None;
        for (i, ch) in body.char_indices() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                close = Some(i);
                break;
            }
        }
        let end = close?;
        if name == key {
            return unquote_go_literal(&after[..end + 2]);
        }
        rest = &body[end + 1..];
    }
    None
}

/// The name and options of a `json:"name,opt,..."` struct tag.
fn json_tag(tag: &str) -> (Option<String>, Vec<String>) {
    let Some(inner) = struct_tag_value(tag, "json") else {
        return (None, Vec::new());
    };
    let mut parts = inner.split(',');
    let name = parts.next().unwrap_or("");
    let name = if valid_json_tag(name) { name } else { "" }.to_string();
    (Some(name), parts.map(str::to_string).collect())
}

/// `encoding/json` accepts letters, digits, spaces and its documented ASCII punctuation in a
/// tag name. Other characters make it ignore the name and use the Go field name instead.
fn valid_json_tag(name: &str) -> bool {
    static LETTER_OR_DIGIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[\p{Letter}\p{Decimal_Number}]$")
            .expect("valid JSON tag Unicode categories")
    });
    !name.is_empty()
        && name.chars().all(|ch| {
            "!#$%&()*+-./:;<=>?@[]^_{|}~ ".contains(ch)
                || LETTER_OR_DIGIT.is_match(ch.encode_utf8(&mut [0; 4]))
        })
}

/// Whether `json:",string"` changes how encoding/json writes this field type.
///
/// The option applies to string, boolean and number fields. encoding/json ignores it on
/// slices, arrays, maps, structs and interfaces, so those fields keep their normal JSON type.
fn json_string_option_applies(field_type: &str) -> bool {
    matches!(
        field_type.trim(),
        "string"
            | "bool"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "byte"
            | "rune"
            | "float32"
            | "float64"
    )
}

/// Adds one file's structs to `out`. A name that two files define with different fields is
/// refused: only one of the two can describe the value on the wire.
fn collect_structs(out: &mut Structs, defined: &mut Defined, root: Node, source: &str) {
    for decl in named_children(root)
        .into_iter()
        .filter(|n| n.kind() == "type_declaration")
    {
        for spec in named_children(decl)
            .into_iter()
            .filter(|n| n.kind() == "type_spec")
        {
            let (Some(name), Some(ty)) = (
                spec.child_by_field_name("name"),
                spec.child_by_field_name("type"),
            ) else {
                continue;
            };
            let type_name = text(name, source).to_string();
            // `type ID string` is a defined type, not an alias: the name is what the original
            // and the generated Go pass, while the wire carries the underlying type.
            if ty.kind() != "struct_type" {
                let value = if spec.child_by_field_name("type_parameters").is_some() {
                    Err("is a generic defined type".to_string())
                } else {
                    Ok(text(ty, source).trim().to_string())
                };
                match defined.get(&type_name) {
                    None => {
                        defined.insert(type_name, value);
                    }
                    Some(previous) if *previous == value => {}
                    Some(_) => {
                        defined.insert(
                            type_name,
                            Err(
                                "is declared in two files of the package with different underlying types"
                                    .to_string(),
                            ),
                        );
                    }
                }
                continue;
            }
            let mut fields = Vec::new();
            let mut ok = true;
            let mut hidden = None;
            let mut tag_reason = None;
            let mut keys: Vec<String> = Vec::new();
            for n in direct_struct_fields(ty) {
                let field_type = n
                    .child_by_field_name("type")
                    .map_or("", |t| text(t, source));
                let tag = n.child_by_field_name("tag").map_or("", |t| text(t, source));
                let (json_name, options) = json_tag(tag);
                let mut cursor = n.walk();
                let names: Vec<String> = n
                    .children_by_field_name("name", &mut cursor)
                    .map(|f| text(f, source).to_string())
                    .collect();
                if names.is_empty() {
                    ok = false; // embedded field
                }
                for field in names {
                    if field == "_" {
                        continue;
                    }
                    if let Some(why) = hidden_field(&field, json_name.as_deref(), &options) {
                        hidden.get_or_insert_with(|| {
                            format!("uses the type `{type_name}`, whose field `{field}` {why}")
                        });
                        continue;
                    }
                    if options.iter().any(|option| option == "string")
                        && json_string_option_applies(field_type)
                    {
                        tag_reason.get_or_insert_with(|| {
                            format!(
                                "uses the type `{type_name}`, whose field `{field}` is tagged `json:\",string\"`, so JSON carries it as a string"
                            )
                        });
                    }
                    if options.iter().any(|option| option == "omitzero") {
                        tag_reason.get_or_insert_with(|| {
                            format!(
                                "uses the type `{type_name}`, whose field `{field}` is tagged `json:\",omitzero\"`, which changes whether JSON carries the field"
                            )
                        });
                    }
                    match nested_go_to_ts(field_type, &HashMap::new()) {
                        Ok(t) => {
                            let key = json_name.clone().filter(|j| !j.is_empty()).unwrap_or(field);
                            if keys.iter().any(|seen| seen == &key) {
                                tag_reason.get_or_insert_with(|| {
                                    format!(
                                        "uses the type `{type_name}`, where two fields map to the JSON name `{key}`"
                                    )
                                });
                            }
                            keys.push(key.clone());
                            fields.push(format!("{key}: {t}"));
                        }
                        Err(_) => ok = false,
                    }
                }
            }
            if let Some(reason) = hidden.or(tag_reason) {
                insert_struct(out, type_name, Err(reason));
            } else if ok {
                insert_struct(out, type_name, Ok(format!("{{ {} }}", fields.join("; "))));
            }
        }
    }
}

/// Turns the defined types into wire types: a chain of names is followed to the type that
/// crosses, a cycle and a type the wire cannot carry get a reason that names the underlying type.
fn resolve_defined(
    out: &mut Structs,
    defined: &Defined,
    aliases: &[super::TypeAlias],
) -> Vec<super::TypeAlias> {
    // The alias expander already follows names within maps and slices and guards
    // cycles and exponential expansion. Use it only for the wire representation.
    let mut wire = aliases.to_vec();
    wire.extend(defined.iter().filter_map(|(name, ty)| {
        Some(super::TypeAlias {
            name: name.clone(),
            target: ty.as_ref().ok()?.clone(),
            generic: false,
        })
    }));
    for (name, decl) in defined {
        let value = decl
            .as_ref()
            .map_err(|why| format!("uses the type `{name}`, which {why}"))
            .and_then(|_| {
                super::resolve_type_aliases(name, &wire).map_err(|why| {
                    let why = why
                        .strip_prefix("type alias cycle: ")
                        .map_or_else(|| why.clone(), |chain| format!("refers to itself: {chain}"));
                    format!("uses the type `{name}`, which {why}")
                })
            })
            .and_then(|resolved| {
                let underlying = resolved.text.trim();
                let leaf = underlying.rsplit(']').next().unwrap_or(underlying).trim();
                let reason = if matches!(leaf, "byte" | "uint8")
                    && underlying.trim_end_matches(leaf).trim_end().ends_with("[]")
                {
                    "a byte slice crosses as base64".to_owned()
                } else if matches!(leaf, "uint" | "uint64" | "uintptr") {
                    "the signed wire integer cannot represent its full unsigned range".to_owned()
                } else {
                    return nested_go_to_ts(underlying, out).map_err(|reason| {
                        format!(
                            "uses the type `{name}`, a defined type of `{underlying}`: {reason}"
                        )
                    });
                };
                Err(format!(
                    "uses the type `{name}`, a defined type of `{underlying}`: {reason}"
                ))
            });
        insert_struct(out, name.clone(), value);
    }
    wire
}

fn insert_struct(out: &mut Structs, name: String, value: Result<String, String>) {
    match out.get(&name) {
        None => {
            out.insert(name, value);
        }
        Some(previous) if *previous == value => {}
        Some(_) => {
            let why = format!(
                "uses the type `{name}`, which is declared with different fields in two files of the package"
            );
            out.insert(name, Err(why));
        }
    }
}

fn type_aliases(root: Node<'_>, source: &str) -> Vec<super::TypeAlias> {
    named_children(root)
        .into_iter()
        .filter(|node| node.kind() == "type_declaration")
        .flat_map(named_children)
        .filter(|node| node.kind() == "type_alias")
        .filter_map(|node| {
            Some(super::TypeAlias {
                name: text(node.child_by_field_name("name")?, source).to_string(),
                target: syntax::text_without_comments(node.child_by_field_name("type")?, source),
                generic: node.child_by_field_name("type_parameters").is_some(),
            })
        })
        .collect()
}

/// A Go type in the TS-like dialect, or why the bridge cannot carry it.
///
/// A fixed-size array `[N]T` is a list (`T[]`) when it is the whole parameter or result: the
/// native type keeps `N`, and the generated Go decodes only a list of exactly `N` items into it.
/// Inside a slice, a map, another array or a struct field no such check runs, and encoding/json
/// would pad or cut the list, so there it is refused.
pub fn go_to_ts(t: &str, structs: &Structs) -> Result<String, String> {
    match crate::codegen_go::fixed_array(t) {
        // encoding/json writes each `[]byte` as a base64 string, at any depth, not as the list of
        // numbers the dialect's `int[][]` stands for.
        Some((_, item)) if holds_byte_slice(item) => Err(format!(
            "`{}`: a fixed-size array of byte slices crosses as base64",
            t.trim()
        )),
        Some((_, item)) => nested_go_to_ts(item, structs).map(|i| list_of(&i)),
        None => nested_go_to_ts(t, structs),
    }
}

/// Whether `t` is a slice of bytes, or slices of them at any depth (`[]byte`, `[][]uint8`).
fn holds_byte_slice(t: &str) -> bool {
    let mut t = t.trim();
    let mut slices = 0;
    while let Some(rest) = t.strip_prefix("[]") {
        t = rest.trim();
        slices += 1;
    }
    slices > 0 && matches!(t, "byte" | "uint8")
}

/// `T[]`, with parentheses around a union or a spaced type.
fn list_of(item: &str) -> String {
    if item.contains(' ') || item.contains('|') {
        format!("({item})[]")
    } else {
        format!("{item}[]")
    }
}

/// [`go_to_ts`] for a type inside another one, where a fixed-size array is refused.
fn nested_go_to_ts(t: &str, structs: &Structs) -> Result<String, String> {
    let t = t.trim();
    if let Some(b) = builtin(t) {
        return Ok(b.to_string());
    }
    if let Some(inner) = t.strip_prefix("[]") {
        return nested_go_to_ts(inner, structs).map(|i| list_of(&i));
    }
    if let Some(rest) = t.strip_prefix("map[") {
        let mut depth = 1;
        let close = rest.char_indices().find_map(|(i, c)| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        });
        if let Some(close) = close {
            let (key, value) = (&rest[..close], &rest[close + 1..]);
            let key = key.trim();
            let named_string_key = structs
                .get(key)
                .is_some_and(|mapped| mapped.as_deref() == Ok("string"));
            if named_string_key && !key.starts_with(char::is_uppercase) {
                return Err(format!("uses the unexported type `{key}`"));
            }
            let string_key = key == "string" || named_string_key;
            if !string_key {
                return Err(format!("`{t}`: JSON object keys are strings"));
            }
            return nested_go_to_ts(value, structs).map(|v| format!("Record<string, {v}>"));
        }
    }
    if t.starts_with('*') {
        return Err(format!("takes or returns a pointer (`{t}`)"));
    }
    if t.starts_with("func") {
        return Err("takes or returns a function".into());
    }
    if t.starts_with("chan") || t.starts_with("<-chan") {
        return Err("takes or returns a channel".into());
    }
    if t == "any" || t.starts_with("interface") {
        return Err(format!("`{t}`: values of any type"));
    }
    if t.starts_with('[') {
        return Err(format!(
            "`{t}`: fixed-size array inside another type (only a whole parameter or result can be one)"
        ));
    }
    if t == "error" {
        return Err("takes an `error` value".into());
    }
    if matches!(t, "complex64" | "complex128") {
        return Err(format!(
            "uses the complex number type `{t}`, which JSON cannot carry"
        ));
    }
    if t.strip_prefix("struct")
        .is_some_and(|rest| rest.trim_start().starts_with(['{', '/']))
    {
        return Err(
            "uses an anonymous struct (declare an exported named struct in this file)".into(),
        );
    }
    if t.contains('.') {
        return Err(format!("uses `{t}` from another package"));
    }
    if !t.starts_with(char::is_uppercase) {
        return Err(format!("uses the unexported type `{t}`"));
    }
    // A named type that is not a struct of plain fields in this file (`type Color int`, a struct
    // in another file of the package, one with a pointer field) would be generated as arbitrary
    // JSON, and the recording would never reach the branches that depend on its values.
    structs.get(t).cloned().unwrap_or_else(|| {
        Err(format!(
            "uses the type `{t}`, which is not a struct of plain fields declared in this file"
        ))
    })
}

// Check the signature too. A method named MarshalText(prefix string)
// does not implement encoding.TextMarshaler.
fn custom_codecs(root: Node, source: &str, aliases: &[super::TypeAlias]) -> Vec<String> {
    let types = |node: Option<Node>| {
        let mut out = Vec::new();
        if let Some(node) = node {
            if node.kind() != "parameter_list" {
                out.push(syntax::text_without_comments(node, source));
            } else {
                for p in named_children(node)
                    .into_iter()
                    .filter(|p| p.kind() != "comment")
                {
                    if p.kind() != "parameter_declaration" {
                        return vec!["?".to_owned()];
                    }
                    let Some(t) = p.child_by_field_name("type") else {
                        return vec!["?".to_owned()];
                    };
                    let mut cursor = p.walk();
                    let count = p.children_by_field_name("name", &mut cursor).count().max(1);
                    out.extend(std::iter::repeat_n(
                        syntax::text_without_comments(t, source),
                        count,
                    ));
                }
            }
        }
        out.into_iter()
            .map(|ty| {
                let s = super::resolve_type_aliases(&ty, aliases).map_or(ty, |r| r.text);
                s.split_whitespace().collect::<String>()
            })
            .collect::<Vec<_>>()
    };
    named_children(root)
        .into_iter()
        .filter(|node| node.kind() == "method_declaration")
        .filter_map(|node| {
            let method = text(node.child_by_field_name("name")?, source);
            let marshal = match method {
                "MarshalJSON" | "MarshalText" => true,
                "UnmarshalJSON" | "UnmarshalText" => false,
                _ => return None,
            };
            let args = types(node.child_by_field_name("parameters"));
            let returns = types(node.child_by_field_name("result"));
            let bytes = |ty: &str| matches!(ty, "[]uint8" | "[]byte");
            let codec = if marshal {
                args.is_empty() && returns.len() == 2 && bytes(&returns[0]) && returns[1] == "error"
            } else {
                args.len() == 1 && bytes(&args[0]) && returns == ["error"]
            };
            if !codec {
                return None;
            }
            let receiver = node.child_by_field_name("receiver")?;
            let param = named_children(receiver)
                .into_iter()
                .find(|n| n.kind() == "parameter_declaration")?;
            let ty = param.child_by_field_name("type")?;
            let mut name = None;
            syntax::walk(ty, |n| {
                if n.kind() == "type_identifier" && name.is_none() {
                    name = Some(text(n, source).to_owned());
                }
            });
            name
        })
        .collect()
}

/// Exported top-level functions. Methods stay with their types: Go has no classes to bridge.
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    exports_with_sources(path, source, &[])
}

/// Exports of one file of a package, with the package's other files: a struct declared in
/// `types.go` is visible to a function in `api.go`, as the Go compiler sees it. A source whose
/// package name differs is ignored.
pub fn exports_with_sources(path: &str, source: &str, others: &[&str]) -> Vec<ExportedFn> {
    if !path.ends_with(".go") || path.ends_with("_test.go") {
        return Vec::new();
    }
    let sources = std::iter::once((path, source, true))
        .chain(others.iter().map(|other| (path, *other, false)));
    package_exports(sources).remove(path).unwrap_or_default()
}

#[derive(Default)]
struct Declarations {
    names: HashSet<String>,
    structs: Structs,
    defined: Defined,
    aliases: Vec<super::TypeAlias>,
    wire: Vec<super::TypeAlias>,
    codecs: Vec<String>,
}

/// Each active package member is parsed once. The flag controls whether the
/// caller wants exports for this file or only needs its declarations.
pub(crate) fn package_exports<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
) -> HashMap<String, Vec<ExportedFn>> {
    let mut packages = HashMap::<_, Declarations>::new();
    let mut trees = Vec::new();
    for (path, source, selected) in files {
        let Some(tree) = syntax::parse(&language(), source) else {
            continue;
        };
        let root = tree.root_node();
        let key = (
            path.rsplit_once('/').map_or("", |(d, _)| d),
            package_clause(root, source),
        );
        let context = packages.entry(key.clone()).or_default();
        // Package declarations can hide predeclared functions in other files.
        for declaration in named_children(root) {
            let mut collect = |n: Node| {
                for name in n.children_by_field_name("name", &mut n.walk()) {
                    context.names.insert(text(name, source).to_owned());
                }
            };
            match declaration.kind() {
                "function_declaration" => collect(declaration),
                "var_declaration" | "const_declaration" | "type_declaration" => {
                    for spec in named_children(declaration) {
                        if spec.kind() == "var_spec_list" {
                            named_children(spec).into_iter().for_each(&mut collect);
                        } else {
                            collect(spec);
                        }
                    }
                }
                _ => {}
            }
        }
        collect_structs(&mut context.structs, &mut context.defined, root, source);
        context.aliases.extend(type_aliases(root, source));
        trees.push((path, source, selected, tree, key));
    }
    for (_, source, _, tree, key) in &trees {
        let context = packages.get_mut(key).expect("package collected above");
        context
            .codecs
            .extend(custom_codecs(tree.root_node(), source, &context.aliases));
    }
    for context in packages.values_mut() {
        for receiver in context.codecs.drain(..) {
            let ty = super::resolve_type_aliases(&receiver, &context.aliases)
                .map_or(receiver, |r| r.text);
            context.defined.remove(&ty);
            context.structs.insert(
                ty.clone(),
                Err(format!(
                    "uses the type `{ty}` with a custom JSON or text codec"
                )),
            );
        }
        context.wire = resolve_defined(&mut context.structs, &context.defined, &context.aliases);
    }
    trees
        .into_iter()
        .filter(|(_, _, selected, _, _)| *selected)
        .map(|(path, source, _, tree, key)| {
            (
                path.to_owned(),
                exports_in(path, source, tree.root_node(), &packages[&key]),
            )
        })
        .collect()
}

impl Declarations {
    fn signature_type(&self, ty: &str) -> Result<String, String> {
        let mapped = go_to_ts(ty, &self.structs)?;
        // Check the complete type after expansion. A defined byte element
        // still makes []Octet base64, whereas [N]Octet remains a list.
        let expanded = super::resolve_type_aliases(ty, &self.wire)?.text;
        let leaf = expanded.rsplit(']').next().unwrap_or(&expanded).trim();
        let container = expanded.strip_suffix(leaf).unwrap_or("").trim();
        if matches!(leaf, "byte" | "uint8") && container.ends_with("[]") && expanded != ty {
            return Err(format!("`{ty}`: a byte slice crosses as base64"));
        }
        // The JSON dispatcher has marker decoders for f64 and Vec<f64>.
        // Defined containers cannot take the native binary-wire shortcut.
        if expanded != ty
            && matches!(leaf, "float32" | "float64")
            && !matches!(mapped.as_str(), "number" | "number[]")
        {
            return Err(format!(
                "`{ty}`: the JSON bridge cannot preserve nested float markers"
            ));
        }
        Ok(mapped)
    }
}

// Track one parameter at a time. A shallow copy retains references to
// inner maps and slices, but owns the slots of its outer container.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Alias {
    Detached,
    Elements,
    Direct,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StorageId {
    Node(usize),
    Arm(usize),
}

// A view keeps its backing ID when its length or capacity changes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Site {
    id: StorageId,
    spare: Option<usize>,
    shortened: bool,
}

#[derive(Clone)]
struct Binding {
    alias: Alias,
    array: bool,
    storage: HashSet<Site>,
}

impl Binding {
    fn new(alias: Alias, site: usize) -> Self {
        Self {
            alias,
            array: false,
            storage: HashSet::from([Site {
                id: StorageId::Node(site),
                spare: None,
                shortened: false,
            }]),
        }
    }
}

type Bindings<'a> = Vec<HashMap<&'a str, Binding>>;

// Joining possible paths only raises the alias level or adds finite
// allocation sites. Loops still reach a fixed point with cyclic assignments.
fn join_aliases<'a>(into: &mut Bindings<'a>, from: &Bindings<'a>) -> bool {
    let mut changed = false;
    for (dst, src) in into.iter_mut().zip(from) {
        for (&name, value) in src {
            let old = dst.entry(name).or_insert_with(|| Binding {
                alias: Alias::Detached,
                array: false,
                storage: HashSet::new(),
            });
            let previous = old.storage.len();
            old.storage.extend(&value.storage);
            changed |= (value.array && !old.array)
                || value.alias > old.alias
                || previous != old.storage.len();
            old.alias = old.alias.max(value.alias);
            old.array |= value.array;
        }
    }
    changed
}

struct GoWrites<'a> {
    source: &'a str,
    imports: &'a HashMap<String, String>,
    context: &'a Declarations,
    scopes: Bindings<'a>,
    // Lexical type name, declaration position and whether its value copies array slots.
    local_types: Vec<(&'a str, usize, bool)>,
    splits: HashMap<(usize, StorageId), StorageId>,
    jumps: HashMap<(usize, bool), Bindings<'a>>,
    deferred_exits: Option<Bindings<'a>>,
    nested: bool,
    remaining: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Flow {
    Next,
    Return,
    Fallthrough,
    Write,
}

fn go_items(node: Node) -> Vec<Node> {
    named_children(node)
        .into_iter()
        .filter(|v| v.kind() != "comment")
        .collect()
}

fn go_args(call: Node) -> Vec<Node> {
    call.child_by_field_name("arguments")
        .map(go_items)
        .unwrap_or_default()
}

fn array_type(
    mut ty: Node,
    source: &str,
    context: &Declarations,
    local: &[(&str, usize, bool)],
) -> bool {
    while ty.kind() == "parenthesized_type" {
        let Some(inner) = go_items(ty).first().copied() else {
            return false;
        };
        ty = inner;
    }
    match ty.kind() {
        "array_type" | "implicit_length_array_type" => true,
        "type_identifier" | "identifier" => {
            let name = text(ty, source);
            // Deferred closures are visited at return but see only types
            // already in scope where the closure was declared.
            if let Some((_, _, array)) = local
                .iter()
                .rev()
                .find(|(id, at, _)| *id == name && *at < ty.start_byte())
            {
                return *array;
            }
            context.names.contains(name)
                && super::resolve_type_aliases(name, &context.wire)
                    .is_ok_and(|v| crate::codegen_go::fixed_array(&v.text).is_some())
        }
        _ => false,
    }
}

impl<'a> GoWrites<'a> {
    // A plain union invents sharing when only x names a site on one arm
    // and only y names it on the other. Split that site on one arm for
    // *all* its owners, including names common to both arms.
    fn join_if(&mut self, branch: usize, mut yes: Bindings<'a>) {
        fn only_here(here: &Bindings<'_>, there: &Bindings<'_>) -> HashSet<StorageId> {
            let mut sites = HashSet::new();
            for (scope, other) in here.iter().zip(there) {
                for (name, slot) in scope {
                    let peer = other.get(name);
                    for site in &slot.storage {
                        if !peer.is_some_and(|b| b.storage.iter().any(|s| s.id == site.id)) {
                            sites.insert(site.id);
                        }
                    }
                }
            }
            sites
        }
        let mut split = only_here(&yes, &self.scopes);
        if !split.is_empty() {
            let opposite = only_here(&self.scopes, &yes);
            split.retain(|id| opposite.contains(id));
        }
        // Reuse identities on loop visits. If many nested joins would
        // multiply the sites, fall back to the conservative union.
        if !split.is_empty() && self.splits.len() + split.len() <= 64 {
            for slot in yes.iter_mut().flat_map(|s| s.values_mut()) {
                if !slot.storage.iter().any(|s| split.contains(&s.id)) {
                    continue;
                }
                slot.storage = slot
                    .storage
                    .drain()
                    .map(|mut site| {
                        if split.contains(&site.id) {
                            let next = StorageId::Arm(self.splits.len());
                            site.id = *self.splits.entry((branch, site.id)).or_insert(next);
                        }
                        site
                    })
                    .collect();
            }
        }
        join_aliases(&mut self.scopes, &yes);
    }

    fn binding(&self, name: &str) -> Option<Alias> {
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.get(name).map(|slot| slot.alias))
    }

    fn bind(
        &mut self,
        name: &'a str,
        declaration: bool,
        value: Option<Alias>,
    ) -> Option<&mut Binding> {
        if name == "_" {
            return None;
        }
        // A bare assignment can also target a package variable declared
        // in another file. A declaration always belongs to this scope.
        let i = if declaration {
            self.scopes.len() - 1
        } else {
            self.scopes
                .iter()
                .rposition(|s| s.contains_key(name))
                .unwrap_or(0)
        };
        let slot = self.scopes[i].entry(name).or_insert_with(|| Binding {
            alias: Alias::Detached,
            array: false,
            storage: HashSet::new(),
        });
        // A multi-name := may reassign a parameter in the same block.
        if let Some(value) = value {
            slot.alias = value;
        }
        Some(slot)
    }

    fn array_value(&self, mut expr: Node) -> bool {
        while expr.kind() == "parenthesized_expression" {
            let Some(child) = expr.named_child(0) else {
                return false;
            };
            expr = child;
        }
        match expr.kind() {
            "identifier" => self
                .scopes
                .iter()
                .rev()
                .find_map(|s| s.get(text(expr, self.source)))
                .is_some_and(|slot| slot.array),
            "composite_literal" | "type_conversion_expression" => expr
                .child_by_field_name("type")
                .is_some_and(|ty| array_type(ty, self.source, self.context, &self.local_types)),
            "call_expression" => expr.child_by_field_name("function").is_some_and(|ty| {
                self.binding(text(ty, self.source)).is_none()
                    && array_type(ty, self.source, self.context, &self.local_types)
            }),
            _ => false,
        }
    }

    fn predeclared_nil(&self) -> bool {
        self.binding("nil").is_none()
            && !self.context.names.contains("nil")
            && !self.imports.contains_key("nil")
    }

    // Space *after* the end of this particular view. Different slices
    // over the same site can have different limits. Unknown permits reuse.
    fn spare(&self, mut expr: Node) -> Option<usize> {
        let difference = |end: Node, cap: Node| {
            let number = |n: Node| {
                let token = text(n, self.source);
                if token.len() > 1 && token.starts_with('0') {
                    return None;
                }
                token.parse::<usize>().ok()
            };
            if text(end, self.source) == text(cap, self.source)
                && matches!(end.kind(), "identifier" | "int_literal")
            {
                return Some(0);
            }
            number(cap)?.checked_sub(number(end)?)
        };
        loop {
            match expr.kind() {
                "identifier" => {
                    let slot = self
                        .scopes
                        .iter()
                        .rev()
                        .find_map(|s| s.get(text(expr, self.source)))?;
                    if slot.array {
                        return Some(0);
                    }
                    if slot.storage.is_empty() {
                        return None;
                    }
                    return slot
                        .storage
                        .iter()
                        .try_fold(0usize, |n, s| Some(n.max(s.spare?)));
                }
                "nil" if self.predeclared_nil() => return Some(0),
                "composite_literal" => return Some(0),
                "call_expression"
                    if matches!(
                        self.call(expr).as_deref(),
                        Some("sort.IntSlice" | "sort.StringSlice" | "sort.Float64Slice")
                    ) =>
                {
                    expr = *go_args(expr).first()?
                }
                "call_expression" if self.call(expr).as_deref() == Some("append") => {
                    let args = go_args(expr);
                    // Reuse consumes spare slots. Growth gives a new slice
                    // whose capacity is chosen by the Go runtime.
                    return self
                        .spare(*args.first()?)?
                        .checked_sub(self.append_count(&args)?);
                }
                "call_expression" if self.call(expr).as_deref() == Some("make") => {
                    return match go_args(expr).as_slice() {
                        [_, _] => Some(0),
                        [_, len, cap] => difference(*len, *cap),
                        _ => None,
                    };
                }
                "slice_expression" => {
                    if let Some(end) = expr.child_by_field_name("end") {
                        if self.call(end).as_deref() == Some("cap")
                            && let Some(base) = expr.child_by_field_name("operand")
                            && base.kind() == "identifier"
                            && go_args(end)
                                .first()
                                .is_some_and(|a| text(*a, self.source) == text(base, self.source))
                        {
                            return Some(0);
                        }
                        let cap = expr.child_by_field_name("capacity")?;
                        if matches!(self.call(end).as_deref(), Some("len" | "cap"))
                            && text(end, self.source) == text(cap, self.source)
                            && go_args(end)
                                .first()
                                .is_some_and(|a| a.kind() == "identifier")
                        {
                            return Some(0);
                        }
                        return difference(end, cap);
                    }
                    expr = expr.child_by_field_name("operand")?;
                }
                "parenthesized_expression" => expr = expr.named_child(0)?,
                "type_conversion_expression"
                    if expr.child_by_field_name("type")?.kind() == "slice_type" =>
                {
                    expr = expr.child_by_field_name("operand")?
                }
                _ => return None,
            }
        }
    }

    fn append_count(&self, args: &[Node]) -> Option<usize> {
        match args.get(1..)? {
            [spread] if spread.kind() == "variadic_argument" => {
                let value = spread.named_child(0)?;
                if (value.kind() == "nil" && self.predeclared_nil())
                    || (value.kind() == "slice_expression"
                        && value
                            .child_by_field_name("end")
                            .is_some_and(|v| text(v, self.source) == "0"))
                {
                    return Some(0);
                }
                if value.kind() != "composite_literal" {
                    return None;
                }
                let items = go_items(value.child_by_field_name("body")?);
                // Keyed entries can leave gaps in a literal.
                (!items.iter().any(|item| item.kind() == "keyed_element")).then_some(items.len())
            }
            items => Some(items.len()),
        }
    }

    fn append_allocates(&self, args: &[Node]) -> bool {
        self.append_count(args)
            .is_some_and(|count| self.spare(args[0]).is_some_and(|space| count > space))
    }

    fn appended_rows(&self, args: &[Node], depth: usize) -> bool {
        args.iter().skip(1).any(|&arg| {
            self.value(arg, depth + 1).is_some_and(|alias| {
                if arg.kind() == "variadic_argument" {
                    self.element(alias) == Alias::Direct
                } else {
                    alias != Alias::Detached
                }
            })
        })
    }

    // For private containers, remember which allocation sites a name can
    // denote. Rebinding a name drops the old site, but subslicing and
    // assigning another name keep the same storage.
    fn storage(&mut self, mut expr: Node) -> HashSet<Site> {
        loop {
            let base = match expr.kind() {
                "identifier" | "nil" if expr.kind() != "nil" || !self.predeclared_nil() => {
                    // A package binding can be declared in another file.
                    if let Some(slot) = self.bind(text(expr, self.source), false, None) {
                        if slot.storage.is_empty() {
                            slot.storage.insert(Site {
                                id: StorageId::Node(expr.id()),
                                spare: None,
                                shortened: false,
                            });
                        }
                        return slot.storage.clone();
                    }
                    None
                }
                "slice_expression" => {
                    let base = expr.child_by_field_name("operand");
                    if let Some(end) = expr.child_by_field_name("end")
                        && let Some(base) = base
                    {
                        // A full-length view with the same capacity preserves
                        // each branch's capacity, including a prior cap of zero.
                        let bound = self.call(end);
                        let full = matches!(bound.as_deref(), Some("len" | "cap"))
                            && go_args(end).first().is_some_and(|arg| {
                                text(*arg, self.source) == text(base, self.source)
                            });
                        if !full
                            || bound.as_deref() != Some("len")
                            || expr.child_by_field_name("capacity").is_some()
                        {
                            let shortened = !full && self.value(base, 0) == Some(Alias::Direct);
                            let spare = self.spare(expr);
                            return self
                                .storage(base)
                                .into_iter()
                                .map(|s| Site {
                                    id: s.id,
                                    spare,
                                    shortened: shortened || s.shortened,
                                })
                                .collect();
                        }
                    }
                    base
                }
                "type_conversion_expression"
                    if expr.child_by_field_name("type").is_some_and(|ty| {
                        matches!(ty.kind(), "map_type" | "slice_type" | "interface_type")
                    }) =>
                {
                    expr.child_by_field_name("operand")
                }
                "parenthesized_expression" => expr.named_child(0),
                "call_expression" => match self.call(expr).as_deref() {
                    Some("any" | "sort.IntSlice" | "sort.StringSlice" | "sort.Float64Slice") => {
                        go_args(expr).first().copied()
                    }
                    Some("append") => {
                        let args = go_args(expr);
                        if let Some(&dst) = args.first() {
                            let mut sites = self.storage(dst);
                            let fresh = Site {
                                id: StorageId::Node(expr.id()),
                                spare: None,
                                shortened: false,
                            };
                            let Some(count) = self.append_count(&args) else {
                                // A spread of unknown size can be empty or
                                // force growth. Keep capped views capped.
                                sites.insert(fresh);
                                return sites;
                            };
                            // Keep the capacity and right edge paired even
                            // when the same backing array has multiple views.
                            return sites
                                .into_iter()
                                .map(|s| match s.spare {
                                    Some(room) if count > room => fresh,
                                    Some(room) => Site {
                                        spare: Some(room - count),
                                        ..s
                                    },
                                    None => s,
                                })
                                .collect();
                        }
                        None
                    }
                    _ => None,
                },
                _ => None,
            };
            let Some(next) = base else {
                return HashSet::from([Site {
                    id: StorageId::Node(expr.id()),
                    spare: self.spare(expr),
                    shortened: false,
                }]);
            };
            expr = next;
        }
    }

    // A slot write and copy(dst, src) both transfer shared references
    // to the backing container. A later write may use any sibling name.
    fn store_rows(&mut self, sites: &HashSet<Site>) {
        if sites.is_empty() {
            return;
        }
        let ids = sites.iter().map(|s| s.id).collect::<HashSet<_>>();
        for slot in self.scopes.iter_mut().flat_map(|scope| scope.values_mut()) {
            if slot.storage.iter().any(|s| ids.contains(&s.id)) {
                slot.alias = slot.alias.max(Alias::Elements);
            }
        }
    }

    fn call(&self, expr: Node) -> Option<String> {
        if expr.kind() != "call_expression" {
            return None;
        }
        let f = expr.child_by_field_name("function")?;
        let name = |n| text(n, self.source);
        let visible = |s: &str| self.binding(s).is_none() && !self.context.names.contains(s);
        match f.kind() {
            "identifier" => {
                let key = name(f);
                (visible(key) && !self.imports.contains_key(key)).then(|| key.to_owned())
            }
            "selector_expression" => {
                let local = name(f.child_by_field_name("operand")?);
                if !visible(local) {
                    return None;
                }
                let package = match self.imports.get(local).map_or(local, String::as_str) {
                    "golang.org/x/exp/slices" => "slices",
                    "golang.org/x/exp/maps" => "maps",
                    path => path,
                };
                Some(format!(
                    "{package}.{}",
                    name(f.child_by_field_name("field")?)
                ))
            }
            _ => None,
        }
    }

    fn element(&self, alias: Alias) -> Alias {
        match alias {
            Alias::Direct if self.nested => Alias::Direct,
            Alias::Elements => Alias::Direct,
            _ => Alias::Detached,
        }
    }

    fn value(&self, expr: Node, depth: usize) -> Option<Alias> {
        use Alias::{Detached, Direct, Elements};
        if depth > 96 {
            return Some(Direct);
        }
        let value = |node| self.value(node, depth + 1);
        let shared = |node| value(node).is_some_and(|a| a != Detached);
        match expr.kind() {
            "identifier" => self.binding(text(expr, self.source)),
            "nil" => Some(Detached),
            "index_expression" => {
                value(expr.child_by_field_name("operand")?).map(|a| self.element(a))
            }
            "slice_expression" | "selector_expression" => {
                value(expr.child_by_field_name("operand")?)
            }
            "type_conversion_expression" => {
                let operand = value(expr.child_by_field_name("operand")?)?;
                match expr.child_by_field_name("type")?.kind() {
                    "slice_type" | "map_type" | "interface_type" => Some(operand),
                    // Conversion to an array copies the slots, not the rows.
                    "array_type" if self.element(operand) == Direct => Some(Elements),
                    "array_type" => Some(Detached),
                    _ => None,
                }
            }
            "literal_element" | "parenthesized_expression" | "variadic_argument" => {
                value(expr.named_child(0)?)
            }
            "keyed_element" => value(expr.child_by_field_name("value")?),
            "composite_literal" => value(expr.child_by_field_name("body")?),
            "literal_value" => Some(if go_items(expr).into_iter().any(shared) {
                Elements
            } else {
                Detached
            }),
            "call_expression" => {
                let args = go_args(expr);
                let first = args.first().copied().and_then(value);
                if self.array_value(expr) {
                    return Some(if first.is_some_and(|a| self.element(a) == Direct) {
                        Elements
                    } else {
                        Detached
                    });
                }
                match self.call(expr)?.as_str() {
                    "make" => Some(Detached),
                    // Boxing a slice or map for a type switch shares its backing storage.
                    "any" => first,
                    "sort.IntSlice" | "sort.StringSlice" | "sort.Float64Slice" | "sort.Reverse" => {
                        first
                    }
                    "slices.Clone" | "maps.Clone" => {
                        Some(if first.is_some_and(|a| self.element(a) == Direct) {
                            Elements
                        } else {
                            Detached
                        })
                    }
                    "append" => {
                        if first == Some(Direct) && !self.append_allocates(&args) {
                            Some(Direct)
                        } else if first.is_some_and(|a| self.element(a) == Direct)
                            || self.appended_rows(&args, depth)
                        {
                            Some(Elements)
                        } else {
                            Some(Detached)
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn writes_slot(&self, mut target: Node) -> bool {
        // In cp[0][1] the slot belongs to cp[0], which can still be
        // shared after cloning cp. The outer slot cp[0] belongs to cp.
        while matches!(
            target.kind(),
            "parenthesized_expression" | "selector_expression"
        ) {
            let Some(base) = target.named_child(0) else {
                return false;
            };
            target = base;
        }
        target.kind() == "index_expression"
            && target
                .child_by_field_name("operand")
                .and_then(|v| self.value(v, 0))
                == Some(Alias::Direct)
    }

    fn helper(&mut self, n: Node) -> bool {
        let Some(name) = self.call(n) else {
            return false;
        };
        if name == "append" {
            let args = go_args(n);
            // An unknown spread must add at least one item to write.
            let required = self.append_count(&args).unwrap_or(1);
            if let Some(&dst) = args.first()
                && required > 0
            {
                let mut sites = self.storage(dst);
                sites.retain(|s| s.spare.is_none_or(|room| room >= required));
                if sites.iter().any(|s| s.shortened) {
                    return true;
                }
                if self.appended_rows(&args, 0) {
                    self.store_rows(&sites);
                }
            }
            return false;
        }
        if !super::effects::GO_MUTATING_CALLS
            .iter()
            .any(|(_, f)| f.strip_suffix('(') == Some(name.as_str()))
        {
            return false;
        }
        let args = go_args(n);
        let Some(&dst) = args.first() else {
            return false;
        };
        if self.value(dst, 0) == Some(Alias::Direct) {
            return true;
        }
        // Copying references into a fresh container does not write the
        // source, but a subsequent write through a copied row can.
        if matches!(name.as_str(), "copy" | "maps.Copy")
            && args
                .get(1)
                .and_then(|src| self.value(*src, 0))
                .is_some_and(|a| self.element(a) == Alias::Direct)
        {
            let sites = self.storage(dst);
            self.store_rows(&sites);
        }
        false
    }

    fn assign(&mut self, n: Node, range_row: Option<Alias>) -> bool {
        let lhs = n
            .child_by_field_name("left")
            .map(go_items)
            .unwrap_or_else(|| n.children_by_field_name("name", &mut n.walk()).collect());
        let range = n.kind() == "range_clause";
        let receive = n.kind() == "receive_statement";
        let declaration = if range || receive {
            n.children(&mut n.walk()).any(|op| op.kind() == ":=")
        } else {
            n.kind() != "assignment_statement"
        };
        let right = n
            .child_by_field_name("right")
            .or_else(|| n.child_by_field_name("value"));
        let rhs = if receive {
            // The channel expression is not the received value. A new := name
            // starts detached in this arm. For =, retain a possible alias.
            Vec::new()
        } else if range {
            vec![Some(Alias::Detached), range_row]
        } else {
            right
                .map(go_items)
                .unwrap_or_default()
                .into_iter()
                .map(|r| self.value(r, 0))
                .collect()
        };
        // Resolve every RHS in the incoming state, then commit all bindings.
        if !declaration && lhs.iter().any(|id| self.writes_slot(*id)) {
            return true;
        }
        let declared_array = n
            .child_by_field_name("type")
            .is_some_and(|ty| array_type(ty, self.source, self.context, &self.local_types));
        let mut sources = right
            .filter(|_| !range && !receive)
            .map(go_items)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                if self.array_value(r) {
                    None
                } else {
                    Some(self.storage(r))
                }
            })
            .collect::<Vec<_>>();
        let mut transfers = HashSet::new();
        for (id, value) in lhs.iter().zip(&rhs) {
            if id.kind() == "index_expression"
                && value.is_some_and(|a| a != Alias::Detached)
                && let Some(dst) = id.child_by_field_name("operand")
            {
                transfers.extend(self.storage(dst));
            }
        }
        for (i, id) in lhs.into_iter().enumerate() {
            if matches!(id.kind(), "identifier" | "nil")
                && let Some(slot) = self.bind(
                    text(id, self.source),
                    declaration,
                    rhs.get(i).copied().flatten(),
                )
            {
                // Go copies array slots by value, preserving any shared
                // inner rows. A slice of the array still refers to its slots.
                if declared_array || matches!(sources.get(i), Some(None)) {
                    slot.array = true;
                    if slot.storage.is_empty() {
                        slot.storage.insert(Site {
                            id: StorageId::Node(id.id()),
                            spare: Some(0),
                            shortened: false,
                        });
                    } else if slot.alias == Alias::Elements {
                        transfers.extend(&slot.storage);
                    }
                } else if let Some(Some(sites)) = sources.get_mut(i) {
                    slot.storage = std::mem::take(sites);
                }
            }
        }
        self.store_rows(&transfers);
        false
    }

    // The current path stops at a jump. Save its bindings separately so
    // subsequent statements on other paths cannot overwrite them.
    fn jump(&mut self, n: Node) -> Flow {
        let label = go_items(n).first().map(|id| text(*id, self.source));
        let continuing = n.kind() == "continue_statement";
        let mut ancestors = std::iter::successors(n.parent(), |p| p.parent())
            .take_while(|p| p.kind() != "func_literal");
        let target = if n.kind() == "goto_statement" {
            ancestors
                .filter(|p| p.kind() == "statement_list")
                .find_map(|list| {
                    go_items(list).into_iter().find(|s| {
                        s.kind() == "labeled_statement"
                            && s.child_by_field_name("label").map(|l| text(l, self.source)) == label
                            && s.start_byte() > n.start_byte()
                    })
                })
        } else {
            ancestors.find(|s| {
                let applicable = s.kind() == "for_statement"
                    || (!continuing
                        && matches!(
                            s.kind(),
                            "expression_switch_statement"
                                | "type_switch_statement"
                                | "select_statement"
                        ));
                applicable
                    && label.is_none_or(|name| {
                        s.parent()
                            .and_then(|p| p.child_by_field_name("label"))
                            .is_some_and(|l| text(l, self.source) == name)
                    })
            })
        };
        // A backward goto can introduce an unstructured loop. Don't claim
        // a parameter is read-only if its reachable writes are unknown.
        let Some(target) = target else {
            return Flow::Write;
        };
        let saved = self
            .jumps
            .entry((target.id(), continuing))
            .or_insert_with(|| self.scopes.clone());
        join_aliases(saved, &self.scopes);
        Flow::Return
    }

    fn resume(&mut self, target: Node, continuing: bool, flow: Flow) -> Flow {
        let Some(mut saved) = self.jumps.remove(&(target.id(), continuing)) else {
            return flow;
        };
        if flow == Flow::Return {
            // Locals in the block that jumped have gone out of scope.
            saved.truncate(self.scopes.len());
            self.scopes = saved;
        } else {
            join_aliases(&mut self.scopes, &saved);
        }
        Flow::Next
    }

    fn visit(&mut self, n: Node, depth: usize) -> Flow {
        self.visit_node(n, depth, false)
    }

    fn visit_node(&mut self, n: Node, depth: usize, executing_defer: bool) -> Flow {
        // Bound work on deeply nested syntax or pathological nested loops.
        // Exhaustion conservatively keeps a possibly mutating parameter.
        if depth > 96 || self.remaining == 0 {
            return Flow::Write;
        }
        self.remaining -= 1;
        // A function literal already opened its parameter and result
        // scope. Its body shares that scope, just like a named function.
        let literal_body =
            n.kind() == "block" && n.parent().is_some_and(|p| p.kind() == "func_literal");
        let scope = !literal_body
            && matches!(
                n.kind(),
                "block"
                    | "if_statement"
                    | "for_statement"
                    | "func_literal"
                    | "expression_switch_statement"
                    | "type_switch_statement"
                    | "select_statement"
                    | "expression_case"
                    | "type_case"
                    | "default_case"
                    | "communication_case"
            );
        // A closure value doesn't execute on creation. An escaping or
        // deferred closure may run later, so retain the incoming state too.
        let closure = n.kind() == "func_literal";
        if closure
            && n.parent().and_then(|r| r.parent()).is_some_and(|a| {
                a.kind() == "assignment_statement"
                    && a.child_by_field_name("left")
                        .is_some_and(|l| text(l, self.source) == "_")
            })
        {
            return Flow::Next;
        }
        let immediate = closure
            && n.parent().is_some_and(|call| {
                call.child_by_field_name("function") == Some(n)
                    && !call
                        .parent()
                        .is_some_and(|p| matches!(p.kind(), "defer_statement" | "go_statement"))
            });
        let before = (closure && !immediate && !executing_defer).then(|| self.scopes.clone());
        let type_count = self.local_types.len();
        if scope {
            self.scopes.push(HashMap::new());
        }
        // A type-switch guard declares a separate variable in each clause,
        // including default. Resolve its value before shadowing the outer name.
        if matches!(n.kind(), "type_case" | "default_case")
            && let Some(guard) = n.parent().filter(|p| p.kind() == "type_switch_statement")
            && let Some(alias) = guard.child_by_field_name("alias")
        {
            let value = guard
                .child_by_field_name("value")
                .and_then(|v| self.value(v, 0));
            for id in go_items(alias)
                .into_iter()
                .filter(|id| id.kind() == "identifier")
            {
                let storage = guard.child_by_field_name("value").map(|v| self.storage(v));
                if let Some(slot) = self.bind(text(id, self.source), true, value)
                    && let Some(storage) = storage
                {
                    slot.storage = storage;
                }
            }
        }
        let mut result = self.step(n, depth + 1);
        if result != Flow::Write
            && matches!(
                n.kind(),
                "for_statement"
                    | "expression_switch_statement"
                    | "type_switch_statement"
                    | "select_statement"
            )
        {
            result = self.resume(n, false, result);
        }
        if scope {
            self.scopes.pop();
            self.local_types.truncate(type_count);
        }
        if let Some(incoming) = before {
            join_aliases(&mut self.scopes, &incoming);
        }
        result
    }

    // An explicit Go return assigns all named results before defers run.
    // The result lives in the function block even when a local shadows it.
    fn return_values(&mut self, n: Node) {
        let Some(scope) = self
            .deferred_exits
            .as_ref()
            .and_then(|s| s.len().checked_sub(1))
        else {
            return;
        };
        let Some(list) = go_items(n).first().copied() else {
            return; // A bare return uses the current named bindings.
        };
        let Some(result) = std::iter::successors(n.parent(), |p| p.parent())
            .find(|p| matches!(p.kind(), "func_literal" | "function_declaration"))
            .and_then(|f| f.child_by_field_name("result"))
            .filter(|r| r.kind() == "parameter_list")
        else {
            return;
        };
        let names: Vec<_> = go_items(result)
            .into_iter()
            .flat_map(|d| {
                d.children_by_field_name("name", &mut d.walk())
                    .map(|v| text(v, self.source))
                    .collect::<Vec<_>>()
            })
            .collect();
        let exprs = go_items(list);
        if exprs.len() != names.len() {
            return;
        }
        let values: Vec<_> = exprs
            .into_iter()
            .map(|expr| {
                let alias = if expr.kind() == "nil" {
                    Some(Alias::Detached)
                } else {
                    self.value(expr, 0)
                };
                (alias, self.storage(expr))
            })
            .collect();
        let mut transfers = HashSet::new();
        for (name, (alias, storage)) in names.into_iter().zip(values) {
            if let Some(slot) = self.scopes[scope].get_mut(name) {
                if let Some(alias) = alias {
                    slot.alias = alias;
                }
                if !slot.array {
                    slot.storage = storage;
                } else if slot.alias == Alias::Elements {
                    // Returning an array fills the named result's existing
                    // slots. Slices of that result observe the new rows.
                    transfers.extend(&slot.storage);
                }
            }
        }
        self.store_rows(&transfers);
    }

    // Evaluate each argument exactly once, before any formal can shadow
    // a caller name. Copies of arrays get fresh slots; slices retain theirs.
    fn invoke_literal(&mut self, call: Node, literal: Node, params: Node, depth: usize) -> Flow {
        let mut actuals = Vec::new();
        for arg in go_args(call) {
            if self.visit(arg, depth) == Flow::Write {
                return Flow::Write;
            }
            let spread = arg.kind() == "variadic_argument";
            let value = if spread {
                arg.named_child(0).unwrap_or(arg)
            } else {
                arg
            };
            let alias = self.value(value, 0).unwrap_or(Alias::Detached);
            let mut binding = Binding::new(alias, arg.id());
            binding.array = self.array_value(value);
            if !binding.array {
                binding.storage = self.storage(value);
            }
            actuals.push((binding, spread));
        }
        let mut actuals = actuals.into_iter();
        let mut formals = HashMap::new();
        for decl in go_items(params) {
            for name in decl.children_by_field_name("name", &mut decl.walk()) {
                let Some((mut slot, spread)) = actuals.next() else {
                    break;
                };
                // Explicit variadic arguments populate a fresh slice. A
                // spread instead hands the existing slice to the callee.
                if decl.kind() == "variadic_parameter_declaration" && !spread {
                    let shared = slot.alias != Alias::Detached
                        || actuals.any(|(b, _)| b.alias != Alias::Detached);
                    let alias = if shared {
                        Alias::Elements
                    } else {
                        Alias::Detached
                    };
                    slot = Binding::new(alias, name.id());
                }
                let id = text(name, self.source);
                if id != "_" {
                    formals.insert(id, slot);
                }
            }
        }
        let type_count = self.local_types.len();
        self.scopes.push(formals);
        let result = self.step(literal, depth + 1);
        self.scopes.pop();
        self.local_types.truncate(type_count);
        result
    }

    fn step(&mut self, n: Node, depth: usize) -> Flow {
        use Flow::*;
        if n.kind() == "statement_list" {
            let mut flow = Next;
            let mut deferred = Vec::new();
            let function_body = n.parent().and_then(|p| p.parent()).is_some_and(|outer| {
                matches!(outer.kind(), "func_literal" | "function_declaration")
            });
            // Preserve explicit return paths in invoked closures as well.
            let outer = function_body.then(|| {
                self.deferred_exits
                    .replace(vec![HashMap::new(); self.scopes.len()])
            });
            for child in go_items(n) {
                // A directly deferred, parameterless closure reads its
                // captures on exit. Explicit arguments, by contrast, run now.
                if function_body
                    && flow == Next
                    && child.kind() == "defer_statement"
                    && let Some(call) = go_items(child).into_iter().next()
                    && let Some(literal) = call.child_by_field_name("function")
                    && literal.kind() == "func_literal"
                    && go_args(call).is_empty()
                {
                    // Returns before this registration skip this defer.
                    let earlier = self
                        .deferred_exits
                        .replace(vec![HashMap::new(); self.scopes.len()]);
                    // Capture the set of declarations here, but read their
                    // final values at exit. A later local cannot shadow a
                    // builtin or import inside an earlier closure.
                    let visible: HashSet<_> = self
                        .scopes
                        .last()
                        .expect("function scope")
                        .keys()
                        .copied()
                        .collect();
                    deferred.push((literal, earlier, visible));
                    continue;
                }
                if child.kind() == "labeled_statement" {
                    flow = self.resume(child, false, flow);
                }
                if flow == Next {
                    flow = self.visit(child, depth);
                }
                if flow == Write {
                    break;
                }
            }
            if let Some(outer) = outer {
                // An early return can leave a captured variable pointing to
                // the caller even if the path that falls through rebinds it.
                if let Some(exits) = self.deferred_exits.take() {
                    join_aliases(&mut self.scopes, &exits);
                }
                self.deferred_exits = outer;
            }
            for (literal, earlier, visible) in deferred.into_iter().rev() {
                // The remaining defers were registered even earlier, and
                // the function scope is discarded once they finish.
                self.scopes
                    .last_mut()
                    .expect("function scope")
                    .retain(|name, _| visible.contains(name));
                if flow == Write || self.visit_node(literal, depth, true) == Write {
                    return Write;
                }
                if let Some(exits) = earlier {
                    join_aliases(&mut self.scopes, &exits);
                }
            }
            return flow;
        }
        if n.kind() == "if_statement" {
            for child in ["initializer", "condition"]
                .into_iter()
                .filter_map(|f| n.child_by_field_name(f))
            {
                if self.visit(child, depth) == Write {
                    return Write;
                }
            }
            // Each arm starts with the same incoming bindings. Only join
            // aliases at the exit, and leave out paths that returned.
            let incoming = self.scopes.clone();
            let yes = n
                .child_by_field_name("consequence")
                .map_or(Next, |v| self.visit(v, depth));
            if yes == Write {
                return Write;
            }
            let branch = std::mem::replace(&mut self.scopes, incoming);
            let no = n
                .child_by_field_name("alternative")
                .map_or(Next, |v| self.visit(v, depth));
            if no == Write {
                return Write;
            }
            if yes == Return {
                return no;
            }
            if no == Return {
                self.scopes = branch;
                return yes;
            }
            self.join_if(n.id(), branch);
            return if yes == no { yes } else { Next };
        }
        if matches!(
            n.kind(),
            "expression_switch_statement" | "type_switch_statement" | "select_statement"
        ) {
            // The initializer and tag run once. Arms see the same state
            // unless a Go fallthrough explicitly carries an earlier arm.
            let items = go_items(n);
            let first = items.partition_point(|c| {
                !matches!(
                    c.kind(),
                    "expression_case" | "type_case" | "communication_case" | "default_case"
                )
            });
            for &child in &items[..first] {
                if self.visit(child, depth) == Write {
                    return Write;
                }
            }
            let arms = &items[first..];
            let incoming = self.scopes.clone();
            let mut exits =
                (!arms.iter().any(|c| c.kind() == "default_case")).then(|| incoming.clone());
            let mut fallthrough = false;
            for &arm in arms {
                if fallthrough {
                    join_aliases(&mut self.scopes, &incoming);
                } else {
                    self.scopes.clone_from(&incoming);
                }
                let flow = self.visit(arm, depth);
                fallthrough = flow == Fallthrough;
                match flow {
                    Write => return Write,
                    Return | Fallthrough => continue,
                    Next => {
                        if let Some(ref mut joined) = exits {
                            join_aliases(joined, &self.scopes);
                        } else {
                            exits = Some(self.scopes.clone());
                        }
                    }
                }
            }
            let Some(exits) = exits else {
                return Return;
            };
            self.scopes = exits;
            return Next;
        }
        if n.kind() == "for_statement" {
            let Some(body) = n.child_by_field_name("body") else {
                return Next;
            };
            let clause = go_items(n).into_iter().find(|c| *c != body);
            let init = clause.and_then(|c| c.child_by_field_name("initializer"));
            let post = clause.and_then(|c| c.child_by_field_name("update"));
            let test = clause.and_then(|c| {
                if c.kind() == "for_clause" {
                    c.child_by_field_name("condition")
                } else {
                    Some(c)
                }
            });
            if init.is_some_and(|v| self.visit(v, depth) == Write) {
                return Write;
            }
            // A range loop evaluates its source once, before binding keys and
            // values. Rebinding the source in the body doesn't change that copy.
            let range = clause.filter(|c| c.kind() == "range_clause");
            let source = range.and_then(|c| c.child_by_field_name("right"));
            if source.is_some_and(|v| self.visit(v, depth) == Write) {
                return Write;
            }
            // A range copies an array's slots, but a captured slice or map
            // sees rows stored through any alias before the next iteration.
            const CAPTURE: &str = "<range>";
            if let Some(expr) = source {
                let alias = self.value(expr, 0).unwrap_or(Alias::Detached);
                let mut captured = Binding::new(alias, n.id());
                if !self.array_value(expr) {
                    captured.storage = self.storage(expr);
                }
                self.scopes
                    .last_mut()
                    .expect("for scope")
                    .insert(CAPTURE, captured);
            }
            loop {
                let mut head = self.scopes.clone();
                if let Some(range) = range {
                    let row = self.binding(CAPTURE).map(|v| self.element(v));
                    let left = range.child_by_field_name("left");
                    if left.is_some_and(|v| self.visit(v, depth) == Write)
                        || self.assign(range, row)
                    {
                        return Write;
                    }
                } else if test.is_some_and(|v| self.visit(v, depth) == Write) {
                    return Write;
                }
                let flow = self.visit(body, depth);
                if flow == Write {
                    return Write;
                }
                let flow = self.resume(n, true, flow);
                if flow == Return {
                    self.scopes = head;
                    break;
                }
                if post.is_some_and(|v| self.visit(v, depth) == Write) {
                    return Write;
                }
                let changed = join_aliases(&mut head, &self.scopes);
                self.scopes = head;
                if !changed {
                    break;
                }
            }
            return Next;
        }
        if n.kind() == "call_expression"
            && !n
                .parent()
                .is_some_and(|p| matches!(p.kind(), "defer_statement" | "go_statement"))
            && let Some(mut f) = n.child_by_field_name("function")
        {
            while f.kind() == "parenthesized_expression" {
                let Some(inner) = f.named_child(0) else { break };
                f = inner;
            }
            if f.kind() == "func_literal"
                && let Some(params) = f.child_by_field_name("parameters")
            {
                return self.invoke_literal(n, f, params, depth);
            }
        }
        // Visit call arguments and assignment RHSs before applying their
        // effects. In m = slices.Delete(m, 0, 1), the old m is mutated.
        for child in go_items(n) {
            let flow = self.visit(child, depth);
            if flow != Next {
                if n.kind() == "func_literal" && flow != Write {
                    return Next;
                }
                return flow;
            }
        }
        match n.kind() {
            "type_spec" | "type_alias" => {
                if let (Some(name), Some(ty)) =
                    (n.child_by_field_name("name"), n.child_by_field_name("type"))
                {
                    let array = array_type(ty, self.source, self.context, &self.local_types);
                    self.local_types
                        .push((text(name, self.source), name.start_byte(), array));
                }
                Next
            }
            "return_statement" => {
                self.return_values(n);
                if let Some(ref mut exits) = self.deferred_exits {
                    join_aliases(exits, &self.scopes);
                }
                Return
            }
            "break_statement" | "continue_statement" | "goto_statement" => self.jump(n),
            "fallthrough_statement" => Fallthrough,
            "receive_statement"
            | "short_var_declaration"
            | "assignment_statement"
            | "var_spec"
            | "parameter_declaration"
            | "variadic_parameter_declaration"
                if self.assign(n, None) =>
            {
                Write
            }
            "inc_statement" | "dec_statement"
                if n.named_child(0).is_some_and(|v| self.writes_slot(v)) =>
            {
                Write
            }
            "call_expression" if self.helper(n) => Write,
            _ => Next,
        }
    }
}

fn container_write(
    node: Node,
    source: &str,
    param: &str,
    imports: &HashMap<String, String>,
    context: &Declarations,
    nested: bool,
    seed: Alias,
) -> bool {
    let Some(body) = node.child_by_field_name("body") else {
        return false;
    };
    let mut params = HashMap::from([(param, Binding::new(seed, node.id()))]);
    for list in ["parameters", "result"]
        .into_iter()
        .filter_map(|k| node.child_by_field_name(k))
        .filter(|list| list.kind() == "parameter_list")
    {
        for decl in named_children(list) {
            let array = decl
                .child_by_field_name("type")
                .is_some_and(|ty| array_type(ty, source, context, &[]));
            for id in decl.children_by_field_name("name", &mut decl.walk()) {
                params
                    .entry(text(id, source))
                    .or_insert_with(|| Binding::new(Alias::Detached, id.id()))
                    .array = array;
            }
        }
    }
    let mut check = GoWrites {
        source,
        imports,
        context,
        nested,
        scopes: vec![HashMap::new(), params],
        local_types: Vec::new(),
        splits: HashMap::new(),
        jumps: HashMap::new(),
        deferred_exits: None,
        remaining: body.byte_range().len().saturating_mul(32),
    };
    // The function body shares its declaration scope with its parameters.
    check.step(body, 0) == Flow::Write
}

fn exports_in(path: &str, source: &str, root: Node, context: &Declarations) -> Vec<ExportedFn> {
    let aliases = &context.aliases;
    let imports = go_import_bindings(root, source);
    let mut out = Vec::new();
    for node in named_children(root) {
        if node.kind() != "function_declaration" {
            continue;
        }
        let name = node
            .child_by_field_name("name")
            .map(|n| text(n, source).to_string())
            .unwrap_or_default();
        if !name.starts_with(char::is_uppercase) {
            continue;
        }
        let mut blocker = None;
        if node.child_by_field_name("type_parameters").is_some() {
            blocker = Some("generic: Go instantiates it per type".to_string());
        }
        let mut params = Vec::new();
        if let Some(list) = node.child_by_field_name("parameters") {
            let declared = named_children(list)
                .into_iter()
                .filter(|p| p.kind() != "comment");
            for (i, p) in declared.enumerate() {
                if p.kind() == "variadic_parameter_declaration" {
                    blocker.get_or_insert_with(|| "is variadic".into());
                }
                let go_type = p
                    .child_by_field_name("type")
                    .map_or("", |t| text(t, source))
                    .to_string();
                let resolved = super::resolve_type_aliases(&go_type, aliases);
                let native_type = resolved
                    .as_ref()
                    .map_or_else(|_| go_type.clone(), |resolved| resolved.text.clone());
                let ts_type = match resolved {
                    Ok(resolved) => {
                        context
                            .signature_type(&resolved.text)
                            .unwrap_or_else(|reason| {
                                blocker.get_or_insert_with(|| {
                                    super::alias_mapping_reason(&resolved, reason, |target| {
                                        context.signature_type(target).err()
                                    })
                                });
                                "unknown".into()
                            })
                    }
                    Err(reason) => {
                        blocker.get_or_insert(reason);
                        "unknown".into()
                    }
                };
                let mut cursor = p.walk();
                let mut names: Vec<String> = p
                    .children_by_field_name("name", &mut cursor)
                    .map(|n| text(n, source).to_string())
                    .collect();
                if names.is_empty() {
                    names.push(format!("arg{i}"));
                }
                for n in names {
                    let n = if n == "_" {
                        format!("arg{}", params.len())
                    } else {
                        n
                    };
                    params.push(Param {
                        name: n,
                        ts_type: ts_type.clone(),
                        native_type: Some(native_type.clone()),
                        ..Default::default()
                    });
                }
            }
        }
        // Results: none, one type, or a list; a trailing `error` is the error channel.
        let mut results: Vec<String> = Vec::new();
        if let Some(r) = node.child_by_field_name("result") {
            if r.kind() == "parameter_list" {
                for p in named_children(r)
                    .into_iter()
                    .filter(|p| p.kind() != "comment")
                {
                    let t = p
                        .child_by_field_name("type")
                        .map_or("", |t| text(t, source))
                        .to_string();
                    let mut cursor = p.walk();
                    let count = p.children_by_field_name("name", &mut cursor).count().max(1);
                    results.extend(std::iter::repeat_n(t, count));
                }
            } else {
                results.push(text(r, source).to_string());
            }
        }
        let fallible = results.last().is_some_and(|r| {
            super::resolve_type_aliases(r, aliases)
                .is_ok_and(|resolved| resolved.text.trim() == "error")
        });
        if fallible {
            results.pop();
        }
        let mut dialect = Vec::new();
        let mut native_results = Vec::new();
        for r in &results {
            let resolved = super::resolve_type_aliases(r, aliases);
            native_results.push(
                resolved
                    .as_ref()
                    .map_or_else(|_| r.clone(), |resolved| resolved.text.clone()),
            );
            match resolved
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|resolved| {
                    context.signature_type(&resolved.text).map_err(|reason| {
                        super::alias_mapping_reason(resolved, reason, |target| {
                            context.signature_type(target).err()
                        })
                    })
                }) {
                Ok(t) => dialect.push(t),
                Err(reason) => {
                    blocker.get_or_insert(reason);
                    dialect.push("unknown".into());
                }
            }
        }
        let returns = match dialect.len() {
            0 => "void".to_string(),
            1 => dialect.remove(0),
            _ => format!("[{}]", dialect.join(", ")),
        };
        let signature = node.child_by_field_name("body").map_or_else(
            || text(node, source),
            |b| source[node.start_byte()..b.start_byte()].trim(),
        );
        if blocker.is_none() {
            let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
            blocker = super::effects::function_reason(super::Lang::Go, &names, text(node, source));
        }
        // The wire type T[] represents both slices and fixed arrays.
        // Only the Go underlying type tells us if an outer write is shared.
        let shared = |ty: &str| ty.starts_with("[]") || ty.starts_with("map[");
        let containers: Vec<_> = params
            .iter()
            .filter(|p| {
                p.native_type.as_deref().is_some_and(|ty| {
                    shared(ty)
                        || ((p.ts_type.ends_with("[]") || p.ts_type.starts_with("Record<"))
                            && super::resolve_type_aliases(ty, &context.wire)
                                .is_ok_and(|r| shared(&r.text)))
                })
            })
            .map(|p| p.name.as_str())
            .collect();
        let observed = super::effects::observed_go_export(&containers, text(node, source));
        let prints = observed.prints;
        let mut mutates = Vec::new();
        for p in &params {
            let shared_slots = containers.contains(&p.name.as_str());
            // Defined arrays may have no wire type at all. Resolve their
            // underlying item before deciding whether a row can be shared.
            let array_rows = !shared_slots
                && p.native_type.as_deref().is_some_and(|ty| {
                    super::resolve_type_aliases(ty, &context.wire).is_ok_and(|r| {
                        crate::codegen_go::fixed_array(&r.text)
                            .is_some_and(|(_, item)| shared(item.trim()))
                    })
                });
            let nested = array_rows
                || p.ts_type.matches("[]").count() + p.ts_type.matches("Record<").count() > 1;
            let seed = if array_rows {
                Alias::Elements
            } else {
                Alias::Direct
            };
            if observed.mutates.contains(&p.name)
                || ((nested || shared_slots)
                    && container_write(node, source, &p.name, &imports, context, nested, seed))
            {
                mutates.push(p.name.clone());
                // Copy-back cannot preserve aliases of nested containers.
                if nested {
                    blocker.get_or_insert_with(|| format!(
                        "mutates nested container `{}`, whose aliases cannot be preserved by copy-back", p.name));
                }
            }
        }
        out.push(ExportedFn {
            mutates,
            prints,
            name,
            file: path.to_string(),
            line: syntax::line(node),
            params,
            returns,
            native_return: Some(format!(
                "({}{})",
                native_results.join(", "),
                if fallible {
                    if results.is_empty() {
                        "error"
                    } else {
                        ", error"
                    }
                } else {
                    ""
                }
            )),
            prototype: Some(signature.split_whitespace().collect::<Vec<_>>().join(" ")),
            blocker,
            ..Default::default()
        });
    }
    out
}

/// The package clause of a Go file.
pub fn package_name(source: &str) -> Option<String> {
    let source = super::without_bom(source);
    let tree = syntax::parse(&language(), source)?;
    package_clause(tree.root_node(), source)
}

pub(crate) fn capture_points(
    source: &str,
    names: &[&str],
) -> HashMap<String, Result<(usize, Vec<String>), String>> {
    let stripped = super::without_bom(source);
    let offset = source.len() - stripped.len();
    let mut out = HashMap::new();
    let Some(tree) = syntax::parse(&language(), stripped) else {
        return out;
    };
    for decl in named_children(tree.root_node()) {
        if decl.kind() != "function_declaration" {
            continue;
        }
        let Some(name) = decl.child_by_field_name("name") else {
            continue;
        };
        let name = text(name, stripped);
        if !names.contains(&name) {
            continue;
        }
        let point = (|| {
            let body = decl
                .child_by_field_name("body")
                .ok_or("has no body in Go")?;
            let params = decl
                .child_by_field_name("parameters")
                .ok_or("has no parameter list")?;
            let mut found = Vec::new();
            for p in named_children(params) {
                match p.kind() {
                    "parameter_declaration" => {
                        let names: Vec<&str> = p
                            .children_by_field_name("name", &mut p.walk())
                            .map(|n| text(n, stripped))
                            .collect();
                        if names.is_empty() || names.contains(&"_") {
                            return Err("has an unnamed parameter".to_string());
                        }
                        found.extend(names.into_iter().map(str::to_string));
                    }
                    "variadic_parameter_declaration" => {
                        return Err("is variadic".to_string());
                    }
                    "comment" => {}
                    other => return Err(format!("has a parameter Go writes as {other}")),
                }
            }
            Ok((offset + body.start_byte() + 1, found))
        })();
        out.insert(name.to_string(), point);
    }
    out
}

fn package_clause(root: Node, source: &str) -> Option<String> {
    named_children(root)
        .into_iter()
        .find(|n| n.kind() == "package_clause")
        .and_then(|n| {
            named_children(n)
                .into_iter()
                .find(|c| c.kind() == "package_identifier")
        })
        .map(|n| text(n, source).to_string())
        .filter(|name| !name.is_empty())
}

/// Exported aliases and defined types used directly by the named functions' signatures, before
/// alias expansion and before a defined type is turned into its underlying type.
pub fn used_exported_aliases(sources: &[String], functions: &[String]) -> Vec<String> {
    let mut used = HashSet::new();
    let mut aliases = HashSet::new();
    for source in sources {
        let Some(tree) = syntax::parse(&language(), source) else {
            continue;
        };
        let root = tree.root_node();
        aliases.extend(
            type_aliases(root, source)
                .into_iter()
                .map(|alias| alias.name)
                .filter(|name| name.starts_with(char::is_uppercase)),
        );
        // A defined type must travel with the wrapper too: `func Lookup(id ID)` names `ID`, and
        // the generated package needs `type ID string` to compile.
        for decl in named_children(root)
            .into_iter()
            .filter(|n| n.kind() == "type_declaration")
        {
            for spec in named_children(decl)
                .into_iter()
                .filter(|n| n.kind() == "type_spec")
            {
                if spec.child_by_field_name("type_parameters").is_some() {
                    continue;
                }
                let Some(name) = spec.child_by_field_name("name") else {
                    continue;
                };
                let name = text(name, source).to_string();
                if name.starts_with(char::is_uppercase) {
                    aliases.insert(name);
                }
            }
        }
        for function in named_children(root)
            .into_iter()
            .filter(|node| node.kind() == "function_declaration")
        {
            let Some(name) = function.child_by_field_name("name") else {
                continue;
            };
            if !functions.iter().any(|wanted| wanted == text(name, source)) {
                continue;
            }
            for field in ["parameters", "result"] {
                let Some(signature) = function.child_by_field_name(field) else {
                    continue;
                };
                syntax::walk(signature, |node| {
                    if node.kind() != "type_identifier" {
                        return;
                    }
                    let name = text(node, source);
                    used.insert(name.to_owned());
                });
            }
        }
    }
    let mut used: Vec<_> = used.intersection(&aliases).cloned().collect();
    used.sort();
    used
}

/// The `type` declarations named `names`, as written, from the given sources.
pub fn type_decls(sources: &[String], names: &[String]) -> Vec<String> {
    fn dependencies(root: Node<'_>, source: &str) -> Vec<String> {
        let mut out = Vec::new();
        syntax::walk(root, |node| {
            if node.kind() != "type_identifier" {
                return;
            }
            let mut parent = node.parent();
            while let Some(ancestor) = parent {
                if ancestor.kind() == "qualified_type" {
                    return;
                }
                if ancestor.id() == root.id() {
                    break;
                }
                parent = ancestor.parent();
            }
            let name = text(node, source).to_string();
            if !out.contains(&name) {
                out.push(name);
            }
        });
        out
    }

    let mut declarations = Vec::new();
    for source in sources {
        let Some(tree) = syntax::parse(&language(), source) else {
            continue;
        };
        for decl in named_children(tree.root_node())
            .into_iter()
            .filter(|n| n.kind() == "type_declaration")
        {
            for spec in named_children(decl)
                .into_iter()
                .filter(|n| matches!(n.kind(), "type_spec" | "type_alias"))
            {
                let Some(name) = spec.child_by_field_name("name") else {
                    continue;
                };
                let dependencies = spec
                    .child_by_field_name("type")
                    .map_or_else(Vec::new, |node| dependencies(node, source));
                declarations.push((
                    text(name, source).to_string(),
                    dependencies,
                    format!("type {}", text(spec, source)),
                ));
            }
        }
    }
    let mut needed = names.to_vec();
    loop {
        let before = needed.len();
        for (name, dependencies, _) in &declarations {
            if !needed.contains(name) {
                continue;
            }
            for word in dependencies {
                if declarations
                    .iter()
                    .any(|(candidate, _, _)| candidate == word)
                    && !needed.iter().any(|candidate| candidate == word)
                {
                    needed.push(word.to_string());
                }
            }
        }
        if needed.len() == before {
            break;
        }
    }
    declarations
        .into_iter()
        .filter(|(name, _, _)| needed.contains(name))
        .map(|(_, _, declaration)| declaration)
        .collect()
}

/// The exported fields of struct type `name`: (field, Go type, JSON key). `None` when the type
/// is not a plain struct (embedded fields, a field JSON cannot carry, or not found).
pub fn struct_fields(sources: &[String], name: &str) -> Option<Vec<(String, String, String)>> {
    for source in sources {
        let Some(tree) = syntax::parse(&language(), source) else {
            continue;
        };
        for decl in named_children(tree.root_node())
            .into_iter()
            .filter(|n| n.kind() == "type_declaration")
        {
            for spec in named_children(decl)
                .into_iter()
                .filter(|n| n.kind() == "type_spec")
            {
                if spec.child_by_field_name("name").map(|n| text(n, source)) != Some(name) {
                    continue;
                }
                let ty = spec.child_by_field_name("type")?;
                if ty.kind() != "struct_type" {
                    return None;
                }
                let mut out = Vec::new();
                let mut ok = true;
                for n in direct_struct_fields(ty) {
                    let field_type = n
                        .child_by_field_name("type")
                        .map_or("", |t| text(t, source))
                        .to_string();
                    let tag = n.child_by_field_name("tag").map_or("", |t| text(t, source));
                    let (json, options) = json_tag(tag);
                    let mut cursor = n.walk();
                    let names: Vec<String> = n
                        .children_by_field_name("name", &mut cursor)
                        .map(|f| text(f, source).to_string())
                        .collect();
                    if names.is_empty() {
                        ok = false;
                    }
                    for field in names {
                        if field == "_" {
                            continue;
                        }
                        if hidden_field(&field, json.as_deref(), &options).is_some() {
                            ok = false;
                            continue;
                        }
                        let key = json
                            .clone()
                            .filter(|j| !j.is_empty())
                            .unwrap_or_else(|| field.clone());
                        if (options.iter().any(|option| option == "string")
                            && json_string_option_applies(&field_type))
                            || options.iter().any(|option| option == "omitzero")
                            || out.iter().any(|(_, _, seen)| seen == &key)
                        {
                            ok = false;
                        }
                        out.push((field, field_type.clone(), key));
                    }
                }
                return ok.then_some(out);
            }
        }
    }
    None
}

/// An exported package-level sentinel error variable (`var ErrNotFound = errors.New("not found")`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentinelError {
    pub name: String,
    /// The static error text when initialized with a string literal (`errors.New("...")` or
    /// format-free `fmt.Errorf("...")`), `None` when the text is computed at run time.
    pub message: Option<String>,
    /// Another exported sentinel in the same package that this variable aliases
    /// (`var ErrAlias = ErrBase` or `var ErrAlias error = ErrBase`).
    pub alias_of: Option<String>,
}

/// Exported sentinel error variables declared in the unit's Go source files.
pub fn sentinel_errors(sources: &[String]) -> Vec<SentinelError> {
    let mut out: Vec<SentinelError> = Vec::new();
    let mut pending_aliases: Vec<(String, String)> = Vec::new();
    for source in sources {
        let Some(tree) = syntax::parse(&language(), source) else {
            continue;
        };
        let root = tree.root_node();
        let imports = go_import_bindings(root, source);
        for node in named_children(root) {
            if node.kind() != "var_declaration" {
                continue;
            }
            for child in named_children(node) {
                if child.kind() == "var_spec" {
                    collect_var_spec(child, source, &imports, &mut out, &mut pending_aliases);
                } else if child.kind() == "var_spec_list" {
                    for spec in named_children(child) {
                        if spec.kind() == "var_spec" {
                            collect_var_spec(
                                spec,
                                source,
                                &imports,
                                &mut out,
                                &mut pending_aliases,
                            );
                        }
                    }
                }
            }
        }
    }
    // Resolve aliases whose target was declared later or in another file of the package.
    for (name, target) in pending_aliases {
        if out.iter().any(|s| s.name == name) {
            continue;
        }
        if let Some(base) = out.iter().find(|s| s.name == target).cloned() {
            out.push(SentinelError {
                name,
                message: base.message,
                alias_of: Some(target),
            });
        }
    }
    out
}

/// Maps local import identifiers (`errors`, `stderrors`, `fmt`, ...) to their import paths.
fn go_import_bindings(root: Node, source: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for node in named_children(root) {
        if node.kind() != "import_declaration" {
            continue;
        }
        for child in named_children(node) {
            if child.kind() == "import_spec" {
                record_import_spec(child, source, &mut out);
            } else if child.kind() == "import_spec_list" {
                for spec in named_children(child) {
                    if spec.kind() == "import_spec" {
                        record_import_spec(spec, source, &mut out);
                    }
                }
            }
        }
    }
    out
}

fn record_import_spec(spec: Node, source: &str, out: &mut HashMap<String, String>) {
    let Some(path_node) = spec.child_by_field_name("path") else {
        return;
    };
    let Some(path) = unquote_go_string(path_node, source) else {
        return;
    };
    let local = spec
        .child_by_field_name("name")
        .map(|n| text(n, source).trim().to_string())
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(&path).to_string());
    if local != "_" && local != "." && !local.is_empty() {
        out.insert(local, path);
    }
}

fn collect_var_spec(
    spec: Node,
    source: &str,
    imports: &HashMap<String, String>,
    out: &mut Vec<SentinelError>,
    pending_aliases: &mut Vec<(String, String)>,
) {
    let mut cursor = spec.walk();
    let names: Vec<&str> = spec
        .children_by_field_name("name", &mut cursor)
        .map(|n| text(n, source))
        .collect();
    let explicit_error = spec
        .child_by_field_name("type")
        .is_some_and(|t| text(t, source).trim() == "error");
    let values: Vec<Node> = spec
        .child_by_field_name("value")
        .map(named_children)
        .unwrap_or_default();
    let multi_result = explicit_error && values.len() == 1 && names.len() > 1;
    for (i, name) in names.into_iter().enumerate() {
        if !name.starts_with(char::is_uppercase) || out.iter().any(|s| s.name == name) {
            continue;
        }
        if multi_result {
            out.push(SentinelError {
                name: name.to_string(),
                message: None,
                alias_of: None,
            });
            continue;
        }
        let Some(&expr) = values.get(i) else {
            continue;
        };
        if expr.kind() == "identifier" {
            let target = text(expr, source).trim();
            if target.starts_with(char::is_uppercase) && target != name {
                if let Some(base) = out.iter().find(|s| s.name == target).cloned() {
                    out.push(SentinelError {
                        name: name.to_string(),
                        message: base.message,
                        alias_of: Some(target.to_string()),
                    });
                } else {
                    pending_aliases.push((name.to_string(), target.to_string()));
                }
                continue;
            }
        }
        if let Some(message) = error_initializer(expr, source, imports, explicit_error) {
            out.push(SentinelError {
                name: name.to_string(),
                message,
                alias_of: None,
            });
        }
    }
}

/// Returns `Some(static_message)` when `expr` constructs a sentinel error (`errors.New(...)`,
/// `fmt.Errorf(...)`, or an explicitly typed `var Err... error = ...`).
fn error_initializer(
    expr: Node,
    source: &str,
    imports: &HashMap<String, String>,
    explicit_error: bool,
) -> Option<Option<String>> {
    if expr.kind() == "call_expression" {
        let func = expr
            .child_by_field_name("function")
            .map(|n| text(n, source).trim())
            .unwrap_or_default();
        let args: Vec<Node> = expr
            .child_by_field_name("arguments")
            .map(named_children)
            .unwrap_or_default();
        if let Some((pkg_alias, fn_name)) = func.split_once('.') {
            let pkg_path = imports
                .get(pkg_alias.trim())
                .map(String::as_str)
                .unwrap_or(pkg_alias.trim());
            if pkg_path == "errors" && fn_name.trim() == "New" {
                let msg = args.first().and_then(|a| unquote_go_string(*a, source));
                return Some(msg);
            }
            if pkg_path == "fmt" && fn_name.trim() == "Errorf" {
                let msg = (args.len() == 1)
                    .then(|| unquote_go_string(args[0], source))
                    .flatten()
                    .filter(|s| !s.contains('%'));
                return Some(msg);
            }
        }
    }
    if explicit_error {
        return Some(None);
    }
    None
}

fn unquote_go_string(node: Node, source: &str) -> Option<String> {
    if !matches!(
        node.kind(),
        "raw_string_literal" | "interpreted_string_literal"
    ) {
        return None;
    }
    unquote_go_literal(text(node, source))
}

fn unquote_go_literal(raw: &str) -> Option<String> {
    match raw.as_bytes().first()? {
        b'`' => raw
            .strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .map(|s| s.replace('\r', "")),
        b'"' => {
            let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
            // Byte escapes can form one UTF-8 character together. Decode
            // them before checking text, while Unicode escapes are scalars.
            let mut out = Vec::with_capacity(inner.len());
            let mut bytes = inner.bytes();
            while let Some(b) = bytes.next() {
                if b != b'\\' {
                    out.push(b);
                    continue;
                }
                let escape = bytes.next()?;
                let mut digits = |count, base, start: u32| {
                    (0..count).try_fold(start, |v, _| {
                        let d = char::from(bytes.next()?).to_digit(base)?;
                        v.checked_mul(base)?.checked_add(d)
                    })
                };
                match escape {
                    b'\\' | b'"' => out.push(escape),
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(11),
                    b'x' => out.push(u8::try_from(digits(2, 16, 0)?).ok()?),
                    b'0'..=b'7' => {
                        out.push(u8::try_from(digits(2, 8, u32::from(escape - b'0'))?).ok()?)
                    }
                    b'u' | b'U' => {
                        let width = if escape == b'u' { 4 } else { 8 };
                        let ch = char::from_u32(digits(width, 16, 0)?)?;
                        out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    _ => return None,
                }
            }
            String::from_utf8(out).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_points_find_each_body_and_its_parameter_names() {
        let source = "\u{feff}package p\n\nfunc (t T) Pair(a int) int { return a }\n\n\
                      func Pair(a, b int, s string) (x interface{ M() }, err error) {\n\treturn\n}\n\n\
                      func Blank(_ int) {}\n\nfunc Many(xs ...int) {}\n\nfunc Empty() {}\n";
        let names = ["Pair", "Blank", "Many", "Empty", "Missing"];
        let points = capture_points(source, &names);
        let (at, params) = points["Pair"].clone().unwrap();
        assert_eq!(&source[at - 1..at + 1], "{\n");
        assert!(source[..at].ends_with("err error) {"));
        assert_eq!(params, ["a", "b", "s"]);
        let (at, params) = points["Empty"].clone().unwrap();
        assert_eq!(&source[at - 1..=at], "{}");
        assert!(params.is_empty());
        assert_eq!(
            points["Blank"].clone().unwrap_err(),
            "has an unnamed parameter"
        );
        assert_eq!(points["Many"].clone().unwrap_err(), "is variadic");
        assert!(!points.contains_key("Missing"));
    }

    #[test]
    fn escaped_go_paths() {
        assert_eq!(
            module_path(r#"module "example.test/quoted"//comment"#).as_deref(),
            Some("example.test/quoted")
        );
        let input = r#"module "example.test/\x71uoted"
require "test.invalid/\u0061" v1.0.0"#;
        assert_eq!(module_path(input).as_deref(), Some("example.test/quoted"));
        assert_eq!(requirements(input), ["test.invalid/a"]);
        assert_eq!(module_path(r#"module "bad\xZZ""#), None);
    }

    #[test]
    fn loose_go_files_are_not_owned_by_a_nested_module() {
        let scratch = crate::app::temp_dir("loose-go-module").unwrap();
        let root = scratch.join("fmt");
        let child = root.join("examples");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(root.join("main.go"), "package main\nfunc main() {}\n").unwrap();
        std::fs::write(child.join("go.mod"), "module example.com/samples\n").unwrap();
        std::fs::write(child.join("demo.go"), "package samples\n").unwrap();
        let workspace = discover(&root).unwrap();
        std::fs::remove_dir_all(scratch).unwrap();
        assert!(matches!(
            resolve("fmt", &HashMap::from([("main.go", 0)]), &workspace),
            super::super::Resolution::Stdlib
        ));
        let main = workspace
            .files
            .iter()
            .find(|file| file.path == "main.go")
            .unwrap();
        let demo = workspace
            .files
            .iter()
            .find(|file| file.path == "examples/demo.go")
            .unwrap();
        assert_eq!(workspace.packages[main.package].dir, "");
        assert_eq!(workspace.packages[demo.package].name, "example.com/samples");
    }

    #[test]
    fn target_probes_are_shared_and_retried_after_the_scope_ends() {
        let mut calls = 0;
        for success in [false, true, false] {
            let _scope = target_scope_with(|| {
                calls += 1;
                success.then(|| {
                    let mut context = BuildTarget::fallback();
                    context.tags.insert("test_probe_tag".into());
                    context
                })
            });
            let _workload = workload_tags(&[]);
            let first = target();
            for _ in 0..20 {
                let _nested = target_scope_with(|| panic!("probe was repeated"));
                assert_eq!(
                    host_applies("example.go", "//go:build test_probe_tag\npackage demo"),
                    success
                );
                assert!(Rc::ptr_eq(&first, &target()));
            }
        }
        assert_eq!(calls, 3);
    }

    #[test]
    fn comments_inside_codec_types_do_not_hide_the_method() {
        for method in [
            "func (ID) MarshalJSON() ([]/* note */byte, error) { return nil, nil }",
            "func (*ID) UnmarshalText(b []/* note */uint8) error { return nil }",
            "type Bytes = []/* note */byte\nfunc (ID) MarshalText() (Bytes, error) { return nil, nil }",
        ] {
            let source = format!(
                "package demo\ntype ID string\n{method}\nfunc Echo(id ID) ID {{ return id }}"
            );
            let out = exports("x.go", &source);
            assert!(
                out[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|why| why.contains("custom JSON")),
                "{method}"
            );
        }
    }

    #[test]
    fn builtin_and_library_calls_that_change_a_parameter_mutate_it() {
        for (param, call) in [
            ("m map[string]int", "delete(m, \"a\")"),
            ("m map[string]int", "clear(m)"),
            ("m map[string]int", "maps.Copy(m, defaults)"),
            ("m map[string]int", "maps.Insert(m, maps.All(defaults))"),
            ("m map[string]int", "maps.DeleteFunc(m, odd)"),
            ("m []int", "clear(m)"),
            ("m []int", "slices.SortStableFunc(m, cmp.Compare)"),
            ("m []int", "m = slices.Delete(m, 0, 1)"),
            ("m []int", "m = slices.DeleteFunc(m, odd)"),
            ("m []int", "m = slices.Compact(m)"),
            ("m []int", "m = slices.CompactFunc(m, equal)"),
        ] {
            let source = format!(
                "package demo\ntype Rows []int\nfunc F({param}) int {{ {call}; return len(m) }}"
            );
            assert_eq!(exports("x.go", &source)[0].mutates, ["m"], "{call}");
        }
        for body in [
            "kept := maps.Clone(m); delete(kept, \"a\"); return len(kept)",
            "kept := map[string]int{}; maps.Copy(kept, m); return len(kept)",
            "return cache.delete(m, \"a\")",
            "return undelete(m)",
        ] {
            let source = format!("package demo\nfunc F(m map[string]int) int {{ {body} }}");
            assert!(exports("x.go", &source)[0].mutates.is_empty(), "{body}");
        }
    }

    #[test]
    fn go_slice_adapters_and_range_destinations_keep_the_callers_storage() {
        let source = r#"package demo
import ("sort"; old "golang.org/x/exp/slices"; slices "example.com/slices")
func Experimental(m []int) { old.Sort(m) }
func Stable(m []int) { sort.Stable(sort.IntSlice(m)) }
func Strings(m []string) { sort.Sort(sort.StringSlice(m)) }
func Floats(m []float64) { a := sort.Float64Slice(m); sort.Sort(a) }
func Append(m []int) { q := append(m, 0); q[0] = 7 }
func RangeValue(m []int) { for _, m[0] = range []int{7} {} }
func RangeKey(m []int) { for m[0] = range []int{7} {} }
func Different(m []int) { slices.Sort(m) }
func Shadow(m []int) { append := func(_ []int, x int) []int { return []int{x} }; q := append(m, 0); q[0]++ }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 9);
        for f in &out[..7] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[7..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn copied_and_literal_rows_retain_nested_aliases_but_outer_writes_are_local() {
        let source = r#"package demo
import "maps"
func Literal(m [][]int) { m = [][]int{m[0]}; clear(m[0]) }
func Keyed(m map[string][]int) { m = map[string][]int{"b":m["a"]}; m["b"][0]++ }
func Map(m map[string][]int) { saved := m; m = make(map[string][]int); maps.Copy(m, saved); clear(m["row"]) }
func Slice(m [][]int) { dst := make([][]int, len(m)); copy(dst[:], m); dst[0][0]++ }
func Fresh(m [][]int) { m = [][]int{{1}}; clear(m[0]) }
func Outer(m [][]int) { dst := make([][]int, len(m)); copy(dst, m); clear(dst) }
func Scalar(m []int) { dst := make([]int, len(m)); copy(dst, m); dst[0]++ }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 7);
        for f in &out[..4] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container"))
            );
        }
        for f in &out[4..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn storing_a_shared_slot_marks_the_private_destination_and_its_aliases() {
        let source = r#"package demo
func Row(m [][]int) { dst := make([][]int,1); dst[0] = m[0]; clear(dst[0]) }
func Map(m map[string][]int) { dst := map[string][]int{}; sibling := dst; dst["a"] = m["row"]; sibling["a"][0]++ }
func Slice(m [][]int) { dst := make([][]int,1); sibling := dst[:]; sibling[0] = m[0]; clear(dst[0]) }
func Parallel(m [][]int) { dst := make([][]int,1); var sibling [][]int; sibling, dst[0] = dst, m[0]; clear(sibling[0]) }
func StoreOnly(m [][]int) { dst := make([][]int,1); dst[0] = m[0]; clear(dst) }
func Rebound(m [][]int) { dst := make([][]int,1); other := dst; dst = make([][]int,1); other[0] = m[0]; clear(dst[0]) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 6);
        for f in &out[..4] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container")),
                "{}",
                f.name
            );
        }
        for f in &out[4..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn copying_rows_tracks_destination_storage_across_aliases_and_branches() {
        let source = r#"package demo
import "maps"
var cache = make([][]int,1)
func Global(m [][]int) { sibling := cache; copy(cache,m); clear(sibling[0]) }
func Map(m map[string][]int) { saved := m; m = make(map[string][]int); dst := m; maps.Copy(dst,saved); clear(m["row"]) }
func Slice(m [][]int) { dst := make([][]int,1); a := dst; b := dst[:]; copy(a[:],m); clear(b[0]) }
func Maybe(m [][]int, yes bool) { a := make([][]int,1); b := make([][]int,1); if yes { b = a }; copy(b,m); clear(a[0]) }
func Private(m [][]int) { dst := make([][]int,1); sibling := dst; copy(dst,m); clear(sibling) }
func Scalar(m []int) { dst := make([]int,1); sibling := dst; copy(dst,m); sibling[0]++ }
func Shadow(m [][]int) { dst := make([][]int,1); { dst := make([][]int,1); copy(dst,m) }; clear(dst[0]) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 7);
        for f in &out[..4] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container")),
                "{}",
                f.name
            );
        }
        for f in &out[4..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn only_same_path_storage_aliases_share_copied_rows() {
        let source = r#"package demo
func Exclusive(m [][]int, b bool) {
    a, dst, sibling := make([][]int,1), make([][]int,1), make([][]int,1)
    if b { dst = a } else { sibling = a }
    copy(dst,m); clear(sibling[0])
}
func Swap(m [][]int, b bool) {
    dst, sibling := make([][]int,1), make([][]int,1)
    if b { dst, sibling = sibling, dst }
    copy(dst,m); clear(sibling[0])
}
func Together(m [][]int, b bool) {
    a, dst, sibling := make([][]int,1), make([][]int,1), make([][]int,1)
    if b { dst = a; sibling = a[:] }
    copy(dst,m); clear(sibling[0])
}
func Common(m [][]int, b bool) {
    a, dst, sibling := make([][]int,1), make([][]int,1), make([][]int,1)
    if b { dst = a } else { sibling = a }
    copy(dst,m); clear(a[0])
}
func AcrossIterations(m [][]int, flags []bool) {
    a, dst, sibling := make([][]int,1), make([][]int,1), make([][]int,1)
    for _, b := range flags { if b { dst = a } else { sibling = a } }
    copy(dst,m); clear(sibling[0])
}
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 5);
        for f in &out[..2] {
            assert!(f.mutates.is_empty() && f.blocker.is_none(), "{}", f.name);
        }
        for f in &out[2..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn conditional_bindings_merge_at_the_join_and_loop_post_follows_the_body() {
        let source = r#"package demo
import "slices"
func Sibling(m [][]int, b bool) { q := [][]int{{1}}; if b { q = slices.Clone(m) } else { clear(q[0]) } }
func Returned(m [][]int, b bool) { q := [][]int{{1}}; if b { q = slices.Clone(m); return }; clear(q[0]) }
func Joined(m [][]int, b bool) { q := [][]int{{1}}; if b { q = slices.Clone(m) }; clear(q[0]) }
func Again(m []int) { saved := m; m = []int{0}; for i := 0; i < 2; i++ { m[0] = 7; m = saved } }
func Post(m []int) { for i := 0; i < 1; m = []int{0} { m[0] = 7; i++ } }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 5);
        for f in &out[..2] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
        for f in &out[2..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn loop_exits_keep_aliases_that_the_rest_of_the_body_resets() {
        let source = r#"package demo
func Break(m []int, b bool) { q := []int{0}; for i:=0; i<2; i++ { if b { q=m; break }; q=[]int{0} }; q[0]++ }
func Next(m []int, b bool) { q := []int{0}; for i:=0; i<2; i++ { if b { q=m; continue }; q=[]int{0} }; clear(q) }
func Label(m []int, b bool) { q := []int{0}; Out: for i:=0; i<2; i++ { switch {case b: q=m; break Out}; q=[]int{0} }; clear(q) }
func Local(m []int, b bool) { q := []int{0}; for i:=0; i<2; i++ { if b { q=[]int{1}; break }; q=m; q=[]int{2} }; q[0]++ }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        assert!(out[3].mutates.is_empty());
    }

    #[test]
    fn invoked_literals_bind_arguments_in_the_callers_scope() {
        let src = r#"package demo
func Same(m []int) { func(m []int) { m[0] = 7 }(m) }
func Group(m []int) { func(m, x []int) { clear(x) }(nil, m) }
func Rename(m []int) { (func(q []int) { q[0]++ })(m[:]) }
func Argument(m []int) { func(x int) { m=nil }(copy(m, []int{7})) }
func Spread(m []int) { func(xs ...int) { clear(xs) }(m...) }
func Rows(m [][]int) { q:=make([][]int,1); func(x [][]int){ x[0]=m[0] }(q); clear(q[0]) }
func Private(m []int) { func(m []int) { m[0] = 7 }([]int{0}) }
func First(m []int) { func(m, x []int) { clear(m) }(nil, m) }
func Variadic(m []int) { func(xs ...[]int) { clear(xs) }(m) }
func Array(m [][]int) { q:=[1][]int{}; func(x [1][]int){ x[0]=m[0] }(q); clear(q[0]) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 10);
        for f in &out[..6] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[6..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn creating_a_closure_does_not_execute_its_rebindings() {
        let source = r#"package demo
func Discard(m []int) { _ = func() { m = []int{0} }; m[0]++ }
func Invoke(m []int) { func() { clear(m) }() }
func Later(m []int) { defer func() { m = []int{0} }(); m[0]++ }
func Direct(m []int) { func() { m = []int{0} }(); clear(m) }
func Unused(m []int) { _ = func() { m[0]++ } }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 5);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[3..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn deferred_closure_reads_the_binding_at_return() {
        let source = r#"package demo
func Late(m []int) { q := []int{1}; defer func(){ clear(q) }(); q = m }
func Early(m []int) { q := m; defer func(){ clear(q) }(); q = []int{1} }
func Exit(m []int, b bool) { q := m; defer func(){ clear(q) }(); if b { return }; q = []int{1} }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].mutates, ["m"]);
        assert!(out[1].mutates.is_empty());
        assert_eq!(out[2].mutates, ["m"]);
    }

    #[test]
    fn nested_append_consumes_capacity_before_the_next_write() {
        let src = r#"package demo
func Grows(m [][]int) { b:=make([][]int,3); a:=b[:1:2]; _=append(append(a,[]int{1}),m[0]); clear(b[2]) }
func Named(m [][]int) { b:=make([][]int,3); a:=b[:1:2]; c:=append(a,[]int{1}); _=append(c,m[0]); clear(b[2]) }
func Reuses(m [][]int) { b:=make([][]int,3); a:=b[:1:3]; _=append(append(a,[]int{1}),m[0]); clear(b[2]) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 3);
        assert!(out[0].mutates.is_empty());
        assert!(out[1].mutates.is_empty());
        assert_eq!(out[2].mutates, ["m"]);
        assert!(
            out[2]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("nested container"))
        );
    }

    #[test]
    fn append_reports_only_writes_that_can_reach_visible_slots() {
        let src = r#"package demo
func Truncate(m []int) { _=append(m[:0],7) }
func Alias(m []int) { q:=m[:1]; _=append(q,7) }
func Rebind(m []int) { m=m[:0]; _=append(m,7) }
func Full(m []int) { _=append(m,7) }
func Capped(m []int) { _=append(m[:0:0],7) }
func Tail(m []int) { _=append(m[1:],7) }
func Len(m []int) { _=append(m[:len(m)],7) }
func Empty(m []int) { _=append(m[:0], []int{}...) }
func EmptyView(m []int) { _=append(m[:0], m[:0]...) }
func Restored(m []int) { q:=m[:0]; _=append(q[:cap(q)],7) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 10);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[3..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn spread_nil_is_empty_only_when_predeclared() {
        let src = r#"package demo
func Spread(m []int) { _=append(m[:0],nil...) }
func Local(m []int) { var nil=[]int{7}; _=append(m[:0],nil...) }
func Other(m []int,x []int) { _=append(m[:0],x...) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 3);
        assert!(out[0].mutates.is_empty());
        assert_eq!(out[1].mutates, ["m"]);
        assert_eq!(out[2].mutates, ["m"]);
        let out = exports_with_sources("x.go", src, &["package demo\nvar nil = []int{7}\n"]);
        assert_eq!(out[0].mutates, ["m"]);
    }

    #[test]
    fn sort_conversions_keep_the_slice_view_and_capacity() {
        let src = r#"package demo
import ("sort"; "slices")
func Int(m []int) { q:=m[:0]; r:=sort.IntSlice(q); _=append(r,7) }
func String(m []string) { _=append(sort.StringSlice(m[:0]),"a") }
func Float(m []float64) { r:=sort.Float64Slice(m[:0]); _=append(r,1.5) }
func Capped(m []int) { r:=sort.IntSlice(m[:0:0]); _=append(r,7) }
func Clone(m []int) { r:=slices.Clone(m[:0]); _=append(r,7) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 5);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[3..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn append_must_reuse_the_same_site_that_can_expose_the_write() {
        let src = r#"package demo
func Capped(m [][]int,b bool) { q:=m[:0:0]; if b { q=m }; _=append(q,[]int{7}) }
func Alias(m [][]int,b bool) { q:=m[:0:0]; if b { q=m }; saved:=q[:]; _=append(saved,[]int{7}) }
func Separate(m [][]int,b bool) { a:=make([][]int,1); q:=a[:0:0]; if b { q=make([][]int,0,1) }; _=append(q,m[0]); clear(a[0]) }
func Spread(m [][]int,x [][]int) { q:=append(m[:0:0],x...); _=append(q,[]int{7}) }
func Uncapped(m [][]int,b bool) { q:=m[:0]; if b { q=m }; _=append(q,[]int{7}) }
func Shared(m [][]int,b bool) { a:=make([][]int,1); q:=a[:0:1]; if b { q=make([][]int,0,1) }; _=append(q,m[0]); clear(a[0]) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 6);
        for f in &out[..4] {
            assert!(f.mutates.is_empty(), "{}", f.name);
            assert_eq!(f.blocker, None, "{}", f.name);
        }
        for f in &out[4..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn append_transfers_rows_to_existing_views_only_when_capacity_permits() {
        let src = r#"package demo
func Reused(m [][]int) { a:=make([][]int,1,2); b:=a[:2]; _=append(a,m[0]); clear(b[1]) }
func Spread(m [][]int) { a:=make([][]int,1,2); b:=a[:2]; _=append(a,m...); clear(b[1]) }
func Grown(m [][]int) { a:=make([][]int,1); q:=append(a,m[0]); clear(q[1]) }
func Capped(m [][]int) { a:=make([][]int,1,2); b:=a[:2]; _=append(a[:1:1],m[0]); clear(b[1]) }
func Full(m [][]int) { a:=[][]int{{1}}; b:=a; _=append(a,m[0]); clear(b[0]) }
func TooMany(m [][]int) { a:=make([][]int,1,2); b:=a[:2]; _=append(a,m[0],m[1]); clear(b[1]) }
func Fresh(m [][]int) { a:=make([][]int,1); b:=append(a,[]int{1}); b[0]=m[0]; clear(a[0]) }
func Shadow(m [][]int) { append:=func(a [][]int,b []int) [][]int { return nil }; a:=make([][]int,1,2); b:=a[:2]; _=append(a,m[0]); clear(b[1]) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 8);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container")),
                "{}",
                f.name
            );
        }
        for f in &out[3..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn range_resolves_local_types_before_package_namesakes() {
        let src = r#"package demo
type Rows = [2][]int
type List = [][]int
func Local(m [][]int) {
    type Rows [][]int
    q := Rows{{1},{2}}
    for i,row := range q { clear(row); if i == 0 { q[1] = m[0] } }
}
func Alias(m [][]int) {
    type (Rows = [][]int; View = Rows)
    var q View = View{{1},{2}}
    for _,row := range q { clear(row); q[1] = m[0] }
}
func Array(m [][]int) {
    type List [2][]int
    q := List{{1},{2}}
    for _,row := range q { clear(row); q[1] = m[0] }
}
func Outer(m [][]int) {
    { type Rows [][]int; _ = Rows{} }
    q := Rows{{1},{2}}
    for _,row := range q { clear(row); q[1] = m[0] }
}
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 4);
        for f in &out[..2] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container")),
                "{}",
                f.name
            );
        }
        for f in &out[2..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn range_reads_each_row_from_the_captured_backing_storage() {
        let src = r#"package demo
func Later(m [][]int){ q:=[][]int{{1},{2}}; for i,row:=range q {clear(row); if i==0 {q[1]=m[0]}} }
func Via(m [][]int){ q:=[][]int{{1},{2}}; other:=q; for _,row:=range q {clear(row); q=nil; other[1]=m[0]} }
func View(m [][]int){ q:=[2][]int{{1},{2}}; for _,row:=range q[:] {clear(row); q[1]=m[0]} }
func Rebound(m [][]int){ q:=[][]int{{1},{2}}; for _,row:=range q {clear(row); q=m} }
func Copied(m [][]int){ q:=[2][]int{{1},{2}}; for _,row:=range q {clear(row); q[1]=m[0]} }
func Array(m [][]int){ var a [1][]int; b:=a; a[0]=m[0]; clear(b[0]) }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 6);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container")),
                "{}",
                f.name
            );
        }
        for f in &out[3..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn deferred_captures_use_lexical_names_and_their_exit_values() {
        let src = r#"package demo
import "sort"
func Late(m [][]int) { defer func(){copy(m, [][]int{{7}})}(); copy:=func([][]int,[][]int){}; _=copy }
func Before(m [][]int) { copy:=func([][]int,[][]int){}; defer func(){copy(m, [][]int{{7}})}() }
func Import(m []int) { defer func(){sort.Ints(m)}(); sort:=0; _=sort }
func Bound(m []int) { v:=[]int{0}; defer func(){clear(v)}(); v=m; clear:=func([]int){}; _=clear }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 4);
        for (i, f) in out.iter().enumerate() {
            assert_eq!(!f.mutates.is_empty(), i != 1, "{}", f.name);
        }
        assert!(
            out[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("nested container"))
        );
    }

    #[test]
    fn deferred_rebindings_run_in_reverse_registration_order() {
        let source = r#"package demo
func Replaced(m [][]int) { q := [][]int{{1}}; defer func(){ clear(q[0]) }(); defer func(){ q = [][]int{{2}} }(); q = m }
func Reversed(m [][]int) { q := [][]int{{1}}; defer func(){ q = [][]int{{2}} }(); defer func(){ clear(q[0]) }(); q = m }
func Early(m [][]int,b bool) { q := m; defer func(){ clear(q[0]) }(); if b { return }; defer func(){ q = [][]int{{1}} }() }
func Conditional(m [][]int,b bool) { q := m; defer func(){ clear(q[0]) }(); defer func(){ if b { return }; q = [][]int{{1}} }() }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        assert!(out[0].mutates.is_empty());
        assert_eq!(out[0].blocker, None);
        for f in &out[1..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn array_assignments_copy_slots_but_retain_shared_rows() {
        let source = r#"package demo
type Grid [1][]int
type Cells = Grid
func Array(m [][]int) { a := [1][]int{{1}}; b := a; b[0] = m[0]; clear(a[0]) }
func Named(m [][]int) { a := Cells{{1}}; b := a; c:=b; c[0] = m[0]; clear(b[0]) }
func Declared(m [][]int) { var a Grid; b := a; b[0] = m[0]; clear(a[0]) }
func Slice(m [][]int) { a := [][]int{{1}}; b := a; b[0] = m[0]; clear(a[0]) }
func View(m [][]int) { a := [1][]int{{1}}; b := a[:]; b[0] = m[0]; clear(a[0]) }
func Inner(m [][]int) { a := Grid{m[0]}; b := a; clear(b[0]) }
func Before(m [][]int) { a := Grid{}; b := a[:]; a = Grid{m[0]}; clear(b[0]) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 7);
        for f in &out[..3] {
            assert!(f.mutates.is_empty(), "{}", f.name);
            assert_eq!(f.blocker, None, "{}", f.name);
        }
        for f in &out[3..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn invoked_literals_assign_named_results_in_the_function_scope() {
        let source = r#"package demo
func Invoke(m []int) int { func() (q []int) { defer func(){clear(q)}(); return m }(); return 1 }
func Local(m []int) int { func() (q []int) { defer func(){clear(q)}(); return []int{1} }(); return 1 }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].mutates, ["m"]);
        assert!(out[1].mutates.is_empty());
    }

    #[test]
    fn explicit_array_returns_update_existing_views_but_leave_copies_alone() {
        let src = r#"package demo
func View(m [][]int) (q [1][]int) { b := q[:]; defer func(){ clear(b[0]) }(); return [1][]int{m[0]} }
func Copy(m [][]int) (q [1][]int) { a := q; b := a[:]; defer func(){ clear(b[0]) }(); return [1][]int{m[0]} }
func Private(m [][]int) (q [1][]int) { b := q[:]; defer func(){ clear(b[0]) }(); return [1][]int{{1}} }
"#;
        let out = exports("x.go", src);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].mutates, ["m"]);
        for f in &out[1..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn explicit_return_assigns_named_results_before_running_defers() {
        let source = r#"package demo
func Result(m []int) (q []int) { defer func(){ clear(q); q=[]int{9} }(); return m }
func Swap(m []int) (p,q []int) { defer func(){clear(q)}(); p = m; return q,p }
func Block(m []int, b bool) (q []int) { defer func(){clear(q)}(); if b { q := m; return q }; return nil }
func Bare(m []int) (q []int) { defer func(){clear(q)}(); q = m; return }
func Local(m []int) (q []int) { defer func(){clear(q)}(); q=m; return []int{7} }
func Nil(m []int) (q []int) { defer func(){clear(q)}(); q=m; return nil }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 6);
        for (i, f) in out.iter().enumerate() {
            assert_eq!(!f.mutates.is_empty(), i < 4, "{}", f.name);
        }
    }

    #[test]
    fn forward_goto_preserves_bindings_at_the_reachable_label() {
        let source = r#"package demo
import "sort"
func Jump(m []int, b bool) { if b { goto Apply }; return; Apply: sort.Ints(m) }
func Via(m []int, b bool) { q := []int{}; if b { q=m; goto Apply }; q=nil; Apply: clear(q) }
func Read(m []int, b bool) int { if b { goto Read }; return 0; Read: return len(m) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 3);
        for f in &out[..2] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        assert!(out[2].mutates.is_empty());
    }

    #[test]
    fn switch_and_select_keep_case_returns_and_bindings_local() {
        let source = r#"package demo
func Returned(m []int, n int) { switch n { case 0: return }; m[0]++ }
func Broken(m []int, n int) { switch n { case 0: break }; clear(m) }
func Sibling(m []int, n int) { a := m; switch n { case 0: a = nil; case 1: a[0]++ } }
func Selected(m []int) { ch := make(chan int); select { case <-ch: return; default: }; clear(m) }
func Through(m []int, n int) { a := []int{1}; switch n { case 0: a = m; fallthrough; case 1: a[0]++ } }
func Separate(m []int, n int) { a := []int{1}; switch n { case 0: a = m; case 1: a[0]++ } }
func Exits(m []int, n int) { switch n { case 0: return; default: return }; clear(m) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 7);
        for f in &out[..5] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        for f in &out[5..] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn type_switch_and_select_declarations_shadow_only_inside_the_arm() {
        let source = r#"package demo
func TypeShadow(m []int) { var x any = []int{3}; switch m := x.(type) { case []int: clear(m) } }
func RecvShadow(m []int) { c := make(chan []int, 1); c <- []int{3}; select { case m := <-c: clear(m) } }
func Nested(m [][]int) { c := make(chan [][]int); select { case m, ok := <-c: if ok { clear(m[0]) }; default: } }
func TypeAfter(m []int) { var x any; switch m := x.(type) { default: m = nil; _ = m }; clear(m) }
func RecvAfter(m []int) { c := make(chan []int, 1); c <- nil; select { case m := <-c: m = nil; _ = m }; clear(m) }
func RecvSibling(m []int) { c := make(chan []int); select { case m := <-c: clear(m); default: clear(m) } }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 6);
        for f in &out[..3] {
            assert!(f.mutates.is_empty(), "{}", f.name);
            assert_eq!(f.blocker, None, "{}", f.name);
        }
        for f in &out[3..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn type_switch_and_receive_keep_real_parameter_writes() {
        let source = r#"package demo
func Bound(m []int) { var x any = m; switch m := x.(type) { case []int: clear(m) } }
func Guard(m []int) { switch m := any(m).(type) { case []int: clear(m) } }
func Boxed(m []int) { switch a := interface{}(m).(type) { case []int: clear(a) } }
func Rebound(m []int) { saved := m; c := make(chan []int, 1); c <- nil; select { case m := <-c: m = saved; clear(m) } }
func Indexed(m []int) { c := make(chan int, 1); c <- 3; select { case m[0] = <-c: } }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 5);
        for f in out {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn standalone_snippet_scanners_keep_recognizing_go_helpers() {
        let params = [Param {
            name: "m".into(),
            native_type: Some("[]int".into()),
            ts_type: "int[]".into(),
            ..Default::default()
        }];
        let go = crate::lang::Lang::Go;
        for code in ["sort.Ints(m)", "clear(m)"] {
            assert_eq!(
                crate::ts::exports::observed_effects(go, &params, code).0,
                ["m"]
            );
            assert_eq!(
                crate::lang::effects::observed(go, &["m"], code).mutates,
                ["m"]
            );
        }
    }

    #[test]
    fn mutating_calls_follow_rebindings_after_the_rhs_only() {
        let source = r#"package demo
import (
    "maps"
    s "slices"
)
func Cloned(m map[string][]int) int {
    m = maps.Clone(m)
    maps.Copy(m, map[string][]int{"a": {1}})
    clear(m)
    return len(m)
}
func Local(m map[string]int) { m = make(map[string]int); delete(m, "key") }
func Shadow(m []int) { if len(m)>0 { m := s.Clone(m); s.Reverse(m) } }
func AfterShadow(m []int) { if len(m)>0 { m := s.Clone(m); clear(m) }; clear(m) }
func Before(m map[string]int) { delete(m, "key"); m = maps.Clone(m) }
func Original(m []int) { m = s.Delete(m, 0, 1) }
func Alias(m map[string]int) { saved := m; m = maps.Clone(m); clear(saved) }
func Maybe(m []int) { if len(m)>2 { m = s.Clone(m) }; clear(m) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 8);
        for f in &out[..3] {
            assert!(f.mutates.is_empty(), "{}", f.name);
            assert_eq!(f.blocker, None, "{}", f.name);
        }
        for f in &out[3..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn a_clone_still_shares_its_nested_values_and_a_short_declaration_can_reassign() {
        let source = r#"package demo
import ("maps"; "slices")
func Nested(m map[string][]int) { m = maps.Clone(m); clear(m["row"]) }
func NestedAlias(m [][]int) { cp := slices.Clone(m); item := cp[0]; slices.Reverse(item) }
func NestedRange(m [][]int) { for _, row := range slices.Clone(m) { clear(row) } }
func Outer(m [][]int) { m = slices.Clone(m); clear(m) }
func SameScope(m []int) { m, n := append(m, 1), len(m); clear(m[:n]) }
func NewScope(m []int) { { m, n := slices.Clone(m), len(m); clear(m[:n]) } }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 6);
        for f in &out[..3] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("nested container"))
            );
        }
        assert!(out[3].mutates.is_empty());
        assert_eq!(out[4].mutates, ["m"]);
        assert!(out[5].mutates.is_empty());
    }

    #[test]
    fn cloned_outer_slots_are_private_but_inner_slot_writes_still_escape() {
        let source = r#"package demo
import "slices"
func Copy(m []int) { cp := slices.Clone(m); cp[0]++; cp[1]--; cp[2] += 1 }
func Rebound(m []int) { m = slices.Clone(m); m[0]++; m[1]-- }
func Nested(m [][]int) { cp := slices.Clone(m); cp[0][1]++ }
func Actual(m []int) { m[0]-- }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        assert!(out[0].mutates.is_empty());
        assert!(out[1].mutates.is_empty());
        assert_eq!(out[2].mutates, ["m"]);
        assert!(
            out[2]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("nested container"))
        );
        assert_eq!(out[3].mutates, ["m"]);
    }

    #[test]
    fn assignments_follow_the_lifetime_of_the_shadowed_name() {
        let source = r#"package demo
func Local(m []int) { a := []int{}; { a := m; a = m; _ = a }; clear(a) }
func Inner(m []int) { a := []int{}; { a := m; a = m; clear(a) }; _ = a }
func Outer(m []int) { a := []int{}; { a = m }; clear(a) }
func Range(m [][]int) { a := []int{}; { var a []int; for _, a = range m {}; _ = a }; clear(a) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        assert!(out[0].mutates.is_empty());
        assert_eq!(out[1].mutates, ["m"]);
        assert_eq!(out[2].mutates, ["m"]);
        assert!(out[3].mutates.is_empty());
    }

    #[test]
    fn package_assignments_outlive_the_loop_but_range_declarations_do_not() {
        let source = r#"package demo
var row []int
func Range(m [][]int) { for _, row = range m {}; clear(row) }
func Block(m [][]int) { if len(m) > 0 { row = m[0] }; clear(row) }
func Shadow(m [][]int) { for _, row := range m { _ = row }; clear(row) }
func Direct(m []int) { { row = m }; clear(row) }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        for f in &out[..2] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|msg| msg.contains("nested container"))
            );
        }
        assert!(out[2].mutates.is_empty());
        assert_eq!(out[3].mutates, ["m"]);
    }

    #[test]
    fn result_types_do_not_declare_bindings_but_named_results_do() {
        let source = r#"package demo
import ("math/big"; Int "maps")
func Result(m map[string]int) []big.Int { Int.Copy(m, map[string]int{"a": 1}); return nil }
func Named(m map[string]int) (clear func(map[string]int)) { clear = func(map[string]int) {}; clear(m); return }
"#;
        let out = exports("x.go", source);
        assert_eq!(out[0].mutates, ["m"]);
        assert!(out[1].mutates.is_empty());
    }

    #[test]
    fn slice_conversions_preserve_storage_and_array_copies_only_share_inner_rows() {
        let source = r#"package demo
type Grid [1][]int
func Restore(m []int) { saved := m; m = []int{0}; m = []int(saved); m[0] = 7 }
func Outer(m [1][]int) { m[0] = nil }
func Inner(m [1][]int) { m[0][0]++ }
func NamedOuter(m Grid) { m[0] = nil }
func NamedInner(m Grid) { m[0][0]++ }
func ConvertedOuter(m [][]int) { a := [1][]int(m); a[0] = nil }
func ConvertedInner(m [][]int) { a := [1][]int(m); a[0][0]++ }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 7);
        for (i, f) in out.iter().enumerate() {
            assert_eq!(!f.mutates.is_empty(), i % 2 == 0, "{}", f.name);
        }
    }

    #[test]
    fn range_keeps_the_original_rows_despite_source_rebinding() {
        let source = r#"package demo
func Private(m [][]int) { q := [][]int{{1}, {2}}; for _, row := range q { clear(row); q = m } }
func Shared(m [][]int) { q := m; for _, row := range q { clear(row); q = nil } }
func Captured(m []int) { f := func(){m = nil}; _ = f; m[0] = 7 }
func JumpOver(m []int) { goto L; m = nil; L: m[0] = 7 }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 4);
        assert!(out[0].mutates.is_empty());
        for f in &out[1..] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
    }

    #[test]
    fn named_arrays_are_values_but_named_slices_and_maps_are_shared() {
        let source = r#"package demo
type Grid [3]int
type Fixed = [3]int
type Rows []int
type Table map[string]int
func Edit(g Grid, a Fixed, r Rows, t Table) { g[0] = 1; a[0] = 2; r[0] = 3; clear(t) }
"#;
        assert_eq!(exports("x.go", source)[0].mutates, ["r", "t"]);
    }

    #[test]
    fn go_builtin_and_import_names_can_be_shadowed() {
        let source = r#"package demo
import maps "example.org/maps"
func Local(m map[string]int) int { clear := func(x map[string]int) int { return len(x) }; return clear(m) }
func Library(m map[string]int) { maps.Copy(m) }
func Before(m map[string]int) { clear(m); clear := len(m); _ = clear }
func After(m map[string]int) { { clear := func(x map[string]int) {}; clear(m) }; clear(m) }
func Declared(m map[string]int) { delete(m, "x") }
"#;
        let helper = r#"package demo
func delete(m map[string]int, key string) int { return len(m) }
"#;
        let out = exports_with_sources("x.go", source, &[helper]);
        assert_eq!(out.len(), 5);
        for f in [&out[0], &out[1], &out[4]] {
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
        for f in &out[2..4] {
            assert_eq!(f.mutates, ["m"], "{}", f.name);
        }
        let source = "package demo\nfunc clear(m map[string]int) int { return len(m) }\nfunc F(m map[string]int) int { return clear(m) }";
        assert!(exports("x.go", source)[0].mutates.is_empty());
    }

    #[test]
    fn range_values_keep_nested_mutations_in_go_but_allow_reads() {
        let source = r#"package demo
type Rows [][]int
func Set(xs Rows) { for _, row := range xs { row[0] = 7 } }
func SetMap(xs map[string][]int) { for _, row := range xs { row[0]++ } }
func Assigned(xs Rows) { var row []int; for _, row = range xs { clear(row) } }
func Alias(xs Rows) { ys := xs; for _, row := range ys { copy(row, []int{1}) } }
func Read(xs Rows) int { n := 0; for _, row := range xs { n += row[0] }; return n }
func Local(xs Rows) int { n := 0; for _, row := range xs { n += row[0] }; row := []int{0}; row[0] = n; return row[0] }
"#;
        let out = exports("x.go", source);
        assert_eq!(out.len(), 6);
        for f in &out[..4] {
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|why| why.contains("nested container")),
                "{} {:?}",
                f.name,
                f.blocker
            );
            assert_eq!(f.mutates, ["xs"], "{}", f.name);
        }
        for f in &out[4..] {
            assert_eq!(f.blocker, None, "{}", f.name);
            assert!(f.mutates.is_empty(), "{}", f.name);
        }
    }

    #[test]
    fn a_defined_type_from_a_custom_json_method_stays_in_go() {
        let source = "package demo\n\n\
                      type ID string\n\n\
                      func (i ID) MarshalJSON() ([]byte, error) { return []byte(\"123\"), nil }\n\n\
                      func Echo(id ID) ID { return id }\n";
        let out = exports("x.go", source);
        let echo = out.iter().find(|f| f.name == "Echo").unwrap();
        let why = echo.blocker.as_deref().unwrap_or("");
        assert!(why.contains("custom JSON"), "{why}");
    }

    #[test]
    fn a_defined_type_behind_a_local_alias_waits_for_its_target() {
        let source = "package demo\n\n\
                      type A Alias\n\n\
                      type Alias = Z\n\n\
                      type Z string\n\n\
                      func Use(a A) int { return 0 }\n";
        let out = exports("x.go", source);
        let use_fn = out.iter().find(|f| f.name == "Use").unwrap();
        assert_eq!(use_fn.blocker, None, "{:?}", use_fn.blocker);
        assert_eq!(use_fn.params[0].ts_type, "string");
    }

    #[test]
    fn same_file_aliases_and_defined_types_resolve() {
        let source = "package rows\n\n\
                      type Row = []int\n\
                      type row = []int\n\
                      type Rows = []Row\n\
                      type ID = uint64\n\
                      type Vec4 = [4]float64\n\
                      type Bad = chan int\n\
                      type A = B\n\
                      type B = A\n\
                      type L[T any] = []T\n\
                      type Defined []int\n\
                      type Label string\n\
                      type Ratio float64\n\
                      type BadDefined map[int]string\n\n\
                      func RowSum(row Row) int { return 0 }\n\
                      func UnexportedAlias(value row) int { return 0 }\n\
                      func Nested(rows Rows, byKey map[string]Row) int { return 0 }\n\
                      func Identity(value ID) ID { return value }\n\
                      func Sum(value Vec4) float64 { return 0 }\n\
                      func Refused(value Bad) int { return 0 }\n\
                      func Cyclic(value A) int { return 0 }\n\
                      func Generic(value L[int]) int { return 0 }\n\
                      func DefinedValue(value Defined) int { return 0 }\n\
                      func Named(value Label) Ratio { return 0 }\n\
                      func BadDefinedValue(value BadDefined) int { return 0 }\n";
        let out = exports("rows.go", source);
        let find = |name: &str| out.iter().find(|f| f.name == name).unwrap();
        assert_eq!(find("RowSum").params[0].ts_type, "int[]");
        assert_eq!(
            find("UnexportedAlias").params[0].native_type.as_deref(),
            Some("[]int")
        );
        assert_eq!(find("UnexportedAlias").blocker, None);
        assert_eq!(find("Nested").params[0].ts_type, "int[][]");
        assert_eq!(find("Nested").params[1].ts_type, "Record<string, int[]>");
        assert_eq!(
            find("Identity").params[0].native_type.as_deref(),
            Some("uint64")
        );
        assert_eq!(find("Identity").native_return.as_deref(), Some("(uint64)"));
        assert_eq!(
            find("Sum").params[0].native_type.as_deref(),
            Some("[4]float64")
        );
        for name in ["RowSum", "UnexportedAlias", "Nested", "Identity", "Sum"] {
            assert_eq!(find(name).blocker, None, "{name}: {out:?}");
        }
        assert_eq!(
            find("Refused").blocker.as_deref(),
            Some("type alias `Bad` resolves to `chan int`: takes or returns a channel")
        );
        assert_eq!(
            find("Cyclic").blocker.as_deref(),
            Some("type alias cycle: A -> B -> A")
        );
        assert_eq!(
            find("Generic").blocker.as_deref(),
            Some("generic type alias `L` is not supported")
        );
        let defined = find("DefinedValue");
        assert_eq!(defined.blocker, None, "{defined:?}");
        assert_eq!(defined.params[0].ts_type, "int[]");
        assert_eq!(defined.params[0].native_type.as_deref(), Some("Defined"));
        let named = find("Named");
        assert_eq!(named.blocker, None, "{named:?}");
        assert_eq!(named.params[0].ts_type, "string");
        assert_eq!(named.returns, "number");
        let bad = find("BadDefinedValue")
            .blocker
            .as_deref()
            .unwrap_or_default();
        assert!(bad.contains("map[int]string"), "{bad}");
        assert!(bad.contains("a defined type of"), "{bad}");
        assert!(!bad.contains("not a struct of plain fields"), "{bad}");
    }

    #[test]
    fn a_map_with_a_defined_string_key_crosses_as_an_object() {
        let source = "package rows\n\n\
                      type UserID string\n\n\
                      func Scores(values map[UserID]int) map[UserID]int { return values }\n";
        let out = exports("rows.go", source);
        let scores = out.iter().find(|f| f.name == "Scores").unwrap();
        assert_eq!(scores.blocker, None, "{scores:?}");
        assert_eq!(scores.params[0].ts_type, "Record<string, int>");
        assert_eq!(scores.returns, "Record<string, int>");
    }

    #[test]
    fn a_map_with_an_unexported_defined_string_key_stays_in_go() {
        let source = "package rows\n\n\
                      type userID string\n\n\
                      func Scores(values map[userID]int) map[userID]int { return values }\n";
        let out = exports("rows.go", source);
        let scores = out.iter().find(|f| f.name == "Scores").unwrap();
        assert_eq!(
            scores.blocker.as_deref(),
            Some("uses the unexported type `userID`")
        );
    }

    #[test]
    fn a_map_with_a_custom_text_codec_key_stays_in_go() {
        let source = "package rows\n\n\
                      type EncodedID string\n\n\
                      func (*EncodedID) UnmarshalText(text []byte) error { return nil }\n\n\
                      func Scores(values map[EncodedID]int) map[EncodedID]int { return values }\n";
        let out = exports("rows.go", source);
        let scores = out.iter().find(|f| f.name == "Scores").unwrap();
        assert_eq!(
            scores.blocker.as_deref(),
            Some("`map[EncodedID]int`: JSON object keys are strings")
        );
    }

    #[test]
    fn defined_string_map_keys_do_not_widen_other_map_keys() {
        let structs = HashMap::from([
            ("UserID".into(), Ok("string".into())),
            ("Count".into(), Ok("int".into())),
            ("Point".into(), Ok("{ x: int }".into())),
            ("Encoded".into(), Err("uses a custom text codec".into())),
        ]);
        for (ty, expected) in [
            ("map[string]int", Some("Record<string, int>")),
            ("map[UserID]int", Some("Record<string, int>")),
            ("[]map[UserID]int", Some("(Record<string, int>)[]")),
            ("map[UserID][]string", Some("Record<string, string[]>")),
            (
                "map[UserID]map[string]int",
                Some("Record<string, Record<string, int>>"),
            ),
            ("map[Count]int", None),
            ("map[Point]int", None),
            ("map[Encoded]int", None),
            ("map[int]string", None),
            ("map[UserID][2]int", None),
        ] {
            assert_eq!(go_to_ts(ty, &structs).ok().as_deref(), expected, "{ty}");
        }
    }

    #[test]
    fn defined_types_follow_a_chain_and_a_cycle_is_refused() {
        let source = "package p\n\n\
                      type Inner string\n\
                      type Outer Inner\n\
                      type A B\n\
                      type B A\n\n\
                      func Forward(o Outer) Inner { return Inner(\"\") }\n\
                      func Loop(a A) int { return 0 }\n";
        let out = exports("chain.go", source);
        let find = |name: &str| out.iter().find(|f| f.name == name).unwrap();
        let forward = find("Forward");
        assert_eq!(forward.blocker, None, "{forward:?}");
        assert_eq!(forward.params[0].ts_type, "string");
        assert_eq!(forward.returns, "string");
        let looped = find("Loop").blocker.as_deref().unwrap_or_default();
        assert!(looped.contains("refers to itself"), "{looped}");
        assert!(looped.contains("A -> B -> A"), "{looped}");
    }

    #[test]
    fn a_defined_type_used_by_an_export_is_copied_into_the_wrapper() {
        let sources = vec![
            "package p\n\n// Radius is a length.\ntype Radius float64\n\nfunc Area(r Radius) float64 { return 0 }\n"
                .to_string(),
        ];
        let used = used_exported_aliases(&sources, &["Area".into()]);
        assert_eq!(used, ["Radius"]);
        let declarations = type_decls(&sources, &used);
        assert!(
            declarations
                .iter()
                .any(|decl| decl.starts_with("type Radius float64")),
            "{declarations:?}"
        );
    }

    #[test]
    fn a_trailing_error_alias_is_the_error_channel() {
        let source = "package rows\n\n\
                      type Err = error\n\n\
                      func Value() (int, Err) { return 1, nil }\n";
        let out = exports("rows.go", source);
        let value = out.iter().find(|f| f.name == "Value").unwrap();
        assert_eq!(value.blocker, None, "{value:?}");
        assert_eq!(value.returns, "int");
        assert_eq!(value.native_return.as_deref(), Some("(int, error)"));
    }

    #[test]
    fn type_declaration_dependencies_are_type_identifiers_only() {
        let sources = vec![
            "package rows\n\
             type Dependency = []int\n\
             type Config struct{}\n\
             type Row struct{}\n\
             type Wanted struct { Config string `json:\"Config\"`; Value Dependency; Remote other.Row }\n"
                .to_string(),
        ];
        let declarations = type_decls(&sources, &["Wanted".into()]);
        assert!(
            declarations
                .iter()
                .any(|decl| decl.starts_with("type Wanted "))
        );
        assert!(
            declarations
                .iter()
                .any(|decl| decl == "type Dependency = []int")
        );
        assert!(
            !declarations
                .iter()
                .any(|decl| decl.starts_with("type Config "))
        );
        assert!(
            !declarations
                .iter()
                .any(|decl| decl.starts_with("type Row "))
        );
    }

    #[test]
    fn range_is_unordered_only_over_a_map() {
        let unordered = |src: &str| scan(src).risks.contains_key(&Risk::UnorderedIteration);
        let bitmap = "package bits\n\n// CountSet counts the set bits in a bitmap.\nfunc CountSet(bitmap []uint8) int {\n\tn := 0\n\tfor _, b := range bitmap {\n\t\tfor b != 0 {\n\t\t\tn += int(b & 1)\n\t\t\tb >>= 1\n\t\t}\n\t}\n\treturn n\n}\n";
        assert!(!unordered(bitmap), "range over a []uint8 named bitmap");
        for slice in ["roadmap", "sitemap", "mapping", "heatmaps"] {
            let src = format!(
                "package x\nfunc F({slice} []string) int {{\n\tn := 0\n\tfor range {slice} {{\n\t\tn++\n\t}}\n\treturn n\n}}\n"
            );
            assert!(!unordered(&src), "range over a slice named {slice}");
        }
        for map in [
            "package x\ntype Counts map[string]int\nfunc F(m Counts) {for k := range m {println(k)}}\n",
            "package x\nfunc F() int {\n\tcounts := map[string]int{}\n\tn := 0\n\tfor k, v := range counts {\n\t\tn += len(k) + v\n\t}\n\treturn n\n}\n",
            "package x\nfunc F() int {\n\tn := 0\n\tfor k := range map[string]int{\"a\": 1} {\n\t\tn += len(k)\n\t}\n\treturn n\n}\n",
            "package x\nfunc F() int {\n\tn := 0\n\tfor k := range (map[string]int{\"a\": 1}) {\n\t\tn += len(k)\n\t}\n\treturn n\n}\n",
            "package x\nimport \"maps\"\nfunc F(m map[string]int) int {\n\tn := 0\n\tfor k := range maps.Keys(m) {\n\t\tn += len(k)\n\t}\n\treturn n\n}\n",
        ] {
            assert!(unordered(map), "{map}");
        }
    }

    #[test]
    fn comments_inside_parameter_and_result_lists_are_not_parameters() {
        let src = "package calc\n\nfunc Clamp(\n\tv int, // value to clamp\n\tlo, hi int, /* inclusive bounds */\n) int { return min(max(v, lo), hi) }\n\n\
                   func DivMod(a, b int) (q int /* quotient */, r int) { return a / b, a % b }\n";
        let fns = exports("calc/calc.go", src);
        assert_eq!(fns.len(), 2, "{fns:?}");
        let clamp = &fns[0];
        assert!(clamp.blocker.is_none(), "{:?}", clamp.blocker);
        let params: Vec<(&str, &str)> = clamp
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.ts_type.as_str()))
            .collect();
        assert_eq!(params, [("v", "int"), ("lo", "int"), ("hi", "int")]);
        let divmod = &fns[1];
        assert!(divmod.blocker.is_none(), "{:?}", divmod.blocker);
        assert_eq!(divmod.params.len(), 2);
        assert_eq!(divmod.native_return.as_deref(), Some("(int, int)"));
        assert_eq!(divmod.returns, "[int, int]");
    }

    #[test]
    fn maps_types() {
        let none = HashMap::new();
        assert_eq!(go_to_ts("[]string", &none).unwrap(), "string[]");
        assert_eq!(
            go_to_ts("map[string][]int", &none).unwrap(),
            "Record<string, int[]>"
        );
        assert!(go_to_ts("*Point", &none).is_err());
        assert!(go_to_ts("map[int]string", &none).is_err());
        for ty in [
            "struct{ W, H int }",
            "[]struct{ X int }",
            "struct { At time.Time }",
            "struct/* dimensions */{ W int }",
        ] {
            assert_eq!(
                go_to_ts(ty, &none).unwrap_err(),
                "uses an anonymous struct (declare an exported named struct in this file)",
                "{ty}"
            );
        }
        assert_eq!(
            go_to_ts("structure", &none).unwrap_err(),
            "uses the unexported type `structure`"
        );
        for (ty, name) in [("complex128", "complex128"), ("[]complex64", "complex64")] {
            let reason = go_to_ts(ty, &none).unwrap_err();
            assert!(
                reason.contains("complex")
                    && reason.contains(name)
                    && !reason.contains("unexported"),
                "{ty}: {reason}"
            );
        }
    }

    #[test]
    fn a_fixed_size_array_is_a_list_only_as_a_whole_parameter_or_result() {
        let none = HashMap::new();
        assert_eq!(go_to_ts("[4]int", &none).unwrap(), "int[]");
        assert_eq!(go_to_ts("[32]byte", &none).unwrap(), "int[]");
        assert_eq!(go_to_ts(" [2]string ", &none).unwrap(), "string[]");
        assert_eq!(go_to_ts("[3][]float64", &none).unwrap(), "number[][]");
        // Nested, encoding/json would pad or cut it where no length check runs.
        for nested in ["[][4]int", "[2][3]int", "map[string][4]int"] {
            let reason = go_to_ts(nested, &none).unwrap_err();
            assert!(
                reason.contains("fixed-size array inside another type"),
                "{nested}: {reason}"
            );
        }
        // The length has to be a number: a named constant is not read.
        assert!(go_to_ts("[N]int", &none).is_err());
        // encoding/json writes each `[]byte` item as base64, not as a list of numbers.
        for bytes in [
            "[1][]byte",
            "[2][]uint8",
            "[2][] byte",
            "[1][][]byte",
            "[1][][][]uint8",
        ] {
            let reason = go_to_ts(bytes, &none).unwrap_err();
            assert!(
                reason.contains("byte slices crosses as base64"),
                "{bytes}: {reason}"
            );
        }
        assert_eq!(go_to_ts("[2][]int", &none).unwrap(), "int[][]");
        assert_eq!(go_to_ts("[2][][]int", &none).unwrap(), "int[][][]");
        // A plain `[N]byte` is not a byte slice: its items cross as numbers.
        assert_eq!(go_to_ts("[2]byte", &none).unwrap(), "int[]");
    }

    #[test]
    fn a_struct_with_a_fixed_size_array_field_is_not_a_plain_struct() {
        let source =
            "package p\n\ntype Plain struct {\n\tA int\n}\n\ntype Holder struct {\n\tA [4]int\n}\n";
        let tree = syntax::parse(&language(), source).unwrap();
        let shapes = structs(tree.root_node(), source);
        assert_eq!(shapes.get("Plain"), Some(&Ok("{ A: int }".to_string())));
        assert!(!shapes.contains_key("Holder"), "{shapes:?}");
    }

    #[test]
    fn a_struct_with_a_hidden_nested_struct_field_stays_in_go() {
        let source = String::from(
            r#"package x
type Point struct {
    hidden struct { Extra float64 }
    X int `json:"x"`
}
func Echo(p Point) Point { return p }"#,
        );
        let exports = exports("x.go", &source);
        let reason = exports[0].blocker.as_deref().unwrap();
        assert!(
            reason.contains("`Point`") && reason.contains("`hidden`"),
            "{reason}"
        );
        assert!(struct_fields(&[source], "Point").is_none());
    }

    #[test]
    fn a_struct_with_an_unexported_field_stays_in_go_and_names_the_field() {
        let source = String::from(
            r#"package order
type Order struct {
    Qty      int
    Price    int
    discount int
}
func New(qty, price, discount int) Order { return Order{Qty: qty, Price: price, discount: discount} }
func Total(o Order) int { return o.Qty*o.Price - o.discount }
func Qty(q int) int { return q }"#,
        );
        let exports = exports("order.go", &source);
        for name in ["New", "Total"] {
            let f = exports.iter().find(|f| f.name == name).unwrap();
            assert_eq!(
                f.blocker.as_deref(),
                Some(
                    "uses the type `Order`, whose field `discount` is unexported, which JSON cannot carry"
                ),
                "{name}"
            );
        }
        assert_eq!(
            exports.iter().find(|f| f.name == "Qty").unwrap().blocker,
            None
        );
        assert!(struct_fields(&[source], "Order").is_none());
    }

    #[test]
    fn a_struct_with_a_json_dash_field_stays_in_go_and_names_the_field() {
        let source = String::from(
            r#"package order
type Order struct {
    Qty  int
    Note string `json:"-"`
}
func Total(o Order) int { return o.Qty + len(o.Note) }"#,
        );
        let exports = exports("order.go", &source);
        assert_eq!(
            exports[0].blocker.as_deref(),
            Some("uses the type `Order`, whose field `Note` is tagged `json:\"-\"`")
        );
        assert!(struct_fields(&[source], "Order").is_none());
    }

    #[test]
    fn a_struct_of_exported_tagged_fields_and_blank_padding_is_still_bridged() {
        let source = String::from(
            r#"package x
type Point struct {
    X int     `json:"x,omitempty"`
    Y float64 `json:"y"`
    Name string
    _ int
}
func Echo(p Point) Point { return p }"#,
        );
        let exports = exports("x.go", &source);
        assert_eq!(exports[0].blocker, None);
        assert_eq!(
            exports[0].params[0].ts_type,
            "{ x: int; y: number; Name: string }"
        );
        assert_eq!(
            struct_fields(&[source], "Point").unwrap(),
            [
                ("X".into(), "int".into(), "x".into()),
                ("Y".into(), "float64".into(), "y".into()),
                ("Name".into(), "string".into(), "Name".into()),
            ]
        );
    }

    #[test]
    fn invalid_json_tag_names_fall_back_to_the_go_field_name() {
        let source = String::from(
            r#"package x
type Labels struct {
    Emoji int `json:"🔥"`
    Punctuation int `json:"valid-name!"`
}
func Echo(v Labels) Labels { return v }"#,
        );
        let exports = exports("x.go", &source);
        assert_eq!(exports[0].blocker, None, "{:?}", exports[0].blocker);
        assert_eq!(
            exports[0].params[0].ts_type,
            "{ Emoji: int; valid-name!: int }"
        );
        assert_eq!(
            struct_fields(&[source], "Labels").unwrap(),
            [
                ("Emoji".into(), "int".into(), "Emoji".into()),
                ("Punctuation".into(), "int".into(), "valid-name!".into()),
            ]
        );
    }

    #[test]
    fn json_name_collisions_stay_in_go_with_an_accurate_reason() {
        let source = String::from(
            r#"package x
type Labels struct {
    Emoji int `json:"🔥"`
    Middle int
    Winner int `json:"Emoji"`
}
func Echo(v Labels) Labels { return v }"#,
        );
        let exports = exports("x.go", &source);
        assert_eq!(
            exports[0].blocker.as_deref(),
            Some("uses the type `Labels`, where two fields map to the JSON name `Emoji`")
        );
        assert!(struct_fields(&[source], "Labels").is_none());
    }

    #[test]
    fn json_options_that_change_scalar_or_zero_encoding_stay_in_go() {
        for (option, reason) in [
            ("string", "JSON carries it as a string"),
            ("omitzero", "changes whether JSON carries the field"),
        ] {
            let source = format!(
                "package x\ntype Value struct {{ N int `json:\",{option}\"` }}\nfunc Echo(v Value) Value {{ return v }}"
            );
            let exports = exports("x.go", &source);
            assert!(
                exports[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|blocker| blocker.contains(reason)),
                "{option}: {:?}",
                exports[0].blocker
            );
            assert!(struct_fields(&[source], "Value").is_none(), "{option}");
        }
    }

    #[test]
    fn pointer_to_struct_signatures_stay_in_go_at_every_container_depth() {
        let source = r#"package x
type Inner struct { Values map[string]int }
func Direct(v *Inner) *Inner { return v }
func Slice(v []*Inner) []*Inner { return v }
"#;
        let exports = exports("x.go", source);
        assert_eq!(exports.len(), 2, "{exports:?}");
        for export in exports {
            assert!(
                export
                    .blocker
                    .as_deref()
                    .is_some_and(|blocker| blocker.contains("pointer")),
                "{export:?}"
            );
        }
    }

    #[test]
    fn finds_exports() {
        let src = "package x\n\ntype Point struct {\n\tX int `json:\"x\"`\n\tY float64\n}\n\n\
                   func Add(a, b int) int { return a + b }\n\
                   func Div(a float64, b float64) (float64, error) { return a / b, nil }\n\
                   func Many(xs ...string) []string { return xs }\n\
                   func (p Point) Norm() float64 { return 0 }\n\
                   func Gen[T any](x T) T { return x }\n\
                   func Move(p Point) Point { return p }\n\
                   func hidden() {}\n";
        let fns = exports("x/x.go", src);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Add", "Div", "Many", "Gen", "Move"]);
        assert_eq!(fns[0].params.len(), 2);
        assert_eq!(fns[0].params[1].ts_type, "int");
        assert_eq!(fns[1].returns, "number");
        assert_eq!(fns[1].native_return.as_deref(), Some("(float64, error)"));
        assert!(fns[2].blocker.is_some() && fns[3].blocker.is_some());
        assert_eq!(fns[4].params[0].ts_type, "{ x: int; Y: number }");
        assert_eq!(
            fns[4].prototype.as_deref(),
            Some("func Move(p Point) Point")
        );
    }

    #[test]
    fn collects_exported_sentinel_errors() {
        let src = String::from(
            "package store\n\n\
             import (\n\
             \tstderrors \"errors\"\n\
             \t\"fmt\"\n\
             )\n\n\
             var ErrNotFound = stderrors.New(\"not found\")\n\
             var ErrAlias error = ErrNotFound\n\n\
             var (\n\
             \tErrEmpty   = fmt.Errorf(\"\")\n\
             \tErrRaw     = stderrors.New(`line1\r\nline2`)\n\
             \tErrDynamic = fmt.Errorf(\"bad %d\", 1)\n\
             \tErrTyped error = customErr()\n\
             \tErrM1, ErrM2 error = makeErrors()\n\
             \tErrA, ErrB = stderrors.New(\"a\"), stderrors.New(\"b\")\n\
             \terrPrivate = stderrors.New(\"private\")\n\
             \tMaxItems   = 100\n\
             )\n",
        );
        assert_eq!(
            sentinel_errors(&[src]),
            vec![
                SentinelError {
                    name: "ErrNotFound".into(),
                    message: Some("not found".into()),
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrAlias".into(),
                    message: Some("not found".into()),
                    alias_of: Some("ErrNotFound".into()),
                },
                SentinelError {
                    name: "ErrEmpty".into(),
                    message: Some(String::new()),
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrRaw".into(),
                    message: Some("line1\nline2".into()),
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrDynamic".into(),
                    message: None,
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrTyped".into(),
                    message: None,
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrM1".into(),
                    message: None,
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrM2".into(),
                    message: None,
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrA".into(),
                    message: Some("a".into()),
                    alias_of: None,
                },
                SentinelError {
                    name: "ErrB".into(),
                    message: Some("b".into()),
                    alias_of: None,
                },
            ]
        );
    }

    #[test]
    fn scan_uses_go_import_values() {
        let facts = scan(
            r#"package p
import (
    "example.org/a"
    b `example.org/b`
    _ "example.org/\x63"
)"#,
        );
        assert_eq!(
            facts
                .imports
                .iter()
                .map(|i| i.specifier.as_str())
                .collect::<Vec<_>>(),
            ["example.org/a", "example.org/b", "example.org/c"]
        );
    }

    #[test]
    fn unquotes_errors_new_literals() {
        fn unquote(arg: &str) -> Option<String> {
            let source = format!("package x\n\nvar ErrX = errors.New({arg})\n");
            let tree = syntax::parse(&language(), &source).unwrap();
            let mut literal = None;
            syntax::walk(tree.root_node(), |node| {
                if literal.is_none() && node.kind().ends_with("string_literal") {
                    literal = Some(node);
                }
            });
            unquote_go_string(literal.expect("no string literal"), &source)
        }

        assert_eq!(unquote("`raw\r\n\\n`").as_deref(), Some("raw\n\\n"));
        assert_eq!(unquote(r#""plain""#).as_deref(), Some("plain"));
        assert_eq!(
            unquote(r#""a\\b \"q\" n\n r\r t\t""#).as_deref(),
            Some("a\\b \"q\" n\n r\r t\t")
        );
        assert_eq!(unquote(r#""caf\u00e9""#).as_deref(), Some("café"));
        assert_eq!(unquote(r#""\x41\101""#).as_deref(), Some("AA"));
        assert_eq!(unquote(r#""\xc3\251\U0001F600""#).as_deref(), Some("é😀"));
        assert_eq!(
            unquote(r#""\a\b\f\v""#).as_deref(),
            Some("\x07\x08\x0c\x0b")
        );
        assert_eq!(unquote(r#""\400""#), None);
        assert_eq!(unquote(r#""\uD800""#), None);
        assert_eq!(unquote(r#""\U00110000""#), None);
        let controls: String = ('\0'..='\x1f').collect();
        assert_eq!(
            unquote(&serde_json::to_string(&controls).unwrap()),
            Some(controls)
        );
    }

    #[test]
    fn package_name_ignores_comments_and_handles_tabs_and_bom() {
        assert_eq!(
            package_name("/*\npackage docs explains things.\n*/\npackage realpkg\n").as_deref(),
            Some("realpkg")
        );
        assert_eq!(
            package_name("// package comment\n\u{feff}package /* note */ actual\n").as_deref(),
            Some("actual")
        );
        assert_eq!(
            package_name("\u{feff}package\ttabbed\n").as_deref(),
            Some("tabbed")
        );
    }

    #[test]
    fn reads_go_mod_with_utf8_bom() {
        let bom_mod = "\u{feff}module example.com/demo\n\nrequire example.com/dep v1.0.0\n";
        assert_eq!(module_path(bom_mod).as_deref(), Some("example.com/demo"));
        assert_eq!(
            requirements("\u{feff}require example.com/dep v1.0.0\n"),
            ["example.com/dep"]
        );
    }

    #[test]
    fn a_go_mod_comment_outside_utf8_still_gives_the_module_and_requires() {
        let scratch = crate::app::temp_dir("latin1-go-mod").unwrap();
        std::fs::write(
            scratch.join("go.mod"),
            b"module example.com/app\n\n// written by Andr\xe9\n\nrequire example.com/dep v1.0.0\n",
        )
        .unwrap();
        let workspace = discover(&scratch).unwrap();
        assert_eq!(workspace.packages[0].name, "example.com/app");
        assert_eq!(workspace.packages[0].deps, ["example.com/dep"]);
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn requirements_handles_compact_blocks_comments_tabs_and_quoted_paths() {
        let go_mod = "\
module example.com/demo

go 1.23

require(
    example.com/direct v1.0.0
    \"example.com/quoted\" v1.2.0
    example.com/skip v0.1.0 //indirect
    example.com/skip-note v0.2.0 // indirect; pinned for compatibility
) // end require

require()

replace example.com/direct => ../local

require\texample.com/tabbed v2.0.0
require \"example.com/single-quoted\" v0.3.0
";
        assert_eq!(
            requirements(go_mod),
            vec![
                "example.com/direct",
                "example.com/quoted",
                "example.com/tabbed",
                "example.com/single-quoted",
            ]
        );
    }

    #[test]
    fn requirements_keep_a_dependency_when_the_indirect_marker_is_not_the_whole_token() {
        let go_mod = "module example.com/app\n\nrequire example.com/dep v1.0.0 // indirect\u{fffd}\nrequire example.com/comma v1.0.0 // indirect, pinned\nrequire example.com/semi v1.0.0 // indirect;\nrequire example.com/semifoo v1.0.0 // indirect;foo\nrequire example.com/pinned v1.0.0 // indirect; pinned\n";
        assert_eq!(
            requirements(go_mod),
            vec![
                "example.com/dep",
                "example.com/comma",
                "example.com/semi",
                "example.com/semifoo",
            ]
        );
    }

    #[test]
    fn single_line_parenthesized_require_is_parsed() {
        let go_mod = "module example.com/app\n\
require ( example.com/inline v1.0.0 )\n\
require ( example.com/skip v1.0.0 ) // indirect\n\
require ()\n";
        assert_eq!(requirements(go_mod), vec!["example.com/inline"]);
    }

    #[test]
    fn file_suffixes_recognize_historical_go_architectures() {
        let _target = target_scope_with(|| {
            Some(BuildTarget {
                os: "linux".into(),
                arch: "amd64".into(),
                ..BuildTarget::fallback()
            })
        });
        for arch in [
            "amd64p32",
            "armbe",
            "arm64be",
            "mips64p32",
            "mips64p32le",
            "ppc",
            "riscv",
            "s390",
            "sparc",
            "sparc64",
        ] {
            assert!(!file_suffix_holds(&format!("api_{arch}.go")), "{arch}");
            assert!(
                !file_suffix_holds(&format!("api_linux_{arch}_test.go")),
                "{arch}"
            );
        }
        assert!(file_suffix_holds("sparc64.go"));
        assert!(file_suffix_holds("api_custom.go"));
    }

    #[test]
    fn file_suffixes_use_the_same_build_tags_as_go_build_lines() {
        let _target = target_scope_with(|| {
            Some(BuildTarget {
                os: "linux".into(),
                arch: "amd64".into(),
                build_tags: HashSet::from(["windows".into()]),
                ..BuildTarget::fallback()
            })
        });
        assert!(file_suffix_holds("api_windows.go"));
        assert!(!file_suffix_holds("api_windows_arm64.go"));
        {
            let _tags = workload_tags(&[
                "go".into(),
                "test".into(),
                "-tags=arm64,darwin,sparc64".into(),
            ]);
            assert!(file_suffix_holds("api_sparc64.go"));
            assert!(file_suffix_holds("api_arm64.go"));
            assert!(file_suffix_holds("api_darwin_arm64_test.go"));
            assert!(file_suffix_holds("api_linux_arm64.pb.go"));
            assert!(!file_suffix_holds("api_windows_arm64.go"));
            assert!(!file_suffix_holds("api_darwin_386.go"));
        }
        assert!(file_suffix_holds("api_windows.go"));
        assert!(!file_suffix_holds("api_arm64.go"));
    }

    #[test]
    fn explicit_build_tags_are_scoped_to_the_workload() {
        let source = "//go:build rare_custom_mode && café\n\npackage demo";
        assert!(!host_applies("api.go", source));
        {
            let _scope = workload_tags(&[
                "go".into(),
                "test".into(),
                "-tags=rare_custom_mode,café".into(),
                "-args".into(),
                "-tags=unrelated".into(),
            ]);
            assert!(host_applies("api.go", source));
            assert_eq!(
                workload_build_tags().as_deref(),
                Some("rare_custom_mode,café")
            );
        }
        assert!(!host_applies("api.go", source));
    }

    #[test]
    fn build_constraints_follow_the_host() {
        let _tags = workload_tags(&["go".into(), "test".into(), "-tags=".into()]);
        let base = "package demo\n";
        assert!(host_applies("a.go", base));
        // A file-name suffix the host does not match is out, and a plain word is not a suffix.
        assert_eq!(host_applies("a_windows.go", base), target().os == "windows");
        assert_eq!(
            host_applies("a_linux_amd64.go", base),
            target().matches_os("linux") && target().arch == "amd64"
        );
        assert!(host_applies("linux.go", base));
        // A build line before the package clause decides.
        assert_eq!(
            host_applies("a.go", "//go:build windows\npackage demo\n"),
            target().os == "windows"
        );
        assert_eq!(
            host_applies("a.go", "//go:build linux && amd64\npackage demo\n"),
            target().matches_os("linux") && target().arch == "amd64"
        );
        assert!(host_applies(
            "a.go",
            &format!("//go:build {}\npackage demo\n", target().os)
        ));
        assert!(!host_applies(
            "a.go",
            &format!("//go:build !{}\npackage demo\n", target().os)
        ));
        assert!(!host_applies("a.go", "//go:build ignore\npackage demo\n"));
        // Old `// +build` lines: OR inside a line, AND across lines.
        assert!(host_applies(
            "a.go",
            &format!("// +build {}\n\npackage demo\n", target().os)
        ));
        assert!(!host_applies(
            "a.go",
            &format!("// +build !{}\n\npackage demo\n", target().os)
        ));
    }

    #[test]
    fn a_struct_in_a_sibling_file_is_visible_to_the_package() {
        let types = "package demo\n\ntype Point struct {\n    X int `json:\"x\"`\n    Y int `json:\"y\"`\n}\n";
        let api = "package demo\n\nfunc Move(p Point, dx int) Point { p.X += dx; return p }\n";
        let alone = exports("api.go", api);
        assert!(alone[0].blocker.is_some(), "{:?}", alone[0].blocker);
        let other_package = "package other\n\nfunc Nope(x Other) int { return 0 }\n";
        let together = exports_with_sources("api.go", api, &[types, other_package]);
        let mv = together.iter().find(|f| f.name == "Move").unwrap();
        assert_eq!(mv.blocker, None, "{:?}", mv.blocker);
        assert_eq!(mv.params[0].ts_type, "{ x: int; y: int }");
        assert!(together.iter().all(|f| f.name != "Nope"));
    }

    #[test]
    fn the_same_struct_defined_twice_with_different_fields_is_refused() {
        let first = "package demo\n\ntype Item struct { X int }\n";
        let second =
            "package demo\n\ntype Item struct { Y int }\n\nfunc Use(i Item) int { return 0 }\n";
        let out = exports_with_sources("b.go", second, &[first]);
        let use_fn = out.iter().find(|f| f.name == "Use").unwrap();
        let why = use_fn.blocker.as_deref().unwrap_or("");
        assert!(why.contains("different fields"), "{why}");
    }

    #[test]
    fn a_goos_suffix_before_a_second_extension_still_constrains_the_file() {
        let _tags = workload_tags(&["go".into(), "test".into(), "-tags=".into()]);
        let base = "package demo\n";
        for os in ["windows", "linux", "darwin"] {
            assert_eq!(
                host_applies(&format!("api_{os}.pb.go"), base),
                target().matches_os(os),
                "{os}"
            );
        }
        assert!(host_applies("api.linux.go", base));
    }

    #[test]
    fn a_json_dash_comma_tag_names_the_key_dash() {
        let source = String::from(
            r#"package order
type Order struct {
    Qty  int
    Note string `json:"-,"`
}
func Total(o Order) int { return o.Qty + len(o.Note) }"#,
        );
        assert_eq!(exports("order.go", &source)[0].blocker, None);
        assert_eq!(
            struct_fields(&[source], "Order").unwrap()[1],
            ("Note".into(), "string".into(), "-".into())
        );
    }
}
