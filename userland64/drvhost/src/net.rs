//! Network adapters of the module's: frames go through the two rings of
//! `rs2_ddk::process::ring` (docs/DRIVER-PROCESSES.md, "Network frames").
//!
//! Sending is a thread's work, one per adapter ([`sender`]). What arrived is
//! taken by the thread whose interrupt told of it, before it waits for the
//! next one: so an interrupt costs one wake-up, however many frames it
//! brought.

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use os2::*;
use rs2_ddk::process::{self as proto, ring, NetInfo};
use rs2_ddk::NicOps;

use crate::{rt, sys};

const MAX: usize = 16;

/// The adapters: never taken out again.
static NICS: [AtomicPtr<Nic>; MAX] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX];
static COUNT: AtomicUsize = AtomicUsize::new(0);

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

fn all() -> impl Iterator<Item = &'static Nic> {
    NICS[..COUNT.load(Ordering::Acquire).min(MAX)].iter().filter_map(|p| unsafe { p.load(Ordering::Acquire).as_ref() })
}

/// The thread that sends.
unsafe extern "C" fn sender(p: usize) {
    let n = unsafe { &*(p as *const Nic) };
    let mut tail = 0u32;
    // The adapter takes nothing: what is there to send is dropped, as it is
    // in the kernel when an adapter's own ring is full.
    let mut stuck = false;
    loop {
        while tail != n.word(ring::TX_HEAD).load(Ordering::Acquire) {
            let slot = unsafe { n.rings.add(ring::tx(tail)) };
            let len = unsafe { (slot as *const u32).read() } as usize;
            let mut tries = 0;
            loop {
                match rt::guarded(|| unsafe { (n.ops.send)(n.ctx(), slot.add(ring::DATA), len) }) {
                    None => return,
                    Some(true) => {
                        stuck = false;
                        break;
                    }
                    Some(false) if stuck => break,
                    _ => {}
                }
                tries += 1;
                stuck = tries == 30;
                unsafe { DosSleep((tries > 8) as u32) };
            }
            tail = tail.wrapping_add(1);
            n.word(ring::TX_TAIL).store(tail, Ordering::Release);
        }
        match unsafe { sys::net_wait(n.id, tail, if n.driven { LOOK_MS } else { POLL_MS }) } {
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

/// An interrupt handler of the module's kicked the network: take the
/// frames. True: the kernel is to be told.
pub fn after_interrupt() -> bool {
    all().fold(false, |owed, n| n.pump() | owed)
}

pub fn register(ops: &NicOps, ctx: *mut c_void) -> bool {
    let i = COUNT.load(Ordering::Relaxed);
    if i == MAX {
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
    }));
    // (Probes come one at a time, so registrations do too.)
    NICS[i].store(n, Ordering::Release);
    COUNT.store(i + 1, Ordering::Release);
    if !rt::start_thread(sender, n as usize) {
        // (The kernel has the adapter by now: only the end takes it back.)
        let why = "no thread for the network adapter";
        unsafe { sys::panic(why.as_ptr(), why.len()) };
    }
    // Frames may have come before there was a ring for them.
    unsafe { sys::net_kick(proto::KICK_DRIVER) };
    true
}
