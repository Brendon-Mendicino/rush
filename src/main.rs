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
mod diagnostic;
mod error;
mod executor;
mod expansion;
mod history;
mod invocation;
mod job;
mod lines;
mod nix;
mod pattern;
mod shell;
mod source;
mod syntax;
mod tokenizer;
mod waiter;

fn main() {
    // The format of an error in the shell's own arguments: before they are
    // parsed, so `--posix` is looked for among the leading options.
    let posix = env::var_os("POSIXLY_CORRECT").is_some()
        || env::args()
            .skip(1)
            .take_while(|arg| arg.starts_with(['-', '+']))
            .any(|arg| arg == "--posix");
    diagnostic::set_posix(posix);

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
