//! The command history list (POSIX `fc`, XCU §`fc`): the commands an
//! interactive shell read, each complete command (all its lines) one entry,
//! numbered from 1. The numbers don't change when the oldest entries are dropped
//! to keep the list within `HISTSIZE`.
//!
//! `HISTSIZE` defaults to [`History::DEFAULT_SIZE`] (bash's 500; POSIX only asks
//! for a value at least 128 or the one in `HISTSIZE`). `HISTFILE`, when set in an
//! interactive shell, is read at startup ([`History::load`]) and the entries of
//! the session are appended to it at exit ([`History::save`]); a command of
//! several lines is written as its lines, so it comes back as separate entries
//! (bash with `cmdhist` and no `lithist` joins them with `;`; this is the
//! simple choice). Only an interactive shell has a history, like bash.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct History {
    entries: VecDeque<String>,
    /// The number of `entries[0]`, 1 when nothing was dropped yet.
    first: usize,
    /// The entries numbered below this are in the history file already (or
    /// were read from it); [`History::save`] appends the others.
    saved_upto: usize,
    /// Set by `fc` when it entered the command it re-executes itself: the
    /// executor doesn't enter the line that held the `fc` (§`fc`: "The fc
    /// command that caused the editing shall not be entered").
    pub skip_next: bool,
}

impl History {
    /// What `HISTSIZE` is when unset or not a number.
    pub const DEFAULT_SIZE: usize = 500;

    pub fn new() -> Self {
        Self {
            first: 1,
            ..Self::default()
        }
    }

    /// The number of the oldest entry, `None` when the list is empty.
    pub fn oldest(&self) -> Option<usize> {
        (!self.entries.is_empty()).then_some(self.first)
    }

    /// The number of the most recent entry, `None` when the list is empty.
    pub fn newest(&self) -> Option<usize> {
        (!self.entries.is_empty()).then(|| self.first + self.entries.len() - 1)
    }

    /// The entry with this number.
    pub fn get(&self, number: usize) -> Option<&str> {
        number
            .checked_sub(self.first)
            .and_then(|i| self.entries.get(i))
            .map(String::as_str)
    }

    /// The number of the most recent entry that starts with `prefix`, looking
    /// at the entries up to the number `from`.
    pub fn find_prefix(&self, prefix: &str, from: usize) -> Option<usize> {
        let top = from.checked_sub(self.first)?.min(self.entries.len() - 1);
        (0..=top)
            .rev()
            .find(|&i| self.entries[i].starts_with(prefix))
            .map(|i| self.first + i)
    }

    /// Enter a command (without its trailing newline), keeping at most `size`
    /// entries. Blank commands are not entered.
    pub fn add(&mut self, command: &str, size: usize) {
        let command = command.trim_end_matches('\n');
        if command.trim().is_empty() {
            return;
        }

        self.entries.push_back(command.to_string());
        while self.entries.len() > size.max(1) {
            self.entries.pop_front();
            self.first += 1;
        }
    }

    /// Take the lines of the history file, at startup: they count as saved.
    pub fn load(&mut self, path: &Path, size: usize) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            self.add(line, size);
        }
        self.saved_upto = self.first + self.entries.len();
    }

    /// Append the entries not saved yet to the history file, at exit.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let next = self.first + self.entries.len();
        for number in self.saved_upto.max(self.first)..next {
            writeln!(file, "{}", self.entries[number - self.first])?;
        }
        self.saved_upto = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_survive_the_dropping_of_old_entries() {
        let mut history = History::new();
        for c in ["a", "b", "c", "d"] {
            history.add(c, 3);
        }

        assert_eq!(history.oldest(), Some(2));
        assert_eq!(history.newest(), Some(4));
        assert_eq!(history.get(1), None);
        assert_eq!(history.get(2), Some("b"));
    }

    #[test]
    fn finds_the_latest_prefix() {
        let mut history = History::new();
        for c in ["echo a", "ls", "echo b"] {
            history.add(c, 10);
        }

        assert_eq!(history.find_prefix("echo", 3), Some(3));
        assert_eq!(history.find_prefix("echo", 2), Some(1));
        assert_eq!(history.find_prefix("x", 3), None);
    }

    #[test]
    fn blank_commands_are_not_entered() {
        let mut history = History::new();
        history.add("  \n", 10);

        assert_eq!(history.newest(), None);
    }
}
