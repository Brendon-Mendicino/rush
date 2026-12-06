//! What the parser's attempts leave behind for the one that reports a syntax
//! error. The parser backtracks by cloning its tokenizer; this is kept by the
//! parser itself (`SyntaxTree::errors`), so every attempt, also one that was
//! backtracked, reports to the same place, and the tokenizer stays a lexer.

use std::cell::{Cell, RefCell};

use crate::{
    source::{Span, Spanned},
    tokenizer::{Mode, Token, TokenType},
};

/// The errors of one parse, noted while the parser goes down the tree.
#[derive(Debug, Default)]
pub struct ParseErrors {
    /// Some attempt asked for a token after the last one of the input.
    reached_end: Cell<bool>,
    /// Some `${...}` is malformed (not just unfinished): its `${`.
    bad_substitution: Cell<Option<Span>>,
    /// The furthest place where an attempt failed: where the syntax error is.
    failure: RefCell<Option<Failure>>,
    /// The constructs the parser is inside of (`if`, a quote...), the
    /// innermost last: what an input that ends too early leaves open.
    open: RefCell<Vec<(Span, &'static str)>>,
}

/// Where the parser gave up: the furthest token an attempt could not take,
/// and what the attempts looked for there. A backtracking parser reports the
/// error there: every alternative failed, the one that got furthest is the
/// one the input was meant to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Where the token is (`None` at the end of the input, when no token
    /// says where: a here-document without its delimiter line).
    pub span: Option<Span>,
    /// The token is the end of the input.
    pub at_end: bool,
    /// The token as written.
    pub text: String,
    /// What the attempts looked for there (`` `then` ``, `` `)` ``), in the
    /// order they did.
    pub expected: Vec<String>,
    /// At the end: the innermost construct still open there (its opening
    /// word or character, and what it is).
    pub open: Option<(Span, &'static str)>,
}

/// A construct the parser is inside of while this lives (an `if`, a quote):
/// what an input that ends too early leaves open ([`ParseErrors::enter`]).
#[must_use]
pub struct Opened<'p> {
    errors: &'p ParseErrors,
}

impl ParseErrors {
    /// What a read of the tokenizer says about the input: the end of the
    /// input was reached, and where more is needed. Inside a quote or a
    /// `${...}` (any mode but `Normal`) the end is where more is needed; in
    /// `Normal` mode it may only be a look ahead (is the next token glued to a
    /// word?): the rule notes it when it expected something there. A `$((` or
    /// a backquote that ran into the end (`ran_out`) needs more as well.
    pub fn read(&self, token: Option<&Token>, mode: Mode, ran_out: bool) {
        if ran_out {
            self.reached_end.set(true);
            self.note_failure_at_end();
        }

        if token.is_some_and(|token| token.t_type == TokenType::Eof) {
            self.reached_end.set(true);
            if mode != Mode::Normal {
                self.note_failure_at_end();
            }
        }
    }

    /// An attempt needs the lines after the end of the input (a
    /// here-document without its delimiter line).
    pub fn needs_more(&self) {
        self.reached_end.set(true);
        self.note_failure_at_end();
    }

    pub fn reached_end(&self) -> bool {
        self.reached_end.get()
    }

    /// A `${...}` is malformed, for the error message.
    pub fn note_bad_substitution(&self, at: Span) {
        self.bad_substitution.set(Some(at));
    }

    pub fn bad_substitution(&self) -> Option<Span> {
        self.bad_substitution.get()
    }

    /// An attempt could not take `token`, where it looked for `expected` (when
    /// it is worth saying): kept when no attempt failed further.
    pub fn note_failure(&self, token: &Token, expected: Option<String>) {
        let at_end = token.t_type == TokenType::Eof;
        self.fail(Failure {
            span: Some(token.span()),
            at_end,
            text: token.value.to_string(),
            expected: expected.into_iter().collect(),
            open: at_end.then(|| self.innermost()).flatten(),
        });
    }

    /// An attempt needs input after the end, where no token says what.
    pub fn note_failure_at_end(&self) {
        self.fail(Failure {
            span: None,
            at_end: true,
            text: String::new(),
            expected: Vec::new(),
            open: self.innermost(),
        });
    }

    /// The parser starts to read a construct that something must close (an
    /// `if`, a quote): `what` it is, opened at `at`, until the guard drops.
    pub fn enter(&self, at: Span, what: &'static str) -> Opened<'_> {
        self.open.borrow_mut().push((at, what));
        Opened { errors: self }
    }

    /// The furthest failure noted.
    pub fn failure(&self) -> Option<Failure> {
        self.failure.borrow().clone()
    }

    /// Keep `failure` when it is further than the one kept (the end of the
    /// input is the furthest place), or add what it expected when it is at
    /// the same place.
    fn fail(&self, failure: Failure) {
        let place = |failure: &Failure| {
            if failure.at_end {
                usize::MAX
            } else {
                failure.span.map_or(0, |span| span.start)
            }
        };

        let mut kept = self.failure.borrow_mut();
        match &mut *kept {
            Some(old) if place(old) > place(&failure) => {}
            Some(old) if place(old) == place(&failure) => {
                for expected in failure.expected {
                    if !old.expected.contains(&expected) {
                        old.expected.push(expected);
                    }
                }
                // The innermost construct any attempt left open.
                let start = |open: &Option<(Span, &str)>| open.map(|(span, _)| span.start);
                if start(&failure.open) > start(&old.open) {
                    old.open = failure.open;
                }
            }
            _ => *kept = Some(failure),
        }
    }

    /// The innermost construct the parser is inside of.
    fn innermost(&self) -> Option<(Span, &'static str)> {
        self.open.borrow().last().copied()
    }
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        self.errors.open.borrow_mut().pop();
    }
}
