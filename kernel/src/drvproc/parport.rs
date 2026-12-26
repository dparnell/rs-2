//! The parallel ports, driven by a module in a process (`ddk/parport.rs`
//! asks these). None: the driver has ended.

use super::*;

use rs2_ddk::{ParportInfo, ParportWrite};

use crate::parport::WRITE_FAULT;

/// To look for the ports, to initialise a printer or read its ID, and to
/// read a register.
const LONG_MS: u64 = 30_000;
const SHORT_MS: u64 = 5_000;

/// Bytes handed over at a time: what is in doubt when the driver ends.
const PIECE: usize = 4096;

impl Driver {
    /// The port, if there is one.
    pub fn parport_info(&self, object: u64, n: usize) -> Option<Option<ParportInfo>> {
        let size = size_of::<ParportInfo>();
        let a = self.call(proto::OP_PARPORT_INFO, object, [n as u64, 0, 0, 0], &[], size, Some(LONG_MS))?;
        let mut i = ParportInfo::default();
        if a.status == 0 || a.data.len() != size {
            return Some(None);
        }
        bytes_of_mut(&mut i).copy_from_slice(&a.data);
        Some(Some(i))
    }

    /// (error, bytes sent). A printer may take any time: the wait ends with
    /// the thread.
    pub fn parport_write(&self, object: u64, n: usize, data: &[u8], how: &ParportWrite) -> (u32, usize) {
        let modes = how.comm as u64 | (how.xfer as u64) << 8 | (how.infinite as u64) << 16;
        let mut done = 0;
        for piece in data.chunks(PIECE) {
            let args = [n as u64, modes, how.timeout_ms as u64, 0];
            let Some(a) = self.call(proto::OP_PARPORT_WRITE, object, args, piece, 0, None) else { return (WRITE_FAULT, done) };
            let k = (a.vals[0] as usize).min(piece.len());
            done += k;
            if a.status != 0 {
                return (a.status, done);
            }
            if k != piece.len() {
                return (WRITE_FAULT, done);
            }
        }
        (0, done)
    }

    pub fn parport_init(&self, object: u64, n: usize) -> Option<()> {
        self.call(proto::OP_PARPORT_INIT, object, [n as u64, 0, 0, 0], &[], 0, Some(LONG_MS)).map(|_| ())
    }

    /// Error and device ID.
    pub fn parport_id(&self, object: u64, n: usize, cap: usize) -> Option<(u32, Vec<u8>)> {
        let a = self.call(proto::OP_PARPORT_ID, object, [n as u64, 0, 0, 0], &[], cap, Some(LONG_MS))?;
        Some((a.status, a.data))
    }

    pub fn parport_status(&self, object: u64, n: usize) -> Option<u8> {
        self.call(proto::OP_PARPORT_STATUS, object, [n as u64, 0, 0, 0], &[], 0, Some(SHORT_MS)).map(|a| a.status as u8)
    }

    pub fn parport_reset(&self, object: u64, n: usize) -> Option<()> {
        self.call(proto::OP_PARPORT_RESET, object, [n as u64, 0, 0, 0], &[], 0, Some(SHORT_MS)).map(|_| ())
    }

    pub fn parport_counters(&self, object: u64, n: usize) -> Option<(u64, u64)> {
        self.call(proto::OP_PARPORT_COUNTERS, object, [n as u64, 0, 0, 0], &[], 0, Some(SHORT_MS)).map(|a| (a.vals[0], a.vals[1]))
    }
}
