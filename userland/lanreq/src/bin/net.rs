//! NET: the LAN requester's command, with the command forms and message
//! numbers of IBM's NET.EXE (File and Print Client):
//! NET USE, NET VIEW, NET START/STOP REQUESTER, NET LOGON/LOGOFF,
//! NET CONFIG, and for the server (SMBSRV.EXE) NET START/STOP SERVER,
//! SHARE, USER, GROUP, ACCESS, SESSION, FILE, STATISTICS. Exit codes: 0 done, 1 finished with errors, 2 failed.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use lanreq::{msg, server};
use smbsrv::config::{self, Acl, GroupDef, Saved, ShareDef, UserDef};
os2::entry!(main);

fn out(s: &str) {
    os2::write_text(1, s);
}

fn dashes() {
    out("-------------------------------------------------------------------------------\r\n");
}

fn pad(s: &str, w: usize) -> String {
    let mut v: String = s.chars().take(w).collect();
    while v.chars().count() < w {
        v.push(' ');
    }
    v
}

/// Options: `/NAME[:value]` (case-insensitive, any unique prefix of the
/// names given) and the plain words.
struct Args {
    words: Vec<String>,
    switches: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(v: &[String]) -> Args {
        let mut a = Args { words: Vec::new(), switches: Vec::new() };
        for x in v {
            if let Some(s) = x.strip_prefix('/').filter(|_| !x.starts_with("//")) {
                let (k, val) = match s.split_once(':') {
                    Some((k, v)) => (k.to_ascii_uppercase(), Some(String::from(v))),
                    None => (s.to_ascii_uppercase(), None),
                };
                a.switches.push((k, val));
            } else {
                a.words.push(x.clone());
            }
        }
        a
    }

    /// The switch whose name starts with `abbr` and is a prefix of `full`.
    fn switch(&self, full: &str, min: usize) -> Option<Option<String>> {
        self.switches.iter().find(|(k, _)| k.len() >= min && full.starts_with(k.as_str())).map(|(_, v)| v.clone())
    }
}

fn fail(rc: u32) -> u32 {
    msg::error(rc);
    2
}

fn ask(n: u32, default_yes: bool, a: &Args) -> bool {
    if a.switch("YES", 1).is_some() {
        return true;
    }
    if a.switch("NO", 1).is_some() {
        return false;
    }
    let d = if default_yes { "Y" } else { "N" };
    msg::print(n, &[d]);
    let line = utils::ask("");
    match line.trim().chars().next() {
        Some('y' | 'Y') => true,
        Some('n' | 'N') => false,
        _ => default_yes,
    }
}

/// Start the requester if it is not running (as IBM's NET does before
/// USE and VIEW).
fn autostart() -> Result<(), u32> {
    if lanreq::status().started {
        return Ok(());
    }
    msg::print(3521, &["REQUESTER"]);
    start_requester(&[])
}

fn start_requester(sw: &[String]) -> Result<(), u32> {
    msg::print(3522, &["REQUESTER"]);
    out(".");
    match lanreq::start_requester(sw) {
        Ok(()) => {
            out("\r\n");
            msg::print(3524, &["REQUESTER"]);
            Ok(())
        }
        Err(e) => {
            out("\r\n");
            msg::eprint(3523, &["REQUESTER"]);
            Err(e)
        }
    }
}

fn type_name(t: u32) -> String {
    msg::text(4710 + t.min(3))
}

fn status_name(s: u32) -> String {
    msg::text(4715 + if s == 0 { 0 } else { (s + 1).min(6) })
}

fn read_password(prompt_msg: u32, ins: &str) -> Option<String> {
    msg::print(prompt_msg, &[ins]);
    lanreq::read_password()
}

// ---- NET USE ----

fn is_device(s: &str) -> bool {
    let u = s.trim_end_matches(':').to_ascii_uppercase();
    (u.len() == 1 && u.as_bytes()[0].is_ascii_uppercase()) || (u.len() == 4 && u.starts_with("LPT") && u.as_bytes()[3].is_ascii_digit()) || u.starts_with("COM")
}

fn use_cmd(a: &Args) -> u32 {
    if let Err(e) = autostart() {
        return fail(e);
    }
    let w = &a.words[1..];
    let delete = a.switch("DELETE", 1).is_some();
    if w.is_empty() {
        if delete {
            return fail(lanreq::ERROR_INVALID_PARAMETER);
        }
        return use_list();
    }
    let (dev, rest) = if is_device(&w[0]) { (Some(w[0].clone()), &w[1..]) } else { (None, w) };
    if let Some(d) = &dev {
        if d.to_ascii_uppercase().starts_with("COM") {
            return fail(3716);
        }
    }
    if delete {
        let name = dev.clone().or_else(|| rest.first().cloned()).unwrap_or_default();
        return use_del(&name, a);
    }
    let remote = rest.first().cloned();
    let Some(remote) = remote else {
        // NET USE d: shows one connection.
        return use_show(dev.as_deref().unwrap_or(""));
    };
    if !remote.starts_with("\\\\") && !remote.starts_with("//") {
        return fail(lanreq::ERROR_INVALID_PARAMETER);
    }
    let mut password = rest.get(1).cloned();
    if password.as_deref() == Some("*") {
        password = read_password(4357, &remote);
    }
    let user = a.switch("USER", 1).flatten();
    let local = dev.map(|d| String::from(d.trim_end_matches(':'))).unwrap_or_default();
    match lanreq::use_add(&local, &remote, password.as_deref(), user.as_deref()) {
        Ok(()) => {
            if !local.is_empty() {
                let l = if local.len() == 1 { alloc::format!("{local}:") } else { local.clone() }.to_ascii_uppercase();
                let mut f = server::uses_file();
                match a.switch("PERSISTENT", 1).map(|v| v.is_none_or(|v| v.to_ascii_uppercase().starts_with('Y'))) {
                    Some(true) => {
                        f.set(&Saved { local: l.clone(), remote: remote.to_ascii_uppercase(), auto: true, prompt: password.is_some(), user: user.clone().unwrap_or_default() });
                        if let Err(e) = server::save_uses(&f) {
                            return fail(e);
                        }
                        msg::print(8823, &[&l]);
                    }
                    Some(false) => {
                        if f.remove(&l) {
                            let _ = server::save_uses(&f);
                        }
                    }
                    None => {}
                }
            }
            msg::print(3500, &[]);
            0
        }
        Err(86 | 5) if password.is_none() => fail(2758),
        Err(e) => fail(e),
    }
}

fn use_list() -> u32 {
    let v = match lanreq::uses() {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if v.is_empty() {
        msg::print(3683, &[]);
        return 0;
    }
    out("\r\n");
    msg::print(4714, &[]);
    dashes();
    let mut v = v;
    v.sort_by(|a, b| a.local.is_empty().cmp(&b.local.is_empty()).then(a.local.cmp(&b.local)).then(a.remote.cmp(&b.remote)));
    for u in v {
        out(&alloc::format!("{} {} {}\r\n", pad(&status_name(u.status), 15), pad(&u.local, 15), u.remote));
    }
    msg::print(3500, &[]);
    0
}

fn use_show(dev: &str) -> u32 {
    let d = dev.trim_end_matches(':').to_ascii_uppercase();
    let v = lanreq::uses().unwrap_or_default();
    let Some(u) = v.iter().find(|u| u.local.trim_end_matches(':').eq_ignore_ascii_case(&d)) else {
        return fail(lanreq::NERR_USE_NOT_FOUND);
    };
    let labels: Vec<String> = (4722..=4727).map(msg::text).collect();
    let w = labels.iter().map(|l| l.len()).max().unwrap_or(10) + 5;
    let line = |i: usize, v: &str| out(&alloc::format!("{}{}\r\n", pad(&labels[i], w), v));
    line(1, &u.local);
    line(2, &u.remote);
    line(3, &type_name(u.typ));
    line(0, &status_name(u.status));
    line(4, &alloc::format!("{}", u.opens));
    line(5, "1");
    msg::print(3500, &[]);
    0
}

fn use_del(name: &str, a: &Args) -> u32 {
    let name = String::from(name.trim_end_matches(':'));
    let shown = if name.len() == 1 { alloc::format!("{}:", name.to_ascii_uppercase()) } else { name.to_ascii_uppercase() };
    match lanreq::use_del(&name, false) {
        Ok(()) => {}
        Err(lanreq::NERR_OPEN_FILES) => {
            msg::print(3691, &[&shown]);
            if !ask(5289, false, a) {
                return 2;
            }
            if let Err(e) = lanreq::use_del(&name, true) {
                return fail(e);
            }
        }
        Err(e) => return fail(e),
    }
    // Deleted for good.
    let mut f = server::uses_file();
    if f.remove(&shown) {
        let _ = server::save_uses(&f);
    }
    msg::print(4650, &[&shown]);
    0
}

// ---- NET VIEW ----

fn view_cmd(a: &Args) -> u32 {
    if let Err(e) = autostart() {
        return fail(e);
    }
    match a.words.get(1) {
        Some(s) => view_server(s),
        None => {
            let dom = a.switch("DOMAIN", 1).map(|d| d.unwrap_or_else(|| lanreq::status().workgroup));
            view_servers(dom.as_deref())
        }
    }
}

fn remark(s: &str, w: usize) -> String {
    if s.chars().count() > w { alloc::format!("{}...", s.chars().take(w - 3).collect::<String>()) } else { String::from(s) }
}

fn view_servers(domain: Option<&str>) -> u32 {
    let mut v = match lanreq::servers(domain) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if v.is_empty() {
        msg::print(3683, &[]);
        return 0;
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    out("\r\n");
    msg::print(4700, &[]);
    dashes();
    for s in v {
        out(&alloc::format!("\\\\{} {}\r\n", pad(&s.name, 20), remark(&s.comment, 56)));
    }
    msg::print(3500, &[]);
    0
}

fn view_server(server: &str) -> u32 {
    let name = String::from(server.trim_start_matches(['\\', '/'])).to_ascii_uppercase();
    let mut v = match lanreq::shares(&name) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    v.retain(|s| !s.name.ends_with('$'));
    if v.is_empty() {
        msg::print(3683, &[]);
        return 0;
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    let unc = alloc::format!("\\\\{name}");
    msg::print(4377, &[&unc]);
    out("\r\n");
    msg::print(4701, &[]);
    dashes();
    let uses = lanreq::uses().unwrap_or_default();
    for s in v {
        let remote = alloc::format!("\\\\{}\\{}", name, s.name.to_ascii_uppercase());
        let used = uses.iter().find(|u| u.remote.eq_ignore_ascii_case(&remote)).map(|u| if u.local.is_empty() { msg::text(4702) } else { u.local.clone() }).unwrap_or_default();
        out(&alloc::format!("{} {} {} {}\r\n", pad(&s.name, 12), pad(&type_name(s.typ), 12), pad(&used, 8), remark(&s.remark, 44)).trim_end());
        out("\r\n");
    }
    msg::print(3500, &[]);
    0
}

// ---- START / STOP / CONFIG ----

fn is_requester(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), "requester" | "req" | "redirector" | "redir" | "rdr" | "workstation" | "wksta" | "prdr")
}

fn is_server(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), "server" | "svr" | "srv" | "peer")
}

fn start_server() -> u32 {
    if server::running() {
        return fail(lanreq::NERR_SERVICE_INSTALLED);
    }
    if let Err(e) = autostart() {
        return fail(e);
    }
    msg::print(3522, &["SERVER"]);
    let r = server::start();
    out("\r\n");
    match r {
        Ok(()) => {
            msg::print(3524, &["SERVER"]);
            if !server::accounts().users().iter().any(|u| u.logon && u.hash.is_some()) {
                msg::print(8822, &[]);
            }
            0
        }
        Err(e) => {
            msg::eprint(3523, &["SERVER"]);
            fail(e)
        }
    }
}

fn stop_server(a: &Args) -> u32 {
    let Ok(files) = server::files() else { return fail(lanreq::NERR_SERVICE_NOT_INSTALLED) };
    if !files.is_empty() {
        msg::print(3661, &[]);
        let mut names: Vec<&str> = files.iter().map(|f| f.computer.as_str()).collect();
        names.sort();
        names.dedup();
        for n in names {
            out(&alloc::format!("    {n}\r\n"));
        }
        msg::print(3533, &[]);
        if !ask(5286, true, a) {
            return 2;
        }
    }
    msg::print(3527, &["SERVER"]);
    let r = server::stop();
    out("\r\n");
    match r {
        Ok(()) => {
            msg::print(3529, &["SERVER"]);
            0
        }
        Err(e) => {
            msg::eprint(3528, &["SERVER"]);
            fail(e)
        }
    }
}

/// The services running, one to a line.
fn services() -> u32 {
    let (req, srv) = (lanreq::status().started, server::running());
    if !req && !srv {
        msg::print(3683, &[]);
        return 0;
    }
    msg::print(4378, &[]);
    if req {
        out("    REQUESTER\r\n");
    }
    if srv {
        out("    SERVER\r\n");
    }
    msg::print(3500, &[]);
    0
}

fn start_cmd(a: &Args, raw: &[String]) -> u32 {
    let Some(svc) = a.words.get(1) else {
        // NET START: the services running.
        return services();
    };
    if is_server(svc) {
        return start_server();
    }
    if !is_requester(svc) {
        return fail(lanreq::NERR_BAD_SERVICE_NAME);
    }
    let sw: Vec<String> = raw.iter().filter(|x| x.starts_with('/')).cloned().collect();
    if lanreq::status().started {
        if !sw.is_empty() {
            msg::print(3689, &[]);
            return 0;
        }
        return fail(lanreq::NERR_SERVICE_INSTALLED);
    }
    match start_requester(&sw) {
        Ok(()) => 0,
        Err(e) => fail(e),
    }
}

fn stop_cmd(a: &Args) -> u32 {
    let Some(svc) = a.words.get(1) else { return fail(lanreq::NERR_BAD_SERVICE_NAME) };
    if is_server(svc) {
        return stop_server(a);
    }
    if !is_requester(svc) {
        return fail(lanreq::NERR_BAD_SERVICE_NAME);
    }
    let st = lanreq::status();
    if !st.started {
        return fail(lanreq::NERR_SERVICE_NOT_INSTALLED);
    }
    if !st.user.is_empty() {
        msg::print(3532, &[]);
        if !ask(5284, true, a) {
            return 2;
        }
    }
    let uses = lanreq::uses().unwrap_or_default();
    if !uses.is_empty() {
        msg::print(3670, &[]);
        out("\r\n");
        for u in &uses {
            out(&alloc::format!("    {} {}\r\n", pad(&u.local, 8), u.remote));
        }
        out("\r\n");
        msg::print(3671, &[]);
        if !ask(5286, true, a) {
            return 2;
        }
    }
    msg::print(3527, &["REQUESTER"]);
    let r = lanreq::stop(true);
    out("\r\n");
    match r {
        Ok(()) => {
            msg::print(3529, &["REQUESTER"]);
            0
        }
        Err(e) => {
            msg::eprint(3528, &["REQUESTER"]);
            fail(e)
        }
    }
}

fn config_cmd(a: &Args) -> u32 {
    let st = lanreq::status();
    match a.words.get(1) {
        None => services(),
        Some(s) if is_server(s) => statistics_cmd(),
        Some(s) if is_requester(s) => {
            if !st.started {
                return fail(lanreq::NERR_WKSTA_NOT_STARTED);
            }
            let labels: Vec<String> = (4450..=4457).map(msg::text).collect();
            let w = labels.iter().map(|l| l.len()).max().unwrap_or(10) + 5;
            let line = |i: usize, v: &str| out(&alloc::format!("{}{}\r\n", pad(&labels[i], w), v));
            line(0, &alloc::format!("\\\\{}", st.computer));
            line(1, &st.user);
            out("\r\n");
            line(3, "SMB2 SMB1 NBT");
            line(2, "5.00");
            line(4, &alloc::format!("{}:\\IBMLAN", lanreq::boot_drive()));
            out("\r\n");
            line(5, &st.workgroup);
            line(6, &st.domain);
            line(7, &st.other_domains);
            msg::print(3500, &[]);
            0
        }
        Some(_) => fail(lanreq::NERR_BAD_SERVICE_NAME),
    }
}

// ---- LOGON / LOGOFF ----

fn logon_cmd(a: &Args) -> u32 {
    if let Err(e) = autostart() {
        return fail(e);
    }
    let st = lanreq::status();
    let user = match a.words.get(1) {
        Some(u) => u.clone(),
        None => {
            let u = utils::ask(&msg::text(4451).replace('\r', "") as &str);
            let u = String::from(u.trim());
            if u.is_empty() {
                return fail(lanreq::NERR_BAD_USERNAME);
            }
            u
        }
    };
    let password = match a.words.get(2).map(|s| s.as_str()) {
        Some("*") | None => match read_password(4360, "") {
            Some(p) => p,
            None => return 2,
        },
        Some(p) => String::from(p),
    };
    let domain = a.switch("DOMAIN", 1).flatten().unwrap_or(st.workgroup.clone());
    match lanreq::logon(&user, &password, &domain) {
        Ok(()) => {
            let d = domain.to_ascii_uppercase();
            msg::print(8800, &[&user, &d]);
            // The saved connections.
            let bad = server::reconnect(|s| read_password(4357, &s.remote));
            for (s, e) in &bad {
                msg::print(8825, &[&s.local]);
                msg::error(*e);
            }
            bad.is_empty() as u32 ^ 1
        }
        Err(e) => fail(e),
    }
}

fn logoff_cmd() -> u32 {
    let st = lanreq::status();
    if !st.started || st.user.is_empty() {
        return fail(lanreq::NERR_NOT_LOGGED_ON);
    }
    match lanreq::logon("", "", "") {
        Ok(()) => {
            msg::print(8801, &[&st.user]);
            0
        }
        Err(e) => fail(e),
    }
}

// ---- The server: SHARE, USER, GROUP, ACCESS, SESSION, FILE ----

fn done(n: u32, ins: &str) -> u32 {
    msg::print(n, &[ins]);
    0
}

fn result(r: Result<(), u32>, n: u32, ins: &str) -> u32 {
    match r {
        Ok(()) => done(n, ins),
        Err(e) => fail(e),
    }
}

fn yes(v: &str) -> bool {
    v.to_ascii_uppercase().starts_with('Y')
}

fn row(cells: &[(&str, usize)], last: &str) {
    let mut l = String::new();
    for (c, w) in cells {
        l.push_str(&pad(c, *w));
        l.push(' ');
    }
    l.push_str(last);
    out(l.trim_end());
    out("\r\n");
}

/// The resource as people write it: a drive as `C:\`.
fn shown(s: &ShareDef) -> String {
    if s.resource.len() == 2 && !s.printer { alloc::format!("{}\\", s.resource) } else { s.resource.clone() }
}

fn share_cmd(a: &Args) -> u32 {
    let delete = a.switch("DELETE", 1).is_some();
    let Some(what) = a.words.get(1) else {
        let v = server::all();
        if v.is_empty() {
            msg::print(3683, &[]);
            return 0;
        }
        msg::print(4379, &[]);
        out("\r\n");
        row(&[("Name", 12), ("Resource", 26), ("Status", 10)], "Remark");
        dashes();
        for (s, uses) in v {
            row(&[(&s.name, 12), (&shown(&s), 26), (if uses.is_some() { "Shared" } else { "Not shared" }, 10)], &s.remark);
        }
        msg::print(3500, &[]);
        return 0;
    };
    let (name, res) = match what.split_once('=') {
        Some((n, r)) => (n.to_ascii_uppercase(), Some(r)),
        None => (what.to_ascii_uppercase(), None),
    };
    if delete {
        return result(server::remove(&name), 4976, &name);
    }
    let perms = match a.switch("PERMISSIONS", 2).flatten().map(|p| config::perms(&p)) {
        Some(None) => return fail(3737),
        Some(p) => p,
        None => None,
    };
    let remark = a.switch("REMARK", 1).flatten();
    let users = a.switch("USERS", 2).flatten().map(|n| n.parse::<u32>());
    if matches!(users, Some(Err(_))) {
        return fail(lanreq::ERROR_INVALID_PARAMETER);
    }
    let users = users.and_then(|n| n.ok());
    let unlimited = a.switch("UNLIMITED", 2).is_some();
    let old = server::all().into_iter().find(|s| s.0.name == name);
    let (mut def, new) = match (res, old) {
        (Some(r), None) => {
            if !config::share_name_ok(&name) {
                return fail(123);
            }
            let (resource, printer) = server::resource(r);
            if !printer && resource.len() > 3 && !utils::is_dir(&resource) {
                return fail(3);
            }
            (ShareDef { name: name.clone(), resource, printer, remark: String::new(), max_uses: None, auto: true }, true)
        }
        (Some(_), Some(_)) => return fail(2118),
        (None, None) => return fail(lanreq::NERR_NET_NAME_NOT_FOUND),
        (None, Some((s, uses))) => {
            if remark.is_none() && users.is_none() && !unlimited && perms.is_none() {
                row(&[("Name", 14)], &s.name);
                row(&[("Resource", 14)], &shown(&s));
                row(&[("Remark", 14)], &s.remark);
                row(&[("Most users", 14)], &s.max_uses.map_or(String::from("Unlimited"), |n| alloc::format!("{n}")));
                row(&[("Users now", 14)], &uses.map_or(String::from("Not shared"), |n| alloc::format!("{n}")));
                row(&[("At startup", 14)], if s.auto { "Yes" } else { "No" });
                msg::print(3500, &[]);
                return 0;
            }
            (s, false)
        }
    };
    if let Some(r) = &remark {
        def.remark = config::line(r);
    }
    if users.is_some() || unlimited {
        def.max_uses = users.filter(|_| !unlimited);
    }
    let keep = if new { a.switch("PERSISTENT", 3).flatten().is_none_or(|v| yes(&v)) } else { def.auto };
    let r = if new { server::add(&def, keep) } else { server::change(&def) };
    if let Err(e) = r {
        return fail(e);
    }
    let mut acc = server::accounts();
    let res = server::access_name(&def);
    if let Some(p) = perms {
        acc.set_acl(&Acl::basic(&res, if def.printer && p != "N" { "Y" } else { &p }));
        if let Err(e) = server::save_accounts(&acc) {
            return fail(e);
        }
    }
    msg::print(4656, &[&name]);
    if !server::running() {
        msg::print(8826, &[&name]);
    }
    if acc.nearest(&res).is_none() {
        msg::print(8821, &[&name]);
    }
    0
}

fn new_password() -> Result<String, u32> {
    let a = read_password(4358, "").ok_or(lanreq::NERR_BAD_PASSWORD)?;
    let b = read_password(4361, "").ok_or(lanreq::NERR_BAD_PASSWORD)?;
    if a == b { Ok(a) } else { Err(8824) }
}

fn user_cmd(a: &Args) -> u32 {
    let mut f = server::accounts();
    let Some(name) = a.words.get(1) else {
        let v = f.users();
        if v.is_empty() {
            msg::print(3683, &[]);
            return 0;
        }
        let me = alloc::format!("{}", lanreq::status().computer);
        msg::print(4380, &[&me]);
        out("\r\n");
        row(&[("User", 20), ("Type", 14), ("Logon", 8)], "Comment");
        dashes();
        for u in v {
            row(&[(&u.name, 20), (if u.admin { "Administrator" } else { "User" }, 14), (if u.logon && u.hash.is_some() { "Allowed" } else { "Denied" }, 8)], &u.comment);
        }
        msg::print(3500, &[]);
        return 0;
    };
    let name = name.to_ascii_uppercase();
    let old = f.user(&name);
    if a.switch("DELETE", 1).is_some() {
        if !f.remove_user(&name) {
            return fail(2221);
        }
        return result(server::save_accounts(&f), 4960, &name);
    }
    let add = a.switch("ADD", 2).is_some();
    let mut u = match (old, add) {
        (Some(_), true) => return fail(2224),
        (None, false) => return fail(2221),
        (Some(u), false) => u,
        (None, true) => {
            if !config::account_name_ok(&name) || f.group(&name).is_some() || config::BUILT_IN.contains(&name.as_str()) {
                return fail(lanreq::NERR_BAD_USERNAME);
            }
            UserDef { name: name.clone(), comment: String::new(), hash: None, admin: false, logon: true }
        }
    };
    if !add && a.words.len() < 3 && a.switches.is_empty() {
        let groups: Vec<String> = f.groups().into_iter().filter(|g| g.members.iter().any(|m| m.eq_ignore_ascii_case(&name))).map(|g| g.name).collect();
        row(&[("User", 14)], &u.name);
        row(&[("Comment", 14)], &u.comment);
        row(&[("Type", 14)], if u.admin { "Administrator" } else { "User" });
        row(&[("Logon", 14)], if u.logon { "Allowed" } else { "Denied" });
        row(&[("Password", 14)], if u.hash.is_some() { "Set" } else { "None" });
        row(&[("Groups", 14)], &groups.join(" "));
        msg::print(3500, &[]);
        return 0;
    }
    // A new user needs a password: nobody logs on without one.
    let pw = match a.words.get(2).map(|s| s.as_str()) {
        Some("*") => Some(new_password()),
        None if add => Some(new_password()),
        Some(p) => Some(Ok(String::from(p))),
        None => None,
    };
    match pw {
        Some(Ok(p)) if p.is_empty() => return fail(lanreq::NERR_BAD_PASSWORD),
        Some(Ok(p)) => u.hash = Some(smbsrv::password_hash(&p)),
        Some(Err(8824)) => {
            msg::print(8824, &[]);
            return 2;
        }
        Some(Err(e)) => return fail(e),
        None => {}
    }
    if let Some(p) = a.switch("PRIVILEGE", 1).flatten() {
        u.admin = match p.to_ascii_uppercase().as_str() {
            "ADMIN" => true,
            "USER" => false,
            _ => return fail(lanreq::ERROR_INVALID_PARAMETER),
        };
    }
    if let Some(v) = a.switch("ACTIVE", 2).flatten() {
        u.logon = yes(&v);
    }
    if let Some(c) = a.switch("COMMENT", 1).flatten() {
        u.comment = c;
    }
    f.set_user(&u);
    result(server::save_accounts(&f), if add { 4962 } else { 4958 }, &name)
}

fn group_cmd(a: &Args) -> u32 {
    let mut f = server::accounts();
    let Some(name) = a.words.get(1) else {
        for g in config::BUILT_IN {
            out(&alloc::format!("*{g}\r\n"));
        }
        for g in f.groups() {
            row(&[(&alloc::format!("*{}", g.name), 21)], &g.comment);
        }
        msg::print(3500, &[]);
        return 0;
    };
    let name = String::from(name.trim_start_matches('*')).to_ascii_uppercase();
    if config::BUILT_IN.contains(&name.as_str()) {
        return fail(2234);
    }
    let who: Vec<String> = a.words[2..].iter().map(|s| s.to_ascii_uppercase()).collect();
    let (add, delete) = (a.switch("ADD", 1).is_some(), a.switch("DELETE", 1).is_some());
    let comment = a.switch("COMMENT", 1).flatten();
    if who.is_empty() && delete {
        if !f.remove_group(&name) {
            return fail(2220);
        }
        return result(server::save_accounts(&f), 4961, &name);
    }
    let old = f.group(&name);
    let new = old.is_none();
    let mut g = match old {
        Some(_) if who.is_empty() && add => return fail(2223),
        Some(g) => g,
        None if add && who.is_empty() => {
            if !config::account_name_ok(&name) || f.user(&name).is_some() {
                return fail(lanreq::NERR_BAD_USERNAME);
            }
            GroupDef { name: name.clone(), comment: String::new(), members: Vec::new() }
        }
        None => return fail(2220),
    };
    if who.is_empty() && !add && comment.is_none() {
        row(&[("Group", 14)], &g.name);
        row(&[("Comment", 14)], &g.comment);
        out("\r\n");
        for m in &g.members {
            out(&alloc::format!("{m}\r\n"));
        }
        msg::print(3500, &[]);
        return 0;
    }
    if !who.is_empty() && add == delete {
        return fail(lanreq::ERROR_INVALID_PARAMETER);
    }
    for w in who {
        let at = g.members.iter().position(|m| m.eq_ignore_ascii_case(&w));
        match (at, add) {
            (None, true) if f.user(&w).is_none() => return fail(2221),
            (None, true) => g.members.push(w),
            (Some(_), true) => return fail(2236),
            (None, false) => return fail(2237),
            (Some(i), false) => {
                g.members.remove(i);
            }
        }
    }
    if let Some(c) = comment {
        g.comment = c;
    }
    f.set_group(&g);
    result(server::save_accounts(&f), if new { 4963 } else { 4959 }, &name)
}

/// What NET ACCESS is told of: a directory, `\PRINT\queue`, or a share.
fn access_resource(s: &str) -> String {
    if s.to_ascii_uppercase().starts_with("\\PRINT\\") {
        return s.to_ascii_uppercase();
    }
    if !s.contains(['\\', ':']) {
        if let Some((d, _)) = server::all().into_iter().find(|d| d.0.name.eq_ignore_ascii_case(s)) {
            return server::access_name(&d);
        }
    }
    match server::resource(s) {
        (q, true) => alloc::format!("\\PRINT\\{q}"),
        (d, false) => d,
    }
}

fn access_cmd(a: &Args) -> u32 {
    let mut f = server::accounts();
    let Some(res) = a.words.get(1) else {
        let v = f.acls();
        if v.is_empty() {
            msg::print(3683, &[]);
            return 0;
        }
        row(&[("Resource", 40)], "Permissions");
        dashes();
        for x in v {
            for (i, (n, p)) in x.entries.iter().enumerate() {
                row(&[(if i == 0 { &x.resource } else { "" }, 40)], &alloc::format!("{n}:{p}"));
            }
        }
        msg::print(3500, &[]);
        return 0;
    };
    let res = access_resource(res);
    let (add, grant, revoke, delete) = (a.switch("ADD", 1).is_some(), a.switch("GRANT", 1), a.switch("REVOKE", 1), a.switch("DELETE", 1).is_some());
    let change = a.switch("CHANGE", 1);
    if delete {
        if !f.remove_acl(&res) {
            return fail(lanreq::NERR_RESOURCE_NOT_FOUND);
        }
        return result(server::save_accounts(&f), 4983, &res);
    }
    let old = f.acl(&res);
    if !add && grant.is_none() && revoke.is_none() && change.is_none() {
        // Its own, or the one it is under.
        let Some(x) = f.nearest(&res) else { return fail(lanreq::NERR_RESOURCE_NOT_FOUND) };
        out(&alloc::format!("{}\r\n", x.resource));
        dashes();
        for (n, p) in x.entries {
            row(&[(&n, 22)], &p);
        }
        msg::print(3500, &[]);
        return 0;
    }
    let mut x = match old {
        Some(_) if add => return fail(2225),
        Some(x) => x,
        None if add => Acl { resource: res.clone(), entries: Vec::new() },
        None => return fail(lanreq::NERR_RESOURCE_NOT_FOUND),
    };
    // Names follow the switch, or stand in it: /GRANT ANN:R, /GRANT:ANN:R.
    let mut who: Vec<String> = a.words[2..].to_vec();
    who.extend([grant.clone(), revoke.clone(), change.clone()].into_iter().flatten().flatten());
    for w in who {
        let (n, p) = w.split_once(':').unwrap_or((&w, ""));
        let n = n.to_ascii_uppercase();
        let bare = n.trim_start_matches('*');
        let name = if f.user(&n).is_some() {
            n.clone()
        } else if config::BUILT_IN.contains(&bare) || f.group(bare).is_some() {
            alloc::format!("*{bare}")
        } else {
            return fail(2221);
        };
        x.entries.retain(|e| e.0 != name);
        if revoke.is_none() {
            let Some(p) = config::perms(p) else { return fail(3737) };
            x.entries.push((name, p));
        }
    }
    f.set_acl(&x);
    result(server::save_accounts(&f), if add { 4981 } else { 4982 }, &res)
}

fn time(s: u32) -> String {
    alloc::format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn session_cmd(a: &Args) -> u32 {
    let v = match server::sessions() {
        Ok(v) => v,
        // (Windows' server always runs there: setup programs, Git's for
        // one, see from the command's success that the user is an
        // administrator. CMD in Windows' mode sets the variable.)
        Err(lanreq::NERR_SERVER_NOT_STARTED) if a.switch("DELETE", 1).is_none() && lanreq::env("RS2_WINCMD").is_some() => Vec::new(),
        Err(e) => return fail(e),
    };
    let who = a.words.get(1).map(|s| String::from(s.trim_start_matches(['\\', '/'])).to_ascii_uppercase());
    if a.switch("DELETE", 1).is_some() {
        for s in v.iter().filter(|s| who.as_ref().is_none_or(|w| s.computer.eq_ignore_ascii_case(w))) {
            let _ = server::ask(&["KILL", &s.computer]);
            msg::print(4975, &[&s.computer]);
        }
        return if who.is_some_and(|w| !v.iter().any(|s| s.computer.eq_ignore_ascii_case(&w))) { fail(2312) } else { 0 };
    }
    if v.is_empty() {
        msg::print(3683, &[]);
        return 0;
    }
    row(&[("Computer", 16), ("User", 16), ("Address", 16), ("SMB", 6), ("Files", 6)], "Idle");
    dashes();
    for s in v.iter().filter(|s| who.as_ref().is_none_or(|w| s.computer.eq_ignore_ascii_case(w))) {
        row(&[(&s.computer, 16), (&s.user, 16), (&s.address, 16), (&s.dialect, 6), (&alloc::format!("{}", s.opens), 6)], &time(s.idle));
    }
    msg::print(3500, &[]);
    0
}

fn file_cmd(a: &Args) -> u32 {
    let v = match server::files() {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let id = a.words.get(1).and_then(|n| n.parse::<u32>().ok());
    if a.switch("CLOSE", 1).is_some() {
        let Some(id) = id else { return fail(lanreq::ERROR_INVALID_PARAMETER) };
        return result(server::ask(&["CLOSE", &alloc::format!("{id}")]).map(|_| ()), 4977, &alloc::format!("{id}"));
    }
    if v.is_empty() {
        msg::print(3683, &[]);
        return 0;
    }
    row(&[("Number", 7), ("Path", 40), ("User", 14), ("Access", 7)], "Locks");
    dashes();
    for f in v.iter().filter(|f| id.is_none_or(|i| i == f.id)) {
        let m = ["", "Read", "Write", "Both"][f.mode as usize & 3];
        row(&[(&alloc::format!("{}", f.id), 7), (&f.path, 40), (&f.user, 14), (m, 7)], &alloc::format!("{}", f.locks));
    }
    msg::print(3500, &[]);
    0
}

fn statistics_cmd() -> u32 {
    let v = server::status();
    if v.is_empty() {
        return fail(lanreq::NERR_SERVER_NOT_STARTED);
    }
    let get = |k: &str| v.iter().find(|x| x.0 == k).map_or("", |x| &x.1);
    for (label, k) in [("Computer name", "name"), ("Domain", "domain"), ("TCP port", "port"), ("Sessions now", "sessions"), ("Sessions started", "started"), ("Logons refused", "refused"), ("Access refused", "denied"), ("Files opened", "files"), ("Print jobs", "jobs"), ("Bytes sent", "read"), ("Bytes received", "written")] {
        row(&[(label, 18)], get(k));
    }
    msg::print(3500, &[]);
    0
}

fn help() -> u32 {
    for n in 8803..=8820 {
        msg::print(n, &[]);
    }
    0
}

fn main(s: &os2::Startup) -> u32 {
    unsafe { os2::DosError(0) };
    let raw = utils::args(s);
    let a = Args::parse(&raw);
    let Some(cmd) = a.words.first().map(|c| c.to_ascii_uppercase()) else { return help() };
    match cmd.as_str() {
        "USE" => use_cmd(&a),
        "VIEW" => view_cmd(&a),
        "START" => start_cmd(&a, &raw),
        "STOP" => stop_cmd(&a),
        "CONFIG" => config_cmd(&a),
        "LOGON" => logon_cmd(&a),
        "LOGOFF" => logoff_cmd(),
        "SHARE" => share_cmd(&a),
        "USER" | "USERS" => user_cmd(&a),
        "GROUP" | "GROUPS" => group_cmd(&a),
        "ACCESS" => access_cmd(&a),
        "SESSION" | "SESSIONS" | "SESS" => session_cmd(&a),
        "FILE" | "FILES" => file_cmd(&a),
        "STATISTICS" | "STATS" => statistics_cmd(),
        "HELP" | "?" | "/?" => help(),
        _ => {
            help();
            1
        }
    }
}
