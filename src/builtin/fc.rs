//! `fc` - process the command history list (regular built-in).
//!
//! ```text
//! fc [-r] [-e editor] [first [last]]
//! fc -l [-nr] [first [last]]
//! fc -s [old=new] [first]
//! ```
//!
//! Spec: `docs/utilities/fc.html`. The list is `Shell::history`, only filled by
//! an interactive shell (an empty list for `fc -l` elsewhere). `first` and
//! `last` are a number, a negative offset from the most recent command (`-1` is
//! the previous one: the `fc` itself is never in the list) or the start of a
//! command (the most recent that starts with it); a number outside the list is
//! brought to its ends, like bash. The edited (or substituted) commands are
//! echoed on stderr (like bash), entered in the history, and run by the executor
//! in the current environment as `Status::Eval`, the way `eval` does; the `fc`
//! line itself is not entered (`History::skip_next`). `-e -` is `-s`. The
//! editor is run by `sh -c`, so it can have arguments (`-e 'vi -n'`), after
//! `-e`, `$FCEDIT` and finally `ed`. The options are read by hand: `-5` is an
//! operand, not an option.

use std::fs;
use std::process::Command;

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, ENDL, Error, Status};
use crate::history::History;

/// Process the command history list.
///
/// List the commands entered, or edit them with an editor and run the result,
/// or run one again, with a substitution. FIRST and LAST are a number, a
/// negative number counted from the most recent command, or the start of a
/// command. Without `-l`, `-s` and `-e`, the commands are edited with
/// `$FCEDIT`, or `ed`; the result runs when the editor succeeds.
///
/// Options:
///   -e EDITOR  edit with EDITOR (`-e -` is `-s`)
///   -l         list instead of editing; without FIRST the last 16 commands
///   -n         with -l, don't print the numbers
///   -r         reverse the order
///   -s         run the command again, replacing the first OLD by NEW
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "fc [-r] [-e editor] [first [last]]\n       fc -l [-nr] [first [last]]\n       fc -s [old=new] [first]"
)]
pub(super) struct Args {
    /// The options and operands, read by hand.
    #[arg(num_args = 0.., allow_hyphen_values = true)]
    operands: Vec<String>,
}

const USAGE: &str = "fc [-r] [-e editor] [first [last]]\n       fc -l [-nr] [first [last]]\n       fc -s [old=new] [first]";

#[derive(Default)]
struct Options {
    list: bool,
    numbers_off: bool,
    reverse: bool,
    substitute: bool,
    editor: Option<String>,
}

pub fn fc(bi: &mut Builtin) -> BuiltinResult {
    let (options, operands) = parse(&bi.args[1..])?;

    if options.list {
        list(bi, &options, &operands)
    } else {
        rerun(bi, &options, &operands)
    }
}

/// The options (`-e` takes an argument) up to the first operand; a word like
/// `-12` is an operand.
fn parse<'a>(args: &[&'a str]) -> Result<(Options, Vec<&'a str>), Error> {
    let usage_error = |message: String| Error::new(2, format!("{message}\nusage: {USAGE}"));
    let mut options = Options::default();
    let mut i = 0;

    while let Some(arg) = args.get(i) {
        i += 1;
        if *arg == "--" {
            break;
        }
        let Some(letters) = arg
            .strip_prefix('-')
            .filter(|l| !l.is_empty() && !l.starts_with(|c: char| c.is_ascii_digit()))
        else {
            i -= 1;
            break;
        };

        for (at, letter) in letters.char_indices() {
            match letter {
                'l' => options.list = true,
                'n' => options.numbers_off = true,
                'r' => options.reverse = true,
                's' => options.substitute = true,
                'e' => {
                    let rest = &letters[at + 1..];
                    let editor = if !rest.is_empty() {
                        rest
                    } else if let Some(next) = args.get(i) {
                        i += 1;
                        next
                    } else {
                        return Err(usage_error("-e: option requires an argument".into()));
                    };
                    if editor == "-" {
                        options.substitute = true;
                    } else {
                        options.editor = Some(editor.to_string());
                    }
                    break;
                }
                _ => return Err(usage_error(format!("-{letter}: invalid option"))),
            }
        }
    }

    Ok((options, args[i..].to_vec()))
}

/// The number of the command `spec` names (see the module comment).
fn resolve(history: &History, spec: &str) -> Result<usize, Error> {
    let (Some(oldest), Some(newest)) = (history.oldest(), history.newest()) else {
        return Err(Error::new(1, "no command found"));
    };

    match spec.parse::<i64>() {
        Ok(n) if n < 0 => Ok(newest
            .saturating_sub(n.unsigned_abs() as usize - 1)
            .max(oldest)),
        Ok(n) => Ok((n as usize).clamp(oldest, newest)),
        Err(_) => history
            .find_prefix(spec, newest)
            .ok_or_else(|| Error::new(1, "no command found")),
    }
}

/// `fc -l`: the commands from `first` to `last`, `"%d\t%s\n"`.
fn list(bi: &mut Builtin, options: &Options, operands: &[&str]) -> BuiltinResult {
    let [first, last] = range(operands, 16, bi)?;
    // `fc -l` of an empty history: nothing to list.
    let Some((first, last)) = first.zip(last) else {
        return Ok(Status::SUCCESS);
    };

    let mut numbers: Vec<usize> = if first <= last {
        (first..=last).collect()
    } else {
        (last..=first).rev().collect()
    };
    if options.reverse {
        numbers.reverse();
    }

    for number in numbers {
        let command = bi.shell.history.get(number).unwrap_or_default();
        if options.numbers_off {
            write!(bi.stdout, "\t{command}{ENDL}")?;
        } else {
            write!(bi.stdout, "{number}\t{command}{ENDL}")?;
        }
    }
    Ok(Status::SUCCESS)
}

/// The two ends given by the operands. For a listing, `first` defaults to the
/// `count`th command from the end (`count` is 0 for editing: the previous
/// command), and `last` to the most recent one (for editing, to `first`). `None`
/// ends: an empty history without operands.
fn range(operands: &[&str], count: usize, bi: &Builtin) -> Result<[Option<usize>; 2], Error> {
    let history = &bi.shell.history;
    let listing = count > 0;

    let [first, last] = match operands {
        [] => [None, None],
        [first] => [Some(first), None],
        [first, last] => [Some(first), Some(last)],
        _ => return Err(Error::new(2, format!("usage: {USAGE}"))),
    };
    if history.newest().is_none() && first.is_none() && listing {
        return Ok([None, None]);
    }

    let first = match first {
        Some(spec) => resolve(history, spec)?,
        None => {
            let newest = history
                .newest()
                .ok_or_else(|| Error::new(1, "no command found"))?;
            let oldest = history.oldest().unwrap_or(newest);
            if listing {
                newest.saturating_sub(count - 1).max(oldest)
            } else {
                newest
            }
        }
    };
    let last = match last {
        Some(spec) => resolve(history, spec)?,
        None if listing => history.newest().unwrap_or(first),
        None => first,
    };

    Ok([Some(first), Some(last)])
}

/// `fc -s` and the editing form: the commands to run, echoed and entered in the
/// history, then given to the executor.
fn rerun(bi: &mut Builtin, options: &Options, operands: &[&str]) -> BuiltinResult {
    let program = if options.substitute {
        let (substitution, operands) = match operands.split_first() {
            Some((first, rest)) if first.contains('=') => (Some(*first), rest),
            _ => (None, operands),
        };
        let [first, _] = range(operands.get(..1).unwrap_or(&[]), 0, bi)?;
        let first = first.expect("range gives a number or an error");
        if operands.len() > 1 {
            return Err(Error::new(2, format!("usage: {USAGE}")));
        }

        let command = bi.shell.history.get(first).unwrap_or_default().to_string();
        match substitution.and_then(|s| s.split_once('=')) {
            Some((old, new)) => command.replacen(old, new, 1),
            None => command,
        }
    } else {
        let [first, last] = range(operands, 0, bi)?;
        let (first, last) = (
            first.expect("range gives a number or an error"),
            last.expect("range gives a number or an error"),
        );
        let reverse = (first > last) != options.reverse;
        let (low, high) = (first.min(last), first.max(last));
        let mut commands: Vec<String> = (low..=high)
            .filter_map(|n| bi.shell.history.get(n).map(String::from))
            .collect();
        if reverse {
            commands.reverse();
        }

        let Some(program) = edit(bi, options, &commands)? else {
            return Ok(Status::Exited(1));
        };
        program
    };

    writeln!(bi.stderr, "{}", program.trim_end_matches('\n'))?;
    bi.shell.add_history(&program);
    bi.shell.history.skip_next = true;
    Ok(Status::Eval(program))
}

/// Let the editor change the commands: `None` when it failed (nothing runs).
fn edit(bi: &mut Builtin, options: &Options, commands: &[String]) -> Result<Option<String>, Error> {
    let editor = options
        .editor
        .clone()
        .or_else(|| {
            bi.shell
                .env
                .get("FCEDIT")
                .filter(|e| !e.is_empty())
                .map(String::from)
        })
        .unwrap_or_else(|| "ed".to_string());

    let path = std::env::temp_dir().join(format!("rush-fc-{}", std::process::id()));
    let mut text = commands.join("\n");
    text.push('\n');
    fs::write(&path, text).map_err(Error::from)?;

    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status();
    let edited = fs::read_to_string(&path);
    let _ = fs::remove_file(&path);

    match status {
        Ok(status) if status.success() => Ok(Some(edited?)),
        Ok(_) => Ok(None),
        Err(e) => Err(Error::from(e)),
    }
}
