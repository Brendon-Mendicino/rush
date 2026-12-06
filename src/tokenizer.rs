use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::LazyLock,
};

use regex::Regex;

use crate::{
    alias::Aliases,
    lines::Lines,
    source::{SourceId, Span},
};

/// The kinds of tokens. Most are the operators of POSIX §2.3/§2.10.1; a word is
/// not one token but a run of glued parts (`Literal`, the quotes and their text,
/// `Param`, `Andopen`…`CloseRound`, `Backquoted`), which the parser joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    /// Unquoted text of a word: `\x` escapes `x`.
    Literal,
    /// Text between single quotes, taken as it is.
    SqText,
    /// Text between double quotes: `\` escapes only `$` `` ` `` `"` `\` and
    /// newline.
    DqText,
    /// Text of the word of a `${...}` inside double quotes: as `DqText`, and
    /// `\}` escapes the brace too (dash and bash drop that backslash).
    ParamDqText,
    /// `$name`, `$1`, `$?`...: a parameter without braces, complete in itself.
    Param,
    /// `${`: a parameter expansion, which the parser reads up to its `}`
    /// (`ParamName`, then `ParamOp` and a word): the braces can hold quotes,
    /// `$(...)` and other `${...}`.
    ParamOpen,
    /// `#` right after `${`, before a parameter: its length (`${#x}`).
    ParamHash,
    /// The parameter inside `${...}`: a name, digits, or a special parameter.
    ParamName,
    /// The operator after the parameter: `:-` `-` `:=` `=` `:?` `?` `:+` `+`
    /// `%` `%%` `#` `##`.
    ParamOp,
    /// `}`, closing a `${`.
    CloseBrace,
    /// `'`, opening or closing a single-quoted part.
    SQuote,
    /// `"`, opening or closing a double-quoted part.
    DQuote,
    /// `` `...` ``: a command substitution, the old way.
    Backquoted,
    /// `$((expression))`, the whole of it on one line, delimiters included:
    /// an arithmetic expansion (§2.6.4). Only when the `$((` has a matching
    /// `))`; otherwise it is an `Andopen` and an `OpenRound` (`$( (cmd) )`).
    Arith,
    /// Text of the body of a here-document: `\` escapes only `$`, `` ` ``, `\`
    /// and newline (`"` is an ordinary character).
    HereText,
    NewLine,
    Semicolon,
    Dsemi,
    Andper,
    AndAnd,
    OrOr,
    Bang,
    Pipe,
    IoNumber,
    Less,
    Great,
    Dless,
    Dgreat,
    Lessand,
    Greatand,
    Lessgreat,
    Dlessdash,
    Clobber,
    OpenRound,
    CloseRound,
    Andopen,
    LineContinuation,
    Eof,
}

/// Which token rules apply: inside quotes most characters lose their meaning,
/// and inside `${...}` the parser asks for each piece in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    SingleQuoted,
    DoubleQuoted,
    /// Right after `${`: `ParamHash`, `ParamName`, or `CloseBrace`.
    ParamName,
    /// After the parameter of a `${`: `ParamOp` or `CloseBrace`.
    ParamOp,
    /// The word after the operator, outside double quotes, up to the `}`: like
    /// `Normal`, but blanks are part of it and only `}` ends it.
    ParamWord,
    /// The same inside double quotes (`"${x:-...}"`): `'` is an ordinary
    /// character there, and `\` escapes like between double quotes.
    ParamWordDq,
    /// The body of a here-document without a quoted delimiter (§2.7.4): like
    /// `DoubleQuoted`, but `"` is text and nothing ends it but the end of the
    /// input (the body's own lines).
    Heredoc,
}

#[derive(Debug, Clone)]
pub struct Token<'a> {
    pub t_type: TokenType,
    /// Slice of the token over the original string
    pub value: &'a str,
    /// The text the token is in.
    pub source: SourceId,
    /// Where the token starts in its text: an offset in all the lines of the
    /// input, one after the other, not in its line.
    pub start: usize,
    /// `start` + the length of the token.
    pub end: usize,
    /// Right after the previous token, with no blank between them on the same
    /// line: the parts of one word are glued (`a'b'$(c)`).
    pub glued: bool,
}

#[derive(Debug)]
pub struct Specification {
    regex: Regex,
    spec_type: TokenType,
}

/// How far the text starting at a `$((` or a backquote goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scan {
    /// The construct is this long.
    Found(usize),
    /// It is not one (`$((echo a) | cat)` is not an arithmetic expansion).
    No,
    /// The input ended before it did: with more input it could be one.
    RanOut,
}

/// The tokenizer of one line of the input. It sees the rest of the input too
/// (`whole`), because an arithmetic expansion and a backquoted command can
/// span lines: such a token is a slice over several lines, and the tokenizer
/// reports (`overflow`) how far past its line it went, for the one that owns
/// the lines (`BufTokenizer`) to go on from there.
#[derive(Debug, Clone)]
pub struct UnbufferedTokenizer<'a> {
    /// From the start of the current line to the end of the input.
    whole: &'a str,
    /// The current line, `whole` up to its newline: to look behind the
    /// current token (comments).
    line: &'a str,
    /// What is left of the line.
    input: Cell<&'a str>,
    /// Where the tokenizer is in `line`.
    string_offset: Cell<usize>,
    /// The text the line is in, and where the line starts in it: a token's
    /// offsets are in the whole text.
    source: SourceId,
    line_offset: usize,
    /// Bytes of the last token that were past the end of the line.
    overflow: Cell<usize>,
    /// Where a `#` doesn't start a comment although it follows an operator
    /// character: right after the `)` that ends a `$(...)` or `$((...))`,
    /// which is part of a word (`$(a)#b`).
    no_comment_at: Cell<Option<usize>>,
    /// A `$((` or a backquote ran into the end of the input.
    ran_out: Cell<bool>,
}

#[derive(Debug, Clone)]
struct TokState<'a> {
    lines: Rc<Lines<'a>>,
    /// The line after the current one.
    next: usize,
    inner_tokenizer: UnbufferedTokenizer<'a>,
    /// The lines from `next` on that are here-document bodies of the current
    /// line (§2.7.4: the body starts after the next newline): the tokenizer
    /// skips them when it goes to the next line.
    here_lines: usize,
}

/// What the parser's attempts leave behind for the one that reports the error:
/// the clones of a `BufTokenizer` (made to backtrack) all share it.
#[derive(Debug, Default)]
struct ParseTrace {
    /// Some attempt asked for a token after the last one of the input.
    reached_end: Cell<bool>,
    /// Some `${...}` is malformed (not just unfinished).
    bad_substitution: Cell<Option<Span>>,
    /// The alias substitution this parse is looking for (see `alias`).
    aliases: RefCell<Option<Aliases>>,
    /// The furthest place where an attempt failed: where the syntax error is.
    failure: RefCell<Option<Failure>>,
    /// The constructs the parser is inside of (`if`, a quote...), the
    /// innermost last: what an input that ends too early leaves open.
    open: RefCell<Vec<(Span, &'static str)>>,
}

/// Where the parser gave up: the furthest token an attempt could not take,
/// and what the attempts looked for there. A backtracking parser reports the
/// error there: every alternative failed, the one that got furthest is the
/// one the input was meant to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Where the token is (`None` at the end of the input, when no token
    /// says where: a here-document without its delimiter line).
    pub span: Option<Span>,
    /// The token is the end of the input.
    pub at_end: bool,
    /// The token as written.
    pub text: String,
    /// What the attempts looked for there (`` `then` ``, `` `)` ``), in the
    /// order they did.
    pub expected: Vec<String>,
    /// At the end: the innermost construct still open there (its opening
    /// word or character, and what it is).
    pub open: Option<(Span, &'static str)>,
}

/// The tokenizer of the whole input, line by line.
#[derive(Debug, Clone)]
pub struct BufTokenizer<'a> {
    state: RefCell<TokState<'a>>,
    prev_state: RefCell<Option<TokState<'a>>>,
    trace: Rc<ParseTrace>,
}

pub trait Tokenizer<'a>: Iterator<Item = Token<'a>> + Clone {
    /// The next token, with the rules of `mode`.
    fn next_token_in(&self, mode: Mode) -> Option<Token<'a>>;

    fn merge(&self, tok: Self);

    /// Some attempt of the parser (also one that was backtracked) reached the end
    /// of the input looking for a token: when the parse failed, more input could
    /// make it succeed. A tokenizer that doesn't keep track says `false`.
    fn reached_end(&self) -> bool {
        false
    }

    /// The token just read was the end of a `$(...)`: a `#` right after it
    /// belongs to the word (`$(a)#b`), it is not a comment (the `)` of a
    /// subshell ends the word, `(a)#b` has a comment).
    fn word_continues(&self) {}

    /// Record that a `${...}` is malformed, for the error message.
    fn note_bad_substitution(&self, _at: Span) {}

    /// An attempt could not take `token`, where it looked for `expected` (when
    /// it is worth saying): kept when no attempt failed further.
    fn note_failure(&self, _token: &Token<'a>, _expected: Option<String>) {}

    /// An attempt needs input after the end (a here-document's body).
    fn note_failure_at_end(&self) {}

    /// The parser starts to read a construct that something must close (an
    /// `if`, a quote): `what` it is, opened at `at`. Until `leave_construct`.
    fn enter_construct(&self, _at: Span, _what: &'static str) {}

    /// The parser is done with the innermost construct it entered.
    fn leave_construct(&self) {}

    /// The furthest failure noted.
    fn failure(&self) -> Option<Failure> {
        None
    }

    /// The `${` of a `${...}` recorded as malformed.
    fn bad_substitution(&self) -> Option<Span> {
        None
    }

    /// The parser found `word`, the token of a word of one unquoted literal,
    /// where a command name goes
    /// (`command`) or among the arguments of a command: a tokenizer that looks
    /// for the aliases to substitute (§2.3.1) notes it.
    fn alias_word(&self, _word: &Token<'a>, _command: bool) {}

    /// Read the body of a here-document (§2.7.4): the lines after the current
    /// one (and after the bodies already read for it) up to the one that is
    /// `delimiter`, with leading tabs removed from them when `strip_tabs`
    /// (`<<-`). The tokenizer skips those lines when it reaches them. `None`
    /// when the delimiter line is not in the input (yet): that counts as
    /// reaching the end, unless the input is final, where the body ends there.
    /// A tokenizer without more lines has none.
    fn here_body(&self, _delimiter: &str, _strip_tabs: bool) -> Option<String> {
        None
    }

    fn next_token(&self) -> Option<Token<'a>> {
        self.next_token_in(Mode::Normal)
    }

    fn peek_in(&self, mode: Mode) -> Option<Token<'a>> {
        self.clone().next_token_in(mode)
    }

    fn peek(&self) -> Option<Token<'a>> {
        self.peek_in(Mode::Normal)
    }

    fn next_is_eof(&self) -> bool {
        match self.peek() {
            Some(token) => token.t_type == TokenType::Eof,
            None => false,
        }
    }

    fn next_if_type_in(&self, mode: Mode, t_type: TokenType) -> Option<Token<'a>> {
        match self.peek_in(mode) {
            Some(t) if t.t_type == t_type => self.next_token_in(mode),
            Some(t) => {
                self.note_failure(&t, t_type.describe().map(String::from));
                None
            }
            None => None,
        }
    }

    fn next_if_type(&self, t_type: TokenType) -> Option<Token<'a>> {
        self.next_if_type_in(Mode::Normal, t_type)
    }
}

/// A variable name: the longest one, with Unicode letters like
/// `syntax::is_valid_name`.
const NAME: &str = r"[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*";

/// The special parameters but `0` (§2.5.2).
const SPECIAL: &str = r"[@*#?$!\-]";

/// `$name`, `$` and one digit, or `$` and a special parameter. With braces it
/// is a `ParamOpen`, which the parser reads.
static PARAM: LazyLock<String> = LazyLock::new(|| format!(r"^(\$(?:{NAME}|[0-9]|{SPECIAL}))"));

/// Outside quotes (POSIX §2.3). Blanks are skipped, and so are comments, which
/// `next_token_in` handles before these.
static NORMAL: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(\\)\r?\n$", TokenType::LineContinuation),
        // Operators, the longest first.
        spec(r"^(&&)", TokenType::AndAnd),
        spec(r"^(\|\|)", TokenType::OrOr),
        spec(r"^(;;)", TokenType::Dsemi),
        spec(r"^(;)", TokenType::Semicolon),
        spec(r"^(&)", TokenType::Andper),
        spec(r"^(\|)", TokenType::Pipe),
        spec(r"^(\()", TokenType::OpenRound),
        spec(r"^(\))", TokenType::CloseRound),
        spec(r"^(<<-)", TokenType::Dlessdash),
        spec(r"^(<<)", TokenType::Dless),
        spec(r"^(<>)", TokenType::Lessgreat),
        spec(r"^(<&)", TokenType::Lessand),
        spec(r"^(<)", TokenType::Less),
        spec(r"^(>>)", TokenType::Dgreat),
        spec(r"^(>&)", TokenType::Greatand),
        spec(r"^(>\|)", TokenType::Clobber),
        spec(r"^(>)", TokenType::Great),
        spec(r"^(\r?\n)", TokenType::NewLine),
        // Digits right before `<` or `>`: the fd of a redirection.
        spec(r"^(\d+)(?:<|>)", TokenType::IoNumber),
        // `!` is a reserved word only when it is a word of its own.
        spec(r"^(!)(?:[ \t\r\n]|\z)", TokenType::Bang),
        // Word parts.
        spec(r"^(\$\()", TokenType::Andopen),
        spec(r"^(\$\{)", TokenType::ParamOpen),
        spec(&PARAM, TokenType::Param),
        spec(r"^(')", TokenType::SQuote),
        spec(r#"^(")"#, TokenType::DQuote),
        // Any character but a blank, a newline, an operator or a quoting
        // character, or one escaped by `\`.
        spec(
            r#"^((?:[^ \t\r\n|&;<>()$`'"\\]|\\[\s\S])+)"#,
            TokenType::Literal,
        ),
        // A `$` that starts nothing, a `\` at the very end.
        spec(r"^(\$)", TokenType::Literal),
        spec(r"^(\\)", TokenType::Literal),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// Between single quotes: everything up to the next `'`, newlines included.
static SINGLE_QUOTED: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(')", TokenType::SQuote),
        spec(r"^([^']+)", TokenType::SqText),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// Between double quotes: `$` and `` ` `` keep their meaning, `\` escapes only
/// some characters.
static DOUBLE_QUOTED: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r#"^(")"#, TokenType::DQuote),
        spec(r"^(\$\()", TokenType::Andopen),
        spec(r"^(\$\{)", TokenType::ParamOpen),
        spec(&PARAM, TokenType::Param),
        spec(r#"^((?:[^"\\$`]|\\[\s\S])+)"#, TokenType::DqText),
        spec(r"^(\$|\\)", TokenType::DqText),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// The body of a here-document: as between double quotes, but `"` is text.
static HEREDOC: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(\$\()", TokenType::Andopen),
        spec(r"^(\$\{)", TokenType::ParamOpen),
        spec(&PARAM, TokenType::Param),
        spec(r"^((?:[^\\$`]|\\[\s\S])+)", TokenType::HereText),
        spec(r"^(\$|\\)", TokenType::HereText),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// Right after `${`. A `#` before the start of a parameter is the length
/// (`${#x}`, `${##}`); otherwise it is the parameter `#` (`${#}`).
static PARAM_NAME: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(
            &format!(r"^(#)(?:{NAME}|[0-9]|{SPECIAL})"),
            TokenType::ParamHash,
        ),
        spec(
            &format!(r"^({NAME}|[0-9]+|{SPECIAL})"),
            TokenType::ParamName,
        ),
        spec(r"^(\})", TokenType::CloseBrace),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// After the parameter of a `${`: an operator, the longest first, or the end.
static PARAM_OP: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(:[-=?+]|[-=?+]|%%|%|##|#)", TokenType::ParamOp),
        spec(r"^(\})", TokenType::CloseBrace),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// The word after the operator of a `${`, outside double quotes: quotes,
/// parameters and command substitutions as in `Normal`, every other character
/// (blanks too) is text, `}` ends it.
static PARAM_WORD: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(\})", TokenType::CloseBrace),
        spec(r"^(\$\()", TokenType::Andopen),
        spec(r"^(\$\{)", TokenType::ParamOpen),
        spec(&PARAM, TokenType::Param),
        spec(r"^(')", TokenType::SQuote),
        spec(r#"^(")"#, TokenType::DQuote),
        spec(r#"^((?:[^}$`'"\\]|\\[\s\S])+)"#, TokenType::Literal),
        spec(r"^(\$|\\)", TokenType::Literal),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// The same inside double quotes: `'` is text, `"` opens a nested quoted part.
static PARAM_WORD_DQ: LazyLock<Vec<Specification>> = LazyLock::new(|| {
    vec![
        spec(r"^(\})", TokenType::CloseBrace),
        spec(r"^(\$\()", TokenType::Andopen),
        spec(r"^(\$\{)", TokenType::ParamOpen),
        spec(&PARAM, TokenType::Param),
        spec(r#"^(")"#, TokenType::DQuote),
        spec(r#"^((?:[^}$`"\\]|\\[\s\S])+)"#, TokenType::ParamDqText),
        spec(r"^(\$|\\)", TokenType::ParamDqText),
        spec(r"^(\z)", TokenType::Eof),
    ]
});

/// The length of the arithmetic expansion `$((...))` at the start of `input`
/// (which goes on to the end of the whole input, lines included): `No` when it
/// doesn't start with `$((` or the `))` that closes it is not there:
/// parentheses nest, quoted text and escaped characters are skipped.
/// `$((echo a) | cat)` has no `))` at depth zero: it is a command substitution
/// with a subshell (dash tries the arithmetic first as well). `RanOut` when
/// the input ends before the `))`.
fn arith_len(input: &str) -> Scan {
    let Some(rest) = input.strip_prefix("$((") else {
        return Scan::No;
    };
    let mut chars = rest.char_indices();
    let mut depth = 0usize;

    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '\'' | '"' | '`' => {
                // Up to the closing quote; a `\` escapes in all but `'`.
                loop {
                    match chars.next() {
                        None => return Scan::RanOut,
                        Some((_, '\\')) if c != '\'' => {
                            chars.next();
                        }
                        Some((_, q)) if q == c => break,
                        _ => {}
                    }
                }
            }
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ')' if rest[i + 1..].starts_with(')') => return Scan::Found(3 + i + 2),
            ')' => return Scan::No,
            _ => {}
        }
    }

    Scan::RanOut
}

/// The length of the backquoted command at the start of `input`, up to the
/// backquote that closes it (`\` escapes the next character, a newline
/// included). `RanOut` when it is not closed.
fn backquote_len(input: &str) -> Scan {
    let Some(rest) = input.strip_prefix('`') else {
        return Scan::No;
    };
    let mut chars = rest.char_indices();

    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '`' => return Scan::Found(1 + i + 1),
            _ => {}
        }
    }

    Scan::RanOut
}

fn spec(pattern: &str, spec_type: TokenType) -> Specification {
    Specification {
        regex: Regex::new(pattern)
            .unwrap_or_else(|e| panic!("pattern '{}' did not compile! {:#?}", pattern, e)),
        spec_type,
    }
}

impl TokenType {
    /// How a diagnostic names a token of this type, when it is worth naming
    /// as what the parser expected: the operators.
    pub fn describe(self) -> Option<&'static str> {
        Some(match self {
            Self::NewLine => "a newline",
            Self::Semicolon => "`;`",
            Self::Dsemi => "`;;`",
            Self::Andper => "`&`",
            Self::AndAnd => "`&&`",
            Self::OrOr => "`||`",
            Self::Pipe => "`|`",
            Self::OpenRound => "`(`",
            Self::CloseRound => "`)`",
            Self::CloseBrace => "`}`",
            _ => return None,
        })
    }
}

impl ParseTrace {
    /// Keep `failure` when it is further than the one kept (the end of the
    /// input is the furthest place), or add what it expected when it is at
    /// the same place.
    fn fail(&self, failure: Failure) {
        let place = |failure: &Failure| {
            if failure.at_end {
                usize::MAX
            } else {
                failure.span.map_or(0, |span| span.start)
            }
        };

        let mut kept = self.failure.borrow_mut();
        match &mut *kept {
            Some(old) if place(old) > place(&failure) => {}
            Some(old) if place(old) == place(&failure) => {
                for expected in failure.expected {
                    if !old.expected.contains(&expected) {
                        old.expected.push(expected);
                    }
                }
                // The innermost construct any attempt left open.
                let start = |open: &Option<(Span, &str)>| open.map(|(span, _)| span.start);
                if start(&failure.open) > start(&old.open) {
                    old.open = failure.open;
                }
            }
            _ => *kept = Some(failure),
        }
    }

    /// The innermost construct the parser is inside of.
    fn innermost(&self) -> Option<(Span, &'static str)> {
        self.open.borrow().last().copied()
    }
}

impl<'a> Token<'a> {
    /// Where the token is in its text.
    pub fn span(&self) -> Span {
        Span::new(self.source, self.start, self.end)
    }

    /// The text of the token after quote removal (§2.2).
    pub fn text(&self) -> String {
        match self.t_type {
            TokenType::Literal => unescape(self.value, |_| true),
            TokenType::DqText => {
                unescape(self.value, |c| matches!(c, '$' | '`' | '"' | '\\' | '\n'))
            }
            TokenType::ParamDqText => unescape(self.value, |c| {
                matches!(c, '$' | '`' | '"' | '\\' | '\n' | '}')
            }),
            TokenType::HereText => unescape(self.value, |c| matches!(c, '$' | '`' | '\\' | '\n')),
            _ => self.value.to_string(),
        }
    }
}

/// Remove the backslashes that escape a character `escapes` accepts; a
/// backslash before a newline goes away with the newline (line continuation).
fn unescape(value: &str, escapes: impl Fn(char) -> bool) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();

    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }

        match chars.clone().next() {
            Some(next) if escapes(next) => {
                chars.next();
                if next != '\n' {
                    text.push(next);
                }
            }
            _ => text.push(c),
        }
    }

    text
}

impl<'a> UnbufferedTokenizer<'a> {
    /// The tokenizer of `input`, as one line, a text of its own.
    #[cfg(test)]
    pub fn new(input: &'a str) -> Self {
        Self::within(input, SourceId::fresh(), 0)
    }

    /// The tokenizer of `input`, as one line, which starts `base` bytes into
    /// the text `source` (the inside of a `$((...))`, read again).
    pub fn within(input: &'a str, source: SourceId, base: usize) -> Self {
        Self::at(input, input.len(), 0, source, base)
    }

    /// The tokenizer of the line `whole[..line_len]`, `offset` bytes in;
    /// `whole` goes on to the end of the input, and starts `line_offset` bytes
    /// into the text `source`.
    fn at(
        whole: &'a str,
        line_len: usize,
        offset: usize,
        source: SourceId,
        line_offset: usize,
    ) -> Self {
        let line = &whole[..line_len];
        Self {
            whole,
            line,
            input: Cell::new(&line[offset..]),
            string_offset: Cell::new(offset),
            source,
            line_offset,
            overflow: Cell::new(0),
            no_comment_at: Cell::new(None),
            ran_out: Cell::new(false),
        }
    }

    /// A `#` here starts a comment: it is at the start of a token, not inside a
    /// word (`a#b`, `$(a)#b`).
    fn at_token_start(&self) -> bool {
        let offset = self.string_offset.get();
        self.no_comment_at.get() != Some(offset)
            && self.line[..offset].chars().next_back().is_none_or(|c| {
                matches!(
                    c,
                    ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
                )
            })
    }

    /// Skip the blanks and the comments before the next token. Returns whether
    /// there was any.
    fn skip_blanks(&self) -> bool {
        let input = self.input.get();
        let mut skip = input.len() - input.trim_start_matches([' ', '\t']).len();

        if input[skip..].starts_with('#') && (skip > 0 || self.at_token_start()) {
            let rest = &input[skip..];
            skip += rest.find(['\r', '\n']).unwrap_or(rest.len());
        }

        self.advance(skip);
        skip > 0
    }

    /// Go `len` bytes on. A token that spans lines goes past the end of the
    /// line: the tokenizer stays at its end and `overflow` says by how much.
    fn advance(&self, len: usize) {
        let input = self.input.get();
        let len_in_line = len.min(input.len());

        self.overflow.set(len - len_in_line);
        self.input.set(&input[len_in_line..]);
        self.string_offset.update(|offset| offset + len_in_line);
    }

    /// The bytes the last token went past the end of the line, once.
    fn take_overflow(&self) -> usize {
        self.overflow.take()
    }

    /// A `$((` or a backquote ran into the end of the input since the last
    /// call.
    fn take_ran_out(&self) -> bool {
        self.ran_out.take()
    }

    /// The token starting here that can span lines: an arithmetic expansion or
    /// a backquoted command, and its length (§2.6.4, §2.6.3).
    fn multiline_token(&self, mode: Mode) -> Option<(TokenType, usize)> {
        if !matches!(
            mode,
            Mode::Normal | Mode::DoubleQuoted | Mode::ParamWord | Mode::ParamWordDq | Mode::Heredoc
        ) {
            return None;
        }

        // At the end of the line there is no token: what follows is the next
        // line, which is not this tokenizer's to read.
        let input = self.input.get();
        if input.is_empty() {
            return None;
        }

        // What is left of the line is a prefix of what follows the offset.
        let from = self.string_offset.get();
        let rest = &self.whole[from..];
        debug_assert!(rest.starts_with(input));

        // `$((` is arithmetic only when its `))` is found; that is not a
        // regular language, so it is not one of the specs.
        for (t_type, scan) in [
            (TokenType::Arith, arith_len(rest)),
            (TokenType::Backquoted, backquote_len(rest)),
        ] {
            match scan {
                Scan::Found(len) => return Some((t_type, len)),
                // Not decided yet: with more input it could be.
                Scan::RanOut => self.ran_out.set(true),
                Scan::No => {}
            }
        }

        None
    }
}

impl<'a> Tokenizer<'a> for UnbufferedTokenizer<'a> {
    fn next_token_in(&self, mode: Mode) -> Option<Token<'a>> {
        let specs = match mode {
            Mode::Normal => &NORMAL,
            Mode::SingleQuoted => &SINGLE_QUOTED,
            Mode::DoubleQuoted => &DOUBLE_QUOTED,
            Mode::ParamName => &PARAM_NAME,
            Mode::ParamOp => &PARAM_OP,
            Mode::ParamWord => &PARAM_WORD,
            Mode::ParamWordDq => &PARAM_WORD_DQ,
            Mode::Heredoc => &HEREDOC,
        };

        let blank = mode == Mode::Normal && self.skip_blanks();
        let glued = !blank && self.string_offset.get() > 0;

        if let Some((t_type, len)) = self.multiline_token(mode) {
            let offset = self.string_offset.get();
            let start = self.line_offset + offset;
            let token = Token {
                t_type,
                value: &self.whole[offset..offset + len],
                source: self.source,
                start,
                end: start + len,
                glued,
            };
            self.advance(len);
            if t_type == TokenType::Arith {
                // `$((1))#b` is one word.
                self.word_continues();
            }
            return Some(token);
        }

        for spec in specs.iter() {
            let Some(captures) = spec.regex.captures(self.input.get()) else {
                continue;
            };

            let match_group = captures.get(1).unwrap().as_str();

            let start = self.line_offset + self.string_offset.get();
            let token = Token {
                t_type: spec.spec_type,
                value: match_group,
                source: self.source,
                start,
                end: start + match_group.len(),
                glued,
            };

            self.advance(match_group.len());

            return Some(token);
        }

        None
    }

    fn merge(&self, tok: Self) {
        self.string_offset.set(tok.string_offset.get());
        self.input.set(tok.input.get());
        self.overflow.set(tok.overflow.get());
        self.no_comment_at.set(tok.no_comment_at.get());
        self.ran_out.set(self.ran_out.get() || tok.ran_out.get());
    }

    fn word_continues(&self) {
        self.no_comment_at.set(Some(self.string_offset.get()));
    }
}

impl<'a> Iterator for UnbufferedTokenizer<'a> {
    type Item = Token<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.next_token()
    }
}

impl<'a> TokState<'a> {
    /// Go to the line `skip` bytes after the end of the current one: the
    /// bodies of the here-documents of the line just finished are skipped,
    /// and so are the lines `skip` goes over (a token that spans lines);
    /// the tokenizer of the line starts there. `false` if there is no such
    /// line.
    fn next_line(&mut self, mut skip: usize) -> bool {
        self.next += self.here_lines;
        self.here_lines = 0;

        while self.next < self.lines.count() {
            let index = self.next;
            self.next += 1;

            let len = self.lines.line(index).len();
            if skip <= len {
                self.inner_tokenizer = UnbufferedTokenizer::at(
                    self.lines.rest_from(index),
                    len,
                    skip,
                    self.lines.id(),
                    self.lines.offset(index),
                );
                return true;
            }
            skip -= len;
        }

        false
    }
}

impl<'a> BufTokenizer<'a> {
    fn new(state: TokState<'a>) -> Self {
        Self {
            state: RefCell::new(state),
            prev_state: RefCell::new(None),
            trace: Rc::default(),
        }
    }

    /// A tokenizer over `text`, the lines of the input (each ends in a
    /// newline, the last may not), a text of its own.
    pub fn from_text(text: &'a str) -> Self {
        Self::from_lines(Lines::new(text))
    }

    /// A tokenizer over `lines`, read one at a time.
    pub fn from_lines(lines: Lines<'a>) -> Self {
        let empty = UnbufferedTokenizer::within("", lines.id(), 0);
        Self::new(TokState {
            lines: Rc::new(lines),
            next: 0,
            inner_tokenizer: empty,
            here_lines: 0,
        })
    }

    /// Look for the aliases to substitute while parsing (`alias::substitute`).
    pub fn set_aliases(&self, aliases: Aliases) {
        *self.trace.aliases.borrow_mut() = Some(aliases);
    }

    /// Advances to the next line and stores it into a new
    /// [UnbufferedTokenizer]. The previous tokenizer must be exausted before
    /// calling this method. The bodies of the here-documents of the line just
    /// finished are skipped.
    ///
    /// Returns `false` if there is no more input.
    fn advance_buffer(&self) -> bool {
        let mut state = self.state.borrow_mut();

        assert!(
            matches!(
                state.inner_tokenizer.peek(),
                Some(Token {
                    t_type: TokenType::Eof,
                    ..
                })
            ),
            "The inner tokenizer must be empty before advancing the line buffer!"
        );

        state.next_line(0)
    }

    /// The next token of the current line; when it spans lines (an
    /// arithmetic expansion, a backquoted command) the tokenizer goes on at
    /// the line where it ends. Running into the end of the input inside one
    /// counts as reaching the end.
    fn inner_token(&self, mode: Mode) -> Option<Token<'a>> {
        let mut state = self.state.borrow_mut();

        let token = state.inner_tokenizer.next_token_in(mode);
        if state.inner_tokenizer.take_ran_out() {
            // A `$((` or a backquote not closed before the end.
            self.trace.reached_end.set(true);
            self.note_failure_at_end();
        }

        let overflow = state.inner_tokenizer.take_overflow();
        if overflow > 0 {
            state.next_line(overflow);
            if matches!(&token, Some(t) if t.t_type == TokenType::Arith) {
                state.inner_tokenizer.word_continues();
            }
        }

        token
    }

    pub fn prev(&self) -> Option<BufTokenizer<'a>> {
        let state_ref = self.prev_state.borrow();
        let state = state_ref.as_ref()?;

        let tokenizer = BufTokenizer::new(state.clone());
        Some(Self {
            trace: Rc::clone(&self.trace),
            ..tokenizer
        })
    }
}

impl<'a> Tokenizer<'a> for BufTokenizer<'a> {
    /// At the end of a line the next one is read, in any mode: a quote can span
    /// lines.
    fn next_token_in(&self, mode: Mode) -> Option<Token<'a>> {
        *self.prev_state.borrow_mut() = Some(self.state.borrow().clone());

        let mut token = self.inner_token(mode);

        while let Some(t) = &token
            && t.t_type == TokenType::Eof
        {
            if !self.advance_buffer() {
                break;
            }

            token = self.inner_token(mode);
        }

        if matches!(&token, Some(t) if t.t_type == TokenType::Eof) {
            self.trace.reached_end.set(true);
            // Inside a quote or a `${...}` the end of the input is where more
            // is needed. In `Normal` mode it may only be a look ahead (is the
            // next token glued to a word?): the parser notes it when it
            // expected something there.
            if mode != Mode::Normal {
                self.note_failure_at_end();
            }
        }

        token
    }

    fn merge(&self, tok: Self) {
        self.state.swap(&tok.state);
        self.prev_state.swap(&tok.prev_state);
    }

    fn word_continues(&self) {
        self.state.borrow().inner_tokenizer.word_continues();
    }

    fn alias_word(&self, word: &Token<'a>, command: bool) {
        if let Some(aliases) = &*self.trace.aliases.borrow() {
            aliases.word(word.value, word.start, command);
        }
    }

    fn reached_end(&self) -> bool {
        self.trace.reached_end.get()
    }

    fn note_bad_substitution(&self, at: Span) {
        self.trace.bad_substitution.set(Some(at));
    }

    fn note_failure(&self, token: &Token<'a>, expected: Option<String>) {
        let at_end = token.t_type == TokenType::Eof;
        self.trace.fail(Failure {
            span: Some(token.span()),
            at_end,
            text: token.value.to_string(),
            expected: expected.into_iter().collect(),
            open: at_end.then(|| self.trace.innermost()).flatten(),
        });
    }

    fn note_failure_at_end(&self) {
        self.trace.fail(Failure {
            span: None,
            at_end: true,
            text: String::new(),
            expected: Vec::new(),
            open: self.trace.innermost(),
        });
    }

    fn enter_construct(&self, at: Span, what: &'static str) {
        self.trace.open.borrow_mut().push((at, what));
    }

    fn leave_construct(&self) {
        self.trace.open.borrow_mut().pop();
    }

    fn failure(&self) -> Option<Failure> {
        self.trace.failure.borrow().clone()
    }

    fn bad_substitution(&self) -> Option<Span> {
        self.trace.bad_substitution.get()
    }

    fn here_body(&self, delimiter: &str, strip_tabs: bool) -> Option<String> {
        let mut state = self.state.borrow_mut();
        let first = state.next + state.here_lines;
        let lines: Vec<&'a str> = (first..state.lines.count())
            .map(|index| state.lines.line(index))
            .collect();
        let content = |line: &&'a str| -> &'a str {
            if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            }
        };

        // The delimiter line first: a body read line by line (the REPL) is
        // looked for again with each new line, and is copied only once found.
        let end = lines.iter().position(|line| {
            let text = content(line);
            text.starts_with(delimiter) && {
                let text = text.strip_suffix('\n').unwrap_or(text);
                text.strip_suffix('\r').unwrap_or(text) == delimiter
            }
        });

        // No delimiter line (yet): the body goes to the end of a final input.
        let (end, used) = match end {
            Some(end) => (end, end + 1),
            None if state.lines.is_final() => (lines.len(), lines.len()),
            None => {
                self.trace.reached_end.set(true);
                self.note_failure_at_end();
                return None;
            }
        };

        let body = lines[..end].iter().map(content).collect();
        state.here_lines += used;
        Some(body)
    }
}

impl<'a> Iterator for BufTokenizer<'a> {
    type Item = Token<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.next_token()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens of `input` outside quotes, up to the end.
    fn tokens(input: &str) -> Vec<(TokenType, &str)> {
        let tok = UnbufferedTokenizer::new(input);
        let mut tokens = Vec::new();
        while let Some(token) = tok.next_token() {
            if token.t_type == TokenType::Eof {
                break;
            }
            tokens.push((token.t_type, token.value));
        }
        tokens
    }

    #[test]
    fn blanks_are_spaces_and_tabs() {
        use TokenType::*;
        assert_eq!(tokens("a \t b"), [(Literal, "a"), (Literal, "b")]);
    }

    #[test]
    fn operators_are_the_longest_match() {
        use TokenType::*;
        assert_eq!(
            tokens("a;;b;c&&d&e||f|g"),
            [
                (Literal, "a"),
                (Dsemi, ";;"),
                (Literal, "b"),
                (Semicolon, ";"),
                (Literal, "c"),
                (AndAnd, "&&"),
                (Literal, "d"),
                (Andper, "&"),
                (Literal, "e"),
                (OrOr, "||"),
                (Literal, "f"),
                (Pipe, "|"),
                (Literal, "g"),
            ]
        );
        assert_eq!(
            tokens("<<- << <> <& < >> >& >| >"),
            [
                (Dlessdash, "<<-"),
                (Dless, "<<"),
                (Lessgreat, "<>"),
                (Lessand, "<&"),
                (Less, "<"),
                (Dgreat, ">>"),
                (Greatand, ">&"),
                (Clobber, ">|"),
                (Great, ">"),
            ]
        );
    }

    #[test]
    fn a_comment_starts_only_a_token() {
        use TokenType::*;
        assert_eq!(tokens("a # b c"), [(Literal, "a")]);
        assert_eq!(tokens("#x\n"), [(NewLine, "\n")]);
        assert_eq!(tokens("a;#b"), [(Literal, "a"), (Semicolon, ";")]);
        assert_eq!(tokens("a#b"), [(Literal, "a#b")]);
        // After a quote or a parameter the `#` is still inside the word.
        assert_eq!(
            tokens("$x#b \"\"#c"),
            [
                (Param, "$x"),
                (Literal, "#b"),
                (DQuote, "\""),
                (DQuote, "\""),
                (Literal, "#c")
            ]
        );
    }

    #[test]
    fn a_param_ends_with_its_name() {
        use TokenType::*;
        assert_eq!(tokens("$HOME/x"), [(Param, "$HOME"), (Literal, "/x")]);
        assert_eq!(tokens("$1x"), [(Param, "$1"), (Literal, "x")]);
        assert_eq!(tokens("$?$$"), [(Param, "$?"), (Param, "$$")]);
        assert_eq!(tokens("$città."), [(Param, "$città"), (Literal, ".")]);
        assert_eq!(tokens("a$"), [(Literal, "a"), (Literal, "$")]);
        // With braces only the opening is a token: the parser reads the rest.
        assert_eq!(tokens("${a}b"), [(ParamOpen, "${"), (Literal, "a}b")]);
    }

    /// The tokens of `input` in `mode`, up to the end of the input.
    fn tokens_in(mode: Mode, input: &str) -> Vec<(TokenType, &str)> {
        let tok = UnbufferedTokenizer::new(input);
        std::iter::from_fn(|| tok.next_token_in(mode))
            .take_while(|token| token.t_type != TokenType::Eof)
            .map(|token| (token.t_type, token.value))
            .collect()
    }

    #[test]
    fn inside_braces_the_parser_picks_each_piece() {
        use TokenType::*;

        assert_eq!(
            tokens_in(Mode::DoubleQuoted, "${x"),
            [(ParamOpen, "${"), (DqText, "x")]
        );

        // The name: a `#` before a parameter is the length.
        assert_eq!(
            tokens_in(Mode::ParamName, "#x"),
            [(ParamHash, "#"), (ParamName, "x")]
        );
        assert_eq!(
            tokens_in(Mode::ParamName, "#}"),
            [(ParamName, "#"), (CloseBrace, "}")]
        );
        assert_eq!(
            tokens_in(Mode::ParamName, "##"),
            [(ParamHash, "#"), (ParamName, "#")]
        );
        assert_eq!(
            tokens_in(Mode::ParamName, "10}"),
            [(ParamName, "10"), (CloseBrace, "}")]
        );
        assert_eq!(tokens_in(Mode::ParamName, "città"), [(ParamName, "città")]);

        // The operator, the longest first.
        for op in [
            ":-", ":=", ":?", ":+", "-", "=", "?", "+", "%%", "%", "##", "#",
        ] {
            assert_eq!(tokens_in(Mode::ParamOp, op), [(ParamOp, op)], "{op}");
        }
        assert_eq!(tokens_in(Mode::ParamOp, "}"), [(CloseBrace, "}")]);
        assert!(tokens_in(Mode::ParamOp, " b").is_empty(), "no operator");
    }

    #[test]
    fn the_word_of_a_brace_keeps_blanks_and_ends_at_the_brace() {
        use TokenType::*;

        assert_eq!(
            tokens_in(Mode::ParamWord, "a b\\}c}"),
            [(Literal, "a b\\}c"), (CloseBrace, "}")]
        );
        assert_eq!(
            tokens_in(Mode::ParamWord, "'}'$x${"),
            [
                (SQuote, "'"),
                (CloseBrace, "}"),
                (SQuote, "'"),
                (Param, "$x"),
                (ParamOpen, "${")
            ]
        );
        // Inside double quotes a `'` is text.
        assert_eq!(
            tokens_in(Mode::ParamWordDq, "'a'\"}"),
            [(ParamDqText, "'a'"), (DQuote, "\""), (CloseBrace, "}")]
        );
    }

    #[test]
    fn bang_only_as_a_word_of_its_own() {
        use TokenType::*;
        assert_eq!(tokens("! a"), [(Bang, "!"), (Literal, "a")]);
        assert_eq!(tokens("!a"), [(Literal, "!a")]);
    }

    #[test]
    fn words_take_every_other_character() {
        use TokenType::*;
        assert_eq!(tokens("*?[x]~{}€=@%"), [(Literal, "*?[x]~{}€=@%")]);
        assert_eq!(tokens(r"a\ b\;c"), [(Literal, r"a\ b\;c")]);
    }

    #[test]
    fn glued_parts() {
        let tok = UnbufferedTokenizer::new("a'b' c$(d)");
        let glued: Vec<_> = std::iter::from_fn(|| {
            let token = tok.next_token()?;
            if token.t_type == TokenType::SQuote {
                // The quoted text is read in its own mode.
                tok.next_token_in(Mode::SingleQuoted);
                tok.next_token_in(Mode::SingleQuoted);
            }
            (token.t_type != TokenType::Eof).then_some((token.value, token.glued))
        })
        .collect();

        assert_eq!(
            glued,
            [
                ("a", false),
                ("'", true),
                ("c", false),
                ("$(", true),
                ("d", true),
                (")", true)
            ]
        );
    }

    #[test]
    fn quoted_modes() {
        let tok = UnbufferedTokenizer::new("'a \" $b'\"c $d `e` \\\" \\x\"");
        assert_eq!(tok.next_token().unwrap().t_type, TokenType::SQuote);
        let sq = tok.next_token_in(Mode::SingleQuoted).unwrap();
        assert_eq!(
            (sq.t_type, sq.text().as_str()),
            (TokenType::SqText, "a \" $b")
        );
        assert_eq!(
            tok.next_token_in(Mode::SingleQuoted).unwrap().t_type,
            TokenType::SQuote
        );

        assert_eq!(tok.next_token().unwrap().t_type, TokenType::DQuote);
        let parts: Vec<_> = std::iter::from_fn(|| tok.next_token_in(Mode::DoubleQuoted))
            .take_while(|token| token.t_type != TokenType::DQuote)
            .map(|token| (token.t_type, token.text()))
            .collect();
        assert_eq!(
            parts,
            [
                (TokenType::DqText, "c ".to_string()),
                (TokenType::Param, "$d".to_string()),
                (TokenType::DqText, " ".to_string()),
                (TokenType::Backquoted, "`e`".to_string()),
                (TokenType::DqText, " \" \\x".to_string()),
            ]
        );
    }

    #[test]
    fn a_quote_spans_buffered_lines() {
        let tok = BufTokenizer::from_text("'a\nb'\n");

        assert_eq!(tok.next_token().unwrap().t_type, TokenType::SQuote);
        assert_eq!(tok.next_token_in(Mode::SingleQuoted).unwrap().value, "a\n");
        assert_eq!(tok.next_token_in(Mode::SingleQuoted).unwrap().value, "b");
        assert_eq!(
            tok.next_token_in(Mode::SingleQuoted).unwrap().t_type,
            TokenType::SQuote
        );
    }

    #[test]
    fn escapes_depend_on_the_quoting() {
        let token = |t_type, value| Token {
            t_type,
            value,
            source: SourceId::NONE,
            start: 0,
            end: 0,
            glued: false,
        };

        assert_eq!(token(TokenType::Literal, r"a\\b\ c\$").text(), r"a\b c$");
        assert_eq!(token(TokenType::Literal, "a\\\nb").text(), "ab");
        assert_eq!(
            token(TokenType::DqText, r#"\$\`\"\\\a"#).text(),
            r#"$`"\\a"#
        );
        assert_eq!(token(TokenType::SqText, r"\a\\").text(), r"\a\\");
    }

    /// The tokens of `tok` up to the end: their text and where they are.
    fn placed<'a>(tok: &impl Tokenizer<'a>) -> Vec<(&'a str, usize, usize)> {
        let mut tokens = Vec::new();
        while let Some(token) = tok.next_token() {
            if token.t_type == TokenType::Eof {
                break;
            }
            tokens.push((token.value, token.start, token.end));
        }
        tokens
    }

    #[test]
    fn offsets_count_over_all_the_lines() {
        let tok = BufTokenizer::from_text("echo a\nfi b\n");

        assert_eq!(
            placed(&tok),
            [
                ("echo", 0, 4),
                ("a", 5, 6),
                ("\n", 6, 7),
                ("fi", 7, 9),
                ("b", 10, 11),
                ("\n", 11, 12),
            ]
        );
    }

    #[test]
    fn a_token_over_lines_and_the_line_after_it() {
        let tok = BufTokenizer::from_text("a $((1\n+2)) b\nc\n");

        assert_eq!(
            placed(&tok),
            [
                ("a", 0, 1),
                ("$((1\n+2))", 2, 11),
                ("b", 12, 13),
                ("\n", 13, 14),
                ("c", 14, 15),
                ("\n", 15, 16),
            ]
        );
    }

    #[test]
    fn here_document_lines_are_skipped_but_counted() {
        let tok = BufTokenizer::from_text("cat <<E\nbody\nE\nx\n");

        assert_eq!(tok.next_token().unwrap().value, "cat");
        assert_eq!(tok.next_token().unwrap().value, "<<");
        assert_eq!(tok.next_token().unwrap().value, "E");
        assert_eq!(tok.here_body("E", false).as_deref(), Some("body\n"));
        assert_eq!(placed(&tok), [("\n", 7, 8), ("x", 15, 16), ("\n", 16, 17)]);
    }

    #[test]
    fn a_piece_read_again_keeps_its_place() {
        let lines = Lines::new("echo $((a + b))\n");
        let id = lines.id();
        let tok = BufTokenizer::from_lines(lines);

        tok.next_token();
        let arith = tok.next_token().unwrap();
        assert_eq!((arith.source, arith.start), (id, 5));

        let inner = UnbufferedTokenizer::within("a + b", arith.source, arith.start + 3);
        let a = inner.next_token().unwrap();
        assert_eq!((a.source, a.start, a.end), (id, 8, 9));
        assert_eq!(placed(&inner), [("+", 10, 11), ("b", 12, 13)]);
    }

    #[test]
    fn every_text_has_its_own_id() {
        let one = BufTokenizer::from_text("a").next_token().unwrap();
        let other = BufTokenizer::from_text("a").next_token().unwrap();

        assert_ne!(one.source, other.source);
    }
}
