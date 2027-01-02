//! What the kernel (`kernel/src/drvproc.rs`) and DRVHOST.EXE
//! (`userland64/drvhost`) say to each other: a module that runs in a
//! process of its own (docs/DRIVER-PROCESSES.md). Modules never see this.
//!
//! The two are built together, so there is one [`VERSION`] and no
//! compatibility: a DRVHOST of another version is refused.
//!
//! The kernel's calls are RS2API ordinals [`ORD_ATTACH`] and following.
//! They fail with ERROR_ACCESS_DENIED (5) in any process the kernel did not
//! start as a driver.

use crate::PciMatch;

pub const VERSION: u32 = 7;

/// (version, exports, count, info, sizeof info): the first call. `exports`
/// are the addresses of DRVHOST's `ddk_*` functions in the order of
/// [`crate::EXPORT_NAMES`]. The kernel puts the module into the process
/// and fills in [`Info`].
pub const ORD_ATTACH: u16 = 810;
/// (code, facts): the module's init returned `code`; [`Facts`] about it.
pub const ORD_READY: u16 = 811;
/// (reply, data, request, buf, cap): answer the request served last
/// (`reply` null: none) with [`Reply`] and its data, then wait for the next
/// [`Request`], whose data goes to `buf`. [`MORE_DATA`]: it has more than
/// `cap` bytes (`request.input` says how many) and still waits.
pub const ORD_SERVE: u16 = 812;
/// (text, len, whose): [`LOG_WLAN`]: a line without its end, for WIFI STATUS
/// too.
pub const ORD_LOG: u16 = 813;
/// (text, len): log it and end the process.
pub const ORD_PANIC: u16 = 814;
/// (bytes, limit, out): `out[0]` the physical address, `out[1]` where.
pub const ORD_DMA_ALLOC: u16 = 815;
/// (address in the process)
pub const ORD_DMA_FREE: u16 = 816;
/// (phys, size, out): `out[0]` the address of `phys`.
pub const ORD_MMIO_MAP: u16 = 817;
/// ([`bdf`], offset, out u32)
pub const ORD_PCI_READ: u16 = 818;
/// ([`bdf`], offset, value)
pub const ORD_PCI_WRITE: u16 = 819;
/// ([`bdf`], want, out `[u32; 3]`): the interrupt's id for [`ORD_IRQ_WAIT`],
/// its kind and its number ([`crate::IrqInfo`]).
pub const ORD_IRQ_SETUP: u16 = 820;
/// (id, kick): the interrupt before has been handled; wait for the next.
/// `kick` not 0: it brought frames. The calling thread takes them into the
/// network stack first, and if there is something to send then it returns
/// [`IRQ_SEND`] at once: send it and call again with `kick` 0.
pub const ORD_IRQ_WAIT: u16 = 821;
/// (class, object, name, name length): an object of the module's.
pub const ORD_REGISTER: u16 = 822;
/// (out `[u64; 3]`): milliseconds since boot, free pages, whether there is a
/// sound device.
pub const ORD_QUERY: u16 = 823;

/// (object, [`NetInfo`]): a network adapter. The kernel fills in `id` and
/// `rings`.
pub const ORD_NET_REGISTER: u16 = 824;
/// (id, head, ms): the frames up to `head` are seen to; wait for more, for
/// [`ORD_NET_KICK`], or `ms` milliseconds. [`NET_FRAMES`] or [`NET_KICKED`]
/// (the time being up is that too), or an error: it is not registered any
/// more.
pub const ORD_NET_WAIT: u16 = 825;
/// (whom): wake the kernel's network thread ([`KICK_KERNEL`]) or those that
/// wait in [`ORD_NET_WAIT`] ([`KICK_DRIVER`]), or its WiFi thread
/// ([`KICK_WLAN`]).
pub const ORD_NET_KICK: u16 = 826;

/// (object, kinds, out u32): an input device (`INPUT_*`, and [`INPUT_AUX`]
/// if it signals through the PS/2 mouse port); its number for
/// [`ORD_INPUT_EVENT`].
pub const ORD_INPUT_REGISTER: u16 = 827;
/// (device, [`InputEvent`])
pub const ORD_INPUT_EVENT: u16 = 828;

/// (level, out u32): an ISA interrupt, one of those the kernel gives this
/// module; its id for [`ORD_IRQ_WAIT`].
pub const ORD_ISA_IRQ: u16 = 829;
/// (hid, its length, index, [`crate::AcpiDevice`]): as
/// [`crate::sig::ddk_acpi_device`].
pub const ORD_ACPI_DEVICE: u16 = 830;

/// (object, kick, [`UsbEvent`], buf, cap): what happened on the USB devices
/// of the driver `object`, in order, its data (cut to `cap`) in `buf`.
/// Waits; `kick` is [`ORD_IRQ_WAIT`]'s, and so is [`IRQ_SEND`].
pub const ORD_USB_WAIT: u16 = 831;
/// (dev, setup, data, ms, out i32): as [`crate::sig::ddk_usb_control`].
pub const ORD_USB_CONTROL: u16 = 832;
/// (dev, rx size)
pub const ORD_USB_START: u16 = 833;
/// (dev, data, len)
pub const ORD_USB_SEND: u16 = 834;
/// (dev, buf, cap, out u32): the length of the oldest received transfer.
/// An error: there is none.
pub const ORD_USB_RECV: u16 = 835;
/// (id): a network adapter that was removed. Its rings go.
pub const ORD_NET_DROP: u16 = 836;

/// ([`SoundInfo`]): the sound output, and input. An error: there is
/// another device's.
pub const ORD_SOUND_REGISTER: u16 = 837;
/// ([`SoundReport`], [`SoundWanted`], ms): how far the device is, then what
/// it is to do. Returns at once if that differs from what the report says it
/// does, and after `ms` milliseconds at the latest. An error: it is not
/// registered any more.
pub const ORD_SOUND_WAIT: u16 = 838;
/// (object, [`WlanInfo`]): a WiFi chip.
pub const ORD_WLAN_REGISTER: u16 = 839;
/// (object, buf, cap, out u32): the frames fetched before are with the
/// chip; wait for more to send. Each has its length (a u32) before it. An
/// error: it is not registered any more.
pub const ORD_WLAN_WAIT: u16 = 840;

/// ([`DisplayWork`] not done, [`DisplayWork`], ms): give back the rectangles
/// the driver could not show, then wait until the screen changed or the
/// pointer moved. After `ms` milliseconds the pointer is told again. An
/// error: the display is not registered any more.
pub const ORD_DISPLAY_WAIT: u16 = 841;
/// (what, [`crate::Framebuffer`], width, height): `DISPLAY_*`. An error: no.
pub const ORD_DISPLAY_CALL: u16 = 842;

/// (dev, [`crate::UsbStream`] or null, out i32): as
/// [`crate::sig::ddk_usb_stream_start`]; null is
/// [`crate::sig::ddk_usb_stream_stop`].
pub const ORD_USB_STREAM: u16 = 843;
/// (dev, buf, cap, lens, max, out i32): as
/// [`crate::sig::ddk_usb_stream_recv`].
pub const ORD_USB_STREAM_RECV: u16 = 844;

pub const ORD_LAST: u16 = ORD_USB_STREAM_RECV;

/// [`ORD_DISPLAY_CALL`]: what the screens draw into (out).
pub const DISPLAY_QUERY: u32 = 0;
/// The adapter shows this now (`ddk_display_framebuffer`).
pub const DISPLAY_SHOWS: u32 = 1;
/// Change to width and height, as the display settings do.
pub const DISPLAY_MODE: u32 = 2;
/// The host changed the display's preferred size.
pub const DISPLAY_HOST_SIZE: u32 = 3;

/// Rectangles in a [`DisplayWork`].
pub const DISPLAY_RECTS: usize = 16;

/// What a display driver is to do.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DisplayWork {
    pub count: u32,
    /// `CURSOR_*`.
    pub cursor: u32,
    pub x: u32,
    pub y: u32,
    /// x, y, width, height: what changed.
    pub rects: [[u32; 4]; DISPLAY_RECTS],
}

/// There is a pointer: it belongs at (x, y).
pub const CURSOR_SET: u32 = 1;
pub const CURSOR_VISIBLE: u32 = 2;
/// It is not where it was, or may not be.
pub const CURSOR_NEW: u32 = 4;

/// The rings are of [`crate::AUDIO_RING_FRAMES`] in the driver's DMA memory,
/// where the kernel's mixer writes and reads them itself.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SoundInfo {
    /// Where the rings are in the process. No input: 0.
    pub out_ring: u64,
    pub in_ring: u64,
    pub out_rate: u32,
    pub in_rate: u32,
    /// `AUDIO_SOURCE_*`: those it has, and the one it records from.
    pub sources: u32,
    pub source: u32,
}

/// What the output, or the input, is to do and does: a number that is odd
/// while it runs. Another odd one: start again from frame 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundWanted {
    pub out: u32,
    pub inp: u32,
    /// Another one: record from `source`.
    pub source_turn: u32,
    pub source: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SoundReport {
    pub does: SoundWanted,
    /// The frames the hardware plays and records next.
    pub out_position: u32,
    pub in_position: u32,
}

/// How often a running device's position is reported, in ms.
pub const SOUND_MS: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WlanInfo {
    pub name: [u8; 64],
    pub name_len: u32,
    /// `WLAN_CAP_*`.
    pub caps: u32,
}

/// A network ([`crate::WlanBss`]); its elements follow.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BssHead {
    pub bssid: [u8; 6],
    pub channel: u8,
    pub rssi: i8,
    pub capability: u16,
    pub beacon_interval: u16,
    pub ies_len: u32,
}

/// A key ([`crate::WlanKey`]); its bytes follow.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyHead {
    pub peer: [u8; 6],
    pub pairwise: u8,
    pub first: u8,
    pub index: u8,
    pub _reserved: [u8; 7],
    pub rsc: u64,
}

/// An event of a WiFi chip's (`WLAN_EVENT_*`); its data follows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EventHead {
    pub kind: u32,
    pub detail: u32,
    pub len: u32,
}

/// Take a structure off the front of `b`.
pub fn take<T: Plain>(b: &mut &[u8]) -> Option<T> {
    let (head, rest) = b.split_at_checked(size_of::<T>())?;
    let mut v = zeroed();
    bytes_of_mut(&mut v).copy_from_slice(head);
    *b = rest;
    Some(v)
}

/// Take `n` bytes off the front of `b`.
pub fn take_bytes<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

/// What [`ORD_USB_WAIT`] tells.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct UsbEvent {
    pub dev: u64,
    /// `USB_EVENT_*`.
    pub kind: u32,
    /// Bytes of data.
    pub len: u32,
}

pub const INPUT_AUX: u32 = 0x8000_0000;

/// What an input device tells: the arguments of the DDK's call for it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InputEvent {
    /// `EVENT_*`.
    pub what: u32,
    pub args: [u32; 6],
}

/// Scan code, E0-prefixed.
pub const EVENT_KEY: u32 = 1;
/// Buttons, dx, dy.
pub const EVENT_POINTER: u32 = 2;
/// Buttons, x, y, largest x, largest y.
pub const EVENT_POINTER_ABS: u32 = 3;
/// Up, right.
pub const EVENT_WHEEL: u32 = 4;
/// Contact, x, y, largest x, largest y, pressure.
pub const EVENT_TOUCH: u32 = 5;
/// Screen << 8 | buttons, x, y, max_x, max_y.
pub const EVENT_POINTER_SCREEN: u32 = 6;

pub const IRQ_SEND: u32 = 1;
pub const NET_FRAMES: u32 = 0;
pub const NET_KICKED: u32 = 1;
pub const KICK_KERNEL: u32 = 0;
pub const KICK_DRIVER: u32 = 1;
pub const KICK_WLAN: u32 = 2;
pub const LOG_WLAN: u32 = 1;

/// ERROR_MORE_DATA.
pub const MORE_DATA: u32 = 234;

/// Bus, device and function in one word.
pub const fn bdf(bus: u8, dev: u8, func: u8) -> u32 {
    (bus as u32) << 16 | (dev as u32) << 8 | func as u32
}

/// [`ORD_REGISTER`]: a character device.
pub const CLASS_CHAR: u32 = 1;
/// [`ORD_REGISTER`]: an entropy source.
pub const CLASS_ENTROPY: u32 = 2;
/// [`ORD_REGISTER`]: the parallel ports' driver.
pub const CLASS_PARPORT: u32 = 3;
/// [`ORD_REGISTER`]: a USB driver.
pub const CLASS_USB: u32 = 4;
/// [`ORD_REGISTER`]: a display adapter; `len` has `DISPLAY_HAS_*`.
pub const CLASS_DISPLAY: u32 = 5;
/// It is to be told what changed on the screen, and has a pointer.
pub const DISPLAY_HAS_UPDATE: usize = 1;
pub const DISPLAY_HAS_CURSOR: usize = 2;

pub const ARGS_MAX: usize = 1024;
pub const CMDLINE_MAX: usize = 2048;

/// What [`ORD_ATTACH`] tells DRVHOST.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Info {
    /// The module's `rs2_module`, in the process.
    pub module: u64,
    pub image: u64,
    pub image_size: u64,
    pub tsc_per_ms: u64,
    pub args_len: u32,
    /// The whole length (`cmdline` may hold less of it).
    pub cmdline_len: u32,
    pub args: [u8; ARGS_MAX],
    pub cmdline: [u8; CMDLINE_MAX],
}

pub const PCI_MAX: usize = 64;

/// What DRVHOST tells the kernel about the module ([`ORD_READY`]).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Facts {
    pub name: [u8; 64],
    pub name_len: u32,
    pub pci_count: u32,
    /// It has an `exit` entry.
    pub can_exit: u32,
    pub _reserved: u32,
    pub pci: [PciMatch; PCI_MAX],
}

/// Something the kernel asks of the module.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Request {
    pub id: u64,
    /// The object it is for ([`ORD_REGISTER`]).
    pub object: u64,
    pub args: [u64; 4],
    /// `OP_*`.
    pub op: u32,
    /// Bytes of data that come with it.
    pub input: u32,
    /// Bytes of data the reply may have.
    pub output: u32,
    pub _reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Reply {
    pub id: u64,
    pub vals: [u64; 2],
    pub status: u32,
    /// Bytes of data that come with it.
    pub output: u32,
}

/// Data: a [`crate::PciDevice`]. Status: what `probe` returned.
pub const OP_PROBE: u32 = 1;
/// The module is being unloaded: `exit`, end its threads, `cleanup`.
pub const OP_EXIT: u32 = 2;
/// Nobody waits for the request with the number in argument 0 any more: the
/// thread that asked ends. (Nor for this one.)
pub const OP_CANCEL: u32 = 3;
pub const OP_CHAR_OPEN: u32 = 16;
/// Arguments: category, function, bytes of parameters, bytes of data (the
/// request's data is both). Reply: how many of each come back, and those.
pub const OP_CHAR_IOCTL: u32 = 17;
/// Argument: how many bytes.
pub const OP_CHAR_READ: u32 = 18;
/// Reply: how many bytes it took.
pub const OP_CHAR_WRITE: u32 = 19;
pub const OP_CHAR_CANCEL: u32 = 20;
/// Data: random bytes, at most the request's `output`.
pub const OP_ENTROPY_FILL: u32 = 32;
// These three nobody waits for, and one that is still queued stands for
// those that follow it.
/// Argument: the lock keys (`InputOps::set_leds`).
pub const OP_INPUT_LEDS: u32 = 48;
/// `InputOps::aux_ready`.
pub const OP_INPUT_AUX_READY: u32 = 49;
/// `InputOps::aux_interrupt`. Status: what it returned.
pub const OP_INPUT_AUX: u32 = 50;
// The parallel ports (`ParportOps`). Argument 0 is the port.
/// Status: whether there is one. Data: [`crate::ParportInfo`].
pub const OP_PARPORT_INFO: u32 = 64;
/// Arguments: `comm`, `xfer` and `infinite` in a byte each, and the timeout.
/// Reply: how many bytes were sent.
pub const OP_PARPORT_WRITE: u32 = 65;
pub const OP_PARPORT_INIT: u32 = 66;
/// Data: the device ID.
pub const OP_PARPORT_ID: u32 = 67;
/// Status: the status register.
pub const OP_PARPORT_STATUS: u32 = 68;
pub const OP_PARPORT_RESET: u32 = 69;
/// Reply: both counters.
pub const OP_PARPORT_COUNTERS: u32 = 70;
/// Data: [`crate::UsbDeviceInfo`] and the configuration. Status: whether to
/// drive it. Data back: [`crate::UsbClaim`].
pub const OP_USB_PROBE: u32 = 80;
/// The same data; argument 0 is the device. Status: whether it was taken.
pub const OP_USB_ATTACH: u32 = 81;
// The display (`DisplayOps`).
/// Data: the modes, width and height (a u32 each).
pub const OP_DISPLAY_MODES: u32 = 96;
/// Arguments: width, height. Status: whether it did. Data:
/// [`crate::Framebuffer`].
pub const OP_DISPLAY_SET_MODE: u32 = 97;
/// Status: whether there is one. Reply: address and size.
pub const OP_DISPLAY_PM_AREA: u32 = 98;
/// Status: whether it has one. Reply: width and height.
pub const OP_DISPLAY_PREFERRED: u32 = 99;
/// Arguments: width, height, hot spot; data: the pixels. Status: whether it
/// is the pointer now.
pub const OP_DISPLAY_CURSOR: u32 = 100;
// WiFi (`WlanOps`). Where the module gives a [`crate::WlanResult`], the
// data begins with it.
/// Reply: the station address. Data: a line about the chip.
pub const OP_WLAN_START: u32 = 112;
/// Data: the SSID; back: a [`BssHead`] and its elements for each network.
pub const OP_WLAN_SCAN: u32 = 113;
/// Data back: the lines.
pub const OP_WLAN_DIAGNOSTICS: u32 = 114;
/// Data: [`BssHead`], its elements, and the RSN element if argument 0 is not
/// 0. Reply: the association ID.
pub const OP_WLAN_CONNECT: u32 = 115;
pub const OP_WLAN_DISCONNECT: u32 = 116;
/// Argument: on or off.
pub const OP_WLAN_POWER_SAVE: u32 = 117;
/// Data: [`KeyHead`] and the key.
pub const OP_WLAN_SET_KEY: u32 = 118;
/// Argument: ms.
pub const OP_WLAN_FLUSH: u32 = 119;
/// Data back: an [`EventHead`] and its data for each event. Status: whether
/// there are more.
pub const OP_WLAN_POLL: u32 = 120;

/// A network adapter, as [`ORD_NET_REGISTER`] tells of it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetInfo {
    pub name: [u8; 64],
    pub name_len: u32,
    pub mtu: u32,
    pub mac: [u8; 6],
    pub link: u8,
    pub _reserved: u8,
    /// Its number for [`ORD_NET_WAIT`].
    pub id: u32,
    pub _reserved2: u32,
    /// Where its rings are in the process ([`ring`]).
    pub rings: u64,
}

/// The memory a driver process and the kernel share for an adapter's
/// frames: a page of words, then the slots of the two rings. Each ring has
/// one writer of frames and one reader; the writer counts them in its head,
/// the reader those it is done with in its tail (both wrap at 2^32). Each
/// keeps its own count to itself and only publishes it, so what the other
/// side writes here can lose frames and nothing else.
pub mod ring {
    /// Frames a ring holds.
    pub const SLOTS: u32 = 256;
    pub const SLOT: usize = 2048;
    /// A slot starts with the frame's length (a u32).
    pub const DATA: usize = 8;
    pub const FRAME_MAX: usize = SLOT - DATA;

    // The words, each in a cache line of its own.
    /// To send: the kernel's.
    pub const TX_HEAD: usize = 0;
    /// The driver's.
    pub const TX_TAIL: usize = 64;
    /// Received: the driver's.
    pub const RX_HEAD: usize = 128;
    /// The kernel's.
    pub const RX_TAIL: usize = 192;
    /// The driver found the ring full: whoever empties it clears this and
    /// wakes the driver.
    pub const RX_FULL: usize = 256;
    /// The driver's: whether there is a link, and whether the adapter was
    /// removed.
    pub const LINK: usize = 320;
    pub const GONE: usize = 324;

    pub const PAGE: usize = 4096;
    pub const BYTES: usize = PAGE + 2 * SLOTS as usize * SLOT;

    /// Where the slot of frame number `n` is.
    pub const fn tx(n: u32) -> usize {
        PAGE + (n % SLOTS) as usize * SLOT
    }
    pub const fn rx(n: u32) -> usize {
        PAGE + (SLOTS + n % SLOTS) as usize * SLOT
    }
    // (No slot crosses a page: the kernel's pages are not in a row.)
    const _: () = assert!(PAGE % SLOT == 0 && SLOTS.is_power_of_two());
}

/// For copying these structures across the boundary.
///
/// # Safety
/// Plain integers without padding, valid for any bytes.
pub unsafe trait Plain: Copy {}
unsafe impl Plain for Info {}
unsafe impl Plain for Facts {}
unsafe impl Plain for Request {}
unsafe impl Plain for Reply {}
unsafe impl Plain for NetInfo {}
unsafe impl Plain for InputEvent {}
unsafe impl Plain for UsbEvent {}
unsafe impl Plain for crate::AcpiDevice {}
unsafe impl Plain for crate::ParportInfo {}
unsafe impl Plain for crate::UsbDeviceInfo {}
unsafe impl Plain for crate::UsbClaim {}
unsafe impl Plain for crate::UsbStream {}
unsafe impl Plain for crate::Framebuffer {}
unsafe impl Plain for DisplayWork {}
unsafe impl Plain for crate::WlanResult {}
unsafe impl Plain for SoundInfo {}
unsafe impl Plain for SoundWanted {}
unsafe impl Plain for SoundReport {}
unsafe impl Plain for WlanInfo {}
unsafe impl Plain for BssHead {}
unsafe impl Plain for KeyHead {}
unsafe impl Plain for EventHead {}

pub fn bytes_of<T: Plain>(v: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts(v as *const T as *const u8, size_of::<T>()) }
}

pub fn bytes_of_mut<T: Plain>(v: &mut T) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(v as *mut T as *mut u8, size_of::<T>()) }
}

pub fn zeroed<T: Plain>() -> T {
    unsafe { core::mem::zeroed() }
}

const _: () = assert!(size_of::<NetInfo>() == 96);
const _: () = assert!(size_of::<DisplayWork>() == 16 + 16 * DISPLAY_RECTS);
const _: () = assert!(size_of::<SoundInfo>() == 32 && size_of::<SoundReport>() == 24 && size_of::<WlanInfo>() == 72);
const _: () = assert!(size_of::<BssHead>() == 16 && size_of::<KeyHead>() == 24 && size_of::<EventHead>() == 12);
const _: () = assert!(size_of::<Request>() == 64 && size_of::<Reply>() == 32);
const _: () = assert!(size_of::<Facts>() == 80 + 8 * PCI_MAX && size_of::<Info>() == 40 + ARGS_MAX + CMDLINE_MAX);
