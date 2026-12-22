//! C: build folders, `#include`s, risks, and exported functions whose signatures a drop-in
//! `extern "C"` replacement can take over: scalars and `const char *` in, scalars out.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use tree_sitter::Node;

use super::syntax::{self, named_children, text};
use crate::risks::Risk;
use crate::ts::deps::CrateMatch;
use crate::ts::discover::{FileKind, Package, SourceFile, Workspace};
use crate::ts::exports::{ExportedFn, Param};
use crate::ts::scan::{FileFacts, Import};

fn language() -> tree_sitter::Language {
    tree_sitter_c::LANGUAGE.into()
}

pub(crate) const SKIP_DIRS: &[&str] = &[
    "build",
    "dist",
    "target",
    "vendor",
    "third_party",
    "external",
    "fixtures",
    "examples",
    "docs",
    // CMake's compiler probes (`CMakeFiles/<version>/CompilerIdC/CMakeCCompilerId.c`) in a build
    // folder of any name.
    "CMakeFiles",
];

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
        if matches!(
            name,
            "Makefile" | "GNUmakefile" | "makefile" | "CMakeLists.txt" | "meson.build"
        ) {
            let dir = rel
                .rsplit_once('/')
                .map_or(String::new(), |(d, _)| d.to_string());
            if !manifests.contains(&dir) {
                manifests.push(dir);
            }
        } else if name.ends_with(".c") || name.ends_with(".h") {
            let is_test = name.starts_with("test_")
                || name.ends_with("_test.c")
                || rel.split('/').any(|p| matches!(p, "tests" | "test"));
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
        .map(|dir| Package {
            name: if dir.is_empty() {
                root.file_name()
                    .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned())
            } else {
                dir.clone()
            },
            src_root: if root.join(dir).join("src").is_dir() {
                join(dir, "src")
            } else {
                dir.clone()
            },
            dir: dir.clone(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            namespaces: Vec::new(),
        })
        .collect();
    if !packages.iter().any(|p| p.dir.is_empty()) {
        packages.push(Package {
            name: root
                .file_name()
                .map_or_else(|| "root".into(), |n| n.to_string_lossy().into_owned()),
            dir: String::new(),
            src_root: if root.join("src").is_dir() {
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
    // A header with an implementation file is that file's interface: one unit, not two.
    let stems: std::collections::HashSet<String> = files
        .iter()
        .filter_map(|(f, _)| f.strip_suffix(".c"))
        .map(|f| f.rsplit('/').next().unwrap_or(f).to_string())
        .collect();
    files.retain(|(f, _)| {
        f.strip_suffix(".h")
            .is_none_or(|h| !stems.contains(h.rsplit('/').next().unwrap_or(h)))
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

pub fn scan(source: &str) -> FileFacts {
    let mut facts = FileFacts {
        loc: syntax::loc(source, crate::lang::Lang::C),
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
        "preproc_include" => {
            if let Some(path) = node.child_by_field_name("path") {
                let raw = text(path, source);
                // `"local.h"` is part of the project; `<stdio.h>` is the system's.
                let spec = if raw.starts_with('"') {
                    raw.trim_matches('"').to_string()
                } else {
                    format!("<{}>", raw.trim_matches(|c| c == '<' || c == '>'))
                };
                facts.imports.push(Import {
                    specifier: spec,
                    type_only: false,
                    dynamic: false,
                });
            }
        }
        "pointer_expression" | "pointer_declarator" => add(&mut facts, Risk::Pointers, node),
        "call_expression" => {
            let callee = node
                .child_by_field_name("function")
                .map_or("", |f| text(f, source));
            match callee {
                "malloc" | "calloc" | "realloc" | "free" | "memcpy" | "memmove" => {
                    add(&mut facts, Risk::Pointers, node)
                }
                "strlen" | "strcpy" | "strncpy" | "strcat" | "strcmp" | "strchr" | "strstr"
                | "sprintf" | "snprintf" => {
                    add(&mut facts, Risk::StringOffsets, node);
                }
                "pthread_create" | "pthread_mutex_lock" | "atomic_fetch_add" => {
                    add(&mut facts, Risk::Concurrency, node)
                }
                "setjmp" | "longjmp" | "signal" | "exit" | "abort" => {
                    add(&mut facts, Risk::Exceptions, node)
                }
                _ => {}
            }
        }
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
        "cast_expression" => {
            add(&mut facts, Risk::IntegerSemantics, node);
            let value = node.child_by_field_name("value");
            let ty = node
                .child_by_field_name("type")
                .map_or("", |t| text(t, source));
            if ty.contains('*') && value.is_some_and(|v| v.kind() == "number_literal") {
                add(&mut facts, Risk::PlatformSpecific, node);
            }
        }
        "gnu_asm_expression" | "bitfield_clause" | "ms_declspec_modifier" => {
            add(&mut facts, Risk::PlatformSpecific, node)
        }
        "type_qualifier" if text(node, source) == "volatile" => {
            add(&mut facts, Risk::PlatformSpecific, node)
        }
        "attribute_specifier" | "attribute_declaration"
            if ["packed", "aligned", "section", "interrupt", "naked"]
                .iter()
                .any(|a| text(node, source).contains(a)) =>
        {
            add(&mut facts, Risk::PlatformSpecific, node)
        }
        "preproc_call"
            if text(node, source).trim_start().starts_with("#pragma")
                && text(node, source).contains("pack") =>
        {
            add(&mut facts, Risk::PlatformSpecific, node)
        }
        "null" => add(&mut facts, Risk::NullReferences, node),
        "preproc_function_def" => add(&mut facts, Risk::Reflection, node),
        "for_statement" | "while_statement" | "do_statement" => facts.loops += 1,
        _ => {}
    });
    facts
}

/// `#include "x.h"`: the header relative to the including file or the project's include folders,
/// then the `.c` file beside it, so the unit graph follows implementations.
pub fn resolve(from: &str, spec: &str, index: &HashMap<&str, usize>) -> super::Resolution {
    if spec.starts_with('<') {
        // The C standard library is part of every platform; other system headers are libraries.
        return match lookup(spec) {
            Some(m) if m.crates == "std" => super::Resolution::Stdlib,
            _ if STANDARD_HEADERS.contains(&spec) => super::Resolution::Stdlib,
            _ => super::Resolution::External(spec.to_string()),
        };
    }
    let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
    let mut candidates = vec![
        join(dir, spec),
        spec.to_string(),
        join("include", spec),
        join("src", spec),
    ];
    if let Some((first, rest)) = spec.split_once('/') {
        let prefix = format!("{first}/");
        if !index.keys().any(|k| k.starts_with(&prefix)) {
            candidates.push(rest.to_string());
        }
    }
    for header in candidates.iter().filter_map(|c| normalize(c)) {
        let implementation = header.strip_suffix(".h").map(|stem| format!("{stem}.c"));
        if let Some(i) = implementation
            .as_deref()
            .and_then(|c| index.get(c))
            .or_else(|| index.get(header.as_str()))
        {
            return super::Resolution::File(*i);
        }
    }
    super::Resolution::Unresolved
}

/// CPU-architecture folders: code there is written for one target (assembly, intrinsics,
/// feature detection), so a recording on this machine cannot vouch for it.
const ARCH_DIRS: &[&str] = &[
    "x86",
    "x86_64",
    "i386",
    "amd64",
    "arm",
    "arm64",
    "aarch64",
    "ppc",
    "powerpc",
    "mips",
    "loongarch",
    "riscv",
    "sparc",
    "s390",
    "alpha",
    "sh4",
    "avr32",
    "bfin",
];

pub fn in_arch_dir(path: &str) -> bool {
    path.rsplit_once('/')
        .is_some_and(|(dir, _)| dir.split('/').any(|seg| ARCH_DIRS.contains(&seg)))
}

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

pub const STANDARD_HEADERS: &[&str] = &[
    "<stdio.h>",
    "<stdlib.h>",
    "<string.h>",
    "<math.h>",
    "<ctype.h>",
    "<stdint.h>",
    "<stdbool.h>",
    "<stddef.h>",
    "<limits.h>",
    "<errno.h>",
    "<assert.h>",
    "<float.h>",
    "<stdarg.h>",
    "<time.h>",
    "<inttypes.h>",
    "<wchar.h>",
    "<locale.h>",
    "<signal.h>",
    "<setjmp.h>",
    "<iso646.h>",
    "<uchar.h>",
    "<wctype.h>",
];

/// Rust counterparts of common C libraries, by header.
pub fn lookup(header: &str) -> Option<CrateMatch> {
    crate::crates::find("c", header)
}

// ---- exports ---------------------------------------------------------------------------------

/// A C scalar type: (dialect type, Rust type in the port, Rust type at the C ABI, ctypes name).
pub fn scalar(c: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    let spellings = spellings(c);
    Some(match spellings.first()?.as_str() {
        "int" | "signed int" | "signed" => ("int", "i32", "std::ffi::c_int", "c_int"),
        "unsigned" | "unsigned int" => ("int", "u32", "std::ffi::c_uint", "c_uint"),
        "short" | "short int" | "signed short" => ("int", "i16", "std::ffi::c_short", "c_short"),
        "unsigned short" | "unsigned short int" => ("int", "u16", "std::ffi::c_ushort", "c_ushort"),
        "long" | "long int" | "signed long" => ("int", "i64", "std::ffi::c_long", "c_long"),
        "unsigned long" | "unsigned long int" => ("int", "u64", "std::ffi::c_ulong", "c_ulong"),
        "long long" | "long long int" | "signed long long" => {
            ("int", "i64", "std::ffi::c_longlong", "c_longlong")
        }
        "unsigned long long" | "unsigned long long int" => {
            ("int", "u64", "std::ffi::c_ulonglong", "c_ulonglong")
        }
        "char" => ("int", "i8", "std::ffi::c_char", "c_byte"),
        "signed char" => ("int", "i8", "std::ffi::c_schar", "c_byte"),
        "unsigned char" => ("int", "u8", "std::ffi::c_uchar", "c_ubyte"),
        "int8_t" => ("int", "i8", "i8", "c_int8"),
        "int16_t" => ("int", "i16", "i16", "c_int16"),
        "int32_t" => ("int", "i32", "i32", "c_int32"),
        "int64_t" => ("int", "i64", "i64", "c_int64"),
        "uint8_t" => ("int", "u8", "u8", "c_uint8"),
        "uint16_t" => ("int", "u16", "u16", "c_uint16"),
        "uint32_t" => ("int", "u32", "u32", "c_uint32"),
        "uint64_t" => ("int", "u64", "u64", "c_uint64"),
        "size_t" => ("int", "usize", "usize", "c_size_t"),
        "ssize_t" | "ptrdiff_t" | "intptr_t" => ("int", "isize", "isize", "c_ssize_t"),
        "uintptr_t" => ("int", "usize", "usize", "c_size_t"),
        "float" => ("number", "f32", "f32", "c_float"),
        "double" => ("number", "f64", "f64", "c_double"),
        "bool" | "_Bool" => ("boolean", "bool", "bool", "c_bool"),
        "void" => ("void", "()", "()", "None"),
        _ => return spellings[1..].iter().find_map(|spelling| scalar(spelling)),
    })
}

/// The spellings of one C type worth trying, in order: C allows the integer specifiers in any
/// order (`long unsigned int`), and `int` is implied (`signed long int` is `signed long`).
fn spellings(c: &str) -> Vec<String> {
    let mut words: Vec<&str> = c
        .split_whitespace()
        .filter(|w| !QUALIFIERS.contains(w))
        .collect();
    // Sign, then size, then the base type: the order the table's own spellings use.
    let rank = |w: &str| match w {
        "signed" | "unsigned" => 0,
        "short" | "long" => 1,
        "int" | "char" | "double" | "float" | "void" | "_Bool" | "bool" => 2,
        _ => 3,
    };
    words.sort_by_key(|w| rank(w));
    let sorted = words.join(" ");
    let mut out = vec![sorted.clone()];
    if let Some(without_int) = sorted.strip_suffix(" int").filter(|rest| !rest.is_empty()) {
        out.push(without_int.to_string());
    }
    out
}

/// The C type of a declarator: base type plus pointers (`const char *`), and the name.
fn declared(node: Node, base: &str, source: &str) -> (String, Option<String>) {
    let mut ty = base.to_string();
    let mut current = Some(node);
    let mut name = None;
    while let Some(n) = current {
        match n.kind() {
            "pointer_declarator" | "abstract_pointer_declarator" => {
                ty.push('*');
                current = n.child_by_field_name("declarator");
            }
            "identifier" => {
                name = Some(text(n, source).to_string());
                current = None;
            }
            "array_declarator" | "abstract_array_declarator" => {
                ty.push_str("[]");
                current = n.child_by_field_name("declarator");
            }
            "function_declarator" => {
                ty.push_str("(fn)");
                current = n.child_by_field_name("declarator");
            }
            // `int (*)(int)` and `int (int)`.
            "abstract_function_declarator" => {
                current = n.child_by_field_name("declarator");
                if current.is_some() || !names_one_word(n, source) {
                    ty.push_str("(fn)");
                }
            }
            // `int (*p)` is `int *p`.
            _ => current = inner_declarator(n),
        }
    }
    (ty, name)
}

/// Whether an abstract function declarator is `(n)`: one bare name. `int (n)` declares an `n`, and
/// the grammar cannot tell it from a function that takes an `n`.
fn names_one_word(decl: Node, source: &str) -> bool {
    let params: Vec<Node> = decl
        .child_by_field_name("parameters")
        .map(named_children)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.kind() != "comment")
        .collect();
    let [only] = params.as_slice() else {
        return false;
    };
    let mut parts = named_children(*only);
    // `(__attribute__((unused)) n)` and `(n [[maybe_unused]])` still name one word.
    parts.retain(|p| {
        !matches!(p.kind(), "attribute_specifier" | "attribute_declaration")
            || !keeps_type(text(*p, source))
    });
    parts.len() == 1 && parts[0].kind() == "type_identifier"
}

/// Whether no attribute in `__attribute__((unused))` or `[[gnu::unused]]` can change the type it
/// is on. One that is not known here may (`vector_size`, `mode`).
fn keeps_type(attributes: &str) -> bool {
    let mut names = attributes
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map(|name| name.trim_matches('_'))
        .filter(|name| !matches!(*name, "" | "attribute" | "gnu" | "clang"))
        .peekable();
    names.peek().is_some()
        && names.all(|name| matches!(name, "unused" | "maybe_unused" | "deprecated"))
}

/// The text of a declaration's type specifiers and qualifiers (`const unsigned long`).
fn base_type(node: Node, source: &str) -> String {
    let mut parts = Vec::new();
    for child in named_children(node) {
        match child.kind() {
            "type_qualifier"
            | "primitive_type"
            | "sized_type_specifier"
            | "type_identifier"
            | "struct_specifier"
            | "enum_specifier"
            | "union_specifier" => parts.push(text(child, source).to_string()),
            _ => {}
        }
    }
    parts.join(" ")
}

thread_local! {
    static TYPEDEFS: std::cell::RefCell<HashMap<String, String>> =
        std::cell::RefCell::new(HashMap::new());
    static STRUCTS: std::cell::RefCell<HashMap<String, Fields>> =
        std::cell::RefCell::new(HashMap::new());
    /// Types the project defines in a way the bridge cannot copy honestly (a packed layout, or
    /// one name with two different definitions), with the reason a parameter gets.
    static REFUSED: std::cell::RefCell<HashMap<String, String>> =
        std::cell::RefCell::new(HashMap::new());
}

/// A struct's fields in order, as `(C scalar type, name)`.
type Fields = Vec<(String, String)>;

/// The project's `typedef`s of scalars and enums (`typedef uint32_t AVAdler;`), by name, as the
/// C scalar each one stands for.
pub fn typedefs(root: &Path) -> HashMap<String, String> {
    project_types(root).0
}

/// The project's scalar typedefs (see `typedefs`), and its structs whose fields are all scalars
/// (`typedef struct AVRational { int num, den; } AVRational;`), by the name a declaration uses
/// (`AVRational`, `struct AVRational`).
fn project_types(
    root: &Path,
) -> (
    HashMap<String, String>,
    HashMap<String, Fields>,
    HashMap<String, String>,
) {
    let files: Vec<PathBuf> = crate::walk::builder(root)
        .require_git(false)
        .build()
        .flatten()
        .map(ignore::DirEntry::into_path)
        .filter(|p| p.extension().is_some_and(|e| e == "h" || e == "c"))
        .collect();
    // Parse in parallel; fold the files in walk order, so a name defined twice resolves as it did
    // one file at a time.
    let parsed = crate::analyze::par_map(&files, 8 << 20, |path| {
        let source = std::fs::read_to_string(path).ok()?;
        let tree = syntax::parse(&language(), &source)?;
        let (mut raw, mut bodies, mut aliases, mut refused) = Default::default();
        collect_typedefs_in(tree.root_node(), &source, &mut raw);
        let opaque = collect_structs(
            tree.root_node(),
            &source,
            &mut bodies,
            &mut aliases,
            &mut refused,
        );
        Some((raw, bodies, aliases, opaque, refused))
    });
    let mut raw = HashMap::new();
    let mut bodies = HashMap::new();
    let mut aliases = HashMap::new();
    let mut refused: HashMap<String, String> = HashMap::new();
    for (r, b, a, opaque, reasons) in parsed.into_iter().flatten() {
        raw.extend(r);
        for (name, fields) in b {
            merge_layout(&mut bodies, &mut refused, name, fields);
        }
        aliases.extend(a);
        for name in opaque {
            bodies.remove(&name);
        }
        for (name, why) in reasons {
            bodies.remove(&name);
            refused.entry(name).or_insert(why);
        }
    }
    let mut out = HashMap::new();
    for name in raw.keys() {
        let mut ty = raw[name].clone();
        for _ in 0..8 {
            match raw.get(&ty) {
                Some(next) => ty = next.clone(),
                None => break,
            }
        }
        if scalar(&ty).is_some() {
            out.insert(name.clone(), ty);
        }
    }
    let field_type = |ty: &str| -> Option<String> {
        let bare = ty
            .split_whitespace()
            .filter(|w| *w != "const")
            .collect::<Vec<_>>()
            .join(" ");
        let resolved = out.get(&bare).cloned().unwrap_or(bare);
        scalar(&resolved)
            .is_some_and(|(d, ..)| d != "void")
            .then_some(resolved)
    };
    let mut structs: HashMap<String, Fields> = bodies
        .into_iter()
        .filter_map(|(name, fields): (String, Fields)| {
            let fields = fields
                .into_iter()
                .map(|(ty, field)| Some((field_type(&ty)?, field)))
                .collect::<Option<Fields>>()?;
            Some((name, fields))
        })
        .collect();
    for (name, target) in aliases {
        if let Some(why) = refused.get(&target).cloned() {
            structs.remove(&name);
            refused.insert(name, why);
        } else if let Some(fields) = structs.get(&target).cloned() {
            structs.entry(name).or_insert(fields);
        }
    }
    (out, structs, refused)
}

#[cfg(test)]
fn collect_typedefs(source: &str, out: &mut HashMap<String, String>) {
    if let Some(tree) = syntax::parse(&language(), source) {
        collect_typedefs_in(tree.root_node(), source, out);
    }
}

fn collect_typedefs_in(root: Node, source: &str, out: &mut HashMap<String, String>) {
    syntax::walk(root, |node| {
        if node.kind() != "type_definition" {
            return;
        }
        let Some(ty) = node.child_by_field_name("type") else {
            return;
        };
        let underlying = match ty.kind() {
            "enum_specifier" => "int".to_string(),
            "primitive_type" | "sized_type_specifier" | "type_identifier" => text(ty, source)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            _ => return,
        };
        let mut cursor = node.walk();
        for decl in node.children_by_field_name("declarator", &mut cursor) {
            if decl.kind() == "type_identifier" {
                out.insert(text(decl, source).to_string(), underlying.clone());
            }
        }
    });
}

/// The fields of a struct definition as written, when each is a plain named field (no
/// pointer, array, bit-field or nested definition).
fn struct_fields(spec: Node, source: &str) -> Option<Fields> {
    let body = spec.child_by_field_name("body")?;
    let mut fields = Vec::new();
    for field in named_children(body) {
        match field.kind() {
            "comment" => continue,
            "field_declaration" => {}
            _ => return None,
        }
        if named_children(field)
            .iter()
            .any(|c| c.kind() == "bitfield_clause")
        {
            return None;
        }
        let ty = field.child_by_field_name("type")?;
        if !matches!(
            ty.kind(),
            "primitive_type" | "sized_type_specifier" | "type_identifier"
        ) {
            return None;
        }
        let ty = base_type(field, source);
        let mut cursor = field.walk();
        let names: Vec<Node> = field
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        if names.is_empty() {
            return None;
        }
        for name in names {
            if name.kind() != "field_identifier" {
                return None;
            }
            fields.push((ty.clone(), text(name, source).to_string()));
        }
    }
    (!fields.is_empty()).then_some(fields)
}

/// Detect shadowed tags within one file before reducing the project by name.
fn merge_layout(
    bodies: &mut HashMap<String, Fields>,
    refused: &mut HashMap<String, String>,
    name: String,
    fields: Fields,
) {
    if refused.contains_key(&name) {
        return;
    }
    match bodies.get(&name) {
        // Two declarations that define the same name with different fields: the unit may
        // include either one, so neither layout is safe to generate.
        Some(old) if *old != fields => {
            refused.insert(
                name.clone(),
                format!(
                    "`{name}` is defined twice in this project with different fields: \
                             the port cannot tell which C layout the unit uses"
                ),
            );
            bodies.remove(&name);
        }
        Some(_) => {}
        None => {
            bodies.insert(name, fields);
        }
    }
}

/// Struct definitions (`struct Tag { ... }`, `typedef struct { ... } Name;`) and typedefs of
/// structs defined elsewhere (`typedef struct Tag Name;`, kept in `aliases`).
fn collect_structs(
    root: Node,
    source: &str,
    bodies: &mut HashMap<String, Fields>,
    aliases: &mut HashMap<String, String>,
    refused: &mut HashMap<String, String>,
) -> Vec<String> {
    let mut opaque = Vec::new();
    let packed = pragma_pack_ranges(source);
    syntax::walk(root, |node| match node.kind() {
        "struct_specifier" if node.child_by_field_name("body").is_some() => {
            if let Some(tag) = node.child_by_field_name("name") {
                let name = format!("struct {}", text(tag, source));
                if is_packed(node, source, &packed) {
                    refuse_packed(refused, &name);
                    opaque.push(name);
                    return;
                }
                match struct_fields(node, source) {
                    Some(fields) => {
                        merge_layout(bodies, refused, name, fields);
                    }
                    None => opaque.push(name),
                }
            }
        }
        "type_definition" => {
            let (Some(declarator), Some(ty)) = (
                node.child_by_field_name("declarator"),
                node.child_by_field_name("type"),
            ) else {
                return;
            };
            if declarator.kind() != "type_identifier" || ty.kind() != "struct_specifier" {
                return;
            }
            let name = text(declarator, source).to_string();
            if let Some(tag) = ty.child_by_field_name("name") {
                aliases.insert(name.clone(), format!("struct {}", text(tag, source)));
            }
            if ty.child_by_field_name("body").is_some() {
                if is_packed(node, source, &packed) || is_packed(ty, source, &packed) {
                    refuse_packed(refused, &name);
                    opaque.push(name);
                    return;
                }
                match struct_fields(ty, source) {
                    Some(fields) => {
                        merge_layout(bodies, refused, name, fields);
                    }
                    None => opaque.push(name),
                }
            }
        }
        _ => {}
    });
    for name in &opaque {
        bodies.remove(name);
    }
    opaque
}

/// Whether a record's layout is packed, either by an enclosing `#pragma pack` or by an
/// `__attribute__((packed))` written on the definition or its declaration.
fn is_packed(node: Node, source: &str, ranges: &[(usize, usize)]) -> bool {
    if ranges
        .iter()
        .any(|&(from, to)| node.start_byte() >= from && node.start_byte() < to)
    {
        return true;
    }
    let mut current = Some(node);
    for _ in 0..3 {
        let Some(n) = current else { break };
        if n.kind() == "translation_unit" || n.kind() == "compound_statement" {
            break;
        }
        let written = text(n, source);
        if written.contains("__attribute__") && written.contains("packed") {
            return true;
        }
        current = n.parent();
    }
    false
}

fn refuse_packed(refused: &mut HashMap<String, String>, name: &str) {
    refused.insert(
        name.to_string(),
        format!("`{name}` is a packed struct: the port cannot promise its C layout"),
    );
}

/// A branch can leave several possible pack stacks. Share push history so nested
/// conditionals cost linear space. A pop from an ambiguous stack must stay conservative.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum PackStack {
    #[default]
    Empty,
    Saved(usize),
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct Packing {
    packed: bool,
    stack: PackStack,
}

impl Packing {
    fn join(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(left), Some(right)) => Some(Self {
                packed: left.packed || right.packed,
                stack: if left.stack == right.stack {
                    left.stack
                } else {
                    PackStack::Unknown
                },
            }),
            _ => a.or(b),
        }
    }

    fn apply(&mut self, inner: &str, saved: &mut Vec<Self>) {
        let mut args = inner.split(',').map(str::trim);
        let limit = |n: &str| !matches!(n, "" | "0" | "8");
        match args.next().unwrap_or_default() {
            "push" => {
                saved.push(*self);
                self.stack = PackStack::Saved(saved.len() - 1);
                if let Some(n) = args.next_back() {
                    self.packed = limit(n);
                }
            }
            "pop" => {
                match self.stack {
                    PackStack::Saved(i) => *self = saved[i],
                    PackStack::Empty => {}
                    PackStack::Unknown => self.packed = true,
                }
                if let Some(n) = args.next_back() {
                    if n.parse::<usize>().is_ok() {
                        self.packed = limit(n);
                    } else {
                        self.stack = PackStack::Unknown;
                        self.packed = true;
                    }
                }
            }
            n => self.packed = limit(n),
        }
    }
}

struct PackBranch {
    // None means that no execution reaches this alternative.
    remaining: Option<Packing>,
    completed: Option<Packing>,
}

/// Byte ranges where any feasible build can give a record a packed layout.
fn pragma_pack_ranges(source: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut active = Some(Packing::default());
    let mut saved = Vec::new();
    let mut branches: Vec<PackBranch> = Vec::new();
    let mut start = None;
    let mut offset = 0;
    // C splices physical lines before recognizing comments and directives. Keep
    // the original byte ends for tree-sitter even when a macro spans many lines.
    let mut logical = String::with_capacity(source.len());
    let mut ends = Vec::new();
    let mut pos = 0;
    for line in source.split_inclusive('\n') {
        pos += line.len();
        if let Some(part) = line
            .strip_suffix("\\\r\n")
            .or_else(|| line.strip_suffix("\\\n"))
        {
            logical.push_str(part);
        } else {
            logical.push_str(line);
            ends.push(pos);
        }
    }
    let code = super::effects::blank(super::Lang::C, &logical);
    for (line, end) in code
        .split_inclusive('\n')
        .zip(ends.into_iter().chain([source.len()]))
    {
        let Some(directive) = line.trim_start().strip_prefix('#') else {
            offset = end;
            continue;
        };
        let directive = directive.trim_start();
        let (kind, expr) = directive.split_at(
            directive
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(directive.len()),
        );
        let condition = match (kind, expr.trim()) {
            ("if" | "elif", "0" | "(0)") => Some(false),
            ("if" | "elif", "1" | "(1)") | ("else", _) => Some(true),
            _ => None,
        };
        match kind {
            "if" | "ifdef" | "ifndef" => {
                branches.push(PackBranch {
                    remaining: active.filter(|_| condition != Some(true)),
                    completed: None,
                });
                active = active.filter(|_| condition != Some(false));
            }
            "elif" | "elifdef" | "elifndef" | "else" => {
                if let Some(frame) = branches.last_mut() {
                    frame.completed = Packing::join(frame.completed, active);
                    active = frame.remaining.filter(|_| condition != Some(false));
                    if condition == Some(true) {
                        frame.remaining = None;
                    }
                }
            }
            "endif" => {
                if let Some(frame) = branches.pop() {
                    active = Packing::join(active, Packing::join(frame.completed, frame.remaining));
                }
            }
            "pragma" => {
                if let Some(state) = active.as_mut()
                    && let Some((inner, _)) = expr
                        .trim_start()
                        .strip_prefix("pack")
                        .and_then(|s| s.trim_start().strip_prefix('('))
                        .and_then(|s| s.split_once(')'))
                {
                    state.apply(inner.trim(), &mut saved);
                }
            }
            _ => {}
        }
        if let Some(state) = active {
            if state.packed {
                start.get_or_insert(end);
            } else if let Some(from) = start.take() {
                ranges.push((from, offset));
            }
        }
        offset = end;
    }
    if let Some(from) = start {
        ranges.push((from, source.len()));
    }
    ranges
}

/// Makes `exports` read these typedefs and structs on this thread, for the project `root` it is
/// looking at.
pub fn use_typedefs(root: &Path) {
    let (scalars, structs, refused) = project_types(root);
    TYPEDEFS.with(|t| *t.borrow_mut() = scalars);
    STRUCTS.with(|t| *t.borrow_mut() = structs);
    REFUSED.with(|r| *r.borrow_mut() = refused);
}

/// The dialect type of a struct passed by value whose fields are all scalars:
/// `struct:<C name>:<C type> <field>,...` (`struct:AVRational:int num,int den`).
fn struct_type(c_type: &str) -> Option<String> {
    if c_type.contains('*') || c_type.contains("[]") || c_type.contains("(fn)") {
        return None;
    }
    let bare = c_type
        .split_whitespace()
        .filter(|w| *w != "const")
        .collect::<Vec<_>>()
        .join(" ");
    let fields = STRUCTS.with(|s| s.borrow().get(&bare).cloned())?;
    let fields: Vec<String> = fields.iter().map(|(t, n)| format!("{t} {n}")).collect();
    Some(format!("struct:{bare}:{}", fields.join(",")))
}

/// Type qualifiers that do not change the type: `volatile unsigned char *` is a `char *` buffer.
const QUALIFIERS: [&str; 3] = ["const", "volatile", "restrict"];

fn without_qualifiers(base: &str) -> String {
    base.split_whitespace()
        .filter(|w| !QUALIFIERS.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_trailing_ptr_qualifiers(mut s: &str) -> &str {
    loop {
        s = s.trim_end();
        let next = ["const", "restrict", "volatile"].iter().find_map(|q| {
            s.strip_suffix(q).filter(|rest| {
                rest.is_empty() || rest.ends_with(|c: char| c.is_whitespace() || c == '*')
            })
        });
        match next {
            Some(rest) => s = rest,
            None => return s,
        }
    }
}

/// A declared type with typedefs and enums replaced by their scalar, `const` kept.
fn resolve_type(c_type: &str) -> String {
    let stars = c_type.matches('*').count();
    let base = strip_trailing_ptr_qualifiers(c_type)
        .trim_end_matches(['*', ' '])
        .trim();
    let is_const = base.split_whitespace().any(|w| w == "const");
    let bare = without_qualifiers(base);
    let resolved = if bare.starts_with("enum ") {
        "int".to_string()
    } else {
        TYPEDEFS
            .with(|t| t.borrow().get(&bare).cloned())
            .unwrap_or(bare)
    };
    format!(
        "{}{resolved}{}",
        if is_const { "const " } else { "" },
        "*".repeat(stars)
    )
}

const BYTE_TYPES: &[&str] = &[
    "uint8_t",
    "unsigned char",
    "char",
    "signed char",
    "int8_t",
    "void",
];

/// The pointee of a one-star pointer type, without `const`, and whether it is `const`.
fn pointee(c_type: &str) -> Option<(String, bool)> {
    let normalized = c_type.replace("char const", "const char");
    if normalized.matches('*').count() != 1 || normalized.contains("(fn)") {
        return None;
    }
    let (base, _) = normalized.split_once('*')?;
    let base = base.trim();
    let is_const = base.split_whitespace().any(|w| w == "const");
    Some((without_qualifiers(base), is_const))
}

fn is_integer(c_type: &str) -> bool {
    !c_type.contains('*') && scalar(c_type).is_some_and(|(d, ..)| d == "int")
}

/// The name an expression starts from, through casts, parentheses, fields, subscripts and
/// pointer arithmetic: `((char *)b) + 1` starts from `b`.
fn root_name(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "identifier" => Some(text(node, source).to_string()),
        "cast_expression" => node
            .child_by_field_name("value")
            .and_then(|v| root_name(v, source)),
        "parenthesized_expression" => named_children(node)
            .first()
            .and_then(|n| root_name(*n, source)),
        "binary_expression" => node
            .child_by_field_name("left")
            .and_then(|n| root_name(n, source)),
        "field_expression" | "subscript_expression" | "pointer_expression" | "unary_expression" => {
            node.child_by_field_name("argument")
                .and_then(|n| root_name(n, source))
        }
        _ => None,
    }
}

fn integer_zero(literal: &str) -> bool {
    let digits = literal.trim_end_matches(['u', 'U', 'l', 'L']);
    let digits = ["0x", "0X", "0b", "0B"]
        .iter()
        .find_map(|p| digits.strip_prefix(p))
        .unwrap_or(digits);
    !digits.is_empty() && digits.bytes().all(|b| b == b'0')
}

fn is_null_pointer(mut node: Node, source: &str) -> bool {
    loop {
        let inner = match node.kind() {
            "cast_expression" => node.child_by_field_name("value"),
            "parenthesized_expression" => named_children(node)
                .into_iter()
                .find(|n| n.kind() != "comment"),
            "null" | "null_pointer" => return true,
            "number_literal" => return integer_zero(text(node, source)),
            _ => return matches!(text(node, source), "NULL" | "nullptr"),
        };
        let Some(n) = inner else { return false };
        node = n;
    }
}

/// Every expression a `return` can yield, with conditional branches, comma expressions, casts
/// and parentheses expanded, so each resulting pointer can be traced to its parameter.
fn returned_expressions<'tree>(body: Node<'tree>) -> Vec<Node<'tree>> {
    let mut out = Vec::new();
    syntax::walk(body, |node| {
        if node.kind() != "return_statement" {
            return;
        }
        let Some(expr) = first_non_comment(node) else {
            return;
        };
        collect_returned_branches(expr, &mut out);
    });
    out
}

fn collect_returned_branches<'tree>(expr: Node<'tree>, out: &mut Vec<Node<'tree>>) {
    match expr.kind() {
        "conditional_expression" => {
            if let Some(branch) = expr.child_by_field_name("consequence") {
                collect_returned_branches(branch, out);
            }
            if let Some(branch) = expr.child_by_field_name("alternative") {
                collect_returned_branches(branch, out);
            }
        }
        "comma_expression" => {
            if let Some(value) = expr.child_by_field_name("right") {
                collect_returned_branches(value, out);
            }
        }
        "cast_expression" => {
            if let Some(value) = expr.child_by_field_name("value") {
                collect_returned_branches(value, out);
            }
        }
        "parenthesized_expression" => {
            if let Some(inner) = first_non_comment(expr) {
                collect_returned_branches(inner, out);
            }
        }
        _ => out.push(expr),
    }
}

/// Which parameter every non-null returned pointer points into. One offset can name a pointer
/// into one parameter, but a pointer into two different parameters cannot cross this bridge.
fn returned_pointer_param(
    body: Node,
    params: &[Param],
    candidates: &[usize],
    source: &str,
) -> Result<usize, String> {
    if candidates.is_empty() {
        return Err("no parameter has its pointee type".into());
    }
    let aliases: Vec<(usize, Vec<String>)> = candidates
        .iter()
        .map(|&i| (i, locals_from_base(body, &params[i].name, source)))
        .collect();
    let mut chosen: Option<usize> = None;
    for expr in returned_expressions(body) {
        if is_null_pointer(expr, source) {
            continue;
        }
        let Some(name) = root_name(expr, source) else {
            return Err(format!(
                "returns `{}`, which does not trace to one parameter",
                text(expr, source).trim()
            ));
        };
        let owner = candidates.iter().copied().find(|&i| {
            params[i].name == name
                || aliases
                    .iter()
                    .any(|(index, locals)| *index == i && locals.iter().any(|l| l == &name))
        });
        let Some(i) = owner else {
            return Err(format!(
                "returns `{name}`, which is not a parameter it may point into"
            ));
        };
        match chosen {
            Some(previous) if previous != i => {
                return Err(format!(
                    "returns pointers into both `{}` and `{}`",
                    params[previous].name, params[i].name
                ));
            }
            _ => chosen = Some(i),
        }
    }
    Ok(chosen.unwrap_or(candidates[0]))
}

/// The identifier a declarator declares, through a pointer or array wrapper (`*p`, `p[4]`).
fn declarator_name(node: Node, source: &str) -> Option<String> {
    let mut current = Some(node);
    while let Some(n) = current {
        if n.kind() == "identifier" {
            return Some(text(n, source).to_string());
        }
        current = n.child_by_field_name("declarator");
    }
    None
}

/// Locals that hold a cursor into `base`: `const char *p = s;` then `p++`. A write from one of
/// them is still a write into `base`.
fn locals_from_base(body: Node, base: &str, source: &str) -> Vec<String> {
    // Require every assignment to a cursor to come from the same base. A single
    // initialization from the base cannot justify a later reassignment from another input.
    let mut writes = std::collections::BTreeMap::<String, Vec<Option<String>>>::new();
    syntax::walk(body, |n| {
        let (name, value) = match n.kind() {
            "init_declarator" => (
                n.child_by_field_name("declarator")
                    .and_then(|d| declarator_name(d, source)),
                n.child_by_field_name("value"),
            ),
            "assignment_expression" => (
                n.child_by_field_name("left")
                    .filter(|l| l.kind() == "identifier")
                    .map(|l| text(l, source).to_string()),
                n.child_by_field_name("right"),
            ),
            _ => return,
        };
        if let (Some(name), Some(value)) = (name, value) {
            writes
                .entry(name)
                .or_default()
                .push(root_name(value, source));
        }
    });
    let mut locals = Vec::new();
    loop {
        let before = locals.len();
        for (name, roots) in &writes {
            if name != base
                && !locals.contains(name)
                && roots.iter().all(|root| {
                    root.as_ref()
                        .is_some_and(|r| r == base || r == name || locals.contains(r))
                })
                && roots.iter().any(|r| r.as_ref().is_some_and(|r| r != name))
            {
                locals.push(name.clone());
            }
        }
        if before == locals.len() {
            break;
        }
    }
    locals
}

/// Why a `char **` out-parameter cannot stay in the bridge: the pointer it holds is kept as an
/// offset from `base`, so every write to `*out` must come from `base`, from the slot itself, or be
/// `NULL`. A pointer into another argument cannot be expressed as one offset.
fn outptr_write_reason(
    body: Node,
    out: &str,
    base: &str,
    params: &[String],
    source: &str,
) -> Option<String> {
    let locals = locals_from_base(body, base, source);
    let mut why = None;
    syntax::walk(body, |n| {
        if why.is_some() || n.kind() != "assignment_expression" {
            return;
        }
        let (Some(left), Some(right)) = (
            n.child_by_field_name("left"),
            n.child_by_field_name("right"),
        ) else {
            return;
        };
        let mut left = left;
        while left.kind() == "parenthesized_expression" {
            let Some(inner) = left.named_child(0) else {
                return;
            };
            left = inner;
        }
        if left.kind() == "identifier"
            && text(left, source) == base
            && root_name(right, source).as_deref() != Some(base)
            && n.child_by_field_name("operator")
                .is_some_and(|op| text(op, source) == "=")
        {
            why = Some(format!(
                "reassigns the base `{base}` of the output pointer `{out}`"
            ));
            return;
        }
        if !matches!(left.kind(), "pointer_expression" | "subscript_expression")
            || root_name(left, source).as_deref() != Some(out)
        {
            return;
        }
        if left.kind() == "subscript_expression"
            && left
                .child_by_field_name("index")
                .is_none_or(|i| !integer_zero(text(i, source)))
        {
            why = Some(format!("indexes beyond the single output pointer `{out}`"));
            return;
        }
        if is_null_pointer(right, source) {
            return;
        }
        match root_name(right, source).as_deref() {
            Some(name)
                if name == base
                    || name == out
                    || matches!(name, "NULL" | "nullptr")
                    || locals.iter().any(|l| l == name) => {}
            Some(name) if params.iter().any(|p| p == name) => {
                why = Some(format!(
                    "writes the pointer behind `{out}` from `{name}`, and the bridge keeps it relative to `{base}`: one offset cannot name the other argument"
                ));
            }
            _ => {
                why = Some(format!(
                    "writes the pointer behind `{out}` from an expression the bridge cannot follow: it keeps the pointer relative to `{base}`"
                ));
            }
        }
    });
    why
}

/// Each parameter's dialect type, or why it cannot cross a drop-in bridge. Beyond scalars and
/// `const char *` strings: a byte pointer followed by an integer is a buffer of that length
/// (`bytes` when `const`, `buffer` when the function writes it; the length is `len:<index>`),
/// a mutable pointer to a scalar is `out` (read and written by the function), a `char **` is
/// `outptr:<index>` (the pointer it holds is kept as an offset from that `char` string or buffer
/// parameter), and a struct of scalars is passed by value (see `struct_type`).
fn classify_params(types: &[(String, Option<String>)]) -> Vec<Result<String, String>> {
    let mut out: Vec<Option<Result<String, String>>> = vec![None; types.len()];
    let lens = |out: &[Option<Result<String, String>>], i: usize| -> bool {
        out[i].is_none() && is_integer(&types[i].0)
    };
    // A parameter named like a count right after the pointer: `(int *xs, int n)`.
    let length_follows = |i: usize| {
        i + 1 < types.len()
            && is_integer(&types[i + 1].0)
            && types[i + 1].1.as_deref().is_some_and(|len| {
                // `n` is a count only after something that is plainly an array (`xs`, `buf`):
                // `(int *num, int *den, int64_t n, int64_t d)` has no array in it.
                lengthy(len)
                    || (matches!(
                        len.to_ascii_lowercase().as_str(),
                        "n" | "cap" | "num" | "total"
                    ) && types[i].1.as_deref().is_some_and(arrayish))
            })
    };
    for (i, (ty, _)) in types.iter().enumerate() {
        if let Some((base, true)) = pointee(ty)
            && base == "char"
        {
            out[i] = Some(Ok("string".into()));
        }
    }
    for (i, (ty, _)) in types.iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        let Some((base, true)) = pointee(ty) else {
            continue;
        };
        if BYTE_TYPES.contains(&base.as_str()) && i + 1 < types.len() && lens(&out, i + 1) {
            out[i] = Some(Ok("bytes".into()));
            out[i + 1] = Some(Ok(format!("len:{i}")));
        }
    }
    for (i, (ty, _)) in types.iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        let Some((base, false)) = pointee(ty) else {
            continue;
        };
        if !BYTE_TYPES.contains(&base.as_str()) {
            continue;
        }
        let sized = |j: usize| {
            types[j].1.as_deref().is_some_and(|n| {
                let n = n.to_ascii_lowercase();
                n.contains("size") || n.contains("len") || n == "n" || n == "cap"
            })
        };
        let partner = if i + 1 < types.len() && lens(&out, i + 1) {
            Some(i + 1)
        } else {
            (0..types.len()).find(|&j| j != i && lens(&out, j) && sized(j))
        };
        if let Some(j) = partner {
            out[i] = Some(Ok("buffer".into()));
            out[j] = Some(Ok(format!("len:{i}")));
        }
    }
    // A string and its length (`const char *s, size_t len`), the length not belonging to a buffer
    // before it: the original reads `len` bytes, which need not end at the NUL, and an
    // independent random length reads past the literal.
    for (i, (ty, _)) in types.iter().enumerate() {
        if matches!(&out[i], Some(Ok(k)) if k == "string")
            && length_follows(i)
            && out[i + 1].is_none()
        {
            out[i] = Some(Err(format!(
                "passes a string (`{ty}`) and its length (`{}`) as separate parameters",
                types[i + 1].1.as_deref().unwrap_or("len")
            )));
        }
    }
    for (i, (ty, _)) in types.iter().enumerate() {
        if out[i].is_some() || !is_char_pointer_pointer(ty) {
            continue;
        }
        let target = (0..types.len()).find(|&j| {
            matches!(
                out[j].as_ref().and_then(|k| k.as_deref().ok()),
                Some("string" | "bytes" | "buffer")
            ) && pointee(&types[j].0).is_some_and(|(b, _)| b == "char")
        });
        out[i] = Some(match target {
            Some(j) => Ok(format!("outptr:{j}")),
            None => Err(format!(
                "passes a pointer to a pointer (`{ty}`) with no `char *` parameter it could point into"
            )),
        });
    }
    types
        .iter()
        .zip(out)
        .map(|((ty, _), done)| {
            done.unwrap_or_else(|| match pointee(ty) {
                Some((base, true)) if BYTE_TYPES.contains(&base.as_str()) => Err(format!(
                    "passes a pointer (`{ty}`) with no length parameter after it"
                )),
                Some((base, false)) if BYTE_TYPES.contains(&base.as_str()) => Err(format!(
                    "writes to a buffer (`{ty}`) whose size is not a parameter"
                )),
                // `(int *xs, int n)` is an array and its length, not one cell the function writes.
                Some((base, false)) if scalar(&base).is_some_and(|(d, ..)| d != "void") => {
                    match types.iter().position(|(t, _)| std::ptr::eq(t, ty)) {
                        Some(i) if length_follows(i) => Err(format!(
                            "passes an array (`{ty}`) and its length (`{}`) as separate parameters",
                            types[i + 1].1.as_deref().unwrap_or("n")
                        )),
                        _ => Ok("out".into()),
                    }
                }
                _ => classify(ty),
            })
        })
        .collect()
}

/// Whether a parameter name says it holds a count of elements or bytes.
fn lengthy(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "nmemb" || n.contains("len") || n.contains("size") || n.contains("count")
}

/// Whether a pointer parameter's name says it is an array or a buffer.
fn arrayish(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    (n.len() > 1 && n.ends_with('s'))
        || [
            "arr", "buf", "data", "list", "vec", "elem", "items", "values", "src", "dst",
        ]
        .iter()
        .any(|k| n.contains(k))
}

/// Whether `c_type` is `char **` or `const char **`.
fn is_char_pointer_pointer(c_type: &str) -> bool {
    let normalized = c_type.replace("char const", "const char");
    let Some(base) = normalized.trim_end().strip_suffix('*') else {
        return false;
    };
    pointee(base).is_some_and(|(b, _)| b == "char")
}

/// A C parameter or return type: its dialect type, or why it cannot cross a drop-in bridge.
fn classify(c_type: &str) -> Result<String, String> {
    if c_type.contains("(fn)") {
        return Err("takes a function pointer".into());
    }
    if c_type.contains('*') || c_type.contains("[]") {
        return Err(format!(
            "passes a pointer (`{c_type}`): ownership must be designed"
        ));
    }
    let bare = without_qualifiers(c_type);
    if let Some(why) = REFUSED.with(|r| r.borrow().get(&bare).cloned()) {
        return Err(why);
    }
    if let Some(ts) = struct_type(c_type) {
        return Ok(ts);
    }
    match scalar(c_type) {
        Some((dialect, ..)) => Ok(dialect.to_string()),
        None if c_type.starts_with("struct") || c_type.starts_with("union") => Err(format!(
            "passes `{c_type}` by value, and not all of its fields are scalars"
        )),
        None => Err(format!(
            "uses `{c_type}`, which is not a C scalar the bridge knows"
        )),
    }
}

/// Whether a function body allocates what it may return (`malloc`, `strdup`, `av_asprintf`).
fn allocates(body: Node, source: &str) -> bool {
    let mut found = false;
    syntax::walk(body, |n| {
        if n.kind() == "call_expression" {
            let callee = n
                .child_by_field_name("function")
                .map_or("", |f| text(f, source));
            if callee.contains("alloc") || callee.contains("dup") || callee.contains("printf") {
                found = true;
            }
        }
    });
    found
}

const VARIADIC: &str = "is variadic";
const OLD_STYLE: &str = "has an old-style (K&R) parameter list, where C passes `char` and `short` as `int` and `float` as `double`";

/// Whether `param` is the `a` of `int f(a) { return a; }`, an `int` without a declaration. The
/// grammar reads it as an unnamed parameter of type `a`, but the body uses it as a value.
fn undeclared(param: Node, function: Node, source: &str) -> bool {
    let parts = named_children(param);
    let ([only], Some(body)) = (parts.as_slice(), function.child_by_field_name("body")) else {
        return false;
    };
    let mut used = false;
    syntax::walk(body, |n| {
        used |=
            n.kind() == "identifier" && text(n, source) == text(*only, source) && !sized_type(n);
    });
    only.kind() == "type_identifier" && used
}

/// Whether `n` is the `T` of `sizeof(T)` or `sizeof(T[2])`, which the grammar reads as a value even
/// when `T` is a type. The `a` of `sizeof a` and `sizeof(int[a])` can only be a value.
fn sized_type(mut n: Node) -> bool {
    let mut parenthesized = false;
    while let Some(parent) = n.parent() {
        match parent.kind() {
            "sizeof_expression" => return parenthesized,
            "parenthesized_expression" => parenthesized = true,
            "subscript_expression" if parent.child_by_field_name("argument") == Some(n) => {}
            _ => return false,
        }
        n = parent;
    }
    false
}

/// Whether an export's signature can cross the C ABI bridge. A parameter or return it cannot
/// carry is typed `unknown` by [`exports`]; what the body does (`getenv`, `rand`) is not looked at.
pub fn crosses_abi(f: &ExportedFn) -> bool {
    !matches!(f.blocker.as_deref(), Some(VARIADIC | OLD_STYLE))
        && f.returns != "unknown"
        && f.params.iter().all(|p| p.ts_type != "unknown")
}

fn first_non_comment(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() != "comment")
}

/// The declarator inside `decl`. The grammar names it by a field, except in parentheses
/// (`(*p)`, `(__cdecl f)`: the last child) and before an attribute (`f [[deprecated]]`: the first).
fn inner_declarator(decl: Node<'_>) -> Option<Node<'_>> {
    match decl.kind() {
        "parenthesized_declarator" | "abstract_parenthesized_declarator" => {
            let children = named_children(decl);
            children.into_iter().rfind(|c| c.kind() != "comment")
        }
        "attributed_declarator" => first_non_comment(decl),
        _ => decl.child_by_field_name("declarator"),
    }
}

/// The bound name and, for a function, the declarator that owns its parameters.
fn binding(mut decl: Node<'_>) -> Option<(Node<'_>, Option<Node<'_>>)> {
    let mut function = None;
    loop {
        match decl.kind() {
            "identifier" => return Some((decl, function)),
            "function_declarator" => function = Some(decl),
            "pointer_declarator" | "array_declarator" => function = None,
            _ => {}
        }
        decl = inner_declarator(decl)?;
    }
}

fn matching_calls<'tree, 's>(
    body: Node<'tree>,
    parameters: Option<Node<'tree>>,
    source: &'s str,
    matches_name: impl Fn(&str) -> bool,
) -> Vec<(&'s str, Node<'tree>)> {
    let mut shadowed = HashMap::<&str, Vec<std::ops::Range<usize>>>::new();
    for param in parameters.into_iter().flat_map(named_children) {
        if let Some((name, _)) = param.child_by_field_name("declarator").and_then(binding)
            && matches_name(text(name, source))
        {
            let name = text(name, source);
            shadowed.entry(name).or_default().push(body.byte_range());
        }
    }

    let mut calls = Vec::new();
    syntax::walk(body, |node| match node.kind() {
        "declaration" => {
            let scope = std::iter::successors(node.parent(), |n| n.parent())
                .find(|n| matches!(n.kind(), "compound_statement" | "for_statement"));
            let Some(scope) = scope else { return };
            let mut cursor = node.walk();
            for decl in node.children_by_field_name("declarator", &mut cursor) {
                let decl = if decl.kind() == "init_declarator" {
                    let Some(inner) = decl.child_by_field_name("declarator") else {
                        continue;
                    };
                    inner
                } else {
                    decl
                };
                if let Some((name, None)) = binding(decl)
                    && matches_name(text(name, source))
                {
                    shadowed
                        .entry(text(name, source))
                        .or_default()
                        .push(decl.end_byte()..scope.end_byte());
                }
            }
        }
        "call_expression" => {
            let Some(mut callee) = node.child_by_field_name("function") else {
                return;
            };
            while callee.kind() == "parenthesized_expression" {
                let Some(inner) = first_non_comment(callee) else {
                    return;
                };
                callee = inner;
            }
            let name = text(callee, source);
            if callee.kind() == "identifier" && matches_name(name) {
                calls.push((name, node, callee.start_byte()));
            }
        }
        _ => {}
    });
    calls
        .into_iter()
        .filter(|(name, _, pos)| {
            !shadowed
                .get(name)
                .is_some_and(|scopes| scopes.iter().any(|scope| scope.contains(pos)))
        })
        .map(|(name, call, _)| (name, call))
        .collect()
}

const HIDDEN: &str = "has hidden visibility: the compiled library does not export it, so there is \
     nothing to call when recording";

/// Whether a declaration or definition carries `visibility("hidden")` (or `internal`) before its
/// body, in either attribute syntax.
fn hidden_signature(node: Node<'_>, source: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|child| match child.kind() {
            "compound_statement" => false,
            "attribute_specifier" | "attribute_declaration" => {
                let written: String = text(child, source)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                ["hidden", "internal"].iter().any(|kind| {
                    written.contains(&format!("visibility(\"{kind}\")"))
                        || written.contains(&format!("visibility__(\"{kind}\")"))
                })
            }
            _ => hidden_signature(child, source),
        })
}

/// The functions a prototype of the file declares hidden: the definition below it need not say so.
fn hidden_declarations(node: Node<'_>, source: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for child in named_children(node) {
        match child.kind() {
            "declaration" if hidden_signature(child, source) => {
                let mut cursor = child.walk();
                out.extend(
                    child
                        .children_by_field_name("declarator", &mut cursor)
                        .filter_map(|d| declarator_name(d, source)),
                );
            }
            kind if kind.starts_with("preproc_") => out.extend(hidden_declarations(child, source)),
            _ => {}
        }
    }
    out
}

fn is_static(node: Node<'_>, source: &str) -> bool {
    named_children(node)
        .iter()
        .any(|c| c.kind() == "storage_class_specifier" && text(*c, source) == "static")
}

/// Start from the printers and follow reverse edges so recursive helpers are visited once.
/// Maps each printing function defined in the file to whether it is `static`.
fn printing_helpers<'s>(definitions: &[Node<'_>], source: &'s str) -> HashMap<&'s str, bool> {
    let mut is_static_by_name = HashMap::<&'s str, bool>::new();
    let helpers: Vec<_> = definitions
        .iter()
        .copied()
        .filter_map(|node| {
            let static_fn = is_static(node, source);
            let (name, function) = binding(node.child_by_field_name("declarator")?)?;
            let function = function?;
            let body = node.child_by_field_name("body")?;
            let name = text(name, source);
            is_static_by_name.insert(name, static_fn);
            Some((name, function.child_by_field_name("parameters"), body))
        })
        .collect();
    let names: HashSet<_> = is_static_by_name.keys().copied().collect();
    let mut printing = HashSet::new();
    let mut callers = HashMap::<&str, Vec<&str>>::new();
    for (name, parameters, body) in helpers {
        for (callee, call) in matching_calls(body, parameters, source, |name| {
            names.contains(name) || super::effects::c_output_name(name)
        }) {
            if names.contains(callee) {
                callers.entry(callee).or_default().push(name);
            } else if callee != "write"
                || call
                    .child_by_field_name("arguments")
                    .and_then(first_non_comment)
                    .is_some_and(|fd| super::effects::is_console_descriptor(text(fd, source)))
            {
                printing.insert(name);
            }
        }
    }
    let mut pending: Vec<_> = printing.iter().copied().collect();
    while let Some(name) = pending.pop() {
        for &caller in callers.get(name).into_iter().flatten() {
            if printing.insert(caller) {
                pending.push(caller);
            }
        }
    }
    printing
        .into_iter()
        .map(|name| (name, is_static_by_name[name]))
        .collect()
}

fn is_include_guard(node: Node<'_>, source: &str) -> bool {
    if node.kind() != "preproc_ifdef"
        || node.child_by_field_name("alternative").is_some()
        || !text(node, source).starts_with("#ifndef")
    {
        return false;
    }
    let Some(name) = node.child_by_field_name("name") else {
        return false;
    };
    named_children(node).get(1).is_some_and(|def| {
        def.kind() == "preproc_def"
            && def
                .child_by_field_name("name")
                .is_some_and(|n| text(n, source) == text(name, source))
    })
}

fn collect_function_definitions<'t>(
    node: Node<'t>,
    source: &str,
    conditional: bool,
    out: &mut Vec<(Node<'t>, bool)>,
) {
    let alternative = node.child_by_field_name("alternative");
    let condition = node
        .child_by_field_name("condition")
        .map(|c| text(c, source).trim());
    let (skip_body, skip_alternative) = match node.kind() {
        "preproc_if" | "preproc_elif" => (condition == Some("0"), condition == Some("1")),
        _ => (false, false),
    };
    let (body_conditional, alternative_conditional) = match node.kind() {
        "preproc_if" => (
            conditional || condition != Some("1"),
            conditional || condition != Some("0"),
        ),
        "preproc_ifdef" => (conditional || !is_include_guard(node, source), true),
        "preproc_elif" | "preproc_elifdef" => (true, true),
        _ => (conditional, conditional),
    };
    for child in named_children(node) {
        if alternative.is_some_and(|alt| alt.id() == child.id()) {
            if !skip_alternative {
                collect_function_definitions(child, source, alternative_conditional, out);
            }
            continue;
        }
        if skip_body {
            continue;
        }
        match child.kind() {
            "function_definition" => out.push((child, body_conditional)),
            "preproc_if"
            | "preproc_ifdef"
            | "preproc_else"
            | "preproc_elif"
            | "preproc_elifdef"
            | "linkage_specification"
            | "declaration_list" => {
                collect_function_definitions(child, source, body_conditional, out)
            }
            _ => {}
        }
    }
}

const CONDITIONAL: &str =
    "defined inside an `#if`/`#ifdef` block: it may not be compiled into the recorded library";

const NOT_ASCII: &str =
    "its name is not ASCII, and a Rust shared library cannot export such a symbol";

/// The return type of the function `function` declares inside `declarator`, whose wrappers say
/// what it returns, and why a pointer to a function or an array cannot cross.
fn returned(declarator: Node, function: Node, base: &str) -> (String, Option<String>) {
    let mut ret = base.to_string();
    let mut blocker = None;
    let mut current = Some(declarator);
    while let Some(n) = current.filter(|n| n.id() != function.id()) {
        match n.kind() {
            "pointer_declarator" => ret.push('*'),
            "function_declarator" => blocker = Some("returns a function pointer".to_string()),
            "array_declarator" => blocker = Some("returns a pointer to an array".to_string()),
            _ => {}
        }
        current = inner_declarator(n);
    }
    (ret, blocker)
}

/// Non-`static` function definitions in `.c` files.
pub fn exports(path: &str, source: &str) -> Vec<ExportedFn> {
    if !path.ends_with(".c") {
        return Vec::new();
    }
    let Some(tree) = syntax::parse(&language(), source) else {
        return Vec::new();
    };
    let mut collected = Vec::new();
    collect_function_definitions(tree.root_node(), source, false, &mut collected);
    let definitions: Vec<_> = collected.iter().map(|&(node, _)| node).collect();
    let printing = printing_helpers(&definitions, source);
    let hidden_names = hidden_declarations(tree.root_node(), source);
    let mut out = Vec::new();
    for (node, conditional) in collected {
        if is_static(node, source) {
            continue;
        }
        let base = base_type(node, source);
        let Some(declarator) = node.child_by_field_name("declarator") else {
            continue;
        };
        // `int (f)(int a)` is named `f`, and `int (*f(int a))(int)` is too.
        let Some((name, Some(function))) = binding(declarator) else {
            continue;
        };
        let name = text(name, source).to_string();
        if name == "main" {
            continue;
        }
        let (ret, mut blocker) = returned(declarator, function, &base);
        if !name.is_ascii() {
            blocker = Some(NOT_ASCII.to_string());
        }
        let mut declared_params = Vec::new();
        if let Some(list) = function.child_by_field_name("parameters") {
            for (i, p) in named_children(list).into_iter().enumerate() {
                if p.kind() == "variadic_parameter" {
                    blocker = Some(VARIADIC.to_string());
                    continue;
                }
                // `int f(a, b) int a; char b; { ... }`: the list has names only.
                if p.kind() == "identifier" || undeclared(p, node, source) {
                    blocker = Some(OLD_STYLE.to_string());
                    continue;
                }
                if p.kind() != "parameter_declaration" {
                    continue;
                }
                let base = base_type(p, source);
                let (c_type, param_name) = match p.child_by_field_name("declarator") {
                    Some(d)
                        if d.kind() == "array_declarator"
                            && d.child_by_field_name("size").is_none()
                            && d.child_by_field_name("declarator")
                                .is_some_and(|n| n.kind() == "identifier")
                            && matches!(base.as_str(), "const char" | "char const" | "char") =>
                    {
                        (format!("{base}*"), declarator_name(d, source))
                    }
                    Some(d) => declared(d, &base, source),
                    None => (base.clone(), None),
                };
                if c_type == "void" && param_name.is_none() {
                    continue;
                }
                declared_params.push((
                    resolve_type(&c_type),
                    param_name.unwrap_or_else(|| format!("arg{i}")),
                ));
            }
        }
        let typed: Vec<(String, Option<String>)> = declared_params
            .iter()
            .map(|(t, n)| (t.clone(), Some(n.clone())))
            .collect();
        let kinds = classify_params(&typed);
        let mut params = Vec::new();
        for ((c_type, param_name), kind) in declared_params.into_iter().zip(kinds) {
            let ts_type = kind.unwrap_or_else(|reason| {
                blocker.get_or_insert(reason);
                "unknown".into()
            });
            params.push(Param {
                name: param_name,
                ts_type,
                native_type: Some(c_type),
                ..Default::default()
            });
        }
        // An out-pointer is one offset from one base string, so a body that writes it from a
        // different argument cannot be represented: say so instead of generating a broken port.
        if let Some(body) = node.child_by_field_name("body") {
            let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let targets: Vec<(String, usize)> = params
                .iter()
                .filter_map(|p| {
                    let target = p.ts_type.strip_prefix("outptr:")?.parse::<usize>().ok()?;
                    Some((p.name.clone(), target))
                })
                .collect();
            for (out, target) in targets {
                if let Some(why) = outptr_write_reason(body, &out, &names[target], &names, source) {
                    blocker.get_or_insert(why);
                }
            }
        }
        if hidden_signature(node, source) || hidden_names.contains(&name) {
            blocker = Some(HIDDEN.to_string());
        }
        let ret = resolve_type(&ret);
        let returns = match ret.as_str() {
            "void" => "void".to_string(),
            r if r.contains('*') => {
                let body = node.child_by_field_name("body");
                let body_allocates = body.is_some_and(|b| allocates(b, source));
                let target = pointee(r).map(|(target, _)| target);
                let candidates: Vec<usize> = target
                    .as_deref()
                    .map(|target| {
                        params
                            .iter()
                            .enumerate()
                            .filter_map(|(i, p)| {
                                (matches!(p.ts_type.as_str(), "string" | "bytes" | "buffer")
                                    && p.native_type
                                        .as_deref()
                                        .and_then(pointee)
                                        .is_some_and(|(b, _)| b == target))
                                .then_some(i)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let returned = if body_allocates {
                    Err("it allocates the returned memory".to_string())
                } else {
                    match (body, target.is_some()) {
                        (Some(body), true) => {
                            returned_pointer_param(body, &params, &candidates, source)
                        }
                        (Some(_), false) => Err("it does not point into a parameter".to_string()),
                        (None, _) => {
                            Err("it has no body to trace the returned pointer through".to_string())
                        }
                    }
                };
                match returned {
                    Ok(i) => format!("ptr:{i}"),
                    Err(why) => {
                        blocker.get_or_insert(format!(
                            "returns a pointer (`{r}`): {why}; who frees it must be designed"
                        ));
                        "unknown".into()
                    }
                }
            }
            r => classify(r).unwrap_or_else(|reason| {
                blocker.get_or_insert(reason);
                "unknown".into()
            }),
        };
        if blocker.is_none() {
            let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
            blocker = super::effects::reason(super::Lang::C, &names, text(node, source));
        }
        if blocker.is_none()
            && !printing.is_empty()
            && let Some(body) = node.child_by_field_name("body")
            && let Some(&(helper, _)) = matching_calls(
                body,
                function.child_by_field_name("parameters"),
                source,
                |callee| callee != name.as_str() && printing.contains_key(callee),
            )
            .first()
        {
            let kind = if printing[helper] {
                "static helper"
            } else {
                "helper"
            };
            blocker = Some(format!(
                "prints through {kind} `{helper}`: the recording only compares return values, not output"
            ));
        }
        if conditional {
            blocker.get_or_insert_with(|| CONDITIONAL.to_string());
        }
        out.push(ExportedFn {
            name,
            file: path.to_string(),
            line: syntax::line(node),
            params,
            returns,
            native_return: Some(ret),
            prototype: Some(
                format!("{} {}", base, text(declarator, source))
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            blocker,
            ..Default::default()
        });
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in &out {
        *counts.entry(f.name.clone()).or_default() += 1;
    }
    let mut seen_conditional = HashSet::new();
    out.retain_mut(|f| {
        if counts.get(&f.name).copied().unwrap_or(0) > 1 {
            f.blocker
                .get_or_insert_with(|| "defined more than once across conditional branches".into());
            seen_conditional.insert(f.name.clone())
        } else {
            true
        }
    });
    out
}

/// The project's `.c` files (beside the headers `unit` includes with quotes) that define a
/// function one of `ported` calls: a port replaces those too, since Rust cannot call back into
/// them. Calls from functions kept in C do not count.
pub fn called_implementations(root: &Path, unit: &str, ported: &[&str]) -> Vec<std::path::PathBuf> {
    let Ok(source) = std::fs::read_to_string(root.join(unit)) else {
        return Vec::new();
    };
    let Some(tree) = syntax::parse(&language(), &source) else {
        return Vec::new();
    };
    let mut callees = std::collections::HashSet::new();
    let mut headers = Vec::new();
    let mut definitions = Vec::new();
    collect_function_definitions(tree.root_node(), &source, false, &mut definitions);
    for (function, _) in definitions {
        let name = function
            .child_by_field_name("declarator")
            .and_then(binding)
            .map_or("", |(name, _)| text(name, &source));
        if !ported.contains(&name) {
            continue;
        }
        syntax::walk(function, |node| {
            if node.kind() == "call_expression"
                && let Some(f) = node.child_by_field_name("function")
            {
                callees.insert(text(f, &source).to_string());
            }
        });
    }
    syntax::walk(tree.root_node(), |node| {
        if node.kind() == "preproc_include"
            && let Some(path) = node.child_by_field_name("path")
            && path.kind() == "string_literal"
        {
            headers.push(text(path, &source).trim_matches('"').to_string());
        }
    });
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let unit_canon = root.join(unit).canonicalize().ok();
    let dir = Path::new(unit).parent().unwrap_or(Path::new(""));
    let mut out = Vec::new();
    for header in headers {
        let Some(stem) = header.strip_suffix(".h") else {
            continue;
        };
        if Path::new(stem).is_absolute() {
            continue;
        }
        let mut candidates = vec![
            root.join(dir).join(format!("{stem}.c")),
            root.join(format!("{stem}.c")),
        ];
        if let Some((_, rest)) = stem.split_once('/') {
            candidates.push(root.join(format!("{rest}.c")));
        }
        let Some(file) = candidates
            .into_iter()
            .filter_map(|c| c.canonicalize().ok())
            .find(|c| c.starts_with(&root_canon) && c.is_file())
            .and_then(|c| c.strip_prefix(&root_canon).ok().map(|rel| root.join(rel)))
        else {
            continue;
        };
        if unit_canon
            .as_ref()
            .is_some_and(|u| file.canonicalize().is_ok_and(|f| &f == u))
            || out.contains(&file)
        {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let name = file.to_string_lossy().into_owned();
        if exports(&name, &text)
            .iter()
            .any(|f| callees.contains(&f.name))
        {
            out.push(file);
        }
    }
    out
}

/// Whether a `.c` file defines `main`: it cannot go into the library `record` builds.
pub fn defines_main(source: &str) -> bool {
    let Some(tree) = syntax::parse(&language(), source) else {
        return false;
    };
    let mut definitions = Vec::new();
    collect_function_definitions(tree.root_node(), source, false, &mut definitions);
    definitions.into_iter().any(|(n, conditional)| {
        !conditional
            && n.child_by_field_name("declarator")
                .and_then(binding)
                .is_some_and(|(name, _)| text(name, source) == "main")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_style_parameter_list_stays_in_c() {
        // Its parameters were dropped, so the port took none and C callers passed them to nobody.
        let found = exports(
            "k.c",
            "int one(a) int a; { return a; }\n\
             double two(x, c) float x; char c; { return x + c; }\n\
             int none() { return 1; }\n\
             int now(int a) { return a; }\n\
             int bare(a) { return a; }\n\
             int unnamed(size_t) { return 0; }\n\
             typedef int T;\n\
             int sized(T) { return sizeof(T) + sizeof(T[2]); }\n\
             int both(a) { return sizeof(a) + a; }\n\
             int bound(a) { return sizeof(int[a]); }\n\
             int plain(a) { return sizeof a; }\n",
        );
        let kept: Vec<(&str, bool)> = found
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.as_deref() == Some(OLD_STYLE)))
            .collect();
        assert_eq!(
            kept,
            [
                ("one", true),
                ("two", true),
                ("none", false),
                ("now", false),
                ("bare", true),
                ("unnamed", false),
                ("sized", false),
                ("both", true),
                ("bound", true),
                ("plain", true)
            ]
        );
        assert!(found[2].blocker.is_none() && found[3].blocker.is_none());
        assert!(!crosses_abi(&found[0]) && crosses_abi(&found[3]));
    }

    #[test]
    fn scalar_aliases_and_adjusted_char_arrays() {
        let mut defs = HashMap::new();
        collect_typedefs("typedef unsigned int Count, *Pointer, Size;", &mut defs);
        assert_eq!(defs["Size"], "unsigned int");
        assert!(!defs.contains_key("Pointer"));
        let f = exports("demo.c", "int first(const char text[]) {return text[0];}");
        assert_eq!(f[0].params[0].ts_type, "string");
        assert!(f[0].blocker.is_none());
    }

    #[test]
    fn a_volatile_byte_buffer_is_still_a_buffer() {
        // `volatile` does not change the type: the parameter is a `char *` buffer, not an out scalar.
        assert_eq!(
            pointee("volatile unsigned char *"),
            Some(("unsigned char".to_string(), false))
        );
        assert_eq!(
            pointee("const volatile char *"),
            Some(("char".to_string(), true))
        );
        assert_eq!(resolve_type("volatile unsigned char *"), "unsigned char*");
        assert_eq!(scalar("volatile unsigned long"), scalar("unsigned long"));
    }

    #[test]
    fn specifiers_may_come_in_any_order_and_int_is_implied() {
        // C allows `long unsigned int`; the table keeps one spelling of each type.
        assert_eq!(scalar("long unsigned int"), scalar("unsigned long"));
        assert_eq!(scalar("unsigned long int"), scalar("unsigned long"));
        assert_eq!(scalar("signed long int"), scalar("signed long"));
        assert_eq!(scalar("int unsigned"), scalar("unsigned int"));
        assert_eq!(scalar("short unsigned int"), scalar("unsigned short"));
        assert_eq!(scalar("const unsigned long int"), scalar("unsigned long"));
        // `uintptr_t` is a pointer-sized unsigned integer.
        assert_eq!(scalar("uintptr_t").map(|t| t.1), Some("usize"));
        assert_eq!(scalar("uintptr_t").map(|t| t.0), Some("int"));
    }

    #[test]
    fn a_function_whose_name_is_not_ascii_stays_in_c() {
        let all = exports(
            "m.c",
            "int \u{e9}(int x) { return x; }\nint plain(int \u{f1}) { return \u{f1}; }\n",
        );
        assert_eq!(all[0].blocker.as_deref(), Some(NOT_ASCII));
        assert_eq!(all[1].name, "plain");
        assert_eq!(all[1].blocker, None);
    }

    #[test]
    fn printing_reaches_callers_through_local_static_helpers() {
        let exports = exports(
            "demo.c",
            r#"
                #include <stdio.h>
                #include <unistd.h>
                static int relay(int n);
                static int emit(int n) {
                    if (n > 0) return relay(n - 1);
                    printf("%d\n", n);
                    return n;
                }
                static int relay(int n) { return emit(n); }
                static int twice(int n) { return n * 2; }
                int announce(int n) { return relay(n); }
                int quiet(int n) { return twice(n); }
                static int log_fd(int n) { write(STDOUT_FILENO, "x", 1); return n; }
                int announce_fd(int n) { return (log_fd)(n); }
                int log_value(int n) { printf("value %d\n", n); return n; }
                int add_logged(int a, int b) { log_value(a); return a + b; }
                int countdown_logged(int n) {
                    if (n > 0) return countdown_logged(n - 1);
                    return log_value(0);
                }
                int start_countdown(int n) { return countdown_logged(n); }
                int shadowed(int n) {
                    int (*emit)(int) = twice;
                    return emit(n);
                }
                int outside_shadow(int n) {
                    {
                        int (*emit)(int) = twice;
                        n = emit(n);
                    }
                    return emit(n);
                }
                int member(int n) {
                    struct callbacks { int (*emit)(int); } ops = { twice };
                    return ops.emit(n);
                }
            "#,
        );
        let blocker = |name: &str| {
            exports
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
                .blocker
                .as_deref()
        };
        assert!(blocker("announce").is_some_and(|why| why.contains("static helper `relay`")));
        assert!(blocker("announce_fd").is_some_and(|why| why.contains("static helper `log_fd`")));
        assert!(blocker("outside_shadow").is_some_and(|why| why.contains("static helper `emit`")));
        assert!(blocker("log_value").is_some_and(|why| why.starts_with("prints (`printf`)")));
        assert!(
            blocker("add_logged")
                .is_some_and(|why| why.starts_with("prints through helper `log_value`")),
            "{:?}",
            blocker("add_logged")
        );
        assert!(
            blocker("countdown_logged")
                .is_some_and(|why| why.starts_with("prints through helper `log_value`")),
            "{:?}",
            blocker("countdown_logged")
        );
        assert!(
            blocker("start_countdown")
                .is_some_and(|why| why.starts_with("prints through helper `countdown_logged`")),
            "{:?}",
            blocker("start_countdown")
        );
        for name in ["quiet", "shadowed", "member"] {
            assert_eq!(blocker(name), None, "{name}");
        }
    }

    #[test]
    fn printing_helpers_use_calls_and_their_own_parameter_scope() {
        let exports = exports(
            "demo.c",
            r#"
                #include <stdio.h>
                static int emit(int n) { printf("%d\n", n); return n; }
                static int twice(int n) { return n * 2; }
                int commented(int n) {
                    int (/* note */ *emit)(int) = twice;
                    return emit(n);
                }
                int comment_before_callee(int n) { return (/* note */ emit)(n); }
                static int (*relay(int (*emit)(int), int n))(int) {
                    emit(n);
                    return twice;
                }
                int callback(int n) { return relay(twice, n)(n); }
                static int identity(int n) { int printf(const char *, ...); return n; }
                int prototype(int n) { return identity(n); }
                static int init_print(int n) { int written = printf("%d\n", n); return written; }
                int initializer(int n) { return init_print(n); }
            "#,
        );
        let kept: Vec<_> = exports
            .iter()
            .filter(|entry| entry.blocker.is_some())
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(kept, ["comment_before_callee", "initializer"]);
    }

    #[test]
    fn reads_drop_in_candidates() {
        let source = "#include \"text.h\"\n#include <string.h>\n\
            int word_count(const char *text) { return 0; }\n\
            static int helper(int x) { return x; }\n\
            unsigned long checksum(const char *data, size_t len) { return 0; }\n\
            char *dup(const char *s) { return strdup(s); }\n\
            void fill(char *out, int n) {}\n\
            double mean(const double *xs, int n) { return 0; }\n\
            int sum(int count, ...) { return 0; }\n\
            int main(void) { return 0; }\n";
        let found = exports("text.c", source);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["word_count", "checksum", "dup", "fill", "mean", "sum"]
        );
        assert!(found[0].blocker.is_none());
        assert_eq!(found[0].params[0].ts_type, "string");
        assert_eq!(
            found[0].prototype.as_deref(),
            Some("int word_count(const char *text)")
        );
        assert_eq!(found[1].params[1].native_type.as_deref(), Some("size_t"));
        assert!(
            found[2]
                .blocker
                .as_deref()
                .unwrap()
                .contains("returns a pointer")
        );
        assert!(found[3].blocker.is_none());
        assert_eq!(found[3].params[0].ts_type, "buffer");
        assert_eq!(found[3].params[1].ts_type, "len:0");
        assert!(found[4].blocker.as_deref().unwrap().contains("pointer"));
        assert!(found[5].blocker.as_deref().unwrap().contains("variadic"));
        assert!(defines_main(source));
    }

    #[test]
    fn parenthesized_declarators_keep_their_name_and_type() {
        let found = exports(
            "ops.c",
            "int (paren)(int a) { return a; }\n\
             char *(tail)(const char *s) { return (char *)s; }\n\
             int (*pick(int which))(int) { return 0; }\n\
             int (*row(int a))[3] { return 0; }\n\
             int deref(int (*p)) { return *p; }\n\
             int len(const char (*s)) { return s[0]; }\n\
             int plain(int (n)) { return n; }\n\
             int grid(const double (*m)[3]) { return (int)m[0][0]; }\n\
             int apply(int (*f)(int), int (*)(int)) { return f(1); }\n\
             int (main)(void) { return 0; }\n",
        );
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "paren", "tail", "pick", "row", "deref", "len", "plain", "grid", "apply"
            ]
        );
        let blocker = |i: usize| found[i].blocker.as_deref();
        let param = |i: usize| {
            let p = &found[i].params[0];
            (p.name.as_str(), p.native_type.as_deref().unwrap())
        };
        assert_eq!((blocker(0), param(0)), (None, ("a", "int")));
        assert_eq!(found[1].native_return.as_deref(), Some("char*"));
        assert_eq!((blocker(1), found[1].returns.as_str()), (None, "ptr:0"));
        assert_eq!(blocker(2), Some("returns a function pointer"));
        assert_eq!(param(2), ("which", "int"));
        assert_eq!(blocker(3), Some("returns a pointer to an array"));
        assert_eq!(param(4), ("p", "int*"));
        assert_eq!((blocker(5), param(5)), (None, ("s", "const char*")));
        assert_eq!(found[5].params[0].ts_type, "string");
        assert_eq!((blocker(6), param(6)), (None, ("arg0", "int")));
        assert!(blocker(7).unwrap().contains("ownership must be designed"));
        assert_eq!(blocker(8), Some("takes a function pointer"));
        assert_eq!(found[8].params[1].ts_type, "unknown");
        // An attribute beside the name does not make it a function type.
        let found = exports(
            "attr.c",
            "int gnu(int (__attribute__((unused)) n)) { return 0; }\n\
             int short_form(int (__attribute((unused)) n)) { return 0; }\n\
             int two(int (__attribute__(( unused, __deprecated__ )) n)) { return 0; }\n\
             int c23(int (n [[maybe_unused]])) { return 0; }\n\
             int scoped(int (n [[gnu::unused]])) { return 0; }\n",
        );
        assert_eq!(found.len(), 5);
        for f in &found {
            assert_eq!(f.blocker, None, "{}", f.name);
            assert_eq!(
                f.params[0].native_type.as_deref(),
                Some("int"),
                "{}",
                f.name
            );
        }
        // Without a `*`, a function type is still a pointer to one.
        let found = exports(
            "f.c",
            "int one(int (int)) { return 0; }\n\
             int none(int (void)) { return 0; }\n\
             int empty(int ()) { return 0; }\n\
             int two(int (int a, int b)) { return 0; }\n\
             int wide(int (__attribute__((vector_size(16))) n)) { return 0; }\n\
             int mixed(int (__attribute__((unused, vector_size(16))) n)) { return 0; }\n\
             int (accept(int (void))) { return 0; }\n",
        );
        assert_eq!(found.len(), 7);
        for f in &found {
            assert_eq!(
                f.blocker.as_deref(),
                Some("takes a function pointer"),
                "{}",
                f.name
            );
        }
        assert!(defines_main("int (main)(void) { return 0; }\n"));
        let found = exports(
            "a.c",
            "int old [[deprecated]] (int x) { return x; }\n\
             int (__cdecl conv)(int x) { return x; }\n\
             int (/* no macro */ noted)(int x) { return x; }\n",
        );
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["old", "conv", "noted"]);
    }

    #[test]
    fn an_array_pointer_and_a_string_with_a_length_stay_in_c() {
        // One-cell outs for an array read out of bounds, and a random length over a literal reads
        // past it: both recorded as garbage and `SIGSEGV`, so the functions are kept.
        let found = exports(
            "a.c",
            "int sum_arr(int *xs, int n) { return xs[0] + n; }\n\
             void double_all(int *xs, int n) { xs[0] *= 2; }\n\
             int count_a(const char *s, size_t len) { return (int)len; }\n\
             void swap(int *a, int *b) { int t = *a; *a = *b; *b = t; }\n",
        );
        for f in &found[..3] {
            assert!(
                f.blocker
                    .as_deref()
                    .is_some_and(|b| b.contains("separate parameters")),
                "{}: {:?}",
                f.name,
                f.blocker
            );
        }
        assert_eq!(found[3].blocker, None);
    }

    #[test]
    fn pairs_pointers_with_lengths_and_resolves_typedefs() {
        let header = "typedef uint32_t Checksum;\ntypedef Checksum Alias;\n\
            typedef enum { ROUND_DOWN, ROUND_UP } Rounding;\ntypedef struct Ctx Ctx;\n";
        let mut defs = HashMap::new();
        collect_typedefs(header, &mut defs);
        let dir = std::env::temp_dir().join(format!("ra-typedefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.h"), header).unwrap();
        use_typedefs(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let source = "Alias update(Alias sum, const uint8_t *buf, size_t len) { return sum; }\n\
            int decode(uint8_t *out, const char *in, int out_size) { return 0; }\n\
            char *encode(char *out, int out_size, const uint8_t *in, int in_size) { return out; }\n\
            int reduce(int *num, int *den, int64_t n, int64_t d, enum Mode m, Rounding r) { return 0; }\n\
            char *find(const char *hay, const char *needle) { return (char *)hay; }\n\
            char *copy(const char *s) { return strdup(s); }\n\
            void sum16(uint8_t *dst, const uint8_t *src, size_t len) {}\n\
            int init(Ctx *ctx) { return 0; }\n";
        let found = exports("u.c", source);
        let kinds = |i: usize| -> Vec<&str> {
            found[i].params.iter().map(|p| p.ts_type.as_str()).collect()
        };
        assert_eq!(found[0].native_return.as_deref(), Some("uint32_t"));
        assert_eq!(kinds(0), ["int", "bytes", "len:1"]);
        assert_eq!(kinds(1), ["buffer", "string", "len:0"]);
        assert_eq!(kinds(2), ["buffer", "len:0", "bytes", "len:2"]);
        assert_eq!(found[2].returns, "ptr:0");
        assert_eq!(kinds(3), ["out", "out", "int", "int", "int", "int"]);
        assert!(found[3].blocker.is_none());
        assert_eq!(found[4].returns, "ptr:0");
        assert!(
            found[5]
                .blocker
                .as_deref()
                .unwrap()
                .contains("who frees it")
        );
        assert!(
            found[6]
                .blocker
                .as_deref()
                .unwrap()
                .contains("size is not a parameter")
        );
        assert!(found[7].blocker.is_some());
        assert!(defs.contains_key("Rounding"));
        assert!(in_arch_dir("libavutil/x86/cpu.c") && !in_arch_dir("libavutil/crc.c"));
    }

    #[test]
    fn a_returned_pointer_names_the_parameter_it_points_into() {
        let source = "char *second(const char *a, const char *b) { return (char *)b + 1; }\n\
            char *first(const char *a, const char *b) { return (char *)a; }\n\
            char *tail(const char *s, const char *other) { const char *p = s; return (char *)p; }\n\
            char *same(const char *s, const char *other) { return s[0] ? (char *)s : (char *)s + 1; }\n\
            char *none(const char *s, const char *other) { return NULL; }\n\
            char *into_out(const char *a, char *out, int out_size) { return out + 1; }\n\
            char *choose(int flag, const char *a, const char *b) { return flag ? (char *)a : (char *)b; }\n\
            char *literal(const char *s) { return \"fallback\"; }\n\
            char *foreign(const char *s) { return outside; }\n\
            char *copy(const char *s) { return strdup(s); }\n";
        let found = exports("r.c", source);
        let by = |name: &str| found.iter().find(|f| f.name == name).unwrap();
        assert_eq!(by("second").returns, "ptr:1");
        assert!(by("second").blocker.is_none(), "{:?}", by("second").blocker);
        assert_eq!(by("first").returns, "ptr:0");
        assert_eq!(by("tail").returns, "ptr:0");
        assert_eq!(by("same").returns, "ptr:0");
        assert_eq!(by("none").returns, "ptr:0");
        assert_eq!(by("into_out").returns, "ptr:1");
        assert!(
            by("into_out").blocker.is_none(),
            "{:?}",
            by("into_out").blocker
        );
        assert!(by("choose").blocker.is_some());
        assert!(by("literal").blocker.is_some());
        assert!(by("foreign").blocker.is_some());
        assert!(
            by("copy")
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("who frees it"))
        );
    }

    #[test]
    fn passes_structs_of_scalars_by_value_and_char_pointer_pointers() {
        let header = "typedef int64_t Big;\n\
            typedef struct AVRational { int num; int den; } AVRational;\n\
            struct pair { Big a, b; };\ntypedef struct pair Pair;\n\
            typedef struct { int *p; } Holder;\nstruct bits { int a : 3; };\n";
        let dir = std::env::temp_dir().join(format!("ra-structs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.h"), header).unwrap();
        use_typedefs(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let source = "AVRational mul(AVRational b, const AVRational c) { return b; }\n\
            Pair swap(struct pair p) { return p; }\n\
            int start(const char *str, const char *pfx, const char **ptr) { return 0; }\n\
            long parse(const char *s, char **end) { return 0; }\n\
            int held(Holder h) { return 0; }\n\
            int bits(struct bits b) { return 0; }\n\
            int token(const char **buf) { return 0; }\n";
        let found = exports("s.c", source);
        let rational = "struct:AVRational:int num,int den";
        assert!(found[0].blocker.is_none(), "{:?}", found[0].blocker);
        assert_eq!(found[0].params[0].ts_type, rational);
        assert_eq!(found[0].params[1].ts_type, rational);
        assert_eq!(found[0].returns, rational);
        assert_eq!(
            found[1].params[0].ts_type,
            "struct:struct pair:int64_t a,int64_t b"
        );
        assert_eq!(found[1].returns, "struct:Pair:int64_t a,int64_t b");
        assert_eq!(found[2].params[2].ts_type, "outptr:0");
        assert_eq!(found[3].params[1].ts_type, "outptr:0");
        assert!(found[4].blocker.is_some());
        assert!(
            found[5]
                .blocker
                .as_deref()
                .unwrap()
                .contains("not all of its fields")
        );
        assert!(
            found[6]
                .blocker
                .as_deref()
                .unwrap()
                .contains("pointer to a pointer")
        );
    }

    #[test]
    fn an_out_pointer_written_from_another_argument_is_refused() {
        let source = "int pick(const char *a, const char *b, const char **out) { *out = b + 1; return 0; }\n\
            int tok(const char *s, const char *delim, const char **end) { *end = s + 1; return 0; }\n\
            int clear(const char *s, const char **end) { *end = NULL; return 0; }\n";
        let found = exports("t.c", source);
        let pick = found.iter().find(|f| f.name == "pick").unwrap();
        let why = pick.blocker.as_deref().unwrap_or_default();
        assert!(
            why.contains("from `b`") && why.contains("relative to `a`"),
            "{why}"
        );
        let tok = found.iter().find(|f| f.name == "tok").unwrap();
        assert!(tok.blocker.is_none(), "{:?}", tok.blocker);
        assert_eq!(tok.params[2].ts_type, "outptr:0");
        let clear = found.iter().find(|f| f.name == "clear").unwrap();
        assert!(clear.blocker.is_none(), "{:?}", clear.blocker);
    }

    #[test]
    fn out_pointer_refuses_reassigned_cursors_and_alternate_spelling() {
        for write in [
            "const char *p = a; p = b; *out = p;",
            "(*out) = b;",
            "out[0] = b;",
            "a = b; *out = a;",
        ] {
            let src = format!(
                "int pick(const char *a, const char *b, const char **out) {{ {write} return 0; }}"
            );
            let found = exports("t.c", &src);
            assert!(found[0].blocker.is_some(), "{src}");
        }
    }

    #[test]
    fn casted_null_can_clear_an_out_pointer_but_a_cast_cannot_hide_a_foreign_base() {
        for (value, blocked) in [
            ("(const char *)0", false),
            ("((void *)(0))", false),
            ("((const char *)b)", true),
        ] {
            let src = format!(
                "int clear(const char *a, const char *b, const char **out) {{ *out = {value}; return 0; }}"
            );
            assert_eq!(exports("t.c", &src)[0].blocker.is_some(), blocked, "{src}");
        }
    }

    #[test]
    fn local_struct_tags_and_commented_pragmas_cannot_change_the_abi() {
        let src = r#"
#pragma pack(push, 1)
/*
#pragma pack(pop)
*/
struct Packed { char tag; int value; };
#pragma pack(pop)
struct S { int x; };
struct T { int x; };
int width(struct S p) { struct S { int x; int y; }; return p.x; }
int same(struct T p) { struct T { int x; }; return p.x; }
"#;
        let tree = syntax::parse(&language(), src).unwrap();
        let (mut bodies, mut aliases, mut refused) = Default::default();
        collect_structs(
            tree.root_node(),
            src,
            &mut bodies,
            &mut aliases,
            &mut refused,
        );
        assert!(refused["struct Packed"].contains("packed"));
        assert!(refused["struct S"].contains("different fields"));
        assert!(!bodies.contains_key("struct S"));
        assert_eq!(bodies["struct T"].len(), 1);
    }

    #[test]
    fn disabled_pack_does_not_change_the_active_layout() {
        let src = "#if 0\n#if 1\n#pragma pack(1)\n#endif\n#elif 0\n#pragma pack(2)\n#endif\nstruct S { int i; };";
        assert!(pragma_pack_ranges(src).is_empty());
        let src = "#if 0\n#else\n#pragma pack(1)\n#endif\n#if 1\n#else\n#pragma pack(pop)\n#endif\nstruct S { int i; };";
        assert_eq!(pragma_pack_ranges(src)[0].1, src.len());
    }

    #[test]
    fn out_pointer_accepts_integer_spelling_of_zero_only() {
        for (index, blocked) in [
            ("0u", false),
            ("0x00UL", false),
            ("00", false),
            ("1L", true),
            ("n", true),
        ] {
            let source =
                format!("int f(const char *s, const char **out) {{ out[{index}] = s; return 0; }}");
            assert_eq!(
                exports("t.c", &source)[0].blocker.is_some(),
                blocked,
                "{source}"
            );
        }
    }

    #[test]
    fn an_alias_cannot_revive_a_layout_rejected_within_a_file() {
        let dir = std::env::temp_dir().join(format!("ra-c-alias-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("first.h"), "struct S { int x; };").unwrap();
        std::fs::write(dir.join("other.c"),"struct S { double y; }; typedef struct S Alias; void f(void) { struct S { int y; }; } typedef struct Good { int z; } Valid;").unwrap();
        let (_, layouts, refused) = project_types(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(layouts.contains_key("Valid"));
        for name in ["Alias", "struct S"] {
            assert!(!layouts.contains_key(name));
            assert!(refused[name].contains("different fields"));
        }
    }

    #[test]
    fn pack_state_is_joined_across_feasible_branches() {
        for directives in [
            "#if 0\n#elifdef FEATURE\n#pragma pack(1)\n#endif",
            "#if 0\n#elifndef FEATURE\n#pragma pack(1)\n#endif",
            "#if FEATURE\n#pragma pack(push, 1)\n#else\n#pragma pack(pop)\n#endif",
            "#ifdef A\n#if B\n#pragma pack(1)\n#endif\n#elif 0\n#pragma pack()\n#endif",
            "#pragma pack(2)\n#if FEATURE\n#pragma pack()\n#endif",
            "#if FEATURE\n#pragma pack(1)\n#pragma pack(push, 8)\n#else\n#pragma pack(push, 8)\n#endif\n#pragma pack(pop)",
        ] {
            let src = format!(
                "{directives}\nstruct S {{ char c; int n; }};\n#pragma pack()\nstruct T {{ int n; }};"
            );
            let ranges = pragma_pack_ranges(&src);
            let packed = |s| {
                ranges
                    .iter()
                    .any(|&(lo, hi)| (lo..hi).contains(&src.find(s).unwrap()))
            };
            assert!(packed("struct S"), "{src}");
            assert!(!packed("struct T"), "{src}");
        }
        for directives in [
            "#if 0\n#pragma pack(1)\n#endif",
            "#if FEATURE\n#pragma pack(push, 1)\n#pragma pack(pop)\n#else\n#pragma pack()\n#endif",
            "#if 1\n#elifdef FEATURE\n#pragma pack(1)\n#endif",
            "#if 1\n#elifndef FEATURE\n#pragma pack(1)\n#endif",
            "#if 1\n#pragma pack()\n#elif FEATURE\n#pragma pack(1)\n#endif",
        ] {
            let src = format!("{directives}\nstruct S {{char c; int n;}};");
            assert!(
                !pragma_pack_ranges(&src)
                    .iter()
                    .any(|&(lo, hi)| (lo..hi).contains(&src.find("struct S").unwrap()))
            );
        }
    }

    #[test]
    fn splice_before_classifying_c_directives_and_keep_original_offsets() {
        for eol in ["\n", "\r\n"] {
            let src = "#define X \\\n#if 0\n#pragma pa\\\nck(1)\nstruct S { char c; int n; };\n#pragma pack()\n".replace('\n',eol);
            let ranges = pragma_pack_ranges(&src);
            assert_eq!(
                ranges,
                [(src.find("struct S").unwrap(), src.rfind("#pragma").unwrap())]
            );
        }
        assert!(pragma_pack_ranges("// comment \\\n#pragma pack(1)\nstruct T {};").is_empty());
        assert!(pragma_pack_ranges("#if \\\n0\n#pragma pack(1)\n#endif\nstruct T {};").is_empty());
    }

    #[test]
    fn pragma_whitespace_comments_and_nested_alignment_are_respected() {
        let src = "# pragma  pack (push, 1) // fields\nA\n#pragma pack(push, 2)\nB\n#pragma pack(pop)\nC\n#pragma pack(pop)\nD";
        let ranges = pragma_pack_ranges(src);
        assert_eq!(ranges.len(), 1);
        let (start, end) = ranges[0];
        assert_eq!(
            &src[start..end],
            "A\n#pragma pack(push, 2)\nB\n#pragma pack(pop)\nC\n"
        );
    }

    #[test]
    fn project_types_parsed_in_parallel_match_one_file_at_a_time() {
        let root = std::env::temp_dir().join(format!("ra-types-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // The same names defined in many files, a struct made opaque by a later file, and a
        // typedef chain: what wins depends on the order the files are folded in.
        for i in 0..40 {
            let ty = ["int", "long", "unsigned char"][i % 3];
            let opaque = if i % 7 == 0 {
                "struct s0 { int *p; };\n"
            } else {
                ""
            };
            let text = format!(
                "typedef {ty} Dup;\ntypedef Dup Chain{i};\nstruct s{i} {{ Dup a; int b; }};\n\
                 struct s0 {{ Dup x; }};\ntypedef struct s{i} Alias{};\n{opaque}",
                i % 5
            );
            std::fs::write(root.join(format!("f{i}.h")), text).unwrap();
        }
        let (mut raw, mut bodies, mut aliases) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut refused = HashMap::new();
        for entry in crate::walk::builder(&root)
            .require_git(false)
            .build()
            .flatten()
        {
            if entry.path().extension().is_some_and(|e| e == "h") {
                let source = std::fs::read_to_string(entry.path()).unwrap();
                let tree = syntax::parse(&language(), &source).unwrap();
                collect_typedefs_in(tree.root_node(), &source, &mut raw);
                collect_structs(
                    tree.root_node(),
                    &source,
                    &mut bodies,
                    &mut aliases,
                    &mut refused,
                );
            }
        }
        let (types, structs, _) = project_types(&root);
        std::fs::remove_dir_all(&root).unwrap();
        // The folded `raw` resolves through chains; compare the entries that need no resolving.
        assert_eq!(
            types.get("Dup"),
            raw.get("Dup").filter(|t| scalar(t).is_some())
        );
        assert!(types.len() >= 2);
        for (name, fields) in &bodies {
            if let Some(got) = structs.get(name) {
                assert_eq!(got.len(), fields.len(), "{name}");
            }
        }
        assert_eq!(
            structs.contains_key("struct s0"),
            bodies.contains_key("struct s0")
        );
        // An alias is there only when the struct it names is (`struct s0` may end up opaque).
        assert_eq!(
            structs.contains_key("Alias0"),
            aliases
                .get("Alias0")
                .is_some_and(|target| structs.contains_key(target))
        );
    }

    #[test]
    fn an_opaque_struct_drops_earlier_files_and_a_later_definition_restores_it() {
        let int_x: Fields = vec![("int".into(), "x".into())];
        // The walk is not sorted: write the files, read the order they are walked in, then give
        // the first walked file the definition, the second the opaque one and the third a
        // redefinition.
        let texts = [
            "struct S { int x; };\n",
            "struct S { int *p; };\n",
            "struct S { int x; };\n",
        ];
        let root = std::env::temp_dir().join(format!("ra-opaque-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a.h", "b.h", "c.h"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let walked: Vec<PathBuf> = crate::walk::builder(&root)
            .require_git(false)
            .build()
            .flatten()
            .map(ignore::DirEntry::into_path)
            .filter(|p| p.extension().is_some_and(|e| e == "h"))
            .collect();
        assert_eq!(walked.len(), 3);
        for (path, text) in walked.iter().zip(texts) {
            std::fs::write(path, text).unwrap();
        }
        // Definition, then opaque: gone. Empty the last file instead of removing it, so its
        // directory entry (and so the walk order) stays put when it is rewritten below.
        std::fs::write(&walked[2], "").unwrap();
        let (_, structs, _) = project_types(&root);
        assert!(!structs.contains_key("struct S"), "{structs:?}");
        // Definition, opaque, then a redefinition: the last one stands.
        std::fs::write(&walked[2], texts[2]).unwrap();
        let (_, structs, _) = project_types(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(structs.get("struct S"), Some(&int_x));
    }

    #[test]
    fn counts_the_implementations_ported_functions_call() {
        let root = std::env::temp_dir().join(format!("ra-called-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let write = |p: &str, t: &str| std::fs::write(root.join(p), t).unwrap();
        write(
            "lib/crc.h",
            "unsigned crc(const unsigned char *b, unsigned long n);\n",
        );
        write(
            "lib/crc.c",
            "unsigned crc(const unsigned char *b, unsigned long n) { return n; }\n",
        );
        write("lib/print.h", "void print(const char *s);\n");
        write("lib/print.c", "void print(const char *s) {}\n");
        write(
            "lib/wrap.c",
            "#include \"lib/crc.h\"\n#include \"print.h\"\n\
             unsigned one(const unsigned char *b, unsigned long n) { return crc(b, n); }\n\
             void kept(const char *s) { print(s); }\n",
        );
        let found = called_implementations(&root, "lib/wrap.c", &["one"]);
        assert_eq!(found, [root.join("lib/crc.c")]);
        let both = called_implementations(&root, "lib/wrap.c", &["one", "kept"]);
        assert_eq!(both.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scans_c_risks() {
        let facts = scan(
            "#include \"a.h\"\n#include <stdlib.h>\nint f(int *p) { int *q = malloc(4); for (;;) {} return *p / 2; }\n",
        );
        assert!(
            facts.risks.contains_key(&Risk::Pointers)
                && facts.risks.contains_key(&Risk::DivisionSemantics)
        );
        let specs: Vec<&str> = facts.imports.iter().map(|i| i.specifier.as_str()).collect();
        assert_eq!(specs, ["a.h", "<stdlib.h>"]);
    }

    #[test]
    fn finds_exports_and_main_inside_preprocessor_and_extern_c_blocks() {
        let src = "#ifndef GUARD_C\n\
                   #define GUARD_C\n\
                   #ifdef FEATURE\n\
                   static void log_msg(void) { puts(\"hi\"); }\n\
                   int feat(int x) { return x + 1; }\n\
                   int notify(int x) { log_msg(); return x; }\n\
                   #endif\n\
                   extern \"C\" {\n\
                   int in_extern_c(int x) { return x * 2; }\n\
                   }\n\
                   #if 0\n\
                   int absent(int x) { return x + 1; }\n\
                   int main(void) { return 0; }\n\
                   #endif\n\
                   #if 1\n\
                   int picked(int x) { return x + 1; }\n\
                   #else\n\
                   int picked(int x) { return x + 2; }\n\
                   #endif\n\
                   #ifdef ALT\n\
                   int branch_fn(int x) { return x + 1; }\n\
                   #else\n\
                   int branch_fn(int x) { return x + 2; }\n\
                   #endif\n\
                   #endif\n";
        let fns = exports("guarded.c", src);
        let summary: Vec<(&str, bool)> = fns
            .iter()
            .map(|f| (f.name.as_str(), f.blocker.is_none()))
            .collect();
        assert_eq!(
            summary,
            [
                ("feat", false),
                ("notify", false),
                ("in_extern_c", true),
                ("picked", true),
                ("branch_fn", false),
            ]
        );
        assert_eq!(fns[0].blocker.as_deref(), Some(CONDITIONAL));
        assert!(
            fns[1]
                .blocker
                .as_deref()
                .is_some_and(|b| b.contains("prints")),
            "{:?}",
            fns[1].blocker
        );
        assert_eq!(fns[4].blocker.as_deref(), Some(CONDITIONAL));
        assert!(!defines_main(src));
        assert!(!defines_main(
            "#ifdef STANDALONE\nint main(void) { return 0; }\n#endif\n"
        ));
        assert!(defines_main(
            "#if 1\nint main(void) { return 0; }\n#endif\n"
        ));
        assert!(defines_main(
            "#ifndef APP_C\n#define APP_C\nint main(void) { return 0; }\n#endif\n"
        ));
        assert!(defines_main("extern \"C\" int main(void) { return 0; }\n"));
    }

    #[test]
    fn library_with_an_ifdef_self_test_main_keeps_its_exports() {
        let src = "int add(int a, int b) { return a + b; }\n\
                   #ifdef TEST_MAIN\n\
                   int main(void) { return add(1, 2) == 3 ? 0 : 1; }\n\
                   #endif\n";
        assert!(!defines_main(src));
        let fns = exports("lib.c", src);
        assert_eq!(fns.len(), 1);
        assert_eq!(fns[0].name, "add");
        assert_eq!(fns[0].blocker, None);
    }

    #[test]
    fn discover_recognizes_gnumakefile_and_lowercase_makefile_manifests() {
        let root = crate::app::temp_dir("c-gnumakefile").unwrap();
        std::fs::create_dir_all(root.join("sub_gnu")).unwrap();
        std::fs::create_dir_all(root.join("sub_lower")).unwrap();
        std::fs::write(root.join("sub_gnu/GNUmakefile"), "all:\n").unwrap();
        std::fs::write(root.join("sub_gnu/a.c"), "int a(void) { return 1; }\n").unwrap();
        std::fs::write(root.join("sub_lower/makefile"), "all:\n").unwrap();
        std::fs::write(root.join("sub_lower/b.c"), "int b(void) { return 2; }\n").unwrap();
        let ws = discover(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let dirs: Vec<&str> = ws.packages.iter().map(|p| p.dir.as_str()).collect();
        assert!(dirs.contains(&"sub_gnu"), "missing sub_gnu in {dirs:?}");
        assert!(dirs.contains(&"sub_lower"), "missing sub_lower in {dirs:?}");
    }

    #[test]
    fn resolve_type_strips_top_level_pointer_qualifiers() {
        assert_eq!(resolve_type("char * const"), "char*");
        assert_eq!(resolve_type("const char * const"), "const char*");
        assert_eq!(resolve_type("int * restrict"), "int*");
    }

    #[test]
    fn pointee_strips_top_level_pointer_qualifiers() {
        assert_eq!(pointee("char * const"), Some(("char".into(), false)));
        assert_eq!(pointee("const char * const"), Some(("char".into(), true)));
        assert_eq!(pointee("int * restrict"), Some(("int".into(), false)));
    }

    #[test]
    fn a_function_with_hidden_visibility_stays_in_c() {
        let source = r#"
__attribute__((visibility("hidden"))) int one(int x) { return x; }
int __attribute__ ((__visibility__ ("hidden"))) two(int x) { return x; }
int three(int x) __attribute__((visibility("hidden")));
int three(int x) { return x; }
__attribute__((visibility("internal"))) int four(int x) { return x; }
[[gnu::visibility("hidden")]] int five(int x) { return x; }
#ifdef __GNUC__
extern int six(int x) __attribute__((visibility("hidden")));
#endif
int six(int x) { return x; }
__attribute__((visibility("default"))) int seen(int x) { return x; }
__attribute__((noinline)) int quoted(int x) { return x + ("visibility(\"hidden\")" == 0); }
"#;
        let kept: Vec<_> = exports("m.c", source)
            .into_iter()
            .filter(|f| f.blocker.as_deref() == Some(HIDDEN))
            .map(|f| f.name)
            .collect();
        assert_eq!(kept, ["one", "two", "three", "four", "five", "six"]);
    }
}
