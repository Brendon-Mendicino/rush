//! `unalias` - remove alias definitions (regular built-in).
//!
//! ```text
//! unalias alias-name...
//! unalias -a
//! ```
//!
//! Spec: `docs/utilities/unalias.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Error, Status, parse_options};

/// Remove alias definitions.
///
/// Remove each alias NAME; one that is not defined is reported, and the other
/// operands are still processed. With -a, remove all the aliases. Without
/// operands or -a it is a usage error (dash accepts it and does nothing).
///
/// Exit status:
///   0   success
///   >0  a NAME is not an alias, or a usage error (2)
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "unalias alias-name...\n       unalias -a"
)]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Remove all the aliases.
    #[arg(short = 'a')]
    all: bool,
    /// The aliases to remove.
    alias_name: Vec<String>,
}

const USAGE: &str = "unalias alias-name...\n       unalias -a";

pub fn unalias(bi: &mut Builtin) -> BuiltinResult {
    let (options, operands) = parse_options(&bi.args[1..], "a", USAGE)?;

    if !options.is_empty() {
        bi.shell.aliases.clear();
        return Ok(Status::SUCCESS);
    }
    if operands.is_empty() {
        return Err(Error::new(2, format!("usage: {USAGE}")));
    }

    let mut status = Status::SUCCESS;
    for name in operands {
        if bi.shell.aliases.remove(name).is_none() {
            bi.report(format!("{name}: not found"))?;
            status = Status::FAILURE;
        }
    }

    Ok(status)
}
