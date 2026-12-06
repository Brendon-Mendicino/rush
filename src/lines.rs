//! The lines the tokenizer reads: one text, cut in lines. `BufTokenizer` goes
//! through them one at a time, and its tokens say where they are as offsets
//! in the whole text (the lines one after the other), not in their line.
//!
//! The text stays one string: a quote, a `$((...))` or a backquoted command
//! can span lines, and its token is one slice over them.

use crate::source::SourceId;

/// A text the tokenizer reads, and where each of its lines starts.
#[derive(Debug)]
pub struct Lines<'a> {
    /// Which text it is: the tokens carry it.
    id: SourceId,
    text: &'a str,
    /// Where `text` starts in the text `id` names: 0, unless it is a piece of
    /// one, read again on its own.
    base: usize,
    /// Where each line starts in `text`. Every line but the last ends in a
    /// newline; there is no empty line after a final newline.
    starts: Vec<usize>,
    /// It is all the input there will be: a here-document without its
    /// delimiter line ends at the end of the input (dash and bash warn and go
    /// on) instead of being incomplete.
    final_input: bool,
}

impl<'a> Lines<'a> {
    /// The lines of `text`, a text of its own.
    pub fn new(text: &'a str) -> Self {
        Self::within(text, SourceId::fresh(), 0)
    }

    /// The lines of `text`, which starts `base` bytes into the text `id`.
    pub fn within(text: &'a str, id: SourceId, base: usize) -> Self {
        let mut starts = Vec::new();
        let mut at = 0;
        while at < text.len() {
            starts.push(at);
            at += line_len(&text[at..]);
        }

        Self {
            id,
            text,
            base,
            starts,
            final_input: false,
        }
    }

    /// Whether it is all the input there will be (see `final_input`).
    pub fn final_input(self, final_input: bool) -> Self {
        Self {
            final_input,
            ..self
        }
    }

    pub fn is_final(&self) -> bool {
        self.final_input
    }

    pub fn id(&self) -> SourceId {
        self.id
    }

    /// The number of lines.
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// The line `index`, its newline included.
    pub fn line(&self, index: usize) -> &'a str {
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.text.len());
        &self.text[self.starts[index]..end]
    }

    /// The text from the start of the line `index` to the end.
    pub fn rest_from(&self, index: usize) -> &'a str {
        &self.text[self.starts[index]..]
    }

    /// Where the line `index` starts in the text `id` names.
    pub fn offset(&self, index: usize) -> usize {
        self.base + self.starts[index]
    }

    /// The line an offset of the text `id` names is on, and how many bytes
    /// into it, both from 0. `None` when it is not in these lines.
    pub fn position(&self, offset: usize) -> Option<(usize, usize)> {
        let offset = offset.checked_sub(self.base)?;
        if offset > self.text.len() {
            return None;
        }

        let index = self.starts.partition_point(|&start| start <= offset);
        let line = index.saturating_sub(1);
        Some((line, offset - self.starts.get(line).copied().unwrap_or(0)))
    }
}

/// The length of the first line of `text`, its newline included.
fn line_len(text: &str) -> usize {
    text.find('\n').map_or(text.len(), |i| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_their_newlines() {
        let lines = Lines::new("a\nbc\nd");

        assert_eq!(lines.count(), 3);
        assert_eq!(lines.line(0), "a\n");
        assert_eq!(lines.line(1), "bc\n");
        assert_eq!(lines.line(2), "d");
        assert_eq!(lines.rest_from(1), "bc\nd");
        assert_eq!(Lines::new("a\n").count(), 1);
        assert_eq!(Lines::new("").count(), 0);
    }

    #[test]
    fn offsets_count_over_all_the_lines() {
        let lines = Lines::new("a\nbc\nd");

        assert_eq!(lines.offset(1), 2);
        assert_eq!(lines.offset(2), 5);
        assert_eq!(lines.position(0), Some((0, 0)));
        assert_eq!(lines.position(3), Some((1, 1)));
        assert_eq!(lines.position(6), Some((2, 1)));
        assert_eq!(lines.position(7), None);
    }

    #[test]
    fn a_piece_counts_from_its_place() {
        let id = SourceId::fresh();
        let lines = Lines::within("x\ny", id, 10);

        assert_eq!(lines.id(), id);
        assert_eq!(lines.offset(1), 12);
        assert_eq!(lines.position(12), Some((1, 0)));
        assert_eq!(lines.position(9), None);
    }
}
