# rs2 architecture

rs2 is a re-implementation of IBM OS/2 Warp 4.52 in Rust. It runs existing
OS/2 executables (16-bit NE, 16/32-bit LX) unmodified on x86-64 hardware.

## Guiding decisions

**64-bit kernel, 32/16-bit user space.** The kernel runs in long mode.
OS/2 processes run in *compatibility mode*, which executes 32-bit and 16-bit
protected-mode code natively with real segment descriptors. Nothing is
emulated or translated for application code. Virtual-8086 mode does not exist
in long mode, so DOS sessions run on a CPU emulator: `VDM.EXE`, an
ordinary OS/2 process leading the session, runs rs2's own DOS machine
(BIOS, DOS kernel, DPMI host and COMMAND.COM in Rust, around an 80486
emulator); see [DOS.md](DOS.md).

**OS/2 memory layout is reproduced exactly.** Every process has its own LDT
in which the first 512 MB of the address space is *tiled*: LDT entry `n`
maps linear `n * 64K` with a 64K limit, so the 16:16 pointer `sel:off` and the
flat address `(sel >> 3) << 16 | off` name the same byte. This is what makes
mixed 16/32-bit code and thunking work. The private arena grows up from
64K, the shared arena grows down from 512 MB, and shared objects and system
DLLs have the same address in every process. Above 512 MB, up to
VIRTUALADDRESSLIMIT, are the untiled high arenas of OS/2 4.5 (OBJ_ANY);
see "Memory layout". The GDT uses the OS/2 selector
values that applications rely on: flat code `0x5B`, flat data `0x53` and the
per-thread TIB selector loaded into FS (`0x150B`).

**API entry is a kernel gate, not a fixed DLL.** The loader resolves imports
of kernel-implemented modules (DOSCALLS, and initially VIOCALLS, KBDCALLS,
MOUCALLS, MSG, NLS, SESMGR, QUECALLS) to stubs in a per-system gate object.
Each stub is `mov eax, id; int 0x99`. The kernel decodes arguments from the
caller's stack according to the API's convention (32-bit `_System`, or
16-bit far `_Pascal`), runs the Rust implementation and emulates the return
(`ret`, or `retf n` with the API's argument size). Because the stubs are real
code at real addresses, `DosQueryProcAddr` and friends behave normally.

User-mode libraries that are not kernel APIs in real OS/2 (PMWIN, PMGPI,
the Workplace Shell, the C runtime) are built in Rust for `i686` and packed
into genuine LX DLLs by the `rs2-link` tool, so they load like any other
module.

**Everything shipped is new code.** The IBM media in `iso/` is used to study
behaviour (Ghidra, the debug kernel's `.map` files) and to test
compatibility by running original binaries. None of it is copied into the
rs2 build or the install ISO.

**Scheduling.** Threads run strictly by priority: four classes (idle,
regular, foreground server, time-critical) times 32 levels, round robin
within one level, with a time slice of TIMESLICE milliseconds (32 by
default). A thread that becomes ready preempts a lower-priority one at
once (on another CPU through an IPI); a thread hogging the CPU in user mode
is switched out when its slice ends, because the timer interrupt brings
it into the kernel. Kernel code itself is not preempted. With
PRIORITY=DYNAMIC (the default) a regular-class thread that has been ready
for MAXWAIT seconds (3) without running gets one time slice at
time-critical level 0, above the regular and foreground-server classes;
PRIORITY=ABSOLUTE turns that off. DosEnterCritSec stops the process's
other threads on every CPU before it returns.

**Multiprocessor.** All processors the ACPI MADT lists are started at
boot (INIT/SIPI through a real-mode trampoline below 640 KB; `nosmp` on
the kernel command line keeps the others parked). Each CPU has its own
GDT and TSS (the TIB and LDT descriptors are per thread), LAPIC timer,
idle thread and per-CPU block, reached through the GS base: the trap path
runs `swapgs` on every transition, so OS/2 code can keep using GS as an
ordinary selector. User code and kernel code run on all CPUs at once:
API calls, exceptions and kernel threads take the locks of the data they
touch, as described under "Locking" below (there is no big kernel lock).
Run queues are shared; a thread is
never resumed on one CPU while another is still switching away from it.
Idle threads are never on the run queues (`sched::wake` only marks one
ready): each CPU resumes its own when it has nothing else, so an idle
thread must never wait for anything. Start-up code that reads files or
takes locks after the other CPUs are up runs on a kernel thread
(`boot::start` on "boot").
Unmapping or write-protecting pages flushes the TLBs of the other CPUs
that have the address space loaded (IPI shootdown, see "Locking").
Thread-local memory
(DosAllocThreadLocalMemory) is at one address in every thread but each
thread has its own page there: a 2 MB range is reserved for it in every
address space, and each CPU running a process that uses it gets private
copies of the top page-table levels whose entry for that range maps the
running thread's page (`mm::tlm`); everything else stays shared, and
page tables the process adds later are copied in on the first fault.

**Kernel threads.** Work that has to wait in thread context without
belonging to an OS/2 process (setting up a hot-plugged USB stick, which
needs SCSI commands) runs on kernel threads (`task::kthread`): they run
on the kernel page tables, are scheduled like other threads and are fed
through an `Inbox` that interrupt handlers may post to. They run
concurrently with API calls on other CPUs, under the same locks. The
kernel is not preemptive: a thread runs until it blocks, yields or returns
to user mode with its time slice used up. Spin locks disable interrupts
and must never be held across a wait; sleeping locks may be (see
"Locking").

**Time.** The LAPIC timer (1 kHz) is calibrated against the PIT's
channel 2, polled, and the time-stamp counter is measured in the same
50 ms. The boot processor's timer interrupt counts the ticks and makes
up ticks that came late (QEMU without KVM loses about a third) from the
TSC, a few per interrupt, so sleeps and timers keep to real time. The
system clock (`rtc.rs`) is the CMOS clock read at boot, put in phase
with the CMOS second edge (watched by the timer interrupt in the first
second), plus TSC milliseconds; four times a second it is compared with
the CMOS clock and moved forward if behind or held back if ahead, and
the times handed out (DosGetDateTime, the infoseg, file stamps) never go
backwards except through DosSetDateTime or a time zone change (below).

**Time zone.** CONFIG.SYS's `SET TZ=` is the system's zone as well as the
variable programs read. `crates/timezone` understands OS/2's form
(`AEST-10AEDT,10,1,0,7200,4,1,0,10800,3600`) and POSIX's
(`AEST-10AEDT,M10.1.0,M4.1.0/3`), and lists 99 zones by city
(`tools/scripts/check_zones.py` compares them with the host's time zone
database). `rtc.rs` keeps UTC and gives out local time: it changes to and
from daylight saving time by itself, and DATETIME's and the infoseg's time
zone fields hold the minutes west of UTC now. Without `TZ` they are -1
(unknown) and nothing is converted.

- `RTC=UTC` (rs2's own statement; `RTC=LOCAL` is the default, as OS/2
  expects) says that the CMOS clock keeps UTC, as Linux and most virtual
  machines have it. With a local CMOS clock rs2 rewrites it at each
  change. If the machine is off over a change, nobody does, and the time
  is an hour out until it is set. `RTC=UTC` avoids that.
- `Rs2TimeZone` (RS2API 29, PM.md) changes both while running, for the
  TIMEZONE command and the System Clock's Time Zone page. Going from one
  zone to another keeps the moment and moves local time. Setting the first
  zone, or changing `RTC=`, takes the CMOS clock's reading anew, as a
  start with those settings would. Programs already running keep the `TZ`
  they started with.
- File systems that store UTC (NTFS, ext4, host folders, LAN shares, exFAT
  with an offset) are shown in local time with the offset of the file's
  own date. FAT, HPFS and JFS hold local time, as OS/2 writes them.
- 64-bit programs that ask for a zone's IANA name (ICU, in the browser) read
  `/etc/localtime`'s link: rs2libc answers with the listed zone that has `TZ`'s
  rules.
- The C libraries, Win32 (WIN32.md), TCP/IP's gettimeofday and the guest
  agent report UTC from the same offset.

**Which CPU a woken thread gets.** Every wake-up claims an idle CPU for itself
(`need_resched` of an idle CPU means it has been given a thread), so several
threads woken at once run at once; an idle CPU has no timer tick and looks at the
run queues only when told to. Preferred are cores with nothing else to do, big
ones before small ones, then the other half of a busy core (`smp::note_core`, from
CPUID leaves 0x1F/0x0B and 0x1A), and among equals the CPU the thread ran on last.
`STRESS bench wake` measures it.

**Interrupts.** The local APICs run in x2APIC mode where the processor
has it (registers as MSRs: an IPI is one write without waiting for the
last one to be accepted, and hypervisors virtualise EOIs and IPIs that
way instead of trapping MMIO); `nox2apic` on the kernel command line
keeps the xAPIC page, and x2APIC mode that firmware left on is kept.
The LAPIC timer drives the scheduler tick on every
CPU; legacy ISA interrupts (keyboard, mouse, serial, the parallel
ports' acknowledge) go through the IOAPIC to vectors 0x20-0x2F; IPIs use 0xF0-0xF2. PCI INTx cannot be
routed without ACPI's AML (_PRT), so PCI devices interrupt through MSI
or MSI-X (`msi`): vectors 0x30-0xEF (except the API gate 0x99) are
handed out with a handler and a context word, the message (address
0xFEE00000 | APIC id << 12, data = vector, edge, fixed delivery) is
written to the device's MSI capability or MSI-X table, and the trap
dispatcher acknowledges the LAPIC and calls the handler. Messages stay
off while the PCI bus is probed (the LAPIC is not set up yet) and are
turned on, spread round robin over the online CPUs, once the other
processors are running. Handlers run in interrupt context, use only spin
locks (`try_lock` where a thread on the same CPU may hold the lock; a
thread holding a spin lock has interrupts off, so `lock` is safe for
locks only other CPUs hold) and hand over through an `msi::Event` (a
signal counter and a wait queue) or a kernel thread's inbox: a thread
waiting for a disk request polls the device briefly (a fast device
answers within a few register reads), then sleeps until the completion
interrupt. API calls may sleep although
they run with interrupts disabled (the gate is an interrupt gate; the
switch restores the flag); what may not is code holding a spin lock or
an interrupt handler (a per-CPU nesting count), and those poll. NVMe, AHCI,
virtio (blk, scsi, input, console, rng, net), xHCI, e1000e (82574L),
PVSCSI and LSI MPT use interrupts; the display queue of virtio-gpu and
devices without MSI (the 8254x NICs) are polled, and so is everything
with `nomsi` on the kernel command line or during boot, when drivers
probe with interrupts still off. Idle CPUs halt and only look at the
run queues when woken for a reason. `diskbench` on the kernel command
line measures idle CPU time, the tick's own cost and disk throughput
and latency; `conbench` measures the text console (framebuffer read and
write speed, scrolled lines). `STRESS bench` times the kernel's core paths
from a program (an API call, semaphores, a thread switch, creating threads,
memory and faults, file open and cached reads and writes, DosExecPgm) in
microseconds per operation; `STRESS bench FILTER loop` repeats the ones
whose names contain FILTER, to profile them; `STRESS bench D:` runs the
file ones on drive D: (`D:FILTER` some of them), to compare file systems,
and `STRESS D:` runs the tests themselves with D: as the current drive.
`STRESS fuzz [SECONDS [SEED]]` runs children that call random gate slots
with bad arguments and kills those that wait: the kernel must survive, every
child must die, and nothing of theirs may stay. A child's calls follow from
its seed (`STRESS -child fuzz SEED`). Run it on a `checked` kernel, where
arithmetic that wraps and lock-order mistakes panic, and with `--smp 4`.
Idle CPUs keep the address space of the process they ran last loaded
(`smp::PerCpu::enter_lazy`): a wait then costs no TLB flush, and changes to
that process's memory only mark the CPU, which flushes before it goes on.
The `profile=NAME` sampler
runs from the timer interrupt, which API calls (interrupts off) hold
back: it sees user code only, and the kernel's time lands just after the
gate. Under QEMU's TCG, samples taken from outside (`info registers` on
the monitor) gather at instructions that cross a page, MMIO writes and
`rep` string instructions, whatever they really cost: compare benchmark
times, not sample shares. The text screens never read the
framebuffer (uncached or write-combined on real hardware, where a read
costs far more than a write): scrolling redraws the cells that differ
from what was last drawn, and one TTY write draws once at its end
however often it scrolls.

`STRESS fuzz64 [SECONDS [SEED]]` does the same from 64-bit code (FUZZ64.EXE).
What reads disks and packets is tested on the build machine, thousands of
cases a second: `cargo run --profile fuzz -p hostfuzz -- fs` (damaged FAT,
HPFS, JFS, exFAT, NTFS, ext4 and UDF volumes), `net` (the network stack) and
`peer` (SMB servers and clients, discovery, access points, 9P, FUSE, ACPI);
each fault is printed with its seed, `fs one SEED` runs it again. `cargo run
--release -p hostfuzz -- time` times the file systems in a directory of 2500
files.

**Networking.** The TCP/IP stack is a host-tested `no_std` crate
(`crates/tcpip`) that the kernel drives (`net`): NIC drivers implement a
small `Nic` trait, a NIC's receive interrupt (or, for NICs without
MSI, the timer tick) wakes the network kernel thread, which feeds the
stack and runs its timers; socket calls run the stack in the calling thread and wait on one
wait queue for stack events. rs2 programs use it through RS2API
ordinals 200-219, OS/2 programs through rs2's TCPIP32/SO32DLL/TCP32DLL
(user-mode DLLs over the same calls); see [NETWORK.md](NETWORK.md).

**Presentation Manager.** PM runs in the processes that use it, as on
OS/2: PMWIN.DLL keeps the window tree, queues and input state in one
named shared memory object (same address in every process) behind one
named mutex semaphore that is never held while application code runs.
A released mutex semaphore goes to whoever asks first, until a thread has
waited 10 ms for it: then the others stand back for that one (api/sem.rs).
A PM server process (PMSRV.EXE, started with the first PM program) owns
the desktop and a time-critical input thread that posts every key and
mouse event to the queue of the target window's thread at once, so a
program that stops reading its queue holds up nobody else; the server
handles such programs' frames itself. The kernel helps with RS2API
services (display mapping, raw input, a hardware cursor it moves itself,
a process-ended event) and by letting must-complete sections finish
before a killed thread dies. See [PM.md](PM.md). Objects that
several processes may draw (pointers and icons, a notebook's tab texts)
live in the shared state; container records stay application memory,
as on OS/2, and are only read on the container's own thread, so the
server paints a placeholder for a hung program's container instead.

**Profiles.** OS2.INI, OS2SYS.INI and the INI files programs open are
real OS/2 binary INI files (format in `crates/inifile`). PMSHAPI.DLL
serialises access with one named mutex for the whole system, keeps a
parsed copy per process that a generation counter in named shared
memory invalidates, and writes every change through to disk at once by
IBM's replace-by-rename scheme, so profiles are shared between
processes and survive crashes. See
[PM.md](PM.md#profiles-ini-files).

**The desktop.** rs2's own desktop shell, `RS2SHELL.EXE`, is an
ordinary PM program and the protected shell (PROTSHELL) of the
distributed system; the Workplace Shell's object model (SOM) is not
reimplemented yet. Its objects are OS/2's program list in OS2.INI
(PMSHAPI's `Prf*` program list calls) plus a few entries of its own
(icon positions, window places, associations), so the profile stays
the single source of truth across reboots and for other programs.
PMWIN helps with rs2-private calls: a desktop window pinned below all
others and a minimized window viewer hook. Shutdown ends with
`DosShutdown` and an RS2API call that enters ACPI S5. The boot loader
and kernel offer a text-mode fallback (T at the loader, `textmode`).
See [PM.md](PM.md#the-desktop-shell-rs2shell).

**Windowed text sessions.** A VIO session shown in a PM window ("OS/2
Window") stays a kernel session with its own virtual screen, keyboard
and mouse queues; only the framebuffer belongs to PM. A PM program,
`PMVIOWIN.EXE`, started by the kernel on demand, waits in the kernel
for screen changes (a generation counter, no polling), reads the cells
and draws them; PM's input thread hands keys for such a window straight
to the session, so a busy host or a hung text program never delays the
other. Alt+Home moves the session between its window and the full
screen. While a text session has the screen, PM draws into a shadow
buffer. See [PM.md](PM.md#windowed-vio-sessions-os2-window).

**Debugging OS/2 programs (DosDebug).** A program started with the
trace option (DosStartSession TraceOpt, DosExecPgm EXEC_TRACE) waits
before its first instruction for a debugger's DBG_C_Connect
(`kernel/src/api/debug.rs`). Its threads stop on their way back to user
mode (and a new thread before its first instruction) whenever the
debuggee is stopped; a breakpoint, single step, exception, new thread or
module stops the whole process and posts a notification, which the
debugger collects one per DosDebug call with the posting thread's
registers, as IBM's kernel does (studied in OS2KRNLB: DbgCall, DbgTrap,
DbgContinue). Registers are the stopped thread's saved user frame; the
FPU state its FXSAVE area, converted to FSAVE's layout. Watchpoints
(DBG_C_SetWatch) are the debuggee's DR0-DR3 and DR7, kept on its
Process and loaded by the context switch; as in IBM's DbgWPHit and
DbgWatchpoint they are one-shot, and a hit (a #DB in user or kernel
mode) is reported when the thread next returns to user mode. The kernel
copies to and from user memory through the physical frames, where the
debug registers do not see it, so `AddressSpace::read_bytes`/
`write_bytes` check the current process's watchpoints themselves (OS/2's
kernel uses the user's addresses, so its watchpoints catch an API
writing a result). `dbgtrace` on the
kernel command line logs every DosDebug call and result to the serial
port.

**Debugging a wedged system.** Ctrl+Alt+F12 (QEMU: `--type '{ctrl-alt-f12}'`)
prints to the serial port the device interrupt counts, every process's
threads with their state, priority, last user-mode address and the
kernel return addresses on their stacks (a blocked thread also its wake-up
tick and whether it is on the sleeper list), the mutex semaphores that
are owned (owner, count, waiting threads), the tick count, and then
(through an IPI) where each CPU is. Symbolise the addresses against the kernel ELF
(`target/x86_64-unknown-none/{checked,release}/rs2-kernel`, e.g. with
`llvm-nm -n`). Locks are only tried, so the dump works when something
holds them.

## Locking

Kernel code runs on every CPU at once. Each piece of shared state has a
lock of its own (`kernel/src/sync.rs`); what a lock guards is said where
it is declared.

**Lock types.**

- `SpinLock<T>`: disables interrupts on the CPU and spins; for short
  sections, the only kind interrupt handlers may take. It is not
  re-entrant: `c.space().foo(c.arg(0))` deadlocks (the receiver's guard
  is taken before the argument reads user memory), and so do two guards of
  one lock in one expression. Never held across a wait: the scheduler
  reports a thread that switches away with one held.
- `Mutex<T>`: a sleeping lock (a flag and a wait queue) for sections that
  wait: file systems (`vol`, a file's `entry`, an open file's position),
  the block cache (`Cache.inner`), each disk controller, the network
  stack, the LAN redirector's connections, DosSub* heaps. Thread context
  only.
- `RecursiveLock`: a sleeping lock without data that its holder may take
  again (thread context only, never under a spin lock: checked builds
  assert it). Four of them:
  - the loader lock (`loader::lock()`), held across a whole load
    (lookup, file reads, the image, its imports, the registry) and until
    the module is recorded in the process that asked for it (DosExecPgm
    until the process is listed, DosLoadModule until `p.loaded` is
    updated), as IBM's loader semaphore. DLL init routines run in user
    mode, outside it: the thread about to run one claims it
    (`api/module.rs`), and another that reaches the same routine waits in
    the kernel (gate slot (0, 2046)) until it has returned, so a global
    initialisation runs once however many processes load the DLL at once;
  - the session lock (`session::SWITCH`), around everything that changes
    which session exists or is shown: selecting, Alt+Esc, the window
    list, pop-ups put up and taken down (VioPopUp, hard errors), creating
    and ending sessions, windowed/full screen, the PM session's creation,
    joining and end;
  - the mount lock (`fs::MOUNTING`), around mount, unmount and remount,
    and held by whoever picks a free drive letter until it is mounted
    (the hot-plug thread, NET USE);
  - the boot chain's (`boot::CHAIN`): starting the next CALL=/RUN=
    program or the shell, and checking an ended process against it.
- The keyboard's hot keys (Ctrl+Esc, Alt+Esc, Alt+Home, the window
  list's keys, PrtSc) arrive in interrupt context but switch sessions,
  which may start PMVIOWIN or print: the interrupt hands them to the
  session thread (`session::post`, an `Inbox`), and so every key typed
  while such work is queued or the window list is open, so keys stay in
  order. The session thread also starts the windowed sessions' PM host
  when a select needs it, outside the session lock.
- `WaitQueue`: not a lock, but `wait_until(ready)` calls `ready` with the
  queue's own spin lock held, so a condition that takes another lock
  makes an order "queue -> that lock"; code that holds that lock must
  not wake the queue (pty waits look at a change count for this reason).
  Waits are interruptible unless they say otherwise; a kill or signal is
  noticed under the scheduler lock (`sched::block_interruptible`), so
  one set on another CPU between the check and the sleep is not lost.
- Atomics, with `fetch_update`/`compare_exchange` for read-modify-write
  (counters, nesting counts, the clock base).
- Device locks: each UART's registers (`chardev`; COM1's is the kernel
  log's too), the parallel ports' owner and settings, the PCI
  configuration port (`pci::modify32` for read-modify-write), the CMOS
  port pair (held with interrupts off), the display's mode and PM
  mapping (`display::MODE`), the LAN requester's administration
  (`redir::ADMIN`: start, stop, logon, NET USE, held across a use's
  network I/O), DosShutdown, DosSetDateTime.
- DosDebug: the debugger reads and writes a debuggee thread's saved
  registers only under `DEBUGGEES` while the thread is parked or blocked
  in another kernel wait (`with_frame`). Any other thread (one running
  user code on another CPU, even while another debugger thread lets the
  debuggee run) is stopped first, as IBM's debuggee threads are when
  DosDebug reads them: it is marked (`peek`), so it parks on its next
  return to user mode, and the CPUs are kicked until it does; one that
  does not stop within a second gives ERROR_INVALID_THREADID, never its
  stale frame. Coprocessor registers it writes are loaded by the thread
  itself when it wakes.
- The keyboard: each source keeps its own E0 prefix (the PS/2 interrupt
  handler; USB HID and module devices such as virtio-input pass whole
  keys to `kbd::key`), and a key's whole shift-state change (modifiers,
  locks, the lock keys held down, Insert) is made under kbd's `STATE`, so
  keys from several keyboards on several CPUs cannot tear it. The LEDs
  are set from the state read with the PS/2 port locked.
- The global infoseg's time fields: one writer at a time (`WRITER`: the
  timer on CPU 0, DosSetDateTime anywhere; the clock is read inside it).
  Programs read the fields with no lock (IBM's DosGetDateTime copies
  the hour..hundredths and day..year dwords), so each group is stored as
  one aligned dword, in the order of IBM's clock driver (seconds since
  1970, the time of day, the date); a sequence count at 0x7C, odd during
  an update, lets a reader (rs2's own) take all of them consistently.

There is no big kernel lock. Until this was finished the API gate took
one for the calls not converted yet (and `bkl` on the command line for
all of them, which is how the measurements below were made).

**Lock order** (outer before inner; a lock is never taken while one
further down is held):

1. The boot chain lock, the LAN requester's `ADMIN`, the windowed
   sessions' host start (`viowin::STARTING`).
2. The loader lock, then the mount lock.
3. Sleeping locks, outside in: an open file's position (`OpenFile.pos`,
   `Dasd.pos`), the LAN redirector's server connection, a file's
   `entry`, the volume (`vol`), the block cache (`Cache.inner`; another
   cache's only by `try_lock`), the network stack, a disk controller or
   USB storage unit (`Lun.cache` before `Bot.state`), DosSub*'s lock.
4. The session lock: taken inside all of the above (a hard-error pop-up
   comes from a disk read under `vol`), so nothing under it reads a
   disk, starts a program or takes the loader lock.
5. Spin locks of named objects and tables: semaphores (`TABLE` before a
   semaphore's `opens`, `SYS16`), queues, timers (`TIMERS` before the
   semaphore table: a timer posts with its list locked), file locks, the
   loader's registry, shared memory (`OBJECTS`), named pipes, sessions
   (`LIST` before `SCREEN`, the mouse before `SCREEN`, the console's
   `TTY` before `SCREEN`, `SCREEN` before `DAMAGE` and the viowin and
   pty wait queues), xHCI's `CTRLS` before the HID and keyboard state.
6. Per-process locks: `handles`, `threads` (before `exit`), `critsec`,
   `exitlist`, `loaded`, `inited`, then the address space (`space`).
   Two address spaces are only nested in DosDebug's alias bookkeeping,
   the debuggee's before the debugger's.
7. Memory: the shared arena (`ARENA`) before the high private ends
   (`ENDS`); a shared object's `pages` and `frames`.
8. Wait queues' own locks (`waiters`): inside whatever the waker holds,
   outside whatever a `ready` condition takes.
9. Leaves, taken inside anything: the process table (`PROCESSES`), the
   scheduler (`SCHED`), the kernel heap (`HEAP`), the frame allocator
   (`FRAMES`), the log.

Some sequences are check-then-act by nature and keep the check and the act
under one critical section: a name is checked and the object listed under
the table's lock (semaphores, shared memory), a file's one object is looked
up and created under its volume's lock and the open map's lock, a thread's
ID is chosen and the thread listed together, "the last thread of a
process" and "the last open of a semaphore" are decided under the list's
lock, a dead thread or child is collected by whoever takes it out of the
list, a session's leader is recorded by exec before the process runs, a
socket call reaches the stack only if its handle is still open (checked
with the stack locked, under which soclose closes it; select checks every
handle it was given at each look), a drive letter is
picked and mounted under the mount lock.

**Checking.** In builds with debug assertions (`xtask run`'s `checked`
profile) `kernel/src/lockdep.rs` tracks the spin locks each CPU holds and
the Mutexes each thread holds. A lock's class is where it was made
(`#[track_caller]` on the constructors; a lock inside a structure built in
one place is one class for every object). Every nesting is recorded as a
pair of classes; a pair seen in both orders, which can deadlock on two
CPUs, is reported once on the serial port with both creation sites and a
backtrace, and so is a spin lock taken again by its holder (which would
otherwise hang silently). Same-class nesting (two processes' locks) is not
checked. `RS2\STRESS.EXE smp` races threads and processes on the same
kernel objects (and reads the infoseg's time while it is written) and
times a kernel-call load; `STRESS corner` runs
pop-ups, sessions started, selected and stopped, and keyboard and disk
IOCtls from several processes at once.

**TLB shootdowns.** Changing a mapping that other CPUs may have cached
bumps each target CPU's request count, sends it an IPI and waits until
its done count catches up. A CPU spinning for a lock has interrupts off
(API calls run with IF=0) and may be spinning for a lock the initiator
holds, so every spin loop (`SpinLock::lock`, the shootdown wait itself,
the CMOS lock) does the flush asked of it (`smp::service_tlb`); several
CPUs may shoot down at once. The done count only goes up, as the IPI can
come while a spin loop answers, and an IPI's two ICR writes are made with
interrupts off: a handler's own IPI in between sent the first one to the
wrong CPU, whose request was then never answered. A CPU leaves an address space's CPU mask
only after CR3 has moved on, and freeing an address space waits until no
other CPU has it loaded.

**Measured** (QEMU 4 CPUs with multi-threaded TCG, `-- -accel
tcg,thread=multi`; without it QEMU runs one CPU at a time and nothing can
be faster): `STRESS smp`'s kernel-call mix (DosAllocMem/touch/DosFreeMem,
event post/reset, DosQuerySysInfo), 1500 rounds each in four processes,
took 123 ms against 420 ms with everything under the big kernel lock
(`bkl`, before it was removed; one process alone: 93 ms); four
threads contending for one mutex 256 ms against 460 ms, four processes
157 ms against 349 ms. In one process
the same mix on four threads stays slower than one thread either way:
every DosFreeMem shoots down the other three CPUs' TLBs.

## The block cache

Every volume on a fixed disk or USB stick reaches its device through
`fs/cache.rs`, which `harderr::wrap` puts below the hard-error pop-ups, so
HPFS, FAT, JFS, exFAT (docs/formats/exfat.md), NTFS (docs/formats/ntfs.md),
ext2/3/4 (read-only, docs/formats/ext4.md) and DASD handles all share it
and see the same blocks.
Blocks are 4 KB page frames with a bit per sector for valid and dirty. The
frames are a budget shared by the volumes: an eighth of memory (at most
256 MB), or `IFS=...HPFS.IFS /CACHE:n` in KB. IBM's limit of 2048 KB is not
kept, so a CONFIG.SYS written for IBM's driver gets a small cache. A volume
under its share takes frames from one over it. Memory the cache holds does
not come back when programs run short of it.

Measured with yum and RPM under QEMU TCG, 95% of the sectors read were read
before, because every path lookup walks the directory B-tree from the root:
`yum repolist` made 530569 read requests, and with the cache 1764 of them
reach the disk.

| Command, release kernel, seconds | `nocache` | cache |
|---------|------|------|
| `rpm -qa`, second run | 0.51 | 0.37 |
| `rpm -e --nodeps --justdb cube` | 1.35 | 0.72 |
| `rpm -ivh --justdb --force E:/rpms/[a-c]*.rpm` | 2.56 | 1.11 |
| `rpm -ivh --justdb --force E:/rpms/*.rpm` | 10.8 | 5.2 |
| `yum repolist` | 27.2 | 8.2 |
| `yum -y install zip` | 36.8 | 12.2 |

Those are single runs, and the yum ones include the network. `xtask run`
without `--release` builds the `checked` profile: optimised like release, with
the overflow checks and `debug_assert`s of a debug build. It is close to
release (`yum repolist` 9.8 s, `yum -y install zip` 13.1 s, `rpm -ivh` of all
6.2 s). A kernel with no optimisation at all took 83 s, 83 s and 31 s, and
gained only about 20% from the cache, so don't time anything on one.
After the cache, about half of what remains in yum is the file system code:
DosFindFirst and DosQueryPathInfo walking cached blocks.

**Reads.** A miss reads its 4 KB block; a miss right after the last one
reads up to 32 KB. Requests over `/CRECL:n` (default here 64 KB; IBM's is
4 KB) go straight to the device, with any dirty sectors laid over a read
and any cached sectors of a write forgotten.

**Writes.** The lazy writer (a kernel thread, every 100 ms) follows
HPFS.IFS: a block is written when the disk has been idle for DiskIdle
(1000 ms), when it has not changed for BufferIdle (500 ms), or when it has
been dirty for MaxAge (5000 ms), all of it when more than DirtyMax blocks
(four fifths of a share) are dirty. The writer's own requests do not count
as the disk being busy. Writes merge into requests of up to 64 KB, in disk
order. `CACHE` sets the times and `-LAZY:OFF` stops it; there is no need for
IBM's `RUN=CACHE.EXE`, lazy writing is on from the start. FAT follows the same
settings, and `DISKCACHE=` is not read. Under QEMU writes and flushes are
under 2% of these workloads (the host's page cache takes them), so lazy
writing gains little there; it is for real disks.

What forces blocks out:

- **DosResetBuffer** writes the whole volume and then flushes the disk.
  IBM's FS_COMMIT writes one file and issues no device flush; rs2 keeps no
  owner per block, so a commit is a superset of IBM's.
- **OPEN_FLAGS_WRITE_THROUGH and OPEN_FLAGS_NO_CACHE**: each DosWrite ends
  with the volume written out, for the same reason.
- **Closing a file does not**, as in IBM's HPFS: data stays lazy.
- **DosShutdown**, Rs2PowerOff, the reboot request and the end of the
  `init=` program write everything. After DosShutdown lazy writing is off.
- **DosPhysicalDisk** goes past the volumes: everything is written first, and
  a write forgets all cached blocks.
- **Remounting** (FORMAT, CHKDSK /F, a new medium) writes out and forgets.

**What does not write lazily.** JFS: its log depends on the order of writes,
so it stays write-through under the read cache. USB disks can be pulled out,
so they are write-through too, and `fs::unmount` drops their blocks: reads
fail, and the next stick on that letter starts empty. Optical drives, RAM
disks and devices without 512-byte sectors have no cache.

**After a crash.** Anything not forced out is lost, up to MaxAge old, in no
particular order: nothing orders metadata, as in IBM's HPFS. HPFS keeps the
spare block's dirty flag as IBM does: set and flushed before the first write
of a mount, cleared by DosShutdown after everything is out, and left alone if
it was set at mount (CHKDSK /F clears it). FAT keeps the boot sector's flag
the same way, on volumes that write lazily: bit 0 of byte 25h, where OS/2's
kernel has it (FatDirtyBitToggle), byte 41h on FAT32. FAT32's FSInfo sector,
from which other systems take the number of free clusters, says "not known"
from a mount's first change of the FAT on (so a stick pulled out has no wrong
count, and the next system counts), and gets the count at DosShutdown if it is
known by then. exFAT has VolumeDirty
in its boot sector (outside the boot checksum), set at the first change and
cleared at DosShutdown. JFS has its superblock's state, set and cleared the
same way; rs2 writes JFS in order but without a log, so after a power failure
blocks may be marked used that no file owns, and the volume counts as
unchecked. One marked damaged is mounted read-only. A JFS log another system
left in use is replayed at mount
(docs/formats/jfs.md).

**Names.** kLIBC checks every component of every path, so installing 3,800
files made 203,000 DosFindFirst calls, half of the time, and each took apart
the DNODEs from the root down. `hpfs::Volume` keeps the answers, found or not,
each under the DNODE that decides it: the one holding the DIRENT, or the leaf
where the name would be inserted. All DNODE writes go through `write_dnode`,
which forgets what that DNODE decided, so nothing else has to know. The same
install went from 62.8 to 40.3 seconds, and block requests from 5.0 million to
410,000. `name_cache_stays_true` checks answers against the disk through random
changes. `jfs::Volume` keeps the same answers per directory (the inode and
name, upper-cased on OS/2 volumes): every dtree write goes through
`write_node`, which forgets that directory's names, and a new directory's
root does the same, so an inode reused as another directory starts empty
(`name_cache_stays_true`).

`ext4::Volume` (Linux volumes, read-only) keeps the entries of the last 64
directories read, which nothing ever invalidates: it writes nothing, and a
journal left in use is replayed into memory once, at mount.

Above the file systems, `fs::mount` wraps FAT, HPFS, JFS, ext, exFAT and NTFS volumes in
`namecache::CachedFs` (`crates/pathcache`), which answers `stat` for directories
and for names that do not exist. Files are left out: their size and times also
change through handles, which it does not see. Every path operation forgets the
path, what is below it and its directory; an answer a change has overtaken is
dropped by its generation number. Keys fold ASCII case only, so a path that could
have another spelling (not ASCII, a trailing dot or space, on FAT anything but
8.3) is not kept, and a change through one forgets everything. Network drives are
not wrapped. With both caches the install above takes 31.6 seconds on HPFS; on
JFS, which has only this one, 83 seconds. `CACHETST NAMES dir` checks a volume
against a model.

**AUTOCHECK.** During boot, before RUN and CALL programs and the shell, the
kernel runs `CHKDSK d: /F /AUTOCHECK` on each volume that is dirty and listed
in CONFIG.SYS: `IFS=...HPFS.IFS /AUTOCHECK:DE`, `IFS=...JFS.IFS /AUTOCHECK:*`
or `DISKCACHE=...,AC:C`. The IFS line does not decide the file system: any
listed drive is checked. A dirty drive not listed gets a line on the console.
"Dirty" is as found when the volume was mounted (`fs::unchecked`; a remount
after CHKDSK /F looks again): the flag on the disk also goes up as soon as
this boot writes to a clean volume, which kernel threads (bootlog) may do
before the check.
The CONFIG.SYS rs2 ships has `/AUTOCHECK:*`; updating an installation keeps
the user's CONFIG.SYS, which then needs the line added by hand.
On HPFS, CHKDSK prints progress while it runs (a line when it starts on the
directories, on the bitmap comparison and on the corrections, then one every 3
seconds), so a long check of a large volume does not look like a hung boot.
Its corrections write each changed bitmap sector once (before, one disk write
per wrong sector).
IBM's CHKDSK.SYS runs before the volumes are in use; rs2's CHKDSK is an
ordinary program, which works on the boot drive because the loader keeps no
files open.

`CACHE -STATS:RESET` and `-STATS:SHOW` (`fs/iostat.rs`) report on the log
what a workload did: requests at the file systems and at the devices, sectors
read again, time in each API call and in exceptions. `nocache` on the kernel
command line runs without the cache, for comparing. `CACHETST` (RS2\) tests
it: `MODEL dir` checks random I/O of every size against a copy in memory,
`MARK dir` leaves files for looking at a disk image after a crash.

## Host folders

A folder of the machine QEMU runs on can be a drive: virtio-9p (9P2000.L,
QEMU's `-virtfs`) and virtio-fs (FUSE, virtiofsd) both carry one, and the
kernel drives both (`drivers/virtio/p9.rs`, `drivers/virtio/vfs.rs`, on the
protocol crates `ninep` and `fuse`). They are built in, like the virtio
disks, because the DDK has no file system class. Both name files by path
component, so one file system serves both: `fs/hostfs.rs` resolves a path
one component at a time (case-insensitively when the host's spelling
differs), translates names between UTF-8 and code page 850, and caches
nothing, since the host changes the folder behind rs2's back; the block
cache and the path cache are not in the way. The drives come after the
disks and CD drives, labelled with the mount tag
(docs/formats/host-folders.md; `cargo xtask run --virtfs DIR`).

## Disc images

A CD or DVD image is a drive (`fs/image.rs`): DosFSAttach with a free drive
letter, the file system `CDFS` and the image file's path as the data opens
the file, denying writes, and mounts what is in it as for a CD drive (UDF,
else ISO 9660); one that is neither gives ERROR_NOT_DOS_DISK. FS_DETACH, or
ejecting the drive (IOCtl 0x80/0x44 or 8/0x40), takes it away, but not
while files on it are open or programs run from it (ERROR_DRIVE_LOCKED).
DosFSCtl 0x9f02, routed by path, gives a drive's image file. `os2::image`
wraps these for MOUNT and the shell. The drive answers the CD-ROM IOCtls
as a disc with one data track.

## Memory layout

A process's address space (`kernel/src/vm.rs`) is the user half of its
own x86-64 page tables. The kernel lives in the upper half (`-2 GB`, and
physical memory at `0xFFFF_8000_0000_0000`, its heap at
`0xFFFF_C000_0000_0000`, device memory at `0xFFFF_D000_0000_0000`,
loadable modules at `0xFFFF_E000_0000_0000`, [MODULES.md](MODULES.md));
nothing of it is mapped below 4 GB, so the whole 32-bit range is the
program's. The layout follows
IBM's Warp 4.5 kernels (studied in the debug kernel `os2krnld` of Warp
4.52, 14.086: `PGSetupUserAddressSpace`, `VMAllocMem`,
`VMQueryArenaAvailMem`, `vmRecalcShrBound`, `VR32AllocMem`,
`VM32ApiAllocSharedMem`, the CONFIG.SYS handler, and DOSCALL1's
`DOS32FLATTOSEL`):

```text
0x00000000  first 64 KB: never mapped (null pointers)
0x00010000  private arena, bottom up                   \  tiled: LDT entry n
            ...                                         |  is the 64 KB at
0x04000000  lowest the shared arena goes                |  n << 16, so 16:16
            shared arena, top down (DLLs, shared memory)|  and flat pointers
0x1ffe0000  the API gate (128 KB)                       /  convert
0x20000000  high private arena, bottom up              \  "high memory":
            ...                                         |  no tiles, 32-bit
            high shared arena, top down                 |  code only
limit       VIRTUALADDRESSLIMIT (default 1 GB)         /
```

64-bit processes also have a private arena from 4 GB to 512 GB
(`kernel/src/vm64.rs`, docs/API64.md "Memory"); 32-bit code never sees
it.

Objects start on 64 KB boundaries in every arena. Shared objects (named
and unnamed shared memory, DLL objects) have one address in every
process: their ranges are reserved in one system-wide map.

**VIRTUALADDRESSLIMIT** (CONFIG.SYS, in MB) sets the top of the high
arenas. As in IBM's kernel: a decimal number, default 1024, from 512 (no
high memory at all); a value out of range is reported and the default
kept; the value is rounded up to a multiple of 64 MB, and
DosQuerySysInfo(QSV_VIRTUALADDRESSLIMIT) returns the rounded value. IBM
accepts up to 3072, because its own system arena lies above the limit;
rs2's kernel needs no room there, so rs2 accepts up to 4032 (the top
64 MB stay unused so that no object's end wraps to 0). Above the limit are
only thread stacks of 1 MB and more of 64-bit programs. Programs that
treat addresses above 2 GB as negative fail on IBM's kernel with 3072 as
well.

### Swapping

When memory is short, programs' idle pages go to the swap file
(`kernel/src/swap.rs`). CONFIG.SYS names it as in OS/2:

```text
SWAPPATH=C:\OS2\SYSTEM 65536 65536
         directory      |     size at the start, KB
                        KB of the disk to leave free
```

- The file is `SWAPPER.DAT`. It grows in 16 MB pieces ahead of need, up to
  twice the machine's memory (at least 1 GB, at most 4 GB less 1 MB) or
  until only the second number is free on the disk; the next start cuts it
  back to the third. Nobody else can open it, and the drive cannot be locked
  (CHKDSK /F, FORMAT) while it is in use.
- `MEMMAN=NOSWAP` turns swapping off. `swappath=D:\,65536,65536` on the
  kernel command line overrides CONFIG.SYS.
- The drive has to be on a fixed disk (not USB, not the live system's C:,
  which is in memory) with FAT, HPFS or JFS, and shut down cleanly: swapping
  starts after the disk checks at start-up. The log says which file is used,
  or why there is none. The installer adds the line to a CONFIG.SYS that has
  neither SWAPPATH= nor MEMMAN=.

**What is swapped**: private memory, of 32-bit programs and above 4 GB.
Shared memory, DLLs' shared objects, the kernel's own memory, and objects
whose frames something else knows (`pag::FIXED`: aliases, the memory of a
16-bit RAM semaphore, the thread and process information) stay.

**Out.** The swapper, a kernel thread, works when fewer frames are free than
`phys::low_water` (1/64 of memory, 8 to 64 MB), until there are half as many
again. It first takes from the disk cache, down to 1/128 of memory. Then it
goes round the processes' page tables: a page whose "accessed" bit is set
loses the bit, one without it goes. Pages go in batches of 32: with the
address space locked they are unmapped, the other CPUs' TLBs flushed, the
contents copied to a buffer, and the place in the file noted in the page
table entry (not present, bit 11 set); the buffer is written with no lock
held. Pages of zeros take no room: they become pages never touched.

**In.** Whoever touches such a page, the program or the kernel for it, lets
the lock of the address space go (`SpinLock::relax`), reads the page and up
to seven that follow it both in memory and in the file, and maps them if the
entries are still the same. The places in the file are free again then.

Reads and writes go to the disk's driver directly, at the blocks the file
system gave for the file (`FsFile::disk_runs`), so that swapping needs no
file system lock and no cache memory.

**For kernel code** this means that a program's memory must not be touched
with a spin lock held other than the address space's own: the page could not
be waited for, and the access fails (the log says "swap: page ... needed with
2 spin lock(s) held" and where). Arguments count: `c.arg(i)` reads the
program's stack. `Ctx::pin` is for memory that has to be touched so. In a
checked build every such access is logged, whether the page is there or not.

**Large kernel blocks** (1 MB and more: a module's file, its objects) wait
for the swapper when memory is short, unless the caller holds a spin lock.
Whether interrupts are on says nothing about that: API calls run with them
off. Code that asks for a size out of a file must take no for an answer
(`loader::zeroed`, ERROR_NOT_ENOUGH_MEMORY): an allocation that cannot fail
stops the system. The LX loader makes a DLL's objects one at a time, after
its imports are loaded, hands their pages over without a copy
(`heap::into_frames`), and keeps no file larger than 1 MB without resources,
only a sum to see whether it was written since. Dooble (QT5WEBC.DLL: a 92 MB
file, a 142 MB object) starts with 640 MB and another program using 700 MB.

**Testing.** `swaptest` on the kernel command line swaps pages out all the
time, used or not, so that everything meets swapped pages; the test programs
must pass with it. `STDTEST swap MB SECONDS THREADS` (and STDTST64) fills
memory with numbers that say which page they belong to and checks them.
Rs2QueryCounters has the file's pages, those in use, written and read. Under
`cargo xtask run` C: is the EFI partition: give the VM a disk (`--hdd`,
formatted once) and `swappath=`.

**The high arenas.** IBM gives each side an eighth of the high region
(limit − 512 MB) for itself: the high private arena never reaches the top
eighth, the high shared arena never the bottom one; between them the
boundary moves. rs2 does the same: a high private object goes below the
lowest high shared object (and below the top eighth), a high shared
object above the highest high private object of any process (and above
the bottom eighth). Nothing above 512 MB has LDT tiles: 16:16 pointers
cannot reach it, `DosFlatToSel` of an address there returns 0 (as IBM's
DOSCALL1 does: addresses below 64 KB come back unchanged), and the kernel
gives such objects no selector.

**OBJ_ANY.** `DosAllocMem` with OBJ_ANY takes memory from the high
private arena when it has room there, else from the low one (tiled), as
`VR32AllocMem` does; OBJ_ANY with OBJ_TILE is ERROR_INVALID_PARAMETER.
`DosAllocSharedMem` with OBJ_ANY tries the high shared arena first. All
other memory calls (DosFreeMem, DosSetMem, DosQueryMem,
DosGetSharedMem/DosGiveSharedMem/DosGetNamedSharedMem, DosAliasMem,
DosQueryMemState, DosDebug's aliases) work on high objects unchanged;
DosAliasMem's alias is always low and tiled.

**DosQuerySysInfo**: QSV_MAXPRMEM, QSV_MAXSHMEM, QSV_MAXHPRMEM and
QSV_MAXHSHMEM add up the free 64 KB units of the calling process's
private arena, the shared arena, and the two high arenas (between their
moving boundaries), as `VMQueryArenaAvailMem` does; the high ones are 0
without high memory.

**DLLs in high memory.** Later OS/2 4.5 kernels load DLL objects whose LX
object flag 0x00010000 (OBJHIGHMEM, set by the community `highmem` tool)
is set into the high shared arena. Warp 4.52's own kernel (14.086) does
not yet: its loader's flag table (`_objflags`) has no such entry. rs2
does as the later kernels: a 32-bit DLL object with OBJHIGHMEM goes high
if the module can be moved (it carries its internal fixups), unless it
needs 16:16 aliases (OBJALIAS16) or is a resource; everything else, and
every EXE object, stays low. `elf2lx --highmem` marks rs2 DLLs so
(APITEST's TESTDLLH).

**Large DLLs.** OS/2 discards a DLL when no process uses it any more. rs2
keeps the small ones for the next program, but discards those whose objects
take 1 MB or more (`loader::discard_unused`, when a process has ended): the
browser's EGL.DLL and JSENGINE.DLL otherwise kept over 100 MB of memory and
of the shared arena, which is the address space of every 32-bit program's
private memory too. A DLL that a process let go of but still has mapped stays
until that process ends. While they are in use, 64-bit DLLs of that size are
in the high shared arena if there is room (`elfload.rs`), so that the browser
leaves the low arena to 32-bit programs. `APITEST arenas` prints the free
address space and how much DosAllocMem gives; Ctrl+Alt+F12 reports the shared
arena's free space and the large DLLs loaded.

**Windows DLLs in the way.** Small DLLs stay loaded after their last user,
also Windows' ones: Win16 DLLs from 0x08000000 up (docs/WIN16.md), which
split the low arena, and Win32 DLLs at a base above 512 MB, which end every
process's high private arena there. A program that needs one large block then
finds none: Java's heap is 256 MB ("Could not reserve enough space for
262144KB object heap"). So a relocatable Win32 DLL whose base is in the high
arenas (Borland's CC3260MT.DLL: 0x32600000) goes to the top of the high
shared arena instead (`peload.rs`), and when DosAllocMem has no room for 1 MB
or more, the Win32 and Win16 DLLs nothing uses are discarded and it tries
once more (`loader::discard_for_room`).

**Physical memory.** The frame allocator is a bitmap over all RAM (more
than 4 GB is fine). User pages come from frames above 4 GB first, so the
low ones stay for devices that can only address 32 bits. Thread-local
memory's per-CPU page-table copies pick up page directories added above
1 GB on the first fault there, as they do below. `cargo xtask run --mem
SIZE` sets QEMU's memory (512 MB by default).

**A DLL's own data.** Every process has its own copy of a DLL's writable
objects, and all of a Windows DLL is such (its sections share 64 KB
objects). The copy is not made when the DLL is loaded: the region refers to
the object's original contents (`Region::contents`, vm.rs), and a page is
filled from them at its first touch. A Chromium process, whose libcef.dll
has 260 MB, so holds 15 MB instead of 320.

### Processor time and memory of processes

`api/procinfo.rs` counts processor time in time-stamp counter cycles: at
each timer tick, and where the scheduler leaves a thread, the time since
the last count goes to the thread and to its process (`charge`, two atomic
additions), which so keeps the time of threads that have ended. An
interrupt's time counts to the thread it interrupts; idle time to nobody.
Memory is counted when asked: the private regions' committed pages, those
in memory and in the swap file by a walk of the page tables, 16 MB of
addresses at a time so that the address space's lock is not held long.
`Rs2QueryProcessInfo` and `Rs2QueryThreadInfo` (PM.md) give both to the
Task Manager. Ctrl+Alt+F12 writes every process's memory to the serial log,
with its list of threads.

## Power management

`kernel/src/cpupower.rs`. A **power plan** (Performance, Balanced,
Power saver) is chosen at boot by CONFIG.SYS's `POWERPLAN=` (rs2's own
statement; Balanced without one) and changed at run time with
`Rs2PowerControl` (RS2API 27: 0 queries RS2POWERINFO, 1 sets the plan),
which the Power object's Plan page and POWERCFG use; both also write
`POWERPLAN=` (the Plan page always, POWERCFG with `/SAVE`). A change
takes effect at once: the calling CPU applies it and kicks the others,
which apply it on their next tick or before their next idle wait.

| | Performance | Balanced | Power saver |
|---|---|---|---|
| Idle wait | `HLT` (C1) | `MWAIT` down to the third MWAIT C-state (C6 on Skylake) | `MWAIT` down to the deepest the CPU lists |
| Idle CPUs other than CPU 0 | keep their 1 ms tick | stop their LAPIC timer | stop their LAPIC timer |
| HWP request (min-max, EPP) | guaranteed-highest, 0 | lowest-highest, 0x80 | lowest-guaranteed, 0xC0 |
| SpeedStep without HWP | highest turbo ratio | ratio from the load of the last 32 ticks | the same without turbo |
| Energy/performance bias | 0 | 6 | 15 |

- `MWAIT` is used on Intel CPUs that list sub-states in CPUID leaf 5,
  not in a virtual machine (`mwait` on the kernel command line forces
  it there). Below C1 needs ARAT and an invariant TSC, else C1 is the
  limit. CPU 0 keeps its tick and goes no deeper than the third state.
  The C-state numbering is CPUID's MWAIT numbering, which on Intel
  client parts maps C1, C3, C6, C7s, C8, C9, C10 to hints 0x00-0x60;
  there is no per-model table (as Linux's intel_idle has) and no
  residency governor yet.
- **Tickless idle.** Only the boot CPU keeps the clock, wakes sleepers
  and polls the drivers that are polled every tick; the other CPUs' tick
  only ends time slices. So an idle AP stops its LAPIC timer
  (`apic::timer_stop`) and anything that needs it sends an IPI (a
  thread made ready, a TLB shootdown); it restarts the timer when the
  wait ends. Under QEMU with four CPUs an idle system takes ~800 timer
  interrupts a second instead of ~3200. CPU 0 keeps its tick for the
  per-tick pollers, but can nap (`nap` on the command line; off without it,
  as it is not proven on a real machine yet): when every other CPU is asleep, no sleeper
  or timer is due, and there was no picture, sound, pointer movement or 3D
  work for 250 ms (`cpupower::busy`), its timer is set for up to 8 ticks.
  They are made up for, one by one, when it wakes (`irq::catch_up`);
  another CPU that wakes ends the nap, and reads the time from the
  time-stamp counter until then (`irq::ticks`). The word
  `IDLE` of ACPITRY.KMD logs the times in each state, for Intel.
- **No demotion to C1.** An Intel CPU asked for a deep state may choose C1
  (MSR E2h, bits 26 and 28), and the boot CPU with its tick always did. Off
  since 2027-01-02, but for the Performance plan. Measured on a Zenbook
  UX8402 (i9 Raptor Lake, 20 CPUs idle):

  | | CPU 0 in C6 | Package in C2 | Deeper | Power |
  |---|---|---|---|---|
  | As the firmware leaves it | 0% | 0% | 0% | 4.7 W |
  | Naps | 2% | 2% | 0% | 4.7 W |
  | No demotion | 86% | 71% | 0% | 4.7 W |
  | Both | 90% | 78% | 0% | 4.7 W |

  So the package gets no deeper than C2, and uses as much: what is
  outside the cores keeps it there.
- **The link of an SSD behind Intel's VMD** (`drivers/vmd.rs`), which rs2
  does not drive, may sleep in L1: 4.6 W became 3.8 W there. Without effect
  on that laptop: unused functions in D3, the display's watermark levels for
  sleeping memory, L1.1 and L1.2. Not tried: the display's DC states (they
  need Intel's DMC firmware), and no dock on the processor's USB-C ports.
- **Readings.** RAPL energy counters (Intel package, cores, DRAM; AMD
  17h+ package) and CPU 0's APERF/MPERF are sampled once a second by
  CPU 0's tick; RS2POWERINFO reports watts, CPU 0's average clock while
  running and the timer interrupts of the last second.
- Model-specific registers go through `arch::rdmsr_safe`/`wrmsr_safe`:
  a #GP on their `rdmsr`/`wrmsr` is skipped by the trap handler
  (`arch::msr_fixup`), so a register the CPU lacks is just absent. QEMU's
  TCG answers unknown MSRs with 0 instead of faulting, so the RAPL unit
  register must be non-zero to count.
- **Battery and AC adapter** (`kernel/src/acpipm.rs`, `ec.rs`,
  `crates/aml`). The "acpi" kernel thread loads the DSDT and SSDTs into
  rs2's AML interpreter (the `aml` crate: definition blocks run as
  module-level code, then control methods with locals, arguments,
  `If`/`While`, integer, string, buffer and package operators, buffer
  fields, `Field`/`IndexField`/`BankField` units on SystemMemory,
  SystemIO, PCI_Config and EmbeddedControl regions, mutexes and events
  that never wait (one thread runs all AML), `Notify` recorded, `_OSI`
  answering as Windows does; no `Load`/`LoadTable`; 16 nested calls and
  2 million operators per evaluation at most). It calls `_PIC (1)`,
  starts the embedded controller (the ECDT's ports, else the PNP0C09
  device's `_CRS` and `_GPE`; byte read 0x80, write 0x81, query 0x84),
  runs `_REG` for memory, I/O, PCI and EC regions and the devices'
  `_STA`/`_INI`. Then every 5 s, and at once after a `Notify` of the
  device, it reads the ACPI0003 adapters' `_PSR` and the PNP0C0A
  batteries' `_STA`, `_BST` and (when a battery appears or after Notify
  0x81) `_BIX` or `_BIF`; every 500 ms it polls the EC's SCI_EVT and
  runs the `_Qxx` method of each event (GPEs and the SCI are not used
  yet; the machine is in ACPI mode, which `acpi::take_over` asks the
  firmware for). `APM$` category 0xC function 0x60 answers from the last reading
  as IBM's APM.SYS does from the BIOS (studied with Ghidra: byte 11
  selects a battery, 0 all of them; byte 7 the time unit, 1 minutes;
  battery status and flags high/low/critical/charging; byte 12 the
  number of batteries); without batteries it is still on line, no
  system battery. POWERCFG, the Power object's status view and the
  WarpCenter's battery monitor (docs/WPS.md) read `APM$`
  (`os2::power::apm_status`). `noaml` on the kernel command line
  leaves the thread out. The thread also asks PM1 for the power button
  (or hears it from a `PNP0C0C` device): PM gets `EV_POWER` and the
  desktop opens its Shutdown window; with no PM the machine goes off,
  disks written. Outside ACPI mode the firmware takes the button as an
  order to go off at once (`noacpimode` leaves it so). Held for four
  seconds the button ends any PC by itself. QEMU has no battery: `cargo run -p aml
  --example battery_ssdt -- work/battery.aml [--discharging]` writes a
  test SSDT for `cargo xtask run ... -- -acpitable file=work/battery.aml`.
  The PCI interrupt routing still uses the namespace walker in
  `kernel/src/aml.rs`.
- Not done: ACPI `_CST`/`_PSS` and thermal zones (the interpreter could
  run them now), lid events, GPEs and the SCI, AMD's
  P-states (CPPC), suspend (S3).

## Boot

1. UEFI firmware loads `\EFI\BOOT\BOOTX64.EFI` (`boot/`, Rust, `x86_64-unknown-uefi`).
2. The loader reads `\RS2\KERNEL` (ELF; `KERNEL.NEW` or `KERNEL.OLD` if an
   update was cut short, [UPDATE.md](UPDATE.md)) and the boot volume image,
   records the memory map, GOP framebuffer and ACPI RSDP, builds the kernel page tables,
   exits boot services and jumps to the kernel. Before that it waits a
   moment (`bootwait=MS`, SETBOOT /T) for a key: T adds `textmode` to the
   kernel command line (the command prompt instead of PROTSHELL's
   desktop), R or F1 adds `recovery` (the kernel gives the boot programs
   `RS2RECOVERY=YES`, and the first PMSHELL shows the Recovery Choices,
   [WPS.md](WPS.md#the-shell-process)). The loader itself reads nothing
   but the EFI partition. The command line comes from `\RS2\CMDLINE`; the
   boot information (`crates/bootinfo`, magic `RS2BOOT3`) has room for
   1023 bytes of it, so a kernel and a loader must come from the same
   build (the kernel stops with "bad boot info" otherwise).
3. The kernel (`kernel/`, `x86_64-unknown-none`) lives at `-2 GB`; all physical
   memory is mapped at `0xFFFF_8000_0000_0000`.

The install/live medium is a hybrid ISO 9660 + El Torito image whose EFI
boot image is a FAT file system. It is built by `xtask` without external
tools, so it can be written to a CD, a USB stick or attached to a VM.

### BIOS boot

On a machine without UEFI (or with UEFI in legacy/CSM mode) the BIOS
loader (`boot-bios/`) does the UEFI loader's work and hands the kernel
the same `BootInfo`; the kernel cannot tell the two apart (BootDevice
kind 2 for a CD, kind 1 with the GPT or MBR partition otherwise).

- `cargo build` makes it a flat image linked at 0x7C00 (`link.ld`,
  `--oformat=binary`): bytes 0-439 are MBR code, the loader starts at
  byte 2048 (0x8400). Its byte 8 holds its own first 512-byte sector on
  the disk, the MBR's byte 432 the same: both set when it is placed.
- The live ISO's El Torito default entry (platform x86) loads the
  loader's first 2048 bytes (BIOSBOOT.BIN on the disc); the EFI image is
  in a section of its own, as Linux distributions' hybrid discs do it.
  Written to a stick, the disc's MBR code loads the same 2048 bytes.
  An installed disk has the loader at sector 64, in the gap between the
  GPT and the first partition (sector 2048), and the MBR code in the
  protective MBR (the installer, `bios_boot`; 512-byte sectors only).
- `stub.S`: those 2048 bytes load the rest through INT 13h extensions
  (the sector size from EDD), check for long mode, enable A20, map the
  first 4 GB with 2 MB pages at 0x58000 and enter long mode. `bios_call`
  goes back to real mode for one interrupt (registers in `REGS`, below
  64 KB with the rest of the real-mode code) and returns.
- `main.rs` (long mode, interrupts off): the E820 map; pages for the
  kernel come from it between 1 MB and 4 GB; the boot partition is the
  first EFI system (then basic data, then MBR FAT) partition holding
  `\RS2\KERNEL` (`fat.rs`, read-only, 8.3 names); the GPT is read in
  512-byte units also on a CD, where the hybrid disc's GPT sits at byte
  512. Modules from `\RS2\MODULES.LOC` are read from the disc by their
  byte offsets, through a 64 KB bounce buffer at 0x60000. Graphics: a VBE
  mode with a linear 32-bit framebuffer (`video=`, else 1024x768 in a VM
  and the monitor's EDID size on real hardware, else 1024x768, else the
  largest). The RSDP comes from the EBDA or E0000-FFFFF. The boot keys
  (T, R, F1) as with UEFI, timed by the BIOS tick count. Output goes to
  COM1 and the text screen until the mode switch.
- Not done: `bootdiag`'s `\LOADER.LOG` (no FAT writes), long file names
  in `\RS2\MODULES`, 4K-sector disks, and BIOSes that boot only a disk
  whose MBR has an active partition (the protective entry is not marked
  active: some UEFI firmware rejects a GPT whose protective entry is).

## Repository layout

| Path | What |
|------|------|
| `crates/os2-exe` | `no_std` MZ/NE/LX parser, shared by the kernel loader and tools |
| `crates/x86emu`, `crates/dos` | The CPU emulator and the DOS machine of DOS sessions ([DOS.md](DOS.md)) |
| `boot` | UEFI loader |
| `kernel` | The kernel |
| `xtask` | Host build tool: builds everything, makes disk images and ISOs, runs QEMU |
| `tools/lxdump` | Inspect OS/2 executables |
| `tools/dosrun` | Run DOS programs on the host with rs2's DOS machine |
| `crates/os2-rc` | The resource compiler (RC.EXE): `.RC` scripts, `.RES` files, binding into LX/NE ([UTILITIES.md](UTILITIES.md#the-resource-compiler-cratesos2-rc)) |
| `crates/omflink`, `userland/link` | The OMF linker behind LINK.EXE (NE) and LINK386.EXE (LX), also runnable on the host ([UTILITIES.md](UTILITIES.md#the-linkers-cratesomflink)) |
| `crates/msgf`, `tools/mkmsgf` | OS/2 message files: MKMSGF's compiler, a reader and a decompiler ([PM.md](PM.md#rs2s-own-messages-and-help)) |
| `userland/msg`, `userland/help` | rs2's own system message files (MKMSGF source) and help books (IPF source) |
| `userland-std` | Programs using Rust's std: rs2libc (the C library std needs, over the OS/2 API), STDTEST, webcore and the web browsers WEBTEXT and WEB ([BROWSER.md](BROWSER.md)) |
| `crates/livedisc`, `userland/apply`, `userland-std/rs2upd`, `userland/pmupd` | Updating an installation from within ([UPDATE.md](UPDATE.md)); what of the live ISO is installed, shared with the installer |
| `tools/ghidra` | Headless Ghidra scripts for reverse engineering |
| `tools/scripts` | One-off analysis scripts (Python) |
| `docs` | Design notes and research |
| `work/` | Git-ignored: extracted media, RE databases, build images |
