@rem batch files with /Q, a chained batch file
echo echo [%%%%1]>xq.cmd
call xq /q
echo a
echo on
call xq /Q b
echo b
echo on
call xq /z
xq 7 & echo not reached
echo not reached
