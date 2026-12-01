//! The read-eval loop: input lines, continuations, syntax errors.

mod common;

use std::fs;

use common::pty::InteractiveShell;
use common::{run, run_shell, run_shell_in, shell_command, stderr, stdout, test_dir};

#[test]
fn exits_cleanly_at_eof() {
    let output = run_shell("");

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");
}

#[test]
fn runs_sequential_commands_in_order() {
    let output = run_shell("echo one; echo two\necho three\n");

    assert_eq!(stdout(&output), "one\ntwo\nthree\n");
}

#[test]
fn skips_empty_lines() {
    let output = run_shell("\n\necho x\n\n");

    assert_eq!(stdout(&output), "x\n");
}

#[test]
fn joins_line_continuations() {
    let output = run_shell("echo a \\\nb\n");

    assert_eq!(stdout(&output), "a b\n");
}

/// §2.8.1: "shall exit" for a non-interactive shell, like dash. The commands
/// before it have run.
#[test]
fn a_syntax_error_exits_a_non_interactive_shell() {
    let output = run_shell("echo before\n)\necho after\n");

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("syntax error"));
    assert_eq!(stdout(&output), "before\n");
}

#[test]
fn a_syntax_error_exits_a_script_and_a_c_string() {
    let dir = test_dir("repl_syntax_error_script");
    fs::write(dir.join("s.sh"), "echo before\n)\necho after\n").unwrap();

    let mut command = shell_command(&dir);
    command.arg("s.sh");
    let output = run(command, "");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "before\n");

    let mut command = shell_command(&dir);
    command.args(["-c", "echo before; )"]);
    let output = run(command, "");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
}

#[test]
fn recovers_from_a_syntax_error_in_an_interactive_shell() {
    let mut sh = InteractiveShell::spawn();

    sh.send(")\n");
    sh.stderr.expect("syntax error");
    sh.send("echo $? after\n");
    sh.stdout.expect("2 after");
}

#[test]
fn an_if_laid_out_over_lines() {
    let output = run_shell("if true\nthen\n  echo yes\nelse\n  echo no\nfi\necho after\n");

    assert_eq!(stdout(&output), "yes\nafter\n");
}

#[test]
fn loops_and_case_laid_out_over_lines() {
    let output = run_shell(
        "for i in a b\ndo\n  echo $i\ndone\nwhile false\ndo\n  :\ndone\ncase x in\n  x)\n    echo hit\n    ;;\n  *) echo miss ;;\nesac\n",
    );

    assert_eq!(stdout(&output), "a\nb\nhit\n");
}

#[test]
fn a_quote_or_substitution_spans_lines() {
    let output = run_shell("echo \"a\nb\"\necho 'c\nd'\necho $(echo e\necho f)\n(\necho g\n)\n");

    assert_eq!(stdout(&output), "a\nb\nc\nd\ne f\ng\n");
}

#[test]
fn a_trailing_operator_reads_the_next_line() {
    let output = run_shell("echo a &&\n\necho b ||\necho c\necho d |\ncat\n");

    assert_eq!(stdout(&output), "a\nb\nd\n");
}

#[test]
fn the_end_of_input_inside_a_command_is_unexpected() {
    for input in [
        "if true\n",
        "if true; then echo x\n",
        "for i in a; do\n",
        "case x in\n",
        "echo \"abc\n",
        "echo 'abc\n",
        "echo $(echo\n",
        "echo ${a\n",
        "( echo\n",
        "echo a &&\n",
        "echo a |\n",
    ] {
        let output = run_shell(&format!("{input}"));

        assert!(
            stderr(&output).contains("rush: syntax error: unexpected end of file"),
            "{input:?}: {}",
            stderr(&output)
        );
        assert_eq!(output.status.code(), Some(2), "{input:?}");
    }
}

#[test]
fn a_command_before_the_incomplete_one_runs() {
    let output = run_shell("echo first\nif true\n");

    assert_eq!(stdout(&output), "first\n");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_real_syntax_error_does_not_wait_for_more() {
    let output = run_shell("if true; fi\necho after\n");

    assert!(stderr(&output).contains("rush: syntax error\n"));
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_bad_substitution_is_named() {
    let output = run_shell("echo ${a b}\necho after\n");

    assert!(stderr(&output).contains("rush: syntax error: bad substitution"));
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_quoted_name_before_parentheses_is_a_plain_syntax_error() {
    for input in ["'q'() { :; }", "\"q\" (", "'a' )"] {
        let output = run_shell(&format!("{input}\necho after\n"));

        assert!(stderr(&output).contains("rush: syntax error\n"), "{input}");
        assert!(!stderr(&output).contains("end of file"), "{input}");
        assert_eq!(stdout(&output), "", "{input}");
    }
}

#[test]
fn a_command_reads_the_input_after_its_own_line() {
    let output = run_shell("read x\nhello\necho $x\n");

    assert_eq!(stdout(&output), "hello\n");
}

#[test]
fn a_program_reads_the_rest_of_a_seekable_input() {
    let dir = test_dir("repl_seekable_input");
    fs::write(dir.join("in"), "head -n1\nline\necho after\n").unwrap();
    let mut command = shell_command(&dir);
    command.stdin(fs::File::open(dir.join("in")).unwrap());

    let output = command.output().unwrap();

    assert_eq!(stdout(&output), "line\nafter\n");
}

#[test]
fn exec_with_a_redirection_moves_the_commands_to_the_file() {
    let dir = test_dir("repl_exec_input");
    fs::write(dir.join("cmds"), "echo from file\n").unwrap();

    let output = run_shell_in("exec <cmds\necho not run\n", &dir);

    assert_eq!(stdout(&output), "from file\n");
}
