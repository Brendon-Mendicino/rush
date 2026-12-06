//! `wait` - await process completion (regular built-in).
//!
//! ```text
//! wait [pid...]
//! ```
//!
//! Spec: `docs/utilities/wait.html`.
//!
//! The process IDs "known in the current shell execution environment" (§2.9.3.1)
//! are the ones of the jobs in the job table: `cmd &` puts its job there (and
//! `$!` is its last process), `fg` takes it out, a stopped job is put back, and
//! reporting a finished job (`jobs`) forgets it. `wait` removes the jobs it
//! waited for. A forked child (subshell, `$(...)`) has no children of its own:
//! the jobs it can see are a snapshot, so every pid is unknown there (like
//! bash and dash).

use std::{
    io,
    os::fd::{AsRawFd, OwnedFd},
};

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Error, Status, parse_job_id},
    job::{JobId, ProcStatus},
    nix::{self, Pid, SigHandler, Signal},
    shell::Shell,
};

/// Await process completion.
///
/// Wait for the processes named by the operands, and give the exit status of
/// the last one: 128 + n when signal n killed it. An operand is a process ID
/// or a job ID (%n, %%, %string, ...: see jobs --help). Without operands, wait
/// for every child of the shell that is still running, and give 0. A process
/// ID that is not a child of the shell (or that was already reported by jobs)
/// is not an error: its status is 127.
///
/// A job that was waited for is forgotten. `wait` is interrupted by a signal
/// that has a trap: its status is greater than 128, and the trap runs. With job
/// control a stopped job ends the wait too, with 128 + the signal.
///
/// Exit status:
///   the status of the last operand, or 0 without operands
///   127 an operand is not a known child of the shell
///   >128 interrupted by a trapped signal
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "wait [pid...]")]
pub(super) struct Args {
    /// A process ID, or a job ID with a `%`.
    operands: Vec<String>,
}

/// What an operand stands for.
enum Target {
    /// A job (`%n`): its status is the one of the job.
    Job(usize),
    /// A process of the job with this number.
    Process(usize, Pid),
    /// Nothing the shell knows of: status 127.
    Unknown,
}

/// How a wait ended.
enum Outcome {
    /// Every operand is done, with the status of the last.
    Done(i32),
    /// A trapped signal arrived: the status is `128 + n`, and the executor runs
    /// the trap once the built-in returns.
    Interrupted(i32),
}

/// The self-pipe a sleeping `wait` is woken through: by `SIGCHLD` (a child
/// changed state) and by the signals that have a trap (see
/// [`nix::set_wake_fd`]). The handlers use `SA_RESTART`, so `waitpid` could not
/// be interrupted; `poll(2)` on the pipe is.
struct Wake {
    reader: OwnedFd,
    writer: OwnedFd,
    /// Whether `wait` caught `SIGCHLD` itself, unless the user trapped it: then
    /// it is already caught, and it interrupts the wait like any trapped signal.
    caught_chld: bool,
}

pub fn wait(bi: &mut Builtin) -> BuiltinResult {
    let args: Args = bi.parse()?;

    let targets = targets(bi, &args.operands)?;
    let wake = Wake::new(bi.shell)?;

    let outcome = run(bi, &targets, &wake);
    wake.finish(bi.shell);

    Ok(Status::Exited(match outcome? {
        Outcome::Done(status) | Outcome::Interrupted(status) => status,
    }))
}

/// The operands, resolved (a bad job ID is reported and counts as unknown).
fn targets(bi: &mut Builtin, operands: &[String]) -> Result<Vec<Target>, Error> {
    // Not the shell that started the jobs: nothing is its child.
    let own_children = Pid::this() == bi.shell.pid;
    bi.jobs.update_status(&bi.shell.diagnostics);

    let mut targets = Vec::with_capacity(operands.len());
    for operand in operands {
        let target = if operand.starts_with('%') {
            let id: JobId = parse_job_id(operand).map_err(Error::from)?;
            match bi.jobs.find(&id) {
                Ok(number) if own_children => Target::Job(number),
                Ok(_) => Target::Unknown,
                Err(e) => {
                    bi.report(format!("{id}: {e}"))?;
                    Target::Unknown
                }
            }
        } else if !operand.is_empty() && operand.bytes().all(|b| b.is_ascii_digit()) {
            let known = operand
                .parse()
                .ok()
                .map(Pid::from_raw)
                .filter(|_| own_children)
                .and_then(|pid| Some((bi.jobs.find_pid(pid)?, pid)));
            match known {
                Some((number, pid)) => Target::Process(number, pid),
                None => Target::Unknown,
            }
        } else {
            // Like dash.
            return Err(Error::new(2, format!("Illegal number: {operand}")));
        };
        targets.push(target);
    }

    Ok(targets)
}

/// Wait for the targets one after the other, or for every job without them.
fn run(bi: &mut Builtin, targets: &[Target], wake: &Wake) -> Result<Outcome, Error> {
    let job_control = bi.shell.job_control();

    // After the handler is in place: a child that ended since the operands were
    // resolved would not wake the first sleep.
    bi.jobs.update_status(&bi.shell.diagnostics);

    if targets.is_empty() {
        // Only the jobs of this process can be waited for.
        let own_children = Pid::this() == bi.shell.pid;
        while own_children && still_running(bi, job_control) {
            if let Some(status) = wake.interrupted() {
                return Ok(Outcome::Interrupted(status));
            }
            wake.sleep()?;
            bi.jobs.update_status(&bi.shell.diagnostics);
        }

        // Waited for: forgotten, they are not reported any more.
        for number in bi.jobs.numbers() {
            if bi.jobs.get(number).is_some_and(|e| e.job.completed()) {
                bi.jobs.remove(number);
            }
        }
        return Ok(Outcome::Done(0));
    }

    let mut status = 127;
    for target in targets {
        status = match target {
            Target::Unknown => 127,
            Target::Job(number) | Target::Process(number, _) => loop {
                if let Some(done) = finished(bi, target, job_control) {
                    // The job is forgotten once its status was given.
                    if bi.jobs.get(*number).is_some_and(|e| e.job.completed()) {
                        bi.jobs.remove(*number);
                    }
                    break done;
                }
                if let Some(status) = wake.interrupted() {
                    return Ok(Outcome::Interrupted(status));
                }
                wake.sleep()?;
                bi.jobs.update_status(&bi.shell.diagnostics);
            },
        };
    }

    Ok(Outcome::Done(status))
}

/// Whether some job is still running (or, without job control, stopped: it is
/// waited for until it is continued and ends).
fn still_running(bi: &Builtin, job_control: bool) -> bool {
    bi.jobs.numbers().into_iter().any(|number| {
        bi.jobs
            .get(number)
            .is_some_and(|entry| !(entry.job.completed() || job_control && entry.job.stopped()))
    })
}

/// The status of a target when its wait is over.
fn finished(bi: &Builtin, target: &Target, job_control: bool) -> Option<i32> {
    let (number, process) = match target {
        Target::Job(number) => (*number, None),
        Target::Process(number, pid) => (*number, Some(*pid)),
        Target::Unknown => return Some(127),
    };
    // Gone: reported by `jobs` meanwhile.
    let Some(entry) = bi.jobs.get(number) else {
        return Some(127);
    };
    let job = &entry.job;

    match process {
        None => match job.completed_status() {
            Some(exit) => Some(exit.code()),
            // With job control a stop gives the terminal back to the user.
            None if job_control && job.stopped() => {
                Some(128 + job.stop_signal().map_or(0, |sig| sig as i32))
            }
            None => None,
        },
        Some(pid) => match job.job_status.get(&pid)? {
            ProcStatus::Exited(code) => Some(*code),
            ProcStatus::Signaled(sig) => Some(128 + *sig as i32),
            ProcStatus::Stopped(sig) if job_control => Some(128 + *sig as i32),
            ProcStatus::Stopped(_) | ProcStatus::Running => None,
        },
    }
}

impl Wake {
    /// Catch `SIGCHLD` (unless it has a trap, which catches it already) and make
    /// the signal handlers poke the pipe.
    fn new(shell: &Shell) -> io::Result<Self> {
        let (reader, writer) = nix::pipe_nonblocking()?;
        nix::set_wake_fd(Some(writer.as_raw_fd()));

        let caught_chld = !shell.has_trap(Signal::SIGCHLD);
        if caught_chld {
            nix::signal(Signal::SIGCHLD, SigHandler::Catch)?;
        }

        Ok(Self {
            reader,
            writer,
            caught_chld,
        })
    }

    /// Put the signals back as the shell has them.
    fn finish(self, shell: &Shell) {
        nix::set_wake_fd(None);
        if self.caught_chld {
            shell.apply_signal(Signal::SIGCHLD);
            nix::discard_pending(Signal::SIGCHLD);
        }
        drop(self.writer);
    }

    /// The status of a wait that a trapped signal interrupts, if one arrived:
    /// `128 + n`. The signal stays pending, for the executor to run its trap.
    fn interrupted(&self) -> Option<i32> {
        if self.caught_chld {
            // Only a child changing state, which is the point of waiting.
            nix::discard_pending(Signal::SIGCHLD);
        }

        nix::peek_pending().first().map(|&sig| 128 + sig as i32)
    }

    /// Sleep until a child changes state or a signal arrives.
    fn sleep(&self) -> io::Result<()> {
        // A signal that arrived since the last look wrote to the pipe before.
        nix::poll_readable(&[self.reader.as_raw_fd()])?;

        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.reader.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0
        {
        }
        Ok(())
    }
}
