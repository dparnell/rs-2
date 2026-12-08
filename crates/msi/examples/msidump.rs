//! msidump PACKAGE TABLE [KEY OUT]: a table's rows, or one Binary-style
//! row's stream (the row whose first column is KEY) written to OUT.
use msi::db::Database;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).expect("package");
    let db = Database::open(&d).expect("database");
    let t = db.table(&a[2]).expect("table");
    for r in db.rows(&a[2]) {
        if a.len() > 4 {
            if r.s(&t.cols[0].name) == a[3] {
                let v = r.get(&t.cols[1].name);
                std::fs::write(&a[4], db.stream(v).expect("stream")).unwrap();
                return;
            }
            continue;
        }
        let cells: Vec<String> = t.cols.iter().map(|c| r.get(&c.name).to_text()).collect();
        println!("{}", cells.join("\t"));
    }
}
