//! `alias` - define or display aliases (regular built-in).
//!
//! ```text
//! alias [alias-name[=string]...]
//! ```
//!
//! The aliases are substituted by the parser (§2.3.1, `crate::alias`). Spec:
//! `docs/utilities/alias.html`.

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Status, parse_options},
    shell,
};

/// Define or display aliases.
///
/// Without operands, write the definition of every alias, sorted by name, as
/// `name='value'` quoted so that the shell can read it back. For an operand
/// NAME, write the definition of that alias. For NAME=VALUE, define the alias:
/// when NAME is the first word of a command (or follows an alias whose value
/// ends in a blank) the parser replaces it with VALUE. An alias takes effect
/// for the commands read after the one that defines it.
///
/// -p is accepted and does nothing (bash lists with it).
///
/// Exit status:
///   0   success
///   >0  a NAME has no alias, or is not a valid alias name; the other
///       operands are still processed
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "alias [alias-name[=string]...]"
)]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Write all the definitions.
    #[arg(short = 'p')]
    print: bool,
    /// An alias to show, or NAME=VALUE to define one.
    alias_name: Vec<String>,
}

const USAGE: &str = "alias [alias-name[=string]...]";

pub fn alias(bi: &mut Builtin) -> BuiltinResult {
    let (_, operands) = parse_options(&bi.args[1..], "p", USAGE)?;

    if operands.is_empty() {
        for (name, value) in &bi.shell.aliases {
            writeln!(bi.stdout, "{name}={}", shell::quote(value))?;
        }
        return Ok(Status::SUCCESS);
    }

    let mut status = Status::SUCCESS;
    for operand in operands {
        match operand.split_once('=') {
            Some((name, value)) => {
                if !is_alias_name(name) {
                    bi.report(format!("{name}: invalid alias name"))?;
                    status = Status::FAILURE;
                    continue;
                }
                bi.shell.aliases.insert(name.to_string(), value.to_string());
            }
            None => match bi.shell.aliases.get(operand) {
                Some(value) => writeln!(bi.stdout, "{operand}={}", shell::quote(value))?,
                None => {
                    bi.report(format!("{operand}: not found"))?;
                    status = Status::FAILURE;
                }
            },
        }
    }

    Ok(status)
}

/// A name the parser can find: one unquoted word that is not an operator
/// (`a b`, `a;b`, `'a'` and the empty name never match a command name). dash
/// accepts any name, bash only these.
fn is_alias_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(|c: char| c.is_whitespace() || "\"'`$\\=|&;<>()#/".contains(c))
}
