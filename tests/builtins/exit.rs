//! The `exit` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn exits_the_shell_with_the_status() {
    let output = run_shell("exit 4\necho after\n");

    assert_eq!(output.status.code(), Some(4));
    assert_eq!(stdout(&output), "");
}

#[test]
fn without_a_status_exits_with_the_last_one() {
    let output = run_shell("exit\necho after\n");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout(&output), "");

    let output = run_shell("false\nexit\necho after\n");
    assert_eq!(output.status.code(), Some(1));

    let output = run_shell("(exit 7); exit\n");
    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn exits_only_a_subshell() {
    let output = run_shell("(exit 3) || echo failed\necho after\n");

    assert_eq!(stdout(&output), "failed\nafter\n");
}

#[test]
fn output_written_before_is_kept() {
    let output = run_shell("echo before; exit 2\n");

    assert_eq!(stdout(&output), "before\n");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn runs_the_exit_trap_first() {
    let output = run_shell("trap 'echo trap $?' EXIT\nexit 3\necho after\n");

    assert_eq!(stdout(&output), "trap 3\n");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn the_exit_trap_runs_once_and_can_change_the_status() {
    let output = run_shell("trap 'echo bye; exit 5' EXIT\nexit 3\n");

    assert_eq!(stdout(&output), "bye\n");
    assert_eq!(output.status.code(), Some(5));
}

#[test]
fn unwinds_through_loops_functions_and_lists() {
    let output = run_shell(
        "trap 'echo trap' EXIT\nf() { for i in 1 2; do { echo in; exit 6; }; done; echo no; }\nf && echo no\necho no\n",
    );

    assert_eq!(stdout(&output), "in\ntrap\n");
    assert_eq!(output.status.code(), Some(6));
}

#[test]
fn unwinds_out_of_eval_and_dot_scripts() {
    let output = run_shell("trap 'echo trap' EXIT\neval 'exit 2'\necho no\n");

    assert_eq!(stdout(&output), "trap\n");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn the_status_is_taken_modulo_256() {
    let output = run_shell("exit 257\n");

    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn an_illegal_number_is_an_error_with_status_2() {
    for operand in ["abc", "-1", "1x", "--help", ""] {
        let output = run_shell(&format!("exit '{operand}'\necho after\n"));

        assert_eq!(output.status.code(), Some(2), "{operand}");
        assert_eq!(stdout(&output), "", "{operand}");
        assert!(
            stderr(&output).contains("rush: exit: Illegal number:"),
            "{operand}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn the_end_of_the_input_runs_the_exit_trap() {
    let output = run_shell("trap 'echo end $?' EXIT\nfalse\n");

    assert_eq!(stdout(&output), "end 1\n");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_failed_command_of_set_e_runs_the_exit_trap() {
    let output = run_shell("trap 'echo trap' EXIT\nset -e\nfalse\necho after\n");

    assert_eq!(stdout(&output), "trap\n");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_fatal_error_runs_the_exit_trap() {
    let output = run_shell("trap 'echo trap' EXIT\nreadonly x=1\nx=2\necho after\n");

    assert_eq!(stdout(&output), "trap\n");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_subshell_does_not_run_the_exit_trap_of_the_shell() {
    let output = run_shell("trap 'echo parent' EXIT\n(exit 2)\necho $(exit 3)\n: | exit 4\n");

    assert_eq!(stdout(&output), "\nparent\n");
}

#[test]
fn a_subshell_runs_its_own_exit_trap() {
    let output = run_shell("(trap 'echo sub' EXIT; echo body)\necho after\n");

    assert_eq!(stdout(&output), "body\nsub\nafter\n");
}

#[test]
fn exec_does_not_run_the_exit_trap() {
    let output = run_shell("trap 'echo trap' EXIT\nexec echo replaced\n");

    assert_eq!(stdout(&output), "replaced\n");
}

#[test]
fn with_c_the_status_and_the_trap_work_too() {
    use crate::common::shell_command;

    let output = shell_command(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")))
        .args(["-c", "trap 'echo trap' EXIT; exit 9"])
        .output()
        .unwrap();

    assert_eq!(stdout(&output), "trap\n");
    assert_eq!(output.status.code(), Some(9));
}
