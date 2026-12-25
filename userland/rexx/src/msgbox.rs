//! RXMESSAGEBOX: WinMessageBox from a REXX procedure. As in IBM's
//! REXX.DLL and OREXX.DLL, it is there only in Presentation Manager
//! processes (PMREXX, PM programs that call RexxStart), and PMWIN is
//! loaded when it is first used, so other programs never load PM.

use core::ptr::{null, null_mut};

use os2::*;

/// PIB_ulType of a Presentation Manager process.
const PT_PM: u32 = 3;
const HWND_DESKTOP: u32 = 1;

/// The PMWIN entry points, looked up by ordinal.
#[derive(Clone, Copy)]
struct Pm {
    initialize: extern "C" fn(u32) -> u32,
    terminate: extern "C" fn(u32) -> u32,
    create_queue: extern "C" fn(u32, i32) -> u32,
    destroy_queue: extern "C" fn(u32) -> u32,
    message_box: extern "C" fn(u32, u32, *const u8, *const u8, u32, u32) -> u32,
}

static mut PM: Option<Pm> = None;

fn pm() -> Option<Pm> {
    if let Some(p) = unsafe { PM } {
        return Some(p);
    }
    let mut h = 0u32;
    if unsafe { DosLoadModule(null_mut(), 0, c"PMWIN".as_ptr() as *const u8, &mut h) } != 0 {
        return None;
    }
    let entry = |ord: u32| {
        let mut p = 0usize;
        if unsafe { DosQueryProcAddr(h, ord, null(), &mut p) } != 0 || p == 0 { None } else { Some(p) }
    };
    let (init, term, create, destroy, mbox) = (entry(763)?, entry(888)?, entry(716)?, entry(726)?, entry(789)?);
    let p = unsafe {
        Pm {
            initialize: core::mem::transmute(init),
            terminate: core::mem::transmute(term),
            create_queue: core::mem::transmute(create),
            destroy_queue: core::mem::transmute(destroy),
            message_box: core::mem::transmute(mbox),
        }
    };
    unsafe { PM = Some(p) };
    Some(p)
}

fn is_pm() -> bool {
    let mut tib: *mut Tib = null_mut();
    let mut pib: *mut Pib = null_mut();
    unsafe { DosGetInfoBlocks(&mut tib, &mut pib) };
    !pib.is_null() && unsafe { (*pib).ultype } == PT_PM
}

/// Show the box (without `title`, PM's own caption) and return the MBID_*
/// of the button pressed; None in a process that is not a PM one.
pub fn show(text: &[u8], title: Option<&[u8]>, style: u32) -> Option<u32> {
    if !is_pm() {
        return None;
    }
    let pm = pm()?;
    let text = crate::host::cz(text);
    let title = title.map(crate::host::cz);
    let caption = title.as_ref().map_or(null(), |t| t.as_ptr());
    // Other activities run while the box is up.
    #[cfg(orexx)]
    crate::oohost::unlock();
    // The REXX thread of PMREXX has no message queue. A thread that has
    // one (a PM program calling REXX from its window procedure) keeps its
    // own: WinCreateMsgQueue fails there.
    let hab = (pm.initialize)(0);
    let hmq = if hab != 0 { (pm.create_queue)(hab, 0) } else { 0 };
    let id = (pm.message_box)(HWND_DESKTOP, 0, text.as_ptr(), caption, 0, style);
    if hmq != 0 {
        (pm.destroy_queue)(hmq);
        (pm.terminate)(hab);
    }
    #[cfg(orexx)]
    crate::oohost::lock();
    Some(id)
}
