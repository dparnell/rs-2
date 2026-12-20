@rem FOR
for %%a in (1 2 3) do echo %%a
for %%a in (1,2,3) do echo %%a
for %%a in (1;2;3) do echo %%a
for %%a in (1=2) do echo %%a
for %%a in (1	2) do echo %%a
for %%a in ("a b" c) do echo %%a
for %%a in () do echo %%a
for %%a in (a b) do @echo quiet %%a
echo 1>f1.a
echo 2>f2.a
echo 3>f1.b
for %%f in (*.a) do echo %%f
for %%f in (*.a *.b) do type %%f
for %%f in (nosuch.*) do echo %%f
for %%f in (x *.a y) do echo %%f
for %%f in (.\*.a) do echo %%f
for %%a in (a b) do echo %%a>o%%a
type oa
type ob
for %%a in (a b) do echo %%a>>oo
type oo
for %%a in (a b) do echo %%a & echo amp
for %%a in (a b) do (echo %%a & echo amp)
for %%a in (a b) do if %%a==b echo is-b
for %%a in (a b) do for %%b in (1 2) do echo %%a%%b
for %%A in (a) do echo %%a %%A
for %%a in (a) do echo %%a %%b
FOR %%a IN (a b) DO ECHO %%a
for %%a in (b a) do echo %%a | sort
(for %%a in (b a) do @echo %%a) | sort
for %%a in (a b) do call :none %%a
for %%a in (a b) do echo %%aa%%a.%%a
for %%a in (a b)do echo %%a
for %%a in (a
b) do echo %%a
for %%1 in (a b) do echo %%1
echo after
