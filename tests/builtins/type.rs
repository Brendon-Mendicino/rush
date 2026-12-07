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
    assert_eq!(lines[5], "f() { :; }");
    assert!(lines[6].starts_with("sh is /"), "{}", lines[6]);
    assert!(lines[6].ends_with("/sh"), "{}", lines[6]);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_special_built_in_wins_over_a_function_in_the_order() {
    let output = run_shell("cd() { :; }\ntype cd\n");

    assert_eq!(stdout(&output), "cd is a shell function\ncd() { :; }\n");
}

#[test]
fn a_function_is_shown_with_its_here_documents() {
    let output = run_shell("f() {\n  cat <<E\nbody $x\nE\n} >/dev/null\ntype f\n");

    assert_eq!(
        stdout(&output),
        "f is a shell function\nf() { cat <<E; } >/dev/null\nbody $x\nE\n"
    );
}

#[test]
fn command_v_gives_one_line_for_a_function() {
    let output = run_shell("f() { :; }\ncommand -V f\n");

    assert_eq!(stdout(&output), "f is a shell function\n");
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
