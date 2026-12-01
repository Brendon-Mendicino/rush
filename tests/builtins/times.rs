//! The `times` built-in.

use crate::common::{run_shell, stdout};

#[test]
fn prints_two_lines_of_two_times() {
    let output = run_shell("times\n");
    let out = stdout(&output);
    let lines: Vec<&str> = out.lines().collect();

    assert_eq!(lines.len(), 2, "{out}");
    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        assert_eq!(fields.len(), 2, "{line}");
        for field in fields {
            // `%dm%fs`.
            let (minutes, seconds) = field.split_once('m').unwrap();
            minutes.parse::<u32>().unwrap();
            let seconds = seconds.strip_suffix('s').unwrap();
            assert_eq!(seconds.split_once('.').unwrap().1.len(), 6, "{field}");
            seconds.parse::<f64>().unwrap();
        }
    }
}

#[test]
fn counts_the_children_that_were_waited_for() {
    let output = run_shell("sh -c 'i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done'\ntimes\n");
    let out = stdout(&output);
    let children = out.lines().nth(1).unwrap();

    assert_ne!(children, "0m0.000000s 0m0.000000s", "{out}");
}

#[test]
fn is_a_special_built_in_that_ignores_arguments() {
    let output = run_shell("times x | wc -l\n");

    assert_eq!(stdout(&output).trim(), "2");
}
