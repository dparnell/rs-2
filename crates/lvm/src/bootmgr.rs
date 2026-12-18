//! OS/2's Boot Manager as IBM's LVM, SETBOOT and the boot manager itself
//! keep it on disk (studied in Ghidra: LVM.DLL's Install_Boot_Manager,
//! Set_Boot_Manager_Options and its commit code, SETBOOT.EXE).
//!
//! The Boot Manager is a primary partition of type 0x0A, one cylinder
//! long, below cylinder 1024 and marked active, so that the MBR code
//! starts it. LVM names it `[ BOOT MANAGER ]`.
//!
//! ```text
//! sector 0  boot sector
//!   +0x03  "APJ&WN"        the OEM name, which SETBOOT checks
//!   +0x1C  u32             hidden sectors: the partition's start (rs2)
//!   +0x4B  u8 drive (0x80 + disk), u8 head, u8 sector | cylinder bits
//!          8-9 << 6, u8 cylinder: where the data sector is (IBM's
//!          SETBOOT reads and writes it there)
//! sector 1  data sector (settings)
//!   +0x00  the same drive and CHS address
//!   +0x06  u16 timeout in timer ticks (seconds * 18), 0xFFFF none
//!   +0x08  u8  system index: the slot holding the default (SETBOOT /X)
//!   +0x09  u8  1: advanced mode (SETBOOT /M:A), 0: normal
//!   +0x0A  u8  drive letter to start once (SETBOOT /IBD:d), 0 none
//!   +0x14  six 12-byte slots: an 8-character name (blank padded)
//!   +0x58  six 24-byte slots: u8 name length (0x14 for 20, or 8 when
//!          the 8-character name is the one), 3 bytes, a 20-character
//!          name (blank padded)
//! ```
//!
//! Slot 0 holds the default (LVM's "Set boot manager startup values" and
//! SETBOOT /0:name), slots 1-3 the others SETBOOT /X can pick, slot 4 the
//! name SETBOOT /IBA:name starts once; all-zero names are empty slots.
//! The menu lists the partitions whose DLA entry has its "on the Boot
//! Manager menu" flag set (IBM's LVM: "Bootable"), by volume name, else
//! partition name.
//!
//! rs2's Boot Manager is rs2's own code: its BIOS loader image
//! (`RS2\BOOT\BIOSBOOT.BIN`, from `boot-bios/`) holds a standard MBR at
//! byte 512, the Boot Manager's boot sector at byte 1024 and the loader
//! from byte 2048; the loader goes into the partition from sector 2 and,
//! started by that boot sector, shows the menu.

use super::*;

pub const BM_TYPE: u8 = 0x0a;
pub const BM_NAME: &str = "[ BOOT MANAGER ]";
pub const OEM: &[u8; 6] = b"APJ&WN";
/// IBM's timer ticks per second.
pub const TICKS: u16 = 18;
pub const SLOTS: usize = 6;
/// The slot SETBOOT /IBA:name fills: started once.
pub const IBA_SLOT: usize = 4;
/// Where the pieces are in rs2's BIOSBOOT.BIN.
pub const IMG_STD_MBR: usize = 512;
pub const IMG_BM_BOOT: usize = 1024;
pub const IMG_LOADER: usize = 2048;
/// The loader's first sector in the Boot Manager partition.
pub const LOADER_SECTOR: u64 = 2;
/// The highest sector a Boot Manager may end at (cylinder 1024).
pub const BIOS_LIMIT: u64 = 1024 * CYLINDER;

/// The data sector.
#[derive(Clone, PartialEq, Debug)]
pub struct BmData(pub [u8; SECTOR]);

impl Default for BmData {
    fn default() -> BmData {
        BmData::new()
    }
}

fn trim(b: &[u8]) -> String {
    let n = b.iter().rposition(|&c| c != b' ' && c != 0).map_or(0, |i| i + 1);
    b[..n].iter().map(|&c| c as char).collect()
}

impl BmData {
    /// Defaults: a 30-second timeout, normal mode, no names.
    pub fn new() -> BmData {
        let mut d = BmData([0; SECTOR]);
        d.set_timeout(Some(30));
        d
    }

    pub fn parse(s: &[u8]) -> BmData {
        let mut d = BmData([0; SECTOR]);
        d.0.copy_from_slice(&s[..SECTOR]);
        d
    }

    /// Seconds, None for no timeout.
    pub fn timeout(&self) -> Option<u16> {
        match le16(&self.0, 6) {
            0xffff => None,
            t => Some(t / TICKS),
        }
    }

    pub fn set_timeout(&mut self, s: Option<u16>) {
        let t = s.map_or(0xffff, |s| s.min(999) * TICKS);
        self.0[6..8].copy_from_slice(&t.to_le_bytes());
    }

    pub fn index(&self) -> usize {
        self.0[8] as usize
    }

    pub fn set_index(&mut self, i: usize) {
        self.0[8] = i as u8;
    }

    pub fn advanced(&self) -> bool {
        self.0[9] != 0
    }

    pub fn set_advanced(&mut self, a: bool) {
        self.0[9] = a as u8;
    }

    /// The drive letter to start once, 0 for none.
    pub fn ibd(&self) -> u8 {
        self.0[10]
    }

    pub fn set_ibd(&mut self, l: u8) {
        self.0[10] = l.to_ascii_uppercase();
    }

    /// Slot `i`'s name; the 8-character one when the length byte says so
    /// (an FDISK-era setting) or only it is there.
    pub fn name(&self, i: usize) -> Option<String> {
        if i >= SLOTS {
            return None;
        }
        let short = &self.0[0x14 + i * 12..0x1c + i * 12];
        let len = self.0[0x58 + i * 0x18];
        let long = &self.0[0x5c + i * 0x18..0x70 + i * 0x18];
        let n = if long[0] != 0 && (len == 0x14 || short[0] == 0) { trim(long) } else { trim(short) };
        (!n.is_empty()).then_some(n)
    }

    /// Set (or with None clear) slot `i`, as SETBOOT and LVM do: the
    /// 20-character name and its first 8 characters, blank padded.
    pub fn set_name(&mut self, i: usize, name: Option<&str>) {
        if i >= SLOTS {
            return;
        }
        let (s, l) = (0x14 + i * 12, 0x5c + i * 0x18);
        match name {
            Some(n) => {
                self.0[s..s + 8].fill(b' ');
                self.0[l..l + 20].fill(b' ');
                for (k, c) in n.chars().take(20).enumerate() {
                    if k < 8 {
                        self.0[s + k] = c as u32 as u8;
                    }
                    self.0[l + k] = c as u32 as u8;
                }
                self.0[0x58 + i * 0x18] = 0x14;
            }
            None => {
                self.0[s..s + 8].fill(0);
                self.0[l..l + 20].fill(0);
                self.0[0x58 + i * 0x18] = 0;
            }
        }
    }

    /// The default: the name in the slot the system index picks.
    pub fn default_name(&self) -> Option<String> {
        self.name(self.index())
    }

    /// Where the data sector is: BIOS drive and CHS.
    pub fn set_location(&mut self, drive: u8, lba: u64) {
        self.0[0] = drive;
        self.0[1..4].copy_from_slice(&chs(lba));
    }
}

/// A name from a slot against a menu entry's name: blanks at the end
/// and case do not count; an 8-character name matches its first 8.
pub fn name_matches(slot: &str, entry: &str) -> bool {
    let e = entry.trim_end();
    let s = slot.trim_end();
    e.eq_ignore_ascii_case(s) || (s.len() == 8 && e.len() > 8 && e.is_char_boundary(8) && e[..8].eq_ignore_ascii_case(s))
}

/// CHS bytes (head, sector | cylinder bits 8-9 << 6, cylinder) of a
/// sector in rs2's 255-head, 63-sector geometry; all ones above
/// cylinder 1023.
pub fn chs(lba: u64) -> [u8; 3] {
    let c = lba / CYLINDER;
    if c > 1023 {
        return [0xfe, 0xff, 0xff];
    }
    let h = (lba / SPT) % HEADS;
    let s = lba % SPT + 1;
    [h as u8, ((c >> 2) & 0xc0) as u8 | s as u8, c as u8]
}

/// The name a partition has on the menu: its volume's, else its own.
pub fn menu_name(p: &Partition) -> String {
    match p.volume() {
        Some(v) if !v.volume_name.is_empty() => v.volume_name.clone(),
        _ => p.name.clone(),
    }
}

/// An image that holds rs2's Boot Manager pieces.
pub fn image_ok(image: &[u8]) -> bool {
    image.len() > IMG_LOADER + 2048 && &image[IMG_BM_BOOT + 3..IMG_BM_BOOT + 9] == OEM && image[IMG_BM_BOOT + 510..IMG_BM_BOOT + 512] == [0x55, 0xaa]
}

impl Layout {
    /// The Boot Manager partition.
    pub fn boot_manager(&self) -> Option<usize> {
        self.parts.iter().position(|p| p.kind == Kind::Primary && p.mbr_type == BM_TYPE)
    }

    /// Add a Boot Manager partition: one cylinder in the first free
    /// primary space below cylinder 1024, active. Returns its index; then
    /// [`Layout::write`] and [`write_boot_manager`].
    pub fn install_boot_manager(&mut self, seed: &mut u32) -> Result<usize> {
        if self.scheme == Scheme::Gpt {
            return Err(Error::NotSupported);
        }
        if self.boot_manager().is_some() {
            return Err(Error::InUse);
        }
        if self.primaries_used() >= 4 {
            return Err(Error::TableFull);
        }
        let f = self.free(false).into_iter().find(|f| f.start + CYLINDER <= BIOS_LIMIT && f.count >= CYLINDER - SPT).ok_or(Error::NoSpace)?;
        let start = f.start;
        let count = (start / CYLINDER + 1) * CYLINDER - start;
        if count > f.count {
            return Err(Error::NoSpace);
        }
        if self.scheme == Scheme::Empty {
            self.scheme = Scheme::Mbr;
        }
        let dla = DlaEntry { partition_serial: serial(seed), size: count as u32, start: start as u32, partition_name: String::from(BM_NAME), ..Default::default() };
        for p in &mut self.parts {
            p.active = false;
        }
        self.parts.push(Partition {
            kind: Kind::Primary,
            start,
            count,
            mbr_type: BM_TYPE,
            active: true,
            gpt_type: [0; 16],
            guid: [0; 16],
            name: String::from(BM_NAME),
            dla: Some(dla),
        });
        self.parts.sort_by_key(|p| p.start);
        Ok(self.parts.iter().position(|p| p.start == start).unwrap())
    }

    /// Put partition `i` on the Boot Manager menu or take it off. As
    /// IBM's LVM: a primary partition outside any volume, or a volume.
    pub fn set_on_menu(&mut self, i: usize, on: bool) -> Result<()> {
        let p = self.parts.get_mut(i).ok_or(Error::NotFound)?;
        if p.kind == Kind::Gpt || p.mbr_type == BM_TYPE || (on && p.kind == Kind::Logical && p.volume().is_none()) {
            return Err(Error::NotSupported);
        }
        let name = p.name.clone();
        let d = p.dla.get_or_insert_with(|| DlaEntry { partition_name: name, ..Default::default() });
        d.on_boot_menu = on;
        Ok(())
    }

    /// The partitions on the menu, in disk order.
    pub fn menu(&self) -> Vec<usize> {
        (0..self.parts.len()).filter(|&i| self.parts[i].mbr_type != BM_TYPE && self.parts[i].dla.as_ref().is_some_and(|d| d.on_boot_menu)).collect()
    }
}

/// Write the Boot Manager into partition `p` of disk `d` (BIOS drive
/// `drive`) from rs2's loader image: its boot sector, the data sector
/// (`data`, or the one already there if it is a Boot Manager's, else
/// the defaults) and the loader. An MBR without boot code (or with rs2's
/// GPT loader code) gets the standard one, which starts the active
/// partition.
pub fn write_boot_manager(d: &dyn Disk, p: &Partition, drive: u8, image: &[u8], data: Option<&BmData>) -> Result<()> {
    if !image_ok(image) || p.mbr_type != BM_TYPE {
        return Err(Error::NotSupported);
    }
    let mut loader = image[IMG_LOADER..].to_vec();
    loader.resize(loader.len().next_multiple_of(SECTOR), 0);
    if LOADER_SECTOR + (loader.len() / SECTOR) as u64 > p.count {
        return Err(Error::NoSpace);
    }
    let data = match data {
        Some(x) => x.clone(),
        None => read_data(d, p).unwrap_or_default(),
    };
    let mut data = data;
    // Boot sector +0x4B and data sector +0: drive and CHS of the data
    // sector (sector 1), as in IBM's image; IBM's SETBOOT reads and
    // writes the data sector there.
    data.set_location(drive, p.start + 1);
    let mut boot = image[IMG_BM_BOOT..IMG_BM_BOOT + SECTOR].to_vec();
    boot[0x18..0x1a].copy_from_slice(&(SPT as u16).to_le_bytes());
    boot[0x1a..0x1c].copy_from_slice(&(HEADS as u16).to_le_bytes());
    put32(&mut boot, 0x1c, p.start as u32);
    put32(&mut boot, 0x20, p.count as u32);
    boot[0x4b] = drive;
    boot[0x4c..0x4f].copy_from_slice(&chs(p.start + 1));
    put64(&mut loader, 8, p.start + LOADER_SECTOR);
    d.write(p.start + LOADER_SECTOR, &loader).map_err(Error::Io)?;
    d.write(p.start + 1, &data.0).map_err(Error::Io)?;
    d.write(p.start, &boot).map_err(Error::Io)?;
    // No boot code, or rs2's GPT one (which loads the loader from the
    // sector at byte 432): the standard MBR code instead.
    let mut mbr = rd(d, 0)?;
    if mbr[..440].iter().all(|&b| b == 0) || mbr[..432] == image[..432] {
        mbr[..440].copy_from_slice(&image[IMG_STD_MBR..IMG_STD_MBR + 440]);
        d.write(0, &mbr).map_err(Error::Io)?;
    }
    Ok(())
}

/// The data sector of the Boot Manager in partition `p`; NotFound if the
/// partition holds none (no "APJ&WN" in its boot sector).
pub fn read_data(d: &dyn Disk, p: &Partition) -> Result<BmData> {
    let boot = rd(d, p.start)?;
    if &boot[3..9] != OEM {
        return Err(Error::NotFound);
    }
    Ok(BmData::parse(&rd(d, p.start + 1)?))
}

pub fn write_data(d: &dyn Disk, p: &Partition, data: &BmData) -> Result<()> {
    d.write(p.start + 1, &data.0).map_err(Error::Io)
}

/// Take the Boot Manager off disk `d`: its boot sector cleared (so no
/// SETBOOT finds it), the partition deleted. Then [`Layout::write`].
pub fn remove_boot_manager(d: &dyn Disk, l: &mut Layout) -> Result<()> {
    let i = l.boot_manager().ok_or(Error::NotFound)?;
    d.write(l.parts[i].start, &[0u8; SECTOR]).map_err(Error::Io)?;
    l.delete(i)
}
