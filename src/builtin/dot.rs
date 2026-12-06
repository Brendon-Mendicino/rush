//! `.` - execute commands in the current environment (special built-in).
//!
//! ```text
//! . file
//! ```
//!
//! Spec: §2.14 Special Built-In Utilities in
//! `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use clap::Parser;

use crate::builtin::{Builtin, BuiltinResult, Error, Status};

/// Execute commands in the current environment.
///
/// Read FILE and run its commands in the current shell environment. A FILE
/// without a slash is searched in the directories of PATH (it needs not be
/// executable, and the working directory is not tried). The status is the one
/// of the last command, 0 when there was none; `return` stops the file.
///
/// Exit status:
///   N   the status of the last command run
///   2   FILE is not found or can't be read (a script exits)
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = ". file")]
pub(super) struct Args {
    /// The file to read the commands from.
    file: String,
}

pub fn dot(bi: &mut Builtin) -> BuiltinResult {
    let args: Args = bi.parse()?;

    // Like dash: a special built-in error, status 2.
    let path = find_file(&args.file, bi.shell.env.get("PATH"))
        .ok_or_else(|| Error::new(2, format!("{}: not found", args.file)))?;
    let contents = fs::read_to_string(&path).map_err(|e| {
        Error::new(
            2,
            format!("{}: {}", args.file, crate::nix::error_message(&e)),
        )
    })?;

    Ok(Status::Source(path, contents))
}

/// The file `.` reads: `file` itself when it has a slash, otherwise the first
/// regular file of that name in the directories of `path` (an empty one is the
/// working directory, like for any `PATH` search).
fn find_file(file: &str, path: Option<&str>) -> Option<PathBuf> {
    if file.contains('/') {
        return Some(PathBuf::from(file));
    }

    path?
        .split(':')
        .map(|dir| Path::new(if dir.is_empty() { "." } else { dir }).join(file))
        .find(|candidate| candidate.is_file())
}
