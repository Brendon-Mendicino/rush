//! Word expansion (§2.6). This module makes the words: it reads the shell and
//! never changes it. Its two effects, running a command substitution and the
//! assignment of `${x=word}`, are carried out by the [`Host`] it is given:
//! the executor, which owns the shell.
//!
//! The steps of §2.6, in order:
//! 1. Tilde expansion, parameter expansion, command substitution and
//!    arithmetic expansion, beginning to end: `word.rs` (the operators of
//!    `${...}` in `parameter.rs`, the text of `$(...)` and backquotes in
//!    `substitution.rs`). It gives an [`ExpandedWord`], the pieces of the
//!    word with what was quoted and what came from an unquoted expansion.
//!    TODO: tilde and arithmetic expansion.
//! 2. Field splitting by `IFS` (§2.6.5) of the unquoted expansions, unless
//!    `IFS` is null: [`ExpandedWord::into_fields`], with the [`Ifs`] of the
//!    shell (`ShellEnv::ifs`).
//! 3. Pathname expansion (§2.6.6). TODO: not done yet.
//! 4. Quote removal (§2.6.7): the fields are plain strings, the quotes were
//!    only kept as the `quoted` of the pieces.
//!
//! Which steps a word goes through depends on where it is. Each context is
//! one function of this module:
//!
//! | Function    | Words                                                     | Field splitting | Gives                  |
//! |-------------|-----------------------------------------------------------|-----------------|------------------------|
//! | [`fields`]  | command words (§2.9.1), the words of `for` (§2.9.4.2)     | by `IFS`        | the fields             |
//! | [`text`]    | assignment values (§2.9.1), the word of `${x=w}`/`${x?w}` | no              | one text               |
//! | [`target`]  | redirection words (§2.7)                                  | no (like dash)  | one field, or `None`   |
//! | [`pattern`] | `${x%p}` and the like (§2.6.2), `case` patterns (§2.9.4.3)| no              | a [`Pattern`]          |

mod fields;
mod ifs;
mod parameter;
mod substitution;
mod word;

use std::fmt;

use crate::{
    pattern::Pattern,
    shell::{ReadonlyError, Shell},
    syntax::Word,
};

pub use fields::ExpandedWord;
pub use ifs::Ifs;
pub use substitution::Substitution;

/// What word expansion needs from the shell running it: the state to read,
/// and the two effects it doesn't carry out itself. Implemented by the
/// executor.
pub trait Host {
    /// The shell, read-only: the parameters, `IFS`.
    fn shell(&self) -> &Shell;

    /// Run a command substitution (§2.6.3) and give its output, as it is:
    /// this module removes the trailing newlines.
    fn run(&mut self, substitution: Substitution) -> Vec<u8>;

    /// `${name=word}` (§2.6.2): assign the variable.
    fn assign(&mut self, name: &str, value: String) -> Result<(), ReadonlyError>;
}

/// An expansion that can't be done (§2.8.1): `${x?}` with `x` unset,
/// `${1=x}`, `${x=y}` with `x` readonly. The message, without `rush: `.
// TODO: handled by the application's error handler (TODO.md §10).
#[derive(Debug, Clone)]
pub struct ExpansionError(String);

impl fmt::Display for ExpansionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `${x=word}` with `x` readonly.
impl From<ReadonlyError> for ExpansionError {
    fn from(e: ReadonlyError) -> Self {
        Self(e.to_string())
    }
}

/// The fields of a word: steps 1, 2 (by the `IFS` of the shell) and 4.
/// `"$@"`, and `$@` and `$*` unquoted, give a field per positional parameter;
/// an unquoted expansion that gives nothing removes its field (`cmd $EMPTY`
/// has no argument), unless the word has quotes (`""`).
///
/// TODO: pathname expansion (step 3).
pub fn fields(word: &Word, host: &mut dyn Host) -> Result<Vec<String>, ExpansionError> {
    let expanded = word::expand(word, false, host)?;
    // Read after step 1: a `${IFS=...}` in the word already counts.
    Ok(expanded.into_fields(&host.shell().env.ifs()))
}

/// The text of a word where there is no field splitting: steps 1 and 4.
/// `$@` is joined by spaces, `$*` by the first character of `IFS`.
pub fn text(word: &Word, host: &mut dyn Host) -> Result<String, ExpansionError> {
    Ok(word::expand(word, false, host)?.into_text())
}

/// The word of a redirection: steps 1 and 4, not split by `IFS` (§2.7, like
/// dash: `>$x` with `x="a b"` opens `a b`). `None` unless it gives exactly
/// one field (bash: `>$EMPTY` is an ambiguous redirect).
pub fn target(word: &Word, host: &mut dyn Host) -> Result<Option<String>, ExpansionError> {
    let fields = word::expand(word, false, host)?.into_fields(&Ifs::null());
    Ok(<[String; 1]>::try_from(fields).ok().map(|[field]| field))
}

/// A pattern (§2.13.1): step 1, what was quoted matching itself (`"*"`),
/// what unquoted expansions give staying a pattern (`p='*'; ${x#$p}`).
pub fn pattern(word: &Word, host: &mut dyn Host) -> Result<Pattern, ExpansionError> {
    Ok(Pattern::new(&word::pattern(word, host)?))
}
