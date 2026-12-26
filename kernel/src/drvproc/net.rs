//! Network adapters of driver processes: a [`net::Nic`] whose frames go
//! through two rings in memory the kernel and the process share
//! (`rs2_ddk::process::ring`, docs/DRIVER-PROCESSES.md, "Network frames").
//!
//! The kernel never waits for the driver here. Frames to send are put into
//! the ring and a thread of the driver's is woken once per batch
//! ([`Nic::flush`]); received ones are there when the driver kicks the
//! network thread. What the process writes into the shared memory is read
//! once and checked. The kernel's own counts are not kept there.

use super::*;
use core::sync::atomic::fence;
use rs2_ddk::process::{ring, NetInfo};

use crate::net::{self, Nic};

/// The memory of the rings. It is the kernel's: the process has it mapped
/// (`Kind64::Foreign`), and it lives on after the process as long as the
/// network layer has the adapter.
struct Rings(Vec<u64>);

impl Rings {
    fn new() -> Option<Rings> {
        // (On failure what there is so far is freed.)
        let mut r = Rings(Vec::with_capacity(ring::BYTES / ring::PAGE));
        for _ in 0..ring::BYTES / ring::PAGE {
            r.0.push(phys::alloc()?);
        }
        Some(r)
    }

    fn at(&self, off: usize) -> *mut u8 {
        unsafe { phys::phys_to_virt(self.0[off / ring::PAGE]).add(off % ring::PAGE) }
    }

    fn word(&self, off: usize) -> &AtomicU32 {
        unsafe { &*(self.at(off) as *const AtomicU32) }
    }
}

impl Drop for Rings {
    fn drop(&mut self) {
        self.0.iter().for_each(|&p| phys::free(p));
    }
}

static NEXT: AtomicU32 = AtomicU32::new(1);

pub(super) struct ProcessNic {
    id: u32,
    name: String,
    mac: [u8; 6],
    mtu: usize,
    gate: Arc<Gate>,
    rings: Rings,
    /// Held while a frame is put into the ring.
    sending: SpinLock<()>,
    /// Frames put into the ring to send, and how many of them the driver
    /// has been woken for.
    sent: AtomicU32,
    announced: AtomicU32,
    /// Threads of the driver's that see to sending when they are done here:
    /// nobody else need be woken for it.
    here: AtomicU32,
    /// Held while a frame is taken from the ring: frames taken.
    taken: SpinLock<u32>,
    /// The driver's thread that sends is to look at the adapter.
    poked: AtomicBool,
    wait: WaitQueue,
    /// The driver has written nonsense into the ring (said once).
    odd: AtomicBool,
    /// Times the sender was woken, and frames came (for the log).
    wakes: AtomicU32,
    batches: AtomicU32,
}

impl ProcessNic {
    fn poke(&self) {
        self.poked.store(true, Ordering::SeqCst);
        self.wait.wake_all();
    }

    fn sum_up(&self) {
        crate::println!(
            "drvproc: {}: {} frames sent in {} wake-ups, {} received in {} batches",
            self.name,
            self.sent.load(Ordering::Relaxed),
            self.wakes.load(Ordering::Relaxed),
            *self.taken.lock(),
            self.batches.load(Ordering::Relaxed)
        );
    }

    fn nonsense(&self) {
        if !self.odd.swap(true, Ordering::Relaxed) {
            crate::println!("drvproc: {}: its frame ring makes no sense; frames are lost", self.name);
        }
    }
}

impl Nic for ProcessNic {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn mtu(&self) -> usize {
        self.mtu
    }

    fn link_up(&self) -> bool {
        self.gate.is_open() && self.rings.word(ring::LINK).load(Ordering::Relaxed) != 0
    }

    fn gone(&self) -> bool {
        !self.gate.is_open() || self.rings.word(ring::GONE).load(Ordering::Relaxed) != 0
    }

    fn send(&self, frame: &[u8]) -> bool {
        if frame.is_empty() || frame.len() > ring::FRAME_MAX || !self.gate.is_open() {
            return false;
        }
        let _s = self.sending.lock();
        let head = self.sent.load(Ordering::Relaxed);
        // (A tail that makes no sense is a full ring too.)
        if head.wrapping_sub(self.rings.word(ring::TX_TAIL).load(Ordering::Acquire)) >= ring::SLOTS {
            return false;
        }
        let slot = self.rings.at(ring::tx(head));
        unsafe {
            (slot as *mut u32).write_volatile(frame.len() as u32);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), slot.add(ring::DATA), frame.len());
        }
        let head = head.wrapping_add(1);
        self.rings.word(ring::TX_HEAD).store(head, Ordering::Release);
        self.sent.store(head, Ordering::SeqCst);
        true
    }

    fn flush(&self) {
        // (After `sent` was raised: `pass` looks at it once more after it
        // took itself out here.)
        if self.here.load(Ordering::SeqCst) != 0 {
            return;
        }
        let head = self.sent.load(Ordering::SeqCst);
        if self.announced.swap(head, Ordering::SeqCst) != head {
            // (Nobody waits while the driver is still at it: it looks at
            // the ring again before it does.)
            self.wait.wake_all();
        }
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        const BATCH: usize = 64;
        let mut buf = [const { core::mem::MaybeUninit::<u8>::uninit() }; ring::FRAME_MAX];
        let mut done = 0;
        while done < BATCH && self.gate.is_open() {
            let mut frame: &[u8] = &[];
            {
                let mut tail = self.taken.lock();
                let head = self.rings.word(ring::RX_HEAD).load(Ordering::Acquire);
                let there = head.wrapping_sub(*tail);
                if there == 0 {
                    break;
                }
                if there > ring::SLOTS {
                    self.nonsense();
                    *tail = head;
                } else {
                    let slot = self.rings.at(ring::rx(*tail));
                    // The length is read once, and the frame copied before
                    // anything looks at it.
                    let len = unsafe { (slot as *const u32).read_volatile() } as usize;
                    if (1..=ring::FRAME_MAX).contains(&len) {
                        frame = unsafe {
                            core::ptr::copy_nonoverlapping(slot.add(ring::DATA), buf.as_mut_ptr() as *mut u8, len);
                            core::slice::from_raw_parts(buf.as_ptr() as *const u8, len)
                        };
                    } else {
                        self.nonsense();
                    }
                    *tail = tail.wrapping_add(1);
                }
                self.rings.word(ring::RX_TAIL).store(*tail, Ordering::Release);
            }
            done += 1;
            if !frame.is_empty() {
                f(frame);
            }
        }
        if done != 0 {
            self.batches.fetch_add(1, Ordering::Relaxed);
            // Room again, for a driver that found none. (It says so first
            // and looks at the tail then; here it is the other way round.)
            fence(Ordering::SeqCst);
            if self.rings.word(ring::RX_FULL).load(Ordering::SeqCst) != 0 {
                self.rings.word(ring::RX_FULL).store(0, Ordering::SeqCst);
                self.poke();
            }
        }
        done
    }

    fn rx_pending(&self) -> bool {
        self.taken.try_lock().is_some_and(|t| self.rings.word(ring::RX_HEAD).load(Ordering::Relaxed) != *t)
    }

    /// The driver sees to it, for adapters without an interrupt too.
    fn interrupt_driven(&self) -> bool {
        true
    }
}

pub(super) fn register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let at = c.uptr(1);
    let mut info: NetInfo = proto::zeroed();
    if !c.uread(at, bytes_of_mut(&mut info)) {
        return err::INVALID_ADDRESS;
    }
    if info.mtu < 576 || info.mtu as usize + 18 > ring::FRAME_MAX || info.mac == [0; 6] || info.mac[0] & 1 != 0 {
        crate::println!("drvproc: {}: a network adapter with an MTU of {} is refused", d.file, info.mtu);
        return err::INVALID_PARAMETER;
    }
    let Some(rings) = Rings::new() else { return err::NOT_ENOUGH_MEMORY };
    let base = {
        let mut sp = c.space();
        let Ok(base) = sp.place64(ring::BYTES as u64, Kind64::Foreign) else { return err::NOT_ENOUGH_MEMORY };
        for (i, &p) in rings.0.iter().enumerate() {
            if !sp.install64(base, i as u64, p, pag::READ | pag::WRITE, 0) {
                let _ = sp.release64(base);
                return err::NOT_ENOUGH_MEMORY;
            }
        }
        base
    };
    rings.word(ring::LINK).store(info.link as u32, Ordering::Relaxed);
    let nic = Arc::new(ProcessNic {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        name: String::from_utf8_lossy(&info.name[..(info.name_len as usize).min(info.name.len())]).into_owned(),
        mac: info.mac,
        mtu: info.mtu as usize,
        gate: d.gate.clone(),
        rings,
        sending: SpinLock::new(()),
        sent: AtomicU32::new(0),
        announced: AtomicU32::new(0),
        here: AtomicU32::new(0),
        taken: SpinLock::new(0),
        poked: AtomicBool::new(false),
        wait: WaitQueue::new(),
        odd: AtomicBool::new(false),
        wakes: AtomicU32::new(0),
        batches: AtomicU32::new(0),
    });
    info.id = nic.id;
    info.rings = base;
    // First: from here on `process_ended` takes the memory back.
    d.nics.lock().push((nic.clone(), base));
    if !c.uwrite(at, bytes_of(&info)) {
        return err::INVALID_ADDRESS;
    }
    net::register(nic);
    0
}

/// A driver's thread has brought frames: it runs the network stack itself.
/// True: there are frames to send, and nobody has been woken for them.
pub(super) fn pass(d: &Driver) -> bool {
    let nics: Vec<_> = d.nics.lock().iter().map(|n| n.0.clone()).collect();
    nics.iter().for_each(|n| {
        n.here.fetch_add(1, Ordering::SeqCst);
    });
    net::pass();
    nics.iter().fold(false, |send, n| {
        n.here.fetch_sub(1, Ordering::SeqCst);
        let head = n.sent.load(Ordering::SeqCst);
        (n.announced.swap(head, Ordering::SeqCst) != head) | send
    })
}

pub(super) fn wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (id, seen, ms) = (c.arg(0), c.arg(1), c.arg(2));
    let Some(n) = d.nics.lock().iter().find(|n| n.0.id == id).map(|n| n.0.clone()) else { return err::INVALID_PARAMETER };
    let deadline = crate::irq::ticks() + (ms.max(1) as u64 * crate::irq::HZ).div_ceil(1000);
    let (mut open, mut frames) = (true, false);
    let mut looks = 0;
    n.wait.wait_until(Some(deadline), || {
        looks += 1;
        open = n.gate.is_open();
        frames = n.sent.load(Ordering::SeqCst) != seen;
        !open || frames || n.poked.load(Ordering::SeqCst)
    });
    if frames && looks > 1 {
        n.wakes.fetch_add(1, Ordering::Relaxed);
    }
    // (Kicked and frames: the driver looks at the adapter on its next turn.)
    match (open, frames) {
        (false, _) => err::INVALID_PARAMETER,
        (_, true) => proto::NET_FRAMES,
        _ => {
            n.poked.store(false, Ordering::SeqCst);
            proto::NET_KICKED
        }
    }
}

pub(super) fn kick(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    if c.arg(0) == proto::KICK_KERNEL {
        net::kick();
    } else if c.arg(0) == proto::KICK_WLAN {
        crate::net::wlan::kick();
    } else {
        let all: Vec<_> = d.nics.lock().iter().map(|n| n.0.clone()).collect();
        all.iter().for_each(|n| n.poke());
    }
    0
}

/// An adapter was unplugged. The driver has seen to it that none of its
/// threads uses the rings any more.
pub(super) fn drop_nic(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let id = c.arg(0);
    let (n, base) = {
        let mut l = d.nics.lock();
        let Some(i) = l.iter().position(|n| n.0.id == id) else { return err::INVALID_PARAMETER };
        l.swap_remove(i)
    };
    n.rings.word(ring::GONE).store(1, Ordering::SeqCst);
    let r = c.space().release64(base);
    n.wait.wake_all();
    n.sum_up();
    net::kick();
    r.map_or_else(|e| e.code(), |()| 0)
}

impl Driver {
    /// Its process `p` has ended: take the rings out of its memory. (The
    /// gate is closed: the adapters are gone for the network layer.)
    pub(super) fn drop_nics(&self, p: &Process) {
        for (n, base) in core::mem::take(&mut *self.nics.lock()) {
            let _ = p.space.lock().release64(base);
            n.wait.wake_all();
            n.sum_up();
        }
    }
}
