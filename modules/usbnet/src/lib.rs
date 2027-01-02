//! USB Ethernet adapters of the communications class as a loadable
//! module, `USBNET.KMD` (docs/MODULES.md): the Ethernet Control Model
//! (CDC ECM, one frame per bulk transfer) and the Network Control Model
//! (CDC NCM, frames packed into NTB16 transfer blocks).
//!
//! The kernel's xHCI driver enumerates the device and offers it to this
//! module's USB driver (DDK 2.1). `probe` finds the function
//! (communications interface with its union and Ethernet functional
//! descriptors, the data interface's alternate setting with the bulk
//! endpoints) and claims its endpoints; `attach`, on the kernel's "usb
//! drivers" thread, reads the MAC address string, sets NCM's receive
//! block size, selects the data interface's alternate setting and the
//! packet filter, starts the endpoints and hands a NIC to the network
//! layer. This module frames what the network stack sends and unpacks
//! what arrives. Link state comes from the NETWORK_CONNECTION
//! notifications; until the first, the link is up.
//!
//! References: USB CDC 1.2 (ECM 1.2, NCM 1.0 specifications) and, for
//! what real devices expect, Linux's cdc_ether and cdc_ncm.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use rs2_ddk::mutex::Mutex;
use rs2_ddk::net::{self, Nic};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::usb::{self, Device, Driver, Event, Setup};
use rs2_ddk::{log, UsbClaim, UsbDeviceInfo};

rs2_ddk::module! {
    name: "USB Ethernet",
    init: init,
    exit: exit,
}

// Descriptors.
const DESC_CONFIG: u8 = 2;
const DESC_STRING: u8 = 3;
const DESC_INTERFACE: u8 = 4;
const DESC_ENDPOINT: u8 = 5;
const DESC_CS_INTERFACE: u8 = 0x24;
const CDC_UNION: u8 = 0x06;
const CDC_ETHERNET: u8 = 0x0f;
// Classes.
const CLASS_CDC: u8 = 2;
const CLASS_CDC_DATA: u8 = 0x0a;
const CDC_ECM: u8 = 0x06;
const CDC_NCM: u8 = 0x0d;
const EP_BULK: u8 = 2;
const EP_INTERRUPT: u8 = 3;
// Requests.
const GET_DESCRIPTOR: u8 = 6;
const SET_INTERFACE: u8 = 11;
const CDC_SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
const NCM_GET_NTB_PARAMETERS: u8 = 0x80;
const NCM_SET_NTB_INPUT_SIZE: u8 = 0x86;
/// Directed, broadcast and all multicast.
const CDC_FILTER_DEFAULT: u16 = 0x02 | 0x04 | 0x08;

const CONTROL_TIMEOUT_MS: u64 = 1000;
/// Receive transfers: a frame, or an NCM block of up to 16 KB.
const RX_MAX: usize = 16384;
/// Transmit transfers: one page.
const TX_MAX: usize = 4096;

const NTH16_SIG: u32 = u32::from_le_bytes(*b"NCMH");
const NDP16_SIG: u32 = u32::from_le_bytes(*b"NCM0");
/// NDP16 with CRC-32 appended to each datagram (the CRC is not checked).
const NDP16_CRC_SIG: u32 = u32::from_le_bytes(*b"NCM1");
const NTH16_LEN: usize = 12;
/// NDP16 header and room for one datagram and the terminating entry.
const NDP16_LEN: usize = 8 + 2 * 4;

/// An endpoint descriptor.
#[derive(Clone, Copy, Debug, Default)]
struct Endpoint {
    address: u8,
    attributes: u8,
    max_packet: u16,
}

impl Endpoint {
    fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }

    fn find(eps: &[Endpoint], kind: u8, is_in: bool) -> Option<Endpoint> {
        eps.iter().copied().find(|e| e.attributes & 3 == kind && e.is_in() == is_in)
    }
}

/// An interface (one alternate setting) with what we use of it.
#[derive(Clone, Debug, Default)]
struct Interface {
    number: u8,
    alt: u8,
    class: u8,
    subclass: u8,
    endpoints: Vec<Endpoint>,
    /// The first subordinate interface of its union descriptor.
    cdc_union: Option<u8>,
    /// The string index of the MAC address (iMACAddress).
    cdc_mac: u8,
}

/// All interfaces with their endpoints (thread context: allocates).
fn parse(d: &[u8]) -> Vec<Interface> {
    let mut out: Vec<Interface> = Vec::new();
    if d.len() < 9 || d[1] != DESC_CONFIG {
        return out;
    }
    let mut off = 0;
    while off + 2 <= d.len() {
        let len = d[off] as usize;
        if len < 2 || off + len > d.len() {
            break;
        }
        let x = &d[off..off + len];
        match x[1] {
            DESC_INTERFACE if len >= 9 => out.push(Interface { number: x[2], alt: x[3], class: x[5], subclass: x[6], ..Default::default() }),
            DESC_CS_INTERFACE if len >= 4 => {
                if let Some(i) = out.last_mut() {
                    match x[2] {
                        CDC_UNION if len >= 5 => i.cdc_union = Some(x[4]),
                        CDC_ETHERNET => i.cdc_mac = x[3],
                        _ => {}
                    }
                }
            }
            DESC_ENDPOINT if len >= 7 => {
                if let Some(i) = out.last_mut() {
                    i.endpoints.push(Endpoint { address: x[2], attributes: x[3], max_packet: u16::from_le_bytes([x[4], x[5]]) & 0x7ff });
                }
            }
            _ => {}
        }
        off += len;
    }
    out
}

/// A CDC Ethernet function (ECM or NCM): its communications interface
/// and the alternate setting of its data interface with bulk endpoints.
#[derive(Clone, Copy, Debug)]
struct CdcEther {
    ncm: bool,
    comm: u8,
    data: u8,
    alt: u8,
    mac_string: u8,
    ep_out: Endpoint,
}

/// The first CDC ECM or NCM function of a configuration.
fn cdc_ether(ifaces: &[Interface]) -> Option<CdcEther> {
    for c in ifaces.iter().filter(|f| f.alt == 0 && f.class == CLASS_CDC && matches!(f.subclass, CDC_ECM | CDC_NCM)) {
        let data = c.cdc_union.unwrap_or(c.number + 1);
        let found = ifaces.iter().filter(|f| f.number == data && f.class == CLASS_CDC_DATA).find_map(|f| {
            Endpoint::find(&f.endpoints, EP_BULK, true)?;
            let ep_out = Endpoint::find(&f.endpoints, EP_BULK, false)?;
            Some((f.alt, ep_out))
        });
        if let Some((alt, ep_out)) = found {
            return Some(CdcEther {
                ncm: c.subclass == CDC_NCM,
                comm: c.number,
                data,
                alt,
                mac_string: c.cdc_mac,
                ep_out,
            });
        }
    }
    None
}

/// A MAC address from a string descriptor of 12 hex digits (UTF-16).
fn parse_mac_string(d: &[u8]) -> Option<[u8; 6]> {
    if d.len() < 2 + 24 || d[1] != DESC_STRING || (d[0] as usize) < 2 + 24 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (n, c) in d[2..2 + 24].chunks(2).enumerate() {
        let v = (c[1] == 0).then(|| (c[0] as char).to_digit(16)).flatten()? as u8;
        mac[n / 2] |= if n % 2 == 0 { v << 4 } else { v };
    }
    (mac != [0; 6]).then_some(mac)
}

/// What an NCM function's GET_NTB_PARAMETERS says (the parts we use).
#[derive(Clone, Copy, Debug, Default)]
struct NtbParams {
    in_max: u32,
    out_max: u32,
    out_divisor: u16,
    out_remainder: u16,
    out_align: u16,
}

fn parse_ntb_params(d: &[u8]) -> Option<NtbParams> {
    if d.len() < 28 || u16::from_le_bytes([d[0], d[1]]) < 28 {
        return None;
    }
    let w = |o: usize| u16::from_le_bytes([d[o], d[o + 1]]);
    let dw = |o: usize| u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
    Some(NtbParams { in_max: dw(4), out_max: dw(16), out_divisor: w(20), out_remainder: w(22), out_align: w(24) })
}

/// Build an NTB16 holding `frame` in `buf`; returns its length (0 if it
/// does not fit).
fn ntb16(buf: &mut [u8], frame: &[u8], p: &NtbParams, seq: u16, mps: usize) -> usize {
    let align = (p.out_align as usize).clamp(4, 64).next_power_of_two();
    let div = (p.out_divisor as usize).clamp(1, 512);
    let rem = p.out_remainder as usize % div;
    let ndp = NTH16_LEN.next_multiple_of(align);
    let mut dg = ndp + NDP16_LEN;
    // The datagram where (offset % divisor) == remainder.
    dg += (rem + div - dg % div) % div;
    let mut block = dg + frame.len();
    // A block of whole packets would need a zero-length packet to end.
    if mps > 0 && block % mps == 0 {
        block += 1;
    }
    let max = if p.out_max >= 2048 { p.out_max as usize } else { 2048 };
    if block > buf.len() || block > max {
        return 0;
    }
    buf[..dg].fill(0);
    buf[dg..dg + frame.len()].copy_from_slice(frame);
    buf[dg + frame.len()..block].fill(0);
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    buf[0..4].copy_from_slice(&NTH16_SIG.to_le_bytes());
    w16(buf, 4, NTH16_LEN as u16);
    w16(buf, 6, seq);
    w16(buf, 8, block as u16);
    w16(buf, 10, ndp as u16);
    buf[ndp..ndp + 4].copy_from_slice(&NDP16_SIG.to_le_bytes());
    w16(buf, ndp + 4, NDP16_LEN as u16);
    w16(buf, ndp + 6, 0);
    w16(buf, ndp + 8, dg as u16);
    w16(buf, ndp + 10, frame.len() as u16);
    block
}

/// Call `f` with each datagram of an NTB16; returns how many there were.
fn parse_ntb16(b: &[u8], f: &mut dyn FnMut(&[u8])) -> usize {
    let r16 = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let r32 = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    if r32(0) != Some(NTH16_SIG) || r16(4) != Some(NTH16_LEN) {
        return 0;
    }
    let block = r16(8).unwrap_or(0).min(b.len());
    let b = &b[..block];
    let mut ndp = r16(10).unwrap_or(0);
    let mut count = 0;
    // NDPs chain; a bounded walk guards against loops.
    for _ in 0..16 {
        if ndp < NTH16_LEN || ndp % 4 != 0 {
            break;
        }
        let sig = r32(ndp);
        let crc = sig == Some(NDP16_CRC_SIG);
        if sig != Some(NDP16_SIG) && !crc {
            break;
        }
        let Some(len) = r16(ndp + 4) else { break };
        let end = (ndp + len).min(b.len());
        let mut e = ndp + 8;
        while e + 4 <= end {
            let (Some(off), Some(n)) = (r16(e), r16(e + 2)) else { break };
            if off == 0 || n == 0 {
                break;
            }
            let n = if crc { n.saturating_sub(4) } else { n };
            if let Some(dg) = b.get(off..off + n) {
                f(dg);
                count += 1;
            }
            e += 4;
        }
        ndp = r16(ndp + 6).unwrap_or(0);
        if ndp == 0 {
            break;
        }
    }
    count
}

/// An adapter, as the network layer and the USB events reach it.
struct UsbNic {
    dev: Device,
    mac: [u8; 6],
    /// NCM: the transfer block parameters (None: ECM).
    ntb: Option<NtbParams>,
    /// The bulk-OUT endpoint's packet size.
    mps: usize,
    seq: AtomicU16,
    name: String,
    /// Attached and not removed.
    alive: AtomicBool,
    /// Link up: true until a NETWORK_CONNECTION notification says not.
    link: AtomicBool,
    /// Received transfers wait.
    rx: AtomicBool,
    tx_buf: Mutex<Vec<u8>>,
    rx_buf: Mutex<Vec<u8>>,
}

/// The adapters attached (the USB events find theirs here).
static NICS: SpinLock<Vec<Arc<UsbNic>>> = SpinLock::new(Vec::new());
static COUNT: AtomicU32 = AtomicU32::new(0);

fn nic_of(dev: Device) -> Option<Arc<UsbNic>> {
    NICS.lock().iter().find(|n| n.dev == dev).cloned()
}

impl Nic for UsbNic {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.alive.load(Ordering::Acquire) && self.link.load(Ordering::Acquire)
    }

    fn mtu(&self) -> usize {
        1500
    }

    fn send(&self, frame: &[u8]) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        let mut buf = self.tx_buf.lock();
        let len = match &self.ntb {
            None => {
                let mut len = frame.len().min(buf.len() - 1);
                buf[..len].copy_from_slice(&frame[..len]);
                // As Linux: a padding byte rather than a zero-length
                // packet ends a transfer of whole packets.
                if self.mps > 0 && len % self.mps == 0 {
                    buf[len] = 0;
                    len += 1;
                }
                len
            }
            Some(p) => {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                ntb16(&mut buf, frame, p, seq, self.mps)
            }
        };
        len > 0 && self.dev.send(&buf[..len])
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        // Cleared first: a transfer arriving meanwhile sets it again.
        self.rx.store(false, Ordering::Release);
        let mut buf = self.rx_buf.lock();
        let mut count = 0;
        while let Some(n) = self.dev.recv(&mut buf) {
            let t = &buf[..n];
            if self.ntb.is_some() {
                count += parse_ntb16(t, f);
            } else if t.len() >= 14 {
                f(t);
                count += 1;
            }
        }
        count
    }

    fn rx_pending(&self) -> bool {
        self.rx.load(Ordering::Acquire)
    }

    fn interrupt_driven(&self) -> bool {
        // Completions reach `event`, which kicks the network thread.
        true
    }

    fn gone(&self) -> bool {
        !self.alive.load(Ordering::Acquire)
    }
}

/// A control request; `data` holds `length` bytes.
fn request(dev: Device, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<usize, usb::Error> {
    let s = Setup { request_type, request, value, index, length: data.len() as u16 };
    dev.control(s, data, CONTROL_TIMEOUT_MS)
}

struct CdcDriver;

impl Driver for CdcDriver {
    /// The first CDC ECM or NCM function's endpoints, found without
    /// allocating: the notification endpoint of its communications
    /// interface, the bulk pair of the first alternate setting of its data
    /// interface that has one.
    fn probe(&self, _info: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim> {
        let d = config;
        if d.len() < 9 || d[1] != DESC_CONFIG {
            return None;
        }
        // (number, alt, class, subclass) of the interface being read.
        let mut comm_no = None;
        let mut data_no = None;
        let mut notify = 0u8;
        let mut cur: (u8, u8, u8, u8) = (0xff, 0, 0, 0);
        let mut off = 0;
        // The data interface's alternate settings: (alt, bulk-IN, bulk-OUT).
        let mut data_eps: [(u8, u8, u8); 4] = [(0, 0, 0); 4];
        let mut ndata = 0;
        while off + 2 <= d.len() {
            let len = d[off] as usize;
            if len < 2 || off + len > d.len() {
                break;
            }
            let x = &d[off..off + len];
            match x[1] {
                DESC_INTERFACE if len >= 9 => {
                    cur = (x[2], x[3], x[5], x[6]);
                    if comm_no.is_none() && cur.1 == 0 && cur.2 == CLASS_CDC && matches!(cur.3, CDC_ECM | CDC_NCM) {
                        comm_no = Some(cur.0);
                        data_no = Some(cur.0 + 1);
                    }
                    if cur.2 == CLASS_CDC_DATA && Some(cur.0) == data_no && ndata < 4 {
                        data_eps[ndata] = (cur.1, 0, 0);
                        ndata += 1;
                    }
                }
                DESC_CS_INTERFACE if len >= 5 && x[2] == CDC_UNION && Some(cur.0) == comm_no && cur.1 == 0 => data_no = Some(x[4]),
                DESC_ENDPOINT if len >= 7 => {
                    let (addr, kind) = (x[2], x[3] & 3);
                    if Some(cur.0) == comm_no && cur.1 == 0 && kind == EP_INTERRUPT && addr & 0x80 != 0 && notify == 0 {
                        notify = addr;
                    }
                    if cur.2 == CLASS_CDC_DATA && Some(cur.0) == data_no && ndata > 0 && kind == EP_BULK {
                        let e = &mut data_eps[ndata - 1];
                        if addr & 0x80 != 0 && e.1 == 0 {
                            e.1 = addr;
                        } else if addr & 0x80 == 0 && e.2 == 0 {
                            e.2 = addr;
                        }
                    }
                }
                _ => {}
            }
            off += len;
        }
        let &(_, i, o) = data_eps[..ndata].iter().find(|e| e.1 != 0 && e.2 != 0)?;
        Some(UsbClaim { bulk_in: i, bulk_out: o, interrupt_in: notify, _reserved: 0 })
    }

    fn attach(&self, dev: Device, info: &UsbDeviceInfo, config: &[u8]) -> bool {
        let Some(cdc) = cdc_ether(&parse(config)) else { return false };
        let id = alloc::format!("{:04x}:{:04x}", info.vendor, info.product);
        // The MAC address string; else a locally administered one, stable
        // for the device.
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let mut mac = None;
        if cdc.mac_string != 0 {
            let mut b = [0u8; 26];
            match request(dev, 0x80, GET_DESCRIPTOR, (DESC_STRING as u16) << 8 | cdc.mac_string as u16, 0x0409, &mut b) {
                Ok(_) => mac = parse_mac_string(&b),
                Err(usb::Error::Gone) => return false,
                Err(_) => {}
            }
        }
        let mac = mac.unwrap_or_else(|| {
            log!("usbnet: {id}: no MAC address string; using a made-up one");
            let (v, p) = (info.vendor.to_be_bytes(), info.product.to_be_bytes());
            [0x02, v[0], v[1], p[0], p[1], n as u8]
        });
        // NCM: the transfer block parameters, and the receive block size.
        let mut ntb = None;
        let mut rx_size = 2048;
        if cdc.ncm {
            let mut b = [0u8; 28];
            let p = match request(dev, 0xa1, NCM_GET_NTB_PARAMETERS, 0, cdc.comm as u16, &mut b) {
                Ok(_) => parse_ntb_params(&b),
                Err(usb::Error::Gone) => return false,
                Err(_) => None,
            }
            .unwrap_or(NtbParams { in_max: 2048, out_max: 2048, out_divisor: 4, out_remainder: 0, out_align: 4 });
            rx_size = (p.in_max as usize).clamp(2048, RX_MAX);
            ntb = Some(p);
            let mut size = (rx_size as u32).to_le_bytes();
            // Optional: a device that stalls it keeps its own size.
            if request(dev, 0x21, NCM_SET_NTB_INPUT_SIZE, 0, cdc.comm as u16, &mut size) == Err(usb::Error::Gone) {
                return false;
            }
        }
        // The data interface's alternate setting with the bulk endpoints:
        // the device starts moving frames.
        if let Err(e) = request(dev, 0x01, SET_INTERFACE, cdc.alt as u16, cdc.data as u16, &mut []) {
            log!("usbnet: {id}: SET_INTERFACE {} alternate {} failed: {e:?}", cdc.data, cdc.alt);
            return false;
        }
        // Optional too.
        if request(dev, 0x21, CDC_SET_ETHERNET_PACKET_FILTER, CDC_FILTER_DEFAULT, cdc.comm as u16, &mut []) == Err(usb::Error::Gone) {
            return false;
        }
        let nic = Arc::new(UsbNic {
            dev,
            mac,
            ntb,
            mps: cdc.ep_out.max_packet as usize,
            seq: AtomicU16::new(0),
            name: alloc::format!("usb ethernet {id} ({})", if cdc.ncm { "NCM" } else { "ECM" }),
            alive: AtomicBool::new(true),
            link: AtomicBool::new(true),
            rx: AtomicBool::new(false),
            tx_buf: Mutex::new(alloc::vec![0u8; TX_MAX]),
            rx_buf: Mutex::new(alloc::vec![0u8; RX_MAX]),
        });
        NICS.lock().push(nic.clone());
        if !dev.start(rx_size) {
            NICS.lock().retain(|x| !Arc::ptr_eq(x, &nic));
            return false;
        }
        let m = mac;
        log!(
            "usbnet: USB Ethernet ({}) {id}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            if cdc.ncm { "NCM" } else { "ECM" },
            m[0],
            m[1],
            m[2],
            m[3],
            m[4],
            m[5]
        );
        if !net::register(nic.clone()) {
            NICS.lock().retain(|x| !Arc::ptr_eq(x, &nic));
            return false;
        }
        true
    }

    fn event(&self, dev: Device, ev: Event<'_>) {
        let Some(nic) = nic_of(dev) else { return };
        match ev {
            Event::Received => {
                nic.rx.store(true, Ordering::Release);
                net::kick();
            }
            // NETWORK_CONNECTION: wValue 1 = connected.
            Event::Interrupt(b) => {
                if b.len() >= 8 && b[0] == 0xa1 && b[1] == 0x00 {
                    let up = b[2] != 0;
                    if nic.link.swap(up, Ordering::AcqRel) != up {
                        net::kick();
                    }
                }
            }
            // (No stream is started.)
            Event::Stream => {}
            Event::Gone => {
                nic.alive.store(false, Ordering::Release);
                NICS.lock().retain(|x| x.dev != dev);
                net::kick();
            }
        }
    }
}

fn init(_args: &str) -> bool {
    usb::register(CdcDriver)
}

/// Unloading: the adapters stop (the kernel drops their NICs and
/// deconfigures the devices).
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *NICS.lock());
    for n in all {
        n.alive.store(false, Ordering::Release);
    }
}
