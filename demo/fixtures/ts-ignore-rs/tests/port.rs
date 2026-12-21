use ts_ignore_rs::ignores;

#[test]
fn letter_case_does_not_matter() {
    assert!(matches!(
        ignores(vec!["Foo.TXT".into()], "foo.txt".into()),
        Ok(true)
    ));
    assert!(matches!(
        ignores(vec!["Foo.TXT".into()], "foo.md".into()),
        Ok(false)
    ));
}

#[test]
fn a_comment_is_never_read_as_a_pattern() {
    assert!(matches!(
        ignores(vec!["# [/]".into()], "a".into()),
        Ok(false)
    ));
    assert!(ignores(vec![" # [/".into()], "a".into()).is_err());
}
