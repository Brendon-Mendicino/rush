# Built-in utilities: plan and TODO

Reference: POSIX.1-2017 (Issue 7, 2018 edition), local copies in `docs/`:

| What | Where |
|---|---|
| Shell Command Language, incl. §2.14 Special Built-Ins, §2.9.1 Command Search, §2.8.1 Consequences of Errors, §2.12 Execution Environment | `docs/The Open Group Base Specifications Issue 7, 2018 edition_files/mindex.html` |
| §1.6 Regular Built-In Utilities table | `docs/utilities/V3_chap01.html` |
| Regular built-ins (one page each) | `docs/utilities/<name>.html` |
| `chmod` symbolic modes (used by `umask`) | `docs/utilities/chmod.html` |
| §3.204 Job Control Job ID (`%%`, `%+`, `%-`, `%n`, `%str`, `%?str`) | `docs/basedefs/V1_chap03.html` |
| §12.2 Utility Syntax Guidelines (option parsing) | `docs/basedefs/V1_chap12.html` |

## The two kinds of built-ins

**Special built-ins (§2.14):** `break` `:` `continue` `.` `eval` `exec` `exit` `export` `readonly` `return` `set` `shift` `times` `trap` `unset`
- Found **before** functions and PATH. They can't be overridden.
- `VAR=x special-builtin`: the assignment **persists** in the shell after the built-in finishes (`x=y :` sets `x`).
- An error, including a redirection error, **exits a non-interactive shell** (§2.8.1). An interactive shell stays up and the status is non-zero.
- They don't need to be exec-able.

**Regular built-ins (§1.6):** `alias` `bg` `cd` `command` `false` `fc` `fg` `getopts` `hash` `jobs` `kill` `newgrp` `pwd` `read` `true` `type` `ulimit` `umask` `unalias` `wait`
- Found after functions and before the PATH search (§2.9.1 step 1d).
- `VAR=x regular-builtin`: the assignment applies **only while the built-in runs**.
- An error never exits the shell.

Command search order (§2.9.1): if the name has no `/`, check special built-in → function → regular built-in → PATH (127 when not found). A name with a `/` is always exec'd.

`echo`, `printf` and `test`/`[` are ordinary utilities that shells usually build in for speed. They're optional, and PATH already finds them.

---

## What exists today (`src/builtin/`)

The dispatch is `Executor::unsub_command` → `expand_command` (expands the words, finds the built-in with `builtin::find`) → `run_simple_command` → `Executor::run_builtin`, which runs the built-in **in the shell process**, or in a forked child inside a pipeline of more than one command. A built-in has the signature `fn(&mut Builtin) -> BuiltinResult` and gets stdin/stdout/stderr, argv, `&mut Shell` (all the shell variables) and `&mut JobTable` (the jobs). Arguments are parsed with clap (`Builtin::parse`).

Problems with this setup, found by reading the code:
1. ~~Redirections are ignored.~~ Done (0.4): a built-in's redirections are applied to the shell while it runs, then undone.
2. ~~Pipelines are wrong.~~ Done: in a pipeline of more than one command a built-in runs in a forked child (0.5), so `exit 1 | cat` and `cd /tmp | cat` don't affect the shell and its output goes into the pipe. Outside a pipeline it runs in the shell, with its redirections applied for its duration (0.4).
3. ~~`VAR=x` prefixes are dropped~~ Done (0.6): they stay in the shell for a special built-in, and last while a regular one runs.
4. ~~Built-ins can't change shell state.~~ Done: `Builtin` carries `shell: &mut Shell` and `jobs: &mut JobTable` (0.1).
5. ~~Errors are silent and map to odd codes.~~ Done: built-ins return `Result<Status, Error>` and `builtin::run` reports errors centrally (see 0.3).
6. **clap is not POSIX.** It adds `--help`/`--version`, uses its own error format, treats `-1` as an option, and can't parse `+o`, `-9` or `-SIGNAME`.
7. ~~**`exit` calls `std::process::exit`.**~~ Done: `exit` unwinds (`ExecStatus::Exit`, see 0.2), so the EXIT trap runs and only the forked child of a subshell or pipeline command leaves.

| Built-in | Status |
|---|---|
| `cd` | Complete, apart from options after the operand (`cd dir -P`, see 0.7). Tests are in `tests/builtins/cd.rs`. |
| `exit` | Complete. `exit [n]` returns `Status::Exit`, which the executor turns into `ExecStatus::Exit`, unwinding to the top of the process (the shell, or the forked child of a subshell or a pipeline command), where the EXIT trap runs. Tests are in `tests/builtins/exit.rs`. |
| `env` | **Not a POSIX built-in.** It ignores its arguments (`env A=1 cmd` doesn't work), prints unexported variables too, and its order is random (HashMap). → Remove it so `/usr/bin/env` runs. Its listing job belongs to `set` and `export -p`. |
| all the others | Stubs in `src/builtin/<name>.rs` (synopsis + spec link) that print `rush: <name>: not implemented yet` and return 1. They're listed in `tests/builtins/not_implemented.rs`; remove a name from there once it's implemented. |
| `exec` | Complete. In a pipeline it replaces only that command's child. Tests are in `tests/builtins/exec.rs`. |
| `eval` | Complete. Tests are in `tests/builtins/eval.rs`. |
| `:` | Complete. Tests are in `tests/builtins/colon.rs`. |
| special vs regular | The prefix and error rules of 0.6 are tested in `tests/builtins/special.rs`. |
| `true`, `false` | Complete. Tests are in `tests/builtins/{true,false}.rs`. |
| `pwd` | Complete. Tests are in `tests/builtins/pwd.rs`. |
| `export`, `readonly`, `unset` | Complete. The first invalid name or readonly variable stops the built-in, and a script exits (special built-in error). The `-p` listings quote every value (`export X='v'`), and rush reads them back. Tests are in `tests/builtins/{export,readonly,unset}.rs`; the readonly assignment errors are tested in `readonly.rs`. |
| `help` | Not POSIX, like bash's. `help` lists the built-ins with the first line of their help, `help name...` prints their help, the same as `name --help`. Tests are in `tests/builtins/help.rs`. |
| `jobs`, `fg`, `bg`, `wait`, `kill` | Complete on top of the job table (0.1). Tests are in `tests/builtins/{jobs,fg,bg,wait,kill}.rs`, the shell's own job reports and Ctrl-Z in `tests/job_control.rs`. |
| `newgrp` | Not a built-in (no stub either): PATH finds `/usr/bin/newgrp`. |

---

## Plan

### Phase 0: infrastructure (do this first; every built-in depends on it)

- [x] **0.1 Built-in context with mutable state.** `Builtin` carries `shell: &mut Shell` and `jobs: &mut JobTable` (`job.rs`), the executor's table of background and stopped jobs. stdin/stdout/stderr stay `dyn Read`/`dyn Write` so tests can capture them.
  - `JobTable` is a `BTreeMap` from job number to `JobEntry` (the `Job`, its command text, whether its last change was reported). A new job gets the highest number + 1, so numbering starts again from 1 once the table is empty (bash/dash).
  - The current/previous job (`+`/`-`): a stopped job first, then the most recently started, stopped or resumed one (a stamp on each entry).
  - Job IDs (XBD §3.204) are parsed by the built-ins (`builtin::parse_job_id`, a clap `value_parser`) into `JobId` (`Current`, `Previous`, `Number`, `Prefix`, `Contains`); the table only looks them up (`JobTable::find`).
  - The command text is the AST printed back (`Display` for the syntax nodes in `syntax.rs`), like bash does.
  - A forked child keeps a snapshot of the table, so `jobs | cat` and `$(jobs -p)` list the shell's jobs; it can't wait on them, and without job control `fg`/`bg` refuse.
- [x] **0.2 Control-flow result.** `builtin::Status` is `Exited(i32) | Exit(i32) | Return(i32) | Break(n) | Continue(n) | Eval(String) | Exec(Vec<String>)`; `Eval` and `Exec` are already handled. Done: the type, and `Break`/`Continue`, carried out by `Executor::jump` (an `ExecStatus::Jump(LoopControl)` status the enclosing loop takes, see `break`). `Return` is unwound (`ExecStatus::Return`, see `return`). `Exit` is unwound too (`ExecStatus::Exit(code)`: a jump that `Executor::finish` takes at the top of the process, which runs the EXIT trap and leaves with the code; `Executor::handle`, `return` outside a function and a `set -e` exit give the same status instead of leaving at once; `Executor::start`/`update` take it at the top of the REPL, a `-c` string and a script; a forked child ends with `finish` too).
- [x] **0.3 Error convention.** Built-ins return `Err(builtin::Error)`, and `builtin::run` writes `rush: <name>: <msg>` on the built-in's stderr with status 1, `Error::new(status, …)` for another status, or 2 for clap usage errors (`--help` → stdout, 0). Use `?`, `.context(what)` on `io::Result`, and `bi.report()` for errors after which the built-in continues. The `128+errno` mapping is gone.
- [x] **0.4 Redirections for in-process built-ins.** `RedirectGuard::open` opens the files, saves every fd the redirections touch, applies them to the shell with `dup2`, and puts the fds back when the guard is dropped, after the built-in (`run_builtin` owns the guard). `exec` without a command keeps them (`RedirectGuard::keep`). The saved copies, like the files the shell opens, go above the highest fd the command names (`RedirectController::floor`), never on a number the user wrote; the shell's terminal copy is moved out of the way when a redirection targets it (`exec 10>log`).
- [x] **0.5 Built-ins in pipelines.** When a built-in isn't the only command (`PipelineState::in_pipeline`, set once by `schedule_pipeline` for every command of a pipeline of more than one), `run_simple_command` runs it through `fork_child`, which sets up the pipe fds, applies its redirections, puts it in the job's process group and ends it with `_exit(status)`. `Executor::run_builtin` itself doesn't know about pipelines. Built-ins inside `( )`, `&` and `$(...)` run in a forked child too. Tests are in `tests/builtins/pipeline.rs`.
  - A built-in's stdin is an unbuffered `nix::FdReader` on fd 0, not `io::stdin()`: the global buffered stdin may hold script lines the REPL read ahead (in the shell, and copied into a forked child), which `read` must not see.
- [x] **0.6 Classification and lookup order.** `BUILTINS` maps each name to a `BuiltinDef { kind: Kind::Special | Kind::Regular, run }`, and `builtin::find(name)` looks it up. The order of §2.9.1 is special → functions → regular → PATH; `builtin::find` finds both kinds, and `Executor::expand_command` puts the functions (`Shell::functions`) between them: a special built-in wins over a function (which can't even be defined with that name, like dash), a function over a regular built-in and a program.
  - Special built-ins: the `VAR=x` prefixes are assigned to the shell for good (`ShellEnv::assign`, keeping the attributes of an existing variable; a new one is not exported, which §2.9.1 leaves unspecified). An error exits a non-interactive shell with the built-in's status (`Error::outcome`, carried out by `Executor::carry_out`); so do a redirection error on one, a syntax error in `eval` (2) and an `exec` whose command can't run (127/126). In a forked child (subshell, pipeline command, `$(...)`) only the child exits. An interactive shell goes on.
  - Regular built-ins: the prefixes are set exported while the built-in runs and put back afterwards (`Shell::set_temporarily` returns a `TempVarsGuard`, which restores them when dropped). TODO: what happens when the built-in itself changes one of them (`PWD=/x cd`, `VAR=x read VAR`, a `command unset VAR`), see the doc of `TempVarsGuard`. Their errors never exit the shell.
  - "Error" is an `Err` returned by the built-in (`builtin::run` gives back `Err(status)`); `bi.report` followed by `Ok(Status::FAILURE)` is a failure but not an error. The stubs work that way, so a special built-in that isn't implemented yet doesn't exit a script.
  - `command` strips the special properties (§2.9.1, `SimpleCommand::plain`). A syntax error in the script itself exits a non-interactive shell too (§2.8.1, `error.rs`), like variable assignment errors (readonly, 0.8).
- [x] **0.7 POSIX option syntax.** clap is kept: it already follows most of the Utility Syntax Guidelines 3–10 (grouped `-abc`, option-arguments attached or separate, `--`, a bare `-` as an operand). The settings every built-in shares are in one place, `builtin::command`: the built-in's name in the usage and errors, `--help` only (`-h` is an invalid option), and repeated options allowed, the last one wins (`pwd -PP`).
  - Every built-in, stubs included, has a clap `Args` struct, also when it doesn't parse its arguments (`:`, `true`, `false`, `eval`, `exec`): its doc comment is the help text. `BuiltinDef.command` keeps it, for `help` (a new built-in, like bash's) and for `--help`, which `builtin::run` handles as the first argument of any built-in.
  - `builtin::parse_options(args, spec, usage)` is the hand-written POSIX parser (Guideline 3-10: grouped flags, `getopts`-style spec with `:`, attached or separate option-arguments, options only before the first operand, `--`, lone `-` an operand; errors are status 2 `-x: invalid option` / `-f: option requires an argument` plus `usage:`), used by `cd`, `pwd`, `umask`, `ulimit`; other clap-free built-ins may reuse it. Still to do: `+x` options for `set`.
- [x] **0.8 Variables model (`shell.rs`).** A `Var` is a `Value` (`Unset` or `Set(String)`, where `Set("")` is null) plus two independent attributes, `VarAttr { exported, readonly }`: every one of the 8 combinations can happen (the table is in the doc of `Var`). `export X`/`readonly X` before X has a value give an `Unset` variable with an attribute; a variable `Unset` without attributes is never stored. `ShellEnv` is a `BTreeMap`, so `iter()` is sorted for `set`/`export -p`/`readonly -p`.
  - Operations: `assign` (keeps the attributes), `export(name, Option<value>)`, `set_readonly(name, Option<value>)`, `unset`, `check_assignable`. Changing or unsetting a readonly variable returns a `ReadonlyError` (`X: readonly variable`).
  - A readonly variable is a *variable assignment error* (§2.8.1, `Kind::Assignment`, `Executor::handle`): in an assignment, in the prefix of a special or regular built-in and in the prefix of a program (§2.9.1: the program doesn't run). A non-interactive shell exits with 1, an interactive one fails with 1; for a program in a pipeline, only that command fails. `cd` with a readonly `PWD`/`OLDPWD` fails after changing directory.
  - `shell::quote` formats a value for reinput (`'...'` with `'\''`).
  - The `export`, `readonly` and `unset` built-ins use it; the assignment errors are tested end to end in `tests/builtins/readonly.rs`.
- [x] **0.9 Shell state.** `Shell` (`shell.rs`) holds what the special parameters read, and the executor expands them (`Executor::parameter`, `Parameter` in `syntax.rs`):
  - `name` (`$0`), `positional` (`$1`…, `$#`, `$@`, `$*`), `last_status` (`$?`, set after each pipeline, 0 after `&`, 2 after a syntax error; a command without a command name gets the status of its last command substitution), `pid` (`$$`, kept by subshells), `last_async` (`$!`).
  - `options: BTreeSet<ShellOption>` (`$-`, `set -o`/`+o`): changed by `Shell::set_option` (`set`, the command line); `Monitor` is on when interactive with a terminal, and `job_control()` (not `is_interactive`) decides whether jobs get groups and the terminal. Each option's behavior is listed under `set`.
  - `aliases` (`alias`/`unalias`, substituted by `alias::substitute`) and the hash table (`hash`, `Shell::hash_table`, kept in step with `PATH`). `traps` (`TrapCondition` → `TrapAction`) is filled by `trap` through `Shell::set_trap`, which also sets the signal's disposition (`apply_signal`).
  - At startup: `PWD` kept from the environment only when it is absolute, without `.`/`..`, and names the working directory, otherwise the real path; `PPID`; `OPTIND=1`; `IFS` set to space, tab, newline (the environment's is ignored).
  - The shell's arguments (`invocation.rs`): `rush script args`, `rush -c string [name [args]]`, `rush -s args`, and the option letters. The exit status is `$?` at the end of the input.

### Phase 1: built-ins that need no new grammar
`:` `true` `false` `pwd` `cd` `exit` `export` `readonly` `unset` `set` (listing + option flags) `umask` `ulimit` `times` `type` `command` `hash` `eval` `exec`

### Phase 2: job control (needs `&`, a job table, and job IDs)
`jobs` `fg` `bg` `wait` `kill`

`&` works: `Executor::async_list` forks the list and puts the job in the job table (0.1), which is updated before each prompt (and before each command when non-interactive). The job number, the command text, the current/previous (`+`/`-`) job, the "reported" flag and the `%` job IDs are done, and so are `jobs`, `fg` and `bg`.

The shell reports jobs in the `jobs` format: a foreground job that stops (`[1] + Stopped (SIGTSTP) sleep 30`) right away, a background job that completed or changed state before the next prompt, then it drops the completed ones. `cmd &` prints `[1] <pid>` (POSIX Issue 8, bash, dash). All of it only with job control: a non-interactive shell says nothing and keeps the completed jobs until `jobs` reports them.

Job control is complete: `set -m`/`-b`, `wait`, `kill`, the known pids, the `{CHILD_MAX}` cap and the stop of lists by Ctrl-Z are done.

### Phase 3: built-ins that need language features
| Built-in | Needs |
|---|---|
| `getopts` (done) | `OPTARG`, its own option parser (the positional parameters and `OPTIND=1` exist) |
| `read` (done) | IFS field splitting (§2.6.5). Its stdin is already unbuffered (`nix::FdReader`, 0.5), so it doesn't swallow the script lines after its own, as long as it reads byte by byte up to the newline. |
| `.` (dot) | ~~executing a file in the current env~~ Done: `Status::Source(contents)`, run as a dot script by `Executor::run_scope` |
| `alias`, `unalias` (done) | ~~alias substitution (§2.3.1), including "value ending in a blank ⇒ check the next word too"~~ Done: `src/alias.rs`, text rewrite + reparse |
| `trap` | ~~signal handling, the EXIT trap, and resetting traps in subshells~~ Done: `nix::SigHandler::Catch` records the signal (`nix::take_pending`) and pokes a self-pipe (`nix::set_wake_fd`), `Executor::run_traps` runs the actions |
| `return` | ~~functions and dot scripts~~ Done |

### Phase 4: low priority
`newgrp` (leave it to `/usr/bin/newgrp`), and optional speed built-ins (`echo`, `printf`, `test`/`[`).

### Tests
Put end-to-end tests in `tests/builtins/<name>.rs`, registered with `mod <name>;` in `tests/builtins/main.rs` and importing helpers from `crate::common`. Use `common::run_shell` for non-interactive tests and `common::pty::InteractiveShell` for `fg`/`bg`/`jobs`/Ctrl-Z. Every built-in should be tested with a redirection (`pwd >f`) and inside a pipeline (`pwd | cat`, `cd / | cat; pwd`).

---

## TODO per built-in

Legend: `[x]` already works · `[ ]` to do. Spec page in brackets.

### Special built-ins [mindex.html §2.14]

#### `:` (colon)
- [x] `: [arg...]`: do nothing, exit 0; arguments are ignored, with no options and no special `--` (the shell expands them once expansion exists)
- [x] `: >file` creates/truncates the file (the executor opens a built-in's redirection files); a failed redirection → status 1
- [x] `x=y :` keeps `x` (special-built-in assignment rule, 0.6)
- [x] a failed redirection exits a non-interactive shell (0.6)

#### `break [n]` / `continue [n]`
- [x] work in `for`, `while` and `until` loops, also from a `while`/`until` condition (`Executor::loop_step`); tests in `tests/builtins/{break,continue}.rs`
- [x] `n` defaults to 1; if `n` > the number of enclosing loops, use the outermost one (`Executor::jump` clamps it to `loop_depth`, counted by `LoopGuard`); outside a loop they do nothing, status 0 (dash, bash)
- [x] `n` not an integer ≥ 1 → a usage error, status 2, which exits a script (special-built-in error, like dash): `parse_loop_count`
- [x] "enclosing" means lexical: not across a function body or a dot script (`Executor::run_scope` saves and resets `loop_depth`), like dash. Traps are still to do; `eval break` leaves the loop around it, like in dash and bash. In a forked child (`(break)`, `break | cat`, `$(break)`) only the child stops, like dash
- [x] `continue`: take the next `for` value
- [x] `continue`: re-run the `while`/`until` condition, also from the condition itself

#### `.` (dot) `. file`
- [x] if `file` has no `/`, search PATH (the file doesn't need to be executable); never fall back to the cwd (an empty `PATH` entry is the cwd, as in any `PATH` search)
- [x] run its commands in the **current** environment (`Status::Source(contents)`, `Executor::run_scope` + `execute_str`; no extra arguments, like POSIX)
- [x] file not found or unreadable: a special built-in error with status 2 (dash): a non-interactive shell exits, an interactive one prints it
- [x] parse error in the file → status 2, an error of `.` like in `eval`
- [x] status = the last command run, or 0 if nothing ran
- [x] `return` inside it stops the dot script

#### `eval [arg...]`
- [x] join the arguments with a single space, then parse and execute in the current environment (returns `Status::Eval(program)`, and the executor runs it through `Executor::execute_str`)
- [x] no arguments, or only empty ones → 0
- [x] its status is the status of the program; an interruption (SIGINT) stays visible to the surrounding and-or list
- [x] parse error → `rush: syntax error`, status 2
- [x] parse error exits a non-interactive shell with status 2 (special-built-in error, 0.6)
- [x] `x=y eval …` keeps `x` (0.6)

#### `exec [command [arg...]]`
- [x] returns `Status::Exec(argv)`; the executor does the work because it has the redirections and the prefixes (`Executor::exec`)
- [x] no command: apply the redirections **permanently** to the shell (`exec 3<f`, `exec 4>f`, `exec 5<&0`, `exec 3<&-`, `exec >log`, `exec 2>err`), status 0
- [x] with a command: replace the shell (`execvp`), without forking; exported variables plus prefixes (`foo=bar exec cmd`) go into its environment; it keeps the shell's pid, process group and terminal
- [x] restore the job-control signals to default before exec'ing
- [x] command not found → 127; not executable → 126; the shell goes on with its fds and signals put back (`RedirectGuard`)
- [x] a leading `--` is skipped
- [x] a failed exec (127/126) or a redirection error (1) exits a non-interactive shell (0.6); `x=y exec …` keeps `x` when the exec fails
- [x] inside a multi-command pipeline it replaces only that command's child (`exec echo a | cat`)
- [x] `exec <file`: the shell's stdin is read by `nix::read_line`, nothing past the newline (byte by byte on pipes/ttys, `lseek` back on files), so the commands after `exec <file` come from the file and `exec cmd` loses no read-ahead

#### `exit [n]`
- [x] `exit n` ends the shell with status `n`
- [x] no `n` → status of the last command (`$?`), not 0
- [x] unwind through a control-flow result instead of `std::process::exit`, flushing stdout: `ExecStatus::Exit`, taken by `Executor::finish`
- [x] in a subshell, exit only that subshell (`(exit 3)`: the subshell is a forked child)
- [x] in a pipeline element, exit only that element (`exit 3 | cat` and `cat | exit 3` don't kill the shell)
- [x] run the EXIT trap first, except when `exit` is called from inside the EXIT trap (the trap is taken out of the table before it runs, so it runs once; also on `set -e`, a fatal error and the end of the input; not on `exec`, like dash). Without `n` inside the trap the status is `$?`, the one that triggered the exit; an `exit n` there changes the shell's status, like dash
- [x] `n` is taken modulo 256 (`exit 256` is 0, like dash); not an unsigned decimal number (`abc`, `-1`) is `Illegal number: x`, status 2, which exits a script; extra operands are ignored (dash)
- [x] drop clap's `--help`: `exit` parses its operand by hand and `builtin::run` skips `--help` for `exit` and `trap` (`exit --help` is an illegal number, like dash; `help exit` still works)

#### `export name[=word]...` / `export -p`
- [x] give each name the export attribute; `name=word` also assigns
- [x] `export X` with X unset: mark it exported with no value
- [x] invalid name (`syntax::is_valid_name`; UTF-8 letters and digits are allowed) → error, exit >0
- [x] assigning to a readonly variable → error
- [x] `-p`: `export name='value'` for set variables, `export name` for unset ones, sorted, quoted for reinput
- [x] no arguments: unspecified, so behave like `-p`
- [x] support `--`
- [x] the `-p` output can be read back

#### `readonly name[=word]...` / `readonly -p`
- [x] add `readonly` to `VarAttr`; `name=word` assigns first
- [x] any later assignment (`x=1`, `x=1 cmd`, `export x=`) → variable assignment error
- [x] the same for `read x`, `getopts` and `for x`: an assignment error (status 1, `x: readonly variable`)
- [x] `unset x` on a readonly variable → error
- [x] `-p`: `readonly name='value'` / `readonly name`, sorted and quoted
- [x] no arguments → behave like `-p`

#### `return [n]`
- [x] needs functions / dot scripts
- [x] stop the current function or dot script; `$?` = `n` (modulo 256), or the last status if `n` is missing; `n` not an unsigned integer is a usage error (status 2, exits a script, like dash's "Illegal number"). Outside a function or script a non-interactive shell exits with the status, like dash (bash complains and goes on); an interactive one only gives the status
- [x] in a trap action, the "last command" is the one before the trap: `$?` is the status before the action (`Executor::run_traps`), so `return` without `n` in an action returns it; a `return` in an action leaves the function in progress

#### `set`
- [x] no arguments: print every shell variable as `name='value'`, sorted (locale collation; byte order is fine), quoted for reinput
- [x] `set -- a b c`: replace the positional parameters, update `$#`; a bare `set --` clears them (a bare `-` ends the options too)
- [x] `set a b c` (first argument isn't an option) → set the positional parameters
- [x] parsed by hand (clap has no `+x`): `-x`/`+x` grouped, `-o name`/`+o name`; a lone `-` also turns off `-x` and `-v`; `-m` without a terminal is reported ("can't access tty; job control turned off", status 1, option stays off, like dash)
- [x] option flags in `-x`/`+x` form, groupable (`-eu`):
  - [x] `-a` allexport: `ShellEnv::allexport`, applied by `assign` (every assignment path) and `set_readonly NAME=value`, like dash; `export`/`${x=}`/`for`/arithmetic go through `assign`
  - [x] `-b` notify: `Executor::wait_for_input`: an interactive shell with job control waiting for a line `poll`s stdin and a self-pipe that a `SIGCHLD` handler (`nix::catch_sigchld`, installed only for the wait, `SA_RESTART`) writes to; on a change it prints the `jobs` line on a line of its own and the prompt again. Single-threaded, tty only
  - [x] `-C` noclobber: `>` opens with `O_EXCL` (`File exists`), an existing non-regular file (`/dev/null`) is opened without truncation, `>|` (`OpenKind::Clobber`) and `>>` are not affected
  - [x] `-e` errexit: `wait_pipeline` exits when a pipeline fails and `errexit_ignored == 0`; `errexit_ignoring` counts the `if`/`elif`/`while`/`until` conditions, the `!` pipelines and the left side of `&&`/`||`; functions, groups and subshells called there inherit it (like dash); a pipeline's non-last commands never count
  - [x] `-f` noglob (`expansion::split_and_glob`)
  - [x] `-h`: state only (`hashall`, shown in `$-` like dash)
  - [x] `-m` monitor: `Shell::job_control()` is independent of `is_interactive`; `set -m` needs a tty on stdin and runs `init_job_control` once, `set +m` in a non-interactive shell restores the signals (an interactive one keeps ignoring them, `ignores_job_signals`, and children get the defaults)
  - [x] `-n` noexec: `wait_pipeline`/`async_list` skip (`Shell::noexec`, ignored when interactive); syntax errors still reported
  - [x] `-u` nounset: see TODO.md §8
  - [x] `-v` verbose: `Executor::echo_input` on each line read (REPL, scripts) and the `-c` string; not `eval`/`.` text
  - [x] `-x` xtrace: `Executor::trace` before each simple command (also functions, built-ins) and bare assignment: expanded `PS4` (default `+ `, not traced itself), `VAR=x` prefixes then words, quoted when needed like bash (dash prints them raw)
- [x] `-o name` / `+o name`: allexport errexit ignoreeof monitor noclobber noglob noexec nolog notify nounset verbose vi xtrace (`ignoreeof`: Ctrl-D prints `Use "exit" to leave the shell.`, up to 10 in a row like bash; `nolog`, `vi` state only)
- [x] `set -o`: print the current settings (any format); `set +o`: print them as `set -o x`/`set +o x` commands
- [x] invalid option → >0 (special-built-in error, status 2)

#### `shift [n]`
- [x] needs positional parameters
- [x] `n` defaults to 1; `$1 ← $(1+n)` …; update `$#`; `n = 0` changes nothing
- [x] `n` > `$#` or invalid → error, status ≠ 0 (a special built-in error: a non-interactive shell exits, like dash)

#### `times`
- [x] `nix::process_times` (`times(2)`, ticks divided by `sysconf(_SC_CLK_TCK)`); prints `"%dm%fs %dm%fs\n%dm%fs %dm%fs\n"` (shell user/sys, then children), six decimals like dash; arguments ignored

#### `trap`
- [x] `trap action cond...`: store the action string and run it like `eval` (`execute_str`) when the condition fires; `--` is skipped, any other option is `Illegal option` (status 2, like dash, so `trap -p` fails)
- [x] `trap - cond...` and `trap N cond...` (first operand an unsigned integer) → reset to default; a single operand is a condition to reset (dash), except a lone `-` (`-: bad trap`)
- [x] `trap '' cond...` → ignore the signal (`SIG_IGN`: also inherited by the programs and subshells, which keep it)
- [x] conditions: `EXIT`/`0` and signal names without `SIG` (also `SIG`-prefixed and any case, `nix::Signal::from_name`, which `kill` will reuse); numbers are accepted for every signal (`Signal::try_from`), not only the XSI ones
- [x] `$?` after the trap action = its value before the action
- [x] EXIT trap runs on `exit` and at EOF, in the environment of the last command (see `exit`)
- [x] no operands: print `trap -- 'action' COND` lines (EXIT first, then by signal number), quoted for reinput with `shell::quote`; ignored ones are `trap -- '' COND`
- [x] entering a subshell resets non-ignored traps to default (`Shell::reset_traps`, from `Executor::enter_child`: subshells, pipeline commands, `&`, `$(...)`); ignored ones stay. Unlike POSIX allows, `$(trap)` doesn't list the parent's traps either (dash)
- [x] non-interactive: signals that were ignored when the shell started can't be trapped (`Shell::startup_ignored`; a trap on one is silently not set; so are `SIGINT`/`SIGQUIT` in an `&` child without job control, which ignores them; `SIGPIPE` doesn't count, Rust's runtime ignores it)
- [x] interactive shell: a trap on INT/QUIT/TSTP/TTIN/TTOU coexists with `JOB_CONTROL_SIGNALS` being ignored: `Shell::apply_signal` catches it while it is trapped and ignores it again on reset; the programs still get the default in `pre_exec`, except for a `trap ''` (`Shell::keeps_ignored`). With job control Ctrl-C reaches only the foreground job, so the trap on INT runs for a Ctrl-C at the prompt (not after a job killed by it; bash does)
- [x] invalid condition → `COND: bad trap`, status 1, the other conditions are still set (not a special built-in error, like dash); KILL and STOP are rejected (`cannot be trapped`, status 1; dash accepts and ignores them)
- [x] handling: `SigHandler::Catch` (`sigaction` with `SA_RESTART`) sets a bit in an atomic (`nix::take_pending`) and writes to the wake pipe (`nix::set_wake_fd`); the actions run between commands (after each pipeline in `wait_pipeline`, so after a foreground job returns) and while the shell waits for a line on stdin (`Executor::wait_for_input`, which shares its `poll(2)` and pipe with `set -b`). A signal that arrives while a foreground program runs is delivered to it (default action in the child) and the trap runs after it. For `wait` (later): `SA_RESTART` makes `waitpid` restart, so it should poll the wake pipe (or check `nix::has_pending`) and return > 128 when `run_traps` ran something

#### `unset [-fv] name...`
- [x] `-v` (default): remove the variable and its export; a name that isn't set is not an error
- [x] `-f`: remove a function (a missing one is not an error). Without `-f`/`-v` only the variable is unset, like dash (bash also unsets a function when there is no such variable, which POSIX leaves open)
- [x] readonly variable → error, exit >0
- [x] support `--`

### Regular built-ins [docs/utilities/*.html]

#### `alias [name[=string]...]`
- [x] alias table in `Shell` (`aliases`, a `BTreeMap`)
- [x] `alias name=value` defines; `alias name` prints `name='value'`; no arguments prints all of them sorted, quoted for reinput (`shell::quote`); an invalid name (blank, quote, operator character, `/`) is reported, status 1 (bash; dash accepts anything); `-p` is accepted (bash)
- [x] a `name` with no alias → status 1, and the other operands still get processed
- [x] alias substitution (§2.3.1) in `src/alias.rs`, on the text before the real parse: `alias::substitute` parses the input with the tokenizer looking for aliases (`Tokenizer::alias_word`, called by `cmd_name`/`cmd_word` for a command name and by `cmd_suffix` for the words after an alias whose value ends in a blank), rewrites the first one found and parses again, until none is left; the recursion guard keeps the range of each value substituted (an alias isn't substituted inside its own value). `Executor::execute_lines` does it for every input, so it works in the REPL, scripts, `eval`, `$(...)`, and function bodies (substituted when the function is defined, like dash). Aliases defined by a command are not seen by the commands read with it (same line, same compound command: dash too); in a `-c`/`eval` string of several lines dash does see them on the later lines, rush does not (the string is parsed whole)
- [x] subshells inherit aliases (fork); a subshell's changes are lost. Tests: `tests/builtins/alias.rs`, `tests/aliases.rs`

#### `bg [job_id...]`
- [x] job control must be enabled (interactive), otherwise `rush: bg: no job control`, 1
- [x] default job: the current one (a stopped job first); `%` job IDs
- [x] send SIGCONT to the process group and mark it running (`Waiter::bg`); it becomes the most recent job
- [x] a job that's already running in the background → no-op, 0; a completed one → `job has terminated`, 1
- [x] print `"[%d] %s\n"` (job number, command)
- [x] the pid becomes "known" (`wait`, `kill`): the job stays in the table, whose pids are the known ones; `$!` is not changed (like bash and dash)
- [x] job control follows `set -m` (`Shell::job_control()`)

#### `cd [-L|-P] [directory]` / `cd -`
- [x] `cd dir`, `cd` → `$HOME`, `cd -` → `$OLDPWD`
- [x] step 9: a curpath of `PATH_MAX` or more is made relative to `PWD`
- [x] a stale `PWD` inherited from the environment is ignored (falls back to `getcwd`)
- [x] `cd x | cat` doesn't change the shell's directory (0.5)
- [x] `cd >file`, `cd x 2>err` (0.4)
- [x] HOME unset or empty and no operand: the behavior is implementation-defined; print an error and return 1 instead of calling `chdir("")`
- [x] CDPATH search when the operand doesn't start with `/`, `.` or `..` (an empty entry means `.`); print the new directory when a non-empty CDPATH entry was used
- [x] `-L` (default): build `curpath` from `$PWD` + the operand, canonicalize it logically (drop `.`, fold `x/..`, and check that `x` is a directory before folding)
- [x] `-P`: physical path, resolving symlinks; set PWD to what `pwd -P` would print
- [x] last of `-L`/`-P` wins
- [x] set `PWD` and `OLDPWD` in the shell vars (they're exported, so children see the new values)
- [x] `cd -` ≡ `cd "$OLDPWD" && pwd` (prints the new directory); OLDPWD unset → error
- [x] on failure: `rush: cd: <dir>: <strerror>`, status 1, and the cwd stays the same
- [x] `builtin::parse_options` (0.7) instead of clap: `cd dir -P` is "too many arguments" (status 2; dash ignores the extra operand, bash fails too), `-x` is `rush: cd: -x: invalid option` + usage, status 2. The clap `Args` stays for the help text only (`--help` as first argument, central)

#### `command [-p] [-v|-V] command_name [arg...]`
- [x] no options: run `command_name` while skipping function lookup; a special built-in loses its special properties (assignments don't persist, errors don't exit the shell). Done by the executor, not the built-in: `Executor::expand_command` strips `command [-p] [--]` (`command_operand`; `command command x` too, not when a function is called `command`) and sets `SimpleCommand::plain`, which skips the functions, makes `run_builtin` treat a special built-in as regular (`kind`) and keeps a redirection error from exiting. The built-in itself only handles `-v`/`-V` and the no-operand case (status 0)
- [x] `-p`: search with the default PATH (`nix::default_path`, `confstr(_CS_PATH)`, or `/usr/bin:/bin`); the hash table is neither read nor written
- [x] `-v`: print the absolute path for a PATH utility; just the name for a built-in, function, or reserved word; the `alias name='…'` line for an alias; nothing and status 127 if not found. Only the first name is looked at (dash)
- [x] `-V`: print a description like `type` (`lookup::describe`, dash's wording: `ls is /bin/ls`, `cd is a shell builtin`, `exit is a special shell builtin`, `x is an alias for …`, `if is a shell keyword`, `f is a shell function`); not found: `rush: command: x: not found`, 127
- [x] status: 126 found but not invocable, 127 not found; otherwise the status of the command. Tests: `tests/builtins/command.rs`

#### `false`
- [x] built in, returns 1; arguments are ignored

#### `fc`
- [x] a history list of entered commands (`src/history.rs`, `Shell::history`): each complete command of an interactive shell (all its lines) is one entry, numbered from 1; `HISTSIZE` (default 500, bash's) bounds it without renumbering; `HISTFILE` is read at startup and the session's entries appended at exit (one entry per line in the file); none in a non-interactive shell
- [x] `fc -l [-nr] [first [last]]`: `"%d\t%s\n"`, `-n` without numbers, `-r` reversed; default the last 16; a backwards range is listed reversed. The listing itself is entered in the history (spec and bash: only the editing `fc` is not)
- [x] `fc [-r] [-e editor] [first [last]]`: commands in a temp file, run by `sh -c` with the editor (`-e` → `$FCEDIT` → `ed`), then echoed on stderr and run through `Status::Eval`; a non-zero editor status stops it (status 1)
- [x] `fc -s [old=new] [first]` (and `-e -`): first occurrence replaced, echoed, run
- [x] `first`/`last` as a number (clamped to the list), a negative offset, or a string prefix (most recent match; `no command found`, 1)
- [x] the `fc` that edits isn't added to history, the re-executed command is (`History::skip_next`). Tests: `tests/builtins/fc.rs`

#### `fg [job_id]`
- [x] job control must be enabled, otherwise `rush: fg: no job control`, 1
- [x] default: the current job (`%+`); `%` job IDs
- [x] print the job's command `"%s\n"`, then hand over the terminal, restore tmodes, SIGCONT and wait (`Waiter::fg`)
- [x] if it stops again, it goes back to the job table under the same number, and is reported
- [x] status = the job's status (`128 + n` for a signal)
- [x] remove it from the list of "known" async pids: the job leaves the table while it runs (`wait $pid` gives 127), and comes back if it stops again
- [x] a job killed by a signal gives `Status::Signaled`, one stopped again `Status::Stopped`: the and-or list, the sequential list and the loops around `fg` stop, like after a foreground job

#### `getopts optstring name [arg...]`
- [x] positional parameters exist; `OPTIND` is initialized to 1 at shell startup, not exported (OPTARG must not be either)
- [x] parse `$@` (or the `arg`s): grouped options, the option argument attached or as the next word, `--` ends the options (hand-parsed in `builtin/getopts.rs`)
- [x] found option → `name=c`, status 0; an option that takes an argument sets OPTARG, otherwise OPTARG is unset (`OPTARG` unset otherwise (bash; dash leaves it empty))
- [x] unknown option → `name=?`; with a leading `:` OPTARG=c and nothing printed, otherwise OPTARG unset and a diagnostic printed (diagnostic `Illegal option -x` (dash))
- [x] missing argument → leading `:`: `name=:`, OPTARG=c; otherwise `name=?`, diagnostic printed, status 0 (diagnostic `No arg for -x option` (dash))
- [x] end of options → status >0, `name=?`, OPTIND = index of the first operand (status 1; `--` is skipped)
- [x] track the position inside a group of options (`-abc`) between calls; reset it when OPTIND=1 (`Shell::getopts_offset`, reset by `ShellEnv::take_optind_assigned`)

#### `hash [utility...]` / `hash -r`
- [x] remembered-location table `name → path` in `Shell` (`hash_table()`, private field); `Executor::run_simple_command` resolves a program by its name through `lookup::resolve` (used and filled; not with a `PATH=x` prefix), `simple_command` passes the absolute path to `Command::new` with the name as `arg0`
- [x] `hash util...`: look each one up in PATH and remember it (a fresh search); not found → `rush: hash: x: not found`, status 1, the others still processed; a built-in or function is skipped silently (dash)
- [x] `hash` with no arguments: list the remembered paths, one per line, sorted by name (dash's format: the path only); built-ins are never listed
- [x] `hash -r`: clear the table; the table also empties when `PATH` changes (`hash_table` compares the value `PATH` had when it was filled, so assigning the same value keeps it, unlike dash)
- [x] if a remembered path is not an executable file any more, search again. Tests: `tests/builtins/hash.rs`

#### `jobs [-l|-p] [job_id...]`
- [x] job table with job number, `+`/`-` current/previous (a stopped job takes priority), command text (0.1)
- [x] default: print `"[%d] %c %s %s\n"` (number, current, state, command) for all jobs or the selected ones; a bad job ID is reported and the others still print, status 1
- [x] states: `Running`, `Done`, `Done(code)`, `Stopped (SIGTSTP|SIGSTOP|SIGTTIN|SIGTTOU)`, and `Terminated (SIGxxx)` for a job killed by a signal
- [x] `-l`: also print the process ID of the job (its group leader, `Job::leader`); `-p`: only that process ID
- [x] reporting a finished job removes it from the table; the shell's own reports (`notify_jobs`, `job_stopped`) use the same format
- [x] lists the shell's jobs in a forked child too (`jobs | cat`, `$(jobs -p)`)
- [x] `-l`: the other processes of the job on their own lines (their pid only, the spec allows leaving out the rest; only a foreground pipeline that stopped has more than one: an `&` job is one forked shell)

#### `kill`
- [x] registered (regular built-in), the arguments read by hand: clap can't take `-9`/`-TERM`
- [x] `kill pid...` sends SIGTERM by default
- [x] `-s NAME`, `-n NUM` (bash), `-NAME`, `-NUM`: names are case-insensitive, with or without `SIG` (`Signal::from_name`), numbers 0 to 64, `0` only checks the process; a bad signal is `invalid signal number or name: X`, status 2 (dash; bash gives 1)
- [x] a negative first argument is a signal, not a pid group; `--` then a negative pid → process group
- [x] pid operands: number, `0` (own process group), negative (process group), `%job` (the job's process group with job control, else each of its pids; after SIGTERM/SIGHUP on a stopped job also SIGCONT, like bash)
- [x] `kill -l`: the names, one per line like dash (only the signals of `nix::Signal`: no real-time ones); `kill -l N`: the name of signal N or of exit status 128+N; `kill -l NAME`: its number
- [x] status 0 if every operand got signalled, otherwise 1 with `rush: kill: (pid) - <strerror>` (bash's format); no operand is a usage error, 2. Tests: `tests/builtins/kill.rs`, `tests/job_control.rs`

#### `newgrp` (low priority)
- [x] left to `/usr/bin/newgrp` through PATH: the stub is gone (`src/builtin/newgrp.rs` deleted, nothing registered). Test: `tests/builtins/newgrp.rs`

#### `pwd [-L|-P]`
- [x] built in (shares `logical_cwd`/`current_dir` with `cd`)
- [x] `-L` (default): print `$PWD` if it is absolute, has no `.`/`..`, and names the cwd; otherwise behave like `-P`
- [x] `-P`: `getcwd` (`env::current_dir`) without symlinks
- [x] last of `-L`/`-P` wins; on error, print nothing to stdout, write `rush: pwd: <strerror>` and return 1
- [x] `pwd | cat`, and `pwd >file | cat` (in a pipeline the child applies the redirections, 0.5)
- [x] `pwd >file` outside a pipeline (0.4)

#### `read [-r] var...`
- [x] read one logical line from fd 0 **without over-reading** (byte by byte, or through the shared REPL reader when stdin is the script)
- [x] without `-r`: `\<newline>` continues the line (prompt `> `/PS2 when interactive on a tty), and `\c` keeps `c` literally
- [x] split on IFS with `expansion::Ifs` (`ShellEnv::ifs()`, its `delimiter`: white space vs other delimiters; default `<space><tab><newline>`); the last var gets the rest with trailing IFS whitespace removed; extra vars are set to empty
- [x] invalid var name → error
- [x] assigning to a readonly variable → error
- [x] EOF before a newline → still assign what was read, then status >0
- [x] inside a pipeline or subshell it changes only that subshell (falls out of 0.5; mind the stdin caveat there)
  - `-p prompt` (dash's, only on a tty); a pty test checks the PS2 continuation prompt. Tests: `tests/builtins/read.rs`, `getopts.rs`.

#### `true`
- [x] built in, returns 0; arguments are ignored

#### `type name...`
- [x] for each name, say what it is, in dash's wording and order (alias, reserved word, special built-in, function, built-in, `name is /path`, `name is a tracked alias for /path` when hashed); not found → `rush: type: name: not found`, status 127 (the others are still described); `type` does not remember the path
- [x] share its implementation with `command -V` (`builtin::lookup`: `find`, `describe`, `brief`). Tests: `tests/builtins/type.rs`

#### `ulimit [-f] [blocks]`
- [x] `ulimit` / `ulimit -f`: print `RLIMIT_FSIZE` in 512-byte blocks, or `unlimited` (`nix::getrlimit`; soft limit, the hard one with `-H` alone)
- [x] `ulimit [-f] N`: set the soft and hard limit (`nix::setrlimit`, `-H`/`-S` choose one); raising it without privilege → `error setting limit (...)`, status 1; a bad number or option → 2
- [x] extensions as dash has them: `-a` (dash's listing, `%-20s value`), `-c -d -m -l -p -n -s -t -v -w -r`, the last resource wins

#### `umask [-S] [mask]`
- [x] no mask: print the current mask in octal (`0022`) so that it can be read back in
- [x] `-S`: `u=rwx,g=rx,o=rx` (the letters are the bits *clear* in the mask)
- [x] octal mask → `umask(2)`
- [x] symbolic mask (the chmod grammar `[ugoa]*[+-=][rwxXst]*`, comma-separated): `+` clears bits in the mask, `-` sets them, `=` replaces them
- [x] invalid mask → error >0, and the mask stays the same
- [x] `nix::umask`/`nix::get_umask` (reads with `umask(0)` and restores). Octal up to `0777` ("Illegal number"), symbolic through `apply_symbolic` on the *allowed* bits (`X` only if some class may execute, `s`/`t` no-ops, `g=u` copies); status 2 for bad masks and options; more than one operand is a usage error (dash ignores the rest). Tests: `tests/builtins/umask.rs`

#### `unalias alias-name...` / `unalias -a`
- [x] remove the named aliases; a name that isn't an alias → status 1, and the rest still get processed
- [x] `-a`: remove all of them; no operand is a usage error, status 2 (dash does nothing, bash 2). Tests: `tests/builtins/unalias.rs`

#### `wait [pid...]`
- [x] known pids: the ones of the jobs in the job table (`JobTable::find_pid`), `&` puts its job there; also without job control (non-interactive scripts)
- [x] no operands: wait for every running job (a stopped one too without job control), status 0; the completed jobs are forgotten
- [x] `wait pid...` / `wait %job`: status of the last operand; killed by a signal → 128+signum; an unknown pid, a pid already waited for or `jobs`-reported, any pid in a subshell → 127 silently (dash); a bad `%job` is reported and 127; a non-number is `Illegal number`, 2 (dash). A pid of a pipeline gives its own status. With job control a stopped job ends the wait with 128+signal
- [x] interruptible by trapped signals (status >128, the trap runs after `wait`): sleeps in `poll(2)` on a self-pipe, with `SIGCHLD` caught for the duration unless the user trapped it (then each child exit interrupts it, like dash)
- [x] remove the waited-for jobs from the table
- [x] a non-interactive shell reaps the children that ended (`Executor::reap_jobs` before each command and at each `&`) and keeps at most `{CHILD_MAX}` completed jobs
- Not done: the status of a job that an interactive prompt already reported and dropped is forgotten (bash remembers it, `wait $!` gives 127 here); `wait -n` (not POSIX)
