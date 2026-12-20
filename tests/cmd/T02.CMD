@rem redirection
echo one>f1
type f1
echo two>>f1
type f1
echo three >f1
type f1
>f2 echo first
type f2
echo a5>f3
type f3
echo 5>f4
type f4
echo 2 >f5
type f5
echo x 1>f6 y
type f6
echo x>"f 7"
type "f 7"
type nosuch 2>e1
type e1
type nosuch >e2 2>&1
type e2
type nosuch 2>&1 >e3
type e3
echo err 1>&2
echo err 1>&2 2>e4
find "two" <nosuch
find "o" <f1
find "o" < f1 > f8
type f8
echo x >\nosuch\f
echo x >f9 >f10
type f9
type f10
echo x>>f11
type f11
dir /b f1 f2 f1? > f13
type f13
echo a>f14 & echo b>>f14
type f14
echo a;b>f15
type f15
echo>f16
type f16
echo.>f17
type f17
echo x> nul
echo con > con
