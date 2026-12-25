{ A text program:  fpc hello.pas }
{$mode objfpc}{$H+}
program hello;

uses
  SysUtils, Classes;

var
  Lines: TStringList;
  I, Sum: Integer;
begin
  Sum := 0;
  for I := 1 to 100 do
    Inc(Sum, I);
  WriteLn('Hello from Free Pascal ', {$I %FPCVERSION%}, ' on ', {$I %FPCTARGETOS%}, ': ', Sum);
  WriteLn('Started as ', ParamStr(0), ' with ', ParamCount, ' arguments');
  Lines := TStringList.Create;
  try
    Lines.Add('Presentation Manager');
    Lines.Add('Workplace Shell');
    Lines.Add('Free Pascal');
    Lines.Sort;
    for I := 0 to Lines.Count - 1 do
      WriteLn(I + 1, '. ', Lines[I]);
  finally
    Lines.Free;
  end;
  try
    WriteLn(StrToInt('seven'));
  except
    on E: EConvertError do
      WriteLn('Caught: ', E.Message);
  end;
end.
