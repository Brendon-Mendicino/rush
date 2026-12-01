use std::{
    env,
    io::{self, Write},
    process,
};

use crate::{
    executor::Executor,
    invocation::{Invocation, USAGE},
};

mod alias;
mod builtin;
mod cmd_runner;
mod error;
mod executor;
mod expansion;
mod history;
mod invocation;
mod job;
mod nix;
mod pattern;
mod shell;
mod syntax;
mod tokenizer;
mod waiter;

fn main() {
    let invocation = match Invocation::parse(env::args()) {
        Ok(invocation) => invocation,
        Err(message) => {
            crate::error::Error::from(message).eprint();
            eprintln!("{USAGE}");
            process::exit(2);
        }
    };

    let code = Executor::start(invocation);

    let _ = io::stdout().flush();
    process::exit(code);
}
