//! `times` - write process times (special built-in).
//!
//! ```text
//! times
//! ```
//!
//! Spec: §2.14 Special Built-In Utilities in
//! `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html`.

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Status},
    nix,
};

/// Write process times.
///
/// Print the accumulated user and system CPU times of the shell, then those of
/// the processes it ran and waited for, as MmS.FFFFFFs, one line each.
///
/// Exit status:
///   0   success
///   >0  the times are not available
#[derive(Debug, Parser)]
#[command(verbatim_doc_comment, override_usage = "times")]
pub(super) struct Args {}

pub fn times(bi: &mut Builtin) -> BuiltinResult {
    // dash ignores any argument.
    for (user, system) in nix::process_times()? {
        // `%dm%fs`: the seconds with six decimals, like dash.
        writeln!(
            bi.stdout,
            "{}m{:.6}s {}m{:.6}s",
            (user / 60.0) as u64,
            user % 60.0,
            (system / 60.0) as u64,
            system % 60.0,
        )?;
    }
    Ok(Status::SUCCESS)
}
