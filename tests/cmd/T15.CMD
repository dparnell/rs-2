@rem external programs, arguments and search order
md p1
md p2
echo @echo p1-a [%%1] [%%2]>p1\xa.cmd
echo @echo p2-a>p2\xa.cmd
echo @echo p2-b>p2\xb.cmd
echo @echo here>xc.cmd
echo @echo p1-c>p1\xc.cmd
set OP=%PATH%
set PATH=p1;p2;%PATH%
call xa 1 2
call xb
call xc
call xc.cmd
call .\xc
call p1\xa x y
call p1\xa.cmd x y
call p1/xa x
call "p1\xa" "a b" c
call "p1\xa.cmd" z
call xa /z
call xa,b;c
call xa=b
call xa"b"
call xa.x
call xa.
call xa:b
call XA 5
call xa 6 & echo amp
xa 7 & echo not reached
