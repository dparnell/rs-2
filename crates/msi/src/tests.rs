use super::*;

fn jdk() -> Option<Vec<u8>> {
    std::env::var("MSI_TEST").ok().map(|p| std::fs::read(p).unwrap())
}

#[test]
fn open_real_package() {
    let Some(b) = jdk() else { return };
    let db = Database::open(&b).unwrap();
    eprintln!("codepage {} tables {} streams {:?} storages {:?}", db.codepage, db.tables.len(), db.streams.keys().collect::<Vec<_>>(), db.storages.keys().collect::<Vec<_>>());
    eprintln!("summary {:?}", db.summary);
    let p: Vec<_> = db.rows("Property").map(|r| (r.s("Property").to_string(), r.s("Value").to_string())).collect();
    eprintln!("{} properties, first {:?}", p.len(), &p[..5.min(p.len())]);
    assert!(db.rows("InstallExecuteSequence").any(|r| r.s("Action") == "InstallFiles"));
    let bin = db.rows("Binary").find(|r| r.s("Name") == "installerdll").unwrap();
    assert_eq!(&db.stream(bin.get("Data")).unwrap()[..2], b"MZ");
    // Save and read back: same tables and rows.
    let again = Database::open(&db.save()).unwrap();
    for (n, t) in &db.tables {
        if n.starts_with('_') {
            continue;
        }
        let u = again.tables.get(n).unwrap_or_else(|| panic!("table {n} lost"));
        assert_eq!(t.rows, u.rows, "table {n}");
    }
    assert_eq!(again.summary.str(summary::PID_REVNUMBER), db.summary.str(summary::PID_REVNUMBER));
}

#[test]
fn sql() {
    let mut db = Database::default();
    let q = |db: &mut Database, s: &str, p: &[Value]| {
        let mut v = View::open(db, s).unwrap_or_else(|e| panic!("{s}: {e}"));
        v.execute(db, p).unwrap();
        let mut out = Vec::new();
        while let Ok(r) = v.fetch(db) {
            out.push(r.fields[1..].iter().map(|f| f.to_text()).collect::<Vec<_>>().join("|"));
        }
        out
    };
    q(&mut db, "CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` LONGCHAR NOT NULL LOCALIZABLE PRIMARY KEY `Property`)", &[]);
    q(&mut db, "CREATE TABLE T (A SHORT NOT NULL, B CHAR(10), C LONG PRIMARY KEY A)", &[]);
    q(&mut db, "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductName', 'Thing')", &[]);
    q(&mut db, "INSERT INTO Property (Property, Value) VALUES (?, ?)", &[Value::Str("X".into()), Value::Str("1".into())]);
    for i in 0..5 {
        q(&mut db, "INSERT INTO T (A, B, C) VALUES (?, 'b', ?) TEMPORARY", &[Value::Int(i), Value::Int(i * 100)]);
    }
    assert_eq!(q(&mut db, "SELECT Value FROM Property WHERE Property = 'ProductName'", &[]), ["Thing"]);
    assert_eq!(q(&mut db, "SELECT `Value` FROM `Property` WHERE `Property` = ?", &[Value::Str("X".into())]), ["1"]);
    assert_eq!(q(&mut db, "SELECT A, C FROM T WHERE A > 1 AND (C < 400 OR A = 4) ORDER BY C", &[]), ["2|200", "3|300", "4|400"]);
    q(&mut db, "UPDATE T SET B = 'z' WHERE A = ?", &[Value::Int(3)]);
    q(&mut db, "DELETE FROM T WHERE B = 'b' AND A <> 0", &[]);
    assert_eq!(q(&mut db, "SELECT * FROM T", &[]), ["0|b|0", "3|z|300"]);
    assert_eq!(q(&mut db, "SELECT T.A, Property.Value FROM T, Property WHERE T.B = 'z' AND Property.Property = 'X'", &[]), ["3|1"]);
    assert_eq!(q(&mut db, "SELECT Name FROM _Tables ORDER BY Name", &[]), ["Property", "T"]);
    assert_eq!(q(&mut db, "SELECT A FROM T WHERE B IS NULL", &[]).len(), 0);
    assert!(View::open(&db, "SELECT FROM").is_err());
}

struct E(std::collections::HashMap<&'static str, &'static str>);
impl cond::Env for E {
    fn property(&self, n: &str) -> Option<String> {
        self.0.get(n).map(|s| s.to_string())
    }
    fn environment(&self, n: &str) -> Option<String> {
        (n == "PATH").then(|| "C:\\OS2".into())
    }
    fn feature_action(&self, n: &str) -> Option<i32> {
        (n == "ToolsFeature").then_some(3)
    }
    fn feature_installed(&self, _: &str) -> Option<i32> {
        Some(-1)
    }
    fn component_action(&self, _: &str) -> Option<i32> {
        None
    }
    fn component_installed(&self, _: &str) -> Option<i32> {
        None
    }
}
impl format::Lookup for E {
    fn property(&self, n: &str) -> Option<String> {
        self.0.get(n).map(|s| s.to_string())
    }
    fn environment(&self, n: &str) -> Option<String> {
        (n == "PATH").then(|| "C:\\OS2".into())
    }
    fn file(&self, k: &str, _: bool) -> Option<String> {
        Some(format!("C:\\X\\{k}"))
    }
    fn component(&self, _: &str) -> Option<String> {
        None
    }
}

#[test]
fn conditions_and_format() {
    use cond::{evaluate, Cond};
    let e = E([("VersionNT", "501"), ("Installed", ""), ("REMOVE", "ALL"), ("UILevel", "2"), ("WRAPPER", "1"), ("A", "abc"), ("INSTALLDIR", "C:\\Java\\jdk\\"), ("P", "Q"), ("Q", "deep")].into_iter().collect());
    assert_eq!(evaluate(&e, "VersionNT >= 500"), Cond::True);
    assert_eq!(evaluate(&e, "VersionNT = 400"), Cond::False);
    assert_eq!(evaluate(&e, "NOT Installed"), Cond::True);
    assert_eq!(evaluate(&e, "REMOVE=\"ALL\" And MSIMSTREMOVE<>\"1\""), Cond::True);
    assert_eq!(evaluate(&e, "UILevel=2 And Not Installed And WRAPPER=1"), Cond::True);
    assert_eq!(evaluate(&e, "(&ToolsFeature=3 Or &SourceFeature=3)"), Cond::True);
    assert_eq!(evaluate(&e, "Not CCP_SUCCESS And CCP_TEST"), Cond::False);
    assert_eq!(evaluate(&e, "A ~= \"ABC\" AND A >< \"b\" AND A << \"a\" AND A >> \"c\""), Cond::True);
    assert_eq!(evaluate(&e, "%PATH"), Cond::True);
    assert_eq!(evaluate(&e, ""), Cond::None);
    assert_eq!(evaluate(&e, "A = "), Cond::Error);
    let f = |s| format::format(&e, None, s);
    assert_eq!(f("[INSTALLDIR]README.html"), "C:\\Java\\jdk\\README.html");
    assert_eq!(f("\"[INSTALLDIR]\\jre\\bin\\javaw.exe\" -Xshare:dump"), "\"C:\\Java\\jdk\\\\jre\\bin\\javaw.exe\" -Xshare:dump");
    assert_eq!(f("[[P]]"), "deep");
    assert_eq!(f("[\\[]x[\\]]"), "[x]");
    assert_eq!(f("a{ [NOPE]x}b{[A]}"), "ababc");
    assert_eq!(f("[#jre.exe] [%PATH]"), "C:\\X\\jre.exe C:\\OS2");
    let mut r = Record::new(2);
    r.fields[0] = Value::Str("Error [1]: [2]".into());
    r.fields[1] = Value::Int(1603);
    r.fields[2] = Value::Str("bad".into());
    assert_eq!(format::format_record(&e, &r), "Error 1603: bad");
}

/// A host over a directory: C:\x\y is OUT/C/x/y.
struct TestHost {
    out: std::path::PathBuf,
    src: std::path::PathBuf,
    files: Vec<std::fs::File>,
    reg: std::collections::BTreeMap<(u32, String, String), host::RegVal>,
    log: Vec<String>,
    messages: usize,
}

impl TestHost {
    fn path(&self, p: &str) -> std::path::PathBuf {
        // The package's folder is S:\.
        if let Some(r) = p.strip_prefix("S:\\") {
            return self.src.join(r.replace('\\', "/"));
        }
        let (drive, rest) = p.split_once(":\\").unwrap_or(("C", p));
        self.out.join(drive).join(rest.replace('\\', "/"))
    }
}

impl host::Host for TestHost {
    fn log(&mut self, line: &str) {
        self.log.push(line.to_string());
    }
    fn message(&mut self, kind: u32, rec: &Record) -> i32 {
        self.messages += 1;
        if kind & 0xFF00_0000 == host::MSG_ERROR {
            self.log.push(format!("ERROR MESSAGE: {}", rec.get(0).to_text()));
        }
        1
    }
    fn environment(&self, n: &str) -> Option<String> {
        (n == "PATH").then(|| "C:\\OS2".into())
    }
    fn open_read(&mut self, path: &str) -> Option<Box<dyn cab::Source>> {
        struct F(std::fs::File);
        impl cab::Source for F {
            fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
                use std::io::{Read, Seek, SeekFrom};
                self.0.seek(SeekFrom::Start(off)).is_ok() && self.0.read_exact(buf).is_ok()
            }
        }
        std::fs::File::open(self.path(path)).ok().map(|f| Box::new(F(f)) as Box<dyn cab::Source>)
    }
    fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(path)).ok()
    }
    fn create_file(&mut self, path: &str) -> Option<host::FileId> {
        let f = std::fs::File::create(self.path(path)).ok()?;
        self.files.push(f);
        Some(self.files.len() as u32 - 1)
    }
    fn write_file(&mut self, f: host::FileId, data: &[u8]) -> bool {
        use std::io::Write;
        self.files[f as usize].write_all(data).is_ok()
    }
    fn close_file(&mut self, _: host::FileId, _: u16, _: u16, _: u32) {}
    fn copy_file(&mut self, from: &str, to: &str) -> bool {
        std::fs::copy(self.path(from), self.path(to)).is_ok()
    }
    fn create_dir(&mut self, path: &str) -> bool {
        std::fs::create_dir_all(self.path(path)).is_ok()
    }
    fn delete_file(&mut self, path: &str) -> bool {
        std::fs::remove_file(self.path(path)).is_ok()
    }
    fn remove_dir(&mut self, path: &str) -> bool {
        std::fs::remove_dir(self.path(path)).is_ok()
    }
    fn exists(&mut self, path: &str) -> bool {
        self.path(path).exists()
    }
    fn file_version(&mut self, _: &str) -> Option<u64> {
        None
    }
    fn reg_get(&mut self, root: u32, key: &str, name: &str) -> Option<host::RegVal> {
        self.reg.get(&(root, key.to_lowercase(), name.to_lowercase())).cloned()
    }
    fn reg_enum(&mut self, root: u32, key: &str, subkeys: bool) -> Vec<String> {
        let k = key.to_lowercase();
        let mut v: Vec<String> = Vec::new();
        for (r, kk, n) in self.reg.keys() {
            if *r != root {
                continue;
            }
            if !subkeys && *kk == k && !n.is_empty() {
                v.push(n.clone());
            }
            if subkeys {
                if let Some(rest) = kk.strip_prefix(&format!("{}\\", k)) {
                    let s = rest.split('\\').next().unwrap().to_string();
                    if !v.contains(&s) {
                        v.push(s);
                    }
                }
            }
        }
        v
    }
    fn reg_set(&mut self, root: u32, key: &str, name: &str, val: Option<&host::RegVal>) -> bool {
        self.reg.insert((root, key.to_lowercase(), name.to_lowercase()), val.cloned().unwrap_or(host::RegVal::Sz(String::new())));
        true
    }
    fn reg_delete_value(&mut self, root: u32, key: &str, name: &str) -> bool {
        self.reg.remove(&(root, key.to_lowercase(), name.to_lowercase())).is_some()
    }
    fn reg_delete_key(&mut self, root: u32, key: &str) -> bool {
        let k = key.to_lowercase();
        self.reg.retain(|(r, kk, _), _| !(*r == root && (*kk == k || kk.starts_with(&format!("{}\\", k)))));
        true
    }
    fn ini_write(&mut self, _: &str, _: &str, _: &str, _: Option<&str>) -> bool {
        true
    }
    fn set_environment(&mut self, _: &str, _: Option<&str>, _: bool) -> bool {
        true
    }
    fn shortcut(&mut self, _: &str, _: &str, _: &str, _: &str, _: &str, _: Option<(&str, i32)>) -> bool {
        true
    }
    fn self_register(&mut self, _: &str, _: bool) -> bool {
        true
    }
}

/// MSI_SRC=folder with the JDK's package and cabinets: install it into a
/// temporary folder, custom actions answered with success.
#[test]
fn install_jdk_package() {
    let Ok(src) = std::env::var("MSI_SRC") else { return };
    let out = std::env::temp_dir().join(format!("msitest-{}", std::process::id()));
    let mut h = TestHost { out: out.clone(), src: src.clone().into(), files: Vec::new(), reg: Default::default(), log: Vec::new(), messages: 0 };
    let pkg = std::fs::read(format!("{}/jdk1.8.0_191.msi", src)).unwrap();
    let db = Database::open(&pkg).unwrap();
    let sys: Vec<(String, String)> = [
        ("VersionNT", "501"),
        ("WindowsBuild", "2600"),
        ("ProgramFilesFolder", "C:\\Program Files\\"),
        ("WindowsFolder", "C:\\WINDOWS\\"),
        ("SystemFolder", "C:\\WINDOWS\\system32\\"),
        ("TempFolder", "C:\\TEMP\\"),
        ("PhysicalMemory", "512"),
        ("Privileged", "1"),
        ("AdminUser", "1"),
        ("ROOTDRIVE", "C:\\"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let mut se = Session::new(db, "S:\\jdk1.8.0_191.msi", &sys, &[("INSTALLDIR".into(), "E:\\JDK\\".into())]);
    se.ui_level = 2;
    se.start_action("INSTALL");
    let mut customs = Vec::new();
    let mut step = se.run(&mut h, 0);
    let result = loop {
        match step {
            Step::Done(r) => break r,
            Step::Custom(c) => {
                customs.push(format!("{} type {} target {:?} data {:?}", c.action, c.ty, c.target, se.get("CustomActionData")));
                se.resume(&mut h, 0);
            }
            Step::Dialog(d) => {
                customs.push(format!("dialog {}", d));
                se.resume(&mut h, 0);
            }
        }
        step = se.run(&mut h, 0);
    };
    for l in &h.log {
        if l.contains("ERROR") || l.starts_with("Feature") || l.starts_with("Installing") || l.contains("unknown action") {
            eprintln!("{l}");
        }
    }
    for c in &customs {
        eprintln!("custom: {c}");
    }
    eprintln!("{} messages, registry: {:?}", h.messages, h.reg.keys().filter(|k| k.1.contains("javasoft")).collect::<Vec<_>>());
    assert_eq!(result, 0);
    let tools = out.join("E/JDK/tools.zip");
    assert_eq!(std::fs::metadata(&tools).unwrap().len(), 265090803);
    std::fs::remove_dir_all(&out).ok();
}
