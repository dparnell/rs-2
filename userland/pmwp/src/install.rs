//! Making the desktop's objects, as IBM's shell does on its first start:
//! MAKEINI puts INI.RC's `PM_InstallClass` (class and DLL) and
//! `PM_InstallObject` entries in OS2.INI, and the shell makes them and
//! removes the entries. A `PM_InstallObject` key is
//! `title;class;location;flags`, its value the setup string; `?:` is
//! the boot drive; the flags say what to do when an object with the
//! entry's OBJECTID exists: PRESERVEOLD (leave it, the default), UPDATE
//! (set it up again), REPLACE (make it anew), UPDATEONLY (only set up an
//! existing one), DELETE (remove it).
//!
//! rs2 has no INI.RC from IBM: the first start writes rs2's own entries
//! (the desktop, drives, the Startup, Programs and Command Prompts
//! folders, the Minimized Window Viewer, Window List, System Setup with
//! System, System Clock, Display and WiFi, Shut Down, the Shredder, Connections
//! with Network and Printers, the programs rs2 has) unless OS2.INI says the desktop was
//! made (`PM_Workplace` `Rs2Desktop`).

use alloc::vec::Vec;

use crate::classes_gen::m;
use crate::util::*;
use crate::{clsmgr, obj, wps};

const APP_OBJECTS: &[u8] = b"PM_InstallObject";
const APP_CLASSES: &[u8] = b"PM_InstallClass";
/// `PM_Workplace` `Rs2Desktop`: the version of rs2's desktop made.
const DESKTOP_VERSION: &[u8] = b"27";

pub fn boot_drive() -> u8 {
    let mut d = 3u32;
    unsafe { os2::DosQuerySysInfo(5, 5, &mut d, 4) };
    b'A' + d as u8 - 1
}

/// `?:` is the boot drive.
fn boot(s: &[u8]) -> Vec<u8> {
    let d = boot_drive();
    let mut out = Vec::with_capacity(s.len());
    for (i, &c) in s.iter().enumerate() {
        if c == b'?' && s.get(i + 1) == Some(&b':') {
            out.push(d);
        } else {
            out.push(c);
        }
    }
    out
}

/// rs2's desktop (its INI.RC): (title;class;location;flags, setup);
/// programs only where their files are.
fn defaults() -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut v: Vec<(&[u8], &[u8])> = alloc::vec![
        (b"Desktop;WPDesktop;?:\\;PRESERVEOLD", b"OBJECTID=<WP_DESKTOP>"),
        (b"Drives;WPDrives;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_DRIVES>"),
        (b"Command Prompts;WPFolder;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_PROMPTS>"),
        (b"Programs;WPFolder;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_PROGRAMSFOLDER>"),
        (b"Startup;WPStartup;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_START>"),
        (b"Minimized^Window Viewer;WPMinWinViewer;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_VIEWER>"),
        (b"Window List;RS2WindowList;<WP_DESKTOP>;PRESERVEOLD", b"NOCOPY=YES;OBJECTID=<RS2_WINLIST>"),
        (b"System Setup;WPFolder;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_CONFIG>"),
        // rs2's earlier System object gives way to IBM's class.
        (b"System;RS2System;<WP_CONFIG>;DELETE", b"OBJECTID=<RS2_SYSTEM>"),
        (b"System;WPSystem;<WP_CONFIG>;PRESERVEOLD", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<WP_SYSTEM>"),
        (b"System Clock;WPClock;<WP_CONFIG>;PRESERVEOLD", b"OBJECTID=<WP_CLOCK>"),
        // Version 10: IBM's Spooler object (WPSpool).
        (b"Spooler;WPSpool;<WP_CONFIG>;PRESERVEOLD", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<WP_SPOOL>"),
        (b"Keyboard;WPKeyboard;<WP_CONFIG>;PRESERVEOLD", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<WP_KEYB>"),
        (b"Mouse;WPMouse;<WP_CONFIG>;PRESERVEOLD", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<WP_MOUSE>"),
        (b"Sound;WPSound;<WP_CONFIG>;PRESERVEOLD", b"NOCOPY=YES;NODELETE=YES;OBJECTID=<WP_SOUND>"),
        // Version 15: the Hardware Manager (IBM's PNP.DLL class).
        (b"Hardware Manager;WPHwManager;<WP_CONFIG>;PRESERVEOLD", b"OBJECTID=<WP_HWMGR>"),
        (b"Color Palette;WPColorPalette;<WP_CONFIG>;PRESERVEOLD", b"OBJECTID=<WP_HIRESCLRPAL>"),
        (b"Scheme Palette;WPSchemePalette;<WP_CONFIG>;PRESERVEOLD", b"OBJECTID=<WP_SCHPAL96>"),
        (b"Font Palette;WPFontPalette;<WP_CONFIG>;PRESERVEOLD", b"OBJECTID=<WP_FNTPAL>"),
        (b"Shut Down;RS2Shutdown;<WP_DESKTOP>;PRESERVEOLD", b"NOCOPY=YES;OBJECTID=<RS2_SHUTDOWN>"),
        (b"Shredder;WPShredder;<WP_DESKTOP>;PRESERVEOLD", b"NOCOPY=YES;OBJECTID=<WP_SHRED>;LOCKEDINPLACE=YES"),
        // Connections, as IBM's INI.RC has it (Drives stays on the
        // desktop): the Network folder and the Printers folder with a
        // printer template.
        (b"Connections;WPFolder;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_CONNECTIONSFOLDER>"),
        (b"Network;WPNetwork;<WP_CONNECTIONSFOLDER>;PRESERVEOLD", b"NODELETE=YES;DEFAULTVIEW=ICON;OBJECTID=<WP_NETWORK>"),
        (b"Shared Resources and^Network Connections;RS2PeerWorkstation;<WP_CONNECTIONSFOLDER>;PRESERVEOLD", b"NOCOPY=YES;OBJECTID=<PEER_WKST>"),
        (b"Network^User Account;RS2PeerUser;<WP_CONNECTIONSFOLDER>;PRESERVEOLD", b"NOCOPY=YES;OBJECTID=<PEER_USER>"),
        (b"Printers;WPFolder;<WP_CONNECTIONSFOLDER>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_PRINTERSFOLDER>"),
        (b"Printer;WPPrinter;<WP_PRINTERSFOLDER>;PRESERVEOLD", b"TEMPLATE=YES;OBJECTID=<WP_NEWPRINTER>"),
        (b"Templates;WPTemplates;<WP_DESKTOP>;PRESERVEOLD", b"NODELETE=YES;OBJECTID=<WP_TEMPS>"),
        (b"Data File;WPDataFile;<WP_TEMPS>;PRESERVEOLD", b"TEMPLATE=YES;OBJECTID=<RS2_TEMPDATAFILE>"),
        (b"Folder;WPFolder;<WP_TEMPS>;PRESERVEOLD", b"TEMPLATE=YES;OBJECTID=<RS2_TEMPFOLDER>"),
        (b"Program;WPProgram;<WP_TEMPS>;PRESERVEOLD", b"TEMPLATE=YES;OBJECTID=<RS2_TEMPPROGRAM>"),
        // The Assistance Center, as IBM's INI.RC lays it out (the books
        // APPINST installs go in its folders).
        (b"Assistance Center;WPFolder;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<WP_ASSISTANCE>"),
        (b"Information;WPFolder;<WP_ASSISTANCE>;PRESERVEOLD", b"DEFAULTVIEW=TREE;OBJECTID=<WP_INFO>;SHOWALLINTREEVIEW=YES"),
        (b"Reference and Commands;WPFolder;<WP_INFO>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_REFCMDFOLDER>;SHOWALLINTREEVIEW=YES"),
        (b"Tasks;WPFolder;<WP_INFO>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_TASKSINFO>;SHOWALLINTREEVIEW=YES"),
        (b"Read Me;WPFolder;<WP_INFO>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_READMEFOLDER>;SHOWALLINTREEVIEW=YES"),
        (b"ReadMe;WPShadow;<WP_READMEFOLDER>;PRESERVEOLD", b"SHADOWID=?:\\README.TXT;OBJECTID=<WP_RDME>"),
        (b"Troubleshooting;WPFolder;<WP_ASSISTANCE>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_TROUBLEINFO>"),
        (b"Help Index;Mindex;<WP_INFO>;PRESERVEOLD", b"INDEX=HELP;NODELETE=YES;OBJECTID=<WP_MINDEX>"),
        (b"Online Information Overview;WPFolder;<WP_INFO>;PRESERVEOLD", b"DEFAULTVIEW=ICON;OBJECTID=<WP_INFOOVERFOLDER>;SHOWALLINTREEVIEW=YES"),
        (b"Glossary;Mindex;<WP_INFOOVERFOLDER>;PRESERVEOLD", b"INDEX=GLOSSARY;NODELETE=YES;OBJECTID=<WP_GLOSS>"),
        // rs2's books (userland/help), as IBM's INI.RC places its own.
        (b"Command Reference;WPProgram;<WP_REFCMDFOLDER>;PRESERVEOLD", b"EXENAME=?:\\OS2\\VIEW.EXE;PARAMETERS=CMDREF.INF;PROGTYPE=PM;OBJECTID=<WP_CMDREF>"),
        (b"Start Here;WPProgram;<WP_INFO>;PRESERVEOLD", b"EXENAME=?:\\OS2\\VIEW.EXE;PARAMETERS=START.INF;PROGTYPE=PM;OBJECTID=<WP_STARTHERE>"),
        (b"Start Here;WPShadow;<WP_ASSISTANCE>;PRESERVEOLD", b"SHADOWID=<WP_STARTHERE>;OBJECTID=<RS2_STARTHERESHADOW>"),
        (b"rs2 on^the Internet;WPUrl;<WP_ASSISTANCE>;PRESERVEOLD", b"URL=https://github.com/dparnell/rs-2;OBJECTID=<RS2_URL>"),
        // Version 21: the browser (url.rs picks the program), on its home page.
        (b"Web Browser;WPUrl;<WP_DESKTOP>;PRESERVEOLD", b"OBJECTID=<RS2_BROWSER>"),
        (b"OS/2 Window;WPProgram;<WP_PROMPTS>;PRESERVEOLD", b"EXENAME=*;PROGTYPE=WINDOWABLEVIO;OBJECTID=<WP_OS2WIN>"),
        (b"OS/2 Full Screen;WPProgram;<WP_PROMPTS>;PRESERVEOLD", b"EXENAME=*;PROGTYPE=FULLSCREEN;OBJECTID=<WP_OS2FS>"),
        // DOS sessions' prompts (version 9), as IBM's INI.RC has them.
        (b"DOS Window;WPProgram;<WP_PROMPTS>;PRESERVEOLD", b"EXENAME=*;PROGTYPE=WINDOWEDVDM;OBJECTID=<WP_DOSWIN>"),
        (b"DOS Full Screen;WPProgram;<WP_PROMPTS>;PRESERVEOLD", b"EXENAME=*;PROGTYPE=VDM;OBJECTID=<WP_DOSFS>"),
        // rs2's applets' folders (version 12), as IBM's INI.RC has them.
        (b"Utilities;WPFolder;<WP_PROGRAMSFOLDER>;PRESERVEOLD", b"OBJECTID=<WP_TOOLS>"),
        (b"Games;WPFolder;<WP_PROGRAMSFOLDER>;PRESERVEOLD", b"OBJECTID=<WP_GAMES>"),
    ];
    // (file, title, object ID, folder, more setup)
    let programs: &[(&[u8], &[u8], &[u8], &[u8], &[u8])] = &[
        (b"OS2\\E.EXE", b"System Editor", b"<WP_SYSED>", b"<WP_PROGRAMSFOLDER>", b"ASSOCFILTER=*.TXT,*.DOC,*.LOG,*.ME,*.CFG,*.SYS,*.INI,*.CMD;"),
        (b"OS2\\APPINST.EXE", b"Install OS/2 Applications", b"<RS2_APPINST>", b"<WP_PROGRAMSFOLDER>", b""),
        // Version 19: the BonusPak installer (Warp 4 CD).
        (b"OS2\\BONUSPAK.EXE", b"Install BonusPak", b"<RS2_BONUSPAK>", b"<WP_PROGRAMSFOLDER>", b""),
        (b"OS2\\DISPLAY.EXE", b"Display", b"<RS2_DISPLAY>", b"<WP_CONFIG>", b""),
        // Version 16: WiFi (WIFIPM.EXE, the window of WIFI.EXE).
        (b"OS2\\WIFIPM.EXE", b"WiFi", b"<RS2_WIFI>", b"<WP_CONFIG>", b""),
        // Version 25: which drivers run in processes of their own.
        (b"OS2\\DRVSETUP.EXE", b"Device Drivers", b"<RS2_DRIVERS>", b"<WP_CONFIG>", b""),
        (b"OS2\\PMINSTAL.EXE", b"Install rs2", b"<RS2_INSTALL>", b"<WP_PROGRAMSFOLDER>", b""),
        (b"OS2\\APPS\\PKGMGR.EXE", b"Package Manager", b"<RS2_PKGMGR>", b"<WP_PROGRAMSFOLDER>", b""),
        // rs2's applets (version 12): IBM's titles, object IDs, folders,
        // help panels and associations (INI.RC).
        (b"OS2\\APPS\\PICVIEW.EXE", b"Picture Viewer", b"<WP_PICV>", b"<WP_TOOLS>", b"ASSOCTYPE=Metafile,PIF file,,;ASSOCFILTER=*.MET,*.PIF,,;"),
        // Version 27: webcams (docs/CAMERA.md).
        (b"OS2\\APPS\\CAMERA.EXE", b"Camera", b"<RS2_CAMERA>", b"<WP_TOOLS>", b""),
        (b"OS2\\APPS\\PMSEEK.EXE", b"Seek and Scan Files", b"<WP_SEEK>", b"<WP_TOOLS>", b"HELPPANEL=20285;"),
        (b"OS2\\ICONEDIT.EXE", b"Icon Editor", b"<WP_ICON>", b"<WP_TOOLS>", b"ASSOCFILTER=*.BMP,*.PTR,*.ICO;HELPPANEL=20279;"),
        (b"OS2\\MPCPUMON.EXE", b"Pulse", b"<WP_PULSE>", b"<WP_TOOLS>", b"HELPPANEL=20284;"),
        // Version 23: the Task Manager, rs2's own.
        (b"OS2\\TASKMGR.EXE", b"Task Manager", b"<RS2_TASKMGR>", b"<WP_TOOLS>", b""),
        // Version 26: Linux containers (docs/LINUX.md).
        (b"OS2\\PMCONT.EXE", b"Containers", b"<RS2_CONTAINERS>", b"<WP_TOOLS>", b""),
        (b"OS2\\CLIPOS2.EXE", b"Clipboard Viewer", b"<WP_CLIPV>", b"<WP_TOOLS>", b"HELPPANEL=20274;"),
        (b"OS2\\GLOCALE.EXE", b"Locale", b"<WP_LOCALE>", b"<WP_CONFIG>", b""),
        (b"OS2\\APPS\\KLONDIKE.EXE", b"Klondike Solitaire", b"<WP_KLDK>", b"<WP_GAMES>", b"STARTUPDIR=?:\\OS2\\APPS;HELPPANEL=20295;"),
        (b"OS2\\APPS\\OS2CHESS.EXE", b"OS/2 Chess", b"<WP_CHESS>", b"<WP_GAMES>", b"STARTUPDIR=?:\\OS2\\APPS;HELPPANEL=20296;"),
        // Version 20: Hoop Flyer, rs2's 3D game (OpenGL ES, docs/GPU.md).
        (b"OS2\\APPS\\HOOPFLY.EXE", b"Hoop Flyer", b"<RS2_HOOPFLY>", b"<WP_GAMES>", b"STARTUPDIR=?:\\OS2\\APPS;ICONFILE=?:\\OS2\\APPS\\HOOPFLY.ICO;"),
    ];
    let mut out: Vec<(Vec<u8>, Vec<u8>)> = v.drain(..).map(|(k, s)| (k.to_vec(), s.to_vec())).collect();
    for &(file, title, id, folder, extra) in programs {
        let path = [&b"?:\\"[..], file].concat();
        if !file_exists(&boot(&path)) {
            continue;
        }
        let mut k = title.to_vec();
        k.extend_from_slice(b";WPProgram;");
        k.extend_from_slice(folder);
        k.extend_from_slice(b";PRESERVEOLD");
        let mut s = b"EXENAME=".to_vec();
        s.extend_from_slice(&path);
        s.extend_from_slice(b";PROGTYPE=PM;");
        s.extend_from_slice(extra);
        s.extend_from_slice(b"OBJECTID=");
        s.extend_from_slice(id);
        out.push((k, s));
    }
    // Version 24: Ombrine (docs/GO.md), beside the Web Browser. On a live
    // system the program is on the disc (launch.rs finds it there); its
    // icon is on C: in every system that has it.
    if file_exists(&boot(b"?:\\OS2\\APPS\\OMBRINE.ICO")) {
        out.push((
            b"Ombrine;WPProgram;<WP_DESKTOP>;PRESERVEOLD".to_vec(),
            b"EXENAME=?:\\OS2\\APPS\\OMBRINE.EXE;PROGTYPE=PM;ICONFILE=?:\\OS2\\APPS\\OMBRINE.ICO;OBJECTID=<RS2_OMBRINE>".to_vec(),
        ));
    }
    // The TCP/IP folder in Programs (version 13), as IBM's TCP/IP puts
    // its programs in one: (file, title, object ID, program type).
    let tcpip: [(&[u8], &[u8], &[u8], &[u8]); 3] = [
        (b"OS2\\TCPCFG2.EXE", b"TCP/IP Configuration", b"<RS2_TCPCFG>", b"PM"),
        (b"OS2\\FTP.EXE", b"FTP", b"<RS2_FTP>", b"WINDOWABLEVIO"),
        (b"OS2\\TELNET.EXE", b"Telnet", b"<RS2_TELNET>", b"WINDOWABLEVIO"),
    ];
    if file_exists(&boot(b"?:\\OS2\\TCPCFG2.EXE")) {
        out.push((b"TCP/IP;WPFolder;<WP_PROGRAMSFOLDER>;PRESERVEOLD".to_vec(), b"DEFAULTVIEW=ICON;OBJECTID=<RS2_TCPIPFOLDER>".to_vec()));
    }
    for (file, title, id, ty) in tcpip {
        let path = [&b"?:\\"[..], file].concat();
        if !file_exists(&boot(&path)) {
            continue;
        }
        let k = [title, &b";WPProgram;<RS2_TCPIPFOLDER>;PRESERVEOLD"[..]].concat();
        let s = [&b"EXENAME="[..], &path, b";PROGTYPE=", ty, b";OBJECTID=", id].concat();
        out.push((k, s));
    }
    // 4OS2 (version 16): a window and a full screen prompt beside CMD's,
    // and its book beside the Command Reference.
    if file_exists(&boot(b"?:\\OS2\\4OS2.EXE")) {
        out.push((b"4OS2 Window;WPProgram;<WP_PROMPTS>;PRESERVEOLD".to_vec(), b"EXENAME=?:\\OS2\\4OS2.EXE;PROGTYPE=WINDOWABLEVIO;OBJECTID=<RS2_4OS2WIN>".to_vec()));
        out.push((b"4OS2 Full Screen;WPProgram;<WP_PROMPTS>;PRESERVEOLD".to_vec(), b"EXENAME=?:\\OS2\\4OS2.EXE;PROGTYPE=FULLSCREEN;OBJECTID=<RS2_4OS2FS>".to_vec()));
        if file_exists(&boot(b"?:\\OS2\\BOOK\\4OS2.INF")) {
            out.push((b"4OS2 Reference;WPProgram;<WP_REFCMDFOLDER>;PRESERVEOLD".to_vec(), b"EXENAME=?:\\OS2\\VIEW.EXE;PARAMETERS=4OS2.INF;PROGTYPE=PM;OBJECTID=<RS2_4OS2REF>".to_vec()));
        }
    }
    // The Multimedia folder in Programs (version 13), with IBM's object
    // IDs where IBM's MMPM/2 has the object: the media player, the
    // Digital Audio editor, the CD Player and Volume Control objects,
    // Multimedia Setup and a shadow of the Sound object; a Multimedia
    // Templates folder in Templates with a Wave Audio template.
    if file_exists(&boot(b"?:\\MMOS2\\MPPM.EXE")) {
        out.push((b"Multimedia;MMFolder;<WP_PROGRAMSFOLDER>;PRESERVEOLD".to_vec(), b"DEFAULTVIEW=ICON;OBJECTID=<MMPM2_FOLDER>".to_vec()));
        let progs: [(&[u8], &[u8], &[u8]); 3] = [
            (b"MPPM.EXE", b"Media Player", b"<RS2_MPPM>"),
            (b"WEPM.EXE", b"Digital Audio", b"<RS2_WEPM>"),
            (b"STPM.EXE", b"Multimedia Setup", b"<MMPM2_SETUP>"),
        ];
        for (file, title, id) in progs {
            let k = [title, &b";WPProgram;<MMPM2_FOLDER>;PRESERVEOLD"[..]].concat();
            let s = [&b"EXENAME=?:\\MMOS2\\"[..], file, b";STARTUPDIR=?:\\MMOS2;PROGTYPE=PM;OBJECTID=", id].concat();
            out.push((k, s));
        }
        out.push((b"CD Player;MMCDDevice;<MMPM2_FOLDER>;PRESERVEOLD".to_vec(), b"OBJECTID=<MMPM2_CDPLAYER>".to_vec()));
        out.push((b"Volume Control;MMVolume;<MMPM2_FOLDER>;PRESERVEOLD".to_vec(), b"OBJECTID=<MMPM2_VOLUME>".to_vec()));
        out.push((b"Sound;WPShadow;<MMPM2_FOLDER>;PRESERVEOLD".to_vec(), b"SHADOWID=<WP_SOUND>;OBJECTID=<MMPM2_SNDSHAD>".to_vec()));
        out.push((b"Multimedia Templates;WPFolder;<WP_TEMPS>;PRESERVEOLD".to_vec(), b"DEFAULTVIEW=ICON;OBJECTID=<MMPM2_MMTEMPLATEFOLDER>".to_vec()));
        out.push((b"Wave Audio;MMWAV;<MMPM2_MMTEMPLATEFOLDER>;PRESERVEOLD".to_vec(), b"TEMPLATE=YES;OBJECTID=<RS2_WAVTEMPLATE>".to_vec()));
    }
    // Mahjongg's folder in Games: the program and shadows of its layouts.
    if file_exists(&boot(b"?:\\OS2\\APPS\\MAHJONGG.EXE")) {
        out.push((b"Mahjongg Solitaire;WPFolder;<WP_GAMES>;PRESERVEOLD".to_vec(), b"OBJECTID=<MAH_FOLDER>".to_vec()));
        out.push((b"Mahjongg;WPProgram;<MAH_FOLDER>;PRESERVEOLD".to_vec(), b"EXENAME=?:\\OS2\\APPS\\MAHJONGG.EXE;PROGTYPE=PM;ASSOCFILTER=*.MAH;STARTUPDIR=?:\\OS2\\APPS;HELPPANEL=32219;OBJECTID=<MAH_EXE>".to_vec()));
        for name in [&b"DEFAULT"[..], b"PYRAMID", b"FORTRESS", b"TWINPEAK"] {
            let file = [&b"?:\\OS2\\APPS\\"[..], name, b".MAH"].concat();
            if !file_exists(&boot(&file)) {
                continue;
            }
            let k = [name, b".MAH;WPShadow;<MAH_FOLDER>;PRESERVEOLD"].concat();
            let s = [&b"SHADOWID="[..], &file, b";OBJECTID=<RS2_MAH_", name, b">"].concat();
            out.push((k, s));
        }
    }
    // The LaunchPad, after the objects it shows (open at each start: its
    // shadow is in Startup).
    // It does not float over other windows (rs2's choice; IBM's floats).
    out.push((b"LaunchPad;WPLaunchPad;<WP_DESKTOP>;PRESERVEOLD".to_vec(), b"FPOBJECTS=<WP_DRIVES>,<WP_OS2WIN>,<WP_SYSED>,<WP_ASSISTANCE>;DRAWEROBJECTS=2,<WP_OS2FS>;LPFLOAT=NO;OBJECTID=<WP_LAUNCHPAD>".to_vec()));
    // Not when the user closed it (launchpad.rs).
    if prf_read(HINI_USER, b"PM_Workplace", crate::launchpad::CLOSED_KEY).is_none() {
        out.push((LP_START.0.to_vec(), LP_START.1.to_vec()));
    }
    // The WarpCenter, its first tray holding IBM's objects (those there
    // are); open at each start, at the top of the screen, unless the user
    // closed it (warpcenter.rs).
    let mut wc = crate::warpcenter::OBJECT.1.to_vec();
    wc.push(b';');
    wc.extend_from_slice(&crate::warpcenter::first_tray_setup());
    out.push((crate::warpcenter::OBJECT.0.to_vec(), wc));
    if prf_read(HINI_USER, b"PM_Workplace", crate::warpcenter::CLOSED_KEY).is_none() {
        out.push((crate::warpcenter::START.0.to_vec(), crate::warpcenter::START.1.to_vec()));
    }
    out
}

/// The LaunchPad's shadow in the Startup folder: it opens at each start.
pub const LP_START: (&[u8], &[u8]) = (b"LaunchPad;WPShadow;<WP_START>;PRESERVEOLD", b"SHADOWID=<WP_LAUNCHPAD>;OBJECTID=<RS2_LAUNCHPADSTART>");

/// One entry: done (true), or its location is not there yet (false).
pub fn install_object(key: &[u8], setup: &[u8]) -> bool {
    let parts: Vec<&[u8]> = key.split(|&c| c == b';').collect();
    let (title, class, location) = (parts.first().copied().unwrap_or(b""), parts.get(1).copied().unwrap_or(b""), parts.get(2).copied().unwrap_or(b""));
    let flags = parts.get(3).map(|f| f.to_ascii_uppercase()).unwrap_or_default();
    let setup = boot(setup);
    let id = obj::setup_pairs(&setup).into_iter().find(|(k, _)| k == b"OBJECTID").map(|(_, v)| v);
    let existing = id.as_ref().and_then(|i| wps::handle_of_id(i)).map(wps::object_from_handle).filter(|&o| o != 0);
    match flags.as_slice() {
        b"DELETE" => {
            // Even an object made non-deleteable goes.
            if let Some(o) = existing {
                let s = obj::call(m::WPObject::wpQueryStyle, &[o]) & !(obj::OBJSTYLE_NODELETE as usize);
                obj::call(m::WPObject::wpSetStyle, &[o, s]);
                obj::call(m::WPObject::wpFree, &[o]);
            }
            return true;
        }
        b"UPDATEONLY" | b"UPDATE" if existing.is_some() => {
            let o = existing.unwrap();
            let s = z(&setup);
            obj::call(m::WPObject::wpSetup, &[o, s.as_ptr() as usize]);
            obj::call(m::WPObject::wpSaveImmediate, &[o]);
            return true;
        }
        b"UPDATEONLY" => return true,
        b"REPLACE" if existing.is_some() => {
            obj::call(m::WPObject::wpFree, &[existing.unwrap()]);
        }
        _ if existing.is_some() => return true,
        _ => {}
    }
    let loc = boot(location);
    let folder = wps::object_from_location(&loc);
    if folder == 0 {
        return false;
    }
    // INI.RC's titles break lines with ^.
    let title: Vec<u8> = boot(title).into_iter().map(|c| if c == b'^' { b'\n' } else { c }).collect();
    crate::api::create_object(class, &title, &setup, &loc, 1) != 0 || {
        debug(&alloc::format!("install: {:?} was not made", core::str::from_utf8(key)));
        true
    }
}

/// Make what OS2.INI asks for (and, the first time, rs2's desktop).
pub fn run() {
    // The installer belongs to the live media: an installed system (which
    // has no PMINSTAL.EXE) drops the object its OS2.INI came with.
    if !file_exists(&boot(b"?:\\OS2\\PMINSTAL.EXE")) {
        if let Some(o) = wps::handle_of_id(b"<RS2_INSTALL>").map(wps::object_from_handle).filter(|&o| o != 0) {
            obj::call(m::WPObject::wpFree, &[o]);
        }
    }
    for k in prf_keys(HINI_USER, APP_CLASSES) {
        if let Some(v) = prf_read(HINI_USER, APP_CLASSES, &k) {
            let dll = v.strip_suffix(&[0]).unwrap_or(&v).to_vec();
            let mut t = clsmgr::table();
            if !t.iter().any(|(c, _)| eq_nocase(c, &k)) {
                t.push((k.clone(), dll));
                clsmgr::set_table(&t);
            }
        }
        prf_write(HINI_USER, APP_CLASSES, &k, None);
    }
    let mut pending: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    // Version 2 added the Minimized Window Viewer, Window List, System
    // Setup (System, Display) and Shut Down, version 3 Templates,
    // version 4 the Assistance Center, version 5 its Help Index,
    // Glossary and Internet object, version 6 the LaunchPad, version 9
    // the Shredder, Connections (Network, Printers), the System Clock and
    // IBM's System class in place of RS2System, version 10 the Spooler,
    // version 11 the Command Reference and Start Here books;
    // version 12 the applets (Utilities, Games, Locale, Mahjongg's folder);
    // version 13 the TCP/IP and Multimedia folders and the multimedia
    // classes; version 15 the Hardware Manager; version 16 4OS2's
    // prompts and book; version 17 WiFi; version 18 the WarpCenter;
    // version 19 the BonusPak installer; version 20 Hoop Flyer;
    // version 22 the Shared Resources and Network Connections notebook;
    // version 23 the Task Manager; version 24 Ombrine; version 25 Device Drivers;
    // version 26 Containers; version 27 Camera;
    // PRESERVEOLD leaves what an earlier version made.
    if prf_read(HINI_USER, b"PM_Workplace", b"Rs2Desktop").is_none_or(|v| v.strip_suffix(&[0]).unwrap_or(&v) != DESKTOP_VERSION) {
        // rs2's multimedia classes (mm.rs) in the class table, unless
        // other DLLs (IBM's MMPARTS) are registered for them; loaded now
        // so that their files take them at once.
        let mut t = clsmgr::table();
        let mut added = Vec::new();
        for c in crate::mm::CLASSES {
            if !t.iter().any(|(n, _)| eq_nocase(n, c.as_bytes())) {
                t.push((c.as_bytes().to_vec(), b"PMWP".to_vec()));
                added.push(*c);
            }
        }
        if !added.is_empty() && clsmgr::set_table(&t) {
            for c in added {
                crate::som::find_class(c.as_bytes());
            }
        }
        pending.extend(defaults());
        let mut v = DESKTOP_VERSION.to_vec();
        v.push(0);
        prf_write(HINI_USER, b"PM_Workplace", b"Rs2Desktop", Some(&v));
    }
    // Once: the national conventions (`PM_National`), which IBM's
    // MAKEINI puts in OS2.INI from INI.RC: the system country's (COUNTRY=,
    // the kernel's country table). Programs read them with their own
    // defaults for missing keys: IBM Works' file dialogs took the first
    // character of its "M/d/yy" as the date separator ("11M18M2026").
    if prf_read(HINI_USER, b"PM_National", b"iCountry").is_none() {
        crate::country::store(&crate::country::of_country(0));
    }
    // Once: the System Setup objects IBM keeps in WPCONFIG and WINCFG
    // (Country, Power, Special Needs, WIN-OS/2 Setup; syssetup.rs).
    pending.extend(crate::syssetup::install_entries());
    // Once: LaunchPads made before rs2 stopped floating them stop too.
    if prf_read(HINI_USER, b"PM_Workplace", b"Rs2LaunchPadNoFloat").is_none() {
        pending.push((b"LaunchPad;WPLaunchPad;<WP_DESKTOP>;UPDATEONLY".to_vec(), b"LPFLOAT=NO;OBJECTID=<WP_LAUNCHPAD>".to_vec()));
        prf_write(HINI_USER, b"PM_Workplace", b"Rs2LaunchPadNoFloat", Some(b"1\0"));
    }
    // Once: Update rs2 (PMUPD.EXE), on an installed system: the live one
    // has the installer instead, and its OS2.INI goes onto the disk.
    if prf_read(HINI_USER, b"PM_Workplace", b"Rs2Update").is_none() && file_exists(&boot(b"?:\\OS2\\PMUPD.EXE")) && !file_exists(&boot(b"?:\\OS2\\PMINSTAL.EXE")) {
        pending.push((b"Update rs2;WPProgram;<WP_CONFIG>;PRESERVEOLD".to_vec(), b"EXENAME=?:\\OS2\\PMUPD.EXE;PROGTYPE=PM;OBJECTID=<RS2_UPDATE>".to_vec()));
        prf_write(HINI_USER, b"PM_Workplace", b"Rs2Update", Some(b"1\0"));
    }
    for k in prf_keys(HINI_USER, APP_OBJECTS) {
        let v = prf_read(HINI_USER, APP_OBJECTS, &k).unwrap_or_default();
        pending.push((k.clone(), v.strip_suffix(&[0]).unwrap_or(&v).to_vec()));
        prf_write(HINI_USER, APP_OBJECTS, &k, None);
    }
    // Objects whose folders come later wait for them.
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|(k, s)| !install_object(k, s));
        if pending.len() == before {
            for (k, _) in &pending {
                debug(&alloc::format!("install: no location for {:?}", core::str::from_utf8(k)));
            }
            break;
        }
    }
}
