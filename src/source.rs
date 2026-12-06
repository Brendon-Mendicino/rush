//! The texts the shell runs, and where things are in them: what a diagnostic
//! needs to show the line of an error with a mark under the part that caused
//! it (`diagnostic.rs`).
//!
//! The syntax tree borrows its text from the input (`Token::value` is a slice
//! of it), so where a node is needs no bookkeeping in the tokenizer: a
//! [`Loc`] is the address range of the node's text, and the [`SourceText`]
//! the tree was parsed from turns it into byte offsets ([`SourceText::span`]).
//! `Token::start`/`end` can't serve: they count from the start of the token's
//! line.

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

/// Where a piece of text is in memory: the address of its first byte and one
/// past its last. Only meaningful against the text it was cut from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    start: usize,
    end: usize,
}

/// A range of bytes in a [`SourceText`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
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
    /// The text as it was parsed (after alias substitution): the one the
    /// [`Loc`]s point into.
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
pub trait Located {
    /// `None` for a node without text (an empty word, `''`).
    fn loc(&self) -> Option<Loc>;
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

impl Loc {
    /// Where `text` is.
    pub fn of(text: &str) -> Self {
        let start = text.as_ptr() as usize;
        Self {
            start,
            end: start + text.len(),
        }
    }

    /// The address of the first byte: places in one text compare by it.
    pub fn start(self) -> usize {
        self.start
    }

    /// From the start of `self` to the end of `other`.
    pub fn to(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// The same range, `before` bytes earlier and `after` bytes later: the
    /// quotes around a quoted text, the `$` before a name.
    pub fn widen(self, before: usize, after: usize) -> Self {
        Self {
            start: self.start - before,
            end: self.end + after,
        }
    }

    /// The smallest range that covers every one of them.
    pub fn join(locs: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        locs.into_iter().flatten().reduce(Self::to)
    }
}

impl Span {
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
    pub fn new(origin: Origin, text: Rc<str>, first_line: usize) -> Rc<Self> {
        Rc::new(Self {
            origin,
            text,
            first_line,
            written: None,
        })
    }

    /// A text that alias substitution made out of `written`, its offsets
    /// mapped back to it by `map`.
    pub fn rewritten(
        origin: Origin,
        text: Rc<str>,
        first_line: usize,
        written: Rc<str>,
        map: OffsetMap,
    ) -> Rc<Self> {
        Rc::new(Self {
            origin,
            text,
            first_line,
            written: Some((written, map)),
        })
    }

    /// The text as the user wrote it: what a diagnostic shows, and what the
    /// spans count in.
    pub fn shown(&self) -> &str {
        match &self.written {
            Some((written, _)) => written,
            None => &self.text,
        }
    }

    /// Where `loc` is in the text as written ([`shown`](Self::shown)): `None`
    /// when it is not a piece of the parsed text (a node parsed from another
    /// text, like the body of a here-document).
    pub fn span(&self, loc: Loc) -> Option<Span> {
        let base = self.text.as_ptr() as usize;
        let start = loc.start.checked_sub(base)?;
        let end = loc.end.checked_sub(base)?;
        let span = (start <= end && end <= self.text.len()).then_some(Span { start, end })?;

        Some(match &self.written {
            Some((_, map)) => map.span(span),
            None => span,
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
    pub fn span(&self, span: Span) -> Span {
        let start = self.point(span.start, false);
        Span {
            start,
            end: self.point(span.end, true).max(start),
        }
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

impl Located for Loc {
    fn loc(&self) -> Option<Loc> {
        Some(*self)
    }
}

impl<T: Located> Located for Option<T> {
    fn loc(&self) -> Option<Loc> {
        self.as_ref().and_then(Located::loc)
    }
}

impl<T: Located> Located for [T] {
    fn loc(&self) -> Option<Loc> {
        Loc::join(self.iter().map(Located::loc))
    }
}

impl<T: Located> Located for Vec<T> {
    fn loc(&self) -> Option<Loc> {
        self.as_slice().loc()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_of_slices_of_the_text() {
        let source = SourceText::new(Origin::Stdin, Rc::from("echo a\nfi b\n"), 3);
        let fi = &source.text[7..9];

        assert_eq!(source.span(Loc::of(fi)), Some(Span { start: 7, end: 9 }));
    }

    #[test]
    fn another_text_has_no_span() {
        let source = SourceText::new(Origin::Stdin, Rc::from("echo a\n"), 1);
        let other = String::from("echo a\n");

        assert_eq!(source.span(Loc::of(&other[0..4])), None);
    }

    #[test]
    fn a_rewritten_text_maps_back() {
        // `ll /x` became `ls -l /x`: the value stands for `ll`.
        let mut map = OffsetMap::identity("ll /x".len());
        map.replace(0, 2, "ls -l".len());

        let span = |start, end| map.span(Span { start, end });
        // `/x`, after the value.
        assert_eq!(span(6, 8), Span { start: 3, end: 5 });
        // `-l`, inside the value: the alias word.
        assert_eq!(span(3, 5), Span { start: 0, end: 2 });
        // The whole command.
        assert_eq!(span(0, 8), Span { start: 0, end: 5 });
    }

    #[test]
    fn nested_rewrites_map_to_the_first_word() {
        // `a x` -> `b y x` (alias a='b y') -> `c z y x` (alias b='c z').
        let mut map = OffsetMap::identity("a x".len());
        map.replace(0, 1, "b y".len());
        map.replace(0, 1, "c z".len());

        assert_eq!(
            map.span(Span { start: 0, end: 3 }),
            Span { start: 0, end: 1 }
        );
        assert_eq!(
            map.span(Span { start: 6, end: 7 }),
            Span { start: 2, end: 3 }
        );
    }

    #[test]
    fn locs_join_and_widen() {
        let text = "a 'b' c";
        let a = Loc::of(&text[0..1]);
        let b = Loc::of(&text[3..4]).widen(1, 1);
        let source = SourceText::new(Origin::Stdin, Rc::from(text), 1);
        let joined = Loc::join([Some(a), None, Some(b)]).unwrap();

        // `source` owns another copy: compare through offsets of `text`.
        let base = text.as_ptr() as usize;
        assert_eq!((joined.start - base, joined.end - base), (0, 5));
        assert_eq!(source.span(joined), None);
    }
}
