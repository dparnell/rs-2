@rem IF
if a==a echo y1
if a == a echo y2
if a==b echo n1
if not a==b echo y3
if "a"=="a" echo y4
if "a b"=="a b" echo y5
if a==A echo n2
if ""=="" echo y6
if "%NOSUCH%"=="" echo y7
if %NOSUCH%x==x echo y8
if exist f1 echo n3
echo x>f1
if exist f1 echo y9
if exist f? echo y10
if not exist zz* echo y11
if exist nul echo nul-exists
md d1
if exist d1 echo dir-exists
if exist d1\nul echo dirnul-exists
if exist d1\. echo dirdot-exists
if exist d1\*.* echo dirstar-exists
if exist "f1" echo quoted-exists
if errorlevel 0 echo y12
if errorlevel 1 echo n4
if not errorlevel 1 echo y13
call e5
if errorlevel 5 echo y14
call e5
if errorlevel 6 echo n5
call e5
if errorlevel 5 if not errorlevel 6 echo exactly5
if a==a if b==b echo y15
if a==a if b==c echo n6
if a==a (echo y16)
if a==a (echo y17 & echo y18)
if a==b (echo n7 & echo n8)
if a==b echo n9 & echo after-amp
if a==a echo y19 & echo after-amp2
if a==b (echo n) else echo else1
if a==a echo y20 else echo z
IF NOT A==A ECHO n10
if NOT EXIST f1 echo n11
if a==a echo redirected>g
type g
if a==b echo redirected>h
if exist h echo h-made
