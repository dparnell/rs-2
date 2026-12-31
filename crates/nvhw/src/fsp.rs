//! Messages to and from the FSP, the security processor that starts the
//! GSP on Blackwell: MCTP packets with NVIDIA's own type (NVDM) in a 1 KB
//! window of its memory. One packet is enough for all rs2 sends.

use alloc::vec::Vec;

use crate::fw::Fmc;
use crate::{rd32, Error, Result};

/// `NV_PFSP_EMEMC/EMEMD(0)`: the window's address (bits 7:2 dword, 15:8
/// block of 256 bytes, 24 and 25 count up on writes and reads) and data.
pub const EMEMC: u32 = 0x8f_2ac0;
pub const EMEMD: u32 = 0x8f_2ac4;
pub const EMEMC_WRITE: u32 = 1 << 24;
pub const EMEMC_READ: u32 = 1 << 25;
/// `NV_PFSP_QUEUE_HEAD/TAIL(0)`: to the FSP. Equal once it took a packet.
pub const QUEUE_HEAD: u32 = 0x8f_2c00;
pub const QUEUE_TAIL: u32 = 0x8f_2c04;
/// `NV_PFSP_MSGQ_HEAD/TAIL(0)`: from the FSP. Different when one is there;
/// the tail is its last dword.
pub const MSGQ_HEAD: u32 = 0x8f_2c80;
pub const MSGQ_TAIL: u32 = 0x8f_2c84;
/// `NV_PFSP_FALCON_COMMON_SCRATCH_GROUP_2(0..4)`: its state, for the log.
pub const SCRATCH: u32 = 0x8f_0320;

pub const WINDOW: usize = 1024;

/// NVDM types.
pub const COT: u8 = 0x14;
const RESPONSE: u8 = 0x15;

/// A whole message in one packet, as dwords.
pub fn packet(kind: u8, payload: &[u8]) -> Result<Vec<u32>> {
    if payload.len() > WINDOW - 8 {
        return Err(Error::BadLayout);
    }
    // First and last packet; then vendor-defined PCI, 10de, the type.
    let mut p = alloc::vec![0xc000_0000, 0x7e | 0x10de << 8 | u32::from(kind) << 24];
    for c in payload.chunks(4) {
        let mut w = [0; 4];
        w[..c.len()].copy_from_slice(c);
        p.push(u32::from_le_bytes(w));
    }
    Ok(p)
}

/// The FSP's answer to a message of `kind`: its error code, 0 for success.
pub fn response(packet: &[u8], kind: u8) -> Result<u32> {
    let nvdm = rd32(packet, 4)?;
    if nvdm & 0x7f != 0x7e || nvdm >> 8 & 0xffff != 0x10de || (nvdm >> 24) as u8 != RESPONSE {
        return Err(Error::BadMagic);
    }
    if rd32(packet, 12)? != kind.into() {
        return Err(Error::NotFound);
    }
    rd32(packet, 16)
}

/// The chain-of-trust message: start `fmc` (at `image`) on the GSP with
/// the parameters at `params`, and make the FRTS region of `frts_size`
/// bytes `frts` bytes below the end of video memory.
pub fn chain_of_trust(fmc: &Fmc, image: u64, params: u64, frts: u64, frts_size: u32) -> Vec<u8> {
    const SIZE: u16 = 860;
    let mut m = alloc::vec![0u8; SIZE.into()];
    let mut put = |at: usize, b: &[u8]| m[at..at + b.len()].copy_from_slice(b);
    put(0, &2u16.to_le_bytes());
    put(2, &SIZE.to_le_bytes());
    put(4, &image.to_le_bytes());
    // 12, 20: FRTS in system memory, not used.
    put(24, &frts.to_le_bytes());
    put(32, &frts_size.to_le_bytes());
    put(36, fmc.hash);
    put(84, fmc.key);
    put(468, fmc.signature);
    put(852, &params.to_le_bytes());
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let f = Fmc { image: &[1], hash: &[2; 48], signature: &[3; 96], key: &[4; 97] };
        let m = chain_of_trust(&f, 0x1_2345_6000, 0x7000, 0x1c0_0000, 0x10_0000);
        assert_eq!((m.len(), rd32(&m, 0), rd32(&m, 4), rd32(&m, 8)), (860, Ok(860 << 16 | 2), Ok(0x2345_6000), Ok(1)));
        assert_eq!((m[35], m[36], m[83], m[84], m[180], m[181], m[467], m[468], m[563], m[564]), (0, 2, 2, 4, 4, 0, 0, 3, 3, 0));
        let p = packet(COT, &m).unwrap();
        assert_eq!((p.len(), p[0], p[1]), (217, 0xc000_0000, 0x1410_de7e));
        assert!(packet(COT, &[0; 1017]).is_err());
        let bytes: Vec<u8> = [0xc000_0000, 0x1510_de7e, 0, 0x14, 0x9e].iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
        assert_eq!(response(&bytes, COT), Ok(0x9e));
        assert_eq!(response(&bytes, 0x13), Err(Error::NotFound));
        assert_eq!(response(&bytes[..16], COT), Err(Error::Truncated));
    }
}
