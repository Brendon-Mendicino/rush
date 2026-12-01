//! The shell's command line: a script with arguments, `-c`, `-s`, the options,
//! and its exit status.

mod common;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Output};

use common::{run, shell_command, stderr, stdout, test_dir};

/// The shell started with `args`, `input` on its stdin.
fn rush(args: &[&str], input: &str, cwd: &Path) -> Output {
    let mut command = shell_command(cwd);
    command.args(args);
    run(command, input)
}

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

#[test]
fn a_script_with_arguments() {
    let dir = test_dir("a_script_with_arguments");
    fs::write(dir.join("script"), "echo \"$0\" $# \"$1\" \"$2\"\nexit 3\n").unwrap();

    // The script is the input: stdin is left to the commands.
    let output = rush(&["script", "a", "b c"], "not read\n", &dir);

    assert_eq!(stdout(&output), "script 2 a b c\n");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn a_script_reads_stdin_for_its_commands() {
    let dir = test_dir("a_script_reads_stdin_for_its_commands");
    fs::write(dir.join("script"), "cat\n").unwrap();

    let output = rush(&["script"], "from stdin\n", &dir);

    assert_eq!(stdout(&output), "from stdin\n");
}

#[test]
fn c_runs_a_string() {
    let output = rush(&["-c", "echo \"$0\" \"$@\"", "name", "a", "b"], "", tmp());
    assert_eq!(stdout(&output), "name a b\n");

    // Without a name, `$0` is the shell's.
    let output = rush(&["-c", "echo $0 $#"], "", tmp());
    assert_eq!(
        stdout(&output),
        format!("{} 0\n", env!("CARGO_BIN_EXE_rush"))
    );

    // The whole string is parsed at once: a quote can span lines.
    let output = rush(&["-c", "echo 'a\nb'"], "", tmp());
    assert_eq!(stdout(&output), "a\nb\n");
}

#[test]
fn s_reads_stdin_with_arguments() {
    let output = rush(&["-s", "a", "b"], "echo $# $1 $2\n", tmp());

    assert_eq!(stdout(&output), "2 a b\n");
}

#[test]
fn the_exit_status_is_the_one_of_the_last_command() {
    let output = rush(&["-c", "true; false"], "", tmp());
    assert_eq!(output.status.code(), Some(1));

    let output = rush(&[], "false\ntrue\n", tmp());
    assert_eq!(output.status.code(), Some(0));

    let output = rush(&[], "true\nfalse\n", tmp());
    assert_eq!(output.status.code(), Some(1));

    let output = rush(&["-c", ")"], "", tmp());
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_script_that_cannot_be_read() {
    let output = rush(&["/nonexistent/script"], "", tmp());
    assert!(stderr(&output).contains("rush: /nonexistent/script: No such file or directory"));
    assert_eq!(output.status.code(), Some(127));

    let dir = test_dir("a_script_that_cannot_be_read");
    let script = dir.join("script");
    fs::write(&script, "echo hi\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway.
    if fs::read(&script).is_err() {
        let output = rush(&["script"], "", &dir);
        assert!(stderr(&output).contains("rush: script: Permission denied"));
        assert_eq!(output.status.code(), Some(126));
    }

    let output = rush(&["."], "", &dir);
    assert_eq!(output.status.code(), Some(126));
}

#[test]
fn bad_invocations_print_the_usage() {
    for (args, message) in [
        (&["-z"][..], "rush: -z: invalid option"),
        (&["-c"][..], "rush: -c: option requires an argument"),
        (&["-o", "nope"][..], "rush: nope: invalid option name"),
    ] {
        let output = rush(args, "echo not run\n", tmp());

        assert!(
            stderr(&output).contains(message),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(stderr(&output).contains("usage: rush"), "{args:?}");
        assert_eq!(stdout(&output), "");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn turning_options_off_that_are_off_is_fine() {
    let output = rush(&["+eu", "+o", "vi", "-c", "echo run"], "", tmp());

    assert_eq!(stdout(&output), "run\n");
}

#[test]
fn a_script_with_commands_over_lines() {
    let dir = test_dir("a_script_with_commands_over_lines");
    fs::write(
        dir.join("script"),
        "if [ x ] || true\nthen\n  echo \"multi\nline\"\nfi\nfor a in 1 2\ndo echo $a\ndone\n",
    )
    .unwrap();

    let output = rush(&["script"], "", &dir);

    assert_eq!(stdout(&output), "multi\nline\n1\n2\n");
}

#[test]
fn an_incomplete_script_or_c_string_is_an_unexpected_end() {
    let dir = test_dir("an_incomplete_script_or_c_string");
    fs::write(dir.join("script"), "echo a\nif true\nthen\n").unwrap();

    let output = rush(&["script"], "", &dir);
    assert_eq!(stdout(&output), "a\n");
    assert!(stderr(&output).contains("rush: syntax error: unexpected end of file"));
    assert_eq!(output.status.code(), Some(2));

    let output = rush(&["-c", "if true; then echo x"], "", &dir);
    assert!(stderr(&output).contains("rush: syntax error: unexpected end of file"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn e_exits_on_a_failed_command() {
    let output = rush(&["-e", "-c", "echo a; false; echo b"], "", tmp());

    assert_eq!(stdout(&output), "a\n");
    assert_eq!(output.status.code(), Some(1));

    // Off again, by letter and by name.
    let output = rush(&["-e", "+e", "-c", "false; echo b"], "", tmp());
    assert_eq!(stdout(&output), "b\n");
    let output = rush(&["-o", "errexit", "-c", "false; echo b"], "", tmp());
    assert_eq!(stdout(&output), "");
    let output = rush(
        &["-eo", "errexit", "+o", "errexit", "-c", "false; echo b"],
        "",
        tmp(),
    );
    assert_eq!(stdout(&output), "b\n");
}

#[test]
fn x_traces_the_commands() {
    let output = rush(&["-x", "-c", "x='a b'; echo $x"], "", tmp());

    assert_eq!(stdout(&output), "a b\n");
    assert!(
        stderr(&output).contains("+ x='a b'\n+ echo a b\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn n_parses_without_running() {
    let output = rush(&["-n", "-c", "echo no"], "", tmp());
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(0));

    let output = rush(&["-n", "-c", "echo (("], "", tmp());
    assert_eq!(output.status.code(), Some(2));

    let output = rush(&["-n"], "echo no\n", tmp());
    assert_eq!(stdout(&output), "");
}

#[test]
fn u_makes_an_unset_parameter_an_error() {
    let output = rush(&["-u", "-c", "echo $nope; echo after"], "", tmp());

    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("rush: nope: parameter not set"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn v_echoes_the_input() {
    let output = rush(&["-v", "-c", "echo a"], "", tmp());
    assert!(
        stderr(&output).starts_with("echo a\n"),
        "{}",
        stderr(&output)
    );

    let output = rush(&["-v"], "echo one\necho two\n", tmp());
    let err = stderr(&output);
    assert!(
        err.contains("echo one\n") && err.contains("echo two\n"),
        "{err}"
    );
}

#[test]
#[allow(non_snake_case)]
fn f_C_and_a_apply_to_the_script() {
    let dir = test_dir("invocation_f_C_a");
    fs::write(dir.join("a.txt"), "").unwrap();
    fs::write(
        dir.join("script"),
        "echo *.txt\necho x > a.txt || echo refused\nV=1\nsh -c 'echo [$V]'\n",
    )
    .unwrap();

    let output = rush(&["-fCa", "script"], "", &dir);

    assert_eq!(stdout(&output), "*.txt\nrefused\n[1]\n");
}

#[test]
fn the_options_are_in_dollar_hyphen() {
    let output = rush(&["-eu", "-o", "noglob", "-c", "echo $-"], "", tmp());
    assert_eq!(stdout(&output), "efu\n");

    let output = rush(&["-c", "echo [$-]"], "", tmp());
    assert_eq!(stdout(&output), "[]\n");
}

#[test]
fn i_makes_the_shell_interactive() {
    // Not a terminal, still interactive: it shows in `$-` and the shell
    // prompts. No job control without a terminal.
    let output = rush(&["-i", "-c", "echo $-"], "", tmp());
    assert_eq!(stdout(&output), "i\n");

    let output = rush(&["-i"], "echo $-\n", tmp());
    assert!(stdout(&output).contains("$ "), "{}", stdout(&output));
    assert!(stdout(&output).contains("i\n"), "{}", stdout(&output));

    // Without it the shell is not interactive when its input is not a terminal.
    let output = rush(&[], "echo [$-]\n", tmp());
    assert_eq!(stdout(&output), "[]\n");
}

#[test]
fn m_without_a_terminal_warns_and_goes_on() {
    let output = rush(&["-m", "-c", "echo [$-]"], "", tmp());

    assert!(stderr(&output).contains("can't access tty; job control turned off"));
    assert_eq!(stdout(&output), "[]\n");
}

#[test]
fn h_b_and_the_long_only_options_are_accepted() {
    let output = rush(
        &[
            "-hb",
            "-o",
            "ignoreeof",
            "-o",
            "nolog",
            "-o",
            "vi",
            "-c",
            "echo $-",
        ],
        "",
        tmp(),
    );

    assert_eq!(stdout(&output), "bh\n");
}
