//! Tilde expansion (§2.6.1): `~` and `~login` at the start of a word, and in
//! assignment values after each `:`.

mod common;

use common::{run_shell, stdout, test_dir};

fn out(script: &str) -> String {
    stdout(&run_shell(script))
}

#[test]
fn a_bare_tilde_is_home() {
    assert_eq!(out("HOME=/h\necho ~ ~/a ~/\n"), "/h /h/a /h/\n");
}

#[test]
fn a_login_is_its_home_directory() {
    // root's home is whatever /etc/passwd says; compare with the system.
    let expected = out("echo ~root ~root/x\n");
    assert!(expected.starts_with('/'), "{expected}");
    assert!(expected.trim_end().ends_with("/x"), "{expected}");
}

#[test]
fn an_unknown_login_stays() {
    assert_eq!(
        out("HOME=/h\necho ~nosuchuser_xyz ~nosuchuser_xyz/x\n"),
        "~nosuchuser_xyz ~nosuchuser_xyz/x\n"
    );
}

#[test]
fn an_unset_home_leaves_the_tilde() {
    assert_eq!(out("unset HOME\necho ~ ~/a\n"), "~ ~/a\n");
}

#[test]
fn an_empty_home_leaves_nothing() {
    assert_eq!(out("HOME=\necho a ~ b ~/c\n"), "a b /c\n");
}

#[test]
fn only_at_the_start_of_the_word_and_unquoted() {
    assert_eq!(
        out("HOME=/h\nx=1\necho a~ '~' \"~\" \\~ ~\"\" ~$x ~+ ~- ~/\"a\"\n"),
        "a~ ~ ~ ~ ~ ~1 ~+ ~- /h/a\n"
    );
}

#[test]
fn the_result_is_not_split_nor_globbed() {
    assert_eq!(out("HOME='/a  b'\nset -- ~ ~/c\necho $#\n"), "2\n");
    assert_eq!(out("HOME='/a*'\necho ~\n"), "/a*\n");
}

#[test]
fn in_assignments_after_each_colon() {
    assert_eq!(
        out("HOME=/h\nx=~/a:~/b:~:c~:~nosuchuser_xyz\necho $x\ny=~root:~/z\necho ${y#*:}\n"),
        "/h/a:/h/b:/h:c~:~nosuchuser_xyz\n/h/z\n"
    );
}

#[test]
fn not_after_a_colon_in_an_argument() {
    assert_eq!(out("HOME=/h\necho a=~/b x:~ ~:x\n"), "a=~/b x:~ ~:x\n");
}

#[test]
fn export_and_readonly_arguments_are_assignments() {
    assert_eq!(
        out("HOME=/h\nexport y=~/q:~\nreadonly z=~\necho $y $z\n"),
        "/h/q:/h /h\n"
    );
}

#[test]
fn prefixes_are_assignments() {
    assert_eq!(out("HOME=/h\nx=~/a:~ sh -c 'echo $x'\n"), "/h/a:/h\n");
}

#[test]
fn in_parameter_words_not_in_double_quotes() {
    assert_eq!(
        out("HOME=/h\necho ${u:-~} ${u:-~/a} \"${u:-~}\" ${u:-a:~}\n"),
        "/h /h/a ~ a:~\n"
    );
}

#[test]
fn in_patterns() {
    assert_eq!(
        out("HOME=/h\necho ${HOME#~}\ncase /h/a in ~/*) echo yes;; esac\n"),
        "\nyes\n"
    );
    assert_eq!(out("HOME='/a*'\nx=/a*\necho ${x#~}\n"), "\n");
}

#[test]
fn in_for_and_case_words() {
    assert_eq!(
        out("HOME=/h\nfor i in ~ ~/a; do echo $i; done\ncase /h in ~) echo ok;; esac\n"),
        "/h\n/h/a\nok\n"
    );
}

#[test]
fn in_redirection_targets() {
    let dir = test_dir("tilde_redirect");
    let script = format!("HOME={}\necho hi > ~/f\ncat < ~/f\n", dir.display());
    assert_eq!(out(&script), "hi\n");
    assert!(dir.join("f").exists());
}
