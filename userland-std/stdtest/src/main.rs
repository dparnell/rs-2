//! STDTEST: Rust's standard library on rs2 (rs2libc). Runs the sections
//! named on the command line (default: all but `host`):
//!
//! - `threads`: Mutex/Condvar/RwLock/Barrier/channels/scoped threads,
//!   thread-locals and their destructors, park/unpark, sleeping
//! - `fs`: files and directories on C: (write, read, append, seek, set_len,
//!   metadata, read_dir, rename, copy, remove_dir_all, canonicalize, errors)
//! - `time`, `env` (arguments, variables, current_exe/current_dir)
//! - `panic`: catch_unwind, drops during unwinding, a panicking thread
//! - `mem`: a large HashMap and Vec, then the address space limit (how many
//!   MB can be allocated in 16 MB pieces; more than 512 with high memory)
//! - `dll` (64-bit): DLLs with std
//! - `pipes`: poll on pipes (and sockets with them), O_NONBLOCK, a child
//!   that fills standard error before standard output
//! - `mapping` (64-bit): mmap, munmap, mprotect and madvise on ranges of
//!   pages, and the faults of memory without access
//! - `mem64` (64-bit): memory above 4 GB and calls with data there
//! - `net`: loopback TCP (1 MB echoed), UDP, a refused connection, timeouts,
//!   name lookup
//! - `process`: Command with piped output (CMD /C ECHO)
//! - `swap [MB [SECONDS [THREADS]]]`: fills so much memory, more than the
//!   machine has, and checks its contents until the time is over
//! - `host HOST:PORT`: an HTTP GET from a host server (tools/scripts:
//!   `python3 -m http.server`)
//!
//! Prints `PASS name` / `FAIL name: why` per check and a summary.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use rs2libc as _;

struct T {
    pass: usize,
    fail: usize,
}

impl T {
    fn check(&mut self, name: &str, ok: bool, why: impl std::fmt::Display) {
        if ok {
            self.pass += 1;
            println!("PASS {name}");
        } else {
            self.fail += 1;
            println!("FAIL {name}: {why}");
        }
    }
    fn ok<E: std::fmt::Debug>(&mut self, name: &str, r: Result<bool, E>) {
        match r {
            Ok(b) => self.check(name, b, "wrong result"),
            Err(e) => self.check(name, false, format!("{e:?}")),
        }
    }
}

fn threads(t: &mut T) {
    // Mutex under contention.
    let counter = Arc::new(Mutex::new(0u32));
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let c = counter.clone();
            std::thread::spawn(move || {
                for _ in 0..10000 {
                    *c.lock().unwrap() += 1;
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let n = *counter.lock().unwrap();
    t.check("mutex 8 threads x 10000", n == 80000, n);

    // Condvar ping-pong.
    let pair = Arc::new((Mutex::new(0u32), Condvar::new()));
    let p2 = pair.clone();
    let h = std::thread::spawn(move || {
        let (m, c) = &*p2;
        for i in 0..1000 {
            let mut v = m.lock().unwrap();
            while *v != 2 * i + 1 {
                v = c.wait(v).unwrap();
            }
            *v += 1;
            c.notify_all();
        }
    });
    {
        let (m, c) = &*pair;
        for i in 0..1000 {
            let mut v = m.lock().unwrap();
            while *v != 2 * i {
                v = c.wait(v).unwrap();
            }
            *v += 1;
            c.notify_all();
        }
    }
    h.join().unwrap();
    t.check("condvar ping-pong 1000", *pair.0.lock().unwrap() == 2000, "");

    // Condvar timeout.
    let start = Instant::now();
    let (m, c) = (Mutex::new(()), Condvar::new());
    let (_g, r) = c.wait_timeout(m.lock().unwrap(), Duration::from_millis(200)).unwrap();
    let el = start.elapsed();
    t.check("condvar wait_timeout 200 ms", r.timed_out() && el >= Duration::from_millis(190) && el < Duration::from_secs(2), format!("{el:?}"));

    // RwLock: readers together, then a writer.
    let rw = Arc::new(RwLock::new(5));
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let rw = rw.clone();
            std::thread::spawn(move || *rw.read().unwrap())
        })
        .collect();
    let sum: i32 = readers.into_iter().map(|h| h.join().unwrap()).sum();
    *rw.write().unwrap() += 1;
    t.check("rwlock", sum == 20 && *rw.read().unwrap() == 6, sum);

    // Channels.
    let (tx, rx) = mpsc::channel();
    for k in 0..4 {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for i in 0..2500u64 {
                tx.send(k * 10000 + i).unwrap();
            }
        });
    }
    drop(tx);
    let got: Vec<u64> = rx.iter().collect();
    t.check("mpsc 4 senders x 2500", got.len() == 10000, got.len());
    let (stx, srx) = mpsc::sync_channel::<u32>(1);
    let h = std::thread::spawn(move || (0..100).map(|_| srx.recv().unwrap()).sum::<u32>());
    for i in 0..100 {
        stx.send(i).unwrap();
    }
    t.check("sync_channel(1)", h.join().unwrap() == 4950, "");

    // Barrier.
    let b = Arc::new(Barrier::new(5));
    let hits = Arc::new(AtomicUsize::new(0));
    let hs: Vec<_> = (0..5)
        .map(|_| {
            let (b, hits) = (b.clone(), hits.clone());
            std::thread::spawn(move || {
                hits.fetch_add(1, Ordering::SeqCst);
                b.wait();
                hits.load(Ordering::SeqCst)
            })
        })
        .collect();
    let all = hs.into_iter().all(|h| h.join().unwrap() == 5);
    t.check("barrier 5", all, "");

    // Scoped threads borrowing the stack.
    let mut data = vec![1u64; 1000];
    std::thread::scope(|s| {
        for chunk in data.chunks_mut(250) {
            s.spawn(move || chunk.iter_mut().for_each(|x| *x *= 3));
        }
    });
    t.check("thread::scope", data.iter().sum::<u64>() == 3000, "");

    // Thread-locals and their destructors.
    struct D(Arc<AtomicUsize>);
    impl Drop for D {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    thread_local! {
        static TL: std::cell::RefCell<Option<D>> = const { std::cell::RefCell::new(None) };
        static N: std::cell::Cell<u32> = const { std::cell::Cell::new(7) };
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let hs: Vec<_> = (0..4)
        .map(|i| {
            let d = drops.clone();
            std::thread::spawn(move || {
                N.with(|n| n.set(n.get() + i));
                TL.with(|t| *t.borrow_mut() = Some(D(d)));
                N.with(|n| n.get())
            })
        })
        .collect();
    let vals: Vec<u32> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    t.check("thread_local values", vals == [7, 8, 9, 10] && N.with(|n| n.get()) == 7, format!("{vals:?}"));
    t.check("thread_local destructors", drops.load(Ordering::SeqCst) == 4, drops.load(Ordering::SeqCst));

    // park/unpark.
    let flag = Arc::new(AtomicUsize::new(0));
    let f2 = flag.clone();
    let h = std::thread::spawn(move || {
        while f2.load(Ordering::SeqCst) == 0 {
            std::thread::park();
        }
    });
    std::thread::sleep(Duration::from_millis(50));
    flag.store(1, Ordering::SeqCst);
    h.thread().unpark();
    h.join().unwrap();
    t.check("park/unpark", true, "");

    let name = std::thread::Builder::new().name("worker".into()).stack_size(256 << 10).spawn(|| {
        std::thread::current().name().map(String::from)
    });
    let ok = name.map(|h| h.join().unwrap());
    t.check("Builder name+stack", matches!(&ok, Ok(Some(n)) if n == "worker"), format!("{ok:?}"));

    // Many short-lived threads (TLS selectors and blocks are recycled).
    let mut ok = true;
    for _ in 0..200 {
        ok &= std::thread::spawn(|| 1).join().unwrap() == 1;
    }
    t.check("200 threads in turn", ok, "");

    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(100));
    let el = start.elapsed();
    t.check("sleep 100 ms", el >= Duration::from_millis(100) && el < Duration::from_millis(1000), format!("{el:?}"));
    let p = std::thread::available_parallelism();
    t.check("available_parallelism", p.is_ok(), format!("{p:?}"));
    println!("     ({} CPUs)", p.map(|n| n.get()).unwrap_or(0));
}

fn fs(t: &mut T, root: &str) {
    let dir = format!("{root}/STDTEST.TMP");
    let _ = std::fs::remove_dir_all(&dir);
    t.ok("create_dir_all", std::fs::create_dir_all(format!("{dir}/SUB/DEEP")).map(|_| true));
    let file = format!("{dir}/DATA.BIN");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 + i / 256) as u8).collect();
    t.ok("write 100 KB", std::fs::write(&file, &data).map(|_| true));
    t.ok("read back", std::fs::read(&file).map(|r| r == data));
    t.ok("metadata len", std::fs::metadata(&file).map(|m| m.len() == 100_000 && m.is_file()));
    t.ok("metadata dir", std::fs::metadata(&dir).map(|m| m.is_dir()));
    t.ok(
        "modified time",
        std::fs::metadata(&file).and_then(|m| m.modified()).map(|m| {
            let age = SystemTime::now().duration_since(m).unwrap_or_default();
            age < Duration::from_secs(120)
        }),
    );
    let r = (|| -> std::io::Result<bool> {
        let mut f = std::fs::OpenOptions::new().append(true).open(&file)?;
        f.write_all(b"tail")?;
        drop(f);
        let mut f = std::fs::File::open(&file)?;
        f.seek(SeekFrom::End(-4))?;
        let mut b = [0; 4];
        f.read_exact(&mut b)?;
        Ok(&b == b"tail")
    })();
    t.ok("append + seek", r);
    let r = (|| -> std::io::Result<bool> {
        let f = std::fs::OpenOptions::new().write(true).open(&file)?;
        f.set_len(10)?;
        drop(f);
        Ok(std::fs::metadata(&file)?.len() == 10)
    })();
    t.ok("set_len", r);
    let r = (|| -> std::io::Result<bool> {
        let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(format!("{dir}/RW.TXT"))?;
        write!(f, "line one\nline two\n")?;
        f.seek(SeekFrom::Start(0))?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        Ok(s == "line one\nline two\n")
    })();
    t.ok("read+write file", r);
    t.ok("copy", std::fs::copy(&file, format!("{dir}/COPY.BIN")).map(|n| n == 10));
    t.ok("rename", std::fs::rename(format!("{dir}/COPY.BIN"), format!("{dir}/SUB/MOVED.BIN")).map(|_| true));
    t.ok("rename over existing", std::fs::rename(format!("{dir}/RW.TXT"), format!("{dir}/DATA.BIN")).map(|_| true));
    let names: Result<Vec<String>, _> =
        std::fs::read_dir(&dir).and_then(|d| d.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned())).collect());
    let mut names = names.unwrap_or_default();
    names.sort();
    t.check("read_dir", names == ["DATA.BIN", "SUB"], format!("{names:?}"));
    let types: Vec<bool> = std::fs::read_dir(format!("{dir}/SUB"))
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).collect())
        .unwrap_or_default();
    t.check("file_type", types.len() == 2 && types.iter().filter(|&&d| d).count() == 1, format!("{types:?}"));
    let e = std::fs::File::open(format!("{dir}/MISSING.TXT"));
    t.check("NotFound", matches!(&e, Err(e) if e.kind() == std::io::ErrorKind::NotFound), format!("{e:?}"));
    let e = std::fs::create_dir(&dir);
    t.check("AlreadyExists", matches!(&e, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists), format!("{e:?}"));
    let e = std::fs::remove_dir(&dir);
    t.check("remove_dir not empty", e.is_err(), format!("{e:?}"));
    let c = std::fs::canonicalize(format!("{dir}/SUB/../DATA.BIN"));
    t.check(
        "canonicalize",
        matches!(&c, Ok(p) if p.to_string_lossy().replace('/', "\\").eq_ignore_ascii_case(&format!("{}\\STDTEST.TMP\\DATA.BIN", root.trim_end_matches('/')))),
        format!("{c:?}"),
    );
    if cfg!(target_pointer_width = "64") {
        // Path joins drives like any other name; rs2libc makes sense of it.
        let j = std::path::Path::new("C:/OS2").join(format!("{dir}/DATA.BIN"));
        t.check("path with a drive in it", j.exists(), format!("{j:?}"));
        let p = format!("{dir}/OPEN.BIN");
        let f = std::fs::File::create(&p);
        let r = std::fs::remove_file(&p);
        drop(f);
        t.check("delete an open file", r.is_ok() && !std::path::Path::new(&p).exists(), format!("{r:?}"));
        let long = "x".repeat(20000);
        let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["echo-len", &long]).output();
        t.check("20,000 byte argument", matches!(&out, Ok(o) if String::from_utf8_lossy(&o.stdout).contains("20000")), format!("{out:?}"));
        let r = std::process::Command::new(std::env::current_exe().unwrap()).arg("x".repeat(70000)).output();
        t.check("argument too long", matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::ArgumentListTooLong), format!("{:?}", r.is_ok()));
    }
    let before = std::env::current_dir();
    let r = std::env::set_current_dir(&dir).and_then(|_| std::fs::read_to_string("DATA.BIN"));
    t.check("set_current_dir + relative path", matches!(&r, Ok(s) if s.starts_with("line one")), format!("{r:?}"));
    if let Ok(b) = before {
        let _ = std::env::set_current_dir(b);
    }
    // Positional I/O, locks, times.
    use std::os::unix::fs::FileExt;
    let pos = format!("{dir}/POS.BIN");
    let r = (|| -> std::io::Result<bool> {
        let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&pos)?;
        f.write_all(b"0123456789")?;
        f.write_all_at(b"XY", 4)?;
        let mut b = [0; 4];
        f.read_exact_at(&mut b, 3)?;
        Ok(&b == b"3XY6" && f.stream_position()? == 10)
    })();
    t.ok("read_at/write_at", r);
    let r = (|| -> std::io::Result<bool> {
        let a = std::fs::OpenOptions::new().read(true).write(true).open(&pos)?;
        a.lock()?;
        // Another process: OS/2's locks are a process's.
        let exe = std::env::current_exe()?;
        let try_it = || std::process::Command::new(&exe).args(["child-lock", &pos]).status().map(|s| s.code());
        let held = try_it()?;
        let readable = std::fs::read(&pos)?.len() == 10;
        a.unlock()?;
        let free = try_it()?;
        a.lock_shared()?;
        let shared = try_it()?;
        a.unlock()?;
        if (held, readable, free, shared) != (Some(1), true, Some(0), Some(1)) {
            println!("     held {held:?} readable {readable} free {free:?} shared {shared:?}");
            return Ok(false);
        }
        Ok(true)
    })();
    t.ok("File::lock, try_lock in another process", r);
    #[cfg(target_pointer_width = "64")]
    t.ok("fcntl record locks", record_locks(&pos));
    #[cfg(target_pointer_width = "64")]
    t.ok("150 threads with 8 MB stacks at once", big_stacks());
    let r = (|| -> std::io::Result<bool> {
        let f = std::fs::OpenOptions::new().write(true).open(&pos)?;
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        f.set_modified(when)?;
        drop(f);
        Ok(std::fs::metadata(&pos)?.modified()? == when)
    })();
    t.ok("set_modified", r);
    t.ok("remove_dir_all", std::fs::remove_dir_all(&dir).map(|_| true));
    t.check("gone", std::fs::metadata(&dir).is_err(), "");
}

fn time(t: &mut T) {
    let a = Instant::now();
    let mut x = 0u64;
    for i in 0..1_000_000 {
        x = x.wrapping_add(i * i);
    }
    let b = Instant::now();
    t.check("Instant monotonic", b >= a, format!("{x}"));
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    t.check("SystemTime after 2024", matches!(now, Ok(d) if d.as_secs() > 1_704_067_200), format!("{now:?}"));
    println!("     (unix time {:?})", now.map(|d| d.as_secs()));
}

fn env(t: &mut T, args: &[String]) {
    t.check("args[0]", args.first().is_some_and(|a| a.to_ascii_uppercase().contains("STDT")), format!("{args:?}"));
    unsafe { std::env::set_var("STDTEST_VAR", "value 1") };
    t.check("set_var/var", std::env::var("STDTEST_VAR").as_deref() == Ok("value 1"), "");
    t.check("vars has it", std::env::vars().any(|(k, v)| k == "STDTEST_VAR" && v == "value 1"), "");
    unsafe { std::env::remove_var("STDTEST_VAR") };
    t.check("remove_var", std::env::var("STDTEST_VAR").is_err(), "");
    t.check("PATH", std::env::var("PATH").is_ok(), "");
    let exe = std::env::current_exe();
    t.check("current_exe", matches!(&exe, Ok(p) if p.to_string_lossy().to_ascii_uppercase().ends_with(if cfg!(target_pointer_width = "64") { "STDTST64.EXE" } else { "STDTEST.EXE" })), format!("{exe:?}"));
    let cwd = std::env::current_dir();
    t.check("current_dir", matches!(&cwd, Ok(p) if p.to_string_lossy().len() >= 3), format!("{cwd:?}"));
}

fn panics(t: &mut T) {
    std::panic::set_hook(Box::new(|_| {}));
    let n = std::hint::black_box(42);
    let r = std::panic::catch_unwind(|| panic!("boom {n}"));
    let msg = r.as_ref().err().and_then(|e| e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string())));
    t.check("catch_unwind", msg.as_deref() == Some("boom 42"), format!("{msg:?}"));
    struct Flag<'a>(&'a AtomicUsize);
    impl Drop for Flag<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let n = AtomicUsize::new(0);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _a = Flag(&n);
        let _b = Flag(&n);
        let v: Vec<u32> = Vec::new();
        v[3]
    }));
    t.check("drops while unwinding", r.is_err() && n.load(Ordering::SeqCst) == 2, n.load(Ordering::SeqCst));
    let h = std::thread::spawn(|| -> u32 { panic!("in a thread") });
    t.check("panicking thread joins Err", h.join().is_err(), "");
    let r = std::panic::catch_unwind(|| {
        let r = std::panic::catch_unwind(|| panic!("inner"));
        assert!(r.is_err());
        7
    });
    t.check("nested catch_unwind", r.ok() == Some(7), "");
    let _ = std::panic::take_hook();
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.348"]
    fn DosQuerySysInfo(first: u32, last: u32, buf: *mut u32, cb: u32) -> u32;
}

/// QSV_VIRTUALADDRESSLIMIT (MB), 512 if unknown.
fn virtual_address_limit() -> u32 {
    let mut v = 0u32;
    match unsafe { DosQuerySysInfo(30, 30, &mut v, 4) } {
        0 => v,
        _ => 512,
    }
}

fn mem(t: &mut T) {
    let mut m = HashMap::new();
    for i in 0..1_000_000u32 {
        m.insert(i, i.wrapping_mul(2654435761));
    }
    let ok = (0..1_000_000u32).step_by(997).all(|i| m[&i] == i.wrapping_mul(2654435761));
    t.check("HashMap 1M entries", ok && m.len() == 1_000_000, m.len());
    drop(m);
    let mut v: Vec<u8> = Vec::new();
    let r = v.try_reserve_exact(100 << 20);
    if r.is_ok() {
        v.resize(100 << 20, 0xa5);
        v[(100 << 20) - 1] = 1;
    }
    t.check("Vec 100 MB", r.is_ok() && v[12345] == 0xa5 && v[(100 << 20) - 1] == 1, format!("{r:?}"));
    drop(v);
    // How much address space can be had in 16 MB pieces?
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    loop {
        let mut b = Vec::new();
        if b.try_reserve_exact(16 << 20).is_err() || blocks.len() >= 256 {
            break;
        }
        b.push(1);
        blocks.push(b);
    }
    let mb = blocks.len() * 16;
    let high = blocks.iter().filter(|b| b.as_ptr() as usize >= 0x2000_0000).count() * 16;
    println!("     (allocated {mb} MB in 16 MB blocks before failing, {high} MB of them above 512 MB)");
    t.check("at least 256 MB of address space", mb >= 256, mb);
    // With high memory (VIRTUALADDRESSLIMIT above 512) the allocator gets
    // more than the low arena's 512 MB can hold.
    let limit = virtual_address_limit();
    if limit > 512 {
        t.check("more than 512 MB with high memory", mb > 512 && high > 0, format!("{mb} MB, limit {limit}"));
    }
    drop(blocks);
    let mut v: Vec<u8> = Vec::new();
    let r = v.try_reserve_exact(64 << 20);
    t.check("memory reusable after free", r.is_ok(), format!("{r:?}"));
}

/// 64-bit programs: memory above 4 GB, and std working from it (paths,
/// I/O buffers, sockets, program arguments).
#[cfg(target_pointer_width = "64")]
fn mem64(t: &mut T) {
    let mut big: Vec<u64> = Vec::new();
    let r = big.try_reserve_exact((1 << 30) / 8);
    t.check("Vec of 1 GB", r.is_ok(), format!("{r:?}"));
    if r.is_ok() {
        // A page in each 16 MB.
        big.resize((1 << 30) / 8, 0);
        for i in (0..big.len()).step_by(2 << 20) {
            big[i] = i as u64 * 3;
        }
        let ok = (0..big.len()).step_by(2 << 20).all(|i| big[i] == i as u64 * 3);
        t.check("1 GB above 4 GB", ok && big.as_ptr() as usize >= 1 << 32, format!("{:p}", big.as_ptr()));
    }
    // Fill the heap's share of low memory: small blocks come from above.
    let mut fill: Vec<Vec<u8>> = Vec::new();
    while fill.last().is_none_or(|v| (v.as_ptr() as usize) < 1 << 32) && fill.len() < 4096 {
        fill.push(Vec::with_capacity(1 << 20));
    }
    let mut keep = Vec::new();
    let high = loop {
        let s = String::from("C:/STD64HI.TMP");
        if s.as_ptr() as usize >= 1 << 32 || keep.len() > 1_000_000 {
            break s;
        }
        keep.push(s);
    };
    t.check("small blocks above 4 GB", high.as_ptr() as usize >= 1 << 32, format!("{:p}", high.as_ptr()));
    println!("     (after {} small blocks)", keep.len());
    let data: Vec<u8> = (0..3 << 20).map(|i: u32| (i % 253) as u8).collect();
    t.check("3 MB above 4 GB", data.as_ptr() as usize >= 1 << 32, format!("{:p}", data.as_ptr()));
    t.ok("file I/O from there", std::fs::write(&high, &data).and_then(|_| std::fs::read(&high)).map(|d| d == data));
    t.ok("directory from there", std::fs::read_dir("C:/").map(|d| d.flatten().any(|e| e.file_name().eq_ignore_ascii_case("STD64HI.TMP"))));
    let to = String::from("C:/STD64HJ.TMP");
    t.ok("rename, remove", std::fs::rename(&high, &to).and_then(|_| std::fs::remove_file(&to)).map(|_| true));
    let r = (|| -> std::io::Result<bool> {
        let l = std::net::TcpListener::bind("127.0.0.1:0")?;
        let a = l.local_addr()?;
        let d = data.clone();
        let h = std::thread::spawn(move || std::net::TcpStream::connect(a)?.write_all(&d));
        let mut got = Vec::new();
        l.accept()?.0.read_to_end(&mut got)?;
        h.join().unwrap()?;
        Ok(got == data)
    })();
    t.ok("sockets from there", r);
    process(t);
    drop((fill, keep));
}

/// 64-bit DLLs: STDTDLL (its own std, a C interface), STDTRUST (a program
/// sharing a DLL's std).
#[cfg(target_pointer_width = "64")]
fn dlls(t: &mut T) {
    use std::ffi::{CStr, c_char, c_void};
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
        fn dlclose(h: *mut c_void) -> i32;
        #[link_name = "DOSCALLS.311"]
        fn DosCreateThread(ptid: *mut u32, f: extern "C" fn(usize), param: usize, fl: u32, stack: u32) -> u32;
        #[link_name = "DOSCALLS.349"]
        fn DosWaitThread(ptid: *mut u32, option: u32) -> u32;
    }
    thread_local!(static HERE: std::cell::Cell<u32> = const { std::cell::Cell::new(5) });
    extern "C" fn back(i: u32) -> u32 {
        // In a thread the DLL made: the program's thread-locals work.
        HERE.set(HERE.get() + i);
        HERE.get()
    }
    /// Uses std and the DLL in a thread std knows nothing of.
    extern "C" fn foreign(p: usize) {
        let (count, out) = unsafe { &*(p as *const (extern "C" fn() -> u32, AtomicUsize)) };
        HERE.set(HERE.get() * 2);
        let first = count();
        let s = format!("{} {}", HERE.get(), first);
        out.store((s == "10 101") as usize + 1, Ordering::SeqCst);
    }
    for round in 1..=2 {
        let h = unsafe { dlopen(c"STDTDLL".as_ptr(), 2) };
        t.check(&format!("load STDTDLL ({round})"), !h.is_null(), "dlopen failed");
        if h.is_null() {
            return;
        }
        let sym = |n: &CStr| unsafe { dlsym(h, n.as_ptr()) };
        macro_rules! f {
            ($n:literal, $t:ty) => {
                unsafe { std::mem::transmute::<*mut c_void, $t>(sym($n)) }
            };
        }
        let count = f!(c"dll_count", extern "C" fn() -> u32);
        let (a, b) = (count(), count());
        t.check("the DLL's thread-locals", (a, b) == (101, 102), format!("{a} {b}"));
        let c = std::thread::spawn(move || count()).join().unwrap();
        t.check("in another thread", c == 101 && count() == 103, c);
        let data = sym(c"STDTDLL_DATA") as *const [u32; 4];
        t.check("data by name", !data.is_null() && unsafe { *data } == [1, 2, 3, 0x64], format!("{data:p}"));
        let threads = f!(c"dll_threads", extern "C" fn(u32, extern "C" fn(u32) -> u32) -> u32);
        let n = threads(6, back);
        t.check("threads of the DLL's calling back", n == 6 * 5 + 15 && HERE.get() == 5, n);
        let dropped = f!(c"dll_dropped", extern "C" fn() -> u32)();
        t.check("their thread-locals dropped", dropped == 6, dropped);
        t.check("a panic caught in the DLL", f!(c"dll_panic", extern "C" fn() -> u32)() == 1, "");
        let r = std::panic::catch_unwind(|| panic!("ours"));
        t.check("a panic here", r.is_err(), "");
        t.check("arguments, environment, files in the DLL", f!(c"dll_env", extern "C" fn() -> u32)() == 1, "");
        let arg = (count, AtomicUsize::new(0));
        let mut tid = 0;
        let rc = unsafe { DosCreateThread(&mut tid, foreign, &raw const arg as usize, 0, 65536) };
        unsafe { DosWaitThread(&mut tid, 0) };
        t.check("a DosCreateThread thread", rc == 0 && arg.1.load(Ordering::SeqCst) == 2, arg.1.load(Ordering::SeqCst));
        let mut gone = 0;
        let n = f!(c"dll_cxx", extern "C" fn(*mut i32) -> i32)(&raw mut gone);
        t.check("a C++ exception in the DLL", n == 35, n);
        t.check("unload", unsafe { dlclose(h) } == 0, "");
        let gone = unsafe { (&raw const gone).read_volatile() };
        t.check("C++'s static destructor then", gone == 35, gone);
    }
    let out = std::process::Command::new("STDTRUST.EXE").arg("one two").output();
    let text = out.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    for l in text.lines() {
        println!("     STDTRUST: {l}");
    }
    t.check("STDTRUST: a Rust DLL shared", matches!(&out, Ok(o) if o.status.success()), format!("{out:?}"));
}

#[cfg(target_pointer_width = "64")]
const F_RDLCK: i16 = 0;
#[cfg(target_pointer_width = "64")]
const F_WRLCK: i16 = 1;
#[cfg(target_pointer_width = "64")]
const F_UNLCK: i16 = 2;
#[cfg(target_pointer_width = "64")]
const F_GETLK: i32 = 5;
#[cfg(target_pointer_width = "64")]
const F_SETLK: i32 = 6;

/// fcntl with a lock: the type it has afterwards, as a letter.
#[cfg(target_pointer_width = "64")]
fn record_lock(f: &std::fs::File, cmd: i32, kind: i16, start: i64, len: i64) -> std::io::Result<char> {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    struct Flock {
        kind: i16,
        whence: i16,
        start: i64,
        len: i64,
        pid: i32,
    }
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, arg: usize) -> i32;
    }
    let mut l = Flock { kind, whence: 0, start, len, pid: 0 };
    match unsafe { fcntl(f.as_raw_fd(), cmd, (&raw mut l) as usize) } {
        0 => Ok(match l.kind {
            F_RDLCK => 'r',
            F_WRLCK => 'w',
            _ => '-',
        }),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// More stacks than the memory below 512 MB holds.
#[cfg(target_pointer_width = "64")]
fn big_stacks() -> std::io::Result<bool> {
    let gate = std::sync::Arc::new(std::sync::Barrier::new(151));
    let mut all = Vec::new();
    for i in 0..150u32 {
        let gate = gate.clone();
        let t = std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
            let big = std::hint::black_box([i; 4096]);
            gate.wait();
            big[4095]
        });
        all.push(t?);
    }
    gate.wait();
    Ok(all.into_iter().enumerate().all(|(i, t)| t.join().is_ok_and(|r| r == i as u32)))
}

/// What another process sees of our record locks on a file's ten bytes.
#[cfg(target_pointer_width = "64")]
fn record_locks(path: &str) -> std::io::Result<bool> {
    let open = || std::fs::OpenOptions::new().read(true).write(true).open(path);
    let exe = std::env::current_exe()?;
    let seen = || std::process::Command::new(&exe).args(["child-records", path]).output().map(|o| {
        format!("{} {}", String::from_utf8_lossy(&o.stdout), if o.status.success() { "readable" } else { "refused" })
    });
    let (a, b) = (open()?, open()?);
    use std::os::unix::fs::MetadataExt;
    let id = |m: std::fs::Metadata| (m.dev(), m.ino());
    let mut ok = id(a.metadata()?) == id(b.metadata()?) && id(a.metadata()?) == id(std::fs::metadata(path)?);
    let mut want = |what: &str, s: &str| -> std::io::Result<()> {
        let got = seen()?;
        if got != s {
            println!("     {what}: {got}, expected {s}");
            ok = false;
        }
        Ok(())
    };
    record_lock(&a, F_SETLK, F_RDLCK, 1, 7)?;
    want("a shared lock", "-rrrrrrr-- readable")?;
    record_lock(&a, F_SETLK, F_WRLCK, 3, 2)?;
    want("an exclusive one in it", "-rrwwrrr-- refused")?;
    record_lock(&b, F_SETLK, F_WRLCK, 4, 3)?;
    want("one by another handle", "-rrwwwwr-- refused")?;
    record_lock(&b, F_SETLK, F_UNLCK, 2, 4)?;
    want("a hole", "-r----wr-- refused")?;
    record_lock(&a, F_SETLK, F_RDLCK, 0, 0)?;
    want("all shared", "rrrrrrrrrr readable")?;
    let own = record_lock(&a, F_GETLK, F_WRLCK, 0, 0)? == '-';
    drop(b);
    want("after a close", "---------- readable")?;
    // SQLite's, beyond the file's end.
    record_lock(&a, F_SETLK, F_WRLCK, 0x4000_0000, 512)?;
    want("beyond the end", "---------- readable")?;
    Ok(ok && own)
}

/// socketpair: how event loops are woken.
fn socket_pair(t: &mut T) {
    use std::os::unix::net::UnixStream;
    let p = UnixStream::pair();
    t.check("UnixStream::pair", p.is_ok(), format!("{p:?}"));
    let Ok((mut a, mut b)) = p else { return };
    let mut buf = [0; 8];
    let there = a.write_all(b"there").is_ok() && b.read(&mut buf).is_ok_and(|n| &buf[..n] == b"there");
    let back = b.write_all(b"back").is_ok() && a.read(&mut buf).is_ok_and(|n| &buf[..n] == b"back");
    t.check("socket pair, both ways", there && back, format!("{there} {back}"));
    let r = a.set_nonblocking(true).and_then(|()| a.read(&mut buf));
    t.check("socket pair, non-blocking", matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), format!("{r:?}"));
    drop(a);
    let r = b.read(&mut buf);
    t.check("socket pair, closed", matches!(r, Ok(0)), format!("{r:?}"));
}

fn net(t: &mut T) {
    socket_pair(t);
    use std::net::{TcpListener, TcpStream, UdpSocket};
    let l = TcpListener::bind("127.0.0.1:0");
    t.check("TcpListener::bind", l.is_ok(), format!("{l:?}"));
    let Ok(l) = l else { return };
    let addr = l.local_addr().unwrap();
    t.check("local_addr port", addr.port() != 0, addr);
    let server = std::thread::spawn(move || -> std::io::Result<usize> {
        let (mut s, _) = l.accept()?;
        let mut buf = vec![0; 65536];
        let mut total = 0;
        loop {
            let n = s.read(&mut buf)?;
            if n == 0 {
                break;
            }
            s.write_all(&buf[..n])?;
            total += n;
        }
        Ok(total)
    });
    let r = (|| -> std::io::Result<bool> {
        let mut c = TcpStream::connect(addr)?;
        c.set_nodelay(true)?;
        let data: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 251) as u8).collect();
        let reader = {
            let mut r = c.try_clone()?;
            std::thread::spawn(move || {
                let mut got = Vec::new();
                r.read_to_end(&mut got).map(|_| got)
            })
        };
        c.write_all(&data)?;
        c.shutdown(std::net::Shutdown::Write)?;
        let got = reader.join().unwrap()?;
        Ok(got == data)
    })();
    t.ok("TCP loopback 1 MB echo", r);
    let s = server.join().unwrap();
    t.check("server saw 1 MB", matches!(s, Ok(n) if n >= 1 << 20), format!("{s:?}"));

    let e = TcpStream::connect("127.0.0.1:1");
    t.check("connection refused", matches!(&e, Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused), format!("{e:?}"));

    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    let c = TcpStream::connect_timeout(&a, Duration::from_secs(2));
    t.check("connect_timeout", c.is_ok(), format!("{c:?}"));
    let (s, _) = l.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let start = Instant::now();
    let r = (&s).read(&mut [0; 4]);
    let el = start.elapsed();
    t.check(
        "read timeout",
        matches!(&r, Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)) && el >= Duration::from_millis(150),
        format!("{r:?} after {el:?}"),
    );
    s.set_nonblocking(true).unwrap();
    let r = (&s).read(&mut [0; 4]);
    t.check("nonblocking read", matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), format!("{r:?}"));
    l.set_nonblocking(true).unwrap();
    let r = l.accept();
    t.check("nonblocking accept", matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), format!("{r:?}"));

    let r = (|| -> std::io::Result<bool> {
        let a = UdpSocket::bind("127.0.0.1:0")?;
        let b = UdpSocket::bind("127.0.0.1:0")?;
        a.send_to(b"datagram", b.local_addr()?)?;
        let mut buf = [0; 64];
        let (n, from) = b.recv_from(&mut buf)?;
        Ok(&buf[..n] == b"datagram" && from == a.local_addr()?)
    })();
    t.ok("UDP loopback", r);
    use std::net::ToSocketAddrs;
    let r = "localhost:80".to_socket_addrs().map(|a| a.collect::<Vec<_>>());
    t.check("resolve localhost", matches!(&r, Ok(v) if v.iter().any(|a| a.ip().is_loopback())), format!("{r:?}"));
}

fn host(t: &mut T, target: &str) {
    use std::net::TcpStream;
    let r = (|| -> std::io::Result<String> {
        // The network may still be coming up (DHCP): retry for a while.
        let start = Instant::now();
        let mut s = loop {
            match TcpStream::connect(target) {
                Ok(s) => break s,
                Err(e) if start.elapsed() > Duration::from_secs(60) => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_secs(1)),
            }
        };
        write!(s, "GET / HTTP/1.0\r\nHost: {target}\r\n\r\n")?;
        let mut body = String::new();
        s.read_to_string(&mut body)?;
        Ok(body)
    })();
    t.check("HTTP GET from the host", matches!(&r, Ok(b) if b.starts_with("HTTP/1.")), format!("{:?}", r.map(|b| b.chars().take(80).collect::<String>())));
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, n: usize, ms: i32) -> i32;
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, arg: usize) -> i32;
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 16;
const POLLNVAL: i16 = 32;
const O_NONBLOCK: i32 = 0o4000;

/// poll(): (the result, what each descriptor has, how long it took).
fn polled(fds: &[(i32, i16)], ms: i32) -> (i32, Vec<i16>, std::time::Duration) {
    let mut p: Vec<PollFd> = fds.iter().map(|&(fd, events)| PollFd { fd, events, revents: -1 }).collect();
    let t0 = std::time::Instant::now();
    let r = unsafe { poll(p.as_mut_ptr(), p.len(), ms) };
    (r, p.iter().map(|p| p.revents).collect(), t0.elapsed())
}

/// Pipes: poll and O_NONBLOCK.
fn pipes(t: &mut T) {
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::time::Duration;
    let pipe = |flags: i32| {
        let mut p = [0; 2];
        assert_eq!(unsafe { pipe2(p.as_mut_ptr(), flags) }, 0);
        unsafe { (File::from_raw_fd(p[0]), File::from_raw_fd(p[1])) }
    };
    let (mut r, mut w) = pipe(0);
    let (rf, wf) = (r.as_raw_fd(), w.as_raw_fd());
    let v = polled(&[(rf, POLLIN)], 200);
    t.check("poll an empty pipe: times out", v.0 == 0 && v.1 == [0] && v.2 >= Duration::from_millis(190), format!("{v:?}"));
    let v = polled(&[(wf, POLLOUT), (rf, POLLIN)], -1);
    t.check("poll: an empty pipe can be written", v.0 == 1 && v.1 == [POLLOUT, 0], format!("{v:?}"));
    let (v, w2) = std::thread::scope(|s| {
        let h = s.spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            w.write_all(b"abc").unwrap();
            w
        });
        (polled(&[(rf, POLLIN)], 5000), h.join().unwrap())
    });
    w = w2;
    t.check("poll: woken by a write", v.0 == 1 && v.1 == [POLLIN] && v.2 < Duration::from_millis(700), format!("{v:?}"));
    let mut b = [0; 16];
    let n = r.read(&mut b);
    t.check("read what woke it", matches!(n, Ok(3)) && &b[..3] == b"abc", format!("{n:?}"));
    let (v, ()) = std::thread::scope(|s| {
        let h = s.spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(w);
        });
        (polled(&[(rf, POLLIN)], 5000), h.join().unwrap())
    });
    t.check("poll: woken by the writer's close", v.0 == 1 && v.1[0] & POLLHUP != 0 && v.2 < Duration::from_millis(700), format!("{v:?}"));
    t.ok("then end of file", r.read(&mut b).map(|n| n == 0));
    drop(r);
    let v = polled(&[(rf, POLLIN), (-1, POLLIN)], 1000);
    t.check("poll a closed descriptor", v.0 == 1 && v.1 == [POLLNVAL, 0], format!("{v:?}"));

    let (mut r, mut w) = pipe(O_NONBLOCK);
    let (rf, wf) = (r.as_raw_fd(), w.as_raw_fd());
    let would = |r: &std::io::Result<usize>| matches!(r, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    let n = r.read(&mut b);
    t.check("non-blocking read of an empty pipe", would(&n), format!("{n:?}"));
    let mut full = 0;
    let end = loop {
        match w.write(&[7; 10_000]) {
            Ok(n) if n > 0 && full < 10 << 20 => full += n,
            e => break e,
        }
    };
    t.check("non-blocking writes until it is full", would(&end) && full >= 32768, format!("{full} {end:?}"));
    let v = polled(&[(wf, POLLOUT)], 100);
    t.check("poll a full pipe: times out", v.0 == 0 && v.2 >= Duration::from_millis(90), format!("{v:?}"));
    let (v, got) = std::thread::scope(|s| {
        let h = s.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            let (mut n, mut b) = (0, [0; 8192]);
            while let Ok(k) = r.read(&mut b) {
                n += k;
            }
            n
        });
        (polled(&[(wf, POLLOUT)], 5000), h.join().unwrap())
    });
    t.check("poll: woken by a read", v.0 == 1 && v.1 == [POLLOUT] && v.2 < Duration::from_millis(700) && got == full, format!("{v:?} {got}"));
    let fl = unsafe { fcntl(rf, 3, 0) };
    let off = unsafe { fcntl(rf, 4, (fl & !O_NONBLOCK) as usize) };
    let after = unsafe { fcntl(rf, 3, 0) };
    t.check("fcntl: O_NONBLOCK", fl & O_NONBLOCK != 0 && off == 0 && after & O_NONBLOCK == 0, format!("{fl:o} {after:o}"));
    drop(r);
    let v = polled(&[(wf, POLLOUT)], 1000);
    let e = w.write(b"x");
    t.check("no reader", v.1[0] & POLLERR != 0 && matches!(&e, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe), format!("{v:?} {e:?}"));

    // A pipe and sockets in one poll, woken by either.
    let (mut r, mut w) = pipe(0);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut a = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let mut s = l.accept().unwrap().0;
    let set = [(r.as_raw_fd(), POLLIN), (s.as_raw_fd(), POLLIN)];
    let v = polled(&set, 100);
    t.check("pipe and socket: times out", v.0 == 0 && v.2 >= Duration::from_millis(90), format!("{v:?}"));
    let (v, v2) = std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            a.write_all(b"s").unwrap();
        });
        let v = polled(&set, 5000);
        s.read_exact(&mut b[..1]).unwrap();
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            w.write_all(b"p").unwrap();
        });
        (v, polled(&set, 5000))
    });
    t.check("woken by the socket", v.0 == 1 && v.1 == [0, POLLIN] && v.2 < Duration::from_millis(700), format!("{v:?}"));
    t.check("woken by the pipe", v2.0 == 1 && v2.1 == [POLLIN, 0] && v2.2 < Duration::from_millis(700), format!("{v2:?}"));
    let _ = r.read(&mut b);

    // std reads both pipes of a child at once; one after the other this
    // would never end.
    let out = std::process::Command::new(std::env::current_exe().unwrap()).arg("child-noisy").output();
    t.check(
        "Command::output with much on both",
        matches!(&out, Ok(o) if o.status.success() && o.stderr.len() == 300_000 && o.stdout.len() == 200_000),
        format!("{:?}", out.as_ref().map(|o| (o.status, o.stdout.len(), o.stderr.len()))),
    );
}

#[cfg(target_pointer_width = "64")]
unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
    fn madvise(addr: *mut u8, len: usize, advice: i32) -> i32;
}
#[cfg(target_pointer_width = "64")]
mod map {
    pub const NONE: i32 = 0;
    pub const R: i32 = 1;
    pub const RW: i32 = 3;
    pub const RX: i32 = 5;
    /// MAP_PRIVATE | MAP_ANONYMOUS, and with MAP_NORESERVE, MAP_FIXED.
    pub const ANON: i32 = 0x22;
    pub const RESERVE: i32 = 0x4022;
    pub const FIXED: i32 = 0x32;
    pub const PRIVATE: i32 = 2;
    pub const FAILED: *mut u8 = !0usize as *mut u8;
}

/// Memory that has to go to the swap file and come back: each thread has
/// its share, in which every page says who wrote it and how often, and
/// picks pages at random. Now and then the kernel reads and writes them
/// (a file), and some become zero again.
fn swap(t: &mut T, mb: usize, seconds: usize, threads: usize) {
    const WORDS: usize = 1024;
    // The contents of page `p` written for the `n`th time (0: never).
    let word = |p: usize, n: u32, w: usize| (n as u64 * 0x9e37_79b9 + p as u64 * 0x85eb_ca6b + w as u64).wrapping_mul(0xc2b2_ae3d) as u32;
    let start = Instant::now();
    let (ops, bad, files) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|sc| {
        for k in 0..threads {
            let (ops, bad, files) = (&ops, &bad, &files);
            sc.spawn(move || {
                let each = mb * 256 / threads / 1024;
                // In pieces of 4 MB, and not all of the address space.
                let mut mem: Vec<Vec<u32>> = Vec::new();
                for _ in 0..each {
                    let mut v: Vec<u32> = Vec::new();
                    if v.try_reserve_exact(1024 * WORDS).is_err() {
                        println!("thread {k}: no more than {} MB", mem.len() * 4);
                        break;
                    }
                    v.resize(1024 * WORDS, 0);
                    mem.push(v);
                }
                let pages = mem.len() * 1024;
                let mut times = vec![0u32; pages];
                let path = format!("C:\\SWAPTST{k}.TMP");
                let (mut x, mut n) = (k as u32 + 1, 0usize);
                while pages != 0 && (n < 2 * pages || start.elapsed().as_secs() < seconds as u64) {
                    // All of them once in a row, then at random.
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    let p = if n < pages { n } else { x as usize % pages };
                    n += 1;
                    let page = &mut mem[p / 1024][p % 1024 * WORDS..][..WORDS];
                    let is = times[p];
                    if let Some(w) = (0..WORDS).find(|&w| page[w] != if is == 0 { 0 } else { word(p + (k << 24), is, w) }) {
                        if bad.fetch_add(1, Ordering::Relaxed) < 5 {
                            println!("thread {k} page {p} word {w}: {:#x} at {:p}, written {is} times", page[w], &page[w]);
                        }
                    }
                    if x >> 24 < 8 {
                        page.fill(0);
                        times[p] = 0;
                        continue;
                    }
                    if x >> 24 < 160 {
                        times[p] += 1;
                        for (w, v) in page.iter_mut().enumerate() {
                            *v = word(p + (k << 24), is + 1, w);
                        }
                    }
                    if x >> 12 & 0xfff == 0 {
                        // 64 pages out to a file and in again over zeros.
                        let first = p % 1024 / 64 * 64;
                        let part = &mut mem[p / 1024][first * WORDS..][..64 * WORDS];
                        let b = unsafe { std::slice::from_raw_parts_mut(part.as_mut_ptr() as *mut u8, 64 * 4096) };
                        let r = std::fs::write(&path, &*b).and_then(|_| {
                            b.fill(0);
                            std::fs::File::open(&path)?.read_exact(b)
                        });
                        if let Err(e) = r {
                            bad.fetch_add(1, Ordering::Relaxed);
                            println!("thread {k}: file: {e}");
                        }
                        files.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let _ = std::fs::remove_file(&path);
                ops.fetch_add(n, Ordering::Relaxed);
            });
        }
    });
    let (ops, bad, files) = (ops.into_inner(), bad.into_inner(), files.into_inner());
    t.check(&format!("{mb} MB: {ops} pages checked, {files} files"), bad == 0, format!("{bad} wrong"));
}

/// A child process that touches memory it may not.
#[cfg(target_pointer_width = "64")]
fn child_fault(how: &str) -> ! {
    unsafe {
        let p = mmap(std::ptr::null_mut(), 8192, map::RW, map::ANON, -1, 0);
        p.write_volatile(1);
        match how {
            "read" => {
                mprotect(p, 4096, map::NONE);
                p.read_volatile();
            }
            "write" => {
                mprotect(p, 4096, map::R);
                p.read_volatile();
                p.write_volatile(2);
            }
            "unmapped" => {
                munmap(p, 4096);
                p.read_volatile();
            }
            // Allowed: the neighbour of a protected page.
            _ => {
                mprotect(p, 4096, map::NONE);
                p.add(4096).write_volatile(2);
            }
        }
    }
    std::process::exit(77)
}

/// mmap and its family on ranges of pages.
#[cfg(target_pointer_width = "64")]
fn mapping(t: &mut T) {
    use map::*;
    use std::ptr::null_mut;
    const K: usize = 1024;
    const M: usize = K * K;
    // Whether the kernel may read / write a byte there: the access a
    // program has, without the fault.
    let path = "C:/STDMAP.TMP";
    std::fs::write(path, b"0123456789").unwrap();
    let f = std::fs::File::options().read(true).write(true).open(path).unwrap();
    let access = |p: *mut u8| unsafe {
        use std::os::unix::fs::FileExt;
        let can_read = f.write_at(std::slice::from_raw_parts(p, 1), 9).is_ok();
        let old = if can_read { *p } else { 0 };
        let can_write = f.read_at(std::slice::from_raw_parts_mut(p, 1), 0).is_ok();
        if can_write {
            *p = old;
        }
        (can_read, can_write)
    };
    unsafe {
        // A JIT's address space: reserve, commit parts, give them back.
        let len = 2044 * M;
        let p = mmap(null_mut(), len, NONE, RESERVE, -1, 0);
        t.check("reserve 2044 MB", p != FAILED && p as usize >= 1 << 32, format!("{p:p}"));
        if p == FAILED {
            return;
        }
        t.check("no access there", access(p.add(M)) == (false, false), String::new());
        let c = mmap(p.add(M), 64 * K, RW, FIXED, -1, 0);
        t.check("commit 64 KB of it", c == p.add(M) && access(c) == (true, true), format!("{c:p}"));
        let s = std::slice::from_raw_parts_mut(c, 64 * K);
        let zero = s.iter().all(|&b| b == 0);
        s.fill(0xc3); // ret
        t.check("zeroed", zero, String::new());
        t.check("the pages around it stay closed", access(c.sub(1)) == (false, false) && access(c.add(64 * K)) == (false, false), String::new());
        let r = mprotect(c, 4 * K, RX);
        std::mem::transmute::<*mut u8, extern "C" fn()>(c)();
        t.check("code there, read and execute only", r == 0 && access(c) == (true, false) && access(c.add(4 * K)) == (true, true), format!("{r}"));
        let d = mmap(c, 64 * K, NONE, FIXED | 0x4000, -1, 0);
        t.check("decommit", d == c && access(c) == (false, false), format!("{d:p}"));
        let d = mmap(c, 8 * K, RW, FIXED, -1, 0);
        t.check("committed again: zero", d == c && *c == 0, String::new());
        let r = munmap(p, len);
        t.check("release it all", r == 0 && access(c) == (false, false), format!("{r}"));

        // A collector's aligned chunk: map more, cut off both ends.
        let p = mmap(null_mut(), 2 * M, RW, ANON, -1, 0);
        let a = p.add(p.align_offset(M));
        let a = if a == p { p.add(64 * K) } else { a };
        a.write(5);
        a.add(M - 1).write(6);
        let (before, after) = (a.offset_from(p) as usize, p.add(2 * M).offset_from(a.add(M)) as usize);
        let r = (munmap(p, before), munmap(a.add(M), after));
        t.check(
            "unmap the ends",
            r == (0, 0) && *a == 5 && a.add(M - 1).read() == 6 && access(p) == (false, false) && access(a.add(M)) == (false, false),
            format!("{r:?} {p:p} {a:p}"),
        );
        let r = munmap(a.add(256 * K), 256 * K);
        t.check("unmap the middle", r == 0 && *a == 5 && a.add(M - 1).read() == 6 && access(a.add(256 * K)) == (false, false), format!("{r}"));
        let r = mprotect(a, M, R);
        t.check("mprotect across the hole fails", r == -1, format!("{r}"));
        let q = mmap(a.add(256 * K), 4 * K, RW, ANON, -1, 0);
        t.check("a free address hint is taken", q == a.add(256 * K), format!("{q:p}"));
        let q2 = mmap(a, 4 * K, RW, ANON, -1, 0);
        t.check("a taken one is not", q2 != FAILED && q2 != a && *a == 5, format!("{q2:p}"));
        munmap(q2, 4 * K);
        // Over two pieces and the hole between them.
        let r = mmap(a, M, RW, FIXED, -1, 0);
        t.check("MAP_FIXED over pieces", r == a && std::slice::from_raw_parts(a, M).iter().all(|&b| b == 0), format!("{r:p}"));

        a.write(1);
        a.add(4 * K).write(2);
        a.add(8 * K).write(3);
        let r = (mprotect(a.add(4 * K), 4 * K, NONE), access(a.add(4 * K)));
        let n = (access(a), access(a.add(8 * K)));
        let b = (mprotect(a.add(4 * K), 4 * K, R), access(a.add(4 * K)));
        t.check(
            "mprotect one page, what is in it stays",
            r == (0, (false, false)) && n == ((true, true), (true, true)) && b == (0, (true, false)) && a.add(4 * K).read() == 2,
            format!("{r:?} {n:?} {b:?}"),
        );
        mprotect(a, M, RW);
        a.write(1);
        let r = madvise(a, 8 * K, 4);
        t.check("MADV_DONTNEED", r == 0 && *a == 0 && a.add(4 * K).read() == 0 && a.add(8 * K).read() == 3, format!("{r}"));
        munmap(a, M);

        // Many times over: nothing may be lost.
        let mut ok = true;
        for i in 0..2000 {
            let p = mmap(null_mut(), 8 * M, RW, ANON, -1, 0);
            ok &= p != FAILED;
            if !ok {
                break;
            }
            for o in (0..8 * M).step_by(M / 2) {
                ok &= *p.add(o) == 0;
                p.add(o).write(i as u8 | 1);
            }
            ok &= munmap(p, 4 * M) == 0 && munmap(p.add(4 * M), 4 * M) == 0;
        }
        t.check("2000 times 8 MB", ok, String::new());

        // Threads mapping, protecting and unmapping at once.
        let ok = std::thread::scope(|s| {
            let h: Vec<_> = (0..4u8)
                .map(|k| {
                    s.spawn(move || {
                        (0..500).all(|_| {
                            let p = mmap(null_mut(), 256 * K, RW, ANON, -1, 0);
                            p.write(k);
                            p.add(128 * K).write(k + 1);
                            let r = mprotect(p, 4 * K, R) == 0 && *p == k && mprotect(p, 4 * K, RW) == 0;
                            p.write(k);
                            r && p.add(128 * K).read() == k + 1 && munmap(p, 256 * K) == 0
                        })
                    })
                })
                .collect();
            h.into_iter().all(|h| h.join().unwrap())
        });
        t.check("four threads", ok, String::new());

        // A stack (the stacker crate): below 4 GB, with a guard page.
        let p = mmap(null_mut(), M, NONE, ANON, -1, 0);
        let r = mprotect(p.add(4 * K), M - 4 * K, RW);
        p.add(M - 1).write(9);
        t.check("a stack below 4 GB", (p as usize) < (1 << 32) - M && r == 0 && p.add(M - 1).read() == 9 && access(p) == (false, false), format!("{p:p} {r}"));
        let r = (mprotect(p, 4 * K, NONE), mprotect(p.add(4 * K), 4 * K, NONE), access(p), access(p.add(4 * K)).1);
        t.check("closing pages of it", r == (0, 0, (false, false), false), format!("{r:?}"));
        let r = (munmap(p, 64 * K), p.add(M - 1).read(), munmap(p.add(64 * K), M - 64 * K));
        t.check("unmapped in two parts", r == (0, 9, 0), format!("{r:?}"));

        // A file.
        std::fs::write(path, b"0123456789").unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
        let p = mmap(null_mut(), 10, R, PRIVATE, fd, 0);
        t.check("map a file", p != FAILED && std::slice::from_raw_parts(p, 12) == b"0123456789\0\0", format!("{p:p}"));
        t.check("read-only", access(p) == (true, false), String::new());
        let r = madvise(p, 10, 4);
        t.check("MADV_DONTNEED leaves a file", r == 0 && *p == b'0', format!("{r}"));
        munmap(p, 10);
        let e = (mmap(null_mut(), 0, RW, ANON, -1, 0), mmap(8 as *mut u8, 4096, RW, FIXED, -1, 0), munmap(null_mut(), 0));
        t.check("what is refused", e.0 == FAILED && e.1 == FAILED && e.2 == -1, format!("{e:?}"));
    }
    drop(f);
    let _ = std::fs::remove_file(path);
    for (how, want) in [("neighbour", true), ("read", false), ("write", false), ("unmapped", false)] {
        let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["child-fault", how]).output();
        let code = out.as_ref().ok().and_then(|o| o.status.code());
        t.check(&format!("access fault: {how}"), out.is_ok() && (code == Some(77)) == want, format!("{out:?}"));
    }
}

/// What `free` takes must get back to the system, small blocks in between
/// or not (the browser kept all of its memory after its pages were closed).
#[cfg(target_pointer_width = "64")]
fn heap_returns(t: &mut T) {
    let available = || {
        let mut v = 0u32;
        unsafe { DosQuerySysInfo(19, 19, &mut v, 4) };
        (v >> 20) as i64
    };
    let before = available();
    let (mut small, mut large) = (Vec::new(), Vec::new());
    for i in 0..300usize {
        large.push(vec![i as u8 | 1; 1 << 20]);
        small.push(Box::new([i; 16]));
    }
    let full = available();
    let sound = large.iter().enumerate().all(|(i, b)| b.iter().all(|&x| x == i as u8 | 1));
    drop(large);
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    // By itself once 64 MB have been freed; the rest now. (Up to 96 MB, the
    // heap's part below 4 GB, stay.)
    let by_itself = available();
    unsafe { malloc_trim(0) };
    let after = available();
    // (A swap file that grows meanwhile, by up to 128 MB, counts as available.)
    t.check("freed memory goes back", before - full > 120 && by_itself - full > 40 && after - full > 180, format!("{before} {full} {by_itself} {after} MB"));
    // What is left is whole, and what was given back can be used again.
    let again: Vec<Vec<u8>> = (0..100usize).map(|i| vec![i as u8; 700_000]).collect();
    let zero = std::hint::black_box(vec![0u8; 50 << 20]);
    let sound = sound
        && small.iter().enumerate().all(|(i, b)| b.iter().all(|&x| x == i))
        && again.iter().enumerate().all(|(i, b)| b.iter().all(|&x| x == i as u8))
        && zero.iter().all(|&x| x == 0);
    t.check("the heap is whole after that", sound, String::new());
}

fn process(t: &mut T) {
    let out = std::process::Command::new("CMD.EXE").args(["/C", "ECHO", "hello"]).output();
    t.check(
        "Command output",
        matches!(&out, Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "hello"),
        format!("{out:?}"),
    );
    let exe = std::env::current_exe().unwrap();
    let st = std::process::Command::new(&exe).args(["child-exit", "3"]).status();
    t.check("exit status", matches!(&st, Ok(s) if s.code() == Some(3)), format!("{st:?}"));
    let out = std::process::Command::new(&exe)
        .args(["child-echo"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(b"through a pipe\n")?;
            c.wait_with_output()
        });
    t.check(
        "stdin and stdout piped",
        matches!(&out, Ok(o) if String::from_utf8_lossy(&o.stdout) == "got: through a pipe\n"),
        format!("{out:?}"),
    );
    let e = std::process::Command::new("NOSUCHPROGRAM").status();
    t.check("missing program", matches!(&e, Err(e) if e.kind() == std::io::ErrorKind::NotFound), format!("{e:?}"));
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("echo-len") {
        println!("{}", std::env::args().nth(2).unwrap_or_default().len());
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    let mut t = T { pass: 0, fail: 0 };
    let want: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    // Child processes of the process section.
    match want.first() {
        Some(&"child-exit") => std::process::exit(want.get(1).and_then(|c| c.parse().ok()).unwrap_or(1)),
        Some(&"child-lock") => {
            let f = std::fs::OpenOptions::new().read(true).write(true).open(want[1]).unwrap();
            std::process::exit(f.try_lock().is_err() as i32);
        }
        Some(&"child-noisy") => {
            // More standard error than a pipe holds, before any output.
            std::io::stderr().write_all(&vec![b'e'; 300_000]).unwrap();
            print!("{}", "o".repeat(200_000));
            return;
        }
        Some(&"swap") => {
            let n = |i: usize, d: usize| want.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            swap(&mut t, n(1, 256), n(2, 30), n(3, 4));
            println!("stdtest: {} passed, {} failed", t.pass, t.fail);
            std::process::exit((t.fail != 0) as i32);
        }
        #[cfg(target_pointer_width = "64")]
        Some(&"child-records") => {
            let f = std::fs::OpenOptions::new().read(true).write(true).open(want[1]).unwrap();
            print!("{}", (0..10).map(|i| record_lock(&f, F_GETLK, F_WRLCK, i, 1).unwrap()).collect::<String>());
            std::process::exit(record_lock(&f, F_SETLK, F_RDLCK, 0, 10).is_err() as i32);
        }
        #[cfg(target_pointer_width = "64")]
        Some(&"child-fault") => child_fault(want.get(1).copied().unwrap_or("")),
        Some(&"child-echo") => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            print!("got: {line}");
            return;
        }
        _ => {}
    }
    let all = want.is_empty();
    let on = |s: &str| all || want.contains(&s);
    println!("STDTEST: Rust std on rs2");
    if on("env") {
        env(&mut t, &args);
    }
    if on("time") {
        time(&mut t);
    }
    if on("threads") {
        threads(&mut t);
    }
    if on("fs") {
        fs(&mut t, "C:");
    }
    if on("panic") {
        panics(&mut t);
    }
    if on("net") {
        net(&mut t);
    }
    if on("process") {
        process(&mut t);
    }
    if on("pipes") {
        pipes(&mut t);
    }
    if on("mem") {
        mem(&mut t);
    }
    #[cfg(target_pointer_width = "64")]
    if on("dll") {
        dlls(&mut t);
    }
    #[cfg(target_pointer_width = "64")]
    if on("mapping") {
        mapping(&mut t);
    }
    #[cfg(target_pointer_width = "64")]
    if on("heap") {
        heap_returns(&mut t);
    }
    #[cfg(target_pointer_width = "64")]
    if on("mem64") {
        mem64(&mut t);
    }
    if let Some(i) = want.iter().position(|&w| w == "host") {
        host(&mut t, want.get(i + 1).copied().unwrap_or("10.0.2.2:8000"));
    }
    println!("stdtest: {} passed, {} failed", t.pass, t.fail);
    std::process::exit(if t.fail == 0 { 0 } else { 1 });
}
