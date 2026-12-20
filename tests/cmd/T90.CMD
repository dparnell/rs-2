@rem where rs2's CMD goes further than IBM's on purpose
dir /r /b in.txt
call s1 ^^x ^&y
cmd /c exit 5
echo.>z0
echo 2>z1
copy z1 z2
set AX=a=b
echo %AX%
set T=if a==a
%T% echo run
md up
cd up
cd ..\
cd
:: c | sort
goto longlabel2
:longlabelname
echo wrong one
:longlabel2
echo label length
echo (echo a>x1.cmd
cmd /c x1
