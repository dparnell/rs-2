//! What CryptoAPI's software providers compute, for W32ADV (ADVAPI32,
//! docs/WIN32.md): RSA with the key blobs' formats, ECDSA, SHA-2, and the
//! symmetric ciphers with their modes. (SHA-1 and MD5 are rs2crypto's.)
//!
//! Not constant time: rs2 gives a program's keys to nobody but the
//! program, and has one user. Except [`ecdh`], whose secrets a server on the
//! net could measure.

#![no_std]

extern crate alloc;

pub mod big;
pub mod cipher;
pub mod ecdh;
pub mod ecdsa;
pub mod rsa;
pub mod sha2;

#[cfg(test)]
mod tests;

// PKCS #1 DigestInfos up to the hash.
pub const OID_MD5: &[u8] = &[0x30, 0x20, 0x30, 0x0c, 6, 8, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 2, 5, 5, 0, 4, 0x10];
pub const OID_SHA1: &[u8] = &[0x30, 0x21, 0x30, 9, 6, 5, 0x2b, 0x0e, 3, 2, 0x1a, 5, 0, 4, 0x14];
pub const OID_SHA256: &[u8] = &[0x30, 0x31, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1, 5, 0, 4, 0x20];
pub const OID_SHA384: &[u8] = &[0x30, 0x41, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2, 5, 0, 4, 0x30];
pub const OID_SHA512: &[u8] = &[0x30, 0x51, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3, 5, 0, 4, 0x40];
