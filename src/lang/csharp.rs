//! C#: .csproj projects and their NuGet packages, `using` directives, risks, the
//! package-to-crate table, and `public static` methods of public classes with C# types mapped
//! into the TS-like type dialect. A unit is a folder.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use tree_sitter::Node;

use super::syntax::{self, named_children, text};
use crate::risks::{Risk, regex_needs_fancy};
use crate::ts::deps::CrateMatch;
use crate::ts::discover::{FileKind, Package, SourceFile, Workspace};
use crate::ts::exports::{ExportedFn, Param};
use crate::ts::scan::{FileFacts, Import};

fn language() -> tree_sitter::Language {
    tree_sitter_c_sharp::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    "bin",
    "obj",
    ".vs",
    "packages",
    "TestResults",
    "node_modules",
    "artifacts",
];

/// Packages a test project references.
const TEST_PACKAGES: &[&str] = &[
    "xunit",
    "NUnit",
    "NUnit3TestAdapter",
    "NUnitLite",
    "MSTest",
    "MSTest.TestAdapter",
    "MSTest.TestFramework",
    "TUnit",
    "TUnit.Core",
    "Microsoft.NET.Test.Sdk",
];

/// NuGet packages that only run at build or analysis time (Source Link, reference assemblies,
/// analyzers, versioning, coverage): not runtime dependencies.
pub(crate) const BUILD_ONLY: &[&str] = &[
    "Microsoft.SourceLink.",
    "Microsoft.NETFramework.ReferenceAssemblies",
    "Microsoft.CodeAnalysis.NetAnalyzers",
    "Microsoft.CodeAnalysis.PublicApiAnalyzers",
    "Microsoft.CodeAnalysis.BannedApiAnalyzers",
    "StyleCop.Analyzers",
    "Nerdbank.GitVersioning",
    "MinVer",
    "coverlet.",
    "Roslynator.",
    "SonarAnalyzer.",
];

pub(crate) fn is_build_only(name: &str) -> bool {
    BUILD_ONLY.iter().any(|prefix| {
        name.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

// ---- discovery -------------------------------------------------------------------------------

pub(crate) fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut at = 0;
    while at < tag.len() {
        let rest = &tag[at..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == '"' || ch == '\'' {
            let after = &rest[1..];
            let Some(end) = after.find(ch) else {
                break;
            };
            at += 1 + end + 1;
            continue;
        }
        if !ch.is_ascii_alphabetic() && ch != '_' {
            at += ch.len_utf8();
            continue;
        }
        let mut end = at + ch.len_utf8();
        for c in tag[end..].chars() {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        let attr = &tag[at..end];
        let after = tag[end..].trim_start();
        if let Some(after) = after.strip_prefix('=') {
            let after = after.trim_start();
            if let Some(quote) = after.chars().next().filter(|&c| c == '"' || c == '\'') {
                let inner = &after[1..];
                let Some(qend) = inner.find(quote) else {
                    break;
                };
                if attr == name {
                    return Some(inner[..qend].to_string());
                }
                at = tag.len() - inner[qend + 1..].len();
                continue;
            }
        }
        at = end;
    }
    None
}

/// Every `<PackageReference Include="...">` in `text` (outside `<!-- -->` comments), paired with
/// whether it is build-only (`BUILD_ONLY` or `PrivateAssets="all"`).
fn all_package_references(text: &str) -> Vec<(String, bool)> {
    let text = super::syntax::without_xml_comments(text);
    let mut out = Vec::new();
    for tag in text.split("<PackageReference").skip(1) {
        if !tag
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/')
        {
            continue;
        }
        let Some(open_end) = open_tag_end(tag) else {
            continue;
        };
        let open = &tag[..open_end];
        let Some(name) = attribute(open, "Include") else {
            continue;
        };
        let mut build_only = is_build_only(&name)
            || attribute(open, "PrivateAssets")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("all"));
        if !build_only && !open.trim_end().ends_with('/') {
            let after_open = &tag[open_end + 1..];
            let body = after_open
                .split("</PackageReference>")
                .next()
                .unwrap_or(after_open);
            build_only = element(body, "PrivateAssets")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("all"));
        }
        out.push((name, build_only));
    }
    out
}

/// `Include` of each runtime `<PackageReference>` in a project file, outside `<!-- -->` comments.
/// Build-only tooling packages (`BUILD_ONLY`) and references with `PrivateAssets="all"` (as an
/// attribute or child element) are excluded.
pub fn package_references(text: &str) -> Vec<String> {
    all_package_references(text)
        .into_iter()
        .filter_map(|(name, build_only)| (!build_only).then_some(name))
        .collect()
}

pub(crate) fn open_tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, ch) in text.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(i),
            None => {}
        }
    }
    None
}

fn elements(text: &str, tag: &str) -> Vec<String> {
    let text = super::syntax::without_xml_comments(text);
    let prefix = format!("<{tag}");
    let close_prefix = format!("</{tag}");
    let mut out = Vec::new();
    for chunk in text.split(&prefix).skip(1) {
        if !chunk
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_whitespace())
        {
            continue;
        }
        let Some(open_end) = open_tag_end(chunk) else {
            continue;
        };
        if chunk[..open_end].trim_end().ends_with('/') {
            continue;
        }
        let rest = &chunk[open_end + 1..];
        if let Some((close_start, _)) = rest
            .match_indices(&close_prefix)
            .find(|&(i, _)| rest[i + close_prefix.len()..].trim_start().starts_with('>'))
        {
            out.push(rest[..close_start].trim().to_string());
        }
    }
    out
}

fn element(text: &str, tag: &str) -> Option<String> {
    elements(text, tag)
        .into_iter()
        .next()
        .filter(|v| !v.is_empty())
}

/// A project of tests: it references a test framework or says `IsTestProject`.
pub fn is_test_project(text: &str) -> bool {
    let text = super::syntax::without_xml_comments(text);
    all_package_references(&text).iter().any(|(d, _)| {
        TEST_PACKAGES.iter().any(|t| d.eq_ignore_ascii_case(t))
            || ["xunit.", "NUnit."].iter().any(|family| {
                d.get(..family.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(family))
            })
    }) || elements(&text, "IsTestProject")
        .last()
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

pub fn discover(root: &Path) -> Result<Workspace> {
    let mut packages: Vec<Package> = Vec::new();
    let mut tests: Vec<String> = Vec::new();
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
        let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        let dir = rel
            .rsplit_once('/')
            .map_or(String::new(), |(d, _)| d.to_string());
        if let Some(stem) = name.strip_suffix(".csproj") {
            let raw = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let text = super::without_bom(&raw);
            let deps = package_references(text);
            let is_test = is_test_project(text);
            if is_test {
                tests.push(dir.clone());
            }
            let (deps, dev_deps) = if is_test {
                (Vec::new(), deps)
            } else {
                (deps, Vec::new())
            };
            packages.push(Package {
                name: element(text, "AssemblyName").unwrap_or_else(|| stem.to_string()),
                src_root: dir.clone(),
                dir,
                deps,
                dev_deps,
                namespaces: Vec::new(),
            });
        } else if name.ends_with(".cs") {
            files.push(rel);
        }
    }
    if packages.is_empty() {
        packages.push(Package {
            name: root
                .file_name()
                .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned()),
            dir: String::new(),
            src_root: String::new(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        });
    }
    packages.sort_by(|a, b| a.dir.cmp(&b.dir));
    packages.dedup_by(|a, b| {
        let same = a.dir == b.dir;
        if same {
            for dep in a.deps.drain(..) {
                if !b.deps.contains(&dep) {
                    b.deps.push(dep);
                }
            }
            for dep in a.dev_deps.drain(..) {
                if !b.dev_deps.contains(&dep) {
                    b.dev_deps.push(dep);
                }
            }
        }
        same
    });
    files.sort();
    let under = |path: &str, dir: &str| dir.is_empty() || path.starts_with(&format!("{dir}/"));
    let files = files
        .into_iter()
        .map(|path| {
            let package = packages
                .iter()
                .enumerate()
                .filter(|(_, p)| under(&path, &p.dir))
                .max_by_key(|(_, p)| p.dir.len())
                .map_or(0, |(i, _)| i);
            let file_name = path.rsplit('/').next().unwrap_or(&path);
            let is_test = tests.contains(&packages[package].dir)
                || file_name.ends_with("Tests.cs")
                || file_name.ends_with("Test.cs");
            SourceFile {
                path,
                package,
                kind: if is_test {
                    FileKind::Test
                } else {
                    FileKind::Source
                },
            }
        })
        .collect();
    Ok(Workspace { packages, files })
}

/// The non-test sources in the projects that own `unit_files`. The generated C# driver compiles
/// this same set, so project-wide declarations such as `global using` are visible to its wrapper.
pub(crate) fn driver_source_files(workspace: &Workspace, unit_files: &[String]) -> Vec<String> {
    let mut packages = Vec::new();
    for file in unit_files {
        if let Some(source) = workspace.files.iter().find(|source| &source.path == file)
            && !packages.contains(&source.package)
        {
            packages.push(source.package);
        }
    }
    workspace
        .files
        .iter()
        .filter(|source| source.kind == FileKind::Source && packages.contains(&source.package))
        .map(|source| source.path.clone())
        .collect()
}

// ---- risks and imports -----------------------------------------------------------------------

/// The node's text with comments and whitespace removed, so a qualified name or member call
/// stays recognizable when it is split over lines or has comments around its punctuation.
fn compact_text(node: Node, source: &str) -> String {
    syntax::text_without_comments(node, source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn regex_call(node: Node, source: &str) -> bool {
    let Some(function) = node.child_by_field_name("function") else {
        return false;
    };
    let callee = compact_text(function, source);
    let callee = callee.strip_prefix("global::").unwrap_or(&callee);
    let callee = callee
        .strip_prefix("System.Text.RegularExpressions.")
        .unwrap_or(callee);
    callee.starts_with("Regex.")
        && ["IsMatch", "Match", "Matches", "Replace", "Split"]
            .iter()
            .any(|m| callee.ends_with(&format!(".{m}")))
}

fn strip_outer_quotes(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(s)
}

fn pattern_risk(pattern: Option<Node>, source: &str) -> Option<Risk> {
    let literal = match pattern.map(|p| (p.kind(), text(p, source))) {
        Some(("string_literal", p)) => strip_outer_quotes(p).replace("\\\\", "\\"),
        Some(("raw_string_literal", p)) => p.trim_matches('"').into(),
        Some(("verbatim_string_literal", p)) => {
            let body = strip_outer_quotes(p.strip_prefix('@').unwrap_or(p));
            body.replace("\"\"", "\"")
        }
        _ => return Some(Risk::DynamicRegex),
    };
    regex_needs_fancy(&literal, "").then_some(Risk::RegexSyntax)
}

fn strip_collection_namespace(ty: &str) -> &str {
    let ty = ty.trim();
    let ty = ty.strip_prefix("global::").unwrap_or(ty);
    ty.strip_prefix("System.Collections.Generic.").unwrap_or(ty)
}

fn unordered_collection_type(ty: &str) -> bool {
    let ty = strip_collection_namespace(ty);
    matches!(ty, "HashSet" | "Dictionary")
        || ty.starts_with("HashSet<")
        || ty.starts_with("Dictionary<")
}

fn contains_node(outer: Node, inner: Node) -> bool {
    inner.start_byte() >= outer.start_byte() && inner.end_byte() <= outer.end_byte()
}

fn type_arguments(ty: Node) -> Vec<Node> {
    let target = if ty.kind() == "qualified_name" {
        ty.child_by_field_name("name").unwrap_or(ty)
    } else {
        ty
    };
    named_children(target)
        .into_iter()
        .find(|child| child.kind() == "type_argument_list")
        .map(named_children)
        .unwrap_or_default()
}

fn collection_type_argument<'t>(ty: Node<'t>, index: usize, source: &str) -> Option<Node<'t>> {
    let args = type_arguments(ty);
    let compact = compact_text(ty, source);
    let name = strip_collection_namespace(&compact);
    if name.starts_with("Dictionary<") {
        args.get(index).copied()
    } else if name.starts_with("HashSet<") {
        args.first().copied()
    } else {
        None
    }
}

fn creation_type_node<'t>(node: Node<'t>, source: &str) -> Option<Node<'t>> {
    match node.kind() {
        "object_creation_expression" => node.child_by_field_name("type"),
        "implicit_object_creation_expression" => target_typed_creation_type_node(node, source),
        _ => None,
    }
}

fn initializer_target_type<'t>(
    original: Node<'t>,
    child: Node<'t>,
    initializer: Node<'t>,
    source: &str,
) -> Option<Node<'t>> {
    let index = if child.kind() == "assignment_expression" {
        if child
            .child_by_field_name("right")
            .is_some_and(|right| contains_node(right, original))
        {
            Some(1)
        } else if child
            .child_by_field_name("left")
            .is_some_and(|left| contains_node(left, original))
        {
            Some(0)
        } else {
            None
        }
    } else {
        named_children(initializer)
            .iter()
            .position(|candidate| *candidate == child)
    }?;

    let mut initializer = initializer;
    loop {
        let parent = initializer.parent()?;
        match parent.kind() {
            "initializer_expression" => initializer = parent,
            "object_creation_expression" | "implicit_object_creation_expression" => {
                let outer = creation_type_node(parent, source)?;
                return collection_type_argument(outer, index, source);
            }
            _ => return None,
        }
    }
}

fn target_typed_creation_type_node<'t>(node: Node<'t>, source: &str) -> Option<Node<'t>> {
    let mut child = node;
    let mut parent = node.parent();
    while let Some(ancestor) = parent {
        match ancestor.kind() {
            "argument" | "argument_list" => return None,
            "initializer_expression" => {
                return initializer_target_type(node, child, ancestor, source);
            }
            "variable_declaration" => return ancestor.child_by_field_name("type"),
            _ => {}
        }
        child = ancestor;
        parent = ancestor.parent();
    }
    None
}

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Csharp),
        ..FileFacts::default()
    };
    let Some(tree) = syntax::parse(&language(), source) else {
        return facts;
    };
    let root = tree.root_node();
    facts.parse_errors = usize::from(root.has_error());
    let add = |facts: &mut FileFacts, risk: Risk, node: Node| {
        facts
            .risks
            .entry(risk)
            .or_default()
            .push(syntax::line(node))
    };
    syntax::walk(root, |node| match node.kind() {
        "using_directive" => {
            let Some(name) = named_children(node)
                .into_iter()
                .rfind(|c| matches!(c.kind(), "qualified_name" | "identifier"))
            else {
                return;
            };
            let spec = text(name, source).to_string();
            let is_static = text(node, source).contains("using static");
            match spec.as_str() {
                s if s.starts_with("System.Reflection") => add(&mut facts, Risk::Reflection, node),
                s if s.starts_with("System.Threading") => add(&mut facts, Risk::Concurrency, node),
                s if s.starts_with("System.Text.RegularExpressions") => {
                    add(&mut facts, Risk::RegexSyntax, node)
                }
                _ => {}
            }
            if !is_static || spec.contains('.') {
                facts.imports.push(Import {
                    specifier: spec,
                    type_only: false,
                    dynamic: false,
                });
            }
        }
        "lock_statement" => add(&mut facts, Risk::Concurrency, node),
        "modifier" if text(node, source) == "volatile" => add(&mut facts, Risk::Concurrency, node),
        "modifier" if text(node, source) == "async" => add(&mut facts, Risk::Async, node),
        "modifier" if text(node, source) == "unsafe" => add(&mut facts, Risk::Pointers, node),
        "unsafe_statement" | "pointer_type" | "fixed_statement" => {
            add(&mut facts, Risk::Pointers, node)
        }
        "await_expression" => add(&mut facts, Risk::Async, node),
        "yield_statement" => add(&mut facts, Risk::Generators, node),
        "query_expression" => add(&mut facts, Risk::Generators, node),
        "null_literal" => add(&mut facts, Risk::NullReferences, node),
        "is_pattern_expression" | "is_expression" | "as_expression" | "cast_expression" => {
            add(&mut facts, Risk::DynamicTyping, node)
        }
        "identifier" if text(node, source) == "dynamic" => {
            add(&mut facts, Risk::DynamicTyping, node)
        }
        "predefined_type" if text(node, source) == "decimal" => {
            add(&mut facts, Risk::NumberSemantics, node)
        }
        "lambda_expression" | "anonymous_method_expression" => {
            add(&mut facts, Risk::Callbacks, node)
        }
        "throw_statement" | "throw_expression" | "try_statement" | "catch_clause" => {
            add(&mut facts, Risk::Exceptions, node)
        }
        "base_list" => add(&mut facts, Risk::ClassInheritance, node),
        "binary_expression" => {
            let op = node
                .child_by_field_name("operator")
                .map_or("", |o| text(o, source));
            match op {
                "/" | "%" => add(&mut facts, Risk::DivisionSemantics, node),
                "<<" | ">>" | ">>>" | "*" => add(&mut facts, Risk::IntegerSemantics, node),
                _ => {}
            }
        }
        "object_creation_expression" => {
            let ty = node
                .child_by_field_name("type")
                .map(|t| compact_text(t, source))
                .unwrap_or_default();
            let plain = ty.strip_prefix("global::").unwrap_or(&ty);
            if plain
                .strip_prefix("System.Text.RegularExpressions.")
                .unwrap_or(plain)
                == "Regex"
            {
                let pattern = node
                    .child_by_field_name("arguments")
                    .and_then(|a| named_children(a).into_iter().next())
                    .and_then(|a| named_children(a).into_iter().next());
                if let Some(risk) = pattern_risk(pattern, source) {
                    add(&mut facts, risk, node);
                }
            } else if unordered_collection_type(&ty) {
                add(&mut facts, Risk::UnorderedIteration, node);
            }
        }
        "implicit_object_creation_expression" => {
            if target_typed_creation_type_node(node, source)
                .is_some_and(|ty| unordered_collection_type(&compact_text(ty, source)))
            {
                add(&mut facts, Risk::UnorderedIteration, node);
            }
        }
        "invocation_expression" => {
            if regex_call(node, source) {
                let pattern = node
                    .child_by_field_name("arguments")
                    .and_then(|a| named_children(a).into_iter().nth(1))
                    .and_then(|a| named_children(a).into_iter().next());
                if let Some(risk) = pattern_risk(pattern, source) {
                    add(&mut facts, risk, node);
                }
                return;
            }
            let callee = node
                .child_by_field_name("function")
                .map_or_else(String::new, |f| compact_text(f, source));
            let method = callee.rsplit('.').next().unwrap_or(&callee);
            match method {
                "Substring" | "IndexOf" | "LastIndexOf" | "Remove" | "Insert" | "PadLeft"
                | "PadRight" => add(&mut facts, Risk::StringOffsets, node),
                "GetType" | "GetMethod" | "GetProperty" | "Invoke" | "CreateInstance" => {
                    add(&mut facts, Risk::Reflection, node)
                }
                "GetHashCode" => add(&mut facts, Risk::IntegerSemantics, node),
                _ => {}
            }
        }
        "for_statement" | "foreach_statement" | "while_statement" | "do_statement" => {
            facts.loops += 1
        }
        _ => {}
    });
    facts
}

/// The file's `using` directives as written (`using static`, aliases and `global using` too).
pub fn using_directives(source: &str) -> Vec<String> {
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    using_directives_in(tree.root_node(), source)
}

/// [`using_directives`] for a file that is already parsed.
fn using_directives_in(root: Node<'_>, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    syntax::walk(root, |node| {
        if node.kind() == "using_directive" {
            out.push(text(node, source).trim().to_string());
        }
    });
    out
}

/// A same-file `using Name = Type;` declaration. `using static` imports members rather than
/// naming a type, so it is deliberately not an alias. `global using` has the same meaning for
/// this file and is kept: the generated wrapper is compiled in the same project and can see it.
fn using_alias(node: Node<'_>, source: &str) -> Option<super::TypeAlias> {
    alias_from_directive(text(node, source))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsingDirective {
    pub global: bool,
    pub alias: Option<(String, String)>,
}

fn strip_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    rest.chars()
        .next()
        .is_some_and(char::is_whitespace)
        .then(|| rest.trim_start())
}

/// Classifies a parsed C# `using` directive, accepting any whitespace between its keywords.
pub(crate) fn parse_using_directive(directive: &str) -> Option<UsingDirective> {
    let original = directive;
    let mut directive = directive.trim().trim_end_matches(';').trim();
    let global = if let Some(rest) = strip_keyword(directive, "global") {
        directive = rest;
        true
    } else {
        false
    };
    directive = strip_keyword(directive, "using")?;
    if strip_keyword(directive, "static").is_some() {
        return Some(UsingDirective {
            global,
            alias: None,
        });
    }
    let alias = if let Some((_, target)) = directive.split_once('=') {
        let (_, name) = potential_using_alias_name(original)?;
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        Some((name, target.into()))
    } else {
        None
    };
    Some(UsingDirective { global, alias })
}

/// Recovers the normalized name from an alias-shaped directive even when its target is malformed,
/// so callers can fail closed instead of treating it as an ordinary namespace import.
fn potential_using_alias_name(directive: &str) -> Option<(bool, String)> {
    let mut directive = directive.trim().trim_end_matches(';').trim();
    let global = if let Some(rest) = strip_keyword(directive, "global") {
        directive = rest;
        true
    } else {
        false
    };
    directive = strip_keyword(directive, "using")?;
    if strip_keyword(directive, "static").is_some() {
        return None;
    }
    let (written, _) = directive.split_once('=')?;
    let raw_name = written.trim().split('<').next()?.trim();
    let name = raw_name.strip_prefix('@').unwrap_or(raw_name);
    (!name.is_empty()
        && name
            .chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_alphanumeric() && (i > 0 || c.is_alphabetic())))
    .then(|| (global, name.to_string()))
}

fn alias_from_directive(directive: &str) -> Option<super::TypeAlias> {
    let parsed = parse_using_directive(directive)?;
    let (name, target) = parsed.alias?;
    Some(super::TypeAlias {
        generic: directive
            .split_once('=')
            .is_some_and(|(written, _)| written.contains('<')),
        name,
        target,
    })
}

fn compilation_unit_aliases(root: Node<'_>, source: &str) -> Vec<super::TypeAlias> {
    let mut aliases = Vec::new();
    for child in named_children(root) {
        if matches!(
            child.kind(),
            "namespace_declaration" | "file_scoped_namespace_declaration"
        ) {
            break;
        }
        if child.kind() == "using_directive"
            && let Some(alias) = using_alias(child, source)
        {
            aliases.push(alias);
        }
    }
    aliases
}

fn compilation_unit_non_global_alias_names(root: Node<'_>, source: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for child in named_children(root) {
        if matches!(
            child.kind(),
            "namespace_declaration" | "file_scoped_namespace_declaration"
        ) {
            break;
        }
        if child.kind() == "using_directive"
            && let Some(parsed) = parse_using_directive(text(child, source))
            && !parsed.global
            && let Some((name, _)) = parsed.alias
        {
            names.insert(name);
        }
    }
    names
}

/// Global alias names in each project, collected once for callers that inspect several units.
pub(crate) struct ProjectGlobalAliases {
    by_package: HashMap<usize, HashSet<String>>,
    package_by_file: HashMap<String, usize>,
}

pub(crate) fn project_global_aliases(root: &Path, workspace: &Workspace) -> ProjectGlobalAliases {
    let mut aliases = HashMap::<usize, HashSet<String>>::new();
    let package_by_file = workspace
        .files
        .iter()
        .map(|file| (file.path.clone(), file.package))
        .collect();
    for file in workspace
        .files
        .iter()
        .filter(|file| file.kind == FileKind::Source)
    {
        let Ok(source) = std::fs::read_to_string(root.join(&file.path)) else {
            continue;
        };
        // Only a `global using` counts here, and it is spelled with the word `global`.
        if !source.contains("global") {
            continue;
        }
        for directive in using_directives(&source) {
            match parse_using_directive(&directive) {
                Some(parsed) if parsed.global => {
                    if let Some((name, _)) = parsed.alias {
                        aliases.entry(file.package).or_default().insert(name);
                    }
                }
                None => {
                    if let Some((true, name)) = potential_using_alias_name(&directive) {
                        aliases.entry(file.package).or_default().insert(name);
                    }
                }
                _ => {}
            }
        }
    }
    ProjectGlobalAliases {
        by_package: aliases,
        package_by_file,
    }
}

pub(crate) fn unit_global_aliases(
    project_aliases: &ProjectGlobalAliases,
    files: &[String],
) -> HashSet<String> {
    files
        .iter()
        .filter_map(|file| project_aliases.package_by_file.get(file))
        .filter_map(|package| project_aliases.by_package.get(package))
        .flatten()
        .cloned()
        .collect()
}

#[derive(Default)]
pub(crate) struct UnitAliasCollisions {
    unit_wide: HashSet<String>,
    by_file: std::collections::HashMap<String, HashSet<String>>,
    wrapper: HashSet<String>,
}

impl UnitAliasCollisions {
    pub(crate) fn for_file(&self, file: &str) -> HashSet<String> {
        let mut collisions = self.unit_wide.clone();
        if let Some(file_collisions) = self.by_file.get(file) {
            collisions.extend(file_collisions.iter().cloned());
        }
        collisions
    }

    pub(crate) fn wrapper(&self) -> &HashSet<String> {
        &self.wrapper
    }

    fn insert_unit_wide(&mut self, name: String) {
        self.wrapper.insert(name.clone());
        self.unit_wide.insert(name);
    }

    fn insert_for_file(&mut self, file: &str, name: &str) {
        self.wrapper.insert(name.to_string());
        self.by_file
            .entry(file.to_string())
            .or_default()
            .insert(name.to_string());
    }
}

/// Whether an ordinary alias would be hoisted into the generated wrapper: one of the retained
/// exports from the file that declares it uses the alias as an unqualified type name.
pub(crate) fn alias_needed_by_exports(file: &str, name: &str, exports: &[ExportedFn]) -> bool {
    exports
        .iter()
        .filter(|function| function.file == file)
        .any(|function| {
            function
                .params
                .iter()
                .filter_map(|param| param.native_type.as_deref())
                .chain(function.native_return.as_deref())
                .any(|ty| type_uses_unqualified_name(ty, name))
        })
}

/// Alias names whose non-global declarations conflict across `files` or with a global alias in a
/// source file compiled by the driver. Cross-file capture applies only to an alias-declaring file
/// whose retained export needs the alias; the wrapper still omits that alias entirely.
pub(crate) fn unit_alias_collisions(
    root: &Path,
    files: &[String],
    global_aliases: &HashSet<String>,
) -> UnitAliasCollisions {
    let mut targets = std::collections::HashMap::<String, String>::new();
    let mut collisions = UnitAliasCollisions::default();
    let mut sources = Vec::new();
    for file in files {
        let Ok(source) = std::fs::read_to_string(root.join(file)) else {
            continue;
        };
        // One parse serves the aliases, the directives and the exports of this file.
        let Some(tree) = syntax::parse(&language(), &source) else {
            continue;
        };
        let root = tree.root_node();
        // Only compilation-unit aliases govern every exported signature in this file. A
        // namespace-scoped alias elsewhere in the file must not exempt an unrelated signature
        // from cross-file capture detection.
        let declared = compilation_unit_non_global_alias_names(root, &source);
        for directive in using_directives_in(root, &source) {
            let Some(parsed) = parse_using_directive(&directive) else {
                if let Some((_, name)) = potential_using_alias_name(&directive) {
                    collisions.insert_unit_wide(name);
                }
                continue;
            };
            let Some((name, target)) = parsed.alias.filter(|_| !parsed.global) else {
                continue;
            };
            if global_aliases.contains(&name) {
                collisions.insert_unit_wide(name.clone());
            }
            match targets.get(&name) {
                Some(previous) if previous != &target => {
                    collisions.insert_unit_wide(name);
                }
                Some(_) => {}
                None => {
                    targets.insert(name, target);
                }
            }
        }
        let bridgeable = if file.ends_with(".cs") {
            exports_in(file, root, &source, &HashSet::new())
        } else {
            Vec::new()
        }
        .into_iter()
        .filter(|function| crate::bridge::js_only_reason(function, &[]).is_none())
        .collect::<Vec<_>>();
        sources.push((file, declared, bridgeable));
    }
    // Only an alias needed by a bridgeable export in its declaring file would be copied to the
    // wrapper. If that would capture another file's otherwise bridgeable signature, keep the
    // alias-using export in C# while leaving the other file's export eligible for the bridge.
    for name in targets.keys() {
        if sources.iter().any(|(file, declared, exported)| {
            !declared.contains(name) && alias_needed_by_exports(file, name, exported)
        }) {
            for (file, declared, exported) in &sources {
                if declared.contains(name) && alias_needed_by_exports(file, name, exported) {
                    collisions.insert_for_file(file, name);
                }
            }
        }
    }
    collisions
}

/// Collision discovery for callers that inspect one unit.
pub(crate) fn discover_unit_alias_collisions(root: &Path, files: &[String]) -> UnitAliasCollisions {
    let global_aliases = discover(root).map_or_else(
        |_| {
            let workspace = Workspace {
                packages: Vec::new(),
                files: files
                    .iter()
                    .enumerate()
                    .map(|(package, path)| SourceFile {
                        path: path.clone(),
                        package,
                        kind: FileKind::Source,
                    })
                    .collect(),
            };
            project_global_aliases(root, &workspace)
                .by_package
                .into_values()
                .flatten()
                .collect()
        },
        |workspace| {
            let project_aliases = project_global_aliases(root, &workspace);
            unit_global_aliases(&project_aliases, files)
        },
    );
    unit_alias_collisions(root, files, &global_aliases)
}

fn namespace_scoped_alias_names(root: Node<'_>, source: &str) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let mut after_namespace = false;
    for child in named_children(root) {
        if matches!(
            child.kind(),
            "namespace_declaration" | "file_scoped_namespace_declaration"
        ) {
            after_namespace = true;
        } else if after_namespace
            && child.kind() == "using_directive"
            && let Some(alias) = using_alias(child, source)
        {
            names.insert(alias.name);
        }
    }
    syntax::walk(root, |node| {
        if node.kind() == "using_directive"
            && node.parent() != Some(root)
            && let Some(alias) = using_alias(node, source)
        {
            names.insert(alias.name);
        }
    });
    names
}

/// Type names declared by this compilation unit. C# resolves such a name as the declared type,
/// not as a same-file alias in every context; leaving it to the old mapping path is safer than
/// silently selecting the alias.
fn declared_type_names(root: Node<'_>, source: &str) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    collect_declared_type_names(root, source, &mut names);
    names
}

fn known_project_type_names() -> std::collections::HashSet<String> {
    let mut names = PROJECT_TYPE_NAMES.with(|declared| declared.borrow().clone());
    SHAPES.with(|shapes| names.extend(shapes.borrow().keys().cloned()));
    names
}

fn unambiguous_aliases(
    aliases: Vec<super::TypeAlias>,
    declared: &std::collections::HashSet<String>,
    project_type_names: &std::collections::HashSet<String>,
) -> Vec<super::TypeAlias> {
    let mut counts = std::collections::HashMap::new();
    for alias in &aliases {
        *counts.entry(alias.name.clone()).or_insert(0usize) += 1;
    }
    aliases
        .into_iter()
        .filter(|alias| {
            !declared.contains(&alias.name)
                && first_name_in_type(&alias.target, project_type_names).is_none()
                && counts[&alias.name] == 1
        })
        .collect()
}

/// The folder a namespace names, relative to a project: `Acme.Textkit.Text` in the project
/// `Acme.Textkit` is its `Text/` folder.
fn namespace_dir(namespace: &str, project: &str) -> String {
    let rest = namespace
        .strip_prefix(project)
        .filter(|r| r.is_empty() || r.starts_with('.'))
        .map_or(namespace, |r| r.trim_start_matches('.'));
    rest.replace('.', "/")
}

/// Every folder's first file, plus the folders each trailing run of path segments names, worked
/// out once for a run: without it every `using` scans every path of the workspace.
pub struct FolderIndex<'a> {
    dirs: super::java::DirIndex<'a>,
    /// `a/b/c` -> the folders equal to it or ending in `/a/b/c`.
    by_suffix: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> FolderIndex<'a> {
    pub fn new(index: &HashMap<&'a str, usize>) -> Self {
        let dirs = super::java::DirIndex::new(index);
        let mut by_suffix: HashMap<&str, Vec<&str>> = HashMap::new();
        for &folder in dirs.0.keys() {
            let mut suffix = folder;
            loop {
                by_suffix.entry(suffix).or_default().push(folder);
                match suffix.split_once('/') {
                    Some((_, rest)) => suffix = rest,
                    None => break,
                }
            }
        }
        Self { dirs, by_suffix }
    }

    /// The smallest first file among the folders of `project_dir` equal to `dir` or ending in
    /// `/dir`.
    fn find(&self, project_dir: &str, dir: &str) -> Option<usize> {
        self.by_suffix
            .get(dir)?
            .iter()
            .filter(|folder| {
                project_dir.is_empty()
                    || **folder == project_dir
                    || folder
                        .strip_prefix(project_dir)
                        .is_some_and(|r| r.starts_with('/'))
            })
            .map(|folder| self.dirs.0[folder])
            .min_by_key(|&(f, _)| f)
            .map(|(_, i)| i)
    }
}

pub fn resolve(spec: &str, ws: &Workspace, folders: &FolderIndex) -> super::Resolution {
    let first = spec.split('.').next().unwrap_or("");
    if first == "System"
        || (first == "Microsoft"
            && !spec.starts_with("Microsoft.Extensions")
            && !spec.starts_with("Microsoft.AspNetCore")
            && !spec.starts_with("Microsoft.EntityFrameworkCore"))
    {
        return super::Resolution::Stdlib;
    }
    for p in &ws.packages {
        for dir in [namespace_dir(spec, &p.name), spec.replace('.', "/")] {
            if dir.is_empty() {
                continue;
            }
            if let Some(i) = folders.find(&p.dir, &dir) {
                return super::Resolution::File(i);
            }
        }
    }
    if ws.packages.iter().any(|p| spec == p.name) {
        return super::Resolution::Stdlib;
    }
    super::Resolution::External(spec.split('.').take(2).collect::<Vec<_>>().join("."))
}

/// Rust counterparts of common NuGet packages, by package id or namespace.
pub fn lookup(name: &str) -> Option<CrateMatch> {
    crate::crates::find("csharp", name)
}

// ---- exports ---------------------------------------------------------------------------------

fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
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

/// A record's or plain class's `(property, C# type)` pairs; `None` when it cannot cross.
type Members = Option<Vec<(String, String)>>;

thread_local! {
    static SHAPES: std::cell::RefCell<HashMap<String, Members>> =
        std::cell::RefCell::new(HashMap::new());
    static PROJECT_TYPE_NAMES: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

fn shape_members(node: Node, source: &str) -> Members {
    let mods = modifiers(node, source);
    if !mods.iter().any(|m| m == "public")
        || mods
            .iter()
            .any(|m| matches!(m.as_str(), "static" | "abstract"))
    {
        return None;
    }
    let children = named_children(node);
    if children
        .iter()
        .any(|c| matches!(c.kind(), "type_parameter_list" | "base_list"))
    {
        return None;
    }
    let mut members = Vec::new();
    let positional = children.iter().find(|c| c.kind() == "parameter_list");
    if let Some(list) = positional {
        if node.kind() != "record_declaration" {
            return None;
        }
        for p in named_children(*list)
            .into_iter()
            .filter(|p| p.kind() != "comment")
        {
            let ty = p.child_by_field_name("type")?;
            let name = p.child_by_field_name("name")?;
            members.push((text(name, source).to_string(), text(ty, source).to_string()));
        }
    }
    if let Some(body) = node.child_by_field_name("body") {
        for m in named_children(body) {
            let mods = modifiers(m, source);
            let public = mods.iter().any(|m| m == "public") && !mods.iter().any(|m| m == "static");
            match m.kind() {
                "constructor_declaration" => {
                    let takes = m
                        .child_by_field_name("parameters")
                        .is_some_and(|l| named_children(l).iter().any(|p| p.kind() != "comment"));
                    if takes {
                        return None;
                    }
                }
                "property_declaration" if public => {
                    let Some(accessors) = m.child_by_field_name("accessors") else {
                        continue;
                    };
                    let names: Vec<&str> = named_children(accessors)
                        .into_iter()
                        .filter_map(|a| a.child_by_field_name("name").map(|n| text(n, source)))
                        .collect();
                    let auto = named_children(accessors)
                        .into_iter()
                        .all(|a| a.child_by_field_name("body").is_none());
                    if !(auto
                        && names.contains(&"get")
                        && names.iter().any(|n| matches!(*n, "set" | "init")))
                    {
                        continue;
                    }
                    let ty = m.child_by_field_name("type")?;
                    let name = m.child_by_field_name("name")?;
                    members.push((text(name, source).to_string(), text(ty, source).to_string()));
                }
                "field_declaration" if public => return None,
                _ => {}
            }
        }
    }
    (!members.is_empty()).then_some(members)
}

fn collect_shapes(
    node: Node,
    source: &str,
    out: &mut HashMap<String, Option<Vec<(String, String)>>>,
) {
    for child in named_children(node) {
        match child.kind() {
            "record_declaration" | "class_declaration" | "struct_declaration" => {
                if let Some(name) = child.child_by_field_name("name") {
                    let name = text(name, source).to_string();
                    let members = shape_members(child, source);
                    out.entry(name).and_modify(|e| *e = None).or_insert(members);
                }
                if let Some(body) = child.child_by_field_name("body") {
                    collect_shapes(body, source, out);
                }
            }
            "namespace_declaration" | "file_scoped_namespace_declaration" | "declaration_list" => {
                collect_shapes(child, source, out);
            }
            _ => {}
        }
    }
}

fn collect_declared_type_names(
    root: Node<'_>,
    source: &str,
    out: &mut std::collections::HashSet<String>,
) {
    syntax::walk(root, |node| {
        if matches!(
            node.kind(),
            "class_declaration"
                | "struct_declaration"
                | "interface_declaration"
                | "record_declaration"
                | "enum_declaration"
                | "delegate_declaration"
        ) && let Some(name) = node.child_by_field_name("name")
        {
            out.insert(text(name, source).trim_start_matches('@').to_string());
        }
    });
}

/// Makes `exports` read the project's declared type names plus records and plain classes (public
/// auto-properties, no constructor arguments) on this thread, so alias collisions are refused and
/// methods taking or returning supported shapes can cross as JSON objects.
pub fn use_shapes(root: &Path) {
    let mut shapes = HashMap::new();
    let mut type_names = std::collections::HashSet::new();
    if let Ok(ws) = discover(root) {
        for file in ws.files.iter().filter(|f| f.kind == FileKind::Source) {
            let Ok(source) = std::fs::read_to_string(root.join(&file.path)) else {
                continue;
            };
            if let Some(tree) = syntax::parse(&language(), &source) {
                collect_shapes(tree.root_node(), &source, &mut shapes);
                collect_declared_type_names(tree.root_node(), &source, &mut type_names);
            }
        }
    }
    SHAPES.with(|s| *s.borrow_mut() = shapes);
    PROJECT_TYPE_NAMES.with(|names| *names.borrow_mut() = type_names);
}

fn shape_ts(name: &str, depth: usize) -> Option<Result<String, String>> {
    let members = SHAPES.with(|s| s.borrow().get(name).cloned())?;
    let Some(members) = members else {
        return Some(Err(format!(
            "uses the type `{name}`, which is not a plain record or class (generic, inherited, \
             with constructor arguments, public fields, or declared twice)"
        )));
    };
    if depth > 8 {
        return Some(Err(format!("uses the recursive type `{name}`")));
    }
    let mut fields = Vec::new();
    for (field, ty) in members {
        match to_ts(&ty, depth + 1) {
            Ok(t) => fields.push(format!("{field}: {t}")),
            Err(reason) => return Some(Err(format!("`{name}.{field}` {reason}"))),
        }
    }
    Some(Ok(format!("{{ {} }}", fields.join("; "))))
}

/// A C# type in the TS-like dialect, or why the bridge cannot carry it.
pub fn csharp_to_ts(t: &str) -> Result<String, String> {
    to_ts(t, 0)
}

fn to_ts(t: &str, depth: usize) -> Result<String, String> {
    let csharp_to_ts = |t: &str| to_ts(t, depth);
    let t = t.trim();
    if let Some(inner) = t.strip_suffix('?') {
        return csharp_to_ts(inner).map(|i| format!("{i} | undefined"));
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return csharp_to_ts(inner).map(|i| {
            if i.contains(' ') {
                format!("({i})[]")
            } else {
                format!("{i}[]")
            }
        });
    }
    if t.starts_with('(') && t.ends_with(')') {
        // A value tuple crosses as a JSON array (`[3, 10]`): the element names are compile-time only, so
        // an object would promise names the recording cannot check, and Python's `tuple[int, int]` already
        // crosses the same way (issue #1048).
        let inner = &t[1..t.len() - 1];
        let elements = split_top(inner);
        // `ValueTuple<T1..T7, TRest>` reports the last slot as one nested `ValueTuple`, so the generated
        // converter cannot read a tuple longer than seven back (issue #1048).
        if elements.len() > 7 {
            return Err(format!(
                "uses a tuple of {} elements, whose tail `ValueTuple` the converter cannot read back",
                elements.len()
            ));
        }
        for element in elements {
            let element = element.trim();
            // A named element writes its type first: `(int Count, int Width)`. A nested tuple keeps its
            // spaces (`((int, int), string)`), so the name is only taken when what precedes it is a word
            // and the word after it is a plain identifier.
            let ty = match element.rsplit_once(char::is_whitespace) {
                Some((head, name))
                    if !head.trim().is_empty()
                        && !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '@') =>
                {
                    head.trim()
                }
                _ => element,
            };
            to_ts(ty, depth + 1).map_err(|reason| format!("`{element}` {reason}"))?;
        }
        return Ok("unknown".into());
    }
    if t.starts_with('(') {
        return Err("uses a tuple".into());
    }
    let (head, args) = match t.find('<') {
        Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1])),
        _ => (t, Vec::new()),
    };
    let head = head.trim().rsplit('.').next().unwrap_or(head);
    let arg = |i: usize| -> Result<String, String> {
        args.get(i)
            .map_or_else(|| Err(format!("raw `{head}`")), |a| csharp_to_ts(a))
    };
    Ok(match head {
        "string" | "String" => "string".into(),
        "int" | "long" | "short" | "byte" | "sbyte" | "uint" | "ushort" | "Int32" | "Int64"
        | "Int16" | "Byte" | "SByte" | "UInt32" | "UInt16" => "int".into(),
        "ulong" | "UInt64" | "nint" | "nuint" => {
            return Err(format!("uses `{head}`, wider than a JSON-safe integer"));
        }
        "double" | "float" | "Double" | "Single" => "number".into(),
        "decimal" | "Decimal" => {
            return Err("uses `decimal`, a 128-bit decimal no JSON number keeps exactly".into());
        }
        "bool" | "Boolean" => "boolean".into(),
        "void" => "void".into(),
        "List"
        | "IList"
        | "IReadOnlyList"
        | "ICollection"
        | "IReadOnlyCollection"
        | "IEnumerable"
        | "HashSet"
        | "ISet" => {
            let inner = arg(0)?;
            if inner.contains(' ') {
                format!("({inner})[]")
            } else {
                format!("{inner}[]")
            }
        }
        "Dictionary" | "IDictionary" | "IReadOnlyDictionary" | "SortedDictionary" => {
            if arg(0)? != "string" {
                return Err(format!("`{t}`: JSON object keys are strings"));
            }
            format!("Record<string, {}>", arg(1)?)
        }
        "Nullable" => format!("{} | undefined", arg(0)?),
        "char" | "Char" => return Err("uses `char`, a UTF-16 code unit".into()),
        "object" | "Object" | "dynamic" => {
            return Err("takes or returns `object`: values of any type".into());
        }
        "Func" | "Action" | "Predicate" | "Comparison" | "Delegate" => {
            return Err("takes or returns a delegate".into());
        }
        "Task" | "ValueTask" => return Err("is async (`Task`)".into()),
        "IAsyncEnumerable" | "IEnumerator" | "Span" | "ReadOnlySpan" | "Memory" => {
            return Err(format!("uses `{head}`"));
        }
        other => {
            if args.is_empty()
                && let Some(shape) = shape_ts(other, depth)
            {
                return shape;
            }
            return Err(format!("uses the type `{other}`"));
        }
    })
}

fn modifiers(node: Node, source: &str) -> Vec<String> {
    named_children(node)
        .into_iter()
        .filter(|c| c.kind() == "modifier")
        .map(|c| text(c, source).to_string())
        .collect()
}

/// Whether a field declaration is `static` and can change after the type loads: not `readonly`
/// and not `const`.
fn is_static_mutable(field: Node, source: &str) -> bool {
    let words = modifiers(field, source);
    words.iter().any(|m| m == "static")
        && !words
            .iter()
            .any(|m| matches!(m.as_str(), "readonly" | "const"))
}

/// The names of a class body's fields that are [`is_static_mutable`].
fn static_mutable_fields(body: Node, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for field in named_children(body) {
        if field.kind() != "field_declaration" || !is_static_mutable(field, source) {
            continue;
        }
        for declaration in named_children(field) {
            if declaration.kind() != "variable_declaration" {
                continue;
            }
            for declarator in named_children(declaration) {
                if declarator.kind() == "variable_declarator"
                    && let Some(name) = declarator.child_by_field_name("name")
                {
                    // `@n` is an escaped spelling of `n`, so the `@` is dropped here and below; a
                    // field declared `@n` and read as `n` is the same field (review of #1903).
                    out.push(text(name, source).trim_start_matches('@').to_string());
                }
            }
        }
    }
    out
}

/// Whether `node` is the operand of `nameof(...)`, which names the identifier without reading it.
fn is_nameof_argument(node: Node, source: &str) -> bool {
    // `n` sits in an `argument`; `Counter.n` sits in a `member_access_expression` that sits in one.
    // Either way, walk up to the `argument_list` and check what called it (reviews of #1903).
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "argument_list" {
            let Some(call) = parent.parent() else {
                return false;
            };
            return call.kind() == "invocation_expression"
                && call
                    .child_by_field_name("function")
                    .is_some_and(|f| text(f, source) == "nameof");
        }
        if parent.kind() == "method_declaration" || parent.kind() == "block" {
            return false;
        }
        current = parent;
    }
    false
}

/// Why a method that reads or writes one of its type's `fields` (from [`static_mutable_fields`])
/// stays in the original: the port would own a second copy of the counter, and a recording of a
/// few calls in one process holds the same numbers as one that starts at zero. A parameter or
/// local of the same name hides the field.
fn reads_static_field(
    method: Node,
    source: &str,
    class: &str,
    fields: &[String],
) -> Option<String> {
    if fields.is_empty() {
        return None;
    }
    let mut locals = Vec::new();
    syntax::walk(method, |node| {
        let name = match node.kind() {
            "parameter" | "variable_declarator" | "catch_declaration" => {
                node.child_by_field_name("name")
            }
            "foreach_statement" => node.child_by_field_name("left"),
            // `n => n * 2`: one parameter with no type is an `implicit_parameter`, which carries
            // its name as its text; a typed one is a `parameter` (`(int n) => ...`).
            "implicit_parameter" => Some(node),
            _ => None,
        };
        if let Some(name) = name {
            // `@n` and `n` are one identifier to C#; the `@` is an escape, not part of it.
            locals.push(text(name, source).trim_start_matches('@').to_string());
        }
    });
    let body = method.child_by_field_name("body")?;
    let mut hit = None;
    syntax::walk(body, |node| {
        if hit.is_some() || node.kind() != "identifier" {
            return;
        }
        let name = text(node, source);
        if !fields.iter().any(|f| f == name) {
            return;
        }
        let Some(parent) = node.parent() else {
            return;
        };
        let is = |parent: Node, field: &str| {
            parent
                .child_by_field_name(field)
                .is_some_and(|c| c.id() == node.id())
        };
        let field = match parent.kind() {
            // `Next()` calls a method of the type, but `n()` calls the delegate the field holds:
            // the field is the callee, so it is a read (review of #1903).
            "invocation_expression" if is(parent, "function") => true,
            // `nameof(Counter.n)` names the field through the class; it reads nothing either.
            "member_access_expression"
                if is(parent, "name") && is_nameof_argument(node, source) =>
            {
                false
            }
            "member_access_expression" if is(parent, "name") => {
                parent.child_by_field_name("expression").is_some_and(|o| {
                    let o = text(o, source);
                    // A parameter or local of the class's own name hides the class: `Counter.Length`
                    // reads that parameter, not the field. `Acme.Counter.n` names the same class by
                    // its qualified name (reviews of #1903).
                    let names_class =
                        o == "this" || o == class || o.ends_with(&format!(".{class}"));
                    !locals.iter().any(|l| l == o) && names_class
                })
            }
            // `nameof(n)` asks for the identifier, not for its value, so it reads no state. Any
            // other argument is read, unless a local shadows the field (reviews of #1903).
            "argument" => !is_nameof_argument(node, source) && !locals.iter().any(|l| l == name),
            _ => !locals.iter().any(|l| l == name),
        };
        if field {
            hit = Some(super::reads_app_state(&format!(
                "the static field `{name}`"
            )));
        }
    });
    hit
}

struct ExportScope<'a> {
    qualified: &'a str,
    class: &'a str,
    path: &'a str,
    source: &'a str,
    fields: &'a [String],
    aliases: &'a [super::TypeAlias],
    project_alias_collisions: &'a std::collections::HashSet<String>,
}

fn class_type_parameters(method: Node<'_>, source: &str) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let mut ancestor = method.parent();
    while let Some(node) = ancestor {
        if node.kind() == "class_declaration"
            && let Some(parameters) = named_children(node)
                .into_iter()
                .find(|child| child.kind() == "type_parameter_list")
        {
            syntax::walk(parameters, |parameter| {
                if parameter.kind() == "identifier" {
                    names.insert(text(parameter, source).trim_start_matches('@').to_string());
                }
            });
        }
        ancestor = node.parent();
    }
    names
}

fn method_export(method: Node, scope: &ExportScope<'_>, out: &mut Vec<ExportedFn>) {
    let source = scope.source;
    let mods = modifiers(method, source);
    if !(mods.iter().any(|m| m == "public") && mods.iter().any(|m| m == "static")) {
        return;
    }
    let Some(name) = method
        .child_by_field_name("name")
        .map(|n| text(n, source).to_string())
    else {
        return;
    };
    let mut blocker = None;
    if method.child_by_field_name("type_parameters").is_some() {
        blocker = Some("generic".to_string());
    }
    let hidden = class_type_parameters(method, source);
    let aliases: Vec<_> = scope
        .aliases
        .iter()
        .filter(|alias| !hidden.contains(&alias.name))
        .cloned()
        .collect();
    let mut params = Vec::new();
    let mut signature = Vec::new();
    if let Some(list) = method.child_by_field_name("parameters") {
        for p in named_children(list) {
            if p.kind() == "comment" {
                continue;
            }
            if p.kind() != "parameter" {
                blocker.get_or_insert_with(|| "is variadic (`params`)".into());
                continue;
            }
            let mods = modifiers(p, source);
            if mods
                .iter()
                .any(|m| matches!(m.as_str(), "ref" | "out" | "in"))
            {
                blocker.get_or_insert_with(|| "takes a parameter by reference".into());
            }
            if mods.iter().any(|m| m.as_str() == "params") {
                blocker.get_or_insert_with(|| "is variadic (`params`)".into());
            }
            let ty = p
                .child_by_field_name("type")
                .map_or("", |t| text(t, source))
                .to_string();
            let pname = p
                .child_by_field_name("name")
                .map_or("", |n| text(n, source))
                .to_string();
            let ts_type = mapped_type_in_scope(&ty, &aliases, scope.project_alias_collisions)
                .unwrap_or_else(|reason| {
                    blocker.get_or_insert(reason);
                    "unknown".into()
                });
            let after = p
                .child_by_field_name("name")
                .map_or(usize::MAX, |n| n.end_byte());
            let default_node = named_children(p)
                .into_iter()
                .find(|c| c.start_byte() >= after && c.kind() != "comment");
            if let Some(d) = default_node.filter(|d| !literal_default(*d)) {
                // The wrapper is another class, so a name the default reads is not in scope there.
                let d = text(d, source).trim();
                blocker.get_or_insert_with(|| {
                    if matches!(
                        default_node.map(|n| n.kind()),
                        Some("identifier" | "member_access_expression")
                    ) {
                        format!("has a default that names `{d}`, which the wrapper cannot see")
                    } else {
                        format!("has a default (`{d}`) that is not a literal, which the wrapper cannot copy")
                    }
                });
            }
            let default = default_node.map(|d| text(d, source).to_string());
            signature.push(format!("{ty} {pname}"));
            params.push(Param {
                name: pname,
                ts_type,
                optional: default.is_some(),
                default,
                native_type: Some(ty),
                ..Default::default()
            });
        }
    }
    let ret = method
        .child_by_field_name("returns")
        .map_or("void", |t| text(t, source))
        .to_string();
    let returns = mapped_type_in_scope(&ret, &aliases, scope.project_alias_collisions)
        .unwrap_or_else(|reason| {
            blocker.get_or_insert(reason);
            "unknown".into()
        });
    if blocker.is_none() {
        blocker = reads_static_field(method, source, scope.class, scope.fields);
    }
    if blocker.is_none() {
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        blocker =
            super::effects::function_reason(super::Lang::Csharp, &names, text(method, source));
    }
    // Effect classification needs the type the alias denotes, while the manifest and generated
    // wrapper must retain the spelling from the source signature.
    let mut effect_params = params.clone();
    for param in &mut effect_params {
        if let Some(native) = param.native_type.as_deref()
            && let Ok(resolved) = resolved_type(native, &aliases)
            && !resolved.expansions.is_empty()
        {
            let resolved_text = resolved.text.trim_start();
            if !resolved_text
                .chars()
                .next()
                .is_some_and(|c| c == '@' || c == '_' || c.is_alphabetic())
            {
                continue;
            }
            let generic = resolved_text.find('<').unwrap_or(resolved_text.len());
            let base = &resolved_text[..generic];
            let short = base.rsplit('.').next().unwrap_or(base);
            param.native_type = Some(format!("{short}{}", &resolved_text[generic..]));
        }
    }
    let (mutates, prints) = crate::ts::exports::observed_effects(
        super::Lang::Csharp,
        &effect_params,
        text(method, source),
    );
    out.push(ExportedFn {
        mutates,
        prints,
        prototype: Some(format!(
            "{}.{name}({})",
            scope.qualified,
            signature.join(", ")
        )),
        name,
        file: scope.path.to_string(),
        line: syntax::line(method),
        params,
        returns,
        native_return: Some(ret),
        blocker,
        ..Default::default()
    });
}

fn mapped_type(t: &str, aliases: &[super::TypeAlias]) -> Result<String, String> {
    // Preserve the old path exactly for every file without usable aliases.
    if aliases.is_empty() {
        return csharp_to_ts(t);
    }
    let resolved = resolved_type(t, aliases)?;
    csharp_to_ts(&resolved.text).map_err(|reason| {
        super::alias_mapping_reason(&resolved, reason, |target| csharp_to_ts(target).err())
    })
}

fn resolved_type(t: &str, aliases: &[super::TypeAlias]) -> Result<super::ResolvedAlias, String> {
    let (protected, replacements) = protect_non_type_identifiers(t, aliases);
    let protected = normalize_verbatim_alias_uses(&protected, aliases);
    // A C# using-alias target is bound where it is declared. Other aliases from the same
    // compilation unit are not in scope there, although all aliases are visible at the use site.
    let mut resolved = super::resolve_type_aliases_at_use(&protected, aliases, &[])?;
    for (placeholder, original) in replacements {
        resolved.text = resolved.text.replace(&placeholder, &original);
    }
    resolved.text = normalize_qualified_type_whitespace(&resolved.text);
    Ok(resolved)
}

/// C#'s `@Name` and `Name` spell the same identifier. Alias names are stored bare, so normalize
/// escaped uses before the language-neutral alias expander sees them.
fn normalize_verbatim_alias_uses(t: &str, aliases: &[super::TypeAlias]) -> String {
    let mut out = String::with_capacity(t.len());
    for (start, ch) in t.char_indices() {
        if ch == '@' {
            let rest = &t[start + ch.len_utf8()..];
            let end = rest
                .char_indices()
                .take_while(|(_, next)| next.is_alphanumeric() || *next == '_')
                .map(|(at, next)| at + next.len_utf8())
                .last()
                .unwrap_or(0);
            if aliases.iter().any(|alias| alias.name == rest[..end]) {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn normalize_qualified_type_whitespace(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut chars = t.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !ch.is_whitespace() {
            out.push(ch);
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !next.is_whitespace() {
                break;
            }
            chars.next();
            end = at + next.len_utf8();
        }
        let next = chars.peek().map(|(_, next)| *next);
        if !out.ends_with(['.', ':']) && !matches!(next, Some('.' | ':')) {
            out.push_str(&t[start..end]);
        }
    }
    out
}

fn mapped_type_in_scope(
    t: &str,
    aliases: &[super::TypeAlias],
    project_alias_collisions: &std::collections::HashSet<String>,
) -> Result<String, String> {
    if let Some(name) = simple_name_in_type(t, project_alias_collisions) {
        return Err(format!("uses the type `{name}`"));
    }
    mapped_type(t, aliases)
}

fn tuple_element_name(t: &str, start: usize, end: usize) -> bool {
    let next = t[end..].trim_start().chars().next();
    if !matches!(next, Some(',' | ')'))
        || !t[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        return false;
    }
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut boundary = 0usize;
    for (at, ch) in t[..start].char_indices().rev() {
        match ch {
            '>' => angle += 1,
            '<' if angle > 0 => angle -= 1,
            '<' => return false,
            ')' => paren += 1,
            '(' if paren > 0 => paren -= 1,
            ']' => bracket += 1,
            '[' if bracket > 0 => bracket -= 1,
            ',' | '(' if angle == 0 && paren == 0 && bracket == 0 => {
                boundary = at + ch.len_utf8();
                break;
            }
            _ => {}
        }
    }
    !t[boundary..start].trim().is_empty()
}

fn simple_name_in_type<'a>(
    t: &str,
    names: &'a std::collections::HashSet<String>,
) -> Option<&'a str> {
    let mut chars = t.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !(ch.is_alphabetic() || ch == '_') {
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !(next.is_alphanumeric() || next == '_') {
                break;
            }
            chars.next();
            end = at + next.len_utf8();
        }
        let word = &t[start..end];
        if let Some(name) = names.get(word)
            && !t[..start].ends_with(['.', ':'])
            && !t[end..].trim_start().starts_with('<')
            && !tuple_element_name(t, start, end)
        {
            return Some(name);
        }
    }
    None
}

/// The first identifier in a type, including qualified components and generic arguments, that
/// names a project-declared type. Alias targets are bound in the project's C# namespace context;
/// conservatively leaving any such target on the old path avoids mapping a project type as a
/// framework type with the same short name.
fn first_name_in_type<'a>(
    t: &str,
    names: &'a std::collections::HashSet<String>,
) -> Option<&'a str> {
    let mut chars = t.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !(ch.is_alphabetic() || ch == '_') {
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !(next.is_alphanumeric() || next == '_') {
                break;
            }
            chars.next();
            end = at + next.len_utf8();
        }
        if let Some(name) = names.get(&t[start..end]) {
            return Some(name);
        }
    }
    None
}

pub(crate) fn type_uses_unqualified_name(t: &str, name: &str) -> bool {
    let mut chars = t.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let (token_start, word_start, first) = if ch == '@' {
            let Some(&(at, next)) = chars.peek() else {
                continue;
            };
            if !(next.is_alphabetic() || next == '_') {
                continue;
            }
            chars.next();
            (start, at, next)
        } else if ch.is_alphabetic() || ch == '_' {
            (start, start, ch)
        } else {
            continue;
        };
        let mut end = word_start + first.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !(next.is_alphanumeric() || next == '_') {
                break;
            }
            chars.next();
            end = at + next.len_utf8();
        }
        let prefix = t[..token_start].trim_end();
        if &t[word_start..end] == name
            && !prefix.ends_with('.')
            && !prefix.ends_with("::")
            && !tuple_element_name(t, token_start, end)
        {
            return true;
        }
    }
    false
}

fn protect_non_type_identifiers(
    t: &str,
    aliases: &[super::TypeAlias],
) -> (String, Vec<(String, String)>) {
    let mut out = String::with_capacity(t.len());
    let mut replacements = Vec::new();
    let mut next_placeholder = 0usize;
    let mut chars = t.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let (token_start, word_start, first) = if ch == '@' {
            let Some(&(at, next)) = chars.peek() else {
                out.push(ch);
                continue;
            };
            if !(next.is_alphabetic() || next == '_') {
                out.push(ch);
                continue;
            }
            chars.next();
            (start, at, next)
        } else if ch.is_alphabetic() || ch == '_' {
            (start, start, ch)
        } else {
            out.push(ch);
            continue;
        };
        let mut end = word_start + first.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !(next.is_alphanumeric() || next == '_') {
                break;
            }
            chars.next();
            end = at + next.len_utf8();
        }
        let word = &t[word_start..end];
        let token = &t[token_start..end];
        let is_generic_use = aliases.iter().any(|alias| alias.name == word)
            && t[end..].trim_start().starts_with('<');
        let prefix = t[..token_start].trim_end();
        if prefix.ends_with('.')
            || prefix.ends_with("::")
            || tuple_element_name(t, token_start, end)
            || is_generic_use
        {
            let placeholder = loop {
                let candidate = format!("__rust_anything_csharp_protected_{next_placeholder}__");
                next_placeholder += 1;
                if !t.contains(&candidate)
                    && !aliases
                        .iter()
                        .any(|alias| alias.name == candidate || alias.target.contains(&candidate))
                {
                    break candidate;
                }
            };
            out.push_str(&placeholder);
            replacements.push((placeholder, token.to_string()));
        } else {
            out.push_str(token);
        }
    }
    (out, replacements)
}

fn collect(
    node: Node,
    namespace: &str,
    path: &str,
    source: &str,
    file_aliases: &[super::TypeAlias],
    project_alias_collisions: &std::collections::HashSet<String>,
    out: &mut Vec<ExportedFn>,
) {
    let mut namespace = namespace.to_string();
    let mut active_aliases = file_aliases.to_vec();
    let mut active_project_alias_collisions = project_alias_collisions.clone();
    for child in named_children(node) {
        match child.kind() {
            "file_scoped_namespace_declaration" => {
                namespace = child
                    .child_by_field_name("name")
                    .map_or(String::new(), |n| text(n, source).to_string());
            }
            "namespace_declaration" => {
                let name = child
                    .child_by_field_name("name")
                    .map_or("", |n| text(n, source));
                let inner = if namespace.is_empty() {
                    name.to_string()
                } else {
                    format!("{namespace}.{name}")
                };
                if let Some(body) = child.child_by_field_name("body") {
                    collect(
                        body,
                        &inner,
                        path,
                        source,
                        &active_aliases,
                        &active_project_alias_collisions,
                        out,
                    );
                }
            }
            "using_directive" if !namespace.is_empty() => {
                if let Some(alias) = using_alias(child, source) {
                    active_aliases.retain(|file_alias| file_alias.name != alias.name);
                    active_project_alias_collisions.insert(alias.name);
                }
            }
            "class_declaration" => {
                if !modifiers(child, source).iter().any(|m| m == "public") {
                    continue;
                }
                let Some(class) = child
                    .child_by_field_name("name")
                    .map(|n| text(n, source).to_string())
                else {
                    continue;
                };
                let qualified = if namespace.is_empty() {
                    class.clone()
                } else {
                    format!("{namespace}.{class}")
                };
                if let Some(body) = child.child_by_field_name("body") {
                    let fields = static_mutable_fields(body, source);
                    for member in named_children(body) {
                        if member.kind() == "method_declaration" {
                            method_export(
                                member,
                                &ExportScope {
                                    qualified: &qualified,
                                    class: &class,
                                    path,
                                    source,
                                    fields: &fields,
                                    aliases: &active_aliases,
                                    project_alias_collisions: &active_project_alias_collisions,
                                },
                                out,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whether a parameter's default can be copied into the wrapper as it is written: a number (a
/// negative one too), a string, a char, `true`, `false`, `null`, `default`, or a constant of a built-in
/// type such as `int.MaxValue`.
fn literal_default(node: Node) -> bool {
    match node.kind() {
        "integer_literal"
        | "real_literal"
        | "string_literal"
        | "verbatim_string_literal"
        | "raw_string_literal"
        | "character_literal"
        | "boolean_literal"
        | "null_literal" => true,
        "default_expression" => named_children(node)
            .iter()
            .all(|t| t.kind() == "predefined_type"),
        // A constant of a built-in type (`int.MaxValue`, `long.MinValue`) is in scope in any class.
        "member_access_expression" => {
            node.child_by_field_name("expression")
                .is_some_and(|e| e.kind() == "predefined_type")
                && node
                    .child_by_field_name("name")
                    .is_some_and(|n| n.kind() == "identifier")
        }
        "prefix_unary_expression" => {
            let operand = named_children(node);
            operand.len() == 1
                && matches!(operand[0].kind(), "integer_literal" | "real_literal")
                && node
                    .child(0)
                    .is_some_and(|op| matches!(op.kind(), "-" | "+"))
        }
        _ => false,
    }
}

/// `public static` methods of the file's public classes. `prototype` holds the declaring class's
/// fully qualified name and the signature: `Acme.Text.Slug.Slugify(string text)`.
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    exports_with_alias_collisions(path, source, &std::collections::HashSet::new())
}

pub fn exports_with_alias_collisions(
    path: &str,
    source: &str,
    unit_alias_collisions: &std::collections::HashSet<String>,
) -> Vec<ExportedFn> {
    if !path.ends_with(".cs") {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    exports_in(path, tree.root_node(), source, unit_alias_collisions)
}

/// [`exports_with_alias_collisions`] for a file that is already parsed.
fn exports_in(
    path: &str,
    root: Node<'_>,
    source: &str,
    unit_alias_collisions: &std::collections::HashSet<String>,
) -> Vec<ExportedFn> {
    let mut project_type_names = declared_type_names(root, source);
    project_type_names.extend(known_project_type_names());
    let mut declared = project_type_names.clone();
    declared.extend(namespace_scoped_alias_names(root, source));
    declared.extend(unit_alias_collisions.iter().cloned());
    let candidates = compilation_unit_aliases(root, source);
    let mut project_alias_collisions: std::collections::HashSet<String> = candidates
        .iter()
        .filter(|alias| declared.contains(&alias.name))
        .map(|alias| alias.name.clone())
        .collect();
    project_alias_collisions.extend(unit_alias_collisions.iter().cloned());
    let aliases = unambiguous_aliases(candidates, &declared, &project_type_names);
    let mut out = Vec::new();
    collect(
        root,
        "",
        path,
        source,
        &aliases,
        &project_alias_collisions,
        &mut out,
    );
    // The Rust side names each export by its name alone: an overload would pick one signature.
    // Block every overload of a method, not just the later declaration, as Java and Kotlin do.
    // Methods are told apart by class (the prototype up to `(`), so `Json.Parse` and
    // `Xml.Parse` are not overloads; `bridge` reports such a clash itself.
    let method = |f: &ExportedFn| -> String {
        let prototype = f.prototype.as_deref().unwrap_or(&f.name);
        prototype.split('(').next().unwrap_or(prototype).to_string()
    };
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for f in &out {
        *counts.entry(method(f)).or_default() += 1;
    }
    for f in &mut out {
        if counts.get(&method(f)).copied().unwrap_or(0) > 1 {
            f.blocker = Some(super::OVERLOADED.into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn raw_regex_is_static() {
        let f = scan(
            r####"using System.Text.RegularExpressions; class A {bool F(string s)=>Regex.IsMatch(s,"""[a-z]+""");}"####,
        );
        assert_eq!(f.parse_errors, 0);
        assert!(!f.risks.contains_key(&Risk::DynamicRegex));
    }

    use super::*;

    #[test]
    fn collection_methods_that_change_a_parameter_mutate_it() {
        for (param, call) in [
            ("List<int>", "xs.InsertRange(0, new[] { 1 })"),
            ("Dictionary<string, int>", "xs.TryAdd(\"a\", 1)"),
            ("HashSet<int>", "xs.UnionWith(new[] { 1 })"),
            ("HashSet<int>", "xs.ExceptWith(new[] { 1 })"),
            ("HashSet<int>", "xs.IntersectWith(new[] { 1 })"),
            ("HashSet<int>", "xs.SymmetricExceptWith(new[] { 1 })"),
            ("HashSet<int>", "xs.RemoveWhere(x => x > 1)"),
        ] {
            let src = format!(
                "using System.Collections.Generic; public static class M {{ public static int Run({param} xs) {{ {call}; return xs.Count; }} }}"
            );
            assert_eq!(exports("M.cs", &src)[0].mutates, ["xs"], "{src}");
        }
        let src = "using System.Collections.Generic; public static class M { public static int Run(List<int> xs) { new List<int>(xs).InsertRange(0, xs); return xs.Count; } }";
        assert!(exports("M.cs", src)[0].mutates.is_empty(), "{src}");
    }

    #[test]
    fn same_file_using_aliases_map_like_their_targets() {
        let src = "global using Row = System.Collections.Generic.List<int>;\n\
                   using System.Collections.Generic;\n\
                   using Qualified = System.Collections.Generic.List<int>;\n\
                   using Rows = List<int>;\n\
                   using @Text = System.String;\n\
                   using MaybeInt = int?;\n\
                   using RowArray = System.Collections.Generic.List<int>[];\n\
                   namespace Demo {\n\
                   public static class Api {\n\
                   public static Row Echo(Row row) => row;\n\
                   public static Qualified QualifiedEcho(Qualified row) => row;\n\
                   public static Rows Nested(Rows rows) => rows;\n\
                   public static @Text Escaped(@Text text) => text;\n\
                   public static Row? MaybeRow(Row? row) => row;\n\
                   public static MaybeInt MaybeIntEcho(MaybeInt value) => value;\n\
                   public static RowArray Array(RowArray rows) => rows;\n\
                   } }";
        let fns = exports("Api.cs", src);
        let function = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        for name in ["Echo", "QualifiedEcho", "Nested"] {
            let f = function(name);
            assert_eq!(f.params[0].ts_type, "int[]", "{name}: {f:?}");
            assert_eq!(f.returns, "int[]", "{name}: {f:?}");
            assert_eq!(f.blocker, None, "{name}: {f:?}");
        }
        let array = function("Array");
        assert_eq!(array.params[0].ts_type, "int[][]");
        assert_eq!(array.returns, "int[][]");
        assert_eq!(array.blocker, None);
        let maybe = function("MaybeRow");
        assert_eq!(maybe.params[0].ts_type, "int[] | undefined");
        assert_eq!(maybe.returns, "int[] | undefined");
        assert_eq!(maybe.blocker, None);
        let maybe_int = function("MaybeIntEcho");
        assert_eq!(maybe_int.params[0].ts_type, "int | undefined");
        assert_eq!(maybe_int.returns, "int | undefined");
        assert_eq!(maybe_int.blocker, None);
        let escaped = function("Escaped");
        assert_eq!(escaped.params[0].ts_type, "string");
        assert_eq!(escaped.returns, "string");
        assert_eq!(escaped.blocker, None);
        assert!(type_uses_unqualified_name("@Text", "Text"));
    }

    #[test]
    fn escaped_using_alias_names_are_stored_bare() {
        assert_eq!(
            parse_using_directive("using @Row = System.String;"),
            Some(UsingDirective {
                global: false,
                alias: Some(("Row".into(), "System.String".into())),
            })
        );
        assert_eq!(parse_using_directive("using @Row = ;"), None);
        assert_eq!(
            potential_using_alias_name("using @Row = ;"),
            Some((false, "Row".into()))
        );

        let root = crate::app::temp_dir("csharp-malformed-using-alias").unwrap();
        std::fs::write(
            root.join("Api.cs"),
            "using @Row = ;\npublic static class Api { public static int One(int x) => x; }\n",
        )
        .unwrap();
        let collisions =
            unit_alias_collisions(&root, &["Api.cs".into()], &std::collections::HashSet::new());
        assert!(collisions.wrapper().contains("Row"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn namespace_scoped_aliases_keep_the_old_refusal() {
        let block = "using System.Collections.Generic;\n\
                     namespace Demo { using Rows = List<int>;\n\
                     public static class Api { public static Rows Echo(Rows rows) => rows; } }";
        let f = &exports("Api.cs", block)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(f.blocker.as_deref().is_some_and(|r| r.contains("`Rows`")));

        let file_scoped = "namespace Demo;\n\
                           using Rows = System.Collections.Generic.List<int>;\n\
                           public static class Api { public static Rows Echo(Rows rows) => rows; }";
        let f = &exports("Api.cs", file_scoped)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
    }

    #[test]
    fn namespace_alias_hides_same_named_compilation_unit_alias() {
        let block = "using Row = System.Collections.Generic.List<int>;\n\
                     namespace Demo { using Row = System.Collections.Generic.List<string>;\n\
                     public static class Api { public static Row Echo(Row row) => row; } }";
        let f = &exports("Api.cs", block)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(f.blocker.as_deref().is_some_and(|r| r.contains("`Row`")));

        let file_scoped = "using Row = System.Collections.Generic.List<int>;\n\
                           namespace Demo;\n\
                           using Row = System.Collections.Generic.List<string>;\n\
                           public static class Api { public static Row Echo(Row row) => row; }";
        let f = &exports("Api.cs", file_scoped)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
    }

    #[test]
    fn sibling_namespace_alias_hides_compilation_unit_alias_everywhere() {
        let src = "using Row = System.Collections.Generic.List<int>;\n\
                   namespace A {\n\
                   public static class Api { public static Row Echo(Row row) => row; }\n\
                   }\n\
                   namespace B { using Row = System.Collections.Generic.List<string>; }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(f.blocker.as_deref().is_some_and(|r| r.contains("`Row`")));
    }

    #[test]
    fn alias_name_with_type_arguments_uses_the_generic_type() {
        let alias = super::super::TypeAlias {
            name: "IEnumerable".into(),
            target: "System.Collections.Generic.List<string>".into(),
            generic: false,
        };
        for ty in ["IEnumerable<int>", "IEnumerable <int>"] {
            assert_eq!(
                mapped_type(ty, std::slice::from_ref(&alias)),
                csharp_to_ts(ty)
            );
        }
    }

    #[test]
    fn many_protected_tuple_names_restore_without_prefix_collisions() {
        let aliases: Vec<_> = (0..12)
            .map(|i| super::super::TypeAlias {
                name: format!("Row{i}"),
                target: "System.Collections.Generic.List<int>".into(),
                generic: false,
            })
            .collect();
        let ty = "((int Row0, int Row1, int Row2, int Row3, int Row4, int Row5), \
                  (int Row6, int Row7, int Row8, int Row9, int Row10, int Row11))";
        assert_eq!(mapped_type(ty, &aliases), csharp_to_ts(ty));
    }

    #[test]
    fn alias_after_spaced_generic_open_is_not_a_tuple_label() {
        let alias = super::super::TypeAlias {
            name: "Key".into(),
            target: "System.String".into(),
            generic: false,
        };
        assert_eq!(
            mapped_type("Dictionary< Key, int>", std::slice::from_ref(&alias)),
            mapped_type("Dictionary<Key, int>", std::slice::from_ref(&alias))
        );
        assert_eq!(
            mapped_type("(int Key, int Width)", std::slice::from_ref(&alias)),
            csharp_to_ts("(int Key, int Width)")
        );
    }

    #[test]
    fn protected_placeholders_do_not_collide_with_alias_targets() {
        let aliases = [
            super::super::TypeAlias {
                name: "Label".into(),
                target: "int".into(),
                generic: false,
            },
            super::super::TypeAlias {
                name: "Value".into(),
                target: "__rust_anything_csharp_protected_0__".into(),
                generic: false,
            },
        ];
        let (_, replacements) = protect_non_type_identifiers("(int Label, Value)", &aliases);
        assert_eq!(replacements[0].0, "__rust_anything_csharp_protected_1__");
    }

    #[test]
    fn qualified_type_components_are_not_expanded_as_aliases() {
        let aliases = [super::super::TypeAlias {
            name: "String".into(),
            target: "System.Int32".into(),
            generic: false,
        }];
        for ty in ["System. @String", "global::@String", "System.@String"] {
            assert_eq!(
                resolved_type(ty, &aliases).unwrap().text,
                ty.replace(". ", ".")
            );
        }
        assert_eq!(
            resolved_type("global:: String", &aliases).unwrap().text,
            "global::String"
        );
        assert!(!type_uses_unqualified_name("System.@String", "String"));
        assert!(!type_uses_unqualified_name("global::@String", "String"));
        let src = "using String = System.Int32;\n\
                   public static class Api {\n\
                   public static System. String Echo(System. String value) => value;\n\
                   }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "string", "{f:?}");
        assert_eq!(f.returns, "string", "{f:?}");
        assert_eq!(f.blocker, None, "{f:?}");
    }

    #[test]
    fn alias_targets_do_not_see_same_scope_aliases() {
        let src = "using A = int;\nusing B = A;\n\
                   public static class Api { public static B Echo(B value) => value; }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(f.blocker.as_deref().is_some_and(|r| r.contains("type `A`")));
    }

    #[test]
    fn tuple_element_names_and_alias_qualified_names_are_not_expanded() {
        let alias = super::super::TypeAlias {
            name: "Row".into(),
            target: "System.Collections.Generic.List<int>".into(),
            generic: false,
        };
        assert_eq!(
            resolved_type("(int @Row, int Width)", std::slice::from_ref(&alias))
                .unwrap()
                .text,
            "(int @Row, int Width)"
        );
        let src = "using Row = System.Collections.Generic.List<int>;\n\
                   public static class Api {\n\
                   public static (int Row, int Width) Size((int Row, int Width) value) => value;\n\
                   public static (int @Row, int Width) Escaped((int @Row, int Width) value) => value;\n\
                   public static global::Row Qualified(global::Row value) => value;\n\
                   }";
        let fns = exports("Api.cs", src);
        let tuple = fns.iter().find(|f| f.name == "Size").unwrap();
        assert_eq!(tuple.params[0].ts_type, "unknown");
        assert_eq!(tuple.returns, "unknown");
        assert_eq!(tuple.blocker, None, "{tuple:?}");
        let escaped = fns.iter().find(|f| f.name == "Escaped").unwrap();
        assert_eq!(escaped.params[0].ts_type, "unknown");
        assert_eq!(escaped.returns, "unknown");
        assert_eq!(escaped.blocker, None, "{escaped:?}");
        let qualified = fns.iter().find(|f| f.name == "Qualified").unwrap();
        assert_eq!(qualified.params[0].ts_type, "unknown");
        assert_eq!(qualified.returns, "unknown");
        assert!(
            qualified
                .blocker
                .as_deref()
                .is_some_and(|r| r.contains("global::Row"))
        );
    }

    #[test]
    fn enclosing_class_type_parameters_hide_aliases() {
        let src = "using Row = System.Collections.Generic.List<int>;\n\
                   public static class Box<Row> { public static Row Echo(Row value) => value; }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(
            f.blocker
                .as_deref()
                .is_some_and(|r| r.contains("type `Row`"))
        );
    }

    #[test]
    fn known_project_type_names_hide_compilation_unit_aliases() {
        SHAPES.with(|shapes| {
            shapes
                .borrow_mut()
                .insert("Row".into(), Some(vec![("Value".into(), "int".into())]));
        });
        let src = "using Row = System.Collections.Generic.List<int>;\n\
                   public static class Api { public static Row Echo(Row value) => value; }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert_eq!(f.blocker.as_deref(), Some("uses the type `Row`"));
        SHAPES.with(|shapes| shapes.borrow_mut().clear());
    }

    #[test]
    fn project_type_names_in_alias_targets_keep_the_old_refusal() {
        let custom_generic = "using Row = List<int>;\n\
                              public sealed class List<T> {}\n\
                              public static class Api { public static Row Echo(Row row) => row; }";
        let f = &exports("Api.cs", custom_generic)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert_eq!(f.blocker.as_deref(), Some("uses the type `Row`"));

        let custom_argument = "using Rows = System.Collections.Generic.List<Point>;\n\
             public sealed class Point { public Point(int value) {} }\n\
             public static class Api { public static Rows Echo(Rows rows) => rows; }";
        let f = &exports("Api.cs", custom_argument)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert_eq!(f.blocker.as_deref(), Some("uses the type `Rows`"));
    }

    #[test]
    fn every_project_type_kind_hides_compilation_unit_aliases() {
        let root = crate::app::temp_dir("csharp-project-type-names").unwrap();
        std::fs::write(
            root.join("Types.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Types.cs"),
            "namespace Demo { public enum EnumRow { A } public interface InterfaceRow {} public delegate int DelegateRow(int value); }",
        )
        .unwrap();
        use_shapes(&root);

        let src = "using EnumRow = System.Collections.Generic.List<int>;\n\
                   using InterfaceRow = System.Collections.Generic.List<int>;\n\
                   using DelegateRow = System.Collections.Generic.List<int>;\n\
                   namespace Demo { public static class Api {\n\
                   public static EnumRow EnumEcho(EnumRow row) => row;\n\
                   public static InterfaceRow InterfaceEcho(InterfaceRow row) => row;\n\
                   public static DelegateRow DelegateEcho(DelegateRow row) => row;\n\
                   } }";
        let fns = exports("Api.cs", src);
        for name in ["EnumEcho", "InterfaceEcho", "DelegateEcho"] {
            let f = fns.iter().find(|f| f.name == name).unwrap();
            assert_eq!(f.params[0].ts_type, "unknown", "{name}: {f:?}");
            assert_eq!(f.returns, "unknown", "{name}: {f:?}");
            assert!(f.blocker.is_some(), "{name}: {f:?}");
        }

        SHAPES.with(|shapes| shapes.borrow_mut().clear());
        PROJECT_TYPE_NAMES.with(|names| names.borrow_mut().clear());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ambiguous_or_unsupported_using_aliases_keep_the_old_refusal() {
        let shadowed = "using System.Collections.Generic;\n\
                        using Row = List<int>;\n\
                        public class Row { private Row() {} }\n\
                        public static class Api { public static Row Echo(Row row) => row; }";
        let f = &exports("Api.cs", shadowed)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert!(
            f.blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("type `Row`")),
            "{f:?}"
        );

        let static_only = "using System.Collections.Generic;\n\
                           using static Demo.Tools;\n\
                           namespace Demo;\n\
                           public static class Tools {}\n\
                           public static class Api { public static List<int> Echo(List<int> row) => row; }";
        let f = &exports("Api.cs", static_only)[0];
        assert_eq!(f.params[0].ts_type, "int[]");
        assert_eq!(f.returns, "int[]");
        assert_eq!(f.blocker, None);

        let generic = super::super::TypeAlias {
            name: "L".into(),
            target: "List<int>".into(),
            generic: true,
        };
        assert_eq!(
            mapped_type("L", &[generic]).unwrap_err(),
            "generic type alias `L` is not supported"
        );
        let cycle = [
            super::super::TypeAlias {
                name: "A".into(),
                target: "B".into(),
                generic: false,
            },
            super::super::TypeAlias {
                name: "B".into(),
                target: "A".into(),
                generic: false,
            },
        ];
        assert_eq!(
            mapped_type("A", &cycle).unwrap_err(),
            "type alias `A` resolves to `B`: uses the type `B`"
        );
    }

    #[test]
    fn refused_alias_target_names_the_alias_and_no_alias_uses_the_old_path() {
        let src = "using Money = decimal;\n\
                   public static class Api { public static Money Echo(Money value) => value; }";
        let f = &exports("Api.cs", src)[0];
        assert_eq!(f.params[0].ts_type, "unknown");
        assert_eq!(f.returns, "unknown");
        assert_eq!(
            f.blocker.as_deref(),
            Some(
                "type alias `Money` resolves to `decimal`: uses `decimal`, a 128-bit decimal no JSON number keeps exactly"
            )
        );

        for ty in ["List<int>", "int?", "decimal", "Dictionary<string, int>"] {
            assert_eq!(mapped_type(ty, &[]), csharp_to_ts(ty), "{ty}");
        }
    }

    #[test]
    fn csharp_bridge_resolves_a_same_file_using_alias() {
        let tuple_exports = exports(
            "TupleDemo.cs",
            "using System.Collections.Generic;\nusing Row = System.Collections.Generic.List<int>;\n\
             public static class Tuples {\n\
             public static void Alias((Row Items, int Count) t) { t.Count = 1; }\n\
             public static void Direct((List<int> Items, int Count) t) { t.Count = 1; }\n\
             }",
        );
        let alias = tuple_exports.iter().find(|f| f.name == "Alias").unwrap();
        let direct = tuple_exports.iter().find(|f| f.name == "Direct").unwrap();
        assert_eq!(alias.mutates, direct.mutates);
        assert!(alias.mutates.is_empty());

        let root = crate::app::temp_dir("csharp-using-alias").unwrap();
        std::fs::write(
            root.join("AliasDemo.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::write(
            root.join("AliasDemo.cs"),
            "using System.Collections.Generic;\nusing Row = System.Collections.Generic.List<int>;\n\nnamespace AliasDemo;\n\npublic static class Rows\n{\n    public static Row Echo(Row row) => row;\n    public static int Add(Row row) { row.Add(1); return row.Count; }\n    public static int DirectAdd(List<int> row) { row.Add(1); return row.Count; }\n}\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "AliasDemo.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (3, 3), "{unit:?}");
        assert_eq!(unit.status, crate::analyze::Status::Ready, "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: "AliasDemo.cs",
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-alias-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["Echo", "Add", "DirectAdd"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let echo = manifest.exports.iter().find(|f| f.name == "Echo").unwrap();
        assert_eq!(echo.params[0].ts_type, "int[]");
        assert_eq!(echo.params[0].native_type.as_deref(), Some("Row"));
        assert_eq!(echo.returns, "int[]");
        assert_eq!(echo.native_return.as_deref(), Some("Row"));
        let add = manifest.exports.iter().find(|f| f.name == "Add").unwrap();
        let direct = manifest
            .exports
            .iter()
            .find(|f| f.name == "DirectAdd")
            .unwrap();
        assert_eq!(add.mutates, direct.mutates);
        assert_eq!(add.mutates, ["row"]);
        let port = std::fs::read_to_string(out.join("src/port.rs")).unwrap();
        assert!(
            port.contains("pub fn echo(row: Vec<i64>) -> Result<Vec<i64>, String>"),
            "{port}"
        );
        assert!(port.contains("pub fn add(row: &mut Vec<i64>)"), "{port}");
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(
            wrapper.contains("using Row = System.Collections.Generic.List<int>;")
                && wrapper.contains("public static Row Echo(Row row)")
                && wrapper.contains("WriteBack(row,"),
            "{wrapper}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_refuses_conflicting_aliases_across_unit_files() {
        let root = crate::app::temp_dir("csharp-conflicting-unit-aliases").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "using Row = System.Collections.Generic.List<int>;\n\
             public static class A {\n\
             public static Row EchoInts(Row row) => row;\n\
             public static int One(int value) => value;\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using Row = System.Collections.Generic.List<string>;\n\
             public static class B {\n\
             public static Row EchoStrings(Row row) => row;\n\
             public static int Two(int value) => value;\n\
             }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (4, 2), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["One", "Two"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert_eq!(wrapper.matches("using Row =").count(), 0, "{wrapper}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_keeps_file_alias_scope_separate_in_merged_wrapper() {
        let root = crate::app::temp_dir("csharp-file-alias-scope").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "using Row = System.Collections.Generic.List<int>;\n\
             using String = System.Int32;\n\
             public static class A { public static Row EchoRow(Row x) => x; }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using System;\n\
             public static class B { public static String EchoString(String x) => x; }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 2), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["EchoRow", "EchoString"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(wrapper.contains("using Row ="), "{wrapper}");
        assert!(!wrapper.contains("using String ="), "{wrapper}");

        std::fs::remove_dir_all(&out).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "using Row = System.Collections.Generic.List<int>;\n\
             using String = System.Int32;\n\
             public static class A {\n\
             public static Row EchoRow(Row x) => x;\n\
             public static String Width(Row x) => x.Count;\n\
             }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (3, 2), "{unit:?}");

        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["EchoRow", "EchoString"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(wrapper.contains("using Row ="), "{wrapper}");
        assert!(!wrapper.contains("using String ="), "{wrapper}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn namespace_alias_does_not_exempt_unrelated_file_signature_from_capture() {
        let root = crate::app::temp_dir("csharp-namespace-alias-capture").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "using String = System.Int32;\n\
             public static class A { public static String Width(String x) => x; }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using System;\n\
             public static class B { public static String Echo(String x) => x; }\n\
             namespace N { using String = System.Int32; }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 1), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["Echo"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let echo = manifest.exports.iter().find(|f| f.name == "Echo").unwrap();
        assert_eq!(echo.params[0].ts_type, "string");
        assert_eq!(echo.returns, "string");
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(!wrapper.contains("using String ="), "{wrapper}");
        assert!(
            wrapper.contains("public static String Echo(String x)"),
            "{wrapper}"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_refuses_alias_conflicting_with_namespace_alias_in_another_file() {
        let root = crate::app::temp_dir("csharp-conflicting-namespace-aliases").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "using Row = System.Collections.Generic.List<int>;\n\
             public static class A { public static Row Echo(Row row) => row; }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "namespace Demo {\n\
             using Row = System.Collections.Generic.List<string>;\n\
             public static class B { public static int One(int value) => value; }\n\
             }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 1), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["One"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn project_global_aliases_come_only_from_files_that_say_global() {
        let root = crate::app::temp_dir("csharp-global-alias-scan").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        // Spaced and broken over lines, an escaped name, a `using static`, and a target that
        // does not parse: each is a global directive whose alias name still counts.
        std::fs::write(
            root.join("Globals.cs"),
            "global   using Spaced = System.Int32;\n\
             global\nusing Split = System.String;\n\
             global using @Escaped = System.Int64;\n\
             global using static System.Math;\n\
             global using Broken = ;\n",
        )
        .unwrap();
        // Ordinary aliases and the word inside an identifier or a comment are not global aliases.
        std::fs::write(
            root.join("Local.cs"),
            "using Plain = System.Int32;\n\
             // a global view\n\
             namespace Demo { using Inner = System.String; public static class L { public static int globalCount(int x) => x; } }\n",
        )
        .unwrap();
        std::fs::write(root.join("Plain.cs"), "using Other = System.Int32;\n").unwrap();

        let workspace = discover(&root).unwrap();
        let aliases = project_global_aliases(&root, &workspace);
        let files: Vec<String> = workspace.files.iter().map(|f| f.path.clone()).collect();
        let mut names: Vec<String> = unit_global_aliases(&aliases, &files).into_iter().collect();
        names.sort();
        assert_eq!(names, ["Broken", "Escaped", "Spaced", "Split"]);
    }

    #[test]
    fn csharp_bridge_refuses_alias_conflicting_with_project_global_alias() {
        let root = crate::app::temp_dir("csharp-global-alias-collision").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Globals.cs"),
            "global using Row = System.Int32;\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using Values = System.Collections.Generic.List<int>;\n\
             namespace Demo {\n\
             using Row = System.String;\n\
             public static class B {\n\
             public static Values Echo(Values xs) => xs;\n\
             public static Row Keep(Row value) => value;\n\
             } }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/B.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 1), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["Echo"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(wrapper.contains("using Values ="), "{wrapper}");
        assert!(!wrapper.contains("using Row ="), "{wrapper}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_refuses_escaped_alias_conflicting_with_project_global_alias() {
        let root = crate::app::temp_dir("csharp-escaped-global-alias-collision").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Globals.cs"),
            "global using Row = System.Int32;\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using Values = System.Collections.Generic.List<int>;\n\
             namespace Demo {\n\
             using @Row = System.String;\n\
             public static class B {\n\
             public static Values Echo(Values xs) => xs;\n\
             public static @Row Keep(@Row value) => value;\n\
             } }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/B.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 1), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["Echo"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(wrapper.contains("using Values ="), "{wrapper}");
        assert!(!wrapper.contains("using @Row ="), "{wrapper}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_parses_whitespace_between_using_keywords() {
        let root = crate::app::temp_dir("csharp-whitespace-alias-collision").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        std::fs::write(
            root.join("Api/A.cs"),
            "global\tusing Shared = System.Int32;\n\
             using ValuesA = System.Collections.Generic.List<int>;\n\
             namespace Alpha {\n\
             using Row = System.Int32;\n\
             public static class A { public static ValuesA Echo(ValuesA xs) => xs; }\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Api/B.cs"),
            "using ValuesB = System.Collections.Generic.List<int>;\n\
             namespace Demo {\n\
             using\tRow = System.String;\n\
             public static class B { public static ValuesB ValuesEcho(ValuesB xs) => xs; }\n\
             }\n",
        )
        .unwrap();

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 2), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["Echo", "ValuesEcho"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert!(wrapper.contains("using ValuesA ="), "{wrapper}");
        assert!(wrapper.contains("using ValuesB ="), "{wrapper}");
        assert!(!wrapper.contains("global\tusing Shared"), "{wrapper}");
        assert!(!wrapper.contains("using Row ="), "{wrapper}");
        assert!(!wrapper.contains("using\tRow ="), "{wrapper}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_accepts_identical_aliases_across_unit_files() {
        let root = crate::app::temp_dir("csharp-identical-unit-aliases").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        for (file, class, method, alias) in [
            (
                "A.cs",
                "A",
                "EchoA",
                "using Row = System.Collections.Generic.List<int>;",
            ),
            (
                "B.cs",
                "B",
                "EchoB",
                "using Row=System.Collections.Generic.List<int>;",
            ),
        ] {
            std::fs::write(
                root.join("Api").join(file),
                format!(
                    "{alias}\n\
                     public static class {class} {{ public static Row {method}(Row row) => row; }}\n"
                ),
            )
            .unwrap();
        }

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 2), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["EchoA", "EchoB"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert_eq!(
            wrapper
                .lines()
                .filter(|line| line.starts_with("using Row"))
                .count(),
            1,
            "{wrapper}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn csharp_bridge_deduplicates_escaped_and_bare_identical_aliases() {
        let root = crate::app::temp_dir("csharp-identical-escaped-unit-aliases").unwrap();
        std::fs::write(
            root.join("Aliases.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("Api")).unwrap();
        for (file, class, method, alias) in [
            (
                "A.cs",
                "A",
                "EchoA",
                "using Row = System.Collections.Generic.List<int>;",
            ),
            (
                "B.cs",
                "B",
                "EchoB",
                "using @Row=System.Collections.Generic.List<int>;",
            ),
        ] {
            std::fs::write(
                root.join("Api").join(file),
                format!(
                    "{alias}\n\
                     public static class {class} {{ public static @Row {method}(@Row row) => row; }}\n"
                ),
            )
            .unwrap();
        }

        let report = crate::analyze::analyze_lang(&root, super::super::Lang::Csharp).unwrap();
        let unit = report
            .units
            .iter()
            .find(|unit| unit.files.iter().any(|file| file == "Api/A.cs"))
            .unwrap();
        assert_eq!((unit.exports, unit.bridgeable), (2, 2), "{unit:?}");

        let out = root.join("out");
        let outcome = crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: &unit.id,
            kind: None,
            out: Some(out.clone()),
            name: Some("csharp-aliases-rs".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: crate::bridge::Allocator::default(),
        })
        .unwrap();
        assert_eq!(outcome.exports, ["EchoA", "EchoB"]);
        let manifest = crate::bridge::Manifest::load(&out).unwrap();
        let wrapper =
            std::fs::read_to_string(out.join(crate::codegen_csharp::wrapper_path(&manifest)))
                .unwrap();
        assert_eq!(
            wrapper
                .lines()
                .filter(|line| line.starts_with("using Row"))
                .count(),
            1,
            "{wrapper}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_nested_or_named_tuple_element_keeps_its_type() {
        // `((int, int), string)` keeps the spaces inside its first element; `(int Count, int Width)`
        // names its elements. Both cross as a JSON array.
        assert_eq!(
            csharp_to_ts("((int, int), string)").as_deref(),
            Ok("unknown")
        );
        assert_eq!(
            csharp_to_ts("(int Count, int Width)").as_deref(),
            Ok("unknown")
        );
        // An element the bridge cannot carry keeps its own refusal, with the element named.
        let keys = csharp_to_ts("(Dictionary<int, string>, int)").unwrap_err();
        assert!(keys.contains("keys are strings"), "{keys}");
        // A collection of tuples follows: the element becomes a JSON value like the tuple itself.
        assert_eq!(
            csharp_to_ts("List<(int, string)>").as_deref(),
            Ok("unknown[]")
        );
        assert_eq!(
            csharp_to_ts("Dictionary<string, (int, int)>").as_deref(),
            Ok("Record<string, unknown>")
        );
        // An element that cannot cross is still refused, and the element is named.
        let refusal = csharp_to_ts("(decimal, int)").unwrap_err();
        assert!(refusal.contains("decimal"), "{refusal}");
        // Eight elements: `ValueTuple<T1..T7, TRest>` reports its tail as one nested tuple, so the
        // generated converter threw at run time. Refused instead.
        let long = csharp_to_ts("(int, int, int, int, int, int, int, int)").unwrap_err();
        assert!(
            long.contains("more than seven") || long.contains("8 elements"),
            "{long}"
        );
        assert_eq!(
            csharp_to_ts("(int, int, int, int, int, int, int)").as_deref(),
            Ok("unknown"),
            "seven is still carried"
        );
    }

    #[test]
    fn every_overload_of_a_name_is_blocked() {
        let src = "namespace Acme;\npublic static class Nums\n{\n\
                   public static int Add(int a, int b) { return a + b; }\n\
                   public static double Add(double a, double b) { return a + b; }\n\
                   public static int One() { return 1; }\n}\n";
        let fns = exports("src/Nums.cs", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(blocked, [("Add", true), ("Add", true), ("One", false)]);
    }

    #[test]
    fn methods_of_two_classes_are_not_overloads() {
        let src = "namespace Acme;\npublic static class Json { public static int Parse(string s) { return 1; } }\n\
                   public static class Xml { public static int Parse(string s) { return 2; } }\n";
        let fns = exports("src/Parsers.cs", src);
        assert_eq!(fns.len(), 2);
        assert!(fns.iter().all(|f| f.blocker.is_none()), "{fns:?}");
    }

    #[test]
    fn comments_inside_the_parameter_list_are_not_parameters() {
        let src = "namespace Demo;\npublic static class Calc\n{\n    public static int Clamp(\n        int v, // value to clamp\n        int lo, int hi /* inclusive bounds */) => System.Math.Min(System.Math.Max(v, lo), hi);\n}\n";
        let fns = exports("src/Calc.cs", src);
        assert_eq!(fns.len(), 1, "{fns:?}");
        assert!(fns[0].blocker.is_none(), "{:?}", fns[0].blocker);
        let params: Vec<(&str, &str)> = fns[0]
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.ts_type.as_str()))
            .collect();
        assert_eq!(params, [("v", "int"), ("lo", "int"), ("hi", "int")]);
    }

    #[test]
    fn a_comment_before_a_default_is_not_the_default() {
        // The comment sits inside the parameter node, between the name and `= 1`.
        let src = "namespace Demo;\npublic static class Calc\n{\n    public static int Pad(int n /* width */ = 1, int m // after\n        = 2) => n + m;\n}\n";
        let fns = exports("src/Calc.cs", src);
        assert_eq!(fns.len(), 1, "{fns:?}");
        assert!(fns[0].blocker.is_none(), "{:?}", fns[0].blocker);
        let defaults: Vec<Option<&str>> =
            fns[0].params.iter().map(|p| p.default.as_deref()).collect();
        assert_eq!(defaults, [Some("1"), Some("2")]);
    }

    #[test]
    fn maps_types() {
        assert_eq!(csharp_to_ts("List<string>").unwrap(), "string[]");
        assert_eq!(
            csharp_to_ts("Dictionary<string, List<int>>").unwrap(),
            "Record<string, int[]>"
        );
        assert_eq!(csharp_to_ts("double[]").unwrap(), "number[]");
        assert_eq!(csharp_to_ts("int?").unwrap(), "int | undefined");
        assert!(csharp_to_ts("decimal").is_err());
        assert!(csharp_to_ts("Task<int>").is_err());
        assert!(csharp_to_ts("Point").is_err());
    }

    #[test]
    fn finds_public_static_methods_in_namespaces() {
        let src = "using System.Collections.Generic;\nnamespace Acme.Text;\n\
                   public static class Slug {\n\
                   public static string Slugify(string text, int max) => text;\n\
                   public static List<string> Words(string text) { return new(); }\n\
                   public static T Id<T>(T x) => x;\n\
                   public static void Swap(ref int a, ref int b) {}\n\
                   static int Hidden() => 1;\n\
                   public int Instance() => 1;\n}\n\
                   internal static class Private { public static int No() => 1; }\n";
        let fns = exports("src/Text/Slug.cs", src);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Slugify", "Words", "Id", "Swap"]);
        assert_eq!(fns[0].params[1].ts_type, "int");
        assert_eq!(
            fns[0].prototype.as_deref(),
            Some("Acme.Text.Slug.Slugify(string text, int max)")
        );
        assert_eq!(fns[1].returns, "string[]");
        assert!(fns[2].blocker.is_some());
        assert!(
            fns[3]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("reference"))
        );

        let block = "namespace Acme { namespace Text { public class A { public static bool B() => true; } } }";
        let fns = exports("A.cs", block);
        assert_eq!(fns[0].prototype.as_deref(), Some("Acme.Text.A.B()"));
    }

    #[test]
    fn a_default_that_names_a_constant_stays_in_csharp() {
        let src = "namespace Acme.Textkit.Text;\n\
                   public static class Pad {\n\
                   public const int Width = 8;\n\
                   public static string Left(string @class, int width = Width, string sep = \"\\\"\\\\\") => @class;\n\
                   public static string Right(string s, int width = Pad.Width) => s;\n\
                   public static int Twice(int n = Width * 2) => n;\n\
                   public static string Name(string @event, int @params = 0) => @event;\n\
                   public static string Lit(int n = 0, string s = \"a\", bool b = false, double d = -1.5, int m = -3, string? t = null, int z = default, long l = 10L, string v = @\"x\\y\") => s;\n\
                   public static int Typed(int n = default(int)) => n;\n\
                   public static long Caps(int max = int.\nMaxValue, long min = long.MinValue, byte b = byte.MaxValue) => min;\n\
                   public static int Qualified(int max = System.Int32.MaxValue) => max;\n\
                   public static int Hidden(System.Collections.Generic.List<int> xs = default(Inner)) => 1;\n\
                   }\n";
        let fns = exports("src/Text/Pad.cs", src);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("{name} not in {fns:?}"))
                .blocker
                .clone()
        };
        assert_eq!(
            blocker("Left").as_deref(),
            Some("has a default that names `Width`, which the wrapper cannot see")
        );
        assert_eq!(
            blocker("Right").as_deref(),
            Some("has a default that names `Pad.Width`, which the wrapper cannot see")
        );
        assert!(
            blocker("Twice")
                .as_deref()
                .is_some_and(|b| b.contains("`Width * 2`")),
            "{:?}",
            blocker("Twice")
        );
        assert_eq!(blocker("Name"), None);
        assert_eq!(blocker("Lit"), None);
        assert_eq!(blocker("Typed"), None);
        // A built-in type's constant is visible from the wrapper; a qualified type name may not be.
        assert_eq!(blocker("Caps"), None);
        assert_eq!(
            blocker("Qualified").as_deref(),
            Some("has a default that names `System.Int32.MaxValue`, which the wrapper cannot see")
        );
        assert!(
            blocker("Hidden")
                .as_deref()
                .is_some_and(|b| b.contains("`default(Inner)`")),
            "{:?}",
            blocker("Hidden")
        );
        let lit = fns.iter().find(|f| f.name == "Lit").unwrap();
        assert_eq!(lit.params[0].default.as_deref(), Some("0"));
        assert_eq!(lit.params[3].default.as_deref(), Some("-1.5"));
    }

    #[test]
    fn flags_risks_and_usings() {
        let src = "using System.Text.RegularExpressions;\nusing Newtonsoft.Json;\n\
                   class C { async Task<int> F(string s) { lock (this) {} \
                   var r = Regex.IsMatch(s, @\"(?<=a)b\"); decimal d = 1m; \
                   return s.Substring(1).Length / 2; } }";
        let facts = scan(src);
        let specs: Vec<&str> = facts.imports.iter().map(|i| i.specifier.as_str()).collect();
        assert_eq!(specs, ["System.Text.RegularExpressions", "Newtonsoft.Json"]);
        for risk in [
            Risk::Async,
            Risk::Concurrency,
            Risk::RegexSyntax,
            Risk::NumberSemantics,
            Risk::StringOffsets,
            Risk::DivisionSemantics,
        ] {
            assert!(
                facts.risks.contains_key(&risk),
                "{risk:?}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn flags_target_typed_hash_collections() {
        let src = "using System.Collections.Generic;\n\
                   class C {\n\
                   private readonly Dictionary<string, int> counts = new();\n\
                   private readonly HashSet<string> names = new();\n\
                   void F() {\n\
                   HashSet<string> seen = new();\n\
                   Dictionary<string, int> lengths = new();\n\
                   List<int> xs = new();\n\
                   var explicitSet = new HashSet<string>();\n\
                   var explicitMap = new Dictionary<string, int>();\n\
                   }\n\
                   }";
        let facts = scan(src);
        assert_eq!(
            facts.risks.get(&Risk::UnorderedIteration),
            Some(&vec![3, 4, 6, 7, 9, 10]),
            "{:?}",
            facts.risks
        );
    }

    #[test]
    fn target_typed_type_resolves_nested_initializer_types() {
        let src = "using System.Collections.Generic;\n\
                   class C {\n\
                   void F() {\n\
                   Dictionary<string, List<int>> listValues = new() { [\"x\"] = new() };\n\
                   Dictionary<string, HashSet<int>> hashValues = new() { [\"x\"] = new() };\n\
                   Dictionary<string, List<int>> listPairs = new() { { \"x\", new() } };\n\
                   Dictionary<string, HashSet<int>> hashPairs = new() { { \"x\", new() } };\n\
                   HashSet<HashSet<int>> nestedSets = new() { new() };\n\
                   Dictionary<string, int> plain = new();\n\
                   }\n\
                   }";
        let facts = scan(src);
        assert_eq!(
            facts.risks.get(&Risk::UnorderedIteration),
            Some(&vec![4, 5, 5, 6, 7, 7, 8, 8, 9]),
            "{:?}",
            facts.risks
        );
    }

    #[test]
    fn classifies_test_sources_in_a_root_project_without_test_suffixes() {
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-csharp-test-root-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Tests.csproj"),
            "<Project><IsTestProject>true</IsTestProject></Project>",
        )
        .unwrap();
        std::fs::write(dir.join("ValidatorCases.cs"), "class ValidatorCases {}").unwrap();
        std::fs::write(dir.join("src/Library.csproj"), "<Project />").unwrap();
        std::fs::write(dir.join("src/Library.cs"), "public class Library {}").unwrap();
        let ws = discover(&dir).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(ws.files[0].kind, FileKind::Test);
        assert_eq!(ws.files[1].kind, FileKind::Source);
    }

    #[test]
    fn resolves_records_and_plain_classes() {
        let src = "namespace A;\n\
                   public record Point(double X, double Y);\n\
                   public class Box { public string Label { get; set; } = \"\"; public int[] Sizes { get; init; } }\n\
                   public class Made { public Made(int n) {} public int N { get; set; } }\n\
                   public class Kid : Box { public int Age { get; set; } }\n\
                   public class Holder { public decimal Amount { get; set; } }\n";
        let tree = syntax::parse(&language(), src).unwrap();
        let mut shapes = HashMap::new();
        collect_shapes(tree.root_node(), src, &mut shapes);
        SHAPES.with(|s| *s.borrow_mut() = shapes);
        assert_eq!(csharp_to_ts("Point").unwrap(), "{ X: number; Y: number }");
        assert_eq!(
            csharp_to_ts("List<Box>").unwrap(),
            "({ Label: string; Sizes: int[] })[]"
        );
        assert!(
            csharp_to_ts("Made")
                .unwrap_err()
                .contains("not a plain record")
        );
        assert!(
            csharp_to_ts("Kid")
                .unwrap_err()
                .contains("not a plain record")
        );
        assert!(
            csharp_to_ts("Holder")
                .unwrap_err()
                .contains("`Holder.Amount` uses `decimal`")
        );
        SHAPES.with(|s| s.borrow_mut().clear());
    }

    #[test]
    fn comments_inside_record_and_constructor_parameters_are_not_parameters() {
        let src = "namespace A;\n\
                   public record Point(double X /* across */, double Y // up\n);\n\
                   public class Box { public Box(/* nothing */) {} public int N { get; set; } }\n";
        let tree = syntax::parse(&language(), src).unwrap();
        let mut shapes = HashMap::new();
        collect_shapes(tree.root_node(), src, &mut shapes);
        SHAPES.with(|s| *s.borrow_mut() = shapes);
        let point = csharp_to_ts("Point");
        let boxed = csharp_to_ts("Box");
        SHAPES.with(|s| s.borrow_mut().clear());
        assert_eq!(point.unwrap(), "{ X: number; Y: number }");
        assert_eq!(boxed.unwrap(), "{ N: int }");
    }

    #[test]
    fn reads_package_references() {
        let proj = r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup>
            <PackageReference Include="Newtonsoft.Json" Version="13.0.3" />
            <PackageReference Include="Serilog" Version="4.0.0"></PackageReference>
            </ItemGroup></Project>"#;
        assert_eq!(package_references(proj), ["Newtonsoft.Json", "Serilog"]);
    }

    #[test]
    fn is_test_project_package_ids_ignore_ascii_case() {
        for (name, expected) in [
            ("Newtonsoft.Json", false),
            ("My.NUnit", false),
            ("xuni", false),
            ("xunié", false),
            ("XUnitConverter", false),
            ("xunitconverter", false),
            ("XuNiT-runner", false),
            ("xunité", false),
            ("NuNiTTools", false),
            ("NuNiT3TestAdapterExtra", false),
            ("NuNiTLiteExtra", false),
            ("MsTeSt.TestFrameworkHelper", false),
            ("MiCrOsOfT.NeT.Test.SdkExtras", false),
            ("xunit", true),
            ("NUnit", true),
            ("MSTest.TestFramework", true),
            ("Microsoft.NET.Test.Sdk", true),
            ("xunit.runner.visualstudio", true),
            ("nunit", true),
            ("XuNiT.runner.visualstudio", true),
            ("XUNIT.V3", true),
            ("NuNiT.Analyzers", true),
            ("NuNiT3TestAdapter", true),
            ("NuNiTLite", true),
            ("mstest.testframework", true),
            ("microsoft.net.test.sdk", true),
        ] {
            let project = format!(
                r#"<Project><ItemGroup><PackageReference Include="{name}" PrivateAssets="all" /></ItemGroup></Project>"#
            );
            assert_eq!(is_test_project(&project), expected, "{name}");
        }
        assert!(!is_test_project(
            r#"<Project><!-- <PackageReference Include="NuNiT" /> --></Project>"#
        ));
        assert!(!is_test_project(
            r#"<Project><!-- <PackageReference Include="XuNiT.runner.visualstudio" /> --><PackageReference Include="XUnitConverter" PrivateAssets="all" /></Project>"#
        ));
    }

    #[test]
    fn is_test_project_flag_ignores_ascii_case() {
        for (value, expected) in [
            ("false", false),
            ("False", false),
            ("", false),
            ("true-ish", false),
            ("true", true),
            ("True", true),
            ("TRUE", true),
            (" tRuE ", true),
        ] {
            let project = format!("<Project><IsTestProject>{value}</IsTestProject></Project>");
            assert_eq!(is_test_project(&project), expected, "{value:?}");
        }
        for (properties, expected) in [
            (
                "<PropertyGroup><IsTestProject>True</IsTestProject></PropertyGroup><PropertyGroup><IsTestProject>false</IsTestProject></PropertyGroup>",
                false,
            ),
            (
                "<PropertyGroup><IsTestProject>False</IsTestProject></PropertyGroup><PropertyGroup><IsTestProject>tRuE</IsTestProject></PropertyGroup>",
                true,
            ),
            (
                "<IsTestProject>True</IsTestProject><!-- <IsTestProject>false</IsTestProject> -->",
                true,
            ),
            (
                "<IsTestProject>false</IsTestProject><!-- <IsTestProject>True</IsTestProject> -->",
                false,
            ),
            (
                "<IsTestProject>True</IsTestProject><IsTestProject>false</IsTestProject><!-- <IsTestProject>True</IsTestProject> -->",
                false,
            ),
            (
                "<IsTestProject>false</IsTestProject><IsTestProject>True</IsTestProject><!-- <IsTestProject>false</IsTestProject> -->",
                true,
            ),
        ] {
            let project = format!("<Project>{properties}</Project>");
            assert_eq!(is_test_project(&project), expected, "{properties}");
        }
        assert!(!is_test_project(
            "<Project><!-- <IsTestProject>True</IsTestProject> --></Project>"
        ));
        assert!(!is_test_project("<Project />"));
    }

    #[test]
    fn csproj_elements_with_attributes_are_parsed() {
        let csproj = r#"<Project>
            <PropertyGroup>
                <!-- <AssemblyName Condition="true">OldName</AssemblyName> -->
                <AssemblyName Condition="'$(TargetFramework)' == 'net8.0'">MyLib</AssemblyName>
                <IsTestProject Condition="'$(IsTestProject)' == ''">true</IsTestProject>
            </PropertyGroup>
            <ItemGroup>
                <PackageReference Include="Newtonsoft.Json" Version="13.0.3" />
                <PackageReference Include="SomeTool" Version="1.0.0">
                    <PrivateAssets Condition="'$(Configuration)' == 'Release'">all</PrivateAssets>
                </PackageReference>
                <PackageReference Include="SelfClosing" Version="1.0.0">
                    <PrivateAssets />
                </PackageReference>
            </ItemGroup>
        </Project>"#;
        assert_eq!(element(csproj, "AssemblyName").as_deref(), Some("MyLib"));
        assert!(is_test_project(csproj));
        assert_eq!(
            package_references(csproj),
            vec!["Newtonsoft.Json", "SelfClosing"]
        );
        assert!(!is_test_project(
            r#"<Project><IsTestProject>true</IsTestProject><IsTestProject Condition="true">false</IsTestProject ></Project>"#
        ));
    }

    #[test]
    fn mstest_and_tunit_packages_mark_test_projects() {
        for pkg in ["MSTest", "MSTest.TestAdapter", "TUnit", "TUnit.Core"] {
            let csproj = format!(
                r#"<Project><ItemGroup><PackageReference Include="{pkg}" Version="1.0.0" /></ItemGroup></Project>"#
            );
            assert!(is_test_project(&csproj), "{pkg} should mark test project");
        }
    }

    #[test]
    fn excludes_build_only_and_private_assets_all_packages() {
        let proj = r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup>
            <PackageReference Include="Newtonsoft.Json" Version="13.0.3" />
            <PackageReference Include="Microsoft.SourceLink.GitHub" Version="8.0.0" />
            <PackageReference Include="StyleCop.Analyzers" Version="1.2.0" />
            <PackageReference Include="coverlet.collector" Version="6.0.0" />
            <PackageReference Include="SomeGenerator" Version="1.0.0" PrivateAssets="all" />
            <PackageReference Include="AnotherGen" Version="1.0.0" PrivateAssets='ALL' />
            <PackageReference Include="Serilog" Version="4.0.0" />
            <PackageReference Include="PolySharp" Version="1.14.1">
              <PrivateAssets> All </PrivateAssets>
              <IncludeAssets>runtime; build; native; contentfiles; analyzers</IncludeAssets>
            </PackageReference>
            <PackageReference Include="PartialPrivate" Version="1.0.0" PrivateAssets="analyzers" />
            </ItemGroup></Project>"#;
        assert_eq!(
            package_references(proj),
            ["Newtonsoft.Json", "Serilog", "PartialPrivate"]
        );
        // Test-project detection still inspects unfiltered references (e.g. a runner with
        // PrivateAssets="all" when xunit itself comes from Directory.Build.props).
        let test_proj = r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup>
            <PackageReference Include="xunit.runner.visualstudio" Version="2.8.0" PrivateAssets="all" />
            </ItemGroup></Project>"#;
        assert!(is_test_project(test_proj));
        assert!(package_references(test_proj).is_empty());
    }

    #[test]
    fn resolve_respects_project_prefix_boundaries_and_project_root_files() {
        let pkg = |name: &str, dir: &str| Package {
            name: name.into(),
            dir: dir.into(),
            src_root: dir.into(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        };
        let ws = Workspace {
            packages: vec![
                pkg("Acme", "src/Acme"),
                pkg("AcmeTools", "src/AcmeTools"),
                pkg("WidgetKit", "src/App/Core"),
            ],
            files: Vec::new(),
        };
        let index = HashMap::from([
            ("src/Acme/Tools/Wrong.cs", 0usize),
            ("src/AcmeTools/Service.cs", 1usize),
            ("src/App/Core/Service.cs", 2usize),
        ]);
        // `Acme` must not strip the prefix from `AcmeTools` without a `.` boundary.
        assert!(matches!(
            resolve("AcmeTools", &ws, &FolderIndex::new(&index)),
            crate::lang::Resolution::File(1)
        ));
        // A source file sitting directly in `p.dir` (`folder == p.dir`) must resolve.
        assert!(matches!(
            resolve("App.Core", &ws, &FolderIndex::new(&index)),
            crate::lang::Resolution::File(2)
        ));
    }

    #[test]
    fn resolve_matches_folders_ending_in_the_namespace_dir_and_picks_the_smallest_file() {
        let ws = Workspace {
            packages: vec![Package {
                name: "Acme".into(),
                dir: "src/Acme".into(),
                src_root: "src/Acme".into(),
                deps: Vec::new(),
                dev_deps: Vec::new(),
                namespaces: Vec::new(),
            }],
            files: Vec::new(),
        };
        let index = HashMap::from([
            // Outside the project but sorting before its files: must not win.
            ("src/Acme.Old/Text/A.cs", 0usize),
            ("src/Other/Text/A.cs", 6usize),
            // Inside the project and sorting first, but not named `Text`: must not win.
            ("src/Acme/MyText/A.cs", 5usize),
            ("src/Acme/W/text/A.cs", 7usize),
            ("src/Acme/Y/Text/Z.cs", 1usize),
            ("src/Acme/X/Text/N.cs", 2usize),
            ("src/Acme/X/Text/M.cs", 3usize),
            ("src/Acme/Lib/Json/Only.cs", 4usize),
        ]);
        let folders = FolderIndex::new(&index);
        // Several folders end in `Text`: the smallest file path among them wins.
        assert!(matches!(
            resolve("Acme.Text", &ws, &folders),
            crate::lang::Resolution::File(3)
        ));
        // The folder path only has to end in the namespace folder, not equal it.
        assert!(matches!(
            resolve("Acme.Json", &ws, &folders),
            crate::lang::Resolution::File(4)
        ));
        assert!(matches!(
            resolve("Acme.Missing", &ws, &folders),
            crate::lang::Resolution::External(_)
        ));
    }

    #[test]
    fn formatted_member_access_keeps_its_risks() {
        let facts = scan(
            r#"
class Demo {
    bool Check(string s, string p, object o) {
        var re = new System.Text.RegularExpressions.
            Regex(p);
        var seen = new System.Collections.Generic.
            HashSet<int>();
        return System.Text.RegularExpressions
            .Regex
            /* why the line break */
            .IsMatch(s, p)
            && s
                .Substring(1)
                .Length > 0
            && o
                .GetType() != null;
    }
}
"#,
        );
        assert_eq!(
            facts.risks.get(&Risk::DynamicRegex).map(Vec::as_slice),
            Some(&[4, 8][..]),
            "{:?}",
            facts.risks
        );
        assert_eq!(
            facts
                .risks
                .get(&Risk::UnorderedIteration)
                .map(Vec::as_slice),
            Some(&[6][..]),
            "{:?}",
            facts.risks
        );
        assert_eq!(
            facts.risks.get(&Risk::StringOffsets).map(Vec::as_slice),
            Some(&[12][..]),
            "{:?}",
            facts.risks
        );
        assert_eq!(
            facts.risks.get(&Risk::Reflection).map(Vec::as_slice),
            Some(&[15][..]),
            "{:?}",
            facts.risks
        );
    }

    #[test]
    fn flags_qualified_regex_and_hash_collections() {
        let unordered = scan(
            r#"
class Demo {
    void Run() {
        var d = new System.Collections.Generic.Dictionary<string, int>();
        var s = new System.Collections.Generic.HashSet<string>();
        System.Collections.Generic.Dictionary<string, int> td = new();
        var nested = new System.Collections.Generic.Dictionary<string, System.Collections.Generic.HashSet<int>> {
            ["a"] = new()
        };
    }
}
"#,
        );
        assert_eq!(
            unordered
                .risks
                .get(&Risk::UnorderedIteration)
                .map(Vec::as_slice),
            Some(&[4, 5, 6, 7, 8][..]),
            "{:?}",
            unordered.risks
        );

        let dynamic = scan(
            r#"
class Demo {
    bool Check(string s, string p) {
        var re = new System.Text.RegularExpressions.Regex(p);
        return System.Text.RegularExpressions.Regex.IsMatch(s, p);
    }
}
"#,
        );
        assert_eq!(
            dynamic.risks.get(&Risk::DynamicRegex).map(Vec::as_slice),
            Some(&[4, 5][..]),
            "{:?}",
            dynamic.risks
        );

        let fancy = scan(
            r#"
class Demo {
    bool Check(string s) {
        var re = new System.Text.RegularExpressions.Regex("(?<=a)b");
        return System.Text.RegularExpressions.Regex.Replace(s, "(?!b)a", "") != "";
    }
}
"#,
        );
        assert_eq!(
            fancy.risks.get(&Risk::RegexSyntax).map(Vec::as_slice),
            Some(&[4, 5][..]),
            "{:?}",
            fancy.risks
        );

        let custom = scan(
            r#"
class Demo {
    void Check(string s, string p) {
        var d = new MyApp.Dictionary<string, int>();
        var r = new MyApp.Regex(p);
        MyApp.Regex.IsMatch(s, p);
    }
}
"#,
        );
        assert!(
            !custom.risks.contains_key(&Risk::UnorderedIteration)
                && !custom.risks.contains_key(&Risk::DynamicRegex),
            "{:?}",
            custom.risks
        );
    }

    #[test]
    fn an_escaped_field_name_and_a_qualified_nameof_are_read_by_their_bare_name() {
        // `@n` and `n` are one identifier to C#, so a field declared `@n` and read as `n` is the
        // same field; and `nameof(Counter.n)` names the field without reading it (reviews of
        // #1903).
        let src = "namespace Acme;\npublic static class Counter\n{\n\
                   private static int @n;\n\
                   public static int Read() { return n; }\n\
                   public static string Named() { return nameof(Counter.n); }\n\
                   }\n";
        let fns = exports("src/Counter.cs", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(
            blocked,
            [("Read", true), ("Named", false)],
            "the bare read hits the escaped field; `nameof` over the qualified name reads nothing"
        );
    }

    #[test]
    fn a_delegate_call_and_a_qualified_receiver_are_still_reads() {
        // Three shapes the plain field check missed (reviews of #1903): a field holding a delegate
        // that the method calls, the class named by its fully qualified name, and an argument that
        // a local does shadow.
        let src = "namespace Acme;\npublic static class Counter\n{\n\
                   private static int n;\n\
                   private static System.Func<int> d = () => 1;\n\
                   public static int Called() { return d(); }\n\
                   public static int Qualified() { return Acme.Counter.n; }\n\
                   public static int Shadowed(int n) { return System.Math.Abs(n); }\n\
                   }\n";
        let fns = exports("src/Counter.cs", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(
            blocked,
            [("Called", true), ("Qualified", true), ("Shadowed", false)],
            "the delegate and the qualified receiver read the field; the shadowed argument does not"
        );
    }

    #[test]
    fn a_name_that_hides_the_class_or_asks_for_a_name_is_not_a_read() {
        // Two shapes that look like a field read and are not: a parameter named like the class
        // hides it (`Counter.Length` reads that parameter), and `nameof(n)` names `n` without
        // reading it (reviews of #1903).
        let src = "namespace Acme;\npublic static class Counter\n{\n\
                   private static int n;\n\
                   public static int Size(int[] Counter) { return Counter.Length; }\n\
                   public static string Named() { return nameof(n); }\n\
                   public static int Reads() { return n; }\n\
                   }\n";
        let fns = exports("src/Counter.cs", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(
            blocked,
            [("Size", false), ("Named", false), ("Reads", true)],
            "the parameter and nameof read nothing; the bare `n` still does"
        );
    }

    #[test]
    fn a_static_mutable_field_keeps_the_methods_that_touch_it() {
        // Java and Kotlin keep a method that reads or writes a `static` field that can change
        // (issue #1409's rule); the port would own a second copy, and a recording of a few calls
        // in one process holds the same numbers as a port that starts at zero, so `diff` would
        // pass. A `static readonly` or `const` field is a value the port can copy.
        let src = "namespace Acme;\npublic static class Counter\n{\n\
                   private static int n;\n\
                   public static readonly int Max = 3;\n\
                   private const int Step = 2;\n\
                   public static int Next() { n += 1; return n; }\n\
                   public static int Read() { return Counter.n; }\n\
                   public static int Constant() { return Max * Step; }\n\
                   public static int Twice(int n) { return n * 2; }\n\
                   public static int Local() { int n = 4; return n; }\n\
                   public static int Each(int[] xs) { int t = 0; foreach (var n in xs) { t += n; } return t; }\n\
                   public static int Lambda() { System.Func<int, int> f = n => n * 2; return f(1); }\n\
                   public static int Inner() { System.Func<int, int> f = x => x + n; return f(1); }\n\
                   }\n";
        let fns = exports("src/Counter.cs", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(
            blocked,
            [
                ("Next", true),
                ("Read", true),
                ("Constant", false),
                ("Twice", false),
                ("Local", false),
                ("Each", false),
                ("Lambda", false),
                ("Inner", true),
            ]
        );
        let reason = |name: &str| -> String {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
                .unwrap_or_default()
        };
        assert_eq!(reason("Next"), "reads app state (the static field `n`)");
        assert_eq!(reason("Read"), "reads app state (the static field `n`)");
        assert_eq!(reason("Inner"), "reads app state (the static field `n`)");
    }

    #[test]
    fn projects_in_one_folder_keep_all_their_dependencies() {
        let dir = crate::app::temp_dir("csharp-two-projects").unwrap();
        let project = |packages: &[&str]| {
            let references: String = packages
                .iter()
                .map(|p| format!("<PackageReference Include=\"{p}\" Version=\"1.0.0\" />"))
                .collect();
            format!(
                "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup>{references}</ItemGroup></Project>"
            )
        };
        std::fs::write(dir.join("App.csproj"), project(&["Serilog", "Dapper"])).unwrap();
        std::fs::write(dir.join("Lib.csproj"), project(&["Dapper", "CsvHelper"])).unwrap();
        let ws = discover(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ws.packages.len(), 1);
        let mut deps = ws.packages[0].deps.clone();
        deps.sort();
        assert_eq!(deps, ["CsvHelper", "Dapper", "Serilog"]);
    }

    #[test]
    fn a_greater_than_sign_in_a_condition_does_not_end_the_reference() {
        let proj = r#"<Project><ItemGroup>
            <PackageReference Condition="'$(Major)' > '5'" Include="Serilog" Version="3.0.0" />
            <PackageReference Include="MyAnalyzers" Condition="'$(Major)' > '5'" PrivateAssets="all" />
            </ItemGroup></Project>"#;
        assert_eq!(package_references(proj), ["Serilog"]);
    }

    #[test]
    fn pattern_risk_unescapes_verbatim_trailing_quotes() {
        let src = r#"using System.Text.RegularExpressions;
class C { bool F(string s) => Regex.IsMatch(s, @"(?<=\"")x"""); }"#;
        let tree = syntax::parse(&language(), src).unwrap();
        let root = tree.root_node();
        fn find_lit<'a>(n: tree_sitter::Node<'a>) -> Option<tree_sitter::Node<'a>> {
            if n.kind() == "verbatim_string_literal" {
                return Some(n);
            }
            for i in 0..n.child_count() {
                if let Some(c) = n.child(i).and_then(find_lit) {
                    return Some(c);
                }
            }
            None
        }
        let found = find_lit(root);
        assert_eq!(pattern_risk(found, src), Some(Risk::RegexSyntax));
    }

    #[test]
    fn an_attributed_by_ref_parameter_stays_in_csharp() {
        for (src, expected) in [
            (
                "public static class M { public static int F([System.Runtime.InteropServices.In] ref int x) { x += 1; return x; } }",
                "takes a parameter by reference",
            ),
            (
                "public static class M { public static bool F([System.Diagnostics.CodeAnalysis.NotNullWhen(true)] out string? x) { x = \"1\"; return true; } }",
                "takes a parameter by reference",
            ),
            (
                "public static class M { public static int F([System.Runtime.InteropServices.In] params int[] xs) { return 0; } }",
                "is variadic (`params`)",
            ),
        ] {
            let f = &exports("M.cs", src)[0];
            assert_eq!(f.blocker.as_deref(), Some(expected), "{src}");
        }
    }
}
