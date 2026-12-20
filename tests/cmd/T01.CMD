@rem ECHO, quoting, escapes, variables
echo hello
echo   two  spaces
echo.
echo.x
echo;x
echo,x
echo/x
echo=x
echo:x
echo
echo "a & b | c > d"
echo a^&b
echo a^^b
echo a^>b
echo a^|b
echo "a^&b"
echo 100%
echo 100%%
echo %NOSUCHVAR%x
set V=val
echo %V%%V% %v% [%V%]
echo %V
echo V%
echo %V% %NOSUCH% %V%
echo trailing   >E1
type E1
   echo indented
ECHO Upper
Echo;
echo On
echo on
echo off
echo silent
@echo
echo off x
echo on x
@echo on
@echo quiet
@@echo twice
echo a'b`c!d~e@f#g$h*i(j)k-l_m+n{o}p[q]r\s:t?u
echo off>nul
echo still
@echo on
echo a	tab
echo ^
echo x^
echo last ^ caret
