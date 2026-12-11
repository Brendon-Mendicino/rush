//! What the parser's attempts leave behind for the one that reports a syntax
//! error. The parser backtracks by cloning its tokenizer; this is kept by the
//! parser itself (`SyntaxTree::errors`, in a `RefCell`: the rules take
//! `&self`), so every attempt, also one that was backtracked, reports to the
//! same place, and the tokenizer stays a lexer.

use std::{cell::RefCell, fmt};

use super::ReservedWord;
use crate::{
    guard::DropGuard,
    source::{Span, Spanned},
    tokenizer::{Mode, Token, TokenType},
};

/// The errors of one parse, noted while the parser goes down the tree.
#[derive(Debug, Default)]
pub struct ParseErrors {
    /// The furthest failure of any attempt: where the syntax error is.
    furthest: Option<Failure>,
    /// The constructs the parser is inside of (`if`, a quote...), the
    /// innermost last: what an input that ends too early leaves open.
    open: Vec<(Span, &'static str)>,
}

/// Where the parser gave up: the furthest token an attempt could not take,
/// and what the attempts looked for there. A backtracking parser reports the
/// error there: every alternative failed, the one that got furthest is the
/// one the input was meant to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    /// Where the token is (`None` at the end of the input, when no token
    /// says where: a here-document without its delimiter line).
    pub span: Option<Span>,
    /// The token as written.
    pub text: String,
    /// What the attempts looked for there (`then`, `)`), in the order they
    /// did.
    pub expected: Vec<Expected>,
    /// At the end: the innermost construct still open there (its opening
    /// word or character, and what it is).
    pub open: Option<(Span, &'static str)>,
}

/// What kind of failure it is, the stronger last: a stronger one wins over
/// any weaker one, wherever they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FailureKind {
    /// A token no attempt could take: wrong whatever follows it.
    Unexpected,
    /// The input ended where more is needed (an open quote, `if`, a trailing
    /// `&&`...): with more input it could be right.
    AtEnd,
    /// A `${...}` that is not a parameter expansion (`${}`, `${a b}`): its
    /// `${`. No other attempt can make it right; dash reports it at once.
    BadSubstitution,
}

/// What an attempt looked for where it failed: what the diagnostic says was
/// expected there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expected {
    /// An operator or a newline: only one that [`TokenType::describe`] names
    /// ([`Expected::token`]).
    Token(TokenType),
    /// A reserved word (`then`, `fi`...).
    Word(ReservedWord),
    /// A command, which also covers the reserved words and the `(` that can
    /// start one.
    Command,
}

/// A construct the parser is inside of while this lives (an `if`, a quote):
/// what an input that ends too early leaves open ([`ParseErrors::enter`]). A
/// guard over the cell, which takes the construct off the stack when dropped.
pub type Opened<'p> = DropGuard<&'p RefCell<ParseErrors>, fn(&RefCell<ParseErrors>)>;

impl ParseErrors {
    /// What a read of the tokenizer says about the input: where more is
    /// needed. Inside a quote or a `${...}` (any mode but `Normal`) the end is
    /// where more is needed; in `Normal` mode it may only be a look ahead (is
    /// the next token glued to a word?): the rule notes it when it expected
    /// something there. A `$((` or a backquote that ran into the end
    /// (`ran_out`) needs more as well.
    pub fn read(&mut self, token: Option<&Token>, mode: Mode, ran_out: bool) {
        let eof = token.is_some_and(|token| token.t_type == TokenType::Eof);
        if ran_out || (eof && mode != Mode::Normal) {
            self.note_failure_at_end();
        }
    }

    /// An attempt could not take `token`, where it looked for `expected` (when
    /// it is worth saying): kept when no attempt failed further.
    pub fn note_failure(&mut self, token: &Token, expected: Option<Expected>) {
        let at_end = token.t_type == TokenType::Eof;
        self.fail(Failure {
            kind: if at_end {
                FailureKind::AtEnd
            } else {
                FailureKind::Unexpected
            },
            span: Some(token.span()),
            text: token.value.to_string(),
            expected: expected.into_iter().collect(),
            open: at_end.then(|| self.innermost()).flatten(),
        });
    }

    /// An attempt needs input after the end, where no token says what (a
    /// here-document without its delimiter line).
    pub fn note_failure_at_end(&mut self) {
        self.fail(Failure {
            kind: FailureKind::AtEnd,
            span: None,
            text: String::new(),
            expected: Vec::new(),
            open: self.innermost(),
        });
    }

    /// The `${...}` that starts at `at` is malformed.
    pub fn note_bad_substitution(&mut self, at: Span) {
        self.fail(Failure {
            kind: FailureKind::BadSubstitution,
            span: Some(at),
            text: String::new(),
            expected: Vec::new(),
            open: None,
        });
    }

    /// The parser starts to read a construct that something must close (an
    /// `if`, a quote): `what` it is, opened at `at`, until the guard drops.
    pub fn enter<'p>(errors: &'p RefCell<Self>, at: Span, what: &'static str) -> Opened<'p> {
        errors.borrow_mut().open.push((at, what));
        DropGuard::new(errors, |errors| {
            errors.borrow_mut().open.pop();
        })
    }

    /// The furthest failure, taken out: the parse is over.
    pub fn take_furthest(&mut self) -> Option<Failure> {
        self.furthest.take()
    }

    /// Keep `failure` when it is stronger or further than the one kept (the
    /// end of the input is the furthest place), or add what it expected when
    /// it is the same kind at the same place.
    fn fail(&mut self, failure: Failure) {
        let rank = |failure: &Failure| {
            let place = match failure.kind {
                FailureKind::AtEnd => usize::MAX,
                _ => failure.span.map_or(0, |span| span.start),
            };
            (failure.kind, place)
        };

        match &mut self.furthest {
            Some(old) if rank(old) > rank(&failure) => {}
            Some(old) if rank(old) == rank(&failure) => {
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
            _ => self.furthest = Some(failure),
        }
    }

    /// The innermost construct the parser is inside of.
    fn innermost(&self) -> Option<(Span, &'static str)> {
        self.open.last().copied()
    }
}

impl Expected {
    /// The token `t_type`, when it is worth naming (an operator, a newline;
    /// not a word part).
    pub fn token(t_type: TokenType) -> Option<Self> {
        t_type.describe().map(|_| Self::Token(t_type))
    }

    /// It ends a construct (`then`, `fi`, `)`, `;;`...): worth naming next to
    /// "a command" (`if a; b; fi` lacks its `then`).
    pub fn closes(self) -> bool {
        use ReservedWord::*;

        match self {
            Self::Word(word) => matches!(
                word,
                Then | Do | In | Fi | Done | Esac | Else | Elif | Rbrace
            ),
            Self::Token(t_type) => matches!(t_type, TokenType::CloseRound | TokenType::Dsemi),
            Self::Command => false,
        }
    }
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Token(t_type) => f.write_str(t_type.describe().unwrap_or("a token")),
            Self::Word(word) => write!(f, "`{}`", word.text()),
            Self::Command => f.write_str("a command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::source::SourceId;

    use super::*;

    fn token(t_type: TokenType, value: &str, start: usize) -> Token<'_> {
        Token {
            t_type,
            value,
            source: SourceId::NONE,
            start,
            end: start + value.len(),
            glued: false,
        }
    }

    fn word(value: &str, start: usize) -> Token<'_> {
        token(TokenType::Literal, value, start)
    }

    fn eof(start: usize) -> Token<'static> {
        token(TokenType::Eof, "", start)
    }

    fn span(start: usize) -> Span {
        Span::new(SourceId::NONE, start, start + 1)
    }

    fn then() -> Option<Expected> {
        Some(Expected::Word(ReservedWord::Then))
    }

    fn command() -> Option<Expected> {
        Some(Expected::Command)
    }

    #[test]
    fn what_was_expected_reads_as_in_the_diagnostic() {
        assert_eq!(Expected::Word(ReservedWord::Then).to_string(), "`then`");
        assert_eq!(Expected::Token(TokenType::Dsemi).to_string(), "`;;`");
        assert_eq!(Expected::Command.to_string(), "a command");

        // Only the tokens worth naming.
        assert_eq!(Expected::token(TokenType::Literal), None);
        assert_eq!(
            Expected::token(TokenType::CloseRound),
            Some(Expected::Token(TokenType::CloseRound))
        );

        assert!(Expected::Word(ReservedWord::Fi).closes());
        assert!(Expected::Token(TokenType::Dsemi).closes());
        assert!(!Expected::Word(ReservedWord::If).closes());
        assert!(!Expected::Command.closes());
    }

    #[test]
    fn nothing_noted_is_no_failure() {
        assert_eq!(ParseErrors::default().take_furthest(), None);
    }

    #[test]
    fn a_further_failure_replaces_a_nearer_one() {
        let mut errors = ParseErrors::default();
        errors.note_failure(&word("a", 0), then());
        errors.note_failure(&word("fi", 5), command());
        errors.note_failure(&word("b", 2), Some(Expected::Word(ReservedWord::Fi)));

        let failure = errors.take_furthest().unwrap();
        assert_eq!(failure.kind, FailureKind::Unexpected);
        assert_eq!(failure.text, "fi");
        assert_eq!(failure.expected, [Expected::Command]);
    }

    #[test]
    fn failures_at_the_same_place_add_what_they_expected() {
        let mut errors = ParseErrors::default();
        errors.note_failure(&word("fi", 5), then());
        errors.note_failure(&word("fi", 5), command());
        errors.note_failure(&word("fi", 5), then());
        errors.note_failure(&word("fi", 5), None);

        let failure = errors.take_furthest().unwrap();
        assert_eq!(
            failure.expected,
            [Expected::Word(ReservedWord::Then), Expected::Command]
        );
    }

    #[test]
    fn the_end_of_the_input_beats_an_unexpected_token() {
        let mut errors = ParseErrors::default();
        errors.note_failure_at_end();
        errors.note_failure(&word("fi", 100), then());

        let failure = errors.take_furthest().unwrap();
        assert_eq!(failure.kind, FailureKind::AtEnd);
        assert_eq!(failure.span, None);
    }

    #[test]
    fn an_eof_token_is_a_failure_at_the_end() {
        let mut errors = ParseErrors::default();
        errors.note_failure(&eof(9), Some(Expected::Word(ReservedWord::Fi)));

        let failure = errors.take_furthest().unwrap();
        assert_eq!(failure.kind, FailureKind::AtEnd);
        assert_eq!(failure.span, Some(eof(9).span()));
    }

    #[test]
    fn a_bad_substitution_beats_everything() {
        let mut errors = ParseErrors::default();
        errors.note_bad_substitution(span(3));
        errors.note_failure(&word("fi", 20), then());
        errors.note_failure_at_end();

        let failure = errors.take_furthest().unwrap();
        assert_eq!(failure.kind, FailureKind::BadSubstitution);
        assert_eq!(failure.span, Some(span(3)));
    }

    #[test]
    fn the_innermost_open_construct_is_kept() {
        let errors = RefCell::new(ParseErrors::default());
        {
            let _if = ParseErrors::enter(&errors, span(0), "`if`");
            errors.borrow_mut().note_failure_at_end();
            {
                let _quote = ParseErrors::enter(&errors, span(10), "quote");
                errors.borrow_mut().note_failure(&eof(20), None);
            }
            // The quote was closed: a later failure at the end only knows the
            // `if`, the quote stays.
            errors.borrow_mut().note_failure_at_end();
        }

        let mut errors = errors.into_inner();
        assert!(errors.open.is_empty(), "the guards pop what they pushed");
        let failure = errors.take_furthest().unwrap();
        assert_eq!(failure.open, Some((span(10), "quote")));
    }

    #[test]
    fn a_look_ahead_at_the_end_is_no_failure() {
        let mut errors = ParseErrors::default();
        errors.read(Some(&eof(4)), Mode::Normal, false);
        errors.read(Some(&word("a", 0)), Mode::DoubleQuoted, false);
        assert_eq!(errors.take_furthest(), None);
    }

    #[test]
    fn the_end_inside_a_quote_or_a_scan_that_ran_out_is_a_failure() {
        let mut errors = ParseErrors::default();
        errors.read(Some(&eof(4)), Mode::DoubleQuoted, false);
        assert_eq!(errors.take_furthest().unwrap().kind, FailureKind::AtEnd);

        errors.read(Some(&word("$((", 0)), Mode::Normal, true);
        assert_eq!(errors.take_furthest().unwrap().kind, FailureKind::AtEnd);
    }
}
