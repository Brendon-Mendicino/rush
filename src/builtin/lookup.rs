//! Command lookup for `type`, `command -v`/`-V` and `hash`, and the program
//! search of the executor (POSIX §2.9.1): what a command name names, and where a
//! program is.
//!
//! The order is the one of the command search, with the aliases and the
//! reserved words in front, which only the shell's own parser acts on: alias,
//! reserved word, special built-in, function, regular built-in, then the
//! program in `PATH` (dash's `type` has the same order).

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use crate::{
    builtin::{self, Kind},
    nix,
    shell::Shell,
    syntax,
};

/// What a command name names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// An alias, with its value.
    Alias(String),
    /// A reserved word (`if`).
    Reserved,
    /// A built-in of this kind.
    Builtin(Kind),
    /// A function.
    Function,
    /// A program: the path, and whether it is the one `hash` remembers.
    Path { path: PathBuf, tracked: bool },
}

/// What `name` names, `None` when nothing does. With `default_path` the
/// program is searched in the `PATH` of `command -p`, without the table of
/// remembered locations. `aliases` is false when the aliases are skipped.
pub fn find(shell: &mut Shell, name: &str, default_path: bool, aliases: bool) -> Option<Found> {
    if aliases && let Some(value) = shell.aliases.get(name) {
        return Some(Found::Alias(value.clone()));
    }
    if syntax::is_reserved_word(name) {
        return Some(Found::Reserved);
    }

    let builtin = builtin::find(name);
    if let Some(def) = builtin
        && def.kind == Kind::Special
    {
        return Some(Found::Builtin(Kind::Special));
    }
    if shell.functions.contains_key(name) {
        return Some(Found::Function);
    }
    if let Some(def) = builtin {
        return Some(Found::Builtin(def.kind));
    }

    if name.contains('/') {
        return is_executable(Path::new(name)).then(|| Found::Path {
            path: PathBuf::from(name),
            tracked: false,
        });
    }

    let tracked = !default_path && shell.hash_table().contains_key(name);
    resolve(shell, name, default_path, false).map(|path| Found::Path { path, tracked })
}

/// The program `name` (without a `/`) is, searched in `PATH`, or in the
/// default one (`default_path`). The table of remembered locations is used and
/// filled when `remember` (§2.9.1; `command -p` neither reads nor writes it,
/// and `type` only looks): a remembered path that is not executable any more is
/// searched again.
pub fn resolve(
    shell: &mut Shell,
    name: &str,
    default_path: bool,
    remember: bool,
) -> Option<PathBuf> {
    if default_path {
        return search_path(&nix::default_path(), name);
    }

    if let Some(path) = shell.hash_table().get(name) {
        if is_executable(path) {
            return Some(path.clone());
        }
        shell.hash_table().remove(name);
    }

    let path = search_path(&path_value(shell), name)?;
    if remember {
        shell.hash_table().insert(name.to_string(), path.clone());
    }
    Some(path)
}

/// Search `name` in `path`, the directories separated by `:` (an empty one is
/// the working directory): the first regular file that can be executed.
pub fn search_path(path: &str, name: &str) -> Option<PathBuf> {
    path.split(':')
        .map(|dir| Path::new(if dir.is_empty() { "." } else { dir }).join(name))
        .find(|candidate| is_executable(candidate))
}

/// The value of `PATH` programs are searched in: the default one when it is
/// unset.
pub fn path_value(shell: &Shell) -> String {
    shell
        .env
        .get("PATH")
        .map_or_else(nix::default_path, String::from)
}

/// `path` is a regular file with an execute permission.
fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The line of `type` and `command -V`, with the wording of dash.
pub fn describe(name: &str, found: &Found) -> String {
    match found {
        Found::Alias(value) => format!("{name} is an alias for {value}"),
        Found::Reserved => format!("{name} is a shell keyword"),
        Found::Builtin(Kind::Special) => format!("{name} is a special shell builtin"),
        Found::Builtin(Kind::Regular) => format!("{name} is a shell builtin"),
        Found::Function => format!("{name} is a shell function"),
        Found::Path {
            path,
            tracked: true,
        } => format!("{name} is a tracked alias for {}", path.display()),
        Found::Path { path, .. } => format!("{name} is {}", path.display()),
    }
}

/// The line of `command -v`: the path of a program, the `alias` command that
/// defines an alias, or just the name.
pub fn brief(name: &str, found: &Found) -> String {
    match found {
        Found::Alias(value) => format!("alias {name}={}", crate::shell::quote(value)),
        Found::Path { path, .. } => path.display().to_string(),
        _ => name.to_string(),
    }
}
