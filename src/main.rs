use std::{
    env,
    io::{self, Write},
    process,
};

use crate::{
    diagnostic::Diagnostics,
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
mod function;
mod guard;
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
    // Until the shell starts and has its own.
    let diagnostics = Diagnostics::new(posix);

    let invocation = match Invocation::parse(env::args()) {
        Ok(invocation) => invocation,
        Err(message) => {
            diagnostics.eprint(&crate::error::Error::from(message));
            eprintln!("{USAGE}");
            process::exit(2);
        }
    };

    let code = Executor::start(invocation, &diagnostics);

    let _ = io::stdout().flush();
    process::exit(code);
}
