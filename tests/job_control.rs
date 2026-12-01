//! Job control: process groups, the terminal and signals in interactive mode (on
//! a pty), and their absence in non-interactive mode.

mod common;

use std::fs;

use common::{
    pty::{InteractiveShell, PROMPT, RED},
    run_shell, stdout,
};

/// `pid`, `pgrp` and `tpgid` (foreground group of the terminal) from a line of
/// `/proc/<pid>/stat`, as printed by `cat /proc/self/stat`.
///
/// The line is `pid (comm) state ppid pgrp session tty_nr tpgid ...`: `pgrp`
/// tells which process group `cat` runs in, `tpgid` which group owns its
/// terminal. The kernel fills them in while `cat` runs, so they show the state
/// of the job, not of the shell.
fn stat_ids(output: &str) -> (i32, i32, i32) {
    let line = output.lines().find(|l| l.contains(" (cat) ")).unwrap();
    let (pid, rest) = line.split_once(" (cat) ").unwrap();
    // state ppid pgrp session tty_nr tpgid
    let fields: Vec<_> = rest.split_whitespace().collect();

    (
        pid.parse().unwrap(),
        fields[2].parse().unwrap(),
        fields[5].parse().unwrap(),
    )
}

/// The `SigIgn` mask from a `/proc/<pid>/status` file: a hex bitmask of the
/// signals the process ignores (`SIG_IGN`), bit `n - 1` for signal `n`. Ignored
/// signals survive exec, so a child that is not reset shows the shell's ones.
fn ignored_signals(status: &str) -> u64 {
    let line = status.lines().find(|l| l.starts_with("SigIgn:")).unwrap();
    u64::from_str_radix(line["SigIgn:".len()..].trim(), 16).unwrap()
}

/// The `SigIgn` bits of the signals an interactive shell ignores and its
/// children must reset to default.
fn job_control_mask() -> u64 {
    [
        libc::SIGINT,
        libc::SIGQUIT,
        libc::SIGTSTP,
        libc::SIGTTIN,
        libc::SIGTTOU,
    ]
    .iter()
    .fold(0, |mask, sig| mask | 1 << (sig - 1))
}

#[test]
fn non_interactive_children_stay_in_the_shell_group() {
    let output = run_shell("cat /proc/self/stat\n");

    // pid (comm) state ppid pgrp ...
    let stat = stdout(&output);
    let (_, rest) = stat.split_once(") ").unwrap();
    let pgrp: i32 = rest.split_whitespace().nth(2).unwrap().parse().unwrap();

    // The shell was spawned in the test's group and does no job control.
    // `getpgrp()` is the process group of the calling process (the test).
    assert_eq!(pgrp, unsafe { libc::getpgrp() });
}

#[test]
fn foreground_job_gets_its_own_group_and_the_terminal() {
    let mut sh = InteractiveShell::spawn();

    sh.send("cat /proc/self/stat\n");
    let (pid, pgrp, tpgid) = stat_ids(&sh.expect_prompt());
    assert_eq!(pgrp, pid, "a single command leads its group");
    assert_ne!(pgrp, sh.pid(), "the job is not in the shell's group");
    assert_eq!(tpgid, pgrp, "the job owns the terminal");

    sh.send("sleep 0 | cat /proc/self/stat\n");
    let (pid, pgrp, tpgid) = stat_ids(&sh.expect_prompt());
    assert_ne!(
        pgrp, pid,
        "the first command of the pipeline leads the group"
    );
    assert_ne!(pgrp, sh.pid());
    assert_eq!(tpgid, pgrp);

    assert_eq!(
        sh.foreground_pgid(),
        sh.pid(),
        "the shell takes the terminal back"
    );
}

#[test]
fn foreground_job_can_read_the_terminal() {
    let mut sh = InteractiveShell::spawn();

    sh.send("cat\n");
    sh.wait_foreground_job("cat");
    sh.send("typed\n");
    sh.stdout.expect("typed\r\n");
    // End of input for cat.
    sh.send("\x04");

    assert!(!sh.expect_prompt().contains(RED), "cat succeeded");
}

#[test]
fn children_restore_the_default_signal_handling() {
    let mut sh = InteractiveShell::spawn();
    let mask = job_control_mask();

    let shell_status = fs::read_to_string(format!("/proc/{}/status", sh.pid())).unwrap();
    assert_eq!(
        ignored_signals(&shell_status) & mask,
        mask,
        "the shell ignores them"
    );

    sh.send("grep SigIgn /proc/self/status\n");
    assert_eq!(ignored_signals(&sh.expect_prompt()) & mask, 0);

    sh.send("grep SigIgn /proc/self/status | cat\n");
    assert_eq!(ignored_signals(&sh.expect_prompt()) & mask, 0);
}

#[test]
fn ctrl_c_interrupts_the_foreground_job() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    sh.stderr.expect("Terminated by signal SIGINT");
    assert!(sh.expect_prompt().contains(RED), "the status is 130");

    sh.send("echo alive\n");
    sh.stdout.expect("alive\r\n");
}

#[test]
fn ctrl_z_stops_the_foreground_job() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30\n");
    let pgid = sh.wait_foreground_job("sleep");
    sh.send("\x1a");

    // Reported in the format of `jobs`.
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();
    assert_eq!(
        sh.foreground_pgid(),
        sh.pid(),
        "the shell takes the terminal back"
    );

    let stat = fs::read_to_string(format!("/proc/{pgid}/stat")).unwrap();
    assert!(stat.contains(") T "), "sleep is stopped: {stat}");

    sh.send("echo alive\n");
    sh.stdout.expect("alive\r\n");

    // Don't leave the stopped `sleep` around: a negative pid sends the signal
    // to the whole process group. SIGKILL works on stopped processes too.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
}

#[test]
fn subshell_commands_join_the_job_group() {
    let mut sh = InteractiveShell::spawn();

    // `cat` is a child of the forked subshell, which leads the job's group.
    sh.send("(cat /proc/self/stat)\n");
    let (pid, pgrp, tpgid) = stat_ids(&sh.expect_prompt());
    assert_ne!(pgrp, pid, "the subshell leads the group, not cat");
    assert_ne!(pgrp, sh.pid());
    assert_eq!(tpgid, pgrp, "the job owns the terminal");

    assert_eq!(sh.foreground_pgid(), sh.pid());
}

#[test]
fn subshell_can_read_the_terminal() {
    let mut sh = InteractiveShell::spawn();

    sh.send("(cat)\n");
    sh.wait_foreground_process("cat");
    sh.send("typed\n");
    sh.stdout.expect("typed\r\n");
    sh.send("\x04");

    assert!(!sh.expect_prompt().contains(RED));
}

#[test]
fn ctrl_c_interrupts_a_subshell() {
    let mut sh = InteractiveShell::spawn();

    sh.send("(sleep 30; echo after)\n");
    sh.wait_foreground_process("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    assert!(
        !output.contains("after"),
        "the subshell went on: {output:?}"
    );
    assert!(output.contains(RED));
}

#[test]
fn ctrl_z_stops_a_subshell() {
    let mut sh = InteractiveShell::spawn();

    sh.send("(sleep 30; echo after)\n");
    let pgid = sh.wait_foreground_process("sleep");
    sh.send("\x1a");

    sh.stderr
        .expect("[1] + Stopped (SIGTSTP) (sleep 30; echo after)\n");
    let output = sh.expect_prompt();
    assert!(!output.contains("after"), "{output:?}");
    assert_eq!(sh.foreground_pgid(), sh.pid());

    // The subshell itself is stopped, not only its child.
    let stat = fs::read_to_string(format!("/proc/{pgid}/stat")).unwrap();
    assert!(stat.contains(") T "), "the subshell is not stopped: {stat}");

    unsafe { libc::kill(-pgid, libc::SIGKILL) };
}

#[test]
fn async_job_does_not_take_the_terminal() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30 &\n");
    // `[job number] pid`
    sh.stderr.expect("[1] ");
    let pid: i32 = sh.stderr.expect("\n").trim().parse().unwrap();

    sh.expect_prompt();
    assert_eq!(sh.foreground_pgid(), sh.pid());

    // Its own process group, like any job.
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let (_, rest) = stat.rsplit_once(") ").unwrap();
    let pgrp: i32 = rest.split_whitespace().nth(2).unwrap().parse().unwrap();
    assert_eq!(pgrp, pid);

    unsafe { libc::kill(-pid, libc::SIGKILL) };
}

#[test]
fn completed_background_jobs_are_reported_before_the_prompt() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 0.1 &\n");
    sh.stderr.expect("[1] ");
    sh.expect_prompt();

    sh.send("sleep 0.5\n");
    sh.stderr.expect("[1] + Done sleep 0.1\n");
    sh.expect_prompt();

    // Reported once, then forgotten.
    sh.send("jobs\necho end\n");
    let output = sh.stdout.expect("end\r\n");
    assert!(!output.contains("[1]"), "{output:?}");
}

#[test]
fn ctrl_z_does_not_stop_a_command_substitution() {
    let mut sh = InteractiveShell::spawn();

    sh.send("echo $(sleep 0.5 && echo test)\n");
    // Not a job: it runs in the shell's group, which keeps the terminal.
    sh.wait_shell_group_process("sleep");
    assert_eq!(sh.foreground_pgid(), sh.pid());
    sh.send("\x1a");

    // Ignored: the substitution completes and the shell goes on.
    sh.stdout.expect("test\r\n");
    sh.expect_prompt();
    assert_eq!(sh.foreground_pgid(), sh.pid());

    sh.send("jobs\necho end\n");
    let output = sh.stdout.expect("end\r\n");
    assert!(!output.contains("[1]"), "not in the job table: {output:?}");
}

#[test]
fn ctrl_c_interrupts_a_command_substitution() {
    let mut sh = InteractiveShell::spawn();

    sh.send("echo $(sleep 30; echo test) after\n");
    sh.wait_shell_group_process("sleep");
    sh.send("\x03");

    // The shell survives and gets the terminal back.
    sh.expect_prompt();
    assert_eq!(sh.foreground_pgid(), sh.pid());
    sh.send("echo alive\n");
    sh.stdout.expect("alive\r\n");
}

#[test]
fn ctrl_c_stops_the_rest_of_the_list() {
    let mut sh = InteractiveShell::spawn();

    // Like dash and bash: the commands after the interrupted one don't run.
    sh.send("sleep 30; echo after\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    assert!(!output.contains("after"), "the list went on: {output:?}");
    assert!(output.contains(RED), "the status is 130");
}

#[test]
fn ctrl_c_in_the_condition_stops_the_if() {
    let mut sh = InteractiveShell::spawn();

    sh.send("if sleep 30; then echo then; else echo else; fi\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    assert!(
        !output.contains("then") && !output.contains("else"),
        "a part of the if ran: {output:?}"
    );
    assert!(output.contains(RED), "the status is 130");
}

#[test]
fn ctrl_c_stops_a_for_loop() {
    let mut sh = InteractiveShell::spawn();

    sh.send("for i in 1 2 3; do sleep 30; echo $i; done\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    // The numbers would be lines of their own (the prompt's color code has
    // digits too).
    assert!(
        !["1\r\n", "2\r\n", "3\r\n"]
            .iter()
            .any(|n| output.contains(n)),
        "the loop went on: {output:?}"
    );
    assert!(output.contains(RED), "the status is 130");
}

#[test]
fn ctrl_c_stops_a_while_loop() {
    let mut sh = InteractiveShell::spawn();

    sh.send("while true; do sleep 30; echo no; done\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    assert!(!output.contains("no"), "the loop went on: {output:?}");
    assert!(output.contains(RED), "the status is 130");
}

#[test]
fn ctrl_c_in_the_condition_stops_until() {
    let mut sh = InteractiveShell::spawn();

    // An interrupted condition is not a failure that runs the body.
    sh.send("until sleep 30; do echo no; done\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x03");

    let output = sh.expect_prompt();
    assert!(!output.contains("no"), "the loop went on: {output:?}");
    assert!(output.contains(RED), "the status is 130");
}

#[test]
fn ctrl_z_in_an_if_stops_the_command_and_what_follows_it() {
    let mut sh = InteractiveShell::spawn();

    // The if runs in the shell: its commands are jobs of their own, and the
    // stopped one ends the `if` (like bash): `after` doesn't run.
    sh.send("if true; then sleep 30; echo after; fi\n");
    let pgid = sh.wait_foreground_job("sleep");
    sh.send("\x1a");

    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();
    assert_eq!(sh.foreground_pgid(), sh.pid());
    sh.send("echo end\n");
    assert_eq!(sh.stdout.expect("end\r\n"), "end\r\n");

    unsafe { libc::kill(-pgid, libc::SIGKILL) };
}

#[test]
fn hyphen_shows_interactive_and_job_control() {
    let mut sh = InteractiveShell::spawn();

    sh.send("echo \"[$-]\"\n");
    sh.stdout.expect("[im]\r\n");
}

#[test]
fn an_incomplete_command_gets_the_continuation_prompt() {
    let mut sh = InteractiveShell::spawn();

    sh.send("if true\n");
    sh.stdout.expect("> ");
    sh.send("then echo yes\n");
    sh.stdout.expect("> ");
    sh.send("fi\n");
    assert!(sh.expect_prompt().contains("yes"));

    sh.send("echo \"a\n");
    sh.stdout.expect("> ");
    sh.send("b\"\n");
    assert!(sh.expect_prompt().contains("a\r\nb"));
}

#[test]
fn stdin_and_stderr_must_be_terminals_to_be_interactive() {
    // Only stdin (and stdout) is a terminal here: no `-i`, no prompt, no job
    // control.
    let mut sh = InteractiveShell::start(&[]);

    sh.send("echo \"[$-]\"\n");
    let output = sh.stdout.expect("[]\r\n");
    assert!(!output.contains(PROMPT), "{output:?}");
}

#[test]
fn ignoreeof_keeps_an_interactive_shell_running() {
    let mut sh = InteractiveShell::spawn_args(&["-o", "ignoreeof"]);

    sh.send("\x04");
    sh.stderr.expect("Use \"exit\" to leave the shell.\n");
    sh.expect_prompt();

    // Still reading commands, and `exit` leaves.
    sh.send("echo alive\n");
    sh.stdout.expect("alive\r\n");
    sh.send("exit 3\n");
    assert_eq!(sh.child.wait().unwrap().code(), Some(3));
}

#[test]
fn eof_exits_an_interactive_shell_without_ignoreeof() {
    let mut sh = InteractiveShell::spawn();

    sh.send("\x04");
    assert_eq!(sh.child.wait().unwrap().code(), Some(0));
}

#[test]
fn notify_reports_a_finished_job_at_once() {
    let mut sh = InteractiveShell::spawn_args(&["-b"]);

    sh.send("sleep 0.3 &\n");
    sh.stderr.expect("[1] ");
    sh.expect_prompt();

    // Nothing is typed: the report comes by itself, and the prompt after it.
    sh.stderr.expect("[1] + Done sleep 0.3\n");
    sh.expect_prompt();

    // Only once.
    sh.send("jobs\necho end\n");
    let output = sh.stdout.expect("end\r\n");
    assert!(!output.contains("[1]"), "{output:?}");
}

#[test]
fn set_b_turns_notify_on() {
    let mut sh = InteractiveShell::spawn();

    sh.send("set -b\n");
    sh.expect_prompt();
    sh.send("sleep 0.3 &\n");
    sh.stderr.expect("[1] ");
    sh.expect_prompt();
    // The shell is already waiting for the next line.
    sh.stderr.expect("[1] + Done sleep 0.3\n");
}

#[test]
fn monitor_can_be_turned_off_and_on_in_an_interactive_shell() {
    let mut sh = InteractiveShell::spawn();

    sh.send("set +m\n");
    sh.expect_prompt();
    sh.send("echo \"[$-]\"\n");
    assert!(sh.expect_prompt().contains("[i]\r\n"));
    sh.send("fg\n");
    sh.stderr.expect("no job control");
    sh.expect_prompt();

    // Without job control a command stays in the shell's group, which keeps the
    // terminal.
    sh.send("cat /proc/self/stat\n");
    let output = sh.expect_prompt();
    let (_, pgrp, tpgid) = stat_ids(&output);
    assert_eq!((pgrp, tpgid), (sh.pid(), sh.pid()));

    sh.send("set -m\n");
    sh.expect_prompt();
    sh.send("echo \"[$-]\"\n");
    assert!(sh.expect_prompt().contains("[im]\r\n"));
    sh.send("cat /proc/self/stat\n");
    let output = sh.expect_prompt();
    let (pid, pgrp, tpgid) = stat_ids(&output);
    assert_eq!((pgrp, tpgid), (pid, pid));
}

#[test]
fn monitor_in_a_script_on_a_terminal_gives_job_control() {
    // stdin is the terminal, the commands come from `-c`.
    let mut sh = InteractiveShell::start(&["-m", "-c", "echo \"[$-]\"; cat /proc/self/stat"]);

    let output = sh.stdout.expect("[m]\r\n");
    assert!(!output.contains("not"), "{output:?}");
    let output = sh.stdout.expect("\r\n");
    let (pid, pgrp, tpgid) = stat_ids(&output);
    assert_eq!((pgrp, tpgid), (pid, pid));
}

#[test]
fn ctrl_z_in_a_loop_stops_the_loop() {
    let mut sh = InteractiveShell::spawn();

    sh.send("for i in 1 2; do sleep 30; echo it$i; done; echo after\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x1a");
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();

    // Neither the rest of the body, the next iteration nor what follows the
    // loop run (like bash).
    sh.send("echo end\n");
    let output = sh.stdout.expect("end\r\n");
    assert_eq!(output, "end\r\n");

    // Killing the stopped job continues it so that it can die.
    sh.send("kill %1; wait %1; echo st$?\n");
    sh.stdout.expect("st143\r\n");
}

#[test]
fn ctrl_z_stops_an_and_or_list_and_the_rest_of_the_line() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30 || echo or; echo seq\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x1a");
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();

    sh.send("echo end\n");
    assert_eq!(sh.stdout.expect("end\r\n"), "end\r\n");
    sh.send("kill -9 %1\n");
    sh.expect_prompt();
}

#[test]
fn fg_killed_by_sigint_stops_the_lists_around_it() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30 &\n");
    sh.expect_prompt();

    sh.send("fg || echo or; echo seq\n");
    sh.stdout.expect("sleep 30\r\n");
    sh.wait_foreground_process("sleep");
    sh.send("\x03");
    sh.expect_prompt();

    sh.send("echo end\n");
    assert_eq!(sh.stdout.expect("end\r\n"), "end\r\n");
}

#[test]
fn fg_stopped_again_stops_the_lists_around_it() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x1a");
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();

    sh.send("fg; echo seq\n");
    sh.stdout.expect("sleep 30\r\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x1a");
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();

    sh.send("echo end\n");
    assert_eq!(sh.stdout.expect("end\r\n"), "end\r\n");
    sh.send("kill -9 %1\n");
    sh.expect_prompt();
}

#[test]
fn bg_keeps_the_job_known_to_wait_and_kill() {
    let mut sh = InteractiveShell::spawn();

    sh.send("sleep 30\n");
    sh.wait_foreground_job("sleep");
    sh.send("\x1a");
    sh.stderr.expect("[1] + Stopped (SIGTSTP) sleep 30\n");
    sh.expect_prompt();

    sh.send("bg\n");
    sh.stdout.expect("[1] sleep 30\r\n");
    sh.expect_prompt();
    sh.send("kill -HUP %1; wait %1; echo st$?\n");
    sh.stdout.expect("st129\r\n");
}

#[test]
fn wait_for_a_background_job_with_job_control() {
    let mut sh = InteractiveShell::spawn();

    sh.send("(sleep 0.2; exit 5) &\n");
    sh.expect_prompt();
    sh.send("wait %1; echo st$?\n");
    sh.stdout.expect("st5\r\n");

    // It was forgotten by `wait`: nothing to report at the next prompt.
    sh.send("jobs; echo end\n");
    assert!(!sh.stdout.expect("end\r\n").contains("[1]"));
}
