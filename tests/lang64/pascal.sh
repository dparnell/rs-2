#!/bin/sh
# Free Pascal on rs2 (docs/PASCAL.md; userland64/fpc/build.sh first): the
# samples, a program with all of PMWIN's imports, a unit, a DLL, errors.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/pascal-src
rm -rf "$b"; mkdir -p "$b"
cp "$root"/userland64/devdisk/files/samples/pascal/* "$b/"
cat > "$b/shapes.pas" <<'C'
unit shapes;
{$mode objfpc}
interface
type
  TShape = class
    function Area: Double; virtual; abstract;
  end;
  TCircle = class(TShape)
    R: Double;
    constructor Create(AR: Double);
    function Area: Double; override;
  end;
implementation
constructor TCircle.Create(AR: Double);
begin
  R := AR;
end;
function TCircle.Area: Double;
begin
  Result := Pi * R * R;
end;
end.
C
cat > "$b/useunit.pas" <<'C'
{$mode objfpc}
uses shapes, SysUtils, Process;
var
  S: TShape;
  F: Text;
  L, Out: AnsiString;
begin
  S := TCircle.Create(2);
  WriteLn('Area ', S.Area:0:4);
  S.Free;
  Assign(F, 'x.txt'); Rewrite(F); WriteLn(F, 'a line'); Close(F);
  Reset(F); ReadLn(F, L); Close(F); Erase(F);
  WriteLn('Read ', L, ', left ', FileExists('x.txt'));
  WriteLn('Env ', GetEnvironmentVariable('LANGTEST'), ', year ', FormatDateTime('yyyy', Now) >= '2026');
  Halt(3);
end.
C
printf 'begin\n  nothing;\nend.\n' > "$b/wrong.pas"
cat > "$b/w.cmd" <<'C'
@echo off
E:
set BEGINLIBPATH=E:\fpc\dll
set PATH=E:\fpc\bin\os2;%PATH%
set FPCDIR=E:\fpc
set LANGTEST=yes
cd \src
fpc hello.pas
hello one two
fpc -O2 -XX -CX useunit.pas
useunit
if errorlevel 3 echo status 3
fpc wrong.pas
if errorlevel 1 echo wrong is wrong
fpc pmhello.pas
pmhello /T
if not errorlevel 1 echo pmhello went well
echo done > done.txt
C
cat > "$b/t.cmd" <<'C'
E:
cd \src
echo begin
start "w" /WIN /C "E:\src\w.cmd > E:\src\w.txt 2>&1"
:w
ping 127.0.0.1 > nul
if not exist done.txt goto w
type w.txt
echo end
C
{ tree "$root/target/fpc" fpc; tree "$b" src; } > "$b.man"
vm pascal 400 "$b/t.cmd" < "$b.man"
grep -av '^PING\|^$' "$t/out"
has 'Hello from Free Pascal 3.2.4 on OS2: 5050'
has '^1. Free Pascal'
has '^Caught:'
has '^Area 12.5664'
has '^Read a line, left FALSE'
has '^Env yes, year TRUE'
has '^status 3'
has '^wrong is wrong'
has '^pmhello went well'
echo "Free Pascal: all passed"
