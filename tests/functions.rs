//! Function definitions and calls (§2.9.5), `return` and the command search
//! order (§2.9.1).

mod common;

use common::{run_shell, run_shell_in, stderr, stdout, test_dir};

#[test]
fn a_function_is_defined_and_called() {
    let output = run_shell("greet() { echo hello $1; }\ngreet world\ngreet again\n");

    assert_eq!(stdout(&output), "hello world\nhello again\n");
}

#[test]
fn defining_a_function_has_status_zero() {
    let output = run_shell("false\nf() { false; }\necho $?\n");

    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn the_body_can_be_any_compound_command() {
    let output = run_shell(
        "a() ( echo sub )\nb() if true; then echo if; fi\nc() for i in 1 2; do echo $i; done\nd() case $1 in x) echo x;; esac\na\nb\nc\nd x\n",
    );

    assert_eq!(stdout(&output), "sub\nif\n1\n2\nx\n");
}

#[test]
fn the_definition_can_span_lines() {
    let output = run_shell("f ()\n{\n  echo a\n  echo b\n}\nf\n");

    assert_eq!(stdout(&output), "a\nb\n");
}

#[test]
fn the_arguments_are_the_positional_parameters_of_the_call() {
    let output = run_shell(
        "set -- x y\nf() { echo \"$# $1 $2 $@\"; shift; echo \"$# $1\"; set -- z; echo $1; }\nf a b c\necho \"$# $1 $2\"\n",
    );

    assert_eq!(stdout(&output), "3 a b a b c\n2 b\nz\n2 x y\n");
}

#[test]
fn dollar_zero_is_not_changed() {
    let output = run_shell("f() { echo $0; }\nf\n");

    assert_eq!(
        stdout(&output).trim_end(),
        common::stdout(&run_shell("echo $0\n")).trim_end()
    );
}

#[test]
fn a_function_runs_in_the_current_environment() {
    let output = run_shell("f() { X=1; cd /; }\nf\necho $X $PWD\n");

    assert_eq!(stdout(&output), "1 /\n");
}

#[test]
fn the_status_is_the_one_of_the_last_command() {
    let output = run_shell("f() { true; false; }\ng() { false; true; }\nf\necho $?\ng\necho $?\n");

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn a_function_can_be_redefined_and_calls_others() {
    let output = run_shell(
        "f() { echo one; }\ng() { f; f; }\ng\nf() { echo two; }\ng\nouter() { inner() { echo defined; }; }\nouter\ninner\n",
    );

    assert_eq!(stdout(&output), "one\none\ntwo\ntwo\ndefined\n");
}

#[test]
fn a_function_can_redefine_itself_while_it_runs() {
    let output = run_shell("f() { f() { echo new; }; echo old; }\nf\nf\n");

    assert_eq!(stdout(&output), "old\nnew\n");
}

#[test]
fn recursion_works() {
    let output =
        run_shell("down() { echo $1; case $1 in 0) return;; esac; down ${1%?}; }\ndown 000\n");

    assert_eq!(stdout(&output), "000\n00\n0\n");
}

#[test]
fn the_body_runs_as_written() {
    // The body is kept parsed, from the text it was written in.
    let output = run_shell(
        "f() {\n  # comment\n  if true; then echo 'a $x' \"b $1\" \\\n    c; fi\n  for a in 1 'b c'; do echo $a; done\n  case $1 in a|b) echo ab;; esac\n  ! false && echo bang\n  y=${u:-def} z=$(echo hi); echo $y $z ${#y}\n  echo 'l1\nl2'\n  { echo nested; } 2>&1\n} </dev/null\nf a\n",
    );

    assert_eq!(
        stdout(&output),
        "a $x b a c\n1\nb c\nab\nbang\ndef hi 3\nl1\nl2\nnested\n"
    );
}

#[test]
fn a_here_document_after_the_body_works_on_each_call() {
    let output = run_shell("f() { cat <<E; }\nbody $1\nE\nf a\nf b\n");

    assert_eq!(stdout(&output), "body a\nbody b\n");
}

#[test]
fn the_rest_of_the_definition_line_does_not_run_again() {
    let output = run_shell("f() { echo in; }; echo after\nf\n");

    assert_eq!(stdout(&output), "after\nin\n");
}

#[test]
fn a_function_defined_by_a_call_keeps_its_body() {
    let output = run_shell("f() { g() { echo new $1; }; echo old; }\nf\ng x\nf\ng y\n");

    assert_eq!(stdout(&output), "old\nnew x\nold\nnew y\n");
}

// ---- redirections ----

#[test]
fn the_redirections_of_the_call_apply_to_the_function() {
    let dir = test_dir("function_call_redirections");
    let output = run_shell_in("f() { echo a; echo b >&2; }\nf > out 2>&1\ncat out\n", &dir);

    assert_eq!(stdout(&output), "a\nb\n");
}

#[test]
fn the_redirections_of_the_definition_apply_on_each_call() {
    let dir = test_dir("function_definition_redirections");
    let output = run_shell_in(
        "f() { echo $1; } >> out\nf a\nf b\necho shown\ncat out\n",
        &dir,
    );

    assert_eq!(stdout(&output), "shown\na\nb\n");
}

#[test]
fn a_failed_redirection_of_the_call_does_not_run_the_function() {
    let output = run_shell("f() { echo ran; }\nf < /nonexistent/file\necho $?\n");

    assert_eq!(stdout(&output), "1\n");
    assert!(stderr(&output).contains("/nonexistent/file"));
}

// ---- pipelines and subshells ----

#[test]
fn a_definition_in_a_pipeline_defines_nothing() {
    // Like dash it is accepted; the definition would live in a child only.
    let output = run_shell("echo in | g() { echo g; }\necho after\ng\n");

    assert_eq!(stdout(&output), "after\n");
    assert!(stderr(&output).contains("g: command not found"));
}

#[test]
fn a_function_in_a_pipeline_runs_in_a_forked_child() {
    let output = run_shell(
        "X=0\nf() { X=1; echo out; }\nf | cat\necho $X\nh() { tr a-z A-Z; }\necho abc | h\n",
    );
    assert_eq!(stdout(&output), "out\n0\nABC\n");
}

#[test]
fn a_function_sees_the_functions_of_a_subshell() {
    let output = run_shell("f() { echo f; }\n( f; g() { echo g; }; g )\ng\necho $?\n");

    assert_eq!(stdout(&output), "f\ng\n127\n");
}

// ---- prefixes ----

#[test]
fn the_prefixes_are_set_during_the_call_only() {
    let output = run_shell(
        "f() { echo \"x=$x\"; printenv x; }\nx=1 f\necho \"after:${x-unset}\"\nx=0\nx=1 f\necho \"after:$x\"\n",
    );

    assert_eq!(stdout(&output), "x=1\n1\nafter:unset\nx=1\n1\nafter:0\n");
}

#[test]
fn a_readonly_prefix_is_an_error() {
    let output = run_shell("f() { echo ran; }\nreadonly x\nx=1 f\necho after\n");

    assert!(stderr(&output).contains("x: readonly variable"));
    assert_eq!(stdout(&output), "");
}

// ---- command search ----

#[test]
fn a_function_overrides_a_regular_built_in_and_a_program() {
    let output = run_shell(
        "pwd() { echo mypwd; }\ncat() { echo mycat; }\npwd\ncat\ncommand_not_found_x() { echo fn; }\ncommand_not_found_x\n",
    );

    assert_eq!(stdout(&output), "mypwd\nmycat\nfn\n");
}

#[test]
fn a_special_built_in_cannot_be_a_function() {
    // dash: "Bad function name", a syntax error.
    let output = run_shell("export() { echo fn; }\necho after\n");

    // The syntax error exits a non-interactive shell (§2.8.1).
    assert!(stderr(&output).contains("rush: syntax error"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn the_name_must_be_a_name_and_not_a_reserved_word() {
    for definition in [
        "1a() { :; }",
        "a-b() { :; }",
        "if() { :; }",
        "X=1 f() { :; }",
    ] {
        let output = run_shell(&format!("{definition}\necho after\n"));

        assert!(
            stderr(&output).contains("rush: syntax error"),
            "{definition}"
        );
        assert_eq!(stdout(&output), "", "{definition}");
        assert_eq!(output.status.code(), Some(2), "{definition}");
    }
}

#[test]
fn the_parentheses_may_have_blanks_and_the_body_may_be_on_the_next_line() {
    let output = run_shell("f ( )\n\n{ echo ok; }\nf\n");

    assert_eq!(stdout(&output), "ok\n");
}

#[test]
fn a_function_name_with_unicode_letters() {
    let output = run_shell("città() { echo roma; }\ncittà\n");

    assert_eq!(stdout(&output), "roma\n");
}

// ---- return ----

#[test]
fn return_gives_the_status_and_stops_the_function() {
    let output = run_shell("f() { echo a; return 3; echo b; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "a\n3\n");
}

#[test]
fn return_without_a_number_keeps_the_last_status() {
    let output =
        run_shell("f() { false; return; }\ng() { true; return; }\nf\necho $?\ng\necho $?\n");

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn return_leaves_loops_and_nested_commands() {
    let output = run_shell(
        "f() { for i in 1 2 3; do while true; do if true; then { return 5; }; fi; done; done; echo no; }\nf\necho $?\n",
    );

    assert_eq!(stdout(&output), "5\n");
}

#[test]
fn return_in_a_condition_or_an_and_or_list() {
    let output = run_shell(
        "f() { false || return 4; echo no; }\ng() { true && return 6; echo no; }\nf\necho $?\ng\necho $?\n",
    );

    assert_eq!(stdout(&output), "4\n6\n");
}

#[test]
fn return_status_is_taken_modulo_256() {
    let output = run_shell("f() { return 300; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "44\n");
}

#[test]
fn return_in_a_subshell_ends_the_subshell() {
    let output = run_shell("f() { ( return 4; echo no ); echo \"sub=$?\"; }\nf\n");

    assert_eq!(stdout(&output), "sub=4\n");
}

#[test]
fn return_in_eval_leaves_the_function() {
    let output = run_shell("f() { eval 'return 4'; echo no; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "4\n");
}

#[test]
fn return_in_a_pipeline_command_ends_that_command() {
    let output = run_shell("f() { echo a; return 2; echo b; }\nf | cat\necho $?\n");

    assert_eq!(stdout(&output), "a\n0\n");
}

#[test]
fn return_works_in_a_function_called_in_a_loop() {
    let output = run_shell("f() { return 1; }\nfor i in 1 2; do f || echo failed $i; done\n");

    assert_eq!(stdout(&output), "failed 1\nfailed 2\n");
}

// ---- break and continue ----

#[test]
fn break_does_not_cross_a_function_body() {
    // Like dash: the loops around the call are not enclosing (§2.14).
    let output =
        run_shell("f() { break; echo after-break; }\nfor i in 1 2; do f; echo \"i=$i\"; done\n");

    assert_eq!(stdout(&output), "after-break\ni=1\nafter-break\ni=2\n");
}

#[test]
fn a_loop_inside_a_function_uses_break_and_continue() {
    let output = run_shell(
        "f() { for i in 1 2 3; do case $i in 2) continue;; 3) break;; esac; echo $i; done; echo end; }\nfor j in a b; do f; done\n",
    );

    assert_eq!(stdout(&output), "1\nend\n1\nend\n");
}

#[test]
fn the_loops_are_counted_again_after_the_call() {
    let output = run_shell(
        "f() { break 2; }\nfor i in 1 2; do for j in 1 2; do f; echo \"$i$j\"; break 2; done; done\necho done\n",
    );

    assert_eq!(stdout(&output), "11\ndone\n");
}

// ---- outside a function ----

#[test]
fn return_outside_a_function_exits_a_script_like_dash() {
    let output = run_shell("echo before\nreturn 3\necho after\n");

    assert_eq!(stdout(&output), "before\n");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn return_with_a_bad_number_is_a_usage_error() {
    let output = run_shell("f() { return abc; echo no; }\nf\necho after\n");

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
}
