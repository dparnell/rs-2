//! WiFi chips of the module's. The kernel's WiFi layer asks for everything
//! ([`asked`]) but sending: one thread per chip fetches what is to be sent
//! ([`sender`]).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;

use os2::*;
use rs2_ddk::process::{self as proto, BssHead, EventHead, KeyHead, Reply, Request, WlanInfo};
use rs2_ddk::{WlanBss, WlanKey, WlanOps, WlanResult};

use crate::{rt, sys};

struct Chip {
    ops: WlanOps,
    ctx: usize,
    /// Events that found no room in the last answer, each as it goes over.
    left: rt::Lock<Vec<Vec<u8>>>,
}

/// Bytes of frames fetched at a time.
const FETCH: usize = 64 * 1024;

/// How often a full ring is tried again before a frame is dropped.
const TRIES: u32 = 20;

unsafe extern "C" fn sender(p: usize) {
    let w = unsafe { &*(p as *const Chip) };
    let mut buf = alloc::vec![0u8; FETCH];
    loop {
        let mut n = 0;
        match unsafe { sys::wlan_wait(p as u64, buf.as_mut_ptr(), FETCH, &mut n) } {
            0 => {}
            crate::ERROR_INTERRUPT => continue,
            _ => return,
        }
        let mut b = &buf[..n as usize];
        while let Some(len) = proto::take_bytes(&mut b, 4) {
            let len = u32::from_le_bytes(len.try_into().unwrap()) as usize;
            let Some(f) = proto::take_bytes(&mut b, len) else { break };
            for t in 0..TRIES {
                match rt::guarded(|| unsafe { (w.ops.send)(w.ctx as *mut c_void, f.as_ptr(), f.len()) }) {
                    None => return,
                    Some(true) => break,
                    Some(false) => unsafe { DosSleep((t > 4) as u32) },
                };
            }
        }
    }
}

pub fn register(ops: &WlanOps, ctx: *mut c_void) -> bool {
    let mut i: WlanInfo = proto::zeroed();
    unsafe {
        i.name_len = (ops.name)(ctx, i.name.as_mut_ptr(), i.name.len()).min(i.name.len()) as u32;
        i.caps = (ops.caps)(ctx);
    }
    // (It stays: the kernel may start the chip at once.)
    let w = Box::into_raw(Box::new(Chip { ops: *ops, ctx: ctx as usize, left: rt::Lock::new(Vec::new()) }));
    unsafe { sys::wlan_register(w as u64, &i) == 0 && rt::start_thread(sender, w as usize) }
}

/// Where a scan's networks go.
struct Found<'a> {
    out: &'a mut Vec<u8>,
    max: usize,
}

unsafe extern "C" fn found(sink: *mut c_void, b: *const WlanBss) {
    let (f, b) = unsafe { (&mut *(sink as *mut Found), &*b) };
    let ies = if b.ies.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(b.ies, b.ies_len) } };
    if f.out.len() + size_of::<BssHead>() + ies.len() > f.max {
        return;
    }
    let h = BssHead { bssid: b.bssid, channel: b.channel, rssi: b.rssi, capability: b.capability, beacon_interval: b.beacon_interval, ies_len: ies.len() as u32 };
    f.out.extend_from_slice(proto::bytes_of(&h));
    f.out.extend_from_slice(ies);
}

unsafe extern "C" fn happened(sink: *mut c_void, kind: u32, detail: u32, data: *const u8, len: usize) {
    let v = unsafe { &mut *(sink as *mut Vec<Vec<u8>>) };
    let len = if data.is_null() { 0 } else { len };
    let mut e = Vec::with_capacity(size_of::<EventHead>() + len);
    e.extend_from_slice(proto::bytes_of(&EventHead { kind, detail, len: len as u32 }));
    if len != 0 {
        e.extend_from_slice(unsafe { core::slice::from_raw_parts(data, len) });
    }
    v.push(e);
}

/// Text the module writes, after what `out` has, cut to what may go back.
fn text(out: &mut Vec<u8>, max: usize, f: impl FnOnce(*mut u8, usize) -> usize) {
    let at = out.len();
    out.resize(max.max(at), 0);
    let n = f(unsafe { out.as_mut_ptr().add(at) }, out.len() - at);
    out.truncate((at + n).min(max.max(at)));
}

pub fn asked(req: &Request, input: &[u8], out: &mut Vec<u8>, r: &mut Reply) {
    let w = unsafe { &*(req.object as *const Chip) };
    let (o, ctx, max) = (&w.ops, w.ctx as *mut c_void, req.output as usize);
    let mut input = input;
    let mut res = WlanResult::OK;
    // The result comes first, and is put there when it is known.
    let fails = matches!(req.op, proto::OP_WLAN_START | proto::OP_WLAN_SCAN | proto::OP_WLAN_CONNECT | proto::OP_WLAN_POWER_SAVE | proto::OP_WLAN_SET_KEY);
    if fails {
        out.extend_from_slice(proto::bytes_of(&res));
    }
    unsafe {
        match req.op {
            proto::OP_WLAN_START => {
                text(out, max, |p, cap| {
                    let mut n = 0;
                    (o.start)(ctx, p, cap, &mut n, &mut res);
                    n
                });
                let mut mac = [0u8; 8];
                (o.mac)(ctx, mac.as_mut_ptr());
                r.vals[0] = u64::from_le_bytes(mac);
            }
            proto::OP_WLAN_SCAN => {
                let mut f = Found { out, max };
                (o.scan)(ctx, input.as_ptr(), input.len(), found, &mut f as *mut _ as *mut c_void, &mut res);
            }
            proto::OP_WLAN_DIAGNOSTICS => text(out, max, |p, cap| (o.diagnostics)(ctx, p, cap)),
            proto::OP_WLAN_CONNECT => {
                let Some(h) = proto::take::<BssHead>(&mut input) else { return };
                let Some(ies) = proto::take_bytes(&mut input, h.ies_len as usize) else { return };
                let b = WlanBss {
                    bssid: h.bssid,
                    channel: h.channel,
                    rssi: h.rssi,
                    capability: h.capability,
                    beacon_interval: h.beacon_interval,
                    _reserved: 0,
                    ies: ies.as_ptr(),
                    ies_len: ies.len(),
                };
                let (rsn, len) = if req.args[0] != 0 { (input.as_ptr(), input.len()) } else { (core::ptr::null(), 0) };
                let mut aid = 0;
                (o.connect)(ctx, &b, rsn, len, &mut aid, &mut res);
                r.vals[0] = aid as u64;
            }
            proto::OP_WLAN_DISCONNECT => (o.disconnect)(ctx),
            proto::OP_WLAN_POWER_SAVE => (o.set_power_save)(ctx, req.args[0] != 0, &mut res),
            proto::OP_WLAN_SET_KEY => {
                let Some(h) = proto::take::<KeyHead>(&mut input) else { return };
                let k = WlanKey {
                    peer: h.peer,
                    pairwise: h.pairwise != 0,
                    first: h.first != 0,
                    index: h.index,
                    _reserved: [0; 7],
                    rsc: h.rsc,
                    key: input.as_ptr(),
                    key_len: input.len(),
                };
                (o.set_key)(ctx, &k, &mut res);
            }
            proto::OP_WLAN_FLUSH => (o.flush_tx)(ctx, req.args[0]),
            _ => {
                let mut events = w.left.with(core::mem::take);
                // (What is left goes first.)
                if events.is_empty() {
                    (o.poll)(ctx, happened, &mut events as *mut Vec<Vec<u8>> as *mut c_void);
                }
                events.retain(|e| e.len() <= max);
                let mut n = 0;
                while n < events.len() && out.len() + events[n].len() <= max {
                    out.extend_from_slice(&events[n]);
                    n += 1;
                }
                events.drain(..n);
                r.status = !events.is_empty() as u32;
                w.left.with(|l| *l = events);
            }
        }
    }
    if fails {
        out[..size_of::<WlanResult>()].copy_from_slice(proto::bytes_of(&res));
        if res.code != rs2_ddk::WLAN_OK {
            out.truncate(size_of::<WlanResult>());
        }
    }
}
