//! The `type` built-in, and `command -V`, which describes the same way.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn describes_each_kind_of_command() {
    let output = run_shell("alias ll='ls -l'\nf() { :; }\ntype ll if exit cd f sh\n");
    let out = stdout(&output);
    let lines: Vec<&str> = out.lines().collect();

    assert_eq!(lines[0], "ll is an alias for ls -l");
    assert_eq!(lines[1], "if is a shell keyword");
    assert_eq!(lines[2], "exit is a special shell builtin");
    assert_eq!(lines[3], "cd is a shell builtin");
    assert_eq!(lines[4], "f is a shell function");
    assert!(lines[5].starts_with("sh is /"), "{}", lines[5]);
    assert!(lines[5].ends_with("/sh"), "{}", lines[5]);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_special_built_in_wins_over_a_function_in_the_order() {
    let output = run_shell("cd() { :; }\ntype cd\n");

    assert_eq!(stdout(&output), "cd is a shell function\n");
}

#[test]
fn a_name_that_is_not_found_is_reported_and_gives_127() {
    let output = run_shell("type nope cd\necho $?\n");

    assert_eq!(stdout(&output), "cd is a shell builtin\n127\n");
    assert!(stderr(&output).contains("rush: type: nope: not found"));
}

#[test]
fn a_name_with_a_slash_is_the_file() {
    let output = run_shell("type /bin/sh\n");

    assert_eq!(stdout(&output), "/bin/sh is /bin/sh\n");
}

#[test]
fn a_hashed_program_is_a_tracked_alias() {
    let output = run_shell("hash sh\ntype sh\n");

    assert!(
        stdout(&output).contains("sh is a tracked alias for /"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn type_does_not_remember() {
    let output = run_shell("type sh >/dev/null\nhash\n");

    assert_eq!(stdout(&output), "");
}

#[test]
fn an_invalid_option_is_a_usage_error() {
    let output = run_shell("type -x ls\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
}
