//! The `return` built-in. The function behaviour around it is tested in
//! `tests/functions.rs`.

use crate::common::{run_shell, run_shell_in, stdout, test_dir};

#[test]
fn returns_the_given_status_from_a_function() {
    let output = run_shell("f() { return 7; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "7\n");
}

#[test]
fn without_a_number_it_returns_the_last_status() {
    let output = run_shell("f() { false; return; }\nf\necho $?\n");

    assert_eq!(stdout(&output), "1\n");
}

#[test]
fn stops_a_dot_script() {
    let dir = test_dir("return_dot");
    let output = run_shell_in(
        "echo 'echo one; return 5; echo two' > s.sh\n. ./s.sh\necho \"st=$?\"\n",
        &dir,
    );

    assert_eq!(stdout(&output), "one\nst=5\n");
}

#[test]
fn outside_a_function_a_script_exits_with_the_status() {
    let output = run_shell("return 4\necho after\n");

    assert_eq!(output.status.code(), Some(4));
    assert_eq!(stdout(&output), "");

    let output = run_shell("false\nreturn\necho after\n");

    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn an_invalid_number_is_a_usage_error_that_exits_a_script() {
    for number in ["abc", "-1", "1.5"] {
        let output = run_shell(&format!("return {number}\necho after\n"));

        assert_eq!(output.status.code(), Some(2), "{number}");
        assert_eq!(stdout(&output), "", "{number}");
    }
}

#[test]
fn the_status_wraps_at_256() {
    let output = run_shell("f() { return 256; }\nf\necho $?\ng() { return 257; }\ng\necho $?\n");

    assert_eq!(stdout(&output), "0\n1\n");
}
