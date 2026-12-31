# NVIDIA GPUs (RTX 40 and 50)

Status: stages 1, 3 and 4 of 6. On an RTX 5070 Laptop rs2 starts GSP-RM,
makes a channel and has a copy engine move memory to the card and back
(2026-12-31, see [Results](#results)). Nothing is drawn yet; no RTX 40 has
been tried.
Asked for on 2026-12-31; the cards to test on are RTX 40 (Ada) and
RTX 50 (Blackwell).

The aim is Vulkan through Mesa's NVK and OpenGL through Zink on it, in PM
windows, the way Intel, VMware and virtio graphics work here
([GPU.md](GPU.md)). The firmware's framebuffer stays the screen at first.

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
| `crates/nvhw` | What needs no hardware: chips, VBIOS, FWSEC, memory layout, firmware files, the FSP's and GSP-RM's messages, page tables, a channel's commands. Tested on the host |
| `modules/nvgpu` | `NVGPU.KMD`: registers, memory for the card, interrupts, the GPU3D class |
| `kernel/src/api/gpu_nouveau.rs` (stage 5) | The part of nouveau's DRM interface NVK calls |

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
| `GSP570.BIN` | `gsp-570.144.bin` |
| `FMC570.BIN` | `fmc-570.144.bin` |
| `BOOT570.BIN` | `bootloader-570.144.bin` |

`RS2_NVIDIA_FW=DIR cargo xtask iso ...` puts them, and the licence, on a
test ISO; `DIR` has the unpacked files under their own names.

## How the two generations start

- **Ada**: FWSEC, signed microcode from the card's own VBIOS, runs on the
  GSP and sets up a write-protected region at the top of video memory
  (WPR2). The Booter then runs on another processor (SEC2), checks GSP-RM,
  copies it there and starts it.
- **Blackwell**: the security processor (FSP) does all that itself, given
  one message with the signed image (`fmc`) and its hash, key and
  signature.

After that both are the same: message queues, then GSP-RM's objects.

## Stages

1. **Probe** (built, run on GB206): chip, start-up state, memory
   size and layout, WPR2, VBIOS, FWSEC and which of its signatures fits.
2. **GSP-RM starts on Ada**: FWSEC, the Booter, message queues, up to
   GSP-RM's "init done" and its description of the card. Also the way
   back (unload), without which a warm restart finds WPR2 still set.
3. **GSP-RM starts on Blackwell** through the FSP (built, run on GB206):
   with `nvgsp` on the kernel command line only, and it is ended again at
   once, since nothing uses it yet.
4. **Channels** (built, run on GB206): GSP-RM's client, device and address
   space, page tables, a channel; a copy engine moves memory and signals a
   fence. A test so far, with `nvgsp nvcopy`; see [Channels](#channels).
5. **Mesa**: nouveau's interface (GEM, VM_BIND, EXEC, sync objects) on RS2API
   710-712, a fourth kind of GPU in the 3D class, NVK in VULKAN.DLL.
   NVK's compiler is Rust and has to join Mesa's cross build.
6. **OpenGL and the screen**: Zink for EGL.DLL, page flips and display
   modes through GSP-RM.

Two things not known yet: whether starting GSP-RM disturbs the firmware's
framebuffer when the same card drives the screen (stage 2 needs a second
way to see the log, the stick's `BOOT.LOG`), and how much of nouveau's
interface NVK needs before it draws.

Stage 3 comes before stage 2: the card at hand is a Blackwell one.

## Channels

What `modules/nvgpu/src/channel.rs` does, for stage 5 to build on:

- The client, device and subdevice are rs2's own, beside GSP-RM's internal
  ones.
- The address space is "externally owned": GSP-RM gets the topmost page
  table and leaves the rest to rs2. The tables are in system memory, with
  4 KB and 2 MB pages (`crates/nvhw/src/mmu.rs`).
- A channel needs one zeroed page of video memory for its state, written
  through the window at `0x700000` of BAR 0. Its ring, commands, counters
  and flags are in system memory. rs2 picks its number (33).
- The copy engine is one that shares no run list with graphics.
- Work is announced at `0xbb0090`: channel number, run list and bit 30.
- No interrupts yet: the flag in memory is polled.
- Not there yet: telling the GPU to forget cached page table entries after
  a change in a space in use (all is mapped before the channel exists),
  an allocator for video memory, more than one channel.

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

## Testing

No emulator has these GPUs and VMware Workstation does not pass one
through. That leaves a PC started from the stick, which needs Secure Boot
off, or a virtual machine on Linux (KVM) that is given the real card.

- On the host: `cargo test -p nvhw`.
- In QEMU: `cargo xtask run --headless --cmdline nvgputest` runs the
  module's code on a made-up AD104 and GB203.
- On a card: `cargo xtask iso --dist --release -o work/rs2-nvidia.iso
  --cmdline 'bootlog bootdiag'`, start the PC from the stick, then read
  the `nvgpu` lines of `\RS2\BOOT.LOG` on it.
- GSP-RM: the same with `RS2_NVIDIA_FW` set and `nvgsp` added to the command
  line. In the VM, let it run until the end:
  `RS2_SECONDS=110 RS2_UNTIL='GSP-RM (started and ended|FAILED|not started)'`.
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

Later runs need no root while the card stays with `vfio-pci`: give yourself
its `/dev/vfio/GROUP` (`sudo chown`) and a limit for locked memory above
2 GB.

The card's HDMI sound goes with it. The desktop's sound server has it open,
and Linux waits until it lets go: `run` then says to restart the server
(`systemctl --user restart wireplumber pipewire pipewire-pulse`) and goes on
by itself. Seen on a Framework Laptop 16 with an RTX 5070 (GB206M, 10de:2d58).

The Linux desktop has to run on another GPU (the processor's own), or the
work is done over ssh. The card stays with `vfio-pci` until Linux restarts.

`passthrough.sh fake ISO` runs the same VM with a stand-in device behind a
PCI Express port with a 32 GB BAR; rs2 started with it on 2026-12-31. The
steps with a card ran the same day.

Without `nvgsp` nothing is written to the card's registers. It may switch on memory
decoding for a card the firmware left off, and before Blackwell it clears
the flash's shadow bit (configuration register 0x50) while it reads a
hidden VBIOS, then puts it back. `nonvgpu` or `rs2nomod=NVGPU.KMD` leaves
the card alone.
