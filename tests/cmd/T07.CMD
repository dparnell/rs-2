@rem SET, SETLOCAL, PATH, PROMPT
set AX=1
echo %AX%
set ax=2
echo %AX%
set AX
set AX=
echo [%AX%]
set A B=space name
echo %A B%
set AX= lead
echo [%AX%]
set AX =trail
echo [%AX%] [%AX %]
set AX="q v"
echo %AX%
set AX=val   
echo [%AX%]
set
set NOEQ
set AX=1
setlocal
set AX=2
md d1
cd d1
echo %AX%
cd
endlocal
echo %AX%
cd
endlocal
setlocal
setlocal
set AX=3
endlocal
echo %AX%
cmd /c set AX=9
echo %AX%
path
path c:\os2;c:\
path
set PATH
path ;
path
set PATH=C:\OS2
path=C:\A;C:\B
path
dpath
dpath c:\os2
dpath
dpath ;
dpath
prompt $n$g
echo x
prompt [$q$l$g$b$$$a$c$f$s$h]
echo x
prompt ($r)$p$g
echo x
prompt
echo x
prompt ($r)$p$g
set X=1&echo a
echo [%X%]
set Y=1 & echo a
echo [%Y%]
set beginlibpath=c:\x
set beginlibpath
echo %beginlibpath%
set beginlibpath=
