//! Log replay (logredo): bringing a volume whose log is still in use
//! (OS/2's JFS.IFS or Linux stopped without shutting it down) to the
//! state of its last committed transactions, as IBM's CHKDSK does before
//! it checks a JFS volume (UJFS.DLL `jfs_logredo`).
//!
//! The inline log is a ring of 4 KB pages from page 2; each record is its
//! data followed by a 36-byte descriptor, and records run on from page to
//! page (each page keeps an 8-byte header and trailer). The end of the
//! log is the page with the highest sequence number. Records are read
//! backwards from there to the address the newest sync point names (or
//! to a mount record):
//!
//! - COMMIT records collect the transactions that committed; records of
//!   any other transaction are passed over.
//! - REDOPAGE records hold after-images of parts of a metadata page
//!   (inode, xtree, dtree, directory index or EA pages, or a tree root in
//!   an inode, whose lines count from the root at offset 224, or 128 for
//!   a directory's index table root). Read newest first, only the newest
//!   image of each byte is applied.
//! - NOREDOPAGE (a page freed), NOREDOINOEXT (an inode extent freed) and
//!   NOREDOFILE, or an inode image with no links (a file deleted), keep
//!   older images of those pages and files from being applied.
//! - Inode images decide the inode map: the newest image of each inode
//!   says whether it is in use (links) and where its extent is.
//!
//! Directory pages written afresh get their free slot lists rebuilt
//! (`dtpg_resetFreeList` / `dtrt_resetFreeList`). Then the inode map is
//! set from the decisions above and its summaries and lists rebuilt; the
//! block map is rebuilt from what the tree owns by [`Volume::repair`],
//! which also sets counts right. The log is marked redone at the end
//! found and the volume clean. Map updates in the log (UPDATEMAP) are not
//! needed for that and are not read.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

use crate::layout::*;
use crate::{BlockDevice, Result, Volume};

/// What a replay did.
#[derive(Debug, Default, Clone)]
pub struct Replay {
    /// Log records read.
    pub records: u32,
    /// Page images applied (records that changed something).
    pub applied: u32,
    /// Metadata pages written.
    pub pages: u32,
    /// Log addresses (page * 4096 + offset) of the end of the log and of
    /// the sync point it was replayed back to.
    pub end: u32,
    pub sync: u32,
}

/// A metadata page being redone.
struct RPage {
    /// Its bytes (read when first needed), from block `addr`.
    data: Vec<u8>,
    /// Bytes an image newer than anything still to come has set.
    done: Vec<u8>,
    /// Every byte is done (the page was freed later).
    all: bool,
    dirty: bool,
}

impl RPage {
    fn is_done(&self, i: usize) -> bool {
        self.all || self.done.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0)
    }

    fn set_done(&mut self, i: usize) {
        if let Some(b) = self.done.get_mut(i / 8) {
            *b |= 1 << (i % 8);
        }
    }
}

/// What the log decided about the inode map.
#[derive(Default)]
pub(crate) struct ImapRedo {
    /// Inode -> (in use, its extent).
    pub inodes: BTreeMap<u32, (bool, Pxd)>,
    /// Inode extents freed: (IAG, extent index).
    pub freed_exts: BTreeSet<(u32, u32)>,
}

/// Replay state carried from [`Volume::redo_pages`] (before the maps are
/// mounted) to [`Volume::redo_finish`].
pub(crate) struct Redo {
    pub replay: Replay,
    pub imap: ImapRedo,
}

/// A place in the log, going backwards: `k` pages before the end page,
/// at byte `off` (8..=4088) of that page.
#[derive(Clone, Copy)]
struct Cursor {
    k: usize,
    off: usize,
}

const PDATA: usize = logpg::DATA_END - LOGPHDRSIZE;

impl Cursor {
    /// Bytes of record space between the end of the log and here.
    fn dist(&self) -> u64 {
        self.k as u64 * PDATA as u64 + (logpg::DATA_END - self.off) as u64
    }
}

/// The log, read backwards from its end page through pages of falling
/// sequence numbers.
struct LogReader {
    /// Device byte offset of log page 0.
    base: u64,
    /// Pages in the log.
    size: u32,
    /// Physical page numbers, the end page first.
    chain: Vec<u32>,
    seq: Vec<u32>,
    /// A few pages read recently.
    pages: BTreeMap<u32, Vec<u8>>,
    /// The chain cannot go further back.
    ended: bool,
}

/// A page's sequence number and end of records, reconciled from its
/// header and trailer as logredo's `setLogpage` does.
fn page_val(p: &[u8]) -> (u32, usize) {
    let (hp, tp) = (rd32(p, logpg::H_PAGE), rd32(p, logpg::T_PAGE));
    let (mut he, mut te) = (rd16(p, logpg::H_EOR), rd16(p, logpg::T_EOR));
    let mut seq = hp;
    if hp != tp {
        seq = if (hp.wrapping_sub(tp) as i32) < 1 { hp } else { tp };
        he = LOGPHDRSIZE as u16;
        te = he;
    }
    let eor = he.min(te) as usize;
    (seq, eor.clamp(LOGPHDRSIZE, logpg::DATA_END))
}

impl LogReader {
    fn prev_phys(&self, p: u32) -> u32 {
        if p <= 2 { self.size - 1 } else { p - 1 }
    }

    fn page<D: BlockDevice>(&mut self, v: &Volume<D>, p: u32) -> Result<&[u8]> {
        if !self.pages.contains_key(&p) {
            if self.pages.len() >= 16 {
                self.pages.clear();
            }
            let mut b = vec![0u8; LOGPSIZE];
            v.dev_read(self.base + p as u64 * LOGPSIZE as u64, &mut b)?;
            self.pages.insert(p, b);
        }
        Ok(&self.pages[&p])
    }

    /// Make chain[k] available; false if the log does not go back so far.
    fn reach<D: BlockDevice>(&mut self, v: &Volume<D>, k: usize) -> Result<bool> {
        while self.chain.len() <= k {
            if self.ended || self.chain.len() + 2 >= self.size as usize {
                self.ended = true;
                return Ok(false);
            }
            let last = *self.chain.last().unwrap();
            let want = self.seq.last().unwrap().wrapping_sub(1);
            let p = self.prev_phys(last);
            let (seq, _) = page_val(self.page(v, p)?);
            if seq != want {
                self.ended = true;
                return Ok(false);
            }
            self.chain.push(p);
            self.seq.push(seq);
        }
        Ok(true)
    }

    /// Read `out.len()` bytes ending at `cur`, moving it back.
    fn read_back<D: BlockDevice>(&mut self, v: &Volume<D>, cur: &mut Cursor, out: &mut [u8]) -> Result<()> {
        let mut need = out.len();
        while need > 0 {
            if cur.off <= LOGPHDRSIZE {
                if !self.reach(v, cur.k + 1)? {
                    return Err(corrupt!());
                }
                cur.k += 1;
                cur.off = logpg::DATA_END;
            }
            let n = need.min(cur.off - LOGPHDRSIZE);
            let p = self.chain[cur.k];
            let pg = self.page(v, p)?;
            out[need - n..need].copy_from_slice(&pg[cur.off - n..cur.off]);
            cur.off -= n;
            need -= n;
        }
        Ok(())
    }

    /// The cursor of log address `a`, if it is in the chain behind the
    /// end.
    fn locate<D: BlockDevice>(&mut self, v: &Volume<D>, a: u32) -> Result<Option<Cursor>> {
        let (p, off) = (a / LOGPSIZE as u32, (a % LOGPSIZE as u32) as usize);
        if !(LOGPHDRSIZE..=logpg::DATA_END).contains(&off) {
            return Ok(None);
        }
        let mut k = 0;
        loop {
            if !self.reach(v, k)? {
                return Ok(None);
            }
            if self.chain[k] == p {
                return Ok(Some(Cursor { k, off }));
            }
            k += 1;
        }
    }

    fn lsn(&self, c: Cursor) -> u32 {
        self.chain[c.k] * LOGPSIZE as u32 + c.off as u32
    }
}

impl<D: BlockDevice> Volume<D> {
    /// The inline log's location (device byte offset) and its superblock,
    /// if the volume has one in use: written records that were never
    /// redone.
    fn log_in_use(&self) -> Result<Option<(u64, Vec<u8>)>> {
        let lp = Pxd::read(&self.sb, sb::LOGPXD);
        if self.flags & flag::INLINELOG == 0 || lp.len == 0 {
            return Ok(None);
        }
        let base = lp.addr << self.l2bsize;
        let mut s = vec![0u8; LOGPSIZE];
        self.dev_read(base + LOGPSIZE as u64, &mut s)?;
        if rd32(&s, logsup::MAGIC) != LOGMAGIC || rd32(&s, logsup::STATE) == LOGREDONE {
            return Ok(None);
        }
        Ok(Some((base, s)))
    }

    /// Apply the log's committed page images. Runs before the maps are
    /// mounted (the inode and block map files may be among the pages);
    /// writes straight to the device.
    pub(crate) fn redo_pages(&mut self) -> Result<Option<Redo>> {
        let Some((base, lsup)) = self.log_in_use()? else { return Ok(None) };
        let lp = Pxd::read(&self.sb, sb::LOGPXD);
        let size = rd32(&lsup, logsup::SIZE);
        if size < 4 || size as u64 * LOGPSIZE as u64 != (lp.len as u64) << self.l2bsize {
            return Err(corrupt!());
        }
        let mut log = LogReader { base, size, chain: Vec::new(), seq: Vec::new(), pages: BTreeMap::new(), ended: false };
        // The end: the page with the highest sequence number (logredo
        // finds it by bisection: the numbers rise around the ring once).
        let mut best: Option<(u32, u32, usize)> = None;
        for p in 2..size {
            let (seq, eor) = page_val(log.page(self, p)?);
            if best.is_none_or(|(_, s, _)| seq.wrapping_sub(s) as i32 > 0) {
                best = Some((p, seq, eor));
            }
        }
        let (mut endp, mut endseq, mut eor) = best.ok_or_else(|| corrupt!())?;
        // No record ends in a page that has only the header: the end is in
        // the one before.
        let mut guard = 0;
        while eor <= LOGPHDRSIZE {
            let p = log.prev_phys(endp);
            let (seq, e) = page_val(log.page(self, p)?);
            if seq != endseq.wrapping_sub(1) || guard > size {
                return Err(corrupt!());
            }
            (endp, endseq, eor) = (p, seq, e);
            guard += 1;
        }
        log.chain.push(endp);
        log.seq.push(endseq);
        let end = Cursor { k: 0, off: eor };
        let mut rp = Replay { end: log.lsn(end), ..Default::default() };

        let mut committed: BTreeSet<u32> = BTreeSet::new();
        let mut nodofile: BTreeSet<(u32, u32)> = BTreeSet::new();
        let mut pages: BTreeMap<u64, RPage> = BTreeMap::new();
        let mut dtpages: BTreeSet<u64> = BTreeSet::new();
        let mut dtroots: BTreeSet<(u64, u32)> = BTreeSet::new();
        let mut imap = ImapRedo::default();
        let mut sync: Option<u64> = None;
        let mut cur = end;
        let mut rec = [0u8; LOGRDSIZE];
        let mut data = Vec::new();
        loop {
            let at = cur.dist();
            if sync.is_some_and(|s| at > s) {
                break;
            }
            let addr = log.lsn(cur);
            log.read_back(self, &mut cur, &mut rec)?;
            let len = rd16(&rec, lrd::LENGTH) as usize;
            if len > LOGPSIZE {
                return Err(corrupt!());
            }
            data.resize(len, 0);
            log.read_back(self, &mut cur, &mut data)?;
            rp.records += 1;
            let ty = rd16(&rec, lrd::TYPE);
            let tid = rd32(&rec, lrd::LOGTID);
            match ty {
                logrec::COMMIT => {
                    committed.insert(tid);
                }
                logrec::SYNCPT => {
                    if sync.is_none() {
                        let s = rd32(&rec, lrd::SYNC);
                        let d = if s == 0 {
                            at
                        } else {
                            match log.locate(self, s)? {
                                Some(c) => c.dist().max(at),
                                None => return Err(corrupt!()),
                            }
                        };
                        sync = Some(d);
                        rp.sync = if s == 0 { addr } else { s };
                    }
                }
                logrec::MOUNT => break,
                logrec::UPDATEMAP => {}
                logrec::REDOPAGE | logrec::NOREDOPAGE | logrec::NOREDOINOEXT | logrec::NOREDOFILE => {
                    if committed.contains(&tid) {
                        let changed = self.redo_record(ty, &rec, &data, &mut pages, &mut nodofile, &mut imap, &mut dtpages, &mut dtroots)?;
                        if changed {
                            rp.applied += 1;
                        }
                    }
                }
                _ => return Err(corrupt!()),
            }
            if sync.is_some_and(|s| at >= s) {
                break;
            }
        }
        if sync.is_none() {
            // No sync point in the whole log.
            return Err(corrupt!());
        }
        // Free slot lists of directory pages and roots that were redone.
        for a in &dtpages {
            if let Some(p) = pages.get_mut(a).filter(|p| p.dirty) {
                dtpg_reset_free_list(&mut p.data);
            }
        }
        for &(a, slot) in &dtroots {
            if let Some(p) = pages.get_mut(&a) {
                let o = slot as usize * DISIZE + di::ROOT;
                if p.dirty && o + DTROOTMAXSLOT * DTSLOTSIZE <= p.data.len() {
                    dtrt_reset_free_list(&mut p.data[o..o + DTROOTMAXSLOT * DTSLOTSIZE]);
                }
            }
        }
        for (&a, p) in &pages {
            if p.dirty {
                self.dev_write(a << self.l2bsize, &p.data)?;
                rp.pages += 1;
            }
        }
        Ok(Some(Redo { replay: rp, imap }))
    }

    /// The page at block `addr`, at least `len` bytes of it read.
    fn redo_page<'a>(&self, pages: &'a mut BTreeMap<u64, RPage>, addr: u64, len: usize) -> Result<&'a mut RPage> {
        let p = pages.entry(addr).or_insert_with(|| RPage { data: Vec::new(), done: Vec::new(), all: false, dirty: false });
        if p.data.len() < len && !p.all {
            if (addr << self.l2bsize) + len as u64 > self.dev.sector_count() * self.ss as u64 {
                return Err(corrupt!());
            }
            let have = p.data.len();
            let mut more = vec![0u8; len - have];
            self.dev_read((addr << self.l2bsize) + have as u64, &mut more)?;
            p.data.extend_from_slice(&more);
            p.done.resize(len.div_ceil(8), 0);
        }
        Ok(p)
    }

    /// One record of a committed transaction; true if it changed a page.
    #[allow(clippy::too_many_arguments)]
    fn redo_record(
        &self,
        ty: u16,
        rec: &[u8],
        data: &[u8],
        pages: &mut BTreeMap<u64, RPage>,
        nodofile: &mut BTreeSet<(u32, u32)>,
        imap: &mut ImapRedo,
        dtpages: &mut BTreeSet<u64>,
        dtroots: &mut BTreeSet<(u64, u32)>,
    ) -> Result<bool> {
        let fileset = rd32(rec, lrd::FILESET);
        let ino = rd32(rec, lrd::INODE);
        let pt = rd16(rec, lrd::PTYPE);
        let pxd = Pxd::read(rec, lrd::PXD);
        let bytes = (pxd.len as usize) << self.l2bsize;
        match ty {
            logrec::NOREDOFILE => {
                nodofile.insert((fileset, ino));
                return Ok(false);
            }
            logrec::NOREDOINOEXT => {
                let (iag, ext) = (rd32(rec, lrd::IAGNUM), rd32(rec, lrd::INOEXT_IDX));
                let nb = (INODE_EXTENT_SIZE >> self.l2bsize) as u64;
                let mut b = pxd.addr;
                while b < pxd.addr + nb.max(pxd.len as u64) {
                    let p = pages.entry(b).or_insert_with(|| RPage { data: Vec::new(), done: Vec::new(), all: false, dirty: false });
                    p.all = true;
                    b += self.nbperpage as u64;
                }
                // Unless a newer image already put an inode back there.
                let first = iag * INOSPERIAG + ext * INOSPEREXT;
                if !imap.inodes.range(first..first + INOSPEREXT).any(|(_, &(used, _))| used) {
                    imap.freed_exts.insert((iag, ext));
                }
                return Ok(false);
            }
            _ => {}
        }
        if pt & logpt::INODE == 0 && nodofile.contains(&(fileset, ino)) {
            return Ok(false);
        }
        if pxd.len == 0 || bytes > 1 << 20 {
            return Ok(false);
        }
        // Where the lines count from: a tree root in an inode, or the page.
        let rootbase = if pt & logpt::BTROOT != 0 {
            let slot = (ino & 7) as usize * DISIZE;
            Some(slot + if pt & logpt::DIR_XTREE != 0 { di::DIRTABLE } else { di::ROOT })
        } else {
            None
        };
        if ty == logrec::NOREDOPAGE {
            match rootbase {
                // Only that inode's root.
                Some(b) => {
                    let n = if pt & logpt::DIR_XTREE != 0 { di::ROOT - di::DIRTABLE } else { DISIZE - di::ROOT };
                    let p = self.redo_page(pages, pxd.addr, bytes.max(b + n))?;
                    for i in b..b + n {
                        p.set_done(i);
                    }
                }
                None => self.redo_page(pages, pxd.addr, 0)?.all = true,
            }
            return Ok(false);
        }
        // REDOPAGE.
        let l2 = rd16(rec, lrd::L2LINESIZE) as u32;
        if l2 > 12 {
            return Err(corrupt!());
        }
        let base = rootbase.unwrap_or(0);
        // The vectors: (data, offset/length in lines) ..., newest last.
        let mut vecs = Vec::new();
        let mut off = data.len();
        while off > 0 {
            if off < 4 {
                return Err(corrupt!());
            }
            let o = rd16(data, off - 4) as usize;
            let n = (rd16(data, off - 2) as usize) << l2;
            if n + 4 > off {
                return Err(corrupt!());
            }
            vecs.push((base + (o << l2), off - 4 - n, n));
            off -= 4 + n;
        }
        let need = vecs.iter().map(|&(d, _, n)| d + n).max().unwrap_or(0).max(bytes);
        if need > (1 << 20) {
            return Err(corrupt!());
        }
        let p = self.redo_page(pages, pxd.addr, need)?;
        if p.all {
            return Ok(false);
        }
        let mut changed = false;
        let mut xads = Vec::new();
        for &(dst, src, n) in &vecs {
            // Inode images: the newest of each inode decides it.
            if pt & logpt::INODE != 0 && rootbase.is_none() {
                let mut s = dst.next_multiple_of(DISIZE);
                while s + di::NLINK + 4 <= dst + n {
                    if !p.is_done(s) {
                        let d = &data[src + (s - dst)..];
                        let (fs, num, nlink) = (rd32(d, di::FILESET), rd32(d, di::NUMBER), rd32(d, di::NLINK));
                        if nlink == 0 {
                            nodofile.insert((fs, num));
                        }
                        if fs == FILESYSTEM_I && ino == FILESYSTEM_I {
                            imap.inodes.entry(num).or_insert((nlink != 0, Pxd::read(d, di::IXPXD)));
                        }
                    }
                    s += DISIZE;
                }
            }
            for i in 0..n {
                if !p.is_done(dst + i) {
                    p.data[dst + i] = data[src + i];
                    p.set_done(dst + i);
                    changed = true;
                    let e = dst + i - base;
                    if pt & logpt::XTREE != 0 && e % 16 == 0 && e >= XTENTRYSTART * 16 {
                        xads.push(e / 16);
                    }
                }
            }
        }
        // xads replayed lose their in-memory flags (new, extended), as
        // logredo clears them; past the tree's last entry (in a root, the
        // inline EA area) nothing is an xad.
        if !xads.is_empty() && base + 20 <= p.data.len() {
            let next = rd16(&p.data, base + 18) as usize;
            for x in xads {
                if x < next {
                    p.data[base + 16 * x] &= !3;
                }
            }
        }
        if changed {
            p.dirty = true;
            if pt & logpt::DTREE != 0 {
                if rootbase.is_some() {
                    dtroots.insert((pxd.addr, ino & 7));
                } else {
                    dtpages.insert(pxd.addr);
                }
            }
        }
        Ok(changed)
    }

    /// After the maps are mounted: the inode map from the log's
    /// decisions, the secondary aggregate inode table, the block map and
    /// counts from the tree (CHKDSK's repair), the log marked redone.
    pub(crate) fn redo_finish(&mut self, r: Redo) -> Result<Replay> {
        self.readonly = false;
        self.imap_redo(&r.imap)?;
        // Aggregate inodes into the secondary table too, all but the
        // aggregate inode map's, whose secondary copy maps a map of its own.
        for ino in [BMAP_I, LOG_I, BADBLOCK_I, FILESYSTEM_I] {
            let i = self.read_ait(ino, false)?;
            self.write_ait(&i)?;
        }
        self.fsi = self.read_ait(FILESYSTEM_I, false)?;
        self.bmap_pmap_from_wmap()?;
        self.flush()?;
        // The log: redone, ending where replay found its end.
        if let Some((base, mut s)) = self.log_in_use()? {
            wr32(&mut s, logsup::STATE, LOGREDONE);
            wr32(&mut s, logsup::END, r.replay.end);
            s[logsup::ACTIVE..logsup::ACTIVE + 32].fill(0);
            self.dev_write(base + LOGPSIZE as u64, &s)?;
        }
        let now = rd32(&self.sb, sb::TIME);
        self.repair(now)?;
        Ok(r.replay)
    }
}

/// Mark slot `s` used; false if it is out of range or used twice.
fn claim(used: &mut [bool], s: i8) -> bool {
    match usize::try_from(s).ok().filter(|&s| s < used.len()) {
        Some(s) if !used[s] => {
            used[s] = true;
            true
        }
        _ => false,
    }
}

/// Rebuild the free slot list of a dtree area: `area` holds `nslots`
/// slots of 32 bytes, the header in slot 0 (flag at 16, entries at 17,
/// free count 18, free list 19), the sorted table at byte `stbl`.
/// Returns false (and changes nothing) if the entries do not make sense.
fn reset_free_list(area: &mut [u8], nslots: usize, reserved: &[usize], stbl: usize) -> bool {
    let mut used = vec![false; nslots];
    used[0] = true;
    for &r in reserved {
        if r < nslots {
            used[r] = true;
        }
    }
    let leaf = area[16] & bt::LEAF != 0;
    let count = area[17] as i8;
    if count > 0 {
        for k in 0..count as usize {
            let s = area[stbl + k] as i8;
            if !claim(&mut used, s) {
                return false;
            }
            let o = s as usize * DTSLOTSIZE;
            let mut next = area[o + if leaf { 4 } else { 8 }] as i8;
            let mut guard = 0;
            while next != -1 {
                if !claim(&mut used, next) || guard > nslots {
                    return false;
                }
                next = area[next as usize * DTSLOTSIZE] as i8;
                guard += 1;
            }
        }
    }
    let free: Vec<usize> = (0..nslots).filter(|&s| !used[s]).collect();
    for (k, &s) in free.iter().enumerate() {
        area[s * DTSLOTSIZE] = free.get(k + 1).map_or(0xff, |&n| n as u8);
    }
    area[18] = free.len() as u8;
    area[19] = free.first().map_or(0xff, |&s| s as u8);
    true
}

/// A dtree page's free list (logredo's `dtpg_resetFreeList`).
fn dtpg_reset_free_list(page: &mut [u8]) -> bool {
    if page.len() < PSIZE.min(512) || page[16] & (bt::LEAF | bt::INTERNAL) == 0 {
        return false;
    }
    let maxslot = page[20] as usize;
    let stblindex = page[21] as usize;
    if maxslot == 0 || maxslot * DTSLOTSIZE > page.len() || stblindex == 0 || stblindex >= maxslot {
        return false;
    }
    let stbl_slots = maxslot.div_ceil(DTSLOTSIZE);
    let reserved: Vec<usize> = (stblindex..stblindex + stbl_slots).collect();
    reset_free_list(page, maxslot, &reserved, stblindex * DTSLOTSIZE)
}

/// A dtree root's free list (logredo's `dtrt_resetFreeList`).
fn dtrt_reset_free_list(root: &mut [u8]) -> bool {
    if root[16] & (bt::LEAF | bt::INTERNAL) == 0 {
        return false;
    }
    reset_free_list(root, DTROOTMAXSLOT, &[], 24)
}

/// Builds logs as the JFS log manager writes them (for the tests).
#[cfg(test)]
pub(crate) mod writer {
    use super::*;

    pub struct LogWriter {
        pub size: u32,
        pub pages: Vec<Vec<u8>>,
        /// Current physical page, sequence number and offset.
        pub page: u32,
        pub seq: u32,
        pub off: usize,
    }

    impl LogWriter {
        /// Continue a formatted log from its superblock's end.
        pub fn open(log: &[u8]) -> Self {
            let size = rd32(&log[LOGPSIZE..], logsup::SIZE);
            let pages: Vec<Vec<u8>> = log.chunks(LOGPSIZE).map(|c| c.to_vec()).collect();
            let end = rd32(&log[LOGPSIZE..], logsup::END);
            let page = end / LOGPSIZE as u32;
            let seq = rd32(&pages[page as usize], logpg::H_PAGE);
            LogWriter { size, pages, page, seq, off: (end % LOGPSIZE as u32) as usize }
        }

        fn seal(&mut self) {
            let (p, off) = (self.page as usize, self.off as u16);
            let pg = &mut self.pages[p];
            wr32(pg, logpg::H_PAGE, self.seq);
            wr32(pg, logpg::T_PAGE, self.seq);
            wr16(pg, logpg::H_EOR, off);
            wr16(pg, logpg::T_EOR, off);
        }

        fn next_page(&mut self) {
            self.page = if self.page == self.size - 1 { 2 } else { self.page + 1 };
            self.seq = self.seq.wrapping_add(1);
            self.off = LOGPHDRSIZE;
            let pg = &mut self.pages[self.page as usize];
            pg.fill(0xee);
            wr32(pg, logpg::H_PAGE, self.seq);
            wr32(pg, logpg::T_PAGE, self.seq);
            wr16(pg, logpg::H_EOR, LOGPHDRSIZE as u16);
            wr16(pg, logpg::T_EOR, LOGPHDRSIZE as u16);
        }

        fn put(&mut self, mut b: &[u8]) {
            while !b.is_empty() {
                if self.off >= logpg::DATA_END {
                    self.next_page();
                }
                let n = b.len().min(logpg::DATA_END - self.off);
                let o = self.off;
                self.pages[self.page as usize][o..o + n].copy_from_slice(&b[..n]);
                self.off += n;
                b = &b[n..];
            }
        }

        /// Write a record (its vectors, then the descriptor); returns its
        /// address (the end of the record).
        pub fn record(&mut self, lrd: &[u8; LOGRDSIZE], vecs: &[(u16, &[u8], u32)]) -> u32 {
            let mut lrd = *lrd;
            let mut len = 0;
            for &(off, d, l2) in vecs {
                self.put(d);
                let mut lvd = [0u8; 4];
                wr16(&mut lvd, 0, off);
                wr16(&mut lvd, 2, (d.len() >> l2) as u16);
                self.put(&lvd);
                len += d.len() + 4;
            }
            wr16(&mut lrd, lrd::LENGTH, len as u16);
            self.put(&lrd);
            let a = self.page * LOGPSIZE as u32 + self.off as u32;
            self.seal();
            if self.off >= logpg::DATA_END {
                self.next_page();
            }
            a
        }

        pub fn bytes(&self) -> Vec<u8> {
            self.pages.concat()
        }
    }
}
