//! Parameter expansion (§2.6.2): the value of a parameter and the operators
//! of `${...}`. The words of the operators are expanded only when they are
//! used; `${x=word}` asks the host to assign ([`Host::assign`]).

use super::{ExpandedWord, ExpansionError, Host, text, word};
use crate::{
    shell::{Shell, ShellOption},
    syntax::{ParamExpansion, ParamOp, Parameter, Special, Word},
};

fn identity(value: &str) -> String {
    value.to_string()
}

/// A parameter expansion; `quoted` inside double quotes.
pub(super) fn expand(
    expansion: &ParamExpansion,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    let param = expansion.param;
    let value = host.shell().parameter(&param);
    let mut expanded = ExpandedWord::default();

    // `set -u`: an unset parameter is an error, unless an operator gives it a
    // value or tests it. `$@` and `$*` are never one (unset without
    // positional parameters is not an error), and like dash an unset variable
    // in an arithmetic expansion is 0.
    let tested = matches!(
        expansion.op,
        Some(
            ParamOp::Default { .. }
                | ParamOp::Assign { .. }
                | ParamOp::Error { .. }
                | ParamOp::Alternative { .. }
        )
    );
    if value.is_none()
        && !tested
        && !matches!(param, Parameter::Special(Special::At | Special::Star))
        && host.shell().options.contains(&ShellOption::Nounset)
    {
        return Err(ExpansionError::expansion(format!(
            "{param}: parameter not set"
        )));
    }

    // Between double quotes the expansion is a field even when it gives
    // nothing (`"${x:-}"`), but for `"$@"` without parameters.
    if quoted && param != Parameter::Special(Special::At) {
        expanded.push_text("", true);
    }

    // Unset, or null too with the colon (`${x:-word}`).
    let missing = |colon: bool| value.as_deref().is_none_or(|v| colon && v.is_empty());

    match &expansion.op {
        None => expanded.append(parameter_value(
            host.shell(),
            param,
            value,
            quoted,
            &identity,
        )),
        Some(ParamOp::Length) => {
            let length = match param {
                Parameter::Special(Special::At | Special::Star) => host.shell().positional.len(),
                _ => value.unwrap_or_default().chars().count(),
            };
            expanded.push_result(length.to_string(), quoted);
        }
        Some(ParamOp::Default { colon, word }) => {
            if missing(*colon) {
                expanded.append(operator_word(word, quoted, host)?);
            } else {
                expanded.append(parameter_value(
                    host.shell(),
                    param,
                    value,
                    quoted,
                    &identity,
                ));
            }
        }
        Some(ParamOp::Assign { colon, word }) => {
            if missing(*colon) {
                let Parameter::Name(name) = param else {
                    return Err(ExpansionError::expansion(format!(
                        "${param}: cannot assign in this way"
                    )));
                };
                let text = text(word, host)?;
                host.assign(name, text.clone())?;
                expanded.push_result(text, quoted);
            } else {
                expanded.append(parameter_value(
                    host.shell(),
                    param,
                    value,
                    quoted,
                    &identity,
                ));
            }
        }
        Some(ParamOp::Error { colon, word }) => {
            if missing(*colon) {
                let message = text(word, host)?;
                let message = match message.as_str() {
                    "" if *colon => "parameter null or not set",
                    "" => "parameter not set",
                    message => message,
                };
                return Err(ExpansionError::expansion(format!("{param}: {message}")));
            }
            expanded.append(parameter_value(
                host.shell(),
                param,
                value,
                quoted,
                &identity,
            ));
        }
        Some(ParamOp::Alternative { colon, word }) => {
            if !missing(*colon) {
                expanded.append(operator_word(word, quoted, host)?);
            }
        }
        // For `$@` and `$*` the pattern applies to each positional parameter
        // (dash and bash), which keep their fields.
        Some(ParamOp::RemoveSuffix { largest, pattern }) => {
            let pattern = super::pattern(pattern, host)?;
            let strip = |v: &str| pattern.strip_suffix(v, *largest).to_string();
            expanded.append(parameter_value(host.shell(), param, value, quoted, &strip));
        }
        Some(ParamOp::RemovePrefix { largest, pattern }) => {
            let pattern = super::pattern(pattern, host)?;
            let strip = |v: &str| pattern.strip_prefix(v, *largest).to_string();
            expanded.append(parameter_value(host.shell(), param, value, quoted, &strip));
        }
    }

    Ok(expanded)
}

/// The word of `${x:-word}`/`${x:+word}`: it is what the expansion gives, so
/// its unquoted text is split too (`${u:-a b}` gives two fields), what is
/// quoted in it is not.
fn operator_word(
    word: &Word,
    quoted: bool,
    host: &mut dyn Host,
) -> Result<ExpandedWord, ExpansionError> {
    Ok(word::expand(word, quoted, host)?.into_expansion())
}

/// The value of a parameter, empty when it is unset. `"$@"`, and `$@` and
/// `$*` unquoted, give each positional parameter with a boundary between
/// them, the first and the last glued to the text around them (`"a$@b"`).
/// `"$*"` is one field, joined by the `IFS` separator.
/// `map` is applied to the value, or to each positional parameter (the
/// pattern operators).
fn parameter_value(
    shell: &Shell,
    param: Parameter,
    value: Option<String>,
    quoted: bool,
    map: &dyn Fn(&str) -> String,
) -> ExpandedWord {
    let mut expanded = ExpandedWord::default();

    // What stands between the parameters where nothing is split.
    let joined = match param {
        Parameter::Special(Special::At) => " ".to_string(),
        Parameter::Special(Special::Star) if !quoted => shell.env.ifs().separator(),
        // `"$*"`: one field, the parameters mapped one by one.
        Parameter::Special(Special::Star) => {
            let values: Vec<_> = shell.positional.iter().map(|v| map(v)).collect();
            expanded.push_result(values.join(&shell.env.ifs().separator()), quoted);
            return expanded;
        }
        _ => {
            expanded.push_result(map(&value.unwrap_or_default()), quoted);
            return expanded;
        }
    };

    for (i, value) in shell.positional.iter().enumerate() {
        if i > 0 {
            expanded.push_boundary(joined.clone());
        }
        expanded.push_result(map(value), quoted);
    }

    expanded
}
