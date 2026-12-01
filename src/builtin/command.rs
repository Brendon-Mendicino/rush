//! `command` - execute a simple command (regular built-in).
//!
//! ```text
//! command [-p] command_name [argument...]
//! command [-p][-v|-V] command_name
//! ```
//!
//! This is only the information form (`-v`, `-V`, and no command name). Running
//! a command is the executor's: `Executor::expand_command` strips `command [-p]`
//! from the words, searches the rest without the functions, and runs a special
//! built-in without its special properties (§2.9.1: the `VAR=x` prefixes don't
//! persist, an error doesn't exit the shell). Spec: `docs/utilities/command.html`.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Error, Status, lookup, parse_options};

/// Execute a simple command.
///
/// Run COMMAND_NAME with its ARGUMENTs as a simple command would, but without
/// looking at the functions; a special built-in loses its special properties:
/// the `VAR=x` prefixes of the command don't stay in the shell and an error of
/// the built-in does not exit it. With -p, a program is searched in a default
/// PATH (confstr(_CS_PATH)) that finds all the standard utilities.
///
/// With -v, write what COMMAND_NAME would be: the path of a program, the
/// command that defines an alias (`alias ll='ls -l'`), or just the name of a
/// built-in, function or reserved word. Nothing is written for a name that is
/// not found. With -V, write a description like `type` does. Only the first
/// name is looked at, like in dash.
///
/// Exit status:
///   0       -v or -V found the name (or there is none)
///   126     the command was found but cannot be invoked
///   127     the command was not found (also for -v and -V)
///   other   the status of the command
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "command [-p] command_name [argument...]\n       command [-p][-v|-V] command_name"
)]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Search a default PATH that finds the standard utilities.
    #[arg(short = 'p')]
    default_path: bool,
    /// Write the path, name or alias definition.
    #[arg(short = 'v')]
    brief: bool,
    /// Write a description of the command, like `type`.
    #[arg(short = 'V')]
    verbose: bool,
    /// The command to run or describe.
    command_name: Option<String>,
    /// Its arguments.
    argument: Vec<String>,
}

const USAGE: &str =
    "command [-p] command_name [argument...]\n       command [-p][-v|-V] command_name";

pub fn command(bi: &mut Builtin) -> BuiltinResult {
    let (options, operands) = parse_options(&bi.args[1..], "pvV", USAGE)?;

    let has = |letter| options.iter().any(|(l, _)| *l == letter);
    let (default_path, brief, verbose) = (has('p'), has('v'), has('V'));

    // Reached only for the information form: otherwise the executor stripped
    // `command` (and, without a name, there is nothing to run: status 0).
    let Some(name) = operands.first() else {
        return Ok(Status::SUCCESS);
    };
    if !brief && !verbose {
        // `command -p` of a built-in the executor didn't take: not reachable.
        return Err(Error::new(1, "cannot run the command"));
    }

    match lookup::find(bi.shell, name, default_path, true) {
        // -V wins over -v when both are given, like in dash (the last one).
        Some(found) if verbose && !(brief && last_is(&options, 'v')) => {
            writeln!(bi.stdout, "{}", lookup::describe(name, &found))?;
            Ok(Status::SUCCESS)
        }
        Some(found) => {
            writeln!(bi.stdout, "{}", lookup::brief(name, &found))?;
            Ok(Status::SUCCESS)
        }
        None => {
            if verbose && !(brief && last_is(&options, 'v')) {
                bi.report(format!("{name}: not found"))?;
            }
            Ok(Status::Exited(127))
        }
    }
}

/// The last of the options `-v` and `-V` is `letter`.
fn last_is(options: &[(char, Option<&str>)], letter: char) -> bool {
    options
        .iter()
        .rev()
        .find(|(l, _)| matches!(l, 'v' | 'V'))
        .is_some_and(|(l, _)| *l == letter)
}
