//! `iso --secure-boot` (docs/SECURE-BOOT.md): a live ISO that starts with
//! Secure Boot on. Ubuntu's shim, signed by Microsoft, is what the firmware
//! starts; it starts rs2's loader, signed here with a key of the user's own
//! that each PC is told to trust once; and the loader checks the rest
//! against a signed list.

use std::path::{Path, PathBuf};

use authenticode::sign;
use cryptoapi::rsa::Key;

/// CryptoAPI's name for an RSA signing key, in the key file's header.
const CALG_RSA_SIGN: u32 = 0x2400;

/// Where the key is: `RS2_SECUREBOOT_KEYS`, or outside the checkout in the
/// user's configuration directory.
fn directory() -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("RS2_SECUREBOOT_KEYS").filter(|d| !d.is_empty()) {
        return Ok(d.into());
    }
    let home = std::env::var_os("HOME").filter(|d| !d.is_empty()).ok_or("no HOME: set RS2_SECUREBOOT_KEYS to a directory for the key")?;
    Ok(Path::new(&home).join(".config/rs2/secure-boot"))
}

fn random(b: &mut [u8]) {
    use std::io::Read;
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).expect("read /dev/urandom");
}

/// Write a file that only the user can read.
fn write_private(p: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p)?.write_all(data)
}

/// The key and its certificate, made when there is none yet.
fn key() -> Result<(Key, Vec<u8>), String> {
    let dir = directory()?;
    let (secret, cert) = (dir.join("rs2-secure-boot.key"), dir.join("rs2-secure-boot.cer"));
    let say = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    if !secret.exists() && !cert.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| say(&dir, e))?;
        let key = Key::generate(2048, &mut random);
        let mut serial = [0; 16];
        random(&mut serial);
        let c = sign::certificate(&key, "rs2 Secure Boot (own key)", &serial, "260101000000Z", "460101000000Z").ok_or("cannot make a certificate")?;
        write_private(&secret, &key.to_blob(CALG_RSA_SIGN, true).ok_or("cannot write the key")?).map_err(|e| say(&secret, e))?;
        std::fs::write(&cert, c).map_err(|e| say(&cert, e))?;
        eprintln!("made a Secure Boot key: {}", secret.display());
    }
    let blob = std::fs::read(&secret).map_err(|e| say(&secret, e))?;
    let (key, _) = Key::from_blob(&blob).filter(|k| k.0.is_private()).ok_or_else(|| format!("{}: not a key", secret.display()))?;
    Ok((key, std::fs::read(&cert).map_err(|e| say(&cert, e))?))
}

/// Put shim in front of the loader in the boot volume's `files`; what has
/// to be written for it goes to `tmp`.
pub fn boot_files(files: &mut Vec<(PathBuf, String)>, shim: &Path, tmp: &Path) -> Result<(), String> {
    let (first, manager) = (shim.join("bootx64.efi"), shim.join("mmx64.efi"));
    for f in [&first, &manager] {
        if !f.is_file() {
            return Err(format!("no {}: it is in EFI/boot of Ubuntu's desktop ISO (docs/SECURE-BOOT.md)", f.display()));
        }
    }
    let (key, cert) = key()?;
    let is = |d: &str| d.replace('\\', "/").trim_start_matches('/').eq_ignore_ascii_case("EFI/BOOT/BOOTX64.EFI");
    let boot = files.iter_mut().find(|(_, d)| is(d)).ok_or("no loader in the boot volume")?;
    let loader = std::fs::read(&boot.0).map_err(|e| e.to_string())?;
    let signed = sign::program(&loader, &key, &cert)?;
    boot.0 = first;
    std::fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    for (name, data) in [("GRUBX64.EFI", &signed), ("RS2KEY.CER", &cert)] {
        std::fs::write(tmp.join(name), data).map_err(|e| e.to_string())?;
    }
    // (Shim starts the file by this name.)
    files.push((tmp.join("GRUBX64.EFI"), "EFI/BOOT/GRUBX64.EFI".into()));
    files.push((manager, "EFI/BOOT/MMX64.EFI".into()));
    // For MokManager's "Enroll key from disk".
    files.push((tmp.join("RS2KEY.CER"), "RS2KEY.CER".into()));
    Ok(())
}

/// MokManager takes a certificate only from a file whose name ends in
/// ".cer" in lower case: the flags for that in RS2KEY.CER's directory entry
/// (Windows NT's, which UEFI's FAT driver knows).
pub fn lowercase_certificate(boot_volume: &mut [u8]) {
    let (entries, _) = boot_volume.as_chunks_mut::<32>();
    let e = entries.iter_mut().find(|e| e.starts_with(b"RS2KEY  CER")).expect("RS2KEY.CER in the boot volume");
    e[12] |= 0x18;
}

/// `\RS2\SECURE.LST`: the signed list of what the loader loads, which
/// boot/src/secure.rs reads. `files` are (name, contents).
pub fn list<'a>(files: impl Iterator<Item = (String, std::borrow::Cow<'a, [u8]>)>, seed: &[u8; 32]) -> Vec<u8> {
    let mut text = String::from("rs2 secure boot 1\n");
    for (name, data) in files {
        let mut h = rs2crypto::sha256::Sha256::new();
        h.add(&data);
        text.push_str(&format!("{} {name}\n", crate::hex(&h.end())));
    }
    let mut out = rs2crypto::ed25519::sign(seed, text.as_bytes()).to_vec();
    out.extend(text.as_bytes());
    out
}

/// The name the loader looks a file of the boot volume up by, if it loads it.
pub fn listed(dest: &str) -> Option<String> {
    let d = dest.replace('\\', "/").to_ascii_uppercase();
    let d = d.trim_start_matches('/').strip_prefix("RS2/")?;
    match d {
        "KERNEL" | "CMDLINE" | "MODULES.LOC" => Some(d.into()),
        _ => d.strip_prefix("MODULES/").map(Into::into),
    }
}
