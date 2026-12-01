//! A word after the first step of the expansions (§2.6), and the steps that
//! follow it: field splitting (§2.6.5), then pathname expansion (§2.6.6, done
//! by `glob.rs` on the [`Field`]s), then quote removal (§2.6.7). Each field
//! keeps, besides its text, the pattern it makes when it has an unquoted
//! `*`, `?` or `[`: the quoted characters escaped with a `\`, so that they
//! match themselves.

use super::ifs::{Delimiter, Ifs};

/// A piece of an expanded word: what one part of the word gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Text field splitting leaves alone: the word's own literal text, or
    /// anything quoted. Quoted text keeps its field even when empty (`""`).
    Text { text: String, quoted: bool },
    /// What an unquoted expansion gave (a parameter, `$(...)`): field
    /// splitting applies to it.
    Expansion(String),
    /// Between two positional parameters of `$@`/`$*` (also `"$@"`): their
    /// fields stay apart. Where nothing is split (an assignment) `joined`
    /// stands in for it: a space for `$@`, the `IFS` separator for `$*`.
    Boundary { joined: String },
}

/// The pieces of a word, in order: the first step of the expansions done,
/// quotes not removed yet (they are the `quoted` of the pieces).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ExpandedWord {
    pieces: Vec<Piece>,
}

/// A field after field splitting: its text (quotes removed), and the pattern
/// it stands for when it has an unquoted pattern character (`*`, `?`, `[`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub text: String,
    /// The text with `\` before each quoted character (what a quote or an
    /// escape protected); `None` when nothing in the field is special.
    pub pattern: Option<String>,
}

/// Field splitting at work: the fields done, and the one being built.
#[derive(Debug, Default)]
struct FieldBuilder {
    done: Vec<Field>,
    current: String,
    /// The current field as a pattern, with the quoted characters escaped.
    pattern: String,
    /// The current field has an unquoted pattern character.
    glob: bool,
    /// The current field holds quoted text: it stays even when it is empty
    /// (`""`), where an unquoted expansion that gives nothing is removed.
    keep: bool,
}

impl ExpandedWord {
    /// Text of the word itself: literal, or quoted.
    pub fn push_text(&mut self, text: impl Into<String>, quoted: bool) {
        self.pieces.push(Piece::Text {
            text: text.into(),
            quoted,
        });
    }

    /// What an expansion gave: split later, unless it was quoted.
    pub fn push_result(&mut self, text: impl Into<String>, quoted: bool) {
        let text = text.into();
        self.pieces.push(if quoted {
            Piece::Text { text, quoted }
        } else {
            Piece::Expansion(text)
        });
    }

    /// The end of a positional parameter of `$@`/`$*`, another follows.
    pub fn push_boundary(&mut self, joined: impl Into<String>) {
        self.pieces.push(Piece::Boundary {
            joined: joined.into(),
        });
    }

    pub fn append(&mut self, mut other: ExpandedWord) {
        self.pieces.append(&mut other.pieces);
    }

    /// Unquoted text of the word as written (`raw` still has its escapes):
    /// each character a `\` escapes counts as quoted, so `\*` is not a
    /// pattern. Like `Token::text` for a `Literal` (a `\` before a newline
    /// goes away with it, a last `\` stays).
    pub fn push_literal(&mut self, raw: &str) {
        let mut plain = String::new();
        let mut chars = raw.chars().peekable();

        while let Some(c) = chars.next() {
            let Some(&next) = chars.peek().filter(|_| c == '\\') else {
                plain.push(c);
                continue;
            };

            chars.next();
            if !plain.is_empty() {
                self.push_text(std::mem::take(&mut plain), false);
            }
            if next != '\n' {
                self.push_text(next, true);
            }
        }

        if !plain.is_empty() {
            self.push_text(plain, false);
        }
    }

    /// The word of `${x:-word}`/`${x:+word}` is what the expansion gives: its
    /// unquoted text is split like any expansion (`${u:-a b}` gives two
    /// fields), what is quoted in it is not (`${u:-"a b"}`).
    pub fn into_expansion(self) -> Self {
        let pieces = self.pieces.into_iter().map(|piece| match piece {
            Piece::Text {
                text,
                quoted: false,
            } => Piece::Expansion(text),
            piece => piece,
        });
        Self {
            pieces: pieces.collect(),
        }
    }

    /// The fields of the word: field splitting by `ifs` (§2.6.5), then quote
    /// removal. A field that is empty and has no quoted text is removed.
    pub fn into_fields(self, ifs: &Ifs) -> Vec<String> {
        self.into_patterns(ifs)
            .into_iter()
            .map(|field| field.text)
            .collect()
    }

    /// The fields of the word as [`into_fields`](Self::into_fields), each
    /// with the pattern it makes for pathname expansion.
    pub fn into_patterns(self, ifs: &Ifs) -> Vec<Field> {
        let mut fields = FieldBuilder::default();

        for piece in self.pieces {
            match piece {
                Piece::Text { text, quoted } => fields.push(&text, quoted),
                // "unless IFS is null" (§2.6).
                Piece::Expansion(text) if ifs.is_null() => fields.push(&text, false),
                Piece::Expansion(text) => fields.split(&text, ifs),
                Piece::Boundary { .. } => fields.end_field(),
            }
        }

        fields.finish()
    }

    /// The word as one text, where there is no field splitting (the value of
    /// an assignment): the pieces joined, the quotes removed.
    pub fn into_text(self) -> String {
        self.pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::Text { text, .. } | Piece::Expansion(text) => text,
                Piece::Boundary { joined } => joined,
            })
            .collect()
    }
}

impl FromIterator<ExpandedWord> for ExpandedWord {
    fn from_iter<I: IntoIterator<Item = ExpandedWord>>(iter: I) -> Self {
        let mut word = Self::default();
        for other in iter {
            word.append(other);
        }
        word
    }
}

impl FieldBuilder {
    /// The current field has begun: it has text, or quoted text (even
    /// empty), so a delimiter ends it.
    fn started(&self) -> bool {
        !self.current.is_empty() || self.keep
    }

    /// Append to the current field. Quoted text keeps the field, also when
    /// it is empty.
    fn push(&mut self, text: &str, quoted: bool) {
        self.current.push_str(text);
        for c in text.chars() {
            self.push_pattern(c, quoted);
        }
        self.keep |= quoted;
    }

    /// A character of the current field, as part of its pattern.
    fn push_pattern(&mut self, c: char, quoted: bool) {
        if quoted {
            self.pattern.push('\\');
        } else {
            self.glob |= matches!(c, '*' | '?' | '[');
        }
        self.pattern.push(c);
    }

    /// End the current field, kept only when it started.
    fn end_field(&mut self) {
        let text = std::mem::take(&mut self.current);
        let pattern = std::mem::take(&mut self.pattern);
        if !text.is_empty() || self.keep {
            let pattern = self.glob.then_some(pattern);
            self.done.push(Field { text, pattern });
        }
        self.keep = false;
        self.glob = false;
    }

    /// Split what an unquoted expansion gave (§2.6.5), the first and the last
    /// field glued to the text around it.
    fn split(&mut self, text: &str, ifs: &Ifs) {
        let mut chars = text.chars().peekable();

        while let Some(c) = chars.next() {
            let Some(delimiter) = ifs.delimiter(c) else {
                self.current.push(c);
                self.push_pattern(c, false);
                continue;
            };

            match delimiter {
                // "IFS white space shall be ignored at the beginning and end
                // of the input": at the start of a field it delimits nothing,
                // so it doesn't take the `,` after it either (` ,b` gives an
                // empty field and `b`).
                Delimiter::WhiteSpace if !self.started() => continue,
                // "Non-zero-length IFS white space shall delimit a field."
                Delimiter::WhiteSpace => self.end_field(),
                // "Each occurrence in the input of an IFS character that is
                // not IFS white space [...] shall delimit a field": an empty
                // one too (`a,,b`).
                Delimiter::Other => {
                    self.keep = true;
                    self.end_field();
                }
            }

            // "[...] along with any adjacent IFS white space": the delimiter
            // takes the white space after it and, when it began as white
            // space, one other character (`a , b` is one delimiter).
            let mut other = delimiter == Delimiter::Other;
            while let Some(next) = chars.peek().and_then(|&c| ifs.delimiter(c)) {
                match next {
                    Delimiter::WhiteSpace => {}
                    Delimiter::Other if !other => other = true,
                    Delimiter::Other => break,
                }
                chars.next();
            }
        }
    }

    fn finish(mut self) -> Vec<Field> {
        self.end_field();
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Piece {
        Piece::Text {
            text: text.into(),
            quoted: false,
        }
    }

    fn quoted(text: &str) -> Piece {
        Piece::Text {
            text: text.into(),
            quoted: true,
        }
    }

    fn expansion(text: &str) -> Piece {
        Piece::Expansion(text.into())
    }

    fn boundary(joined: &str) -> Piece {
        Piece::Boundary {
            joined: joined.into(),
        }
    }

    fn fields(ifs: Option<&str>, pieces: Vec<Piece>) -> Vec<String> {
        ExpandedWord { pieces }.into_fields(&Ifs::new(ifs))
    }

    /// The fields of a lone unquoted expansion.
    fn split(ifs: Option<&str>, value: &str) -> Vec<String> {
        fields(ifs, vec![expansion(value)])
    }

    #[test]
    fn fields_keep_their_pattern_with_the_quoted_characters_escaped() {
        let patterns = |pieces| -> Vec<Option<String>> {
            ExpandedWord { pieces }
                .into_patterns(&Ifs::new(None))
                .into_iter()
                .map(|field| field.pattern)
                .collect()
        };
        assert_eq!(patterns(vec![text("a*")]), [Some("a*".to_string())]);
        assert_eq!(patterns(vec![quoted("a*")]), [None]);
        assert_eq!(
            patterns(vec![quoted("a*"), expansion("?b c")]),
            [Some("\\a\\*?b".to_string()), None]
        );
    }

    #[test]
    fn escaped_characters_of_a_literal_count_as_quoted() {
        let mut word = ExpandedWord::default();
        word.push_literal("a\\*b*");
        let fields = word.into_patterns(&Ifs::new(None));
        assert_eq!(fields[0].text, "a*b*");
        assert_eq!(fields[0].pattern.as_deref(), Some("a\\*b*"));
    }

    #[test]
    fn default_ifs_splits_on_runs_of_blanks() {
        assert_eq!(split(None, " a  b "), ["a", "b"]);
        assert_eq!(split(None, "\n \tfoo\t\tbar "), ["foo", "bar"]);
        assert_eq!(split(None, "   "), Vec::<String>::new());
        assert_eq!(split(None, ""), Vec::<String>::new());
    }

    #[test]
    fn other_characters_delimit_empty_fields() {
        assert_eq!(split(Some(","), "a,,b"), ["a", "", "b"]);
        assert_eq!(split(Some(","), ",b"), ["", "b"]);
        // A delimiter at the end makes no empty last field.
        assert_eq!(split(Some(","), "a,"), ["a"]);
        assert_eq!(split(Some(","), ","), [""]);
    }

    #[test]
    fn white_space_around_other_characters() {
        let ifs = Some(" ,");
        assert_eq!(split(ifs, " a , b ,c "), ["a", "b", "c"]);
        assert_eq!(split(ifs, " ,b"), ["", "b"]);
        assert_eq!(split(ifs, "a , , b"), ["a", "", "b"]);
        assert_eq!(split(ifs, "a ,,b"), ["a", "", "b"]);
    }

    #[test]
    fn white_space_not_in_ifs_is_text() {
        assert_eq!(split(Some(" "), "a\tb"), ["a\tb"]);
    }

    #[test]
    fn null_ifs_splits_nothing() {
        assert_eq!(split(Some(""), " a b "), [" a b "]);
    }

    #[test]
    fn the_text_around_is_glued_to_the_fields() {
        let pieces = vec![text("p"), expansion(" a b "), quoted("q")];
        assert_eq!(fields(None, pieces), ["p", "a", "b", "q"]);

        let pieces = vec![text("p"), expansion("a b"), text("q")];
        assert_eq!(fields(None, pieces), ["pa", "bq"]);
    }

    #[test]
    fn literal_text_is_never_split() {
        let pieces = vec![text("x,y"), quoted("a b")];
        assert_eq!(fields(Some(", "), pieces), ["x,ya b"]);
    }

    #[test]
    fn adjacent_expansions_are_split_apart() {
        // Like dash (bash gives `a` and `b`).
        let pieces = vec![expansion("a "), expansion(",b")];
        assert_eq!(fields(Some(" ,"), pieces), ["a", "", "b"]);
    }

    #[test]
    fn quoted_empty_text_starts_a_field() {
        // `""$x` with x=" a".
        assert_eq!(fields(None, vec![quoted(""), expansion(" a")]), ["", "a"]);
        // `$x""` with x=" ".
        assert_eq!(fields(None, vec![expansion(" "), quoted("")]), [""]);
        // `a$x` with x=" ".
        assert_eq!(fields(None, vec![text("a"), expansion(" ")]), ["a"]);
    }

    #[test]
    fn boundaries_separate_the_parameters() {
        // `$@` with "a b" "c:d" "" and IFS=: — the empty one is dropped.
        let pieces = vec![
            expansion("a b"),
            boundary(" "),
            expansion("c:d"),
            boundary(" "),
            expansion(""),
        ];
        assert_eq!(fields(Some(":"), pieces), ["a b", "c", "d"]);

        // `"x$@y"` with a "" b: quoted, the empty one stays.
        let pieces = vec![
            quoted("x"),
            quoted("a"),
            boundary(" "),
            quoted(""),
            boundary(" "),
            quoted("b"),
            quoted("y"),
        ];
        assert_eq!(fields(None, pieces), ["xa", "", "by"]);
    }

    #[test]
    fn text_joins_the_pieces() {
        let word = ExpandedWord {
            pieces: vec![
                text("<"),
                expansion("a b"),
                boundary(":"),
                quoted("c"),
                text(">"),
            ],
        };
        assert_eq!(word.into_text(), "<a b:c>");
    }

    #[test]
    fn an_operator_word_is_an_expansion() {
        let word = ExpandedWord {
            pieces: vec![text("a b"), quoted("c d")],
        };
        assert_eq!(
            word.into_expansion().pieces,
            [expansion("a b"), quoted("c d")]
        );
    }
}
