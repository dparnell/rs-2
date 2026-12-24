//! CD and DVD images (.ISO files) in the shell: opening one offers to
//! mount it as a drive (os2::image; MOUNT.EXE does the same at a command
//! line) and shows what is on it. The drive's Eject disk (abs.rs)
//! unmounts it.

use alloc::string::String;

use crate::classes_gen::m;
use crate::obj::{self, OPEN_DEFAULT};
use crate::pm::*;
use crate::util::*;
use crate::wps;

const TITLE: &[u8] = b"Mount Disc Image";

/// Whether a file is a disc image (by its name).
pub fn is_iso(path: &[u8]) -> bool {
    extension(path) == b"ISO"
}

/// Open a disc image: ask whether to mount it, then open its drive; one
/// that is mounted already only has its drive opened.
pub fn open(path: &[u8]) {
    let name: String = split_path(path).1.iter().map(|&c| c as char).collect();
    let fail = |t: &str| {
        message(HWND_DESKTOP, &bytes(t), TITLE, MB_OK | MB_ERROR);
    };
    let d = match os2::image::drive_of(path) {
        Some(d) => d,
        None => {
            let Some(free) = os2::image::free_drive() else {
                fail("Every drive letter is in use.");
                return;
            };
            let q = alloc::format!("Mount the disc image {name} as drive {}:?", (b'A' + free) as char);
            if message(HWND_DESKTOP, &bytes(&q), TITLE, MB_YESNO | MB_ICONQUESTION) != MBID_YES {
                return;
            }
            match os2::image::mount(path) {
                Ok(d) => d,
                Err(e) => {
                    let why = match e {
                        2 | 3 => String::from("The file is not there any more."),
                        os2::image::ERROR_NOT_DOS_DISK => String::from("It is not an image of a CD or DVD that rs2 can read."),
                        32 => String::from("Another program is using the file."),
                        15 => String::from("Every drive letter is in use."),
                        e => alloc::format!("Error {e}."),
                    };
                    fail(&alloc::format!("{name} could not be mounted.\n\n{why}"));
                    return;
                }
            }
        }
    };
    crate::fs::watch_drives();
    let root = wps::object_from_path(&[b'A' + d, b':', b'\\']);
    if root != 0 {
        obj::call(m::WPObject::wpViewObject, &[root, 0, OPEN_DEFAULT as usize, 0]);
    }
}

fn bytes(s: &str) -> alloc::vec::Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}
