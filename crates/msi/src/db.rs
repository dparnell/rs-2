//! The database: the string pool, the tables (from `_Tables`, `_Columns`
//! and each table's stream, stored a column at a time), the other streams
//! (Binary and Icon data, cabinets), substorages (transforms, nested
//! packages) and the summary information.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cfb::{self, Storage};
use crate::summary::Summary;

pub const T_VALID: u16 = 0x0100;
pub const T_LOCALIZABLE: u16 = 0x0200;
pub const T_STRING: u16 = 0x0800;
pub const T_NULLABLE: u16 = 0x1000;
pub const T_KEY: u16 = 0x2000;
pub const T_TEMPORARY: u16 = 0x4000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Null,
    Int(i32),
    Str(String),
    /// A stream column's cell: the stream's name ("Table.key").
    Stream(String),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    pub fn as_str(&self) -> &str {
        match self {
            Value::Str(s) => s,
            _ => "",
        }
    }
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    /// As MsiRecordGetString gives it.
    pub fn to_text(&self) -> String {
        match self {
            Value::Null | Value::Stream(_) => String::new(),
            Value::Int(i) => i.to_string(),
            Value::Str(s) => s.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    /// The _Columns type: width in the low byte and the T_ bits.
    pub ty: u16,
}

impl Column {
    pub fn is_string(&self) -> bool {
        self.ty & T_STRING != 0 && !self.is_stream()
    }
    pub fn is_stream(&self) -> bool {
        self.ty & !T_NULLABLE & !T_KEY & !T_TEMPORARY & !T_LOCALIZABLE == T_STRING | T_VALID
    }
    pub fn is_key(&self) -> bool {
        self.ty & T_KEY != 0
    }
    pub fn nullable(&self) -> bool {
        self.ty & T_NULLABLE != 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub cols: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub temporary: bool,
    /// MSI's hold count (ALTER TABLE ... HOLD/FREE) for temporary tables.
    pub hold: i32,
}

impl Table {
    pub fn col(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.name == name)
    }
    pub fn keys(&self) -> Vec<usize> {
        let k: Vec<usize> = (0..self.cols.len()).filter(|&i| self.cols[i].is_key()).collect();
        if k.is_empty() { (0..self.cols.len().min(1)).collect() } else { k }
    }
    /// The row whose primary key is `key`.
    pub fn find(&self, key: &[Value]) -> Option<usize> {
        let ks = self.keys();
        self.rows.iter().position(|r| ks.iter().zip(key).all(|(&k, v)| r[k] == *v))
    }
    /// The name of a stream column's stream for a row: the table and the
    /// key values joined with '.'.
    pub fn stream_name(&self, name: &str, row: &[Value]) -> String {
        let mut s = String::from(name);
        for k in self.keys() {
            s.push('.');
            s.push_str(&row[k].to_text());
        }
        s
    }
}

#[derive(Debug, Clone, Default)]
pub struct Database {
    pub codepage: u32,
    pub tables: BTreeMap<String, Table>,
    /// Streams that are not tables, by unpacked name ("Binary.foo").
    pub streams: BTreeMap<String, Vec<u8>>,
    /// Substorages: transforms and nested packages, by name.
    pub storages: BTreeMap<String, Storage>,
    pub summary: Summary,
    pub clsid: [u8; 16],
}

// Windows-1252's 0x80..0x9F.
const CP1252: [u16; 32] = [
    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90,
    0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
];

/// Bytes of a package's code page as text. UTF-8 for 65001; Windows-1252
/// for 1252 and the neutral 0; Latin-1 for others (the rare DBCS packages
/// keep their ASCII right).
pub fn decode(cp: u32, b: &[u8]) -> String {
    if cp == 65001 {
        return String::from_utf8_lossy(b).into_owned();
    }
    b.iter()
        .map(|&c| if (0x80..0xA0).contains(&c) && (cp == 1252 || cp == 0) { char::from_u32(CP1252[c as usize - 0x80] as u32).unwrap() } else { c as char })
        .collect()
}

pub fn encode(cp: u32, s: &str) -> Vec<u8> {
    if cp == 65001 {
        return s.as_bytes().to_vec();
    }
    s.chars()
        .map(|ch| {
            let c = ch as u32;
            if c < 0x80 || (0xA0..0x100).contains(&c) {
                c as u8
            } else if let Some(i) = CP1252.iter().position(|&x| x as u32 == c) {
                0x80 + i as u8
            } else if c < 0x100 {
                c as u8
            } else {
                b'?'
            }
        })
        .collect()
}

/// The string pool: index 0 is the null string.
pub struct Pool {
    pub strings: Vec<String>,
    pub codepage: u32,
    pub long_refs: bool,
}

impl Pool {
    pub fn read(pool: &[u8], data: &[u8]) -> Option<Pool> {
        if pool.len() < 4 {
            return Some(Pool { strings: alloc::vec![String::new()], codepage: 0, long_refs: false });
        }
        let h = u32::from_le_bytes([pool[0], pool[1], pool[2], pool[3]]);
        let codepage = h & 0x7FFF_FFFF;
        let long_refs = h & 0x8000_0000 != 0;
        let mut strings = alloc::vec![String::new()];
        let mut o = 4;
        let mut p = 0usize;
        while o + 4 <= pool.len() {
            let mut len = u16::from_le_bytes([pool[o], pool[o + 1]]) as usize;
            let refs = u16::from_le_bytes([pool[o + 2], pool[o + 3]]);
            o += 4;
            if len == 0 && refs != 0 {
                // A long string: its length is the next entry.
                if o + 4 > pool.len() {
                    return None;
                }
                len = u32::from_le_bytes([pool[o], pool[o + 1], pool[o + 2], pool[o + 3]]) as usize;
                o += 4;
            }
            let s = data.get(p..p + len)?;
            strings.push(decode(codepage, s));
            p += len;
        }
        Some(Pool { strings, codepage, long_refs })
    }
    pub fn get(&self, i: u32) -> &str {
        self.strings.get(i as usize).map(|s| s.as_str()).unwrap_or("")
    }
    fn width(&self) -> usize {
        if self.long_refs { 3 } else { 2 }
    }
}

fn int_at(b: &[u8], o: usize, w: usize) -> u32 {
    let mut v = 0u32;
    for i in 0..w {
        v |= (b[o + i] as u32) << (8 * i);
    }
    v
}

impl Database {
    pub fn open(bytes: &[u8]) -> Option<Database> {
        let st = cfb::read(bytes)?;
        Database::from_storage(st)
    }

    /// The tables and streams of a storage (a package, or a transform).
    /// Takes the storage apart: a package's cabinet can be most of it.
    pub fn from_storage(st: Storage) -> Option<Database> {
        let mut raw: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut db = Database { clsid: st.clsid, ..Default::default() };
        for (n, d) in st.streams {
            let (name, table) = cfb::decode_name(&n);
            if table {
                raw.insert(name, d);
            } else if n.starts_with('\u{5}') {
                if n == "\u{5}SummaryInformation" {
                    db.summary = Summary::read(&d).unwrap_or_default();
                }
            } else {
                db.streams.insert(name, d);
            }
        }
        for (n, s) in st.storages {
            db.storages.insert(cfb::decode_name(&n).0, s);
        }
        let empty = Vec::new();
        let pool = Pool::read(raw.get("_StringPool").unwrap_or(&empty), raw.get("_StringData").unwrap_or(&empty))?;
        db.codepage = pool.codepage;
        let sw = pool.width();
        // _Columns: Table (string), Number (i2), Name (string), Type (i2).
        let c = raw.get("_Columns").unwrap_or(&empty);
        let n = c.len() / (2 * sw + 4);
        let mut cols: BTreeMap<String, Vec<(u16, Column)>> = BTreeMap::new();
        for i in 0..n {
            let t = int_at(c, i * sw, sw);
            let num = int_at(c, n * sw + i * 2, 2) as u16 ^ 0x8000;
            let name = int_at(c, n * (sw + 2) + i * sw, sw);
            let ty = int_at(c, n * (2 * sw + 2) + i * 2, 2) as u16 ^ 0x8000;
            cols.entry(pool.get(t).to_string()).or_default().push((num, Column { name: pool.get(name).to_string(), ty }));
        }
        // _Tables lists the tables, some with no columns of their own.
        let t = raw.get("_Tables").unwrap_or(&empty);
        let mut names: Vec<String> = (0..t.len() / sw).map(|i| pool.get(int_at(t, i * sw, sw)).to_string()).collect();
        for k in cols.keys() {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
        for name in names {
            let mut cs = cols.remove(&name).unwrap_or_default();
            cs.sort_by_key(|(n, _)| *n);
            let cs: Vec<Column> = cs.into_iter().map(|(_, c)| c).collect();
            let mut table = Table { cols: cs, ..Default::default() };
            let data = raw.get(name.as_str()).unwrap_or(&empty);
            let widths: Vec<usize> = table
                .cols
                .iter()
                .map(|c| if c.is_stream() { 2 } else if c.ty & T_STRING != 0 { sw } else if c.ty & 0xff <= 2 { 2 } else { 4 })
                .collect();
            let rw: usize = widths.iter().sum();
            let nrows = if rw > 0 { data.len() / rw } else { 0 };
            let mut rows = alloc::vec![Vec::with_capacity(widths.len()); nrows];
            let mut off = 0;
            for (ci, &w) in widths.iter().enumerate() {
                let col = &table.cols[ci];
                for (r, row) in rows.iter_mut().enumerate() {
                    let v = int_at(data, off + r * w, w);
                    row.push(if col.is_stream() {
                        Value::Null // named below, once the keys are read
                    } else if col.ty & T_STRING != 0 {
                        if v == 0 { Value::Null } else { Value::Str(pool.get(v).to_string()) }
                    } else if v == 0 {
                        Value::Null
                    } else if w == 2 {
                        Value::Int((v as u16 ^ 0x8000) as i16 as i32)
                    } else {
                        Value::Int((v ^ 0x8000_0000) as i32)
                    });
                }
                off += nrows * w;
            }
            table.rows = rows;
            let scols: Vec<usize> = (0..table.cols.len()).filter(|&i| table.cols[i].is_stream()).collect();
            for r in 0..table.rows.len() {
                for &sc in &scols {
                    let sn = table.stream_name(&name, &table.rows[r]);
                    if db.streams.contains_key(&sn) {
                        table.rows[r][sc] = Value::Stream(sn);
                    }
                }
            }
            db.tables.insert(name, table);
        }
        Some(db)
    }

    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.get(name)
    }

    /// The rows of a table as name -> value maps (handy for the engine).
    pub fn rows<'a>(&'a self, name: &str) -> impl Iterator<Item = Row<'a>> + 'a {
        let t = self.tables.get(name);
        let n = t.map(|t| t.rows.len()).unwrap_or(0);
        (0..n).map(move |i| Row { t: t.unwrap(), i })
    }

    /// A stream column's data.
    pub fn stream(&self, v: &Value) -> Option<&[u8]> {
        match v {
            Value::Stream(n) => self.streams.get(n).map(|v| v.as_slice()),
            _ => None,
        }
    }

    /// The package as a compound file (MsiDatabaseCommit, the cached copy).
    pub fn save(&self) -> Vec<u8> {
        let mut st = Storage { clsid: self.clsid, ..Default::default() };
        // The string pool: every string of a persistent table, in order of
        // first use, with its reference count.
        let mut ids: BTreeMap<String, u32> = BTreeMap::new();
        let mut list: Vec<(String, u16)> = Vec::new();
        let id = |s: &str, ids: &mut BTreeMap<String, u32>, list: &mut Vec<(String, u16)>| -> u32 {
            if s.is_empty() {
                return 0;
            }
            if let Some(&i) = ids.get(s) {
                list[i as usize - 1].1 = list[i as usize - 1].1.saturating_add(1);
                return i;
            }
            list.push((s.to_string(), 1));
            ids.insert(s.to_string(), list.len() as u32);
            list.len() as u32
        };
        let persistent: Vec<(&String, &Table)> = self.tables.iter().filter(|(n, t)| !t.temporary && !n.starts_with('_')).collect();
        // Intern everything first so the width (2 or 3 bytes) is known.
        let mut tables_ids = Vec::new();
        let mut col_rows: Vec<(u32, u16, u32, u16)> = Vec::new();
        for (name, t) in &persistent {
            let tid = id(name, &mut ids, &mut list);
            tables_ids.push(tid);
            for (i, c) in t.cols.iter().enumerate() {
                if c.ty & T_TEMPORARY != 0 {
                    continue;
                }
                let cid = id(&c.name, &mut ids, &mut list);
                col_rows.push((tid, i as u16 + 1, cid, c.ty));
            }
        }
        let mut cells: Vec<(String, Vec<Vec<u32>>)> = Vec::new();
        for (name, t) in &persistent {
            let mut cols_v = Vec::new();
            for (ci, c) in t.cols.iter().enumerate() {
                if c.ty & T_TEMPORARY != 0 {
                    continue;
                }
                let mut v = Vec::new();
                for r in &t.rows {
                    v.push(match &r[ci] {
                        Value::Null => 0,
                        Value::Str(s) if c.ty & T_STRING != 0 && !c.is_stream() => id(s, &mut ids, &mut list),
                        Value::Int(i) if c.ty & 0xff <= 2 && c.ty & T_STRING == 0 => (*i as u16 ^ 0x8000) as u32,
                        Value::Int(i) => *i as u32 ^ 0x8000_0000,
                        Value::Stream(_) => 1,
                        Value::Str(_) => 0,
                    });
                }
                cols_v.push(v);
            }
            cells.push(((*name).clone(), cols_v));
        }
        let long = list.len() >= 0xFFFF;
        let sw = if long { 3 } else { 2 };
        let put = |out: &mut Vec<u8>, v: u32, w: usize| {
            for i in 0..w {
                out.push((v >> (8 * i)) as u8);
            }
        };
        let mut pool = Vec::new();
        let mut data = Vec::new();
        put(&mut pool, self.codepage | if long { 0x8000_0000 } else { 0 }, 4);
        for (s, refs) in &list {
            let b = encode(self.codepage, s);
            if b.len() > 0xFFFF {
                put(&mut pool, 0, 2);
                put(&mut pool, *refs as u32, 2);
                put(&mut pool, b.len() as u32, 4);
            } else {
                put(&mut pool, b.len() as u32, 2);
                put(&mut pool, *refs as u32, 2);
            }
            data.extend_from_slice(&b);
        }
        let mut tv = Vec::new();
        for &t in &tables_ids {
            put(&mut tv, t, sw);
        }
        let mut cv = Vec::new();
        for r in &col_rows {
            put(&mut cv, r.0, sw);
        }
        for r in &col_rows {
            put(&mut cv, (r.1 ^ 0x8000) as u32, 2);
        }
        for r in &col_rows {
            put(&mut cv, r.2, sw);
        }
        for r in &col_rows {
            put(&mut cv, (r.3 ^ 0x8000) as u32, 2);
        }
        let ins = |st: &mut Storage, n: &str, d: Vec<u8>| {
            st.streams.insert(cfb::encode_name(n, true), d);
        };
        ins(&mut st, "_StringPool", pool);
        ins(&mut st, "_StringData", data);
        ins(&mut st, "_Tables", tv);
        ins(&mut st, "_Columns", cv);
        for ((name, t), (_, cols_v)) in persistent.iter().zip(cells) {
            let mut out = Vec::new();
            let cs: Vec<&Column> = t.cols.iter().filter(|c| c.ty & T_TEMPORARY == 0).collect();
            for (c, v) in cs.iter().zip(cols_v) {
                let w = if c.is_stream() { 2 } else if c.ty & T_STRING != 0 { sw } else if c.ty & 0xff <= 2 { 2 } else { 4 };
                for x in v {
                    put(&mut out, x, w);
                }
            }
            if !out.is_empty() {
                ins(&mut st, name, out);
            }
        }
        for (n, d) in &self.streams {
            st.streams.insert(cfb::encode_name(n, false), d.clone());
        }
        for (n, s) in &self.storages {
            st.storages.insert(n.clone(), s.clone());
        }
        st.streams.insert(String::from("\u{5}SummaryInformation"), self.summary.write());
        cfb::write(&st)
    }
}

/// A row of a table, read by column name.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    pub t: &'a Table,
    pub i: usize,
}

impl<'a> Row<'a> {
    pub fn get(&self, col: &str) -> &'a Value {
        static NULL: Value = Value::Null;
        match self.t.col(col) {
            Some(c) => &self.t.rows[self.i][c],
            None => &NULL,
        }
    }
    pub fn s(&self, col: &str) -> &'a str {
        self.get(col).as_str()
    }
    pub fn int(&self, col: &str) -> Option<i32> {
        self.get(col).as_int()
    }
}
