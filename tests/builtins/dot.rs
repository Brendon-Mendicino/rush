//! The `.` built-in.

use std::fs;

use crate::common::{run_shell_in, stderr, stdout, test_dir};

#[test]
fn runs_the_file_in_the_current_environment() {
    let dir = test_dir("dot_current_environment");
    fs::write(dir.join("s.sh"), "X=1\nf() { echo f; }\ncd /\nset -- a b\n").unwrap();

    let output = run_shell_in(". ./s.sh\necho $X $PWD $#\nf\n", &dir);

    assert_eq!(stdout(&output), "1 / 2\nf\n");
}

#[test]
fn the_status_is_the_one_of_the_last_command() {
    let dir = test_dir("dot_status");
    fs::write(dir.join("fail.sh"), "true\nfalse\n").unwrap();
    fs::write(dir.join("empty.sh"), "# nothing\n").unwrap();

    let output = run_shell_in(
        "false\n. ./fail.sh\necho $?\nfalse\n. ./empty.sh\necho $?\n",
        &dir,
    );

    assert_eq!(stdout(&output), "1\n0\n");
}

#[test]
fn the_file_can_span_lines_and_end_without_a_newline() {
    let dir = test_dir("dot_multiline");
    fs::write(
        dir.join("s.sh"),
        "if true; then\n  echo yes\nfi\nfor i in 1 2; do\n echo $i\ndone\necho last",
    )
    .unwrap();

    let output = run_shell_in(". ./s.sh\n", &dir);

    assert_eq!(stdout(&output), "yes\n1\n2\nlast\n");
}

#[test]
fn a_name_without_a_slash_is_searched_in_path() {
    let dir = test_dir("dot_path");
    fs::create_dir(dir.join("bin")).unwrap();
    // Not executable, and the working directory is not searched.
    fs::write(dir.join("bin/lib.sh"), "echo from-path\n").unwrap();
    fs::write(dir.join("here.sh"), "echo from-cwd\n").unwrap();

    let output = run_shell_in(
        &format!(
            "PATH={}/bin:$PATH\n. lib.sh\n. here.sh\necho after\n",
            dir.display()
        ),
        &dir,
    );

    assert_eq!(stdout(&output), "from-path\n");
    assert!(stderr(&output).contains("rush: .: here.sh: not found"));
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_name_with_a_slash_is_used_as_it_is() {
    let dir = test_dir("dot_slash");
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/s.sh"), "echo sub\n").unwrap();

    let output = run_shell_in(". sub/s.sh\n. ./sub/s.sh\n", &dir);

    assert_eq!(stdout(&output), "sub\nsub\n");
}

#[test]
fn a_missing_file_exits_a_non_interactive_shell() {
    let dir = test_dir("dot_missing");

    let output = run_shell_in(". ./nope.sh\necho after\n", &dir);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("rush: .: ./nope.sh: No such file or directory"));
}

#[test]
fn a_syntax_error_in_the_file_is_an_error() {
    let dir = test_dir("dot_syntax_error");
    fs::write(dir.join("bad.sh"), "echo one\nif\n").unwrap();

    let output = run_shell_in(". ./bad.sh\necho after\n", &dir);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_missing_operand_is_a_usage_error() {
    let dir = test_dir("dot_no_operand");

    let output = run_shell_in(".\necho after\n", &dir);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
}

#[test]
fn break_in_the_file_does_not_leave_the_loop_around_the_dot() {
    let dir = test_dir("dot_break");
    fs::write(dir.join("s.sh"), "break\necho in-file\n").unwrap();

    let output = run_shell_in("for i in 1 2; do . ./s.sh; echo \"i=$i\"; done\n", &dir);

    assert_eq!(stdout(&output), "in-file\ni=1\nin-file\ni=2\n");
}

#[test]
fn the_file_can_define_and_return_from_functions() {
    let dir = test_dir("dot_functions");
    fs::write(
        dir.join("lib.sh"),
        "f() { return 3; }\nf\necho \"in lib $?\"\nreturn 9\necho no\n",
    )
    .unwrap();

    let output = run_shell_in(
        "g() { . ./lib.sh; echo \"g $?\"; }\ng\necho \"top $?\"\n",
        &dir,
    );

    assert_eq!(stdout(&output), "in lib 3\ng 9\ntop 0\n");
}

#[test]
fn in_a_pipeline_it_runs_in_a_child() {
    let dir = test_dir("dot_pipeline");
    fs::write(dir.join("s.sh"), "X=1\necho out\n").unwrap();

    let output = run_shell_in(". ./s.sh | cat\necho \"${X-unset}\"\n", &dir);

    assert_eq!(stdout(&output), "out\nunset\n");
}
