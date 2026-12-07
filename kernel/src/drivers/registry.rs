//! Which driver runs each PCI function (docs/MODULES.md, "Driver
//! matching").
//!
//! Every PCI function is offered to one driver at most: first to the
//! loaded modules whose match table (`rs2_ddk::PciMatch`) covers it, in
//! the order they were loaded, then to the built-in drivers of
//! [`BUILTIN`] in order. A driver that declines (a module's probe returns
//! `PROBE_DECLINED`, a built-in's returns false) leaves the function to the
//! next one. Virtio functions nobody took go to the virtio driver
//! afterwards (it sets up all of them together).
//!
//! [`CLAIMS`] records who took what: the resource manager shows it, and
//! the second pass, for modules CONFIG.SYS loads ([`offer_free`]), only
//! offers what is still free.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::*;
use crate::fs::block::BlockDev;

/// What the storage drivers found, for the drive letters.
#[derive(Default)]
pub struct Storage {
    pub disks: Vec<Arc<dyn BlockDev>>,
    pub optical: Vec<Arc<dyn BlockDev>>,
    /// USB storage comes after the built-in drives.
    pub usb_disks: Vec<Arc<dyn BlockDev>>,
    pub usb_optical: Vec<Arc<dyn BlockDev>>,
}

/// A built-in PCI driver.
pub struct PciDriver {
    /// Its name in the log and the resource manager ("AHCI").
    pub name: &'static str,
    pub matches: fn(&pci::Device) -> bool,
    /// Set the function up; false: not this driver's after all.
    pub probe: fn(&pci::Device, &mut Storage) -> bool,
}

fn storage_units(found: &mut Storage, units: Vec<(Arc<dyn BlockDev>, bool)>) {
    for (dev, is_optical) in units {
        if is_optical { found.optical.push(dev) } else { found.disks.push(dev) }
    }
}

/// Sound: the first device that comes up is used.
fn attach_audio(found: Option<(crate::audio::Output, Option<crate::audio::Input>)>) -> bool {
    match found {
        Some((out, inp)) => {
            crate::audio::attach(out, inp);
            true
        }
        None => false,
    }
}

/// The built-in drivers, in the order they are tried.
pub static BUILTIN: &[PciDriver] = &[
    PciDriver {
        name: "AHCI",
        matches: |d| (d.class, d.subclass, d.progif) == (1, 6, 1),
        probe: |d, f| {
            for p in ahci::probe(d) {
                match p.kind {
                    ahci::Kind::Ata => f.disks.push(p),
                    ahci::Kind::Atapi => f.optical.push(p),
                }
            }
            true
        },
    },
    PciDriver {
        name: "IDE",
        matches: |d| (d.class, d.subclass) == (1, 1),
        probe: |d, f| {
            for dr in ide::probe(d) {
                match dr.kind {
                    ide::Kind::Ata => f.disks.push(dr),
                    ide::Kind::Atapi => f.optical.push(dr),
                }
            }
            true
        },
    },
    PciDriver {
        name: "XHCI",
        matches: |d| (d.class, d.subclass, d.progif) == (0x0c, 3, 0x30),
        probe: |d, f| {
            for (dev, is_optical) in xhci::probe(d) {
                if is_optical { f.usb_optical.push(dev) } else { f.usb_disks.push(dev) }
            }
            true
        },
    },
    PciDriver {
        name: "NVME",
        matches: |d| (d.class, d.subclass, d.progif) == (1, 8, 2),
        probe: |d, f| {
            for ns in nvme::probe(d) {
                f.disks.push(ns);
            }
            true
        },
    },
    PciDriver {
        name: "HDA",
        matches: |d| (d.class, d.subclass) == (4, 3) && !crate::audio::present(),
        probe: |d, _| {
            use crate::audio::{Input, Output};
            attach_audio(hda::probe(d).map(|(o, i)| (Output::Hda(o), i.map(Input::Hda))))
        },
    },
    PciDriver {
        name: "AC97",
        matches: |d| ac97::is_ac97(d) && !crate::audio::present(),
        probe: |d, _| {
            use crate::audio::{Input, Output};
            attach_audio(ac97::probe(d).map(|(o, i)| (Output::Ac97(o), i.map(Input::Ac97))))
        },
    },
    PciDriver {
        name: "ES1371",
        matches: |d| es137x::is_es137x(d) && !crate::audio::present(),
        probe: |d, _| {
            use crate::audio::{Input, Output};
            attach_audio(es137x::probe(d).map(|(o, i)| (Output::Es137x(o), i.map(Input::Es137x))))
        },
    },
    PciDriver {
        name: "E1000",
        matches: |d| e1000::model(d).is_some(),
        probe: |d, _| {
            e1000::probe(d);
            true
        },
    },
    PciDriver {
        name: "VMXNET3",
        matches: vmxnet3::is_vmxnet3,
        probe: |d, _| {
            vmxnet3::probe(d);
            true
        },
    },
    PciDriver {
        name: "MWIFIEX",
        matches: mwifiex::is_mwifiex,
        probe: |d, _| {
            mwifiex::probe(d);
            true
        },
    },
    PciDriver {
        name: "SVGA",
        matches: |d| (d.vendor, d.device) == (0x15ad, 0x0405),
        probe: |d, _| {
            svga::probe(d);
            true
        },
    },
    PciDriver {
        name: "IGFX",
        matches: igfx::is_igfx,
        probe: |d, _| {
            igfx::probe(d);
            true
        },
    },
    PciDriver {
        name: "VBOX",
        matches: vbox::is_vmmdev,
        probe: |d, _| {
            vbox::probe(d);
            true
        },
    },
    PciDriver {
        name: "PVSCSI",
        matches: |d| (d.vendor, d.device) == (0x15ad, 0x07c0),
        probe: |d, f| {
            storage_units(f, pvscsi::probe(d));
            true
        },
    },
    PciDriver {
        // LSI Logic 53c1030 and SAS1068 (MPT Fusion).
        name: "MPT",
        matches: |d| matches!((d.vendor, d.device), (0x1000, 0x0030 | 0x0054)),
        probe: |d, f| {
            storage_units(f, mpt::probe(d));
            true
        },
    },
];

/// Who runs a PCI function.
#[derive(Clone)]
pub struct Claim {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    /// A built-in driver's name, or a module's file name ("PCNET.KMD").
    pub driver: String,
    pub module: bool,
}

pub static CLAIMS: SpinLock<Vec<Claim>> = SpinLock::new(Vec::new());

/// The claim on `d`, if a driver took it.
pub fn claim_of(d: &pci::Device) -> Option<Claim> {
    CLAIMS.lock().iter().find(|c| (c.bus, c.dev, c.func) == (d.bus, d.dev, d.func)).cloned()
}

fn claim(d: &pci::Device, driver: &str, module: bool) {
    CLAIMS.lock().push(Claim { bus: d.bus, dev: d.dev, func: d.func, driver: String::from(driver), module });
}

fn ddk_device(d: &pci::Device) -> rs2_ddk::PciDevice {
    rs2_ddk::PciDevice {
        bus: d.bus,
        dev: d.dev,
        func: d.func,
        irq: d.irq,
        vendor: d.vendor,
        device: d.device,
        class: d.class,
        subclass: d.subclass,
        progif: d.progif,
        _reserved: 0,
    }
}

/// The PCI functions `drivers::init` found, for the second pass.
static FUNCTIONS: SpinLock<Vec<pci::Device>> = SpinLock::new(Vec::new());

/// Offer `d` to the modules (`mods`, from [`crate::kmod::pci_drivers`]),
/// then to the built-in drivers. Returns the driver that took it.
pub fn offer(d: &pci::Device, mods: &[crate::kmod::PciModule], found: &mut Storage) -> Option<String> {
    {
        let mut f = FUNCTIONS.lock();
        if !f.iter().any(|x| (x.bus, x.dev, x.func) == (d.bus, d.dev, d.func)) {
            f.push(*d);
        }
    }
    if claim_of(d).is_some() {
        return None;
    }
    if let Some(m) = offer_modules(d, mods) {
        return Some(m);
    }
    for b in BUILTIN.iter().filter(|b| (b.matches)(d)) {
        if (b.probe)(d, found) {
            claim(d, b.name, false);
            return Some(String::from(b.name));
        }
    }
    None
}

/// The second pass: offer every PCI function still without a driver to
/// the modules (after CONFIG.SYS loaded more). The built-in drivers had
/// their turn.
pub fn offer_free(mods: &[crate::kmod::PciModule]) {
    let free: Vec<pci::Device> = FUNCTIONS.lock().iter().filter(|d| claim_of(d).is_none()).copied().collect();
    for d in &free {
        offer_modules(d, mods);
    }
}

fn offer_modules(d: &pci::Device, mods: &[crate::kmod::PciModule]) -> Option<String> {
    let pd = ddk_device(d);
    for m in mods.iter().filter(|m| m.ids.iter().any(|id| id.matches(&pd))) {
        let r = unsafe { (m.probe)(&pd) };
        if r == rs2_ddk::PROBE_TAKEN {
            crate::println!("kmod: {} runs {} ({:04x}:{:04x})", m.file, d.bdf(), d.vendor, d.device);
            claim(d, &m.file, true);
            return Some(m.file.clone());
        }
        crate::println!("kmod: {} declined {}", m.file, d.bdf());
    }
    None
}

/// Mark virtio functions as the virtio driver's (it is given every
/// unclaimed one at once).
pub fn claim_virtio(devs: &[pci::Device]) {
    for d in devs {
        claim(d, "VIRTIO", false);
    }
}
