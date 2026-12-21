//! Java: Maven and Gradle modules, imports, risks, the artifact-to-crate table, and `public
//! static` methods of public classes with Java types mapped into the TS-like type dialect.
//! A unit is a package (a folder).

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
    tree_sitter_java::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    "target",
    "build",
    "out",
    ".gradle",
    ".idea",
    "node_modules",
    "bin",
];

// ---- discovery -------------------------------------------------------------------------------

/// `groupId:artifactId` of each `<dependency>` in a pom, or `group:name` of Gradle coordinates.
fn local_tag_name(s: &str) -> &str {
    s.rsplit_once(':').map_or(s, |(_, name)| name)
}

fn is_project_dep(stack: &[&str]) -> bool {
    matches!(
        stack,
        ["project", "dependencies", "dependency"] | ["dependencies", "dependency"]
    )
}

fn parse_pom(text: &str) -> (Option<String>, Vec<String>, Vec<String>) {
    let pom = syntax::without_xml_comments(super::without_bom(text));
    let (mut deps, mut dev) = (Vec::new(), Vec::new());
    let mut project_artifact = None;
    let mut stack: Vec<&str> = Vec::new();
    let (mut group, mut artifact, mut scope) = (String::new(), String::new(), String::new());
    let mut pos = 0;

    while let Some(rel_lt) = pom[pos..].find('<') {
        let lt = pos + rel_lt;
        let body = pom[pos..lt].trim();
        if !body.is_empty() {
            if project_artifact.is_none()
                && matches!(stack.as_slice(), ["project", "artifactId"] | ["artifactId"])
            {
                project_artifact = Some(body.to_string());
            } else if stack.len() >= 2 && is_project_dep(&stack[..stack.len() - 1]) {
                match stack.last().copied() {
                    Some("groupId") => group = body.to_string(),
                    Some("artifactId") => artifact = body.to_string(),
                    Some("scope") => scope = body.to_string(),
                    _ => {}
                }
            }
        }
        if pom[lt..].starts_with("<![CDATA[") {
            let Some(end) = pom[lt + 9..].find("]]>") else {
                break;
            };
            pos = lt + 9 + end + 3;
            continue;
        }
        let Some(rel_gt) = pom[lt + 1..].find('>') else {
            break;
        };
        pos = lt + 1 + rel_gt + 1;
        let tag = pom[lt + 1..lt + 1 + rel_gt].trim();
        if tag.starts_with(['?', '!']) {
            continue;
        }
        if let Some(close) = tag.strip_prefix('/') {
            let name = local_tag_name(close.trim());
            if name == "dependency" && is_project_dep(&stack) {
                if !group.is_empty() && !artifact.is_empty() {
                    let dep = format!("{group}:{artifact}");
                    if scope == "test" {
                        dev.push(dep);
                    } else {
                        deps.push(dep);
                    }
                }
                group.clear();
                artifact.clear();
                scope.clear();
            }
            if let Some(idx) = stack.iter().rposition(|t| *t == name) {
                stack.truncate(idx);
            }
        } else if !tag.ends_with('/') {
            let name = local_tag_name(tag.split(char::is_whitespace).next().unwrap_or(""));
            if !name.is_empty() {
                stack.push(name);
                if is_project_dep(&stack) {
                    group.clear();
                    artifact.clear();
                    scope.clear();
                }
            }
        }
    }
    (project_artifact, deps, dev)
}

/// Comments do not count: a commented-out `<dependency>` or `implementation("a:b:1")` is not one
/// the project declares.
pub(crate) fn dependencies(text: &str) -> (Vec<String>, Vec<String>) {
    let text = super::without_bom(text);
    let (_, mut deps, mut dev) = parse_pom(text);
    static GRADLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"\b(implementation|api|compile|compileOnly|compileOnlyApi|runtimeOnly|testImplementation|testCompile|testCompileOnly|testRuntimeOnly|androidTestImplementation)\s*(?:\(?\s*['"]([^:'"\s]+:[^:'"\s]+)|\(([^()]*)\))"#).expect("valid Gradle dependency pattern")
    });
    let clean = syntax::without_slash_comments(text);
    let code = super::effects::blank(super::Lang::Java, &clean);
    // A constraint pins a version only if some other declaration brings in the module.
    static BLOCK: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\bconstraints\s*\{").unwrap());
    let mut excluded = Vec::new();
    let mut end = 0;
    for block in BLOCK.find_iter(&code) {
        if block.start() < end {
            continue;
        }
        let mut depth = 1;
        end = code.len();
        for (offset, b) in code.as_bytes()[block.end()..].iter().enumerate() {
            match b {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => continue,
            }
            if depth == 0 {
                end = block.end() + offset + 1;
                break;
            }
        }
        excluded.push(block.start()..end);
    }
    static ARG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"^\s*(group|name)\s*[:=]\s*(?:"([^"$\s]+)"|'([^'$\s]+)')\s*$"#).unwrap()
    });
    for c in GRADLE.captures_iter(&clean) {
        let at = c.get(0).expect("full match").start();
        if code.as_bytes()[at] == b' '
            || excluded
                .get(excluded.partition_point(|r| r.end <= at))
                .is_some_and(|r| r.contains(&at))
        {
            continue;
        }
        let kind = &c[1];
        let name = if let Some(coordinates) = c.get(2) {
            coordinates.as_str().to_owned()
        } else {
            let (mut group, mut artifact) = (None, None);
            for part in c[3].split(',') {
                let Some(arg) = ARG.captures(part) else {
                    continue;
                };
                let value = arg.get(2).or_else(|| arg.get(3)).map(|m| m.as_str());
                if &arg[1] == "group" {
                    group = value;
                } else {
                    artifact = value;
                }
            }
            let (Some(g), Some(a)) = (group, artifact) else {
                continue;
            };
            format!("{g}:{a}")
        };
        if kind.starts_with("test") || kind.starts_with("androidTest") {
            dev.push(name);
        } else {
            deps.push(name);
        }
    }
    (deps, dev)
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
        if matches!(name, "pom.xml" | "build.gradle" | "build.gradle.kts") {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let (artifact, deps, dev) = if name == "pom.xml" {
                parse_pom(&text)
            } else {
                let (deps, dev) = dependencies(&text);
                (None, deps, dev)
            };
            packages.push(Package {
                name: artifact.unwrap_or_else(|| {
                    if dir.is_empty() {
                        root.file_name()
                            .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
                    } else {
                        dir.clone()
                    }
                }),
                src_root: if root.join(&dir).join("src/main/java").is_dir() {
                    join(&dir, "src/main/java")
                } else {
                    dir.clone()
                },
                dir,
                deps,
                dev_deps: dev,
                namespaces: Vec::new(),
            });
        } else if name.ends_with(".java") {
            let is_test = rel.contains("src/test/")
                || name.ends_with("Test.java")
                || name.ends_with("Tests.java")
                || name.ends_with("IT.java");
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
    let unowned_source = files
        .iter()
        .any(|(path, _)| !packages.iter().any(|p| owns_source(p, path)));
    if packages.is_empty() || unowned_source {
        packages.push(Package {
            name: root
                .file_name()
                .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned()),
            dir: String::new(),
            src_root: if root.join("src/main/java").is_dir() {
                "src/main/java".into()
            } else if root.join("src").is_dir() {
                "src".into()
            } else {
                String::new()
            },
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
                .filter(|(_, p)| owns_source(p, &path))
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

fn owns_source(package: &Package, path: &str) -> bool {
    package.dir.is_empty() || Path::new(path).starts_with(&package.dir)
}

fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}

// ---- risks and imports -----------------------------------------------------------------------

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Java),
        ..FileFacts::default()
    };
    let Some(tree) = syntax::parse(&language(), source) else {
        return facts;
    };
    let root = tree.root_node();
    let static_compile = named_children(root)
        .into_iter()
        .filter(|n| n.kind() == "import_declaration")
        .any(|n| {
            matches!(
                text(n, source)
                    .split_whitespace()
                    .collect::<String>()
                    .as_str(),
                "importstaticjava.util.regex.Pattern.compile;"
                    | "importstaticjava.util.regex.Pattern.*;"
            )
        });
    facts.parse_errors = usize::from(root.has_error());
    let add = |facts: &mut FileFacts, risk: Risk, node: Node| {
        facts
            .risks
            .entry(risk)
            .or_default()
            .push(syntax::line(node))
    };
    syntax::walk(root, |node| match node.kind() {
        "import_declaration" => {
            let spec = import_spec(node, source);
            match spec.as_str() {
                s if s.starts_with("java.lang.reflect") => add(&mut facts, Risk::Reflection, node),
                s if s.starts_with("java.util.concurrent") => {
                    add(&mut facts, Risk::Concurrency, node)
                }
                s if s.starts_with("java.util.regex") => add(&mut facts, Risk::RegexSyntax, node),
                "java.util.HashMap" | "java.util.HashSet" => {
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
        // `new HashMap<>()` however it was imported (`java.util.*`, a full name).
        "object_creation_expression"
            if node.child_by_field_name("type").is_some_and(|t| {
                // The name without its type arguments, then its last path component: the dots of
                // `HashMap<String, java.lang.Integer>` are not part of the name.
                terminal_type_identifier(t)
                    .is_some_and(|t| matches!(text(t, source), "HashMap" | "HashSet" | "Hashtable"))
            }) =>
        {
            add(&mut facts, Risk::UnorderedIteration, node)
        }
        "synchronized_statement" => add(&mut facts, Risk::Concurrency, node),
        "modifiers"
            if text(node, source).contains("synchronized")
                || text(node, source).contains("volatile") =>
        {
            add(&mut facts, Risk::Concurrency, node)
        }
        "null_literal" => add(&mut facts, Risk::NullReferences, node),
        "instanceof_expression" | "cast_expression" => add(&mut facts, Risk::DynamicTyping, node),
        "lambda_expression" | "method_reference" => add(&mut facts, Risk::Callbacks, node),
        "throw_statement" | "try_statement" | "catch_clause" => {
            add(&mut facts, Risk::Exceptions, node)
        }
        "superclass" | "super_interfaces" => add(&mut facts, Risk::ClassInheritance, node),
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
        "method_invocation" => {
            let name = node
                .child_by_field_name("name")
                .map_or("", |n| text(n, source));
            match name {
                "substring" | "charAt" | "indexOf" | "lastIndexOf" | "codePointAt" | "length" => {
                    add(&mut facts, Risk::StringOffsets, node)
                }
                "getClass" | "forName" | "getDeclaredMethod" | "invoke" | "newInstance" => {
                    add(&mut facts, Risk::Reflection, node)
                }
                "compile"
                    if !node
                        .child_by_field_name("object")
                        .map_or(static_compile, |n| {
                            matches!(text(n, source), "Pattern" | "java.util.regex.Pattern")
                        }) => {}
                "matches" | "replaceAll" | "replaceFirst" | "split" | "compile" => {
                    // Java regex is close to the `regex` crate; lookaround and backreferences are not.
                    let pattern = node
                        .child_by_field_name("arguments")
                        .and_then(|a| named_children(a).into_iter().next())
                        .map(|a| text(a, source).to_string());
                    // `"[" + chars + "]"` starts with a quote, but it is not a literal.
                    let literal = node
                        .child_by_field_name("arguments")
                        .and_then(|a| named_children(a).into_iter().next())
                        .is_some_and(|a| a.kind() == "string_literal");
                    match pattern {
                        Some(p) if literal => {
                            let unescaped = p.trim_matches('"').replace("\\\\", "\\");
                            if regex_needs_fancy(&unescaped, "")
                                || crate::risks::regex_classes_differ(&unescaped)
                            {
                                add(&mut facts, Risk::RegexSyntax, node);
                            }
                        }
                        _ => add(&mut facts, Risk::DynamicRegex, node),
                    }
                }
                "hashCode" => add(&mut facts, Risk::IntegerSemantics, node),
                _ => {}
            }
            if unordered_factory(node, source, name) {
                add(&mut facts, Risk::UnorderedIteration, node);
            }
            let owner = match node.child_by_field_name("object") {
                None => Some("Self".to_string()),
                Some(o) if matches!(o.kind(), "identifier" | "field_access") => {
                    Some(text(o, source).split_whitespace().collect())
                }
                Some(_) => None,
            };
            if owner.is_some_and(|o| super::is_singleton_call(&format!("{o}.{name}"))) {
                add(&mut facts, Risk::AppState, node);
            }
        }
        "field_declaration" if is_static_mutable(node, source) => {
            add(&mut facts, Risk::AppState, node)
        }
        "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
            facts.loops += 1
        }
        _ => {}
    });
    facts
}

fn terminal_type_identifier(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "type_identifier" => Some(node),
        "generic_type" | "scoped_type_identifier" => named_children(node)
            .into_iter()
            .rev()
            .find(|child| {
                matches!(
                    child.kind(),
                    "type_identifier" | "generic_type" | "scoped_type_identifier"
                )
            })
            .and_then(terminal_type_identifier),
        _ => None,
    }
}

/// The first file (by path) of every folder, worked out once for a run: without it every
/// `import a.b.*` and every import that names no file scans every path of the workspace.
pub struct DirIndex<'a>(pub(super) HashMap<&'a str, (&'a str, usize)>);

impl<'a> DirIndex<'a> {
    pub fn new(index: &HashMap<&'a str, usize>) -> Self {
        let mut first: HashMap<&str, (&str, usize)> = HashMap::new();
        for (&f, &i) in index {
            if let Some((d, _)) = f.rsplit_once('/') {
                let slot = first.entry(d).or_insert((f, i));
                if f < slot.0 {
                    *slot = (f, i);
                }
            }
        }
        Self(first)
    }
}

pub fn resolve(
    spec: &str,
    index: &HashMap<&str, usize>,
    ws: &Workspace,
    dirs: &DirIndex,
) -> super::Resolution {
    let first = spec.split('.').next().unwrap_or("");
    if matches!(first, "java" | "javax" | "jdk" | "sun") || spec.starts_with("com.sun.") {
        return super::Resolution::Stdlib;
    }
    let path = spec.strip_suffix(".*").unwrap_or(spec).replace('.', "/");
    for (package, p) in ws.packages.iter().enumerate() {
        // A root package can contain nested builds whose files belong to those builds.
        let owns_candidate = |i: usize| {
            !p.dir.is_empty()
                || ws.packages.len() == 1
                || ws.files.get(i).is_some_and(|file| file.package == package)
        };
        // `import a.b.C` names a file; `import a.b.*` a folder.
        let file = join(&p.src_root, &format!("{path}.java"));
        if let Some(&i) = index.get(file.as_str())
            && owns_candidate(i)
        {
            return super::Resolution::File(i);
        }
        let dir = join(&p.src_root, &path);
        if let Some(&(_, i)) = dirs.0.get(dir.as_str())
            && owns_candidate(i)
        {
            return super::Resolution::File(i);
        }
    }
    // The table's Java rows are keyed by import prefix (`com.google.common` for Guava), so the
    // longest configured prefix is the library; two bare segments (`com.google`) name nothing.
    // `lang/kotlin.rs` already resolves this way.
    let external = crate::crates::longest_prefix("java", spec)
        .map(str::to_string)
        .unwrap_or_else(|| spec.split('.').take(2).collect::<Vec<_>>().join("."));
    super::Resolution::External(external)
}

/// Rust counterparts of common Java libraries, by import prefix or Maven coordinates.
pub fn lookup(name: &str) -> Option<CrateMatch> {
    let key = name.split(':').next().unwrap_or(name);
    crate::crates::find("java", key)
}

// ---- exports ---------------------------------------------------------------------------------

fn strip_kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(kw)?;
    if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// A Java type in the TS-like dialect (return position), or why the bridge cannot carry it.
pub fn java_to_ts(t: &str) -> Result<String, String> {
    java_to_ts_inner(t, false)
}

/// A Java parameter type in the TS-like dialect: covariant `? extends T` wildcards read as `T`.
pub fn java_to_ts_param(t: &str) -> Result<String, String> {
    java_to_ts_inner(t, true)
}

fn java_to_ts_inner(t: &str, in_param: bool) -> Result<String, String> {
    // A comment can contain punctuation, including a generic delimiter or a dot.
    // Blank it before splitting the signature, without joining separate identifiers.
    let blanked;
    let t = if t.contains('/') {
        blanked = super::effects::blank(super::Lang::Java, t);
        blanked.trim()
    } else {
        t.trim()
    };
    if let Some(rest) = t.strip_prefix('?') {
        let rest = rest.trim();
        if rest.is_empty() {
            return Err("takes or returns `Object`: values of any type".into());
        }
        if in_param
            && let Some(bound) = strip_kw(rest, "extends")
            && !bound.is_empty()
            && !bound.contains('&')
        {
            return java_to_ts_inner(bound, true);
        }
        return Err(format!("uses a wildcard `{t}`"));
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return java_to_ts_inner(inner, in_param).map(|i| list_of(&i));
    }
    let (head, args) = match t.find('<') {
        Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1])),
        _ => (t, Vec::new()),
    };
    let qualified = head.trim();
    let head = qualified.rsplit('.').next().unwrap_or(qualified).trim();
    // A name written in full maps as the JDK type only under that type's package:
    // `com.acme.String` is the project's own class, like `com.acme.Set` below.
    if let Some(package) = jdk_package(head)
        && !in_package(qualified, package)
    {
        return Err(super::uses_class(head));
    }
    let arg = |i: usize| -> Result<String, String> {
        args.get(i).map_or_else(
            || Err(format!("raw `{head}`")),
            |a| java_to_ts_inner(a, in_param),
        )
    };
    Ok(match head {
        "String" | "CharSequence" => "string".into(),
        "int" | "long" | "short" | "byte" | "Integer" | "Long" | "Short" | "Byte" => "int".into(),
        "double" | "float" | "Double" | "Float" => "number".into(),
        "boolean" | "Boolean" => "boolean".into(),
        "void" | "Void" => "void".into(),
        "List" | "ArrayList" | "Collection" | "Iterable" | "LinkedList" => list_of(&arg(0)?),
        "SortedSet" | "NavigableSet" | "TreeSet" | "LinkedHashSet" if jdk_set(qualified) => {
            list_of(&arg(0)?)
        }
        "Map" | "LinkedHashMap" | "TreeMap" | "HashMap" => {
            if arg(0)? != "string" {
                return Err(format!("`{t}`: JSON object keys are strings"));
            }
            format!("Record<string, {}>", arg(1)?)
        }
        "Optional" => format!("{} | undefined", arg(0)?),
        "OptionalInt" | "OptionalLong" => "int | undefined".into(),
        "OptionalDouble" => "number | undefined".into(),
        "char" | "Character" => return Err("uses `char`, a UTF-16 code unit".into()),
        "Object" => return Err("takes or returns `Object`: values of any type".into()),
        "Set" | "HashSet" if jdk_set(qualified) => {
            return Err(format!("uses `{head}`, an unordered collection"));
        }
        "UnaryOperator" | "BinaryOperator" | "BiConsumer" | "BiPredicate"
            if qualified == head
                || qualified
                    .split('.')
                    .map(str::trim)
                    .eq(["java", "util", "function", head]) =>
        {
            return Err(FUNCTION_REASON.into());
        }
        "Function" | "BiFunction" | "Supplier" | "Consumer" | "Predicate" | "Runnable"
        | "Callable" | "Comparator" => {
            return Err(FUNCTION_REASON.into());
        }
        "Stream" | "Iterator" | "IntStream" => {
            return Err(format!("uses `{head}`, a lazy sequence"));
        }
        "BigDecimal" | "BigInteger" if jdk_math(qualified) => {
            return Err(jdk_value(head));
        }
        other => return Err(super::uses_class(other)),
    })
}

fn list_of(inner: &str) -> String {
    if inner.contains(' ') {
        format!("({inner})[]")
    } else {
        format!("{inner}[]")
    }
}

/// Why a method that takes or returns `java.math.BigDecimal` or `BigInteger` stays in Java. The
/// value is immutable and owns no app state, so unlike [`super::uses_class`] the reason is not
/// passed on to callers: a seam that hands the value over as its `toString()` text (which
/// `new BigDecimal(String)` reads back with the same scale) can be bridged.
pub const JDK_VALUE_PREFIX: &str = "uses `java.math.";

const FUNCTION_REASON: &str = "takes or returns a function";

fn jdk_value(head: &str) -> String {
    format!(
        "{JDK_VALUE_PREFIX}{head}`, an immutable JDK value: bridge a `public static` seam that takes and \
         returns its `toString()` text"
    )
}

/// The package of a JDK type that `java_to_ts_inner` maps to a JSON type. Types it refuses
/// anyway (`Object`, callbacks, streams) are not listed, so their reason stays the same when
/// written in full, and sets and `BigDecimal` keep their own checks (`jdk_set`, `jdk_math`).
fn jdk_package(head: &str) -> Option<&'static [&'static str]> {
    match head {
        "String" | "CharSequence" | "Integer" | "Long" | "Short" | "Byte" | "Double" | "Float"
        | "Boolean" | "Void" | "Iterable" => Some(&["java", "lang"]),
        "List" | "ArrayList" | "Collection" | "LinkedList" | "Map" | "LinkedHashMap"
        | "TreeMap" | "HashMap" | "Optional" | "OptionalInt" | "OptionalLong"
        | "OptionalDouble" => Some(&["java", "util"]),
        _ => None,
    }
}

/// Check each package identifier, ignoring trivia only at its edges.
fn in_package(qualified: &str, package: &[&str]) -> bool {
    qualified
        .rsplit_once('.')
        .is_none_or(|(prefix, _)| prefix.split('.').map(str::trim).eq(package.iter().copied()))
}

/// Whether a `BigDecimal` or `BigInteger` is the JDK's: unqualified, or under `java.math`.
/// `com.acme.BigDecimal` is the project's own class.
fn jdk_math(qualified: &str) -> bool {
    in_package(qualified, &["java", "math"])
}

/// A callback or immutable JDK value keeps this method in Java, but a separate state
/// dependency must still be visible to its callers.
fn yields_to_state(reason: &str) -> bool {
    reason == FUNCTION_REASON || reason.starts_with(JDK_VALUE_PREFIX)
}

/// Records the first blocker unless a later state dependency must propagate to callers.
fn keep_reason(blocker: &mut Option<String>, reason: String) {
    match blocker {
        None => *blocker = Some(reason),
        Some(b) if yields_to_state(b) && super::holds_state(&reason) => *b = reason,
        Some(_) => {}
    }
}

/// Whether a non-wildcard import names a class called `name` from a package other than
/// `java.math` (`import com.acme.BigDecimal;`), so the bare name is the project's class.
fn imports_own_class(imports: &[(String, bool)], name: &str) -> bool {
    let has_single_type_import = imports.iter().any(|(path, is_static)| {
        !*is_static && path.rsplit('.').next().is_some_and(|class| class == name)
    });
    imports.iter().any(|(path, is_static)| {
        path.rsplit_once('.').is_some_and(|(package, class)| {
            class == name && package != "java.math" && (!*is_static || !has_single_type_import)
        })
    })
}

/// The imported name, built from the identifier tokens so whitespace and comments between
/// them do not become part of the specifier.
fn import_spec(node: Node<'_>, source: &str) -> String {
    let mut parts = Vec::new();
    let mut wildcard = false;
    syntax::walk(node, |part| match part.kind() {
        "identifier" => parts.push(text(part, source)),
        "asterisk" => wildcard = true,
        _ => {}
    });
    let mut spec = parts.join(".");
    if wildcard {
        spec.push_str(".*");
    }
    spec
}

fn imported_names(root: Node<'_>, source: &str) -> Vec<(String, bool)> {
    named_children(root)
        .into_iter()
        .filter(|node| node.kind() == "import_declaration")
        .filter(|declaration| {
            !named_children(*declaration)
                .iter()
                .any(|node| node.kind() == "asterisk")
        })
        .filter_map(|declaration| {
            let is_static = {
                let mut cursor = declaration.walk();
                declaration
                    .children(&mut cursor)
                    .any(|node| node.kind() == "static")
            };
            let name = named_children(declaration)
                .into_iter()
                .find(|node| node.kind() == "scoped_identifier")?;
            Some((name, is_static))
        })
        .map(|(name, is_static)| {
            let mut parts = Vec::new();
            syntax::walk(name, |node| {
                if node.kind() == "identifier" {
                    parts.push(text(node, source));
                }
            });
            (parts.join("."), is_static)
        })
        .collect()
}

fn signature_uses_unqualified(node: Node<'_>, source: &str, name: &str) -> bool {
    let Some(ty) = node.child_by_field_name("type") else {
        return false;
    };
    let mut found = false;
    syntax::walk(ty, |node| {
        if node.kind() == "type_identifier"
            && text(node, source) == name
            && node
                .parent()
                .is_none_or(|parent| parent.kind() != "scoped_type_identifier")
        {
            found = true;
        }
    });
    found
}

/// Whether a set type is the JDK's: unqualified, or under `java.util`. `com.acme.Set` is the
/// project's own class.
fn jdk_set(qualified: &str) -> bool {
    in_package(qualified, &["java", "util"])
}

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

/// The `package` of a Java file.
pub fn package_name(source: &str) -> Option<String> {
    let tree = syntax::parse(&language(), source)?;
    package_name_in(tree.root_node(), source)
}

fn package_name_in(root: Node<'_>, source: &str) -> Option<String> {
    let declaration = named_children(root)
        .into_iter()
        .find(|node| node.kind() == "package_declaration")?;
    let name = named_children(declaration)
        .into_iter()
        .find(|node| matches!(node.kind(), "identifier" | "scoped_identifier"))?;
    let mut components = Vec::new();
    syntax::walk(name, |node| {
        if node.kind() == "identifier" {
            components.push(text(node, source));
        }
    });
    Some(components.join("."))
}

fn static_names(root: Node, source: &str) -> Vec<(String, String)> {
    let mut names = Vec::new();
    for import in named_children(root) {
        if import.kind() != "import_declaration" {
            continue;
        }
        let mut cursor = import.walk();
        if !import.children(&mut cursor).any(|n| n.kind() == "static")
            || named_children(import)
                .iter()
                .any(|n| n.kind() == "asterisk")
        {
            continue;
        }
        let mut parts = Vec::new();
        syntax::walk(import, |node| {
            if node.kind() == "identifier" {
                parts.push(text(node, source));
            }
        });
        if !super::effects::is_platform_jvm_path(&parts.join(".")) {
            continue;
        }
        if let [.., class, member] = parts.as_slice() {
            let target = if matches!(*class, "Arrays" | "Collections") {
                parts.join(".")
            } else {
                format!("{class}.{member}")
            };
            names.push((member.to_string(), target));
        }
    }
    names
}

pub(super) fn static_import_aliases(source: &str) -> Vec<(String, String)> {
    syntax::parse(&language(), source)
        .map_or_else(Vec::new, |tree| static_names(tree.root_node(), source))
}

/// Resolve only bare invocations. A member declaration in the enclosing type
/// shadows a static import throughout that type, even before the declaration.
/// `code` is a source slice or its blanked, byte-aligned copy for risk scanning.
pub(super) fn resolve_static_calls(source: &str, code: &str) -> String {
    if !source.contains("import") || !source.contains("static") {
        return code.to_owned();
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return code.to_owned();
    };
    resolve_static_calls_in(tree.root_node(), source, code).unwrap_or_else(|| code.to_owned())
}

fn resolve_static_calls_in(root: Node, source: &str, code: &str) -> Option<String> {
    let aliases: HashMap<_, _> = static_names(root, source).into_iter().collect();
    if aliases.is_empty() {
        return None;
    }
    let start = if code.len() == source.len() {
        0
    } else if let Some(at) = source.find(code) {
        at
    } else {
        return Some(super::effects::expand_aliases(code, &[], &aliases));
    };
    let mut declarations = Vec::new();
    syntax::walk(root, |node| {
        if node.kind() == "method_declaration"
            && let Some(name) = node.child_by_field_name("name")
            && let Some(body) = node.parent()
            && aliases.contains_key(text(name, source))
        {
            declarations.push((text(name, source), body.byte_range()));
        }
    });
    // A same-file superclass contributes its accessible methods to the
    // subclass's scope. Follow the chain without assuming an external class
    // declares a method simply because its name resembles a local class.
    let package = package_name_in(root, source);
    let classes: HashMap<_, _> = named_children(root)
        .into_iter()
        .filter(|c| c.kind() == "class_declaration")
        .filter_map(|c| Some((text(c.child_by_field_name("name")?, source), c)))
        .collect();
    for class in classes.values() {
        let Some(body) = class.child_by_field_name("body") else {
            continue;
        };
        let mut current = *class;
        let mut seen = std::collections::HashSet::new();
        while let Some(parent) = current.child_by_field_name("superclass") {
            let parent = text(parent, source).trim_start_matches("extends").trim();
            let parent = parent.split('<').next().unwrap_or(parent).trim();
            let name = package
                .as_ref()
                .and_then(|pkg| parent.strip_prefix(pkg.as_str()))
                .and_then(|tail| tail.strip_prefix('.'))
                .unwrap_or(parent);
            let Some(base) = classes.get(name) else {
                break;
            };
            if !seen.insert(name) {
                break;
            }
            current = *base;
            let Some(base_body) = base.child_by_field_name("body") else {
                break;
            };
            for method in named_children(base_body) {
                if method.kind() == "method_declaration"
                    && let Some(name) = method.child_by_field_name("name")
                    && aliases.contains_key(text(name, source))
                    && !named_children(method).iter().any(|m| {
                        m.kind() == "modifiers"
                            && text(*m, source).split_whitespace().any(|w| w == "private")
                    })
                {
                    declarations.push((text(name, source), body.byte_range()));
                }
            }
        }
    }
    let mut output = String::with_capacity(code.len());
    let mut last = 0;
    syntax::walk(root, |node| {
        if node.kind() != "method_invocation" || node.child_by_field_name("object").is_some() {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let local = text(name, source);
        if let Some(qualified) = aliases.get(local)
            && name.start_byte() >= start + last
            && name.end_byte() <= start + code.len()
            && !declarations
                .iter()
                .any(|(n, scope)| *n == local && scope.contains(&name.start_byte()))
        {
            output.push_str(&code[last..name.start_byte() - start]);
            output.push_str(qualified);
            last = name.end_byte() - start;
        }
    });
    if last == 0 {
        return None;
    }
    output.push_str(&code[last..]);
    Some(output)
}

/// Both parameter and return brackets can follow the name (`int a[]`, `int f()[]`).
fn declared_type(node: Node, source: &str, fallback: &str) -> String {
    let mut ty = node
        .child_by_field_name("type")
        .map_or(fallback, |t| text(t, source))
        .to_owned();
    if let Some(dims) = node.child_by_field_name("dimensions") {
        ty.extend(text(dims, source).chars().filter(|c| !c.is_whitespace()));
    }
    ty
}

/// `public static` methods of the file's public types: top-level classes, records, interfaces
/// and enums, plus the public types nested in them. `prototype` holds the declaring type's
/// fully qualified name and the signature: `com.x.Strings.slugify(String text)`.
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    if !path.ends_with(".java") {
        return Vec::new();
    }
    let Some(mut tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    // Reparse only if a call was qualified. Call dependencies, initializers and the
    // mutation list must see the same binding for an imported method.
    let resolved = resolve_static_calls_in(tree.root_node(), source, source);
    let source = resolved.as_deref().unwrap_or(source);
    if resolved.is_some() {
        let Some(updated) = syntax::parse(&language(), source) else {
            return Vec::new();
        };
        tree = updated;
    }
    let package = package_name_in(tree.root_node(), source);
    let imports = imported_names(tree.root_node(), source);
    let mut helpers = super::effects::JdkHelpers::default();
    for (path, is_static) in &imports {
        if !is_static {
            helpers.import(path);
        }
    }
    for node in named_children(tree.root_node()) {
        if node.kind() == "import_declaration"
            && named_children(node).iter().any(|n| n.kind() == "asterisk")
        {
            let mut parts = Vec::new();
            syntax::walk(node, |n| {
                if n.kind() == "identifier" {
                    parts.push(text(n, source));
                }
            });
            if parts == ["java", "util"] {
                helpers.import("java.util.*");
            }
        } else if let Some(name) = node.child_by_field_name("name") {
            helpers.import(&format!("local.{}", text(name, source)));
        }
    }
    let mut owners = HashMap::new();
    helpers.add_imports(&mut owners);
    let mut out = Vec::new();
    for node in named_children(tree.root_node()) {
        visit_type(
            path,
            source,
            JavaFile {
                package: package.as_deref(),
                imports: &imports,
                helpers: &owners,
            },
            node,
            &mut Vec::new(),
            false,
            &mut out,
        );
    }
    qualify_clashing_methods(&mut out);
    out
}

/// Resolve the bare wire key on both a single file and the complete package.
/// Always count the source method, even when a prior per-file pass qualified it.
pub(crate) fn qualify_clashing_methods(methods: &mut [ExportedFn]) {
    let mut bare = HashMap::new();
    for method in methods.iter() {
        *bare
            .entry(source_receiver(method).2.to_owned())
            .or_insert(0) += 1;
    }
    let mut counts = HashMap::new();
    for f in methods.iter_mut() {
        let (top, nested, name) = source_receiver(f);
        if !nested.is_empty() && bare[name] > 1 {
            let key = format!("{top}.{nested}.{name}");
            let reason =
                format!("nested method shares the dispatch name `{name}` with another method");
            f.name = key;
            f.blocker.get_or_insert(reason);
        }
        *counts.entry((f.file.clone(), f.name.clone())).or_insert(0) += 1;
    }
    for f in methods {
        if counts[&(f.file.clone(), f.name.clone())] > 1 {
            f.blocker = Some(super::OVERLOADED.into());
        }
    }
}

/// Whether a type declaration is public. A type inside an interface is public even when the
/// keyword is missing, because the language makes it so.
fn type_is_public(node: Node<'_>, source: &str, implicit_public: bool) -> bool {
    if implicit_public {
        return true;
    }
    named_children(node)
        .into_iter()
        .find(|c| c.kind() == "modifiers")
        .is_some_and(|m| text(m, source).split_whitespace().any(|w| w == "public"))
}

/// Each enclosing type contributes both its name and its field bindings.
/// A nested method can read a private static field of its enclosing class.
struct FieldScope {
    owner: String,
    declared: HashSet<String>,
    nested_types: HashSet<String>,
    stateful: HashSet<String>,
}

#[derive(Clone, Copy)]
struct JavaFile<'a> {
    package: Option<&'a str>,
    imports: &'a [(String, bool)],
    helpers: &'a HashMap<String, String>,
}

fn visit_type(
    path: &str,
    source: &str,
    file: JavaFile<'_>,
    node: Node<'_>,
    scopes: &mut Vec<FieldScope>,
    implicit_public: bool,
    out: &mut Vec<ExportedFn>,
) {
    let JavaFile {
        package,
        imports,
        helpers,
    } = file;
    if !matches!(
        node.kind(),
        "class_declaration" | "record_declaration" | "interface_declaration" | "enum_declaration"
    ) {
        return;
    }
    if !type_is_public(node, source, implicit_public) {
        return;
    }
    let Some(class_name) = node
        .child_by_field_name("name")
        .map(|n| text(n, source).to_string())
    else {
        return;
    };
    let qualified = match scopes.last() {
        Some(parent) => format!("{}.{class_name}", parent.owner),
        None => match package {
            Some(p) => format!("{p}.{class_name}"),
            None => class_name.clone(),
        },
    };
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let is_interface = node.kind() == "interface_declaration";
    let modifiers = |n: Node| {
        named_children(n)
            .into_iter()
            .find(|c| c.kind() == "modifiers")
            .map_or(String::new(), |m| text(m, source).to_string())
    };
    // An enum keeps its methods and nested types in one `enum_body_declarations` child, after
    // the constants and the `;` that ends them.
    let mut members = Vec::new();
    for child in named_children(body) {
        if child.kind() == "enum_body_declarations" {
            members.extend(named_children(child));
        } else {
            members.push(child);
        }
    }
    let declared = members
        .iter()
        .filter(|m| matches!(m.kind(), "field_declaration" | "constant_declaration"))
        .flat_map(|m| named_children(*m))
        .filter(|n| n.kind() == "variable_declarator")
        .filter_map(|n| n.child_by_field_name("name"))
        .map(|n| text(n, source).to_owned())
        .collect();
    scopes.push(FieldScope {
        owner: qualified.clone(),
        declared,
        nested_types: members
            .iter()
            .filter(|n| {
                matches!(
                    n.kind(),
                    "class_declaration"
                        | "interface_declaration"
                        | "record_declaration"
                        | "enum_declaration"
                )
            })
            .filter_map(|n| n.child_by_field_name("name"))
            .map(|n| text(n, source).to_owned())
            .collect(),
        stateful: static_mutable_fields(&members, source)
            .into_iter()
            .collect(),
    });
    mark_effectful_static_fields(&members, source, &class_name, scopes);
    for method in members {
        if matches!(
            method.kind(),
            "class_declaration"
                | "record_declaration"
                | "interface_declaration"
                | "enum_declaration"
        ) {
            // A type inside an interface is public implicitly; inside a class, record or enum
            // it needs the keyword.
            visit_type(path, source, file, method, scopes, is_interface, out);
            continue;
        }
        if method.kind() != "method_declaration" {
            continue;
        }
        let mods = modifiers(method);
        let words: Vec<&str> = mods.split_whitespace().collect();
        // Interface methods are public unless marked private; class methods must say public.
        let visible = words.contains(&"public") || (is_interface && !words.contains(&"private"));
        if !(visible && words.contains(&"static")) {
            continue;
        }
        let Some(name) = method
            .child_by_field_name("name")
            .map(|n| text(n, source).to_string())
        else {
            continue;
        };
        let mut blocker = None;
        if method.child_by_field_name("type_parameters").is_some() {
            blocker = Some("generic: erased types cannot be recovered".to_string());
        }
        let mut params = Vec::new();
        let mut signature = Vec::new();
        let mut unqualified_signature_types = Vec::new();
        if let Some(list) = method.child_by_field_name("parameters") {
            for p in named_children(list) {
                let (ty, pname) = match p.kind() {
                    "formal_parameter" => (
                        declared_type(p, source, ""),
                        p.child_by_field_name("name")
                            .map_or("", |n| text(n, source))
                            .to_string(),
                    ),
                    "spread_parameter" => {
                        blocker.get_or_insert_with(|| "is variadic".into());
                        continue;
                    }
                    _ => continue,
                };
                let ts_type = java_to_ts_param(&ty).unwrap_or_else(|reason| {
                    if let Some(name) = reason
                        .strip_prefix(JDK_VALUE_PREFIX)
                        .and_then(|r| r.split('`').next())
                        && signature_uses_unqualified(p, source, name)
                    {
                        unqualified_signature_types.push(name.to_owned());
                    }
                    keep_reason(&mut blocker, reason);
                    "unknown".into()
                });
                signature.push(format!("{ty} {pname}"));
                params.push(Param {
                    name: pname,
                    ts_type,
                    native_type: Some(ty),
                    ..Default::default()
                });
            }
        }
        let ret = declared_type(method, source, "void");
        let returns = java_to_ts(&ret).unwrap_or_else(|reason| {
            if let Some(name) = reason
                .strip_prefix(JDK_VALUE_PREFIX)
                .and_then(|r| r.split('`').next())
                && signature_uses_unqualified(method, source, name)
            {
                unqualified_signature_types.push(name.to_owned());
            }
            keep_reason(&mut blocker, reason);
            "unknown".into()
        });
        if let Some(name) = unqualified_signature_types
            .iter()
            .find(|name| imports_own_class(imports, name))
        {
            keep_reason(&mut blocker, super::uses_class(name));
        }
        let calls = method
            .child_by_field_name("body")
            .map_or_else(Vec::new, |body| calls(body, source, &class_name));
        // A port would read the machine it runs on, not the one the original ran on, so a
        // method that reads the clock or the default locale stays here (issue #745, after its
        // first part landed in 36c426e).
        if blocker.as_deref().is_none_or(yields_to_state) {
            let state = super::reads_clock(&calls)
                .or_else(|| super::reads_default_locale(&calls))
                .or_else(|| super::reads_singleton(&calls))
                .or_else(|| reads_static_field(method, source, scopes));
            if state.is_some() {
                blocker = state;
            }
        }
        if blocker.is_none() {
            let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
            blocker =
                super::effects::function_reason(super::Lang::Java, &names, text(method, source));
        }
        if scopes
            .iter()
            .any(|scope| scope.owner.rsplit('.').next() == Some("rustanything"))
            || params.iter().any(|p| p.name == "rustanything")
        {
            blocker.get_or_insert_with(|| {
                "shadows the generated Java runtime package `rustanything`".to_owned()
            });
        }
        let code = text(method, source);
        let locals = std::cell::OnceCell::new();
        let observed = super::effects::expand_visible_aliases(code, helpers, |owner, offset| {
            !scopes
                .iter()
                .any(|s| s.declared.contains(owner) || s.nested_types.contains(owner))
                && !locals
                    .get_or_init(|| java_locals(method, source))
                    .iter()
                    .any(|(name, scope)| {
                        *name == owner && scope.contains(&(method.start_byte() + offset))
                    })
        });
        let (mutates, prints) =
            crate::ts::exports::observed_effects(super::Lang::Java, &params, &observed);
        out.push(ExportedFn {
            mutates,
            prints,
            name,
            file: path.to_string(),
            line: syntax::line(method),
            params,
            returns,
            native_return: Some(ret),
            prototype: Some(format!(
                "{qualified}.{}({})",
                text(method.child_by_field_name("name").unwrap_or(method), source),
                signature.join(", ")
            )),
            blocker,
            calls,
            ..Default::default()
        });
    }
    scopes.pop();
}

/// Build reverse edges for static field reads. A final field that copies an
/// environment value, a singleton, or another affected field also holds state.
/// Process each affected name once, independent of declaration order.
fn mark_effectful_static_fields<'a>(
    members: &[Node],
    source: &'a str,
    class: &str,
    scopes: &mut [FieldScope],
) {
    let own = scopes.len() - 1;
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut pending = Vec::new();
    let mut record = |name: &'a str, value: Node, locals: &[(&str, std::ops::Range<usize>)]| {
        if super::effects::function_reason(super::Lang::Java, &[], text(value, source)).is_some()
            || super::reads_singleton(&calls(value, source, class)).is_some()
        {
            pending.push(name);
            return;
        }
        for (owner, read) in field_reads(value, source, scopes, locals) {
            if scopes[owner].stateful.contains(read) {
                pending.push(name);
            } else if owner == own {
                dependents.entry(read).or_default().push(name);
            }
        }
    };
    for &field in members {
        if !matches!(field.kind(), "field_declaration" | "constant_declaration") {
            continue;
        }
        // Interface constants are implicitly static and final.
        let is_static = field.kind() == "constant_declaration"
            || named_children(field)
                .into_iter()
                .find(|c| c.kind() == "modifiers")
                .map_or("", |m| text(m, source))
                .split_whitespace()
                .any(|w| w == "static");
        if !is_static {
            continue;
        }
        for declarator in named_children(field) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let (Some(name), Some(value)) = (
                declarator.child_by_field_name("name"),
                declarator.child_by_field_name("value"),
            ) else {
                continue;
            };
            record(text(name, source), value, &java_locals(value, source));
        }
    }
    // `static { START = System.currentTimeMillis(); }` initializes a blank final field,
    // which the declaration scan above cannot see.
    for &initializer in members {
        if initializer.kind() != "static_initializer" {
            continue;
        }
        let locals = java_locals(initializer, source);
        syntax::walk(initializer, |node| {
            if node.kind() != "assignment_expression" {
                return;
            }
            let (Some(left), Some(value)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) else {
                return;
            };
            let name = text(left, source);
            if locals
                .iter()
                .any(|(local, scope)| *local == name && scope.contains(&left.start_byte()))
            {
                return;
            }
            if name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                && scopes[own].declared.contains(name)
            {
                record(name, value, &locals);
            }
        });
    }
    while let Some(name) = pending.pop() {
        if scopes[own].stateful.insert(name.to_owned())
            && let Some(next) = dependents.remove(name)
        {
            pending.extend(next);
        }
    }
}

/// Whether a field declaration is `static` and not `final`.
fn is_static_mutable(field: Node, source: &str) -> bool {
    let modifiers = named_children(field)
        .into_iter()
        .find(|c| c.kind() == "modifiers")
        .map_or("", |m| text(m, source));
    let words: Vec<&str> = modifiers.split_whitespace().collect();
    words.contains(&"static") && !words.contains(&"final")
}

/// The names of a class body's fields that are [`is_static_mutable`].
fn static_mutable_fields(members: &[Node], source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for &field in members {
        if field.kind() != "field_declaration" || !is_static_mutable(field, source) {
            continue;
        }
        for declarator in named_children(field) {
            if declarator.kind() == "variable_declarator"
                && let Some(name) = declarator.child_by_field_name("name")
            {
                out.push(text(name, source).to_string());
            }
        }
    }
    out
}

/// Resolve unqualified names in the nearest scope. A literal field still
/// hides an outer mutable one. An explicit owner bypasses bare-name shadowing.
fn reads_static_field(method: Node, source: &str, scopes: &[FieldScope]) -> Option<String> {
    if scopes.iter().all(|scope| scope.stateful.is_empty()) {
        return None;
    }
    let body = method.child_by_field_name("body")?;
    let locals = java_locals(method, source);
    field_reads(body, source, scopes, &locals)
        .into_iter()
        .find(|(owner, name)| scopes[*owner].stateful.contains(*name))
        .map(|(_, name)| super::reads_app_state(&format!("the static field `{name}`")))
}

fn java_locals<'a>(method: Node, source: &'a str) -> Vec<(&'a str, std::ops::Range<usize>)> {
    let mut locals = Vec::new();
    syntax::walk(method, |node| match node.kind() {
        "lambda_expression" => {
            if let Some(params) = node.child_by_field_name("parameters") {
                syntax::walk(params, |p| {
                    if p.kind() == "identifier" {
                        locals.push((text(p, source), node.byte_range()));
                    }
                });
            }
        }
        "enhanced_for_statement" => {
            // The iterable is evaluated before the loop variable enters scope.
            if let (Some(name), Some(body)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("body"),
            ) {
                locals.push((text(name, source), body.byte_range()));
            }
        }
        "formal_parameter" | "catch_formal_parameter" | "variable_declarator" => {
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            let scope = std::iter::successors(Some(node), |n| n.parent())
                .find(|n| {
                    matches!(
                        n.kind(),
                        "block"
                            | "for_statement"
                            | "enhanced_for_statement"
                            | "catch_clause"
                            | "lambda_expression"
                            | "method_declaration"
                    )
                })
                .unwrap_or(method);
            locals.push((text(name, source), name.start_byte()..scope.end_byte()));
        }
        _ => {}
    });
    locals
}

/// Read a qualified owner from syntax, ignoring trivia around the dots.
/// Calls, subscripts and other expressions cannot be class names.
fn field_owner(mut node: Node, source: &str) -> Option<String> {
    let mut names = Vec::new();
    while node.kind() == "field_access" {
        names.push(text(node.child_by_field_name("field")?, source));
        node = node.child_by_field_name("object")?;
    }
    if !matches!(node.kind(), "identifier" | "this") {
        return None;
    }
    names.push(text(node, source));
    names.reverse();
    Some(names.join("."))
}

fn field_reads<'a>(
    body: Node,
    source: &'a str,
    scopes: &[FieldScope],
    locals: &[(&str, std::ops::Range<usize>)],
) -> Vec<(usize, &'a str)> {
    let mut reads = Vec::new();
    syntax::walk(body, |node| {
        if node.kind() != "identifier" {
            return;
        }
        let name = text(node, source);
        let Some(parent) = node.parent() else {
            return;
        };
        let is = |field| parent.child_by_field_name(field) == Some(node);
        let local = |id: &str| {
            locals
                .iter()
                .any(|(n, range)| *n == id && range.contains(&node.start_byte()))
        };
        let scope = match parent.kind() {
            "method_invocation" | "enhanced_for_statement" if is("name") => return,
            "field_access" if is("field") => {
                let Some(object) = parent.child_by_field_name("object") else {
                    return;
                };
                let Some(owner) = field_owner(object, source) else {
                    return;
                };
                if local(owner.split('.').next().unwrap_or(&owner)) {
                    return;
                }
                if owner == "this" {
                    scopes.len().checked_sub(1)
                } else {
                    scopes.iter().rposition(|s| {
                        s.owner == owner
                            || s.owner
                                .strip_suffix(&owner)
                                .is_some_and(|head| head.ends_with('.'))
                    })
                }
            }
            _ if local(name) => return,
            _ => scopes.iter().rposition(|s| s.declared.contains(name)),
        };
        if let Some(owner) = scope
            && scopes[owner].declared.contains(name)
        {
            reads.push((owner, name));
        }
    });
    reads
}

/// The methods a body of `class` calls, as `Owner.name`: `class.name` for an unqualified call,
/// else through the class it names (`Config.instance()`, `mini.Config.instance()`). A call on the
/// result of another call names no export and is left out.
fn calls(body: Node, source: &str, class: &str) -> Vec<String> {
    let mut out = Vec::new();
    syntax::walk(body, |node| {
        if node.kind() != "method_invocation" {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name, source);
        let call = match node.child_by_field_name("object") {
            None => format!("{class}.{name}"),
            Some(object) if matches!(object.kind(), "identifier" | "field_access") => {
                let owner: String = text(object, source).split_whitespace().collect();
                format!("{owner}.{name}")
            }
            Some(_) => return,
        };
        if !out.contains(&call) {
            out.push(call);
        }
    });
    out
}

/// The public top-level type, nested types and method in source spelling.
/// Java requires a public top-level type to match the source file name. This
/// identifies the package boundary without guessing from capitalization.
pub(crate) fn source_receiver(f: &ExportedFn) -> (&str, &str, &str) {
    let proto = f.prototype.as_deref().unwrap_or(&f.name);
    let head = proto.split('(').next().unwrap_or(proto);
    let Some((class, name)) = head.rsplit_once('.') else {
        return ("", "", &f.name);
    };
    if let Some(top) = f
        .file
        .rsplit('/')
        .next()
        .and_then(|s| s.strip_suffix(".java"))
    {
        let mut prefix = class;
        while let Some((outer, _)) = prefix.rsplit_once('.') {
            if prefix.rsplit('.').next() == Some(top) {
                break;
            }
            prefix = outer;
        }
        if prefix.len() < class.len() && prefix.rsplit('.').next() == Some(top) {
            return (prefix, &class[prefix.len() + 1..], name);
        }
    }
    (class, "", name)
}

/// The JVM binary name (Class.forName uses Outer$Inner) and method name.
pub fn receiver(f: &ExportedFn) -> (String, String) {
    let (top, nested, method) = source_receiver(f);
    let class = if nested.is_empty() {
        top.to_owned()
    } else {
        format!("{top}${}", nested.replace('.', "$"))
    };
    (class, method.to_owned())
}

/// `Set.of(...)`, `Map.of(...)` and the like, and `Collectors.toSet()`, `toMap(...)` and
/// `groupingBy(...)`, with or without their package: a set or map whose order is not the order its
/// elements were given in. `Set.of` and `Map.of` even salt it per JVM start. `List.of` and
/// `Collectors.toList` keep the order.
fn unordered_factory(node: Node, source: &str, name: &str) -> bool {
    let Some(object) = node.child_by_field_name("object") else {
        return false;
    };
    if !matches!(
        object.kind(),
        "identifier" | "field_access" | "scoped_identifier"
    ) {
        return false;
    }
    let object: String = text(object, source).split_whitespace().collect();
    let class = object.rsplit('.').next().unwrap_or(&object);
    match class {
        "Set" => matches!(name, "of" | "copyOf"),
        "Map" => matches!(name, "of" | "ofEntries" | "copyOf"),
        "Collectors" => match name {
            "toSet" => true,
            "toMap" | "groupingBy" => !ordered_map_supplier(node, source, name),
            _ => false,
        },
        _ => false,
    }
}

fn ordered_map_supplier(node: Node, source: &str, name: &str) -> bool {
    let args = node
        .child_by_field_name("arguments")
        .map(named_children)
        .unwrap_or_default();
    let (count, at) = if name == "toMap" { (4, 3) } else { (3, 1) };
    args.len() == count && {
        let supplier = text(args[at], source);
        ["TreeMap", "LinkedHashMap", "EnumMap", "SkipListMap"]
            .iter()
            .any(|m| supplier.contains(m))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gradle_constraints_do_not_add_modules() {
        let (d, t) = dependencies(
            r#"dependencies { constraints { implementation("a:b:1") { because("}") } } api("a:c:1")
testImplementation(name="d",group="a",version="1") }"#,
        );
        assert_eq!(d, ["a:c"]);
        assert_eq!(t, ["a:d"]);
    }
    #[test]
    fn gradle_line_comments_end_at_a_bare_carriage_return() {
        // Classic Mac line endings: the comment must not hide the declarations after it.
        let (d, t) = dependencies(
            "// old dependency\rimplementation(\"a:b:1\")\r// tests\rtestImplementation(\"a:c:1\")\r",
        );
        assert_eq!(d, ["a:b"]);
        assert_eq!(t, ["a:c"]);
    }
    #[test]
    fn gradle_unclosed_quote_ends_at_a_bare_carriage_return() {
        let lf = "description = 'it\nimplementation(\"a:b:1\")\n";
        let expected = dependencies(lf);
        assert_eq!(expected, (vec!["a:b".to_owned()], Vec::new()));

        let cr = lf.replace('\n', "\r");
        assert_eq!(dependencies(&cr), expected);
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(dependencies(&crlf), expected);
    }
    #[test]
    fn a_carriage_return_inside_a_php_or_ruby_string_keeps_the_code_after_it() {
        // Only Java and Gradle text stops a quote at a bare CR: other languages are as before.
        for (lang, code) in [
            (
                crate::lang::Lang::Php,
                "$x = \"hello\rworld\"; return time();",
            ),
            (crate::lang::Lang::Ruby, "x = \"hello\rworld\"; Time.now"),
        ] {
            let out = crate::lang::effects::blank(lang, code);
            assert!(
                out.ends_with(code.rsplit_once("\"; ").unwrap().1),
                "{lang:?}: {out:?}"
            );
            assert!(!out.contains("world"), "{lang:?}: {out:?}");
        }
    }
    #[test]
    fn gradle_groovy_map_notation_is_parsed() {
        let (d, t) = dependencies(
            r#"dependencies {
                implementation(group: 'com.google.guava', name: 'guava', version: '33.0.0-jre')
                implementation(group: 'com.example' + '.tools', name: 'lib')
                testImplementation(group: "org.junit.jupiter", name: "junit-jupiter", version: "5.10.0")
            }"#,
        );
        assert_eq!(d, ["com.google.guava:guava"]);
        assert_eq!(t, ["org.junit.jupiter:junit-jupiter"]);
    }
    #[test]
    fn only_regex_compile_calls_are_dynamic() {
        for (prefix, call, expected) in [
            ("", "compile", false),
            ("", "Pattern.compile", true),
            (
                "import static java.util.regex.Pattern.compile;",
                "compile",
                true,
            ),
        ] {
            assert_eq!(
                scan(&format!(
                    "{prefix} class A {{ void f(String x){{ {call}(x); }} }}"
                ))
                .risks
                .contains_key(&Risk::DynamicRegex),
                expected
            );
        }
    }

    use super::*;

    #[test]
    fn a_wildcard_import_resolves_to_the_first_file_of_the_folder_by_path() {
        let ws = Workspace {
            packages: vec![Package {
                name: "app".into(),
                dir: String::new(),
                src_root: "src".into(),
                deps: Vec::new(),
                dev_deps: Vec::new(),
                namespaces: Vec::new(),
            }],
            files: Vec::new(),
        };
        let paths = [
            "src/a/b/Zed.java",
            "src/a/b/Alpha.java",
            "src/a/b/c/Deep.java",
            "src/a/Top.java",
        ];
        let index: HashMap<&str, usize> = paths.iter().enumerate().map(|(i, p)| (*p, i)).collect();
        let dirs = DirIndex::new(&index);
        let file = |spec: &str| match resolve(spec, &index, &ws, &dirs) {
            super::super::Resolution::File(i) => Some(paths[i]),
            _ => None,
        };
        assert_eq!(file("a.b.*"), Some("src/a/b/Alpha.java"));
        assert_eq!(file("a.b.Zed"), Some("src/a/b/Zed.java"));
        // `import a.b.Zed.helper` names a member, not a file or a folder.
        assert_eq!(file("a.b.Zed.helper"), None);
        assert_eq!(file("a.*"), Some("src/a/Top.java"));
        assert_eq!(file("x.y.*"), None);
    }

    #[test]
    fn a_c_style_array_parameter_keeps_its_dimensions() {
        // `int values[]` is `int[] values`: tree-sitter keeps the brackets in a `dimensions` child,
        // which used to be dropped, so the parameter came out as a plain `int`.
        // The brackets can hold a tab: `int values[\t]` is the same type as `int values[]`.
        let src = "package acme;\npublic class Stats {\n    public static int sum(int values[]) { return 0; }\n    public static int plain(int[] values) { return 0; }\n    public static int grid(int rows[][]) { return 0; }\n    public static int tabbed(int xs[\t]) { return 0; }\n}\n";
        let fns = exports("acme/Stats.java", src);
        let types: Vec<(&str, &str)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.params[0].ts_type.as_str()))
            .collect();
        assert_eq!(
            types,
            [
                ("sum", "int[]"),
                ("plain", "int[]"),
                ("grid", "int[][]"),
                ("tabbed", "int[]"),
            ]
        );
    }

    #[test]
    fn bounded_extends_wildcards_map_in_params_and_stay_refused_in_returns() {
        // Return position keeps refusing every wildcard, naming it as one.
        for t in ["List<? extends CharSequence>", "List<? extends Number>"] {
            let reason = java_to_ts(t).unwrap_err();
            assert!(reason.contains("wildcard"), "{t}: {reason}");
            assert!(!reason.contains("uses the class"), "{t}: {reason}");
        }
        assert_eq!(java_to_ts("List<String>").unwrap(), "string[]");
        // `? super` writes, and an unbounded `?` is `Object`: both stay refusals in every position.
        for f in [java_to_ts, java_to_ts_param] {
            assert!(
                f("List<? super String>")
                    .unwrap_err()
                    .contains("? super String")
            );
            assert!(f("List<?>").unwrap_err().contains("values of any type"));
        }
        // Parameter position unwraps `? extends T` to `T`, including nested containers.
        assert_eq!(
            java_to_ts_param("List<? extends CharSequence>").unwrap(),
            "string[]"
        );
        assert_eq!(
            java_to_ts_param("Map<String, ? extends Integer>").unwrap(),
            "Record<string, int>"
        );
        assert_eq!(
            java_to_ts_param("Map<? extends CharSequence, ? extends Double>").unwrap(),
            "Record<string, number>"
        );
        assert_eq!(
            java_to_ts_param("Optional<? extends String>").unwrap(),
            "string | undefined"
        );
        assert_eq!(
            java_to_ts_param("List<? extends List<? extends CharSequence>>").unwrap(),
            "string[][]"
        );
        // Unbridged upper bounds report the bound's own reason, not "wildcard".
        assert_eq!(
            java_to_ts_param("List<? extends Number>").unwrap_err(),
            "uses the class `Number`"
        );
        assert!(
            java_to_ts_param("List<? extends Object>")
                .unwrap_err()
                .contains("values of any type")
        );
    }

    #[test]
    fn exports_accept_extends_wildcards_in_parameters_only() {
        let src = r#"package acme;
import java.util.List;
import java.util.Map;
import java.util.Optional;
public class Totals {
    public static int count(List<? extends CharSequence> xs) { return xs.size(); }
    public static int lookup(Map<String, ? extends Integer> m, Optional<? extends CharSequence> k) { return m.size(); }
    public static double total(List<? extends Number> xs) { return 0.0; }
    public static List<? extends CharSequence> echo(List<? extends CharSequence> xs) { return xs; }
    public static void add(List<? super String> xs) {}
    public static int anyLen(List<?> xs) { return xs.size(); }
}
"#;
        let fns = exports("acme/Totals.java", src);
        let by = |name: &str| fns.iter().find(|f| f.name == name).unwrap();

        let count = by("count");
        assert!(count.blocker.is_none(), "{count:?}");
        assert_eq!(count.params[0].ts_type, "string[]");
        assert_eq!(
            count.params[0].native_type.as_deref(),
            Some("List<? extends CharSequence>")
        );

        let lookup = by("lookup");
        assert!(lookup.blocker.is_none(), "{lookup:?}");
        assert_eq!(lookup.params[0].ts_type, "Record<string, int>");
        assert_eq!(lookup.params[1].ts_type, "string | undefined");

        let total = by("total");
        assert_eq!(total.blocker.as_deref(), Some("uses the class `Number`"));

        let echo = by("echo");
        assert_eq!(
            echo.blocker.as_deref(),
            Some("uses a wildcard `? extends CharSequence`")
        );

        let add = by("add");
        assert_eq!(
            add.blocker.as_deref(),
            Some("uses a wildcard `? super String`")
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
    fn import_specifiers_ignore_comments_and_whitespace() {
        let source = "package a;\n\
             import /* reflection */ java . lang . reflect . Method;\n\
             import java.util./* concurrent */concurrent.CopyOnWriteArrayList;\n\
             import java . util . regex . Pattern;\n\
             import java.util./* map */HashMap;\n\
             import static java.util.Collections.emptyList;\n\
             public class A {}\n";
        let facts = scan(source);
        let specs: Vec<&str> = facts.imports.iter().map(|i| i.specifier.as_str()).collect();
        assert_eq!(
            specs,
            [
                "java.lang.reflect.Method",
                "java.util.concurrent.CopyOnWriteArrayList",
                "java.util.regex.Pattern",
                "java.util.HashMap",
                "java.util.Collections.emptyList",
            ]
        );
        assert!(facts.risks.contains_key(&Risk::Reflection));
        assert!(facts.risks.contains_key(&Risk::Concurrency));
        assert!(facts.risks.contains_key(&Risk::RegexSyntax));
        assert!(facts.risks.contains_key(&Risk::UnorderedIteration));
    }

    #[test]
    fn a_hash_collection_with_a_qualified_type_argument_is_found() {
        for creation in [
            "new HashMap<String, java.lang.Integer>()",
            "new java.util.HashMap<>()",
            "new java.util.HashSet<java.util.List<String>>()",
        ] {
            let source = format!(
                "package a;\npublic class A {{\n  void f() {{ Object m = {creation}; }}\n}}\n"
            );
            let facts = scan(&source);
            assert!(
                facts.risks.contains_key(&Risk::UnorderedIteration),
                "{creation}: {:?}",
                facts.risks
            );
        }
        let ordered = scan(
            "package a;\npublic class A {\n  void f() { Object m = new TreeMap<String, java.lang.Integer>(); }\n}\n",
        );
        assert!(!ordered.risks.contains_key(&Risk::UnorderedIteration));
    }

    #[test]
    fn hash_collection_prefix_names_do_not_imply_unordered_iteration() {
        for creation in [
            "new HashMapOrdered()",
            "new HashSetView()",
            "new HashtableCache()",
            "new a.HashMapOrdered<String, java.lang.Integer>()",
            "new a.HashSetView<java.util.List<String>>()",
            "new a.HashtableCache<String, java.lang.Integer>()",
        ] {
            let source = format!(
                "public class Demo {{\n    static final class HashMapOrdered {{}}\n    public static int build() {{\n        {creation};\n        return 1;\n    }}\n}}\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{creation}");
            assert!(
                !facts.risks.contains_key(&Risk::UnorderedIteration),
                "{creation}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn hash_collections_with_whitespace_before_type_arguments_are_found() {
        for creation in [
            "new HashMap <String, java.lang.Integer>()",
            "new java.util.HashMap <>()",
            "new HashSet <java.util.List<String>>()",
            "new java.util.HashSet <>()",
            "new Hashtable <String, java.lang.Integer>()",
            "new java.util.Hashtable <>()",
            "new HashMap()",
            "new java.util.HashMap()",
            "new HashSet()",
            "new java.util.HashSet()",
            "new Hashtable()",
            "new java.util.Hashtable()",
        ] {
            let source =
                format!("public class A {{\n  void f() {{ Object m = {creation}; }}\n}}\n");
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{creation}");
            assert!(
                facts.risks.contains_key(&Risk::UnorderedIteration),
                "{creation}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn hash_collections_with_comments_before_type_arguments_are_found() {
        for creation in [
            "new HashMap /* comment */<String, Integer>()",
            "new java.util.HashMap /* comment */<String, Integer>()",
            "new java.util.HashMap /* comment.with.dots */<String, Integer>()",
            "new HashSet /* comment.with.dots */<java.util.List<String>>()",
            "new java.util.HashSet /* comment.with.dots */<>()",
            "new Hashtable /* comment.with.dots */<String, Integer>()",
            "new java.util.Hashtable /* comment.with.dots */<>()",
            "new java.util.HashMap // comment.with.dots\n<String, Integer>()",
        ] {
            let source = format!("public class A {{ void f() {{ Object m = {creation}; }} }}");
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{creation}");
            assert!(
                facts.risks.contains_key(&Risk::UnorderedIteration),
                "{creation}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn hash_collection_prefix_names_with_comments_are_not_unordered() {
        for creation in [
            "new HashMapOrdered /* comment */<String, Integer>()",
            "new a.HashMapOrdered /* comment.with.dots */<String, Integer>()",
            "new a.HashSetView /* comment.with.dots */<String>()",
            "new a.HashtableCache /* comment.with.dots */<String, Integer>()",
            "new a.HashMapOrdered /* .HashMap */<String, Integer>()",
            "new a.HashSetView /* .HashSet */<String>()",
            "new a.HashtableCache /* .Hashtable */<String, Integer>()",
            "new a.HashMapOrdered // comment.with.dots\n<String, Integer>()",
        ] {
            let source = format!("public class A {{ void f() {{ Object m = {creation}; }} }}");
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{creation}");
            assert!(
                !facts.risks.contains_key(&Risk::UnorderedIteration),
                "{creation}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn a_set_or_map_factory_and_an_unordered_collector_are_found() {
        for call in [
            "Set.of(\"a\")",
            "Set.copyOf(xs)",
            "Map.of(\"a\", 1)",
            "Map.ofEntries(Map.entry(\"a\", 1))",
            "Map.copyOf(m)",
            "java.util.Set.of(\"a\")",
            "java.util.Map.of(\"a\", 1)",
            "xs.stream().collect(Collectors.toSet())",
            "xs.stream().collect(Collectors.toMap(x -> x, x -> 1))",
            "xs.stream().collect(Collectors.groupingBy(String::length))",
            "xs.stream().collect(java.util.stream.Collectors.toSet())",
            "xs.stream().collect(Collectors.toMap(x -> x, x -> 1, (a, b) -> a))",
            "xs.stream().collect(Collectors.groupingBy(String::length, java.util.HashMap::new, Collectors.toList()))",
        ] {
            let source = format!(
                "package a;\npublic class A {{\n  Object f(java.util.List<String> xs, java.util.Map<String, Integer> m) {{ return {call}; }}\n}}\n"
            );
            let facts = scan(&source);
            assert!(
                facts.risks.contains_key(&Risk::UnorderedIteration),
                "{call}: {:?}",
                facts.risks
            );
        }
        for call in [
            "List.of(\"a\")",
            "xs.stream().collect(Collectors.toList())",
            "Optional.of(\"a\")",
            "xs.of(\"a\")",
            "xs.stream().collect(Collectors.groupingBy(String::length, java.util.TreeMap::new, Collectors.toList()))",
            "xs.stream().collect(Collectors.toMap(x -> x, x -> 1, (a, b) -> a, java.util.LinkedHashMap::new))",
        ] {
            let source = format!(
                "package a;\npublic class A {{\n  Object f(java.util.List<String> xs) {{ return {call}; }}\n}}\n"
            );
            let facts = scan(&source);
            assert!(
                !facts.risks.contains_key(&Risk::UnorderedIteration),
                "{call}: {:?}",
                facts.risks
            );
        }
    }

    #[test]
    fn only_a_class_accessor_or_a_changing_static_field_reads_app_state() {
        let source = "package a;\n\
             public class Cache {\n\
             private static int hits;\n\
             private static final int SIZE = 4;\n\
             public static int size(Holder holder) { return holder.instance().size() + SIZE; }\n\
             public static int name() { return Registry.getInstanceName().length(); }\n\
             public static int other(Cache cache) { return cache.hits; }\n\
             public static int lambda(int[] xs) { return java.util.Arrays.stream(xs).map(hits -> hits + 1).sum(); }\n\
             public static int bump() { hits = hits + 1; return 0; }\n\
             public static int own() { return getInstance().size(); }\n\
             }\n";
        let fns = exports("src/a/Cache.java", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
                .filter(|b| b.starts_with("reads app state"))
        };
        for name in ["size", "name", "other", "lambda"] {
            assert_eq!(reason(name), None, "{name}: {fns:?}");
        }
        assert_eq!(
            reason("bump").as_deref(),
            Some("reads app state (the static field `hits`)")
        );
        assert_eq!(
            reason("own").as_deref(),
            Some("reads app state (`Cache.getInstance`)")
        );
        let facts = scan(source);
        assert_eq!(facts.risks[&Risk::AppState], [3, 10]);
    }

    #[test]
    fn a_seam_over_a_bigdecimal_method_is_bridged_but_not_one_over_state() {
        // A money method takes `BigDecimal`: it stays in Java, but the value owns no app state,
        // so a seam that passes it as text can be bridged. A method that takes `BigDecimal` and
        // also reads a singleton still hands that state reason to its callers.
        let source = "package a;\n\
             import java.math.BigDecimal;\n\
             public class Fees {\n\
             public static BigDecimal fee(BigDecimal amount) { return amount.movePointLeft(2); }\n\
             public static java.math.BigInteger big(java.math.BigInteger n) { return n; }\n\
             public static BigDecimal routed(BigDecimal amount) { return Config.getInstance().scale(amount); }\n\
             public static com.acme.BigDecimal own(int x) { return null; }\n\
             public static String feeSeam(String amount) { return fee(new BigDecimal(amount)).toString(); }\n\
             public static String routedSeam(String amount) { return routed(new BigDecimal(amount)).toString(); }\n\
             }\n";
        let fns = exports("src/a/Fees.java", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        let fee = blocker("fee").expect("fee takes a BigDecimal");
        assert!(fee.starts_with(JDK_VALUE_PREFIX), "{fee}");
        assert!(fee.contains("BigDecimal") && fee.contains("seam"), "{fee}");
        assert!(!super::super::holds_state(&fee), "{fee}");
        let big = blocker("big").expect("big takes a BigInteger");
        assert!(big.starts_with("uses `java.math.BigInteger`"), "{big}");
        assert_eq!(
            blocker("routed").as_deref(),
            Some("reads app state (`Config.getInstance`)"),
            "a value type must not hide the state the method reads"
        );
        assert_eq!(
            blocker("own").as_deref(),
            Some("uses the class `BigDecimal`"),
            "a project class named BigDecimal is still a class"
        );
        assert_eq!(blocker("feeSeam"), None, "{fns:?}");
        let chained = crate::bridge::state_through_calls(&fns);
        let at = |name: &str| fns.iter().position(|f| f.name == name).unwrap();
        assert_eq!(chained[at("feeSeam")], None, "{chained:?}");
        assert!(
            chained[at("routedSeam")]
                .as_deref()
                .is_some_and(|r| r.contains("reads app state")),
            "{chained:?}"
        );
    }

    #[test]
    fn a_callback_does_not_hide_a_project_class_from_callers() {
        let source = r#"import java.util.function.UnaryOperator;
class Config {}
public class Ops {
    public static String apply(UnaryOperator<String> f, Config config, String s) {
        return f.apply(s);
    }
    public static String shout(String s) {
        return apply(String::toUpperCase, new Config(), s);
    }
}"#;
        let fns = exports("Ops.java", source);
        let at = |name: &str| fns.iter().position(|f| f.name == name).unwrap();
        assert_eq!(
            fns[at("apply")].blocker.as_deref(),
            Some("uses the class `Config`")
        );
        let chained = crate::bridge::state_through_calls(&fns);
        assert!(
            chained[at("shout")]
                .as_deref()
                .is_some_and(|r| r.contains("uses the class `Config`")),
            "{chained:?}"
        );
    }

    #[test]
    fn a_bigdecimal_does_not_hide_a_project_class_from_callers() {
        let source = "package a;\n\
             import java.math.BigDecimal;\n\
             public class Accounts {\n\
             public static Account open(BigDecimal amount) { return Account.current(); }\n\
             public static String openText(String amount) { return open(new BigDecimal(amount)).name(); }\n\
             }\n";
        let fns = exports("src/a/Accounts.java", source);
        let open = fns.iter().find(|f| f.name == "open").unwrap();
        assert_eq!(
            open.blocker.as_deref(),
            Some("uses the class `Account`"),
            "{fns:?}"
        );
        let chained = crate::bridge::state_through_calls(&fns);
        let at = |name: &str| fns.iter().position(|f| f.name == name).unwrap();
        assert!(chained[at("openText")].is_some(), "{chained:?}");

        let own = "package a;\n\
             import com.acme.BigDecimal;\n\
             public class Fees {\n\
             public static BigDecimal fee(int cents) { return BigDecimal.current(); }\n\
             public static String feeText(int cents) { return fee(cents).toString(); }\n\
             }\n";
        let fns = exports("src/a/Fees.java", own);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert_eq!(
            fee.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "an imported project BigDecimal is a class: {fns:?}"
        );
        let chained = crate::bridge::state_through_calls(&fns);
        let at = |name: &str| fns.iter().position(|f| f.name == name).unwrap();
        assert!(chained[at("feeText")].is_some(), "{chained:?}");
    }

    #[test]
    fn a_line_comment_after_a_project_bigdecimal_import_is_ignored() {
        let source = "import com.acme.BigDecimal; // project value\n\
                      public class Fees {\n\
                      public static BigDecimal fee() { return BigDecimal.current(); }\n\
                      }\n";
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert_eq!(
            fee.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "{fns:?}"
        );
    }

    #[test]
    fn a_block_comment_after_a_project_bigdecimal_import_is_ignored() {
        let source = "import com.acme.BigDecimal; /* project value */\n\
                      public class Fees {\n\
                      public static BigDecimal fee() { return BigDecimal.current(); }\n\
                      }\n";
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert_eq!(
            fee.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "{fns:?}"
        );
    }

    #[test]
    fn whitespace_in_a_jdk_bigdecimal_import_does_not_make_it_a_project_class() {
        let source = "import java.math .BigDecimal; // note\n\
                      import com.acme.Invoice;\n\
                      import static java.math.BigDecimal.ZERO;\n\
                      import java.util.*;\n\
                      public class Fees {\n\
                      public static BigDecimal fee(BigDecimal amount) { return amount; }\n\
                      }\n";
        let tree = syntax::parse(&language(), source).unwrap();
        assert_eq!(
            imported_names(tree.root_node(), source),
            [
                ("java.math.BigDecimal".to_string(), false),
                ("com.acme.Invoice".to_string(), false),
                ("java.math.BigDecimal.ZERO".to_string(), true)
            ]
        );
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert!(
            fee.blocker
                .as_deref()
                .is_some_and(|reason| reason.starts_with(JDK_VALUE_PREFIX)),
            "{fns:?}"
        );
    }

    #[test]
    fn a_static_import_does_not_override_a_single_type_import() {
        let paired = "import java.math.BigDecimal;\n\
                      import static com.acme.Constants.BigDecimal;\n\
                      public class Fees {\n\
                      public static BigDecimal fee(BigDecimal amount) { return amount; }\n\
                      }\n";
        let fns = exports("Fees.java", paired);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert!(
            fee.blocker
                .as_deref()
                .is_some_and(|reason| reason.starts_with(JDK_VALUE_PREFIX)),
            "{fns:?}"
        );

        let nested = "import static com.acme.Outer.BigDecimal;\n\
                      public class Fees {\n\
                      public static BigDecimal fee(BigDecimal amount) { return amount; }\n\
                      }\n";
        let fns = exports("Fees.java", nested);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert_eq!(
            fee.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "{fns:?}"
        );
    }

    #[test]
    fn a_qualified_jdk_bigdecimal_is_not_renamed_by_a_project_import() {
        let source = "import com.acme.BigDecimal; // project\n\
                      public class Fees {\n\
                      public static java.math.BigDecimal fee(java.math.BigDecimal amount) { return amount; }\n\
                      public static java.math.BigDecimal mixed(BigDecimal amount) { return amount; }\n\
                      }\n";
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert!(
            fee.blocker
                .as_deref()
                .is_some_and(|reason| reason.starts_with(JDK_VALUE_PREFIX)),
            "{fns:?}"
        );
        let mixed = fns.iter().find(|f| f.name == "mixed").unwrap();
        assert_eq!(
            mixed.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "an unqualified project type takes precedence: {fns:?}"
        );
    }

    #[test]
    fn any_unqualified_project_value_type_takes_precedence() {
        let source = "import com.acme.BigInteger;\n\
                      public class Values {\n\
                      public static BigInteger mixed(java.math.BigDecimal amount) { return null; }\n\
                      }\n";
        let fns = exports("Values.java", source);
        let mixed = fns.iter().find(|f| f.name == "mixed").unwrap();
        assert_eq!(
            mixed.blocker.as_deref(),
            Some("uses the class `BigInteger`"),
            "an unqualified project type takes precedence: {fns:?}"
        );
    }

    #[test]
    fn a_project_import_inside_a_multiline_comment_does_not_count() {
        let source = r#"/*
import com.acme.BigDecimal;
*/
import java.math.BigDecimal;
public class Fees {
    public static BigDecimal fee() { return BigDecimal.ZERO; }
}
"#;
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert!(
            fee.blocker
                .as_deref()
                .is_some_and(|reason| reason.starts_with(JDK_VALUE_PREFIX)),
            "{fns:?}"
        );
    }

    #[test]
    fn a_multiline_comment_between_real_imports_preserves_the_project_class() {
        let source = r#"import com.acme.BigDecimal; /* note
 */ import java.util.List;
public class Fees {
    public static BigDecimal fee() { return BigDecimal.current(); }
}
"#;
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert_eq!(
            fee.blocker.as_deref(),
            Some("uses the class `BigDecimal`"),
            "{fns:?}"
        );
    }

    #[test]
    fn imports_in_string_and_text_block_contents_do_not_count() {
        let source = r#"import java.math.BigDecimal;
public class Fees {
    private static final String LINE = "import com.acme.BigDecimal;";
    private static final String TEXT = """
import com.acme.BigDecimal;
""";
    public static BigDecimal fee() { return BigDecimal.ZERO; }
}
"#;
        let fns = exports("Fees.java", source);
        let fee = fns.iter().find(|f| f.name == "fee").unwrap();
        assert!(
            fee.blocker
                .as_deref()
                .is_some_and(|reason| reason.starts_with(JDK_VALUE_PREFIX)),
            "{fns:?}"
        );
    }

    #[test]
    fn a_method_that_reads_the_clock_or_the_default_locale_stays_in_java() {
        // Issue #745, remaining part: a port reads the machine it runs on, not the one the
        // original ran on.
        let source = "package a;\n\
             public class Clock {\n\
             public static long stamps() { return System.currentTimeMillis(); }\n\
             public static String upper(String s) { return s.toUpperCase(Locale.getDefault()); }\n\
             public static int age(int born) { return Year.now().getValue() - born; }\n\
             public static int month(int m) { return YearMonth.now().getMonthValue() + m; }\n\
             public static int day(int o) { return MonthDay.now().getDayOfMonth() + o; }\n\
             public static long since(long t) { return Clock.systemDefaultZone().millis() - t; }\n\
             public static long zoned(long t) { return Clock.system(ZoneOffset.UTC).millis() - t; }\n\
             public static int greg() { return new GregorianCalendar().get(1); }\n\
             public static long plain() { return 1L; }\n\
             }\n";
        let fns = exports("src/a/Clock.java", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        assert_eq!(
            reason("stamps").as_deref(),
            Some("reads the clock (`System.currentTimeMillis`)"),
            "{fns:?}"
        );
        for (name, call) in [
            ("age", "Year.now"),
            ("month", "YearMonth.now"),
            ("day", "MonthDay.now"),
            ("since", "Clock.systemDefaultZone"),
            ("zoned", "Clock.system"),
        ] {
            assert_eq!(
                reason(name).as_deref(),
                Some(format!("reads the clock (`{call}`)").as_str()),
                "{name}: {fns:?}"
            );
        }
        assert!(
            reason("greg").is_some_and(|r| r.contains("GregorianCalendar()")),
            "{fns:?}"
        );
        assert_eq!(
            reason("upper").as_deref(),
            Some("reads the default locale (`Locale.getDefault`)"),
            "{fns:?}"
        );
        assert_eq!(
            reason("plain"),
            None,
            "a method that reads neither keeps its signature"
        );
    }

    #[test]
    fn a_method_that_touches_a_static_mutable_field_stays_in_java() {
        // Issue #745, remaining part: a `static` field that is not `final` is state two copies
        // would each own.
        let source = "package a;\n\
             public class Counter {\n\
             public static final int LIMIT = 3;\n\
             static int calls = 0;\n\
             public static int bump() { calls = calls + 1; return calls; }\n\
             public static void reset() { Counter.calls++; }\n\
             public static int plain(int calls) { return calls + LIMIT; }\n\
             }\n";
        let fns = exports("src/a/Counter.java", source);
        let reason = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .and_then(|f| f.blocker.clone())
        };
        for name in ["bump", "reset"] {
            assert_eq!(
                reason(name).as_deref(),
                Some("reads app state (the static field `calls`)"),
                "{name}: {fns:?}"
            );
        }
        assert_eq!(
            reason("plain"),
            None,
            "a parameter of the same name shadows the field, and a `final` field is not state"
        );
    }

    #[test]
    fn maps_types() {
        assert_eq!(java_to_ts("List<String>").unwrap(), "string[]");
        assert_eq!(
            java_to_ts("Map<String, List<Integer>>").unwrap(),
            "Record<string, int[]>"
        );
        assert_eq!(java_to_ts("double[]").unwrap(), "number[]");
        assert_eq!(
            java_to_ts("Optional<String>[]").unwrap(),
            "(string | undefined)[]"
        );
        assert!(java_to_ts("Point").is_err());
        for ty in [
            "UnaryOperator<String>",
            "BinaryOperator<Integer>",
            "BiConsumer<String, Integer>",
            "BiPredicate<String, String>",
            "java.util.function.UnaryOperator<String>",
            "java . util . function . UnaryOperator<String>",
        ] {
            assert_eq!(
                java_to_ts_param(ty).unwrap_err(),
                "takes or returns a function",
                "{ty}"
            );
            assert_eq!(
                java_to_ts(ty).unwrap_err(),
                "takes or returns a function",
                "{ty}"
            );
        }
        assert_eq!(
            java_to_ts("demo.UnaryOperator<String>").unwrap_err(),
            "uses the class `UnaryOperator`"
        );
    }

    #[test]
    fn qualified_jdk_names_only_map_in_their_packages() {
        for (ty, name) in [
            ("com.acme.String", "String"),
            ("com.acme.List<Integer>", "List"),
            ("com.acme.Map<String, Integer>", "Map"),
            ("com.acme.Optional<String>", "Optional"),
            ("com.acme.Integer", "Integer"),
            ("com.acme.Iterable<Integer>", "Iterable"),
            ("java.util.String", "String"),
            ("java.lang.List<Integer>", "List"),
            ("com /* java */ .acme.String", "String"),
            ("com.acme. /* java.lang. */ String", "String"),
            ("ja /* do not join */ va.lang.String", "String"),
        ] {
            assert_eq!(
                java_to_ts(ty).unwrap_err(),
                super::super::uses_class(name),
                "{ty}"
            );
        }
        for (ty, expected) in [
            ("java.lang.String", "string"),
            ("java.util.List<Integer>", "int[]"),
            ("java.util.Map<String, Integer>", "Record<string, int>"),
            ("java.util.Optional<String>", "string | undefined"),
            ("java.lang.Integer", "int"),
            ("java.lang.Iterable<Integer>", "int[]"),
            ("java . lang . String", "string"),
            ("java /* note */ . lang.String", "string"),
            ("java.lang. /* note */ String", "string"),
            ("java.util.List<java.lang. /* <, */ Integer>", "int[]"),
            ("java // note\n .util.List<Integer>", "int[]"),
        ] {
            assert_eq!(java_to_ts(ty).unwrap(), expected, "{ty}");
            assert_eq!(java_to_ts_param(ty).unwrap(), expected, "{ty}");
        }
        assert_eq!(
            java_to_ts("java.util.List<com.acme.String>").unwrap_err(),
            super::super::uses_class("String")
        );
        // Types refused anyway keep their reason when another package spells them in full.
        assert_eq!(
            java_to_ts("com.google.common.base.Function<Integer, Integer>").unwrap_err(),
            FUNCTION_REASON
        );
    }

    #[test]
    fn finds_public_static_methods() {
        let src = "package com.example.text;\nimport java.util.List;\npublic final class Strings {\n\
                   private Strings() {}\n\
                   public static String slugify(String text, int max) { return text; }\n\
                   public static List<String> words(final String text) { return null; }\n\
                   public static <T> T id(T x) { return x; }\n\
                   static int hidden() { return 1; }\n\
                   public int instance() { return 1; }\n}\n";
        let fns = exports("src/main/java/com/example/text/Strings.java", src);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["slugify", "words", "id"]);
        assert_eq!(fns[0].params[1].ts_type, "int");
        assert_eq!(
            receiver(&fns[0]),
            ("com.example.text.Strings".into(), "slugify".into())
        );
        assert_eq!(fns[1].returns, "string[]");
        assert!(fns[2].blocker.is_some());
    }

    #[test]
    fn every_overload_of_a_name_is_blocked() {
        let src = "package com.example;\npublic final class Nums {\n\
                   public static int add(int a, int b) { return a + b; }\n\
                   public static double add(double a, double b) { return a + b; }\n\
                   public static int one() { return 1; }\n}\n";
        let fns = exports("src/main/java/com/example/Nums.java", src);
        let blocked: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_some()))
            .collect();
        assert_eq!(blocked, [("add", true), ("add", true), ("one", false)]);
    }

    #[test]
    fn ordered_sets_bridge_and_unordered_sets_explain_why() {
        for t in [
            "SortedSet<String>",
            "NavigableSet<String>",
            "TreeSet<String>",
            "LinkedHashSet<String>",
            "java.util.TreeSet<String>",
            "SortedSet<? extends CharSequence>",
        ] {
            assert_eq!(java_to_ts_param(t).unwrap(), "string[]", "{t}");
        }
        assert_eq!(java_to_ts("TreeSet<Integer>").unwrap(), "int[]");
        assert_eq!(java_to_ts("LinkedHashSet<Double>").unwrap(), "number[]");
        assert_eq!(java_to_ts("TreeSet").unwrap_err(), "raw `TreeSet`");

        for (t, expected) in [
            ("Set<String>", "uses `Set`, an unordered collection"),
            ("HashSet<String>", "uses `HashSet`, an unordered collection"),
            (
                "java.util.Set<Integer>",
                "uses `Set`, an unordered collection",
            ),
        ] {
            assert_eq!(java_to_ts(t).unwrap_err(), expected, "{t}");
            assert_eq!(java_to_ts_param(t).unwrap_err(), expected, "{t}");
        }
        for t in ["com.acme.Set", "acme.util.TreeSet<String>"] {
            let reason = java_to_ts(t).unwrap_err();
            assert!(reason.starts_with("uses the class"), "{t}: {reason}");
        }
        assert!(
            java_to_ts_param("List<Set<String>>")
                .unwrap_err()
                .contains("unordered collection")
        );
    }

    #[test]
    fn a_stripped_keyword_needs_whitespace_after_it() {
        // The keyword must start the text and be followed by whitespace (a tab counts); the
        // caller gets the rest with that whitespace trimmed.
        for (s, kw, expected) in [
            ("static int x", "static", Some("int x")),
            ("static\tint x", "static", Some("int x")),
            ("static  int x", "static", Some("int x")),
            ("final List<String> xs", "final", Some("List<String> xs")),
            // A longer word that merely starts with the keyword is not that keyword.
            ("statical", "static", None),
            ("finalize", "final", None),
            // A keyword at the end of the line has no whitespace after it.
            ("static", "static", None),
            ("int x", "static", None),
        ] {
            assert_eq!(strip_kw(s, kw), expected, "{s}");
        }
    }

    #[test]
    fn only_an_unqualified_or_java_util_set_is_the_jdks() {
        // An unqualified name is the JDK's: the project would have to qualify its own class.
        assert!(jdk_set("Set"));
        assert!(jdk_set("TreeSet"));
        // So is anything under `java.util`, whatever the set is called.
        assert!(jdk_set("java.util.Set"));
        assert!(jdk_set("java.util.TreeSet"));
        // Any other package is the project's own, even when the last segment is `Set`.
        assert!(!jdk_set("com.example.Set"));
        assert!(!jdk_set("com.google.common.collect.ImmutableSet"));
        assert!(!jdk_set("acme.util.TreeSet"));
    }

    #[test]
    fn a_package_line_names_the_dotted_package() {
        let src = "package a.b.c;\n\npublic class C {}\n";
        let tree = syntax::parse(&language(), src).unwrap();
        assert_eq!(
            package_name_in(tree.root_node(), src).as_deref(),
            Some("a.b.c")
        );

        // A one-segment package is named the same way.
        let src = "package acme;\nclass C {}\n";
        let tree = syntax::parse(&language(), src).unwrap();
        assert_eq!(
            package_name_in(tree.root_node(), src).as_deref(),
            Some("acme")
        );

        // Comments before the declaration do not hide it.
        let src = "// header\n/* block */\npackage a.b;\nclass C {}\n";
        let tree = syntax::parse(&language(), src).unwrap();
        assert_eq!(
            package_name_in(tree.root_node(), src).as_deref(),
            Some("a.b")
        );

        // The default package has no package line, so there is no name to report.
        let src = "public class C {}\n";
        let tree = syntax::parse(&language(), src).unwrap();
        assert_eq!(package_name_in(tree.root_node(), src), None);
    }

    #[test]
    fn keeps_gradle_compile_only_dependencies_in_their_scope() {
        let (deps, dev) = dependencies(
            r#"dependencies {
                compileOnlyApi("demo:api-annotations:1")
                testCompileOnly("demo:test-annotations:1")
                testRuntimeOnly("demo:test-runtime:1")
            }"#,
        );
        assert_eq!(deps, ["demo:api-annotations"]);
        assert_eq!(dev, ["demo:test-annotations", "demo:test-runtime"]);
    }

    #[test]
    fn java_sources_outside_modules_keep_root_ownership() {
        let root =
            std::env::temp_dir().join(format!("ra-java-unowned-module-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("module")).unwrap();
        std::fs::write(
            root.join("module/pom.xml"),
            "<artifactId>nested</artifactId>",
        )
        .unwrap();
        std::fs::write(root.join("module/Nested.java"), "class Nested {}").unwrap();
        std::fs::write(root.join("Standalone.java"), "class Standalone {}").unwrap();
        let ws = discover(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(ws.packages[ws.files[0].package].dir, "");
        assert_eq!(ws.packages[ws.files[1].package].dir, "module");
    }

    #[test]
    fn fallback_root_does_not_resolve_files_owned_by_nested_builds() {
        let root = std::env::temp_dir().join(format!("ra-java-root-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let source = "com/src/main/java/com/acme";
        std::fs::create_dir_all(root.join(source)).unwrap();
        std::fs::create_dir_all(root.join("com/acme")).unwrap();
        std::fs::write(root.join("com/pom.xml"), "<artifactId>nested</artifactId>").unwrap();
        std::fs::write(
            root.join("com/acme/Widget.java"),
            "package elsewhere; class Widget {}",
        )
        .unwrap();
        std::fs::write(
            root.join(format!("{source}/Widget.java")),
            "package com.acme; class Widget {}",
        )
        .unwrap();

        let resolve_widgets = |ws: &Workspace| {
            let index: HashMap<&str, usize> = ws
                .files
                .iter()
                .enumerate()
                .map(|(i, f)| (f.path.as_str(), i))
                .collect();
            let dirs = DirIndex::new(&index);
            ["com.acme.Widget", "com.acme.*"].map(|specifier| {
                match resolve(specifier, &index, ws, &dirs) {
                    super::super::Resolution::File(i) => Some(ws.files[i].path.clone()),
                    _ => None,
                }
            })
        };

        let before = resolve_widgets(&discover(&root).unwrap());
        std::fs::write(root.join("Standalone.java"), "class Standalone {}").unwrap();
        let ws = discover(&root).unwrap();
        let after = resolve_widgets(&ws);
        std::fs::remove_dir_all(&root).unwrap();
        let target = format!("{source}/Widget.java");
        let expected = [Some(target.clone()), Some(target)];
        assert_eq!(before, expected);
        assert_eq!(after, expected);
        let standalone = ws
            .files
            .iter()
            .find(|f| f.path == "Standalone.java")
            .unwrap();
        assert!(ws.packages[standalone.package].dir.is_empty());
    }

    #[test]
    fn reads_project_scope_artifact_and_dependencies_from_pom() {
        let root = std::env::temp_dir().join(format!("ra-pom-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("pom.xml"),
            "<project>\n\
               <parent>\n\
                 <groupId>org.example</groupId>\n\
                 <artifactId>big-parent</artifactId>\n\
                 <version>1.0.0</version>\n\
               </parent>\n\
               <artifactId>my-service</artifactId>\n\
               <dependencyManagement>\n\
                 <dependencies>\n\
                   <dependency>\n\
                     <groupId>com.google.guava</groupId>\n\
                     <artifactId>guava</artifactId>\n\
                   </dependency>\n\
                 </dependencies>\n\
               </dependencyManagement>\n\
               <dependencies>\n\
                 <dependency>\n\
                   <groupId>org.slf4j</groupId>\n\
                   <artifactId>slf4j-api</artifactId>\n\
                 </dependency>\n\
                 <dependency>\n\
                   <groupId>junit</groupId>\n\
                   <artifactId>junit</artifactId>\n\
                   <scope>test</scope>\n\
                 </dependency>\n\
               </dependencies>\n\
               <build>\n\
                 <plugins>\n\
                   <plugin>\n\
                     <dependencies>\n\
                       <dependency>\n\
                         <groupId>org.apache.commons</groupId>\n\
                         <artifactId>commons-lang3</artifactId>\n\
                       </dependency>\n\
                     </dependencies>\n\
                   </plugin>\n\
                 </plugins>\n\
               </build>\n\
             </project>\n",
        )
        .unwrap();
        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ws.packages[0].name, "my-service");
        assert_eq!(ws.packages[0].deps, ["org.slf4j:slf4j-api"]);
        assert_eq!(ws.packages[0].dev_deps, ["junit:junit"]);

        let (artifact, deps, dev) = parse_pom(
            "<m:project xmlns:m=\"http://maven.apache.org/POM/4.0.0\">\n\
               <m:artifactId>prefixed-app</m:artifactId>\n\
               <m:dependencies>\n\
                 <m:dependency>\n\
                   <m:groupId>org.slf4j</m:groupId>\n\
                   <m:artifactId>slf4j-api</m:artifactId>\n\
                 </m:dependency>\n\
               </m:dependencies>\n\
             </m:project>\n",
        );
        assert_eq!(artifact.as_deref(), Some("prefixed-app"));
        assert_eq!(deps, ["org.slf4j:slf4j-api"]);
        assert!(dev.is_empty());
    }

    #[test]
    fn helper_names_can_also_be_mutable_java_parameters() {
        for owner in ["Arrays", "Collections"] {
            let src = format!(
                "import java.util.*; public class M {{ public static void reset(java.util.List<Integer> {owner}) {{ {owner}.clear(); }} }}"
            );
            assert_eq!(exports("M.java", &src)[0].mutates, [owner]);
        }
    }

    #[test]
    fn jdk_collection_methods_that_change_a_parameter_mutate_it() {
        for (params, call) in [
            (
                "Map<String, Integer> xs",
                "xs.merge(\"a\", 1, Integer::sum)",
            ),
            ("Map<String, Integer> xs", "xs.compute(\"a\", (k, v) -> 1)"),
            (
                "Map<String, Integer> xs",
                "xs.computeIfAbsent(\"a\", k -> 1)",
            ),
            (
                "Map<String, Integer> xs",
                "xs.computeIfPresent(\"a\", (k, v) -> 1)",
            ),
            ("Map<String, Integer> xs", "xs.replace(\"a\", 1)"),
            ("Map<String, Integer> xs", "xs.replaceAll((k, v) -> v + 1)"),
            ("TreeMap<String, Integer> xs", "xs.pollFirstEntry()"),
            ("TreeMap<String, Integer> xs", "xs.pollLastEntry()"),
            ("List<String> xs", "xs.replaceAll(String::trim)"),
            ("LinkedList<String> xs", "xs.pollFirst()"),
            ("LinkedList<String> xs", "xs.pollLast()"),
            ("LinkedList<String> xs", "xs.offerFirst(\"a\")"),
            ("LinkedList<String> xs", "xs.offerLast(\"a\")"),
            ("LinkedList<String> xs", "xs.removeFirstOccurrence(\"a\")"),
            ("LinkedList<String> xs", "xs.removeLastOccurrence(\"a\")"),
        ] {
            let src = format!(
                "import java.util.*; public class M {{ public static int run({params}) {{ {call}; return xs.size(); }} }}"
            );
            assert_eq!(exports("M.java", &src)[0].mutates, ["xs"], "{src}");
        }
        for (params, call) in [
            ("String xs", "xs.replaceAll(\"a\", \"b\")"),
            ("String xs", "xs.replace(\"a\", \"b\")"),
            (
                "Map<String, Integer> xs",
                "new HashMap<>(xs).merge(\"a\", 1, Integer::sum)",
            ),
            ("Map<String, Integer> xs", "xs.getOrDefault(\"a\", 1)"),
        ] {
            let src = format!(
                "import java.util.*; public class M {{ public static void run({params}) {{ {call}; }} }}"
            );
            assert!(exports("M.java", &src)[0].mutates.is_empty(), "{src}");
        }
    }

    #[test]
    fn only_imported_or_qualified_jdk_helpers_mark_mutations() {
        for (imports, call, expected) in [
            (
                "import java.util.Arrays;",
                "Arrays.parallelSort((int[])xs)",
                true,
            ),
            ("import java.util.*;", "Arrays.parallelSort(xs)", true),
            ("import acme.Arrays;", "Arrays.parallelSort(xs)", false),
            (
                "import acme.Arrays;",
                "java.util.Arrays.parallelSort(xs)",
                true,
            ),
            (
                "class Arrays { static void parallelSort(int[] xs) {} }",
                "Arrays.parallelSort(xs)",
                false,
            ),
            (
                "import java.util.*; class Arrays { static void parallelSort(int[] xs) {} }",
                "Arrays.parallelSort(xs)",
                false,
            ),
        ] {
            let src = format!(
                "{imports} public class M {{ public static void run(int[] xs) {{ {call}; }} }}"
            );
            let methods = exports("M.java", &src);
            assert_eq!(!methods[0].mutates.is_empty(), expected, "{src}");
        }
    }

    #[test]
    fn static_parallel_sort_resolves_before_observing_mutations() {
        let source = r#"import static java.util.Arrays.parallelSort;
public class Demo {
    public static void update(int[] xs) { parallelSort((xs)); }
    public static void copy(int[] xs) { parallelSort(xs.clone()); }
    public static class Local {
        public static int unchanged(int[] xs) { parallelSort(xs); return xs[0]; }
        private static void parallelSort(int[] xs) {}
    }
}"#;
        let methods = exports("Demo.java", source);
        let method = |name: &str| methods.iter().find(|m| m.name == name).unwrap();
        assert_eq!(method("update").mutates, ["xs"]);
        assert!(method("copy").mutates.is_empty());
        assert!(method("unchanged").mutates.is_empty());
    }

    #[test]
    fn static_imports_follow_declarations_and_preserve_mutation_metadata() {
        let source = r#"import static java.lang.System.getenv; // read the environment
import static java.util.Arrays.sort;
public class Outer {
    public static class Inner {
        public static int sorted(int[] xs) { sort (xs); return xs[0]; }
        public static String home() { return getenv ("HOME"); }
    }
    public static class Local {
        public static String pure() { return getenv("HOME"); }
        private static String getenv(String s) { return s; }
    }
}"#;
        let methods = exports("Outer.java", source);
        let method = |name: &str| methods.iter().find(|m| m.name == name).unwrap();
        assert_eq!(method("sorted").mutates, ["xs"]);
        assert_eq!(method("sorted").blocker, None);
        assert!(
            method("home")
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("environment"))
        );
        assert_eq!(method("pure").blocker, None);
        let mut facts = FileFacts::default();
        crate::lang::effects::scan_risks(crate::lang::Lang::Java, source, &mut facts);
        assert_eq!(facts.risks.get(&Risk::SharedState), Some(&vec![6]));
    }

    #[test]
    fn enum_fields_and_interface_constants_are_checked_for_state() {
        for source in [
            "public enum T { A; private static int n; public static int read(){return ++n;} }",
            "public enum T { A; static final long START=System.nanoTime(); public static long read(){return START;} }",
            "public interface T { long START = System.currentTimeMillis(); static long read(){return START;} }",
        ] {
            let methods = exports("T.java", source);
            assert!(
                methods[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("static field")),
                "{methods:?}"
            );
        }
        let literal = "public interface T { long START=5L; static long read(){return START;} }";
        assert_eq!(exports("T.java", literal)[0].blocker, None);
    }

    #[test]
    fn inner_method_collisions_preserve_the_outer_wire_key() {
        for source in [
            "public class Outer { public static class Inner { public static int f(){return 2;} } public static int f(){return 1;} }",
            "public class Outer { public static int f(){return 1;} public static class Inner { public static int f(){return 2;} } }",
        ] {
            let methods = exports("Outer.java", source);
            assert_eq!(methods.len(), 2);
            let outer = methods.iter().find(|m| m.name == "f").unwrap();
            assert_eq!(outer.blocker, None);
            assert_eq!(receiver(outer).0, "Outer");
            let inner = methods.iter().find(|m| m.name == "Outer.Inner.f").unwrap();
            assert!(
                inner
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("dispatch name"))
            );
        }
    }

    #[test]
    fn trailing_return_dimensions_are_part_of_the_method_type() {
        let methods = exports(
            "Outer.java",
            "public class Outer { public static class Inner { public static int values()[] { return new int[0]; } public static int[] normal() {return new int[0];} } }",
        );
        assert_eq!(methods.len(), 2);
        for method in methods {
            assert_eq!(method.native_return.as_deref(), Some("int[]"));
            assert_eq!(method.returns, "int[]");
        }
    }

    #[test]
    fn nested_methods_resolve_enclosing_fields_and_lexical_shadows() {
        let source = r#"public class Outer {
            private static int n;
            public static class Inner {
                public static int next() { return ++n; }
                public static int param(int n) { return n; }
                public static int local() { int n=5; return n; }
                public static int after() { { int n=5; } return n; }
                public static int qualified(int n) { return Outer.n; }
            }
            public static class Own {
                private static final int n=5;
                public static int literal(){return n;}
                public static int outside(){return Outer.n;}
            }
        }"#;
        let methods = exports("Outer.java", source);
        let method = |name: &str| methods.iter().find(|f| f.name == name).unwrap();
        for name in ["next", "after", "qualified", "outside"] {
            assert!(
                method(name)
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("static field")),
                "{name}: {methods:?}"
            );
        }
        for name in ["param", "local", "literal"] {
            assert_eq!(method(name).blocker, None, "{name}: {methods:?}");
        }
    }

    #[test]
    fn singleton_initializers_are_stateful_at_both_assignment_sites() {
        for source in [
            "public interface T { int VALUE=Registry.getInstance().value(); static int read(){return VALUE;} }",
            "public class T { static final int VALUE; static { VALUE=Registry.getInstance().value(); } public static int read(){return VALUE;} }",
        ] {
            assert!(
                exports("T.java", source)[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("static field"))
            );
        }
    }

    #[test]
    fn static_initializer_chains_propagate_state_but_not_literals() {
        for source in [
            "public interface T { int VALUE=Registry.getInstance().value(); int COPY=VALUE; int LAST=T.COPY+1; static int read(){return LAST;} static int clean(){return TWO;} int ONE=1; int TWO=ONE+1; }",
            "public class T { static final int LAST=T.COPY; static final int COPY=T.VALUE; static final int VALUE=Registry.getInstance().value(); public static int read(){return LAST;} public static int clean(){return TWO;} static final int ONE=1, TWO=ONE+1; }",
            "public class T { static final int VALUE=Registry.getInstance().value(); static final int COPY; static final int TWO; static { COPY=VALUE; int VALUE=1; TWO=VALUE+1; } public static int read(){return COPY;} public static int clean(){return TWO;} }",
        ] {
            let fns = exports("T.java", source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("static field")),
                "{fns:?}"
            );
            assert_eq!(fns[1].blocker, None, "{fns:?}");
        }
    }

    #[test]
    fn qualified_initializer_ignores_trivia_but_respects_local_owners() {
        let src = r#"package demo;
public class T {
  static final int VALUE = Registry.getInstance().value();
  static final int COPY = demo /* package */ . T . VALUE;
  public static int read() { return demo . T . COPY; }
  public static int local() { Holder demo = new Holder(); return demo . T . VALUE; }
}"#;
        let fns = exports("demo/T.java", src);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("static field")),
            "{fns:?}"
        );
        assert_eq!(fns[1].blocker, None, "{fns:?}");
    }

    #[test]
    fn enhanced_for_resolves_the_iterable_before_binding_the_variable() {
        let source = r#"public class Outer {
            private static int[] items;
            public static class Inner {
                public static int read(){int total=0; for (int items : items) total+=items; return total;}
                public static int clean(int[] input){int total=0; for (int items : input) {total+=items;} return total;}
            }
        }"#;
        let fns = exports("Outer.java", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("static field")),
            "{fns:?}"
        );
        assert_eq!(fns[1].blocker, None, "{fns:?}");
    }

    #[test]
    fn inherited_calls_shadow_imports_only_in_their_own_subclasses() {
        let source = r#"import static java.lang.System.getenv;
class Base { protected static String getenv(String s) {return s;} }
class Parent extends Base {}
public class Outer extends Parent {
    public static String home() { return getenv("HOME"); }
}
class Reader { static String home() { return getenv("HOME"); } }"#;
        assert_eq!(exports("Outer.java", source)[0].blocker, None);
        let mut facts = FileFacts::default();
        crate::lang::effects::scan_risks(crate::lang::Lang::Java, source, &mut facts);
        assert_eq!(facts.risks.get(&Risk::SharedState), Some(&vec![7]));
    }

    #[test]
    fn a_nested_type_must_not_shadow_the_runtime_package() {
        let source = "public class Outer { public static int ok(){return 1;} public static class rustanything { public static int inc(int i){return i+1;} } }";
        let methods = exports("Outer.java", source);
        assert_eq!(methods[0].blocker, None);
        assert!(
            methods[1]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("runtime package"))
        );
    }

    #[test]
    fn discover_deduplicates_deps_when_merging_pom_and_gradle_in_same_dir() {
        let root = crate::app::temp_dir("java-dedup-merged").unwrap();
        std::fs::write(
            root.join("pom.xml"),
            "<project><artifactId>demo</artifactId><dependencies>\
             <dependency><groupId>com.google.guava</groupId><artifactId>guava</artifactId></dependency>\
             <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><scope>test</scope></dependency>\
             </dependencies></project>",
        )
        .unwrap();
        std::fs::write(
            root.join("build.gradle"),
            "dependencies {\n    implementation 'com.google.guava:guava:33.0.0-jre'\n    implementation 'org.slf4j:slf4j-api:2.0.12'\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n}\n",
        )
        .unwrap();

        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(ws.packages.len(), 1);
        assert_eq!(
            ws.packages[0]
                .deps
                .iter()
                .filter(|d| d.as_str() == "com.google.guava:guava")
                .count(),
            1
        );
        assert!(
            ws.packages[0]
                .deps
                .contains(&"org.slf4j:slf4j-api".to_string())
        );
        assert_eq!(
            ws.packages[0]
                .dev_deps
                .iter()
                .filter(|d| d.as_str() == "org.junit.jupiter:junit-jupiter")
                .count(),
            1
        );
    }

    #[test]
    fn resolve_strips_only_one_wildcard_suffix() {
        let ws = Workspace {
            packages: vec![Package {
                name: "app".into(),
                dir: String::new(),
                src_root: "src".into(),
                deps: vec![],
                dev_deps: vec![],
                namespaces: vec![],
            }],
            files: vec![],
        };
        let index = HashMap::from([("src/a/b.java", 0)]);
        let dirs = DirIndex(HashMap::new());
        assert!(matches!(
            resolve("a.b.*", &index, &ws, &dirs),
            crate::lang::Resolution::File(0)
        ));
    }
}
