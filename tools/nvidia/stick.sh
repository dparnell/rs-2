#!/usr/bin/env bash
# Ubuntu's live image with rs2 on it, for a PC with an NVIDIA card whose own
# system stays as it is (docs/NVIDIA.md). Secure Boot can stay on: Ubuntu's
# signed files are not changed, only the menu and new files in /rs2.
#
#   stick.sh UBUNTU.iso RS2.iso KEY.pub OUT.iso     (Linux with xorriso)
#
# KEY.pub: the ssh key that may log in once live.sh has run on the PC.
set -euo pipefail

die() { echo "stick: $*" >&2; exit 1; }
[ $# = 4 ] || { sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2; }
for f in "$1" "$2" "$3"; do [ -r "$f" ] || die "no file '$f'"; done
[ ! -e "$4" ] || die "$4 is there already"
ssh_key=$(cat "$3")
case $ssh_key in ssh-*\ * | ecdsa-*\ *) ;; *) die "$3 is not a public ssh key" ;; esac
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

xorriso -osirrox on -indev "$1" -extract /boot/grub/grub.cfg "$tmp/old.cfg" 2> "$tmp/err" || { cat "$tmp/err"; die "no Ubuntu menu in $1"; }
grep -q '/casper/vmlinuz' "$tmp/old.cfg" || die "the menu in $1 is not the one of Ubuntu's live image"
# fsck.mode=skip: the check at the start would complain about the new menu.
cat > "$tmp/entry" <<'M'
menuentry "rs2: Ubuntu that leaves the NVIDIA card alone" {
	set gfxpayload=keep
	linux	/casper/vmlinuz intel_iommu=on iommu=pt module_blacklist=nouveau,nova_core,nova_drm,nvidia,nvidia_drm,nvidia_modeset,nvidia_uvm fsck.mode=skip ---
	initrd	/casper/initrd
}
M
awk -v entry="$tmp/entry" '!done && /^menuentry/ { while ((getline l < entry) > 0) print l; done = 1 } { print }' "$tmp/old.cfg" > "$tmp/grub.cfg"
grep -q '^menuentry "rs2' "$tmp/grub.cfg" || die "no place for the menu entry"

cp "$3" "$tmp/key.pub"
xorriso -indev "$1" -outdev "$4" -boot_image any replay -compliance no_emul_toc \
    -map "$tmp/grub.cfg" /boot/grub/grub.cfg \
    -map "$here/live.sh" /rs2/live.sh -map "$here/passthrough.sh" /rs2/passthrough.sh \
    -map "$2" /rs2/rs2-nvidia.iso -map "$tmp/key.pub" /rs2/key.pub 2> "$tmp/err" || { tail -20 "$tmp/err"; die "xorriso failed"; }
echo "$4: ready to be written to a USB stick"
