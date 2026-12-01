//! The `read` built-in.

use std::fs;

use crate::common::{pty::InteractiveShell, run_shell, run_shell_in, stderr, stdout, test_dir};

#[test]
fn reads_a_line_from_the_shells_own_input() {
    let output = run_shell("read x\nhello\necho $x\n");

    assert_eq!(stdout(&output), "hello\n");
}

#[test]
fn successive_reads_take_successive_lines() {
    let output = run_shell("while read x; do echo \"<$x>\"; done <<'E'\none\ntwo\nE\n");

    assert_eq!(stdout(&output), "<one>\n<two>\n");
}

#[test]
fn splits_into_the_variables() {
    let output = run_shell("echo '  a   b c d  ' | { read x y; echo \"[$x][$y]\"; }\n");

    assert_eq!(stdout(&output), "[a][b c d]\n");
}

#[test]
fn extra_variables_are_empty() {
    let output = run_shell("echo a | { read x y z; echo \"[$x][$y][$z]\"; }\n");

    assert_eq!(stdout(&output), "[a][][]\n");
}

#[test]
fn the_last_variable_loses_its_trailing_white_space_only() {
    let output = run_shell("echo 'a b \t ' | { read x y; echo \"[$x][$y]\"; }\n");
    assert_eq!(stdout(&output), "[a][b]\n");

    let output = run_shell("echo 'a b: ' | { IFS=': ' read x; echo \"[$x]\"; }\n");
    assert_eq!(stdout(&output), "[a b:]\n");
}

#[test]
fn other_delimiters_make_empty_fields() {
    let output = run_shell("echo 'a:b::c' | { IFS=: read p q r s; echo \"[$p][$q][$r][$s]\"; }\n");
    assert_eq!(stdout(&output), "[a][b][][c]\n");

    let output = run_shell("echo 'a: b :' | { IFS=': ' read p q r; echo \"[$p][$q][$r]\"; }\n");
    assert_eq!(stdout(&output), "[a][b][]\n");
}

#[test]
fn a_null_ifs_keeps_the_line() {
    let output = run_shell("echo ' a b ' | { IFS= read x; echo \"[$x]\"; }\n");

    assert_eq!(stdout(&output), "[ a b ]\n");
}

#[test]
fn a_backslash_quotes_the_next_character() {
    let output = run_shell("printf 'a\\\\ b c\\n' | { read x y; echo \"[$x][$y]\"; }\n");
    assert_eq!(stdout(&output), "[a b][c]\n");

    let output = run_shell("printf 'a\\\\tb\\n' | { read x; echo \"[$x]\"; }\n");
    assert_eq!(stdout(&output), "[atb]\n");
}

#[test]
fn a_backslash_before_the_newline_continues_the_line() {
    let output = run_shell("printf 'a\\\\\\nb c\\n' | { read x; echo \"[$x]\"; }\n");

    assert_eq!(stdout(&output), "[ab c]\n");
}

#[test]
fn dash_r_keeps_backslashes() {
    let output = run_shell("printf 'a\\\\tb\\\\\\nc\\n' | { read -r x; echo \"[$x]\"; }\n");

    assert_eq!(stdout(&output), "[a\\tb\\]\n");
}

#[test]
fn the_end_of_input_before_a_newline_assigns_then_fails() {
    let output = run_shell("printf 'abc' | { read x; echo \"$? [$x]\"; }\n");

    assert_eq!(stdout(&output), "1 [abc]\n");
}

#[test]
fn an_empty_input_sets_the_variables_empty_and_fails() {
    let output = run_shell("x=old; read x </dev/null; echo \"$? [$x]\"\n");

    assert_eq!(stdout(&output), "1 []\n");
}

#[test]
fn reads_multibyte_characters() {
    let output = run_shell("echo 'é\\ü ñ' | { read x y; echo \"[$x][$y]\"; }\n");

    assert_eq!(stdout(&output), "[éü][ñ]\n");
}

#[test]
fn an_invalid_name_is_an_error() {
    let output = run_shell("read 1x </dev/null; echo $?\n");

    assert_eq!(stdout(&output), "1\n");
    assert!(stderr(&output).contains("read: 1x: not a valid identifier"));
}

#[test]
fn a_readonly_variable_is_an_error() {
    let output = run_shell("readonly R=1\necho a | read R\necho $? $R\n");

    assert_eq!(stdout(&output), "1 1\n");
    assert!(stderr(&output).contains("R: readonly variable"));
}

#[test]
fn without_a_variable_it_is_a_usage_error() {
    let output = run_shell("read </dev/null; echo $?\n");

    assert_eq!(stdout(&output), "2\n");
}

#[test]
fn allexport_exports_the_variable() {
    let output = run_shell("set -a\necho v | { read X; printenv X; }\n");

    assert_eq!(stdout(&output), "v\n");
}

#[test]
fn reads_from_a_redirected_file_a_line_at_a_time() {
    let dir = test_dir("read_file");
    fs::write(dir.join("in"), "one\ntwo\nthree\n").unwrap();

    let output = run_shell_in(
        "{ read a; read b; } <in\necho $a $b\nwhile read l; do echo $l; done <in\n",
        &dir,
    );

    assert_eq!(stdout(&output), "one two\none\ntwo\nthree\n");
}

#[test]
fn prompts_with_ps2_for_a_continuation_on_a_terminal() {
    let mut sh = InteractiveShell::spawn();

    sh.send("read x\n");
    sh.send("a\\\n");
    sh.stderr.expect("> ");
    sh.send("b\n");
    sh.expect_prompt();
    sh.send("echo \"[$x]\"\n");
    sh.stdout.expect("[ab]\r\n");
}
