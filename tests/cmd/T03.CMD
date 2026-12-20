@rem separators, groups, pipes
echo a & echo b
echo a&echo b
echo a && echo b
echo a || echo b
type nosuch && echo b
type nosuch || echo b
type nosuch 2>nul & echo c
type nosuch 2>nul && echo b || echo c
echo a && type nosuch 2>nul || echo d
echo a || echo b & echo c
(echo a)
(echo a & echo b)
(echo a & echo b)>g1
type g1
(echo b & echo a) | sort
echo b & echo a | sort
(type nosuch 2>nul && echo no) || echo yes
((echo n1) & (echo n2))
echo (x)
echo x)
(echo x
)
echo b|sort
type g1 | sort | find "a"
type g1 | find "zz"
type g1 | find "zz" && echo found
type g1 | find "zz" || echo not found
type g1 | find "a" && echo found
dir /b g1 | sort
set QX=1
set | find "QX"
echo x | nosuchprog
nosuchprog | sort
(echo a
echo b)
echo after
echo a ^
echo after2
