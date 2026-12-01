//! The `hash` built-in and the table of remembered locations.

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use crate::common::{run_shell_in, stderr, stdout, test_dir};

/// An executable script `name` in `dir` that prints `output`.
fn script(dir: &Path, name: &str, output: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\necho {output}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn remembers_a_utility_and_lists_it() {
    let dir = test_dir("hash_lists");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!(
            "PATH={}:/usr/bin:/bin\nhash\nhash mytool\nhash\n",
            dir.display()
        ),
        &dir,
    );

    assert_eq!(stdout(&output), format!("{}/mytool\n", dir.display()));
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn running_a_program_remembers_it() {
    let dir = test_dir("hash_run");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!("PATH={}:/usr/bin:/bin\nmytool\nhash\n", dir.display()),
        &dir,
    );

    assert_eq!(stdout(&output), format!("one\n{}/mytool\n", dir.display()));
}

#[test]
fn a_utility_that_is_not_found_fails_and_the_others_are_remembered() {
    let dir = test_dir("hash_missing");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!(
            "PATH={}:/usr/bin:/bin\nhash nope mytool\ns=$?\nh=$(hash)\necho $s\necho \"$h\"\n",
            dir.display()
        ),
        &dir,
    );

    assert_eq!(stdout(&output), format!("1\n{}/mytool\n", dir.display()));
    assert!(stderr(&output).contains("rush: hash: nope: not found"));
}

#[test]
fn dash_r_forgets_everything() {
    let dir = test_dir("hash_forget");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!(
            "PATH={}:/usr/bin:/bin\nhash mytool\nhash -r\nhash\necho $?\n",
            dir.display()
        ),
        &dir,
    );

    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn the_remembered_path_is_used_even_when_path_would_find_another() {
    let first = test_dir("hash_used_a");
    let second = test_dir("hash_used_b");
    script(&first, "mytool", "first");
    script(&second, "mytool", "second");
    let output = run_shell_in(
        &format!(
            "PATH={}:{}\nhash mytool\nmytool\nPATH={}:{}\nmytool\n",
            first.display(),
            second.display(),
            second.display(),
            first.display()
        ),
        &first,
    );

    // The assignment of PATH forgets the location.
    assert_eq!(stdout(&output), "first\nsecond\n");
}

#[test]
fn assigning_path_clears_the_table() {
    let dir = test_dir("hash_path");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!(
            "PATH={}:/usr/bin:/bin\nhash mytool\nPATH=/usr/bin:/bin\nhash\n",
            dir.display()
        ),
        &dir,
    );

    assert_eq!(stdout(&output), "");
}

#[test]
fn a_remembered_path_that_disappeared_is_searched_again() {
    let first = test_dir("hash_stale_a");
    let second = test_dir("hash_stale_b");
    script(&first, "mytool", "first");
    script(&second, "mytool", "second");
    let output = run_shell_in(
        &format!(
            "PATH={}:{}\nhash mytool\n/bin/rm {}/mytool\nmytool\nhash\n",
            first.display(),
            second.display(),
            first.display()
        ),
        &first,
    );

    assert_eq!(
        stdout(&output),
        format!("second\n{}/mytool\n", second.display())
    );
}

#[test]
fn built_ins_are_not_listed() {
    let output = run_shell_in("hash cd\nhash\necho $?\n", &test_dir("hash_builtin"));

    assert_eq!(stdout(&output), "0\n");
}

#[test]
fn a_path_prefix_is_not_remembered() {
    let dir = test_dir("hash_prefix");
    script(&dir, "mytool", "one");
    let output = run_shell_in(
        &format!("PATH={}:/usr/bin:/bin mytool\nhash\n", dir.display()),
        &dir,
    );

    assert_eq!(stdout(&output), "one\n");
}

#[test]
fn an_invalid_option_is_a_usage_error() {
    let output = run_shell_in("hash -z\necho $?\n", &test_dir("hash_usage"));

    assert_eq!(stdout(&output), "2\n");
}
