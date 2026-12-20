@rem COPY, REN, MOVE, DEL, MD, RD, TYPE
echo one>a1.x
echo two>a2.x
echo three>b1.y
copy a1.x c1.x
type c1.x
copy a1.x c1.x
copy a?.x *.z
dir /b
copy a1.x+a2.x sum
type sum
copy a1.x + a2.x sum2
type sum2
copy *.x all
type all
copy a1.x+b1.y
type a1.x
md d1
copy *.x d1
dir /b d1
copy a1.x d1\
copy d1 d2
md d2
copy d1 d2
dir /b d2
copy d1\*.x
copy nosuch x
copy nosuch.* d1
copy
copy a1.x a1.x
copy a1.x nosuch\x
copy a1.x a2.x a3.x
copy /b a1.x e1
copy a1.x /a e2
copy /v a1.x e3
copy a1.x nul
copy a1.x con
ren a2.x a3.x
dir /b a*
ren *.z *.w
dir /b *.w
ren a3.x b1.y
ren nosuch x
ren a3.x
ren
rename a3.x a4.x
ren d1 d9
dir /b d*
ren a?.* z?.*
dir /b
move a1.x d2\moved
dir /b d2
move c1.x d2
move nosuch d2
move d2 d3
move
type
type nosuch
type e1 e2
type e?
type nosuch e1
type d9
del e1
dir /b e*
del e2 e3
dir /b e*
del nosuch
del
del e?
del d9 /n
dir /b d9
erase b1.y
rd nosuch
rd d3
rd d9
rd
md
md d1 d4
md d1
md m1\m2\m3
md n1
md n1\n2
dir /b
rd d1 d4
rd n1
rd n1\n2 n1
dir /b
mkdir q & rmdir q
cd n9
cd ..
cd
cd V*
