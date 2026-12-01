//! Alias substitution (POSIX §2.3.1): the parser replaces the command name that is
//! an alias with its value. The built-ins are in `tests/builtins/alias.rs`.

mod common;

use common::{run_shell, stderr, stdout};

#[test]
fn a_command_name_is_replaced_by_the_value() {
    let output = run_shell("alias hi='echo hello'\nhi world\n");

    assert_eq!(stdout(&output), "hello world\n");
}

#[test]
fn the_value_can_have_several_words_operators_and_lists() {
    let output = run_shell(
        "alias both='echo a; echo b'\nalias piped='echo x | tr x y'\nboth\npiped\nboth && echo c\n",
    );

    assert_eq!(stdout(&output), "a\nb\ny\na\nb\nc\n");
}

#[test]
fn the_value_can_be_a_reserved_word() {
    let output = run_shell("alias cond='if true; then'\ncond echo yes; fi\n");

    assert_eq!(stdout(&output), "yes\n");
}

#[test]
fn an_alias_is_not_substituted_inside_its_own_value() {
    let output = run_shell("alias echo='echo [x]'\necho a\n");

    assert_eq!(stdout(&output), "[x] a\n");
}

#[test]
fn aliases_that_name_each_other_do_not_loop() {
    let output = run_shell("alias a=b b=a\na\necho $?\n");

    assert_eq!(stdout(&output), "127\n");
}

#[test]
fn an_alias_can_use_another() {
    let output = run_shell("alias one='echo 1' two=one\ntwo\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn a_value_ending_in_a_blank_makes_the_next_word_checked() {
    let output = run_shell("alias run='echo ' hi='there'\nrun hi\nalias plain=echo\nplain hi\n");

    assert_eq!(stdout(&output), "there\nhi\n");
}

#[test]
fn the_check_goes_on_through_a_chain_of_blanks() {
    let output = run_shell("alias a='echo ' b='x ' c=z\na b c\n");

    assert_eq!(stdout(&output), "x z\n");
}

#[test]
fn only_a_command_name_is_substituted() {
    let output = run_shell("alias ll='echo hi'\necho ll\nfor ll in ll; do echo $ll; done\n");

    assert_eq!(stdout(&output), "ll\nll\n");
}

#[test]
fn a_quoted_name_is_not_substituted() {
    let output = run_shell("alias ll='echo hi'\n'll'\n\\ll\n\"ll\"\nl'l'\n");

    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output).matches("not found").count(),
        4,
        "{}",
        stderr(&output)
    );
}

#[test]
fn it_is_substituted_after_operators_and_reserved_words() {
    let output = run_shell(
        "alias e=echo\nif e a; then e b | cat; fi\n(e c) && e d || e no\n{ e f; }\n! e g\n",
    );

    assert_eq!(stdout(&output), "a\nb\nc\nd\nf\ng\n");
}

#[test]
fn it_is_substituted_after_assignments() {
    let output = run_shell("alias show='echo $X'\nX=1 show\n");

    assert_eq!(stdout(&output), "\n");
}

#[test]
fn it_takes_effect_from_the_next_line() {
    let output = run_shell("alias hi='echo hi'; hi\nhi\n");

    assert_eq!(stdout(&output).as_str(), "hi\n");
    assert!(stderr(&output).contains("hi: command not found"));
}

#[test]
fn an_alias_defined_inside_a_compound_command_is_not_used_by_it() {
    let output = run_shell("if true; then\nalias hi='echo hi'\nhi\nfi\nhi\n");

    assert_eq!(stdout(&output), "hi\n");
    assert!(stderr(&output).contains("hi: command not found"));
}

#[test]
fn a_change_is_seen_by_the_lines_that_follow() {
    let output = run_shell("alias x='echo one'\nx\nalias x='echo two'\nx\nunalias x\nx\n");

    assert_eq!(stdout(&output), "one\ntwo\n");
}

#[test]
fn it_is_substituted_in_eval() {
    let output = run_shell("alias hi='echo hi'\neval hi\n");

    assert_eq!(stdout(&output), "hi\n");
}

#[test]
fn it_is_substituted_in_a_command_substitution_and_a_subshell() {
    let output = run_shell("alias hi='echo hi'\nx=$(hi); echo \"$x\"\n(hi)\n");

    assert_eq!(stdout(&output), "hi\nhi\n");
}

#[test]
fn it_is_substituted_in_the_body_of_a_function_when_it_is_defined() {
    let output = run_shell("alias hi='echo hi'\nf() { hi; }\nunalias hi\nf\n");

    assert_eq!(stdout(&output), "hi\n");
}

#[test]
fn it_is_substituted_in_a_script_and_in_dash_c() {
    let output = run_shell("alias hi='echo hi'\nsh -c 'echo not aliased'\nhi\n");

    assert_eq!(stdout(&output), "not aliased\nhi\n");
}

#[test]
fn the_value_keeps_its_quotes() {
    let output = run_shell("alias q=\"echo 'a   b'\"\nq\n");

    assert_eq!(stdout(&output), "a   b\n");
}

#[test]
fn an_alias_works_on_a_multi_line_command() {
    let output = run_shell("alias e=echo\nwhile e a; do\n  e b\n  break\ndone\n");

    assert_eq!(stdout(&output), "a\nb\n");
}

#[test]
fn an_alias_to_a_redirection_or_to_nothing() {
    let output = run_shell("alias none=''\nnone echo hi\nalias r='echo out >&2;'\nr echo x\n");

    assert_eq!(stdout(&output), "hi\nx\n");
}
