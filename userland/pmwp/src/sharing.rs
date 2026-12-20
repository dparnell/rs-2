//! What this computer shares and what it is connected to, as IBM's peer
//! services add it to the Workplace Shell (LSPRWPS.DLL's LSPeerWorkstation
//! and LSPeerUser classes and the items its PRDirectory, PRDisk and
//! PRPrinter put in menus; studied from its dialogs, strings and help),
//! in rs2's own words, on `lanreq` and SMBSRV.EXE (docs/LAN.md):
//!
//! - **Shared Resources and Network Connections** (`<PEER_WKST>` in the
//!   Connections folder): a settings notebook with the pages Identity,
//!   Connections, Shares, Permissions, Users, Groups and Configuration.
//!   Its menu has Statistics, Open files, Active sessions and Start or
//!   Stop server.
//! - **Network User Account** (`<PEER_USER>`): who is logged on, and the
//!   password of that user's account here.
//! - Every local directory, drive and printer has **Start sharing...**
//!   in its menu, and when it is shared **Stop sharing**, **Update
//!   share...** and **Manage access...**.
//! - At the desktop's start the server starts if the Identity page says
//!   so, and when connections are to be made again at logon and nobody is
//!   logged on, the Logon dialog comes.

#![allow(static_mut_refs)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use lanreq::server;
use smbsrv::config::{self, Accounts, Acl, GroupDef, Saved, ShareDef, UserDef};

use crate::book;
use crate::classes_gen::m;
use crate::form::{self, *};
use crate::methods;
use crate::netpages::{self, Kind, Where};
use crate::pm::*;
use crate::setup::{check, checked, radio, spin, spin_init, spin_value};
use crate::som;
use crate::wps::{self, Impl};

const TITLE: &str = "Shared Resources and Network Connections";

const ID_LIST: u16 = 1200;
/// The buttons under a list, in order.
const ID_ACT: u16 = 1210;

/// What an error number means (NET.MSG's text, or the number).
pub fn why(e: u32) -> String {
    match e {
        5 => "Access is refused.".into(),
        86 => "The user ID or password is wrong.".into(),
        3 | 2 => "The system cannot find it.".into(),
        53 | 67 => "The server or its resource was not found.".into(),
        85 => "That drive letter or port is in use.".into(),
        e if e >= 2100 => lanreq::msg::text(e).split_once(": ").map_or_else(|| alloc::format!("Error {e}."), |x| x.1.to_string()),
        e => alloc::format!("Error {e}."),
    }
}

fn failed(h: u32, what: &str, e: u32) {
    say(h, TITLE, &alloc::format!("{what} {}", why(e)));
}

fn tried(h: u32, what: &str, r: Result<(), u32>) -> bool {
    match r {
        Ok(()) => true,
        Err(e) => {
            failed(h, what, e);
            false
        }
    }
}

fn yes(b: bool) -> String {
    if b { "Yes" } else { "No" }.into()
}

// ---- The lists ----

#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
enum List {
    Connections,
    Shares,
    Permissions,
    Users,
    Groups,
    Files,
    Sessions,
}

const LISTS: [List; 7] = [List::Connections, List::Shares, List::Permissions, List::Users, List::Groups, List::Files, List::Sessions];

/// What a button under a list does.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    Create,
    Update,
    Delete,
    Start,
    Stop,
    Access,
    Refresh,
}

impl List {
    fn columns(self) -> &'static [&'static [u8]] {
        match self {
            List::Connections => &[b"Device\0", b"Network name\0", b"At logon\0", b"Status\0"],
            List::Shares => &[b"Share\0", b"Resource\0", b"Description\0", b"At start\0", b"Status\0"],
            List::Permissions => &[b"Resource\0", b"Who may use it\0"],
            List::Users => &[b"User ID\0", b"Description\0", b"Type\0", b"Logon\0"],
            List::Groups => &[b"Group\0", b"Description\0", b"Members\0"],
            List::Files => &[b"File\0", b"Opened for\0", b"Locks\0", b"User\0", b"Computer\0"],
            List::Sessions => &[b"Computer\0", b"User\0", b"Shares\0", b"Files\0", b"Connected\0", b"Idle\0", b"Protocol\0"],
        }
    }

    fn buttons(self) -> &'static [(&'static str, Act)] {
        match self {
            List::Connections => &[("C~reate...", Act::Create), ("~Update...", Act::Update), ("Co~nnect", Act::Start), ("D~isconnect", Act::Stop), ("~Delete", Act::Delete), ("Re~fresh", Act::Refresh)],
            List::Shares => &[("C~reate...", Act::Create), ("~Update...", Act::Update), ("~Manage access...", Act::Access), ("~Delete", Act::Delete), ("~Start share", Act::Start), ("S~top share", Act::Stop), ("Re~fresh", Act::Refresh)],
            List::Permissions | List::Users | List::Groups => &[("C~reate...", Act::Create), ("~Update...", Act::Update), ("~Delete", Act::Delete), ("Re~fresh", Act::Refresh)],
            List::Files => &[("~Close file", Act::Delete), ("Re~fresh", Act::Refresh)],
            List::Sessions => &[("~End session", Act::Delete), ("Re~fresh", Act::Refresh)],
        }
    }

    /// The rows: a key and the columns.
    fn rows(self) -> Vec<(String, Vec<String>)> {
        let v = |x: &[&str]| -> Vec<String> { x.iter().map(|s| s.to_string()).collect() };
        match self {
            List::Connections => {
                let saved = server::uses_file().all();
                let now = lanreq::uses().unwrap_or_default();
                let mut r: Vec<(String, Vec<String>)> = Vec::new();
                for u in now.iter().filter(|u| u.typ != lanreq::TYPE_IPC && !u.remote.to_ascii_uppercase().ends_with("\\IPC$")) {
                    let auto = !u.local.is_empty() && saved.iter().any(|s| same_device(&s.local, &u.local) && s.auto);
                    let key = if u.local.is_empty() { u.remote.clone() } else { device(&u.local) };
                    r.push((key, v(&[&device(&u.local), &u.remote, &yes(auto), if u.status == 0 { "Connected" } else { "Not connected" }])));
                }
                for s in saved.iter().filter(|s| !now.iter().any(|u| same_device(&s.local, &u.local))) {
                    r.push((device(&s.local), v(&[&device(&s.local), &s.remote, &yes(s.auto), "Not connected"])));
                }
                r
            }
            List::Shares => server::all()
                .into_iter()
                .map(|(d, uses)| {
                    let st = match uses {
                        None => "Off".to_string(),
                        Some(0) => "Shared".to_string(),
                        Some(1) => "Shared, 1 user".to_string(),
                        Some(n) => alloc::format!("Shared, {n} users"),
                    };
                    (d.name.clone(), v(&[&d.name, &shown_resource(&d), &d.remark, &yes(d.auto), &st]))
                })
                .collect(),
            List::Permissions => server::accounts().acls().into_iter().map(|a| (a.resource.clone(), v(&[&a.resource, &acl_text(&a)]))).collect(),
            List::Users => server::accounts()
                .users()
                .into_iter()
                .map(|u| {
                    let l = if !u.logon { "Denied" } else if u.hash.is_none() { "No password" } else { "Allowed" };
                    (u.name.clone(), v(&[&u.name, &u.comment, if u.admin { "Administrator" } else { "User" }, l]))
                })
                .collect(),
            List::Groups => server::accounts().groups().into_iter().map(|g| (g.name.clone(), v(&[&g.name, &g.comment, &g.members.join(", ")]))).collect(),
            List::Files => server::files()
                .unwrap_or_default()
                .into_iter()
                .map(|f| {
                    // The letters NET FILE shows: 1 read, 2 write, 4 create.
                    let mode = match f.mode & 7 {
                        1 => "Reading",
                        2 => "Writing",
                        0 => "",
                        _ => "Reading and writing",
                    };
                    (f.id.to_string(), v(&[&f.path, mode, &f.locks.to_string(), &f.user, &f.computer]))
                })
                .collect(),
            List::Sessions => server::sessions()
                .unwrap_or_default()
                .into_iter()
                .map(|s| (s.computer.clone(), v(&[&s.computer, &s.user, &s.conns.to_string(), &s.opens.to_string(), &clock(s.active), &clock(s.idle), &s.dialect])))
                .collect(),
        }
    }
}

/// Seconds as h:mm:ss.
fn clock(s: u32) -> String {
    alloc::format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `X` as `X:`, `LPT1` as it is.
fn device(l: &str) -> String {
    let l = l.trim_end_matches(':').to_ascii_uppercase();
    if l.len() == 1 { alloc::format!("{l}:") } else { l }
}

fn same_device(a: &str, b: &str) -> bool {
    !a.is_empty() && device(a) == device(b)
}

fn shown_resource(d: &ShareDef) -> String {
    if d.printer { alloc::format!("{} (printer)", d.resource) } else { d.resource.clone() }
}

/// What a permission amounts to, in words.
fn perm_text(p: &str) -> String {
    match p {
        "N" | "" => "no access".into(),
        "Y" => "may print".into(),
        config::READ => "read only".into(),
        config::CHANGE => "read and write".into(),
        p => p.into(),
    }
}

fn acl_text(a: &Acl) -> String {
    if let Some(p) = a.is_basic() {
        return alloc::format!("Everyone: {}", perm_text(p));
    }
    a.entries.iter().map(|(n, p)| alloc::format!("{n}: {}", perm_text(p))).collect::<Vec<_>>().join("; ")
}

// ---- The list pages and dialogs ----

fn refresh(h: u32, l: List) {
    table_fill(h, ID_LIST, l.rows());
}

/// A list's button (or a double click: Update).
fn act(h: u32, l: List, a: Act) {
    let key = table_key(h, ID_LIST);
    let need = !matches!(a, Act::Create | Act::Refresh);
    if need && key.is_none() {
        return say(h, TITLE, "Select one in the list first.");
    }
    let key = key.unwrap_or_default();
    match (l, a) {
        (_, Act::Refresh) | (List::Connections, Act::Access) => {}
        (List::Connections, Act::Create) => {
            connection(h, None, None);
        }
        (List::Connections, Act::Update) => {
            let Some(s) = connection_of(&key) else { return };
            connection(h, Some(s), None);
        }
        (List::Connections, Act::Start) => {
            let Some(s) = connection_of(&key) else { return };
            make_connection(h, &s);
        }
        (List::Connections, Act::Stop) => {
            end_connection(h, &key);
        }
        (List::Connections, Act::Delete) => {
            if !form::ask(h, TITLE, &alloc::format!("Delete the connection {key}?")) || !end_connection(h, &key) {
                return;
            }
            forget_connection(h, &key);
        }
        (List::Shares, Act::Create) => {
            share_dialog(h, None, None);
        }
        (List::Shares, _) => {
            let Some((d, uses)) = server::all().into_iter().find(|x| x.0.name == key) else { return refresh(h, l) };
            match a {
                Act::Update => {
                    share_dialog(h, Some(d), None);
                }
                Act::Access => {
                    manage_access(h, &server::access_name(&d));
                }
                Act::Start => {
                    if uses.is_none() && server_ready(h) && !server::active().unwrap_or_default().iter().any(|x| x.0.name == d.name) {
                        tried(h, &alloc::format!("{key} could not be shared."), server::share(&d));
                    }
                }
                Act::Stop => {
                    if uses.is_some() && may_stop(h, &d, uses) {
                        tried(h, &alloc::format!("{key} is still shared."), server::unshare(&key));
                    }
                }
                _ => {
                    if form::ask(h, TITLE, &alloc::format!("Delete the share {key}? {} itself stays as it is.", d.resource)) {
                        tried(h, &alloc::format!("{key} was not deleted."), server::remove(&key));
                    }
                }
            }
        }
        (List::Permissions, Act::Create) => {
            if let Some(r) = choose_resource(h) {
                manage_access(h, &r);
            }
        }
        (List::Permissions, Act::Update) => {
            manage_access(h, &key);
        }
        (List::Permissions, _) => {
            if form::ask(h, TITLE, &alloc::format!("Delete the permissions of {key}? Then only administrators can use it, unless a directory above it has permissions.")) {
                let mut f = server::accounts();
                f.remove_acl(&key);
                save_accounts(h, &f);
            }
        }
        (List::Users, Act::Create) => {
            user_dialog(h, None);
        }
        (List::Users, Act::Update) => {
            user_dialog(h, server::accounts().user(&key));
        }
        (List::Users, _) => {
            if form::ask(h, TITLE, &alloc::format!("Delete the user account {key}?")) {
                let mut f = server::accounts();
                f.remove_user(&key);
                save_accounts(h, &f);
            }
        }
        (List::Groups, Act::Create) => {
            group_dialog(h, None);
        }
        (List::Groups, Act::Update) => {
            group_dialog(h, server::accounts().group(&key));
        }
        (List::Groups, _) => {
            if form::ask(h, TITLE, &alloc::format!("Delete the group {key}? Its members keep their accounts.")) {
                let mut f = server::accounts();
                f.remove_group(&key);
                save_accounts(h, &f);
            }
        }
        (List::Files, _) => {
            if form::ask(h, TITLE, "Close this file? Whoever has it open can lose what is not saved.") {
                tried(h, "The file was not closed.", server::ask(&["CLOSE", &key]).map(|_| ()));
            }
        }
        (List::Sessions, _) => {
            if form::ask(h, TITLE, &alloc::format!("End the session of {key}? Its open files are closed, and what is not saved can be lost.")) {
                tried(h, "The session goes on.", server::ask(&["KILL", &key]).map(|_| ()));
            }
        }
    }
    refresh(h, l);
}

/// The list and, under it, its buttons four in a row.
fn list_items(l: List, (cx, cy): (i16, i16), bottom: i16) -> Vec<Item> {
    let b = l.buttons();
    let rows = (b.len() as i16 + 3) / 4;
    let top = bottom + rows * 15;
    let mut v = alloc::vec![table(ID_LIST, (6, top + 2, cx - 12, cy - top - 4))];
    for (i, (t, _)) in b.iter().enumerate() {
        let (r, c) = (i as i16 / 4, i as i16 % 4);
        v.push(button(t, ID_ACT + i as u16, (6 + c * 57, bottom + (rows - 1 - r) * 15, 54)));
    }
    v
}

/// A command or notification of a list's page; true when it was one.
fn list_event(h: u32, l: List, ev: &Ev) -> bool {
    match *ev {
        Ev::Init => {
            table_init(h, ID_LIST, l.columns());
            refresh(h, l);
        }
        Ev::Command(id) if id >= ID_ACT => match l.buttons().get((id - ID_ACT) as usize) {
            Some(&(_, a)) => act(h, l, a),
            None => return false,
        },
        Ev::Control(ID_LIST, CN_ENTER) if l.buttons().iter().any(|b| b.1 == Act::Update) => act(h, l, Act::Update),
        _ => return false,
    }
    true
}

extern "C" fn list_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    let id = (a & 0xffff) as u16;
    let ev = match msg {
        WM_INITDLG => {
            unsafe { WinSetWindowULong(h, QWL_USER, b) };
            Ev::Init
        }
        WM_COMMAND => Ev::Command(id),
        WM_CONTROL => Ev::Control(id, a >> 16),
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    };
    let l = LISTS[unsafe { WinQueryWindowULong(h, QWL_USER) } as usize % LISTS.len()];
    list_event(h, l, &ev);
    0
}

/// The page's height in dialog units; what is above the buttons goes to
/// its top.
const PAGE: i16 = 172;

fn page(o: usize, nb: u32, proc_: extern "C" fn(u32, u32, u32, u32) -> u32, param: u32, mut items: Vec<Item>, tab: &'static [u8]) {
    let top = items.iter().map(|i| i.y + i.cy).max().unwrap_or(0);
    for i in items.iter_mut().filter(|i| i.class != WC_BUTTON || i.style & 0xf == BS_AUTOCHECKBOX) {
        i.y += (PAGE - 4 - top).max(0);
    }
    let p = book::make_page(nb, proc_, &template(book::page_frame(), items), param as usize);
    if p != 0 {
        book::insert(o, nb, p, tab);
    }
}

fn list_page(o: usize, nb: u32, l: List, tab: &'static [u8]) {
    page(o, nb, list_proc, l as u32, list_items(l, (236, PAGE), 2), tab);
}

/// Open files and Active sessions.
fn list_dialog(h: u32, l: List, title: &str) {
    if !server::running() {
        return say(h, title, "The server is not running, so nobody uses this computer.");
    }
    let mut items = list_items(l, (320, 130), 20);
    items.push(item(WC_BUTTON, b"Close", WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0400, (6, 4, 54, 14), DID_CANCEL as u16));
    form::run(h, title, (320, 130), items, &mut |h, ev| {
        list_event(h, l, &ev);
        false
    });
}

// ---- Connections ----

/// The saved connection of a device, or the one made now.
fn connection_of(key: &str) -> Option<Saved> {
    server::uses_file().all().into_iter().find(|s| same_device(&s.local, key)).or_else(|| {
        let u = lanreq::uses().ok()?.into_iter().find(|u| same_device(&u.local, key))?;
        Some(Saved { local: device(&u.local), remote: u.remote, auto: false, prompt: false, user: String::new() })
    })
}

/// Make the connection, asking for its password if it wants one.
fn make_connection(h: u32, s: &Saved) -> bool {
    if let Err(e) = lanreq::ensure_started(&[]) {
        failed(h, "The LAN requester could not be started.", e);
        return false;
    }
    let mut ask_first = s.prompt;
    loop {
        let pw = if ask_first {
            match password_dialog(h, s) {
                Some(p) => Some(p),
                None => return false,
            }
        } else {
            None
        };
        match server::connect(s, pw.as_deref()) {
            Ok(()) => break,
            // No password given: the user logged on may not.
            Err(5 | 86 | 2201) if pw.is_none() => ask_first = true,
            Err(e) => {
                failed(h, &alloc::format!("{} was not connected to {}.", device(&s.local), s.remote), e);
                return false;
            }
        }
    }
    crate::fs::refresh_drives();
    true
}

const ID_USER: u16 = 1300;
const ID_PASSWORD: u16 = 1301;

/// Connection password: the password (and, in `LAST_USER`'s place, the
/// user) for one connection.
fn password_dialog(h: u32, s: &Saved) -> Option<String> {
    let mut got = None;
    let user = if s.user.is_empty() { lanreq::status().user } else { s.user.clone() };
    let mut items = alloc::vec![
        label("The password for this network resource:", (8, 64, 200)),
        label(&s.remote, (16, 52, 200)),
        label("User ID", (8, 38, 50)),
        label(&user, (64, 38, 140)),
        label("Password", (8, 24, 50)),
        entry(ID_PASSWORD, (64, 24, 130), ES_UNREADABLE),
    ];
    items.extend(ok_cancel("~OK"));
    form::run(h, "Connection Password", (220, 78), items, &mut |h, ev| match ev {
        Ev::Init => {
            limit(h, ID_PASSWORD, 127);
            false
        }
        Ev::Command(1) => {
            got = Some(text(&item_text(h, ID_PASSWORD as u32)));
            true
        }
        _ => false,
    });
    got
}

/// End a connection; false when it goes on.
fn end_connection(h: u32, key: &str) -> bool {
    let name = key.trim_end_matches(':');
    match lanreq::use_del(name, false) {
        Err(lanreq::NERR_OPEN_FILES) => {
            if !form::ask(h, TITLE, &alloc::format!("Files are open on {key}. End the connection all the same? What is not saved can be lost.")) {
                return false;
            }
            if let Err(e) = lanreq::use_del(name, true) {
                failed(h, &alloc::format!("{key} is still connected."), e);
                return false;
            }
        }
        // It was not connected.
        Ok(()) | Err(lanreq::NERR_USE_NOT_FOUND | lanreq::NERR_WKSTA_NOT_STARTED) => {}
        Err(e) => {
            failed(h, &alloc::format!("{key} is still connected."), e);
            return false;
        }
    }
    crate::fs::refresh_drives();
    true
}

/// A connection is not made again at logon.
pub fn forget_connection(h: u32, key: &str) {
    let mut f = server::uses_file();
    if f.remove(&device(key)) {
        tried(h, "The list of saved connections could not be written.", server::save_uses(&f));
    }
}

fn free_devices(printer: bool) -> Vec<String> {
    let used: Vec<String> = lanreq::uses().unwrap_or_default().into_iter().map(|u| device(&u.local)).collect();
    if printer {
        return (1..=9).map(|n| alloc::format!("LPT{n}")).filter(|p| !used.contains(p)).collect();
    }
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    (b'C'..=b'Z').filter(|&l| map & (1 << (l - b'A')) == 0).map(|l| alloc::format!("{}:", l as char)).collect()
}

const ID_REMOTE: u16 = 1310;
const ID_LOCAL: u16 = 1311;
const ID_AUTO: u16 = 1312;
const ID_PROMPT: u16 = 1313;
const ID_BROWSE: u16 = 1314;
const ID_DIR: u16 = 1315;
const ID_PRT: u16 = 1316;

/// IBM's Create a Connection, Update a Connection and Assign drive:
/// `old` is the one to update, `to` the resource it is for (and whether
/// a printer) when that is settled. True when it was made.
pub fn connection(h: u32, old: Option<Saved>, to: Option<(&str, bool)>) -> bool {
    let mut printer = to.is_some_and(|t| t.1) || old.as_ref().is_some_and(|o| o.local.to_ascii_uppercase().starts_with("LPT"));
    let remote = to.map(|t| t.0.to_string()).or(old.as_ref().map(|o| o.remote.clone())).unwrap_or_default();
    let title = if old.is_some() { "Update a Connection" } else { "Create a Connection" };
    let mut items = Vec::new();
    if to.is_none() && old.is_none() {
        items.push(label("Connect to a", (8, 118, 50)));
        items.push(radio(b"~directory", (64, 117, 60), ID_DIR, true));
        items.push(radio(b"~printer", (128, 117, 60), ID_PRT, false));
    }
    items.push(label("Network name", (8, 102, 56)));
    items.push(entry(ID_REMOTE, (66, 102, 130), if to.is_some() { ES_READONLY } else { 0 }));
    if to.is_none() {
        items.push(button("~Browse...", ID_BROWSE, (202, 99, 46)));
    }
    items.push(label("Drive or port", (8, 86, 56)));
    items.push(combo(ID_LOCAL, (66, 84, 50), 6, false));
    items.push(checkbox("~Connect again at logon", ID_AUTO, (8, 66, 200)));
    items.push(checkbox("~Ask for a password (the server does not know the user logged on)", ID_PROMPT, (8, 52, 240)));
    items.push(label("User ID there", (20, 38, 56)));
    items.push(entry(ID_USER, (80, 38, 110), 0));
    items.extend(ok_cancel("~OK"));
    let before = old.clone();
    form::run(h, title, (256, 134), items, &mut |h, ev| {
        let devices = |h: u32, printer: bool, keep: Option<&Saved>| {
            let mut free = free_devices(printer);
            let first = match keep {
                Some(k) => {
                    let d = device(&k.local);
                    if !free.contains(&d) {
                        free.push(d.clone());
                        free.sort();
                    }
                    d
                }
                // IBM's takes the last letter; ports from the first.
                None if printer => free.first().cloned().unwrap_or_default(),
                None => free.last().cloned().unwrap_or_default(),
            };
            combo_fill(h, ID_LOCAL, &free, &first);
        };
        match ev {
            Ev::Init => {
                limit(h, ID_REMOTE, 255);
                set(h, ID_REMOTE, &remote);
                check(h, ID_DIR, true);
                devices(h, printer, old.as_ref());
                let (auto, prompt, user) = old.as_ref().map_or((true, false, ""), |o| (o.auto, o.prompt, &o.user));
                check(h, ID_AUTO, auto);
                check(h, ID_PROMPT, prompt);
                set(h, ID_USER, user);
                enable(h, ID_USER, prompt);
                return focus(h, if to.is_some() { ID_LOCAL } else { ID_REMOTE });
            }
            Ev::Control(ID_DIR | ID_PRT, 1) => {
                printer = checked(h, ID_PRT);
                devices(h, printer, None);
            }
            Ev::Control(ID_PROMPT, 1) => enable(h, ID_USER, checked(h, ID_PROMPT)),
            Ev::Command(ID_BROWSE) => {
                let now = parts(&get(h, ID_REMOTE));
                let network = if now.server.is_empty() { lanreq::status().workgroup } else { netpages::group_of(&now.server) };
                if let Some(w) = netpages::access_another(if printer { Kind::Printer } else { Kind::Directory }, &Where { network, ..now }) {
                    set(h, ID_REMOTE, &alloc::format!("\\\\{}\\{}", w.server, w.resource));
                }
            }
            Ev::Command(1) => {
                let w = parts(&get(h, ID_REMOTE));
                let local = device(&get(h, ID_LOCAL));
                if w.server.is_empty() || w.resource.is_empty() {
                    say(h, title, "Type the network name as \\\\SERVER\\RESOURCE, or choose one with Browse.");
                    return false;
                }
                if local.is_empty() {
                    say(h, title, "Choose a drive letter or a printer port.");
                    return false;
                }
                let prompt = checked(h, ID_PROMPT);
                let s = Saved {
                    local,
                    remote: alloc::format!("\\\\{}\\{}", w.server, w.resource).to_ascii_uppercase(),
                    auto: checked(h, ID_AUTO),
                    prompt,
                    user: if prompt { get(h, ID_USER) } else { String::new() },
                };
                if let Some(b) = &before {
                    // Another device or resource: the old one ends.
                    let on = lanreq::uses().unwrap_or_default().into_iter().find(|u| same_device(&u.local, &b.local));
                    if !same_device(&b.local, &s.local) || on.as_ref().is_some_and(|u| !u.remote.eq_ignore_ascii_case(&s.remote)) {
                        if !end_connection(h, &b.local) {
                            return false;
                        }
                        forget_connection(h, &b.local);
                    } else if on.is_some() {
                        // Only how it comes back changes.
                        return save_connection(h, &s);
                    }
                }
                return make_connection(h, &s) && save_connection(h, &s);
            }
            _ => {}
        }
        false
    })
}

/// Keep it for the next logon, or not.
fn save_connection(h: u32, s: &Saved) -> bool {
    let mut f = server::uses_file();
    if s.auto {
        f.set(s);
    } else if !f.remove(&s.local) {
        return true;
    }
    tried(h, "The list of saved connections could not be written.", server::save_uses(&f))
}

/// `\\SERVER\RESOURCE` taken apart.
fn parts(unc: &str) -> Where {
    let mut p = unc.trim_start_matches('\\').splitn(2, '\\');
    Where { network: String::new(), server: p.next().unwrap_or("").into(), resource: p.next().unwrap_or("").trim_end_matches('\\').into() }
}

/// After a logon: make the connections that are to be made then.
pub fn reconnect(h: u32) {
    let bad = server::reconnect(|s| password_dialog(h, s));
    if !bad.is_empty() {
        let l: Vec<String> = bad.iter().map(|(s, e)| alloc::format!("{} {}: {}", device(&s.local), s.remote, why(*e))).collect();
        say(h, "Logon", &alloc::format!("These connections could not be made again:\n{}", l.join("\n")));
    }
    crate::fs::refresh_drives();
}

// ---- Shares ----

/// The server runs, or the user lets it start.
fn server_ready(h: u32) -> bool {
    if server::running() {
        return true;
    }
    form::ask(h, TITLE, "The server is not running, so nothing is shared yet. Start it now?") && start_server(h)
}

fn start_server(h: u32) -> bool {
    tried(h, "The LAN requester could not be started.", lanreq::ensure_started(&[]).map(|_| ())) && tried(h, "The server could not be started.", server::start())
}

/// Users of it lose their files when it goes.
fn may_stop(h: u32, d: &ShareDef, uses: Option<u32>) -> bool {
    match uses {
        None | Some(0) => true,
        Some(n) => form::ask(h, TITLE, &alloc::format!("{n} {} {}. Stop sharing it all the same?", if n == 1 { "user is connected to" } else { "users are connected to" }, d.name)),
    }
}

/// What can be shared: the local drives and the print queues.
fn resources() -> Vec<String> {
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    let used: Vec<String> = lanreq::uses().unwrap_or_default().into_iter().map(|u| device(&u.local)).collect();
    let mut v: Vec<String> = (0..26).filter(|i| map & (1 << i) != 0).map(|i| alloc::format!("{}:\\", (b'A' + i) as char)).filter(|d| !used.contains(&d[..2].to_string())).collect();
    v.extend(crate::printer::queues().iter().map(|q| text(&q.name)));
    v
}

/// The name a resource is shared under unless the user says another: IBM's
/// `CDRIVE`, the directory's last name, or the queue's.
fn default_name(res: &str, printer: bool) -> String {
    let base = if printer {
        res.to_string()
    } else {
        match res.trim_end_matches('\\').rsplit_once('\\') {
            Some((_, n)) => n.to_string(),
            None => alloc::format!("{}DRIVE", &res[..1]),
        }
    };
    let base: String = base.to_ascii_uppercase().chars().filter(|&c| config::share_name_ok(&c.to_string())).take(8).collect();
    let taken: Vec<String> = server::all().into_iter().map(|x| x.0.name).collect();
    let base = if base.is_empty() { "SHARE".to_string() } else { base };
    if !taken.contains(&base) {
        return base;
    }
    (2..).map(|n| alloc::format!("{base}{n}")).find(|n| !taken.contains(n)).unwrap()
}

const ID_NAME: u16 = 1320;
const ID_RESOURCE: u16 = 1321;
const ID_REMARK: u16 = 1322;
const ID_ANY: u16 = 1323;
const ID_MOST: u16 = 1324;
const ID_COUNT: u16 = 1325;
const ID_ACCESS: u16 = 1326;

/// Create a Share and Update a Share. `of`: the resource, when that is
/// settled (a folder's Start sharing). True when it was made or changed.
fn share_dialog(h: u32, old: Option<ShareDef>, of: Option<(String, bool)>) -> bool {
    let fixed = old.is_some() || of.is_some();
    let title = if old.is_some() { "Update a Share" } else { "Create a Share" };
    let mut items = alloc::vec![label("Share name", (8, 112, 60)), entry(ID_NAME, (72, 112, 80), if old.is_some() { ES_READONLY } else { 0 }), label("Resource", (8, 96, 60))];
    if fixed {
        items.push(entry(ID_RESOURCE, (72, 96, 160), ES_READONLY));
    } else {
        items.push(combo(ID_RESOURCE, (72, 94, 160), 6, false));
    }
    items.extend([
        label("Description", (8, 80, 60)),
        entry(ID_REMARK, (72, 80, 160), 0),
        label("Users at a time", (8, 64, 60)),
        radio(b"A~ny number", (72, 63, 70), ID_ANY, true),
        radio(b"At ~most", (146, 63, 40), ID_MOST, false),
        spin((188, 61, 40), ID_COUNT),
        checkbox("~Share it whenever the server starts", ID_AUTO, (8, 46, 200)),
        button("~Manage access...", ID_ACCESS, (8, 26, 74)),
    ]);
    items.extend(ok_cancel("~OK"));
    let mut named = old.is_some();
    form::run(h, title, (244, 128), items, &mut |h, ev| {
        match ev {
            Ev::Init => {
                limit(h, ID_NAME, 12);
                limit(h, ID_REMARK, 48);
                limit(h, ID_RESOURCE, 260);
                let (res, printer) = old.as_ref().map(|o| (o.resource.clone(), o.printer)).or(of.clone()).unwrap_or_default();
                if !fixed {
                    combo_fill(h, ID_RESOURCE, &resources(), "");
                }
                set(h, ID_RESOURCE, &res);
                let d = old.clone().unwrap_or_else(|| ShareDef { name: if res.is_empty() { String::new() } else { default_name(&res, printer) }, resource: res, printer, remark: String::new(), max_uses: None, auto: true });
                set(h, ID_NAME, &d.name);
                set(h, ID_REMARK, &d.remark);
                check(h, if d.max_uses.is_some() { ID_MOST } else { ID_ANY }, true);
                spin_init(h, ID_COUNT, 1, 64, d.max_uses.unwrap_or(10) as i32);
                check(h, ID_AUTO, d.auto);
            }
            // A name typed is the user's; until then it follows the
            // resource. (EN_CHANGE; CBN_EFCHANGE, CBN_ENTER.)
            Ev::Control(ID_NAME, 4) => named = !get(h, ID_NAME).is_empty(),
            Ev::Control(ID_RESOURCE, 1 | 2 | 4 | 7) if !fixed && !named => {
                let r = get(h, ID_RESOURCE);
                if !r.is_empty() {
                    let (r, p) = server::resource(&r);
                    set(h, ID_NAME, &default_name(&r, p));
                }
            }
            Ev::Command(ID_ACCESS) => {
                let r = get(h, ID_RESOURCE);
                if r.is_empty() {
                    say(h, title, "Choose the drive, directory or printer first.");
                } else {
                    manage_access(h, &access_of(&r));
                }
            }
            Ev::Command(1) => {
                let name = get(h, ID_NAME).to_ascii_uppercase();
                let r = get(h, ID_RESOURCE);
                if r.is_empty() {
                    say(h, title, "Choose the drive, directory or printer first.");
                    return false;
                }
                if !config::share_name_ok(&name) {
                    say(h, title, "A share's name has 1 to 12 letters, digits and signs, without spaces.");
                    return false;
                }
                let (resource, printer) = match &old {
                    Some(o) => (o.resource.clone(), o.printer),
                    None => server::resource(&r),
                };
                if old.is_none() && !exists(&resource, printer) {
                    say(h, title, &alloc::format!("There is no {} {resource} here.", if printer { "printer" } else { "directory" }));
                    return false;
                }
                let max_uses = if checked(h, ID_MOST) { spin_value(h, ID_COUNT).map(|n| n as u32) } else { None };
                let d = ShareDef { name, resource, printer, remark: get(h, ID_REMARK), max_uses, auto: checked(h, ID_AUTO) };
                if old.is_some() {
                    return tried(h, "The share was not changed.", server::change(&d));
                }
                // Nobody but administrators gets in without permissions.
                let a = server::access_name(&d);
                if server::accounts().nearest(&a).is_none() && !manage_access(h, &a) {
                    return false;
                }
                // Answered No, it is shared when the server starts.
                server_ready(h);
                if !tried(h, &alloc::format!("{} was not shared.", d.resource), server::add(&d, true).and_then(|_| if d.auto { Ok(()) } else { server::change(&d) })) {
                    return false;
                }
                offer_user(h);
                return true;
            }
            _ => {}
        }
        false
    })
}

fn exists(resource: &str, printer: bool) -> bool {
    if printer {
        return crate::printer::queues().iter().any(|q| text(&q.name).eq_ignore_ascii_case(resource));
    }
    let mut info = [0u8; 32];
    let p = crate::util::z(&bytes(resource));
    // FIL_STANDARD; a root is one if the drive has a disk in it.
    let rc = unsafe { os2::DosQueryPathInfo(p.as_ptr(), 1, info.as_mut_ptr(), 24) };
    rc == 0 && u32::from_le_bytes([info[20], info[21], info[22], info[23]]) & 0x10 != 0
}

/// Without a user account (and without guests) nobody gets in.
fn offer_user(h: u32) {
    let f = server::accounts();
    if f.users().iter().any(|u| u.logon && u.hash.is_some()) || lanreq::ini::Ini::load(&lanreq::ini::path()).yes("server", "guest", false) {
        return;
    }
    if form::ask(h, TITLE, "This computer has no user accounts, so nobody can log on to it from the network. Create one now?") {
        user_dialog(h, None);
    }
}

/// A resource as its permissions are kept: a path, or `\PRINT\queue`.
fn access_of(r: &str) -> String {
    if r.to_ascii_uppercase().starts_with("\\PRINT\\") {
        return r.to_ascii_uppercase();
    }
    let (resource, printer) = server::resource(r);
    if printer { alloc::format!("\\PRINT\\{resource}") } else { resource }
}

/// Select a resource to give permissions to.
fn choose_resource(h: u32) -> Option<String> {
    let mut got = None;
    let mut items = alloc::vec![label("The drive, directory or printer:", (8, 92, 180)), combo(ID_RESOURCE, (8, 76, 190), 6, false)];
    items.extend(ok_cancel("~OK"));
    form::run(h, "Select a Resource", (206, 106), items, &mut |h, ev| match ev {
        Ev::Init => {
            limit(h, ID_RESOURCE, 260);
            combo_fill(h, ID_RESOURCE, &resources(), "");
            false
        }
        Ev::Command(1) => {
            let r = get(h, ID_RESOURCE);
            let (p, printer) = server::resource(&r);
            if r.is_empty() || !exists(&p, printer) {
                say(h, "Select a Resource", "There is no such drive, directory or printer here.");
                return false;
            }
            got = Some(access_of(&r));
            true
        }
        _ => false,
    });
    got
}

// ---- Permissions ----

fn save_accounts(h: u32, f: &Accounts) -> bool {
    tried(h, "The accounts could not be written.", server::save_accounts(f))
}

const ID_SAME: u16 = 1330;
const ID_OWN: u16 = 1331;
/// No access, Read only, Read and write (or for a printer no, yes).
const ID_LEVEL: u16 = 1332;
const ID_ADD: u16 = 1336;
const ID_CHANGE: u16 = 1337;
const ID_REMOVE: u16 = 1338;
/// The letters' check boxes.
const ID_LETTER: u16 = 1340;

/// Manage Access: the same for everyone (IBM's Basic) or each user's and
/// group's own (Customized). True when there are permissions then.
fn manage_access(h: u32, resource: &str) -> bool {
    let printer = resource.to_ascii_uppercase().starts_with("\\PRINT\\");
    let f = server::accounts();
    let own = f.acl(resource);
    let above = if own.is_none() { f.nearest(resource) } else { None };
    let start = own.clone().or(above.clone());
    let levels: &[(&str, &str)] = if printer { &[("~No access", "N"), ("~May print", "Y")] } else { &[("~No access", "N"), ("~Read only", config::READ), ("Read and ~write", config::CHANGE)] };
    let mut entries: Vec<(String, String)> = start.as_ref().map(|a| a.entries.clone()).unwrap_or_default();
    let says = match (&own, &above) {
        (Some(_), _) => String::new(),
        (None, Some(a)) => alloc::format!("It has the permissions of {} until you choose OK.", a.resource),
        (None, None) => "It has no permissions yet: only administrators can use it.".into(),
    };
    let mut items = alloc::vec![label(resource, (8, 152, 230)), label(&says, (8, 141, 240)), radio(b"The ~same for all users, groups and guests", (8, 127, 220), ID_SAME, true)];
    for (i, (t, _)) in levels.iter().enumerate() {
        items.push(radio(&bytes(t), (20 + 68 * i as i16, 114, 66), ID_LEVEL + i as u16, i == 0));
    }
    items.extend([
        radio(b"~Different for each user and group", (8, 99, 220), ID_OWN, true),
        table(ID_LIST, (20, 40, 216, 57)),
        button("~Add...", ID_ADD, (20, 25, 50)),
        button("~Change...", ID_CHANGE, (74, 25, 50)),
        button("Remo~ve", ID_REMOVE, (128, 25, 50)),
    ]);
    items.extend(ok_cancel("~OK"));
    let show = |h: u32, e: &[(String, String)]| table_fill(h, ID_LIST, e.iter().map(|(n, p)| (n.clone(), alloc::vec![who(n), perm_text(p)])).collect());
    // SAME and OWN are a group of their own, apart from the levels.
    let switch = |h: u32, same: bool| {
        check(h, ID_SAME, same);
        check(h, ID_OWN, !same);
        for i in 0..levels.len() as u16 {
            enable(h, ID_LEVEL + i, same);
        }
        for id in [ID_LIST, ID_ADD, ID_CHANGE, ID_REMOVE] {
            enable(h, id, !same);
        }
    };
    form::run(h, "Manage Access", (246, 166), items, &mut |h, ev| {
        match ev {
            Ev::Init => {
                table_init(h, ID_LIST, &[b"Name\0", b"Access\0"]);
                let basic = match &start {
                    Some(a) => a.is_basic().map(|p| p.to_string()),
                    None => Some(if printer { "Y" } else { config::READ }.to_string()),
                };
                let at = levels.iter().position(|l| Some(l.1) == basic.as_deref());
                check(h, ID_LEVEL + at.unwrap_or(1) as u16, true);
                show(h, &entries);
                switch(h, at.is_some());
            }
            Ev::Control(ID_SAME, 1) => switch(h, true),
            Ev::Control(ID_OWN, 1) => switch(h, false),
            Ev::Command(ID_ADD) => {
                if let Some(e) = change_access(h, printer, None) {
                    entries.retain(|x| x.0 != e.0);
                    entries.push(e);
                    show(h, &entries);
                }
            }
            Ev::Command(ID_CHANGE) | Ev::Control(ID_LIST, CN_ENTER) => {
                let Some(k) = table_key(h, ID_LIST) else { return false };
                let Some(i) = entries.iter().position(|e| e.0 == k) else { return false };
                if let Some(e) = change_access(h, printer, Some(&entries[i])) {
                    entries[i] = e;
                    show(h, &entries);
                }
            }
            Ev::Command(ID_REMOVE) => {
                if let Some(k) = table_key(h, ID_LIST) {
                    entries.retain(|e| e.0 != k);
                    show(h, &entries);
                }
            }
            Ev::Command(1) => {
                let a = if checked(h, ID_SAME) {
                    let l = (0..levels.len()).find(|&i| checked(h, ID_LEVEL + i as u16)).unwrap_or(0);
                    Acl::basic(resource, levels[l].1)
                } else {
                    Acl { resource: resource.into(), entries: entries.clone() }
                };
                let mut f = server::accounts();
                f.set_acl(&a);
                return save_accounts(h, &f);
            }
            _ => {}
        }
        false
    })
}

/// A name of the permissions, with what it is.
fn who(n: &str) -> String {
    match n {
        "*USERS" => "All users with an account".into(),
        "*GUESTS" => "Guests (users without an account)".into(),
        "*ADMINS" => "Administrators".into(),
        n => match n.strip_prefix('*') {
            Some(g) => alloc::format!("{g} (group)"),
            None => n.into(),
        },
    }
}

const LETTERS: [(&str, char); 7] = [("~Read", 'R'), ("~Write", 'W'), ("E~xecute", 'X'), ("~Create", 'C'), ("~Delete", 'D'), ("~Attributes", 'A'), ("~Permissions", 'P')];

/// Change Access Permissions: a name and its letters.
fn change_access(h: u32, printer: bool, old: Option<&(String, String)>) -> Option<(String, String)> {
    let f = server::accounts();
    let mut names: Vec<String> = alloc::vec!["*USERS".into(), "*GUESTS".into()];
    names.extend(f.groups().into_iter().map(|g| alloc::format!("*{}", g.name)));
    names.extend(f.users().into_iter().filter(|u| !u.admin).map(|u| u.name));
    if let Some(o) = old {
        names = alloc::vec![o.0.clone()];
    }
    let shown: Vec<String> = names.iter().map(|n| who(n)).collect();
    let mut got = None;
    let mut items = alloc::vec![label("User or group", (8, 92, 56)), combo(ID_NAME, (68, 90, 140), 7, true)];
    if printer {
        items.push(checkbox("May ~print", ID_LETTER, (20, 66, 100)));
    } else {
        for (i, (t, _)) in LETTERS.iter().enumerate() {
            items.push(checkbox(t, ID_LETTER + i as u16, (20 + 66 * (i as i16 % 3), 70 - 13 * (i as i16 / 3), 64)));
        }
        items.push(label("With none of these there is no access.", (8, 28, 200)));
    }
    items.extend(ok_cancel("~OK"));
    form::run(h, "Change Access Permissions", (220, 108), items, &mut |h, ev| {
        match ev {
            Ev::Init => {
                combo_fill(h, ID_NAME, &shown, &shown[0]);
                let p = old.map_or(if printer { "Y" } else { config::READ }, |o| &o.1);
                if printer {
                    check(h, ID_LETTER, p == "Y");
                } else {
                    for (i, l) in LETTERS.iter().enumerate() {
                        check(h, ID_LETTER + i as u16, p != "N" && p.contains(l.1));
                    }
                }
            }
            Ev::Command(1) => {
                let t = get(h, ID_NAME);
                let Some(i) = shown.iter().position(|s| *s == t) else { return false };
                let p: String = if printer {
                    if checked(h, ID_LETTER) { "Y" } else { "N" }.into()
                } else {
                    (0..LETTERS.len()).filter(|&i| checked(h, ID_LETTER + i as u16)).map(|i| LETTERS[i].1).collect()
                };
                got = Some((names[i].clone(), if p.is_empty() { "N".into() } else { p }));
                return true;
            }
            _ => {}
        }
        false
    });
    got
}

// ---- Users and groups ----

const ID_COMMENT: u16 = 1350;
const ID_AGAIN: u16 = 1351;
const ID_ADMIN: u16 = 1352;
const ID_LOGONOK: u16 = 1353;
const ID_OLD: u16 = 1354;

/// Two equal, non-empty passwords, or what is wrong with them.
fn new_password(h: u32) -> Result<String, &'static str> {
    let (p, q) = (text(&item_text(h, ID_PASSWORD as u32)), text(&item_text(h, ID_AGAIN as u32)));
    if p != q {
        Err("The two passwords are not the same.")
    } else if p.is_empty() {
        Err("An account needs a password: nobody logs on from the network without one.")
    } else {
        Ok(p)
    }
}

/// Create and Update a User Account.
fn user_dialog(h: u32, old: Option<UserDef>) -> bool {
    let title = if old.is_some() { "Update a User Account" } else { "Create a User Account" };
    let mut items = alloc::vec![
        label("User ID", (8, 104, 70)),
        entry(ID_NAME, (84, 104, 100), if old.is_some() { ES_READONLY } else { 0 }),
        label("Description", (8, 90, 70)),
        entry(ID_COMMENT, (84, 90, 140), 0),
        label("Password", (8, 76, 70)),
        entry(ID_PASSWORD, (84, 76, 100), ES_UNREADABLE),
        label("Password again", (8, 62, 70)),
        entry(ID_AGAIN, (84, 62, 100), ES_UNREADABLE),
        checkbox("~Administrator (may use everything that is shared)", ID_ADMIN, (8, 46, 220)),
        checkbox("~Logon allowed", ID_LOGONOK, (8, 33, 200)),
    ];
    if old.is_some() {
        items.push(label("Without a new password the account keeps its own.", (8, 22, 220)));
    }
    items.extend(ok_cancel("~OK"));
    form::run(h, title, (236, 120), items, &mut |h, ev| {
        match ev {
            Ev::Init => {
                limit(h, ID_NAME, 20);
                limit(h, ID_COMMENT, 48);
                limit(h, ID_PASSWORD, 127);
                limit(h, ID_AGAIN, 127);
                check(h, ID_LOGONOK, old.as_ref().is_none_or(|o| o.logon));
                if let Some(o) = &old {
                    set(h, ID_NAME, &o.name);
                    set(h, ID_COMMENT, &o.comment);
                    check(h, ID_ADMIN, o.admin);
                }
            }
            Ev::Command(1) => {
                let mut f = server::accounts();
                let name = get(h, ID_NAME).to_ascii_uppercase();
                if old.is_none() {
                    if !config::account_name_ok(&name) {
                        say(h, title, "Type a user ID of 1 to 20 letters, digits and signs.");
                        return false;
                    }
                    if f.user(&name).is_some() || f.group(&name).is_some() || config::BUILT_IN.contains(&name.as_str()) {
                        say(h, title, &alloc::format!("There is a user or group {name} already."));
                        return false;
                    }
                }
                let empty = item_text(h, ID_PASSWORD as u32).is_empty() && item_text(h, ID_AGAIN as u32).is_empty();
                let hash = match (&old, new_password(h)) {
                    (Some(o), _) if empty => o.hash,
                    (_, Ok(p)) => Some(smbsrv::password_hash(&p)),
                    (_, Err(t)) => {
                        say(h, title, t);
                        return false;
                    }
                };
                f.set_user(&UserDef { name, comment: get(h, ID_COMMENT), hash, admin: checked(h, ID_ADMIN), logon: checked(h, ID_LOGONOK) });
                return save_accounts(h, &f);
            }
            _ => {}
        }
        false
    })
}

/// Create and Update a Group: a description and the members (a list to
/// click users on and off in: LS_MULTIPLESEL).
fn group_dialog(h: u32, old: Option<GroupDef>) -> bool {
    let title = if old.is_some() { "Update a Group" } else { "Create a Group" };
    let users: Vec<String> = server::accounts().users().into_iter().map(|u| u.name).collect();
    let mut items = alloc::vec![
        label("Group", (8, 128, 60)),
        entry(ID_NAME, (72, 128, 100), if old.is_some() { ES_READONLY } else { 0 }),
        label("Description", (8, 114, 60)),
        entry(ID_COMMENT, (72, 114, 140), 0),
        label("Members (click users to choose them):", (8, 98, 200)),
        item(WC_LISTBOX, b"", WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0001 | 0x0008, (8, 24, 204, 72), ID_LIST),
    ];
    items.extend(ok_cancel("~OK"));
    form::run(h, title, (222, 144), items, &mut |h, ev| {
        let list = |m, a, b| unsafe { WinSendDlgItemMsg(h, ID_LIST as u32, m, a, b) };
        match ev {
            Ev::Init => {
                limit(h, ID_NAME, 20);
                limit(h, ID_COMMENT, 48);
                for (i, u) in users.iter().enumerate() {
                    let t = crate::util::z(&bytes(u));
                    list(LM_INSERTITEM, 0xffff, t.as_ptr() as u32);
                    if old.as_ref().is_some_and(|o| o.members.iter().any(|m| m.eq_ignore_ascii_case(u))) {
                        list(LM_SELECTITEM, i as u32, 1);
                    }
                }
                if let Some(o) = &old {
                    set(h, ID_NAME, &o.name);
                    set(h, ID_COMMENT, &o.comment);
                }
            }
            Ev::Command(1) => {
                let mut f = server::accounts();
                let name = get(h, ID_NAME).to_ascii_uppercase();
                if old.is_none() {
                    if !config::account_name_ok(&name) {
                        say(h, title, "Type a name of 1 to 20 letters, digits and signs.");
                        return false;
                    }
                    if f.user(&name).is_some() || f.group(&name).is_some() || config::BUILT_IN.contains(&name.as_str()) {
                        say(h, title, &alloc::format!("There is a user or group {name} already."));
                        return false;
                    }
                }
                // LM_QUERYSELECTION from LIT_FIRST on.
                let mut members = Vec::new();
                let mut i = list(LM_QUERYSELECTION, 0xffff, 0) as u16 as i16;
                while i >= 0 && members.len() < users.len() {
                    members.push(users[i as usize].clone());
                    i = list(LM_QUERYSELECTION, i as u32, 0) as u16 as i16;
                }
                f.set_group(&GroupDef { name, comment: get(h, ID_COMMENT), members });
                return save_accounts(h, &f);
            }
            _ => {}
        }
        false
    })
}

// ---- Identity and Configuration ----

const ID_UNDO: u16 = 1400;
const ID_SERVER: u16 = 1401;
const ID_LOGON: u16 = 1402;
const ID_DEFAULT: u16 = 1403;
const ID_STATE: u16 = 1404;
const ID_WHO: u16 = 1405;
const ID_DOMAIN: u16 = 1406;
/// The Configuration page's check boxes.
const ID_OPTION: u16 = 1410;
const ID_PORT: u16 = 1420;

fn settings() -> lanreq::ini::Ini {
    lanreq::ini::Ini::load(&lanreq::ini::path())
}

/// Put changed values in IBMLAN.INI; true when there were any.
fn keep_settings(v: &[(&str, &str, String)]) -> bool {
    let mut ini = settings();
    let mut changed = false;
    for (s, k, new) in v {
        if ini.get(s, k).unwrap_or("") != new {
            ini.set(s, k, new);
            changed = true;
        }
    }
    if changed {
        tried(0, "IBMLAN.INI could not be written.", ini.save());
    }
    changed
}

fn identity_show(h: u32) {
    let st = lanreq::status();
    let up = server::running();
    let t = |s: &str| set(h, ID_STATE, s);
    match (st.started, up) {
        (_, true) => t("The server is running: others can use what is shared."),
        (true, false) => t("The requester is running, the server is not."),
        _ => t("Neither the requester nor the server is running."),
    }
    set(h, ID_SERVER, if up { "S~top server" } else { "~Start server" });
    set(h, ID_WHO, &if st.user.is_empty() { "Nobody is logged on.".to_string() } else { alloc::format!("{} is logged on.", st.user) });
    set(h, ID_LOGON, if st.user.is_empty() { "~Log on..." } else { "~Log off" });
}

fn identity_fill(h: u32) {
    let i = settings();
    set(h, ID_NAME, i.get("requester", "computername").unwrap_or("RS2"));
    set(h, ID_COMMENT, i.get("server", "srvcomment").unwrap_or(""));
    set(h, ID_DOMAIN, i.get("requester", "domain").unwrap_or("WORKGROUP"));
    check(h, ID_AUTO, i.yes("server", "autostart", false));
}

fn identity_items() -> Vec<Item> {
    alloc::vec![
        label("Computer name", (6, 108, 70)),
        entry(ID_NAME, (80, 108, 90), 0),
        label("Description", (6, 94, 70)),
        entry(ID_COMMENT, (80, 94, 146), 0),
        label("Workgroup or domain", (6, 80, 74)),
        entry(ID_DOMAIN, (80, 80, 90), 0),
        checkbox("Start the ser~ver when the desktop starts", ID_AUTO, (6, 64, 220)),
        item(WC_STATIC, b"", WS_VISIBLE | 0x0001, (6, 48, 224, 8), ID_STATE),
        item(WC_STATIC, b"", WS_VISIBLE | 0x0001, (6, 37, 224, 8), ID_WHO),
        label("A new name takes effect when the requester starts again.", (6, 23, 224)),
        button("~Start server", ID_SERVER, (6, 4, 60)),
        button("~Log on...", ID_LOGON, (70, 4, 50)),
        button("~Undo", ID_UNDO, (124, 4, 50)),
    ]
}

extern "C" fn identity_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            limit(h, ID_NAME, 15);
            limit(h, ID_DOMAIN, 15);
            limit(h, ID_COMMENT, 48);
            identity_fill(h);
            identity_show(h);
        }
        WM_COMMAND => match (a & 0xffff) as u16 {
            ID_UNDO => identity_fill(h),
            ID_SERVER => {
                identity_keep(h);
                let c = unsafe { CONFIG_PAGE };
                if c != 0 {
                    config_keep(c);
                }
                toggle_server(h);
                identity_show(h);
            }
            ID_LOGON => {
                if lanreq::status().user.is_empty() {
                    identity_keep(h);
                    netpages::logon(&Where { network: lanreq::status().workgroup, ..Where::default() });
                } else {
                    netpages::logoff(&Where { network: lanreq::status().workgroup, ..Where::default() });
                }
                identity_show(h);
            }
            _ => {}
        },
        WM_DESTROY => identity_keep(h),
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    }
    0
}

fn identity_keep(h: u32) {
    let name = get(h, ID_NAME).to_ascii_uppercase();
    let domain = get(h, ID_DOMAIN).to_ascii_uppercase();
    let auto = if checked(h, ID_AUTO) { "yes" } else { "no" };
    let mut v = alloc::vec![("server", "srvcomment", get(h, ID_COMMENT)), ("server", "autostart", auto.to_string())];
    let ok = |s: &str| !s.is_empty() && !s.contains(|c: char| " \\/:*?\"<>|,;=[]+".contains(c));
    if ok(&name) {
        v.push(("requester", "computername", name));
    }
    if ok(&domain) {
        v.push(("requester", "domain", domain));
    }
    keep_settings(&v);
}

fn toggle_server(h: u32) {
    if !server::running() {
        start_server(h);
        return;
    }
    let n = server::sessions().map_or(0, |s| s.len());
    if n > 0 && !form::ask(h, TITLE, &alloc::format!("{n} other {} this computer now. Stop the server all the same?", if n == 1 { "computer uses" } else { "computers use" })) {
        return;
    }
    tried(h, "The server was not stopped.", server::stop());
}

/// The Configuration page: text, section, key, whether it is set unless
/// the file says so.
const OPTIONS: [(&str, &str, &str, bool); 6] = [
    ("Let in ~guests (users without an account)", "server", "guest", false),
    ("Accept only si~gned messages", "server", "signing", false),
    ("Accept only ~encrypted connections (SMB 3)", "server", "encrypt", false),
    ("Let ~Windows, macOS and others find this computer", "server", "announce", true),
    ("Use only encrypted connections to ~other servers", "requester", "encrypt", false),
    ("~Find servers with mDNS and WS-Discovery", "requester", "discovery", true),
];

fn config_fill(h: u32, defaults: bool) {
    let i = if defaults { lanreq::ini::Ini::default() } else { settings() };
    for (n, (_, s, k, d)) in OPTIONS.iter().enumerate() {
        check(h, ID_OPTION + n as u16, i.yes(s, k, *d));
    }
    spin_init(h, ID_PORT, 1, 65535, i.get("server", "port").and_then(|p| p.parse().ok()).unwrap_or(445));
}

fn config_items() -> Vec<Item> {
    let mut v = alloc::vec![];
    for (n, o) in OPTIONS.iter().enumerate() {
        v.push(checkbox(o.0, ID_OPTION + n as u16, (6, 106 - 12 * n as i16, 224)));
    }
    v.extend([
        label("TCP port of the server", (6, 32, 90)),
        spin((100, 30, 44), ID_PORT),
        label("Changes take effect when the server or requester starts again.", (6, 20, 226)),
        button("~Undo", ID_UNDO, (6, 4, 50)),
        button("~Default", ID_DEFAULT, (60, 4, 50)),
    ]);
    v
}

extern "C" fn config_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => {
            unsafe { CONFIG_PAGE = h };
            config_fill(h, false);
        }
        WM_COMMAND => match (a & 0xffff) as u16 {
            ID_UNDO => config_fill(h, false),
            ID_DEFAULT => config_fill(h, true),
            _ => {}
        },
        WM_DESTROY => {
            config_keep(h);
            unsafe { CONFIG_PAGE = 0 };
        }
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    }
    0
}

/// The Configuration page that is open: what it says counts for a server
/// started from the Identity page too.
static mut CONFIG_PAGE: u32 = 0;

fn config_keep(h: u32) {
    let now = settings();
    let mut v: Vec<(&str, &str, String)> = Vec::new();
    for (n, (_, s, k, d)) in OPTIONS.iter().enumerate() {
        let on = checked(h, ID_OPTION + n as u16);
        if on != now.yes(s, k, *d) {
            let word = match (*k, on) {
                ("signing", true) => "required",
                (_, true) => "yes",
                _ => "no",
            };
            v.push((s, k, word.to_string()));
        }
    }
    if let Some(p) = spin_value(h, ID_PORT) {
        if p.to_string() != now.get("server", "port").unwrap_or("445") {
            v.push(("server", "port", p.to_string()));
        }
    }
    keep_settings(&v);
}

extern "C" fn wkst_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("RS2PeerWorkstation"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    // Each goes before those there.
    page(o, nb, config_proc, 0, config_items(), b"Confi~guration\0");
    list_page(o, nb, List::Groups, b"~Groups\0");
    list_page(o, nb, List::Users, b"~Users\0");
    list_page(o, nb, List::Permissions, b"~Permissions\0");
    list_page(o, nb, List::Shares, b"~Shares\0");
    list_page(o, nb, List::Connections, b"~Connections\0");
    page(o, nb, identity_proc, 0, identity_items(), b"~Identity\0");
    1
}

const ID_MSTATISTICS: u32 = 0x7a30;
const ID_MFILES: u32 = 0x7a31;
const ID_MSESSIONS: u32 = 0x7a32;
const ID_MSERVER: u32 = 0x7a33;
const ID_MSTARTSHARE: u32 = 0x7a34;
const ID_MSTOPSHARE: u32 = 0x7a35;
const ID_MUPDATESHARE: u32 = 0x7a36;
const ID_MACCESS: u32 = 0x7a37;

extern "C" fn wkst_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    use crate::connections::add_menu_item as add;
    som::call_parent(wps::ccd("RS2PeerWorkstation"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    if server::running() {
        add(menu, ID_MSTATISTICS, "Statistics...");
        add(menu, ID_MFILES, "Open ~files...");
        add(menu, ID_MSESSIONS, "~Active sessions...");
        add(menu, ID_MSERVER, "Stop ser~ver");
    } else {
        add(menu, ID_MSERVER, "Start ser~ver");
    }
    1
}

extern "C" fn wkst_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    match id {
        ID_MSTATISTICS => statistics(),
        ID_MFILES => list_dialog(0, List::Files, "Open Files"),
        ID_MSESSIONS => list_dialog(0, List::Sessions, "Active Sessions"),
        ID_MSERVER => toggle_server(0),
        _ => return som::call_parent(wps::ccd("RS2PeerWorkstation"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32,
    }
    1
}

fn statistics() {
    const ROWS: [(&str, &str); 11] = [
        ("Computer name", "name"),
        ("Workgroup or domain", "domain"),
        ("TCP port", "port"),
        ("Sessions now", "sessions"),
        ("Sessions since the start", "started"),
        ("Logons refused", "refused"),
        ("Access refused", "denied"),
        ("Files opened", "files"),
        ("Print jobs", "jobs"),
        ("Bytes sent", "read"),
        ("Bytes received", "written"),
    ];
    let mut items = Vec::new();
    for (i, r) in ROWS.iter().enumerate() {
        let y = 128 - 10 * i as i16;
        items.push(label(r.0, (8, y, 100)));
        items.push(item(WC_STATIC, b"", WS_VISIBLE | 0x0001, (112, y, 80, 8), ID_STATE + i as u16));
    }
    items.push(item(WC_BUTTON, b"Close", WS_VISIBLE | WS_TABSTOP | WS_GROUP | 0x0400, (8, 4, 50, 14), DID_CANCEL as u16));
    items.push(button("Re~fresh", ID_DEFAULT - 1, (64, 4, 50)));
    form::run(0, "Server Statistics", (200, 144), items, &mut |h, _| {
        let v = server::status();
        for (i, r) in ROWS.iter().enumerate() {
            set(h, ID_STATE + i as u16, v.iter().find(|x| x.0 == r.1).map_or("", |x| &x.1));
        }
        false
    });
}

// ---- The user's account ----

fn account_items() -> Vec<Item> {
    let mut v = alloc::vec![];
    for (i, t) in ["User ID", "Logged on to", "Account on this computer", "Description", "Type", "Groups"].iter().enumerate() {
        let y = 106 - 13 * i as i16;
        v.push(label(t, (6, y, 90)));
        v.push(item(WC_STATIC, b"", WS_VISIBLE | 0x0001, (100, y, 130, 8), ID_STATE + i as u16));
    }
    v.push(button("~Log on...", ID_LOGON, (6, 4, 50)));
    v
}

fn account_fill(h: u32) {
    let st = lanreq::status();
    let f = server::accounts();
    let u = f.user(&st.user);
    let groups: Vec<String> = f.groups().into_iter().filter(|g| g.members.iter().any(|m| m.eq_ignore_ascii_case(&st.user))).map(|g| g.name).collect();
    let (there, comment, kind) = match &u {
        Some(u) => ("Yes", u.comment.as_str(), if u.admin { "Administrator" } else { "User" }),
        None => (if st.user.is_empty() { "" } else { "No" }, "", ""),
    };
    let v: [&str; 6] = [if st.user.is_empty() { "Nobody is logged on." } else { &st.user }, if st.user.is_empty() { "" } else { &st.domain }, there, comment, kind, &groups.join(", ")];
    for (i, t) in v.iter().enumerate() {
        set(h, ID_STATE + i as u16, t);
    }
    set(h, ID_LOGON, if st.user.is_empty() { "~Log on..." } else { "~Log off" });
}

extern "C" fn account_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_INITDLG => account_fill(h),
        WM_COMMAND => {
            if (a & 0xffff) as u16 == ID_LOGON {
                let st = lanreq::status();
                let w = Where { network: st.workgroup, ..Where::default() };
                if st.user.is_empty() {
                    netpages::logon(&w);
                } else {
                    netpages::logoff(&w);
                }
                account_fill(h);
            }
        }
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    }
    0
}

fn password_items() -> Vec<Item> {
    alloc::vec![
        label("The password of your account on this computer:", (6, 106, 224)),
        label("Old password", (6, 88, 74)),
        entry(ID_OLD, (84, 88, 100), ES_UNREADABLE),
        label("New password", (6, 74, 74)),
        entry(ID_PASSWORD, (84, 74, 100), ES_UNREADABLE),
        label("New password again", (6, 60, 74)),
        entry(ID_AGAIN, (84, 60, 100), ES_UNREADABLE),
        label("Another server's account is changed on that server.", (6, 40, 224)),
        button("~Change", ID_CHANGE, (6, 4, 50)),
    ]
}

extern "C" fn password_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    const T: &str = "Network User Account";
    match msg {
        WM_INITDLG => {
            for id in [ID_OLD, ID_PASSWORD, ID_AGAIN] {
                limit(h, id, 127);
            }
        }
        WM_COMMAND => {
            if (a & 0xffff) as u16 != ID_CHANGE {
                return 0;
            }
            let st = lanreq::status();
            let mut f = server::accounts();
            let Some(mut u) = f.user(&st.user) else {
                say(h, T, if st.user.is_empty() { "Log on first." } else { "You have no account on this computer." });
                return 0;
            };
            if u.hash.is_some_and(|x| x != smbsrv::password_hash(&text(&item_text(h, ID_OLD as u32)))) {
                say(h, T, "The old password is wrong.");
                return 0;
            }
            match new_password(h) {
                Ok(p) => u.hash = Some(smbsrv::password_hash(&p)),
                Err(t) => {
                    say(h, T, t);
                    return 0;
                }
            }
            f.set_user(&u);
            if save_accounts(h, &f) {
                for id in [ID_OLD, ID_PASSWORD, ID_AGAIN] {
                    set(h, id, "");
                }
                say(h, T, "The password is changed. It counts from the next logon.");
            }
        }
        _ => return unsafe { WinDefDlgProc(h, msg, a, b) },
    }
    0
}

extern "C" fn user_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("RS2PeerUser"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    page(o, nb, password_proc, 0, password_items(), b"~Password\0");
    page(o, nb, account_proc, 0, account_items(), b"~Identity\0");
    1
}

// ---- The menus of directories, drives and printers ----

/// A local directory or drive that can be shared (as its path).
pub fn local_resource(path: &[u8]) -> Option<String> {
    let p = path.to_ascii_uppercase();
    if p.len() < 2 || p[1] != b':' {
        return None;
    }
    let d = text(&p[..2]);
    // Another computer's is shared there.
    if lanreq::uses().unwrap_or_default().iter().any(|u| same_device(&u.local, &d)) {
        return None;
    }
    Some(server::resource(&text(&p)).0)
}

fn shares_of(res: &str, printer: bool) -> Vec<(ShareDef, Option<u32>)> {
    server::all().into_iter().filter(|s| s.0.printer == printer && s.0.resource.eq_ignore_ascii_case(res)).collect()
}

/// Add IBM's sharing items to the menu of a resource.
pub fn share_items(menu: u32, res: &str, printer: bool) {
    use crate::connections::add_menu_item as add;
    let s = shares_of(res, printer);
    // It can be shared again under another name.
    if s.is_empty() {
        add(menu, ID_MSTARTSHARE, "Start sharin~g...");
    } else {
        add(menu, ID_MSTOPSHARE, "Stop sharin~g");
        add(menu, ID_MUPDATESHARE, "Update share...");
        add(menu, ID_MACCESS, "Manage access...");
    }
}

/// One of those was chosen; false when `id` is another.
pub fn share_item_selected(res: &str, printer: bool, id: u32) -> bool {
    if !(ID_MSTARTSHARE..=ID_MACCESS).contains(&id) {
        return false;
    }
    let s = shares_of(res, printer);
    match id {
        ID_MSTARTSHARE => {
            share_dialog(0, None, Some((res.to_string(), printer)));
        }
        ID_MUPDATESHARE => {
            if let Some(x) = s.into_iter().next() {
                share_dialog(0, Some(x.0), None);
            }
        }
        ID_MACCESS => {
            manage_access(0, &if printer { alloc::format!("\\PRINT\\{res}") } else { res.to_string() });
        }
        _ => {
            for (d, uses) in s {
                if may_stop(0, &d, uses) && form::ask(0, TITLE, &alloc::format!("Stop sharing {} as {}?", d.resource, d.name)) {
                    tried(0, "It is still shared.", server::remove(&d.name));
                }
            }
        }
    }
    true
}

// ---- At the desktop's start ----

pub const TID_LOGON: u32 = 0x5733;

extern "C" fn start_thread(_: u32) {
    unsafe { os2::DosError(0) };
    let _ = lanreq::ensure_started(&[]);
    let _ = server::start();
}

/// Start the server if that was chosen; `logon_due` comes when there are
/// connections to make again.
pub fn at_startup() {
    if settings().yes("server", "autostart", false) {
        let mut tid = 0;
        unsafe { os2::DosCreateThread(&mut tid, start_thread, 0, 0, 64 * 1024) };
    }
    let client = crate::view::desktop_client();
    if client != 0 && server::uses_file().all().iter().any(|s| s.auto) {
        unsafe { WinStartTimer(0, client, TID_LOGON, 1500) };
    }
}

/// The desktop is there: log on, and the connections come back.
pub fn logon_due() {
    unsafe { WinStopTimer(0, crate::view::desktop_client(), TID_LOGON) };
    let st = lanreq::status();
    if st.user.is_empty() {
        let domain = settings().get("requester", "domain").unwrap_or("WORKGROUP").to_string();
        netpages::logon(&Where { network: domain, ..Where::default() });
    } else {
        reconnect(0);
    }
}

// ---- The classes ----

methods! {
    __m_wkst_add_pages => wkst_add_pages, 2;
    __m_wkst_modify_menu => wkst_modify_menu, 4;
    __m_wkst_menu_selected => wkst_menu_selected, 3;
    __m_user_add_pages => user_add_pages, 2;
}

pub fn impl_workstation() -> Impl {
    Impl {
        data: 0,
        methods: Vec::new(),
        overrides: alloc::vec![
            ("wpAddSettingsPages", __m_wkst_add_pages as usize),
            ("wpModifyPopupMenu", __m_wkst_modify_menu as usize),
            ("wpMenuItemSelected", __m_wkst_menu_selected as usize),
            crate::pages::no_window_page_override(),
        ],
    }
}

pub fn impl_user() -> Impl {
    Impl { data: 0, methods: Vec::new(), overrides: alloc::vec![("wpAddSettingsPages", __m_user_add_pages as usize), crate::pages::no_window_page_override()] }
}
