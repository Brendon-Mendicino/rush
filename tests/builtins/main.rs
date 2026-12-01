//! The built-in utilities, one module per built-in. All of them are compiled into
//! a single test binary: `cargo test --test builtins [<builtin>::]`.

#[path = "../common/mod.rs"]
mod common;

mod alias;
mod bg;
mod r#break;
mod cd;
mod colon;
mod command;
mod r#continue;
mod dot;
mod eval;
mod exec;
mod exit;
mod export;
mod r#false;
mod fc;
mod fg;
mod getopts;
mod hash;
mod help;
mod jobs;
mod kill;
mod newgrp;
mod pipeline;
mod pwd;
mod read;
mod readonly;
mod redirections;
mod r#return;
mod set;
mod shift;
mod special;
mod times;
mod trap;
mod r#true;
mod r#type;
mod ulimit;
mod umask;
mod unalias;
mod unset;
mod wait;
