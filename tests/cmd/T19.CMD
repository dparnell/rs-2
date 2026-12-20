@rem parameters and file names
call s1 "a,b" c=d;e
call s1 a""b
call s1 /a/b
call s1 %%a
call s1 a	b
call s1 "" x
call s1 a>o1
type o1
call s1 >o2 a b
type o2
for %%a in (s1 s2.cmd) do echo [%%a]
for %%a in (*.cmd) do @if %%a==S1.CMD echo found
for %%a in (a-b a+b a.b a/b a\b "x" 'y') do @echo %%a
for %%a in (a b) do set FV=%%a
echo %FV%
for %%a in (x y) do @call s1 %%a
set
set path >nul
echo %path%>nul
echo %0 %9
cd .
cd "."
cd %1
cd /
dir/w/b s1.cmd
dir/b/l s1.cmd
type s1.cmd s2.cmd >o3
type o3
type s1.cmd | find "echo"
type *.non
copy s1.cmd+,, o4
copy s1.cmd+nosuch o5
dir /b o5
copy nosuch+s1.cmd o6
dir /b o6
md "a b"
copy s1.cmd "a b"
dir /b "a b"
cd "a b"
cd
cd ..
cd a b
cd
rd "a b"
set dircmd=/b
dir s1.cmd
set dircmd=
dir up s1.cmd
del "a b\*.*" /n
rd "a b"
del *.non
del s1.cmd, s2.cmd
dir /b s*.cmd
ren s3.cmd *.ren
ren s4.cmd ?x.*
dir /b s* ?x.*
del s5.cmd s6.cmd /p <nul
