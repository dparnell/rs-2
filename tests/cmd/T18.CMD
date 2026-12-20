@rem syntax errors in batch files, labels, values with operators
echo echo first>x1.cmd
echo ^>f12>>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo echo a ^& ^& echo b>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo if a==a>x1.cmd
cmd /c x1
echo if not not a==a echo x>x1.cmd
cmd /c x1
echo if /i a==A echo x>x1.cmd
cmd /c x1
echo if errorlevel x echo x>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo for %%%%a in (a b) echo %%%%a>x1.cmd
cmd /c x1
echo for %%%%ab in (1) do echo x>x1.cmd
cmd /c x1
echo for %%%%a in a do echo x>x1.cmd
cmd /c x1
echo echo a ^| ^| sort>x1.cmd
cmd /c x1
echo echo a )>x1.cmd
cmd /c x1
echo ()>x1.cmd
cmd /c x1
echo )>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo detach>x1.cmd
cmd /c x1
echo call>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo goto>x1.cmd
echo echo next>>x1.cmd
cmd /c x1
echo if a==a (echo y) echo z>x1.cmd
cmd /c x1
cmd /c if a==
cmd /c echo a ^& ^& b
cmd /c for %%a in (1 2) do echo %%a
cmd /c for %%%%a in (1 2) do echo %%%%a
cmd /c echo %%V%% %%NOSUCH%%
set T=a^&echo hi
echo %T%
set T=a^>xx
echo %T%
set T="q
echo %T% & echo tail
set T=^^
echo %T%&echo c
echo a"b & c"d & echo e
echo "open & echo x
:: a comment -> lblfile
if exist lblfile echo label made a file
:x1 & echo after label
 :x2 & echo indented label
goto dup
echo not reached
:dup
echo dup1
if "%DONE%"=="1" goto over
set DONE=1
goto dup
:dup
echo dup2
:over
goto x3 & echo tail
echo skipped
:x3
if a==a (goto x4 & echo no)
echo skipped
:x4
for %%a in (1 2) do (echo for%%a & goto x5)
echo skipped
:x5
echo @echo own ver>ver.cmd
call ver.cmd
call .\ver.cmd
