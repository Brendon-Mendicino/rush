//! Word expansion (§2.6). This module makes the words: it reads the shell and
//! never changes it. Its two effects, running a command substitution and the
//! assignment of `${x=word}`, are carried out by the [`Host`] it is given:
//! the executor, which owns the shell.
//!
//! The steps of §2.6, in order:
//! 1. Tilde expansion, parameter expansion, command substitution and
//!    arithmetic expansion, beginning to end: `word.rs` (the operators of
//!    `${...}` in `parameter.rs`, the text of `$(...)` and backquotes in
//!    `substitution.rs`; the evaluation of `$((...))` in `arithmetic.rs`).
//!    It gives an [`ExpandedWord`], the pieces of the word with what was
//!    quoted and what came from an unquoted expansion. A tilde prefix
//!    (§2.6.1) counts as quoted.
//! 2. Field splitting by `IFS` (§2.6.5) of the unquoted expansions, unless
//!    `IFS` is null: [`ExpandedWord::into_fields`], with the [`Ifs`] of the
//!    shell (`ShellEnv::ifs`).
//! 3. Pathname expansion (§2.6.6): `glob.rs`, on the fields that have an
//!    unquoted `*`, `?` or `[` ([`fields::Field::pattern`]), unless `set -f`
//!    is on (`ShellOption::Noglob`); a pattern that matches nothing stays.
//!    Only [`fields`] and [`declaration`] (not for a `name=value` word) do it.
//! 4. Quote removal (§2.6.7): the fields are plain strings, the quotes were
//!    only kept as the `quoted` of the pieces.
//!
//! Which steps a word goes through depends on where it is. Each context is
//! one function of this module:
//!
//! | Function    | Words                                                     | Field splitting | Gives                  |
//! |-------------|-----------------------------------------------------------|-----------------|------------------------|
//! | [`fields`]  | command words (§2.9.1), the words of `for` (§2.9.4.2)     | by `IFS`        | the fields, globbed    |
//! | [`text`]    | the word of `${x=w}`/`${x?w}`, of `case` (§2.9.4.3)       | no              | one text               |
//! | [`assignment`] | assignment values (§2.9.1), tilde after each `:`       | no              | one text               |
//! | [`declaration`] | the arguments of `export`/`readonly`: a `name=value` one text, the others as `fields` | only if not `name=value` | the fields, globbed |
//! | [`target`]  | redirection words (§2.7)                                  | no (like dash)  | one field, or `None`   |
//! | [`pattern`] | `${x%p}` and the like (§2.6.2), `case` patterns (§2.9.4.3)| no              | a [`Pattern`]          |
//! | [`heredoc`] | the body of a here-document (§2.7.4)                      | no              | one text               |

mod arithmetic;
mod fields;
mod glob;
mod ifs;
mod parameter;
mod substitution;
mod word;

use crate::{
    error::Error,
    lines::Lines,
    pattern::Pattern,
    shell::{ReadonlyError, Shell, ShellOption},
    source::Span,
    syntax::{HereDoc, SyntaxTree, Word},
    tokenizer::BufTokenizer,
};

pub use fields::ExpandedWord;
pub use ifs::{Delimiter, Ifs};
pub use substitution::Substitution;
use word::Tilde;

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
/// `${1=x}`, `${x=y}` with `x` readonly. An [`Error`] of the kind
/// [`Kind::Expansion`](crate::error::Kind::Expansion), made by
/// [`Error::expansion`]; the message is without `rush: `.
pub type ExpansionError = Error;

/// The fields of a word: steps 1, 2 (by the `IFS` of the shell) and 4.
/// `"$@"`, and `$@` and `$*` unquoted, give a field per positional parameter;
/// an unquoted expansion that gives nothing removes its field (`cmd $EMPTY`
/// has no argument), unless the word has quotes (`""`).
/// A field with an unquoted `*`, `?` or `[` is replaced by the paths it
/// matches (step 3), if any.
pub fn fields(word: &Word, host: &mut dyn Host) -> Result<Vec<String>, ExpansionError> {
    let expanded = word::expand(word, false, host)?;
    Ok(split_and_glob(expanded, host))
}

/// Steps 2 and 3 of `expanded`. `IFS` is read after step 1: a `${IFS=...}` in
/// the word already counts. With `set -f` (`ShellOption::Noglob`) there is no
/// pathname expansion.
fn split_and_glob(expanded: ExpandedWord, host: &dyn Host) -> Vec<String> {
    let shell = host.shell();
    let noglob = shell.options.contains(&ShellOption::Noglob);

    let mut result = Vec::new();
    for field in expanded.into_patterns(&shell.env.ifs()) {
        let paths = match &field.pattern {
            Some(pattern) if !noglob => glob::expand(pattern),
            _ => Vec::new(),
        };
        if paths.is_empty() {
            result.push(field.text);
        } else {
            result.extend(paths);
        }
    }
    result
}

/// The fields of an argument of `export` or `readonly` (like dash, which
/// treats them as assignments): a `name=value` word has the tilde prefixes of
/// an assignment value expanded (`export PATH=~/bin:$PATH`) and is one field,
/// not split by `IFS` nor globbed (`export A=$y` with `y='1 2'`; POSIX Issue 7
/// would split it, Issue 8 and dash, bash do not). Any other word is expanded
/// as [`fields`] does (`export $names`).
pub fn declaration(word: &Word, host: &mut dyn Host) -> Result<Vec<String>, ExpansionError> {
    let expanded = word::expand_with(word, false, Tilde::Declaration, host)?;
    if word::is_declaration(word) {
        return Ok(vec![expanded.into_text()]);
    }
    Ok(split_and_glob(expanded, host))
}

/// The text of a word where there is no field splitting: steps 1 and 4.
/// `$@` is joined by spaces, `$*` by the first character of `IFS`.
pub fn text(word: &Word, host: &mut dyn Host) -> Result<String, ExpansionError> {
    Ok(word::expand(word, false, host)?.into_text())
}

/// The value of an assignment (§2.9.1): as [`text`], and the tilde prefixes
/// are expanded after each unquoted `:` too (`PATH=~/a:~/b`, §2.6.1).
pub fn assignment(word: &Word, host: &mut dyn Host) -> Result<String, ExpansionError> {
    Ok(word::expand_with(word, false, Tilde::Assignment, host)?.into_text())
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

/// The body of a here-document (§2.7.4): as it is when the delimiter was
/// quoted, otherwise with the parameter expansions and command substitutions
/// done, no field splitting and no quotes (`"` and `'` are text; `\` only
/// escapes `$`, a backquote, `\` and a newline). The body is parsed here, each
/// time the command runs, so a `${...}` that is malformed fails the command
/// (dash reports it when it reads the body).
pub fn heredoc(here: &HereDoc, host: &mut dyn Host) -> Result<String, ExpansionError> {
    if here.quoted {
        return Ok(here.body.clone());
    }

    let lines = Lines::new(&here.body);
    // A text of its own: the word is all of it.
    let span = Span::new(lines.id(), 0, here.body.len());
    let tokenizer = BufTokenizer::from_lines(lines);
    let parts = SyntaxTree::new()
        .here_body(&tokenizer)
        .ok_or_else(|| ExpansionError::expansion("syntax error: bad substitution"))?;

    Ok(word::expand(&Word { parts, span }, true, host)?.into_text())
}

/// A prompt string (`PS4` for `set -x`): its parameter expansions, command
/// substitutions and arithmetic are done like in the body of a here-document
/// (dash and bash do these, bash also expands the backslash escapes of `PS1`
/// only for `PS1`).
pub fn prompt(text: &str, host: &mut dyn Host) -> Result<String, ExpansionError> {
    let lines = Lines::new(text);
    // A text of its own: the word is all of it.
    let span = Span::new(lines.id(), 0, text.len());
    let tokenizer = BufTokenizer::from_lines(lines);
    let parts = SyntaxTree::new()
        .here_body(&tokenizer)
        .ok_or_else(|| ExpansionError::expansion("syntax error: bad substitution"))?;

    Ok(word::expand(&Word { parts, span }, true, host)?.into_text())
}
