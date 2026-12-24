//! MOUNT: CD and DVD images (.ISO files) as drives.
//!
//! MOUNT [d:] image       mounts the image, on the first free letter
//!                        unless one is given (either order)
//! MOUNT /D d: | image    unmounts it (as EJECT d: does)
//! MOUNT                  lists the images mounted
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use os2::*;
use utils::*;
os2::entry!(main);

const USAGE: &str = "Mounts a CD or DVD image (.ISO file) as a drive.\r\n\r\n\
    MOUNT [d:] image     mount the image, as drive d: or the first free one\r\n\
    MOUNT /D d:          unmount drive d:\r\n\
    MOUNT /D image       unmount the image\r\n\
    MOUNT                list the mounted images";

fn os2(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

fn text(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// The path in full (FIL_QUERYFULLNAME).
fn full(path: &str) -> Result<Vec<u8>, u32> {
    let mut p = os2(path);
    p.push(0);
    let mut buf = [0u8; 300];
    match unsafe { DosQueryPathInfo(p.as_ptr(), 5, buf.as_mut_ptr(), buf.len() as u32) } {
        0 => Ok(buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())].to_vec()),
        rc => Err(rc),
    }
}

fn letter(d: u8) -> char {
    (b'A' + d) as char
}

fn show(d: u8, path: &[u8]) {
    let label = volume_label(d).map(|v| v.0).unwrap_or_default();
    outln(&alloc::format!("{}:  {:<11}  {}", letter(d), label, text(path)));
}

/// Say what went wrong with `what`.
fn fail(what: &str, rc: u32) -> u32 {
    let t = match rc {
        image::ERROR_NOT_DOS_DISK => alloc::format!("{what} is not an image of a CD or DVD that can be read."),
        image::ERROR_ALREADY_ASSIGNED => alloc::format!("Drive {what} is in use already."),
        image::ERROR_DRIVE_LOCKED => alloc::format!("{what} is in use: files on it are open, or a program from it is running."),
        _ => {
            error(rc);
            return rc;
        }
    };
    eprint(&t);
    eprint("\r\n");
    rc
}

fn unmount(arg: &str) -> u32 {
    let d = match drive_arg(Some(arg)) {
        Some(d) => image::path_of(d).map(|_| d),
        None => match full(arg) {
            Ok(p) => image::drive_of(&p),
            Err(rc) => return fail(arg, rc),
        },
    };
    let Some(d) = d else {
        eprint(&alloc::format!("{arg} is not a mounted image.\r\n"));
        return 15;
    };
    match image::unmount(d) {
        Ok(()) => {
            outln(&alloc::format!("Drive {}: is unmounted.", letter(d)));
            0
        }
        Err(rc) => fail(&alloc::format!("Drive {}:", letter(d)), rc),
    }
}

fn mount(path: &str, d: Option<u8>) -> u32 {
    let p = match full(path) {
        Ok(p) => p,
        Err(rc) => return fail(path, rc),
    };
    if let Some(on) = image::drive_of(&p) {
        eprint(&alloc::format!("{path} is mounted already, as drive {}:.\r\n", letter(on)));
        return image::ERROR_ALREADY_ASSIGNED;
    }
    let r = match d {
        Some(d) => image::mount_as(&p, d).map(|_| d),
        None => image::mount(&p),
    };
    match (r, d) {
        (Ok(d), _) => {
            show(d, &p);
            0
        }
        (Err(rc @ image::ERROR_ALREADY_ASSIGNED), Some(d)) => fail(&alloc::format!("{}:", letter(d)), rc),
        (Err(rc), _) => fail(path, rc),
    }
}

fn main(s: &os2::Startup) -> u32 {
    let a = args(s);
    let (opts, rest): (Vec<&str>, Vec<&str>) = a.iter().map(|x| x.as_str()).partition(|x| x.len() == 2 && matches!(x.as_bytes()[0], b'/' | b'-'));
    let del = opts.iter().all(|o| o[1..].eq_ignore_ascii_case("D")) && opts.len() == 1;
    match (opts.is_empty(), &rest[..]) {
        (true, []) => {
            let l = image::mounted();
            if l.is_empty() {
                outln("No image is mounted.");
            }
            for (d, p) in l {
                show(d, &p);
            }
            0
        }
        (false, [x]) if del => unmount(x),
        (true, [x]) if drive_arg(Some(x)).is_none() => mount(x, None),
        (true, [x, y]) => match (drive_arg(Some(x)), drive_arg(Some(y))) {
            (Some(d), None) => mount(y, Some(d)),
            (None, Some(d)) => mount(x, Some(d)),
            _ => {
                outln(USAGE);
                1
            }
        },
        _ => {
            outln(USAGE);
            if opts.iter().any(|o| *o == "/?" || *o == "-?") { 0 } else { 1 }
        }
    }
}
