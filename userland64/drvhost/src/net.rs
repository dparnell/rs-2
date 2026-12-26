//! Network adapters of the module's: frames go through the two rings of
//! `rs2_ddk::process::ring` (docs/DRIVER-PROCESSES.md, "Network frames").
//!
//! Sending is a thread's work, one per adapter ([`sender`]). What arrived is
//! taken by the thread whose interrupt told of it, before it waits for the
//! next one, and with that wait it takes them into the kernel's network
//! stack and comes back to send the answers: so an interrupt costs one
//! wake-up, however many frames it brought and set off.

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, Ordering};

use os2::*;
use rs2_ddk::process::{self as proto, ring, NetInfo};
use rs2_ddk::NicOps;

use crate::{rt, sys};

const MAX: usize = 16;

/// The adapters. One that was removed goes from here ([`retire`]), but its
/// [`Nic`] stays: a thread may still have a look at it.
static NICS: [AtomicPtr<Nic>; MAX] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX];

struct Nic {
    ops: NicOps,
    ctx: usize,
    id: u32,
    rings: *mut u8,
    /// It interrupts; otherwise the sender looks at it often.
    driven: bool,
    /// Received frames put into the ring. Changed only while `busy`.
    head: AtomicU32,
    /// Frames are to be taken from it, and a thread is at it.
    want: AtomicBool,
    busy: AtomicBool,
    /// Frames sent. Changed only while `sending`.
    tail: AtomicU32,
    sending: AtomicBool,
    /// The adapter takes nothing: what is there to send is dropped, as it
    /// is in the kernel when an adapter's own ring is full.
    stuck: AtomicBool,
    /// Threads that use it, of those that go through [`all`]. None begins
    /// to once it is `retired`.
    users: AtomicU32,
    retired: AtomicBool,
}

unsafe impl Send for Nic {}
unsafe impl Sync for Nic {}

/// How often the sender looks at an adapter that does not interrupt, and at
/// the link of one that does, in ms. (Every tick, as the kernel does: at half
/// that a ping took twice as long, and VMware sent half as fast.)
const POLL_MS: u32 = 1;
const LOOK_MS: u32 = 500;
/// Room a driver's `receive` should find: it hands over all it has.
const ROOM: u32 = 128;

impl Nic {
    fn ctx(&self) -> *mut c_void {
        self.ctx as *mut c_void
    }

    fn word(&self, off: usize) -> &AtomicU32 {
        unsafe { &*(self.rings.add(off) as *const AtomicU32) }
    }

    fn room(&self) -> u32 {
        ring::SLOTS - self.head.load(Ordering::Relaxed).wrapping_sub(self.word(ring::RX_TAIL).load(Ordering::SeqCst)).min(ring::SLOTS)
    }

    /// Put a received frame into the ring.
    fn take(&self, frame: *const u8, len: usize) {
        let head = self.head.load(Ordering::Relaxed);
        if len == 0 || len > ring::FRAME_MAX || self.room() == 0 {
            return;
        }
        unsafe {
            let slot = self.rings.add(ring::rx(head));
            (slot as *mut u32).write(len as u32);
            core::ptr::copy_nonoverlapping(frame, slot.add(ring::DATA), len);
        }
        let head = head.wrapping_add(1);
        self.head.store(head, Ordering::Relaxed);
        self.word(ring::RX_HEAD).store(head, Ordering::Release);
    }

    /// Take what the adapter has. True: the kernel is still to be told.
    fn pump(&self) -> bool {
        self.want.store(true, Ordering::SeqCst);
        let mut owed = false;
        // One thread at a time; another's wish is this one's next turn.
        while self.want.load(Ordering::SeqCst) && !self.busy.swap(true, Ordering::SeqCst) {
            while self.want.swap(false, Ordering::SeqCst) {
                owed = self.drain(owed);
            }
            self.busy.store(false, Ordering::SeqCst);
        }
        owed
    }

    fn drain(&self, mut owed: bool) -> bool {
        loop {
            if self.room() < ROOM {
                // The kernel wakes the sender when it has made room.
                self.word(ring::RX_FULL).store(1, Ordering::SeqCst);
                fence(Ordering::SeqCst);
                if self.room() < ROOM {
                    break;
                }
            }
            if unsafe { (self.ops.receive)(self.ctx(), sink, self as *const Nic as *mut c_void) } == 0 {
                break;
            }
            // More may follow: the kernel starts on these meanwhile.
            if owed {
                unsafe { sys::net_kick(proto::KICK_KERNEL) };
            }
            owed = true;
        }
        self.look();
        owed
    }

    fn unsent(&self) -> bool {
        self.word(ring::TX_HEAD).load(Ordering::SeqCst) != self.tail.load(Ordering::SeqCst)
    }

    /// Send what is there. One thread at a time: it looks again when it is
    /// done, so another's frames are not left behind.
    fn transmit(&self) {
        while self.unsent() && !self.sending.swap(true, Ordering::SeqCst) {
            while self.unsent() {
                let tail = self.tail.load(Ordering::Relaxed);
                self.send(tail);
                let tail = tail.wrapping_add(1);
                self.tail.store(tail, Ordering::SeqCst);
                self.word(ring::TX_TAIL).store(tail, Ordering::Release);
            }
            self.sending.store(false, Ordering::SeqCst);
        }
    }

    fn send(&self, n: u32) {
        let slot = unsafe { self.rings.add(ring::tx(n)) };
        let len = unsafe { (slot as *const u32).read() } as usize;
        for tries in 1..=30 {
            if unsafe { (self.ops.send)(self.ctx(), slot.add(ring::DATA), len) } {
                self.stuck.store(false, Ordering::Relaxed);
                return;
            }
            if self.stuck.load(Ordering::Relaxed) {
                return;
            }
            unsafe { DosSleep((tries > 8) as u32) };
        }
        self.stuck.store(true, Ordering::Relaxed);
    }

    fn look(&self) {
        unsafe {
            self.word(ring::LINK).store((self.ops.link_up)(self.ctx()) as u32, Ordering::Relaxed);
            self.word(ring::GONE).store((self.ops.gone)(self.ctx()) as u32, Ordering::Relaxed);
        }
    }
}

unsafe extern "C" fn sink(ctx: *mut c_void, frame: *const u8, len: usize) {
    unsafe { &*(ctx as *const Nic) }.take(frame, len);
}

/// An adapter in use: its rings stay.
struct Used(&'static Nic);

impl core::ops::Deref for Used {
    type Target = Nic;
    fn deref(&self) -> &Nic {
        self.0
    }
}

impl Drop for Used {
    fn drop(&mut self) {
        self.0.users.fetch_sub(1, Ordering::SeqCst);
    }
}

fn all() -> impl Iterator<Item = Used> {
    NICS.iter().filter_map(|p| {
        let n = unsafe { p.load(Ordering::Acquire).as_ref() }?;
        n.users.fetch_add(1, Ordering::SeqCst);
        let u = Used(n);
        (!n.retired.load(Ordering::SeqCst)).then_some(u)
    })
}

/// The adapter was unplugged: give its rings and its place back. (Called by
/// its sender, which ends.)
fn retire(n: &'static Nic) {
    n.look();
    n.retired.store(true, Ordering::SeqCst);
    for p in &NICS {
        if core::ptr::eq(p.load(Ordering::Acquire), n) {
            p.store(core::ptr::null_mut(), Ordering::Release);
        }
    }
    while n.users.load(Ordering::SeqCst) != 0 {
        unsafe { DosSleep(1) };
    }
    unsafe { sys::net_drop(n.id) };
}

/// The thread that sends.
unsafe extern "C" fn sender(p: usize) {
    let n: &'static Nic = unsafe { &*(p as *const Nic) };
    loop {
        match rt::guarded(|| unsafe { (n.ops.gone)(n.ctx()) }) {
            None => return,
            Some(true) => return retire(n),
            Some(false) => {}
        }
        // (Before sending: what comes after this wakes the thread, also when
        // another one is sending now.)
        let seen = n.word(ring::TX_HEAD).load(Ordering::SeqCst);
        if rt::guarded(|| n.transmit()).is_none() {
            return;
        }
        match unsafe { sys::net_wait(n.id, seen, if n.driven { LOOK_MS } else { POLL_MS }) } {
            proto::NET_FRAMES if n.driven => {}
            proto::NET_FRAMES | proto::NET_KICKED => match rt::guarded(|| n.pump()) {
                None => return,
                Some(true) => unsafe {
                    sys::net_kick(proto::KICK_KERNEL);
                },
                Some(false) => {}
            },
            crate::ERROR_INTERRUPT => {}
            _ => return,
        }
    }
}

/// Send what the adapters' rings have (a thread that ran the network stack).
pub fn send_all() {
    all().for_each(|n| n.transmit());
}

/// An interrupt handler of the module's kicked the network: take the
/// frames. True: the kernel is to be told.
pub fn after_interrupt() -> bool {
    all().fold(false, |owed, n| n.pump() | owed)
}

pub fn register(ops: &NicOps, ctx: *mut c_void) -> bool {
    if NICS.iter().all(|p| !p.load(Ordering::Relaxed).is_null()) {
        rt::log("drvhost: too many network adapters\n");
        return false;
    }
    let mut info: NetInfo = proto::zeroed();
    unsafe {
        info.name_len = (ops.name)(ctx, info.name.as_mut_ptr(), info.name.len()).min(info.name.len()) as u32;
        (ops.mac)(ctx, info.mac.as_mut_ptr());
        info.mtu = (ops.mtu)(ctx) as u32;
        info.link = (ops.link_up)(ctx) as u8;
        if sys::net_register(ctx as u64, &mut info) != 0 {
            return false;
        }
    }
    let n = Box::into_raw(Box::new(Nic {
        ops: *ops,
        ctx: ctx as usize,
        id: info.id,
        rings: info.rings as *mut u8,
        driven: unsafe { (ops.interrupt_driven)(ctx) },
        head: AtomicU32::new(0),
        want: AtomicBool::new(false),
        busy: AtomicBool::new(false),
        tail: AtomicU32::new(0),
        sending: AtomicBool::new(false),
        stuck: AtomicBool::new(false),
        users: AtomicU32::new(0),
        retired: AtomicBool::new(false),
    }));
    let placed = NICS.iter().any(|p| p.compare_exchange(core::ptr::null_mut(), n, Ordering::SeqCst, Ordering::SeqCst).is_ok());
    if !placed || !rt::start_thread(sender, n as usize) {
        // (The kernel has the adapter by now: only the end takes it back.)
        let why = "no place or no thread for the network adapter";
        unsafe { sys::panic(why.as_ptr(), why.len()) };
    }
    // Frames may have come before there was a ring for them.
    unsafe { sys::net_kick(proto::KICK_DRIVER) };
    true
}
