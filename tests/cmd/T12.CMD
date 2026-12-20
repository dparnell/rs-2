@echo off
echo quiet
call s1 x
(echo g1 & echo g2)
for %%a in (1 2) do echo %%a
if a==a echo y
echo on
echo loud
for %%a in (1 2) do echo %%a
for %%a in (1 2) do @echo %%a
(echo g1 & echo g2)
if a==a echo y
if a==a (echo y)
if a==b echo n
call s1 x
echo a & echo b
echo a && echo b
echo a | sort
    echo   indent   spaces   
echo x>nul
echo x   >   nul
echo x 2>nul
set V=v
echo %V%
for %%a in (*.x) do echo %%a
REM   Comment   case
@rem hidden
:: comment
: lone
echo end
