//! The card's outputs, asked of GSP-RM (docs/NVIDIA.md, stage 6).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nvhw::disp::{self, Output};
use rs2_ddk::log;

use crate::card::Card;
use crate::gsp::{Gsp, Result};

/// The object for outputs, in the card's own client.
pub const COMMON: u32 = 0x7300_0000;

#[derive(Clone, Debug)]
pub struct Port {
    /// Its bit in GSP-RM's masks.
    pub display: u32,
    pub output: Output,
    pub connector: Option<u32>,
    pub connected: bool,
    pub edid: Vec<u8>,
}

/// Start the display engine's part of GSP-RM. `memory` is
/// [`disp::INSTANCE_SIZE`] of video memory at a multiple of it.
pub fn start(g: &mut Gsp, own: (u32, u32), client: u32, device: u32, memory: u64) -> Result<disp::Static> {
    g.control(own.0, own.1, disp::INSTANCE_MEMORY, &disp::instance_params(memory)).map_err(|e| format!("display memory: {e}"))?;
    g.alloc(client, device, COMMON, disp::COMMON, &[]).map_err(|e| format!("outputs: {e}"))?;
    let a = g.control(own.0, own.1, disp::STATIC_INFO, &[0; disp::STATIC_INFO_SIZE]).map_err(|e| format!("display engine: {e}"))?;
    let s = disp::static_info(&a).map_err(|e| format!("display engine: {e:?}"))?;
    g.control(own.0, own.1, disp::BRIGHTNESS, &disp::brightness_params()).map_err(|e| format!("brightness: {e}"))?;
    g.control(client, COMMON, disp::MANUAL_DISPLAYPORT, &[0; 4]).map_err(|e| format!("DisplayPort: {e}"))?;
    Ok(s)
}

fn word(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4).and_then(|b| b.first_chunk()).map(|b| u32::from_le_bytes(*b)).ok_or_else(|| "a short answer".into())
}

/// All outputs, and what is attached.
pub fn ports(g: &mut Gsp, client: u32) -> Result<Vec<Port>> {
    let mask = word(&g.control(client, COMMON, disp::SUPPORTED, &[0; 12])?, 4)?;
    let there = word(&g.control(client, COMMON, disp::CONNECTED, &disp::connected_params(mask))?, 8)?;
    let mut out = Vec::new();
    for display in (0..32).map(|i| 1 << i).filter(|b| mask & b != 0) {
        let a = g.control(client, COMMON, disp::OUTPUT, &disp::about(display, disp::OUTPUT_SIZE))?;
        let output = disp::output(&a).map_err(|e| format!("output {display:#x}: {e:?}"))?;
        let a = g.control(client, COMMON, disp::CONNECTOR, &disp::about(display, disp::CONNECTOR_SIZE))?;
        let connector = disp::connector(&a).map_err(|e| format!("output {display:#x}: {e:?}"))?;
        let connected = there & display != 0;
        let mut edid = Vec::new();
        if connected {
            let r: core::result::Result<Vec<u8>, String> = if output.displayport() {
                displayport_edid(g, client, display)
            } else {
                g.control(client, COMMON, disp::EDID, &disp::about(display, disp::EDID_SIZE)).and_then(|a| disp::edid(&a).map(<[u8]>::to_vec).map_err(|e| format!("{e:?}")))
            };
            match r {
                Ok(e) => edid = e,
                Err(e) => log!("nvgpu {}: output {display:#x}: no EDID: {e}", g.name()),
            }
        }
        out.push(Port { display, output, connector, connected, edid });
    }
    Ok(out)
}

/// One exchange on DisplayPort's side channel.
pub fn aux(g: &mut Gsp, client: u32, m: &[u8]) -> Result<Vec<u8>> {
    let a = g.control(client, COMMON, disp::AUX, m)?;
    disp::aux_answer(&a).map(<[u8]>::to_vec).map_err(|e| format!("side channel: {e:?}"))
}

/// The monitor's EDID through DisplayPort's side channel, two blocks of
/// it at most.
fn displayport_edid(g: &mut Gsp, client: u32, display: u32) -> Result<Vec<u8>> {
    const DEVICE: u32 = 0x50;
    const BLOCK: usize = 128;
    let mut out = Vec::new();
    while out.len() < BLOCK || out.len() < 2 * BLOCK && out[126] != 0 {
        aux(g, client, &disp::i2c_write(display, DEVICE, &[out.len() as u8], true))?;
        let end = out.len() + BLOCK;
        while out.len() < end {
            let left = end - out.len();
            let b = aux(g, client, &disp::i2c_read(display, DEVICE, left, left > disp::AUX_DATA))?;
            if b.is_empty() {
                return Err("the monitor's description ends early".into());
            }
            out.extend(b.into_iter().take(left));
        }
    }
    Ok(out)
}

/// Say what there is, in the log.
pub fn tell(card: &Card, s: &disp::Static, ports: &[Port]) {
    let name = &card.name;
    log!("nvgpu {name}: display engine: {} heads, windows {:#x}, built-in outputs {:#x}", s.heads, s.windows, s.internal);
    for p in ports {
        log!(
            "nvgpu {name}: output {:#x}: {} ({:x?}), {} on SOR {} (protocol {}), {}",
            p.display,
            p.connector.map_or("no connector", disp::connector_name),
            p.connector,
            if p.output.displayport() { "DisplayPort" } else { "HDMI/DVI" },
            p.output.sor,
            p.output.protocol,
            if p.connected { "MONITOR ATTACHED" } else { "nothing attached" }
        );
        for (i, line) in p.edid.chunks(32).enumerate() {
            log!("nvgpu {name}: EDID {:02x}: {}", i * 32, line.iter().map(|b| format!("{b:02x}")).collect::<String>());
        }
    }
}
