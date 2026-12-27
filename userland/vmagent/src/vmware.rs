//! VMware: GuestRPC and copy/paste (guestagent::vmware) over the
//! backdoor, whose calls VMWARE.KMD makes (`\DEV\VMWARE$`, IOCtl 0x80/1;
//! modules/vmware). The reader thread polls the host's TCLO
//! channels; the main thread answers the host's requests for the guest's
//! text. Both use the protocol state under a mutex semaphore.

use core::cell::UnsafeCell;

use guestagent::text;
use guestagent::vmware::{Agent, Backdoor, Event, Regs};

use crate::port;

const DEVICE: &[u8] = b"\\DEV\\VMWARE$\0";
/// How long a call waits for a driver that ended (one in a process of its
/// own is started again at once, the first time).
const BACK_MS: u32 = 2000;

/// The device, and whether the driver was gone at the last call. The
/// conversation with the host is the agent's, not the driver's: with
/// another driver it goes on where it was.
struct Port(u32, bool);

impl Port {
    fn call_driver(&self, p: &mut [u8; 24]) -> u32 {
        let (mut cbp, mut cbd) = (24u32, 0u32);
        unsafe { os2::DosDevIOCtl(self.0, 0x80, 1, p.as_mut_ptr(), 24, &mut cbp, core::ptr::null_mut(), 0, &mut cbd) }
    }

    fn reopen(&mut self) -> bool {
        // (Waited for once: after that the driver may be gone for good.)
        let mut left = if self.1 { 0 } else { BACK_MS };
        self.1 = true;
        loop {
            if let Some(h) = port::open(DEVICE) {
                unsafe { os2::DosClose(self.0) };
                *self = Port(h, false);
                crate::note("the driver is back");
                return true;
            }
            if left == 0 {
                return false;
            }
            unsafe { os2::DosSleep(50) };
            left -= 50;
        }
    }
}

impl Backdoor for Port {
    fn call(&mut self, r: Regs) -> Regs {
        let mut p = [0u8; 24];
        for (i, v) in [r.eax, r.ebx, r.ecx, r.edx, r.esi, r.edi].iter().enumerate() {
            p[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut rc = self.call_driver(&mut p);
        if rc == port::GONE && self.reopen() {
            rc = self.call_driver(&mut p);
        }
        if rc != 0 {
            // As a host that does not answer: no status bits.
            return Regs { eax: u32::MAX, ..r };
        }
        let w = |i: usize| u32::from_le_bytes([p[4 * i], p[4 * i + 1], p[4 * i + 2], p[4 * i + 3]]);
        Regs { eax: w(0), ebx: w(1), ecx: w(2), edx: w(3), esi: w(4), edi: w(5) }
    }
}

pub struct VMware {
    mtx: u32,
    inner: UnsafeCell<(Port, Agent)>,
}

// The state is only touched with the mutex semaphore held.
unsafe impl Sync for VMware {}

/// The backdoor's version through `\DEV\VMWARE$` (GETVERSION), for
/// `/TEST`: None without the device or a backdoor.
pub fn backdoor_version() -> Option<u32> {
    let mut port = Port(port::open(DEVICE)?, false);
    // GETVERSION (10) echoes the magic number in EBX.
    let r = port.call(Regs { ebx: !0x564d_5868, ecx: 10, ..Regs::default() });
    unsafe { os2::DosClose(port.0) };
    (r.ebx == 0x564d_5868).then_some(r.eax)
}

impl VMware {
    pub fn open() -> Option<VMware> {
        let mut port = Port(port::open(DEVICE)?, false);
        // QEMU's vmport answers the backdoor but has no GuestRPC.
        if !Agent::probe(&mut port) {
            unsafe { os2::DosClose(port.0) };
            return None;
        }
        let mut mtx = 0;
        unsafe { os2::DosCreateMutexSem(core::ptr::null(), &mut mtx, 0, 0) };
        Some(VMware { mtx, inner: UnsafeCell::new((port, Agent::new())) })
    }

    fn with<R>(&self, f: impl FnOnce(&mut Port, &mut Agent) -> R) -> R {
        unsafe { os2::DosRequestMutexSem(self.mtx, u32::MAX) };
        let (p, a) = unsafe { &mut *self.inner.get() };
        let r = f(p, a);
        unsafe { os2::DosReleaseMutexSem(self.mtx) };
        r
    }

    pub fn start(&self) {}

    /// The guest's clipboard changed: version 1 gives it to the host now
    /// (version 4 waits for the host to ask).
    pub fn local_changed(&self, t: Option<&[u8]>) {
        let utf8 = t.map(|t| text::to_utf8(crate::code_page(), t));
        self.with(|p, a| {
            if a.version == 1 {
                a.send_clipboard(p, utf8.as_deref());
            }
        });
    }

    pub fn reply(&self, t: Option<&[u8]>) {
        let utf8 = t.map(|t| text::to_utf8(crate::code_page(), t));
        self.with(|p, a| a.send_clipboard(p, utf8.as_deref()));
    }

    pub fn read_loop(&self) {
        let mut delay = 0u32;
        loop {
            let (events, busy) = self.with(|p, a| a.poll(p));
            for e in events {
                match e {
                    Event::HostText(t) => {
                        self.with(|_, a| a.note_host_text(&t));
                        crate::host_text(text::from_utf8(crate::code_page(), &t));
                    }
                    Event::HostRequest => crate::host_request(),
                    Event::Ready(_) => crate::host_ready(),
                }
            }
            // open-vm-tools' back-off: 10, 20, 40, 80, 100 ms.
            delay = if busy { 0 } else { (delay * 2).clamp(10, 100) };
            unsafe { os2::DosSleep(delay.max(1)) };
        }
    }
}
