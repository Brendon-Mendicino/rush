//! `getopts` - parse utility options (regular built-in).
//!
//! ```text
//! getopts optstring name [arg...]
//! ```
//!
//! Spec: `docs/utilities/getopts.html`. The arguments are read by hand (clap
//! can't). The place inside a group of options (`-abc`) is kept in
//! `Shell::getopts_offset` between the calls, and forgotten when `OPTIND` is
//! assigned (`ShellEnv::take_optind_assigned`). Follows bash, not dash, in two
//! details: `OPTARG` is unset (dash leaves it empty) when there is no
//! option-argument, and `OPTIND` stays at the argument while a group is not
//! finished (dash moves on at once); the diagnostics are dash's.

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Error, Status, check_name};

/// Parse utility options.
///
/// Take the next option of the ARGs (the positional parameters when there are
/// none), as the OPTSTRING describes it: each letter is an option, a `:` after
/// it says it takes an argument. Set the variable NAME to the option, OPTARG to
/// its argument and OPTIND to the index of the next argument to look at; call
/// it again, in a loop, for the next one. Set OPTIND to 1 to start over.
///
/// An unknown option sets NAME to `?` and, with a diagnostic, unsets OPTARG. An
/// option that lacks its argument does the same. If OPTSTRING starts with `:`,
/// nothing is printed, OPTARG is the option letter, and the missing argument
/// sets NAME to `:`.
///
/// Exit status:
///   0   an option was found (also an invalid one)
///   1   the end of the options: NAME is `?`, OPTIND the first operand
///   2   the usage is wrong, or NAME is not valid
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "getopts optstring name [arg...]"
)]
pub(super) struct Args {
    /// The arguments, read by hand.
    #[arg(num_args = 0.., allow_hyphen_values = true)]
    operands: Vec<String>,
}

/// What one call found.
enum Found {
    /// The end of the options, with the new `OPTIND`.
    End(usize),
    Option {
        name: char,
        optarg: Option<String>,
        optind: usize,
        /// Characters of the argument taken, 0 when it is done.
        offset: usize,
    },
}

pub fn getopts(bi: &mut Builtin) -> BuiltinResult {
    let operands = &bi.args[1..];
    let [optstring, name, rest @ ..] = operands else {
        return Err(Error::new(2, "Usage: getopts optstring var [arg...]"));
    };
    check_name(name).map_err(|e| Error::new(2, e.to_string()))?;

    let positional: Vec<String>;
    let args: Vec<&str> = if rest.is_empty() {
        positional = bi.shell.positional.clone();
        positional.iter().map(String::as_str).collect()
    } else {
        rest.to_vec()
    };

    let mut optind = bi
        .shell
        .env
        .get("OPTIND")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1);
    if bi.shell.env.take_optind_assigned() {
        bi.shell.getopts_offset = 0;
    }
    let offset = bi.shell.getopts_offset;
    let silent = optstring.starts_with(':');

    let found = next_option(optstring, &args, optind, offset);
    bi.shell.getopts_offset = 0;
    let (name_value, optarg, status) = match found {
        Found::End(next) => {
            optind = next;
            ("?".to_string(), None, 1)
        }
        Found::Option {
            name: c,
            optarg,
            optind: next,
            offset,
        } => {
            optind = next;
            bi.shell.getopts_offset = offset;
            match (known(optstring, c), optarg) {
                (None, _) => {
                    if silent {
                        ("?".to_string(), Some(c.to_string()), 0)
                    } else {
                        bi.report(format_args!("Illegal option -{c}"))?;
                        ("?".to_string(), None, 0)
                    }
                }
                (Some(_), Some(arg)) if arg != MISSING => (c.to_string(), Some(arg), 0),
                (Some(true), _) if silent => (":".to_string(), Some(c.to_string()), 0),
                (Some(true), _) => {
                    bi.report(format_args!("No arg for -{c} option"))?;
                    ("?".to_string(), None, 0)
                }
                (Some(_), _) => (c.to_string(), None, 0),
            }
        }
    };

    bi.shell.env.assign(name, name_value)?;
    match optarg {
        Some(arg) => bi.shell.env.assign("OPTARG", arg)?,
        None => bi.shell.env.unset("OPTARG")?,
    }
    bi.shell.env.assign("OPTIND", optind.to_string())?;
    bi.shell.env.take_optind_assigned();

    Ok(Status::Exited(status))
}

/// Marks that the option's argument is absent (see [`next_option`]).
const MISSING: &str = "\0";

/// Whether `c` is an option of `optstring`: `None` when it is not, else whether
/// it takes an argument.
fn known(optstring: &str, c: char) -> Option<bool> {
    let mut chars = optstring.trim_start_matches(':').chars().peekable();
    while let Some(o) = chars.next() {
        let takes = chars.peek() == Some(&':');
        if o == c && c != ':' {
            return Some(takes);
        }
    }
    None
}

/// The option at `optind` (1-based) of `args`, `offset` characters of it
/// already taken. The argument of an option that takes one and has none is
/// [`MISSING`].
fn next_option(optstring: &str, args: &[&str], optind: usize, offset: usize) -> Found {
    let current = args.get(optind - 1).copied();
    let (arg, mut at) = match current {
        Some(arg) if offset > 0 && offset < arg.chars().count() => (arg, offset),
        Some("--") => return Found::End(optind + 1),
        Some(arg) if arg.starts_with('-') && arg != "-" => (arg, 1),
        _ => return Found::End(optind),
    };

    let chars: Vec<char> = arg.chars().collect();
    let c = chars[at];
    at += 1;
    let last = at >= chars.len();
    let (next, taken) = if last { (optind + 1, 0) } else { (optind, at) };

    match known(optstring, c) {
        Some(true) if !last => Found::Option {
            name: c,
            optarg: Some(chars[at..].iter().collect()),
            optind: optind + 1,
            offset: 0,
        },
        Some(true) => match args.get(optind) {
            Some(value) => Found::Option {
                name: c,
                optarg: Some(value.to_string()),
                optind: optind + 2,
                offset: 0,
            },
            None => Found::Option {
                name: c,
                optarg: Some(MISSING.to_string()),
                optind: optind + 1,
                offset: 0,
            },
        },
        _ => Found::Option {
            name: c,
            optarg: None,
            optind: next,
            offset: taken,
        },
    }
}
