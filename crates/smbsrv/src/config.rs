//! What the server and the requester keep in files, as IBM's Peer keeps
//! it (docs/LAN.md): the shares (`\IBMLAN\LSSHARE.INI`), the saved
//! connections (`\IBMLAN\LSUSE.INI`), and the accounts, groups and access
//! control profiles (`\IBMLAN\ACCOUNTS\ACCOUNTS.INI`). IBM's names, but
//! text: `[section]` lines and `key = value` lines.

use crate::host::Access;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

/// A file of sections. Names and keys compare without case.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub sections: Vec<(String, Vec<(String, String)>)>,
}

impl File {
    pub fn parse(text: &str) -> File {
        let mut f = File::default();
        for l in text.lines() {
            let l = l.trim();
            if l.is_empty() || l.starts_with(';') {
                continue;
            }
            if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                f.sections.push((s.trim().to_string(), Vec::new()));
            } else if let (Some((k, v)), Some(s)) = (l.split_once('='), f.sections.last_mut()) {
                s.1.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        f
    }

    pub fn text(&self, about: &str) -> String {
        let mut t = alloc::format!("; {about}\r\n");
        for (n, v) in &self.sections {
            let _ = write!(t, "\r\n[{n}]\r\n");
            for (k, v) in v {
                let _ = write!(t, "  {k} = {v}\r\n");
            }
        }
        t
    }

    fn find(&self, name: &str) -> Option<&[(String, String)]> {
        self.sections.iter().find(|s| s.0.eq_ignore_ascii_case(name)).map(|s| &s.1[..])
    }

    fn put(&mut self, name: &str, v: Vec<(String, String)>) {
        match self.sections.iter_mut().find(|s| s.0.eq_ignore_ascii_case(name)) {
            Some(s) => s.1 = v,
            None => self.sections.push((name.to_string(), v)),
        }
    }

    fn remove(&mut self, name: &str) -> bool {
        let n = self.sections.len();
        self.sections.retain(|s| !s.0.eq_ignore_ascii_case(name));
        self.sections.len() != n
    }
}

fn get<'a>(v: &'a [(String, String)], k: &str) -> &'a str {
    v.iter().find(|x| x.0.eq_ignore_ascii_case(k)).map_or("", |x| &x.1)
}

fn yes(s: &str) -> bool {
    s.eq_ignore_ascii_case("yes")
}

fn yn(b: bool) -> String {
    String::from(if b { "yes" } else { "no" })
}

/// One line of text: no line ends in it, and not too long.
pub fn line(s: &str) -> String {
    s.chars().filter(|c| *c >= ' ').take(48).collect::<String>().trim().to_string()
}

fn pairs(v: &[(&str, String)]) -> Vec<(String, String)> {
    v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

// ---- Shares ----

#[derive(Clone, Debug, PartialEq)]
pub struct ShareDef {
    pub name: String,
    /// `C:\DATA`, or the name of a print queue.
    pub resource: String,
    pub printer: bool,
    pub remark: String,
    /// The most users at a time (None: any number).
    pub max_uses: Option<u32>,
    /// Shared whenever the server starts.
    pub auto: bool,
}

pub struct Shares(pub File);

impl Shares {
    pub fn all(&self) -> Vec<ShareDef> {
        self.0.sections.iter().map(|(n, v)| Self::of(n, v)).collect()
    }
    fn of(n: &str, v: &[(String, String)]) -> ShareDef {
        ShareDef { name: n.to_string(), resource: get(v, "resource").into(), printer: get(v, "type") == "print", remark: get(v, "remark").into(), max_uses: get(v, "maxuses").parse().ok(), auto: yes(get(v, "auto")) }
    }
    pub fn get(&self, name: &str) -> Option<ShareDef> {
        self.0.find(name).map(|v| Self::of(name, v))
    }
    pub fn set(&mut self, s: &ShareDef) {
        let v = pairs(&[
            ("resource", s.resource.clone()),
            ("type", String::from(if s.printer { "print" } else { "disk" })),
            ("remark", line(&s.remark)),
            ("maxuses", s.max_uses.map_or(String::from("unlimited"), |n| n.to_string())),
            ("auto", yn(s.auto)),
        ]);
        self.0.put(&s.name.to_ascii_uppercase(), v);
    }
    pub fn remove(&mut self, name: &str) -> bool {
        self.0.remove(name)
    }
}

/// A name the LAN takes for a share: 1 to 12 characters.
pub fn share_name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 12 && !s.eq_ignore_ascii_case("IPC$") && s.chars().all(|c| c > ' ' && !"./\\\"[];:!<>+=,?*|".contains(c))
}

/// A user's or group's name: 1 to 20 characters.
pub fn account_name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c > ' ' && !"/\\\"[];:|<>+=,?*".contains(c))
}

// ---- Saved connections ----

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    /// `X:` or `LPT1`.
    pub local: String,
    pub remote: String,
    /// Connect at logon.
    pub auto: bool,
    /// Ask for a password of its own then.
    pub prompt: bool,
    /// Whose password that is (empty: the user logged on).
    pub user: String,
}

pub struct Uses(pub File);

impl Uses {
    pub fn all(&self) -> Vec<Saved> {
        self.0.sections.iter().map(|(n, v)| Saved { local: n.clone(), remote: get(v, "remote").into(), auto: yes(get(v, "autoconnect")), prompt: yes(get(v, "prompt")), user: get(v, "user").into() }).collect()
    }
    pub fn set(&mut self, s: &Saved) {
        self.0.put(&s.local.to_ascii_uppercase(), pairs(&[("remote", s.remote.clone()), ("autoconnect", yn(s.auto)), ("prompt", yn(s.prompt)), ("user", s.user.clone())]));
    }
    pub fn remove(&mut self, local: &str) -> bool {
        self.0.remove(local)
    }
}

// ---- Accounts ----

#[derive(Clone, Debug, PartialEq)]
pub struct UserDef {
    pub name: String,
    pub comment: String,
    /// The password's NT hash; without one nobody logs on from the LAN.
    pub hash: Option<[u8; 16]>,
    pub admin: bool,
    pub logon: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupDef {
    pub name: String,
    pub comment: String,
    pub members: Vec<String>,
}

/// Who may do what with a resource: names (a group's after a `*`) and
/// IBM's letters R W C X D A P, N for nothing, Y for a printer.
#[derive(Clone, Debug, PartialEq)]
pub struct Acl {
    pub resource: String,
    pub entries: Vec<(String, String)>,
}

impl Acl {
    /// IBM's Basic access: the same for all users, groups and guests.
    pub fn basic(resource: &str, perms: &str) -> Acl {
        Acl { resource: resource.to_string(), entries: ["*USERS", "*GUESTS"].map(|n| (n.to_string(), perms.to_string())).into() }
    }
    pub fn is_basic(&self) -> Option<&str> {
        let [a, b] = &self.entries[..] else { return None };
        (a.0 == "*USERS" && b.0 == "*GUESTS" && a.1 == b.1).then_some(&a.1)
    }
}

/// Groups that need no members.
pub const BUILT_IN: [&str; 3] = ["ADMINS", "USERS", "GUESTS"];
pub const READ: &str = "RX";
pub const CHANGE: &str = "RWCXDA";

/// The letters of a permission as IBM writes them, in their order.
pub fn perms(s: &str) -> Option<String> {
    let s = s.to_ascii_uppercase();
    if matches!(s.as_str(), "N" | "Y") {
        return Some(s);
    }
    if s.is_empty() || s.chars().any(|c| !"RWCXDAP".contains(c)) {
        return None;
    }
    Some("RWCXDAP".chars().filter(|&c| s.contains(c)).collect())
}

/// What the letters amount to on a share, which is read or also changed.
fn rights(p: &str) -> Access {
    if p.contains('N') {
        Access::None
    } else if p.contains(['W', 'C', 'D', 'Y']) {
        Access::Full
    } else if p.contains('R') {
        Access::Read
    } else {
        Access::None
    }
}

#[derive(Clone, Default)]
pub struct Accounts(pub File);

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<[u8; 16]> {
    let mut h = [0; 16];
    if s.len() != 32 || !s.is_ascii() {
        return None;
    }
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(h)
}

fn named<'a>(s: &'a str, what: &str) -> Option<&'a str> {
    let (w, n) = s.split_once(' ')?;
    w.eq_ignore_ascii_case(what).then(|| n.trim())
}

/// `C:\A\B\` as `C:\A\B`, `C:\` as `C:`.
fn trimmed(r: &str) -> &str {
    r.trim_end_matches('\\')
}

impl Accounts {
    pub fn users(&self) -> Vec<UserDef> {
        self.0
            .sections
            .iter()
            .filter_map(|(n, v)| {
                let name = named(n, "user")?.to_string();
                Some(UserDef { name, comment: get(v, "comment").into(), hash: unhex(get(v, "password")), admin: get(v, "type") == "admin", logon: yes(get(v, "logon")) })
            })
            .collect()
    }
    pub fn user(&self, name: &str) -> Option<UserDef> {
        self.users().into_iter().find(|u| u.name.eq_ignore_ascii_case(name))
    }
    pub fn set_user(&mut self, u: &UserDef) {
        let v = pairs(&[("comment", line(&u.comment)), ("type", String::from(if u.admin { "admin" } else { "user" })), ("logon", yn(u.logon)), ("password", u.hash.map_or(String::new(), |h| hex(&h)))]);
        self.0.put(&alloc::format!("user {}", u.name.to_ascii_uppercase()), v);
    }
    /// With the user go the memberships and permissions.
    pub fn remove_user(&mut self, name: &str) -> bool {
        for mut g in self.groups() {
            if g.members.iter().any(|m| m.eq_ignore_ascii_case(name)) {
                g.members.retain(|m| !m.eq_ignore_ascii_case(name));
                self.set_group(&g);
            }
        }
        self.forget(name);
        self.0.remove(&alloc::format!("user {name}"))
    }
    fn forget(&mut self, who: &str) {
        for mut a in self.acls() {
            if a.entries.iter().any(|e| e.0.eq_ignore_ascii_case(who)) {
                a.entries.retain(|e| !e.0.eq_ignore_ascii_case(who));
                self.set_acl(&a);
            }
        }
    }

    pub fn groups(&self) -> Vec<GroupDef> {
        self.0
            .sections
            .iter()
            .filter_map(|(n, v)| {
                let name = named(n, "group")?.to_string();
                Some(GroupDef { name, comment: get(v, "comment").into(), members: get(v, "members").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() })
            })
            .collect()
    }
    pub fn group(&self, name: &str) -> Option<GroupDef> {
        self.groups().into_iter().find(|g| g.name.eq_ignore_ascii_case(name))
    }
    pub fn set_group(&mut self, g: &GroupDef) {
        self.0.put(&alloc::format!("group {}", g.name.to_ascii_uppercase()), pairs(&[("comment", line(&g.comment)), ("members", g.members.join(","))]));
    }
    pub fn remove_group(&mut self, name: &str) -> bool {
        self.forget(&alloc::format!("*{name}"));
        self.0.remove(&alloc::format!("group {name}"))
    }

    pub fn acls(&self) -> Vec<Acl> {
        self.0.sections.iter().filter_map(|(n, v)| named(n, "access").map(|r| Acl { resource: r.to_string(), entries: v.to_vec() })).collect()
    }
    pub fn acl(&self, resource: &str) -> Option<Acl> {
        self.acls().into_iter().find(|a| trimmed(&a.resource).eq_ignore_ascii_case(trimmed(resource)))
    }
    pub fn set_acl(&mut self, a: &Acl) {
        self.remove_acl(&a.resource);
        self.0.put(&alloc::format!("access {}", a.resource.to_ascii_uppercase()), a.entries.iter().map(|(n, p)| (n.to_ascii_uppercase(), p.clone())).collect());
    }
    pub fn remove_acl(&mut self, resource: &str) -> bool {
        let Some(a) = self.acl(resource) else { return false };
        self.0.remove(&alloc::format!("access {}", a.resource))
    }
    /// The profile that counts for a resource: its own, else the nearest
    /// one of a directory above it, else its drive's.
    pub fn nearest(&self, resource: &str) -> Option<Acl> {
        let mut r = trimmed(resource);
        loop {
            if let Some(a) = self.acl(r) {
                return Some(a);
            }
            r = trimmed(&r[..r.rfind('\\')?]);
        }
    }

    /// What `user` (empty: a guest) may do with a resource: what is said
    /// of the user, else the most of what is said of the user's groups.
    /// Administrators may do everything; nobody else may do what no
    /// profile grants.
    pub fn access(&self, user: &str, resource: &str) -> Access {
        let account = self.user(user);
        if account.as_ref().is_some_and(|u| u.admin) {
            return Access::Full;
        }
        let Some(a) = self.nearest(resource) else { return Access::None };
        if account.is_some() {
            if let Some(e) = a.entries.iter().find(|e| e.0.eq_ignore_ascii_case(user)) {
                return rights(&e.1);
            }
        }
        let groups = self.groups();
        let member = |g: &str| match g {
            _ if g.eq_ignore_ascii_case("USERS") => account.is_some(),
            _ if g.eq_ignore_ascii_case("GUESTS") => account.is_none(),
            _ => account.is_some() && groups.iter().any(|x| x.name.eq_ignore_ascii_case(g) && x.members.iter().any(|m| m.eq_ignore_ascii_case(user))),
        };
        a.entries.iter().filter(|e| e.0.strip_prefix('*').is_some_and(member)).map(|e| rights(&e.1)).max().unwrap_or(Access::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_and_uses() {
        let mut s = Shares(File::default());
        let d = ShareDef { name: "DATA".into(), resource: "C:\\My Data".into(), printer: false, remark: "what = it is".into(), max_uses: Some(3), auto: true };
        s.set(&d);
        s.set(&ShareDef { name: "LASER".into(), printer: true, max_uses: None, auto: false, remark: "a\r\n[x]".into(), ..d.clone() });
        let mut t = Shares(File::parse(&s.0.text("shares")));
        assert_eq!(t.get("data"), Some(ShareDef { name: "data".into(), ..d }));
        assert_eq!((t.all().len(), t.all()[1].printer, t.all()[1].max_uses, t.all()[1].remark.as_str()), (2, true, None, "a[x]"));
        assert!(t.remove("Laser") && !t.remove("Laser"));
        let mut u = Uses(File::default());
        let c = Saved { local: "X:".into(), remote: "\\\\S\\D".into(), auto: true, prompt: false, user: "".into() };
        u.set(&c);
        assert_eq!(Uses(File::parse(&u.0.text(""))).all(), [c]);
        assert!(share_name_ok("DATA$") && !share_name_ok("A B") && !share_name_ok("TOO_LONG_NAMES") && !share_name_ok("IPC$") && !account_name_ok("a]"));
    }

    #[test]
    fn access() {
        let mut a = Accounts::default();
        let u = |name: &str, admin| UserDef { name: name.into(), comment: "".into(), hash: Some([0xab; 16]), admin, logon: true };
        for (n, x) in [("ADMIN", true), ("ANN", false), ("BOB", false)] {
            a.set_user(&u(n, x));
        }
        a.set_group(&GroupDef { name: "STAFF".into(), comment: "".into(), members: alloc::vec!["ANN".into()] });
        assert_eq!(a.user("ann"), Some(u("ANN", false)));
        // No profile: administrators only.
        assert_eq!((a.access("admin", "C:\\D"), a.access("ANN", "C:\\D"), a.access("", "C:\\D")), (Access::Full, Access::None, Access::None));
        a.set_acl(&Acl::basic("C:\\D", READ));
        assert_eq!((a.access("ANN", "c:\\d"), a.access("", "C:\\D\\E\\F")), (Access::Read, Access::Read));
        assert_eq!(a.access("ANN", "C:\\DOG"), Access::None);
        assert_eq!(a.acl("C:\\D\\").unwrap().is_basic(), Some(READ));
        a.set_acl(&Acl { resource: "C:\\D\\E".into(), entries: alloc::vec![("*STAFF".into(), CHANGE.into()), ("*USERS".into(), READ.into()), ("BOB".into(), "N".into())] });
        assert_eq!((a.access("ANN", "C:\\D\\E\\F"), a.access("BOB", "C:\\D\\E"), a.access("", "C:\\D\\E")), (Access::Full, Access::None, Access::None));
        // A drive's profile is for all of it.
        a.set_acl(&Acl::basic("D:\\", CHANGE));
        assert_eq!((a.access("BOB", "D:\\X\\Y"), a.access("BOB", "D:\\")), (Access::Full, Access::Full));
        a = Accounts(File::parse(&a.0.text("")));
        a.remove_user("ann");
        assert_eq!(a.access("ANN", "C:\\D\\E"), Access::None);
        assert!(a.group("STAFF").unwrap().members.is_empty());
        a.remove_group("staff");
        assert_eq!(a.acl("C:\\D\\E").unwrap().entries.len(), 2);
        assert_eq!((perms("dxwr").as_deref(), perms("N").as_deref(), perms("RN"), perms("")), (Some("RWXD"), Some("N"), None, None));
    }
}
