//! Kernel APIs called from 64-bit code (docs/API64.md).
//!
//! 64-bit programs call the same gate stubs as 32-bit ones, from long mode,
//! with the System V convention: arguments in RDI, RSI, RDX, RCX, R8, R9,
//! then on the stack above the return address; the result in RAX.
//!
//! In the 64-bit API ULONG stays 32 bits and pointers are 64 bits, so a
//! call whose arguments and buffers hold no pointers runs the 32-bit
//! implementation unchanged (`Ctx` reads the argument registers). Calls
//! that return a pointer through an argument (`DosQueryProcAddr`'s PPFN)
//! run it too and get the pointer's upper half written as 0 (what they
//! return is below 4 GB). Calls with pointers inside their structures have
//! their own versions here, or are not available yet: they return
//! ERROR_CALL_NOT_IMPLEMENTED.
//!
//! Memory above 4 GB (the 64-bit arena, vm64.rs): DosAllocMem with
//! OBJ_ANY allocates there, and DosFreeMem, DosSetMem and DosQueryMem work
//! there. Calls listed in `HIGH_OK` take pointers above 4 GB in all their
//! pointer arguments (their code uses `Ctx::uptr`). For any other call given
//! one (`PTR_ARGS` says which arguments are pointers) the argument is an
//! address in a window that `Ctx::read` and `Ctx::write` take back to the
//! pointer (`Ctx::high_args`), so a 32-bit implementation never sees a
//! truncated one.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{err, Ctx, Handler};
use crate::arch::gdt::{TIB_SEL, USER_CS64, USER_DS};
use crate::arch::idt::TrapFrame;
use crate::smp;
use crate::task::process::{self, info64_base, TIB64_0};
use crate::task::thread::{State, Thread};
use crate::task::Process;
use crate::vm::{self, pag, SegKind};

/// DOSCALLS entries whose 32-bit implementation is right for 64-bit
/// callers as it is.
const PLAIN: &[u16] = &[
    // Files and directories.
    110, 218, 219, 220, 221, 223, 224, 225, 226, 228, 239, 254, 255, 256, 257, 258, 259, 260, 261, 263, 264, 265, 269,
    270, 271, 272, 273, 274, 275, 276, 277, 278, 279, 281, 282, 284, 285, 287, 372, 382, 209, 210, 222, 428, 639, 981,
    986, 988, 989,
    // Named pipes.
    240, 241, 242, 243, 244, 245, 248, 249, 250, 251, 252, 253,
    // Memory.
    304, 305, 306, 302, 303, 344, 346, 347, 455,
    // Semaphores (event, mutex).
    324, 325, 326, 327, 328, 329, 330, 331, 332, 333, 334, 335, 336,
    // Processes and threads.
    111, 113, 229, 232, 233, 234, 235, 236, 237, 238, 280, 283, 349, 378, 379, 380, 381, 415, 418, 460,
    // Modules.
    318, 319, 320, 322, 323, 353, 572, 586, 873, 874,
    // Time, information, national language support.
    288, 447, 212, 230, 286, 289, 290, 291, 292, 348, 350, 351, 362, 363, 395, 396, 397, 398,
    // Queues.
    661, 662, 663, 664, 665, 666, 667, 668,
];

/// Entries for 64-bit Windows programs alone (their W32KERN calls these
/// with the 32-bit structures; the 64-bit C headers' have wider handles).
const WIN64_ONLY: &[u16] = &[317, 337, 339, 340, 360, 368];

/// VIOCALLS and KBDCALLS entries 64-bit code may call (Win64's console):
/// the 16-bit calls' arguments, each in a 64-bit register or stack slot,
/// pointers flat. Their code reads them through `Ctx`, which knows no
/// pointer above 4 GB.
const VIO_KBD: &[(u8, u16)] = &[
    (1, 7), (1, 9), (1, 10), (1, 13), (1, 15), (1, 19), (1, 21), (1, 22), (1, 24), (1, 26), (1, 27), (1, 32), (1, 47),
    (1, 48), (1, 53), (2, 4), (2, 13), (2, 22),
];

/// The RS2API module (loader::gate's numbering).
const RS2API: u8 = 8;

/// The RS2API entries 64-bit code may call (rs2libc, docs/STD64.md) and
/// their pointer arguments for `high_args`. The buffers of the
/// socket transfers may be anywhere.
const RS2API_PTR_ARGS: &[(u16, u16)] = &[
    (12, 0b110),       // Rs2VioReadScreen(sid, state, cells, cb)
    (14, 0b10),        // Rs2VioKey(sid, key)
    (16, 0),           // Rs2VioControl(sid, cmd, arg)
    (17, 0b1_0000),    // Rs2VioReadHistory(sid, end, lines, cols, cells, cb)
    (19, 0b10),        // Rs2PtyWait(sid, changes, ms)
    (200, 0b10),       // Rs2NetQueryIface(index, info, cb)
    (201, 0b1000),     // Rs2SockCreate(domain, type, protocol, ps)
    (202, 0b10),       // Rs2SockBind(s, addr, cb)
    (203, 0),          // Rs2SockListen(s, backlog)
    (204, 0b110),      // Rs2SockAccept(s, peer, ps)
    (205, 0b10),       // Rs2SockConnect(s, addr, cb)
    (206, 0b1_0000),   // Rs2SockSend(s, buf, cb, flags, sent)
    (207, 0b1_0000),   // Rs2SockRecv(s, buf, cb, flags, got)
    (208, 0b11_0000),  // Rs2SockSendTo(s, buf, cb, flags, to, sent)
    (209, 0b11_0000),  // Rs2SockRecvFrom(s, buf, cb, flags, from, got)
    (210, 0),          // Rs2SockShutdown(s, how)
    (211, 0),          // Rs2SockClose(s)
    (212, 0b10_0001),  // Rs2SockSelect(socks, nread, nwrite, nexcept, ms, nready)
    (213, 0b100),      // Rs2SockIoctl(s, cmd, arg)
    (214, 0b1000),     // Rs2SockSetOpt(s, level, opt, val, cb)
    (215, 0b1_1000),   // Rs2SockGetOpt(s, level, opt, val, cb)
    (216, 0b100),      // Rs2SockGetName(s, peer, addr)
    (217, 0b1011),     // Rs2NetResolve(name, addrs, max, count)
    (4, 0b1),          // Rs2DebugTrace(psz): a line on the serial port
    (421, 0),          // Rs2Win16Selector(op, sel, value): no pointers but op 11's
    (27, 0b100),       // Rs2PowerControl(fn, param, pBuf, cb)
    (28, 0),           // Rs2TakeStartControl()
    (29, 0b100),       // Rs2TimeZone(fn, fl, pBuf, cb)
    (218, 0),          // Rs2SockCancel(s)
    (219, 0b101),      // Rs2NetQuerySockets(info, max, count)
    (220, 0),          // Rs2SockTake(s)
    (221, 0),          // Rs2SockRelease(s)
    (240, 0b1_1010),   // Rs2NetControl(fn, pIn, cbIn, pOut, pcbOut)
    (433, 0b1),        // Rs2W32Modules(pBuf, cMax)
    (434, 0b1),        // Rs2W32AllocAt(addr, cb, fl)
    (435, 0b1),        // Rs2W32DebugRaise(pRecord)
    (30, 0b101),       // Rs2QueryProcessInfo(pBuf, cb, pcbNeeded)
    (31, 0b1010),      // Rs2QueryThreadInfo(pid, pBuf, cb, pcbNeeded)
    (436, 0b10_0000),  // Rs2W32ProcessMemory(pid, addr, pBuf, cb, fWrite, pcbDone)
    (437, 0b1110),     // Rs2W32QueryMemEx(pid, addr, pcb, pFlag)
    (438, 0b110),      // Rs2W32ModuleExports(hmte, pszPrefix, pBuf, cb)
    (439, 0b1_1010),   // Rs2W32PeekPipe(hf, pBuf, cb, pcbRead, pcbAvail)
    (440, 0b10),       // Rs2W32ThreadContext(tid, pContext, fSet): x64's CONTEXT
    (441, 0b100),      // Rs2W32SuspendThread(tid, fResume, pcPrev)
    (442, 0b10),       // Rs2W32FileId(hf, pid)
    (443, 0b1),        // Rs2W32PatchCode(addr, cb, fWrite)
    (444, 0b1_0010),   // Rs2W32AllocMemEx(pid, addr, cb, fl, pBase)
    (445, 0),          // Rs2W32KillProcess(pid, code)
    (446, 0),          // Rs2W32Stacks(pid)
    (447, 0),          // Rs2W32PostSem(pid, hev)
    (448, 0b1),        // Rs2W64Init(pfnDispatcher) (api/win64.rs)
    (449, 0),          // Rs2W64Continue(pContext): any address
    (450, 0),          // Rs2W64Unhandled(pRecord, pContext): any address
    (452, 0b10),       // Rs2W32FilePath(hf, pBuf, cb)
    (453, 0b100),      // Rs2W32PipePid(hf, fServer, pPid)
    (460, 0),          // Rs2W64Reserve(ppv, addr, cb, fl): any address
    (461, 0),          // Rs2W64QueryMem(addr, pInfo): any address
    (462, 0),          // Rs2W32NoAccess(addr, cb): any address
    (710, 0),          // Rs2GpuOpen(phgpu) (api/gpu.rs: any address)
    (300, 0),          // Rs2AudioQuery(pulDevices) (api/audio.rs: any address)
    (301, 0),          // Rs2AudioOpen(rate, channels, bits, phStream)
    (302, 0),          // Rs2AudioWrite(hStream, pData, cb)
    (303, 0),          // Rs2AudioQueryPos(hStream, pulBytes)
    (304, 0),          // Rs2AudioDrain(hStream, ms)
    (305, 0),          // Rs2AudioStop(hStream)
    (306, 0),          // Rs2AudioClose(hStream)
    (307, 0),          // Rs2AudioSetVolume(hStream, volume)
    (308, 0),          // Rs2AudioPause(hStream, fPause)
    (309, 0),          // Rs2AudioOpenInput(rate, channels, bits, phStream)
    (310, 0),          // Rs2AudioRead(hStream, pData, cb, ms, pcbRead)
    (312, 0),          // Rs2AudioSetInput(source, pTaken)
    (711, 0),          // Rs2GpuClose(hgpu)
    (712, 0),          // Rs2GpuIoctl(hgpu, request, arg)
    (713, 0),          // Rs2SvgaOpen(phsvga) (api/svga.rs: any address)
    (714, 0),          // Rs2SvgaClose(hsvga)
    (715, 0),          // Rs2SvgaIoctl(hsvga, request, arg)
    (720, 0),          // Rs2Poll(items, count, ms, pready): any address
    (721, 0),          // Rs2PipeNowait(hf, on)
    (722, 0),          // Rs2VmMap(ppv, hint, cb, prot, fixed): any address
    (723, 0),          // Rs2VmUnmap(pv, cb)
    (724, 0),          // Rs2VmProtect(pv, cb, prot)
    (725, 0),          // Rs2VmDiscard(pv, cb)
    (726, 0),          // Rs2InterruptThread(tid)
    (727, 0),          // Rs2SetExceptionStack(end)
    (728, 0),          // Rs2SignalThread(tid)
    (729, 0),          // Rs2MapFile(ppv, hf, off, cb, fl)
    (730, 0),          // Rs2SyncFile(pv, cb)
    (731, 0),          // Rs2UnmapFile(pv, cb)
    (732, 0),          // Rs2FsChanges(pseq, buf, cb, pcb, ms)
    (733, 0b100),      // Rs2SockAcceptInto(s, into, peer)
    (734, 0b10),       // Rs2SockConnectEx(s, addr, cb)
    (735, 0),          // Rs2ChildSignal(on)
    (736, 0b10),       // Rs2PtyOpen(size, psid)
    (737, 0b1000),     // Rs2DupFileHandle(pidFrom, hf, pidTo, phfNew)
    (738, 0),          // Rs2MapShared(ppv, addr, cb, prot)
    (739, 0),          // Rs2MemBase(pid, addr)
    (740, 0),          // Rs2Linux(op, pIn, cbIn, pOut, cbOut, pcbActual)
    (741, 0b10),       // Rs2W32PipeRoom(hf, pcb)
    (742, 0b10),       // Rs2FileHandles(hf, pcHandles)
    (743, 0b101),      // Rs2SharedNames(pszPrefix, index, pBuf, cb)
    // DRVHOST's (drvproc.rs, rs2_ddk::process): any address.
    (810, 0),
    (811, 0),
    (812, 0),
    (813, 0),
    (814, 0),
    (815, 0),
    (816, 0),
    (817, 0),
    (818, 0),
    (819, 0),
    (820, 0),
    (821, 0),
    (822, 0),
    (823, 0),
    (824, 0),
    (825, 0),
    (826, 0),
    (827, 0),
    (828, 0),
    (829, 0),
    (830, 0),
    (831, 0),
    (832, 0),
    (833, 0),
    (834, 0),
    (835, 0),
    (836, 0),
    (837, 0),
    (838, 0),
    (839, 0),
    (840, 0),
    (841, 0),
    (842, 0),
    (843, 0),
    (844, 0),
    // SMBHOST's (fs/redirproc.rs, smb::remote::ord): any address.
    (850, 0),
    (851, 0),
    (852, 0),
    (853, 0),
    (854, 0),
    (855, 0),
];

/// Entries that return a pointer through argument `n`: the 32-bit
/// implementation writes its low half, the high half is set to 0.
const PTR_OUT: &[(u16, usize)] = &[
    (227, 1), // DosScanEnv(psz, ppszValue)
    (300, 0), // DosAllocSharedMem(ppb, psz, cb, fl)
    (301, 0), // DosGetNamedSharedMem(ppb, psz, fl)
    (321, 3), // DosQueryProcAddr(hmod, ord, psz, ppfn)
    (345, 1), // DosSubAllocMem(pbBase, ppb, cb)
    (352, 3), // DosGetResource(hmod, type, name, ppb)
    (454, 1), // DosAllocThreadLocalMemory(cb, ppul)
    (661, 3), // DosReadQueue(hq, preq, pcb, ppbuf, ...)
    (665, 3), // DosPeekQueue(hq, preq, pcb, ppbuf, ...)
];

/// The handler for a 64-bit call of DOSCALLS `ordinal` (other modules:
/// none yet), or None if 64-bit programs cannot call it.
pub fn handler(module: u8, ordinal: u16) -> Option<Handler> {
    if module == RS2API {
        return RS2API_PTR_ARGS.iter().any(|p| p.0 == ordinal).then(|| super::doscalls::handler(module, ordinal)).flatten();
    }
    if VIO_KBD.contains(&(module, ordinal)) {
        return super::doscalls::handler(module, ordinal);
    }
    if module != 0 {
        return None;
    }
    match ordinal {
        299 => return Some(dos_alloc_mem64),
        304 => return Some(dos_free_mem64),
        305 => return Some(dos_set_mem64),
        306 => return Some(dos_query_mem64),
        311 => return Some(dos_create_thread64),
        318 => return Some(dos_load_module64),
        319 => return Some(dos_query_module_handle64),
        354 => return Some(super::exceptions64::dos_set_exception_handler),
        355 => return Some(super::exceptions64::dos_unset_exception_handler),
        356 => return Some(super::exceptions64::dos_raise_exception),
        357 => return Some(super::exceptions64::dos_unwind_exception),
        LOAD_MODULE32 => return Some(super::module::dos_load_module),
        312 => return Some(dos_get_info_blocks64),
        _ => {}
    }
    if PLAIN.contains(&ordinal) || WIN64_ONLY.contains(&ordinal) || PTR_OUT.iter().any(|p| p.0 == ordinal) {
        return super::doscalls::handler(module, ordinal);
    }
    None
}

/// The pointer arguments of each DOSCALLS entry 64-bit code may call
/// (bit n: argument n, left to right, is a pointer).
const PTR_ARGS: &[(u16, u16)] = &[
    (110, 0b1),        // DosForceDelete(psz)
    (218, 0b100),      // DosSetFileInfo(hf, level, pInfo, cb)
    (219, 0b101),      // DosSetPathInfo(psz, level, pInfo, cb, fl)
    (223, 0b101),      // DosQueryPathInfo(psz, level, pInfo, cb)
    (224, 0b110),      // DosQueryHType(hf, pType, pAttr)
    (225, 0b1),        // DosQueryVerify(pf)
    (226, 0b1),        // DosDeleteDir(psz)
    (228, 0b1110),     // DosSearchPath(fl, pszPath, pszFile, pBuf, cb)
    (239, 0b11),       // DosCreatePipe(phfRead, phfWrite, cb)
    (255, 0b1),        // DosSetCurrentDir(psz)
    (256, 0b1000),     // DosSetFilePtr(hf, ib, method, pibActual)
    (258, 0b11),       // DosCopy(pszOld, pszNew, opt)
    (259, 0b1),        // DosDelete(psz)
    (260, 0b10),       // DosDupHandle(hf, phf)
    (261, 0b1110),     // DosEditName(level, pszSource, pszEdit, pszTarget, cb)
    (264, 0b101011),   // DosFindFirst(psz, phdir, attr, pbuf, cb, pcFound, level)
    (265, 0b1010),     // DosFindNext(hdir, pbuf, cb, pcFound)
    (269, 0b111),      // DosFSAttach(pszDevice, pszFS, pData, cb, fl)
    (270, 0b11),       // DosCreateDir(psz, peaop2)
    (271, 0b11),       // DosMove(pszOld, pszNew)
    (273, 0b1000_0111), // DosOpen(psz, phf, pulAction, cb, attr, fl, mode, peaop2)
    (274, 0b110),      // DosQueryCurrentDir(disk, pBuf, pcb)
    (275, 0b11),       // DosQueryCurrentDisk(pdisk, plogical)
    (276, 0b10),       // DosQueryFHState(hf, pmode)
    (277, 0b11001),    // DosQueryFSAttach(psz, ord, level, pfsqb, pcb)
    (278, 0b100),      // DosQueryFSInfo(disk, level, pBuf, cb)
    (279, 0b100),      // DosQueryFileInfo(hf, level, pInfo, cb)
    (281, 0b1010),     // DosRead(hf, pBuf, cb, pcbActual)
    (282, 0b1010),     // DosWrite(hf, pBuf, cb, pcbActual)
    (284, 0b1_0110_1000), // DosDevIOCtl(h, cat, fn, pParm, cbMax, pcbParm, pData, cbMax, pcbData)
    (285, 0b1010_1101), // DosFSCtl(pData, cb, pcb, pParms, cb, pcb, fn, pszRoute, hf, method)
    (287, 0b1010),     // DosPhysicalDisk(fn, pBuf, cb, pParms, cb)
    (372, 0b101010),   // DosEnumAttribute(type, pvFile, entry, pvBuf, cb, pcount, level)
    (382, 0b11),       // DosSetRelMaxFH(pcbReq, pcbCurMax)
    (222, 0b100),      // DosSetFSInfo(disk, level, pBuf, cb)
    (428, 0b110),      // DosSetFileLocks(hf, pflUnlock, pflLock, timeout, fl)
    (639, 0b110),      // DosProtectSetFileLocks(hf, pflUnlock, pflLock, ...)
    (981, 0b1000_0111), // DosOpenL(psz, phf, pulAction, cb, attr, fl, mode, peaop2)
    (986, 0b110),      // DosSetFileLocksL(hf, pflUnlock, pflLock, timeout, fl)
    (988, 0b1000),     // DosSetFilePtrL(hf, ib, method, pibActual)
    (240, 0b101011),   // DosCallNPipe(psz, pIn, cbIn, pOut, cbOut, pcbActual, ms)
    (243, 0b11),       // DosCreateNPipe(psz, phpipe, ...)
    (244, 0b111010),   // DosPeekNPipe(hp, pBuf, cb, pcbActual, pAvail, pState)
    (245, 0b10),       // DosQueryNPHState(hp, pState)
    (248, 0b100),      // DosQueryNPipeInfo(hp, level, pBuf, cb)
    (249, 0b10),       // DosQueryNPipeSemState(hsem, pnpss, cb)
    (252, 0b101010),   // DosTransactNPipe(hp, pOut, cbOut, pIn, cbIn, pcbRead)
    (253, 0b1),        // DosWaitNPipe(psz, ms)
    (299, 0b1),        // DosAllocMem(ppb, cb, fl)
    (300, 0b11),       // DosAllocSharedMem(ppb, psz, cb, fl)
    (301, 0b11),       // DosGetNamedSharedMem(ppb, psz, fl)
    (302, 0b1),        // DosGetSharedMem(pb, fl)
    (303, 0b1),        // DosGiveSharedMem(pb, pid, fl)
    (304, 0b1),        // DosFreeMem(pb)
    (305, 0b1),        // DosSetMem(pb, cb, fl)
    (306, 0b111),      // DosQueryMem(pb, pcb, pfl)
    (344, 0b1),        // DosSubSetMem(pbBase, fl, cb)
    (345, 0b11),       // DosSubAllocMem(pbBase, ppb, cb)
    (346, 0b11),       // DosSubFreeMem(pbBase, pb, cb)
    (347, 0b1),        // DosSubUnsetMem(pbBase)
    (378, 0b10),       // DosSetSignalExceptionFocus(flag, pulTimes)
    (454, 0b10),       // DosAllocThreadLocalMemory(cb, ppul)
    (455, 0b1),        // DosFreeThreadLocalMemory(pul)
    (324, 0b11),       // DosCreateEventSem(psz, phev, fl, state)
    (325, 0b11),       // DosOpenEventSem(psz, phev)
    (327, 0b10),       // DosResetEventSem(hev, pulPostCt)
    (330, 0b10),       // DosQueryEventSem(hev, pulPostCt)
    (337, 0b1011),     // DosCreateMuxWaitSem(psz, phmux, cRec, pRec, fl)
    (340, 0b100),      // DosWaitMuxWaitSem(hmux, ms, pulUser)
    (360, 0b11_1011),  // DosQueryModFromEIP(phmod, pobj, cb, pBuf, poff, eip)
    (368, 0b1_0000),   // DosQuerySysState(func, level, pid, tid, pBuf, cb)
    (447, 0b10),       // DosGetProcessorStatus(id, pstatus)
    (331, 0b11),       // DosCreateMutexSem(psz, phmtx, fl, state)
    (332, 0b11),       // DosOpenMutexSem(psz, phmtx)
    (336, 0b1110),     // DosQueryMutexSem(hmtx, ppid, ptid, pulCount)
    (280, 0b1100),     // DosWaitChild(action, option, pres, ppid, pid)
    (283, 0b111_1001), // DosExecPgm(pObj, cb, fl, pArg, pEnv, pRes, pName)
    (311, 0b1),        // DosCreateThread(ptid, pfn, param, fl, cb)
    (312, 0b11),       // DosGetInfoBlocks(pptib, pppib)
    (349, 0b1),        // DosWaitThread(ptid, option)
    (380, 0b1),        // DosEnterMustComplete(pulNesting)
    (381, 0b1),        // DosExitMustComplete(pulNesting)
    (318, 0b1101),     // DosLoadModule(pszFail, cb, pszName, phmod)
    (LOAD_MODULE32, 0b1101),
    (319, 0b11),       // DosQueryModuleHandle(psz, phmod)
    (320, 0b100),      // DosQueryModuleName(hmod, cb, pch)
    (321, 0b1100),     // DosQueryProcAddr(hmod, ord, psz, ppfn)
    (323, 0b11),       // DosQueryAppType(psz, pfl)
    (352, 0b1000),     // DosGetResource(hmod, type, name, ppb)
    (353, 0b1),        // DosFreeResource(pb)
    (572, 0b1000),     // DosQueryResourceSize(hmod, type, name, pcb)
    (586, 0b1100),     // DosQueryProcType(hmod, ord, psz, pul)
    (873, 0b1),        // DosSetExtLIBPATH(psz, fl)
    (874, 0b1),        // DosQueryExtLIBPATH(psz, fl)
    (227, 0b11),       // DosScanEnv(psz, ppszValue)
    (230, 0b1),        // DosGetDateTime(pdt)
    (291, 0b110),      // DosQueryCp(cb, arCP, pcCP)
    (292, 0b1),        // DosSetDateTime(pdt)
    (348, 0b100),      // DosQuerySysInfo(first, last, pBuf, cb)
    (350, 0b100),      // DosAsyncTimer(ms, hsem, phtimer)
    (351, 0b100),      // DosStartTimer(ms, hsem, phtimer)
    (362, 0b1),        // DosTmrQueryFreq(pul)
    (363, 0b1),        // DosTmrQueryTime(pqw)
    (395, 0b1110),     // DosQueryCtryInfo(cb, pcc, pci, pcb)
    (396, 0b110),      // DosQueryDBCSEnv(cb, pcc, pBuf)
    (397, 0b110),      // DosMapCase(cb, pcc, pch)
    (398, 0b1110),     // DosQueryCollate(cb, pcc, pch, pcch)
    (661, 0b100_1110), // DosReadQueue(hq, preq, pcb, ppbuf, elem, wait, pprty, hsem)
    (664, 0b10),       // DosQueryQueue(hq, pcEntries)
    (665, 0b101_1110), // DosPeekQueue(hq, preq, pcb, ppbuf, pelem, nowait, pprty, hsem)
    (666, 0b1000),     // DosWriteQueue(hq, req, cb, pbuf, prty)
    (667, 0b111),      // DosOpenQueue(ppid, phq, psz)
    (668, 0b101),      // DosCreateQueue(phq, prty, psz)
];

/// Calls whose code takes pointers above 4 GB in every pointer argument.
const HIGH_OK: &[u16] = &[281, 282, 299, 304, 305, 306, 312, 354, 355, 356, 357];

/// The pointer arguments of DOSCALLS `ordinal` (`PTR_ARGS`).
fn ptr_args(ordinal: u16) -> u16 {
    PTR_ARGS.iter().find(|p| p.0 == ordinal).map_or(0, |p| p.1)
}

/// The pointer arguments above 4 GB of a call whose code does not take them
/// itself (`Ctx::high_args`).
pub fn high_args(c: &Ctx, module: u8, ordinal: u16) -> u16 {
    let mask = match module {
        0 if HIGH_OK.contains(&ordinal) => 0,
        0 => ptr_args(ordinal),
        RS2API => RS2API_PTR_ARGS.iter().find(|p| p.0 == ordinal).map_or(0, |p| p.1),
        // The 16-bit calls: only what they take for a pointer (`Ctx::ptr`)
        // or a handle is looked at.
        _ if VIO_KBD.contains(&(module, ordinal)) => 0xff,
        _ => 0,
    };
    (0..16).filter(|&i| mask >> i & 1 != 0 && c.arg64(i) > u32::MAX as u64).fold(0, |m, i| m | 1 << i)
}

/// Arguments that would need a 64-bit structure the 32-bit code does not
/// know (extended attribute lists hold pointers): refused.
pub fn refused(c: &Ctx, module: u8, ordinal: u16) -> Option<u32> {
    if module != 0 {
        return None;
    }
    if WIN64_ONLY.contains(&ordinal) && c.process.w64.load(core::sync::atomic::Ordering::Relaxed) == 0 {
        return Some(err::INVALID_FUNCTION);
    }
    let bad = match ordinal {
        // DosOpen / DosOpenL: peaop2.
        273 | 981 => c.arg64(7) != 0,
        // DosCreateDir: peaop2.
        270 => c.arg64(1) != 0,
        // DosQueryPathInfo / DosQueryFileInfo / DosFindFirst level 3
        // (FIL_QUERYEASFROMLIST), DosSetPathInfo / DosSetFileInfo level 2.
        223 | 279 => c.arg(1) == 3,
        264 => c.arg(5) == 3,
        219 | 218 => c.arg(1) == 2,
        _ => false,
    };
    bad.then_some(err::INVALID_PARAMETER)
}

/// rs2's private DOSCALLS entry `Dos64LoadModule32` (same arguments as
/// DosLoadModule): load a 32-bit DLL into a 64-bit process, for the 64-bit
/// DLLs that call 32-bit ones (the 64-bit PMWIN).
pub const LOAD_MODULE32: u16 = 2040;

/// DosQueryModuleHandle: the process's own 64-bit DLL of that name before a
/// 32-bit one, loaded for a call in compatibility mode or by another
/// program (the Win32 DLLs have both). A Windows program gets no other.
fn dos_query_module_handle64(c: &mut Ctx) -> u32 {
    use crate::loader::Module;
    let (pname, phmod) = (c.arg(0), c.arg(1));
    let Some(name) = c.read_str(pname, 260) else { return err::INVALID_PARAMETER };
    let by_path = name.contains(['\\', '/', ':']);
    let want = if by_path { name.replace('/', "\\") } else { crate::loader::module_name(&name) };
    let mut todo: Vec<Arc<Module>> = alloc::vec![c.process.exe()];
    todo.extend(c.process.loaded.lock().iter().map(|(m, _)| m.clone()));
    let mut seen = alloc::collections::BTreeSet::new();
    while let Some(m) = todo.pop() {
        if !m.format.is64() || !seen.insert(m.hmte) {
            continue;
        }
        if want.eq_ignore_ascii_case(if by_path { &m.path } else { &m.name }) {
            return if c.write_u32(phmod, m.hmte as u32) { 0 } else { err::INVALID_ADDRESS };
        }
        todo.extend(m.deps());
    }
    if c.process.w64.load(core::sync::atomic::Ordering::Relaxed) != 0 {
        return err::MOD_NOT_FOUND;
    }
    super::doscalls::handler(0, 319).map_or(err::MOD_NOT_FOUND, |f| f(c))
}

/// DosLoadModule from 64-bit code: a 64-bit DLL of that name, else a
/// 32-bit one (whose procedures 64-bit code calls through thunks).
fn dos_load_module64(c: &mut Ctx) -> u32 {
    let (fail, cbfail, pname, phmod) = (c.ptr(0), c.arg(1), c.ptr(2), c.ptr(3));
    let Some(name) = c.read_str(pname, 260) else { return err::INVALID_ADDRESS };
    let name = super::module::load_name(c, name);
    let loading = crate::loader::lock();
    let used = super::module::in_use_handles(&c.process);
    let m = match crate::loader::load_global64(&name) {
        Ok(m) if m.format.is64() => m,
        _ => {
            drop(loading);
            return super::module::dos_load_module(c);
        }
    };
    if let Err(e) = crate::loader::attach_again(&m, &used, &mut c.space()) {
        if fail != 0 && cbfail > 0 {
            c.write_str_in(fail, &m.name, cbfail);
        }
        return e;
    }
    {
        let mut l = c.process.loaded.lock();
        match l.iter_mut().find(|(x, _)| alloc::sync::Arc::ptr_eq(x, &m)) {
            Some(e) => e.1 += 1,
            None => l.push((m.clone(), 1)),
        }
    }
    drop(loading);
    // Its _DLL_InitTerm (and its imports') first, then DosLoadModule
    // returns (api/module.rs).
    let calls = super::module::init_order(core::slice::from_ref(&m), &c.process);
    if calls.is_empty() {
        if !c.write_u32(phmod, m.hmte as u32) {
            return err::INVALID_ADDRESS;
        }
        return 0;
    }
    c.complete_return(0);
    let (p, t) = (c.process.clone(), c.thread.clone());
    super::module::start(&p, &t, c.f, calls, false, Some((c.pointer(phmod), false, m.hmte)));
    c.no_return = true;
    0
}

/// RS2API 700, Rs2LoadModule64(pszFail, cbFail, pszName, phmod): load
/// a 64-bit DLL into a 32-bit program (as DosLoadModule), which calls its
/// procedures through thunks of its own (OPENGL.DLL on OGL64.DLL, docs/GPU.md).
/// The program gets the 64-bit PIB and TIBs that 64-bit code reads.
pub fn rs2_load_module64(c: &mut Ctx) -> u32 {
    if c.is64 {
        return err::INVALID_FUNCTION;
    }
    let (fail, cbfail, pname, phmod) = (c.ptr(0), c.arg(1), c.ptr(2), c.ptr(3));
    let Some(name) = c.read_str(pname, 260) else { return err::INVALID_ADDRESS };
    let name = super::module::load_name(c, name);
    if let Err(e) = c.process.host64() {
        return e;
    }
    let loading = crate::loader::lock();
    let used = super::module::in_use_handles(&c.process);
    let m = match crate::loader::load_global64(&name) {
        Ok(m) if m.format.is64() => m,
        Ok(_) => return crate::loader::err::BAD_EXE_FORMAT,
        Err(e) => {
            if fail != 0 && cbfail > 0 {
                c.write_str_in(fail, &name, cbfail);
            }
            return e;
        }
    };
    if let Err(e) = crate::loader::attach_again(&m, &used, &mut c.space()) {
        if fail != 0 && cbfail > 0 {
            c.write_str_in(fail, &m.name, cbfail);
        }
        return e;
    }
    {
        let mut l = c.process.loaded.lock();
        match l.iter_mut().find(|(x, _)| alloc::sync::Arc::ptr_eq(x, &m)) {
            Some(e) => e.1 += 1,
            None => l.push((m.clone(), 1)),
        }
    }
    drop(loading);
    let calls = super::module::init_order(core::slice::from_ref(&m), &c.process);
    if calls.is_empty() {
        if !c.write_u32(phmod, m.hmte as u32) {
            return err::INVALID_ADDRESS;
        }
        return 0;
    }
    c.complete_return(0);
    let (p, t) = (c.process.clone(), c.thread.clone());
    super::module::start(&p, &t, c.f, calls, false, Some((c.pointer(phmod), false, m.hmte)));
    c.no_return = true;
    0
}

/// After a successful call: widen pointers returned through arguments.
pub fn after(c: &Ctx, module: u8, ordinal: u16) {
    if module != 0 {
        return;
    }
    if let Some(&(_, n)) = PTR_OUT.iter().find(|p| p.0 == ordinal) {
        let at = c.ptr(n);
        if at != 0 {
            c.write_u32(at.wrapping_add(4), 0);
        }
    }
}

/// DosCreateThread(ptid, pfn, param, flag, cbStack): pfn(param) in long
/// mode, param 64 bits wide.
fn dos_create_thread64(c: &mut Ctx) -> u32 {
    let (ptid, pfn, param, flag, cb) = (c.ptr(0), c.arg64(1), c.arg64(2), c.arg(3), c.arg(4));
    if pfn == 0 || pfn > u32::MAX as u64 {
        return err::INVALID_ADDRESS;
    }
    // At least 64 KB: 64-bit code has bigger frames.
    let Some(size) = cb.max(0x1_0000).checked_next_multiple_of(vm::PAGE) else { return err::NOT_ENOUGH_MEMORY };
    // Big stacks (programs with Rust's or C's thread functions have them)
    // go between VIRTUALADDRESSLIMIT and 4 GB: below, a hundred of them do not fit.
    let base = {
        let mut sp = c.space();
        let high = if size >= 0x10_0000 && c.process.is64() { sp.alloc_stack64(size, pag::READ | pag::WRITE) } else { Err(vm::VmError::NoMemory) };
        match high.or_else(|_| sp.alloc(size, pag::READ | pag::WRITE, SegKind::Data, None)) {
            Ok(b) => b,
            Err(e) => return e.code(),
        }
    };
    {
        let mut sp = c.space();
        if flag & 2 != 0 {
            let _ = sp.set_mem(base, size, pag::COMMIT | pag::READ | pag::WRITE);
        } else {
            let _ = sp.set_mem(base + size - vm::PAGE, vm::PAGE, pag::COMMIT | pag::READ | pag::WRITE);
            let _ = sp.set_mem(base + size - 2 * vm::PAGE, vm::PAGE, pag::COMMIT | pag::GUARD | pag::READ | pag::WRITE);
        }
    }
    let top = base + size;
    // Entered as if called from the thread exit stub.
    let sp = ((top - 64) & !15) - 8;
    let exit_stub = crate::loader::gate::slot_address(0, super::proc::THREAD_EXIT_ORDINAL) as u64;
    c.space().poke_bytes(sp, &exit_stub.to_le_bytes());
    let hook = c.process.exe().tls.thread_start;
    let frame = TrapFrame {
        rflags: 0x202,
        cs: USER_CS64 as u64,
        // A program with thread-local storage starts its threads itself:
        // RS2_THREAD_START(param, pfn) (docs/STD64.md).
        rip: hook.map_or(pfn, |h| h as u64),
        rsi: pfn,
        ss: USER_DS as u64,
        rsp: sp as u64,
        ds: USER_DS as u64,
        es: USER_DS as u64,
        fs: TIB_SEL as u64,
        rdi: param,
        ..Default::default()
    };
    let r = super::proc::start_thread(c, frame, base, top, ptid, flag & 1 != 0, false, base);
    if r != 0 {
        let _ = c.space().free(base);
    }
    r
}

/// DosGetInfoBlocks(pptib, pppib): the 64-bit TIB and PIB.
fn dos_get_info_blocks64(c: &mut Ctx) -> u32 {
    let (ptib, ppib) = (c.uptr(0), c.uptr(1));
    let base = info64_base();
    if ptib != 0 {
        let tib = (base + TIB64_0 + c.thread.tid * process::info::TIB_STRIDE) as u64;
        c.uwrite(ptib, &tib.to_le_bytes());
    }
    if ppib != 0 {
        c.uwrite(ppib, &(base as u64).to_le_bytes());
    }
    0
}


/// What is a big block in a Win64 program: its C library's heap asks for
/// anything smaller in pieces of a megabyte.
const BIG_BLOCK: u32 = 256 * 1024;

/// DosAllocMem(ppb, cb, fl) from 64-bit code: with OBJ_ANY in the 64-bit
/// arena above 4 GB (vm64.rs), else in the private arena below 512 MB, as
/// for 32-bit code without OBJ_ANY. The pointer is written as 64 bits.
fn dos_alloc_mem64(c: &mut Ctx) -> u32 {
    let (ppb, cb, flags) = (c.uptr(0), c.arg(1), c.arg(2));
    if flags & !(pag::READ | pag::WRITE | pag::EXECUTE | pag::GUARD | pag::COMMIT | pag::OBJ_TILE | pag::OBJ_ANY) != 0
        || flags & (pag::READ | pag::WRITE | pag::EXECUTE) == 0
        || flags & pag::OBJ_ANY != 0 && flags & pag::OBJ_TILE != 0
    {
        return err::INVALID_PARAMETER;
    }
    // (64-bit DLLs in a 32-bit program allocate below 4 GB: the program
    // gets pointers from them.)
    let win64 = c.process.w64.load(core::sync::atomic::Ordering::Relaxed) != 0;
    let r = if win64 && high_heaps() {
        c.space().alloc64(cb as u64, flags & !(pag::OBJ_ANY | pag::OBJ_TILE))
    } else if win64 {
        // Windows programs' memory stays below 4 GB while there is room:
        // PM reads much of it (docs/WIN64.md). OBJ_ANY: from 512 MB up
        // first, and above 4 GB when all below is taken. Big blocks go
        // where the big stacks are, above all that 32-bit programs and
        // DLLs use: IntelliJ has some 700 buffers of 1 MB, and with those
        // below 1 GB no DLL found room any more, in any process.
        let any = flags & pag::OBJ_ANY != 0;
        let low = flags & !pag::OBJ_ANY;
        let mut s = c.space();
        let mut r = Err(vm::VmError::NoMemory);
        if cb >= BIG_BLOCK && flags & pag::OBJ_TILE == 0 {
            r = s.alloc_above(cb, low).map(|b| b as u64);
        }
        if any && r.is_err() {
            r = s.alloc_high(cb, low).or_else(|_| s.alloc_stack64(cb, low)).map(|b| b as u64);
        }
        if r.is_err() {
            // (Tiles asked for, or nothing left above: all of the low arena.)
            let all = any || flags & pag::OBJ_TILE != 0;
            r = if all { s.alloc(cb, low, SegKind::Data, None) } else { s.alloc_low64(cb, low) }.map(|b| b as u64);
        }
        if any && r.is_err() {
            r = s.alloc64(cb as u64, low);
        }
        r
    } else if flags & pag::OBJ_ANY != 0 && c.process.is64() {
        c.space().alloc64(cb as u64, flags & !pag::OBJ_ANY)
    } else {
        c.space().alloc(cb, flags & !pag::OBJ_ANY, SegKind::Data, None).map(|b| b as u64)
    };
    if c.trace {
        crate::trace!("    DosAllocMem64 {cb:#x} flags {flags:#x}: {r:x?}");
    }
    match r {
        Ok(base) => {
            if !c.uwrite(ppb, &base.to_le_bytes()) {
                let _ = if base > u32::MAX as u64 { c.space().free64(base) } else { c.space().free(base as u32) };
                return err::INVALID_ADDRESS;
            }
            0
        }
        Err(e) => e.code(),
    }
}

/// `w64high` on the kernel's command line: what a 64-bit Windows program
/// and its DLLs allocate (heaps, VirtualAlloc) goes above 4 GB, so that a
/// pointer cut to 32 bits faults at once (docs/WIN64.md). For finding
/// those. (Images and stacks stay below.)
fn high_heaps() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static ON: AtomicU8 = AtomicU8::new(2);
    if ON.load(Relaxed) == 2 {
        let on = crate::boot_info().cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case("w64high"));
        ON.store(on as u8, Relaxed);
    }
    ON.load(Relaxed) == 1
}

/// DosFreeMem(pb): above 4 GB, an object of the 64-bit arena.
fn dos_free_mem64(c: &mut Ctx) -> u32 {
    let base = c.arg64(0);
    let r = match u32::try_from(base) {
        Ok(b) => c.space().free(b),
        Err(_) => c.space().free64(base),
    };
    r.map_or_else(|e| e.code(), |()| 0)
}

/// DosSetMem(pb, cb, fl), anywhere.
fn dos_set_mem64(c: &mut Ctx) -> u32 {
    let (a, n, f) = (c.arg64(0), c.arg(1), c.arg(2));
    let r = match u32::try_from(a) {
        Ok(a) => c.space().set_mem(a, n, f),
        Err(_) => c.space().set_mem64(a, n as u64, f),
    };
    r.map_or_else(|e| e.code(), |()| 0)
}

/// Rs2VmMap(ppv, hint, cb, prot, fixed), RS2API 722: mmap in the 64-bit
/// arena (`AddressSpace::map64`). Sizes are 64 bits here and in the next
/// three; `prot` is PAG_READ | PAG_WRITE | PAG_EXECUTE or 0.
pub fn vm_map(c: &mut Ctx) -> u32 {
    if !c.process.is64() || c.arg(3) & !7 != 0 {
        return err::INVALID_PARAMETER;
    }
    let (hint, cb, prot, fixed) = (c.arg64(1), c.arg64(2), c.arg(3), c.arg(4) != 0);
    let r = c.space().map64(hint, cb, prot, fixed);
    match r {
        Ok(at) => {
            if !c.uwrite(c.uptr(0), &at.to_le_bytes()) {
                let _ = c.space().unmap64(at, cb);
                return err::INVALID_ADDRESS;
            }
            0
        }
        Err(e) => e.code(),
    }
}

/// Rs2VmUnmap(pv, cb), RS2API 723: munmap.
/// (Arguments first here and below: a 32-bit caller's are on its stack,
/// which is read under the lock `space` takes.)
pub fn vm_unmap(c: &mut Ctx) -> u32 {
    let (at, cb) = (c.arg64(0), c.arg64(1));
    let r = c.space().unmap64(at, cb);
    r.map_or_else(|e| e.code(), |()| 0)
}

/// Rs2VmProtect(pv, cb, prot), RS2API 724: mprotect. (Also of committed
/// memory below 4 GB, where DosSetMem has no "no access".)
pub fn vm_protect(c: &mut Ctx) -> u32 {
    if c.arg(2) & !7 != 0 {
        return err::INVALID_PARAMETER;
    }
    let (at, cb, prot) = (c.arg64(0), c.arg64(1), c.arg(2));
    let r = match (u32::try_from(at), u32::try_from(cb)) {
        (Ok(at), Ok(cb)) => c.space().protect(at, cb, prot),
        (Ok(_), Err(_)) => return err::INVALID_ADDRESS,
        _ => c.space().protect64(at, cb, prot),
    };
    r.map_or_else(|e| e.code(), |()| 0)
}

/// Rs2VmDiscard(pv, cb), RS2API 725: madvise(MADV_DONTNEED).
pub fn vm_discard(c: &mut Ctx) -> u32 {
    let (at, cb) = (c.arg64(0), c.arg64(1));
    let r = c.space().discard64(at, cb);
    r.map_or_else(|e| e.code(), |()| 0)
}

/// Rs2MapFile(ppv, hf, off, cb, fl), RS2API 729: a view of a file above
/// 4 GB (vmfile.rs). `off` is a multiple of 64 KB. `fl`: 1 = it will be
/// written to, 2 = a private copy.
pub fn map_file(c: &mut Ctx) -> u32 {
    if !c.process.is64() || c.arg(4) & !3 != 0 {
        return err::INVALID_PARAMETER;
    }
    let Some(crate::fs::Handle::File(f)) = super::file::get(c, c.arg(1)) else { return err::INVALID_HANDLE };
    let (off, cb) = (c.arg64(2), c.arg64(3));
    match crate::vmfile::map(&c.process, f, off, cb, c.arg(4)) {
        Ok(at) => {
            if !c.uwrite(c.uptr(0), &at.to_le_bytes()) {
                let _ = crate::vmfile::unmap(&c.process, at, cb);
                return err::INVALID_ADDRESS;
            }
            0
        }
        Err(e) => e,
    }
}

/// Rs2SyncFile(pv, cb), RS2API 730: write what was changed there to the
/// file.
pub fn sync_file(c: &mut Ctx) -> u32 {
    crate::vmfile::sync(&c.process, c.arg64(0), c.arg64(1)).err().unwrap_or(0)
}

/// Rs2MapShared(ppv, addr, cb, prot), RS2API 738: another view, above 4 GB,
/// of the `cb` bytes at `addr` of shared memory the process has, with the
/// access `prot` (PAG_READ, WRITE, EXECUTE), at the address in `*ppv` if
/// that is not 0 (a multiple of 64 KB, above 4 GB). It stays when the memory's own
/// address is freed; Rs2UnmapFile ends it.
pub fn map_shared(c: &mut Ctx) -> u32 {
    let (addr, cb, prot) = (c.arg(1), c.arg(2), c.arg(3));
    if !c.process.is64() || prot & !7 != 0 || prot & 7 == 0 {
        return err::INVALID_PARAMETER;
    }
    let mut want = [0u8; 8];
    if !c.uread(c.uptr(0), &mut want) {
        return err::INVALID_ADDRESS;
    }
    let r = c.space().view64(u64::from_le_bytes(want), addr, cb, prot);
    match r {
        Ok(at) if c.uwrite(c.uptr(0), &at.to_le_bytes()) => 0,
        Ok(at) => {
            c.space().end_view64(at);
            err::INVALID_ADDRESS
        }
        Err(e) => e.code(),
    }
}

/// Rs2UnmapFile(pv, cb), RS2API 731: the view goes.
pub fn unmap_file(c: &mut Ctx) -> u32 {
    let at = c.arg64(0);
    if c.space().end_view64(at) {
        return 0;
    }
    crate::vmfile::unmap(&c.process, c.arg64(0), c.arg64(1)).err().unwrap_or(0)
}

/// Rs2InterruptThread(tid), RS2API 726: another thread of the process gets
/// the exception XCPT_RS2_INTERRUPT in its 64-bit code, wherever that is.
/// A wait goes on; the exception comes after it. Several requests before
/// it is raised are one. (How a garbage collector or a scheduler stops a
/// thread that is in a loop: Go's asynchronous preemption.)
pub fn interrupt_thread(c: &mut Ctx) -> u32 {
    interrupt(c, false)
}

/// Rs2SignalThread(tid), RS2API 728: the same, but a wait of the thread
/// ends too, with ERROR_INTERRUPT (pthread_kill).
pub fn signal_thread(c: &mut Ctx) -> u32 {
    interrupt(c, true)
}

fn interrupt(c: &mut Ctx, end_wait: bool) -> u32 {
    use core::sync::atomic::Ordering;
    let tid = c.arg(0);
    let t = c.process.threads.lock().iter().find(|t| t.tid == tid && t.state() != State::Dead && !t.exit_requested()).cloned();
    let Some(t) = t else { return err::INVALID_THREADID };
    if !c.process.is64() {
        return err::INVALID_PARAMETER;
    }
    if !t.async_xcpt.swap(true, Ordering::AcqRel) && t.on_cpu.load(Ordering::Acquire) {
        // It is running: its CPU comes by the kernel now, not at its next
        // timer tick.
        for cpu in smp::online().filter(|c| c.cur_class.load(Ordering::Relaxed) != smp::IDLE_CLASS) {
            smp::kick(cpu);
        }
    }
    if end_wait {
        t.interrupt();
        crate::task::sched::wake(&t);
    }
    0
}

/// Rs2SetExceptionStack(end), RS2API 727: the calling thread's 64-bit
/// exception handlers run on the stack that ends at `end` (0: on the
/// interrupted code's again), unless one is running already. They get
/// there even when the thread's own stack is used up or protected, and
/// have to return (sigaltstack).
pub fn set_exception_stack(c: &mut Ctx) -> u32 {
    if !c.process.is64() {
        return err::INVALID_PARAMETER;
    }
    c.thread.xcpt_stack.store(c.arg64(0), core::sync::atomic::Ordering::Relaxed);
    0
}

/// Rs2ChildSignal(on), RS2API 735: from now on thread 1 gets the exception
/// XCPT_RS2_CHILD when a child process ends whose result DosWaitChild can
/// collect, and a wait of it ends with ERROR_INTERRUPT (SIGCHLD).
pub fn child_signal(c: &mut Ctx) -> u32 {
    use core::sync::atomic::Ordering;
    if !c.process.is64() {
        return err::INVALID_PARAMETER;
    }
    let on = c.arg(0) != 0;
    c.process.child_signal.store(on, Ordering::Release);
    if !on {
        c.process.child_ended.store(false, Ordering::Release);
    }
    0
}

/// The thread is in a handler of Rs2InterruptThread's exception. Such a
/// handler may be on a stack of its own and has to return; no signal and no
/// other interrupt is raised until then.
pub fn in_interrupt(t: &Thread) -> bool {
    t.xcpt.lock().iter().any(|d| d.code == super::exceptions::xcpt::RS2_INTERRUPT)
}

/// On the way back to user mode: raise what Rs2InterruptThread asked for.
pub fn deliver_interrupt(t: &Arc<Thread>, p: &Arc<Process>, f: &mut TrapFrame) {
    use core::sync::atomic::Ordering;
    if !t.async_xcpt.load(Ordering::Acquire) {
        return;
    }
    // (Rs2SignalThread's: the wait it was to end has ended.)
    t.clear_interrupt();
    if !super::exceptions64::is64(f) || t.must_complete.load(Ordering::Relaxed) > 0 || in_interrupt(t) {
        return;
    }
    t.async_xcpt.store(false, Ordering::Release);
    let rip = f.rip;
    super::exceptions64::raise(f, p, t, super::exceptions::xcpt::RS2_INTERRUPT, 0, &[], rip);
}

/// DosQueryMem(pb, pcb, pfl), anywhere.
fn dos_query_mem64(c: &mut Ctx) -> u32 {
    let (addr, pcb, pflag) = (c.arg64(0), c.uptr(1), c.uptr(2));
    let mut b = [0u8; 4];
    if !c.uread(pcb, &mut b) {
        return err::INVALID_PARAMETER;
    }
    let want = u32::from_le_bytes(b);
    let res = match u32::try_from(addr) {
        Ok(a) => c.space().query(a, want),
        Err(_) => c.space().query64(addr, want as u64).map(|(n, f)| (n as u32, f)),
    };
    match res {
        Some((size, flags)) => {
            c.uwrite_u32(pcb, size);
            c.uwrite_u32(pflag, flags);
            0
        }
        None => err::INVALID_ADDRESS,
    }
}
