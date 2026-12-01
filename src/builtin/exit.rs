//! `exit` - cause the shell to exit (special built-in).
//!
//! ```text
//! exit [n]
//! ```
//!
//! Spec: §2.14 Special Built-In Utilities in
//! `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Error, Status};

/// Exit the shell.
///
/// Exit the shell with status N (taken modulo 256), or with the status of the
/// last command ($?) without it; in an EXIT trap that is the status that made
/// the shell exit. The EXIT trap runs first. In a subshell, a command of a
/// pipeline or a command substitution, only that subshell exits.
///
/// Like dash, the arguments are not parsed as options: `exit --help` is an
/// illegal number.
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "exit [n]")]
pub(super) struct Args {
    /// The exit status.
    n: Option<String>,
}

pub fn exit(bi: &mut Builtin) -> BuiltinResult {
    // Not clap: the status is an unsigned decimal number and nothing else, so
    // `exit -1` and `exit --help` are errors of `exit` (status 2, which exits a
    // script), like in dash; extra operands are ignored, like in dash.
    let mut operands = &bi.args[1..];
    if operands.first() == Some(&"--") {
        operands = &operands[1..];
    }

    let code = match operands.first() {
        None => bi.shell.last_status,
        Some(n) => match n.parse::<u32>() {
            // `parse` takes a leading `+`, which is not a number here.
            Ok(value) if n.bytes().all(|b| b.is_ascii_digit()) => (value & 0xff) as i32,
            _ => return Err(Error::new(2, format!("Illegal number: {n}"))),
        },
    };

    // The executor unwinds to the top of the process, which runs the EXIT trap
    // and leaves.
    Ok(Status::Exit(code))
}
