//! The Rust port of `src/ignores.ts`.

#![forbid(unsafe_code)]

use ignore::gitignore::GitignoreBuilder;

fn in_crate_syntax(pattern: &str) -> Result<String, String> {
    let (mut out, mut marks) = (String::new(), String::new());
    let (mut escaped, mut in_class, mut slash) = (false, false, false);
    let pattern = pattern.strip_prefix('\u{feff}').unwrap_or(pattern);
    for c in pattern.trim_end_matches(['\t', '\r', '\n']).chars() {
        if in_class && matches!(c, '!' | '^') && out.ends_with('[') {
            marks.push(c);
            continue;
        }
        if in_class && c == ']' {
            out.push_str(&std::mem::take(&mut marks));
        } else if !in_class && !escaped && matches!(c, '{' | '}') {
            out.push('\\');
        }
        in_class = (c == '[' && !escaped) || (in_class && c != ']');
        slash = in_class && (slash || c == '/');
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    if slash {
        return Err("SyntaxError: Invalid regular expression".into());
    }
    Ok(out)
}

/// Port of `ignores` (`src/ignores.ts:3`).
pub fn ignores(patterns: Vec<String>, path: String) -> Result<bool, String> {
    let error = |e: ignore::Error| format!("Error: {e}");
    let mut builder = GitignoreBuilder::new("");
    builder.allow_unclosed_class(false);
    builder.case_insensitive(true).map_err(error)?;
    for pattern in &patterns {
        let cut_short = pattern.ends_with('\\') && !pattern.ends_with("\\\\");
        if !cut_short && !pattern.trim().is_empty() && !pattern.starts_with('#') {
            let _ = builder.add_line(None, &in_crate_syntax(pattern)?);
        }
    }
    if path.is_empty() {
        return Err("TypeError: path must not be empty".into());
    }
    let after_dots = path.trim_start_matches('.');
    if after_dots.is_empty() || after_dots.starts_with('/') {
        return Err(format!(
            "RangeError: path should be a `path.relative()`d string, but got \"{path}\""
        ));
    }
    let rules = builder.build().map_err(error)?;
    let in_ignored_folder = path
        .match_indices('/')
        .any(|(end, _)| rules.matched(&path[..end], true).is_ignore());
    Ok(in_ignored_folder || (!path.ends_with('/') && rules.matched(&path, false).is_ignore()))
}
