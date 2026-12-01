//! The `getopts` built-in.

use crate::common::{run_shell, stderr, stdout};

/// Run `getopts` over `args` in a loop, printing what each call found.
fn parse(optstring: &str, args: &str) -> String {
    let program = format!(
        "while getopts '{optstring}' n {args}; do echo \"$n ${{OPTARG-unset}} $OPTIND\"; done\n\
         echo \"end $n ${{OPTARG-unset}} $OPTIND\"\n"
    );
    stdout(&run_shell(&program))
}

#[test]
fn parses_options_and_their_arguments() {
    assert_eq!(
        parse("ab:c", "-a -bfoo -c x y"),
        "a unset 2\nb foo 3\nc unset 4\nend ? unset 4\n"
    );
}

#[test]
fn the_argument_can_be_the_next_word() {
    assert_eq!(parse("b:", "-b foo bar"), "b foo 3\nend ? unset 3\n");
}

#[test]
fn grouped_options_keep_their_place() {
    assert_eq!(parse("ab:c", "-abc"), "a unset 1\nb c 2\nend ? unset 2\n");
    assert_eq!(
        parse("abc", "-ca -b"),
        "c unset 1\na unset 2\nb unset 3\nend ? unset 3\n"
    );
}

#[test]
fn double_dash_ends_the_options() {
    assert_eq!(parse("a", "-a -- -a"), "a unset 2\nend ? unset 3\n");
}

#[test]
fn an_operand_or_a_lone_dash_ends_the_options() {
    assert_eq!(parse("a", "x -a"), "end ? unset 1\n");
    assert_eq!(parse("a", "- -a"), "end ? unset 1\n");
}

#[test]
fn the_status_is_failure_at_the_end() {
    let output = run_shell("getopts a n -a; echo $?; getopts a n -a; echo $?\n");

    assert_eq!(stdout(&output), "0\n1\n");
}

#[test]
fn an_unknown_option_is_reported() {
    let output = run_shell("getopts a n -z; echo \"$? $n ${OPTARG-unset} $OPTIND\"\n");

    assert_eq!(stdout(&output), "0 ? unset 2\n");
    assert!(stderr(&output).contains("getopts: Illegal option -z"));
}

#[test]
fn a_missing_argument_is_reported() {
    let output = run_shell("getopts b: n -b; echo \"$? $n ${OPTARG-unset} $OPTIND\"\n");

    assert_eq!(stdout(&output), "0 ? unset 2\n");
    assert!(stderr(&output).contains("getopts: No arg for -b option"));
}

#[test]
fn a_leading_colon_is_silent() {
    let output = run_shell(
        "getopts :b: n -z; echo \"$n $OPTARG\"\nOPTIND=1; getopts :b: n -b; echo \"$n $OPTARG $OPTIND\"\n",
    );

    assert_eq!(stdout(&output), "? z\n: b 2\n");
    assert!(!stderr(&output).contains("Illegal option"));
    assert!(!stderr(&output).contains("No arg"));
}

#[test]
fn reads_the_positional_parameters_without_arguments() {
    let output = run_shell("set -- -a -b x\nwhile getopts ab: n; do echo $n $OPTARG; done\n");

    assert_eq!(stdout(&output), "a\nb x\n");
}

#[test]
fn optarg_is_unset_without_an_argument() {
    let output = run_shell("OPTARG=old; getopts a n -a; echo ${OPTARG-unset}\n");

    assert_eq!(stdout(&output), "unset\n");
}

#[test]
fn setting_optind_to_one_starts_over() {
    let output = run_shell(
        "getopts ab n -ab; echo $n\nOPTIND=1\ngetopts ab n -ab; echo $n $OPTIND\ngetopts ab n -ab; echo $n\n",
    );

    assert_eq!(stdout(&output), "a\na 1\nb\n");
}

#[test]
fn optind_is_not_exported() {
    let output = run_shell("getopts a n -a; printenv OPTIND OPTARG; echo $?\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn usage_and_name_errors_have_status_2() {
    let output = run_shell("getopts a; echo $?\ngetopts a 1x -a; echo $?\n");

    assert_eq!(stdout(&output), "2\n2\n");
    assert!(stderr(&output).contains("Usage: getopts optstring var [arg...]"));
}

#[test]
fn a_readonly_name_is_an_error() {
    let output = run_shell("readonly n=1\ngetopts a n -a; echo $? $n\n");

    assert_eq!(stdout(&output), "1 1\n");
    assert!(stderr(&output).contains("n: readonly variable"));
}
