//! `hash` - remember or report utility locations (regular built-in).
//!
//! ```text
//! hash [utility...]
//! hash -r
//! ```
//!
//! The table is `Shell::hash_table`; the executor fills it when it runs a
//! program by its name (`lookup::resolve`). Spec: `docs/utilities/hash.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Status, find, lookup, parse_options};

/// Remember or report utility locations.
///
/// With a UTILITY, search it in PATH and remember where it is (a built-in or a
/// function is not searched, like in dash); one that is not found is reported
/// and gives a failure, the others are still processed. Without arguments,
/// write the remembered paths, one per line, sorted by name (dash writes only
/// the path; bash a table with hit counts). The table is also emptied when
/// PATH changes, and a remembered path that is not executable any more is
/// searched again.
///
/// -r forgets all the remembered locations.
///
/// Exit status:
///   0   success
///   >0  a UTILITY was not found, or a usage error (2)
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "hash [utility...]\n       hash -r"
)]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Forget all the remembered locations.
    #[arg(short = 'r')]
    forget: bool,
    /// The utilities to look up.
    utility: Vec<String>,
}

const USAGE: &str = "hash [utility...]\n       hash -r";

pub fn hash(bi: &mut Builtin) -> BuiltinResult {
    let (options, utilities) = parse_options(&bi.args[1..], "r", USAGE)?;

    if !options.is_empty() {
        bi.shell.hash_table().clear();
    }

    if utilities.is_empty() {
        if options.is_empty() {
            for path in bi.shell.hash_table().values() {
                writeln!(bi.stdout, "{}", path.display())?;
            }
        }
        return Ok(Status::SUCCESS);
    }

    let mut status = Status::SUCCESS;
    for utility in utilities {
        // Not searched in PATH: they are run without it.
        if find(utility).is_some() || bi.shell.functions.contains_key(utility) {
            continue;
        }
        // A fresh search: the remembered path may be stale.
        let found = if utility.contains('/') {
            None
        } else {
            bi.shell.hash_table().remove(utility);
            lookup::resolve(bi.shell, utility, false, true)
        };
        if found.is_none() {
            bi.report(format!("{utility}: not found"))?;
            status = Status::FAILURE;
        }
    }

    Ok(status)
}
