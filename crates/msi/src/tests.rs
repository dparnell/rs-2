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

/// Joins: the rows of the cross product where the condition holds, in its
/// order, and quickly enough for a package of tens of thousands of files.
#[test]
fn joins() {
    let mut db = Database::default();
    let col = |n: &str, ty| crate::db::Column { name: n.into(), ty };
    let s = |v: String| Value::Str(v);
    let mut add = |n: &str, cols: Vec<crate::db::Column>, rows: Vec<Vec<Value>>| {
        db.tables.insert(n.into(), crate::db::Table { cols, rows, temporary: false, hold: 0 });
    };
    use crate::db::{T_KEY, T_STRING};
    let n = 20_000;
    add("Comp", vec![col("Comp", T_STRING | T_KEY | 38), col("Dir", T_STRING | 38)], (0..n / 4).map(|i| vec![s(format!("c{i}")), s(format!("d{}", i % 7))]).collect());
    add("File", vec![col("File", T_STRING | T_KEY | 38), col("Comp_", T_STRING | 38), col("Size", 4)], (0..n).map(|i| vec![s(format!("f{i}")), s(format!("c{}", i / 4)), Value::Int(i)]).collect());
    add("Pick", vec![col("File_", T_STRING | T_KEY | 38), col("P", 2)], vec![vec![s("f9".into()), Value::Int(1)], vec![s("f17".into()), Value::Int(17)], vec![s("none".into()), Value::Int(3)], vec![Value::Null, Value::Int(4)]]);
    let q = |db: &mut Database, s: &str, p: &[Value]| {
        let mut v = View::open(db, s).unwrap_or_else(|e| panic!("{s}: {e}"));
        v.execute(db, p).unwrap();
        let mut out = Vec::new();
        while let Ok(r) = v.fetch(db) {
            out.push(r.fields[1..].iter().map(|f| f.to_text()).collect::<Vec<_>>().join("|"));
        }
        out
    };
    let j = "SELECT `Pick`.`File_`, `Comp`.`Dir`, `File`.`Size` FROM `Pick`, `File`, `Comp` WHERE `Pick`.`File_` = `File`.`File` AND `File`.`Comp_` = `Comp`.`Comp`";
    assert_eq!(q(&mut db, j, &[]), ["f9|d2|9", "f17|d4|17"]);
    assert_eq!(q(&mut db, &format!("{j} AND `P` = ?"), &[Value::Int(17)]), ["f17|d4|17"]);
    // The big table first, an integer against an integer, and one or the
    // other.
    assert_eq!(q(&mut db, "SELECT `File` FROM `File`, `Pick` WHERE `Size` = `P`", &[]), ["f1", "f3", "f4", "f17"]);
    assert_eq!(q(&mut db, "SELECT `P`, `File` FROM `Pick`, `File` WHERE (`Size` = `P` OR `Size` = 2) AND `P` < 4", &[]), ["1|f1", "1|f2", "3|f2", "3|f3"]);
    assert_eq!(q(&mut db, "SELECT `P` FROM `Pick` WHERE `File_` IS NULL", &[]), ["4"]);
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
    /// The "shortcut" is a text file: target, then description.
    fn shortcut(&mut self, path: &str, target: &str, _: &str, _: &str, desc: &str, _: Option<(&str, i32)>) -> bool {
        std::fs::write(self.path(path), format!("{target}\n{desc}")).is_ok()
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

/// A package made here (SQL) with a Start menu and a desktop shortcut:
/// CreateShortcuts makes them, RemoveShortcuts (REMOVE=ALL) takes them
/// away. MSI_SHORTCUT_OUT=file also saves the package (for MSIEXEC).
#[test]
fn shortcuts_install_and_remove() {
    let mut db = Database::default();
    let sql = |db: &mut Database, s: &str| {
        let mut v = View::open(db, s).unwrap_or_else(|e| panic!("{s}: {e}"));
        v.execute(db, &[]).unwrap_or_else(|e| panic!("{s}: {e}"));
    };
    for s in [
        "CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` CHAR(0) NOT NULL PRIMARY KEY `Property`)",
        "CREATE TABLE `Directory` (`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` CHAR(255) NOT NULL PRIMARY KEY `Directory`)",
        "CREATE TABLE `Component` (`Component` CHAR(72) NOT NULL, `ComponentId` CHAR(38), `Directory_` CHAR(72) NOT NULL, `Attributes` SHORT NOT NULL, `Condition` CHAR(255), `KeyPath` CHAR(72) PRIMARY KEY `Component`)",
        "CREATE TABLE `Feature` (`Feature` CHAR(38) NOT NULL, `Feature_Parent` CHAR(38), `Title` CHAR(64), `Description` CHAR(255), `Display` SHORT, `Level` SHORT NOT NULL, `Directory_` CHAR(72), `Attributes` SHORT NOT NULL PRIMARY KEY `Feature`)",
        "CREATE TABLE `FeatureComponents` (`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL PRIMARY KEY `Feature_`, `Component_`)",
        "CREATE TABLE `Shortcut` (`Shortcut` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, `Name` CHAR(128) NOT NULL, `Component_` CHAR(72) NOT NULL, `Target` CHAR(72) NOT NULL, `Arguments` CHAR(255), `Description` CHAR(255), `Hotkey` SHORT, `Icon_` CHAR(72), `IconIndex` SHORT, `ShowCmd` SHORT, `WkDir` CHAR(72) PRIMARY KEY `Shortcut`)",
        "CREATE TABLE `InstallExecuteSequence` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)",
        "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductCode', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F40}')",
        "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductName', 'rs2 Shortcut Test')",
        "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductVersion', '1.0.0')",
        "INSERT INTO `Property` (`Property`, `Value`) VALUES ('Manufacturer', 'rs2')",
        "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductLanguage', '1033')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('TARGETDIR', '', 'SourceDir')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('ProgramFilesFolder', 'TARGETDIR', '.')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('INSTALLDIR', 'ProgramFilesFolder', 'SCTEST|Shortcut Test')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('ProgramMenuFolder', 'TARGETDIR', '.')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('MenuDir', 'ProgramMenuFolder', 'SCMENU|Shortcut Test')",
        "INSERT INTO `Directory` (`Directory`, `Directory_Parent`, `DefaultDir`) VALUES ('DesktopFolder', 'TARGETDIR', '.')",
        "INSERT INTO `Component` (`Component`, `ComponentId`, `Directory_`, `Attributes`, `Condition`, `KeyPath`) VALUES ('Main', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F41}', 'INSTALLDIR', 0, '', '')",
        "INSERT INTO `Feature` (`Feature`, `Feature_Parent`, `Title`, `Description`, `Display`, `Level`, `Directory_`, `Attributes`) VALUES ('Main', '', 'Main', '', 1, 1, 'INSTALLDIR', 0)",
        "INSERT INTO `FeatureComponents` (`Feature_`, `Component_`) VALUES ('Main', 'Main')",
        "INSERT INTO `Shortcut` (`Shortcut`, `Directory_`, `Name`, `Component_`, `Target`, `Arguments`, `Description`, `Hotkey`, `Icon_`, `IconIndex`, `ShowCmd`, `WkDir`) VALUES ('Menu', 'MenuDir', 'GUI32|GUI32 Test', 'Main', '[WindowsVolume]RS2\\GUI32.EXE', '', 'GUI32 from an MSI', 0, '', 0, 1, '')",
        "INSERT INTO `Shortcut` (`Shortcut`, `Directory_`, `Name`, `Component_`, `Target`, `Arguments`, `Description`, `Hotkey`, `Icon_`, `IconIndex`, `ShowCmd`, `WkDir`) VALUES ('Desk', 'DesktopFolder', 'RS2|RS2 Folder', 'Main', '[WindowsVolume]RS2', '', '', 0, '', 0, 1, 'INSTALLDIR')",
    ] {
        sql(&mut db, s);
    }
    for (a, n) in [
        ("CostInitialize", 800),
        ("FileCost", 900),
        ("CostFinalize", 1000),
        ("InstallValidate", 1400),
        ("InstallInitialize", 1500),
        ("ProcessComponents", 1600),
        ("RemoveShortcuts", 3200),
        ("RemoveFolders", 3600),
        ("CreateFolders", 3700),
        ("CreateShortcuts", 4500),
        ("RegisterProduct", 6100),
        ("PublishFeatures", 6300),
        ("PublishProduct", 6400),
        ("InstallFinalize", 6600),
    ] {
        sql(&mut db, &format!("INSERT INTO `InstallExecuteSequence` (`Action`, `Condition`, `Sequence`) VALUES ('{a}', '', {n})"));
    }
    db.summary.props.insert(summary::PID_TEMPLATE, summary::Prop::Str("Intel;1033".into()));
    db.summary.props.insert(summary::PID_REVNUMBER, summary::Prop::Str("{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F42}".into()));
    db.summary.props.insert(summary::PID_PAGECOUNT, summary::Prop::I4(200));
    db.summary.props.insert(summary::PID_WORDCOUNT, summary::Prop::I4(2));
    let bytes = db.save();
    if let Ok(p) = std::env::var("MSI_SHORTCUT_OUT") {
        std::fs::write(p, &bytes).unwrap();
    }
    let out = std::env::temp_dir().join(format!("msisc-{}", std::process::id()));
    let mut h = TestHost { out: out.clone(), src: out.join("S"), files: Vec::new(), reg: Default::default(), log: Vec::new(), messages: 0 };
    let sys: Vec<(String, String)> = [
        ("VersionNT", "501"),
        ("ProgramFilesFolder", "C:\\Program Files\\"),
        ("ProgramMenuFolder", "C:\\DESKTOP\\Start Menu\\Programs\\"),
        ("DesktopFolder", "C:\\DESKTOP\\"),
        ("WindowsFolder", "C:\\WIN32\\"),
        ("WindowsVolume", "C:\\"),
        ("ROOTDRIVE", "C:\\"),
        ("Privileged", "1"),
        ("AdminUser", "1"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let run = |h: &mut TestHost, props: &[(String, String)]| {
        let mut se = Session::new(Database::open(&bytes).unwrap(), "S:\\sc.msi", &sys, props);
        se.ui_level = 2;
        se.start_action("INSTALL");
        let mut step = se.run(h, 0);
        loop {
            match step {
                Step::Done(r) => break r,
                _ => {
                    se.resume(h, 0);
                }
            }
            step = se.run(h, 0);
        }
    };
    assert_eq!(run(&mut h, &[]), 0);
    let menu = out.join("C/DESKTOP/Start Menu/Programs/Shortcut Test/GUI32 Test.lnk");
    let desk = out.join("C/DESKTOP/RS2 Folder.lnk");
    let l = shlink_parse(&std::fs::read(&menu).unwrap_or_else(|_| panic!("no {menu:?}; log {:?}", h.log)));
    assert_eq!(l.0, "C:\\RS2\\GUI32.EXE");
    assert_eq!(l.1, "GUI32 from an MSI");
    assert!(desk.exists());
    assert_eq!(run(&mut h, &[("REMOVE".into(), "ALL".into())]), 0);
    assert!(!menu.exists() && !desk.exists(), "log {:?}", h.log);
    assert!(!menu.parent().unwrap().exists());
    std::fs::remove_dir_all(&out).ok();
}

fn shlink_parse(b: &[u8]) -> (String, String) {
    let s = String::from_utf8_lossy(b).to_string();
    let (a, b) = s.split_once('\n').unwrap_or((&s, ""));
    (a.to_string(), b.to_string())
}

#[test]
fn font_full_names() {
    // A Mac's copies of Windows fonts, when there are any.
    for (file, want) in [("Tahoma.ttf", "Tahoma"), ("Tahoma Bold.ttf", "Tahoma Bold")] {
        let Ok(d) = std::fs::read(format!("/System/Library/Fonts/Supplemental/{}", file)) else { continue };
        assert_eq!(crate::actions::font_full_name(&d).as_deref(), Some(want));
    }
    assert_eq!(crate::actions::font_full_name(b"not a font"), None);
}

/// A cabinet of one folder, not compressed.
fn stored_cab(files: &[(&str, &[u8])]) -> Vec<u8> {
    let data: Vec<u8> = files.iter().flat_map(|f| f.1.iter().copied()).collect();
    let blocks: Vec<&[u8]> = data.chunks(0x8000).collect();
    let first_file = 36 + 8;
    let first_data = first_file + files.iter().map(|f| 16 + f.0.len() + 1).sum::<usize>();
    let size = first_data + blocks.iter().map(|b| 8 + b.len()).sum::<usize>();
    let mut c = b"MSCF".to_vec();
    for v in [0, size as u32, 0, first_file as u32, 0] {
        c.extend_from_slice(&v.to_le_bytes());
    }
    c.extend_from_slice(&[3, 1]); // version 1.3
    for v in [1, files.len() as u16, 0, 0, 0] {
        c.extend_from_slice(&v.to_le_bytes());
    }
    c.extend_from_slice(&(first_data as u32).to_le_bytes());
    c.extend_from_slice(&(blocks.len() as u16).to_le_bytes());
    c.extend_from_slice(&0u16.to_le_bytes()); // no compression
    let mut at = 0u32;
    for (n, d) in files {
        c.extend_from_slice(&(d.len() as u32).to_le_bytes());
        c.extend_from_slice(&at.to_le_bytes());
        at += d.len() as u32;
        // The folder, the date (2026-12-29), the time, the attributes.
        for v in [0u16, 46 << 9 | 12 << 5 | 29, 12 << 11, 0x20] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        c.extend_from_slice(n.as_bytes());
        c.push(0);
    }
    for b in blocks {
        c.extend_from_slice(&0u32.to_le_bytes()); // no checksum
        c.extend_from_slice(&(b.len() as u16).to_le_bytes());
        c.extend_from_slice(&(b.len() as u16).to_le_bytes());
        c.extend_from_slice(b);
    }
    c
}

/// A package for x64 made here: one feature with a 64-bit component (a
/// file from a cabinet in the package, a registry value, a Start menu
/// shortcut) and a 32-bit one (a file, the same registry value).
///
/// MSI_X64_OUT=T64.MSI saves the package; MSI_X64_FILE=X.EXE is the
/// program it installs as "C:\Program Files\Maker\T64\T64.EXE" (else a text).
#[test]
fn x64_package() {
    let prog = std::env::var("MSI_X64_FILE").map(|p| std::fs::read(p).unwrap()).unwrap_or_else(|_| b"not a program\r\n".repeat(5000));
    let note = b"The 32-bit component's file.\r\n";
    let mut db = Database::default();
    let sql = |db: &mut Database, s: &str| {
        let mut v = View::open(db, s).unwrap_or_else(|e| panic!("{s}: {e}"));
        v.execute(db, &[]).unwrap_or_else(|e| panic!("{s}: {e}"));
    };
    let table = |db: &mut Database, name: &str, cols: &str, key: &str, rows: &[&str]| {
        sql(db, &format!("CREATE TABLE `{name}` ({cols} PRIMARY KEY {key})"));
        let names: Vec<&str> = cols.split(", ").map(|c| c.split(' ').next().unwrap()).collect();
        for r in rows {
            sql(db, &format!("INSERT INTO `{name}` ({}) VALUES ({r})", names.join(", ")));
        }
    };
    table(&mut db, "Property", "`Property` CHAR(72) NOT NULL, `Value` CHAR(0) NOT NULL", "`Property`", &[
        "'ProductCode', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F64}'",
        "'ProductName', 'rs2 x64 Test'",
        "'ProductVersion', '1.2.3'",
        "'UpgradeCode', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F68}'",
        "'Manufacturer', 'rs2'",
        "'ProductLanguage', '1033'",
        "'ALLUSERS', '1'",
    ]);
    table(&mut db, "Upgrade", "`UpgradeCode` CHAR(38) NOT NULL, `VersionMin` CHAR(20), `VersionMax` CHAR(20), `Language` CHAR(255), `Attributes` LONG NOT NULL, `Remove` CHAR(255), `ActionProperty` CHAR(72) NOT NULL", "`UpgradeCode`, `VersionMin`, `VersionMax`, `Language`, `Attributes`", &["'{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F68}', '', '1.2.3', '', 513, '', 'OLDER'"]);
    table(&mut db, "Directory", "`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` CHAR(255) NOT NULL", "`Directory`", &[
        "'TARGETDIR', '', 'SourceDir'",
        "'ProgramFiles64Folder', 'TARGETDIR', '.'",
        "'MakerFolder', 'ProgramFiles64Folder', 'Maker'",
        "'INSTALLDIR', 'MakerFolder', 'T64'",
        "'ProgramFilesFolder', 'TARGETDIR', '.'",
        "'DIR32', 'ProgramFilesFolder', 'T64'",
        "'ProgramMenuFolder', 'TARGETDIR', '.'",
        "'MenuDir', 'ProgramMenuFolder', 'T64MENU|x64 Test'",
    ]);
    table(&mut db, "Component", "`Component` CHAR(72) NOT NULL, `ComponentId` CHAR(38), `Directory_` CHAR(72) NOT NULL, `Attributes` SHORT NOT NULL, `Condition` CHAR(255), `KeyPath` CHAR(72)", "`Component`", &[
        "'Main64', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F65}', 'INSTALLDIR', 256, 'VersionNT64', 'T64.EXE'",
        "'Main32', '{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F66}', 'DIR32', 0, '', 'NOTE.TXT'",
    ]);
    table(&mut db, "Feature", "`Feature` CHAR(38) NOT NULL, `Feature_Parent` CHAR(38), `Title` CHAR(64), `Description` CHAR(255), `Display` SHORT, `Level` SHORT NOT NULL, `Directory_` CHAR(72), `Attributes` SHORT NOT NULL", "`Feature`", &["'Main', '', 'Main', '', 1, 1, 'INSTALLDIR', 0"]);
    table(&mut db, "FeatureComponents", "`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL", "`Feature_`, `Component_`", &["'Main', 'Main64'", "'Main', 'Main32'"]);
    table(&mut db, "File", "`File` CHAR(72) NOT NULL, `Component_` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL, `FileSize` LONG NOT NULL, `Version` CHAR(72), `Language` CHAR(20), `Attributes` SHORT, `Sequence` SHORT NOT NULL", "`File`", &[
        &format!("'T64.EXE', 'Main64', 'T64.EXE', {}, '', '', 512, 1", prog.len()),
        &format!("'NOTE.TXT', 'Main32', 'NOTE.TXT', {}, '', '', 512, 2", note.len()),
    ]);
    table(&mut db, "Media", "`DiskId` SHORT NOT NULL, `LastSequence` SHORT NOT NULL, `DiskPrompt` CHAR(64), `Cabinet` CHAR(255), `VolumeLabel` CHAR(32), `Source` CHAR(72)", "`DiskId`", &["1, 2, '', '#t64.cab', '', ''"]);
    table(&mut db, "Registry", "`Registry` CHAR(72) NOT NULL, `Root` SHORT NOT NULL, `Key` CHAR(255) NOT NULL, `Name` CHAR(255), `Value` CHAR(0), `Component_` CHAR(72) NOT NULL", "`Registry`", &[
        "'R64', 2, 'SOFTWARE\\rs2\\T64', 'View', '64', 'Main64'",
        "'P64', 2, 'SOFTWARE\\rs2\\T64', 'Program', '[#T64.EXE]', 'Main64'",
        "'R32', 2, 'SOFTWARE\\rs2\\T64', 'View', '32', 'Main32'",
        "'P32', 2, 'SOFTWARE\\rs2\\T64', 'Folders', '[ProgramFilesFolder];[SystemFolder];[System64Folder]', 'Main32'",
    ]);
    table(
        &mut db,
        "Shortcut",
        "`Shortcut` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, `Name` CHAR(128) NOT NULL, `Component_` CHAR(72) NOT NULL, `Target` CHAR(72) NOT NULL, `Arguments` CHAR(255), `Description` CHAR(255), `Hotkey` SHORT, `Icon_` CHAR(72), `IconIndex` SHORT, `ShowCmd` SHORT, `WkDir` CHAR(72)",
        "`Shortcut`",
        &["'Menu', 'MenuDir', 'T64', 'Main64', '[#T64.EXE]', '', 'An x64 program', 0, '', 0, 1, 'INSTALLDIR'"],
    );
    let seq: Vec<String> = [
        ("FindRelatedProducts", 25),
        ("CostInitialize", 800),
        ("FileCost", 900),
        ("CostFinalize", 1000),
        ("InstallValidate", 1400),
        ("InstallInitialize", 1500),
        ("RemoveExistingProducts", 1550),
        ("ProcessComponents", 1600),
        ("RemoveRegistryValues", 2600),
        ("RemoveShortcuts", 3200),
        ("RemoveFiles", 3500),
        ("RemoveFolders", 3600),
        ("CreateFolders", 3700),
        ("InstallFiles", 4000),
        ("CreateShortcuts", 4500),
        ("WriteRegistryValues", 5000),
        ("RegisterProduct", 6100),
        ("PublishFeatures", 6300),
        ("PublishProduct", 6400),
        ("InstallFinalize", 6600),
    ]
    .iter()
    .map(|(a, n)| format!("'{a}', '', {n}"))
    .collect();
    table(&mut db, "InstallExecuteSequence", "`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT", "`Action`", &seq.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    db.streams.insert("t64.cab".into(), stored_cab(&[("T64.EXE", &prog), ("NOTE.TXT", note)]));
    db.summary.props.insert(summary::PID_TITLE, summary::Prop::Str("Installation Database".into()));
    db.summary.props.insert(summary::PID_TEMPLATE, summary::Prop::Str("x64;1033".into()));
    db.summary.props.insert(summary::PID_REVNUMBER, summary::Prop::Str("{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F67}".into()));
    db.summary.props.insert(summary::PID_PAGECOUNT, summary::Prop::I4(200));
    db.summary.props.insert(summary::PID_WORDCOUNT, summary::Prop::I4(2));
    let bytes = db.save();
    if let Ok(p) = std::env::var("MSI_X64_OUT") {
        std::fs::write(p, &bytes).unwrap();
    }
    assert_eq!(Database::open(&bytes).unwrap().summary.platform(), summary::Platform::X64);

    let out = std::env::temp_dir().join(format!("msi64-{}", std::process::id()));
    let mut h = TestHost { out: out.clone(), src: out.join("S"), files: Vec::new(), reg: Default::default(), log: Vec::new(), messages: 0 };
    let sys: Vec<(String, String)> = [
        ("VersionNT", "601"),
        ("VersionNT64", "601"),
        ("ProgramFiles64Folder", "C:\\Program Files\\"),
        ("ProgramFilesFolder", "C:\\Program Files (x86)\\"),
        ("SystemFolder", "C:\\WIN32\\SYSTEM32\\"),
        ("System64Folder", "C:\\WIN32\\SYSTEM32\\"),
        ("ProgramMenuFolder", "C:\\DESKTOP\\Start Menu\\Programs\\"),
        ("WindowsFolder", "C:\\WIN32\\"),
        ("ROOTDRIVE", "C:\\"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let run = |h: &mut TestHost, props: &[(String, String)]| {
        let mut se = Session::new(Database::open(&bytes).unwrap(), "S:\\T64.MSI", &sys, props);
        se.ui_level = 2;
        se.start_action("INSTALL");
        loop {
            match se.run(h, 0) {
                Step::Done(r) => break r,
                _ => se.resume(h, 0),
            };
        }
    };
    // An older version is registered: it is found and its registration goes.
    let old = "{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F60}";
    let code = "{5C7A0C11-2E2B-4C55-9B1E-0A5C1D2E3F68}";
    for (k, n, v) in [(format!("{}\\{old}", actions::PRODUCTS), "VersionString", "1.0.0"), (format!("{}\\{old}", actions::PRODUCTS), "UpgradeCode", code), (format!("{}\\{code}", actions::UPGRADE_CODES), old, "")] {
        h.reg.insert((host::HKLM, k.to_lowercase(), n.to_lowercase()), host::RegVal::Sz(v.into()));
    }
    assert_eq!(run(&mut h, &[]), 0, "log {:?}", h.log);
    let left: Vec<_> = h.reg.keys().filter(|k| k.1.contains(&old.to_lowercase()) || k.2.contains(&old.to_lowercase())).collect();
    assert!(left.is_empty(), "left of the old version: {left:?}");
    h.log.clear();
    let exe = out.join("C/Program Files/Maker/T64/T64.EXE");
    let txt = out.join("C/Program Files (x86)/T64/NOTE.TXT");
    let lnk = out.join("C/DESKTOP/Start Menu/Programs/x64 Test/T64.lnk");
    assert!(std::fs::read(&exe).unwrap() == prog);
    assert_eq!(std::fs::read(&txt).unwrap(), note);
    assert_eq!(shlink_parse(&std::fs::read(&lnk).unwrap()).0, "C:\\Program Files\\Maker\\T64\\T64.EXE");
    let val = |h: &TestHost, root: u32, n: &str| h.reg.get(&(root, "software\\rs2\\t64".into(), n.into())).map(|v| v.text());
    let (r64, r32) = (host::HKLM | host::VIEW64, host::HKLM | host::VIEW32);
    assert_eq!(val(&h, r64, "view").as_deref(), Some("64"));
    assert_eq!(val(&h, r64, "program").as_deref(), Some("C:\\Program Files\\Maker\\T64\\T64.EXE"));
    assert_eq!(val(&h, r32, "view").as_deref(), Some("32"));
    // Add/Remove Programs: an x64 package's entry is in the installer's own view.
    let un = |h: &TestHost| h.reg.keys().filter(|k| k.1.contains("\\uninstall\\")).map(|k| k.0).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(un(&h).into_iter().collect::<Vec<_>>(), [host::HKLM]);
    // Windows Installer's own keys, where other programs look.
    let (product, upgrade) = ("11C0A7C5B2E255C4B9E1A0C5D1E2F346", "11C0A7C5B2E255C4B9E1A0C5D1E2F386");
    let adv = |h: &TestHost, k: &str, n: &str| h.reg.get(&(host::HKLM, format!("software\\classes\\installer\\{k}").to_lowercase(), n.to_lowercase())).cloned();
    assert_eq!(adv(&h, &format!("Products\\{product}"), "ProductName"), Some(host::RegVal::Sz("rs2 x64 Test".into())));
    assert_eq!(adv(&h, &format!("Products\\{product}"), "Version"), Some(host::RegVal::Dword(0x0102_0003)));
    assert_eq!(adv(&h, &format!("Products\\{product}"), "Assignment"), Some(host::RegVal::Dword(1)));
    assert_eq!(adv(&h, &format!("UpgradeCodes\\{upgrade}"), product), Some(host::RegVal::Sz(String::new())));
    assert_eq!(run(&mut h, &[("REMOVE".into(), "ALL".into())]), 0);
    assert!(h.log.iter().any(|l| l.contains("installed, skipped")) && !h.log.iter().any(|l| l.contains("OLDER =")), "found itself: {:?}", h.log);
    assert!(!h.reg.keys().any(|k| k.1.contains("classes\\installer")), "{:?}", h.reg.keys().filter(|k| k.1.contains("installer")).collect::<Vec<_>>());
    assert!(!exe.exists() && !txt.exists() && !lnk.exists(), "log {:?}", h.log);
    assert!(!exe.parent().unwrap().parent().unwrap().exists() && !txt.parent().unwrap().exists() && out.join("C/Program Files").exists(), "folders, log {:?}", h.log);
    assert_eq!((val(&h, r64, "view"), val(&h, r32, "view")), (None, None));
    assert!(un(&h).is_empty());
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn platforms() {
    use summary::{Platform::*, Prop, Summary};
    for (t, want) in [("Intel;1033", Intel), (";1033", Intel), ("", Intel), ("Intel,Alpha;1033", Intel), ("x64;1033", X64), ("AMD64;0", X64), ("Intel64;1033", Other), ("Arm64;1033", Other)] {
        let mut s = Summary::default();
        s.props.insert(summary::PID_TEMPLATE, Prop::Str(t.into()));
        assert_eq!(s.platform(), want, "{t}");
    }
}
