//! `return` - return from a function or dot script (special built-in).
//!
//! ```text
//! return [n]
//! ```
//!
//! Spec: §2.14 Special Built-In Utilities in
//! `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Status};

/// Return from a function or dot script.
///
/// Stop the function or the dot script that is running, with status N, or the
/// status of the last command without N (taken modulo 256). Outside a function
/// or a dot script a non-interactive shell exits, like dash.
///
/// Exit status:
///   N   the status of the function or script
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "return [n]")]
pub(super) struct Args {
    /// The exit status.
    n: Option<u32>,
}

pub fn r#return(bi: &mut Builtin) -> BuiltinResult {
    let args: Args = bi.parse()?;
    let code = match args.n {
        Some(n) => (n & 0xff) as i32,
        // `$?` of the command before the `return`.
        None => bi.shell.last_status,
    };

    Ok(Status::Return(code))
}
