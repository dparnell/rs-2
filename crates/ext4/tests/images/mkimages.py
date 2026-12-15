"""Build the ext2/3/4 test images with Linux's mkfs (Alpine VM).

python3 crates/ext4/tests/images/mkimages.py [vm.py dir]

Uses work/linuxvm-scripts/vm.py of the main checkout (an aarch64 Alpine
live ISO, driven over a serial socket) with its own run directory, so it
does not disturb another VM. The last image (e4c) is left with a journal
that needs recovery: the VM is killed while it is mounted. The images are
stored gzip'd (gzip -n) next to this script.
"""
import os, sys, subprocess, gzip, shutil, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPTS = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "../../../../work/linuxvm-scripts")
if not os.path.exists(os.path.join(SCRIPTS, "vm.py")):
    SCRIPTS = os.path.expanduser("~/Documents/Develoment/rs2/work/linuxvm-scripts")
sys.path.insert(0, SCRIPTS)
import vm as vmmod

run = tempfile.mkdtemp(prefix="ext4vm")
os.symlink(os.path.join(vmmod.VMDIR, "alpine.iso"), os.path.join(run, "alpine.iso"))
vmmod.VMDIR = run

IMAGES = [("e2", 8), ("e3", 16), ("e4", 32), ("e4i", 16), ("e4m", 16), ("e4c", 16)]
disks = []
for name, mb in IMAGES:
    p = os.path.join(run, name + ".img")
    with open(p, "wb") as f:
        f.truncate(mb << 20)
    disks.append(p)
script = open(os.path.join(HERE, "populate.sh"), "rb").read()
sp = os.path.join(run, "script.img")
with open(sp, "wb") as f:
    f.write(script)
    f.truncate(1 << 20)
disks.append(sp)

v = vmmod.Vm(disks=disks, log="ext4.log")
try:
    v.boot()
    v.setup()
    print(v.sh("apk add -q e2fsprogs attr util-linux-misc device-mapper 2>&1 | tail -2; modprobe ext4; modprobe ext2; modprobe dm_mod || true"))
    out = v.sh("tr -d '\\000' < /dev/vdg > /tmp/p.sh; sh /tmp/p.sh 2>&1 | tail -20", timeout=900)
    print(out)
    assert "POPULATED" in out
finally:
    v.kill()

# Second boot: check the images with e2fsck/dumpe2fs. The disks are
# read-only: the live system's nlplug-findfs mounts every disk it finds
# (looking for an apkovl), which would replay e4c's journal.
v = vmmod.Vm(disks=[d + ",readonly=on" for d in disks], log="ext4-check.log")
try:
    v.boot()
    v.setup()
    print(v.sh("apk add -q e2fsprogs e2fsprogs-extra 2>&1 | tail -2"))
    for i, (name, _) in enumerate(IMAGES[:-1]):
        print(name, v.sh(f"e2fsck -fn /dev/vd{chr(97+i)} 2>&1 | tail -3; dumpe2fs -h /dev/vd{chr(97+i)} 2>/dev/null | grep -i features"))
    print("e4c", v.sh("dumpe2fs -h /dev/vdf 2>/dev/null | grep -i -e features -e 'journal'; debugfs -R 'ls -l /' /dev/vdf 2>&1 | head -20"))
finally:
    v.kill()

for name, _ in IMAGES:
    src = os.path.join(run, name + ".img")
    subprocess.check_call(["gzip", "-n", "-9", "-f", src])
    shutil.copy(src + ".gz", os.path.join(HERE, name + ".img.gz"))
print("done", run)
