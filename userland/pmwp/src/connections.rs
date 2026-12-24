//! The Connections folder's objects:
//!
//! - **Network** (WPNetwork, `<WP_NETWORK>`): the network groups
//!   (workgroups and domains) the LAN requester sees, as IBM's File and
//!   Print Client fills it. Opening the folder starts the requester (from
//!   IBMLAN.INI) when it is not running.
//! - **Network groups** (WPNetgrp, real name `\\GROUP`): the servers of a
//!   workgroup.
//! - **Servers** (WPServer, `\\SERVER`): the shares of a server (its
//!   IPC$ and administrative `$` shares are not shown): disk shares as
//!   shared directories, print queues as network printers (WPRPrinter,
//!   rprinter.rs).
//! - **Shared directories** (WPSharedDir, `\\SERVER\SHARE`): a share is
//!   a folder on its UNC name, so opening it shows the files (the kernel's
//!   redirector resolves UNC paths). Its menu assigns a drive letter (NET
//!   USE: the drive appears in the Drives folder) or, for a print queue, a
//!   printer port (LPT1-LPT3; a printer object on that port then prints to
//!   the server's queue through rs2's spooler), and removes it again.
//!
//!   Their own pages (Network, Server, Resource), the Logon and Logoff
//!   dialogs, Access another server / network directory and Access
//!   control are in netpages.rs; their icons are rs2's (pmwin::neticons).
//! - **Printers** (WPPrinter, IBM's WPPRINT.DLL class): print
//!   destinations on rs2's spooler, in printer.rs. The Printers folder
//!   holds a template, as IBM's INI.RC puts one there
//!   (`<WP_NEWPRINTER>`).

#![allow(static_mut_refs)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::book;
use crate::classes_gen::m;
use crate::methods;
use crate::netpages::{self, Where};
use crate::obj;
use crate::pm::*;
use crate::setup::add_page;
use crate::som;
use crate::util::{str_new, z};
use crate::wps::{self, Impl};

const QC_FIRST: u32 = 0;
const QC_NEXT: u32 = 1;

unsafe extern "C" {
    #[link_name = "PMWIN.789"]
    fn WinMessageBox(parent: u32, owner: u32, text: *const u8, title: *const u8, id: u32, style: u32) -> u32;
}

fn message(text: &str) {
    let t = z(text.as_bytes());
    // MB_OK | MB_INFORMATION | MB_MOVEABLE
    unsafe { WinMessageBox(1, 1, t.as_ptr(), b"Network\0".as_ptr(), 0, 0x0000 | 0x0030 | 0x4000) };
}

fn bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

fn text(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// An object for a network path (`\\GROUP`, `\\SERVER`, `\\SERVER\SHARE`)
/// in `folder`: the awake one, or a new one of `class`.
fn net_object(class: &str, path: &str, title: &str, folder: usize) -> usize {
    let p = bytes(path);
    if let Some(o) = wps::by_path(&p) {
        return o;
    }
    let c = wps::class(class);
    if c == 0 {
        return 0;
    }
    let o = som::sc_call(som::sc::SOM_NEW, &[c]);
    if o == 0 {
        return 0;
    }
    wps::register(o, 0, &p);
    crate::fs::set_network_name(o, &p);
    obj::wake(o, folder, Vec::new());
    obj::d(o).title = str_new(&bytes(title));
    o
}

/// Replace the network objects of `folder`'s content with `want` (other
/// content, abstract objects put there, stays).
fn set_net_content(folder: usize, class: &str, want: Vec<usize>) {
    let mut cur = Vec::new();
    let mut o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[folder, 0, QC_FIRST as usize]);
    while o != 0 {
        cur.push(o);
        o = wps::call("WPFolder", m::WPFolder::wpQueryContent, &[folder, o, QC_NEXT as usize]);
    }
    for &c in &cur {
        if wps::is(c, class) && !want.contains(&c) {
            wps::call("WPFolder", m::WPFolder::wpDeleteFromContent, &[folder, c]);
        }
    }
    for w in want {
        if !cur.contains(&w) {
            obj::d(w).folder = folder;
            wps::call("WPFolder", m::WPFolder::wpAddToContent, &[folder, w]);
        }
    }
}

fn path_text(o: usize) -> String {
    text(&crate::fs::path(o))
}

/// Share types (STYPE_*) of the shares seen, by UNC name.
static mut SHARE_TYPES: Vec<(String, u32)> = Vec::new();

fn share_type(unc: &str) -> u32 {
    unsafe { SHARE_TYPES.iter().find(|(u, _)| u.eq_ignore_ascii_case(unc)).map_or(0, |x| x.1) }
}

/// Whether a share's folder is a print queue: it has no files to show.
pub fn is_queue(o: usize) -> bool {
    share_type(&path_text(o)) == 1
}

// ---- Network ----

extern "C" fn network_page_proc(h: u32, msg: u32, a: u32, b: u32) -> u32 {
    match msg {
        WM_COMMAND => 0,
        _ => unsafe { WinDefDlgProc(h, msg, a, b) },
    }
}

extern "C" fn network_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("WPNetwork"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    let st = lanreq::status();
    let state = if st.started {
        let user = if st.user.is_empty() { String::from("nobody is logged on") } else { alloc::format!("{} is logged on to {}", st.user, st.domain) };
        alloc::format!("The LAN requester is running on this computer, \\\\{}, in workgroup {}; {}.", st.computer, st.workgroup, user)
    } else {
        String::from("The LAN requester is not running. Opening this folder starts it with the settings in IBMLAN.INI (or NET START REQUESTER).")
    };
    // SS_TEXT | DT_WORDBREAK
    add_page(o, nb, network_page_proc, alloc::vec![
        book::label(b"Network status", (6, 106, 220)),
        item(WC_STATIC, &bytes(&state), WS_VISIBLE | 0x0001 | 0x4000, (12, 40, 214, 62), 0xffff),
    ], b"~Network\0");
    1
}

// ---- What the network folders show ----
//
// Asking the network takes seconds (servers have time to answer), so a
// folder that is opened asks on a worker thread (reader.rs): `fetch`
// touches neither objects nor windows, `apply` makes the objects on the
// shell's thread. wpPopulate does both at once.

/// What a network folder's objects come from.
#[derive(Clone)]
pub enum What {
    Groups,
    /// The servers of a group.
    Servers(String),
    /// The shares of a server.
    Shares(String),
}

pub enum Found {
    /// None: the requester cannot be started.
    Groups(Option<Vec<String>>),
    Servers(Vec<lanreq::Server>),
    Shares(Result<Vec<lanreq::Share>, u32>),
}

impl Found {
    /// Whether `apply` will have a question or a message.
    pub fn asks(&self) -> bool {
        matches!(self, Found::Shares(Err(_)))
    }
}

/// What a folder asks the network for; None: it is no network folder, or
/// of a class that fills it itself (`populate`: its wpPopulate).
pub fn what(obj: usize, populate: usize) -> Option<What> {
    let name = || path_text(obj).trim_start_matches('\\').to_ascii_uppercase();
    if populate == __m_network_populate as usize {
        Some(What::Groups)
    } else if populate == __m_netgrp_populate as usize {
        Some(What::Servers(name()))
    } else if populate == __m_server_populate as usize {
        Some(What::Shares(name()))
    } else {
        None
    }
}

pub fn fetch(what: &What) -> Found {
    match what {
        // The workgroups of the servers seen, the requester's own and its
        // other domains.
        What::Groups => {
            if lanreq::ensure_started(&[]).is_err() {
                return Found::Groups(None);
            }
            let st = lanreq::status();
            let mut groups: Vec<String> = lanreq::servers(None).unwrap_or_default().into_iter().map(|s| s.workgroup).collect();
            groups.push(st.workgroup.clone());
            groups.extend(st.other_domains.split(',').map(String::from).filter(|s| !s.is_empty()));
            groups.sort();
            groups.dedup();
            Found::Groups(Some(groups))
        }
        What::Servers(group) => Found::Servers(lanreq::servers(Some(group)).unwrap_or_default()),
        What::Shares(server) => Found::Shares(lanreq::shares(server)),
    }
}

/// The folder's objects, from what was found. False: the user has logged
/// on to the server, and it is to be asked again (not if `asked`).
pub fn apply(obj: usize, found: Found, asked: bool) -> bool {
    match found {
        Found::Groups(None) => {}
        Found::Groups(Some(groups)) => {
            let want = groups.iter().map(|g| net_object("WPNetgrp", &alloc::format!("\\\\{g}"), g, obj)).filter(|&o| o != 0).collect();
            set_net_content(obj, "WPNetgrp", want);
        }
        Found::Servers(v) => {
            let want = v.into_iter().map(|s| net_object("WPServer", &alloc::format!("\\\\{}", s.name), &s.name, obj)).filter(|&o| o != 0).collect();
            set_net_content(obj, "WPServer", want);
        }
        // The server does not know the user: ask who it does know.
        Found::Shares(Err(5 | 86)) if !asked => {
            let server = path_text(obj).trim_start_matches('\\').to_ascii_uppercase();
            return !netpages::logon(&Where { network: netpages::network_of(obj), server, resource: String::new() });
        }
        Found::Shares(found) => show_shares(obj, found),
    }
    true
}

/// A network folder's wpPopulate: all of it, now.
fn populate_now(obj: usize, r: u32, p: *const u8, folders_only: u32, class: &str, what: What) -> u32 {
    som::call_parent(wps::ccd(class), wps::cd("WPFolder"), m::WPFolder::wpPopulate, &[obj, r as usize, p as usize, folders_only as usize]);
    if !apply(obj, fetch(&what), false) {
        apply(obj, fetch(&what), true);
    }
    1
}

/// The Network folder's own directory, before it asks the network.
pub fn own_content(obj: usize) {
    som::call_parent(wps::ccd("WPNetwork"), wps::cd("WPFolder"), m::WPFolder::wpPopulate, &[obj, 0, 0, 0]);
}

extern "C" fn network_populate(obj: usize, r: u32, p: *const u8, folders_only: u32) -> u32 {
    populate_now(obj, r, p, folders_only, "WPNetwork", What::Groups)
}

// ---- Network groups ----

extern "C" fn netgrp_populate(obj: usize, r: u32, p: *const u8, folders_only: u32) -> u32 {
    let group = path_text(obj).trim_start_matches('\\').to_ascii_uppercase();
    populate_now(obj, r, p, folders_only, "WPNetgrp", What::Servers(group))
}

/// The strings wpQueryNetIdentity and wpQuerySrvrIdentity hand out (PSZ
/// results, as the IDL has them; kept while the object is).
static mut IDENTITIES: Vec<(usize, Vec<u8>)> = Vec::new();

fn identity_ptr(obj: usize, s: &[u8]) -> usize {
    let ids = unsafe { &mut IDENTITIES };
    let v = z(s);
    match ids.iter_mut().find(|e| e.0 == obj) {
        Some(e) => {
            if e.1 != v {
                e.1 = v;
            }
            e.1.as_ptr() as usize
        }
        None => {
            ids.push((obj, v));
            ids.last().map_or(0, |e| e.1.as_ptr() as usize)
        }
    }
}

/// wpQueryNetIdentity: the group's name.
extern "C" fn netgrp_query_identity(obj: usize) -> usize {
    identity_ptr(obj, &bytes(path_text(obj).trim_start_matches('\\')))
}

/// wpSetNetIdentity: the group the folder stands for.
extern "C" fn netgrp_set_identity(obj: usize, id: *const u8) -> u32 {
    let g = crate::util::cstr(id).to_vec();
    if g.is_empty() {
        return 0;
    }
    let p = [&b"\\\\"[..], g.strip_prefix(b"\\\\").unwrap_or(&g)].concat();
    wps::register(obj, 0, &p);
    crate::fs::set_real_name_raw(obj, &p);
    1
}

extern "C" fn netgrp_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("WPNetgrp"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    wps::call("WPNetgrp", m::WPNetgrp::wpAddNetworkPage, &[o, nb as usize]);
    1
}

extern "C" fn netgrp_network_page(o: usize, nb: u32) -> u32 {
    netpages::group_page(o, nb, path_text(o).trim_start_matches('\\'))
}

/// A network folder has no directory: no File pages (as IBM's
/// wpAddFile1Page-3 overrides).
extern "C" fn no_page(_o: usize, _nb: u32) -> u32 {
    crate::pages::SETTINGS_PAGE_REMOVED
}

/// Where a server or shared directory is.
fn where_of(o: usize) -> Where {
    Where::of(&path_text(o), &netpages::network_of(o))
}

extern "C" fn netgrp_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPNetgrp"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    add_menu_item(menu, netpages::ID_LOGON, "Log~on...");
    add_menu_item(menu, netpages::ID_LOGOFF, "Log~off");
    1
}

extern "C" fn netgrp_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    let w = Where { network: String::from(path_text(o).trim_start_matches('\\')), ..Where::default() };
    match id {
        netpages::ID_LOGON => {
            netpages::logon(&w);
            1
        }
        netpages::ID_LOGOFF => {
            netpages::logoff(&w);
            1
        }
        _ => som::call_parent(wps::ccd("WPNetgrp"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32,
    }
}

fn icon_or(o: usize, class: &str, id: u32) -> u32 {
    if obj::d(o).icon == 0 {
        return crate::rprinter::net_icon(id);
    }
    som::call_parent(wps::ccd(class), wps::cd("WPObject"), m::WPObject::wpQueryIcon, &[o]) as u32
}

extern "C" fn netgrp_icon(o: usize) -> u32 {
    icon_or(o, "WPNetgrp", pmwin::neticons::GROUP)
}

extern "C" fn server_icon(o: usize) -> u32 {
    icon_or(o, "WPServer", pmwin::neticons::SERVER)
}

extern "C" fn shared_icon(o: usize) -> u32 {
    let id = if share_type(&path_text(o)) == 1 { pmwin::neticons::NET_PRINTER } else { pmwin::neticons::SHARED_DIR };
    icon_or(o, "WPSharedDir", id)
}

extern "C" fn m_netgrp_icon(_c: usize) -> u32 {
    crate::rprinter::net_icon(pmwin::neticons::GROUP)
}

extern "C" fn m_server_icon(_c: usize) -> u32 {
    crate::rprinter::net_icon(pmwin::neticons::SERVER)
}

extern "C" fn m_shared_icon(_c: usize) -> u32 {
    crate::rprinter::net_icon(pmwin::neticons::SHARED_DIR)
}

// ---- Servers ----

extern "C" fn server_populate(obj: usize, r: u32, p: *const u8, folders_only: u32) -> u32 {
    let server = path_text(obj).trim_start_matches('\\').to_ascii_uppercase();
    populate_now(obj, r, p, folders_only, "WPServer", What::Shares(server))
}

fn show_shares(obj: usize, found: Result<Vec<lanreq::Share>, u32>) {
    let server = path_text(obj).trim_start_matches('\\').to_ascii_uppercase();
    let mut want = Vec::new();
    let mut printers = Vec::new();
    let network = netpages::network_of(obj);
    match found {
        Ok(v) => {
            for s in v.into_iter().filter(|s| !s.name.ends_with('$') && (s.typ & 0xFFFF) <= 1) {
                let unc = alloc::format!("\\\\{}\\{}", server, s.name.to_ascii_uppercase());
                unsafe {
                    SHARE_TYPES.retain(|(u, _)| !u.eq_ignore_ascii_case(&unc));
                    SHARE_TYPES.push((unc.clone(), s.typ & 0xFFFF));
                }
                // Print queues are network printers (rprinter.rs).
                if s.typ & 0xFFFF == 1 {
                    let w = Where { network: network.clone(), server: server.clone(), resource: s.name.to_ascii_uppercase() };
                    let o = crate::rprinter::browse_object(obj, &w, &s.name);
                    if o != 0 {
                        printers.push(o);
                    }
                    continue;
                }
                let o = net_object("WPSharedDir", &unc, &s.name, obj);
                if o != 0 {
                    want.push(o);
                }
            }
        }
        Err(e) => message(&alloc::format!("The shares of \\\\{server} cannot be listed: {}", crate::sharing::why(e))),
    }
    set_net_content(obj, "WPSharedDir", want);
    set_net_content(obj, "WPRPrinter", printers);
}

/// wpQuerySrvrIdentity: `\\SERVER`.
extern "C" fn server_query_identity(obj: usize) -> usize {
    identity_ptr(obj, &crate::fs::path(obj))
}

extern "C" fn server_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("WPServer"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    wps::call("WPServer", m::WPServer::wpAddServerPage, &[o, nb as usize]);
    1
}

extern "C" fn server_page(o: usize, nb: u32) -> u32 {
    netpages::server_page(o, nb, &where_of(o))
}

extern "C" fn server_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPServer"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    add_menu_item(menu, netpages::ID_LOGON, "Log~on...");
    add_menu_item(menu, netpages::ID_LOGOFF, "Log~off");
    add_menu_item(menu, netpages::ID_ACCESS_ANOTHER, "Access a~nother server...");
    1
}

/// Open the folder of a network path the user asked for (Access another
/// server or network directory): a server in the folder `near` is in
/// (its group), a directory in `near` (its server).
fn open_net(w: &Where, near: usize) {
    let o = if w.resource.is_empty() {
        let f = obj::d(near).folder;
        net_object("WPServer", &w.unc(), &w.server, if f != 0 { f } else { near })
    } else {
        net_object("WPSharedDir", &w.unc(), &w.resource, near)
    };
    if o != 0 {
        obj::call(m::WPObject::wpViewObject, &[o, 0, obj::OPEN_DEFAULT as usize, 0]);
    }
}

extern "C" fn server_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    let w = where_of(o);
    match id {
        netpages::ID_LOGON => {
            netpages::logon(&w);
            1
        }
        netpages::ID_LOGOFF => {
            netpages::logoff(&w);
            1
        }
        netpages::ID_ACCESS_ANOTHER => {
            if let Some(n) = netpages::access_another(netpages::Kind::Server, &w) {
                open_net(&n, o);
            }
            1
        }
        _ => som::call_parent(wps::ccd("WPServer"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32,
    }
}

// ---- Shared directories ----

const ID_ASSIGN: u32 = 0x7A10;
const ID_UNASSIGN: u32 = 0x7A11;

#[repr(C)]
struct MenuItem {
    pos: i16,
    style: u16,
    attr: u16,
    id: u16,
    sub: u32,
    item: u32,
}

pub fn add_menu_item(menu: u32, id: u32, t: &str) {
    let mi = MenuItem { pos: -1, style: 0x0001, attr: 0, id: id as u16, sub: 0, item: 0 };
    let t = z(t.as_bytes());
    crate::pm::send(menu, 0x0180, &mi as *const MenuItem as u32, t.as_ptr() as u32);
}

/// The local name a share is connected to, if any.
fn assigned(unc: &str) -> Option<String> {
    netpages::assigned(unc)
}

extern "C" fn shared_modify_menu(o: usize, menu: u32, cnr: u32, pos: u32) -> u32 {
    som::call_parent(wps::ccd("WPSharedDir"), wps::cd("WPObject"), m::WPObject::wpModifyPopupMenu, &[o, menu as usize, cnr as usize, pos as usize]);
    let unc = path_text(o);
    let printer = share_type(&unc) == 1;
    match assigned(&unc) {
        Some(l) => add_menu_item(menu, ID_UNASSIGN, &alloc::format!("Unassign {l}")),
        None => add_menu_item(menu, ID_ASSIGN, if printer { "Assign port..." } else { "Assign drive..." }),
    }
    add_menu_item(menu, netpages::ID_LOGON, "Log~on...");
    add_menu_item(menu, netpages::ID_LOGOFF, "Log~off");
    if !printer {
        add_menu_item(menu, netpages::ID_ACCESS_CONTROL, "Access ~control...");
    }
    add_menu_item(menu, netpages::ID_ACCESS_ANOTHER, "Access a~nother network directory...");
    1
}

extern "C" fn shared_menu_selected(o: usize, frame: u32, id: u32) -> u32 {
    let unc = path_text(o);
    match id {
        ID_ASSIGN => {
            let printer = share_type(&unc) == 1;
            if crate::sharing::connection(0, None, Some((&unc, printer))) && printer {
                let local = assigned(&unc).unwrap_or_default();
                message(&alloc::format!("{unc} is now on {local}. A printer whose port is {local} prints to it."));
            }
            1
        }
        ID_UNASSIGN => {
            if let Some(l) = assigned(&unc) {
                match lanreq::use_del(l.trim_end_matches(':'), false) {
                    Ok(()) => {
                        crate::sharing::forget_connection(0, &l);
                        crate::fs::refresh_drives();
                    }
                    Err(e) => message(&alloc::format!("{l} could not be unassigned (error {e}): files may be open on it.")),
                }
            }
            1
        }
        netpages::ID_LOGON => {
            netpages::logon(&where_of(o));
            1
        }
        netpages::ID_LOGOFF => {
            netpages::logoff(&where_of(o));
            1
        }
        netpages::ID_ACCESS_CONTROL => {
            netpages::access_control(&where_of(o));
            1
        }
        netpages::ID_ACCESS_ANOTHER => {
            if let Some(n) = netpages::access_another(netpages::Kind::Directory, &where_of(o)) {
                open_net(&n, obj::d(o).folder);
            }
            1
        }
        _ => som::call_parent(wps::ccd("WPSharedDir"), wps::cd("WPObject"), m::WPObject::wpMenuItemSelected, &[o, frame as usize, id as usize]) as u32,
    }
}

/// A print queue has no files to show: opening it says how to print to it.
extern "C" fn shared_open(o: usize, cnr: u32, view: u32, param: u32) -> u32 {
    let unc = path_text(o);
    if share_type(&unc) == 1 && view != obj::OPEN_SETTINGS {
        match assigned(&unc) {
            Some(l) => message(&alloc::format!("{unc} is a printer on the server, on port {l} here.")),
            None => message(&alloc::format!("{unc} is a printer on the server. Assign it a port (in its menu) to print to it.")),
        }
        return 1;
    }
    som::call_parent(wps::ccd("WPSharedDir"), wps::cd("WPObject"), m::WPObject::wpOpen, &[o, cnr as usize, view as usize, param as usize]) as u32
}

extern "C" fn shared_add_pages(o: usize, nb: u32) -> u32 {
    som::call_parent(wps::ccd("WPSharedDir"), wps::cd("WPObject"), m::WPObject::wpAddSettingsPages, &[o, nb as usize]);
    wps::call("WPSharedDir", m::WPSharedDir::wpAddResourcePage, &[o, nb as usize]);
    1
}

extern "C" fn shared_resource_page(o: usize, nb: u32) -> u32 {
    let w = where_of(o);
    netpages::resource_page(o, nb, &w, share_type(&w.unc()) == 1)
}

methods! {
    __m_network_add_pages => network_add_pages, 2;
    __m_network_populate => network_populate, 4;
    __m_netgrp_populate => netgrp_populate, 4;
    __m_netgrp_query_identity => netgrp_query_identity, 1;
    __m_netgrp_set_identity => netgrp_set_identity, 2;
    __m_netgrp_add_pages => netgrp_add_pages, 2;
    __m_netgrp_network_page => netgrp_network_page, 2;
    __m_netgrp_modify_menu => netgrp_modify_menu, 4;
    __m_netgrp_menu_selected => netgrp_menu_selected, 3;
    __m_netgrp_icon => netgrp_icon, 1;
    __m_no_page => no_page, 2;
    __m_server_populate => server_populate, 4;
    __m_server_query_identity => server_query_identity, 1;
    __m_server_add_pages => server_add_pages, 2;
    __m_server_page => server_page, 2;
    __m_server_modify_menu => server_modify_menu, 4;
    __m_server_menu_selected => server_menu_selected, 3;
    __m_server_icon => server_icon, 1;
    __m_shared_modify_menu => shared_modify_menu, 4;
    __m_shared_menu_selected => shared_menu_selected, 3;
    __m_shared_open => shared_open, 4;
    __m_shared_add_pages => shared_add_pages, 2;
    __m_shared_resource_page => shared_resource_page, 2;
    __m_shared_icon => shared_icon, 1;
    __m_m_netgrp_icon => m_netgrp_icon, 1;
    __m_m_server_icon => m_server_icon, 1;
    __m_m_shared_icon => m_shared_icon, 1;
}

fn no_file_pages() -> [(&'static str, usize); 3] {
    [("wpAddFile1Page", __m_no_page as usize), ("wpAddFile2Page", __m_no_page as usize), ("wpAddFile3Page", __m_no_page as usize)]
}

pub fn impl_network() -> Impl {
    let mut overrides = alloc::vec![("wpAddSettingsPages", __m_network_add_pages as usize), ("wpPopulate", __m_network_populate as usize)];
    overrides.extend(no_file_pages());
    Impl { data: 0, methods: Vec::new(), overrides }
}

pub fn impl_netgrp() -> Impl {
    let mut overrides = alloc::vec![
        ("wpPopulate", __m_netgrp_populate as usize),
        ("wpAddSettingsPages", __m_netgrp_add_pages as usize),
        ("wpModifyPopupMenu", __m_netgrp_modify_menu as usize),
        ("wpMenuItemSelected", __m_netgrp_menu_selected as usize),
        ("wpQueryIcon", __m_netgrp_icon as usize),
    ];
    overrides.extend(no_file_pages());
    Impl {
        data: 0,
        methods: alloc::vec![
            ("wpAddNetworkPage", __m_netgrp_network_page as usize),
            ("wpQueryNetIdentity", __m_netgrp_query_identity as usize),
            ("wpSetNetIdentity", __m_netgrp_set_identity as usize),
        ],
        overrides,
    }
}

pub fn impl_server() -> Impl {
    let mut overrides = alloc::vec![
        ("wpPopulate", __m_server_populate as usize),
        ("wpAddSettingsPages", __m_server_add_pages as usize),
        ("wpModifyPopupMenu", __m_server_modify_menu as usize),
        ("wpMenuItemSelected", __m_server_menu_selected as usize),
        ("wpQueryIcon", __m_server_icon as usize),
    ];
    overrides.extend(no_file_pages());
    Impl {
        data: 0,
        methods: alloc::vec![("wpAddServerPage", __m_server_page as usize), ("wpQuerySrvrIdentity", __m_server_query_identity as usize)],
        overrides,
    }
}

pub fn impl_shared_dir() -> Impl {
    Impl {
        data: 0,
        methods: alloc::vec![("wpAddResourcePage", __m_shared_resource_page as usize)],
        overrides: alloc::vec![
            ("wpModifyPopupMenu", __m_shared_modify_menu as usize),
            ("wpMenuItemSelected", __m_shared_menu_selected as usize),
            ("wpOpen", __m_shared_open as usize),
            ("wpAddSettingsPages", __m_shared_add_pages as usize),
            ("wpQueryIcon", __m_shared_icon as usize),
        ],
    }
}

pub fn impl_m_netgrp() -> Impl {
    Impl { data: 0, methods: Vec::new(), overrides: alloc::vec![("wpclsQueryIcon", __m_m_netgrp_icon as usize)] }
}

pub fn impl_m_server() -> Impl {
    Impl { data: 0, methods: Vec::new(), overrides: alloc::vec![("wpclsQueryIcon", __m_m_server_icon as usize)] }
}

pub fn impl_m_shared_dir() -> Impl {
    Impl { data: 0, methods: Vec::new(), overrides: alloc::vec![("wpclsQueryIcon", __m_m_shared_icon as usize)] }
}
