//! The `command` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn runs_a_built_in_or_a_program() {
    let output = run_shell("command echo hi\ncommand cd /\npwd\n");

    assert_eq!(stdout(&output), "hi\n/\n");
}

#[test]
fn skips_functions() {
    let output = run_shell("echo() { printf 'fn\\n'; }\necho a\ncommand echo a\n");

    assert_eq!(stdout(&output), "fn\na\n");
}

#[test]
fn a_function_named_like_a_built_in_can_call_it_through_command() {
    let output = run_shell("cd() { command cd \"$@\"; echo cd done; }\ncd /\npwd\n");

    assert_eq!(stdout(&output), "cd done\n/\n");
}

#[test]
fn the_prefixes_of_a_special_built_in_do_not_stay() {
    let output = run_shell("X=1 export Y=2\necho $X\nX=3 command export Z=4\necho \"[$X]\"\n");

    assert_eq!(stdout(&output), "1\n[1]\n");
}

#[test]
fn an_error_of_a_special_built_in_does_not_exit_the_shell() {
    let output = run_shell("command shift 5\necho after $?\ncommand export 1x=y\necho again\n");

    assert!(stdout(&output).starts_with("after "), "{}", stdout(&output));
    assert!(stdout(&output).contains("again"));
    // Without command, the same error exits.
    let output = run_shell("shift 5\necho after\n");
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_redirection_error_of_a_special_built_in_does_not_exit_the_shell() {
    let output = run_shell("command : </nonexistent/file\necho after $?\n");

    assert_eq!(stdout(&output), "after 1\n");
}

#[test]
fn dash_p_searches_the_default_path() {
    let output = run_shell(
        "p=$PATH\nPATH=/nonexistent\ncommand -p ls / >/dev/null\na=$?\ncommand ls / >/dev/null 2>&1\nb=$?\nPATH=$p\necho $a $b\n",
    );

    assert_eq!(stdout(&output), "0 127\n");
}

#[test]
fn statuses_of_a_command_that_cannot_run() {
    let output = run_shell("command nope\necho $?\ncommand /\necho $?\n");

    assert_eq!(stdout(&output), "127\n126\n");
}

#[test]
fn dash_v_writes_names_paths_and_aliases() {
    let output = run_shell(
        "alias ll='ls -l'\nf() { :; }\ncommand -v ll\ncommand -v if\ncommand -v cd\ncommand -v exit\ncommand -v f\ncommand -v sh\n",
    );
    let out = stdout(&output);
    let lines: Vec<&str> = out.lines().collect();

    assert_eq!(&lines[..5], ["alias ll='ls -l'", "if", "cd", "exit", "f"]);
    assert!(
        lines[5].starts_with('/') && lines[5].ends_with("/sh"),
        "{}",
        lines[5]
    );
}

#[test]
fn dash_v_of_an_unknown_name_writes_nothing_and_gives_127() {
    let output = run_shell("command -v nope\necho $?\n");

    assert_eq!(stdout(&output), "127\n");
    assert!(!stderr(&output).contains("rush: command"));
}

#[test]
fn dash_big_v_describes_like_type() {
    let output = run_shell(
        "alias ll='ls -l'\nf() { :; }\ncommand -V ll\ncommand -V exit\ncommand -V f\ncommand -V nope\necho $?\n",
    );

    assert_eq!(
        stdout(&output),
        "ll is an alias for ls -l\nexit is a special shell builtin\nf is a shell function\n127\n"
    );
    assert!(stderr(&output).contains("rush: command: nope: not found"));
}

#[test]
fn dash_p_with_dash_v_uses_the_default_path() {
    let output = run_shell(
        "p=$PATH\nPATH=/nonexistent\na=$(command -p -v ls)\ncommand -v ls\nb=$?\nPATH=$p\necho \"$a\"\necho $b\n",
    );
    let out = stdout(&output);

    assert!(out.lines().next().unwrap().ends_with("/ls"), "{out}");
    assert!(out.ends_with("127\n"), "{out}");
}

#[test]
fn without_a_name_does_nothing() {
    let output = run_shell("command\necho $?\ncommand -p\necho $?\n");

    assert_eq!(stdout(&output), "0\n0\n");
}

#[test]
fn an_invalid_option_is_a_usage_error() {
    let output = run_shell("command -x ls\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
}

#[test]
fn double_dash_ends_the_options() {
    let output = run_shell("command -- echo hi\n");

    assert_eq!(stdout(&output), "hi\n");
}
