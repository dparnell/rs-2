//! Damaged disks and hostile packets against the crates the kernel is built
//! from, on the host, where thousands of cases a second are possible.
//!
//!     cargo run --profile fuzz -p hostfuzz -- fs [SECONDS [SEED [FILTER]]]
//!     cargo run --profile fuzz -p hostfuzz -- net [SECONDS [SEED]]
//!     cargo run --profile fuzz -p hostfuzz -- peer [SECONDS [SEED [FILTER]]]
//!     cargo run --profile fuzz -p hostfuzz -- fs|net|peer one SEED [FILTER]
//!     cargo run --release -p hostfuzz -- time
//!
//! What a call returns does not matter. It must not panic (in the kernel
//! that is a crash), read for ever, or ask for memory out of proportion
//! to the disk. Every fault is printed once, with the first seed that
//! showed it; the exit code is the number of different faults.

mod disk;
mod fs;
mod net;
mod peer;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// More than this in one piece is a size taken from the disk or the wire
/// unchecked: no volume here is larger than 64 MB.
const TOO_BIG: usize = 96 << 20;
/// More than this is not even tried.
const HOPELESS: usize = 1 << 30;
/// Threads that asked for it and stand still since.
static STUCK: AtomicUsize = AtomicUsize::new(0);
/// A case still running after this long is in a loop.
const TOO_LONG: Duration = Duration::from_secs(8);

struct Watched;

thread_local! {
    static HERE: Cell<bool> = const { Cell::new(false) };
    static BIG: Cell<usize> = const { Cell::new(0) };
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note(n);
        let _ = LIVE.try_with(|c| c.set(c.get() - l.size() as isize));
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let _ = LIVE.try_with(|c| c.set(c.get() - l.size() as isize));
        unsafe { System.dealloc(p, l) }
    }
}

fn note(n: usize) {
    let _ = LIVE.try_with(|c| {
        c.set(c.get() + n as isize);
        if CASE.try_with(|k| k.get().0).unwrap_or(0) != 0 && c.get() > TOO_BIG as isize && n > 4096 && !HERE.replace(true) {
            fault(format!("holds more than 96 MB [{}]", place()));
            HERE.set(false);
            c.set(isize::MIN / 2);
        }
        let _ = PEAK.try_with(|p| p.set(p.get().max(c.get())));
    });
    if n > HOPELESS && !HERE.replace(true) {
        // It cannot be given and a failed allocation ends the program:
        // report it here and leave this thread standing.
        fault(format!("asked for more than 1 GB at once [{}]", place()));
        STUCK.fetch_add(1, Ordering::Relaxed);
        loop {
            std::thread::park();
        }
    }
    if n > TOO_BIG {
        let _ = BIG.try_with(|b| b.set(b.get().max(n)));
    }
}

#[global_allocator]
static ALLOC: Watched = Watched;

/// A small deterministic random number generator.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5bd1_e995_1234_5678)
    }
    pub fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { self.next() as usize % n }
    }
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    /// A number that tends to break things.
    pub fn odd(&mut self) -> u64 {
        match self.below(9) {
            0 => 0,
            1 => 1,
            2 => u64::MAX,
            3 => 0x7fff_ffff_7fff_ffff,
            4 => 0x8000_0000_8000_0000,
            5 => 1 << self.below(64),
            6 => (1u64 << self.below(64)).wrapping_sub(1),
            7 => self.below(256) as u64,
            _ => (self.next() as u64) << 32 | self.next() as u64,
        }
    }
}

thread_local! {
    static CASE: Cell<(u64, &'static str)> = const { Cell::new((0, "")) };
}

/// Faults by place: how often, the first seed, what it says.
static FAULTS: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());

fn fault(what: String) {
    let (seed, name) = CASE.get();
    let mut f = FAULTS.lock().unwrap();
    let e = f.entry(format!("{name}: {what}")).or_insert_with(|| {
        println!("FAULT seed {seed} {name}: {what}");
        (0, seed)
    });
    e.0 += 1;
}

/// The innermost place in our own crates on the stack.
fn place() -> String {
    let b = std::backtrace::Backtrace::force_capture().to_string();
    let v: Vec<&str> = b.lines().map(str::trim).filter(|l| l.starts_with("at ") && l.contains("/crates/")).collect();
    v.iter().take(3).map(|l| l.rsplit("/crates/").next().unwrap_or(l)).collect::<Vec<_>>().join(" < ")
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let kind = a.first().map_or("", String::as_str);
    if kind == "time" {
        return fs::time();
    }
    let case: fn(u64, &str) = match kind {
        "fs" => fs::case,
        "net" => net::case,
        "peer" => peer::case,
        _ => {
            eprintln!("usage: hostfuzz fs|net|peer [SECONDS [SEED [FILTER]]] | fs|net|peer one SEED [FILTER] | time");
            std::process::exit(2);
        }
    };
    std::panic::set_hook(Box::new(|i| {
        let msg = i.payload().downcast_ref::<String>().cloned().or_else(|| i.payload().downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        // The numbers in a message differ from case to case.
        let msg: String = msg.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
        fault(format!("{} [{}]", msg.replace("##", "#").replace("##", "#").replace("##", "#"), place()));
    }));
    if kind == "fs" {
        fs::prepare();
    }
    let one = a.get(1).is_some_and(|s| s == "one");
    let num = |i: usize, d: u64| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let filter = a.get(3).cloned().unwrap_or_default();
    if one {
        run(num(2, 1), case, &filter);
        println!("seed {}: peak {} KB", num(2, 1), PEAK.get() / 1024);
        std::process::exit(FAULTS.lock().unwrap().len() as i32);
    }
    let end = Instant::now() + Duration::from_secs(num(1, 30));
    NEXT.store(num(2, 1), Ordering::Relaxed);
    let filter: &'static str = filter.leak();
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 3).max(2));
    let mut now: Vec<&'static Slot> = Vec::new();
    static WHO: Mutex<Vec<(u64, usize)>> = Mutex::new(Vec::new());
    unsafe { signal(SIGABRT, where_am_i) };
    // Until the time is up and every thread that can has finished.
    while Instant::now() < end || now.iter().filter(|t| t.lock().unwrap().0 != 0).count() > STUCK.load(Ordering::Relaxed) {
        while now.len() < threads + STUCK.load(Ordering::Relaxed) && Instant::now() < end {
            let t: &'static Slot = Box::leak(Box::new(Mutex::new((0, Instant::now()))));
            now.push(t);
            std::thread::Builder::new()
                .stack_size(16 << 20)
                .spawn(move || {
                    let me = unsafe { pthread_self() };
                    while Instant::now() < end {
                        let seed = NEXT.fetch_add(1, Ordering::Relaxed);
                        *t.lock().unwrap() = (seed, Instant::now());
                        WHO.lock().unwrap().push((seed, me));
                        run(seed, case, filter);
                        WHO.lock().unwrap().retain(|w| w.0 != seed);
                    }
                    t.lock().unwrap().0 = 0;
                })
                .unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
        // A loop cannot be left: say which seed it is and stop. (Threads
        // that wait after a hopeless allocation have reported it.)
        let late: Vec<u64> = now.iter().map(|t| *t.lock().unwrap()).filter(|t| t.0 != 0 && t.1.elapsed() > TOO_LONG).map(|t| t.0).collect();
        if late.len() > STUCK.load(Ordering::Relaxed) {
            let who = WHO.lock().unwrap().clone();
            for (_, t) in who.iter().filter(|w| late.contains(&w.0)) {
                unsafe { pthread_kill(*t, SIGABRT) };
            }
            std::thread::sleep(Duration::from_secs(1));
            summary(NEXT.load(Ordering::Relaxed));
            std::process::exit(99);
        }
    }
    std::process::exit(summary(NEXT.load(Ordering::Relaxed)) as i32);
}

static NEXT: AtomicU64 = AtomicU64::new(1);
/// What a thread is at: the seed (0: finished) and since when.
type Slot = Mutex<(u64, Instant)>;

unsafe extern "C" {
    fn signal(n: i32, f: extern "C" fn(i32)) -> usize;
    fn pthread_self() -> usize;
    fn pthread_kill(t: usize, n: i32) -> i32;
}
const SIGABRT: i32 = 6;

/// Asks a thread in a loop where it is. (Not what a signal handler may do,
/// but the program ends anyway.)
extern "C" fn where_am_i(_: i32) {
    fault(format!("in a loop [{}]", place()));
    loop {
        std::thread::park();
    }
}


fn summary(seed: u64) -> usize {
    let f = FAULTS.lock().unwrap();
    println!("--- up to seed {seed}: {} different faults", f.len());
    for (k, (n, seed)) in f.iter() {
        println!("{n:7} x (seed {seed}) {k}");
    }
    f.len()
}

fn run(seed: u64, case: fn(u64, &str), filter: &str) {
    CASE.set((seed, ""));
    BIG.set(0);
    LIVE.set(0);
    PEAK.set(0);
    let _ = std::panic::catch_unwind(|| case(seed, filter));
    if BIG.get() != 0 {
        fault(format!("asked for {} MB at once", if BIG.get() >> 30 == 0 { "hundreds of" } else { "thousands of" }));
    }
}

/// What this case is about, for the reports.
pub fn about(name: &'static str) {
    CASE.set((CASE.get().0, name));
}
