//! The server on the machine that builds it:
//! `cargo run -p smbsrv --example serve -- DIR [ADDR:PORT] [sign|encrypt|guest|2.1|3.0|2.0]...`
//! serves DIR/data, DIR/ro and DIR/lpt (account rs2 / secret).

#[path = "../tests/host/mod.rs"]
mod host;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut o = smbsrv::Options::default();
    for x in a.iter().skip(2) {
        match x.as_str() {
            "sign" => o.require_signing = true,
            "encrypt" => o.require_encryption = true,
            "guest" => o.guest = true,
            "2.0" => o.max_dialect = 0x0202,
            "2.1" => o.max_dialect = 0x0210,
            "3.0" => o.max_dialect = 0x0300,
            _ => panic!("{x}?"),
        }
    }
    let port = host::start(a[0].clone().into(), a.get(1).map_or("127.0.0.1:4450", |s| s), o);
    println!("port {port}");
    loop {
        std::thread::park();
    }
}
