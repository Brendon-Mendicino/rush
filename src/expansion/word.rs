//! Step 1 of the expansions of a word (§2.6): the tilde prefixes, the
//! parameters, the command substitutions and the arithmetic, each part of the
//! word in order, into an [`ExpandedWord`]. The shell is read through the
//! host; a command substitution is run by it ([`Host::run`]).

use super::{
    ExpandedWord, ExpansionError, Host, arithmetic, parameter,
    substitution::{self, Substitution, backquoted_program},
};
use crate::{
    nix,
    source::Spanned,
    syntax::{Arithmetic, Word, WordPart, is_valid_name},
    tokenizer::{Token, TokenType},
};

/// Where a tilde prefix (§2.6.1) is recognized in a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tilde {
    /// Nowhere: inside double quotes, a here-document.
    No,
    /// At the start of the word.
    Word,
    /// At the start of the word and after each unquoted `:` (§2.6.1, the
    /// value of an assignment: `PATH=~/a:~/b`).
    Assignment,
    /// Like `Assignment` for the value of a `name=value` word, which is not
    /// an assignment but is treated as one (the arguments of `export` and
    /// `readonly`, like dash): the value starts after the `=`.
    Declaration,
}

/// Step 1 of the expansions of `word`; `quoted` inside double quotes. The tilde
/// prefix of the word is expanded unless it is quoted.
pub(super) fn expand(
    word: &Word,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    let tilde = if quoted { Tilde::No } else { Tilde::Word };
    expand_with(word, quoted, tilde, host)
}

/// Step 1 of the expansions of `word`, with the tilde prefixes `tilde` says.
pub(super) fn expand_with(
    word: &Word,
    quoted: bool,
    tilde: Tilde,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    let last = word.parts.len().saturating_sub(1);

    word.parts
        .iter()
        .enumerate()
        .map(|(i, part)| match part {
            WordPart::Literal(token)
                if tilde != Tilde::No && token.t_type == TokenType::Literal =>
            {
                Ok(literal(token, tilde, i == 0, i == last, host))
            }
            part => expand_part(part, quoted, host),
        })
        .collect()
}

/// The text of a pattern (§2.13.1), as `Pattern` reads it: what was quoted
/// gets a `\` before its pattern characters, so that it matches itself
/// (`${x#"*"}`); unquoted text keeps its own backslashes, and what unquoted
/// expansions give stays a pattern (`p='*'; ${x#$p}`).
pub(super) fn pattern(word: &Word, host: &mut dyn Host) -> Result<String, ExpansionError> {
    let mut pattern = String::new();
    let last = word.parts.len().saturating_sub(1);

    for (i, part) in word.parts.iter().enumerate() {
        match part {
            // A tilde prefix at the start of the word (`${x#~}`) is quoted
            // text for the pattern: what it gives matches itself.
            WordPart::Literal(token) if i == 0 && is_pattern_text(token) => {
                for segment in tilde_segments(token.value, Tilde::Word, true, last == 0, host) {
                    match segment {
                        Segment::Text(text) => pattern.push_str(text),
                        Segment::Home(home) => escape_pattern(&home, &mut pattern),
                    }
                }
            }
            part => pattern_part(part, false, &mut pattern, host)?,
        }
    }
    Ok(pattern)
}

/// Whether `word` is a `name=value` word: its first part is unquoted text
/// that starts with a valid name and `=`. The arguments of `export` and
/// `readonly` that are one are not split.
pub(super) fn is_declaration(word: &Word) -> bool {
    match word.parts.first() {
        Some(WordPart::Literal(token)) if token.t_type == TokenType::Literal => token
            .value
            .split_once('=')
            .is_some_and(|(name, _)| is_valid_name(name)),
        _ => false,
    }
}

/// Text of a pattern word that is not quoted: as written outside quotes, or
/// the text of the word of a `${...}` inside double quotes, where the pattern
/// is still one (`"${x#*.}"`, like dash and bash; only quotes in the word make
/// characters literal).
fn is_pattern_text(token: &Token) -> bool {
    matches!(token.t_type, TokenType::Literal | TokenType::ParamDqText)
}

fn expand_part(
    part: &WordPart,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    let mut expanded = ExpandedWord::default();

    match part {
        // The token type says which escapes apply (`Literal` or `DqText`).
        WordPart::Literal(token) if !quoted && token.t_type == TokenType::Literal => {
            expanded.push_literal(token.value)
        }
        WordPart::Literal(token) => expanded.push_text(token.text(), quoted),
        WordPart::SingleQuoted { texts, .. } => {
            let text: String = texts.iter().map(|token| token.value).collect();
            expanded.push_text(text, true);
        }
        WordPart::DoubleQuoted { parts, .. } => return double_quoted(parts, host),
        // The error is about this `${...}`, rather than the whole word.
        WordPart::Param(expansion) => {
            return parameter::expand(expansion, quoted, host)
                .map_err(|e| e.at(expansion.span, ""));
        }
        WordPart::CmdSub(cmdsub) => {
            let output = substitute(Substitution::List(cmdsub), host);
            expanded.push_result(output, quoted);
        }
        WordPart::Arith(arith) => {
            let value = arithmetic(arith, host).map_err(|e| e.at(arith.token.span(), ""))?;
            expanded.push_result(value.to_string(), quoted);
        }
        WordPart::Backquoted(token) => {
            let program = backquoted_program(token.value, quoted);
            let output = substitute(Substitution::Backquoted(program), host);
            expanded.push_result(output, quoted);
        }
    }

    Ok(expanded)
}

/// The parts between double quotes, all quoted: `""` is an empty field,
/// `"$@"` without parameters is none.
fn double_quoted(parts: &[WordPart], host: &mut dyn Host) -> Result<ExpandedWord, ExpansionError> {
    if parts.is_empty() {
        let mut expanded = ExpandedWord::default();
        expanded.push_text("", true);
        return Ok(expanded);
    }

    parts
        .iter()
        .map(|part| expand_part(part, true, host))
        .collect()
}

fn pattern_part(
    part: &WordPart,
    quoted: bool,
    pattern: &mut String,
    host: &mut dyn Host,
) -> Result<(), ExpansionError> {
    match part {
        WordPart::Literal(token) if !quoted && is_pattern_text(token) => {
            pattern.push_str(token.value);
        }
        WordPart::DoubleQuoted { parts, .. } => {
            for part in parts {
                pattern_part(part, true, pattern, host)?;
            }
        }
        part => {
            let text = expand_part(part, quoted, host)?.into_text();

            if quoted || matches!(part, WordPart::SingleQuoted { .. } | WordPart::Literal(_)) {
                escape_pattern(&text, pattern);
            } else {
                pattern.push_str(&text);
            }
        }
    }
    Ok(())
}

/// `text` in a pattern, matching itself.
fn escape_pattern(text: &str, pattern: &mut String) {
    for c in text.chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
}

/// The value of an arithmetic expansion (§2.6.4): its expression is expanded
/// like a here-document body (parameters, command substitutions, nested
/// arithmetic), then evaluated.
fn arithmetic(arith: &Arithmetic, host: &mut dyn Host) -> Result<i64, ExpansionError> {
    let expression: ExpandedWord = arith
        .parts
        .iter()
        .map(|part| expand_part(part, true, host))
        .collect::<Result<_, _>>()?;

    arithmetic::evaluate(&expression.into_text(), host)
}

/// Unquoted text of a word, with its tilde prefixes expanded (see
/// [`tilde_segments`]); what they give counts as quoted: no field splitting,
/// no pathname expansion.
fn literal(token: &Token, tilde: Tilde, first: bool, last: bool, host: &dyn Host) -> ExpandedWord {
    let mut expanded = ExpandedWord::default();

    for segment in tilde_segments(token.value, tilde, first, last, host) {
        match segment {
            Segment::Text(text) => expanded.push_literal(text),
            Segment::Home(home) => expanded.push_text(home, true),
        }
    }

    expanded
}

/// A piece of the unquoted text of a word.
enum Segment<'t> {
    /// Text as written, escapes included.
    Text(&'t str),
    /// What a tilde prefix gave (never empty: an empty `HOME` leaves nothing,
    /// not even an empty field).
    Home(String),
}

/// The tilde prefixes (§2.6.1) of the unquoted text `value`: `~` or `~login`
/// up to the first unquoted `/`, at the start of the word (`first`) and, for an
/// assignment, after each unquoted `:`. The prefix has to end in this part
/// (`last` when no part follows): a `~` followed by a quote or an expansion
/// (`~$x`, `~"a"`) is not a prefix. `~` is `$HOME` (left as it is when `HOME`
/// is unset, like dash), `~login` the home directory of that user (as it is
/// when there is none: so `~+` and `~-`, which are not POSIX, stay, like in
/// dash, and `~root:x` too, outside an assignment).
fn tilde_segments<'t>(
    value: &'t str,
    tilde: Tilde,
    first: bool,
    last: bool,
    host: &dyn Host,
) -> Vec<Segment<'t>> {
    let bytes = value.as_bytes();
    let mut segments = Vec::new();

    // Where the text not given yet starts, and where the scan is.
    let mut done = 0;
    let mut i = 0;
    let mut at_start = first && tilde != Tilde::No;

    if tilde == Tilde::Declaration {
        match value.find('=') {
            Some(eq) if first && is_valid_name(&value[..eq]) => {
                i = eq + 1;
                at_start = true;
            }
            _ => at_start = false,
        }
    }

    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                at_start = false;
                i += 2;
            }
            b'~' if at_start => {
                let ends = if tilde == Tilde::Word {
                    &['/'][..]
                } else {
                    &['/', ':']
                };
                let end = value[i + 1..].find(ends).map(|n| i + 1 + n);
                // Without a delimiter the prefix goes on in the next part.
                let name = &value[i + 1..end.unwrap_or(value.len())];
                let home = (!name.contains('\\') && (end.is_some() || last))
                    .then(|| home_dir(name, host))
                    .flatten();

                at_start = false;
                if let Some(home) = home {
                    segments.push(Segment::Text(&value[done..i]));
                    if !home.is_empty() {
                        segments.push(Segment::Home(home));
                    }
                    i += 1 + name.len();
                    done = i;
                } else {
                    i += 1;
                }
            }
            b':' if tilde != Tilde::Word => {
                at_start = true;
                i += 1;
            }
            _ => {
                at_start = false;
                i += 1;
            }
        }
    }

    segments.push(Segment::Text(&value[done..]));
    segments
}

/// The home directory a tilde prefix with the login `name` stands for: `HOME`
/// when it is empty.
fn home_dir(name: &str, host: &dyn Host) -> Option<String> {
    if name.is_empty() {
        host.shell().env.get("HOME").map(String::from)
    } else {
        nix::home_dir(name)
    }
}

/// The output of a command substitution, run by the host.
fn substitute(command: Substitution, host: &mut dyn Host) -> String {
    substitution::output(&host.run(command))
}

#[cfg(test)]
mod tests {
    use crate::{
        expansion::{self, Host, Substitution},
        shell::{ReadonlyError, Shell, ShellEnv},
        syntax::SyntaxTree,
        tokenizer::UnbufferedTokenizer,
    };

    /// A host without processes: a command substitution gives the value of
    /// `x` when it runs (so the tests see the order of the effects), or what
    /// a backquoted program says after `echo `.
    struct FakeHost {
        shell: Shell,
        runs: usize,
    }

    impl FakeHost {
        fn new(vars: &[(&str, &str)], positional: &[&str]) -> Self {
            let mut env = ShellEnv::default();
            for (name, value) in vars {
                env.assign(name, value.to_string()).unwrap();
            }
            let positional = positional.iter().map(|s| s.to_string()).collect();
            Self {
                shell: Shell::with_env(env, "rush".into(), positional),
                runs: 0,
            }
        }
    }

    impl Host for FakeHost {
        fn shell(&self) -> &Shell {
            &self.shell
        }

        fn run(&mut self, substitution: Substitution) -> Vec<u8> {
            self.runs += 1;
            let output = match substitution {
                Substitution::List(_) => self.shell.env.get("x").unwrap_or_default().to_string(),
                Substitution::Backquoted(program) => {
                    program.strip_prefix("echo ").unwrap_or("").to_string()
                }
            };
            format!("{output}\n\n").into_bytes()
        }

        fn assign(&mut self, name: &str, value: String) -> Result<(), ReadonlyError> {
            self.shell.env.assign(name, value)
        }
    }

    fn fields(input: &str, host: &mut FakeHost) -> Vec<String> {
        let word = SyntaxTree::new()
            .word(&UnbufferedTokenizer::new(input))
            .unwrap();
        expansion::fields(&word, host).unwrap()
    }

    #[test]
    fn assignment_before_substitution() {
        let mut host = FakeHost::new(&[], &[]);
        assert_eq!(fields("${x=1}$(cmd)", &mut host), ["11"]);
        assert_eq!(host.shell.env.get("x"), Some("1"));
    }

    #[test]
    fn default_word_runs_only_when_used() {
        let mut host = FakeHost::new(&[("y", "set")], &[]);
        assert_eq!(fields("${y:-$(cmd)}", &mut host), ["set"]);
        assert_eq!(host.runs, 0);
        assert_eq!(fields("${u:-$(cmd)}", &mut host), [""; 0]);
        assert_eq!(host.runs, 1);
    }

    #[test]
    fn substitution_output_is_split() {
        let mut host = FakeHost::new(&[("x", "a  b")], &[]);
        assert_eq!(fields("$(cmd)", &mut host), ["a", "b"]);
        assert_eq!(fields("\"$(cmd)\"", &mut host), ["a  b"]);
        assert_eq!(fields(r"`echo \$x`", &mut host), ["$x"]);
    }

    #[test]
    fn positional_parameters() {
        let mut host = FakeHost::new(&[], &["a b", "c"]);
        assert_eq!(fields("\"$@\"", &mut host), ["a b", "c"]);
        assert_eq!(fields("$@", &mut host), ["a", "b", "c"]);
        assert_eq!(fields("\"x$*y\"", &mut host), ["xa b cy"]);
    }

    #[test]
    fn pattern_quoting() {
        let mut host = FakeHost::new(&[("x", "a*b*c"), ("p", "*")], &[]);
        assert_eq!(fields("${x%\"*\"*}", &mut host), ["a*b"]);
        assert_eq!(fields("${x#$p}", &mut host), ["a*b*c"]);
        assert_eq!(fields("${x##$p}", &mut host), [""; 0]);
        assert_eq!(fields("${x##*\\*}", &mut host), ["c"]);
    }
}
