//! The errors of the normal mode: rustc-like diagnostics with the line of the
//! source and a mark under what caused the error. stderr is a pipe, so there
//! are no colours. The POSIX mode (`--posix`, `set -o posix`,
//! `POSIXLY_CORRECT`) keeps the one-line `rush: <message>` the other tests
//! assert on.

mod common;

use std::fs;

use common::{
    run, run_shell, run_shell_normal, shell_command, shell_command_normal, stderr, stdout, test_dir,
};

/// The shell in normal mode with `args`, in `dir`, no input.
fn rush(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut command = shell_command_normal(dir);
    command.args(args);
    run(command, "")
}

#[test]
fn a_syntax_error_points_at_its_token() {
    let output = rush(
        &test_dir("a_syntax_error_points_at_its_token"),
        &["-c", "if true; then fi"],
    );

    assert_eq!(
        stderr(&output),
        "error: syntax error
 --> <command string>:1:15
  |
1 | if true; then fi
  |               ^^ unexpected `fi`, expected a command
"
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_syntax_error_says_what_was_expected() {
    let output = rush(
        &test_dir("a_syntax_error_says_what_was_expected"),
        &["-c", "while true; echo; done"],
    );

    assert!(
        stderr(&output).contains("^^^^ unexpected `done`, expected `do` or a command"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_syntax_error_in_a_script_has_its_line() {
    let dir = test_dir("a_syntax_error_in_a_script_has_its_line");
    fs::write(dir.join("script"), "echo a\n\nif true; then\nfi\n").unwrap();

    let output = rush(&dir, &["script"]);

    assert_eq!(stdout(&output), "a\n");
    assert_eq!(
        stderr(&output),
        "error: syntax error
 --> script:4:1
  |
4 | fi
  | ^^ unexpected `fi`, expected a command
"
    );
}

#[test]
fn the_end_of_the_input_marks_what_is_never_closed() {
    let output = run_shell_normal("echo ok\nif true; then\n  echo \"a\n");

    assert_eq!(
        stderr(&output),
        "error: syntax error: unexpected end of file
 --> <stdin>:3:10
  |
3 |   echo \"a
  |        - ^ the input ends here
  |        |
  |        this quote is never closed
"
    );
    assert_eq!(stdout(&output), "ok\n");
}

#[test]
fn an_unclosed_compound_command() {
    let output = run_shell_normal("for i in a; do echo $i\n");

    assert!(
        stderr(&output).contains("this `do` is never closed"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_bad_substitution() {
    let output = run_shell_normal("echo ${a b}\n");

    assert!(
        stderr(&output).contains("^^ not a parameter expansion"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn command_not_found_marks_the_name() {
    let output = run_shell_normal("echo a\nnosuchcmd arg\n");

    assert_eq!(
        stderr(&output),
        "error: nosuchcmd: command not found
 --> <stdin>:2:1
  |
2 | nosuchcmd arg
  | ^^^^^^^^^
"
    );
    assert_eq!(output.status.code(), Some(127));
}

#[test]
#[ignore = "not done yet: an empty line between two diagnostics"]
fn errors_one_after_the_other_are_apart() {
    // Like rustc's: an empty line between two diagnostics.
    let err = stderr(&run_shell_normal("nosuch1\nnosuch2\n"));
    assert!(
        err.contains("1 | nosuch1\n  | ^^^^^^^\n\nerror: nosuch2: command not found\n"),
        "{err}"
    );

    // Also after the notes of a call.
    let err = stderr(&run_shell_normal("f() { nosuch; }\nf\nf\n"));
    assert!(
        err.contains("2 | f\n  | ^\n\nerror: nosuch: command not found\n"),
        "{err}"
    );

    // The one-line errors of the POSIX mode stay one per line.
    assert_eq!(
        stderr(&run_shell("nosuch1\nnosuch2\n")),
        "rush: nosuch1: command not found\nrush: nosuch2: command not found\n"
    );
}

#[test]
fn an_expansion_error_marks_the_expansion() {
    let output = run_shell_normal("echo \"a${u?boom}b\"\n");

    assert_eq!(
        stderr(&output),
        "error: u: boom
 --> <stdin>:1:8
  |
1 | echo \"a${u?boom}b\"
  |        ^^^^^^^^^
"
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn an_arithmetic_error_marks_the_expression() {
    let output = run_shell_normal("echo pre$((1/0))post\n");

    assert!(
        stderr(&output).contains("1 | echo pre$((1/0))post\n  |         ^^^^^^^^\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_readonly_assignment() {
    let output = run_shell_normal("readonly x=1\nx=2\n");

    assert!(
        stderr(&output).contains("2 | x=2\n  | ^^^ readonly\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_readonly_loop_variable_is_marked() {
    let output = run_shell_normal("readonly i\nfor i in a; do :; done\n");

    assert!(
        stderr(&output).contains("2 | for i in a; do :; done\n  |     ^ readonly\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_readonly_prefix_is_marked() {
    // A special built-in, a regular one, a function.
    for command in ["x=1 :", "x=1 cd .", "f() { :; }; x=1 f"] {
        let output = run_shell_normal(&format!("readonly x\n{command}\n"));
        let at = command.find("x=1").unwrap();

        assert!(
            stderr(&output).contains(&format!(
                "2 | {command}\n  | {}^^^ readonly\n",
                " ".repeat(at)
            )),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn redirection_errors_mark_their_word() {
    let output = run_shell_normal("echo hi >/nonexistent/x\necho 1 >&$EMPTY\n");
    let err = stderr(&output);

    assert!(
        err.contains("error: /nonexistent/x: No such file or directory\n --> <stdin>:1:10\n"),
        "{err}"
    );
    assert!(
        err.contains("^^^^^^ expands to no file name or to more than one"),
        "{err}"
    );
}

#[test]
fn an_empty_quoted_word_is_marked() {
    let output = rush(
        &test_dir("an_empty_quoted_word_is_marked"),
        &["-c", "cat < ''"],
    );

    assert_eq!(
        stderr(&output),
        "error: : No such file or directory
 --> <command string>:1:7
  |
1 | cat < ''
  |       ^^
"
    );
}

#[test]
fn a_built_in_error_marks_the_command() {
    let output = run_shell_normal("cd /nonexistent\n");

    assert_eq!(
        stderr(&output),
        "error: cd: /nonexistent: No such file or directory
 --> <stdin>:1:1
  |
1 | cd /nonexistent
  | ^^^^^^^^^^^^^^^
"
    );
}

#[test]
fn eval_dot_scripts_and_functions_name_their_text() {
    let dir = test_dir("eval_dot_scripts_and_functions_name_their_text");
    fs::write(dir.join("dotted"), "nosuch2\n").unwrap();
    let mut command = shell_command_normal(&dir);
    command.args(["-c", "eval nosuch1\n. ./dotted\nf() { nosuch3; }\nf\n"]);
    let err = stderr(&run(command, ""));

    assert!(err.contains(" --> <eval>:1:1\n"), "{err}");
    assert!(err.contains(" --> ./dotted:1:1\n"), "{err}");
    assert!(
        err.contains(" --> <command string>:3:7\n  |\n3 | f() { nosuch3; }\n  | -     ^^^^^^^\n"),
        "{err}"
    );
}

#[test]
fn an_error_in_a_function_shows_where_it_was_written() {
    let dir = test_dir("an_error_in_a_function_shows_where_it_was_written");
    fs::write(
        dir.join("script"),
        ":\n:\nf() {\n  echo ${u?boom}\n}\n:\nf\n",
    )
    .unwrap();

    let output = rush(&dir, &["script"]);

    assert_eq!(
        stderr(&output),
        "error: u: boom
 --> script:4:8
  |
3 | f() {
  | - in this function
4 |   echo ${u?boom}
  |        ^^^^^^^^^
  |
note: `f` was called here
 --> script:7:1
  |
7 | f
  | ^
"
    );
}

#[test]
fn a_function_of_a_dot_script_shows_its_file() {
    let dir = test_dir("a_function_of_a_dot_script_shows_its_file");
    fs::write(dir.join("lib"), "# a library\ng() { nosuch; }\n").unwrap();

    let output = rush(&dir, &["-c", ". ./lib\ng"]);

    assert!(
        stderr(&output).contains(" --> ./lib:2:7\n  |\n2 | g() { nosuch; }\n  | -     ^^^^^^\n"),
        "{}",
        stderr(&output)
    );
    // The call is in the text that called it.
    assert!(
        stderr(&output).contains("note: `g` was called here\n --> <command string>:2:1\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn each_call_gets_a_note_innermost_first() {
    let dir = test_dir("each_call_gets_a_note_innermost_first");
    fs::write(dir.join("script"), "f() {\n  nosuch\n}\ng() { f; }\ng\n").unwrap();

    let output = rush(&dir, &["script"]);

    assert_eq!(
        stderr(&output),
        "error: nosuch: command not found
 --> script:2:3
  |
1 | f() {
  | - in this function
2 |   nosuch
  |   ^^^^^^
  |
note: `f` was called here
 --> script:4:7
  |
4 | g() { f; }
  | -     ^
  | |
  | in this function
note: `g` was called here
 --> script:5:1
  |
5 | g
  | ^
"
    );
}

#[test]
fn an_error_in_another_text_still_gets_the_note() {
    // The mark is in the `eval` string, not under the function's name.
    let output = rush(
        &test_dir("an_error_in_another_text_still_gets_the_note"),
        &["-c", "f() { eval nosuch; }; f"],
    );

    assert_eq!(
        stderr(&output),
        "error: nosuch: command not found
 --> <eval>:1:1
  |
1 | nosuch
  | ^^^^^^
  |
note: `f` was called here
 --> <command string>:1:23
  |
1 | f() { eval nosuch; }; f
  |                       ^
"
    );
}

#[test]
fn a_function_in_a_pipeline_gets_the_note() {
    // A built-in's error, in the forked child of the pipeline.
    let output = run_shell_normal("f() { cd /nope; }\nf | cat\n");

    assert!(
        stderr(&output)
            .contains("1 | f() { cd /nope; }\n  | -     ^^^^^^^^\n  | |\n  | in this function\n"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("note: `f` was called here\n --> <stdin>:2:1\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_deep_recursion_gets_five_notes() {
    let output =
        run_shell_normal("f() { if [ $1 -gt 0 ]; then f $(($1 - 1)); else nosuch; fi; }\nf 8\n");
    let err = stderr(&output);

    // The call of `f 8` and eight recursive ones.
    assert_eq!(err.matches("note: `f` was called here").count(), 5, "{err}");
    assert!(err.ends_with("note: ... and 4 more calls\n"), "{err}");
}

#[test]
fn posix_mode_has_no_notes() {
    let output = run_shell("f() { nosuch; }\nf\n");

    assert_eq!(stderr(&output), "rush: nosuch: command not found\n");
}

#[test]
fn a_function_rewritten_by_an_alias_shows_the_text_as_written() {
    let output = run_shell_normal("alias say=nosuch\nf() { say a; }\nf\n");

    assert!(
        stderr(&output).contains(" --> <stdin>:2:7\n  |\n2 | f() { say a; }\n  | -     ^^^\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_alias_shows_the_text_as_written() {
    let output = run_shell_normal("alias x=nosuch\nx arg\n");

    assert_eq!(
        stderr(&output),
        "error: nosuch: command not found
 --> <stdin>:2:1
  |
2 | x arg
  | ^
"
    );
}

#[test]
fn errors_without_a_place_have_no_snippet() {
    let output = rush(
        &test_dir("errors_without_a_place_have_no_snippet"),
        &["--nope"],
    );

    assert!(
        stderr(&output).starts_with("error: --nope: invalid option\nusage: rush"),
        "{}",
        stderr(&output)
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_built_in_diagnostic_marks_the_command() {
    let output = run_shell_normal("set -m\n");

    assert_eq!(
        stderr(&output),
        "error: set: can't access tty; job control turned off
 --> <stdin>:1:1
  |
1 | set -m
  | ^^^^^^
"
    );
}

#[test]
fn posix_mode_keeps_the_one_line_messages() {
    let output = run_shell("nosuch\nif true; then fi\n");

    assert_eq!(
        stderr(&output),
        "rush: nosuch: command not found\nrush: syntax error\n"
    );
}

#[test]
fn the_mode_follows_set_o_posix() {
    let output = run_shell_normal("set -o posix\nnosuch1\nset +o posix\nnosuch2\n");
    let err = stderr(&output);

    assert!(
        err.starts_with("rush: nosuch1: command not found\n"),
        "{err}"
    );
    assert!(
        err.contains("error: nosuch2: command not found\n --> <stdin>:4:1"),
        "{err}"
    );
}

#[test]
fn posixly_correct_turns_posix_mode_on() {
    let mut command = shell_command_normal(&test_dir("posixly_correct_turns_posix_mode_on"));
    command
        .env("POSIXLY_CORRECT", "1")
        .args(["-c", "nosuch; set -o | grep posix"]);
    let output = run(command, "");

    assert_eq!(stderr(&output), "rush: nosuch: command not found\n");
    assert_eq!(stdout(&output), "posix       on\n");
}

#[test]
fn posix_is_a_long_option() {
    let mut command = shell_command(&test_dir("posix_is_a_long_option"));
    command.args(["-c", "set -o | grep posix"]);

    assert_eq!(stdout(&run(command, "")), "posix       on\n");
}

#[test]
fn no_colours_on_a_pipe() {
    let output = run_shell_normal("nosuch\n");

    assert!(!stderr(&output).contains('\x1b'), "{}", stderr(&output));
}
