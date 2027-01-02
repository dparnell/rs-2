//! rs2 build tool.
//!
//! ```text
//! cargo xtask build [--release]            build loader + kernel, stage work/esp
//! cargo xtask run [--release] [--headless] [--timeout S] [--screenshot PNG] [--desktop]
//!                  [--type KEYS | --type-file FILE] [--type-at S]
//!                  [--hdd IMG] [--nvme IMG] [--floppy IMG|empty]... [--usb-kbd] [--usb-mouse] [--usb-tablet] [--usb-disk IMG]...
//!                  [--usb-hub]... [--boot-hdd] [--boot-usb] [--monitor-at S --monitor 'CMD;CMD']
//!                  [--vmware] [--pvscsi IMG] [--pvscsi-cd ISO] [--scsi-hba MODEL]
//!                  [--virtio-disk IMG]... [--virtio-scsi IMG]... [--virtio-cd ISO]...
//!                  [--virtio-input|--virtio-kbd|--virtio-mouse|--virtio-tablet]
//!                  [--virtio-rng] [--virtio-console PATH] [--agent] [--virtio-gpu|--virtio-gpu-pci|--virtio-gpu-gl|--virtio-gpu-blob]
//!                  [--virtio-legacy] [--boot-virtio] [--virtfs DIR[,TAG]]... [--virtiofs DIR[,TAG]]...
//!                  [--net [MODEL]] [--virtio-net] [--net-model MODEL] [--hostfwd RULE]... [--guestfwd RULE]... [--tftp DIR]
//!                  [--sound [hda|ac97|es1370]] [--sound-wav FILE] [--sound-in FILE|tone:HZ]
//!                  [--smp N] [--mem SIZE] [--bare] [--cmdline 'WORDS'] [--built]
//!                  [-- QEMU ARGS]
//! cargo xtask iso [--release] [-o FILE]    build the hybrid install/live ISO
//! cargo xtask fetch                         only download what a build does
//! cargo xtask ir                            write the interface repositories
//!                                           (target/SOM.IR, WPSH.IR, ...)
//! cargo xtask disk [--hpfs|--fat32] [--system] [--size MB] [-o FILE]
//!                                           test hard disk from work/disk.txt
//!                                           (64 MB unless --size)
//! cargo xtask sign FILE.KMD...              sign modules with the build's key
//! ```
//!
//! Kernel modules are signed (docs/MODULES.md, "Signing") with the Ed25519
//! key in `work/keys/module-signing.key` (`RS2_MODULE_SIGNING_KEY` names
//! another file), made on the first build that needs it; the kernel is
//! built knowing its public key.
//!
//! `--desktop` boots into the Workplace Shell (`init=OS2\PMSHELL.EXE` in place
//! of work/cmdline.txt's `init=`), `--init "PROGRAM ARGS"` into another
//! program. `--bare` makes the machine more like real hardware (no PS/2
//! controller or HPET; USB keyboard and mouse instead), `--cmdline` adds
//! words to the kernel command line (`bootlog`, `crashtest=panic`).
//! `--type-file` reads the keys for `--type`
//! from a file (its line ends are not typed). In the keys, `{keydown K}` and
//! `{keyup K}` hold and release a key (QEMU qcode, e.g. `alt`).
//!
//! Extra files for `\RS2\MODULES` are listed in `work/modules.txt`, one path
//! per line (relative to the repository root).
//!
//! `--usb-disk` attaches a raw image as a USB stick (repeatable). Each
//! `--usb-hub` adds a tier of USB hubs: the first sits on root port 1, each
//! further one on port 8 of the previous, and the USB devices go behind
//! the last (ids `usbkbd`, `usbmouse`, `usbdisk0`... for `--monitor`
//! device_del). `--boot-hdd` leaves out the ESP directory, so the machine boots
//! from the attached disks (e.g. the ISO as a USB stick).
//!
//! `--vmware` uses QEMU's VMware device models: the SVGA II display and
//! the backdoor port with its absolute pointer (vmmouse). `--pvscsi` and
//! `--pvscsi-cd` attach a disk image / CD image to a VMware PVSCSI
//! controller (`--scsi-hba lsi53c895a|mptsas1068|megasas` picks another
//! SCSI controller model instead).
//! The virtio options attach paravirtual devices: `--virtio-disk` a
//! virtio-blk disk (repeatable), `--virtio-scsi`/`--virtio-cd` disks and
//! CD-ROMs on one virtio-scsi controller, `--virtio-input` a keyboard, a
//! mouse and a tablet (or one of them with `--virtio-kbd`,
//! `--virtio-mouse`, `--virtio-tablet`), `--virtio-rng` an entropy source,
//! `--iommu` an Intel IOMMU (virtio devices go around it),
//! `--virtio-console PATH` a console whose output goes to file PATH, or,
//! if the FIFOs PATH.in and PATH.out exist, connected to them.
//! `--virtfs DIR[,TAG]` shares host folder DIR with virtio-9p (9P2000.L,
//! QEMU's `local` fsdev; the tag, `host0`, `host1`... if none, becomes
//! the drive's label), `--virtiofs DIR[,TAG]` with virtio-fs: it starts
//! virtiofsd on a socket in the run directory and gives the guest shared
//! memory (`memory-backend-memfd`); both are Linux-only, so on macOS
//! only `--virtfs` works. The folders get the drive letters after the
//! disks and CD drives.
//! `--agent` adds the guest agent's channel: QEMU's SPICE agent
//! (`qemu-vdagent`, clipboard shared with the host's through QEMU's
//! window) on a virtio-serial port named `com.redhat.spice.0`, for
//! VMAGENT.EXE (docs/AGENT.md), and the QEMU guest agent's port
//! (`org.qemu.guest_agent.0`, QEMUGA.EXE) on the socket qemu-ga.sock in the run directory
//! (tools/scripts/qga.py). Headless, the host's side is a VNC
//! server on work/qemu-vnc.sock (QEMU's VNC clipboard is the same).
//! `--virtio-gpu` replaces the standard VGA with `virtio-vga` (the
//! firmware draws on its VGA side until the kernel's virtio-gpu driver
//! takes over), `--virtio-gpu-pci` with `virtio-gpu-pci` (no firmware
//! framebuffer: the screen starts with the driver), `--virtio-gpu-gl` with
//! `virtio-gpu-gl-pci` (3D through virglrenderer on the host, with a spice
//! server on work/qemu-spice.sock as its GL display; this needs a QEMU
//! built with virglrenderer: on macOS UTM's, through
//! tools/qemu-utm/qemu-utm.sh, which is used when `RS2_QEMU` is not set
//! and UTM.app is there). `--virtio-gpu-blob` is `--virtio-gpu-gl` with
//! blob resources and a 256 MB host-visible memory region (`blob=on,
//! hostmem=256M`). `RS2_QEMU` names the QEMU binary for any run.
//! `--virtio-legacy` makes the block, SCSI, entropy
//! and console devices legacy-only (virtio 0.9.5). `--boot-virtio` boots
//! from the first virtio disk (no ESP directory).
//!
//! `iso --secure-boot DIR` makes an ISO that starts with Secure Boot on, by
//! Ubuntu's shim (bootx64.efi and mmx64.efi in DIR) and a key of one's own
//! (docs/SECURE-BOOT.md).
//!
//! `RS2_SSH_KEY=FILE.pub` makes an image whose SSH server lets that key in and
//! starts at boot (docs/SSH.md): for test machines.
//!
//! `iso --complete` fails when Mesa or the web browser, which scripts of
//! their own build, are missing.
//!
//! `--net` adds a network adapter on QEMU's user-mode network (guest
//! 10.0.2.15, gateway/host 10.0.2.2, DNS 10.0.2.3): an Intel 82540EM
//! (`e1000`) unless a model follows (`--net vmxnet3|e1000|82545em|e1000e|pcnet|virtio|usb`:
//! VMware's paravirtual NIC, the 82540EM, the 82545EM of VMware's
//! "e1000", the 82574L of its "e1000e", the AMD PCnet of its "vlance",
//! virtio-net, QEMU's USB Ethernet adapter `usb-net` on the xHCI
//! controller: CDC ECM) or `--net-model`
//! names any QEMU device; `--virtio-net` is short for `--net virtio`,
//! `--usb-net` for `--net usb` (id `usbnet` for `--monitor` device_del;
//! `device_add usb-net,netdev=n0,bus=xhci.0` plugs one in again).
//! `--usb-camera[=OPTIONS]` connects a webcam that shows colour bars
//! (tools/fakecam, which has the options; id `camera`). Host port 5555 is forwarded to
//! guest port 23 (when free; not with --built), and each `--hostfwd tcp::HOSTPORT-:GUESTPORT` adds a
//! rule; `--guestfwd tcp:10.0.2.100:79-tcp:127.0.0.1:7979` sends the guest's
//! connections to that address to a host port (servers on ports a user
//! cannot bind); `--tftp DIR` has QEMU serve DIR by TFTP at 10.0.2.2. Without
//! these options the machine has no network adapter.
//!
//! `--sound` adds an ICH9 HD Audio controller with a duplex codec
//! (`ich9-intel-hda`, `hda-duplex`; `hda-output` on CoreAudio, which
//! cannot record) playing through the host's sound output (CoreAudio on
//! macOS; nothing when `--headless`); `--sound ac97` an Intel ICH AC'97
//! controller (`AC97`) and `--sound es1370` (or `es1371`) an Ensoniq
//! AudioPCI ES1370 (`ES1370`: QEMU has no ES1371) in its place;
//! `--sound-wav FILE` records what it plays to a WAV file instead.
//! `--sound-in FILE` gives the card's input a WAV file (looped) or
//! `tone:HZ`, a sine: QEMU's D-Bus audio backend and display, fed by
//! tools/scripts/soundin.py through the QMP socket (no window; with
//! `--sound-wav` the script writes what is played).

mod bmdisk;
mod elf;
mod hpfsimg;
mod image;
mod iso;
mod secureboot;
mod png;
mod somir;
mod zip;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

struct Opts {
    release: bool,
    headless: bool,
    timeout: Option<u64>,
    screenshot: Option<PathBuf>,
    output: Option<PathBuf>,
    /// `disk --size MB`: the image's size (64 MB by default).
    disk_mb: u64,
    qemu_extra: Vec<String>,
    /// Keystrokes to send (\n = Enter), and when (seconds after start).
    typing: Option<String>,
    type_at: Option<u64>,
    /// QEMU monitor commands (separated by ';', "sleep N" pauses) to send,
    /// and when.
    monitor: Option<String>,
    monitor_at: Option<u64>,
    /// Boot from this ISO (as a CD) instead of the ESP directory.
    iso: Option<PathBuf>,
    /// `run`: a BIOS (SeaBIOS) instead of UEFI firmware.
    bios: bool,
    /// Attach this raw disk image as an extra hard disk.
    hdd: Option<PathBuf>,
    /// Attach this raw disk image as an NVMe drive.
    nvme: Option<PathBuf>,
    /// Diskette drives A: and B: (an ISA i82077 controller), each with
    /// a raw image or "empty".
    floppy: Vec<String>,
    /// `run`: number of processors.
    smp: u32,
    /// Guest RAM (QEMU -m), "512M" unless --mem.
    mem: String,
    /// `disk`: make an installed-system disk.
    system: bool,
    /// `run`: boot from the --hdd disk only (no ESP directory).
    boot_hdd: bool,
    /// `run`: the firmware boots the first --usb-disk (before the --nvme
    /// or --hdd disk, which may hold an installed system).
    boot_usb: bool,
    /// Build the distributable system (no development files).
    dist: bool,
    /// `iso`: fail without the parts that are built on their own (`parts`).
    complete: bool,
    /// `iso`: start through the shim in this directory (`secureboot`).
    secure_boot: Option<PathBuf>,
    /// `disk`: an HPFS partition instead of FAT.
    hpfs: bool,
    /// The directory with what to use instead of building it:
    /// rs2-boot.efi and rs2-kernel, and in userland/ the 32-bit programs.
    prebuilt: Option<PathBuf>,
    /// `run`: build nothing, start a copy of the tree the last build left
    /// in work/ (several machines at once, each with its RS2_RUN_DIR).
    built: bool,
    fat32: bool,
    /// `run`: add an xHCI controller with a USB keyboard / mouse.
    usb_kbd: bool,
    bare: bool,
    cmdline_extra: Vec<String>,
    usb_mouse: bool,
    /// QEMU's usb-tablet (a report-protocol HID with absolute X/Y)
    /// instead of the USB mouse, so the monitor's mouse_move reaches it.
    usb_tablet: bool,
    /// A webcam of ours (tools/fakecam), with its options.
    usb_camera: Option<String>,
    /// `run`: raw images attached as USB mass storage devices.
    usb_disks: Vec<PathBuf>,
    /// `run`: tiers of USB hubs in front of the USB devices.
    usb_hubs: u32,
    /// `run`: VMware SVGA II display and vmport (vmmouse).
    vmware: bool,
    /// `run`: images on a SCSI controller (PVSCSI unless `scsi_hba`).
    pvscsi: Option<PathBuf>,
    pvscsi_cd: Option<PathBuf>,
    scsi_hba: Option<String>,
    /// `run`: virtio devices (see the module documentation).
    virtio_disks: Vec<PathBuf>,
    /// Host folders: virtio-9p (`--virtfs`), virtio-fs (`--virtiofs`).
    virtfs: Vec<String>,
    virtiofs: Vec<String>,
    virtio_scsi: Vec<PathBuf>,
    virtio_cds: Vec<PathBuf>,
    virtio_kbd: bool,
    virtio_mouse: bool,
    virtio_tablet: bool,
    /// A touch screen: QEMU's virtio-multitouch-pci (`{touch x y}`).
    touch: bool,
    virtio_rng: bool,
    /// `run`: an Intel IOMMU (VT-d).
    iommu: bool,
    virtio_console: Option<PathBuf>,
    /// `run`: the guest agent's virtio-serial port (qemu-vdagent).
    agent: bool,
    virtio_legacy: bool,
    boot_virtio: bool,
    /// `run`: virtio-gpu display: "virtio-vga" or "virtio-gpu-pci".
    virtio_gpu: Option<&'static str>,
    /// More properties for the virtio-gpu device (`--virtio-gpu-blob`).
    virtio_gpu_props: &'static str,
    /// `run`: a NIC on QEMU user networking (device model), extra
    /// host forwarding rules.
    net: Option<String>,
    hostfwd: Vec<String>,
    guestfwd: Vec<String>,
    /// Directory QEMU's user network serves by TFTP (10.0.2.2).
    tftp: Option<String>,
    /// Boot into the Workplace Shell (init=OS2\\PMSHELL.EXE instead of
    /// work/cmdline.txt's init=).
    desktop: bool,
    /// `--init "PROGRAM ARGS"`: boot program in place of work/cmdline.txt's
    /// init= (its other options are kept).
    init: Option<String>,
    /// `run`: an HD Audio controller and codec (`--sound`), playing to
    /// the host (or to this WAV file, `--sound-wav`).
    sound: bool,
    /// The sound card: hda, ac97 or es1370 (`--sound CARD`).
    sound_card: &'static str,
    sound_wav: Option<PathBuf>,
    /// What the sound card records (`--sound-in`).
    sound_in: Option<String>,
}

fn parse(args: &[String]) -> Opts {
    let mut o = Opts {
        release: false,
        headless: false,
        timeout: None,
        screenshot: None,
        output: None,
        disk_mb: 64,
        qemu_extra: vec![],
        typing: None,
        type_at: None,
        monitor: None,
        monitor_at: None,
        iso: None,
        bios: false,
        hdd: None,
        nvme: None,
        floppy: Vec::new(),
        smp: 2,
        mem: "512M".into(),
        system: false,
        boot_hdd: false,
        boot_usb: false,
        dist: false,
        complete: false,
        secure_boot: None,
        hpfs: false,
        prebuilt: None,
        built: false,
        fat32: false,
        usb_kbd: false,
        bare: false,
        cmdline_extra: vec![],
        usb_mouse: false,
        usb_tablet: false,
        usb_camera: None,
        usb_disks: vec![],
        usb_hubs: 0,
        vmware: false,
        pvscsi: None,
        pvscsi_cd: None,
        scsi_hba: None,
        virtio_disks: vec![],
        virtfs: vec![],
        virtiofs: vec![],
        virtio_scsi: vec![],
        virtio_cds: vec![],
        virtio_kbd: false,
        virtio_mouse: false,
        virtio_tablet: false,
        touch: false,
        virtio_rng: false,
        iommu: false,
        virtio_console: None,
        agent: false,
        virtio_legacy: false,
        boot_virtio: false,
        virtio_gpu: None,
        virtio_gpu_props: "",
        net: None,
        hostfwd: vec![],
        guestfwd: vec![],
        tftp: None,
        desktop: false,
        init: None,
        sound: false,
        sound_card: "hda",
        sound_wav: None,
        sound_in: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--release" => o.release = true,
            "--headless" => o.headless = true,
            "--sound" => {
                o.sound = true;
                let card = match args.get(i + 1).map(String::as_str) {
                    Some("hda") => Some("hda"),
                    Some("ac97") => Some("ac97"),
                    Some("es1370" | "es1371") => Some("es1370"),
                    _ => None,
                };
                if let Some(card) = card {
                    o.sound_card = card;
                    i += 1;
                }
            }
            "--sound-wav" => {
                i += 1;
                o.sound = true;
                o.sound_wav = Some(PathBuf::from(&args[i]));
            }
            "--sound-in" => {
                i += 1;
                o.sound = true;
                o.sound_in = Some(args[i].clone());
            }
            "--timeout" => {
                i += 1;
                o.timeout = Some(args[i].parse().expect("--timeout seconds"));
            }
            "--screenshot" => {
                i += 1;
                o.screenshot = Some(PathBuf::from(&args[i]));
            }
            "--system" => o.system = true,
            "--boot-hdd" => o.boot_hdd = true,
            "--boot-usb" => o.boot_usb = true,
            "--dist" => o.dist = true,
            "--complete" => o.complete = true,
            "--secure-boot" => {
                i += 1;
                o.secure_boot = Some(PathBuf::from(&args[i]));
            }
            "--hpfs" => o.hpfs = true,
            "--built" => o.built = true,
            "--prebuilt" => {
                i += 1;
                o.prebuilt = Some(PathBuf::from(&args[i]));
            }
            "--fat32" => o.fat32 = true,
            "--usb-kbd" => o.usb_kbd = true,
            "--bare" => {
                o.bare = true;
                o.usb_kbd = true;
                o.usb_mouse = true;
            }
            "--cmdline" => {
                i += 1;
                o.cmdline_extra.extend(args[i].split_whitespace().map(String::from));
            }
            "--usb-mouse" => o.usb_mouse = true,
            "--usb-tablet" => o.usb_tablet = true,
            a if a == "--usb-camera" || a.starts_with("--usb-camera=") => o.usb_camera = Some(a["--usb-camera".len()..].trim_start_matches('=').to_string()),
            "--usb-hub" => o.usb_hubs += 1,
            "--vmware" => o.vmware = true,
            "--pvscsi" => {
                i += 1;
                o.pvscsi = Some(PathBuf::from(&args[i]));
            }
            "--pvscsi-cd" => {
                i += 1;
                o.pvscsi_cd = Some(PathBuf::from(&args[i]));
            }
            "--scsi-hba" => {
                i += 1;
                o.scsi_hba = Some(args[i].clone());
            }
            "--usb-disk" => {
                i += 1;
                o.usb_disks.push(PathBuf::from(&args[i]));
            }
            "--virtio-disk" => {
                i += 1;
                o.virtio_disks.push(PathBuf::from(&args[i]));
            }
            "--virtio-scsi" => {
                i += 1;
                o.virtio_scsi.push(PathBuf::from(&args[i]));
            }
            "--virtio-cd" => {
                i += 1;
                o.virtio_cds.push(PathBuf::from(&args[i]));
            }
            "--virtio-input" => (o.virtio_kbd, o.virtio_mouse, o.virtio_tablet) = (true, true, true),
            "--virtio-kbd" => o.virtio_kbd = true,
            "--virtio-mouse" => o.virtio_mouse = true,
            "--virtio-tablet" => o.virtio_tablet = true,
            "--touch" => o.touch = true,
            "--virtio-rng" => o.virtio_rng = true,
            "--iommu" => o.iommu = true,
            "--virtio-console" => {
                i += 1;
                o.virtio_console = Some(PathBuf::from(&args[i]));
            }
            "--virtio-legacy" => o.virtio_legacy = true,
            "--virtfs" => {
                i += 1;
                o.virtfs.push(args[i].clone());
            }
            "--virtiofs" => {
                i += 1;
                o.virtiofs.push(args[i].clone());
            }
            "--agent" => o.agent = true,
            "--virtio-gpu" => o.virtio_gpu = Some("virtio-vga"),
            "--virtio-gpu-pci" => o.virtio_gpu = Some("virtio-gpu-pci"),
            "--virtio-gpu-gl" => o.virtio_gpu = Some("virtio-gpu-gl-pci"),
            "--virtio-gpu-blob" => {
                o.virtio_gpu = Some("virtio-gpu-gl-pci");
                o.virtio_gpu_props = ",blob=on,hostmem=256M";
            }
            "--boot-virtio" => o.boot_virtio = true,
            "--bios" => o.bios = true,
            "--net" => {
                // An optional model: `--net vmxnet3`.
                match args.get(i + 1).and_then(|m| nic_model(m)) {
                    Some(m) => {
                        i += 1;
                        o.net = Some(m.into());
                    }
                    None => {
                        o.net.get_or_insert_with(|| "e1000".into());
                    }
                }
            }
            "--virtio-net" => o.net = Some("virtio-net-pci".into()),
            "--usb-net" => o.net = Some("usb-net".into()),
            "--net-model" => {
                i += 1;
                o.net = Some(nic_model(&args[i]).map_or_else(|| args[i].clone(), String::from));
            }
            "--tftp" => {
                i += 1;
                o.tftp = Some(args[i].clone());
            }
            "--hostfwd" => {
                i += 1;
                o.hostfwd.push(args[i].clone());
            }
            "--guestfwd" => {
                i += 1;
                o.guestfwd.push(args[i].clone());
            }
            "--hdd" => {
                i += 1;
                o.hdd = Some(PathBuf::from(&args[i]));
            }
            "--floppy" => {
                i += 1;
                o.floppy.push(args[i].clone());
            }
            "--nvme" => {
                i += 1;
                o.nvme = Some(PathBuf::from(&args[i]));
            }
            "--mem" => {
                i += 1;
                o.mem = args[i].clone();
            }
            "--smp" => {
                i += 1;
                o.smp = args[i].parse().expect("--smp count");
            }
            "--iso" => {
                i += 1;
                o.iso = Some(PathBuf::from(&args[i]));
            }
            "--type" => {
                i += 1;
                o.typing = Some(args[i].replace("\\n", "\n"));
            }
            // The keys from a file (line ends are not typed; "\n" is Enter).
            "--type-file" => {
                i += 1;
                let t = std::fs::read_to_string(&args[i]).expect("--type-file");
                o.typing = Some(t.lines().collect::<String>().replace("\\n", "\n"));
            }
            "--desktop" => o.desktop = true,
            "--init" => {
                i += 1;
                o.init = Some(args[i].clone());
            }
            "--monitor" => {
                i += 1;
                o.monitor = Some(args[i].clone());
            }
            "--monitor-at" => {
                i += 1;
                o.monitor_at = Some(args[i].parse().expect("--monitor-at seconds"));
            }
            "--type-at" => {
                i += 1;
                o.type_at = Some(args[i].parse().expect("--type-at seconds"));
            }
            "-o" => {
                i += 1;
                o.output = Some(PathBuf::from(&args[i]));
            }
            "--size" => {
                i += 1;
                o.disk_mb = args[i].parse().expect("--size MB");
            }
            "--" => {
                o.qemu_extra = args[i + 1..].to_vec();
                break;
            }
            a => panic!("unknown option {a}"),
        }
        i += 1;
    }
    o
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprintln!("usage: cargo xtask build|run|iso [options]");
        return ExitCode::FAILURE;
    };
    let words = if matches!(cmd.as_str(), "diskget" | "userland" | "devdisk" | "sign") { args[1..].iter().take_while(|a| *a != "-o").count() } else { 0 };
    let o = parse(&args[1 + words..]);
    let ok = match cmd.as_str() {
        "build" => build(&o).is_some(),
        "ir" => !interface_repositories().is_empty(),
        "run" => build(&o).is_some_and(|_| run(&o)),
        "iso" => (parts() || !o.complete) && build(&o).is_some_and(|esp| iso(&o, &esp)),
        "bmdisk" => {
            let Some(esp) = build(&o) else { return ExitCode::FAILURE };
            let _ = Command::new("sh").arg(root().join("tests/bootmgr/build.sh")).status();
            let out = o.output.clone().unwrap_or_else(|| root().join("work/bm.img"));
            match bmdisk::make(&esp, &bios_image(), &root().join("tests/bootmgr/bin/TESTVBR.BIN"), o.disk_mb, &out) {
                Ok(()) => {
                    println!("wrote {}", out.display());
                    true
                }
                Err(e) => {
                    eprintln!("bmdisk: {e}");
                    false
                }
            }
        }
        "disk" => {
            // A test hard disk from work/disk.txt (same manifest format);
            // with --system, an installed system: the ESP tree plus the
            // boot volume files (all that C.IMG holds: with --dist
            // dist/manifest.txt's, and then work/modules.txt's as extras)
            // in one bootable FAT partition.
            let mut files = std::fs::read_to_string(root().join("work/disk.txt"))
                .map(|t| image::manifest(&root(), &t))
                .unwrap_or_default();
            if o.system {
                let Some(esp) = build(&o) else { return ExitCode::FAILURE };
                files.clear();
                walk(&esp, "", &mut files);
                files.retain(|(_, d)| !d.ends_with("C.IMG"));
                for (name, p) in on_disc() {
                    files.push((p, format!("{}\\{name}", if name.ends_with(".DLL") || name == "MEDIA64.TXT" { "RS2\\DLL64" } else { "OS2\\APPS" })));
                }
                match boot_volume(&o, &esp) {
                    Some(Some(v)) => files.extend(v),
                    Some(None) => return ExitCode::FAILURE,
                    None => files.extend(build_userland().unwrap_or_default()),
                }
                if o.dist {
                    if let Ok(t) = std::fs::read_to_string(root().join("work/modules.txt")) {
                        files.extend(image::manifest(&root(), &t));
                    }
                }
            }
            let out = o.output.clone().unwrap_or_else(|| root().join("work/disk.img"));
            let img = if o.hpfs && !o.system {
                hpfsimg::disk(&files, "RS2HPFS", o.disk_mb)
            } else {
                image::disk(&files, "RS2DISK", o.disk_mb, o.fat32.then_some(fat::FatType::Fat32))
            };
            std::fs::write(&out, img).unwrap();
            println!("wrote {}", out.display());
            true
        }
        "userland" => {
            // userland [PACKAGE...]: the 32-bit programs (LX, work/userland);
            // with no names userland-std's too.
            let only = &args[1..1 + words];
            build_userland32(only).is_some() && (!only.is_empty() || build_userland_std().is_some())
        }
        // The 64-bit programs (work/userland/64).
        "userland64" => build_userland_std64().is_some() && build_userland64().is_some(),
        // What a build downloads (work/cache, work/firmware), only that.
        "fetch" => {
            firmware();
            four_os2(true).is_some()
        }
        // devdisk DIR -o ISO: the developer disk (docs/DEVDISK.md), which
        // userland64/devdisk/build.sh has put into DIR, with its installers.
        "devdisk" => match &args[1..1 + words] {
            [dir] => devdisk(&o, Path::new(dir)),
            _ => {
                eprintln!("usage: cargo xtask devdisk DIR -o ISO (userland64/devdisk/build.sh runs it)");
                false
            }
        },
        // sign FILE...: append (or replace) the module signature trailer.
        "sign" => {
            let files = &args[1..1 + words];
            if files.is_empty() {
                eprintln!("usage: cargo xtask sign FILE.KMD...");
                return ExitCode::FAILURE;
            }
            files.iter().all(|f| sign_kmd(Path::new(f)))
        }
        "diskget" => {
            // diskget IMAGE PATH... -o DIR: files of an HPFS disk image
            // (as `disk --hpfs` makes), by their names into DIR;
            // PATH\* is a directory's files.
            let names = &args[1..1 + words];
            let dir = o.output.clone().unwrap_or_else(|| ".".into());
            std::fs::create_dir_all(&dir).unwrap();
            let Some((img, paths)) = names.split_first() else {
                eprintln!("usage: cargo xtask diskget IMAGE PATH... -o DIR");
                return ExitCode::FAILURE;
            };
            for p in paths {
                if let Some(d) = p.strip_suffix("\\*") {
                    for (n, data) in hpfsimg::get_all(Path::new(img), d).unwrap_or_default() {
                        std::fs::write(dir.join(n), data).unwrap();
                    }
                    continue;
                }
                match hpfsimg::get(Path::new(img), p) {
                    Some(d) => std::fs::write(dir.join(p.rsplit(['\\', '/']).next().unwrap()), d).unwrap(),
                    None => {
                        eprintln!("{p}: not in {img}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            true
        }
        _ => {
            eprintln!("unknown command {cmd}");
            false
        }
    };
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn cargo_build(package: &str, target: &str, release: bool) -> Option<PathBuf> {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
    let profile = if release { "release" } else { "checked" };
    c.current_dir(root()).args(["build", "-p", package, "--target", target, "--profile", profile]);
    if package == "rs2-kernel" || package == "rs2-boot" {
        // The key the kernel checks module signatures with, and the loader
        // under Secure Boot everything it loads.
        let (_, public) = signing_key()?;
        c.env("RS2_MODULE_KEY", hex(&public));
    }
    if !c.status().ok()?.success() {
        return None;
    }
    Some(root().join("target").join(target).join(profile))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(from, to).unwrap_or_else(|e| panic!("copy {} -> {}: {e}", from.display(), to.display()));
}

/// Build everything and lay out the EFI system partition tree.
/// The boot loader's room for the kernel command line (crates/bootinfo
/// CMDLINE_MAX).
const CMDLINE_MAX: usize = 1024;

/// `--built`: the tree of the last build, with this run's command line.
fn built(o: &Opts) -> Option<PathBuf> {
    // (RS2_BUILT: the run directory of another build.)
    let built = std::env::var_os("RS2_BUILT").filter(|d| !d.is_empty()).map_or_else(|| root().join("work"), PathBuf::from);
    let from = built.join("esp");
    if !from.join("RS2/KERNEL").exists() {
        eprintln!("--built: nothing in {} (cargo xtask build)", from.display());
        return None;
    }
    let esp = run_dir().join("esp");
    if run_dir() != built {
        let _ = std::fs::remove_dir_all(&esp);
        std::fs::create_dir_all(run_dir()).unwrap();
        // Copy on write where the file system can (APFS).
        let flags = if cfg!(target_os = "macos") { "-Rc" } else { "-R" };
        if !Command::new("cp").arg(flags).arg(&from).arg(&esp).status().is_ok_and(|s| s.success()) {
            eprintln!("--built: cannot copy {}", from.display());
            return None;
        }
        let bios = built.join("biosboot.bin");
        if bios.exists() {
            copy(&bios, &bios_image());
        }
    }
    command_line(o, &esp)?;
    Some(esp)
}

fn build(o: &Opts) -> Option<PathBuf> {
    if o.built {
        return built(o);
    }
    let (boot, kernel) = match &o.prebuilt {
        Some(d) if d.join("rs2-kernel").exists() => (d.clone(), d.clone()),
        _ => (
            cargo_build("rs2-boot", "x86_64-unknown-uefi", o.release)?,
            cargo_build("rs2-kernel", "x86_64-unknown-none", o.release)?,
        ),
    };
    // The BIOS loader (boot-bios: a flat image), beside the ESP tree:
    // the live disc and the installer take it from there.
    let bios = match &o.prebuilt {
        Some(d) => Some(d.join("rs2-bootbios")).filter(|p| p.exists()),
        None => Some(cargo_build("rs2-bootbios", "x86_64-unknown-none", o.release)?.join("rs2-bootbios")),
    };
    let _ = std::fs::remove_file(bios_image());
    if let Some(b) = &bios {
        copy(b, &bios_image());
    }
    let esp = run_dir().join("esp");
    let _ = std::fs::remove_dir_all(&esp);
    copy(&boot.join("rs2-boot.efi"), &esp.join("EFI/BOOT/BOOTX64.EFI"));
    copy(&kernel.join("rs2-kernel"), &esp.join("RS2/KERNEL"));
    strip(&esp.join("RS2/KERNEL"));
    // Loadable kernel modules: boot modules, loaded before the drivers.
    for kmd in build_modules(o.dist)? {
        let to = esp.join("RS2/MODULES").join(kmd.file_name().unwrap());
        copy(&kmd, &to);
        strip(&to);
        if !sign_kmd(&to) {
            return None;
        }
    }
    command_line(o, &esp)?;
    // Drive C: as a FAT image built from work/modules.txt (development)
    // or dist/manifest.txt (distribution: rs2's own files only).
    if let Some(files) = boot_volume(o, &esp) {
        let img = image::build(&files?, "RS2", 16, None);
        let out = esp.join("RS2/MODULES/C.IMG");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        std::fs::write(&out, img).unwrap();
    }
    Some(esp)
}

/// The kernel's command line, \RS2\CMDLINE: work/cmdline.txt with the
/// program of `--init` / `--desktop` and the words of `--cmdline`.
fn command_line(o: &Opts, esp: &Path) -> Option<()> {
    let cmdline = root().join("work/cmdline.txt");
    if o.init.is_some() || (o.desktop && !o.dist) {
        // (work/cmdline.txt is not the distributable system's.)
        let old = if o.dist { String::new() } else { std::fs::read_to_string(&cmdline).unwrap_or_default() };
        let mut words: Vec<&str> = old.split_whitespace().filter(|w| !w.starts_with("init=")).collect();
        // The kernel takes the arguments after " -- " for init=.
        if let Some(i) = words.iter().position(|&w| w == "--") {
            words.truncate(i);
        }
        let init = match &o.init {
            Some(i) => match i.split_once(' ') {
                Some((prog, args)) => format!("init={prog} -- {args}"),
                None => format!("init={i}"),
            },
            None => "init=OS2\\PMSHELL.EXE".into(),
        };
        words.push(&init);
        let line = words.join(" ");
        // The boot loader keeps CMDLINE_MAX - 1 bytes (and may add a word
        // for a key held at boot): a longer line would lose its tail.
        if line.len() > CMDLINE_MAX - 32 {
            eprintln!("kernel command line is {} bytes, more than {}: shorten --init", line.len(), CMDLINE_MAX - 32);
            return None;
        }
        std::fs::create_dir_all(esp.join("RS2")).unwrap();
        std::fs::write(esp.join("RS2/CMDLINE"), line).unwrap();
    } else if cmdline.exists() && !o.dist {
        copy(&cmdline, &esp.join("RS2/CMDLINE"));
    }
    if !o.cmdline_extra.is_empty() {
        let f = esp.join("RS2/CMDLINE");
        let mut line = std::fs::read_to_string(&f).unwrap_or_default().trim_end().to_string();
        // Words go before " -- " (the init program's arguments), except
        // those after a "--" of their own, which are init's arguments.
        let mut args = false;
        for w in &o.cmdline_extra {
            args |= w == "--";
            match line.find(" -- ").filter(|_| !args) {
                Some(i) => line.insert_str(i, &format!(" {w}")),
                None => {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(w);
                }
            }
        }
        std::fs::create_dir_all(esp.join("RS2")).unwrap();
        std::fs::write(f, line).unwrap();
    }
    Some(())
}

/// Build the loadable kernel modules (docs/MODULES.md): every crate under
/// `modules/` with `[package.metadata.rs2] kmd = "NAME"`, as a static
/// library of position-independent code for the kernel's target, linked
/// by rust-lld into a shared object `target/modules/NAME.KMD` (unstripped,
/// for the debugger). Modules marked `test = true` are left out of
/// distribution builds. Returns the files.
fn build_modules(dist: bool) -> Option<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(root().join("modules")) {
        Ok(d) => d.flatten().map(|e| e.path()).filter(|p| p.join("Cargo.toml").exists()).collect(),
        Err(_) => return Some(Vec::new()),
    };
    dirs.sort();
    let out = root().join("target/modules");
    std::fs::create_dir_all(&out).unwrap();
    // The module exports its descriptor and nothing else.
    let ver = out.join("kmd.ver");
    std::fs::write(&ver, "{ global: rs2_module; local: *; };\n").unwrap();
    let lld = host_tool("rust-lld");
    let mut files = Vec::new();
    for d in dirs {
        let toml = std::fs::read_to_string(d.join("Cargo.toml")).unwrap_or_default();
        let value = |key: &str| {
            toml.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
            })
        };
        let (Some(name), Some(kmd)) = (value("name"), value("kmd")) else {
            eprintln!("{}: no name or [package.metadata.rs2] kmd", d.display());
            return None;
        };
        if dist && value("test").as_deref() == Some("true") {
            continue;
        }
        let mut c = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        c.current_dir(&d)
            .args(["build", "--release", "--target", "x86_64-unknown-none"])
            .env("CARGO_TARGET_DIR", &out)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            // Overrides the kernel's code-model=kernel, relocation-model=static.
            .env("RUSTFLAGS", "-C relocation-model=pic -C force-frame-pointers=yes");
        if !c.status().ok()?.success() {
            return None;
        }
        let lib = out.join("x86_64-unknown-none/release").join(format!("lib{}.a", name.replace('-', "_")));
        let file = out.join(format!("{}.KMD", kmd.to_ascii_uppercase()));
        let ok = Command::new(&lld)
            .args(["-flavor", "gnu", "-shared", "--gc-sections", "-z", "max-page-size=4096", "-z", "now", "-z", "text"])
            .args(["--hash-style=both", "-u", "rs2_module", "--version-script"])
            .arg(&ver)
            .arg(&lib)
            .arg("-o")
            .arg(&file)
            .status()
            .ok()?
            .success();
        if !ok {
            eprintln!("{}: linking {} failed", d.display(), file.display());
            return None;
        }
        // Signed unstripped too, for loading it from a disk in tests.
        if !sign_kmd(&file) {
            return None;
        }
        files.push(file);
    }
    Some(files)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The module signing key (seed, public key): from the file
/// `RS2_MODULE_SIGNING_KEY` names or `work/keys/module-signing.key`
/// (64 hex digits), made from /dev/urandom when that does not exist yet.
fn signing_key() -> Option<([u8; 32], [u8; 32])> {
    let path = std::env::var_os("RS2_MODULE_SIGNING_KEY").map(PathBuf::from).unwrap_or_else(|| root().join("work/keys/module-signing.key"));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            let mut seed = [0u8; 32];
            if std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut seed)).is_err() {
                eprintln!("cannot read /dev/urandom for a module signing key");
                return None;
            }
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, hex(&seed) + "\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            let public = rs2crypto::ed25519::public_key(&seed);
            let _ = std::fs::write(path.with_extension("pub"), hex(&public) + "\n");
            eprintln!("made a module signing key: {}", path.display());
            hex(&seed)
        }
    };
    let t = text.trim();
    let seed: Option<[u8; 32]> = (t.len() == 64)
        .then(|| (0..32).map(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>())
        .flatten()
        .and_then(|v| v.try_into().ok());
    let Some(seed) = seed else {
        eprintln!("{}: not a module signing key (64 hex digits)", path.display());
        return None;
    };
    Some((seed, rs2crypto::ed25519::public_key(&seed)))
}

/// Sign the module `file`: (re)place its signature trailer.
fn sign_kmd(file: &Path) -> bool {
    use rs2_ddk::signing;
    let Some((seed, public)) = signing_key() else { return false };
    let Ok(mut data) = std::fs::read(file) else {
        eprintln!("{}: cannot read", file.display());
        return false;
    };
    if let Some(s) = signing::split(&data) {
        let n = s.body.len();
        data.truncate(n);
    }
    let sig = rs2crypto::ed25519::sign(&seed, &data);
    let t = signing::trailer(data.len(), &sig, &rs2crypto::ed25519::fingerprint(&public));
    data.extend_from_slice(&t);
    std::fs::write(file, data).is_ok()
}

/// A tool from the Rust toolchain's own bin directory (rust-lld,
/// rust-objcopy).
fn host_tool(name: &str) -> PathBuf {
    let host = Command::new("rustc").args(["-vV"]).output().ok().map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("host: ").map(str::to_string))
            .unwrap_or_default()
    });
    sysroot().join("lib/rustlib").join(host.unwrap_or_default()).join("bin").join(name)
}

/// Where `build` leaves the BIOS loader image (none from a --prebuilt
/// directory without one).
fn bios_image() -> PathBuf {
    run_dir().join("biosboot.bin")
}

/// The files of the boot volume (C.IMG, and an installed system's drive
/// for `disk --system`): rs2's user programs, the interface repositories,
/// the files work/modules.txt (development) or dist/manifest.txt (`--dist`)
/// lists, and the rest. None when that list does not exist; Some(None)
/// when a part failed to build.
fn boot_volume(o: &Opts, esp: &Path) -> Option<Option<image::FileList>> {
    let list = if o.dist { root().join("dist/manifest.txt") } else { root().join("work/modules.txt") };
    let text = std::fs::read_to_string(&list).ok()?;
    // rs2 user programs (Rust, i686) converted to LX.
    let Some(userland) = build_userland() else { return Some(None) };
    // rs2's interface repositories (first, so that a modules.txt line
    // can put another in its place).
    let mut files = interface_repositories();
    // The TCP/IP files (\MPTN\ETC: HOSTS, SERVICES...) a development
    // volume takes from dist/manifest.txt too: Windows installers add
    // to SERVICES (InterBase 6.5's gds_db) and fail when it is missing.
    if !o.dist {
        let dist = std::fs::read_to_string(root().join("dist/manifest.txt")).unwrap_or_default();
        let etc: String = dist.lines().filter(|l| l.split_once("->").is_some_and(|(_, d)| d.trim().to_ascii_uppercase().starts_with("MPTN\\ETC\\"))).map(|l| format!("{l}\n")).collect();
        files.extend(image::manifest(&root(), &etc));
    }
    files.extend(image::manifest(&root(), &text));
    files.extend(userland);
    files.extend(win16_tests());
    files.extend(win32_tests());
    let Some(win64) = build_win64() else { return Some(None) };
    files.extend(win64);
    let Some(four) = four_os2(o.dist) else { return Some(None) };
    files.extend(four);
    // Programs built elsewhere (on rs2) instead of these.
    if let Some(d) = &o.prebuilt {
        for (src, dest) in &mut files {
            let p = d.join("userland").join(dest.rsplit('\\').next().unwrap());
            let long = src.starts_with(root().join("work/userland/64"));
            let p = if long { d.join("userland64").join(dest.rsplit('\\').next().unwrap()) } else { p };
            let ours = src.starts_with(root().join("work/userland"));
            if ours && p.exists() {
                *src = p;
            }
        }
    }
    files.extend(firmware());
    ssh_access(&mut files);
    if !o.dist {
        files.extend(dos_tests());
    }
    // Selective Install's list of optional components, with their sizes.
    let comp = root().join("target/RS2COMP.LST");
    std::fs::write(&comp, components_list(&files)).unwrap();
    files.push((comp, "OS2\\INSTALL\\RS2COMP.LST".to_string()));
    // The version the installer shows (and an update compares).
    let version = root().join("target/rs2-version.txt");
    std::fs::write(&version, version_text()).unwrap();
    files.push((version, "RS2\\VERSION".to_string()));
    // Boot files for the installer.
    files.push((esp.join("EFI/BOOT/BOOTX64.EFI"), "RS2\\BOOT\\BOOTX64.EFI".to_string()));
    files.push((esp.join("RS2/KERNEL"), "RS2\\BOOT\\KERNEL".to_string()));
    if bios_image().exists() {
        files.push((bios_image(), "RS2\\BOOT\\BIOSBOOT.BIN".to_string()));
    }
    // Loadable kernel modules, which the installer puts in the installed
    // system's \RS2\MODULES (build_modules staged them in the ESP).
    if let Ok(dir) = std::fs::read_dir(esp.join("RS2/MODULES")) {
        let mut kmds: Vec<PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("kmd"))).collect();
        kmds.sort();
        for k in kmds {
            let name = k.file_name().unwrap().to_string_lossy().to_ascii_uppercase();
            files.push((k, format!("RS2\\BOOT\\MODULES\\{name}")));
        }
    }
    Some(Some(files))
}

/// dist/components.txt as `OS2\INSTALL\RS2COMP.LST` (Selective Install and
/// Selective Uninstall): comments dropped, each FILE line given the file's
/// size, files the volume does not have left out (and parts with no files
/// left, and features with no parts).
fn components_list(files: &[(PathBuf, String)]) -> String {
    let text = std::fs::read_to_string(root().join("dist/components.txt")).expect("dist/components.txt");
    let sizes: std::collections::HashMap<String, u64> =
        files.iter().filter_map(|(src, dest)| std::fs::metadata(src).ok().map(|m| (dest.to_ascii_uppercase(), m.len()))).collect();
    // (feature, [(item, lines)])
    let mut features: Vec<(String, Vec<(String, Vec<String>)>)> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (kw, rest) = line.split_once(' ').unwrap_or((line, ""));
        match kw {
            "FEATURE" => features.push((rest.to_string(), Vec::new())),
            "ITEM" => features.last_mut().expect("ITEM before FEATURE").1.push((rest.to_string(), Vec::new())),
            "FILE" => {
                let item = features.last_mut().and_then(|f| f.1.last_mut()).expect("FILE before ITEM");
                match sizes.get(&rest.to_ascii_uppercase()) {
                    Some(n) => item.1.push(format!("FILE {rest} {n}")),
                    None => eprintln!("components.txt: {rest} is not on the boot volume"),
                }
            }
            "OBJECT" => features.last_mut().and_then(|f| f.1.last_mut()).expect("OBJECT before ITEM").1.push(line.to_string()),
            _ => panic!("components.txt: {line}"),
        }
    }
    let mut out = String::new();
    for (f, items) in features {
        let items: Vec<_> = items.into_iter().filter(|(_, l)| l.iter().any(|l| l.starts_with("FILE "))).collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("FEATURE {f}\r\n"));
        for (i, lines) in items {
            out.push_str(&format!("ITEM {i}\r\n"));
            for l in lines {
                out.push_str(&l);
                out.push_str("\r\n");
            }
        }
    }
    out
}

/// rs2's interface repositories (`\OS2\ETC\SOM.IR`, `WPSH.IR`, ...),
/// written into target/ from userland/somir/*-ir.txt: the files and their
/// paths on the boot volume.
fn interface_repositories() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    for (txt, name) in somir::REPOSITORIES {
        let ir = root().join("target").join(name);
        let src = std::fs::read_to_string(root().join("userland/somir").join(txt)).expect(txt);
        std::fs::write(&ir, somir::build(&src)).unwrap();
        files.push((ir, format!("OS2\\ETC\\{name}")));
    }
    files
}

/// `rs2 COMMIT[+] built YYYY-MM-DD`: the commit the build is from ("+" when
/// the checkout had changes) and the build date (UTC).
fn version_text() -> String {
    let git = |args: &[&str]| {
        Command::new("git").args(args).current_dir(root()).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let commit = git(&["rev-parse", "--short", "HEAD"])
        // The developer disk's sources have no history, but this.
        .or_else(|| std::fs::read_to_string(root().join(".rs2-commit")).ok().map(|s| s.trim().to_string()))
        .unwrap_or_else(|| "unknown".into());
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    let days = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) / 86400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    // A release's ISO says which it is, for RS2UPD to compare (the release
    // workflow gives the tag, `refs/tags/v0.0.8`).
    let release = std::env::var("RS2_RELEASE").ok().map(|t| t.trim().trim_start_matches("refs/tags/").to_string()).filter(|t| !t.is_empty());
    let commit = release.map_or(commit.clone(), |t| format!("{t} {commit}"));
    format!("rs2 {commit}{} built {y:04}-{m:02}-{d:02}\r\n", if dirty { "+" } else { "" })
}

/// Programs in userland/ to package, with their LX names.
const USER_PROGRAMS: &[(&str, &str)] =
    &[
        ("apitest", "RS2\\APITEST.EXE"),
        ("stress", "RS2\\STRESS.EXE"),
        ("nettest", "RS2\\NETTEST.EXE"),
        ("gpitest", "RS2\\GPITEST.EXE"),
        ("pgltest", "RS2\\PGLTEST.EXE"),
        ("ctltest", "RS2\\CTLTEST.EXE"),
        ("nbtest", "RS2\\NBTEST.EXE"),
        ("shelltest", "RS2\\SHELLTST.EXE"),
        ("initest", "RS2\\INITEST.EXE"),
        ("somtest", "RS2\\SOMTEST.EXE"),
        ("odtest", "RS2\\ODTEST.EXE"),
        ("odshell", "OS2\\ODSHELL.EXE"),
        ("wpstest", "RS2\\WPSTEST.EXE"),
        ("wpshell", "RS2\\WPSHELL.EXE"),
        ("audtest", "RS2\\AUDTEST.EXE"),
        ("netcli", "RS2\\NETCLI.EXE"),
        ("desktest", "RS2\\DESKTEST.EXE"),
        ("testdll", "RS2\\TESTDLL.DLL"),
        ("pmxtest", "RS2\\PMXTEST.EXE"),
        ("prntest", "RS2\\PRNTEST.EXE"),
        ("pmxhook", "RS2\\PMXHOOK.DLL"),
        ("cmd", "OS2\\CMD.EXE"),
        ("vdm", "OS2\\MDOS\\VDM.EXE"),
        ("more", "OS2\\MORE.EXE"),
        ("find", "OS2\\FIND.EXE"),
        ("sort", "OS2\\SORT.EXE"),
        ("attrib", "OS2\\ATTRIB.EXE"),
        ("tree", "OS2\\TREE.EXE"),
        ("xcopy", "OS2\\XCOPY.EXE"),
        ("sysdlls", "OS2\\SYSDLLS.EXE"),
        ("install", "OS2\\INSTALL.EXE"),
        ("pminstal", "OS2\\PMINSTAL.EXE"),
        ("apply", "RS2\\BOOT\\APPLY.EXE"),
        ("display", "OS2\\DISPLAY.EXE"),
        ("calibrat", "OS2\\CALIBRAT.EXE"),
        // Selective Install and Selective Uninstall: one program, two names.
        ("selinst", "OS2\\INSTALL\\INSTALL.EXE"),
        ("selinst", "OS2\\INSTALL\\UNINSTAL.EXE"),
        ("pmwin", "OS2\\DLL\\PMWIN.DLL"),
        ("pmgpi", "OS2\\DLL\\PMGPI.DLL"),
        ("pmsrv", "OS2\\PMSRV.EXE"),
        ("pmhang", "RS2\\PMHANG.EXE"),
        ("pmbusy", "RS2\\PMBUSY.EXE"),
        ("pmslow", "RS2\\PMSLOW.EXE"),
        ("pmbench", "RS2\\PMBENCH.EXE"),
        ("pmviowin", "OS2\\PMVIOWIN.EXE"),
        ("rs2shell", "OS2\\RS2SHELL.EXE"),
        ("pmshell", "OS2\\PMSHELL.EXE"),
        ("rescue", "OS2\\RESCUE.EXE"),
        ("e", "OS2\\E.EXE"),
        ("pmctls", "OS2\\DLL\\PMCTLS.DLL"),
        ("helpmgr", "OS2\\DLL\\HELPMGR.DLL"),
        ("view", "OS2\\VIEW.EXE"),
        ("winhelp", "OS2\\WINHELP.EXE"),
        ("appinst", "OS2\\APPINST.EXE"),
        ("bonuspak", "OS2\\BONUSPAK.EXE"),
        ("hmtest", "RS2\\HMTEST.EXE"),
        ("mmiotest", "RS2\\MMIOTEST.EXE"),
        ("label", "OS2\\LABEL.EXE"),
        ("chkdsk", "OS2\\CHKDSK.EXE"),
        // IBM's name: PMCHKDSK runs `CHKDSK.COM drive /P`.
        ("chkdsk", "OS2\\CHKDSK.COM"),
        ("format", "OS2\\FORMAT.EXE"),
        // IBM's name: PMFORMAT runs `FORMAT.COM d: /P ...`.
        ("format", "OS2\\FORMAT.COM"),
        ("mode", "OS2\\MODE.EXE"),
        ("help", "OS2\\HELP.EXE"),
        ("keyb", "OS2\\KEYB.EXE"),
        ("comp", "OS2\\COMP.EXE"),
        ("ansi", "OS2\\ANSI.EXE"),
        ("eject", "OS2\\EJECT.EXE"),
        ("mount", "OS2\\MOUNT.EXE"),
        ("bldlevel", "OS2\\BLDLEVEL.EXE"),
        ("syslevel", "OS2\\SYSLEVEL.EXE"),
        ("patch", "OS2\\PATCH.EXE"),
        ("setboot", "OS2\\SETBOOT.EXE"),
        ("cache", "OS2\\CACHE.EXE"),
        ("replace", "OS2\\REPLACE.EXE"),
        ("backup", "OS2\\BACKUP.EXE"),
        ("restore", "OS2\\RESTORE.EXE"),
        ("rc", "OS2\\RC.EXE"),
        ("pstat", "OS2\\PSTAT.EXE"),
        ("rmview", "OS2\\RMVIEW.EXE"),
        ("eautil", "OS2\\EAUTIL.EXE"),
        ("utiltest", "RS2\\UTILTEST.EXE"),
        ("cachetest", "RS2\\CACHETST.EXE"),
        ("lvm", "OS2\\LVM.EXE"),
        ("diskcopy", "OS2\\DISKCOPY.EXE"),
        ("diskcomp", "OS2\\DISKCOMP.EXE"),
        ("print", "OS2\\PRINT.EXE"),
        ("recover", "OS2\\RECOVER.EXE"),
        ("undelete", "OS2\\UNDELETE.EXE"),
        // FDISK was replaced by LVM in Warp 4.5; the old name runs it.
        ("lvm", "OS2\\FDISK.EXE"),
        ("unpack", "OS2\\UNPACK.EXE"),
        ("unpack", "OS2\\UNPACK2.EXE"),
        ("pack", "OS2\\PACK.EXE"),
        ("pack", "OS2\\PACK2.EXE"),
        // The OMF linkers (crates/omflink).
        ("link", "OS2\\LINK.EXE"),
        ("link386", "OS2\\LINK386.EXE"),
        // IBM's HELP.CMD hands message numbers to HELPMSG.
        ("help", "OS2\\HELPMSG.EXE"),
        ("ping", "OS2\\PING.EXE"),
        ("ifconfig", "OS2\\IFCONFIG.EXE"),
        ("netstat", "OS2\\NETSTAT.EXE"),
        ("route", "OS2\\ROUTE.EXE"),
        ("arp", "OS2\\ARP.EXE"),
        ("hostname", "OS2\\HOSTNAME.EXE"),
        ("kmod", "OS2\\KMOD.EXE"),
        ("powercfg", "OS2\\POWERCFG.EXE"),
        ("timezone", "OS2\\TIMEZONE.EXE"),
        ("reg", "OS2\\REG.EXE"),
        ("host", "OS2\\HOST.EXE"),
        ("ftp", "OS2\\FTP.EXE"),
        ("ftpd", "OS2\\FTPD.EXE"),
        ("telnet", "OS2\\TELNET.EXE"),
        ("telnetd", "OS2\\TELNETD.EXE"),
        ("lpr", "OS2\\LPR.EXE"),
        ("lpq", "OS2\\LPQ.EXE"),
        ("lprm", "OS2\\LPRM.EXE"),
        ("finger", "OS2\\FINGER.EXE"),
        ("pkgsetup", "OS2\\PKGSETUP.EXE"),
        ("tftp", "OS2\\TFTP.EXE"),
        ("tftpd", "OS2\\TFTPD.EXE"),
        ("rexec", "OS2\\REXEC.EXE"),
        ("rsh", "OS2\\RSH.EXE"),
        ("lpd", "OS2\\LPD.EXE"),
        ("rexecd", "OS2\\REXECD.EXE"),
        ("rshd", "OS2\\RSHD.EXE"),
        ("talk", "OS2\\TALK.EXE"),
        ("talkd", "OS2\\TALKD.EXE"),
        ("tcpcfg2", "OS2\\TCPCFG2.EXE"),
        ("wifi", "OS2\\WIFI.EXE"),
        ("wifipm", "OS2\\WIFIPM.EXE"),
        // System Setup's Device Drivers (docs/DRIVER-PROCESSES.md).
        ("drvsetup", "OS2\\DRVSETUP.EXE"),
        // System Setup's Update rs2, RS2UPD's window (docs/UPDATE.md).
        ("pmupd", "OS2\\PMUPD.EXE"),
        ("keychain", "OS2\\KEYCHAIN.EXE"),
        ("net", "OS2\\NET.EXE"),
        ("smbsrv", "OS2\\SMBSRV.EXE"),
        ("lantest", "RS2\\LANTEST.EXE"),
        ("netapi32", "OS2\\DLL\\NETAPI32.DLL"),
        ("netapi", "OS2\\DLL\\NETAPI.DLL"),
        ("tcpip32", "OS2\\DLL\\TCPIP32.DLL"),
        ("tnls32", "OS2\\DLL\\TNLS32.DLL"),
        ("pmshapi", "OS2\\DLL\\PMSHAPI.DLL"),
        ("so32dll", "OS2\\DLL\\SO32DLL.DLL"),
        ("tcp32dll", "OS2\\DLL\\TCP32DLL.DLL"),
        ("tcpipdll", "OS2\\DLL\\TCPIPDLL.DLL"),
        ("tnls16", "OS2\\DLL\\TNLS16.DLL"),
        ("pmdrag", "OS2\\DLL\\PMDRAG.DLL"),
        ("pmmerge", "OS2\\DLL\\PMMERGE.DLL"),
        // OS/2's OpenGL (docs/GPU.md, "PGL"): stubs into OGL64.DLL.
        ("opengl", "OS2\\DLL\\OPENGL.DLL"),
        ("registry", "OS2\\DLL\\REGISTRY.DLL"),
        ("pmwinx", "OS2\\DLL\\PMWINX.DLL"),
        // The Win32 layer (docs/WIN32.md).
        ("w32ntdll", "OS2\\DLL\\W32NTDLL.DLL"),
        ("w32kern", "OS2\\DLL\\W32KERN.DLL"),
        ("w32user", "OS2\\DLL\\W32USER.DLL"),
        ("w32crt", "OS2\\DLL\\W32CRT.DLL"),
        ("w32adv", "OS2\\DLL\\W32ADV.DLL"),
        ("w32stub", "OS2\\DLL\\W32STUB.DLL"),
        ("w32ole", "OS2\\DLL\\W32OLE.DLL"),
        ("w32cctl", "OS2\\DLL\\W32CCTL.DLL"),
        ("w32sock", "OS2\\DLL\\W32SOCK.DLL"),
        ("w32shell", "OS2\\DLL\\W32SHELL.DLL"),
        // SHLWAPI: the path and string helpers.
        ("w32shlw", "OS2\\DLL\\W32SHLW.DLL"),
        // HLINK: hyperlink objects and browse contexts.
        ("w32hlink", "OS2\\DLL\\W32HLINK.DLL"),
        // WINMM: sound, MCI and timers; WIN16's MMSYSTEM and WAVEMIX too.
        ("w32mm", "OS2\\DLL\\W32MM.DLL"),
        // WINDOWSCODECS: the Windows Imaging Component.
        ("w32wic", "OS2\\DLL\\W32WIC.DLL"),
        // DWRITE: DirectWrite.
        ("w32dwrt", "OS2\\DLL\\W32DWRT.DLL"),
        ("w32gdip", "OS2\\DLL\\W32GDIP.DLL"),
        // ODBC32 and ODBCCP32: the ODBC driver manager and installer.
        ("w32odbc", "OS2\\DLL\\W32ODBC.DLL"),
        ("w32odbcp", "OS2\\DLL\\W32ODBCP.DLL"),
        // RICHED32 and RICHED20: the rich edit control.
        ("w32rich", "OS2\\DLL\\W32RICH.DLL"),
        // MSXML: the XML DOM and XMLHTTP.
        ("w32xml", "OS2\\DLL\\W32XML.DLL"),
        // SHDOCVW and IEFRAME: the WebBrowser control (its page is WEB.EXE's).
        ("w32ie", "OS2\\DLL\\W32IE.DLL"),
        // AVICAP32, QUARTZ, DEVENUM, QCAP and QEDIT: webcams.
        ("w32cap", "OS2\\DLL\\W32CAP.DLL"),
        ("w32msi", "OS2\\DLL\\W32MSI.DLL"),
        // CABINET: FDI, taking files out of cabinets.
        ("w32cab", "OS2\\DLL\\W32CAB.DLL"),
        // OPENGL32 and GLU32 (docs/GPU.md, "OPENGL32"): stubs into OGL64.DLL.
        ("w32gl", "OS2\\DLL\\W32GL.DLL"),
        ("pmbidi", "OS2\\DLL\\PMBIDI.DLL"),
        ("pmddeml", "OS2\\DLL\\PMDDEML.DLL"),
        ("pmviop", "OS2\\DLL\\PMVIOP.DLL"),
        ("pmpic", "OS2\\DLL\\PMPIC.DLL"),
        ("pmgre", "OS2\\DLL\\PMGRE.DLL"),
        ("thailib", "OS2\\DLL\\THAILIB.DLL"),
        ("pmwp", "OS2\\DLL\\PMWP.DLL"),
        ("wpconfig", "OS2\\DLL\\WPCONFIG.DLL"),
        ("wincfg", "OS2\\DLL\\WINCFG.DLL"),
        ("rminfo", "OS2\\DLL\\RMINFO.DLL"),
        ("pnp", "OS2\\DLL\\PNP.DLL"),
        ("nampipes", "OS2\\DLL\\NAMPIPES.DLL"),
        ("rexx", "OS2\\DLL\\REXX.DLL"),
        ("rexxapi", "OS2\\DLL\\REXXAPI.DLL"),
        ("rexxutil", "OS2\\DLL\\REXXUTIL.DLL"),
        ("rexxinit", "OS2\\DLL\\REXXINIT.DLL"),
        ("rxsock", "OS2\\DLL\\RXSOCK.DLL"),
        // Object REXX (docs/REXX.md): SWITCHRX.CMD makes these REXX.DLL and
        // REXXUTIL.DLL (and REXXSOM, REXXWPS).
        ("orexx", "OS2\\DLL\\OREXX.DLL"),
        ("rexxutil", "OS2\\DLL\\OREXUTIL.DLL"),
        ("rexxsom", "OS2\\DLL\\OREXXSOM.DLL"),
        ("rexxwps", "OS2\\DLL\\OREXXWPS.DLL"),
        ("libuni", "OS2\\DLL\\LIBUNI.DLL"),
        ("uconv", "OS2\\DLL\\UCONV.DLL"),
        ("mmio", "OS2\\DLL\\MMIO.DLL"),
        ("mdm", "OS2\\DLL\\MDM.DLL"),
        ("mciapi", "OS2\\DLL\\MCIAPI.DLL"),
        ("mmioproc", "OS2\\DLL\\MMIOPROC.DLL"),
        ("mppm", "MMOS2\\MPPM.EXE"),
        ("wepm", "MMOS2\\WEPM.EXE"),
        ("cdpm", "MMOS2\\CDPM.EXE"),
        ("mmvolume", "MMOS2\\MMVOLUME.EXE"),
        ("stpm", "MMOS2\\STPM.EXE"),
        ("pmspl", "OS2\\DLL\\PMSPL.DLL"),
        ("pmspool", "OS2\\PMSPOOL.EXE"),
        ("pmprint", "OS2\\DLL\\PMPRINT.QPR"),
        ("som", "OS2\\DLL\\SOM.DLL"),
        ("somtc", "OS2\\DLL\\SOMTC.DLL"),
        ("somu", "OS2\\DLL\\SOMU.DLL"),
        ("somir", "OS2\\DLL\\SOMIR.DLL"),
        ("somd", "OS2\\DLL\\SOMD.DLL"),
        ("somuc", "OS2\\DLL\\SOMUC.DLL"),
        ("opendoc", "OS2\\DLL\\OPENDOC.DLL"),
        ("win16", "OS2\\DLL\\WIN16.DLL"),
        // rs2's own PM applets (userland/pmkit is what they share).
        ("clipos2", "OS2\\CLIPOS2.EXE"),
        ("mpcpumon", "OS2\\MPCPUMON.EXE"),
        ("taskmgr", "OS2\\TASKMGR.EXE"),
        // CONTAINE.EXE's window (docs/LINUX.md).
        ("pmcont", "OS2\\PMCONT.EXE"),
        // The guest agent (docs/AGENT.md): the clipboard shared with the
        // host of a virtual machine; the shell starts it.
        ("vmagent", "OS2\\VMAGENT.EXE"),
        // The QEMU guest agent; CONFIG.SYS's RUN= starts it.
        ("qemuga", "OS2\\QEMUGA.EXE"),
        ("pmchkdsk", "OS2\\PMCHKDSK.EXE"),
        ("pmformat", "OS2\\PMFORMAT.EXE"),
        ("iconedit", "OS2\\ICONEDIT.EXE"),
        ("glocale", "OS2\\GLOCALE.EXE"),
        ("picview", "OS2\\APPS\\PICVIEW.EXE"),
        // Webcams (docs/CAMERA.md).
        ("camera", "OS2\\APPS\\CAMERA.EXE"),
        ("pmseek", "OS2\\APPS\\PMSEEK.EXE"),
        ("pkgmgr", "OS2\\APPS\\PKGMGR.EXE"),
        ("klondike", "OS2\\APPS\\KLONDIKE.EXE"),
        ("mahjongg", "OS2\\APPS\\MAHJONGG.EXE"),
        ("os2chess", "OS2\\APPS\\OS2CHESS.EXE"),
        ("rxqueue", "OS2\\RXQUEUE.EXE"),
        ("rxsubcom", "OS2\\RXSUBCOM.EXE"),
        ("rexxc", "OS2\\REXXC.EXE"),
        ("pmrexxio", "OS2\\DLL\\PMREXXIO.DLL"),
        ("pmrexx", "OS2\\PMREXX.EXE"),
    ];

/// Programs whose LX module name is not their file name: Object REXX's
/// files are the modules REXX, REXXUTIL, REXXSOM and REXXWPS (IBM's are so)
/// and become those files when SWITCHRX.CMD switches.
const LX_NAMES: &[(&str, &str)] = &[
    ("OS2\\DLL\\OREXX.DLL", "REXX"),
    ("OS2\\DLL\\OREXUTIL.DLL", "REXXUTIL"),
    ("OS2\\DLL\\OREXXSOM.DLL", "REXXSOM"),
    ("OS2\\DLL\\OREXXWPS.DLL", "REXXWPS"),
];

/// Help files compiled from IPF source in userland/, with their names.
/// Names ending in .INF are books.
const HELP_FILES: &[(&str, &str)] = &[
    ("e/E.IPF", "OS2\\HELP\\E.HLP"),
    ("hmtest/HMTEST.IPF", "OS2\\HELP\\HMTEST.HLP"),
    ("helpmgr/HMHELP.IPF", "OS2\\HELP\\HMHELP.HLP"),
    ("help/WPHELP.IPF", "OS2\\HELP\\WPHELP.HLP"),
    ("help/CMDREF.IPF", "OS2\\BOOK\\CMDREF.INF"),
    ("help/START.IPF", "OS2\\BOOK\\START.INF"),
    ("clipos2/CLIPOS2.IPF", "OS2\\HELP\\CLIPOS2.HLP"),
    ("mpcpumon/MPCPUMON.IPF", "OS2\\HELP\\MPCPUMON.HLP"),
    ("taskmgr/TASKMGR.IPF", "OS2\\HELP\\TASKMGR.HLP"),
    ("pmcont/PMCONT.IPF", "OS2\\HELP\\PMCONT.HLP"),
    ("pmchkdsk/PMCHKDSK.IPF", "OS2\\HELP\\PMCHKDSK.HLP"),
    ("pmformat/PMFORMAT.IPF", "OS2\\HELP\\PMFORMAT.HLP"),
    ("iconedit/ICONEDIT.IPF", "OS2\\HELP\\ICONEDIT.HLP"),
    ("glocale/GLOCALE.IPF", "OS2\\HELP\\GLOCALE.HLP"),
    ("picview/PICVIEW.IPF", "OS2\\HELP\\PICVIEW.HLP"),
    ("camera/CAMERA.IPF", "OS2\\HELP\\CAMERA.HLP"),
    ("pmseek/PMSEEK.IPF", "OS2\\HELP\\PMSEEK.HLP"),
    ("klondike/KLONDIKE.IPF", "OS2\\HELP\\KLONDIKE.HLP"),
    ("mahjongg/MAHJONGG.IPF", "OS2\\HELP\\MAHJONGG.HLP"),
    ("os2chess/OS2CHESS.IPF", "OS2\\HELP\\OS2CHESS.HLP"),
    ("pmrexxio/PMREXXIO.IPF", "OS2\\HELP\\PMREXXIO.HLP"),
];

/// Message files compiled from MKMSGF source in userland/msg (crates/msgf):
/// source, name on the disk, code pages, language family and sublanguage.
const MSG_FILES: &[(&str, &str, &[u16], (u16, u16))] = &[
    ("OSO001.TXT", "OS2\\SYSTEM\\OSO001.MSG", &[850, 437], (9, 1)),
    ("NET.TXT", "OS2\\SYSTEM\\NET.MSG", &[850, 437], (9, 1)),
    ("OSO001H.TXT", "OS2\\SYSTEM\\OSO001H.MSG", &[850, 437], (9, 1)),
    ("PMWP.TXT", "OS2\\SYSTEM\\PMWP.MSG", &[850], (0, 0)),
    ("REGISTRY.TXT", "OS2\\SYSTEM\\REGISTRY.MSG", &[850], (9, 1)),
    ("PMCTL.TXT", "OS2\\SYSTEM\\PMCTL.MSG", &[850], (0, 0)),
    ("SYSLEVEL.TXT", "OS2\\SYSLEVEL.MSG", &[850, 437], (0, 0)),
    ("XDF.TXT", "OS2\\XDF.MSG", &[850, 437], (0, 0)),
    ("XDFH.TXT", "OS2\\XDFH.MSG", &[850, 437], (0, 0)),
    ("JFS.TXT", "OS2\\JFS.MSG", &[850, 437], (9, 1)),
    ("JFSH.TXT", "OS2\\JFSH.MSG", &[850, 437], (9, 1)),
    ("PSERROR.TXT", "OS2\\PSERROR.MSG", &[850], (9, 1)),
    ("PSACT.TXT", "OS2\\PSACT.MSG", &[850], (9, 1)),
    ("PSCAUSE.TXT", "OS2\\PSCAUSE.MSG", &[850], (9, 1)),
    ("ULSERR01.TXT", "OS2\\SYSTEM\\ULSERR01.MSG", &[850], (0, 0)),
    ("ULSACT01.TXT", "OS2\\SYSTEM\\ULSACT01.MSG", &[850], (0, 0)),
    ("ULSCAU01.TXT", "OS2\\SYSTEM\\ULSCAU01.MSG", &[850], (0, 0)),
    ("ULSDET01.TXT", "OS2\\SYSTEM\\ULSDET01.MSG", &[850], (0, 0)),
    ("UCDFS.TXT", "OS2\\SYSTEM\\UCDFS.MSG", &[850], (0, 0)),
    ("REX.TXT", "OS2\\SYSTEM\\REX.MSG", &[437], (0, 0)),
    ("REXH.TXT", "OS2\\SYSTEM\\REXH.MSG", &[437], (0, 0)),
    // Object REXX's, REX.MSG and REXH.MSG once SWITCHRX.CMD switches.
    ("OREX.TXT", "OS2\\SYSTEM\\OREX.MSG", &[437], (0, 0)),
    ("OREXH.TXT", "OS2\\SYSTEM\\OREXH.MSG", &[437], (0, 0)),
];

/// The applets' data files in userland/, with their names.
const APP_DATA: &[(&str, &str)] = &[
    ("mahjongg/layouts/DEFAULT.MAH", "OS2\\APPS\\DEFAULT.MAH"),
    ("mahjongg/layouts/PYRAMID.MAH", "OS2\\APPS\\PYRAMID.MAH"),
    ("mahjongg/layouts/FORTRESS.MAH", "OS2\\APPS\\FORTRESS.MAH"),
    ("mahjongg/layouts/TWINPEAK.MAH", "OS2\\APPS\\TWINPEAK.MAH"),
];

/// Programs marked as PM applications (WINDOWAPI).
const PM_PROGRAMS: &[&str] = &["mppm", "wepm", "cdpm", "mmvolume", "stpm", "pmsrv", "pmhang", "pmbusy", "pmslow", "pmbench", "pmviowin", "rs2shell", "e", "view", "winhelp", "appinst", "bonuspak", "pminstal", "hmtest", "display", "calibrat", "selinst", "wpshell", "pmshell", "pmspool", "tcpcfg2", "clipos2", "mpcpumon", "taskmgr", "pmcont", "vmagent", "pmchkdsk", "pmformat", "iconedit", "glocale", "picview", "camera", "pmseek", "pkgmgr", "klondike", "mahjongg", "os2chess", "pmrexx", "odshell", "wifipm", "drvsetup", "pmupd"];

/// Build the userland workspace and convert each program to LX.
fn build_userland() -> Option<image::FileList> {
    let mut files = build_userland32(&[])?;
    let ul = root().join("userland");
    let out_dir = root().join("work/userland");
    check_dll_ranges(&ul)?;
    // rs2's COMMAND.COM for DOS sessions: the stub of crates/dos.
    let command = out_dir.join("COMMAND.COM");
    std::fs::write(&command, dos::shell::command_com()).unwrap();
    files.push((command, "OS2\\MDOS\\COMMAND.COM".to_string()));
    for (src, dest) in HELP_FILES {
        let path = ul.join(src);
        let text = std::fs::read(&path).ok()?;
        // `:artwork.` files: beside the IPF source, or made here.
        let dir = path.parent().unwrap().to_path_buf();
        let load = |name: &[u8]| -> Option<Vec<u8>> {
            let name = String::from_utf8_lossy(name).into_owned();
            if name.eq_ignore_ascii_case("HMART.MET") {
                return Some(hmtest_metafile());
            }
            std::fs::read(dir.join(&name)).ok()
        };
        let help = match ipf::compile::compile_with(&text, !dest.ends_with(".INF"), &load) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                return None;
            }
        };
        let out = out_dir.join(dest.rsplit('\\').next().unwrap());
        std::fs::write(&out, help).unwrap();
        files.push((out, dest.to_string()));
    }
    for (src, dest, cps, lang) in MSG_FILES {
        let path = ul.join("msg").join(src);
        let text = std::fs::read(&path).ok()?;
        let name = dest.rsplit('\\').next().unwrap();
        let opts = msgf::Options { code_pages: cps.to_vec(), language: *lang, dbcs: Vec::new(), name: name.to_ascii_lowercase().into_bytes() };
        let msg = match msgf::compile(&text, &opts) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                return None;
            }
        };
        let out = out_dir.join(name);
        std::fs::write(&out, msg).unwrap();
        files.push((out, dest.to_string()));
    }
    let ini = out_dir.join("MMPMMMIO.INI");
    std::fs::write(&ini, mmio_ini(&std::fs::read_to_string(ul.join("mmio/ioprocs.txt")).ok()?)).unwrap();
    files.push((ini, "MMOS2\\MMPMMMIO.INI".to_string()));
    for (src, dest) in APP_DATA {
        files.push((ul.join(src), dest.to_string()));
    }
    files.extend(build_userland_std()?);
    files.extend(build_userland_std64()?);
    files.extend(build_userland64()?);
    Some(files)
}

/// A program cargo built: rustc on rs2 adds .exe.
fn program(p: PathBuf) -> PathBuf {
    let exe = p.with_extension("exe");
    if !p.exists() && exe.exists() { exe } else { p }
}

/// What a file is, for `convert`: a small one by its contents (icons are
/// written anew by each build), a large one by its size and time.
fn file_state(p: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match std::fs::metadata(p) {
        Ok(m) if m.len() < 1 << 20 => std::fs::read(p).ok().hash(&mut h),
        Ok(m) => (m.len(), m.modified().ok()).hash(&mut h),
        Err(_) => {}
    }
    h.finish()
}

/// elf2lx, built: what it is.
fn elf2lx_state() -> Option<u64> {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
    let ok = c.current_dir(root()).args(["build", "-q", "--release", "-p", "elf2lx"]).status().ok()?.success();
    let dir = std::env::var("CARGO_TARGET_DIR").map_or(root().join("target"), |d| root().join(d));
    ok.then(|| file_state(&program(dir.join("release/elf2lx"))))
}

/// Run an elf2lx command that writes `out`, unless `out` is there from
/// the same command with the same files (noted in `out`.stamp).
fn convert(cmd: &mut Command, out: &Path, tool: u64) -> bool {
    let mut state = format!("elf2lx {tool:x}\n");
    for a in cmd.get_args() {
        let p = Path::new(a);
        let of = if p != out && p.is_file() { file_state(p) } else { 0 };
        state.push_str(&format!("{} {of:x}\n", p.display()));
    }
    let stamp = PathBuf::from(format!("{}.stamp", out.display()));
    if out.exists() && std::fs::read_to_string(&stamp).is_ok_and(|s| s == state) {
        return true;
    }
    let _ = std::fs::remove_file(&stamp);
    let ok = cmd.status().is_ok_and(|s| s.success());
    if ok {
        let _ = std::fs::write(&stamp, state);
    }
    ok
}

/// The 32-bit programs of userland/ (all, or the packages named) as LX.
fn build_userland32(only: &[String]) -> Option<image::FileList> {
    let ul = root().join("userland");
    let status = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .current_dir(&ul)
        .args(["build", "--release"])
        .args(only.iter().flat_map(|p| ["-p", p]))
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let out_dir = root().join("work/userland");
    std::fs::create_dir_all(&out_dir).unwrap();
    let tool = elf2lx_state()?;
    let mut files = Vec::new();
    for (bin, dest) in USER_PROGRAMS {
        if !only.is_empty() && !only.iter().any(|o| o == bin) {
            continue;
        }
        let elf = program(ul.join("target/i686-unknown-linux-gnu/release").join(bin));
        let name = dest.rsplit('\\').next().unwrap();
        let mut lx = out_dir.join(name);
        // Two programs of one name in different folders (OS2\INSTALL.EXE
        // and Selective Install, OS2\INSTALL\INSTALL.EXE).
        if USER_PROGRAMS.iter().find(|(_, d)| d.rsplit('\\').next() == Some(name)).is_some_and(|(_, d)| d != dest) {
            std::fs::create_dir_all(out_dir.join(bin)).unwrap();
            lx = out_dir.join(bin).join(name);
        }
        let mut cmd = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        cmd.current_dir(root()).args(["run", "-q", "--release", "-p", "elf2lx", "--"]).arg(&elf).arg(&lx);
        if PM_PROGRAMS.contains(bin) {
            cmd.arg("--pm");
        }
        // The program's icon (crates/pmwin appicons) as RT_POINTER 1.
        let stem = dest.rsplit('\\').next().unwrap().split('.').next().unwrap();
        if dest.ends_with(".EXE") {
            if let Some(ico) = pmwin::appicons::icon_file(stem) {
                let path = out_dir.join(format!("{stem}.ICO"));
                std::fs::write(&path, ico).unwrap();
                cmd.arg("--res").arg("1").arg("1").arg(&path);
            }
        }
        // Object REXX's files have the module names of the files they
        // replace when SWITCHRX.CMD makes Object REXX the system's REXX.
        if let Some((_, n)) = LX_NAMES.iter().find(|(d, _)| d == dest) {
            cmd.arg("--name").arg(n);
        }
        if dest.ends_with(".DLL") || dest.ends_with(".QPR") || dest.ends_with(".DRV") {
            let defs = ul.join(bin).join("exports.def");
            cmd.arg("--dll").arg("--exports").arg(defs);
        }
        if !convert(&mut cmd, &lx, tool) {
            return None;
        }
        files.push((lx, dest.to_string()));
        // TESTDLL again, marked as having its internal fixups removed:
        // the loader must still move it, its bases being taken by TESTDLL
        // (APITEST; IBM DLLs such as VisualAge's EMNTV50 are built so).
        if *bin == "testdll" {
            let lx = out_dir.join("TESTDLLB.DLL");
            let ok = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
                .current_dir(root())
                .args(["run", "-q", "--release", "-p", "elf2lx", "--"])
                .arg(&elf)
                .arg(&lx)
                .args(["--dll", "--fixups-removed", "--name", "TESTDLLB", "--exports"])
                .arg(ul.join(bin).join("exports.def"))
                .status()
                .ok()?
                .success();
            if !ok {
                return None;
            }
            files.push((lx, "RS2\\TESTDLLB.DLL".to_string()));
            // And marked for high memory (OBJHIGHMEM): it loads above
            // 512 MB (APITEST).
            let lx = out_dir.join("TESTDLLH.DLL");
            let ok = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
                .current_dir(root())
                .args(["run", "-q", "--release", "-p", "elf2lx", "--"])
                .arg(&elf)
                .arg(&lx)
                .args(["--dll", "--highmem", "--name", "TESTDLLH", "--exports"])
                .arg(ul.join(bin).join("exports.def"))
                .status()
                .ok()?
                .success();
            if !ok {
                return None;
            }
            files.push((lx, "RS2\\TESTDLLH.DLL".to_string()));
            // And with global initialisation and no termination routine, as
            // many DLLs of other compilers are (APITEST).
            let lx = out_dir.join("TESTDLLN.DLL");
            let ok = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
                .current_dir(root())
                .args(["run", "-q", "--release", "-p", "elf2lx", "--"])
                .arg(&elf)
                .arg(&lx)
                .args(["--dll", "--global-init", "--name", "TESTDLLN", "--exports"])
                .arg(ul.join(bin).join("exports.def"))
                .status()
                .ok()?
                .success();
            if !ok {
                return None;
            }
            files.push((lx, "RS2\\TESTDLLN.DLL".to_string()));
        }
    }
    Some(files)
}

/// 64-bit programs and DLLs in userland64/ (docs/API64.md): cargo
/// package, file on the boot volume. They are ELF64 images as linked.
const PROGRAMS64: &[(&str, &str)] = &[
    ("hello64", "RS2\\HELLO64.EXE"),
    ("fuzz64", "RS2\\FUZZ64.EXE"),
    ("pmwin", "RS2\\DLL64\\PMWIN.DLL"),
    ("pmdemo64", "RS2\\PMDEMO64.EXE"),
    // Runs a kernel module in a process of its own (docs/DRIVER-PROCESSES.md).
    ("drvhost", "RS2\\DRVHOST.EXE"),
    // The SMB client in a process of its own (docs/LAN.md).
    ("smbhost", "RS2\\SMBHOST.EXE"),
];

/// 64-bit programs written in C (userland64/c): sources, cc64 flags
/// (paths relative to userland64), file on the boot volume.
const C_PROGRAMS64: &[(&[&str], &[&str], &str)] = &[
    (&["c/samples/hello.c"], &[], "RS2\\CHELLO64.EXE"),
    (&["c/samples/pmhello.c"], &["--pm", "--rc", "userland64/c/samples/pmhello.rc"], "RS2\\CPMHELLO.EXE"),
    (&["c/samples/clibtest.c"], &[], "RS2\\CLIBTEST.EXE"),
    // The same, with the C library linked in (cc64 --static).
    (&["c/samples/clibtest.c"], &["--static"], "RS2\\CLIBTSTS.EXE"),
    // A C++ DLL that CXXTEST is linked against.
    (&["c/samples/cxxtdl2.cpp"], &["--dll"], "RS2\\DLL64\\CXXTDL2.DLL"),
    (&["c/samples/cxxtest.cpp"], &["work/userland/64/CXXTDL2.DLL"], "RS2\\CXXTEST.EXE"),
    (&["c/samples/cxxtest.cpp"], &["--static"], "RS2\\CXXTSTS.EXE"),
    (&["c/samples/cxxtdll.cpp"], &["--dll"], "RS2\\DLL64\\CXXTDLL.DLL"),
    (&["c/samples/clibtdll.c"], &["--dll"], "RS2\\DLL64\\CLIBTDLL.DLL"),
    (&["c/samples/clibtdll.c"], &["--dll", "-DMARK=\"CLIBTDL2.FIN\""], "RS2\\DLL64\\CLIBTDL2.DLL"),
    // The kernel's virtio-gpu 3D interface (docs/GPU.md, phase 2).
    (&["c/samples/virgl64.c"], &[], "RS2\\VIRGL64.EXE"),
    (&["c/samples/i915t64.c"], &[], "RS2\\I915T64.EXE"),
    // The kernel's VMware SVGA3D interface (docs/GPU.md, "VMware SVGA3D").
    (&["c/samples/svga64.c"], &[], "RS2\\SVGA64.EXE"),
];

/// Build the userland64 workspace (x86-64 ELF shared objects).
fn build_userland64() -> Option<image::FileList> {
    let dir = root().join("userland64");
    let status = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .current_dir(&dir)
        .args(["build", "--release"])
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    // Their own directory: 64-bit DLLs have the 32-bit ones' names.
    let out_dir = root().join("work/userland/64");
    std::fs::create_dir_all(&out_dir).ok()?;
    let mut files = Vec::new();
    for (pkg, dest) in PROGRAMS64 {
        let so = dir.join("target/x86_64-unknown-linux-gnu/release").join(format!("lib{pkg}.so"));
        let out = out_dir.join(dest.rsplit('\\').next().unwrap());
        std::fs::copy(&so, &out).ok()?;
        files.push((out, dest.to_string()));
    }
    // The C library (docs/LIBC64.md): cc64 (tools/cc64) builds it, LIBC64.DLL goes
    // with the 64-bit DLLs.
    let cc64 = || {
        let mut c = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        c.current_dir(root()).args(["run", "-q", "--release", "-p", "cc64", "--"]);
        c
    };
    if !cc64().arg("--libc").status().ok()?.success() {
        eprintln!("cc64 failed to build the C library");
        return None;
    }
    if !cc64().arg("--libcxx").status().ok()?.success() {
        eprintln!("cc64 failed to build the C++ library");
        return None;
    }
    for name in ["LIBC64.DLL", "LIBCXX64.DLL"] {
        let dll = out_dir.join(name);
        std::fs::copy(root().join("target/libc64").join(name), &dll).ok()?;
        files.push((dll, format!("RS2\\DLL64\\{name}")));
    }
    // The C samples (clang and rust-lld).
    for (srcs, flags, dest) in C_PROGRAMS64 {
        let out = out_dir.join(dest.rsplit('\\').next().unwrap());
        let mut cmd = cc64();
        cmd.arg("-o").arg(&out).args(flags.iter());
        for s in *srcs {
            cmd.arg(dir.join(s));
        }
        if !cmd.status().ok()?.success() {
            eprintln!("cc64 failed for {dest}");
            return None;
        }
        files.push((out, dest.to_string()));
    }
    // The icon of Ombrine's program object.
    if !ombrine().is_empty() {
        let ico = out_dir.join("OMBRINE.ICO");
        std::fs::write(&ico, ombrine_icon()?).ok()?;
        files.push((ico, "OS2\\APPS\\OMBRINE.ICO".to_string()));
    }
    // Mesa (docs/GPU.md), when userland64/mesa/build.sh has built it: EGL.DLL
    // and GLDEMO64, an OpenGL ES program that uses it; VULKAN.DLL below.
    let mesa = root().join("target/mesa64");
    if mesa.join("EGL.DLL").exists() {
        let dll = out_dir.join("EGL.DLL");
        std::fs::copy(mesa.join("EGL.DLL"), &dll).ok()?;
        files.push((dll.clone(), "RS2\\DLL64\\EGL.DLL".to_string()));
        let out = out_dir.join("GLDEMO64.EXE");
        let mut cmd = cc64();
        cmd.arg("-o").arg(&out).arg("--pm").arg("-I").arg(mesa.join("include"));
        cmd.arg(dir.join("c/samples/gldemo64.c")).arg(&dll);
        if !cmd.status().ok()?.success() {
            eprintln!("cc64 failed for GLDEMO64.EXE");
            return None;
        }
        files.push((out, "RS2\\GLDEMO64.EXE".to_string()));
        // Hoop Flyer, a small 3D game in the Games folder; its icon
        // (crates/pmwin appicons) as POINTER 1 and as HOOPFLY.ICO beside
        // it for the program object (ICONFILE=).
        let ico = out_dir.join("HOOPFLY.ICO");
        std::fs::write(&ico, pmwin::appicons::icon_file("HOOPFLY")?).ok()?;
        let rc = out_dir.join("hoopfly.rc");
        std::fs::write(&rc, format!("ICON 1 \"{}\"\n", ico.display())).ok()?;
        files.push((ico, "OS2\\APPS\\HOOPFLY.ICO".to_string()));
        let out = out_dir.join("HOOPFLY.EXE");
        let mut cmd = cc64();
        cmd.arg("-o").arg(&out).arg("--pm").arg("--rc").arg(&rc).arg("-I").arg(mesa.join("include"));
        cmd.arg(dir.join("c/samples/hoopfly.c")).arg(&dll);
        if !cmd.status().ok()?.success() {
            eprintln!("cc64 failed for HOOPFLY.EXE");
            return None;
        }
        files.push((out, "OS2\\APPS\\HOOPFLY.EXE".to_string()));
    }
    // Vulkan (lavapipe) and VKDEMO64, a program that draws with it.
    if mesa.join("VULKAN.DLL").exists() {
        let dll = out_dir.join("VULKAN.DLL");
        std::fs::copy(mesa.join("VULKAN.DLL"), &dll).ok()?;
        files.push((dll.clone(), "RS2\\DLL64\\VULKAN.DLL".to_string()));
        // Venus (VULKAN.DLL loads it when the host offers venus).
        if mesa.join("VNVK.DLL").exists() {
            let vn = out_dir.join("VNVK.DLL");
            std::fs::copy(mesa.join("VNVK.DLL"), &vn).ok()?;
            files.push((vn, "RS2\\DLL64\\VNVK.DLL".to_string()));
        }
        // anv, the Intel driver (VULKAN.DLL loads it when the Intel GPU
        // driver runs).
        if mesa.join("ANVVK.DLL").exists() {
            let anv = out_dir.join("ANVVK.DLL");
            std::fs::copy(mesa.join("ANVVK.DLL"), &anv).ok()?;
            files.push((anv, "RS2\\DLL64\\ANVVK.DLL".to_string()));
        }
        // NVK, for NVIDIA GPUs (VULKAN.DLL loads it when NVGPU.KMD serves
        // programs).
        if mesa.join("NVKVK.DLL").exists() {
            let nvk = out_dir.join("NVKVK.DLL");
            std::fs::copy(mesa.join("NVKVK.DLL"), &nvk).ok()?;
            files.push((nvk, "RS2\\DLL64\\NVKVK.DLL".to_string()));
        }
        let out = out_dir.join("VKDEMO64.EXE");
        let mut cmd = cc64();
        cmd.arg("-o").arg(&out).arg("--pm").arg("-I").arg(mesa.join("include"));
        cmd.arg(dir.join("c/samples/vkdemo64/vkdemo64.c")).arg(&dll);
        if !cmd.status().ok()?.success() {
            eprintln!("cc64 failed for VKDEMO64.EXE");
            return None;
        }
        files.push((out, "RS2\\VKDEMO64.EXE".to_string()));
        // GPUT64: OpenGL ES and Vulkan without a window (iris and anv on
        // the Intel GPU).
        let egl = out_dir.join("EGL.DLL");
        if egl.exists() {
            let out = out_dir.join("GPUT64.EXE");
            let mut cmd = cc64();
            cmd.arg("-o").arg(&out).arg("-I").arg(mesa.join("include"));
            cmd.arg(dir.join("c/samples/gput64.c")).arg(&egl).arg(&dll);
            if !cmd.status().ok()?.success() {
                eprintln!("cc64 failed for GPUT64.EXE");
                return None;
            }
            files.push((out, "RS2\\GPUT64.EXE".to_string()));
        }
    }
    // OS/2's OpenGL in long mode (userland64/opengl/build.sh): OGL64.DLL,
    // which OPENGL.DLL loads into 32-bit programs.
    let opengl = root().join("target/opengl64/OGL64.DLL");
    if opengl.exists() {
        let dll = out_dir.join("OGL64.DLL");
        std::fs::copy(&opengl, &dll).ok()?;
        files.push((dll, "RS2\\DLL64\\OGL64.DLL".to_string()));
    }
    // WebGPU for C (userland64/webgpu/build.sh: wgpu-native) and WGPUC64.
    let webgpu = root().join("target/webgpu64");
    if webgpu.join("WEBGPU.DLL").exists() {
        let dll = out_dir.join("WEBGPU.DLL");
        std::fs::copy(webgpu.join("WEBGPU.DLL"), &dll).ok()?;
        files.push((dll.clone(), "RS2\\DLL64\\WEBGPU.DLL".to_string()));
        let out = out_dir.join("WGPUC64.EXE");
        let mut cmd = cc64();
        cmd.arg("-o").arg(&out).arg("--pm").arg("-I").arg(webgpu.join("include"));
        cmd.arg(dir.join("c/samples/wgpuc64.c")).arg(&dll);
        if !cmd.status().ok()?.success() {
            eprintln!("cc64 failed for WGPUC64.EXE");
            return None;
        }
        files.push((out, "RS2\\WGPUC64.EXE".to_string()));
    }
    Some(files)
}

/// DLLs that share an address range on purpose: only one of each pair is
/// loaded (Object REXX replaces REXX).
const DLL_SHARED_RANGES: &[(&str, &str)] = &[("rexx", "orexx")];

/// The DLLs' images are linked at fixed bases (each build.rs): fail the
/// build when one has grown into the next, which otherwise breaks only at
/// run time in a process that loads both (PMWP into PMSPL, TCPIPDLL into
/// PMSHAPI).
fn check_dll_ranges(ul: &Path) -> Option<()> {
    let mut ranges = Vec::new();
    for (bin, dest) in USER_PROGRAMS {
        // A crate installed under two names (REXXUTIL, OREXUTIL) once.
        if !(dest.ends_with(".DLL") || dest.ends_with(".QPR") || dest.ends_with(".DRV")) || ranges.iter().any(|r: &(u32, u32, &str)| r.2 == *bin) {
            continue;
        }
        let elf = std::fs::read(program(ul.join("target/i686-unknown-linux-gnu/release").join(bin))).ok()?;
        if let Some((start, end)) = elf32_alloc_range(&elf) {
            ranges.push((start, end, *bin));
        }
    }
    ranges.sort();
    let mut ok = true;
    // The range reaching highest so far, and whose it is.
    let mut top = (0, 0, "");
    for &(s, e, b) in &ranges {
        let (s0, e0, a) = top;
        let shared = DLL_SHARED_RANGES.iter().any(|&(x, y)| (x, y) == (a, b) || (y, x) == (a, b));
        if e0 > s && !(shared && s0 == s) {
            eprintln!("{a}.dll ({s0:#x}..{e0:#x}) overlaps {b}.dll at {s:#x}: move one of them (__image_base in its build.rs)");
            ok = false;
        }
        if e > e0 {
            top = (s, e, b);
        }
    }
    ok.then_some(())
}

/// The lowest and highest addresses of an ELF32 file's allocated sections.
fn elf32_alloc_range(elf: &[u8]) -> Option<(u32, u32)> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(elf.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(elf.get(o..o + 4)?.try_into().ok()?));
    if elf.get(..5)? != b"\x7fELF\x01" {
        return None;
    }
    let (shoff, shentsize, shnum) = (u32_at(0x20)? as usize, u16_at(0x2e)? as usize, u16_at(0x30)? as usize);
    let (mut lo, mut hi) = (u32::MAX, 0);
    for i in 0..shnum {
        let sh = shoff + i * shentsize;
        const SHF_ALLOC: u32 = 2;
        let (flags, addr, size) = (u32_at(sh + 8)?, u32_at(sh + 12)?, u32_at(sh + 20)?);
        if flags & SHF_ALLOC != 0 && addr != 0 {
            lo = lo.min(addr);
            hi = hi.max(addr + size);
        }
    }
    (lo < hi).then_some((lo, hi))
}

/// Programs in userland-std/ (Rust's std on rs2libc, docs/BROWSER.md):
/// cargo package, LX name, PM program.
const STD_PROGRAMS: &[(&str, &str, bool)] = &[
    ("stdtest", "RS2\\STDTEST.EXE", false),
    ("webtext", "OS2\\APPS\\WEBTEXT.EXE", false),
    ("rs2upd", "OS2\\RS2UPD.EXE", false),
    ("web", "OS2\\APPS\\WEB.EXE", true),
];

/// The 64-bit programs of userland-std/ (docs/STD64.md): cargo package,
/// destination. They stay ELF.
const STD_PROGRAMS64: &[(&str, &str)] = &[
    ("stdtest", "RS2\\STDTST64.EXE"),
    ("stdcxx", "RS2\\STDCXX64.EXE"),
    ("pmstd64", "RS2\\PMSTD64.EXE"),
    ("stdtdll", "RS2\\DLL64\\STDTDLL.DLL"),
    (DYN_PROGRAM64, "RS2\\STDTRUST.EXE"),
    ("stdtrlib", "RS2\\DLL64\\STDTRLIB.DLL"),
    ("js64", "OS2\\APPS\\JS64.EXE"),
    ("pmjs64", "OS2\\APPS\\PMJS64.EXE"),
    ("container", "OS2\\APPS\\CONTAINE.EXE"),
    ("sshd", "OS2\\SSHD.EXE"),
];

/// WGPUTEST (WebGPU on VULKAN.DLL), built when userland64/mesa/build.sh has
/// built VULKAN.DLL.
const WGPU_PROGRAM64: (&str, &str) = ("wgputest", "RS2\\WGPUTEST.EXE");

/// The one among them that shares a Rust DLL's std (userland-std/dyn64.sh
/// builds it and the DLL, stdtrlib).
const DYN_PROGRAM64: &str = "stdtrust";

/// Build userland-std's 64-bit programs.
fn build_userland_std64() -> Option<image::FileList> {
    const TARGET: &str = "x86_64-unknown-linux-gnu";
    let dir = root().join("userland-std");
    // Their C and C++ libraries (target/std64).
    if !Command::new("sh").arg(root().join("userland64/c/cc64.sh")).arg("--std").status().ok()?.success() {
        return None;
    }
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
    cmd.current_dir(&dir).args(["build", "--release", "--target", TARGET]).env_remove("CARGO_TARGET_DIR");
    let dynamic = |pkg: &str| pkg == DYN_PROGRAM64 || pkg == "stdtrlib";
    for (pkg, _) in STD_PROGRAMS64.iter().filter(|p| !dynamic(p.0)) {
        cmd.args(["-p", pkg]);
    }
    // WebGPU through wgpu (docs/GPU.md), when there is a VULKAN.DLL for it.
    let wgpu = root().join("target/mesa64/VULKAN.DLL").exists();
    if wgpu {
        cmd.args(["-p", WGPU_PROGRAM64.0]);
    }
    if !cmd.status().ok()?.success() {
        return None;
    }
    // With a sysroot that has no libstd.so (rs2's own) rustc takes std from
    // the DLL as it is; otherwise dyn64.sh makes one.
    let std_so = std::fs::read_dir(sysroot().join("lib/rustlib").join(TARGET).join("lib"))
        .is_ok_and(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("libstd-") && e.path().extension().is_some_and(|x| x == "so")));
    let mut cmd;
    if std_so {
        cmd = Command::new("sh");
        cmd.arg(dir.join("dyn64.sh")).arg(DYN_PROGRAM64);
    } else {
        cmd = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        cmd.current_dir(&dir).args(["rustc", "--release", "--target", TARGET, "--target-dir", "target/dyn64", "-p", DYN_PROGRAM64]);
        cmd.args(["--", "-C", "prefer-dynamic"]);
    }
    if !cmd.env_remove("CARGO_TARGET_DIR").status().ok()?.success() {
        return None;
    }
    let out_dir = root().join("work/userland/64");
    std::fs::create_dir_all(&out_dir).ok()?;
    let mut files = Vec::new();
    for (bin, dest) in STD_PROGRAMS64.iter().chain(wgpu.then_some(&WGPU_PROGRAM64)) {
        let out = out_dir.join(dest.rsplit('\\').next().unwrap());
        let file = if dest.ends_with(".DLL") { format!("lib{bin}.so") } else { bin.to_string() };
        let target = dir.join(if dynamic(bin) { "target/dyn64" } else { "target" });
        std::fs::copy(program(target.join(TARGET).join("release").join(file)), &out).ok()?;
        files.push((out, dest.to_string()));
    }
    Some(files)
}

/// Build the userland-std workspace and convert its programs to LX.
fn build_userland_std() -> Option<image::FileList> {
    let dir = root().join("userland-std");
    let status = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .current_dir(&dir)
        .args(["build", "--release"])
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let out_dir = root().join("work/userland");
    let tool = elf2lx_state()?;
    let mut files = Vec::new();
    for (bin, dest, pm) in STD_PROGRAMS {
        let elf = program(dir.join("target/i686-unknown-linux-gnu/release").join(bin));
        let lx = out_dir.join(dest.rsplit('\\').next().unwrap());
        let mut cmd = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
        // A 4 MB stack for thread 1 (Linux gives programs 8 MB).
        cmd.current_dir(root())
            .args(["run", "-q", "--release", "-p", "elf2lx", "--"])
            .arg(&elf)
            .arg(&lx)
            .args(["--stack", "4194304"]);
        if *pm {
            cmd.arg("--pm");
        }
        let stem = dest.rsplit('\\').next().unwrap().split('.').next().unwrap();
        if let Some(ico) = pmwin::appicons::icon_file(stem) {
            let path = out_dir.join(format!("{stem}.ICO"));
            std::fs::write(&path, ico).unwrap();
            cmd.arg("--res").arg("1").arg("1").arg(&path);
        }
        if !convert(&mut cmd, &lx, tool) {
            return None;
        }
        files.push((lx, dest.to_string()));
    }
    Some(files)
}

/// MMIO's list of file-format I/O procedures (MMOS2\MMPMMMIO.INI, as
/// IBM's installer writes it: `MMIOINIT` `IOCOUNT` and `IOMODINFO`, an
/// array of 316-byte MMINIFILEINFO records) from userland/mmio/ioprocs.txt.
fn mmio_ini(list: &str) -> Vec<u8> {
    let mut data = Vec::new();
    let mut count = 0u16;
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() < 6 {
            continue;
        }
        let mut rec = [0u8; 316];
        let text = |rec: &mut [u8; 316], off: usize, s: &str| rec[off..off + s.len()].copy_from_slice(s.as_bytes());
        text(&mut rec, 0, &w[0].replace('_', " "));
        text(&mut rec, 4, w[1]);
        text(&mut rec, 264, w[2]);
        rec[296..300].copy_from_slice(&w[3].parse::<u32>().unwrap().to_le_bytes());
        rec[300..304].copy_from_slice(&16u32.to_le_bytes());
        rec[304..308].copy_from_slice(&w[4].parse::<u32>().unwrap().to_le_bytes());
        rec[308..312].copy_from_slice(&2u32.to_le_bytes());
        text(&mut rec, 312, w[5]);
        data.extend_from_slice(&rec);
        count += 1;
    }
    let mut prof = inifile::Profile::default();
    prof.set(b"MMIOINIT", b"VERSION", b"MULTIMEDIA MMIO INI FILE VERSION 1.0\0").unwrap();
    prof.set(b"MMIOINIT", b"IOCOUNT", &count.to_le_bytes()).unwrap();
    prof.set(b"MMIOINIT", b"IOMODINFO", &data).unwrap();
    prof.to_bytes()
}

/// The DOS test programs (tests/dos, assembled when clang is there) as
/// C:\\DOS\\*.
fn dos_tests() -> image::FileList {
    let dir = root().join("tests/dos");
    let _ = Command::new("sh").arg(dir.join("build.sh")).status();
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("bin")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            v.push((e.path(), format!("DOS\\{name}")));
        }
    }
    v
}

/// Firmware for the WiFi chips rs2 drives, from linux-firmware (not in
/// the repository: fetched into work/firmware on first use). Missing
/// files only mean that chip cannot start.
/// (Name, linux-firmware's release and path, what it starts with and where,
/// place on rs2. The AX211's interface version 77 is only in the releases up
/// to 2025.)
#[allow(clippy::type_complexity)]
const FIRMWARE: &[(&str, &str, &str, (usize, &[u8]), &str)] = &[
    ("pcie8897_uapsta.bin", "main", "mrvl/pcie8897_uapsta.bin", (0, &[1, 0, 0, 0]), "RS2\\FIRMWARE\\PCIE8897.BIN"),
    ("iwlwifi-so-a0-gf-a0-77.ucode", "20250613", "iwlwifi-so-a0-gf-a0-77.ucode", (4, b"IWL\n"), "RS2\\FIRMWARE\\IWLSOGF.BIN"),
    ("iwlwifi-so-a0-gf-a0.pnvm", "20250613", "iwlwifi-so-a0-gf-a0.pnvm", (0, &[0x40, 0, 0, 0]), "RS2\\FIRMWARE\\IWLSOGF.PNV"),
];

fn firmware() -> image::FileList {
    let dir = root().join("work/firmware");
    let _ = std::fs::create_dir_all(&dir);
    let mut v = Vec::new();
    for (name, release, upstream, (at, magic), dest) in FIRMWARE {
        let path = dir.join(name);
        // (Not an HTML error page.)
        let valid = |p: &Path| std::fs::read(p).is_ok_and(|b| b.len() > 16384 && b[*at..].starts_with(magic));
        if !valid(&path) {
            for url in [
                format!("https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/{upstream}?h={release}"),
                format!("https://gitlab.com/kernel-firmware/linux-firmware/-/raw/{release}/{upstream}"),
            ] {
                eprintln!("fetching {upstream} from linux-firmware");
                let tmp = dir.join(format!("{name}.part"));
                let ok = Command::new("curl").args(["-sSfL", "--retry", "2", "-o"]).arg(&tmp).arg(&url).status().is_ok_and(|s| s.success());
                if ok && valid(&tmp) {
                    let _ = std::fs::rename(&tmp, &path);
                    break;
                }
                let _ = std::fs::remove_file(&tmp);
            }
        }
        if valid(&path) {
            v.push((path, dest.to_string()));
        } else {
            eprintln!("warning: no {upstream} (WiFi on that chip will not start)");
        }
    }
    v.extend(nvidia_firmware());
    v
}

/// NVIDIA's firmware for NVGPU.KMD (docs/NVIDIA.md), 64 MB, only when
/// RS2_NVIDIA_FW names the directory with it: for test ISOs.
fn nvidia_firmware() -> image::FileList {
    let Some(dir) = std::env::var_os("RS2_NVIDIA_FW").map(PathBuf::from) else { return Vec::new() };
    let files = [
        ("gsp-570.144.bin", "GSP570.BIN"),
        ("fmc-570.144.bin", "FMC570.BIN"),
        ("bootloader-570.144.bin", "BOOT570.BIN"),
        ("ad102/bootloader-570.144.bin", "BOOTADA.BIN"),
        ("ad102/booter_load-570.144.bin", "LOADADA.BIN"),
        ("ad102/booter_unload-570.144.bin", "UNLDADA.BIN"),
        ("ad102/scrubber-570.144.bin", "SCRBADA.BIN"),
        ("LICENCE.nvidia", "LICENCE.NV"),
    ];
    files
        .into_iter()
        .map(|(name, dest)| {
            let p = dir.join(name);
            assert!(p.is_file(), "RS2_NVIDIA_FW: no {}", p.display());
            (p, format!("RS2\\FIRMWARE\\NVIDIA\\{dest}"))
        })
        .collect()
}

/// SSH access to what starts from the image (docs/SSH.md): the public key
/// file RS2_SSH_KEY names may log in, and CONFIG.SYS starts SSHD. The server's
/// own key is this computer's (~/.config/rs2/ssh), the same in every image, so
/// that a client can tell it is the right machine.
fn ssh_access(files: &mut image::FileList) {
    let Some(key) = std::env::var_os("RS2_SSH_KEY").map(PathBuf::from) else { return };
    let text = std::fs::read_to_string(&key).unwrap_or_else(|e| panic!("RS2_SSH_KEY: {}: {e}", key.display()));
    // (A secret key's file by mistake would go out with the image.)
    assert!(text.starts_with("ssh-ed25519 "), "RS2_SSH_KEY: {} is not an ssh-ed25519 public key", key.display());
    let dir = PathBuf::from(std::env::var_os("HOME").expect("HOME")).join(".config/rs2/ssh");
    std::fs::create_dir_all(&dir).expect("~/.config/rs2/ssh");
    let host = dir.join("host.key");
    if !host.exists() {
        use std::io::{Read, Write};
        use std::os::unix::fs::OpenOptionsExt;
        let mut seed = [0u8; 32];
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut seed)).expect("/dev/urandom");
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&host).and_then(|mut f| f.write_all(&seed)).expect("host.key");
    }
    let config = files.iter().rev().find(|f| f.1.eq_ignore_ascii_case("CONFIG.SYS")).map(|f| f.0.clone()).expect("no CONFIG.SYS in the image");
    let text = std::fs::read_to_string(&config).expect("CONFIG.SYS");
    let (before, after) = text.split_once("REM The shell:").expect("CONFIG.SYS: no shell");
    let ours = root().join("target/ssh-config.sys");
    std::fs::write(&ours, format!("{before}REM The SSH server (keys in \\RS2\\SSH\\AUTH.KEY).\nRUN=C:\\OS2\\SSHD.EXE\nREM The shell:{after}")).unwrap();
    for f in files.iter_mut().filter(|f| f.1.eq_ignore_ascii_case("CONFIG.SYS")) {
        f.0 = ours.clone();
    }
    files.push((key, "RS2\\SSH\\AUTH.KEY".to_string()));
    files.push((host, "RS2\\SSH\\HOST.KEY".to_string()));
}

/// The Windows 3.x test programs (userland/win16test, built with Open
/// Watcom when it is installed) as C:\\RS2\\*.EXE.
fn win16_tests() -> image::FileList {
    let dir = root().join("userland/win16test");
    let _ = Command::new("sh").arg(dir.join("build.sh")).status();
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("bin")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            v.push((e.path(), format!("RS2\\{name}")));
        }
    }
    v
}

/// The Win32 test programs (userland/win32test, built with Open Watcom
/// when it is installed) as C:\\RS2\\*.EXE and *.DLL (docs/WIN32.md).
fn win32_tests() -> image::FileList {
    let dir = root().join("userland/win32test");
    let _ = Command::new("sh").arg(dir.join("build.sh")).status();
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("bin")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            v.push((e.path(), format!("RS2\\{name}")));
        }
    }
    v
}

/// The 64-bit Win32 DLLs (userland-win64/, docs/WIN64.md): PE32+ files with
/// their 32-bit builds' names, in C:\\RS2\\DLL64. Without the Rust target for them the image goes without.
fn build_win64() -> Option<image::FileList> {
    const TARGET: &str = "x86_64-pc-windows-gnullvm";
    let libdir = Command::new("rustc").args(["--print", "target-libdir", "--target", TARGET]).output().ok()?;
    if !Path::new(String::from_utf8_lossy(&libdir.stdout).trim()).is_dir() {
        eprintln!("no 64-bit Win32 DLLs: rustup target add {TARGET}");
        return Some(Vec::new());
    }
    let dir = root().join("userland-win64");
    let status = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .current_dir(&dir)
        .args(["build", "--release"])
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let out = dir.join("target/dll64");
    std::fs::create_dir_all(&out).ok()?;
    let dll = |n: &str| -> Option<(PathBuf, String)> {
        let file = dir.join("target").join(TARGET).join("release").join(format!("{n}.dll"));
        let mut image = std::fs::read(&file).ok()?;
        if let Err(e) = low_stack_stubs(&mut image) {
            eprintln!("{}: {e}", file.display());
            return None;
        }
        let to = out.join(format!("{n}.dll"));
        std::fs::write(&to, image).ok()?;
        Some((to, format!("RS2\\DLL64\\{}.DLL", n.to_uppercase())))
    };
    // The workspace's members but the build helper.
    let toml = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    toml.split('"').filter(|n| n.starts_with("w32")).map(dll).collect()
}

/// A 64-bit Win32 DLL that calls 32-bit ones (it has a section .hstk,
/// w64build's `slots`): each exported function gets a stub there, `lea r10,
/// function; jmp rs2_w64_low`, and the export table points to it. So such
/// a function always runs on a stack below 4 GB. (Not rs2's own Rs2...
/// exports: they are called from where that is so.)
fn low_stack_stubs(b: &mut [u8]) -> Result<(), &'static str> {
    let w = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let d = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
    let pe = d(b, 0x3c);
    let (sections, opt) = (w(b, pe + 6), w(b, pe + 20));
    // Name, address, size in memory, place in the file, flags.
    let secs: Vec<([u8; 8], usize, usize, usize, usize)> = (0..sections)
        .map(|i| pe + 24 + opt + 40 * i)
        .map(|o| (b[o..o + 8].try_into().unwrap(), d(b, o + 12), d(b, o + 8), d(b, o + 20), d(b, o + 36)))
        .collect();
    let Some(slots) = secs.iter().find(|s| &s.0 == b".hstk\0\0\0").copied() else { return Ok(()) };
    let at = |rva: usize| secs.iter().find(|s| rva >= s.1 && rva < s.1 + s.2).map(|s| rva - s.1 + s.3).ok_or("an address outside the sections");
    let (dir, len) = (d(b, pe + 24 + 112), d(b, pe + 24 + 116));
    let e = at(dir)?;
    let (functions, names) = (d(b, e + 20), d(b, e + 24));
    let (table, name_table, index_table) = (at(d(b, e + 28))?, at(d(b, e + 32))?, at(d(b, e + 36))?);
    let low = slots.1 + d(b, slots.3);
    let mut skip = vec![false; functions];
    for i in 0..names {
        let n = at(d(b, name_table + 4 * i))?;
        // (Cygwin and MSYS2 read the code of these: w32ntdll's curdir.rs.)
        let read: [&[u8]; 2] = [b"RtlGetCurrentDirectory_U\0", b"RtlEnterCriticalSection\0"];
        if b[n..].starts_with(b"Rs2") || b[n..].starts_with(b"DllMain\0") || read.iter().any(|r| b[n..].starts_with(r)) {
            skip[w(b, index_table + 2 * i)] = true;
        }
    }
    let mut slot = 16;
    for (i, skip) in skip.into_iter().enumerate() {
        let f = d(b, table + 4 * i);
        let code = secs.iter().any(|s| f >= s.1 && f < s.1 + s.2 && s.4 & 0x2000_0000 != 0);
        if skip || !code || (f >= dir && f < dir + len) {
            continue;
        }
        if slot + 16 > slots.2 {
            return Err("more exports than .hstk has room for");
        }
        let (o, rva) = (slots.3 + slot, slots.1 + slot);
        b[o..o + 3].copy_from_slice(&[0x4c, 0x8d, 0x15]);
        b[o + 3..o + 7].copy_from_slice(&(f as u32).wrapping_sub(rva as u32 + 7).to_le_bytes());
        b[o + 7] = 0xe9;
        b[o + 8..o + 12].copy_from_slice(&(low as u32).wrapping_sub(rva as u32 + 12).to_le_bytes());
        b[table + 4 * i..table + 4 * i + 4].copy_from_slice(&(rva as u32).to_le_bytes());
        slot += 16;
    }
    Ok(())
}

/// 4OS2 (JP Software's command processor, open source since 2002) as
/// built by github.com/dparnell/4os2's CI with Open Watcom v2: its
/// release zip is downloaded once into work/cache, checked against its
/// SHA-256 and unpacked into target/4os2.
const FOUR_OS2_URL: &str = "https://github.com/dparnell/4os2/releases/download/v5.00.0/4os2.zip";
const FOUR_OS2_SHA256: &str = "f45b7dde921e9e409773c79aadcc0ea2c7201b62dd77cf58afefc8b3531c60a2";
/// Its files and their names on the boot volume (8.3 names: C: is FAT).
/// The programs go where CMD's are, so CONFIG.SYS needs no PATH, LIBPATH
/// or DPATH of their own; the license, the fork's changes, the readme and
/// the samples in \OS2\4OS2, as the license asks.
const FOUR_OS2_FILES: &[(&str, &str)] = &[
    ("4OS2.EXE", "OS2\\4OS2.EXE"),
    ("JPOS2DLL.DLL", "OS2\\DLL\\JPOS2DLL.DLL"),
    ("KEYSTACK.EXE", "OS2\\KEYSTACK.EXE"),
    ("SHRALIAS.EXE", "OS2\\SHRALIAS.EXE"),
    ("OPTION2.EXE", "OS2\\OPTION2.EXE"),
    ("4OS2.INF", "OS2\\BOOK\\4OS2.INF"),
    ("license.txt", "OS2\\4OS2\\LICENSE.TXT"),
    ("CHANGES.md", "OS2\\4OS2\\CHANGES.TXT"),
    ("readme.1st", "OS2\\4OS2\\README.1ST"),
    ("4os2.ini.sample", "OS2\\4OS2\\4OS2INI.SMP"),
    ("4os2Alias.sample", "OS2\\4OS2\\ALIASES.SMP"),
    ("4start.cmd.sample", "OS2\\4OS2\\4START.SMP"),
    ("examples.btm", "OS2\\4OS2\\EXAMPLES.BTM"),
];

/// 4OS2's files, and its help message file (OS2\\SYSTEM\\4OS2H.MSG,
/// compiled here from the zip's 4os2h.txt: Open Watcom has no MKMSGF).
/// Without the zip (offline, no curl) a distribution build
/// stops; a development build goes on without 4OS2.
fn four_os2(dist: bool) -> Option<image::FileList> {
    match four_os2_files() {
        Ok(v) => Some(v),
        Err(e) if dist => {
            eprintln!("4OS2: {e}");
            None
        }
        Err(e) => {
            eprintln!("4OS2: {e} (left out)");
            Some(Vec::new())
        }
    }
}

fn four_os2_files() -> Result<image::FileList, String> {
    let hex = |d: &[u8]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let cache = root().join("work/cache");
    let zip = cache.join(format!("4os2-{FOUR_OS2_SHA256}.zip"));
    let good = |p: &Path| std::fs::read(p).is_ok_and(|d| hex(&smb::crypto::sha256(&d)) == FOUR_OS2_SHA256);
    if !good(&zip) {
        std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
        let part = zip.with_extension("part");
        let ok = Command::new("curl").args(["-fsSL", "-o"]).arg(&part).arg(FOUR_OS2_URL).status().is_ok_and(|s| s.success());
        if !ok {
            return Err(format!("could not download {FOUR_OS2_URL}"));
        }
        if !good(&part) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("{FOUR_OS2_URL} does not have SHA-256 {FOUR_OS2_SHA256}"));
        }
        std::fs::rename(&part, &zip).map_err(|e| e.to_string())?;
    }
    let dir = root().join("target/4os2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let data = std::fs::read(&zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    for (name, d) in zip::unpack(&data).ok_or(format!("could not unpack {}", zip.display()))? {
        std::fs::write(dir.join(&name), d).map_err(|e| format!("{name}: {e}"))?;
    }
    let mut v = Vec::new();
    for (src, dest) in FOUR_OS2_FILES {
        let p = dir.join(src);
        if !p.exists() {
            return Err(format!("{src} is not in {}", zip.display()));
        }
        v.push((p, dest.to_string()));
    }
    let text = std::fs::read(dir.join("4os2h.txt")).map_err(|e| format!("4os2h.txt: {e}"))?;
    let opts = msgf::Options { code_pages: vec![850, 437], language: (9, 1), dbcs: Vec::new(), name: b"4os2h.msg".to_vec() };
    let msg = msgf::compile(&text, &opts).map_err(|e| format!("4os2h.txt: {e}"))?;
    let out = dir.join("4OS2H.MSG");
    std::fs::write(&out, msg).map_err(|e| e.to_string())?;
    v.push((out, "OS2\\SYSTEM\\4OS2H.MSG".to_string()));
    Ok(v)
}

/// rustc's sysroot.
fn sysroot() -> PathBuf {
    let o = Command::new("rustc").args(["--print", "sysroot"]).output().ok();
    o.map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim())).unwrap_or_default()
}

/// Remove debug information (keeps the boot image small): with llvm-tools'
/// rust-objcopy, or here where there is none (rs2).
fn strip(file: &Path) {
    let objcopy = host_tool("rust-objcopy");
    if objcopy.exists() {
        let _ = Command::new(objcopy).arg("--strip-debug").arg(file).status();
        return;
    }
    let Ok(elf) = std::fs::read(file) else { return };
    match elf::strip_debug(&elf) {
        Some(d) => std::fs::write(file, d).unwrap(),
        None => eprintln!("warning: {} keeps its debug information", file.display()),
    }
}

/// QEMU's UEFI firmware (OVMF): a code image and a variable store, from
/// `$RS2_OVMF_DIR` or the usual places: QEMU's own copies (Homebrew, most
/// Linux QEMU packages, QEMU's source tree `pc-bios/`) or the
/// distributions' OVMF packages (Debian/Ubuntu `ovmf`, Fedora and Arch
/// `edk2-ovmf`). Only non-Secure-Boot builds are picked.
/// Where a run keeps its ESP, serial log, monitor sockets, screenshots
/// and UEFI variables: `work/`, or `RS2_RUN_DIR` (so that two runs from
/// one checkout, say two sessions testing at once, keep apart).
fn run_dir() -> PathBuf {
    match std::env::var_os("RS2_RUN_DIR") {
        Some(d) if !d.is_empty() => {
            let d = PathBuf::from(d);
            let d = if d.is_absolute() { d } else { root().join(d) };
            let _ = std::fs::create_dir_all(&d);
            d
        }
        _ => root().join("work"),
    }
}

fn ovmf() -> (PathBuf, PathBuf) {
    const PAIRS: [(&str, &str); 4] = [
        ("edk2-x86_64-code.fd", "edk2-i386-vars.fd"),
        ("OVMF_CODE_4M.fd", "OVMF_VARS_4M.fd"),
        ("OVMF_CODE.4m.fd", "OVMF_VARS.4m.fd"),
        ("OVMF_CODE.fd", "OVMF_VARS.fd"),
    ];
    let dirs: Vec<PathBuf> = std::env::var_os("RS2_OVMF_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain(
            [
                "/opt/homebrew/share/qemu",
                "/usr/local/share/qemu",
                "/usr/share/qemu",
                "/usr/share/OVMF",
                "/usr/share/edk2/ovmf",
                "/usr/share/edk2/x64",
                "/usr/share/edk2-ovmf/x64",
            ]
            .map(PathBuf::from),
        )
        .collect();
    let found = dirs.iter().find_map(|d| {
        PAIRS.iter().find(|(c, v)| d.join(c).exists() && d.join(v).exists()).map(|(c, v)| (d.join(c), d.join(v)))
    });
    let Some((code, vars_src)) = found else {
        let tried: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        panic!(
            "QEMU's UEFI firmware (OVMF) not found in {}.\nInstall QEMU (brew install qemu) or your distribution's OVMF package, \
             or set RS2_OVMF_DIR to a folder with edk2-x86_64-code.fd and edk2-i386-vars.fd (README, Requirements).",
            tried.join(", ")
        );
    };
    // A fresh variable store every run, so stale boot entries from other
    // configurations never get in the way.
    let vars = run_dir().join("ovmf-vars.fd");
    copy(&vars_src, &vars);
    (code, vars)
}

/// Build tools/fakecam; a folder with it under libusb's name.
fn build_fakecam() -> PathBuf {
    let ok = Command::new(std::env::var("CARGO").unwrap_or("cargo".into())).current_dir(root()).args(["build", "--release", "-p", "fakecam"]).status();
    if !ok.is_ok_and(|s| s.success()) {
        eprintln!("xtask: tools/fakecam did not build");
        std::process::exit(1);
    }
    let (lib, name) = if cfg!(target_os = "macos") { ("libfakecam.dylib", "libusb-1.0.0.dylib") } else { ("libfakecam.so", "libusb-1.0.so.0") };
    let dir = run_dir().join("fakecam");
    copy(&root().join("target/release").join(lib), &dir.join(name));
    dir
}

/// The xHCI controller, hubs and USB devices.
fn usb_devices(o: &Opts, c: &mut Command) {
    let usb_net = o.net.as_deref() == Some("usb-net");
    if !o.usb_kbd && !o.usb_mouse && !o.usb_tablet && o.usb_disks.is_empty() && o.usb_hubs == 0 && !usb_net && o.usb_camera.is_none() {
        return;
    }
    c.args(["-device", "qemu-xhci,id=xhci"]);
    // Port path of the hub the devices go behind ("" = root ports).
    let mut hub = String::new();
    for n in 0..o.usb_hubs {
        let port = if n == 0 { "1".to_string() } else { format!("{hub}.8") };
        c.arg("-device").arg(format!("usb-hub,bus=xhci.0,port={port},id=hub{n}"));
        hub = port;
    }
    let mut next = 0;
    let mut port = || {
        next += 1;
        if hub.is_empty() { String::new() } else { format!(",port={hub}.{next}") }
    };
    if o.usb_kbd {
        c.arg("-device").arg(format!("usb-kbd,bus=xhci.0,id=usbkbd{}", port()));
    }
    if o.usb_mouse && !o.usb_tablet {
        c.arg("-device").arg(format!("usb-mouse,bus=xhci.0,id=usbmouse{}", port()));
    }
    if o.usb_tablet {
        c.arg("-device").arg(format!("usb-tablet,bus=xhci.0,id=usbtablet{}", port()));
    }
    if let Some(options) = &o.usb_camera {
        // QEMU has no webcam: it gets one from our stand-in for libusb.
        let dir = build_fakecam();
        let var = if cfg!(target_os = "macos") { "DYLD_LIBRARY_PATH" } else { "LD_LIBRARY_PATH" };
        c.env(var, dir).env("RS2_FAKECAM", options);
        c.arg("-device").arg(format!("usb-host,bus=xhci.0,hostbus=1,hostaddr=1,id=camera{}", port()));
    }
    for (n, d) in o.usb_disks.iter().enumerate() {
        c.arg("-drive").arg(format!("if=none,id=ud{n},format=raw,file={}", d.display()));
        let boot = if n == 0 && o.boot_usb { ",bootindex=0" } else { "" };
        c.arg("-device").arg(format!("usb-storage,bus=xhci.0,drive=ud{n},id=usbdisk{n}{}{boot}", port()));
    }
}

fn abs_path(p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    std::fs::canonicalize(&p).unwrap_or_else(|_| {
        eprintln!("xtask: host folder {} not found", p.display());
        std::process::exit(1)
    })
}

/// Start virtiofsd sharing `dir` on a socket in the run directory, wait
/// for the socket and return it. virtiofsd exits when QEMU goes.
fn start_virtiofsd(n: usize, dir: &Path) -> PathBuf {
    let found = ["virtiofsd", "/usr/libexec/virtiofsd", "/usr/lib/qemu/virtiofsd", "/usr/lib/virtiofsd"]
        .into_iter()
        .find(|p| Command::new(p).arg("--version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok());
    let Some(bin) = found else {
        eprintln!(
            "xtask: --virtiofs needs virtiofsd, which was not found{}; --virtfs (virtio-9p) shares a folder without it",
            if cfg!(target_os = "macos") { " (it is Linux-only, and QEMU on macOS has no vhost-user-fs device)" } else { "" }
        );
        std::process::exit(1)
    };
    let sock = socket_path(&run_dir(), &format!("virtiofsd{n}.sock"));
    let _ = std::fs::remove_file(&sock);
    let mut cmd = Command::new(bin);
    cmd.arg(format!("--socket-path={}", sock.display())).arg(format!("--shared-dir={}", dir.display()));
    cmd.args(["--cache=never", "--sandbox=none"]);
    if let Err(e) = cmd.spawn() {
        eprintln!("xtask: cannot start {bin}: {e}");
        std::process::exit(1)
    }
    for _ in 0..100 {
        if sock.exists() {
            return sock;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    eprintln!("xtask: virtiofsd did not create {}", sock.display());
    std::process::exit(1)
}

/// The virtio devices.
fn virtio_devices(o: &Opts, c: &mut Command) {
    // Legacy-only (0.9.5) devices for the transport's legacy path.
    let legacy = if o.virtio_legacy { ",disable-modern=on,disable-legacy=off" } else { "" };
    for (n, d) in o.virtio_disks.iter().enumerate() {
        let boot = if n == 0 && o.boot_virtio { ",bootindex=0" } else { "" };
        c.arg("-drive").arg(format!("file={},if=none,id=vd{n},format=raw", d.display()));
        c.arg("-device").arg(format!("virtio-blk-pci,drive=vd{n},id=vblk{n}{boot}{legacy}"));
    }
    // Host folders: DIR or DIR,TAG.
    let split = |n: usize, s: &str| match s.rsplit_once(',') {
        Some((d, t)) if !t.is_empty() && !t.contains('/') => (abs_path(d), t.to_string()),
        _ => (abs_path(s), format!("host{n}")),
    };
    for (n, s) in o.virtfs.iter().enumerate() {
        let (dir, tag) = split(n, s);
        c.arg("-fsdev").arg(format!("local,id=fs9p{n},path={},security_model=none", dir.display()));
        c.arg("-device").arg(format!("virtio-9p-pci,fsdev=fs9p{n},mount_tag={tag}{legacy}"));
    }
    for (n, s) in o.virtiofs.iter().enumerate() {
        let (dir, tag) = split(o.virtfs.len() + n, s);
        let sock = start_virtiofsd(n, &dir);
        c.arg("-chardev").arg(format!("socket,id=vfs{n},path={}", sock.display()));
        c.arg("-device").arg(format!("vhost-user-fs-pci,chardev=vfs{n},tag={tag}"));
    }
    if !o.virtio_scsi.is_empty() || !o.virtio_cds.is_empty() {
        c.arg("-device").arg(format!("virtio-scsi-pci,id=vscsi{legacy}"));
        for (n, d) in o.virtio_scsi.iter().enumerate() {
            c.arg("-drive").arg(format!("file={},if=none,id=vs{n},format=raw", d.display()));
            c.arg("-device").arg(format!("scsi-hd,bus=vscsi.0,drive=vs{n},id=vsdisk{n}"));
        }
        for (n, d) in o.virtio_cds.iter().enumerate() {
            c.arg("-drive").arg(format!("file={},if=none,id=vc{n},format=raw,media=cdrom,readonly=on", d.display()));
            c.arg("-device").arg(format!("scsi-cd,bus=vscsi.0,drive=vc{n},id=vscd{n}"));
        }
    }
    // The keyboard last, so QEMU's sendkey goes to it.
    if o.virtio_mouse {
        c.args(["-device", "virtio-mouse-pci,id=vmouse"]);
    }
    if o.virtio_tablet {
        c.args(["-device", "virtio-tablet-pci,id=vtablet"]);
    }
    if o.touch {
        c.args(["-device", "virtio-multitouch-pci,id=vtouch"]);
    }
    if o.virtio_kbd {
        c.args(["-device", "virtio-keyboard-pci,id=vkbd"]);
    }
    if let Some(model) = o.virtio_gpu {
        c.args(["-vga", "none", "-device"]).arg(format!("{model}{}", o.virtio_gpu_props));
        if model == "virtio-gpu-gl-pci" {
            let spice = socket_path(&run_dir(), "qemu-spice.sock");
            let _ = std::fs::remove_file(&spice);
            c.arg("-spice").arg(format!("unix=on,addr={},disable-ticketing=on,gl=on", spice.display()));
        }
    }
    if o.virtio_rng {
        c.arg("-device").arg(format!("virtio-rng-pci{legacy}"));
    }
    if let Some(out) = &o.virtio_console {
        let fifos = Path::new(&format!("{}.in", out.display())).exists();
        let backend = if fifos { "pipe" } else { "file" };
        c.arg("-chardev").arg(format!("{backend},id=vcon,path={}", out.display()));
    }
    if o.virtio_console.is_some() || o.agent {
        c.arg("-device").arg(format!("virtio-serial-pci{legacy}"));
    }
    if o.virtio_console.is_some() {
        c.args(["-device", "virtconsole,chardev=vcon"]);
    }
    if o.agent {
        c.args(["-chardev", "qemu-vdagent,id=vdagent,clipboard=on,mouse=off"]);
        c.args(["-device", "virtserialport,chardev=vdagent,name=com.redhat.spice.0"]);
        // The QEMU guest agent's port: a socket for tools/scripts/qga.py
        // (as Proxmox's and libvirt's), in the run directory.
        let qga = socket_path(&run_dir(), "qemu-ga.sock");
        let _ = std::fs::remove_file(&qga);
        c.arg("-chardev").arg(format!("socket,id=qga0,path={},server=on,wait=off", qga.display()));
        c.args(["-device", "virtserialport,chardev=qga0,name=org.qemu.guest_agent.0"]);
    }
}

/// QEMU's device for a `--net` model name.
fn nic_model(m: &str) -> Option<&'static str> {
    Some(match m {
        "e1000" | "82540em" => "e1000",
        "82545em" | "e1000-82545em" => "e1000-82545em",
        "e1000e" | "82574l" => "e1000e",
        "vmxnet3" => "vmxnet3",
        "pcnet" | "vlance" => "pcnet",
        "virtio" | "virtio-net" | "virtio-net-pci" => "virtio-net-pci",
        "usb" | "usb-net" => "usb-net",
        _ => return None,
    })
}

/// A NIC on QEMU's user-mode network, or none at all (QEMU would add
/// its default adapter otherwise).
fn net_devices(o: &Opts, c: &mut Command) {
    let Some(model) = &o.net else {
        c.args(["-nic", "none"]);
        return;
    };
    // Host port 5555 to guest port 23, unless another machine (a parallel
    // run) has the port already.
    let mut netdev = String::from("user,id=n0");
    if !o.built && std::net::TcpListener::bind("0.0.0.0:5555").is_ok() {
        netdev.push_str(",hostfwd=tcp::5555-:23");
    } else {
        eprintln!("xtask: host port 5555 is in use; not forwarding it to guest port 23");
    }
    for r in &o.hostfwd {
        netdev.push_str(",hostfwd=");
        netdev.push_str(r);
    }
    for r in &o.guestfwd {
        netdev.push_str(",guestfwd=");
        netdev.push_str(r);
    }
    if let Some(d) = &o.tftp {
        netdev.push_str(",tftp=");
        netdev.push_str(d);
    }
    c.arg("-netdev").arg(netdev);
    let legacy = if o.virtio_legacy && model.starts_with("virtio") { ",disable-modern=on,disable-legacy=off" } else { "" };
    // QEMU's USB adapter goes on the xHCI controller (usb_devices).
    let bus = if model == "usb-net" { ",bus=xhci.0,id=usbnet" } else { "" };
    c.arg("-device").arg(format!("{model},netdev=n0{legacy}{bus}"));
}

/// A QEMU socket in work/, or in the temporary directory (named after
/// work/'s path) when that path is too long for a Unix socket (deep
/// checkouts such as git worktrees).
fn socket_path(work: &Path, name: &str) -> PathBuf {
    let p = work.join(name);
    if p.as_os_str().len() < 100 {
        return p;
    }
    let hash = work.to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    std::env::temp_dir().join(format!("rs2-{hash:016x}-{name}"))
}

/// `--sound`: ICH9 HD Audio with a codec (or AC'97, or an ES1370), to
/// the host's sound output (none when headless) or to a WAV file.
fn sound_devices(o: &Opts, c: &mut Command) {
    if !o.sound {
        return;
    }
    let backend = match &o.sound_wav {
        _ if o.sound_in.is_some() => "dbus,id=snd0,in.frequency=48000,in.channels=2".to_string(),
        Some(f) => format!("wav,id=snd0,path={}", f.display()),
        None if o.headless => "none,id=snd0".to_string(),
        None if cfg!(target_os = "macos") => "coreaudio,id=snd0".to_string(),
        None => "pa,id=snd0".to_string(),
    };
    c.arg("-audiodev").arg(&backend);
    match o.sound_card {
        "ac97" => {
            c.args(["-device", "AC97,audiodev=snd0"]);
        }
        "es1370" => {
            c.args(["-device", "ES1370,audiodev=snd0"]);
        }
        _ => {
            // QEMU's CoreAudio driver cannot record: an output-only codec
            // there.
            let codec = if backend.starts_with("coreaudio") { "hda-output" } else { "hda-duplex" };
            c.args(["-device", "ich9-intel-hda", "-device"]).arg(format!("{codec},audiodev=snd0"));
        }
    }
}

/// The QEMU to run: `RS2_QEMU`, else for `--virtio-gpu-gl` on macOS
/// UTM's (tools/qemu-utm), else qemu-system-x86_64 from the PATH.
fn qemu_binary(o: &Opts) -> PathBuf {
    if let Some(q) = std::env::var_os("RS2_QEMU").filter(|q| !q.is_empty()) {
        let q = PathBuf::from(q);
        return if q.components().count() > 1 && !q.is_absolute() { root().join(q) } else { q };
    }
    if o.virtio_gpu == Some("virtio-gpu-gl-pci") && cfg!(target_os = "macos") && Path::new("/Applications/UTM.app").exists() {
        return root().join("tools/qemu-utm/qemu-utm.sh");
    }
    PathBuf::from("qemu-system-x86_64")
}

fn run(o: &Opts) -> bool {
    let work = run_dir();
    let serial = work.join("serial.log");
    let sock = socket_path(&work, "qemu-monitor.sock");
    let _ = std::fs::remove_file(&sock);
    // QMP, for input events HMP cannot send (absolute pointer positions).
    let qmp_sock = socket_path(&work, "qemu-qmp.sock");
    let _ = std::fs::remove_file(&qmp_sock);
    let mut c = Command::new(qemu_binary(o));
    // (Before the devices that are to be behind it.)
    let iommu: &[&str] = if o.iommu { &["-device", "intel-iommu"] } else { &[] };
    let machine = if o.bare { "q35,i8042=off,hpet=off" } else { "q35" };
    c.args(["-machine", machine, "-cpu", "max", "-m", &o.mem, "-no-reboot", "-smp", &o.smp.to_string()]);
    c.args(iommu);
    // vhost-user devices (virtio-fs) need guest memory virtiofsd can map.
    if !o.virtiofs.is_empty() {
        c.arg("-object").arg(format!("memory-backend-memfd,id=mem,size={},share=on", o.mem));
        c.args(["-numa", "node,memdev=mem"]);
    }
    // --bios: QEMU's own BIOS (SeaBIOS) instead of OVMF.
    if !o.bios {
        let (code, vars) = ovmf();
        c.arg("-drive")
            .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
            .arg("-drive")
            .arg(format!("if=pflash,format=raw,file={}", vars.display()));
    }
    c.args(match &o.iso {
            Some(iso) => vec!["-cdrom".to_string(), iso.display().to_string()],
            None if o.boot_hdd || o.boot_virtio => vec![],
            // A bootable virtio CD would come first in the firmware's boot
            // order: give the ESP directory boot index 0.
            None if !o.virtio_cds.is_empty() => vec![
                "-drive".to_string(),
                format!("if=none,id=esp,format=raw,file=fat:rw:{}", work.join("esp").display()),
                "-device".to_string(),
                "ide-hd,drive=esp,bootindex=0".to_string(),
            ],
            None => vec!["-drive".to_string(), format!("format=raw,file=fat:rw:{}", work.join("esp").display())],
        })
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", sock.display()))
        .arg("-qmp")
        .arg(format!("unix:{},server,nowait", qmp_sock.display()));
    if o.sound_in.is_some() {
        // The D-Bus audio backend needs the D-Bus display.
        c.args(["-display", "dbus,p2p=yes,audiodev=snd0"]);
    }
    if o.headless {
        if o.sound_in.is_none() {
            c.args(["-display", "none"]);
        }
        if o.agent {
            // The host's side of the shared clipboard without a window:
            // a VNC client on this socket (tools/scripts/vnc_clipboard.py).
            let vnc = socket_path(&work, "qemu-vnc.sock");
            let _ = std::fs::remove_file(&vnc);
            c.arg("-vnc").arg(format!("unix:{}", vnc.display()));
        }
        c.arg("-serial").arg(format!("file:{}", serial.display()));
    } else {
        c.args(["-serial", "stdio"]);
    }
    if let Some(d) = &o.hdd {
        c.arg("-drive").arg(format!("format=raw,file={}", d.display()));
    }
    if !o.floppy.is_empty() {
        // q35 has no diskette controller of its own.
        c.args(["-device", "isa-fdc,id=fdc0"]);
        for (unit, f) in o.floppy.iter().take(2).enumerate() {
            // The drive's block device is fdN (the monitor's
            // `change fdN IMG raw` puts another diskette in).
            if f == "empty" {
                c.arg("-drive").arg(format!("if=none,id=fd{unit}"));
                c.arg("-device").arg(format!("floppy,unit={unit},drive=fd{unit},drive-type=144"));
            } else {
                c.arg("-drive").arg(format!("if=none,id=fd{unit},format=raw,file={f}"));
                c.arg("-device").arg(format!("floppy,unit={unit},drive=fd{unit}"));
            }
        }
    }
    if let Some(d) = &o.nvme {
        c.arg("-drive").arg(format!("file={},format=raw,if=none,id=nvm0", d.display()));
        c.args(["-device", "nvme,drive=nvm0,serial=rs2nvme"]);
    }
    usb_devices(o, &mut c);
    vmware_devices(o, &mut c);
    virtio_devices(o, &mut c);
    net_devices(o, &mut c);
    sound_devices(o, &mut c);
    // Last, so extra devices can refer to the controllers above.
    c.args(&o.qemu_extra);
    let mut child = c.spawn().expect("start qemu");
    let mut feeder = o.sound_in.as_ref().map(|spec| {
        let mut f = Command::new("python3");
        f.arg("-I").arg(root().join("tools/scripts/soundin.py")).arg(&qmp_sock).arg(spec);
        if let Some(w) = &o.sound_wav {
            f.arg(w);
        }
        f.spawn().expect("start tools/scripts/soundin.py")
    });
    let Some(timeout) = o.timeout else {
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        if let Some(f) = feeder.as_mut() {
            let _ = f.kill();
        }
        return ok;
    };
    let start = Instant::now();
    let deadline = start + Duration::from_secs(timeout);
    let mut typed = o.typing.is_none();
    let type_at = o.type_at.unwrap_or(timeout.saturating_sub(8));
    let mut monitored = o.monitor.is_none();
    while Instant::now() < deadline {
        if !typed && start.elapsed() >= Duration::from_secs(type_at) {
            typed = true;
            for key in keys(o.typing.as_deref().unwrap()) {
                if key == "sleep" {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                // {sleep N}: N seconds.
                if let Some(n) = key.strip_prefix("sleep ").and_then(|n| n.parse::<f64>().ok()) {
                    std::thread::sleep(Duration::from_secs_f64(n));
                    continue;
                }
                // {shot NAME}: a screenshot now, as work/NAME.png.
                if let Some(name) = key.strip_prefix("shot ") {
                    let ppm = work.join(format!("{name}.ppm"));
                    monitor(&sock, &format!("screendump {}", ppm.display()));
                    std::thread::sleep(Duration::from_millis(500));
                    match std::fs::read(&ppm) {
                        Ok(data) => png::ppm_to_png(&data, &work.join(format!("{name}.png"))),
                        Err(e) => eprintln!("no screendump: {e}"),
                    }
                    let _ = std::fs::remove_file(&ppm);
                    continue;
                }
                // Absolute pointer position: {mouse_abs x y}, 0..32767
                // across the screen (tablets).
                if let Some(xy) = key.strip_prefix("mouse_abs ") {
                    let v: Vec<&str> = xy.split_whitespace().collect();
                    let ev = |axis: &str, val: &str| format!(r#"{{"type":"abs","data":{{"axis":"{axis}","value":{val}}}}}"#);
                    let events = format!("[{},{}]", ev("x", v[0]), ev("y", v[1]));
                    qmp(&qmp_sock, &format!(r#"{{"execute":"input-send-event","arguments":{{"events":{events}}}}}"#));
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                // The touch screen (--touch): {touch x y} puts a finger
                // down or moves it (0..32767 across and down the panel),
                // {touch_up} lifts it. (Without "device": naming one
                // makes QEMU 11 abort looking for its console; only the
                // multitouch device takes these events anyway.)
                if key == "touch_up" || key.starts_with("touch ") {
                    let mtt = |t: &str, id: i32, axis: &str, val: &str| format!(r#"{{"type":"mtt","data":{{"type":"{t}","slot":0,"tracking-id":{id},"axis":"{axis}","value":{val}}}}}"#);
                    let events = match key.strip_prefix("touch ") {
                        Some(xy) => {
                            let v: Vec<&str> = xy.split_whitespace().collect();
                            format!("[{},{},{}]", mtt("begin", 1, "x", "0"), mtt("data", 1, "x", v[0]), mtt("data", 1, "y", v[1]))
                        }
                        None => format!("[{}]", mtt("end", -1, "x", "0")),
                    };
                    qmp(&qmp_sock, &format!(r#"{{"execute":"input-send-event","arguments":{{"events":{events}}}}}"#));
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                // The mouse wheel: {wheel up}, {wheel down}, {wheel left},
                // {wheel right}, a notch.
                if let Some(dir) = key.strip_prefix("wheel ") {
                    let ev = |down: bool| format!(r#"{{"type":"btn","data":{{"down":{down},"button":"wheel-{dir}"}}}}"#);
                    let events = format!("[{},{}]", ev(true), ev(false));
                    qmp(&qmp_sock, &format!(r#"{{"execute":"input-send-event","arguments":{{"events":{events}}}}}"#));
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                // A key held: {keydown alt} ... {keyup alt} (QEMU qcodes).
                if let Some((down, k)) = key.strip_prefix("keydown ").map(|k| (true, k)).or_else(|| key.strip_prefix("keyup ").map(|k| (false, k))) {
                    let ev = format!(r#"[{{"type":"key","data":{{"down":{down},"key":{{"type":"qcode","data":"{k}"}}}}}}]"#);
                    qmp(&qmp_sock, &format!(r#"{{"execute":"input-send-event","arguments":{{"events":{ev}}}}}"#));
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                // Mouse input: {mouse_move dx dy}, {mouse_button n}.
                if key.starts_with("mouse_") {
                    monitor(&sock, &key);
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                // "~" pauses; Enter waits a moment so a program started by
                // the line is reading before the next keys arrive.
                if key == "pause" {
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                }
                monitor(&sock, &format!("sendkey {key}"));
                std::thread::sleep(Duration::from_millis(if key == "ret" { 1000 } else { 60 }));
            }
        }
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if !monitored && start.elapsed() >= Duration::from_secs(o.monitor_at.unwrap_or(0)) {
            monitored = true;
            for cmd in o.monitor.as_deref().unwrap().split(';').map(str::trim) {
                // "sleep N" waits N seconds between commands.
                match cmd.strip_prefix("sleep ") {
                    Some(n) => std::thread::sleep(Duration::from_secs(n.parse().expect("sleep seconds"))),
                    None => monitor(&sock, cmd),
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if child.try_wait().ok().flatten().is_none() {
        if let Some(png) = &o.screenshot {
            let ppm = work.join("screen.ppm");
            monitor(&sock, &format!("screendump {}", ppm.display()));
            std::thread::sleep(Duration::from_millis(500));
            match std::fs::read(&ppm) {
                Ok(data) => png::ppm_to_png(&data, png),
                Err(e) => eprintln!("no screendump: {e}"),
            }
        }
        monitor(&sock, "quit");
        std::thread::sleep(Duration::from_millis(300));
        let _ = child.kill();
    }
    let _ = child.wait();
    if let Some(f) = feeder.as_mut() {
        let _ = f.kill();
        let _ = f.wait();
    }
    if o.headless {
        // Programs print code page 850 text: not necessarily UTF-8.
        if let Ok(log) = std::fs::read(&serial) {
            print!("{}", String::from_utf8_lossy(&log));
        }
    }
    true
}

/// QEMU key names for a string. "^X" is Ctrl+X, "{name}" a QEMU key name
/// as is (e.g. {ctrl-esc}, {alt-esc}, {down}), "{sleep}" a one second pause
/// ("{sleep N}" N seconds),
/// "{mouse_move dx dy}" / "{mouse_button n}" QEMU mouse commands,
/// "{mouse_abs x y}" an absolute pointer position (0..32767, via QMP),
/// "{touch x y}" / "{touch_up}" a finger on the touch screen (`--touch`),
/// "{wheel up|down|left|right}" a notch of the mouse wheel (via QMP),
/// "{shot NAME}" a screenshot as work/NAME.png.
fn keys(s: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut ctrl = false;
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
            v.push(name);
            continue;
        }
        // "^X" sends Ctrl+X.
        if ch == '^' && !ctrl {
            ctrl = true;
            continue;
        }
        if ctrl {
            ctrl = false;
            v.push(format!("ctrl-{}", ch.to_ascii_lowercase()));
            continue;
        }
        let k = match ch {
            'a'..='z' | '0'..='9' => ch.to_string(),
            'A'..='Z' => format!("shift-{}", ch.to_ascii_lowercase()),
            ' ' => "spc".into(),
            '\n' => "ret".into(),
            '~' => "pause".into(),
            '\\' => "backslash".into(),
            ':' => "shift-semicolon".into(),
            ';' => "semicolon".into(),
            '.' => "dot".into(),
            ',' => "comma".into(),
            '-' => "minus".into(),
            '_' => "shift-minus".into(),
            '=' => "equal".into(),
            '+' => "shift-equal".into(),
            '/' => "slash".into(),
            '?' => "shift-slash".into(),
            '*' => "shift-8".into(),
            '>' => "shift-dot".into(),
            '<' => "shift-comma".into(),
            '|' => "shift-backslash".into(),
            '"' => "shift-apostrophe".into(),
            '\'' => "apostrophe".into(),
            '%' => "shift-5".into(),
            '!' => "shift-1".into(),
            '&' => "shift-7".into(),
            '@' => "shift-2".into(),
            '#' => "shift-3".into(),
            '$' => "shift-4".into(),
            '(' => "shift-9".into(),
            ')' => "shift-0".into(),
            '[' => "bracket_left".into(),
            ']' => "bracket_right".into(),
            _ => continue,
        };
        v.push(k);
    }
    v
}

/// Run one QMP command (after the capabilities handshake).
fn qmp(sock: &Path, cmd: &str) {
    match std::os::unix::net::UnixStream::connect(sock) {
        Ok(mut s) => {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = writeln!(s, r#"{{"execute":"qmp_capabilities"}}"#);
            let _ = s.read(&mut buf);
            let _ = writeln!(s, "{cmd}");
            if let Ok(n) = s.read(&mut buf) {
                let reply = String::from_utf8_lossy(&buf[..n]);
                if reply.contains("error") {
                    eprintln!("qmp {cmd}: {reply}");
                }
            }
        }
        Err(e) => eprintln!("qmp: {e}"),
    }
}

fn monitor(sock: &Path, cmd: &str) {
    match std::os::unix::net::UnixStream::connect(sock) {
        Ok(mut s) => {
            let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = writeln!(s, "{cmd}");
            // Show what queries ("info registers", ...) answer.
            if cmd.starts_with("info") || cmd.starts_with("x ") || cmd.starts_with("xp ") {
                std::thread::sleep(Duration::from_millis(300));
                let mut out = Vec::new();
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                eprintln!("monitor {cmd}:
{}", String::from_utf8_lossy(&out));
            } else {
                let _ = s.read(&mut buf);
            }
        }
        Err(e) => eprintln!("monitor: {e}"),
    }
}

/// VMware device models: SVGA II display, backdoor port (vmmouse) and
/// SCSI controllers.
fn vmware_devices(o: &Opts, c: &mut Command) {
    if o.vmware {
        c.args(["-vga", "none", "-device", "vmware-svga", "-machine", "vmport=on"]);
    }
    if o.pvscsi.is_none() && o.pvscsi_cd.is_none() {
        return;
    }
    let hba = o.scsi_hba.as_deref().unwrap_or("pvscsi");
    c.arg("-device").arg(format!("{hba},id=scsi0"));
    if let Some(d) = &o.pvscsi {
        c.arg("-drive").arg(format!("if=none,id=sd0,format=raw,file={}", d.display()));
        c.args(["-device", "scsi-hd,bus=scsi0.0,drive=sd0,scsi-id=0"]);
    }
    if let Some(d) = &o.pvscsi_cd {
        c.arg("-drive").arg(format!("if=none,id=scd0,media=cdrom,readonly=on,format=raw,file={}", d.display()));
        c.args(["-device", "scsi-cd,bus=scsi0.0,drive=scd0,scsi-id=1"]);
    }
}

/// All files below `dir`, with their paths relative to it.
fn walk(dir: &Path, rel: &str, out: &mut image::FileList) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}\\{name}") };
        if e.path().is_dir() {
            walk(&e.path(), &r, out);
        } else {
            out.push((e.path(), r));
        }
    }
}

/// The web browser (docs/SERVO.md) and the JavaScript engine it shares with
/// other programs (docs/JAVASCRIPT.md), when userland-std/servo/web64.sh has
/// built them. On the ISO they are files of the disc, which costs a live
/// system no memory; C.IMG would.
fn web64() -> Vec<(&'static str, PathBuf)> {
    let mut list: Vec<_> = ["JSENGINE.DLL", "WEB64.EXE"].map(|f| (f, root().join("target/web64").join(f))).into();
    if list.iter().all(|(_, p)| p.exists()) {
        // Film and sound for it (docs/MEDIA64.md), with FFmpeg's licence.
        let media = ["MEDIA64.DLL", "MEDIA64.TXT"].map(|f| (f, root().join("target/media64").join(f)));
        if media.iter().all(|(_, p)| p.exists()) {
            list.extend(media);
        } else {
            eprintln!("the web browser will be silent: userland64/ffmpeg/build.sh builds MEDIA64.DLL");
        }
        return list;
    }
    eprintln!("no web browser and no JavaScript: userland-std/servo/web64.sh builds them");
    Vec::new()
}

/// Ombrine, a second browser (docs/GO.md), when userland64/ombrine/build.sh
/// has built it: a file of the disc too, with its root certificates and
/// licences.
fn ombrine() -> Vec<(&'static str, PathBuf)> {
    let list: Vec<_> = ["OMBRINE.EXE", "CACERT.PEM", "OMBRINE.TXT"].map(|f| (f, root().join("target/ombrine").join(f))).into();
    if list.iter().all(|(_, p)| p.exists()) {
        return list;
    }
    eprintln!("no Ombrine: userland64/ombrine/build.sh builds it");
    Vec::new()
}

/// What lies in the live disc's root, beside C.IMG.
fn on_disc() -> Vec<(&'static str, PathBuf)> {
    let mut list = web64();
    list.extend(ombrine());
    list
}

/// Ombrine's icon as an OS/2 icon file, for its program object (ICONFILE=:
/// it has to be on C:, the program itself is on the disc).
fn ombrine_icon() -> Option<Vec<u8>> {
    let mut images = Vec::new();
    for f in ["ICON32.PNG", "ICON16.PNG"] {
        let (_, frames) = wic::codec::decode(&std::fs::read(root().join("target/ombrine").join(f)).ok()?).ok()?;
        let p = frames.first()?.to(wic::format::BGRA32, &[])?;
        let (w, h) = (p.w as i32, p.h as i32);
        let mut img = gpi::icon::Image::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let at = y as usize * p.stride + x as usize * 4;
                let c = u32::from_le_bytes(p.data[at..at + 4].try_into().unwrap());
                // (Bottom-up, and a pixel is there or not.)
                if c >> 24 >= 0x80 {
                    img.set(x, h - 1 - y, c | gpi::icon::OPAQUE);
                }
            }
        }
        images.push(img);
    }
    Some(gpi::icon::to_array(&images))
}

/// Are the parts of the system there that take too long to be built with the
/// rest? An ISO can do without them (WebRS2 is the browser then), but one
/// for others must not lack them by accident: `iso --complete` fails.
fn parts() -> bool {
    let missing: Vec<_> = [
        ("target/mesa64/EGL.DLL", "userland64/mesa/build.sh"),
        ("target/mesa64/VULKAN.DLL", "userland64/mesa/build.sh"),
        ("target/web64/WEB64.EXE", "userland-std/servo/web64.sh"),
        ("target/web64/JSENGINE.DLL", "userland-std/servo/web64.sh"),
        ("target/media64/MEDIA64.DLL", "userland64/ffmpeg/build.sh"),
        ("target/ombrine/OMBRINE.EXE", "userland64/ombrine/build.sh"),
    ]
    .into_iter()
    .filter(|(f, _)| !root().join(f).exists())
    .collect();
    for (file, script) in &missing {
        eprintln!("the ISO lacks {file}: {script} builds it");
    }
    missing.is_empty()
}

fn iso(o: &Opts, esp: &Path) -> bool {
    let mut files = Vec::new();
    walk(esp, "", &mut files);
    let out = o.output.clone().unwrap_or_else(|| root().join("work/rs2.iso"));
    // Big modules (C.IMG) go on the disc outside the boot volume, which
    // firmware that boots the CD through El Torito may see only the start
    // of (VMware skipped the CD once a 200 MB C.IMG was in it); the loader
    // reads them through the disc's Block I/O, as \RS2\MODULES.LOC says.
    const FAR: u64 = 16 << 20;
    let is_far = |src: &Path, dest: &str| {
        let d = dest.replace('\\', "/").to_ascii_uppercase();
        d.trim_start_matches('/').starts_with("RS2/MODULES/") && std::fs::metadata(src).is_ok_and(|m| m.len() > FAR)
    };
    let (far, mut files): (Vec<_>, Vec<_>) = files.into_iter().partition(|(src, dest)| is_far(src, dest));
    let secure = out.with_extension("secure.tmp");
    let mut secure_boot = false;
    if let Some(shim) = &o.secure_boot {
        match secureboot::boot_files(&mut files, shim, &secure) {
            Ok(()) => secure_boot = true,
            Err(e) => {
                eprintln!("--secure-boot: {e}");
                return false;
            }
        }
    }
    // The boot files first.
    files.sort_by_key(|(_, dest)| {
        let d = dest.replace('\\', "/").to_ascii_uppercase();
        let d = d.trim_start_matches('/');
        if d.starts_with("EFI/") {
            0
        } else if d.starts_with("RS2/") && d.matches('/').count() == 1 {
            1
        } else {
            2
        }
    });
    let readme = b"rs2 - an OS/2 Warp 4.52 compatible operating system written in Rust.\r\n\
Boot this disc (or a USB stick it was written to) on a UEFI or BIOS machine.\r\n"
        .to_vec();
    let mut extra = vec![("README.TXT".to_string(), readme)];
    for (src, dest) in &far {
        let name = dest.rsplit(['/', '\\']).next().unwrap_or(dest).to_ascii_uppercase();
        extra.push((name, std::fs::read(src).expect("read a module")));
    }
    // After the modules: files the loader leaves alone.
    let modules = extra.len() - 1;
    for (name, p) in on_disc() {
        extra.push((name.to_string(), std::fs::read(p).expect(name)));
    }
    // MODULES.LOC at a fixed size, so that the boot volume can be built,
    // measured, and built again with the offsets in it at the same size.
    let loc_path = out.with_extension("loc.tmp");
    let bios = std::fs::read(bios_image()).ok();
    let loc_text = |offsets: &[u64]| {
        let mut t = String::new();
        for (i, (name, data)) in extra.iter().enumerate().skip(1).take(modules) {
            t.push_str(&format!("{name} {} {}\r\n", offsets[i], data.len()));
        }
        let mut b = t.into_bytes();
        assert!(b.len() <= 1024, "MODULES.LOC too long");
        b.resize(1024, b' ');
        b
    };
    let build = |loc: &[u8]| {
        let mut list = files.clone();
        if !far.is_empty() {
            std::fs::write(&loc_path, loc).expect("write MODULES.LOC");
            list.insert(0, (loc_path.clone(), "RS2/MODULES.LOC".to_string()));
        }
        // (The same size whatever the offsets are.)
        if secure_boot {
            let (seed, _) = signing_key().expect("the module signing key");
            let near = list.iter().filter_map(|(src, d)| Some((secureboot::listed(d)?, std::fs::read(src).expect("read a boot file").into())));
            let beside = extra.iter().skip(1).take(modules).map(|(n, d)| (n.clone(), d.as_slice().into()));
            let p = secure.join("SECURE.LST");
            std::fs::write(&p, secureboot::list(near.chain(beside), &seed)).expect("write SECURE.LST");
            list.insert(0, (p, "RS2/SECURE.LST".to_string()));
        }
        let mut img = image::build(&list, "RS2BOOT", 1, None);
        if secure_boot {
            secureboot::lowercase_certificate(&mut img);
        }
        img
    };
    let mut img = build(&loc_text(&vec![0; extra.len()]));
    if !far.is_empty() {
        // iso::write puts BIOSBOOT.BIN between the boot volume and these.
        let bios_sectors = bios.as_deref().map_or(0, |b| iso::bios_loader(b).len().div_ceil(2048)) as u64;
        let mut lba = 23 + img.len().div_ceil(2048) as u64 + bios_sectors;
        let mut offsets = Vec::new();
        for (_, data) in &extra {
            offsets.push(lba * 2048);
            lba += data.len().div_ceil(2048).max(1) as u64;
        }
        let again = build(&loc_text(&offsets));
        assert_eq!(again.len(), img.len(), "the boot volume changed size");
        img = again;
        let _ = std::fs::remove_file(&loc_path);
    }
    iso::write(&out, "RS2_LIVE", &img, &extra, bios.as_deref());
    if secure_boot {
        let _ = std::fs::remove_dir_all(&secure);
    }
    println!(
        "wrote {} ({} MB; boot volume {} MB{})",
        out.display(),
        std::fs::metadata(&out).map(|m| m.len() >> 20).unwrap_or(0),
        img.len() >> 20,
        if far.is_empty() { String::new() } else { format!(", {} module(s) beside it", far.len()) }
    );
    let _ = Stdio::null();
    true
}

/// The developer disk's installers (userland/devinst), not on the live
/// ISO: bin, file on the disk, whether a PM program.
const DEV_PROGRAMS: &[(&str, &str, bool)] = &[("devinst", "INSTALL.EXE", false), ("pmdevins", "SETUP.EXE", true)];

fn devdisk(o: &Opts, dir: &Path) -> bool {
    let ul = root().join("userland");
    let cargo = || Command::new(std::env::var("CARGO").unwrap_or("cargo".into()));
    let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
    if !ok(cargo().current_dir(&ul).args(["build", "--release", "-p", "devinst"]).env_remove("CARGO_TARGET_DIR")) {
        return false;
    }
    for (bin, name, pm) in DEV_PROGRAMS {
        let elf = program(ul.join("target/i686-unknown-linux-gnu/release").join(bin));
        let mut c = cargo();
        c.current_dir(root()).args(["run", "-q", "--release", "-p", "elf2lx", "--"]).arg(&elf).arg(dir.join(name));
        if *pm {
            c.arg("--pm");
            if let Some(ico) = pmwin::appicons::icon_file("PMINSTAL") {
                let path = ul.join("target/SETUP.ICO");
                std::fs::write(&path, ico).unwrap();
                c.args(["--res", "1", "1"]).arg(path);
            }
        }
        if !ok(&mut c) {
            return false;
        }
    }
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()))
        .collect();
    files.sort();
    let out = o.output.clone().unwrap_or_else(|| root().join("work/rs2-dev.iso"));
    iso::write_data(&out, "RS2_DEV", &files);
    println!("wrote {} ({} MB)", out.display(), std::fs::metadata(&out).map(|m| m.len() >> 20).unwrap_or(0));
    true
}

/// HMTEST.HLP's metafile artwork (`:artwork name='HMART.MET'.`), rs2's
/// own picture built here with crates/gpi: a sky, a sun, hills and a
/// house, as GPI orders in one segment of a PU_PELS page.
fn hmtest_metafile() -> Vec<u8> {
    use gpi::goca::{Attr, Order};
    use gpi::Point;
    let p = |x: i32, y: i32| Point { x, y };
    // CLR_ indices: 1 blue, 2 red, 5 cyan, 6 yellow, -1 black, 12 dark
    // green, 14 brown, 15 pale grey.
    let colour = |c: i32| Order::Set(Attr::Color(c));
    let filled = |c: i32, a: Point, b: Point| [colour(c), Order::Box { at: Some(a), flags: 0x40, corner: b, h: 0, v: 0 }];
    let mut o: Vec<Order> = Vec::new();
    o.extend(filled(5, p(0, 0), p(400, 300)));
    // The sun: a filled full arc.
    o.push(colour(6));
    o.push(Order::Set(Attr::Position(p(330, 240))));
    o.push(Order::BeginArea(0x40));
    o.push(Order::FullArc { at: None, mult: 30 << 16 });
    o.push(Order::EndArea);
    // Hills: an area under a curve.
    o.push(colour(12));
    o.push(Order::BeginArea(0x40));
    o.push(Order::Line { at: Some(p(0, 0)), pts: vec![p(0, 110)] });
    o.push(Order::Fillet { at: None, pts: vec![p(100, 170), p(220, 60), p(320, 150), p(400, 90)] });
    o.push(Order::Line { at: None, pts: vec![p(400, 0), p(0, 0)] });
    o.push(Order::EndArea);
    // The house: walls, a roof, a door and two windows.
    o.extend(filled(15, p(140, 40), p(260, 130)));
    o.push(colour(2));
    o.push(Order::BeginArea(0x40));
    o.push(Order::Line { at: Some(p(130, 130)), pts: vec![p(200, 185), p(270, 130), p(130, 130)] });
    o.push(Order::EndArea);
    o.extend(filled(14, p(185, 40), p(215, 95)));
    o.extend(filled(1, p(150, 95), p(175, 120)));
    o.extend(filled(1, p(225, 95), p(250, 120)));
    // Outlines and a caption.
    o.push(colour(-1));
    o.push(Order::Box { at: Some(p(140, 40)), flags: 0x20, corner: p(260, 130), h: 0, v: 0 });
    o.push(Order::Line { at: Some(p(130, 130)), pts: vec![p(200, 185), p(270, 130)] });
    o.push(Order::CharString { at: Some(p(12, 280)), moving: false, text: b"rs2 metafile artwork".to_vec() });
    let body = gpi::goca::encode_all(&o);
    let mut data = Vec::new();
    gpi::goca::encode(&Order::BeginSegment { id: 1, flags: 0x7000, len: body.len() as u32 }, &mut data);
    data.extend_from_slice(&body);
    gpi::metafile::build(&gpi::metafile::Metafile { units: gpi::xform::PU_PELS, page: (400, 300), data, ..Default::default() })
}
