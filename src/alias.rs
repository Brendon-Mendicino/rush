//! Alias substitution (POSIX §2.3.1), done on the text before the real parse.
//!
//! The parser has to see the value of an alias as if it had been typed, and its
//! AST borrows from the input, so the substitution is made on the text: parse
//! the input with the aliases known to the tokenizer; where the parser meets a
//! word that is subject to substitution it records it (`Aliases::word`, called
//! by `cmd_name`, `cmd_word` and `cmd_suffix`) and the text is rewritten at that
//! place; then the input is parsed again from the start, until no word is left to
//! substitute. The result is what the executor parses for good, so an alias in
//! the body of a function is substituted when the function is defined (like
//! dash), and the aliases defined by a command are not seen by the commands read
//! with it: they take effect for the next input (also like dash, which reads and
//! runs a command line at a time).
//!
//! The rules (§2.3.1): the word must be unquoted and a command name; the value
//! can hold anything (operators, several words, reserved words); an alias is not
//! substituted again inside its own value (`alias ls='ls -l'`); and when the
//! value ends in a blank the next word is checked too (`alias sudo='sudo '`),
//! also when it is an argument.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use crate::{lines::Lines, source::OffsetMap, syntax::SyntaxTree, tokenizer::BufTokenizer};

/// Upper bound of the substitutions of one input: chains of aliases end by
/// themselves (the recursion guard), this only stops a pathological input.
const LIMIT: usize = 10_000;

/// A substitution of one input, as the parser sees it. Clones share the state:
/// the tokenizer's clones, made to backtrack, all report to the same one.
#[derive(Debug, Clone)]
pub struct Aliases(Rc<RefCell<State>>);

#[derive(Debug)]
struct State {
    table: BTreeMap<String, String>,
    /// Where the input being parsed starts in memory: the tokens are slices of
    /// it, so a token's offset is its address less this.
    base: usize,
    /// The values already substituted, as ranges of the current text.
    active: Vec<Active>,
    /// Offsets of the words that are checked although they are not command
    /// names: the ones after an alias whose value ends in a blank.
    eligible: Vec<usize>,
    /// The first word still to substitute.
    pending: Option<Pending>,
}

/// The value of the alias `name` stands at `start..end`: inside it, `name` is
/// not substituted again.
#[derive(Debug)]
struct Active {
    name: String,
    start: usize,
    end: usize,
}

/// An input after alias substitution.
#[derive(Debug)]
pub struct Substituted {
    /// What the shell parses.
    pub text: String,
    /// The input as it was written and how the offsets of `text` map back to
    /// it, when a substitution changed it: what a diagnostic shows.
    pub written: Option<(String, OffsetMap)>,
}

/// A word to replace with the value of its alias.
#[derive(Debug)]
struct Pending {
    name: String,
    value: String,
    start: usize,
    end: usize,
}

impl Aliases {
    fn new(table: &BTreeMap<String, String>, text: &str) -> Self {
        Self(Rc::new(RefCell::new(State {
            table: table.clone(),
            base: text.as_ptr() as usize,
            active: Vec::new(),
            eligible: Vec::new(),
            pending: None,
        })))
    }

    /// The parser found `word`, one unquoted literal of the input, where a
    /// command name goes (`command`) or among the arguments. If it is an alias
    /// that is to be substituted, remember it; the parse goes on, it is thrown
    /// away.
    pub fn word(&self, word: &str, command: bool) {
        let mut state = self.0.borrow_mut();
        let start = (word.as_ptr() as usize).wrapping_sub(state.base);
        let end = start + word.len();

        if !command && !state.eligible.contains(&start) {
            return;
        }
        let Some(value) = state.table.get(word) else {
            return;
        };
        let inside_itself = state
            .active
            .iter()
            .any(|a| a.name == word && a.start <= start && end <= a.end);
        if inside_itself || state.pending.as_ref().is_some_and(|p| p.start <= start) {
            return;
        }

        state.pending = Some(Pending {
            name: word.to_string(),
            value: value.clone(),
            start,
            end,
        });
    }

    /// The substitution the parse asked for, if any.
    fn take(&self) -> Option<Pending> {
        self.0.borrow_mut().pending.take()
    }

    /// `text` with the substitution made: the offsets of the ranges kept for the
    /// next parse follow the change.
    fn apply(&self, text: &str, pending: Pending) -> String {
        let mut state = self.0.borrow_mut();
        let Pending {
            name,
            value,
            start,
            end,
        } = pending;
        let new_end = start + value.len();

        for active in &mut state.active {
            if active.start <= start && end <= active.end {
                active.end = active.end - (end - start) + value.len();
            } else if active.start >= end {
                active.start = active.start - (end - start) + value.len();
                active.end = active.end - (end - start) + value.len();
            }
        }
        for eligible in &mut state.eligible {
            if *eligible >= end {
                *eligible = *eligible - (end - start) + value.len();
            }
        }
        state.active.push(Active {
            name,
            start,
            end: new_end,
        });

        let mut result = String::with_capacity(text.len() - (end - start) + value.len());
        result.push_str(&text[..start]);
        result.push_str(&value);
        result.push_str(&text[end..]);

        // A value that ends in a blank makes the next word a candidate.
        if value.ends_with([' ', '\t']) {
            let blanks = result[new_end..]
                .find(|c| c != ' ' && c != '\t')
                .unwrap_or(result.len() - new_end);
            state.eligible.push(new_end + blanks);
        }

        result
    }

    /// Where the new text starts in memory, for the next round.
    fn rebase(&self, text: &str) {
        self.0.borrow_mut().base = text.as_ptr() as usize;
    }
}

/// `text` with the aliases of `table` substituted. `final_input` is how the
/// tokenizer is told that the input is all there is (as for the real parse).
pub fn substitute(
    table: &BTreeMap<String, String>,
    text: String,
    final_input: bool,
) -> Substituted {
    if table.is_empty() {
        return Substituted {
            text,
            written: None,
        };
    }

    let mut text = text;
    let mut written: Option<(String, OffsetMap)> = None;
    let aliases = Aliases::new(table, &text);
    for _ in 0..LIMIT {
        aliases.rebase(&text);
        let pending = {
            let tokenizer = BufTokenizer::from_lines(Lines::new(&text).final_input(final_input));
            tokenizer.set_aliases(aliases.clone());
            // The tree is not used: only what the parser met on its way.
            let _ = SyntaxTree::parse(&tokenizer);
            aliases.take()
        };

        match pending {
            Some(pending) => {
                let (_, map) =
                    written.get_or_insert_with(|| (text.clone(), OffsetMap::identity(text.len())));
                map.replace(pending.start, pending.end, pending.value.len());
                text = aliases.apply(&text, pending);
            }
            None => break,
        }
    }

    Substituted { text, written }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn expand(pairs: &[(&str, &str)], text: &str) -> String {
        substitute(&table(pairs), text.to_string(), true).text
    }

    #[test]
    fn the_command_name_is_replaced() {
        assert_eq!(expand(&[("ll", "ls -l")], "ll /tmp\n"), "ls -l /tmp\n");
    }

    #[test]
    fn only_a_command_name() {
        assert_eq!(expand(&[("ll", "ls")], "echo ll\n"), "echo ll\n");
        assert_eq!(expand(&[("ll", "ls")], "'ll'\n"), "'ll'\n");
        assert_eq!(expand(&[("ll", "ls")], "\\ll\n"), "\\ll\n");
    }

    #[test]
    fn an_alias_is_not_substituted_inside_its_own_value() {
        assert_eq!(expand(&[("ls", "ls -l")], "ls\n"), "ls -l\n");
        assert_eq!(expand(&[("a", "b"), ("b", "a")], "a\n"), "a\n");
    }

    #[test]
    fn a_blank_at_the_end_checks_the_next_word() {
        let aliases = [("s", "sudo "), ("ll", "ls -l")];
        assert_eq!(expand(&aliases, "s   ll\n"), "sudo    ls -l\n");
        assert_eq!(
            expand(&[("s", "sudo"), ("ll", "ls")], "s ll\n"),
            "sudo ll\n"
        );
    }

    #[test]
    fn after_operators_and_reserved_words() {
        assert_eq!(
            expand(&[("x", "echo")], "if x a; then x b | x c; fi\n"),
            "if echo a; then echo b | echo c; fi\n"
        );
    }
}
