//! The `set` built-in: the positional parameters, the listings and the
//! options, one test (at least) for what each of them does.

use crate::common::{run_shell, run_shell_in, stderr, stdout, test_dir};

#[test]
fn operands_replace_the_positional_parameters() {
    let output = run_shell(
        "set a 'b c' ''\nprintf '[%s]' \"$@\"; echo $#\n\
         set -- -x y\nprintf '[%s]' \"$@\"; echo $#\n\
         set --\necho $#\n",
    );

    assert_eq!(stdout(&output), "[a][b c][]3\n[-x][y]2\n0\n");
}

#[test]
fn without_arguments_lists_the_variables_for_reinput() {
    let output = run_shell(
        "X='a b'\nY=\"it's\"\n\
         L=$(set | grep -e '^X=' -e '^Y=')\n\
         echo \"$L\"\n\
         unset X Y\n\
         eval \"$L\"\n\
         printf '[%s]' \"$X\" \"$Y\"\n",
    );

    assert_eq!(stdout(&output), "X='a b'\nY='it'\\''s'\n[a b][it's]");
}

#[test]
fn o_lists_the_options() {
    let output = run_shell("set -o\nset +o\n");
    let out = stdout(&output);

    assert!(out.contains("errexit     off\n"), "{out}");
    assert!(out.contains("set +o errexit\n"), "{out}");
    assert!(out.contains("set +o monitor\n"), "not interactive: {out}");
}

#[test]
fn options_are_in_dollar_hyphen_and_the_listings() {
    let output = run_shell(
        "set -eu -o noglob\necho $-\nset +e +u\necho $-\nset -o | grep -e errexit -e noglob\n\
         set +o | grep -e errexit -e noglob\nset -e\nset +o | grep errexit\n",
    );

    assert_eq!(
        stdout(&output),
        "efu\nf\nerrexit     off\nnoglob      on\nset +o errexit\nset -o noglob\nset -o errexit\n"
    );
}

#[test]
fn the_listing_for_reinput_restores_the_options() {
    let output = run_shell("set -fu\nL=$(set +o)\nset +fu\neval \"$L\"\necho $-\n");

    assert_eq!(stdout(&output), "fu\n");
}

#[test]
fn a_lone_hyphen_turns_off_x_and_v() {
    let output = run_shell("set -xv\nset - a\necho $- $1\n");

    assert_eq!(stdout(&output), "a\n");
}

#[test]
fn errexit_exits_on_a_failed_command() {
    let output = run_shell("set -e\necho before\nfalse\necho after\n");

    assert_eq!(stdout(&output), "before\n");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn errexit_exits_with_the_status_of_the_command() {
    let output = run_shell("set -e\nsh -c 'exit 7'\necho after\n");

    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn errexit_ignores_the_exceptions_of_the_spec() {
    // Conditions, `!`, an and-or list but its last command, a command of a
    // pipeline but its last.
    let output = run_shell(
        "set -e\n\
         if false; then :; elif false; then :; fi\n\
         while false; do :; done\n\
         until true; do :; done\n\
         ! true\n\
         false && true\n\
         true || false\n\
         false | true\n\
         echo reached\n",
    );

    assert_eq!(stdout(&output), "reached\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn errexit_exits_on_the_last_command_of_a_list() {
    let output = run_shell("set -e\ntrue && false\necho after\n");
    assert_eq!(stdout(&output), "");

    let output = run_shell("set -e\ntrue | false\necho after\n");
    assert_eq!(stdout(&output), "");
}

#[test]
fn errexit_inside_compound_commands_and_functions() {
    // Like dash: ignored in a function (or compound command) that is called
    // where the option is ignored, and in force otherwise.
    let output = run_shell(
        "set -e\nf() { false; echo in-f; }\nf && echo and\nf || :\n\
         { false; echo group; } || :\n(false; echo sub) || echo subfail\n\
         f\necho not reached\n",
    );

    assert_eq!(stdout(&output), "in-f\nand\nin-f\ngroup\nsub\n");
}

#[test]
fn errexit_in_a_subshell_exits_the_subshell_only() {
    let output = run_shell("set -e\n(false; echo no)\necho after\n");

    assert_eq!(stdout(&output), "");
    // The subshell failed, so the shell exits too.
    assert_eq!(output.status.code(), Some(1));

    // The substitution's status is the assignment's, which fails.
    let output = run_shell("set -e\nx=$(false; echo no)\necho after\n");
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn allexport_exports_every_assignment() {
    let output = run_shell(
        "set -a\nA=1\nB=2 :\nfor C in 3; do :; done\necho ${D=4}\n\
         set +a\nE=5\nsh -c 'echo $A $B $C $D $E'\n",
    );

    assert_eq!(stdout(&output), "4\n1 2 3 4\n");
}

#[test]
fn allexport_keeps_a_readonly_variable_readonly() {
    let output = run_shell("set -a\nreadonly R=1\nsh -c 'echo $R'\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn noclobber_refuses_to_overwrite_a_file() {
    let dir = test_dir("set_noclobber");
    let output = run_shell_in(
        "echo old > f\nset -C\necho new > f || echo refused\ncat f\n\
         echo forced >| f\ncat f\necho more >> f\ncat f\n\
         echo made > g\ncat g\necho ok > /dev/null\necho done\n\
         set +C\necho again > f\ncat f\n",
        &dir,
    );

    assert_eq!(
        stdout(&output),
        "refused\nold\nforced\nforced\nmore\nmade\ndone\nagain\n"
    );
    assert!(stderr(&output).contains("rush: f: File exists"));
}

#[test]
fn noglob_keeps_the_patterns() {
    let dir = test_dir("set_noglob");
    std::fs::write(dir.join("a.txt"), "").unwrap();

    let output = run_shell_in("set -f\necho *.txt\nset +f\necho *.txt\n", &dir);

    assert_eq!(stdout(&output), "*.txt\na.txt\n");
}

#[test]
fn h_is_accepted() {
    let output = run_shell("set -h\necho $-\nset +h\necho $-\n");

    assert_eq!(stdout(&output), "h\n\n");
}

#[test]
fn noexec_reads_but_does_not_run() {
    let output = run_shell("echo before\nset -n\necho after\nset +n\necho never\n");

    // Commands are not run, `set +n` neither.
    assert_eq!(stdout(&output), "before\n");
}

#[test]
fn noexec_still_reports_syntax_errors() {
    let output = run_shell("set -n\nif\n");

    assert!(stderr(&output).contains("rush:"), "{}", stderr(&output));
    assert_eq!(stdout(&output), "");
}

#[test]
fn nounset_makes_an_unset_parameter_an_error() {
    let output = run_shell("set -u\necho start\necho $nope\necho after\n");

    assert_eq!(stdout(&output), "start\n");
    assert!(stderr(&output).contains("rush: nope: parameter not set"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn nounset_does_not_apply_to_what_is_tested_or_set() {
    let output = run_shell(
        "set -u\nempty=\necho [${a-d}] [${a:-d}] [${a+x}] [${a:+x}] [${empty}] [$@] [$*] [$#]\n\
         echo ${b=v} $b\n",
    );

    assert_eq!(stdout(&output), "[d] [d] [] [] [] [] [] [0]\nv v\n");
}

#[test]
fn nounset_covers_positional_parameters_length_and_bang() {
    for command in [
        "echo $1",
        "echo ${#nope}",
        "echo $!",
        "echo ${nope%x}",
        "echo \"$nope\"",
    ] {
        let output = run_shell(&format!("set -u\n{command}\necho after\n"));

        assert_eq!(stdout(&output), "", "{command}");
        assert!(stderr(&output).contains("parameter not set"), "{command}");
    }
}

#[test]
fn nounset_off_again() {
    let output = run_shell("set -u\nset +u\necho [$nope]\n");

    assert_eq!(stdout(&output), "[]\n");
}

#[test]
fn verbose_writes_the_input_lines_to_stderr() {
    let output = run_shell("echo a\nset -v\necho b\nset +v\necho c\n");
    let err = stderr(&output);
    let lines: Vec<&str> = err.lines().collect();

    assert!(lines.contains(&"echo b"), "{err}");
    assert!(lines.contains(&"set +v"), "{err}");
    assert!(
        !lines.contains(&"echo a") && !lines.contains(&"echo c"),
        "{err}"
    );
    assert_eq!(stdout(&output), "a\nb\nc\n");
}

#[test]
fn xtrace_writes_the_commands_before_running_them() {
    let output = run_shell(
        "set -x\nx='a b'\necho $x '' 'it'\\''s' plain\nX=1 Y=2 echo hi\nset +x\necho off\n",
    );
    let err = stderr(&output);

    assert!(err.contains("+ x='a b'\n"), "{err}");
    assert!(err.contains("+ echo a b '' 'it'\\''s' plain\n"), "{err}");
    assert!(err.contains("+ X=1 Y=2 echo hi\n"), "{err}");
    assert!(err.contains("+ set +x\n"), "{err}");
    assert!(!err.contains("+ echo off"), "{err}");
    assert_eq!(stdout(&output), "a b  it's plain\nhi\noff\n");
}

#[test]
fn xtrace_uses_the_expanded_ps4() {
    let output = run_shell("n=1\nPS4='[$n] '\nset -x\n:\nn=2\n: x\n");
    let err = stderr(&output);

    assert!(err.contains("[1] :\n"), "{err}");
    assert!(err.contains("[1] n=2\n"), "{err}");
    assert!(err.contains("[2] : x\n"), "{err}");
}

#[test]
fn xtrace_traces_functions_pipelines_and_substitutions() {
    let output = run_shell("f() { echo in; }\nset -x\nf | cat\nv=$(echo s)\n");
    let err = stderr(&output);

    assert!(err.contains("+ f\n"), "{err}");
    assert!(err.contains("+ echo in\n"), "{err}");
    assert!(err.contains("+ cat\n"), "{err}");
    assert!(err.contains("+ echo s\n"), "{err}");
    assert!(err.contains("+ v=s\n"), "{err}");
}

#[test]
fn xtrace_does_not_change_the_status() {
    let output = run_shell("set -x\nfalse\necho $?\nPS4='$(false)'\n:\necho $?\n");

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn monitor_needs_a_terminal() {
    let output = run_shell("set -m\necho status $?\necho [$-]\n");

    assert!(stderr(&output).contains("can't access tty; job control turned off"));
    assert_eq!(stdout(&output), "status 1\n[]\n");
}

#[test]
fn ignoreeof_nolog_and_vi_are_state() {
    let output = run_shell(
        "set -o ignoreeof -o nolog -o vi\nset -o | grep -c ' on'\nset +o vi\nset -o | grep -c ' on'\n",
    );

    // And `posix`, which the test helpers turn on (`--posix`).
    assert_eq!(stdout(&output), "4\n3\n");
}

#[test]
fn an_invalid_option_exits_a_script() {
    let output = run_shell("set -z\necho after\n");

    assert!(stderr(&output).contains("rush: set: -z: invalid option"));
    assert_eq!(stdout(&output), "");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn redirected_and_in_a_pipeline() {
    let dir = test_dir("set_redirected_and_in_a_pipeline");
    let output = run_shell_in(
        "set -o >out\ngrep -c errexit out\nset -- a | cat\necho $#\n",
        &dir,
    );

    // In a pipeline it runs in a child: the shell's parameters don't change.
    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn posix_is_an_option() {
    let output =
        run_shell("set -o | grep posix\nset +o posix\nset -o | grep posix\nset +o | grep posix\n");

    assert_eq!(
        stdout(&output),
        "posix       on\nposix       off\nset +o posix\n"
    );
}
