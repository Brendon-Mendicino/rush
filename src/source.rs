//! The texts the shell runs, and where things are in them: what a diagnostic
//! needs to show the line of an error with a mark under the part that caused
//! it (`diagnostic.rs`).
//!
//! Every text the shell parses has a [`SourceId`], and every token says which
//! text it is in and where (`Token::source`, `start`, `end`: offsets in the
//! whole text, the lines one after the other). A node of the syntax tree is a
//! [`Span`] made of its tokens' ([`Spanned`]); the [`SourceText`] with the
//! same id turns it into the range of the text as written
//! ([`SourceText::range`]).

use std::{
    fmt,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

/// Which text a token is in: every text the shell parses (the input, an
/// `eval` string, the body of a here-document...) gets its own, so an offset
/// is never read against another text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(u32);

/// Where a piece of a text is: the text, and the offsets of its first byte
/// and of the one after its last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub source: SourceId,
    pub start: usize,
    pub end: usize,
}

/// What a source text is: what a diagnostic names after `-->`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The standard input (the REPL, or commands piped in).
    Stdin,
    /// A script, `rush script`.
    Script(PathBuf),
    /// `rush -c string`.
    CommandString,
    /// The argument of `eval`.
    Eval,
    /// A dot script, `. file`.
    Dot(PathBuf),
    /// The body of a function, as the shell keeps it (printed back).
    Function(String),
    /// The action of a trap.
    Trap,
    /// A backquoted command substitution.
    Backquote,
}

/// A text the shell parsed, with where it comes from.
#[derive(Debug)]
pub struct SourceText {
    pub origin: Origin,
    /// The id of the text: the [`Span`]s with it are in it.
    pub id: SourceId,
    /// The text as it was parsed (after alias substitution): what the offsets
    /// of the [`Span`]s count in.
    pub text: Rc<str>,
    /// The number of its first line in its origin (a script read a line at
    /// a time is parsed a command at a time), from 1.
    pub first_line: usize,
    /// The text as it was written, when alias substitution changed it, and
    /// how the offsets of `text` map back to it: a diagnostic shows what the
    /// user wrote.
    written: Option<(Rc<str>, OffsetMap)>,
}

/// How the offsets of a rewritten text map back to the text it was made from
/// (alias substitution, `alias::substitute`): the text as segments, each
/// standing for a range of the old text. A segment that was kept maps byte for
/// byte; the value of an alias maps as a whole to the word it replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffsetMap {
    /// In order, covering the text.
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment {
    start: usize,
    end: usize,
    /// The range of the old text it stands for.
    from_start: usize,
    from_end: usize,
    /// Kept as it was: offset `start + n` is `from_start + n`. Otherwise any
    /// offset inside stands for the whole of `from_start..from_end`.
    exact: bool,
}

/// A node of the syntax tree that knows where its text is.
pub trait Spanned {
    /// `None` for a node without text (an empty word, `''`).
    fn span(&self) -> Option<Span>;
}

impl SourceId {
    /// No text: a token the parser made up.
    pub const NONE: Self = Self(0);

    /// An id no text has yet.
    pub fn fresh() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Span {
    pub fn new(source: SourceId, start: usize, end: usize) -> Self {
        Self { source, start, end }
    }

    /// From the start of `self` to the end of `other`, which is in the same
    /// text (otherwise it is `self`).
    pub fn to(self, other: Self) -> Self {
        if other.source != self.source {
            return self;
        }

        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            ..self
        }
    }

    /// The same range, `before` bytes earlier and `after` bytes later: the
    /// quotes around a quoted text, the `$` before a name.
    pub fn widen(self, before: usize, after: usize) -> Self {
        Self {
            start: self.start.saturating_sub(before),
            end: self.end + after,
            ..self
        }
    }

    /// The smallest range that covers every one of them.
    pub fn join(spans: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        spans.into_iter().flatten().reduce(Self::to)
    }

    pub fn range(self) -> Range<usize> {
        self.start..self.end
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdin => f.write_str("<stdin>"),
            Self::Script(path) | Self::Dot(path) => write!(f, "{}", path.display()),
            Self::CommandString => f.write_str("<command string>"),
            Self::Eval => f.write_str("<eval>"),
            Self::Function(name) => write!(f, "<function {name}>"),
            Self::Trap => f.write_str("<trap>"),
            Self::Backquote => f.write_str("<backquote>"),
        }
    }
}

impl SourceText {
    pub fn new(origin: Origin, id: SourceId, text: Rc<str>, first_line: usize) -> Rc<Self> {
        Rc::new(Self {
            origin,
            id,
            text,
            first_line,
            written: None,
        })
    }

    /// A text that alias substitution made out of `written`, its offsets
    /// mapped back to it by `map`.
    pub fn rewritten(
        origin: Origin,
        id: SourceId,
        text: Rc<str>,
        first_line: usize,
        written: Rc<str>,
        map: OffsetMap,
    ) -> Rc<Self> {
        Rc::new(Self {
            origin,
            id,
            text,
            first_line,
            written: Some((written, map)),
        })
    }

    /// The text as the user wrote it: what a diagnostic shows, and what the
    /// ranges of [`range`](Self::range) count in.
    pub fn shown(&self) -> &str {
        match &self.written {
            Some((written, _)) => written,
            None => &self.text,
        }
    }

    /// Where `span` is in the text as written ([`shown`](Self::shown)):
    /// `None` when it is in another text (a node parsed from the body of a
    /// here-document).
    pub fn range(&self, span: Span) -> Option<Range<usize>> {
        let fits = span.source == self.id && span.start <= span.end && span.end <= self.text.len();
        if !fits {
            return None;
        }

        Some(match &self.written {
            Some((_, map)) => map.range(span.range()),
            None => span.range(),
        })
    }
}

impl OffsetMap {
    /// The map of a text not changed yet, `len` bytes long.
    pub fn identity(len: usize) -> Self {
        Self {
            segments: vec![Segment {
                start: 0,
                end: len,
                from_start: 0,
                from_end: len,
                exact: true,
            }],
        }
    }

    /// The bytes `start..end` of the current text were replaced by `len`
    /// others, which stand for the old range they took the place of.
    pub fn replace(&mut self, start: usize, end: usize, len: usize) {
        let from_start = self.point(start, false);
        let from_end = self.point(end, true).max(from_start);
        let shift = |offset: usize| offset + len - (end - start);

        let mut segments = Vec::with_capacity(self.segments.len() + 2);
        for segment in &self.segments {
            if segment.start < start {
                segments.push(segment.cut(segment.start, segment.end.min(start)));
            }
            if segment.end > end {
                let after = segment.cut(segment.start.max(end), segment.end);
                segments.push(Segment {
                    start: shift(after.start),
                    end: shift(after.end),
                    ..after
                });
            }
        }
        segments.push(Segment {
            start,
            end: start + len,
            from_start,
            from_end,
            exact: false,
        });

        segments.retain(|segment| segment.start < segment.end);
        segments.sort_by_key(|segment| segment.start);
        self.segments = segments;
    }

    /// The range of the old text a range of the current one stands for.
    pub fn range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.point(range.start, false);
        start..self.point(range.end, true).max(start)
    }

    /// The old offset of `offset`: as the start of a range, or its end.
    fn point(&self, offset: usize, end: bool) -> usize {
        let inside = |segment: &&Segment| {
            if end {
                segment.start < offset && offset <= segment.end
            } else {
                segment.start <= offset && offset < segment.end
            }
        };

        match self.segments.iter().find(inside) {
            Some(segment) if segment.exact => segment.from_start + (offset - segment.start),
            Some(segment) if end => segment.from_end,
            Some(segment) => segment.from_start,
            // At the very end (or the very start) of the text.
            None if end || offset > 0 => self.segments.last().map_or(offset, |s| s.from_end),
            None => 0,
        }
    }
}

impl Segment {
    /// The part `start..end` of the segment.
    fn cut(self, start: usize, end: usize) -> Self {
        if self.exact {
            Self {
                start,
                end,
                from_start: self.from_start + (start - self.start),
                from_end: self.from_start + (end - self.start),
                exact: true,
            }
        } else {
            Self { start, end, ..self }
        }
    }
}

impl Spanned for Span {
    fn span(&self) -> Option<Span> {
        Some(*self)
    }
}

impl<T: Spanned> Spanned for Option<T> {
    fn span(&self) -> Option<Span> {
        self.as_ref().and_then(Spanned::span)
    }
}

impl<T: Spanned> Spanned for [T] {
    fn span(&self) -> Option<Span> {
        Span::join(self.iter().map(Spanned::span))
    }
}

impl<T: Spanned> Spanned for Vec<T> {
    fn span(&self) -> Option<Span> {
        self.as_slice().span()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_of_spans_of_the_text() {
        let id = SourceId::fresh();
        let source = SourceText::new(Origin::Stdin, id, Rc::from("echo a\nfi b\n"), 3);

        assert_eq!(source.range(Span::new(id, 7, 9)), Some(7..9));
        assert_eq!(source.range(Span::new(id, 7, 99)), None);
    }

    #[test]
    fn another_text_has_no_range() {
        let source = SourceText::new(Origin::Stdin, SourceId::fresh(), Rc::from("echo a\n"), 1);

        assert_eq!(source.range(Span::new(SourceId::fresh(), 0, 4)), None);
    }

    #[test]
    fn a_rewritten_text_maps_back() {
        // `ll /x` became `ls -l /x`: the value stands for `ll`.
        let mut map = OffsetMap::identity("ll /x".len());
        map.replace(0, 2, "ls -l".len());

        // `/x`, after the value.
        assert_eq!(map.range(6..8), 3..5);
        // `-l`, inside the value: the alias word.
        assert_eq!(map.range(3..5), 0..2);
        // The whole command.
        assert_eq!(map.range(0..8), 0..5);
    }

    #[test]
    fn nested_rewrites_map_to_the_first_word() {
        // `a x` -> `b y x` (alias a='b y') -> `c z y x` (alias b='c z').
        let mut map = OffsetMap::identity("a x".len());
        map.replace(0, 1, "b y".len());
        map.replace(0, 1, "c z".len());

        assert_eq!(map.range(0..3), 0..1);
        assert_eq!(map.range(6..7), 2..3);
    }

    #[test]
    fn spans_join_and_widen() {
        let id = SourceId::fresh();
        let a = Span::new(id, 0, 1);
        let b = Span::new(id, 3, 4).widen(1, 1);
        let other = Span::new(SourceId::fresh(), 9, 10);

        assert_eq!(
            Span::join([Some(a), None, Some(b)]),
            Some(Span::new(id, 0, 5))
        );
        // A span of another text is left out.
        assert_eq!(a.to(other), a);
    }
}
