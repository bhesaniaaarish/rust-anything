//! Swift: SwiftPM packages, imports, risks, the package-to-crate table, and the top-level
//! functions a Swift file declares.
//!
//! Units are top-level functions (not methods, not functions in an `extension`). Each export
//! keeps its declaration as written in `prototype` (`func add(_ a: Int, to b: Int) throws -> Int`),
//! so the generated wrapper can redeclare it with the same argument labels and defaults;
//! [`signature`] reads it back.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use tree_sitter::Node;

use super::syntax::{self, named_children, text};
use crate::risks::Risk;
use crate::ts::deps::CrateMatch;
use crate::ts::discover::{FileKind, Package, SourceFile, Workspace};
use crate::ts::exports::{ExportedFn, Param};
use crate::ts::scan::{FileFacts, Import};

fn language() -> tree_sitter::Language {
    tree_sitter_swift::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    ".build",
    ".swiftpm",
    "DerivedData",
    "Pods",
    "Carthage",
    "node_modules",
    "target",
    "build",
];

/// Modules that come with the toolchain or the OS, not from a package.
const SYSTEM_MODULES: &[&str] = &[
    "Swift",
    "Foundation",
    "FoundationEssentials",
    "FoundationNetworking",
    "Dispatch",
    "Darwin",
    "Glibc",
    "Musl",
    "WinSDK",
    "CoreFoundation",
    "os",
    "Combine",
    "Observation",
    "RegexBuilder",
    "Synchronization",
    "XCTest",
    "Testing",
    "SwiftUI",
    "UIKit",
    "AppKit",
    "CoreGraphics",
    "CoreData",
    "CryptoKit",
    "_Concurrency",
];

/// UI frameworks: a file that imports one is UI, flagged and not ported.
const UI_MODULES: &[&str] = &["SwiftUI", "UIKit", "AppKit", "WatchKit"];

// ---- discovery -------------------------------------------------------------------------------

/// Package names from `.package(url: ...)`, `.package(name: ...)` and `.package(id: ...)` in a
/// `Package.swift`.
pub fn package_dependencies(manifest: &str) -> Vec<String> {
    let manifest = super::without_bom(manifest);
    let tree = syntax::parse(&language(), manifest).expect("Swift grammar must load");
    let mut out = Vec::new();
    syntax::walk(tree.root_node(), |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(callee) = node.named_child(0) else {
            return;
        };
        if !text(callee, manifest).ends_with(".package") {
            return;
        }
        let call = strip_comments(node, manifest, callee.end_byte()..node.end_byte());
        if let Some(name) = package_name(&call)
            && !name.is_empty()
            && !out.contains(&name)
        {
            out.push(name);
        }
    });
    out
}

fn package_name(call: &str) -> Option<String> {
    let quoted = |key: &str| -> Option<String> {
        for (idx, _) in call.match_indices(key) {
            if call[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            let Some(after) = call[idx + key.len()..].trim_start().strip_prefix(':') else {
                continue;
            };
            let after = after.trim_start();
            let hashes = after.len() - after.trim_start_matches('#').len();
            let Some(body) = after[hashes..].strip_prefix('"') else {
                continue;
            };
            let end = format!("\"{}", &after[..hashes]);
            let Some((value, tail)) = body.split_once(&end) else {
                continue;
            };
            if tail.starts_with('#') {
                return None;
            }
            let marker = format!("\\{}", &after[..hashes]);
            let mut rest = value;
            let mut decoded = String::new();
            while let Some((prefix, tail)) = rest.split_once(&marker) {
                decoded.push_str(prefix);
                if let Some(hex) = tail.strip_prefix("u{") {
                    let (digits, suffix) = hex.split_once('}')?;
                    decoded.push(char::from_u32(u32::from_str_radix(digits, 16).ok()?)?);
                    rest = suffix;
                } else {
                    decoded.push(match tail.as_bytes().first()? {
                        b'\\' => '\\',
                        b't' => '\t',
                        b'n' => '\n',
                        b'r' => '\r',
                        _ => return None,
                    });
                    rest = &tail[1..];
                }
            }
            decoded.push_str(rest);
            return Some(decoded);
        }
        None
    };
    quoted("name")
        .or_else(|| {
            let url = quoted("url")?;
            let last = url.trim_end_matches('/').rsplit('/').next()?;
            Some(last.strip_suffix(".git").unwrap_or(last).to_string())
        })
        .or_else(|| {
            let path = quoted("path")?;
            let mut names = Vec::new();
            for component in Path::new(&path).components() {
                match component {
                    std::path::Component::ParentDir => {
                        names.pop();
                    }
                    std::path::Component::Normal(name) => names.push(name),
                    _ => {}
                }
            }
            names.last()?.to_str().map(str::to_owned)
        })
        .or_else(|| {
            // A registry identity is `scope.name`, and a scope has no dot.
            let id = quoted("id")?;
            Some(id.split_once('.')?.1.to_string())
        })
}

fn is_test(rel: &str, name: &str) -> bool {
    rel.split('/').any(|c| c == "Tests")
        || name.ends_with("Tests.swift")
        || name.ends_with("Test.swift")
}

fn imports_ui(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|raw| {
        let source = super::without_bom(&raw);
        let Some(tree) = syntax::parse(&language(), source) else {
            return false;
        };
        let mut found = false;
        syntax::walk(tree.root_node(), |node| {
            if found || node.kind() != "import_declaration" {
                return;
            }
            if let Some(module) = named_children(node)
                .into_iter()
                .find(|n| n.kind() == "identifier")
            {
                let root_module = text(module, source).split('.').next().unwrap_or("");
                if UI_MODULES.contains(&root_module) {
                    found = true;
                }
            }
        });
        found
    })
}

pub fn discover(root: &Path) -> Result<Workspace> {
    let mut packages: Vec<Package> = Vec::new();
    let mut files = Vec::new();
    use crate::walk::Entries;
    let walker = crate::walk::filtered(root, |e| {
        !(e.file_type().is_some_and(|t| t.is_dir())
            && SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()))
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
        if name == "Package.swift" {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            packages.push(Package {
                name: if dir.is_empty() {
                    root.file_name()
                        .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
                } else {
                    dir.clone()
                },
                src_root: if root.join(&dir).join("Sources").is_dir() {
                    join(&dir, "Sources")
                } else {
                    dir.clone()
                },
                dir,
                deps: package_dependencies(&text),
                dev_deps: Vec::new(),
                namespaces: Vec::new(),
            });
        } else if name.ends_with(".swift") {
            let kind = if is_test(&rel, name) {
                FileKind::Test
            } else if imports_ui(entry.path()) {
                FileKind::Ui
            } else {
                FileKind::Source
            };
            files.push((rel, kind));
        }
    }
    let has_unowned_file = files.iter().any(|(path, _)| {
        !packages
            .iter()
            .any(|p| p.dir.is_empty() || path.starts_with(&format!("{}/", p.dir)))
    });
    if packages.is_empty() || (!packages.iter().any(|p| p.dir.is_empty()) && has_unowned_file) {
        packages.push(Package {
            name: root
                .file_name()
                .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned()),
            dir: String::new(),
            src_root: if root.join("Sources").is_dir() {
                "Sources".into()
            } else {
                String::new()
            },
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        });
    }
    packages.sort_by(|a, b| a.dir.cmp(&b.dir));
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let files = files
        .into_iter()
        .map(|(path, kind)| {
            let package = packages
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
    Ok(Workspace { packages, files })
}

fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}

// ---- risks and imports -----------------------------------------------------------------------

/// String members that count, index or slice by grapheme cluster.
const GRAPHEME_MEMBERS: &[&str] = &[
    "count",
    "index",
    "startIndex",
    "endIndex",
    "prefix",
    "suffix",
    "dropFirst",
    "dropLast",
    "reversed",
    "first",
    "last",
    "unicodeScalars",
    "utf16",
];

/// The two sides of an arithmetic expression.
fn operands(node: Node) -> impl Iterator<Item = Node> {
    ["lhs", "rhs"]
        .into_iter()
        .filter_map(move |side| node.child_by_field_name(side))
}

/// `x / 2.0`: a `Double` result is infinity or NaN where an `Int` would trap.
fn has_float_operand(node: Node) -> bool {
    operands(node).any(|side| side.kind() == "real_literal")
}

/// `"a" + s`, and `s + "/" + t`, whose left side is such a join: strings cannot overflow.
/// Walked with a list, not recursion, and each node is answered once in `joins`: generated code
/// can chain thousands of additions.
fn is_string_join(node: Node, source: &str, joins: &mut HashMap<usize, bool>) -> bool {
    let mut pending = vec![(node, false)];
    while let Some((side, sides_read)) = pending.pop() {
        if joins.contains_key(&side.id()) {
            continue;
        }
        let joined = match side.kind() {
            "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => true,
            "additive_expression"
                if side
                    .child_by_field_name("op")
                    .is_some_and(|op| text(op, source) == "+") =>
            {
                if !sides_read {
                    // Back after both sides have their answer.
                    pending.push((side, true));
                    pending.extend(operands(side).map(|s| (s, false)));
                    continue;
                }
                operands(side).any(|s| joins.get(&s.id()) == Some(&true))
            }
            _ => false,
        };
        joins.insert(side.id(), joined);
    }
    joins.get(&node.id()) == Some(&true)
}

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Swift),
        ..FileFacts::default()
    };
    let Some(tree) = syntax::parse(&language(), source) else {
        return facts;
    };
    let root = tree.root_node();
    facts.parse_errors = usize::from(root.has_error());
    let uses_floats = source.contains("Double") || source.contains("Float");
    let add = |facts: &mut FileFacts, risk: Risk, node: Node| {
        facts
            .risks
            .entry(risk)
            .or_default()
            .push(syntax::line(node))
    };
    let mut joins = HashMap::new();
    syntax::walk(root, |node| match node.kind() {
        "import_declaration" => {
            let Some(module) = named_children(node)
                .into_iter()
                .find(|n| n.kind() == "identifier")
            else {
                return;
            };
            let spec = text(module, source).to_string();
            facts.imports.push(Import {
                specifier: spec,
                type_only: false,
                dynamic: false,
            });
        }
        "throw_keyword" | "catch_block" | "try_operator" => add(&mut facts, Risk::Exceptions, node),
        "await_expression" => add(&mut facts, Risk::Concurrency, node),
        "lambda_literal" => add(&mut facts, Risk::Callbacks, node),
        "for_statement" | "while_statement" | "repeat_while_statement" => facts.loops += 1,
        "class_declaration" => {
            let kind = node
                .child_by_field_name("declaration_kind")
                .map_or("", |k| text(k, source));
            if kind == "actor" {
                add(&mut facts, Risk::Concurrency, node);
            }
            if kind == "class"
                && named_children(node)
                    .iter()
                    .any(|n| n.kind() == "inheritance_specifier")
            {
                add(&mut facts, Risk::ClassInheritance, node);
            }
        }
        "multiplicative_expression" | "additive_expression" => {
            let op = node
                .child_by_field_name("op")
                .map_or("", |o| text(o, source));
            if matches!(op, "+" | "-" | "*" | "/" | "%")
                && !has_float_operand(node)
                && !is_string_join(node, source, &mut joins)
            {
                add(&mut facts, Risk::SwiftTraps, node);
            }
        }
        "bitwise_operation" => {
            let op = node
                .child_by_field_name("op")
                .map_or("", |o| text(o, source));
            if matches!(op, "<<" | ">>") {
                add(&mut facts, Risk::IntegerSemantics, node);
            }
        }
        "custom_operator" => {
            if matches!(text(node, source), "&+" | "&-" | "&*" | "&<<" | "&>>") {
                add(&mut facts, Risk::IntegerSemantics, node);
            }
        }
        "bang"
            if node
                .parent()
                .is_some_and(|p| p.kind() == "postfix_expression") =>
        {
            add(&mut facts, Risk::SwiftTraps, node)
        }
        "navigation_suffix" => {
            let member = node
                .child_by_field_name("suffix")
                .map_or("", |s| text(s, source));
            if GRAPHEME_MEMBERS.contains(&member) {
                add(&mut facts, Risk::GraphemeStrings, node);
            }
            if member == "random" {
                add(&mut facts, Risk::ClockAndRandom, node);
            }
        }
        "user_type" if hashed(text(node, source)) => {
            add(&mut facts, Risk::UnorderedIteration, node)
        }
        "user_type" => match text(node, source) {
            "Character" | "String.Index" => add(&mut facts, Risk::GraphemeStrings, node),
            "Mirror" => add(&mut facts, Risk::Reflection, node),
            "NSRegularExpression" | "Regex" => add(&mut facts, Risk::RegexSyntax, node),
            _ => {}
        },
        "dictionary_type" => add(&mut facts, Risk::UnorderedIteration, node),
        "interpolated_expression" if uses_floats => add(&mut facts, Risk::DoubleFormatting, node),
        "call_expression" => {
            let callee = named_children(node)
                .into_iter()
                .next()
                .map_or("", |c| text(c, source));
            if hashed(callee) {
                add(&mut facts, Risk::UnorderedIteration, node);
            }
            match callee {
                "Int" | "Int32" | "Int64" | "UInt" | "UInt8" | "fatalError" | "precondition" => {
                    add(&mut facts, Risk::SwiftTraps, node)
                }
                "Date" | "UUID" => add(&mut facts, Risk::ClockAndRandom, node),
                "Mirror" => add(&mut facts, Risk::Reflection, node),
                "NSRegularExpression" | "Regex" => add(&mut facts, Risk::RegexSyntax, node),
                "String" if uses_floats => add(&mut facts, Risk::DoubleFormatting, node),
                "DispatchQueue.main.async" | "DispatchQueue.global" | "Task" => {
                    add(&mut facts, Risk::Concurrency, node)
                }
                _ => {}
            }
        }
        _ => {}
    });
    let async_fn = |n: Node| {
        let mut cursor = n.walk();
        n.children(&mut cursor).any(|c| c.kind() == "async")
    };
    for decl in named_children(root) {
        if decl.kind() == "function_declaration" && async_fn(decl) {
            add(&mut facts, Risk::Async, decl);
        }
    }
    facts
}

/// Whether the file holds a regex literal, wherever it sits: a bare `/…/` or extended `#/…/#`.
/// A literal is its own syntax, so this asks the grammar instead of reading the text for it.
pub fn uses_regex(source: &str) -> bool {
    let Some(tree) = syntax::parse(&language(), source) else {
        return false;
    };
    let mut found = false;
    syntax::walk(tree.root_node(), |node| {
        found = found || node.kind() == "regex_literal";
    });
    found
}

pub fn resolve(spec: &str, index: &HashMap<&str, usize>, ws: &Workspace) -> super::Resolution {
    let module = spec.split('.').next().unwrap_or(spec).trim();
    if SYSTEM_MODULES.contains(&module) {
        return super::Resolution::Stdlib;
    }
    for pkg in &ws.packages {
        let dir = join(&pkg.src_root, module);
        if let Some((_, i)) = index
            .iter()
            .filter(|(f, _)| f.starts_with(&format!("{dir}/")))
            .min_by_key(|(f, _)| **f)
        {
            return super::Resolution::File(*i);
        }
    }
    super::Resolution::External(module.to_string())
}

pub fn lookup(name: &str) -> Option<CrateMatch> {
    crate::crates::find("swift", name)
}

// ---- types -----------------------------------------------------------------------------------

/// Split at top-level commas (outside `<>`, `[]` and `()`).
fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// The position of the top-level `:` of a dictionary type's inside, `K: V`.
fn top_colon(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in text.char_indices() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            ':' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn element(inner: Result<String, String>) -> Result<String, String> {
    inner.map(|i| {
        if i.contains(' ') {
            format!("({i})[]")
        } else {
            format!("{i}[]")
        }
    })
}

fn dictionary(key: &str, value: &str, whole: &str) -> Result<String, String> {
    if swift_to_ts(key)? != "string" {
        return Err(format!("`{whole}`: JSON object keys are strings"));
    }
    Ok(format!("Record<string, {}>", swift_to_ts(value)?))
}

/// A Swift type in the TS-like dialect, or why the bridge cannot carry it.
pub fn swift_to_ts(t: &str) -> Result<String, String> {
    let t = t.trim();
    let t = super::strip_outer_parens(t)
        .filter(|inner| split_top(inner).len() == 1)
        .unwrap_or(t);
    if t.contains("->") {
        return Err("takes or returns a closure".into());
    }
    if t.starts_with("inout ") {
        return Err("takes an `inout` parameter".into());
    }
    if t.starts_with("some ") || t.starts_with("any ") {
        return Err(format!("uses an existential or opaque type `{t}`"));
    }
    if let Some(inner) = t.strip_suffix('?').or_else(|| t.strip_suffix('!')) {
        return swift_to_ts(inner).map(|i| format!("{i} | undefined"));
    }
    if let Some(inside) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return match top_colon(inside) {
            Some(i) => dictionary(&inside[..i], &inside[i + 1..], t),
            None => element(swift_to_ts(inside)),
        };
    }
    if t.starts_with('(') {
        return if t == "()" {
            Ok("void".into())
        } else {
            Err("uses a tuple".into())
        };
    }
    let (head, args) = match t.find('<') {
        Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1])),
        _ => (t, Vec::new()),
    };
    let head = head.trim().strip_prefix("Swift.").unwrap_or(head.trim());
    let arg = |i: usize| -> Result<String, String> {
        args.get(i)
            .map_or_else(|| Err(format!("raw `{head}`")), |a| swift_to_ts(a))
    };
    Ok(match head {
        "String" => "string".into(),
        "Int" | "Int64" | "Int32" | "Int16" | "Int8" | "UInt32" | "UInt16" | "UInt8" => {
            "int".into()
        }
        // Unsigned integers cross as JSON numbers like every other integer; `codegen_swift` gives the
        // port `u64` so the upper half of the range survives (issue #1045, as Go's `uint64` does).
        "UInt" | "UInt64" => "int".into(),
        "Double" | "Float" | "Float64" | "Float32" => "number".into(),
        "Bool" => "boolean".into(),
        "Void" | "Never" => "void".into(),
        "Optional" => format!("{} | undefined", arg(0)?),
        "Array" | "ContiguousArray" => return element(arg(0)),
        "Dictionary" => {
            return match args.as_slice() {
                [k, v] => dictionary(k, v, t),
                _ => Err(format!("raw `{head}`")),
            };
        }
        "Set" => return Err("uses a `Set`, whose order changes from run to run".into()),
        "Character" => return Err("uses a `Character`: one grapheme cluster".into()),
        "Substring" => return Err("uses a `Substring`, which shares its string's storage".into()),
        "Any" | "AnyObject" => return Err("takes or returns `Any`: values of any type".into()),
        "Decimal" => return Err("uses `Decimal`, a decimal no JSON number keeps exactly".into()),
        "Date" | "URL" | "Data" | "UUID" => {
            return Err(format!("uses the Foundation type `{head}`"));
        }
        other => return Err(super::uses_class(other)),
    })
}

// ---- signatures ------------------------------------------------------------------------------

/// One parameter of a Swift function as declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwiftParam {
    /// The argument label callers write; `None` for `_`.
    pub label: Option<String>,
    /// The name inside the function.
    pub name: String,
    pub ty: String,
    pub default: Option<String>,
    pub variadic: bool,
}

/// A Swift function declaration, read from its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwiftSig {
    pub name: String,
    pub params: Vec<SwiftParam>,
    pub throws: bool,
    pub rethrows: bool,
    pub thrown_type: Option<String>,
    pub is_async: bool,
    pub generic: bool,
    /// The result type, with implicitly unwrapped optionals normalized to `?`; `()` when absent.
    pub ret: String,
}

impl SwiftSig {
    pub(crate) fn parameter_names(&self) -> Vec<String> {
        let rust_names: std::collections::HashSet<_> = self
            .params
            .iter()
            .map(|param| crate::bridge::snake_case(&param.name))
            .collect();
        self.params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                if param.name != "_" {
                    return param.name.clone();
                }
                let mut name = format!("ra_ignored_{index}");
                while rust_names.contains(&name)
                    || self.params.iter().any(|other| {
                        other.name.trim_matches('`') == name
                            || other
                                .label
                                .as_ref()
                                .is_some_and(|label| label.trim_matches('`') == name)
                    })
                {
                    name.push('_');
                }
                name
            })
            .collect()
    }
}

pub(crate) struct SwiftParamSpan {
    pub range: std::ops::Range<usize>,
    pub has_explicit_label: bool,
}

fn strip_comments(node: Node, source: &str, range: std::ops::Range<usize>) -> String {
    let Some(full) = source.get(range.clone()) else {
        return String::new();
    };
    let mut found = Vec::new();
    syntax::walk(node, |c| {
        if matches!(c.kind(), "comment" | "multiline_comment")
            && c.start_byte() >= range.start
            && c.end_byte() <= range.end
        {
            found.push(c.byte_range());
        }
    });
    if found.is_empty() {
        return full.to_string();
    }
    let mut out = String::with_capacity(full.len());
    let mut at = range.start;
    for span in found {
        if span.start < at {
            continue;
        }
        out.push_str(&source[at..span.start]);
        out.push(' ');
        at = span.end;
    }
    out.push_str(&source[at..range.end]);
    out
}

fn signature_type(node: Node, source: &str) -> String {
    let mut ty = strip_comments(node, source, node.byte_range())
        .trim()
        .to_string();
    let mut next = node.next_sibling();
    while let Some(extra) = next.filter(Node::is_extra) {
        next = extra.next_sibling();
    }
    if next.is_some_and(|sibling| sibling.kind() == "!") {
        ty.push('?');
    }
    ty
}

fn read_signature(function: Node, source: &str) -> Option<(SwiftSig, Vec<SwiftParamSpan>)> {
    let name = text(function.child_by_field_name("name")?, source).to_string();
    let mut params = Vec::new();
    let mut spans = Vec::new();
    let mut throws = false;
    let mut rethrows = false;
    let mut thrown_type = None;
    let mut is_async = false;
    let mut generic = false;
    let mut ret = None;
    let mut after_arrow = false;
    let mut cursor = function.walk();
    let children: Vec<(Option<&str>, Node)> = function
        .children(&mut cursor)
        .enumerate()
        .map(|(i, c)| (function.field_name_for_child(i as u32), c))
        .collect();
    for (field, child) in children {
        match child.kind() {
            "parameter" => {
                let mut label = None;
                let mut pname = None;
                let mut ty = None;
                let mut variadic = false;
                let mut c2 = child.walk();
                let inner: Vec<(Option<&str>, Node)> = child
                    .children(&mut c2)
                    .enumerate()
                    .map(|(i, c)| (child.field_name_for_child(i as u32), c))
                    .collect();
                let mut modifiers = String::new();
                for (f, n) in inner {
                    match (f, n.kind()) {
                        (Some("external_name"), _) => label = Some(text(n, source).to_string()),
                        (Some("name"), "simple_identifier") if pname.is_none() => {
                            pname = Some((text(n, source).to_string(), n.byte_range()));
                        }
                        (_, "parameter_modifiers") => {
                            modifiers = format!("{} ", text(n, source));
                        }
                        (_, "...") => variadic = true,
                        (Some("name"), _) => {
                            ty = Some(format!("{modifiers}{}", signature_type(n, source)));
                        }
                        _ => {}
                    }
                }
                let (pname, name_range) = pname?;
                let has_explicit_label = label.is_some();
                let label = match label.as_deref() {
                    Some("_") => None,
                    Some(l) => Some(l.to_string()),
                    None if pname == "_" => None,
                    None => Some(pname.clone()),
                };
                params.push(SwiftParam {
                    label,
                    name: pname,
                    ty: ty.unwrap_or_else(|| "Any".into()),
                    default: None,
                    variadic,
                });
                spans.push(SwiftParamSpan {
                    range: name_range,
                    has_explicit_label,
                });
            }
            _ if field == Some("default_value") => {
                if let Some(last) = params.last_mut() {
                    last.default = Some(text(child, source).to_string());
                }
            }
            "type_parameters" => generic = true,
            "async" => is_async = true,
            "throws" => {
                if text(child, source).starts_with("rethrows") {
                    rethrows = true;
                } else {
                    throws = true;
                }
            }
            "throws_clause" => {
                throws = true;
                let ty = child
                    .child_by_field_name("type")
                    .map(|t| {
                        strip_comments(t, source, t.byte_range())
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                if !ty.is_empty() {
                    thrown_type = Some(ty);
                }
            }
            "->" => after_arrow = true,
            "type_constraints" => generic = true,
            _ if after_arrow && ret.is_none() && field == Some("name") => {
                ret = Some(signature_type(child, source));
            }
            _ => {}
        }
    }
    Some((
        SwiftSig {
            name,
            params,
            throws,
            rethrows,
            thrown_type,
            is_async,
            generic,
            ret: ret.unwrap_or_else(|| "()".into()),
        },
        spans,
    ))
}

/// Reads a declaration back from an export's `prototype` (`func f(_ a: Int) throws -> Int`).
pub fn signature(prototype: &str) -> Option<SwiftSig> {
    signature_with_spans(prototype).map(|(signature, _)| signature)
}

pub(crate) fn signature_with_spans(prototype: &str) -> Option<(SwiftSig, Vec<SwiftParamSpan>)> {
    let source = format!("{prototype} {{}}\n");
    let tree = syntax::parse(&language(), &source)?;
    let function = named_children(tree.root_node())
        .into_iter()
        .find(|n| n.kind() == "function_declaration")?;
    read_signature(function, &source)
}

// ---- exports ---------------------------------------------------------------------------------

fn visibility(function: Node, source: &str) -> Option<String> {
    let modifiers = named_children(function)
        .into_iter()
        .find(|n| n.kind() == "modifiers")?;
    named_children(modifiers)
        .into_iter()
        .find(|n| n.kind() == "visibility_modifier")
        .map(|n| text(n, source).to_string())
}

fn has_attribute(function: Node, source: &str, name: &str) -> bool {
    named_children(function)
        .into_iter()
        .filter(|n| n.kind() == "modifiers")
        .any(|m| text(m, source).contains(name))
}

/// The functions a declaration's body calls, by the name written at the call.
fn calls(function: Node, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(body) = function.child_by_field_name("body") else {
        return out;
    };
    syntax::walk(body, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(callee) = named_children(node).into_iter().next() else {
            return;
        };
        let call: String = text(callee, source).split_whitespace().collect();
        if !call.is_empty()
            && call
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            && !out.contains(&call)
        {
            out.push(call);
        }
    });
    out
}

fn literal_default(d: &str) -> bool {
    let number = d.strip_prefix(['-', '+']).unwrap_or(d);
    let numeric = number.starts_with(|c: char| c.is_ascii_digit())
        && number.chars().all(|c| {
            c.is_ascii_hexdigit()
                || matches!(c, 'x' | 'X' | 'o' | 'p' | 'P' | '_' | '.' | '+' | '-')
        });
    numeric || string_literal(d) || matches!(d, "true" | "false" | "nil" | "[]" | "[:]")
}

/// A single Swift string, with no interpolation or expression after its first closing quote.
/// Escapes consume their next byte, so an escaped backslash cannot start an interpolation.
fn string_literal(d: &str) -> bool {
    if d.contains(['\n', '\r']) {
        return false;
    }
    let bytes = d.as_bytes();
    let n = bytes.iter().take_while(|&&b| b == b'#').count();
    let hashes = &bytes[..n];
    let Some(mut rest) = bytes[n..].strip_prefix(b"\"") else {
        return false;
    };
    if rest.starts_with(b"\"\"") {
        return false;
    }
    while let Some((&byte, next)) = rest.split_first() {
        rest = next;
        if byte == b'"' && rest.starts_with(hashes) {
            return rest.len() == n;
        }
        if byte == b'\\'
            && let Some(escaped) = rest.strip_prefix(hashes)
        {
            match escaped.split_first() {
                None | Some((b'(', _)) => return false,
                Some((_, tail)) => rest = tail,
            }
        }
    }
    false
}

fn is_name_path(d: &str) -> bool {
    d.split('.').all(|part| {
        part.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn type_aliases(root: Node<'_>, source: &str) -> Vec<super::TypeAlias> {
    named_children(root)
        .into_iter()
        .filter(|node| node.kind() == "typealias_declaration")
        .filter_map(|node| {
            let name = node.child_by_field_name("name")?;
            let value = node.child_by_field_name("value")?;
            Some(super::TypeAlias {
                name: text(name, source).to_string(),
                target: text(value, source).to_string(),
                generic: named_children(node)
                    .iter()
                    .any(|child| child.kind() == "type_parameters"),
            })
        })
        .collect()
}

// These names are declared or referenced as Swift types or modules by the generated wrapper,
// codec, or driver. Copying a selected alias with one of these names into the wrapper can either
// redeclare a generated type or change which standard type or module a generated helper refers to.
const GENERATED_TYPE_NAMES: &[&str] = &[
    "Array",
    "Bool",
    "Character",
    "CommandLine",
    "ContiguousArray",
    "CustomStringConvertible",
    "Data",
    "Date",
    "Dictionary",
    "Double",
    "Error",
    "FileHandle",
    "FileManager",
    "Float",
    "Foundation",
    "Int",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "Optional",
    "ProcessInfo",
    "RACodable",
    "RAJSON",
    "RAJSONError",
    "RAOutcome",
    "RAParser",
    "Result",
    "String",
    "Swift",
    "UInt",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "Unicode",
    "URL",
    "UTF8",
];

fn generated_type_shadowing_alias(resolved: &super::ResolvedAlias) -> Option<String> {
    resolved
        .expansions
        .iter()
        .find(|(name, _)| GENERATED_TYPE_NAMES.contains(&name.as_str()))
        .map(|(name, _)| {
            format!("type alias `{name}` shadows a type used by the generated Swift code")
        })
}

fn contains_unqualified_type_name(ty: &str, name: &str) -> bool {
    ty.match_indices(name).any(|(start, matched)| {
        let end = start + matched.len();
        let identifier = |ch: char| ch.is_alphanumeric() || ch == '_';
        let before = ty[..start].chars().next_back();
        let after = ty[end..].chars().next();
        if before.is_some_and(identifier) || after.is_some_and(identifier) {
            return false;
        }
        let before = ty[..start].chars().rev().find(|ch| !ch.is_whitespace());
        let after = ty[end..].chars().find(|ch| !ch.is_whitespace());
        before != Some('.') && after != Some('.')
    })
}

/// Top-level aliases used by bridged signatures, as written, for the wrapper that replaces the
/// source file. Dependencies of an alias chain are retained too.
pub(crate) fn type_alias_declarations(
    source: &str,
    signature_types: &[&str],
    additional_generated_type_names: &[&str],
) -> Result<Vec<String>, String> {
    let Some(tree) = syntax::parse(&language(), source) else {
        return Ok(Vec::new());
    };
    let declarations: Vec<_> = named_children(tree.root_node())
        .into_iter()
        .filter(|node| node.kind() == "typealias_declaration")
        .filter_map(|node| {
            let name = text(node.child_by_field_name("name")?, source).to_string();
            let target = text(node.child_by_field_name("value")?, source).to_string();
            Some((name, target, text(node, source).trim().to_string()))
        })
        .collect();
    let mut needed: Vec<String> = declarations
        .iter()
        .filter(|(name, _, _)| {
            signature_types
                .iter()
                .any(|ty| contains_unqualified_type_name(ty, name))
        })
        .map(|(name, _, _)| name.clone())
        .collect();
    loop {
        let before = needed.len();
        for (name, _, _) in &declarations {
            if needed.contains(name) {
                continue;
            }
            if declarations.iter().any(|(parent, parent_target, _)| {
                needed.contains(parent) && contains_unqualified_type_name(parent_target, name)
            }) {
                needed.push(name.clone());
            }
        }
        if needed.len() == before {
            break;
        }
    }
    if let Some(name) = needed
        .iter()
        .find(|name| additional_generated_type_names.contains(&name.as_str()))
    {
        return Err(format!(
            "type alias `{name}` shadows a type used by the generated Swift code"
        ));
    }
    Ok(declarations
        .into_iter()
        .filter(|(name, _, _)| needed.contains(name))
        .map(|(_, _, declaration)| declaration)
        .collect())
}

fn function_export(
    path: &str,
    function: Node,
    source: &str,
    aliases: &[super::TypeAlias],
) -> Option<ExportedFn> {
    let vis = visibility(function, source);
    if matches!(vis.as_deref(), Some("private" | "fileprivate")) {
        return None;
    }
    let (sig, _) = read_signature(function, source)?;
    let mut blocker: Option<String> = None;
    if sig.generic {
        blocker = Some("generic: the wrapper needs concrete types".into());
    }
    if sig.is_async {
        blocker.get_or_insert_with(|| "is async".into());
    }
    if sig.rethrows {
        blocker.get_or_insert_with(|| "rethrows: takes a throwing closure".into());
    }
    if let Some(err) = sig
        .thrown_type
        .as_deref()
        .filter(|t| !matches!(*t, "any Error" | "any Swift.Error"))
    {
        blocker.get_or_insert_with(|| {
            format!("typed throws (`throws({err})`): the wrapper throws its own error type")
        });
    }
    if has_attribute(function, source, "@objc") {
        blocker.get_or_insert_with(|| "is `@objc`: Objective-C callers bind it by selector".into());
    }
    // The driver that records a unit calls every function from a plain `fileprivate func`, which is
    // nonisolated and synchronous: `swiftc` refuses to call a main-actor function from there, and the
    // whole driver stops compiling, taking the unit's other functions with it.
    if has_attribute(function, source, "@MainActor") {
        blocker.get_or_insert_with(|| {
            "is `@MainActor`: the driver calls a function from a synchronous, nonisolated context".into()
        });
    }
    let mut params = Vec::new();
    for (p, name) in sig.params.iter().zip(sig.parameter_names()) {
        if p.variadic {
            blocker.get_or_insert_with(|| format!("takes a variadic parameter `{}`", p.name));
        }
        let resolved = super::resolve_type_aliases(&p.ty, aliases);
        if let Ok(resolved) = &resolved
            && let Some(reason) = generated_type_shadowing_alias(resolved)
        {
            blocker.get_or_insert(reason);
        }
        let native_type = resolved
            .as_ref()
            .map_or_else(|_| p.ty.clone(), |resolved| resolved.text.clone());
        let ts_type = match resolved {
            Ok(resolved) => swift_to_ts(&resolved.text).unwrap_or_else(|reason| {
                blocker.get_or_insert_with(|| {
                    super::alias_mapping_reason(&resolved, reason, |target| {
                        swift_to_ts(target).err()
                    })
                });
                "unknown".into()
            }),
            Err(reason) => {
                blocker.get_or_insert(reason);
                "unknown".into()
            }
        };
        if let Some(d) = p.default.as_deref().map(str::trim)
            && !literal_default(d)
        {
            blocker.get_or_insert_with(|| {
                if is_name_path(d) {
                    format!("has a default that names `{d}`, which the wrapper cannot see")
                } else {
                    format!(
                        "has a default (`{d}`) that is not a literal, which the wrapper cannot copy"
                    )
                }
            });
        }
        params.push(Param {
            name,
            ts_type,
            native_type: Some(native_type),
            ..Default::default()
        });
    }
    let resolved_return = super::resolve_type_aliases(&sig.ret, aliases);
    if let Ok(resolved) = &resolved_return
        && let Some(reason) = generated_type_shadowing_alias(resolved)
    {
        blocker.get_or_insert(reason);
    }
    let native_return = resolved_return
        .as_ref()
        .map_or_else(|_| sig.ret.clone(), |resolved| resolved.text.clone());
    let returns = match resolved_return {
        Ok(resolved) => swift_to_ts(&resolved.text).unwrap_or_else(|reason| {
            blocker.get_or_insert_with(|| {
                super::alias_mapping_reason(&resolved, reason, |target| swift_to_ts(target).err())
            });
            "unknown".into()
        }),
        Err(reason) => {
            blocker.get_or_insert(reason);
            "unknown".into()
        }
    };
    let mut cursor = function.walk();
    let start = function
        .children(&mut cursor)
        .find(|n| n.kind() == "func")
        .map_or(function.start_byte(), |n| n.start_byte());
    let end = function
        .child_by_field_name("body")
        .map_or(function.end_byte(), |b| b.start_byte());
    // Flatten the declaration without rewriting spaces or tabs inside a default string.
    let declared: String = strip_comments(function, source, start..end)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let prototype = if vis.as_deref() == Some("public") {
        format!("public {declared}")
    } else {
        declared
    };
    if blocker.is_none() {
        let names: Vec<&str> = sig.params.iter().map(|p| p.name.as_str()).collect();
        blocker = super::effects::reason(super::Lang::Swift, &names, text(function, source));
    }
    Some(ExportedFn {
        name: sig.name.clone(),
        file: path.to_string(),
        line: syntax::line(function),
        params,
        returns,
        is_async: sig.is_async,
        native_return: Some(native_return),
        prototype: Some(prototype),
        blocker,
        calls: calls(function, source),
        ..Default::default()
    })
}

/// The top-level functions of a Swift file that the rest of its module can call (not `private`
/// or `fileprivate`).
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    if !path.ends_with(".swift") || path.ends_with("Package.swift") {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    let aliases = type_aliases(tree.root_node(), source);
    let mut out: Vec<ExportedFn> = named_children(tree.root_node())
        .into_iter()
        .filter(|n| n.kind() == "function_declaration")
        .filter_map(|n| function_export(path, n, source, &aliases))
        .collect();
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for f in &out {
        *counts.entry(f.name.clone()).or_default() += 1;
    }
    for f in &mut out {
        if counts.get(&f.name).copied().unwrap_or(0) > 1 {
            f.blocker = Some(super::OVERLOADED.into());
        }
    }
    out
}

/// Whether a type or the callee of a call names `Set` or `Dictionary`, with or without their
/// generic arguments and the `Swift.` module: Swift seeds their hash per process, so their order
/// changes from one run to the next.
fn hashed(name: &str) -> bool {
    let name = name.trim();
    let name = name.strip_prefix("Swift.").unwrap_or(name);
    let base = name.split('<').next().unwrap_or(name).trim_end();
    let args = name[base.len()..].trim_start();
    matches!(base, "Set" | "Dictionary")
        && (args.is_empty() || (args.starts_with('<') && args.ends_with('>')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_swift_urls() {
        assert_eq!(
            package_dependencies(
                r###".package(url: ##"https://github.com/apple/swift-collections.git"##, from: "1.0.0")"###
            ),
            ["swift-collections"]
        );
        assert_eq!(package_name(r###"(url: ##"broken"#)"###), None);
    }

    #[test]
    fn same_file_typealiases_resolve_or_name_the_alias() {
        let src = r#"public typealias Row = [Int]
typealias Rows = [Row]
typealias ID = UInt64
typealias OptionalID = ID?
typealias Bad = Set<Int>
typealias A = B
typealias B = A
typealias Pair<T> = (T, T)

public func rowSum(_ row: Row) -> Int { row.reduce(0, +) }
func nested(_ rows: Rows, optional: Row?) -> Int { 0 }
func identity(_ value: ID) -> ID { value }
func nestedOptional(_ value: OptionalID?) -> OptionalID? { value }
func refused(_ value: Bad) -> Int { 0 }
func containingAlias(_ rows: Set<Row>) -> Int { 0 }
func cyclic(_ value: A) -> Int { 0 }
func generic(_ value: Pair<Int>) -> Int { 0 }
"#;
        let out = exports("Sources/Rows.swift", src);
        let find = |name: &str| out.iter().find(|f| f.name == name).unwrap();
        assert_eq!(find("rowSum").params[0].ts_type, "int[]");
        assert_eq!(find("nested").params[0].ts_type, "int[][]");
        assert_eq!(find("nested").params[1].ts_type, "int[] | undefined");
        assert_eq!(
            find("identity").params[0].native_type.as_deref(),
            Some("UInt64")
        );
        assert_eq!(find("identity").native_return.as_deref(), Some("UInt64"));
        assert_eq!(
            find("nestedOptional").params[0].native_type.as_deref(),
            Some("(UInt64?)?")
        );
        assert_eq!(
            find("nestedOptional").native_return.as_deref(),
            Some("(UInt64?)?")
        );
        for name in ["rowSum", "nested", "identity", "nestedOptional"] {
            assert_eq!(find(name).blocker, None, "{name}: {out:?}");
        }
        assert_eq!(
            find("cyclic").blocker.as_deref(),
            Some("type alias cycle: A -> B -> A")
        );
        assert_eq!(
            find("generic").blocker.as_deref(),
            Some("generic type alias `Pair` is not supported")
        );
        assert_eq!(
            find("refused").blocker.as_deref(),
            Some(
                "type alias `Bad` resolves to `Set<Int>`: uses a `Set`, whose order changes from run to run"
            )
        );
        assert_eq!(
            find("containingAlias").blocker.as_deref(),
            Some("uses a `Set`, whose order changes from run to run")
        );
    }

    #[test]
    fn wrapper_alias_selection_ignores_qualified_type_components() {
        let source = "private typealias Int = Set<Swift.Int>\n\
                      typealias Row = [Swift.Int]\n\
                      typealias Rows = Array<Row>\n";
        assert!(
            type_alias_declarations(source, &["Swift.Int"], &[])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            type_alias_declarations(source, &["Rows"], &[]).unwrap(),
            ["typealias Row = [Swift.Int]", "typealias Rows = Array<Row>"]
        );
    }

    #[test]
    fn a_signature_alias_cannot_shadow_a_generated_codec_type() {
        let source = "typealias Int = Swift.Int64\n\
                      typealias Row = [Int]\n\
                      func echo(_ xs: Row) -> Row { xs }\n";
        let out = exports("Rows.swift", source);
        let echo = out.iter().find(|f| f.name == "echo").unwrap();
        assert_eq!(
            echo.blocker.as_deref(),
            Some("type alias `Int` shadows a type used by the generated Swift code")
        );
    }

    #[test]
    fn a_signature_alias_cannot_shadow_the_swift_module_used_by_the_driver() {
        let source = "typealias Swift = Int\n\
                      func echo(_ value: Swift) -> Swift { value }\n";
        let out = exports("Echo.swift", source);
        let echo = out.iter().find(|f| f.name == "echo").unwrap();
        assert_eq!(
            echo.blocker.as_deref(),
            Some("type alias `Swift` shadows a type used by the generated Swift code")
        );
    }

    #[test]
    fn a_result_alias_cannot_shadow_the_generated_wrapper_result() {
        let source = "typealias Result = Swift.Int\n\
                      func echo(_ value: Result) -> Result { value }\n";
        let out = exports("Result.swift", source);
        let echo = out.iter().find(|f| f.name == "echo").unwrap();
        assert_eq!(
            echo.blocker.as_deref(),
            Some("type alias `Result` shadows a type used by the generated Swift code")
        );
    }

    #[test]
    fn omitted_return_does_not_resolve_a_void_alias() {
        let source = "typealias Void = Swift.Int\n\
                      func implicit() {}\n\
                      func explicit() -> Void { 1 }\n";
        let out = exports("Finish.swift", source);
        let implicit = out.iter().find(|f| f.name == "implicit").unwrap();
        assert_eq!(implicit.blocker, None, "{out:?}");
        assert_eq!(implicit.returns, "void");
        assert_eq!(implicit.native_return.as_deref(), Some("()"));

        let explicit = out.iter().find(|f| f.name == "explicit").unwrap();
        assert_eq!(explicit.blocker, None, "{out:?}");
        assert_eq!(explicit.returns, "int");
        assert_eq!(explicit.native_return.as_deref(), Some("Swift.Int"));
    }

    #[test]
    fn types_map_to_the_dialect_or_a_reason() {
        for (swift, ts) in [
            ("String", "string"),
            ("Int", "int"),
            ("Swift.Int32", "int"),
            ("Double", "number"),
            ("Bool", "boolean"),
            ("Void", "void"),
            ("()", "void"),
            ("Int?", "int | undefined"),
            ("Optional<String>", "string | undefined"),
            ("[String]", "string[]"),
            ("Array<Int>", "int[]"),
            ("[Int?]", "(int | undefined)[]"),
            ("[String: Int]", "Record<string, int>"),
            ("Dictionary<String, [Double]>", "Record<string, number[]>"),
            (
                "[String: [String: Bool]]",
                "Record<string, Record<string, boolean>>",
            ),
        ] {
            assert_eq!(swift_to_ts(swift), Ok(ts.to_string()), "{swift}");
        }
        for (swift, reason) in [
            ("(Int) -> Int", "closure"),
            ("inout Int", "inout"),
            ("[Int: String]", "keys are strings"),
            ("Set<Int>", "order changes"),
            ("(Int, String)", "tuple"),
            ("Point", "uses the class `Point`"),
            ("Character", "grapheme"),
        ] {
            let got = swift_to_ts(swift).unwrap_err();
            assert!(got.contains(reason), "{swift}: {got}");
        }
    }

    #[test]
    fn a_prototype_reads_back_with_labels_and_defaults() {
        let sig =
            signature("public func add(_ a: Int, to b: Int = 2, c: [String: Int]) throws -> Int")
                .unwrap();
        assert_eq!(sig.name, "add");
        assert!(sig.throws && !sig.rethrows && !sig.is_async && !sig.generic);
        assert_eq!(sig.ret, "Int");
        let read: Vec<(Option<&str>, &str, &str, Option<&str>)> = sig
            .params
            .iter()
            .map(|p| {
                (
                    p.label.as_deref(),
                    p.name.as_str(),
                    p.ty.as_str(),
                    p.default.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (None, "a", "Int", None),
                (Some("to"), "b", "Int", Some("2")),
                (Some("c"), "c", "[String: Int]", None),
            ]
        );
        assert_eq!(signature("func f()").unwrap().ret, "()");
    }

    #[test]
    fn implicitly_unwrapped_optionals_keep_signature_and_export_optionality() {
        for (base, dialect) in [
            ("UInt64", "int"),
            ("UInt", "int"),
            ("Int64", "int"),
            ("Int", "int"),
            ("Swift.UInt64", "int"),
            ("Swift.Int", "int"),
            ("[UInt64]", "int[]"),
        ] {
            for (suffix, normalized, optional) in
                [("!", "?", true), ("?", "?", true), ("", "", false)]
            {
                let prototype =
                    format!("public func echo(_ input: {base}{suffix}) -> {base}{suffix}");
                let expected = format!("{base}{normalized}");
                let sig = signature(&prototype).unwrap();
                assert_eq!(
                    (sig.params[0].ty.as_str(), sig.ret.as_str()),
                    (expected.as_str(), expected.as_str()),
                    "{prototype}"
                );
                let source = format!("{prototype} {{ return input }}");
                let out = exports("Sources/Echo.swift", &source);
                assert_eq!(out.len(), 1, "{source}");
                let f = &out[0];
                assert_eq!(f.blocker, None, "{source}");
                assert_eq!(f.prototype.as_deref(), Some(prototype.as_str()));
                assert_eq!(f.params[0].native_type.as_deref(), Some(expected.as_str()));
                assert_eq!(f.native_return.as_deref(), Some(expected.as_str()));
                let expected_dialect = if optional {
                    format!("{dialect} | undefined")
                } else {
                    dialect.to_string()
                };
                assert_eq!(f.params[0].ts_type, expected_dialect, "{source}");
                assert_eq!(f.returns, expected_dialect, "{source}");
            }
        }
    }

    #[test]
    fn implicitly_unwrapped_optionals_generate_optional_driver_bindings() {
        let source = "public func echo(_ input: UInt64!) -> UInt64! { return input }\n\
                      public func signed(_ input: Int64!) -> Int64! { return input }";
        let m: crate::bridge::Manifest = serde_json::from_value(serde_json::json!({
            "schema": "",
            "root": "",
            "unit": "Sources/Echo.swift",
            "language": super::super::Lang::Swift,
            "kind": crate::bridge::Kind::Ffi,
            "crate_name": "echo-rs",
            "exports": exports("Sources/Echo.swift", source)
        }))
        .unwrap();
        let driver = crate::codegen_swift::driver(&m, false);
        assert!(
            driver.contains("let p0: UInt64?"),
            "missing optional unsigned binding"
        );
        assert!(
            driver.contains("let p0: Int64?"),
            "missing optional signed binding"
        );
        let wrapper = crate::codegen_swift::wrapper(&m).unwrap();
        for prototype in [
            "public func echo(_ input: UInt64!) -> UInt64!",
            "public func signed(_ input: Int64!) -> Int64!",
        ] {
            assert!(wrapper.contains(prototype), "{prototype}");
        }
        assert_eq!(
            crate::codegen_swift::unsigned_port_type(
                m.exports[0].params[0].native_type.as_deref().unwrap()
            )
            .as_deref(),
            Some("Option<u64>")
        );
        assert_eq!(
            crate::codegen_swift::unsigned_port_type(
                m.exports[0].native_return.as_deref().unwrap()
            )
            .as_deref(),
            Some("Option<u64>")
        );
    }

    #[test]
    fn exports_are_top_level_and_visible() {
        let src = r###"import Foundation

enum ParseError: Error { case empty }

/// Doc.
public func parse(_ text: String) throws -> Int { 0 }
func shout(word w: String) -> String { w }
private func hidden() {}
fileprivate func alsoHidden() {}
func generic<T>(_ x: T) -> T { x }
func later() async -> Int { 1 }
func apply(_ f: (Int) -> Int) -> Int { f(1) }
func sum(_ xs: Int...) -> Int { 0 }
func twice(_ x: Int) -> Int { x }
func twice(_ x: Double) -> Double { x }
@objc public func legacy() -> Int { 0 }
struct S { func method() {} }
extension S { func more() {} }
let defaultWidth = 8
public enum Fill { public static let dash = "-" }
public func pad(_ s: String, width: Int = defaultWidth, fill: String = Fill.dash) -> String { s }
func fill(_ s: String, fill: String = Fill.dash) -> String { s }
func join(_ xs: [String], sep: String = ", ", raw: String = #"\"#, raw2: String = ##"a"#b"##, width: Int = 8, neg: Int = -1, big: Int = 0x1_F, on: Bool = true, tag: String? = nil, more: [Int] = [], seen: [String: Int] = [:], k: Double = 1.5e3) -> String { sep }
func scaled(by k: Double = Double.pi * 2) -> Double { k }
func greet(_ name: String, note: String = "hi \(defaultWidth)") -> String { note }
func rawGreet(_ name: String, note: String = #"hi \#(defaultWidth)"#) -> String { note }
"###;
        let out = exports("Sources/Lib/Text.swift", src);
        let got: Vec<(&str, Option<&str>)> = out
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("parse", None),
                ("shout", None),
                ("generic", Some("generic: the wrapper needs concrete types")),
                ("later", Some("is async")),
                ("apply", Some("takes or returns a closure")),
                ("sum", Some("takes a variadic parameter `xs`")),
                ("twice", Some(crate::lang::OVERLOADED)),
                ("twice", Some(crate::lang::OVERLOADED)),
                (
                    "legacy",
                    Some("is `@objc`: Objective-C callers bind it by selector")
                ),
                (
                    "pad",
                    Some("has a default that names `defaultWidth`, which the wrapper cannot see")
                ),
                (
                    "fill",
                    Some("has a default that names `Fill.dash`, which the wrapper cannot see")
                ),
                ("join", None),
                (
                    "scaled",
                    Some(
                        "has a default (`Double.pi * 2`) that is not a literal, which the wrapper cannot copy"
                    )
                ),
                (
                    "greet",
                    Some(
                        "has a default (`\"hi \\(defaultWidth)\"`) that is not a literal, which the wrapper cannot copy"
                    )
                ),
                (
                    "rawGreet",
                    Some(
                        "has a default (`#\"hi \\#(defaultWidth)\"#`) that is not a literal, which the wrapper cannot copy"
                    )
                ),
            ]
        );
        assert_eq!(
            out[0].prototype.as_deref(),
            Some("public func parse(_ text: String) throws -> Int")
        );
        assert_eq!(out[0].params[0].ts_type, "string");
        assert_eq!(out[0].returns, "int");
        assert_eq!(
            out[1].prototype.as_deref(),
            Some("func shout(word w: String) -> String")
        );
        assert_eq!(out[1].params[0].name, "w");
    }

    #[test]
    fn a_main_actor_function_stays_in_swift() {
        // The driver that records a unit calls each function from a `fileprivate func` of its own,
        // which is nonisolated and synchronous. `swiftc` refuses to call a main-actor function from
        // there, so a unit holding one did not record at all: the driver failed to compile and took
        // the unit's other functions with it.
        let src = "@MainActor\npublic func bump() -> Int { 1 }\n\n\
                   @MainActor public func reset(_ to: Int) -> Int { to }\n\n\
                   public func plain(_ x: Int) -> Int { x }\n";
        let out = exports("Sources/Cache/Cache.swift", src);
        let got: Vec<(&str, Option<&str>)> = out
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "bump",
                    Some(
                        "is `@MainActor`: the driver calls a function from a synchronous, nonisolated context"
                    )
                ),
                (
                    "reset",
                    Some(
                        "is `@MainActor`: the driver calls a function from a synchronous, nonisolated context"
                    )
                ),
                ("plain", None),
            ]
        );
        // The attribute is on its own line above one function and on the same line as the other, as
        // both are written in the wild.
        assert_eq!(
            out[2].prototype.as_deref(),
            Some("public func plain(_ x: Int) -> Int")
        );
    }

    #[test]
    fn blocks_typed_throws_functions() {
        let src = "public enum ParseError: Error { case bad }\n\
                   public func parse(_ text: String) throws(ParseError) -> Int { 1 }\n\
                   public func genericErr(_ text: String) throws(any Error) -> Int { 1 }\n\
                   public func qualifiedGenericErr(_ text: String) throws(any Swift.Error) -> Int { 1 }\n\
                   public func untyped(_ text: String) throws -> Int { 1 }\n";
        let out = exports("Sources/Lib/Parse.swift", src);
        let parse_fn = out.iter().find(|f| f.name == "parse").unwrap();
        assert!(
            parse_fn
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("throws(ParseError)")),
            "{parse_fn:?}"
        );
        let sig = signature(parse_fn.prototype.as_deref().unwrap()).unwrap();
        assert!(sig.throws);
        assert_eq!(sig.thrown_type.as_deref(), Some("ParseError"));
        assert_eq!(sig.ret, "Int");

        let generic_err = out.iter().find(|f| f.name == "genericErr").unwrap();
        assert_eq!(generic_err.blocker, None);
        let generic_sig = signature(generic_err.prototype.as_deref().unwrap()).unwrap();
        assert!(generic_sig.throws);

        let qualified_err = out
            .iter()
            .find(|f| f.name == "qualifiedGenericErr")
            .unwrap();
        assert_eq!(qualified_err.blocker, None);
        let qualified_sig = signature(qualified_err.prototype.as_deref().unwrap()).unwrap();
        assert!(qualified_sig.throws);

        let untyped = out.iter().find(|f| f.name == "untyped").unwrap();
        assert_eq!(untyped.blocker, None);
    }

    #[test]
    fn a_long_chain_of_additions_is_read_once() {
        let terms = 20_000;
        let source = format!(
            "func total(a: Int) -> Int {{ return a{} }}",
            " + a".repeat(terms)
        );
        let started = std::time::Instant::now();
        let facts = scan(&source);
        assert_eq!(facts.risks[&Risk::SwiftTraps].len(), terms);
        // Reading the chain once takes well under a second; once per `+` takes minutes.
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn scans_imports_and_swift_risks() {
        let src = "import Foundation\nimport Collections\n\nfunc f(s: String, d: [String: Int], r: Double) throws -> Int {\n    let n = s.count * 2\n    let x = d[\"a\"]!\n    if n < 0 { throw E.bad }\n    return \"\\(r)\".count + x\n}\n";
        let facts = scan(src);
        let specs: Vec<&str> = facts.imports.iter().map(|i| i.specifier.as_str()).collect();
        assert_eq!(specs, ["Foundation", "Collections"]);
        for risk in [
            Risk::SwiftTraps,
            Risk::GraphemeStrings,
            Risk::Exceptions,
            Risk::UnorderedIteration,
            Risk::DoubleFormatting,
        ] {
            assert!(
                facts.risks.contains_key(&risk),
                "{risk:?}: {:?}",
                facts.risks
            );
        }
        assert_eq!(facts.parse_errors, 0);
        let not = scan("func g(_ ok: Bool) -> Bool {\n    return !ok\n}\n");
        assert!(
            !not.risks.contains_key(&Risk::SwiftTraps),
            "{:?}",
            not.risks
        );
        let traps = |body: &str| {
            let facts = scan(&format!(
                "func h(a: Int, b: Int, s: String, x: Double) {{\n    {body}\n}}\n"
            ));
            assert_eq!(facts.parse_errors, 0, "{body}");
            facts.risks.contains_key(&Risk::SwiftTraps)
        };
        for body in [
            "return \"a\" + s + \"b\"",
            "return s + \"/\" + s",
            "return \"\\(a)\" + s",
            "return #\"a\"# + s",
            "return \"\"\"\n    a\n    \"\"\" + s",
            "return x / 2.0",
            "return x * 0.5",
            "return 1.5 - x",
        ] {
            assert!(!traps(body), "{body}");
        }
        for body in [
            "return a + 1",
            "return a / b",
            "return a % b",
            "return a * b + 1",
            "return s.count + \"a\".count",
            "return \"n=\" + String(a + b)",
        ] {
            assert!(traps(body), "{body}");
        }
    }

    #[test]
    fn a_generic_set_or_dictionary_and_one_built_by_a_call_are_hash_ordered() {
        for body in [
            "let s: Set<String> = []\n    return s.count",
            "let d: Dictionary<String, Int> = [:]\n    return d.count",
            "let s: Swift.Set<Int> = []\n    return s.count",
            "return Array(Set(words)).count",
            "return Set<String>(words).count",
            "return Dictionary(grouping: words, by: { $0 }).count",
            "return Dictionary<String, Int>().count",
        ] {
            let src = format!("func f(_ words: [String]) -> Int {{\n    {body}\n}}\n");
            let facts = scan(&src);
            assert_eq!(facts.parse_errors, 0, "{body}");
            assert!(
                facts.risks.contains_key(&Risk::UnorderedIteration),
                "{body}: {:?}",
                facts.risks
            );
        }
        for body in [
            "let xs: [String] = []\n    return xs.count",
            "let n: Settings = Settings()\n    return n.count",
            "return Array(words).count",
            "let e: Set<Int>.Element = 1\n    return e",
            "let i: Dictionary<String, Int>.Index? = nil\n    return i == nil ? 0 : 1",
        ] {
            let src = format!("func f(_ words: [String]) -> Int {{\n    {body}\n}}\n");
            let facts = scan(&src);
            assert!(
                !facts.risks.contains_key(&Risk::UnorderedIteration),
                "{body}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn package_dependencies_infer_local_path_names_like_named_packages() {
        for (path, expected) in [
            ("Local", "Local"),
            ("../Local", "Local"),
            ("../Local/", "Local"),
            ("/opt/packages/Local", "Local"),
            ("../Local.git", "Local.git"),
            ("../Local.v2", "Local.v2"),
            ("../Local/Inner/..", "Local"),
            (r"../Loc\u{61}l", "Local"),
        ] {
            let named = format!(
                r#"let package = Package(name: "Demo", dependencies: [.package(name: "{expected}", path: "{path}")])"#
            );
            let unnamed = format!(
                r#"let package = Package(name: "Demo", dependencies: [.package(path: "{path}")])"#
            );
            let declared = package_dependencies(&named);
            assert_eq!(declared, [expected], "{named}");
            assert_eq!(package_dependencies(&unnamed), declared, "{unnamed}");
        }
    }

    #[test]
    fn package_dependencies_preserve_explicit_names_and_url_names() {
        let manifest = r#"let package = Package(
    name: "Demo",
    dependencies: [
        .package(name: "Alias", path: "../Local"),
        .package(name: "NamedRemote", url: "https://example.com/Remote.git", from: "1.0.0"),
        .package(url: "https://example.com/Remote.git/", from: "1.0.0"),
    ]
)"#;
        assert_eq!(
            package_dependencies(manifest),
            ["Alias", "NamedRemote", "Remote"]
        );
    }

    #[test]
    fn package_dependencies_are_named_from_the_manifest() {
        let manifest = r#"let package = Package(
    name: "Geo",
    dependencies: [
        .package(url: "https://github.com/apple/swift-argument-parser", from: "1.2.0"),
        .package(url: "https://github.com/apple/swift-collections.git", from: "1.0.0"),
        .package(name: "Local", path: "../Local"),
    ]
)"#;
        assert_eq!(
            package_dependencies(manifest),
            ["swift-argument-parser", "swift-collections", "Local"]
        );
    }

    #[test]
    fn package_dependencies_ignore_comments_and_preserve_following_declarations() {
        for manifest in [
            r#"// .package(url: "https://github.com/example/LineOnly.git", from: "1.0.0")"#,
            r#"/* .package(name: "BlockOnly", path: "../BlockOnly") */"#,
        ] {
            assert!(package_dependencies(manifest).is_empty(), "{manifest}");
        }
        for (manifest, expected) in [
            (
                r#"let hint = ".package("; /* ) */
let package = Package(name: "Demo", dependencies: [.package(name: "Foo", path: "../Foo")])"#,
                "Foo",
            ),
            (r#".package(name: "Foo", path: "../Foo")"#, "Foo"),
            (
                r#".package(name: "Foo(Bar)", path: "../Foo/*literal*/")"#,
                "Foo(Bar)",
            ),
            (
                r#".package(url: "https://example.com/Foo(Bar).git", from: "1.0.0")"#,
                "Foo(Bar)",
            ),
            (
                r#".package(/* name: "Ignored" */ name: "Live", path: "../Live")"#,
                "Live",
            ),
        ] {
            assert_eq!(package_dependencies(manifest), [expected], "{manifest}");
        }
        let manifest = r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Geo",
    dependencies: [
        // .package(name: "LineComment", path: "../LineComment"), /*
        .package(url: "https://github.com/apple/swift-argument-parser", from: "1.2.0"),
        /*
        .package(url: "https://github.com/example/BlockComment.git", from: "1.0.0"),
        /* .package(name: "NestedComment", path: "../NestedComment") */
        .package(name: "StillCommented", path: "../StillCommented"),
        */
        .package(url: "https://github.com/apple/swift-collections.git", from: "1.0.0"),
        /* .package(name: "InlineComment", path: "../InlineComment") */ .package(name: "Local", path: "../Local/*literal*/"),
        .package(name: "AfterLocal", path: "../AfterLocal"), // .package(name: "TrailingComment", path: "../TrailingComment")
        .package(url: "https://github.com/apple/swift-collections.git", from: "1.0.0"),
    ]
)"#;
        assert_eq!(
            package_dependencies(manifest),
            [
                "swift-argument-parser",
                "swift-collections",
                "Local",
                "AfterLocal"
            ]
        );
    }

    #[test]
    fn discovers_ui_file_and_package_manifest_with_utf8_bom() {
        let dir =
            std::env::temp_dir().join(format!("rust-anything-swift-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sources")).unwrap();
        std::fs::write(
            dir.join("Package.swift"),
            "\u{feff}let package = Package(name: \"Demo\", dependencies: [.package(name: \"Local\", path: \"../Local\")])",
        )
        .unwrap();
        std::fs::write(
            dir.join("Sources/Screen.swift"),
            "\u{feff}import SwiftUI\nstruct Screen {}\n",
        )
        .unwrap();

        let ws = discover(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(ws.packages[0].deps, ["Local"]);
        assert_eq!(ws.files[0].kind, FileKind::Ui);
    }

    #[test]
    fn swift_defaults_require_one_literal_and_preserve_spaces() {
        assert!(!literal_default(r###"#"a"# + secret + #"b"#"###));
        assert!(!literal_default(r###"#"a"# + café"###));
        assert!(!literal_default(r###"#"a\#(x)"#"###));
        assert!(literal_default(r###"#"\#\#(x)"#"###));
        assert!(!literal_default(r#""a" + other + "b""#));
        assert!(!literal_default("#\"a\nb\"#"));
        let src = r###"public func spaced(_ s: String = #"hello  world"#, suffix: String = "a  b") -> String { s + suffix }"###;
        let functions = exports("Sources/Lib/Words.swift", src);
        let sig = signature(functions[0].prototype.as_deref().unwrap()).unwrap();
        assert_eq!(
            sig.params[0].default.as_deref(),
            Some(r###"#"hello  world"#"###)
        );
        assert_eq!(sig.params[1].default.as_deref(), Some(r#""a  b""#));
    }

    #[test]
    fn comments_inside_signatures_do_not_corrupt_prototypes_or_types() {
        let src = "public func clamp(\n\
                       _ value: Int, // value to clamp\n\
                       min lo: Int, /* inclusive lower bound */\n\
                       max hi: Int /* outer /* nested */ note */\n\
                   ) -> Int // clamped result\n\
                   { return value }\n\
                   public func mirror(_ table: [String /* key */ : Int]) -> [String /* out */ : Int] { table }\n\
                   public func endpoint(_ url: String = \"https://example.com/*ok*/\") -> String { url }\n";
        let fns = exports("Sources/Lib/Calc.swift", src);
        assert_eq!(fns.len(), 3, "{fns:?}");

        let clamp = &fns[0];
        assert!(clamp.blocker.is_none(), "{:?}", clamp.blocker);
        let proto = clamp.prototype.as_deref().unwrap();
        assert!(!proto.contains("//") && !proto.contains("/*"), "{proto}");
        let sig = signature(proto).expect("prototype must parse back");
        let names: Vec<&str> = sig.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["value", "lo", "hi"]);
        assert_eq!(sig.ret, "Int");

        let mirror = &fns[1];
        assert!(mirror.blocker.is_none(), "{:?}", mirror.blocker);
        assert_eq!(mirror.params[0].ts_type, "Record<string, int>");
        assert_eq!(mirror.returns, "Record<string, int>");
        let mirror_proto = mirror.prototype.as_deref().unwrap();
        assert!(!mirror_proto.contains("/*"), "{mirror_proto}");
        assert!(signature(mirror_proto).is_some(), "{mirror_proto}");

        let endpoint = &fns[2];
        assert!(endpoint.blocker.is_none(), "{:?}", endpoint.blocker);
        let endpoint_proto = endpoint.prototype.as_deref().unwrap();
        assert!(
            endpoint_proto.contains("\"https://example.com/*ok*/\""),
            "{endpoint_proto}"
        );
        let endpoint_sig = signature(endpoint_proto).expect("endpoint prototype must parse");
        assert_eq!(
            endpoint_sig.params[0].default.as_deref(),
            Some("\"https://example.com/*ok*/\"")
        );
    }

    #[test]
    fn imports_ui_handles_modifiers_kinds_and_comments() {
        let dir = std::env::temp_dir().join(format!("ra-swift-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let check = |name: &str, src: &str| {
            let p = dir.join(name);
            std::fs::write(&p, src).unwrap();
            imports_ui(&p)
        };

        assert!(check("comment.swift", "import SwiftUI // view\n"));
        assert!(check("semi.swift", "import UIKit;\n"));
        assert!(check("kind.swift", "import struct SwiftUI.View\n"));
        assert!(check("public.swift", "public import AppKit\n"));
        assert!(check(
            "attr.swift",
            "@_exported @preconcurrency import WatchKit\n"
        ));
        assert!(!check(
            "commented.swift",
            "// import SwiftUI\nimport Foundation\n"
        ));
        assert!(!check(
            "block_comment.swift",
            "/*\npublic import AppKit\n*/\nimport Foundation\n"
        ));
        assert!(!check(
            "multiline_str.swift",
            "let doc = \"\"\"\npublic import AppKit\n\"\"\"\n"
        ));
        assert!(!check("string.swift", "let x = \"import SwiftUI\"\n"));
        assert!(!check("prefix.swift", "import SwiftUIExtras\n"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_synthesizes_root_package_for_files_outside_nested_packages() {
        let root = crate::app::temp_dir("swift-nested-and-root").unwrap();
        std::fs::create_dir_all(root.join("Packages/Core/Sources/Core")).unwrap();
        std::fs::write(
            root.join("Packages/Core/Package.swift"),
            "// swift-tools-version: 5.9\nimport PackageDescription\nlet package = Package(name: \"Core\")\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Packages/Core/Sources/Core/Core.swift"),
            "public func core() -> Int { 1 }\n",
        )
        .unwrap();
        std::fs::write(root.join("Main.swift"), "public func main() -> Int { 2 }\n").unwrap();

        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(ws.packages.len(), 2);
        let root_idx = ws.packages.iter().position(|p| p.dir.is_empty()).unwrap();
        let core_idx = ws
            .packages
            .iter()
            .position(|p| p.dir == "Packages/Core")
            .unwrap();
        let main_file = ws.files.iter().find(|f| f.path == "Main.swift").unwrap();
        let core_file = ws
            .files
            .iter()
            .find(|f| f.path == "Packages/Core/Sources/Core/Core.swift")
            .unwrap();
        assert_eq!(main_file.package, root_idx);
        assert_eq!(core_file.package, core_idx);
    }

    #[test]
    fn package_dependencies_read_registry_ids() {
        let manifest = r#"let package = Package(
    name: "Geo",
    dependencies: [
        .package(id: "apple.swift-argument-parser", from: "1.2.0"),
        .package(url: "https://github.com/apple/swift-collections.git", from: "1.0.0"),
        .package(id: "mona.LinkedList", exact: "1.0.0"),
    ]
)"#;
        assert_eq!(
            package_dependencies(manifest),
            ["swift-argument-parser", "swift-collections", "LinkedList"]
        );
    }

    #[test]
    fn package_dependencies_strip_only_one_git_suffix() {
        let manifest = r#"let package = Package(
    dependencies: [
        .package(url: "https://example.com/org/foo.git.git", from: "1.0.0"),
    ]
)"#;
        assert_eq!(package_dependencies(manifest), ["foo.git"]);
    }

    #[test]
    fn package_dependencies_ignore_label_substrings() {
        let manifest = r#"let package = Package(
    name: "App",
    dependencies: [
        .package(path: "../my-name", name: "ActualName"),
        .package(url: "https://example.com/name.git", name: "UrlNamed", from: "1.0.0"),
        .package(filename: "other", name: "BoundaryNamed"),
    ]
)"#;
        assert_eq!(
            package_dependencies(manifest),
            ["ActualName", "UrlNamed", "BoundaryNamed"]
        );
    }
}
