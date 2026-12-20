@echo off
:loop
if "%1"=="" goto end
echo %0 %1 %9
shift
goto loop
:end
