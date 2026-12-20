@rem DIR
echo 1>bb.txt
echo 22>aa.txt
echo 333>cc.doc
echo 4>noext
echo 5>"long file name.text"
md dd
md zz.dir
echo 6>dd\in.txt
attrib +r aa.txt >nul
attrib +h cc.doc >nul
dir
dir *.txt
dir /w
dir /b
dir /f
dir /n
dir /l
dir /s
dir /b /s
dir /f /s
dir /b /l
dir /o
dir /on
dir /o-n
dir /oe
dir /o:s
dir /og
dir /ogn
dir /a
dir /a:d
dir /a:-d
dir /ah
dir /a:h /b
dir /b /ad
dir /b /a-d
dir /ar
dir /v
dir /w *.txt
dir dd
dir dd\
dir dd\*.*
dir .
dir ..
dir nosuch
dir nosuch /b
dir nosuch\x
dir *.txt *.doc
dir /b aa.txt bb.txt
dir /b *.
dir /b *
dir /b *.*
dir .txt
dir q:
dir "long file name.text"
dir long*
dir *.txt/b
dir/w
dir /n /w
dir /f /b
dir /x
dir /a /w
dir /p /b
dir aa.txt, bb.txt
dir /v /a cc.doc
dir dd zz.dir
dir /b dd zz.dir
dir /s in.txt
dir /s nosuch
dir /s /b in.txt
dir /od /b
dir /w dd
dir /a:d /b /s
dir zz.dir\nosuch
dir aa.txt nosuch
dir nosuch aa.txt
