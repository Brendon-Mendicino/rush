//! Errors of the shell, sorted like POSIX §2.8.1 sorts them, and what each one
//! does to the shell.
//!
//! Every module returns an [`Error`], or something that converts into one with
//! `?` (`From`): a `clap::Error`, an `io::Error`, a `String`, a
//! [`ReadonlyError`], a [`JobIdError`], a [`RedirectError`], a [`ParseError`].
//! An `Error` knows its [`Kind`] (which decides whether a non-interactive shell
//! exits), its exit status and its message, `rush: [<command>: ]<message>`. The
//! module that finds the error never prints it nor decides what follows: the
//! executor reports it (`Error::report`, for a built-in on its own stderr) and
//! carries out [`Error::outcome`], the only place where the table below is
//! applied.
//!
//! §2.8.1, "Consequences of Shell Errors":
//!
//! | Error                                           | Non-interactive | Interactive | [`Kind`]                                  |
//! |-------------------------------------------------|-----------------|-------------|-------------------------------------------|
//! | Shell language syntax error                     | shall exit      | not exit    | [`Kind::Syntax`]                          |
//! | Special built-in utility error                  | shall exit      | not exit    | [`Kind::SpecialBuiltin`]                  |
//! | Other utility (not a special built-in) error    | shall not exit  | not exit    | [`Kind::Utility`]                         |
//! | Redirection error with special built-ins        | shall exit      | not exit    | [`Kind::Redirection`] `(SpecialBuiltin)`  |
//! | Redirection error with compound commands        | may exit        | not exit    | [`Kind::Redirection`] `(Compound)`        |
//! | Redirection error with function execution       | may exit        | not exit    | [`Kind::Redirection`] `(Function)`        |
//! | Redirection error with other utilities          | shall not exit  | not exit    | [`Kind::Redirection`] `(Other)`           |
//! | Variable assignment error                       | shall exit      | not exit    | [`Kind::Assignment`]                      |
//! | Expansion error                                 | shall exit      | not exit    | [`Kind::Expansion`]                       |
//! | Command not found                               | may exit        | not exit    | [`Kind::NotFound`]                        |
//!
//! "May exit" is "does not exit", like dash and bash do for the two redirection
//! rows and for a command that is not found (status 127). "If any of the errors
//! shown as 'shall exit' or 'may exit' occur in a subshell environment, the shell
//! shall (respectively, may) exit from the subshell environment with a non-zero
//! status and continue in the environment from which that subshell environment
//! was invoked": a forked child (a subshell, `$(...)`, a command of a pipeline)
//! is never interactive, so it exits the way a script does, and only it. A
//! command of a pipeline whose own words fail (`in_child` of [`Scope`]) does not
//! exit the shell either: the pipeline's other commands go on, and only that
//! command fails.
//!
//! The status of the shell when it exits is the one of dash: 2 for every error
//! that makes it exit (syntax, expansion, assignment, redirection of a special
//! built-in; bash uses 1, 127 for `${x?}`), the status of the utility itself
//! for a special built-in's error (`exit` after `readonly X; unset X` gives 1,
//! a failed `exec` 127/126). Without exiting, the command's status is the
//! error's own: 1, 2 for a syntax error and for what a built-in says (usage),
//! 126 and 127 for a program that can't be run.

use std::{fmt, io, ops::Range, os::fd::RawFd, rc::Rc};

use crate::{
    job::JobIdError,
    nix,
    shell::ReadonlyError,
    source::{SourceText, Span},
    syntax::{Expected, Failure, FailureKind, ParseError},
};

/// What an error is, as §2.8.1 sorts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The input is not shell language.
    Syntax,
    /// A special built-in (and not `command`, which strips the property) failed.
    SpecialBuiltin,
    /// Any other utility failed: a regular built-in, a program, a function.
    Utility,
    /// A redirection could not be set up; what it was for matters.
    Redirection(RedirectContext),
    /// A readonly variable assigned.
    Assignment,
    /// A word could not be expanded (`${x?}`, a bad arithmetic expression).
    Expansion,
    /// The command name finds no program (127), or the program can't be run (126).
    NotFound,
}

/// What a redirection that failed was for: the rows of §2.8.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectContext {
    SpecialBuiltin,
    Compound,
    Function,
    /// A program or a regular built-in.
    Other,
}

/// A redirection that cannot be set up; the command is not run.
#[derive(Debug)]
pub enum RedirectError {
    Open {
        filename: String,
        err: io::Error,
    },
    BadFd(RawFd),
    /// The word of `>&`/`<&` is neither an fd nor `-`, or a target word gives
    /// no field or more than one (`>$EMPTY`).
    BadTarget(String),
    /// The redirections could not be applied to the shell (`RedirectGuard`).
    Apply(io::Error),
    /// The body of a here-document could not be put where the command reads
    /// it (no temporary file).
    HereDocument(io::Error),
}

/// Where an error happens, which the consequence depends on.
#[derive(Debug, Clone, Copy)]
pub struct Scope {
    /// The shell is interactive (never a forked child).
    pub interactive: bool,
    /// The command is part of a pipeline of more than one command, so it has a
    /// subshell environment of its own: an error of its words only fails it.
    pub in_child: bool,
}

/// What the shell does after reporting an error: [`Error::outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The status of the command, or the exit status of the shell.
    pub status: i32,
    /// Leave the current process (the shell, or the forked child that met it).
    pub exit: bool,
}

/// An error of any kind: see the module.
#[derive(Debug)]
pub struct Error {
    kind: Kind,
    status: i32,
    /// The utility it is about, put before the message.
    command: Option<String>,
    body: Body,
    /// What in the source it is about, for the rich diagnostic (see
    /// `diagnostic`): set by whoever knows, the innermost first. A [`Span`] is
    /// resolved when the error is reported: against `source`, or the texts
    /// the executor is running (`Diagnostics::enter`).
    marks: Vec<Mark>,
    /// The text the marks are in, when the error leaves it before it is
    /// reported (a syntax error).
    source: Option<Rc<SourceText>>,
}

/// A part of the source an error is about, not resolved yet.
#[derive(Debug, Clone)]
struct Mark {
    span: Span,
    message: String,
    primary: bool,
}

/// The text an error is about and the marks to draw under it.
#[derive(Debug)]
pub struct Location {
    pub source: Rc<SourceText>,
    /// The primary label first.
    pub labels: Vec<Label>,
}

/// A mark under a part of the source: `^^^` for the primary one, `---` for
/// the others, with a message (may be empty).
#[derive(Debug, Clone)]
pub struct Label {
    /// Where it goes in the text as written.
    pub range: Range<usize>,
    pub message: String,
    pub primary: bool,
}

#[derive(Debug)]
enum Body {
    Message(String),
    /// Invalid options or operands, found by clap: printed as clap formats it
    /// (`--help` is an error for clap too).
    Usage(clap::Error),
}

impl Error {
    /// An error of a utility with its own status. Built-ins return it; the
    /// executor makes it a special built-in's error ([`Error::in_utility`]).
    pub fn new(status: i32, message: impl Into<String>) -> Self {
        Self {
            kind: Kind::Utility,
            status,
            command: None,
            body: Body::Message(message.into()),
            marks: Vec::new(),
            source: None,
        }
    }

    /// A word that can't be expanded. The message, without `rush: `.
    pub fn expansion(message: impl Into<String>) -> Self {
        Self {
            kind: Kind::Expansion,
            status: 1,
            ..Self::new(1, message)
        }
    }

    /// A system call of the shell itself failed: `rush: <what>: <strerror>`.
    pub fn system(what: impl fmt::Display, err: &io::Error) -> Self {
        Self::new(1, format!("{what}: {}", nix::error_message(err)))
    }

    /// A program that could not be spawned. The status follows other shells: 127
    /// when it does not exist, 126 when it cannot be executed.
    pub fn spawn(program: &str, err: &io::Error) -> Self {
        let message = nix::error_message(err);
        let (kind, status, message) = match err.kind() {
            io::ErrorKind::NotFound if !program.contains('/') => {
                (Kind::NotFound, 127, "command not found".to_string())
            }
            io::ErrorKind::NotFound => (Kind::NotFound, 127, message),
            io::ErrorKind::PermissionDenied => (Kind::NotFound, 126, message),
            _ => (Kind::Utility, 1, message),
        };

        Self {
            kind,
            command: Some(program.to_string()),
            ..Self::new(status, message)
        }
    }

    /// The same error, in a utility: it is the utility's own error, a special
    /// built-in's when `special` (a utility run through `command` is not).
    /// Applied by the executor to what a built-in returns (a readonly variable
    /// `export` assigns is an error of `export`, not an assignment error), to
    /// a failed `exec`, and to the syntax error of `eval` and `.`. A redirection
    /// error is told apart by [`Error::in_context`] instead.
    pub fn in_utility(mut self, special: bool) -> Self {
        if matches!(
            self.kind,
            Kind::Utility | Kind::Assignment | Kind::NotFound | Kind::Syntax
        ) {
            self.kind = if special {
                Kind::SpecialBuiltin
            } else {
                Kind::Utility
            };
        }
        self
    }

    /// The same error with what a redirection was for, when it is one.
    pub fn in_context(mut self, context: RedirectContext) -> Self {
        if let Kind::Redirection(_) = self.kind {
            self.kind = Kind::Redirection(context);
        }
        self
    }

    /// The same error about `command`, unless it already says which.
    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command.get_or_insert_with(|| command.into());
        self
    }

    /// The same error, about the text at `span` (a node's: `Spanned::span`)
    /// with `label` under it, unless it already says what it is about (the
    /// innermost place wins: the `${u?}` in a word, rather than the word).
    /// Nothing changes without a span (a built-in run without a source, the
    /// end of the input where no token is).
    pub fn at(mut self, span: impl Into<Option<Span>>, label: impl Into<String>) -> Self {
        if !self.marks.iter().any(|mark| mark.primary)
            && let Some(span) = span.into()
        {
            self.marks.insert(
                0,
                Mark {
                    span,
                    message: label.into(),
                    primary: true,
                },
            );
        }
        self
    }

    /// The same error with another mark, `---` under the text at `span`.
    pub fn secondary(mut self, span: impl Into<Option<Span>>, label: impl Into<String>) -> Self {
        if let Some(span) = span.into() {
            self.marks.push(Mark {
                span,
                message: label.into(),
                primary: false,
            });
        }
        self
    }

    /// The same error, its marks in `source`: for an error that leaves the
    /// text it is about before it is reported (a syntax error).
    pub fn in_source(mut self, source: &Rc<SourceText>) -> Self {
        self.source.get_or_insert_with(|| Rc::clone(source));
        self
    }

    /// Where the error is: its marks resolved against its own source
    /// ([`in_source`](Self::in_source)), or else the text `running` finds
    /// for them (`Diagnostics::source_of`, the texts being run).
    pub fn location(
        &self,
        running: impl FnOnce(Span) -> Option<Rc<SourceText>>,
    ) -> Option<Location> {
        let primary = self.marks.iter().find(|mark| mark.primary)?;
        let source = match &self.source {
            Some(source) => Rc::clone(source),
            None => running(primary.span)?,
        };
        let labels = self
            .marks
            .iter()
            .filter_map(|mark| {
                Some(Label {
                    range: source.range(mark.span)?,
                    message: mark.message.clone(),
                    primary: mark.primary,
                })
            })
            .collect::<Vec<_>>();

        labels
            .first()
            .is_some_and(|label| label.primary)
            .then_some(Location { source, labels })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The status of the command that failed with it, when the shell goes on.
    pub fn status(&self) -> i32 {
        self.status
    }

    /// The error clap found, when this is one (a built-in's usage error, or its
    /// `--help`).
    pub fn usage(&self) -> Option<&clap::Error> {
        match &self.body {
            Body::Usage(e) => Some(e),
            Body::Message(_) => None,
        }
    }

    /// What §2.8.1 says to do after the error (see the table of the module).
    pub fn outcome(&self, scope: Scope) -> Outcome {
        let shall_exit = match self.kind {
            Kind::Syntax | Kind::SpecialBuiltin | Kind::Assignment | Kind::Expansion => true,
            Kind::Redirection(context) => context == RedirectContext::SpecialBuiltin,
            // "May exit" is not exiting, like dash and bash.
            Kind::Utility | Kind::NotFound => false,
        };
        // An error of a command's words fails only the command of a pipeline,
        // which is a subshell environment of its own; the error of a utility
        // that ran there ends the child through `exit` all the same.
        let in_child = scope.in_child
            && matches!(
                self.kind,
                Kind::Expansion | Kind::Assignment | Kind::Redirection(_)
            );

        if !shall_exit || scope.interactive || in_child {
            // The command of a pipeline would have exited its subshell
            // environment with 2, like dash.
            let status = if shall_exit && in_child {
                2
            } else {
                self.status
            };
            return Outcome {
                status,
                exit: false,
            };
        }

        Outcome {
            status: match self.kind {
                Kind::SpecialBuiltin => self.status,
                _ => 2,
            },
            exit: true,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(command) = &self.command {
            write!(f, "{command}: ")?;
        }
        match &self.body {
            Body::Message(message) => f.write_str(message),
            Body::Usage(e) => write!(f, "{e}"),
        }
    }
}

impl fmt::Display for RedirectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Apply(err) => write!(f, "{}", nix::error_message(err)),
            Self::HereDocument(err) => {
                write!(f, "here-document: {}", nix::error_message(err))
            }
            Self::Open { filename, err } => {
                write!(f, "{filename}: {}", nix::error_message(err))
            }
            Self::BadFd(fd) => write!(f, "{fd}: Bad file descriptor"),
            // Digits that don't fit an fd.
            Self::BadTarget(word)
                if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) =>
            {
                write!(f, "{word}: Bad file descriptor")
            }
            Self::BadTarget(word) => write!(f, "{word}: ambiguous redirect"),
        }
    }
}

impl From<clap::Error> for Error {
    fn from(e: clap::Error) -> Self {
        Self {
            body: Body::Usage(e),
            ..Self::new(2, "")
        }
    }
}

/// A system call failed: the message is the one of C's `strerror`.
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::new(1, nix::error_message(&e))
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::new(1, message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::new(1, message)
    }
}

/// A change to a readonly variable, `X: readonly variable`: a variable
/// assignment error.
impl From<ReadonlyError> for Error {
    fn from(e: ReadonlyError) -> Self {
        Self {
            kind: Kind::Assignment,
            ..Self::new(1, e.to_string())
        }
    }
}

/// A job ID that doesn't name a job: an error of the utility that was given it.
impl From<JobIdError> for Error {
    fn from(e: JobIdError) -> Self {
        Self::new(1, e.to_string())
    }
}

impl From<RedirectError> for Error {
    fn from(e: RedirectError) -> Self {
        Self {
            kind: Kind::Redirection(RedirectContext::Other),
            ..Self::new(1, e.to_string())
        }
    }
}

/// Input that is not shell language: status 2, like dash. The message stays
/// the one of POSIX mode; the mark says what was found where, and what was
/// expected there.
impl From<ParseError> for Error {
    fn from(e: ParseError) -> Self {
        let error = Self {
            kind: Kind::Syntax,
            ..Self::new(2, e.to_string())
        };

        match e {
            ParseError::BadSubstitution(at) => error.at(at, "not a parameter expansion"),
            ParseError::Incomplete(failure) | ParseError::Unexpected(failure) => match failure {
                Some(failure) => {
                    let error = error.at(failure.span, failure_label(&failure));
                    match failure.open {
                        Some((at, what)) => {
                            error.secondary(at, format!("this {what} is never closed"))
                        }
                        None => error,
                    }
                }
                None => error,
            },
        }
    }
}

/// Say what an io error was about: `cd: nope: No such file or directory`.
pub trait Context<T> {
    fn context(self, what: impl fmt::Display) -> Result<T, Error>;
}

impl<T> Context<T> for io::Result<T> {
    fn context(self, what: impl fmt::Display) -> Result<T, Error> {
        self.map_err(|e| Error::system(what, &e))
    }
}

/// What the mark of a syntax error says: `` unexpected `fi`, expected
/// `then` ``. Only a few alternatives are listed: a long list says little.
fn failure_label(failure: &Failure) -> String {
    let found = match failure.text.as_str() {
        _ if failure.kind == FailureKind::AtEnd => "the input ends here".to_string(),
        "\n" => "unexpected newline".to_string(),
        text => format!("unexpected `{text}`"),
    };

    // What they say, once each: the reserved word `}` and the `}` of a
    // `${...}` read the same.
    let named = |keep: fn(&Expected) -> bool| {
        let mut names: Vec<String> = Vec::new();
        for expected in failure.expected.iter().filter(|expected| keep(expected)) {
            let name = expected.to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    };

    // A command covers the reserved words and `(` that can start one; what
    // ends a construct is worth naming next to it (`if a; b; fi` lacks its
    // `then`).
    if failure.expected.contains(&Expected::Command) {
        let closers = named(|expected| expected.closes());
        return match closers.as_slice() {
            [] => format!("{found}, expected a command"),
            _ => format!("{found}, expected {} or a command", closers.join(", ")),
        };
    }

    let expected = named(|_| true);
    match expected.as_slice() {
        [] => found,
        [one] => format!("{found}, expected {one}"),
        [first @ .., last] if expected.len() <= 4 => {
            format!("{found}, expected one of {}, or {last}", first.join(", "))
        }
        _ => found,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPT: Scope = Scope {
        interactive: false,
        in_child: false,
    };
    const INTERACTIVE: Scope = Scope {
        interactive: true,
        in_child: false,
    };
    const PIPELINE: Scope = Scope {
        interactive: false,
        in_child: true,
    };

    fn redirection(context: RedirectContext) -> Error {
        Error::from(RedirectError::BadFd(9)).in_context(context)
    }

    fn exits(error: &Error, scope: Scope) -> bool {
        error.outcome(scope).exit
    }

    #[test]
    fn the_table_of_2_8_1() {
        let syntax = Error::from(ParseError::Unexpected(None));
        let special = Error::new(3, "x").in_utility(true);
        let utility = Error::new(3, "x").in_utility(false);
        let assignment = Error::from(ReadonlyError { name: "X".into() });
        let expansion = Error::expansion("x");
        let missing = Error::spawn("nope", &io::Error::from(io::ErrorKind::NotFound));

        for shall in [&syntax, &special, &assignment, &expansion] {
            assert!(exits(shall, SCRIPT), "{shall}");
            assert!(!exits(shall, INTERACTIVE), "{shall}");
        }
        for not in [&utility, &missing] {
            assert!(!exits(not, SCRIPT), "{not}");
        }

        assert!(exits(&redirection(RedirectContext::SpecialBuiltin), SCRIPT));
        assert!(!exits(
            &redirection(RedirectContext::SpecialBuiltin),
            INTERACTIVE
        ));
        for may in [
            RedirectContext::Compound,
            RedirectContext::Function,
            RedirectContext::Other,
        ] {
            assert!(!exits(&redirection(may), SCRIPT));
        }
    }

    #[test]
    fn the_status_of_an_exiting_shell() {
        assert_eq!(Error::expansion("x").outcome(SCRIPT).status, 2);
        assert_eq!(
            Error::from(ParseError::Unexpected(None))
                .outcome(SCRIPT)
                .status,
            2
        );
        // The utility's own status.
        assert_eq!(
            Error::new(3, "x").in_utility(true).outcome(SCRIPT).status,
            3
        );
        // Not exiting: the error's own.
        assert_eq!(Error::expansion("x").outcome(INTERACTIVE).status, 1);
        assert_eq!(
            Error::new(3, "x").in_utility(false).outcome(SCRIPT).status,
            3
        );
    }

    #[test]
    fn a_command_of_a_pipeline_only_fails() {
        assert!(!exits(&Error::expansion("x"), PIPELINE));
        assert_eq!(Error::expansion("x").outcome(PIPELINE).status, 2);
        assert!(!exits(
            &redirection(RedirectContext::SpecialBuiltin),
            PIPELINE
        ));
        // The child of a pipeline that ran a special built-in leaves.
        assert!(exits(&Error::new(1, "x").in_utility(true), PIPELINE));
    }

    #[test]
    fn spawn_failure_status() {
        let not_found = io::Error::from(io::ErrorKind::NotFound);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);

        let error = Error::spawn("missing", &not_found);
        assert_eq!((error.kind(), error.status()), (Kind::NotFound, 127));
        assert_eq!(error.to_string(), "missing: command not found");
        assert_eq!(Error::spawn("./missing", &not_found).status(), 127);
        assert_eq!(Error::spawn("./not-executable", &denied).status(), 126);
    }

    #[test]
    fn a_label_names_what_was_expected_once() {
        use crate::{syntax::ReservedWord, tokenizer::TokenType};

        let failure = |text: &str, expected: Vec<Expected>| Failure {
            kind: FailureKind::Unexpected,
            span: None,
            text: text.to_string(),
            expected,
            open: None,
        };

        // The reserved word `}` and the `}` of a `${...}` read the same.
        let braces = failure(
            "fi",
            vec![
                Expected::Word(ReservedWord::Rbrace),
                Expected::Command,
                Expected::Token(TokenType::CloseBrace),
            ],
        );
        assert_eq!(
            failure_label(&braces),
            "unexpected `fi`, expected `}` or a command"
        );

        // Without a command, all of them (only a few: a long list says little).
        let ops = failure(
            "\n",
            vec![
                Expected::Token(TokenType::NewLine),
                Expected::Word(ReservedWord::Do),
            ],
        );
        assert_eq!(
            failure_label(&ops),
            "unexpected newline, expected one of a newline, or `do`"
        );
    }

    #[test]
    fn the_message_names_the_command() {
        let error = Error::new(1, "oops")
            .with_command("cd")
            .with_command("other");
        assert_eq!(error.to_string(), "cd: oops");
    }
}
