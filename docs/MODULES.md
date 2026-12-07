# Loadable kernel modules (design)

Status: step 1 of the [plan](#plan) done (the DDK crate and the kernel's
exports); no module loader yet. December 2026.

Today every hardware driver is compiled into the kernel (`kernel/src/drivers/`,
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
  in it is a kernel crash, exactly as for a built-in driver.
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
  context pointer: `DdkNicOps` (the methods of `net::Nic`), `DdkBlockOps`
  (`fs::block::BlockDev`), `DdkAudioOps` (an `audio::Output`), later display
  and input.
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
  `R_X86_64_GLOB_DAT`, `R_X86_64_JUMP_SLOT` and `R_X86_64_64`: exactly the
  set `kernel/src/loader/elfload.rs` already applies to 64-bit user-space
  programs. The relocation code can be shared rather than written again.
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
1.0, 29 exports`. The loader resolves a module's undefined symbols by name
against this table only; a module cannot reach kernel internals that are
not exported.

### Where modules live in memory

A new kernel region of its own, PML4 slot 448
(`0xFFFF_E000_0000_0000`, 512 GB, unused today; to be confirmed against the
memory layout in [ARCHITECTURE.md](ARCHITECTURE.md#memory-layout)). Each
module's segments are mapped from fresh physical pages with W^X permissions:
text read-only and executable, read-only data and the GOT after relocation
read-only, data and bss writable and no-execute.

## Driver matching: registries instead of the probe list

`drivers::init` today is one loop over the PCI functions with a hardcoded
test per driver (`ahci::probe`, `e1000::probe`, `pcnet::probe`, ...). For
modules to take part, this becomes a table:

```rust
struct PciDriver {
    name: &'static str,
    ids: &'static [PciMatch],      // vendor/device, or class/subclass/progif
    probe: fn(&pci::Device) -> Probed,
    priority: u8,                  // a module may override a built-in one
}
```

The built-in drivers register entries statically; a module's `rs2_module`
match table becomes entries at load time. Matching runs once all boot modules
are loaded, so a module can claim a device a built-in driver would otherwise
take (the higher priority wins; a function is given to one driver).

The device classes that are closed enums today have to become open:

- **Storage** already goes through `Arc<dyn BlockDev>`; the probe returns
  disks and optical drives as now.
- **Network** already goes through `Arc<dyn Nic>` and `net::register`.
- **Sound** is `audio::Output` and `audio::Input`, enums over HDA, AC'97
  and ES137x with an `each!` macro. They become `Box<dyn AudioOut>` and
  `Box<dyn AudioIn>`. This is the largest refactor of the three.
- **Display** (`svga`, `igfx`, `vbox`) is left built in at first: the display
  path reaches into PM, GPU and page flipping, and no one needs a display
  module yet.

The resource manager (`resmgr.rs`, shown by RMVIEW and the Hardware Manager)
lists a module's driver by the module's name, so RMVIEW shows `PCNET.KMD`
for the card it drives.

## Loading

1. **The UEFI and BIOS loaders already preload files**: every file in
   `\RS2\MODULES` reaches the kernel as a `bootinfo::Module` (that is how
   `C.IMG` arrives). `.KMD` files among them are boot modules, available
   before any disk driver has run. This handles storage controllers whose
   driver is a module.
2. **CONFIG.SYS** is read once C: is mounted. Each `BASEDEV=` or `DEVICE=`
   line naming a `.KMD` file loads it from the path given, or from
   `C:\OS2\BOOT` when the name has no path (where OS/2 keeps `BASEDEV`
   drivers). Arguments after the name are passed to `init` as a string, as
   OS/2 passes them to a driver. Lines naming IBM's drivers stay recorded and
   ignored, as now.
3. After CONFIG.SYS, matching runs again for the PCI functions still without
   a driver, so a NIC or sound card module loaded from C: finds its device.

A module that fails to load (bad magic, unsupported DDK version, a symbol not
exported, `init` returning an error) is logged and skipped; boot continues.
`RS2NOMOD` on the kernel command line skips all modules, as a way out of a
module that crashes the system at boot (the Recovery Choices could offer it
too).

## Debugging

- Each loaded module's name and address range go into a table the
  backtrace printer (`main.rs`, `backtrace`) consults, so a frame inside a
  module prints as `PCNET.KMD+0x1a2c`, not a bare address. The crash screen's
  QR report gets the same table.
- The kernel log names each module as it loads: name, DDK version, base
  address, size.
- `MODLIST` (a small text-mode program over a new `DosQuerySysInfo`-style
  call, or an IOCtl on `RESMGR$`) lists the loaded modules.
- lldb against QEMU's gdbstub: `target modules add` with the module's
  unstripped ELF and `--slide` at the logged base address.

## Building and packaging

- `crates/rs2-ddk` in the workspace (no proc macros).
- Modules are crates under `modules/` (`modules/pcnet/`), built by
  `cargo xtask modules` with the kernel's target and `relocation-model=pic`,
  stripped of debug information as the kernel is (`xtask/src/elf.rs`).
- `work/modules.txt` already places extra files in `\RS2\MODULES`; packaging
  adds the built `.KMD` files there or in `C:\OS2\BOOT` of the boot image.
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
   resolve imports against the export table, apply relocations (sharing
   `elfload.rs`'s code), check `rs2_module`, call `init`. Boot modules from
   `bootinfo`. About 2 days.
3. **PCI driver registry.** Replace the probe list in `drivers::init` with
   the table; built-in drivers register statically; modules add entries.
   About 1-2 days.
4. **Proof: PCnet as a module.** `kernel/src/drivers/pcnet.rs` is 467 lines
   and uses only printing, PCI, port I/O, a spin lock, DMA buffers (the
   virtio `Dma` helper), a timed wait, INTx setup and `net::register`. Move it to `modules/pcnet/`, boot QEMU with a PCnet card,
   reach the network. About 1 day.
5. **CONFIG.SYS loading** from C:, the second matching pass, `RS2NOMOD`,
   backtrace symbols. About 1-2 days.
6. **Sound and block classes.** The `audio::Output`/`Input` refactor to
   traits and the vtables, then ES137x (506 lines) as the second proof module.
   About 3 days.
7. **Later:** unloading (`exit`, reference counts on the vtables, IRQ and
   thread teardown); module signing; display and input classes.

Steps 1-4 give a working end-to-end result in roughly a week. Steps 5-6 make
it usable for real drivers.

## Open questions

- **Which drivers move out of the kernel?** Nothing has to; the kernel's size
  is not a problem today. A reasonable rule: storage drivers needed to boot
  stay built in; drivers for rare hardware (PCnet, ES137x, MPT, PVSCSI) are
  the candidates. Moving out a driver that is in daily use (e1000, HDA, xHCI)
  costs a vtable call per operation and is not worth it.
- **Signed modules?** A module is ring-0 code. Only the system can write
  `C:\OS2\BOOT` on an rs2 installation, but nothing stops someone writing a
  `.KMD` to the ESP. Signing (an Ed25519 key in the kernel, a signature
  section in the module) could come with a secure-boot story, not before.
- **Interrupt context.** Several kernel traits have rules about what may run
  in the timer interrupt (`Nic::rx_pending`: try_lock only). The DDK has to
  spell these out per call, since a module author cannot read the kernel's
  locking comments.
- **File systems as modules** (`IFS=`): the `FileSystem` trait is much wider
  than a driver's, and HPFS, JFS, FAT and ISO 9660 all have to be built in to
  boot anyway. Left out of this design.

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
