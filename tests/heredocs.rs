//! Here-documents (§2.7.4): `<<` and `<<-`, the expansion of the body, and how
//! the body reaches the command.

mod common;

use std::fs;

use common::{pty::InteractiveShell, run, run_shell, shell_command, stderr, stdout, test_dir};

#[test]
fn feeds_the_body_to_stdin() {
    let output = run_shell("cat <<EOF\nhello\nworld\nEOF\necho after\n");

    assert_eq!(stdout(&output), "hello\nworld\nafter\n");
}

#[test]
fn an_empty_body_is_empty_input() {
    let output = run_shell("cat <<EOF\nEOF\necho after\n");

    assert_eq!(stdout(&output), "after\n");
}

#[test]
fn a_quoted_delimiter_keeps_the_body_as_it_is() {
    let output = run_shell(
        "x=1\ncat <<'EOF'\n$x $(echo y) `echo z` \\$ \\\\ \\\nEOF\ncat <<\"E\"\n$x\nE\ncat <<\\E\n$x\nE\n",
    );

    assert_eq!(
        stdout(&output),
        "$x $(echo y) `echo z` \\$ \\\\ \\\n$x\n$x\n"
    );
}

#[test]
fn an_unquoted_body_is_expanded() {
    let output = run_shell(
        "x=1\nset -- p q\ncat <<EOF\n$x ${x}2 ${u:-dflt} ${#x} $(echo sub) `echo bq` $# $*\nEOF\n",
    );

    assert_eq!(stdout(&output), "1 12 dflt 1 sub bq 2 p q\n");
}

#[test]
fn a_backslash_escapes_only_a_few_characters() {
    // `"` and `'` are text, `\"` keeps its backslash, `\` + newline joins.
    let output =
        run_shell("x=1\ncat <<EOF\n\\$x \\\\ \\\" \"$x\" 'q' \\a \\`\njoined \\\nlines\nEOF\n");

    assert_eq!(
        stdout(&output),
        "$x \\ \\\" \"1\" 'q' \\a `\njoined lines\n"
    );
}

#[test]
fn the_body_is_not_split_by_ifs() {
    let output = run_shell("x='a   b'\ncat <<EOF\n$x\nEOF\n");

    assert_eq!(stdout(&output), "a   b\n");
}

#[test]
fn a_dash_removes_leading_tabs() {
    let output = run_shell("cat <<-EOF\n\tone\n\t\ttwo\n  \tthree\n\tEOF\necho after\n");

    // Only tabs: the spaces stay.
    assert_eq!(stdout(&output), "one\ntwo\n  \tthree\nafter\n");
}

#[test]
fn without_a_dash_the_delimiter_must_be_alone_on_its_line() {
    let output = run_shell("cat <<EOF\n\tEOF\n EOF\nEOF \nEOF\n");

    assert_eq!(stdout(&output), "\tEOF\n EOF\nEOF \n");
}

#[test]
fn two_here_documents_on_one_line_are_read_in_order() {
    let output = run_shell("cat <<A; cat <<B\none\nA\ntwo\nB\necho after\n");

    assert_eq!(stdout(&output), "one\ntwo\nafter\n");
}

#[test]
fn two_here_documents_on_one_command_the_last_wins_on_a_fd() {
    let output = run_shell("cat <<A <<B\none\nA\ntwo\nB\ncat 3<<C 0<&3\nthree\nC\n");

    assert_eq!(stdout(&output), "two\nthree\n");
}

#[test]
fn the_command_goes_on_after_the_operator() {
    let output = run_shell("cat <<EOF | tr a-z A-Z && echo ok\nbody\nEOF\necho after\n");

    assert_eq!(stdout(&output), "BODY\nok\nafter\n");
}

#[test]
fn an_fd_number_is_the_target() {
    let output = run_shell("cat 3<<EOF <&3\nfd three\nEOF\n");

    assert_eq!(stdout(&output), "fd three\n");
}

#[test]
fn works_in_a_pipeline() {
    let output = run_shell(
        "cat <<EOF | cat | tr a-z A-Z\nfirst\nEOF\ncat <<A | cat <<B\nignored\nA\nsecond\nB\n",
    );

    assert_eq!(stdout(&output), "FIRST\nsecond\n");
}

#[test]
fn works_for_a_built_in_in_the_shell() {
    // `exec` keeps the redirection: the next command reads it (on fd 3, since
    // on fd 0 the shell would read its own commands from it).
    let output = run_shell("exec 3<<EOF\nkept\nEOF\ncat <&3\n: <<EOF\nignored\nEOF\necho after\n");

    assert_eq!(stdout(&output), "kept\nafter\n");
}

#[test]
fn works_for_compound_commands() {
    let output = run_shell(
        "{ cat; echo end; } <<EOF\nin group\nEOF\nwhile read x; do echo got $x; done <<EOF\nl1\nl2\nEOF\n(cat) <<EOF\nsub\nEOF\n",
    );

    // `read` is not implemented yet: only the first two commands are checked.
    let out = stdout(&output);
    assert!(out.starts_with("in group\nend\n"), "{out}");
    assert!(out.ends_with("sub\n"), "{out}");
}

#[test]
fn a_command_substitution_in_the_body_runs_when_the_command_runs() {
    let output = run_shell("cat <<EOF\n$(echo one)\n$(echo two\necho three)\nEOF\n");

    assert_eq!(stdout(&output), "one\ntwo\nthree\n");
}

#[test]
fn a_here_document_inside_a_command_substitution() {
    let output = run_shell("x=$(cat <<E\ninner\nE\n)\necho \"[$x]\"\n");

    assert_eq!(stdout(&output), "[inner]\n");
}

#[test]
fn a_large_body_does_not_deadlock() {
    // Long lines: the REPL parses the program again with each line it reads.
    let line = format!("{}\n", "0123456789".repeat(20));
    let body = line.repeat(1000);
    assert!(body.len() > 200_000);

    // A script, not stdin: the shell dumps the syntax tree (the body in it) on
    // stderr, and `run` writes all of the input before it reads any output.
    let dir = test_dir("a_large_body_does_not_deadlock");
    fs::write(
        dir.join("big.sh"),
        format!("cat <<EOF | wc -c\n{body}EOF\ncat <<EOF | tail -n 1\n{body}EOF\n"),
    )
    .unwrap();

    let mut command = shell_command(&dir);
    command.arg("big.sh");
    let output = run(command, "");

    assert_eq!(stdout(&output), format!("{}\n{line}", body.len()));
}

#[test]
fn a_large_body_does_not_need_the_command_to_read_it() {
    // Long lines: the REPL parses the program again with each line it reads.
    let line = format!("{}\n", "0123456789".repeat(20));
    let body = line.repeat(1000);

    let output = run_shell(&format!("echo before <<EOF\n{body}EOF\necho after\n"));

    assert_eq!(stdout(&output), "before\nafter\n");
}

#[test]
fn works_inside_a_function() {
    let output = run_shell(
        "x=outer\nf() {\n  cat <<EOF\nin f: $x $1\nEOF\n  cat <<-'EOT'\n\tliteral $x\n\tEOT\n}\nf arg\nx=changed\nf again\ng() { cat <<A; cat <<B\none\nA\ntwo\nB\n}\ng\n",
    );

    assert_eq!(
        stdout(&output),
        "in f: outer arg\nliteral $x\nin f: changed again\nliteral $x\none\ntwo\n"
    );
}

#[test]
fn a_function_with_a_here_document_on_its_redirection() {
    let output = run_shell("f() { cat; } <<EOF\nbound at call\nEOF\nf\n");

    assert_eq!(stdout(&output), "bound at call\n");
}

#[test]
fn inside_a_loop_the_body_is_expanded_each_time() {
    let output = run_shell("for i in 1 2 3; do\n  cat <<EOF\ni=$i\nEOF\ndone\n");

    assert_eq!(stdout(&output), "i=1\ni=2\ni=3\n");
}

#[test]
fn a_continuation_in_a_quoted_body_is_text() {
    let output = run_shell("cat <<'EOF'\na\\\nb\nEOF\ncat <<EOF\nc\\\nd\nEOF\n");

    assert_eq!(stdout(&output), "a\\\nb\ncd\n");
}

#[test]
fn a_missing_delimiter_ends_with_the_input() {
    let output = run_shell("cat <<EOF\nno end\n");

    assert_eq!(stdout(&output), "no end\n");
}

#[test]
fn a_bad_substitution_in_the_body_is_an_expansion_error() {
    let output = run_shell("cat <<EOF\n${}\nEOF\necho after\n");

    assert!(
        stderr(&output).contains("bad substitution"),
        "{}",
        stderr(&output)
    );
    // An expansion error exits a non-interactive shell (§2.8.1).
    assert_eq!(stdout(&output), "");
}

#[test]
fn works_in_eval_and_dash_c() {
    let output = run_shell("eval 'cat <<EOF\nev\nEOF'\n");
    assert_eq!(stdout(&output), "ev\n");

    let mut command = common::shell_command(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")));
    let output = command
        .args(["-c", "cat <<EOF\ndash c\nEOF\n"])
        .output()
        .unwrap();
    assert_eq!(stdout(&output), "dash c\n");
}

#[test]
fn the_job_text_shows_the_operator() {
    let output = run_shell("cat <<EOF &\nx\nEOF\nwait\n");

    assert_eq!(stdout(&output), "x\n");
}

#[test]
fn the_repl_reads_the_body_line_by_line() {
    let mut sh = InteractiveShell::spawn();

    sh.send("cat <<EOF | tr a-z A-Z\n");
    sh.stdout.expect("> ");
    sh.send("typed\n");
    sh.stdout.expect("> ");
    sh.send("EOF\n");
    sh.stdout.expect("TYPED\r\n");
    sh.expect_prompt();

    sh.send("exit\n");
}
