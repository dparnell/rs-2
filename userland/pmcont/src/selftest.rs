//! `PMCONT /SELFTEST`: reading what the kernel and CONTAINE.EXE say, the
//! New container dialog's checks, and arguments as one line. PASS/FAIL
//! lines on the serial port and "pmcont selftest done: N failure(s)".

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::data::{self, parse_containers, parse_list};
use crate::dialogs::{Form, ID_IMAGE, ID_NAME, ID_PORTS};
use crate::job::command_line;
use crate::trace;

pub fn run() -> u32 {
    let mut fails = 0;
    let mut check = |ok: bool, what: &str| {
        trace(format!("{} {what}", if ok { "PASS" } else { "FAIL" }).as_bytes());
        fails += !ok as u32;
    };
    let v = parse_containers(
        "3\tpg\tdocker.io/library/postgres:18-alpine\trunning\t1700000000\t7\t5432->5432/tcp,80->8080/tcp\tdocker-entrypoint.sh postgres\n4\tx\ti\texited 1\t0\t0\t\tsh -c a\tb\n",
        "3\t1\t5\tdata:/var/lib\t:/own:ro\n9\t0\t0\n4\t0\t0\n",
    );
    check(v.len() == 2 && v[0].id == 3 && v[0].running() && v[0].programs == 7 && v[0].ports == "5432->5432/tcp, 80->8080/tcp", "containers are read");
    check(v.len() == 2 && v[0].policy == (1, 5) && v[0].volumes == [("data".to_string(), "/var/lib".to_string(), false), (String::new(), "/own".to_string(), true)] && v[0].volume_list() == "data", "with their policy and volumes");
    check(v.len() == 2 && !v[1].active() && v[1].command == "sh -c a\tb", "a tab in a command stays");
    let l = parse_list("image\tdocker.io/library/a:b\t0123\t2048\t80/tcp\t/data\r\nvolume\tdata\t10\nend\n");
    check(l.as_ref().is_some_and(|(i, v)| i.len() == 1 && i[0].size == 2048 && i[0].volumes == "/data" && v.len() == 1 && v[0].name == "data"), "images and volumes are read");
    check(parse_list("image\ta\tb\t1\t\t\n").is_none(), "a list that was cut off is not taken");
    check(data::short("docker.io/library/alpine:latest") == "alpine:latest" && data::short("docker.io/a/b:c") == "a/b:c" && data::short("10.0.2.2:5055/alpine:latest") == "10.0.2.2:5055/alpine:latest", "short names");
    check(data::plain(b"\x1b[1;31mred\x1b[0m\r\nA\xc3\xa9\x1b]0;title\x07B\n") == b"red\r\nA?B\r\n", "output without escape sequences");
    check(data::date(0) == b"1970-01-01 00:00" && data::date(951_782_399) == b"2000-02-28 23:59" && data::date(951_782_400) == b"2000-02-29 00:00" && data::date(1_798_761_600) == b"2027-01-01 00:00", "dates");
    check(data::size(1) == b"1 KB" && data::size(300 << 20) == b"300 MB", "sizes");
    let s = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    check(command_line(&s(&["run", "a b", "", "say \"x\"", "c:\\d e\\"])) == b"run \"a b\" \"\" \"say \\\"x\\\"\" \"c:\\d e\"\\", "arguments in one line");
    let mut f = Form { image: "postgres".into(), name: "pg".into(), ports: "5432:5432, 53:53/udp".into(), volumes: "data:/var/lib/postgresql".into(), env: "A=b c\r\n\r\nD=".into(), restart: 2, command: "sh -c \"a b\"".into(), ..Default::default() };
    check(f.check().is_ok(), "a form that is right");
    let want = ["run", "-d", "--name", "pg", "--restart", "always", "-p", "5432:5432", "-p", "53:53/udp", "-v", "data:/var/lib/postgresql", "-e", "A=b c", "-e", "D=", "postgres", "sh", "-c", "a b"];
    check(f.args() == s(&want), "and its arguments");
    f.remove = true;
    check(f.check().is_err(), "not removed and started again");
    f.remove = false;
    f.ports = "80:x".into();
    check(f.check().is_err_and(|e| e.0 == ID_PORTS), "a bad port");
    f.name = "a b".into();
    check(f.check().is_err_and(|e| e.0 == ID_NAME), "a bad name");
    f.image = String::new();
    check(f.check().is_err_and(|e| e.0 == ID_IMAGE), "no image");
    check(data::call(25, &[], &[], 1 << 16).is_ok(), "the kernel tells the containers' settings");
    trace(format!("pmcont selftest done: {fails} failure(s)").as_bytes());
    fails
}
