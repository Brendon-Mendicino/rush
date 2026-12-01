//! The `wait` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn waits_for_the_last_async_list() {
    let output = run_shell("sleep 0.2; echo done & wait $!\necho after\n");

    assert_eq!(stdout(&output), "done\nafter\n");
}

#[test]
fn gives_the_status_of_the_process() {
    let output = run_shell("(exit 3) & wait $!\necho $?\n");

    assert_eq!(stdout(&output), "3\n");
}

#[test]
fn a_killed_process_gives_128_plus_the_signal() {
    let output = run_shell("exec sleep 5 & kill -9 $!; wait $!; echo $?\n");

    assert_eq!(stdout(&output), "137\n");
}

#[test]
fn an_unknown_process_is_127() {
    let output = run_shell("wait 99999; echo $?\n");

    assert_eq!(stdout(&output), "127\n");
    assert!(
        !stderr(&output).contains("rush: wait"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_status_is_the_one_of_the_last_operand() {
    let output =
        run_shell("(exit 4) & a=$!; (exit 5) & b=$!; wait $a $b; echo $?; wait $b $a; echo $?\n");

    // The second wait is for processes already waited for: unknown.
    assert_eq!(stdout(&output), "5\n127\n");
}

#[test]
fn a_job_id_names_the_job() {
    let output = run_shell("sleep 0.1; exit 6 &\nwait %1; echo $?\nwait %1; echo $?\n");

    assert_eq!(stdout(&output), "6\n127\n");
    assert!(stderr(&output).contains("rush: wait: %1: no such job"));
}

#[test]
fn without_operands_it_waits_for_every_child() {
    let output = run_shell("(sleep 0.2; echo a) &\n(sleep 0.3; echo b) &\nwait\necho $?\n");

    assert_eq!(stdout(&output), "a\nb\n0\n");
}

#[test]
fn without_operands_the_status_is_0_whatever_the_children_gave() {
    let output = run_shell("(exit 3) &\nwait\necho $?\njobs\n");

    // The jobs it waited for are forgotten.
    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn a_bad_operand_is_an_error() {
    let output = run_shell("wait abc\necho $?\n");

    assert!(stderr(&output).contains("rush: wait: Illegal number: abc"));
    assert_eq!(stdout(&output), "2\n");
}

#[test]
fn a_trapped_signal_interrupts_it() {
    let output = run_shell(
        "trap 'echo trapped' USR1\n\
         exec sleep 5 &\n\
         pid=$!\n\
         (sleep 0.2; kill -USR1 $$) &\n\
         wait $pid\n\
         echo $?\n\
         kill $pid\n",
    );

    assert_eq!(stdout(&output), "trapped\n138\n");
}

#[test]
fn an_untrapped_child_exit_does_not_interrupt_it() {
    let output = run_shell("(sleep 0.1) &\n(sleep 0.3; exit 2) & wait $!\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
}

#[test]
fn a_subshell_has_no_children() {
    let output = run_shell("sleep 0.3 & p=$!\n(wait $p; echo $?)\nwait $p; echo $?\n");

    assert_eq!(stdout(&output), "127\n0\n");
}

#[test]
fn works_in_a_pipeline_and_with_a_redirection() {
    let output = run_shell("(exit 2) & wait $! | cat\nwait >/dev/null; echo ok\n");

    assert_eq!(stdout(&output), "ok\n");
}

#[test]
fn a_shell_that_starts_many_jobs_keeps_none_as_zombies() {
    let output = run_shell(
        "for i in 1 2 3 4 5 6; do true & done\nsleep 0.3\ntrue &\n\
         ps -o stat= --ppid $$ | grep -c Z\n",
    );

    // Only the job started right before `ps` may still be waiting.
    let zombies: i32 = stdout(&output).trim().parse().unwrap();
    assert!(zombies <= 1, "{}", stdout(&output));
}
