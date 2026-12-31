//! GSP-RM's objects: a client has a device, that an address space and
//! channels. Messages to make, ask and free them, release 570.144.

use alloc::vec::Vec;

use crate::chip::Family;
use crate::mmu::Version;
use crate::{rd32, Error, Result};

/// Functions in the rings.
pub const FREE: u32 = 10;
pub const SET_PAGE_DIRECTORY: u32 = 54;
pub const CONTROL: u32 = 76;
pub const ALLOC: u32 = 103;
/// Event: a channel was stopped after an error.
pub const CHANNEL_ERROR: u32 = 0x1004;

/// Classes.
pub const CLIENT: u32 = 0;
pub const DEVICE: u32 = 0x80;
pub const SUBDEVICE: u32 = 0x2080;
pub const ADDRESS_SPACE: u32 = 0x90f1;
/// Fermi's 2D engine, which all have.
pub const TWO_D: u32 = 0x902d;

/// What differs from one family to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generation {
    /// Classes: a channel, the copy engine, and the graphics engine's 3D,
    /// compute and memory from commands.
    pub channel: u32,
    pub copy: u32,
    pub three_d: u32,
    pub compute: u32,
    pub inline: u32,
    /// Bits that go with every [`doorbell`].
    pub doorbell: u32,
    /// The register that moves the window on video memory in BAR 0, in
    /// 64 KB steps.
    pub window: u32,
    pub tables: Version,
}

const BLACKWELL: Generation = Generation {
    channel: 0xca6f,
    copy: 0xcab5,
    three_d: 0xce97,
    compute: 0xcec0,
    inline: 0xcd40,
    doorbell: 1 << 30,
    window: 0x10_fd40,
    tables: Version::V3,
};

const ADA: Generation = Generation {
    channel: 0xc56f,
    copy: 0xc7b5,
    three_d: 0xc997,
    compute: 0xc9c0,
    inline: 0xa140,
    doorbell: 0,
    window: 0x1700,
    tables: Version::V2,
};

/// `None`: GSP-RM is not started on this family.
pub fn generation(f: Family) -> Option<&'static Generation> {
    match f {
        Family::Ada => Some(&ADA),
        Family::Blackwell => Some(&BLACKWELL),
        Family::Turing | Family::Ampere => None,
    }
}

/// Requests, each to the object named.
pub const ENGINES: u32 = 0x2080_1112; // subdevice
pub const FAULT_BUFFER_SIZE: u32 = 0x2080_2a08; // subdevice
pub const PROMOTE_CONTEXT: u32 = 0x2080_012b; // subdevice
/// To GSP-RM's own subdevice object:
pub const CONTEXT_BUFFERS: u32 = 0x2080_0a32;
pub const SHADERS: u32 = 0x2080_0a26;
pub const BIND: u32 = 0xa06f_0104; // channel
pub const SCHEDULE: u32 = 0xa06f_0103; // channel

/// `NV2080_ENGINE_TYPE_COPY0` to 9.
pub const COPY0: u32 = 9;
pub const GRAPHICS: u32 = 1;

fn dwords(d: &[u32]) -> Vec<u8> {
    d.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn put(m: &mut [u8], at: usize, v: u32) {
    m[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(m: &mut [u8], at: usize, v: u64) {
    m[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// Make `object` of `class` under `parent`.
pub fn alloc(client: u32, parent: u32, object: u32, class: u32, params: &[u8]) -> Vec<u8> {
    let mut m = dwords(&[client, parent, object, class, 0, params.len() as u32, 0, 0]);
    m.extend(params);
    m
}

pub fn control(client: u32, object: u32, request: u32, params: &[u8]) -> Vec<u8> {
    let mut m = dwords(&[client, object, request, 0, params.len() as u32, 0]);
    m.extend(params);
    m
}

pub fn free(client: u32, parent: u32, object: u32) -> Vec<u8> {
    dwords(&[client, parent, object, 0])
}

/// The object's own status in the answer to [`alloc`].
pub fn allocated(b: &[u8]) -> Result<u32> {
    rd32(b, 16)
}

/// The status and the answer to [`control`].
pub fn controlled(b: &[u8]) -> Result<(u32, &[u8])> {
    Ok((rd32(b, 12)?, b.get(24..).ok_or(Error::Truncated)?))
}

pub fn client_params(client: u32) -> Vec<u8> {
    let mut m = alloc::vec![0; 120];
    put(&mut m, 0, client);
    // No process.
    put(&mut m, 4, u32::MAX);
    m
}

pub fn device_params(client: u32) -> Vec<u8> {
    let mut m = alloc::vec![0; 56];
    put(&mut m, 4, client);
    m
}

pub fn subdevice_params() -> Vec<u8> {
    dwords(&[0])
}

/// A new address space whose page tables are rs2's own.
pub fn address_space_params() -> Vec<u8> {
    let mut m = alloc::vec![0; 48];
    put(&mut m, 4, 1 << 3);
    m
}

/// `rpc_set_page_directory`: the topmost table, in system memory.
pub fn page_directory(client: u32, device: u32, space: u32, root: u64, version: Version) -> Vec<u8> {
    let mut m = alloc::vec![0; 48];
    put(&mut m, 0, client);
    put(&mut m, 4, device);
    put64(&mut m, 16, root);
    put(&mut m, 24, version.top());
    // System memory, coherent; for all channels.
    put(&mut m, 28, 1 | 1 << 3);
    put(&mut m, 32, space);
    m
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine {
    /// `NV2080_ENGINE_TYPE_*`.
    pub kind: u32,
    /// The list its channels are run from.
    pub runlist: u32,
}

pub const ENGINES_SIZE: usize = 12 + 32 * 100;

/// The answer to [`ENGINES`], and whether there is more.
pub fn engines(b: &[u8]) -> Result<(Vec<Engine>, bool)> {
    let n = rd32(b, 4)?;
    if n > 32 {
        return Err(Error::BadLayout);
    }
    let e = (0..n as usize).map(|i| Ok(Engine { kind: rd32(b, 12 + i * 100 + 8)?, runlist: rd32(b, 12 + i * 100 + 12)? }));
    Ok((e.collect::<Result<_>>()?, rd32(b, 8)? & 0xff != 0))
}

/// A copy engine to use: one whose channels do not share a list with
/// graphics, if there is one.
pub fn copy_engine(all: &[Engine]) -> Option<Engine> {
    let copy = || all.iter().filter(|e| (COPY0..COPY0 + 10).contains(&e.kind));
    let shared = |e: &&Engine| all.iter().any(|g| g.kind == GRAPHICS && g.runlist == e.runlist);
    copy().find(|e| !shared(e)).or_else(|| copy().next()).copied()
}

/// A copy engine that graphics channels can use too.
pub fn graphics_copy_engine(all: &[Engine]) -> Option<Engine> {
    let list = all.iter().find(|e| e.kind == GRAPHICS)?.runlist;
    all.iter().find(|e| (COPY0..COPY0 + 10).contains(&e.kind) && e.runlist == list).copied()
}

/// The [`ContextBuffer`] with vertices on their way to pixels. It starts
/// at a multiple of its size.
pub const ATTRIBUTES: u16 = 5;

/// What the graphics engine keeps of a channel, and what all of its
/// channels share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBuffer {
    /// `NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ID_*`.
    pub id: u16,
    pub size: u64,
    pub alignment: u64,
    /// One for all channels.
    pub shared: bool,
    /// GSP-RM fills it (zeroed before).
    pub fill: bool,
    pub read_only: bool,
}

pub const CONTEXT_BUFFERS_SIZE: usize = 8 * 26 * 8;

/// The answer to [`CONTEXT_BUFFERS`]: sizes and alignments by engine
/// property, of which the first graphics engine's.
pub fn context_buffers(b: &[u8]) -> Result<Vec<ContextBuffer>> {
    const MAIN: u16 = 0;
    const ACCESS: u16 = 10;
    const FREE_ACCESS: u16 = 11;
    // Property, buffer, shared, to be filled, read only.
    const ALL: [(usize, u16, bool, bool, bool); 8] = [
        (0x00, MAIN, false, true, false),
        (0x10, 2, false, true, false),  // patches
        (0x11, 3, true, false, false),  // bundles
        (0x12, 4, true, false, false),  // page pool
        (0x13, ATTRIBUTES, true, false, false),
        (0x14, 6, true, false, false),  // render target view
        (0x17, 9, true, true, false),   // context switch events
        (0x18, ACCESS, true, true, true), // registers programs may write
    ];
    let mut out = Vec::new();
    for (property, id, shared, fill, read_only) in ALL {
        let mut size = u64::from(rd32(b, property * 8)?);
        let alignment = u64::from(rd32(b, property * 8 + 4)?);
        if size == 0 || size == u64::from(u32::MAX) {
            continue;
        }
        if size > 1 << 30 || !(alignment == 0 || alignment.is_power_of_two()) {
            return Err(Error::BadLayout);
        }
        if id == MAIN {
            // A page for each of the 64 subcontexts' headers.
            size = size.next_multiple_of(4096) + 64 * 4096;
        }
        let one = ContextBuffer { id, size: size.next_multiple_of(4096), alignment: alignment.max(4096), shared, fill, read_only };
        out.push(one);
        if id == ACCESS {
            out.push(ContextBuffer { id: FREE_ACCESS, ..one });
        }
    }
    if out.first().is_none_or(|b| b.id != MAIN) {
        return Err(Error::NotFound);
    }
    Ok(out)
}

/// One buffer of a channel's graphics context in video memory at `at`,
/// mapped at `va`; to be filled now or not.
#[derive(Clone, Copy, Debug)]
pub struct Promoted {
    pub id: u16,
    pub at: u64,
    pub va: u64,
    pub size: u64,
    pub fill: bool,
}

/// [`PROMOTE_CONTEXT`]'s parameters.
pub fn promote_params(client: u32, channel: u32, buffers: &[Promoted]) -> Result<Vec<u8>> {
    if buffers.len() > 16 {
        return Err(Error::BadLayout);
    }
    let mut m = alloc::vec![0; 48 + 16 * 32];
    put(&mut m, 0, GRAPHICS);
    put(&mut m, 12, client);
    put(&mut m, 16, channel);
    put(&mut m, 40, buffers.len() as u32);
    for (i, b) in buffers.iter().enumerate() {
        let e = &mut m[48 + i * 32..];
        put64(e, 8, b.va);
        if b.fill {
            put64(e, 0, b.at);
            put64(e, 16, b.size);
            // Video memory, not in the GPU's cache.
            put(e, 24, 1 << 2);
        }
        e[28..30].copy_from_slice(&b.id.to_le_bytes());
        e[30] = b.fill.into();
    }
    Ok(m)
}

pub const SHADERS_SIZE: usize = 8 * 74 * 4;

/// The answer to [`SHADERS`]: graphics clusters, texture clusters in all.
pub fn shaders(b: &[u8]) -> Result<(u32, u32)> {
    let tpcs = (0..12).try_fold(0, |n, i| Ok(n + rd32(b, 4 + 48 + i * 4)?.min(64)))?;
    Ok((rd32(b, 0)?.count_ones(), tpcs))
}

/// What a channel is made of.
#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    pub space: u32,
    /// `NV2080_ENGINE_TYPE_*`.
    pub engine: u32,
    /// Its number in the engine's list.
    pub id: u32,
    /// The ring of push buffers: address in the space, entries.
    pub ring: u64,
    pub entries: u32,
    /// One page of video memory, zeroed: the channel's state.
    pub instance: u64,
    /// 512 bytes of system memory: the put and get counters.
    pub user: u64,
    /// System memory for commands a page fault holds up.
    pub fault_buffer: u64,
    pub fault_buffer_size: u32,
}

/// The size of a channel's counters.
pub const USER_SIZE: usize = 512;
/// In them: how far the GPU has read the ring, how far it is written.
pub const GP_GET: usize = 0x88;
pub const GP_PUT: usize = 0x8c;

/// `NV_CHANNEL_ALLOC_PARAMS`.
pub fn channel_params(c: &Channel) -> Vec<u8> {
    const SYSTEM: u32 = 1;
    const VIDEO: u32 = 2;
    const UNCACHED: u32 = 1;
    let mut m = alloc::vec![0; 368];
    put64(&mut m, 8, c.ring);
    put(&mut m, 16, c.entries);
    // The number: eight to a page of counters, "exactly this page".
    put(&mut m, 20, c.id % 8 << 8 | c.id / 8 << 12 | 1 << 21);
    put(&mut m, 28, c.space);
    put(&mut m, 128, c.engine);
    let mut memory = |at: usize, base: u64, size: u32, space: u32, attribute: u32| {
        put64(&mut m, at, base);
        put64(&mut m, at + 8, size.into());
        put(&mut m, at + 16, space);
        put(&mut m, at + 20, attribute);
    };
    memory(144, c.instance, 4096, VIDEO, UNCACHED);
    memory(168, c.user, USER_SIZE as u32, SYSTEM, 0);
    memory(192, c.instance, 512, VIDEO, UNCACHED);
    memory(216, c.fault_buffer, c.fault_buffer_size, SYSTEM, 0);
    // An ordinary channel; nowhere to write errors to.
    put(&mut m, 244, 1 << 2 | 1 << 4);
    m
}

pub fn bind_params(engine: u32) -> Vec<u8> {
    dwords(&[engine])
}

/// Run it.
pub fn schedule_params() -> Vec<u8> {
    alloc::vec![1, 0]
}

/// The copy engine as a channel's object: the engine by its type.
pub fn copy_params(engine: u32) -> Vec<u8> {
    dwords(&[1, engine])
}

/// `NV_VIRTUAL_FUNCTION_DOORBELL` and what is written there when a
/// channel has new work.
pub const DOORBELL: u32 = 0xbb_0090;
pub fn doorbell(g: &Generation, channel: u32, runlist: u32) -> u32 {
    g.doorbell | (runlist & 0x7f) << 16 | channel & 0xfff
}

/// The GPU's time in nanoseconds: low part, high part.
pub const TIME: [u32; 2] = [0xbb_0080, 0xbb_0084];

/// Written in this order, they make the GPU forget what it has cached of
/// the page tables of `root`. The last one's top bit is set until it has.
pub fn forget(root: u64) -> [(u32, u32); 3] {
    // The table is in system memory; all addresses; every unit.
    [(0xb8_30a0, (root >> 12 << 4) as u32 | 1 << 1), (0xb8_30a4, (root >> 40) as u32), (0xb8_30b0, 1 << 31 | 1)]
}

/// What [`CHANNEL_ERROR`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelError {
    pub engine: u32,
    pub channel: u32,
    /// NVIDIA's "Xid".
    pub code: u32,
    /// The address and kind of a page fault.
    pub address: u64,
    pub fault: u32,
}

pub fn channel_error(b: &[u8]) -> Result<ChannelError> {
    Ok(ChannelError {
        engine: rd32(b, 0)?,
        channel: rd32(b, 4)?,
        code: rd32(b, 16)?,
        address: u64::from(rd32(b, 28)?) | u64::from(rd32(b, 32)?) << 32,
        fault: rd32(b, 36)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let m = alloc(1, 2, 3, BLACKWELL.copy, &copy_params(11));
        assert_eq!((m.len(), rd32(&m, 12), rd32(&m, 20), rd32(&m, 36)), (40, Ok(0xcab5), Ok(8), Ok(11)));
        let m = control(1, 2, SCHEDULE, &schedule_params());
        assert_eq!((m.len(), rd32(&m, 16)), (26, Ok(2)));
        assert_eq!(controlled(&m).unwrap(), (0, &[1u8, 0][..]));
        let m = page_directory(1, 2, 3, 0x1_2345_6000, Version::V3);
        assert_eq!((rd32(&m, 16), rd32(&m, 20), rd32(&m, 24), rd32(&m, 28), rd32(&m, 32)), (Ok(0x2345_6000), Ok(1), Ok(2), Ok(9), Ok(3)));
        assert_eq!((doorbell(&BLACKWELL, 33, 5), doorbell(&ADA, 33, 5)), (0x4005_0021, 0x0005_0021));
    }

    #[test]
    fn channel() {
        let m = channel_params(&Channel { id: 33, entries: 512, instance: 0x7000, engine: 11, ..Channel::default() });
        assert_eq!(m.len(), 368);
        assert_eq!((rd32(&m, 16), rd32(&m, 20), rd32(&m, 128)), (Ok(512), Ok(1 << 21 | 4 << 12 | 1 << 8), Ok(11)));
        assert_eq!((rd32(&m, 144), rd32(&m, 152), rd32(&m, 160)), (Ok(0x7000), Ok(4096), Ok(2)));
    }

    #[test]
    fn graphics_context() {
        let mut b = alloc::vec![0; CONTEXT_BUFFERS_SIZE];
        for (p, size, align) in [(0, 0x12345, 0x1000), (0x10, 0x2000, 0), (0x13, 0x80_0000, 0x2_0000), (0x14, u32::MAX, 0), (0x18, 0x1001, 0x1000)] {
            put(&mut b, p * 8, size);
            put(&mut b, p * 8 + 4, align);
        }
        let c = context_buffers(&b).unwrap();
        assert_eq!(c.iter().map(|b| b.id).collect::<Vec<_>>(), [0, 2, 5, 10, 11]);
        assert_eq!((c[0].size, c[1].alignment, c[2].alignment, c[4].size), (0x13000 + 0x40000, 0x1000, 0x2_0000, 0x2000));
        assert!(c[2].shared && !c[2].fill && c[3].read_only && !c[0].shared);
        put(&mut b, 0, 0);
        assert_eq!(context_buffers(&b), Err(Error::NotFound));
        let p = Promoted { id: 11, at: 0x1_0000_2000, va: 0x80_0000_1000, size: 0x2000, fill: true };
        let m = promote_params(5, 6, &[Promoted { id: 5, fill: false, ..p }, p]).unwrap();
        assert_eq!((m.len(), rd32(&m, 12), rd32(&m, 16), rd32(&m, 40)), (560, Ok(5), Ok(6), Ok(2)));
        assert_eq!((rd32(&m, 48), rd32(&m, 56), rd32(&m, 60), rd32(&m, 76)), (Ok(0), Ok(0x1000), Ok(0x80), Ok(5)));
        assert_eq!((rd32(&m, 80), rd32(&m, 96), rd32(&m, 104), rd32(&m, 108)), (Ok(0x2000), Ok(0x2000), Ok(4), Ok(1 << 16 | 11)));
        assert!(promote_params(5, 6, &[p; 17]).is_err());
    }

    #[test]
    fn small_answers() {
        let mut b = alloc::vec![0; SHADERS_SIZE];
        put(&mut b, 0, 0b101);
        put(&mut b, 52, 7);
        put(&mut b, 56, 6);
        assert_eq!(shaders(&b), Ok((2, 13)));
        assert_eq!(forget(0x123_4567_8000), [(0xb8_30a0, 0x2345_6782), (0xb8_30a4, 1), (0xb8_30b0, 0x8000_0001)]);
    }

    #[test]
    fn engine_table() {
        let mut b = alloc::vec![0; ENGINES_SIZE];
        put(&mut b, 4, 3);
        b[8] = 1;
        for (i, (kind, list)) in [(1, 0), (9, 0), (11, 4)].into_iter().enumerate() {
            put(&mut b, 12 + i * 100 + 8, kind);
            put(&mut b, 12 + i * 100 + 12, list);
        }
        let (e, more) = engines(&b).unwrap();
        assert_eq!((e.len(), more), (3, true));
        assert_eq!(copy_engine(&e), Some(Engine { kind: 11, runlist: 4 }));
        assert_eq!(copy_engine(&e[..2]), Some(Engine { kind: 9, runlist: 0 }));
        assert_eq!(copy_engine(&e[..1]), None);
        assert_eq!(graphics_copy_engine(&e), Some(Engine { kind: 9, runlist: 0 }));
        assert_eq!(graphics_copy_engine(&e[1..]), None);
        put(&mut b, 4, 33);
        assert!(engines(&b).is_err());
    }
}
