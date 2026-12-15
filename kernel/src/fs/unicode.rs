//! Names between OS/2 text (code page bytes, one per character, as the
//! kernel keeps them) and Unicode, for the file systems that store
//! Unicode names (exFAT, NTFS, 9P, virtio-fs). Code page 850; a
//! character it lacks shows as `_`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::api::err;

fn cp() -> jfs::CodePage {
    jfs::CodePage::builtin(850)
}

/// OS/2 text to Unicode.
pub fn to_uni(s: &str) -> Result<String, u32> {
    let u = cp().encode(s).ok_or(err::FILENAME_EXCED_RANGE)?;
    String::from_utf16(&u).map_err(|_| err::FILENAME_EXCED_RANGE)
}

/// Unicode to OS/2 text.
pub fn from_uni(s: &str) -> String {
    let u: Vec<u16> = s.encode_utf16().collect();
    cp().decode(&u)
}
