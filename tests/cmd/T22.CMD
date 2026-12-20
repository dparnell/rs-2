@rem Ctrl+Z in COPY, SETLOCAL's end, exit codes of batch files
copy i4.txt+i4.txt x1
copy /b i4.txt+i4.txt x2
copy /a i4.txt x3
copy i4.txt x4
copy i4.txt /b + i4.txt /b x5
dir x?
type x2
echo @setlocal>a.cmd
echo @set ZZ=1>>a.cmd
set ZZ=0
call a
echo [%ZZ%]
echo @setlocal>b.cmd
echo @set ZZ=2>>b.cmd
echo @c>>b.cmd
echo @echo [%%ZZ%%] %%1 [%%*]>c.cmd
call b x
echo [%ZZ%]
echo @type nosuch>d.cmd
echo @echo after>>d.cmd
cmd /c d && echo ok
cmd /c d || echo failed
echo @echo first>e.cmd
echo @type nosuch>>e.cmd
cmd /c e && echo ok
cmd /c e || echo failed
call d && echo ok
call e || echo failed
call s1 a b >f1
type f1
(call s1 c & call s1 d) >f2
type f2
echo @shift>g.cmd
echo @echo [%%0] [%%1]>>g.cmd
echo @exit>>g.cmd
cmd /c g a b
@rem (EXIT: see T90)
@ver >nul
setlocal
set ZZ=5
endlocal
echo [%ZZ%]
endlocal
echo %*
echo %ZZ%ZZ% %%ZZ%%
if [%NOSUCH%]==[] echo empty
if exist i?.txt echo wild
for %%f in (i1.txt x1 nosuch.*) do @echo %%f
echo @goto end>h.cmd
echo @echo skipped>>h.cmd
echo :end>>h.cmd
call h
call h | sort
@echo off
echo @echo on>j.cmd
call j
echo shown
