# Drivers in processes of their own

Status (December 2026): stages 1 to 3 are done, 4 and 5 in part. `KMOD LOAD
/P` and `rs2drvproc=` run these in ring 3, and one that ends is started
again: DDKTEST ([stage 1](#stage-1-as-built)), VIORNG
([stage 2](#stage-2-as-built)), E1000 ([stage 3](#stage-3-as-built)),
VIONET, VMXNET3, PCNET, VIOCON, VIOINPUT, VMWARE, PARPORT, USBNET, USBCAM, BGA, HDA,
AC97, ES137X, MWIFIEX and, without 3D, VIOGPU and SVGA ([stage 4](#stage-4-so-far)). Device Drivers in
System Setup chooses them ([Loading](#loading)). Behind an Intel IOMMU their devices reach
nothing but their own DMA memory and send no interrupts but their own
([stage 5](#stage-5-so-far)).

By default every driver still runs in the kernel. After [stage 3's
figures](#stage-3s-figures) network drivers stay there: processes are meant
for devices with little traffic.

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
  wherever its driver tells it to. Without one this contains bugs in the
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
               | RS2API 810-842        | requests, interrupts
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

**Choosing.** By the kernel command line, as `rs2nomod` works:
`rs2drvproc=VIORNG.KMD,E1000.KMD`; `rs2drvproc=none` anywhere on it keeps
everything in the kernel. `KMOD LOAD /P FILE` does it for one module by hand.
Once a driver has proved itself, a flag in its `ModuleInfo` could make the
process its default (not done).

**Device Drivers** in System Setup (`OS2\DRVSETUP.EXE`,
`userland/drvsetup`) sets that word, and `KMOD SET [file PROCESS|KERNEL]`
does from a command prompt (also of a text-mode start, T at the loader, should
a driver in a process be in the way). Each lists the modules with where they
run now and from the next start on; a choice takes effect then. Those with no
device in this computer are grey in the window. A driver that has to stay in
the kernel offers no choice and says why.

The kernel does the work (RS2API 804 and 805, `drvproc/choice.rs`): it knows
which partition the computer started from and what suits which module. That is
a table of rs2's own modules there, which must follow the one at the end of
this document; any other module must stay in the kernel if it uses the disk or
GPU class, and else counts as untested. The choice is in `\RS2\CMDLINE` on the
start-up partition because modules load before C: is mounted. That file also
holds `root=`, so it is written over in place, padded with blanks and never
cut. Started from a CD nothing can be saved, and both say so.

Tested in QEMU: installations on FAT32 (which has no `CMDLINE` at first), HPFS
and JFS, each with a choice, a restart, the choice taken back and another
restart; the window with the mouse; the start from the CD.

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
- **Ports:** its functions' I/O BARs. Never the chipset's (below 0x100) or
  PCI configuration's, whatever a BAR says. VMWARE.KMD, which has no PCI
  function, has the backdoor's from a list in `drvproc.rs`. Any other port
  is an access violation. (Planned: what `ddk_acpi_device` returned to it,
  and ports the module declares in a new field of `ModuleInfo`, for example
  0x1CE-0x1CF for BGA.)
- **DMA memory:** what it allocated, up to a limit per process. Behind an
  IOMMU its devices reach that and nothing else.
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
  but the calling thread can be interrupted or ended. So can a write to a
  printer. The driver is told that nobody waits any more (`OP_CANCEL`):
  `ddk_thread_interrupted` is then true for the thread that serves the call.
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

As built: the driver is woken once per batch the stack sends (`Nic::flush`),
by one thread per adapter. Received frames are taken by the interrupt's own
thread before it waits for the next interrupt. With that wait it runs the
network stack too, and comes back to send what that produced, so that no
other thread is woken for it. The shared memory belongs to the kernel and is only mapped
into the process. Each side keeps its own count of frames to itself and only
publishes it, so a driver that writes nonsense there loses frames and
nothing else.

### Sound

The mixer calls `position` and writes the ring from the timer tick, with
its lock held. The ring is DMA memory the kernel also reaches, so writing
it stays as it is. The position is shared state: one thread of the driver's
reports it with its time every 4 ms and learns what is wanted (run, stop,
rate), and the proxy adds the time since then. A report is trusted for
250 ms, and the position never goes back.

That thread is time-critical. At the priority of the other driver threads
the sound jumped as soon as programs of the time-critical class kept all
processors busy (measured in [Stage 4 so far](#stage-4-so-far)).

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
   so. If it stopped but was not reset (many cannot be), it still knows the
   addresses, and the next driver turns bus mastering on before it sets the
   device up: the pages are kept until a driver process has taken it over.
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

### Stage 3's figures

`NETTEST bench` (medians; three turns of three times 16 MB each way and 1000
pings, kernel and process in turn), release kernel, QEMU, the same build.
MSI is the 82574L, INTx the 82540EM.

| | In the kernel | In a process | Difference | Limit |
|---|---|---|---|---|
| Sending, 2 processors, INTx | 37.5 MB/s | 41.3 MB/s | 10 % more | 15 % less |
| Sending, 2 processors, MSI | 37.4 MB/s | 36.4 MB/s | 3 % less | |
| Sending, 1 processor, MSI | 37.7 MB/s | 36.3 MB/s | 4 % less | |
| **Receiving, 2 processors, INTx** | 76.1 MB/s | 63.8 MB/s | **16 % less** | 15 % less |
| Receiving, 2 processors, MSI | 76.2 MB/s | 64.8 MB/s | 15 % less | |
| **Receiving, 1 processor, MSI** | 72.9 MB/s | 60.1 MB/s | **18 % less** | |
| Processor time, sending | 17.2-18.0 ms/MB | 19.5-22.5 ms/MB | 13-29 % more | 50 % more |
| Processor time, receiving | 13.6-13.9 ms/MB | 16.7-17.5 ms/MB | 21-27 % more | |
| Ping, 2 processors, MSI, median | 0.60 ms | 0.69 ms | 0.09 ms more | 0.1 ms more |
| **Ping, 1 processor, MSI**, fastest tenth | 0.27 ms | 0.39 ms | **0.12 ms more** | |
| **Ping, 1 processor, MSI**, median | 0.28 ms | 0.82 ms | **0.53 ms more** | |

(MB/s are thousands of KB/s.) So processor time is within its limit,
receiving is at its limit or just past it, and ping is past it on one
processor. The pings have a step of about 1 ms in most setups, in the kernel
too, which moves the medians; it looks like QEMU's timers on macOS, but that
is not proven. INTx pings are all but equal (1.52 and 1.53 ms) for the same
reason and say nothing.

Where the time goes: about 21 frames come per batch and 10 go per wake-up,
some 80 wake-ups for a megabyte. 82 % of the driver's own time is one
register write, in which QEMU does the adapter's work. What is left is the
switches between address spaces. QEMU interprets the processor and has to
translate addresses anew after each, so it makes them dearer than a
processor does. **These figures do not settle it: VMware and the Surface
do**. VMware's are below, and worse. The Surface has no E1000, so there it
takes MWIFIEX or a USB adapter, which are stage 4's.

To measure on VMware, with an E1000E adapter: on the host

    python3 -I tools/scripts/nettesthost.py --port 5586 --client 0

and in rs2 (HOST is the host's address)

    NETTEST bench -host HOST -port 5586
    KMOD UNLOAD E1000.KMD
    KMOD LOAD /P C:\RS2\BOOT\MODULES\E1000.KMD
    NETTEST bench -host HOST -port 5586

**VMware, first run** (Workstation, 82545EM, two processors, the other end
another machine on the LAN, 128 MB each way, build 2439):

| | In the kernel | In a process |
|---|---|---|
| Sending | 40.0 MB/s, 25.0 ms/MB | 19.6 MB/s, 25.9 ms/MB |
| Receiving | 25.7 MB/s, 18.9 ms/MB | 21.0 MB/s, 19.9 ms/MB |
| Ping, median | 1.00 ms | 2.01 ms |

This does not measure the rings. The adapter had **no interrupt** (the
82545EM offers no MSI that rs2 found, and rs2 finds no `_PRT` in VMware's
ACPI tables: `acpi: PCI routing: 0 table(s)`), so it was polled: by the
kernel every millisecond, by DRVHOST every two. The pings show just that.
Processor time per megabyte, 4 to 6 % more, does count, but polling also
makes for few wake-ups.

DRVHOST polls every millisecond now. In QEMU with `nointx` that brings the
ping from 2.57 to 1.30 ms (1.28 in the kernel). Sending is 34 MB/s there
against 47 in the kernel, receiving 37 to 38 against 36. (At two
milliseconds QEMU was faster, 73 and 89: throughput while polling depends on
the other end, and compares badly.) VMware has not been run with it.

**VMware, second run** (the same with `ethernet0.virtualDev = "e1000e"`: an
82574L with MSI):

| | In the kernel | In a process | Difference | Limit |
|---|---|---|---|---|
| **Sending** | 37.4 MB/s (one transfer) | 24.8 MB/s | **34 % less** | 15 % less |
| **Processor time, sending** | 27.6 ms/MB (one transfer) | 72.8 ms/MB | **164 % more** | 50 % more |
| Receiving | not measured | 45.0 MB/s, 23.7 ms/MB | | |
| Ping, median | not measured | 0.33 ms | | |

The run in the kernel ended after the first transfer: the second connection
failed, for an unknown reason (NETTEST says which error it was from now on).
Sending is so far off that more turns will hardly change the verdict: **as it
is, E1000 in a process misses the limits on VMware.**

The counters in the kernel's run show one frame received for each one sent
(93463 and 93230 for 128 MB): VMware's NAT acknowledges every segment, where
QEMU's does not. If each brings its own interrupt, nothing gathers in the
rings, and each frame costs a wake-up of the interrupt's thread, of the
network thread and of the sender. The process costs 62 us more per frame sent
(the kernel takes 38 in all), and keeps 1.8 of the 2 processors busy. That is
the likely explanation, not a measured one: the driver's wake-up counts are
in the log only once it is unloaded.

**What was changed because of it:**

1. **One wake-up in place of three.** The interrupt's thread is in the
   kernel anyway when it reports frames (`ORD_IRQ_WAIT` with `kick`): it runs
   the network stack there itself (`net::pass`), and if that made frames to
   send, the call returns `IRQ_SEND` at once and the thread sends them. The
   network thread and the sender are woken only for what programs send and
   for timers.
2. **Interrupt moderation** (E1000.KMD, in the kernel too). When 8 frames or
   more come in a millisecond and an interrupt brings only one or two, the
   adapter may interrupt 8000 times a second, from 100 frames 16000 times.
   `KMOD LOAD ... /ITR:N` fixes the limit, 0 is none. QEMU brings twenty
   frames at a time by itself, so the choice by load does nothing there; only
   fixed limits were tried (4000 cost a seventh of the receiving speed, 8000
   and 16000 nothing that shows).
3. **Fewer register accesses,** each of which leaves the virtual machine:
   receive buffers are given back eight at a time, and the link is read when
   an interrupt tells of a change, or every half second.

QEMU with these (82574L, MSI, medians of 3, two turns):

| | In the kernel | In a process |
|---|---|---|
| Sending, 2 processors | 39.5 MB/s, 16.7 ms/MB | 39.3 MB/s, 20.3 ms/MB |
| Receiving, 2 processors | 83.0 MB/s, 12.1 ms/MB | 67.6 MB/s, 14.6 ms/MB |
| Sending, 1 processor | 39.7 MB/s, 15.9 ms/MB | 39.6 MB/s, 17.0 ms/MB |
| Receiving, 1 processor | 83.2 MB/s, 12.0 ms/MB | 61.3 MB/s, 14.3 ms/MB |

So in QEMU sending is even, and receiving still misses its limit (19 % less
with two processors, 26 % with one). VMware decides.

**VMware, third run** (build 2445 with these changes, the rest as in the
second; medians of 5, receiving in the process of 4):

| | In the kernel | In a process | Difference | Limit |
|---|---|---|---|---|
| **Sending** | 49.8 MB/s | 30.3 MB/s | **39 % less** | 15 % less |
| **Processor time, sending** | 20.7 ms/MB | 55.2 ms/MB | **167 % more** | 50 % more |
| **Receiving** | 75.6 MB/s | 62.3 MB/s | **18 % less** | 15 % less |
| Processor time, receiving | 10.8 ms/MB | 15.3 ms/MB | 42 % more | 50 % more |
| Ping, median | 0.25 ms | 0.29 ms | 0.04 ms more | 0.1 ms more |

**E1000 in a process misses the limits on VMware:** sending by far, receiving
by a little. The changes helped both sides (sending 33 % more in the kernel,
22 % in the process, against single and median figures of the second run), so
the distance stayed.

The counts also refute the explanation above. Frames do gather: 5.9 to an
interrupt, 8.9 to a batch, 36 to a wake-up of the sender (11.6 to an interrupt
in the kernel). There were 112500 batches and wake-ups in the whole run. Had
all of them been for sending, each would have to cost 196 us to make up the
difference, far more than a switch does. Something else costs the 47 us more
per frame sent. It is not known what; it takes measuring on VMware itself, as
QEMU does not show it. PCIDs and keeping page tables loaded make switches
cheaper, so they are unlikely to be enough.

One of the ten connections of the process's run timed out (port 5593), as one
did in the kernel's second run: not the driver process's doing, cause unknown.

**A fault found on the way,** in the kernel before this branch too: loading a
driver from a program could hang the machine for good. `msi::poll`, the wait
under `ddk_delay_ms`, ran with interrupts off and waited for a clock that
stands still then when no other thread is ready. Repeated `KMOD UNLOAD` and
`KMOD LOAD` of E1000.KMD hung within five turns; now 25 pass.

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
3. **E1000.KMD** (done; network drivers stay in the kernel). The frame rings. *Done when* the limits above are
   measured, and a file copy over the LAN survives its driver being ended.
   **Then decide whether to go on.**
4. **The other modules** ([so far](#stage-4-so-far)), roughly in this order: VIONET, VMXNET3 and PCNET;
   the character devices and input (VIOCON, VBOX, VIOINPUT, VMWARE) with
   the I/O bitmap; USBNET; PARPORT; MWIFIEX; BGA; sound (all done). Each keeps the
   kernel as a way back.
5. **The IOMMU** ([so far](#stage-5-so-far); Intel VT-d first). The DMAR table, translation for driver
   processes' functions with only their own pages mapped, at their physical
   addresses so that drivers see no difference, everything else passed
   through, and interrupt remapping: without it a device can write a
   message that looks like any interrupt. *Done when* a bad DMA address in
   DDKTEST ends the driver and changes nothing.

   For testing, QEMU has `intel-iommu` (`xtask run --iommu`). Its virtio
   devices go around it unless they are given `iommu_platform=on`.

Stage 5 does not depend on stage 4 and can come before it.

The 3D class (IGFX, SVGA, VIOGPU) stays in the kernel. Its drivers are given
lists of physical pages of other programs, share fences with the display
path, and are where a copy costs most. They would need a design of their
own, after the IOMMU. SVGA and VIOGPU can run in a process as plain
displays.

### Stage 5 so far

`kernel/src/iommu.rs`. Nothing is switched on before a driver process is
offered a PCI function, and then only the unit that function is behind. A
context table in which everything passes through serves all buses; a bus with
a confined function gets a copy. Each driver has a domain (four or three
levels of tables, 4 KB pages) with its DMA memory at the physical addresses.
`ddk_dma_free` takes pages out and waits until the unit has forgotten them
before they are freed. When the driver ends, its devices are stopped as
before, then pass through again.

A fault is reported by interrupt (and looked for twice a second in case that
is lost) and ends the driver:

    drvproc: DDKTEST.KMD: DMA write of 00:05.0 at 0xb77000, which is not its memory (reason 5); the driver is ended

It is started again like any that ended.

The driver runs unconfined, and the log says why, when the unit cannot pass
requests through, when the firmware left it on, or when the function is
behind a conventional PCI bridge, whose requester id it shares. Memory the
firmware reserved for a device (RMRR) stays mapped for it. `noiommu` keeps
all of it off.

Tested in QEMU, release and checked kernels: DDKTEST `/DMA` (QEMU's edu
device copies memory there and back) and `/BADDMA` (it writes to a page the
driver has freed: refused, the page unchanged; without the IOMMU the bytes
arrive), E1000 with NETTEST, VIORNG with `iommu_platform=on` and three
levels, 70 ends in a row with the free memory level.

**Interrupts are remapped** (`kernel/src/iommu/interrupts.rs`). A message is
a memory write, so without this a device could write one that looks like any
interrupt. It is switched on with the unit's translation:

- One table of 256 entries serves all units; an entry's index is its vector.
  It says the vector, the processor and whose request it must be (behind a
  conventional bridge: the bridge's).
- The unit then refuses the old format, so every device behind it changes
  over, the kernel's and the I/O APIC's inputs too. Only the address of a
  message differs between the formats, so each changes in one write and no
  interrupt is lost.
- The unit's caches are then emptied through its queue: with remapping the
  registers for that may not be used.
- Refused interrupts are reported like DMA faults and end the driver:

      drvproc: DDKTEST.KMD: 00:05.0 sent an interrupt that is not its own (index 0x21, reason 0x26); the driver is ended

- It stays off, and the log says why, when the firmware's table or the unit
  does not allow it, when the firmware uses it, or when the table does not
  say where an I/O APIC is. DMA is confined all the same. `nointremap` keeps
  it off. Interrupts still go to 8 bit APIC ids.

Tested in QEMU, release and checked: interrupts of MSI, MSI-X and level
triggered lines, of devices behind a PCI Express to PCI and a conventional
bridge, in xAPIC and x2APIC mode; DDKTEST's device with its message changed
to the keyboard's from QEMU's monitor (refused, the driver ended); HDA,
AC97, ES137X, PCNET, VMXNET3, E1000 and VIORNG ended while they work.

**Not tested: that a message of the old format is refused.** QEMU lets those
pass always, so DDKTEST `/BADIRQ`, whose device forges one by DMA, says
ARRIVED there. On hardware it must say "did not arrive".

The tests found that PCNET and HDA switched bus mastering on before they
reset the chip, which then went on with the memory of the driver that had
ended. They reset it first now.

**Not tested on hardware or on VMware.** Left:

- AMD's IOMMU.
- Drivers in the kernel are not confined.
- Two functions of one card, or behind one switch, may reach each other
  without passing the IOMMU (ACS is not looked at).

### Stage 4 so far

- **VIONET and VMXNET3** needed nothing new.
- **I/O ports**, for PCNET. The TSS has a bitmap, and a switch to a process
  with ports copies its own in if this CPU last held another. DDKTEST
  `/PORT` reads a port it was not given, which ends it.
- **Input devices**, for VIOINPUT and VMWARE: RS2API 827 registers one, 828
  hands an event over. Lock keys and PS/2 port interrupts are posted
  (`Driver::post`), nobody waits for them. VMWARE's pointer signals by PS/2
  packets, and the kernel must tell at once whether a packet is one of
  those: it takes those within 250 ms of an event for it. When a module
  goes, in a process or not, the keys and buttons it had held are let go.
- **VIOCON** needed nothing new. The guest agent QEMUGA now opens its port
  again after the driver was replaced.
- **Parallel ports**, for PARPORT. The driver finds its ports itself and has
  no PCI function that says which are its own, so the kernel has a list by
  file name (`Fixed`): 378h, 278h and 3BCh with their ECP registers, what
  ACPI's PNP0400 and PNP0401 devices name, and interrupt levels 5, 7 and
  theirs. RS2API 829 sets up an ISA interrupt, 830 is `ddk_acpi_device`. An
  ISA interrupt is an edge and is not masked while the driver handles it.
  Writes go over in pieces of 4096 bytes. If the driver ends during one, the
  write fails with ERROR_WRITE_FAULT and says nothing of that piece as
  written: a program that repeats it prints the start of the piece twice.
  Later writes wait up to 10 seconds for the driver to be started again.
- **USB drivers**, for USBNET. The driver gets no registers and no DMA
  memory: the xHCI driver in the kernel does its transfers (RS2API 831-835),
  for the devices it has and no others, and SET_ADDRESS is refused. Whether
  it wants a device cannot be asked under the xHCI lock. The device waits
  without a driver, a thread asks, and the configuration is read again with
  the answer known. A device whose driver ended is offered again. USBCAM's
  streams go through RS2API 843 and 844; in QEMU the pictures come as fast as
  with the driver in the kernel.
- **Adapters that go away** (836): one that is unplugged gives its slot and
  frame rings back.

Tested in QEMU, release and checked: NETTEST in a process, after its end and
back in the kernel; keyboard, tablet and QEMU's vmmouse through a driver
that is ended in between (`APITEST MOUSE` shows the events); VIOCON, VIONET,
VIOINPUT, VMWARE and VIORNG in processes at once, the agent's commands going
through VIOCON.

PARPORT: `PRNTEST LPT` on two ports, by interrupt and polled, and `STALL`;
`APITEST LPTFILL` with the driver ended twice while it prints (the host's
file has every byte, and the pieces at the cuts twice in part); `APITEST
LPTSTOP`, a program ended while it waits for the printer. USBNET: NETTEST in
a process, after its end, after 20 replugs, with a hub, keyboard and tablet
beside it, and back in the kernel. Both ended 60 times (30 checked) with
`APITEST DRVEND`, which leaves the free memory level. This found a fault of
the xHCI driver that was there before: a device that got another driver had
its transfer rings in the same pages, not cleared, and connections hung
after a reload of USBNET in the kernel too.

VBOX has all it needs too, but was not tried: QEMU has no such device. The
VMWARE driver was not tried on VMware.

No real printer, parallel port or USB adapter was tried. A port at 3BCh has
no EPP registers granted (they would be the VGA's).

**Sound** (HDA, AC97, ES137X; RS2API 837 and 838). Played by
`AUDTEST` into a file whose tones `tools/scripts/audcheck.py` checks, in
QEMU with two processors, release and checked: no failure with any of the
three. The position the mixer used was 8 ms old at most. `AUDTEST LOAD
[CLASS]` plays while threads of a priority class keep every processor busy
(HDA, 8 seconds):

| | Classes 2, 3 and 4 |
|---|---|
| Driver in the kernel | no jump |
| In a process, all threads at the drivers' priority | class 3: 3 jumps, position up to 1.3 s old |
| In a process, sound thread time-critical | no jump, position up to 7 ms old |
| The same with one processor (class 3 only) | no jump, up to 33 ms old |

So sound can run in a process. Streams outlive the end of their driver: a
program that plays hears about half a second of silence and goes on, and its
position adds up. Only when the driver is stopped for good do its calls fail
(error 6). When the driver ends, the ring is filled with silence, because
the card goes on playing it until it is stopped.

**Displays** (BGA, VIOGPU, SVGA; RS2API 841 and 842). The driver lists and
sets modes; PM draws into the memory it names, which must lie in the
driver's own BARs or in its DMA memory.

- *What changed* (`update`) and the *pointer* (`move_cursor`): in the kernel
  the timer interrupt calls the driver. It cannot wait for a process, so
  there it only notes that there is something, and a thread of DRVHOST's
  fetches it (841): up to 16 rectangles and where the pointer is.
  Rectangles the driver could not show go back with the next call. The
  pointer's shape is a request (`OP_DISPLAY_CURSOR`).
- *The framebuffer outlives the driver.* VIOGPU's is in its DMA memory, and
  the screens go on drawing into it when the driver has ended. So that
  memory does not go with the process: it is kept until the screens draw
  elsewhere. The same driver, started again, gets it back when it asks for
  memory of that size, and nothing has to move. Until then the display shows
  the last picture; so it does for good if the driver is stopped after its
  fourth end.
- *No 3D.* The module asks `rs2_ddk::kernel::in_process()` and then leaves
  the 3D class out; 3D programs draw with the processor.
- A driver that is unloaded gives the display back as it found it. After a
  restart that would be the memory kept from the driver before, which the
  adapter no longer shows; the firmware's framebuffer is used then.

Tested in QEMU, release and checked, on `--virtio-gpu`, `--virtio-gpu-pci`
and `--vmware`: PM's desktop, a window opened after each of two ends,
`modetest=N` (another mode for 5 seconds and back), unloading, the
hardware pointer's position before and after an end (from QEMU's trace), and
20 to 40 ends in a row with level memory. BGA the same without the pointer.
Not tested: SVGA on VMware.

**The clipboard agent** (VMAGENT) opens the host's port again when the
driver behind it was replaced or started again, as QEMUGA does. Tested with
VIOCON, ended twice, and text both ways after each. The same for VMWARE and
VBOX could not be tried: QEMU has no clipboard for either.

**WiFi** (MWIFIEX; RS2API 839 and 840). The WiFi layer in the kernel keeps
the networks, keychain and WPA2 as before and asks the process for the rest.
Frames to send are queued, since the stack has a lock when it sends;
received ones come with the answer to `poll`. `flush_tx` waits for that
queue as well: message 4 of the handshake must have left before the key is
set. A restarted driver joins the network again that was in use.

**MWIFIEX itself has not run in a process.** QEMU has no such chip; it only
loads there and finds nothing. What was tested is the class, with
DDKTEST's simulated chip (`/WLAN`), release and checked, in a process and in
the kernel: an open network, a WPA2 one whose access point checks the
handshake and the keys, PING through both, a refused association, a wrong
passphrase, an access point that ends the association (`/WLANDROP`), and the
driver ended while connected.

Each driver of these classes was ended 40 to 60 times in a row
(`APITEST DRVEND`); free memory and the number of threads stay level.

Not tested: a real sound card, display or WiFi chip.

Nothing is left of stage 4 but trying these on real devices.

### Stage 3 as built

| Where | What |
|---|---|
| `crates/rs2-ddk/src/process.rs` (`ring`) | The rings, and ordinals 824-826 |
| `kernel/src/drvproc/net.rs` | The adapter as the network layer sees it |
| `userland64/drvhost/src/net.rs` | The driver's side |

E1000.KMD is the same file in both places. An adapter without an interrupt
is looked at every millisecond (tested with `nointx`).

Tested under QEMU with two processors, on an 82540EM (INTx) and an 82574L
(MSI), in the release and the checked kernel:

- NETTEST's `config`, `ping`, `connect` and `bulk`, and `urgent` with INTx
  in the release kernel.
- **A copy of 250 MB from a share to the same share** (SMB, so both ways at
  once) while the driver is ended three times (`APITEST DRVKILL E1000.KMD 3
  2500`): the copy finishes and is identical. It takes 20 to 22 s, of which
  6 are the waits before the restarts, and 11 s undisturbed.
- Forty ends in a row (twenty in the checked kernel) leave free memory and
  the number of threads level, and no second interface appears.
- Process, kernel, process: each takes over the interface of the one
  before.
- A DRVHOST changed to write impossible lengths and counts into the ring:
  its network stops, the log says so, and the system goes on.

The log says at the end how many frames there were per wake-up.

Not tested: real hardware, several adapters, IPv4 forwarding
between them, frames arriving just as a new driver turns bus mastering on
(the case the pages are kept for). If a driver in the kernel takes the
device over instead, those pages stay kept.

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

`APITEST DRVEND PATH [N [MS]]` loads a driver, ends it N times (each time
after MS milliseconds of work) and reads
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
| `crates/rs2-ddk/src/process.rs` | The protocol: ordinals 810-842, requests, structures |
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

Left for stage 4, and done there: ports, ISA interrupts, ACPI devices.

## What stays in ring 0

Every driver is in one of three groups. A driver moves up a group when its
reason no longer holds, and the table is changed with it.

| Drivers | Where | Reason |
|---|---|---|
| Interrupt controllers, timers, PCI configuration, the IOMMU, processor power states | Ring 0 for good | They are what keeps driver processes apart. Whoever controls them controls the system |
| IGFX, and the 3D of SVGA and VIOGPU | Ring 0 for now | Lists of other programs' physical pages, fences shared with the display path. Needs the IOMMU and a design of its own |
| AHCI, NVMe and the other disk controllers | Ring 0 for now | DRVHOST and the swap file lie behind them, and a restart must not lose writes |
| xHCI and the USB class drivers in the kernel | Ring 0 for now | They can carry the boot disk and the only keyboard |
| Serial port and PS/2 controller | Ring 0 for now | The log, the crash screen and the kernel debugger use them when nothing else runs |
| HDA, AC97, ES137X | Can be moved | The timing is steady enough with a time-critical thread (stage 4); not tried on a real card |
| BGA | Can be moved | Works in a process in QEMU (stage 4) |
| SVGA, VIOGPU | Can be moved, without 3D | Work in a process in QEMU as plain displays (stage 4); not tried on VMware |
| MWIFIEX | Can be moved | Its class works with a simulated chip (stage 4); the chip itself not tried |
| IWX | Can be moved | Not tried in a process |
| E1000, VIONET, VMXNET3, PCNET | Ring 0 by default | [Stage 3's figures](#stage-3s-figures) on VMware: sending 39 % slower, receiving 18 % |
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
  process boundary. Not planned. The exception is what reads other
  machines' messages: the SMB client runs in a process
  ([LAN.md](LAN.md#the-client-in-a-process-of-its-own-kernelsrcfsredirprocrs)),
  unless `process = no` says otherwise.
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
