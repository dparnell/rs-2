//! Item ID lists. Each SHITEMID is {cb, kind, payload}:
//!
//! - My Computer: kind 1;
//! - a drive: kind 2, its letter;
//! - the network (My Network Places): kind 4; it is empty;
//! - a file or folder: kind 3, flags (1: a folder), its attributes, size
//!   and last write time (FILETIME), its name and a NUL;
//!
//! and a list ends with a cb of 0. The desktop is the empty list; its
//! items are My Computer and what is in the desktop directory. A path's
//! list is My Computer, the drive, then each name.

use alloc::vec::Vec;

use crate::*;

pub const KIND_COMPUTER: u8 = 1;
pub const KIND_DRIVE: u8 = 2;
pub const KIND_FS: u8 = 3;
pub const KIND_NETWORK: u8 = 4;

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

#[derive(Clone, Debug)]
pub enum Item {
    Computer,
    Network,
    Drive(u8),
    Fs { dir: bool, attrs: u32, size: u64, time: u64, name: Vec<u8> },
}

impl Item {
    pub fn encode(&self, out: &mut Vec<u8>) {
        let mut b = Vec::new();
        match self {
            Item::Computer => b.push(KIND_COMPUTER),
            Item::Network => b.push(KIND_NETWORK),
            Item::Drive(d) => {
                b.push(KIND_DRIVE);
                b.push(*d);
            }
            Item::Fs { dir, attrs, size, time, name } => {
                b.push(KIND_FS);
                b.push(*dir as u8);
                b.extend_from_slice(&attrs.to_le_bytes());
                b.extend_from_slice(&size.to_le_bytes());
                b.extend_from_slice(&time.to_le_bytes());
                b.extend_from_slice(name);
                b.push(0);
            }
        }
        out.extend_from_slice(&((b.len() + 2) as u16).to_le_bytes());
        out.extend_from_slice(&b);
    }

    fn decode(b: &[u8]) -> Option<Item> {
        match *b.first()? {
            KIND_COMPUTER => Some(Item::Computer),
            KIND_NETWORK => Some(Item::Network),
            KIND_DRIVE => Some(Item::Drive(*b.get(1)?)),
            KIND_FS if b.len() >= 22 => {
                let name = &b[22..];
                let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                Some(Item::Fs {
                    dir: b[1] & 1 != 0,
                    attrs: u32::from_le_bytes(b[2..6].try_into().ok()?),
                    size: u64::from_le_bytes(b[6..14].try_into().ok()?),
                    time: u64::from_le_bytes(b[14..22].try_into().ok()?),
                    name: name[..n].to_vec(),
                })
            }
            _ => None,
        }
    }

    pub fn is_folder(&self) -> bool {
        match self {
            Item::Fs { dir, .. } => *dir,
            _ => true,
        }
    }

    /// The name compared and sorted by (upper case).
    pub fn key(&self) -> Vec<u8> {
        match self {
            Item::Computer => b"\x01".to_vec(),
            Item::Network => b"\x04".to_vec(),
            Item::Drive(d) => alloc::vec![2, d.to_ascii_uppercase()],
            Item::Fs { name, .. } => name.iter().map(|c| c.to_ascii_uppercase()).collect(),
        }
    }
}

/// The raw SHITEMIDs of a list (each with its cb).
pub unsafe fn raw_items<'a>(p: *const u8) -> Vec<&'a [u8]> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut at = p;
    for _ in 0..256 {
        let cb = unsafe { (at as *const u16).read_unaligned() } as usize;
        if cb < 2 {
            break;
        }
        v.push(unsafe { core::slice::from_raw_parts(at, cb) });
        at = unsafe { at.add(cb) };
    }
    v
}

pub unsafe fn decode(p: *const u8) -> Vec<Item> {
    unsafe { raw_items(p) }.iter().filter_map(|r| Item::decode(&r[2..])).collect()
}

pub fn encode(items: &[Item]) -> Vec<u8> {
    let mut v = Vec::new();
    for it in items {
        it.encode(&mut v);
    }
    v.extend_from_slice(&[0, 0]);
    v
}

/// A list's size with its terminator.
pub unsafe fn size(p: *const u8) -> usize {
    unsafe { raw_items(p) }.iter().map(|r| r.len()).sum::<usize>() + 2
}

pub unsafe fn bytes<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[0, 0];
    }
    unsafe { core::slice::from_raw_parts(p, size(p)) }
}

/// A list in the task allocator's memory.
pub fn alloc_list(items: &[Item]) -> *mut u8 {
    task_alloc(&encode(items))
}

// ---- Paths ----

pub fn env(name: &[u8]) -> Option<Vec<u8>> {
    let mut b = [0u8; 300];
    let n = unsafe { GetEnvironmentVariableA(z(name).as_ptr(), b.as_mut_ptr(), 300) } as usize;
    (n > 0 && n < 300).then(|| b[..n].to_vec())
}

pub fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut v = a.to_vec();
    if !v.ends_with(b"\\") {
        v.push(b'\\');
    }
    v.extend_from_slice(b);
    v
}

/// The user's profile (USERPROFILE), where the user's folders are;
/// without one, the Windows directory.
pub fn profile() -> Vec<u8> {
    own_profile().unwrap_or_else(windows_dir)
}

/// USERPROFILE, if it is not only what W32KERN sets for 64-bit programs
/// (the Windows directory).
fn own_profile() -> Option<Vec<u8>> {
    env(b"USERPROFILE").filter(|p| !p.eq_ignore_ascii_case(&windows_dir()))
}

/// Without USERPROFILE (rs2's own setup: one user, the Workplace Shell's
/// desktop), the Windows desktop is the Workplace Shell's desktop folder
/// (`<boot>:\\DESKTOP`) and the Start menu a folder on it: shortcuts that
/// installers make show there. None with a USERPROFILE, or before the
/// shell has made its desktop.
fn wps_desktop() -> Option<Vec<u8>> {
    if own_profile().is_some() {
        return None;
    }
    let mut d = 3u32;
    // QSV_BOOT_DRIVE
    unsafe { os2::DosQuerySysInfo(5, 5, &mut d, 4) };
    let p = alloc::vec![b'A' + d as u8 - 1, b':', b'\\', b'D', b'E', b'S', b'K', b'T', b'O', b'P'];
    exists(&p).then_some(p)
}

fn windows_dir() -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { GetWindowsDirectoryA(b.as_mut_ptr(), 260) } as usize;
    if n > 0 && n < 260 { b[..n].to_vec() } else { b"C:\\WIN32".to_vec() }
}

fn system_dir() -> Vec<u8> {
    let mut b = [0u8; 260];
    let n = unsafe { GetSystemDirectoryA(b.as_mut_ptr(), 260) } as usize;
    if n > 0 && n < 260 { b[..n].to_vec() } else { join(&windows_dir(), b"SYSTEM32") }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetWindowsDirectoryA"]
    fn GetWindowsDirectoryA(buf: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.GetSystemDirectoryA"]
    fn GetSystemDirectoryA(buf: *mut u8, n: u32) -> u32;
}

/// %ProgramFiles%, as on Windows, else C:\Program Files (which needs a
/// drive with long names: not FAT).
fn program_files() -> Vec<u8> {
    env(b"ProgramFiles").unwrap_or_else(|| b"C:\\Program Files".to_vec())
}

/// The "All Users" profile: beside the user's (the user's own when there
/// is no USERPROFILE: rs2 has one user).
fn all_users() -> Vec<u8> {
    if own_profile().is_none() {
        return profile();
    }
    let p = profile();
    let parent = match p.iter().rposition(|&c| c == b'\\') {
        Some(i) if i > 2 => p[..i].to_vec(),
        _ => p[..p.len().min(3)].to_vec(),
    };
    join(&parent, b"All Users")
}

/// A special folder's path (CSIDL_*), if it is in the file system.
pub fn special_path(csidl: u32) -> Option<Vec<u8>> {
    let p = profile();
    let wps = wps_desktop();
    let desktop = wps.clone().unwrap_or_else(|| join(&p, b"Desktop"));
    let start = wps.as_ref().map_or_else(|| join(&p, b"Start Menu"), |d| join(d, b"Start Menu"));
    let common_start = if wps.is_some() { start.clone() } else { join(&all_users(), b"Start Menu") };
    Some(match csidl & 0xff {
        0x00 | 0x10 => desktop,                                       // DESKTOP, DESKTOPDIRECTORY
        0x02 => join(&start, b"Programs"),                            // PROGRAMS
        0x05 => join(&p, b"My Documents"),                            // PERSONAL
        0x06 => join(&p, b"Favorites"),                               // FAVORITES
        0x07 => join(&join(&start, b"Programs"), b"Startup"),         // STARTUP
        0x08 => join(&p, b"Recent"),                                  // RECENT
        0x09 => join(&p, b"SendTo"),                                  // SENDTO
        0x0b => start,                                                // STARTMENU
        0x0d => join(&join(&p, b"My Documents"), b"My Music"),        // MYMUSIC
        0x0e => join(&join(&p, b"My Documents"), b"My Videos"),       // MYVIDEO
        0x13 => join(&p, b"NetHood"),                                 // NETHOOD
        0x14 => join(&windows_dir(), b"Fonts"),                       // FONTS
        0x15 => join(&p, b"Templates"),                               // TEMPLATES
        0x16 => common_start,                                         // COMMON_STARTMENU
        0x17 => join(&common_start, b"Programs"),                     // COMMON_PROGRAMS
        0x18 => join(&join(&common_start, b"Programs"), b"Startup"),  // COMMON_STARTUP
        0x19 => if wps.is_some() { desktop } else { join(&all_users(), b"Desktop") }, // COMMON_DESKTOPDIRECTORY
        0x1a => join(&p, b"Application Data"),                        // APPDATA
        0x1b => join(&p, b"PrintHood"),                               // PRINTHOOD
        0x1c => join(&join(&p, b"Local Settings"), b"Application Data"), // LOCAL_APPDATA
        0x1f => join(&all_users(), b"Favorites"),                     // COMMON_FAVORITES
        0x20 => join(&join(&p, b"Local Settings"), b"Temporary Internet Files"), // INTERNET_CACHE
        0x21 => join(&p, b"Cookies"),                                 // COOKIES
        0x22 => join(&join(&p, b"Local Settings"), b"History"),       // HISTORY
        0x23 => join(&all_users(), b"Application Data"),              // COMMON_APPDATA
        0x24 => windows_dir(),                                        // WINDOWS
        0x25 | 0x29 => system_dir(),                                  // SYSTEM, SYSTEMX86
        0x26 | 0x2a => program_files(),                               // PROGRAM_FILES(X86)
        0x27 => join(&join(&p, b"My Documents"), b"My Pictures"),     // MYPICTURES
        0x28 => p,                                                    // PROFILE
        0x2b | 0x2c => env(b"CommonProgramFiles").unwrap_or_else(|| join(&program_files(), b"Common Files")), // PROGRAM_FILES_COMMON(X86)
        0x2d => join(&all_users(), b"Templates"),                     // COMMON_TEMPLATES
        0x2e => join(&all_users(), b"Documents"),                     // COMMON_DOCUMENTS
        0x2f => join(&all_users(), b"Start Menu\\Programs\\Administrative Tools"), // COMMON_ADMINTOOLS
        0x30 => join(&start, b"Programs\\Administrative Tools"),      // ADMINTOOLS
        0x35 => join(&all_users(), b"Documents\\My Music"),           // COMMON_MUSIC
        0x36 => join(&all_users(), b"Documents\\My Pictures"),        // COMMON_PICTURES
        0x37 => join(&all_users(), b"Documents\\My Videos"),          // COMMON_VIDEO
        0x3b => join(&p, b"Local Settings\\Application Data\\Microsoft\\CD Burning"), // CDBURN_AREA
        _ => return None,
    })
}

/// Make a directory and those above it.
pub fn make_dirs(path: &[u8]) {
    for (i, &c) in path.iter().enumerate() {
        if c == b'\\' && i > 2 {
            unsafe { CreateDirectoryA(z(&path[..i]).as_ptr(), 0) };
        }
    }
    unsafe { CreateDirectoryA(z(path).as_ptr(), 0) };
}

pub fn exists(path: &[u8]) -> bool {
    (unsafe { GetFileAttributesA(z(path).as_ptr()) }) != u32::MAX
}

/// The items of a special folder (CSIDL_FLAG_CREATE 0x8000: made if it
/// is not there; the user's own folders are always made, as they always
/// exist on Windows).
pub fn special_items(csidl: u32) -> Option<Vec<Item>> {
    match csidl & 0xff {
        0x00 => return Some(Vec::new()),
        0x11 => return Some(alloc::vec![Item::Computer]),
        // NETWORK: Java's file dialog has to have it.
        0x12 => return Some(alloc::vec![Item::Network]),
        _ => {}
    }
    let path = special_path(csidl)?;
    if !exists(&path) {
        make_dirs(&path);
    }
    path_items(&path)
}

/// FindFirstFile's data for one path: (attributes, size, last write).
pub fn stat(path: &[u8]) -> Option<(u32, u64, u64)> {
    let mut d = [0u8; 320];
    let h = unsafe { FindFirstFileA(z(path).as_ptr(), d.as_mut_ptr()) };
    if h == u32::MAX {
        // A drive's root has no entry of its own.
        let a = unsafe { GetFileAttributesA(z(path).as_ptr()) };
        return (a != u32::MAX).then_some((a, 0, 0));
    }
    unsafe { FindClose(h) };
    Some(find_data(&d))
}

pub fn find_data(d: &[u8]) -> (u32, u64, u64) {
    let attrs = u32::from_le_bytes(d[0..4].try_into().unwrap());
    let time = u64::from_le_bytes(d[20..28].try_into().unwrap());
    let size = (u32::from_le_bytes(d[28..32].try_into().unwrap()) as u64) << 32 | u32::from_le_bytes(d[32..36].try_into().unwrap()) as u64;
    (attrs, size, time)
}

pub fn find_name(d: &[u8]) -> Vec<u8> {
    let n = &d[44..44 + 260];
    n[..n.iter().position(|&c| c == 0).unwrap_or(260)].to_vec()
}

/// A path's items: My Computer, the drive, each name (none for a path
/// that is not there).
pub fn path_items(path: &[u8]) -> Option<Vec<Item>> {
    let mut p: Vec<u8> = path.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    while p.len() > 3 && p.ends_with(b"\\") {
        p.pop();
    }
    if p.len() < 2 || p[1] != b':' || !p[0].is_ascii_alphabetic() {
        return None;
    }
    let mut items = alloc::vec![Item::Computer, Item::Drive(p[0].to_ascii_uppercase())];
    let mut sofar = p[..2].to_vec();
    sofar.push(b'\\');
    for part in p[2..].split(|&c| c == b'\\').filter(|s| !s.is_empty() && *s != b".") {
        sofar = join(&sofar, part);
        let (attrs, size, time) = stat(&sofar)?;
        // The name as the file system has it.
        let mut d = [0u8; 320];
        let h = unsafe { FindFirstFileA(z(&sofar).as_ptr(), d.as_mut_ptr()) };
        let name = if h != u32::MAX {
            unsafe { FindClose(h) };
            find_name(&d)
        } else {
            part.to_vec()
        };
        items.push(Item::Fs { dir: attrs & FILE_ATTRIBUTE_DIRECTORY != 0, attrs, size, time, name });
    }
    Some(items)
}

/// The path of a list of items (None: not in the file system).
pub fn items_path(items: &[Item]) -> Option<Vec<u8>> {
    let mut path: Vec<u8>;
    let rest: &[Item];
    match items.first() {
        // On the desktop: the desktop directory.
        Some(Item::Fs { .. }) => {
            path = special_path(0x10)?;
            rest = items;
        }
        Some(Item::Computer) => match items.get(1) {
            Some(Item::Drive(d)) => {
                path = alloc::vec![*d, b':', b'\\'];
                rest = &items[2..];
            }
            _ => return None,
        },
        _ => return None,
    }
    for it in rest {
        match it {
            Item::Fs { name, .. } => path = join(&path, name),
            _ => return None,
        }
    }
    Some(path)
}

// ---- The calls ----

/// SHGetSpecialFolderLocation(hwnd, csidl, ppidl).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetSpecialFolderLocation(_h: u32, csidl: u32, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match special_items(csidl) {
        Some(items) => {
            unsafe { *out = alloc_list(&items) };
            S_OK
        }
        None => {
            unsafe { *out = core::ptr::null_mut() };
            E_FAIL
        }
    }
}

/// SHGetFolderLocation(hwnd, csidl, token, reserved, ppidl).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFolderLocation(h: u32, csidl: u32, _token: u32, _r: u32, out: *mut *mut u8) -> u32 {
    unsafe { SHGetSpecialFolderLocation(h, csidl, out) }
}

fn special_for(csidl: u32, create: bool) -> Option<Vec<u8>> {
    let p = special_path(csidl)?;
    // Made when asked for: those every Windows has (the JDK's installer
    // fails without Common Files, Oracle's without Common Programs).
    if create || csidl & 0x8000 != 0 || matches!(csidl & 0xff, 0x00 | 0x02 | 0x05 | 0x07 | 0x0b | 0x10 | 0x16 | 0x17 | 0x18 | 0x19 | 0x1a | 0x1c | 0x23 | 0x26 | 0x28 | 0x2a | 0x2b | 0x2c | 0x2e) {
        if !exists(&p) {
            make_dirs(&p);
        }
    }
    // CSIDL_FLAG_DONT_VERIFY: the path, there or not.
    (csidl & 0x4000 != 0 || exists(&p)).then_some(p)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetSpecialFolderPathA(_h: u32, buf: *mut u8, csidl: u32, create: i32) -> i32 {
    match special_for(csidl, create != 0) {
        Some(p) => put_a(&p, buf, 260) as i32,
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetSpecialFolderPathW(_h: u32, buf: *mut u16, csidl: u32, create: i32) -> i32 {
    match special_for(csidl, create != 0) {
        Some(p) => put_w(&p, buf, 260) as i32,
        None => 0,
    }
}

/// SHGetFolderPath(hwnd, csidl (| CSIDL_FLAG_CREATE), token, flags, path).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFolderPathA(_h: u32, csidl: u32, _token: u32, _flags: u32, buf: *mut u8) -> u32 {
    match special_for(csidl, false) {
        Some(p) => {
            put_a(&p, buf, 260);
            S_OK
        }
        None => E_FILE_NOT_FOUND,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFolderPathW(_h: u32, csidl: u32, _token: u32, _flags: u32, buf: *mut u16) -> u32 {
    match special_for(csidl, false) {
        Some(p) => {
            put_w(&p, buf, 260);
            S_OK
        }
        None => E_FILE_NOT_FOUND,
    }
}

/// Vista's known folders (KNOWNFOLDERID, written as their GUIDs are) and
/// their CSIDLs.
const KNOWN: &[(u128, u32)] = &[
    (0xb4bfcc3a_db2c_424c_b029_7fe99a87c641, 0x10), // Desktop
    (0xfdd39ad0_238f_46af_adb4_6c85480369c7, 0x05), // Documents
    (0xf1b32785_6fba_4fcf_9d55_7b8e7f157091, 0x1c), // LocalAppData
    (0x3eb685db_65f9_4cf6_a03a_e3ef65729f3d, 0x1a), // RoamingAppData
    (0x62ab5d82_fdc1_4dc3_a9dd_070d1d495d97, 0x23), // ProgramData
    (0x905e63b6_c1bf_494e_b29c_65b732d3d21a, 0x26), // ProgramFiles
    (0x7c5a40ef_a0fb_4bfc_874a_c0f2e0b9fa8e, 0x2a), // ProgramFilesX86
    (0xf7f1ed05_9f6d_47a2_aaae_29d317c6f066, 0x2b), // ProgramFilesCommon
    (0xde974d24_d9c6_4d3e_bf91_f4455120b917, 0x2c), // ProgramFilesCommonX86
    (0xf38bf404_1d43_42f2_9305_67de0b28fc23, 0x24), // Windows
    (0x1ac14e77_02e7_4e5d_b744_2eb1ae5198b7, 0x25), // System
    (0xd65231b0_b2f1_4857_a4ce_a8e7c6ea7d27, 0x29), // SystemX86
    (0xfd228cb7_ae11_4ae3_864c_16f3910ab8fe, 0x14), // Fonts
    (0x5e6c858f_0e22_4760_9afe_ea3317b67173, 0x28), // Profile
    (0x625b53c3_ab48_4ec1_ba1f_a1ef4146fc19, 0x0b), // StartMenu
    (0xa77f5d77_2e2b_44c3_a6a2_aba601054a51, 0x02), // Programs
    (0xb97d20bb_f46a_4c97_ba10_5e3608430854, 0x07), // Startup
    (0xa4115719_d62e_491d_aa7c_e74b8be3b067, 0x16), // CommonStartMenu
    (0x0139d44e_6afe_49f2_8690_3dafcae6ffb8, 0x17), // CommonPrograms
    (0x82a5ea35_d9cd_47c5_9629_e15d2f714e6e, 0x18), // CommonStartup
    (0xc4aa340d_f20f_4863_afef_f87ef2e6ba25, 0x19), // PublicDesktop
    (0xed4824af_dce4_45a8_81e2_fc7965083634, 0x2e), // PublicDocuments
    (0x1777f761_68ad_4d8a_87bd_30b759fa33dd, 0x06), // Favorites
    (0x4bd8d571_6d19_48d3_be97_422220080e43, 0x0d), // Music
    (0x33e28130_4e1e_4676_835a_98395c3bc3bb, 0x27), // Pictures
    (0x18989b1d_99b5_455b_841c_ab7c74e4ddfc, 0x0e), // Videos
    (0xae50c081_ebd2_438a_8655_8a092e34987a, 0x08), // Recent
    (0x8983036c_27c0_404b_8f08_102d10dcfd74, 0x09), // SendTo
    (0xa63293e8_664e_48db_a079_df759e0509f7, 0x15), // Templates
    (0xb94237e7_57ac_4347_9151_b08c6c32d1f7, 0x2d), // CommonTemplates
    (0x352481e8_33be_4251_ba85_6007caedcf9d, 0x20), // InternetCache
    (0x2b0f765d_c0e9_4171_908e_08a611b84ff6, 0x21), // Cookies
    (0xd9dc8a3b_b784_432e_a781_5a1130a75963, 0x22), // History
];
/// Those without a CSIDL.
const KNOWN_LOCAL_LOW: u128 = 0xa520a1a4_1780_4ff6_bd18_167343c5af16;
const KNOWN_DOWNLOADS: u128 = 0x374de290_123f_4565_9164_39c4925e467b;
const KNOWN_PUBLIC: u128 = 0xdfdf76a2_c82a_4d63_906a_5644ac457385;

/// SHGetKnownFolderPath(id, flags, token, ppath): Vista's SHGetFolderPath,
/// the path in memory of CoTaskMemAlloc. KF_FLAG_CREATE (0x8000) and
/// KF_FLAG_DONT_VERIFY (0x4000) are CSIDL_FLAG_*'s bits.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetKnownFolderPath(id: *const u8, flags: u32, _token: u32, out: *mut *mut u16) -> u32 {
    if id.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    let b: [u8; 16] = unsafe { (id as *const [u8; 16]).read_unaligned() };
    let (d1, d2, d3) = (u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]), u16::from_le_bytes([b[6], b[7]]));
    let mut be = [0u8; 16];
    be[..4].copy_from_slice(&d1.to_be_bytes());
    be[4..6].copy_from_slice(&d2.to_be_bytes());
    be[6..8].copy_from_slice(&d3.to_be_bytes());
    be[8..].copy_from_slice(&b[8..]);
    let id = u128::from_be_bytes(be);
    let path = match id {
        KNOWN_LOCAL_LOW | KNOWN_DOWNLOADS | KNOWN_PUBLIC => {
            let p = match id {
                KNOWN_LOCAL_LOW => join(&profile(), b"AppData\\LocalLow"),
                KNOWN_DOWNLOADS => join(&profile(), b"Downloads"),
                _ => all_users(),
            };
            // These are there on every Windows with known folders.
            if !exists(&p) && flags & 0x4000 == 0 {
                make_dirs(&p);
            }
            (flags & 0x4000 != 0 || exists(&p)).then_some(p)
        }
        _ => KNOWN.iter().find(|k| k.0 == id).and_then(|k| special_for(k.1 | flags & 0xc000, false)),
    };
    let Some(path) = path else { return E_FILE_NOT_FOUND };
    let p = unsafe { CoTaskMemAlloc((path.len() + 1) * 2) } as *mut u16;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    put_w(&path, p, path.len() + 1);
    unsafe { *out = p };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetPathFromIDListA(p: *const u8, buf: *mut u8) -> i32 {
    match items_path(&unsafe { decode(p) }) {
        Some(path) => put_a(&path, buf, 260) as i32,
        None => {
            put_a(b"", buf, 1);
            0
        }
    }
}

/// SHGetPathFromIDList: Windows 95's name for the A call (Office 97's
/// setup DLLs import it).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetPathFromIDList(p: *const u8, buf: *mut u8) -> i32 {
    unsafe { SHGetPathFromIDListA(p, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetPathFromIDListW(p: *const u8, buf: *mut u16) -> i32 {
    match items_path(&unsafe { decode(p) }) {
        Some(path) => put_w(&path, buf, 260) as i32,
        None => {
            put_w(b"", buf, 1);
            0
        }
    }
}

// ---- The IL* calls ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILGetSize(p: *const u8) -> u32 {
    if p.is_null() { 0 } else { (unsafe { size(p) }) as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILGetNext(p: *const u8) -> *const u8 {
    if p.is_null() {
        return p;
    }
    let cb = unsafe { (p as *const u16).read_unaligned() } as usize;
    if cb == 0 {
        return core::ptr::null();
    }
    let n = unsafe { p.add(cb) };
    if unsafe { (n as *const u16).read_unaligned() } == 0 { core::ptr::null() } else { n }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILFindLastID(p: *const u8) -> *const u8 {
    let items = unsafe { raw_items(p) };
    match items.last() {
        Some(last) => last.as_ptr(),
        None => p,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILRemoveLastID(p: *mut u8) -> i32 {
    let items = unsafe { raw_items(p) };
    match items.last() {
        Some(last) => {
            unsafe { (last.as_ptr() as *mut u16).write_unaligned(0) };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILClone(p: *const u8) -> *mut u8 {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    task_alloc(unsafe { bytes(p) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILCloneFirst(p: *const u8) -> *mut u8 {
    let items = unsafe { raw_items(p) };
    let mut v = items.first().map_or(Vec::new(), |f| f.to_vec());
    v.extend_from_slice(&[0, 0]);
    task_alloc(&v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILCombine(a: *const u8, b: *const u8) -> *mut u8 {
    if a.is_null() && b.is_null() {
        return core::ptr::null_mut();
    }
    let mut v = Vec::new();
    for r in unsafe { raw_items(a) }.iter().chain(unsafe { raw_items(b) }.iter()) {
        v.extend_from_slice(r);
    }
    v.extend_from_slice(&[0, 0]);
    task_alloc(&v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILAppendID(p: *const u8, id: *const u8, append: i32) -> *mut u8 {
    let one: Vec<u8> = if id.is_null() { Vec::new() } else { unsafe { raw_items(id) }.first().map_or(Vec::new(), |r| r.to_vec()) };
    let mut v = Vec::new();
    if append == 0 {
        v.extend_from_slice(&one);
    }
    for r in unsafe { raw_items(p) } {
        v.extend_from_slice(r);
    }
    if append != 0 {
        v.extend_from_slice(&one);
    }
    v.extend_from_slice(&[0, 0]);
    if !p.is_null() {
        unsafe { CoTaskMemFree(p as *mut u8) };
    }
    task_alloc(&v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILFree(p: *mut u8) {
    if !p.is_null() {
        unsafe { CoTaskMemFree(p) };
    }
}

fn keys(items: &[Item]) -> Vec<Vec<u8>> {
    items.iter().map(|i| i.key()).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILIsEqual(a: *const u8, b: *const u8) -> i32 {
    (keys(&unsafe { decode(a) }) == keys(&unsafe { decode(b) })) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILIsParent(parent: *const u8, child: *const u8, immediate: i32) -> i32 {
    let (p, c) = (keys(&unsafe { decode(parent) }), keys(&unsafe { decode(child) }));
    if c.len() <= p.len() || c[..p.len()] != p[..] {
        return 0;
    }
    (immediate == 0 || c.len() == p.len() + 1) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILFindChild(parent: *const u8, child: *const u8) -> *const u8 {
    if unsafe { ILIsParent(parent, child, 0) } == 0 {
        return core::ptr::null();
    }
    let n = unsafe { raw_items(parent) }.len();
    match unsafe { raw_items(child) }.get(n) {
        Some(r) => r.as_ptr(),
        None => core::ptr::null(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILCreateFromPathA(path: *const u8) -> *mut u8 {
    match path_items(unsafe { cstr(path) }) {
        Some(items) => alloc_list(&items),
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ILCreateFromPathW(path: *const u16) -> *mut u8 {
    match path_items(&narrow(&wstr(path))) {
        Some(items) => alloc_list(&items),
        None => core::ptr::null_mut(),
    }
}

/// SHSimpleIDListFromPath: ILCreateFromPath (the path need not exist on
/// Windows; here it must).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHSimpleIDListFromPath(path: *const u16) -> *mut u8 {
    unsafe { ILCreateFromPathW(path) }
}

/// SHGetSettings(SHELLFLAGSTATE *, mask): Explorer's view settings, all
/// off (the structure is a DWORD of bit fields; hidden files not shown,
/// extensions shown).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetSettings(state: *mut u32, _mask: u32) {
    if !state.is_null() {
        unsafe { state.write(0) };
    }
}

// ---- Directories and names (Visual Studio's setup) ----

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ALREADY_EXISTS: u32 = 183;

/// SHCreateDirectoryEx: the directory and those above it; Win32's error.
fn create_directory(path: &[u8]) -> u32 {
    if path.len() < 3 || path[1] != b':' && !path.starts_with(b"\\\\") {
        return 161; // ERROR_BAD_PATHNAME
    }
    if exists(path) {
        return ERROR_ALREADY_EXISTS;
    }
    make_dirs(path);
    if exists(path) { 0 } else { ERROR_PATH_NOT_FOUND }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateDirectoryExA(_hwnd: u32, path: *const u8, _sa: usize) -> i32 {
    if path.is_null() {
        return ERROR_FILE_NOT_FOUND as i32;
    }
    create_directory(unsafe { core::ffi::CStr::from_ptr(path as *const _) }.to_bytes()) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateDirectoryExW(_hwnd: u32, path: *const u16, _sa: usize) -> i32 {
    if path.is_null() {
        return ERROR_FILE_NOT_FOUND as i32;
    }
    create_directory(&narrow(&wstr(path))) as i32
}

/// Ordinal 165.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateDirectory(hwnd: u32, path: *const u16) -> i32 {
    unsafe { SHCreateDirectoryExW(hwnd, path, 0) }
}

/// SHPathPrepareForWrite(window, site, path, flags): whether files can be
/// written to a directory; SHPPFW_DIRCREATE (1) and SHPPFW_ASKDIRCREATE (2)
/// make it, SHPPFW_IGNOREFILENAME (4): the path ends with a file's name.
fn prepare_for_write(path: &[u8], flags: u32) -> u32 {
    let mut p = path;
    if flags & 4 != 0 {
        p = &p[..p.iter().rposition(|&c| c == b'\\').unwrap_or(0)];
    }
    if p.len() == 2 && p[1] == b':' || p.len() == 3 && p.ends_with(b":\\") {
        return if exists(&[&p[..2], b"\\"].concat()) { S_OK } else { 0x8007_0015 }; // ERROR_NOT_READY
    }
    if !exists(p) && flags & 3 != 0 {
        make_dirs(p);
    }
    if exists(p) { S_OK } else { 0x8007_0003 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHPathPrepareForWriteA(_hwnd: u32, _site: usize, path: *const u8, flags: u32) -> u32 {
    if path.is_null() {
        return 0x8007_0057;
    }
    prepare_for_write(unsafe { core::ffi::CStr::from_ptr(path as *const _) }.to_bytes(), flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHPathPrepareForWriteW(_hwnd: u32, _site: usize, path: *const u16, flags: u32) -> u32 {
    if path.is_null() {
        return 0x8007_0057;
    }
    prepare_for_write(&narrow(&wstr(path)), flags)
}

/// Ordinal 680 (and by name).
#[unsafe(no_mangle)]
pub extern "stdcall" fn IsUserAnAdmin() -> i32 {
    1
}

fn folder_and_sub(csidl: u32, sub: &[u8]) -> Result<Vec<u8>, u32> {
    let p = special_for(csidl, false).ok_or(E_FILE_NOT_FOUND)?;
    let p = if sub.is_empty() { p } else { join(&p, sub) };
    if csidl & 0x8000 != 0 && !exists(&p) {
        make_dirs(&p);
    }
    if csidl & 0x4000 == 0 && !exists(&p) { Err(0x8007_0003) } else { Ok(p) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFolderPathAndSubDirA(_h: u32, csidl: u32, _token: u32, _flags: u32, sub: *const u8, buf: *mut u8) -> u32 {
    let sub = if sub.is_null() { &[][..] } else { unsafe { core::ffi::CStr::from_ptr(sub as *const _) }.to_bytes() };
    match folder_and_sub(csidl, sub) {
        Ok(p) => {
            put_a(&p, buf, 260);
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFolderPathAndSubDirW(_h: u32, csidl: u32, _token: u32, _flags: u32, sub: *const u16, buf: *mut u16) -> u32 {
    let sub = if sub.is_null() { Vec::new() } else { narrow(&wstr(sub)) };
    match folder_and_sub(csidl, &sub) {
        Ok(p) => {
            put_w(&p, buf, 260);
            S_OK
        }
        Err(e) => e,
    }
}

/// SHParseDisplayName(name, bind context, ppidl, attributes wanted, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHParseDisplayName(name: *const u16, bc: usize, out: *mut *mut u8, want: u32, got: *mut u32) -> u32 {
    let mut desk = 0usize;
    unsafe { crate::folder::SHGetDesktopFolder(&mut desk) };
    let mut a = want;
    let r = unsafe { crate::folder::Rs2SfParseDisplayName(desk, 0, bc, name, core::ptr::null_mut(), out, &mut a) };
    if !got.is_null() {
        unsafe { *got = if r == S_OK { a } else { 0 } };
    }
    r
}

/// SHBindToParent(pidl, riid, out, last): the folder the item is in, and
/// the item within it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHBindToParent(p: *const u8, riid: usize, out: *mut usize, last: *mut *const u8) -> u32 {
    if p.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let mut items = unsafe { decode(p) };
    items.pop();
    if !last.is_null() {
        unsafe { *last = ILFindLastID(p) };
    }
    let f = crate::folder::new_folder(items);
    let r = unsafe { crate::folder::Rs2SfQuery(f, riid, out) };
    crate::folder::Rs2SfRelease(f);
    r
}
