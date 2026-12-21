//! Kotlin: Gradle Kotlin DSL modules, imports, risks, the artifact-to-crate table, and the
//! JVM-visible functions a Kotlin file exposes.
//!
//! Kotlin has no `static` keyword, but it has two ways to produce a JVM static method:
//! a top-level function (compiled into `<File>Kt`) and `@JvmStatic` in an `object` or a
//! `companion object`. Both are exported here with a Java-shaped `prototype`, so the
//! existing Java JNI codegen, batch codegen, reflection driver and shadow generation can
//! be reused without changes. A Java wrapper can call a Kotlin static method directly.

use std::collections::HashMap;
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
    tree_sitter_kotlin_ng::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    "build",
    ".gradle",
    ".idea",
    "out",
    "target",
    "node_modules",
    "bin",
    ".kotlin",
];

// ---- discovery -------------------------------------------------------------------------------

fn detect_src_root(root: &Path, dir: &str) -> String {
    for candidate in [
        "src/main/kotlin",
        "src/main/java",
        "src/commonMain/kotlin",
        "src/jvmMain/kotlin",
        "src",
    ] {
        if root.join(dir).join(candidate).is_dir() {
            return join(dir, candidate);
        }
    }
    dir.to_string()
}

fn is_test_source_dir(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts
        .windows(2)
        .any(|w| w[0] == "src" && matches!(w[1], "test" | "androidTest" | "commonTest" | "jvmTest"))
}

pub fn discover(root: &Path) -> Result<Workspace> {
    let mut packages: Vec<Package> = Vec::new();
    let mut files = Vec::new();
    let root_buf = root.to_path_buf();
    use crate::walk::Entries;
    let walker = crate::walk::filtered(root, move |e| {
        if !e.file_type().is_some_and(|t| t.is_dir())
            || !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref())
        {
            return true;
        }
        // `src/main/kotlin/build/` can be a real package; other `build/` folders are output.
        e.file_name() == "build"
            && e.path()
                .strip_prefix(&root_buf)
                .unwrap_or(e.path())
                .components()
                .any(|c| c.as_os_str() == std::ffi::OsStr::new("src"))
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
        if matches!(name, "pom.xml" | "build.gradle" | "build.gradle.kts") {
            let raw = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let (deps, dev) = super::java::dependencies(super::without_bom(&raw));
            packages.push(Package {
                name: if dir.is_empty() {
                    root.file_name()
                        .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
                } else {
                    dir.clone()
                },
                src_root: detect_src_root(root, &dir),
                dir,
                deps,
                dev_deps: dev,
                namespaces: Vec::new(),
            });
        } else if name.ends_with(".kt") {
            let is_test =
                is_test_source_dir(&rel) || name.ends_with("Test.kt") || name.ends_with("Tests.kt");
            files.push((
                rel,
                if is_test {
                    FileKind::Test
                } else {
                    FileKind::Source
                },
            ));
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
            src_root: detect_src_root(root, ""),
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

/// Imports of the hash collections, matched whole: `LinkedHashMap` keeps insertion order.
const HASH_IMPORTS: [&str; 4] = [
    "java.util.HashMap",
    "java.util.HashSet",
    "kotlin.collections.HashMap",
    "kotlin.collections.HashSet",
];

/// Calls that build a collection iterated in hash order.
const HASH_BUILDERS: [&str; 4] = ["HashMap", "HashSet", "hashMapOf", "hashSetOf"];

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Kotlin),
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
        "import" if node.is_named() => {
            let spec = text(node, source)
                .trim_start_matches("import")
                .trim()
                .to_string();
            match spec.as_str() {
                s if s.starts_with("kotlinx.coroutines") => {
                    add(&mut facts, Risk::Concurrency, node)
                }
                s if s.starts_with("kotlin.reflect") => add(&mut facts, Risk::Reflection, node),
                s if s.starts_with("java.util.regex") || s.starts_with("kotlin.text.Regex") => {
                    add(&mut facts, Risk::RegexSyntax, node)
                }
                s if HASH_IMPORTS.contains(
                    &s.split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(';'),
                ) =>
                {
                    add(&mut facts, Risk::UnorderedIteration, node)
                }
                _ => {}
            }
            facts.imports.push(Import {
                specifier: spec,
                type_only: false,
                dynamic: false,
            });
        }
        "nullable_type" => add(&mut facts, Risk::NullReferences, node),
        "throw_expression" | "try_expression" => add(&mut facts, Risk::Exceptions, node),
        "is_expression" | "type_test" | "as_expression" => {
            add(&mut facts, Risk::DynamicTyping, node)
        }
        "lambda_parameters" => add(&mut facts, Risk::Callbacks, node),
        "lambda_literal" if implicit_argument(node, source) => {
            add(&mut facts, Risk::Callbacks, node)
        }
        "delegation_specifiers" => add(&mut facts, Risk::ClassInheritance, node),
        "annotation" => {
            let a = text(node, source);
            if a.contains("Synchronized") || a.contains("Volatile") {
                add(&mut facts, Risk::Concurrency, node);
            }
        }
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
        "for_statement" | "while_statement" | "do_while_statement" => facts.loops += 1,
        "call_expression" => {
            let callee = text(node, source);
            for (needle, risk) in [
                ("substring", Risk::StringOffsets),
                ("charAt", Risk::StringOffsets),
                ("indexOf", Risk::StringOffsets),
                ("toInt(", Risk::IntegerSemantics),
                ("toLong(", Risk::IntegerSemantics),
                ("getClass", Risk::Reflection),
                ("javaClass", Risk::Reflection),
                ("forName", Risk::Reflection),
                ("getDeclaredMethod", Risk::Reflection),
                ("newInstance", Risk::Reflection),
                ("::class", Risk::Reflection),
                ("synchronized(", Risk::Concurrency),
            ] {
                if callee.contains(needle) {
                    add(&mut facts, risk, node);
                }
            }
            if let Some(head) = named_children(node).into_iter().next() {
                let call: String = text(head, source).split_whitespace().collect();
                if super::is_singleton_call(&call) {
                    add(&mut facts, Risk::AppState, node);
                }
                // `hashSetOf<String>()`, `HashMap()`, `java.util.HashSet(xs)`: Kotlin has them
                // without an import, so the call is what to look for. A callee with a call in it
                // (`hashSetOf<Int>().toList`) is another call on the result, counted once already.
                let name = if call.contains('(') {
                    ""
                } else {
                    call.split('<').next().unwrap_or("")
                };
                let short = name
                    .strip_prefix("java.util.")
                    .or_else(|| name.strip_prefix("kotlin.collections."))
                    .unwrap_or(name);
                if HASH_BUILDERS.contains(&short) {
                    add(&mut facts, Risk::UnorderedIteration, node);
                }
            }
            if callee.contains("Regex(") {
                let pattern = callee.split("Regex(").nth(1).unwrap_or("");
                if regex_needs_fancy(pattern, "") {
                    add(&mut facts, Risk::RegexSyntax, node);
                }
            }
        }
        _ => {}
    });
    facts
}

pub fn resolve(
    spec: &str,
    index: &HashMap<&str, usize>,
    ws: &Workspace,
    dirs: &super::java::DirIndex,
) -> super::Resolution {
    // `import a.b.C as Alias` keeps the dotted path, not the local alias.
    let spec = spec.split(" as ").next().unwrap_or(spec).trim();
    let wildcard = spec.ends_with(".*");
    let first = spec.split('.').next().unwrap_or("");
    if matches!(first, "kotlin" | "java" | "javax" | "jdk" | "sun") || spec.starts_with("com.sun.")
    {
        return super::Resolution::Stdlib;
    }
    let path = spec.trim_end_matches(".*").replace('.', "/");
    let find = |p: &str, packages: &[Package]| -> Option<usize> {
        for pkg in packages {
            let file = join(&pkg.src_root, &format!("{p}.kt"));
            if let Some(i) = index.get(file.as_str()) {
                return Some(*i);
            }
            // Kotlin `package a.b` maps to a folder; find any file in that folder.
            let dir = join(&pkg.src_root, p);
            if let Some(&(_, i)) = dirs.0.get(dir.as_str()) {
                return Some(i);
            }
        }
        None
    };
    if let Some(i) = find(&path, &ws.packages) {
        return super::Resolution::File(i);
    }
    // A class import can also resolve to a file in its parent package.
    if !wildcard
        && let Some((parent, _)) = path.rsplit_once('/')
        && let Some(i) = find(parent, &ws.packages)
    {
        return super::Resolution::File(i);
    }
    let external = crate::crates::longest_prefix("kotlin", spec)
        .map(str::to_string)
        .unwrap_or_else(|| spec.split('.').take(2).collect::<Vec<_>>().join("."));
    super::Resolution::External(external)
}

pub fn lookup(name: &str) -> Option<CrateMatch> {
    let key = name.split(':').next().unwrap_or(name);
    crate::crates::find("kotlin", key)
}

// ---- types -----------------------------------------------------------------------------------

/// Split a generic argument list at top-level commas.
fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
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

fn strip_kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(kw)?;
    if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// A Kotlin type in the TS-like dialect (return position), or why the bridge cannot carry it.
pub fn kotlin_to_ts(t: &str) -> Result<String, String> {
    kotlin_to_ts_inner(t, false)
}

/// A Kotlin parameter type in the TS-like dialect: covariant `out T` projections read as `T`.
pub fn kotlin_to_ts_param(t: &str) -> Result<String, String> {
    kotlin_to_ts_inner(t, true)
}

fn kotlin_to_ts_inner(t: &str, in_param: bool) -> Result<String, String> {
    let t = t.trim();
    let t = super::strip_outer_parens(t)
        .filter(|inner| split_top(inner).len() == 1)
        .unwrap_or(t);
    if t.contains("->") {
        return Err("takes or returns a function type".into());
    }
    if t == "*" {
        return Err("takes or returns `Any`: values of any type".into());
    }
    if let Some(bound) = strip_kw(t, "out") {
        if in_param && !bound.is_empty() {
            return kotlin_to_ts_inner(bound, true);
        }
        return Err(format!("uses a projection `{t}`"));
    }
    if strip_kw(t, "in").is_some() {
        return Err(format!("uses a projection `{t}`"));
    }
    if let Some(inner) = t.strip_suffix('?') {
        return kotlin_to_ts_inner(inner, in_param).map(|i| format!("{i} | undefined"));
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return kotlin_to_ts_inner(inner, in_param).map(|i| format!("{i}[]"));
    }
    let (head, args) = match t.find('<') {
        Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1])),
        _ => (t, Vec::new()),
    };
    let qualified = head.trim();
    let head = qualified.rsplit('.').next().unwrap_or(qualified).trim();
    if let Some(packages) = kotlin_type_packages(head)
        && !in_kotlin_type_package(qualified, packages)
    {
        return Err(super::uses_class(head));
    }
    let arg = |i: usize| -> Result<String, String> {
        args.get(i).map_or_else(
            || Err(format!("raw `{head}`")),
            |a| kotlin_to_ts_inner(a, in_param),
        )
    };
    Ok(match head {
        "String" | "CharSequence" => "string".into(),
        "Int" | "Long" | "Short" | "Byte" => "int".into(),
        "Float" | "Double" => "number".into(),
        "Boolean" => "boolean".into(),
        "Unit" | "Nothing" => "void".into(),
        "List" | "MutableList" | "ArrayList" | "Collection" | "Iterable" | "Array" | "IntArray"
        | "LongArray" | "DoubleArray" | "BooleanArray" | "LinkedHashSet" => {
            let inner = if head.ends_with("Array") && !matches!(head, "Array") {
                match head {
                    "IntArray" | "LongArray" => "int".into(),
                    "DoubleArray" => "number".into(),
                    "BooleanArray" => "boolean".into(),
                    _ => arg(0)?,
                }
            } else {
                arg(0)?
            };
            if inner.contains(' ') {
                format!("({inner})[]")
            } else {
                format!("{inner}[]")
            }
        }
        "Map" | "MutableMap" | "LinkedHashMap" | "HashMap" => {
            if arg(0)? != "string" {
                return Err(format!("`{t}`: JSON object keys are strings"));
            }
            format!("Record<string, {}>", arg(1)?)
        }
        // The TS side could map these (`int[]`/`number[]`), but the Java wire only converts element
        // arrays of int, long, double and boolean: `java_ty` returns None for byte, short and float, so
        // the generated glue would have no call wrapper for the unit.
        "ByteArray" | "ShortArray" | "FloatArray" => {
            return Err(format!(
                "uses `{head}`, which the Java wire cannot carry yet"
            ));
        }
        // Kotlin compiles a function that takes or returns an unsigned type under a mangled JVM
        // name, which the Java wire does not call.
        "UInt" | "ULong" | "UShort" | "UByte"
            if qualified == head || qualified.strip_prefix("kotlin.") == Some(head) =>
        {
            return Err(format!(
                "uses `{head}`, an unsigned type the Java wire cannot carry"
            ));
        }
        "Char" => return Err("uses `Char`, a UTF-16 code unit".into()),
        "CharArray" => return Err("uses `CharArray`, UTF-16 code units".into()),
        "Any" | "Any?" => return Err("takes or returns `Any`: values of any type".into()),
        "Set" | "MutableSet" | "HashSet" => {
            return Err(format!("uses `{head}`, an unordered collection"));
        }
        "Sequence" | "Iterator" => return Err(format!("uses `{head}`, a lazy sequence")),
        "Pair" | "Triple" => return Err(format!("uses `{head}`, no tuple in the dialect")),
        "Function0" | "Function1" | "Function2" | " suspend " => {
            return Err("takes or returns a function".into());
        }
        other if other.contains(" -> ") => return Err("takes or returns a function".into()),
        other => return Err(super::uses_class(other)),
    })
}

// ---- exports ---------------------------------------------------------------------------------

/// A Kotlin type as a Java type the generated wrappers can declare and reflection can read.
/// `None` when the type has no Java counterpart in the bridged subset.
fn kotlin_to_java(t: &str) -> Option<String> {
    kotlin_to_java_inner(t, false)
}

fn kotlin_to_java_param(t: &str) -> Option<String> {
    kotlin_to_java_inner(t, true)
}

fn kotlin_to_java_inner(t: &str, in_param: bool) -> Option<String> {
    let t = t.trim();
    let t = super::strip_outer_parens(t).unwrap_or(t).trim();
    let boxed = |s: String| match s.as_str() {
        "int" => "Integer".into(),
        "long" => "Long".into(),
        "short" => "Short".into(),
        "byte" => "Byte".into(),
        "float" => "Float".into(),
        "double" => "Double".into(),
        "boolean" => "Boolean".into(),
        "char" => "Character".into(),
        _ => s,
    };
    if t == "*" || strip_kw(t, "in").is_some() {
        return None;
    }
    if let Some(bound) = strip_kw(t, "out") {
        if !in_param || bound.is_empty() {
            return None;
        }
        return kotlin_to_java_inner(bound, true).map(|j| format!("? extends {}", boxed(j)));
    }
    if let Some(inner) = t.strip_suffix('?') {
        return kotlin_to_java_inner(inner, in_param).map(boxed);
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return kotlin_to_java_inner(inner, in_param).map(|i| format!("{}[]", boxed(i)));
    }
    let (head, args) = match t.find('<') {
        Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1])),
        _ => (t, Vec::new()),
    };
    let qualified = head.trim();
    let head = qualified.rsplit('.').next().unwrap_or(qualified).trim();
    if let Some(packages) = kotlin_type_packages(head)
        && !in_kotlin_type_package(qualified, packages)
    {
        return None;
    }
    let arg = |i: usize| -> Option<String> {
        args.get(i)
            .and_then(|a| kotlin_to_java_inner(a, in_param))
            .map(boxed)
    };
    Some(match head {
        "String" => "String".into(),
        "CharSequence" => "CharSequence".into(),
        "Int" => "int".into(),
        "Long" => "long".into(),
        "Short" => "short".into(),
        "Byte" => "byte".into(),
        "Float" => "float".into(),
        "Double" => "double".into(),
        "Boolean" => "boolean".into(),
        "Unit" | "Nothing" => "void".into(),
        "List" | "MutableList" | "Collection" | "Iterable" => format!("List<{}>", arg(0)?),
        "ArrayList" | "LinkedHashSet" => format!("{head}<{}>", arg(0)?),
        "HashMap" => format!("HashMap<{}, {}>", arg(0)?, arg(1)?),
        "Map" | "MutableMap" | "LinkedHashMap" => {
            format!("Map<{}, {}>", arg(0)?, arg(1)?)
        }
        "Array" => {
            // Java arrays are covariant (`String[]`, not `(? extends String)[]`).
            let raw = args.first()?;
            let elem = if in_param {
                strip_kw(raw.trim(), "out").unwrap_or(raw)
            } else {
                raw
            };
            format!("{}[]", boxed(kotlin_to_java_inner(elem, in_param)?))
        }
        "IntArray" => "int[]".into(),
        "LongArray" => "long[]".into(),
        "ShortArray" => "short[]".into(),
        "ByteArray" => "byte[]".into(),
        "FloatArray" => "float[]".into(),
        "DoubleArray" => "double[]".into(),
        "BooleanArray" => "boolean[]".into(),
        _ => return None,
    })
}

/// Packages that Kotlin or its JVM type mappings use for types carried as JSON values.
/// Refused types are deliberately absent so their more specific reasons remain unchanged.
fn kotlin_type_packages(head: &str) -> Option<&'static [&'static [&'static str]]> {
    const KOTLIN: &[&[&str]] = &[&["kotlin"]];
    const KOTLIN_OR_JAVA_LANG: &[&[&str]] = &[&["kotlin"], &["java", "lang"]];
    const COLLECTIONS: &[&[&str]] = &[&["kotlin", "collections"]];
    const COLLECTIONS_OR_JAVA_LANG: &[&[&str]] = &[&["kotlin", "collections"], &["java", "lang"]];
    const COLLECTIONS_OR_JAVA_UTIL: &[&[&str]] = &[&["kotlin", "collections"], &["java", "util"]];

    match head {
        "String" | "CharSequence" | "Long" | "Short" | "Byte" | "Float" | "Double" | "Boolean" => {
            Some(KOTLIN_OR_JAVA_LANG)
        }
        "Int" | "Unit" | "Nothing" | "Array" | "IntArray" | "LongArray" | "DoubleArray"
        | "BooleanArray" => Some(KOTLIN),
        "MutableList" | "MutableMap" => Some(COLLECTIONS),
        "Iterable" => Some(COLLECTIONS_OR_JAVA_LANG),
        "List" | "Collection" | "Map" | "ArrayList" | "LinkedHashSet" | "LinkedHashMap"
        | "HashMap" => Some(COLLECTIONS_OR_JAVA_UTIL),
        _ => None,
    }
}

/// Accept an unqualified name, or compare every package segment after trimming edge trivia.
/// A backticked segment (`` `kotlin` ``) names the same package as the plain identifier.
fn in_kotlin_type_package(qualified: &str, packages: &'static [&'static [&'static str]]) -> bool {
    qualified.rsplit_once('.').is_none_or(|(prefix, _)| {
        packages.iter().any(|package| {
            prefix
                .split('.')
                .map(package_segment)
                .eq(package.iter().copied())
        })
    })
}

/// One package segment without edge trivia or its Kotlin backtick escape.
fn package_segment(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('`')
        .and_then(|inner| inner.strip_suffix('`'))
        .unwrap_or(s)
}

fn package_name_in(root: Node<'_>, source: &str) -> Option<String> {
    let header = named_children(root)
        .into_iter()
        .find(|n| n.kind() == "package_header")?;
    named_children(header)
        .into_iter()
        .find(|n| n.kind() == "qualified_identifier")
        .map(|n| text(n, source).replace(' ', ""))
}

fn modifiers(node: Node<'_>, source: &str) -> String {
    const MODIFIER_KINDS: &[&str] = &[
        "modifiers",
        "annotation",
        "function_modifier",
        "member_modifier",
        "visibility_modifier",
        "class_modifier",
        "parameter_modifier",
    ];
    named_children(node)
        .into_iter()
        .filter(|c| MODIFIER_KINDS.contains(&c.kind()))
        .map(|m| text(m, source))
        .collect::<Vec<_>>()
        .join(" ")
}

fn modifier_words(mods: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    mods.split(move |c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c.is_whitespace() || c == '(' || c == ')' || depth > 0
    })
    .filter(|w| !w.is_empty())
}

/// The text of `node` with each comment node inside it replaced by a space, so
/// `kotlin/* note */.String` reads as `kotlin .String`. A line comment's node ends before its
/// line break, so the break stays and the comment cannot swallow the next line; string
/// contents are never comments in the tree, so they are kept as written.
fn without_comments(node: Node<'_>, source: &str) -> String {
    let mut comments = Vec::new();
    syntax::walk(node, |c| {
        if matches!(c.kind(), "line_comment" | "block_comment") {
            comments.push(c.byte_range());
        }
    });
    let mut out = String::new();
    let mut at = node.start_byte();
    for span in comments {
        if span.start < at {
            continue;
        }
        out.push_str(&source[at..span.start]);
        out.push(' ');
        at = span.end;
    }
    out.push_str(&source[at..node.end_byte()]);
    out
}

fn type_text(node: Node<'_>, source: &str) -> String {
    // Collapse whitespace runs while keeping spaces between words (`out T`, `in T`, `->`),
    // dropping spaces next to punctuation (`<`, `>`, `,`, `.`, `?`, `[`, `]`, `(`, `)`).
    let mut out = String::new();
    let mut pending_space = false;
    for ch in without_comments(node, source).chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            let prev = out.chars().last().unwrap_or(' ');
            if !matches!(prev, '<' | ',' | '.' | '(' | '[' | '?')
                && !matches!(ch, '<' | '>' | ',' | '.' | ')' | ']' | '?' | '[')
            {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Type nodes in the Kotlin grammar: a bare `type`, plus the named variants the grammar
/// wraps around it (`user_type`, `nullable_type`, ...). Parameters and return types carry no
/// `type` field, so they are found by kind.
fn is_type_node(kind: &str) -> bool {
    matches!(
        kind,
        "type"
            | "user_type"
            | "nullable_type"
            | "non_nullable_type"
            | "parenthesized_type"
            | "function_type"
    )
}

/// Only lambdas with one implicit argument bind it. In particular, run and
/// apply use receivers, and an explicit empty parameter list binds nothing.
fn implicit_argument(lambda: Node, source: &str) -> bool {
    let mut cursor = lambda.walk();
    if lambda
        .children(&mut cursor)
        .any(|c| matches!(c.kind(), "lambda_parameters" | "->"))
    {
        return false;
    }
    let Some(call) = std::iter::successors(lambda.parent(), |n| n.parent())
        .take_while(|n| {
            matches!(
                n.kind(),
                "annotated_lambda" | "value_argument" | "value_arguments" | "call_expression"
            )
        })
        .find(|n| n.kind() == "call_expression")
    else {
        return false;
    };
    let Some(callee) = named_children(call).into_iter().next() else {
        return false;
    };
    // The trailing lambda in repeat(n) { ... } attaches to a call_expression.
    // A local declaration or a non-standard import can change its arity.
    let target = if callee.kind() == "call_expression" {
        named_children(callee).into_iter().next().unwrap_or(callee)
    } else {
        callee
    };
    match text(target, source) {
        "kotlin.repeat" => return true,
        "repeat" => {
            return !std::iter::successors(lambda.parent(), |n| n.parent()).any(|scope| {
                named_children(scope)
                    .into_iter()
                    .any(|item| match item.kind() {
                        "function_declaration" | "property_declaration" => {
                            declared_name(item, source).as_deref() == Some("repeat")
                        }
                        "function_value_parameters" | "lambda_parameters" => named_children(item)
                            .into_iter()
                            .any(|p| declared_name(p, source).as_deref() == Some("repeat")),
                        "import" => {
                            let path = text(item, source).trim_end_matches(';').trim();
                            !path.ends_with(" kotlin.repeat")
                                && (path.ends_with(".repeat") || path.ends_with(" as repeat"))
                        }
                        _ => false,
                    })
            });
        }
        _ => {}
    }
    // A bare map or a method on an unknown receiver may take () -> T.
    // Infer the collection overload only for a known collection receiver.
    if callee.kind() != "navigation_expression" {
        return false;
    }
    let parts = named_children(callee);
    let [receiver, name] = parts.as_slice() else {
        return false;
    };
    let collection = match receiver.kind() {
        "call_expression" => named_children(*receiver).first().is_some_and(|factory| {
            let factory = text(*factory, source);
            matches!(
                factory
                    .strip_prefix("kotlin.collections.")
                    .unwrap_or(factory),
                "listOf"
                    | "mutableListOf"
                    | "setOf"
                    | "mutableSetOf"
                    | "arrayListOf"
                    | "emptyList"
                    | "emptySet"
                    | "arrayOf"
                    | "intArrayOf"
                    | "longArrayOf"
                    | "sequenceOf"
            )
        }),
        "identifier" => {
            let receiver = text(*receiver, source);
            std::iter::successors(lambda.parent(), |n| n.parent())
                .find(|n| n.kind() == "function_declaration")
                .and_then(|function| {
                    named_children(function)
                        .into_iter()
                        .find(|n| n.kind() == "function_value_parameters")
                })
                .is_some_and(|params| {
                    named_children(params).into_iter().any(|p| {
                        p.kind() == "parameter"
                            && declared_name(p, source).as_deref() == Some(receiver)
                            && named_children(p).into_iter().any(|ty| {
                                is_type_node(ty.kind())
                                    && matches!(
                                        text(ty, source).split('<').next().unwrap_or("").trim(),
                                        "List"
                                            | "MutableList"
                                            | "Set"
                                            | "MutableSet"
                                            | "Collection"
                                            | "Iterable"
                                            | "Array"
                                            | "Sequence"
                                            | "IntArray"
                                            | "LongArray"
                                    )
                            })
                    })
                })
        }
        _ => false,
    };
    collection
        && matches!(
            text(*name, source),
            "map"
                | "mapNotNull"
                | "flatMap"
                | "filter"
                | "filterNot"
                | "forEach"
                | "onEach"
                | "let"
                | "also"
                | "takeIf"
                | "takeUnless"
                | "first"
                | "firstOrNull"
                | "last"
                | "lastOrNull"
                | "find"
                | "count"
                | "any"
                | "all"
                | "none"
                | "groupBy"
                | "associateBy"
                | "associateWith"
                | "sortedBy"
                | "sumOf"
        )
}

/// Use lexical ranges, so a lambda parameter or block-local property hides a
/// file property only during that binding's lifetime.
fn local_bindings(root: Node, source: &str) -> Vec<(String, std::ops::Range<usize>)> {
    let mut bindings = Vec::new();
    syntax::walk(root, |node| {
        if node == root {
            return;
        }
        let Some(parent) = node.parent() else {
            return;
        };
        match node.kind() {
            "property_declaration" => {
                if let Some(name) = property_name(node, source) {
                    bindings.push((name, node.end_byte()..parent.end_byte()));
                }
            }
            "lambda_literal" if implicit_argument(node, source) => {
                bindings.push(("it".to_owned(), node.byte_range()));
            }
            "lambda_parameters" => {
                syntax::walk(node, |item| {
                    if item.kind() == "variable_declaration"
                        && let Some(name) = declared_name(item, source)
                    {
                        bindings.push((name, node.start_byte()..parent.end_byte()));
                    }
                });
            }
            "parameter" if parent.kind() == "function_value_parameters" => {
                if let Some(function) = parent.parent()
                    && let Some(name) = declared_name(node, source)
                {
                    bindings.push((name, function.byte_range()));
                }
            }
            _ => {}
        }
    });
    bindings
}

/// The mutable global state a Kotlin file declares: a top-level `var`, and a `var` inside an
/// `object` (a singleton) or a `companion object`. Both are one value the original owns and
/// changes, which a port cannot share with it (issue #745's remaining part).
///
/// A file-level `val` and an `object`'s `val` are not state: they cannot change after the file
/// initialises them.
struct MutableState {
    /// A top-level `var`, or an `object`'s `var` (with the object that owns it so a bare name only
    /// counts inside that object).
    vars: Vec<MutVar>,
}

struct MutVar {
    /// The name as written, and `Object.name` for the qualified form.
    name: String,
    qualified: String,
    /// The `object` that owns it, when it is not a top-level `var`.
    owner: Option<String>,
}

impl MutableState {
    fn of(root: Node<'_>, source: &str, package: Option<&str>) -> Self {
        let mut vars = Vec::new();
        for child in named_children(root) {
            match child.kind() {
                "property_declaration" if is_var(child, source) => {
                    if let Some(name) = declared_name(child, source) {
                        vars.push(MutVar {
                            qualified: name.clone(),
                            name,
                            owner: None,
                        });
                        if let Some(pkg) = package {
                            // Kotlin also resolves a top-level property by its fully qualified name.
                            vars.push(MutVar {
                                qualified: format!(
                                    "{pkg}.{}",
                                    vars.last().map(|v| v.name.clone()).unwrap_or_default()
                                ),
                                name: String::new(),
                                owner: None,
                            });
                        }
                    }
                }
                "object_declaration" | "class_declaration" => {
                    object_state(child, source, package, &mut vars);
                }
                _ => {}
            }
        }
        Self { vars }
    }

    fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }

    /// Why a function that reads or writes this state stays in the original, in the shared
    /// `reads app state (…)` form the other languages use.
    ///
    /// A parameter hides the file's value for the whole body; a local declaration hides it from its
    /// own line onwards. `owner` is the `object` the function is declared in, where the object's own
    /// `var`s are reachable by bare name.
    fn touched_by(&self, function: Node<'_>, source: &str, owner: Option<&str>) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let locals = local_bindings(function, source);
        let hides = |name: &str, at: usize| {
            locals
                .iter()
                .any(|(local, scope)| local == name && scope.contains(&at))
        };

        let mut hit = None;
        syntax::walk(function, |node| {
            if hit.is_some() {
                return;
            }
            match node.kind() {
                "navigation_expression" => {
                    let written: String = text(node, source).split_whitespace().collect();
                    let Some(receiver) = written.split_once('.').map(|(r, _)| r) else {
                        return;
                    };
                    // `this.token` inside `object Config` is that object's own variable.
                    if receiver == "this"
                        && let Some(field) = written.split_once('.').map(|(_, f)| f)
                        && let Some(var) = self.vars.iter().find(|v| {
                            v.name == field && v.owner.is_some() && v.owner.as_deref() == owner
                        })
                    {
                        hit = Some(super::reads_app_state(&format!("`{}`", var.qualified)));
                        return;
                    }
                    // `local.token` is not the object's variable when `local` is a parameter or a
                    // local declared above it.
                    if hides(receiver, node.start_byte()) {
                        return;
                    }
                    if let Some(var) = self.vars.iter().find(|v| v.qualified == written) {
                        hit = Some(super::reads_app_state(&format!("`{}`", var.qualified)));
                    }
                }
                "identifier" => {
                    // A declaration's own name is not a read of a same-named property.
                    if is_declaration_name(node) || is_call_name(node) {
                        return;
                    }
                    // A selector inside `x.name` is not a bare reference to `name`.
                    if node
                        .parent()
                        .is_some_and(|p| p.kind() == "navigation_expression")
                        && node
                            .parent()
                            .and_then(|p| named_children(p).into_iter().nth(1))
                            .is_some_and(|second| second == node)
                    {
                        return;
                    }
                    let name = text(node, source);
                    if hides(name, node.start_byte()) {
                        return;
                    }
                    if let Some(var) = self.vars.iter().find(|v| {
                        v.name == name && (v.owner.is_none() || v.owner.as_deref() == owner)
                    }) {
                        hit = Some(super::reads_app_state(&format!("`{}`", var.name)));
                    }
                }
                _ => {}
            }
        });
        hit
    }
}

/// The name a `property_declaration` declares: its `variable_declaration`'s first identifier.
fn property_name(property: Node<'_>, source: &str) -> Option<String> {
    for child in named_children(property) {
        if child.kind() != "variable_declaration" {
            continue;
        }
        return named_children(child)
            .into_iter()
            .find(|c| matches!(c.kind(), "identifier" | "simple_identifier"))
            .map(|n| text(n, source).to_string());
    }
    // With an annotation the grammar nests the declaration differently; the name is still the first
    // identifier that is not inside the annotation.
    let mut found = None;
    syntax::walk(property, |n| {
        if found.is_some() || n.kind() == "annotation" {
            return;
        }
        if matches!(n.kind(), "identifier" | "simple_identifier") {
            found = Some(text(n, source).to_string());
        }
    });
    found
}

/// Whether `node` is what a call calls: `count()` is a function, not a read of a `var count`.
fn is_call_name(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        matches!(parent.kind(), "call_expression")
            && named_children(parent)
                .first()
                .is_some_and(|callee| *callee == node)
    })
}

/// Whether `node` is the name a declaration gives its subject: `fun count()`, `var count`, or a
/// parameter. Reading such a name is not a read of a property that happens to share it.
fn is_declaration_name(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "function_declaration" | "parameter" => parent
            .child_by_field_name("name")
            .is_some_and(|name| name == node),
        // `variable_declaration` carries no `name` field: its first identifier is the name.
        "variable_declaration" => named_children(parent)
            .into_iter()
            .find(|c| matches!(c.kind(), "identifier" | "simple_identifier"))
            .is_some_and(|first| first == node),
        _ => false,
    }
}

fn object_state(container: Node<'_>, source: &str, package: Option<&str>, vars: &mut Vec<MutVar>) {
    let object = matches!(container.kind(), "object_declaration" | "companion_object")
        .then(|| object_path(container, source))
        .flatten();
    let class = (container.kind() == "companion_object")
        .then(|| container.parent().and_then(|b| b.parent()))
        .flatten()
        .and_then(|c| object_path(c, source));
    for member in named_children(container) {
        if member.kind() != "class_body" {
            continue;
        }
        for item in named_children(member) {
            match item.kind() {
                "property_declaration" if is_var(item, source) => {
                    let (Some(object), Some(field)) = (&object, declared_name(item, source)) else {
                        continue;
                    };
                    let mut paths = vec![object.clone()];
                    paths.extend(class.clone());
                    for path in paths {
                        vars.push(MutVar {
                            qualified: format!("{path}.{field}"),
                            name: field.clone(),
                            owner: Some(object.clone()),
                        });
                        if let Some(pkg) = package {
                            vars.push(MutVar {
                                qualified: format!("{pkg}.{path}.{field}"),
                                name: String::new(),
                                owner: Some(object.clone()),
                            });
                        }
                    }
                }
                "object_declaration" | "companion_object" | "class_declaration" => {
                    object_state(item, source, package, vars);
                }
                _ => {}
            }
        }
    }
}

fn object_path(node: Node<'_>, source: &str) -> Option<String> {
    let own = match (node.kind(), node.child_by_field_name("name")) {
        ("object_declaration" | "class_declaration", Some(name)) => text(name, source).to_string(),
        ("companion_object", Some(name)) => text(name, source).to_string(),
        ("companion_object", None) => "Companion".to_string(),
        _ => return None,
    };
    match node
        .parent()
        .filter(|p| p.kind() == "class_body")
        .and_then(|b| b.parent())
    {
        Some(outer) => Some(format!("{}.{own}", object_path(outer, source)?)),
        None => Some(own),
    }
}

/// The `object` a container declares its functions in, when it is one: `object Config { fun f() }`
/// reaches `Config`'s own `var`s by bare name.
fn owner_of(container: Node<'_>, source: &str) -> Option<String> {
    match container.kind() {
        "object_declaration" | "companion_object" => object_path(container, source),
        _ => None,
    }
}

/// Whether a `property_declaration` declares a `var`: the keyword comes after any modifiers and
/// annotations, so the whole line is checked, and a lone `val` is what says it cannot change.
fn is_var(property: Node<'_>, source: &str) -> bool {
    let line = text(property, source).lines().next().unwrap_or_default();
    let words: Vec<&str> = line
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    words.contains(&"var") && !words.contains(&"val")
}

/// The name a `property_declaration`, `variable_declaration` or `parameter` declares: its `name`
/// field when the grammar sets one, else the first identifier below it (`var topCount = 0` keeps
/// the name in a `variable_declaration`, not in a field).
fn declared_name(node: Node<'_>, source: &str) -> Option<String> {
    if let Some(name) = node.child_by_field_name("name") {
        return Some(text(name, source).to_string());
    }
    // `@JvmField var count = 0`: the first identifier of the line is inside the annotation, so the
    // name comes from the declaration itself. Modifiers and annotations carry no name.
    for child in named_children(node) {
        if matches!(child.kind(), "annotation" | "modifiers") {
            continue;
        }
        if let Some(name) = child.child_by_field_name("name") {
            return Some(text(name, source).to_string());
        }
        if matches!(child.kind(), "identifier" | "simple_identifier") {
            return Some(text(child, source).to_string());
        }
    }
    let mut found = None;
    syntax::walk(node, |n| {
        if found.is_some() || matches!(n.kind(), "annotation") {
            return;
        }
        if matches!(n.kind(), "identifier" | "simple_identifier") {
            found = Some(text(n, source).to_string());
        }
    });
    found
}

struct JvmOverloadsResolver {
    aliases: Vec<String>,
    allow_unqualified: bool,
}

impl JvmOverloadsResolver {
    fn from_root(root: Node<'_>, source: &str) -> Self {
        let mut aliases = Vec::new();
        let mut allow_unqualified = true;
        let mut explicit_kotlin_jvm = false;
        syntax::walk(root, |node| {
            if node.kind() != "import" || !node.is_named() {
                return;
            }
            let spec = text(node, source).trim_start_matches("import").trim();
            let (path, alias) = match spec.split_once(" as ") {
                Some((p, a)) => (p.trim(), Some(a.trim())),
                None => (spec, None),
            };
            if path == "kotlin.jvm.JvmOverloads" {
                if let Some(alias) = alias {
                    if !alias.is_empty() {
                        aliases.push(alias.to_string());
                    }
                } else {
                    explicit_kotlin_jvm = true;
                    allow_unqualified = true;
                }
            } else if alias.is_none() && path.ends_with(".JvmOverloads") && !explicit_kotlin_jvm {
                allow_unqualified = false;
            }
        });
        Self {
            aliases,
            allow_unqualified,
        }
    }

    fn matches(&self, mods: &str) -> bool {
        let mut depth = 0usize;
        mods.split(move |c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']') || depth > 0
        })
        .filter(|w| !w.is_empty())
        .any(|token| {
            let name = token.trim_start_matches('@');
            let name = name.split_once(':').map_or(name, |(_, n)| n);
            name == "kotlin.jvm.JvmOverloads"
                || (name == "JvmOverloads" && self.allow_unqualified)
                || self.aliases.iter().any(|a| a == name)
        })
    }
}

/// Class aliases name the class (`Random as R`). Imported members keep the
/// declaring class (`java.lang.System.getenv as env` becomes `System.getenv`).
fn platform_imports(root: Node, source: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for import in named_children(root) {
        if import.kind() != "import" || text(import, source).contains('*') {
            continue;
        }
        let children = named_children(import);
        let Some(path) = children.iter().find(|n| n.kind() == "qualified_identifier") else {
            continue;
        };
        let path: String = text(*path, source).split_whitespace().collect();
        if !super::effects::is_platform_jvm_path(&path) {
            continue;
        }
        let Some((owner, member)) = path.rsplit_once('.') else {
            continue;
        };
        let local = children
            .iter()
            .find(|n| n.kind() == "identifier")
            .map_or(member, |alias| text(*alias, source));
        let class = owner.rsplit('.').next().unwrap_or(owner);
        let resolved = if matches!(path.as_str(), "java.util.Arrays" | "java.util.Collections")
            || matches!(owner, "java.util.Arrays" | "java.util.Collections")
        {
            path.clone()
        } else if class.starts_with(char::is_uppercase) {
            format!("{class}.{member}")
        } else {
            member.to_owned()
        };
        if local != resolved {
            out.push((local.to_owned(), resolved));
        }
    }
    out
}

pub(super) fn platform_import_aliases(source: &str) -> Vec<(String, String)> {
    syntax::parse(&language(), source)
        .map_or_else(Vec::new, |tree| platform_imports(tree.root_node(), source))
}

/// Resolve aliases at their use site. The same binding check drives file
/// risks, per-export effects and the qualified dependency graph.
struct PlatformImports {
    names: HashMap<String, String>,
    shadows: Vec<(String, std::ops::Range<usize>)>,
}

impl PlatformImports {
    fn new(root: Node, source: &str) -> Self {
        let mut names: HashMap<_, _> = platform_imports(root, source).into_iter().collect();
        let mut helpers = super::effects::JdkHelpers::default();
        for node in named_children(root) {
            if node.kind() == "import" {
                let spec = text(node, source)
                    .trim_start_matches("import")
                    .trim()
                    .trim_end_matches(';');
                if !spec.contains(" as ") {
                    helpers.import(&spec.split_whitespace().collect::<String>());
                }
            } else if matches!(node.kind(), "class_declaration" | "object_declaration")
                && let Some(name) = declared_name(node, source)
            {
                helpers.import(&format!("local.{name}"));
            }
        }
        helpers.add_imports(&mut names);
        let shadows = if names.is_empty() {
            Vec::new()
        } else {
            local_bindings(root, source)
                .into_iter()
                .filter(|(name, _)| names.contains_key(name))
                .collect()
        };
        Self { names, shadows }
    }
    fn visible(&self, name: &str, at: usize) -> bool {
        !self
            .shadows
            .iter()
            .any(|(local, scope)| local == name && scope.contains(&at))
    }
    fn expand(&self, code: &str, start: usize) -> String {
        super::effects::expand_visible_aliases(code, &self.names, |name, offset| {
            self.visible(name, start + offset)
        })
    }
}

pub(super) fn expand_platform_imports(source: &str, code: &str) -> String {
    let Some(tree) = syntax::parse(&language(), source) else {
        return code.to_owned();
    };
    PlatformImports::new(tree.root_node(), source).expand(code, 0)
}

struct CollectCtx<'a> {
    imports: &'a PlatformImports,
    state: &'a MutableState,
    jvm_overloads: &'a JvmOverloadsResolver,
    aliases: &'a [super::TypeAlias],
    classifiers: &'a [(String, Option<usize>)],
    package: Option<&'a str>,
    /// Every property of the file: its name, its owning object or class (if any), and its
    /// declaration, getter included. A function that names one runs the getter or the
    /// initializer, so its effects are the function's.
    properties: &'a [Property<'a>],
}

fn enclosing_classifiers(function: Node<'_>) -> Vec<usize> {
    std::iter::successors(function.parent(), |node| node.parent())
        .filter(|node| {
            matches!(
                node.kind(),
                "class_declaration" | "object_declaration" | "companion_object"
            )
        })
        .map(|node| node.id())
        .collect()
}

fn visible_aliases(function: Node<'_>, ctx: &CollectCtx<'_>) -> Vec<super::TypeAlias> {
    let enclosing = enclosing_classifiers(function);
    ctx.aliases
        .iter()
        .filter(|alias| {
            !ctx.classifiers.iter().any(|(name, owner)| {
                name == &alias.name && owner.is_none_or(|owner| enclosing.contains(&owner))
            })
        })
        .cloned()
        .collect()
}

fn leading_qualifier<'a>(
    ty: &str,
    names: &[(usize, usize, &'a str)],
    name_index: usize,
    package: Option<&str>,
) -> Option<&'a str> {
    let mut leading_index = name_index;
    while leading_index > 0 && ty[names[leading_index - 1].1..names[leading_index].0].trim() == "."
    {
        leading_index -= 1;
    }
    if leading_index == name_index {
        return None;
    }
    let mut qualifier_index = leading_index;
    if let Some(package) = package {
        let package_len = package.split('.').count();
        let matches_package = package.split('.').enumerate().all(|(offset, segment)| {
            names
                .get(leading_index + offset)
                .is_some_and(|(_, _, name)| *name == segment)
        });
        let after_package = leading_index + package_len;
        if matches_package && after_package <= name_index {
            qualifier_index = after_package;
        }
    }
    Some(names[qualifier_index].2)
}

fn shadowing_classifier(function: Node<'_>, ty: &str, ctx: &CollectCtx<'_>) -> Option<String> {
    let enclosing = enclosing_classifiers(function);
    let mut names = Vec::new();
    let mut start = None;
    for (offset, ch) in ty.char_indices().chain(std::iter::once((ty.len(), ' '))) {
        if ch.is_alphanumeric() || ch == '_' {
            start.get_or_insert(offset);
        } else if let Some(start) = start.take() {
            names.push((start, offset, &ty[start..offset]));
        }
    }
    names
        .iter()
        .enumerate()
        .rev()
        .find_map(|(name_index, &(start, end, written))| {
            let before = ty[..start].chars().rev().find(|ch| !ch.is_whitespace());
            let after = ty[end..].chars().find(|ch| !ch.is_whitespace());
            let qualified_project_type = before == Some('.')
                && leading_qualifier(ty, &names, name_index, ctx.package).is_some_and(
                    |qualifier| {
                        ctx.classifiers.iter().any(|(name, owner)| {
                            name == qualifier
                                && owner.is_none_or(|owner| enclosing.contains(&owner))
                        })
                    },
                );
            if qualified_project_type {
                return Some(written.to_string());
            }
            if (before == Some('.') || after == Some('.')) && !qualified_project_type {
                return None;
            }
            ctx.classifiers
                .iter()
                .find(|(name, owner)| {
                    name == written && owner.is_none_or(|owner| enclosing.contains(&owner))
                })
                .map(|(name, _)| name.clone())
        })
}

fn alias_target_shadowing_classifier(
    resolved: &super::ResolvedAlias,
    ctx: &CollectCtx<'_>,
) -> Option<String> {
    resolved.expansions.iter().find_map(|(_, target)| {
        let mut names = Vec::new();
        let mut start = None;
        for (offset, ch) in target
            .char_indices()
            .chain(std::iter::once((target.len(), ' ')))
        {
            if ch.is_alphanumeric() || ch == '_' {
                start.get_or_insert(offset);
            } else if let Some(start) = start.take() {
                names.push((start, offset, &target[start..offset]));
            }
        }
        names
            .iter()
            .enumerate()
            .rev()
            .find_map(|(name_index, &(start, end, written))| {
                let before = target[..start].chars().rev().find(|ch| !ch.is_whitespace());
                let after = target[end..].chars().find(|ch| !ch.is_whitespace());
                let qualified_project_type = before == Some('.')
                    && leading_qualifier(target, &names, name_index, ctx.package).is_some_and(
                        |qualifier| {
                            ctx.classifiers
                                .iter()
                                .any(|(name, owner)| name == qualifier && owner.is_none())
                        },
                    );
                if qualified_project_type {
                    return Some(written.to_string());
                }
                if before == Some('.') || after == Some('.') {
                    return None;
                }
                ctx.classifiers
                    .iter()
                    .find(|(name, owner)| name == written && owner.is_none())
                    .map(|(name, _)| name.clone())
            })
    })
}

// A class in a later parameter or the return type also keeps callers in Kotlin.
// A wire-only reason (for instance UInt) must not hide that state dependency.
fn type_blocker(blocker: &mut Option<String>, reason: String) {
    if blocker.is_none()
        || (super::holds_state(&reason) && !blocker.as_deref().is_some_and(super::holds_state))
    {
        *blocker = Some(reason);
    }
}

struct Property<'tree> {
    name: String,
    owner: Option<String>,
    companion_of: Option<String>,
    declaration: Node<'tree>,
}

/// Follow reads of properties through initializers and getters. Keep the syntax
/// nodes, so a reached call enters the same dependency graph as a direct call.
fn property_reads<'a, 'tree>(
    body: Node<'tree>,
    source: &str,
    properties: &'a [Property<'tree>],
    package: Option<&str>,
    params: &[&str],
    owner: Option<&str>,
) -> Vec<&'a Property<'tree>> {
    if properties.is_empty() {
        return Vec::new();
    }
    let mut reached: Vec<&Property<'_>> = Vec::new();
    let mut pending = vec![(body, owner)];
    while let Some((node, scope)) = pending.pop() {
        let locals = local_bindings(node, source);
        syntax::walk(node, |n| {
            if n.kind() != "identifier" || is_declaration_name(n) || is_call_name(n) {
                return;
            }
            let name = text(n, source);
            let receiver = n
                .parent()
                .filter(|p| p.kind() == "navigation_expression")
                .and_then(|p| text(p, source).rsplit_once('.'))
                .filter(|(_, member)| member.trim() == name)
                .map(|(owner, _)| owner.trim());
            let bare = receiver.unwrap_or(name).split('.').next().unwrap_or(name);
            if (node == body && params.contains(&bare))
                || locals
                    .iter()
                    .any(|(local, range)| local == bare && range.contains(&n.start_byte()))
            {
                return;
            }
            // A package-qualified top-level property has no owner. An unrelated
            // receiver never falls back to that property. The class name also
            // addresses members of its companion, including named companions.
            let wanted = match receiver {
                None | Some("this") => scope,
                Some(r) if Some(r) == package => None,
                Some(r) => Some(
                    package
                        .and_then(|pkg| r.strip_prefix(pkg))
                        .and_then(|rest| rest.strip_prefix('.'))
                        .unwrap_or(r),
                ),
            };
            let property = properties
                .iter()
                .find(|p| p.name == name && p.owner.as_deref() == wanted)
                .or_else(|| {
                    wanted.and_then(|class| {
                        properties
                            .iter()
                            .find(|p| p.name == name && p.companion_of.as_deref() == Some(class))
                    })
                })
                .or_else(|| {
                    if receiver.is_none() {
                        properties
                            .iter()
                            .find(|p| p.name == name && p.owner.is_none())
                    } else {
                        None
                    }
                });
            if let Some(p) = property
                && !reached.iter().any(|prev| prev.declaration == p.declaration)
            {
                reached.push(p);
                pending.push((p.declaration, p.owner.as_deref()));
            }
        });
    }
    reached
}

fn collect_properties<'tree>(
    node: Node<'tree>,
    owner: Option<&str>,
    source: &str,
    out: &mut Vec<Property<'tree>>,
) {
    for child in named_children(node) {
        match child.kind() {
            "property_declaration" => {
                if let Some(name) = property_name(child, source) {
                    let companion_of = node
                        .parent()
                        .filter(|p| p.kind() == "companion_object")
                        .and_then(|_| owner?.rsplit_once('.'))
                        .map(|(class, _)| class.to_owned());
                    out.push(Property {
                        name,
                        companion_of,
                        owner: owner.map(str::to_string),
                        declaration: child,
                    });
                }
            }
            "object_declaration" | "class_declaration" | "companion_object" => {
                let name = object_path(child, source);
                for body in named_children(child) {
                    if body.kind() == "class_body" {
                        collect_properties(body, name.as_deref(), source, out);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect(
    container: Node<'_>,
    source: &str,
    owner: &str,
    path: &str,
    default_static: bool,
    ctx: &CollectCtx<'_>,
    out: &mut Vec<ExportedFn>,
) {
    let children = named_children(container);
    // `class_member_declaration` is a hidden supertype in this grammar, so the concrete
    // declarations appear directly under `class_body`.
    let members: Vec<Node> = children
        .iter()
        .flat_map(|n| {
            if n.kind() == "class_body" {
                named_children(*n)
                    .into_iter()
                    .filter(|m| m.kind() == "function_declaration")
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            }
        })
        .collect();
    // A top-level `function_declaration` is its own container; an `object` or `class_body`
    // holds its functions as members.
    let candidates: Vec<Node> = if container.kind() == "function_declaration" {
        vec![container]
    } else {
        members
            .into_iter()
            .filter(|n| n.kind() == "function_declaration")
            .collect()
    };
    for function in candidates {
        let aliases = visible_aliases(function, ctx);
        let mods = modifiers(function, source);
        let has = |word: &str| modifier_words(&mods).any(|w| w == word);
        if has("private") || has("protected") || has("internal") {
            continue;
        }
        if !default_static && !has("@JvmStatic") {
            continue;
        }
        let Some(name_node) = function.child_by_field_name("name") else {
            continue;
        };
        let name = text(name_node, source).to_string();
        let mut blocker = None;
        // `fun Foo.bar()` needs a dispatched receiver; the JVM owner would not be the file class.
        if source
            .get(function.start_byte()..name_node.start_byte())
            .unwrap_or_default()
            .trim_end()
            .ends_with('.')
        {
            blocker.get_or_insert_with(|| "extension functions need a receiver".into());
        }
        if mods.split_whitespace().any(|w| w == "suspend") {
            blocker = Some("suspend functions keep their continuation in Kotlin".into());
        }
        if mods.split_whitespace().any(|w| w == "inline") {
            blocker.get_or_insert_with(|| "inline functions are not callable over JNI".into());
        }
        if mods.contains("JvmName") {
            blocker.get_or_insert_with(|| "renames the JVM method with `@JvmName`".into());
        }
        if ctx.jvm_overloads.matches(&mods) {
            blocker.get_or_insert_with(|| {
                "generates overloaded JVM methods with `@JvmOverloads`".into()
            });
        }
        if named_children(function)
            .iter()
            .any(|n| n.kind() == "type_parameters")
        {
            blocker.get_or_insert_with(|| "generic: erased types cannot be recovered".into());
        }
        let mut params = Vec::new();
        let mut signature = Vec::new();
        for child in named_children(function) {
            if child.kind() != "function_value_parameters" {
                continue;
            }
            for p in named_children(child) {
                if p.kind() != "parameter" {
                    continue;
                }
                let pchildren = named_children(p);
                let pname = pchildren
                    .iter()
                    .find(|n| n.kind() == "identifier")
                    .map_or(String::new(), |n| text(*n, source).to_string());
                let pmods = p
                    .prev_named_sibling()
                    .filter(|n| n.kind() == "parameter_modifiers")
                    .map_or("", |n| text(n, source));
                if pmods.contains("vararg") || pmods.contains("noinline") {
                    blocker.get_or_insert_with(|| "is variadic or takes an inline function".into());
                }
                let ptype = pchildren
                    .iter()
                    .find(|n| is_type_node(n.kind()))
                    .map_or_else(|| "Any".to_string(), |n| type_text(*n, source));
                if let Some(class) = shadowing_classifier(function, &ptype, ctx) {
                    type_blocker(&mut blocker, super::uses_class(&class));
                }
                let resolved = super::resolve_type_aliases_at_use(&ptype, &aliases, ctx.aliases);
                if let Ok(resolved) = &resolved
                    && let Some(class) = alias_target_shadowing_classifier(resolved, ctx)
                {
                    type_blocker(&mut blocker, super::uses_class(&class));
                }
                let resolved_type = match &resolved {
                    Ok(resolved) => resolved.text.as_str(),
                    Err(reason) => {
                        blocker.get_or_insert_with(|| reason.clone());
                        ptype.as_str()
                    }
                };
                let ts_type = kotlin_to_ts_param(resolved_type).unwrap_or_else(|reason| {
                    if let Ok(r) = &resolved {
                        let reason = super::alias_mapping_reason(r, reason, |target| {
                            kotlin_to_ts_param(target).err()
                        });
                        type_blocker(&mut blocker, reason);
                    }
                    "unknown".into()
                });
                let java_type = kotlin_to_java_param(resolved_type).unwrap_or_else(|| {
                    blocker.get_or_insert_with(|| {
                        let reason =
                            format!("`{resolved_type}` has no Java counterpart for the wrapper");
                        resolved.as_ref().map_or(reason.clone(), |r| {
                            super::alias_mapping_reason(r, reason, |target| {
                                kotlin_to_java_param(target).is_none().then(|| {
                                    format!("`{target}` has no Java counterpart for the wrapper")
                                })
                            })
                        })
                    });
                    "Object".into()
                });
                signature.push(format!("{ptype} {pname}"));
                params.push(Param {
                    name: pname,
                    ts_type,
                    native_type: Some(java_type),
                    ..Default::default()
                });
            }
        }
        let explicit_ret = named_children(function)
            .iter()
            .find(|n| n.start_byte() > name_node.end_byte() && is_type_node(n.kind()))
            .map(|n| type_text(*n, source));
        let ret = explicit_ret.clone().unwrap_or_else(|| {
            let is_expr_body = named_children(function)
                .iter()
                .find(|n| n.kind() == "function_body")
                .is_some_and(|body| text(*body, source).trim_start().starts_with('='));
            if is_expr_body {
                blocker.get_or_insert_with(|| "expression body has no explicit return type".into());
            }
            "Unit".to_string()
        });
        let resolved = if explicit_ret.is_some() {
            if let Some(class) = shadowing_classifier(function, &ret, ctx) {
                type_blocker(&mut blocker, super::uses_class(&class));
            }
            super::resolve_type_aliases_at_use(&ret, &aliases, ctx.aliases)
        } else {
            Ok(super::ResolvedAlias {
                text: ret.clone(),
                expansions: Vec::new(),
            })
        };
        if let Ok(resolved) = &resolved
            && let Some(class) = alias_target_shadowing_classifier(resolved, ctx)
        {
            type_blocker(&mut blocker, super::uses_class(&class));
        }
        let resolved_type = match &resolved {
            Ok(resolved) => resolved.text.as_str(),
            Err(reason) => {
                blocker.get_or_insert_with(|| reason.clone());
                ret.as_str()
            }
        };
        let returns = kotlin_to_ts(resolved_type).unwrap_or_else(|reason| {
            if let Ok(r) = &resolved {
                let reason =
                    super::alias_mapping_reason(r, reason, |target| kotlin_to_ts(target).err());
                type_blocker(&mut blocker, reason);
            }
            "unknown".into()
        });
        let native_return = kotlin_to_java(resolved_type).unwrap_or_else(|| {
            blocker.get_or_insert_with(|| {
                let reason = format!("`{resolved_type}` has no Java counterpart for the wrapper");
                resolved.as_ref().map_or(reason.clone(), |r| {
                    super::alias_mapping_reason(r, reason, |target| {
                        kotlin_to_java(target)
                            .is_none()
                            .then(|| format!("`{target}` has no Java counterpart for the wrapper"))
                    })
                })
            });
            "Object".into()
        });
        if out.iter().any(|f: &ExportedFn| f.name == name) {
            blocker = Some(super::OVERLOADED.into());
        }
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        let body = named_children(function)
            .into_iter()
            .find(|n| n.kind() == "function_body")
            .unwrap_or(function);
        let scope = owner_of(container, source);
        let properties = property_reads(
            body,
            source,
            ctx.properties,
            ctx.package,
            &names,
            scope.as_deref(),
        );
        let mut dependencies = calls(function, source, ctx.imports);
        let mut code = ctx
            .imports
            .expand(text(function, source), function.start_byte());
        // A getter has its own scope. A mutation of a getter local must never
        // be reported as a write to a same-named argument of its caller.
        let (mutates, mut prints) =
            crate::ts::exports::observed_effects(super::Lang::Kotlin, &params, &code);
        for p in &properties {
            let declaration = p.declaration;
            code.push('\n');
            code.push_str(
                &ctx.imports
                    .expand(text(declaration, source), declaration.start_byte()),
            );
            // Getter output happens on access. A property initializer runs at load.
            for getter in named_children(declaration)
                .into_iter()
                .filter(|n| n.kind() == "getter")
            {
                let body = ctx
                    .imports
                    .expand(text(getter, source), getter.start_byte());
                prints |= super::effects::observed(super::Lang::Kotlin, &[], &body).prints;
            }
            for call in calls(declaration, source, ctx.imports) {
                if !dependencies.contains(&call) {
                    dependencies.push(call);
                }
            }
        }
        let calls = dependencies;
        // A port would read the machine it runs on, as in Java (issue #1409).
        // Prefer state-holding reasons over annotation/signature blockers (except OVERLOADED) so
        // callers inherit app-state blockers via `state_through_calls`.
        let state_blocker = super::reads_clock(&calls)
            .or_else(|| super::reads_default_locale(&calls))
            .or_else(|| super::reads_singleton(&calls))
            .or_else(|| ctx.state.touched_by(function, source, scope.as_deref()))
            .or_else(|| {
                properties.iter().find_map(|p| {
                    ctx.state
                        .touched_by(p.declaration, source, p.owner.as_deref())
                })
            });
        if let Some(reason) = state_blocker
            && blocker
                .as_deref()
                .is_none_or(|b| !super::holds_state(b) && b != super::OVERLOADED)
        {
            blocker = Some(reason);
        }
        if blocker
            .as_deref()
            .is_none_or(|b| b != super::OVERLOADED && !super::holds_state(b))
            && let Some(reason) =
                super::effects::function_reason(super::Lang::Kotlin, &names, &code)
            && (blocker.is_none() || super::holds_state(&reason))
        {
            blocker = Some(reason);
        }
        out.push(ExportedFn {
            mutates,
            prints,
            name,
            file: path.to_string(),
            line: syntax::line(function),
            params,
            returns,
            native_return: Some(native_return),
            prototype: Some(format!(
                "{owner}.{}({})",
                text(name_node, source),
                signature.join(", ")
            )),
            blocker,
            calls,
            ..Default::default()
        });
    }
}

/// The functions a declaration's body calls: `name`, or `Owner.name` through an object or class
/// (`Config.instance()`). A call on the result of another call names no export and is left out.
fn calls(function: Node, source: &str, imports: &PlatformImports) -> Vec<String> {
    let mut out = Vec::new();
    syntax::walk(function, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(callee) = named_children(node).into_iter().next() else {
            return;
        };
        let mut call: String = text(callee, source).split_whitespace().collect();
        let root = call.split('.').next().unwrap_or("");
        if let Some(resolved) = imports.names.get(root)
            && imports.visible(root, callee.start_byte())
        {
            call.replace_range(..root.len(), resolved);
        }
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

/// `@file:JvmName("Utils")`, which renames the class a file's top-level functions live on.
fn file_jvm_name(root: Node<'_>, source: &str) -> Option<String> {
    named_children(root)
        .into_iter()
        .filter(|n| n.kind() == "file_annotation")
        .map(|n| text(n, source))
        .find_map(|t| {
            let rest = &t[t.find("JvmName")?..];
            let start = rest.find('"')? + 1;
            let end = start + rest[start..].find('"')?;
            Some(rest[start..end].to_string())
        })
}

/// Whether `name` can be a Java class name, so a wrapper can declare it.
fn is_java_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// JVM-visible functions of a Kotlin file, with Java-shaped prototypes so the Java JNI
/// codegen can be reused unchanged.
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    if !path.ends_with(".kt") {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    let root = tree.root_node();
    let mut classifiers = Vec::new();
    syntax::walk(root, |node| {
        if node.kind() == "import" && node.is_named() {
            let spec = text(node, source)
                .trim_start_matches("import")
                .trim()
                .trim_end_matches(';');
            let (path, alias) = spec.split_once(" as ").unwrap_or((spec, ""));
            let name = if alias.is_empty() {
                path.rsplit('.').next().unwrap_or(path)
            } else {
                alias.trim()
            };
            if matches!(name, "UInt" | "ULong" | "UShort" | "UByte")
                && path.strip_prefix("kotlin.") != Some(name)
            {
                classifiers.push((name.to_owned(), None));
            }
        }
        if matches!(node.kind(), "class_declaration" | "object_declaration")
            && let Some(name) = node.child_by_field_name("name")
        {
            let mut owner = None;
            let mut local = false;
            for parent in std::iter::successors(node.parent(), |parent| parent.parent()) {
                if parent.kind() == "function_declaration" {
                    local = true;
                    break;
                }
                if matches!(
                    parent.kind(),
                    "class_declaration" | "object_declaration" | "companion_object"
                ) {
                    owner = Some(parent.id());
                    break;
                }
            }
            if !local {
                classifiers.push((text(name, source).to_string(), owner));
            }
        }
    });
    let aliases: Vec<super::TypeAlias> = named_children(root)
        .into_iter()
        .filter(|node| node.kind() == "type_alias")
        .filter_map(|node| {
            let name = node.child_by_field_name("type")?;
            let target = named_children(node).into_iter().rev().find(|child| {
                child.id() != name.id() && !matches!(child.kind(), "modifiers" | "type_parameters")
            })?;
            let name = text(name, source).to_string();
            Some(super::TypeAlias {
                name,
                target: type_text(target, source),
                generic: named_children(node)
                    .iter()
                    .any(|child| child.kind() == "type_parameters"),
            })
        })
        .collect();
    let package = package_name_in(root, source);
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let stem = file_name.strip_suffix(".kt").unwrap_or(file_name);
    let top_class = file_jvm_name(root, source).unwrap_or_else(|| {
        // Kotlin capitalizes the file's first letter for the default JVM facade:
        // `app.kt` in package `p` becomes `p.AppKt`, not `p.appKt`.
        let mut chars = stem.chars();
        let head = chars
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
            .unwrap_or_default();
        format!("{head}{}Kt", chars.as_str())
    });
    let owner = |class: &str| match &package {
        Some(p) => format!("{p}.{class}"),
        None => class.to_string(),
    };
    let mut properties = Vec::new();
    collect_properties(root, None, source, &mut properties);
    let mut out = Vec::new();
    let package = package_name_in(root, source);
    let state = MutableState::of(root, source, package.as_deref());
    let jvm_overloads = JvmOverloadsResolver::from_root(root, source);
    let imports = PlatformImports::new(root, source);
    let ctx = CollectCtx {
        imports: &imports,
        state: &state,
        jvm_overloads: &jvm_overloads,
        aliases: &aliases,
        classifiers: &classifiers,
        package: package.as_deref(),
        properties: &properties,
    };
    for child in named_children(root) {
        match child.kind() {
            "function_declaration" => {
                // Top-level function: JVM owner is `<File>Kt`, or `@file:JvmName`.
                collect(
                    child,
                    source,
                    &owner(&top_class),
                    path,
                    true,
                    &ctx,
                    &mut out,
                );
            }
            "object_declaration" => {
                let Some(name) = child.child_by_field_name("name") else {
                    continue;
                };
                collect(
                    child,
                    source,
                    &owner(text(name, source)),
                    path,
                    false,
                    &ctx,
                    &mut out,
                );
            }
            "class_declaration" => {
                let Some(name) = child.child_by_field_name("name") else {
                    continue;
                };
                let class_owner = owner(text(name, source));
                for member in named_children(child) {
                    if member.kind() == "class_body" {
                        for decl in named_children(member) {
                            if decl.kind() == "object_declaration" {
                                // A nested object has its own JVM class; only a companion
                                // object's statics live on the enclosing class.
                                if let Some(nested) = decl.child_by_field_name("name") {
                                    collect(
                                        decl,
                                        source,
                                        &owner(&format!(
                                            "{}${}",
                                            text(name, source),
                                            text(nested, source)
                                        )),
                                        path,
                                        false,
                                        &ctx,
                                        &mut out,
                                    );
                                }
                            } else if decl.kind() == "companion_object" {
                                collect(decl, source, &class_owner, path, false, &ctx, &mut out);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // The reflection driver keys methods by name alone: an overload would pick an arbitrary
    // signature. Block every export sharing a name, not just the later declaration.
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for f in &out {
        *counts.entry(f.name.clone()).or_default() += 1;
    }
    for f in &mut out {
        if counts.get(&f.name).copied().unwrap_or(0) > 1 {
            f.blocker = Some(super::OVERLOADED.into());
        }
    }
    for f in &mut out {
        let (class, _) = receiver(f);
        let simple = class.rsplit('.').next().unwrap_or(&class);
        if !is_java_identifier(simple) {
            f.blocker.get_or_insert_with(|| {
                format!("JVM class `{class}` is not a valid Java name; add `@file:JvmName`")
            });
        }
    }
    out
}

/// The declaring JVM class and method name of an export, e.g. `("com.x.TextKt", "slugify")`.
pub fn receiver(f: &ExportedFn) -> (String, String) {
    crate::lang::java::receiver(f)
}

#[cfg(test)]
mod tests {
    #[test]
    fn implicit_map_parameter_is_a_callback() {
        assert!(
            scan("fun increment(xs: List<Int>) = xs.map { it + 1 }")
                .risks
                .contains_key(&Risk::Callbacks)
        );
    }

    use super::*;

    #[test]
    fn helper_aliases_and_receivers_can_share_jdk_class_names() {
        for owner in ["Arrays", "Collections"] {
            let src = format!(
                "import java.util.*\nfun reset({owner}: MutableList<Int>) {{ {owner}.clear() }}"
            );
            assert_eq!(exports("M.kt", &src)[0].mutates, [owner]);
        }
        let src = "import java.util.Collections as Arrays\nfun run(xs: MutableList<Int>) { Arrays.reverse(xs) }";
        assert_eq!(exports("M.kt", src)[0].mutates, ["xs"]);
    }

    #[test]
    fn collection_calls_that_change_a_parameter_mutate_it() {
        for (param, call) in [
            ("MutableMap<String, Int>", "xs.getOrPut(\"a\") { 1 }"),
            ("MutableMap<String, Int>", "xs.merge(\"a\", 1, Int::plus)"),
            ("MutableMap<String, Int>", "xs += \"a\" to 1"),
            ("MutableList<Int>", "xs += 1"),
            ("MutableList<Int>", "xs -= 1"),
            ("MutableList<Int>", "xs.plusAssign(1)"),
            ("MutableList<Int>", "xs.minusAssign(1)"),
            ("MutableList<Int>", "xs.replaceAll { it + 1 }"),
            ("MutableList<Int>", "xs.removeAll { it > 1 }"),
            ("MutableList<Int>", "xs.removeAll\n{ it > 1 }"),
            ("MutableList<Int>", "val xsCopy = xs; xs += 1"),
            ("MutableList<Int>", "xs.sortBy { it }"),
            ("MutableList<Int>", "xs.sortDescending()"),
            ("MutableList<Int>", "xs.sortByDescending { it }"),
            ("MutableList<Int>", "xs.removeFirstOrNull()"),
            ("MutableList<Int>", "xs.removeLastOrNull()"),
        ] {
            let src = format!("fun run(xs: {param}): Int {{ {call}; return xs.size }}");
            assert_eq!(exports("M.kt", &src)[0].mutates, ["xs"], "{src}");
        }
        for call in [
            "var n = 0; n += xs.size",
            "xs + 1",
            "xs.sortedDescending()",
            "xs.filter { it > 1 }",
            "var xs = xs; xs += 1",
            "val xs = xs.toMutableList(); xs += 1",
        ] {
            let src = format!("fun run(xs: List<Int>): Int {{ {call}; return xs.size }}");
            assert!(exports("M.kt", &src)[0].mutates.is_empty(), "{src}");
        }
    }

    #[test]
    fn array_helpers_respect_imports_aliases_and_local_bindings() {
        for (imports, call, expected) in [
            ("import java.util.Arrays", "Arrays.parallelSort(xs!!)", true),
            (
                "import java.util.Arrays as Collections",
                "Collections.parallelSort(xs)",
                true,
            ),
            (
                "import java.util.Arrays as Collections",
                "val Collections = Other(); Collections.parallelSort(xs)",
                false,
            ),
            ("import java.util.*", "Arrays.parallelSort(xs)", true),
            (
                "import java.util.Arrays as Tools",
                "Tools.parallelSort(xs)",
                true,
            ),
            (
                "import java.util.Arrays.parallelSort as order",
                "order(xs)",
                true,
            ),
            ("import acme.Arrays", "Arrays.parallelSort(xs)", false),
            (
                "import acme.Arrays",
                "java.util.Arrays.parallelSort(xs)",
                true,
            ),
            (
                "object Arrays { fun parallelSort(xs: IntArray) {} }",
                "Arrays.parallelSort(xs)",
                false,
            ),
            (
                "import java.util.Arrays",
                "val Arrays = Other(); Arrays.parallelSort(xs)",
                false,
            ),
        ] {
            let src = format!("{imports}\nfun run(xs: IntArray): Int {{ {call}; return xs[0] }}");
            let methods = exports("M.kt", &src);
            let method = methods.iter().find(|m| m.name == "run").unwrap();
            assert_eq!(!method.mutates.is_empty(), expected, "{src}");
        }
    }

    #[test]
    fn same_file_typealiases_resolve_or_name_the_alias() {
        let source = "typealias Row = List<Int>\n\
                      typealias Rows = List<Row>\n\
                      typealias Maybe = Int?\n\
                      typealias Bad = Set<Int>\n\
                      typealias A = B\n\
                      typealias B = A\n\
                      typealias Fn = (Int) -> Int\n\
                      typealias M<K> = Map<K, Int>\n\
                      typealias Done = Unit\n\n\
                      fun rowSum(row: Row): Int = row.sum()\n\
                      fun nested(rows: Rows, optional: Row?): Int = 0\n\
                      fun nullable(value: Maybe?): Maybe? = value\n\
                      fun refused(value: Bad): Int = 0\n\
                      fun cyclic(value: A): Int = 0\n\
                      fun cyclicResult(): A = error(\"cycle\")\n\
                      fun callback(value: Fn?): Int = 0\n\
                      fun generic(value: M<String>): Int = 0\n\
                      fun finish(): Done {}\n";
        let out = exports("src/Rows.kt", source);
        let find = |name: &str| out.iter().find(|f| f.name == name).unwrap();
        assert_eq!(find("rowSum").params[0].ts_type, "int[]");
        assert_eq!(
            find("rowSum").params[0].native_type.as_deref(),
            Some("List<Integer>")
        );
        assert_eq!(find("nested").params[0].ts_type, "int[][]");
        assert_eq!(find("nested").params[1].ts_type, "int[] | undefined");
        assert_eq!(
            find("nullable").params[0].native_type.as_deref(),
            Some("Integer")
        );
        assert_eq!(find("nullable").native_return.as_deref(), Some("Integer"));
        for name in ["rowSum", "nested", "nullable"] {
            assert_eq!(find(name).blocker, None, "{name}: {out:?}");
        }
        assert_eq!(find("finish").returns, "void");
        assert_eq!(find("finish").native_return.as_deref(), Some("void"));
        assert_eq!(find("finish").blocker, None, "{out:?}");
        assert_eq!(
            find("refused").blocker.as_deref(),
            Some("type alias `Bad` resolves to `Set<Int>`: uses `Set`, an unordered collection")
        );
        for name in ["cyclic", "cyclicResult"] {
            assert_eq!(
                find(name).blocker.as_deref(),
                Some("type alias cycle: A -> B -> A"),
                "{name}"
            );
        }
        assert_eq!(
            find("callback").blocker.as_deref(),
            Some("type alias `Fn` resolves to `(Int) -> Int`: takes or returns a function type")
        );
        assert_eq!(
            find("generic").blocker.as_deref(),
            Some("generic type alias `M` is not supported")
        );
    }

    #[test]
    fn a_nested_classifier_shadows_a_top_level_typealias() {
        let source = "typealias Row = List<Int>\n\n\
                      object Box {\n\
                          class Row\n\
                          @JvmStatic fun size(row: Row): Int = 1\n\
                      }\n";
        let out = exports("src/Box.kt", source);
        let size = out.iter().find(|f| f.name == "size").unwrap();
        assert!(
            size.blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("class `Row`")),
            "{size:?}"
        );
    }

    #[test]
    fn a_top_level_classifier_shadows_a_top_level_typealias() {
        let source = "typealias Row = List<Int>\n\n\
                      class Row\n\n\
                      fun size(row: Row): Int = 1\n";
        let out = exports("src/Rows.kt", source);
        let size = out.iter().find(|f| f.name == "size").unwrap();
        assert!(
            size.blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("class `Row`")),
            "{size:?}"
        );
    }

    #[test]
    fn an_unrelated_nested_classifier_does_not_shadow_a_top_level_typealias() {
        let source = "typealias Row = List<Int>\n\n\
                      object Other { class Row }\n\n\
                      fun rowSum(row: Row): Int = row.sum()\n";
        let out = exports("src/Rows.kt", source);
        let row_sum = out.iter().find(|f| f.name == "rowSum").unwrap();
        assert_eq!(row_sum.blocker, None, "{row_sum:?}");
        assert_eq!(row_sum.params[0].ts_type, "int[]");
        assert_eq!(
            row_sum.params[0].native_type.as_deref(),
            Some("List<Integer>")
        );
    }

    #[test]
    fn use_site_shadowing_does_not_change_an_alias_target() {
        let source = "typealias String = List<Int>\n\
                      typealias Rows = List<String>\n\n\
                      object Box {\n\
                          class String\n\
                          @JvmStatic fun size(rows: Rows): Int = 1\n\
                          @JvmStatic fun direct(value: Box.String): Int = 1\n\
                      }\n";
        let out = exports("src/Box.kt", source);
        let size = out.iter().find(|f| f.name == "size").unwrap();
        assert_eq!(size.blocker, None, "{size:?}");
        assert_eq!(size.params[0].ts_type, "int[][]");
        assert_eq!(
            size.params[0].native_type.as_deref(),
            Some("List<List<Integer>>")
        );

        let direct = out.iter().find(|f| f.name == "direct").unwrap();
        assert!(
            direct
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("class `String`")),
            "{direct:?}"
        );
    }

    #[test]
    fn alias_targets_use_file_scope_classifiers() {
        let source = "class Int\n\
                      object Box { class Int; object Inner { class Int } }\n\
                      typealias Row = List<Int>\n\
                      typealias Count = Int\n\n\
                      typealias NestedRow = List<Box.Int>\n\
                      typealias NestedCount = Box.Int\n\
                      typealias DeepNestedRow = List<Box.Inner.Int>\n\
                      typealias DeepNestedCount = Box.Inner.Int\n\
                      typealias KotlinRow = kotlin.collections.List<kotlin.Int>\n\n\
                      fun size(row: Row): kotlin.Int = row.size\n\
                      fun count(): Count = Int()\n\
                      fun nestedSize(row: NestedRow): kotlin.Int = row.size\n\
                      fun nestedCount(): NestedCount = Box.Int()\n\
                      fun deepNestedSize(row: DeepNestedRow): kotlin.Int = row.size\n\
                      fun deepNestedCount(): DeepNestedCount = Box.Inner.Int()\n\
                      fun kotlinSize(row: KotlinRow): kotlin.Int = row.size\n\
                      fun kotlinCount(): kotlin.Int = 1\n";
        let out = exports("src/Rows.kt", source);
        for name in [
            "size",
            "count",
            "nestedSize",
            "nestedCount",
            "deepNestedSize",
            "deepNestedCount",
        ] {
            let export = out.iter().find(|f| f.name == name).unwrap();
            assert!(
                export
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("class `Int`")),
                "{name}: {out:?}"
            );
        }
        for name in ["kotlinSize", "kotlinCount"] {
            let export = out.iter().find(|f| f.name == name).unwrap();
            assert_eq!(export.blocker, None, "{name}: {out:?}");
        }

        let nested = "typealias Row = List<Int>\n\n\
                      object Box {\n\
                          class Int\n\
                          @JvmStatic fun size(row: Row): kotlin.Int = row.size\n\
                      }\n";
        let out = exports("src/Box.kt", nested);
        let size = out.iter().find(|f| f.name == "size").unwrap();
        assert_eq!(size.blocker, None, "{out:?}");
        assert_eq!(size.params[0].ts_type, "int[]");
        assert_eq!(size.params[0].native_type.as_deref(), Some("List<Integer>"));
    }

    #[test]
    fn alias_targets_ignore_project_classifiers_in_package_paths() {
        let source = "package demo\n\n\
                      class collections\n\
                      typealias Row = kotlin.collections.List<kotlin.Int>\n\n\
                      fun copy(row: Row): Row = row\n\
                      fun direct(row: kotlin.collections.List<kotlin.Int>): kotlin.collections.List<kotlin.Int> = row\n";
        let out = exports("src/Rows.kt", source);
        let copy = out.iter().find(|f| f.name == "copy").unwrap();
        assert_eq!(copy.blocker, None, "{copy:?}");
        assert_eq!(copy.params[0].ts_type, "int[]");
        assert_eq!(copy.params[0].native_type.as_deref(), Some("List<Integer>"));
        assert_eq!(copy.returns, "int[]");
        assert_eq!(copy.native_return.as_deref(), Some("List<Integer>"));

        let direct = out.iter().find(|f| f.name == "direct").unwrap();
        assert_eq!(direct.blocker, None, "{direct:?}");
        assert_eq!(direct.params[0].ts_type, "int[]");
        assert_eq!(direct.returns, "int[]");
    }

    #[test]
    fn unsigned_names_from_other_packages_still_carry_class_state() {
        let source = "package demo
import other.UInt
fun f(x: UInt): Int = x.n
fun g(x: other.ULong): Int = x.n
fun h(x: kotlin.UInt): Int = x.toInt()
";
        let out = exports("src/demo/Numbers.kt", source);
        assert_eq!(out.len(), 3, "{out:?}");
        for f in &out {
            let reason = f.blocker.as_deref().unwrap();
            assert_eq!(crate::lang::holds_state(reason), f.name != "h", "{f:?}");
        }
    }

    #[test]
    fn package_qualified_project_classifiers_block_aliases_and_written_types() {
        let source = r#"package demo

object Box {
    class Int
    object Inner {
        class Int
    }
}
class Thing

typealias Count = demo.Box.Int
typealias Item = demo.Thing

fun aliasNested(value: Count): Count = value
fun aliasTop(value: Item): Item = value
fun writtenBoxParam(value: Box.Int): kotlin.Int = 1
fun writtenBoxResult(): Box.Int = Box.Int()
fun writtenInnerParam(value: Box.Inner.Int): kotlin.Int = 1
fun writtenInnerResult(): Box.Inner.Int = Box.Inner.Int()
fun writtenNested(value: demo.Box.Int): demo.Box.Int = value
fun writtenTop(value: demo.Thing): demo.Thing = value
"#;
        let out = exports("src/demo/Types.kt", source);
        for (name, class) in [
            ("aliasNested", "Int"),
            ("aliasTop", "Thing"),
            ("writtenBoxParam", "Int"),
            ("writtenBoxResult", "Int"),
            ("writtenInnerParam", "Int"),
            ("writtenInnerResult", "Int"),
            ("writtenNested", "Int"),
            ("writtenTop", "Thing"),
        ] {
            let export = out
                .iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("missing {name}: {out:?}"));
            assert!(
                export
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains(&format!("class `{class}`"))),
                "{name}: {out:?}"
            );
        }
    }

    #[test]
    fn package_qualified_written_builtin_spellings_bridge_only_from_builtin_packages() {
        let written = exports(
            "src/demo/Names.kt",
            r#"fun projectName(): com.acme.String? = null
fun kotlinName(): kotlin.String? = null
fun plainName(): String? = null
"#,
        );
        let find = |name: &str| written.iter().find(|f| f.name == name).unwrap();
        assert_eq!(
            find("projectName").blocker.as_deref(),
            Some("uses the class `String`")
        );
        for name in ["kotlinName", "plainName"] {
            let export = find(name);
            assert_eq!(export.blocker, None, "{name}: {written:?}");
            assert_eq!(export.returns, "string | undefined", "{name}");
            assert_eq!(export.native_return.as_deref(), Some("String"), "{name}");
        }
    }

    #[test]
    fn commented_qualified_builtin_types_keep_their_packages() {
        let written = exports(
            "src/demo/Names.kt",
            "fun lineNote(x: java// note\n.lang.String): kotlin/* a /* nested */ note */.String = x\n\
             fun listNote(x: kotlin.collections/* note */.List<String>): Int = 0\n\
             fun project(x: com// note\n.acme.String): Int = 0\n\
             fun blockProject(x: com/* note */.acme.String): Int = 0\n\
             fun hiddenProject(x: com.acme/* kotlin */.String): Int = 0\n",
        );
        let find = |name: &str| written.iter().find(|f| f.name == name).unwrap();
        let note = find("lineNote");
        assert_eq!(note.blocker, None, "{written:?}");
        assert_eq!(note.returns, "string");
        assert_eq!(note.native_return.as_deref(), Some("String"));
        assert_eq!(find("listNote").blocker, None, "{written:?}");
        for name in ["project", "blockProject", "hiddenProject"] {
            assert_eq!(
                find(name).blocker.as_deref(),
                Some("uses the class `String`"),
                "{name}"
            );
        }
    }

    #[test]
    fn package_qualified_alias_targets_bridge_only_from_builtin_packages() {
        let project_alias = exports(
            "src/demo/ProjectName.kt",
            "typealias Name = com.acme.String\nfun name(): Name = error(\"missing\")\n",
        );
        let widget_alias = exports(
            "src/demo/WidgetName.kt",
            "typealias Name = com.acme.Widget\nfun name(): Name = error(\"missing\")\n",
        );
        assert_eq!(
            project_alias[0].blocker.as_deref(),
            Some("type alias `Name` resolves to `com.acme.String`: uses the class `String`")
        );
        assert_eq!(
            widget_alias[0].blocker.as_deref(),
            Some("type alias `Name` resolves to `com.acme.Widget`: uses the class `Widget`")
        );

        let builtin_alias = exports(
            "src/demo/BuiltinName.kt",
            "typealias Name = kotlin.String\nfun name(): Name = \"ok\"\n",
        );
        assert_eq!(builtin_alias[0].blocker, None, "{builtin_alias:?}");
        assert_eq!(builtin_alias[0].returns, "string");
        assert_eq!(builtin_alias[0].native_return.as_deref(), Some("String"));
    }

    #[test]
    fn omitted_return_does_not_resolve_a_unit_alias() {
        let source = "typealias Unit = Int\n\n\
                      fun implicit() {}\n\
                      fun explicit(): Unit = 1\n";
        let out = exports("src/Finish.kt", source);
        let implicit = out.iter().find(|f| f.name == "implicit").unwrap();
        assert_eq!(implicit.blocker, None, "{out:?}");
        assert_eq!(implicit.returns, "void");
        assert_eq!(implicit.native_return.as_deref(), Some("void"));

        let explicit = out.iter().find(|f| f.name == "explicit").unwrap();
        assert_eq!(explicit.blocker, None, "{out:?}");
        assert_eq!(explicit.returns, "int");
        assert_eq!(explicit.native_return.as_deref(), Some("int"));
    }

    #[test]
    fn qualified_kotlin_type_is_not_shadowed_by_a_project_classifier() {
        let source = "object Box {\n\
                          class String\n\
                          @JvmStatic fun len(s: kotlin.String): Int = s.length\n\
                      }\n";
        let out = exports("src/Box.kt", source);
        let len = out.iter().find(|f| f.name == "len").unwrap();
        assert_eq!(len.blocker, None, "{len:?}");
        assert_eq!(len.params[0].ts_type, "string");
        assert_eq!(len.params[0].native_type.as_deref(), Some("String"));
    }

    #[test]
    fn resolve_finds_the_smallest_file_of_a_package_folder() {
        let ws = Workspace {
            packages: vec![Package {
                name: "app".into(),
                dir: String::new(),
                src_root: "src/main/kotlin".into(),
                deps: Vec::new(),
                dev_deps: Vec::new(),
                namespaces: Vec::new(),
            }],
            files: Vec::new(),
        };
        let index = HashMap::from([
            ("src/main/kotlin/a/b/Z.kt", 0usize),
            ("src/main/kotlin/a/b/M.kt", 1usize),
            ("src/main/kotlin/a/b/c/Deep.kt", 2usize),
            ("src/main/kotlin/Root.kt", 3usize),
        ]);
        let dirs = crate::lang::java::DirIndex::new(&index);
        let file = |spec: &str| match resolve(spec, &index, &ws, &dirs) {
            crate::lang::Resolution::File(i) => Some(i),
            _ => None,
        };
        assert_eq!(file("a.b.*"), Some(1));
        assert_eq!(
            file("a.b.Missing"),
            Some(1),
            "falls back to the parent package"
        );
        assert_eq!(file("a.b.c.Deep"), Some(2));
        assert_eq!(file("Root"), Some(3), "a class file is found by its path");
        assert_eq!(file("other.*"), None);
    }

    #[test]
    fn this_state_and_calls_are_told_apart_from_plain_reads() {
        // Third review of #1065: `this.token` inside the object, and `count()` not being a read.
        let source = "package a\n\
             \n\
             var count = 0\n\
             \n\
             object Config {\n\
             var token = \"\"\n\
             @JvmStatic fun own(): String = this.token\n\
             @JvmStatic fun call(): Int = sizeOf()\n\
             private fun sizeOf(): Int = 1\n\
             }\n";
        let fns = exports("src/a/Third.kt", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("own").as_deref(),
            Some("reads app state (`Config.token`)"),
            "`this.token` is the object's variable: {fns:?}"
        );
        let call = reason("call").unwrap_or_default();
        assert!(
            !call.contains("reads app state"),
            "a call is not a read of a `var` of the same name: {call}"
        );
    }

    #[test]
    fn a_package_qualified_name_and_a_annotation_resolve_to_the_same_var() {
        // The three points of #1065's second review: `a.count`, a function named like a var, and a
        // name taken from an annotation instead of the declaration.
        let source = "package a\n\
             \n\
             var count = 0\n\
             \n\
             fun qualified(): Int = a.count\n\
             fun named(): Int { return count }\n\
";
        let fns = exports("src/a/Pkg.kt", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("qualified").as_deref(),
            Some("reads app state (`a.count`)"),
            "a package-qualified top-level var: {fns:?}"
        );
        assert_eq!(
            reason("named").as_deref(),
            Some("reads app state (`count`)"),
            "a function named like a var still reads it: {fns:?}"
        );
    }

    #[test]
    fn state_is_matched_the_way_kotlin_scopes_it() {
        // The six points of #1065's review, one case each.
        let source = "package a\n\
             \n\
             var topCount = 0\n\
             private var hidden = 1\n\
             \n\
             object Config {\n\
             var token = \"\"\n\
             @JvmStatic fun stamp(): String { token = \"t\"; return token }\n\
             }\n\
             \n\
             fun later(): Int { val y = topCount; val topCount = 1; return y }\n\
             fun shadowed(): Int { val topCount = 1; return topCount }\n\
             fun other(c: Config): String { return c.token }\n\
             fun selector(): Int { return listOf(topCount).size }\n\
             fun modifier(): Int { return hidden }\n";
        let fns = exports("src/a/Scope.kt", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("stamp").as_deref(),
            Some("reads app state (`token`)"),
            "a bare name inside the owning object: {fns:?}"
        );
        assert_eq!(
            reason("later").as_deref(),
            Some("reads app state (`topCount`)"),
            "a local declared after the read does not hide it: {fns:?}"
        );
        assert_eq!(
            reason("shadowed"),
            None,
            "a local declared before the read hides it: {fns:?}"
        );
        let other = reason("other").unwrap_or_default();
        assert!(
            !other.contains("reads app state"),
            "`c.token` is a parameter's field, not the object's variable: {other}"
        );
        assert_eq!(
            reason("modifier").as_deref(),
            Some("reads app state (`hidden`)"),
            "`private var` is still a var: {fns:?}"
        );
    }

    #[test]
    fn a_function_that_touches_a_top_level_or_object_var_stays_in_kotlin() {
        // Issue #745, remaining part: Kotlin top-level and `object` vars (amended by the
        // maintainer's update on the issue).
        let source = "package a\n\
             \n\
             var topCount = 0\n\
             val fixed = 1\n\
             \n\
             object Config {\n\
             var token = \"\"\n\
             val name = \"x\"\n\
             }\n\
             \n\
             fun bump(): Int { topCount = topCount + 1; return topCount }\n\
             fun stamp(): String { Config.token = \"t\"; return Config.token }\n\
             fun plain(n: Int): Int { val topCount = n; return topCount + fixed }\n";
        let fns = exports("src/a/Store.kt", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("bump").as_deref(),
            Some("reads app state (`topCount`)"),
            "{fns:?}"
        );
        assert_eq!(
            reason("stamp").as_deref(),
            Some("reads app state (`Config.token`)"),
            "{fns:?}"
        );
        assert_eq!(
            reason("plain"),
            None,
            "a local `val` of the same name hides the top-level var, and a `val` is not state"
        );
    }

    #[test]
    fn a_function_that_reads_the_default_locale_stays_in_kotlin() {
        // Issue #1409: the same calls Java keeps, on the same JVM.
        let source = "import java.time.ZoneId\n\
             import java.util.Locale\n\
             \n\
             fun zone(): String = ZoneId.systemDefault().id\n\
             \n\
             fun shout(s: String): String = s.uppercase(Locale.getDefault())\n\
             \n\
             fun utf(): String = java.nio.charset.Charset.defaultCharset().name()\n\
             \n\
             fun plain(s: String): String = s.uppercase(Locale.ROOT)\n";
        let fns = exports("src/main/kotlin/When.kt", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("zone").as_deref(),
            Some("reads the default locale (`ZoneId.systemDefault`)"),
            "{fns:?}"
        );
        assert_eq!(
            reason("shout").as_deref(),
            Some("reads the default locale (`Locale.getDefault`)"),
            "{fns:?}"
        );
        assert_eq!(
            reason("utf").as_deref(),
            Some("reads the default locale (`java.nio.charset.Charset.defaultCharset`)"),
            "{fns:?}"
        );
        assert_eq!(reason("plain"), None, "a fixed locale is not the machine's");
    }

    #[test]
    fn a_function_with_parameters_that_reads_the_clock_stays_in_kotlin() {
        let fns = exports(
            "src/main/kotlin/When.kt",
            r#"fun stamp(label: String): String = "$label@${System.currentTimeMillis()}""#,
        );
        assert_eq!(
            fns[0].blocker.as_deref(),
            Some("reads the clock (`System.currentTimeMillis`)"),
        );
    }

    #[test]
    fn kotlin_standard_library_timers_stay_in_kotlin() {
        let fns = exports(
            "src/main/kotlin/Timing.kt",
            r#"import kotlin.system.measureNanoTime
import kotlin.system.measureTimeMillis
import kotlin.time.TimeSource

fun spentMillis(n: Int): Long = measureTimeMillis { repeat(n) { } }
fun spentNanos(n: Int): Long = measureNanoTime { repeat(n) { } }
fun mark(n: Int): String {
    val start = TimeSource.Monotonic.markNow()
    return start.elapsedNow().toString() + n
}
fun stamp(n: Long): Long = System.nanoTime() + n
"#,
        );
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.as_deref())
        };

        for (name, call) in [
            ("spentMillis", "measureTimeMillis"),
            ("spentNanos", "measureNanoTime"),
            ("mark", "TimeSource.Monotonic.markNow"),
            ("stamp", "System.nanoTime"),
        ] {
            let expected = format!("reads the clock (`{call}`)");
            assert_eq!(reason(name), Some(expected.as_str()), "{name}: {fns:?}");
        }
    }

    #[test]
    fn a_primitive_array_is_named_with_the_reason_the_wire_gives() {
        // int, long, double and boolean element arrays are what the Java wire converts.
        for (kotlin, ts) in [
            ("IntArray", "int[]"),
            ("LongArray", "int[]"),
            ("DoubleArray", "number[]"),
            ("BooleanArray", "boolean[]"),
        ] {
            assert_eq!(kotlin_to_ts(kotlin), Ok(ts.to_string()), "{kotlin}");
        }
        // The other three are refused, and the reason names the wire rather than a "class".
        for kotlin in ["ByteArray", "ShortArray", "FloatArray"] {
            let reason = kotlin_to_ts(kotlin).unwrap_err();
            assert!(reason.contains("Java wire"), "{kotlin}: {reason}");
            assert!(!reason.contains("uses the class"), "{kotlin}: {reason}");
        }
        // Unsigned types are refused for the wire too, not as a class: a caller that passes an
        // `Int` is still bridged.
        for kotlin in ["UInt", "ULong", "UShort", "UByte"] {
            let reason = kotlin_to_ts(kotlin).unwrap_err();
            assert!(
                reason.contains("an unsigned type the Java wire cannot carry"),
                "{kotlin}: {reason}"
            );
            assert!(!crate::lang::is_uses_class(&reason), "{kotlin}: {reason}");
            assert!(!reason.contains("uses the class"), "{kotlin}: {reason}");
        }
        // `CharArray` is UTF-16 code units, like `Char`, and keeps that reason.
        let reason = kotlin_to_ts("CharArray").unwrap_err();
        assert!(reason.contains("UTF-16"), "CharArray: {reason}");
        assert!(!reason.contains("uses the class"), "CharArray: {reason}");
    }

    #[test]
    fn a_mixed_signature_keeps_the_class_state_reason() {
        let src = r#"package acme

class Widget

fun target(n: UInt, x: Widget): Int = 0
"#;
        let fns = exports("src/main/kotlin/acme/Target.kt", src);
        let target = fns.iter().find(|f| f.name == "target").unwrap();
        assert_eq!(
            target.blocker.as_deref(),
            Some("uses the class `Widget`"),
            "a class-state reason must reach the callers, not the unsigned wire reason"
        );
    }

    #[test]
    fn scans_risks_and_imports() {
        let src =
            "import kotlinx.coroutines.runBlocking\n\nfun f(x: String?): Int = x!!.toInt() / 2\n";
        let facts = scan(src);
        assert!(facts.risks.contains_key(&Risk::Concurrency));
        assert!(facts.risks.contains_key(&Risk::NullReferences));
        assert!(facts.risks.contains_key(&Risk::IntegerSemantics));
        assert!(facts.risks.contains_key(&Risk::DivisionSemantics));
        assert_eq!(facts.imports.len(), 1, "{:?}", facts.imports);
        assert_eq!(facts.parse_errors, 0);
    }

    #[test]
    fn hash_order_comes_from_hash_collections_only() {
        let unordered = |src: &str| scan(src).risks.contains_key(&Risk::UnorderedIteration);
        let hashed = "package demo\n\nfun uniqueTags(tags: List<String>): List<String> {\n    val seen = hashSetOf<String>()\n    for (t in tags) seen.add(t.lowercase())\n    return seen.toList()\n}\n";
        assert!(unordered(hashed), "hashSetOf needs no import");
        let linked = "package demo\n\nimport java.util.LinkedHashMap\n\nfun firstSeen(tags: List<String>): List<String> {\n    val seen = LinkedHashMap<String, Int>()\n    for (t in tags) seen.putIfAbsent(t, 1)\n    return seen.keys.toList()\n}\n";
        assert!(!unordered(linked), "LinkedHashMap keeps insertion order");
        for call in [
            "HashMap<String, Int>()",
            "HashSet<Int>()",
            "hashMapOf(\"a\" to 1)",
            "java.util.HashSet<Int>()",
        ] {
            assert!(unordered(&format!("fun f() = {call}\n")), "{call}");
        }
        for call in [
            "mutableMapOf(\"a\" to 1)",
            "mutableSetOf(1)",
            "LinkedHashSet<Int>()",
        ] {
            assert!(!unordered(&format!("fun f() = {call}\n")), "{call}");
        }
        assert!(unordered("import java.util.HashMap\n"));
        assert!(unordered("import java.util.HashMap;\n"));
        let chained = scan("fun f() = hashSetOf<Int>().toList()\n");
        assert_eq!(
            chained.risks.get(&Risk::UnorderedIteration).map(Vec::len),
            Some(1),
            "one construction, one risk: {:?}",
            chained.risks
        );
        assert!(!unordered("import java.util.LinkedHashSet\n"));
    }

    #[test]
    fn maps_types() {
        assert_eq!(kotlin_to_ts("String?").unwrap(), "string | undefined");
        assert_eq!(kotlin_to_ts("List<String>").unwrap(), "string[]");
        assert_eq!(
            kotlin_to_ts("Map<String, List<Int>>").unwrap(),
            "Record<string, int[]>"
        );
        assert_eq!(kotlin_to_ts("IntArray").unwrap(), "int[]");
        assert_eq!(kotlin_to_ts("Unit").unwrap(), "void");
        assert!(kotlin_to_ts("Char").is_err());
        assert!(kotlin_to_ts("Any").is_err());
        assert!(kotlin_to_ts("Set<String>").is_err());
        assert_eq!(kotlin_to_ts("ArrayList<Int>").unwrap(), "int[]");
        assert_eq!(
            kotlin_to_ts("HashMap<String, Int>").unwrap(),
            "Record<string, int>"
        );
        assert!(kotlin_to_ts("HashMap<Int, Int>").is_err());
        assert_eq!(kotlin_to_ts("LinkedHashSet<String>").unwrap(), "string[]");
        assert!(kotlin_to_ts("HashSet<String>").is_err());
        assert!(kotlin_to_ts("MutableSet<String>").is_err());
    }

    #[test]
    fn qualified_project_types_do_not_map_as_kotlin_or_jdk_types() {
        let actual = [
            "com.acme.String",
            "com.acme.List<String>",
            "com.acme.Map<String, Int>",
        ]
        .map(kotlin_to_ts);
        let expected = ["String", "List", "Map"].map(|name| Err(super::super::uses_class(name)));
        assert_eq!(actual, expected);

        for ty in [
            "com.acme.String",
            "com.acme.List<String>",
            "com.acme.Map<String, Int>",
            "java.lang.Int",
            "com.acme.Long",
        ] {
            assert_eq!(kotlin_to_java(ty), None, "{ty}");
        }
        for (ty, class) in [("java.lang.Int", "Int"), ("com.acme.Long", "Long")] {
            assert_eq!(
                kotlin_to_ts(ty),
                Err(super::super::uses_class(class)),
                "{ty}"
            );
        }
    }

    #[test]
    fn qualified_kotlin_and_jdk_types_map_in_their_packages() {
        for (ty, expected) in [
            ("kotlin.String", "string"),
            ("kotlin.collections.List<kotlin.String>", "string[]"),
            ("java.util.ArrayList<String>", "string[]"),
            ("kotlin.collections.Map<String, Int>", "Record<string, int>"),
            ("kotlin.String?", "string | undefined"),
            ("java.lang.Long", "int"),
            ("java.lang.Boolean", "boolean"),
            ("String", "string"),
            ("List<String>", "string[]"),
            ("Map<String, Int>", "Record<string, int>"),
        ] {
            assert_eq!(kotlin_to_ts(ty).unwrap(), expected, "{ty}");
        }
    }

    #[test]
    fn mutable_and_iterable_types_map_only_from_their_packages() {
        for (ty, ts, java) in [
            (
                "kotlin.collections.MutableList<String>",
                "string[]",
                "List<String>",
            ),
            (
                "kotlin.collections.MutableMap<String, Int>",
                "Record<string, int>",
                "Map<String, Integer>",
            ),
            (
                "kotlin.collections.Iterable<String>",
                "string[]",
                "List<String>",
            ),
            ("java.lang.Iterable<String>", "string[]", "List<String>"),
        ] {
            assert_eq!(kotlin_to_ts(ty).unwrap(), ts, "{ty}");
            assert_eq!(kotlin_to_java(ty).unwrap(), java, "{ty}");
        }
        for (ty, class) in [
            ("java.util.MutableList<String>", "MutableList"),
            ("com.acme.MutableMap<String, Int>", "MutableMap"),
            ("java.util.Iterable<String>", "Iterable"),
            ("com.acme.Iterable<String>", "Iterable"),
        ] {
            assert_eq!(
                kotlin_to_ts(ty).unwrap_err(),
                super::super::uses_class(class),
                "{ty}"
            );
            assert_eq!(kotlin_to_java(ty), None, "{ty}");
        }
    }

    #[test]
    fn qualified_type_mapping_handles_adversarial_spelling() {
        for (ty, class) in [
            ("com . acme . String", "String"),
            ("com.acme.List<kotlin.String>", "List"),
            ("kotlin.collections.List<com.acme.String>", "String"),
            ("com.acme.String?", "String"),
            ("com.acme.String[]", "String"),
            ("kotlin.Array<com.acme.String>", "String"),
            ("java.util.Map<java.lang.String, com.acme.Int>", "Int"),
            ("`com`.acme.String", "String"),
        ] {
            assert_eq!(
                kotlin_to_ts(ty).unwrap_err(),
                super::super::uses_class(class),
                "{ty}"
            );
        }
        for ty in [
            "`kotlin`.String",
            "`kotlin` . String",
            "`kotlin`.`collections`.List<String>",
        ] {
            let plain = ty.replace('`', "");
            assert!(kotlin_to_ts(ty).is_ok(), "{ty}");
            assert_eq!(kotlin_to_ts(ty), kotlin_to_ts(&plain), "{ty}");
            assert_eq!(kotlin_to_java(ty), kotlin_to_java(&plain), "{ty}");
        }
        assert_eq!(kotlin_to_java("`com`.acme.String"), None);
        assert_eq!(
            kotlin_to_ts("kotlin . String?").unwrap(),
            "string | undefined"
        );
        assert_eq!(
            kotlin_to_ts("kotlin . collections . Map< kotlin . String , kotlin . Int >").unwrap(),
            "Record<string, int>"
        );
    }

    #[test]
    fn maps_java_types() {
        assert_eq!(kotlin_to_java("Int").unwrap(), "int");
        assert_eq!(kotlin_to_java("String?").unwrap(), "String");
        assert_eq!(kotlin_to_java("List<Int>").unwrap(), "List<Integer>");
        assert_eq!(
            kotlin_to_java("Map<String, Long>").unwrap(),
            "Map<String, Long>"
        );
        assert_eq!(kotlin_to_java("IntArray").unwrap(), "int[]");
        assert_eq!(kotlin_to_java("Unit").unwrap(), "void");
        assert!(kotlin_to_java("Char").is_none());
        assert!(kotlin_to_java("Foo").is_none());
        assert_eq!(
            kotlin_to_java("ArrayList<Int>").unwrap(),
            "ArrayList<Integer>"
        );
        assert_eq!(
            kotlin_to_java("HashMap<String, Int>").unwrap(),
            "HashMap<String, Integer>"
        );
        assert_eq!(
            kotlin_to_java("LinkedHashSet<String>").unwrap(),
            "LinkedHashSet<String>"
        );
        assert!(kotlin_to_java("HashSet<String>").is_none());

        for (qualified, base) in [("java.lang.Long", "Long"), ("java.lang.Boolean", "Boolean")] {
            assert_eq!(kotlin_to_ts(qualified), kotlin_to_ts(base), "{qualified}");
            assert_eq!(
                kotlin_to_java(qualified),
                kotlin_to_java(base),
                "{qualified}"
            );
        }
        for (ty, expected) in [
            ("java.util.ArrayList<String>", "ArrayList<String>"),
            (
                "kotlin.collections.Map<String, Int>",
                "Map<String, Integer>",
            ),
            ("java.lang.String", "String"),
        ] {
            assert_eq!(kotlin_to_java(ty).as_deref(), Some(expected), "{ty}");
        }
        assert_eq!(kotlin_to_java("kotlin.String?"), kotlin_to_java("String?"));
    }

    #[test]
    fn finds_top_level_and_jvm_static_exports() {
        let src = "package com.example\n\nexternal fun add(a: Int, b: Int): Int\n\
                   private fun hidden() {}\n\
                   object Math {\n  @JvmStatic external fun mul(a: Int, b: Int): Int\n\
                   fun instanceOnly() {}\n}\n";
        let fns = exports("src/main/kotlin/com/example/NativeLib.kt", src);
        assert_eq!(fns.len(), 2, "{fns:?}");
        let by_name = |n: &str| fns.iter().find(|f| f.name == n).unwrap();
        assert_eq!(receiver(by_name("add")).0, "com.example.NativeLibKt");
        assert_eq!(receiver(by_name("mul")).0, "com.example.Math");
    }

    #[test]
    fn annotations_do_not_count_as_modifiers() {
        let src = "package com.example\n\n@Suppress(\"private\") fun shown(a: Int): Int = a\n\
                   @InternalApi fun alsoShown(a: Int): Int = a\n\
                   object Math {\n  @JvmStaticSomething fun notStatic(a: Int): Int = a\n}\n";
        let mut names: Vec<String> = exports("src/main/kotlin/com/example/Lib.kt", src)
            .into_iter()
            .map(|f| f.name)
            .collect();
        names.sort();
        assert_eq!(names, ["alsoShown", "shown"]);
    }

    #[test]
    fn a_companion_object_static_lives_on_the_class() {
        let src = "package com.example\n\nclass Math {\n  companion object {\n    @JvmStatic fun add(a: Int, b: Int): Int = a + b\n  }\n}\n";
        let fns = exports("src/main/kotlin/com/example/Math.kt", src);
        assert_eq!(fns.len(), 1, "{fns:?}");
        assert_eq!(receiver(&fns[0]).0, "com.example.Math");
    }

    #[test]
    fn file_jvm_name_overrides_the_class() {
        let src =
            "@file:JvmName(\"Utils\")\npackage com.example\n\nfun ping(): String = \"pong\"\n";
        let fns = exports("src/main/kotlin/com/example/NativeLib.kt", src);
        assert_eq!(receiver(&fns[0]).0, "com.example.Utils");
    }

    #[test]
    fn an_invalid_jvm_class_name_is_blocked_not_guessed() {
        let src = "package com.example\n\nfun ping(): String = \"pong\"\n";
        let fns = exports("src/main/kotlin/my-file.kt", src);
        assert!(fns[0].blocker.as_deref().unwrap_or("").contains("JvmName"));
    }

    #[test]
    fn blocks_suspend_and_generic() {
        let src = "package com.example\n\nsuspend fun slow(x: String): String = x\n\
                   fun <T> identity(x: T): T = x\n\
                   @JvmName(\"renamed\") fun named(): String = \"\"\n\
                   fun joinTags(vararg tags: String): String = tags.joinToString(\",\")\n";
        let fns = exports("src/main/kotlin/com/example/X.kt", src);
        assert!(fns.iter().all(|f| f.blocker.is_some()), "{fns:?}");
        assert!(
            fns.iter()
                .any(|f| f.blocker.as_deref().unwrap_or("").contains("JvmName")),
            "{fns:?}"
        );
    }

    #[test]
    fn blocks_jvm_overloads_functions() {
        let src = "package com.example\n\n\
                   import kotlin.jvm.JvmOverloads as JO\n\n\
                   @JvmOverloads fun pad(s: String, width: Int = 10, fill: String = \" \"): String = s\n\
                   @[JvmOverloads] fun grouped(s: String, width: Int = 10): String = s\n\
                   @JO fun aliased(s: String, width: Int = 10): String = s\n\
                   @com.acme.JvmOverloads fun custom(s: String): String = s\n\
                   @Suppress(\"JvmOverloads\") fun suppressed(s: String): String = s\n\
                   object Text {\n\
                       @JvmStatic @kotlin.jvm.JvmOverloads fun repeat(s: String, n: Int = 2): String = s\n\
                   }\n";
        let fns = exports("src/main/kotlin/com/example/Pad.kt", src);
        assert_eq!(fns.len(), 6, "{fns:?}");
        for name in ["pad", "grouped", "aliased", "repeat"] {
            let f = fns.iter().find(|f| f.name == name).unwrap();
            assert!(
                f.blocker.as_deref().unwrap_or("").contains("JvmOverloads"),
                "{name}: {f:?}"
            );
        }
        for name in ["custom", "suppressed"] {
            let f = fns.iter().find(|f| f.name == name).unwrap();
            assert_eq!(f.blocker, None, "{name}: {f:?}");
        }

        let shadowed = "package com.example\n\n\
                        import com.acme.JvmOverloads\n\n\
                        @JvmOverloads fun shadowed(s: String): String = s\n";
        let shadowed_fns = exports("src/main/kotlin/com/example/Shadowed.kt", shadowed);
        assert_eq!(shadowed_fns[0].blocker, None);

        let stateful = "package com.example\n\n\
                        var counter = 0\n\n\
                        @JvmOverloads fun bump(n: Int = 1): Int {\n\
                            counter += n\n\
                            return counter\n\
                        }\n\
                        fun next(): Int = bump(1)\n";
        let stateful_fns = exports("src/main/kotlin/com/example/Counter.kt", stateful);
        let bump = stateful_fns.iter().find(|f| f.name == "bump").unwrap();
        assert!(
            bump.blocker
                .as_deref()
                .is_some_and(crate::lang::holds_state),
            "bump: {bump:?}"
        );
        let propagated = crate::bridge::state_through_calls(&stateful_fns);
        let next_idx = stateful_fns.iter().position(|f| f.name == "next").unwrap();
        assert!(
            propagated[next_idx]
                .as_deref()
                .is_some_and(|r| r.contains("bump")),
            "next propagated: {propagated:?}"
        );
    }

    #[test]
    fn out_projections_map_in_params_and_in_or_return_projections_stay_refused() {
        // Return position refuses `out T`, `in T`, and `*`.
        assert!(
            kotlin_to_ts("List<out CharSequence>")
                .unwrap_err()
                .contains("out CharSequence")
        );
        assert!(
            kotlin_to_ts("List<in String>")
                .unwrap_err()
                .contains("in String")
        );
        assert!(
            kotlin_to_ts("List<*>")
                .unwrap_err()
                .contains("values of any type")
        );
        assert!(kotlin_to_java("List<out CharSequence>").is_none());
        assert!(kotlin_to_java("List<in String>").is_none());
        assert!(kotlin_to_java("List<*>").is_none());

        // Parameter position unwraps `out T` to `T` and maps to Java `? extends T` (or `T[]` for arrays).
        assert_eq!(
            kotlin_to_ts_param("List<out CharSequence>").unwrap(),
            "string[]"
        );
        assert_eq!(
            kotlin_to_java_param("List<out CharSequence>").unwrap(),
            "List<? extends CharSequence>"
        );
        assert_eq!(
            kotlin_to_ts_param("Map<String, out Int>").unwrap(),
            "Record<string, int>"
        );
        assert_eq!(
            kotlin_to_java_param("Map<String, out Int>").unwrap(),
            "Map<String, ? extends Integer>"
        );
        assert_eq!(
            kotlin_to_ts_param("Array<out CharSequence>").unwrap(),
            "string[]"
        );
        assert_eq!(
            kotlin_to_java_param("Array<out CharSequence>").unwrap(),
            "CharSequence[]"
        );
        assert_eq!(
            kotlin_to_ts_param("List<out String?>").unwrap(),
            "(string | undefined)[]"
        );
        assert_eq!(
            kotlin_to_java_param("List<out String?>").unwrap(),
            "List<? extends String>"
        );
        assert_eq!(
            kotlin_to_ts_param("List<out Number>").unwrap_err(),
            "uses the class `Number`"
        );
        assert!(
            kotlin_to_ts_param("List<in String>")
                .unwrap_err()
                .contains("in String")
        );
        assert!(
            kotlin_to_ts_param("List<*>")
                .unwrap_err()
                .contains("values of any type")
        );
    }

    #[test]
    fn exports_accept_out_projections_in_parameters_only() {
        let src = r#"package acme

fun count(xs: List<out CharSequence>): Int = xs.size
fun arrLen(xs: Array<out String>): Int = xs.size
fun total(xs: List<out Number>): Double = 0.0
fun echo(xs: List<out CharSequence>): List<out CharSequence> = xs
fun add(xs: MutableList<in String>) {}
fun anyLen(xs: List<*>): Int = xs.size
"#;
        let fns = exports("src/main/kotlin/acme/Totals.kt", src);
        let by = |name: &str| fns.iter().find(|f| f.name == name).unwrap();

        let count = by("count");
        assert!(count.blocker.is_none(), "{count:?}");
        assert_eq!(count.params[0].ts_type, "string[]");
        assert_eq!(
            count.params[0].native_type.as_deref(),
            Some("List<? extends CharSequence>")
        );

        let arr_len = by("arrLen");
        assert!(arr_len.blocker.is_none(), "{arr_len:?}");
        assert_eq!(arr_len.params[0].ts_type, "string[]");
        assert_eq!(arr_len.params[0].native_type.as_deref(), Some("String[]"));

        let total = by("total");
        assert_eq!(total.blocker.as_deref(), Some("uses the class `Number`"));

        let echo = by("echo");
        assert_eq!(
            echo.blocker.as_deref(),
            Some("uses a projection `out CharSequence`")
        );

        let add = by("add");
        assert_eq!(
            add.blocker.as_deref(),
            Some("uses a projection `in String`")
        );

        let any_len = by("anyLen");
        assert!(
            any_len
                .blocker
                .as_deref()
                .unwrap_or("")
                .contains("values of any type")
        );
    }

    #[test]
    fn is_java_identifier_follows_javas_rules() {
        for name in ["Text", "_x", "$x", "a1$_"] {
            assert!(is_java_identifier(name), "{name}");
        }
        for name in ["1x", "a-b", "", "é"] {
            assert!(!is_java_identifier(name), "{name}");
        }
    }

    #[test]
    fn file_jvm_name_reads_the_file_annotation() {
        let jvm_name = |source: &str| {
            let tree = syntax::parse(&language(), source).unwrap();
            file_jvm_name(tree.root_node(), source)
        };
        assert_eq!(
            jvm_name("@file:JvmName(\"Utils\")\npackage text\n\nfun f() = 1\n").as_deref(),
            Some("Utils")
        );
        assert_eq!(
            jvm_name("@file:Suppress(\"unused\")\npackage text\n\nfun f() = 1\n"),
            None
        );
        assert_eq!(jvm_name("package text\n\nfun f() = 1\n"), None);
    }

    #[test]
    fn a_companion_or_nested_object_var_is_state() {
        let source = "package a\n\
             \n\
             class Counter {\n\
             companion object {\n\
             var n = 0\n\
             @JvmStatic fun next(): Int { n = n + 1; return n }\n\
             }\n\
             object Inner {\n\
             var c = 0\n\
             @JvmStatic fun bump(): Int { c = c + 1; return c }\n\
             }\n\
             }\n\
             object Top {\n\
             var t = 0\n\
             @JvmStatic fun tick(): Int { t = t + 1; return t }\n\
             @JvmStatic fun peek(): Int = Counter.n + Counter.Inner.c\n\
             }\n";
        let fns = exports("src/a/Counter.kt", source);
        let blocker = |n: &str| {
            fns.iter()
                .find(|f| f.name == n)
                .and_then(|f| f.blocker.clone())
        };
        for name in ["tick", "next", "bump", "peek"] {
            assert!(blocker(name).is_some(), "{name}: {fns:?}");
        }
    }

    #[test]
    fn a_nested_object_lives_on_its_binary_jvm_class() {
        let source = "package a\n\
             \n\
             class Counter {\n\
             object Inner {\n\
             @JvmStatic fun twice(x: Int): Int = x * 2\n\
             }\n\
             }\n";
        let fns = exports("src/a/Counter.kt", source);
        assert_eq!(
            receiver(&fns[0]),
            ("a.Counter$Inner".to_string(), "twice".to_string())
        );
    }

    #[test]
    fn imported_environment_getters_propagate_to_callers() {
        let source = "import java.lang.System.getenv as env\nval home: String get() = env (\"HOME\")\nfun read(): String = home\nfun wrap(): String = read()\n";
        let methods = exports("Home.kt", source);
        let states = crate::bridge::state_through_calls(&methods);
        assert_eq!(states.len(), 2);
        assert!(
            states
                .iter()
                .all(|s| s.as_deref().is_some_and(|s| s.contains("environment"))),
            "{methods:?} {states:?}"
        );
        let mut facts = FileFacts::default();
        crate::lang::effects::scan_risks(crate::lang::Lang::Kotlin, source, &mut facts);
        assert_eq!(facts.risks.get(&Risk::SharedState), Some(&vec![2]));
    }

    #[test]
    fn qualified_getters_and_receiver_shadowing_follow_lexical_scope() {
        let source = r#"package demo
val started: Long get() = System.currentTimeMillis()
class Clock {
    companion object {
        val start: Long get() = System.nanoTime()
    }
}
fun qualified(): Long = demo.started
fun companionRead(): Long = Clock.start
fun nestedRead(): Long = demo.Clock.start
class Sample(val started: Long)
fun local(): Long { val demo = Sample(5L); return demo.started }
fun lambdaOnly(): Long = listOf(1L).map { started -> started }.first()
fun after(): Long = listOf(1L).map { started -> started }.first() + started
"#;
        assert_eq!(scan(source).parse_errors, 0);
        let methods = exports("Clock.kt", source);
        let method = |name: &str| methods.iter().find(|m| m.name == name).unwrap();
        for name in ["qualified", "companionRead", "nestedRead", "after"] {
            assert!(
                method(name)
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("clock")),
                "{name}: {methods:?}"
            );
        }
        for name in ["local", "lambdaOnly"] {
            assert_eq!(method(name).blocker, None, "{name}: {methods:?}");
        }
    }

    #[test]
    fn mutable_reads_in_getters_use_the_getters_own_scope() {
        let source = r#"var live = 1
val current: Int get() = live
val fromLocal: Int get() { val live = 2; return live }
fun read(live: Int): Int = current
fun pure(): Int = fromLocal
fun lambdaOnly(): Int = listOf(1).map { live -> live }.first()
fun after(): Int = listOf(1).map { live -> live }.first() + live
"#;
        let methods = exports("State.kt", source);
        let method = |name: &str| methods.iter().find(|m| m.name == name).unwrap();
        for name in ["read", "after"] {
            assert!(
                method(name)
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("reads app state")),
                "{name}: {methods:?}"
            );
        }
        for name in ["pure", "lambdaOnly"] {
            assert_eq!(method(name).blocker, None, "{name}: {methods:?}");
        }
    }

    #[test]
    fn a_signature_blocker_does_not_hide_getter_state_from_callers() {
        let fns = exports(
            "Home.kt",
            r#"val path: String get() = System.getenv("HOME")
@JvmOverloads fun home(n: Int = 0): String = path
fun wrap(): String = home()
"#,
        );
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(super::super::holds_state)
        );
        let states = crate::bridge::state_through_calls(&fns);
        assert!(
            states[1]
                .as_deref()
                .is_some_and(|s| s.contains("environment")),
            "{fns:?}"
        );
    }

    #[test]
    fn getter_output_is_observable_but_initializer_output_is_not_per_call() {
        let fns = exports(
            "Show.kt",
            r#"val shown: Int get() { println("hello"); return 1 }
val initial: Int = run { println("once"); 1 }
fun show(): Int = shown
fun read(): Int = initial
"#,
        );
        assert!(fns[0].prints, "{fns:?}");
        assert!(!fns[1].prints, "{fns:?}");
    }

    #[test]
    fn implicit_lambda_arguments_hide_the_property_only_in_their_scope() {
        let fns = exports(
            "Map.kt",
            r#"val it: Long get() = System.nanoTime()
fun one(): Long = listOf(1L).map { it }.first()
fun two(): Long = listOf(1L).map { it }.first() + it
fun three(): Long = run { it }
"#,
        );
        assert_eq!(fns[0].blocker, None, "{fns:?}");
        for f in &fns[1..] {
            assert!(
                f.blocker.as_deref().is_some_and(|b| b.contains("clock")),
                "{fns:?}"
            );
        }
    }

    #[test]
    fn standard_repeat_binds_its_index_but_custom_repeat_does_not() {
        for (declaration, stateful) in [
            ("", false),
            (
                "private fun repeat(n: Int, block: () -> Unit) { block() }",
                true,
            ),
            ("import custom.repeat", true),
        ] {
            let src = format!(
                "{declaration}\nvar it = 10\nfun total(n: Int): Int {{ var sum = 0; repeat(n) {{ sum += it }}; return sum }}"
            );
            let fns = exports("Sum.kt", &src);
            let total = fns.iter().find(|f| f.name == "total").unwrap();
            assert_eq!(
                total
                    .blocker
                    .as_deref()
                    .is_some_and(super::super::holds_state),
                stateful,
                "{src}: {fns:?}"
            );
        }
    }

    #[test]
    fn custom_map_with_no_lambda_argument_cannot_hide_global_it() {
        let fns = exports(
            "Outer.kt",
            r#"var it: Long = 0
private fun map(block: () -> Long): Long = block()
fun read(): Long = map { it }
fun local(values: List<Long>): Long = values.map { it }.first()
"#,
        );
        let read = fns.iter().find(|f| f.name == "read").unwrap();
        assert!(
            read.blocker
                .as_deref()
                .is_some_and(super::super::holds_state),
            "{fns:?}"
        );
        assert_eq!(
            fns.iter().find(|f| f.name == "local").unwrap().blocker,
            None,
            "{fns:?}"
        );
    }

    #[test]
    fn platform_aliases_follow_lexical_bindings_in_calls_and_effects() {
        let source = r#"import java.lang.System as Env
object Stub {
    fun getenv(key: String): String = key
}
fun local(key: String): String { val Env = Stub; return Env.getenv(key) }
fun global(key: String): String = Env.getenv(key)
"#;
        let fns = exports("Env.kt", source);
        assert_eq!(fns[0].blocker, None, "{fns:?}");
        assert_eq!(fns[0].calls, ["Env.getenv"]);
        assert_eq!(fns[1].calls, ["System.getenv"]);
        assert!(
            fns[1]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("environment"))
        );
        let mut facts = FileFacts::default();
        crate::lang::effects::scan_risks(crate::lang::Lang::Kotlin, source, &mut facts);
        assert_eq!(facts.risks.get(&Risk::SharedState), Some(&vec![6]));
    }

    #[test]
    fn tests_suffix_marks_a_kotlin_file_as_test() {
        let root = crate::app::temp_dir("kotlin-tests-suffix").unwrap();
        std::fs::create_dir_all(root.join("src/main/kotlin/demo")).unwrap();
        for name in ["Greeting.kt", "GreetingTest.kt", "GreetingTests.kt"] {
            std::fs::write(
                root.join("src/main/kotlin/demo").join(name),
                "fun greet() {}",
            )
            .unwrap();
        }
        let ws = discover(&root).unwrap();
        let kind = |name: &str| {
            ws.files
                .iter()
                .find(|f| f.path.ends_with(name))
                .map(|f| f.kind)
        };
        assert_eq!(kind("Greeting.kt"), Some(FileKind::Source));
        assert_eq!(kind("GreetingTest.kt"), Some(FileKind::Test));
        assert_eq!(kind("GreetingTests.kt"), Some(FileKind::Test));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kmp_source_roots_and_test_directories_are_detected() {
        let root = crate::app::temp_dir("kotlin-kmp-discover").unwrap();
        std::fs::write(root.join("build.gradle.kts"), "").unwrap();
        std::fs::create_dir_all(root.join("src/commonMain/kotlin/demo")).unwrap();
        std::fs::create_dir_all(root.join("src/commonMain/kotlin/mysrc/commonTest")).unwrap();
        std::fs::create_dir_all(root.join("src/commonTest/kotlin/demo")).unwrap();
        std::fs::create_dir_all(root.join("src/jvmTest/kotlin/demo")).unwrap();
        std::fs::write(root.join("src/commonMain/kotlin/demo/App.kt"), "fun a() {}").unwrap();
        std::fs::write(
            root.join("src/commonMain/kotlin/mysrc/commonTest/Prod.kt"),
            "fun d() {}",
        )
        .unwrap();
        std::fs::write(
            root.join("src/commonTest/kotlin/demo/Helper.kt"),
            "fun b() {}",
        )
        .unwrap();
        std::fs::write(root.join("src/jvmTest/kotlin/demo/Spec.kt"), "fun c() {}").unwrap();
        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ws.packages[0].src_root, "src/commonMain/kotlin");
        let kind = |name: &str| {
            ws.files
                .iter()
                .find(|f| f.path.ends_with(name))
                .map(|f| f.kind)
        };
        assert_eq!(kind("App.kt"), Some(FileKind::Source));
        assert_eq!(kind("Prod.kt"), Some(FileKind::Source));
        assert_eq!(kind("Helper.kt"), Some(FileKind::Test));
        assert_eq!(kind("Spec.kt"), Some(FileKind::Test));
    }

    #[test]
    fn discover_synthesizes_root_package_and_deduplicates_merged_deps() {
        let root = crate::app::temp_dir("kotlin-root-and-dedup").unwrap();
        std::fs::create_dir_all(root.join("sub/src/main/kotlin")).unwrap();
        std::fs::write(
            root.join("sub/build.gradle.kts"),
            "dependencies {\n    implementation(\"org.slf4j:slf4j-api:2.0.12\")\n    testImplementation(\"org.junit.jupiter:junit-jupiter:5.10.2\")\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("sub/build.gradle"),
            "dependencies {\n    implementation 'org.slf4j:slf4j-api:2.0.12'\n    implementation 'com.google.guava:guava:33.0.0-jre'\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("sub/src/main/kotlin/Sub.kt"), "fun sub() = 1\n").unwrap();
        std::fs::write(root.join("Main.kt"), "fun main() = 2\n").unwrap();

        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(ws.packages.len(), 2);
        let root_idx = ws.packages.iter().position(|p| p.dir.is_empty()).unwrap();
        let sub_idx = ws.packages.iter().position(|p| p.dir == "sub").unwrap();
        assert_eq!(
            ws.files
                .iter()
                .find(|f| f.path == "Main.kt")
                .unwrap()
                .package,
            root_idx
        );
        assert_eq!(
            ws.files
                .iter()
                .find(|f| f.path == "sub/src/main/kotlin/Sub.kt")
                .unwrap()
                .package,
            sub_idx
        );
        assert_eq!(
            ws.packages[sub_idx]
                .deps
                .iter()
                .filter(|d| d.as_str() == "org.slf4j:slf4j-api")
                .count(),
            1
        );
        assert!(
            ws.packages[sub_idx]
                .deps
                .contains(&"com.google.guava:guava".to_string())
        );
        assert_eq!(
            ws.packages[sub_idx]
                .dev_deps
                .iter()
                .filter(|d| d.as_str() == "org.junit.jupiter:junit-jupiter")
                .count(),
            1
        );
    }

    #[test]
    fn exports_strips_only_one_kt_extension() {
        let fns = exports("foo.kt.kt", "fun hi(): Int = 1\n");
        assert_eq!(fns.len(), 1);
        assert_eq!(fns[0].prototype.as_deref(), Some("Foo.ktKt.hi()"));
    }
}
