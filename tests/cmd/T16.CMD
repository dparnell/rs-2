@rem CALL and nesting
@call s5 1
@call s5 2 & echo amp
@for %%a in (1 2) do call s1 %%a
@echo off
call s1 a & call s1 b
call s6
echo back
if exist f7 echo f7-made
call s4
if errorlevel 3 echo rc-kept
cmd /c s4
if errorlevel 3 echo rc-kept2
for %%a in (1 2) do call s7 %%a
set S=x
call s8
echo [%S%]
call s9
echo on
call s8
echo [%S%]
cd
