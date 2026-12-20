@rem blocks over several lines, carets, return codes of operators
(
echo a
echo b
)
(echo c
echo d)
if a==a (
echo e
) else (
echo f
)
if a==b (
echo e
) else (
echo f
)
for %%a in (1 2) do (
echo g%%a
echo h%%a
)
(
echo i & echo j

echo k
) > g1
type g1
echo one^
two
echo a ^& b
echo a^ b
set T=a^&b
set T
nosuch || echo nosuch-failed
nosuch && echo nosuch-ok
echo rc
type nosuch & echo amp
cmd /c type nosuch
cmd /c cmd /c type nosuch
cmd /c type nosuch || echo f1
cmd /c s4 || echo f2
call s4
call s4 || echo f3
if a==a type nosuch
path
echo keeps
set >nul
type nosuch
set X=1
type nosuch
setlocal
type nosuch
endlocal
type nosuch
prompt ($r)$p$g
type nosuch
path=c:\os2
type nosuch
dpath=c:\os2
type nosuch
cls >nul
type nosuch
call echo x
type nosuch
for %%a in (1) do echo x
type nosuch
for %%a in (1) do set X=1
type nosuch
shift
type nosuch
goto l
:l
type nosuch
(echo x)
type nosuch
echo x | sort
type nosuch
keys
type nosuch
verify
type nosuch
pause <nul
type nosuch
ver
type nosuch
vol >nul
type nosuch
c:
type nosuch
q:
echo after
type nosuch
dir /b s1.cmd
type nosuch
nosuch
type nosuch
chcp >nul
type nosuch
echo x
type nosuch
detach nosuch
echo x
type nosuch
echo x >\nosuch\y
echo x
find "x" <nosuch
echo x
