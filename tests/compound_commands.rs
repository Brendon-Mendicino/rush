//! Compound commands (§2.9.4) other than subshells, which have their own file:
//! `if`, `for`, `while`, `until`. They run in the shell itself, or in a forked
//! child inside a pipeline. `break` and `continue` are tested with the
//! built-ins.

mod common;

use std::fs;

use common::{run_shell, run_shell_in, stderr, stdout, test_dir};

#[test]
fn if_runs_the_then_or_the_else_part() {
    let output = run_shell(
        "if true; then echo yes; else echo no; fi\nif false; then echo yes; else echo no; fi\n",
    );

    assert_eq!(stdout(&output), "yes\nno\n");
}

#[test]
fn elif_takes_the_first_condition_that_succeeds() {
    let output = run_shell(
        "if false; then echo 1; elif false; then echo 2; elif true; then echo 3; elif true; then echo 4; else echo 5; fi\n\
         if false; then echo 1; elif false; then echo 2; else echo 3; fi\n",
    );

    assert_eq!(stdout(&output), "3\n3\n");
}

#[test]
fn every_command_of_the_condition_runs() {
    let output = run_shell("if echo a; false; then echo then; else echo else; fi\n");

    assert_eq!(stdout(&output), "a\nelse\n");
}

#[test]
fn the_status_is_the_one_of_the_part_that_ran() {
    let output = run_shell(
        "if true; then false; fi || echo failed\n\
         if false; then :; else false; fi || echo else-failed\n\
         if false; then false; fi && echo none-ran\n",
    );

    assert_eq!(stdout(&output), "failed\nelse-failed\nnone-ran\n");
}

#[test]
fn if_runs_in_the_shell() {
    let dir = test_dir("if_runs_in_the_shell");
    fs::create_dir(dir.join("sub")).unwrap();

    let output = run_shell_in("if true; then X=1; cd sub; fi\necho $X\npwd -P\n", &dir);

    let sub = dir.join("sub").canonicalize().unwrap();
    assert_eq!(stdout(&output), format!("1\n{}\n", sub.display()));
}

#[test]
fn if_in_a_pipeline_runs_in_a_child() {
    let output = run_shell(
        "if true; then echo a; fi | tr a b\n\
         echo c | if true; then tr c d; fi\n\
         if true; then X=2; fi | cat\n\
         echo \"[$X]\"\n",
    );

    assert_eq!(stdout(&output), "b\nd\n[]\n");
}

#[test]
fn redirections_apply_to_the_whole_if() {
    let dir = test_dir("redirections_apply_to_the_whole_if");

    let output = run_shell_in(
        "if echo cond; then echo body; fi >f\necho after\ncat f\n",
        &dir,
    );

    assert_eq!(stdout(&output), "after\ncond\nbody\n");
}

#[test]
fn a_failed_redirection_fails_the_command() {
    // §2.8.1: a non-interactive shell "may exit"; like dash and bash, it doesn't.
    let output = run_shell("if true; then echo body; fi >/nonexistent/f\necho status $?\n");

    assert!(stderr(&output).contains("rush: /nonexistent/f: No such file or directory"));
    assert_eq!(stdout(&output), "status 1\n");
}

#[test]
fn ifs_nest() {
    let output = run_shell(
        "if if false; then :; else true; fi; then if false; then echo no; else echo nested; fi; fi\n",
    );

    assert_eq!(stdout(&output), "nested\n");
}

#[test]
fn if_inside_other_commands() {
    let output = run_shell(
        "echo $(if true; then echo sub; fi)\n\
         ! if true; then :; fi || echo negated\n\
         (if true; then echo subshell; fi)\n",
    );

    assert_eq!(stdout(&output), "sub\nnegated\nsubshell\n");
}

#[test]
fn if_in_the_background() {
    let output = run_shell("if true; then sleep 0.2; echo bg; fi &\necho fg\nsleep 0.4\n");

    assert_eq!(stdout(&output), "fg\nbg\n");
}

/// The REPL runs each line on its own (TODO.md): the lines come from `printf`.
#[test]
fn if_spans_lines_inside_eval() {
    let output =
        run_shell("eval \"$(printf 'if false\\nthen\\n  echo then\\nelse\\n  echo else\\nfi')\"\n");

    assert_eq!(stdout(&output), "else\n");
}

#[test]
fn exit_inside_if_exits_the_shell() {
    let output = run_shell("if true; then exit 3; fi\necho after\n");

    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn reserved_words_only_where_a_command_starts() {
    let output = run_shell("echo if then fi\n'if' x\nX=1 fi\nthen echo x\necho after\n");

    // The syntax error of the last line exits the shell, the others ran.
    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "if then fi\n");
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("rush: if: command not found"));
    assert!(stderr(&output).contains("rush: fi: command not found"));
}

#[test]
fn an_if_without_fi_is_a_syntax_error() {
    // The `if` goes on to the next lines looking for its `fi`: nothing runs.
    let output = run_shell("if true; then echo a\necho after\n");

    assert!(stderr(&output).contains("rush: syntax error: unexpected end of file"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn for_runs_the_body_for_each_word() {
    let output = run_shell("x=d; for i in a \"b c\" $x; do echo \"[$i]\"; done\n");

    assert_eq!(stdout(&output), "[a]\n[b c]\n[d]\n");
}

#[test]
fn for_without_in_takes_the_positional_parameters() {
    let output =
        run_shell("set -- \"a b\" c\nfor i; do echo \"[$i]\"; done\nfor i do echo \"$i\"; done\n");

    assert_eq!(stdout(&output), "[a b]\n[c]\na b\nc\n");
}

#[test]
fn for_status_is_the_last_body_status() {
    let output = run_shell(
        "for i in 1 2; do false; done; echo $?\nfalse; for i in; do echo no; done; echo $?\n",
    );

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn the_loop_variable_keeps_its_last_value() {
    let output = run_shell("for i in 1 2; do :; done; echo $i\n");

    assert_eq!(stdout(&output), "2\n");
}

#[test]
fn for_in_a_pipeline_and_redirected() {
    let dir = test_dir("for_in_a_pipeline_and_redirected");
    let output = run_shell_in(
        "for i in a b; do echo $i; done | tr a-z A-Z\nfor i in c d; do echo $i; done >f\ncat f\n",
        &dir,
    );

    assert_eq!(stdout(&output), "A\nB\nc\nd\n");
}

#[test]
fn nested_for_loops() {
    let output = run_shell("for i in a b; do for j in 1 2; do echo $i$j; done; done\n");

    assert_eq!(stdout(&output), "a1\na2\nb1\nb2\n");
}

#[test]
fn an_expansion_error_in_the_word_list_exits_a_script() {
    let output = run_shell("for i in a ${u?boom}; do echo $i; done\necho after\n");

    assert!(stderr(&output).contains("rush: u: boom"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_readonly_loop_variable_exits_a_script() {
    let output = run_shell("readonly r\nfor r in 1; do echo in; done\necho after\n");

    assert!(stderr(&output).contains("rush: r: readonly variable"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_bad_for_loop_variable_is_a_syntax_error() {
    let output = run_shell("for 1x in a; do echo x; done\necho after\n");

    // A syntax error exits a non-interactive shell (§2.8.1, like dash).
    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

// The `while`/`until` tests loop over the positional parameters with `shift`,
// so a wrong condition ends the loop instead of hanging the test.

#[test]
fn while_runs_the_body_while_the_condition_succeeds() {
    let output = run_shell("set -- a b c; while [ $# -gt 0 ]; do echo $1; shift; done\n");

    assert_eq!(stdout(&output), "a\nb\nc\n");
}

#[test]
fn until_runs_the_body_while_the_condition_fails() {
    let output = run_shell("set -- a b c; until [ $# -eq 0 ]; do echo $1; shift; done\n");

    assert_eq!(stdout(&output), "a\nb\nc\n");
}

#[test]
fn every_command_of_the_while_condition_runs() {
    let output = run_shell("set -- a; while echo c; [ $# -gt 0 ]; do shift; done\n");

    assert_eq!(stdout(&output), "c\nc\n");
}

#[test]
fn while_status_is_the_last_body_status() {
    let output = run_shell(
        "set -- a; while [ $# -gt 0 ]; do shift; false; done; echo $?\n\
         false; while false; do :; done; echo $?\n\
         false; until true; do :; done; echo $?\n\
         set -- a; until [ $# -eq 0 ]; do shift; sh -c 'exit 3'; done; echo $?\n",
    );

    assert_eq!(stdout(&output), "1\n0\n0\n3\n");
}

#[test]
fn while_runs_in_the_shell() {
    let output =
        run_shell("set -- a b; while [ $# -gt 0 ]; do last=$1; shift; done\necho $# $last\n");

    assert_eq!(stdout(&output), "0 b\n");
}

#[test]
fn while_in_a_pipeline_and_redirected() {
    let dir = test_dir("while_in_a_pipeline_and_redirected");
    let output = run_shell_in(
        "set -- a b\nwhile [ $# -gt 0 ]; do echo $1; shift; done | tr a-z A-Z\n\
         echo $#\n\
         until [ $# -eq 0 ]; do echo $1; shift; done >f\ncat f\n",
        &dir,
    );

    assert_eq!(stdout(&output), "A\nB\n2\na\nb\n");
}

#[test]
fn a_while_without_do_is_a_syntax_error() {
    let output = run_shell("while true do echo; done\necho after\n");

    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn case_runs_the_first_matching_item() {
    let output = run_shell(
        "case b in a) echo A;; b|c) echo BC;; *) echo star;; esac\n\
         case z in a) echo A;; (b|c) echo BC;; *) echo star; esac\n",
    );

    assert_eq!(stdout(&output), "BC\nstar\n");
}

#[test]
fn case_spans_lines_inside_eval() {
    let output = run_shell("eval \"$(printf 'case z in\\na) echo A;;\\n*) echo star\\nesac')\"\n");

    assert_eq!(stdout(&output), "star\n");
}

#[test]
fn case_patterns_are_patterns() {
    let output = run_shell(
        "for w in abc a bx 'a*'; do \
         case $w in ?) echo \"$w\" one;; [a-c]x) echo \"$w\" bracket;; a*) echo \"$w\" star;; esac; \
         done\n",
    );

    assert_eq!(stdout(&output), "abc star\na one\nbx bracket\na* star\n");
}

#[test]
fn quoted_pattern_characters_match_themselves() {
    let output = run_shell(
        "case ab in \"a*\") echo quoted;; *) echo no;; esac\n\
         case 'a*' in \"a*\") echo quoted;; esac\n\
         case 'a*' in a\\*) echo escaped;; esac\n\
         p='*'\n\
         case x in \"$p\") echo quoted;; $p) echo unquoted;; esac\n",
    );

    assert_eq!(stdout(&output), "no\nquoted\nescaped\nunquoted\n");
}

#[test]
fn the_case_word_is_not_split() {
    let output = run_shell("x='a  b'; case $x in 'a  b') echo yes;; *) echo no;; esac\n");

    assert_eq!(stdout(&output), "yes\n");
}

#[test]
fn case_status() {
    let output = run_shell(
        "false; case a in b) echo b;; esac; echo $?\n\
         false; case a in a) ;; esac; echo $?\n\
         case a in a) false;; esac; echo $?\n\
         case a in a) sh -c 'exit 3';; esac; echo $?\n",
    );

    assert_eq!(stdout(&output), "0\n0\n1\n3\n");
}

#[test]
fn patterns_after_the_match_are_not_expanded() {
    let output = run_shell(
        "case a in a) echo hit;; $(echo bad >&2)) ;; ${x=1}) ;; esac\n\
         echo x=${x-unset}\n",
    );

    assert_eq!(stdout(&output), "hit\nx=unset\n");
    assert!(!stderr(&output).contains("bad\n"));
}

#[test]
fn case_runs_in_the_shell() {
    let output = run_shell("case a in a) x=1;; esac\necho $x\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn case_in_a_pipeline_and_redirected() {
    let dir = test_dir("case_in_a_pipeline_and_redirected");
    let output = run_shell_in(
        "case a in a) echo a; x=1;; esac | tr a-z A-Z\n\
         echo x=$x\n\
         case b in b) echo b;; esac >f\ncat f\n",
        &dir,
    );

    assert_eq!(stdout(&output), "A\nx=\nb\n");
}

#[test]
fn break_inside_case_leaves_the_loop() {
    let output = run_shell(
        "for i in 1 2 3; do case $i in 2) break;; esac; echo $i; done\n\
         for i in 1 2 3; do case $i in 2) continue;; esac; echo $i; done\n",
    );

    assert_eq!(stdout(&output), "1\n1\n3\n");
}

#[test]
fn an_expansion_error_in_case_exits_a_script() {
    let output = run_shell("case ${u?boom} in *) echo in;; esac\necho after\n");

    assert!(stderr(&output).contains("rush: u: boom"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn an_expansion_error_in_a_pattern_exits_a_script() {
    let output = run_shell("case a in ${u?boom}) echo in;; esac\necho after\n");

    assert!(stderr(&output).contains("rush: u: boom"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_bare_esac_pattern_is_a_syntax_error() {
    let output = run_shell("case esac in esac) echo x;; esac\necho after\n");

    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

// ---- brace groups ----

#[test]
fn a_brace_group_runs_in_the_current_shell() {
    let output = run_shell("X=1\n{ X=2; cd /; }\necho $X $PWD\n");

    assert_eq!(stdout(&output), "2 /\n");
}

#[test]
fn a_brace_group_has_the_status_of_its_last_command() {
    let output = run_shell("{ true; false; }\necho $?\n{ false; true; }\necho $?\n");

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn a_brace_group_can_span_lines() {
    let output = run_shell("{\n  echo one\n  echo two\n}\necho three\n");

    assert_eq!(stdout(&output), "one\ntwo\nthree\n");
}

#[test]
fn a_brace_group_needs_a_separator_before_the_closing_brace() {
    // `}` is a reserved word only where a command could start.
    let output = run_shell("{ echo a }\n");

    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "");

    let output = run_shell("{ echo a; }\necho }\n{ echo b & }\n");

    assert_eq!(stdout(&output), "a\n}\nb\n");
}

#[test]
fn the_redirections_after_a_brace_group_apply_to_all_of_it() {
    let dir = test_dir("brace_group_redirections");
    let output = run_shell_in(
        "{ echo a; echo b; } > out\n{ cat; cat; } < out\n{ echo err >&2; } 2>&1 | tr a-z A-Z\n",
        &dir,
    );

    assert_eq!(stdout(&output), "a\nb\nERR\n");
}

#[test]
fn a_brace_group_in_a_pipeline_is_forked() {
    let output =
        run_shell("X=1\n{ X=2; echo a; } | cat\n{ echo b; echo c; } | tr a-z A-Z\necho $X\n");

    assert_eq!(stdout(&output), "a\nB\nC\n1\n");
}

#[test]
fn a_brace_group_is_incomplete_until_it_is_closed() {
    let output = run_shell("{ echo a\n");

    assert!(stderr(&output).contains("rush: syntax error: unexpected end of file"));
    assert_eq!(stdout(&output), "");
}

#[test]
fn break_crosses_a_brace_group() {
    let output = run_shell("for i in 1 2; do { echo $i; break; }; echo no; done\necho done\n");

    assert_eq!(stdout(&output), "1\ndone\n");
}
