//! Intel's "gen3" WiFi chips (AX210, AX211): what goes between the host
//! and the firmware, without the bus. Commands are built and answers,
//! notifications and received frames are taken apart here; the module
//! `modules/iwx` moves them.
//!
//! The chip's firmware scans, encrypts, acknowledges and picks the
//! transmit rates, but the host is the 802.11 station: it sends the
//! authentication and association frames itself ([`auth_frame`],
//! [`assoc_request`]), and turns Ethernet frames into 802.11 data frames
//! and back ([`data_frame`], [`ethernet`]).
//!
//! The reference is the iwx driver of OpenBSD and FreeBSD (`if_iwx.c`,
//! `if_iwxreg.h`; ISC licence, parts of the register file under Intel's
//! BSD licence), with its structures for the command versions of firmware
//! API 77.

use alloc::vec;
use alloc::vec::Vec;

use crate::ie::{self, Bss};

fn le16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |x| u16::from_le_bytes([x[0], x[1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// A command body of fixed size, filled in by field offset.
pub struct Body(pub Vec<u8>);

impl Body {
    pub fn new(n: usize) -> Body {
        Body(vec![0; n])
    }

    pub fn b(mut self, at: usize, v: u8) -> Body {
        self.0[at] = v;
        self
    }

    pub fn h(mut self, at: usize, v: u16) -> Body {
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn w(mut self, at: usize, v: u32) -> Body {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn q(mut self, at: usize, v: u64) -> Body {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn put(mut self, at: usize, v: &[u8]) -> Body {
        self.0[at..at + v.len()].copy_from_slice(v);
        self
    }
}

// ---------------------------------------------------------------------
// The firmware file

const TLV_SEC_RT: u32 = 19;
const TLV_PHY_SKU: u32 = 23;
const TLV_IML: u32 = 52;
const TLV_FW_VERSION: u32 = 36;
const TLV_HW_TYPE: u32 = 58;
const TLV_PNVM_VERSION: u32 = 62;
const TLV_PNVM_SKU: u32 = 64;
const FW_MAGIC: u32 = 0x0a4c_5749;
const FW_HEADER: usize = 88;
/// Between the LMAC's sections and the UMAC's.
const SEP_CPU: u32 = 0xffff_cccc;
/// Between the UMAC's sections and the paging ones.
const SEP_PAGING: u32 = 0xaaaa_bbbb;

/// (type, data) of each entry; stops at the first that does not fit.
fn tlvs(mut b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    core::iter::from_fn(move || {
        if b.len() < 8 {
            return None;
        }
        let (t, n) = (le32(b, 0), le32(b, 4) as usize);
        let d = b.get(8..8usize.checked_add(n)?)?;
        b = b.get(8 + n.next_multiple_of(4)..).unwrap_or(&[]);
        Some((t, d))
    })
}

/// A firmware file taken apart: the sections the chip's own loader
/// fetches, and that loader.
#[derive(Debug)]
pub struct Firmware<'a> {
    pub lmac: Vec<&'a [u8]>,
    pub umac: Vec<&'a [u8]>,
    pub paging: Vec<&'a [u8]>,
    pub iml: &'a [u8],
    pub phy_sku: u32,
    /// Major, minor.
    pub version: (u32, u32),
}

impl<'a> Firmware<'a> {
    pub fn parse(f: &'a [u8]) -> Option<Firmware<'a>> {
        if f.len() < FW_HEADER || le32(f, 0) != 0 || le32(f, 4) != FW_MAGIC {
            return None;
        }
        let mut r = Firmware { lmac: Vec::new(), umac: Vec::new(), paging: Vec::new(), iml: &[], phy_sku: 0, version: (0, 0) };
        let mut part = 0;
        for (t, d) in tlvs(&f[FW_HEADER..]) {
            match t {
                TLV_SEC_RT if d.len() >= 4 => match le32(d, 0) {
                    SEP_CPU => part = 1,
                    SEP_PAGING => part = 2,
                    _ => [&mut r.lmac, &mut r.umac, &mut r.paging][part].push(&d[4..]),
                },
                TLV_IML => r.iml = d,
                TLV_PHY_SKU if d.len() >= 4 => r.phy_sku = le32(d, 0),
                TLV_FW_VERSION if d.len() >= 8 => r.version = (le32(d, 0), le32(d, 4)),
                _ => {}
            }
        }
        let fits = |v: &Vec<&[u8]>| !v.is_empty() && v.len() <= 64;
        (fits(&r.lmac) && fits(&r.umac) && r.paging.len() <= 64 && !r.iml.is_empty()).then_some(r)
    }

    /// Transmit antennas (a mask).
    pub fn tx_ant(&self) -> u32 {
        match self.phy_sku >> 16 & 0xf {
            0 => 3,
            m => m,
        }
    }

    pub fn rx_ant(&self) -> u32 {
        match self.phy_sku >> 20 & 0xf {
            0 => 3,
            m => m,
        }
    }
}

/// The platform data (PNVM) for the chip `sku` with this MAC and radio
/// type: its sections joined, and its version.
pub fn pnvm(f: &[u8], sku: [u32; 3], mac_type: u16, rf_id: u16) -> Option<(Vec<u8>, u32)> {
    let mut here = false;
    let (mut matched, mut data, mut version) = (false, Vec::new(), 0);
    for (t, d) in tlvs(f).chain(core::iter::once((TLV_PNVM_SKU, &[][..]))) {
        match t {
            TLV_PNVM_SKU => {
                if here && matched && !data.is_empty() {
                    return Some((data, version));
                }
                here = d.len() >= 12 && [le32(d, 0), le32(d, 4), le32(d, 8)] == sku;
                matched = false;
                data = Vec::new();
            }
            TLV_PNVM_VERSION if here => version = le32(d, 0),
            TLV_HW_TYPE if here && d.len() >= 4 => matched |= le16(d, 0) == mac_type && le16(d, 2) == rf_id,
            TLV_SEC_RT if here && d.len() > 4 && le32(d, 0) != 0xdddd_eeee => data.extend_from_slice(&d[4..]),
            _ => {}
        }
    }
    None
}

/// The station address from the two registers that hold it.
pub fn mac_address(w0: u32, w1: u32) -> Option<[u8; 6]> {
    let (a, b) = (w0.to_le_bytes(), w1.to_le_bytes());
    let m = [a[3], a[2], a[1], a[0], b[1], b[0]];
    (m[0] & 1 == 0 && m != [0; 6] && m != [0x02, 0xcc, 0xaa, 0xff, 0xee, 0x00]).then_some(m)
}

// ---------------------------------------------------------------------
// Commands and notifications

/// (group, opcode)
pub type Cmd = (u8, u8);

const LONG: u8 = 1;
const SYSTEM: u8 = 2;
const MAC_CONF: u8 = 3;
const PHY_OPS: u8 = 4;
const DATA_PATH: u8 = 5;
const REG_NVM: u8 = 12;

pub const ALIVE: u8 = 0x01;
pub const REPLY_ERROR: u8 = 0x02;
pub const INIT_COMPLETE: u8 = 0x04;
pub const SCAN_COMPLETE: u8 = 0x0f;
pub const TX_DONE: u8 = 0x1c;
pub const MISSED_BEACONS: u8 = 0xa2;
pub const RX_MPDU: u8 = 0xc1;
pub const BAR_RELEASE: u8 = 0xc2;
pub const FRAME_RELEASE: u8 = 0xc3;
pub const BA_NOTIF: u8 = 0xc5;

pub const PNVM_COMPLETE: Cmd = (REG_NVM, 0xfe);
pub const TLC_UPDATE: Cmd = (DATA_PATH, 0xf7);
pub const SESSION_PROTECTION: Cmd = (MAC_CONF, 0xfb);
pub const CT_KILL: Cmd = (PHY_OPS, 0xfe);

pub const PHY_CONTEXT: Cmd = (LONG, 0x08);
pub const SCAN_CFG: Cmd = (LONG, 0x0c);
pub const SCAN_REQ: Cmd = (LONG, 0x0d);
pub const SCAN_ABORT: Cmd = (LONG, 0x0e);
pub const ADD_STA_KEY: Cmd = (LONG, 0x17);
pub const ADD_STA: Cmd = (LONG, 0x18);
pub const REMOVE_STA: Cmd = (LONG, 0x19);
pub const TXPATH_FLUSH: Cmd = (LONG, 0x1e);
pub const MAC_CONTEXT: Cmd = (LONG, 0x28);
pub const BINDING: Cmd = (LONG, 0x2b);
pub const POWER_TABLE: Cmd = (LONG, 0x77);
pub const TX_ANT: Cmd = (LONG, 0x98);
pub const BT_CONFIG: Cmd = (LONG, 0x9b);
pub const MAC_POWER: Cmd = (LONG, 0xa9);
pub const MCC_UPDATE: Cmd = (LONG, 0xc8);
pub const MCAST_FILTER: Cmd = (LONG, 0xd0);
pub const SMART_FIFO: Cmd = (LONG, 0xd1);
pub const BEACON_FILTER: Cmd = (LONG, 0xd2);
pub const LTR_CONFIG: Cmd = (LONG, 0xee);
pub const SOC_CONFIG: Cmd = (SYSTEM, 0x01);
pub const INIT_EXTENDED_CFG: Cmd = (SYSTEM, 0x03);
pub const SESSION_PROTECT: Cmd = (MAC_CONF, 0x05);
pub const TEMP_THRESHOLDS: Cmd = (PHY_OPS, 0x04);
pub const RLC_CONFIG: Cmd = (DATA_PATH, 0x08);
pub const TLC_CONFIG: Cmd = (DATA_PATH, 0x0f);
pub const RX_BAID: Cmd = (DATA_PATH, 0x16);
pub const SCD_QUEUE: Cmd = (DATA_PATH, 0x17);
pub const NVM_COMPLETE: Cmd = (REG_NVM, 0x00);
pub const NVM_GET_INFO: Cmd = (REG_NVM, 0x02);

pub fn command_name(c: Cmd) -> &'static str {
    match c {
        PHY_CONTEXT => "PHY_CONTEXT",
        SCAN_CFG => "SCAN_CFG",
        SCAN_REQ => "SCAN_REQ",
        SCAN_ABORT => "SCAN_ABORT",
        ADD_STA_KEY => "ADD_STA_KEY",
        ADD_STA => "ADD_STA",
        REMOVE_STA => "REMOVE_STA",
        TXPATH_FLUSH => "TXPATH_FLUSH",
        MAC_CONTEXT => "MAC_CONTEXT",
        BINDING => "BINDING",
        POWER_TABLE => "POWER_TABLE",
        TX_ANT => "TX_ANT",
        BT_CONFIG => "BT_CONFIG",
        MAC_POWER => "MAC_POWER",
        MCC_UPDATE => "MCC_UPDATE",
        MCAST_FILTER => "MCAST_FILTER",
        SMART_FIFO => "SMART_FIFO",
        BEACON_FILTER => "BEACON_FILTER",
        LTR_CONFIG => "LTR_CONFIG",
        SOC_CONFIG => "SOC_CONFIG",
        INIT_EXTENDED_CFG => "INIT_EXTENDED_CFG",
        SESSION_PROTECT => "SESSION_PROTECT",
        TEMP_THRESHOLDS => "TEMP_THRESHOLDS",
        RLC_CONFIG => "RLC_CONFIG",
        TLC_CONFIG => "TLC_CONFIG",
        RX_BAID => "RX_BAID",
        SCD_QUEUE => "SCD_QUEUE",
        NVM_COMPLETE => "NVM_COMPLETE",
        NVM_GET_INFO => "NVM_GET_INFO",
        _ => "command",
    }
}

/// The header of a command in its ring slot.
pub fn command_header(c: Cmd, slot: u8, len: usize) -> [u8; 8] {
    let n = (len as u16).to_le_bytes();
    [c.1, c.0, slot, 0, n[0], n[1], 0, 0]
}

/// One message of a receive buffer.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub code: u8,
    /// The group; for answers to commands, 0x40 says it failed.
    pub flags: u8,
    pub slot: u8,
    /// The queue; bit 7 is set for what the firmware sends by itself.
    pub queue: u8,
    pub data: &'a [u8],
}

pub const PACKET_INVALID: u32 = 0x5555_0000;

/// The message of a receive buffer. There is one: AX210 and later chips put
/// no second one behind it, and leave there what was in the buffer before
/// (pieces of older frames, which look like messages now and then).
pub fn packet(b: &[u8]) -> Option<Packet<'_>> {
    let h = b.get(..8)?;
    let word = le32(h, 0);
    let n = (word & 0x3fff) as usize;
    if word == PACKET_INVALID || n < 4 || (h[4], h[6], h[7]) == (0, 0, 0) {
        return None;
    }
    Some(Packet { code: h[4], flags: h[5], slot: h[6], queue: h[7], data: b.get(8..4 + n)? })
}

/// The ALIVE notification (version 6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Alive {
    pub ok: bool,
    pub status: u16,
    pub umac: (u32, u32),
    pub lmac_error_table: u32,
    pub umac_error_table: u32,
    pub sku: [u32; 3],
}

pub fn alive(d: &[u8]) -> Option<Alive> {
    (d.len() >= 128).then(|| Alive {
        ok: le16(d, 0) == 0xcafe,
        status: le16(d, 0),
        umac: (le32(d, 100), le32(d, 104)),
        // lmac_alive: two versions, the type, a time, then the pointers.
        lmac_error_table: le32(d, 4 + 16),
        umac_error_table: le32(d, 108),
        sku: [le32(d, 116), le32(d, 120), le32(d, 124)],
    })
}

/// The channel numbers of NVM_GET_INFO's channel list, in its order:
/// 2.4 GHz, then 5 GHz (6 GHz follows and is not used).
const NVM_CHANNELS: [u8; 51] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 36, 40, 44, 48, 52, 56, 60, 64, 68, 72, 76, 80, 84, 88, 92, 96, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140,
    144, 149, 153, 157, 161, 165, 169, 173, 177, 181,
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NvmInfo {
    pub sku_flags: u32,
    pub tx_chains: u32,
    pub rx_chains: u32,
    /// The firmware applies the country's rules itself.
    pub lar: bool,
    pub channels: Vec<u8>,
}

pub fn nvm_info(d: &[u8]) -> Option<NvmInfo> {
    if d.len() < 28 + 4 * NVM_CHANNELS.len() {
        return None;
    }
    let channels = NVM_CHANNELS.iter().enumerate().filter(|(i, _)| le32(d, 28 + 4 * i) & 1 != 0).map(|(_, &c)| c).collect();
    Some(NvmInfo { sku_flags: le32(d, 8), tx_chains: le32(d, 12), rx_chains: le32(d, 16), lar: le32(d, 20) != 0, channels })
}

pub const ACTION_ADD: u32 = 1;
pub const ACTION_MODIFY: u32 = 2;
pub const ACTION_REMOVE: u32 = 3;
const INVALID: u32 = 0xffff_ffff;
/// The only station entry used: the access point.
pub const STATION: u8 = 0;
/// The traffic class of the management queue.
pub const TID_MGMT: u8 = 15;

/// Channel width and where the primary channel lies in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chan {
    pub primary: u8,
    /// 20, 40 or 80 (MHz).
    pub width: u8,
    /// The centre channel.
    pub centre: u8,
}

impl Chan {
    pub fn narrow(primary: u8) -> Chan {
        Chan { primary, width: 20, centre: primary }
    }

    pub fn is_2ghz(&self) -> bool {
        self.primary <= 14
    }
}

pub fn phy_context(id: u32, action: u32, c: Chan) -> Vec<u8> {
    let pos = match c.primary as i32 - c.centre as i32 {
        -6 => 1,
        2 => 4,
        6 => 5,
        _ => 0,
    };
    let width = match c.width {
        80 => 2,
        40 => 1,
        _ => 0,
    };
    Body::new(32).w(0, id).w(4, action).w(8, c.primary as u32).b(12, c.is_2ghz() as u8).b(13, width).b(14, pos).0
}

/// Which receive chains a PHY context uses (`idle`, `active`: how many).
pub fn rlc_config(id: u32, rx_ant: u32, idle: u32, active: u32) -> Vec<u8> {
    Body::new(32).w(0, id).w(4, rx_ant << 1 | idle << 10 | active << 12).0
}

pub fn binding(action: u32) -> Vec<u8> {
    Body::new(28).w(4, action).w(12, INVALID).w(16, INVALID).0
}

pub fn scan_config(tx_ant: u32, rx_ant: u32) -> Vec<u8> {
    Body::new(12).w(4, tx_ant).w(8, rx_ant).0
}

const RATES_2GHZ: [u8; 12] = [0x82, 0x84, 0x8b, 0x96, 12, 18, 24, 36, 48, 72, 96, 108];
const RATES_5GHZ: [u8; 8] = [0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108];

fn push_rates(v: &mut Vec<u8>, rates: &[u8]) {
    let (a, b) = rates.split_at(rates.len().min(8));
    v.extend([ie::EID_SUPP_RATES, a.len() as u8]);
    v.extend(a);
    if !b.is_empty() {
        v.extend([ie::EID_EXT_RATES, b.len() as u8]);
        v.extend(b);
    }
}

/// A scan of `channels` (version 14 of the request), asking for `ssid`
/// too when it is not empty. `quiet`: a network is joined, so that the
/// chip goes back to its channel in between.
pub fn scan_request(mac: [u8; 6], ssid: &[u8], channels: &[u8], quiet: bool) -> Vec<u8> {
    let mut b = Body::new(1940);
    let ssid = &ssid[..ssid.len().min(32)];
    // Everything found, adaptive dwell, a notification per iteration.
    b = b.w(4, 6).h(8, 0x86);
    b = b.b(12, 10).b(13, 10).b(14, 2).b(15, 8).b(16, 10).h(18, if quiet { 100 } else { 300 });
    if quiet {
        b = b.w(20, 120).w(24, 120).w(28, 120).w(32, 120);
    }
    b = b.w(36, 6).b(40, 110).b(41, 110);
    let n = channels.len().min(67);
    b = b.b(44, 0x20).b(45, n as u8).b(46, 10).b(47, 2);
    for (i, &c) in channels[..n].iter().enumerate() {
        let at = 48 + 8 * i;
        b = b.w(at, !ssid.is_empty() as u32).b(at + 4, c).b(at + 5, (c <= 14) as u8).b(at + 6, 1);
    }
    b = b.b(584 + 2, 1);
    // The probe request: header and empty SSID, then each band's rates.
    let mut p = mgmt_header(SUB_PROBE_REQ, [0xff; 6], mac, [0xff; 6]);
    p.extend([ie::EID_SSID, 0]);
    b = b.h(598, p.len() as u16);
    let mut seg = |b: Body, at: usize, f: &dyn Fn(&mut Vec<u8>)| {
        let off = p.len();
        f(&mut p);
        b.h(at, off as u16).h(at + 2, (p.len() - off) as u16)
    };
    b = seg(b, 600, &|p| {
        push_rates(p, &RATES_2GHZ);
        // The firmware puts the channel in.
        p.extend([ie::EID_DS_PARAMS, 1, 0]);
    });
    b = seg(b, 604, &|p| push_rates(p, &RATES_5GHZ));
    // (608: the third band, 6 GHz; 612: both bands' elements.)
    b = seg(b, 612, &|p| p.extend(ht_capability()));
    b = b.put(616, &p);
    if !ssid.is_empty() {
        b = b.b(1132, ie::EID_SSID).b(1133, ssid.len() as u8).put(1134, ssid);
    }
    b.0
}

/// ADD_STA: the access point as the chip's station entry. `update`: its
/// 802.11n/ac properties once associated.
pub fn add_sta(bssid: [u8; 6], update: Option<&Link>) -> Vec<u8> {
    const WIDTH_MASK: u32 = 0x0c00_0000;
    const MIMO_MASK: u32 = 0x3000_0000;
    const AGG_MASK: u32 = 0x0078_0000;
    const DENS_MASK: u32 = 0x0380_0000;
    let b = Body::new(48).b(16, STATION).b(35, 0);
    let Some(l) = update else {
        return b.put(8, &bssid).w(24, WIDTH_MASK | MIMO_MASK).0;
    };
    let mut flags = 0;
    let mut mask = WIDTH_MASK | MIMO_MASK;
    if l.mode > Mode::Legacy {
        mask |= AGG_MASK | DENS_MASK;
        if l.streams > 1 {
            flags |= 0x1000_0000;
        }
        flags |= match l.chan.width {
            80 => 0x0800_0000,
            40 => 0x0400_0000,
            _ => 0,
        };
        let size = if l.mode == Mode::Vht { 3 } else { l.ampdu & 3 } as u32;
        // Spacing: 802.11's codes 4 to 7 (2, 4, 8, 16 us) as they are.
        let density = l.ampdu >> 2 & 7;
        flags |= size << 19 | if density >= 4 { (density as u32) << 23 } else { 0 };
    }
    b.b(0, 1).w(20, flags).w(24, mask).0
}

pub fn remove_sta() -> Vec<u8> {
    Body::new(4).b(0, STATION).0
}

/// A CCMP key: the pairwise one, or group key `index` (1 to 3).
pub fn add_key(pairwise: bool, index: u8, key: &[u8]) -> Vec<u8> {
    let n = key.len().min(32);
    let slot = match index & 3 {
        _ if pairwise => 0,
        0 => 3,
        i => i,
    };
    let flags = 2 | 8 | ((index & 3) as u16) << 8 | if pairwise { 0 } else { 0x4000 };
    Body::new(76).b(0, STATION).b(1, slot).h(2, flags).put(4, &key[..n]).0
}

/// Whether ADD_STA, ADD_STA_KEY answered success.
pub fn sta_ok(answer: &[u8]) -> bool {
    le32(answer, 0) & 0xff == 1
}

pub fn queue_add(tid: u8, tfds: u64, byte_counts: u64, slots: usize) -> Vec<u8> {
    Body::new(36).w(4, 1 << STATION).b(8, tid).w(16, slots.ilog2() - 3).q(20, byte_counts).q(28, tfds).0
}

/// The queue the firmware chose, and where its write pointer stands.
pub fn queue_answer(d: &[u8]) -> Option<(u16, u16)> {
    (d.len() >= 8).then(|| (le16(d, 0), le16(d, 4)))
}

pub fn queue_remove(tid: u8) -> Vec<u8> {
    Body::new(36).w(0, 1).w(4, 1 << STATION).w(8, tid as u32).0
}

pub fn flush_queues() -> Vec<u8> {
    Body::new(8).w(0, STATION as u32).h(4, 0xffff).0
}

/// Keep the chip on the network's channel for `tu` (1.024 ms each) while
/// joining.
pub fn session_protection(tu: u32) -> Vec<u8> {
    Body::new(24).w(4, ACTION_ADD).w(12, tu).0
}

/// The chip may leave the channel again.
pub fn session_end() -> Vec<u8> {
    Body::new(24).w(4, ACTION_REMOVE).0
}

/// Drop what is queued for the station, or send again.
pub fn drain_sta(on: bool) -> Vec<u8> {
    const DRAIN: u32 = 1 << 12;
    Body::new(48).b(0, 1).b(16, STATION).w(20, if on { DRAIN } else { 0 }).w(24, DRAIN).0
}

/// RX_BAID: a receive block-ack session of `window` frames from `ssn`, or
/// its end.
pub fn baid_add(tid: u8, ssn: u16, window: u16) -> Vec<u8> {
    Body::new(16).w(4, 1 << STATION).b(8, tid).h(12, ssn).h(14, window).0
}

pub fn baid_remove(tid: u8) -> Vec<u8> {
    Body::new(16).w(0, 2).w(4, 1 << STATION).w(8, tid as u32).0
}

/// What an association has settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Assoc {
    pub aid: u16,
    /// Beacon interval in TU, and beacons per DTIM.
    pub beacon_interval: u16,
    pub dtim: u8,
    /// The access point's clock at a DTIM beacon.
    pub dtim_tsf: u64,
}

/// MAC_CONTEXT for the network `bss`. `assoc`: joined.
pub fn mac_context(mac: [u8; 6], bss: &Bss, action: u32, assoc: Option<&Assoc>) -> Vec<u8> {
    let b = Body::new(148).w(4, action);
    if action == ACTION_REMOVE {
        return b.0;
    }
    let (cck, ofdm) = ack_rates(bss);
    let g = bss.channel <= 14;
    let erp = bss.element(42).and_then(|e| e.first()).copied().unwrap_or(0);
    let mut b = b.w(8, 5).put(16, &mac).put(24, &bss.bssid).w(32, cck).w(36, ofdm);
    b = b.w(44, if g && bss.capability & 1 << 5 != 0 { 0x20 } else { 0 });
    b = b.w(48, if !g || bss.capability & 1 << 10 != 0 { 0x10 } else { 0 });
    let mut protect = if g && erp & 2 != 0 { 8 } else { 0 };
    let mut qos = bss.wmm() as u32;
    if bss.wmm() && bss.element(ie::EID_HT_CAPABILITY).is_some() {
        qos |= 2;
        // HT protection mode (HT Operation): not "none".
        if bss.element(ie::EID_HT_OPERATION).is_some_and(|o| o.len() > 2 && o[2] & 3 != 0) {
            protect |= 0x0180_0000;
        }
    }
    // Group frames; and beacons until the network is joined.
    b = b.w(40, protect).w(52, 4 | if assoc.is_none() { 0x40 } else { 0 }).w(56, qos);
    // By transmit FIFO: background, best effort, video, voice.
    for (fifo, cwmin, cwmax, aifs, txop) in [(1, 15, 1023, 7, 0), (2, 15, 1023, 3, 0), (3, 7, 15, 2, 94), (4, 3, 7, 2, 47)] {
        let at = 60 + 8 * fifo;
        b = b.h(at, cwmin).h(at + 2, cwmax).b(at + 4, aifs).b(at + 5, 1 << fifo).h(at + 6, txop * 32);
    }
    let a = assoc.copied().unwrap_or_default();
    if assoc.is_some() {
        b = b.w(100, 1).w(104, a.dtim_tsf as u32).q(108, a.dtim_tsf);
    }
    let bi = bss.beacon_interval as u32;
    b.w(116, bi).w(124, bi * a.dtim.max(1) as u32).w(132, 10).w(136, a.aid as u32).0
}

/// The 802.11b and 802.11a/g rates acknowledgements go out at: the
/// network's basic rates and the mandatory ones below them.
fn ack_rates(bss: &Bss) -> (u32, u32) {
    const CCK: [u8; 4] = [2, 4, 11, 22];
    const OFDM: [u8; 8] = [12, 18, 24, 36, 48, 72, 96, 108];
    let (mut cck, mut ofdm) = (0u32, 0u32);
    for r in rates(bss).filter(|r| r & 0x80 != 0).map(|r| r & 0x7f) {
        if let Some(i) = CCK.iter().position(|&x| x == r) {
            cck |= 1 << i;
        } else if let Some(i) = OFDM.iter().position(|&x| x == r) {
            ofdm |= 1 << i;
        }
    }
    let low = ofdm.trailing_zeros();
    if low > 4 {
        ofdm |= 1 << 4;
    }
    if low > 2 {
        ofdm |= 1 << 2;
    }
    for i in 1..4 {
        if i < cck.trailing_zeros() {
            cck |= 1 << i;
        }
    }
    (cck | 1, ofdm | 1)
}

fn rates(bss: &Bss) -> impl Iterator<Item = u8> + '_ {
    [ie::EID_SUPP_RATES, ie::EID_EXT_RATES].into_iter().filter_map(|e| bss.element(e)).flatten().copied()
}

/// Receive every multicast frame of the network.
pub fn mcast_filter(bssid: [u8; 6]) -> Vec<u8> {
    Body::new(12).b(0, 1).b(3, 1).put(4, &bssid).0
}

pub fn mac_power() -> Vec<u8> {
    Body::new(40).h(4, 1).h(6, 25).0
}

/// How long received frames may wait in the chip ("smart FIFO").
pub fn smart_fifo(l: &Link) -> Vec<u8> {
    let mark = match l.mode {
        Mode::Legacy => 0x1000,
        _ if l.streams > 1 => 0x2000,
        _ => 0x1000,
    };
    let mut b = Body::new(92).w(0, 1).w(4, 0x1000).w(8, mark);
    for i in 0..10 {
        b = b.w(12 + 4 * i, 1_000_000);
    }
    // (aging, idle) for a single frame, aggregates, multicast, block ack,
    // retransmissions.
    for (i, (aging, idle)) in [(2016, 320), (2016, 320), (10016, 2016), (2016, 320), (2016, 320)].into_iter().enumerate() {
        b = b.w(52 + 8 * i, aging).w(56 + 8 * i, idle);
    }
    b.0
}

// ---------------------------------------------------------------------
// 802.11n/ac

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    #[default]
    Legacy,
    Ht,
    Vht,
}

/// What this host and the access point can do together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub mode: Mode,
    pub chan: Chan,
    pub streams: u8,
    /// The access point's A-MPDU parameters.
    pub ampdu: u8,
    /// Short guard interval at 20, 40, 80 MHz (bits 0 to 2).
    pub sgi: u8,
    /// Legacy rates both have, as the firmware's bits.
    pub legacy: u16,
    /// MCS bits for one and two streams.
    pub mcs: [u16; 2],
}

impl Link {
    /// With `bss`, using at most `limit`.
    pub fn new(bss: &Bss, limit: Mode) -> Link {
        // The firmware's order of the 802.11g rates.
        const ORDER: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
        let mut legacy = 0;
        for r in rates(bss) {
            if let Some(i) = ORDER.iter().position(|&x| x == r & 0x7f) {
                if bss.channel <= 14 || i >= 4 {
                    legacy |= 1 << i;
                }
            }
        }
        let mut l = Link { mode: Mode::Legacy, chan: Chan::narrow(bss.channel), streams: 1, ampdu: 0, sgi: 0, legacy, mcs: [0; 2] };
        let (Some(ht), true) = (bss.element(ie::EID_HT_CAPABILITY).filter(|e| e.len() >= ie::HT_CAP_LEN), bss.wmm()) else { return l };
        if limit < Mode::Ht {
            return l;
        }
        l.mode = Mode::Ht;
        let info = le16(ht, 0);
        l.ampdu = ht[2];
        l.sgi = (info >> 5 & 3) as u8;
        l.mcs = [ht[3] as u16, ht[4] as u16];
        let primary = bss.channel;
        // 40 and 80 MHz only at 5 GHz: 2.4 GHz has no room for them.
        if primary > 14 {
            if let Some(op) = bss.element(ie::EID_HT_OPERATION).filter(|e| e.len() > 1) {
                match op[1] & 7 {
                    5 => l.chan = Chan { primary, width: 40, centre: primary + 2 },
                    7 => l.chan = Chan { primary, width: 40, centre: primary - 2 },
                    _ => {}
                }
            }
            if let (Some(cap), Some(op)) = (
                bss.element(ie::EID_VHT_CAPABILITY).filter(|e| e.len() >= ie::VHT_CAP_LEN && limit >= Mode::Vht),
                bss.element(ie::EID_VHT_OPERATION).filter(|e| !e.is_empty()),
            ) {
                l.mode = Mode::Vht;
                // What the access point can receive.
                let map = le16(cap, 4);
                if op[0] >= 1 && l.chan.width == 40 {
                    if let Some(centre) = centre80(primary) {
                        l.chan = Chan { primary, width: 80, centre };
                        l.sgi |= (cap[0] >> 5 & 1) << 2;
                    }
                }
                for n in 0..2 {
                    let top = match map >> (2 * n) & 3 {
                        0 => 7,
                        1 => 8,
                        // MCS 9 does not exist at 20 MHz.
                        2 => 8 + (l.chan.width > 20) as u32,
                        _ => {
                            l.mcs[n] = 0;
                            continue;
                        }
                    };
                    l.mcs[n] = ((1u32 << (top + 1)) - 1) as u16;
                }
            }
        }
        l.streams = if l.mcs[1] != 0 { 2 } else { 1 };
        l
    }

    /// TLC_CONFIG (version 4): what the firmware's rate control may use.
    pub fn rate_config(&self) -> Vec<u8> {
        let b = Body::new(28).b(0, STATION).b(4, (self.chan.width / 40) as u8).b(5, self.mode as u8).b(6, 3).b(7, self.sgi);
        b.h(10, self.legacy).h(12, self.mcs[0]).h(18, self.mcs[1]).h(24, if self.mode == Mode::Vht { 3895 } else { 3839 }).0
    }

    pub fn name(&self) -> &'static str {
        match (self.mode, self.chan.is_2ghz()) {
            (Mode::Vht, _) => "802.11ac",
            (Mode::Ht, _) => "802.11n",
            (_, true) => "802.11g",
            _ => "802.11a",
        }
    }
}

/// The centre of the 80 MHz block a 5 GHz channel belongs to.
fn centre80(c: u8) -> Option<u8> {
    [42, 58, 106, 122, 138, 155, 171].into_iter().find(|m| c.abs_diff(*m) <= 6)
}

/// The HT Capabilities element: 40 MHz, short guard intervals, two
/// streams, 64 KB aggregates at least 4 us apart.
fn ht_capability() -> [u8; 2 + ie::HT_CAP_LEN] {
    let mut e = [0; 2 + ie::HT_CAP_LEN];
    e[0] = ie::EID_HT_CAPABILITY;
    e[1] = ie::HT_CAP_LEN as u8;
    e[2] = 0x6e;
    e[4] = 3 | 5 << 2;
    e[5] = 0xff;
    e[6] = 0xff;
    e[17] = 1;
    e
}

/// The VHT Capabilities element: 80 MHz, two streams up to MCS 9.
fn vht_capability() -> [u8; 2 + ie::VHT_CAP_LEN] {
    let mut e = [0; 2 + ie::VHT_CAP_LEN];
    e[0] = ie::EID_VHT_CAPABILITY;
    e[1] = ie::VHT_CAP_LEN as u8;
    e[2..6].copy_from_slice(&0x3180_0020u32.to_le_bytes());
    e[6..8].copy_from_slice(&0xfffau16.to_le_bytes());
    e[10..12].copy_from_slice(&0xfffau16.to_le_bytes());
    e
}

// ---------------------------------------------------------------------
// 802.11 frames

pub const SUB_ASSOC_RESP: u8 = 0x10;
pub const SUB_PROBE_REQ: u8 = 0x40;
pub const SUB_PROBE_RESP: u8 = 0x50;
pub const SUB_BEACON: u8 = 0x80;
pub const SUB_DISASSOC: u8 = 0xa0;
pub const SUB_AUTH: u8 = 0xb0;
pub const SUB_DEAUTH: u8 = 0xc0;
pub const SUB_ACTION: u8 = 0xd0;

/// A management frame's header (24 bytes).
pub fn mgmt_header(subtype: u8, to: [u8; 6], from: [u8; 6], bssid: [u8; 6]) -> Vec<u8> {
    let mut f = vec![subtype, 0, 0, 0];
    f.extend(to);
    f.extend(from);
    f.extend(bssid);
    f.extend([0, 0]);
    f
}

/// Open System authentication, the first frame.
pub fn auth_frame(mac: [u8; 6], bssid: [u8; 6]) -> Vec<u8> {
    let mut f = mgmt_header(SUB_AUTH, bssid, mac, bssid);
    f.extend([0, 0, 1, 0, 0, 0]);
    f
}

pub fn deauth_frame(mac: [u8; 6], bssid: [u8; 6], reason: u16) -> Vec<u8> {
    let mut f = mgmt_header(SUB_DEAUTH, bssid, mac, bssid);
    f.extend(reason.to_le_bytes());
    f
}

pub fn assoc_request(mac: [u8; 6], bss: &Bss, rsn_ie: Option<&[u8]>, link: &Link) -> Vec<u8> {
    let g = bss.channel <= 14;
    let mut f = mgmt_header(0, bss.bssid, mac, bss.bssid);
    let mut cap = ie::CAP_ESS | bss.capability & ie::CAP_PRIVACY;
    if g {
        // Short preamble, short slot.
        cap |= bss.capability & 1 << 5 | 1 << 10;
    }
    f.extend(cap.to_le_bytes());
    f.extend(10u16.to_le_bytes());
    f.extend([ie::EID_SSID, bss.ssid.len() as u8]);
    f.extend(&bss.ssid);
    push_rates(&mut f, if g { &RATES_2GHZ } else { &RATES_5GHZ });
    f.extend(rsn_ie.unwrap_or(&[]));
    if link.mode >= Mode::Ht {
        f.extend(ht_capability());
    }
    if link.mode == Mode::Vht {
        f.extend(vht_capability());
    }
    if bss.wmm() {
        f.extend([ie::EID_VENDOR, 7, 0x00, 0x50, 0xf2, 0x02, 0x00, 0x01, 0x00]);
    }
    f
}

/// (status, AID) of an association response.
pub fn assoc_response(f: &[u8]) -> Option<(u16, u16)> {
    (f.len() >= 30).then(|| (le16(f, 26), le16(f, 28) & 0x3fff))
}

/// (algorithm, sequence, status) of an authentication frame.
pub fn auth_response(f: &[u8]) -> Option<(u16, u16, u16)> {
    (f.len() >= 30).then(|| (le16(f, 24), le16(f, 26), le16(f, 28)))
}

/// A beacon or probe response as a network.
pub fn beacon(f: &[u8], rssi: i8, channel: u8) -> Option<Bss> {
    if f.len() < 36 || !matches!(f[0], SUB_BEACON | SUB_PROBE_RESP) {
        return None;
    }
    Some(Bss::new(f[16..22].try_into().ok()?, rssi, le16(f, 32), le16(f, 34), &f[36..], channel))
}

/// A beacon's clock and DTIM count and period.
pub fn beacon_timing(f: &[u8]) -> Option<(u64, u8, u8)> {
    if f.len() < 36 || f[0] != SUB_BEACON {
        return None;
    }
    let tim = ie::elements(&f[36..]).find(|e| e.0 == 5 && e.1.len() >= 2)?.1;
    Some((u64::from_le_bytes(f[24..32].try_into().ok()?), tim[0], tim[1]))
}

/// A Block Ack request the access point makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddBa {
    pub token: u8,
    pub tid: u8,
    pub window: u16,
    pub timeout: u16,
    pub ssn: u16,
}

/// What an action frame asks of a receiver of aggregates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaAction {
    Add(AddBa),
    /// The access point ends its session for a traffic class.
    Delete(u8),
}

pub fn ba_action(f: &[u8]) -> Option<BaAction> {
    let b = f.get(24..)?;
    match (*b.first()?, *b.get(1)?) {
        (3, 0) if b.len() >= 9 => {
            let p = le16(b, 3);
            // Immediate block ack only.
            (p & 2 != 0).then(|| BaAction::Add(AddBa { token: b[2], tid: (p >> 2 & 15) as u8, window: p >> 6, timeout: le16(b, 5), ssn: le16(b, 7) >> 4 }))
        }
        (3, 2) if b.len() >= 6 => {
            let p = le16(b, 2);
            (p & 1 << 11 != 0).then_some(BaAction::Delete((p >> 12) as u8))
        }
        _ => None,
    }
}

/// The answer to `r`: accepted with `window` frames (None: declined).
pub fn addba_response(mac: [u8; 6], bssid: [u8; 6], r: &AddBa, window: Option<u16>) -> Vec<u8> {
    let mut f = mgmt_header(SUB_ACTION, bssid, mac, bssid);
    f.extend([3, 1, r.token]);
    f.extend(if window.is_some() { 0u16 } else { 37 }.to_le_bytes());
    f.extend((2 | (r.tid as u16) << 2 | window.unwrap_or(r.window) << 6).to_le_bytes());
    f.extend(r.timeout.to_le_bytes());
    f
}

const SNAP: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];

/// An Ethernet frame to the access point as 802.11: the header (26 bytes
/// with `qos`, else 24) and what follows it (SNAP header or nothing, and
/// where the Ethernet frame's data starts).
pub fn data_frame(f: &[u8], bssid: [u8; 6], qos: bool, seq: u16, protect: bool) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    if f.len() < 14 {
        return None;
    }
    let mut h = vec![if qos { 0x88 } else { 0x08 }, 1 | if protect { 0x40 } else { 0 }, 0, 0];
    h.extend(bssid);
    h.extend(&f[6..12]);
    h.extend(&f[..6]);
    h.extend((seq << 4).to_le_bytes());
    if qos {
        h.extend([0, 0]);
    }
    let t = u16::from_be_bytes([f[12], f[13]]);
    let mut snap = Vec::new();
    if t >= 0x600 {
        snap.extend(SNAP);
        // The Bridge-Tunnel header for AppleTalk and IPX (802.1H).
        if matches!(t, 0x80f3 | 0x8137) {
            snap[5] = 0xf8;
        }
        snap.extend(&f[12..14]);
    }
    Some((h, snap, 14))
}

/// A received frame, as the chip describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mpdu<'a> {
    /// The 802.11 header (without HT control) and the body after it,
    /// padding and CCMP header taken out.
    pub header: &'a [u8],
    pub body: &'a [u8],
    /// The CCMP packet number, when the chip decrypted the frame.
    pub pn: Option<u64>,
    pub key_id: u8,
    pub rssi: i8,
    pub channel: u8,
    pub baid: u8,
    pub sn: u16,
    pub nssn: u16,
    /// The subframe's number and whether it is the last, if this is part
    /// of an A-MSDU (the chip has split it).
    pub amsdu: Option<(u8, bool)>,
}

const MPDU_DESC: usize = 64;

/// RX_MPDU: None for a damaged frame or one the chip could not decrypt.
pub fn mpdu(d: &[u8]) -> Option<Mpdu<'_>> {
    if d.len() < MPDU_DESC + 24 {
        return None;
    }
    let status = le16(d, 12);
    if status & 3 != 3 {
        return None;
    }
    let f = &d[MPDU_DESC..];
    let f = &f[..(le16(d, 0) as usize).min(f.len())];
    let fc = *f.first()?;
    let kind = fc & 0x0c;
    if kind != 0 && kind != 8 {
        return None;
    }
    let qos = kind == 8 && fc & 0x80 != 0;
    let fc1 = *f.get(1)?;
    let base = if qos { 26 } else { 24 } + if fc1 & 3 == 3 { 6 } else { 0 };
    let mut skip = base + if fc1 & 0x80 != 0 && (qos || kind == 0) { 4 } else { 0 };
    let (mut pn, mut key_id) = (None, 0);
    if fc1 & 0x40 != 0 {
        const DECRYPTED: u16 = 0x840;
        if status & 0x700 != 0x200 || status & DECRYPTED != DECRYPTED {
            return None;
        }
        let c = f.get(skip..skip + 8)?;
        pn = Some(u64::from_le_bytes([c[0], c[1], c[4], c[5], c[6], c[7], 0, 0]));
        key_id = c[3] >> 6;
        skip += 8;
    }
    if d[3] & 0x20 != 0 {
        // Two bytes that align what follows.
        skip += 2;
    }
    let signal = |e: u8| if e == 0 { -128 } else { -(e.min(127) as i8) };
    let re = le32(d, 16);
    Some(Mpdu {
        header: f.get(..base)?,
        body: f.get(skip..).unwrap_or(&[]),
        pn,
        key_id,
        rssi: signal(d[40]).max(signal(d[41])),
        channel: d[42],
        baid: (re >> 24 & 0x7f) as u8,
        sn: (re >> 12 & 0xfff) as u16,
        nssn: (re & 0xfff) as u16,
        amsdu: (d[3] & 0x40 != 0).then(|| (d[4] & 0x7f, d[4] & 0x80 != 0)),
    })
}

impl Mpdu<'_> {
    pub fn is_data(&self) -> bool {
        self.header[0] & 0x0c == 8
    }

    /// Management subtype (`SUB_*`).
    pub fn subtype(&self) -> u8 {
        self.header[0] & 0xf0
    }

    /// The traffic class of a QoS data frame.
    pub fn tid(&self) -> Option<u8> {
        (self.header.len() == 26).then(|| self.header[24] & 15)
    }

    pub fn group(&self) -> bool {
        self.header[4] & 1 != 0
    }

    pub fn bssid(&self) -> &[u8] {
        if self.is_data() { &self.header[10..16] } else { &self.header[16..22] }
    }

    pub fn seq(&self) -> u16 {
        le16(self.header, 22) >> 4
    }

    pub fn retry(&self) -> bool {
        self.header[1] & 8 != 0
    }
}

/// A data frame from the access point as Ethernet. None: no data in it
/// (a null frame), or not from an access point.
pub fn ethernet(m: &Mpdu) -> Option<Vec<u8>> {
    if !m.is_data() || m.header[0] & 0x40 != 0 || m.header[1] & 3 != 2 || m.body.is_empty() {
        return None;
    }
    let mut f = Vec::with_capacity(14 + m.body.len());
    f.extend(&m.header[4..10]);
    f.extend(&m.header[16..22]);
    let b = m.body;
    let snap = b.len() >= 8 && b[..5] == SNAP[..5] && matches!(b[5], 0 | 0xf8);
    if snap {
        f.extend(&b[6..]);
    } else {
        f.extend((b.len() as u16).to_be_bytes());
        f.extend(b);
    }
    Some(f)
}

pub const TX_CMD_RATE: u16 = 1;
pub const TX_NO_ENCRYPTION: u16 = 2;
pub const TX_HIGH_PRIORITY: u16 = 4;

/// The transmit command in front of a frame: ring header, TX_CMD and the
/// 802.11 header, padded to 4 bytes. `len`: the whole 802.11 frame.
pub fn tx_command(queue: u8, slot: u8, flags: u16, rate: u32, header: &[u8], len: usize) -> Vec<u8> {
    let pad = header.len() % 4 != 0;
    let mut v = vec![TX_DONE, 0, slot, queue];
    v.extend(Body::new(28).h(0, len as u16).h(2, flags).w(4, if pad { 0x2000 } else { 0 }).w(16, rate).0);
    v.extend(header);
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

/// The rate management frames go out at: 1 Mbit/s at 2.4 GHz, 6 at 5.
pub fn mgmt_rate(channel: u8) -> u32 {
    0x4000 | if channel <= 14 { 0 } else { 0x100 }
}

/// A transmit descriptor's 802.11 length and number of 64-byte pieces.
pub fn byte_count(len: usize, buffers: usize) -> u16 {
    len as u16 | (((2 + 10 * buffers).div_ceil(64) - 1) as u16) << 14
}

/// A frame (or aggregate) is done: (delivered, where the ring may be
/// freed up to).
pub fn tx_done(d: &[u8]) -> Option<(bool, Option<u16>)> {
    if d.len() < 48 {
        return None;
    }
    if d[0] > 1 {
        return Some((true, None));
    }
    let s = le16(d, 40) & 0xff;
    let end = le32(d, 44);
    Some((s == 1 || s == 2, (end < 0x1_0000).then_some(end as u16)))
}

/// Block acknowledgements: (queue, where its ring may be freed up to).
pub fn block_acks(d: &[u8]) -> impl Iterator<Item = (u16, u16)> + '_ {
    let n = if d.len() < 32 { 0 } else { le16(d, 28) as usize };
    // (The queues' table comes first, then the stations', whatever the
    // order in iwx's structure.)
    (0..n.min(64)).map(|i| 32 + 8 * i).take_while(|a| a + 8 <= d.len()).map(|a| (le16(d, a), le16(d, a + 2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tlv(t: u32, d: &[u8]) -> Vec<u8> {
        let mut v = t.to_le_bytes().to_vec();
        v.extend((d.len() as u32).to_le_bytes());
        v.extend(d);
        v.resize(v.len().next_multiple_of(4), 0);
        v
    }

    fn sec(at: u32, d: &[u8]) -> Vec<u8> {
        let mut v = at.to_le_bytes().to_vec();
        v.extend(d);
        tlv(TLV_SEC_RT, &v)
    }

    #[test]
    fn firmware_file() {
        let mut f = vec![0; FW_HEADER];
        f[4..8].copy_from_slice(&FW_MAGIC.to_le_bytes());
        f.extend(tlv(TLV_PHY_SKU, &0x0033_0018u32.to_le_bytes()));
        f.extend(sec(0x1000, b"lmac1"));
        f.extend(sec(0x2000, b"lmac2"));
        f.extend(sec(SEP_CPU, &[0; 4]));
        f.extend(sec(0x3000, b"umac"));
        f.extend(sec(SEP_PAGING, &[0; 4]));
        f.extend(sec(0x4000, b"page"));
        f.extend(tlv(TLV_IML, b"loader"));
        let p = Firmware::parse(&f).unwrap();
        assert_eq!((p.lmac.len(), p.umac.len(), p.paging.len()), (2, 1, 1));
        assert_eq!((p.lmac[1], p.umac[0], p.paging[0], p.iml), (&b"lmac2"[..], &b"umac"[..], &b"page"[..], &b"loader"[..]));
        assert_eq!((p.tx_ant(), p.rx_ant()), (3, 3));
        // Cut off anywhere: refused or parsed, never a panic.
        for n in 0..f.len() {
            let _ = Firmware::parse(&f[..n]);
        }
    }

    #[test]
    fn pnvm_by_sku_and_type() {
        let sku = |a: u32| [a.to_le_bytes(), 2u32.to_le_bytes(), 3u32.to_le_bytes()].concat();
        let hw = |m: u16, r: u16| tlv(TLV_HW_TYPE, &[m.to_le_bytes(), r.to_le_bytes()].concat());
        let f = [
            tlv(TLV_PNVM_SKU, &sku(1)),
            hw(0x37, 0x10a),
            sec(0, b"no"),
            tlv(TLV_PNVM_SKU, &sku(1)),
            hw(0x42, 0x10d),
            hw(0x37, 0x10d),
            sec(0, b"ye"),
            sec(0, b"s"),
            tlv(TLV_PNVM_SKU, &sku(9)),
            hw(0x37, 0x10d),
            sec(0, b"other"),
        ]
        .concat();
        assert_eq!(pnvm(&f, [1, 2, 3], 0x37, 0x10d).unwrap().0, b"yes");
        assert_eq!(pnvm(&f, [9, 2, 3], 0x37, 0x10d).unwrap().0, b"other");
        assert_eq!(pnvm(&f, [1, 2, 3], 0x37, 0x999), None);
    }

    #[test]
    fn receive_buffer() {
        let mut b = vec![0u8; 256];
        b[0..8].copy_from_slice(&[4 + 5, 0, 0, 0, ALIVE, 1, 0, 0x80]);
        b[8..13].copy_from_slice(b"hello");
        b[64..72].copy_from_slice(&[4 + 2, 0, 0, 0, 0x28, 1, 7, 0]);
        b[128..132].copy_from_slice(&PACKET_INVALID.to_le_bytes());
        // (What is behind it is left from before, not a message.)
        let p = packet(&b).unwrap();
        assert_eq!((p.code, p.slot, p.queue, p.data), (ALIVE, 0, 0x80, &b"hello"[..]));
        // A length past the end.
        b[0..2].copy_from_slice(&[0xff, 0x3f]);
        assert!(packet(&b).is_none());
        b[0..4].copy_from_slice(&PACKET_INVALID.to_le_bytes());
        assert!(packet(&b).is_none());
    }

    fn ap(channel: u8, extra: &[u8]) -> Bss {
        let mut ies = vec![0, 3, b'n', b'e', b't', 1, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108];
        ies.extend(extra);
        Bss::new([2, 0, 0, 0, 0, 1], -50, 100, 0x0411, &ies, channel)
    }

    fn ac_ies(primary: u8, second: u8) -> Vec<u8> {
        let mut v = vec![ie::EID_VENDOR, 7, 0x00, 0x50, 0xf2, 0x02, 0x00, 0x01, 0x00];
        let mut ht = [0u8; 26];
        ht[0] = 0x6e;
        ht[2] = 0x17;
        ht[3..5].copy_from_slice(&[0xff, 0xff]);
        v.extend([ie::EID_HT_CAPABILITY, 26]);
        v.extend(ht);
        v.extend([ie::EID_HT_OPERATION, 22, primary, 4 | second]);
        v.extend([0; 20]);
        v.extend([ie::EID_VHT_CAPABILITY, 12, 0x20, 0, 0, 0, 0xfa, 0xff, 0, 0, 0xfa, 0xff, 0, 0]);
        v.extend([ie::EID_VHT_OPERATION, 5, 1, 42, 0, 0, 0]);
        v
    }

    #[test]
    fn link_with_an_ac_network() {
        let b = ap(36, &ac_ies(36, 1));
        let l = Link::new(&b, Mode::Vht);
        assert_eq!((l.mode, l.chan, l.streams), (Mode::Vht, Chan { primary: 36, width: 80, centre: 42 }, 2));
        assert_eq!((l.mcs, l.sgi, l.legacy), ([0x3ff, 0x3ff], 7, 0xff0));
        assert_eq!(phy_context(0, ACTION_MODIFY, l.chan)[12..15], [0, 2, 1]);
        let n = Link::new(&b, Mode::Ht);
        assert_eq!((n.mode, n.chan.width, n.mcs), (Mode::Ht, 40, [0xff, 0xff]));
        assert_eq!(phy_context(0, ACTION_MODIFY, n.chan)[12..15], [0, 1, 0]);
        assert_eq!(Link::new(&b, Mode::Legacy).mode, Mode::Legacy);
        let t = l.rate_config();
        assert_eq!((t[4], t[5], t[7], le16(&t, 12), le16(&t, 18)), (2, 2, 7, 0x3ff, 0x3ff));
        // Without WMM there is no 802.11n.
        assert_eq!(Link::new(&ap(36, &[]), Mode::Vht).mode, Mode::Legacy);
    }

    #[test]
    fn contexts() {
        let b = ap(36, &[]);
        let m = mac_context([2, 1, 1, 1, 1, 1], &b, ACTION_ADD, None);
        assert_eq!((m.len(), le32(&m, 4), le32(&m, 8), le32(&m, 36), le32(&m, 52)), (148, 1, 5, 0x15, 0x44));
        assert_eq!((le16(&m, 68), le16(&m, 70), m[72], m[73]), (15, 1023, 7, 2));
        let m = mac_context([2, 1, 1, 1, 1, 1], &b, ACTION_MODIFY, Some(&Assoc { aid: 5, beacon_interval: 100, dtim: 3, dtim_tsf: 1 << 33 }));
        assert_eq!((le32(&m, 52), le32(&m, 100), le32(&m, 124), le32(&m, 136), m[112]), (4, 1, 300, 5, 2));
        assert_eq!(queue_add(15, 0x1000, 0x2000, 256)[16], 5);
        assert_eq!(add_key(false, 2, &[7; 16])[..5], [0, 2, 0x0a, 0x42, 7]);
        assert_eq!(add_key(true, 0, &[7; 16])[..5], [0, 0, 0x0a, 0, 7]);
    }

    #[test]
    fn scan() {
        let s = scan_request([2, 1, 1, 1, 1, 1], b"", &[1, 36], false);
        assert_eq!((s.len(), s[45], s[48 + 4], s[48 + 5], s[56 + 4], s[56 + 5]), (1940, 2, 1, 1, 36, 0));
        let p = &s[616..];
        for at in [600, 604, 612] {
            let (off, n) = (le16(&s, at) as usize, le16(&s, at + 2) as usize);
            // Each part is whole elements.
            assert_eq!(ie::elements(&p[off..off + n]).map(|e| 2 + e.1.len()).sum::<usize>(), n);
        }
        assert_eq!(p[0], SUB_PROBE_REQ);
        let s = scan_request([2, 1, 1, 1, 1, 1], b"net", &[1], false);
        assert_eq!((s[48], &s[1132..1137]), (1, &[0, 3, b'n', b'e', b't'][..]));
    }

    fn rx(f: &[u8], flags2: u8, status: u16) -> Vec<u8> {
        let mut d = vec![0u8; MPDU_DESC];
        d[0..2].copy_from_slice(&(f.len() as u16).to_le_bytes());
        d[3] = flags2;
        d[12..14].copy_from_slice(&status.to_le_bytes());
        d[16..20].copy_from_slice(&(0x7f00_0000u32).to_le_bytes());
        d[40] = 60;
        d[41] = 55;
        d[42] = 36;
        d.extend(f);
        d
    }

    #[test]
    fn data_there_and_back() {
        let bssid = [2, 0, 0, 0, 0, 1];
        let me = [2, 1, 1, 1, 1, 1];
        let peer = [2, 9, 9, 9, 9, 9];
        let e = [&peer[..], &me, &[8, 0], b"payload"].concat();
        let (h, snap, at) = data_frame(&e, bssid, true, 5, true).unwrap();
        assert_eq!((h.len(), h[0], h[1], h[22]), (26, 0x88, 0x41, 0x50));
        assert_eq!((&h[4..10], &h[10..16], &h[16..22]), (&bssid[..], &me[..], &peer[..]));
        // The same frame as the access point would send it, encrypted,
        // with the chip's padding.
        let mut f = vec![0x88, 0x42, 0, 0];
        f.extend(me);
        f.extend(bssid);
        f.extend(peer);
        f.extend([0x50, 0, 0, 0]);
        f.extend([1, 2, 0, 0x60, 3, 4, 5, 6]);
        f.extend([0, 0]);
        f.extend(&snap);
        f.extend(&e[at..]);
        let d = rx(&f, 0x20, 3 | 0x200 | 0x840);
        let m = mpdu(&d).unwrap();
        assert_eq!((m.pn, m.key_id, m.tid(), m.rssi, m.channel), (Some(0x0605_0403_0201), 1, Some(0), -55, 36));
        assert_eq!(ethernet(&m).unwrap(), [&me[..], &peer, &[8, 0], b"payload"].concat());
        // Not decrypted: dropped.
        assert_eq!(mpdu(&rx(&f, 0x20, 3 | 0x200)), None);
        for n in 0..d.len() {
            let _ = mpdu(&d[..n]).map(|m| ethernet(&m));
        }
    }

    #[test]
    fn block_ack_frames() {
        let (me, ap) = ([2, 1, 1, 1, 1, 1], [2, 0, 0, 0, 0, 1]);
        let mut f = mgmt_header(SUB_ACTION, me, ap, ap);
        f.extend([3, 0, 9]);
        f.extend((2u16 | 1 << 2 | 64 << 6).to_le_bytes());
        f.extend([0, 0]);
        f.extend((100u16 << 4).to_le_bytes());
        let Some(BaAction::Add(r)) = ba_action(&f) else { panic!() };
        assert_eq!(r, AddBa { token: 9, tid: 1, window: 64, timeout: 0, ssn: 100 });
        let a = addba_response(me, ap, &r, Some(64));
        assert_eq!((&a[24..27], le16(&a, 27), le16(&a, 29)), (&[3, 1, 9][..], 0, 2 | 4 | 64 << 6));
    }

    #[test]
    fn transmit() {
        let c = tx_command(2, 7, 0, 0, &[0x88; 26], 100);
        assert_eq!((c.len(), c[0], c[2], c[3], le16(&c, 4), le32(&c, 8)), (60, 0x1c, 7, 2, 100, 0x2000));
        assert_eq!(byte_count(100, 3), 100);
        let mut d = vec![0u8; 48];
        d[0] = 1;
        d[40] = 1;
        d[44] = 8;
        assert_eq!(tx_done(&d), Some((true, Some(8))));
        let mut b = vec![0u8; 40];
        b[28] = 1;
        b[32..36].copy_from_slice(&[2, 0, 9, 0]);
        assert_eq!(block_acks(&b).collect::<Vec<_>>(), [(2, 9)]);
    }

    #[test]
    fn requests_an_ap_can_read() {
        let b = ap(36, &ac_ies(36, 1));
        let l = Link::new(&b, Mode::Vht);
        let f = assoc_request([2, 1, 1, 1, 1, 1], &b, Some(&[48, 2, 1, 0]), &l);
        let ids: Vec<u8> = ie::elements(&f[28..]).map(|e| e.0).collect();
        assert_eq!(ids, [0, 1, 48, 45, 191, 221]);
        assert_eq!(le16(&f, 24), 0x11);
    }

    /// As an AX211 sent it: queue 2 is done up to 2257.
    #[test]
    fn block_ack_report_of_the_chip() {
        let d = [
            1, 0, 0, 0, 0, 0, 0, 0, 0x58, 0x15, 0, 0, 4, 0, 4, 0, 4, 0, 0, 0, 0x66, 0, 0, 0, 0x18, 0xd3, 0x10, 0, 1, 0, 1, 0, 2, 0, 0xd1, 8, 2, 0, 0, 0, 2, 0, 0xd1, 8,
        ];
        assert_eq!(block_acks(&d).collect::<Vec<_>>(), [(2, 2257)]);
    }
}
