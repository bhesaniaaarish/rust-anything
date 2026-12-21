//! Unit checks of the port, kept out of `src/` so that `gate`'s `size` check counts only the
//! port's own code.

use ts_ignore_rs::port::ignores;

#[test]
fn letter_case_does_not_matter() {
    let ignores = |path: &str| ignores(vec!["Foo.TXT".into()], path.into());
    assert_eq!(ignores("foo.txt"), Ok(true));
    assert_eq!(ignores("foo.md"), Ok(false));
}

#[test]
fn a_comment_is_never_read_as_a_pattern() {
    let ignores = |pattern: &str| ignores(vec![pattern.into()], "a".into());
    assert_eq!(ignores("# [/"), Ok(false));
    assert!(ignores(" # [/").is_err());
}
