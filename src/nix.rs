use libc::pid_t;
use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};

#[doc(hidden)]
trait IsMinusOne {
    fn is_minus_one(&self) -> bool;
}

macro_rules! impl_is_minus_one {
    ($($t:ident)*) => ($(impl IsMinusOne for $t {
        fn is_minus_one(&self) -> bool {
            *self == -1
        }
    })*)
}

impl_is_minus_one! { i8 i16 i32 i64 isize }

/// The signals by name, without the `SIG` prefix.
const SIGNAL_NAMES: [(&str, Signal); 28] = [
    ("HUP", Signal::SIGHUP),
    ("INT", Signal::SIGINT),
    ("QUIT", Signal::SIGQUIT),
    ("ILL", Signal::SIGILL),
    ("TRAP", Signal::SIGTRAP),
    ("ABRT", Signal::SIGABRT),
    ("BUS", Signal::SIGBUS),
    ("FPE", Signal::SIGFPE),
    ("KILL", Signal::SIGKILL),
    ("USR1", Signal::SIGUSR1),
    ("SEGV", Signal::SIGSEGV),
    ("USR2", Signal::SIGUSR2),
    ("PIPE", Signal::SIGPIPE),
    ("ALRM", Signal::SIGALRM),
    ("TERM", Signal::SIGTERM),
    ("CHLD", Signal::SIGCHLD),
    ("CONT", Signal::SIGCONT),
    ("STOP", Signal::SIGSTOP),
    ("TSTP", Signal::SIGTSTP),
    ("TTIN", Signal::SIGTTIN),
    ("TTOU", Signal::SIGTTOU),
    ("URG", Signal::SIGURG),
    ("XCPU", Signal::SIGXCPU),
    ("XFSZ", Signal::SIGXFSZ),
    ("VTALRM", Signal::SIGVTALRM),
    ("PROF", Signal::SIGPROF),
    ("WINCH", Signal::SIGWINCH),
    ("SYS", Signal::SIGSYS),
];

/// Process identifier
///
/// Newtype pattern around `pid_t` (which is just alias). It prevents bugs caused by accidentally
/// passing wrong value.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Pid(pid_t);

/// Types of operating system signals
// Currently there is only one definition of c_int in libc, as well as only one
// type for signal constants.
// We would prefer to use the libc::c_int alias in the repr attribute. Unfortunately
// this is not (yet) possible.
#[repr(i32)]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
// The variants keep the C names (`SIGINT`, not `Sigint`).
#[allow(clippy::upper_case_acronyms)]
pub enum Signal {
    /// Hangup
    SIGHUP = libc::SIGHUP,
    /// Interrupt
    SIGINT = libc::SIGINT,
    /// Quit
    SIGQUIT = libc::SIGQUIT,
    /// Illegal instruction (not reset when caught)
    SIGILL = libc::SIGILL,
    /// Trace trap (not reset when caught)
    SIGTRAP = libc::SIGTRAP,
    /// Abort
    SIGABRT = libc::SIGABRT,
    /// Bus error
    SIGBUS = libc::SIGBUS,
    /// Floating point exception
    SIGFPE = libc::SIGFPE,
    /// Kill (cannot be caught or ignored)
    SIGKILL = libc::SIGKILL,
    /// User defined signal 1
    SIGUSR1 = libc::SIGUSR1,
    /// Segmentation violation
    SIGSEGV = libc::SIGSEGV,
    /// User defined signal 2
    SIGUSR2 = libc::SIGUSR2,
    /// Write on a pipe with no one to read it
    SIGPIPE = libc::SIGPIPE,
    /// Alarm clock
    SIGALRM = libc::SIGALRM,
    /// Software termination signal from kill
    SIGTERM = libc::SIGTERM,
    /// To parent on child stop or exit
    SIGCHLD = libc::SIGCHLD,
    /// Continue a stopped process
    SIGCONT = libc::SIGCONT,
    /// Sendable stop signal not from tty
    SIGSTOP = libc::SIGSTOP,
    /// Stop signal from tty
    SIGTSTP = libc::SIGTSTP,
    /// To readers pgrp upon background tty read
    SIGTTIN = libc::SIGTTIN,
    /// Like TTIN if (tp->t_local&LTOSTOP)
    SIGTTOU = libc::SIGTTOU,
    /// Urgent condition on IO channel
    SIGURG = libc::SIGURG,
    /// Exceeded CPU time limit
    SIGXCPU = libc::SIGXCPU,
    /// Exceeded file size limit
    SIGXFSZ = libc::SIGXFSZ,
    /// Virtual time alarm
    SIGVTALRM = libc::SIGVTALRM,
    /// Profiling time alarm
    SIGPROF = libc::SIGPROF,
    /// Window size changes
    SIGWINCH = libc::SIGWINCH,
    /// Bad system call
    SIGSYS = libc::SIGSYS,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(unused)]
pub enum WaitPid {
    Any,
    CallerGroup,
    Single(Pid),
    Group(Pid),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitRes {
    /// The process exited normally (as with `exit()` or returning from
    /// `main`) with the given exit code. This case matches the C macro
    /// `WIFEXITED(status)`; the second field is `WEXITSTATUS(status)`.
    Exited(Pid, i32),
    /// The process was killed by the given signal. The third field
    /// indicates whether the signal generated a core dump. This case
    /// matches the C macro `WIFSIGNALED(status)`; the last two fields
    /// correspond to `WTERMSIG(status)` and `WCOREDUMP(status)`.
    Signaled(Pid, Signal, bool),
    /// The process is alive, but was stopped by the given signal. This
    /// is only reported if `WaitPidFlag::WUNTRACED` was passed. This
    /// case matches the C macro `WIFSTOPPED(status)`; the second field
    /// is `WSTOPSIG(status)`.
    Stopped(Pid, Signal),
    /// The process was previously stopped but has resumed execution
    /// after receiving a `SIGCONT` signal. This is only reported if
    /// `WaitPidFlag::WCONTINUED` was passed. This case matches the C
    /// macro `WIFCONTINUED(status)`.
    Continued(Pid),
    /// There are currently no state changes to report in any awaited
    /// child process. This is only returned if `WaitPidFlag::WNOHANG`
    /// was used (otherwise `wait()` or `waitpid()` would block until
    /// there was something to report).
    StillAlive,
}

impl Pid {
    /// Get the pid of this process (see
    /// [getpid(2)](https://pubs.opengroup.org/onlinepubs/9699919799/functions/getpid.html)).
    ///
    /// Since you are running code, there is always a pid to return, so there
    /// is no error case that needs to be handled.
    #[inline]
    fn getpid() -> Pid {
        Pid(unsafe { libc::getpid() })
    }

    /// Get the pid of this processes' parent (see
    /// [getpid(2)](https://pubs.opengroup.org/onlinepubs/9699919799/functions/getppid.html)).
    ///
    /// There is always a parent pid to return, so there is no error case that needs
    /// to be handled.
    #[inline]
    fn getppid() -> Pid {
        Pid(unsafe { libc::getppid() }) // no error handling, according to man page: "These functions are always successful."
    }

    /// Creates `Pid` from raw `pid_t`.
    pub const fn from_raw(pid: pid_t) -> Self {
        Pid(pid)
    }

    /// Returns PID of calling process
    pub fn this() -> Self {
        Self::getpid()
    }

    /// Returns PID of parent of calling process
    pub fn parent() -> Self {
        Self::getppid()
    }

    /// Get the raw `pid_t` wrapped by `self`.
    pub const fn as_raw(self) -> pid_t {
        self.0
    }
}

impl From<Pid> for pid_t {
    fn from(pid: Pid) -> Self {
        pid.0
    }
}

impl Signal {
    /// The signal's name without the `SIG` prefix, as `kill -l` and `trap`
    /// list it.
    pub fn name(self) -> &'static str {
        SIGNAL_NAMES
            .iter()
            .find(|(_, sig)| *sig == self)
            .map_or("?", |(name, _)| name)
    }

    /// The signal called `name`, with or without the `SIG` prefix, in any case
    /// (`INT`, `sigint`, `Int`).
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase();
        let name = name.strip_prefix("SIG").unwrap_or(&name);

        SIGNAL_NAMES
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, sig)| *sig)
    }
}

impl TryFrom<libc::c_int> for Signal {
    type Error = io::Error;

    fn try_from(signum: libc::c_int) -> Result<Self, Self::Error> {
        use Signal::*;

        let signal = match signum {
            libc::SIGHUP => SIGHUP,
            libc::SIGINT => SIGINT,
            libc::SIGQUIT => SIGQUIT,
            libc::SIGILL => SIGILL,
            libc::SIGTRAP => SIGTRAP,
            libc::SIGABRT => SIGABRT,
            libc::SIGBUS => SIGBUS,
            libc::SIGFPE => SIGFPE,
            libc::SIGKILL => SIGKILL,
            libc::SIGUSR1 => SIGUSR1,
            libc::SIGSEGV => SIGSEGV,
            libc::SIGUSR2 => SIGUSR2,
            libc::SIGPIPE => SIGPIPE,
            libc::SIGALRM => SIGALRM,
            libc::SIGTERM => SIGTERM,
            libc::SIGCHLD => SIGCHLD,
            libc::SIGCONT => SIGCONT,
            libc::SIGSTOP => SIGSTOP,
            libc::SIGTSTP => SIGTSTP,
            libc::SIGTTIN => SIGTTIN,
            libc::SIGTTOU => SIGTTOU,
            libc::SIGURG => SIGURG,
            libc::SIGXCPU => SIGXCPU,
            libc::SIGXFSZ => SIGXFSZ,
            libc::SIGVTALRM => SIGVTALRM,
            libc::SIGPROF => SIGPROF,
            libc::SIGWINCH => SIGWINCH,
            libc::SIGSYS => SIGSYS,
            _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
        };

        Ok(signal)
    }
}

/// Converts native return values to Result using the *-1 means error is in `errno`*  convention.
/// Non-error values are `Ok`-wrapped.
fn cvt<T: IsMinusOne>(t: T) -> io::Result<T> {
    if t.is_minus_one() {
        Err(io::Error::last_os_error())
    } else {
        Ok(t)
    }
}

/// `umask(2)`: set the file mode creation mask, giving back the previous one. It
/// can't be read without being set: [`get_umask`] sets it back.
pub fn umask(mask: libc::mode_t) -> libc::mode_t {
    unsafe { libc::umask(mask) }
}

/// The file mode creation mask of the process.
pub fn get_umask() -> libc::mode_t {
    let mask = umask(0);
    umask(mask);
    mask
}

/// `confstr(_CS_PATH)`: the value of `PATH` that finds all the standard
/// utilities (`command -p`), `/usr/bin:/bin` if the system doesn't say.
pub fn default_path() -> String {
    let mut buf = [0 as libc::c_char; 1024];
    // SAFETY: the buffer is valid for its length, which `confstr` respects.
    let len = unsafe { libc::confstr(libc::_CS_PATH, buf.as_mut_ptr(), buf.len()) };
    if len == 0 || len > buf.len() {
        return "/usr/bin:/bin".to_string();
    }
    // SAFETY: on success the buffer holds a NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// `getrlimit(2)`: the soft and hard limit (`RLIM_INFINITY` for none) of a
/// resource, `libc::RLIMIT_*`.
pub fn getrlimit(resource: libc::__rlimit_resource_t) -> io::Result<(libc::rlim_t, libc::rlim_t)> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    cvt(unsafe { libc::getrlimit(resource, &mut limit) })?;
    Ok((limit.rlim_cur, limit.rlim_max))
}

/// `setrlimit(2)`: set the soft and hard limit of a resource.
pub fn setrlimit(
    resource: libc::__rlimit_resource_t,
    soft: libc::rlim_t,
    hard: libc::rlim_t,
) -> io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: soft,
        rlim_max: hard,
    };
    cvt(unsafe { libc::setrlimit(resource, &limit) })?;
    Ok(())
}

/// The CPU times of the shell and of its waited-for children, in seconds, as
/// `times(2)` gives them: (user, system) of the shell, then of the children.
pub fn process_times() -> io::Result<[(f64, f64); 2]> {
    let mut buf: libc::tms = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::times(&mut buf) })?;
    let ticks = match unsafe { libc::sysconf(libc::_SC_CLK_TCK) } {
        n if n > 0 => n as f64,
        _ => 100.0,
    };
    let secs = |t: libc::clock_t| t as f64 / ticks;
    Ok([
        (secs(buf.tms_utime), secs(buf.tms_stime)),
        (secs(buf.tms_cutime), secs(buf.tms_cstime)),
    ])
}

pub fn close<Fd: AsRawFd>(fd: Fd) -> io::Result<()> {
    let res = unsafe { libc::close(fd.as_raw_fd()) };
    cvt(res)?;
    Ok(())
}

pub fn dup2_raw<Fd: AsRawFd>(oldfd: Fd, newfd: Fd) -> io::Result<RawFd> {
    let res = unsafe { libc::dup2(oldfd.as_raw_fd(), newfd.as_raw_fd()) };
    cvt(res)
}

/// The fd is open (`fcntl(F_GETFD)` does not fail with `EBADF`).
pub fn is_valid_fd(fd: RawFd) -> bool {
    let res = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    res != -1 || io::Error::last_os_error().raw_os_error() != Some(libc::EBADF)
}

/// Set or clear close-on-exec on `fd`. Async-signal-safe.
pub fn set_cloexec(fd: RawFd, cloexec: bool) -> io::Result<()> {
    let flags = cvt(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
    let flags = if cloexec {
        flags | libc::FD_CLOEXEC
    } else {
        flags & !libc::FD_CLOEXEC
    };
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFD, flags) })?;
    Ok(())
}

/// The message of an error the way C prints it (`strerror`), without the
/// " (os error N)" suffix of `io::Error`'s `Display`.
pub fn error_message(err: &io::Error) -> String {
    let Some(errno) = err.raw_os_error() else {
        return err.to_string();
    };

    let mut buf = [0 as libc::c_char; 256];
    let res = unsafe { libc::strerror_r(errno, buf.as_mut_ptr(), buf.len()) };
    if res != 0 {
        return err.to_string();
    }

    unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// Reads straight from an fd, without buffering, and never closes it. Unlike
/// `io::stdin()` it can't hand out data that a buffer read ahead earlier.
#[derive(Debug, Clone, Copy)]
pub struct FdReader(pub RawFd);

impl io::Read for FdReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let res = unsafe { libc::read(self.0, buf.as_mut_ptr().cast(), buf.len()) };
            match cvt(res) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                res => return res.map(|n| n as usize),
            }
        }
    }
}

/// Read one line, with its newline, from `fd`, taking nothing after it: what
/// follows stays for the next reader (sh, INPUT FILES). A seekable fd is read in
/// blocks and moved back to just after the newline with `lseek`; a pipe or a
/// terminal, which can't, byte by byte (like dash). `None` at the end of the
/// input; a last line without a newline is returned as it is.
pub fn read_line(fd: RawFd) -> io::Result<Option<String>> {
    let mut line = Vec::with_capacity(256);
    let mut reader = FdReader(fd);
    let seekable = unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) } >= 0;

    loop {
        let mut block = [0u8; 4096];
        let want = if seekable { block.len() } else { 1 };
        let n = io::Read::read(&mut reader, &mut block[..want])?;
        if n == 0 {
            break;
        }
        if let Some(end) = block[..n].iter().position(|&b| b == b'\n') {
            line.extend_from_slice(&block[..=end]);
            let extra = n - end - 1;
            if extra > 0 {
                cvt(unsafe { libc::lseek(fd, -(extra as libc::off_t), libc::SEEK_CUR) })?;
            }
            break;
        }
        line.extend_from_slice(&block[..n]);
    }

    if line.is_empty() {
        return Ok(None);
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Duplicate `fd` on the lowest free fd `>= min_fd`, with close-on-exec set.
pub fn dup_cloexec<Fd: AsRawFd>(fd: Fd, min_fd: RawFd) -> io::Result<RawFd> {
    let res = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, min_fd) };
    cvt(res)
}

pub fn tcsetpgrp<Fd: AsRawFd>(fd: Fd, pgid: Pid) -> io::Result<()> {
    let res = unsafe { libc::tcsetpgrp(fd.as_raw_fd(), pgid.as_raw()) };
    cvt(res)?;
    Ok(())
}

pub fn tcgetattr<Fd: AsRawFd>(fd: Fd) -> io::Result<libc::termios> {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    let res = unsafe { libc::tcgetattr(fd.as_raw_fd(), termios.as_mut_ptr()) };
    cvt(res)?;
    Ok(unsafe { termios.assume_init() })
}

pub fn tcsetattr<Fd: AsRawFd>(
    fd: Fd,
    action: libc::c_int,
    termios: &libc::termios,
) -> io::Result<()> {
    let res = unsafe { libc::tcsetattr(fd.as_raw_fd(), action, termios) };
    cvt(res)?;
    Ok(())
}

pub fn isatty<Fd: AsRawFd>(fd: Fd) -> bool {
    unsafe { libc::isatty(fd.as_raw_fd()) == 1 }
}

pub fn getpgrp() -> Pid {
    // getpgrp() is always successful
    Pid(unsafe { libc::getpgrp() })
}

pub fn tcgetpgrp<Fd: AsRawFd>(fd: Fd) -> io::Result<Pid> {
    let res = unsafe { libc::tcgetpgrp(fd.as_raw_fd()) };
    Ok(Pid(cvt(res)?))
}

pub fn setpgid(pid: Pid, pgid: Pid) -> io::Result<()> {
    let res = unsafe { libc::setpgid(pid.as_raw(), pgid.as_raw()) };
    cvt(res)?;
    Ok(())
}

/// Disposition of a signal, see [`signal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigHandler {
    /// `SIG_DFL`
    Default,
    /// `SIG_IGN`
    Ignore,
    /// [`on_signal`]: the signal is only recorded (see [`take_pending`]) and
    /// the wake fd poked. With `SA_RESTART`, so no other system call fails
    /// with `EINTR` because of it.
    Catch,
}

/// Set the disposition of `sig` (implemented with `sigaction(2)`).
///
/// It is async-signal-safe, so it can be used inside a `pre_exec` closure.
pub fn signal(sig: Signal, handler: SigHandler) -> io::Result<()> {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = match handler {
        SigHandler::Default => libc::SIG_DFL,
        SigHandler::Ignore => libc::SIG_IGN,
        SigHandler::Catch => {
            action.sa_flags = libc::SA_RESTART;
            on_signal as extern "C" fn(libc::c_int) as usize
        }
    };

    let res = unsafe {
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(sig as libc::c_int, &action, std::ptr::null_mut())
    };
    cvt(res)?;
    Ok(())
}

/// The signals [`on_signal`] caught and nobody took yet: bit `n` is signal `n`
/// (they are all below 64).
static PENDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The write end `on_signal` pokes, `-1` when none.
static WAKE_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    use std::sync::atomic::Ordering;

    // Async-signal-safe: an atomic or, then one `write`, `errno` put back for
    // the code it interrupted. A full pipe is fine, it is already readable.
    PENDING.fetch_or(1 << sig, Ordering::SeqCst);

    let fd = WAKE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        unsafe {
            let errno = *libc::__errno_location();
            libc::write(fd, [1u8].as_ptr().cast(), 1);
            *libc::__errno_location() = errno;
        }
    }
}

/// Have a caught signal ([`SigHandler::Catch`]) write a byte to `fd` (a
/// non-blocking pipe), the self-pipe trick: a single-threaded shell waiting in
/// `poll(2)` for its input also wakes up when a signal arrives (a trapped one,
/// or the `SIGCHLD` of `set -b`). `None` stops it.
pub fn set_wake_fd(fd: Option<RawFd>) {
    WAKE_FD.store(fd.unwrap_or(-1), std::sync::atomic::Ordering::Relaxed);
}

/// Whether a caught signal has not been taken yet.
pub fn has_pending() -> bool {
    PENDING.load(std::sync::atomic::Ordering::SeqCst) != 0
}

/// The caught signals since the last call, in the order of their numbers.
pub fn take_pending() -> Vec<Signal> {
    signals_in(PENDING.swap(0, std::sync::atomic::Ordering::SeqCst))
}

/// The caught signals that nobody took yet, left pending (`wait` looks at them
/// to know it was interrupted; the trap actions take them later).
pub fn peek_pending() -> Vec<Signal> {
    signals_in(PENDING.load(std::sync::atomic::Ordering::SeqCst))
}

/// Forget one caught signal, leaving the others pending.
pub fn discard_pending(sig: Signal) {
    PENDING.fetch_and(!(1 << sig as u64), std::sync::atomic::Ordering::SeqCst);
}

fn signals_in(bits: u64) -> Vec<Signal> {
    (1..64)
        .filter(|sig| bits & (1 << sig) != 0)
        .filter_map(|sig| Signal::try_from(sig).ok())
        .collect()
}

/// Forget the caught signals: a forked child has not caught the ones its
/// parent did.
pub fn clear_pending() {
    PENDING.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the signal is ignored right now (`SIG_IGN`).
pub fn is_ignored(sig: Signal) -> bool {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    let res = unsafe { libc::sigaction(sig as libc::c_int, std::ptr::null(), &mut action) };

    res == 0 && action.sa_sigaction == libc::SIG_IGN
}

/// Wait until one of the fds can be read (or has hung up), and say which.
/// An interruption by a signal gives none.
pub fn poll_readable(fds: &[RawFd]) -> io::Result<Vec<bool>> {
    let mut pollfds: Vec<libc::pollfd> = fds
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();

    let res = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) };
    if res < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(vec![false; fds.len()]);
        }
        return Err(err);
    }

    Ok(pollfds.iter().map(|p| p.revents != 0).collect())
}

/// Which side of a [`fork`] the caller is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkResult {
    Parent(Pid),
    Child,
}

/// Create a child process, a copy of the caller.
///
/// # Safety
///
/// After a fork in a multi-threaded process the child may only call
/// async-signal-safe functions: another thread could have held a lock (e.g. the
/// allocator's) that stays locked forever in the child. The shell must stay
/// single-threaded for its children to run ordinary Rust code.
pub unsafe fn fork() -> io::Result<ForkResult> {
    let res = cvt(unsafe { libc::fork() })?;

    Ok(match res {
        0 => ForkResult::Child,
        pid => ForkResult::Parent(Pid(pid)),
    })
}

/// Terminate the process at once: no destructors, no unwinding, no `atexit`
/// handlers and no flushing of the std buffers.
pub fn _exit(code: i32) -> ! {
    unsafe { libc::_exit(code) }
}

/// The home directory of the user `login` (`getpwnam`), `None` when there is
/// no such user (or its directory is not UTF-8). Only sound because the shell
/// is single-threaded: `getpwnam` keeps its result in static storage.
pub fn home_dir(login: &str) -> Option<String> {
    let login = std::ffi::CString::new(login).ok()?;
    // SAFETY: `login` is a valid C string; the result is read at once.
    let entry = unsafe { libc::getpwnam(login.as_ptr()) };
    if entry.is_null() {
        return None;
    }
    // SAFETY: `entry` points to a valid `passwd`, `pw_dir` to a C string.
    let dir = unsafe { std::ffi::CStr::from_ptr((*entry).pw_dir) };
    dir.to_str().ok().map(String::from)
}

pub fn kill(pid: Pid, sig: Signal) -> io::Result<()> {
    let res = unsafe { libc::kill(pid.as_raw(), sig as libc::c_int) };
    cvt(res)?;
    Ok(())
}

/// `kill(2)` with a signal number, which can be 0 (only checks that the process
/// exists) or one [`Signal`] doesn't know. A negative `pid` is a process group.
pub fn kill_raw(pid: Pid, signum: libc::c_int) -> io::Result<()> {
    cvt(unsafe { libc::kill(pid.as_raw(), signum) })?;
    Ok(())
}

/// `{CHILD_MAX}`: how many processes a user may have at a time, which is how
/// many children's statuses the shell may be asked to remember. POSIX's
/// minimum (25) when the system doesn't say.
pub fn child_max() -> usize {
    match unsafe { libc::sysconf(libc::_SC_CHILD_MAX) } {
        n if n > 0 => n as usize,
        _ => 25,
    }
}

/// The name of every signal, in the order of their numbers (`kill -l`).
pub fn signal_list() -> Vec<Signal> {
    let mut all: Vec<Signal> = SIGNAL_NAMES.iter().map(|(_, sig)| *sig).collect();
    all.sort_by_key(|sig| *sig as i32);
    all
}

pub fn waitpid(pid: WaitPid, options: libc::c_int) -> io::Result<WaitRes> {
    let w_pid = match pid {
        WaitPid::Any => Pid(-1),
        WaitPid::CallerGroup => Pid(0),
        WaitPid::Single(pid) => pid,
        WaitPid::Group(pgid) => Pid(-pgid.as_raw()),
    };

    let mut wstatus: i32 = 0;
    let res: pid_t = unsafe { libc::waitpid(w_pid.as_raw(), &mut wstatus, options) };
    let res = cvt(res)?;

    if res == 0 {
        return Ok(WaitRes::StillAlive);
    }

    let pid = Pid::from_raw(res);

    let wait_res = if libc::WIFEXITED(wstatus) {
        WaitRes::Exited(pid, libc::WEXITSTATUS(wstatus))
    } else if libc::WIFSIGNALED(wstatus) {
        let termsig = Signal::try_from(libc::WTERMSIG(wstatus))?;
        let coredump = libc::WCOREDUMP(wstatus);
        WaitRes::Signaled(pid, termsig, coredump)
    } else if libc::WIFSTOPPED(wstatus) {
        let stopsig = Signal::try_from(libc::WSTOPSIG(wstatus))?;
        WaitRes::Stopped(pid, stopsig)
    } else {
        assert!(libc::WIFCONTINUED(wstatus));
        WaitRes::Continued(pid)
    };

    Ok(wait_res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_names() {
        assert_eq!(Signal::from_name("INT"), Some(Signal::SIGINT));
        assert_eq!(Signal::from_name("sigusr1"), Some(Signal::SIGUSR1));
        assert_eq!(Signal::from_name("SIGHUP"), Some(Signal::SIGHUP));
        assert_eq!(Signal::from_name("FOO"), None);
        assert_eq!(Signal::from_name("SIG"), None);
        assert_eq!(Signal::SIGTERM.name(), "TERM");
    }

    #[test]
    fn fork_and_exit() {
        // The test harness is multi-threaded: the child only calls `_exit`,
        // which is async-signal-safe.
        match unsafe { fork() }.unwrap() {
            ForkResult::Child => _exit(3),
            ForkResult::Parent(pid) => {
                let res = waitpid(WaitPid::Single(pid), 0).unwrap();
                assert!(matches!(res, WaitRes::Exited(p, 3) if p == pid), "{res:?}");
            }
        }
    }
}

/// A pipe with both ends close-on-exec: the read end and the write end.
pub fn pipe_cloexec() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    cvt(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) })?;
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// A pipe with both ends close-on-exec and non-blocking, for [`set_wake_fd`].
pub fn pipe_nonblocking() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    cvt(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) })?;
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// An anonymous temporary file, read and write: created in `$TMPDIR` (or
/// `/tmp`) under a name nobody else has, and unlinked at once.
pub fn temp_file() -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    let dir = std::env::temp_dir();
    loop {
        let name = format!(
            "rush-here-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = dir.join(name);

        match File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                std::fs::remove_file(&path)?;
                return Ok(file);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}
