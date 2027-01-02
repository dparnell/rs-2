# Loadable kernel modules (design)

Status: all seven steps of the [plan](#plan) done: the DDK crate, the
kernel's exports, the module loader, the PCI driver registry, the first
real driver as a module (the AMD PCnet Ethernet driver is `PCNET.KMD`,
`modules/pcnet`, no longer part of the kernel), loading from
CONFIG.SYS's `BASEDEV=`/`DEVICE=` lines, module frames in backtraces,
read-only RELRO, the sound and disk classes of DDK 1.1 (the Ensoniq
AudioPCI driver is `ES137X.KMD`), unloading (DDK 1.2, `KMOD`), signed
modules, the display and input classes of DDK 1.3 (`BGA.KMD` drives
QEMU's standard VGA), and the GPU class of DDK 1.5 (the Intel Gen9
driver is `IGFX.KMD`, [below](#gpus)). Since then every PCI network and
sound driver has moved out too: `E1000.KMD`, `VMXNET3.KMD`, `HDA.KMD`
and `AC97.KMD` ([Which drivers are modules](#which-drivers-are-modules)),
with the WLAN class of DDK 1.6 the Surface's Marvell WiFi driver is
`MWIFIEX.KMD` ([below](#wifi-chips)), with the SVGA3D class of DDK
1.7 VMware's SVGA II driver is `SVGA.KMD` ([below](#vmware-svga-ii)),
with the character device class of DDK 1.8 VirtualBox's VMMDev
driver is `VBOX.KMD` ([below](#character-devices)), and virtio-input is
`VIOINPUT.KMD` over the DDK's module-side virtio transport
([below](#virtio-input)), with the entropy class of DDK 1.10
virtio-rng is `VIORNG.KMD` ([below](#entropy-sources)), and
virtio-console is `VIOCON.KMD` on the character device class
([below](#virtio-console)), and virtio-net is `VIONET.KMD`
([below](#virtio-net)). DDK 2.0 gives every 3D driver one class
([3D acceleration](#3d-acceleration)): IGFX and SVGA register there, and
virtio-gpu, with virgl, is `VIOGPU.KMD` ([below](#virtio-gpu)). DDK
2.1 adds a class for USB drivers, through which USB Ethernet is
`USBNET.KMD` ([USB drivers](#usb-drivers)), and one for the parallel
ports' hardware, `PARPORT.KMD` ([Parallel ports](#parallel-ports)). With
DDK 2.2's PS/2 port hook VMware's backdoor (absolute pointer and
`\DEV\VMWARE$`) is `VMWARE.KMD` ([VMware backdoor](#vmware-backdoor)).
DDK 2.3 adds touch screens to the input class ([Touch
screens](#touch-screens)); VIOINPUT drives QEMU's virtio multitouch
device with it. DDK 2.4 adds NVIDIA GPUs to the 3D class (address spaces,
video memory, channels and page mappings: `GPU3D_NVIDIA`), for `NVGPU.KMD`.
December 2026.

Before this work every hardware driver was compiled into the kernel (`kernel/src/drivers/`,
about 4.7 MB of code and read-only data in the release build together with the
rest of the kernel) and started when `drivers::init` finds its PCI device.
CONFIG.SYS's `BASEDEV=`, `DEVICE=` and `IFS=` lines are recorded and ignored
(`kernel/src/config.rs`). This document describes how rs2 could load drivers
from files instead.

## Goals

- A driver can be built and shipped apart from the kernel: a file in
  `\RS2\MODULES` or `C:\OS2\BOOT`, loaded at boot.
- A module built against one kernel keeps loading on later kernels as long as
  the interface version it asks for is still offered.
- Drivers needed to reach the boot volume keep working when no module is
  present: modules are an addition, not a requirement to boot.
- CONFIG.SYS decides which modules load, as on OS/2 (`BASEDEV=PCNET.KMD`).

## Non-goals

- **IBM's own drivers.** Running OS/2 `.SYS`, `.ADD`, `.DMD` and `.IFS`
  binaries means 16-bit segmented ring-0 code, the DevHlp interface (about
  100 calls), request packets and IORBs. It is a separate, much larger
  project whose payoff is drivers for mostly obsolete hardware. See
  [the last section](#ibm-drivers).
- **Isolation.** A module runs in ring 0 with the kernel's privileges; a bug
  in it is a kernel crash, exactly as for a built-in driver. A design for
  running modules in processes of their own instead is in
  [DRIVER-PROCESSES.md](DRIVER-PROCESSES.md).
- **Unloading**, at first. Taking back IRQ handlers, kernel threads, DMA in
  flight and every `Arc` a module handed out is where the bugs are, and
  nothing needs it yet. The format leaves room for an `exit` entry later.

## Decisions

### A C-ABI interface crate, not the kernel's Rust types

The obvious shortcut, building modules against the kernel's own Rust types
with the same compiler (Linux's "vermagic" model), does not fit rs2:

- The kernel is a binary crate. A module crate that depends on it as a
  library would link its own copies of the kernel's statics (`DISKS`,
  `net::NICS`, the heap) and would have to be partially linked with the
  kernel's objects carefully stripped out.
- Rust's ABI and layouts change between compiler versions, so every
  toolchain update would silently break every module.

Instead, a new `crates/rs2-ddk` (no_std, depends on nothing in `kernel/`)
declares the interface:

- Kernel services as `extern "C"` functions with plain arguments and
  `#[repr(C)]` structs: `ddk_log`, `ddk_alloc`/`ddk_free`,
  `ddk_phys_alloc`, `ddk_map_mmio`, PCI configuration access, `ddk_irq_setup`
  (wrapping `msi::setup` and `msi::setup_intx`), `ddk_spawn` (a kernel
  thread), sleeps and timers, spin locks and wait queues, port I/O.
- Driver classes as `#[repr(C)]` tables of function pointers plus an opaque
  context pointer: `NicOps` (the methods of `net::Nic`), `BlockOps`
  (`fs::block::BlockDev`), `AudioOutOps` and `AudioInOps` (the
  `audio::AudioOut` and `AudioIn` traits), later display and input.
- Safe Rust wrappers on top, so a driver is written much like the built-in
  ones: `impl ddk::Nic for Pcnet` and `ddk::net::register(nic)`, with the
  crate building the vtable.
- `#[global_allocator]` and `#[panic_handler]` in the crate, forwarding to
  `ddk_alloc` and `ddk_panic`, so a module can use `alloc` (`Vec`, `Arc`,
  `String`) with the kernel's heap.

Inside the kernel, a `ddk` module implements each export with
`#[no_mangle] extern "C"` and adapts the vtables to the existing traits (an
`Arc<dyn Nic>` whose methods call through `DdkNicOps`). The built-in drivers
are not rewritten to the DDK; they keep using kernel internals directly.

**Versioning.** The interface carries a version, `DDK_VERSION = (major,
minor)`. A module records the version it was built against; the kernel loads
it if the major numbers match and the module's minor number is not newer.
Adding an export or appending to a vtable (with a size field at the front)
is a minor bump; changing or removing anything is a major one, and the kernel
may keep the old major's exports for a while as shims.

### Module file: an ELF64 shared object

A module is `ET_DYN`, position-independent. Rust does not offer `cdylib`
for `x86_64-unknown-none` on the stable toolchain, so a module crate is a
`staticlib`, compiled with `-C relocation-model=pic` (which overrides the
kernel's `code-model=kernel`/`static` flags in `.cargo/config.toml`), and
rust-lld links it into a shared object:

```text
RUSTFLAGS="-C relocation-model=pic" cargo build --release --target x86_64-unknown-none
rust-lld -flavor gnu -shared --gc-sections -z max-page-size=4096 -z now -z text \
    --version-script ver.map -u rs2_module libpcnet.a -o PCNET.KMD
# ver.map: { global: rs2_module; local: *; };
```

Undefined symbols are the DDK exports, reached through the GOT. A test
module with logging, formatting and a PCI probe came out at 22 KB stripped,
with only `R_X86_64_RELATIVE` and `R_X86_64_GLOB_DAT` relocations, five
undefined `ddk_*` symbols and `rs2_module` as its one export.

- Position independence lets a module load anywhere, not only within ±2 GB of
  the kernel (which is linked with `code-model=kernel`).
- The relocations a PIC shared object needs are `R_X86_64_RELATIVE`,
  `R_X86_64_GLOB_DAT`, `R_X86_64_JUMP_SLOT` and `R_X86_64_64`, the set
  `kernel/src/loader/elfload.rs` applies to 64-bit user-space programs. That
  loader is built around process address spaces and loader objects, so the
  module loader (`kernel/src/kmod.rs`) has its own short ELF reader instead
  of sharing it. It needs `DT_HASH` for the symbol count (xtask links with
  `--hash-style=both`) and refuses `DT_TEXTREL`.
- The module's description is a `#[repr(C)]` static named `rs2_module`,
  the one symbol in the module's dynamic symbol table: magic, DDK version,
  name, a PCI match table, the `init` and `probe` entry points
  (`rs2_ddk::ModuleInfo`). The `rs2_ddk::module!` macro writes it.

The file extension is `.KMD` ("kernel module"), so a CONFIG.SYS can carry
both `BASEDEV=PCNET.KMD` and IBM's lines without the two being confused.

### Exports are checked against the DDK at compile time

The DDK crate declares each export once, in its `api!` list. That gives the
function's type (`rs2_ddk::sig::ddk_log`), its name (`EXPORT_NAMES`) and,
for modules, its import (`rs2_ddk::sys::ddk_log`). The kernel's export table
(`kernel/src/ddk.rs`, `EXPORTS`, kept with `#[used]`) is a list of
`(name, address)` pairs built by its `exports!` macro, which assigns each
function to its `sig` type, so a signature that differs from the DDK's does
not compile, and asserts the list is as long as `EXPORT_NAMES`, so a missing
export does not compile either. At boot the kernel logs `ddk: interface
1.1, 32 exports` (1.0 had 29: 1.1 added `ddk_audio_present`,
`ddk_audio_register` and `ddk_block_register`). The loader resolves a module's undefined symbols by name
against this table only; a module cannot reach kernel internals that are
not exported.

### Where modules live in memory

A kernel region of its own, PML4 slot 448 (`0xFFFF_E000_0000_0000`,
512 GB; `kmod::BASE`). Like every kernel-half slot, its page-table page
exists from boot (`paging::init`), so every address space sees modules
mapped later. Modules follow each other with an unmapped guard page between
them; addresses are not reused.

The image is built in fresh zeroed frames, written through the physical
map: segments copied, relocations applied. Only then is each page mapped,
once, with its final permissions: executable only where a `PF_X` segment
lies, writable only where a `PF_W` one does, everything global. Since no
page is ever remapped, no other CPU can hold a stale translation and no TLB
shootdown is needed. The RELRO part (`PT_GNU_RELRO`: the GOT and
`.data.rel.ro`, written only by the relocations) is mapped read-only too;
rust-lld ends it on a page boundary, so only the pages of `.data` and
`.bss` stay writable (PCNET.KMD has none: all 32 KB are read-only).

`ddk_virt_to_phys` works on any kernel address: the physical map by
arithmetic, the heap and modules' own statics through the page tables.

## Driver matching: registries instead of the probe list

`drivers::init` used to be one loop over the PCI functions with a hardcoded
test per driver (`ahci::probe`, `e1000::probe`, `pcnet::probe`, ...). It is
now a registry (`kernel/src/drivers/registry.rs`, done):

- `registry::BUILTIN` lists the built-in drivers in the old order, each a
  `PciDriver { name, matches, probe }`: `matches` is the old test (a class
  check, `e1000::model`, `igfx::is_igfx`...), `probe` sets the function up
  and adds disks and CD drives to a `registry::Storage`. A sound driver only
  matches while no sound device is attached (the first one that comes up is
  used, as before).
- `registry::offer` gives each PCI function to one driver: first to the
  loaded modules whose `PciMatch` table covers it, in load order
  (`kmod::pci_drivers`), then to the built-in drivers in order. A module
  whose probe returns `PROBE_DECLINED`, or a built-in whose probe returns
  false, leaves the function to the next. So a module overrides a built-in
  driver by matching the same function; no priority numbers are needed.
- Virtio functions no module took go to the virtio driver afterwards, all
  together, as before (`virtio::probe` sets up every type at once).
- `registry::CLAIMS` records who runs each function (`VIRTIO`, `E1000`,
  `DDKTEST.KMD`...), for the resource manager and for a later pass over
  the functions still free.

The loader checks a module's match table lies in its image and that it has
a probe entry; the log says how many matches it has:

```text
kmod: DDKTEST.KMD: DDK self-test, DDK 1.0, at 0xffffe00000000000, 40 KB, 2 PCI matches
ddktest: declining 00:02.0 (8086:100e), a network adapter
kmod: DDKTEST.KMD declined 00:02.0
e1000 82540EM 00:02.0: INTx on GSI 22
ddktest: edu 00:03.0 at 0x81000000: id 0x010000ed, liveness ok
kmod: DDKTEST.KMD runs 00:03.0 (1234:11e8)
...
ddktest: edu interrupt (MSI vector 49): received (1 so far)
```

The device classes that are closed enums today have to become open:

- **Storage** already goes through `Arc<dyn BlockDev>`; the probe returns
  disks and optical drives as now. A module registers one with
  `ddk_block_register` (`rs2_ddk::block::register`, done): a boot module's
  disks join the built-in ones in `drivers::init` (after them, before
  virtio and USB), so their partitions get letters at boot; a CONFIG.SYS
  module's are mounted on the next free letters as a USB stick's
  (`hotplug::mount_units`; FAT, HPFS and CDFS, as for sticks).
- **Network** already goes through `Arc<dyn Nic>` and `net::register`.
- **Sound** was `audio::Output` and `audio::Input`, enums over HDA, AC'97
  and ES137x with an `each!` macro. They are now the traits
  `audio::AudioOut` and `AudioIn` (`Box<dyn ...>`, done); a module hands
  its pair to the mixer with `ddk_audio_register`
  (`rs2_ddk::audio::register`), and asks `ddk_audio_present` first, since
  the first sound device that comes up is the one used. The mixer calls a
  module's output and input from the timer interrupt with its lock held.
- **Display** (`svga`, `vbox`) was left built in at first: the display
  path reaches into PM, GPU and page flipping. The display class came
  with DDK 1.3 (`BGA.KMD`), Intel's driver moved to a module with
  the GPU class of DDK 1.5 ([GPUs](#gpus)), and VMware's with the SVGA3D
  class of DDK 1.7 ([VMware SVGA II](#vmware-svga-ii)).

The resource manager (`resmgr.rs`, shown by RMVIEW and the Hardware Manager)
lists a module's driver by the module's file name, its type from the PCI
class: `RMVIEW /D` shows `Driver DDKTEST.KMD: Loadable kernel module` with
the `edu` device under it (done).

### Boot modules run early

A boot module's `init` and `probe` run in `drivers::init`, with interrupts
still off and before the APIC, the other processors and MSI routing are
started. A kernel thread turns interrupts on when it first runs
(`kthread_start`), so a thread started then would let the boot code switch
into it at its next wait and turn interrupts on too early (the first test
of this hung in e1000's probe). The kernel starts its own threads only
after `msi::start`, and the DDK now does the same: threads a module asks
for during boot are held and started by `ddk::start_threads` at that
point; until then `ddk_sleep_ms` waits like `ddk_delay_ms`, `ddk_yield`
does nothing, and `ddk_event_wait` polls (at most 10 seconds). Interrupt
handlers can be set up in `probe`; they fire once interrupts are on.

## Loading

1. **Boot modules (done).** The UEFI and BIOS loaders preload every file in
   `\RS2\MODULES` as a `bootinfo::Module` (that is how `C.IMG` arrives).
   `kmod::load_boot_modules` loads the `.KMD` files among them right after
   `ddk::init` and before `drivers::init`, so they are there before any disk
   driver has run. `bootinfo` has room for 32 modules (`MAX_MODULES`),
   `C.IMG` included.
2. **CONFIG.SYS (done)** is read once C: is mounted (`boot::start`, before
   the network starts). Each `BASEDEV=` or `DEVICE=`
   line naming a `.KMD` file loads it from the path given, or from
   `C:\OS2\BOOT` when the name has no path (where OS/2 keeps `BASEDEV`
   drivers). Arguments after the name are passed to `init` as a string, as
   OS/2 passes them to a driver. Lines naming IBM's drivers stay recorded and
   ignored, as now. A module already loaded under the same file name (by
   the boot loader) is not loaded again (`kmod: PCNET.KMD: already
   loaded`); a missing file is logged (`kmod: X.KMD: C:\OS2\BOOT\X.KMD not
   found`). `kmod::load_config_modules`.
3. **Second pass (done).** After CONFIG.SYS, the PCI functions still without
   a driver are offered to the modules it loaded (`registry::offer_free`),
   so a NIC or sound card module loaded from C: finds its device. The
   built-in drivers are not asked again.

A module that fails to load (bad magic, unsupported DDK version, a symbol not
exported, `init` returning an error) is logged and skipped; boot continues.
`rs2nomod` on the kernel command line (any case) skips all modules, as a
way out of a module that crashes the system at boot (the Recovery Choices
could offer it too); `rs2nomod=PCNET.KMD,X.KMD` skips only those, from
either place. A refused module's address range is not reused. A module
whose `init` fails stays listed (marked failed, offered no devices), since
threads or handlers it set up may still run.

The kernel log shows what happened:

```text
ddk: interface 1.1, 32 exports
kmod: ZZBAD.KMD: needs ddk_not_there (not in DDK 1.0)
kmod: DDKTEST.KMD: DDK self-test, DDK 1.0, at 0xffffe00000004000, 40 KB
ddktest: 16 checks passed, 0 failed (PCI 00:00.0 is 8086:29c0)
```

## Unloading

Done (DDK 1.2, December 2026). A module that names an `exit` function in
`rs2_ddk::module!` (`exit: exit`) can be unloaded; the macro also fills in
`cleanup`. Modules built for DDK 1.0 and 1.1 load as before but cannot be
unloaded. `KMOD` (`OS2\KMOD.EXE`, RS2API 800-802) lists the loaded
modules, loads one (`KMOD LOAD C:\RS2\BOOT\MODULES\PCNET.KMD [args]`)
and unloads one (`KMOD UNLOAD PCNET.KMD`). `KMOD SET` and
Device Drivers in System Setup choose which modules run in processes from the
next start on. `KMOD LOAD /P` loads one into a
process of its own in ring 3: every class but disks and 3D.
`rs2drvproc=VIORNG.KMD` on the kernel's command line does it from boot
([DRIVER-PROCESSES.md](DRIVER-PROCESSES.md)).

Every call the kernel makes into a module goes through the module's
`kmod::Gate`: its NIC, sound and disk tables, and its interrupt handlers.
The kernel tells which module registered something by the address of a
function in the table it was given (`kmod::gate_of`). `kmod::unload` first waits up to 5 s for the module's
`init`, or another unload of it, to return, and fails if it does not (until
2027-01-02 it freed the code `init` was running in). Then:

1. A module with a mounted volume on one of its disks is refused (`a
   volume on its disk is in use`).
2. Its sound device, if it is the one in use, is stopped and detached
   (streams closed); then the gate closes and the calls under way are
   waited for. Its network adapter now reports no link and `gone`; a
   module loaded again with the same MAC address takes the old interface
   back (`eth0: link up`, the DHCP lease kept).
3. Its threads are told to end (their waits return,
   `rs2_ddk::thread::stopping()` is true) and its `exit` runs: it stops
   its hardware. Unloading waits for its threads to return.
4. Its interrupt handlers are taken away: INTx handlers off their lines,
   and MSI vectors given back for others (`msi::free`).
5. `cleanup` frees the objects it registered (the `rs2_ddk` wrappers
   record them) and with them their DMA memory.
6. Its PCI functions are free again (a module loaded later is offered
   them), and its image is unmapped and freed. Module pages are no
   longer global, so the other processors' TLBs are flushed by the usual
   shootdown. Its address range is not reused.

If calls or threads do not finish within 5 seconds the module stays,
closed, and KMOD says why. What a module allocated and did not free in
`exit` (heap, events) stays allocated.

Tested under QEMU (`--net pcnet --sound es1370 -- -device edu`): DDKTEST
unloads (its idle thread ends), PCNET.KMD and ES137X.KMD unload and load
again from `C:\RS2\BOOT\MODULES`; PING reaches the gateway and AUDTEST
with `audcheck.py` passes after the reload. DDKTEST loaded by KMOD with
`/DISK` mounts its RAM disk and then refuses to unload.

## Signing

Modules are signed with Ed25519 (RFC 8032; `crates/rs2crypto`'s
`ed25519`, with its own SHA-512). `cargo xtask` signs every `.KMD` it
builds, the unstripped one in `target/modules` and the stripped copy in
the ESP, with the key in `work/keys/module-signing.key` (64 hex digits of
seed; `RS2_MODULE_SIGNING_KEY` names another file). The first build
without one makes one from `/dev/urandom`, beside its public key
(`module-signing.pub`). The kernel is built with the public key
(`RS2_MODULE_KEY`, which xtask sets; a kernel built without it has no
key). `cargo xtask sign FILE.KMD...` signs modules built elsewhere.

The signature is a 128-byte trailer at the end of the file
(`rs2_ddk::signing`): the signature (64 bytes) of everything before the
trailer, the signing key's fingerprint (the first 16 bytes of the SHA-512
of the public key), the signed length (8 bytes, little-endian), 32 zero
bytes, and the magic `RS2KSIG\x01`. Signing an already signed file
replaces the trailer. The ELF reader never looks past its headers and
segments, so the trailer does not change how a module loads.

The loader checks it before anything else, by the policy of the command
line's `rs2modsig=`:

- `warn` (the default): a module that is not signed, signed with another
  key, or signed while the kernel has no key loads, with
  `kmod: warning: FILE: not signed` in the log.
- `require`: only modules signed by the kernel's key load.
- `off`: no checking ("not checked").

Under `warn` and `require` a module signed by the kernel's key whose
signature is wrong is refused: it was altered after signing. The boot log
names the policy and the key (`kmod: signatures: warn (key d29e9cd3)`),
each module's load line says `signed` or `unsigned`, and so does `KMOD`.

Tested under QEMU: the built modules load as signed. A copy with its
trailer removed loads with the warning under `warn` and is refused under
`require`. A copy with one byte changed is refused under both. Under
`off` all of them load.

This is integrity and provenance, not yet security: a development build
makes its own key, and anyone who can write to the ESP can also replace
the kernel. It becomes a protection together with Secure Boot (a signed
loader and kernel).

## Display and input

DDK 1.3 adds two more classes (38 exports).

**Display.** `ddk_display_register(DisplayOps, ctx)` makes a module the
display driver, in the place the built-in VMware SVGA II driver had in
`display` (`set_mode`, `modes`, `display` for PM's mapping,
`define_cursor`, the cursor tick). virtio-gpu comes before it, and it
is refused while a built-in display driver runs (Intel's is a module
itself since DDK 1.5). The
table has `modes`, `set_mode` (which returns the new `Framebuffer`: the
kernel checks it lies in its memory map and moves the text screens to
it), `pm_area` (the video memory PM may map), and optionally `update`
(for adapters that do not scan out the framebuffer by themselves: the
kernel hands it the damage about 60 times a second from the timer tick),
`define_cursor` and `move_cursor`. Calls go through the module's gate.
On unloading the driver is removed, and the screen keeps the framebuffer
it has.

`modules/bga` (`BGA.KMD`, 32 KB) is the proof: the Bochs graphics
adapter, which is QEMU's standard VGA (1234:1111) and which nothing drove
before. It reads the DISPI registers through ports 0x1ce/0x1cf (ID,
maxima, the video memory size) and switches modes there. The framebuffer
is BAR 0, so it needs no `update`, and it has no cursor. Tested under
QEMU: `VIDEO=1280x800` in CONFIG.SYS switches from the firmware's
1024x768. Under the Workplace Shell, `modetest=25` switches to 800x600
and back, and PM lays its desktop out again each time. `KMOD UNLOAD
BGA.KMD` and `KMOD LOAD` work.

**Input.** `ddk_input_register(InputOps, ctx)` adds a keyboard, a
pointing device or both (`kinds`) and returns a handle. With it,
`ddk_input_key` (set-1 scan codes), `ddk_input_pointer` (relative) and
`ddk_input_pointer_abs` (a tablet) feed `kbd::key`, `mouse::motion` and
`mouse::motion_abs`, as the built-in PS/2, USB and virtio drivers do. They
are safe from interrupt context. A registered pointer makes
`mouse::present()` true. The kernel calls a keyboard's `set_leds` from the
timer tick when the lock keys change. On unloading its devices go, and
events with a stale handle are dropped. DDK 1.4 (39 exports) adds
`ddk_input_wheel(handle, v, h)`, notches up and right, which feeds
`mouse::wheel` (PM.md, "The mouse wheel").

DDKTEST's `/INPUT` argument is the class's test. 20 seconds after
loading it presses Caps Lock twice, types `echo Typed by DDKTEST.` and
Enter into the foreground session, moves the pointer and turns the wheel.
Tested under QEMU (`DEVICE=DDKTEST2.KMD /INPUT`): CMD runs the command,
and the module logs the LED states 0x2 and 0x0 the kernel sends back.
vmmouse stays built in: it has no PCI function and needs the PS/2
controller's IRQ 12.

### virtio-input

`modules/vioinput` builds `VIOINPUT.KMD` (about 44 KB): virtio keyboards,
mice and tablets (PCI 1af4:1052), the driver that was
`kernel/src/drivers/virtio/input.rs`. Each device is one input-class
device (a keyboard or a pointer). The evdev handling is unchanged: keys
become set-1 scan codes, relative and absolute motion and the wheel are
collected until SYN_REPORT.

The kernel's virtio transport is not exported. Instead `rs2_ddk::virtio`
is a small transport compiled into the module (library code over the
DDK's PCI, MMIO, DMA and interrupt calls, no new exports, so no DDK
version change): virtio 1.x devices only (input has no legacy form),
their capability windows, feature negotiation, split virtqueues and one
interrupt per device, MSI-X entry 0 for the queues (configuration
changes get no vector), else INTx with the ISR register read in the
handler. The interrupt drains the event queue; a thread polls every 10
ms without an interrupt and every 100 ms as a safety net with one, and
picks up events an interrupt found the lock taken for. The thread also
sets DRIVER_OK: module threads first run after the PS/2 devices are
enabled, and QEMU sends its pointer to the device activated last, so the
tablet must come after the PS/2 mouse. Unloading resets the devices
before their queues are freed. Other virtio types could use the same
transport.

The kernel's virtio driver leaves input devices alone (it logs that
VIOINPUT.KMD is not loaded). Under `rs2nomod` a QEMU or KVM machine
still has its PS/2 keyboard and mouse.

Tested under QEMU with `--virtio-input` (keyboard, mouse and tablet): MSI-X
and, with `nomsi`, INTx; typed commands reach CMD through the virtio
keyboard and tablet positions arrive; `KMOD UNLOAD VIOINPUT.KMD` stops
the three devices (QEMU then sends keys to the PS/2 keyboard) and `KMOD
LOAD` starts them again on new vectors.

### Touch screens

DDK 2.3 (one export more) lets an input driver report a touch screen: a
device registered with `INPUT_TOUCH` (and `INPUT_POINTER`, so that it is
a pointer too) calls `ddk_input_touch(handle, contact, x, y, max_x,
max_y, z)` for each report, with the raw panel position and the pressure
(`TOUCH_FULL_PRESSURE` from panels that measure none). The kernel's
touch layer (`kernel/src/touch.rs`) does what IBM's TOUCH.SYS does with
the Touch object's settings: calibration, XY offset, the On Screen /
Button Down / Button Up thresholds, click and double click locking,
filters, report rate, mouse emulation and sound feedback; it moves the
pointer and presses button 1. `\DEV\TOUCH$` (category 0x81, functions
0x40-0x45) reads and sets the settings and the calibration and gives
CALIBRAT.EXE the raw reports ([WPS.md](WPS.md), Touch).

VIOINPUT takes a virtio-input device with `ABS_MT_POSITION_X/Y` (QEMU's
`virtio-multitouch-pci`) as a touch screen: slot 0's contact goes to
`ddk_input_touch`, other buttons pass through as pointer buttons.
`cargo xtask run --touch` adds the device; `{touch x y}` and
`{touch_up}` in `--keys` scripts (QMP `input-send-event` with
`mtt` events) touch it. Tested under QEMU: touches move the pointer and
click, calibration and the XY offset change where they land, mouse
emulation off stops them. Not tried on real touch hardware.

### Entropy sources

DDK 1.10 (53 exports) adds `ddk_entropy_register(EntropyOps, ctx)`:
`EntropyOps { size, fill(ctx, buf, len) -> bytes }`, called from thread
context and allowed to wait for the device (seconds at most). The
kernel's `chardev::random_fill`, behind `\DEV\RANDOM$`, the keychain,
WPA and SMB, takes bytes from the module sources first and the rest from
RDRAND; `random_present` is true with either. On unloading the module's
sources go; a call in flight runs to its end first, as for every class.
The Rust side is `rs2_ddk::entropy::{Source, register}`.

`modules/viorng` builds `VIORNG.KMD`, the driver that was
`kernel/src/drivers/virtio/rng.rs`, over the same module-side virtio
transport as VIOINPUT. It matches the modern ID 1af4:1044 and the
transitional 1af4:1005 QEMU gives the device on a PCI (not PCIe) bus,
which the transport drives through its modern capabilities (a device
with modern registers turned off is declined and the kernel logs that
VIORNG.KMD is not loaded). A request of up to 4 KB waits on an event the
interrupt signals (MSI-X, else INTx), or polls every millisecond without
one; a request not answered in 5 seconds turns the source off, since its
buffer may still be written.

Tested under QEMU with `--virtio-rng`: `APITEST RANDOM` reads 64 KB of
`\DEV\RANDOM$` (16 device requests; all 256 byte values appear) and two
16-byte reads that differ, with MSI-X and with `nomsi` (INTx). After
`KMOD UNLOAD VIORNG.KMD` the same test passes on RDRAND alone, and
`KMOD LOAD` brings the device back.

### virtio-console

`modules/viocon` builds `VIOCON.KMD`, the driver that was
`kernel/src/drivers/virtio/console.rs`, on the module-side virtio
transport and the character device class (DDK 1.9, no new exports). It
matches 1af4:1043 and the transitional 1af4:1003 (QEMU's
`virtio-serial-pci` on a PCI bus); with the first device it registers
`\DEV\VIOCON$`, `\DEV\VDAGENT$` and `\DEV\QEMUGA$`, the names the kernel
used to answer itself (`CharDev::VioPort` is gone). Opening one whose
port is not there (yet) fails with ERROR_FILE_NOT_FOUND, as before; opening
a named port reopens it on the host's side. MULTIPORT, the control
queues and every controller present are handled as before (see
[AGENT.md](AGENT.md)).

A module thread, "viocon", answers the control messages and drains the
receive queues into each port's buffer when the device interrupts
(MSI-X, else INTx; every 100 ms besides), or every 10 ms without an
interrupt; the kernel's timer tick no longer polls virtio
(`drivers::virtio::tick` is gone). DosRead waits on an event per port
(50 ms steps) and returns 0 bytes when the port goes or the module is
unloaded; DosWrite waits for the device (5 seconds, after which the
port's transmit side is turned off and the write fails with
ERROR_WRITE_FAULT). Legacy-only devices (`--virtio-legacy`) are no
longer driven: the transport is virtio 1.x only.

Tested under QEMU with `--virtio-console FILE --agent`, with MSI-X and
with `nomsi` (INTx): `ECHO ... > \DEV\VIOCON$` reaches the host's file;
QEMUGA.EXE answers `qga.py` (guest-ping, guest-info, guest-get-osinfo,
guest-get-host-name, and `--exec CMD /c ver` through guest-exec);
`KMOD UNLOAD VIOCON.KMD` with QEMUGA blocked in DosRead completes, the
names go, and `KMOD LOAD` brings the ports back.

### virtio-net

`modules/vionet` builds `VIONET.KMD`, the driver that was
`kernel/src/drivers/virtio/net.rs`, on the network class (`NicOps`, as
PCNET, E1000 and VMXNET3) and the module-side virtio transport, which
gains `Device::config_irq` (configuration changes on the same MSI-X
vector; under INTx ISR bit 1) and `cfg16` for it (no new exports). It
matches 1af4:1041 and the transitional 1af4:1000 QEMU uses on a PCI bus.
The receive queue and link changes interrupt and kick the network
thread; transmit buffers are reclaimed on the next send. Legacy-only
devices (`--virtio-legacy`) are no longer driven.

Tested under QEMU with `--net virtio` and tools/scripts/nettesthost.py,
with MSI-X and with `nomsi` (INTx): `NETTEST config ping bulk -port 5586`
passes (DHCP, ping to the gateway, 1 MB each way); after `KMOD UNLOAD
VIONET.KMD` (`eth0: link down`) and `KMOD LOAD`, eth0 takes the adapter
back with its lease and the same test passes. Link changes from the
host (`set_link`) were not tried.

### virtio-gpu

`modules/viogpu` builds `VIOGPU.KMD`, the driver that was
`kernel/src/drivers/virtio/gpu.rs`, on the display class (2D) and the
3D class of DDK 2.0 (virgl, [3D acceleration](#3d-acceleration)). It
matches 1af4:1050 (`virtio-vga`, `virtio-gpu-pci`, the `-gl` variants);
the module-side transport gains `Device::shared_memory` (the
host-visible region blob resources are mapped into).

- **2D**: the framebuffer is a 2D resource backed by one contiguous
  block of RAM. The kernel's damaged rectangles reach `update` from the
  timer, and each becomes a TRANSFER_TO_HOST_2D and a RESOURCE_FLUSH
  queued without waiting from a page of slot pairs (false, so the kernel
  keeps the rest, while no pair is free). A mode reuses the backing when
  it fits, else gets a new one; the old one is freed at the next switch,
  as the kernel moves the screens after `set_mode` returns. PM's area is
  the backing. The first mode is `video=`, else the firmware's size,
  else the host's preferred one; the module shows it and hands it to the
  kernel with `ddk_display_framebuffer` before it registers (with
  `virtio-gpu-pci` the firmware had no framebuffer, and the screens
  start then). The hardware cursor uses the cursor queue. A thread looks
  for VIRTIO_GPU_EVENT_DISPLAY twice a second and calls
  `ddk_display_host_size_changed` (DDK 2.0), which has PM take the
  host's new size.
- **3D**: contexts, 3D and blob resources (`GPU3D_O_*`), attach,
  MAP_BLOB, transfers (`GPU3D_C_*`) and SUBMIT_3D, all fenced on one
  timeline. The control queue's interrupt collects returned commands
  and calls `ddk_gpu3d_signal`, so the kernel's waiters sleep
  (`GPU3D_F_FENCE_IRQ`); without an interrupt they poll `fence_done`,
  which collects. A full-screen frame is a flip: the resource goes on
  scanout 0 until the kernel ends it.
- **Unloading** resets the device; on `virtio-vga` the screens go back
  to the firmware's framebuffer (the VGA side), on `virtio-gpu-pci`
  they keep drawing into the backing, which is then never freed.
  Programs' handles from before answer ERROR_INVALID_HANDLE.

Tested under QEMU: the desktop on `--virtio-gpu` and
`--virtio-gpu-pci`; on `--virtio-gpu-gl` VIRGL64 (all checks) and
GLDEMO64 `/SELFTEST` with MSI-X and with `nomsi` (INTx); GLDEMO64
`/BENCH /FULL` 436 fps for the cube through flips (427 built in); `KMOD
UNLOAD VIOGPU.KMD` and `KMOD LOAD` from a text session. Blob resources
and context types were not tried (UTM's QEMU offers neither).

### What stays built in

The other virtio types stay in the kernel, on its own transport (which
also drives legacy 0.9.5 devices): **block** and **SCSI**, which are
boot disks (`--boot-virtio`; Proxmox and cloud VMs boot from them), so
they stay for `rs2nomod`, as AHCI, NVMe and PVSCSI do; SCSI also shares
`drivers/scsi.rs` with PVSCSI, MPT and USB storage.

## GPUs

DDK 1.5 (45 exports) moves the Intel Gen9 driver out of the kernel:
`modules/igfx` builds `IGFX.KMD` (about 160 KB), the render engine,
GPU memory, the display engine and the self-tests of docs/GPU.md
("Intel Gen9"). It matches Intel's display controllers (vendor 8086,
class 3) and declines anything that is not on bus 0 or not a Gen9 part,
and leaves the GPU to the firmware with `noigfx`.

**The GPU class.** (Since DDK 2.0 the Intel part of the 3D class,
[3D acceleration](#3d-acceleration); `rs2_ddk::gpu::register` adapts
the same trait to it.) `ddk_gpu_register(GpuOps, ctx)` handed the kernel a
render engine for its i915 interface (`api::gpu_i915`, which Mesa's iris
and anv use). `GpuOps` is what that interface needs of a driver: the
device's description (`GpuInfo`: IDs, slices, subslices, EUs, GTT size,
the timestamp frequency, whether it can page flip), requests (`submit`
in a context, `done`, `wait` with the hang check and reset, the last
sequence numbers, resets, the timestamp), address spaces (`vm_create`,
`vm_bind` of physical pages at an address with a cache type,
`vm_unbind`), contexts (`context_create` on an address space,
`context_destroy`, `context_banned`), scanout mappings and page flips
(`flip`, `end_flip`, `flip_release`), the frequency pin and statistics,
and a `tick` from the timer interrupt (the driver's forcewake release,
RC6 parking and clock governor). Buffer objects stay the kernel's
(`ddk::gpu::Bo`, a program's shared-memory pages); its `ddk::gpu::Vm`
remembers what is bound where and keeps the objects, and each context's
address space is kept until the context is destroyed. The kernel's
context (privileged batches) is never offered to the kernel's callers:
`submit` refuses it. `kernel/src/ddk/gpu.rs` gives the rest of the
kernel the names the built-in driver had (`igfx::wait_for`,
`context_create`, ...).

**Display additions.** `DisplayOps` gained `preferred` (the panel's own
resolution, for a mode change to 0x0); a table from a DDK 1.3 or 1.4
module (`size` without it) still registers. The module side's `Display`
trait has default methods for it and for the hardware cursor
(`const CURSOR: bool`, `define_cursor`, `move_cursor`), which IGFX uses.

**Other exports.** `ddk_cmdline` (the module reads `igfxtest`,
`igfxnorc6`, `igfxnokms`, ... from it: `rs2_ddk::kernel::cmdline_has`),
`ddk_framebuffer` (the screen's framebuffer: IGFX checks it is plane 1's
surface), `ddk_tsc_per_ms`, `ddk_free_pages` (the self-tests' leak
checks) and `ddk_display_set_mode` (the kernel's mode change, for
`igfxmodetest`).

The driver's waits on the engine (a request done, the engine idle) are
many threads waiting for a condition on one interrupt; the DDK's event
wakes one waiter, so the module gives each waiter an event of its own
and the interrupt handler signals them all (`modules/igfx/src/os.rs`).
During boot (interrupts off, the timer still) it polls with a register
read between polls, as the kernel's `msi::Event` does.

IGFX has no `exit`: programs' contexts and the screen depend on it, so
`KMOD UNLOAD IGFX.KMD` is refused. `rs2nomod=IGFX.KMD` is the way out.

Tested under QEMU, which has no Intel GPU: the module loads at every
boot and `igfxmemtest` passes in it (binding, walking, overlaps,
unbinding, everything freed); `BGA.KMD` built for DDK 1.4 still
registers, and the new one switches modes with `VIDEO=1280x800`. The
GPU itself is tested on the Surface Pro 4 (`igfxtest`, Mesa's demos).

## 3D acceleration

DDK 2.0 (54 exports) gives every 3D driver the same kernel interface:
`ddk_gpu3d_register(Gpu3dOps, ctx)` replaces DDK 1.5's
`ddk_gpu_register` and 1.7's `ddk_svga3d_register`. The major version
changes because those two exports are gone, so a 1.x module is refused
and every module is rebuilt. One GPU is registered at a time.

`Gpu3dOps` has a shared core and a vendor part:

- **Shared core.** `kind` (`GPU3D_INTEL`, `GPU3D_VMWARE`,
  `GPU3D_VIRGL`), `flags` (`GPU3D_F_FLIP`: frames can be shown in place
  of the framebuffer; `GPU3D_F_FENCE_IRQ`: the driver calls
  `ddk_gpu3d_signal` when fences signal). Then `submit` (commands in a
  context, on a ring; returns a fence), fences on one timeline
  (`fence_done`, `fence_wait`, `last_fence`), flips (`scanout_map`,
  `scanout_unmap`, `flip`, `end_flip`, `flip_release`, `flips`),
  `stats`, and a `tick` from the timer.
- **Vendor part.** Three generic operations whose meaning depends on the
  vendor:
  - `query(what, arg)`: facts, `GPU3D_Q_*`. Intel's `GpuInfo`, resets,
    timestamp; VMware's `Svga3dInfo` and device caps; virgl's
    `VirglInfo`, capability sets, one capability set's data; the
    resource shown by a flip.
  - `create(kind, descriptor, pages)` and `destroy(kind, id)`: objects,
    `GPU3D_O_*`. Contexts (all three), Intel address spaces, VMware MOBs
    and surfaces, virgl 3D and blob resources. Each has a `repr(C)`
    descriptor (`Svga3dSurfaceCreate`, `VirglContext`,
    `VirglResource`, `VirglBlob`, ...).
  - `control(op, id, arg)`: operations on them, `GPU3D_C_*`. Binding
    pages into an address space (`Gpu3dBind`), whether a context is
    banned, unbinding a surface, attaching a resource to a context,
    MAP_BLOB, fenced transfers (`VirglTransfer`, which returns its
    fence).

  Errors are `GPU_E_*` (DDK 2.0 adds `REFUSED`, `TIMEOUT` and
  `NOT_SUPPORTED`).

The module side keeps the vendor traits: `rs2_ddk::gpu::Gpu` (Intel)
and `rs2_ddk::svga3d::Svga3d` (VMware) are unchanged, and their
`register` adapts them to `rs2_ddk::gpu3d::Gpu3d`, so IGFX and SVGA did
not change. VIOGPU implements `Gpu3d` directly.

In the kernel, `ddk/gpu3d.rs` is the registry: a generation per
registration, calls through the module's gate, and the waiting. With
`GPU3D_F_FENCE_IRQ` a fence wait polls `fence_done` 200 times, then
sleeps on a wait queue `ddk_gpu3d_signal` wakes, looking again every
20 ms. Without it the driver's own `fence_wait` runs: Intel's waits on
its interrupt, VMware's polls. `ddk/gpu.rs` (Intel), `ddk/svga3d.rs`
(VMware) and `ddk/virgl.rs` are the vendors' views of the class, with
the names the built-in drivers had.

**Programs** get one interface too. RS2API 710-712 (Rs2GpuOpen,
Rs2GpuClose, Rs2GpuIoctl, `api/gpu3d.rs`) open whichever GPU is
registered. The requests stay the vendor's Linux DRM ones, which Mesa's
winsys for it expects: virtgpu's (`api/gpu.rs`), i915's
(`api/gpu_i915.rs`) or vmwgfx's (`api/svga.rs`). Handles say whose they
are: virgl's are below 0x20000000, VMware's from there, Intel's from
0x40000000. Request 0xF0 GET_DRIVER is the same on every handle: a
ULONG out, 1 Intel, 2 VMware, 3 virtio-gpu. 713-715 (Rs2SvgaOpen,
Rs2SvgaClose, Rs2SvgaIoctl) remain as the same calls; 713 opens only a
VMware GPU. A handle opened under an earlier registration answers
ERROR_INVALID_HANDLE.

`ddk_display_host_size_changed` (DDK 2.0, for display drivers) tells
PM the host wants another size (virtio-gpu's display event).

Tested under QEMU: VIOGPU's virgl path ([virtio-gpu](#virtio-gpu)), and
IGFX and SVGA loading as DDK 2.0 modules. Their 3D paths were not run,
since QEMU has neither an Intel GPU nor SVGA3D: IGFX needs the Surface,
SVGA3D needs VMware.

## WiFi chips

DDK 1.6 (49 exports) moves the Marvell 88W8897 driver (the Surface Pro
4's WiFi, SURFACE-PRO-4.md "Phase 4") out of the kernel: `modules/mwifiex`
builds `MWIFIEX.KMD` (about 110 KB; it links `crates/wlan` for the
firmware's command format, the reorder window and the scan parsing). It
matches 11AB:2B38.

**The WLAN class.** `ddk_wlan_register(WlanOps, ctx)` hands a chip to
the kernel's WiFi layer (`net::wlan`), which keeps everything that is
not the chip's: the `wlan` thread that starts it, `WIFI.CFG` and the
keychain, the connection manager, the WPA2 supplicant (it derives the
keys; a full-MAC chip installs them) and the network interface. So
`WlanOps` is the kernel's `WlanDriver` trait in C: `name`, `caps`
(`WLAN_CAP_*`), `mac`, `start` (firmware and initialisation, a line
describing the chip), `scan` (each network to a sink as a `WlanBss`: the
beacon's fixed fields and its elements, which each side parses with
`wlan::ie::Bss::new`), `diagnostics` (`key=value` lines for WIFI
STATUS), `connect` (a `WlanBss` and the station's RSN element; the
association ID), `disconnect`, `set_power_save`, `set_key` (`WlanKey`),
`send`, `flush_tx` and `poll` (received frames, disconnections and other
firmware events to a sink). The calls that may fail fill a `WlanResult`:
a `WLAN_E_*` code, text (a firmware path, what timed out, what was
refused) and the chip's result code. `ddk_wlan_kick` wakes the `wlan`
thread from the chip's interrupt, and `ddk_wlan_log` writes a line to the
kernel log and to the recent lines WIFI STATUS shows.

**Firmware.** `ddk_file_read(path)` reads a whole file into the module's
heap (`rs2_ddk::fs::read`). Files exist only once the boot volume is
mounted, after the boot modules have probed, which is why the chip's
`start` runs on the `wlan` thread and not in `probe`. A module loaded
after boot (`KMOD LOAD`, CONFIG.SYS) registers after the thread has
started; the thread starts every chip it finds not yet started. A chip
whose module is unloaded is "removed" (its interface has no link and is
`gone`); loaded again, it takes its old adapter number and interface,
and rejoins the network of WIFI.CFG.

**Locks that sleep.** The driver holds its controller lock across a
command, for up to seconds while the chip scans, so `rs2_ddk::sync`
gained a `Mutex` whose waiters sleep (1 ms steps) beside the
interrupt-safe `SpinLock`.

**Unloading** leaves the network, sends FUNC_SHUTDOWN as Linux does on
removal (loaded again, the driver finds the firmware running and
initialises it again without downloading it), masks the chip's
interrupts and turns bus mastering off.

DDKTEST's `/WLAN` argument (or `ddktest=wlan` on the kernel command
line, for the boot module) registers a simulated chip: its `start` reads
`C:\CONFIG.SYS` as firmware, its scan finds RS2-OPEN (open, channel 6),
RS2-WPA2 (passphrase `rs2 test key`), RS2-REFUSE, which refuses it, and two
networks with an access point on each band: RS2-STEER, whose one at 2.4 GHz
never answers, and RS2-BOTH. It
checks that the network came back as it was found. The WPA2 one has an
access point (`wlan::ap`) that does the 4-way handshake and compares the
keys the chip is given. Behind both is a host 10.77.0.1 that answers ARP
and PING (`IFCONFIG lan0 10.77.0.2 netmask 255.255.255.0` first: it has no
DHCP). `/WLANDROP` has the access point end the association 15 seconds
after a PING. The same works in a process
([DRIVER-PROCESSES.md](DRIVER-PROCESSES.md)). Tested under QEMU both ways: WIFI SCAN, WIFI
CONNECT RS2-OPEN (`eth0: link up`, DHCP's first frame sent through the
module), WIFI STATUS with the module's diagnostics, KMOD UNLOAD (wlan0
"removed", link down) and KMOD LOAD again (wlan0 back, connected from
WIFI.CFG). MWIFIEX.KMD loads and unloads without a chip; the 88W8897
itself is tested only on the Surface.

**Intel AX211** (`modules/iwx`, `IWX.KMD`, 8086:51F0, 51F1 and 54F0): the
WiFi of laptops with a 12th to 14th generation Core. A port of OpenBSD's and
FreeBSD's `iwx`; commands, notifications and frames are in `crates/wlan`
(`iwx.rs`, with tests), the module has the registers, rings and the order of
things. It is not a full-MAC chip in every respect: the firmware scans,
encrypts, aggregates and picks the rates, while the module authenticates,
associates, answers block-ack requests, puts received aggregates in order and
drops replayed frames. Firmware: linux-firmware's `iwlwifi-so-a0-gf-a0-77.ucode`
and `.pnvm` (release 20250613; later ones have dropped version 77) as
`C:\RS2\FIRMWARE\IWLSOGF.BIN` and `.PNV`. On the Zenbook UX8402 (2027-01-01) the
chip starts in 0.24 s and its scans find some 45 access points on both bands.
It joins WPA2
networks on both bands: 802.11ac at 80 MHz carried 64 Mbit/s to the laptop and
98 from it with scp (24 MB each way, the cable's interface down). Left to do:
power saving, WPA3, 802.11ax. Two things iwx does not show: the firmware's block-ack report has the
queues' table before the stations', and time events, block-ack sessions and
queued frames must be gone before the station and the binding are removed, or the
firmware stops.

Of a network's access points, one at 5 GHz is preferred (20 dB) while its signal
is -70 dBm or better. One that does not let us in comes last for a minute, and
the next is tried at once: the user's access points acknowledge a request at
2.4 GHz from a laptop they have seen at 5 GHz and never answer it (band
steering; they ended a 2.4 GHz link with reason 34 once, too).

**Do not wait with a spin lock held.** `for card in
core::mem::take(&mut *RUNNING.lock()) {` keeps the lock for the whole loop (a
`for` line's temporaries live that long), and ten modules' `exit` did. A wait
inside then runs with interrupts off, and a thread that gives way there can go
on on another CPU, which leaves both CPUs' count of held locks wrong. Take the
list in a statement of its own. `delay_ms` under a spin lock now counts
time-stamp cycles and keeps the CPU; DDKTEST's `/HELDWAIT` checks it. (The
Zenbook stood still for 816 seconds in the third unload of IWX.KMD before this
was put right: the wait was on the CPU that runs the clock, and only the next
mouse movement let it go on. Since then 12 reloads in a row were clean.)

## VMware SVGA II

DDK 1.7 (51 exports) adds the SVGA3D class, and VMware's SVGA II driver
is the module `SVGA.KMD` (`modules/svga`, from the former
`drivers/svga.rs` and `drivers/svga3d.rs`). It is two classes at once:

- **Display** (DDK 1.3's): modes, mode changes, PM's area (VRAM), the
  hardware cursor, and now `update`, which the module's `Display` trait
  offers (`const UPDATE`): the kernel's timer hands it the damaged
  rectangles about 60 times a second, as it does for virtio-gpu, and the
  module turns them into FIFO UPDATE commands. `video=` on the command
  line is applied by the module after it registers
  (`rs2_ddk::kernel::set_display_mode`).
- **SVGA3D** (since DDK 2.0 the VMware part of the 3D class, [3D
  acceleration](#3d-acceleration), through `rs2_ddk::svga3d::register`,
  whose trait is unchanged): `ddk_svga3d_register(Svga3dOps, ctx)`, from the module when
  it brings the DX path up (when it takes the adapter over for PM). The
  module owns the device: command buffers and their fences, the object
  tables, MOBs over pages it is given, surfaces and DX contexts (with
  their object tables, which are its memory). The program interface
  (`api/svga.rs`, RS2API 713-715) stays in the kernel with its handles,
  the programs' pages and process cleanup, and waits for fences by
  polling `done_seqno` (`ddk/svga3d.rs`, which keeps the names the
  built-in driver had). Device capabilities are read once, at
  registration. Ids cross unchanged, so the commands programs write
  still need no translation.

Each SVGA3D registration has a generation. A handle opened under one
that is gone (the module was unloaded, perhaps loaded again) answers
ERROR_INVALID_HANDLE, and closing it frees only the program's memory:
the device never sees its ids again.

**Unloading** clears the object tables (SET_OTABLE_BASE64 with no
memory, as vmwgfx's takedown), stops command-buffer context 0, hides the
cursor and turns the FIFO off (`CONFIG_DONE` 0): the adapter is in its
legacy mode again and shows the framebuffer by itself, which the screens
keep drawing into. If the module had changed the mode, it first puts
back the mode the adapter had when it was loaded, the firmware's, since
the legacy display shows that layout (QEMU's draws from its VGA side),
and moves the screens back with `ddk_display_framebuffer` (DDK 1.7: a
display driver's `exit` says which framebuffer the adapter shows now).

**Loading while PM runs.** A display driver that registers while PM has
the screen mapped is asked for PM's area once (`display::driver_added`;
SVGA takes the adapter over then, as it would have when PM mapped the
screen, and PM keeps the mapping it has) and given PM's pointer shape,
which `display` now remembers.

**Tested** under QEMU (`--vmware`, 2D only: QEMU's SVGA II has no 3D):
the desktop with the hardware cursor; `modetest` under PM (800x600 and
back); with `VIDEO=1280x800` in CONFIG.SYS, `KMOD UNLOAD SVGA.KMD`
gives the text screens back at the firmware's 1024x768 and `KMOD LOAD`
takes the adapter again. Not yet tested: the SVGA3D class on VMware
(the selftest and SVGA64), and unloading or loading while PM runs.

## Character devices

DDK 1.8 (52 exports) adds a class for character devices a module names
and serves: `ddk_chardev_register(name, CharOps, ctx)`
(`rs2_ddk::chardev::register` with the `CharDevice` trait), for
`\DEV\NAME` (up to eight characters, any case). `CharOps` has `open`
(DosOpen may be refused), `ioctl` and `cancel`. DosDevIOCtl hands the
module copies of the parameter and data buffers (at most
`CHAR_BUFFER_MAX`, 1 MB, each), which it changes in place, and how many
bytes of each go back; the kernel copies those and stores the lengths.
The kernel keeps the functions of the categories below 0x80 that are its
own (category 0xB's flushes); ERROR_INVALID_FUNCTION from the module
becomes the device's "unknown command" (0xFF03 in the user categories),
as for built-in devices. A name the kernel has (`COM1`, `MOUSE$`) or
another module serves is refused. Calls come on the program's thread and
may wait for long (VirtualBox's clipboard wait does).

A name keeps its slot (`crate::fs::CharDev::Module`) for good and each
registration has a generation, so a handle opened under a registration
that is gone answers ERROR_INVALID_HANDLE, also after the module is
loaded again. **Unloading** calls `cancel` before it waits for the calls
in flight: the module ends its waits (DDKTEST's with ERROR_INTERRUPT,
VirtualBox's with VERR_INTERRUPTED in the reply) and refuses new ones.

**DosRead and DosWrite** came with DDK 1.9 (no new export: `CharOps`
gained `read` and `write` at its end, both optional, and 1.8 tables,
which end before them, still register). The module gets a kernel buffer
of at most `CHAR_BUFFER_MAX` bytes: a read says how many bytes it gave
(0: nothing to read), a write how many it took, so short writes reach
the program as they do from other devices. Without `read` a read gives
0 bytes; without `write` a write is taken and dropped, as by `NUL`. In
the `CharDevice` trait they are `const READ`/`const WRITE` and `read`
and `write`.

`VBOX.KMD` (`modules/vbox`, from the former `drivers/vbox.rs`) is the
first user: VirtualBox's VMMDev and the HGCM shared clipboard client for
VMAGENT, `\DEV\VBOXGST$` with the same IOCtls as before
([docs/AGENT.md](AGENT.md#virtualbox)). On unload it disconnects the
client (VirtualBox allows one per machine, so a reload connects again),
leaves a waiting request the host still holds to the host, and reports
the guest driver terminated.

**Tested** under QEMU with DDKTEST's device (`ddktest=char` on the
command line, or `DEVICE=DDKTEST.KMD /CHAR`): the kernel's name and a
second registration are refused, `APITEST DDKCHAR` checks the echo IOCtl
and an unknown function, and DosWrite and DosRead through the device's
loop back (5000 bytes written, 4096 taken; 4096 read back the same, then
0), and with `APITEST DDKCHAR WAIT` detached,
`KMOD UNLOAD DDKTEST.KMD` ends its wait (95) and its handle then answers
6, to DosDevIOCtl and DosWrite. Not tested: `VBOX.KMD` on VirtualBox (neither was the built-in
driver: QEMU has no VMMDev).

## USB drivers

DDK 2.1 (64 exports) lets a module drive USB devices. The xHCI driver
stays built in (USB keyboards are the only input on some machines,
and sticks are boot disks): it enumerates every device, keeps hubs,
mass storage and HID keyboards and mice for itself, and runs every
transfer ring. A configuration none of those takes is offered to the
module drivers registered with `ddk_usb_register(UsbDriverOps, ctx)`
(`rs2_ddk::usb::register` with the `Driver` trait), in the order they
registered; a device whose first configuration finds no driver has its
others offered too.

- `probe(info, config, claim)` gets the device descriptor's fields
  (`UsbDeviceInfo`) and the whole configuration descriptor, and claims
  up to one bulk-IN, one bulk-OUT and one interrupt-IN endpoint by
  address, from any interface or alternate setting. It runs with the
  controller's lock held, perhaps in the interrupt: no waiting, no
  allocating, no USB calls.
- xHCI sets the configuration and configures those endpoints, then the
  kernel's "usb drivers" thread calls `attach(dev, info, config)`. The
  module sets the device up with `ddk_usb_control` (a control transfer
  through a bounce page; a stall is recovered from on the kernel's side)
  and selects alternate settings itself, then `ddk_usb_start(dev,
  rx_size)`: receive buffers of up to 16 KB stay queued on the bulk-IN
  endpoint, the interrupt-IN endpoint is read continuously.
- `ddk_usb_send` queues one bulk-OUT transfer (a page at most, 16 in
  flight), `ddk_usb_recv` copies out the oldest received transfer and
  queues its buffer again.
- `event(dev, kind, data)` reports received transfers
  (`USB_EVENT_RECEIVED`), interrupt-IN data and removal
  (`USB_EVENT_GONE`), with the controller's lock held: the module notes
  them and wakes whoever reads. A device removed while `attach` runs is
  reported once `attach` returns.

A device is named by a 64-bit handle (controller, device, and an epoch
that makes a handle from a removed device fail with `USB_GONE`). A
driver that registers late has the devices without one read again; one
that is unloaded has its devices' endpoints dropped (a Configure
Endpoint command with Deconfigure set), and they wait for another
driver. The resource manager shows a module's CDC device as a network
adapter, USBCAM's as a camera, others as `USB device (FILE.KMD)`.

### Streams

DDK 2.7 adds an endpoint that sends all the time, isochronous or bulk-IN, for
webcams (`modules/usbcam`, [CAMERA.md](CAMERA.md)). A device has one at a time, and
`probe` does not claim it (a claim may be empty).

- `ddk_usb_stream_start(dev, &UsbStream)` (`Device::stream_start`) adds the
  endpoint, which reserves its bandwidth, selects the alternate setting (unless
  it is 0) and keeps buffers queued. `USB_NO_BANDWIDTH`: the bus is full; try a
  smaller setting.
- `ddk_usb_stream_recv(dev, buf, cap, lens, max)` copies out the packets that came:
  one isochronous packet or bulk transfer each, its length with
  `USB_PACKET_ERROR` if it was lost or damaged. 0: none yet.
- `USB_EVENT_STREAM` says that packets wait, once after `recv` returned 0.
- `ddk_usb_stream_stop(dev)` selects setting 0 (or clears the endpoint's halt) and
  takes the endpoint off.

Only one of these or of `ddk_usb_control` may run for a device at a time.
`ddk_usb_control` moves up to 32 KB since 2.7.

`modules/usbnet` builds `USBNET.KMD`, the CDC ECM and NCM driver that
was `kernel/src/drivers/usbnet.rs` (with its enumeration steps in
`drivers/xhci.rs`): `probe` finds the communications interface, its
union's data interface and the first alternate setting with a bulk
pair; `attach` reads the MAC address string, NCM's transfer block
parameters and sets its receive size, selects the data interface's
alternate setting and the packet filter, starts the endpoints and
registers a NIC. Link state comes from NETWORK_CONNECTION
notifications in `event`.

Tested under QEMU with `--usb-net` (QEMU's adapter offers RNDIS first:
USBNET declines it and takes the ECM configuration) and
tools/scripts/nettesthost.py: `NETTEST config ping bulk -port 5586`
passes (DHCP, ping, 1 MB each way). Through the monitor (`device_del
usbnet`, `device_add usb-net,netdev=n0,bus=xhci.0,id=usbnet`) eth0's
link goes down and comes back with the adapter; after `KMOD UNLOAD
USBNET.KMD` the link goes down and `KMOD LOAD` takes the adapter again
(the same test passes). With a USB hub, keyboard and tablet the HID
devices stay with the kernel. NCM is checked on the host only (QEMU
has no NCM device), and no real adapter was tried since the move.

## Parallel ports

DDK 2.1 also has a class for the parallel ports' hardware:
`ddk_parport_register(ParportOps, ctx)` (`rs2_ddk::parport::register`
with the `Ports` trait), one driver at a time. The kernel keeps what
programs see (`kernel/src/parport.rs`): LPT1-LPT3, their category 5
IOCtls and settings (frame, retry, timeout, font, title, modes), the
spooler, one writer per port, and the hard-error pop-up with its retry
loop. It asks the module for a port's `info` (base, ECR, interrupt,
capabilities, PCI card or not), to `write` with the port's settings
(`ParportWrite`: communication and transfer mode, infinite retry, the
timeout), `init_printer`, `device_id`, `status`, `reset_modes` (the
modes a printer refused are tried again) and `counters`.

`modules/parport` builds `PARPORT.KMD`, the hardware half of what was
`kernel/src/parport.rs`, over `crates/parport` as before: it finds the
ports on first use (ACPI PNP0400/PNP0401 through the new
`ddk_acpi_device`, PCI cards offered to its probe as class 07h/01h, the
standard addresses), sets up the acknowledge interrupt on first output
(an ISA level through the new `ddk_isa_irq_setup`, which modules may
share, or a card's INTx), and runs the IEEE 1284 modes. Its waits sleep
on a DDK event the interrupt signals and give up when the thread is
asked to end (`ddk_thread_interrupted`; `ddk_may_sleep` tells it when
it may sleep at all). Without the module LPT1-LPT3 have no port, as on
a machine without one: output goes nowhere unless the spooler takes it.

Tested under QEMU with `-parallel file:`: `PRNTEST LPT` passes every
check and the file matches byte for byte, interrupt-driven (IRQ 7) and
with `lptpoll`; `PRNTEST LPT 1 STALL` with `lptstall=2000,4000` gets
ERROR_OUT_OF_PAPER after the timeout and finishes with infinite retry;
after `KMOD UNLOAD PARPORT.KMD` PRNTEST still passes (the bytes go
nowhere), and after `KMOD LOAD` output is interrupt-driven again.

## VMware backdoor

`modules/vmware` builds `VMWARE.KMD`, what was `kernel/src/vmware.rs`
and `drivers/vmmouse.rs`: VMware's backdoor, an `in eax, dx` on port
0x5658 (VMware, and QEMU with `vmport`, which QEMU turns on by default
on PC machines). The module makes the call itself; it touches the port
only when CPUID reports a hypervisor and stays loaded and quiet when
the backdoor does not answer. It logs the backdoor's version and the
host's clock, and serves two things:

- `\DEV\VMWARE$` on the character device class (IOCtl 0x80/1, six
  registers in and out) for VMAGENT's GuestRPC and clipboard
  ([AGENT.md](AGENT.md)).
- The absolute pointer, on the input class with DDK 2.2's PS/2 port hook.
  The host signals the pointer's data with dummy PS/2 packets on IRQ 12,
  so the kernel's PS/2 mouse, on every interrupt, asks the module first
  (`InputOps::aux_interrupt`): the module drains its queue into
  `ddk_input_pointer_abs` and answers its buttons and whether it had
  data (the PS/2 packet under way is then dropped).
  `InputOps::aux_ready` tells it when the PS/2 mouse is up, from
  `mouse::init` or at registration if it already is, and it switches the
  pointer to absolute mode then. Only the first device with the hook is
  used. A DDK 1.3 `InputOps` (without the two entries) still registers.
  Unloading switches the pointer back to relative PS/2 packets.

DDK 2.2 adds no export: `InputOps` grows by the two entries (the kernel
reads a table by its `size`), and `rs2_ddk::input::Device` gains
`PS2_AUX`, `aux_ready` and `aux_interrupt`. The kernel keeps only a
trace line naming the hypervisor.

Tested under QEMU with `--vmware --desktop`: an absolute click (QMP
`input-send-event`, `{mouse_abs ...}`) selects the LaunchPad icon;
`VMAGENT /TEST` reads the backdoor's version through `\DEV\VMWARE$`
(QEMU's vmport has no GuestRPC, so the agent then ends); `KMOD UNLOAD
VMWARE.KMD` removes the device (the agent finds none) and `KMOD LOAD`
brings back both the device and the absolute pointer. The return to
relative PS/2 motion after an unload was not seen on screen (QEMU's HMP
relative moves did not move PM's pointer in that harness even without
vmport), and the module has not run on VMware itself since the move.

## Debugging

- Each loaded module's file, name and address range are in `kmod::LOADED`
  (listed before its `init` runs); `kmod::locate(addr, f)` gives the
  module and offset of an address without allocating and with `try_lock`,
  for the panic path. The backtrace printer (`main.rs`, `backtrace`) uses
  it, so a frame inside a module prints as `DDKTEST2.KMD+0x2d9d`, in the
  log and so in the crash screen's QR report. `DEVICE=DDKTEST.KMD /PANIC`
  makes DDKTEST panic in `init`, to see one:

  ```text
  KERNEL PANIC: panicked at kernel/src/ddk.rs:125:5:
  module: panicked at src/lib.rs:221:5:
  ddktest: /PANIC asked for
  backtrace: 0xffffffff8039c3dc 0xffffffff8005c92c DDKTEST2.KMD+0x5ae2 DDKTEST2.KMD+0x711c DDKTEST2.KMD+0x2d9d DDKTEST2.KMD+0x31ec 0xffffffff800e3251 ...
  ```

  `llvm-nm -n target/modules/DDKTEST.KMD` turns the offsets into
  `rust_begin_unwind`, `panic_fmt`, `panic_now` and the module's init.
- The kernel log names each module as it loads: file, name, DDK version,
  base address, size.
- `MODLIST` (a small text-mode program over a new `DosQuerySysInfo`-style
  call, or an IOCtl on `RESMGR$`) lists the loaded modules.
- lldb against QEMU's gdbstub: `target modules add` with the module's
  unstripped ELF (`target/modules/NAME.KMD`) and `--slide` at the logged
  base address.

## Building and packaging

- `crates/rs2-ddk` in the workspace (no proc macros).
- Modules are crates under `modules/`, each its own Cargo workspace (so the
  kernel's `.cargo/config.toml` flags and profiles do not apply), a
  `staticlib` with `panic = "abort"`, and with its file name in
  `[package.metadata.rs2] kmd = "NAME"`. `cargo xtask build` (and `run`,
  `iso`) builds every one (`build_modules`: `CARGO_TARGET_DIR=target/modules`,
  `RUSTFLAGS="-C relocation-model=pic -C force-frame-pointers=yes"`), links
  it with the toolchain's rust-lld into `target/modules/NAME.KMD`, and puts
  a copy stripped of debug information in the ESP's `\RS2\MODULES`.
- `test = true` in the same table leaves a module out of `--dist` builds.
  `modules/ddktest` (DDKTEST.KMD) is such a module: at load it checks the
  heap (`Vec`, `BTreeMap`, `String` growth), DMA memory, address
  translation, a module static, PCI configuration space, the spin lock and
  the uptime, then two kernel threads exchange an event after a 100 ms
  sleep. Every development boot runs it.
- **Installed systems.** The boot image carries every built module as
  `C:\RS2\BOOT\MODULES\NAME.KMD` too (beside `RS2\BOOT\KERNEL`), and the
  installer's `boot_files` copies them into the installed EFI system
  partition's `\RS2\MODULES`, on a new installation and on an update. An
  update replaces modules by name; one dropped from a later version stays
  behind (the installer has no way yet to tell rs2's modules from others).
- Later, for CONFIG.SYS loading: `.KMD` files in `C:\OS2\BOOT` of the boot
  image as well.
- A CI job builds every module against the current DDK, and a test boots
  QEMU with a NIC handled only by a module (PCnet: `-nic user,model=pcnet`)
  and checks the network comes up.

## Plan

1. **DDK crate and exports.** `crates/rs2-ddk` with logging, allocation,
   PCI configuration, MMIO mapping, port I/O, IRQ setup, kernel threads and
   the NIC vtable; the kernel's export table. **Done**: 29 exports (version,
   log, panic, heap, DMA memory, MMIO, PCI configuration, interrupts,
   spin-locked sections, time, threads, events, network adapters); on the
   module side an allocator, a panic handler, `log!`, `module!`, port I/O,
   `pci::Device`, `dma::Dma`, `irq::setup`, `sync::SpinLock`, `Event`,
   `thread::spawn` and `net::Nic`/`net::register`.
2. **Module loader.** Map an `ET_DYN` into the module region with W^X,
   resolve imports against the export table, apply relocations, check
   `rs2_module`, call `init`. Boot modules from `bootinfo`. **Done**
   (`kernel/src/kmod.rs`, `modules/ddktest`, xtask's `build_modules`,
   `rs2nomod`). Tested under QEMU: DDKTEST passes all its checks, a module
   importing a function the kernel does not export is refused and the
   others still load, and `rs2nomod` loads none (release build).
3. **PCI driver registry.** Replace the probe list in `drivers::init` with
   the table; built-in drivers register statically; modules add entries.
   **Done** (`drivers/registry.rs`, module threads held until boot is
   done, RMVIEW naming modules). Tested under QEMU: DDKTEST declines an
   e1000, which the built-in driver then runs (DHCP lease), and drives
   QEMU's `edu` device (`-device edu`): MMIO registers and an MSI interrupt
   round trip. PCnet with HDA, and ES1370, still come up built in.
4. **Proof: PCnet as a module.** `kernel/src/drivers/pcnet.rs` is 467 lines
   and uses only printing, PCI, port I/O, a spin lock, DMA buffers (the
   virtio `Dma` helper), a timed wait, INTx setup and `net::register`. Move it to `modules/pcnet/`, boot QEMU with a PCnet card,
   reach the network. **Done** (December 2026): `modules/pcnet` builds
   `PCNET.KMD` (31 KB), the kernel no longer has a PCnet driver, the boot
   volume carries the modules in `C:\RS2\BOOT\MODULES` and the installer
   copies them to the ESP's `\RS2\MODULES`. Tested under QEMU: the live CD
   with `--net pcnet` gets a DHCP lease through PCNET.KMD; a fresh JFS
   install (`install /disk:1 /new:jfs /yes`) booted from NVMe loads
   PCNET.KMD from its ESP and gets a DHCP lease.
5. **CONFIG.SYS loading** from C:, the second matching pass, backtrace
   symbols, read-only RELRO. About 1-2 days. **Done** (December 2026).
   Tested under QEMU with `--net pcnet --cmdline rs2nomod=PCNET.KMD` and
   a CONFIG.SYS with `BASEDEV=PCNET2.KMD` (a copy in `C:\OS2\BOOT`),
   `DEVICE=\RS2\TEST\DDKTEST2.KMD /hello world`, a missing module and
   `BASEDEV=PCNET.KMD`: the boot copy is skipped, PCNET2.KMD loads from C:,
   gets 00:02.0 in the second pass and a DHCP lease, DDKTEST2 gets its
   arguments and passes its checks, the missing file and the skipped one
   are logged. QEMU's `info mem` shows PCNET.KMD all read-only and only
   DDKTEST's data page writable; `/PANIC` gives the backtrace above.
6. **Sound and block classes.** The `audio::Output`/`Input` refactor to
   traits and the vtables, then ES137x (506 lines) as the second proof module.
   About 3 days. **Done** (December 2026): DDK 1.1 (modules built for 1.0
   still load). `ES137X.KMD` (28 KB) passes AUDTEST and
   `tools/scripts/audcheck.py` on QEMU's ES1370 (playback through
   `--sound-wav`, recording from `--sound-in tone:440`); HD Audio, still
   built in, passes too through the trait. DDKTEST's `/DISK` argument
   registers a 1 MB FAT12 RAM disk: loaded from CONFIG.SYS it is mounted
   as the next letter, and CMD reads `HELLO.TXT`, copies it and appends to
   the copy; from a boot module (a test build) it is a drive at boot.
7. **Later:** unloading (`exit`, reference counts on the vtables, IRQ and
   thread teardown); module signing; display and input classes.
   **Done** (December 2026): unloading (DDK 1.2, [Unloading](#unloading)),
   signing ([Signing](#signing)), and the display and input classes
   (DDK 1.3, [Display and input](#display-and-input), `BGA.KMD`).

Steps 1-4 give a working end-to-end result in roughly a week. Steps 5-6 make
it usable for real drivers.

## Which drivers are modules

The rule: **a driver stays built in when rs2 cannot reach a working
command line or desktop without it, or when it is woven into a kernel
subsystem the DDK has no class for. Every driver whose absence only
costs a feature (network, sound, an accelerated display) is a module.**
So `rs2nomod`, the way out of a module that crashes at boot, still gives
a system that boots from its disk and takes keyboard and mouse input,
just without network and sound, and with the firmware's frame buffer.

The cost that once argued for keeping busy drivers (e1000, HD Audio)
built in, a call through a vtable per frame or per mixer tick, is lost in
the device I/O around it; under QEMU the module drivers behave as the
built-in ones did (DHCP, AUDTEST, audcheck).

| Driver | Where | Why |
|---|---|---|
| PCnet, e1000/e1000e, vmxnet3 | `PCNET.KMD`, `E1000.KMD`, `VMXNET3.KMD` | Network: `NicOps` covers them fully |
| HD Audio, AC'97, ES137x | `HDA.KMD`, `AC97.KMD`, `ES137X.KMD` | Sound: `AudioOutOps`/`AudioInOps`; the first device that comes up is used; HDA turns a laptop's speakers off while headphones are plugged in, so each declines when another is in use. HDA takes PCI class 04.03, and 04.01 of Intel's chipsets with an audio DSP (most laptops since 2018), whose DSP is not used: those are started only once threads run (during boot a Zenbook UX8402 stopped; heard there 2027-01-02), and not at all with `nohdadsp` on the command line. `STEPS=n` stops the start of a controller after step `n`, each logged; `COEF=index:clear:set` (hexadecimal) changes a Realtek codec's coefficient, to try what a machine's speakers need |
| Bochs VGA, Intel Gen9 | `BGA.KMD`, `IGFX.KMD` | Display and GPU classes; the GOP frame buffer remains without them |
| NVIDIA with a GSP | `NVGPU.KMD` | The 3D class (DDK 2.4) for Vulkan (NVK) and OpenGL (Zink), and the display class for the card's own output, with `nvgsp` on the command line only ([NVIDIA.md](NVIDIA.md)) |
| AHCI, IDE, NVMe | built in | The boot disk: `rs2nomod` must still boot |
| PVSCSI, MPT (LSI Logic) | built in | Boot disks on VMware and ESXi, and they share `drivers/scsi.rs` with virtio-scsi and USB storage. A module could carry them (the boot loader preloads `\RS2\MODULES`), but `rs2nomod` would then lose the boot disk |
| xHCI, hubs, HID, USB storage | built in | USB keyboards and mice are the only input on machines like the Surface; boot sticks |
| Touchpads on I2C buses (HID over I2C) | `I2CHID.KMD` | The input class, and DDK 2.5's list of such devices ([I2C touchpads](#i2c-touchpads)) |
| Webcams (USB Video Class) | `USBCAM.KMD` | Streams of DDK 2.7 ([Streams](#streams)); serves `\DEV\CAMERA$` ([CAMERA.md](CAMERA.md)) |
| USB Ethernet (CDC ECM, NCM) | `USBNET.KMD` | The USB driver class of DDK 2.1 ([USB drivers](#usb-drivers)); xHCI runs its transfers |
| Parallel ports | `PARPORT.KMD` | The parallel port class of DDK 2.1 ([Parallel ports](#parallel-ports)); the kernel keeps LPT1-LPT3, their IOCtls and the spooler |
| virtio (block, SCSI) | built in | Boot disks ([What stays built in](#what-stays-built-in)) |
| virtio-9p, virtio-fs (host folders) | built in | File systems, which the DDK has no class for (see *File systems as modules* below); they use the kernel's virtio transport |
| virtio-gpu | `VIOGPU.KMD` | The display class for 2D and the 3D class of DDK 2.0 for virgl ([virtio-gpu](#virtio-gpu)); the firmware's framebuffer remains under `rs2nomod` (none with `virtio-gpu-pci`) |
| virtio-net | `VIONET.KMD` | The network class ([virtio-net](#virtio-net)) |
| virtio-input | `VIOINPUT.KMD` | The input class, with the DDK's module-side virtio transport ([virtio-input](#virtio-input)), and DDK 2.3's touch screens ([Touch screens](#touch-screens)); PS/2 remains under `rs2nomod` |
| virtio-rng | `VIORNG.KMD` | The entropy class of DDK 1.10 ([Entropy sources](#entropy-sources)); RDRAND remains under `rs2nomod` |
| virtio-console | `VIOCON.KMD` | The character device class serves `\DEV\VIOCON$`, `\DEV\VDAGENT$` and `\DEV\QEMUGA$` ([virtio-console](#virtio-console)); under `rs2nomod` the guest agents have no port |
| Floppy | built in | Not a PCI function (the registry offers only those), and tied into the diskette `DosDevIOCtl`s and removable-media file system |
| VMware backdoor (absolute pointer, `VMWARE$`) | `VMWARE.KMD` | The input class with DDK 2.2's PS/2 port hook and the character device class ([VMware backdoor](#vmware-backdoor)); under `rs2nomod` the pointer is relative PS/2 and VMAGENT has no channel |
| VMware SVGA II (+ SVGA3D) | `SVGA.KMD` | The display class for modes, cursor and damage; the 3D class (DDK 1.7's SVGA3D class until 2.0) for the device behind RS2API 710-712 ([VMware SVGA II](#vmware-svga-ii)), whose handles stay in `api/svga.rs` |
| VirtualBox VMMDev | `VBOX.KMD` | The character device class of DDK 1.8 serves `\DEV\VBOXGST$` and its clipboard `DosDevIOCtl`s ([Character devices](#character-devices)) |
| Intel AX211 Wi-Fi (`iwx`) | `IWX.KMD` | New, never in the kernel ([WiFi chips](#wifi-chips)) |
| Intel Gen12 graphics (`xegfx`) | `XEGFX.KMD` | New, never in the kernel: the 3D class and the display class, with the Zenbook's second screen; starts by itself on `8086:a7a0` only ([GPU.md](GPU.md), "Intel Gen12") |
| Marvell Wi-Fi (`mwifiex`) | `MWIFIEX.KMD` | The WLAN class of DDK 1.6 ([WiFi chips](#wifi-chips)); the WPA supplicant and connection manager stay in `net::wlan` |

That leaves no PCI driver that could move out without giving up booting
or typing under `rs2nomod`.
The installer copies every `.KMD` of `C:\RS2\BOOT\MODULES` to the
ESP's `\RS2\MODULES` and an update replaces them by name, so an updated
system gets the new modules with the kernel that needs them. The boot
information has room for 32 modules (`MAX_MODULES`, magic `RS2BOOT3`).

## Open questions

- **Which drivers move out of the kernel?** Answered: see
  [Which drivers are modules](#which-drivers-are-modules).
- **Signed modules.** Done: see [Signing](#signing). `rs2modsig=require`
  as the default waits for Secure Boot.
- **Interrupt context.** Several kernel traits have rules about what may run
  in the timer interrupt (`Nic::rx_pending`: try_lock only). The DDK has to
  spell these out per call, since a module author cannot read the kernel's
  locking comments.
- **File systems as modules** (`IFS=`): the `FileSystem` trait is much wider
  than a driver's, and HPFS, JFS, FAT and ISO 9660 all have to be built in to
  boot anyway. Left out of this design: exFAT, NTFS, ext2/3/4 and the host
  folder file systems (virtio-9p, virtio-fs) are built in too.

## IBM drivers

For completeness, what loading IBM's OS/2 driver binaries would need, and why
this design does not try:

- Running 16-bit protected-mode code at ring 0. Long mode's compatibility
  mode allows 16-bit code segments, and rs2 already handles 16:16 addressing
  for NE programs, but only at ring 3.
- The DevHlp interface (about 100 services) and the device driver header and
  strategy routine with request packets, for `.SYS` drivers.
- The ADD/DMD model (IORBs, the device table) for storage, and the IFS
  interface for file systems.
- Interrupt delivery to the driver's 16-bit handler, `DevHlp_EOI`, context
  hooks, and the driver's view of physical memory (`PhysToVirt`, GDT
  selectors).

The drivers it would bring are almost all for hardware rs2's own drivers
cover better, or that no longer exists (ISA sound cards, Token Ring, old SCSI
adapters). If one specific driver is ever needed, the right move is a native
module for that hardware, written by studying the IBM binary in Ghidra.

## I2C touchpads

Most laptops' touchpads (and some touch screens) are HID devices on an I2C bus
of the chipset. ACPI lists them as `PNP0C50`. `I2CHID.KMD` drives the
touchpads, on the controllers Intel and AMD use (Synopsys DesignWare):

- DDK 2.5 adds one export, `ddk_acpi_i2c_hid` (`rs2_ddk::acpi::i2c_hid`). The
  kernel's `acpi` thread runs the AML: it finds the devices that are there
  (`_STA`), their address and controller (`_CRS`), the register of the HID
  descriptor (`_DSM`), the bus's timing (`FMCN`, `SSCN`), and gives device and
  controller power (`_PR0`, `_PS0`). The log has one line for each
  (`acpi: ...: HID on ...`).
- Intel laptops' firmware may leave these controllers without an address for
  their registers (a Zenbook UX8402 does). The kernel then wakes the controller
  and puts them at a free place of the PCI root's window above 4 GB
  (`acpi: ...: registers ... put at ...`).
- `crates/i2chid` is the protocol and the controller, tested on the host
  against a simulated controller with a device; `crates/hidreport`, which the
  xHCI driver uses too, reads the reports.
- A touchpad sends mouse reports until it is switched to its touchpad mode,
  which is not done: pointer, buttons, and a wheel if its mouse has one.
- A touch screen's first finger is the pointer, touching is button 1. Gestures
  and more fingers are not used. A very wide one is a laptop's second screen
  (the Zenbook's ScreenPad): its touches are for the part of the desktop that
  is there, and do nothing while there is none.
- A pen (the digitizer's Pen collection of a touch screen, as both of the
  Zenbook's have) moves the pointer before it touches. Its tip is button 1,
  and so is its eraser; with the button on its barrel held it is button 2.
  While the pen is near, touches are ignored: the hand rests on the screen.
  Its pressure and tilt are read by nobody yet.
- No interrupts: they arrive at a GPIO controller, for which there is no
  driver. A thread asks each device every 8 ms, every 20 ms when still, every
  2 ms while a pen is near.
- A device that stops answering is set up again every 2 s until it is back
  (the Zenbook's lower touch screen was lost once, after 135 s).
- `KMOD UNLOAD I2CHID.KMD` and `KMOD LOAD I2CHID.KMD log` write the report
  descriptor and the first 200 reports to the log (`KMOD LOG`), a pen's too.

DDK 2.6 adds what that needs, for screens one above the other:

- `DisplayOps::main_rows` (`Display::main_rows`): the desktop's rows on the
  main screen, when the mode goes on on a second one below it. The kernel asks
  after each mode change, and tells PM (`Rs2QueryDisplay`, the flags' high
  half). `mainrows=N` on the kernel's command line makes the first N rows of any
  display the main screen, to try PM's side in an emulator.
- `ddk_input_pointer_screen` (`Handle::pointer_screen`): an absolute position
  on screen 0 or 1.
- `ddk_acpi_second_screen` (`rs2_ddk::acpi::second_screen`): the light and the
  power of the second screen, where the firmware has them (ASUS). Without
  them the panel is not on its port.
- `ddk_acpi_try` (`rs2_ddk::acpi::try_method`): calls an ACPI method and logs
  what it returns, for writing drivers. `ACPITRY.KMD` (`modules/acpitry`, not
  on the live image) does it from a command line, reads and writes device registers and ports,
  and copies the firmware's tables (`TABLES`, then `DUMP=`).
- `ddk_card_power` (`rs2_ddk::acpi::card_power`): the power of the card on a
  PCI bus off and on again, through the `_PR3` of its port (a laptop's second
  GPU). NVGPU has it cut when nothing uses the card.
- `ddk_probe_later` (`rs2_ddk::kernel::probe_later`): a boot module's probe
  runs with the clock standing still and nothing able to sleep. One that
  needs them asks for a second call, before PM and the network start.
- `GpuInfo::max_subslices` and `max_eus`, how its EU mask is laid out.

QEMU has no such controller. There, only the ACPI part was run, with a table of
its own (`-acpitable`) that describes a touchpad.
