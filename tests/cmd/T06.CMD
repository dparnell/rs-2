@rem GOTO, CALL, SHIFT, arguments
goto l1
echo skipped
:l1
echo at-l1
goto :l2
echo skipped
:l2 with text
echo at-l2
goto LONGLABEXYZ
echo skipped
:longlabel
echo at-longlabel
goto l3 extra words
echo skipped
:longlabelname
echo at-longlabelname
goto l3
   :l3
echo at-l3
call s1
call s1 a b c
call s1.cmd a,b;c=d
call s1 "a b" c
call s1 1 2 3 4 5 6 7 8 9 10 11
call s1 a  b   c
call s1 a/b /c
call s2 1 2 3 4 5 6 7 8 9 10 11
call s3
echo after-s3
call s4 && echo ok
call s4 || echo failed
call nosuch
call echo called
call %NOSUCH% echo x
set C=echo indirect
%C% x
echo arg0=%0 arg1=%1 arg2=[%2] all=[%*] %3x
shift
echo arg0=%0 arg1=%1
s1 chained
echo not reached
