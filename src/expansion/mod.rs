//! Word expansion (§2.6), in the order of the spec:
//!
//! 1. Tilde expansion, parameter expansion, command substitution and
//!    arithmetic expansion, beginning to end. This step runs shell code
//!    (`$(...)` forks, `${x=word}` assigns), so it is the executor's
//!    (`Executor::expand_word`): it gives an [`ExpandedWord`], the pieces of
//!    the word with what was quoted and what came from an unquoted expansion.
//! 2. Field splitting by `IFS` (§2.6.5) of the unquoted expansions, unless
//!    `IFS` is null: [`ExpandedWord::into_fields`], with the [`Ifs`] of the
//!    shell (`ShellEnv::ifs`). Where the spec has no field splitting (an
//!    assignment, a redirection target) the word is
//!    [`ExpandedWord::into_text`], or the fields with [`Ifs::null`].
//! 3. Pathname expansion (§2.6.6). TODO: not done yet.
//! 4. Quote removal (§2.6.7): the fields are plain strings, the quotes were
//!    only kept as the `quoted` of the pieces.
//!
//! TODO: tilde and arithmetic expansion in step 1.

mod fields;
mod ifs;

pub use fields::ExpandedWord;
pub use ifs::Ifs;
