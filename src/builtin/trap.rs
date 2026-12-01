//! `trap` - trap signals (special built-in).
//!
//! ```text
//! trap n [condition...]
//! trap [action condition...]
//! ```
//!
//! Spec: §2.14 Special Built-In Utilities in
//! `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html`.

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Error, Status},
    nix::Signal,
    shell::{self, TrapAction, TrapCondition},
};

/// Trap signals.
///
/// Run ACTION, like `eval`, when a CONDITION happens: EXIT (or 0), when the
/// shell exits, or a signal, by name (INT or SIGINT, in any case) or number.
/// An ACTION of `-` puts the default back, an empty one ignores the signal. A
/// first operand that is an unsigned integer resets every CONDITION. A single
/// operand is a CONDITION to reset, like in dash. Without operands the traps
/// are listed, in a form that sets them again.
///
/// A subshell resets the traps that are not ignored. A non-interactive shell
/// can't trap a signal that was ignored when it started. KILL and STOP can't
/// be trapped. `$?` is the same after the action as before it.
///
/// Like dash, the arguments are not parsed as options (`trap -p` is an error).
///
/// Exit status:
///   0   success
///   >0  a CONDITION is not valid (the others are still set)
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "trap n [condition...]\n       trap [action condition...]"
)]
pub(super) struct Args {
    /// The action, or `-`, or the number, then the conditions.
    #[arg(num_args = 0..)]
    operands: Vec<String>,
}

pub fn trap(bi: &mut Builtin) -> BuiltinResult {
    // Not clap, like `exit`: dash has no options either.
    let mut operands = &bi.args[1..];
    match operands.first() {
        Some(&"--") => operands = &operands[1..],
        Some(first) if first.len() > 1 && first.starts_with('-') => {
            return Err(Error::new(2, format!("Illegal option {first}")));
        }
        _ => {}
    }

    let (action, conditions) = match operands {
        [] => return list(bi),
        // `trap 2`, `trap INT`: a condition to reset (dash). Not `trap -`.
        ["-"] => return Err("-: bad trap".into()),
        [condition] => (None, std::slice::from_ref(condition)),
        [first, conditions @ ..] if is_number(first) => (None, conditions),
        [first, conditions @ ..] => (action(first), conditions),
    };

    let mut failed = false;
    for name in conditions {
        match condition(name) {
            Some(TrapCondition::Signal(sig @ (Signal::SIGKILL | Signal::SIGSTOP))) => {
                bi.report(format!("{}: cannot be trapped", sig.name()))?;
                failed = true;
            }
            Some(condition) => bi.shell.set_trap(condition, action.clone()),
            None => {
                bi.report(format!("{name}: bad trap"))?;
                failed = true;
            }
        }
    }

    // A diagnostic after which the built-in went on, not an error of a special
    // built-in: dash goes on too.
    Ok(if failed {
        Status::FAILURE
    } else {
        Status::SUCCESS
    })
}

/// An unsigned decimal integer.
fn is_number(operand: &str) -> bool {
    !operand.is_empty() && operand.bytes().all(|b| b.is_ascii_digit())
}

/// The action of an operand: `-` the default, `''` ignore, else a command.
fn action(operand: &str) -> Option<TrapAction> {
    match operand {
        "-" => None,
        "" => Some(TrapAction::Ignore),
        command => Some(TrapAction::Command(command.to_string())),
    }
}

/// The condition an operand names: `EXIT` or `0`, a signal by name (with or
/// without `SIG`, in any case) or by number.
fn condition(operand: &str) -> Option<TrapCondition> {
    if is_number(operand) {
        return match operand.parse::<i32>().ok()? {
            0 => Some(TrapCondition::Exit),
            n => Signal::try_from(n).ok().map(TrapCondition::Signal),
        };
    }
    if operand.eq_ignore_ascii_case("EXIT") {
        return Some(TrapCondition::Exit);
    }

    Signal::from_name(operand).map(TrapCondition::Signal)
}

/// The traps that are set, `trap -- 'action' CONDITION`: input of the shell
/// that sets them again.
fn list(bi: &mut Builtin) -> BuiltinResult {
    for (condition, action) in &bi.shell.traps {
        let name = match condition {
            TrapCondition::Exit => "EXIT",
            TrapCondition::Signal(sig) => sig.name(),
        };
        let action = match action {
            TrapAction::Ignore => String::from("''"),
            TrapAction::Command(command) => shell::quote(command),
        };

        writeln!(bi.stdout, "trap -- {action} {name}")?;
    }

    Ok(Status::SUCCESS)
}
