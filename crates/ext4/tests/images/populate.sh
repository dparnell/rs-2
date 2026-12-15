# Runs inside the Alpine VM (see mkimages.py). Builds the ext2/3/4 test
# images on /dev/vda../dev/vdf. Content is deterministic: the Rust tests
# (crates/ext4/src/tests.rs) regenerate what they expect.
set -e
export TZ=UTC
M=/mnt/t
mkdir -p $M

common() {
  printf 'Hello from Linux\n' > $M/hello.txt
  printf 'upper\n' > $M/README
  printf 'lower\n' > $M/readme
  printf 'mixed\n' > $M/Mixed.Case.Name.txt
  printf 'utf8\n' > "$M/$(printf 'Gr\303\274\303\237e.txt')"
  mkdir -p $M/dir/sub
  printf 'deep\n' > $M/dir/sub/deep.txt
  seq 1 60000 > $M/seq.txt
  truncate -s 40M $M/sparse.bin
  printf START | dd of=$M/sparse.bin bs=1 conv=notrunc 2>/dev/null
  printf END | dd of=$M/sparse.bin bs=1 seek=$((40*1024*1024-3)) conv=notrunc 2>/dev/null
  mkdir $M/many
  i=0
  while [ $i -lt 600 ]; do printf 'file %d\n' $i > $M/many/f$(printf %04d $i); i=$((i+1)); done
  ln -s hello.txt $M/link-fast
  ln -s dir/sub/../../$(printf 'x%.0s' $(seq 1 100)) $M/link-slow
  mkfifo $M/fifo
  : > $M/empty.txt
  printf 'hi' > $M/tiny.txt
  setfattr -n user.comment -v 'a comment' $M/hello.txt
  setfattr -n user.big -v "$(seq 1 700 | tr -d '\n' | head -c 600)" $M/seq.txt
  setfattr -n trusted.hidden -v secret $M/hello.txt || true
  touch -d '2020-01-02 03:04:05' $M/hello.txt
}

# ext2, 1 KB blocks: block maps up to double indirect
mkfs.ext2 -q -F -b 1024 -L e2 /dev/vda
mount -t ext2 /dev/vda $M; common; umount $M

# ext3, 1 KB blocks, 32-bit descriptors, htree directories
mkfs.ext3 -q -F -b 1024 -L e3 /dev/vdb
mount -t ext3 /dev/vdb $M; common; umount $M

# ext4, 4 KB blocks, 64-bit, metadata_csum, ea_inode
mkfs.ext4 -q -F -b 4096 -I 256 -O ea_inode -L e4 /dev/vdc
mount -t ext4 /dev/vdc $M; common
seq 1 120000 > $M/holes.bin
i=0
while [ $i -lt 180 ]; do fallocate -p -o $((i*4096)) -l 4096 $M/holes.bin; i=$((i+2)); done
fallocate -l 1M $M/prealloc.bin
setfattr -n user.huge -v "$(seq 1 3000 | tr -d '\n' | head -c 10000)" $M/tiny.txt
umount $M

# ext4, 2 KB blocks, inline data
mkfs.ext4 -q -F -b 2048 -I 256 -O inline_data -L e4i /dev/vdd
mount -t ext4 /dev/vdd $M; common
mkdir $M/idir; printf a > $M/idir/a; printf b > $M/idir/b
umount $M

# ext4, 1 KB blocks, meta_bg, many groups
mkfs.ext4 -q -F -b 1024 -g 256 -N 2048 -O meta_bg,^resize_inode -L e4m /dev/vde
mount -t ext4 /dev/vde $M; common; umount $M

# ext4 left with a journal to recover: built through a device-mapper
# linear device whose table is swapped for an error target at the end, so
# nothing after the last fsync reaches the disk (a crash).
N=$(blockdev --getsz /dev/vdf)
dmsetup create crash --table "0 $N linear /dev/vdf 0"
D=/dev/mapper/crash
mkfs.ext4 -q -F -b 4096 -I 256 -L e4c $D
mount -t ext4 -o commit=1,nodelalloc $D $M
printf 'before\n' > $M/before.txt
umount $M
sysctl -w vm.dirty_writeback_centisecs=0 >/dev/null
sysctl -w vm.dirty_expire_centisecs=999999 >/dev/null
mount -t ext4 -o commit=1,nodelalloc $D $M
mkdir $M/gone
i=0
while [ $i -lt 300 ]; do printf 'gone %d\n' $i > $M/gone/g$(printf %04d $i); i=$((i+1)); done
sync $M/gone/g0000
sleep 2
rm -r $M/gone
mkdir $M/crash
i=0
while [ $i -lt 50 ]; do printf 'crash %d\n' $i > $M/crash/c$i; i=$((i+1)); done
seq 1 10000 > $M/crash/seq.txt
dd if=/dev/zero bs=4096 count=64 2>/dev/null | tr '\0' 'R' > $M/reuse.bin
sync $M/crash/seq.txt $M/reuse.bin $M/crash/c49
sleep 3
dmsetup suspend --noflush --nolockfs crash
dmsetup load crash --table "0 $N error"
dmsetup resume crash
echo POPULATED
