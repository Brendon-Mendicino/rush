//! `pwd` - return working directory name (regular built-in).
//!
//! ```text
//! pwd [-L|-P]
//! ```
//!
//! Spec: `docs/utilities/pwd.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, ENDL, Error, Status, cd, parse_options};

/// Print the name of the working directory.
///
/// Print the absolute pathname of the working directory, without . or ..
/// components.
///
/// With -L (the default), print $PWD, as set by cd, when it is an absolute
/// pathname of the working directory without . or .. components; otherwise
/// behave as -P. With -P, print the pathname with every symbolic link
/// resolved. When both are given, the last one wins.
///
/// Exit status:
///   0   success
///   >0  an error occurred, nothing is written to standard output
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "pwd [-L|-P]")]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Print $PWD if it names the working directory (default).
    #[arg(short = 'L', overrides_with = "physical")]
    logical: bool,
    /// Print the pathname without symbolic links.
    #[arg(short = 'P', overrides_with = "logical")]
    physical: bool,
}

pub fn pwd(bi: &mut Builtin) -> BuiltinResult {
    const USAGE: &str = "pwd [-L|-P]";
    let (options, operands) = parse_options(&bi.args[1..], "LP", USAGE)?;
    if !operands.is_empty() {
        // dash ignores them.
        return Err(Error::new(2, format!("too many arguments\nusage: {USAGE}")));
    }
    // The last one wins.
    let physical = options.last().is_some_and(|(letter, _)| *letter == 'P');

    let cwd = if physical {
        cd::current_dir()?
    } else {
        cd::logical_cwd(&bi.shell.env)?
    };

    write!(bi.stdout, "{cwd}{ENDL}")?;

    Ok(Status::SUCCESS)
}
