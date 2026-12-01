//! The `kill` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn sends_sigterm_by_default() {
    let output = run_shell("exec sleep 5 & kill $!; wait $!; echo $?\n");

    assert_eq!(stdout(&output), "143\n");
}

#[test]
fn the_signal_by_name_or_number() {
    let script = "\
        exec sleep 5 & kill -s KILL $!; wait $!; echo $?\n\
        exec sleep 5 & kill -HUP $!; wait $!; echo $?\n\
        exec sleep 5 & kill -SIGUSR1 $!; wait $!; echo $?\n\
        exec sleep 5 & kill -9 $!; wait $!; echo $?\n\
        exec sleep 5 & kill -n 12 $!; wait $!; echo $?\n\
        exec sleep 5 & kill -s 15 $!; wait $!; echo $?\n";
    let output = run_shell(script);

    assert_eq!(stdout(&output), "137\n129\n138\n137\n140\n143\n");
}

#[test]
fn signal_0_only_checks() {
    let output =
        run_shell("exec sleep 5 & kill -0 $!; echo $?; kill $!; wait $!; kill -0 99999; echo $?\n");

    assert_eq!(stdout(&output), "0\n1\n");
    assert!(stderr(&output).contains("rush: kill: (99999) - No such process"));
}

#[test]
fn a_failing_operand_does_not_stop_the_others() {
    let output = run_shell("exec sleep 5 & kill 99999 $!; echo $?; wait $!; echo $?\n");

    assert_eq!(stdout(&output), "1\n143\n");
    assert!(stderr(&output).contains("rush: kill: (99999) - No such process"));
}

#[test]
fn double_dash_ends_the_options() {
    let output = run_shell("exec sleep 5 & kill -s TERM -- $!; wait $!; echo $?\n");

    assert_eq!(stdout(&output), "143\n");
}

#[test]
fn a_negative_pid_is_a_process_group() {
    let output = run_shell("kill -- -99999; echo $?\n");

    assert!(stderr(&output).contains("rush: kill: (-99999) - No such process"));
    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn a_job_id_signals_the_job() {
    let output = run_shell(
        "exec sleep 5 &\nkill %1\nwait %1\necho $?\nexec sleep 5 &\nkill -9 %%\nwait %1; echo $?\n",
    );

    assert_eq!(stdout(&output), "143\n137\n");
}

#[test]
fn a_bad_job_id_is_an_error() {
    let output = run_shell("kill %3; echo $?\n");

    assert!(stderr(&output).contains("rush: kill: %3: no such job"));
    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn l_lists_the_signal_names() {
    let output = run_shell("kill -l\n");
    let out = stdout(&output);
    let names: Vec<&str> = out.lines().collect();

    assert_eq!(&names[..3], ["HUP", "INT", "QUIT"]);
    assert!(names.contains(&"TERM") && names.contains(&"KILL"));
}

#[test]
fn l_translates_numbers_exit_statuses_and_names() {
    let output = run_shell("kill -l 9 130 143 HUP sigterm\n");

    assert_eq!(stdout(&output), "KILL\nINT\nTERM\n1\n15\n");
}

#[test]
fn l_with_a_bad_operand_fails() {
    let output = run_shell("kill -l FOO 1; echo $?\n");

    assert!(stderr(&output).contains("rush: kill: FOO: invalid signal specification"));
    assert_eq!(stdout(&output), "HUP\n1\n");
}

#[test]
fn usage_errors_are_2() {
    let script = "kill; echo $?\nkill -s; echo $?\nkill -s FOO 1; echo $?\nkill -FOO 1; echo $?\n";
    let output = run_shell(script);

    assert_eq!(stdout(&output), "2\n2\n2\n2\n");
    assert!(stderr(&output).contains("rush: kill: usage: kill"));
    assert!(stderr(&output).contains("invalid signal number or name: FOO"));
}

#[test]
fn a_bad_operand_is_an_error() {
    let output = run_shell("kill abc; echo $?\n");

    assert!(stderr(&output).contains("rush: kill: abc: arguments must be process or job IDs"));
    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn works_in_a_pipeline_and_with_a_redirection() {
    let output = run_shell("exec sleep 5 & kill $! | cat\nkill -l 9 >/dev/null; echo ok\nwait\n");

    assert_eq!(stdout(&output), "ok\n");
}

#[test]
fn is_a_built_in() {
    let output = run_shell("kill -l 2 >/dev/null; PATH= kill -l 2\n");

    assert_eq!(stdout(&output), "INT\n");
}
