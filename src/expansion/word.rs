//! Step 1 of the expansions of a word (§2.6): the parameters and the command
//! substitutions, each part of the word in order, into an [`ExpandedWord`].
//! The shell is read through the host; a command substitution is run by it
//! ([`Host::run`]).

use super::{
    ExpandedWord, ExpansionError, Host, parameter,
    substitution::{self, Substitution, backquoted_program},
};
use crate::{
    syntax::{Word, WordPart},
    tokenizer::TokenType,
};

/// Step 1 of the expansions of `word`; `quoted` inside double quotes.
pub(super) fn expand(
    word: &Word,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    word.parts
        .iter()
        .map(|part| expand_part(part, quoted, host))
        .collect()
}

/// The text of a pattern (§2.13.1), as `Pattern` reads it: what was quoted
/// gets a `\` before its pattern characters, so that it matches itself
/// (`${x#"*"}`); unquoted text keeps its own backslashes, and what unquoted
/// expansions give stays a pattern (`p='*'; ${x#$p}`).
pub(super) fn pattern(word: &Word, host: &mut dyn Host) -> Result<String, ExpansionError> {
    let mut pattern = String::new();
    for part in &word.parts {
        pattern_part(part, false, &mut pattern, host)?;
    }
    Ok(pattern)
}

fn expand_part(
    part: &WordPart,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    let mut expanded = ExpandedWord::default();

    match part {
        // The token type says which escapes apply (`Literal` or `DqText`).
        WordPart::Literal(token) => expanded.push_text(token.text(), quoted),
        WordPart::SingleQuoted(texts) => {
            let text: String = texts.iter().map(|token| token.value).collect();
            expanded.push_text(text, true);
        }
        WordPart::DoubleQuoted(parts) => return double_quoted(parts, host),
        WordPart::Param(expansion) => return parameter::expand(expansion, quoted, host),
        WordPart::CmdSub(cmdsub) => {
            let output = substitute(Substitution::List(cmdsub), host);
            expanded.push_result(output, quoted);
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
        WordPart::Literal(token) if !quoted && token.t_type == TokenType::Literal => {
            pattern.push_str(token.value);
        }
        WordPart::DoubleQuoted(parts) => {
            for part in parts {
                pattern_part(part, true, pattern, host)?;
            }
        }
        part => {
            let text = expand_part(part, quoted, host)?.into_text();

            if quoted || matches!(part, WordPart::SingleQuoted(_) | WordPart::Literal(_)) {
                for c in text.chars() {
                    if matches!(c, '*' | '?' | '[' | '\\') {
                        pattern.push('\\');
                    }
                    pattern.push(c);
                }
            } else {
                pattern.push_str(&text);
            }
        }
    }
    Ok(())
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
        let word = SyntaxTree::word(&UnbufferedTokenizer::new(input)).unwrap();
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
