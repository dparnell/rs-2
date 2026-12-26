# Drivers in processes of their own (design)

Status: stage 1 is being built on the branch `driver-processes`.
December 2026.

Loadable modules ([MODULES.md](MODULES.md)) run in ring 0 with the kernel's
privileges: a bug in one is a kernel crash. This document describes how a
`.KMD` could run in a process of its own in ring 3 instead, so that a
driver that crashes ends, its device is stopped, and it is started again
while the system goes on.

The aim is to move the drivers out of ring 0 one at a time, until only
those are left that have to be there ([What stays in ring
0](#what-stays-in-ring-0)). The stages below cover the modules. Storage and
USB may follow, depending on what the first stages measure
([Later](#later)). The file systems, the network
stack and the OS/2 API stay in the kernel: this makes rs2 a kernel with
isolated drivers, not a microkernel.

## Goals

- Ring 3 is where a driver belongs. One that stays in ring 0 needs a reason,
  written down in [What stays in ring 0](#what-stays-in-ring-0).
- Drivers move one by one, and each can go back into the kernel by a switch
  while it proves itself.
- A driver's crash, endless loop or wild pointer does not stop the system.
- The same signed `.KMD` file runs in the kernel or in a process: where is
  decided when it is loaded, not when it is built.
- A driver process reaches its own device and memory, and nothing else the
  kernel can keep from it.
- A driver can be debugged, profiled and watched like a program.

## Non-goals

- **Protection from a hostile driver without an IOMMU.** A device writes
  wherever its driver tells it to. Until stage 5 this contains bugs in the
  driver's own code, not bad DMA addresses.
- **A pure microkernel.** See [Later](#later).
- **IBM's drivers**, as in MODULES.md.

## Why ring 3 and not ring 1

The kernel runs in long mode, and there ring 1 protects nothing:

- Page tables know two kinds of access, user (ring 3) and supervisor
  (rings 0 to 2). Ring 1 code can read and write every kernel page that is
  mapped.
- Segment limits, which kept OS/2's rings apart, are ignored for 64-bit
  code and data.
- Page tables without the kernel in them would isolate a ring 1 driver, but
  the entry code, descriptor tables and stacks have to stay mapped, within
  its reach. That costs as much as a process and protects less.

What ring 1 seems to offer, ring 3 has too: device registers are mapped
like any memory, and the TSS's I/O permission bitmap grants single ports.

## What helps and what is in the way

What the code looks like today, and what follows from it.

**In favour**

- A module reaches the kernel only through the 65 `ddk_*` functions the
  loader resolves by name. Other functions under the same names are enough
  to run it elsewhere.
- Every call into a module goes through a table of function pointers and
  its `kmod::Gate`, and `detach_owner` takes all of a module's objects out
  of the kernel. A driver that died can be removed the same way.
- Drivers get DMA memory from `dma::Dma`. Only DDKTEST asks for the
  physical address of anything else (`ddk_virt_to_phys`).
- The processor instructions they use besides ordinary ones are `in`, `out`
  and `clflush`, which work in ring 3 (the first two with the bitmap).
- `task::process::exec` already starts a program from inside the kernel
  (PMVIOWIN), and 64-bit programs have an ELF loader, threads and memory.
- A NIC loaded again takes its old interface back by its MAC address, with
  its addresses and connections.

**In the way**

- `ddk_spin_enter` turns interrupts off. Ring 3 cannot.
- The kernel calls some table entries where it cannot wait: from the timer
  tick (`Nic::rx_pending`, the sound mixer with its lock held, `set_leds`,
  the display's `update`, a GPU's `tick`) and from interrupts
  (`aux_interrupt`).
- Tables pass kernel pointers: frames, disk buffers, a sound ring the mixer
  writes, and a callback (`RxSink`) that receives frames.
- The 64-bit arena (`vm64.rs`) holds only private memory, and the swapper
  may take any page of it. A driver needs device memory and shared memory
  there, and pages that stay.
- The TSS has no I/O bitmap (`iomap` points past its end).
- There is no code for an IOMMU, for resetting a PCI function, or for
  PCIDs. Without PCIDs each switch to another process flushes its TLB
  entries.

## Overview

```text
 ring 3   DRVHOST.EXE, one process per driver
          +-----------------------------------------------+
          | E1000.KMD (unchanged)                         |
          |    | ddk_* imports         ^ NicOps, handlers |
          | the DDK runtime (rs2-ddk-user)                |
          +----|-----------------------|------------------+
               | RS2API 810-829        | requests, interrupts,
               | (int 0x99)            | shared rings
 ring 0   +----v-----------------------|------------------+
          | drvproc.rs: grants, channels, death, restart  |
          | proxies: ProxyNic, ProxyEntropy, ...          |
          +-----------------------------------------------+
            net, chardev, audio, input (unchanged)
```

- **DRVHOST.EXE** is an ordinary 64-bit program in `C:\RS2`. It holds the
  DDK runtime and runs one `.KMD`.
- **The runtime** implements the 65 `ddk_*` functions in ring 3, keeps the
  tables a driver registers, and calls them when the kernel asks.
- **`kernel/src/drvproc.rs`** is the kernel's side: what each driver process
  may touch, how it is asked for things, and what happens when it ends.
- **Proxies** implement the kernel's existing traits (`net::Nic`,
  `audio::AudioOut`...), as `ModuleNic` and its like do for modules in the
  kernel. The layers above see no difference.

One driver per process: a crash takes nothing else along, and the grants
are easy to state.

## Loading

**Choosing.** At first by the kernel command line, as `rs2nomod` works:
`rs2drvproc=VIORNG.KMD,E1000.KMD`. `KMOD LOAD /P FILE` does it for one
module by hand. Once a driver has proved itself, a flag in its
`ModuleInfo` makes the process its default, and `rs2drvproc=none` puts
everything back into the kernel.

**When.** DRVHOST is on C:, so driver processes start after C: is mounted,
where CONFIG.SYS's modules load now. A chosen module the boot loader
brought is held back until then, and so are the PCI functions it matches
(else a built-in driver would take them). No chosen module may be needed to
reach C:. That holds for all of today's modules on supported machines,
since the boot disks' drivers are built in.

**The image.** The kernel, not DRVHOST, loads the `.KMD`:

1. It checks the signature by the same policy (`rs2modsig=`).
2. It builds the image as `kmod::load` does, with the imports resolved to
   addresses DRVHOST hands over (in the order of `EXPORT_NAMES`).
3. It maps the pages into the process with their final permissions: no page
   writable and executable, and none that DRVHOST could make so.

`kmod.rs`'s ELF reader and relocation code is split out so both ways use it.

**Probing.** The registry offers a function to a driver process as it does
to a module, as a request that is waited for. The process gets access to
the function for the probe, and loses it again if it declines.

## The DDK in ring 3

| Exports | In a driver process |
|---|---|
| `ddk_alloc`, `_free`, `_realloc`, `_alloc_zeroed` | The runtime's own heap, in pages that are never swapped |
| `ddk_dma_alloc`, `_free` | Kernel call: contiguous pages, mapped into the process. The runtime keeps a list of (physical, address, size) |
| `ddk_phys_to_virt`, `ddk_virt_to_phys` | Looked up in that list. Anything else is null or 0, and logged |
| `ddk_mmio_map` | Kernel call, checked against the function's BARs |
| `ddk_pci_read32`, `_write32` | Kernel call, checked (see [Grants](#grants)) |
| `ddk_irq_setup`, `ddk_isa_irq_setup` | Kernel call, and a thread that runs the handler |
| `ddk_spin_enter`, `_exit`, `_relax` | A count per thread. See [Locks](#locks-and-priorities) |
| `ddk_event_*`, `ddk_sleep_ms`, `ddk_yield`, `ddk_thread_spawn` | Semaphores and threads of the process |
| `ddk_uptime_ms`, `ddk_tsc_per_ms`, `ddk_version`, `ddk_cmdline` | A read-only page the kernel keeps |
| `ddk_log`, `ddk_file_read`, `ddk_acpi_device` | Kernel calls |
| `ddk_panic` | Logs, then ends the process |
| `ddk_*_register` | The runtime keeps the table and tells the kernel the class and its facts |
| `ddk_net_kick`, `ddk_input_*`, `ddk_gpu3d_signal`... | A kernel call, or an entry in a shared ring |

Module code stays as it is. Where a driver turns out to rely on ring 0 it
is changed so that both ways work, and MODULES.md gets the rule.

The kernel calls are new RS2API ordinals from 810 (800-802 are KMOD's),
listed for 64-bit programs in `api64.rs`. They fail with
ERROR_ACCESS_DENIED for every process the kernel did not start as a driver.

## Grants

The kernel keeps, for each driver process, what it may touch.

- **PCI configuration space:** only its own functions. Reads are free.
  Writes to the BARs are refused unless they put back the value that was
  there (MWIFIEX does so after a chip reset), and writes to the MSI and
  MSI-X capabilities are refused: the kernel owns interrupt routing.
- **Device memory:** only inside its functions' memory BARs, uncached. A
  page that holds nothing but the MSI-X table is not mapped.
- **Ports:** its functions' I/O BARs, what `ddk_acpi_device` returned to it,
  and ports the module declares. The last need a new optional field at the
  end of `ModuleInfo` (it has a size field), for example 0x1CE-0x1CF for
  BGA.
- **DMA memory:** what it allocated, up to a limit per process.
- **Interrupts:** its functions' own.

The I/O bitmap is 8 KB per CPU behind the TSS. The switch to a driver
process with ports copies its bitmap in if this CPU last held another one.
All other processes keep an `iomap` offset past the end, as now.

Two kinds of region are added to the 64-bit arena: *foreign* memory (device
registers, DMA pages, shared rings), whose frames do not belong to the
address space and are never swapped or freed with it, and *pinned* private
memory. Everything in a driver process is one or the other. A page fault in
a driver that waited for the disk could otherwise wait for itself.

## Talking to a driver

### Requests

Each driver process has a channel: a shared page range with request slots
and a data area. The kernel fills a slot (class, operation, arguments, data
copied in), wakes one of the runtime's request threads and waits. The
thread calls the table entry, and answers with a kernel call.

- A kernel thread that waits holds no spin lock. It may hold a sleeping
  lock of the layer above (the network stack's, a keychain's).
- Every wait has a time limit that belongs to the operation, longer than
  the driver's own. When it passes, the driver counts as hung and is ended.
- The process's death ends every wait at once with an error.
- **Nothing in shared memory is trusted.** The kernel copies a value once,
  then checks the copy: lengths, offsets and indices can change under it.

### Calls that cannot wait

Calls from the timer tick, an interrupt or under a spin lock never become
requests. They become one of:

- **shared state** the driver keeps current and the kernel reads (link up,
  frames waiting, a sound position with its time), or
- **posted messages** nobody waits for (LEDs, cursor position, damage).

### Interrupts

`ddk_irq_setup` allocates the vector in the kernel. Its handler there only
counts and wakes the process's interrupt thread, which calls the module's
handler in ring 3.

- **MSI and MSI-X** need nothing more. Messages that arrive while the
  handler runs are one more run of it.
- **INTx and ISA levels** stay asserted until the driver has quieted its
  device. The kernel masks the input at the IOAPIC, and unmasks it when the
  handler has returned. Other devices on that input wait for it, so a
  driver process that dies or hangs must lose its handler and have the
  input unmasked. E1000 on QEMU's 82540EM and PCNET need this path.

### Network frames

Two rings in shared memory, frames copied into slots of 2 KB:

- **Sending:** `ProxyNic::send` copies the frame into a slot and wakes the
  driver only if it is asleep. A full ring returns false, as a full
  transmit ring does now. The kernel does not wait.
- **Receiving:** after an interrupt the runtime calls the driver's
  `receive`, whose sink copies frames into the ring, then kicks the network
  thread. `rx_pending` is a look at the ring's indices.
- `name`, `mac` and `mtu` are read once at registration. `link_up` and
  `gone` are shared state.

One wake-up serves as many frames as are there. That is what makes the cost
bearable under load.

### Sound

The mixer calls `position` and writes the ring from the timer tick, with
its lock held. The ring is DMA memory the kernel also reaches, so writing
it stays as it is. The position becomes shared state: a driver thread
publishes (frame, TSC) at short intervals and the proxy adds the time since
then. Whether that is steady enough is for stage 4 to find out. If not,
sound stays in the kernel.

## Locks and priorities

In the kernel a spin lock turns interrupts off so that an interrupt handler
on the same CPU cannot wait for a lock its own CPU holds. In a process the
handler is a thread, so that case does not exist. But another does: rs2
runs threads strictly by priority, and a thread that spins for a lock held
by a lower one on the same CPU would spin for ever.

So **all threads of a driver process have the same priority**, and
`ddk_spin_relax` gives up the CPU after a short spin. The holder then gets
its turn. `ddk_spin_enter` only counts, for `ddk_may_sleep`.

The priority is above the regular class for all drivers, and time-critical
only for sound. A driver that loops at that priority keeps a CPU busy: the
kernel notices requests or interrupts unanswered past their limit, and ends
the process.

## When a driver ends

A crash, a panic, a missed time limit, KMOD UNLOAD and DosKillProcess all
take the same path:

1. The gate closes. Requests under way fail and new ones are refused.
2. The device stops: bus mastering off, interrupts off, then a wait until
   the function reports no transactions pending (where it has the PCI
   Express capability).
3. Its objects leave the kernel (`detach_owner`): the NIC reports no link
   and `gone`, a character device's name goes, waiting calls return.
4. **Only then** is its DMA memory freed. Step 2 therefore runs before the
   process's `release_memory`, first thing in `Process::finish`. If the
   device cannot be stopped, the pages are kept for good and the log says
   so.
5. The function is reset if it can be (function level reset), and is free
   again in the registry.

An unload runs the module's `exit` first, as now.

**Restarting.** After anything but an unload the kernel starts the driver
again and offers it the same functions, at once the first time, then after
1 and 5 seconds. A fourth end within a minute leaves it stopped. What was
in the device or on the way is lost:

- network: frames are lost, TCP sends them again, the interface stays;
- entropy: RDRAND serves meanwhile;
- character devices: open handles return errors until they are opened
  again (registrations have an epoch already);
- input: keys held down are released.

A crash gives no pop-up. The log gets the driver, the exception, the
address as `E1000.KMD+0x2d9d` and what was done.

## Seeing it

- `KMOD` shows where a module runs (`kernel` or `process 23`), and how often
  it was restarted. RMVIEW and the Hardware Manager go on naming the driver
  by its file.
- Task Manager shows DRVHOST.EXE with the module's name, processor time and
  memory.
- DDKTEST gets `/CRASH`, `/HANG` and `/WILD` (a write to a kernel address).

## Cost

A request is two thread switches with two changes of address space and two
or more gate calls. A frame in a ring is one more copy, plus a share of a
wake-up. No figure is given here because none has been measured.
`STRESS bench` has the parts already (`null call`, `sem ping-pong round
trip`), and stage 1 adds a request to DDKTEST's driver.

QEMU on the development Mac interprets the processor, so its times only
compare one build with another. The verdict comes from VMware and from the
Surface.

Proposed limits for going on after stage 3, against the same driver in the
kernel on the same machine:

| | At most |
|---|---|
| TCP throughput, E1000 | 15 % less |
| Processor time per megabyte | 50 % more |
| PING round trip on the LAN | 0.1 ms more |

PCIDs are worth trying if the limits are missed. They would help every
process switch, and are a change of their own.

## Stages

Each ends with something that works and is committed.

1. **Groundwork.** `rs2-ddk-user` and DRVHOST.EXE, `drvproc.rs` with grants
   and the channel, foreign and pinned regions, the ELF code shared,
   `KMOD LOAD /P`. *Done when* DDKTEST passes its checks in a process (less
   those for physical addresses of its statics and heap), `/WILD` and
   `/CRASH` end only the process, and a request's time is measured.
2. **VIORNG.KMD, the pilot.** The entropy proxy, MSI-X and INTx, stopping
   the device, restarting. *Done when* `\DEV\RANDOM$` reads through the
   process, ending it during reads costs no more than a change to RDRAND,
   and a hundred ends in a row leave no memory, vector or thread behind.
   VIORNG is the right first one: 153 lines, one queue, one call that may
   wait, and a system that does without it.
3. **E1000.KMD.** The frame rings. *Done when* the limits above are
   measured, and a file copy over the LAN survives its driver being ended.
   **Then decide whether to go on.**
4. **The other modules**, roughly in this order: VIONET, VMXNET3 and PCNET;
   the character devices and input (VIOCON, VBOX, VIOINPUT, VMWARE) with
   the I/O bitmap; USBNET; PARPORT; MWIFIEX; BGA; sound. Each keeps the
   kernel as a way back.
5. **The IOMMU** (Intel VT-d first). The DMAR table, translation for driver
   processes' functions with only their own pages mapped, at their physical
   addresses so that drivers see no difference, everything else passed
   through, and interrupt remapping: without it a device can write a
   message that looks like any interrupt. *Done when* a bad DMA address in
   DDKTEST ends the driver and changes nothing.

   For testing, QEMU has `intel-iommu`. Its virtio devices go around it
   unless they are given `iommu_platform=on` and the driver accepts
   VIRTIO_F_ACCESS_PLATFORM, which `rs2_ddk::virtio` does not yet.

Stage 5 does not depend on stage 4 and can come before it.

The GPU drivers (IGFX, SVGA, VIOGPU) stay in the kernel. They are given
lists of physical pages of other programs, share fences with the display
path, and are where a copy costs most. They would need a design of their
own, after the IOMMU.

## What stays in ring 0

Every driver is in one of three groups. A driver moves up a group when its
reason no longer holds, and the table is changed with it.

| Drivers | Where | Reason |
|---|---|---|
| Interrupt controllers, timers, PCI configuration, the IOMMU, processor power states | Ring 0 for good | They are what keeps driver processes apart. Whoever controls them controls the system |
| IGFX, SVGA, VIOGPU | Ring 0 for now | Lists of other programs' physical pages, fences shared with the display path. Needs the IOMMU and a design of its own |
| AHCI, NVMe and the other disk controllers | Ring 0 for now | DRVHOST and the swap file lie behind them, and a restart must not lose writes |
| xHCI and the USB class drivers in the kernel | Ring 0 for now | They can carry the boot disk and the only keyboard |
| Serial port and PS/2 controller | Ring 0 for now | The log, the crash screen and the kernel debugger use them when nothing else runs |
| HDA, AC97, ES137X | To be moved | Undecided until the timing is measured in stage 4 |
| All other modules | To be moved | Stages 2 to 4 |

A missed limit in stage 3 or 4 is a reason too, but only with its figures
next to it.

## Later

- **Storage and USB** (AHCI, NVMe, xHCI...) would have to run before there
  is a C: to load DRVHOST from: the boot loader would bring it along. The
  swap file lies behind them, so they may never need memory that has to be
  swapped in. And a disk driver that restarts must not lose writes the
  cache believes are done. Worth it only if stage 3's figures are good.
- **File systems and the network stack** in processes put the block cache,
  loading programs on demand and every small file operation across a
  process boundary. Not planned.
- **The OS/2 API** in a server is what a pure microkernel would mean. It is
  about a third of the kernel and works directly on threads, address spaces
  and handles. IBM went that way with Workplace OS and gave it up. Not
  planned.

## Open questions

- Is a driver process visible to DosKillProcess from any program? OS/2 has
  no privileges to go by. Proposed: refused, and `KMOD UNLOAD` is the way.
- Should a stopped driver fall back into the kernel after its fourth end?
  Proposed: no. A driver that crashes in a process would crash the system
  there.
- Where does `DEVICE=` say it, once the command line is not enough? A
  switch before the file name would be new syntax, and words after it
  belong to the driver. Left until stage 4.
