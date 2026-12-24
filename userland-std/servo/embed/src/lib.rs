//! What rs2's programs with Servo in them share (docs/SERVO.md).

extern crate fontconfig as _;

pub mod gl;
pub mod roots;

use std::path::{Path, PathBuf};

/// Servo's settings, with what it has but leaves off by itself.
pub fn preferences() -> servo::Preferences {
    servo::Preferences { dom_webgl2_enabled: true, ..Default::default() }
}

/// A folder for Servo's files while it runs. Their names are long, which FAT
/// drives do not take: TEMP, TMP, /tmp or else `beside`.
pub fn temporary_folder(beside: Option<&Path>) -> Result<tempfile::TempDir, String> {
    let beside = match beside {
        Some(p) if !p.as_os_str().is_empty() => p.into(),
        _ => PathBuf::from("."),
    };
    let set = ["TEMP", "TMP"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    set.chain([std::env::temp_dir(), beside])
        .find_map(|d| tempfile::Builder::new().prefix("servo-").tempdir_in(d).ok())
        .ok_or("no folder for temporary files with long names: set TEMP to one, or use --profile".into())
}
