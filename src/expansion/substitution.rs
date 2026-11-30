//! Command substitution (§2.6.3), its text: what the [`Host`](super::Host)
//! is asked to run, and what its output becomes. Running it (a forked shell)
//! is the executor's.

use crate::syntax::CmdSub;

/// The shell code of a command substitution, for the host to run.
#[derive(Debug, Clone)]
pub enum Substitution<'w> {
    /// `$(list)`, already parsed.
    List(&'w CmdSub<'w>),
    /// `` `...` ``: its program, the backquote escapes removed
    /// ([`backquoted_program`]); parsed when it runs.
    Backquoted(String),
}

/// What a command substitution gives: its output without the trailing
/// newlines ("removing sequences of one or more <newline> characters at the
/// end of the substitution"). Bytes that aren't UTF-8 are replaced.
pub(super) fn output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\n')
        .to_string()
}

/// The program inside `` `...` ``: without the backquotes, and with the
/// backslashes that escape `$`, `` ` `` and `\\` removed (also `"` inside double
/// quotes); the others stay.
pub(super) fn backquoted_program(raw: &str, quoted: bool) -> String {
    let inner = raw
        .strip_prefix('`')
        .and_then(|raw| raw.strip_suffix('`'))
        .unwrap_or(raw);

    let mut program = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        let escaped = chars
            .peek()
            .is_some_and(|&next| matches!(next, '$' | '`' | '\\') || (quoted && next == '"'));
        if c == '\\' && escaped {
            program.extend(chars.next());
        } else {
            program.push(c);
        }
    }

    program
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_drops_trailing_newlines() {
        assert_eq!(output(b"a\nb\n\n"), "a\nb");
        assert_eq!(output(b"\n"), "");
    }

    #[test]
    fn backquote_escapes() {
        assert_eq!(
            backquoted_program(r"`echo \$x \\ \a`", false),
            r"echo $x \ \a"
        );
        assert_eq!(backquoted_program(r#"`echo \"`"#, false), r#"echo \""#);
        assert_eq!(backquoted_program(r#"`echo \"`"#, true), r#"echo ""#);
    }
}
