//! Pathname expansion (§2.6.6) and the pattern rules of §2.13.

mod common;

use std::fs;

use common::{run_shell_in, stdout, test_dir};

/// A directory with the files `a ab b .h x-y d/f.txt d/g.rs d/.hid e/f.txt`
/// (the names with a `d` or `e` prefix are directories' contents).
fn tree(name: &str) -> std::path::PathBuf {
    let dir = test_dir(name);
    for file in [
        "a", "ab", "b", ".h", "x-y", "B", "d/f.txt", "d/g.rs", "d/.hid", "e/f.txt",
    ] {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    dir
}

fn out(name: &str, script: &str) -> String {
    stdout(&run_shell_in(script, &tree(name)))
}

#[test]
fn star_matches_sorted_and_skips_hidden() {
    assert_eq!(out("glob_star", "echo *\n"), "B a ab b d e x-y\n");
    assert_eq!(out("glob_star_b", "echo a*\n"), "a ab\n");
}

#[test]
fn question_mark_and_brackets() {
    assert_eq!(out("glob_q", "echo ?\n"), "B a b d e\n");
    assert_eq!(out("glob_br", "echo [ab]*\n"), "a ab b\n");
    assert_eq!(out("glob_neg", "echo [!a]\n"), "B b d e\n");
    assert_eq!(out("glob_neg2", "echo [^a]\n"), "B b d e\n");
    assert_eq!(out("glob_rng", "echo [a-b]\n"), "a b\n");
    assert_eq!(out("glob_cls", "echo [[:upper:]]\n"), "B\n");
    assert_eq!(out("glob_coll", "echo [[.a.]-[.b.]]\n"), "a b\n");
    assert_eq!(out("glob_equiv", "echo [[=a=]]\n"), "a\n");
}

#[test]
fn hidden_files_need_a_literal_dot() {
    assert_eq!(out("glob_hid", "echo .h*\n"), ".h\n");
    assert_eq!(out("glob_hid2", "echo [.]h\n"), "[.]h\n");
    assert_eq!(out("glob_hid3", "echo d/*\n"), "d/f.txt d/g.rs\n");
    assert_eq!(out("glob_hid4", "echo d/.*\n"), "d/. d/.. d/.hid\n");
    // Like dash, `.*` gives `.` and `..`.
    assert_eq!(out("glob_hid5", "echo .*\n"), ". .. .h\n");
}

#[test]
fn directories_and_components() {
    assert_eq!(out("glob_dirs", "echo */\n"), "d/ e/\n");
    assert_eq!(out("glob_dir_files", "echo d/*.rs\n"), "d/g.rs\n");
    assert_eq!(out("glob_both", "echo */f.txt\n"), "d/f.txt e/f.txt\n");
    assert_eq!(out("glob_dotslash", "echo ./a*\n"), "./a ./ab\n");
    assert_eq!(out("glob_nonslash", "echo d*f.txt\n"), "d*f.txt\n");
    assert_eq!(
        out("glob_abs", "echo /*/nonexistent_xyz\n"),
        "/*/nonexistent_xyz\n"
    );
}

#[test]
fn no_match_stays_literal() {
    assert_eq!(
        out("glob_nomatch", "echo *.zzz [x]y a\\*\n"),
        "*.zzz [x]y a*\n"
    );
    assert_eq!(out("glob_nomatch2", "echo '*'.zzz\n"), "*.zzz\n");
}

#[test]
fn quoted_characters_are_not_special() {
    assert_eq!(
        out("glob_q1", "echo \"*\" '*' \\* a\"*\" \"?\"\n"),
        "* * * a* ?\n"
    );
    assert_eq!(out("glob_q2", "echo \\a* \"a\"* a\\b\n"), "a ab a ab ab\n");
    assert_eq!(out("glob_q3", "echo [\"a\"b]\n"), "a b\n");
    assert_eq!(out("glob_q4", "echo \"d\"/*.rs\n"), "d/g.rs\n");
    // A quoted slash is a separator all the same.
    assert_eq!(out("glob_q5", "echo d\"/\"*.rs\n"), "d/g.rs\n");
}

#[test]
fn expansions_are_patterns_unless_quoted() {
    assert_eq!(out("glob_var", "x='a*'\necho $x \"$x\"\n"), "a ab a*\n");
    assert_eq!(out("glob_cmdsub", "echo $(echo 'b*')\n"), "b\n");
    assert_eq!(out("glob_default", "echo ${u:-a?}\n"), "ab\n");
    assert_eq!(out("glob_split", "x='a* b*'\necho $x\n"), "a ab b\n");
    assert_eq!(out("glob_var_q", "x='*'\necho \"$x\" a$x\n"), "* a ab\n");
}

#[test]
fn not_in_assignments_nor_case_nor_redirections() {
    assert_eq!(out("glob_assign", "x=*\necho \"$x\"\n"), "*\n");
    assert_eq!(
        out(
            "glob_case",
            "case a in *) echo yes;; esac\nx='*'\ncase ab in $x) echo p;; esac\n"
        ),
        "yes\np\n"
    );
    let dir = tree("glob_redir");
    run_shell_in("echo hi > a*\n", &dir);
    assert_eq!(fs::read_to_string(dir.join("a*")).unwrap(), "hi\n");
    assert_eq!(fs::read_to_string(dir.join("a")).unwrap(), "");
}

#[test]
fn in_for_words_and_command_names() {
    assert_eq!(
        out("glob_for", "for f in a*; do echo \"[$f]\"; done\n"),
        "[a]\n[ab]\n"
    );
    assert_eq!(
        out("glob_for2", "for f in *; do echo $f; done\n"),
        "B\na\nab\nb\nd\ne\nx-y\n"
    );
    assert_eq!(out("glob_name", "set -- a* b*\necho $#\n"), "3\n");
}

#[test]
fn the_noglob_option_is_off_by_default() {
    assert_eq!(out("glob_set", "echo $-\n").contains('f'), false);
}
