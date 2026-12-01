//! The `ulimit` built-in. Limits are lowered only inside subshells, so that the
//! shell under test keeps the ones it got.

use crate::common::{run_shell, stderr, stdout};

#[test]
fn prints_the_file_size_limit() {
    let output = run_shell("(ulimit -f 100; ulimit; ulimit -f)\n");

    assert_eq!(stdout(&output), "100\n100\n");
}

#[test]
fn unlimited() {
    let output = run_shell("ulimit -f unlimited\nulimit -f\n");

    assert_eq!(stdout(&output), "unlimited\n");
}

#[test]
fn the_limit_is_in_blocks_of_512_bytes() {
    // 2 blocks: a file of 2000 bytes is cut at 1024 (SIGXFSZ is ignored to see it).
    let output = run_shell(
        "(trap '' XFSZ; ulimit -f 2; head -c 2000 /dev/zero > /tmp/rush-ulimit.$$ 2>/dev/null; wc -c < /tmp/rush-ulimit.$$; rm /tmp/rush-ulimit.$$)\n",
    );

    assert_eq!(stdout(&output).trim(), "1024");
}

#[test]
fn soft_and_hard_limits() {
    let output = run_shell(
        "(ulimit -f 100; ulimit -Sf 50; ulimit -Sf; ulimit -Hf; ulimit -f; ulimit -Hf 80; ulimit -Hf; ulimit -Sf)\n",
    );

    assert_eq!(stdout(&output), "50\n100\n50\n80\n50\n");
}

#[test]
fn raising_the_hard_limit_is_an_error() {
    let output = run_shell("(ulimit -f 10; ulimit -f 20; echo $?)\n");

    assert_eq!(stdout(&output), "1\n");
    assert!(stderr(&output).contains("rush: ulimit: error setting limit"));
}

#[test]
fn other_resources() {
    let output =
        run_shell("(ulimit -n 64; ulimit -n; ulimit -c 0; ulimit -c; ulimit -t 100; ulimit -t)\n");

    assert_eq!(stdout(&output), "64\n0\n100\n");
}

#[test]
fn lists_every_limit() {
    let output = run_shell("(ulimit -f 7; ulimit -a)\n");
    let out = stdout(&output);

    assert!(out.contains("time(seconds)        "), "{out}");
    assert!(out.contains("file(blocks)         7\n"), "{out}");
    assert!(out.contains("nofiles              "), "{out}");
    assert_eq!(out.lines().count(), 12, "{out}");
}

#[test]
fn bad_numbers_and_options() {
    let output = run_shell("ulimit -f abc\necho $?\nulimit -f -1\necho $?\nulimit -z\necho $?\n");

    assert_eq!(stdout(&output), "2\n2\n2\n");
    assert!(stderr(&output).contains("rush: ulimit: bad number"));
    assert!(stderr(&output).contains("rush: ulimit: -z: invalid option"));
}
