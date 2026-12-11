# Porting TODO (testsh → rush)

Reference implementation: `~/projects/testsh/src`. Tick items as they land.

## 0. Already ported
- [x] Tokenizer (`tokenizer.cpp`)
- [x] Parser / AST (`syntax.cpp`), except heredocs (see Beyond parity)
- [x] `nix` wrappers: `Pid`, `Signal`, `waitpid`, `close`, `dup2`, `kill`, `tc{get,set}attr`, `tcsetpgrp`
- [x] `Job` per-process status, `Waiter::{wait, fg, bg}` (`executor.cpp` Waiter)

## 1. Shell state (`shell.h/.cpp`)
- [x] `Shell` struct: `pgid`, `tmodes`, `terminal`, `is_interactive`, `vars`; owned by `Executor`
- [x] Interactive init: `isatty`, loop `kill(-pgid, SIGTTIN)` until in foreground, ignore SIGINT/QUIT/TSTP/TTIN/TTOU, `setpgid` self, `tcsetpgrp`, save `tmodes`
- [x] New `nix` wrappers for the above: `isatty`, `getpgrp`, `tcgetpgrp`, `setpgid`, `signal`/`sigaction`
- [x] `Waiter` built from / borrowing `Shell` instead of duplicating its fields
- [x] Shell variables (`ShellVars`): `upsert(name=value, attr)`, `get(name)`, `external` attribute, initialised from `environ`

## 2. REPL wiring (`Executor::{execute, update, loop}`)
- [x] `execute()`: skip empty input (`next_is_eof`), report parse failure instead of `todo!()`, run `program`
- [x] `program()` returns the last list's exit status; feed it to `TerminalState.exit_code` (red prompt)
- [x] Prompt only when interactive
- [x] `bg_jobs: Vec<Job>` on `Executor`; before each prompt reap them (re-add a `Waiter::update_status` using `WNOHANG`), print completed ones and drop them (now `jobs: JobTable`, reported in the `jobs` format)
- [x] A Rust equivalent of `ExecStats` for results that are not a waited job (builtins, assignments, errors: `ERROR` / `SHALLOW`)

## 3. Spawning external commands (`Spawner::spawn_async`, command case)
- [x] Put children in the pipeline's process group (`CommandExt::process_group`, interactive only). No parent-side `setpgid` needed: `spawn()` returns after the child exec'd
- [x] Foreground jobs: `tcsetpgrp` to the job pgid (interactive only). Done in the child's `pre_exec` only, the parent call is redundant for the same reason as `setpgid`; the shell keeps the terminal on its own close-on-exec fd so children reach it after their stdin was replaced
- [x] Child resets job-control signals to `SIG_DFL` (`command_singnal`)
- [x] Non-interactive shell: pgid = `getpgrp()`, no terminal handover
- [x] `CommandState`-like context: `is_foreground`, `inside_pipeline`, `pipeline_pgid` (`PipelineState`)
- [x] Spawn failure (`command not found`) → error status instead of `unwrap()` panic (127 not found, 126 not executable; the pipeline goes on, the next command reads an empty input)

## 4. Redirections (`RedirectController`)
- [x] Open errors → print `rush: <file>: <err>` and return status 1 without running the command (no `unwrap`)
- [x] `n>&m`: check `m` is a valid fd (`fcntl(F_GETFD)`) before spawning, or opened/closed by an earlier redirection of the same command (`3>f 1>&3`, `3>&- 1>&3`)
- [x] Created files use mode 0664 (`S_IRUSR|S_IWUSR|S_IRGRP|S_IWGRP|S_IROTH`)
- [x] Parent closes its copy of opened files after spawn (`drop(redirect_controller)` right after `spawn`)
- [x] Beyond the C++: redirections apply left to right (`2>&1 >f` ≠ `>f 2>&1`); opened files are moved to fds >= 10 so they cannot be clobbered by a later redirection; `n>f` where the file landed on `n` clears close-on-exec; `<>` defaults to fd 0 (was 1, a port bug)

## 5. Environment for exec (`exec_prog.cpp`)
- [x] Child env = external shell vars not overridden + the command's `VAR=x` prefixes (last one wins), via `env_clear()` + `envs()` (`ShellVars::exported`); the program is looked up in the resulting `PATH`
- [x] `SimpleAssignment` (`a=1` with no command): upsert into shell vars, after its redirections (a failed redirection leaves the vars untouched); inside a pipeline it is skipped instead of forked (the change would be thrown away with the child)
- [x] Beyond the C++: word tokens accept `_` and `: , + % @` (`MY_VAR=1`, `PATH=/a:/b`); an assignment needs a valid name (`[A-Za-z_][A-Za-z0-9_]*`), otherwise the word is a command (`=x`)

## 6. Lists and pipelines
- [x] `wait_pipeline`: wait the job with `Waiter::wait`; a `Stopped` job goes to `bg_jobs`; return the job master's status
- [x] Pipeline negation `!` flips the exit status (`ExecStatus::not`; a SIGINT is kept, so the list still stops)
- [x] `AndList` / `OrList`: short-circuit on exit status; do not run the rhs if the lhs was killed by SIGINT (`ExecStatus::interrupted`); a stopped lhs counts as a failure
- [x] `SequentialList` returns the last status

## 7. Shell-forking constructs
- [x] **Decide** how to spawn things that run shell code in a child: `nix::fork` for shell code (`Executor::fork_child`), `Command` for programs. `Job` holds pids only (no `process::Child`). Requires the shell to stay single-threaded
- [x] Spawn-type signal setups (`SpawnType`): subshell gets the default signals like a command (bash, not the C++ ignore of TSTP/TTIN/TTOU: Ctrl-Z stops the whole job); async never takes the terminal, and without job control ignores INT/QUIT and reads `/dev/null` (POSIX); a command substitution is not a job: it stays in the shell's group and keeps TSTP/TTIN/TTOU ignored, so Ctrl-Z can't stop it while the shell reads its output (bash, dash)
- [x] Subshell `( list )`: apply redirections, run list in child, `_exit(status)`
- [x] Async list `list &`: child in its own pgid, never takes the terminal; parent prints `<pid>: Background` and stores the job in `bg_jobs`. The child runs without job control, so it waits its commands until they complete (stops are not reported) (the C++ `wait_inside_async`)
- [x] Command substitution `$(...)`: pipe child stdout, run list, read all output, strip **all** trailing `\n` (POSIX; the C++ stripped one), wait the child
- [x] Builtins inside a pipeline run in a forked child (`fork_child`, decided by `PipelineState::in_pipeline`)
- [x] Beyond the C++: forked children run without job control (`is_interactive = false`: their commands stay in the job's group, they never touch the terminal); without job control jobs are waited by pid, not by group (`Waiter::wait_completed`, `update_status`), so a background job sharing the shell's group cannot be reaped by a foreground wait; background jobs are reaped before each command in non-interactive mode too

## 8. Variable substitution
- [x] `$NAME` / `${NAME}` → shell var value, empty if unset (`Executor::parameter`), also inside double quotes
- [x] Substitution in program name, arguments, `VAR=x` values and redirection targets (`expansion::fields`, `text`, `target`; `Executor::expand_command`, `expand_redirects`)
- [x] Special and positional parameters (`$?` `$$` `$!` `$#` `$@` `$*` `$-` `$0`–`$9`, `${10}`; `Parameter`, `Executor::parameter`); `"$@"` and unquoted `$@`/`$*` give a field per parameter, `"$*"` joins with the first character of `IFS`; an unquoted expansion that gives nothing removes its field (`cmd $EMPTY`), a target that isn't one field is an ambiguous redirect
- [x] `${...}` operators (§2.6.2): `${#x}`, `${x-w}` `${x:-w}`, `${x=w}` `${x:=w}`, `${x?w}` `${x:?w}`, `${x+w}` `${x:+w}`, `${x%p}` `${x%%p}` `${x#p}` `${x##p}`; the word inside the braces is parsed like any word (`${x:-$(echo })}`, nested `${...}`); expansion errors (`ExpansionError`) exit a non-interactive shell
- [x] The pattern operators on `$@`/`$*` apply to each positional parameter (`parameter_value` takes the operator as a `map`; `"${@%p}"` keeps its fields, `"${*#p}"` joins the mapped ones with the `IFS` separator, like bash; dash applies it to the first one only)
- [x] `\}` inside `"${x:-...}"` loses its backslash like in dash and bash: the word of a `${...}` inside double quotes is `TokenType::ParamDqText`, whose escapes are those of `DqText` and `}`
- [x] The syntax error of a bad `${...}` says `rush: syntax error: bad substitution` (`ParseError::BadSubstitution`, noted by `param_expansion` through the tokenizer's trace; wins over "unexpected end of file")
- [x] Pattern matching (`pattern.rs`): single-character collating symbols `[.x.]` and equivalence classes `[=x=]` (the character itself; dash knows neither, bash does; multi-character symbols not supported); the pathname rules (leading `.`, `/` matched only literally) are applied by `expansion/glob.rs`, component by component
- [x] Field splitting of unquoted expansions by `IFS` (§2.6.5; `src/expansion/`: `Ifs`, `ExpandedWord::into_fields`), not in assignments nor redirection targets (like dash)
- [x] Pathname expansion (§2.6.6; `expansion/glob.rs`): `ExpandedWord::into_patterns` gives each field with its pattern (quoted characters and `\` escapes escaped, `push_literal`), `expansion::fields`/`declaration` expand those with an unquoted `*`, `?`, `[`: split on `/`, a literal component is not read from disk, `read_dir` + `Pattern` otherwise, a leading `.` only by a literal `.` (`.*` gives `.` and `..`, like dash), sorted by bytes per component, no match keeps the field; not in assignments, `case`, redirection targets (like dash) or here-documents. `set -f` (`ShellOption::Noglob`) turns it off
- [x] Tilde expansion (§2.6.1; `word::tilde_segments`): `~` (`$HOME`, left as it is when unset, nothing when empty) and `~login` (`nix::home_dir`, `getpwnam`) at the start of an unquoted word up to the first `/`, after each `:` in assignment values (`expansion::assignment`) and in the `name=value` arguments of `export`/`readonly` (`expansion::declaration`, like dash); also in `${x:-~}` words, patterns, redirection targets, `for`/`case` words; the result counts as quoted (no splitting). `~+`/`~-` stay as they are, like dash
- [x] Arithmetic expansion `$((...))` (§2.6.4): the tokenizer gives `TokenType::Arith` for a `$((` with its matching `))` on the line (else `$(` and a subshell), `WordPart::Arith(Arithmetic)` holds its expression parsed like a here-document body; `expansion/arithmetic.rs` evaluates i64 expressions with the C operators, assignments through `Host::assign`, short-circuit, dash's rules (wrapping, no `++`/`--`/comma, variables hold integer constants)
- [x] An arithmetic expansion spanning lines (the tokenizer scans the whole input, see "Input that spans lines"), the pattern of `"${x#*.}"` and a tilde prefix in it (`"${x#~}"`) inside double quotes: the pattern word keeps its pattern characters, only quotes in it make them literal (`ParamDqText` is pattern text, `word::is_pattern_text`)
- [x] `export`/`readonly` operands `name=$y` are not field split nor globbed, like dash and bash (declaration utilities, Issue 8; `expansion::declaration`, `word::is_declaration`); other operands (`export $names`) are expanded as any argument
- [x] `set -u`: `parameter::expand` returns an `ExpansionError` (`x: parameter not set`, exits a non-interactive shell) for an unset parameter that no `${x-}`/`:-`/`+`/`=`/`?` operator tests, `${#x}` and the `%`/`#` operators included, `$!` too; `$@`/`$*` never; an unset variable in `$((...))` is 0 like dash

## 9. Builtins (`builtin.cpp`)
The detailed plan and the per-built-in checklist are in `BUILTINS.md`; this section only tracks parity with the C++ ones.
- [x] Dispatch: builtins are checked before exec (`builtin::BUILTINS`); run in-process outside pipelines, in a forked child inside one
- [x] `cd [dir|~]`: `$HOME` fallback, `too many arguments`, error message on failure (full POSIX `cd`, see `BUILTINS.md`)
- [x] `exit [n]` (returns `Status::Exit`, unwound as `ExecStatus::Exit` to the top of the process, which runs the EXIT trap; exits only a subshell or pipeline child; without `n` the status is `$?`)
- [x] `trap` (conditions, listing, subshell reset, signal delivery between commands and at the prompt; see `BUILTINS.md`)
- [x] `exec cmd args…`: replace the shell process (`CommandExt::exec`) with the shell env (also `exec` without a command: permanent redirections)
- [x] `jobs`: list the job table (`JobTable`) in the POSIX format
- [x] `fg`: current job or `%` job ID → `Waiter::fg`; put back under the same number if it stops again
- [x] `bg`: current job or `%` job IDs → `Waiter::bg`

## 10. Error handling (application-wide)
- [x] One `error` module (`src/error.rs`) for every kind of error the shell can meet, and the conversions between them, instead of an error type per module and messages printed where they happen.
  - [x] Folded in or converted from: `builtin::Error` is now `error::Error` (re-exported by `builtin`, `Usage(clap::Error)` is its body), `shell::ReadonlyError` and `job::JobIdError` (`From`, kind `Assignment` / `Utility`), `executor::RedirectError` (moved to `error.rs`), `executor::SyntaxError` (gone: a `ParseError` converts into a `Syntax` error), `ExpansionError` (an alias of `Error`, `Error::expansion`), the spawn failures (`Error::spawn`, 127/126, replaces `spawn_failure`), raw `io::Error`s (`From`, `Error::system(what, &err)` for the shell's own system calls: `pipe`, `fork`, `setpgid`, `dup2`, `wait`...).
  - [x] Each error carries its kind as POSIX §2.8.1 sorts them (`Kind`: syntax, special built-in, other utility, redirection with its `RedirectContext` (special built-in, compound command, function, other), variable assignment, expansion, command not found), its exit status and its message (`rush: [<command>: ]<message>`, strerror from `nix::error_message`); the table of §2.8.1 with its consequences is the doc comment of the module.
  - [x] `From` impls are the conversions, so `?` works across modules.
  - [x] One place decides the consequence: `Error::outcome(Scope)` (exit or go on, and with which status), carried out by `Executor::handle` (report + outcome), `fail` (for callers holding a borrow of the shell) and `carry_out` (a built-in reported its own error on its stderr). It replaced `Executor::builtin_error`, `command_error`'s `CommandError`/`shall_exit`, `exits` and the scattered `eprintln!("rush: …")` calls; the `TODO: handled by the application's error handler` markers are gone. Left as they are: the diagnostics without `rush:` of the job-control plumbing in `waiter.rs` and `shell.rs` (`tcsetattr`, `signal`, `tcgetpgrp`... warnings), and the invocation usage message in `main.rs` (it is made an `Error` but printed with the usage text after it).
  - [x] A syntax error exits a non-interactive shell (§2.8.1, and dash: a script, stdin or `-c` stops with status 2, the commands before it in a script have run); an interactive shell reports it and goes on. `eval` and `.` make it their own error (a special built-in's, so it exits too).
  - [x] A first step inside the executor: `CommandError` (`Expansion`, `Assignment`, `Redirect`) for the errors that stop a command before it runs, with one handler (`command_error`) that applies the §2.8.1 consequence and knows that a command of a pipeline has a subshell environment of its own (an expansion error there fails only that command, with 2 like dash). A redirection error on a compound command or a function only fails it ("may exit"; dash and bash go on). Superseded by `error::Error`.

## Beyond parity (not done in testsh either)
- [x] `brace_group`, `function_definition`/`function_body`/`fname` (§2.9.4.1, §2.9.5, rule 8): `CompoundCommand::BraceGroup(BraceGroup { list })`, `Command::Function(FunctionDefinition { name, body, redirections })` (tried before the simple command in `command`), all printed back by `Display`. `fname` is a valid unquoted name that is not a reserved word nor a special built-in (dash: "Bad function name", a syntax error)
- [x] The grammar rules that were `unimplemented!` stubs in `syntax.rs`: `io_here`/`here_end` (heredocs below). The `;;`, `<<`, `<<-` and `>|` tokens exist (`>|` is `OpenKind::Clobber`: `>` with `set -C`, see `RedirectController::open`).
- [x] Running `{ }` (`compound_body`, in the shell like `if`; forked in a pipeline), functions (`Shell::functions`: name → `Rc<str>`, the source of the body as `FunctionDefinition::body_text` prints it, parsed again on each call by `Executor::run_text`; `define_function`, `call_function`), `return` (`ExecStatus::Return(code)`, a jump that also stops the loops; `run_scope`/`leave_scope` mark the function or dot script) and `.` (`Status::Source`, run by `run_scope`). The command search puts the functions between the special and the regular built-ins (`expand_command`). `VAR=x f` is set during the call and put back (`Shell::set_vars`/`restore_vars`, like dash). `break`/`continue` don't cross a function body or a dot script (`loop_depth` is saved and reset)
- [x] `for` parsed (`ForClause`: `for_clause`, `name` (rule 5), `in`, `wordlist`, `sequential_sep`, `do_group`), printed back by `Display`
- [x] `while`/`until` parsed (`WhileClause`/`UntilClause { condition, body }`, the body from `do_group`), printed back by `Display`
- [x] `case` parsed (`CaseClause { word, items }`, `CaseItem { patterns, body }`; rule 4 in `case_item_ns`, only without `(`), printed back by `Display`
- [x] Running `case` (`Executor::case_clause`): expand the word (no field splitting: `expansion::text`), match each pattern in order (`expansion::pattern`: quoted characters match themselves), run the body of the first match; the status is the body's, 0 when nothing matched or the body is empty
- [x] Running `for` (`Executor::for_clause`), with `break`/`continue` (`ExecStatus::Jump(LoopControl)`, `Executor::jump`, `LoopGuard` for `loop_depth`); Ctrl-C stops the loop and, like in dash and bash, a sequential list
- [x] Running `while`/`until` (`Executor::while_clause`/`until_clause` → `condition_loop`): the body runs while the condition succeeds (fails for `until`), the status is the body's last one, 0 when it never ran; `loop_step` (shared with `for_clause`) takes a `break`/`continue` after the body or in the condition (the loop is entered before it; `continue` there runs the condition again), Ctrl-C stops the loop. A `break` in the condition gives 0 like bash (dash keeps the last body status)
- [x] Ctrl-Z in a loop: a stopped foreground job (`ExecStatus::Stopped`) is `interrupted()` like Ctrl-C, so it ends the loop, the and-or and sequential lists, conditions and the rest of the input (bash; dash goes on). `fg` returns the same statuses
- [x] Input that spans lines (REPL, scripts, stdin, `-c`, `eval`): `SyntaxTree::parse` returns a `ParseError` (`Incomplete`, `BadSubstitution`, `Unexpected`); "incomplete" is detected as dash/bash do, by the input ending where a rule still wanted a token (the `BufTokenizer` clones share a `ParseTrace` whose `reached_end` is set when any attempt gets `Eof`). The REPL (`Executor::execute(more_input)`) reads another line (prompt `> `) on `Incomplete` and at the real end reports `rush: syntax error: unexpected end of file` (status 2); it replaced `line_has_continuation` (a trailing `\` + newline is `continuation_start`). `eval`/`-c`/scripts get the same error.
  - [x] A backquote and a `$((...))` that span lines: `BufTokenizer::from_text` takes the whole input as one string, the line tokenizer scans on past its line (`multiline_token`: `Scan::Found`/`No`/`RanOut`), and the token is a slice over several lines (`overflow`, `TokState::next_line` goes on at the line where it ends). An unclosed one at the end of the input is `Incomplete` (`ran_out` sets `reached_end`), at the real end "unexpected end of file". `$((echo a) | cat)` is still a subshell when no `))` closes at depth zero
  - Here-documents fit: the body is the lines after the command line, so a command that wants one is `Incomplete` until the delimiter line is there (`Tokenizer::here_body`)
- [x] A `#` right after `$(...)` or `$((...))` is part of the word (`$(a)#b`): the parser tells the tokenizer (`Tokenizer::word_continues`, `no_comment_at`) when it consumed the `)` that closes one; `(a)#b` has a comment, like dash and bash
- [x] A syntax error is not mistaken for incomplete input: `io_file` read a word after any token (`'q'() {...}` read the quote as a redirection and went to the end of the input looking for the closing one), now it checks that the token is a redirection operator first
- [x] Heredocs `<<` / `<<-` (§2.7.4): `Redirect::Here(HereDoc { fd, strip_tabs, word, delimiter, quoted, body })`, read by `io_here` as soon as the operator is parsed (`Tokenizer::here_body` takes the lines after the current one, `BufTokenizer` skips them when it goes to the next line: several on a line are read in order, the rest of the line is still the command). The delimiter is the word after quote removal (`<<$x` is the text `$x`, like dash), any quoting makes the body literal. The body is expanded each time the command runs (`expansion::heredoc`, `Mode::Heredoc`/`TokenType::HereText`: `\` escapes only `$`, a backquote, `\` and a newline; `"` keeps the backslash). Run through `Redirection::Here`: a body up to `PIPE_BUF` goes through a pipe the shell fills first, a bigger one through an unlinked temporary file (dash forks a writer), so nothing can deadlock. A delimiter missing at the end of the input ends the body there (dash and bash warn, rush doesn't). `join_continuations` leaves the body lines alone (`here_documents` scans the lines for the operators). `FunctionDefinition::body_text` puts the bodies after its one line, so a function keeps them
  - [ ] The REPL parses the whole program again with each line it reads, so a body of thousands of lines is quadratic (200 KB in 1000 lines takes about a second in a debug build; the same holds for a quote that spans lines)
  - [ ] A warning for a missing delimiter (`$((...))` and backquotes that span lines now work in a body too)
  - [ ] (Low priority) Review and rework the whole here-document design, which is spread over every layer and was added on top of them rather than designed in:
    - tokenizer: the body is read out of band by `Tokenizer::here_body` (a no-op default on the trait, `UnbufferedTokenizer` has none), `BufTokenizer` counts the lines it took (`here_lines`) to skip them on the next line, `set_final` says whether a missing delimiter is incomplete input, and the body has a mode and token of its own (`Mode::Heredoc`, `TokenType::HereText`)
    - parser: `io_here` reads the body as soon as the operator is parsed (the AST keeps the raw text, parsed again by `SyntaxTree::here_body` at each expansion), and `Display` collects the bodies through a thread-local (`collect_here_bodies`) so that `FunctionDefinition::body_text` can put them back after its line
    - executor: `join_continuations` must not join the body lines, so `here_documents` scans each line for the operators a second time, outside the parser; `RedirectController::here_document` picks a pipe or an unlinked temporary file by size
    - together with the REPL parsing the whole buffer again for each line read (the quadratic item above): consider a parser that keeps its state across lines, or one pending-here-documents queue owned by the tokenizer and filled at each newline token, like dash (`parseheredoc`)
- [x] Special parameters `$?`, `$$`, `$!` (and the rest, see §8)
- [x] The shell's arguments (`invocation.rs`): `rush script args` (read whole: no fd for a redirection to clobber; 127 not found, 126 unreadable), `rush -c string [name [args]]`, `rush -s args`, the option letters (`Shell::set_option`), `-i`, the usage and status 2 on a bad one; the exit status is the last command's
- [x] `rush -i` (forced interactive, also with `-c`/a script and no terminal; job control only with a terminal on stdin) and the POSIX rule that stdin and stderr must be terminals (`Shell::new`); `InteractiveShell::spawn` passes `-i` (its stderr is a pipe), `InteractiveShell::start` doesn't
- [x] `if` (§2.9.4): `if_clause`/`else_part`, the reserved words (§2.4, rule 7a); runs in the shell (assignments and `cd` stay) with its redirections, forked inside a pipeline
- [x] Quoting (§2.2): `'...'`, `"..."` (with `$`, `$(...)` and backquotes inside), `\`; the parts of a word glued into one (`a'b'$(c)`), `# comments`, tabs as blanks
- [x] `export` builtin / stage 4 envs (mark vars external): `export`, `readonly`, `unset` (see `BUILTINS.md`)
- [x] Parser rule 7b (assignment-word handling): `name=` unquoted at the start of the first part, the rest of the word is the value (`X=$(cmd)`, `X='a b'`)
- [x] `fg %n` / `bg %n` job selection (testsh always uses the last job): every XBD §3.204 form
- [x] More tests: `fg`/`bg` and the job table (`tests/builtins/{jobs,fg,bg}.rs`, `tests/job_control.rs`)

## Open questions (left by the implementation of the remaining features)
What the implementation left out, and the choices that differ from dash or bash and need a decision. Each one names its place, the current behaviour and the alternative.

Gaps:
- [ ] A function name that `fname` refuses (`'q'() { :; }`, a special built-in's name) is a plain "syntax error"; dash says "Bad function name"
- [ ] Interactive `wait $!` after the prompt reported the job as done gives 127: a reported completed job leaves the table, so its pid is no longer known. bash remembers the status
- [ ] A job killed by Ctrl-C doesn't run the `INT` trap afterwards (the shell ignores SIGINT while a job has the terminal); bash runs it
- [ ] `set -b` only reports while an interactive shell waits for a line on a terminal (`wait_for_input`), not on other inputs
- [ ] `kill -l` lists only the signals of `nix::Signal`, no real-time ones (`SIGRTMIN+n`)
- [ ] `getopts`: an `OPTIND` past the number of arguments is not clamped (bash clamps it)
- [ ] Aliases defined inside a multi-line `-c` or `eval` string are not seen by the later lines of that string, because it is parsed whole (`alias::substitute`); dash sees them. A fix means running such strings one complete command at a time
- [ ] Error handling: the warnings without a `rush:` prefix in `waiter.rs` and `shell.rs` (`tcsetattr`, `signal`...) don't go through `error::Error`; the syntax error of `eval`/`.` has no `eval: `/`.: ` before the message; `Error::kind` and `ShellOption::flag` are unused (dead-code warnings)

Choices to confirm (status or behaviour unlike dash, or unlike bash):
- [ ] A special built-in's own error (`readonly X=2` on a readonly `X`) exits a script with 1; dash exits with 2, which every other error that exits now uses
- [ ] `read` with an invalid name or a readonly variable gives 1; dash gives 2
- [ ] `return 300` gives `$?` 44 (mod 256); dash keeps 300
- [ ] `"${@%p}"` applies the pattern to each positional parameter, like bash; dash strips only the first one (taken for a dash bug)
- [ ] `cd dir -P`, `pwd x`, `umask a b`: "too many arguments", status 2; dash ignores the extra operands
- [ ] `unalias` without operands is a usage error (status 2); dash does nothing
- [ ] `kill` with a bad signal gives 2 like dash; bash gives 1
- [ ] `trap` rejects `KILL`/`STOP` (dash accepts them silently), takes names in any case, and `$(trap)`/`(trap)` list only the ignored traps like dash (POSIX allows the parent's list in `$(trap)`)
- [ ] `getopts`: like bash, `OPTARG` is unset without an argument (dash: empty), and `OPTIND` stays on a group's argument until its last option (dash advances it at once)
- [ ] Ctrl-Z on a foreground job stops the loop, list and rest of the input around it, like bash; dash goes on
- [ ] `set -x` quotes the words like bash (`+ echo 'a b' ''`); dash prints them raw
- [ ] `set -v` doesn't echo `eval` or `.` text
- [ ] `fc`: an `fc -l` is entered in the history (only the `fc` that edits or re-executes is left out); `HISTSIZE` defaults to 500 (bash's), POSIX asks for at least 128

## Diagnostics (rustc-like errors) and the POSIX mode
- [x] Two modes: normal (default) and POSIX (`rush --posix`, `set -o posix`/`+o posix`, `POSIXLY_CORRECT` at startup; `ShellOption::Posix`, `Diagnostics::set_posix`). In POSIX mode the errors are today's one line `rush: [<command>: ]<message>`; the test helpers start every shell with `--posix` (`shell_command`, `InteractiveShell::start`), `tests/diagnostics.rs` runs the normal mode
- [x] Normal mode: `error: <message>`, ` --> origin:line:column`, the source line(s) with `^^^` under the cause and `---` under related places, drawn by `annotate-snippets` (`Diagnostics::report`), coloured on a terminal unless `NO_COLOR`
- [x] Locations without bookkeeping in the tokenizer (since replaced by offsets, see the rework below): `source::Loc` was the address range of a node's text, `SourceText::span` turns it into offsets of the text that was parsed (`Located` on the AST); errors keep `Loc`s (`Error::at`/`secondary`) and resolve them when reported against the texts being run (`diagnostic::enter`/`source_of`) or their own (`in_source`)
- [x] Runtime errors marked: command not found, expansion errors (the `${...}` or `$((...))` itself, else the word), readonly assignments, redirections (the word; also a file that can't be opened), built-in errors and `bi.report` (the whole command); origins of `eval`, `.`, functions, traps, backquotes, `-c`, scripts and stdin with line numbers
- [x] Syntax errors marked: the furthest failure of the backtracking parser (`syntax::Failure` in `ParseErrors`, noted by `next_if_type_in`, `reserved_word`, `cmd_name`, `parse`) with what was expected (`` unexpected `fi`, expected `then` or a command ``), the input end with the construct left open (`this `if` is never closed`, `Opened` guards), the `${` of a bad substitution. An input is incomplete only when the furthest failure is at the end (`if a; then fi` was taken for incomplete before)
- [x] Alias substitution maps back to the text as written (`source::OffsetMap`, `SourceText::rewritten`): a snippet shows what the user typed
- [x] The syntax tree dump only with `RUSH_DUMP_AST` set
- [x] A function's errors show where it was written, not the body printed back (`<function f>:1:3` before): a function keeps its body parsed with the text it is in (`function::Function`, borrowing it for `'static` with one `unsafe` line), so a call parses nothing and its spans are those of the defining text; `type` prints the definition back
- [x] Inside a function an error marks the function's name (`in this function`) and has a note per call, innermost first, like rustc's backtraces (`` `f` was called here `` with the call's snippet; at most 5, then `... and N more calls`): `Diagnostics::call`, `diagnostic::Frame`
- [ ] `LINENO` (POSIX): the line tracking of the executor (`lines_read`, `SourceText::first_line`) is there to build it on; every node has its `span`, which `Lines::position` turns into a line (inside a function, the lines of the text it was defined in)
- [ ] An arithmetic error marks the whole `$((...))`: the evaluator could give the position in the expression (only exact when nothing in it was expanded)
- [ ] `join_continuations` joins `\`+newline lines before parsing, so the line numbers after a continuation inside one buffer are one less than the file's
- [ ] No test of the colours on a terminal: the pty helper keeps stderr on a pipe (checked by hand with `script -qec 'rush -c nosuch' /dev/null`)
- [ ] The errors of the shell's own arguments (`rush --nope`) find the mode by looking for `--posix` before parsing them (`main`)
- [ ] Gate the "choices to confirm" of the open questions on the POSIX mode where they differ from dash

### Rework: offsets, a pure tokenizer, a `Diagnostics` struct
The first version marks places by memory address (`source::Loc`), keeps the error tracking in the tokenizer (`ParseTrace`: `failure`, `open`, `bad_substitution`, `reached_end`) and reports through globals (the `POSIX` `AtomicBool`, the thread-local `SOURCES`). In steps, each one with the tests green:
- [x] Lines and absolute offsets: a struct for the lines being read (`Lines`: one contiguous text, the start of each line, a `SourceId`, a base offset, whether the input is final), which `BufTokenizer` goes through line by line as now; `Token::start`/`end` become offsets in the whole text (the lines compacted together), and the token carries its `SourceId`
- [x] Spans from offsets: `Span { source, start, end }` replaces the address `Loc`; `SourceText` is found by id; `alias.rs` uses `token.start` instead of its pointer `base`; no address arithmetic left (`as_ptr` only for FFI in `nix.rs`)
- [x] A pure tokenizer: the parser becomes a struct whose rules take `&self`, with a `ParseErrors` collector (furthest failure, open constructs, bad substitution, reached end) filled by its own token helpers (`next_in`, `expect_in`, `peek_in`); the alias tracking moves to the parser and `final_input` to `Lines`; the tokenizer only reports lexical facts (a `$((`/backquote that ran into the end), and its clones share no state
- [x] `Diagnostics`, a struct owned by the shell (`Shell::diagnostics`), built from its state (the POSIX mode, `NO_COLOR`), holding the texts being run; every error is written through it (executor, built-ins through `bi.shell`, a default one in `main` before the shell exists)
- [x] A `Span` stored in each node of the AST, with one trait implemented by every node (`Spanned::span`, no `Option`), so error reporting can read or act on any node the same way: the words and their parts (quotes included: `cat < ''` has its snippet), redirections and assignments; the commands, compound commands (from their reserved words) and function definitions (`ForClause::name_span`; a readonly `for` name or `VAR=x` prefix is marked); the lists (a pipeline from its `!`, an async list to its `&`) and the program (empty: where the input ends)

Notes from the review:
- The lines must stay one buffer: a `$((...))`, a backquoted command or a quote spans lines and its token is one `&str` over them
- An offset alone doesn't say which text it is in (here-document bodies, the inside of `$((...))` tokenized again, backquoted programs, `eval`/function/trap texts): hence the `SourceId`; a sub-slice of a text (`$((...))`) is tokenized with a base offset and keeps its parent's id
- The colours are decided when writing (is that fd a terminal?), not once at startup: `2>file` or a built-in's redirected stderr change the destination
- Whether an incomplete input means "read another line" stays the executor's decision (`more_input`); `Diagnostics` only formats and writes
