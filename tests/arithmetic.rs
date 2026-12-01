//! Arithmetic expansion (§2.6.4): `$((expression))`.

mod common;

use common::{run_shell, stderr, stdout};

fn out(script: &str) -> String {
    stdout(&run_shell(script))
}

#[test]
fn evaluates_the_operators() {
    assert_eq!(
        out("echo $((1+2*3)) $(( (1+2)*3 )) $((7/2)) $((-7%3)) $((1<<4)) $((-8>>1))\n"),
        "7 9 3 -1 16 -4\n"
    );
    assert_eq!(
        out("echo $((3>2)) $((3<=2)) $((2==2)) $((2!=2)) $((6&3)) $((6^3)) $((6|3))\n"),
        "1 0 1 0 2 5 7\n"
    );
    assert_eq!(
        out("echo $((!0)) $((!5)) $((~5)) $((-(-3))) $((+4)) $((- -1))\n"),
        "1 0 -6 3 4 1\n"
    );
    assert_eq!(
        out("echo $((1&&0)) $((1&&2)) $((0||0)) $((0||3)) $((1?2:3)) $((0?2:3))\n"),
        "0 1 0 1 2 3\n"
    );
}

#[test]
fn constants_are_decimal_octal_or_hex() {
    assert_eq!(
        out("echo $((010)) $((0x1f)) $((0X10)) $((0))\n"),
        "8 31 16 0\n"
    );
    assert!(stderr(&run_shell("echo $((08))\n")).contains("Illegal number"));
}

#[test]
fn variables_and_parameters() {
    assert_eq!(
        out(
            "x=5 y=' 0x10 ' e=\nset -- 7\necho $((x*2)) $((y)) $((e+1)) $((unset_var)) $(($x+$1))\n"
        ),
        "10 16 1 0 12\n"
    );
}

#[test]
fn a_variable_holds_a_number_not_an_expression() {
    let output = run_shell("x=1+2\necho $((x))\necho notreached\n");
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("Illegal number"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn assignments_change_the_shell() {
    assert_eq!(
        out("echo $((x=3)) $x $((x+=2)) $((x*=2)) $((x-=1)) $((x/=3)) $((x%=2)) $x\n"),
        "3 3 5 10 9 3 1 1\n"
    );
    assert_eq!(
        out("echo $((x=2)) $((x<<=3)) $((x>>=1)) $((x|=1)) $((x&=6)) $((x^=7)) $((a=b=4)) $a $b\n"),
        "2 16 8 9 0 7 4 4 4\n"
    );
}

#[test]
fn an_assignment_to_a_readonly_variable_is_an_error() {
    let output = run_shell("readonly r=1\necho $((r=2))\necho notreached\n");
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("readonly"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn short_circuit_has_no_effects() {
    assert_eq!(
        out("echo $((1||1/0)) $((0&&1/0)) $((1?2:1/0)) $((0&&(x=5))) ${x-unset}\n"),
        "1 0 2 0 unset\n"
    );
}

#[test]
fn division_by_zero_exits_a_script() {
    let output = run_shell("echo a\necho $((1/0))\necho notreached\n");
    assert_eq!(stdout(&output), "a\n");
    assert!(stderr(&output).contains("division by zero"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn syntax_errors_are_expansion_errors() {
    for expr in ["1 +", "", "1 2", "x++", "1 = 2", "1.5", "1, 2"] {
        let output = run_shell(&format!("echo $(({expr}))\necho notreached\n"));
        assert_eq!(stdout(&output), "", "{expr}");
        assert!(stderr(&output).contains("arithmetic expression"), "{expr}");
    }
}

#[test]
fn wraps_around() {
    assert_eq!(
        out("echo $((9223372036854775807+1)) $((1<<64)) $((-9223372036854775807-1))\n"),
        "-9223372036854775808 1 -9223372036854775808\n"
    );
}

#[test]
fn expansions_inside_are_done_first() {
    assert_eq!(
        out("x=2\necho $(( $(echo 3) + ${x} )) $(( ${u:-4} * 2 )) $(( `echo 1` + $((2+3)) ))\n"),
        "5 8 6\n"
    );
}

#[test]
fn in_double_quotes_and_parameter_words() {
    assert_eq!(
        out("echo \"a$((1+1))b\" ${u:-$((2+2))} \"${u:-$((3+3))}\" x$((1))y\n"),
        "a2b 4 6 x1y\n"
    );
}

#[test]
fn the_result_is_split_when_unquoted() {
    assert_eq!(out("IFS=1\nset -- $((212))\necho $# $1 $2\n"), "2 2 2\n");
    assert_eq!(out("IFS=1\nset -- \"$((212))\"\necho \"$#\"\n"), "1\n");
}

#[test]
fn in_assignments_redirections_and_loops() {
    assert_eq!(out("x=$((2*3))\necho $x\n"), "6\n");
    assert_eq!(
        out("i=0\nwhile [ $((i<3)) = 1 ]; do echo $i; i=$((i+1)); done\n"),
        "0\n1\n2\n"
    );
    assert_eq!(
        out("for i in $((1+1)) $((2*2)); do echo $i; done\n"),
        "2\n4\n"
    );
    assert_eq!(out("case $((1+1)) in 2) echo two;; esac\n"), "two\n");
    assert_eq!(
        out("echo hi > $((1+1)).tmp_arith_test; cat 2.tmp_arith_test; rm 2.tmp_arith_test\n"),
        "hi\n"
    );
}

#[test]
fn in_here_documents() {
    assert_eq!(
        out("x=4\ncat <<EOF\nv=$((x+1)) $(( x * 2 ))\nEOF\n"),
        "v=5 8\n"
    );
    assert_eq!(out("cat <<'EOF'\n$((1+1))\nEOF\n"), "$((1+1))\n");
}

#[test]
fn a_subshell_in_a_command_substitution_is_not_arithmetic() {
    assert_eq!(out("echo $( (echo hi) )\n"), "hi\n");
    assert_eq!(out("echo $((echo a) | cat)\n"), "a\n");
    assert_eq!(out("echo $( (echo a); echo b )\n"), "a b\n");
}

#[test]
fn nested_parentheses() {
    assert_eq!(out("echo $(( ((1+2)) * (3) ))\n"), "9\n");
    assert_eq!(out("echo $(( (1 + (2 * 3)) ))\n"), "7\n");
}

#[test]
fn an_arithmetic_without_its_end_is_a_syntax_error() {
    let output = run_shell("echo $((1+2)\necho notreached\n");
    assert_eq!(stdout(&output), "");
    assert_ne!(output.status.code(), Some(0));
}

#[test]
fn an_expansion_spans_lines() {
    assert_eq!(out("echo $((1 +\n2))#x \"$((3\n+ 4))\"\n"), "3#x 7\n");
}

#[test]
fn an_unfinished_expansion_is_incomplete() {
    let output = run_shell("echo $((1 +\n");

    assert!(stderr(&output).contains("unexpected end of file"));
    assert_eq!(output.status.code(), Some(2));
}
