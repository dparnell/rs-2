//! The two rings of 4 KB elements CPU and GSP-RM talk through, and the
//! messages (RPCs) in them. Each side writes only its own ring: its header
//! has where it has written to and, 32 bytes in, how far it has read the
//! other's.

use alloc::vec::Vec;

use crate::fw::PAGE;
use crate::{rd32, Error, Result};

/// One ring, header page and all.
pub const RING: usize = 0x4_0000;
const ELEMENTS: u32 = (RING / PAGE - 1) as u32;
/// The page list in front of the rings: itself and both rings.
pub const LISTED: usize = 1 + 2 * RING / PAGE;
/// Page list, commands, answers.
pub const SHARED: usize = PAGE + 2 * RING;
const COMMANDS: usize = PAGE;
const ANSWERS: usize = PAGE + RING;

const WRITTEN: usize = 16;
const READ: usize = 32;
/// The element's own header, then the RPC's.
const ELEMENT: usize = 48;
const RPC: usize = 32;
const MOST: usize = 16 * PAGE;

/// Functions (to GSP-RM) and events (from it).
pub const UNLOADING: u32 = 47;
pub const GET_STATIC_INFO: u32 = 65;
pub const SET_SYSTEM_INFO: u32 = 72;
pub const SET_REGISTRY: u32 = 73;
pub const INIT_DONE: u32 = 0x1001;
pub const RUN_SEQUENCER: u32 = 0x1002;
pub const OS_ERROR_LOG: u32 = 0x1006;
/// Text of a unit's firmware (the PMU's).
pub const UCODE_PRINT: u32 = 0x100c;
/// GSP-RM closes or opens the GSP's registers to the CPU: harmless.
pub const LOCKDOWN_NOTICE: u32 = 0x101c;
/// A diagnostic record: numbers and names.
pub const NOCAT_RECORD: u32 = 0x1020;

/// The readable parts of a message, four characters and more.
pub fn texts(b: &[u8]) -> Vec<alloc::string::String> {
    b.split(|c| !(0x20..0x7f).contains(c)).filter(|s| s.len() >= 4).map(|s| s.iter().map(|&c| c as char).collect()).collect()
}

/// Memory both sides see: volatile dwords, and copies.
pub trait Shared {
    fn r32(&self, at: usize) -> u32;
    fn w32(&self, at: usize, v: u32);
    fn copy_in(&self, at: usize, b: &[u8]);
    fn copy_out(&self, at: usize, b: &mut [u8]);
    /// All earlier accesses before all later ones.
    fn fence(&self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub function: u32,
    pub result: u32,
    pub data: Vec<u8>,
}

pub struct Queue<M> {
    pub mem: M,
    sent: u32,
    received: u32,
    write: u32,
    read: u32,
}

fn checksum(b: &[u8]) -> u32 {
    b.chunks(4).fold(0, |a, c| {
        let mut w = [0; 4];
        w[..c.len()].copy_from_slice(c);
        a ^ u32::from_le_bytes(w)
    })
}

impl<M: Shared> Queue<M> {
    /// Over zeroed memory whose pages are at `page(i)`.
    pub fn new(mem: M, page: impl Fn(usize) -> u64) -> Queue<M> {
        for i in 0..LISTED {
            mem.copy_in(i * 8, &page(i).to_le_bytes());
        }
        // Version 0, sizes, no message yet, "the read counters are
        // swapped" (each in its writer's ring), where they and the
        // elements are.
        for (i, v) in [0, RING as u32, PAGE as u32, ELEMENTS, 0, 1, READ as u32, PAGE as u32].into_iter().enumerate() {
            mem.w32(COMMANDS + i * 4, v);
        }
        mem.fence();
        Queue { mem, sent: 0, received: 0, write: 0, read: 0 }
    }

    /// GSP-RM has set up its ring.
    pub fn linked(&self) -> bool {
        let r = |i: usize| self.mem.r32(ANSWERS + i * 4);
        (r(1), r(2), r(3), r(6), r(7)) == (RING as u32, PAGE as u32, ELEMENTS, READ as u32, PAGE as u32)
    }

    /// Put a message in the ring; the caller rings GSP-RM's bell.
    /// `Truncated`: no room now.
    pub fn send(&mut self, function: u32, data: &[u8]) -> Result<()> {
        let len = ELEMENT + RPC + data.len();
        if len > MOST {
            return Err(Error::BadLayout);
        }
        let count = len.div_ceil(PAGE) as u32;
        let free = if self.linked() {
            let read = self.mem.r32(ANSWERS + READ);
            if read >= ELEMENTS {
                return Err(Error::BadLayout);
            }
            (read + ELEMENTS - self.write - 1) % ELEMENTS
        } else {
            ELEMENTS - 1 - self.write
        };
        if free < count {
            return Err(Error::Truncated);
        }
        let mut m = alloc::vec![0u8; count as usize * PAGE];
        let mut put = |at: usize, v: u32| m[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(36, self.sent);
        put(40, count);
        put(ELEMENT, 0x0300_0000);
        put(ELEMENT + 4, u32::from_le_bytes(*b"VRPC"));
        put(ELEMENT + 8, (RPC + data.len()) as u32);
        put(ELEMENT + 12, function);
        put(ELEMENT + 16, u32::MAX);
        put(ELEMENT + 20, u32::MAX);
        m[ELEMENT + RPC..len].copy_from_slice(data);
        let sum = checksum(&m[..len]);
        m[32..36].copy_from_slice(&sum.to_le_bytes());
        for page in m.chunks(PAGE) {
            self.mem.copy_in(COMMANDS + PAGE * (1 + self.write as usize), page);
            self.write = (self.write + 1) % ELEMENTS;
        }
        self.mem.fence();
        self.mem.w32(COMMANDS + WRITTEN, self.write);
        self.mem.fence();
        self.sent += 1;
        Ok(())
    }

    /// The next message, if there is one. After an error the ring is not
    /// to be used any more.
    pub fn receive(&mut self) -> Result<Option<Message>> {
        if !self.linked() {
            return Ok(None);
        }
        let written = self.mem.r32(ANSWERS + WRITTEN);
        if written >= ELEMENTS {
            return Err(Error::BadLayout);
        }
        let there = (written + ELEMENTS - self.read) % ELEMENTS;
        if there == 0 {
            return Ok(None);
        }
        self.mem.fence();
        let mut m = alloc::vec![0u8; PAGE];
        let at = |i: u32| ANSWERS + PAGE * (1 + ((self.read + i) % ELEMENTS) as usize);
        self.mem.copy_out(at(0), &mut m);
        let count = rd32(&m, 40)?;
        if count == 0 || count as usize > MOST / PAGE || count > there {
            return Err(Error::BadLayout);
        }
        m.resize(count as usize * PAGE, 0);
        for i in 1..count {
            self.mem.copy_out(at(i), &mut m[i as usize * PAGE..][..PAGE]);
        }
        let len = rd32(&m, ELEMENT + 8)? as usize;
        let end = ELEMENT.checked_add(len).filter(|&e| len >= RPC && e <= m.len()).ok_or(Error::BadLayout)?;
        // The sum covers whole eight bytes.
        if checksum(&m[..end.next_multiple_of(8).min(m.len())]) != 0 || rd32(&m, 36)? != self.received {
            return Err(Error::BadMagic);
        }
        let r = Message { function: rd32(&m, ELEMENT + 12)?, result: rd32(&m, ELEMENT + 16)?, data: m[ELEMENT + RPC..end].to_vec() };
        self.received = self.received.wrapping_add(1);
        self.read = (self.read + count) % ELEMENTS;
        self.mem.fence();
        self.mem.w32(COMMANDS + READ, self.read);
        Ok(Some(r))
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;

    use super::*;

    struct Mem(RefCell<Vec<u8>>);
    impl Shared for &Mem {
        fn r32(&self, at: usize) -> u32 {
            rd32(&self.0.borrow(), at).unwrap()
        }
        fn w32(&self, at: usize, v: u32) {
            self.copy_in(at, &v.to_le_bytes());
        }
        fn copy_in(&self, at: usize, b: &[u8]) {
            self.0.borrow_mut()[at..at + b.len()].copy_from_slice(b);
        }
        fn copy_out(&self, at: usize, b: &mut [u8]) {
            b.copy_from_slice(&self.0.borrow()[at..at + b.len()]);
        }
        fn fence(&self) {}
    }

    /// GSP-RM's side: the same code over the memory with the rings
    /// changed over.
    struct Turned<'a>(&'a Mem);
    fn turn(at: usize) -> usize {
        match at {
            0..PAGE => at + SHARED,
            COMMANDS..ANSWERS => at + RING,
            _ => at - RING,
        }
    }
    impl Shared for Turned<'_> {
        fn r32(&self, at: usize) -> u32 {
            self.0.r32(turn(at))
        }
        fn w32(&self, at: usize, v: u32) {
            self.0.w32(turn(at), v);
        }
        fn copy_in(&self, at: usize, b: &[u8]) {
            self.0.copy_in(turn(at), b);
        }
        fn copy_out(&self, at: usize, b: &mut [u8]) {
            self.0.copy_out(turn(at), b);
        }
        fn fence(&self) {}
    }

    trait Plain {
        fn r32(&self, at: usize) -> u32;
        fn w32(&self, at: usize, v: u32);
        fn copy_in(&self, at: usize, b: &[u8]);
        fn copy_out(&self, at: usize, b: &mut [u8]);
    }
    impl Plain for Mem {
        fn r32(&self, at: usize) -> u32 {
            Shared::r32(&self, at)
        }
        fn w32(&self, at: usize, v: u32) {
            Shared::w32(&self, at, v);
        }
        fn copy_in(&self, at: usize, b: &[u8]) {
            Shared::copy_in(&self, at, b);
        }
        fn copy_out(&self, at: usize, b: &mut [u8]) {
            Shared::copy_out(&self, at, b);
        }
    }

    #[test]
    fn readable() {
        assert_eq!(texts(b"\x01abc\0name of it\0\xff\xffmore"), ["name of it", "more"]);
        assert!(texts(&[]).is_empty());
    }

    #[test]
    fn both_ways() {
        let mem = Mem(RefCell::new(alloc::vec![0; SHARED + PAGE]));
        let mut cpu = Queue::new(&mem, |i| i as u64 * 4096);
        assert_eq!(Shared::r32(&&mem, 128 * 8), 0x8_0000);
        // Two messages wait before the other side is up.
        cpu.send(SET_SYSTEM_INFO, &[7; 928]).unwrap();
        cpu.send(SET_REGISTRY, &[1, 2, 3]).unwrap();
        assert_eq!(cpu.receive(), Ok(None));
        let mut gsp = Queue::new(Turned(&mem), |_| 0);
        assert_eq!(gsp.receive().unwrap().unwrap().data, [7; 928]);
        assert_eq!(gsp.receive().unwrap().unwrap().data, [1, 2, 3]);
        assert_eq!(gsp.receive(), Ok(None));
        // Many rounds of all sizes, over the ring's end.
        for i in 0..300usize {
            let d: Vec<u8> = (0..i * 199 % (MOST - ELEMENT - RPC + 1)).map(|x| (x ^ i) as u8).collect();
            gsp.send(i as u32, &d).unwrap();
            let m = cpu.receive().unwrap().unwrap();
            assert_eq!((m.function, m.data == d), (i as u32, true));
        }
        // Full: refused, and nothing lost.
        let mut n = 0;
        while gsp.send(1, &[]).is_ok() {
            n += 1;
        }
        assert_eq!(n, ELEMENTS - 1);
        for _ in 0..n {
            assert!(cpu.receive().unwrap().is_some());
        }
        assert!(gsp.send(1, &[0; MOST]).is_err());
        // A damaged message.
        gsp.send(2, &[5; 100]).unwrap();
        let at = ANSWERS + PAGE * (1 + cpu.read as usize) + 100;
        Shared::w32(&&mem, at, 0xdead);
        assert_eq!(cpu.receive(), Err(Error::BadMagic));
    }
}
