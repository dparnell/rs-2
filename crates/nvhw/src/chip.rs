//! Which GPU it is, from PMC_BOOT_42.

/// `NV_PMC_BOOT_0` and `NV_PMC_BOOT_42`.
pub const BOOT_0: u32 = 0;
pub const BOOT_42: u32 = 0xa00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// GTX 16, RTX 20.
    Turing,
    /// RTX 30.
    Ampere,
    /// RTX 40.
    Ada,
    /// RTX 50.
    Blackwell,
}

/// How GSP-RM is started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootPath {
    /// FWSEC from the VBIOS on the GSP, then the Booter on SEC2.
    Booter,
    /// A signed image handed to the security processor (FSP), which
    /// authenticates and starts it.
    Fsp,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Turing => "Turing",
            Family::Ampere => "Ampere",
            Family::Ada => "Ada",
            Family::Blackwell => "Blackwell",
        }
    }

    pub fn boot_path(self) -> BootPath {
        match self {
            Family::Blackwell => BootPath::Fsp,
            _ => BootPath::Booter,
        }
    }

    /// The version of FWSEC's descriptor this family's GSP can start.
    pub fn fwsec_version(self) -> u8 {
        if self == Family::Turing { 2 } else { 3 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub family: Family,
    pub name: &'static str,
    /// Architecture and implementation: 0x194 is AD104.
    pub id: u32,
    pub major: u8,
    pub minor: u8,
}

/// The consumer chips with a GSP. GA100 and the other data centre chips
/// boot differently and are left out.
const CHIPS: &[(u32, Family, &str)] = &[
    (0x162, Family::Turing, "TU102"),
    (0x164, Family::Turing, "TU104"),
    (0x166, Family::Turing, "TU106"),
    (0x167, Family::Turing, "TU117"),
    (0x168, Family::Turing, "TU116"),
    (0x172, Family::Ampere, "GA102"),
    (0x173, Family::Ampere, "GA103"),
    (0x174, Family::Ampere, "GA104"),
    (0x176, Family::Ampere, "GA106"),
    (0x177, Family::Ampere, "GA107"),
    (0x192, Family::Ada, "AD102"),
    (0x193, Family::Ada, "AD103"),
    (0x194, Family::Ada, "AD104"),
    (0x196, Family::Ada, "AD106"),
    (0x197, Family::Ada, "AD107"),
    (0x1b2, Family::Blackwell, "GB202"),
    (0x1b3, Family::Blackwell, "GB203"),
    (0x1b5, Family::Blackwell, "GB205"),
    (0x1b6, Family::Blackwell, "GB206"),
    (0x1b7, Family::Blackwell, "GB207"),
];

/// Architecture and implementation in PMC_BOOT_42.
pub fn id(boot42: u32) -> u32 {
    boot42 >> 20 & 0x3ff
}

pub fn identify(boot42: u32) -> Option<Chip> {
    if crate::is_error(boot42) {
        return None;
    }
    let id = id(boot42);
    let &(_, family, name) = CHIPS.iter().find(|c| c.0 == id)?;
    Some(Chip { family, name, id, major: (boot42 >> 16 & 0xf) as u8, minor: (boot42 >> 12 & 0xf) as u8 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips() {
        let c = identify(0x194a_1000).unwrap();
        assert_eq!((c.name, c.family, c.major, c.minor), ("AD104", Family::Ada, 0xa, 1));
        let c = identify(0x1b3a_1000).unwrap();
        assert_eq!((c.name, c.family.boot_path()), ("GB203", BootPath::Fsp));
        assert_eq!(identify(0x1700_0000), None); // GA100
        assert_eq!(identify(0x1400_0000), None); // GV100
        assert_eq!(identify(u32::MAX), None);
        assert_eq!(identify(0xbadf_5040), None);
    }
}
