@ECHO OFF
SET CONTAINER_ROOT=E:\LINUX
C:\OS2\APPS\CONTAINE.EXE run --rm -v data:/d 10.0.2.2:5055/alpine sh -c "cd /d; n=0; for f in s.*; do [ -e $f ] || continue; k=${f#s.}; [ $k -gt $n ] && md5sum -c $f >/dev/null && n=$k; done; echo HAVE $n; ls; while :; do n=$((n+1)); dd if=/dev/urandom of=a.$n bs=1M count=16 2>/dev/null; md5sum a.$n > s.$n; sync; echo OK $n; rm -f a.$((n-1)) s.$((n-1)); done"
