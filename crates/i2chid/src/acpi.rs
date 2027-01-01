//! The resources of an I2C device in ACPI (ACPI 6.5, 6.4.3.8).

use alloc::string::String;
use alloc::vec::Vec;

/// What a resource template says of a device on an I2C bus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Res {
    pub addr: u16,
    pub speed: u32,
    /// The controller, as written there.
    pub controller: String,
    /// The pin of its interrupt, if that is a GPIO.
    pub gpio: Option<u16>,
    /// Memory ranges (of a controller): base, length.
    pub memory: Vec<(u64, u64)>,
    /// Memory windows above 4 GB (of a PCI root): first, last address.
    pub windows: Vec<(u64, u64)>,
}

pub fn resources(b: &[u8]) -> Res {
    let mut r = Res::default();
    let mut i = 0;
    while i < b.len() {
        if b[i] & 0x80 == 0 {
            if b[i] >> 3 == 0xf {
                break;
            }
            i += 1 + (b[i] & 7) as usize;
            continue;
        }
        let Some(n) = b.get(i + 1..i + 3).map(|n| u16::from_le_bytes([n[0], n[1]]) as usize + 3) else { break };
        let Some(d) = b.get(i..i + n) else { break };
        let w = |o: usize| d.get(o..o + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        let l = |o: usize| d.get(o..o + 4).map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()));
        match d[0] {
            // Serial bus, I2C.
            0x8e if n > 18 && d[5] == 1 && r.controller.is_empty() => {
                r.speed = l(12);
                r.addr = w(16);
                let name = &d[18..];
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                r.controller = String::from_utf8_lossy(&name[..end]).into_owned();
            }
            // GPIO, as an interrupt.
            0x8c if n > 16 && d[4] == 0 && r.gpio.is_none() => r.gpio = Some(w(w(14) as usize)),
            // QWord address space, memory, of some length.
            0x8a if n >= 46 && d[3] == 0 => {
                let q = |o: usize| u64::from_le_bytes(d[o..o + 8].try_into().unwrap());
                if q(14) >= 1 << 32 && q(38) != 0 {
                    r.windows.push((q(14), q(22)));
                }
            }
            0x86 if n >= 12 => r.memory.push((l(4) as u64, l(8) as u64)),
            0x85 if n >= 20 => r.memory.push((l(4) as u64, l(16) as u64)),
            _ => {}
        }
        i += n;
    }
    r
}

/// The path `name` (as in a resource) means, seen from the device `from`, as
/// the interpreter writes paths: `_SB_.PC00.I2C1`. `exists` tells whether
/// there is such an object.
pub fn path(name: &str, from: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let full = |n: &str| {
        let mut s = String::new();
        for p in n.split('.').filter(|p| !p.is_empty()) {
            if !s.is_empty() {
                s.push('.');
            }
            s.push_str(p);
            for _ in p.len()..4 {
                s.push('_');
            }
        }
        s
    };
    if let Some(n) = name.strip_prefix('\\') {
        return Some(full(n)).filter(|p| exists(p));
    }
    let up = name.chars().take_while(|&c| c == '^').count();
    let (mut scope, n) = (Some(from), full(&name[up..]));
    for _ in 0..up {
        scope = scope?.rsplit_once('.').map(|s| s.0);
    }
    loop {
        let p = match scope {
            Some(s) => alloc::format!("{s}.{n}"),
            None => n.clone(),
        };
        if exists(&p) {
            return Some(p);
        }
        scope = scope?.rsplit_once('.').map(|s| s.0);
    }
}

/// The lowest address of the window `first..=last` where `size` bytes (a power
/// of two, which also aligns it) are free of the ranges `used` (base, length).
pub fn free_range((first, last): (u64, u64), used: &[(u64, u64)], size: u64) -> Option<u64> {
    let up = |a: u64| a.checked_add(size - 1).map(|a| a & !(size - 1));
    let mut a = up(first)?;
    loop {
        let end = a.checked_add(size - 1).filter(|&e| e <= last)?;
        match used.iter().find(|&&(b, n)| n != 0 && b <= end && a <= b.saturating_add(n - 1)) {
            Some(&(b, n)) => a = up(b.checked_add(n)?)?,
            None => return Some(a),
        }
    }
}

/// `_DSM`'s UUID for HID over I2C, 3CDFF6F7-4267-4555-AD05-B30A3D8938DE;
/// function 1 gives the register of the HID descriptor.
pub const DSM: [u8; 16] = [0xf7, 0xf6, 0xdf, 0x3c, 0x67, 0x42, 0x55, 0x45, 0xad, 0x05, 0xb3, 0x0a, 0x3d, 0x89, 0x38, 0xde];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touchpad() {
        // I2cSerialBusV2 (0x15, 400 kHz, "\\_SB.PC00.I2C1"), GpioInt (pin 0x45).
        let mut b = vec![0x8e, 0, 0, 2, 0, 1, 2, 0, 0, 1, 6, 0, 0x80, 0x1a, 6, 0, 0x15, 0];
        b.extend(b"\\_SB.PC00.I2C1\0");
        b[1] = b.len() as u8 - 3;
        let at = b.len();
        b.extend([0x8c, 0, 0, 1, 0, 1, 0, 0x15, 0, 1, 0, 0, 0, 0, 23, 0, 0, 25, 0, 0, 0, 0, 0, 0x45, 0]);
        b.extend(b"\\_SB.GPI0\0");
        b[at + 1] = (b.len() - at - 3) as u8;
        b.extend([0x79, 0]);
        let r = resources(&b);
        assert_eq!((r.addr, r.speed, &r.controller[..], r.gpio), (0x15, 400_000, "\\_SB.PC00.I2C1", Some(0x45)));
        // Cut anywhere: no panic.
        for n in 0..b.len() {
            resources(&b[..n]);
        }
        let there = |p: &str| p == "_SB_.PC00.I2C1";
        assert_eq!(path(&r.controller, "_SB_.PC00.I2C1.ETPD", there).as_deref(), Some("_SB_.PC00.I2C1"));
        assert_eq!(path("I2C1", "_SB_.PC00.I2C1.ETPD", there).as_deref(), Some("_SB_.PC00.I2C1"));
        assert_eq!(path("^", "_SB_.PC00.I2C1.ETPD", |_| false), None);
        assert_eq!(path("\\_SB.X", "", there), None);
    }

    #[test]
    fn free() {
        let w = (0x40_0000_0000, 0x7f_ffff_ffff);
        // The graphics, a bridge, in any order.
        let used = [(0x60_0000_0000, 0x3_0000_0000), (0x40_0000_0000, 0x1_0000_0000), (0x41_0000_0000, 0x800)];
        assert_eq!(free_range(w, &used, 0x1000), Some(0x41_0000_1000));
        assert_eq!(free_range(w, &[], 0x1000), Some(w.0));
        assert_eq!(free_range(w, &[(0, u64::MAX)], 0x1000), None);
        assert_eq!(free_range((0x1000, 0x1ffe), &[], 0x1000), None);
    }

    #[test]
    fn windows() {
        let mut b = vec![0x8a, 43, 0, 0, 0, 0];
        for v in [0u64, 0x40_0000_0000, 0x7f_ffff_ffff, 0, 0x40_0000_0000] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0x79, 0]);
        assert_eq!(resources(&b).windows, [(0x40_0000_0000, 0x7f_ffff_ffff)]);
    }

    #[test]
    fn memory() {
        let r = resources(&[0x86, 9, 0, 0, 0, 0x20, 0xdc, 0xfe, 0, 0x10, 0, 0, 0x79, 0]);
        assert_eq!(r.memory, [(0xfedc2000, 0x1000)]);
    }
}
