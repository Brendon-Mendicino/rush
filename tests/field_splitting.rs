//! Field splitting (§2.6.5): the results of unquoted expansions are split into
//! fields by the characters of `IFS`. `printf '[%s]'` shows each field.

mod common;

use std::fs;

use common::{run_shell, run_shell_in, stdout, test_dir};

#[test]
fn default_ifs_splits_on_blanks_and_newlines() {
    let output = run_shell(
        "x=' a  b '\nprintf '[%s]' $x; echo\n\
         printf '[%s]' $(printf '\\n\\t c\\td\\n'); echo\n\
         printf '[%s]' p$x\"q\"; echo\n",
    );

    assert_eq!(stdout(&output), "[a][b]\n[c][d]\n[p][a][b][q]\n");
}

#[test]
fn literal_and_quoted_text_is_not_split() {
    let output = run_shell(
        "x='a b'\nprintf '[%s]' a\\ b \"c d\" \"$x\"; echo\n\
         IFS=,\nprintf '[%s]' x,y; echo\n",
    );

    assert_eq!(stdout(&output), "[a b][c d][a b]\n[x,y]\n");
}

#[test]
fn other_ifs_characters_delimit_empty_fields() {
    let output = run_shell(
        "IFS=,\n\
         x=a,,b; printf '[%s]' $x; echo\n\
         x=,b; printf '[%s]' $x; echo\n\
         x=a,; printf '[%s]' $x; echo\n\
         x=,; printf '[%s]' $x; echo\n\
         IFS=' ,'\n\
         x=' a , b ,c '; printf '[%s]' $x; echo\n\
         x='a , , b'; printf '[%s]' $x; echo\n",
    );

    assert_eq!(
        stdout(&output),
        "[a][][b]\n[][b]\n[a]\n[]\n[a][b][c]\n[a][][b]\n"
    );
}

#[test]
fn null_ifs_does_not_split() {
    let output = run_shell("IFS=\nx=' a b '\nprintf '[%s]' $x; echo\n");

    assert_eq!(stdout(&output), "[ a b ]\n");
}

#[test]
fn unset_ifs_splits_like_the_default() {
    let output = run_shell("unset IFS\nx=' a\tb '\nprintf '[%s]' $x; echo\n");

    assert_eq!(stdout(&output), "[a][b]\n");
}

#[test]
fn white_space_not_in_ifs_is_text() {
    let output = run_shell("IFS=' '\nx='a\tb c'\nprintf '[%s]' $x; echo\n");

    assert_eq!(stdout(&output), "[a\tb][c]\n");
}

#[test]
fn unquoted_at_and_star_are_split_further() {
    let output = run_shell(
        "IFS=:\nset -- 'a b' '' c:d\n\
         printf '[%s]' $@; echo\nprintf '[%s]' $*; echo\nprintf '[%s]' \"$*\"; echo\n",
    );

    // The empty parameter is dropped.
    assert_eq!(stdout(&output), "[a b][c][d]\n[a b][c][d]\n[a b::c:d]\n");
}

#[test]
fn operator_words_are_split_unless_quoted() {
    let output = run_shell(
        "unset u\nprintf '[%s]' ${u:-a b} ${u:-\"c d\"} \"${u:-e f}\"; echo\n\
         printf '[%s]' ${u=g h}; echo \"[$u]\"\n\
         x='i j'\nprintf '[%s]' ${x%j}x ${#x}; echo\n",
    );

    assert_eq!(
        stdout(&output),
        "[a][b][c d][e f]\n[g][h][g h]\n[i][x][3]\n"
    );
}

#[test]
fn assignments_are_not_split() {
    let output = run_shell("v='a b'\nw=$v\nprintf '[%s]' \"$w\"; echo\n");

    assert_eq!(stdout(&output), "[a b]\n");
}

#[test]
fn a_redirection_target_is_not_split() {
    // §2.7 has no field splitting, like dash (bash: ambiguous redirect).
    let dir = test_dir("a_redirection_target_is_not_split");
    let output = run_shell_in("x='r s'\necho hi >$x\ncat \"$x\"\n", &dir);

    assert_eq!(stdout(&output), "hi\n");
    assert!(fs::exists(dir.join("r s")).unwrap());
}

#[test]
fn for_words_are_split() {
    let output = run_shell("x='1 2'\nfor i in $x \"$x\"; do echo \"[$i]\"; done\n");

    assert_eq!(stdout(&output), "[1]\n[2]\n[1 2]\n");
}

#[test]
fn ifs_is_made_of_characters() {
    // Unicode, like the values: dash would split the bytes of `é`.
    let output = run_shell("IFS=é\nx=aébéc\nprintf '[%s]' $x; echo\n");

    assert_eq!(stdout(&output), "[a][b][c]\n");
}

#[test]
fn adjacent_expansions_are_split_apart() {
    // Like dash: the `,` starts the second expansion, so it ends an empty
    // field (bash gives `[a][b]`).
    let output = run_shell("IFS=' ,'\nx='a '\ny=,b\nprintf '[%s]' $x$y; echo\n");

    assert_eq!(stdout(&output), "[a][][b]\n");
}

#[test]
fn quoted_empty_text_keeps_its_field() {
    let output = run_shell(
        "x=' a'\nprintf '[%s]' \"\"$x; echo\n\
         x=' '\nprintf '[%s]' $x\"\"; echo\n\
         printf '<%s>' $x; echo\n",
    );

    assert_eq!(stdout(&output), "[][a]\n[]\n<>\n");
}
