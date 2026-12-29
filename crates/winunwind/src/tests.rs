use super::*;

const BASE: u64 = 0x1_4000_0000;
const STACK: u64 = 0x10_0000;
const RET: u64 = 0x1_4000_9999;
const CODE: u32 = 0x1000;
const INFO: u32 = 0x2000;

/// An image (code at 0x1000, unwind information at 0x2000) and a stack.
struct Mem {
    image: Vec<u8>,
    stack: Vec<u8>,
}

impl Memory for Mem {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let part = |m: &[u8], from: u64| m.get(addr.checked_sub(from)? as usize..)?.get(..buf.len()).map(<[u8]>::to_vec);
        match part(&self.image, BASE).or_else(|| part(&self.stack, STACK)) {
            Some(v) => {
                buf.copy_from_slice(&v);
                true
            }
            None => false,
        }
    }
}

impl Mem {
    fn new(code: &[u8], info: &[u8]) -> Mem {
        let mut image = vec![0xcc; 0x3000];
        image[CODE as usize..][..code.len()].copy_from_slice(code);
        image[INFO as usize..][..info.len()].copy_from_slice(info);
        Mem { image, stack: vec![0; 0x4000] }
    }
    fn put(&mut self, at: u64, v: u64) {
        self.stack[(at - STACK) as usize..][..8].copy_from_slice(&v.to_le_bytes());
    }
}

fn func(len: usize) -> Function {
    Function { begin: CODE, end: CODE + len as u32, unwind: INFO }
}

const RBX: usize = 3;
const RBP: usize = 5;
const RSI: usize = 6;

/// push rbx; push rsi; sub rsp, 0x28; nop; add rsp, 0x28; pop rsi;
/// pop rbx; ret
const SIMPLE: &[u8] = &[0x53, 0x56, 0x48, 0x83, 0xec, 0x28, 0x90, 0x48, 0x83, 0xc4, 0x28, 0x5e, 0x5b, 0xc3];

/// Its state after each instruction: every one must unwind to the same
/// caller, whether in the prologue, the body or the epilogue.
#[test]
fn every_instruction_of_a_function() {
    let info = [1 | EHANDLER << 3, 6, 3, 0, 6, 0x42, 2, 0x60, 1, 0x30, 0, 0, 0x34, 0x12, 0, 0];
    let mut m = Mem::new(SIMPLE, &info);
    let top = STACK + 0x1000;
    m.put(top, RET);
    m.put(top - 8, 0xb0b);
    m.put(top - 16, 0x515);
    let f = func(SIMPLE.len());
    // (offset, RSP, are RBX and RSI the function's own by now?)
    let states = [
        (0, top, false, false),
        (1, top - 8, false, false),
        (2, top - 16, false, false),
        (6, top - 16 - 0x28, true, true),
        (7, top - 16 - 0x28, true, true),
        (11, top - 16, true, true),
        (12, top - 8, true, false),
        (13, top, false, false),
    ];
    for (off, sp, bx, si) in states {
        let mut r = Regs { rip: BASE + CODE as u64 + off, ..Default::default() };
        r.gpr[RSP] = sp;
        r.gpr[RBX] = if bx { 1 } else { 0xb0b };
        r.gpr[RSI] = if si { 1 } else { 0x515 };
        let fr = virtual_unwind(&m, BASE, &f, &mut r).unwrap();
        assert_eq!((r.rip, r.gpr[RSP], r.gpr[RBX], r.gpr[RSI]), (RET, top + 8, 0xb0b, 0x515), "at {off}");
        assert_eq!(fr.establisher, sp, "at {off}");
        // Its handler covers the body only.
        let h = Handler { flags: EHANDLER, rva: 0x1234, data: INFO + 16 };
        assert_eq!(fr.handler, (off == 6).then_some(h), "at {off}");
    }
}

/// push rbp; sub rsp, 0x1000 (large); lea rbp, [rsp+0x80]; movaps
/// [rbp-0x80+0x20], xmm6; mov [frame+0x30], rbx; then RSP moves (alloca).
#[test]
fn frame_register() {
    let info = [
        1, 0x20, 8, 0x85, // frame RBP, offset 0x80
        0x20, 0x34, 6, 0, // SAVE_NONVOL rbx at 0x30
        0x1c, 0x68, 2, 0, // SAVE_XMM128 xmm6 at 0x20
        0x10, 0x03, // SET_FPREG
        8, 0x01, 0x00, 0x02, // ALLOC_LARGE 0x1000
    ];
    let mut info = info.to_vec();
    info.extend([1, 0x50]); // PUSH_NONVOL rbp: the 8th slot
    let mut m = Mem::new(&[0x90; 0x40], &info);
    let frame = STACK + 0x800;
    m.put(frame + 0x30, 0xb0b);
    m.put(frame + 0x20, 0x66);
    m.put(frame + 0x28, 0x77);
    m.put(frame + 0x1000, 0xeb9);
    m.put(frame + 0x1008, RET);
    let mut r = Regs { rip: BASE + CODE as u64 + 0x30, ..Default::default() };
    r.gpr[RBP] = frame + 0x80;
    r.gpr[RSP] = frame - 0x300;
    let fr = virtual_unwind(&m, BASE, &func(0x40), &mut r).unwrap();
    assert_eq!(fr, Frame { establisher: frame, handler: None });
    assert_eq!((r.rip, r.gpr[RSP], r.gpr[RBX], r.gpr[RBP]), (RET, frame + 0x1010, 0xb0b, 0xeb9));
    assert_eq!(r.xmm[6], 0x77 << 64 | 0x66);
    // Before the frame register is set, RSP is the frame.
    let mut r = Regs { rip: BASE + CODE as u64 + 9, ..Default::default() };
    r.gpr[RSP] = frame;
    r.gpr[RBP] = 1;
    let fr = virtual_unwind(&m, BASE, &func(0x40), &mut r).unwrap();
    assert_eq!((fr.establisher, r.rip, r.gpr[RBP]), (frame, RET, 0xeb9));
}

/// A part of a function split off, whose information goes on with the
/// function's own.
#[test]
fn chained() {
    let mut info = vec![1 | CHAININFO << 3, 0, 0, 0];
    for v in [0x500u32, 0x600, INFO + 0x40] {
        info.extend(v.to_le_bytes());
    }
    info.resize(0x40, 0);
    info.extend([1 | UHANDLER << 3, 5, 2, 0, 5, 0x32, 1, 0x30, 0x78, 0x56, 0, 0]);
    let mut m = Mem::new(&[0x90; 16], &info);
    let sp = STACK + 0x100;
    m.put(sp + 0x20, 0xb0b);
    m.put(sp + 0x28, RET);
    let mut r = Regs { rip: BASE + CODE as u64 + 1, ..Default::default() };
    r.gpr[RSP] = sp;
    let fr = virtual_unwind(&m, BASE, &func(16), &mut r).unwrap();
    assert_eq!((r.rip, r.gpr[RSP], r.gpr[RBX]), (RET, sp + 0x30, 0xb0b));
    assert_eq!(fr.handler, Some(Handler { flags: UHANDLER, rva: 0x5678, data: INFO + 0x4c }));
}

/// A jump inside the function is not an epilogue, one out of it is.
#[test]
fn jumps() {
    let info = [1, 0, 1, 0, 0, 0x02, 0, 0]; // sub rsp, 8
    for (rel, out) in [(0x02u8, false), (0x20, true)] {
        let mut m = Mem::new(&[0xeb, rel, 0x90, 0x90, 0x90, 0x90], &info);
        let sp = STACK + 0x100;
        m.put(sp, RET);
        m.put(sp + 8, RET + 1);
        let mut r = Regs { rip: BASE + CODE as u64, ..Default::default() };
        r.gpr[RSP] = sp;
        virtual_unwind(&m, BASE, &func(6), &mut r).unwrap();
        assert_eq!(r.rip, if out { RET } else { RET + 1 });
    }
}

#[test]
fn table() {
    let mut m = Mem::new(&[], &[]);
    for (i, v) in [0x10u32, 0x20, 1, 0x20, 0x28, 2, 0x40, 0x50, 3].iter().enumerate() {
        m.image[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    let find = |pc| lookup(&m, BASE, 36, pc).map(|f| f.1.unwind);
    assert_eq!([0, 0x10, 0x1f, 0x20, 0x28, 0x40, 0x4f, 0x50].map(find), [None, Some(1), Some(1), Some(2), None, Some(3), Some(3), None]);
}

/// Unreadable memory and nonsense end in None, not a loop or a panic.
#[test]
fn damaged() {
    let mut r = Regs { rip: BASE + CODE as u64, ..Default::default() };
    let m = Mem::new(&[0x90; 16], &[1, 0, 1, 0, 0, 0x00]);
    assert_eq!(virtual_unwind(&m, BASE, &func(16), &mut r), None);
    // A chain that leads back to itself.
    let mut info = vec![1 | CHAININFO << 3, 0, 0, 0];
    for v in [CODE, CODE + 16, INFO] {
        info.extend(v.to_le_bytes());
    }
    let m = Mem::new(&[0x90; 16], &info);
    r.gpr[RSP] = STACK;
    assert_eq!(virtual_unwind(&m, BASE, &func(16), &mut r), None);
}
