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
//! diagnostics; the colours are on when stderr is a terminal and `NO_COLOR`
//! is not set.

use std::{
    cell::RefCell,
    env,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};

use crate::{
    error::Error,
    nix,
    source::{SourceText, Span},
};

/// The format errors are written in: the one-line POSIX one, until the
/// executor starts and sets it from the shell's `posix` option (so the unit
/// tests, which never start a shell, see the plain messages). A process-wide
/// flag, not a field of the shell: errors are reported from places that don't
/// have it at hand, and a forked child keeps it like the rest of its memory.
static POSIX: AtomicBool = AtomicBool::new(true);

thread_local! {
    /// The texts being run, the innermost last: what the marks of an error
    /// are resolved against when it is reported (`Error::location`).
    static SOURCES: RefCell<Vec<Rc<SourceText>>> = const { RefCell::new(Vec::new()) };
}

/// The executor runs `source` while it lives: see [`enter`].
#[must_use]
#[derive(Debug)]
pub struct SourceGuard(());

impl Drop for SourceGuard {
    fn drop(&mut self) {
        SOURCES.with_borrow_mut(|sources| sources.pop());
    }
}

/// The executor starts to run `source` (a program read, an `eval` string, a
/// function body...), until the guard is dropped.
pub fn enter(source: &Rc<SourceText>) -> SourceGuard {
    SOURCES.with_borrow_mut(|sources| sources.push(Rc::clone(source)));
    SourceGuard(())
}

/// The innermost text being run that holds `span`.
pub fn source_of(span: Span) -> Option<Rc<SourceText>> {
    SOURCES.with_borrow(|sources| {
        sources
            .iter()
            .rev()
            .find(|source| source.range(span).is_some())
            .cloned()
    })
}

/// Use the POSIX format (`set -o posix`) or the rich one.
pub fn set_posix(on: bool) {
    POSIX.store(on, Ordering::Relaxed);
}

/// The errors are written in the POSIX format.
pub fn posix() -> bool {
    POSIX.load(Ordering::Relaxed)
}

/// Colours for a diagnostic: stderr is a terminal and `NO_COLOR` is not set
/// (no-color.org).
pub fn color() -> bool {
    nix::isatty(libc::STDERR_FILENO) && env::var_os("NO_COLOR").is_none()
}

/// The diagnostic of an error, without the newline at the end.
pub fn render(error: &Error, color: bool) -> String {
    let title = error.to_string();
    let mut group = Group::with_title(Level::ERROR.primary_title(title.as_str()));

    let location = error.location();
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
