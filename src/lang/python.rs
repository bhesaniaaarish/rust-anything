//! Python: packages, imports, risks, the PyPI-to-crate table, and exported functions and
//! classes with type hints mapped into the TS-like type dialect.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use tree_sitter::Node;

use super::syntax::{self, named_children, text};
use crate::risks::{Risk, regex_needs_fancy};
use crate::ts::deps::CrateMatch;
use crate::ts::discover::{FileKind, Package, SourceFile, Workspace};
use crate::ts::exports::{ExportedClass, ExportedFn, Param};
use crate::ts::scan::{FileFacts, Import};

fn language() -> tree_sitter::Language {
    tree_sitter_python::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "venv",
    ".venv",
    "env",
    "__pycache__",
    "build",
    "dist",
    "site-packages",
    ".tox",
    ".nox",
    "target",
    "fixtures",
    "examples",
    "docs",
];

// ---- discovery -------------------------------------------------------------------------------

pub fn discover(root: &Path) -> Result<Workspace> {
    let mut manifests = Vec::new();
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
        if matches!(name, "pyproject.toml" | "setup.py" | "setup.cfg") {
            let dir = rel
                .rsplit_once('/')
                .map_or(String::new(), |(d, _)| d.to_string());
            if !manifests.contains(&dir) {
                manifests.push(dir);
            }
        } else if name.ends_with(".py") && name != "setup.py" && name != "conftest.py" {
            let is_test = name.starts_with("test_")
                || name.ends_with("_test.py")
                || rel
                    .split('/')
                    .any(|p| matches!(p, "tests" | "test" | "testing"));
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
    let mut packages: Vec<Package> = manifests
        .iter()
        .map(|dir| read_package(root, dir))
        .collect();
    if !packages.iter().any(|p| p.dir.is_empty()) {
        packages.push(read_package(root, ""));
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

fn read_package(root: &Path, dir: &str) -> Package {
    let join = |name: &str| {
        if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        }
    };
    let mut name = None;
    let mut deps = Vec::new();
    if let Ok(text) = std::fs::read_to_string(root.join(join("pyproject.toml")))
        && let Ok(doc) = super::without_bom(&text).parse::<toml_edit::DocumentMut>()
    {
        name = doc
            .get("project")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
            .map(normalized_name)
            .filter(|n| !n.is_empty())
            .or_else(|| {
                doc.get("tool")
                    .and_then(|t| t.get("poetry"))
                    .and_then(|p| p.get("name"))
                    .and_then(|n| n.as_str())
                    .map(normalized_name)
                    .filter(|n| !n.is_empty())
            });
        if let Some(list) = doc
            .get("project")
            .and_then(|p| p.get("dependencies"))
            .and_then(|d| d.as_array())
        {
            deps.extend(
                list.iter()
                    .filter_map(|d| d.as_str())
                    .filter_map(requirement_name),
            );
        }
        if doc
            .get("project")
            .and_then(|p| p.get("dynamic"))
            .and_then(|d| d.as_array())
            .is_some_and(|items| items.iter().any(|i| i.as_str() == Some("dependencies")))
            && let Some(file) = doc
                .get("tool")
                .and_then(|t| t.get("setuptools"))
                .and_then(|s| s.get("dynamic"))
                .and_then(|d| d.get("dependencies"))
                .and_then(|d| d.get("file"))
            && let Ok(canon) = root.canonicalize()
        {
            let mut seen = BTreeSet::new();
            let paths = file.as_str().into_iter().chain(
                file.as_array()
                    .into_iter()
                    .flat_map(|a| a.iter().filter_map(|v| v.as_str())),
            );
            for path in paths.filter(|p| !Path::new(p).is_absolute()) {
                requirements_from(&canon, &root.join(dir).join(path), &mut deps, &mut seen);
            }
        }
        if let Some(t) = doc
            .get("tool")
            .and_then(|t| t.get("poetry"))
            .and_then(|p| p.get("dependencies"))
            .and_then(|d| d.as_table_like())
        {
            deps.extend(
                t.iter()
                    .map(|(k, _)| normalized_name(k))
                    .filter(|k| k != "python"),
            );
        }
    }
    if let Ok(text) = std::fs::read_to_string(root.join(join("setup.cfg"))) {
        deps.extend(setup_cfg_requirements(&text));
        if let Ok(canon) = root.canonicalize() {
            let mut seen = BTreeSet::new();
            for path in setup_cfg_requirement_files(&text) {
                if !Path::new(&path).is_absolute() {
                    requirements_from(&canon, &root.join(dir).join(path), &mut deps, &mut seen);
                }
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(root.join(join("setup.py"))) {
        deps.extend(setup_py_requirements(&text));
    }
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    requirements_from(
        &root_canon,
        &root.join(join("requirements.txt")),
        &mut deps,
        &mut BTreeSet::new(),
    );
    let mut unique_deps = Vec::with_capacity(deps.len());
    for dep in deps {
        if !unique_deps.contains(&dep) {
            unique_deps.push(dep);
        }
    }
    let src = join("src");
    Package {
        name: name.unwrap_or_else(|| {
            if dir.is_empty() {
                root.file_name()
                    .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
            } else {
                dir.to_string()
            }
        }),
        src_root: if root.join(&src).is_dir() {
            src
        } else {
            dir.to_string()
        },
        dir: dir.to_string(),
        deps: unique_deps,
        dev_deps: Vec::new(),
        namespaces: Vec::new(),
    }
}

/// A string literal, implicitly joined literals or either in parentheses: the left side of `%`
/// formatting.
fn is_string_literal(node: Node) -> bool {
    match node.kind() {
        "string" | "concatenated_string" => true,
        "parenthesized_expression" => {
            // Comments and `\` line continuations are extras in tree-sitter's Python grammar:
            // `("%s"  # note\n) % x`.
            let mut cursor = node.walk();
            let inner: Vec<Node> = node
                .named_children(&mut cursor)
                .filter(|c| !c.is_extra())
                .collect();
            matches!(inner.as_slice(), [only] if is_string_literal(*only))
        }
        _ => false,
    }
}

/// `requests>=2.0; python_version>"3"` -> `requests`.
/// `None` when the line points at a VCS checkout, an archive URL or a local file. Those are not
/// packages a registry serves: reading the first run of letters names `git+https://...` as `git`
/// and `./vendor/foo.whl` as `.`.
fn requirement_name(spec: &str) -> Option<String> {
    let spec = spec.trim();
    let name: String = spec
        .chars()
        .take_while(|c| c.is_alphanumeric() || "-_.".contains(*c))
        .collect();
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let rest = spec[name.len()..].trim_start();
    // A trailing `# comment` after the name leaves the name intact.
    let carried = rest.is_empty()
        || rest.starts_with(['[', '(', '=', '<', '>', '!', '~', ';', ',', '@', '#']);
    carried.then(|| normalized_name(&name))
}

/// `install_requires` under `[options]` in a `setup.cfg`: a single value on the `=` line,
/// indented continuation lines, or both. Comments (`#` or `;`) and blank lines inside the block
/// do not end it; `[options.extras_require]` and other sections are ignored.
fn setup_cfg_requirements(text: &str) -> Vec<String> {
    let values = setup_cfg_install_requires(text);
    if values.first().is_some_and(|v| v.starts_with("file:")) {
        return Vec::new();
    }
    values.iter().filter_map(|v| requirement_name(v)).collect()
}

/// The files of `install_requires = file: a.txt, b.txt`, which setuptools reads the requirements
/// from.
fn setup_cfg_requirement_files(text: &str) -> Vec<String> {
    setup_cfg_install_requires(text)
        .join(",")
        .strip_prefix("file:")
        .into_iter()
        .flat_map(|files| files.split(','))
        .map(|file| file.trim().to_string())
        .filter(|file| !file.is_empty())
        .collect()
}

/// The lines of the `install_requires` value, without its comments and blank lines.
fn setup_cfg_install_requires(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_options = false;
    let mut option = None;
    for raw in super::without_bom(text).lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if let Some((start, is_install_requires)) = option
            && indent > start
        {
            if is_install_requires {
                out.push(trimmed.to_string());
            }
            continue;
        }
        if trimmed.starts_with('[')
            && let Some(end) = trimmed.find(']')
        {
            in_options = trimmed[1..end].trim() == "options";
            option = None;
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(['=', ':']) {
            let is_install_requires = in_options && key.trim() == "install_requires";
            option = Some((indent, is_install_requires));
            let value = value.trim();
            if is_install_requires && !value.is_empty() && !value.starts_with(['#', ';']) {
                out.push(value.to_string());
            }
        } else {
            option = None;
        }
    }
    out
}

/// String literals inside `install_requires=[...]` of a `setup(...)` call in `setup.py`.
fn setup_py_requirements(raw: &str) -> Vec<String> {
    let source = super::without_bom(raw);
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    syntax::walk(tree.root_node(), |node| {
        if node.kind() != "call" {
            return;
        }
        let is_setup = node.child_by_field_name("function").is_some_and(|f| {
            let name = text(f, source);
            name == "setup" || name.ends_with(".setup")
        });
        if !is_setup {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        for arg in named_children(args) {
            if arg.kind() != "keyword_argument" {
                continue;
            }
            let Some(kname) = arg.child_by_field_name("name") else {
                continue;
            };
            if text(kname, source) != "install_requires" {
                continue;
            }
            let Some(val) = arg.child_by_field_name("value") else {
                continue;
            };
            if !matches!(val.kind(), "list" | "tuple") {
                continue;
            }
            for item in named_children(val) {
                if let Some(s) = plain_string_literal(item, source) {
                    out.extend(requirement_name(&s));
                }
            }
        }
    });
    out
}

/// The packages a requirements file names, following `-r` / `--requirement` includes: a file that
/// is reached twice is read once, and a cycle stops instead of recursing. `pip` resolves an include
/// against the directory of the file that names it, not the project root.
fn requirements_from(
    root_canon: &Path,
    file: &Path,
    out: &mut Vec<String>,
    seen: &mut BTreeSet<std::path::PathBuf>,
) {
    let Ok(key) = std::fs::canonicalize(file) else {
        return;
    };
    if !key.starts_with(root_canon) || !seen.insert(key.clone()) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&key) else {
        return;
    };
    let dir = key.parent().unwrap_or(Path::new(""));
    let mut continued = String::new();
    let mut lines = super::without_bom(&text).lines().peekable();
    while let Some(mut physical) = lines.next() {
        if !physical.trim_start().starts_with('#')
            && let Some(prefix) = physical.strip_suffix('\\')
        {
            if lines.peek().is_some() {
                continued.push_str(prefix);
                continue;
            }
            // With no line left to join, pip reads what it has.
            physical = prefix;
        }
        let joined;
        let line = if continued.is_empty() {
            physical
        } else {
            continued.push_str(physical);
            joined = std::mem::take(&mut continued);
            &joined
        }
        .trim();
        if let Some(rest) = line
            .strip_prefix("--requirement")
            .or_else(|| line.strip_prefix("-r"))
        {
            let rest = rest.trim_start_matches(['=', ' ', '\t']);
            // Pip starts an inline comment only when whitespace precedes the hash.
            let included = rest
                .match_indices('#')
                .find(|(index, _)| *index == 0 || rest[..*index].ends_with(char::is_whitespace))
                .map_or(rest, |(index, _)| &rest[..index])
                .trim();
            // Only send quoted paths through the shell lexer. Plain paths retain
            // their original spelling, including Windows path separators.
            let quoted;
            let included = if let Some(quote @ ('\'' | '"')) = included.chars().next() {
                quoted = crate::app::shell_split(included).ok();
                if let Some([path]) = quoted.as_deref() {
                    path
                } else {
                    // The command lexer rejects shell syntax even in some quoted
                    // literals. Keep the simple quoted spelling for those filenames.
                    included[1..].strip_suffix(quote).unwrap_or("")
                }
            } else {
                included
            };
            if !included.is_empty() && !Path::new(included).is_absolute() {
                requirements_from(root_canon, &dir.join(included), out, seen);
            }
            continue;
        }
        if line.is_empty() || line.starts_with(['#', '-']) {
            continue;
        }
        // Pip treats a bare archive argument as a file, even without a directory prefix.
        // An explicit project requirement such as `local.whl==1.0` still names a package.
        let candidate = line
            .match_indices('#')
            .find(|(index, _)| line[..*index].ends_with(char::is_whitespace))
            .map_or(line, |(index, _)| line[..index].trim_end())
            .to_ascii_lowercase();
        if !candidate.contains(char::is_whitespace)
            && !candidate.contains('@')
            && [
                ".zip",
                ".whl",
                ".tar.bz2",
                ".tbz",
                ".tar.gz",
                ".tgz",
                ".tar",
                ".tar.xz",
                ".txz",
                ".tlz",
                ".tar.lz",
                ".tar.lzma",
            ]
            .iter()
            .any(|ext| candidate.ends_with(ext))
        {
            continue;
        }
        out.extend(requirement_name(line));
    }
}

/// A distribution name as pip compares it (PEP 503): `Core_Lib.x` -> `core-lib-x`.
fn normalized_name(name: &str) -> String {
    name.split(['-', '_', '.'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_lowercase()
}

// ---- scanning --------------------------------------------------------------------------------

/// The names `from module import *` binds that `scan` reads the environment or the machine by.
const READ_BY_NAME: &[(&str, &str)] = &[
    ("os", "environ"),
    ("os", "getpid"),
    ("os", "getppid"),
    ("os", "getlogin"),
    ("os", "getuid"),
    ("os", "geteuid"),
    ("os", "getgid"),
    ("os", "getegid"),
    ("os", "getgroups"),
    ("os", "uname"),
    ("os", "cpu_count"),
    ("os", "getcwdb"),
    ("os.path", "expanduser"),
    ("os.path", "expandvars"),
    ("os.path", "abspath"),
    ("os.path", "realpath"),
    ("pathlib", "Path"),
    ("socket", "gethostname"),
    ("getpass", "getuser"),
    ("tempfile", "gettempdir"),
    ("multiprocessing", "cpu_count"),
    ("platform", "node"),
    ("platform", "uname"),
    ("locale", "getlocale"),
    ("locale", "getpreferredencoding"),
    ("locale", "getencoding"),
    ("locale", "getdefaultlocale"),
    ("locale", "localeconv"),
    ("locale", "nl_langinfo"),
    ("datetime", "datetime"),
    ("datetime", "date"),
    ("time", "tzname"),
    ("time", "timezone"),
    ("time", "altzone"),
    ("time", "daylight"),
    ("shutil", "get_terminal_size"),
    ("os", "get_terminal_size"),
    ("shutil", "disk_usage"),
    ("os", "getloadavg"),
    ("os", "times"),
    ("shutil", "which"),
    ("platform", "system"),
    ("platform", "machine"),
    ("platform", "processor"),
    ("platform", "release"),
    ("platform", "version"),
    ("platform", "platform"),
    ("platform", "architecture"),
    ("platform", "python_version"),
    ("platform", "python_version_tuple"),
    ("platform", "python_implementation"),
    ("platform", "libc_ver"),
    ("platform", "mac_ver"),
    ("platform", "win32_ver"),
    ("platform", "freedesktop_os_release"),
    ("sys", "argv"),
    ("sys", "orig_argv"),
    ("sys", "executable"),
];

/// Attributes that read the running process however they are used, not only when called: the
/// environment, the command line and interpreter it was started with, and the time zone.
const READ_AS_VALUE: &[&str] = &[
    "os.environ",
    "sys.argv",
    "sys.orig_argv",
    "sys.executable",
    "time.tzname",
    "time.timezone",
    "time.altzone",
    "time.daylight",
];

/// Local names of imported modules and functions, to the dotted name they have in their module:
/// `import re as regex` gives `regex` -> `re`; `from re import sub as s` gives `s` -> `re.sub`.
/// Only the imports `keep` accepts count; a later binding of a name replaces an earlier one.
fn import_aliases(
    root: Node,
    source: &str,
    keep: &dyn Fn(Node) -> bool,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    syntax::walk(root, |node| match node.kind() {
        "import_statement" | "import_from_statement" if !keep(node) => {}
        "import_statement" => {
            for child in named_children(node) {
                match child.kind() {
                    "aliased_import" => {
                        if let (Some(name), Some(alias)) = (
                            child.child_by_field_name("name"),
                            child.child_by_field_name("alias"),
                        ) {
                            out.insert(
                                text(alias, source).to_string(),
                                text(name, source).to_string(),
                            );
                        }
                    }
                    // `import datetime` binds `datetime`; `import a.b` binds `a`. A later
                    // import of the name replaces what an earlier one bound.
                    "dotted_name" | "identifier" => {
                        let name = text(child, source);
                        let first = name.split('.').next().unwrap_or(name).trim();
                        if !first.is_empty() {
                            out.insert(first.to_string(), first.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        "import_from_statement" => {
            let Some(module) = node.child_by_field_name("module_name") else {
                return;
            };
            let module = text(module, source);
            if module.starts_with('.') {
                return;
            }
            if named_children(node)
                .iter()
                .any(|c| c.kind() == "wildcard_import")
            {
                for &(from, name) in READ_BY_NAME {
                    if module == from {
                        out.insert(name.to_string(), format!("{from}.{name}"));
                    }
                }
            }
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let (orig, local) = match name.kind() {
                    "aliased_import" => (
                        name.child_by_field_name("name"),
                        name.child_by_field_name("alias"),
                    ),
                    _ => (Some(name), Some(name)),
                };
                if let (Some(orig), Some(local)) = (orig, local) {
                    out.insert(
                        text(local, source).to_string(),
                        format!("{module}.{}", text(orig, source)),
                    );
                }
            }
        }
        _ => {}
    });
    out
}

// A conditional import or copy adds a possible target for just that name.
// Keeping alternative targets on the name avoids branching the whole scope.
type ImportedBindings = HashMap<String, BTreeSet<String>>;

fn primary_bindings(aliases: &ImportedBindings) -> HashMap<String, String> {
    aliases
        .iter()
        .filter_map(|(name, paths)| paths.first().map(|path| (name.clone(), path.clone())))
        .collect()
}

fn resolved_names(name: &str, aliases: &ImportedBindings) -> BTreeSet<String> {
    let (root, tail) = name
        .split_once('.')
        .map_or((name, ""), |(root, _)| (root, &name[root.len()..]));
    match aliases.get(root) {
        Some(paths) => paths.iter().map(|path| format!("{path}{tail}")).collect(),
        None if requires_import(name) => BTreeSet::new(),
        None => BTreeSet::from([name.to_string()]),
    }
}

/// Exported functions use the final module bindings. Replay the same ordered
/// imports and assignments as the scan, without rechecking nested bodies.
fn module_bindings(root: Node, source: &str) -> ImportedBindings {
    walk_imported_uses(root, source, HashMap::new(), None)
}

pub(super) fn module_import_aliases(source: &str) -> HashMap<String, String> {
    let Some(tree) = parse(source) else {
        return HashMap::new();
    };
    primary_bindings(&module_bindings(tree.root_node(), source))
}

/// The function a node is written inside, if any.
fn enclosing_function(node: Node) -> Option<Node> {
    std::iter::successors(node.parent(), |n| n.parent()).find(|n| n.kind() == "function_definition")
}

/// `callee` with its first segment replaced by what that name was imported as.
fn resolve_alias(callee: &str, aliases: &HashMap<String, String>) -> String {
    let (first, rest) = callee.split_once('.').map_or((callee, ""), |(f, r)| (f, r));
    match aliases.get(first) {
        Some(full) if rest.is_empty() => full.clone(),
        Some(full) => format!("{full}.{rest}"),
        None => callee.to_string(),
    }
}

/// A dotted reference without formatting or parentheses around it.
fn dotted_reference(node: Node, source: &str) -> Option<String> {
    let mut node = unwrap_parens(node);
    let mut parts = Vec::new();
    loop {
        match node.kind() {
            "identifier" => {
                parts.push(text(node, source));
                parts.reverse();
                return Some(parts.join("."));
            }
            "attribute" => {
                parts.push(text(node.child_by_field_name("attribute")?, source));
                node = unwrap_parens(node.child_by_field_name("object")?);
            }
            _ => return None,
        }
    }
}

/// A use of `os.environ`, `sys.argv` or another of [`READ_AS_VALUE`]: written out, or by the name
/// it was imported as. The import itself, an attribute that is only called `environ`
/// (`request.environ`) and a keyword's label, in a call or a `case` pattern, are not uses.
fn process_values(node: Node, source: &str, aliases: &ImportedBindings) -> BTreeSet<String> {
    // Each value above is a module and a member. Replacing the first
    // segment with an alias cannot shorten a longer chain. We still visit
    // the object below, so os.environ.get and (sys.argv).copy are covered.
    if node.kind() == "attribute"
        && node
            .child_by_field_name("object")
            .is_some_and(|obj| unwrap_parens(obj).kind() != "identifier")
    {
        return BTreeSet::new();
    }
    let Some(name) = dotted_reference(node, source) else {
        return BTreeSet::new();
    };
    let mut values = resolved_names(&name, aliases);
    values.retain(|name| READ_AS_VALUE.contains(&name.as_str()));
    if !values.is_empty()
        && node.parent().is_some_and(|p| match p.kind() {
            "dotted_name" | "aliased_import" | "keyword_pattern" => true,
            "attribute" => p.child_by_field_name("attribute") == Some(node),
            "keyword_argument" => p.child_by_field_name("name") == Some(node),
            _ => false,
        })
    {
        values.clear();
    }
    values
}

/// A set written as the last operand of `in` or `not in` is gone once it has answered, so its order
/// is never seen. In `x in {'a'} in y` the set goes on to `y`, and a set held by a name may be
/// iterated anywhere, so both stay a risk.
fn only_tested(set: Node) -> bool {
    let mut node = set;
    while let Some(parent) = node.parent()
        && parent.kind() == "parenthesized_expression"
    {
        node = parent;
    }
    // Comments and line continuations are siblings too.
    let code = |n: &Node| !n.is_extra();
    node.parent()
        .is_some_and(|p| p.kind() == "comparison_operator")
        && std::iter::successors(node.next_sibling(), Node::next_sibling)
            .find(code)
            .is_none()
        && std::iter::successors(node.prev_sibling(), Node::prev_sibling)
            .find(code)
            .is_some_and(|op| matches!(op.kind(), "in" | "not in"))
}

/// Parses a Python file; `None` only when the grammar cannot be loaded.
pub fn parse(source: &str) -> Option<tree_sitter::Tree> {
    #[cfg(test)]
    if source.contains(COUNTED_PARSE) {
        COUNTED_PARSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    syntax::parse(&language(), source)
}

#[cfg(test)]
pub(crate) const COUNTED_PARSE: &str = "# count the parses of this file";

#[cfg(test)]
pub(crate) static COUNTED_PARSES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub fn scan(source: &str) -> FileFacts {
    scan_in(source, parse(source).as_ref())
}

/// `scan` on a tree the caller already parsed from `source`.
pub fn scan_in(source: &str, tree: Option<&tree_sitter::Tree>) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::Python),
        ..FileFacts::default()
    };
    let Some(tree) = tree else {
        return facts;
    };
    let root = tree.root_node();
    facts.parse_errors = usize::from(root.has_error());
    let containers = module_container_names(root, source);
    let mut container_bindings = HashMap::new();
    let add = |facts: &mut FileFacts, risk: Risk, node: Node| {
        facts
            .risks
            .entry(risk)
            .or_default()
            .push(syntax::line(node));
    };
    // Resolve references under the same bindings as the export check. A
    // module-wide alias table confuses parameter declarations with reads.
    let mut uses = HashMap::<_, BTreeSet<_>>::new();
    visit_imported_uses(root, source, HashMap::new(), |node, resolved| {
        uses.entry(node.id()).or_default().insert(resolved);
    });
    let mut writes_shared = |node| {
        !containers.is_empty()
            && container_write(node, source, &containers, &mut container_bindings).is_some()
    };
    syntax::walk(root, |node| match node.kind() {
        "import_statement" => {
            for child in named_children(node) {
                let name = child.child_by_field_name("name").unwrap_or(child);
                facts.imports.push(Import {
                    specifier: text(name, source).to_string(),
                    type_only: false,
                    dynamic: false,
                });
            }
        }
        "import_from_statement" => {
            let Some(module) = node.child_by_field_name("module_name") else {
                return;
            };
            let module = text(module, source).to_string();
            facts.imports.push(Import {
                specifier: module.clone(),
                type_only: false,
                dynamic: false,
            });
            // `from pkg import sub` may name a submodule.
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let name = name.child_by_field_name("name").unwrap_or(name);
                let sep = if module.ends_with('.') { "" } else { "." };
                facts.imports.push(Import {
                    specifier: format!("{module}{sep}{}", text(name, source)),
                    type_only: true,
                    dynamic: false,
                });
            }
        }
        "call" => {
            if writes_shared(node) {
                add(&mut facts, Risk::SharedState, node);
            }
            let Some(function) = node.child_by_field_name("function") else {
                return;
            };
            // `from re import sub`, `import re as regex`: the scan judges the name the module has.
            // A closure may be called before and after an import changes
            // its binding. Count each risk once at this call site.
            let mut reported = BTreeSet::new();
            let mut add = |facts: &mut FileFacts, risk, node| {
                if reported.insert(risk) {
                    add(facts, risk, node);
                }
            };
            let mut record = |callee: &str| match callee {
                "eval" | "exec" | "compile" | "__import__" | "importlib.import_module" => {
                    add(&mut facts, Risk::DynamicCode, node)
                }
                "getattr" | "setattr" | "hasattr" | "delattr" | "isinstance" | "type" => {
                    add(&mut facts, Risk::DynamicTyping, node);
                }
                "globals" | "locals" | "vars" => add(&mut facts, Risk::Reflection, node),
                _ if super::effects::python_clock_read(callee) => {
                    add(&mut facts, Risk::ClockAndRandom, node);
                }
                "set" | "frozenset" if !only_tested(node) => {
                    add(&mut facts, Risk::UnorderedIteration, node)
                }
                "threading.Thread"
                | "Thread"
                | "ThreadPoolExecutor"
                | "ProcessPoolExecutor"
                | "asyncio.gather" => {
                    add(&mut facts, Risk::Concurrency, node);
                }
                "re.compile" | "re.match" | "re.search" | "re.fullmatch" | "re.sub" | "re.subn"
                | "re.split" | "re.findall" | "re.finditer" => {
                    let pattern = node
                        .child_by_field_name("arguments")
                        .and_then(|a| named_children(a).into_iter().next())
                        // An f-string builds its pattern at runtime.
                        .filter(|a| {
                            a.kind() == "string"
                                && !named_children(*a)
                                    .iter()
                                    .any(|c| c.kind() == "interpolation")
                        });
                    match pattern {
                        Some(p)
                            if regex_needs_fancy(text(p, source), "")
                                || crate::risks::regex_classes_differ(text(p, source)) =>
                        {
                            add(&mut facts, Risk::RegexSyntax, node)
                        }
                        Some(_) => {}
                        None => add(&mut facts, Risk::DynamicRegex, node),
                    }
                }
                // `os.environ` and `sys.argv` themselves are read below, however they are used.
                "os.getenv"
                | "os.getcwd"
                | "os.getcwdb"
                | "getenv"
                | "os.path.expanduser"
                | "os.path.expandvars"
                | "os.path.abspath"
                | "os.path.realpath"
                | "os.getpid"
                | "os.getppid"
                | "os.getlogin"
                | "os.getuid"
                | "os.geteuid"
                | "os.getgid"
                | "os.getegid"
                | "os.getgroups"
                | "os.cpu_count"
                | "getpass.getuser"
                | "tempfile.gettempdir"
                | "multiprocessing.cpu_count"
                | "platform.node"
                | "os.uname"
                | "platform.uname"
                | "socket.gethostname" => add(&mut facts, Risk::SharedState, node),
                _ if requires_import(callee) => add(&mut facts, Risk::SharedState, node),
                _ if callee.ends_with(".find")
                    || callee.ends_with(".index")
                    || callee.ends_with(".rfind") =>
                {
                    add(&mut facts, Risk::StringOffsets, node);
                }
                _ => {}
            };
            if let Some(callees) = uses.get(&node.id()) {
                for callee in callees {
                    record(callee);
                }
            } else {
                let raw = text(function, source);
                if !requires_import(raw) {
                    record(raw);
                }
            }
        }
        "subscript" if named_children(node).iter().any(|c| c.kind() == "slice") => {
            add(&mut facts, Risk::StringOffsets, node)
        }
        "binary_operator" | "augmented_assignment" => {
            if node.kind() == "augmented_assignment" && writes_shared(node) {
                add(&mut facts, Risk::SharedState, node);
            }
            let op = node
                .child_by_field_name("operator")
                .map_or("", |o| text(o, source));
            match op {
                // `"..." % args` formats a string; only a number's `%` is modulo.
                "%" if node
                    .child_by_field_name("left")
                    .is_some_and(is_string_literal) => {}
                "//" | "%" | "//=" | "%=" => add(&mut facts, Risk::DivisionSemantics, node),
                "**" | "**=" | "<<" | "<<=" => add(&mut facts, Risk::IntegerSemantics, node),
                "&" | "|" | "^" | ">>" | "&=" | "|=" | "^=" | ">>=" => {
                    add(&mut facts, Risk::NumberSemantics, node)
                }
                _ => {}
            }
        }
        "set" | "set_comprehension" if !only_tested(node) => {
            add(&mut facts, Risk::UnorderedIteration, node)
        }
        "decorator" if crate::risks::compiled_by(text(node, source)).is_some() => {
            add(&mut facts, Risk::AlreadyCompiled, node)
        }
        "typed_parameter" | "typed_default_parameter"
            if node.child_by_field_name("type").is_some_and(|t| {
                let t = text(t, source);
                t.contains("ndarray") || t.contains("NDArray")
            }) =>
        {
            add(&mut facts, Risk::ArrayParameters, node)
        }
        "global_statement" => add(&mut facts, Risk::SharedState, node),
        "attribute" | "identifier" if uses.contains_key(&node.id()) => {
            add(&mut facts, Risk::SharedState, node)
        }
        "raise_statement" | "try_statement" => add(&mut facts, Risk::Exceptions, node),
        "yield" => add(&mut facts, Risk::Generators, node),
        "await" => add(&mut facts, Risk::Async, node),
        "for_statement"
        | "while_statement"
        | "list_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => {
            facts.loops += 1;
            if node.kind() == "for_statement" && writes_shared(node) {
                add(&mut facts, Risk::SharedState, node);
            }
        }
        "for_in_clause" | "as_pattern" | "with_item" if writes_shared(node) => {
            add(&mut facts, Risk::SharedState, node)
        }
        "class_definition" if node.child_by_field_name("superclasses").is_some() => {
            add(&mut facts, Risk::ClassInheritance, node)
        }
        "function_definition" => {
            if text(node, source).starts_with("async") {
                add(&mut facts, Risk::Async, node);
            }
            if node.child_by_field_name("parameters").is_some_and(|p| {
                named_children(p).iter().any(|c| {
                    c.kind() == "identifier"
                        && text(*c, source) != "self"
                        && text(*c, source) != "cls"
                })
            }) {
                add(&mut facts, Risk::DynamicTyping, node);
            }
        }
        "assignment" | "delete_statement" => {
            if writes_shared(node) {
                add(&mut facts, Risk::SharedState, node);
            }
            // Keep the existing monkeypatching diagnostic independent.
            if node.kind() == "assignment"
                && let Some(left) = node.child_by_field_name("left")
            {
                let written = text(left, source);
                if written.contains('.')
                    && !written.starts_with("self.")
                    && written.chars().next().is_some_and(char::is_uppercase)
                {
                    add(&mut facts, Risk::Monkeypatching, node);
                }
            }
        }
        _ => {}
    });
    facts
}

/// Direct module bindings initialized with mutable containers.
fn module_container_names<'s>(root: Node, source: &'s str) -> BTreeSet<&'s str> {
    let mut containers = BTreeSet::new();
    syntax::walk(root, |node| {
        if node.kind() != "assignment" || !at_module_level(node, root) {
            return;
        }
        let (Some(left), Some(mut right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        right = unwrap_parens(right);
        while right.kind() == "assignment" {
            let Some(value) = right.child_by_field_name("right") else {
                return;
            };
            right = unwrap_parens(value);
        }
        // Only zip exact, static tuple/list displays. A subscript target
        // writes through an existing object and never introduces a name.
        let mut pairs = vec![(left, right)];
        while let Some((target, value)) = pairs.pop() {
            let target = unwrap_grouped_target(target);
            let value = unwrap_parens(value);
            if target.kind() == "identifier" {
                if mutable_initializer(value, source) {
                    containers.insert(text(target, source));
                }
            } else if matches!(
                target.kind(),
                "tuple_pattern" | "list_pattern" | "pattern_list"
            ) && matches!(value.kind(), "tuple" | "list" | "expression_list")
            {
                let items = |node| {
                    named_children(node)
                        .into_iter()
                        .filter(|n| !n.is_extra())
                        .collect::<Vec<_>>()
                };
                let left = items(target);
                let right = items(value);
                if left.len() == right.len()
                    && !left
                        .iter()
                        .chain(&right)
                        .any(|n| n.kind().contains("splat"))
                {
                    pairs.extend(left.into_iter().zip(right));
                }
            }
        }
    });
    containers
}

fn mutable_initializer(value: Node, source: &str) -> bool {
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        let node = unwrap_parens(node);
        match node.kind() {
            "list" | "list_comprehension" => return true,
            "dictionary" | "set" | "dictionary_comprehension" | "set_comprehension"
                if node == value =>
            {
                return true;
            }
            "call"
                if node.child_by_field_name("function").is_some_and(|f| {
                    let name = text(f, source);
                    name == "list" || (node == value && matches!(name, "dict" | "set"))
                }) =>
            {
                return true;
            }
            // Repetition produces a list whether it appears on the left or right.
            "binary_operator"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|op| text(op, source) == "*") =>
            {
                pending.extend(node.child_by_field_name("left"));
                pending.extend(node.child_by_field_name("right"));
            }
            _ => {}
        }
    }
    false
}

enum ContainerBinding {
    Local,
    Global,
    Outer,
}

/// Resolve direct writes consistently for the risk ledger and the bridge.
/// The recording can see mutated arguments, but it cannot replay a module cache.
fn container_write<'s>(
    node: Node,
    source: &'s str,
    containers: &BTreeSet<&str>,
    bindings: &mut HashMap<(usize, &'s str), ContainerBinding>,
) -> Option<&'s str> {
    let target = match node.kind() {
        "call" => {
            let callee = unwrap_parens(node.child_by_field_name("function")?);
            if callee.kind() != "attribute"
                || !matches!(
                    text(callee.child_by_field_name("attribute")?, source),
                    "append"
                        | "extend"
                        | "insert"
                        | "clear"
                        | "remove"
                        | "pop"
                        | "popitem"
                        | "reverse"
                        | "sort"
                        | "update"
                        | "setdefault"
                        | "add"
                        | "discard"
                        | "difference_update"
                        | "intersection_update"
                        | "symmetric_difference_update"
                        | "__setitem__"
                        | "__delitem__"
                )
            {
                return None;
            }
            let value = unwrap_parens(callee.child_by_field_name("object")?);
            return module_container(value, source, containers, bindings);
        }
        "assignment" | "augmented_assignment" if node.child_by_field_name("right").is_some() => {
            node.child_by_field_name("left")?
        }
        "for_statement" | "for_in_clause" => node.child_by_field_name("left")?,
        "as_pattern" | "with_item" => node.child_by_field_name("alias")?,
        "delete_statement" => node,
        _ => return None,
    };
    let mut targets = vec![target];
    while let Some(target) = targets.pop() {
        let target = unwrap_parens(target);
        if node.kind() == "augmented_assignment" && target.kind() == "identifier" {
            return module_container(target, source, containers, bindings);
        }
        if target.kind() == "subscript"
            && let Some(value) = target.child_by_field_name("value")
        {
            // In `*CACHE[:], = rows`, tree-sitter attaches the star to
            // the receiver. In a for target it wraps the whole subscript.
            let receiver = if value.kind() == "list_splat" {
                value.named_child(0).unwrap_or(value)
            } else {
                value
            };
            if let Some(name) =
                module_container(unwrap_parens(receiver), source, containers, bindings)
            {
                return Some(name);
            }
        }
        if matches!(
            target.kind(),
            "delete_statement"
                | "as_pattern_target"
                | "expression_list"
                | "list_splat_pattern"
                | "list_splat"
                | "pattern_list"
                | "tuple_pattern"
                | "list_pattern"
                | "tuple"
                | "list"
        ) {
            targets.extend(named_children(target));
        }
    }
    None
}

fn module_container<'s>(
    target: Node,
    source: &'s str,
    containers: &BTreeSet<&str>,
    bindings: &mut HashMap<(usize, &'s str), ContainerBinding>,
) -> Option<&'s str> {
    let name = text(target, source);
    if target.kind() != "identifier" || !containers.contains(name) {
        return None;
    }
    std::iter::successors(target.parent(), |node| node.parent())
        .filter(|scope| match scope.kind() {
            // Defaults and base expressions execute in the enclosing scope.
            "function_definition" | "lambda" | "class_definition" => scope
                .child_by_field_name("body")
                .is_some_and(|body| body.byte_range().contains(&target.start_byte())),
            // Only the first iterable is evaluated outside the comprehension.
            "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression" => named_children(*scope)
                .into_iter()
                .find(|child| child.kind() == "for_in_clause")
                .is_some_and(|first| {
                    !first
                        .children_by_field_name("right", &mut first.walk())
                        .any(|iter| iter.byte_range().contains(&target.start_byte()))
                }),
            _ => false,
        })
        .enumerate()
        // Nested scopes do not capture the class namespace.
        .filter(|(depth, scope)| *depth == 0 || scope.kind() != "class_definition")
        .find_map(|(_, scope)| {
            match bindings
                .entry((scope.id(), name))
                .or_insert_with(|| scope_container_binding(scope, name, source))
            {
                // A class-level global bypasses its namespace, even after
                // assignment. Only ordinary class bindings depend on order.
                ContainerBinding::Global => Some(true),
                _ if scope.kind() == "class_definition" => {
                    class_name_is_bound(scope, target, name, source).then_some(false)
                }
                ContainerBinding::Local => Some(false),
                ContainerBinding::Outer => None,
            }
        })
        .unwrap_or(true)
        .then_some(name)
}

fn class_name_is_bound(scope: Node, target: Node, name: &str, source: &str) -> bool {
    let Some(body) = scope.child_by_field_name("body") else {
        return false;
    };
    let mut bound = false;
    let mut stack = vec![(body, true)];
    while let Some((node, definite)) = stack.pop() {
        if node.start_byte() >= target.start_byte() {
            continue;
        }
        if node.kind() == "assignment" && node.child_by_field_name("right").is_none() {
            continue;
        }
        // Class names resolve at runtime. A possibly empty loop cannot
        // establish a new class binding after the loop or in its else arm.
        let loop_body = if node.kind() == "for_statement" {
            node.child_by_field_name("body")
        } else {
            None
        };
        let may_skip = loop_body.is_some_and(|body| {
            !body.byte_range().contains(&target.start_byte())
                && !node
                    .child_by_field_name("right")
                    .is_some_and(nonempty_literal)
        });
        if node_binding_position(node, name, source)
            .is_some_and(|position| position <= target.start_byte())
        {
            if node.kind() == "delete_statement" {
                bound = false;
            } else if definite && !may_skip {
                bound = true;
            }
        }
        for child in scope_binding_children(node).into_iter().rev() {
            // Preserve fallback to the module if a conditional can skip the
            // assignment. A use in the same arm implies the arm was entered.
            let mut runs = !may_skip || Some(child) != loop_body;
            if child.kind() == "case_clause" {
                runs = child.byte_range().contains(&target.start_byte());
            }
            if matches!(
                node.kind(),
                "if_statement" | "elif_clause" | "while_statement"
            ) && matches!(child.kind(), "block" | "else_clause" | "elif_clause")
                && !child.byte_range().contains(&target.start_byte())
            {
                let condition = node.child_by_field_name("condition").map(unwrap_parens);
                let known = condition.map(|n| n.kind());
                match (child.kind(), known) {
                    ("block", Some("false")) | ("else_clause" | "elif_clause", Some("true")) => {
                        continue;
                    }
                    ("block", Some("true")) => {}
                    ("else_clause", Some("false"))
                        if !named_children(node)
                            .iter()
                            .any(|arm| arm.kind() == "elif_clause") => {}
                    _ => runs = false,
                }
            }
            stack.push((child, definite && runs));
        }
    }
    bound
}

fn nonempty_literal(iterable: Node) -> bool {
    let iterable = unwrap_parens(iterable);
    matches!(
        iterable.kind(),
        "list" | "tuple" | "expression_list" | "set" | "dictionary"
    ) && named_children(iterable).into_iter().any(|child| {
        !child.is_extra() && !matches!(child.kind(), "list_splat" | "dictionary_splat")
    })
}

fn scope_container_binding(scope: Node, name: &str, source: &str) -> ContainerBinding {
    if matches!(
        scope.kind(),
        "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression"
    ) {
        // The iteration targets are local even in the element expression,
        // which precedes them in the source. A walrus binds outside instead.
        return if named_children(scope)
            .into_iter()
            .filter(|child| child.kind() == "for_in_clause")
            .filter_map(|clause| clause.child_by_field_name("left"))
            .any(|left| binding_target_contains(left, name, source))
        {
            ContainerBinding::Local
        } else {
            ContainerBinding::Outer
        };
    }
    let mut bound = Vec::new();
    if let Some(parameters) = scope.child_by_field_name("parameters") {
        for param in named_children(parameters) {
            let target = param
                .child_by_field_name("name")
                .or_else(|| param.named_child(0))
                .unwrap_or(param);
            target_names(target, source, &mut bound);
        }
    }
    if bound.iter().any(|bound| bound == name) {
        return ContainerBinding::Local;
    }
    let mut binding = ContainerBinding::Outer;
    let mut stack: Vec<_> = scope.child_by_field_name("body").into_iter().collect();
    while let Some(node) = stack.pop() {
        // A global declaration applies to the whole scope, including +=.
        if node.kind() == "global_statement"
            && named_children(node)
                .into_iter()
                .any(|id| text(id, source) == name)
        {
            return ContainerBinding::Global;
        }
        if node_binding_position(node, name, source).is_some() {
            binding = ContainerBinding::Local;
        }
        stack.extend(scope_binding_children(node));
    }
    binding
}

fn scope_binding_children(node: Node) -> Vec<Node> {
    match node.kind() {
        "function_definition" | "lambda" => node
            .child_by_field_name("parameters")
            .into_iter()
            .flat_map(named_children)
            .filter_map(|param| param.child_by_field_name("value"))
            .collect(),
        "class_definition" | "case_pattern" => Vec::new(),
        _ => named_children(node),
    }
}

fn node_binding_position(node: Node, name: &str, source: &str) -> Option<usize> {
    let target = match node.kind() {
        "assignment" | "augmented_assignment" | "for_statement" => node.child_by_field_name("left"),
        "named_expression" | "function_definition" | "class_definition" => {
            node.child_by_field_name("name")
        }
        "as_pattern" | "with_item" => node.child_by_field_name("alias"),
        "import_statement" | "import_from_statement" => {
            let mut cursor = node.walk();
            return node
                .children_by_field_name("name", &mut cursor)
                .any(|target| {
                    let local = target.child_by_field_name("alias").unwrap_or(target);
                    text(local, source).split('.').next() == Some(name)
                })
                .then(|| node.end_byte());
        }
        "case_pattern" => {
            return pattern_binds_name(node, name, source).then(|| node.end_byte());
        }
        "delete_statement" => Some(node),
        _ => None,
    };
    target
        .filter(|target| binding_target_contains(*target, name, source))
        .map(|target| match node.kind() {
            // A class uses its namespace in execution order. The RHS and
            // default argument values can still read the earlier binding.
            "assignment"
            | "augmented_assignment"
            | "named_expression"
            | "function_definition"
            | "class_definition" => node.end_byte(),
            "for_statement" => node
                .child_by_field_name("right")
                .unwrap_or(target)
                .end_byte(),
            _ => target.end_byte(),
        })
}

fn pattern_binds_name(pattern: Node, name: &str, source: &str) -> bool {
    let children = named_children(pattern);
    match pattern.kind() {
        "identifier" => text(pattern, source) == name,
        "dotted_name" => children.len() == 1 && text(pattern, source) == name,
        "class_pattern" | "keyword_pattern" => children
            .into_iter()
            .skip(1)
            .any(|child| pattern_binds_name(child, name, source)),
        "dict_pattern" => {
            let mut cursor = pattern.walk();
            pattern
                .children_by_field_name("value", &mut cursor)
                .chain(
                    children
                        .into_iter()
                        .filter(|child| child.kind() == "splat_pattern"),
                )
                .any(|child| pattern_binds_name(child, name, source))
        }
        "case_pattern" | "as_pattern" | "list_pattern" | "tuple_pattern" | "union_pattern"
        | "splat_pattern" => children
            .into_iter()
            .any(|child| pattern_binds_name(child, name, source)),
        _ => false,
    }
}

fn binding_target_contains(target: Node, name: &str, source: &str) -> bool {
    match target.kind() {
        "identifier" => text(target, source) == name,
        "attribute" | "subscript" => false,
        _ => named_children(target)
            .into_iter()
            .any(|child| binding_target_contains(child, name, source)),
    }
}

/// Where a Python import points.
pub enum Resolution {
    File(usize),
    External(String),
    Stdlib,
    Unresolved,
}

/// What [`resolve`] asks of the set of file paths, worked out once for a run: without it every
/// import that is neither a stdlib module nor a library the crate table knows scans every path
/// of the workspace, so a repository of thousands of files takes minutes.
pub struct PathIndex<'a> {
    /// The package source roots and the workspace root (`""`), sorted, without repeats.
    roots: Vec<&'a str>,
    /// Every folder name on a path (all of its components but the file name).
    dir_names: std::collections::HashSet<&'a str>,
    /// The `<module>.py` files by module name: the path and its place in the index.
    modules: HashMap<&'a str, Vec<(&'a str, usize)>>,
}

impl<'a> PathIndex<'a> {
    pub fn new(index: &HashMap<&'a str, usize>, ws: &'a Workspace) -> Self {
        let roots: BTreeSet<&str> = ws
            .packages
            .iter()
            .map(|p| p.src_root.as_str())
            .chain([""])
            .collect();
        let mut dir_names = std::collections::HashSet::new();
        let mut modules: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
        for (&path, &i) in index {
            let mut parts: Vec<&str> = path.split('/').collect();
            let file = parts.pop().unwrap_or_default();
            dir_names.extend(parts);
            if let Some(module) = file.strip_suffix(".py") {
                modules.entry(module).or_default().push((path, i));
            }
        }
        Self {
            roots: roots.into_iter().collect(),
            dir_names,
            modules,
        }
    }
}

/// Resolves `pkg.mod`, `.mod` and `..mod` against the files of the workspace.
pub fn resolve(from: &str, spec: &str, index: &HashMap<&str, usize>, ws: &Workspace) -> Resolution {
    resolve_with(from, spec, index, &PathIndex::new(index, ws))
}

/// [`resolve`] with the lookups of `paths`, which a run builds once and shares.
pub fn resolve_with(
    from: &str,
    spec: &str,
    index: &HashMap<&str, usize>,
    paths: &PathIndex,
) -> Resolution {
    let try_module = |base: &str| -> Option<usize> {
        let base = base.trim_matches('/');
        [format!("{base}.py"), format!("{base}/__init__.py")]
            .iter()
            .find_map(|c| index.get(c.as_str()).copied())
    };
    if spec.starts_with('.') {
        let dots = spec.chars().take_while(|c| *c == '.').count();
        let mut dir: Vec<&str> = from.split('/').collect();
        dir.pop();
        for _ in 1..dots {
            dir.pop();
        }
        let rest = spec[dots..].replace('.', "/");
        let base = if rest.is_empty() {
            dir.join("/")
        } else {
            format!("{}/{rest}", dir.join("/"))
        };
        return try_module(&base).map_or(Resolution::Unresolved, Resolution::File);
    }
    let path = spec.replace('.', "/");
    for &root in &paths.roots {
        let base = if root.is_empty() {
            path.clone()
        } else {
            format!("{root}/{path}")
        };
        if let Some(i) = try_module(&base) {
            return Resolution::File(i);
        }
    }
    let segments: Vec<&str> = spec.split('.').collect();
    // A script's own folder is first on `sys.path`: a module beside the importing file is the
    // workspace's, whatever the package roots are. A module compiled into the interpreter is
    // found before any path is searched, so a sibling `sys.py` never answers `import sys`.
    if !BUILT_IN.contains(&segments[0])
        && let Some((dir, _)) = from.rsplit_once('/')
        && !in_package(dir, index)
        && let Some(i) = try_module(&format!("{dir}/{path}"))
    {
        return Resolution::File(i);
    }
    if let Some(known) = (2..=segments.len())
        .rev()
        .map(|k| segments[..k].join("."))
        .find(|name| lookup(name).is_some())
    {
        return Resolution::External(known);
    }
    let top = segments[0];
    if STDLIB.contains(&top) {
        Resolution::Stdlib
    } else if has_folder(top, index, paths) {
        // A local package imported by a shorter path than its files: still local.
        Resolution::Unresolved
    } else if let Some(module) = module_elsewhere(top, index, paths) {
        // A module in a folder the code puts on `sys.path` itself.
        module
    } else {
        Resolution::External(top.to_lowercase().replace('_', "-"))
    }
}

/// Modules compiled into CPython on Linux, macOS and Windows (`sys.builtin_module_names`): the
/// import system finds them before it looks at `sys.path`, so no file can stand in for them.
/// Other standard-library modules are files, and a script's sibling of the same name wins.
const BUILT_IN: &[&str] = &[
    "sys",
    "builtins",
    "marshal",
    "gc",
    "time",
    "itertools",
    "errno",
    "atexit",
    "_thread",
];

fn in_package(dir: &str, index: &HashMap<&str, usize>) -> bool {
    index.contains_key(format!("{dir}/__init__.py").as_str())
}

/// The workspace's own `<top>.py` in some other folder, for an import no root and no sibling
/// answered: the file when there is one, unresolved when several share the name. A name the
/// crate table knows stays the library.
fn module_elsewhere(
    top: &str,
    index: &HashMap<&str, usize>,
    paths: &PathIndex,
) -> Option<Resolution> {
    if lookup(top).is_some() {
        return None;
    }
    let outside_a_package = |path: &str| {
        !path
            .rsplit_once('/')
            .is_some_and(|(dir, _)| in_package(dir, index))
    };
    let mut found: Vec<usize> = if top.contains('/') {
        // Not a module name, so not in the table by name: the scan the table replaces.
        let file = format!("{top}.py");
        let nested = format!("/{file}");
        each_path(index.iter())
            .filter(|(path, _)| **path == file || path.ends_with(&nested))
            .filter(|(path, _)| outside_a_package(path))
            .map(|(_, i)| *i)
            .collect()
    } else {
        paths.modules.get(top).map_or_else(Vec::new, |files| {
            files
                .iter()
                .filter(|(path, _)| outside_a_package(path))
                .map(|(_, i)| *i)
                .collect()
        })
    };
    // One file is the module, several make it ambiguous; the order they were found in is not
    // part of the answer.
    let first = found.pop()?;
    Some(if found.is_empty() {
        Resolution::File(first)
    } else {
        Resolution::Unresolved
    })
}

#[cfg(test)]
thread_local! {
    static SCANNED_PATHS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn take_scanned_paths() -> usize {
    SCANNED_PATHS.with(|n| n.replace(0))
}

fn each_path<I: Iterator>(paths: I) -> impl Iterator<Item = I::Item> {
    paths.inspect(|_| {
        #[cfg(test)]
        SCANNED_PATHS.with(|n| n.set(n.get() + 1));
    })
}

/// Whether some path of the workspace has a folder called `top`: a local package imported by a
/// shorter path than its files.
fn has_folder(top: &str, index: &HashMap<&str, usize>, paths: &PathIndex) -> bool {
    if top.is_empty() || top.contains('/') {
        // Not a folder name, so not in the set by name: the scan the set replaces.
        return each_path(index.keys())
            .any(|p| p.starts_with(&format!("{top}/")) || p.contains(&format!("/{top}/")));
    }
    paths.dir_names.contains(top)
}

// The version-agnostic list includes Python 3 stdlib modules removed across 3.8–3.13;
// imports of them or their backports therefore still resolve as stdlib.
const STDLIB: &[&str] = &[
    "__future__",
    "__main__",
    "_abc",
    "_aix_support",
    "_ast",
    "_asyncio",
    "_bisect",
    "_blake2",
    "_bz2",
    "_codecs",
    "_codecs_cn",
    "_codecs_hk",
    "_codecs_iso2022",
    "_codecs_jp",
    "_codecs_kr",
    "_codecs_tw",
    "_collections",
    "_collections_abc",
    "_compat_pickle",
    "_compression",
    "_contextvars",
    "_crypt",
    "_csv",
    "_ctypes",
    "_curses",
    "_curses_panel",
    "_datetime",
    "_dbm",
    "_decimal",
    "_dummy_thread",
    "_elementtree",
    "_frozen_importlib",
    "_frozen_importlib_external",
    "_functools",
    "_gdbm",
    "_hashlib",
    "_heapq",
    "_imp",
    "_io",
    "_json",
    "_locale",
    "_lsprof",
    "_lzma",
    "_markupbase",
    "_md5",
    "_msi",
    "_multibytecodec",
    "_multiprocessing",
    "_opcode",
    "_operator",
    "_osx_support",
    "_overlapped",
    "_pickle",
    "_posixshmem",
    "_posixsubprocess",
    "_py_abc",
    "_pydatetime",
    "_pydecimal",
    "_pyio",
    "_pylong",
    "_queue",
    "_random",
    "_scproxy",
    "_sha1",
    "_sha2",
    "_sha3",
    "_signal",
    "_sitebuiltins",
    "_socket",
    "_sqlite3",
    "_sre",
    "_ssl",
    "_stat",
    "_statistics",
    "_string",
    "_strptime",
    "_struct",
    "_symtable",
    "_thread",
    "_threading_local",
    "_tkinter",
    "_tokenize",
    "_tracemalloc",
    "_typing",
    "_uuid",
    "_warnings",
    "_weakref",
    "_weakrefset",
    "_winapi",
    "_wmi",
    "_zoneinfo",
    "abc",
    "aifc",
    "antigravity",
    "argparse",
    "array",
    "ast",
    "asynchat",
    "asyncio",
    "asyncore",
    "atexit",
    "audioop",
    "base64",
    "bdb",
    "binascii",
    "binhex",
    "bisect",
    "builtins",
    "bz2",
    "calendar",
    "cgi",
    "cgitb",
    "chunk",
    "cmath",
    "cmd",
    "code",
    "codecs",
    "codeop",
    "collections",
    "colorsys",
    "compileall",
    "concurrent",
    "configparser",
    "contextlib",
    "contextvars",
    "copy",
    "copyreg",
    "cProfile",
    "crypt",
    "csv",
    "ctypes",
    "curses",
    "dataclasses",
    "datetime",
    "dbm",
    "decimal",
    "difflib",
    "dis",
    "distutils",
    "doctest",
    "dummy_threading",
    "email",
    "encodings",
    "ensurepip",
    "enum",
    "errno",
    "faulthandler",
    "fcntl",
    "filecmp",
    "fileinput",
    "fnmatch",
    "formatter",
    "fractions",
    "ftplib",
    "functools",
    "gc",
    "genericpath",
    "getopt",
    "getpass",
    "gettext",
    "glob",
    "graphlib",
    "grp",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "html",
    "http",
    "idlelib",
    "imaplib",
    "imghdr",
    "imp",
    "importlib",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "keyword",
    "lib2to3",
    "linecache",
    "locale",
    "logging",
    "lzma",
    "macpath",
    "mailbox",
    "mailcap",
    "marshal",
    "math",
    "mimetypes",
    "mmap",
    "modulefinder",
    "msilib",
    "msvcrt",
    "multiprocessing",
    "netrc",
    "nis",
    "nntplib",
    "nt",
    "ntpath",
    "nturl2path",
    "numbers",
    "opcode",
    "operator",
    "optparse",
    "os",
    "ossaudiodev",
    "parser",
    "pathlib",
    "pdb",
    "pickle",
    "pickletools",
    "pipes",
    "pkgutil",
    "platform",
    "plistlib",
    "poplib",
    "posix",
    "posixpath",
    "pprint",
    "profile",
    "pstats",
    "pty",
    "pwd",
    "py_compile",
    "pyclbr",
    "pydoc",
    "pydoc_data",
    "pyexpat",
    "queue",
    "quopri",
    "random",
    "re",
    "readline",
    "reprlib",
    "resource",
    "rlcompleter",
    "runpy",
    "sched",
    "secrets",
    "select",
    "selectors",
    "shelve",
    "shlex",
    "shutil",
    "signal",
    "site",
    "smtpd",
    "smtplib",
    "sndhdr",
    "socket",
    "socketserver",
    "spwd",
    "sqlite3",
    "sre_compile",
    "sre_constants",
    "sre_parse",
    "ssl",
    "stat",
    "statistics",
    "string",
    "stringprep",
    "struct",
    "subprocess",
    "sunau",
    "symbol",
    "symtable",
    "sys",
    "sysconfig",
    "syslog",
    "tabnanny",
    "tarfile",
    "telnetlib",
    "tempfile",
    "termios",
    "test",
    "textwrap",
    "this",
    "threading",
    "time",
    "timeit",
    "tkinter",
    "token",
    "tokenize",
    "tomllib",
    "trace",
    "traceback",
    "tracemalloc",
    "tty",
    "turtle",
    "turtledemo",
    "types",
    "typing",
    "typing_extensions",
    "unicodedata",
    "unittest",
    "urllib",
    "uu",
    "uuid",
    "venv",
    "warnings",
    "wave",
    "weakref",
    "webbrowser",
    "winreg",
    "winsound",
    "wsgiref",
    "xdrlib",
    "xml",
    "xmlrpc",
    "zipapp",
    "zipfile",
    "zipimport",
    "zlib",
    "zoneinfo",
];

// ---- dependencies ----------------------------------------------------------------------------

/// The Rust counterpart of a PyPI package (or import name).
pub fn lookup(package: &str) -> Option<CrateMatch> {
    crate::crates::find("python", package)
}

// ---- exports ---------------------------------------------------------------------------------

/// Decorators that keep a function's behavior as seen by callers.
const SAFE_DECORATORS: &[&str] = &[
    "cache",
    "lru_cache",
    "functools.cache",
    "functools.lru_cache",
    "staticmethod",
];

fn assignment(node: Node<'_>) -> Option<Node<'_>> {
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == "assignment")
}

fn target_names(node: Node<'_>, source: &str, out: &mut Vec<String>) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if node.kind() == "aliased_import" {
            if let Some(alias) = node.child_by_field_name("alias") {
                out.push(text(alias, source).into());
            }
        } else if node.kind() == "identifier" {
            out.push(text(node, source).into());
        } else {
            stack.extend(named_children(node));
        }
    }
}

enum ImportedUseWork<'tree> {
    Visit(Node<'tree>),
    Bind(String, Option<BTreeSet<String>>),
    Invoke(Node<'tree>),
    Iterate(Node<'tree>, Option<ImportedBindings>, Option<usize>),
    EnterComprehension(BTreeSet<String>),
    LeaveComprehension,
}

/// Python evaluates the first iterable in the enclosing scope. The element
/// appears first in the syntax tree but runs after all clauses and filters.
fn comprehension_work<'tree>(
    node: Node<'tree>,
    source: &str,
    aliases: &ImportedBindings,
    stack: &mut Vec<ImportedUseWork<'tree>>,
) {
    let mut targets = BTreeSet::new();
    let mut first = Vec::new();
    let mut body = Vec::new();
    let mut clauses = Vec::new();
    for child in named_children(node) {
        match child.kind() {
            "for_in_clause" => {
                let iterable = if first.is_empty() {
                    &mut first
                } else {
                    &mut clauses
                };
                iterable.extend(
                    child
                        .children_by_field_name("right", &mut child.walk())
                        .map(ImportedUseWork::Visit),
                );
                if let Some(left) = child.child_by_field_name("left") {
                    let mut work = Vec::new();
                    target_work(left, source, None, false, aliases, &mut work);
                    for task in work {
                        if let ImportedUseWork::Bind(name, _) = task {
                            targets.insert(name);
                        } else {
                            // A subscript or attribute target evaluates its object.
                            clauses.push(task);
                        }
                    }
                }
            }
            "if_clause" => clauses.push(ImportedUseWork::Visit(child)),
            _ => body.push(ImportedUseWork::Visit(child)),
        }
    }
    stack.push(ImportedUseWork::LeaveComprehension);
    stack.extend(body.into_iter().rev());
    stack.extend(clauses.into_iter().rev());
    stack.push(ImportedUseWork::EnterComprehension(targets));
    stack.extend(first.into_iter().rev());
}

// Exact lookups use at most three segments. Keep one representative
// per prefix and terminal method for deeper paths (random.*, *.find,
// etc.). Keep existing representatives first so a loop that repeatedly
// appends a member always converges, even for lexicographically earlier paths.
fn join_paths(known: &mut BTreeSet<String>, incoming: BTreeSet<String>) -> bool {
    fn deep_key(path: &str) -> Option<(String, String, String)> {
        let mut parts = path.splitn(4, '.');
        let root = parts.next()?;
        let member = parts.next()?;
        parts.next()?;
        let last = parts.next()?.rsplit('.').next()?;
        Some((root.to_owned(), member.to_owned(), last.to_owned()))
    }
    let before = known.len();
    let mut deep: BTreeSet<_> = known.iter().filter_map(|path| deep_key(path)).collect();
    known.extend(
        incoming
            .into_iter()
            .filter(|path| deep_key(path).is_none_or(|key| deep.insert(key))),
    );
    known.len() != before
}

fn target_work<'tree>(
    node: Node<'tree>,
    source: &str,
    right: Option<Node<'tree>>,
    conditional: bool,
    aliases: &ImportedBindings,
    out: &mut Vec<ImportedUseWork<'tree>>,
) {
    let node = unwrap_grouped_target(node);
    match node.kind() {
        "identifier" => {
            let name = text(node, source);
            let mut paths = right
                .and_then(|right| dotted_reference(right, source))
                .filter(|right| aliases.contains_key(right.split('.').next().unwrap_or(right)))
                .map(|right| resolved_names(&right, aliases));
            if conditional {
                // An unexecuted assignment leaves the prior binding intact.
                let Some(incoming) = paths.take() else { return };
                let mut joined = aliases.get(name).cloned().unwrap_or_default();
                join_paths(&mut joined, incoming);
                paths = Some(joined);
            }
            out.push(ImportedUseWork::Bind(name.into(), paths));
        }
        "attribute" => {
            if let Some(object) = node.child_by_field_name("object") {
                out.push(ImportedUseWork::Visit(object));
            }
        }
        "subscript" => out.extend(named_children(node).into_iter().map(ImportedUseWork::Visit)),
        _ => {
            // Evaluate all matching RHS elements against the same pre-store
            // bindings. Only then execute the queued targets left to right.
            let elements = |n| {
                named_children(n)
                    .into_iter()
                    .filter(|n| !n.is_extra())
                    .collect::<Vec<_>>()
            };
            let targets = elements(node);
            let values = right
                .map(unwrap_parens)
                .filter(|n| matches!(n.kind(), "tuple" | "list" | "expression_list"))
                .map(elements)
                .filter(|items| {
                    items.len() == targets.len()
                        && !targets
                            .iter()
                            .chain(items)
                            .any(|n| n.kind().contains("splat"))
                });
            for (index, child) in targets.into_iter().enumerate() {
                target_work(
                    child,
                    source,
                    values.as_ref().map(|v| v[index]),
                    conditional,
                    aliases,
                    out,
                );
            }
        }
    }
}

fn unwrap_grouped_target(mut node: Node) -> Node {
    loop {
        if !matches!(node.kind(), "parenthesized_expression" | "tuple_pattern") {
            return node;
        }
        let mut cursor = node.walk();
        if node.children(&mut cursor).any(|child| child.kind() == ",") {
            return node;
        }
        let children: Vec<_> = named_children(node)
            .into_iter()
            .filter(|child| !child.is_extra())
            .collect();
        match children.as_slice() {
            [only] => node = *only,
            _ => return node,
        }
    }
}

fn bindings(root: Node<'_>, source: &str, out: &mut Vec<String>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let (_, definition) = unwrap_decorated(node, source);
        if matches!(
            definition.kind(),
            "function_definition" | "class_definition"
        ) {
            if let Some(name) = definition.child_by_field_name("name") {
                out.push(text(name, source).into());
            }
            continue;
        }
        let target = match node.kind() {
            "assignment" | "augmented_assignment" | "for_statement" => {
                node.child_by_field_name("left")
            }
            "named_expression" => node.child_by_field_name("name"),
            "as_pattern" | "with_item" => node.child_by_field_name("alias"),
            _ => None,
        };
        if let Some(target) = target {
            target_names(target, source, out);
        }
        if matches!(node.kind(), "import_statement" | "import_from_statement") {
            // Only the local bound names count: `import a.b` binds `a`, and
            // `from a.b import c` binds `c`, not the module path parts.
            let items: Vec<Node> = if node.kind() == "import_statement" {
                named_children(node)
            } else {
                let mut cursor = node.walk();
                node.children_by_field_name("name", &mut cursor).collect()
            };
            for item in items {
                let local = match item.kind() {
                    "aliased_import" => item
                        .child_by_field_name("alias")
                        .map(|alias| text(alias, source).to_string()),
                    "dotted_name" | "identifier" => {
                        let written = text(item, source);
                        let local = if node.kind() == "import_statement" {
                            written.split('.').next().unwrap_or(written)
                        } else {
                            written
                        };
                        let local = local.trim();
                        (!local.is_empty()).then(|| local.to_string())
                    }
                    _ => None,
                };
                out.extend(local);
            }
            continue;
        }
        if matches!(
            node.kind(),
            "delete_statement" | "global_statement" | "case_pattern"
        ) {
            target_names(node, source, out);
            continue;
        }
        if node.kind() == "type_alias_statement"
            && let Some(left) = node.child_by_field_name("left")
            && let Some(name) = text(left, source).split('[').next()
        {
            out.push(name.trim().into());
            continue;
        }
        stack.extend(named_children(node));
    }
}

fn strip_quoted_once(target: &str) -> String {
    let target = target.trim();
    for delimiter in ["'''", "\"\"\"", "'", "\""] {
        if target.len() >= delimiter.len() * 2
            && target.starts_with(delimiter)
            && target.ends_with(delimiter)
        {
            return target[delimiter.len()..target.len() - delimiter.len()].into();
        }
    }
    target.into()
}

fn alias_target_node(mut node: Node<'_>) -> Node<'_> {
    loop {
        if !matches!(node.kind(), "type" | "parenthesized_expression") {
            return node;
        }
        let children: Vec<_> = named_children(node)
            .into_iter()
            .filter(|child| child.kind() != "comment")
            .collect();
        if children.len() != 1 {
            return node;
        }
        node = children[0];
    }
}

fn normalize_alias_target(node: Node<'_>, source: &str) -> String {
    let node = alias_target_node(node);
    let written = text(node, source);
    let mut target = if node.kind() == "string" {
        strip_quoted_once(written)
    } else {
        written.into()
    };
    loop {
        let trimmed = target.trim();
        let Some(inner) = trimmed.strip_prefix('(') else {
            return trimmed.into();
        };
        let Some(last) = inner.len().checked_sub(1) else {
            return trimmed.into();
        };
        if delimiter(inner, ')') != Some(last) {
            return trimmed.into();
        }
        target = inner[..last].trim().into();
    }
}

fn has_word(text: &str, wanted: &BTreeSet<String>) -> bool {
    let mut chars = text.char_indices().peekable();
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
        if !text[..start].ends_with('.') && wanted.contains(&text[start..end]) {
            return true;
        }
    }
    false
}

fn at_module_level(node: Node<'_>, root: Node<'_>) -> bool {
    std::iter::successors(node.parent(), |n| n.parent())
        .take_while(|n| n.id() != root.id())
        .all(|n| !matches!(n.kind(), "function_definition" | "class_definition"))
}

fn type_parameter_names(node: Node<'_>, source: &str) -> BTreeSet<String> {
    fn declared_name(node: Node<'_>) -> Option<Node<'_>> {
        if node.kind() == "identifier" {
            return Some(node);
        }
        if let Some(name) = node.child_by_field_name("name")
            && let Some(name) = declared_name(name)
        {
            return Some(name);
        }
        let children = named_children(node);
        if let Some(identifier) = children
            .iter()
            .copied()
            .find(|child| child.kind() == "identifier")
        {
            return Some(identifier);
        }
        children
            .into_iter()
            .filter(|child| child.kind() != "comment")
            .find_map(declared_name)
    }

    let Some(parameters) = node.child_by_field_name("type_parameters") else {
        return BTreeSet::new();
    };
    named_children(parameters)
        .into_iter()
        .filter_map(declared_name)
        .map(|name| text(name, source).to_string())
        .collect()
}

fn without_type_parameter_aliases(
    node: Node<'_>,
    source: &str,
    aliases: &[super::TypeAlias],
) -> Vec<super::TypeAlias> {
    let parameters = type_parameter_names(node, source);
    aliases
        .iter()
        .filter(|alias| !parameters.contains(&alias.name))
        .cloned()
        .collect()
}

fn python_aliases(root: Node<'_>, source: &str) -> Vec<super::TypeAlias> {
    let imports = import_aliases(root, source, &|node| at_module_level(node, root));
    let mut type_vars = BTreeSet::new();
    let mut last_wildcard = None;
    syntax::walk(root, |a| {
        if a.kind() == "wildcard_import" {
            last_wildcard = last_wildcard.max(Some(a.end_byte()));
        }
        if a.kind() != "assignment" || !at_module_level(a, root) {
            return;
        }
        let (Some(left), Some(right)) = (
            a.child_by_field_name("left"),
            a.child_by_field_name("right"),
        ) else {
            return;
        };
        if left.kind() != "identifier" {
            return;
        }
        let callee = text(right, source)
            .split_once('(')
            .map(|x| resolve_alias(x.0.trim(), &imports));
        if callee.as_deref().is_some_and(|name| {
            matches!(
                name.rsplit('.').next(),
                Some("TypeVar" | "ParamSpec" | "TypeVarTuple")
            )
        }) {
            type_vars.insert(text(left, source).into());
        }
    });
    // A bare Text can also name a dataclass. Only expand names imported from typing.
    let mut found: Vec<_> = imports
        .iter()
        .filter(|(_, target)| target.as_str() == "typing.Text")
        .map(|(name, target)| super::TypeAlias {
            name: name.clone(),
            target: target.clone(),
            generic: false,
        })
        .collect();
    // An alias inside a module-level block (`if TYPE_CHECKING:`, `try:`) names its type too; a
    // name bound in two branches is left out with the other names bound more than once, below.
    let mut statements = Vec::new();
    syntax::walk(root, |node| {
        if matches!(node.kind(), "type_alias_statement" | "expression_statement")
            && at_module_level(node, root)
        {
            statements.push(node);
        }
    });
    for statement in statements {
        if statement.kind() == "type_alias_statement" {
            let (Some(left), Some(right)) = (
                statement.child_by_field_name("left"),
                statement.child_by_field_name("right"),
            ) else {
                continue;
            };
            let written = text(left, source);
            found.push(super::TypeAlias {
                name: written.split('[').next().unwrap_or("").trim().into(),
                target: normalize_alias_target(right, source),
                generic: written.contains('['),
            });
        } else if let Some(a) = assignment(statement) {
            let (Some(left), Some(ty), Some(right)) = (
                a.child_by_field_name("left"),
                a.child_by_field_name("type"),
                a.child_by_field_name("right"),
            ) else {
                continue;
            };
            if left.kind() == "identifier"
                && matches!(
                    resolve_alias(text(ty, source), &imports).as_str(),
                    "typing.TypeAlias" | "typing_extensions.TypeAlias"
                )
            {
                found.push(super::TypeAlias {
                    name: text(left, source).into(),
                    target: normalize_alias_target(right, source),
                    generic: false,
                });
            }
        }
    }
    let mut bound = Vec::new();
    for statement in named_children(root) {
        bindings(statement, source, &mut bound);
    }
    if let Some(end) = last_wildcard {
        found.retain(|alias| alias.target == "typing.Text");
        if found.is_empty() {
            return found;
        }
        // The alias table is file-wide. Drop a name if an annotation uses it
        // before its own explicit import after the last wildcard.
        let mut imported = BTreeSet::new();
        syntax::walk(root, |node| match node.kind() {
            "import_statement" | "import_from_statement"
                if node.parent() == Some(root) && node.start_byte() >= end =>
            {
                for (name, target) in import_aliases(node, source, &|_| true) {
                    if target == "typing.Text" {
                        imported.insert(name);
                    }
                }
            }
            "type" => found.retain(|alias| {
                imported.contains(&alias.name)
                    || alias_used_by_hint(text(node, source), std::slice::from_ref(alias)).is_none()
            }),
            _ => {}
        });
        found.retain(|alias| imported.contains(&alias.name));
    }
    found
        .into_iter()
        .filter(|alias| bound.iter().filter(|name| **name == alias.name).count() == 1)
        .map(|mut alias| {
            let mut replacements = Vec::new();
            let mut depth_limited = false;
            let target = protect_hint(&alias.target, &mut replacements, &mut depth_limited);
            alias.generic |= has_word(&target, &type_vars);
            if depth_limited {
                let type_var_aliases: Vec<_> = type_vars
                    .iter()
                    .map(|name| super::TypeAlias {
                        name: name.clone(),
                        target: String::new(),
                        generic: false,
                    })
                    .collect();
                alias.generic |= alias_used_by_hint(&alias.target, &type_var_aliases).is_some();
            }
            alias
        })
        .collect()
}

fn class_aliases(
    node: Node<'_>,
    source: &str,
    aliases: &[super::TypeAlias],
) -> Vec<super::TypeAlias> {
    let mut aliases = aliases.to_vec();
    let mut bound = Vec::new();
    if let Some(body) = node.child_by_field_name("body") {
        for statement in named_children(body) {
            bindings(statement, source, &mut bound);
        }
    }
    let blocked: BTreeSet<String> = bound.into_iter().collect();
    aliases.retain(|alias| !blocked.contains(&alias.name));
    aliases
}

fn delimiter(text: &str, wanted: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (offset, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if matches!(ch, '[' | '(') {
            depth += 1;
        } else if matches!(ch, ']' | ')') {
            if depth == 0 && ch == wanted {
                return Some(offset);
            }
            depth = depth.checked_sub(1)?;
        } else if ch == wanted && depth == 0 {
            return Some(offset);
        }
    }
    None
}

fn protected(text: &str, replacements: &mut Vec<(String, String)>) -> String {
    let key = format!("\0{}\0", replacements.len());
    replacements.push((key.clone(), text.into()));
    key
}

fn protect_hint_at_depth(
    text: &str,
    replacements: &mut Vec<(String, String)>,
    depth: usize,
    depth_limited: &mut bool,
) -> String {
    if depth >= 64 {
        *depth_limited = true;
        return protected(text, replacements);
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut words = text.char_indices().peekable();
    while let Some((start, ch)) = words.next() {
        if !(ch.is_alphabetic() || ch == '_') {
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(at, next)) = words.peek() {
            if !(next.is_alphanumeric() || next == '_') {
                break;
            }
            words.next();
            end = at + next.len_utf8();
        }
        if text[end..].starts_with('.') {
            out.push_str(&text[copied..start]);
            out.push_str(&protected(&text[start..end], replacements));
            copied = end;
            continue;
        }
        if !matches!(&text[start..end], "Literal" | "Annotated") {
            continue;
        }
        let Some((offset, '[')) = text[end..].char_indices().find(|(_, c)| !c.is_whitespace())
        else {
            continue;
        };
        let open = end + offset;
        let Some(close) = delimiter(&text[open + 1..], ']').map(|at| open + 1 + at) else {
            continue;
        };
        let inside = &text[open + 1..close];
        out.push_str(&text[copied..open + 1]);
        if &text[start..end] == "Literal" {
            out.push_str(&protected(inside, replacements));
        } else if let Some(comma) = delimiter(inside, ',') {
            out.push_str(&protect_hint_at_depth(
                &inside[..comma],
                replacements,
                depth + 1,
                depth_limited,
            ));
            out.push(',');
            out.push_str(&protected(&inside[comma + 1..], replacements));
        } else {
            out.push_str(inside);
        }
        out.push(']');
        copied = close + 1;
        while words.peek().is_some_and(|(at, _)| *at < copied) {
            words.next();
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn protect_hint(
    text: &str,
    replacements: &mut Vec<(String, String)>,
    depth_limited: &mut bool,
) -> String {
    protect_hint_at_depth(text, replacements, 0, depth_limited)
}

fn restore_protected(
    mut text: String,
    replacements: &[(String, String)],
) -> Result<String, String> {
    const MAX_RESTORED_TYPE_LEN: usize = 16 * 1024;

    for (key, original) in replacements {
        let occurrences = text.match_indices(key).count();
        let removed = occurrences
            .checked_mul(key.len())
            .and_then(|bytes| text.len().checked_sub(bytes));
        let restored = occurrences
            .checked_mul(original.len())
            .and_then(|bytes| removed.and_then(|len| len.checked_add(bytes)));
        if restored.is_none_or(|len| len > MAX_RESTORED_TYPE_LEN) {
            return Err(format!(
                "type alias restoration exceeds the maximum length of {MAX_RESTORED_TYPE_LEN} bytes"
            ));
        }
        text = text.replace(key, original);
    }
    Ok(text)
}

fn mapped_hint(
    hint: &str,
    visible_aliases: &[super::TypeAlias],
    file_aliases: &[super::TypeAlias],
    path: &str,
) -> (String, Option<String>, Option<String>, bool) {
    if visible_aliases.is_empty() {
        return (source_type(hint), literal_native(hint), None, false);
    }
    let mut replacements = Vec::new();
    let mut protected_file_aliases = Vec::new();
    let mut depth_limited_aliases = BTreeSet::new();
    for mut alias in file_aliases.iter().cloned() {
        let mut alias_depth_limited = false;
        alias.target = protect_hint(&alias.target, &mut replacements, &mut alias_depth_limited);
        if alias_depth_limited {
            depth_limited_aliases.insert(alias.name.clone());
        }
        protected_file_aliases.push(alias);
    }
    let protected_visible_aliases: Vec<_> = visible_aliases
        .iter()
        .filter_map(|visible| {
            protected_file_aliases
                .iter()
                .find(|alias| alias.name == visible.name)
                .cloned()
        })
        .collect();
    let mut hint_depth_limited = false;
    let protected = protect_hint(hint, &mut replacements, &mut hint_depth_limited);
    let mut resolved = match super::resolve_type_aliases_at_use(
        &protected,
        &protected_visible_aliases,
        &protected_file_aliases,
    ) {
        Ok(value) => value,
        Err(reason) => {
            let reason = if reason.starts_with("type alias expansion exceeds") {
                alias_used_by_hint(&protected, &protected_visible_aliases)
                    .map_or(reason.clone(), |name| {
                        format!("type alias `{name}`: {reason}")
                    })
            } else {
                reason
            };
            return (source_type(hint), literal_native(hint), Some(reason), true);
        }
    };
    for (name, target) in &mut resolved.expansions {
        match restore_protected(std::mem::take(target), &replacements) {
            Ok(restored) => *target = restored,
            Err(reason) => {
                return (
                    source_type(hint),
                    literal_native(hint),
                    Some(format!("type alias `{name}`: {reason}")),
                    true,
                );
            }
        }
    }
    let value = match restore_protected(resolved.text.clone(), &replacements) {
        Ok(value) => value,
        Err(reason) => {
            return (source_type(hint), literal_native(hint), Some(reason), true);
        }
    };
    let expansion_depth_limited = resolved
        .expansions
        .iter()
        .any(|(name, _)| depth_limited_aliases.contains(name));
    if hint_depth_limited || expansion_depth_limited {
        let hidden_alias = expansion_depth_limited
            .then(|| {
                resolved.expansions.iter().find_map(|(alias, target)| {
                    depth_limited_aliases
                        .contains(alias)
                        .then(|| alias_used_by_hint(target, file_aliases))
                        .flatten()
                })
            })
            .flatten()
            .or_else(|| {
                hint_depth_limited
                    .then(|| alias_used_by_hint(&value, visible_aliases))
                    .flatten()
            });
        if let Some(name) = hidden_alias {
            return (
                source_type(hint),
                literal_native(hint),
                Some(format!(
                    "type alias `{name}` occurs beyond the annotation protection limit"
                )),
                true,
            );
        }
        let mapped = source_type(&value);
        let reason = resolved.expansions.iter().rev().find_map(|(name, target)| {
            crate::bridge::type_reason(&source_type(target), path)
                .map(|why| format!("type alias `{name}` resolves to `{target}`: {why}"))
        });
        return (mapped, literal_native(&value), reason, false);
    }
    let reason = (!resolved.expansions.is_empty())
        .then(|| crate::bridge::type_reason(&source_type(&value), path))
        .flatten()
        .map(|reason| {
            super::alias_mapping_reason(&resolved, reason, |target| {
                crate::bridge::type_reason(&source_type(target), path)
            })
        });
    let mapped = source_type(&value);
    (mapped, literal_native(&value), reason, false)
}

fn alias_used_by_hint<'a>(hint: &str, aliases: &'a [super::TypeAlias]) -> Option<&'a str> {
    #[derive(Clone, Copy)]
    enum Context {
        Other,
        Literal,
        AnnotatedType,
        AnnotatedMetadata,
    }

    let mut contexts: Vec<(char, Context)> = Vec::new();
    let mut offset = 0;
    let mut quote = None;
    let mut escaped = false;
    while offset < hint.len() {
        let ch = hint[offset..].chars().next().unwrap();
        let next = offset + ch.len_utf8();
        if let Some(quoted) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quoted {
                quote = None;
            }
            offset = next;
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            offset = next;
            continue;
        }
        if ch == ',' {
            if let Some((_, context @ Context::AnnotatedType)) = contexts.last_mut() {
                *context = Context::AnnotatedMetadata;
            }
            offset = next;
            continue;
        }
        if matches!(ch, ']' | ')') {
            if contexts.last().is_some_and(|(close, _)| *close == ch) {
                contexts.pop();
            }
            offset = next;
            continue;
        }
        if matches!(ch, '[' | '(') {
            contexts.push((if ch == '[' { ']' } else { ')' }, Context::Other));
            offset = next;
            continue;
        }
        if !(ch.is_alphabetic() || ch == '_') {
            offset = next;
            continue;
        }
        let start = offset;
        let mut end = next;
        for (at, next_ch) in hint[next..].char_indices() {
            if !(next_ch.is_alphanumeric() || next_ch == '_') {
                break;
            }
            end = next + at + next_ch.len_utf8();
        }
        let word = &hint[start..end];
        let open = hint[end..]
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(at, ch)| (end + at, ch));
        if matches!(word, "Literal" | "Annotated")
            && let Some((open, '[')) = open
        {
            contexts.push((
                ']',
                if word == "Literal" {
                    Context::Literal
                } else {
                    Context::AnnotatedType
                },
            ));
            offset = open + 1;
            continue;
        }
        let in_type_position = !contexts
            .iter()
            .any(|(_, context)| matches!(context, Context::Literal | Context::AnnotatedMetadata));
        if in_type_position
            && !hint[..start].ends_with('.')
            && let Some(alias) = aliases.iter().find(|alias| alias.name == hint[start..end])
        {
            return Some(&alias.name);
        }
        offset = end;
    }
    None
}

fn class_var_text(hint: &str) -> bool {
    let hint = hint.trim();
    let hint = hint.strip_prefix("typing.").unwrap_or(hint);
    hint == "ClassVar" || hint.starts_with("ClassVar[")
}

fn postponed_annotations(root: Node<'_>, source: &str) -> bool {
    named_children(root).into_iter().any(|node| {
        if node.kind() != "future_import_statement" {
            return false;
        }
        let mut cursor = node.walk();
        node.children_by_field_name("name", &mut cursor)
            .any(|name| text(name, source) == "annotations")
    })
}

fn eager_type_aliases(root: Node<'_>, source: &str, before: usize) -> BTreeSet<String> {
    let imports = import_aliases(root, source, &|node| at_module_level(node, root));
    named_children(root)
        .into_iter()
        .filter_map(assignment)
        .filter(|assignment| assignment.start_byte() < before)
        .filter_map(|assignment| {
            let (left, ty, right) = (
                assignment.child_by_field_name("left")?,
                assignment.child_by_field_name("type")?,
                assignment.child_by_field_name("right")?,
            );
            (left.kind() == "identifier"
                && matches!(
                    resolve_alias(text(ty, source), &imports).as_str(),
                    "typing.TypeAlias" | "typing_extensions.TypeAlias"
                )
                && alias_target_node(right).kind() != "string")
                .then(|| text(left, source).to_string())
        })
        .collect()
}

fn is_class_var_hint(
    hint: &str,
    visible_aliases: &[super::TypeAlias],
    file_aliases: &[super::TypeAlias],
    eager_aliases: Option<&BTreeSet<String>>,
) -> bool {
    if class_var_text(hint) {
        return true;
    }
    let Ok(resolved) = super::resolve_type_aliases_at_use(hint, visible_aliases, file_aliases)
    else {
        return false;
    };
    class_var_text(&resolved.text)
        && eager_aliases.is_none_or(|eager| {
            resolved
                .expansions
                .iter()
                .all(|(name, _)| eager.contains(name))
        })
}

/// Public module-level functions and classes, honoring `__all__`.
pub fn exports(path: &str, source: &str) -> (Vec<ExportedFn>, Vec<ExportedClass>) {
    exports_in(path, source, parse(source).as_ref())
}

/// `exports` on a tree the caller already parsed from `source`.
pub fn exports_in(
    path: &str,
    source: &str,
    tree: Option<&tree_sitter::Tree>,
) -> (Vec<ExportedFn>, Vec<ExportedClass>) {
    let Some(tree) = tree else {
        return (Vec::new(), Vec::new());
    };
    let root = tree.root_node();
    let type_aliases = python_aliases(root, source);
    let all = dunder_all(root, source);
    let public = |name: &str| {
        all.as_ref().map_or(!name.starts_with('_'), |names| {
            names.iter().any(|n| n == name)
        })
    };
    let main_module = path.ends_with("__main__.py");
    let entry = entry_calls(root, source, main_module);
    let guard_is_program = main_guard_is_program(root, source);
    let aliases = module_bindings(root, source);
    let project = ProjectImports::of(root, source, path);
    let containers = module_container_names(root, source);
    let mut container_bindings = HashMap::new();
    // A class crosses as one unit. Its constructor and methods can write the
    // same module state as a function, even if the instance looks unchanged.
    let mut shared_state_blocker = |definition: Node| {
        if containers.is_empty() {
            return None;
        }
        let body = definition.child_by_field_name("body")?;
        let mut blocker = None;
        syntax::walk(body, |node| {
            if blocker.is_none()
                && let Some(name) =
                    container_write(node, source, &containers, &mut container_bindings)
            {
                blocker = Some(format!(
                    "writes shared module state `{name}`: a recording cannot reproduce that update for other callers"
                ));
            }
        });
        blocker
    };
    let (loggers, definition_reads) = definition_effects(root, source);
    let mut functions = Vec::new();
    let mut classes = Vec::new();
    let class_names: Vec<String> = named_children(root)
        .into_iter()
        .filter_map(|item| {
            let (_, definition) = unwrap_decorated(item, source);
            (definition.kind() == "class_definition")
                .then(|| {
                    definition
                        .child_by_field_name("name")
                        .map(|n| text(n, source).to_string())
                })
                .flatten()
        })
        .collect();
    let overloads = overload_stubs(root, source, &primary_bindings(&aliases));
    for item in named_children(root) {
        let (decorators, definition) = unwrap_decorated(item, source);
        match definition.kind() {
            "function_definition" if overloads.contains(&definition.id()) => {}
            "function_definition" => {
                let Some(mut f) = function(
                    path,
                    definition,
                    source,
                    &decorators,
                    false,
                    &type_aliases,
                    &type_aliases,
                ) else {
                    continue;
                };
                if f.blocker.is_none() {
                    f.blocker = imported_environment_read(
                        definition,
                        source,
                        &aliases,
                        &f.params,
                        &definition_reads,
                    );
                }
                if f.blocker.is_none() {
                    f.blocker = shared_state_blocker(definition);
                }
                f.warnings = function_warnings(definition, source, &loggers, &aliases);
                f.calls = project.calls(definition, source);
                let parser = definition
                    .child_by_field_name("return_type")
                    .is_some_and(|t| text(t, source).ends_with("ArgumentParser"));
                // A module can try its own API under the main guard. A function `__all__` lists
                // that cannot be called without an argument is that API, not the program, unless
                // the guard hands it the command line.
                let public_api = !main_module
                    && !guard_is_program
                    && all.as_ref().is_some_and(|names| names.contains(&f.name))
                    && f.params.iter().any(|p| !p.optional);
                if parser || (!public_api && entry.iter().any(|n| *n == f.name)) {
                    f.blocker = Some(
                        "a command-line entry point: it stays in Python, and `app front-door` \
                         takes the command line over when the whole app moves"
                            .into(),
                    );
                }
                // The wire mapping can erase tuple members or introduce the dialect
                // name `string`. Inspect only type positions in the original annotation.
                if f.blocker.is_none()
                    && !class_names.is_empty()
                    && let Some(hint) = definition.child_by_field_name("return_type")
                    && let Some(class) = named_class(
                        text(hint, source),
                        &class_names,
                        &without_type_parameter_aliases(definition, source, &type_aliases),
                    )
                {
                    f.blocker = Some(format!(
                        "returns an instance of `{class}`, which would cross as plain data, not as the class"
                    ));
                }
                if public(&f.name) {
                    functions.push(f);
                }
            }
            "class_definition" => {
                let Some(mut c) = class(
                    path,
                    definition,
                    source,
                    &decorators,
                    &type_aliases,
                    &aliases,
                    &definition_reads,
                ) else {
                    continue;
                };
                if public(&c.name) {
                    if c.blocker.is_none() {
                        c.blocker = shared_state_blocker(definition);
                    }
                    classes.push(c);
                }
            }
            _ => {}
        }
    }
    // An export's own reason is the one its callers quote, so the two messages name the same read.
    let stated: HashMap<String, String> = functions
        .iter()
        .filter_map(|f| {
            let reason = f.blocker.as_ref()?;
            reason
                .starts_with(MACHINE_READ)
                .then(|| (f.name.clone(), reason.clone()))
        })
        .collect();
    let module = ModuleCalls::new(root, source, &aliases, &definition_reads, &stated);
    for f in &mut functions {
        if f.blocker.is_none() {
            f.blocker = module.inherited(&f.name);
        }
    }
    // A class's constructor and public methods, like a function, may reach a read through a call.
    for item in named_children(root) {
        let (_, definition) = unwrap_decorated(item, source);
        let Some(c) = (definition.kind() == "class_definition")
            .then(|| definition.child_by_field_name("name"))
            .flatten()
            .and_then(|name| classes.iter_mut().find(|c| c.name == text(name, source)))
        else {
            continue;
        };
        let Some(body) = definition.child_by_field_name("body") else {
            continue;
        };
        for member in named_children(body) {
            let (_, method) = unwrap_decorated(member, source);
            let Some(name) = (method.kind() == "function_definition")
                .then(|| method.child_by_field_name("name"))
                .flatten()
                .map(|name| text(name, source))
            else {
                continue;
            };
            if name == "__init__" {
                if let Some(reason) = module.read_through(method, source) {
                    c.blocker = Some(match c.blocker.take() {
                        Some(other) => format!("{other}, {reason}"),
                        None => reason,
                    });
                }
            } else if let Some(m) = c
                .methods
                .iter_mut()
                .find(|m| m.name == name && m.blocker.is_none())
            {
                m.blocker = module.read_through(method, source);
            }
        }
    }
    (functions, classes)
}

/// Python evaluates a logger initializer and a parameter default in the
/// surrounding scope, before later imports and assignments can change it.
fn definition_effects(root: Node, source: &str) -> (Vec<String>, HashMap<usize, String>) {
    let mut definition_reads = HashMap::new();
    if !source.contains('=') {
        return (Vec::new(), definition_reads);
    }
    let mut initializers = BTreeSet::new();
    visit_imported_uses(root, source, HashMap::new(), |node, resolved| {
        if node.kind() == "call" && matches!(resolved.as_str(), "logging.getLogger" | "getLogger") {
            initializers.insert(node.id());
        }
        // A default or class attribute captures the value at definition
        // time, regardless of how many arguments a later call supplies.
        let read = machine_read_reason(node, &resolved).or_else(|| {
            (node.kind() == "call" && super::effects::python_clock_read(&resolved)).then(|| {
                format!(
                    "reads the clock or randomness (`{resolved}`) when the definition is evaluated"
                )
            })
        });
        if let Some(reason) = read {
            let mut initializer = false;
            for parent in std::iter::successors(node.parent(), |n| n.parent()) {
                match parent.kind() {
                    "lambda" | "function_definition" => break,
                    "assignment" | "augmented_assignment" => initializer = true,
                    "class_definition" => {
                        // A private attribute can supply a public method with
                        // the machine value captured when the class was built.
                        if initializer {
                            definition_reads.entry(parent.id()).or_insert(reason);
                        }
                        break;
                    }
                    "default_parameter" | "typed_default_parameter" => {
                        if let Some(def) = parent.parent().and_then(|params| params.parent())
                            && def.kind() == "function_definition"
                        {
                            definition_reads.entry(def.id()).or_insert(reason);
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    });
    let mut loggers = BTreeSet::new();
    for statement in named_children(root) {
        match statement.kind() {
            "import_statement" | "import_from_statement" => {
                for name in import_aliases(statement, source, &|_| true).keys() {
                    loggers.remove(name.as_str());
                }
                continue;
            }
            "function_definition" | "class_definition" | "decorated_definition" => {
                let (_, def) = unwrap_decorated(statement, source);
                if let Some(name) = def.child_by_field_name("name") {
                    loggers.remove(text(name, source));
                }
                continue;
            }
            "expression_statement" => {}
            _ => continue,
        }
        for assignment in named_children(statement)
            .into_iter()
            .filter(|a| a.kind() == "assignment")
        {
            if let Some(left) = assignment.child_by_field_name("left")
                && left.kind() == "identifier"
                && let Some(right) = assignment.child_by_field_name("right")
            {
                let name = text(left, source);
                if initializers.contains(&unwrap_parens(right).id()) {
                    loggers.insert(name);
                } else {
                    loggers.remove(name);
                }
            }
        }
    }
    (
        loggers.into_iter().map(str::to_string).collect(),
        definition_reads,
    )
}

/// Port warnings for an exported function. Imports inside it shadow the module's, and a nested
/// function's own imports apply to its body, so each scope that has imports gets the enclosing
/// scope's aliases plus its own. Every call is read once, with the innermost such scope's
/// aliases: a scope is analysed with the nested import-bearing scopes blanked out. One walk of
/// this subtree, not the whole file.
fn function_warnings(
    definition: Node,
    source: &str,
    loggers: &[String],
    module_aliases: &ImportedBindings,
) -> Vec<String> {
    let mut functions = Vec::new();
    syntax::walk(definition, |n| {
        if n.kind() == "function_definition" {
            functions.push(n);
        }
    });
    // Parents come before their children, so an enclosing scope's aliases are ready.
    let mut visible: HashMap<usize, HashMap<String, String>> = HashMap::new();
    let mut scopes = Vec::new();
    for f in functions {
        let own = import_aliases(f, source, &|n| enclosing_function(n) == Some(f));
        let mut aliases = match enclosing_function(f).and_then(|p| visible.get(&p.id())) {
            Some(outer) if f != definition => outer.clone(),
            _ => primary_bindings(module_aliases),
        };
        let bears = f == definition
            || own.iter().any(|(name, target)| {
                name != target || aliases.get(name).is_some_and(|outer| outer != target)
            });
        aliases.extend(own);
        visible.insert(f.id(), aliases);
        if bears {
            scopes.push(f);
        }
    }
    let mut found = [false; 2];
    for &scope in &scopes {
        if loggers.is_empty()
            && !text(scope, source).contains("getLogger")
            && !visible[&scope.id()]
                .values()
                .any(|v| v == "logging.getLogger")
        {
            continue;
        }
        let mut code = text(scope, source).as_bytes().to_vec();
        for inner in scopes.iter().filter(|i| i.id() != scope.id()) {
            let (from, to) = (inner.start_byte(), inner.end_byte());
            if from >= scope.start_byte() && to <= scope.end_byte() {
                for b in &mut code[from - scope.start_byte()..to - scope.start_byte()] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
            }
        }
        let code = String::from_utf8(code).unwrap_or_default();
        found[1] |= super::effects::port_warnings(
            super::Lang::Python,
            &code,
            loggers,
            &visible[&scope.id()],
        )
        .iter()
        .any(|warning| warning == super::effects::LOGS_THROUGH_LOGGING);
    }
    // A logger object may come from getLogger rather than a module import.
    // Keep that evidence from the text pass. For imported calls check every
    // path reaching the call, including conditional imports and later resets.
    visit_imported_uses(definition, source, module_aliases.clone(), |node, name| {
        if node.kind() != "call" {
            return;
        }
        found[0] |= matches!(name.as_str(), "warnings.warn" | "warnings.warn_explicit");
        found[1] |= name
            .strip_prefix("logging.")
            .is_some_and(|method| super::effects::PYTHON_LOG_METHODS.contains(&method));
    });
    // The order `port_warnings` gives.
    [
        (found[0], super::effects::PYTHON_WARNS),
        (found[1], super::effects::LOGS_THROUGH_LOGGING),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, w)| w.to_string())
    .collect()
}

/// Dataclasses declared at the top level of a file, as types `record` can build values of:
/// `{ $object: "Name"; attrs: { field: type; defaulted?: type } }`, which the Python driver
/// turns into an instance of the class.
pub fn dataclass_types(source: &str) -> Vec<crate::ts::exports::LocalType> {
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    let file_aliases = python_aliases(tree.root_node(), source);
    let postponed = postponed_annotations(tree.root_node(), source);
    let mut out = Vec::new();
    for item in named_children(tree.root_node()) {
        let (decorators, definition) = unwrap_decorated(item, source);
        if definition.kind() != "class_definition"
            || !decorators.iter().any(|d| d.contains("dataclass"))
        {
            continue;
        }
        let Some(name) = definition.child_by_field_name("name") else {
            continue;
        };
        let visible_aliases = without_type_parameter_aliases(definition, source, &file_aliases);
        let visible_aliases = class_aliases(definition, source, &visible_aliases);
        let eager_aliases = postponed
            .then(|| eager_type_aliases(tree.root_node(), source, definition.start_byte()));
        let mut fields = Vec::new();
        if let Some(body) = definition.child_by_field_name("body") {
            for statement in named_children(body) {
                let Some(assignment) = named_children(statement)
                    .into_iter()
                    .find(|n| n.kind() == "assignment")
                else {
                    continue;
                };
                let (Some(left), Some(ty)) = (
                    assignment.child_by_field_name("left"),
                    assignment.child_by_field_name("type"),
                ) else {
                    continue;
                };
                let hint = text(ty, source);
                if is_class_var_hint(
                    hint,
                    &visible_aliases,
                    &file_aliases,
                    eager_aliases.as_ref(),
                ) {
                    continue;
                }
                let optional = if assignment.child_by_field_name("right").is_some() {
                    "?"
                } else {
                    ""
                };
                let (mapped, _, problem, resolution_failed) =
                    mapped_hint(hint, &visible_aliases, &file_aliases, "dataclass.py");
                fields.push(format!(
                    "{}{optional}: {}",
                    text(left, source),
                    if problem.is_some() && resolution_failed {
                        source_type(hint)
                    } else {
                        mapped
                    }
                ));
            }
        }
        let name = text(name, source).to_string();
        out.push(crate::ts::exports::LocalType {
            text: format!(
                "{{ $object: {name:?}; attrs: {{ {} }} }}",
                fields.join("; ")
            ),
            name,
            alias: true,
        });
    }
    out
}

/// These machine reads need a real module binding in addition to the
/// matching spelling. The same rule applies during scanning and bridging.
pub(super) fn requires_import(name: &str) -> bool {
    super::effects::python_clock_read(name)
        || matches!(
            name,
            "time.tzname"
                | "time.timezone"
                | "time.altzone"
                | "time.daylight"
                | "locale.getlocale"
                | "locale.getpreferredencoding"
                | "locale.getencoding"
                | "locale.getdefaultlocale"
                | "locale.localeconv"
                | "locale.nl_langinfo"
                | "shutil.get_terminal_size"
                | "os.get_terminal_size"
                | "shutil.disk_usage"
                | "os.getloadavg"
                | "os.times"
                | "shutil.which"
                | "platform.system"
                | "platform.machine"
                | "platform.processor"
                | "platform.release"
                | "platform.version"
                | "platform.platform"
                | "platform.architecture"
                | "platform.python_version"
                | "platform.python_version_tuple"
                | "platform.python_implementation"
                | "platform.libc_ver"
                | "platform.mac_ver"
                | "platform.win32_ver"
                | "platform.freedesktop_os_release"
                | "pathlib.Path.home"
                | "pathlib.Path.cwd"
        )
}

fn is_pathlib_read(name: &str) -> bool {
    matches!(name, "pathlib.Path.home" | "pathlib.Path.cwd")
}

fn machine_read_reason(node: Node, resolved: &str) -> Option<String> {
    if node.kind() != "call" || is_pathlib_read(resolved) {
        // The binding walker only visits values in READ_AS_VALUE.
        return Some(format!(
            "reads the environment (`{resolved}`): the recording would hold this machine's value"
        ));
    }
    super::effects::environment_call_reason(super::Lang::Python, resolved)
}

/// The names a module imports from its own project, for the calls `bridge` follows into the
/// project's other files (`ExportedFn::calls`, matched by `bridge::outside_state`): wcwidth's
/// `wcstwidth` calls `resolve_terminal` from `._constants`, which reads `TERM_PROGRAM`. A relative
/// import is the project's, and so is an absolute one whose first package is a folder of the unit's
/// path.
#[derive(Default)]
struct ProjectImports {
    /// A local name and the call it stands for: `resolve_terminal` -> `_constants.resolve_terminal`.
    functions: HashMap<String, String>,
    /// A local name bound to a module: `_constants` after `from . import _constants`.
    modules: HashMap<String, String>,
}

impl ProjectImports {
    fn of(root: Node, source: &str, path: &str) -> Self {
        let folders: Vec<&str> = path.split(['/', '\\']).collect();
        let folders = &folders[..folders.len().saturating_sub(1)];
        let mut out = Self::default();
        for node in named_children(root) {
            match node.kind() {
                "import_from_statement" => {
                    let Some(module) = node.child_by_field_name("module_name") else {
                        continue;
                    };
                    let module = text(module, source);
                    let rest = module.trim_start_matches('.');
                    let first = rest.split('.').next().unwrap_or(rest);
                    if rest.len() == module.len() && !folders.contains(&first) {
                        continue;
                    }
                    let last = rest.rsplit('.').next().unwrap_or(rest);
                    let mut cursor = node.walk();
                    for name in node.children_by_field_name("name", &mut cursor) {
                        let (orig, local) = match name.kind() {
                            "aliased_import" => (
                                name.child_by_field_name("name"),
                                name.child_by_field_name("alias"),
                            ),
                            _ => (Some(name), Some(name)),
                        };
                        let (Some(orig), Some(local)) = (orig, local) else {
                            continue;
                        };
                        let (orig, local) = (text(orig, source), text(local, source));
                        // `from . import m` and `from .pkg import m` may bind a module.
                        out.modules.insert(local.to_string(), orig.to_string());
                        if !last.is_empty() {
                            out.functions
                                .insert(local.to_string(), format!("{last}.{orig}"));
                        }
                    }
                }
                "import_statement" => {
                    for item in named_children(node) {
                        let (dotted, local) = match item.kind() {
                            "aliased_import" => (
                                item.child_by_field_name("name"),
                                item.child_by_field_name("alias"),
                            ),
                            _ => continue,
                        };
                        let (Some(dotted), Some(local)) = (dotted, local) else {
                            continue;
                        };
                        let dotted = text(dotted, source);
                        let first = dotted.split('.').next().unwrap_or(dotted);
                        if folders.contains(&first) {
                            let last = dotted.rsplit('.').next().unwrap_or(dotted);
                            out.modules
                                .insert(text(local, source).to_string(), last.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The calls of `definition` into the project's other modules, as `module.name`.
    fn calls(&self, definition: Node, source: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.functions.is_empty() && self.modules.is_empty() {
            return out;
        }
        syntax::walk(definition, |node| {
            let Some(called) = (node.kind() == "call")
                .then(|| node.child_by_field_name("function"))
                .flatten()
            else {
                return;
            };
            let call = match called.kind() {
                "identifier" => self.functions.get(text(called, source)).cloned(),
                "attribute" => called
                    .child_by_field_name("object")
                    .filter(|o| o.kind() == "identifier")
                    .and_then(|o| self.modules.get(text(o, source)))
                    .zip(called.child_by_field_name("attribute"))
                    .map(|(module, name)| format!("{module}.{}", text(name, source))),
                _ => None,
            };
            if let Some(call) = call.filter(|c| !out.contains(c)) {
                out.push(call);
            }
        });
        out
    }
}

fn imported_environment_read(
    definition: Node,
    source: &str,
    module_aliases: &ImportedBindings,
    params: &[Param],
    definition_reads: &HashMap<usize, String>,
) -> Option<String> {
    if let Some(reason) = definition_reads.get(&definition.id()) {
        return Some(reason.clone());
    }
    let mut found = None;
    visit_imported_uses(
        definition,
        source,
        module_aliases.clone(),
        |node, resolved| {
            if found.is_some() {
                return;
            }
            found = machine_read_reason(node, &resolved);
            if found.is_none() && params.is_empty() && node.kind() == "call" {
                found = super::effects::python_clock_reason(&resolved);
            }
        },
    );
    found
}

/// What [`ModuleCalls`] binds a name to for one of the module's definitions, followed by its index:
/// an import path never holds a NUL.
const MODULE_FUNCTION: &str = "\0module.";

/// How the reason of a function that reads the machine starts.
const MACHINE_READ: &str = "reads the environment (";

/// The module's own functions as a call reaches them once the module has run, and those that read
/// the machine, directly or through such a call: posixpath's `realpath` calls `abspath`, which
/// reads `os.getcwd()`. A private helper counts too.
struct ModuleCalls<'t> {
    /// Each `def` of the module, in order, at module level or under its `if`, `try`, `with` or a
    /// loop; two definitions of one name are two entries.
    names: Vec<&'t str>,
    /// The module's imports, and each name bound to the definitions a call of it can reach.
    bindings: ImportedBindings,
    /// The definitions that read the machine, by index, with the reason.
    reads: HashMap<usize, String>,
    /// The definitions each name is bound to when the module has run.
    bound: HashMap<String, BTreeSet<usize>>,
}

impl<'t> ModuleCalls<'t> {
    /// `stated` holds the exports' own reasons, which a chain quotes. Only environment reads
    /// travel, as with `imported_environment_read`: a clock read is not passed on.
    fn new(
        root: Node<'t>,
        source: &'t str,
        module_aliases: &ImportedBindings,
        definition_reads: &HashMap<usize, String>,
        stated: &HashMap<String, String>,
    ) -> Self {
        let mut definitions = Vec::new();
        let mut bound = HashMap::new();
        bind_module_names(root, source, false, &mut definitions, &mut bound);
        let mut bindings = module_aliases.clone();
        for (name, indices) in &bound {
            if !indices.is_empty() {
                bindings
                    .entry(name.clone())
                    .or_default()
                    .extend(indices.iter().map(|i| format!("{MODULE_FUNCTION}{i}")));
            }
        }
        let mut reads = HashMap::new();
        let mut calls = Vec::new();
        for (i, (name, definition)) in definitions.iter().enumerate() {
            let mut read = definition_reads
                .get(&definition.id())
                .filter(|r| r.starts_with(MACHINE_READ))
                .cloned();
            let mut called: Vec<usize> = Vec::new();
            visit_imported_uses(*definition, source, bindings.clone(), |node, resolved| {
                if let Some(callee) = module_function(&resolved) {
                    if node.kind() == "call" && !called.contains(&callee) {
                        called.push(callee);
                    }
                } else if read.is_none() {
                    read = machine_read_reason(node, &resolved);
                }
            });
            // An export's own message and its callers' chains name the same read.
            if let Some(read) = read {
                reads.insert(i, stated.get(*name).cloned().unwrap_or(read));
            }
            calls.push(called);
        }
        let names = definitions
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        loop {
            let mut changed = false;
            for (i, called) in calls.iter().enumerate() {
                if reads.contains_key(&i) {
                    continue;
                }
                if let Some(reason) = chain(&names, called, &reads) {
                    reads.insert(i, reason);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        Self {
            names,
            bindings,
            reads,
            bound,
        }
    }

    /// Why a function the module binds to `name` reads the machine, if one does: through a call,
    /// or itself when it replaces the definition the export was read from (a `def` under `if`).
    fn inherited(&self, name: &str) -> Option<String> {
        self.bound
            .get(name)?
            .iter()
            .find_map(|i| self.reads.get(i).cloned())
    }

    /// The first read that a call in `definition` (a method) reaches through the module's functions.
    fn read_through(&self, definition: Node, source: &str) -> Option<String> {
        let mut called = Vec::new();
        visit_imported_uses(
            definition,
            source,
            self.bindings.clone(),
            |node, resolved| {
                if node.kind() == "call"
                    && let Some(callee) = module_function(&resolved)
                    && !called.contains(&callee)
                {
                    called.push(callee);
                }
            },
        );
        chain(&self.names, &called, &self.reads)
    }
}

/// "calls `x`, which ..." for the first of `called` that reads the machine.
fn chain(names: &[&str], called: &[usize], reads: &HashMap<usize, String>) -> Option<String> {
    called.iter().find_map(|callee| {
        reads
            .get(callee)
            .map(|why| format!("calls `{}`, which {why}", names[*callee]))
    })
}

/// The definition a resolved name stands for, when it is one of the module's functions.
fn module_function(resolved: &str) -> Option<usize> {
    resolved.strip_prefix(MODULE_FUNCTION)?.parse().ok()
}

/// Binds the names `block`'s statements define, in order: a `def`, a class, or an assignment
/// (`_alias = _helper` takes the helper's definitions; any other value, none). A binding that
/// may not run (`maybe`: under an `if`, a `try`, a `with` or a loop) adds to what the name had,
/// so a call can reach either; one that always runs replaces it.
fn bind_module_names<'t>(
    block: Node<'t>,
    source: &'t str,
    maybe: bool,
    definitions: &mut Vec<(&'t str, Node<'t>)>,
    bound: &mut HashMap<String, BTreeSet<usize>>,
) {
    fn bind(
        bound: &mut HashMap<String, BTreeSet<usize>>,
        name: &str,
        to: BTreeSet<usize>,
        maybe: bool,
    ) {
        if maybe {
            bound.entry(name.to_string()).or_default().extend(to);
        } else {
            bound.insert(name.to_string(), to);
        }
    }
    for item in named_children(block) {
        let (_, statement) = unwrap_decorated(item, source);
        match statement.kind() {
            "function_definition" | "class_definition" => {
                let Some(name) = statement.child_by_field_name("name") else {
                    continue;
                };
                let name = text(name, source);
                let mut to = BTreeSet::new();
                if statement.kind() == "function_definition" {
                    definitions.push((name, statement));
                    to.insert(definitions.len() - 1);
                }
                bind(bound, name, to, maybe);
            }
            "expression_statement" => {
                for assignment in named_children(statement)
                    .into_iter()
                    .filter(|n| n.kind() == "assignment")
                {
                    // `a = b = value` stores one value in each target; a bare annotation
                    // (`_cwd: object`) stores nothing.
                    let mut targets = Vec::new();
                    let mut value = assignment;
                    while value.kind() == "assignment" {
                        let Some(right) = value.child_by_field_name("right") else {
                            break;
                        };
                        targets.extend(value.child_by_field_name("left"));
                        value = right;
                    }
                    // Every value is read before any target is stored (`_a, _b = _b, _a`).
                    let mut stores = Vec::new();
                    for target in targets {
                        target_definitions(target, Some(value), source, bound, &mut stores);
                    }
                    for (name, to) in stores {
                        bind(bound, &name, to, maybe);
                    }
                }
            }
            "import_statement" | "import_from_statement" => {
                // An imported name is none of the module's functions from here on.
                let mut names = Vec::new();
                bindings(statement, source, &mut names);
                for name in names {
                    bind(bound, &name, BTreeSet::new(), maybe);
                }
            }
            _ => bind_nested(statement, source, definitions, bound),
        }
    }
}

/// The definitions each name in `target` takes from `value`: a name given another name takes its
/// definitions, one given anything else none, and a tuple target matched item by item when the
/// value is a tuple of the same length.
fn target_definitions<'t>(
    target: Node<'t>,
    value: Option<Node<'t>>,
    source: &str,
    bound: &HashMap<String, BTreeSet<usize>>,
    out: &mut Vec<(String, BTreeSet<usize>)>,
) {
    let target = unwrap_grouped_target(target);
    let value = value.map(unwrap_parens);
    match target.kind() {
        "identifier" => {
            let to = value
                .filter(|v| v.kind() == "identifier")
                .and_then(|v| bound.get(text(v, source)))
                .cloned()
                .unwrap_or_default();
            out.push((text(target, source).into(), to));
        }
        "attribute" | "subscript" => {}
        _ => {
            let elements = |n: Node<'t>| {
                named_children(n)
                    .into_iter()
                    .filter(|n| !n.is_extra())
                    .collect::<Vec<_>>()
            };
            let targets = elements(target);
            let values = value
                .filter(|n| matches!(n.kind(), "tuple" | "list" | "expression_list"))
                .map(elements)
                .filter(|items| {
                    items.len() == targets.len()
                        && !targets
                            .iter()
                            .chain(items)
                            .any(|n| n.kind().contains("splat"))
                });
            for (index, child) in targets.into_iter().enumerate() {
                let value = values.as_ref().map(|v| v[index]);
                target_definitions(child, value, source, bound, out);
            }
        }
    }
}

/// The blocks of a compound statement at module level (`if`, `try`, `with`, a loop, `match`), and
/// of its clauses, whose bindings may not run.
fn bind_nested<'t>(
    statement: Node<'t>,
    source: &'t str,
    definitions: &mut Vec<(&'t str, Node<'t>)>,
    bound: &mut HashMap<String, BTreeSet<usize>>,
) {
    for child in named_children(statement) {
        if child.kind() == "block" {
            bind_module_names(child, source, true, definitions, bound);
        } else if child.kind().ends_with("_clause") {
            bind_nested(child, source, definitions, bound);
        }
    }
}

/// Resolve imported calls and process values in lexical scope. A nested
/// function evaluates defaults when defined, but reads captured names when
/// called. A local import or parameter never changes a sibling's bindings.
fn visit_imported_uses(
    definition: Node,
    source: &str,
    aliases: ImportedBindings,
    mut visit: impl FnMut(Node, String),
) {
    walk_imported_uses(definition, source, aliases, Some(&mut visit));
}

type ImportObserver<'a> = dyn FnMut(Node, String) + 'a;

fn walk_imported_uses(
    definition: Node,
    source: &str,
    aliases: ImportedBindings,
    mut observer: Option<&mut ImportObserver<'_>>,
) -> ImportedBindings {
    let bindings_only = observer.is_none();
    let mut visit = |node, name| {
        if let Some(f) = &mut observer {
            f(node, name);
        }
    };
    // An assignment can copy between two captured names. Check complete
    // snapshots together, excluding names never mentioned in this scope.
    let mut seen = HashMap::<usize, Vec<ImportedBindings>>::new();
    let mut module_exit = None;
    let mut scopes = vec![(definition, aliases)];
    while let Some((scope, mut aliases)) = scopes.pop() {
        if let Some(parameters) = scope.child_by_field_name("parameters") {
            for param in named_children(parameters) {
                let name = param
                    .child_by_field_name("name")
                    .or_else(|| param.named_child(0))
                    .unwrap_or(param);
                aliases.remove(text(name, source));
            }
        }
        if scope != definition {
            let body = text(scope, source);
            aliases.retain(|name, _| body.contains(name.as_str()));
        }
        let snapshots = seen.entry(scope.id()).or_default();
        if snapshots.contains(&aliases) {
            continue;
        }
        // Bound the number of distinct snapshots retained per nested body.
        // For large call trees widen the final snapshot, visiting it again
        // only when an additional import can reach the body.
        if snapshots.len() < 16 {
            snapshots.push(aliases.clone());
        } else {
            let merged = snapshots.last_mut().unwrap();
            let mut changed = false;
            for (name, paths) in aliases {
                let known = merged.entry(name).or_default();
                let before = known.len();
                known.extend(paths);
                changed |= known.len() != before;
            }
            if !changed {
                continue;
            }
            aliases = merged.clone();
        }
        // A method can close over the scope containing its class, but bare
        // names in its body do not resolve through the class namespace.
        let aliases_outside_class = if scope.kind() == "class_definition" {
            aliases.clone()
        } else {
            HashMap::new()
        };
        let mut nested = Vec::new();
        let mut closures = HashMap::new();
        let mut called = HashMap::new();
        let mut direct_calls = BTreeSet::new();
        let mut escaped = BTreeSet::new();
        let mut revision = 0;
        let body = match scope.child_by_field_name("body") {
            Some(body) => body,
            None if scope.kind() == "module" => scope,
            None => continue,
        };
        let mut stack = vec![ImportedUseWork::Visit(body)];
        let mut comprehensions: Vec<(BTreeSet<String>, ImportedBindings)> = Vec::new();
        while let Some(work) = stack.pop() {
            let node = match work {
                ImportedUseWork::Visit(node) => node,
                ImportedUseWork::Invoke(inner) => {
                    // The callee was selected before evaluating arguments.
                    // Its free variables are looked up after those arguments.
                    if called.insert(inner.id(), revision) == Some(revision) {
                        continue;
                    }
                    let mut captured = aliases.clone();
                    if scope.kind() == "class_definition" {
                        captured = aliases_outside_class.clone();
                    } else {
                        // A call inside a comprehension still sees updates
                        // from walrus arguments, but not iteration variables.
                        for (targets, outer) in comprehensions.iter().rev() {
                            for name in targets {
                                if let Some(paths) = outer.get(name) {
                                    captured.insert(name.clone(), paths.clone());
                                } else {
                                    captured.remove(name);
                                }
                            }
                        }
                    }
                    scopes.push((inner, captured));
                    continue;
                }
                ImportedUseWork::Iterate(statement, previous, remaining) => {
                    if let Some(mut entry) = previous {
                        // The next iteration can observe writes from the last.
                        // Join instead of replacing to preserve the empty path.
                        let mut changed = false;
                        for (name, paths) in aliases {
                            changed |= join_paths(entry.entry(name).or_default(), paths);
                        }
                        aliases = entry;
                        if !changed {
                            continue;
                        }
                    }
                    if remaining == Some(0) {
                        continue;
                    }
                    stack.push(ImportedUseWork::Iterate(
                        statement,
                        Some(aliases.clone()),
                        remaining.map(|n| n - 1),
                    ));
                    if let Some(body) = statement.child_by_field_name("body") {
                        stack.push(ImportedUseWork::Visit(body));
                    }
                    if let Some(test_or_target) = statement
                        .child_by_field_name("condition")
                        .or_else(|| statement.child_by_field_name("left"))
                    {
                        stack.push(ImportedUseWork::Visit(test_or_target));
                    }
                    continue;
                }
                ImportedUseWork::EnterComprehension(targets) => {
                    let outer = aliases.clone();
                    if scope.kind() == "class_definition" && comprehensions.is_empty() {
                        aliases = aliases_outside_class.clone();
                    }
                    aliases.retain(|name, _| !targets.contains(name));
                    comprehensions.push((targets, outer));
                    continue;
                }
                ImportedUseWork::LeaveComprehension => {
                    let (targets, mut outer) = comprehensions.pop().unwrap();
                    if scope.kind() == "class_definition" && comprehensions.is_empty() {
                        aliases = outer;
                    } else {
                        // Only iteration targets are local. A walrus in a
                        // comprehension can rebind a name outside it.
                        outer.retain(|name, _| targets.contains(name));
                        aliases.extend(outer);
                    }
                    continue;
                }
                ImportedUseWork::Bind(name, binding) => {
                    let changed = if let Some(binding) = binding {
                        let changed = aliases.get(&name) != Some(&binding);
                        aliases.insert(name, binding);
                        changed
                    } else {
                        aliases.remove(&name).is_some()
                    };
                    revision += usize::from(changed);
                    continue;
                }
            };
            // Definitions replace copied names, but default arguments and
            // class bases are evaluated before the new name becomes visible.
            if matches!(node.kind(), "function_definition" | "class_definition")
                && let Some(name) = node.child_by_field_name("name")
                && !inside_conditional(node, scope)
            {
                stack.push(ImportedUseWork::Bind(text(name, source).into(), None));
            }
            match node.kind() {
                "function_definition" | "lambda" => {
                    if let Some(params) = node.child_by_field_name("parameters") {
                        stack.extend(
                            named_children(params)
                                .into_iter()
                                .rev()
                                .filter_map(|param| param.child_by_field_name("value"))
                                .map(ImportedUseWork::Visit),
                        );
                    }
                    if let Some(name) = node.child_by_field_name("name") {
                        closures.insert(text(name, source), node);
                    }
                    if !bindings_only && !comprehensions.is_empty() {
                        // Lambdas capture iteration variables even if they
                        // escape and are called after the loop has ended.
                        scopes.push((node, aliases.clone()));
                    } else {
                        nested.push(node);
                    }
                    continue;
                }
                "class_definition" => {
                    if !bindings_only && node.child_by_field_name("body").is_some() {
                        let aliases = if scope.kind() == "class_definition" {
                            aliases_outside_class.clone()
                        } else {
                            aliases.clone()
                        };
                        scopes.push((node, aliases));
                    }
                    if let Some(bases) = node.child_by_field_name("superclasses") {
                        stack.push(ImportedUseWork::Visit(bases));
                    }
                    continue;
                }
                "import_statement" | "import_from_statement" => {
                    let imports = import_aliases(node, source, &|_| true);
                    let conditional = inside_conditional(node, scope);
                    for (name, target) in imports {
                        if conditional {
                            aliases.entry(name).or_default().insert(target);
                        } else {
                            closures.remove(name.as_str());
                            aliases.insert(name, BTreeSet::from([target]));
                        }
                    }
                    revision += 1;
                    continue;
                }
                "assignment" | "named_expression" => {
                    // The assignment target itself is not a read. Its previous
                    // binding is still visible in the right hand expression.
                    let left = node
                        .child_by_field_name("left")
                        .or_else(|| node.child_by_field_name("name"));
                    let right = node
                        .child_by_field_name("right")
                        .or_else(|| node.child_by_field_name("value"));
                    if let Some(left) = left
                        && right.is_some()
                    {
                        stack.push(ImportedUseWork::Visit(left));
                    }
                    if let Some(right) = right {
                        stack.push(ImportedUseWork::Visit(right));
                    }
                    continue;
                }
                "augmented_assignment" => {
                    // The target is read before the right hand expression, then
                    // the in-place result is stored back into the target.
                    if let Some(left) = node.child_by_field_name("left").map(unwrap_grouped_target)
                        && left.kind() == "identifier"
                    {
                        let name = text(left, source).to_string();
                        stack.push(ImportedUseWork::Bind(
                            name.clone(),
                            aliases.get(&name).cloned(),
                        ));
                    }
                    if let Some(right) = node.child_by_field_name("right") {
                        stack.push(ImportedUseWork::Visit(right));
                    }
                    if let Some(left) = node.child_by_field_name("left") {
                        stack.push(ImportedUseWork::Visit(left));
                    }
                    continue;
                }
                "list_comprehension"
                | "set_comprehension"
                | "dictionary_comprehension"
                | "generator_expression" => {
                    comprehension_work(node, source, &aliases, &mut stack);
                    continue;
                }
                "for_statement" | "while_statement" => {
                    if let Some(otherwise) = node.child_by_field_name("alternative") {
                        stack.push(ImportedUseWork::Visit(otherwise));
                    }
                    let iterable = node.child_by_field_name("right");
                    let remaining = iterable
                        .map(unwrap_parens)
                        .filter(|items| {
                            matches!(items.kind(), "list" | "tuple" | "expression_list")
                        })
                        .and_then(|items| {
                            let values = named_children(items);
                            (!values.iter().any(|v| v.kind().contains("splat")))
                                .then(|| values.iter().filter(|v| !v.is_extra()).count())
                        });
                    stack.push(ImportedUseWork::Iterate(node, None, remaining));
                    // Unlike the condition of a while loop, a for iterable
                    // is evaluated only once, even if its body is revisited.
                    if let Some(iterable) = iterable {
                        stack.push(ImportedUseWork::Visit(iterable));
                    }
                    continue;
                }
                _ if !matches!(node.kind(), "attribute" | "subscript")
                    && node.parent().is_some_and(|parent| match parent.kind() {
                        "assignment" | "augmented_assignment" | "for_statement" => {
                            parent.child_by_field_name("left") == Some(node)
                        }
                        "named_expression" => parent.child_by_field_name("name") == Some(node),
                        "as_pattern" | "with_item" => {
                            parent.child_by_field_name("alias") == Some(node)
                        }
                        _ => false,
                    }) =>
                {
                    let parent = node.parent().unwrap();
                    let with_item = if parent.kind() == "with_item" {
                        Some(parent)
                    } else if parent.kind() == "as_pattern" {
                        let guard = std::iter::successors(parent.parent(), |n| n.parent())
                            .find(|n| matches!(n.kind(), "with_item" | "except_clause" | "case"));
                        if guard.is_none_or(|guard| guard.kind() != "with_item") {
                            continue;
                        }
                        guard
                    } else {
                        None
                    };
                    let target = unwrap_grouped_target(node);
                    let conditional_parent = if let Some(with_item) = with_item {
                        std::iter::successors(with_item.parent(), |n| n.parent())
                            .find(|n| n.kind() == "with_statement")
                            .and_then(|with_statement| with_statement.parent())
                    } else {
                        node.parent()
                    };
                    let name = text(target, source);
                    let right = parent
                        .child_by_field_name("right")
                        .or_else(|| parent.child_by_field_name("value"));
                    if matches!(parent.kind(), "assignment" | "named_expression")
                        && target.kind() == "identifier"
                        && right.is_some_and(|right| text(unwrap_parens(right), source) == name)
                    {
                        continue;
                    }
                    if parent.kind() == "augmented_assignment" && target.id() != node.id() {
                        stack.push(ImportedUseWork::Visit(target));
                        continue;
                    }
                    if parent.kind() == "augmented_assignment" {
                        if !bindings_only && node.kind() == "identifier" {
                            for value in process_values(node, source, &aliases) {
                                visit(node, value);
                            }
                        }
                        continue;
                    }
                    let right = right
                        .filter(|_| matches!(parent.kind(), "assignment" | "named_expression"));
                    let conditional = inside_conditional_from(conditional_parent, scope);
                    if !conditional && target.kind() == "identifier" {
                        if let Some(inner) = right
                            .map(unwrap_parens)
                            .filter(|v| v.kind() == "identifier")
                            .and_then(|v| closures.get(text(v, source)).copied())
                        {
                            closures.insert(name, inner);
                        } else {
                            closures.remove(name);
                        }
                    }
                    let mut work = Vec::new();
                    target_work(target, source, right, conditional, &aliases, &mut work);
                    stack.extend(work.into_iter().rev());
                    continue;
                }
                "attribute" | "identifier" if !bindings_only => {
                    if node.kind() == "identifier"
                        && !direct_calls.contains(&node.id())
                        && let Some(inner) = closures.get(text(node, source))
                    {
                        escaped.insert(inner.id());
                    }
                    for value in process_values(node, source, &aliases) {
                        visit(node, value);
                    }
                }
                "call"
                    if let Some(f) = node.child_by_field_name("function")
                        && let Some(callee) = dotted_reference(f, source) =>
                {
                    if !bindings_only
                        && let Some(inner) = closures.get(callee.as_str())
                        && !comprehensions
                            .iter()
                            .any(|(targets, _)| targets.contains(&callee))
                    {
                        direct_calls.insert(unwrap_parens(f).id());
                        stack.push(ImportedUseWork::Invoke(*inner));
                    }
                    for resolved in resolved_names(&callee, &aliases) {
                        visit(node, resolved);
                    }
                }
                _ => {}
            }
            // Only the object is evaluated. A member label cannot bind a
            // name or read a separate process value. Avoid a parent lookup
            // for every label in a long attribute chain.
            if node.kind() == "attribute"
                && let Some(obj) = node.child_by_field_name("object")
            {
                stack.push(ImportedUseWork::Visit(obj));
                continue;
            }
            stack.extend(
                named_children(node)
                    .into_iter()
                    .rev()
                    .map(ImportedUseWork::Visit),
            );
        }
        if bindings_only {
            return aliases;
        }
        if scope.kind() == "module" {
            module_exit = Some(aliases.clone());
        }
        // Escaping functions (including top-level exports) can see imports
        // made after their definition. Defer bodies until their scope ends.
        for inner in nested {
            if (!called.contains_key(&inner.id()) || escaped.contains(&inner.id()))
                && inner.child_by_field_name("body").is_some()
            {
                let aliases = if scope.kind() == "class_definition" {
                    // The class body and defaults ran with the entry snapshot.
                    // A method called after module initialization sees the
                    // later globals, outside the class's own namespace.
                    if enclosing_function(scope).is_none() {
                        module_exit
                            .as_ref()
                            .unwrap_or(&aliases_outside_class)
                            .clone()
                    } else {
                        aliases_outside_class.clone()
                    }
                } else {
                    aliases.clone()
                };
                scopes.push((inner, aliases));
            }
        }
    }
    HashMap::new()
}

pub(crate) fn is_main_guard(statement: Node, source: &str) -> bool {
    if statement.kind() != "if_statement" {
        return false;
    }
    let Some(condition) = statement.child_by_field_name("condition") else {
        return false;
    };
    let condition = unwrap_parens(condition);
    if condition.kind() != "comparison_operator" {
        return false;
    }
    let mut cursor = condition.walk();
    let parts: Vec<_> = condition
        .children(&mut cursor)
        .filter(|n| !n.is_extra())
        .collect();
    let [left, operator, right] = parts.as_slice() else {
        return false;
    };
    if operator.kind() != "==" {
        return false;
    }
    let operand = |node| text(unwrap_parens(node), source);
    matches!(
        (operand(*left), operand(*right)),
        ("__name__", "\"__main__\"" | "'__main__'") | ("\"__main__\"" | "'__main__'", "__name__")
    )
}

/// Names that read the command line or set the exit status.
const PROGRAM_NAMES: [&str; 7] = [
    "argv",
    "ArgumentParser",
    "parse_args",
    "parse_known_args",
    "exit",
    "_exit",
    "SystemExit",
];

/// Whether a main guard reads the command line or sets the exit status, itself or through the
/// module's functions it calls, as a program does and a demo or a benchmark does not.
fn main_guard_is_program(root: Node, source: &str) -> bool {
    let mut program: HashSet<&str> = PROGRAM_NAMES.into();
    // `from sys import argv as args` reads the command line under another name.
    syntax::walk(root, |n| {
        if n.kind() == "aliased_import"
            && let Some(name) = n.child_by_field_name("name")
            && let Some(alias) = n.child_by_field_name("alias")
            && PROGRAM_NAMES.contains(&text(name, source))
        {
            program.insert(text(alias, source));
        }
    });
    let items = named_children(root);
    let mut functions: HashMap<&str, Node> = items
        .iter()
        .map(|item| unwrap_decorated(*item, source).1)
        .filter(|definition| definition.kind() == "function_definition")
        .filter_map(|f| {
            Some((
                text(f.child_by_field_name("name")?, source),
                f.child_by_field_name("body")?,
            ))
        })
        .collect();
    let mut pending: Vec<Node> = items
        .iter()
        .filter(|statement| is_main_guard(**statement, source))
        .filter_map(|statement| statement.child_by_field_name("consequence"))
        .collect();
    let mut found = false;
    while !found && let Some(body) = pending.pop() {
        syntax::walk(body, |n| {
            if n.kind() == "identifier" {
                let name = text(n, source);
                found |= program.contains(name);
                // Taken out, so that each function is read once.
                pending.extend(functions.remove(name));
            }
        });
    }
    found
}

/// Functions the file runs as a program: the calls inside `if __name__ == "__main__":`, or
/// every top-level call in a package's `__main__.py`.
fn entry_calls<'s>(root: Node, source: &'s str, main_module: bool) -> Vec<&'s str> {
    let mut out = Vec::new();
    let mut collect = |node: Node| {
        syntax::walk(node, |n| {
            if n.kind() == "call"
                && let Some(f) = n.child_by_field_name("function")
                && f.kind() == "identifier"
            {
                out.push(text(f, source));
            }
        });
    };
    for statement in named_children(root) {
        if is_main_guard(statement, source) {
            if let Some(body) = statement.child_by_field_name("consequence") {
                collect(body);
            }
        } else if main_module && statement.kind() == "expression_statement" {
            collect(statement);
        }
    }
    out
}

/// The names a module's `__all__` lists, when its top level sets it from string literals only:
/// `__all__ = [...]` (with or without a type; the last one wins) and `__all__ += [...]`. `None`
/// when there is no `__all__`, or when it is built or changed any other way (`+ other.__all__`,
/// `sorted(...)`, `__all__.extend(...)`, inside an `if` or `try` block), so the caller falls
/// back to the names without a leading underscore instead of trusting a partial list.
pub(crate) fn dunder_all(root: Node, source: &str) -> Option<Vec<String>> {
    let mut names: Option<Vec<String>> = None;
    for statement in named_children(root) {
        match statement.kind() {
            "expression_statement" => {}
            // Their bodies are not the module's top level.
            "function_definition" | "class_definition" | "decorated_definition" => continue,
            // A change inside a block (`if sys.platform == ...: __all__ += [...]`) cannot be
            // followed.
            _ if mentions_all(statement, source) => return None,
            _ => continue,
        }
        for node in named_children(statement) {
            let left = node.child_by_field_name("left").map(|l| text(l, source));
            match node.kind() {
                "assignment" | "augmented_assignment" if left == Some("__all__") => {
                    // `__all__: list[str]` alone declares it without a value.
                    let Some(right) = node.child_by_field_name("right") else {
                        continue;
                    };
                    let listed = string_literals(right, source)?;
                    match node
                        .child_by_field_name("operator")
                        .map(|o| text(o, source))
                    {
                        None => names = Some(listed),
                        Some("+=") => names.get_or_insert_with(Vec::new).extend(listed),
                        Some(_) => return None,
                    }
                }
                _ if mentions_all(node, source) => return None,
                _ => {}
            }
        }
    }
    names
}

fn plain_string_literal(item: Node, source: &str) -> Option<String> {
    if item.kind() == "concatenated_string" {
        return named_children(item)
            .into_iter()
            .filter(|n| n.kind() != "comment")
            .map(|n| plain_string_literal(n, source))
            .collect::<Option<String>>();
    }
    if item.kind() != "string" {
        return None;
    }
    let mut content = String::new();
    for part in named_children(item) {
        match part.kind() {
            // Bytes are not names.
            "string_start" if text(part, source).contains(['b', 'B']) => return None,
            "string_start" | "string_end" => {}
            // Escape sequences and f-string interpolations would need evaluation.
            "string_content" if part.named_child_count() > 0 => return None,
            "string_content" => content.push_str(text(part, source)),
            _ => return None,
        }
    }
    Some(content)
}

/// The values of a list or tuple made only of plain string literals (comments allowed).
fn string_literals(node: Node, source: &str) -> Option<Vec<String>> {
    if !matches!(node.kind(), "list" | "tuple" | "expression_list") {
        return None;
    }
    let mut out = Vec::new();
    for item in named_children(node) {
        match item.kind() {
            "comment" => {}
            "string" | "concatenated_string" => out.push(plain_string_literal(item, source)?),
            _ => return None,
        }
    }
    Some(out)
}

/// Whether the module's own `__all__` appears inside `node`; `other.__all__` and a keyword
/// argument named `__all__` do not count. Below 256 levels the answer is "yes": a tree that deep
/// cannot be read to the end, and the caller then falls back to the names without an underscore.
pub(crate) fn mentions_all(node: Node, source: &str) -> bool {
    mentions_all_checked(node, source).unwrap_or(true)
}

/// Like `mentions_all`, but `None` when the tree is too deep to be read to the end: a caller
/// that wants an exact reason tells this case apart from a truly built `__all__`.
pub(crate) fn mentions_all_checked(node: Node, source: &str) -> Option<bool> {
    mentions_all_at(node, source, 0)
}

fn mentions_all_at(node: Node, source: &str, depth: usize) -> Option<bool> {
    if depth >= 256 {
        return None;
    }
    match node.kind() {
        "identifier" => Some(text(node, source) == "__all__"),
        "attribute" => match node.child_by_field_name("object") {
            Some(object) => mentions_all_at(object, source, depth + 1),
            None => Some(false),
        },
        "keyword_argument" => match node.child_by_field_name("value") {
            Some(value) => mentions_all_at(value, source, depth + 1),
            None => Some(false),
        },
        _ => {
            let mut deep = false;
            for child in named_children(node) {
                match mentions_all_at(child, source, depth + 1) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => deep = true,
                }
            }
            if deep { None } else { Some(false) }
        }
    }
}

fn unwrap_decorated<'t>(node: Node<'t>, source: &str) -> (Vec<String>, Node<'t>) {
    if node.kind() != "decorated_definition" {
        return (Vec::new(), node);
    }
    let decorators = named_children(node)
        .into_iter()
        .filter(|n| n.kind() == "decorator")
        .map(|d| {
            let t = text(d, source).trim_start_matches('@').trim();
            t.split('(').next().unwrap_or(t).to_string()
        })
        .collect();
    (
        decorators,
        node.child_by_field_name("definition").unwrap_or(node),
    )
}

/// The `@overload` signatures of functions the module implements further down. They only tell a
/// type checker what the implementation accepts; the implementation is the one that runs.
fn overload_stubs(root: Node, source: &str, aliases: &HashMap<String, String>) -> HashSet<usize> {
    let mut implemented = HashSet::new();
    let mut stubs = HashSet::new();
    for item in named_children(root).into_iter().rev() {
        let (decorators, definition) = unwrap_decorated(item, source);
        if definition.kind() != "function_definition" {
            continue;
        }
        let Some(name) = definition.child_by_field_name("name") else {
            continue;
        };
        let overload = |d: &String| {
            matches!(
                resolve_alias(d, aliases).as_str(),
                "typing.overload" | "typing_extensions.overload"
            )
        };
        if !decorators.iter().any(overload) {
            implemented.insert(text(name, source));
        } else if implemented.contains(text(name, source)) {
            stubs.insert(definition.id());
        }
    }
    stubs
}

/// Unannotated parameters the body uses as numbers (`r - g`, `x * 0.5`, `max(r, g)`, `x < 1`)
/// become `number`: generated inputs then fit what the code expects. `int(s)`, `float(s)` and
/// `s * n` also take strings, so they say nothing: a parameter typed `number` is never recorded
/// with a string.
pub fn infer_numbers(params: &mut [Param], body: Node, source: &str) {
    let unknown: Vec<String> = params
        .iter()
        .filter(|p| p.ts_type == "unknown" && p.default.is_none())
        .map(|p| p.name.clone())
        .collect();
    if unknown.is_empty() {
        return;
    }
    let mut numeric: Vec<String> = Vec::new();
    let is_number = |n: Node| matches!(n.kind(), "integer" | "float");
    syntax::walk(body, |n| {
        let operands: Vec<Node> = match n.kind() {
            "binary_operator" => {
                let op = n
                    .child_by_field_name("operator")
                    .map_or("", |o| text(o, source));
                let (Some(l), Some(r)) = (
                    n.child_by_field_name("left"),
                    n.child_by_field_name("right"),
                ) else {
                    return;
                };
                match op {
                    "-" | "/" | "//" | "**" => vec![l, r],
                    // `s * n` repeats a string: only a float literal says the other side is a number.
                    "*" if l.kind() == "float" || r.kind() == "float" => vec![l, r],
                    "+" if is_number(l) || is_number(r) => vec![l, r],
                    "%" if is_number(l) => vec![l, r],
                    _ => return,
                }
            }
            "comparison_operator" => {
                let parts = named_children(n);
                if !parts.iter().any(|p| is_number(*p)) {
                    return;
                }
                parts
            }
            "call" => {
                let f = n
                    .child_by_field_name("function")
                    .map_or("", |f| text(f, source));
                if !matches!(f, "min" | "max" | "abs" | "round" | "divmod")
                    && !f.starts_with("math.")
                {
                    return;
                }
                n.child_by_field_name("arguments")
                    .map(named_children)
                    .unwrap_or_default()
            }
            _ => return,
        };
        for o in operands {
            if o.kind() == "identifier" {
                let name = text(o, source).to_string();
                if unknown.contains(&name) && !numeric.contains(&name) {
                    numeric.push(name);
                }
            }
        }
    });
    for p in params.iter_mut().filter(|p| numeric.contains(&p.name)) {
        p.ts_type = "number".into();
    }
}

fn yields_in_own_scope(body: Node) -> bool {
    let mut cursor = body.walk();
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        if node.kind() == "yield" {
            return true;
        }
        if matches!(
            node.kind(),
            "function_definition" | "lambda" | "class_definition"
        ) {
            continue;
        }
        let children: Vec<Node> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    false
}

fn function(
    path: &str,
    node: Node,
    source: &str,
    decorators: &[String],
    method: bool,
    visible_aliases: &[super::TypeAlias],
    file_aliases: &[super::TypeAlias],
) -> Option<ExportedFn> {
    let visible_aliases = without_type_parameter_aliases(node, source, visible_aliases);
    let name = text(node.child_by_field_name("name")?, source).to_string();
    let is_async = text(node, source).starts_with("async");
    let (mut params, mut blocker) = parameters(
        node.child_by_field_name("parameters")?,
        source,
        method,
        path,
        &visible_aliases,
        file_aliases,
    );
    let body = node.child_by_field_name("body");
    if let Some(body) = body {
        infer_numbers(&mut params, body, source);
    }
    let generator = body.is_some_and(yields_in_own_scope);
    // An untyped parameter that the body calls is a callable: it cannot cross a bridge.
    if let Some(body) = body {
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        syntax::walk(body, |n| {
            if n.kind() == "call"
                && let Some(f) = n.child_by_field_name("function")
                && f.kind() == "identifier"
                && names.contains(&text(f, source))
                && blocker.is_none()
            {
                blocker = Some(format!(
                    "calls its parameter `{}`: a callable",
                    text(f, source)
                ));
            }
        });
    }
    if let Some(d) = decorators
        .iter()
        .find(|d| !SAFE_DECORATORS.contains(&d.as_str()))
    {
        blocker = blocker.or_else(|| Some(format!("decorated with `@{d}`")));
    }
    // No return annotation, but the body returns a `lambda` or an inner `def`: a function
    // cannot cross a bridge.
    if blocker.is_none()
        && node.child_by_field_name("return_type").is_none()
        && let Some(body) = body
        && returns_function(body, source)
    {
        blocker = Some("returns a function".into());
    }
    if is_async && !method {
        let reason = if generator {
            "async generator: calling it returns an async generator, not its result"
        } else {
            "async: calling it returns a coroutine, not its result"
        };
        blocker = blocker.or_else(|| Some(reason.into()));
    }
    let mut returns: String = node.child_by_field_name("return_type").map_or_else(
        || "unknown".into(),
        |r| {
            let (mapped, _, problem, _) =
                mapped_hint(text(r, source), &visible_aliases, file_aliases, path);
            if let Some(problem) = problem {
                blocker.get_or_insert(problem);
            }
            mapped
        },
    );
    // The annotation says `None`, or there is none and the body never returns a value.
    if !generator
        && returns == "unknown"
        && let Some(body) = body
        && !super::effects::has_value_return(super::Lang::Python, text(body, source))
    {
        returns = "undefined".into();
    }
    if blocker.is_none() {
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        // A method's effects stay unseen (the calls after it show the instance, not the
        // arguments); a top-level function's are recorded.
        blocker = super::effects::python_text_reason(&names, text(node, source), method);
    }
    let (mutates, prints) = if method {
        (Vec::new(), false)
    } else {
        crate::ts::exports::observed_effects(super::Lang::Python, &params, text(node, source))
    };
    Some(ExportedFn {
        mutates,
        prints,
        name,
        file: path.to_string(),
        line: syntax::line(node),
        params,
        returns,
        is_async,
        is_generator: generator,
        blocker,
        ..Default::default()
    })
}

/// Whether the body `return`s a `lambda` or a `def` inside the function, at its own level.
fn returns_function(body: Node, source: &str) -> bool {
    let mut inner_defs: Vec<String> = Vec::new();
    collect_inner_defs(body, source, &mut inner_defs);
    let mut returns_function = false;
    syntax::walk(body, |n| {
        if n.kind() == "return_statement"
            && !inside_inner_def(n, body)
            && let Some(expr) = named_expr(n)
        {
            let expr = unwrap_parens(expr);
            let returns_lambda = expr.kind() == "lambda";
            let returns_inner_def = expr.kind() == "identifier" && {
                let name = text(expr, source);
                inner_defs.iter().any(|n| n == name) && !reassigned_before(name, n, body, source)
            };
            if returns_lambda || returns_inner_def {
                returns_function = true;
            }
        }
    });
    returns_function
}

/// Collect `def`s bound in this scope, incl. in control-flow blocks; not inside nested `def`/`class`.
fn collect_inner_defs(node: Node, source: &str, out: &mut Vec<String>) {
    for child in named_children(node) {
        match child.kind() {
            "function_definition" => {
                if let Some(name) = child.child_by_field_name("name") {
                    out.push(text(name, source).to_string());
                }
            }
            "class_definition" => {}
            _ => collect_inner_defs(child, source, out),
        }
    }
}

/// Whether a `name` in `inner_defs` is definitely reassigned in this scope before `ret`.
fn reassigned_before(name: &str, ret: Node, body: Node, source: &str) -> bool {
    let mut found = false;
    syntax::walk(body, |n| {
        if !found
            && n.start_byte() < ret.start_byte()
            && !inside_inner_def(n, body)
            && !inside_conditional(n, body)
            && is_reassignment_of(n, name, source)
        {
            found = true;
        }
    });
    found
}

/// Whether `n` rebinds `name`, excluding `name = name`.
fn is_reassignment_of(n: Node, name: &str, source: &str) -> bool {
    let bound = match n.kind() {
        "assignment" | "augmented_assignment" | "for_statement" => n
            .child_by_field_name("left")
            .is_some_and(|l| target_contains(l, name, source)),
        "named_expression" => n
            .child_by_field_name("name")
            .is_some_and(|x| text(x, source) == name),
        _ => false,
    };
    if !bound {
        return false;
    }
    // `name = name` leaves the binding unchanged.
    !(n.kind() == "assignment"
        && n.child_by_field_name("right")
            .is_some_and(|r| r.kind() == "identifier" && text(r, source) == name))
}

/// Whether `name` appears in an assignment target (incl. tuple/list destructuring).
fn target_contains(target: Node, name: &str, source: &str) -> bool {
    if target.kind() == "identifier" {
        return text(target, source) == name;
    }
    named_children(target)
        .into_iter()
        .any(|c| target_contains(c, name, source))
}

/// Whether `node` sits inside a conditional/loop, so a reassignment is not definite.
fn inside_conditional(node: Node, body: Node) -> bool {
    inside_conditional_from(node.parent(), body)
}

fn inside_conditional_from(mut parent: Option<Node>, body: Node) -> bool {
    let mut child = None;
    while let Some(p) = parent {
        if p.id() == body.id() {
            break;
        }
        if matches!(
            p.kind(),
            "if_statement"
                | "elif_clause"
                | "else_clause"
                | "for_statement"
                | "while_statement"
                | "try_statement"
                | "except_clause"
                | "with_statement"
                | "match_statement"
                | "case"
                | "if_clause"
        ) {
            return true;
        }
        if let Some(child) = child {
            if p.kind() == "boolean_operator" && p.child_by_field_name("right") == Some(child) {
                return true;
            }
            match p.kind() {
                "list_comprehension"
                | "set_comprehension"
                | "dictionary_comprehension"
                | "generator_expression"
                | "comparison_operator"
                | "conditional_expression" => {
                    let mut children = named_children(p).into_iter().filter(|n| !n.is_extra());
                    if p.kind() == "comparison_operator" {
                        if children.position(|n| n == child) > Some(1) {
                            return true;
                        }
                    } else if children.next() == Some(child)
                        || (p.kind() == "conditional_expression"
                            && children.next_back() == Some(child))
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        child = Some(p);
        parent = p.parent();
    }
    false
}

/// First named child, ignoring comments/continuation extras.
fn named_expr(node: Node) -> Option<Node> {
    named_children(node)
        .into_iter()
        .find(|c| c.kind() != "comment" && c.kind() != "line_continuation")
}

/// Unwrap parentheses around an expression, keeping calls/tuples opaque.
fn unwrap_parens(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression"
        && let Some(inner) = named_expr(node)
    {
        node = inner;
    }
    node
}

/// Whether `node` sits inside a nested `def`, not just inside `body`.
fn inside_inner_def(node: Node, body: Node) -> bool {
    let mut parent = node.parent();
    while let Some(p) = parent {
        if p.id() == body.id() {
            break;
        }
        if p.kind() == "function_definition" {
            return true;
        }
        parent = p.parent();
    }
    false
}

/// Infer the dialect type of an unannotated default value expression.
fn default_literal_type(value: Option<Node>, source: &str) -> &'static str {
    let Some(value) = value else {
        return "unknown";
    };
    let (literal, signed) = match value.kind() {
        "unary_operator"
            if value
                .child_by_field_name("operator")
                .is_some_and(|op| matches!(text(op, source), "-" | "+")) =>
        {
            let Some(arg) = value.child_by_field_name("argument") else {
                return "unknown";
            };
            if !matches!(arg.kind(), "integer" | "float") {
                return "unknown";
            }
            (arg, true)
        }
        _ => (value, false),
    };
    let literal_text = text(literal, source);
    match literal.kind() {
        "integer" | "float" if literal_text.ends_with(['j', 'J']) => "unknown",
        "integer" | "float"
            if signed && crate::codegen_py::rust_literal(text(value, source)).is_none() =>
        {
            "unknown"
        }
        "float"
            if !literal_text
                .replace('_', "")
                .parse::<f64>()
                .is_ok_and(f64::is_finite) =>
        {
            "unknown"
        }
        "integer" => "int",
        "float" => "number",
        // `b"..."` is a `string` node too; only its prefix says it holds bytes.
        "string" if is_bytes_literal(literal, source) => "pybytes",
        "string" => "string",
        "true" | "false" => "boolean",
        _ => "unknown",
    }
}

/// Whether a string literal has a `b` or `B` in its prefix (`b"x"`, `rb'x'`, `Br"x"`).
fn is_bytes_literal(string: Node, source: &str) -> bool {
    named_children(string)
        .into_iter()
        .any(|part| part.kind() == "string_start" && text(part, source).contains(['b', 'B']))
}

/// Parameters in the type dialect, and a reason when the signature cannot cross a bridge.
fn parameters(
    node: Node,
    source: &str,
    method: bool,
    path: &str,
    visible_aliases: &[super::TypeAlias],
    file_aliases: &[super::TypeAlias],
) -> (Vec<Param>, Option<String>) {
    let mut params: Vec<Param> = Vec::new();
    let mut blocker = None;
    let mut keyword_only = false;
    for (i, p) in named_children(node).into_iter().enumerate() {
        let name = |n: Option<Node>| n.map(|n| text(n, source).to_string()).unwrap_or_default();
        if method && i == 0 {
            let receiver = match p.kind() {
                "identifier" => text(p, source),
                "typed_parameter" => named_children(p)
                    .into_iter()
                    .next()
                    .map_or("", |n| text(n, source)),
                "default_parameter" | "typed_default_parameter" => p
                    .child_by_field_name("name")
                    .map_or("", |n| text(n, source)),
                _ => "",
            };
            if matches!(receiver, "self" | "cls") {
                continue;
            }
        }
        let param = match p.kind() {
            "identifier" => Param {
                name: text(p, source).into(),
                ts_type: "unknown".into(),
                ..Default::default()
            },
            "typed_parameter" => {
                let inner = named_children(p).into_iter().next();
                let (ty, native_type, problem) = p.child_by_field_name("type").map_or_else(
                    || ("unknown".into(), None, None),
                    |t| {
                        let (mapped, native, problem, _) =
                            mapped_hint(text(t, source), visible_aliases, file_aliases, path);
                        (mapped, native, problem)
                    },
                );
                if let Some(problem) = problem {
                    blocker.get_or_insert(problem);
                }
                match inner.map(|n| n.kind()) {
                    Some("list_splat_pattern") => {
                        blocker = Some("takes `*args`".into());
                        continue;
                    }
                    Some("dictionary_splat_pattern") => {
                        blocker = Some("takes `**kwargs`".into());
                        continue;
                    }
                    _ => Param {
                        name: name(inner),
                        ts_type: ty,
                        native_type,
                        ..Default::default()
                    },
                }
            }
            "default_parameter" | "typed_default_parameter" => {
                let value = p.child_by_field_name("value");
                let default = value.map(|v| text(v, source).to_string());
                let (ty, native_type) = match p.child_by_field_name("type") {
                    Some(t) => {
                        let (ty, native, problem, _) =
                            mapped_hint(text(t, source), visible_aliases, file_aliases, path);
                        if let Some(problem) = problem {
                            blocker.get_or_insert(problem);
                        }
                        (ty, native)
                    }
                    None => (default_literal_type(value, source).into(), None),
                };
                Param {
                    name: name(p.child_by_field_name("name")),
                    ts_type: ty,
                    optional: true,
                    default,
                    native_type,
                    ..Default::default()
                }
            }
            "list_splat_pattern" => {
                blocker = Some("takes `*args`".into());
                continue;
            }
            "dictionary_splat_pattern" => {
                blocker = Some("takes `**kwargs`".into());
                continue;
            }
            "keyword_separator" => {
                keyword_only = true;
                continue;
            }
            "positional_separator" => {
                for p in &mut params {
                    p.positional_only = Some(true);
                }
                continue;
            }
            _ => continue,
        };
        params.push(Param {
            keyword_only,
            positional_only: Some(false),
            ..param
        });
    }
    (params, blocker)
}

fn class(
    path: &str,
    node: Node,
    source: &str,
    decorators: &[String],
    file_aliases: &[super::TypeAlias],
    module_aliases: &ImportedBindings,
    definition_reads: &HashMap<usize, String>,
) -> Option<ExportedClass> {
    let visible_aliases = without_type_parameter_aliases(node, source, file_aliases);
    let visible_aliases = class_aliases(node, source, &visible_aliases);
    let name = text(node.child_by_field_name("name")?, source).to_string();
    let mut blockers = Vec::new();
    blockers.extend(definition_reads.get(&node.id()).cloned());
    if let Some(bases) = node.child_by_field_name("superclasses") {
        let bases: Vec<&str> = named_children(bases)
            .into_iter()
            .map(|b| text(b, source))
            .filter(|b| *b != "object")
            .collect();
        if !bases.is_empty() {
            blockers.push(format!("inherits from {}", bases.join(", ")));
        }
    }
    if let Some(d) = decorators.first() {
        blockers.push(format!("decorated with `@{d}`"));
    }
    let mut constructor = Vec::new();
    let mut methods = Vec::new();
    for item in named_children(node.child_by_field_name("body")?) {
        let (decorators, definition) = unwrap_decorated(item, source);
        match definition.kind() {
            "function_definition" => {
                let method_name = definition
                    .child_by_field_name("name")
                    .map_or("", |n| text(n, source));
                // `self.name = ...` with a public name: callers can read the attribute, and the
                // wrapper exposes methods only, so the class cannot cross unchanged.
                if let Some(body) = definition.child_by_field_name("body") {
                    public_attribute_writes(body, source, method_name, &mut blockers);
                }
                if method_name == "__init__" {
                    let constructor_aliases =
                        without_type_parameter_aliases(definition, source, &visible_aliases);
                    let (params, blocker) = parameters(
                        definition.child_by_field_name("parameters")?,
                        source,
                        true,
                        path,
                        &constructor_aliases,
                        file_aliases,
                    );
                    constructor = params;
                    blockers.extend(blocker);
                    blockers.extend(imported_environment_read(
                        definition,
                        source,
                        module_aliases,
                        &constructor,
                        definition_reads,
                    ));
                    if constructor.iter().any(|p| p.keyword_only) {
                        blockers.push("constructor takes a keyword-only parameter".into());
                    }
                } else if method_name.starts_with("__") && method_name.ends_with("__") {
                    blockers.push(format!("special method `{method_name}`"));
                } else if method_name.starts_with('_') {
                } else if let Some(d) = decorators.first() {
                    blockers.push(format!("`@{d}` method `{method_name}`"));
                } else if let Some(mut f) = function(
                    path,
                    definition,
                    source,
                    &[],
                    true,
                    &visible_aliases,
                    file_aliases,
                ) {
                    if f.params.iter().any(|p| p.keyword_only) {
                        f.blocker
                            .get_or_insert_with(|| "takes a keyword-only parameter".into());
                    }
                    if f.is_async || f.is_generator {
                        blockers.push(format!("async or generator method `{}`", f.name));
                    }
                    if f.returns
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|w| w == name || w == "Self")
                    {
                        blockers.push(format!("method `{}` returns an instance", f.name));
                    }
                    if f.blocker.is_none() {
                        f.blocker = imported_environment_read(
                            definition,
                            source,
                            module_aliases,
                            &f.params,
                            definition_reads,
                        );
                    }
                    methods.push(f);
                }
            }
            "expression_statement" => {
                let assignment = named_children(definition)
                    .into_iter()
                    .find(|n| n.kind() == "assignment");
                if let Some(left) = assignment.and_then(|a| a.child_by_field_name("left")) {
                    let attr = text(left, source);
                    if !attr.starts_with('_') {
                        blockers.push(format!("public class attribute `{attr}`"));
                    }
                }
            }
            _ => {}
        }
    }
    blockers.sort();
    blockers.dedup();
    Some(ExportedClass {
        name,
        file: path.to_string(),
        line: syntax::line(node),
        constructor,
        methods,
        blocker: (!blockers.is_empty()).then(|| blockers.join(", ")),
    })
}

/// Public attributes a method writes: `self.name = ...`, `self.name += ...`,
/// `setattr(self, "name", ...)`, or a write through `self.__dict__`. The bindings expose
/// methods, not attributes, so such a class would lose the attribute for its callers.
fn public_attribute_writes(body: Node, source: &str, method: &str, out: &mut Vec<String>) {
    fn visit(node: Node, source: &str, method: &str, out: &mut Vec<String>) {
        // A nested function can capture the outer receiver, or bind its own.
        if node.kind() == "function_definition"
            && let Some(params) = node.child_by_field_name("parameters")
            && named_children(params).iter().any(|p| {
                let name = p
                    .child_by_field_name("name")
                    .or_else(|| p.named_child(0))
                    .unwrap_or(*p);
                text(name, source) == "self"
            })
        {
            return;
        }
        // A nested class body runs in the enclosing method, so a bare `self.value = 1`
        // there writes this class's attribute. Its methods have their own `self` and do
        // not run here, so skip them.
        if node.kind() == "class_definition" {
            if let Some(body) = node.child_by_field_name("body") {
                for child in named_children(body) {
                    if child.kind() != "function_definition" {
                        visit(child, source, method, out);
                    }
                }
            }
            return;
        }
        if matches!(node.kind(), "assignment" | "augmented_assignment")
            && let Some(left) = node.child_by_field_name("left")
        {
            let dict_write = left.kind() == "subscript"
                && !left
                    .child_by_field_name("subscript")
                    .and_then(|key| plain_string_literal(unwrap_parens(key), source))
                    .is_some_and(|name| name.starts_with('_'))
                && left.child_by_field_name("value").is_some_and(|v| {
                    matches!(
                        text(unwrap_parens(v), source),
                        "self.__dict__" | "vars(self)"
                    )
                });
            let left = text(left, source);
            if dict_write || left == "self.__dict__" {
                out.push(format!("`{method}` writes attributes through `__dict__`"));
            } else if let Some(attr) = left.strip_prefix("self.")
                && !attr.starts_with('_')
                && !attr.contains('.')
                && !attr.contains('[')
            {
                out.push(format!("public attribute `{attr}` set by `{method}`"));
            }
        }
        if node.kind() == "call"
            && let Some(function) = node.child_by_field_name("function")
            && text(function, source) == "setattr"
            && let Some(arguments) = node.child_by_field_name("arguments")
        {
            let parts: Vec<Node> = named_children(arguments);
            if parts.len() >= 2 && text(parts[0], source) == "self" {
                let name = text(parts[1], source).trim_matches(['"', '\'']);
                if !name.starts_with('_') {
                    out.push(format!("public attribute `{name}` set by `{method}`"));
                }
            }
        }
        for child in named_children(node) {
            visit(child, source, method, out);
        }
    }

    visit(body, source, method, out);
}

/// The first class of this unit that a return hint names, if any.
fn named_class(hint: &str, classes: &[String], aliases: &[super::TypeAlias]) -> Option<String> {
    // Hide Literal values and Annotated metadata, but retain quoted forward references.
    let protect = |hint: &str| protect_hint(hint, &mut Vec::new(), &mut false);
    let hint = protect(hint);
    let aliases = aliases
        .iter()
        .map(|alias| super::TypeAlias {
            target: protect(&alias.target),
            ..alias.clone()
        })
        .collect::<Vec<_>>();
    let expanded = super::resolve_type_aliases(&hint, &aliases).ok()?;
    expanded
        .text
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .find(|word| classes.iter().any(|class| class == word))
        .map(str::to_string)
}

/// The integer values of a `Literal[...]` hint, also under `Annotated[...]`, so `record` can
/// draw them: the hint maps to `int`, which says nothing about which ints the function takes.
/// `None` among the values is skipped (the type already says `undefined`); any other value that
/// is not an integer gives `None`.
pub fn literal_ints(hint: &str) -> Option<Vec<i64>> {
    let mut hint = hint.to_string();
    loop {
        let normalized = hint.trim().trim_matches(['"', '\'']).trim();
        let normalized = normalized.strip_prefix("typing.").unwrap_or(normalized);
        let members = split_top(normalized, '|');
        if members.len() > 1 {
            return union_ints(&members);
        }
        let i = normalized.find('[')?;
        let args = split_top(normalized[i + 1..].strip_suffix(']')?, ',');
        match normalized[..i].trim() {
            "Annotated" | "Optional" => hint = args.first()?.clone(),
            "Union" => return union_ints(&args),
            "Literal" => {
                let ints = args
                    .iter()
                    .map(|a| a.trim())
                    .filter(|a| *a != "None")
                    .map(|a| a.parse::<i64>().ok())
                    .collect::<Option<Vec<_>>>()?;
                return (!ints.is_empty()).then_some(ints);
            }
            _ => return None,
        }
    }
}

fn union_ints(members: &[String]) -> Option<Vec<i64>> {
    let mut ints = Vec::new();
    for m in members.iter().map(|m| m.trim()).filter(|m| *m != "None") {
        ints.extend(literal_ints(m)?);
    }
    (!ints.is_empty()).then_some(ints)
}

/// The `native_type` of a parameter with this hint: the integer values of a `Literal`, written
/// `Literal[1, 2, 3]`, which `record` draws from (`harness::args_for`).
fn literal_native(hint: &str) -> Option<String> {
    let ints = literal_ints(hint)?;
    let ints: Vec<String> = ints.iter().map(i64::to_string).collect();
    Some(format!("Literal[{}]", ints.join(", ")))
}

/// A Python type hint in the TS-like dialect: `list[str]` -> `string[]`, `Optional[int]` ->
/// `int | undefined`, `Callable[...]` -> a function type (which keeps the export in Python).
pub fn to_ts_type(hint: &str) -> String {
    // Standalone hints use the standard typing names, as in the type reference.
    map_type(hint, true)
}

fn source_type(hint: &str) -> String {
    // mapped_hint has already expanded visible imports and aliases in a source file.
    map_type(hint, false)
}

fn map_type(hint: &str, assume_typing_names: bool) -> String {
    let mut hint = hint.to_string();
    loop {
        let normalized = hint.trim().trim_matches(|c| c == '"' || c == '\'');
        let normalized = normalized.strip_prefix("typing.").unwrap_or(normalized);
        let Some(i) = normalized.find('[') else {
            break;
        };
        let closes_at_end = delimiter(&normalized[i + 1..], ']')
            .is_some_and(|close| i + 1 + close == normalized.len() - 1);
        if !closes_at_end || normalized[..i].trim() != "Annotated" {
            break;
        }
        let args = split_top(&normalized[i + 1..normalized.len() - 1], ',');
        let Some(inner) = args.first() else {
            break;
        };
        hint.clone_from(inner);
    }
    let hint = hint.trim().trim_matches(|c| c == '"' || c == '\'');
    let top = split_top(hint, '|');
    if top.len() > 1 {
        return top
            .iter()
            .map(|p| map_type(p, assume_typing_names))
            .collect::<Vec<_>>()
            .join(" | ");
    }
    let (head, args) = match hint.find('[') {
        Some(i) if hint.ends_with(']') => {
            (&hint[..i], split_top(&hint[i + 1..hint.len() - 1], ','))
        }
        _ => (hint, Vec::new()),
    };
    let raw_head = head.trim();
    let typing_qualified = raw_head.strip_prefix("typing.");
    let abc_qualified = raw_head.strip_prefix("collections.abc.").filter(|name| {
        matches!(
            *name,
            "Sequence"
                | "MutableSequence"
                | "Iterable"
                | "Collection"
                | "Mapping"
                | "MutableMapping"
                | "Callable"
        )
    });
    let head = typing_qualified.or(abc_qualified).unwrap_or(raw_head);
    let arg = |i: usize| {
        args.get(i).map_or_else(
            || "unknown".to_string(),
            |a| map_type(a, assume_typing_names),
        )
    };
    match head {
        "str" => "string".into(),
        "Text"
            if typing_qualified.is_some() || (abc_qualified.is_none() && assume_typing_names) =>
        {
            "string".into()
        }
        "int" => "int".into(),
        "float" => "number".into(),
        "bool" => "boolean".into(),
        "bytes" | "bytearray" | "memoryview" => "pybytes".into(),
        // A path object, not a string: code calls `.stem` and `.is_dir()` on it. The classes
        // that name a flavour (`PureWindowsPath`, `PosixPath`, ...) stay named classes: a value
        // rebuilt as `pathlib.Path` would follow this platform's rules, not theirs.
        "Path" | "PurePath" | "PathLike" | "pathlib.Path" | "pathlib.PurePath" | "os.PathLike" => {
            "pypath".into()
        }
        "None" | "NoneType" => "undefined".into(),
        "list" | "List" | "Sequence" | "Iterable" | "MutableSequence" | "Collection" => {
            format!("{}[]", wrap(&arg(0)))
        }
        "Optional" => format!("{} | undefined", arg(0)),
        "Union" => args
            .iter()
            .map(|a| map_type(a, assume_typing_names))
            .collect::<Vec<_>>()
            .join(" | "),
        "dict" | "Dict" | "Mapping" | "MutableMapping" if arg(0) == "string" => {
            format!("Record<string, {}>", arg(1))
        }
        // `Annotated[T, metadata...]` is `T`; the metadata is for tools that read it.
        "Annotated" => arg(0),
        "Literal" => {
            // String values may hold `,`, `[` or `|`, so they are split as Python strings (#2617).
            let values = match hint.find('[') {
                Some(i) if hint.ends_with(']') => literal_values(&hint[i + 1..hint.len() - 1]),
                _ => Vec::new(),
            };
            let mut kinds: Vec<String> = Vec::new();
            for a in &values {
                let a = a.trim();
                let digits = a.strip_prefix('-').unwrap_or(a);
                let kind = if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    "int".to_string()
                } else if a == "True" || a == "False" {
                    "boolean".to_string()
                } else if a == "None" {
                    "undefined".to_string()
                } else {
                    a.replace('"', "'")
                };
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            kinds.join(" | ")
        }
        "Callable" => "(...args: unknown[]) => unknown".into(),
        "Any" | "object" => "unknown".into(),
        // Tuples, sets, other dicts and named classes cross as JSON.
        other => other.to_string(),
    }
}

fn wrap(ts: &str) -> String {
    if ts.contains('|') || ts.contains("=>") {
        format!("({ts})")
    } else {
        ts.to_string()
    }
}

/// The values of a `Literal[...]`, split on `,` outside brackets and outside Python strings
/// (`'...'`, `"..."`, `'''...'''`, `"""..."""`, with backslash escapes), so a comma, bracket or `|`
/// in a string value stays part of it. Other hints keep using `split_top`.
/// Escaped-quoted values (`\'...\'`, from forward references) stay whole, and line comments are skipped.
fn literal_values(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    let last_line_break = text.rfind(['\n', '\r']);
    let mut chars = text.char_indices();
    while let Some((offset, c)) = chars.next() {
        current.push(c);
        match c {
            '\\' => {
                if let Some((_, escaped)) = chars.next() {
                    current.push(escaped);
                    if matches!(escaped, '\'' | '"') {
                        let mut scan = chars.clone();
                        let mut scanned = String::new();
                        let mut slash_pairs = 0;
                        let mut closed = false;
                        while let Some((_, s)) = scan.next() {
                            scanned.push(s);
                            if s != '\\' {
                                slash_pairs = 0;
                                continue;
                            }
                            if let Some((_, escaped_in_string)) = scan.next() {
                                scanned.push(escaped_in_string);
                                if escaped_in_string == escaped && slash_pairs % 2 == 0 {
                                    closed = true;
                                    break;
                                }
                                if escaped_in_string == '\\' {
                                    slash_pairs += 1;
                                } else {
                                    slash_pairs = 0;
                                }
                            }
                        }
                        if closed {
                            chars = scan;
                            current.push_str(&scanned);
                        }
                    }
                }
            }
            '#' if last_line_break.is_some_and(|last| offset < last) => {
                current.pop();
                if let Some((_, end)) = chars.find(|(_, c)| matches!(c, '\n' | '\r')) {
                    current.push(end);
                }
            }
            '\'' | '"' => {
                let triple = chars.clone().take(2).map(|(_, c)| c).eq([c, c]);
                if triple {
                    current.extend(chars.by_ref().take(2).map(|(_, c)| c));
                }
                let mut run = 0;
                while let Some((_, s)) = chars.next() {
                    current.push(s);
                    if s == '\\' {
                        if let Some((_, escaped)) = chars.next() {
                            current.push(escaped);
                        }
                        run = 0;
                    } else if s == c {
                        run += 1;
                        if !triple || run == 3 {
                            break;
                        }
                    } else {
                        run = 0;
                    }
                }
            }
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                current.pop();
                out.push(current.trim().to_string());
                current.clear();
            }
            _ => {}
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

fn split_top(text: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    let mut skip_to = 0;
    for (at, c) in text.char_indices() {
        if at < skip_to {
            continue;
        }
        // The strings of a `Literal[...]` may hold brackets, so it is taken whole.
        if c == '['
            && current.trim_end().ends_with("Literal")
            && let Some(close) = delimiter(&text[at + 1..], ']')
        {
            skip_to = at + 1 + close + 1;
            current.push_str(&text[at..skip_to]);
            continue;
        }
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(c);
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn overload_signatures_are_not_exports() {
        let names = |source: &str| -> Vec<(String, u32)> {
            let (functions, _) = exports("a.py", source);
            functions.into_iter().map(|f| (f.name, f.line)).collect()
        };
        let stubs = |import: &str, decorator: &str| {
            format!(
                "{import}\n@{decorator}\ndef f(x: int) -> int: ...\n@{decorator}\ndef f(x: str) -> str: ...\n\
                 def f(x):\n    return x\ndef g(a: int) -> int:\n    return a\n"
            )
        };
        for (import, decorator) in [
            ("from typing import overload", "overload"),
            ("from typing import overload as o", "o"),
            ("from typing_extensions import overload", "overload"),
            ("import typing", "typing.overload"),
            ("import typing as t", "t.overload"),
        ] {
            assert_eq!(
                names(&stubs(import, decorator)),
                [("f".to_string(), 6), ("g".to_string(), 8)],
                "{import}"
            );
        }
        // Another library's `overload` can register an implementation that runs.
        let other = stubs("from multimethod import overload", "overload");
        assert_eq!(names(&other).len(), 4);
        // Without an implementation, or defined again by hand, nothing is hidden.
        let alone = "from typing import overload\n@overload\ndef f(x: int) -> int: ...\n";
        assert_eq!(names(alone).len(), 1);
        assert_eq!(names("def f(): return 1\ndef f(): return 2\n").len(), 2);
    }

    #[test]
    fn main_guards_unwrap_operands_without_changing_literals() {
        for condition in [
            "__name__ == (\"__main__\")",
            "('__main__') == __name__",
            "__name__ == '__main__'",
            "\"__main__\" == __name__",
            "((__name__) == ((\"__main__\")))",
        ] {
            let source = format!("def main() -> int:\n    return 0\nif {condition}:\n    main()\n");
            let (functions, _) = exports("app.py", &source);
            assert!(
                functions[0]
                    .blocker
                    .as_deref()
                    .unwrap()
                    .contains("command-line entry point"),
                "{condition}"
            );
        }
        for condition in [
            "__name__ == '( __main__ )'",
            "__name__ == '(__main__)'",
            "__name__ != ('__main__')",
            "__name__ == ('__main__') == other",
            "\"__name__ == ('__main__')\"",
        ] {
            let source = format!("def main() -> int:\n    return 0\nif {condition}:\n    main()\n");
            let (functions, _) = exports("app.py", &source);
            assert_eq!(functions[0].blocker, None, "{condition}");
        }
    }

    #[test]
    fn adjacent_all_literals_form_one_name() {
        let (f, _) = exports(
            "api.py",
            "__all__=['keep' '_me']\ndef keep_me(): pass\ndef extra(): pass\n",
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].name, "keep_me");
    }

    use super::*;

    #[test]
    fn a_bytes_default_types_the_parameter_as_bytes() {
        let (fns, _) = exports(
            "text.py",
            "def a(data=b\"a,b\"): return len(data)\n\
             def b(data=B'x'): return len(data)\n\
             def c(data=rb'x\\d'): return len(data)\n\
             def d(data: bytes = b\"a\"): return len(data)\n\
             def e(data=\"text\"): return len(data)\n\
             def f(data=r\"\\d\"): return len(data)\n",
        );
        let types: Vec<&str> = fns.iter().map(|f| f.params[0].ts_type.as_str()).collect();
        assert_eq!(
            types,
            [
                "pybytes", "pybytes", "pybytes", "pybytes", "string", "string"
            ]
        );
        // An unannotated parameter with a default is optional, so the port takes an `Option` and
        // an explicit `None` from Python is accepted, as it is for every other default.
        assert_eq!(
            crate::bridge::param_type(&fns[0].params[0]).rust(),
            "Option<Vec<u8>>"
        );
    }

    #[test]
    fn dynamic_setuptools_files() {
        let root = crate::app::temp_dir("setuptools").unwrap();
        std::fs::write(root.join("deps.txt"), "Flask==3.1.3\n").unwrap();
        for value in ["'deps.txt'", "['deps.txt', 'deps.txt']"] {
            std::fs::write(root.join("pyproject.toml"),format!("[project]\ndynamic=['dependencies']\n[tool.setuptools.dynamic]\ndependencies={{file={value}}}")).unwrap();
            assert_eq!(read_package(&root, "").deps, ["flask"]);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn same_file_aliases_substitute_and_name_refusals() {
        let src = r#"from typing import Callable, Optional, TypeAlias as TA, TypeVar
from pathlib import Path
from collections.abc import Sequence
from .models import Model
T = TypeVar("T")
Row: TA = list[int]
Rows: TA = list[Row]
P: TA = Path
Seq: TA = Sequence[int]
M: TA = Model
Pair: TA = "tuple[T, T]"
A: TA = B
B: TA = A
Bad: TA = Callable[[int], int]
type Mapping = dict[str, Row]
type PepPair[T] = tuple[T, T]
def ok(a: Rows, b: Mapping, c: Row | None, d: Optional[Row], p: P, s: Seq, m: M) -> Row: pass
def generic(x: Pair, y: PepPair) -> int: pass
def cycle(x: A) -> int: pass
def bad(x: Bad) -> int: pass
"#;
        let (fns, _) = exports("aliases.py", src);
        let find = |name| fns.iter().find(|f| f.name == name).unwrap();
        let ok: Vec<&str> = find("ok")
            .params
            .iter()
            .map(|p| p.ts_type.as_str())
            .collect();
        assert_eq!(
            ok,
            [
                "int[][]",
                "Record<string, int[]>",
                "int[] | undefined",
                "int[] | undefined",
                "pypath",
                "int[]",
                "Model"
            ]
        );
        assert_eq!(find("ok").returns, "int[]");
        assert!(find("generic").blocker.as_deref().unwrap().contains("Pair"));
        assert!(find("cycle").blocker.as_deref().unwrap().contains("A"));
        assert!(find("bad").blocker.as_deref().unwrap().contains("Bad"));
    }

    #[test]
    fn aliases_fall_back_on_module_or_class_binding() {
        let src = r#"from typing import TypeAlias
Rel: TypeAlias = list[int]
Wal: TypeAlias = list[int]
Match: TypeAlias = list[int]
Tupled: TypeAlias = list[int]
Assigned: TypeAlias = list[int]
Imported: TypeAlias = list[int]
Defined: TypeAlias = list[int]
Classed: TypeAlias = list[int]
Looped: TypeAlias = list[int]
WithName: TypeAlias = list[int]
ExceptName: TypeAlias = list[int]
Deleted: TypeAlias = list[int]
global Global
Global: TypeAlias = list[int]
Nested: TypeAlias = list[int]
Row: TypeAlias = list[int]
Keep: TypeAlias = list[int]
from .m import Rel
(Wal := int)
match value:
    case {"x": Match}: pass
Tupled, other = int, 1
Assigned = int
from .m import Imported
def Defined(): pass
class Classed: pass
for Looped in []: pass
with manager() as WithName: pass
try: pass
except Error as ExceptName: pass
del Deleted
if flag: Nested = int
def plain(a: Rel, b: Wal, c: Match, d: Tupled, e: Assigned, f: Imported,
          g: Defined, h: Classed, i: Looped, j: WithName, k: ExceptName,
          l: Deleted, m: Global, n: Nested, o: Row.member, p: typing.List[int]) -> Keep: pass
class C:
    Row = int
    def method(self, a: Row, b: Keep) -> Keep: pass
def local(x: Local) -> Local:
    Local: TypeAlias = list[int]
    return x
"#;
        assert!(!parse(src).unwrap().root_node().has_error());
        let (fns, classes) = exports("shadow.py", src);
        let plain = fns.iter().find(|f| f.name == "plain").unwrap();
        let types: Vec<&str> = plain.params.iter().map(|p| p.ts_type.as_str()).collect();
        assert!(
            types[..14].iter().all(|ty| !ty.ends_with("[]")),
            "{types:?}"
        );
        assert_eq!(types[14..], ["Row.member", "int[]"]);
        assert_eq!(plain.returns, "int[]");
        let class = classes.iter().find(|c| c.name == "C").unwrap();
        assert_eq!(class.methods[0].params[0].ts_type, "Row");
        assert_eq!(class.methods[0].params[1].ts_type, "int[]");
        assert_eq!(
            fns.iter().find(|f| f.name == "local").unwrap().returns,
            "Local"
        );

        let (star, _) = exports(
            "star.py",
            "from typing import TypeAlias\nA: TypeAlias = list[int]\nif flag:\n    from x import *\ndef f(x: A) -> A: pass\n",
        );
        assert_eq!(star[0].params[0].ts_type, "A");
    }

    #[test]
    fn aliases_inside_module_level_blocks_are_read() {
        let src = r#"from typing import TypeAlias
TYPE_CHECKING = False
if TYPE_CHECKING:
    Guarded: TypeAlias = list[int]
    type Stated = list[int]
try:
    Tried: TypeAlias = list[int]
except ImportError:
    pass
if flag:
    Both: TypeAlias = list[int]
else:
    Both: TypeAlias = list[str]
Shared = dict
def f(a: Guarded, b: Stated, c: Tried, d: Both) -> Guarded: pass
class C:
    def m(self, a: Guarded) -> Guarded: pass
def inner() -> None:
    Shared: TypeAlias = list[int]
def g(a: Shared) -> None: pass
"#;
        let (fns, classes) = exports("guarded.py", src);
        let types: Vec<&str> = fns[0].params.iter().map(|p| p.ts_type.as_str()).collect();
        assert_eq!(types, ["int[]", "int[]", "int[]", "Both"]);
        assert_eq!(fns[0].returns, "int[]");
        assert_eq!(classes[0].methods[0].params[0].ts_type, "int[]");
        // An alias inside a function is not the module's, even when the module binds the name once.
        let g = fns.iter().find(|f| f.name == "g").unwrap();
        assert_eq!(g.params[0].ts_type, "Shared");
    }

    #[test]
    fn aliases_skip_values_metadata_and_preserve_unicode() {
        let src = r#"from typing import Annotated, Callable, Literal, TypeAlias
Row: TypeAlias = list[int]
Meta: TypeAlias = Callable[[int], int]
def values(x: Literal["Row", "café"]) -> Literal["Row"]: pass
def annotated(x: Annotated[Row, Meta]) -> Row: pass
"#;
        let (fns, _) = exports("values.py", src);
        assert_eq!(fns[0].params[0].ts_type, "'Row' | 'café'");
        assert_eq!(fns[1].params[0].ts_type, "int[]");
        assert_eq!(fns[1].blocker, None);
        for hint in ["Literal[\"café\"]", "éclair", r#"Literal["\\é"]"#] {
            assert_eq!(mapped_hint(hint, &[], &[], "x.py").0, to_ts_type(hint));
        }
    }

    #[test]
    fn dataclass_alias_errors_use_base_mapping() {
        let src = r#"from dataclasses import dataclass
from typing import TypeAlias
A: TypeAlias = B
B: TypeAlias = A
@dataclass
class Payload:
    value: A
"#;
        assert!(dataclass_types(src)[0].text.contains("value: A"));
    }

    #[test]
    fn dataclass_callable_alias_matches_the_inline_field_type() {
        let inline = r#"from dataclasses import dataclass
from typing import Callable
@dataclass
class Payload:
    callback: Callable[[int], int]
"#;
        let alias = r#"from dataclasses import dataclass
from typing import Callable, TypeAlias
Callback: TypeAlias = Callable[[int], int]
@dataclass
class Payload:
    callback: Callback
"#;
        assert_eq!(
            dataclass_types(alias)[0].text,
            dataclass_types(inline)[0].text
        );
    }

    #[test]
    fn typing_extensions_aliases_substitute() {
        let src = r#"from typing_extensions import TypeAlias
Rows: TypeAlias = list[int]
def count(rows: Rows) -> Rows: pass
"#;
        let (fns, _) = exports("extensions.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
        assert_eq!(fns[0].returns, "int[]");
    }

    #[test]
    fn paramspec_and_typevartuple_aliases_are_refused_as_generic() {
        let src = r#"from typing import ParamSpec, TypeAlias, TypeVarTuple
P = ParamSpec("P")
Ts = TypeVarTuple("Ts")
Callback: TypeAlias = Callable[P, int]
Packed: TypeAlias = tuple[*Ts]
def callback(value: Callback) -> int: pass
def packed(value: Packed) -> int: pass
"#;
        let (fns, _) = exports("generic.py", src);
        for name in ["callback", "packed"] {
            assert!(
                fns.iter()
                    .find(|f| f.name == name)
                    .unwrap()
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("generic")),
                "{name} should be refused as generic"
            );
        }
    }

    #[test]
    fn aliases_substitute_in_dataclass_fields_and_constructors() {
        let src = r#"from dataclasses import dataclass
from typing import TypeAlias
Rows: TypeAlias = list[int]
@dataclass
class Payload:
    rows: Rows
class Reader:
    def __init__(self, rows: Rows):
        self._rows = rows
"#;
        assert_eq!(
            dataclass_types(src)[0].text,
            r#"{ $object: "Payload"; attrs: { rows: int[] } }"#
        );
        let (_, classes) = exports("models.py", src);
        let reader = classes.iter().find(|class| class.name == "Reader").unwrap();
        assert_eq!(reader.constructor[0].ts_type, "int[]");
    }

    #[test]
    fn deeply_nested_annotated_hint_with_alias_does_not_overflow() {
        let nested = format!(
            "{}Rows{}",
            "Annotated[".repeat(3_000),
            ", tag]".repeat(3_000)
        );
        let src = format!(
            "from typing import Annotated, TypeAlias\nRows: TypeAlias = list[int]\ndef read(rows: {nested}) -> int: pass\n"
        );
        let (fns, _) = exports("deep.py", &src);
        assert_eq!(fns.len(), 1);
    }

    #[test]
    fn imported_typevar_alias_matches_the_same_inline_hint() {
        // Imported type variables cannot be identified without loading the imported module.
        // Such aliases currently map exactly as the equivalent inline hint rather than being
        // refused as generic.
        let src = r#"from typing import TypeAlias
from .types import T
Pair: TypeAlias = tuple[T, T]
def compare(alias: Pair, inline: tuple[T, T]) -> int: pass
"#;
        let (fns, _) = exports("imported.py", src);
        assert_eq!(fns[0].params[0].ts_type, fns[0].params[1].ts_type);
        assert_eq!(fns[0].blocker, None);
    }

    #[test]
    fn renamed_import_does_not_rebind_the_original_name() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
from other import Row as OtherRow
import Row as ImportedRow
def total(row: Row) -> int: pass
"#;
        let (fns, _) = exports("renamed.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
    }

    #[test]
    fn parenthesized_alias_target_maps_like_the_inner_type() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = ((list[int]))
def total(row: Row) -> int: pass
"#;
        let (fns, _) = exports("parenthesized.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
    }

    #[test]
    fn quoted_alias_targets_unwrap_transparent_ast_nodes() {
        let src = r#"from typing import TypeAlias
Grouped: TypeAlias = ("(list[int])")
type Pep = "(list[int])"
def total(grouped: Grouped, pep: Pep) -> int: pass
"#;
        let (fns, _) = exports("quoted_targets.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
        assert_eq!(fns[0].params[1].ts_type, "int[]");
    }

    #[test]
    fn triple_quoted_alias_target_maps_like_one_string() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = """(list[int])"""
def total(row: Row) -> int: pass
"#;
        let (fns, _) = exports("triple_quoted_target.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
    }

    #[test]
    fn grouped_quoted_alias_target_ignores_comments() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = ("(list[int])" # keep the grouping readable
)
def total(row: Row) -> int: pass
"#;
        let (fns, _) = exports("commented_quoted_target.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
    }

    #[test]
    fn class_import_does_not_replace_the_module_type_alias_marker() {
        let src = r#"from typing import TypeAlias as TA
Row: TA = list[int]
class Reader:
    from typing import Any as TA
    def total(self, row: Row) -> int: pass
"#;
        let (_, classes) = exports("class_import.py", src);
        assert_eq!(classes[0].methods[0].params[0].ts_type, "int[]");
    }

    #[test]
    fn typevars_in_literal_values_and_annotated_metadata_do_not_make_aliases_generic() {
        let src = r#"from typing import Annotated, Literal, TypeAlias, TypeVar
T = TypeVar("T")
Label: TypeAlias = Literal["T"]
Count: TypeAlias = Annotated[int, "T"]
Pair: TypeAlias = list[T]
QuotedPair: TypeAlias = "list[T]"
def label(value: Label) -> int: pass
def count(value: Count) -> int: pass
def pair(value: Pair) -> int: pass
def quoted(value: QuotedPair) -> int: pass
"#;
        let (fns, _) = exports("generic_positions.py", src);
        let find = |name| fns.iter().find(|f| f.name == name).unwrap();
        assert_eq!(find("label").blocker, None);
        assert_eq!(find("label").params[0].ts_type, "'T'");
        assert_eq!(find("count").blocker, None);
        assert_eq!(find("count").params[0].ts_type, "int");
        assert!(find("pair").blocker.as_deref().unwrap().contains("generic"));
        assert!(
            find("quoted")
                .blocker
                .as_deref()
                .unwrap()
                .contains("generic")
        );
    }

    #[test]
    fn alias_targets_resolve_in_module_scope_despite_class_shadowing() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
Rows: TypeAlias = list[Row]
class Reader:
    Row = str
    def read(self, row: Row, rows: Rows) -> int: pass
"#;
        let (_, classes) = exports("class_chain.py", src);
        assert_eq!(classes[0].methods[0].params[0].ts_type, "Row");
        assert_eq!(classes[0].methods[0].params[1].ts_type, "int[][]");
    }

    #[test]
    fn alias_targets_resolve_in_module_scope_despite_pep_695_shadowing() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
Rows: TypeAlias = list[Row]
def read[Row](row: Row, rows: Rows) -> int: pass
"#;
        let (fns, _) = exports("function_chain.py", src);
        assert_eq!(fns[0].params[0].ts_type, "Row");
        assert_eq!(fns[0].params[1].ts_type, "int[][]");
    }

    #[test]
    fn class_bindings_ignore_literal_alias_values() {
        let src = r#"from typing import Literal, TypeAlias
Mode: TypeAlias = Literal["get", "set"]
Getter: TypeAlias = client.get
class Reader:
    def get(self, mode: Mode, getter: Getter) -> int: pass
"#;
        let (_, classes) = exports("literal_class.py", src);
        assert_eq!(classes[0].methods[0].params[0].ts_type, "'get' | 'set'");
        assert_eq!(classes[0].methods[0].params[1].ts_type, "client.get");
    }

    #[test]
    fn pep_695_type_parameters_shadow_module_aliases() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
Item: TypeAlias = set[int]
def first[Row](xs: list[Row]) -> Row: pass
class Reader[Row]:
    def first[Item](self, xs: list[Row], item: Item) -> Row: pass
"#;
        let (fns, classes) = exports("type_params.py", src);
        assert_eq!(fns[0].params[0].ts_type, "Row[]");
        assert_eq!(fns[0].returns, "Row");
        assert_eq!(classes[0].methods[0].params[0].ts_type, "Row[]");
        assert_eq!(classes[0].methods[0].params[1].ts_type, "Item");
        assert_eq!(classes[0].methods[0].returns, "Row");
    }

    #[test]
    fn bounded_pep_695_type_parameters_shadow_module_aliases() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
Rows: TypeAlias = list[Row]
def first[Row: str](row: Row, rows: Rows) -> Row: pass
"#;
        let (fns, _) = exports("bounded_type_params.py", src);
        assert_eq!(fns[0].params[0].ts_type, "Row");
        assert_eq!(fns[0].params[1].ts_type, "int[][]");
        assert_eq!(fns[0].returns, "Row");
    }

    #[test]
    fn declared_type_parameter_name_skips_comments_and_bounds() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
Rows: TypeAlias = list[Row]
def first[
    * # a comment is not the declared name
    Rows,
](rows: tuple[*Rows]) -> tuple[*Rows]: pass
"#;
        let tree = parse(src).unwrap();
        let function = named_children(tree.root_node())
            .into_iter()
            .find(|node| node.kind() == "function_definition")
            .unwrap();
        assert_eq!(
            type_parameter_names(function, src),
            BTreeSet::from(["Rows".into()])
        );
        let (fns, _) = exports("commented_type_params.py", src);
        assert_eq!(fns[0].params[0].ts_type, "tuple");
        assert_eq!(fns[0].returns, "tuple");
        assert_eq!(fns[0].blocker, None);
    }

    #[test]
    fn pep_695_class_type_parameters_shadow_aliases_in_constructors() {
        let src = r#"from typing import TypeAlias
Row: TypeAlias = list[int]
class Reader[Row]:
    def __init__(self, row: Row): pass
"#;
        let (_, classes) = exports("generic_constructor.py", src);
        assert_eq!(classes[0].constructor[0].ts_type, "Row");
    }

    #[test]
    fn pep_695_class_type_parameters_shadow_aliases_in_dataclass_fields() {
        let src = r#"from dataclasses import dataclass
from typing import TypeAlias
Row: TypeAlias = list[int]
@dataclass
class Reader[Row]:
    row: Row
"#;
        let types = dataclass_types(src);
        assert_eq!(
            types[0].text,
            r#"{ $object: "Reader"; attrs: { row: Row } }"#
        );
    }

    #[test]
    fn module_control_flow_imports_and_typevars_define_aliases() {
        let src = r#"try:
    from typing import TypeAlias
except ImportError:
    from typing_extensions import TypeAlias
if TYPE_CHECKING:
    from typing import TypeVar
    T = TypeVar("T")
Pair: TypeAlias = tuple[T, T]
def pair(value: Pair) -> int: pass
"#;
        let (fns, _) = exports("conditional_aliases.py", src);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("generic type alias `Pair`")),
            "{:?}",
            fns[0].blocker
        );
    }

    #[test]
    fn deeply_nested_hint_restores_literal_before_mapping() {
        let nested = format!(
            "{}Literal[10, 20]{}",
            "Annotated[".repeat(65),
            ", tag]".repeat(65)
        );
        let src = format!(
            "from typing import Annotated, Literal, TypeAlias\nRows: TypeAlias = list[int]\ndef choose(value: {nested}) -> int: pass\n"
        );
        let (fns, _) = exports("deep_literal.py", &src);
        assert_eq!(fns[0].params[0].ts_type, "int");
        assert_eq!(
            fns[0].params[0].native_type.as_deref(),
            Some("Literal[10, 20]")
        );
    }

    #[test]
    fn depth_limited_hint_with_alias_is_refused() {
        let nested = format!("{}Rows{}", "Annotated[".repeat(65), ", tag]".repeat(65));
        let src = format!(
            "from typing import Annotated, TypeAlias\nRows: TypeAlias = list[int]\ndef read(rows: {nested}) -> int: pass\n"
        );
        let (fns, _) = exports("deep_alias_hint.py", &src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `Rows`"), "{reason}");
        assert!(reason.contains("protection limit"), "{reason}");
    }

    #[test]
    fn depth_limited_hint_ignores_alias_names_in_values_and_metadata() {
        let literal = format!(
            "{}Literal['Rows']{}",
            "Annotated[".repeat(65),
            ", tag]".repeat(65)
        );
        let quoted_metadata = format!("{}int{}", "Annotated[".repeat(65), ", 'Rows']".repeat(65));
        let bare_metadata = format!("{}int{}", "Annotated[".repeat(65), ", Rows]".repeat(65));
        let src = format!(
            "from typing import Annotated, Literal, TypeAlias\nRows: TypeAlias = list[int]\ndef values(a: {literal}, b: {quoted_metadata}, c: {bare_metadata}) -> int: pass\n"
        );
        let (fns, _) = exports("deep_values.py", &src);
        assert_eq!(fns[0].blocker, None);
        assert_eq!(fns[0].params[0].ts_type, "'Rows'");
        assert_eq!(fns[0].params[1].ts_type, "int");
        assert_eq!(fns[0].params[2].ts_type, "int");
    }

    #[test]
    fn quoted_union_alias_is_not_unwrapped_as_one_string() {
        let src = r#"from typing import TypeAlias
Choice: TypeAlias = "A" | "B"
def choose(alias: Choice, inline: "A" | "B") -> int: pass
"#;
        let (fns, _) = exports("quoted_union.py", src);
        assert_eq!(fns[0].params[0].ts_type, fns[0].params[1].ts_type);
    }

    #[test]
    fn alias_expansion_limits_name_the_alias_at_the_use_site() {
        let mut depth = String::from("from typing import TypeAlias\nA0: TypeAlias = int\n");
        for i in 1..=65 {
            depth.push_str(&format!("A{i}: TypeAlias = A{}\n", i - 1));
        }
        depth.push_str("def deep(value: A65) -> int: pass\n");
        let (fns, _) = exports("depth_alias.py", &depth);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `A65`"), "{reason}");
        assert!(reason.contains("maximum depth"), "{reason}");

        let mut length = String::from("from typing import TypeAlias\nA0: TypeAlias = int\n");
        for i in 1..=14 {
            length.push_str(&format!(
                "A{i}: TypeAlias = tuple[A{}, A{}]\n",
                i - 1,
                i - 1
            ));
        }
        length.push_str("def long(value: A14) -> int: pass\n");
        let (fns, _) = exports("length_alias.py", &length);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `A14`"), "{reason}");
        assert!(reason.contains("maximum length"), "{reason}");
    }

    #[test]
    fn qualified_callable_alias_refuses_a_constructor() {
        let src = r#"import typing
Callback: typing.TypeAlias = typing.Callable[[int], int]
class Runner:
    def __init__(self, callback: Callback): pass
"#;
        let (_, classes) = exports("qualified.py", src);
        assert!(
            classes[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("type alias `Callback`")),
            "{:?}",
            classes[0].blocker
        );
    }

    #[test]
    fn qualified_callable_alias_reason_restores_target() {
        let src = r#"import typing
Callback: typing.TypeAlias = typing.Callable[[int], int]
def run(callback: Callback) -> int: pass
"#;
        let (fns, _) = exports("qualified_reason.py", src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("typing.Callable[[int], int]"), "{reason:?}");
        assert!(!reason.contains('\0'), "{reason:?}");
    }

    #[test]
    fn classvar_alias_is_excluded_from_dataclass_shape() {
        let src = r#"from dataclasses import dataclass
from typing import ClassVar, TypeAlias
Flags: TypeAlias = ClassVar[int]
Rows: TypeAlias = list[int]
@dataclass
class Payload:
    flags: Flags = 1
    rows: Rows
"#;
        assert_eq!(
            dataclass_types(src)[0].text,
            r#"{ $object: "Payload"; attrs: { rows: int[] } }"#
        );
    }

    #[test]
    fn postponed_classvar_alias_requires_prior_eager_assignment() {
        let src = r#"from __future__ import annotations
from dataclasses import dataclass
from typing import ClassVar, TypeAlias
Quoted: TypeAlias = "ClassVar[int]"
Eager: TypeAlias = ClassVar[int]
@dataclass
class Payload:
    quoted: Quoted
    late: Late
    eager: Eager = 1
    value: int = 2
Late: TypeAlias = ClassVar[int]
"#;
        assert_eq!(
            dataclass_types(src)[0].text,
            r#"{ $object: "Payload"; attrs: { quoted: ClassVar; late: ClassVar; value?: int } }"#
        );
    }

    #[test]
    fn direct_classvars_survive_alias_resolution_errors() {
        let src = r#"from dataclasses import dataclass
import typing
from typing import ClassVar, TypeAlias, TypeVar
T = TypeVar("T")
Loop: TypeAlias = list[Loop]
Generic: TypeAlias = list[T]
@dataclass
class Payload:
    loop: ClassVar[Loop]
    generic: typing.ClassVar[Generic]
    value: int
"#;
        assert_eq!(
            dataclass_types(src)[0].text,
            r#"{ $object: "Payload"; attrs: { value: int } }"#
        );
    }

    #[test]
    fn unused_deep_alias_does_not_change_literal_mapping() {
        let deep = format!("{}int{}", "Annotated[".repeat(65), ", tag]".repeat(65));
        let src = format!(
            "from typing import Annotated, Literal, TypeAlias\nDeep: TypeAlias = {deep}\ndef choose(value: typing.Literal[10, 20]) -> int: pass\ndef use_deep(value: Deep) -> int: pass\n"
        );
        let (fns, _) = exports("unused_deep.py", &src);
        assert_eq!(fns[0].params[0].ts_type, "int");
        assert_eq!(
            fns[0].params[0].native_type.as_deref(),
            Some("Literal[10, 20]")
        );
        assert_eq!(fns[1].params[0].ts_type, "int");
        assert_eq!(fns[1].blocker, None);
    }

    #[test]
    fn depth_limited_alias_still_detects_a_typevar() {
        let deep = format!("{}list[T]{}", "Annotated[".repeat(65), ", tag]".repeat(65));
        let src = format!(
            "from typing import Annotated, TypeAlias, TypeVar\nT = TypeVar('T')\nDeep: TypeAlias = {deep}\ndef accept(value: Deep) -> int: pass\n"
        );
        let (fns, _) = exports("deep_generic.py", &src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("generic type alias `Deep`"), "{reason}");
    }

    #[test]
    fn depth_limited_alias_target_uses_module_alias_scope() {
        let deep = format!("{}_Rows{}", "Annotated[".repeat(65), ", tag]".repeat(65));
        let src = format!(
            "from typing import Annotated, TypeAlias\n_Rows: TypeAlias = list[int]\nDeep: TypeAlias = {deep}\nclass Reader:\n    _Rows = str\n    def __init__(self, value: Deep): pass\n"
        );
        let (_, classes) = exports("deep_module_scope.py", &src);
        let reason = classes[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `_Rows`"), "{reason}");
        assert!(reason.contains("protection limit"), "{reason}");
    }

    #[test]
    fn restored_alias_target_respects_the_expansion_limit() {
        let metadata = "x".repeat(17 * 1024);
        let src = format!(
            "from typing import Annotated, TypeAlias\nLarge: TypeAlias = Annotated[int, '{metadata}']\ndef accept(value: Large) -> int: pass\n"
        );
        let (fns, _) = exports("large_restoration.py", &src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("maximum length"), "{reason}");
    }

    #[test]
    fn used_depth_limited_alias_is_refused() {
        let deep = format!(
            "{}Callable[[int], int]{}",
            "Annotated[".repeat(65),
            ", tag]".repeat(65)
        );
        let src = format!(
            "from typing import Annotated, Callable, TypeAlias\nDeep: TypeAlias = {deep}\ndef accept(value: Deep) -> int: pass\n"
        );
        let (fns, _) = exports("used_deep.py", &src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `Deep`"), "{reason}");
        assert!(reason.contains("Callable"), "{reason}");
    }

    #[test]
    fn depth_limited_alias_refuses_unresolved_type_positions() {
        let deep = format!("{}Rows{}", "Annotated[".repeat(65), ", tag]".repeat(65));
        let src = format!(
            "from typing import Annotated, TypeAlias\nRows: TypeAlias = list[int]\nDeep: TypeAlias = {deep}\ndef read(value: Deep) -> int: pass\n"
        );
        let (fns, _) = exports("deep_alias_target.py", &src);
        let reason = fns[0].blocker.as_deref().unwrap();
        assert!(reason.contains("type alias `Rows`"), "{reason}");
        assert!(reason.contains("protection limit"), "{reason}");
    }

    #[test]
    fn annotated_union_keeps_the_second_arm() {
        assert_eq!(
            to_ts_type("Annotated[int, 'tag'] | list[str]"),
            "int | string[]"
        );
    }

    #[test]
    fn dropped_receiver_alias_does_not_block_a_method() {
        let src = r#"type Receiver[T] = T
class Reader:
    def get(self: Receiver[int]) -> int: return 1
    def make(cls: Receiver[int]) -> int: return 1
"#;
        let (_, classes) = exports("receiver.py", src);
        assert_eq!(classes[0].blocker, None);
        assert_eq!(classes[0].methods.len(), 2);
        assert!(
            classes[0]
                .methods
                .iter()
                .all(|method| method.blocker.is_none())
        );
    }

    #[test]
    fn text_imports_do_not_replace_named_classes() {
        let src = r#"from dataclasses import dataclass
import typing
from typing import Text as StringHint
@dataclass
class Text:
    value: int
def read(x: Text, xs: list[Text]) -> Text: return x
def string(x: StringHint, xs: list[StringHint]) -> typing.Text | None: return x
"#;
        let (fns, _) = exports("text.py", src);
        let read = fns.iter().find(|f| f.name == "read").unwrap();
        assert_eq!(read.params[0].ts_type, "Text");
        assert_eq!(read.params[1].ts_type, "Text[]");
        assert_eq!(read.returns, "Text");
        let string = fns.iter().find(|f| f.name == "string").unwrap();
        assert_eq!(string.params[0].ts_type, "string");
        assert_eq!(string.params[1].ts_type, "string[]");
        assert_eq!(string.returns, "string | undefined");

        let (fns, _) = exports(
            "text.py",
            "from typing import Text, Optional\ndef slug(x: Optional[Text]) -> Text: return x or ''\n",
        );
        assert_eq!(fns[0].params[0].ts_type, "string | undefined");
        assert_eq!(fns[0].returns, "string");

        let (fns, _) = exports(
            "text.py",
            "from math import *\nfrom typing import Text\ndef slug(x: Text) -> Text: return x.lower()\n",
        );
        assert_eq!(fns[0].params[0].ts_type, "string");
        assert_eq!(fns[0].returns, "string");

        let (fns, _) = exports(
            "text.py",
            "from typing import Text\nfrom models import *\ndef read(x: Text) -> Text: return x\n",
        );
        assert_eq!(fns[0].params[0].ts_type, "Text");
        assert_eq!(fns[0].returns, "Text");

        let (fns, _) = exports(
            "text.py",
            "from models import *\ndef read(x: Text) -> Text: return x\nfrom typing import Text\n",
        );
        assert_eq!(fns[0].params[0].ts_type, "Text");
    }

    #[test]
    fn text_imports_after_a_wildcard_are_checked_per_name() {
        let src = r#"from models import *
from typing import Text as Early
def first(x: Early) -> Early: return x
from typing import Text as Later
def second(x: Later) -> Later: return x
"#;
        let (fns, _) = exports("text.py", src);
        assert_eq!(fns.len(), 2);
        for f in fns {
            assert_eq!(f.params[0].ts_type, "string", "{}", f.name);
            assert_eq!(f.returns, "string", "{}", f.name);
        }

        let src = r#"from models import *
from typing import Text as Early
prior: tuple[Early, Later]
from typing import Text as Later
def mixed(x: Early) -> Later: return x
"#;
        let (fns, _) = exports("text.py", src);
        assert_eq!(fns[0].params[0].ts_type, "string");
        assert_eq!(fns[0].returns, "Later");
    }

    #[test]
    fn maps_type_hints() {
        assert_eq!(to_ts_type("Text"), "string");
        assert_eq!(to_ts_type("typing.Text"), "string");
        assert_eq!(to_ts_type("Optional[Text]"), "string | undefined");
        assert_eq!(to_ts_type("list[str]"), "string[]");
        assert_eq!(to_ts_type("Optional[int]"), "int | undefined");
        assert_eq!(to_ts_type("str | None"), "string | undefined");
        assert_eq!(
            to_ts_type("dict[str, list[float]]"),
            "Record<string, number[]>"
        );
        assert_eq!(to_ts_type("Literal['a', \"b\"]"), "'a' | 'b'");
        assert!(to_ts_type("Callable[[int], str]").contains("=>"));
        assert_eq!(to_ts_type("tuple[int, int]"), "tuple");
    }

    #[test]
    fn maps_collections_abc_hints() {
        assert_eq!(
            to_ts_type("collections.abc.Sequence[collections.abc.Callable[[int], int]]"),
            "((...args: unknown[]) => unknown)[]"
        );
        assert_eq!(to_ts_type("collections.abc.Sequence[int]"), "int[]");
        assert_eq!(to_ts_type("collections.abc.Iterable[str]"), "string[]");
        assert_eq!(to_ts_type("collections.abc.MutableSequence[int]"), "int[]");
        assert_eq!(to_ts_type("collections.abc.Collection[str]"), "string[]");
        assert_eq!(
            to_ts_type("collections.abc.Mapping[str, float]"),
            "Record<string, number>"
        );
        assert_eq!(
            to_ts_type("collections.abc.MutableMapping[str, int]"),
            "Record<string, int>"
        );
        assert!(to_ts_type("collections.abc.Callable[[int], str]").contains("=>"));
        assert_eq!(to_ts_type("collections.abc.Text"), "collections.abc.Text");

        let src = r#"import collections.abc

def total(xs: collections.abc.Sequence[int], m: collections.abc.Mapping[str, int]) -> int:
    return sum(xs)
"#;
        let (fns, _) = exports("abc_mod.py", src);
        assert_eq!(fns[0].params[0].ts_type, "int[]");
        assert_eq!(fns[0].params[1].ts_type, "Record<string, int>");
    }

    #[test]
    fn literal_and_annotated_hints_map_to_the_type_of_their_values() {
        assert_eq!(to_ts_type("Literal[1, 2, 3]"), "int");
        assert_eq!(to_ts_type("Literal[-1, 0]"), "int");
        assert_eq!(to_ts_type("Literal[True]"), "boolean");
        assert_eq!(to_ts_type("Literal[True, False]"), "boolean");
        assert_eq!(to_ts_type("Literal['a', 'b']"), "'a' | 'b'");
        assert_eq!(to_ts_type("Literal[1, 'a', True]"), "int | 'a' | boolean");
        assert_eq!(to_ts_type("Literal[1, None]"), "int | undefined");
        assert_eq!(to_ts_type("Annotated[int, 'items per page']"), "int");
        assert_eq!(
            to_ts_type("typing.Annotated[int, \"items per page\"]"),
            "int"
        );
        assert_eq!(to_ts_type("Annotated[list[str], 'tags']"), "string[]");
        assert_eq!(to_ts_type("Annotated[Literal[1, 2], 'level']"), "int");
    }

    #[test]
    fn literal_strings_keep_nested_syntax_as_text() {
        assert_eq!(to_ts_type(r#"Literal["a,b", "c"]"#), "'a,b' | 'c'");
        assert_eq!(to_ts_type(r#"Literal["[", "]"]"#), "'[' | ']'");
        assert_eq!(to_ts_type(r#"Literal["a|b", "c"]"#), "'a|b' | 'c'");
        assert_eq!(to_ts_type(r#"Literal["a|b"] | None"#), "'a|b' | undefined");
        assert_eq!(to_ts_type(r#"Optional[Literal["]"]]"#), "']' | undefined");
        assert_eq!(to_ts_type("Literal['a,b', 1]"), "'a,b' | int");
        // An escaped quote, a triple-quoted value and a quote of the other kind stay in one value.
        assert_eq!(literal_values(r#""a\",b", 'c'"#), [r#""a\",b""#, "'c'"]);
        assert_eq!(
            literal_values(r#"'''a,'b''', "c""#),
            [r#"'''a,'b'''"#, r#""c""#]
        );
        assert_eq!(
            literal_values(r#""it's, ok", 'x"y'"#),
            [r#""it's, ok""#, r#"'x"y'"#]
        );
    }

    #[test]
    fn literal_forward_reference_escapes_match_main() {
        // Main preserves the outer annotation string's escapes in these values.
        assert_eq!(
            [
                to_ts_type(r#"'Literal[\'a\', \'b\']'"#),
                to_ts_type(r#"'Literal[\'a\', None]'"#),
            ],
            [r"\'a\' | \'b\'", r"\'a\' | undefined"]
        );
    }

    #[test]
    fn literal_forward_reference_escaped_value_keeps_comma() {
        assert_eq!(to_ts_type(r#"'Literal[\'a,b\']'"#), r"\'a,b\'");
    }

    #[test]
    fn literal_forward_reference_escaped_quote_after_odd_slash_pairs_stays_inside_value() {
        assert_eq!(
            to_ts_type(r#"'Literal[\'it\\\'s\', \'b\']'"#),
            r"\'it\\\'s\' | \'b\'"
        );
    }

    #[test]
    fn unclosed_literal_forward_reference_value_keeps_splitting_on_commas() {
        assert_eq!(literal_values(r"\'a,b, c"), [r"\'a", "b", "c"]);
    }

    #[test]
    fn literal_triple_quoted_forward_reference_keeps_hash_in_escaped_value() {
        assert_eq!(
            to_ts_type("'''Literal[\\'a#keep\\',\n \\'b\\']'''"),
            r"\'a#keep\' | \'b\'"
        );
    }

    #[test]
    fn literal_multiline_comments_are_ignored() {
        assert_eq!(
            [
                to_ts_type("Literal[\n    'a',  # x, y\n    'b'\n]"),
                to_ts_type("Literal[\n    'a',  # don't split, here\n    'b'\n]"),
            ],
            ["'a' | 'b'", "'a' | 'b'"]
        );
    }

    #[test]
    fn hints_outside_literal_values_split_as_before() {
        // Only `Literal` values are read as strings; these hints take the same path as before.
        assert_eq!(to_ts_type(r#""int" | None"#), "int | undefined");
        assert_eq!(to_ts_type("'int' | str"), "int | string");
        assert_eq!(
            to_ts_type(r#""Annotated[int, \"meta\"]" | None"#),
            "int | undefined"
        );
        assert_eq!(
            to_ts_type("Annotated[int, '''it's'''] | None"),
            "int | undefined"
        );
        assert_eq!(
            to_ts_type(r#"'Annotated[Literal[1], \"x"]' | None"#),
            "int | undefined"
        );
        assert_eq!(
            literal_ints(r#""Annotated[Literal[1], \"meta\"]" | None"#),
            Some(vec![1])
        );
        assert_eq!(literal_ints(r#""Literal[1]" | None"#), Some(vec![1]));
    }

    #[test]
    fn an_int_literal_parameter_keeps_its_values_for_record() {
        let src = "from typing import Annotated, Literal\n\n\n\
                   def level_fee(level: Literal[1, 2, 3]) -> int:\n    return level * 10\n\n\n\
                   def page(n: Annotated[Literal[10, 20], 'size'] = 10, s: str = '') -> int:\n    return n\n";
        let (fns, _) = exports("levels.py", src);
        let level = &fns[0].params[0];
        assert_eq!(level.ts_type, "int");
        assert_eq!(level.native_type.as_deref(), Some("Literal[1, 2, 3]"));
        let n = &fns[1].params[0];
        assert_eq!(n.native_type.as_deref(), Some("Literal[10, 20]"));
        assert_eq!(fns[1].params[1].native_type, None);
        assert_eq!(literal_ints("Literal[1, None]"), Some(vec![1]));
        assert_eq!(literal_ints("Literal[1, 'a']"), None);
        assert_eq!(literal_ints("Literal[True]"), None);
        assert_eq!(literal_ints("int"), None);
        assert_eq!(literal_ints("\"Literal[10, 20]\""), Some(vec![10, 20]));
        assert_eq!(
            literal_ints("Optional[Literal[10, 20]]"),
            Some(vec![10, 20])
        );
        assert_eq!(literal_ints("Literal[10, 20] | None"), Some(vec![10, 20]));
        assert_eq!(
            literal_ints("typing.Union[Literal[1], Literal[2], None]"),
            Some(vec![1, 2])
        );
        assert_eq!(literal_ints("Literal[1] | int"), None);
    }

    #[test]
    fn bare_python_archives_are_not_registry_packages() {
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-python-archive-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("requirements.txt");
        std::fs::write(
            &path,
            concat!(
                "local_demo-1.0-py3-none-any.whl\n",
                "local-demo-1.0.tar.gz # built locally\n",
                "local-tab-1.0.tar.gz\t# built locally\n",
                "local#hash-1.0.whl\n",
                "local.whl==1.0\n",
                "demo @ file:///tmp/demo.whl\n",
                "compact@file:///tmp/compact.whl\n",
                "fragment@https://example.com/fragment.whl#sha256=1234\n",
            ),
        )
        .unwrap();
        let mut deps = Vec::new();
        requirements_from(
            &dir.canonicalize().unwrap(),
            &path,
            &mut deps,
            &mut BTreeSet::new(),
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        assert_eq!(deps, ["local-whl", "demo", "compact", "fragment"]);
    }

    #[test]
    fn requirement_name_reads_the_package_of_a_requirements_line() {
        assert_eq!(requirement_name("requests").as_deref(), Some("requests"));
        assert_eq!(
            requirement_name("requests>=2.0").as_deref(),
            Some("requests")
        );
        assert_eq!(
            requirement_name("requests >= 2").as_deref(),
            Some("requests")
        );
        assert_eq!(
            requirement_name("uvicorn[standard]==0.30").as_deref(),
            Some("uvicorn")
        );
        assert_eq!(
            requirement_name("requests>=2.0; python_version>\"3\"").as_deref(),
            Some("requests")
        );
        assert_eq!(
            requirement_name("requests # pinned").as_deref(),
            Some("requests")
        );
        assert_eq!(requirement_name("git+https://example.com/repo.git"), None);
        assert_eq!(requirement_name("./local.whl"), None);
    }

    #[test]
    fn normalized_name_is_the_pep_503_form() {
        assert_eq!(normalized_name("Core_Lib.x"), "core-lib-x");
        assert_eq!(normalized_name("Requests"), "requests");
        assert_eq!(normalized_name("my_package"), "my-package");
        assert_eq!(normalized_name("my.package"), "my-package");
        assert_eq!(normalized_name("a__b..c"), "a-b-c");
    }

    #[test]
    fn unix_stdlib_is_not_external() {
        // `import fcntl` in a pure-Python package must not surface as an unknown
        // (npm) dependency: it is Unix stdlib with no PyPI counterpart to look up.
        for module in [
            "fcntl", "termios", "resource", "grp", "pwd", "posix", "syslog",
        ] {
            assert!(
                STDLIB.contains(&module),
                "{module} should resolve as stdlib"
            );
        }
    }

    #[test]
    fn standard_library_imports_resolve_without_dependencies() {
        let ws = Workspace {
            packages: vec![],
            files: vec![],
        };
        let index = HashMap::new();
        for module in [
            "faulthandler",
            "site",
            "bdb",
            "graphlib",
            "_thread",
            "_dummy_thread",
            "telnetlib",
            "cgi",
            "asynchat",
            "asyncore",
            "binhex",
            "distutils",
            "dummy_threading",
            "formatter",
            "imp",
            "macpath",
            "parser",
            "smtpd",
            "symbol",
        ] {
            assert!(
                matches!(resolve("main.py", module, &index, &ws), Resolution::Stdlib),
                "{module}"
            );
        }
        assert!(matches!(
            resolve("main.py", "requests", &index, &ws),
            Resolution::External(_)
        ));
        let local = HashMap::from([("site.py", 0)]);
        assert!(matches!(
            resolve("main.py", "site", &local, &ws),
            Resolution::File(0)
        ));
    }

    #[test]
    fn a_module_beside_the_script_or_on_its_own_sys_path_is_local() {
        let ws = Workspace {
            packages: vec![],
            files: vec![],
        };
        let index = HashMap::from([
            ("hooks/_kit.py", 0),
            ("hooks/stop_guard.py", 1),
            ("bin/gates.py", 2),
            ("a/util.py", 3),
            ("b/util.py", 4),
            ("tools/yaml.py", 5),
            ("hooks/sys.py", 6),
            ("hooks/json.py", 7),
            ("app/__init__.py", 8),
            ("app/redis.py", 9),
            ("app/core.py", 10),
            ("app/boltons.py", 11),
        ]);
        match resolve("app/core.py", "redis", &index, &ws) {
            Resolution::External(name) => assert_eq!(name, "redis"),
            _ => panic!("redis in a package: not external"),
        }
        match resolve("hooks/stop_guard.py", "boltons", &index, &ws) {
            Resolution::External(name) => assert_eq!(name, "boltons"),
            _ => panic!("boltons: not external"),
        }
        // A module compiled into the interpreter is found before `sys.path` is searched; any
        // other standard-library module is a file, and the script's sibling comes first.
        assert!(matches!(
            resolve("hooks/stop_guard.py", "sys", &index, &ws),
            Resolution::Stdlib
        ));
        assert!(matches!(
            resolve("hooks/stop_guard.py", "json", &index, &ws),
            Resolution::File(7)
        ));
        // `import _kit` from a script in the same folder: the script's folder is on `sys.path`.
        assert!(matches!(
            resolve("hooks/stop_guard.py", "_kit", &index, &ws),
            Resolution::File(0)
        ));
        // `import gates` after `sys.path.insert(0, ".../bin")`: the only `gates.py` there is.
        assert!(matches!(
            resolve("hooks/stop_guard.py", "gates", &index, &ws),
            Resolution::File(2)
        ));
        // The sibling wins over a module of the same name elsewhere.
        assert!(matches!(
            resolve("b/main.py", "util", &index, &ws),
            Resolution::File(4)
        ));
        // Two candidates and no sibling: local, but not one file.
        assert!(matches!(
            resolve("hooks/stop_guard.py", "util", &index, &ws),
            Resolution::Unresolved
        ));
        // A library the crate table knows is not hidden by a file of its name elsewhere.
        match resolve("hooks/stop_guard.py", "yaml", &index, &ws) {
            Resolution::External(name) => assert_eq!(name, "yaml"),
            _ => panic!("yaml: not external"),
        }
    }

    #[test]
    fn reads_python_manifests_with_utf8_bom() {
        let root = std::env::temp_dir().join(format!("ra-py-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("pyproject.toml"),
            "\u{feff}[project]\nname = \"demo-pkg\"\ndependencies = [\"httpx>=0.27\"]\n",
        )
        .unwrap();
        std::fs::write(root.join("requirements.txt"), "\u{feff}requests>=2.31\n").unwrap();
        std::fs::write(
            root.join("setup.cfg"),
            "\u{feff}[options]\ninstall_requires =\n    click>=8.0\n",
        )
        .unwrap();
        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ws.packages[0].name, "demo-pkg");
        assert!(ws.packages[0].deps.contains(&"httpx".to_string()));
        assert!(ws.packages[0].deps.contains(&"requests".to_string()));
        assert!(ws.packages[0].deps.contains(&"click".to_string()));
    }

    #[test]
    fn reads_poetry_package_name_when_project_table_is_absent() {
        let root = std::env::temp_dir().join(format!("ra-py-poetry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("pyproject.toml"),
            "[tool.poetry]\nname = \"Demo_Poetry.Pkg\"\n\n[tool.poetry.dependencies]\npython = \"^3.11\"\nhttpx = \"^0.27\"\n",
        )
        .unwrap();
        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ws.packages[0].name, "demo-poetry-pkg");
        assert!(ws.packages[0].deps.contains(&"httpx".to_string()));
    }

    /// The scans `has_folder` and `module_elsewhere` replaced, as they were.
    fn folder_by_scan(top: &str, index: &HashMap<&str, usize>) -> bool {
        index
            .keys()
            .any(|p| p.starts_with(&format!("{top}/")) || p.contains(&format!("/{top}/")))
    }

    fn module_by_scan(top: &str, index: &HashMap<&str, usize>) -> Option<Resolution> {
        if lookup(top).is_some() {
            return None;
        }
        let file = format!("{top}.py");
        let nested = format!("/{file}");
        let mut found = index
            .iter()
            .filter(|(path, _)| **path == file || path.ends_with(&nested))
            .filter(|(path, _)| {
                !path
                    .rsplit_once('/')
                    .is_some_and(|(dir, _)| in_package(dir, index))
            })
            .map(|(_, i)| *i);
        let first = found.next()?;
        Some(match found.next() {
            None => Resolution::File(first),
            Some(_) => Resolution::Unresolved,
        })
    }

    fn shown(r: &Option<Resolution>) -> String {
        match r {
            None => "none".into(),
            Some(Resolution::File(i)) => format!("file {i}"),
            Some(Resolution::External(n)) => format!("external {n}"),
            Some(Resolution::Stdlib) => "stdlib".into(),
            Some(Resolution::Unresolved) => "unresolved".into(),
        }
    }

    #[test]
    fn the_path_index_answers_like_the_scans_it_replaces() {
        let ws = Workspace {
            packages: vec![],
            files: vec![],
        };
        let index = HashMap::from([
            ("pkg/__init__.py", 0),
            ("pkg/core.py", 1),
            ("pkg/sub/leaf.py", 2),
            ("tools/helper.py", 3),
            ("scripts/helper.py", 4),
            ("scripts/solo.py", 5),
            ("top.py", 6),
            ("a/top/inner.py", 7),
            ("a/file_named_dir", 8),
            ("notes.txt", 9),
            ("pkg/yaml.py", 10),
        ]);
        let paths = PathIndex::new(&index, &ws);
        for top in [
            "pkg",
            "sub",
            "tools",
            "scripts",
            "top",
            "a",
            "inner",
            "leaf",
            "core",
            "helper",
            "solo",
            "notes",
            "file_named_dir",
            "yaml",
            "nothing",
            "",
            "a/b",
            "pkg/sub",
        ] {
            assert_eq!(
                has_folder(top, &index, &paths),
                folder_by_scan(top, &index),
                "folder `{top}`"
            );
            assert_eq!(
                shown(&module_elsewhere(top, &index, &paths)),
                shown(&module_by_scan(top, &index)),
                "module `{top}`"
            );
        }
    }

    #[test]
    fn resolving_many_imports_scans_no_path_per_import() {
        let scanned = |files: usize| {
            let paths_owned: Vec<String> = (0..files)
                .map(|i| format!("src/pkg{}/mod{i}.py", i % 100))
                .collect();
            let index: HashMap<&str, usize> = paths_owned
                .iter()
                .enumerate()
                .map(|(i, p)| (p.as_str(), i))
                .collect();
            let ws = Workspace {
                packages: vec![],
                files: vec![],
            };
            let shared = PathIndex::new(&index, &ws);
            take_scanned_paths();
            assert!(!has_folder("src/nothing", &index, &shared));
            assert!(module_elsewhere("src/nothing", &index, &shared).is_none());
            assert_eq!(take_scanned_paths(), 2 * files, "a scan counts every path");
            for i in 0..files {
                let spec = format!("unknownlib{i}.thing");
                assert!(matches!(
                    resolve_with("src/pkg1/mod1.py", &spec, &index, &shared),
                    Resolution::External(_)
                ));
            }
            take_scanned_paths()
        };
        for files in [250, 1_000] {
            let n = scanned(files);
            assert!(
                n <= files,
                "{files} imports of unknown libraries scanned {n} paths of {files}"
            );
        }
    }

    #[test]
    fn a_dotted_import_the_table_knows_keeps_its_dotted_name() {
        let ws = Workspace {
            packages: vec![],
            files: vec![],
        };
        let index = HashMap::new();
        for spec in ["google.protobuf", "google.protobuf.json_format"] {
            match resolve("main.py", spec, &index, &ws) {
                Resolution::External(name) => assert_eq!(name, "google.protobuf", "{spec}"),
                _ => panic!("{spec}: not external"),
            }
        }
        match resolve("main.py", "yaml.loader", &index, &ws) {
            Resolution::External(name) => assert_eq!(name, "yaml"),
            _ => panic!("yaml.loader: not external"),
        }
    }

    #[test]
    fn parameters_before_a_slash_are_positional_only() {
        let source = "def f(a, b: int = 1, /, c=2, *, d=3): return a\n\ndef g(a, b=1): return a\n";
        let (functions, _) = exports("m.py", source);
        fn only(f: &ExportedFn) -> Vec<(&str, bool)> {
            f.params
                .iter()
                .map(|p| (p.name.as_str(), p.positional_only == Some(true)))
                .collect()
        }
        assert_eq!(
            only(&functions[0]),
            [("a", true), ("b", true), ("c", false), ("d", false)]
        );
        assert!(functions[0].params[3].keyword_only);
        assert_eq!(only(&functions[1]), [("a", false), ("b", false)]);
    }

    #[test]
    fn reads_exports() {
        let source = "__all__ = ['slug', 'Counter']\n\n\
            def slug(text: str, sep: str = '-', *, lower=True) -> str:\n    return text\n\n\
            def hidden(x): pass\n\n\
            @lru_cache\ndef cached(n: int) -> int:\n    return n\n\n\
            def gen(n: int):\n    yield n\n\n\
            class Counter:\n    def __init__(self, start: int = 0):\n        self._n = start\n    def add(self, k: int) -> int:\n        return k\n    def _p(self): pass\n\n\
            class Point:\n    def __init__(self, x):\n        self.x = x\n";
        let (functions, classes) = exports("m.py", source);
        assert_eq!(
            functions
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            ["slug"]
        );
        let slug = &functions[0];
        assert_eq!(slug.params[1].default.as_deref(), Some("'-'"));
        assert!(slug.params[2].keyword_only && slug.params[2].ts_type == "boolean");
        assert_eq!(slug.returns, "string");
        assert_eq!(classes.len(), 1);
        assert!(classes[0].blocker.is_none());
        assert_eq!(classes[0].methods.len(), 1);

        let (all, classes) = exports(
            "n.py",
            &source.replace("__all__ = ['slug', 'Counter']\n", ""),
        );
        let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["slug", "hidden", "cached", "gen"]);
        assert!(all[3].is_generator);
        assert!(
            classes[1]
                .blocker
                .as_deref()
                .unwrap()
                .contains("public attribute `x`")
        );
    }

    #[test]
    fn a_public_function_the_main_guard_tries_out_is_still_an_export() {
        let source = "__all__ = ['round_to', 'main', 'serve', 'parser']\n\n\
            def round_to(value: float, digits: int = 2) -> float:\n    return value\n\n\
            def main(argv=None):\n    return 0\n\n\
            def _given():\n    return _read()\n\n\
            def _read():\n    return float(sys.argv[1])\n\n\
            def serve(*args, **kwargs):\n    return 0\n\n\
            def parser(name: str) -> argparse.ArgumentParser:\n    return argparse.ArgumentParser(name)\n\n\
            if __name__ == '__main__':\n    print(round_to(2.675))\n    serve()\n    main()\n";
        let kept = |path: &str, source: &str| {
            exports(path, source)
                .0
                .into_iter()
                .filter(|f| f.blocker.is_some())
                .map(|f| f.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(kept("m.py", source), ["main", "serve", "parser"]);
        // A guard that passes the command line on, or exits with the answer, runs a program.
        for call in [
            "import sys\n    round_to(sys.argv[1])",
            "raise SystemExit(round_to(2.675))",
            "args = arguments().parse_args()\n    round_to(args.value)",
            "import os\n    os._exit(round_to(2.675))",
            "from sys import argv as args\n    round_to(args[1])",
            "round_to(_given())",
        ] {
            let program = source.replace("print(round_to(2.675))", call);
            assert_eq!(
                kept("m.py", &program),
                ["round_to", "main", "serve", "parser"],
                "{call}"
            );
        }
        // Without `__all__` nothing says the function is public API.
        let unlisted = &source[source.find("def round_to").unwrap()..];
        assert_eq!(
            kept("m.py", unlisted),
            ["round_to", "main", "serve", "parser"]
        );
        // A package's `__main__.py` is the program itself.
        assert_eq!(
            kept("pkg/__main__.py", source),
            ["round_to", "main", "serve", "parser"]
        );
    }

    #[test]
    fn a_function_returned_in_parentheses_is_blocked() {
        let (functions, _) = exports(
            "m.py",
            "def scale_parens(k):\n    return (lambda x: x * k)\n\ndef make_adder_parens(n):\n    def add(x):\n        return x + n\n    return ((add))\n",
        );
        for f in &functions {
            assert_eq!(
                f.blocker.as_deref(),
                Some("returns a function"),
                "{}",
                f.name
            );
        }
        assert_eq!(functions.len(), 2);
    }

    #[test]
    fn unannotated_return_of_a_function_is_blocked() {
        let source = "def make_adder(n: int):\n    def add(x):\n        return x + n\n    return add\n\n\
            def scale(k: float):\n    return lambda x: x * k\n\n\
            def sorted_key(xs):\n    return sorted(xs, key=lambda x: -x)\n\n\
            def return_one_with_inner_lambda():\n    def g():\n        return lambda x: x\n    return 1\n\n\
            def return_one_with_inner_return():\n    def g():\n        return g\n    return 1\n\n\
            def return_lambda_assigned(xs):\n    f = lambda x: x\n    return f\n";
        let (fns, _) = exports("m.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();

        for name in ["make_adder", "scale"] {
            let f = get(name);
            assert_eq!(
                f.blocker.as_deref(),
                Some("returns a function"),
                "{name}: {f:?}"
            );
            assert_eq!(f.returns, "unknown", "{name}: {f:?}");
        }

        for name in [
            "sorted_key",
            "return_one_with_inner_lambda",
            "return_one_with_inner_return",
            "return_lambda_assigned",
        ] {
            let f = get(name);
            assert!(f.blocker.is_none(), "{name}: {f:?}");
        }
    }

    #[test]
    fn nested_scope_defs_do_not_affect_outer_return() {
        let source = "def nested_inside_inner_def():\n    def g():\n        def h(): pass\n        return h\n    return h\n\ndef nested_inside_class():\n    class C:\n        def m(self): pass\n    return m\n";
        let (fns, _) = exports("m.py", source);
        for name in ["nested_inside_inner_def", "nested_inside_class"] {
            let f = fns.iter().find(|f| f.name == name).unwrap();
            assert!(f.blocker.is_none(), "{name}: {f:?}");
        }
    }

    #[test]
    fn inner_def_in_control_flow_block_is_collected() {
        let source = "def f(c):
    if c:
        def add(x):
            return x
    return add
";
        let (fns, _) = exports("m.py", source);
        let f = fns.iter().find(|f| f.name == "f").unwrap();
        assert_eq!(f.blocker.as_deref(), Some("returns a function"), "{f:?}");
    }

    #[test]
    fn reassigned_inner_def_is_not_blocked() {
        let source = "def reassigned():\n    def add(x):\n        return x\n    add = None\n    return add\n\ndef unchanged():\n    def add(x):\n        return x\n    add = add\n    return add\n";
        let (fns, _) = exports("m.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        assert!(
            get("reassigned").blocker.is_none(),
            "{:?}",
            get("reassigned")
        );
        assert_eq!(
            get("unchanged").blocker.as_deref(),
            Some("returns a function"),
            "{:?}",
            get("unchanged")
        );
    }

    #[test]
    fn parenthesized_and_commented_returns_are_classified() {
        let source = "def paren_def():\n    def add(x):\n        return x\n    return (add)\n\ndef paren_lambda():\n    return (lambda x: x)\n\ndef commented_def():\n    def add(x):\n        return x\n    return add  # inner\n\ndef commented_paren():\n    def add(x):\n        return x\n    return (add  # inner\n    )\n\ndef continued_def():\n    def add(x):\n        return x\n    return \\\n        add\n\ndef call_still_opaque(xs):\n    return (sorted(xs, key=lambda x: -x))\n\ndef tuple_not_unwrapped():\n    def add(x):\n        return x\n    return (add,)\n";
        let (fns, _) = exports("m.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        for name in [
            "paren_def",
            "paren_lambda",
            "commented_def",
            "commented_paren",
            "continued_def",
        ] {
            let f = get(name);
            assert_eq!(
                f.blocker.as_deref(),
                Some("returns a function"),
                "{name}: {f:?}"
            );
        }
        assert!(
            get("call_still_opaque").blocker.is_none(),
            "{:?}",
            get("call_still_opaque")
        );
        assert!(
            get("tuple_not_unwrapped").blocker.is_none(),
            "{:?}",
            get("tuple_not_unwrapped")
        );
    }

    #[test]
    fn reads_async_def_blocker() {
        let (functions, _) = exports(
            "m.py",
            "async def f(x: int) -> int:\n    return x\n\ndef g(x: int) -> int:\n    return x\n\nasync def gen() -> int:\n    yield 1\n\nasync def nested() -> int:\n    def inner():\n        yield 1\n    return 1\n",
        );
        assert_eq!(functions.len(), 4);
        assert_eq!(
            functions[0].blocker.as_deref(),
            Some("async: calling it returns a coroutine, not its result")
        );
        assert!(functions[0].is_async);
        assert!(functions[1].blocker.is_none());
        assert!(!functions[1].is_async);
        assert_eq!(
            functions[2].blocker.as_deref(),
            Some("async generator: calling it returns an async generator, not its result")
        );
        assert!(functions[2].is_async && functions[2].is_generator);
        assert_eq!(
            functions[3].blocker.as_deref(),
            Some("async: calling it returns a coroutine, not its result")
        );
        assert!(functions[3].is_async && !functions[3].is_generator);
    }

    #[test]
    fn reads_all_after_a_docstring_and_imports() {
        let source = "\"\"\"Text helpers.\"\"\"\n\
            from os import path\n\
            import re\n\n\
            __all__ = ['slug', '_kept']\n\n\
            def slug(text: str) -> str:\n    return text\n\n\
            def helper(x: int) -> int:\n    return x\n\n\
            def _kept(x: int) -> int:\n    return x\n";
        let (functions, _) = exports("m.py", source);
        let names: Vec<&str> = functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["slug", "_kept"]);
    }

    fn exported(source: &str) -> Vec<String> {
        let defs = "\ndef a(x: int) -> int:\n    return x\n\n\
            def b(x: int) -> int:\n    return x\n\n\
            def _c(x: int) -> int:\n    return x\n";
        exports("m.py", &format!("{source}{defs}"))
            .0
            .into_iter()
            .map(|f| f.name)
            .collect()
    }

    #[test]
    fn later_changes_to_all_are_followed() {
        assert_eq!(
            exported("__all__ = ['a']\n__all__ += ['_c']\n"),
            ["a", "_c"]
        );
        assert_eq!(exported("__all__ = ['a']\n__all__ = ['b']\n"), ["b"]);
    }

    #[test]
    fn annotated_prefixed_and_commented_all_is_read() {
        let source =
            "__all__: list[str]\n__all__: list[str] = [\n    r'a',  # first\n    \"_c\",\n]\n";
        assert_eq!(exported(source), ["a", "_c"]);
    }

    #[test]
    fn an_all_built_any_other_way_falls_back_to_public_names() {
        for source in [
            "import other\n__all__ = ['a'] + other.__all__\n",
            "__all__ = sorted(['a'])\n",
            "__all__ = ['a']\n__all__.extend(['_c'])\n",
            "__all__ = [f'{1}']\n",
            "import sys\n__all__ = ['a']\nif sys.platform == 'win32':\n    __all__ += ['_c']\n",
            "__all__ = ['\\x61']\n",
            "__all__ = [b'a']\n",
        ] {
            assert_eq!(exported(source), ["a", "b"], "{source}");
        }
    }

    #[test]
    fn another_module_all_and_reads_in_functions_keep_the_list() {
        let source = "import other\n__all__ = ['a']\nnames = other.__all__\n\n\
            def __dir__():\n    return __all__\n";
        assert_eq!(exported(source), ["a"]);
    }

    #[test]
    fn direct_writes_to_module_containers_block_the_bridge() {
        for (init, action) in [
            ("{}", "REGISTRY[key] = value"),
            ("dict()", "REGISTRY.update({key: value})"),
            ("{}", "REGISTRY.setdefault(key, value)"),
            ("{}", "del REGISTRY[key]"),
            ("{}", "REGISTRY[key] += value"),
            ("[]", "REGISTRY.append(value)"),
            ("set()", "REGISTRY.add(value)"),
        ] {
            let source = format!(
                "REGISTRY = {init}\ndef remember(key: str, value: str) -> str:\n    {action}\n    return value\n"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("REGISTRY")),
                "{action}: {fns:?}"
            );
            assert_eq!(
                scan(&source)
                    .risks
                    .get(&Risk::SharedState)
                    .map(Vec::as_slice),
                Some([3].as_slice()),
                "{action}"
            );
            let local = source.replace(
                &format!("    {action}"),
                &format!("    REGISTRY = {init}\n    {action}"),
            );
            assert_eq!(exports("scope.py", &local).0[0].blocker, None, "{action}");
            assert!(
                !scan(&local).risks.contains_key(&Risk::SharedState),
                "{action}"
            );
        }
    }

    #[test]
    fn module_containers_follow_repetition_and_matched_unpacking() {
        for (initializer, shared) in [
            ("CACHE = [0] * 2", true),
            ("CACHE = 2 * ([0] * 3)", true),
            ("CACHE = 2 * 3", false),
            ("CACHE, OTHER = [], 0", true),
            ("OTHER, (n, CACHE) = (0, (1, []))", true),
            ("[OTHER, CACHE] = [0, []]", true),
            ("OTHER, CACHE = [], 0", false),
            ("CACHE[0], OTHER = [], 0", false),
        ] {
            let source = format!(
                "{initializer}\ndef update(value: int) -> int:\n    CACHE[0] = value\n    return value\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{source}");
            assert_eq!(
                facts.risks.contains_key(&Risk::SharedState),
                shared,
                "{source}"
            );
            let (functions, _) = exports("scope.py", &source);
            assert_eq!(
                functions[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("CACHE")),
                shared,
                "{source}"
            );
        }
    }

    #[test]
    fn class_global_overrides_an_earlier_container_assignment() {
        for (declaration, shared) in [
            ("global _cache", true),
            ("pass", false),
            ("global other", false),
            ("def probe(self): global _cache", false),
        ] {
            let source = format!(
                "_cache = []\nclass Store:\n    {declaration}\n    _cache = []\n    _cache.append(1)\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{source}");
            assert_eq!(
                facts
                    .risks
                    .get(&Risk::SharedState)
                    .is_some_and(|lines| lines.contains(&5)),
                shared,
                "{source}"
            );
            let (_, classes) = exports("scope.py", &source);
            assert_eq!(
                classes[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("_cache")),
                shared,
                "{classes:?}"
            );
        }
    }

    #[test]
    fn global_augmented_assignments_block_class_exports() {
        for method in ["__init__", "extend"] {
            for (declaration, shared) in [("global CACHE", true), ("CACHE = []", false)] {
                let source = format!(
                    "CACHE = []\nclass Store:\n    def {method}(self, values: list[int]):\n        {declaration}\n        CACHE += values\n"
                );
                let facts = scan(&source);
                assert_eq!(facts.parse_errors, 0, "{source}");
                assert_eq!(
                    facts
                        .risks
                        .get(&Risk::SharedState)
                        .is_some_and(|lines| lines.contains(&5)),
                    shared,
                    "{source}"
                );
                let (_, classes) = exports("scope.py", &source);
                assert_eq!(
                    classes[0]
                        .blocker
                        .as_deref()
                        .is_some_and(|s| s.contains("CACHE")),
                    shared,
                    "{classes:?}"
                );
            }
        }
    }

    #[test]
    fn module_container_writes_follow_loop_and_expression_scopes() {
        for (action, shared) in [
            ("with nullcontext(rows) as CACHE[:]: pass", true),
            ("with nullcontext(rows) as CACHE: CACHE.append(1)", false),
            ("*CACHE[:], = rows", true),
            ("for *CACHE[:], in rows: pass", true),
            ("*CACHE, = rows", false),
            ("for CACHE[:] in rows: pass", true),
            ("for _, CACHE[0] in rows: pass", true),
            ("for CACHE in rows: CACHE.append(1)", false),
            ("[1 for CACHE[:] in rows]", true),
            ("[CACHE.append(1) for CACHE in rows]", false),
            ("{i: CACHE.append(1) for i, CACHE in rows}", false),
            ("{CACHE.pop() for CACHE in rows}", false),
            ("(CACHE.append(1) for row in rows for CACHE in row)", false),
            ("[CACHE.append(1) for CACHE in CACHE.pop()]", true),
            ("[item for CACHE in rows for item in CACHE.pop()]", false),
            ("[CACHE.append(1) for row in rows]", true),
            ("(lambda CACHE: CACHE.append(1))(rows)", false),
            ("(lambda row: CACHE.append(row))(rows)", true),
            ("(lambda CACHE=CACHE.pop(): CACHE.append(1))()", true),
        ] {
            let source = format!(
                "CACHE = []\ndef run(rows: list[list[int]]) -> int:\n    {action}\n    return 0\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{action}");
            assert_eq!(
                facts.risks.contains_key(&Risk::SharedState),
                shared,
                "{action}"
            );
            let (functions, _) = exports("scope.py", &source);
            assert_eq!(
                functions[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("CACHE")),
                shared,
                "{action}: {functions:?}"
            );
        }
    }

    #[test]
    fn class_branches_and_loops_must_execute_to_shadow_module_state() {
        for (statements, shared) in [
            (
                "match 0:\n        case 1: _cache = []\n    _cache.append(1)",
                true,
            ),
            (
                "match 0:\n        case 0:\n            _cache = []\n            _cache.append(1)",
                false,
            ),
            ("if False: _cache = []\n    _cache.append(1)", true),
            ("if flag: _cache = []\n    _cache.append(1)", true),
            ("if True: _cache = []\n    _cache.append(1)", false),
            (
                "if flag:\n        _cache = []\n        _cache.append(1)",
                false,
            ),
            (
                "_cache = []\n    if flag: _cache = []\n    _cache.append(1)",
                false,
            ),
            (
                "if flag: pass\n    else: _cache = []\n    _cache.append(1)",
                true,
            ),
            ("for _cache in []: pass\n    _cache.append(1)", true),
            ("for _cache in rows: pass\n    _cache.append(1)", true),
            ("for row in rows: _cache = []\n    _cache.append(1)", true),
            ("for _cache in rows: _cache.append(1)", false),
            ("for _cache in [[]]: pass\n    _cache.append(1)", false),
            (
                "for _cache in rows: pass\n    _cache = []\n    _cache.append(1)",
                false,
            ),
            (
                "_cache = []\n    for _cache in rows: pass\n    _cache.append(1)",
                false,
            ),
        ] {
            let source = format!("_cache = []\nclass Store:\n    {statements}\n");
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{source}");
            assert_eq!(
                facts.risks.contains_key(&Risk::SharedState),
                shared,
                "{source}"
            );
            let (_, classes) = exports("scope.py", &source);
            assert_eq!(
                classes[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("_cache")),
                shared,
                "{source}: {classes:?}"
            );
        }
    }

    #[test]
    fn class_assignment_reads_the_previous_container_binding() {
        for (earlier, shared) in [("", true), ("    _cache = {}\n", false)] {
            let source = format!(
                "_cache = {{}}\nclass Store:\n{earlier}    _cache = _cache.setdefault('key', {{}})\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0);
            assert_eq!(facts.risks.contains_key(&Risk::SharedState), shared);
            let (_, classes) = exports("scope.py", &source);
            assert_eq!(
                classes[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("_cache")),
                shared,
                "{classes:?}"
            );
        }
    }

    #[test]
    fn module_container_writes_block_the_whole_python_class() {
        for method in [
            "def put(self, value: str) -> str:\n        REGISTRY['last'] = value\n        return value",
            "def __init__(self, value: str):\n        REGISTRY.update(last=value)",
        ] {
            let source = format!("REGISTRY = {{}}\nclass Store:\n    {method}\n");
            let (_, classes) = exports("store.py", &source);
            assert!(
                crate::bridge::class_reason(&classes[0], &[], false)
                    .is_some_and(|reason| reason.contains("REGISTRY")),
                "{method}"
            );
            assert!(scan(&source).risks.contains_key(&Risk::SharedState));
        }
        let source = r#"_cache = {}
class Store:
    _cache = {}
    _cache["initial"] = "value"
    def put(self, value: str) -> str:
        _cache = {}
        _cache["last"] = value
        return _cache["last"]
"#;
        let (_, classes) = exports("store.py", source);
        assert_eq!(crate::bridge::class_reason(&classes[0], &[], false), None);
        assert!(!scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn conditional_imports_and_copies_keep_each_possible_reader() {
        for bindings in [
            "import datetime as lib\nif flag:\n    import time as lib",
            "import time as lib\nif flag:\n    import datetime as lib",
            "import datetime as lib\nimport time as clock\nif flag:\n    lib = clock",
        ] {
            for (reset, blocked) in [("", true), ("import datetime as lib\n", false)] {
                let source =
                    format!("{bindings}\n{reset}def now() -> str:\n    return str(lib.time())\n");
                assert_eq!(
                    scan(&source).risks.contains_key(&Risk::ClockAndRandom),
                    blocked,
                    "{source}"
                );
                let (functions, _) = exports("scope.py", &source);
                assert_eq!(
                    functions[0]
                        .blocker
                        .as_deref()
                        .is_some_and(|s| s.contains("time.time")),
                    blocked,
                    "{source}: {functions:?}"
                );
            }
        }
        let source =
            "import math as m\nif flag:\n    import sys as m\ndef read():\n    return m.argv\n";
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
        assert!(
            exports("scope.py", source).0[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("sys.argv"))
        );
    }

    #[test]
    fn unpacking_resolves_the_right_side_before_any_store() {
        for statement in [
            "o, p = object(), o",
            "o, (p, _) = 0, (o, 1)",
            "[o, p] = [None, o]",
        ] {
            let source = format!(
                "def read():\n    import os as o\n    {statement}\n    return p.getenv('KEY')\n"
            );
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{source}"
            );
            assert!(
                exports("scope.py", &source).0[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("os.getenv")),
                "{source}"
            );
        }
    }

    #[test]
    fn captured_values_are_checked_as_whole_call_snapshots() {
        let source = r#"def f(flag: bool) -> str:
    a = str
    from os import getenv as b
    def read():
        nonlocal a
        if flag:
            a = b
        return a("RA_TEST")
    read()
    from builtins import str as a
    read()
    a = str
    from builtins import str as b
    read()
    from builtins import str as a
    return read()
"#;
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
        assert!(
            exports("scope.py", source).0[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("os.getenv"))
        );

        // Each name separately has appeared in another snapshot. Even a
        // change in just their combination must reach the nested reader.
        let tree = parse(source).unwrap();
        let mut captures = Vec::new();
        visit_imported_uses(tree.root_node(), source, HashMap::new(), |node, name| {
            if node.kind() == "call" && text(node, source).starts_with("a(") {
                captures.push(name);
            }
        });
        assert_eq!(
            captures.iter().filter(|name| *name == "os.getenv").count(),
            2,
            "{captures:?}"
        );
    }

    #[test]
    fn conditional_member_chains_do_not_enumerate_all_subsequences() {
        let mut source = String::from("import os as lib\n");
        for i in 0..30 {
            source.push_str(&format!("if flag:\n    lib = lib.item{i}\n"));
        }
        let tree = parse(&source).unwrap();
        let aliases = module_bindings(tree.root_node(), &source);
        assert!(aliases["lib"].contains("os"));
        assert!(aliases["lib"].len() < 1_000);
    }

    #[test]
    fn import_resolution_respects_the_binding_at_each_call() {
        for (scope, risk) in [
            (
                "import time as datetime\n    if False:\n        import datetime\n    return datetime.time()",
                Risk::ClockAndRandom,
            ),
            (
                "import time as os\n    import os . path\n    return os.urandom(4)",
                Risk::ClockAndRandom,
            ),
            (
                "import time as t\n    t = t.time()\n    return t",
                Risk::ClockAndRandom,
            ),
            (
                "import os as o\n    return (o) . environ['HOME']",
                Risk::SharedState,
            ),
            (
                "import os as p\n    import re as r\n    if False:\n        p = r\n    return p.getenv('HOME')",
                Risk::SharedState,
            ),
            (
                "import os as o\n    read = o.getenv\n    return read('HOME')",
                Risk::SharedState,
            ),
        ] {
            let code = format!("def sample():\n    {scope}\n");
            let (fns, _) = exports("scope.py", &code);
            assert!(fns[0].blocker.is_some(), "{scope}: {fns:?}");
            assert!(scan(&code).risks.contains_key(&risk), "{scope}");
        }
        let code = "import os as o\np = o\nclass p:\n    pass\ndef f(): return p.getenv('x')\n";
        assert_eq!(exports("scope.py", code).0[0].blocker, None);
        assert!(!scan(code).risks.contains_key(&Risk::SharedState));
        let code = "def f():\n    import warnings as math\n    math.warn('old')\n    import math\n";
        assert_eq!(
            exports("scope.py", code).0[0].warnings,
            [super::super::effects::PYTHON_WARNS]
        );
        let after =
            "def f():\n    import warnings as math\n    import math\n    math.warn('old')\n";
        assert!(exports("scope.py", after).0[0].warnings.is_empty());
    }

    #[test]
    fn comprehensions_shadow_imports_only_inside_the_iteration_scope() {
        for expression in [
            "[platform.system() for platform in rows]",
            "{platform.system() for platform in rows if platform.system()}",
            "{k: platform.system() for k, platform in rows}",
            "list(platform.system() for platform in rows)",
            "[x for platform in rows for x in platform.system()]",
            "[[platform.system() for _ in rows] for platform in rows]",
            "[(lambda: platform.system())() for platform in rows]",
        ] {
            let source = format!("import platform\ndef read(rows):\n    return {expression}\n");
            assert!(
                !scan(&source).risks.contains_key(&Risk::SharedState),
                "{source}"
            );
            assert!(
                !exports("scope.py", &source).0[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("platform.system")),
                "{source}"
            );
        }
        for expression in [
            "[platform for platform in platform.system()]",
            "[x for x in rows if platform.system()]",
            "[x for _ in rows for x in platform.system()]",
            "([platform for platform in rows], platform.system())",
            "[[platform for platform in rows] for _ in rows if platform.system()]",
        ] {
            let source = format!("import platform\ndef read(rows):\n    return {expression}\n");
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{source}"
            );
            assert!(
                exports("scope.py", &source).0[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("platform.system")),
                "{source}"
            );
        }
    }

    #[test]
    fn project_objects_named_pathlib_are_not_environment_reads() {
        for code in [
            "import pathlib\ndef f(pathlib): return pathlib.Path.home()",
            "import pathlib\ndef f():\n    pathlib = Project()\n    return pathlib.Path.cwd()",
            "pathlib = Project()\ndef f(): return pathlib.Path.home()",
        ] {
            let (fns, _) = exports("scope.py", code);
            assert_eq!(fns[0].blocker, None, "{code}");
            assert!(!scan(code).risks.contains_key(&Risk::SharedState), "{code}");
        }
    }

    #[test]
    fn pathlib_home_and_cwd_through_the_module_stay_in_python() {
        let source = r#"import pathlib
import pathlib as pl

def home() -> str: return str(pathlib.Path.home())
def cwd() -> str: return str(pathlib.Path.cwd())
def aliased() -> str: return str(pl.Path.home())
def local() -> str:
    import pathlib
    return str(pathlib.Path.home())
def joined(name: str) -> str: return str(pathlib.Path(name).parent)
"#;
        let (fns, _) = exports("paths.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        for (name, call) in [
            ("home", "pathlib.Path.home"),
            ("cwd", "pathlib.Path.cwd"),
            ("aliased", "pathlib.Path.home"),
            ("local", "pathlib.Path.home"),
        ] {
            let why = blocker(name).unwrap_or_default();
            assert!(
                why.contains(call) && why.contains("reads the environment"),
                "{name}: {why}"
            );
        }
        assert_eq!(blocker("joined"), None);
    }

    #[test]
    fn machine_reads_need_the_import_at_the_call() {
        for (module, expression) in [
            ("platform", "platform.system()"),
            ("locale", "locale.getlocale()"),
            ("time", "time.tzname"),
            ("os", "os.get_terminal_size()"),
            ("os", "os.getloadavg()"),
            ("os", "os.times()"),
            ("shutil", "shutil.disk_usage('root')"),
            ("shutil", "shutil.which('git')"),
        ] {
            let real =
                format!("import {module}\ndef inspect() -> str:\n    return str({expression})\n");
            assert!(scan(&real).risks.contains_key(&Risk::SharedState), "{real}");
            assert!(
                exports("example.py", &real).0[0].blocker.is_some(),
                "{real}"
            );
            for local in [
                format!(
                    "import {module}\ndef inspect() -> str:\n    {module} = Project()\n    return str({expression})\n"
                ),
                format!(
                    "import project as {module}\ndef inspect() -> str:\n    return str({expression})\n"
                ),
                format!(
                    "import {module}\ndef inspect({module}: str) -> str:\n    return str({expression})\n"
                ),
            ] {
                assert!(
                    !scan(&local).risks.contains_key(&Risk::SharedState),
                    "{local}"
                );
                assert_eq!(exports("example.py", &local).0[0].blocker, None, "{local}");
            }
        }
    }

    #[test]
    fn defaults_use_imports_at_definition_time() {
        for (before, after, blocked) in [
            ("import platform", "import project as platform", true),
            ("import project as platform", "import platform", false),
            ("platform = Project()", "import platform", false),
        ] {
            let source = format!(
                r#"{before}
def label(value: str = platform.system()) -> str: return value
class Method:
    def label(self, value: str = platform.system()) -> str: return value
class Construct:
    def __init__(self, value: str = platform.system()):
        self._value = value
    def label(self) -> str: return self._value
{after}
"#
            );
            let (functions, classes) = exports("labels.py", &source);
            assert_eq!(classes.len(), 2);
            for reason in [
                functions[0].blocker.clone(),
                crate::bridge::class_reason(&classes[0], &[], false),
                crate::bridge::class_reason(&classes[1], &[], false),
            ] {
                if blocked {
                    assert!(
                        reason
                            .as_deref()
                            .is_some_and(|why| why.contains("platform.system")),
                        "{reason:?}: {source}"
                    );
                } else {
                    assert_eq!(reason, None, "{source}");
                }
            }
        }
    }

    #[test]
    fn definition_time_clocks_block_even_when_the_caller_supplies_arguments() {
        let source = r#"import time as t
def stamp(x: int, at: float = t.time()) -> float: return at
class Initializer:
    _stamp = t.time()
    def read(self) -> float: return self._stamp
class Method:
    def read(self, at: float = t.time()) -> float: return at
class Constructor:
    def __init__(self, at: float = t.time()):
        self._stamp = at
    def read(self) -> float: return self._stamp
t = Project()
"#;
        let (functions, classes) = exports("stamps.py", source);
        assert_eq!(classes.len(), 3);
        for reason in std::iter::once(functions[0].blocker.clone()).chain(
            classes
                .iter()
                .map(|c| crate::bridge::class_reason(c, &[], false)),
        ) {
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|r| r.contains("time.time") && !r.contains("takes nothing")),
                "{reason:?}"
            );
        }
        let own = source.replace("import time as t", "t = Project()");
        let (functions, classes) = exports("stamps.py", &own);
        assert_eq!(functions[0].blocker, None);
        assert!(
            classes
                .iter()
                .all(|c| crate::bridge::class_reason(c, &[], false).is_none())
        );
    }

    #[test]
    fn wildcard_datetime_imports_track_clock_classes_until_rebound() {
        for (class, call) in [
            ("datetime", "now"),
            ("datetime", "today"),
            ("date", "today"),
        ] {
            for (setup, blocked) in [
                ("from datetime import *\n".to_owned(), true),
                (
                    format!("from datetime import *\n{class} = Project()\n"),
                    false,
                ),
            ] {
                let source =
                    format!("{setup}def stamp() -> str: return {class}.{call}().isoformat()\n");
                assert_eq!(
                    scan(&source).risks.contains_key(&Risk::ClockAndRandom),
                    blocked,
                    "{source}"
                );
                let (functions, _) = exports("stamps.py", &source);
                let reason = functions[0].blocker.as_deref();
                assert_eq!(
                    reason.is_some_and(|r| r.contains("clock")),
                    blocked,
                    "{source}: {reason:?}"
                );
            }
        }
    }

    #[test]
    fn class_initializers_and_methods_see_different_module_bindings() {
        for (setup, later, initializer, blocked) in [
            ("", "import platform as pf", false, true),
            ("import platform as pf", "pf = Project()", false, false),
            ("import platform as pf", "pf = Project()", true, true),
            ("pf = Project()", "import platform as pf", true, false),
        ] {
            let body = if initializer {
                "_label = pf.system()\n    def label(self) -> str: return self._label"
            } else {
                "def label(self) -> str: return pf.system()"
            };
            let source = format!("{setup}\nclass Label:\n    {body}\n{later}\n");
            let (_, classes) = exports("label.py", &source);
            let reason = crate::bridge::class_reason(&classes[0], &[], false);
            assert_eq!(reason.is_some(), blocked, "{source}: {reason:?}");
            assert_eq!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                blocked,
                "{source}"
            );
        }
    }

    #[test]
    fn constructor_clock_checks_do_not_depend_on_the_spelling() {
        for (import, call, blocked) in [
            ("import time", "time.time()", true),
            ("import time as t", "t.time()", true),
            ("import project as time", "time.time()", false),
            (
                "class _Fixed:\n    def time(self): return 1\ntime = _Fixed()",
                "time.time()",
                false,
            ),
            ("", "print('hello')", false),
        ] {
            let source = format!(
                "{import}\nclass Stamp:\n    def __init__(self):\n        self._stamp = {call}\n    def value(self) -> float: return self._stamp\n"
            );
            let (_, classes) = exports("stamp.py", &source);
            let reason = crate::bridge::class_reason(&classes[0], &[], false);
            if blocked {
                assert!(
                    reason
                        .as_deref()
                        .is_some_and(|why| why.contains("time.time")),
                    "{reason:?}: {source}"
                );
            } else {
                assert_eq!(reason, None, "{source}");
            }
        }
    }

    #[test]
    fn constructors_and_methods_check_the_actual_import() {
        let direct = "import os\nclass Runtime:\n    def __init__(self):\n        self._host = os.getenv('HOST')\n    def host(self) -> str:\n        return self._host\n";
        let (_, classes) = exports("runtime.py", direct);
        assert!(
            classes[0]
                .blocker
                .as_deref()
                .is_some_and(|why| why.contains("os.getenv"))
        );
        for body in [
            "def home(self) -> str:\n        return str(P.home())",
            "def __init__(self):\n        self._home = P.home()\n    def home(self) -> str:\n        return str(self._home)",
        ] {
            for (origin, blocked) in [("pathlib", true), ("project", false)] {
                let source = format!("from {origin} import Path as P\nclass Paths:\n    {body}\n");
                let (_, classes) = exports("paths.py", &source);
                let reason = crate::bridge::class_reason(&classes[0], &[], false);
                if blocked {
                    assert!(
                        reason.is_some_and(|why| why.contains("pathlib.Path.home")),
                        "{source}"
                    );
                } else {
                    assert_eq!(reason, None, "{source}");
                }
                assert_eq!(
                    scan(&source).risks.contains_key(&Risk::SharedState),
                    blocked,
                    "{source}"
                );
            }
        }
    }

    #[test]
    fn platform_reads_of_this_machine_stay_in_python() {
        let source = r#"import platform
import platform as pf
from platform import python_version as pyver

def system() -> str: return platform.system()
def machine() -> str: return pf.machine()
def version() -> str: return pyver()
def described() -> str: return platform.platform(terse=True)
def own(system: str) -> str: return system.lower()
"#;
        let (fns, _) = exports("machine.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        for (name, call) in [
            ("system", "platform.system"),
            ("machine", "platform.machine"),
            ("version", "platform.python_version"),
            ("described", "platform.platform"),
        ] {
            let why = blocker(name).unwrap_or_default();
            assert!(
                why.contains(call) && why.contains("reads the environment"),
                "{name}: {why}"
            );
        }
        assert_eq!(blocker("own"), None);
    }

    #[test]
    fn terminal_disk_and_load_reads_stay_in_python() {
        let source = r#"import os
import shutil
from shutil import which as find

def width() -> int: return shutil.get_terminal_size().columns
def rows() -> int: return os.get_terminal_size().lines
def free(path: str) -> int: return shutil.disk_usage(path).free
def load() -> float: return os.getloadavg()[0]
def cpu() -> float: return os.times().user
def tool(name: str) -> str: return find(name) or ""
def own(width: int) -> int: return width * 2
"#;
        let (fns, _) = exports("machine.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        for (name, call) in [
            ("width", "shutil.get_terminal_size"),
            ("rows", "os.get_terminal_size"),
            ("free", "shutil.disk_usage"),
            ("load", "os.getloadavg"),
            ("cpu", "os.times"),
            ("tool", "shutil.which"),
        ] {
            let why = blocker(name).unwrap_or_default();
            assert!(
                why.contains(call) && why.contains("reads the environment"),
                "{name}: {why}"
            );
        }
        assert_eq!(blocker("own"), None);
    }

    #[test]
    fn locale_and_time_zone_reads_stay_in_python() {
        let source = r#"import locale
import time
from time import tzname as zones

def language() -> str: return locale.getlocale()[0] or ""
def encoding() -> str: return locale.getpreferredencoding()
def zone() -> str: return time.tzname[0]
def offset() -> int: return time.timezone
def imported() -> str: return zones[1]
def own(timezone: int) -> int: return timezone * 60
"#;
        let (fns, _) = exports("zone.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        for (name, read) in [
            ("language", "locale.getlocale"),
            ("encoding", "locale.getpreferredencoding"),
            ("zone", "time.tzname"),
            ("offset", "time.timezone"),
            ("imported", "time.tzname"),
        ] {
            let why = blocker(name).unwrap_or_default();
            assert!(
                why.contains(read) && why.contains("reads the environment"),
                "{name}: {why}"
            );
        }
        assert_eq!(blocker("own"), None);
    }

    #[test]
    fn process_value_reads_use_the_binding_at_the_reference() {
        let source = r#"from sys import orig_argv as args
import time as t
import math as time

def first() -> str: return args[0]
def shadow(args: list[str]) -> str: return args[0]
def local() -> str:
    args = ["own"]
    return args[0]
def local_import() -> str:
    from sys import executable as path
    return path
def nested(args: list[str]) -> str:
    def inner():
        from sys import orig_argv as args
        return "x"
    return args[0]
def clock() -> float: return t.time()
"#;
        let (fns, _) = exports("scope.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        assert!(blocker("first").unwrap().contains("sys.orig_argv"));
        assert!(blocker("local_import").unwrap().contains("sys.executable"));
        assert!(blocker("clock").unwrap().contains("time.time"));
        for name in ["shadow", "local", "nested"] {
            assert_eq!(blocker(name), None, "{name}");
        }
    }

    #[test]
    fn augmented_assignment_reads_process_values_before_rebinding_them() {
        let source = "from os import environ\nenviron |= {\"A\": \"1\"}\nenviron[\"B\"]\n\
            from sys import argv\nargv += [\"x\"]\nargv[0]\n";
        assert_eq!(scan(source).risks[&Risk::SharedState], [2, 3, 5, 6]);
    }

    #[test]
    fn augmented_assignment_reads_target_before_rhs_rebinding() {
        let source = r#"def f():
    from os import environ as env
    env |= (env := {})
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.environ")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn augmented_assignment_restores_target_binding_after_rhs() {
        let source = r#"def f():
    from os import environ as env
    env |= (env := {})
    return env["HOME"]
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.environ")),
            "{fns:?}"
        );
        assert_eq!(scan(source).risks[&Risk::SharedState], [3, 4]);

        let other = r#"def f():
    from os import environ as env
    from os import environ as other
    env |= (env := {}) | (other := {})
    env["HOME"]
    return other["HOME"]
"#;
        assert_eq!(scan(other).risks[&Risk::SharedState], [4, 5]);
    }

    #[test]
    fn grouped_augmented_assignment_reads_and_restores_target_binding() {
        let source = r#"def f():
    from os import environ as env
    (env) |= (env := {})
    return env["HOME"]
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.environ")),
            "{fns:?}"
        );
        assert_eq!(scan(source).risks[&Risk::SharedState], [3, 4]);

        let subscript = r#"def f():
    from os import environ as env
    (env["A"]) += "x"
"#;
        assert_eq!(scan(subscript).risks[&Risk::SharedState], [3]);

        let attribute = r#"def f():
    import os as o
    (o.environ) |= {"A": "1"}
"#;
        assert_eq!(scan(attribute).risks[&Risk::SharedState], [3]);
    }

    #[test]
    fn conditional_augmented_assignment_still_reads_target() {
        let source = r#"def f(flag=False):
    from os import environ as env
    if flag:
        env |= {"A": "1"}
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.environ")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn conditional_walrus_keeps_the_import_binding() {
        for expression in [
            "False and (o := object())",
            "True or (o := object())",
            "(o := object()) if False else None",
            "None if True else (o := object())",
            "[None for _ in [] if (o := object())]",
        ] {
            let source = format!(
                "def f():\n    import os as o\n    {expression}\n    return o.getenv('HOME', '')\n"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{expression}: {fns:?}"
            );
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{expression}"
            );
        }
    }

    #[test]
    fn composite_assignment_targets_visit_evaluated_expressions() {
        for target in [
            "x, items[o.getenv('HOME', '')]",
            "x, o.getenv('HOME', '').value",
        ] {
            let source = format!("def f(items):\n    import os as o\n    {target} = (1, 2)\n");
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{target}: {fns:?}"
            );
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{target}"
            );
        }
    }

    #[test]
    fn conditional_composite_target_visits_evaluated_expressions() {
        let source = r#"def f(flag, items):
    import os as o
    if flag:
        x, items[o.getenv("HOME", "")] = (1, 2)
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn for_composite_target_visits_evaluated_expressions() {
        let source = r#"def f(items, xs):
    import os as o
    for a, items[o.getenv("K", "")] in xs:
        pass
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn assignment_targets_are_evaluated_left_to_right() {
        let source = r#"def f(items):
    import os as o
    items[o.getenv("HOME", "")], o = (1, 2)
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));

        for source in [
            r#"def f(items):
    import os as o
    o, items[o.getenv("HOME", "")] = (1, 2)
"#,
            r#"def f(items):
    import os as o
    items[0], o = (1, 2)
    return o.getenv("HOME", "")
"#,
        ] {
            let (fns, _) = exports("scope.py", source);
            assert_eq!(fns[0].blocker, None, "{fns:?}");
            assert!(!scan(source).risks.contains_key(&Risk::SharedState));
        }
    }

    #[test]
    fn self_assignment_keeps_the_import_binding() {
        for (assignment, read) in [
            ("o = o", true),
            ("o = (o)", true),
            ("o: object", true),
            ("o = other", false),
            ("o = other(o)", false),
        ] {
            let source = format!(
                "def f():\n    import os as o\n    {assignment}\n    return o.getenv('HOME', '')\n"
            );
            let (fns, _) = exports("scope.py", &source);
            assert_eq!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|s| s.contains("os.getenv")),
                read,
                "{assignment}: {fns:?}"
            );
            assert_eq!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                read,
                "{assignment}"
            );
        }
    }

    #[test]
    fn grouped_self_assignment_keeps_only_identity_bindings() {
        for statement_text in ["(o) = o", "((o)) = o"] {
            let source = format!(
                "def f():\n    import os as o\n    {statement_text}\n    return o.getenv('HOME', '')\n"
            );
            let tree = parse(&source).unwrap();
            let definition = named_children(tree.root_node())[0];
            let body = definition.child_by_field_name("body").unwrap();
            let statement = named_children(body)[1];
            let assignment = assignment(statement).unwrap();
            assert_eq!(
                assignment.child_by_field_name("left").unwrap().kind(),
                "tuple_pattern"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{fns:?}"
            );
            assert!(scan(&source).risks.contains_key(&Risk::SharedState));
        }

        for (assignment, preserved) in [
            ("(o,) = (o,)", true),
            ("o, x = o, 1", true),
            ("[o] = [o]", true),
            ("x, o = 1, object()", false),
            ("[o] = [object()]", false),
            ("(o,) = (None,)", false),
        ] {
            let source = format!(
                "def f():\n    import os as o\n    {assignment}\n    return o.getenv('HOME', '')\n"
            );
            let (fns, _) = exports("scope.py", &source);
            assert_eq!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                preserved,
                "{assignment}: {fns:?}"
            );
            assert_eq!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                preserved,
                "{assignment}"
            );
        }
    }

    #[test]
    fn conditional_expression_bindings_do_not_replace_imports() {
        for statement in ["[(o := object()) for _ in []]", "0 > 1 < (o := object())"] {
            let source = format!(
                "def f():\n    import os as o\n    {statement}\n    return o.getenv('HOME', '')\n"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{statement}: {fns:?}"
            );
            assert!(scan(&source).risks.contains_key(&Risk::SharedState));
        }
    }

    #[test]
    fn identity_named_expression_keeps_import_binding() {
        let source =
            "def f():\n    import os as o\n    (o := o)\n    return o.getenv('HOME', '')\n";
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv")),
            "{fns:?}"
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn module_self_assignment_keeps_the_import_binding() {
        for assignment in ["o = o", "o = (o)"] {
            let source =
                format!("import os as o\n{assignment}\ndef f(): return o.getenv('HOME', '')\n");
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{assignment}: {fns:?}"
            );
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{assignment}"
            );
        }
    }

    #[test]
    fn getenv_calls_follow_import_bindings() {
        let mut direct_reason = None::<String>;
        for (body, read) in [
            ("import os\n    return os.getenv('HOME', '')", true),
            (
                "import os\n    p = os\n    return p.getenv('HOME', '')",
                true,
            ),
            ("import os as o\n    return (o.getenv)('HOME', '')", true),
            ("import os as o\n    return o . getenv('HOME', '')", true),
            (
                "import os as o\n    p = o\n    return p.getenv('HOME', '')",
                true,
            ),
            (
                "import os as o\n    p = o\n    p = value\n    return p.getenv('HOME', '')",
                false,
            ),
            ("return value.getenv('HOME', '')", false),
        ] {
            let source = format!("def f(value=object()):\n    {body}\n");
            let (fns, _) = exports("scope.py", &source);
            let blocker = fns[0].blocker.as_deref();
            assert_eq!(
                blocker.is_some_and(|reason| reason.contains("os.getenv")),
                read,
                "{body}: {fns:?}"
            );
            if read {
                match direct_reason.as_deref() {
                    Some(reason) => assert_eq!(blocker, Some(reason), "{body}"),
                    None => direct_reason = blocker.map(str::to_string),
                }
            }
            assert_eq!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                read,
                "{body}"
            );
        }
    }

    #[test]
    fn module_copy_bindings_do_not_diverge_between_scan_and_exports() {
        let source = "import os as o\np = o\ndef f():\n    return p.getenv('HOME', '')\n";
        let (fns, _) = exports("scope.py", source);
        assert!(fns[0].blocker.as_deref().unwrap().contains("os.getenv"));
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn class_copy_bindings_do_not_flow_into_methods() {
        let source = r#"import os as o
env = object()
class C:
    env = o
    def read(self):
        return env.getenv("HOME", "")
"#;
        let (_, classes) = exports("scope.py", source);
        assert!(
            !classes[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv"))
        );
        assert!(!scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn copied_import_bindings_are_cleared_by_rebinding_targets() {
        for statement in [
            "p, unused = Lookup(), 0",
            "[p, unused] = Lookup(), 0",
            "*p, unused = [Lookup()], 0",
            "p: object = Lookup()",
            "with manager() as p:\n        pass",
            "(p := Lookup())",
        ] {
            let source = format!(
                "def f():\n    import os as o\n    p = o\n    {}\n    return p.getenv('HOME', '')\n",
                statement.replace('\n', "\n    ")
            );
            assert!(
                !parse(&source).unwrap().root_node().has_error(),
                "{statement}"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                !fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{statement}: {fns:?}"
            );
            assert!(
                !scan(&source).risks.contains_key(&Risk::SharedState),
                "{statement}"
            );
        }

        let source = "def f():\n    import os as p\n    p, unused = (p.getenv('HOME', ''), 0), 0\n";
        assert!(
            exports("scope.py", source).0[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv"))
        );
        assert!(scan(source).risks.contains_key(&Risk::SharedState));
    }

    fn assert_conditional_binding_keeps_copied_import(statement: &str) {
        let source = format!(
            "def f(value=None):\n    import os as o\n    p = o\n    {}\n    return p.getenv('HOME', '')\n",
            statement.replace('\n', "\n    ")
        );
        assert!(
            !parse(&source).unwrap().root_node().has_error(),
            "{statement}"
        );
        let (fns, _) = exports("scope.py", &source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|reason| reason.contains("os.getenv")),
            "{statement}: {fns:?}"
        );
        assert!(
            scan(&source).risks.contains_key(&Risk::SharedState),
            "{statement}"
        );
    }

    #[test]
    fn empty_for_target_keeps_copied_import_binding() {
        assert_conditional_binding_keeps_copied_import("for p in []:\n        pass");
    }

    #[test]
    fn non_running_except_target_keeps_copied_import_binding() {
        assert_conditional_binding_keeps_copied_import(
            "try:\n        pass\n    except Exception as p:\n        pass",
        );
    }

    #[test]
    fn unmatched_case_target_keeps_copied_import_binding() {
        assert_conditional_binding_keeps_copied_import(
            "match value:\n        case 0 as p:\n            pass",
        );
    }

    #[test]
    fn rebinding_targets_inside_outer_conditionals_keep_copied_bindings() {
        for statement in [
            "if condition:\n        for p in [Lookup()]:\n            pass",
            "try:\n        with manager() as p:\n            pass\n    except Exception:\n        pass",
            "match value:\n        case 0:\n            for p in [Lookup()]:\n                pass",
            "while condition:\n        with manager() as p:\n            pass",
            "for unused in []:\n        with manager() as p:\n            pass",
            "if condition:\n        match value:\n            case object() as p:\n                pass",
            "if condition:\n        try:\n            pass\n        except Exception as p:\n            pass",
        ] {
            let source = format!(
                "def f(condition=False, value=None):\n    import os as o\n    p = o\n    {}\n    return p.getenv('HOME', '')\n",
                statement.replace('\n', "\n    ")
            );
            assert!(
                !parse(&source).unwrap().root_node().has_error(),
                "{statement}"
            );
            let (fns, _) = exports("scope.py", &source);
            assert!(
                fns[0]
                    .blocker
                    .as_deref()
                    .is_some_and(|reason| reason.contains("os.getenv")),
                "{statement}: {fns:?}"
            );
            assert!(
                scan(&source).risks.contains_key(&Risk::SharedState),
                "{statement}"
            );
        }
    }

    #[test]
    fn nested_class_bindings_do_not_flow_into_methods() {
        let source = r#"import os as o
env = object()
class A:
    env = o
    class B:
        def read(self):
            return env.getenv("HOME", "")
"#;
        let tree = parse(source).unwrap();
        let mut reads = Vec::new();
        visit_imported_uses(tree.root_node(), source, HashMap::new(), |node, name| {
            if node.kind() == "call" {
                reads.push(name);
            }
        });
        assert!(!reads.iter().any(|name| name == "os.getenv"), "{reads:?}");
        assert!(!scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn plain_import_replaces_earlier_alias_in_both_orders() {
        let cleared = r#"def hour() -> int:
    import time as datetime
    import datetime
    return datetime.time().hour

def control(x: int) -> int:
    return x
"#;
        let (fns, _) = exports("scope.py", cleared);
        assert_eq!(fns.len(), 2);
        assert_eq!(fns.iter().find(|f| f.name == "hour").unwrap().blocker, None);
        assert_eq!(
            fns.iter().find(|f| f.name == "control").unwrap().blocker,
            None
        );
        assert!(!scan(cleared).risks.contains_key(&Risk::ClockAndRandom));

        let reversed = r#"def now() -> float:
    import datetime
    import time as datetime
    return datetime.time()
"#;
        let (rev_fns, _) = exports("scope.py", reversed);
        assert!(
            rev_fns[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("time.time")),
            "expected clock blocker: {rev_fns:?}"
        );
        assert!(scan(reversed).risks.contains_key(&Risk::ClockAndRandom));
    }

    #[test]
    fn process_reads_reach_parentheses_spaces_and_copied_names() {
        let source = r#"class Box:
    def getenv(self, name: str, default: str) -> str:
        return default

def grouped() -> str:
    import os as o
    return (o.getenv)("HOME", "")

def spaced() -> str:
    import os as o
    return o . getenv("HOME", "")

def copied() -> str:
    import os as o
    p = o
    return p.getenv("HOME", "")

def cleared() -> str:
    import os as o
    p = o
    p = Box()
    return p.getenv("HOME", "")

def method() -> str:
    b = Box()
    return b.getenv("HOME", "")

def control(x: int) -> int:
    return x
"#;
        let (fns, _) = exports("scope.py", source);
        let blocker = |name: &str| {
            fns.iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("{name}: {fns:?}"))
                .blocker
                .clone()
        };
        for name in ["grouped", "spaced", "copied"] {
            let blocked = blocker(name).unwrap_or_default();
            assert!(blocked.contains("os.getenv"), "{name}: {blocked}");
        }
        for name in ["cleared", "method", "control"] {
            assert_eq!(blocker(name), None, "{name}");
        }
    }

    #[test]
    fn a_module_level_copy_keeps_the_imported_reader() {
        let source = r#"import os as o
p = o

def read() -> str:
    return p.getenv("HOME", "")

def control(x: int) -> int:
    return x
"#;
        let (fns, _) = exports("scope.py", source);
        let blocker = |name: &str| fns.iter().find(|f| f.name == name).unwrap().blocker.clone();
        assert!(blocker("read").unwrap().contains("os.getenv"));
        assert_eq!(blocker("control"), None);
    }

    #[test]
    fn a_copy_inside_a_conditional_still_binds_the_name() {
        let source = r#"def read(flag: bool) -> str:
    import os as o
    if flag:
        p = o
    return p.getenv("HOME", "")
"#;
        let (fns, _) = exports("scope.py", source);
        assert!(
            fns[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("os.getenv")),
            "{fns:?}"
        );
    }

    fn assert_platform_reader(source: &str, expected: bool) {
        let facts = scan(source);
        assert_eq!(facts.parse_errors, 0, "{source}");
        assert_eq!(
            facts.risks.contains_key(&Risk::SharedState),
            expected,
            "{source}"
        );
        let (functions, _) = exports("scope.py", source);
        assert_eq!(
            functions[0]
                .blocker
                .as_deref()
                .is_some_and(|s| s.contains("platform.system")),
            expected,
            "{source}: {functions:?}"
        );
    }

    #[test]
    fn loop_body_reaches_the_bindings_from_prior_iterations() {
        for (header, expected) in [
            ("for _ in (0, 1)", true),
            ("for _ in 0, 1", true),
            ("for _ in 0,", false),
            ("for _ in (0,)", false),
            ("for _ in [*values]", true),
            ("for _ in values", true),
            ("while values", true),
            ("for _ in [0]", false),
            ("for _ in []", false),
        ] {
            let source = format!(
                "def label(values):\n    from builtins import str as read\n    from platform import system as machine\n    {header}:\n        result = read()\n        read = machine\n    return result\n"
            );
            assert_platform_reader(&source, expected);
        }
        let source = r#"def label(values):
    from builtins import str as read, str as later
    from platform import system as machine
    for item in values:
        result = read()
        read = later
        later = machine
    return result
"#;
        assert_platform_reader(source, true);
        let empty = r#"def label(values):
    from platform import system as read
    for _ in values:
        from builtins import str as read
    return read()
"#;
        assert_platform_reader(empty, true);
    }

    #[test]
    fn loop_alias_growth_converges_and_the_iterable_runs_once() {
        let source = r#"def f():
    import example as x
    for item in rows():
        x = x.first
        x = x.last
"#;
        let mut iterables = 0;
        let tree = parse(source).unwrap();
        visit_imported_uses(tree.root_node(), source, HashMap::new(), |_, name| {
            iterables += usize::from(name == "rows");
        });
        assert_eq!(iterables, 1);
    }

    #[test]
    fn closure_captures_are_read_after_call_arguments() {
        for (argument, expected) in [
            ("current := machine", true),
            ("machine", false),
            ("(current := machine, current := str)", false),
        ] {
            let source = format!(
                "def label():\n    from builtins import str as current\n    from platform import system as machine\n    def read(_):\n        return current()\n    return read({argument})\n"
            );
            assert_platform_reader(&source, expected);
        }
    }

    #[test]
    fn a_direct_call_does_not_hide_a_later_escaped_closure() {
        let source = r#"def label():
    def read():
        return pf.system()
    if False:
        read()
    import platform as pf
    reader = read
    return reader()
"#;
        assert_platform_reader(source, true);
        let copied = source.replace(
            "return reader()",
            "value = reader()\n    import math as pf\n    return value",
        );
        assert_platform_reader(&copied, true);
        let escaped = source.replace("reader = read\n    return reader()", "return [read][0]()");
        assert_platform_reader(&escaped, true);
        let direct_only = source.replace("reader = read\n    return reader()", "return ''");
        assert_platform_reader(&direct_only, false);
    }

    #[test]
    fn closure_risks_include_each_captured_binding() {
        let source = r#"def f():
    import datetime as t
    def inner():
        return t.time()
    inner()
    import time as t
    return inner()
"#;
        assert_eq!(scan(source).risks[&Risk::ClockAndRandom], [4]);
        assert!(
            exports("scope.py", source).0[0]
                .blocker
                .as_deref()
                .unwrap()
                .contains("time.time")
        );
        let direct = source
            .replace(" as t\n", " as time\n")
            .replace("t.time()", "time.time()");
        assert_eq!(scan(&direct).risks[&Risk::ClockAndRandom], [4]);
    }

    #[test]
    fn nested_closure_analysis_reuses_equivalent_bindings() {
        let mut body = String::from("return t.time()\n");
        for i in 0..30 {
            let indented = body
                .lines()
                .map(|line| format!("    {line}\n"))
                .collect::<String>();
            body = format!(
                "def child{i}():\n{indented}if False:\n    child{i}()\n    import math as unused{i}\n    child{i}()\n"
            );
        }
        let source = format!("import time as t\n{body}");
        let tree = parse(&source).unwrap();
        let mut visits = 0;
        visit_imported_uses(tree.root_node(), &source, HashMap::new(), |_, name| {
            if name == "time.time" {
                visits += 1;
            }
        });
        assert!((1..=31).contains(&visits), "{visits}");
        assert_eq!(scan(&source).risks[&Risk::ClockAndRandom], [32]);
    }

    #[test]
    fn process_reads_follow_nested_defaults_and_late_bound_imports() {
        let src = r#"from sys import argv
import os as o
def shadow(argv: list[str]) -> str:
    return argv[0]
def first() -> str:
    return argv[0]
def default() -> str:
    def inner(o=o.getenv("HOME", "")):
        return o
    return inner()
def late() -> str:
    def inner():
        return env.getenv("HOME", "")
    import os as env
    return inner()
def captured() -> str:
    def inner():
        return commands[0]
    from sys import orig_argv as commands
    result = inner()
    commands = ["new"]
    return result
def nested_shadow() -> str:
    def inner(argv):
        return argv[0]
    return inner(["mine"])
"#;
        let (fns, _) = exports("scope.py", src);
        for f in &fns {
            let blocked = !matches!(f.name.as_str(), "shadow" | "nested_shadow");
            assert_eq!(f.blocker.is_some(), blocked, "{f:?}");
        }
        assert_eq!(fns.len(), 6);
        let shared = scan(src).risks.remove(&Risk::SharedState).unwrap();
        assert_eq!(shared, [6, 8, 13, 18]);
        let shadow = "from sys import argv\ndef f(argv: list[str]) -> str: return argv[0]\n";
        assert!(!scan(shadow).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn module_dictionary_subscript_writes_are_shared_state() {
        for (source, expected) in [
            ("REGISTRY: dict[str, str] = {}\n", &[][..]),
            (
                "REGISTRY: dict[str, str] = {}\ndef lookup(key: str) -> str:\n    return REGISTRY[key]\n",
                &[][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef remember(REGISTRY: dict[str, str], key: str, value: str) -> str:\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef remember(key: str, value: str) -> str:\n    REGISTRY: dict[str, str] = {}\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef remember(key: str, value: str) -> str:\n    REGISTRY[key] = value\n    REGISTRY = {}\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef outer(REGISTRY: dict[str, str]):\n    def remember(key: str, value: str) -> str:\n        REGISTRY[key] = value\n        return key.upper()\n    return remember\n",
                &[][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef outer():\n    REGISTRY = {}\n    def remember(key: str, value: str) -> str:\n        REGISTRY[key] = value\n        return key.upper()\n    return remember\n",
                &[][..],
            ),
            (
                "REGISTRY = {}\ndef remember(key: str, value: str) -> str:\n    REGISTRY, other = {}, {}\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY = {}\ndef remember(key: str, value: str) -> str:\n    for REGISTRY in [{}]:\n        REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY = {}\ndef remember(key: str, value: str) -> str:\n    from elsewhere import registry as REGISTRY\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "REGISTRY = {}\nclass Local:\n    REGISTRY = {}\n    REGISTRY['key'] = 'value'\n",
                &[][..],
            ),
            (
                "def remember(key: str, value: str) -> str:\n    REGISTRY = {}\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[][..],
            ),
            (
                "COUNT = 0\ndef increment() -> int:\n    global COUNT\n    COUNT += 1\n    return COUNT\n",
                &[3][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef remember(key: str, value: str) -> str:\n    REGISTRY[key] = value\n    return key.upper()\n",
                &[3][..],
            ),
            (
                "REGISTRY = {}\ndef remember(key: str, value: str) -> str:\n    REGISTRY[key] = value\n    REGISTRY[value] = key\n    return key.upper()\n",
                &[3, 4][..],
            ),
            (
                "REGISTRY: dict[str, str] = {}\ndef outer():\n    def remember(key: str, value: str) -> str:\n        REGISTRY[key] = value\n        return key.upper()\n    return remember\n",
                &[4][..],
            ),
            (
                "REGISTRY = {}\nclass Local:\n    REGISTRY = {}\n    def remember(self, key: str, value: str) -> str:\n        REGISTRY[key] = value\n        return key.upper()\n",
                &[5][..],
            ),
        ] {
            let facts = scan(source);
            assert_eq!(facts.parse_errors, 0, "{source}");
            assert_eq!(
                facts
                    .risks
                    .get(&Risk::SharedState)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn module_dictionary_match_captures_are_function_local() {
        for (pattern, shared) in [
            ("REGISTRY", false),
            ("[REGISTRY]", false),
            ("{'key': REGISTRY}", false),
            ("{} as REGISTRY", false),
            ("Box(REGISTRY)", false),
            ("Kind.REGISTRY", true),
            ("REGISTRY()", true),
            ("Box(REGISTRY=other)", true),
        ] {
            let source = format!(
                "REGISTRY = {{}}\ndef remember(value):\n    match value:\n        case {pattern}:\n            REGISTRY['key'] = 1\n"
            );
            let facts = scan(&source);
            assert_eq!(facts.parse_errors, 0, "{source}");
            assert_eq!(
                facts.risks.get(&Risk::SharedState).map(Vec::as_slice),
                shared.then_some(&[5][..]),
                "{source}"
            );
        }
        let source = "REGISTRY = {}\ndef remember(value):\n    REGISTRY['key'] = 1\n    match value:\n        case REGISTRY:\n            pass\n";
        assert!(!scan(source).risks.contains_key(&Risk::SharedState));
    }

    #[test]
    fn module_dictionary_class_bindings_follow_statement_order() {
        let source = "REGISTRY = {}\nclass Local:\n    REGISTRY['before'] = 1\n    REGISTRY = {}\n    REGISTRY['after'] = 2\n    def remember(self):\n        REGISTRY['method'] = 3\n";
        let facts = scan(source);
        assert_eq!(facts.parse_errors, 0);
        assert_eq!(
            facts.risks.get(&Risk::SharedState).map(Vec::as_slice),
            Some(&[3, 7][..])
        );
    }

    #[test]
    fn module_dictionary_direct_binding_regressions() {
        let mut failures = Vec::new();
        for (name, source, expected) in [
            (
                "relative import",
                "REGISTRY = {}\ndef remember():\n    from .other import REGISTRY\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "aliased relative import",
                "REGISTRY = {}\ndef remember():\n    from .other import registry as REGISTRY\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "import module is not a target",
                "REGISTRY = {}\ndef remember():\n    from .REGISTRY import other\n    REGISTRY['key'] = 1\n",
                &[4][..],
            ),
            (
                "import original is not a target",
                "REGISTRY = {}\ndef remember():\n    from .other import REGISTRY as other\n    REGISTRY['key'] = 1\n",
                &[4][..],
            ),
            (
                "parenthesized dictionary",
                "REGISTRY = {}\ndef remember():\n    ((REGISTRY))['key'] = 1\n",
                &[3][..],
            ),
            (
                "tuple target",
                "REGISTRY = {}\ndef remember():\n    REGISTRY['key'], other = 1, 2\n",
                &[3][..],
            ),
            (
                "nested unpacking target",
                "REGISTRY = {}\ndef remember():\n    [other, ((REGISTRY)['key'], last)] = [1, (2, 3)]\n",
                &[3][..],
            ),
            (
                "nested subscript is not direct",
                "REGISTRY = {}\ndef remember():\n    (REGISTRY['nested'])['key'] = 1\n",
                &[][..],
            ),
            (
                "conditional declaration",
                "if True:\n    REGISTRY = {}\ndef remember():\n    REGISTRY['key'] = 1\n",
                &[4][..],
            ),
            (
                "try declaration",
                "try:\n    REGISTRY = {}\nexcept Exception:\n    pass\ndef remember():\n    REGISTRY['key'] = 1\n",
                &[6][..],
            ),
            (
                "chained declaration",
                "FIRST = REGISTRY = {}\ndef remember():\n    FIRST['key'] = 1\n    REGISTRY['key'] = 2\n",
                &[3, 4][..],
            ),
            (
                "non-module declarations",
                "class Local:\n    REGISTRY = {}\ndef local():\n    OTHER = {}\ndef remember():\n    REGISTRY['key'] = 1\n    OTHER['key'] = 2\n",
                &[][..],
            ),
            (
                "nested class skips outer class",
                "REGISTRY = {}\nclass Outer:\n    REGISTRY = {}\n    class Inner:\n        REGISTRY['key'] = 1\n",
                &[5][..],
            ),
            (
                "nested class keeps enclosing function",
                "REGISTRY = {}\ndef outer():\n    REGISTRY = {}\n    class Outer:\n        class Inner:\n            REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "class annotation has no value",
                "REGISTRY = {}\nclass Local:\n    REGISTRY: dict\n    REGISTRY['key'] = 1\n",
                &[4][..],
            ),
            (
                "function annotation is local",
                "REGISTRY = {}\ndef remember():\n    REGISTRY: dict\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "class deletion ends binding",
                "REGISTRY = {}\nclass Local:\n    REGISTRY = {}\n    REGISTRY['local'] = 1\n    del REGISTRY\n    REGISTRY['module'] = 2\n    REGISTRY = {}\n    REGISTRY['local_again'] = 3\n",
                &[6][..],
            ),
            (
                "nested default walrus binds enclosing function",
                "REGISTRY = {}\ndef remember():\n    def inner(value=(REGISTRY := {})):\n        pass\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "lambda default walrus binds enclosing function",
                "REGISTRY = {}\ndef remember():\n    inner = lambda value=(REGISTRY := {}): value\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "nested default walrus binds class",
                "REGISTRY = {}\nclass Local:\n    def inner(value=(REGISTRY := {})):\n        pass\n    REGISTRY['key'] = 1\n",
                &[][..],
            ),
            (
                "nested body walrus stays nested",
                "REGISTRY = {}\ndef remember():\n    def inner():\n        return (REGISTRY := {})\n    REGISTRY['key'] = 1\n",
                &[5][..],
            ),
        ] {
            let facts = scan(source);
            assert_eq!(facts.parse_errors, 0, "{name}: {source}");
            let actual = facts
                .risks
                .get(&Risk::SharedState)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if actual != expected {
                failures.push(format!("{name}: expected {expected:?}, got {actual:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn dict_writes_do_not_confuse_private_attribute_prefixes() {
        for (target, blocked) in [
            ("self.__dict__cache", false),
            ("self.__dict__ ['x']", true),
            ("vars(self)['x']", true),
            ("vars(self)['_cache']", false),
            ("self.__dict__['_cache']", false),
            ("self.__dict__[key]", true),
            ("self.__dict__", true),
        ] {
            let source = format!("class C:\n    def set(self):\n        {target} = 1\n");
            let (_, classes) = exports("attrs.py", &source);
            assert_eq!(
                classes[0].blocker.is_some(),
                blocked,
                "{target}: {classes:?}"
            );
        }
    }

    #[test]
    fn scans_risks_and_imports() {
        let facts = scan(
            "import os\nfrom .util import helper\nimport re\nx = 7 // 2\nx &= 0xff\nx |= 1\nx ^= 2\nx >>= 1\nre.compile(r'(?<=a)b')\nfor i in range(3): pass\n",
        );
        let specs: Vec<&str> = facts.imports.iter().map(|i| i.specifier.as_str()).collect();
        assert!(
            specs.contains(&"os") && specs.contains(&".util") && specs.contains(&".util.helper")
        );
        assert!(facts.risks.contains_key(&Risk::DivisionSemantics));
        assert_eq!(
            facts.risks.get(&Risk::NumberSemantics).map(Vec::as_slice),
            Some(&[5, 6, 7, 8][..])
        );
        assert!(facts.risks.contains_key(&Risk::RegexSyntax));
        assert_eq!(facts.loops, 1);
    }

    #[test]
    fn percent_formatting_of_a_string_literal_is_not_modulo() {
        let facts = scan(
            "a = 'x=%s' % x\nb = ('x=%s, '\n     'y=%s' % (x, y))\nc = (\"%d\" \"%d\") % (1, 2)\n\
             d = b'%d' % 3\ne = 7 % n\nf = name % n\nt %= 4\ng = ('%s'  # note\n     ) % x\nh = ('%s' \\\n     ) % x\n",
        );
        assert_eq!(
            facts.risks.get(&Risk::DivisionSemantics).map(Vec::as_slice),
            Some(&[6, 7, 8][..])
        );
    }

    #[test]
    fn a_set_tested_where_it_is_written_has_no_order_to_keep() {
        let risk = |source: &str| scan(source).risks.get(&Risk::UnorderedIteration).cloned();
        for source in [
            "x = c in {'a', 'b'}\n",
            "x = c not in {'a'}\n",
            "x = c in ({'a'})\n",
            "x = c in set('ab') or c in frozenset(s)\n",
            "x = c in {v for v in 'ab'}\n",
            "x = (c in  # why\n     {'a'})\n",
            "x = c in \\\n    {'a'}\n",
            "x = (c in {'a'}  # why\n)\n",
        ] {
            assert_eq!(risk(source), None, "{source}");
        }
        for source in [
            "s = {'a'}\nx = c in s\n",
            "x = [c for c in {'a', 'b'}]\n",
            "for c in set('ab'):\n    pass\n",
            "x = {'a'} in groups\n",
            "x = c in {'a'} in groups\n",
            "x = c == {'a'}\n",
            "x = c in list({'a'})\n",
        ] {
            assert!(risk(source).is_some(), "{source}");
        }
    }

    #[test]
    fn infers_numbers_from_arithmetic() {
        let src = "def rgb_to_hsv(r, g, b):\n    maxc = max(r, g, b)\n    return maxc - r\n\n\
                   def greet(name):\n    return 'hi ' + name\n\n\
                   def twice(x):\n    return x * 2\n";
        let (fns, _) = exports("colorsys.py", src);
        let types: Vec<&str> = fns[0].params.iter().map(|p| p.ts_type.as_str()).collect();
        assert_eq!(types, ["number", "number", "number"]);
        assert_eq!(fns[1].params[0].ts_type, "unknown");
        // `x * 2` also repeats a string, so it does not make `x` a number.
        assert_eq!(fns[2].params[0].ts_type, "unknown");
    }

    #[test]
    fn risks_are_found_however_the_module_was_imported() {
        // Each risk written four ways: plain, aliased module, from-import, aliased from-import.
        let cases: &[(&str, Risk)] = &[
            (
                "import re\ndef f(s):\n    return re.sub(r'(?<=a)b', '', s)\n",
                Risk::RegexSyntax,
            ),
            (
                "import re as regex\ndef f(s):\n    return regex.sub(r'(?<=a)b', '', s)\n",
                Risk::RegexSyntax,
            ),
            (
                "from re import sub\ndef f(s):\n    return sub(r'(?<=a)b', '', s)\n",
                Risk::RegexSyntax,
            ),
            (
                "from re import compile as rc\ndef f(s):\n    return rc(r'(a)\\1')\n",
                Risk::RegexSyntax,
            ),
            (
                "import re\ndef f(s, p):\n    return re.compile(f'{p}x')\n",
                Risk::DynamicRegex,
            ),
            (
                "import random\ndef f():\n    return random.random()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import time\ndef f():\n    return time.perf_counter()\n",
                Risk::ClockAndRandom,
            ),
            (
                "from time import monotonic_ns\ndef f():\n    return monotonic_ns()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import time\ndef f():\n    return time.process_time()\n",
                Risk::ClockAndRandom,
            ),
            (
                "from time import thread_time_ns\ndef f():\n    return thread_time_ns()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import time\ndef f():\n    return time.clock_gettime(time.CLOCK_MONOTONIC)\n",
                Risk::ClockAndRandom,
            ),
            (
                "import random as r\ndef f():\n    return r.random()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import tempfile\ndef f():\n    return tempfile.mkdtemp()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import tempfile as tf\ndef f():\n    return tf.mkstemp()[1]\n",
                Risk::ClockAndRandom,
            ),
            (
                "from tempfile import mkdtemp\ndef f():\n    return mkdtemp()\n",
                Risk::ClockAndRandom,
            ),
            (
                "from random import randint\ndef f():\n    return randint(1, 2)\n",
                Risk::ClockAndRandom,
            ),
            (
                "from time import time\ndef f():\n    return time()\n",
                Risk::ClockAndRandom,
            ),
            (
                "from datetime import datetime\ndef f():\n    return datetime.now()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import datetime as dt\ndef f():\n    return dt.datetime.now()\n",
                Risk::ClockAndRandom,
            ),
            (
                "from datetime import datetime\ndef f():\n    return datetime.today()\n",
                Risk::ClockAndRandom,
            ),
            (
                "import time\ndef f():\n    return time.localtime().tm_year\n",
                Risk::ClockAndRandom,
            ),
            (
                "import os\ndef f():\n    return os.getenv('USER')\n",
                Risk::SharedState,
            ),
            (
                "counter = 0\ndef f():\n    global counter\n    counter += 1\n    return counter\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.environ['HOME']\n",
                Risk::SharedState,
            ),
            (
                "import os as o\ndef f():\n    return o.environ['HOME']\n",
                Risk::SharedState,
            ),
            (
                "from os import environ\ndef f():\n    return environ['HOME']\n",
                Risk::SharedState,
            ),
            (
                "from os import environ as env\ndef f():\n    return env.get('HOME')\n",
                Risk::SharedState,
            ),
            (
                "from os import *\ndef f():\n    return environ['HOME']\n",
                Risk::SharedState,
            ),
            (
                "import sys\ndef f():\n    return sys.argv[0]\n",
                Risk::SharedState,
            ),
            (
                "import sys\ndef f(sep):\n    return sep.join(sys.argv[1:])\n",
                Risk::SharedState,
            ),
            (
                "from sys import argv\ndef f():\n    return len(argv)\n",
                Risk::SharedState,
            ),
            (
                "from sys import *\ndef f():\n    return orig_argv[0]\n",
                Risk::SharedState,
            ),
            (
                "import sys\ndef f():\n    return sys.executable\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return 'HOME' in os.environ\n",
                Risk::SharedState,
            ),
            (
                "from pathlib import Path\ndef f():\n    return Path.home()\n",
                Risk::SharedState,
            ),
            (
                "from pathlib import Path\ndef f():\n    return Path.cwd()\n",
                Risk::SharedState,
            ),
            (
                "import pathlib\ndef f():\n    return pathlib.Path.home()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f(p):\n    return os.path.expanduser(p)\n",
                Risk::SharedState,
            ),
            (
                "from os.path import expanduser\ndef f(p):\n    return expanduser(p)\n",
                Risk::SharedState,
            ),
            (
                "import socket\ndef f():\n    return socket.gethostname()\n",
                Risk::SharedState,
            ),
            (
                "import socket as s\ndef f():\n    return s.gethostname()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getpid()\n",
                Risk::SharedState,
            ),
            (
                "from getpass import getuser\ndef f():\n    return getuser()\n",
                Risk::SharedState,
            ),
            (
                "import tempfile\ndef f():\n    return tempfile.gettempdir()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getlogin()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getuid()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getgid()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getppid()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.geteuid()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getegid()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getgroups()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.cpu_count()\n",
                Risk::SharedState,
            ),
            (
                "import multiprocessing\ndef f():\n    return multiprocessing.cpu_count()\n",
                Risk::SharedState,
            ),
            (
                "import platform\ndef f():\n    return platform.node()\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.uname().nodename\n",
                Risk::SharedState,
            ),
            (
                "import platform\ndef f():\n    return platform.uname().node\n",
                Risk::SharedState,
            ),
            (
                "from platform import uname\ndef f():\n    return uname().node\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f(p):\n    return os.path.abspath(p)\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f(p):\n    return os.path.realpath(p)\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f(p):\n    return os.path.expandvars(p)\n",
                Risk::SharedState,
            ),
            (
                "from os.path import expandvars\ndef f(p):\n    return expandvars(p)\n",
                Risk::SharedState,
            ),
            (
                "import os\ndef f():\n    return os.getcwdb()\n",
                Risk::SharedState,
            ),
            (
                "import uuid\ndef f():\n    return uuid.uuid1()\n",
                Risk::ClockAndRandom,
            ),
        ];
        for (code, risk) in cases {
            let facts = scan(code);
            assert!(facts.risks.contains_key(risk), "{code}: {:?}", facts.risks);
        }
        for code in [
            "from pathlib import *\ndef f():\n    return Path.home()\n",
            "from os.path import *\ndef f(p):\n    return expanduser(p)\n",
            "from socket import *\ndef f():\n    return gethostname()\n",
            "from os import *\ndef f():\n    return uname().nodename\n",
            "from platform import *\ndef f():\n    return uname().node\n",
            "from os import *\ndef f():\n    return geteuid()\n",
            "from os import *\ndef f():\n    return getgroups()\n",
            "from os.path import *\ndef f(p):\n    return realpath(p)\n",
            "from os.path import *\ndef f(p):\n    return expandvars(p)\n",
            "from os import *\ndef f():\n    return getcwdb()\n",
        ] {
            let facts = scan(code);
            assert!(
                facts.risks.contains_key(&Risk::SharedState),
                "{code}: {:?}",
                facts.risks
            );
        }
        // An attribute or a local that is only called `environ` is not the environment.
        for code in [
            "def f(request):\n    return request.environ['PATH_INFO']\n",
            "def f(environ):\n    return environ['PATH_INFO']\n",
            "import sys\ndef f(request):\n    return request.argv[0]\n",
            "import sys\ndef f(argv):\n    return argv[0]\n",
            "import sys\ndef f():\n    return sys.argv_bytes\n",
            "import sys\ndef f():\n    return sys.executable_path\n",
            "import os\ndef f(p):\n    return os.path.join(p, 'a')\n",
            "def expandvars(p):\n    return p\n\ndef f(p):\n    return expandvars(p)\n",
            "from os import environ\ndef f(r):\n    return r.render(environ={})\n",
            "from os import environ\ndef f(r):\n    match r:\n        case Request(environ=v):\n            return v\n",
        ] {
            let facts = scan(code);
            assert!(
                !facts.risks.contains_key(&Risk::SharedState),
                "{code}: {:?}",
                facts.risks
            );
        }
        // `re.escape` and the method on a result are not patterns.
        let facts = scan(
            "import re\ndef f(s, x):\n    return re.sub('a', 'b', s).strip() + re.escape(x)\n",
        );
        assert!(
            !facts.risks.contains_key(&Risk::DynamicRegex),
            "{:?}",
            facts.risks
        );
    }

    #[test]
    fn a_format_string_is_not_typed_as_a_number() {
        let src = "def show(fmt):\n    return fmt % 3\n\n\
                   def rem(n):\n    return 10 % n\n";
        let (fns, _) = exports("m.py", src);
        assert_eq!(fns[0].params[0].ts_type, "unknown");
        assert_eq!(fns[1].params[0].ts_type, "number");
    }

    #[test]
    fn a_parameter_that_may_be_a_string_is_not_typed_as_a_number() {
        // `int(s)` parses a string, `s * n` repeats one: the recording must be free to pass strings.
        let src = "def parse(s):\n    return int(s) + 1\n\n\
                   def rep(s, n):\n    return s * n\n\n\
                   def halve(x):\n    return x * 0.5\n";
        let (fns, _) = exports("m.py", src);
        assert_eq!(fns[0].params[0].ts_type, "unknown");
        assert_eq!(fns[1].params[0].ts_type, "unknown");
        assert_eq!(fns[1].params[1].ts_type, "unknown");
        assert_eq!(fns[2].params[0].ts_type, "number");
    }

    #[test]
    fn maps_bytes_hints_to_bytes_dialect_type() {
        assert_eq!(to_ts_type("bytes"), "pybytes");
        assert_eq!(to_ts_type("bytearray"), "pybytes");
        assert_eq!(to_ts_type("memoryview"), "pybytes");
        assert_eq!(to_ts_type("Optional[bytes]"), "pybytes | undefined");
        assert_eq!(to_ts_type("list[bytes]"), "pybytes[]");
        assert_eq!(to_ts_type("bytes | None"), "pybytes | undefined");
        for path in ["Path", "pathlib.Path", "PurePath", "os.PathLike"] {
            assert_eq!(to_ts_type(path), "pypath", "{path}");
        }
        // A class that names its flavour is not rebuilt as this platform's `Path`.
        for flavour in ["PureWindowsPath", "PosixPath", "pathlib.PurePosixPath"] {
            assert_eq!(to_ts_type(flavour), flavour);
        }
        assert_eq!(to_ts_type("os.PathLike[str]"), "pypath");
        assert_eq!(to_ts_type("Path | None"), "pypath | undefined");
        assert_eq!(to_ts_type("Optional[Path]"), "pypath | undefined");
        assert_eq!(to_ts_type("list[Path]"), "pypath[]");
        // A project's own class that only ends in `Path` is still a named class.
        assert_eq!(to_ts_type("DataPath"), "DataPath");
    }

    #[test]
    fn setup_cfg_options_may_be_indented() {
        let config = concat!(
            "  [options]\n",
            "  package_dir =\n",
            "    install_requires = src\n",
            "  description =\n",
            "    [still a description]\n",
            "  install_requires = httpx>=0.25\n",
            "    click>=8\n",
            "  python_requires = >=3.11\n",
            "  [options.extras_require]\n",
            "  dev = pytest\n",
            "    tox\n",
        );
        assert_eq!(setup_cfg_requirements(config), vec!["httpx", "click"]);
    }

    #[test]
    fn reads_install_requires_from_setup_cfg() {
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-python-setup-cfg-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("setup.cfg"),
            concat!(
                "[metadata]\n",
                "name = demo\n\n",
                "[options]\n",
                "packages = find:\n",
                "install_requires =\n",
                "    requests>=2.28\n",
                "    # a comment inside the list\n",
                "    ; another comment\n\n",
                "    PyYAML >= 6.0 ; python_version >= \"3.9\"\n",
                "python_requires = >=3.9\n\n",
                "[options.extras_require]\n",
                "dev =\n",
                "    pytest>=7\n",
            ),
        )
        .unwrap();
        let pkg = read_package(&dir, "");
        assert_eq!(pkg.deps, ["requests", "pyyaml"]);

        // Single-line value on the `=` line, and mixed same-line + continuation.
        assert_eq!(
            setup_cfg_requirements("[options]\ninstall_requires = httpx>=0.25\n"),
            ["httpx"]
        );
        assert_eq!(
            setup_cfg_requirements("[options]\ninstall_requires = httpx>=0.25\n    click>=8.0\n"),
            ["httpx", "click"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_install_requires_from_setup_py() {
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-python-setup-py-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("setup.py"),
            concat!(
                "from setuptools import setup\n",
                "setup(\n",
                "    name=\"demo\",\n",
                "    install_requires=[\n",
                "        \"requests>=2\",\n",
                "        # comment inside list\n",
                "        'click>=8.0',\n",
                "        f\"{pkg}\",\n",
                "    ],\n",
                "    extras_require={\"dev\": [\"pytest\"]},\n",
                ")\n",
            ),
        )
        .unwrap();
        let pkg = read_package(&dir, "");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(pkg.deps, ["requests", "click"]);
        assert_eq!(
            setup_py_requirements(
                "import setuptools\nsetuptools.setup(install_requires=(\"httpx==0.27\", 'pyyaml'))\n"
            ),
            ["httpx", "pyyaml"]
        );
    }

    #[test]
    fn signed_numeric_default_parameters_keep_int_and_number_types() {
        let source = "def shift(n=-1, scale=-0.5, step=+2, bias=+.25, im=-1j, hexv=-0x10, dbl=++2, \
                      flags=0xFF, mode=0o644, big=99999999999999999999, huge=1e400, pim=2j, \
                      neg_big=-99999999999999999999) -> int:\n    return 0\n";
        let (fns, _) = exports("m.py", source);
        let f = fns.iter().find(|f| f.name == "shift").unwrap();
        let types: Vec<(&str, &str, Option<&str>)> = f
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.ts_type.as_str(), p.default.as_deref()))
            .collect();
        assert_eq!(
            types,
            [
                ("n", "int", Some("-1")),
                ("scale", "number", Some("-0.5")),
                ("step", "int", Some("+2")),
                ("bias", "number", Some("+.25")),
                ("im", "unknown", Some("-1j")),
                ("hexv", "int", Some("-0x10")),
                ("dbl", "unknown", Some("++2")),
                ("flags", "int", Some("0xFF")),
                ("mode", "int", Some("0o644")),
                ("big", "int", Some("99999999999999999999")),
                ("huge", "unknown", Some("1e400")),
                ("pim", "unknown", Some("2j")),
                ("neg_big", "unknown", Some("-99999999999999999999")),
            ]
        );
    }

    #[test]
    fn logging_warnings_follow_all_bindings_at_each_call() {
        use super::super::effects::LOGS_THROUGH_LOGGING;
        for (imports, call, warns) in [
            (
                "import json as api\nif flag: import logging as api",
                "api.info('x')",
                true,
            ),
            (
                "import logging as api\nif flag: import json as api",
                "api.info('x')",
                true,
            ),
            (
                "import json as api\nif flag: import logging as api\nimport json as api",
                "api.info('x')",
                false,
            ),
            (
                "from json import loads as emit\nif flag: from logging import info as emit",
                "emit('x')",
                true,
            ),
            (
                "import json as api",
                "if flag: import logging as api\n    api.info('x')",
                true,
            ),
            (
                "",
                "import logging as api\n    api.info('x')\n    import json as api",
                true,
            ),
            (
                "import logging as api",
                "import json as api\n    api.info('x')",
                false,
            ),
        ] {
            let source = format!("{imports}\ndef sample():\n    {call}\n");
            let (functions, _) = exports("logging.py", &source);
            assert_eq!(
                functions[0]
                    .warnings
                    .iter()
                    .any(|w| w == LOGS_THROUGH_LOGGING),
                warns,
                "{source}"
            );
        }
    }

    #[test]
    fn logging_and_warnings_are_ported_with_warnings() {
        use super::super::effects::{LOGS_THROUGH_LOGGING, PYTHON_WARNS};
        let source = "import logging\nimport warnings\nimport os\n\n\
            logger = logging.getLogger(__name__)\n\n\
            def parse_config(text: str) -> dict:\n    logging.info('parsing %s', text)\n    return {'k': text}\n\n\
            def via_logger(n: int) -> int:\n    logger.debug('n=%d', n)\n    return n * 2\n\n\
            def deprecated(n: int) -> int:\n    warnings.warn('old', DeprecationWarning)\n    return n - 1\n\n\
            def logs_to_stderr(n: int) -> int:\n    logger.info('n')\n    print(n, file=sys.stderr)\n    return n\n\n\
            def logs_and_reads_env(n: int) -> str:\n    logger.info('n')\n    return os.environ['HOME']\n\n\
            def plain(n: int) -> int:\n    return n\n";
        let (fns, _) = exports("conf.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        for name in ["parse_config", "via_logger"] {
            assert_eq!(get(name).blocker, None, "{name}");
            assert_eq!(get(name).warnings, [LOGS_THROUGH_LOGGING], "{name}");
        }
        assert_eq!(get("deprecated").blocker, None);
        assert_eq!(get("deprecated").warnings, [PYTHON_WARNS]);
        assert!(
            get("logs_to_stderr")
                .blocker
                .as_deref()
                .is_some_and(|b| b.starts_with("prints (`print`)"))
        );
        assert!(
            get("logs_and_reads_env")
                .blocker
                .as_deref()
                .is_some_and(|b| b.starts_with("reads the environment"))
        );
        assert!(get("plain").warnings.is_empty());
    }

    #[test]
    fn a_function_that_calls_a_machine_read_of_its_module_stays() {
        // posixpath: `realpath` and `relpath` call `abspath`, which reads `os.getcwd()`.
        let source = "import os\n\n\
            def here(name: str) -> str:\n    return os.path.join(os.getcwd(), name)\n\n\
            def _home() -> str:\n    return os.environ['HOME']\n\n\
            def shout(name: str) -> str:\n    return here(name).upper()\n\n\
            def twice(name: str) -> str:\n    return shout(name) * 2\n\n\
            def in_home(name: str) -> str:\n    return _home() + name\n\n\
            def rebound(name: str) -> str:\n    here = str.upper\n    return here(name)\n\n\
            def nested(name: str) -> str:\n    def inner():\n        return here(name)\n    return inner()\n\n\
            def plain(name: str) -> str:\n    return name.upper()\n\n\
            def absolute(path):\n    if isinstance(path, bytes):\n        return os.getcwdb() + path\n    return os.getcwd() + path\n\n\
            def real(path):\n    return absolute(path)\n";
        let (fns, _) = exports("paths.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        let env =
            "reads the environment (`os.getcwd`): the recording would hold this machine's value";
        assert_eq!(
            get("shout").blocker.as_deref(),
            Some(format!("calls `here`, which {env}").as_str())
        );
        assert_eq!(
            get("twice").blocker.as_deref(),
            Some(format!("calls `shout`, which calls `here`, which {env}").as_str())
        );
        assert!(
            get("in_home")
                .blocker
                .as_deref()
                .is_some_and(|b| b.starts_with("calls `_home`, which reads the environment")),
            "{:?}",
            get("in_home").blocker
        );
        assert!(
            get("nested")
                .blocker
                .as_deref()
                .is_some_and(|b| b.starts_with("calls `here`, which")),
            "{:?}",
            get("nested").blocker
        );
        assert_eq!(get("rebound").blocker, None);
        assert_eq!(get("plain").blocker, None);
        // The chain quotes the read the callee's own message names.
        let absolute = get("absolute").blocker.clone().unwrap();
        assert!(absolute.starts_with("reads the environment"), "{absolute}");
        assert_eq!(
            get("real").blocker,
            Some(format!("calls `absolute`, which {absolute}"))
        );
    }

    #[test]
    fn a_module_call_resolves_to_what_the_module_binds_when_it_has_run() {
        let source = "import os\nimport time\n\n\
            def _cwd():\n    return os.getcwd()\n\n\
            _alias = _cwd\n\n\
            def via_alias(name: str) -> str:\n    return _alias() + name\n\n\
            def shadowed_alias(_alias: str) -> str:\n    return _alias.upper()\n\n\
            if os.name:\n    def _maybe():\n        return os.environ['HOME']\n\n\
            try:\n    def _tried():\n        return os.getcwd()\nexcept ImportError:\n    pass\n\n\
            def via_if(name: str) -> str:\n    return _maybe() + name\n\n\
            def via_try(name: str) -> str:\n    return _tried() + name\n\n\
            def _replaced(name):\n    return os.getcwd() + name\n\n\
            _replaced = str.upper\n\n\
            def via_replaced(name: str) -> str:\n    return _replaced(name)\n\n\
            def _redefined():\n    return os.getcwd()\n\n\
            def _redefined():\n    return 'x'\n\n\
            def via_redefined(name: str) -> str:\n    return _redefined() + name\n\n\
            def _pure_first():\n    return 'x'\n\n\
            def _pure_first():\n    return os.getcwd()\n\n\
            def via_pure_first(name: str) -> str:\n    return _pure_first() + name\n\n\
            if os.name:\n    def _either():\n        return 'x'\nelse:\n    def _either():\n        return os.getcwd()\n\n\
            def via_either(name: str) -> str:\n    return _either() + name\n\n\
            def _stamp(at=time.time()):\n    return at\n\n\
            def via_stamp(x: float) -> float:\n    return _stamp(x)\n\n\
            class Box:\n    def __init__(self, name: str):\n        self._name = _cwd() + name\n\n    def size(self) -> int:\n        return 1\n\n\
            class Reader:\n    def __init__(self):\n        self._n = 0\n\n    def where(self, name: str) -> str:\n        return _alias() + name\n\n    def size(self) -> int:\n        return 1\n";
        let (fns, classes) = exports("bound.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap().blocker.clone();
        let reads = |blocker: Option<String>, callee: &str| {
            blocker.is_some_and(|b| {
                b.starts_with(&format!("calls `{callee}`, which reads the environment ("))
                    && crate::lang::holds_state(&b)
                    && crate::lang::reads_outside_input(&b)
            })
        };
        // An alias, a definition under `if` or `try`, and the later of two definitions are what a
        // call reaches; when either branch may define it, a read in one of them counts.
        assert!(reads(get("via_alias"), "_cwd"), "{:?}", get("via_alias"));
        assert!(reads(get("via_if"), "_maybe"), "{:?}", get("via_if"));
        assert!(reads(get("via_try"), "_tried"), "{:?}", get("via_try"));
        assert!(
            reads(get("via_pure_first"), "_pure_first"),
            "{:?}",
            get("via_pure_first")
        );
        assert!(
            reads(get("via_either"), "_either"),
            "{:?}",
            get("via_either")
        );
        // A parameter that shadows the alias, a helper the module replaced, a definition replaced
        // by a pure one, and a clock read at definition time pass nothing on.
        assert_eq!(get("shadowed_alias"), None);
        assert_eq!(get("via_replaced"), None);
        assert_eq!(get("via_redefined"), None);
        assert_eq!(get("via_stamp"), None);
        // A class whose constructor, or a method whose body, calls such a helper stays too.
        let class = |name: &str| classes.iter().find(|c| c.name == name).unwrap();
        let boxed = class("Box").blocker.clone().unwrap_or_default();
        assert!(
            boxed.contains("calls `_cwd`, which reads the environment ("),
            "{boxed}"
        );
        let reader = class("Reader");
        let method = |name: &str| {
            reader
                .methods
                .iter()
                .find(|m| m.name == name)
                .unwrap()
                .blocker
                .clone()
        };
        assert!(reads(method("where"), "_cwd"), "{:?}", method("where"));
        assert_eq!(method("size"), None);
    }

    #[test]
    fn module_bindings_follow_every_assignment_form_and_imports() {
        let source = "import os\n\n\
            def _cwd():\n    return os.getcwd()\n\n\
            def _kept():\n    return os.getcwd()\n\n\
            _kept: object\n\n\
            def via_annotated(name: str) -> str:\n    return _kept() + name\n\n\
            _grouped = (_cwd)\n\n\
            def via_grouped(name: str) -> str:\n    return _grouped() + name\n\n\
            _chained = _other = _cwd\n\n\
            def via_chained(name: str) -> str:\n    return _chained() + name\n\n\
            def via_other(name: str) -> str:\n    return _other() + name\n\n\
            _left, _right = _cwd, str\n\n\
            def via_left(name: str) -> str:\n    return _left() + name\n\n\
            def via_right(name: str) -> str:\n    return _right(name)\n\n\
            def _swapped():\n    return os.getcwd()\n\n\
            _swapped, _zero = str, 0\n\n\
            def via_swapped(name: str) -> str:\n    return _swapped(name)\n\n\
            def _imported(name):\n    return os.getcwd() + name\n\n\
            from builtins import str as _imported\n\n\
            def via_imported(name: str) -> str:\n    return _imported(name)\n\n\
            def _maybe_imported(name):\n    return os.getcwd() + name\n\n\
            try:\n    from builtins import str as _maybe_imported\nexcept ImportError:\n    pass\n\n\
            def via_maybe_imported(name: str) -> str:\n    return _maybe_imported(name)\n\n\
            def label(name: str) -> str:\n    return name\n\n\
            if os.name:\n    def label(name: str) -> str:\n        return os.getcwd() + name\n";
        let (fns, _) = exports("forms.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap().blocker.clone();
        let reads = |name: &str, callee: &str| {
            let blocker = get(name);
            assert!(
                blocker.as_deref().is_some_and(
                    |b| b.starts_with(&format!("calls `{callee}`, which {MACHINE_READ}"))
                ),
                "{name}: {blocker:?}"
            );
        };
        // A bare annotation stores nothing; a grouped, chained or unpacked store passes the helper
        // on; an import that may not run leaves the helper reachable.
        reads("via_annotated", "_kept");
        reads("via_grouped", "_cwd");
        reads("via_chained", "_cwd");
        reads("via_other", "_cwd");
        reads("via_left", "_cwd");
        reads("via_maybe_imported", "_maybe_imported");
        // A tuple item that is no helper, a helper an unpacking replaced and one an import
        // replaced pass nothing on.
        assert_eq!(get("via_right"), None);
        assert_eq!(get("via_swapped"), None);
        assert_eq!(get("via_imported"), None);
        // An export redefined under `if` with a read of its own keeps that read.
        let label = get("label").unwrap_or_default();
        assert!(
            label.starts_with(MACHINE_READ) && label.contains("`os.getcwd`"),
            "{label}"
        );
    }

    #[test]
    fn logger_creation_uses_the_alias_at_initialization() {
        for (setup, warns) in [
            (
                "import logging as lg\nlog = lg.getLogger()\nlg = None",
                true,
            ),
            (
                "from logging import getLogger as gl\nlog = gl()\ngl = None",
                true,
            ),
            (
                "import project as lg\nlog = lg.getLogger()\nimport logging as lg",
                false,
            ),
            (
                "import logging as lg\nlog = lg.getLogger()\nimport project as log",
                false,
            ),
            (
                "import logging as lg\nlog = lg.getLogger()\nfrom project import api as log",
                false,
            ),
            (
                "import logging as lg\nlog = lg.getLogger()\nimport project as lg",
                true,
            ),
            (
                "import logging as lg\nlog = lg.getLogger()\nlog = Project()",
                false,
            ),
        ] {
            let source =
                format!("{setup}\ndef f(x: int) -> int:\n    log.info('x')\n    return x\n");
            let (fns, _) = exports("logger.py", &source);
            assert_eq!(
                fns[0]
                    .warnings
                    .iter()
                    .any(|w| w == super::super::effects::LOGS_THROUGH_LOGGING),
                warns,
                "{setup}"
            );
        }
    }

    #[test]
    fn imported_logging_and_warnings_names_are_ported_with_warnings() {
        use super::super::effects::{LOGS_THROUGH_LOGGING, PYTHON_WARNS};
        let source = "import logging as lg\nimport warnings as w\n\
            from logging import info, error as err\nfrom warnings import warn\n\
            from other import warning\n\n\
            log = lg.getLogger(__name__)\n\n\
            def aliased(n: int) -> int:\n    lg.warning('n')\n    return n\n\n\
            def via_logger(n: int) -> int:\n    log.debug('n')\n    return n\n\n\
            def by_name(n: int) -> int:\n    info('n')\n    err('n')\n    return n\n\n\
            def warns_aliased(n: int) -> int:\n    w.warn('old')\n    return n\n\n\
            def warns_by_name(n: int) -> int:\n    warn('old')\n    return n\n\n\
            def not_logging(n: int) -> int:\n    warning('n')\n    return n\n";
        let (fns, _) = exports("conf.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        for name in ["aliased", "via_logger", "by_name"] {
            assert_eq!(get(name).blocker, None, "{name}");
            assert_eq!(get(name).warnings, [LOGS_THROUGH_LOGGING], "{name}");
        }
        for name in ["warns_aliased", "warns_by_name"] {
            assert_eq!(get(name).blocker, None, "{name}");
            assert_eq!(get(name).warnings, [PYTHON_WARNS], "{name}");
        }
        assert!(get("not_logging").warnings.is_empty());
    }

    #[test]
    fn a_function_local_import_only_renames_names_inside_that_function() {
        use super::super::effects::{LOGS_THROUGH_LOGGING, PYTHON_WARNS};
        let source = "from warnings import warn\n\n\
            def module_level(n: int) -> int:\n    warn('old')\n    return n\n\n\
            def local_import(n: int) -> int:\n    from logging import warning as warn\n    warn('n')\n\
            \n    def inner() -> None:\n        warn('n')\n    return n\n\n\
            def after(n: int) -> int:\n    warn('old')\n    return n\n";
        let (fns, _) = exports("conf.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        assert_eq!(get("module_level").warnings, [PYTHON_WARNS]);
        assert_eq!(get("local_import").warnings, [LOGS_THROUGH_LOGGING]);
        assert_eq!(get("after").warnings, [PYTHON_WARNS]);
        let nested = "def outer(n: int) -> int:\n    def inner() -> None:\n        \
            import warnings as w\n        w.warn('old')\n    inner()\n    return n\n";
        let (fns, _) = exports("conf.py", nested);
        assert_eq!(fns[0].warnings, [PYTHON_WARNS]);
    }

    #[test]
    fn a_nested_import_replaces_the_outer_name_only_inside_the_nested_function() {
        use super::super::effects::{LOGS_THROUGH_LOGGING, PYTHON_WARNS};
        let source = "from warnings import warn\nimport warnings as w\n\n\
            def a(n: int) -> int:\n    def inner() -> None:\n        \
            from logging import warn\n        warn('x')\n    inner()\n    return n\n\n\
            def b(n: int) -> int:\n    def inner() -> None:\n        import foo as w\n        \
            w.warn()\n    inner()\n    return n\n\n\
            def c(n: int) -> int:\n    warn('old')\n    def inner() -> None:\n        \
            from logging import warn\n        warn('x')\n    return n\n";
        let (fns, _) = exports("conf.py", source);
        let get = |name: &str| fns.iter().find(|f| f.name == name).unwrap();
        assert_eq!(get("a").warnings, [LOGS_THROUGH_LOGGING]);
        assert!(get("b").warnings.is_empty());
        assert_eq!(get("c").warnings, [PYTHON_WARNS, LOGS_THROUGH_LOGGING]);
    }

    #[test]
    fn plain_nested_import_does_not_hide_closed_over_logger_use() {
        use super::super::effects::LOGS_THROUGH_LOGGING;
        let source = "def f():\n    import logging\n    log = logging.getLogger()\n\
            \n    def inner():\n        import json\n        log.info('x')\n\
            \n    inner()\n";
        let (fns, _) = exports("conf.py", source);
        assert_eq!(fns[0].warnings, [LOGS_THROUGH_LOGGING]);
    }

    #[test]
    fn plain_nested_import_shadows_an_inherited_alias() {
        let source = "def f():\n    import logging as json\n\
            \n    def inner():\n        import json\n        json.info('not logging')\n";
        let (fns, _) = exports("conf.py", source);
        assert!(fns[0].warnings.is_empty());
    }

    #[test]
    fn a_commented_out_logging_import_does_not_count() {
        let source = "# import logging as lg\n'''\nimport warnings as w\n'''\n\n\
            def f(n: int) -> int:\n    lg.warning('n')\n    w.warn('n')\n    return n\n";
        let (fns, _) = exports("conf.py", source);
        assert!(fns[0].warnings.is_empty());
    }

    #[test]
    fn dotted_imports_do_not_hide_type_aliases_named_like_module_parts() {
        let source = "from typing import TypeAlias\n\
                      import collections.abc\n\
                      from xml.etree import ElementTree\n\
                      abc: TypeAlias = list[int]\n\
                      etree: TypeAlias = dict[str, int]\n\
                      def row(x: abc, node: etree) -> abc:\n    return x\n";
        let (fns, _) = exports("m.py", source);
        let row = fns.iter().find(|f| f.name == "row").unwrap();
        assert_eq!(row.params[0].ts_type, "int[]");
        assert_eq!(row.params[1].ts_type, "Record<string, int>");
        assert_eq!(row.returns, "int[]");
    }

    #[test]
    fn follows_quoted_requirements_includes() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rust-anything-python-quoted-include-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("requirements.txt");
        std::fs::write(
            &path,
            concat!(
                "# skipped\\\n-r \\\r\n\"local deps.txt\" # pins\n",
                "--requirement='extra deps.txt'\n",
                "-r \"more#deps.txt\"\t# additional pins\n",
                "-r \"adjacent\"deps.txt\n",
            ),
        )
        .unwrap();
        std::fs::write(dir.join("local deps.txt"), "requests>=2.32\n").unwrap();
        std::fs::write(dir.join("extra deps.txt"), "httpx>=0.25\n").unwrap();
        std::fs::write(dir.join("more#deps.txt"), "click>=8\n").unwrap();
        std::fs::write(dir.join("adjacentdeps.txt"), "rich>=13\n").unwrap();
        #[cfg(unix)]
        {
            use std::io::Write;
            writeln!(
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap(),
                r#"-r "escaped\"quote.txt""#
            )
            .unwrap();
            std::fs::write(dir.join("escaped\"quote.txt"), "tox>=4\n").unwrap();
        }
        let mut deps = Vec::new();
        requirements_from(
            &dir.canonicalize().unwrap(),
            &path,
            &mut deps,
            &mut BTreeSet::new(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        let mut expected = vec!["requests", "httpx", "click", "rich"];
        if cfg!(unix) {
            expected.push("tox");
        }
        assert_eq!(deps, expected);
    }

    #[test]
    fn read_package_deduplicates_deps_across_manifests() {
        let dir = crate::app::temp_dir("py-dedup-deps").unwrap();
        std::fs::write(
            dir.join("pyproject.toml"),
            "[project]\nname = \"demo\"\ndependencies = [\"requests>=2.32\", \"httpx\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("requirements.txt"),
            "Requests>=2.31\nclick>=8\nhttpx>=0.27\n",
        )
        .unwrap();

        let pkg = read_package(&dir, "");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(pkg.name, "demo");
        assert_eq!(pkg.deps, vec!["requests", "httpx", "click"]);
    }

    #[test]
    fn a_trailing_backslash_at_the_end_of_requirements_drops_nothing() {
        let root = crate::app::temp_dir("requirements-backslash").unwrap();
        for text in [
            "flask\nrequests \\",
            "flask\nrequests \\\n",
            "flask\nreq\\\nuests\\",
        ] {
            std::fs::write(root.join("requirements.txt"), text).unwrap();
            assert_eq!(
                read_package(&root, "").deps,
                ["flask", "requests"],
                "{text:?}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn setup_cfg_reads_install_requires_from_files() {
        let root = crate::app::temp_dir("setup-cfg-file").unwrap();
        std::fs::write(root.join("base.txt"), "requests>=2\n# note\nflask\n").unwrap();
        std::fs::write(root.join("more.txt"), "click\n").unwrap();
        for (value, deps) in [
            ("file: base.txt", &["requests", "flask"][..]),
            ("file: base.txt, more.txt", &["requests", "flask", "click"]),
            (
                "file: base.txt,\n    more.txt",
                &["requests", "flask", "click"],
            ),
            ("file: missing.txt", &[]),
        ] {
            std::fs::write(
                root.join("setup.cfg"),
                format!("[options]\ninstall_requires = {value}\n"),
            )
            .unwrap();
            assert_eq!(read_package(&root, "").deps, deps, "{value}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bracket_in_a_literal_string_does_not_split_the_hint() {
        assert_eq!(to_ts_type(r#"Literal["["] | None"#), "'[' | undefined");
        assert_eq!(
            to_ts_type(r#"Optional[Literal["]", ","]]"#),
            "']' | ',' | undefined"
        );
        assert_eq!(
            to_ts_type(r#"dict[str, Literal["(", ")"]]"#),
            "Record<string, '(' | ')'>"
        );
        assert_eq!(to_ts_type("\"int\" | \"str\""), "int | string");
    }
}
