//! DisplayPort: the AUX channel to a panel (its DPCD registers and EDID)
//! on ports A and B.

use alloc::vec::Vec;

use crate::{os, wait, Mmio};

// Port A's; B's are 0x100 further.
const AUX_CTL: u32 = 0x6_4010;
const AUX_DATA: u32 = 0x6_4014;
const BUSY: u32 = 1 << 31;
const DONE: u32 = 1 << 30;
const TIMED_OUT: u32 = 1 << 28;
const LONGEST_TIMEOUT: u32 = 3 << 26;
const RECEIVE_ERROR: u32 = 1 << 25;
/// 18 sync pulses for a fast wake and 32 for the rest, as the firmware.
const PULSES: u32 = 0x23f;
/// The driver's requests for AUX power (a request and a state bit a port).
const AUX_POWER: u32 = 0x4_5444;

/// Power for port `n`'s AUX channel; true if it was off.
pub fn aux_power(m: &Mmio, n: u32, on: bool) -> bool {
    let (state, request) = (1 << (2 * n), 2 << (2 * n));
    let v = m.r(AUX_POWER);
    m.w(AUX_POWER, if on { v | request } else { v & !request });
    if on && !wait(|| m.r(AUX_POWER) & state != 0, 2) {
        crate::println!("xegfx: no power for the AUX channel of port {n}");
    }
    v & request == 0
}

/// One exchange: what the panel answers (its first byte says ACK or not).
fn exchange(m: &Mmio, port: u32, send: &[u8]) -> Result<Vec<u8>, u32> {
    let (ctl, data) = (AUX_CTL + port * 0x100, AUX_DATA + port * 0x100);
    let mut last = 0;
    for _ in 0..5 {
        if !wait(|| m.r(ctl) & BUSY == 0, 3) {
            return Err(m.r(ctl));
        }
        for (i, c) in send.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            m.w(data + i as u32 * 4, u32::from_be_bytes(w));
        }
        m.w(ctl, BUSY | DONE | TIMED_OUT | LONGEST_TIMEOUT | RECEIVE_ERROR | (send.len() as u32) << 20 | PULSES);
        wait(|| m.r(ctl) & BUSY == 0, 10);
        last = m.r(ctl);
        m.w(ctl, last | DONE | TIMED_OUT | RECEIVE_ERROR);
        if last & (BUSY | TIMED_OUT | RECEIVE_ERROR) != 0 || last & DONE == 0 {
            wait(|| false, 1);
            continue;
        }
        let n = (last >> 20 & 0x1f) as usize;
        if n == 0 || n > 20 {
            continue;
        }
        return Ok((0..n).map(|i| m.r(data + (i as u32 & !3)).to_be_bytes()[i % 4]).collect());
    }
    Err(last)
}

/// An AUX request (`what`: 8 native write, 9 native read, 4 and 5 I2C with
/// more to come, 0 and 1 its end), until the panel does not put it off.
fn request(m: &Mmio, port: u32, what: u8, addr: u32, len: usize, body: &[u8]) -> Result<Vec<u8>, u32> {
    let mut v = alloc::vec![what << 4 | (addr >> 16) as u8 & 0xf, (addr >> 8) as u8, addr as u8];
    if len > 0 {
        v.push(len as u8 - 1);
    }
    v.extend_from_slice(body);
    for _ in 0..32 {
        let r = exchange(m, port, &v)?;
        match r[0] >> 4 {
            0 => return Ok(r[1..].to_vec()),
            2 | 8 => os::sleep_ms(1),
            e => return Err(e as u32),
        }
    }
    Err(!0)
}

pub fn read(m: &Mmio, port: u32, addr: u32, len: usize) -> Result<Vec<u8>, u32> {
    let mut v = Vec::new();
    while v.len() < len {
        let n = (len - v.len()).min(16);
        let r = request(m, port, 9, addr + v.len() as u32, n, &[])?;
        if r.is_empty() {
            return Err(0);
        }
        v.extend_from_slice(&r);
    }
    Ok(v)
}

pub fn edid(m: &Mmio, port: u32) -> Result<Vec<u8>, u32> {
    request(m, port, 4, 0x50, 1, &[0])?;
    let mut v: Vec<u8> = Vec::new();
    while v.len() < 128 || v.len() < 128 * (1 + v[126].min(1) as usize) {
        let r = request(m, port, 5, 0x50, 16, &[])?;
        if r.is_empty() {
            return Err(0);
        }
        v.extend_from_slice(&r);
    }
    let _ = request(m, port, 1, 0x50, 0, &[]);
    Ok(v)
}

pub fn write(m: &Mmio, port: u32, addr: u32, v: &[u8]) -> Result<(), u32> {
    request(m, port, 8, addr, v.len(), v).map(|_| ())
}
