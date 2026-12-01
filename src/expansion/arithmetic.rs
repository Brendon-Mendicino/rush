//! Arithmetic expansion (§2.6.4): the evaluation of the expression of
//! `$((...))`, after its parameter expansions, command substitutions and quote
//! removal were done (`word.rs`). The values are signed 64-bit integers
//! ("signed long"), and the operators those of the C language (XCU 1.1.2.1,
//! "Arithmetic Precision and Operations"): `+ - * / %`, unary `+ - ! ~`,
//! `<< >>`, `< <= > >=`, `== !=`, `& ^ |`, `&& ||`, `?:`, parentheses, and the
//! assignments `= *= /= %= += -= <<= >>= &= ^= |=`.
//!
//! Like dash:
//! - the arithmetic wraps around (`9223372036854775807+1` is the minimum), the
//!   shifts take their count modulo 64, `MIN / -1` is `MIN`;
//! - a variable holds an integer constant (decimal, `0x` hex or `0` octal, with
//!   an optional sign and blanks around it), not an expression: `x=1+2;
//!   $((x))` is an error. Unset and empty are 0;
//! - there is no comma operator and no `++`/`--` (`x++` is an error; `--1` is
//!   the negation of `-1`, so 1);
//! - `&&`, `||` and `?:` evaluate only the operand they need: the other one is
//!   parsed but has no effect, no division by zero, no assignment.
//!
//! Assignments are carried out by the host ([`Host::assign`]).

use super::{ExpansionError, Host};

/// A token of the expression.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Number(i64),
    Name(String),
    /// An operator or a parenthesis.
    Op(&'static str),
}

/// The state of the evaluation of one expression.
struct Evaluator<'h> {
    /// The expression, for the messages.
    source: &'h str,
    tokens: Vec<Token>,
    pos: usize,
    /// Whether what is parsed has its effects: false in the operand a `&&`,
    /// `||` or `?:` skips.
    live: bool,
    host: &'h mut dyn Host,
}

/// The operators, the longest first.
const OPERATORS: &[&str] = &[
    "<<=", ">>=", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=",
    "&=", "^=", "|=", "+", "-", "*", "/", "%", "<", ">", "&", "^", "|", "!", "~", "?", ":", "(",
    ")", "=",
];

/// The binary operators from the loosest to the tightest (`&&` and `||` are in
/// `Evaluator::binary` too, as they short-circuit).
const LEVELS: &[&[&str]] = &[
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<", "<=", ">", ">="],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

/// The value of the expression `expression`.
pub(super) fn evaluate(expression: &str, host: &mut dyn Host) -> Result<i64, ExpansionError> {
    let tokens = tokenize(expression)?;
    let mut evaluator = Evaluator {
        source: expression,
        tokens,
        pos: 0,
        live: true,
        host,
    };

    let value = evaluator.assignment()?;
    match evaluator.peek() {
        None => Ok(value),
        Some(_) => Err(evaluator.error("expecting EOF")),
    }
}

/// An integer constant (§2.13 of C): decimal, `0x` hexadecimal or `0` octal.
/// Wraps around instead of failing when it is too large for a `long`.
fn constant(text: &str) -> Option<i64> {
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None if text.len() > 1 && text.starts_with('0') => (&text[1..], 8),
        None => (text, 10),
    };

    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }

    u64::from_str_radix(digits, radix).ok().map(|n| n as i64)
}

/// The value of a variable: an integer constant with an optional sign, blanks
/// around it allowed; 0 when it is unset or empty.
fn variable(name: &str, host: &dyn Host) -> Result<i64, ExpansionError> {
    let value = host.shell().env.get(name).unwrap_or_default().trim();
    if value.is_empty() {
        return Ok(0);
    }

    let (negative, digits) = match value.as_bytes()[0] {
        b'-' => (true, &value[1..]),
        b'+' => (false, &value[1..]),
        _ => (false, value),
    };

    match constant(digits) {
        Some(n) if negative => Ok(n.wrapping_neg()),
        Some(n) => Ok(n),
        None => Err(ExpansionError::expansion(format!(
            "Illegal number: {value}"
        ))),
    }
}

fn tokenize(source: &str) -> Result<Vec<Token>, ExpansionError> {
    let mut tokens = Vec::new();
    let mut rest = source;

    loop {
        rest = rest.trim_start_matches([' ', '\t', '\n', '\r']);
        let Some(c) = rest.chars().next() else {
            return Ok(tokens);
        };

        if c.is_ascii_digit() {
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(rest.len());
            let number = constant(&rest[..end]).ok_or_else(|| {
                ExpansionError::expansion(format!("Illegal number: {}", &rest[..end]))
            })?;
            tokens.push(Token::Number(number));
            rest = &rest[end..];
        } else if c.is_ascii_alphabetic() || c == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            tokens.push(Token::Name(rest[..end].to_string()));
            rest = &rest[end..];
        } else if let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            tokens.push(Token::Op(op));
            rest = &rest[op.len()..];
        } else {
            return Err(ExpansionError::expansion(format!(
                "arithmetic expression: expecting primary: \"{source}\""
            )));
        }
    }
}

impl Evaluator<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn error(&self, what: &str) -> ExpansionError {
        ExpansionError::expansion(format!(
            "arithmetic expression: {what}: \"{}\"",
            self.source
        ))
    }

    /// The next token when it is the operator `op`.
    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Token::Op(o)) if *o == op) {
            self.pos += 1;
            return true;
        }
        false
    }

    /// An assignment (right to left) or a conditional expression.
    fn assignment(&mut self) -> Result<i64, ExpansionError> {
        if let (Some(Token::Name(name)), Some(Token::Op(op))) =
            (self.tokens.get(self.pos), self.tokens.get(self.pos + 1))
            && let Some(binary) = match *op {
                "=" => Some(""),
                "*=" | "/=" | "%=" | "+=" | "-=" | "<<=" | ">>=" | "&=" | "^=" | "|=" => {
                    Some(&op[..op.len() - 1])
                }
                _ => None,
            }
        {
            let name = name.clone();
            self.pos += 2;
            let rhs = self.assignment()?;
            if !self.live {
                return Ok(rhs);
            }

            let value = if binary.is_empty() {
                rhs
            } else {
                let current = variable(&name, self.host)?;
                self.apply(binary, current, rhs)?
            };
            self.host.assign(&name, value.to_string())?;
            return Ok(value);
        }

        self.conditional()
    }

    /// `condition ? then : else`, right to left; only the branch chosen is
    /// live.
    fn conditional(&mut self) -> Result<i64, ExpansionError> {
        let condition = self.binary(0)?;
        if !self.eat("?") {
            return Ok(condition);
        }

        let live = self.live;
        self.live = live && condition != 0;
        let then = self.assignment()?;
        if !self.eat(":") {
            return Err(self.error("expecting \":\""));
        }
        self.live = live && condition == 0;
        let otherwise = self.conditional()?;
        self.live = live;

        Ok(if condition != 0 { then } else { otherwise })
    }

    /// The binary operators of `LEVELS[level..]`, left to right.
    fn binary(&mut self, level: usize) -> Result<i64, ExpansionError> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };

        let mut lhs = self.binary(level + 1)?;
        while let Some(Token::Op(op)) = self.peek()
            && operators.contains(op)
        {
            let op = *op;
            self.pos += 1;

            // The right operand of `&&` and `||` is skipped when the left one
            // decides.
            let live = self.live;
            self.live = live
                && match op {
                    "&&" => lhs != 0,
                    "||" => lhs == 0,
                    _ => true,
                };
            let rhs = self.binary(level + 1);
            self.live = live;

            lhs = self.apply(op, lhs, rhs?)?;
        }

        Ok(lhs)
    }

    /// `+ - ! ~`, which repeat (`- -1`, `--1`), then a primary.
    fn unary(&mut self) -> Result<i64, ExpansionError> {
        for op in ["+", "-", "!", "~"] {
            if self.eat(op) {
                let value = self.unary()?;
                return Ok(match op {
                    "-" => value.wrapping_neg(),
                    "!" => (value == 0) as i64,
                    "~" => !value,
                    _ => value,
                });
            }
        }

        self.primary()
    }

    fn primary(&mut self) -> Result<i64, ExpansionError> {
        match self.tokens.get(self.pos).cloned() {
            Some(Token::Number(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(Token::Name(name)) => {
                self.pos += 1;
                if self.live {
                    variable(&name, self.host)
                } else {
                    Ok(0)
                }
            }
            Some(Token::Op("(")) => {
                self.pos += 1;
                let value = self.assignment()?;
                if !self.eat(")") {
                    return Err(self.error("expecting \")\""));
                }
                Ok(value)
            }
            _ => Err(self.error("expecting primary")),
        }
    }

    /// `lhs op rhs`. A division by zero is an error only when it is live.
    fn apply(&self, op: &str, lhs: i64, rhs: i64) -> Result<i64, ExpansionError> {
        Ok(match op {
            "*" => lhs.wrapping_mul(rhs),
            "/" | "%" if rhs == 0 => {
                if !self.live {
                    return Ok(0);
                }
                return Err(self.error("division by zero"));
            }
            "/" => lhs.wrapping_div(rhs),
            "%" => lhs.wrapping_rem(rhs),
            "+" => lhs.wrapping_add(rhs),
            "-" => lhs.wrapping_sub(rhs),
            // The count modulo 64, like the instructions of the processor.
            "<<" => lhs.wrapping_shl(rhs as u32),
            ">>" => lhs.wrapping_shr(rhs as u32),
            "<" => (lhs < rhs) as i64,
            "<=" => (lhs <= rhs) as i64,
            ">" => (lhs > rhs) as i64,
            ">=" => (lhs >= rhs) as i64,
            "==" => (lhs == rhs) as i64,
            "!=" => (lhs != rhs) as i64,
            "&" => lhs & rhs,
            "^" => lhs ^ rhs,
            "|" => lhs | rhs,
            "&&" => (lhs != 0 && rhs != 0) as i64,
            "||" => (lhs != 0 || rhs != 0) as i64,
            _ => unreachable!("not a binary operator: {op}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        expansion::Substitution,
        shell::{ReadonlyError, Shell, ShellEnv},
    };

    struct FakeHost(Shell);

    impl Host for FakeHost {
        fn shell(&self) -> &Shell {
            &self.0
        }

        fn run(&mut self, _: Substitution) -> Vec<u8> {
            Vec::new()
        }

        fn assign(&mut self, name: &str, value: String) -> Result<(), ReadonlyError> {
            self.0.env.assign(name, value)
        }
    }

    fn host(vars: &[(&str, &str)]) -> FakeHost {
        let mut env = ShellEnv::default();
        for (name, value) in vars {
            env.assign(name, value.to_string()).unwrap();
        }
        FakeHost(Shell::with_env(env, "rush".into(), Vec::new()))
    }

    fn run(expression: &str, host: &mut FakeHost) -> Result<i64, String> {
        evaluate(expression, host).map_err(|e| e.to_string())
    }

    fn eval(expression: &str) -> Result<i64, String> {
        run(expression, &mut host(&[]))
    }

    #[test]
    fn precedence_and_associativity() {
        assert_eq!(eval("1 + 2 * 3"), Ok(7));
        assert_eq!(eval("(1 + 2) * 3"), Ok(9));
        assert_eq!(eval("10 - 3 - 2"), Ok(5));
        assert_eq!(eval("100 / 10 / 5"), Ok(2));
        assert_eq!(eval("1 << 2 + 1"), Ok(8));
        assert_eq!(eval("3 > 2 > 1"), Ok(0));
        assert_eq!(eval("1 | 6 & 3 ^ 1"), Ok(1 | ((6 & 3) ^ 1)));
        assert_eq!(eval("2 ? 3 : 4 ? 5 : 6"), Ok(3));
        assert_eq!(eval("0 ? 3 : 0 ? 5 : 6"), Ok(6));
    }

    #[test]
    fn unary_operators() {
        assert_eq!(eval("-5 + +3"), Ok(-2));
        assert_eq!(eval("!5 + !0"), Ok(1));
        assert_eq!(eval("~5"), Ok(-6));
        assert_eq!(eval("- -1"), Ok(1));
        assert_eq!(eval("--1"), Ok(1));
        assert_eq!(eval("-(2+3)"), Ok(-5));
    }

    #[test]
    fn constants() {
        assert_eq!(eval("010 + 0x1f + 0X10"), Ok(8 + 31 + 16));
        assert_eq!(eval("0"), Ok(0));
        assert!(eval("08").is_err());
        assert!(eval("0x").is_err());
        assert!(eval("1.5").is_err());
        assert!(eval("12ab").is_err());
    }

    #[test]
    fn wrapping() {
        assert_eq!(eval("9223372036854775807 + 1"), Ok(i64::MIN));
        assert_eq!(eval("-9223372036854775807 - 2"), Ok(i64::MAX));
        assert_eq!(eval("(-9223372036854775807 - 1) / -1"), Ok(i64::MIN));
        assert_eq!(eval("(-9223372036854775807 - 1) % -1"), Ok(0));
        assert_eq!(eval("1 << 64"), Ok(1));
        assert_eq!(eval("-8 >> 1"), Ok(-4));
    }

    #[test]
    fn errors() {
        assert!(eval("1 / 0").unwrap_err().contains("division by zero"));
        assert!(eval("1 % 0").is_err());
        assert!(eval("").is_err());
        assert!(eval("1 +").is_err());
        assert!(eval("(1").is_err());
        assert!(eval("1 2").is_err());
        assert!(eval("1 ? 2").is_err());
        assert!(eval("1 = 2").is_err());
        assert!(eval("x++").is_err());
        assert!(eval("1, 2").is_err());
        assert!(eval("a b").is_err());
    }

    #[test]
    fn short_circuit() {
        assert_eq!(eval("1 || 1 / 0"), Ok(1));
        assert_eq!(eval("0 && 1 / 0"), Ok(0));
        assert_eq!(eval("1 ? 2 : 1 / 0"), Ok(2));
        assert_eq!(eval("0 ? 1 / 0 : 3"), Ok(3));
        assert!(eval("0 || 1 / 0").is_err());

        let mut host = host(&[]);
        assert_eq!(run("0 && (x = 5)", &mut host), Ok(0));
        assert_eq!(host.0.env.get("x"), None);
        assert_eq!(run("1 || (x = 5)", &mut host), Ok(1));
        assert_eq!(host.0.env.get("x"), None);
        assert_eq!(run("1 && (x = 5)", &mut host), Ok(1));
        assert_eq!(host.0.env.get("x"), Some("5"));
    }

    #[test]
    fn variables() {
        let mut host = host(&[
            ("a", "7"),
            ("b", " -0x10 "),
            ("c", "010"),
            ("e", ""),
            ("w", "1+2"),
        ]);
        assert_eq!(run("a * 2", &mut host), Ok(14));
        assert_eq!(run("b", &mut host), Ok(-16));
        assert_eq!(run("c", &mut host), Ok(8));
        assert_eq!(run("e + unset", &mut host), Ok(0));
        assert!(run("w", &mut host).is_err());
    }

    #[test]
    fn assignments() {
        let mut host = host(&[("a", "7")]);
        assert_eq!(run("x = y = 3", &mut host), Ok(3));
        assert_eq!(host.0.env.get("x"), Some("3"));
        assert_eq!(host.0.env.get("y"), Some("3"));
        assert_eq!(run("a += 3", &mut host), Ok(10));
        assert_eq!(run("a -= 1", &mut host), Ok(9));
        assert_eq!(run("a *= 2", &mut host), Ok(18));
        assert_eq!(run("a /= 4", &mut host), Ok(4));
        assert_eq!(run("a %= 3", &mut host), Ok(1));
        assert_eq!(run("a <<= 4", &mut host), Ok(16));
        assert_eq!(run("a >>= 2", &mut host), Ok(4));
        assert_eq!(run("a |= 3", &mut host), Ok(7));
        assert_eq!(run("a &= 5", &mut host), Ok(5));
        assert_eq!(run("a ^= 1", &mut host), Ok(4));
        assert_eq!(host.0.env.get("a"), Some("4"));
        assert_eq!(run("1 + (z = 2) * z", &mut host), Ok(5));
    }

    #[test]
    fn readonly_variable() {
        let mut host = host(&[]);
        host.0.env.set_readonly("r", Some("1".to_string())).unwrap();
        assert!(run("r = 2", &mut host).is_err());
    }
}
