//! `type` - write a description of command type (regular built-in).
//!
//! ```text
//! type name...
//! ```
//!
//! The description is the one of `command -V` (`lookup::describe`). Spec:
//! `docs/utilities/type.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Status, lookup, parse_options};

/// Write a description of command type.
///
/// For each NAME, say how the shell would interpret it as a command name: an
/// alias, a reserved word (shell keyword), a special built-in, a function, a
/// built-in, or a program, with its path in PATH (`ls is /usr/bin/ls`, or
/// `ls is a tracked alias for /usr/bin/ls` when `hash` remembers it). The
/// descriptions go to stdout, like in dash.
///
/// Exit status:
///   0   all the NAMEs were found
///   127 some NAME was not found (reported as `NAME: not found`)
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "type name...")]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// The command names to describe.
    name: Vec<String>,
}

const USAGE: &str = "type name...";

pub fn r#type(bi: &mut Builtin) -> BuiltinResult {
    let (_, names) = parse_options(&bi.args[1..], "", USAGE)?;

    let mut status = Status::SUCCESS;
    for name in names {
        match lookup::find(bi.shell, name, false, true) {
            Some(found) => writeln!(bi.stdout, "{}", lookup::describe(name, &found))?,
            None => {
                bi.report(format!("{name}: not found"))?;
                status = Status::Exited(127);
            }
        }
    }

    Ok(status)
}
