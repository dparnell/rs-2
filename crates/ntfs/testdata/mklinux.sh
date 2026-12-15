sq(){ awk -v a=$1 -v b=$2 'BEGIN{for(i=a;i<=b;i++)printf "%015d\n",i}'; }; sq 9 10
mkntfs -F -Q -L RS2NTFS -c 4096 /dev/vda 2>&1 | tail -2
mkdir -p /m && ntfs-3g /dev/vda /m -o windows_names && echo mounted
echo "Hello from Linux NTFS" > /m/hello.txt
mkdir -p "/m/Long Directory Name With Spaces/sub"
sq 1 18750 > /m/big.bin; sha256sum /m/big.bin
for i in $(seq 1 30); do sq $(((i-1)*256+1)) $((i*256)) >> /m/frag.bin; head -c 4096 /dev/zero > /m/pad$i.tmp; done; sha256sum /m/frag.bin
for i in $(seq 1 30); do rm /m/pad$i.tmp; done
for i in $(seq 1 150); do echo "file $i" > "/m/Long Directory Name With Spaces/file number $i with a long name.txt"; done
echo nested > "/m/Long Directory Name With Spaces/sub/Ünïcödé näme €.txt"
: > /m/empty.dat
printf 'MixedCase' > /m/MiXeD.TxT
echo short > /m/longfilename.text; setfattr -n system.ntfs_dos_name -v LONGFI~1.TEX /m/longfilename.text; ls /m
sq 1 512 > /tmp/s512; dd if=/tmp/s512 of=/m/sparse.bin bs=4096 count=2 seek=100 2>/dev/null; truncate -s 2000000 /m/sparse.bin; sha256sum /m/sparse.bin; du -k /m/sparse.bin
mkdir /m/comp; setfattr -n system.ntfs_attrib_be -v 0x00000810 /m/comp; getfattr -e hex -n system.ntfs_attrib_be /m/comp
yes "compressible text line for NTFS LZNT1 compression test" | head -c 200000 > /m/comp/text.txt; sq 1 1250 >> /m/comp/text.txt; sha256sum /m/comp/text.txt
echo withea > /m/ea.txt; setfattr -n system.ntfs_ea -v 0x1c000000000909002e4c4f4e474e414d4500fdff050068656c6c6f0014000000000803005253322e544553540078797a /m/ea.txt 2>&1; getfattr -e hex -n system.ntfs_ea /m/ea.txt
echo secret > /m/enc.txt; setfattr -n system.ntfs_attrib_be -v 0x00004020 /m/enc.txt 2>&1; getfattr -e hex -n system.ntfs_attrib_be /m/enc.txt
for i in $(seq 1 300); do { sq $i $i; yes | head -c 4080; } >> /m/frag2.bin; yes | head -c 4096 >> /m/filler.tmp; done; rm /m/filler.tmp; sha256sum /m/frag2.bin
mkdir /m/links; sq 1 1000 > /m/links/target.txt; for i in $(seq 1 20); do ln /m/links/target.txt "/m/links/hard link number $i with a name long enough to fill the record quickly.txt"; done; ls /m/links | wc -l
echo hid > /m/hidden.txt; setfattr -n system.ntfs_attrib_be -v 0x00000022 /m/hidden.txt
ls -la /m /m/comp; sync; umount /m; ntfsfix -n /dev/vda 2>&1 | tail -3; ntfsinfo -m /dev/vda 2>&1 | head -30
