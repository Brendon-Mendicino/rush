//! `kill` - terminate or signal processes (regular built-in).
//!
//! ```text
//! kill -s signal_name pid...
//! kill -l [exit_status]
//! kill [-signal_name] pid...
//! kill [-signal_number] pid...
//! ```
//!
//! Spec: `docs/utilities/kill.html`.
//!
//! A built-in so that it can take a job ID (`kill %1`, which the `kill` of
//! PATH can't resolve) and so that it works when `fork` is not possible.
//! `-9` and `-TERM` are not options clap could parse, so the arguments are
//! read by hand, as dash does (`-n signum` is bash's addition).

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Error, Status, parse_job_id},
    job::{JobId, JobState},
    nix::{self, Pid, Signal},
};

/// Terminate or signal processes.
///
/// Send a signal, SIGTERM by default, to each PID. The signal is given by name
/// (HUP or SIGHUP, in any case) or by number, as `-s SIGNAL`, `-n NUMBER`, or
/// `-SIGNAL`, which must come first. A PID can be a job ID (%n, %string, ...:
/// see jobs --help), which signals every process of the job, 0, the process
/// group of the shell, or a negative number, the process group of that ID (put
/// `--` before it, so that it isn't taken for a signal). Signal 0 sends
/// nothing, it only checks that the process exists.
///
/// A stopped job that is sent SIGTERM or SIGHUP is continued afterwards (like
/// bash), otherwise it could not die.
///
/// `kill -l` lists the names of the signals, one per line; `kill -l N` gives
/// the name of signal N, or of the signal that killed a process whose exit
/// status is N (128 + the signal), and `kill -l NAME` gives the number.
///
/// Exit status:
///   0   every PID was signalled
///   >0  a PID could not be signalled, or an operand is not valid (2: usage)
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "kill -s signal_name pid...\n       kill -n signal_number pid...\n       kill -l [exit_status]\n       kill [-signal_name] pid...\n       kill [-signal_number] pid..."
)]
pub(super) struct Args {
    /// The options and the PIDs, read by hand.
    #[arg(num_args = 0.., allow_hyphen_values = true)]
    operands: Vec<String>,
}

const USAGE: &str = "usage: kill [-s signal | -n signum | -signal] pid... or kill -l [exit_status]";

const SIGTERM: i32 = Signal::SIGTERM as i32;
const SIGHUP: i32 = Signal::SIGHUP as i32;

pub fn kill(bi: &mut Builtin) -> BuiltinResult {
    let args = &bi.args[1..];

    let (signum, operands) = match args {
        ["-l" | "-L", operands @ ..] => return list(bi, operands),
        ["-s" | "-n", spec, operands @ ..] => (signal_spec(spec)?, operands),
        ["-s" | "-n"] => return Err(Error::new(2, USAGE)),
        // The signal first, `--` after it or alone.
        [first, operands @ ..] if first.len() > 1 && first.starts_with('-') && *first != "--" => {
            (signal_spec(&first[1..])?, operands)
        }
        operands => (SIGTERM, operands),
    };
    let operands = match operands {
        ["--", rest @ ..] => rest,
        operands => operands,
    };
    if operands.is_empty() {
        return Err(Error::new(2, USAGE));
    }

    bi.jobs.update_status(&bi.shell.diagnostics);

    let mut status = Status::SUCCESS;
    for operand in operands {
        if let Err(message) = signal_operand(bi, operand, signum) {
            bi.report(message)?;
            status = Status::FAILURE;
        }
    }
    Ok(status)
}

/// A signal given by number (0 to 64: the real-time ones too) or by name.
fn signal_spec(spec: &str) -> Result<i32, Error> {
    let invalid = || Error::new(2, format!("invalid signal number or name: {spec}"));

    if spec.bytes().all(|b| b.is_ascii_digit()) && !spec.is_empty() {
        return spec
            .parse::<i32>()
            .ok()
            .filter(|n| (0..=64).contains(n))
            .ok_or_else(invalid);
    }
    Signal::from_name(spec)
        .map(|sig| sig as i32)
        .ok_or_else(invalid)
}

/// `kill -l [exit_status...]`.
fn list(bi: &mut Builtin, operands: &[&str]) -> BuiltinResult {
    if operands.is_empty() {
        for sig in nix::signal_list() {
            writeln!(bi.stdout, "{}", sig.name())?;
        }
        return Ok(Status::SUCCESS);
    }

    let mut status = Status::SUCCESS;
    for operand in operands {
        let line = if operand.bytes().all(|b| b.is_ascii_digit()) && !operand.is_empty() {
            // An exit status of a process killed by a signal is 128 + it.
            let number = operand.parse::<i32>().ok();
            number
                .map(|n| if n > 128 { n - 128 } else { n })
                .and_then(|n| Signal::try_from(n).ok())
                .map(|sig| sig.name().to_string())
        } else {
            Signal::from_name(operand).map(|sig| (sig as i32).to_string())
        };

        match line {
            Some(line) => writeln!(bi.stdout, "{line}")?,
            None => {
                bi.report(format!("{operand}: invalid signal specification"))?;
                status = Status::FAILURE;
            }
        }
    }
    Ok(status)
}

/// Signal what an operand names; the error is the diagnostic.
fn signal_operand(bi: &mut Builtin, operand: &str, signum: i32) -> Result<(), String> {
    let describe = |e: std::io::Error| format!("({operand}) - {}", nix::error_message(&e));

    if operand.starts_with('%') {
        let id: JobId = parse_job_id(operand)?;
        let number = bi.jobs.find(&id).map_err(|e| format!("{operand}: {e}"))?;
        let job_control = bi.shell.job_control();
        let Some(entry) = bi.jobs.get(number) else {
            return Err(format!("{operand}: no such job"));
        };
        let job = &entry.job;

        let was_stopped = matches!(job.state(), JobState::Stopped(_));
        // With job control the job has a process group of its own; without it
        // shares the shell's, so each of its processes is signalled.
        let send = |signum: i32| -> std::io::Result<()> {
            if job_control {
                return nix::kill_raw(Pid::from_raw(-job.pgid.as_raw()), signum);
            }
            let mut result = Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            for pid in job.pending() {
                result = nix::kill_raw(pid, signum);
            }
            result
        };

        send(signum).map_err(describe)?;
        if was_stopped && matches!(signum, SIGTERM | SIGHUP) {
            send(Signal::SIGCONT as i32).map_err(describe)?;
        }
        return Ok(());
    }

    let pid: i32 = operand
        .parse()
        .map_err(|_| format!("{operand}: arguments must be process or job IDs"))?;
    nix::kill_raw(Pid::from_raw(pid), signum).map_err(describe)
}
