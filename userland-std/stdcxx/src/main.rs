//! STDCXX64: C and C++ in a program with Rust's std (docs/STD64.md, "C and
//! C++"): structure layouts, the C functions, locks; exceptions and panics
//! through each other's frames; then userland64/c/samples/cxxtest.cpp, the
//! tests of libc++, against this C library.
//!
//! Prints `PASS name` / `FAIL name: why` per check, and a summary.

use std::ffi::{CStr, c_char, c_int, c_long};
use std::sync::Mutex;

use rs2libc as _;

#[repr(C)]
struct Entry {
    name: *const c_char,
    value: c_long,
}

unsafe extern "C" {
    static stdcxx_layout: [Entry; 0];
    fn stdcxx_stdio() -> c_int;
    fn stdcxx_functions() -> c_int;
    fn stdcxx_locks() -> c_int;
    fn stdcxx_signals() -> c_int;
    fn stdcxx_smash(s: *mut c_char, n: c_int);
    fn stdcxx_leave_in_buffer();
    fn cxxtest_main(argc: c_int, argv: *const *const c_char) -> c_int;
    fn cxx_catches(n: c_int) -> c_int;
    fn cxx_static_names() -> c_int;
    fn cxx_thread_local() -> c_int;
    fn cxx_thread() -> c_int;
    fn cxx_timed_waits() -> c_int;
}
unsafe extern "C-unwind" {
    fn cxx_throw(n: c_int);
    fn cxx_through_rust(n: c_int) -> c_int;
    fn cxx_around_panic();
    fn cxx_catch_all_panic() -> c_int;
}

static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[unsafe(no_mangle)]
extern "C" fn note(what: *const c_char) {
    let what = unsafe { CStr::from_ptr(what) }.to_string_lossy().into_owned();
    if std::env::args().nth(1).as_deref() == Some("child-exit-order") {
        println!("{what}");
    }
    NOTES.lock().unwrap().push(what);
}

fn notes() -> Vec<String> {
    std::mem::take(&mut NOTES.lock().unwrap())
}

struct Guard(&'static CStr);
impl Drop for Guard {
    fn drop(&mut self) {
        note(self.0.as_ptr());
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn rust_callback(n: c_int) -> c_int {
    let _g = Guard(c"Rust guard");
    unsafe { cxx_throw(n) };
    0
}

#[unsafe(no_mangle)]
extern "C-unwind" fn rust_panics() {
    let _g = Guard(c"Rust guard in the panic");
    std::panic::panic_any(77i32);
}

struct T {
    pass: usize,
    fail: usize,
}

impl T {
    fn check(&mut self, name: &str, ok: bool, why: impl std::fmt::Debug) {
        if ok {
            self.pass += 1;
            println!("PASS {name}");
        } else {
            self.fail += 1;
            println!("FAIL {name}: {why:?}");
        }
    }
}

/// What C says of its structures and constants, against the libc crate
/// (which std and rs2libc use).
fn layouts(t: &mut T) {
    let mut want: Vec<(&str, i64)> = Vec::new();
    macro_rules! size { ($($c:literal $r:ty),* $(,)?) => { $(want.push(($c, size_of::<$r>() as i64));)* } }
    macro_rules! field { ($($c:literal $r:ident $f:ident),* $(,)?) => { $(want.push((concat!($c, ".", stringify!($f)), std::mem::offset_of!(libc::$r, $f) as i64));)* } }
    macro_rules! konst { ($($c:ident)*) => { $(want.push((stringify!($c), libc::$c as i64));)* } }
    size!("struct stat" libc::stat, "struct timespec" libc::timespec, "struct timeval" libc::timeval, "struct tm" libc::tm,
        "struct dirent" libc::dirent, "struct statvfs" libc::statvfs, "struct rusage" libc::rusage, "struct rlimit" libc::rlimit,
        "struct utsname" libc::utsname, "struct passwd" libc::passwd, "struct sigaction" libc::sigaction, "siginfo_t" libc::siginfo_t, "ucontext_t" libc::ucontext_t,
        "sigset_t" libc::sigset_t, "stack_t" libc::stack_t, "struct pollfd" libc::pollfd, "struct sockaddr_in" libc::sockaddr_in,
        "struct sockaddr_in6" libc::sockaddr_in6, "struct sockaddr_storage" libc::sockaddr_storage, "struct addrinfo" libc::addrinfo,
        "struct msghdr" libc::msghdr, "struct flock" libc::flock, "pthread_mutex_t" libc::pthread_mutex_t,
        "pthread_cond_t" libc::pthread_cond_t, "pthread_rwlock_t" libc::pthread_rwlock_t, "pthread_attr_t" libc::pthread_attr_t,
        "pthread_once_t" libc::pthread_once_t, "pthread_mutexattr_t" libc::pthread_mutexattr_t,
        "pthread_condattr_t" libc::pthread_condattr_t, "pthread_barrier_t" libc::pthread_barrier_t, "sem_t" libc::sem_t,
        "posix_spawnattr_t" libc::posix_spawnattr_t, "posix_spawn_file_actions_t" libc::posix_spawn_file_actions_t,
        "off_t" libc::off_t, "dev_t" libc::dev_t, "ino_t" libc::ino_t, "mode_t" libc::mode_t, "time_t" libc::time_t,
        "socklen_t" libc::socklen_t, "wchar_t" libc::wchar_t);
    field!("struct stat" stat st_mode, "struct stat" stat st_size, "struct stat" stat st_blocks, "struct tm" tm tm_gmtoff, "struct tm" tm tm_zone,
        "struct dirent" dirent d_type, "struct dirent" dirent d_name, "struct statvfs" statvfs f_bavail, "struct statvfs" statvfs f_namemax,
        "struct rusage" rusage ru_maxrss, "struct rusage" rusage ru_nivcsw, "struct utsname" utsname machine, "struct passwd" passwd pw_dir,
        "struct sigaction" sigaction sa_flags, "struct addrinfo" addrinfo ai_addr, "struct addrinfo" addrinfo ai_next,
        "struct msghdr" msghdr msg_flags, "struct flock" flock l_pid, "ucontext_t" ucontext_t uc_mcontext, "ucontext_t" ucontext_t uc_sigmask);
    want.push(("struct stat.st_mtim", std::mem::offset_of!(libc::stat, st_mtime) as i64));
    want.push(("CLOCKS_PER_SEC", 1_000_000));
    want.push(("BUFSIZ > 0", 1));
    konst!(O_CREAT O_EXCL O_TRUNC O_APPEND O_NONBLOCK O_CLOEXEC O_DIRECTORY F_SETFL F_DUPFD_CLOEXEC EAGAIN ENOTEMPTY ETIMEDOUT
        EINPROGRESS EOVERFLOW EILSEQ S_IFMT S_IFDIR S_IFREG MAP_PRIVATE MAP_ANONYMOUS MAP_FIXED MAP_NORESERVE PROT_EXEC MADV_DONTNEED
        SIGSEGV SIGCHLD SIGTERM SA_SIGINFO CLOCK_MONOTONIC _SC_PAGESIZE _SC_NPROCESSORS_ONLN LC_ALL LC_CTYPE POLLIN POLLOUT POLLHUP
        SOL_SOCKET SO_REUSEADDR AF_INET6 EAI_NONAME RLIMIT_NOFILE RLIMIT_STACK PTHREAD_MUTEX_RECURSIVE WNOHANG REG_RIP REG_CR2);
    let mut bad = Vec::new();
    let mut n = 0;
    let mut e = (&raw const stdcxx_layout).cast::<Entry>();
    unsafe {
        while !(*e).name.is_null() {
            let name = CStr::from_ptr((*e).name).to_str().unwrap();
            let expected = want.iter().find(|w| w.0 == name).map(|w| w.1);
            if expected != Some((*e).value) {
                bad.push((name, (*e).value, expected));
            }
            n += 1;
            e = e.add(1);
        }
    }
    t.check(&format!("{n} layouts and constants as in the libc crate"), bad.is_empty() && n == want.len(), (&bad, want.len()));
}

fn mixed(t: &mut T) {
    unsafe {
        t.check("C++ static constructor before main", cxx_static_names() == 23, cxx_static_names());
        let r = cxx_catches(42);
        t.check("C++ throws and catches", r == 42 && notes() == ["C++ guard"], r);
        let r = cxx_through_rust(9);
        t.check("exception through Rust's frames", r == -9 && notes() == ["Rust guard"], r);
        std::panic::set_hook(Box::new(|_| {}));
        let r = std::panic::catch_unwind(|| cxx_around_panic());
        let n = notes();
        t.check("panic through C++'s frames", r.is_err_and(|e| e.downcast_ref() == Some(&77i32)) && n == ["Rust guard in the panic", "C++ guard around a panic"], n);
        let r = std::panic::catch_unwind(|| cxx_catch_all_panic());
        let n = notes();
        t.check("panic through catch (...) and throw;", r.is_err_and(|e| e.downcast_ref() == Some(&77i32)) && n == ["Rust guard in the panic", "catch (...)"], n);
        _ = std::panic::take_hook();
        t.check("C++ works after the panics", cxx_catches(1) == 1, 0);
        notes();
        let h = std::thread::spawn(|| (cxx_thread_local(), cxx_thread_local()));
        let r = h.join().unwrap();
        t.check("thread_local in Rust's thread", r == (4, 5) && notes() == ["thread_local destructor"], r);
        let r = cxx_thread();
        t.check("std::thread calling Rust", r == 5 && notes() == ["Rust guard"], r);
        let r = cxx_timed_waits();
        t.check("100 waits that time out", r == 0, r);
    }
    // Rust cannot catch an exception: the process ends, as with Linux.
    let me = std::env::current_exe().unwrap();
    let o = std::process::Command::new(&me).arg("child-exit-order").output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).replace('\r', "");
    t.check("exit: thread_local, then static destructors, C's buffers", text == "thread_local destructor\nstatic destructor\nbuffered by C", &text);
    let o = std::process::Command::new(&me).arg("child-smash").output().unwrap();
    let text = String::from_utf8_lossy(&o.stderr);
    t.check("-fstack-protector", text.contains("stack smashing") && !o.status.success(), (&text, o.status));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cargs: Vec<std::ffi::CString> = args.iter().map(|a| std::ffi::CString::new(a.as_str()).unwrap()).collect();
    let mut argv: Vec<*const c_char> = cargs.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    let cxxtest = || unsafe { cxxtest_main(args.len() as c_int, argv.as_ptr()) };
    match args.get(1).map(String::as_str) {
        Some("child-exit-order") => unsafe {
            cxx_thread_local();
            stdcxx_leave_in_buffer();
            std::process::exit(0);
        },
        Some("child-smash") => unsafe { stdcxx_smash(std::ptr::null_mut(), 64) },
        Some(a) if a.starts_with("child") => std::process::exit(cxxtest()),
        _ => {}
    }
    println!("STDCXX64: C and C++ in a program with Rust's std");
    let mut t = T { pass: 0, fail: 0 };
    layouts(&mut t);
    for (name, f) in [("stdio", stdcxx_stdio as unsafe extern "C" fn() -> c_int), ("C functions", stdcxx_functions), ("pthread locks", stdcxx_locks), ("faults as signals", stdcxx_signals)] {
        let line = unsafe { f() };
        t.check(name, line == 0, format!("layout.c:{line}, {}", std::io::Error::last_os_error()));
    }
    mixed(&mut t);
    let n = cxxtest();
    t.check("cxxtest.cpp", n == 0, n);
    println!("stdcxx: {} passed, {} failed", t.pass, t.fail);
    std::process::exit((t.fail != 0) as i32);
}
