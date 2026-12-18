@echo off
rem ORXSEQ.CMD: ORXSTART, ORXSRV and ORXSTART again in one CMD (see
rem docs/REXX.md). IBM's Object REXX hangs at the second ORXSTART when
rem this CMD's process id is below 10; rs2's Object REXX does not.
echo === ORXSTART
call orxstart
echo === ORXSRV
call orxsrv
echo === ORXSTART
call orxstart
echo === ORXSEQ done
