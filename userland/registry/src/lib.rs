//! REGISTRY.DLL: the OS/2 registry, the Win32 registry calls (RegOpenKeyExA
//! and friends) that Open32 (PMWINX.DLL forwards its Reg* calls here) and
//! the Registry Editor (REGEDIT2.EXE) use. IBM's REGISTRY keeps its keys in
//! \OS2\SYSTEM\SYSTEM.DAT and USER.DAT, binary files it maps into shared
//! memory; rs2 keeps them in an SQLite database, \OS2\SYSTEM\REGISTRY.DB
//! (store.rs), shared by every process.
//!
//! A key is named by its path from the root ("HKLM\SOFTWARE\IBM", upper
//! case: names are case-insensitive) and keeps its name as it was given;
//! so does a value. The predefined keys are IBM's
//! (Open32's os2win.h): HKEY_CLASSES_ROOT is HKEY_LOCAL_MACHINE\SOFTWARE\
//! Classes, HKEY_CURRENT_USER is HKEY_USERS\.default, HKEY_CURRENT_CONFIG
//! is HKEY_LOCAL_MACHINE\CONFIG\0001, as in IBM's REGISTRY; the Win32
//! values of the handles (0x80000000 on) are taken too. HKEY_DYN_DATA's
//! keys are kept in the system file under DYN. Keys are deleted with their
//! subkeys (as in Windows 95). Names and string data are kept in the
//! process code page; the W calls (wide.rs) convert at the boundary, as
//! IBM's convert their names. A key with OS2_INI_FILE_NAME,
//! OS2_INI_APP_NAME and OS2_INI_ACCESS_METHOD values shows other data as
//! its values (map.rs: an OS/2 profile application, the locale's items).

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

use alloc::vec::Vec;

mod exports;
mod map;
mod spool;
mod sqlite;
mod stack;
mod lazy;
mod store;
mod view;
mod wide;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "PMSHAPI.102"]
    pub(crate) fn PrfOpenProfile(hab: u32, name: *const u8) -> u32;
    #[link_name = "PMSHAPI.103"]
    pub(crate) fn PrfCloseProfile(hini: u32) -> u32;
    #[link_name = "PMSHAPI.101"]
    fn PrfQueryProfileSize(hini: u32, app: *const u8, key: *const u8, size: *mut u32) -> u32;
    #[link_name = "PMSHAPI.117"]
    fn PrfQueryProfileData(hini: u32, app: *const u8, key: *const u8, buf: *mut u8, len: *mut u32) -> u32;
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_BADKEY: u32 = 1010;
const ERROR_CANTOPEN: u32 = 1011;

const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;
const REG_BINARY: u32 = 3;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

/// The two files.
#[derive(Clone, Copy, PartialEq)]
enum Hive {
    System,
    User,
}

/// An open key: its file and path (upper case, from the root: "HKLM",
/// "HKLM\SOFTWARE").
#[derive(Clone)]
struct Key {
    hive: Hive,
    path: Vec<u8>,
}

/// Open keys of this process (the DLL's data are per process): handle
/// = index + KEY_BASE.
static mut OPEN: Vec<Option<Key>> = Vec::new();
const KEY_BASE: u32 = 0x5245_0000;

fn open_keys() -> &'static mut Vec<Option<Key>> {
    unsafe { &mut *core::ptr::addr_of_mut!(OPEN) }
}

/// Whether the registry can be used: its database opened, and the keys
/// every registry starts with made (once, by the first process to open a
/// new database): the keys other predefined keys stand for (IBM's
/// KRegInit makes them too), and the keys IBM's REGCONV makes when OS/2
/// is installed: Windows' font list in OS2.INI's PM_Fonts, the
/// international settings from the locale.
fn ready() -> bool {
    static mut SEEDED: bool = false;
    if !store::ready() {
        return false;
    }
    let seeded = unsafe { &mut *core::ptr::addr_of_mut!(SEEDED) };
    if !*seeded {
        *seeded = true;
        if store::needs_seed() {
            store::batch(|| {
                seed();
                store::seeded();
            });
        }
        seed_windows_dirs();
        seed_windows_version();
        seed_installer();
        seed_shell_link();
        seed_hlink(Hive::System);
        seed_wic(Hive::System);
        seed_msxml(Hive::System);
        seed_webbrowser(Hive::System);
        seed_classes(Hive::System, &[(b"{00BB2763-6A77-11D0-A535-00C04FD7D062}", b"Microsoft AutoComplete")], b"shell32.dll", b"Apartment");
        seed_classes(Hive::System, &[(b"{DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}", b"File Open Dialog"), (b"{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}", b"File Save Dialog")], b"shell32.dll", b"Apartment");
        seed_capture(Hive::System);
        seed_fonts();
        seed_no_ie_check();
        seed_protocols();
        seed_html_help();
        view::seed();
    }
    true
}

/// HLINK.DLL's classes (userland/w32hlink).
fn seed_hlink(h: Hive) {
    let c = [(&b"{79EAC9D0-BAF9-11CE-8C82-00AA004BA90B}"[..], &b"StdHlink"[..]), (b"{79EAC9D1-BAF9-11CE-8C82-00AA004BA90B}", b"StdHlinkBrowseContext")];
    seed_classes(h, &c, b"hlink.dll", b"Apartment");
}

/// SHDOCVW.DLL's WebBrowser control (userland/w32ie), version 2 and 1,
/// with the ProgIDs Shell.Explorer.2 and .1; W32IE's DllRegisterServer
/// writes the same.
fn seed_webbrowser(h: Hive) {
    const V2: &[u8] = b"{8856F961-340A-11D0-A96B-00C04FD705A2}";
    const V1: &[u8] = b"{EAB22AC3-30C1-11CF-A7EB-0000C05BAE0B}";
    if store::value(&join(b"HKLM", b"SOFTWARE\\Classes\\Shell.Explorer\\CLSID"), b"").is_some() {
        return;
    }
    seed_classes(h, &[(V2, b"Microsoft Web Browser"), (V1, b"Microsoft Web Browser Version 1")], b"shdocvw.dll", b"Apartment");
    let set = |sub: &[u8], v: &[u8]| {
        let key = [&b"SOFTWARE\\Classes\\"[..], sub].concat();
        if create(h, b"HKLM", &key) {
            store::set_value(&join(b"HKLM", &key), b"", REG_SZ, &z(v));
        }
    };
    store::batch(|| {
        for (clsid, progid) in [(V2, &b"Shell.Explorer.2"[..]), (V1, b"Shell.Explorer.1")] {
            let c = [&b"CLSID\\"[..], clsid].concat();
            set(&[&c[..], b"\\ProgID"].concat(), progid);
            set(&[&c[..], b"\\VersionIndependentProgID"].concat(), b"Shell.Explorer");
            set(&[&c[..], b"\\Control"].concat(), b"");
            // OLEMISC_RECOMPOSEONRESIZE, CANTLINKINSIDE, INSIDEOUT,
            // ACTIVATEWHENVISIBLE, SETCLIENTSITEFIRST.
            set(&[&c[..], b"\\MiscStatus"].concat(), b"131473");
            set(progid, b"Microsoft Web Browser");
            set(&[progid, b"\\CLSID"].concat(), clsid);
        }
        set(b"Shell.Explorer", b"Microsoft Web Browser");
        set(b"Shell.Explorer\\CurVer", b"Shell.Explorer.2");
        set(b"Shell.Explorer\\CLSID", V2);
    });
}

/// WINDOWSCODECS.DLL's (userland/w32wic).
fn seed_wic(h: Hive) {
    seed_classes(h, &[(b"{CACAF262-9370-4615-A13B-9F5539DA4C0A}", b"WIC Imaging Factory")], b"windowscodecs.dll", b"Both");
}

/// DirectShow's classes that W32CAP.DLL has (userland/w32cap), under the
/// DLLs they are in on Windows.
fn seed_capture(h: Hive) {
    let quartz: [(&[u8], &[u8]); 9] = [
        (b"{E436EBB3-524F-11CE-9F53-0020AF0BA770}", b"Filter Graph"),
        (b"{E436EBB8-524F-11CE-9F53-0020AF0BA770}", b"Filter Graph without Thread"),
        (b"{E436EBB1-524F-11CE-9F53-0020AF0BA770}", b"System Clock"),
        (b"{1E651CC0-B199-11D0-8212-00C04FC32C45}", b"Memory Allocator"),
        (b"{70E102B0-5556-11CE-97C0-00AA0055595A}", b"Video Renderer"),
        (b"{6BC1CFFA-8FC1-4261-AC22-CFB4CC38DB50}", b"Default Video Renderer"),
        (b"{CF49D4E0-1115-11CE-B03A-0020AF0BA770}", b"AVI Decompressor"),
        (b"{1643E180-90F5-11CE-97D5-00AA0055595A}", b"Color Space Converter"),
        (b"{301056D0-6DFF-11D2-9EEB-006008039E37}", b"MJPEG Decompressor"),
    ];
    let devenum: [(&[u8], &[u8]); 2] = [(b"{62BE5D10-60EB-11D0-BD3B-00A0C911CE86}", b"System Device Enumerator"), (DEVICE_MONIKER, b"Device Moniker")];
    let qedit: [(&[u8], &[u8]); 2] = [(b"{C1F400A0-3F08-11D3-9F0B-006008039E37}", b"SampleGrabber"), (b"{C1F400A4-3F08-11D3-9F0B-006008039E37}", b"NullRenderer")];
    const DEVICE_MONIKER: &[u8] = b"{4315D437-5B8C-11D0-BD3B-00A0C911CE86}";
    seed_classes(h, &quartz, b"quartz.dll", b"Both");
    seed_classes(h, &devenum, b"devenum.dll", b"Both");
    seed_classes(h, &qedit, b"qedit.dll", b"Both");
    seed_classes(h, &[(b"{BF87B6E1-8C27-11D0-B3F0-00AA003761C5}", b"Capture Graph Builder 2")], b"qcap.dll", b"Both");
    // What a camera's display name ("@device:pnp:...") is parsed with.
    const DEVICE: &[u8] = b"SOFTWARE\\Classes\\device\\CLSID";
    if store::value(&join(b"HKLM", DEVICE), b"").is_none() && create(h, b"HKLM", DEVICE) {
        store::set_value(&join(b"HKLM", DEVICE), b"", REG_SZ, &z(DEVICE_MONIKER));
    }
}

/// Windows' font list, with the fonts W32KERN makes in the Fonts folder
/// (userland/w32kern/src/fonts.rs). "(rs2)" tells the GDI to pass them
/// over.
fn seed_fonts() {
    const KEY: &[u8] = b"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
    let path = join(b"HKLM", KEY);
    if store::value(&path, b"ARIAL (RS2)").is_some() {
        return;
    }
    store::batch(|| {
        if !create(Hive::System, b"HKLM", KEY) {
            return;
        }
        for (family, file) in [(&b"Arial"[..], &b"arial"[..]), (b"Times New Roman", b"times"), (b"Courier New", b"cour")] {
            for (style, end) in [(&b""[..], &b""[..]), (b" Bold", b"bd"), (b" Italic", b"i"), (b" Bold Italic", b"bi")] {
                store::set_value(&path, &[family, style, b" (rs2)"].concat(), REG_SZ, &z(&[file, end, b".ttf"].concat()));
            }
        }
    });
}

/// Classes of one of rs2's DLLs, where there are none yet.
fn seed_classes(h: Hive, classes: &[(&[u8], &[u8])], dll: &[u8], model: &[u8]) {
    for &(clsid, name) in classes {
        let key = [b"SOFTWARE\\Classes\\CLSID\\", clsid].concat();
        let inproc = [&key[..], b"\\InprocServer32"].concat();
        if store::value(&join(b"HKLM", &inproc), b"").is_some() || !create(h, b"HKLM", &inproc) {
            continue;
        }
        store::set_value(&join(b"HKLM", &key), b"", REG_SZ, &z(name));
        store::set_value(&join(b"HKLM", &inproc), b"", REG_SZ, &z(dll));
        store::set_value(&join(b"HKLM", &inproc), b"ThreadingModel", REG_SZ, &z(model));
    }
}

fn seed() {
    let mut ini = alloc::vec![store::boot_drive()];
    ini.extend_from_slice(b":\\OS2\\OS2.INI");
    let fonts: [&[u8]; 3] = [&ini, b"PM_Fonts", b"profile_sz"];
    let uls: [&[u8]; 3] = [b"", b"", b"uls"];
    let h = Hive::System;
    create(h, b"HKLM", b"SOFTWARE\\Classes");
    // Windows always has these: COM servers' registration opens them
    // rather than making them.
    create(h, b"HKLM", b"SOFTWARE\\Classes\\CLSID");
    create(h, b"HKLM", b"SOFTWARE\\Classes\\Interface");
    create(h, b"HKLM", b"SOFTWARE\\Classes\\TypeLib");
    create(h, b"HKLM", b"CONFIG\\0001");
    create(h, b"HKLM", b"System\\CurrentControlSet\\Control");
    create_mapping(h, b"HKLM", b"SOFTWARE\\MICROSOFT\\WINDOWS\\CURRENTVERSION\\FONTS", fonts);
    create_mapping(h, b"HKLM", b"SOFTWARE\\WIN.INI\\WINI_FONTS", fonts);
    create_mapping(h, b"HKLM", b"SOFTWARE\\WIN.INI\\WINI_INTL", uls);
    let h = Hive::User;
    create(h, b"HKU", b".default\\SOFTWARE\\MICROSOFT\\WINDOWS\\CURRENTVERSION");
    create_mapping(h, b"HKU", b".default\\CONTROL PANEL\\INTERNATIONAL", uls);
}

/// The folders Windows names in HKLM\SOFTWARE\Microsoft\Windows\
/// CurrentVersion: ProgramFilesDir and CommonFilesDir, which installers
/// read (InterBase's, from Delphi 7's: "Failed to query a registry key"
/// without them). As W32SHELL's CSIDL_PROGRAM_FILES: %ProgramFiles% (and
/// %CommonProgramFiles%), else C:\Program Files. Made when missing, so a
/// registry from before has them too.
fn seed_windows_dirs() {
    const KEY: &[u8] = b"SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
    let path = join(b"HKLM", KEY);
    if store::value(&path, b"PROGRAMFILESDIR").is_some() {
        return;
    }
    let env = |name: &core::ffi::CStr| -> Option<Vec<u8>> {
        let mut v: *const u8 = core::ptr::null();
        (unsafe { os2::DosScanEnv(name.as_ptr() as *const u8, &mut v) } == 0 && !v.is_null())
            .then(|| cstr(v))
            .filter(|v| !v.is_empty())
    };
    let pf = env(c"ProgramFiles").unwrap_or_else(|| b"C:\\Program Files".to_vec());
    let common = env(c"CommonProgramFiles").unwrap_or_else(|| {
        let mut c = pf.clone();
        c.extend_from_slice(b"\\Common Files");
        c
    });
    // Windows always has the folders themselves too (Git's installer finds
    // that it cannot write to a new one in a Program Files that is not
    // there). On FAT the names are too long: then not.
    for d in [&pf, &common] {
        unsafe { os2::DosCreateDir(z(d).as_ptr(), core::ptr::null_mut()) };
    }
    store::batch(|| {
        if create(Hive::System, b"HKLM", KEY) {
            store::set_value(&path, b"ProgramFilesDir", REG_SZ, &z(&pf));
            store::set_value(&path, b"CommonFilesDir", REG_SZ, &z(&common));
        }
    });
}

/// HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Installer's
/// InstallerLocation: the directory of Windows Installer, MSIEXEC.EXE.
/// Java's installers start it from there (on XP from the system
/// directory) and end without a word when there is no value. Made when
/// missing.
fn seed_installer() {
    const KEY: &[u8] = b"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer";
    let path = join(b"HKLM", KEY);
    if store::value(&path, b"INSTALLERLOCATION").is_some() {
        return;
    }
    store::batch(|| {
        if create(Hive::System, b"HKLM", KEY) {
            store::set_value(&path, b"InstallerLocation", REG_SZ, &z(&[&[store::boot_drive()], &b":\\RS2"[..]].concat()));
        }
    });
}

/// Values about Windows itself every system has: the service pack
/// (HKLM\System\CurrentControlSet\Control\Windows CSDVersion, the pack
/// times 0x100; rs2's version is XP's with SP3) and the product type
/// (ProductOptions ProductType, "WinNT" for a workstation). Internet
/// Explorer 5's setup, on NT 4, reads CSDVersion ("NT4 Service Pack 3
/// must be installed" without it). Made when missing.
fn seed_windows_version() {
    const WIN: &[u8] = b"System\\CurrentControlSet\\Control\\Windows";
    const OPTIONS: &[u8] = b"System\\CurrentControlSet\\Control\\ProductOptions";
    let win = join(b"HKLM", WIN);
    let options = join(b"HKLM", OPTIONS);
    if store::value(&win, b"CSDVERSION").is_some() && store::value(&options, b"PRODUCTTYPE").is_some() {
        return;
    }
    store::batch(|| {
        if store::value(&win, b"CSDVERSION").is_none() && create(Hive::System, b"HKLM", WIN) {
            store::set_value(&win, b"CSDVersion", REG_DWORD, &0x300u32.to_le_bytes());
        }
        if store::value(&options, b"PRODUCTTYPE").is_none() && create(Hive::System, b"HKLM", OPTIONS) {
            store::set_value(&options, b"ProductType", REG_SZ, &z(b"WinNT"));
        }
    });
}

/// HKLM\Software\Microsoft\Internet Explorer's Build: Office 2000's
/// help viewer (MSOHELP.EXE) refuses to start ("IE 3.0 Required")
/// unless it is at least four characters long or 1155 or more (read
/// into 12 bytes: it must be shorter). rs2's HTML Help (HtmlHelp, shown
/// by the help manager) needs no browser, so Build is set, and a Version
/// for programs that read it. Made when missing or different.
fn seed_html_help() {
    const KEY: &[u8] = b"SOFTWARE\\Microsoft\\Internet Explorer";
    const BUILD: &[u8] = b"rs2 HH";
    // IE 4.01's version number: Office 2000's programs will not start
    // without one (Access wants 3.00, Outlook 4.01); not IE 5's, whose
    // components they would then expect.
    const VERSION: &[u8] = b"4.72.3110.0";
    let path = join(b"HKLM", KEY);
    let build = store::value(&path, b"BUILD").is_some_and(|v| v.2.strip_suffix(&[0]) == Some(BUILD));
    if build && store::value(&path, b"VERSION").is_some() {
        return;
    }
    store::batch(|| {
        create(Hive::System, b"HKLM", KEY);
        if !build {
            store::set_value(&path, b"Build", REG_SZ, &z(BUILD));
        }
        if store::value(&path, b"VERSION").is_none() {
            store::set_value(&path, b"Version", REG_SZ, &z(VERSION));
        }
    });
}

/// Visual Studio 2010's devenv refuses to start unless IE's Version is 6
/// or more, which Office 2000 must not see (above); it does not look if
/// there is this key of its own.
fn seed_no_ie_check() {
    const KEY: &[u8] = b"SOFTWARE\\Microsoft\\VisualStudio\\10.0\\DisableIECheck";
    if !store::exists(&join(b"HKLM", KEY)) {
        create(Hive::System, b"HKLM", KEY);
    }
}

/// HKCR\PROTOCOLS\Handler: the URL protocols URLMON knows, as every
/// Windows has them (the editor of Visual Studio 2010 takes the key to be
/// there: it marks URLs in the text). Without the handlers' CLSIDs, as
/// rs2 has no such classes to make. Made when missing.
fn seed_protocols() {
    const KEY: &[u8] = b"SOFTWARE\\Classes\\PROTOCOLS\\Handler";
    if store::exists(&join(b"HKLM", KEY)) {
        return;
    }
    store::batch(|| {
        for name in [&b"file"[..], b"ftp", b"gopher", b"http", b"https", b"local", b"mailto", b"mk"] {
            create(Hive::System, b"HKLM", &[KEY, b"\\", name].concat());
        }
    });
}

/// SHELL32's ShellLink class (W32SHELL's link.rs), which every Windows
/// has: installers make their shortcuts with it. Made when missing.
fn seed_shell_link() {
    const KEY: &[u8] = b"SOFTWARE\\Classes\\CLSID\\{00021401-0000-0000-C000-000000000046}";
    let inproc = join(b"HKLM", &[KEY, b"\\InprocServer32"].concat());
    if store::value(&inproc, b"").is_some() {
        return;
    }
    store::batch(|| {
        let h = Hive::System;
        if create(h, b"HKLM", KEY) {
            store::set_value(&join(b"HKLM", KEY), b"", REG_SZ, &z(b"Shortcut"));
        }
        if create(h, b"HKLM", &[KEY, b"\\InprocServer32"].concat()) {
            store::set_value(&inproc, b"", REG_SZ, &z(b"shell32.dll"));
            store::set_value(&inproc, b"ThreadingModel", REG_SZ, &z(b"Apartment"));
        }
    });
}

/// MSXML 3's classes (W32XML.DLL is msxml3.dll, userland/w32xml):
/// registered from the start, as Windows has them. (CLSID, name, ProgID,
/// version-independent ProgID); W32XML's DllRegisterServer writes the same.
const MSXML: [(&[u8], &[u8], &[u8], &[u8]); 19] = [
    (b"{2933BF90-7B36-11D2-B20E-00C04F983E60}", b"XML DOM Document", b"Microsoft.XMLDOM", b"Microsoft.XMLDOM"),
    (b"{2933BF91-7B36-11D2-B20E-00C04F983E60}", b"Free Threaded XML DOM Document", b"Microsoft.FreeThreadedXMLDOM", b"Microsoft.FreeThreadedXMLDOM"),
    (b"{F5078F1B-C551-11D3-89B9-0000F81FE221}", b"XML DOM Document 2.6", b"Msxml2.DOMDocument.2.6", b"Msxml2.DOMDocument"),
    (b"{F5078F1C-C551-11D3-89B9-0000F81FE221}", b"Free Threaded XML DOM Document 2.6", b"Msxml2.FreeThreadedDOMDocument.2.6", b"Msxml2.FreeThreadedDOMDocument"),
    (b"{F5078F32-C551-11D3-89B9-0000F81FE221}", b"XML DOM Document 3.0", b"Msxml2.DOMDocument.3.0", b"Msxml2.DOMDocument"),
    (b"{F5078F33-C551-11D3-89B9-0000F81FE221}", b"Free Threaded XML DOM Document 3.0", b"Msxml2.FreeThreadedDOMDocument.3.0", b"Msxml2.FreeThreadedDOMDocument"),
    (b"{ED8C108E-4349-11D2-91A4-00C04F7969E8}", b"XML HTTP Request", b"Microsoft.XMLHTTP", b"Microsoft.XMLHTTP"),
    (b"{F5078F1E-C551-11D3-89B9-0000F81FE221}", b"XML HTTP 2.6", b"Msxml2.XMLHTTP.2.6", b"Msxml2.XMLHTTP"),
    (b"{F5078F35-C551-11D3-89B9-0000F81FE221}", b"XML HTTP 3.0", b"Msxml2.XMLHTTP.3.0", b"Msxml2.XMLHTTP"),
    (b"{F5078F1D-C551-11D3-89B9-0000F81FE221}", b"XML Schema Cache 2.6", b"Msxml2.XMLSchemaCache.2.6", b"Msxml2.XMLSchemaCache"),
    (b"{F5078F34-C551-11D3-89B9-0000F81FE221}", b"XML Schema Cache 3.0", b"Msxml2.XMLSchemaCache.3.0", b"Msxml2.XMLSchemaCache"),
    // MSXML6.DLL's, which Windows XP SP3 has.
    (b"{88D96A05-F192-11D4-A65F-0040963251E5}", b"XML DOM Document 6.0", b"Msxml2.DOMDocument.6.0", b"Msxml2.DOMDocument.6.0"),
    (b"{88D96A06-F192-11D4-A65F-0040963251E5}", b"Free Threaded XML DOM Document 6.0", b"Msxml2.FreeThreadedDOMDocument.6.0", b"Msxml2.FreeThreadedDOMDocument.6.0"),
    (b"{88D96A0A-F192-11D4-A65F-0040963251E5}", b"XML HTTP 6.0", b"Msxml2.XMLHTTP.6.0", b"Msxml2.XMLHTTP.6.0"),
    (b"{88D96A07-F192-11D4-A65F-0040963251E5}", b"XML Schema Cache 6.0", b"Msxml2.XMLSchemaCache.6.0", b"Msxml2.XMLSchemaCache.6.0"),
    (b"{88D96A0C-F192-11D4-A65F-0040963251E5}", b"SAX XML Reader 6.0", b"Msxml2.SAXXMLReader.6.0", b"Msxml2.SAXXMLReader.6.0"),
    (b"{079AA557-4A18-424A-8EEE-E39F0A8D41B9}", b"SAX XML Reader", b"Msxml2.SAXXMLReader", b"Msxml2.SAXXMLReader"),
    (b"{3124C396-FB13-4836-A6AD-1317F1713688}", b"SAX XML Reader 3.0", b"Msxml2.SAXXMLReader.3.0", b"Msxml2.SAXXMLReader"),
    (b"{7C6E29BC-8B8B-4C3D-859E-AF6CD158BE0F}", b"SAX XML Reader 4.0", b"Msxml2.SAXXMLReader.4.0", b"Msxml2.SAXXMLReader"),
];

fn seed_msxml(h: Hive) {
    let classes = |tail: &[&[u8]]| {
        let mut p = b"SOFTWARE\\Classes".to_vec();
        for t in tail {
            p.push(b'\\');
            p.extend_from_slice(t);
        }
        p
    };
    let last = classes(&[b"CLSID", MSXML[MSXML.len() - 1].0, b"InprocServer32"]);
    if exists(&Key { hive: h, path: join(b"HKLM", &last) }) {
        return;
    }
    let set = |sub: &[u8], name: &[u8], v: &[u8]| {
        if create(h, b"HKLM", sub) {
            store::set_value(&join(b"HKLM", sub), name, REG_SZ, &z(v));
        }
    };
    store::batch(|| for (clsid, name, progid, indep) in MSXML {
        // (A registry from before a class was here lacks only that one.)
        if store::exists(&join(b"HKLM", &classes(&[b"CLSID", clsid]))) {
            continue;
        }
        set(&classes(&[b"CLSID", clsid]), b"", name);
        set(&classes(&[b"CLSID", clsid, b"InprocServer32"]), b"", if progid.ends_with(b"6.0") { b"msxml6.dll" } else { b"msxml3.dll" });
        set(&classes(&[b"CLSID", clsid, b"InprocServer32"]), b"ThreadingModel", b"Both");
        set(&classes(&[b"CLSID", clsid, b"ProgID"]), b"", progid);
        set(&classes(&[b"CLSID", clsid, b"VersionIndependentProgID"]), b"", indep);
        for p in [progid, indep] {
            set(&classes(&[p]), b"", name);
            set(&classes(&[p, b"CLSID"]), b"", clsid);
        }
    });
}

pub(crate) fn upper(s: &[u8]) -> Vec<u8> {
    s.iter().map(|c| c.to_ascii_uppercase()).collect()
}

fn cstr(p: *const u8) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    (0..).map(|i| unsafe { *p.add(i) }).take_while(|&b| b != 0).collect()
}

pub(crate) fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// The key a handle stands for: the predefined keys (Open32's and
/// Win32's handles) and the open ones.
fn key_of(h: u32) -> Option<Key> {
    let k = |hive, p: &[u8]| Some(Key { hive, path: p.to_vec() });
    match h {
        0xffff_ffec | 0x8000_0000 => k(Hive::System, b"HKLM\\SOFTWARE\\CLASSES"),
        0xffff_ffed | 0x8000_0003 => k(Hive::User, b"HKU"),
        0xffff_ffee | 0x8000_0001 => k(Hive::User, b"HKU\\.DEFAULT"),
        0xffff_ffef | 0x8000_0002 => k(Hive::System, b"HKLM"),
        0xffff_fff0 | 0x8000_0005 => k(Hive::System, b"HKLM\\CONFIG\\0001"),
        0xffff_fff1 | 0x8000_0006 => k(Hive::System, b"DYN"),
        _ => {
            let i = h.checked_sub(KEY_BASE)? as usize;
            open_keys().get(i)?.clone()
        }
    }
}

fn predefined(h: u32) -> bool {
    (0xffff_ffec..=0xffff_fffb).contains(&h) || (0x8000_0000..=0x8000_0006).contains(&h)
}

/// The paths of the subkeys a relative path names ("a\b", "\a", "").
fn join(base: &[u8], sub: &[u8]) -> Vec<u8> {
    let mut p = base.to_vec();
    for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
        p.push(b'\\');
        p.extend(upper(part));
    }
    p
}

/// The NUL-separated list of applications (app NULL) or keys of one.
pub(crate) fn names(hini: u32, app: *const u8) -> Vec<Vec<u8>> {
    let mut cb = 0;
    if hini == 0 || unsafe { PrfQueryProfileSize(hini, app, core::ptr::null(), &mut cb) } == 0 || cb == 0 {
        return Vec::new();
    }
    let mut buf = alloc::vec![0u8; cb as usize];
    let mut n = cb;
    unsafe { PrfQueryProfileData(hini, app, core::ptr::null(), buf.as_mut_ptr(), &mut n) };
    buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| s.to_vec()).collect()
}

pub(crate) fn get(hini: u32, app: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let (a, k) = (z(app), z(key));
    let mut cb = 0;
    if unsafe { PrfQueryProfileSize(hini, a.as_ptr(), k.as_ptr(), &mut cb) } == 0 {
        return None;
    }
    let mut buf = alloc::vec![0u8; cb as usize];
    let mut n = cb;
    if cb > 0 && unsafe { PrfQueryProfileData(hini, a.as_ptr(), k.as_ptr(), buf.as_mut_ptr(), &mut n) } == 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(buf)
}

/// A root key ("HKLM", "HKU", "DYN") always exists.
fn exists(k: &Key) -> bool {
    store::exists(&k.path)
}

/// Create the key and the keys above it, with the names as given in
/// `sub`.
fn create(_hive: Hive, base: &[u8], sub: &[u8]) -> bool {
    store::create(base, sub)
}

/// The subkeys of a key: (path, name as given), sorted by path.
fn children(k: &Key) -> Vec<(Vec<u8>, Vec<u8>)> {
    store::children(&k.path)
}

/// A value as rs2 kept them in profiles before (store.rs copies them):
/// (name as given, type, data).
pub(crate) fn decode(raw: &[u8]) -> Option<(Vec<u8>, u32, Vec<u8>)> {
    if raw.len() < 6 {
        return None;
    }
    let ty = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    let n = u16::from_le_bytes(raw[4..6].try_into().ok()?) as usize;
    let name = raw.get(6..6 + n)?.to_vec();
    Some((name, ty, raw[6 + n..].to_vec()))
}

/// A key that maps its values (IBM's REGCONV makes them when OS/2 is
/// installed), made with its OS2_INI_* values when it is not there yet:
/// [file, application, access method], empty ones left out.
fn create_mapping(hive: Hive, base: &[u8], sub: &[u8], vals: [&[u8]; 3]) {
    let k = Key { hive, path: join(base, sub) };
    if exists(&k) || !create(hive, base, sub) {
        return;
    }
    for (name, v) in [map::FILE_NAME, map::APP_NAME, map::ACCESS_METHOD].iter().zip(vals) {
        if !v.is_empty() {
            store::set_value(&k.path, name, REG_SZ, &z(v));
        }
    }
}

/// The values stored with a key, in the order they were made.
fn stored(k: &Key) -> Vec<(Vec<u8>, u32, Vec<u8>)> {
    store::values(&k.path)
}

fn new_handle(k: Key) -> u32 {
    let keys = open_keys();
    let i = match keys.iter().position(|e| e.is_none()) {
        Some(i) => {
            keys[i] = Some(k);
            i
        }
        None => {
            keys.push(Some(k));
            keys.len() - 1
        }
    };
    KEY_BASE + i as u32
}

/// Copy `src` (and a NUL when `nul`) into a caller's buffer of *pcb
/// bytes; *pcb becomes the size needed.
fn copy_out(src: &[u8], nul: bool, buf: *mut u8, pcb: *mut u32) -> u32 {
    let need = src.len() + nul as usize;
    if pcb.is_null() {
        return if buf.is_null() { ERROR_SUCCESS } else { ERROR_INVALID_PARAMETER };
    }
    let have = unsafe { *pcb } as usize;
    unsafe { *pcb = need as u32 };
    if buf.is_null() {
        return ERROR_SUCCESS;
    }
    if have < need {
        return ERROR_MORE_DATA;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src.as_ptr(), buf, src.len());
        if nul {
            *buf.add(src.len()) = 0;
        }
    }
    ERROR_SUCCESS
}

/// The string data a value of type REG_SZ, REG_EXPAND_SZ or REG_MULTI_SZ
/// is stored with: its NUL is part of the data.
fn is_string(ty: u32) -> bool {
    matches!(ty, 1 | 2 | 7)
}

fn set_out(p: *mut u32, v: u32) {
    if !p.is_null() {
        unsafe { *p = v };
    }
}

// ---- What the A and W calls share: names and data in the code page ----

/// The key a handle and a relative path name, or an error.
fn subkey(h: u32, sub: &[u8], sam: u32) -> Result<Key, u32> {
    let base = key_of(h).ok_or(ERROR_BADKEY)?;
    if !ready() {
        return Err(ERROR_CANTOPEN);
    }
    let path = view::locate(&base.path, sub, sam).map_or_else(|| join(&base.path, sub), |p| upper(&p));
    Ok(Key { hive: base.hive, path })
}

pub(crate) fn open_key(h: u32, sub: &[u8], sam: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let k = match subkey(h, sub, sam) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if !exists(&k) {
        return ERROR_FILE_NOT_FOUND;
    }
    // A spooler_key key's subkeys are the queues as they are now.
    if mapping_of(&k).is_some_and(|m| m.method == Some(map::Method::SpoolerKey)) {
        spool::refresh(&k);
    }
    unsafe { *out = new_handle(k) };
    ERROR_SUCCESS
}

pub(crate) fn create_key(h: u32, sub: &[u8], sam: u32, out: *mut u32, disp: *mut u32) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(base) = key_of(h) else { return ERROR_BADKEY };
    if !ready() {
        return ERROR_CANTOPEN;
    }
    if !exists(&base) {
        return ERROR_BADKEY;
    }
    // (Names as given: from the root, where the key is elsewhere.)
    let place = view::locate(&base.path, sub, sam);
    let (from, sub) = match &place {
        Some(p) => p.split_at(p.iter().position(|&c| c == b'\\').unwrap_or(p.len())),
        None => (&base.path[..], sub),
    };
    let k = Key { hive: base.hive, path: join(from, sub) };
    let was = exists(&k);
    if !was && !create(base.hive, from, sub) {
        return ERROR_ACCESS_DENIED;
    }
    set_out(disp, if was { REG_OPENED_EXISTING_KEY } else { REG_CREATED_NEW_KEY });
    unsafe { *out = new_handle(k) };
    ERROR_SUCCESS
}

pub(crate) fn delete_key(h: u32, sub: &[u8], sam: u32) -> u32 {
    if key_of(h).is_none() {
        return ERROR_BADKEY;
    }
    if sub.iter().all(|&c| c == b'\\') && predefined(h) {
        return ERROR_INVALID_PARAMETER;
    }
    let k = match subkey(h, sub, sam) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if !k.path.contains(&b'\\') {
        return ERROR_ACCESS_DENIED;
    }
    if !exists(&k) {
        return ERROR_FILE_NOT_FOUND;
    }
    if store::delete_tree(&k.path, true) { ERROR_SUCCESS } else { ERROR_ACCESS_DENIED }
}

/// A key's name as given.
fn key_name(k: &Key) -> Vec<u8> {
    let last = k.path.rsplit(|&c| c == b'\\').next().unwrap_or(&[]).to_vec();
    store::name(&k.path).unwrap_or(last)
}

/// The mapping of a key (map.rs), from its stored values (a
/// spooler_value key's name too).
fn mapping_of(k: &Key) -> Option<map::Map> {
    let mut m = map::mapping(&store::map_values(&k.path), b"")?;
    if m.method == Some(map::Method::SpoolerValue) {
        m.name = key_name(k);
    }
    Some(m)
}

/// A value's type and data. A key that maps its values reads its own
/// OS2_INI_* values and the unnamed one from the registry, the others
/// from what it maps.
pub(crate) fn query_value(h: u32, name: &[u8]) -> Result<(u32, Vec<u8>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    if !name.is_empty() && !map::is_map_name(name) {
        if let Some(m) = mapping_of(&k).filter(|m| m.maps_values()) {
            return m.get(name);
        }
    }
    match store::value(&k.path, &upper(name)) {
        Some((_, t, d)) => Ok((t, d)),
        None if name.is_empty() => Ok((REG_SZ, alloc::vec![0])),
        None => Err(ERROR_FILE_NOT_FOUND),
    }
}

/// The i-th value: (name, type, data); a key that maps its values lists
/// what it maps (not its OS2_INI_* values; a spooler_key key its other
/// values).
pub(crate) fn enum_value(h: u32, i: u32) -> Result<(Vec<u8>, u32, Vec<u8>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    match mapping_of(&k) {
        Some(m) if m.maps_values() => m.ith(i),
        Some(_) => stored(&k).into_iter().filter(|v| !map::is_map_name(&v.0)).nth(i as usize).ok_or(ERROR_NO_MORE_ITEMS),
        None => stored(&k).into_iter().nth(i as usize).ok_or(ERROR_NO_MORE_ITEMS),
    }
}

/// Every value enum_value lists (for a mapped key, up to the first
/// error, as IBM's RegQueryInfoKey counts them).
fn all_values(k: &Key) -> Vec<(Vec<u8>, u32, Vec<u8>)> {
    match mapping_of(k) {
        Some(m) if m.maps_values() => (0..).map_while(|i| m.ith(i).ok()).collect(),
        Some(_) => stored(k).into_iter().filter(|v| !map::is_map_name(&v.0)).collect(),
        None => stored(k),
    }
}

/// The i-th subkey's name as given.
pub(crate) fn enum_key(h: u32, i: u32) -> Result<Vec<u8>, u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    store::child(&k.path, i).ok_or(ERROR_NO_MORE_ITEMS)
}

/// Store a value. Its OS2_INI_* values (REG_SZ) make a key map its
/// values: only on a key without other values, and only with an access
/// method IBM's REGISTRY knows; a key that maps takes no other values.
/// Strings get their NUL when the data leave it out.
pub(crate) fn set_value(h: u32, name: &[u8], ty: u32, mut d: Vec<u8>) -> u32 {
    let Some(k) = key_of(h) else { return ERROR_BADKEY };
    if !exists(&k) {
        return ERROR_BADKEY;
    }
    if is_string(ty) && d.last() != Some(&0) {
        d.push(0);
    }
    if ty == REG_SZ && map::is_map_name(name) {
        if !stored(&k).iter().all(|v| v.1 == REG_SZ && map::is_map_name(&v.0)) {
            return ERROR_INVALID_NAME;
        }
        if map::same(name, map::ACCESS_METHOD) && map::method(&d).is_none() {
            return ERROR_INVALID_NAME;
        }
    } else if map::mapping(&store::map_values(&k.path), b"").is_some() {
        return ERROR_INVALID_NAME;
    }
    if !store::set_value(&k.path, name, ty, &d) {
        return ERROR_ACCESS_DENIED;
    }
    if ty == REG_SZ && map::same(name, map::ACCESS_METHOD) && map::method(&d) == Some(map::Method::SpoolerKey) {
        spool::refresh(&k);
    }
    ERROR_SUCCESS
}

/// Delete a value; of a key that maps its values only the OS2_INI_*
/// values and the unnamed one (what it maps is not written).
pub(crate) fn delete_value(h: u32, name: &[u8]) -> u32 {
    let Some(k) = key_of(h) else { return ERROR_BADKEY };
    if !name.is_empty() && !map::is_map_name(name) && mapping_of(&k).is_some() {
        return ERROR_INVALID_NAME;
    }
    if store::delete_value(&k.path, &upper(name)) { ERROR_SUCCESS } else { ERROR_FILE_NOT_FOUND }
}

/// What RegQueryInfoKey reports: the subkey names and the values.
pub(crate) fn key_info(h: u32) -> Result<(Vec<Vec<u8>>, Vec<(Vec<u8>, u32, Vec<u8>)>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    Ok((children(&k).into_iter().map(|c| c.1).collect(), all_values(&k)))
}

pub(crate) fn zero_filetime(ft: *mut u32) {
    if !ft.is_null() {
        unsafe {
            *ft = 0;
            *ft.add(1) = 0;
        }
    }
}

// ---- The calls ----

/// RegOpenKeyExA(hKey, lpSubKey, ulOptions, samDesired, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegOpenKeyExA(h: u32, sub: *const u8, _opt: u32, sam: u32, out: *mut u32) -> u32 {
    open_key(h, &cstr(sub), sam, out)
}

/// RegOpenKeyA(hKey, lpSubKey, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegOpenKeyA(h: u32, sub: *const u8, out: *mut u32) -> u32 {
    RegOpenKeyExA(h, sub, 0, 0, out)
}

/// RegCreateKeyExA(hKey, lpSubKey, Reserved, lpClass, dwOptions,
/// samDesired, lpSecurityAttributes, phkResult, lpdwDisposition).
#[unsafe(no_mangle)]
pub extern "C" fn RegCreateKeyExA(h: u32, sub: *const u8, _r: u32, _class: *const u8, _opt: u32, sam: u32, _sec: u32, out: *mut u32, disp: *mut u32) -> u32 {
    create_key(h, &cstr(sub), sam, out, disp)
}

/// RegCreateKeyA(hKey, lpSubKey, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegCreateKeyA(h: u32, sub: *const u8, out: *mut u32) -> u32 {
    RegCreateKeyExA(h, sub, 0, core::ptr::null(), 0, 0, 0, out, core::ptr::null_mut())
}

/// RegCloseKey(hKey).
#[unsafe(no_mangle)]
pub extern "C" fn RegCloseKey(h: u32) -> u32 {
    if predefined(h) {
        return ERROR_SUCCESS;
    }
    let Some(i) = h.checked_sub(KEY_BASE) else { return ERROR_BADKEY };
    match open_keys().get_mut(i as usize) {
        Some(e @ Some(_)) => {
            *e = None;
            ERROR_SUCCESS
        }
        _ => ERROR_BADKEY,
    }
}

/// RegFlushKey(hKey): what was written is on the disk.
#[unsafe(no_mangle)]
pub extern "C" fn RegFlushKey(h: u32) -> u32 {
    store::flush(u32::MAX);
    if key_of(h).is_some() { ERROR_SUCCESS } else { ERROR_BADKEY }
}

/// RegDeleteKeyA(hKey, lpSubKey): with its subkeys and values. A
/// predefined key itself cannot be deleted.
#[unsafe(no_mangle)]
pub extern "C" fn RegDeleteKeyA(h: u32, sub: *const u8) -> u32 {
    delete_key(h, &cstr(sub), 0)
}

/// RegDeleteKeyEx(hKey, lpSubKey, samDesired, Reserved): a key of the view
/// samDesired says.
#[unsafe(no_mangle)]
pub extern "C" fn RegDeleteKeyExA(h: u32, sub: *const u8, sam: u32, _r: u32) -> u32 {
    delete_key(h, &cstr(sub), sam)
}

/// RegDeleteValueA(hKey, lpValueName).
#[unsafe(no_mangle)]
pub extern "C" fn RegDeleteValueA(h: u32, name: *const u8) -> u32 {
    delete_value(h, &cstr(name))
}

/// RegEnumKeyExA(hKey, dwIndex, lpName, lpcName, lpReserved, lpClass,
/// lpcClass, lpftLastWriteTime): *lpcName counts characters without the
/// NUL on return.
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumKeyExA(h: u32, i: u32, name: *mut u8, pcch: *mut u32, _r: u32, class: *mut u8, pcclass: *mut u32, ft: *mut u32) -> u32 {
    if key_of(h).is_none() {
        return ERROR_BADKEY;
    }
    if name.is_null() || pcch.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let n = match enum_key(h, i) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut cb = unsafe { *pcch };
    let r = copy_out(&n, true, name, &mut cb);
    if r != ERROR_SUCCESS {
        return r;
    }
    unsafe { *pcch = n.len() as u32 };
    if !class.is_null() && !pcclass.is_null() && unsafe { *pcclass } > 0 {
        unsafe {
            *class = 0;
            *pcclass = 0;
        }
    }
    zero_filetime(ft);
    ERROR_SUCCESS
}

/// RegEnumKeyA(hKey, dwIndex, lpName, cchName).
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumKeyA(h: u32, i: u32, name: *mut u8, cch: u32) -> u32 {
    let mut n = cch;
    RegEnumKeyExA(h, i, name, &mut n, 0, core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut())
}

/// RegEnumValueA(hKey, dwIndex, lpValueName, lpcValueName, lpReserved,
/// lpType, lpData, lpcbData).
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumValueA(h: u32, i: u32, name: *mut u8, pcch: *mut u32, _r: u32, ty: *mut u32, data: *mut u8, pcb: *mut u32) -> u32 {
    if key_of(h).is_none() {
        return ERROR_BADKEY;
    }
    if name.is_null() || pcch.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (n, t, d) = match enum_value(h, i) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut cb = unsafe { *pcch };
    let r = copy_out(&n, true, name, &mut cb);
    if r != ERROR_SUCCESS {
        return r;
    }
    unsafe { *pcch = n.len() as u32 };
    set_out(ty, t);
    if !pcb.is_null() {
        return copy_out(&d, false, data, pcb);
    }
    ERROR_SUCCESS
}

/// RegQueryValueExA(hKey, lpValueName, lpReserved, lpType, lpData,
/// lpcbData): a missing unnamed value reads as an empty REG_SZ.
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryValueExA(h: u32, name: *const u8, _r: u32, ty: *mut u32, data: *mut u8, pcb: *mut u32) -> u32 {
    if pcb.is_null() && !data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (t, d) = match query_value(h, &cstr(name)) {
        Ok(v) => v,
        Err(e) => return e,
    };
    set_out(ty, t);
    copy_out(&d, false, data, pcb)
}

/// RegQueryValueA(hKey, lpSubKey, lpValue, lpcbValue): the unnamed value
/// of a subkey, a string.
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryValueA(h: u32, sub: *const u8, data: *mut u8, pcb: *mut u32) -> u32 {
    let mut k = 0;
    let r = RegOpenKeyExA(h, sub, 0, 0, &mut k);
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = RegQueryValueExA(k, b"\0".as_ptr(), 0, core::ptr::null_mut(), data, pcb);
    RegCloseKey(k);
    r
}

/// RegSetValueExA(hKey, lpValueName, Reserved, dwType, lpData, cbData):
/// as in IBM's, Reserved must be 0, a string needs its data and the data
/// stay below 16365 bytes (IBM keeps strings in Unicode, 32K at most).
#[unsafe(no_mangle)]
pub extern "C" fn RegSetValueExA(h: u32, name: *const u8, r: u32, ty: u32, data: *const u8, cb: u32) -> u32 {
    if r != 0 || cb >= 0x3fed || (is_string(ty) && data.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let d = if data.is_null() { Vec::new() } else { unsafe { core::slice::from_raw_parts(data, cb as usize) }.to_vec() };
    set_value(h, &cstr(name), ty, d)
}

/// RegSetValueA(hKey, lpSubKey, dwType, lpData, cbData): the unnamed
/// value of a subkey (made if need be), a REG_SZ.
#[unsafe(no_mangle)]
pub extern "C" fn RegSetValueA(h: u32, sub: *const u8, ty: u32, data: *const u8, _cb: u32) -> u32 {
    if ty != REG_SZ || data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut k = 0;
    let r = RegCreateKeyA(h, sub, &mut k);
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = set_value(k, b"", REG_SZ, cstr(data));
    RegCloseKey(k);
    r
}

/// RegQueryInfoKeyA(hKey, lpClass, lpcClass, lpReserved, lpcSubKeys,
/// lpcMaxSubKeyLen, lpcMaxClassLen, lpcValues, lpcMaxValueNameLen,
/// lpcMaxValueLen, lpcbSecurityDescriptor, lpftLastWriteTime).
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryInfoKeyA(
    h: u32,
    class: *mut u8,
    pcclass: *mut u32,
    _r: u32,
    subkeys: *mut u32,
    max_sub: *mut u32,
    max_class: *mut u32,
    nvalues: *mut u32,
    max_name: *mut u32,
    max_data: *mut u32,
    sec: *mut u32,
    ft: *mut u32,
) -> u32 {
    let (kids, vals) = match key_info(h) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !class.is_null() && !pcclass.is_null() && unsafe { *pcclass } > 0 {
        unsafe { *class = 0 };
    }
    set_out(pcclass, 0);
    set_out(subkeys, kids.len() as u32);
    set_out(max_sub, kids.iter().map(|k| k.len()).max().unwrap_or(0) as u32);
    set_out(max_class, 0);
    set_out(nvalues, vals.len() as u32);
    set_out(max_name, vals.iter().map(|v| v.0.len()).max().unwrap_or(0) as u32);
    set_out(max_data, vals.iter().map(|v| v.2.len()).max().unwrap_or(0) as u32);
    set_out(sec, 0);
    zero_filetime(ft);
    ERROR_SUCCESS
}

/// KRegInit/KRegTerm (IBM's REGISTRY server and converter call them):
/// nothing to set up.
#[unsafe(no_mangle)]
pub extern "C" fn KRegInit() -> u32 {
    ERROR_SUCCESS
}

/// Rs2RegBatch(on): from 1 to 0 what this process writes is one
/// transaction, committed at the end (another 1 commits and goes on).
/// Other processes wait to write meanwhile, so commit often. An
/// installer's 27,000 values take a tenth of the time so.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2RegBatch(on: u32) -> u32 {
    store::transaction(on != 0);
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "C" fn KRegTerm() -> u32 {
    ERROR_SUCCESS
}
