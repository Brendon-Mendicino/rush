//! `newgrp` is not a built-in: the utility of `PATH` runs, not a stub.

use crate::common::{run_shell, stderr};

#[test]
fn is_not_a_stub() {
    let output = run_shell("newgrp --no-such-option </dev/null\n");

    assert!(!stderr(&output).contains("not implemented yet"));
}

#[test]
fn is_not_a_builtin() {
    let output = run_shell("newgrp --help </dev/null 2>&1 | head -1\n");

    assert!(!stderr(&output).contains("rush: newgrp"));
}
