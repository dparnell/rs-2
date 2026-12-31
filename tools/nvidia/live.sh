#!/usr/bin/env bash
# On a PC started from the stick that stick.sh makes (docs/NVIDIA.md):
#
#   sudo bash /cdrom/rs2/live.sh
#
# Gets Ubuntu's live system ready for rs2 with the PC's NVIDIA card: QEMU,
# ssh for the key on the stick (no passwords), no sleep, and the card given to
# vfio-pci. All of it is in memory: the PC's disks are not touched, and it is
# gone when Linux restarts.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
die() { echo "live: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] || die "start it with: sudo bash $0"
[ "$(findmnt -no SOURCE /)" = /cow ] || [ "${RS2_ANYWHERE:-0}" = 1 ] ||
    die "this is not Ubuntu's live system; it would change the installed one"
home=$(getent passwd "$SUDO_USER" | cut -d: -f6)
work=$home/rs2-nvgsp

echo "1. No sleep: the card may not come back from it"
systemctl mask --quiet --runtime sleep.target suspend.target hibernate.target hybrid-sleep.target

echo "2. The network"
for ((i = 0; ; i++)); do
    if getent hosts archive.ubuntu.com > /dev/null; then break; fi
    [ $i != 0 ] || echo "   Not connected: choose the WLAN at the top right of the screen. Waiting."
    [ $i -lt 150 ] || die "no network; connect it and start this again"
    sleep 2
done

echo "3. QEMU and ssh (a few minutes)"
export DEBIAN_FRONTEND=noninteractive
# Before ssh is there: only the key may come in, and it may lock the VM's memory.
# The whole file: cloud-init has made one with "PasswordAuthentication yes" and
# nothing else, and Ubuntu's package would keep that.
mkdir -p /etc/ssh
cat > /etc/ssh/sshd_config <<'C'
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
UsePAM yes
Subsystem sftp /usr/lib/openssh/sftp-server
C
echo "$SUDO_USER - memlock unlimited" > /etc/security/limits.d/rs2.conf
install -d -m 700 -o "$SUDO_USER" -g "$SUDO_USER" "$home/.ssh"
install -m 600 -o "$SUDO_USER" -g "$SUDO_USER" "$HERE/key.pub" "$home/.ssh/authorized_keys"
{ apt-get -q update && apt-get -qy install --no-install-recommends qemu-system-x86 ovmf openssh-server; } > /tmp/rs2-apt.log 2>&1 ||
    { tail -5 /tmp/rs2-apt.log; die "the packages were not installed (all of it: /tmp/rs2-apt.log)"; }
systemctl restart ssh

echo "4. rs2's files, to $work"
install -d -o "$SUDO_USER" -g "$SUDO_USER" "$work"
for f in passthrough.sh rs2-nvidia.iso; do
    install -m 755 -o "$SUDO_USER" -g "$SUDO_USER" "$HERE/$f" "$work/$f"
done

echo "5. The PC"
ready=1
bash "$work/passthrough.sh" check || ready=0
if [ $ready = 1 ]; then
    echo
    echo "6. The card"
    bash "$work/passthrough.sh" take || ready=0
fi

echo
echo "From another computer:"
for a in $(hostname -I); do case $a in *:*) ;; *) echo "  ssh $SUDO_USER@$a" ;; esac; done
if [ $ready = 1 ]; then echo "READY. Leave the laptop on, plugged in, with the lid open."; else
    echo "NOT READY: see above. ssh works, so the rest can be looked at from there."; exit 1; fi
