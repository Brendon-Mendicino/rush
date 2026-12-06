use std::{
    collections::{BTreeMap, BTreeSet},
    env, fmt, fs, io,
    ops::{Deref, DerefMut},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::PathBuf,
    rc::Rc,
};

use crate::{
    diagnostic::Diagnostics,
    expansion::Ifs,
    history::History,
    nix::{self, Pid, SigHandler, Signal},
    syntax::{Parameter, Special},
};

/// The value of a shell variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// No value, only attributes: `export X` or `readonly X` before `X` is
    /// assigned. `$X` expands to nothing, `${X-word}` to `word`, and it is not
    /// passed to the children.
    Unset,
    /// A value, possibly empty: after `X=` the variable is set but null,
    /// `${X-word}` expands to nothing and `${X:-word}` to `word`.
    Set(String),
}

/// The attributes of a shell variable, independent of each other and of the
/// value. None of them can be removed, except by `unset`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VarAttr {
    /// Passed to the environment of the child processes, when it has a value
    /// (`export`).
    pub exported: bool,
    /// The value can't change and the variable can't be unset (`readonly`). The
    /// export attribute can still be added.
    pub readonly: bool,
}

/// A shell variable. Every combination of value and attributes can happen:
///
/// | value  | exported | readonly | reached by                  | children | assign | unset |
/// |--------|----------|----------|-----------------------------|----------|--------|-------|
/// | Unset  |          |          | not stored: never set, or `unset X` | no | yes | yes |
/// | Unset  | x        |          | `export X`                  | no       | yes, then exported | yes |
/// | Unset  |          | x        | `readonly X`                | no       | error  | error |
/// | Unset  | x        | x        | `export X; readonly X`      | never    | error  | error |
/// | Set(v) |          |          | `X=v`                       | no       | yes    | yes   |
/// | Set(v) | x        |          | `export X=v`, the environment | yes    | yes, stays exported | yes |
/// | Set(v) |          | x        | `readonly X=v`              | no       | error  | error |
/// | Set(v) | x        | x        | `export X=v; readonly X`    | yes      | error  | error |
///
/// An "error" is a variable assignment error ([`ReadonlyError`], POSIX §2.8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub value: Value,
    pub attr: VarAttr,
}

/// All the shell variables, exported or not, sorted by name (for `set`,
/// `export -p`, `readonly -p`). A variable `Unset` without attributes is never
/// stored: it is the same as one the shell never heard of.
#[derive(Debug, Clone, Default)]
pub struct ShellEnv {
    vars: BTreeMap<String, Var>,
    /// `set -a`: every variable that is assigned gets the export attribute.
    /// Kept here, with the variables, so no way of assigning one can skip it.
    allexport: bool,
    /// `OPTIND` was assigned since `getopts` last looked: it starts over, at
    /// the first character of the argument (`getopts` keeps its place inside a
    /// group of options like `-abc`, which no variable can say).
    optind_assigned: bool,
}

/// An assignment to, or the `unset` of, a readonly variable: a variable
/// assignment error (§2.8.1), which exits a non-interactive shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadonlyError {
    pub name: String,
}

/// An option of `set` (and of the shell's invocation). The order is the one of
/// the letters, for `$-`; the last three have only a long name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShellOption {
    /// `-a`: export every variable that is assigned.
    Allexport,
    /// `-b`: report background jobs as soon as they change.
    Notify,
    /// `-C`: `>` doesn't overwrite an existing file.
    Noclobber,
    /// `-e`: exit when a command fails.
    Errexit,
    /// `-f`: no pathname expansion.
    Noglob,
    /// `-h`: remember where utilities are when functions are defined.
    Hashall,
    /// `-m`: job control. On in an interactive shell.
    Monitor,
    /// `-n`: read commands without running them.
    Noexec,
    /// `-u`: expanding an unset parameter is an error.
    Nounset,
    /// `-v`: write the input to stderr as it is read.
    Verbose,
    /// `-x`: write each command to stderr before running it.
    Xtrace,
    /// `-o ignoreeof`: an interactive shell doesn't exit at EOF.
    Ignoreeof,
    /// `-o nolog`: no function definitions in the history.
    Nolog,
    /// `-o vi`: vi-style line editing.
    Vi,
    /// `-o posix` (`rush --posix`, `POSIXLY_CORRECT` at startup): the shell
    /// keeps to POSIX where rush would go beyond it. Today it only picks the
    /// error format: the one-line `rush: <message>` instead of the rustc-like
    /// diagnostic with the source and a mark under what failed.
    Posix,
}

/// What a trap is set on (`trap action condition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrapCondition {
    /// `EXIT` (`0`): when the shell exits.
    Exit,
    Signal(Signal),
}

/// What a trap does. A condition without a trap has the default action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrapAction {
    /// `trap '' condition`.
    Ignore,
    /// The command to run, with `eval`.
    Command(String),
}

#[derive(Debug)]
pub struct Shell {
    pub pgid: Pid,
    pub terminal: RawFd,
    pub is_interactive: bool,
    /// Job control is on (`set -m`, which an interactive shell starts with, when
    /// it has a terminal): the jobs get process groups of their own and the
    /// terminal. Independent of `is_interactive`; false in forked children.
    /// Read it with [`Shell::job_control`].
    job_control: bool,
    /// The shell ignores the job-control signals (`SIGINT`, `SIGTSTP`...), so
    /// the programs it starts must get them back to the default. Set by
    /// `init_job_control`, which an interactive shell runs at startup and `set
    /// -m` the first time; `set +m` in an interactive shell leaves it set.
    ignores_job_signals: bool,
    // TODO: decide if tmodes should be incorporated in a safe struct
    /// Terminal modes of the shell, saved at startup. `None` when the shell is
    /// not interactive or they could not be read.
    pub tmodes: Option<libc::termios>,
    pub env: ShellEnv,
    /// `$0`: how the shell was called, the script's path, or the name given
    /// after `-c string`.
    pub name: String,
    /// `$1`, `$2`... (`$#`, `$@`, `$*`): the arguments of the shell, then the
    /// ones of `set`.
    pub positional: Vec<String>,
    /// `$?`: the exit status of the most recent pipeline.
    pub last_status: i32,
    /// `$$`: the pid of the shell. A subshell keeps the one of its parent.
    pub pid: Pid,
    /// `$!`: the pid of the most recent background command, if any.
    pub last_async: Option<Pid>,
    /// The options that are on (`$-`, `set -o`), changed by
    /// [`Shell::set_option`] (which keeps `Monitor` and `Allexport` in step
    /// with the state they stand for).
    pub options: BTreeSet<ShellOption>,
    /// The aliases (§2.3.1), by name: set by `alias`, substituted by the parser
    /// (`alias::substitute`).
    pub aliases: BTreeMap<String, String>,
    /// The traps that are set, changed by [`Shell::set_trap`]; a missing
    /// condition has its default action. A subshell resets the ones that are
    /// not ignored ([`Shell::reset_traps`]).
    pub traps: BTreeMap<TrapCondition, TrapAction>,
    /// The signals that were ignored when the shell started: a trap on one of
    /// them is silently not set (§2.14 `trap`), and they stay ignored.
    startup_ignored: BTreeSet<Signal>,
    /// Where utilities were found in `PATH`, by name: filled when a program is
    /// run by its name and by `hash`, emptied by `hash -r` and when `PATH`
    /// changes. Use [`Shell::hash_table`], which keeps it in step with `PATH`.
    hashed: BTreeMap<String, PathBuf>,
    /// The value `PATH` had when `hashed` was filled (`None`: unset).
    hashed_for: Option<String>,
    /// The functions (§2.9.5), by name. The AST borrows from its input, so a
    /// function keeps the source text of its body (the compound command and its
    /// redirections, printed back by `Display`), parsed again on each call; the
    /// `Rc` lets a call keep the text while the function body redefines or
    /// unsets the function.
    pub functions: BTreeMap<String, Rc<str>>,
    /// `getopts`: how many characters of the argument `OPTIND` names it has
    /// already taken (`-abc` after `a`: 2); 0 at the start of an argument.
    pub getopts_offset: usize,
    /// How errors are written (the format of `set -o posix`, kept in step by
    /// `set_option`), and the texts being run their marks are in.
    pub diagnostics: Diagnostics,
    /// The command history (`fc`), only filled by an interactive shell.
    pub history: History,
}

/// Variables set for the duration of a command (the `VAR=x` prefixes of a
/// regular built-in, §2.9.1), created by [`Shell::set_temporarily`]. It hands
/// out the shell, for the command to run with; dropping it puts back what the
/// variables were, the old value and attributes, or nothing for a variable that
/// didn't exist.
///
/// TODO: decide what happens to these variables when the command itself
/// changes them. Restoring blindly undoes the command's own assignment:
/// - `PWD=/x cd /tmp` leaves the old `PWD` behind, wrong after `cd` changed it
///   (`OLDPWD` too);
/// - `VAR=x read VAR` (BUILTINS.md) loses what `read` assigned, and the same for
///   `getopts` with `OPTIND`/`OPTARG`;
/// - `export`, `readonly`, `unset` and `set` are special built-ins, so their
///   prefixes are not temporary, but a function or `command` (which strips the
///   special properties) could run them while a guard is alive: an `unset VAR`
///   or `export VAR` would be undone, and `readonly VAR` would be overwritten.
#[must_use = "the variables are put back as soon as the guard is dropped"]
#[derive(Debug)]
pub struct TempVarsGuard<'s> {
    shell: &'s mut Shell,
    saved: SavedVars,
}

/// What the variables set by [`Shell::set_vars`] were, to put them back with
/// [`Shell::restore_vars`]: for a caller that can't keep the shell borrowed
/// while the variables are set (a function call).
#[must_use = "the variables stay set until they are restored"]
#[derive(Debug, Default)]
pub struct SavedVars(Vec<(String, Option<Var>)>);

/// Signals ignored by an interactive shell, the children restore them to the default.
pub const JOB_CONTROL_SIGNALS: [Signal; 5] = [
    Signal::SIGINT,
    Signal::SIGQUIT,
    Signal::SIGTSTP,
    Signal::SIGTTIN,
    Signal::SIGTTOU,
];

impl Value {
    /// The value, when it is set.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Unset => None,
            Self::Set(value) => Some(value),
        }
    }
}

impl ShellOption {
    /// Every option, in the order of `$-`.
    pub const ALL: [Self; 15] = [
        Self::Allexport,
        Self::Notify,
        Self::Noclobber,
        Self::Errexit,
        Self::Noglob,
        Self::Hashall,
        Self::Monitor,
        Self::Noexec,
        Self::Nounset,
        Self::Verbose,
        Self::Xtrace,
        Self::Ignoreeof,
        Self::Nolog,
        Self::Vi,
        Self::Posix,
    ];

    /// The letter of `set -x`, if the option has one.
    pub fn letter(self) -> Option<char> {
        Some(match self {
            Self::Allexport => 'a',
            Self::Notify => 'b',
            Self::Noclobber => 'C',
            Self::Errexit => 'e',
            Self::Noglob => 'f',
            Self::Hashall => 'h',
            Self::Monitor => 'm',
            Self::Noexec => 'n',
            Self::Nounset => 'u',
            Self::Verbose => 'v',
            Self::Xtrace => 'x',
            Self::Ignoreeof | Self::Nolog | Self::Vi | Self::Posix => return None,
        })
    }

    /// The name of `set -o name`. `-h` has none in POSIX: `hashall` is bash's.
    pub fn name(self) -> &'static str {
        match self {
            Self::Allexport => "allexport",
            Self::Notify => "notify",
            Self::Noclobber => "noclobber",
            Self::Errexit => "errexit",
            Self::Noglob => "noglob",
            Self::Hashall => "hashall",
            Self::Monitor => "monitor",
            Self::Noexec => "noexec",
            Self::Nounset => "nounset",
            Self::Verbose => "verbose",
            Self::Xtrace => "xtrace",
            Self::Ignoreeof => "ignoreeof",
            Self::Nolog => "nolog",
            Self::Vi => "vi",
            Self::Posix => "posix",
        }
    }

    pub fn from_letter(letter: char) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|opt| opt.letter() == Some(letter))
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|opt| opt.name() == name)
    }

    /// How the option is written on a command line: `-e`, or `-o ignoreeof`.
    pub fn flag(self, on: bool) -> String {
        let sign = if on { '-' } else { '+' };
        match self.letter() {
            Some(letter) => format!("{sign}{letter}"),
            None => format!("{sign}o {}", self.name()),
        }
    }
}

impl ShellEnv {
    /// Create the shell variables from the environment of the process. All of them
    /// are set and exported.
    pub fn from_env() -> Self {
        let mut env = Self::default();

        // Variables that are not valid UTF-8 are skipped, the rest of the shell
        // works only with `str`.
        for (name, value) in env::vars_os() {
            if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
                let attr = VarAttr {
                    exported: true,
                    readonly: false,
                };
                env.vars.insert(
                    name,
                    Var {
                        value: Value::Set(value),
                        attr,
                    },
                );
            }
        }

        env
    }

    /// The value of a variable, when it is set.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).and_then(|var| var.value.as_str())
    }

    /// The variable, also when it has only attributes.
    pub fn var(&self, name: &str) -> Option<&Var> {
        self.vars.get(name)
    }

    /// The variable can be assigned or unset: it is not readonly.
    pub fn check_assignable(&self, name: &str) -> Result<(), ReadonlyError> {
        match self.vars.get(name) {
            Some(var) if var.attr.readonly => Err(ReadonlyError {
                name: name.to_string(),
            }),
            _ => Ok(()),
        }
    }

    /// `name=value`: set the value, keeping the attributes. A new variable gets
    /// none, an exported one stays exported.
    pub fn assign(&mut self, name: &str, value: impl Into<String>) -> Result<(), ReadonlyError> {
        self.check_assignable(name)?;
        let allexport = self.allexport;
        self.optind_assigned |= name == "OPTIND";
        let var = self.entry(name);
        var.value = Value::Set(value.into());
        if allexport {
            var.attr.exported = true;
        }
        Ok(())
    }

    /// Whether `OPTIND` was assigned since the last call, and forget it
    /// (`getopts`).
    pub fn take_optind_assigned(&mut self) -> bool {
        std::mem::take(&mut self.optind_assigned)
    }

    /// `export name[=value]`: add the export attribute, and set the value when
    /// there is one. Without a value an unset variable stays unset.
    pub fn export(&mut self, name: &str, value: Option<String>) -> Result<(), ReadonlyError> {
        if value.is_some() {
            self.check_assignable(name)?;
        }

        let var = self.entry(name);
        var.attr.exported = true;
        if let Some(value) = value {
            var.value = Value::Set(value);
        }
        Ok(())
    }

    /// `readonly name[=value]`: add the readonly attribute, and set the value
    /// when there is one. A variable that is already readonly can't get a value.
    pub fn set_readonly(&mut self, name: &str, value: Option<String>) -> Result<(), ReadonlyError> {
        if value.is_some() {
            self.check_assignable(name)?;
        }

        let allexport = self.allexport;
        let var = self.entry(name);
        var.attr.readonly = true;
        if let Some(value) = value {
            var.value = Value::Set(value);
            // `set -a`: also an assignment (like dash).
            var.attr.exported |= allexport;
        }
        Ok(())
    }

    /// `unset name`: remove the variable, value and attributes. A variable that
    /// doesn't exist is not an error.
    pub fn unset(&mut self, name: &str) -> Result<(), ReadonlyError> {
        self.check_assignable(name)?;
        self.vars.remove(name);
        Ok(())
    }

    /// Every variable, sorted by name, also the ones that have only attributes.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Var)> {
        self.vars.iter().map(|(name, var)| (name.as_str(), var))
    }

    /// The variables passed down to the environment of the children: exported
    /// and set.
    pub fn exported(&self) -> impl Iterator<Item = (&str, &str)> {
        self.iter()
            .filter(|(_, var)| var.attr.exported)
            .filter_map(|(name, var)| Some((name, var.value.as_str()?)))
    }

    /// `IFS`, for field splitting and `$*` (§2.5.3).
    pub fn ifs(&self) -> Ifs {
        Ifs::new(self.get("IFS"))
    }

    /// The variable, created unset and without attributes when missing. The
    /// caller gives it a value or an attribute right away.
    fn entry(&mut self, name: &str) -> &mut Var {
        self.vars.entry(name.to_string()).or_insert(Var {
            value: Value::Unset,
            attr: VarAttr::default(),
        })
    }
}

impl Shell {
    /// Set variables, exported, until the returned guard is dropped (the
    /// `VAR=x` prefixes of a regular built-in, §2.9.1). A readonly variable is
    /// an error, and the ones already set are put back.
    pub fn set_temporarily<'a>(
        &mut self,
        vars: impl IntoIterator<Item = (&'a str, String)>,
    ) -> Result<TempVarsGuard<'_>, ReadonlyError> {
        let saved = self.set_vars(vars)?;

        Ok(TempVarsGuard { shell: self, saved })
    }

    /// Set variables, exported, and give back what they were, for
    /// [`restore_vars`](Self::restore_vars). A readonly variable is an error,
    /// and the ones already set are put back.
    pub fn set_vars<'a>(
        &mut self,
        vars: impl IntoIterator<Item = (&'a str, String)>,
    ) -> Result<SavedVars, ReadonlyError> {
        let mut saved = SavedVars::default();

        for (name, value) in vars {
            if let Err(e) = self.env.check_assignable(name) {
                self.restore_vars(saved);
                return Err(e);
            }

            // Not readonly, it was checked.
            let attr = VarAttr {
                exported: true,
                readonly: false,
            };
            let old = self.env.vars.insert(
                name.to_string(),
                Var {
                    value: Value::Set(value),
                    attr,
                },
            );
            saved.0.push((name.to_string(), old));
        }

        Ok(saved)
    }

    /// Put back the variables [`set_vars`](Self::set_vars) changed.
    pub fn restore_vars(&mut self, saved: SavedVars) {
        let vars = &mut self.env.vars;

        // Backwards: with `x=1 x=2 cmd` the first saved value is the original.
        for (name, var) in saved.0.into_iter().rev() {
            match var {
                Some(var) => vars.insert(name, var),
                None => vars.remove(&name),
            };
        }
    }

    /// The shell's state at startup. `name` is `$0` and `positional` the
    /// arguments. It is interactive when it reads commands from a terminal
    /// (`may_be_interactive`: not with `-c` or a script); then it makes sure it
    /// runs as the foreground job before going on.
    ///
    /// Like sh says, a shell reading its commands from the standard input is
    /// interactive when stdin and stderr are terminals; `forced` (`rush -i`)
    /// makes it interactive anyway, also with `-c` or a script. Job control
    /// needs a terminal on stdin: without one an interactive shell has none.
    pub fn new(
        may_be_interactive: bool,
        forced: bool,
        name: String,
        positional: Vec<String>,
    ) -> Self {
        // See if we are running interactively.
        let terminal = io::stdin().as_raw_fd();
        let is_tty = nix::isatty(terminal);
        let is_interactive =
            forced || (may_be_interactive && is_tty && nix::isatty(io::stderr().as_raw_fd()));

        // TODO: dont use with_env, return the shell directly at the end, where the way we build it
        // is explicit
        let mut shell = Self::with_env(ShellEnv::from_env(), name, positional);
        shell.terminal = terminal;
        shell.is_interactive = is_interactive;
        shell.init_variables();

        // Before the job-control signals are ignored by the shell itself.
        // `SIGPIPE` is ignored by Rust's runtime, not by whoever started the
        // shell: programs get it back as default.
        shell.startup_ignored = (1..32)
            .filter_map(|n| Signal::try_from(n).ok())
            .filter(|&sig| sig != Signal::SIGPIPE && nix::is_ignored(sig))
            .collect();

        if is_interactive && is_tty {
            shell.init_job_control();
            shell.job_control = true;
            shell.options.insert(ShellOption::Monitor);
        }

        shell
    }

    /// A non-interactive shell with these variables, before any startup work
    /// (no startup variables, no terminal): also for tests.
    pub fn with_env(env: ShellEnv, name: String, positional: Vec<String>) -> Self {
        Self {
            pgid: nix::getpgrp(),
            terminal: libc::STDIN_FILENO,
            is_interactive: false,
            job_control: false,
            ignores_job_signals: false,
            tmodes: None,
            env,
            name,
            positional,
            last_status: 0,
            pid: Pid::this(),
            last_async: None,
            options: BTreeSet::new(),
            aliases: BTreeMap::new(),
            history: History::new(),
            traps: BTreeMap::new(),
            startup_ignored: BTreeSet::new(),
            hashed: BTreeMap::new(),
            hashed_for: None,
            functions: BTreeMap::new(),
            getopts_offset: 0,
            diagnostics: Diagnostics::new(false),
        }
    }

    /// The variables the shell sets when it starts (sh, "Shell Variables").
    /// None of them is readonly yet, so the assignments can't fail.
    fn init_variables(&mut self) {
        // The environment's IFS is ignored, like bash and dash do (and POSIX
        // Issue 8): a script can't be fooled into splitting differently.
        let _ = self.env.assign("IFS", Ifs::DEFAULT);
        let _ = self.env.assign("PPID", Pid::parent().as_raw().to_string());
        let _ = self.env.assign("OPTIND", "1");

        // Like bash: `POSIXLY_CORRECT` in the environment at startup is
        // `set -o posix`.
        if self.env.get("POSIXLY_CORRECT").is_some() {
            let _ = self.set_option(ShellOption::Posix, true);
        }

        // PWD: kept when it names the working directory the way `cd` would
        // have set it, otherwise the real path.
        let inherited = self.env.get("PWD").filter(|pwd| names_cwd(pwd)).is_some();
        if !inherited && let Ok(cwd) = env::current_dir() {
            let _ = self.env.assign("PWD", cwd.to_string_lossy());
        }
    }

    /// The value of a parameter (§2.5), `None` when it is unset: a variable
    /// without a value, a position past `$#`, `$@` and `$*` without positional
    /// parameters, `$!` before any background command.
    pub fn parameter(&self, param: &Parameter) -> Option<String> {
        let positional = &self.positional;

        match *param {
            Parameter::Name(name) => self.env.get(name).map(String::from),
            Parameter::Positional(n) => positional.get(n - 1).cloned(),
            Parameter::Special(special) => match special {
                Special::At => (!positional.is_empty()).then(|| positional.join(" ")),
                Special::Star => {
                    (!positional.is_empty()).then(|| positional.join(&self.env.ifs().separator()))
                }
                Special::Hash => Some(positional.len().to_string()),
                Special::Question => Some(self.last_status.to_string()),
                Special::Hyphen => Some(self.option_flags()),
                Special::Dollar => Some(self.pid.as_raw().to_string()),
                Special::Bang => self.last_async.map(|pid| pid.as_raw().to_string()),
                Special::Zero => Some(self.name.clone()),
            },
        }
    }

    /// The table of remembered utility locations. A change of `PATH` since it
    /// was filled empties it first (the check is by value, so, unlike dash,
    /// assigning `PATH` its own value keeps the table).
    pub fn hash_table(&mut self) -> &mut BTreeMap<String, PathBuf> {
        let path = self.env.get("PATH");
        if self.hashed_for.as_deref() != path {
            self.hashed.clear();
            self.hashed_for = path.map(String::from);
        }
        &mut self.hashed
    }

    /// `$-`: the letters of the options that are on, `i` first when
    /// interactive.
    pub fn option_flags(&self) -> String {
        let interactive = self.is_interactive.then_some('i');
        let letters = self.options.iter().filter_map(|opt| opt.letter());

        interactive.into_iter().chain(letters).collect()
    }

    /// Whether job control is on (`set -m`).
    pub fn job_control(&self) -> bool {
        self.job_control
    }

    /// Whether the shell ignores the job-control signals: the programs it
    /// starts must be given the default handling back.
    pub fn ignores_job_signals(&self) -> bool {
        self.ignores_job_signals
    }

    /// Enter a command in the history list, keeping `HISTSIZE` entries
    /// ([`History::DEFAULT_SIZE`] when it is unset or not a number).
    pub fn add_history(&mut self, command: &str) {
        let size = self
            .env
            .get("HISTSIZE")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(History::DEFAULT_SIZE);
        self.history.add(command, size);
    }

    /// Set (`Some`) or reset (`None`, the default action) the trap of a
    /// condition, and the disposition of its signal: `Catch` for a command
    /// (the executor runs it, `Executor::run_traps`), ignored for `''`. Does
    /// nothing, silently, for a signal that was ignored when a non-interactive
    /// shell started (§2.14 `trap`).
    pub fn set_trap(&mut self, condition: TrapCondition, action: Option<TrapAction>) {
        if let TrapCondition::Signal(sig) = condition
            && !self.is_interactive
            && self.startup_ignored.contains(&sig)
        {
            return;
        }

        match action {
            Some(action) => self.traps.insert(condition, action),
            None => self.traps.remove(&condition),
        };

        if let TrapCondition::Signal(sig) = condition {
            self.apply_signal(sig);
        }
    }

    /// Put the disposition of the signal as its trap says: caught for a
    /// command, ignored for `''`; without a trap what the shell itself wants,
    /// ignored when it was at startup or for the job-control signals of an
    /// interactive shell, the default otherwise.
    pub fn apply_signal(&self, sig: Signal) {
        let handler = match self.traps.get(&TrapCondition::Signal(sig)) {
            Some(TrapAction::Command(_)) => SigHandler::Catch,
            Some(TrapAction::Ignore) => SigHandler::Ignore,
            None if self.startup_ignored.contains(&sig) => SigHandler::Ignore,
            None if self.ignores_job_signals && JOB_CONTROL_SIGNALS.contains(&sig) => {
                SigHandler::Ignore
            }
            None => SigHandler::Default,
        };

        if let Err(e) = nix::signal(sig, handler) {
            eprintln!("signal({sig:?}): {e}");
        }
    }

    /// The signal is ignored by the user (`trap '' sig`) or since the shell
    /// started: a program started by the shell must not get the default back.
    pub fn keeps_ignored(&self, sig: Signal) -> bool {
        self.traps.get(&TrapCondition::Signal(sig)) == Some(&TrapAction::Ignore)
            || self.startup_ignored.contains(&sig)
    }

    /// Whether a command is trapped on the signal.
    pub fn has_trap(&self, sig: Signal) -> bool {
        matches!(
            self.traps.get(&TrapCondition::Signal(sig)),
            Some(TrapAction::Command(_))
        )
    }

    /// Whether any signal has a command trapped.
    pub fn has_signal_traps(&self) -> bool {
        self.traps
            .keys()
            .any(|c| matches!(c, TrapCondition::Signal(sig) if self.has_trap(*sig)))
    }

    /// Entering a subshell (§2.12): the traps that are not ignored go back to
    /// the default action, the ignored ones stay (`$(trap)` lists only those,
    /// like dash, which POSIX allows). The signals ignored in the parent stay
    /// so, and what it caught gets its default disposition.
    pub fn reset_traps(&mut self) {
        let caught: Vec<Signal> = self
            .traps
            .iter()
            .filter_map(|(condition, action)| match (condition, action) {
                (TrapCondition::Signal(sig), TrapAction::Command(_)) => Some(*sig),
                _ => None,
            })
            .collect();

        self.traps.retain(|_, action| *action == TrapAction::Ignore);
        for sig in caught {
            self.apply_signal(sig);
        }
    }

    /// The child of a non-interactive shell that runs a list asynchronously
    /// ignores `SIGINT` and `SIGQUIT` (§2.11), and can't trap them.
    pub fn ignore_at_start(&mut self, sigs: &[Signal]) {
        self.startup_ignored.extend(sigs);
    }

    /// Stop using job control, in a forked child: it keeps the process group
    /// and the signals handling it was forked with, but never touches the
    /// terminal.
    pub fn leave_job_control(&mut self) {
        self.is_interactive = false;
        self.job_control = false;
        self.ignores_job_signals = false;
        self.pgid = nix::getpgrp();
    }

    /// `set -n` does nothing in an interactive shell (sh, `-n`: "ignored if
    /// the shell is interactive"), so a typo can't leave it unusable.
    pub fn noexec(&self) -> bool {
        self.options.contains(&ShellOption::Noexec) && !self.is_interactive
    }

    /// `set -o posix`: errors are the one-line messages of POSIX shells.
    pub fn posix(&self) -> bool {
        self.options.contains(&ShellOption::Posix)
    }

    /// Whether an option is on.
    pub fn has_option(&self, opt: ShellOption) -> bool {
        self.options.contains(&opt)
    }

    /// Turn an option on or off (`set -e`, `set +e`, `rush -e`). The error is
    /// the message, for `-m` without a terminal: like dash ("can't access tty;
    /// job control turned off") the option stays off.
    pub fn set_option(&mut self, opt: ShellOption, on: bool) -> Result<(), String> {
        match opt {
            ShellOption::Monitor => return self.set_monitor(on),
            ShellOption::Allexport => self.env.allexport = on,
            ShellOption::Posix => self.diagnostics.set_posix(on),
            _ => {}
        }

        if on {
            self.options.insert(opt);
        } else {
            self.options.remove(&opt);
        }
        Ok(())
    }

    /// `set -m` / `set +m`. Turning job control on needs a terminal on stdin,
    /// and takes it like an interactive shell does at startup (once: the
    /// signals stay ignored after a `+m` in an interactive shell). Turning it
    /// off in a shell that isn't interactive gives the signals back.
    fn set_monitor(&mut self, on: bool) -> Result<(), String> {
        if on {
            if self.job_control {
                return Ok(());
            }
            if !nix::isatty(libc::STDIN_FILENO) {
                return Err("can't access tty; job control turned off".to_string());
            }
            if !self.ignores_job_signals {
                self.init_job_control();
            }
            self.job_control = true;
            self.options.insert(ShellOption::Monitor);
        } else {
            self.job_control = false;
            self.options.remove(&ShellOption::Monitor);

            if !self.is_interactive && self.ignores_job_signals {
                for sig in JOB_CONTROL_SIGNALS {
                    let _ = nix::signal(sig, SigHandler::Default);
                }
                self.ignores_job_signals = false;
            }
        }
        Ok(())
    }

    /// The fds the shell opened for itself (the copy of the terminal). They are
    /// not the user's: redirections must not use them (`n>&m`).
    pub fn internal_fds(&self) -> Vec<RawFd> {
        // Without job control the "terminal" is just stdin.
        if self.terminal > libc::STDERR_FILENO {
            vec![self.terminal]
        } else {
            Vec::new()
        }
    }

    fn init_job_control(&mut self) {
        self.ignores_job_signals = true;

        // Keep the terminal on an fd of its own: children take the terminal in
        // `pre_exec`, when their stdin may already be a pipe or /dev/null.
        // Close-on-exec keeps it from leaking into the programs. Once: a later
        // `set -m` after a `set +m` finds it done.
        if self.terminal <= libc::STDERR_FILENO {
            match nix::dup_cloexec(self.terminal, 10) {
                Ok(fd) => self.terminal = fd,
                Err(e) => eprintln!("fcntl({}, F_DUPFD_CLOEXEC): {e}", self.terminal),
            }
        }

        // Loop until we are in the foreground.
        loop {
            self.pgid = nix::getpgrp();

            match nix::tcgetpgrp(self.terminal) {
                Ok(fg_pgid) if fg_pgid == self.pgid => break,
                Ok(_) => {
                    let _ = nix::kill(Pid::from_raw(-self.pgid.as_raw()), Signal::SIGTTIN);
                }
                Err(e) => {
                    eprintln!("tcgetpgrp({}): {e}", self.terminal);
                    break;
                }
            }
        }

        // Ignore interactive and job-control signals.
        // TODO: check how to handle SIGCHLD
        for sig in JOB_CONTROL_SIGNALS {
            if let Err(e) = nix::signal(sig, SigHandler::Ignore) {
                eprintln!("signal({sig:?}): {e}");
            }
        }

        // Put ourselves in our own process group. A session leader (e.g. a shell
        // started by `script`) already leads its group, and setpgid would fail
        // with EPERM.
        let pid = Pid::this();
        if self.pgid != pid {
            match nix::setpgid(pid, pid) {
                Ok(()) => self.pgid = pid,
                Err(e) => {
                    eprintln!("Couldn't put the shell in its own process group: {e}");
                    self.pgid = nix::getpgrp();
                }
            }
        }

        // Grab control of the terminal.
        if let Err(e) = nix::tcsetpgrp(self.terminal, self.pgid) {
            eprintln!("tcsetpgrp({}, {}): {e}", self.terminal, self.pgid.as_raw());
        }

        // Save default terminal attributes for shell.
        self.tmodes = match nix::tcgetattr(self.terminal) {
            Ok(tmodes) => Some(tmodes),
            Err(e) => {
                eprintln!("tcgetattr({}): {e}", self.terminal);
                None
            }
        };
    }
}

impl Deref for TempVarsGuard<'_> {
    type Target = Shell;

    fn deref(&self) -> &Shell {
        self.shell
    }
}

impl DerefMut for TempVarsGuard<'_> {
    fn deref_mut(&mut self) -> &mut Shell {
        self.shell
    }
}

impl Drop for TempVarsGuard<'_> {
    fn drop(&mut self) {
        let saved = std::mem::take(&mut self.saved);
        self.shell.restore_vars(saved);
    }
}

impl fmt::Display for ReadonlyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: readonly variable", self.name)
    }
}

/// `pwd` is an absolute path to the working directory without `.` or `..`
/// components: what `PWD` may be at startup (sh, "Shell Variables").
fn names_cwd(pwd: &str) -> bool {
    if !pwd.starts_with('/') || pwd.split('/').any(|c| c == "." || c == "..") {
        return false;
    }

    match (fs::metadata(pwd), fs::metadata(".")) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Quote a value so that the shell reads it back as it is: between single
/// quotes, each `'` written as `'\''`. For the listings of `set`, `export -p`
/// and `readonly -p`.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPORTED: VarAttr = VarAttr {
        exported: true,
        readonly: false,
    };

    fn set(value: &str, attr: VarAttr) -> Option<Var> {
        Some(Var {
            value: Value::Set(value.into()),
            attr,
        })
    }

    fn unset(attr: VarAttr) -> Option<Var> {
        Some(Var {
            value: Value::Unset,
            attr,
        })
    }

    fn shell(env: ShellEnv) -> Shell {
        Shell::with_env(env, "rush".into(), Vec::new())
    }

    #[test]
    fn option_letters_and_names_round_trip() {
        for opt in ShellOption::ALL {
            assert_eq!(ShellOption::from_name(opt.name()), Some(opt));
            if let Some(letter) = opt.letter() {
                assert_eq!(ShellOption::from_letter(letter), Some(opt));
            }
        }
        assert_eq!(ShellOption::from_letter('i'), None);
        assert_eq!(ShellOption::Errexit.flag(false), "+e");
        assert_eq!(ShellOption::Vi.flag(true), "-o vi");
    }

    #[test]
    fn option_flags_in_the_order_of_the_letters() {
        let mut shell = shell(ShellEnv::default());
        assert_eq!(shell.option_flags(), "");

        shell
            .options
            .extend([ShellOption::Xtrace, ShellOption::Errexit, ShellOption::Vi]);
        shell.is_interactive = true;
        assert_eq!(shell.option_flags(), "iex");
    }

    #[test]
    fn pwd_must_name_the_cwd_without_dots() {
        let cwd = env::current_dir().unwrap();
        let cwd = cwd.to_str().unwrap();

        assert!(names_cwd(cwd));
        assert!(!names_cwd(&format!("{cwd}/.")));
        assert!(!names_cwd(&format!(
            "{cwd}/../{}",
            cwd.rsplit('/').next().unwrap()
        )));
        assert!(!names_cwd("relative"));
        assert!(!names_cwd("/"));
    }

    #[test]
    fn assign_keeps_the_attributes() {
        let mut env = ShellEnv::default();

        env.export("A", Some("1".into())).unwrap();
        env.assign("A", "2").unwrap();
        env.assign("B", "3").unwrap();

        assert_eq!(env.var("A").cloned(), set("2", EXPORTED));
        assert_eq!(env.var("B").cloned(), set("3", VarAttr::default()));
        assert_eq!(env.var("C"), None);
    }

    #[test]
    fn null_is_not_unset() {
        let mut env = ShellEnv::default();

        env.assign("X", "").unwrap();

        assert_eq!(env.get("X"), Some(""));
        assert_eq!(env.var("X").cloned(), set("", VarAttr::default()));
    }

    #[test]
    fn env_vars_are_external() {
        let env = ShellEnv::from_env();
        let path = env::var("PATH").expect("PATH is set in the test environment");

        assert_eq!(env.get("PATH"), Some(path.as_str()));
        assert!(env.iter().all(|(_, var)| var.attr == EXPORTED));
        assert!(
            env.iter()
                .all(|(_, var)| matches!(var.value, Value::Set(_)))
        );
    }

    #[test]
    fn only_exported_set_vars_are_passed_down() {
        let mut env = ShellEnv::default();

        env.export("ENV", Some("1".into())).unwrap();
        env.assign("LOCAL", "2").unwrap();
        env.export("NO_VALUE", None).unwrap();
        // An assignment to an exported variable keeps it exported.
        env.assign("ENV", "3").unwrap();

        let exported: Vec<_> = env.exported().collect();
        assert_eq!(exported, [("ENV", "3")]);
    }

    #[test]
    fn export_without_a_value_keeps_it_unset() {
        let mut env = ShellEnv::default();

        env.export("X", None).unwrap();

        assert_eq!(env.get("X"), None);
        assert_eq!(env.var("X").cloned(), unset(EXPORTED));

        // Exported as soon as it gets a value.
        env.assign("X", "1").unwrap();
        assert_eq!(env.var("X").cloned(), set("1", EXPORTED));
        assert_eq!(env.exported().collect::<Vec<_>>(), [("X", "1")]);
    }

    #[test]
    fn unset_removes_the_value_and_the_attributes() {
        let mut env = ShellEnv::default();
        env.export("X", Some("1".into())).unwrap();

        env.unset("X").unwrap();
        assert_eq!(env.var("X"), None);

        env.assign("X", "2").unwrap();
        assert_eq!(env.var("X").cloned(), set("2", VarAttr::default()));

        // Nothing to unset is not an error.
        assert_eq!(env.unset("NOPE"), Ok(()));
    }

    #[test]
    fn a_readonly_variable_cant_change() {
        let mut env = ShellEnv::default();
        env.set_readonly("X", Some("1".into())).unwrap();
        let readonly = VarAttr {
            exported: false,
            readonly: true,
        };
        let error = Err(ReadonlyError { name: "X".into() });

        assert_eq!(env.assign("X", "2"), error);
        assert_eq!(env.unset("X"), error);
        assert_eq!(env.export("X", Some("2".into())), error);
        assert_eq!(env.set_readonly("X", Some("2".into())), error);
        assert_eq!(env.var("X").cloned(), set("1", readonly));
        let message = ReadonlyError { name: "X".into() }.to_string();
        assert_eq!(message, "X: readonly variable");

        // The attributes can still be added.
        assert_eq!(env.set_readonly("X", None), Ok(()));
        assert_eq!(env.export("X", None), Ok(()));
        let both = VarAttr {
            exported: true,
            readonly: true,
        };
        assert_eq!(env.var("X").cloned(), set("1", both));
    }

    #[test]
    fn a_readonly_unset_variable_stays_unset() {
        let mut env = ShellEnv::default();

        env.set_readonly("X", None).unwrap();

        assert!(env.assign("X", "1").is_err());
        assert!(env.unset("X").is_err());
        let readonly = VarAttr {
            exported: false,
            readonly: true,
        };
        assert_eq!(env.var("X").cloned(), unset(readonly));
    }

    #[test]
    fn variables_are_sorted() {
        let mut env = ShellEnv::default();
        for name in ["b", "C", "a", "B"] {
            env.assign(name, "").unwrap();
        }

        let names: Vec<_> = env.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["B", "C", "a", "b"]);
    }

    #[test]
    fn temporary_variables_are_restored_on_drop() {
        let mut env = ShellEnv::default();
        env.assign("KEPT", "old").unwrap();
        let mut shell = shell(env);

        {
            let guard = shell
                .set_temporarily([
                    ("KEPT", "new".to_string()),
                    ("NEW", "1".to_string()),
                    ("NEW", "2".to_string()),
                ])
                .unwrap();

            // Exported while the command runs.
            assert_eq!(guard.env.var("KEPT").cloned(), set("new", EXPORTED));
            assert_eq!(guard.env.var("NEW").cloned(), set("2", EXPORTED));
        }

        assert_eq!(
            shell.env.var("KEPT").cloned(),
            set("old", VarAttr::default())
        );
        assert_eq!(shell.env.var("NEW"), None);
    }

    #[test]
    fn a_readonly_temporary_variable_is_refused() {
        let mut env = ShellEnv::default();
        env.assign("A", "old").unwrap();
        env.set_readonly("RO", Some("1".into())).unwrap();
        let mut shell = shell(env);

        let result = shell.set_temporarily([
            ("A", "new".to_string()),
            ("B", "new".to_string()),
            ("RO", "2".to_string()),
        ]);

        assert_eq!(result.err(), Some(ReadonlyError { name: "RO".into() }));
        // The ones set before the error are put back.
        assert_eq!(shell.env.var("A").cloned(), set("old", VarAttr::default()));
        assert_eq!(shell.env.var("B"), None);
        assert_eq!(shell.env.get("RO"), Some("1"));
    }

    #[test]
    fn values_are_quoted_for_reinput() {
        assert_eq!(quote(""), "''");
        assert_eq!(quote("abc"), "'abc'");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("$x `y` \\"), r"'$x `y` \'");
    }
}
