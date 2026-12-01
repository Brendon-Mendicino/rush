//! The `umask` built-in.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn prints_four_octal_digits() {
    let output = run_shell("umask 022\numask\numask 0\numask\numask 7\numask\n");

    assert_eq!(stdout(&output), "0022\n0000\n0007\n");
}

#[test]
fn symbolic_output() {
    let output = run_shell("umask 022\numask -S\numask 0777\numask -S\numask 0\numask -S\n");

    assert_eq!(
        stdout(&output),
        "u=rwx,g=rx,o=rx\nu=,g=,o=\nu=rwx,g=rwx,o=rwx\n"
    );
}

#[test]
fn the_octal_mask_is_applied_to_new_files() {
    let output = run_shell(
        "umask 077\n: > /tmp/rush-umask-test.$$\nls -l /tmp/rush-umask-test.$$ | cut -c1-10\nrm /tmp/rush-umask-test.$$\n",
    );

    assert_eq!(stdout(&output), "-rw-------\n");
}

#[test]
fn symbolic_masks() {
    let output = run_shell(
        "umask 022\numask u=rw,g=,o=r\numask\numask -S\numask a+x\numask\numask g=u\numask -S\numask go-w\numask\n",
    );

    assert_eq!(
        stdout(&output),
        "0173\nu=rw,g=,o=r\n0062\nu=rwx,g=rwx,o=rx\n0022\n"
    );
}

#[test]
fn symbolic_clauses_without_a_class_are_for_all() {
    let output = run_shell("umask 0777\numask +r\numask\numask =\numask\n");

    assert_eq!(stdout(&output), "0333\n0777\n");
}

#[test]
fn invalid_masks_leave_the_mask_unchanged() {
    let output = run_shell(
        "umask 022\nfor m in 9 08 1000 u=q z+x ,x; do umask $m 2>/dev/null || echo bad; done\numask\n",
    );

    assert_eq!(stdout(&output), "bad\n".repeat(6) + "0022\n");
}

#[test]
fn an_invalid_mask_is_reported() {
    let output = run_shell("umask 9\necho $?\numask u=q\necho $?\n");

    assert_eq!(stdout(&output), "2\n2\n");
    assert!(stderr(&output).contains("rush: umask: Illegal number: 9"));
    assert!(stderr(&output).contains("rush: umask: Illegal mode: u=q"));
}

#[test]
fn an_invalid_option_is_a_usage_error() {
    let output = run_shell("umask -x\necho $?\n");

    assert_eq!(stdout(&output), "2\n");
    assert!(stderr(&output).contains("rush: umask: -x: invalid option"));
}

#[test]
fn a_subshell_or_pipeline_does_not_change_the_mask() {
    let output = run_shell("umask 022\n(umask 077; umask)\numask 077 | cat\numask\n");

    assert_eq!(stdout(&output), "0077\n0022\n");
}

#[test]
fn double_dash_ends_the_options() {
    let output = run_shell("umask -- 027\numask\numask -- -S\necho $?\n");

    assert_eq!(stdout(&output), "0027\n2\n");
}
