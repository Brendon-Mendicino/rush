//! The `fc` built-in and the command history it works on. The history only
//! exists in an interactive shell, so most tests drive one on a pty.

use std::fs;

use crate::common::{pty::InteractiveShell, run_shell, stdout, test_dir};

/// Type the commands one by one, waiting for each prompt.
fn type_commands(sh: &mut InteractiveShell, commands: &[&str]) {
    for command in commands {
        sh.send(&format!("{command}\n"));
        sh.expect_prompt();
    }
}

#[test]
fn a_non_interactive_shell_has_an_empty_history() {
    let output = run_shell("echo a\nfc -l\necho status $?\n");

    assert_eq!(stdout(&output), "a\nstatus 0\n");
}

#[test]
fn lists_the_commands_with_their_numbers() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo one", "echo two"]);

    sh.send("fc -l\n");
    let out = sh.expect_prompt();

    assert!(out.contains("1\techo one\r\n2\techo two\r\n"), "{out:?}");
}

#[test]
fn n_drops_the_numbers_and_r_reverses() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo one", "echo two"]);

    sh.send("fc -ln\n");
    let out = sh.expect_prompt();
    assert!(out.contains("\techo one\r\n\techo two\r\n"), "{out:?}");

    sh.send("fc -lr\n");
    let out = sh.expect_prompt();
    assert!(out.contains("3\tfc -ln\r\n"), "{out:?}");
    let two = out.find("2\techo two").unwrap();
    let one = out.find("1\techo one").unwrap();
    assert!(two < one, "{out:?}");
}

#[test]
fn a_range_is_numbers_offsets_or_prefixes() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo a", "echo b", "true", "echo c"]);

    sh.send("fc -l 2 3\n");
    let out = sh.expect_prompt();
    assert!(out.contains("2\techo b\r\n3\ttrue\r\n"), "{out:?}");
    assert!(
        !out.contains("echo c") && !out.contains("echo a"),
        "{out:?}"
    );

    sh.send("fc -l -2\n");
    let out = sh.expect_prompt();
    // A listing is entered in the history like any command (only the `fc` that
    // edits is not).
    assert!(out.contains("4\techo c\r\n5\tfc -l 2 3\r\n"), "{out:?}");
    assert!(!out.contains("echo b\r\n"), "{out:?}");

    sh.send("fc -l tr echo\n");
    let out = sh.expect_prompt();
    assert!(out.contains("3\ttrue\r\n4\techo c\r\n"), "{out:?}");

    // Backwards: reversed.
    sh.send("fc -l 3 1\n");
    let out = sh.expect_prompt();
    assert!(
        out.find("3\ttrue").unwrap() < out.find("1\techo a").unwrap(),
        "{out:?}"
    );
}

#[test]
fn lists_only_the_last_16_by_default() {
    let mut sh = InteractiveShell::spawn();
    for i in 1..=20 {
        type_commands(&mut sh, &[&format!("echo n{i}x")]);
    }

    sh.send("fc -l\n");
    let out = sh.expect_prompt();

    assert!(!out.contains("\techo n4x\r\n"), "{out:?}");
    assert!(out.contains("5\techo n5x\r\n"), "{out:?}");
    assert!(out.contains("20\techo n20x\r\n"), "{out:?}");
}

#[test]
fn a_command_of_several_lines_is_one_entry() {
    let mut sh = InteractiveShell::spawn();
    sh.send("if true\n");
    sh.stdout.expect("> ");
    sh.send("then echo x\nfi\n");
    sh.expect_prompt();

    sh.send("fc -l\n");
    let out = sh.expect_prompt();
    assert!(
        out.contains("1\tif true\r\nthen echo x\r\nfi\r\n"),
        "{out:?}"
    );
}

#[test]
fn s_runs_the_previous_command_again_and_echoes_it() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo hello"]);

    sh.send("fc -s\n");
    sh.stderr.expect("echo hello\n");
    sh.stdout.expect("hello\r\n");
    sh.expect_prompt();
}

#[test]
fn s_substitutes_once() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo aa", "echo bb"]);

    sh.send("fc -s a=x echo\n");
    sh.stderr.expect("echo bb\n");
    sh.expect_prompt();

    sh.send("fc -s b=y 1\n");
    sh.stderr.expect("echo aa\n");
}

#[test]
fn s_substitution_replaces_the_first_occurrence() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo a a"]);

    sh.send("fc -s a=b\n");
    sh.stderr.expect("echo b a\n");
    sh.stdout.expect("b a\r\n");
}

#[test]
fn the_rerun_command_is_in_the_history_but_not_the_fc() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo hello", "fc -s"]);

    sh.send("fc -l\n");
    let out = sh.expect_prompt();

    assert!(
        out.contains("1\techo hello\r\n2\techo hello\r\n"),
        "{out:?}"
    );
    assert!(!out.contains("fc -s"), "{out:?}");
}

#[test]
fn edits_with_the_editor_then_runs_the_result() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo abc"]);

    sh.send("fc -e 'sed -i s/b/X/' \n");
    sh.stderr.expect("echo aXc\n");
    sh.stdout.expect("aXc\r\n");
    sh.expect_prompt();
}

#[test]
fn the_editor_comes_from_fcedit() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo abc", "FCEDIT='sed -i s/b/Y/'"]);
    // `FCEDIT=...` is the last command: edit the one before it.
    sh.send("fc 1 1\n");
    sh.stdout.expect("aYc\r\n");
}

#[test]
fn a_failing_editor_stops_the_command() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo abc"]);

    sh.send("fc -e false; echo status $?\n");
    sh.stdout.expect("status 1\r\n");
    sh.expect_prompt();
    sh.send("fc -l\n");
    let out = sh.expect_prompt();
    assert!(!out.contains("2\techo abc"), "{out:?}");
}

#[test]
fn a_reverse_edit_of_a_range_runs_it_backwards() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo 1", "echo 2"]);

    sh.send("fc -r -e true 1 2\n");
    sh.stdout.expect("2\r\n1\r\n");
}

#[test]
fn no_matching_command_is_an_error() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["echo a"]);

    sh.send("fc -l nothing; echo status $?\n");
    sh.stderr.expect("fc: no command found");
    sh.stdout.expect("status 1\r\n");
}

#[test]
fn histsize_bounds_the_list_but_not_the_numbers() {
    let mut sh = InteractiveShell::spawn();
    type_commands(&mut sh, &["HISTSIZE=2", "echo a", "echo b"]);

    sh.send("fc -l\n");
    let out = sh.expect_prompt();
    assert!(!out.contains("HISTSIZE"), "{out:?}");
    assert!(out.contains("2\techo a\r\n3\techo b\r\n"), "{out:?}");
}

#[test]
fn histfile_is_read_at_startup_and_appended_at_exit() {
    let dir = test_dir("fc-histfile");
    let file = dir.join("hist");
    fs::write(&file, "echo old\n").unwrap();
    let start = format!(
        "HISTFILE={} exec {} -i\n",
        file.display(),
        env!("CARGO_BIN_EXE_rush")
    );

    let mut sh = InteractiveShell::spawn();
    sh.send(&start);
    sh.expect_prompt();
    sh.send("echo session\n");
    sh.expect_prompt();
    sh.send("fc -l\n");
    let out = sh.expect_prompt();
    assert!(
        out.contains("1\techo old\r\n2\techo session\r\n"),
        "{out:?}"
    );
    sh.send("exit\n");
    let _ = sh.child.wait();

    let saved = fs::read_to_string(&file).unwrap();
    assert_eq!(saved, "echo old\necho session\nfc -l\nexit\n");
}
