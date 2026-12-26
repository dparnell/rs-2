# Drivers in processes of their own

Status: stages 1 and 2 are done on the branch `driver-processes` (December
2026). `KMOD LOAD /P` and `rs2drvproc=` run DDKTEST.KMD
([stage 1](#stage-1-as-built)) and VIORNG.KMD, the first real driver
([stage 2](#stage-2-as-built)), in ring 3, and a driver that ends is started
again. By default every driver still runs in the kernel. The rest is a
design.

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
          | the DDK runtime (userland64/drvhost)           |
          +----|-----------------------|------------------+
               | RS2API 810-829        | requests, interrupts
               | (int 0x99)            | (later: shared rings)
 ring 0   +----v-----------------------|------------------+
          | drvproc.rs: grants, requests, death, restart  |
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
since the boot disks' drivers are built in. If DRVHOST.EXE cannot be started
at all, the module is loaded into the kernel instead, and the log says so.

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
| `ddk_alloc`, `_free`, `_realloc`, `_alloc_zeroed` | The runtime's own heap (nothing in the process is ever swapped) |
| `ddk_dma_alloc`, `_free` | Kernel call: contiguous pages, mapped into the process. The runtime keeps a list of (physical, address, size) |
| `ddk_phys_to_virt`, `ddk_virt_to_phys` | Looked up in that list. Anything else is null or 0, and logged |
| `ddk_mmio_map` | Kernel call, checked against the function's BARs |
| `ddk_pci_read32`, `_write32` | Kernel call, checked (see [Grants](#grants)) |
| `ddk_irq_setup`, `ddk_isa_irq_setup` | Kernel call, and a thread that runs the handler |
| `ddk_spin_enter`, `_exit`, `_relax` | A count per thread. See [Locks](#locks-and-priorities) |
| `ddk_event_*`, `ddk_sleep_ms`, `ddk_yield`, `ddk_thread_spawn` | Semaphores and threads of the process |
| `ddk_tsc_per_ms`, `ddk_version`, `ddk_cmdline` | Handed over when the process starts |
| `ddk_uptime_ms`, `ddk_free_pages`, `ddk_log`, `ddk_acpi_device` | Kernel calls (the last one from stage 4) |
| `ddk_file_read` | DosOpen and DosRead |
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

- **PCI configuration space:** reads of any function, writes only to its
  own. Writes to the BARs are refused unless they put back the value that was
  there (MWIFIEX does so after a chip reset), and writes to the MSI and
  MSI-X capabilities are refused: the kernel owns interrupt routing.
- **Device memory:** only inside its functions' memory BARs, uncached. The
  pages the MSI-X table touches are left out, since who writes it can send
  any interrupt. PCI has devices keep nothing else there. A driver that
  touches them is ended.
- **Ports:** its functions' I/O BARs, what `ddk_acpi_device` returned to it,
  and ports the module declares. The last need a new optional field at the
  end of `ModuleInfo` (it has a size field), for example 0x1CE-0x1CF for
  BGA.
- **DMA memory:** what it allocated, up to a limit per process.
- **Interrupts:** its functions' own.

The I/O bitmap is 8 KB per CPU behind the TSS. The switch to a driver
process with ports copies its bitmap in if this CPU last held another one.
All other processes keep an `iomap` offset past the end, as now.

Two kinds of region are added to the 64-bit arena (`vm64::Kind64`), which
the process can neither free nor change: *fixed* memory (the module's image,
DMA pages), whose frames go when the process does, after its device has
stopped, and *foreign* memory (device registers), whose frames belong to
nobody. And the whole address space is *pinned*: the swapper takes nothing
from it. A page fault in a driver that waited for the disk could otherwise
wait for itself.

## Talking to a driver

### Requests

The runtime's request threads wait in one kernel call (`ORD_SERVE`). The
kernel copies a request (operation, arguments, data) into the buffer such a
thread gave, wakes it and waits. The thread calls the table entry and makes
the same call again, with the answer. There is always a thread left waiting:
the one that takes the last place starts another. No memory is shared, so
nothing can change after it was checked. (The first design had a shared
channel. It would save no copy, and frames get their own rings.)

- A kernel thread that waits holds no spin lock. It may hold a sleeping
  lock of the layer above (the network stack's, a keychain's).
- `init` and a probe have 30 seconds, `exit` 15, a cancel 5. When that
  passes, the driver counts as hung and is ended. A character device's
  IOCtl, read and write have no limit, since waiting may be their purpose,
  but the calling thread can be interrupted or ended.
- The process's death ends every wait at once with an error.
- **Nothing from the process is trusted.** The kernel copies a value once,
  then checks the copy. In shared rings that matters most: lengths, offsets and indices can change under it.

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

A crash, a panic, a missed time limit and KMOD UNLOAD all take the same
path:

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
   again in the registry. This comes before step 4, since a reset also stops
   a device that did not stop otherwise. After a clean unload there is none.
6. Its interrupt vectors are given back once no handler runs any more.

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

- `KMOD` shows a module that runs in a process as `process 23`, and later
  how often it was restarted. RMVIEW and the Hardware Manager go on naming the driver
  by its file.
- Task Manager shows DRVHOST.EXE with the module's name, processor time and
  memory.
- DDKTEST has `/CRASH`, `/HANG` and `/WILD` (a write to a kernel address).

## Cost

A request is two thread switches with two changes of address space and two
or more gate calls. A frame in a ring is one more copy, plus a share of a
wake-up. `APITEST DDKCHAR BENCH` times requests to DDKTEST's device, best of
ten rounds of 500, here on QEMU with two processors:

| | In the kernel | In a process |
|---|---|---|
| `DosQueryCurrentDisk`, for comparison | 3.5-4.8 us | 3.9-4.5 us |
| IOCtl with 13 bytes | 9.1-9.4 us | 69-71 us |
| Write and read of 4 KB (two requests) | 14-15 us | 139-143 us |

So a request costs about 60 us more there, and the size of the data hardly
matters. One request per frame would be far too slow: hence the rings.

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

1. **Groundwork** (done). DRVHOST.EXE with the runtime, `drvproc.rs` with
   grants and requests, foreign and pinned memory, the ELF code shared,
   `KMOD LOAD /P`. *Done when* DDKTEST passes its checks in a process (less
   those for physical addresses of its statics and heap), `/WILD` and
   `/CRASH` end only the process, and a request's time is measured.
2. **VIORNG.KMD, the pilot** (done). The entropy proxy, MSI-X and INTx, stopping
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

### Stage 2 as built

- **Entropy:** `ddk/entropy.rs` asks a driver process like a module, up to
  4 KB a request, for at most 10 s.
- **Vectors:** `msi::free` gives a vector back, for driver processes and for
  modules unloaded from the kernel.
- **Restarting:** `drvproc.rs`, `restart`. `KMOD` shows `restarted 2 times`,
  `restarting` or `stopped`. Unloading a driver calls off its restart. An
  end while it starts again counts like any other. One that fails the first
  time it is loaded is not tried again.
- **The virtio driver** in the kernel claimed every virtio function no module
  had taken, also of types it does not run. VIORNG and its like could not be
  loaded later. It claims only its own now.

`APITEST DRVEND PATH [N]` loads a driver, ends it N times and reads
`\DEV\RANDOM$` all the while; `APITEST DRVEND PATH STOP` ends it until the
kernel gives up. Tested under QEMU with two processors, release and checked
kernel:

- A hundred ends in a row, spread over its start and its work. In the
  release kernel it had its device 97 times, always on vector 0x33, and was
  reset each time. Free memory and the number of threads stay level. None of
  46499 reads of 16 KB failed, and the slowest took 12 ms. (Where the
  driver was gone, RDRAND gave the bytes.)
- It runs again about 20 ms after the first end, then after 1 and 5 seconds,
  and the fourth end stops it. This with INTx, on a device that cannot be
  reset.
- `rs2drvproc=VIORNG.KMD` runs it from boot.
- Unloaded from the kernel and loaded again, it gets its old vector.

Not tested: a machine without DRVHOST.EXE, `rs2drvproc=` with a module
CONFIG.SYS loads, a device that does not stop, real hardware.

### Stage 1 as built

| Where | What |
|---|---|
| `crates/rs2-ddk/src/process.rs` | The protocol: ordinals 810-823, requests, structures |
| `kernel/src/drvproc.rs` | The kernel's side |
| `kernel/src/kmod.rs` (`build`) | The image, for both ways |
| `kernel/src/vm64.rs` (`Kind64`), `vm.rs` (`pinned`) | Memory |
| `userland64/drvhost` | DRVHOST.EXE: `ddk.rs` the exports, `rt.rs` locks, threads, events, unloading |

RS2API 803 is KMOD's `/P`. Character devices are the only class so far.
Registering any other is refused and logged.

Tested under QEMU (`-- -device edu`, two processors), in the release kernel
and, but for INTx, `/HANG` and the repeated loads, in the checked one:

- DDKTEST's 19 checks pass in ring 3 with `/CHAR`. Two of them expect
  `virt_to_phys` of a static and of the heap to fail there.
- Its interrupt arrives by MSI and by INTx (`nomsi`).
- `/CRASH` and `/WILD` end the process, the log names
  `DDKTEST.KMD+0x3924`, and the module can be loaded again. `/PANIC` and
  `/HANG` in `init` make KMOD say so.
- A program waiting in the device's IOCtl gets 95 when the module is
  unloaded and 6 when its process crashes.
- Twenty loads, uses and unloads in a row leave the free memory level, and
  so do fourteen crashes with a program waiting in the device.
- Four threads that fight for a spin lock on two processors finish.

Left for stage 4: ports (`in` and `out`
trap), ISA interrupts, ACPI devices.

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

- DosKillProcess on a driver process is refused (ERROR_ACCESS_DENIED), since
  OS/2 has no privileges to go by. Task Manager can still end one. Should
  it?
- Should a stopped driver fall back into the kernel after its fourth end?
  Proposed: no. A driver that crashes in a process would crash the system
  there.
- Where does `DEVICE=` say it, once the command line is not enough? A
  switch before the file name would be new syntax, and words after it
  belong to the driver. Left until stage 4.
