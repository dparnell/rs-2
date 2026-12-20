@rem a syntax error in a called batch file ends its callers
@echo off
echo echo first>x1.cmd
echo echo a ^& ^& echo b>>x1.cmd
call x1 & echo after-call
echo not reached
