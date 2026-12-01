//! `umask` - get or set the file mode creation mask (regular built-in).
//!
//! ```text
//! umask [-S] [mask]
//! ```
//!
//! Spec: `docs/utilities/umask.html`, with the symbolic modes of
//! `docs/utilities/chmod.html`.

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Error, Status, parse_options},
    nix,
};

/// Get or set the file mode creation mask.
///
/// Without MASK, print the current mask, in octal (0022) so that it can be read
/// back in, or with -S as the permissions that new files get, symbolically
/// (u=rwx,g=rx,o=rx).
///
/// With MASK, set it. An octal MASK is the mask itself (the bits that are
/// cleared from the mode of a new file). A symbolic MASK is a list, separated
/// by commas, of clauses [ugoa]*[+-=][rwxXst]* as chmod has them, but about the
/// permissions that are allowed, not the mask: + allows them (clears them in the
/// mask), - forbids them and = sets exactly them for the given classes (all of
/// them when there is none). A permission can also be copied from a class, as in
/// g=u. s and t have no effect, X is x when some class is allowed to execute.
///
/// The mask is that of the shell: umask in a subshell or a pipeline does not
/// change it.
///
/// Exit status:
///   0   success
///   >0  an error occurred, the mask is unchanged
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "umask [-S] [mask]")]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Print or give the mask symbolically.
    #[arg(short = 'S')]
    symbolic: bool,
    /// The new mask, octal or symbolic.
    mask: Option<String>,
}

const USAGE: &str = "umask [-S] [mask]";

/// The permission bits of the three classes.
const ALL: u32 = 0o777;

pub fn umask(bi: &mut Builtin) -> BuiltinResult {
    let (options, operands) = parse_options(&bi.args[1..], "S", USAGE)?;
    let symbolic = !options.is_empty();

    let mask = match operands[..] {
        [] => {
            let mask = nix::get_umask() as u32;
            if symbolic {
                writeln!(bi.stdout, "{}", symbolic_form(!mask & ALL))?;
            } else {
                // Four digits, like dash.
                writeln!(bi.stdout, "{mask:04o}")?;
            }
            return Ok(Status::SUCCESS);
        }
        [mask] => mask,
        _ => return Err(Error::new(2, format!("too many arguments\nusage: {USAGE}"))),
    };

    // Nothing is changed unless the whole mask is valid.
    let new = if mask.starts_with(|c: char| c.is_ascii_digit()) {
        parse_octal(mask).ok_or_else(|| Error::new(2, format!("Illegal number: {mask}")))?
    } else {
        let allowed = apply_symbolic(!(nix::get_umask() as u32) & ALL, mask)
            .ok_or_else(|| Error::new(2, format!("Illegal mode: {mask}")))?;
        !allowed & ALL
    };
    nix::umask(new as libc::mode_t);

    Ok(Status::SUCCESS)
}

/// An octal mask of up to `0777`.
fn parse_octal(text: &str) -> Option<u32> {
    if !text.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return None;
    }
    u32::from_str_radix(text, 8)
        .ok()
        .filter(|mask| *mask <= ALL)
}

/// The `-S` form of the allowed permissions: `u=rwx,g=rx,o=rx`.
fn symbolic_form(allowed: u32) -> String {
    let class = |shift: u32| {
        let bits = (allowed >> shift) & 7;
        [(4, 'r'), (2, 'w'), (1, 'x')]
            .iter()
            .filter(|(bit, _)| bits & bit != 0)
            .map(|(_, letter)| *letter)
            .collect::<String>()
    };
    format!("u={},g={},o={}", class(6), class(3), class(0))
}

/// Apply a symbolic mode, the clauses of chmod's grammar, to the `allowed`
/// permissions; `None` when it isn't valid.
fn apply_symbolic(mut allowed: u32, mode: &str) -> Option<u32> {
    for clause in mode.split(',') {
        let who_len = clause.find(|c| !"ugoa".contains(c)).unwrap_or(clause.len());
        let (who, actions) = clause.split_at(who_len);

        // No class is all of them.
        let mut classes = 0;
        for letter in who.chars() {
            classes |= match letter {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                _ => ALL,
            };
        }
        if classes == 0 {
            classes = ALL;
        }

        // One or more actions: an operator and the permissions it is about.
        if actions.is_empty() {
            return None;
        }
        let mut rest = actions;
        while let Some(op) = rest.chars().next().filter(|c| "+-=".contains(*c)) {
            rest = &rest[1..];
            let perms_len = rest.find(['+', '-', '=']).unwrap_or(rest.len());
            let (perms, next) = rest.split_at(perms_len);
            rest = next;

            let bits = permission_bits(perms, allowed)? & classes;
            allowed = match op {
                '+' => allowed | bits,
                '-' => allowed & !bits,
                _ => (allowed & !classes) | bits,
            };
        }
        if !rest.is_empty() {
            return None;
        }
    }
    Some(allowed)
}

/// The permissions of one action in all three classes: `rwxXst`, or the copy of
/// a class (`u`, `g` or `o`: one of them alone).
fn permission_bits(perms: &str, allowed: u32) -> Option<u32> {
    let replicate = |bits: u32| bits * 0o111;

    if let [copy @ ('u' | 'g' | 'o')] = perms.chars().collect::<Vec<_>>()[..] {
        let shift = match copy {
            'u' => 6,
            'g' => 3,
            _ => 0,
        };
        return Some(replicate((allowed >> shift) & 7));
    }

    let mut bits = 0;
    for letter in perms.chars() {
        bits |= match letter {
            'r' => replicate(4),
            'w' => replicate(2),
            'x' => replicate(1),
            // Only when the mask already allows some class to execute.
            'X' if allowed & 0o111 != 0 => replicate(1),
            // The set-id and sticky bits are not part of the mask.
            'X' | 's' | 't' => 0,
            _ => return None,
        };
    }
    Some(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_masks() {
        assert_eq!(parse_octal("022"), Some(0o22));
        assert_eq!(parse_octal("0777"), Some(0o777));
        assert_eq!(parse_octal("1000"), None);
        assert_eq!(parse_octal("9"), None);
        assert_eq!(parse_octal("02a"), None);
    }

    #[test]
    fn symbolic_form_of_the_allowed_permissions() {
        assert_eq!(symbolic_form(0o755), "u=rwx,g=rx,o=rx");
        assert_eq!(symbolic_form(0o604), "u=rw,g=,o=r");
    }

    #[test]
    fn symbolic_clauses() {
        assert_eq!(apply_symbolic(0o755, "u=rw,g=,o=r"), Some(0o604));
        assert_eq!(apply_symbolic(0o604, "a+x"), Some(0o715));
        assert_eq!(apply_symbolic(0o755, "go-w"), Some(0o755));
        assert_eq!(apply_symbolic(0o755, "o="), Some(0o750));
        assert_eq!(apply_symbolic(0o755, "g=u"), Some(0o775));
        assert_eq!(apply_symbolic(0o644, "=rwx"), Some(0o777));
        assert_eq!(apply_symbolic(0o700, "g+u-w"), Some(0o750));
        assert_eq!(apply_symbolic(0o755, "u+s,o+t"), Some(0o755));
    }

    #[test]
    fn invalid_symbolic_modes() {
        for mode in ["", "u", "u=q", "z+x", "u=rw,", "-S", "u=ug"] {
            assert_eq!(apply_symbolic(0o755, mode), None, "{mode:?}");
        }
    }
}
