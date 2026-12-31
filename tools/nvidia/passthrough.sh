#!/usr/bin/env bash
# rs2 in a virtual machine with a real NVIDIA card (docs/NVIDIA.md), on a
# Linux host with KVM and an IOMMU. Works with Secure Boot on: only the
# host is checked, the VM's own firmware is not.
#
#   passthrough.sh check               look at the PC, change nothing
#   sudo passthrough.sh run ISO [BDF]  start rs2 with the card, print its log
#   passthrough.sh run ISO [BDF]       the same without root, once a run as
#                                      root (or the start of Linux) gave the
#                                      card to vfio-pci and you may use its
#                                      /dev/vfio/GROUP and lock 2 GB of memory
#   sudo passthrough.sh take [BDF]     only that: the card to vfio-pci, and
#                                      you may use it, also over ssh, until
#                                      Linux restarts
#   passthrough.sh fake ISO            the same VM with a stand-in for the
#                                      card (any host; tests the VM only)
#
# RS2_SECONDS: the most the VM runs (60; it stops earlier once rs2 is up).
# RS2_UNTIL: "up" is when the log has this ("first program started").
# RS2_SHOW=1: a window on the desktop, until rs2 is shut down in it. It has
#             no way to be closed: that would end the VM with the card's
#             firmware running (below). Its size: video=1920x1080 on rs2's
#             command line.
#             RS2_MONITOR: where QEMU's monitor is (none), for tests.
# RS2_MEMORY: the VM's (2G).
#
# A card whose firmware (GSP-RM) still runs when the VM ends may not come
# back from its reset, which has hung the host. So `run` waits for rs2 to
# end it: have rs2 power off (poweroff=SECONDS on its command line, below
# RS2_SECONDS, or SETBOOT /B).
#
# RS2_SHOT=FILE: the VM's screen as a picture (PPM), once rs2 is up.
# RS2_LOG: where the serial log goes (./rs2-nvidia.log).
#
# `run` takes a card no driver uses. It never takes one from nouveau or
# NVIDIA's driver, which can hang the host: `check` says how to start
# Linux so that they leave it alone.
set -euo pipefail

SYS=/sys/bus/pci/devices
die() { echo "passthrough: $*" >&2; exit 1; }
attr() { cat "$SYS/$1/$2" 2>/dev/null || true; }
driver() { local l; l=$(readlink "$SYS/$1/driver" 2>/dev/null) && basename "$l" || echo none; }

cards() {
    local d
    for d in "$SYS"/*; do
        [ -e "$d/vendor" ] || continue
        d=${d##*/}
        [ "$(attr "$d" vendor)" = 0x10de ] || continue
        case $(attr "$d" class) in 0x03*) echo "$d" ;; esac
    done
}

# The devices of a card's IOMMU group, without PCI bridges.
group() {
    local d
    [ -e "$SYS/$1/iommu_group" ] || return 0
    for d in "$SYS/$1/iommu_group/devices"/*; do
        d=${d##*/}
        case $(attr "$d" class) in 0x0604*) ;; *) echo "$d" ;; esac
    done
}

firmware() {
    local p
    for p in \
        "/usr/share/OVMF/OVMF_CODE_4M.fd /usr/share/OVMF/OVMF_VARS_4M.fd" \
        "/usr/share/edk2/x64/OVMF_CODE.4m.fd /usr/share/edk2/x64/OVMF_VARS.4m.fd" \
        "/usr/share/edk2/ovmf/OVMF_CODE.fd /usr/share/edk2/ovmf/OVMF_VARS.fd" \
        "/usr/share/OVMF/OVMF_CODE.fd /usr/share/OVMF/OVMF_VARS.fd" \
        "/opt/homebrew/share/qemu/edk2-x86_64-code.fd /opt/homebrew/share/qemu/edk2-i386-vars.fd"; do
        # shellcheck disable=SC2086
        set -- $p
        if [ -r "$1" ] && [ -r "$2" ]; then CODE=$1 VARS=$2; return 0; fi
    done
    return 1
}

check() {
    [ "$(uname)" = Linux ] || die "check needs the Linux host"
    local ok=1 list c d drv boot=0
    [ -e /dev/kvm ] && echo "KVM: yes" || { echo "KVM: NO (switch on VT-x or AMD-V in the PC's setup)"; ok=0; }
    if [ -n "$(ls -A /sys/kernel/iommu_groups 2>/dev/null)" ]; then echo "IOMMU: on"; else
        echo "IOMMU: OFF (switch on VT-d or AMD-Vi/IOMMU in the PC's setup; on Intel also start Linux with intel_iommu=on)"; ok=0; fi
    command -v qemu-system-x86_64 >/dev/null && echo "QEMU: yes" || { echo "QEMU: NO (Ubuntu: apt install qemu-system-x86 ovmf)"; ok=0; }
    firmware && echo "UEFI for the VM: $CODE" || { echo "UEFI for the VM: NO (Ubuntu: package ovmf)"; ok=0; }
    list=$(cards)
    [ -n "$list" ] || { echo "No NVIDIA card found."; return 1; }
    for c in $list; do
        drv=$(driver "$c")
        echo "Card $c: 10de:$(attr "$c" device | cut -c3-), driver $drv, the PC's first screen: $([ "$(attr "$c" boot_vga)" = 1 ] && echo yes || echo no)"
        for d in $(group "$c"); do
            [ "$d" != "$c" ] || continue
            if [ "${d%.*}" = "${c%.*}" ]; then echo "  goes with it: $d ($(driver "$d"))"; else
                echo "  IN THE WAY, in the same IOMMU group: $d ($(driver "$d")); try the card in another slot"; ok=0; fi
        done
        if [ "$drv" != none ] && [ "$drv" != vfio-pci ]; then ok=0; echo "  $drv uses it: restart Linux with the line below"; fi
        if [ "$(attr "$c" boot_vga)" = 1 ]; then boot=1; fi
    done
    if [ $ok = 1 ]; then echo "Ready."; return; fi
    echo
    echo "Kernel command line (press e in GRUB, add to the line that starts with 'linux'):"
    echo "  intel_iommu=on iommu=pt module_blacklist=nouveau,nova_core,nvidia,nvidia_drm,nvidia_modeset,nvidia_uvm$([ $boot = 1 ] && echo ' initcall_blacklist=sysfb_init')"
    [ $boot = 0 ] || echo "The NVIDIA card is the first screen: with this it stays black. Use the processor's own graphics, or work over ssh."
    return 1
}

# Take a device from its driver. Linux waits, without an end, until every
# program has closed a sound card; the desktop's sound server keeps them open.
release() {
    local pid i
    echo "$1" > "$SYS/$1/driver/unbind" & pid=$!
    for ((i = 0; i < 30; i++)); do
        kill -0 $pid 2>/dev/null || break
        sleep 0.1
    done
    if kill -0 $pid 2>/dev/null; then
        echo "Waiting: programs still use $1 ($(driver "$1")). If it is the card's sound, restart"
        echo "the desktop's sound server, as yourself in another terminal; this then goes on:"
        echo "  systemctl --user restart wireplumber pipewire pipewire-pulse"
    fi
    wait $pid || die "$1 could not be taken from its driver"
}

# Give the card and its other functions (sound, USB) to vfio-pci.
bind() {
    local d drv
    [ -e "$SYS/$1" ] || die "no device $1"
    [ "$(attr "$1" vendor)" = 0x10de ] || die "$1 is not an NVIDIA card"
    [ -e "$SYS/$1/iommu_group" ] || die "the IOMMU is off (see: passthrough.sh check)"
    # Look at all of them before anything changes.
    for d in $(group "$1"); do
        [ "${d%.*}" = "${1%.*}" ] || die "$d shares the card's IOMMU group (see: passthrough.sh check)"
        drv=$(driver "$d")
        case $drv in none | vfio-pci | snd_hda_intel | xhci_hcd | xhci_pci | i2c-nvidia-gpu | nvidia-gpu) ;;
        *) die "$drv uses $d (see: passthrough.sh check)" ;; esac
    done
    if [ "$(id -u)" != 0 ]; then
        for d in $(group "$1"); do
            [ "$(driver "$d")" = vfio-pci ] || die "run needs root: $d is not with vfio-pci yet"
        done
        d=/dev/vfio/$(basename "$(readlink "$SYS/$1/iommu_group")")
        [ -r "$d" ] && [ -w "$d" ] || die "run needs root, or: sudo chown $(id -un) $d"
        d=$(ulimit -l)
        [ "$d" = unlimited ] || [ "$d" -gt 2300000 ] || die "run needs root, or a higher limit for locked memory (ulimit -l is $d KB)"
        return
    fi
    modprobe vfio-pci
    for d in $(group "$1"); do
        [ "$(driver "$d")" = vfio-pci ] && continue
        echo vfio-pci > "$SYS/$d/driver_override"
        [ ! -e "$SYS/$d/driver" ] || release "$d"
        echo "$d" > /sys/bus/pci/drivers_probe
        [ "$(driver "$d")" = vfio-pci ] || die "vfio-pci did not take $d (see: dmesg)"
    done
}

firmware_runs() { grep -aq "GSP-RM IS UP" "$1" && ! grep -aqE "GSP-RM has ended|GSP-RM's end FAILED" "$1"; }

start() {
    local iso=$1 log=${RS2_LOG:-rs2-nvidia.log} tmp pid i
    shift
    [ -r "$iso" ] || die "no ISO at '$iso'"
    firmware || die "no UEFI firmware for the VM (Ubuntu: package ovmf)"
    tmp=$(mktemp -d)
    # shellcheck disable=SC2064
    trap "rm -rf '$tmp'" EXIT
    cp "$VARS" "$tmp/vars.fd"
    chmod u+w "$tmp/vars.fd"
    # The VM's screen is QEMU's own; the card sits behind a PCI Express port
    # as on a board. The fw_cfg entry leaves room for a 32 GB BAR.
    set -- qemu-system-x86_64 -machine q35 -m "${RS2_MEMORY:-2G}" -smp 4 -no-reboot \
        -drive "if=pflash,format=raw,readonly=on,file=$CODE" \
        -drive "if=pflash,format=raw,file=$tmp/vars.fd" \
        -fw_cfg name=opt/ovmf/X-PciMmio64Mb,string=131072 \
        -cdrom "$iso" -vga none -device VGA,vgamem_mb=64 -rtc base=localtime -serial "file:$log" \
        -device pcie-root-port,id=rp1,chassis=1,slot=1 "$@"
    : > "$log"
    if [ "${RS2_SHOW:-0}" = 1 ]; then
        # A tablet: the pointer goes in and out of the window by itself.
        # Asleep, the PC may lose the card.
        command -v kde-inhibit > /dev/null && set -- kde-inhibit --power "$@"
        "$@" -display sdl,window-close=off -monitor "${RS2_MONITOR:-none}" -name rs2 \
            -device qemu-xhci -device usb-tablet || die "QEMU failed"
        if firmware_runs "$log"; then echo "passthrough: rs2 did not end the card's firmware; the card may need Linux restarted" >&2; fi
    else
        # QEMU's monitor on a pair of pipes, for the picture.
        mkfifo "$tmp/monitor.in" "$tmp/monitor.out"
        "$@" -display none -chardev "pipe,id=mon,path=$tmp/monitor" -mon chardev=mon & pid=$!
        # shellcheck disable=SC2064
        trap "kill $pid 2>/dev/null || true; rm -rf '$tmp'" EXIT
        for ((i = 0; i < ${RS2_SECONDS:-60}; i++)); do
            kill -0 $pid 2>/dev/null || { wait $pid || die "QEMU failed"; break; }
            # The card is looked at before the first program starts.
            if grep -aqE "${RS2_UNTIL:-first program started}" "$log"; then sleep 3; break; fi
            sleep 1
        done
        if [ -n "${RS2_SHOT:-}" ] && kill -0 $pid 2>/dev/null; then
            echo "screendump $tmp/shot.ppm" > "$tmp/monitor.in"
            sleep 2
            mv "$tmp/shot.ppm" "$RS2_SHOT" || echo "passthrough: no picture" >&2
        fi
        while kill -0 $pid 2>/dev/null && firmware_runs "$log"; do
            if ((i++ >= ${RS2_SECONDS:-60} + 60)); then
                echo "passthrough: rs2 did not end the card's firmware; the card may need Linux restarted" >&2
                break
            fi
            sleep 1
        done
        kill $pid 2>/dev/null || true
        wait $pid 2>/dev/null || true
    fi
    echo "Whole log: $log. The card in it:"
    grep -aE "nvgpu|NVGPU|^pci [0-9a-f:.]+ 10de|panic|PANIC" "$log" || echo "(nothing)"
}

pick() {
    card=${1:-$(cards)}
    [ -n "$card" ] || die "no NVIDIA card found"
    [ "$(wc -w <<< "$card")" -eq 1 ] || die "more than one card, name one: $(echo $card)"
    case $card in ????:*) ;; *) card=0000:$card ;; esac
}

case ${1:-} in
check) check ;;
run)
    [ $# -ge 2 ] || die "run needs the ISO"
    pick "${3:-}"
    bind "$card"
    # rombar=0: the VM's UEFI must not start the card's own screen driver.
    # The module reads the VBIOS through the registers instead.
    start "$2" -accel kvm -cpu host -device "vfio-pci,host=$card,bus=rp1,rombar=0"
    ;;
take)
    [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] || die "take is for sudo"
    pick "${2:-}"
    bind "$card"
    chown "$SUDO_USER" "/dev/vfio/$(basename "$(readlink "$SYS/$card/iommu_group")")"
    # QEMU locks the VM's memory: for new ssh logins from now on.
    if pid=$(pgrep -o -x sshd); then prlimit --pid "$pid" --memlock=unlimited; fi
    echo "$card is ready for $SUDO_USER"
    ;;
fake)
    [ $# -ge 2 ] || die "fake needs the ISO"
    start "$2" -accel kvm -accel tcg -cpu max -device pci-testdev,bus=rp1,membar=32G
    ;;
*) sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2 ;;
esac
