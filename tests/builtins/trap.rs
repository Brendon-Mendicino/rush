//! The `trap` built-in. Signals are raised with `kill` (the external one: the
//! built-in is not registered yet).

use std::os::unix::process::ExitStatusExt;

use crate::common::{run_shell, run_shell_in, stderr, stdout, test_dir};

#[test]
fn an_exit_trap_runs_at_the_end_of_the_input() {
    let output = run_shell("trap 'echo bye' EXIT\necho hi\n");

    assert_eq!(stdout(&output), "hi\nbye\n");
}

#[test]
fn zero_is_exit() {
    let output = run_shell("trap 'echo bye' 0\ntrap\n");

    assert_eq!(stdout(&output), "trap -- 'echo bye' EXIT\nbye\n");
}

#[test]
fn a_signal_runs_the_action_between_commands() {
    let output = run_shell("trap 'echo got' USR1\nkill -USR1 $$\necho after\n");

    assert_eq!(stdout(&output), "got\nafter\n");
}

#[test]
fn signals_by_name_with_or_without_sig_and_by_number() {
    for condition in ["USR1", "SIGUSR1", "usr1", "sigusr1", "10"] {
        let output = run_shell(&format!(
            "trap 'echo got' {condition}\nkill -USR1 $$\necho after\n"
        ));

        assert_eq!(stdout(&output), "got\nafter\n", "{condition}");
    }
}

#[test]
fn the_action_is_run_like_eval_in_the_shell() {
    let output = run_shell("trap 'x=1; echo \"a b\" | tr a-z A-Z' USR1\nkill -USR1 $$\necho $x\n");

    assert_eq!(stdout(&output), "A B\n1\n");
}

#[test]
fn dollar_question_is_the_same_after_the_action() {
    let output = run_shell("trap 'echo in $?; true' USR1\nfalse\nkill -USR1 $$\necho $?\n");

    // `kill` succeeded: the status before the action.
    assert_eq!(stdout(&output), "in 0\n0\n");

    let output = run_shell("trap 'false' USR1\nkill -USR1 $$\necho $?\n");

    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn several_conditions_at_once() {
    let output = run_shell("trap 'echo got' USR1 USR2\nkill -USR2 $$\nkill -USR1 $$\n");

    assert_eq!(stdout(&output), "got\ngot\n");
}

#[test]
fn a_later_trap_replaces_the_earlier_one() {
    let output = run_shell("trap 'echo A' USR1\ntrap 'echo B' USR1\nkill -USR1 $$\n");

    assert_eq!(stdout(&output), "B\n");
}

#[test]
fn a_dash_resets_to_the_default() {
    let output =
        run_shell("trap 'echo got' EXIT USR1\ntrap - EXIT USR1\ntrap\nkill -USR1 $$\necho no\n");

    // The default action of SIGUSR1 ends the shell.
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.signal(), Some(libc::SIGUSR1));
}

#[test]
fn an_unsigned_integer_first_resets_every_condition() {
    let output = run_shell("trap 'echo got' EXIT USR1\ntrap 0 EXIT USR1\ntrap\necho end\n");

    assert_eq!(stdout(&output), "end\n");
}

#[test]
fn a_single_operand_is_a_condition_to_reset() {
    let output = run_shell("trap 'echo got' EXIT\ntrap EXIT\ntrap\necho end\n");

    assert_eq!(stdout(&output), "end\n");
}

#[test]
fn an_empty_action_ignores_the_signal() {
    let output = run_shell("trap '' USR1\nkill -USR1 $$\necho survived\n");

    assert_eq!(stdout(&output), "survived\n");
}

#[test]
fn an_ignored_signal_stays_ignored_in_the_programs() {
    let output = run_shell("trap '' USR1\nsh -c 'kill -USR1 $$; echo survived'\n");

    assert_eq!(stdout(&output), "survived\n");
}

#[test]
fn a_caught_signal_is_the_default_in_the_programs() {
    let output = run_shell("trap 'echo got' USR1\nsh -c 'kill -USR1 $$; echo survived'\necho $?\n");

    assert_eq!(stdout(&output), "138\n");
}

#[test]
fn ignored_signals_stay_ignored_in_subshells_and_pipelines() {
    let output = run_shell(
        "trap '' USR1\n(sh -c 'kill -USR1 $PPID; echo a')\n: | sh -c 'kill -USR1 $PPID; echo b'\necho $(sh -c 'kill -USR1 $PPID; echo c')\nsh -c 'kill -USR1 $PPID; echo d' &\nwait\n",
    );

    assert!(stdout(&output).contains("a\nb\nc\n"), "{}", stdout(&output));
}

#[test]
fn a_subshell_resets_the_traps_that_are_not_ignored() {
    let output = run_shell(
        "trap 'echo parent' USR1\ntrap '' USR2\n(trap)\necho \"[$(trap)]\"\n(kill -USR1 $$; echo sub)\n",
    );

    // The subshell lists the ignored one only, and the signal sent to the
    // parent runs its trap after the subshell.
    assert_eq!(
        stdout(&output),
        "trap -- '' USR2\n[trap -- '' USR2]\nsub\nparent\n"
    );
}

#[test]
fn a_trap_set_in_a_subshell_stays_there() {
    let output = run_shell("(trap 'echo sub' USR1; kill -USR1 $$; echo in)\ntrap\n");

    assert_eq!(stdout(&output), "in\n");
}

#[test]
fn a_subshell_signal_is_not_the_parents() {
    let output = run_shell(
        "trap 'echo got' USR1\n(kill -USR1 $BASHPID 2>/dev/null; sh -c 'kill -USR1 $PPID'; echo sub)\n",
    );

    // The child of the subshell signals the subshell, which has the default
    // action: it dies without a message from the trap.
    assert!(!stdout(&output).contains("sub"), "{}", stdout(&output));
}

#[test]
fn lists_the_traps_quoted_for_reinput() {
    let output = run_shell(
        "trap 'echo \"it'\"'\"'s\"' USR1\ntrap 'echo x' EXIT\ntrap '' TERM\ntrap -- 'a b' INT\ntrap\n",
    );

    assert_eq!(
        stdout(&output),
        "trap -- 'echo x' EXIT\ntrap -- 'a b' INT\ntrap -- 'echo \"it'\\''s\"' USR1\ntrap -- '' TERM\nx\n"
    );
}

#[test]
fn the_listing_can_be_read_back() {
    let dir = test_dir("trap_reinput");
    let output = run_shell_in(
        "trap 'echo \"it'\"'\"'s\"' USR1\ntrap '' USR2\ntrap > saved\ntrap - USR1 USR2\n. ./saved\ntrap\n",
        &dir,
    );

    assert_eq!(
        stdout(&output),
        "trap -- 'echo \"it'\\''s\"' USR1\ntrap -- '' USR2\n"
    );
}

#[test]
fn a_bad_condition_fails_and_the_others_are_set() {
    let output = run_shell("trap 'echo x' FOO USR1\necho $?\ntrap\n");

    assert_eq!(stdout(&output), "1\ntrap -- 'echo x' USR1\n");
    assert!(stderr(&output).contains("rush: trap: FOO: bad trap"));
}

#[test]
fn kill_and_stop_can_not_be_trapped() {
    for condition in ["KILL", "STOP", "9", "SIGKILL"] {
        let output = run_shell(&format!("trap 'echo x' {condition} || echo failed\ntrap\n"));

        assert_eq!(stdout(&output), "failed\n", "{condition}");
    }
}

#[test]
fn an_unknown_number_is_a_bad_condition() {
    let output = run_shell("trap 'echo x' 999 || echo failed\n");

    assert_eq!(stdout(&output), "failed\n");
}

#[test]
fn options_are_not_parsed() {
    let output = run_shell("trap -p\necho after\n");

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("rush: trap: Illegal option -p"));

    let output = run_shell("trap -- 'echo x' EXIT\n");
    assert_eq!(stdout(&output), "x\n");
}

#[test]
fn an_exit_in_an_action_exits_the_shell() {
    let output = run_shell("trap 'echo bye; exit 4' USR1 \nkill -USR1 $$\necho no\n");

    assert_eq!(stdout(&output), "bye\n");
    assert_eq!(output.status.code(), Some(4));
}

#[test]
fn an_exit_trap_and_a_signal_trap_run_in_order() {
    let output = run_shell("trap 'echo exit' EXIT\ntrap 'echo sig; exit 1' USR1\nkill -USR1 $$\n");

    assert_eq!(stdout(&output), "sig\nexit\n");
}

#[test]
fn a_return_in_an_action_leaves_the_function() {
    let output =
        run_shell("trap 'echo trap; return 4' USR1\nf() { kill -USR1 $$; echo no; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "trap\n4\n");
}

#[test]
fn a_return_without_a_status_in_an_action_uses_the_one_before_the_trap() {
    let output =
        run_shell("trap 'return' USR1\nf() { (exit 5); kill -USR1 $$; echo no; }\nf\necho $?\n");

    // `kill` ran last: its status is the one before the trap.
    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn a_foreground_program_gets_the_signal_and_the_trap_runs_after_it() {
    let output = run_shell(
        "trap 'echo trapped' TERM\nsh -c 'kill -TERM $PPID; sleep 0.2; echo child done'\necho after\n",
    );

    assert_eq!(stdout(&output), "child done\ntrapped\nafter\n");
}

#[test]
fn the_trap_of_a_signal_that_arrives_while_a_loop_runs() {
    let output = run_shell(
        "trap 'echo got; exit 0' USR1\nn=0\nwhile :; do n=$((n+1)); if [ $n = 3 ]; then kill -USR1 $$; fi; done\n",
    );

    assert_eq!(stdout(&output), "got\n");
}

#[test]
fn a_signal_ignored_when_a_non_interactive_shell_started_can_not_be_trapped() {
    use crate::common::shell_command;
    use std::os::unix::process::CommandExt;

    let mut command = shell_command(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")));
    // SAFETY: only `signal`, async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGUSR1, libc::SIG_IGN);
            Ok(())
        });
    }
    let output = crate::common::run(
        command,
        "trap 'echo got' USR1\nkill -USR1 $$\necho survived\ntrap\n",
    );

    assert_eq!(stdout(&output), "survived\n");
    assert_eq!(stderr(&output).matches("rush: trap").count(), 0);
}

#[test]
fn an_interactive_shell_runs_the_trap_while_it_waits_for_a_line() {
    use crate::common::pty::InteractiveShell;

    let mut sh = InteractiveShell::spawn();

    sh.send("trap 'echo got' USR1\n");
    sh.expect_prompt();
    // Nothing is typed: the trap runs by itself, and the prompt comes again.
    std::process::Command::new("kill")
        .args(["-USR1", &sh.pid().to_string()])
        .status()
        .unwrap();
    sh.stdout.expect("got\r\n");
    sh.expect_prompt();

    sh.send("echo still here\n");
    sh.stdout.expect("still here\r\n");
}

#[test]
fn ctrl_c_runs_the_trap_of_an_interactive_shell_at_the_prompt() {
    use crate::common::pty::InteractiveShell;

    let mut sh = InteractiveShell::spawn();

    sh.send("trap 'echo trapped' INT\n");
    sh.expect_prompt();

    // With job control the terminal sends it to the foreground job only: the
    // job dies and the shell, which catches the signal now, goes on.
    sh.send("sleep 30\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");
    sh.expect_prompt();

    // At the prompt it is the shell's own.
    sh.send("\x03");
    sh.stdout.expect("trapped\r\n");
    sh.expect_prompt();
    sh.send("echo alive\n");
    sh.stdout.expect("alive\r\n");
}

#[test]
fn an_interactive_shell_that_ignores_a_signal_keeps_it_ignored_in_the_jobs() {
    use crate::common::pty::InteractiveShell;

    let mut sh = InteractiveShell::spawn();

    sh.send("trap '' INT\n");
    sh.expect_prompt();
    sh.send("sh -c 'sleep 0.3; echo done'\n");
    sh.wait_foreground_job("sh");
    sh.send("\x03");
    sh.stdout.expect("done\r\n");
    sh.expect_prompt();
}
