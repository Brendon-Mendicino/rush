use crate::{
    alias,
    builtin::{self, Builtin, BuiltinDef, Kind, Status, lookup},
    diagnostic::{Diagnostics, Frame},
    error::{Error, RedirectContext, RedirectError, Scope},
    expansion::{self, Host, Substitution},
    function::Function,
    guard::DropGuard,
    invocation::{Invocation, Source},
    job::{Job, JobBuilder, JobExit, JobTable},
    lines::Lines,
    nix::{self, ForkResult, Pid, SigHandler, Signal, close, dup2_raw},
    shell::{JOB_CONTROL_SIGNALS, ReadonlyError, Shell, ShellOption, TrapAction, TrapCondition},
    source::{Origin, SourceText, Span, Spanned},
    syntax::*,
    tokenizer::{BufTokenizer, Tokenizer},
    waiter::{WaitResult, Waiter},
};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    iter, mem,
    ops::{Deref, DerefMut},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    process::{self, Stdio},
    rc::Rc,
};

const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";

/// The executor inside a scope that the guard ends when it is dropped (a text
/// being run, a function call): see [`Executor::enter_source`].
type Scoped<'e> = DropGuard<&'e mut Executor, fn(&mut Executor)>;

#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalState {
    terminate_session: bool,
    needs_more: bool,
    exit_code: i32,
}

/// Outcome of running a piece of the syntax tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecStatus {
    Exited(i32),
    Signaled(Signal),
    /// The job got stopped and was moved to the background jobs.
    Stopped(Signal),
    /// A `break`/`continue` on its way to its loop: the commands around it
    /// don't run until the loop takes it. `$?` is 0, the status of the
    /// built-in.
    Jump(LoopControl),
    /// A `return` on its way to its function or dot script, with the status
    /// of the function: like a jump, the commands around it don't run, and
    /// every loop in between ends.
    Return(i32),
    /// An `exit` (or what exits the shell: a `set -e` failure, a fatal error,
    /// §2.8.1) on its way to the top of the process, with its status: like a
    /// jump, the commands around it don't run and every loop and function
    /// in between ends. The top (the shell, or the forked child) runs the
    /// EXIT trap and leaves ([`Executor::finish`]).
    Exit(i32),
}

/// `break n` / `continue n` (§2.14): `n >= 1` levels of enclosing loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopControl {
    Break(usize),
    Continue(usize),
}

/// What a loop does with the status of its body, or of a `while`/`until`
/// condition ([`loop_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopStep {
    /// The commands ran to their end, with this status.
    Ran(ExecStatus),
    /// `continue` for this loop: back to the top (the next `for` value, the
    /// `while`/`until` condition again). Its status is 0.
    Next,
    /// `break` for this loop (status 0), a jump for an outer loop (one level
    /// less), or Ctrl-C: the loop ends with this status.
    Stop(ExecStatus),
}

impl ExecStatus {
    pub const SUCCESS: Self = Self::Exited(0);
    pub const FAILURE: Self = Self::Exited(1);

    /// Value for `$?`, following the shell convention of `128 + signum` for signals.
    pub fn code(self) -> i32 {
        match self {
            Self::Exited(code) => code,
            Self::Signaled(sig) | Self::Stopped(sig) => 128 + sig as i32,
            Self::Jump(_) => 0,
            Self::Return(code) | Self::Exit(code) => code,
        }
    }

    /// Negates the output of the command
    pub fn not(self) -> ExecStatus {
        match self {
            // Keep the interruption visible to `&&` and `||`, and the jump on
            // its way to its loop.
            status if status.interrupted() || status.jump() => status,
            status if status.failure() => Self::SUCCESS,
            _ => Self::FAILURE,
        }
    }

    /// The command was interrupted (Ctrl-C) or stopped (Ctrl-Z): the rest of
    /// the and-or list, the sequential list and the loop around it must not
    /// run. A stopped job goes on in the background jobs, but the commands
    /// after it don't start, like in bash (dash goes on with them).
    pub fn interrupted(self) -> bool {
        matches!(self, Self::Signaled(Signal::SIGINT) | Self::Stopped(_))
    }

    /// A `break`/`continue` is on its way to its loop, a `return` to its
    /// function or an `exit` to the top: the rest of the list must not run.
    pub fn jump(self) -> bool {
        matches!(self, Self::Jump(_) | Self::Return(_) | Self::Exit(_))
    }

    /// Indicates whether the command exit is considered a failure
    pub fn failure(&self) -> bool {
        match self {
            Self::Stopped(_) | Self::Signaled(_) => true,
            Self::Exited(0) | Self::Jump(_) | Self::Return(_) | Self::Exit(_) => false,
            Self::Exited(_) => true,
        }
    }
}

impl LoopControl {
    /// At most `depth` levels: past the enclosing loops it means the outermost
    /// one (§2.14).
    fn clamp(self, depth: usize) -> Self {
        match self {
            Self::Break(n) => Self::Break(n.min(depth)),
            Self::Continue(n) => Self::Continue(n.min(depth)),
        }
    }
}

impl From<JobExit> for ExecStatus {
    fn from(exit: JobExit) -> Self {
        match exit {
            JobExit::Exited(code) => Self::Exited(code),
            JobExit::Signaled(sig) => Self::Signaled(sig),
        }
    }
}

/// The status of the last command of a pipeline of more than one command,
/// when it ran without a process (it could not be spawned, an assignment), as
/// the exit of the job (`JobBuilder::build_not_spawned`).
fn job_exit(status: ExecStatus) -> JobExit {
    match status {
        ExecStatus::Exited(code) => JobExit::Exited(code),
        // Keeps an interruption visible to the and-or list around it.
        ExecStatus::Signaled(sig) => JobExit::Signaled(sig),
        // The job that stopped is already in the background jobs. A jump or a
        // return never gets here: every command of such a pipeline is forked.
        status @ (ExecStatus::Stopped(_)
        | ExecStatus::Jump(_)
        | ExecStatus::Return(_)
        | ExecStatus::Exit(_)) => JobExit::Exited(status.code()),
    }
}

/// Take a jump for a loop (§2.14 `break`, `continue`): the one for this loop
/// ends here, one for an outer loop goes up one level less.
fn loop_step(status: ExecStatus) -> LoopStep {
    match status {
        ExecStatus::Jump(LoopControl::Break(1)) => LoopStep::Stop(ExecStatus::SUCCESS),
        ExecStatus::Jump(LoopControl::Continue(1)) => LoopStep::Next,
        ExecStatus::Jump(LoopControl::Break(n)) => {
            LoopStep::Stop(ExecStatus::Jump(LoopControl::Break(n - 1)))
        }
        ExecStatus::Jump(LoopControl::Continue(n)) => {
            LoopStep::Stop(ExecStatus::Jump(LoopControl::Continue(n - 1)))
        }
        // Interrupted (Ctrl-C), or a `return`: the whole loop stops.
        status if status.interrupted() || status.jump() => LoopStep::Stop(status),
        status => LoopStep::Ran(status),
    }
}

/// `command [-p] name ...` as `command` runs a command: how many fields to skip
/// to get to `name`, and whether `-p` was given. `None` when there is no name or
/// an option that is not `-p` (`-v`, `-V`, an invalid one): then `command` is
/// the built-in, which describes the name or reports the option.
fn command_operand(fields: &[String]) -> Option<(usize, bool)> {
    let mut default_path = false;
    let mut at = 1;
    while let Some(arg) = fields.get(at) {
        match arg.as_str() {
            "--" => {
                at += 1;
                break;
            }
            options if options.len() > 1 && options[1..].bytes().all(|b| b == b'p') => {
                default_path = true;
                at += 1;
            }
            options if options.starts_with('-') && options.len() > 1 => return None,
            _ => break,
        }
    }

    (at < fields.len()).then_some((at, default_path))
}

/// What a redirection of a simple command is for: a special built-in (which
/// exits on a redirection error) or any other utility.
fn special_context(special: bool) -> RedirectContext {
    if special {
        RedirectContext::SpecialBuiltin
    } else {
        RedirectContext::Other
    }
}

/// Where the line ends with a line continuation (an odd number of backslashes
/// before the newline), the offset of its backslash.
fn continuation_start(line: &str) -> Option<usize> {
    let body = line.strip_suffix('\n')?;
    let body = body.strip_suffix('\r').unwrap_or(body);
    let backslashes = body.len() - body.trim_end_matches('\\').len();

    (backslashes % 2 == 1).then(|| body.len() - 1)
}

/// The here-documents a line asks for, as `(delimiter, strip_tabs)`: the words
/// after a `<<` or `<<-` outside quotes and comments, with their quotes removed.
/// A scan of the text, only to know which lines are bodies before the parser
/// runs (see `join_continuations`); the parser is what decides.
fn here_documents(line: &str) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    let mut chars = line.chars().peekable();
    let mut word_start = true;

    while let Some(c) = chars.next() {
        let at_word_start = mem::replace(&mut word_start, false);

        match c {
            '\\' => {
                chars.next();
            }
            '\'' => {
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                }
            }
            '"' | '`' => {
                while let Some(q) = chars.next() {
                    match q {
                        '\\' => {
                            chars.next();
                        }
                        q if q == c => break,
                        _ => {}
                    }
                }
            }
            '#' if at_word_start => break,
            ' ' | '\t' | ';' | '&' | '|' | '(' | ')' => word_start = true,
            '<' if chars.peek() == Some(&'<') => {
                chars.next();
                if chars.peek() == Some(&'<') {
                    // `<<<` is not a here-document.
                    chars.next();
                    continue;
                }
                let strip = chars.next_if_eq(&'-').is_some();
                while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}

                let mut delimiter = String::new();
                while let Some(c) = chars.next_if(|c| {
                    !matches!(
                        c,
                        ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
                    )
                }) {
                    match c {
                        '\\' => delimiter.extend(chars.next()),
                        '\'' | '"' => {
                            for q in chars.by_ref() {
                                if q == c {
                                    break;
                                }
                                delimiter.push(q);
                            }
                        }
                        c => delimiter.push(c),
                    }
                }
                found.push((delimiter, strip));
            }
            _ => {}
        }
    }

    found
}

/// Lines keep their newline: a continuation line ends with "\\\n" (or "\\\r\n").
/// Cut it and paste the next line on it. The lines of a here-document's body
/// are left as they are (§2.7.4: a `\` + newline in a quoted one is text, and
/// the expansion of an unquoted one removes it): they are found by a scan of
/// the line that asks for them (`here_documents`).
fn join_continuations(input: &[String]) -> Vec<String> {
    let mut lines = Vec::<String>::new();
    // The here-documents whose body is being copied, the first one reading.
    let mut pending: Vec<(String, bool)> = Vec::new();
    // The last line is a command line that a continuation can extend.
    let mut joinable = false;

    for line in input {
        if let Some((delimiter, strip_tabs)) = pending.first() {
            let text = if *strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            let text = text.strip_suffix('\n').unwrap_or(text);
            if text.strip_suffix('\r').unwrap_or(text) == delimiter {
                pending.remove(0);
            }
            lines.push(line.clone());
            joinable = false;
            continue;
        }

        let continued = lines.last_mut().filter(|_| joinable).and_then(|previous| {
            let cut = previous
                .strip_suffix("\\\n")
                .or_else(|| previous.strip_suffix("\\\r\n"))?
                .len();
            Some((previous, cut))
        });

        match continued {
            Some((previous, cut)) => {
                previous.truncate(cut);
                previous.push_str(line);
            }
            None => lines.push(line.clone()),
        }

        let last = lines.last().expect("a line was just pushed");
        joinable = true;
        if !last.ends_with("\\\n") && !last.ends_with("\\\r\n") {
            pending = here_documents(last);
        }
    }

    lines
}

#[derive(Debug)]
pub struct Executor {
    input: Input,
    input_buffer: Vec<String>,
    /// What the input is, for the diagnostics: stdin or a script.
    origin: Origin,
    /// How many lines of the input were read: the line number of the last one.
    lines_read: usize,
    shell: Shell,
    /// The jobs that got stopped or that run in the background, by job number.
    jobs: JobTable,
    /// The status of the last command substitution of the command being run
    /// (reset by `command`): the status of a command without a command name
    /// (`X=$(false)`, §2.9.1).
    cmdsub_status: Option<ExecStatus>,
    /// The loops running in this process, counted by [`LoopGuard`]: a
    /// `break n` goes at most this far, and does nothing outside a loop. A
    /// forked child keeps the count, so a `break` in `( )` inside a loop stops
    /// the subshell's list, like in dash.
    loop_depth: usize,
    /// The functions and dot scripts running in this process: what `return`
    /// can leave. A forked child keeps the count (`(return 3)` ends the
    /// subshell).
    return_depth: usize,
    /// How many of the contexts where `set -e` is ignored (§2.14 `set`) the
    /// running command is inside: the condition of an `if`/`elif`/`while`/
    /// `until`, a `!` pipeline, a command of an and-or list but the last. A
    /// function body or a subshell called from one is inside too, and a forked
    /// child keeps the count.
    errexit_ignored: usize,
    /// The pipe `SIGCHLD` writes to while an interactive shell with `set -b`
    /// waits for a line ([`Executor::wait_for_input`]), made the first time.
    notify_pipe: Option<(OwnedFd, OwnedFd)>,
    /// The end-of-file conditions in a row an interactive shell with
    /// `ignoreeof` has ignored.
    eof_count: usize,
    /// The status of an `exit` that happened where no status could carry it
    /// up: in a trap action run while the shell waits for input.
    exit_code: Option<i32>,
}

/// Where the shell reads its commands, a line at a time.
#[derive(Debug)]
enum Input {
    Stdin,
    /// A script, read whole when the shell starts; nothing for `-c`.
    Lines(std::vec::IntoIter<String>),
}

/// Where a command's stdout goes.
#[derive(Debug)]
enum Output {
    /// The shell's stdout.
    Inherit,
    /// A new pipe to the next command of the pipeline.
    Pipe,
    /// This fd (`$(...)`'s pipe).
    Fd(OwnedFd),
}

struct PipelineState {
    /// Input of the command: the output of the previous command of the pipeline.
    stdin: Option<OwnedFd>,
    stdout: Output,
    /// The pipeline has more than one command: each runs in a process of its own
    /// (POSIX §2.12), so built-ins and assignments must not touch the shell.
    in_pipeline: bool,
    /// The job gets the terminal (interactive only).
    is_foreground: bool,
    pipeline_pgid: Option<Pid>,
}

/// What a redirection does in the child.
#[derive(Debug, Clone, Copy)]
enum RedirectOp {
    /// `dup2(src, dst)`
    Dup {
        src: RawFd,
        dst: RawFd,
    },
    Close(RawFd),
}

/// A redirection after the expansion of its word: a file to open, an fd to
/// duplicate or to close.
#[derive(Debug, Clone)]
enum Redirection {
    File {
        fd: RawFd,
        kind: OpenKind,
        path: String,
        /// `set -C` was on when the redirection was expanded: `>` may not
        /// overwrite an existing regular file.
        noclobber: bool,
        /// Where its word is, for the diagnostic of a file that can't be
        /// opened.
        span: Span,
    },
    /// `fd>&src`, `fd<&src`
    Dup { fd: RawFd, src: RawFd, span: Span },
    /// `fd<<word`: the expanded body, which the command reads from `fd`.
    Here { fd: RawFd, body: String, span: Span },
    /// `fd>&-`, `fd<&-`
    Close { fd: RawFd },
}

/// A simple command after the expansion of its words.
#[derive(Debug, Clone)]
struct SimpleCommand {
    program: String,
    /// Where the word that gave `program` is: what "command not found" marks.
    name_span: Span,
    /// Where the whole command is: what a built-in's error marks.
    span: Span,
    arguments: Vec<String>,
    redirections: Vec<Redirection>,
    /// The `VAR=x` prefixes: name and expanded value.
    envs: Vec<(String, String)>,
    /// Where each of `envs` is, in the same order.
    env_spans: Vec<Span>,
    /// The built-in the command name names, if any.
    builtin: Option<BuiltinDef>,
    /// The function the command name names, if any (never with a `builtin`:
    /// §2.9.1 puts the functions between the special and the regular
    /// built-ins).
    function: Option<Rc<Function>>,
    /// Run by `command` (§2.9.1): no function was looked at and a special
    /// built-in has lost its special properties.
    plain: bool,
    /// `command -p`: the program is searched in the default `PATH`.
    default_path: bool,
    /// Where the program is, when it was searched in `PATH` (`resolve`).
    resolved: Option<PathBuf>,
}

/// Prepares the redirections of a command in the parent: opens the files and
/// checks the fds, so that errors are reported before spawning.
#[derive(Debug, Default)]
struct RedirectController {
    /// Files opened for the redirections. Dropped, and so closed in the parent,
    /// once the child is spawned.
    files: Vec<OwnedFd>,
    /// The redirections in the order they are written, which is the order they
    /// are applied in: `2>&1 >file` and `>file 2>&1` differ.
    ops: Vec<RedirectOp>,
    /// Fds opened (`true`) or closed (`false`) by the redirections seen so far.
    redirected: HashMap<RawFd, bool>,
    /// Above every fd the redirections name: the fds the shell creates for them
    /// (the opened files, the saved copies) go here, so that they never take a
    /// number the user wrote.
    floor: RawFd,
    /// The shell's own fds (the terminal copy): `n>&m` can't reach them.
    internal: Vec<RawFd>,
}

#[derive(Debug)]
struct RedirectionApplyer {
    ops: Vec<RedirectOp>,
}

/// Outcome of starting a command of a pipeline.
#[derive(Debug)]
enum CommandRun {
    /// A child process, to be waited as part of the job.
    Spawned(Spawned),
    /// The command finished without a process: it ran in the shell (an
    /// assignment, a built-in, a compound command; its status can be a jump),
    /// or it could not be started (the error is already printed).
    Done(ExecStatus),
}

/// What `schedule_pipeline` started.
#[derive(Debug)]
enum Scheduled {
    /// Processes to wait for.
    Job(Job),
    /// One command that ran in the shell: nothing to wait for, and its status
    /// can be a jump.
    Done(ExecStatus),
}

/// A loop running in this process: `loop_depth` counts it while the guard
/// lives, and goes down again however the loop ends. The loop runs its body
/// through it (it derefs to the executor).
struct LoopGuard<'e> {
    executor: &'e mut Executor,
}

/// A spawned command and the process group it ended up in.
#[derive(Debug)]
struct Spawned {
    pid: Pid,
    pgid: Pid,
    /// Read end of the pipe the command writes to, inside a pipeline.
    stdout: Option<OwnedFd>,
}

/// What a forked shell runs, which decides how it treats the terminal and the
/// signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpawnType {
    /// `( list )`: part of the job it belongs to, like a command. It gets the
    /// default signals, so Ctrl-C and Ctrl-Z act on it as well.
    Subshell,
    /// `$(list)`: not a job. It stays in the shell's process group (which owns
    /// the terminal) and can't be stopped from the keyboard: SIGTSTP, SIGTTIN
    /// and SIGTTOU stay ignored, for the commands it runs too, like in bash and
    /// dash. A stopped command substitution would hang the shell, which reads
    /// all of its output before waiting for it. Ctrl-C still interrupts it.
    CmdSub,
    /// `list &`: never takes the terminal. Without job control it ignores
    /// SIGINT and SIGQUIT and reads from /dev/null (POSIX).
    Async,
}

/// `/dev/null`, the input of a command that must not read the shell's.
fn dev_null() -> Option<OwnedFd> {
    File::open("/dev/null").map(OwnedFd::from).ok()
}

#[derive(Clone)]
struct ApplyerPtr(*const RedirectionApplyer);

unsafe impl Send for ApplyerPtr {}
unsafe impl Sync for ApplyerPtr {}

impl RedirectController {
    /// Add a redirection; its error is about its word.
    fn add_redirect(&mut self, redirect: &Redirection) -> Result<(), Error> {
        match redirect {
            Redirection::File {
                fd,
                kind,
                path,
                noclobber,
                span,
            } => {
                let file = self
                    .open(*kind, path, *noclobber)
                    .map_err(|e| Error::from(e).at(*span, ""))?;
                let dst = *fd;

                self.ops.push(RedirectOp::Dup {
                    src: file.as_raw_fd(),
                    dst,
                });
                self.files.push(file);
                self.redirected.insert(dst, true);
            }
            &Redirection::Dup { fd, src, span } => {
                // Either opened by an earlier redirection of this command, or
                // inherited from the shell, but not one of the shell's own fds.
                // The opened files are above `floor`, so `src` can't be one of them.
                let is_open = self
                    .redirected
                    .get(&src)
                    .copied()
                    .unwrap_or_else(|| nix::is_valid_fd(src) && !self.internal.contains(&src));
                if !is_open {
                    return Err(Error::from(RedirectError::BadFd(src))
                        .at(span, "not an open file descriptor"));
                }

                self.ops.push(RedirectOp::Dup { src, dst: fd });
                self.redirected.insert(fd, true);
            }
            Redirection::Here { fd, body, span } => {
                let file = self
                    .here_document(body)
                    .map_err(|e| Error::from(e).at(*span, ""))?;
                let dst = *fd;

                self.ops.push(RedirectOp::Dup {
                    src: file.as_raw_fd(),
                    dst,
                });
                self.files.push(file);
                self.redirected.insert(dst, true);
            }
            &Redirection::Close { fd } => {
                self.ops.push(RedirectOp::Close(fd));
                self.redirected.insert(fd, false);
            }
        }

        Ok(())
    }

    /// Open the file of a redirection. With `noclobber` (`set -C`, §2.7.2) `>`
    /// creates the file exclusively (`O_EXCL`), so it fails when something
    /// exists there; like dash and bash an existing file that is not a regular
    /// one (`/dev/null`, a fifo) is opened without truncating it. `>|` and
    /// `>>` are not affected.
    fn open(&self, kind: OpenKind, path: &str, noclobber: bool) -> Result<OwnedFd, RedirectError> {
        let mut options = File::options();

        match kind {
            OpenKind::Read => options.read(true),
            OpenKind::Replace if noclobber => {
                let special = fs::metadata(path).is_ok_and(|meta| !meta.is_file());
                if special {
                    options.write(true)
                } else {
                    options.create_new(true).write(true)
                }
            }
            OpenKind::Replace | OpenKind::Clobber => {
                options.create(true).write(true).truncate(true)
            }
            OpenKind::Append => options.create(true).append(true),
            OpenKind::Rw => options.create(true).read(true).write(true),
        };
        // rw-rw-r--, before the umask
        options.mode(0o664);

        let filename = path.to_string();
        let file = match options.open(&filename) {
            Ok(file) => file,
            Err(err) => return Err(RedirectError::Open { filename, err }),
        };

        self.above_floor(file.into())
            .map_err(|err| RedirectError::Open { filename, err })
    }

    /// Keep a file off every fd the command names: a later redirection could
    /// replace it before it is dup'd (`10>&1 11>a`, `4>a 3>b`). The fd is kept
    /// when it is already above them. The copy is close-on-exec like the
    /// original, only the dup2'd fds reach the program.
    fn above_floor(&self, file: OwnedFd) -> io::Result<OwnedFd> {
        if file.as_raw_fd() >= self.floor {
            return Ok(file);
        }

        let fd = nix::dup_cloexec(file.as_raw_fd(), self.floor)?;
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// The fd a command reads the body of a here-document from (§2.7.4), at
    /// its start. The shell writes the body itself, before the command runs,
    /// so it must not wait for a reader: a body that fits the pipe (`PIPE_BUF`,
    /// 4096 bytes, which POSIX guarantees a pipe holds) goes through one; a
    /// bigger one is written to a temporary file, unlinked at once, and
    /// rewound. dash writes a bigger body from a forked process; the file
    /// needs no process to reap, and no `SIGPIPE` if the command doesn't read
    /// it all.
    fn here_document(&self, body: &str) -> Result<OwnedFd, RedirectError> {
        let fail = RedirectError::HereDocument;

        let file = if body.len() <= libc::PIPE_BUF {
            let (read, write) = nix::pipe_cloexec().map_err(fail)?;
            File::from(write).write_all(body.as_bytes()).map_err(fail)?;
            read
        } else {
            let mut file = nix::temp_file().map_err(fail)?;
            file.write_all(body.as_bytes()).map_err(fail)?;
            file.rewind().map_err(fail)?;
            file.into()
        };

        self.above_floor(file).map_err(fail)
    }

    fn get_applyer(&self) -> RedirectionApplyer {
        RedirectionApplyer {
            ops: self.ops.clone(),
        }
    }

    fn add_redirects(&mut self, redirections: &[Redirection]) -> Result<(), Error> {
        for redirect in redirections {
            self.add_redirect(redirect)?;
        }

        Ok(())
    }

    /// `internal` are the shell's own fds ([`Shell::internal_fds`]).
    fn from_redirects(redirections: &[Redirection], internal: &[RawFd]) -> Result<Self, Error> {
        let highest = redirections
            .iter()
            .flat_map(Self::named_fds)
            .fold(libc::STDERR_FILENO, RawFd::max);

        let mut controller = Self {
            floor: highest + 1,
            internal: internal.to_vec(),
            ..Self::default()
        };
        controller.add_redirects(redirections)?;
        Ok(controller)
    }

    /// The fds a redirection names: its target, and the source of `n>&m`.
    fn named_fds(redirect: &Redirection) -> impl Iterator<Item = RawFd> {
        let (target, source) = match *redirect {
            Redirection::File { fd, .. } => (fd, None),
            Redirection::Dup { fd, src, .. } => (fd, Some(src)),
            Redirection::Here { fd, .. } => (fd, None),
            Redirection::Close { fd } => (fd, None),
        };

        iter::once(target).chain(source)
    }
}

impl Input {
    /// A script file, read whole. The error is the message and the exit
    /// status: 127 when it doesn't exist (sh, "Exit Status"), 126 otherwise.
    fn script(path: &Path) -> Result<Self, Error> {
        // TODO: this is completely wrong, a file cannot be read whole, but one line at the time,
        // this will prevenet enermous memory usages in case the file is too long. Find another
        // solution later
        let shown = path.display();
        let bytes = fs::read(path).map_err(|e| {
            let code = if e.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            };
            Error::new(code, format!("{shown}: {}", nix::error_message(&e)))
        })?;
        let text = String::from_utf8(bytes)
            .map_err(|_| Error::new(126, format!("{shown}: cannot execute binary file")))?;

        let lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
        Ok(Self::Lines(lines.into_iter()))
    }

    /// The next line, with its newline; `None` at the end. From the standard
    /// input it takes no byte past the newline (`nix::read_line`), so a command
    /// that reads the input (`read`, `head -n1`) sees the rest, and `exec <file`
    /// moves the commands to the file (sh, INPUT FILES).
    fn read_line(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::Stdin => nix::read_line(libc::STDIN_FILENO),
            Self::Lines(lines) => Ok(lines.next()),
        }
    }
}

impl RedirectionApplyer {
    /// Runs in the child, between fork and exec: async-signal-safe calls only.
    fn apply(&self) -> io::Result<()> {
        for op in &self.ops {
            match *op {
                // dup2 does nothing when the fds are the same, and the fd would
                // keep its close-on-exec flag.
                RedirectOp::Dup { src, dst } if src == dst => nix::set_cloexec(src, false)?,
                RedirectOp::Dup { src, dst } => {
                    dup2_raw(src, dst)?;
                }
                // Closing an fd that is not open is not an error (`3>&-`).
                RedirectOp::Close(fd) => match close(fd) {
                    Err(e) if e.raw_os_error() == Some(libc::EBADF) => {}
                    res => res?,
                },
            }
        }

        Ok(())
    }
}

impl ApplyerPtr {
    unsafe fn apply(&self) -> io::Result<()> {
        unsafe { (*self.0).apply() }
    }
}

/// Redirections applied to the shell process itself, for a built-in that runs in
/// the shell. Dropping the guard undoes them.
#[must_use]
struct RedirectGuard {
    /// Each redirected fd with a copy of what it was, `None` when it was closed.
    saved: Vec<(RawFd, Option<OwnedFd>)>,
}

impl RedirectGuard {
    /// Nothing applied: the redirections are already in place (the forked child
    /// of a pipeline command).
    fn none() -> Self {
        Self { saved: Vec::new() }
    }

    /// Open `redirections` and apply them to the shell, until the guard is
    /// dropped. The files opened are closed once applied.
    fn open(redirections: &[Redirection], shell: &mut Shell) -> Result<Self, Error> {
        let controller = RedirectController::from_redirects(redirections, &shell.internal_fds())?;
        Self::apply(&controller, shell).map_err(|e| RedirectError::Apply(e).into())
    }

    fn apply(redirections: &RedirectController, shell: &mut Shell) -> io::Result<Self> {
        // What is still buffered belongs to the old stdout.
        let _ = io::stdout().flush();

        let floor = redirections.floor;
        let targets: Vec<RawFd> = redirections.redirected.keys().copied().collect();

        // The shell's copy of the terminal must survive (`exec 10>log`): move it
        // out of the way, for good, it is the shell's own fd anyway.
        if shell.internal_fds().contains(&shell.terminal) && targets.contains(&shell.terminal) {
            let moved = nix::dup_cloexec(shell.terminal, floor)?;
            close(shell.terminal)?;
            shell.terminal = moved;
        }

        // If anything below fails the guard is dropped, and puts back what was
        // already replaced.
        let mut guard = Self::none();
        for fd in targets {
            let copy = if nix::is_valid_fd(fd) {
                let copy = nix::dup_cloexec(fd, floor)?;
                Some(unsafe { OwnedFd::from_raw_fd(copy) })
            } else {
                None
            };
            guard.saved.push((fd, copy));
        }

        redirections.get_applyer().apply()?;

        Ok(guard)
    }

    /// Keep the redirections (`exec` without a command): only the copies go.
    fn keep(mut self) {
        self.saved.clear();
    }
}

impl Drop for RedirectGuard {
    /// Put the fds back as they were. Nothing more can be done when it fails.
    fn drop(&mut self) {
        // Output written while redirected goes where it was meant to.
        let _ = io::stdout().flush();

        for (fd, copy) in self.saved.drain(..) {
            let _ = match copy {
                Some(copy) => dup2_raw(copy.as_raw_fd(), fd).map(drop),
                None => close(fd),
            };
        }
    }
}

impl Deref for LoopGuard<'_> {
    type Target = Executor;

    fn deref(&self) -> &Executor {
        self.executor
    }
}

impl DerefMut for LoopGuard<'_> {
    fn deref_mut(&mut self) -> &mut Executor {
        self.executor
    }
}

impl Drop for LoopGuard<'_> {
    fn drop(&mut self) {
        self.executor.loop_depth -= 1;
    }
}

impl SimpleCommand {
    /// The error of a readonly variable among the prefixes, marked there.
    fn readonly_prefix(&self, e: ReadonlyError) -> Error {
        let span = self
            .envs
            .iter()
            .zip(&self.env_spans)
            .find(|((name, _), _)| *name == e.name)
            .map(|(_, &span)| span);
        Error::from(e).at(span, "readonly")
    }
}

impl Executor {
    /// Run the shell as invoked: a script, a `-c` string or the standard input,
    /// to the end. The result is the shell's exit status, the one of its last
    /// command (`$?`).
    pub fn start(invocation: Invocation, diagnostics: &Diagnostics) -> i32 {
        let (input, command, origin) = match invocation.source {
            Source::Stdin => (Input::Stdin, None, Origin::Stdin),
            Source::Command(command) => (
                Input::Lines(Vec::new().into_iter()),
                Some(command),
                Origin::CommandString,
            ),
            Source::Script(path) => match Input::script(&path) {
                Ok(input) => (input, None, Origin::Script(path)),
                Err(error) => {
                    diagnostics.eprint(&error);
                    return error.status();
                }
            },
        };
        let may_be_interactive = matches!(input, Input::Stdin);

        let mut executor = Self {
            input,
            input_buffer: Vec::new(),
            origin,
            lines_read: 0,
            shell: Shell::new(
                may_be_interactive,
                invocation.interactive,
                invocation.name,
                invocation.positional,
            ),
            jobs: JobTable::default(),
            cmdsub_status: None,
            loop_depth: 0,
            return_depth: 0,
            errexit_ignored: 0,
            notify_pipe: None,
            eof_count: 0,
            exit_code: None,
        };

        // A `-m` without a terminal is a warning, like in dash: the option stays
        // off and the shell goes on.
        for (opt, on) in invocation.options {
            if let Err(message) = executor.shell.set_option(opt, on) {
                executor.shell.diagnostics.eprint(&Error::from(message));
            }
        }

        // `HISTFILE`: the history of the earlier sessions.
        if executor.shell.is_interactive
            && let Some(path) = executor.shell.env.get("HISTFILE").filter(|p| !p.is_empty())
        {
            let size = executor
                .shell
                .env
                .get("HISTSIZE")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(crate::history::History::DEFAULT_SIZE);
            executor
                .shell
                .history
                .load(std::path::Path::new(path), size);
        }

        match command {
            // The whole string at once, so a quote can span its lines.
            Some(command) => {
                executor.echo_input(&command);
                match executor.run_str(&command, Origin::CommandString) {
                    ExecStatus::Exit(code) => executor.exit_code = Some(code),
                    status => executor.shell.last_status = status.code(),
                }
            }
            None => executor.run(),
        }

        // The end of the input, or an `exit`: the status of the last command
        // (`$?`), or the one of the `exit`.
        let status = executor.exit_code.unwrap_or(executor.shell.last_status);
        if executor.shell.is_interactive
            && let Some(path) = executor.shell.env.get("HISTFILE").filter(|p| !p.is_empty())
        {
            let path = std::path::PathBuf::from(path);
            let _ = executor.shell.history.save(&path);
        }
        executor.finish(ExecStatus::Exited(status))
    }

    /// The end of a process that ran shell code (the shell, or a forked
    /// child): the EXIT trap runs, set in this process (a subshell resets the
    /// traps, §2.12), with `$?` the status that is leaving. The code is the
    /// one of `status` (an `exit`, a failed `set -e` command, a fatal error),
    /// or the one of an `exit` in the trap. The trap runs once: it is taken
    /// out, so an `exit` in it doesn't run it again.
    fn finish(&mut self, status: ExecStatus) -> i32 {
        let mut code = status.code();

        if let Some(TrapAction::Command(action)) = self.shell.traps.remove(&TrapCondition::Exit) {
            self.shell.last_status = code;

            if let ExecStatus::Exit(exit) = self.run_str(&action, Origin::Trap) {
                code = exit;
            }
        }

        let _ = io::stdout().flush();
        code
    }

    /// Run the commands trapped on the signals that arrived since the last
    /// time (§2.11, §2.14 `trap`): between commands, after a foreground job
    /// returns and while the shell waits for input. `$?` is the same after
    /// each action as before it. A signal without a command trap (the
    /// `SIGCHLD` of `set -b`) is dropped. An `exit` or `return` in an action
    /// is the status of the result (`Some`), which the caller carries up. Gives
    /// also how many actions ran.
    fn run_traps(&mut self) -> (usize, Option<ExecStatus>) {
        let mut ran = 0;

        for sig in nix::take_pending() {
            let Some(TrapAction::Command(action)) =
                self.shell.traps.get(&TrapCondition::Signal(sig)).cloned()
            else {
                continue;
            };

            ran += 1;
            let status = self.shell.last_status;
            if let done @ (ExecStatus::Exit(_) | ExecStatus::Return(_)) =
                self.run_str(&action, Origin::Trap)
            {
                return (ran, Some(done));
            }
            self.shell.last_status = status;
        }

        (ran, None)
    }

    /// Run a built-in in the current process: the shell, or the child a pipeline
    /// command runs in. Its redirections are in place while `redirections`
    /// lives: they are undone when the built-in is done, unless `exec` keeps them.
    fn run_builtin(
        &mut self,
        cmd: &SimpleCommand,
        def: BuiltinDef,
        redirections: RedirectGuard,
    ) -> ExecStatus {
        let args: Vec<&str> = iter::once(cmd.program.as_str())
            .chain(cmd.arguments.iter().map(String::as_str))
            .collect();

        // The `VAR=x` prefixes (§2.9.1), assigned once the redirections are in
        // place: a failed redirection leaves the variables untouched. A special
        // built-in's stay in the shell (keeping the attributes of an existing
        // variable); a regular built-in's are exported while it runs. A readonly
        // one is an error, and the built-in doesn't run.
        let assignments = cmd
            .envs
            .iter()
            .map(|(name, value)| (name.as_str(), value.clone()));
        // `command` takes the special properties away (§2.9.1).
        let kind = if cmd.plain { Kind::Regular } else { def.kind };
        let temporary = match kind {
            Kind::Special => {
                for (name, value) in assignments {
                    if let Err(e) = self.shell.env.assign(name, value) {
                        return self.handle(cmd.readonly_prefix(e), false);
                    }
                }
                Vec::new()
            }
            Kind::Regular => assignments.collect(),
        };

        // Not `io::stdin()`: its buffer may hold script lines the REPL read ahead.
        let mut stdin = nix::FdReader(libc::STDIN_FILENO);
        let mut stdout = io::stdout();
        let mut stderr = io::stderr();

        // The prefixes are restored when the guard drops, before the result
        // is carried out: the shell code of `eval` doesn't see a regular
        // built-in's prefixes.
        let result = match self.shell.set_temporarily(temporary) {
            Ok(mut shell) => Ok(builtin::run(
                def.run,
                Builtin {
                    stdin: &mut stdin,
                    stdout: &mut stdout,
                    stderr: &mut stderr,
                    args: &args,
                    shell: &mut shell,
                    jobs: &mut self.jobs,
                    span: Some(cmd.span),
                },
            )),
            Err(e) => Err(e),
        };
        let result = match result {
            Ok(result) => result,
            Err(e) => return self.handle(cmd.readonly_prefix(e), false),
        };

        // What failed is an error of this utility, a special built-in's unless
        // `command` ran it. `builtin::run` already reported it.
        let special = kind == Kind::Special;
        match result {
            Err(error) => self.carry_out(&error.in_utility(special), false),
            Ok(Status::Exited(code)) => ExecStatus::Exited(code),
            // `fg` on a job that was killed by SIGINT or stopped again: like a
            // foreground job, it stops the lists and loops around it.
            Ok(Status::Signaled(sig)) => ExecStatus::Signaled(sig),
            Ok(Status::Stopped(sig)) => ExecStatus::Stopped(sig),
            Ok(Status::Eval(program)) => match self.execute_str(&program, Origin::Eval) {
                // `eval` of something that can't be parsed: an error of `eval`.
                Err(error) => self.handle(error.in_utility(special), false),
                // A jump in it goes on to its loop (`eval break`).
                Ok(status) => status,
            },
            Ok(Status::Exec(argv)) => {
                let has_command = !argv.is_empty();
                // `exec` returns from a command only when it could not run it:
                // "exec shall not return to the shell", so a non-interactive one
                // exits with its status (127, 126).
                match self.exec(&cmd.envs, &argv, redirections) {
                    Ok(status) => status,
                    Err(error) => {
                        debug_assert!(has_command);
                        self.handle(error.in_utility(special), false)
                    }
                }
            }
            // Leave the current process (the shell itself, or the forked child of
            // a pipeline command, a subshell, `&` or `$(...)`): a status that
            // unwinds to its top, where the EXIT trap runs.
            Ok(Status::Exit(code)) => ExecStatus::Exit(code),
            Ok(Status::Break(n)) => self.jump(LoopControl::Break(n)),
            Ok(Status::Continue(n)) => self.jump(LoopControl::Continue(n)),
            Ok(Status::Return(code)) => self.return_from(code),
            Ok(Status::Source(path, program)) => {
                match self.run_scope(|executor| executor.execute_str(&program, Origin::Dot(path))) {
                    // Like `eval`: an error of `.`.
                    Err(error) => self.handle(error.in_utility(special), false),
                    Ok(status) => Self::leave_scope(status),
                }
            }
        }
    }

    /// The state the consequence of an error depends on (`Error::outcome`);
    /// `in_child` for a command of a pipeline of more than one command.
    fn scope(&self, in_child: bool) -> Scope {
        Scope {
            interactive: self.shell.is_interactive,
            in_child,
        }
    }

    /// An error that stopped a command: the one place where it is reported and
    /// its consequence carried out. §2.8.1 decides (the table is in
    /// `crate::error`): the error exits the shell (the status `Exit` unwinds to
    /// the top, which runs the EXIT trap), or only gives the command its status.
    /// A forked child is never interactive, so there it ends the child and the
    /// shell that started it goes on.
    fn handle(&self, error: Error, in_child: bool) -> ExecStatus {
        self.shell.diagnostics.eprint(&error);
        Self::outcome(&error, self.scope(in_child))
    }

    /// The consequence of an error that is already reported (a built-in
    /// reports its own, on its stderr).
    fn carry_out(&self, error: &Error, in_child: bool) -> ExecStatus {
        Self::outcome(error, self.scope(in_child))
    }

    fn outcome(error: &Error, scope: Scope) -> ExecStatus {
        let outcome = error.outcome(scope);
        if outcome.exit {
            ExecStatus::Exit(outcome.status)
        } else {
            ExecStatus::Exited(outcome.status)
        }
    }

    /// An error stopped a command before it ran (an expansion, an assignment or
    /// a redirection): [`handle`](Self::handle) as the result of the command.
    fn command_error(&self, error: Error, in_child: bool) -> CommandRun {
        CommandRun::Done(self.handle(error, in_child))
    }

    /// Spawn an external command. When it cannot be spawned the error is reported
    /// and the command's status is returned instead.
    fn simple_command(&self, cmd: &SimpleCommand, state: PipelineState) -> CommandRun {
        let redirect_controller =
            match RedirectController::from_redirects(&cmd.redirections, &self.shell.internal_fds())
            {
                Ok(controller) => controller,
                Err(e) => return self.command_error(e, state.in_pipeline),
            };

        // `command -p` doesn't look at the `PATH` of the shell.
        if cmd.default_path && cmd.resolved.is_none() && !cmd.program.contains('/') {
            let missing = io::Error::from(io::ErrorKind::NotFound);
            return self.command_error(
                Error::spawn(&cmd.program, &missing).at(cmd.name_span, ""),
                false,
            );
        }

        let program = cmd.resolved.as_deref().unwrap_or(Path::new(&cmd.program));
        let mut command = process::Command::new(program);
        // The program knows itself by the name it was run with.
        command.arg0(&cmd.program);
        command.args(&cmd.arguments);

        self.set_command_env(&mut command, &cmd.envs);

        // An interactive shell puts every job in its own process group, the first
        // command of the pipeline becomes the leader (0 = use its own pid).
        // `spawn()` returns only after the child exec'd, so the group is already
        // set when the parent continues: no setpgid race with the child.
        if self.shell.ignores_job_signals() {
            let job_control = self.shell.job_control();
            if job_control {
                command.process_group(state.pipeline_pgid.map_or(0, Pid::as_raw));
            }

            let terminal = self.shell.terminal;
            let is_foreground = state.is_foreground && job_control;
            // The signals the program gets back as default: not the ones the
            // user ignores (`trap '' INT`), which stay ignored across exec.
            let defaults: Vec<Signal> = JOB_CONTROL_SIGNALS
                .into_iter()
                .filter(|&sig| !self.shell.keeps_ignored(sig))
                .collect();

            // Registered before the redirections, which could replace the fds.
            // SAFETY: only async-signal-safe syscalls, no allocations.
            unsafe {
                command.pre_exec(move || {
                    // std calls setpgid for `process_group` before running the
                    // closures, so the child is already in the job's group. The
                    // terminal is taken here, before exec: once exec'd the program
                    // could read it before the parent hands it over, and would get
                    // stopped by SIGTTIN. SIGTTOU is still ignored, which lets a
                    // background group call tcsetpgrp.
                    if is_foreground {
                        nix::tcsetpgrp(terminal, nix::getpgrp())?;
                    }

                    // Ignored signals stay ignored across exec: undo the shell's.
                    for &sig in &defaults {
                        nix::signal(sig, SigHandler::Default)?;
                    }

                    Ok(())
                });
            }
        }

        if let Some(stdin) = state.stdin {
            command.stdin(Stdio::from(stdin));
        }

        match state.stdout {
            Output::Inherit => {}
            // We use this to chain the processes in a pipeline
            Output::Pipe => {
                command.stdout(Stdio::piped());
            }
            Output::Fd(fd) => {
                command.stdout(Stdio::from(fd));
            }
        }

        let applyer = Box::new(redirect_controller.get_applyer());

        let applyer_ptr = ApplyerPtr(Box::into_raw(applyer));
        let ptr_clone = applyer_ptr.clone();

        unsafe {
            command.pre_exec(move || {
                ptr_clone.apply()?;
                Ok(())
            });
        }

        let spawn_result = command.spawn();

        unsafe {
            // I am sure that leaked_applyer can be freed now because the fork
            // has been called and there is no need to wait for the closure
            // because it will execute in the child context.
            drop(Box::from_raw(applyer_ptr.0 as *mut RedirectionApplyer));
        }

        // The child has its own copies of the files now.
        drop(redirect_controller);

        let mut child = match spawn_result {
            Ok(child) => child,
            Err(e) => {
                return self
                    .command_error(Error::spawn(&cmd.program, &e).at(cmd.name_span, ""), false);
            }
        };
        let pid = Pid::from_raw(child.id() as i32);

        // A non-interactive shell does no job control: the children stay in the
        // shell's process group. Otherwise the first child of the pipeline leads
        // the group with its pid.
        let pgid = if self.shell.job_control() {
            state.pipeline_pgid.unwrap_or(pid)
        } else {
            self.shell.pgid
        };

        // Dropping the `Child` neither waits nor kills: the job reaps it by pid.
        CommandRun::Spawned(Spawned {
            pid,
            pgid,
            stdout: child.stdout.take().map(OwnedFd::from),
        })
    }

    /// The environment of a program: the exported shell variables plus the
    /// command's `VAR=x` prefixes. `env` keeps the last value of a key, so a prefix
    /// overrides a shell variable and the last prefix wins. The program is looked up
    /// in this `PATH`.
    fn set_command_env(&self, command: &mut process::Command, assignments: &[(String, String)]) {
        command.env_clear();
        command.envs(self.shell.env.exported());
        command.envs(assignments.iter().map(|(name, value)| (name, value)));
    }

    /// `exec`: without a command, keep the redirections in the current process;
    /// otherwise replace the process with the command. Returns only when the
    /// command could not be run (the error, to report), after putting the process back as it was. In a
    /// forked child (a pipeline command) this affects only the child.
    fn exec(
        &self,
        envs: &[(String, String)],
        argv: &[String],
        redirections: RedirectGuard,
    ) -> Result<ExecStatus, Error> {
        // TODO: review the code flow
        let Some((program, arguments)) = argv.split_first() else {
            redirections.keep();
            return Ok(ExecStatus::SUCCESS);
        };

        // What the shell already wrote goes where it was meant to.
        let _ = io::stdout().flush();

        let mut command = process::Command::new(program);
        command.args(arguments);
        self.set_command_env(&mut command, envs);

        // The program gets the default handling of the signals the shell ignores,
        // it keeps the shell's process group and terminal.
        self.set_job_control_signals(SigHandler::Default);

        let err = command.exec();

        self.set_job_control_signals(SigHandler::Ignore);
        // Put the fds back before reporting.
        drop(redirections);

        Err(Error::spawn(program, &err))
    }

    /// Set the handling of the signals an interactive shell ignores.
    fn set_job_control_signals(&self, handler: SigHandler) {
        // TODO: review how this is used, check if the signlas can be used as rust struct
        if !self.shell.ignores_job_signals() {
            return;
        }

        for sig in JOB_CONTROL_SIGNALS {
            if let Err(e) = nix::signal(sig, handler) {
                eprintln!("signal({sig:?}): {e}");
            }
        }
    }

    /// Fork a shell that runs `body` (shell code, not a program) and exits with
    /// its status: a subshell, an async list, a command substitution.
    ///
    /// The child is a copy of the shell, so whatever `body` changes (variables,
    /// later the cwd) stays in the child. It runs without job control: its
    /// commands stay in its process group and it never touches the terminal.
    fn fork_child(
        &mut self,
        spawn_type: SpawnType,
        state: PipelineState,
        redirections: &[Redirection],
        body: impl FnOnce(&mut Self) -> ExecStatus,
    ) -> CommandRun {
        // TODO: check again if this function can be simplified in the future, maybe using more
        // idiomatinc rust and wrapping the libc calls to rust structs
        let PipelineState {
            stdin,
            stdout,
            in_pipeline,
            is_foreground,
            pipeline_pgid,
        } = state;

        let redirect_controller =
            match RedirectController::from_redirects(redirections, &self.shell.internal_fds()) {
                Ok(controller) => controller,
                Err(e) => return self.command_error(e, in_pipeline),
            };

        // Inside a pipeline the child writes to a new pipe, whose read end is the
        // input of the next command.
        let (next_stdin, stdout) = match stdout {
            Output::Inherit => (None, None),
            Output::Pipe => match io::pipe() {
                Ok((reader, writer)) => (Some(OwnedFd::from(reader)), Some(OwnedFd::from(writer))),
                Err(e) => {
                    self.shell.diagnostics.eprint(&Error::system("pipe", &e));
                    return CommandRun::Done(ExecStatus::FAILURE);
                }
            },
            Output::Fd(fd) => (None, Some(fd)),
        };

        // Anything still buffered would be written by both processes.
        let _ = io::stdout().flush();

        // SAFETY: the shell is single-threaded, see `nix::fork`.
        let pid = match unsafe { nix::fork() } {
            Ok(ForkResult::Child) => {
                // The read end belongs to the next command.
                drop(next_stdin);
                self.enter_child(
                    spawn_type,
                    is_foreground,
                    pipeline_pgid,
                    stdin,
                    stdout,
                    redirect_controller,
                );

                // The child must never get back to the caller: it would go on
                // running the parent's code (and read its input).
                let status = panic::catch_unwind(AssertUnwindSafe(|| body(self)))
                    .unwrap_or(ExecStatus::FAILURE);

                // The EXIT trap set in the child, if any.
                let code =
                    panic::catch_unwind(AssertUnwindSafe(|| self.finish(status))).unwrap_or(1);

                let _ = io::stdout().flush();
                nix::_exit(code);
            }
            Ok(ForkResult::Parent(pid)) => pid,
            Err(e) => {
                self.shell.diagnostics.eprint(&Error::system("fork", &e));
                return CommandRun::Done(ExecStatus::FAILURE);
            }
        };

        // The parent's copies of `stdin`, `stdout` and the redirected files are
        // closed when they go out of scope: only the child needs them.

        let pgid = if self.shell.job_control() && spawn_type != SpawnType::CmdSub {
            let pgid = pipeline_pgid.unwrap_or(pid);

            // Unlike `Command::spawn`, `fork` returns before the child ran: it may
            // not be in its group yet. Both sides set it (GNU libc manual).
            match nix::setpgid(pid, pgid) {
                // The child already exited: it set its group itself.
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                Err(e) => self.shell.diagnostics.eprint(&Error::system(
                    format!("setpgid({}, {})", pid.as_raw(), pgid.as_raw()),
                    &e,
                )),
                Ok(()) => {}
            }

            if is_foreground
                && spawn_type != SpawnType::Async
                && let Err(e) = nix::tcsetpgrp(self.shell.terminal, pgid)
            {
                self.shell
                    .diagnostics
                    .eprint(&Error::system(format!("tcsetpgrp({})", pgid.as_raw()), &e));
            }

            pgid
        } else {
            self.shell.pgid
        };

        CommandRun::Spawned(Spawned {
            pid,
            pgid,
            stdout: next_stdin,
        })
    }

    /// Set up a forked child before it runs its shell code.
    fn enter_child(
        &mut self,
        spawn_type: SpawnType,
        is_foreground: bool,
        pipeline_pgid: Option<Pid>,
        stdin: Option<OwnedFd>,
        stdout: Option<OwnedFd>,
        redirect_controller: RedirectController,
    ) {
        // A subshell resets the traps that are not ignored (§2.12): the
        // signals the parent caught get their default disposition (or the
        // shell's own for the job-control ones, settled below), the ignored
        // ones stay ignored, and the signals the parent caught but didn't
        // handle yet are not the child's.
        self.shell.reset_traps();
        nix::clear_pending();
        nix::set_wake_fd(None);

        // TODO: what is this mess?
        if self.shell.ignores_job_signals() && spawn_type == SpawnType::CmdSub {
            // In the shell's group, with the job-control signals still ignored.
            for sig in [Signal::SIGINT, Signal::SIGQUIT] {
                if !self.shell.keeps_ignored(sig) {
                    let _ = nix::signal(sig, SigHandler::Default);
                }
            }
        } else if self.shell.ignores_job_signals() {
            // Same as a command's `pre_exec`: join the job's group, take the
            // terminal while SIGTTOU is still ignored, restore the signals.
            if self.shell.job_control() {
                let _ = nix::setpgid(Pid::from_raw(0), pipeline_pgid.unwrap_or(Pid::from_raw(0)));

                if is_foreground && spawn_type != SpawnType::Async {
                    let _ = nix::tcsetpgrp(self.shell.terminal, nix::getpgrp());
                }
            }

            // The ones ignored by the user (`trap '' INT`) stay ignored.
            for sig in JOB_CONTROL_SIGNALS {
                if !self.shell.keeps_ignored(sig) {
                    let _ = nix::signal(sig, SigHandler::Default);
                }
            }
        }
        if spawn_type == SpawnType::Async && !self.shell.job_control() {
            // Without job control Ctrl-C reaches every process of the shell's
            // group: the background ones must not die with the foreground job.
            // Like any signal ignored on entry, they can't be trapped there.
            let sigs = [Signal::SIGINT, Signal::SIGQUIT];
            for sig in sigs {
                let _ = nix::signal(sig, SigHandler::Ignore);
            }
            self.shell.ignore_at_start(&sigs);
        }

        let stdio = [(stdin, libc::STDIN_FILENO), (stdout, libc::STDOUT_FILENO)];
        for (fd, target) in stdio {
            if let Some(fd) = fd
                && let Err(e) = dup2_raw(fd.as_raw_fd(), target)
            {
                self.shell.diagnostics.eprint(&Error::system("dup2", &e));
                nix::_exit(1);
            }
        }

        if let Err(e) = redirect_controller.get_applyer().apply() {
            self.shell.diagnostics.eprint(&Error::from(e));
            nix::_exit(1);
        }
        // Close the original files: the child does not exec, close-on-exec
        // would never kick in.
        drop(redirect_controller);

        // The child is a shell without job control: its commands stay in its
        // process group (the job's), it never touches the terminal, and stops
        // are not reported.
        //
        // It keeps a copy of the parent's jobs, so that `jobs | cat` and
        // `$(jobs -p)` list them. The copy is only a snapshot: the jobs are not
        // its children (waiting on them fails with ECHILD and they stay as they
        // were), and without job control `fg` and `bg` refuse to touch them.
        self.shell.leave_job_control();
    }

    /// A compound command with its redirections. A subshell has a process of
    /// its own, and so does every command of a pipeline; the others run in the
    /// shell, so that what they change stays (`if true; then X=1; fi`).
    ///
    /// A redirection error only fails the command, like in dash and bash
    /// (§2.8.1: a non-interactive shell "may exit").
    fn compound(
        &mut self,
        command: &CompoundCommand,
        redirections: &[Redirect],
        state: PipelineState,
    ) -> CommandRun {
        let redirections = match self.expand_redirects(redirections) {
            Ok(redirections) => redirections,
            Err(e) => {
                let e = e.in_context(RedirectContext::Compound);
                return self.command_error(e, state.in_pipeline);
            }
        };

        // `fork_child` applies the redirections to the child.
        if matches!(command, CompoundCommand::Subshell(_)) || state.in_pipeline {
            return self.fork_child(SpawnType::Subshell, state, &redirections, |executor| {
                executor.compound_body(command)
            });
        }

        let guard = match RedirectGuard::open(&redirections, &mut self.shell) {
            Ok(guard) => guard,
            Err(e) => {
                let e = e.in_context(RedirectContext::Compound);
                return self.command_error(e, false);
            }
        };

        let status = self.compound_body(command);
        // The redirections are undone before the next command.
        drop(guard);

        CommandRun::Done(status)
    }

    /// Run a compound command in the current process, its redirections already
    /// in place: the shell, or the child `compound` forked for it (the body of
    /// a subshell).
    fn compound_body(&mut self, command: &CompoundCommand) -> ExecStatus {
        match command {
            CompoundCommand::BraceGroup(group) => self.list(&group.list),
            CompoundCommand::Subshell(subshell) => self.list(&subshell.seq_list),
            CompoundCommand::If(clause) => self.if_clause(clause),
            CompoundCommand::For(clause) => self.for_clause(clause),
            CompoundCommand::Case(clause) => self.case_clause(clause),
            CompoundCommand::While(clause) => self.while_clause(clause),
            CompoundCommand::Until(clause) => self.until_clause(clause),
        }
    }

    /// `if`: the body of the first condition that succeeds runs, or the `else`
    /// part. The status is the one of the body that ran, 0 when none did
    /// (§2.9.4).
    fn if_clause(&mut self, clause: &IfClause) -> ExecStatus {
        self.conditional(&clause.condition, &clause.body, clause.else_part.as_deref())
    }

    /// `condition; then body; else_part`, for the `if` and each `elif`.
    fn conditional(
        &mut self,
        condition: &List,
        body: &List,
        else_part: Option<&ElsePart>,
    ) -> ExecStatus {
        let status = self.errexit_ignoring(|executor| executor.list(condition));

        // Interrupted (Ctrl-C): nothing else runs, like in an and-or list. A
        // `break`/`continue` in the condition leaves the `if` too.
        if status.interrupted() || status.jump() {
            return status;
        }

        if !status.failure() {
            return self.list(body);
        }

        match else_part {
            Some(ElsePart::Elif(elif)) => {
                self.conditional(&elif.condition, &elif.body, elif.else_part.as_deref())
            }
            Some(ElsePart::Else(els)) => self.list(&els.body),
            None => ExecStatus::SUCCESS,
        }
    }

    /// `for name in words; do body; done` (§2.9.4.2): the body runs once for
    /// each field of the expanded words (`"$@"` without `in`), with `name` set
    /// to it. The status is the body's last one, 0 when it never ran.
    ///
    /// TODO: the words are not split by `IFS` nor globbed yet, like every word.
    fn for_clause(&mut self, clause: &ForClause) -> ExecStatus {
        let values = match &clause.wordlist {
            None => self.shell.positional.clone(),
            Some(words) => {
                let mut values = Vec::new();
                for word in words {
                    match expansion::fields(word, self) {
                        Ok(fields) => values.extend(fields),
                        Err(e) => return self.handle(e.at(word.span(), ""), false),
                    }
                }
                values
            }
        };

        let mut status = ExecStatus::SUCCESS;
        let mut executor = self.enter_loop();

        for value in values {
            // A readonly variable: a variable assignment error.
            if let Err(e) = executor.shell.env.assign(clause.name, value) {
                return executor.handle(Error::from(e).at(clause.name_span, "readonly"), false);
            }

            status = match loop_step(executor.list(&clause.body)) {
                LoopStep::Ran(status) => status,
                LoopStep::Next => ExecStatus::SUCCESS,
                LoopStep::Stop(status) => return status,
            };
        }

        status
    }

    /// `case word in pattern) body;; ... esac` (§2.9.4.3): the word is
    /// expanded without field splitting, then each pattern in order; the body
    /// of the first one that matches runs. The status is the body's, 0 when no
    /// pattern matched or the body is empty.
    fn case_clause(&mut self, clause: &CaseClause) -> ExecStatus {
        let word = match expansion::text(&clause.word, self) {
            Ok(word) => word,
            Err(e) => return self.handle(e.at(clause.word.span(), ""), false),
        };

        for item in &clause.items {
            for pattern in &item.patterns {
                // Expanded only until one matches, like dash and bash: a
                // `$(...)` in a later pattern doesn't run.
                let pattern = match expansion::pattern(pattern, self) {
                    Ok(pattern) => pattern,
                    Err(e) => return self.handle(e.at(pattern.span(), ""), false),
                };

                if !pattern.matches(&word) {
                    continue;
                }

                return match &item.body {
                    Some(body) => self.list(body),
                    None => ExecStatus::SUCCESS,
                };
            }
        }

        ExecStatus::SUCCESS
    }

    /// `while condition; do body; done` (§2.9.4.4): the body runs as long as
    /// the condition succeeds.
    fn while_clause(&mut self, clause: &WhileClause) -> ExecStatus {
        self.condition_loop(&clause.condition, &clause.body, false)
    }

    /// `until condition; do body; done` (§2.9.4.5): the body runs as long as
    /// the condition fails.
    fn until_clause(&mut self, clause: &UntilClause) -> ExecStatus {
        self.condition_loop(&clause.condition, &clause.body, true)
    }

    /// The loop of `while` and `until`: the condition runs, then the body
    /// while the condition succeeds (fails when `until`). The status is the
    /// body's last one, 0 when it never ran.
    fn condition_loop(&mut self, condition: &List, body: &List, until: bool) -> ExecStatus {
        let mut status = ExecStatus::SUCCESS;
        // Before the condition: a `break`/`continue` in it is for this loop
        // too (§2.14 `break`, "enclosing").
        let mut executor = self.enter_loop();

        loop {
            let tested = match loop_step(executor.errexit_ignoring(|e| e.list(condition))) {
                LoopStep::Ran(tested) => tested,
                // Back to the top: the condition again.
                LoopStep::Next => continue,
                LoopStep::Stop(status) => return status,
            };

            if tested.failure() != until {
                return status;
            }

            status = match loop_step(executor.list(body)) {
                LoopStep::Ran(status) => status,
                LoopStep::Next => ExecStatus::SUCCESS,
                LoopStep::Stop(status) => return status,
            };
        }
    }

    /// Count a loop in `loop_depth` while the returned guard lives.
    fn enter_loop(&mut self) -> LoopGuard<'_> {
        self.loop_depth += 1;
        LoopGuard { executor: self }
    }

    /// Run `source` while the returned guard lives: the marks of an error are
    /// resolved against it ([`Diagnostics::push_source`]). The code inside runs
    /// through the guard.
    fn enter_source(&mut self, source: &Rc<SourceText>) -> Scoped<'_> {
        self.shell.diagnostics.push_source(source);
        DropGuard::new(self, |executor| executor.shell.diagnostics.pop_source())
    }

    /// Run a function call while the returned guard lives: an error inside it
    /// gets its note ([`Diagnostics::push_call`]).
    fn enter_call(&mut self, frame: Frame) -> Scoped<'_> {
        self.shell.diagnostics.push_call(frame);
        DropGuard::new(self, |executor| executor.shell.diagnostics.pop_call())
    }

    /// Carry out `break n`/`continue n`: a jump, which goes up as the status
    /// until the `n`th loop takes it. Outside a loop it does nothing; a count
    /// past the enclosing loops is the outermost one.
    fn jump(&self, control: LoopControl) -> ExecStatus {
        if self.loop_depth == 0 {
            return ExecStatus::SUCCESS;
        }
        ExecStatus::Jump(control.clamp(self.loop_depth))
    }

    /// `list &`: run the list in a forked shell without waiting for it.
    fn async_list(&mut self, op_list: &OpList) -> ExecStatus {
        if self.shell.noexec() {
            return ExecStatus::SUCCESS;
        }

        let state = PipelineState {
            // POSIX: without job control an async list reads from /dev/null.
            stdin: (!self.shell.job_control()).then(dev_null).flatten(),
            stdout: Output::Inherit,
            in_pipeline: false,
            is_foreground: false,
            pipeline_pgid: None,
        };

        let fork_result = self.fork_child(SpawnType::Async, state, &[], |executor| {
            executor.op_list(op_list)
        });

        match fork_result {
            CommandRun::Spawned(Spawned { pid, pgid, .. }) => {
                // Reap the jobs that finished: a script that starts many
                // background jobs would otherwise keep them as zombies until
                // its next top-level command.
                self.reap_jobs();

                // `$!`, and `$?` is 0: the status of an asynchronous list.
                self.shell.last_async = Some(pid);
                self.shell.last_status = 0;

                let job = JobBuilder::new().build(pgid, pid);
                let number = self.jobs.insert(job, op_list.to_string());

                // Like dash and bash (and POSIX Issue 8): the job number and the
                // pid, only when interactive.
                if self.shell.job_control() {
                    eprintln!("[{number}] {}", pid.as_raw());
                }
                ExecStatus::SUCCESS
            }
            CommandRun::Done(status) => status,
        }
    }

    /// Run a command substitution in a forked shell (§2.6.3) and give its
    /// output. Its status is kept in `cmdsub_status`.
    fn command_output(&mut self, substitution: Substitution) -> Vec<u8> {
        let body = |executor: &mut Self| match substitution {
            Substitution::List(cmdsub) => executor.list(&cmdsub.seq_list),
            Substitution::Backquoted(program) => executor.run_str(&program, Origin::Backquote),
        };

        let (mut reader, writer) = match io::pipe() {
            Ok(pipe) => pipe,
            Err(e) => {
                self.shell.diagnostics.eprint(&Error::system("pipe", &e));
                self.cmdsub_status = Some(ExecStatus::FAILURE);
                return Vec::new();
            }
        };

        let state = PipelineState {
            stdin: None,
            stdout: Output::Fd(writer.into()),
            in_pipeline: false,
            is_foreground: true,
            pipeline_pgid: None,
        };

        // The write end is moved into the child's state: once `fork_child`
        // returns the parent has no copy left, and the read gets EOF when the
        // child is done.
        let run = self.fork_child(SpawnType::CmdSub, state, &[], body);

        // Read everything before waiting: a child blocked on a full pipe would
        // never exit.
        let mut output = Vec::new();
        if let Err(e) = reader.read_to_end(&mut output) {
            self.shell.diagnostics.eprint(&Error::system("read", &e));
        }
        drop(reader);

        // Not a job: it can't be stopped (see `SpawnType::CmdSub`), never goes
        // in the job table, and is waited until it completes.
        let status = match run {
            CommandRun::Spawned(Spawned { pid, pgid, .. }) => {
                match Waiter::wait_completed(JobBuilder::new().build(pgid, pid)) {
                    Ok(exit) => exit.into(),
                    Err(e) => {
                        self.shell.diagnostics.eprint(&Error::system("wait", &e));
                        ExecStatus::FAILURE
                    }
                }
            }
            CommandRun::Done(status) => status,
        };
        self.cmdsub_status = Some(status);

        output
    }

    /// The redirections with their words expanded: the file names, and the fds
    /// of `>&`/`<&`, which must be a number or `-`. The error is an expansion
    /// or a redirection error, never an assignment error.
    fn expand_redirects(&mut self, redirects: &[Redirect]) -> Result<Vec<Redirection>, Error> {
        redirects
            .iter()
            .map(|redirect| {
                // What an error of it is about: its word.
                let span = redirect.word().span();
                self.expand_redirect(redirect, span)
                    .map_err(|e| e.at(span, ""))
            })
            .collect()
    }

    /// One redirection of [`expand_redirects`](Self::expand_redirects), its
    /// word at `span`.
    fn expand_redirect(&mut self, redirect: &Redirect, span: Span) -> Result<Redirection, Error> {
        match redirect {
            Redirect::FileRedirect(file) => Ok(Redirection::File {
                fd: file.redirect_fd,
                kind: file.file_kind,
                path: self.redirect_target(&file.filename)?,
                noclobber: self.shell.has_option(ShellOption::Noclobber),
                span,
            }),
            Redirect::Here(here) => Ok(Redirection::Here {
                fd: here.fd,
                body: expansion::heredoc(here, self)?,
                span,
            }),
            Redirect::Dup(dup) => {
                let target = self.redirect_target(&dup.target)?;
                if target == "-" {
                    return Ok(Redirection::Close { fd: dup.fd });
                }

                let digits = !target.is_empty() && target.bytes().all(|b| b.is_ascii_digit());
                match target.parse() {
                    Ok(src) if digits => Ok(Redirection::Dup {
                        fd: dup.fd,
                        src,
                        span,
                    }),
                    _ => Err(Error::from(RedirectError::BadTarget(target))
                        .at(span, "neither a file descriptor nor `-`")),
                }
            }
        }
    }

    /// The word of a redirection, which must give exactly one field.
    fn redirect_target(&mut self, word: &Word) -> Result<String, Error> {
        expansion::target(word, self)?.ok_or_else(|| {
            Error::from(RedirectError::BadTarget(word.to_string()))
                .at(word.span(), "expands to no file name or to more than one")
        })
    }

    /// A simple command: its words expanded, then run.
    fn unsub_command(&mut self, cmd: &UnsubCommand, state: PipelineState) -> CommandRun {
        match self.expand_command(cmd) {
            Ok(Some(command)) => self.run_simple_command(command, state),
            // No command name is left (`$EMPTY`, `"$@"` without parameters):
            // the prefixes and the redirections are handled like an
            // assignment's.
            Ok(None) => self.assignments(&cmd.envs, &cmd.redirections, state),
            Err(e) => self.command_error(e, state.in_pipeline),
        }
    }

    /// The words of a simple command, expanded in the steps of §2.9.1:
    /// 1. the assignments and the redirections are kept for steps 3 and 4;
    /// 2. the other words, the command name and the arguments, into fields;
    /// 3. the redirection words (the files are opened when the command runs);
    /// 4. the values of the `VAR=x` prefixes.
    ///
    /// `None` when step 2 gives no command name: the rest is done by
    /// [`assignments`](Self::assignments).
    fn expand_command(&mut self, cmd: &UnsubCommand) -> Result<Option<SimpleCommand>, Error> {
        // Step 2.
        let mut fields =
            expansion::fields(&cmd.program, self).map_err(|e| e.at(cmd.program.span(), ""))?;
        // The arguments of `export` and `readonly` are like assignments (tilde
        // prefixes after the `=`), like in dash.
        let declaration =
            matches!(fields.as_slice(), [name] if name == "export" || name == "readonly");
        for word in &cmd.arguments {
            let expanded = if declaration {
                expansion::declaration(word, self)
            } else {
                expansion::fields(word, self)
            };
            fields.extend(expanded.map_err(|e| e.at(word.span(), ""))?);
        }
        // `command [-p] name args`: the utility is `name`, looked up without the
        // functions.
        let mut plain = false;
        let mut default_path = false;
        let mut skip = 0;
        while fields.get(skip).is_some_and(|name| name == "command")
            && !self.shell.functions.contains_key("command")
            && let Some((operand, p)) = command_operand(&fields[skip..])
        {
            plain = true;
            default_path |= p;
            skip += operand;
        }
        let mut fields = fields.into_iter().skip(skip);
        let Some(program) = fields.next() else {
            return Ok(None);
        };
        // The command search (§2.9.1): a special built-in, a function, a regular
        // built-in, a program in PATH (the last one by `simple_command`).
        let mut builtin = builtin::find(&program);
        let function = match builtin {
            Some(def) if def.kind == Kind::Special => None,
            _ if plain => None,
            _ => self.shell.functions.get(&program).cloned(),
        };
        if function.is_some() {
            builtin = None;
        }

        // Step 3.
        let redirections = self.expand_redirects(&cmd.redirections).map_err(|e| {
            // A redirection error on a special built-in shall exit (§2.8.1);
            // `command` takes the property away.
            let special = builtin.is_some_and(|def| def.kind == Kind::Special) && !plain;
            e.in_context(special_context(special))
        })?;

        // Step 4.
        let mut envs = Vec::with_capacity(cmd.envs.len());
        for var in &cmd.envs {
            envs.push((
                var.key.to_string(),
                expansion::assignment(&var.value, self).map_err(|e| e.at(var.span(), ""))?,
            ));
        }
        let env_spans = cmd.envs.iter().map(Spanned::span).collect();

        Ok(Some(SimpleCommand {
            program,
            // The word that names the utility, unless `command` came first.
            name_span: if skip == 0 {
                cmd.program.span()
            } else {
                cmd.span()
            },
            span: cmd.span(),
            arguments: fields.collect(),
            redirections,
            envs,
            env_spans,
            builtin,
            function,
            plain,
            default_path,
            resolved: None,
        }))
    }

    /// Run a simple command after its expansions: a built-in in the shell
    /// process, or in a forked child inside a pipeline; any other program is
    /// spawned.
    fn run_simple_command(&mut self, mut cmd: SimpleCommand, state: PipelineState) -> CommandRun {
        let words = iter::once(&cmd.program).chain(&cmd.arguments);
        self.trace(&cmd.envs, words);

        if let Some(function) = &cmd.function {
            return self.run_function(&cmd, function, state);
        }

        match cmd.builtin {
            // The prefixes go to the program's environment only, but a readonly
            // one is an error all the same (§2.9.1): the program doesn't run.
            None => {
                // The program is searched here, in the shell: the table of
                // remembered locations (`hash`) is used and filled. Not with a
                // `PATH=x` prefix, which is the `PATH` of this command only.
                if !cmd.program.contains('/') && !cmd.envs.iter().any(|(name, _)| name == "PATH") {
                    cmd.resolved =
                        lookup::resolve(&mut self.shell, &cmd.program, cmd.default_path, true);
                }
                let readonly = cmd
                    .envs
                    .iter()
                    .find_map(|(name, _)| self.shell.env.check_assignable(name).err());
                match readonly {
                    Some(e) => {
                        self.command_error(Error::from(e).at(cmd.span, ""), state.in_pipeline)
                    }
                    None => self.simple_command(&cmd, state),
                }
            }
            // A built-in in a pipeline gets its own process like any other command:
            // it must not change or exit the shell. `fork_child` applies its
            // redirections to the child (a redirection error ends the child),
            // nothing is left for `exec` to apply.
            Some(def) if state.in_pipeline => {
                self.fork_child(SpawnType::Subshell, state, &cmd.redirections, |executor| {
                    executor.run_builtin(&cmd, def, RedirectGuard::none())
                })
            }
            // Outside a pipeline the built-in runs in the shell: its redirections
            // are applied to the shell while it runs.
            Some(def) => match RedirectGuard::open(&cmd.redirections, &mut self.shell) {
                Ok(guard) => CommandRun::Done(self.run_builtin(&cmd, def, guard)),
                Err(e) => {
                    let special = def.kind == Kind::Special && !cmd.plain;
                    self.command_error(e.in_context(special_context(special)), false)
                }
            },
        }
    }

    /// Call a function: in a forked child inside a pipeline like a built-in,
    /// otherwise in the shell, with the redirections of the command applied
    /// to it while it runs.
    fn run_function(
        &mut self,
        cmd: &SimpleCommand,
        function: &Function,
        state: PipelineState,
    ) -> CommandRun {
        if state.in_pipeline {
            return self.fork_child(SpawnType::Subshell, state, &cmd.redirections, |executor| {
                executor.call_function(cmd, function)
            });
        }

        match RedirectGuard::open(&cmd.redirections, &mut self.shell) {
            Ok(guard) => {
                let status = self.call_function(cmd, function);
                drop(guard);
                CommandRun::Done(status)
            }
            Err(e) => {
                let e = e.in_context(RedirectContext::Function);
                self.command_error(e, false)
            }
        }
    }

    /// Run a function's body (§2.9.5): the arguments are the positional
    /// parameters during the call (`$0` stays), and the `VAR=x` prefixes are
    /// set exported, both put back afterwards (like dash; a function that
    /// changes a prefix variable loses the change). The status is the last
    /// command's, or the `return`'s.
    fn call_function(&mut self, cmd: &SimpleCommand, function: &Function) -> ExecStatus {
        let vars = cmd
            .envs
            .iter()
            .map(|(name, value)| (name.as_str(), value.clone()));
        let saved = match self.shell.set_vars(vars) {
            Ok(saved) => saved,
            Err(e) => return self.handle(cmd.readonly_prefix(e), false),
        };

        let positional = mem::replace(&mut self.shell.positional, cmd.arguments.clone());
        // The body is run as it was parsed, its errors marked in the text it
        // was written in.
        let definition = function.function();
        let call_frame = Frame {
            name: cmd.program.clone(),
            name_span: definition.name_span,
            definition: definition.span,
            call_site: cmd.name_span,
        };

        let status = self.run_scope(|executor| {
            let mut executor = executor.enter_source(function.source());
            // What the notes of an error in the body say it is inside of.
            let mut executor = executor.enter_call(call_frame);
            executor.run_body(definition)
        });
        self.shell.positional = positional;
        self.shell.restore_vars(saved);

        Self::leave_scope(status)
    }

    /// Run `body` as a function or dot script, which `return` can leave: no
    /// loop around it is enclosing for a `break` in it (§2.14 `break`: the
    /// enclosing loops are the lexical ones), and `return_depth` counts it.
    fn run_scope<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let loops = mem::replace(&mut self.loop_depth, 0);
        self.return_depth += 1;

        let result = body(self);

        self.return_depth -= 1;
        self.loop_depth = loops;
        result
    }

    /// The end of a function or dot script: a `return` arrives as the status
    /// of the whole.
    fn leave_scope(status: ExecStatus) -> ExecStatus {
        match status {
            ExecStatus::Return(code) => ExecStatus::Exited(code),
            status => status,
        }
    }

    /// `return code`: leave the function or dot script, which is a status on
    /// its way up like a `break`'s. Outside both a non-interactive shell exits
    /// with `code`, like dash (bash complains and goes on); an interactive one
    /// only gives the status.
    fn return_from(&self, code: i32) -> ExecStatus {
        if self.return_depth > 0 {
            return ExecStatus::Return(code);
        }
        if !self.shell.is_interactive {
            return ExecStatus::Exit(code);
        }
        ExecStatus::Exited(code)
    }

    /// Define a function (§2.9.5): its body is kept parsed, with the text it
    /// is in (the one being run, which holds the definition), and a later
    /// definition of the name replaces it. Inside a pipeline it is a no-op,
    /// like an assignment: the definition would only live in the command's
    /// process.
    fn define_function(
        &mut self,
        definition: &FunctionDefinition,
        in_pipeline: bool,
    ) -> ExecStatus {
        if in_pipeline {
            return ExecStatus::SUCCESS;
        }

        // A definition runs while its text is entered, and it parsed when it
        // was read: only a bug fails here.
        let function = self
            .shell
            .diagnostics
            .source_of(definition.span)
            .and_then(|source| Function::new(source, definition));
        let Some(function) = function else {
            let error = Error::from(ParseError::Unexpected(None)).at(definition.span, "");
            return self.handle(error, false);
        };

        self.shell
            .functions
            .insert(definition.name.to_string(), Rc::new(function));
        ExecStatus::SUCCESS
    }

    /// A command without a command name (`a=1 b=2`, or words that expand to
    /// nothing): the redirections are performed, then the assignments go to
    /// the shell. Its status is the one of the last command substitution, 0
    /// when there was none (§2.9.1: `X=$(false)` fails).
    fn assignments(
        &mut self,
        envs: &[AssignmentWord],
        redirections: &[Redirect],
        state: PipelineState,
    ) -> CommandRun {
        match self.assign_all(envs, redirections, state.in_pipeline) {
            Ok(status) => CommandRun::Done(status),
            Err(e) => self.command_error(e, state.in_pipeline),
        }
    }

    /// [`assignments`](Self::assignments), its errors returned.
    fn assign_all(
        &mut self,
        envs: &[AssignmentWord],
        redirections: &[Redirect],
        in_pipeline: bool,
    ) -> Result<ExecStatus, Error> {
        // The redirections are still performed (`a=1 >file` creates the file),
        // and when they fail the variables are left untouched. The files are
        // closed when the controller is dropped.
        let redirections = self.expand_redirects(redirections)?;
        RedirectController::from_redirects(&redirections, &self.shell.internal_fds())?;

        // Each command of a pipeline runs in its own process: the assignment
        // would only change a child's variables, which are thrown away.
        if in_pipeline {
            return Ok(ExecStatus::SUCCESS);
        }

        // An exported variable keeps the attribute: assigning it changes the
        // environment of the next commands. A readonly one stops the assignments
        // (the ones before stay).
        for var in envs {
            let value =
                expansion::assignment(&var.value, self).map_err(|e| e.at(var.span(), ""))?;
            self.trace(
                &[(var.key.to_string(), value.clone())],
                iter::empty::<&String>(),
            );
            self.shell
                .env
                .assign(var.key, value)
                .map_err(|e| Error::from(e).at(var.span(), "readonly"))?;
        }

        Ok(self.cmdsub_status.unwrap_or(ExecStatus::SUCCESS))
    }

    /// `set -x`: write what a simple command is about to run to stderr: `PS4`
    /// expanded (`+ ` when unset or when its expansion fails), the `VAR=x`
    /// prefixes, then the words, separated by spaces. Words that the shell
    /// would not read back as one are quoted, like bash does; dash writes them
    /// as they are, which hides the empty argument and the spaces. The status
    /// of the command substitutions of `PS4` is not the command's, and they
    /// are not traced.
    fn trace<'a>(
        &mut self,
        assignments: &[(String, String)],
        words: impl Iterator<Item = &'a String>,
    ) {
        if !self.shell.has_option(ShellOption::Xtrace) {
            return;
        }

        let ps4 = self.shell.env.get("PS4").unwrap_or("+ ").to_string();
        let status = self.cmdsub_status;
        // Off while `PS4` is expanded: a command substitution in it would trace
        // itself, and expand `PS4` again, forever.
        self.shell.options.remove(&ShellOption::Xtrace);
        let prompt = expansion::prompt(&ps4, self).unwrap_or(ps4);
        self.shell.options.insert(ShellOption::Xtrace);
        self.cmdsub_status = status;

        let assignments = assignments
            .iter()
            .map(|(name, value)| format!("{name}={}", xtrace_quote(value)));
        let words = words.map(|word| xtrace_quote(word));
        let line: Vec<String> = assignments.chain(words).collect();

        // One write, so the line of a command in a pipeline is not torn.
        eprintln!("{prompt}{}", line.join(" "));
    }

    /// `set -v`: write a line of input to stderr as the shell reads it.
    fn echo_input(&self, text: &str) {
        if self.shell.has_option(ShellOption::Verbose) {
            eprint!("{text}");
            if !text.ends_with('\n') {
                eprintln!();
            }
        }
    }

    fn command(&mut self, command: &Command, state: PipelineState) -> CommandRun {
        // The command substitutions counted are the ones of this command.
        self.cmdsub_status = None;

        match command {
            Command::SimpleAssignment(assignment) => {
                self.assignments(&assignment.envs, &assignment.redirections, state)
            }
            Command::UnsubCommand(command) => self.unsub_command(command, state),
            Command::Compound {
                command,
                redirections,
                ..
            } => self.compound(command, redirections, state),
            Command::Function(definition) => {
                CommandRun::Done(self.define_function(definition, state.in_pipeline))
            }
        }
    }

    /// Start every command of the pipeline. A single command that ran in the
    /// shell gives its status: nothing is left to wait for, and the status may
    /// be a jump, which a job's exit can't hold.
    fn schedule_pipeline(&mut self, pipeline: &Pipeline, is_foreground: bool) -> Scheduled {
        assert!(
            !pipeline.cmds.is_empty(),
            "A pipeline must always contain something"
        );

        let in_pipeline = pipeline.cmds.len() > 1;
        // Decided by the first spawned command, the others join its group.
        let mut pipeline_pgid = None;
        let mut stdin = None;
        let mut job_builder = JobBuilder::new();

        let (last_cmd, inner_cmds) = pipeline.cmds.split_last().unwrap();

        for cmd in inner_cmds {
            let state = PipelineState {
                stdin: stdin.take(),
                stdout: Output::Pipe,
                in_pipeline,
                is_foreground,
                pipeline_pgid,
            };

            let result = self.command(cmd, state);

            match result {
                CommandRun::Spawned(Spawned { pid, pgid, stdout }) => {
                    pipeline_pgid = Some(pgid);
                    job_builder.add_job(pid);
                    stdin = stdout;
                }
                // The next command reads from a command that wrote nothing. It must
                // not inherit the shell's stdin.
                CommandRun::Done(_) => {
                    stdin = dev_null();
                }
            }
        }

        let state = PipelineState {
            stdin,
            stdout: Output::Inherit,
            in_pipeline,
            is_foreground,
            pipeline_pgid,
        };

        match self.command(last_cmd, state) {
            CommandRun::Spawned(Spawned { pid, pgid, .. }) => {
                Scheduled::Job(job_builder.build(pgid, pid))
            }
            CommandRun::Done(status) if inner_cmds.is_empty() => Scheduled::Done(status),
            // The commands before it still have to be waited for. When nothing
            // was spawned the job is already completed and its pgid is never
            // waited on.
            CommandRun::Done(status) => Scheduled::Job(
                job_builder
                    .build_not_spawned(pipeline_pgid.unwrap_or(self.shell.pgid), job_exit(status)),
            ),
        }
    }

    /// A foreground job got stopped: it goes in the job table, and the user is
    /// told in the `jobs` format (`set -m`: "if a foreground job stops, the
    /// shell shall write a message to standard error to that effect").
    fn job_stopped(&mut self, job: Job, sig_stop: Signal, command: String) -> ExecStatus {
        let number = self.jobs.insert(job, command);

        if let Some(line) = self.jobs.report().line(number, false) {
            eprintln!("{line}");
        }
        ExecStatus::Stopped(sig_stop)
    }

    /// Run a pipeline and wait for it. With `set -e`, a pipeline that fails
    /// exits the shell, unless it is in a context where the option is ignored
    /// (`errexit_ignored`, and `!`): only the failure of the pipeline counts,
    /// not the one of each of its commands. `set -n` skips it.
    fn wait_pipeline(&mut self, pipeline: &Pipeline) -> ExecStatus {
        if self.shell.noexec() {
            return ExecStatus::SUCCESS;
        }

        // The `!` pipeline ignores the option for its commands too.
        self.errexit_ignored += usize::from(pipeline.negated);
        let status = self.run_pipeline(pipeline);
        self.errexit_ignored -= usize::from(pipeline.negated);

        // After a foreground job returns (and after a command of the shell): a
        // signal that arrived meanwhile runs its trap, `$?` kept. An `exit` or
        // `return` in it replaces the status.
        if nix::has_pending()
            && let (_, Some(done)) = self.run_traps()
        {
            return done;
        }

        let failed = matches!(status, ExecStatus::Exited(1..) | ExecStatus::Signaled(_));
        if failed
            && !pipeline.negated
            && self.errexit_ignored == 0
            && self.shell.has_option(ShellOption::Errexit)
        {
            return ExecStatus::Exit(status.code());
        }
        status
    }

    fn run_pipeline(&mut self, pipeline: &Pipeline) -> ExecStatus {
        let job = match self.schedule_pipeline(pipeline, true) {
            Scheduled::Job(job) => job,
            Scheduled::Done(status) => {
                Waiter::new(&self.shell).reclaim();
                return self.pipeline_status(pipeline, status);
            }
        };

        let exec_status = self.wait_job(job, || pipeline.to_string());
        self.pipeline_status(pipeline, exec_status)
    }

    /// Run a function's body, its compound command with its redirections, as
    /// `run_pipeline` runs a pipeline of that one command: in the shell, or
    /// forked and waited for when it is a subshell (`f() ( ... )`).
    fn run_body(&mut self, definition: &FunctionDefinition) -> ExecStatus {
        let state = PipelineState {
            stdin: None,
            stdout: Output::Inherit,
            in_pipeline: false,
            is_foreground: true,
            pipeline_pgid: None,
        };

        match self.compound(&definition.body, &definition.redirections, state) {
            CommandRun::Done(status) => {
                Waiter::new(&self.shell).reclaim();
                status
            }
            CommandRun::Spawned(Spawned { pid, pgid, .. }) => {
                let job = JobBuilder::new().build(pgid, pid);
                self.wait_job(job, || definition.to_string_unterminated())
            }
        }
    }

    /// Wait for a foreground job: its status, or, when it stops, its entry in
    /// the job table under `command`, its text.
    fn wait_job(&mut self, job: Job, command: impl FnOnce() -> String) -> ExecStatus {
        match Waiter::new(&self.shell).wait(job) {
            Ok(WaitResult::Completed(exit)) => exit.into(),
            Ok(WaitResult::Stopped { job, sig_stop }) => self.job_stopped(job, sig_stop, command()),
            Err(e) => {
                self.shell.diagnostics.eprint(&Error::system("wait", &e));
                ExecStatus::FAILURE
            }
        }
    }

    /// The status of the pipeline from the one of its last command: negated
    /// with `!`, and recorded as `$?`.
    fn pipeline_status(&mut self, pipeline: &Pipeline, exec_status: ExecStatus) -> ExecStatus {
        let exec_status = if pipeline.negated {
            exec_status.not()
        } else {
            exec_status
        };

        // `$?`: the status of the most recent pipeline.
        self.shell.last_status = exec_status.code();
        exec_status
    }

    /// Run something in a context where `set -e` is ignored.
    fn errexit_ignoring<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        self.errexit_ignored += 1;
        let result = body(self);
        self.errexit_ignored -= 1;
        result
    }

    fn or_list(&mut self, orl: &OrList) -> ExecStatus {
        let left_status = self.errexit_ignoring(|executor| executor.op_list(&orl.left));

        // Short-circuit if the lhs execution did not fail (a `break`/`continue`
        // is not a failure), or was interrupted
        if !left_status.failure() || left_status.interrupted() {
            return left_status;
        }

        self.op_list(&orl.right)
    }

    fn and_list(&mut self, andl: &AndList) -> ExecStatus {
        let left_status = self.errexit_ignoring(|executor| executor.op_list(&andl.left));

        // Short-circuit if the lhs execution failed (an interruption is a failure),
        // or on a `break`/`continue`
        if left_status.failure() || left_status.jump() {
            return left_status;
        }

        self.op_list(&andl.right)
    }

    fn op_list(&mut self, op: &OpList) -> ExecStatus {
        match op {
            OpList::AndList(andl) => self.and_list(andl),
            OpList::OrList(orl) => self.or_list(orl),
            OpList::Pipeline(pipeline) => self.wait_pipeline(pipeline),
        }
    }

    /// The commands in order. A command interrupted by Ctrl-C (like in dash
    /// and bash) or a `break`/`continue` skips the rest.
    fn sequential_list(&mut self, seq: &SequentialList) -> ExecStatus {
        if let Some(left) = &seq.left {
            let status = self.list(left);
            if status.interrupted() || status.jump() {
                return status;
            }
        }

        self.op_list(&seq.right)
    }

    fn list(&mut self, list: &List) -> ExecStatus {
        match list {
            List::SequentialList(s) => self.sequential_list(s),
            List::AsyncList(async_list) => {
                if let Some(left) = &async_list.left {
                    let status = self.list(left);
                    if status.interrupted() || status.jump() {
                        return status;
                    }
                }

                self.async_list(&async_list.right)
            }
        }
    }

    /// Run every complete command, the status is the one of the last command.
    fn program(&mut self, program: &ThisProgram) -> ExecStatus {
        let mut status = ExecStatus::SUCCESS;

        for complete_command in &program.child.commands {
            status = self.list(complete_command);

            // A `return` ends a dot script (or a function's body) here, and a
            // stopped job the rest of the input (bash).
            if status.jump() || status.interrupted() {
                break;
            }
        }

        status
    }

    /// Read one more line into the buffer; `false` at the end of the input.
    fn read_line(&mut self) -> io::Result<bool> {
        self.wait_for_input()?;
        if self.exit_code.is_some() {
            return Ok(false);
        }

        let Some(line) = self.input.read_line()? else {
            return Ok(false);
        };

        self.echo_input(&line);
        self.input_buffer.push(line);
        self.lines_read += 1;
        Ok(true)
    }

    /// Wait for the input while the signals that matter are handled:
    /// - `set -b`: an interactive shell with job control that waits for a
    ///   line reports the background jobs that change in the meantime at
    ///   once, not before the next prompt;
    /// - the signals trapped (§2.14 `trap`) run their commands at once, not
    ///   when the line comes, and the prompt is shown again.
    ///
    /// Still single-threaded: a caught signal (`nix::SigHandler::Catch`; for
    /// `set -b` the `SIGCHLD`, installed for the wait only, so nothing else sees
    /// it) only records itself and writes a byte to a pipe, and `poll(2)` waits
    /// for that or for the input; what has to be printed is from here, on a line
    /// of its own. Only on the standard input, where the line is not buffered
    /// ahead (for `set -b`, only on a terminal).
    fn wait_for_input(&mut self) -> io::Result<()> {
        let notify = self.shell.job_control()
            && self.shell.is_interactive
            && self.shell.has_option(ShellOption::Notify);
        let traps = self.shell.has_signal_traps();

        if !matches!(self.input, Input::Stdin) || !(notify || traps) {
            return Ok(());
        }

        if self.notify_pipe.is_none() {
            self.notify_pipe = Some(nix::pipe_nonblocking()?);
        }
        let Some((reader, writer)) = &self.notify_pipe else {
            return Ok(());
        };
        let (reader, writer) = (reader.as_raw_fd(), writer.as_raw_fd());

        nix::set_wake_fd(Some(writer));
        // Unless it is trapped, and then already caught.
        let catch_sigchld = notify && !self.shell.has_trap(Signal::SIGCHLD);
        if catch_sigchld {
            nix::signal(Signal::SIGCHLD, SigHandler::Catch)?;
        }

        let result = loop {
            // After the handlers are in place, so a change between the last
            // report and the `poll` is not missed.
            if nix::has_pending() {
                let (ran, done) = self.run_traps();

                if let Some(done) = done {
                    self.exit_code = Some(done.code());
                    break Ok(());
                }
                if ran > 0 {
                    self.reprint_prompt(true);
                }
            }
            if notify {
                self.notify_jobs_from_prompt();
            }

            match nix::poll_readable(&[libc::STDIN_FILENO, reader]) {
                Ok(ready) if ready[0] => break Ok(()),
                Ok(ready) => {
                    if ready[1] {
                        let mut buf = [0u8; 64];
                        while unsafe { libc::read(reader, buf.as_mut_ptr().cast(), buf.len()) } > 0
                        {
                        }
                    }
                }
                Err(e) => break Err(e),
            }
        };

        nix::set_wake_fd(None);
        if catch_sigchld {
            self.shell.apply_signal(Signal::SIGCHLD);
        }
        result
    }

    /// Report the jobs that changed while the prompt is waiting for input,
    /// then show the prompt again.
    fn notify_jobs_from_prompt(&mut self) {
        if self.notify_jobs(true) > 0 {
            self.reprint_prompt(false);
        }
    }

    /// Show the prompt again, after something was written while it waited
    /// for input; on a line of its own when `own_line`.
    fn reprint_prompt(&self, own_line: bool) {
        let prompt = if self.input_buffer.is_empty() {
            "$ "
        } else {
            "> "
        };
        if own_line && self.shell.is_interactive {
            println!();
        }
        // A non-interactive shell has no prompt.
        if self.shell.is_interactive {
            print!("{prompt}{RESET}");
        }
        let _ = io::stdout().flush();
    }

    /// Run the lines read so far. `None` when they are incomplete and more
    /// input could finish them: the caller reads another line. A syntax error is
    /// reported and gives the status 2; a non-interactive shell exits with it
    /// (§2.8.1, like dash: the commands before it in a script have run), an
    /// interactive one goes on with the next lines.
    fn execute(&mut self, more_input: bool) -> Option<ExecStatus> {
        let input = join_continuations(&self.input_buffer);
        let first_line = self.lines_read + 1 - self.input_buffer.len();

        match self.execute_lines(&input, more_input, self.origin.clone(), first_line) {
            Ok(status) => status,
            Err(error) => {
                let status = self.handle(error, false);
                self.shell.last_status = status.code();
                Some(status)
            }
        }
    }

    /// [`execute_str`](Self::execute_str) for the callers that have no error of
    /// their own to make of a syntax error (`-c`, a trap, a backquoted command):
    /// it is reported and handled as the shell's.
    fn run_str(&mut self, program: &str, origin: Origin) -> ExecStatus {
        self.execute_str(program, origin)
            .unwrap_or_else(|error| self.handle(error, false))
    }

    /// Run a program given as a string, like `eval` does. A syntax error is
    /// returned, not reported: it is the caller's error to handle.
    fn execute_str(&mut self, program: &str, origin: Origin) -> Result<ExecStatus, Error> {
        let lines: Vec<String> = program.split_inclusive('\n').map(String::from).collect();
        let input = join_continuations(&lines);

        Ok(self
            .execute_lines(&input, false, origin, 1)?
            .unwrap_or(ExecStatus::SUCCESS))
    }

    /// Parse and run the input; on a syntax error (returned, not reported)
    /// nothing runs. With `more_input` an incomplete program (see `ParseError`) is not an
    /// error but `Ok(None)`; without, it is "unexpected end of file". A trailing
    /// `\` + newline is a continuation: it needs the next line, or is dropped at
    /// the end.
    ///
    /// The input is whole lines, which a here-document needs: its body is the
    /// lines after the command line, so a command that wants one is incomplete
    /// until the delimiter line is there (at the end of the input, it ends the
    /// body: dash and bash warn).
    fn execute_lines(
        &mut self,
        input: &[String],
        more_input: bool,
        origin: Origin,
        first_line: usize,
    ) -> Result<Option<ExecStatus>, Error> {
        let mut input = Cow::Borrowed(input);
        if let Some(last) = input.last()
            && let Some(cut) = continuation_start(last)
        {
            if more_input {
                return Ok(None);
            }
            // The only copy of the lines: a program of many lines is parsed
            // again with each new line the REPL reads.
            input
                .to_mut()
                .last_mut()
                .expect("there is a last line")
                .truncate(cut);
        }

        // §2.3.1: the aliases known now are substituted in the whole input, so a
        // command doesn't see the aliases defined by one read with it.
        let substituted = alias::substitute(&self.shell.aliases, input.concat(), !more_input);
        let text: Rc<str> = Rc::from(substituted.text);
        // Without more input, a here-document still open at the end ends
        // there (dash warns and goes on, as does this one, without the
        // warning).
        let lines = Lines::new(&text).final_input(!more_input);
        let id = lines.id();
        let source = match substituted.written {
            Some((written, map)) => SourceText::rewritten(
                origin,
                id,
                Rc::clone(&text),
                first_line,
                Rc::from(written),
                map,
            ),
            None => SourceText::new(origin, id, Rc::clone(&text), first_line),
        };
        let tokenizer = BufTokenizer::from_lines(lines);

        if tokenizer.next_is_eof() {
            return Ok(Some(ExecStatus::SUCCESS));
        }

        // The whole input must be consumed, otherwise there is some garbage the
        // grammar could not match.
        let program = match SyntaxTree::new().parse(&tokenizer) {
            Ok(program) => program,
            Err(ParseError::Incomplete(_)) if more_input => return Ok(None),
            Err(error) => {
                // At the end of the input when no token says where: after its
                // last character.
                let end = Span::new(id, text.trim_end().len(), text.trim_end().len());
                return Err(Error::from(error)
                    .at(end, "the input ends here")
                    .in_source(&source));
            }
        };

        // A debugging aid: it would bury the diagnostics, so only on request.
        if std::env::var_os("RUSH_DUMP_AST").is_some() {
            eprintln!("=== SYNTAX TREE ===");
            eprintln!("{program:#?}");
            eprintln!("=== COMMAND BEGIN ===");
        }

        let mut executor = self.enter_source(&source);
        Ok(Some(executor.program(&program)))
    }

    fn update(&mut self) -> Result<TerminalState, io::Error> {
        // TODO: modify this logic, i want it more like a pure style, modifying the buffer from
        // here seems hacky
        let more = self.read_line()?;

        // An `exit` in a trap that ran while the shell waited.
        if self.exit_code.is_some() {
            return Ok(TerminalState {
                terminate_session: true,
                ..Default::default()
            });
        }

        // `set -o ignoreeof`: an interactive shell keeps reading at the end of
        // the input (Ctrl-D), as bash does it up to 10 times in a row, so a
        // closed terminal still ends it.
        if !more
            && self.shell.is_interactive
            && self.shell.has_option(ShellOption::Ignoreeof)
            && self.eof_count < 10
        {
            self.eof_count += 1;
            eprintln!("Use \"exit\" to leave the shell.");
            return Ok(TerminalState::default());
        }
        if more {
            self.eof_count = 0;
        }

        if !more {
            // The end of the input inside a command is an error.
            if !self.input_buffer.is_empty() {
                if let Some(ExecStatus::Exit(code)) = self.execute(false) {
                    self.exit_code = Some(code);
                }
                self.input_buffer.clear();
            }

            return Ok(TerminalState {
                terminate_session: true,
                ..Default::default()
            });
        }

        // An interactive shell reaps before printing the prompt.
        if !self.shell.is_interactive {
            self.notify_jobs(false);
        }

        let Some(status) = self.execute(true) else {
            return Ok(TerminalState {
                needs_more: true,
                ..Default::default()
            });
        };

        // An interactive shell enters the complete command in the history
        // list (`fc`), except the line of an `fc` that did it itself.
        if self.shell.is_interactive && !std::mem::take(&mut self.shell.history.skip_next) {
            self.shell.add_history(&self.input_buffer.concat());
        }
        self.input_buffer.clear();

        // An `exit`: the end of the session, with its status.
        if let ExecStatus::Exit(code) = status {
            self.exit_code = Some(code);
            return Ok(TerminalState {
                terminate_session: true,
                ..Default::default()
            });
        }

        Ok(TerminalState {
            exit_code: status.code(),
            ..Default::default()
        })
    }

    /// Read and run the input to its end.
    fn run(&mut self) {
        let mut state = TerminalState::default();

        while !state.terminate_session {
            if self.shell.is_interactive {
                self.render_prompt(&state).unwrap();
            }

            state = self.update().unwrap();
        }
    }

    fn render_prompt(&mut self, state: &TerminalState) -> io::Result<()> {
        if state.exit_code != 0 {
            print!("{RED}");
        }

        if state.needs_more {
            print!("> ");
        } else {
            self.notify_jobs(false);

            print!("$ ");
        }

        print!("{RESET}");

        io::stdout().flush()
    }

    /// Collect, without blocking, what happened to the jobs: the children that
    /// ended are reaped (they stay in the table with their status, for `wait`
    /// and `jobs`). Without job control nobody reports the completed jobs, so
    /// only `{CHILD_MAX}` of them are kept (POSIX §2.9.3.1).
    fn reap_jobs(&mut self) {
        self.jobs.update_status(&self.shell.diagnostics);

        if !self.shell.job_control() {
            self.jobs.forget_completed(nix::child_max());
        }
    }

    /// Collect what happened to the jobs. An interactive shell reports the
    /// changes in the `jobs` format and drops the completed jobs (`set -m`).
    /// A non-interactive one says nothing and keeps them until `jobs` reports
    /// them.
    ///
    /// Gives how many lines it wrote. With `own_line` the first is preceded by
    /// a newline: the cursor is after a prompt.
    fn notify_jobs(&mut self, own_line: bool) -> usize {
        self.reap_jobs();

        if !self.shell.job_control() {
            return 0;
        }

        // Dropping the report drops the completed jobs it showed.
        let mut report = self.jobs.report();
        // Collected: printing a line needs the report mutably.
        let unreported: Vec<usize> = report.unreported().collect();
        let mut written = 0;
        for number in unreported {
            if let Some(line) = report.line(number, false) {
                if own_line && written == 0 {
                    eprintln!();
                }
                eprintln!("{line}");
                written += 1;
            }
        }
        written
    }
}

/// Word expansion reads the shell through the executor, which carries out its
/// effects: it runs the command substitutions and assigns `${x=word}`.
impl Host for Executor {
    fn shell(&self) -> &Shell {
        &self.shell
    }

    fn run(&mut self, substitution: Substitution) -> Vec<u8> {
        self.command_output(substitution)
    }

    fn assign(&mut self, name: &str, value: String) -> Result<(), ReadonlyError> {
        self.shell.env.assign(name, value)
    }
}

/// A word of an `xtrace` line: as it is when the shell reads it back as one
/// word, else single-quoted (`''` for the empty word).
fn xtrace_quote(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "%+,-./:=@_^".contains(c);

    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        crate::shell::quote(word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_status_code() {
        assert_eq!(ExecStatus::SUCCESS.code(), 0);
        assert_eq!(ExecStatus::Exited(42).code(), 42);
        assert_eq!(
            ExecStatus::Signaled(Signal::SIGINT).code(),
            128 + libc::SIGINT
        );
        assert_eq!(
            ExecStatus::Stopped(Signal::SIGTSTP).code(),
            128 + libc::SIGTSTP
        );
        assert_eq!(
            ExecStatus::from(JobExit::Signaled(Signal::SIGKILL)),
            ExecStatus::Signaled(Signal::SIGKILL)
        );
    }

    #[test]
    fn exec_status_failure_and_not() {
        let statuses = [
            (ExecStatus::SUCCESS, false),
            (ExecStatus::Exited(2), true),
            (ExecStatus::Signaled(Signal::SIGTERM), true),
        ];

        for (status, failure) in statuses {
            assert_eq!(status.failure(), failure, "{status:?}");
            assert_eq!(status.not().failure(), !failure, "{status:?}");
        }

        let interrupted = ExecStatus::Signaled(Signal::SIGINT);
        assert!(interrupted.interrupted());
        assert_eq!(interrupted.not(), interrupted);

        // A stopped job stops the lists too, and `!` keeps it.
        let stopped = ExecStatus::Stopped(Signal::SIGTSTP);
        assert!(stopped.failure() && stopped.interrupted());
        assert_eq!(stopped.not(), stopped);
    }

    #[test]
    fn a_jump_is_status_zero_and_survives_not() {
        let jump = ExecStatus::Jump(LoopControl::Break(1));

        assert_eq!(jump.code(), 0);
        assert!(!jump.failure());
        assert!(!jump.interrupted());
        assert_eq!(jump.not(), jump);
    }

    #[test]
    fn a_return_is_a_jump_with_its_status() {
        let ret = ExecStatus::Return(3);

        assert_eq!(ret.code(), 3);
        assert!(ret.jump());
        assert!(!ret.failure());
        assert!(!ret.interrupted());
        assert_eq!(ret.not(), ret);
        assert_eq!(loop_step(ret), LoopStep::Stop(ret));
        assert_eq!(Executor::leave_scope(ret), ExecStatus::Exited(3));
        assert_eq!(job_exit(ret), JobExit::Exited(3));
    }

    #[test]
    fn an_exit_is_a_jump_with_its_status() {
        let exit = ExecStatus::Exit(3);

        assert_eq!(exit.code(), 3);
        assert!(exit.jump());
        assert!(!exit.failure());
        assert_eq!(exit.not(), exit);
        assert_eq!(job_exit(exit), JobExit::Exited(3));
        assert_eq!(Executor::leave_scope(exit), exit);
    }

    #[test]
    fn loop_control_levels() {
        assert_eq!(LoopControl::Break(5).clamp(2), LoopControl::Break(2));
        assert_eq!(LoopControl::Continue(1).clamp(2), LoopControl::Continue(1));
    }

    #[test]
    fn loop_step_takes_the_jumps() {
        use ExecStatus::Jump;

        assert_eq!(
            loop_step(Jump(LoopControl::Break(1))),
            LoopStep::Stop(ExecStatus::SUCCESS)
        );
        assert_eq!(loop_step(Jump(LoopControl::Continue(1))), LoopStep::Next);
        assert_eq!(
            loop_step(Jump(LoopControl::Break(3))),
            LoopStep::Stop(Jump(LoopControl::Break(2)))
        );
        assert_eq!(
            loop_step(Jump(LoopControl::Continue(2))),
            LoopStep::Stop(Jump(LoopControl::Continue(1)))
        );

        let interrupted = ExecStatus::Signaled(Signal::SIGINT);
        assert_eq!(loop_step(interrupted), LoopStep::Stop(interrupted));
        assert_eq!(
            loop_step(ExecStatus::FAILURE),
            LoopStep::Ran(ExecStatus::FAILURE)
        );
    }

    #[test]
    fn finds_the_here_documents_of_a_line() {
        let found = |line: &str| here_documents(line);

        assert_eq!(found("cat <<EOF\n"), [("EOF".to_string(), false)]);
        assert_eq!(
            found("a <<-'E 1' 3<< \"x\"y; b <<\\z\n"),
            [
                ("E 1".to_string(), true),
                ("xy".to_string(), false),
                ("z".to_string(), false)
            ]
        );
        // Not here-documents: a here-string, text in quotes, a comment.
        assert!(found("a <<<x").is_empty());
        assert!(found("echo '<<A' \"<<B\" \\<<C # <<D\n").is_empty());
    }

    #[test]
    fn continuations_are_not_joined_in_a_body() {
        let lines: Vec<String> = ["a \\\n", "b <<E\n", "x\\\n", "y\n", "E\n", "c \\\n", "d\n"]
            .map(String::from)
            .to_vec();

        assert_eq!(
            join_continuations(&lines),
            ["a b <<E\n", "x\\\n", "y\n", "E\n", "c d\n"]
        );
    }
}
