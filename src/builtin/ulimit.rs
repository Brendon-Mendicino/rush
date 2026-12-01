//! `ulimit` - set or report file size limit (regular built-in).
//!
//! ```text
//! ulimit [-f] [blocks]
//! ```
//!
//! Spec: `docs/utilities/ulimit.html`. Besides `-f`, the resources, the `-H`/`-S`
//! choice and the `-a` listing that dash has.

use clap::Parser;

use crate::{
    builtin::{Builtin, BuiltinResult, Error, Status, parse_options},
    nix,
};

/// Set or report resource limits.
///
/// Without LIMIT, print a limit of the shell: the soft one, or the hard one with
/// -H alone. With LIMIT, set it: a number, in the unit of the resource, or
/// "unlimited". Both the soft and the hard limit are set, unless -H or -S says
/// which. The resource is the last of the options below, -f (the size of the
/// files that can be written, in 512-byte blocks) by default.
///
/// Exit status:
///   0   success
///   >0  an error occurred, or the limit could not be changed
#[derive(Debug, Parser)]
#[command(
    verbatim_doc_comment,
    override_usage = "ulimit [-HSa] [-tfdscmlpnvwr] [limit]"
)]
#[allow(dead_code)] // only the help text: the arguments are read by `parse_options`
pub(super) struct Args {
    /// Print every limit.
    #[arg(short = 'a')]
    all: bool,
    /// The hard limit.
    #[arg(short = 'H')]
    hard: bool,
    /// The soft limit.
    #[arg(short = 'S')]
    soft: bool,
    /// CPU time, in seconds.
    #[arg(short = 't')]
    time: bool,
    /// File size, in 512-byte blocks (default).
    #[arg(short = 'f')]
    file: bool,
    /// Data segment, in kilobytes.
    #[arg(short = 'd')]
    data: bool,
    /// Stack, in kilobytes.
    #[arg(short = 's')]
    stack: bool,
    /// Core file size, in 512-byte blocks.
    #[arg(short = 'c')]
    core: bool,
    /// Resident memory, in kilobytes.
    #[arg(short = 'm')]
    memory: bool,
    /// Locked memory, in kilobytes.
    #[arg(short = 'l')]
    locked: bool,
    /// Number of processes.
    #[arg(short = 'p')]
    process: bool,
    /// Number of open files.
    #[arg(short = 'n')]
    nofiles: bool,
    /// Address space, in kilobytes.
    #[arg(short = 'v')]
    vmemory: bool,
    /// Number of file locks.
    #[arg(short = 'w')]
    locks: bool,
    /// Real-time priority.
    #[arg(short = 'r')]
    rtprio: bool,
    /// The new limit.
    limit: Option<String>,
}

/// A resource: its `-a` label, the option letter, `RLIMIT_*` and the unit of the
/// value in bytes (or 1 for a count), in the order of dash's listing.
struct Resource {
    label: &'static str,
    letter: char,
    id: libc::__rlimit_resource_t,
    unit: u64,
}

const USAGE: &str = "ulimit [-HSa] [-tfdscmlpnvwr] [limit]";

const RESOURCES: [Resource; 12] = [
    Resource {
        label: "time(seconds)",
        letter: 't',
        id: libc::RLIMIT_CPU,
        unit: 1,
    },
    Resource {
        label: "file(blocks)",
        letter: 'f',
        id: libc::RLIMIT_FSIZE,
        unit: 512,
    },
    Resource {
        label: "data(kbytes)",
        letter: 'd',
        id: libc::RLIMIT_DATA,
        unit: 1024,
    },
    Resource {
        label: "stack(kbytes)",
        letter: 's',
        id: libc::RLIMIT_STACK,
        unit: 1024,
    },
    Resource {
        label: "coredump(blocks)",
        letter: 'c',
        id: libc::RLIMIT_CORE,
        unit: 512,
    },
    Resource {
        label: "memory(kbytes)",
        letter: 'm',
        id: libc::RLIMIT_RSS,
        unit: 1024,
    },
    Resource {
        label: "locked memory(kbytes)",
        letter: 'l',
        id: libc::RLIMIT_MEMLOCK,
        unit: 1024,
    },
    Resource {
        label: "process",
        letter: 'p',
        id: libc::RLIMIT_NPROC,
        unit: 1,
    },
    Resource {
        label: "nofiles",
        letter: 'n',
        id: libc::RLIMIT_NOFILE,
        unit: 1,
    },
    Resource {
        label: "vmemory(kbytes)",
        letter: 'v',
        id: libc::RLIMIT_AS,
        unit: 1024,
    },
    Resource {
        label: "locks",
        letter: 'w',
        id: libc::RLIMIT_LOCKS,
        unit: 1,
    },
    Resource {
        label: "rtprio",
        letter: 'r',
        id: libc::RLIMIT_RTPRIO,
        unit: 1,
    },
];

pub fn ulimit(bi: &mut Builtin) -> BuiltinResult {
    let (options, operands) = parse_options(&bi.args[1..], "HSatfdscmlpnvwr", USAGE)?;
    let has = |letter: char| options.iter().any(|(l, _)| *l == letter);
    let (hard, soft) = (has('H'), has('S'));

    // The last resource wins, `-f` by default.
    let resource = options
        .iter()
        .rev()
        .find_map(|(letter, _)| RESOURCES.iter().find(|r| r.letter == *letter))
        .unwrap_or(&RESOURCES[1]);

    let value = match operands[..] {
        [] => None,
        [value] => Some(value),
        _ => return Err(Error::new(2, format!("too many arguments\nusage: {USAGE}"))),
    };

    if has('a') && value.is_none() {
        for r in &RESOURCES {
            let (cur, max) = nix::getrlimit(r.id)?;
            let shown = if hard && !soft { max } else { cur };
            writeln!(bi.stdout, "{:<20} {}", r.label, show(shown, r.unit))?;
        }
        return Ok(Status::SUCCESS);
    }

    let (cur, max) = nix::getrlimit(resource.id)?;
    let Some(value) = value else {
        // The soft limit, unless only the hard one was asked for.
        let shown = if hard && !soft { max } else { cur };
        writeln!(bi.stdout, "{}", show(shown, resource.unit))?;
        return Ok(Status::SUCCESS);
    };

    let new = parse_limit(value, resource.unit)?;
    // Both unless one is chosen.
    let (set_soft, set_hard) = (soft || !hard, hard || !soft);
    let new_soft = if set_soft { new } else { cur };
    let new_hard = if set_hard { new } else { max };
    nix::setrlimit(resource.id, new_soft, new_hard)
        .map_err(|e| Error::from(format!("error setting limit ({})", nix::error_message(&e))))?;

    Ok(Status::SUCCESS)
}

/// A limit in its unit, `unlimited` for none.
fn show(limit: libc::rlim_t, unit: u64) -> String {
    if limit == libc::RLIM_INFINITY {
        "unlimited".to_owned()
    } else {
        (limit / unit).to_string()
    }
}

/// `unlimited` or a number of units, in bytes (or counts) for `setrlimit`.
fn parse_limit(text: &str, unit: u64) -> Result<libc::rlim_t, Error> {
    if text == "unlimited" {
        return Ok(libc::RLIM_INFINITY);
    }
    let bad = || Error::new(2, "bad number");
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let value: u64 = text.parse().map_err(|_| bad())?;
    value
        .checked_mul(unit)
        .filter(|v| *v != libc::RLIM_INFINITY)
        .ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_in_units() {
        assert_eq!(parse_limit("2", 512).unwrap(), 1024);
        assert_eq!(parse_limit("unlimited", 512).unwrap(), libc::RLIM_INFINITY);
        assert!(parse_limit("x", 1).is_err());
        assert!(parse_limit("-1", 1).is_err());
        assert!(parse_limit("99999999999999999999", 1).is_err());
        assert!(parse_limit(&u64::MAX.to_string(), 512).is_err());
    }

    #[test]
    fn limits_are_shown_in_units() {
        assert_eq!(show(1024, 512), "2");
        assert_eq!(show(libc::RLIM_INFINITY, 512), "unlimited");
    }
}
