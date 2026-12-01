//! `read` - read from standard input into shell variables (regular built-in).
//!
//! ```text
//! read [-r] var...
//! ```
//!
//! Spec: `docs/utilities/read.html`. `-p prompt` is dash's addition.

use std::io::{self, Read};

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Status, check_name},
    expansion::{Delimiter, Ifs},
    nix,
};

/// Read a line from standard input into variables.
///
/// Read one line from standard input, split it into fields by IFS and assign
/// them to the VARs in order: the last VAR gets the rest of the line, with the
/// trailing IFS white space removed, and a VAR without a field is set to empty.
/// Without -r a backslash quotes the next character, and a backslash before the
/// newline continues the line on the next one (prompting with PS2 on a terminal).
/// Nothing is read past the newline, so what follows stays for the commands
/// that read it next.
///
/// Exit status:
///   0   a line was read
///   >0  the end of the input came first (the VARs are set anyway), or a VAR is
///       not valid or readonly
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "read [-r] [-p prompt] var...")]
pub(super) struct Args {
    /// Do not treat a backslash as an escape character.
    #[arg(short = 'r')]
    raw: bool,
    /// Write PROMPT to standard error first, when standard input is a terminal
    /// (not POSIX, like dash).
    #[arg(short = 'p', value_name = "prompt")]
    prompt: Option<String>,
    /// The variables to set.
    #[arg(required = true)]
    vars: Vec<String>,
}

/// A character of the line and whether a backslash quoted it: a quoted one is
/// never a delimiter.
type Item = (char, bool);

pub fn read(bi: &mut Builtin) -> BuiltinResult {
    let args: Args = bi.parse()?;
    for var in &args.vars {
        check_name(var)?;
    }

    let tty = nix::isatty(libc::STDIN_FILENO);
    if let (Some(prompt), true) = (&args.prompt, tty) {
        write!(bi.stderr, "{prompt}")?;
        bi.stderr.flush()?;
    }

    let (line, eof) = read_logical_line(bi, args.raw, tty)?;
    let ifs = bi.shell.env.ifs();
    let values = split(&line, &ifs, args.vars.len());
    for (var, value) in args.vars.iter().zip(values) {
        bi.shell.env.assign(var, value)?;
    }

    Ok(Status::Exited(if eof { 1 } else { 0 }))
}

/// One character from `input`, `None` at the end. Byte by byte, so nothing past
/// the character is taken.
fn read_char(input: &mut dyn Read) -> io::Result<Option<char>> {
    let mut first = [0u8; 1];
    if input.read(&mut first)? == 0 {
        return Ok(None);
    }
    let len = match first[0] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    };
    let mut bytes = vec![first[0]];
    while bytes.len() < len {
        let mut next = [0u8; 1];
        if input.read(&mut next)? == 0 {
            break;
        }
        bytes.push(next[0]);
    }
    Ok(String::from_utf8_lossy(&bytes).chars().next())
}

/// The logical line (§ "STDIN" of `read`): up to the newline that no backslash
/// quotes, and whether the input ended before it.
fn read_logical_line(bi: &mut Builtin, raw: bool, tty: bool) -> io::Result<(Vec<Item>, bool)> {
    let mut line = Vec::new();
    loop {
        match read_char(bi.stdin)? {
            None => return Ok((line, true)),
            Some('\n') => return Ok((line, false)),
            Some('\\') if !raw => match read_char(bi.stdin)? {
                // A backslash at the end of the input is dropped, like dash.
                None => return Ok((line, true)),
                Some('\n') => {
                    if tty && bi.shell.is_interactive {
                        let ps2 = bi.shell.env.get("PS2").unwrap_or("> ").to_string();
                        write!(bi.stderr, "{ps2}")?;
                        bi.stderr.flush()?;
                    }
                }
                Some(c) => line.push((c, true)),
            },
            Some(c) => line.push((c, false)),
        }
    }
}

/// The value of each of `count` variables (§2.6.5 as `read` applies it): the
/// fields of `line`, the last one with the rest of the line less its trailing
/// IFS white space.
fn split(line: &[Item], ifs: &Ifs, count: usize) -> Vec<String> {
    let delimiter = |item: &Item| match item {
        (c, false) => ifs.delimiter(*c),
        _ => None,
    };
    let white = |item: &Item| delimiter(item) == Some(Delimiter::WhiteSpace);
    let text = |items: &[Item]| items.iter().map(|(c, _)| c).collect::<String>();

    let mut values = Vec::with_capacity(count);
    let mut at = 0;
    for k in 0..count {
        while at < line.len() && white(&line[at]) {
            at += 1;
        }

        if k + 1 == count {
            let mut end = line.len();
            while end > at && white(&line[end - 1]) {
                end -= 1;
            }
            values.push(text(&line[at..end]));
            break;
        }

        let start = at;
        while at < line.len() && delimiter(&line[at]).is_none() {
            at += 1;
        }
        values.push(text(&line[start..at]));

        // The delimiter that ends the field: white space, then at most one
        // other delimiter, then white space again; or just the other one.
        while at < line.len() && white(&line[at]) {
            at += 1;
        }
        if at < line.len() && delimiter(&line[at]) == Some(Delimiter::Other) {
            at += 1;
        }
    }
    values
}
