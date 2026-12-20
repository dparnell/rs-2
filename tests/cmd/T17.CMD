@rem more commands
cmd /c echo a & echo b
cmd /c "echo a & echo b"
cmd /c "echo a" & echo b
cmd /c nosuch
cmd /c echo "q"
cmd /s /c echo s < i3.txt
cmd /q /c echo q < i3.txt
cmd /x /c echo x < i3.txt
cmd /cecho y < i3.txt
cmd/c echo z < i3.txt
cmd /c < i3.txt
cmd /c s4
cmd /c s1 a b
cmd /c for %%a in (1 2) do @echo %%a
cmd nosuch /c x < i3.txt
cmd echo w < i3.txt
@rem (EXIT n: see T90)
@ver >nul
shift x
endlocal x
setlocal x
extproc x
:label & echo x
echo [%ERRORLEVEL%]
type
md zz
copy s1.cmd zz >nul
ren zz\s1.cmd zz\s2.cmd
ren zz\s1.cmd s2.cmd
dir /b zz
attrib +r zz\s2.cmd >nul
del zz\s2.cmd
copy s1.cmd zz\s2.cmd
ren zz\s2.cmd s3.cmd
rd zz
attrib -r zz\*.* >nul
echo y | del zz
dir /b zz
echo n | del zz\*.*
move s1.cmd zz
dir /b zz
move zz\s1.cmd .
move s1.cmd s1x.cmd
dir /b s1*
move s1x.cmd s1.cmd
copy s1.cmd + s2.cmd
type s1.cmd
copy s3.cmd t3.cmd /b
copy s3.cmd/b t4.cmd
copy s2.cmd + s3.cmd zz\sum
type zz\sum
copy s2.cmd +s3.cmd + s4.cmd zz\sum3
copy *.cmd zz\all >nul
copy s3.cmd zz\*.bak
copy s?.cmd zz\*.bak
dir /b zz
del zz\*.* /n
del s3.cmd s4.cmd nosuch
dir /b s?.cmd
