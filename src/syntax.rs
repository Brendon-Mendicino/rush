mod errors;

use std::{cell::RefCell, fmt, vec};

use crate::alias::Aliases;
use crate::builtin::{self, Kind};
use crate::source::{SourceId, Span, Spanned};
use crate::tokenizer::{Mode, Token, TokenType, Tokenizer, UnbufferedTokenizer};

pub use errors::{Expected, Failure, FailureKind};
use errors::{Opened, ParseErrors};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    Read,
    Replace,
    /// `>|`: like `Replace`, also when `set -C` is on.
    Clobber,
    Append,
    Rw,
}

/// `name=value` before a command (rule 7b): the name, and the value, a word
/// of its own (`X=$(cmd)`, `X=a'b c'`).
#[derive(Debug, Clone)]
pub struct AssignmentWord<'a> {
    pub key: &'a str,
    pub value: Word<'a>,
    /// `key=value`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FileRedirect<'a> {
    pub redirect_fd: i32,
    pub file_kind: OpenKind,
    /// Expanded when the command runs (rule 2).
    pub filename: Word<'a>,
    /// The whole redirection, `2>file`.
    pub span: Span,
}

/// `n<&word` / `n>&word`: duplicate the fd `word` expands to, or close `n` when
/// it is `-`. Resolved when the command runs, after the expansion.
#[derive(Debug, Clone)]
pub struct DupRedirect<'a> {
    pub fd: i32,
    /// `>&` (the default fd is 1) rather than `<&` (0).
    pub output: bool,
    pub target: Word<'a>,
    /// The whole redirection, `2>&1`.
    pub span: Span,
}

/// `n<<word` / `n<<-word` (§2.7.4): the body is the lines after the one of the
/// operator, up to the delimiter line. The body is kept as it was written (the
/// tabs of `<<-` removed): an unquoted one is expanded when the command runs
/// (`expansion::heredoc`).
#[derive(Debug, Clone)]
pub struct HereDoc<'a> {
    pub fd: i32,
    /// `<<-`: the leading tabs of the body's lines and of the delimiter line
    /// were removed.
    pub strip_tabs: bool,
    /// The delimiter as written, for printing it back.
    pub word: Word<'a>,
    /// The delimiter after quote removal: the line that ends the body.
    pub delimiter: String,
    /// Any part of the delimiter is quoted (`'EOF'`, `\EOF`, `"EOF"`): the body
    /// is not expanded.
    pub quoted: bool,
    /// The lines of the body, each with its newline (the last one may lack it
    /// when the input ended before the delimiter).
    pub body: String,
    /// The operator and the delimiter, `<<EOF` (the body is not in it).
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Redirect<'a> {
    FileRedirect(FileRedirect<'a>),
    Dup(DupRedirect<'a>),
    Here(HereDoc<'a>),
}

/// One piece of a word (§2.2, §2.6). The pieces are glued, without blanks:
/// `a'b c'"$x"$(d)` is one word of four parts.
#[derive(Debug, Clone)]
pub enum WordPart<'a> {
    /// Unquoted text (`TokenType::Literal`, or the digits of a glued
    /// `IoNumber`).
    Literal(Token<'a>),
    /// The text between single quotes (`TokenType::SqText`): none for `''`,
    /// one token per line when it spans lines. The span has the quotes.
    SingleQuoted {
        texts: Vec<Token<'a>>,
        span: Span,
    },
    /// Between double quotes: `DqText`, `Param`, `CmdSub` and `Backquoted`.
    /// The span has the quotes.
    DoubleQuoted {
        parts: Vec<WordPart<'a>>,
        span: Span,
    },
    /// `$name`, `$1`, `$?`, `${name}`, `${x:-word}`...: parsed with the word,
    /// so a `${...}` that isn't one is a syntax error, also where it would
    /// never run.
    Param(ParamExpansion<'a>),
    CmdSub(CmdSub<'a>),
    /// `$((expression))` (§2.6.4).
    Arith(Arithmetic<'a>),
    /// `` `...` ``, the token with its backquotes.
    Backquoted(Token<'a>),
}

/// A parameter (§2.5): what `$name`, `$1`, `${10}`, `$?`... name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parameter<'a> {
    /// A variable.
    Name(&'a str),
    /// `$1`, `${10}`: from 1.
    Positional(usize),
    Special(Special),
}

/// The special parameters (§2.5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    /// `@`: the positional parameters, a field each.
    At,
    /// `*`: the positional parameters, joined.
    Star,
    /// `#`: how many positional parameters.
    Hash,
    /// `?`: the status of the most recent pipeline.
    Question,
    /// `-`: the option flags.
    Hyphen,
    /// `$`: the pid of the shell.
    Dollar,
    /// `!`: the pid of the most recent background command.
    Bang,
    /// `0`: the name of the shell or of the script.
    Zero,
}

/// A parameter expansion (§2.6.2): `$x`, or `${...}` with what is inside.
#[derive(Debug, Clone)]
pub struct ParamExpansion<'a> {
    pub param: Parameter<'a>,
    /// Written `${x}` rather than `$x`, for printing it back.
    pub braced: bool,
    /// What to do with the value; `None` is the value itself.
    pub op: Option<ParamOp<'a>>,
    /// Where it is, from the `$` to the `}`: the place of an expansion error.
    pub span: Span,
}

/// The operations of `${...}` (§2.6.2). `colon` (`${x:-w}` rather than
/// `${x-w}`): a null value counts as unset. The words are expanded only when
/// they are used.
#[derive(Debug, Clone)]
pub enum ParamOp<'a> {
    /// `${#x}`: the length of the value.
    Length,
    /// `${x-word}`: `word` when `x` is unset.
    Default { colon: bool, word: Word<'a> },
    /// `${x=word}`: the same, and `x` is assigned `word`.
    Assign { colon: bool, word: Word<'a> },
    /// `${x?word}`: an error, with `word` as its message, when `x` is unset.
    Error { colon: bool, word: Word<'a> },
    /// `${x+word}`: `word` when `x` is set, nothing otherwise.
    Alternative { colon: bool, word: Word<'a> },
    /// `${x%pattern}`, `${x%%pattern}`: the value without the smallest, or the
    /// largest, suffix the pattern matches.
    RemoveSuffix { largest: bool, pattern: Word<'a> },
    /// `${x#pattern}`, `${x##pattern}`: the same with a prefix.
    RemovePrefix { largest: bool, pattern: Word<'a> },
}

/// A word: its parts. At least one, except the word of a `${x:-}` (its
/// span is then the empty place before the `}`).
#[derive(Debug, Clone)]
pub struct Word<'a> {
    pub parts: Vec<WordPart<'a>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SimpleAssignment<'a> {
    pub redirections: Vec<Redirect<'a>>,
    pub envs: Vec<AssignmentWord<'a>>,
    /// From the first assignment or redirection to the last.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct UnsubCommand<'a> {
    pub program: Word<'a>,
    pub arguments: Vec<Word<'a>>,
    pub redirections: Vec<Redirect<'a>>,
    pub envs: Vec<AssignmentWord<'a>>,
    /// From the first prefix (or the name) to the last word or redirection.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Command<'a> {
    SimpleAssignment(SimpleAssignment<'a>),
    UnsubCommand(UnsubCommand<'a>),
    /// `compound_command redirect_list`: the redirections apply to the whole
    /// compound command.
    Compound {
        command: CompoundCommand<'a>,
        redirections: Vec<Redirect<'a>>,
        /// The command and its redirections.
        span: Span,
    },
    /// `fname ( ) compound_command [redirect_list]` (§2.9.5).
    Function(FunctionDefinition<'a>),
}

/// The compound commands (§2.9.4).
#[derive(Debug, Clone)]
pub enum CompoundCommand<'a> {
    BraceGroup(BraceGroup<'a>),
    Subshell(Subshell<'a>),
    For(ForClause<'a>),
    Case(CaseClause<'a>),
    If(IfClause<'a>),
    While(WhileClause<'a>),
    Until(UntilClause<'a>),
}

#[derive(Debug, Clone)]
pub enum OpList<'a> {
    AndList(AndList<'a>),
    OrList(OrList<'a>),
    Pipeline(Pipeline<'a>),
}

#[derive(Debug, Clone)]
pub enum List<'a> {
    SequentialList(SequentialList<'a>),
    AsyncList(AsyncList<'a>),
}

#[derive(Debug, Clone)]
pub struct AndList<'a> {
    pub left: Box<OpList<'a>>,
    pub right: Box<OpList<'a>>,
    /// From the start of `left` to the end of `right`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct OrList<'a> {
    pub left: Box<OpList<'a>>,
    pub right: Box<OpList<'a>>,
    /// From the start of `left` to the end of `right`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Pipeline<'a> {
    pub cmds: Vec<Command<'a>>,
    pub negated: bool,
    /// From the `!` or the first command to the last command.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SequentialList<'a> {
    pub left: Option<Box<List<'a>>>,
    pub right: Box<OpList<'a>>,
    /// From the start of `left` (or `right`) to the end of `right`: not the
    /// `;` or the newline after it.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct AsyncList<'a> {
    pub left: Option<Box<List<'a>>>,
    pub right: Box<OpList<'a>>,
    /// From the start of `left` (or `right`) to the `&` after `right`.
    pub span: Span,
}

/// `{ list; }` (§2.9.4.1): the list runs in the current shell environment.
#[derive(Debug, Clone)]
pub struct BraceGroup<'a> {
    pub list: Box<List<'a>>,
    /// From the `{` to the `}`.
    pub span: Span,
}

/// `name() compound_command [redirections]` (§2.9.5). The redirections belong
/// to the function: they are performed on each call.
#[derive(Debug, Clone)]
pub struct FunctionDefinition<'a> {
    /// A valid name, not a reserved word, not a special built-in.
    pub name: &'a str,
    /// Where the name is.
    pub name_span: Span,
    pub body: CompoundCommand<'a>,
    pub redirections: Vec<Redirect<'a>>,
    /// From the name to the end of the body and its redirections.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Subshell<'a> {
    pub seq_list: Box<List<'a>>,
    /// From the `(` to the `)`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IfClause<'a> {
    pub condition: List<'a>,
    pub body: List<'a>,
    pub else_part: Option<Box<ElsePart<'a>>>,
    /// From the `if` to the `fi`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ElifClause<'a> {
    pub condition: List<'a>,
    pub body: List<'a>,
    pub else_part: Option<Box<ElsePart<'a>>>,
    /// From the `elif` to the end of its body or of its own else part (the
    /// `fi` is the `if`'s).
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ElseClause<'a> {
    pub body: List<'a>,
    /// From the `else` to the end of its body.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ElsePart<'a> {
    Elif(ElifClause<'a>),
    Else(ElseClause<'a>),
}

/// `for name [in word...]; do body; done` (§2.9.4.2).
#[derive(Debug, Clone)]
pub struct ForClause<'a> {
    /// The loop variable: a valid name (rule 5).
    pub name: &'a str,
    /// Where the name is.
    pub name_span: Span,
    /// The words after `in`. `None` without `in`: the loop goes over the
    /// positional parameters (`"$@"`). Empty with `in` and no word
    /// (`for x in; do`): the body never runs.
    pub wordlist: Option<Vec<Word<'a>>>,
    pub body: List<'a>,
    /// From the `for` to the `done`.
    pub span: Span,
}

/// `case word in pattern|pattern) list;; ... esac` (§2.9.4.3).
#[derive(Debug, Clone)]
pub struct CaseClause<'a> {
    pub word: Word<'a>,
    pub items: Vec<CaseItem<'a>>,
    /// From the `case` to the `esac`.
    pub span: Span,
}

/// `(pattern|pattern) list ;;`: the `(` and the `;;` of the last item are
/// optional, and not kept.
#[derive(Debug, Clone)]
pub struct CaseItem<'a> {
    /// At least one.
    pub patterns: Vec<Word<'a>>,
    /// `None` for an empty body: `a) ;;`.
    pub body: Option<List<'a>>,
    /// From the `(` or the first pattern to the `;;` (without one, to the
    /// end of the body, or the `)` of an empty body).
    pub span: Span,
}

/// `while condition; do body; done` (§2.9.4.4).
#[derive(Debug, Clone)]
pub struct WhileClause<'a> {
    pub condition: List<'a>,
    pub body: List<'a>,
    /// From the `while` to the `done`.
    pub span: Span,
}

/// `until condition; do body; done` (§2.9.4.5).
#[derive(Debug, Clone)]
pub struct UntilClause<'a> {
    pub condition: List<'a>,
    pub body: List<'a>,
    /// From the `until` to the `done`.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct CompleteCommands<'a> {
    pub commands: Vec<List<'a>>,
    /// From the first command to the last; none is the place where the input
    /// ends.
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ThisProgram<'a> {
    pub child: CompleteCommands<'a>,
    /// Its commands' (the empty lines around them are not in it).
    pub span: Span,
}

// ------------------------------------
// Command
// ------------------------------------

#[derive(Debug, Clone)]
pub enum CmdSuf<'a> {
    Word(Word<'a>),
    Redirect(Redirect<'a>),
}

#[derive(Debug, Clone)]
pub enum CmdPre<'a> {
    AssignmentWord(AssignmentWord<'a>),
    Redirect(Redirect<'a>),
}

// ------------------------------------
// Substitutions
// ------------------------------------

#[derive(Debug, Clone)]
pub struct CmdSub<'a> {
    pub seq_list: Box<List<'a>>,
    /// From the `$(` to the `)`.
    pub span: Span,
}

/// An arithmetic expansion `$((expression))` (§2.6.4).
#[derive(Debug, Clone)]
pub struct Arithmetic<'a> {
    /// The `Arith` token, `$((` and `))` included.
    pub token: Token<'a>,
    /// The expression between them, as the parts of a here-document body: the
    /// parameter expansions, command substitutions and nested arithmetic that
    /// are expanded before the text is evaluated (the quotes aren't special:
    /// `"` is text, so it is an error in the expression, like in dash).
    pub parts: Vec<WordPart<'a>>,
}

// ---------------------------
// SyntaxTree
// ---------------------------

/// The parser: each rule of the grammar is a method (`program`, `word`...),
/// given the tokenizer to read from. It backtracks by cloning the tokenizer;
/// what its attempts find out about the input is kept here, in the parser,
/// so a tree is made for one parse: [`parse`](Self::parse) takes it.
#[derive(Debug, Default)]
pub struct SyntaxTree {
    /// What went wrong, for the error of `parse`: written by the few helpers
    /// below that read the tokenizer or note a failure, each borrow for one
    /// statement, never across a rule.
    errors: RefCell<ParseErrors>,
    /// The alias substitution this parse looks for (`alias::substitute`).
    aliases: Option<Aliases>,
}

/// Why a program could not be parsed, and where: the furthest place an
/// attempt failed (`Failure`), what the diagnostic marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The input ended where more is needed (an open quote, `(`, `$(`, `${` or
    /// backquote, a compound command without its closing reserved word, a
    /// trailing `&&`/`||`/`|`, `case` without `esac`): with more input it could
    /// be right. The REPL reads another line; at the real end it is an error.
    Incomplete(Option<Box<Failure>>),
    /// A `${...}` that is not a parameter expansion (`${}`, `${a b}`,
    /// `${#a:-b}`): its `${`.
    BadSubstitution(Option<Span>),
    /// Anything else the grammar can't match.
    Unexpected(Option<Box<Failure>>),
}

/// The reserved words (§2.4), named like the grammar's terminals (§2.10.2).
/// Recognized only unquoted, as a whole word, where a command starts or where
/// the grammar expects one of them (`then`, `fi`...).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedWord {
    /// `!`
    Bang,
    /// `{`
    Lbrace,
    /// `}`
    Rbrace,
    Case,
    Do,
    Done,
    Elif,
    Else,
    Esac,
    Fi,
    For,
    If,
    In,
    Then,
    Until,
    While,
}

/// The delimiter of a here-document: the word after quote removal, and whether
/// any part of it was quoted (then the body is not expanded). Like dash, a
/// `$x` or a command substitution in it is not expanded: it is the text.
fn here_delimiter(word: &Word) -> (String, bool) {
    let mut delimiter = String::new();
    let mut quoted = false;

    for part in &word.parts {
        match part {
            WordPart::Literal(token) => {
                quoted |= token.value.contains('\\');
                delimiter.push_str(&token.text());
            }
            WordPart::SingleQuoted { texts, .. } => {
                quoted = true;
                texts.iter().for_each(|text| delimiter.push_str(text.value));
            }
            WordPart::DoubleQuoted { parts, .. } => {
                quoted = true;
                for part in parts {
                    match part {
                        WordPart::Literal(token) => delimiter.push_str(&token.text()),
                        part => delimiter.push_str(&part.to_string()),
                    }
                }
            }
            part => delimiter.push_str(&part.to_string()),
        }
    }

    (delimiter, quoted)
}

/// A shell variable name: a letter or `_`, then letters, digits and `_`. Letters
/// and digits are Unicode ones, not only ASCII as in POSIX (XBD §3.235): names
/// and values are UTF-8 (`città=Roma`).
pub fn is_valid_name(name: &str) -> bool {
    // TODO: add error from this function
    let mut chars = name.chars();

    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

impl ReservedWord {
    /// Every reserved word and how it is spelled.
    const SPELLINGS: [(Self, &'static str); 16] = [
        (Self::Bang, "!"),
        (Self::Lbrace, "{"),
        (Self::Rbrace, "}"),
        (Self::Case, "case"),
        (Self::Do, "do"),
        (Self::Done, "done"),
        (Self::Elif, "elif"),
        (Self::Else, "else"),
        (Self::Esac, "esac"),
        (Self::Fi, "fi"),
        (Self::For, "for"),
        (Self::If, "if"),
        (Self::In, "in"),
        (Self::Then, "then"),
        (Self::Until, "until"),
        (Self::While, "while"),
    ];

    /// The reserved word spelled `text`, if any.
    fn parse(text: &str) -> Option<Self> {
        Self::SPELLINGS
            .iter()
            .find(|(_, spelling)| *spelling == text)
            .map(|&(word, _)| word)
    }

    /// How it is spelled.
    pub fn text(self) -> &'static str {
        Self::SPELLINGS
            .iter()
            .find(|&&(word, _)| word == self)
            .map_or("", |&(_, spelling)| spelling)
    }
}

impl<'a> Parameter<'a> {
    /// The parameter named `text`, the name already lexed (`x`, `10`, `?`):
    /// `None` when it is none, or for digits too big to be a position.
    pub fn from_name(text: &'a str) -> Option<Self> {
        if let Some(special) = Special::from_name(text) {
            return Some(Self::Special(special));
        }
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            return match text.parse().ok()? {
                0 => Some(Self::Special(Special::Zero)),
                n => Some(Self::Positional(n)),
            };
        }
        is_valid_name(text).then_some(Self::Name(text))
    }
}

impl Special {
    const ALL: [Self; 8] = [
        Self::At,
        Self::Star,
        Self::Hash,
        Self::Question,
        Self::Hyphen,
        Self::Dollar,
        Self::Bang,
        Self::Zero,
    ];

    /// How it is written after `$`.
    pub fn name(self) -> &'static str {
        match self {
            Self::At => "@",
            Self::Star => "*",
            Self::Hash => "#",
            Self::Question => "?",
            Self::Hyphen => "-",
            Self::Dollar => "$",
            Self::Bang => "!",
            Self::Zero => "0",
        }
    }

    fn from_name(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|special| special.name() == text)
    }
}

impl<'a> ParamOp<'a> {
    /// The operation of the operator `op` (`:-`, `%%`...), with its word.
    fn new(op: &str, word: Word<'a>) -> Option<Self> {
        let (colon, op) = match op.strip_prefix(':') {
            Some(op) => (true, op),
            None => (false, op),
        };

        Some(match (op, colon) {
            ("-", _) => Self::Default { colon, word },
            ("=", _) => Self::Assign { colon, word },
            ("?", _) => Self::Error { colon, word },
            ("+", _) => Self::Alternative { colon, word },
            ("%", false) => Self::RemoveSuffix {
                largest: false,
                pattern: word,
            },
            ("%%", false) => Self::RemoveSuffix {
                largest: true,
                pattern: word,
            },
            ("#", false) => Self::RemovePrefix {
                largest: false,
                pattern: word,
            },
            ("##", false) => Self::RemovePrefix {
                largest: true,
                pattern: word,
            },
            _ => return None,
        })
    }

    /// The operator as written, and its word; `None` for the length.
    fn operator(&self) -> Option<(&'static str, &Word<'a>)> {
        let pick = |flag: bool, with: &'static str, without: &'static str| {
            if flag { with } else { without }
        };

        Some(match self {
            Self::Length => return None,
            Self::Default { colon, word } => (pick(*colon, ":-", "-"), word),
            Self::Assign { colon, word } => (pick(*colon, ":=", "="), word),
            Self::Error { colon, word } => (pick(*colon, ":?", "?"), word),
            Self::Alternative { colon, word } => (pick(*colon, ":+", "+"), word),
            Self::RemoveSuffix { largest, pattern } => (pick(*largest, "%%", "%"), pattern),
            Self::RemovePrefix { largest, pattern } => (pick(*largest, "##", "#"), pattern),
        })
    }
}

/// `text` is a reserved word (§2.4), for `type` and `command -v`.
pub fn is_reserved_word(text: &str) -> bool {
    ReservedWord::parse(text).is_some()
}

/// The reserved word `word` is, if any: one unquoted literal with exactly its
/// text. `'if'`, `\if` and `if'x'` are ordinary words.
fn reserved(word: &Word<'_>) -> Option<ReservedWord> {
    unquoted_literal(word).and_then(ReservedWord::parse)
}

/// The text of `word` when it is one unquoted literal: what a reserved word or
/// the name of a `for` must be.
fn unquoted_literal<'a>(word: &Word<'a>) -> Option<&'a str> {
    unquoted_literal_token(word).map(|token| token.value)
}

/// The token of a word of one unquoted `Literal`.
fn unquoted_literal_token<'w, 'a>(word: &'w Word<'a>) -> Option<&'w Token<'a>> {
    let [WordPart::Literal(token)] = word.parts.as_slice() else {
        return None;
    };

    (token.t_type == TokenType::Literal).then_some(token)
}

// ------------------------------------
// Command text
// ------------------------------------
//
// The AST printed back as shell code, like bash does for `jobs`: the words keep
// their raw text (quotes, `$`, backslashes), the blanks are normalized.

/// Write `items` separated by `sep`.
fn join<T: fmt::Display>(f: &mut fmt::Formatter<'_>, items: &[T], sep: &str) -> fmt::Result {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(sep)?;
        }
        write!(f, "{item}")?;
    }
    Ok(())
}

impl fmt::Display for AssignmentWord<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.key, self.value)
    }
}

/// The raw text: quotes, `$`, backslashes and backquotes as they were written.
impl fmt::Display for WordPart<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WordPart::Param(param) => write!(f, "{param}"),
            WordPart::Literal(token) | WordPart::Backquoted(token) => f.write_str(token.value),
            WordPart::SingleQuoted { texts, .. } => {
                f.write_str("'")?;
                for text in texts {
                    f.write_str(text.value)?;
                }
                f.write_str("'")
            }
            WordPart::DoubleQuoted { parts, .. } => {
                f.write_str("\"")?;
                for part in parts {
                    write!(f, "{part}")?;
                }
                f.write_str("\"")
            }
            WordPart::CmdSub(cmd) => write!(f, "{cmd}"),
            WordPart::Arith(arith) => f.write_str(arith.token.value),
        }
    }
}

impl fmt::Display for Parameter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Parameter::Name(name) => f.write_str(name),
            Parameter::Positional(n) => write!(f, "{n}"),
            Parameter::Special(special) => f.write_str(special.name()),
        }
    }
}

impl fmt::Display for ParamExpansion<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let param = &self.param;
        match &self.op {
            _ if !self.braced => write!(f, "${param}"),
            None => write!(f, "${{{param}}}"),
            Some(ParamOp::Length) => write!(f, "${{#{param}}}"),
            Some(op) => {
                let (operator, word) = op.operator().expect("not the length");
                write!(f, "${{{param}{operator}{word}}}")
            }
        }
    }
}

impl fmt::Display for Word<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for part in &self.parts {
            write!(f, "{part}")?;
        }
        Ok(())
    }
}

impl Redirect<'_> {
    /// The word of the redirection (the file, the fd, the delimiter): what an
    /// error of it is about.
    pub fn word(&self) -> &Word<'_> {
        match self {
            Self::FileRedirect(file) => &file.filename,
            Self::Dup(dup) => &dup.target,
            Self::Here(here) => &here.word,
        }
    }
}

impl Spanned for WordPart<'_> {
    fn span(&self) -> Span {
        match self {
            Self::Literal(token) | Self::Backquoted(token) => token.span(),
            Self::SingleQuoted { span, .. } | Self::DoubleQuoted { span, .. } => *span,
            Self::Param(expansion) => expansion.span,
            Self::CmdSub(cmdsub) => cmdsub.span,
            Self::Arith(arith) => arith.span(),
        }
    }
}

impl Spanned for ParamExpansion<'_> {
    fn span(&self) -> Span {
        self.span
    }
}

impl Spanned for CmdSub<'_> {
    fn span(&self) -> Span {
        self.span
    }
}

impl Spanned for Arithmetic<'_> {
    fn span(&self) -> Span {
        self.token.span()
    }
}

impl Spanned for Word<'_> {
    fn span(&self) -> Span {
        self.span
    }
}

impl Spanned for AssignmentWord<'_> {
    fn span(&self) -> Span {
        self.span
    }
}

impl Spanned for Redirect<'_> {
    fn span(&self) -> Span {
        match self {
            Self::FileRedirect(file) => file.span,
            Self::Dup(dup) => dup.span,
            Self::Here(here) => here.span,
        }
    }
}

/// The spans of the nodes that keep one.
macro_rules! stored_span {
    ($($node:ident),* $(,)?) => {
        $(
            impl Spanned for $node<'_> {
                fn span(&self) -> Span {
                    self.span
                }
            }
        )*
    };
}

stored_span!(
    SimpleAssignment,
    UnsubCommand,
    BraceGroup,
    Subshell,
    ForClause,
    CaseClause,
    CaseItem,
    IfClause,
    ElifClause,
    ElseClause,
    WhileClause,
    UntilClause,
    FunctionDefinition,
    Pipeline,
    AndList,
    OrList,
    SequentialList,
    AsyncList,
    CompleteCommands,
    ThisProgram,
);

impl Spanned for Command<'_> {
    fn span(&self) -> Span {
        match self {
            Self::SimpleAssignment(assignment) => assignment.span,
            Self::UnsubCommand(command) => command.span,
            Self::Compound { span, .. } => *span,
            Self::Function(definition) => definition.span,
        }
    }
}

impl Spanned for CompoundCommand<'_> {
    fn span(&self) -> Span {
        match self {
            Self::BraceGroup(group) => group.span,
            Self::Subshell(subshell) => subshell.span,
            Self::For(clause) => clause.span,
            Self::Case(clause) => clause.span,
            Self::If(clause) => clause.span,
            Self::While(clause) => clause.span,
            Self::Until(clause) => clause.span,
        }
    }
}

impl Spanned for ElsePart<'_> {
    fn span(&self) -> Span {
        match self {
            Self::Elif(clause) => clause.span,
            Self::Else(clause) => clause.span,
        }
    }
}

impl Spanned for CmdPre<'_> {
    fn span(&self) -> Span {
        match self {
            Self::AssignmentWord(assignment) => assignment.span,
            Self::Redirect(redirect) => redirect.span(),
        }
    }
}

impl Spanned for CmdSuf<'_> {
    fn span(&self) -> Span {
        match self {
            Self::Word(word) => word.span,
            Self::Redirect(redirect) => redirect.span(),
        }
    }
}

impl Spanned for OpList<'_> {
    fn span(&self) -> Span {
        match self {
            Self::AndList(list) => list.span,
            Self::OrList(list) => list.span,
            Self::Pipeline(pipeline) => pipeline.span,
        }
    }
}

impl Spanned for List<'_> {
    fn span(&self) -> Span {
        match self {
            Self::SequentialList(list) => list.span,
            Self::AsyncList(list) => list.span,
        }
    }
}

impl fmt::Display for CmdSub<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "$({})", self.seq_list)
    }
}

thread_local! {
    /// The here-documents printed while `collect_here_bodies` is on, in order.
    static HERE_BODIES: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Run `print` and give what it printed, and the bodies of the here-documents in
/// it, each with its delimiter line, in the order of their operators. A
/// `Display` is one line, where a body can't go: the text is meant to be
/// followed by a newline and these (see [`with_here_bodies`]).
fn collect_here_bodies(print: impl FnOnce() -> String) -> (String, String) {
    HERE_BODIES.with(|bodies| *bodies.borrow_mut() = Some(Vec::new()));
    let text = print();
    let bodies = HERE_BODIES.with(|bodies| bodies.borrow_mut().take().unwrap_or_default());
    (text, bodies.concat())
}

/// What `print` prints of some nodes, with the bodies of their
/// here-documents: the line `print` gives, then, when there are any, a
/// newline and the body of each with its delimiter, in the order of their
/// operators (§2.7.4). It parses again as the same commands. `type` shows a
/// function's body this way.
pub fn with_here_bodies(print: impl FnOnce() -> String) -> String {
    let (mut text, bodies) = collect_here_bodies(print);
    if !bodies.is_empty() {
        text.push('\n');
        text.push_str(&bodies);
    }
    text
}

/// The fd is left out when it is the operator's default. A here-document is
/// printed as its operator and delimiter only, like a job's text shows it.
impl fmt::Display for Redirect<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (fd, default, op, target) = match self {
            Redirect::Here(here) => {
                HERE_BODIES.with(|bodies| {
                    if let Some(bodies) = bodies.borrow_mut().as_mut() {
                        let mut text = here.body.clone();
                        if !text.is_empty() && !text.ends_with('\n') {
                            text.push('\n');
                        }
                        text.push_str(&here.delimiter);
                        text.push('\n');
                        bodies.push(text);
                    }
                });
                let op = if here.strip_tabs { "<<-" } else { "<<" };
                (here.fd, 0, op, here.word.to_string())
            }
            Redirect::FileRedirect(file) => {
                let (op, default) = match file.file_kind {
                    OpenKind::Read => ("<", 0),
                    OpenKind::Replace => (">", 1),
                    OpenKind::Clobber => (">|", 1),
                    OpenKind::Append => (">>", 1),
                    OpenKind::Rw => ("<>", 0),
                };
                (file.redirect_fd, default, op, file.filename.to_string())
            }
            Redirect::Dup(dup) if dup.output => (dup.fd, 1, ">&", dup.target.to_string()),
            Redirect::Dup(dup) => (dup.fd, 0, "<&", dup.target.to_string()),
        };

        if fd != default {
            write!(f, "{fd}")?;
        }
        write!(f, "{op}{target}")
    }
}

/// Either part can be empty (`>f` alone is an assignment of nothing).
impl fmt::Display for SimpleAssignment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let envs = self.envs.iter().map(ToString::to_string);
        let redirections = self.redirections.iter().map(ToString::to_string);

        join(f, &envs.chain(redirections).collect::<Vec<_>>(), " ")
    }
}

impl fmt::Display for UnsubCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for env in &self.envs {
            write!(f, "{env} ")?;
        }
        write!(f, "{}", self.program)?;
        for argument in &self.arguments {
            write!(f, " {argument}")?;
        }
        for redirect in &self.redirections {
            write!(f, " {redirect}")?;
        }
        Ok(())
    }
}

/// `{ list; }`, always with the `;` (or the `&`) before the `}`.
impl fmt::Display for BraceGroup<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{ ")?;
        write_terminated(f, &self.list)?;
        f.write_str("}")
    }
}

impl FunctionDefinition<'_> {
    /// The body and its redirections, one line (what a job running the body
    /// shows). A here-document in them is only its operator, its body goes to
    /// the active `collect_here_bodies`.
    pub fn to_string_unterminated(&self) -> String {
        let mut text = self.body.to_string();
        for redirect in &self.redirections {
            text.push_str(&format!(" {redirect}"));
        }
        text
    }

    /// The body and its redirections printed back, with the here-documents of
    /// the body after its one line (`with_here_bodies`): what `type` shows.
    pub fn body_text(&self) -> String {
        with_here_bodies(|| self.to_string_unterminated())
    }
}

impl fmt::Display for FunctionDefinition<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only the line, as for any command: the bodies are not part of it.
        write!(f, "{}() {}", self.name, self.to_string_unterminated())
    }
}

impl fmt::Display for Subshell<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({})", self.seq_list)
    }
}

/// Write a compound list followed by its separator: `; `, or only a blank after
/// an asynchronous list, which already ends with its `&`.
fn write_terminated(f: &mut fmt::Formatter<'_>, list: &List<'_>) -> fmt::Result {
    match list {
        List::AsyncList(_) => write!(f, "{list} "),
        List::SequentialList(_) => write!(f, "{list}; "),
    }
}

impl fmt::Display for IfClause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("if ")?;
        write_terminated(f, &self.condition)?;
        f.write_str("then ")?;
        write_terminated(f, &self.body)?;
        if let Some(else_part) = &self.else_part {
            write!(f, "{else_part}")?;
        }
        f.write_str("fi")
    }
}

/// Followed by a blank, ready for the next `elif`, `else` or `fi`.
impl fmt::Display for ElsePart<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElsePart::Elif(elif) => {
                f.write_str("elif ")?;
                write_terminated(f, &elif.condition)?;
                f.write_str("then ")?;
                write_terminated(f, &elif.body)?;
                if let Some(else_part) = &elif.else_part {
                    write!(f, "{else_part}")?;
                }
                Ok(())
            }
            ElsePart::Else(els) => {
                f.write_str("else ")?;
                write_terminated(f, &els.body)
            }
        }
    }
}

/// `for x do` prints as `for x; do`.
impl fmt::Display for ForClause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "for {}", self.name)?;
        if let Some(words) = &self.wordlist {
            f.write_str(" in")?;
            for word in words {
                write!(f, " {word}")?;
            }
        }
        f.write_str("; do ")?;
        write_terminated(f, &self.body)?;
        f.write_str("done")
    }
}

impl fmt::Display for CaseClause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "case {} in ", self.word)?;
        for item in &self.items {
            write!(f, "{item} ")?;
        }
        f.write_str("esac")
    }
}

/// Always with its `;;`. The `(` only when the first pattern is `esac`, which
/// would end the case without it (rule 4).
impl fmt::Display for CaseItem<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.patterns.first().and_then(reserved) == Some(ReservedWord::Esac) {
            f.write_str("(")?;
        }
        join(f, &self.patterns, "|")?;
        f.write_str(") ")?;
        if let Some(body) = &self.body {
            write!(f, "{body}")?;
        }
        f.write_str(";;")
    }
}

impl fmt::Display for WhileClause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("while ")?;
        write_terminated(f, &self.condition)?;
        f.write_str("do ")?;
        write_terminated(f, &self.body)?;
        f.write_str("done")
    }
}

impl fmt::Display for UntilClause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("until ")?;
        write_terminated(f, &self.condition)?;
        f.write_str("do ")?;
        write_terminated(f, &self.body)?;
        f.write_str("done")
    }
}

impl fmt::Display for CompoundCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompoundCommand::BraceGroup(group) => write!(f, "{group}"),
            CompoundCommand::Subshell(subshell) => write!(f, "{subshell}"),
            CompoundCommand::For(clause) => write!(f, "{clause}"),
            CompoundCommand::Case(clause) => write!(f, "{clause}"),
            CompoundCommand::While(clause) => write!(f, "{clause}"),
            CompoundCommand::Until(clause) => write!(f, "{clause}"),
            CompoundCommand::If(clause) => write!(f, "{clause}"),
        }
    }
}

impl fmt::Display for Command<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::SimpleAssignment(assignment) => write!(f, "{assignment}"),
            Command::UnsubCommand(command) => write!(f, "{command}"),
            Command::Compound {
                command,
                redirections,
                ..
            } => {
                write!(f, "{command}")?;
                for redirect in redirections {
                    write!(f, " {redirect}")?;
                }
                Ok(())
            }
            Command::Function(definition) => write!(f, "{definition}"),
        }
    }
}

impl fmt::Display for Pipeline<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.negated {
            f.write_str("! ")?;
        }
        join(f, &self.cmds, " | ")
    }
}

impl fmt::Display for OpList<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpList::AndList(and) => write!(f, "{} && {}", and.left, and.right),
            OpList::OrList(or) => write!(f, "{} || {}", or.left, or.right),
            OpList::Pipeline(pipeline) => write!(f, "{pipeline}"),
        }
    }
}

/// Each element is followed by its separator: `;` between two elements, `&`
/// after an asynchronous one (`a & b; c &`).
impl fmt::Display for List<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (left, right, is_async) = match self {
            List::SequentialList(seq) => (&seq.left, &seq.right, false),
            List::AsyncList(asy) => (&asy.left, &asy.right, true),
        };

        if let Some(left) = left {
            match **left {
                // It already ends with its `&`.
                List::AsyncList(_) => write!(f, "{left} ")?,
                List::SequentialList(_) => write!(f, "{left}; ")?,
            }
        }
        write!(f, "{right}")?;

        if is_async {
            f.write_str(" &")?;
        }
        Ok(())
    }
}

// ------------------------------------
// SimpleCommand
// ------------------------------------

/// The message the shell prints, after `rush: `.
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete(_) => f.write_str("syntax error: unexpected end of file"),
            Self::BadSubstitution(_) => f.write_str("syntax error: bad substitution"),
            Self::Unexpected(_) => f.write_str("syntax error"),
        }
    }
}

impl<'a> SequentialList<'a> {
    /// `right` after `left`, when there is one.
    fn new(left: Option<List<'a>>, right: OpList<'a>) -> Self {
        let span = left
            .as_ref()
            .map_or(right.span(), |left| left.span().to(right.span()));
        Self {
            left: left.map(Box::new),
            right: Box::new(right),
            span,
        }
    }
}

impl<'a> AsyncList<'a> {
    /// `list` followed by the `&` at `amp`.
    fn new(list: SequentialList<'a>, amp: Span) -> Self {
        Self {
            left: list.left,
            right: list.right,
            span: list.span.to(amp),
        }
    }
}

impl SyntaxTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// A parser that notes the words to substitute with `aliases`.
    pub fn with_aliases(aliases: Aliases) -> Self {
        Self {
            aliases: Some(aliases),
            ..Self::default()
        }
    }

    /// Parse the whole input as a `program`, telling the three ways it can fail
    /// apart. Like dash (`parser.c`, which reads on while a command is open and
    /// complains of "end of file unexpected" at the real end) and bash (yacc
    /// "unexpected end of file"), the input is incomplete when the parser, with
    /// the input as it is, went looking for a token past its last one: any
    /// attempt counts, also a backtracked one, since each rule that fails at the
    /// end would have went on with more input. A `${...}` malformed before the
    /// end is a bad substitution, which wins (dash reports it at once, without
    /// reading more). It takes the parser: what its attempts noted is about
    /// this input only.
    pub fn parse<'a, T>(self, tok: &T) -> Result<ThisProgram<'a>, ParseError>
    where
        T: Tokenizer<'a>,
    {
        if let Some(program) = self.program(tok).filter(|_| self.next_is_eof(tok)) {
            return Ok(program);
        }

        // Where the program stopped is a failure too: the furthest one wins.
        if let Some(token) = self.peek(tok) {
            self.errors.borrow_mut().note_failure(&token, None);
        }

        // More input can only help when the parse failed at the end: a token
        // that no attempt could take stays wrong whatever follows it
        // (`if a; then fi`, although an attempt peeked at the end after `fi`).
        let furthest = self.errors.into_inner().take_furthest();
        match furthest {
            Some(failure) if failure.kind == FailureKind::BadSubstitution => {
                Err(ParseError::BadSubstitution(failure.span))
            }
            Some(failure) if failure.kind == FailureKind::AtEnd => {
                Err(ParseError::Incomplete(Some(Box::new(failure))))
            }
            failure => Err(ParseError::Unexpected(failure.map(Box::new))),
        }
    }

    /// BNF:
    ///
    /// ```
    /// cmd_substitution ::= ANDOPEN compound_list CLOSE_ROUND
    ///                    ;
    /// ```
    pub fn cmdsub<'a, T>(&self, tok: &T) -> Option<CmdSub<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let and_open = self.next_if_type(&sub_tok, TokenType::Andopen)?;
        let _open = self.enter(and_open.span(), "`$(`");

        let compound_list = self.compound_list(&sub_tok)?;

        let close_round = self.next_if_type(&sub_tok, TokenType::CloseRound)?;
        // A `#` right after it is part of the word (`$(a)#b`).
        sub_tok.word_continues();

        tok.merge(sub_tok);

        Some(CmdSub {
            seq_list: Box::new(compound_list),
            span: and_open.span().to(close_round.span()),
        })
    }

    /// The arithmetic expansion of the `Arith` token, in the `mode` of its
    /// context. Not in the grammar: it is part of a word (§2.6.4). `None` when
    /// the expression holds a `${...}` or `$(...)` that is not well formed.
    pub fn arithmetic<'a, T>(&self, tok: &T, mode: Mode) -> Option<Arithmetic<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();
        let token = self.next_if_type_in(&sub_tok, mode, TokenType::Arith)?;

        // Read again on its own, where it is in the text of the token.
        let body = &token.value[3..token.value.len() - 2];
        let body_tok = UnbufferedTokenizer::within(body, token.source, token.start + 3);
        // A parse of its own: its end is not the end of the input.
        let parts = SyntaxTree::new().here_body(&body_tok)?;

        tok.merge(sub_tok);

        Some(Arithmetic { token, parts })
    }

    /// BNF:
    ///
    /// ```
    /// program ::= linebreak
    ///           | linebreak complete_commands linebreak
    ///           ;
    /// ```
    pub fn program<'a, T>(&self, tok: &T) -> Option<ThisProgram<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        self.linebreak(&sub_tok);

        if let Some(eof) = self
            .peek(&sub_tok)
            .filter(|token| token.t_type == TokenType::Eof)
        {
            tok.merge(sub_tok);
            // No command: the place where the input ends.
            let span = Span::new(eof.source, eof.start, eof.start);
            return Some(ThisProgram {
                child: CompleteCommands {
                    commands: Vec::new(),
                    span,
                },
                span,
            });
        }

        let complete_commands = self.complete_commands(&sub_tok)?;

        self.linebreak(&sub_tok);

        tok.merge(sub_tok);

        Some(ThisProgram {
            span: complete_commands.span,
            child: complete_commands,
        })
    }

    /// BNF:
    ///
    /// ```
    /// complete_commands ::= complete_command
    ///                     | complete_commands newline_list complete_command
    ///                     ;
    /// ```
    pub fn complete_commands<'a, T>(&self, tok: &T) -> Option<CompleteCommands<'a>>
    where
        T: Tokenizer<'a>,
    {
        let complete_command = self.complete_command(tok)?;

        let mut retval = CompleteCommands {
            span: complete_command.span(),
            commands: vec![complete_command],
        };

        loop {
            let sub_tok = tok.clone();

            if !self.newline_list(&sub_tok) {
                break;
            }

            let Some(complete_command) = self.complete_command(&sub_tok) else {
                break;
            };

            retval.span = retval.span.to(complete_command.span());
            retval.commands.push(complete_command);

            tok.merge(sub_tok);
        }

        Some(retval)
    }

    /// BNF:
    ///
    /// ```
    /// complete_command ::= list
    ///                    | list separator_op
    ///                    ;
    /// ```
    pub fn complete_command<'a, T>(&self, tok: &T) -> Option<List<'a>>
    where
        T: Tokenizer<'a>,
    {
        let list = self.list(tok)?;

        // Only a final `&` runs the last and-or list in the background; a `;`
        // ends it like a newline.
        match self.separator_op(tok) {
            Some(sep) if sep.t_type == TokenType::Andper => {
                Some(List::AsyncList(AsyncList::new(list, sep.span())))
            }
            _ => Some(List::SequentialList(list)),
        }
    }

    /// BNF:
    ///
    /// ```
    /// list ::=                   and_or
    ///        | list separator_op and_or
    ///        ;
    /// ```
    pub fn list<'a, T>(&self, tok: &T) -> Option<SequentialList<'a>>
    where
        T: Tokenizer<'a>,
    {
        let first_op_list = self.and_or(tok)?;

        let mut retval = SequentialList::new(None, first_op_list);
        // Check if there are other sequential list to concatenate to the return value
        loop {
            // If the next token is not what we expect don't advance the tokenizer
            // sequence
            let sub_tok = tok.clone();

            let Some(sep) = self.separator_op(&sub_tok) else {
                break;
            };

            let Some(next_op_list) = self.and_or(&sub_tok) else {
                break;
            };

            let left = if sep.t_type == TokenType::Andper {
                List::AsyncList(AsyncList::new(retval, sep.span()))
            } else {
                List::SequentialList(retval)
            };

            retval = SequentialList::new(Some(left), next_op_list);

            tok.merge(sub_tok);
        }

        Some(retval)
    }

    /// BNF:
    ///
    /// ```
    /// and_or ::=                         pipeline
    ///          | and_or AND_IF linebreak pipeline
    ///          | and_or OR_IF  linebreak pipeline
    ///          ;
    /// ```
    pub fn and_or<'a, T>(&self, tok: &T) -> Option<OpList<'a>>
    where
        T: Tokenizer<'a>,
    {
        let pipeline = self.pipeline(tok)?;

        let mut retval = OpList::Pipeline(pipeline);

        loop {
            // Duplicate the tokenizer. By duplicating, if the parsing
            // fails, the advancements are not committed to the original
            // tokenizer.
            let sub_tok = tok.clone();

            let Some(next_token) = self.next_token(&sub_tok) else {
                break;
            };

            // After this if the token is either and_and or or_or
            if next_token.t_type != TokenType::AndAnd && next_token.t_type != TokenType::OrOr {
                break;
            }

            self.linebreak(&sub_tok);

            // The next tokens must be a pipeline
            // TODO: do some error handling?
            let Some(rhs_pipeline) = self.pipeline(&sub_tok) else {
                break;
            };

            let span = retval.span().to(rhs_pipeline.span);
            retval = match next_token.t_type {
                TokenType::AndAnd => OpList::AndList(AndList {
                    left: Box::new(retval),
                    right: Box::new(OpList::Pipeline(rhs_pipeline)),
                    span,
                }),
                TokenType::OrOr => OpList::OrList(OrList {
                    left: Box::new(retval),
                    right: Box::new(OpList::Pipeline(rhs_pipeline)),
                    span,
                }),
                _ => unreachable!("Should not be here!"),
            };

            tok.merge(sub_tok);
        }

        Some(retval)
    }

    /// BNF:
    ///
    /// ```
    /// pipeline ::=      pipe_sequence
    ///            | Bang pipe_sequence
    ///            ;
    /// ```
    pub fn pipeline<'a, T>(&self, tok: &T) -> Option<Pipeline<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let bang = self.next_if_type(&sub_tok, TokenType::Bang);

        let mut pipe_sequence = self.pipe_sequence(&sub_tok)?;

        if let Some(bang) = bang {
            pipe_sequence.negated = true;
            pipe_sequence.span = bang.span().to(pipe_sequence.span);
        }

        tok.merge(sub_tok);

        Some(pipe_sequence)
    }

    /// BNF:
    ///
    /// ```
    /// pipe_sequence ::=                             command
    ///                 | pipe_sequence '|' linebreak command
    ///                 ;
    /// ```
    pub fn pipe_sequence<'a, T>(&self, tok: &T) -> Option<Pipeline<'a>>
    where
        T: Tokenizer<'a>,
    {
        let first_command = self.command(tok)?;

        let mut retval = Pipeline {
            span: first_command.span(),
            cmds: vec![first_command],
            negated: false,
        };

        // Check if there are other commands to concatenate to the return value
        loop {
            // If the next token is not what we expect don't advance the tokenizer
            // sequence
            let sub_tok = tok.clone();

            let Some(_pipe) = self.next_if_type(&sub_tok, TokenType::Pipe) else {
                break;
            };

            self.linebreak(&sub_tok);

            // TODO: error handling
            let Some(next_command) = self.command(&sub_tok) else {
                break;
            };

            retval.span = retval.span.to(next_command.span());
            retval.cmds.push(next_command);

            tok.merge(sub_tok);
        }

        Some(retval)
    }

    /// BNF:
    ///
    /// ```
    /// command ::= simple_command
    ///           | compound_command
    ///           | compound_command redirect_list
    ///           | function_definition
    ///           ;
    /// ```
    pub fn command<'a, T>(&self, tok: &T) -> Option<Command<'a>>
    where
        T: Tokenizer<'a>,
    {
        // Before the simple command: `f` of `f() { ...; }` is a command name.
        if let Some(definition) = self.function_definition(tok) {
            return Some(Command::Function(definition));
        }

        if let Some(simple_command) = self.simple_command(tok) {
            return Some(simple_command);
        }

        if let Some(command) = self.compound_command(tok) {
            let redirections = self.redirect_list(tok).unwrap_or_default();
            let span = redirections
                .last()
                .map_or(command.span(), |last| command.span().to(last.span()));

            return Some(Command::Compound {
                command,
                redirections,
                span,
            });
        }

        None
    }

    /// BNF:
    ///
    /// ```
    /// compound_command ::= brace_group
    ///                    | subshell
    ///                    | for_clause
    ///                    | case_clause
    ///                    | if_clause
    ///                    | while_clause
    ///                    | until_clause
    ///                    ;
    /// ```
    pub fn compound_command<'a, T>(&self, tok: &T) -> Option<CompoundCommand<'a>>
    where
        T: Tokenizer<'a>,
    {
        if let Some(group) = self.brace_group(tok) {
            return Some(CompoundCommand::BraceGroup(group));
        }

        if let Some(subshell) = self.subshell(tok) {
            return Some(CompoundCommand::Subshell(subshell));
        }

        if let Some(clause) = self.for_clause(tok) {
            return Some(CompoundCommand::For(clause));
        }

        if let Some(clause) = self.case_clause(tok) {
            return Some(CompoundCommand::Case(clause));
        }

        if let Some(clause) = self.if_clause(tok) {
            return Some(CompoundCommand::If(clause));
        }

        if let Some(clause) = self.while_clause(tok) {
            return Some(CompoundCommand::While(clause));
        }

        self.until_clause(tok).map(CompoundCommand::Until)
    }

    /// BNF:
    ///
    /// ```
    /// subshell ::= '(' compound_list ')'
    ///            ;
    /// ```
    pub fn subshell<'a, T>(&self, tok: &T) -> Option<Subshell<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let open_round = self.next_if_type(&sub_tok, TokenType::OpenRound)?;
        let _open = self.enter(open_round.span(), "`(`");

        let compound_list = self.compound_list(&sub_tok)?;

        let close_round = self.next_if_type(&sub_tok, TokenType::CloseRound)?;

        tok.merge(sub_tok);

        Some(Subshell {
            seq_list: Box::new(compound_list),
            span: open_round.span().to(close_round.span()),
        })
    }

    /// BNF:
    ///
    /// ```
    /// compound_list ::= linebreak term
    ///                 | linebreak term separator
    ///                 ;
    /// ```
    pub fn compound_list<'a, T>(&self, tok: &T) -> Option<List<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        self.linebreak(&sub_tok);

        let term = self.term(&sub_tok)?;

        if let Some(sep) = self.separator(&sub_tok)
            && sep.t_type == TokenType::Andper
        {
            tok.merge(sub_tok);

            return Some(List::AsyncList(AsyncList::new(term, sep.span())));
        }

        tok.merge(sub_tok);

        Some(List::SequentialList(term))
    }

    /// BNF:
    ///
    /// ```
    /// term ::= term separator and_or
    ///        |                and_or
    ///        ;
    /// ```
    pub fn term<'a, T>(&self, tok: &T) -> Option<SequentialList<'a>>
    where
        T: Tokenizer<'a>,
    {
        let and_or = self.and_or(tok)?;

        let mut retval = SequentialList::new(None, and_or);

        // Check if there are other sequential list to concatenate to the return value
        loop {
            let sub_tok = tok.clone();

            // If the next token is not what we expect don't advance the tokenizer
            // sequence
            let Some(sep) = self.separator(&sub_tok) else {
                break;
            };

            let Some(next_op_list) = self.and_or(&sub_tok) else {
                break;
            };

            let left = if sep.t_type == TokenType::Andper {
                List::AsyncList(AsyncList::new(retval, sep.span()))
            } else {
                List::SequentialList(retval)
            };

            retval = SequentialList::new(Some(left), next_op_list);

            tok.merge(sub_tok);
        }

        Some(retval)
    }

    /// BNF:
    ///
    /// ```
    /// for_clause ::= For name                                      do_group
    ///              | For name                       sequential_sep do_group
    ///              | For name linebreak in          sequential_sep do_group
    ///              | For name linebreak in wordlist sequential_sep do_group
    ///              ;
    /// ```
    pub fn for_clause<'a, T>(&self, tok: &T) -> Option<ForClause<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::For)?;
        let _open = self.enter(at, "`for`");
        let (name, name_span) = self.name(&sub_tok)?;

        // `linebreak in` only when an `in` follows: otherwise the newlines are
        // the `sequential_sep` of `for x <newline> do`.
        let in_tok = sub_tok.clone();
        self.linebreak(&in_tok);
        let wordlist = if self.r#in(&in_tok).is_some() {
            sub_tok.merge(in_tok);
            let words = self.wordlist(&sub_tok);
            self.sequential_sep(&sub_tok)?;
            Some(words)
        } else {
            // Optional: `for x do`.
            self.sequential_sep(&sub_tok);
            None
        };

        let (body, done) = self.do_group(&sub_tok)?;

        tok.merge(sub_tok);

        Some(ForClause {
            name,
            name_span,
            wordlist,
            body,
            span: at.to(done),
        })
    }

    /// BNF:
    ///
    /// ```
    /// name ::= NAME                                   Apply rule 5
    ///        ;
    /// ```
    ///
    /// Rule 5: the word must be a valid name, unquoted (`for 1x` and `for 'x'`
    /// are syntax errors, like in dash). A reserved word is one too
    /// (`for do in a`). The name, and where it is.
    pub fn name<'a, T>(&self, tok: &T) -> Option<(&'a str, Span)>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let word = self.word(&sub_tok)?;
        let name = unquoted_literal(&word).filter(|name| is_valid_name(name))?;

        tok.merge(sub_tok);

        Some((name, word.span))
    }

    /// BNF:
    ///
    /// ```
    /// in ::= In                                       Apply rule 6
    ///      ;
    /// ```
    pub fn r#in<'a, T>(&self, tok: &T) -> Option<()>
    where
        T: Tokenizer<'a>,
    {
        self.reserved_word(tok, ReservedWord::In).map(drop)
    }

    /// BNF:
    ///
    /// ```
    /// wordlist ::= wordlist WORD
    ///            |          WORD
    ///            ;
    /// ```
    ///
    /// Empty when there is no word: the caller tells `in` alone apart. Reserved
    /// words are words here (`for x in in do`).
    pub fn wordlist<'a, T>(&self, tok: &T) -> Vec<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mut words = Vec::new();
        while let Some(word) = self.word(tok) {
            words.push(word);
        }

        words
    }

    /// BNF:
    ///
    /// ```
    /// case_clause ::= Case WORD linebreak in linebreak case_list    Esac
    ///               | Case WORD linebreak in linebreak case_list_ns Esac
    ///               | Case WORD linebreak in linebreak              Esac
    ///               ;
    /// ```
    pub fn case_clause<'a, T>(&self, tok: &T) -> Option<CaseClause<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::Case)?;
        let _open = self.enter(at, "`case`");
        let word = self.word(&sub_tok)?;
        self.linebreak(&sub_tok);
        self.r#in(&sub_tok)?;
        self.linebreak(&sub_tok);
        let items = self.case_list_ns(&sub_tok);
        let esac = self.reserved_word(&sub_tok, ReservedWord::Esac)?;

        tok.merge(sub_tok);

        Some(CaseClause {
            word,
            items,
            span: at.to(esac),
        })
    }

    /// BNF:
    ///
    /// ```
    /// case_list_ns ::= case_list case_item_ns
    ///                |           case_item_ns
    ///                ;
    /// ```
    ///
    /// Read as the items with their `;;` (`case_list`), then an optional last
    /// one without it, this covers the three alternatives of `case_clause`
    /// (`case_list`, `case_list_ns` and no item). Every item is parsed once:
    /// trying the alternatives one by one would parse them again, twice at
    /// each level of nesting.
    pub fn case_list_ns<'a, T>(&self, tok: &T) -> Vec<CaseItem<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mut items = self.case_list(tok);
        items.extend(self.case_item_ns(tok));

        items
    }

    /// BNF:
    ///
    /// ```
    /// case_list ::= case_list case_item
    ///             |           case_item
    ///             ;
    /// ```
    ///
    /// Empty when there is no item: the caller tells the alternatives apart.
    pub fn case_list<'a, T>(&self, tok: &T) -> Vec<CaseItem<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mut items = Vec::new();
        while let Some(item) = self.case_item(tok) {
            items.push(item);
        }

        items
    }

    /// BNF:
    ///
    /// ```
    /// case_item_ns ::=     pattern ')' linebreak
    ///                |     pattern ')' compound_list
    ///                | '(' pattern ')' linebreak
    ///                | '(' pattern ')' compound_list
    ///                ;
    /// ```
    ///
    /// Rule 4 is applied here: without the `(`, a word `esac` ends the case
    /// instead of starting an item. After `(` it is a pattern, like in dash
    /// and bash (`case esac in (esac)`).
    pub fn case_item_ns<'a, T>(&self, tok: &T) -> Option<CaseItem<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let open = self.next_if_type(&sub_tok, TokenType::OpenRound);
        let paren = open.is_some();
        if !paren
            && self
                .reserved_word(&sub_tok.clone(), ReservedWord::Esac)
                .is_some()
        {
            return None;
        }

        let patterns = self.pattern(&sub_tok)?;
        let close = self.next_if_type(&sub_tok, TokenType::CloseRound)?;

        let body = self.compound_list(&sub_tok);
        if body.is_none() {
            self.linebreak(&sub_tok);
        }

        tok.merge(sub_tok);

        let start = open.map_or(patterns[0].span, |open| open.span());
        let end = body.as_ref().map_or(close.span(), Spanned::span);
        Some(CaseItem {
            patterns,
            body,
            span: start.to(end),
        })
    }

    /// BNF:
    ///
    /// ```
    /// case_item ::=     pattern ')' linebreak     DSEMI linebreak
    ///             |     pattern ')' compound_list DSEMI linebreak
    ///             | '(' pattern ')' linebreak     DSEMI linebreak
    ///             | '(' pattern ')' compound_list DSEMI linebreak
    ///             ;
    /// ```
    pub fn case_item<'a, T>(&self, tok: &T) -> Option<CaseItem<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let mut item = self.case_item_ns(&sub_tok)?;
        let dsemi = self.next_if_type(&sub_tok, TokenType::Dsemi)?;
        self.linebreak(&sub_tok);

        tok.merge(sub_tok);

        item.span = item.span.to(dsemi.span());
        Some(item)
    }

    /// BNF:
    ///
    /// ```
    /// pattern ::=             WORD                Apply rule 4
    ///           | pattern '|' WORD                Do not apply rule 4
    ///           ;
    /// ```
    ///
    /// Rule 4 is applied by `case_item_ns`, which knows about the `(`.
    pub fn pattern<'a, T>(&self, tok: &T) -> Option<Vec<Word<'a>>>
    where
        T: Tokenizer<'a>,
    {
        let mut patterns = vec![self.word(tok)?];

        loop {
            let sub_tok = tok.clone();

            if self.next_if_type(&sub_tok, TokenType::Pipe).is_none() {
                break;
            }
            let Some(pattern) = self.word(&sub_tok) else {
                break;
            };

            patterns.push(pattern);
            tok.merge(sub_tok);
        }

        Some(patterns)
    }

    /// BNF:
    ///
    /// ```
    /// if_clause ::= If compound_list Then compound_list else_part Fi
    ///             | If compound_list Then compound_list           Fi
    ///             ;
    /// ```
    pub fn if_clause<'a, T>(&self, tok: &T) -> Option<IfClause<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::If)?;
        let _open = self.enter(at, "`if`");
        let condition = self.compound_list(&sub_tok)?;
        self.reserved_word(&sub_tok, ReservedWord::Then)?;
        let body = self.compound_list(&sub_tok)?;
        let else_part = self.else_part(&sub_tok).map(Box::new);
        let fi = self.reserved_word(&sub_tok, ReservedWord::Fi)?;

        tok.merge(sub_tok);

        Some(IfClause {
            condition,
            body,
            else_part,
            span: at.to(fi),
        })
    }

    /// BNF:
    ///
    /// ```
    /// else_part ::= Elif compound_list Then compound_list
    ///             | Elif compound_list Then compound_list else_part
    ///             | Else compound_list
    ///             ;
    /// ```
    pub fn else_part<'a, T>(&self, tok: &T) -> Option<ElsePart<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let else_part = if let Some(at) = self.reserved_word(&sub_tok, ReservedWord::Elif) {
            let condition = self.compound_list(&sub_tok)?;
            self.reserved_word(&sub_tok, ReservedWord::Then)?;
            let body = self.compound_list(&sub_tok)?;
            let else_part = self.else_part(&sub_tok).map(Box::new);
            let end = else_part.as_ref().map_or(body.span(), |part| part.span());

            ElsePart::Elif(ElifClause {
                condition,
                body,
                else_part,
                span: at.to(end),
            })
        } else {
            let at = self.reserved_word(&sub_tok, ReservedWord::Else)?;
            let body = self.compound_list(&sub_tok)?;
            let span = at.to(body.span());

            ElsePart::Else(ElseClause { body, span })
        };

        tok.merge(sub_tok);

        Some(else_part)
    }

    /// BNF:
    ///
    /// ```
    /// while_clause ::= While compound_list do_group
    ///                ;
    /// ```
    pub fn while_clause<'a, T>(&self, tok: &T) -> Option<WhileClause<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::While)?;
        let _open = self.enter(at, "`while`");
        let condition = self.compound_list(&sub_tok)?;
        let (body, done) = self.do_group(&sub_tok)?;

        tok.merge(sub_tok);

        Some(WhileClause {
            condition,
            body,
            span: at.to(done),
        })
    }

    /// BNF:
    ///
    /// ```
    /// until_clause ::= Until compound_list do_group
    ///                ;
    /// ```
    pub fn until_clause<'a, T>(&self, tok: &T) -> Option<UntilClause<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::Until)?;
        let _open = self.enter(at, "`until`");
        let condition = self.compound_list(&sub_tok)?;
        let (body, done) = self.do_group(&sub_tok)?;

        tok.merge(sub_tok);

        Some(UntilClause {
            condition,
            body,
            span: at.to(done),
        })
    }

    /// BNF:
    ///
    /// ```
    /// function_definition ::= fname '(' ')' linebreak function_body
    ///                       ;
    /// ```
    pub fn function_definition<'a, T>(&self, tok: &T) -> Option<FunctionDefinition<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let (name, at) = self.fname(&sub_tok)?;
        self.next_if_type(&sub_tok, TokenType::OpenRound)?;
        self.next_if_type(&sub_tok, TokenType::CloseRound)?;
        self.linebreak(&sub_tok);
        let (body, redirections) = self.function_body(&sub_tok)?;

        tok.merge(sub_tok);

        let end = redirections.last().map_or(body.span(), Spanned::span);
        Some(FunctionDefinition {
            name,
            name_span: at,
            body,
            redirections,
            span: at.to(end),
        })
    }

    /// BNF:
    ///
    /// ```
    /// function_body ::= compound_command                  Apply rule 9
    ///                 | compound_command redirect_list    Apply rule 9
    ///                 ;
    /// ```
    pub fn function_body<'a, T>(&self, tok: &T) -> Option<(CompoundCommand<'a>, Vec<Redirect<'a>>)>
    where
        T: Tokenizer<'a>,
    {
        let body = self.compound_command(tok)?;
        let redirections = self.redirect_list(tok).unwrap_or_default();

        Some((body, redirections))
    }

    /// BNF:
    ///
    /// ```
    /// fname ::= NAME                                  Apply rule 8
    ///         ;
    /// ```
    ///
    /// Rule 8: a valid name, unquoted, that is not a reserved word. Like dash
    /// (`Bad function name`, a syntax error) the name of a special built-in is
    /// refused too: bash accepts it, but the built-in would be called anyway
    /// (§2.9.1 looks it up before the functions). The name, and where it is.
    pub fn fname<'a, T>(&self, tok: &T) -> Option<(&'a str, Span)>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let word = self.word(&sub_tok)?;
        let name = unquoted_literal(&word)
            .filter(|name| is_valid_name(name) && ReservedWord::parse(name).is_none())
            .filter(|name| !builtin::find(name).is_some_and(|def| def.kind == Kind::Special))?;

        tok.merge(sub_tok);

        Some((name, word.span))
    }

    /// BNF:
    ///
    /// ```
    /// brace_group ::= Lbrace compound_list Rbrace
    ///               ;
    /// ```
    pub fn brace_group<'a, T>(&self, tok: &T) -> Option<BraceGroup<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::Lbrace)?;
        let _open = self.enter(at, "`{`");
        let list = self.compound_list(&sub_tok)?;
        let close = self.reserved_word(&sub_tok, ReservedWord::Rbrace)?;

        tok.merge(sub_tok);

        Some(BraceGroup {
            list: Box::new(list),
            span: at.to(close),
        })
    }

    /// BNF:
    ///
    /// ```
    /// do_group ::= Do compound_list Done              Apply rule 6
    ///            ;
    /// ```
    ///
    /// The body, and where its `done` is (the end of the loop).
    pub fn do_group<'a, T>(&self, tok: &T) -> Option<(List<'a>, Span)>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let at = self.reserved_word(&sub_tok, ReservedWord::Do)?;
        let _open = self.enter(at, "`do`");
        let body = self.compound_list(&sub_tok)?;
        let done = self.reserved_word(&sub_tok, ReservedWord::Done)?;

        tok.merge(sub_tok);

        Some((body, done))
    }

    /// BNF:
    ///
    /// ```
    /// simple_command ::= cmd_prefix cmd_word cmd_suffix
    ///                  | cmd_prefix cmd_word
    ///                  | cmd_prefix
    ///                  | cmd_name cmd_suffix
    ///                  | cmd_name
    ///                  ;
    /// ```
    pub fn simple_command<'a, T>(&self, tok: &T) -> Option<Command<'a>>
    where
        T: Tokenizer<'a>,
    {
        let cmd_prefix = self.cmd_prefix(tok);
        if !cmd_prefix.is_empty() {
            let cmd_word = self.cmd_word(tok);
            let cmd_suffix = if cmd_word.is_some() {
                self.cmd_suffix(tok)
            } else {
                vec![]
            };

            // In the order of the text: the prefixes, the word, the suffixes.
            let span = Span::join(
                cmd_prefix
                    .iter()
                    .map(|prefix| Some(prefix.span()))
                    .chain([cmd_word.as_ref().map(Spanned::span)])
                    .chain(cmd_suffix.iter().map(|suffix| Some(suffix.span()))),
            )?;

            let mut args = Vec::with_capacity(16);
            let mut redirections = Vec::with_capacity(16);
            let mut assignments = Vec::with_capacity(16);

            for prefix in cmd_prefix {
                match prefix {
                    CmdPre::AssignmentWord(a) => assignments.push(a),
                    CmdPre::Redirect(r) => redirections.push(r),
                }
            }

            for suffix in cmd_suffix {
                match suffix {
                    CmdSuf::Word(w) => args.push(w),
                    CmdSuf::Redirect(r) => redirections.push(r),
                }
            }

            return if let Some(program) = cmd_word {
                Some(Command::UnsubCommand(UnsubCommand {
                    program,
                    arguments: args,
                    redirections,
                    envs: assignments,
                    span,
                }))
            } else {
                Some(Command::SimpleAssignment(SimpleAssignment {
                    redirections,
                    envs: assignments,
                    span,
                }))
            };
        }

        if let Some(cmd_name) = self.cmd_name(tok) {
            let cmd_suffix = self.cmd_suffix(tok);
            let span = cmd_suffix
                .last()
                .map_or(cmd_name.span, |last| cmd_name.span.to(last.span()));

            let mut args = Vec::with_capacity(16);
            let mut redirections = Vec::with_capacity(16);

            for suffix in cmd_suffix {
                match suffix {
                    CmdSuf::Word(w) => args.push(w),
                    CmdSuf::Redirect(r) => redirections.push(r),
                }
            }

            return Some(Command::UnsubCommand(UnsubCommand {
                program: cmd_name,
                arguments: args,
                redirections,
                envs: vec![],
                span,
            }));
        }

        None
    }

    /// BNF:
    ///
    /// ```
    /// cmd_name       ::= WORD                       Apply rule 7a
    ///                  ;
    /// ```
    pub fn cmd_name<'a, T>(&self, tok: &T) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        // Rule 7a (and 1): a reserved word where a command starts is not a
        // WORD, so `then` ends the condition of an `if`. After a prefix it is
        // (rule 7b, `cmd_word`): `X=1 if` runs a command named `if`.
        let word = self.expecting(tok, Mode::Normal, Some(Expected::Command), |tok| {
            self.word(tok).filter(|word| reserved(word).is_none())
        })?;
        // §2.3.1: a command name that is an alias is replaced (`alias::substitute`
        // rewrites the text and parses again).
        if let Some(name) = unquoted_literal_token(&word) {
            self.alias_word(name, true);
        }

        Some(word)
    }

    /// BNF:
    ///
    /// ```
    /// cmd_word       ::= WORD                       Apply rule 7b
    ///                  ;
    /// ```
    pub fn cmd_word<'a, T>(&self, tok: &T) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        // TODO: apply rule 7b
        let word = self.word(tok)?;
        // Like dash and bash, an alias after the assignments is substituted.
        if let Some(name) = unquoted_literal_token(&word) {
            self.alias_word(name, true);
        }
        Some(word)
    }

    /// ```
    /// cmd_prefix     ::=            io_redirect
    ///                  | cmd_prefix io_redirect
    ///                  |            ASSIGNMENT_WORD
    ///                  | cmd_prefix ASSIGNMENT_WORD
    ///                  ;
    /// ```
    pub fn cmd_prefix<'a, T>(&self, tok: &T) -> Vec<CmdPre<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mut prefixes = Vec::with_capacity(16);

        loop {
            if let Some(word) = self.assignment_word(tok) {
                prefixes.push(CmdPre::AssignmentWord(word));
                continue;
            }

            if let Some(redirect) = self.io_redirect(tok) {
                prefixes.push(CmdPre::Redirect(redirect));
                continue;
            }

            break;
        }

        prefixes
    }

    /// BNF:
    ///
    /// ```
    /// cmd_suffix     ::=            io_redirect
    ///                  | cmd_suffix io_redirect
    ///                  |            WORD
    ///                  | cmd_suffix WORD
    ///                  ;
    /// ```
    pub fn cmd_suffix<'a, T>(&self, tok: &T) -> Vec<CmdSuf<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mut suffixes = Vec::with_capacity(16);

        loop {
            if let Some(word) = self.word(tok) {
                // Only after an alias whose value ends in a blank.
                if let Some(name) = unquoted_literal_token(&word) {
                    self.alias_word(name, false);
                }
                suffixes.push(CmdSuf::Word(word));
                continue;
            }

            if let Some(redirect) = self.io_redirect(tok) {
                suffixes.push(CmdSuf::Redirect(redirect));
                continue;
            }

            break;
        }

        suffixes
    }

    /// BNF:
    ///
    /// ```
    /// redirect_list ::=               io_redirect
    ///                 | redirect_list io_redirect
    ///                 ;
    /// ```
    pub fn redirect_list<'a, T>(&self, tok: &T) -> Option<Vec<Redirect<'a>>>
    where
        T: Tokenizer<'a>,
    {
        let first_rediret = self.io_redirect(tok)?;

        let mut redirects = vec![first_rediret];

        while let Some(next_redirect) = self.io_redirect(tok) {
            redirects.push(next_redirect);
        }

        Some(redirects)
    }

    /// BNF:
    ///
    /// ```
    /// io_redirect ::=           io_file
    ///               | IO_NUMBER io_file
    ///               |           io_here
    ///               | IO_NUMBER io_here
    ///               ;
    /// ```
    pub fn io_redirect<'a, T>(&self, tok: &T) -> Option<Redirect<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let io_number = self.next_if_type(&sub_tok, TokenType::IoNumber);

        let new_redirect_fd = io_number.as_ref().map(|io| {
            io.value
                .parse::<i32>()
                .expect("Parsed number shoud be a... number")
        });

        let mut redirect = self.io_file(&sub_tok).or_else(|| self.io_here(&sub_tok))?;

        // Replace fd if io_number is present: the redirection starts there.
        if let (Some(new_redirect_fd), Some(io)) = (new_redirect_fd, &io_number) {
            let (fd, span) = match &mut redirect {
                Redirect::FileRedirect(file) => (&mut file.redirect_fd, &mut file.span),
                Redirect::Dup(dup) => (&mut dup.fd, &mut dup.span),
                Redirect::Here(here) => (&mut here.fd, &mut here.span),
            };
            *fd = new_redirect_fd;
            *span = io.span().to(*span);
        }

        tok.merge(sub_tok);

        Some(redirect)
    }

    /// BNF
    ///
    /// ```
    /// io_file ::= '<'       filename
    ///           | LESSAND   filename
    ///           | '>'       filename
    ///           | GREATAND  filename
    ///           | DGREAT    filename
    ///           | LESSGREAT filename
    ///           | CLOBBER   filename
    ///           ;
    /// ```
    pub fn io_file<'a, T>(&self, tok: &T) -> Option<Redirect<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let redirect_token = self.next_token(&sub_tok)?;
        // Not before the filename is read: any other token (a quote, say) would
        // make this attempt read a word after it, maybe to the end of the input,
        // and a plain syntax error would look incomplete.
        if !matches!(
            redirect_token.t_type,
            TokenType::Less
                | TokenType::Great
                | TokenType::Clobber
                | TokenType::Dgreat
                | TokenType::Lessgreat
                | TokenType::Lessand
                | TokenType::Greatand
        ) {
            return None;
        }

        // TODO: error handling
        let filename = self.filename(&sub_tok)?;
        let span = redirect_token.span().to(filename.span);

        let redirect = match redirect_token.t_type {
            TokenType::Less => Redirect::FileRedirect(FileRedirect {
                // TODO: change to handle fds
                redirect_fd: 0,
                file_kind: OpenKind::Read,
                filename,
                span,
            }),
            TokenType::Great => Redirect::FileRedirect(FileRedirect {
                // TODO: change to handle fds
                redirect_fd: 1,
                file_kind: OpenKind::Replace,
                filename,
                span,
            }),
            TokenType::Clobber => Redirect::FileRedirect(FileRedirect {
                redirect_fd: 1,
                file_kind: OpenKind::Clobber,
                filename,
                span,
            }),
            TokenType::Dgreat => Redirect::FileRedirect(FileRedirect {
                // TODO: change to handle fds
                redirect_fd: 1,
                file_kind: OpenKind::Append,
                filename,
                span,
            }),
            TokenType::Lessgreat => Redirect::FileRedirect(FileRedirect {
                // TODO: change to handle fds
                redirect_fd: 0,
                file_kind: OpenKind::Rw,
                filename,
                span,
            }),
            TokenType::Lessand => Redirect::Dup(DupRedirect {
                fd: 0,
                output: false,
                target: filename,
                span,
            }),
            TokenType::Greatand => Redirect::Dup(DupRedirect {
                fd: 1,
                output: true,
                target: filename,
                span,
            }),
            _ => return None,
        };

        tok.merge(sub_tok);

        Some(redirect)
    }

    /// BNF:
    ///
    /// ```
    /// filename ::= WORD                           Apply rule 2
    ///            ;
    /// ```
    pub fn filename<'a, T>(&self, tok: &T) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.word(tok)
    }

    /// A here-document (§2.7.4). The body is read at once, from the lines after
    /// the current one (`Tokenizer::here_body`), which the tokenizer then
    /// skips: the rest of the line goes on being the command (`cat <<EOF |
    /// tr a b`). It is `None`, and the input incomplete, until the delimiter
    /// line is there.
    ///
    /// BNF:
    ///
    /// ```
    /// io_here ::= DLESS     here_end
    ///           | DLESSDASH here_end
    ///           ;
    /// ```
    pub fn io_here<'a, T>(&self, tok: &T) -> Option<Redirect<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let operator = self.next_token(&sub_tok)?;
        let strip_tabs = match operator.t_type {
            TokenType::Dless => false,
            TokenType::Dlessdash => true,
            _ => return None,
        };
        let word = self.here_end(&sub_tok)?;
        let span = operator.span().to(word.span);
        let _open = self.enter(span, "here-document");
        let (delimiter, quoted) = here_delimiter(&word);
        let Some(body) = sub_tok.here_body(&delimiter, strip_tabs) else {
            // The delimiter line is not there (yet).
            self.errors.borrow_mut().note_failure_at_end();
            return None;
        };

        tok.merge(sub_tok);

        Some(Redirect::Here(HereDoc {
            fd: 0,
            strip_tabs,
            word,
            delimiter,
            quoted,
            body,
            span,
        }))
    }

    /// BNF:
    ///
    /// ```
    /// here_end ::= WORD                               Apply rule 3
    ///            ;
    /// ```
    pub fn here_end<'a, T>(&self, tok: &T) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.word(tok)
    }

    /// The parts of the body of a here-document without a quoted delimiter
    /// (§2.7.4), read in `Mode::Heredoc` up to the end of the tokenizer's
    /// input: text (`\` escapes only `$`, a backquote, `\` and a newline),
    /// parameter expansions and command substitutions. `None` for a `${...}`
    /// or `$(...)` that is not well formed.
    pub fn here_body<'a, T>(&self, tok: &T) -> Option<Vec<WordPart<'a>>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();
        let mut parts = Vec::new();

        loop {
            let token = self.peek_in(&sub_tok, Mode::Heredoc)?;
            let part = match token.t_type {
                TokenType::Eof => {
                    tok.merge(sub_tok);
                    return Some(parts);
                }
                TokenType::HereText => {
                    WordPart::Literal(self.next_token_in(&sub_tok, Mode::Heredoc)?)
                }
                TokenType::Param | TokenType::ParamOpen => {
                    WordPart::Param(self.param_expansion(&sub_tok, Mode::Heredoc)?)
                }
                TokenType::Backquoted => {
                    WordPart::Backquoted(self.next_token_in(&sub_tok, Mode::Heredoc)?)
                }
                TokenType::Andopen => WordPart::CmdSub(self.cmdsub(&sub_tok)?),
                TokenType::Arith => WordPart::Arith(self.arithmetic(&sub_tok, Mode::Heredoc)?),
                _ => return None,
            };
            parts.push(part);
        }
    }

    /// BNF:
    ///
    /// ```
    /// newline_list ::=              NEWLINE
    ///                | newline_list NEWLINE
    ///                ;
    /// ```
    pub fn newline_list<'a, T>(&self, tok: &T) -> bool
    where
        T: Tokenizer<'a>,
    {
        let newline = self.next_if_type(tok, TokenType::NewLine);
        if newline.is_none() {
            return false;
        }

        while self.next_if_type(tok, TokenType::NewLine).is_some() {}

        true
    }

    /// BNF:
    ///
    /// ```
    /// linebreak ::= newline_list
    ///             | EMPTY
    ///             ;
    /// ```
    pub fn linebreak<'a, T>(&self, tok: &T)
    where
        T: Tokenizer<'a>,
    {
        self.newline_list(tok);
    }

    /// BNF:
    ///
    /// ```
    /// separator_op ::= '&'
    ///                | ';'
    ///                ;
    /// ```
    pub fn separator_op<'a, T>(&self, tok: &T) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        if let Some(andp) = self.next_if_type(tok, TokenType::Andper) {
            return Some(andp);
        }

        if let Some(semi) = self.next_if_type(tok, TokenType::Semicolon) {
            return Some(semi);
        }

        None
    }

    /// BNF:
    ///
    /// ```
    /// separator ::= separator_op linebreak
    ///             | newline_list
    ///             ;
    /// ```
    pub fn separator<'a, T>(&self, tok: &T) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sep = self.separator_op(tok);
        if sep.is_some() {
            self.linebreak(tok);
            return sep;
        }

        let newlines = self.newline_list(tok);
        if newlines {
            return Some(Token {
                t_type: TokenType::NewLine,
                value: "",
                source: SourceId::NONE,
                start: 0,
                end: 0,
                glued: false,
            });
        }

        None
    }

    /// BNF:
    ///
    /// ```
    /// sequential_sep ::= ';' linebreak
    ///                  | newline_list
    ///                  ;
    /// ```
    pub fn sequential_sep<'a, T>(&self, tok: &T) -> Option<()>
    where
        T: Tokenizer<'a>,
    {
        if self.next_if_type(tok, TokenType::Semicolon).is_some() {
            self.linebreak(tok);
            return Some(());
        }

        self.newline_list(tok).then_some(())
    }

    /// The `WORD` terminal: one part, then every part glued to it (§2.3): plain
    /// text, quotes, parameters and command substitutions with no blank between
    /// them.
    pub fn word<'a, T>(&self, tok: &T) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        let first = self.word_part(tok, true)?;
        let mut parts = vec![first];

        while self.peek(tok).is_some_and(|token| token.glued) {
            let Some(part) = self.word_part(tok, false) else {
                break;
            };
            parts.push(part);
        }

        let span = Span::join(parts.iter().map(|part| Some(part.span())))?;
        Some(Word { parts, span })
    }

    /// One part of a word, outside quotes. `glued` digits before `<`/`>` are
    /// part of the word (`'a'2>f`), not an `IO_NUMBER`; a word can't start
    /// with them.
    fn word_part<'a, T>(&self, tok: &T, first: bool) -> Option<WordPart<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();
        let token = self.peek(&sub_tok)?;

        let part = match token.t_type {
            TokenType::Literal => WordPart::Literal(self.next_token(&sub_tok)?),
            TokenType::IoNumber if !first => WordPart::Literal(self.next_token(&sub_tok)?),
            TokenType::Param | TokenType::ParamOpen => {
                WordPart::Param(self.param_expansion(&sub_tok, Mode::Normal)?)
            }
            TokenType::Backquoted => WordPart::Backquoted(self.next_token(&sub_tok)?),
            TokenType::Andopen => WordPart::CmdSub(self.cmdsub(&sub_tok)?),
            TokenType::Arith => WordPart::Arith(self.arithmetic(&sub_tok, Mode::Normal)?),
            TokenType::SQuote => {
                let quote = self.next_token(&sub_tok)?;
                let _open = self.enter(quote.span(), "quote");
                let (texts, close) = self.single_quoted(&sub_tok)?;
                WordPart::SingleQuoted {
                    texts,
                    span: quote.span().to(close),
                }
            }
            TokenType::DQuote => {
                let quote = self.next_token(&sub_tok)?;
                let _open = self.enter(quote.span(), "quote");
                let (parts, close) = self.double_quoted(&sub_tok)?;
                WordPart::DoubleQuoted {
                    parts,
                    span: quote.span().to(close),
                }
            }
            _ => return None,
        };

        tok.merge(sub_tok);
        Some(part)
    }

    /// The text between single quotes, after the opening `'`, up to and with
    /// the closing one: none for `''`, a token per line when it spans lines;
    /// and where the closing quote is. `None` when it is missing.
    fn single_quoted<'a, T>(&self, tok: &T) -> Option<(Vec<Token<'a>>, Span)>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let texts = std::iter::from_fn(|| {
            self.next_if_type_in(&sub_tok, Mode::SingleQuoted, TokenType::SqText)
        })
        .collect();
        let close = self.next_if_type_in(&sub_tok, Mode::SingleQuoted, TokenType::SQuote)?;

        tok.merge(sub_tok);
        Some((texts, close.span()))
    }

    /// A parameter expansion (§2.6.2), read in `mode` (the context: outside or
    /// inside double quotes, or in the word of another `${...}`):
    ///
    /// ```
    /// param_expansion ::= PARAM                                 $x $1 $?
    ///                   | '${' PARAM_NAME '}'
    ///                   | '${' '#' PARAM_NAME '}'                the length
    ///                   | '${' PARAM_NAME PARAM_OP param_word    up to the '}'
    ///                   ;
    /// ```
    ///
    /// `None` (a syntax error) for a `${` that doesn't name a parameter
    /// (`${}`, `${a b}`), has no `}`, or a bad operator.
    fn param_expansion<'a, T>(&self, tok: &T, mode: Mode) -> Option<ParamExpansion<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        if let Some(token) = self.next_if_type_in(&sub_tok, mode, TokenType::Param) {
            let param = Parameter::from_name(token.value.strip_prefix('$')?)?;
            tok.merge(sub_tok);
            return Some(ParamExpansion {
                param,
                braced: false,
                op: None,
                span: token.span(),
            });
        }

        let open = self.next_if_type_in(&sub_tok, mode, TokenType::ParamOpen)?;
        let open_span = open.span();
        let _open = self.enter(open_span, "`${`");
        let length = self
            .next_if_type_in(&sub_tok, Mode::ParamName, TokenType::ParamHash)
            .is_some();
        // From here on, a failure that is not the end of the input is a bad
        // substitution (the end of the input is incomplete, see `parse`).
        let bad = || {
            // A newline that ends the buffer is the end of the input too.
            let rest = sub_tok.clone();
            if self.next_if_type(&rest, TokenType::NewLine).is_some() && self.next_is_eof(&rest) {
                self.errors.borrow_mut().note_failure_at_end();
                return None;
            }
            self.errors.borrow_mut().note_bad_substitution(open_span);
            None
        };
        let Some(name) = self.next_if_type_in(&sub_tok, Mode::ParamName, TokenType::ParamName)
        else {
            return match self.peek_in(&sub_tok, Mode::ParamName) {
                Some(t) if t.t_type == TokenType::Eof => None,
                _ => bad(),
            };
        };
        let Some(param) = Parameter::from_name(name.value) else {
            return bad();
        };

        let next = match self.next_token_in(&sub_tok, Mode::ParamOp) {
            Some(next) => next,
            None => return bad(),
        };
        let op = match next.t_type {
            TokenType::CloseBrace if length => Some(ParamOp::Length),
            TokenType::CloseBrace => None,
            TokenType::ParamOp if !length => {
                let quoted = matches!(mode, Mode::DoubleQuoted | Mode::ParamWordDq | Mode::Heredoc);
                let word = self.param_word(&sub_tok, quoted)?;
                match ParamOp::new(next.value, word) {
                    Some(op) => Some(op),
                    None => return bad(),
                }
            }
            TokenType::Eof => return None,
            _ => return bad(),
        };

        // The `}`: `next` when there is no operator, else right after the
        // word (`param_word` reads up to it; an empty one is the place
        // before it).
        let end = match op.as_ref().and_then(ParamOp::operator) {
            Some((_, word)) => word.span.widen(0, 1),
            None => next.span(),
        };

        tok.merge(sub_tok);
        Some(ParamExpansion {
            param,
            braced: true,
            op,
            span: open.span().to(end),
        })
    }

    /// The word after the operator of a `${...}`, up to and with its `}`.
    /// `quoted` inside double quotes, where `'` is an ordinary character. It
    /// can be empty (`${x:-}`).
    fn param_word<'a, T>(&self, tok: &T, quoted: bool) -> Option<Word<'a>>
    where
        T: Tokenizer<'a>,
    {
        let mode = if quoted {
            Mode::ParamWordDq
        } else {
            Mode::ParamWord
        };
        let sub_tok = tok.clone();
        let mut parts = Vec::new();

        loop {
            let token = self.peek_in(&sub_tok, mode)?;
            let part = match token.t_type {
                TokenType::CloseBrace => {
                    let close = self.next_token_in(&sub_tok, mode)?;
                    tok.merge(sub_tok);
                    // An empty word is the place before the `}`.
                    let before = Span::new(close.source, close.start, close.start);
                    let span = Span::join(parts.iter().map(|part: &WordPart| Some(part.span())));
                    return Some(Word {
                        span: span.unwrap_or(before),
                        parts,
                    });
                }
                TokenType::Literal | TokenType::ParamDqText => {
                    WordPart::Literal(self.next_token_in(&sub_tok, mode)?)
                }
                TokenType::Param | TokenType::ParamOpen => {
                    WordPart::Param(self.param_expansion(&sub_tok, mode)?)
                }
                TokenType::Andopen => WordPart::CmdSub(self.cmdsub(&sub_tok)?),
                TokenType::Arith => WordPart::Arith(self.arithmetic(&sub_tok, mode)?),
                TokenType::Backquoted => WordPart::Backquoted(self.next_token_in(&sub_tok, mode)?),
                TokenType::SQuote => {
                    let quote = self.next_token_in(&sub_tok, mode)?;
                    let (texts, close) = self.single_quoted(&sub_tok)?;
                    WordPart::SingleQuoted {
                        texts,
                        span: quote.span().to(close),
                    }
                }
                TokenType::DQuote => {
                    let quote = self.next_token_in(&sub_tok, mode)?;
                    let (parts, close) = self.double_quoted(&sub_tok)?;
                    WordPart::DoubleQuoted {
                        parts,
                        span: quote.span().to(close),
                    }
                }
                // The end of the input: no `}`.
                _ => return None,
            };
            parts.push(part);
        }
    }

    /// The parts between double quotes, after the opening `"`, up to and with
    /// the closing one, and where the closing quote is. `None` when it is
    /// missing.
    fn double_quoted<'a, T>(&self, tok: &T) -> Option<(Vec<WordPart<'a>>, Span)>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();
        let mut parts = Vec::new();

        loop {
            let token = self.peek_in(&sub_tok, Mode::DoubleQuoted)?;
            let part = match token.t_type {
                TokenType::DQuote => {
                    let close = self.next_token_in(&sub_tok, Mode::DoubleQuoted)?;
                    tok.merge(sub_tok);
                    return Some((parts, close.span()));
                }
                TokenType::DqText => {
                    WordPart::Literal(self.next_token_in(&sub_tok, Mode::DoubleQuoted)?)
                }
                TokenType::Param | TokenType::ParamOpen => {
                    WordPart::Param(self.param_expansion(&sub_tok, Mode::DoubleQuoted)?)
                }
                TokenType::Backquoted => {
                    WordPart::Backquoted(self.next_token_in(&sub_tok, Mode::DoubleQuoted)?)
                }
                // `$(` is the same token in both modes, the content is parsed
                // outside quotes.
                TokenType::Andopen => WordPart::CmdSub(self.cmdsub(&sub_tok)?),
                TokenType::Arith => WordPart::Arith(self.arithmetic(&sub_tok, Mode::DoubleQuoted)?),
                _ => return None,
            };
            parts.push(part);
        }
    }

    /// The reserved word `expected` (`If`, `Then`, `Fi`... in the grammar): a
    /// word that is exactly its text, unquoted.
    fn reserved_word<'a, T>(&self, tok: &T, expected: ReservedWord) -> Option<Span>
    where
        T: Tokenizer<'a>,
    {
        self.expecting(tok, Mode::Normal, Some(Expected::Word(expected)), |tok| {
            let word = self.word(tok)?;
            (reserved(&word) == Some(expected)).then_some(word.span)
        })
    }

    /// The `ASSIGNMENT_WORD` terminal (rule 7b): a word whose first part is
    /// unquoted text with an `=` after a valid name, `name=value`. The rest of
    /// the word, from after the `=`, is the value.
    pub fn assignment_word<'a, T>(&self, tok: &T) -> Option<AssignmentWord<'a>>
    where
        T: Tokenizer<'a>,
    {
        let sub_tok = tok.clone();

        let word = self.word(&sub_tok)?;
        let span = word.span;
        let mut parts = word.parts.into_iter();

        let Some(WordPart::Literal(first)) = parts.next() else {
            return None;
        };
        if first.t_type != TokenType::Literal {
            return None;
        }

        // Otherwise it is an ordinary word (`=x`, `a-b=1`, `./x=1`, `X\=1`).
        let (key, value) = first.value.split_once('=')?;
        if !is_valid_name(key) {
            return None;
        }

        // The value starts after the `=`.
        let value_start = first.start + key.len() + 1;
        let mut value_parts = Vec::new();
        if !value.is_empty() {
            value_parts.push(WordPart::Literal(Token {
                value,
                start: value_start,
                ..first
            }));
        }
        value_parts.extend(parts);

        tok.merge(sub_tok);

        Some(AssignmentWord {
            key,
            value: Word {
                parts: value_parts,
                // After the `=` (the place after it for an empty value).
                span: Span::new(span.source, value_start, span.end),
            },
            span,
        })
    }

    // The reads of the tokenizer: every rule reads through these, which note
    // what the read says about the input (`ParseErrors::read`). The tokenizer
    // only lexes.

    fn next_token_in<'a, T>(&self, tok: &T, mode: Mode) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        let token = tok.next_token_in(mode);
        self.errors
            .borrow_mut()
            .read(token.as_ref(), mode, tok.take_ran_out());
        token
    }

    fn next_token<'a, T>(&self, tok: &T) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.next_token_in(tok, Mode::Normal)
    }

    fn peek_in<'a, T>(&self, tok: &T, mode: Mode) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.next_token_in(&tok.clone(), mode)
    }

    fn peek<'a, T>(&self, tok: &T) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.peek_in(tok, Mode::Normal)
    }

    fn next_is_eof<'a, T>(&self, tok: &T) -> bool
    where
        T: Tokenizer<'a>,
    {
        self.peek(tok)
            .is_some_and(|token| token.t_type == TokenType::Eof)
    }

    /// The next token when it is a `t_type`; otherwise the attempt fails
    /// there, looking for one.
    fn next_if_type_in<'a, T>(&self, tok: &T, mode: Mode, t_type: TokenType) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.expecting(tok, mode, Expected::token(t_type), |tok| {
            self.next_token_in(tok, mode)
                .filter(|token| token.t_type == t_type)
        })
    }

    fn next_if_type<'a, T>(&self, tok: &T, t_type: TokenType) -> Option<Token<'a>>
    where
        T: Tokenizer<'a>,
    {
        self.next_if_type_in(tok, Mode::Normal, t_type)
    }

    /// Run `attempt` on a copy of the tokenizer, taken when it succeeds. When
    /// it fails, the attempt failed at its first token (read in `mode`), where
    /// it looked for `what` (when it is worth saying).
    fn expecting<'a, T, R>(
        &self,
        tok: &T,
        mode: Mode,
        what: Option<Expected>,
        attempt: impl FnOnce(&T) -> Option<R>,
    ) -> Option<R>
    where
        T: Tokenizer<'a>,
    {
        let first = self.peek_in(tok, mode);

        let sub_tok = tok.clone();
        let Some(found) = attempt(&sub_tok) else {
            if let Some(first) = first {
                self.errors.borrow_mut().note_failure(&first, what);
            }
            return None;
        };

        tok.merge(sub_tok);
        Some(found)
    }

    /// The parser starts to read a construct that something must close (an
    /// `if`, a quote): `what` it is, opened at `at`, until the guard drops. A
    /// failure at the end of the input meanwhile says it is left open.
    fn enter(&self, at: Span, what: &'static str) -> Opened<'_> {
        ParseErrors::enter(&self.errors, at, what)
    }

    /// The parser found `word`, the token of a word of one unquoted literal,
    /// where a command name goes (`command`) or among the arguments of a
    /// command: when it looks for the aliases to substitute (§2.3.1), it
    /// notes it.
    fn alias_word(&self, word: &Token, command: bool) {
        if let Some(aliases) = &self.aliases {
            aliases.word(word.value, word.start, command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::UnbufferedTokenizer;

    #[test]
    fn valid_names() {
        for name in ["a", "_a1", "MY_VAR", "_", "é", "città", "ñ_2", "変数"] {
            assert!(is_valid_name(name), "{name}");
        }
        for name in ["", "1a", "a-b", "./x", "a b", "a=", "٣x", "x€"] {
            assert!(!is_valid_name(name), "{name}");
        }
    }

    /// The parameter expansion a word of one part is.
    fn expansion(input: &str) -> ParamExpansion<'_> {
        let tok = UnbufferedTokenizer::new(input);
        let word = SyntaxTree::new().word(&tok).expect(input);
        assert!(tok.next_is_eof(), "{input}: not all of it");

        let [WordPart::Param(expansion)] = word.parts.as_slice() else {
            panic!("{input}: {word:?}");
        };
        expansion.clone()
    }

    #[test]
    fn parameters() {
        use Parameter::*;

        for (input, param) in [
            ("$x", Name("x")),
            ("${città}", Name("città")),
            ("$1", Positional(1)),
            ("${10}", Positional(10)),
            ("$0", Special(super::Special::Zero)),
            ("${00}", Special(super::Special::Zero)),
            ("$@", Special(super::Special::At)),
            ("${#}", Special(super::Special::Hash)),
            ("$?", Special(super::Special::Question)),
            ("${-}", Special(super::Special::Hyphen)),
            ("$$", Special(super::Special::Dollar)),
            ("$!", Special(super::Special::Bang)),
            ("$*", Special(super::Special::Star)),
        ] {
            let expansion = expansion(input);
            assert_eq!(expansion.param, param, "{input}");
            assert!(expansion.op.is_none(), "{input}");
            assert_eq!(expansion.to_string(), input.replace("00", "0"), "{input}");
        }
    }

    #[test]
    fn operators_and_their_words() {
        let length = expansion("${#x}");
        assert!(matches!(length.op, Some(ParamOp::Length)));
        assert_eq!(length.param, Parameter::Name("x"));
        // `${##}` is the length of `$#`.
        assert_eq!(expansion("${##}").param, Parameter::Special(Special::Hash));

        for (input, op) in [
            ("${x-w}", "-"),
            ("${x:-w}", ":-"),
            ("${x=w}", "="),
            ("${x:=w}", ":="),
            ("${x?w}", "?"),
            ("${x:?}", ":?"),
            ("${x+w}", "+"),
            ("${x:+w}", ":+"),
            ("${x%w}", "%"),
            ("${x%%*.c}", "%%"),
            ("${x#w}", "#"),
            ("${x##*/}", "##"),
            ("${1:-a b}", ":-"),
        ] {
            let expansion = expansion(input);
            let (operator, _) = expansion.op.as_ref().unwrap().operator().unwrap();
            assert_eq!(operator, op, "{input}");
            assert_eq!(expansion.to_string(), input);
        }
    }

    /// The word inside the braces is parsed: what is inside quotes, `$(...)`
    /// or another `${...}` doesn't end it.
    #[test]
    fn the_word_of_an_operator_is_parsed() {
        for (input, parts) in [
            ("${TEST:-$(echo hello)}", 1),
            ("${x:-$(echo })}", 1),
            ("${x:-'}'}", 1),
            ("${x:-\"}\"}", 1),
            ("${x:-a\\}b}", 1),
            ("${a:-${b:-c}}", 1),
            ("${x:-a $y `z`}", 4),
            ("${x:-}", 0),
        ] {
            let expansion = expansion(input);
            let Some(ParamOp::Default { colon: true, word }) = &expansion.op else {
                panic!("{input}: {expansion:?}");
            };
            assert_eq!(word.parts.len(), parts, "{input}: {word:?}");
            assert_eq!(expansion.to_string(), input);
        }

        let Some(ParamOp::Default { word, .. }) = expansion("${TEST:-$(echo hello)}").op else {
            unreachable!();
        };
        assert!(matches!(word.parts.as_slice(), [WordPart::CmdSub(_)]));
    }

    /// Inside double quotes the word is too, but `'` is an ordinary character.
    #[test]
    fn the_word_inside_double_quotes() {
        let tok = UnbufferedTokenizer::new("\"${x:-'a'}${y:-\"b c\"}\"");
        let word = SyntaxTree::new().word(&tok).unwrap();
        assert!(tok.next_is_eof());

        let [WordPart::DoubleQuoted { parts: inner, .. }] = word.parts.as_slice() else {
            panic!("{word:?}");
        };
        let [WordPart::Param(first), WordPart::Param(second)] = inner.as_slice() else {
            panic!("{inner:?}");
        };
        let Some(ParamOp::Default { word: first, .. }) = &first.op else {
            panic!("{first:?}");
        };
        assert!(matches!(first.parts.as_slice(), [WordPart::Literal(t)] if t.value == "'a'"));
        let Some(ParamOp::Default { word: second, .. }) = &second.op else {
            panic!("{second:?}");
        };
        assert!(matches!(
            second.parts.as_slice(),
            [WordPart::DoubleQuoted { .. }]
        ));
    }

    #[test]
    fn a_bad_parameter_is_a_syntax_error() {
        for input in [
            "echo ${}",
            "echo \"a${}\"",
            "echo ${a b}",
            "echo ${x!y}",
            "echo ${#x:-y}",
            "echo ${x:%y}",
            "echo ${x:-a",
            "echo ${x",
            "echo ${99999999999999999999999}",
            "if false; then echo ${x:-$(}; fi",
        ] {
            assert!(!parses(input), "{input}");
        }
        assert!(parses("if false; then echo ${x:-y}; fi"));
    }

    #[test]
    fn assignment_word_needs_a_valid_name() {
        let tok = UnbufferedTokenizer::new("MY_VAR=a\\ b");
        let word = SyntaxTree::new().assignment_word(&tok).unwrap();
        assert_eq!(word.key, "MY_VAR");
        assert_eq!(word.value.to_string(), "a\\ b");

        for input in ["=x", "'X'=1", "X\\=1", "a-b=1", "$X=1"] {
            let tok = UnbufferedTokenizer::new(input);
            assert!(SyntaxTree::new().assignment_word(&tok).is_none(), "{input}");
        }
    }

    #[test]
    fn the_value_of_an_assignment_is_a_word() {
        for (input, value, parts) in [
            ("X=a'b c'", "a'b c'", 2),
            ("X=$(c)", "$(c)", 1),
            ("X=\"$y\"z", "\"$y\"z", 2),
            ("X=", "", 0),
        ] {
            let tok = UnbufferedTokenizer::new(input);
            let word = SyntaxTree::new().assignment_word(&tok).expect(input);
            assert_eq!(word.key, "X");
            assert_eq!(word.value.to_string(), value, "{input}");
            assert_eq!(word.value.parts.len(), parts, "{input}");
        }
    }

    #[test]
    fn glued_parts_make_one_word() {
        let tok = UnbufferedTokenizer::new("a'b'\"c $d\"$(e)f g");
        let word = SyntaxTree::new().word(&tok).unwrap();

        assert_eq!(word.to_string(), "a'b'\"c $d\"$(e)f");
        assert!(matches!(
            word.parts.as_slice(),
            [
                WordPart::Literal(_),
                WordPart::SingleQuoted { .. },
                WordPart::DoubleQuoted { parts: inner, .. },
                WordPart::CmdSub(_),
                WordPart::Literal(_),
            ] if inner.len() == 2
        ));
        assert_eq!(SyntaxTree::new().word(&tok).unwrap().to_string(), "g");
    }

    #[test]
    fn an_unterminated_quote_is_not_a_word() {
        for input in ["'abc", "\"abc", "a\"b"] {
            let tok = UnbufferedTokenizer::new(input);
            let word = SyntaxTree::new().word(&tok);
            assert!(word.is_none_or(|w| w.to_string() != input), "{input}");
        }
    }

    #[test]
    fn a_quoted_word_spans_lines() {
        let lines = vec![
            "echo 'a\n".to_string(),
            "b'\"c\n".to_string(),
            "d\"\n".to_string(),
        ];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).unwrap();
        assert!(tok.next_is_eof());

        let [command @ List::SequentialList(_)] = program.child.commands.as_slice() else {
            panic!("one command expected");
        };
        assert_eq!(command.to_string(), "echo 'a\nb'\"c\nd\"");
    }

    #[test]
    fn dup_targets_are_words() {
        let tok = UnbufferedTokenizer::new("2>&$(n) <&- 3>&foo");
        let redirects: Vec<_> =
            std::iter::from_fn(|| SyntaxTree::new().io_redirect(&tok)).collect();

        assert!(matches!(
            redirects.as_slice(),
            [
                Redirect::Dup(DupRedirect {
                    fd: 2,
                    output: true,
                    ..
                }),
                Redirect::Dup(DupRedirect {
                    fd: 0,
                    output: false,
                    ..
                }),
                Redirect::Dup(DupRedirect {
                    fd: 3,
                    output: true,
                    ..
                }),
            ]
        ));
        let targets: Vec<_> = redirects.iter().map(ToString::to_string).collect();
        assert_eq!(targets, ["2>&$(n)", "<&-", "3>&foo"]);
    }

    #[test]
    fn a_final_semicolon_is_not_async() {
        let lines = vec!["a;\n".to_string(), "b &\n".to_string()];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).unwrap();

        assert!(matches!(
            program.child.commands.as_slice(),
            [List::SequentialList(_), List::AsyncList(_)]
        ));
    }

    /// Parse a whole program and print it back.
    fn reprint(input: &str) -> String {
        let lines = vec![format!("{input}\n")];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).expect(input);
        assert!(tok.next_is_eof(), "{input}: not fully parsed");

        let commands: Vec<String> = program
            .child
            .commands
            .iter()
            .map(ToString::to_string)
            .collect();
        commands.join("\n")
    }

    #[test]
    fn commands_print_back_as_shell_code() {
        for input in [
            "sleep 10",
            "a | b",
            "! a | b",
            "a && b || c",
            "(a; b) >f",
            "x=1 cmd 2>&1",
            "echo $(ls) $HOME 'q w' a\\ b",
            "echo a'b'\"c $d\"$(e) `f` ${g}h ''",
            "X='a b' Y=$(c) cmd >'f g' 2>&$(n)",
            "echo * ? [x] { } € !x a#b",
            "a; b &",
            "a & b",
            "a <in >>out 3<>rw <&3 4>&- 2>err",
            "x=1 y=2",
        ] {
            assert_eq!(reprint(input), input);
        }
    }

    #[test]
    fn if_clauses_print_back() {
        for input in [
            "if a; then b; fi",
            "if a; then b; elif c; then d; else e; fi >f",
            "if if a; then b; fi; then c; fi",
            "if a & then b & fi",
            "if a; then b; fi | if c; then d; fi && e",
        ] {
            assert_eq!(reprint(input), input);
        }

        let lines = vec![
            "if a\n".to_string(),
            "then\n".to_string(),
            "  b; c\n".to_string(),
            "else d\n".to_string(),
            "fi\n".to_string(),
        ];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).unwrap();
        assert!(tok.next_is_eof());
        assert_eq!(
            program.child.commands[0].to_string(),
            "if a; then b; c; else d; fi"
        );
    }

    #[test]
    fn elif_is_an_else_part_with_its_own_else_part() {
        let tok = UnbufferedTokenizer::new("if a; then b; elif c; then d; else e; fi");
        let Some(Command::Compound {
            command: CompoundCommand::If(clause),
            ..
        }) = SyntaxTree::new().command(&tok)
        else {
            panic!("an if expected");
        };

        let Some(ElsePart::Elif(elif)) = clause.else_part.as_deref() else {
            panic!("an elif expected");
        };
        assert_eq!(elif.condition.to_string(), "c");
        assert_eq!(elif.body.to_string(), "d");
        assert!(matches!(
            elif.else_part.as_deref(),
            Some(ElsePart::Else(ElseClause { body, .. })) if body.to_string() == "e"
        ));
    }

    #[test]
    fn for_clauses_print_back() {
        for input in [
            "for x in a b; do c; done",
            "for x; do c; done",
            "for x in; do c; done",
            "for x in a; do for y in b; do c; done; done",
            "for x in a; do b & done >f",
            "for x in $(ls) \"a b\" ${y}; do echo $x; done | cat && d",
            // Rule 5 asks for a name, a reserved word is one; rule 6 only
            // applies to the third word.
            "for do in a; do b; done",
            "for x in in do; do b; done",
        ] {
            assert_eq!(reprint(input), input);
        }
        assert_eq!(reprint("for x do c; done"), "for x; do c; done");

        for (lines, printed) in [
            (
                &["for x\n", "in a b\n", "do\n", "  c\n", "done\n"][..],
                "for x in a b; do c; done",
            ),
            (&["for x\n", "do c\n", "done\n"][..], "for x; do c; done"),
        ] {
            let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
            let text = lines.concat();
            let tok = crate::tokenizer::BufTokenizer::from_text(&text);
            let program = SyntaxTree::new().program(&tok).unwrap();
            assert!(tok.next_is_eof(), "{printed}");
            assert_eq!(program.child.commands[0].to_string(), printed);
        }
    }

    /// The `for` clause `input` is.
    fn for_clause(input: &str) -> ForClause<'_> {
        let tok = UnbufferedTokenizer::new(input);
        let Some(Command::Compound {
            command: CompoundCommand::For(clause),
            ..
        }) = SyntaxTree::new().command(&tok)
        else {
            panic!("{input}: a for expected");
        };
        assert!(tok.next_is_eof(), "{input}: not all of it");
        clause
    }

    #[test]
    fn for_clause_word_lists() {
        let clause = for_clause("for x; do a; b; done");
        assert_eq!(clause.name, "x");
        assert!(clause.wordlist.is_none());
        assert_eq!(clause.body.to_string(), "a; b");

        let clause = for_clause("for x in; do a; done");
        assert!(clause.wordlist.is_some_and(|words| words.is_empty()));

        let clause = for_clause("for città in a 'b c'; do a; done");
        assert_eq!(clause.name, "città");
        let words: Vec<String> = clause
            .wordlist
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(words, ["a", "'b c'"]);
    }

    #[test]
    fn bad_for_clauses() {
        for input in [
            "for; do a; done",
            "for 1x in a; do b; done",
            "for 'x' in a; do b; done",
            "for a\"b\" in c; do d; done",
            "for x in a; do done",
            "for x in a & do b; done",
            // `do b` are words of the list: the `do` is missing.
            "for x in a do b; done",
            "for x in a; b; done",
            "for x in a; do b",
            "for x in a; do b; done done",
        ] {
            assert!(!parses(input), "{input}");
        }
    }

    #[test]
    fn case_clauses_print_back() {
        for input in [
            "case x in esac",
            "case x in a) b;; esac",
            "case $1 in a|b) c; d;; *) e;; esac",
            "case x in a) ;; esac",
            "case x in a) b &;; esac",
            "case x in \"a b\") c;; 'd'|$e) f;; esac",
            // Any word: rule 4 only makes `esac` special.
            "case in in in) a;; esac",
            "case x in if) a;; esac",
            "case x in a) case y in b) c;; esac;; esac",
            "case x in a) b;; esac >f | c",
            // The `(` is needed for `esac` to be a pattern.
            "case esac in (esac) a;; esac",
            "case esac in a|esac) b;; esac",
        ] {
            assert_eq!(reprint(input), input);
        }

        for (input, printed) in [
            ("case x in (a|b) c;; esac", "case x in a|b) c;; esac"),
            ("case x in a) b; esac", "case x in a) b;; esac"),
            ("case x in a) esac", "case x in a) ;; esac"),
        ] {
            assert_eq!(reprint(input), printed);
        }

        let lines: Vec<String> = [
            "case $x\n",
            "in\n",
            "  a)\n",
            "    b\n",
            "    ;;\n",
            "  *) c;;\n",
            "esac\n",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).unwrap();
        assert!(tok.next_is_eof());
        assert_eq!(
            program.child.commands[0].to_string(),
            "case $x in a) b;; *) c;; esac"
        );
    }

    #[test]
    fn case_items() {
        let tok = UnbufferedTokenizer::new("case w in a|b) c;; d) ;; esac");
        let Some(Command::Compound {
            command: CompoundCommand::Case(clause),
            ..
        }) = SyntaxTree::new().command(&tok)
        else {
            panic!("a case expected");
        };
        assert!(tok.next_is_eof());

        assert_eq!(clause.word.to_string(), "w");
        let [first, second] = clause.items.as_slice() else {
            panic!("two items expected: {:?}", clause.items);
        };
        let patterns: Vec<String> = first.patterns.iter().map(ToString::to_string).collect();
        assert_eq!(patterns, ["a", "b"]);
        assert_eq!(
            first.body.as_ref().map(ToString::to_string).as_deref(),
            Some("c")
        );
        assert!(second.body.is_none());
    }

    #[test]
    fn bad_case_clauses() {
        for input in [
            // Rule 4: a bare `esac` ends the case.
            "case x in esac) a;; esac",
            "case x in ) a;; esac",
            "case x in a) b;; ;; esac",
            "case x; in a) ;; esac",
            // `esac` is an argument of `d`.
            "case x in a) b;; c) d esac",
            "case x in a) b; esac esac",
            "case x in a b) c;; esac",
            "case in a) b;; esac",
            "case x in a) b",
            "case x in",
        ] {
            assert!(!parses(input), "{input}");
        }
    }

    #[test]
    fn while_and_until_print_back() {
        for input in [
            "while a; do b; done",
            "until a; do b; done",
            "while a; b; do c; d; done",
            "while a & do b & done",
            "while while a; do b; done; do c; done",
            "until a; do for x in y; do b; done; done >f",
            "while a; do b; done | until c; do d; done && e",
            "while a; do b; done &",
        ] {
            assert_eq!(reprint(input), input);
        }

        let lines: Vec<String> = ["while a\n", "do\n", "  b\n", "done\n"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let program = SyntaxTree::new().program(&tok).unwrap();
        assert!(tok.next_is_eof());
        assert_eq!(program.child.commands[0].to_string(), "while a; do b; done");
    }

    #[test]
    fn while_and_until_parts() {
        let tok = UnbufferedTokenizer::new("while a; b; do c; done");
        let Some(Command::Compound {
            command: CompoundCommand::While(clause),
            ..
        }) = SyntaxTree::new().command(&tok)
        else {
            panic!("a while expected");
        };
        assert_eq!(clause.condition.to_string(), "a; b");
        assert_eq!(clause.body.to_string(), "c");

        let tok = UnbufferedTokenizer::new("until x; do y; done");
        let Some(Command::Compound {
            command: CompoundCommand::Until(clause),
            ..
        }) = SyntaxTree::new().command(&tok)
        else {
            panic!("an until expected");
        };
        assert_eq!(clause.condition.to_string(), "x");
        assert_eq!(clause.body.to_string(), "y");
    }

    #[test]
    fn bad_while_and_until() {
        for input in [
            "while; do a; done",
            "until; do a; done",
            "while a; do done",
            // `do b` are arguments of `a`: the `do` is missing.
            "while a do b; done",
            "while a; b; done",
            "until a; do b",
            "while a; do b; done done",
        ] {
            assert!(!parses(input), "{input}");
        }
    }

    /// The whole input is one program.
    fn parses(input: &str) -> bool {
        let lines = vec![format!("{input}\n")];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        SyntaxTree::new().program(&tok).is_some() && tok.next_is_eof()
    }

    #[test]
    fn reserved_words_are_not_command_names() {
        for input in [
            "then x",
            "fi",
            "a; fi",
            "if a; then b",
            "if a; b; fi",
            "if; then a; fi",
            "if a; then; fi",
            "if a; then b; else; fi",
            "if a; then b; fi fi",
        ] {
            assert!(!parses(input), "{input}");
        }
    }

    #[test]
    fn reserved_words_only_unquoted_and_whole() {
        for input in [
            "echo if then fi",
            "'if' x",
            "\\fi",
            "X=1 if",
            "iffy",
            "fi'x'",
            "echo for in do done",
            "echo while until",
            "echo case in esac",
        ] {
            let tok = UnbufferedTokenizer::new(input);
            assert!(
                matches!(
                    SyntaxTree::new().command(&tok),
                    Some(Command::UnsubCommand(_))
                ),
                "{input}"
            );
            assert!(tok.next_is_eof(), "{input}");
        }
    }

    #[test]
    fn blanks_are_normalized() {
        assert_eq!(reprint("a   |b"), "a | b");
        assert_eq!(reprint("a\tb # comment"), "a b");
        assert_eq!(reprint("0<in 1>out"), "<in >out");
    }

    #[test]
    fn brace_groups_are_printed_back() {
        assert_eq!(reprint("{ a;b ; }"), "{ a; b; }");
        assert_eq!(reprint("{ a & }"), "{ a & }");
        assert_eq!(reprint("{\n a\n b\n} >out"), "{ a; b; } >out");
        assert_eq!(reprint("{ { a; }; } | b"), "{ { a; }; } | b");
    }

    #[test]
    fn a_brace_group_needs_its_separator() {
        assert!(parses("{ a; }"));
        assert!(parses("{ a\n}"));
        assert!(parses("echo }"));
        assert!(!parses("{ a }"));
        assert!(!parses("{ }"));
        assert!(!parses("{; }"));
        assert!(!parses("{a; }"));
    }

    #[test]
    fn functions_are_parsed_and_printed_back() {
        assert_eq!(reprint("f(){ a; }"), "f() { a; }");
        assert_eq!(reprint("f ( )\n\n( a ) >x <y"), "f() (a) >x <y");
        assert_eq!(reprint("f() if a; then b; fi"), "f() if a; then b; fi");
        assert!(parses("f() { a; } | b"));
    }

    #[test]
    fn a_function_needs_a_name_and_a_compound_command() {
        for input in [
            "1a() { a; }",
            "if() { a; }",
            "'f'() { a; }",
            "f\\() { a; }",
            "export() { a; }",
            "f() a",
            "f() ",
            "f(a) { b; }",
            "X=1 f() { a; }",
        ] {
            assert!(!parses(input), "{input}");
        }
        // Not a definition: the `()` after arguments.
        assert!(!parses("echo f() { a; }"));
    }

    #[test]
    fn the_body_text_parses_again() {
        let lines = vec!["f() { a; b & } >x 2>&1\n".to_string()];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        let Some(Command::Function(definition)) = SyntaxTree::new().command(&tok) else {
            panic!("not a function");
        };

        let text = definition.body_text();
        assert_eq!(text, "{ a; b & } >x 2>&1");
        assert!(parses(&text));
    }

    /// The first command of `text`.
    fn first_command(text: &str) -> Option<Command<'_>> {
        let tok = crate::tokenizer::BufTokenizer::from_text(text);
        SyntaxTree::new().command(&tok)
    }

    #[test]
    fn a_here_document_takes_the_lines_after_its_own() {
        let lines: Vec<String> = [
            "cat <<-'E' >out
",
            "	a $x
",
            "	E
",
            "next
",
        ]
        .map(String::from)
        .to_vec();
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);

        let Some(Command::UnsubCommand(command)) = SyntaxTree::new().command(&tok) else {
            panic!("not a simple command");
        };
        let Redirect::Here(here) = &command.redirections[0] else {
            panic!("not a here-document");
        };
        assert_eq!((here.fd, here.strip_tabs, here.quoted), (0, true, true));
        assert_eq!(here.delimiter, "E");
        assert_eq!(here.body, "a $x\n");
        assert_eq!(command.to_string(), "cat <<-'E' >out");

        // The tokenizer goes from the operator's line to the line after the body.
        SyntaxTree::new().newline_list(&tok);
        assert_eq!(tok.next_token().map(|t| t.value), Some("next"));
    }

    #[test]
    fn a_here_document_without_its_delimiter_is_incomplete() {
        let lines = vec![
            "cat <<EOF
"
            .to_string(),
            "body
"
            .to_string(),
        ];
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        assert!(matches!(
            SyntaxTree::new().parse(&tok).map(drop),
            Err(ParseError::Incomplete(_))
        ));

        // At the end of the input it ends there.
        let text = lines.concat();
        let lines = crate::lines::Lines::new(&text).final_input(true);
        let tok = crate::tokenizer::BufTokenizer::from_lines(lines);
        assert!(SyntaxTree::new().parse(&tok).is_ok());
    }

    /// How `parse` sorts the input that doesn't parse.
    fn parse_error(input: &str) -> ParseError {
        let tok = crate::tokenizer::BufTokenizer::from_text(input);
        SyntaxTree::new().parse(&tok).map(drop).unwrap_err()
    }

    #[test]
    fn the_end_of_an_arithmetic_body_is_not_the_end_of_the_input() {
        // The body of `$((...))` is parsed on its own up to its end: that
        // doesn't make the `)` after it an incomplete input.
        assert!(matches!(
            parse_error("echo $((1 + 2)) )\n"),
            ParseError::Unexpected(Some(failure)) if failure.text == ")"
        ));
        assert!(matches!(
            parse_error("echo $((1 + 2)) |\n"),
            ParseError::Incomplete(_)
        ));
    }

    #[test]
    fn the_furthest_failure_is_the_error() {
        let ParseError::Unexpected(Some(failure)) = parse_error("if true; then fi\n") else {
            panic!("not unexpected");
        };
        assert_eq!(failure.text, "fi");
        assert!(failure.expected.contains(&Expected::Command));

        // At the end: the innermost construct still open.
        let ParseError::Incomplete(Some(failure)) = parse_error("if true; then (echo\n") else {
            panic!("not incomplete");
        };
        assert_eq!(failure.open.map(|(_, what)| what), Some("`(`"));
    }

    #[test]
    fn the_delimiter_loses_its_quotes() {
        for (input, delimiter, quoted) in [
            ("<<EOF", "EOF", false),
            ("<<'E O'", "E O", true),
            ("<<\\EOF", "EOF", true),
            ("<<E\"O\"F", "EOF", true),
            ("<<$x", "$x", false),
        ] {
            let text = format!("cat {input}\n{delimiter}\n");
            let Some(Command::UnsubCommand(command)) = first_command(&text) else {
                panic!("{input}");
            };
            let Redirect::Here(here) = &command.redirections[0] else {
                panic!("{input}");
            };
            assert_eq!((here.delimiter.as_str(), here.quoted), (delimiter, quoted));
        }
    }

    #[test]
    fn the_body_text_keeps_the_here_documents() {
        let lines: Vec<String> = [
            "f() { cat <<A; cat <<-'B'; } >x\n",
            "one\n",
            "A\n",
            "\ttwo\n",
            "B\n",
        ]
        .map(String::from)
        .to_vec();
        let text = lines.concat();
        let Some(Command::Function(definition)) = first_command(&text) else {
            panic!("not a function");
        };

        let text = definition.body_text();
        assert_eq!(text, "{ cat <<A; cat <<-'B'; } >x\none\nA\ntwo\nB\n");
        // Printed as a command, only the line.
        assert_eq!(definition.to_string(), "f() { cat <<A; cat <<-'B'; } >x");

        let lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
        let text = lines.concat();
        let tok = crate::tokenizer::BufTokenizer::from_text(&text);
        assert!(SyntaxTree::new().parse(&tok).is_ok());
    }

    /// The text of `input` a node's span covers.
    fn spanned<'t>(input: &'t str, node: &impl Spanned) -> &'t str {
        &input[node.span().range()]
    }

    #[test]
    fn words_span_their_quotes() {
        for input in [
            "''",
            "\"\"",
            "a\"b\"'c'",
            "${x:-}",
            "${x:-'a b'}",
            "$(a b)",
            "$((1 + 2))",
        ] {
            let tok = UnbufferedTokenizer::new(input);
            let word = SyntaxTree::new().word(&tok).expect(input);
            assert_eq!(spanned(input, &word), input);
        }

        // The empty word of `${x:-}` is the place before the `}`.
        let input = "${x:-}";
        let Some(ParamOp::Default { word, .. }) = expansion(input).op else {
            panic!("{input}");
        };
        assert_eq!(word.span.range(), 5..5);
    }

    #[test]
    fn the_span_of_a_quote_spans_lines() {
        let input = "'a\nb'";
        let tok = crate::tokenizer::BufTokenizer::from_text(input);
        let word = SyntaxTree::new().word(&tok).unwrap();

        assert_eq!(spanned(input, &word), input);
    }

    #[test]
    fn redirections_span_their_fd_and_word() {
        for (input, whole, word) in [
            ("<''", "<''", "''"),
            ("2>f", "2>f", "f"),
            (">>'a b'", ">>'a b'", "'a b'"),
            ("3<&0", "3<&0", "0"),
            (">&-", ">&-", "-"),
            // Not the body.
            ("<<E\nE\n", "<<E", "E"),
        ] {
            let tok = crate::tokenizer::BufTokenizer::from_text(input);
            let redirect = SyntaxTree::new().io_redirect(&tok).expect(input);
            assert_eq!(spanned(input, &redirect), whole);
            assert_eq!(spanned(input, redirect.word()), word);
        }
    }

    #[test]
    fn assignments_span_the_name_and_the_value() {
        for (input, value) in [("x=1", "1"), ("x=a'b'$c", "a'b'$c"), ("x=", "")] {
            let tok = UnbufferedTokenizer::new(input);
            let assignment = SyntaxTree::new().assignment_word(&tok).expect(input);

            assert_eq!(spanned(input, &assignment), input);
            assert_eq!(spanned(input, &assignment.value), value);
        }
    }

    /// The command at the start of `input`.
    fn command(input: &str) -> Command<'_> {
        let tok = crate::tokenizer::BufTokenizer::from_text(input);
        SyntaxTree::new().command(&tok).expect(input)
    }

    #[test]
    fn commands_span_from_their_first_word_to_their_last() {
        for (input, expected) in [
            ("echo a b; c", "echo a b"),
            ("x=1 2>e cmd a >o; c", "x=1 2>e cmd a >o"),
            ("x=1 >o; c", "x=1 >o"),
            ("{ a; } >o 2>e; c", "{ a; } >o 2>e"),
            ("(a; b)", "(a; b)"),
            ("for i in a b; do c; done; d", "for i in a b; do c; done"),
            ("for i do c; done", "for i do c; done"),
            (
                "case a in x) b;; (y|z) c; esac",
                "case a in x) b;; (y|z) c; esac",
            ),
            ("if a; then b; fi", "if a; then b; fi"),
            ("if a\nthen\n  b\nfi\nc", "if a\nthen\n  b\nfi"),
            ("while a; do b; done", "while a; do b; done"),
            ("until a; do b; done", "until a; do b; done"),
            ("f() { a; } >o; g", "f() { a; } >o"),
            ("f()\n(a)", "f()\n(a)"),
        ] {
            assert_eq!(spanned(input, &command(input)), expected, "{input:?}");
        }
    }

    #[test]
    fn the_parts_of_compound_commands_have_their_span() {
        let input = "for name in a; do b; done";
        let Command::Compound {
            command: CompoundCommand::For(clause),
            ..
        } = command(input)
        else {
            panic!("{input}");
        };
        assert_eq!(&input[clause.name_span.range()], "name");

        let input = "case a in x) b;; (y|z) c; esac";
        let Command::Compound {
            command: CompoundCommand::Case(clause),
            ..
        } = command(input)
        else {
            panic!("{input}");
        };
        let items: Vec<_> = clause
            .items
            .iter()
            .map(|item| spanned(input, item))
            .collect();
        assert_eq!(items, ["x) b;;", "(y|z) c"]);

        let input = "case a in x) ;; y) esac";
        let Command::Compound {
            command: CompoundCommand::Case(clause),
            ..
        } = command(input)
        else {
            panic!("{input}");
        };
        let items: Vec<_> = clause
            .items
            .iter()
            .map(|item| spanned(input, item))
            .collect();
        assert_eq!(items, ["x) ;;", "y)"]);

        let input = "if a; then b; elif c; then d; else e; fi";
        let Command::Compound {
            command: CompoundCommand::If(clause),
            ..
        } = command(input)
        else {
            panic!("{input}");
        };
        let elif = clause.else_part.as_deref().unwrap();
        assert_eq!(spanned(input, elif), "elif c; then d; else e");
        let ElsePart::Elif(ElifClause {
            else_part: Some(other),
            ..
        }) = elif
        else {
            panic!("{elif:?}");
        };
        assert_eq!(spanned(input, other.as_ref()), "else e");
    }

    /// The program `input` is.
    fn program(input: &str) -> ThisProgram<'_> {
        let tok = crate::tokenizer::BufTokenizer::from_text(input);
        SyntaxTree::new().program(&tok).expect(input)
    }

    #[test]
    fn lists_span_their_commands_and_the_ampersand() {
        for (input, expected) in [
            ("a", "a"),
            ("! a | b", "! a | b"),
            ("a && b || c", "a && b || c"),
            ("a; b", "a; b"),
            ("a; b;", "a; b"),
            ("a; b &", "a; b &"),
            ("a & b", "a & b"),
            ("\n\na\nb &\n\n", "a\nb &"),
            ("a |\n b", "a |\n b"),
        ] {
            assert_eq!(spanned(input, &program(input)), expected, "{input:?}");
        }
    }

    #[test]
    fn the_parts_of_lists_have_their_span() {
        let input = "a & ! b | c && d";
        let program = program(input);
        let [List::SequentialList(list)] = program.child.commands.as_slice() else {
            panic!("{program:?}");
        };
        assert_eq!(spanned(input, list.left.as_deref().unwrap()), "a &");

        let OpList::AndList(and) = list.right.as_ref() else {
            panic!("{list:?}");
        };
        assert_eq!(spanned(input, and), "! b | c && d");
        assert_eq!(spanned(input, and.left.as_ref()), "! b | c");
        assert_eq!(spanned(input, and.right.as_ref()), "d");
    }

    #[test]
    fn an_empty_program_is_where_the_input_ends() {
        for input in ["", "\n\n", "  # comment\n"] {
            let program = program(input);
            assert!(program.child.commands.is_empty());
            assert_eq!(program.span.start, program.span.end, "{input:?}");
            assert!(program.span.end <= input.len(), "{input:?}");
        }
    }
}
