# NVIDIA GPUs (RTX 40 and 50)

Status: all stages are built and run on both families. On an RTX 4050 Laptop
(AD107, 2027-01-01, see [RTX 40](#rtx-40-ada)) GSP-RM starts and ends, and
Vulkan and OpenGL pass their tests. On an RTX 5070 Laptop Vulkan (Mesa's NVK) and
OpenGL 4.6 (Zink on it) run on the card, in PM windows and full screen with
page flips, and the card's own output can be the screen (2026-12-31, see
[Results](#results)), with `nvgsp` on the kernel command line. A 4K monitor
on DisplayPort is found and driven. See also
[what is open about the screen](#open-about-the-screen).
Asked for on 2026-12-31; the cards to test on are RTX 40 (Ada) and
RTX 50 (Blackwell).

The aim is Vulkan through Mesa's NVK and OpenGL through Zink on it, in PM
windows, the way Intel, VMware and virtio graphics work here
([GPU.md](GPU.md)).

## The approach

Since Turing these GPUs are run by firmware on the card itself: GSP-RM, on
the GPU's own processor (GSP). The driver starts it and then asks it for
channels, memory and engines in messages through shared memory. So the
driver is small beside one for older cards, which are left out (Volta,
Pascal and before).

[nvdriver](https://github.com/nvdriver/nvdriver) (MIT, Rust, Linux) was the
starting point. What came of looking at it (commit 68f9bcdb):

- It gives NVIDIA's own Linux libraries (CUDA, NVML, Vulkan) the kernel
  interface they expect. rs2 has Mesa instead, which needs nouveau's much
  smaller interface, so most of its 1.1 million lines have no use here.
- Its core is `no_std` without `unsafe` and builds for rs2's modules as it
  is, but its GSP file alone pulls in 221 files and 325,000 lines. It is
  not vendored.
- Much of it was worked out by disassembling NVIDIA's closed driver. Its
  GSP start for Turing to Ada names MIT sources (nouveau, NVIDIA's
  open-gpu-kernel-modules). rs2 keeps to that part and to those
  published sources, and its code is written anew with them as reference.
- It is the second opinion: `crates/nvhw` was compared with it on 30,000
  images, sound and damaged. Both read the sound ones alike; 93 damaged
  ones differ, mostly where one of the two is stricter.

So the driver is rs2's own, as IGFX is:

| Part | What |
|---|---|
| `crates/nvhw` | What needs no hardware: chips, VBIOS, FWSEC, memory layout, firmware files, the FSP's and GSP-RM's messages, page tables, a channel's commands, and the whole start and end on Ada (`falcon.rs`, `ada.rs`). Tested on the host |
| `modules/nvgpu` | `NVGPU.KMD`: registers, memory for the card, interrupts, the GPU3D class |
| `kernel/src/api/gpu_nouveau.rs` | The part of nouveau's DRM interface NVK calls, on RS2API 710-712 (the requests are listed at its top) |
| `NVKVK.DLL` | Mesa's NVK (`userland64/mesa`), which VULKAN.DLL loads when Rs2GpuOpen gives an NVIDIA handle (`RS2_VULKAN=nvidia` to insist) |

## Firmware

linux-firmware's `nvidia/*/gsp`, release **570.144**: redistributable
(`LICENCE.nvidia`), the one release there for both Ada and Blackwell, and
the one nouveau starts GSP-RM with. nvdriver uses 580, whose messages
differ, so message layouts come from open-gpu-kernel-modules' tag 570.144,
not from nvdriver.

| Card | Files |
|---|---|
| Both | `ga102/gsp/gsp-570.144.bin` (the same GSP-RM for both) |
| Ada | `ad102/gsp/`: `bootloader`, `booter_load`, `booter_unload`, `scrubber` |
| Blackwell | `gb202/gsp/`: `bootloader`, `fmc` |

They are not in the repository or on the released ISO. Whether that one
carries them (52 MB packed) or the user copies them is open. The module
looks on each drive from C: on for `\RS2\FIRMWARE\NVIDIA` with, unpacked:

| File | From |
|---|---|
| `GSP570.BIN` | `gsp-570.144.bin`, for both |
| `FMC570.BIN`, `BOOT570.BIN` | Blackwell's `fmc-570.144.bin`, `bootloader-570.144.bin` |
| `LOADADA.BIN`, `UNLDADA.BIN` | Ada's `booter_load-570.144.bin`, `booter_unload-570.144.bin` |
| `SCRBADA.BIN`, `BOOTADA.BIN` | Ada's `scrubber-570.144.bin`, `bootloader-570.144.bin` |

`RS2_NVIDIA_FW=DIR cargo xtask iso ...` puts them, and the licence, on a
test ISO; `DIR` has the unpacked files under their own names, Ada's in
`DIR/ad102`.

## How the two generations start

- **Ada**: FWSEC, signed microcode from the card's own VBIOS, runs on the
  GSP and sets up a write-protected region at the top of video memory
  (WPR2). The Booter then runs on another processor (SEC2), checks GSP-RM,
  copies it there and starts it.
- **Blackwell**: the security processor (FSP) does all that itself, given
  one message with the signed image (`fmc`) and its hash, key and
  signature.

After that both are the same: message queues, then GSP-RM's objects.

## RTX 40 (Ada)

The start is in `crates/nvhw/src/ada.rs`, in the order of NVIDIA's
`kgspBootstrap_TU102` and `kgspTeardown_TU102`:

1. The card's own start-up has to be finished, WPR2 not set.
2. FWSEC, taken from the VBIOS, with the signature the card's fuses ask for
   and the order "FRTS", runs on the GSP. WPR2 must then be where it was told.
3. The GSP is reset into its RISC-V core and given the memory areas' address.
4. If the memory is not cleared yet, the scrubber runs on SEC2.
5. The Booter runs on SEC2 with the description of where all goes.
6. While GSP-RM starts it sends lists of register writes the CPU has to do,
   among them its own processor's restart (`ada::sequence`).

The end: GSP-RM is told and says goodbye, FWSEC with the order "SB", the
Booter's other half, WPR2 is free. The same after a start that failed half way.

What else differs, by family in `rm::generation` and `evo::engine`:

| | Ada | Blackwell |
|---|---|---|
| Page tables | version 2, 49 address bits | version 3, 57 |
| Classes: channel, copy, 3D, compute | `c56f`, `c7b5`, `c997`, `c9c0` | `ca6f`, `cab5`, `ce97`, `cec0` |
| Work is announced with | channel, run list | the same and bit 30 |
| The window on video memory | register `0x1700` | `0x10fd40` |
| Display commands name memory by | a context: an entry in the display engine's own memory, and a place in it | an address |
| One head's commands to the next's | `0x400` | `0x800` |

Tested without a card:

- `cargo test -p nvhw` has a stand-in for the card (`ada/tests.rs`) that
  goes through start and end twice, panics when it is used otherwise than the
  real one, and lets each step fail. With `RS2_NVIDIA_FW` set the real firmware
  files are read and patched too.
- `nvgputest nvgsp` in QEMU starts the made-up AD104 with the real files. It
  ends with "FWSEC: the Falcon does not fetch its program", which is right:
  nothing there runs it. The files, the patching, the places in video memory
  and the clean-up are the module's own.

A failed start writes the GSP's and SEC2's state, FWSEC's results and the size
of GSP-RM's logs to the log.

On a card: an ASUS Zenbook UX8402VU with an RTX 4050 Laptop (AD107M,
10de:28a1, 6 GB), VBIOS 95.07.21.00.1b, given to a VM by Ubuntu's live system
from the [stick](#in-a-virtual-machine-with-the-real-card), Secure Boot on,
2027-01-01:

| | |
|---|---|
| GSP-RM is up | after 1.0 s; the scrubber is needed |
| At the end | goodbye at once, FWSEC's part 33 ms, WPR2 free |
| Copies, and a page fault on purpose | pass; the fault stops its own channel only |
| GPUT64 /VK, VKDEMO64 and GLDEMO64 /SELFTEST | 94 checks pass, 0 failures; "zink Vulkan 1.4 (NVIDIA GeForce RTX 4050 Laptop GPU (NVK AD107))" |
| VKDEMO64 /SCENE | 100 frames in 1456 ms at 1144 x 690 |
| The screen's trial, nothing attached | passed at 1920x1080: 120 flips of 16666666 ns, checksums |
| A 4K monitor on HDMI (AORUS FO32U2P) | found by GSP-RM, EDID read; 3840x2160 at 30 Hz, the trial passed; VKDEMO64 /SCENE /FULL 297 page flips. Seen on the monitor. The HDMI port hangs on the NVIDIA GPU, the built-in panels on Intel's |

The same image passed on both cards afterwards (139 checks each, 0 failures,
110 page flips for each full-screen program), and the 5070 still drives its 4K
monitor on DisplayPort (419 page flips of the scene).

What the card showed that the sources did not say:

- SEC2 is held in reset at first. Its mailboxes can be read, its other
  registers give `badf5620` until the driver has reset it.
- Sleeping returns at once while rs2 shuts down, so a wait that counts its
  sleeps is over in no time. FWSEC then seemed not to end. Waits go by the clock.
- The core channel's update that gives the windows to their heads must not take
  a window along (GSP-RM: error 56, method 0x200, code 0x25). It goes first, on
  its own, as in NVIDIA's driver and nouveau.

## Stages

1. **Probe** (built, run on GB206): chip, start-up state, memory
   size and layout, WPR2, VBIOS, FWSEC and which of its signatures fits.
2. **GSP-RM starts on Ada** (runs on an AD107): FWSEC, the Booter, message queues, up to
   GSP-RM's "init done" and its description of the card. Also the way
   back (unload), without which a warm restart finds WPR2 still set.
3. **GSP-RM starts on Blackwell** through the FSP (built, run on GB206):
   with `nvgsp` on the kernel command line only.
4. **Channels** (built, run on GB206): GSP-RM's client, device and address
   space, page tables, a channel; a copy engine moves memory and signals a
   fence. A test so far, with `nvgsp nvcopy`; see [Channels](#channels).
5. **Mesa** (built, run on GB206): nouveau's interface (GEM, VM_BIND, EXEC,
   sync objects) on RS2API 710-712, a fourth kind of GPU in the 3D class,
   NVK with its Rust compiler as NVKVK.DLL. GSP-RM stays up. See
   [Programs](#programs).
6. **OpenGL and the screen** (built, run on GB206): Zink
   in EGL.DLL, the card's outputs and display modes through GSP-RM, page
   flips. See [OpenGL](#opengl) and [The screen](#the-screen).

Not known yet: whether starting GSP-RM disturbs the firmware's framebuffer
when the same card drives the screen. That is why it is started only on
request.

Stage 3 came before stage 2: the card at hand is a Blackwell one.

## Channels

What `modules/nvgpu/src/card.rs` does:

- The client, device and subdevice are rs2's own, beside GSP-RM's internal
  ones.
- An address space is "externally owned": GSP-RM gets the topmost page
  table and leaves the rest to rs2. The tables are in system memory, with
  4 KB and 2 MB pages (`crates/nvhw/src/mmu.rs`). After a change GSP-RM
  makes the GPU forget what it had read of them.
- A channel is on the graphics engine (3D, compute, copies) or on a copy
  engine that shares no run list with it. Its state is a page of video
  memory; ring, commands, counters and fences are in system memory. The
  graphics engine's own context buffers are GSP-RM's sizes, set up once.
- Work is announced at `0xbb0090`: channel number, run list and, on
  Blackwell, bit 30.
- There are no interrupts yet: a fence is polled, first busily, then every
  millisecond. GSP-RM's messages are looked at every 5 ms, so a channel
  that did something wrong is known to be dead that long after.
- `nvcopy` runs a trial before programs are let in, `nvfault` adds an access
  to an unmapped address to it.

## Programs

- Memory a program can see is always system memory, which the card reads
  over the bus. Video memory is for the card alone; there is no window on
  it. It is not cleared for the next program, so a program can find what
  another left there.
- VM_BIND is done when the call returns. EXEC waits in the call for work of
  other channels; work of its own channel is in order anyway.
- An object stays allocated while it is mapped, whatever the program closes.
- Presents: the GPU copies the frame into PM's back buffer
  (`SCREEN_BO`, as on Intel). Without that (`RS2_VK_NO_DIRECT=1`) the
  frame goes through host memory and PM draws it.

## OpenGL

EGL.DLL has Mesa's Zink, which draws with Vulkan, and takes it when the
kernel has an NVIDIA GPU. `RS2_NO_ZINK=1` keeps to llvmpipe; `RS2_ZINK=1`
takes Zink on any Vulkan driver, for tests without the card (lavapipe).
PGL programs (32-bit OS/2), OPENGL32 and WGL programs go the same way. A
frame is presented by NVK's window code, as a Vulkan program's is, so
`RS2_VK_NO_FLIP=1` and `RS2_VK_NO_DIRECT=1` work on OpenGL programs too, and
`RS2_IRIS_*` do nothing.

## The screen

`modules/nvgpu/src/screen.rs`; what the display engine is told is in
`crates/nvhw/src/evo.rs`, monitors' descriptions in `mode.rs`.

- **When.** With `nvgsp`, if the firmware's framebuffer lies in this card's
  memory or there is none; otherwise only with `nvdisplay`. The first output
  with a monitor is used, one screen. `nvdisplay=1920x1080` sends that
  signal through the first HDMI/DVI output with nothing attached (tests; the
  VM's own display driver has to be off: `rs2nomod=BGA.KMD`).
- **Pictures.** The kernel and PM draw in system memory. What changed is
  copied to video memory by a channel of the driver's own (thread
  "nvscreen"), and window 0 of head 0 shows that.
- **Modes.** The monitor gets one signal, the best it says it can take. A
  smaller desktop is scaled to it by the card, its shape kept. EDID with
  CTA-861 and DisplayID timings is read. HDMI goes up to 340 MHz, DVI to
  165 MHz.
- **Pointer.** The hardware's. Its channel has room for one position at a
  time and the kernel gives one every tick, moved or not: only a new one is
  written, and only if there is room. One too many made GSP-RM report error
  56 over and over.
- **Page flips.** SCANOUT (0x84) shows a frame of a full-screen program's
  own video memory from the next refresh on; the call returns once the frame
  before is on the screen. NVK gives its window code memory for that when
  the kernel can flip.
- **Waiting** for a frame is sleeping, never only yielding: a program's
  thread is in the kernel with interrupts off, and with nothing else to run
  the kernel's clock lost more than half its ticks.

- **DisplayPort.** The best link the monitor offers is tried first, then
  slower ones. Repeaters on the way (a laptop's USB-C port has one) are
  switched to be trained one by one, from the card on, before the monitor;
  without that GSP-RM refuses every link.
- **Which signal.** The monitor's own size (that of the first in its list)
  at the most frames the link carries, even if that is fewer than the
  monitor says it takes: a sharp picture before a smooth one, as asked for on
  2026-12-31. If the link carries none of that size, the largest picture
  within the monitor's refresh rates.

### Open about the screen

Not tried: built-in
panels, and taking over from the firmware's framebuffer on a PC that rs2 runs
on directly. Not built: HDMI above 340 MHz (4K at 60 Hz without 4:2:0),
compression, DisplayPort hubs, sound over HDMI, several screens, and
noticing a monitor attached later: it must be there when rs2 starts.

## When nothing uses it

A card that is on and idle without its driver's power management warms the
machine. On the ASUS Zenbook UX8402VU (RTX 4050, the screens on the Iris Xe)
that kept both fans going; measured on 2027-01-02, with rs2 idle:

| | Card on | Card off |
|---|---|---|
| Processor's fan | 3800 to 3900 rpm | 2900 rpm after 90 s |
| Card's fan | 3100 rpm | stopped |
| Processor package | 7.2 W | 5.1 W |
| Processor | 51 to 53 degrees | 46 degrees after 90 s |

D3hot alone changed nothing. So without `nvgsp` on the command line, and with
the screen elsewhere, NVGPU has the card's power cut: `ddk_card_power` turns
off the power resources of its port's `_PR3`. They come on again, and the
card's configuration is put back, when NVGPU is unloaded, as it is before a
restart. `nvpower` on the command line leaves the card on. The fans' speeds
are ASUS's (`0x00110013`, `0x00110014` through its WMI method, in 100 rpm).

The card's power went off by itself at the next start on the laptop, 0.8 s
after the driver had looked at it.

Open: with the card off the processor's fan goes on at 2900 to 3000 rpm at 45
to 48 degrees, for at least 12 minutes. It was seen to stop once, with ASUS's
fan profile (`0x00110019`) just written to quiet and back to standard; it
then stayed off at 51 degrees and started at 70 under load. Two later tries
with the same writes did not stop it, so they were not the reason. rs2 does
not write the profile.

## Ending it

GSP-RM is firmware that runs on when rs2 is gone. `kmod::before_power_off`
unloads NVGPU, which ends it, before rs2 restarts or powers off. This is
not a nicety: on 2026-12-31 a virtual machine was simply ended with GSP-RM
running, as several before it without harm, and the card did not come back
from its reset (Linux: "not ready 65535ms after FLR; giving up"). Minutes
later the laptop's USB hung and it had to be switched off by force. That
the one led to the other is likely, not proven. After a trap in rs2's
kernel GSP-RM still runs on.

All channels have to be gone first, the display's and the driver's own. With
the screen's copy channel still there GSP-RM never answered.

## Results

RTX 5070 Laptop (GB206M, 10de:2d58, subsystem f111:000e, Framework Laptop
16), in a KVM virtual machine, 2026-12-31:

| | |
|---|---|
| Chip | GB206, revision a.1 (Linux says a1 too) |
| Security processor (FSP) | ready, `000000ff` |
| WPR2 | not set, `7ffffe00 00000000` |
| Memory | 8151 MB; VGA workspace `0x1fd600000` (register `00000001`), FRTS `0x1fd500000` |
| Display | present |
| BARs | 0: 64 MB, 1: 8 GB, 3: 32 MB |
| VBIOS | not readable: the PROM window starts `ffffc04c ffffffff` |

The VBIOS is not needed here: the FSP starts GSP-RM without FWSEC. Why the
window does not show it on this card is not known.

GSP-RM on the same card, four runs, all alike:

| | |
|---|---|
| The FSP's answer to the start message | accepted |
| WPR2 while it runs | `0x1ef820000` to `0x1fbae0000` |
| Reading the files to "init done" | 4.0 s |
| It says | "NVIDIA GeForce RTX 5070 Laptop GPU", 8151 MB |
| Its internal client, device, subdevice | `0xc2000006`, `0xabcd0080`, `0xabcd2080` |
| After it is ended | GSP halted, WPR2 free, so it can be started again |

Open: during the start GSP-RM sends a diagnostic record of an assertion
about the card's own start-up progress
(`NV_PGC6_AON_SECURE_SCRATCH_GROUP_05_0_GFW_BOOT_PROGRESS`, cut off there).
It goes on regardless. Whether it does so under Linux too is not known.
The card was reset by the VM before each run; a start without that, on a PC
rs2 runs on directly, has not been tried.

Copies on the same card, four runs (the first with 3 rounds, then 12), each
round 4 MB to the card, within it and back:

| | |
|---|---|
| Copy engine | 4, run list 13 (of 10 engines) |
| Free video memory | 0 to `0x1e9330000` |
| To the card, back | 11 to 12 GB/s, 12 GB/s |
| Within the card | 46 to 113 GB/s |
| Compared | every word that came back, a word of each page in video memory, the page after the end |
| A copy to an unmapped address (`nvfault`) | stops the channel; GSP-RM reports error 31 and the address |

The times are from the announcement to the flag, so a short copy looks
slower than it is.

Vulkan on the same card (NVK of Mesa 26.3.1, "NVIDIA GeForce RTX 5070 Laptop
GPU (NVK GB206)", Vulkan 1.4):

| | |
|---|---|
| GPUT64 /VK | 10 of 10; 100 submissions, each waited for: 2 ms |
| VKDEMO64 /SELFTEST | 0 failures, also by the slower ways; 100 presents in 13 to 14 ms (1005 to 1505 ms with the images in host memory) |
| VKDEMO64 /SCENE | 6 ms a frame at 913 x 661, four samples a pixel (lavapipe under QEMU: over a second) |
| At the end | GSP-RM ended before the machine went off (`poweroff=80`), WPR2 free |
| VKDEMO64 /SELFTEST /FULL | 0 failures; 100 presents in 34 to 38 ms |
| WGPUTEST /SELFTEST | 0 failures: compute, drawing, a window |

OpenGL on the same card ("zink Vulkan 1.4(NVIDIA GeForce RTX 5070 Laptop GPU
(NVK GB206))", OpenGL 4.6, OpenGL ES 3.1), and the card's own output as the
screen (HDMI signal, nothing attached):

| | |
|---|---|
| PGLTEST, GL32, GLDEMO64 /SELFTEST | 0 failures; 100 swaps in a window in 20 to 22 ms |
| GLDEMO64 /BENCH, cube, cubes, fill | 2739, 813, 2027 fps on QEMU's screen; 2186, 855, 1713 fps on the card's, 1920x1080 |
| 120 flips at 1920x1080, 60 Hz | 16.6667 ms each, by the card's clock |
| Checksums of the output | the same picture gives the same one, also after 1024x768 and back; the pointer changes it and leaves no trace |
| VKDEMO64, GLDEMO64 /SELFTEST /FULL | 0 failures, 110 page flips each; 100 frames in 1651 to 1671 ms |
| At the end | GSP-RM ended, WPR2 free |

A 4K monitor (AORUS FO32U2) on the laptop's DisplayPort output, 2026-12-31:

| | |
|---|---|
| Found | by GSP-RM; EDID read over the side channel |
| Link | one repeater, 2 lanes at 5.4 GHz (all that arrives there) |
| Signal | 3840x2160 at 30 Hz: two lanes do not carry 60. Seen on the monitor: right colours, the whole panel, the pointer |
| Another signal, tried once | 2560x1440 at 60 Hz; the screen's trial passed |
| The screen's trial | passed |
| VKDEMO64, GLDEMO64 /SELFTEST /FULL | 0 failures, 110 page flips each, 100 frames in 3333 to 3339 ms |

### Directly on a PC

ASUS Zenbook UX8402VU (RTX 4050 Laptop, AD107M, 10de:28a1), from the Secure
Boot stick ([SECURE-BOOT.md](SECURE-BOOT.md)), 2027-01-01:

- First start: NVGPU.KMD read the VBIOS and took the card (01:00.0), then the
  PC stopped at the card's HDMI sound, 01:00.1: the last line was `bootdiag:
  pci 01:00.1 class 040300`. HDA.KMD now leaves the sound function of a
  graphics card alone; it has no use for it anyway. In the virtual machines
  the same function had been started by Linux before. With this the
  PC gets past it.
- Second start: all drivers ran and the stick's drives were mounted; the last
  line was `bootdiag: 20 interrupts on`. Next the kernel measured the local
  APIC's timer with the PIT, which recent Intel laptops may have switched off.
  It now notices a PIT that stands still and uses the ACPI timer, or the rate
  CPUID gives (`kernel/src/apic.rs`). Checked in QEMU with `-machine pit=off`.
- Third start, with that (the PIT did stand still): the desktop comes up, and
  GSP-RM runs on the PC itself: up after 1386 ms, the HDMI monitor found, the
  built-in panel not connected to the card (the Intel graphics drives it),
  `READY for programs`. 3D has not been tried there yet. The boot text stayed
  for a long time and the desktop then seemed stuck; the log ends without an
  error. It names no mouse: the touchpad is an I2C device, for which there is
  no driver, so a USB mouse is needed.
- Fourth start, with a USB mouse: the desktop works, nothing was stuck. The
  times in BOOT.LOG: the kernel starts after 28.6 s (the firmware, and the
  loader reading the 422 MB C.IMG from a USB 2 stick), and measuring the timer
  took 105 s of the rest: the PIT moves a little there but never gets to its
  end, and the wait for it had no limit in time. It has now (0.4 s on this
  PC), which would leave about 36 s; to be confirmed.
- Fifth start: VKDEMO64 /SCENE runs, at about 14 frames a second. The scene
  traces rays for every pixel, four samples each, and its window is 90 % of
  the screen each way: about 2592x1620, 4.2 million pixels, 2.6 times those
  of the 71 frames a second on the RTX 5070 above, on a card with a little
  over half the cores. That gives about 15. At 93 ns a pixel, as the
  uncached screen took at the start of the kernel, copying a frame to the
  screen alone would take 0.4 s, so write-combining works as well.
- New for the fourth start: the boot screen's memory is write-combining (`nowc`
  turns that off), and with `bootdiag` BOOT.LOG's lines start with the
  seconds since the processor started, and a line every ten seconds counts
  the key and mouse events and the screen updates.

## Testing

No emulator has these GPUs and VMware Workstation does not pass one
through. That leaves a PC started from the stick, which needs Secure Boot
off, or a virtual machine on Linux (KVM) that is given the real card.

- On the host: `cargo test -p nvhw`.
- In QEMU: `cargo xtask run --headless --cmdline nvgputest` runs the
  module's code on a made-up AD104 and GB203; with `nvgsp`, `--mem 3072` and
  `RS2_NVIDIA_FW` set, also [the start on the AD104](#rtx-40-ada).
- On a card: `cargo xtask iso --dist --release -o work/rs2-nvidia.iso
  --cmdline 'bootlog bootdiag'`, start the PC from the stick, then read
  the `nvgpu` lines of `\RS2\BOOT.LOG` on it.
- GSP-RM: the same with `RS2_NVIDIA_FW` set and `nvgsp` added to the command
  line, and `poweroff=80`, so that rs2 ends GSP-RM before the VM ends
  ([why](#ending-it)). In the VM: `RS2_SECONDS=110
  RS2_UNTIL='READY for programs|GSP-RM (FAILED|not started)'`.
- Vulkan: `--cmdline 'bootlog conlog nvgsp poweroff=80' --init "OS2\CMD.EXE
  /C RS2\GPUT64.EXE /WAIT /VK & RS2\VKDEMO64.EXE /SELFTEST & OS2\SETBOOT.EXE
  /B"`. `VKDEMO64 /SCENE` is something to look at, and `RS2_SHOT=FILE` has
  the script save the VM's screen.
- The screen: `nvgsp nvcopy nvdisplay=1920x1080 rs2nomod=BGA.KMD`. With
  `nvcopy` the screen's trial runs first: 120 flips timed by the card's
  clock, two pictures, 1024x768 scaled, the pointer. Each picture is
  compared by the checksum the card makes of what leaves the output. Then
  `VKDEMO64 /SELFTEST /FULL` and `GLDEMO64 /SELFTEST /FULL`: the log says how
  many page flips each program had. The VM's window shows nothing of it.
- Copies: the same with `nvgsp nvcopy`, and `nvfault` for a page fault.
- On a card in a virtual machine: `tools/nvidia/passthrough.sh`, below.

### In a virtual machine, with the real card

The PC's Secure Boot can stay on: it checks the Linux host, not what runs in
the VM. The VM's screen is QEMU's, so the card need not show anything.

1. In the PC's setup, switch on VT-d (Intel) or the IOMMU (AMD).
2. Start Linux, installed or from a live stick whose loader is signed for
   Secure Boot (Ubuntu's is), with QEMU and OVMF
   (`apt install qemu-system-x86 ovmf`).
3. `tools/nvidia/passthrough.sh check` changes nothing. It says what is
   missing, and gives the kernel command line that keeps nouveau and NVIDIA's
   driver off the card.
4. `sudo tools/nvidia/passthrough.sh run rs2-nvidia.iso` starts rs2 with the
   card, stops once it is up, and prints the card's lines of the log.

Later runs need no root, also over ssh, after `sudo passthrough.sh take`:
it gives the card to `vfio-pci` and you its `/dev/vfio/GROUP`, and lifts the
limit for locked memory for new ssh logins. All of it until Linux restarts.

The card's HDMI sound goes with it. The desktop's sound server has it open,
and Linux waits until it lets go: `run` then says to restart the server
(`systemctl --user restart wireplumber pipewire pipewire-pulse`) and goes on
by itself. Seen on a Framework Laptop 16 with an RTX 5070 (GB206M, 10de:2d58).

The Linux desktop has to run on another GPU (the processor's own), or the
work is done over ssh. The card stays with `vfio-pci` until Linux restarts.

**In a window on the Linux desktop**, with the card for 3D only: an image
with `--cmdline "nvgsp video=1920x1080"` (no `nvdisplay`), and

```
RS2_SHOW=1 RS2_MEMORY=8G tools/nvidia/passthrough.sh run rs2-nvidia.iso
```

The screen is then QEMU's own; a frame the card has drawn is copied into it.
The window cannot be closed: Shut Down in rs2 ends it, and the card's firmware
before that. Do not kill QEMU, and do not let the PC sleep (`kde-inhibit` is
used where there is one; closing the lid is not covered). Seen on the RTX 5070
on 2026-12-31: the desktop, and VKDEMO64 /SCENE at 71 frames a second in
1720x942; Shut Down from the desktop ended GSP-RM and then the VM.

**On a PC with Windows**, from a USB stick that leaves its disks alone.
Not used on a PC yet. Tried in QEMU on 2026-12-31 with Ubuntu 26.04.1: the
image starts as a USB disk with Secure Boot on (Microsoft's keys), and
`live.sh` works there up to the card, which that VM has not.

`tools/nvidia/stick.sh UBUNTU.iso RS2.iso KEY.pub OUT.iso` (on Linux, with
xorriso) puts rs2 and the scripts on Ubuntu's desktop image and adds a first
menu entry that keeps nouveau and NVIDIA's driver off the card. Ubuntu's
signed loader and kernel stay as they are, for Secure Boot. Then, on a laptop:

1. In Windows, have the BitLocker recovery key at hand (`manage-bde
   -protectors -get C:` as administrator, or the Microsoft account): Windows
   may ask for it after a change in the PC's setup. Shut down with `shutdown
   /s /t 0`, so that Windows is not left half asleep.
2. In the PC's setup, VT-d (Intel) or the IOMMU (AMD) on, and the graphics
   on hybrid (Optimus), not "discrete only": the laptop's own panel then hangs
   on the processor's graphics.
3. Start from the stick, first menu entry. Close the installer's window
   ("Welcome to Ubuntu") and connect to the network, top right.
4. In a terminal (Ctrl+Alt+T): `sudo bash /cdrom/rs2/live.sh`. It installs QEMU and ssh
   into the live system, which is in memory, switches sleep off, gives the
   card to `vfio-pci`, and prints the address for ssh. Only the key on the
   stick can log in. rs2 is in `~/rs2-nvgsp`.
5. When done, restart without the stick: Windows is as it was.

`passthrough.sh fake ISO` runs the same VM with a stand-in device behind a
PCI Express port with a 32 GB BAR; rs2 started with it on 2026-12-31. The
steps with a card ran the same day.

Without `nvgsp` nothing is written to the card's registers. It may switch on memory
decoding for a card the firmware left off, and before Blackwell it clears
the flash's shadow bit (configuration register 0x50) while it reads a
hidden VBIOS, then puts it back. `nonvgpu` or `rs2nomod=NVGPU.KMD` leaves
the card alone.
