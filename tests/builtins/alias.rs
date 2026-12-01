//! The `alias` built-in. How aliases are substituted is in `tests/aliases.rs`.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn defines_and_shows_an_alias() {
    let output = run_shell("alias ll='ls -l'\nalias ll\n");

    assert_eq!(stdout(&output), "ll='ls -l'\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn without_operands_lists_all_sorted_and_quoted_for_reinput() {
    let output = run_shell("alias b=2 a='x y' q=\"it's\"\nalias\n");

    assert_eq!(stdout(&output), "a='x y'\nb='2'\nq='it'\\''s'\n");
}

#[test]
fn the_listing_can_be_read_back() {
    let output = run_shell(
        "alias q=\"it's\" a='x y'\nl=$(alias | tr '\\n' ' ')\nunalias -a\neval \"alias $l\"\nalias\n",
    );

    assert_eq!(stdout(&output), "a='x y'\nq='it'\\''s'\n");
}

#[test]
fn an_unknown_name_fails_and_the_others_are_processed() {
    let output = run_shell("alias a=1\nalias nope a b=2\necho $?\nalias\n");

    assert_eq!(stdout(&output), "a='1'\n1\na='1'\nb='2'\n");
    assert!(stderr(&output).contains("rush: alias: nope: not found"));
}

#[test]
fn redefining_replaces_and_an_empty_value_is_allowed() {
    let output = run_shell("alias a=1\nalias a=2 e=\nalias\n");

    assert_eq!(stdout(&output), "a='2'\ne=''\n");
}

#[test]
fn an_invalid_name_is_reported() {
    let output = run_shell("alias 'a b=c'\necho $?\nalias\n");

    assert_eq!(stdout(&output), "1\n");
    assert!(stderr(&output).contains("rush: alias: a b: invalid alias name"));
}

#[test]
fn is_inherited_by_a_subshell() {
    let output = run_shell("alias a=1\n(alias a)\nalias b=2\n(alias b)\n");

    assert_eq!(stdout(&output), "a='1'\nb='2'\n");
}

#[test]
fn a_subshell_does_not_change_the_aliases_of_the_shell() {
    let output = run_shell("(alias a=1)\nalias a\necho $?\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn an_invalid_option_is_a_usage_error() {
    let output = run_shell("alias -z\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
    assert!(stderr(&output).contains("-z: invalid option"));
}
