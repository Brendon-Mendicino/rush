//! The `unalias` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn removes_the_named_aliases() {
    let output = run_shell("alias a=1 b=2 c=3\nunalias a c\nalias\n");

    assert_eq!(stdout(&output), "b='2'\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_removed_alias_is_not_substituted_any_more() {
    let output = run_shell("alias hi='echo hi'\nhi\nunalias hi\nhi\necho $?\n");

    assert_eq!(stdout(&output), "hi\n127\n");
}

#[test]
fn dash_a_removes_all() {
    let output = run_shell("alias a=1 b=2\nunalias -a\nalias\necho $?\n");

    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn an_unknown_name_fails_and_the_others_are_processed() {
    let output = run_shell("alias a=1 b=2\nunalias a nope b\necho $?\nalias\n");

    assert_eq!(stdout(&output), "1\n");
    assert!(stderr(&output).contains("rush: unalias: nope: not found"));
}

#[test]
fn without_operands_is_a_usage_error() {
    let output = run_shell("unalias\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
    assert!(stderr(&output).contains("usage: unalias"));
}
