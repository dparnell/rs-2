//! WebRS2 inside another program's window: the page view of rs2's
//! WebBrowser control (W32IE.DLL, docs/WIN32.md "The WebBrowser control").
//!
//! ```text
//! WEB -embed PARENT PIPE
//! ```
//!
//! PARENT is the PM window (a number) the page goes into, as its child;
//! PIPE the duplex named pipe the control made. No tool bar and no status
//! line: what they would show goes to the control as lines of UTF-8 text,
//! fields separated by tabs (tabs and line ends in values become spaces):
//!
//! | To the control | |
//! | --- | --- |
//! | `ready HWND` | the page's PM window |
//! | `begin URL` | a page starts loading |
//! | `ask URL` | a link or a script wants to go there: the control fires BeforeNavigate2 and answers `go URL` unless it was cancelled |
//! | `status TEXT`, `title TEXT` | the status line's text, the page's title |
//! | `done URL TITLE` | the page is shown |
//! | `cmds BACK FORWARD` | whether Back and Forward can go anywhere (0 or 1) |
//!
//! | From the control | |
//! | --- | --- |
//! | `nav URL`, `go URL` | go there |
//! | `back`, `forward`, `reload`, `stop` | |
//! | `size W H` | the page's window is W by H pixels |
//! | `focus` | take the keyboard focus |
//! | `quit` | end |
//!
//! The program ends when the pipe closes or its window is destroyed.

use std::io::{BufRead, BufReader, Write};
use std::sync::{Mutex, OnceLock};

static PIPE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

/// The parent window and the pipe's name from `-embed PARENT PIPE`.
pub fn args(args: &[String]) -> Option<(u32, String)> {
    let i = args.iter().position(|a| a.eq_ignore_ascii_case("-embed"))?;
    let parent = args.get(i + 1)?.parse().ok()?;
    Some((parent, args.get(i + 2)?.clone()))
}

/// Open the pipe and start reading it: each line is posted to `client` as
/// `msg` with the line (a boxed String) in mp1; at its end, `msg` with 0.
pub fn connect(name: &str, client: u32, msg: u32) -> bool {
    // The control's thread may not be listening yet (ERROR_PIPE_BUSY).
    let mut tries = 0;
    let f = loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(name) {
            Ok(f) => break f,
            Err(_) if tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return false,
        }
    };
    let Ok(r) = f.try_clone() else { return false };
    if PIPE.set(Mutex::new(f)).is_err() {
        return false;
    }
    std::thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let l = line.trim_end_matches(['\r', '\n']).to_string();
                    crate::pm::post(client, msg, Box::into_raw(Box::new(l)) as u32, 0);
                }
            }
        }
        // The control has gone (its window, and so this one, may have
        // gone first: then nothing is left to do).
        if crate::pm::post(client, msg, 0, 0) == 0 {
            std::process::exit(0);
        }
    });
    true
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

/// Tell the control something: `fields` joined by tabs.
pub fn tell(fields: &[&str]) {
    let Some(p) = PIPE.get() else { return };
    let mut line = fields.iter().map(|f| clean(f)).collect::<Vec<_>>().join("\t");
    line.push('\n');
    if let Ok(mut f) = p.lock() {
        let _ = f.write_all(line.as_bytes());
    }
}
