//! Resources straight from an executable file (without loading it): the
//! (type, name) list and a resource's bytes, for LX (from the object's
//! pages, decoded) and NE (OS/2 resource segments, the last ones of the
//! segment table).

use alloc::vec::Vec;

use crate::{lx, ne, Format};

/// The (type, name) ids of the resources in `data`.
pub fn list(data: &[u8]) -> Vec<(u16, u16)> {
    match crate::detect(data) {
        Ok(Format::Lx { header }) => lx::Module::parse(data, header)
            .ok()
            .and_then(|m| m.resources().ok())
            .map(|v| v.into_iter().map(|r| (r.type_id, r.name_id)).collect())
            .unwrap_or_default(),
        Ok(Format::Ne { header }) => ne_table(data, header).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn ne_table(data: &[u8], header: usize) -> Option<Vec<(u16, u16)>> {
    let m = ne::Module::parse(data, header).ok()?;
    let table = header + m.header.resource_table as usize;
    let mut v = Vec::new();
    for i in 0..m.header.resource_count as usize {
        let o = table + i * 4;
        let t = u16::from_le_bytes([*data.get(o)?, *data.get(o + 1)?]);
        let n = u16::from_le_bytes([*data.get(o + 2)?, *data.get(o + 3)?]);
        v.push((t, n));
    }
    Some(v)
}

/// A Windows program's resources of type `ty` (an NE file for Windows,
/// whose resource table has its own layout: the alignment shift, then
/// per type its ID | 0x8000, a count, 4 reserved bytes and 12-byte
/// entries of offset and length in alignment units, flags and ID):
/// (ID, bytes) in table order, named ones with ID 0. A 32-bit Windows
/// program's (PE) come from its resource directory. Empty for anything
/// else.
pub fn windows(data: &[u8], ty: u16) -> Vec<(u16, &[u8])> {
    match crate::detect(data) {
        Ok(Format::Pe { header }) => pe_table(data, header, ty).unwrap_or_default(),
        _ => windows_table(data, ty).unwrap_or_default(),
    }
}

/// A PE file's resources of type `ty`: the resource directory (data
/// directory 2), its type level, then each name (the named ones first,
/// as the directory keeps them, which is how ExtractIcon counts) and that
/// name's first language.
fn pe_table(data: &[u8], header: usize, ty: u16) -> Option<Vec<(u16, &[u8])>> {
    let w = |o: usize| Some(u16::from_le_bytes([*data.get(o)?, *data.get(o + 1)?]));
    let d = |o: usize| Some(u32::from_le_bytes([*data.get(o)?, *data.get(o + 1)?, *data.get(o + 2)?, *data.get(o + 3)?]));
    let nsec = w(header + 6)? as usize;
    let opt = header + 24;
    let opt_size = w(header + 20)? as usize;
    let dirs = match w(opt)? {
        0x10b => opt + 96,
        0x20b => opt + 112,
        _ => return None,
    };
    if opt_size < dirs - opt + 3 * 8 {
        return None;
    }
    let rsrc_rva = d(dirs + 2 * 8)?;
    if rsrc_rva == 0 {
        return None;
    }
    let sections = opt + opt_size;
    // A virtual address's place in the file.
    let at = |rva: u32| -> Option<usize> {
        for i in 0..nsec {
            let s = sections + i * 40;
            let (vsize, va, raw, ptr) = (d(s + 8)?, d(s + 12)?, d(s + 16)?, d(s + 20)?);
            if rva >= va && rva < va + vsize.max(raw) {
                return Some((ptr + (rva - va)) as usize);
            }
        }
        None
    };
    let root = at(rsrc_rva)?;
    // A directory's entries: (name or ID word, offset word).
    let entries = |dir: usize| -> Option<Vec<(u32, u32)>> {
        let n = w(dir + 12)? as usize + w(dir + 14)? as usize;
        (0..n.min(4096)).map(|i| Some((d(dir + 16 + i * 8)?, d(dir + 20 + i * 8)?))).collect()
    };
    let (_, types) = entries(root)?.into_iter().find(|&(id, off)| id == ty as u32 && off & 0x8000_0000 != 0)?;
    let mut v = Vec::new();
    for (name, off) in entries(root + (types & 0x7fff_ffff) as usize)? {
        let mut off = off;
        // Down to the first language's data entry.
        while off & 0x8000_0000 != 0 {
            let Some(&(_, o)) = entries(root + (off & 0x7fff_ffff) as usize)?.first() else { break };
            off = o;
        }
        if off & 0x8000_0000 != 0 {
            continue;
        }
        let e = root + off as usize;
        let (rva, size) = (d(e)?, d(e + 4)? as usize);
        if let Some(b) = at(rva).and_then(|f| data.get(f..f + size)) {
            v.push((if name & 0x8000_0000 != 0 { 0 } else { name as u16 }, b));
        }
    }
    Some(v)
}

/// Where a PE file's section with the resource directory is in the file
/// (offset and length), from the file's first bytes (its headers). None
/// for another kind of file, or one without resources.
pub fn pe_section(data: &[u8]) -> Option<(u32, u32)> {
    let Ok(crate::Format::Pe { header }) = crate::detect(data) else { return None };
    let w = |o: usize| Some(u16::from_le_bytes([*data.get(o)?, *data.get(o + 1)?]));
    let d = |o: usize| Some(u32::from_le_bytes([*data.get(o)?, *data.get(o + 1)?, *data.get(o + 2)?, *data.get(o + 3)?]));
    let opt = header + 24;
    let dirs = opt + if w(opt)? == 0x20b { 112 } else { 96 };
    let rva = d(dirs + 2 * 8)?;
    if rva == 0 {
        return None;
    }
    let sections = opt + w(header + 20)? as usize;
    (0..w(header + 6)? as usize).find_map(|i| {
        let s = sections + i * 40;
        let (vsize, va, raw, ptr) = (d(s + 8)?, d(s + 12)?, d(s + 16)?, d(s + 20)?);
        (rva >= va && rva - va < vsize.max(raw)).then_some((ptr, raw))
    })
}

fn windows_table(data: &[u8], ty: u16) -> Option<Vec<(u16, &[u8])>> {
    let w = |o: usize| Some(u16::from_le_bytes([*data.get(o)?, *data.get(o + 1)?]));
    let Ok(Format::Ne { header }) = crate::detect(data) else { return None };
    // Target OS 1 is OS/2 (resources as segments); 2 Windows, 0 unknown.
    if *data.get(header + 0x36)? == 1 || w(header + 0x24)? == w(header + 0x26)? {
        return None;
    }
    let table = header + w(header + 0x24)? as usize;
    let shift = w(table)? as u32;
    let mut v = Vec::new();
    let mut p = table + 2;
    loop {
        let tid = w(p)?;
        if tid == 0 {
            return Some(v);
        }
        let count = w(p + 2)? as usize;
        p += 8;
        for _ in 0..count {
            if tid == 0x8000 | ty {
                let off = (w(p)? as usize) << shift;
                let len = (w(p + 2)? as usize) << shift;
                let id = w(p + 6)?;
                if let Some(b) = data.get(off..off + len) {
                    v.push((if id & 0x8000 != 0 { id & 0x7fff } else { 0 }, b));
                }
            }
            p += 12;
        }
    }
}

/// The bytes of resource (`ty`, `name`).
pub fn get(data: &[u8], ty: u16, name: u16) -> Option<Vec<u8>> {
    match crate::detect(data).ok()? {
        Format::Lx { header } => {
            let m = lx::Module::parse(data, header).ok()?;
            let r = m.resources().ok()?.into_iter().find(|r| r.type_id == ty && r.name_id == name)?;
            let obj = *m.objects().ok()?.get((r.object as usize).checked_sub(1)?)?;
            let ps = m.header.page_size.max(1) as usize;
            let (start, end) = (r.offset as usize, r.offset as usize + r.size as usize);
            if r.size > 16 << 20 {
                return None;
            }
            let mut out = Vec::with_capacity(r.size as usize);
            let mut page = alloc::vec![0u8; ps];
            for p in start / ps..end.div_ceil(ps) {
                if p as u32 >= obj.page_count {
                    break;
                }
                m.load_page(obj.page_index + p as u32, &mut page).ok()?;
                let a = start.max(p * ps) - p * ps;
                let b = end.min((p + 1) * ps) - p * ps;
                out.extend_from_slice(&page[a..b]);
            }
            (out.len() == r.size as usize).then_some(out)
        }
        Format::Ne { header } => {
            let m = ne::Module::parse(data, header).ok()?;
            let t = ne_table(data, header)?;
            let i = t.iter().position(|&(a, b)| a == ty && b == name)?;
            let segs = m.segments().ok()?;
            let first = segs.len().checked_sub(t.len())?;
            let seg = segs.get(first + i)?;
            m.segment_data(seg).ok().map(|d| d.to_vec())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    #[test]
    fn toolkit_sample_icon() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/media/boot/toolkit/os2tk45/samples/pm/controls/style.exe");
        let Ok(data) = std::fs::read(p) else { return };
        let l = super::list(&data);
        // ICON IDR_MAIN etc.: RT_POINTER (1) resources.
        assert!(l.iter().any(|&(t, _)| t == 1), "{l:?}");
        let (t, n) = *l.iter().find(|&&(t, _)| t == 1).unwrap();
        let b = super::get(&data, t, n).unwrap();
        assert_eq!(&b[..2], b"BA");
        let i = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/media/boot/toolkit/os2tk45/samples/pm/controls/sty_main.ico")).unwrap();
        assert!(l.iter().any(|&(t, n)| t == 1 && super::get(&data, t, n).as_deref() == Some(&i[..])), "the main icon is in the EXE as it is in the .ICO");
    }
}
