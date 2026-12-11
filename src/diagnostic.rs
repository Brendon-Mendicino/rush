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
//! Inside a function, the name of the function is marked too, and a note
//! follows for each call the shell is in, innermost first, like rustc's
//! backtraces:
//!
//! ```text
//! error: u: boom
//!  --> script.sh:4:8
//!   |
//! 3 | f() {
//!   | - in this function
//! 4 |   echo ${u?boom}
//!   |        ^^^^^^^^^
//!   |
//! note: `f` was called here
//!  --> script.sh:6:1
//!   |
//! 6 | f
//!   | ^
//! ```
//!
//! The snippet is drawn by `annotate-snippets`, the renderer of rustc's own
//! diagnostics; the colours are on when what it is written to is a terminal
//! and `NO_COLOR` is not set.

use std::{
    env,
    io::{self, Write},
    ops::Range,
    os::fd::RawFd,
    rc::Rc,
};

use annotate_snippets::{Annotation, AnnotationKind, Group, Level, Renderer, Snippet};

use crate::{
    error::{Error, Label},
    nix,
    source::{SourceText, Span},
};

/// The most calls a diagnostic has a note for; a deeper recursion gets one
/// note for the rest.
const MAX_CALL_NOTES: usize = 5;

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
    /// The texts being run, the innermost last
    /// ([`push_source`](Self::push_source)).
    sources: Vec<Rc<SourceText>>,
    /// The function calls being run, the innermost last
    /// ([`push_call`](Self::push_call)).
    calls: Vec<Frame>,
}

/// A function call the executor is running: what the notes of an error say
/// it is inside of.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The name of the function.
    pub name: String,
    /// Where the name is in the definition: what "in this function" marks.
    pub name_span: Span,
    /// The whole definition: an error inside it is in the function.
    pub definition: Span,
    /// The word that called the function.
    pub call_site: Span,
}

/// A text to draw, with the marks under it.
struct Marked {
    source: Rc<SourceText>,
    origin: String,
    labels: Vec<Label>,
}

impl Diagnostics {
    /// The errors in the POSIX format or the rich one, no text being run yet.
    pub fn new(posix: bool) -> Self {
        Self {
            posix,
            no_color: env::var_os("NO_COLOR").is_some(),
            sources: Vec::new(),
            calls: Vec::new(),
        }
    }

    /// Use the POSIX format (`set -o posix`) or the rich one.
    pub fn set_posix(&mut self, on: bool) {
        self.posix = on;
    }

    /// The executor starts to run `source` (a program read, an `eval` string,
    /// a function body...), until [`pop_source`](Self::pop_source):
    /// `Executor::enter_source` pairs them.
    pub fn push_source(&mut self, source: &Rc<SourceText>) {
        self.sources.push(Rc::clone(source));
    }

    /// The executor is done with the innermost text.
    pub fn pop_source(&mut self) {
        self.sources.pop();
    }

    /// The executor calls a function (its body runs), until
    /// [`pop_call`](Self::pop_call): `Executor::enter_call` pairs them.
    pub fn push_call(&mut self, frame: Frame) {
        self.calls.push(frame);
    }

    /// The innermost call has returned.
    pub fn pop_call(&mut self) {
        self.calls.pop();
    }

    /// The innermost text being run that holds `span`.
    pub fn source_of(&self, span: Span) -> Option<Rc<SourceText>> {
        self.sources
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

    /// The rich diagnostic of an error, without the newline at the end: its
    /// snippet, then a note for each function call it is inside of.
    fn render(&self, error: &Error, color: bool) -> String {
        let title = error.to_string();
        let calls = &self.calls;

        // The error's text, and the name of the innermost function when the
        // error is inside its definition.
        let main = error.location(|span| self.source_of(span)).map(|location| {
            let mut labels = location.labels;
            if let Some(frame) = calls.last()
                && let Some(at) = labels.first().map(|label| label.range.clone())
                && let Some(label) = function_label(&location.source, frame, &at)
            {
                labels.push(label);
            }
            Marked::new(location.source, labels)
        });

        // The calls, innermost first: where each one is, and the name of the
        // function it is in, when it is in one.
        let notes: Vec<(String, Option<Marked>)> = (0..calls.len())
            .rev()
            .take(MAX_CALL_NOTES)
            .map(|i| {
                let frame = &calls[i];
                let title = format!("`{}` was called here", frame.name);
                let marked = self.source_of(frame.call_site).and_then(|source| {
                    let call = source.range(frame.call_site)?;
                    let mut labels = vec![Label {
                        range: call.clone(),
                        message: String::new(),
                        primary: true,
                    }];
                    if let Some(outer) = i.checked_sub(1).map(|j| &calls[j])
                        && let Some(label) = function_label(&source, outer, &call)
                    {
                        labels.push(label);
                    }
                    Some(Marked::new(source, labels))
                });
                (title, marked)
            })
            .collect();
        let hidden = calls.len().saturating_sub(MAX_CALL_NOTES);
        let more = format!("... and {hidden} more calls");

        let mut group = Group::with_title(Level::ERROR.primary_title(title.as_str()));
        if let Some(main) = &main {
            group = group.element(main.snippet());
        }
        let mut groups = vec![group];
        for (title, marked) in &notes {
            let mut note = Group::with_title(Level::NOTE.secondary_title(title.as_str()));
            if let Some(marked) = marked {
                note = note.element(marked.snippet());
            }
            groups.push(note);
        }
        if hidden > 0 {
            groups.push(Group::with_title(
                Level::NOTE.secondary_title(more.as_str()),
            ));
        }

        let renderer = if color {
            Renderer::styled()
        } else {
            Renderer::plain()
        };
        renderer.render(&groups)
    }
}

impl Marked {
    fn new(source: Rc<SourceText>, labels: Vec<Label>) -> Self {
        Self {
            origin: source.origin.to_string(),
            source,
            labels,
        }
    }

    /// The snippet of the text, with the marks: the origin as its path,
    /// folded around the marked lines.
    fn snippet(&self) -> Snippet<'_, Annotation<'_>> {
        let annotations = self.labels.iter().map(|label| {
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

        Snippet::source(self.source.shown())
            .line_start(self.source.first_line)
            .path(self.origin.as_str())
            .fold(true)
            .annotations(annotations)
    }
}

/// The mark under the name of the function `frame` calls, when `at` (a range
/// of `source` as written) is inside its definition, in the same text.
fn function_label(source: &SourceText, frame: &Frame, at: &Range<usize>) -> Option<Label> {
    let definition = source.range(frame.definition)?;
    if at.start < definition.start || at.end > definition.end {
        return None;
    }

    Some(Label {
        range: source.range(frame.name_span)?,
        message: "in this function".to_string(),
        primary: false,
    })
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
        let mut diagnostics = Diagnostics::new(false);
        let id = SourceId::fresh();
        let source = SourceText::new(Origin::Eval, id, Rc::from("echo $u\n"), 1);
        let error = Error::new(1, "u: unset").at(Span::new(id, 5, 7), "here");

        // Not being run: no snippet.
        assert_eq!(report(&diagnostics, &error), "error: u: unset\n");

        diagnostics.push_source(&source);
        let rich = report(&diagnostics, &error);
        assert!(rich.contains("--> <eval>:1:6"), "{rich}");
        assert!(rich.contains("^^ here"), "{rich}");

        diagnostics.pop_source();
        assert!(diagnostics.source_of(Span::new(id, 5, 7)).is_none());
    }

    #[test]
    fn a_call_marks_the_function_and_has_a_note() {
        let mut diagnostics = Diagnostics::new(false);
        let id = SourceId::fresh();
        let text = "f() { nosuch; }\nf\n";
        let source = SourceText::new(Origin::Stdin, id, Rc::from(text), 1);
        let error = Error::new(127, "nosuch: command not found").at(Span::new(id, 6, 12), "");
        diagnostics.push_source(&source);

        diagnostics.push_call(Frame {
            name: "f".to_string(),
            name_span: Span::new(id, 0, 1),
            definition: Span::new(id, 0, 15),
            call_site: Span::new(id, 16, 17),
        });
        let rich = report(&diagnostics, &error);
        assert!(
            rich.contains("1 | f() { nosuch; }\n  | -     ^^^^^^\n"),
            "{rich}"
        );
        assert!(rich.contains("in this function"), "{rich}");
        assert!(
            rich.contains("note: `f` was called here\n --> <stdin>:2:1\n"),
            "{rich}"
        );

        // Out of the call: no note.
        diagnostics.pop_call();
        let plain = report(&diagnostics, &error);
        assert!(!plain.contains("note:"), "{plain}");
        assert!(!plain.contains("in this function"), "{plain}");
    }
}
