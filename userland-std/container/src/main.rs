//! CONTAINER: Linux containers on rs2 (docs/LINUX.md). The commands and options
//! are Docker's, as far as they are here; the kernel runs the programs.

use std::io::{IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use rs2libc as _;
use serde_json::Value;

mod kernel;
mod registry;
mod store;
mod term;

use kernel::{Errno, Records, call, words};
use registry::Name;
use store::{Image, Res};

const HELP: &str = "\
CONTAINER runs Linux programs from container images.

  container run [options] IMAGE [command...]   make a container and start it
    -d            in the background         --name NAME     its name
    -i            with keyboard/input       -t              with a terminal
                  (-it: Ctrl+P Ctrl+Q leaves it running)
    -e NAME=VALUE environment variable      -p [IP:]OUT:IN  publish a port
    -v NAME:/DIR  a volume                  -w DIR, -u USER, -h HOSTNAME
    --rm          remove it when it ends    --entrypoint PROGRAM
    --restart no|on-failure[:TIMES]|always|unless-stopped
                  start it again when it has ended; the last two also
                  start it with the system
  container start|stop|kill|wait|top CONTAINER...
  container rm [-f] CONTAINER...
  container update --restart POLICY CONTAINER...
  container exec [-d -i -t -e -w -u] CONTAINER command...
  container ps [-a]                      containers running, or all there are
  container logs [-f] CONTAINER          what it has written
  container cp CONTAINER:/FILE FILE      and the other way round
  container pull IMAGE                   fetch one
  container images, container rmi IMAGE
  container volume ls, container volume rm NAME
";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // (PMCONT.EXE: this window is only for this command.)
    let window = args.first().is_some_and(|a| a == "--window");
    if window {
        args.remove(0);
    }
    let r = command(&args);
    let _ = std::io::stdout().flush();
    let code = r.unwrap_or_else(|e| {
        eprintln!("container: {e}");
        125
    });
    // A shell's end needs no reading; what a container said does.
    if window && (code >= 125 || args.first().is_some_and(|a| a == "run")) {
        println!("\nEnded with code {code}. Press Enter to close this window.");
        let _ = std::io::stdin().read(&mut [0u8; 256]);
    }
    std::process::exit(code)
}

/// Images and volumes for programs (PMCONT.EXE): a line each, with tabs.
fn list() -> Res<i32> {
    let join = |v: &Value| v.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    for i in store::images() {
        let doc = store::config(&i).unwrap_or_default();
        let conf = &doc["config"];
        println!("image\t{}\t{}\t{}\t{}\t{}", i.name, i.config.get(7..19).unwrap_or(""), image_size(&i), join(&conf["ExposedPorts"]), join(&conf["Volumes"]));
    }
    for (n, size) in store::volumes() {
        println!("volume\t{n}\t{size}");
    }
    println!("end");
    Ok(0)
}

/// What it takes on the disk: as it came, and unpacked.
fn image_size(i: &Image) -> u64 {
    let n: u64 = i.layers.iter().filter_map(|l| store::blob(l).ok()?.metadata().ok()).map(|m| m.len()).sum();
    n + store::unpacked(&i.config).map_or(0, |p| store::size(&p))
}

fn command(args: &[String]) -> Res<i32> {
    let Some((cmd, rest)) = args.split_first() else {
        print!("{HELP}");
        return Ok(0);
    };
    // Tell the kernel where the containers from before the last start are.
    if !matches!(cmd.as_str(), "help" | "--help" | "-?" | "trace") {
        call(23, kept()?.as_bytes(), 0).map_err(|e| format!("{}: {e}", store::root().display()))?;
    }
    match cmd.as_str() {
        "run" => run(rest, true),
        "create" => run(rest, false),
        "exec" => exec(rest),
        "pull" => {
            for n in rest {
                registry::pull(&Name::parse(n)?)?;
            }
            Ok(0)
        }
        "images" => {
            println!("{:<40} {:<14} {:>9}", "IMAGE", "ID", "SIZE");
            for i in store::images() {
                println!("{:<40} {:<14} {:>6} MB", i.name, i.config.get(7..19).unwrap_or(""), image_size(&i).div_ceil(1 << 20));
            }
            Ok(0)
        }
        "list" => list(),
        "rmi" => {
            for n in rest {
                let n = Name::parse(n)?.full;
                let l = store::images();
                if let Some(i) = l.iter().find(|i| i.name == n) {
                    if !l.iter().any(|x| x.name != n && x.config == i.config) {
                        forget(&i.config)?;
                    }
                }
                let i = store::remove(&n)?;
                tidy();
                println!("removed {}", i.name);
            }
            Ok(0)
        }
        "ps" => {
            let all = rest.iter().any(|a| a == "-a");
            println!("{:<4} {:<16} {:<24} {:<12} {:<18} COMMAND", "ID", "NAME", "IMAGE", "STATE", "PORTS");
            for c in containers()? {
                if all || matches!(c.state.as_str(), "running" | "restarting") {
                    println!("{:<4} {:<16} {:<24} {:<12} {:<18} {}", c.id, c.name, c.image, c.state, c.ports, c.command);
                }
            }
            Ok(0)
        }
        "logs" => {
            let follow = rest.iter().any(|a| a == "-f");
            let c = find(rest.iter().find(|a| !a.starts_with('-')).ok_or("which container?")?)?;
            follow_log(c.id, 0, follow)?;
            Ok(0)
        }
        "wait" => {
            for n in rest {
                println!("{}", wait(find(n)?.id)?);
            }
            Ok(0)
        }
        "start" => {
            for n in rest {
                start(find(n)?.id)?;
            }
            Ok(0)
        }
        "stop" => {
            let mut secs = 10;
            let mut it = rest.iter();
            while let Some(n) = it.next() {
                if n == "-t" {
                    secs = it.next().and_then(|s| s.parse().ok()).ok_or("-t: how many seconds?")?;
                    continue;
                }
                let c = find(n)?;
                stop(c.id, secs)?;
                println!("{n}");
            }
            Ok(0)
        }
        "kill" => {
            let mut sig = 9;
            let mut it = rest.iter();
            while let Some(n) = it.next() {
                if n == "-s" {
                    sig = signal(it.next().ok_or("-s: which signal?")?)?;
                    continue;
                }
                call(12, &words(&[find(n)?.id, sig], &[]), 0).map_err(|e| format!("{n}: {e}"))?;
                println!("{n}");
            }
            Ok(0)
        }
        "rm" => {
            let force = rest.iter().any(|a| a == "-f");
            for n in rest.iter().filter(|a| !a.starts_with('-')) {
                let c = find(n)?;
                if force && matches!(c.state.as_str(), "running" | "restarting") {
                    stop(c.id, 0)?;
                }
                let mut r = remove(c.id);
                // (It may have been started since.)
                while force && matches!(r, Err(Errno(16))) {
                    stop(c.id, 0)?;
                    r = remove(c.id);
                }
                r.map_err(|e| format!("{n}: {}", if e.0 == 16 { "it runs; stop it first".into() } else { e.to_string() }))?;
                println!("{n}");
            }
            Ok(0)
        }
        "update" => {
            const HOW: &str = "container update --restart POLICY CONTAINER...";
            let (p, names) = match rest {
                [o, p, n @ ..] if o == "--restart" => (p.as_str(), n),
                [o, n @ ..] if o.starts_with("--restart=") => (&o[10..], n),
                _ => return Err(HOW.into()),
            };
            if names.is_empty() {
                return Err(HOW.into());
            }
            let [way, most] = policy(p)?;
            for n in names {
                call(24, &words(&[find(n)?.id, way, most], &[]), 0).map_err(|e| format!("{n}: {e}"))?;
                println!("{n}");
            }
            Ok(0)
        }
        "top" => {
            let c = find(rest.first().ok_or("which container?")?)?;
            println!("{:>5} {:>5} {:>5} {:>9} {:>9} COMMAND", "PID", "PPID", "USER", "CPU ms", "KB");
            for l in kernel::text(20, &words(&[c.id], &[])).map_err(|e| e.to_string())?.lines() {
                let f: Vec<&str> = l.splitn(6, '\t').collect();
                if let [pid, ppid, user, cpu, kb, cmd] = f[..] {
                    println!("{pid:>5} {ppid:>5} {user:>5} {cpu:>9} {kb:>9} {cmd}");
                }
            }
            Ok(0)
        }
        "cp" => copy(rest),
        "volume" => match rest.first().map(String::as_str) {
            Some("ls") => {
                let mut l = store::volumes();
                l.sort();
                l.iter().for_each(|(n, size)| println!("{n:<32} {:>8} KB", size.div_ceil(1024)));
                Ok(0)
            }
            Some("rm") => {
                for n in &rest[1..] {
                    match call(21, n.as_bytes(), 0) {
                        Ok(_) | Err(Errno(2)) => {}
                        Err(e) => return Err(format!("{n}: {e}")),
                    }
                    if !store::volumes().iter().any(|v| v.0 == *n) {
                        return Err(format!("no such volume: {n}"));
                    }
                    store::delete(&store::volume(n))?;
                }
                Ok(0)
            }
            _ => Err("container volume ls, or container volume rm NAME".into()),
        },
        // For finding out what a program asks for: 1 every system call, 2
        // those that are not there, 0 none (on the kernel's debug output).
        "trace" => {
            let n: u32 = rest.first().and_then(|n| n.parse().ok()).ok_or("container trace 0|1|2")?;
            call(16, &words(&[n], &[]), 0).map_err(|e| e.to_string())?;
            Ok(0)
        }
        "help" | "--help" | "-?" => {
            print!("{HELP}");
            Ok(0)
        }
        c => Err(format!("unknown command {c}; container help lists them")),
    }
}

struct Container {
    id: u32,
    name: String,
    image: String,
    state: String,
    ports: String,
    command: String,
}

fn containers() -> Res<Vec<Container>> {
    let s = kernel::text(9, &[]).map_err(|e| e.to_string())?;
    Ok(s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(8, '\t').collect();
            let t = |i: usize| f.get(i).map(|s| s.to_string());
            Some(Container { id: f.first()?.parse().ok()?, name: t(1)?, image: t(2)?, state: t(3)?, ports: t(6)?, command: t(7)? })
        })
        .collect())
}

fn find(n: &str) -> Res<Container> {
    containers()?.into_iter().find(|c| c.name == n || c.id.to_string() == n).ok_or_else(|| format!("no such container: {n}"))
}

fn signal(s: &str) -> Res<u32> {
    let n = s.strip_prefix("SIG").unwrap_or(s);
    Ok(match n {
        "HUP" => 1,
        "INT" => 2,
        "QUIT" => 3,
        "KILL" => 9,
        "USR1" => 10,
        "USR2" => 12,
        "TERM" => 15,
        "WINCH" => 28,
        n => n.parse().ok().filter(|n| (1..=64).contains(n)).ok_or_else(|| format!("unknown signal {s}"))?,
    })
}

/// A program's exit code, from its wait status.
fn code(status: i32) -> i32 {
    if status & 0x7f != 0 { 128 + (status & 0x7f) } else { status >> 8 & 0xff }
}

/// The records of the log from `from` on: the next number, whether it has
/// ended (and how), and what there is.
struct Piece {
    next: u64,
    ended: Option<i32>,
    records: Vec<(u8, Vec<u8>)>,
}

fn piece(c: u32, x: u32, from: u64, ms: u32) -> Res<Piece> {
    let b = call(10, &words(&[c, x, from as u32, (from >> 32) as u32, ms], &[]), 300 << 10).map_err(|e| e.to_string())?;
    let w = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let mut p = Piece { next: w(0) as u64 | (w(4) as u64) << 32, ended: (w(8) != 0).then(|| w(12) as i32), records: Vec::new() };
    let mut o = 16;
    while o + 5 <= b.len() {
        let n = w(o + 1) as usize;
        p.records.push((b[o], b[o + 5..o + 5 + n].to_vec()));
        o += 5 + n;
    }
    Ok(p)
}

fn show(p: &Piece) {
    for (s, d) in &p.records {
        let _ = if *s == 2 {
            std::io::stderr().write_all(d)
        } else {
            let mut o = std::io::stdout();
            o.write_all(d).and_then(|_| o.flush())
        };
    }
}

/// Show output until the program has ended (its status) or, without
/// `follow`, there is no more now.
fn follow_log(c: u32, x: u32, follow: bool) -> Res<i32> {
    let mut from = 0;
    loop {
        let p = piece(c, x, from, if follow { 500 } else { 0 })?;
        show(&p);
        from = p.next;
        if let Some(s) = p.ended {
            return Ok(s);
        }
        if !follow && p.records.is_empty() {
            return Ok(0);
        }
    }
}

fn wait(c: u32) -> Res<i32> {
    let mut from = 0;
    loop {
        let p = piece(c, 0, from, 500)?;
        from = p.next;
        if let Some(s) = p.ended {
            return Ok(code(s));
        }
    }
}

fn stop(c: u32, secs: u64) -> Res<()> {
    let send = |sig: u32| match call(12, &words(&[c, sig], &[]), 0) {
        Err(Errno(3)) | Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    };
    if secs > 0 {
        send(0)?;
    }
    let until = SystemTime::now() + Duration::from_secs(secs);
    let mut killed = false;
    let mut from = 0;
    loop {
        if !killed && SystemTime::now() >= until {
            send(9)?;
            killed = true;
        }
        let p = piece(c, 0, from, 100)?;
        from = p.next;
        if p.ended.is_some() {
            return Ok(());
        }
    }
}

fn remove(c: u32) -> Result<(), Errno> {
    // (The last of its programs may still be going.)
    for _ in 0..20 {
        match call(13, &words(&[c], &[]), 0) {
            Err(Errno(16)) => std::thread::sleep(Duration::from_millis(50)),
            r => return r.map(|_| ()),
        }
    }
    Err(Errno(16))
}

fn start(c: u32) -> Res<()> {
    call(8, &words(&[c], &[]), 0).map(|_| ()).map_err(|e| match e.0 {
        2 => "the program (or user) is not in the image".into(),
        16 => "it has been started already".into(),
        _ => format!("cannot start it: {e}"),
    })
}

/// Take an image out of the kernel's memory.
fn forget(config: &str) -> Res<()> {
    match call(6, config.as_bytes(), 0) {
        Ok(_) | Err(Errno(2)) => Ok(()),
        Err(Errno(16)) => Err("a container has this image; remove it first (container rm)".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Delete unpacked images that no name stands for any more. (Those that a
/// container still has stay until the next time.)
fn tidy() {
    let l = store::images();
    for (config, p) in store::listed("IMAGES") {
        if !l.iter().any(|i| i.config == config) && forget(&config).is_ok() {
            let _ = store::delete(&p);
        }
    }
}

/// An image's name for the kernel, and its file.
fn image_file(i: &Image) -> Res<String> {
    Ok(format!("{}\0{}", i.config, store::for_kernel(&store::unpacked(&i.config)?)?))
}

/// The directory of containers that stay.
fn kept() -> Res<String> {
    let f = store::for_kernel(&store::root().join("CONTAIN").join("X"))?;
    Ok(f.trim_end_matches("\\X").to_string())
}

/// The kernel's number of an image; it gets the layers if it does not have
/// them yet.
fn load(i: &Image) -> Res<u32> {
    let err = |e: Errno| e.to_string();
    let file = image_file(i)?;
    let id = loop {
        // (One that cannot be read is unpacked again.)
        let n = kernel::word(call(4, file.as_bytes(), 4)).unwrap_or(0);
        if n != 0 {
            return Ok(n);
        }
        match kernel::word(call(1, file.as_bytes(), 4)) {
            // Another CONTAINER is unpacking it.
            Err(Errno(16)) => std::thread::sleep(Duration::from_millis(200)),
            r => break r.map_err(|e| format!("{}: {e}", store::root().display()))?,
        }
    };
    tidy();
    let r = (|| {
        for l in &i.layers {
            layer(id, l)?;
        }
        call(5, &words(&[id], &[]), 0).map_err(err)
    })();
    if let Err(e) = r {
        let _ = forget(&i.config);
        return Err(e);
    }
    Ok(id)
}

/// Unpack a layer into the kernel's image, checking its digest on the way.
fn layer(id: u32, digest: &str) -> Res<()> {
    let p = store::blob(digest)?;
    let bad = |e: String| format!("{}: {e}", p.display());
    if !store::have(digest) {
        return Err(bad("missing or damaged; pull the image again".into()));
    }
    let f = std::fs::File::open(&p).map_err(|e| bad(e.to_string()))?;
    let mut f = std::io::BufReader::with_capacity(256 << 10, f);
    let gz = std::io::BufRead::fill_buf(&mut f).map_err(|e| bad(e.to_string()))?.starts_with(&[0x1f, 0x8b]);
    let mut r: Box<dyn Read> = if gz { Box::new(flate2::bufread::MultiGzDecoder::new(f)) } else { Box::new(f) };
    let mut b = vec![0u8; 4 + (512 << 10)];
    b[..4].copy_from_slice(&id.to_le_bytes());
    loop {
        let mut n = 4;
        while n < b.len() {
            match r.read(&mut b[n..]).map_err(|e| bad(e.to_string()))? {
                0 => break,
                k => n += k,
            }
        }
        if n == 4 {
            break;
        }
        call(2, &b[..n], 0).map_err(|e| bad(e.to_string()))?;
    }
    call(3, &words(&[id], &[]), 0).map(|_| ()).map_err(|e| bad(e.to_string()))
}

/// The options run and exec share.
#[derive(Default)]
struct Options {
    detach: bool,
    input: bool,
    tty: bool,
    rm: bool,
    name: String,
    env: Vec<String>,
    ports: Vec<String>,
    volumes: Vec<String>,
    cwd: Option<String>,
    user: Option<String>,
    hostname: String,
    entrypoint: Option<String>,
    restart: Option<[u32; 2]>,
    rest: Vec<String>,
}

fn options(args: &[String]) -> Res<Options> {
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with('-') || a == "-" {
            o.rest.push(a.clone());
            o.rest.extend(it.cloned());
            break;
        }
        let (name, given) = match a.split_once('=') {
            Some((n, v)) if a.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || given.clone().or_else(|| it.next().cloned()).ok_or_else(|| format!("{name}: a value is missing"));
        match name {
            "--detach" => o.detach = true,
            "--interactive" => o.input = true,
            "--tty" => o.tty = true,
            "--rm" => o.rm = true,
            "--name" => o.name = value()?,
            "-e" | "--env" => {
                let v = value()?;
                match v.contains('=') {
                    true => o.env.push(v),
                    // The caller's own.
                    false => o.env.extend(std::env::var(&v).map(|x| format!("{v}={x}"))),
                }
            }
            "-p" | "--publish" => o.ports.push(value()?),
            "-v" | "--volume" => o.volumes.push(value()?),
            "-w" | "--workdir" => o.cwd = Some(value()?),
            "-u" | "--user" => o.user = Some(value()?),
            "-h" | "--hostname" => o.hostname = value()?,
            "--restart" => o.restart = Some(policy(&value()?)?),
            "--entrypoint" => o.entrypoint = Some(value()?),
            // Letters together: -it.
            _ if !a.starts_with("--") && a[1..].chars().all(|c| "dit".contains(c)) => {
                for c in a[1..].chars() {
                    match c {
                        'd' => o.detach = true,
                        'i' => o.input = true,
                        _ => o.tty = true,
                    }
                }
            }
            _ => return Err(format!("unknown option {a}")),
        }
    }
    Ok(o)
}

/// When to start a container again: which way, and how often.
fn policy(s: &str) -> Res<[u32; 2]> {
    let (name, most) = match s.split_once(':') {
        Some((n, k)) => (n, Some(k.parse::<u32>().map_err(|_| format!("--restart {s}: how many times?"))?)),
        None => (s, None),
    };
    match (name, most) {
        ("no", None) => Ok([0, 0]),
        ("on-failure", n) => Ok([1, n.unwrap_or(0)]),
        ("always", None) => Ok([2, 0]),
        ("unless-stopped", None) => Ok([3, 0]),
        _ => Err(format!("--restart {s}: no, on-failure[:TIMES], always or unless-stopped")),
    }
}

/// OUT:IN[/udp], IP:OUT:IN or IN: (udp, inside, outside).
fn port(s: &str) -> Res<[u16; 3]> {
    let (p, udp) = match s.split_once('/') {
        Some((p, "udp")) => (p, 1),
        Some((p, "tcp")) => (p, 0),
        None => (s, 0),
        _ => return Err(format!("-p {s}: tcp or udp")),
    };
    let mut f = p.rsplit(':').map(|n| n.parse::<u16>().ok().filter(|n| *n != 0).ok_or_else(|| format!("-p {s}: not a port")));
    let inside = f.next().unwrap()?;
    let outside = f.next().unwrap_or(Ok(inside))?;
    Ok([udp, inside, outside])
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|l| l.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn run(args: &[String], go: bool) -> Res<i32> {
    let o = options(args)?;
    let Some((image, cmd)) = o.rest.split_first() else { return Err("which image?".into()) };
    if o.rm && o.restart.is_some_and(|r| r[0] != 0) {
        return Err("--rm and --restart do not go together".into());
    }
    let name = Name::parse(image)?;
    let i = match store::images().into_iter().find(|i| i.name == name.full) {
        Some(i) => i,
        None => registry::pull(&name)?,
    };
    let doc = store::config(&i)?;
    let conf = &doc["config"];
    let mut r = Records::default();
    let mut argv = match &o.entrypoint {
        Some(e) if e.is_empty() => Vec::new(),
        Some(e) => vec![e.clone()],
        None => strings(&conf["Entrypoint"]),
    };
    if !cmd.is_empty() {
        argv.extend_from_slice(cmd);
    } else if o.entrypoint.is_none() {
        argv.extend(strings(&conf["Cmd"]));
    }
    if argv.is_empty() {
        return Err("the image names no program; give one".into());
    }
    argv.iter().for_each(|a| r.add(1, a.as_bytes()));
    // The caller's variables replace the image's.
    let key = |e: &str| e.split('=').next().unwrap_or("").to_string();
    let env = strings(&conf["Env"]).into_iter().filter(|e| !o.env.iter().any(|x| key(x) == key(e)));
    env.chain(o.env.iter().cloned()).for_each(|e| r.add(2, e.as_bytes()));
    r.add(3, o.cwd.as_deref().or(conf["WorkingDir"].as_str()).unwrap_or("/").as_bytes());
    r.add(4, o.user.as_deref().or(conf["User"].as_str()).unwrap_or("").as_bytes());
    if o.tty {
        r.add(5, &[]);
    }
    if o.input {
        r.add(6, &[]);
    }
    if let Some(p) = o.restart {
        r.add(17, &words(&p, &[]));
    }
    if !o.hostname.is_empty() {
        r.add(7, o.hostname.as_bytes());
    }
    if !o.name.is_empty() {
        r.add(8, o.name.as_bytes());
    }
    for p in &o.ports {
        r.add(9, &port(p)?.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    }
    if let Some(s) = conf["StopSignal"].as_str() {
        r.add(10, &signal(s)?.to_le_bytes());
    }
    r.add(12, i.name.as_bytes());
    let mut taken = Vec::new();
    for v in &o.volumes {
        let mut f = v.splitn(3, ':');
        let (n, p, how) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or("rw"));
        if n.is_empty() || !p.starts_with('/') || n.contains(['/', '\\']) {
            return Err(format!("-v {v}: NAME:/DIRECTORY[:ro] (a volume; directories of OS/2 cannot be used)"));
        }
        let file = store::volume(n);
        r.add(13, format!("{n}\0{p}\0{how}\0{}", store::for_kernel(&file)?).as_bytes());
        taken.push(p.trim_end_matches('/').to_string());
    }
    // The image's own volumes, unnamed.
    for p in conf["Volumes"].as_object().into_iter().flat_map(|m| m.keys()) {
        if !taken.iter().any(|t| t == p.trim_end_matches('/')) {
            r.add(13, format!("\0{p}\0rw").as_bytes());
        }
    }
    let scratch = store::for_kernel(&store::root().join("SCRATCH").join("X"))?;
    r.add(14, scratch.trim_end_matches("\\X").as_bytes());
    // (One that goes when it ends is not to be there after a restart.)
    if !o.rm {
        r.add(15, kept()?.as_bytes());
        r.add(16, image_file(&i)?.as_bytes());
    }
    r.add(11, &load(&i)?.to_le_bytes());
    let id = kernel::word(call(7, &r.0, 4)).map_err(|e| if e.0 == 17 { format!("the name {} is in use", o.name) } else { e.to_string() })?;
    if !go {
        println!("{id}");
        return Ok(0);
    }
    if let Err(e) = start(id) {
        let _ = remove(id);
        return Err(e);
    }
    if o.detach {
        println!("{id}");
        return Ok(0);
    }
    let Some(s) = attach(id, 0, o.input, o.tty)? else { return Ok(0) };
    if o.rm {
        let _ = remove(id);
    }
    Ok(code(s))
}

/// Stay with a program until it ends: its output here, input there.
/// (None: it was left running.)
fn attach(c: u32, x: u32, input: bool, tty: bool) -> Res<Option<i32>> {
    if tty && std::io::stdout().is_terminal() {
        return term::attach(c, x, input);
    }
    static OVER: AtomicBool = AtomicBool::new(false);
    if input {
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while !OVER.load(Ordering::Relaxed) {
                let n = std::io::stdin().read(&mut b).unwrap_or(0);
                let mut d = &b[..n];
                loop {
                    let Ok(k) = kernel::word(call(11, &words(&[c, x, (n == 0) as u32], d), 4)) else { return };
                    d = &d[(k as usize).min(d.len())..];
                    if d.is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if n == 0 {
                    return;
                }
            }
        });
    }
    let r = follow_log(c, x, true);
    OVER.store(true, Ordering::Relaxed);
    r.map(Some)
}

fn exec(args: &[String]) -> Res<i32> {
    let o = options(args)?;
    let Some((c, cmd)) = o.rest.split_first().filter(|c| !c.1.is_empty()) else { return Err("container exec CONTAINER command...".into()) };
    let c = find(c)?;
    let mut r = Records::default();
    cmd.iter().for_each(|a| r.add(1, a.as_bytes()));
    // (What is not given is as for the container's first program.)
    o.env.iter().for_each(|e| r.add(2, e.as_bytes()));
    r.add(3, o.cwd.as_deref().unwrap_or("").as_bytes());
    r.add(4, o.user.as_deref().unwrap_or("").as_bytes());
    if o.tty {
        r.add(5, &[]);
    }
    if o.input {
        r.add(6, &[]);
    }
    let x = kernel::word(call(14, &words(&[c.id], &r.0), 4)).map_err(|e| if e.0 == 2 { format!("{}: not in the container", cmd[0]) } else { e.to_string() })?;
    if o.detach {
        return Ok(0);
    }
    Ok(attach(c.id, x, o.input, o.tty)?.map_or(0, code))
}

fn copy(args: &[String]) -> Res<i32> {
    let [from, to] = args else { return Err("container cp CONTAINER:/FILE FILE, or container cp FILE CONTAINER:/FILE".into()) };
    // (A drive letter is no container.)
    let inside = |s: &str| s.split_once(":/").filter(|(c, _)| c.len() > 1 || c.parse::<u32>().is_ok()).map(|(c, p)| (c.to_string(), format!("/{p}")));
    let err = |n: &str, e: String| format!("{n}: {e}");
    match (inside(from), inside(to)) {
        (Some((c, p)), None) => {
            let id = find(&c)?.id;
            let mut f = None;
            let mut off = 0u64;
            loop {
                let b = call(17, &words(&[id, off as u32, (off >> 32) as u32], p.as_bytes()), 65536).map_err(|e| err(from, e.to_string()))?;
                if f.is_none() {
                    f = Some(std::fs::File::create(to).map_err(|e| err(to, e.to_string()))?);
                }
                if b.is_empty() {
                    return Ok(0);
                }
                f.as_mut().unwrap().write_all(&b).map_err(|e| err(to, e.to_string()))?;
                off += b.len() as u64;
            }
        }
        (None, Some((c, p))) => {
            let id = find(&c)?.id;
            let mut f = std::fs::File::open(from).map_err(|e| err(from, e.to_string()))?;
            let mut b = vec![0; 256 << 10];
            let mut off = 0u64;
            loop {
                let n = f.read(&mut b).map_err(|e| err(from, e.to_string()))?;
                if n == 0 && off > 0 {
                    return Ok(0);
                }
                let mut m = words(&[id, off as u32, (off >> 32) as u32, p.len() as u32], p.as_bytes());
                m.extend_from_slice(&b[..n]);
                call(18, &m, 0).map_err(|e| err(to, e.to_string()))?;
                if n == 0 {
                    return Ok(0);
                }
                off += n as u64;
            }
        }
        _ => Err("one of the two names is CONTAINER:/FILE".into()),
    }
}
