//! A WiFi chip driven by a module in a process. The WiFi layer
//! (`net::wlan`) asks for everything with [`Driver::call`]: its thread and
//! programs' threads may wait. Only the frames to send are queued, because
//! the network stack has a lock when it sends: a thread of the driver's
//! fetches them ([`wait`]). Received ones come with the answer to `poll`.

use super::*;

use ::wlan::ie::Bss;
use rs2_ddk::process::{BssHead, EventHead, KeyHead, WlanInfo};
use rs2_ddk::WlanResult;

use crate::net::wlan::{Key, ScanRequest, WlanCaps, WlanDriver, WlanError, WlanEvent};

/// To start the chip (its firmware goes to it first), to scan, to join.
const LONG_MS: u64 = 60_000;
/// For the rest.
const SHORT_MS: u64 = 20_000;

/// Frames that wait to be sent.
const QUEUE: usize = 256;

/// The most that comes back at once.
const FOUND_MAX: usize = 256 << 10;
const EVENTS_MAX: usize = 256 << 10;
const TEXT_MAX: usize = 4096;

struct Queue {
    frames: VecDeque<Vec<u8>>,
    /// The driver has some that it has not told of yet.
    out: bool,
    open: bool,
}

/// The frames for one chip, and its object in the process.
pub struct Sending {
    object: u64,
    queue: SpinLock<Queue>,
    /// The driver waits for frames here, [`Chip::flush_tx`] for none.
    wait: WaitQueue,
}

impl Driver {
    pub(super) fn close_wlans(&self) {
        for s in self.wlans.lock().iter() {
            {
                let mut q = s.queue.lock();
                q.open = false;
                q.frames.clear();
            }
            s.wait.wake_all();
        }
    }
}

struct Chip {
    d: Arc<Driver>,
    s: Arc<Sending>,
    name: String,
    caps: u32,
    /// Known once it is started.
    mac: SpinLock<[u8; 6]>,
}

fn ended() -> WlanError {
    WlanError::Failed("the driver has ended".into())
}

impl Chip {
    fn ask(&self, op: u32, args: [u64; 4], input: &[u8], output: usize, ms: u64) -> Option<Answer> {
        let _p = self.d.gate.enter()?;
        self.d.call(op, self.s.object, args, input, output, Some(ms))
    }

    /// Something that may fail: the answer, and the data after the result.
    fn try_ask(&self, op: u32, args: [u64; 4], input: &[u8], output: usize, ms: u64) -> Result<(Answer, usize), WlanError> {
        let n = size_of::<WlanResult>();
        let a = self.ask(op, args, input, n + output, ms).ok_or_else(ended)?;
        let r: WlanResult = proto::take(&mut &a.data[..]).ok_or_else(|| WlanError::Failed("no result".into()))?;
        crate::ddk::wlan_error(&r)?;
        Ok((a, n))
    }
}

fn text_of(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn head_of(b: &Bss) -> Vec<u8> {
    let h = BssHead { bssid: b.bssid, channel: b.channel, rssi: b.rssi, capability: b.capability, beacon_interval: b.beacon_interval, ies_len: b.ies.len() as u32 };
    let mut v = bytes_of(&h).to_vec();
    v.extend_from_slice(&b.ies);
    v
}

impl WlanDriver for Chip {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn caps(&self) -> WlanCaps {
        let has = |bit| self.caps & bit != 0;
        WlanCaps { band_2ghz: has(rs2_ddk::WLAN_CAP_2GHZ), band_5ghz: has(rs2_ddk::WLAN_CAP_5GHZ), full_mac: has(rs2_ddk::WLAN_CAP_FULL_MAC) }
    }

    fn mac_address(&self) -> [u8; 6] {
        *self.mac.lock()
    }

    fn start(&self) -> Result<String, WlanError> {
        let (a, n) = self.try_ask(proto::OP_WLAN_START, [0; 4], &[], TEXT_MAX, LONG_MS)?;
        self.mac.lock().copy_from_slice(&a.vals[0].to_le_bytes()[..6]);
        Ok(text_of(&a.data[n..]))
    }

    fn scan(&self, req: &ScanRequest) -> Result<Vec<Bss>, WlanError> {
        let (a, n) = self.try_ask(proto::OP_WLAN_SCAN, [0; 4], &req.ssid, FOUND_MAX, LONG_MS)?;
        let mut b = &a.data[n..];
        let mut found = Vec::new();
        while let Some(h) = proto::take::<BssHead>(&mut b) {
            let Some(ies) = proto::take_bytes(&mut b, h.ies_len as usize) else { break };
            found.push(Bss::new(h.bssid, h.rssi, h.beacon_interval, h.capability, ies, h.channel));
        }
        Ok(found)
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let Some(a) = self.ask(proto::OP_WLAN_DIAGNOSTICS, [0; 4], &[], TEXT_MAX, SHORT_MS) else { return Vec::new() };
        text_of(&a.data).lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (String::from(k), String::from(v))).collect()
    }

    fn connect(&self, bss: &Bss, rsn_ie: Option<&[u8]>) -> Result<u16, WlanError> {
        let mut data = head_of(bss);
        data.extend_from_slice(rsn_ie.unwrap_or(&[]));
        let (a, _) = self.try_ask(proto::OP_WLAN_CONNECT, [rsn_ie.is_some() as u64, 0, 0, 0], &data, 0, LONG_MS)?;
        Ok(a.vals[0] as u16)
    }

    fn disconnect(&self) {
        let _ = self.ask(proto::OP_WLAN_DISCONNECT, [0; 4], &[], 0, SHORT_MS);
    }

    fn set_power_save(&self, on: bool) -> Result<(), WlanError> {
        self.try_ask(proto::OP_WLAN_POWER_SAVE, [on as u64, 0, 0, 0], &[], 0, SHORT_MS).map(|_| ())
    }

    fn set_key(&self, key: &Key) -> Result<(), WlanError> {
        let h = KeyHead { peer: key.peer, pairwise: key.pairwise as u8, first: key.first as u8, index: key.index, _reserved: [0; 7], rsc: key.rsc };
        let mut data = bytes_of(&h).to_vec();
        data.extend_from_slice(&key.key);
        self.try_ask(proto::OP_WLAN_SET_KEY, [0; 4], &data, 0, SHORT_MS).map(|_| ())
    }

    fn send(&self, frame: &[u8]) -> bool {
        {
            let mut q = self.s.queue.lock();
            if !q.open || q.frames.len() >= QUEUE {
                return false;
            }
            q.frames.push_back(frame.to_vec());
        }
        self.s.wait.wake_all();
        true
    }

    fn flush_tx(&self, ms: u64) {
        let until = crate::irq::ticks() + ms * crate::irq::HZ / 1000;
        self.s.wait.wait_uninterruptible_until(until, || {
            let q = self.s.queue.lock();
            !q.open || (q.frames.is_empty() && !q.out)
        });
        let _ = self.ask(proto::OP_WLAN_FLUSH, [ms, 0, 0, 0], &[], 0, ms + SHORT_MS);
    }

    fn poll(&self, f: &mut dyn FnMut(WlanEvent)) {
        // (Not for ever, whatever it says.)
        for _ in 0..16 {
            let Some(a) = self.ask(proto::OP_WLAN_POLL, [0; 4], &[], EVENTS_MAX, SHORT_MS) else { return };
            let mut b = &a.data[..];
            while let Some(h) = proto::take::<EventHead>(&mut b) {
                let Some(d) = proto::take_bytes(&mut b, h.len as usize) else { break };
                f(match h.kind {
                    rs2_ddk::WLAN_EVENT_FRAME => WlanEvent::Frame(d.to_vec()),
                    rs2_ddk::WLAN_EVENT_DISCONNECTED => WlanEvent::Disconnected { why: text_of(d), reason: h.detail as u16 },
                    _ => WlanEvent::Other(h.detail),
                });
            }
            if a.status == 0 {
                return;
            }
        }
    }

    fn gone(&self) -> bool {
        !self.d.gate.is_open()
    }
}

pub(super) fn register(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let object = c.arg64(0);
    let mut i: WlanInfo = proto::zeroed();
    if !c.uread(c.uptr(1), bytes_of_mut(&mut i)) {
        return err::INVALID_ADDRESS;
    }
    let s = Arc::new(Sending { object, queue: SpinLock::new(Queue { frames: VecDeque::new(), out: false, open: true }), wait: WaitQueue::new() });
    d.wlans.lock().push(s.clone());
    // (After it is in the list: closing it looks there.)
    if !d.gate.is_open() {
        return err::ACCESS_DENIED;
    }
    let name = text_of(&i.name[..(i.name_len as usize).min(i.name.len())]);
    crate::net::wlan::register(Arc::new(Chip { d, s, name, caps: i.caps, mac: SpinLock::new([0; 6]) }));
    0
}

pub(super) fn wait(c: &mut Ctx) -> u32 {
    let d = driver!(c);
    let (object, buf, cap, out) = (c.arg64(0), c.uptr(1), c.arg64(2) as usize, c.uptr(3));
    let Some(s) = d.wlans.lock().iter().find(|s| s.object == object).cloned() else { return err::INVALID_PARAMETER };
    let was_out = core::mem::replace(&mut s.queue.lock().out, false);
    if was_out {
        s.wait.wake_all();
    }
    let mut open = true;
    let mut data: Vec<u8> = Vec::new();
    s.wait.wait_until(None, || {
        let mut q = s.queue.lock();
        open = q.open;
        // As many as fit. (One that never does goes nowhere.)
        while let Some(f) = q.frames.front() {
            let n = 4 + f.len();
            if data.len() + n > cap && !data.is_empty() {
                break;
            }
            if n <= cap {
                data.extend_from_slice(&(f.len() as u32).to_le_bytes());
                data.extend_from_slice(f);
            }
            q.frames.pop_front();
        }
        q.out = !data.is_empty();
        !open || q.out
    });
    if !open {
        return err::INVALID_PARAMETER;
    }
    if data.is_empty() {
        return ERROR_INTERRUPT;
    }
    if c.uwrite(buf, &data) && c.uwrite_u32(out, data.len() as u32) { 0 } else { err::INVALID_ADDRESS }
}
