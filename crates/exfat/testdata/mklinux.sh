sq(){ awk -v a=$1 -v b=$2 'BEGIN{for(i=a;i<=b;i++)printf "%015d\n",i}'; }; sq 9 10
mkfs.exfat -L RS2EXFAT -c 4K /dev/vda 2>&1 | tail -3
mkdir -p /m && mount -t exfat /dev/vda /m && echo mounted
echo "Hello from Linux exFAT" > /m/hello.txt
mkdir -p "/m/Long Directory Name With Spaces/sub"
sq 1 12500 > /m/big.bin; sha256sum /m/big.bin
for i in $(seq 1 40); do sq $(((i-1)*256+1)) $((i*256)) >> /m/frag.bin; echo x > /m/pad$i.tmp; done; sha256sum /m/frag.bin
for i in $(seq 1 40); do rm /m/pad$i.tmp; done
for i in $(seq 1 120); do echo "file $i" > "/m/Long Directory Name With Spaces/file number $i with a long name.txt"; done
echo nested > "/m/Long Directory Name With Spaces/sub/Ünïcödé näme €.txt"
: > /m/empty.dat
printf 'MixedCase' > /m/MiXeD.TxT
ls -la /m; sync; umount /m; fsck.exfat -n /dev/vda 2>&1 | tail -3
