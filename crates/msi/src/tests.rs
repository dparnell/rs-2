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
