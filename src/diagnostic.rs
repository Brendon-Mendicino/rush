//! How an error is shown. In POSIX mode (`set -o posix`, `rush --posix`,
//! `POSIXLY_CORRECT`) it is the one line of other shells, `rush:
//! [<command>: ]<message>`. Otherwise it is a diagnostic like rustc's: the
//! message, where it happened, and the line of the source with a mark under
//! what caused it:
//!
//! ```text
//! error: u: boom
//!  --> script.sh:7:6
//!   |
//! 7 | echo ${u?boom}
//!   |      ^^^^^^^^^ `u` is unset
//! ```
//!
//! The snippet is drawn by `annotate-snippets`, the renderer of rustc's own
//! diagnostics; the colours are on when what it is written to is a terminal
//! and `NO_COLOR` is not set.

use std::{
    cell::RefCell,
    env,
    io::{self, Write},
    os::fd::RawFd,
    rc::Rc,
};

use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};

use crate::{
    error::Error,
    nix,
    source::{SourceText, Span},
};

/// What the shell writes its errors with (`Shell::diagnostics`): the format
/// of its `posix` option, and the texts it is running, which the marks of an
/// error are resolved against. A forked child keeps its copy, like the rest
/// of the shell.
#[derive(Debug)]
pub struct Diagnostics {
    /// The one-line POSIX format, not the rich one: kept in step with the
    /// shell's `posix` option by `Shell::set_option`.
    posix: bool,
    /// `NO_COLOR` was set when the shell started (no-color.org).
    no_color: bool,
    /// The texts being run, the innermost last. Shared with the guards of
    /// [`enter`](Self::enter), which hold no borrow of the shell.
    sources: Rc<RefCell<Vec<Rc<SourceText>>>>,
}

/// The executor runs a text while it lives: see [`Diagnostics::enter`].
#[must_use]
#[derive(Debug)]
pub struct SourceGuard {
    sources: Rc<RefCell<Vec<Rc<SourceText>>>>,
}

impl Diagnostics {
    /// The errors in the POSIX format or the rich one, no text being run yet.
    pub fn new(posix: bool) -> Self {
        Self {
            posix,
            no_color: env::var_os("NO_COLOR").is_some(),
            sources: Rc::default(),
        }
    }

    /// Use the POSIX format (`set -o posix`) or the rich one.
    pub fn set_posix(&mut self, on: bool) {
        self.posix = on;
    }

    /// The executor starts to run `source` (a program read, an `eval` string,
    /// a function body...), until the guard is dropped.
    pub fn enter(&self, source: &Rc<SourceText>) -> SourceGuard {
        self.sources.borrow_mut().push(Rc::clone(source));
        SourceGuard {
            sources: Rc::clone(&self.sources),
        }
    }

    /// The innermost text being run that holds `span`.
    pub fn source_of(&self, span: Span) -> Option<Rc<SourceText>> {
        self.sources
            .borrow()
            .iter()
            .rev()
            .find(|source| source.range(span).is_some())
            .cloned()
    }

    /// Write `error` to `out`, which writes to the file descriptor `fd` (the
    /// colours are on when it is a terminal): in POSIX mode `rush:
    /// [<command>: ]<message>`, otherwise the rich diagnostic; what clap
    /// formats for a usage error in both.
    pub fn report(&self, error: &Error, out: &mut dyn Write, fd: RawFd) -> io::Result<()> {
        if let Some(usage) = error.usage() {
            return write!(out, "{usage}");
        }

        if self.posix {
            writeln!(out, "rush: {error}")
        } else {
            let color = !self.no_color && nix::isatty(fd);
            writeln!(out, "{}", self.render(error, color))
        }
    }

    /// Write `error` on the standard error, when nothing is left to do if even
    /// that fails.
    pub fn eprint(&self, error: &Error) {
        let _ = self.report(error, &mut io::stderr(), libc::STDERR_FILENO);
    }

    /// The rich diagnostic of an error, without the newline at the end.
    fn render(&self, error: &Error, color: bool) -> String {
        let title = error.to_string();
        let mut group = Group::with_title(Level::ERROR.primary_title(title.as_str()));

        let location = error.location(|span| self.source_of(span));
        if let Some(location) = &location {
            let source = &location.source;
            let origin = source.origin.to_string();
            let annotations = location.labels.iter().map(|label| {
                let kind = if label.primary {
                    AnnotationKind::Primary
                } else {
                    AnnotationKind::Context
                };
                let annotation = kind.span(label.range.clone());
                if label.message.is_empty() {
                    annotation
                } else {
                    annotation.label(label.message.as_str())
                }
            });

            group = group.element(
                Snippet::source(source.shown())
                    .line_start(source.first_line)
                    .path(origin)
                    .fold(true)
                    .annotations(annotations),
            );
        }

        let renderer = if color {
            Renderer::styled()
        } else {
            Renderer::plain()
        };
        renderer.render(&[group])
    }
}

impl Drop for SourceGuard {
    fn drop(&mut self) {
        self.sources.borrow_mut().pop();
    }
}

#[cfg(test)]
mod tests {
    use crate::source::{Origin, SourceId};

    use super::*;

    fn report(diagnostics: &Diagnostics, error: &Error) -> String {
        let mut out = Vec::new();
        diagnostics.report(error, &mut out, -1).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn the_posix_format_is_one_line() {
        let error = Error::new(1, "oops").with_command("cd");

        assert_eq!(report(&Diagnostics::new(true), &error), "rush: cd: oops\n");
    }

    #[test]
    fn marks_resolve_against_the_texts_being_run() {
        let diagnostics = Diagnostics::new(false);
        let id = SourceId::fresh();
        let source = SourceText::new(Origin::Eval, id, Rc::from("echo $u\n"), 1);
        let error = Error::new(1, "u: unset").at(&Span::new(id, 5, 7), "here");

        // Not being run: no snippet.
        assert_eq!(report(&diagnostics, &error), "error: u: unset\n");

        let running = diagnostics.enter(&source);
        let rich = report(&diagnostics, &error);
        assert!(rich.contains("--> <eval>:1:6"), "{rich}");
        assert!(rich.contains("^^ here"), "{rich}");

        drop(running);
        assert!(diagnostics.source_of(Span::new(id, 5, 7)).is_none());
    }
}
