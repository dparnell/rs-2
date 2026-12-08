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
