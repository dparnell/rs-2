{ DDECLID: a DDE client made with Delphi 7's VCL (DdeMan: TDdeClientConv,
  TDdeClientItem). It talks to DDESRVD (a Delphi server in another
  process), then to rs2's DDESRV32 (Win32 DDEML), DDESRV16 (Windows 3.x
  DDEML) and PMXTEST DDEMLSERVER (PM's PMDDEML). PASS/FAIL lines, then
  "ddedelphi done: N failure(s)". }
program ddeclid;
{$APPTYPE CONSOLE}
uses Windows, SysUtils, Classes, Forms, DdeMan;

type
  TWatch = class(TComponent)
  public
    Changes: Integer;
    Last: string;
    procedure Changed(Sender: TObject);
  end;

var
  Failures: Integer;

var
  Freeing: Boolean;

procedure TWatch.Changed(Sender: TObject);
begin
  Inc(Changes);
  if Freeing then
  begin
    WriteLn('ddeclid: OnChange while the item is freed');
    Exit;
  end;
  Last := TDdeClientItem(Sender).Text;
end;

procedure Check(Ok: Boolean; const What: string);
begin
  if Ok then
    WriteLn('PASS ', What)
  else
  begin
    WriteLn('FAIL ', What);
    Inc(Failures);
  end;
end;

procedure Pump(Ms: Cardinal);
var
  T: Cardinal;
begin
  T := GetTickCount;
  while GetTickCount - T < Ms do
  begin
    Application.ProcessMessages;
    Sleep(10);
  end;
end;

function Request(C: TDdeClientConv; const Item: string): string;
var
  P: PChar;
begin
  P := C.RequestData(Item);
  if P <> nil then
  begin
    Result := Trim(StrPas(P));
    StrDispose(P);
  end
  else
    Result := '';
end;

function Connect(C: TDdeClientConv; const Exe, Service, Topic: string): Boolean;
var
  T: Integer;
begin
  { (No program: DdeMan's OpenLink starts the service itself.) }
  if Exe <> '' then
    WinExec(PChar(Exe), SW_SHOWMINNOACTIVE);
  Result := False;
  for T := 1 to 40 do
  begin
    WriteLn('ddeclid: OpenLink ', Service, '|', Topic, ' try ', T);
    C.SetLink(Service, Topic);
    if C.OpenLink then
    begin
      Result := True;
      Exit;
    end;
    Pump(250);
  end;
end;

procedure Delphi;
var
  C: TDdeClientConv;
  I: TDdeClientItem;
  W: TWatch;
begin
  W := TWatch.Create(Application);
  C := TDdeClientConv.Create(Application);
  C.ConnectMode := ddeManual;
  Check(Connect(C, '', 'DDESRVD', 'Topic1'), 'OpenLink DDESRVD|Topic1 (a Delphi DDE server, another process, started by DdeMan)');
  if C.Conv = 0 then
    Exit;
  Check(Request(C, 'Value') = 'hello from delphi', 'RequestData Value');
  I := TDdeClientItem.Create(Application);
  I.DdeConv := C;
  I.OnChange := W.Changed;
  I.DdeItem := 'Value';
  Pump(300);
  Check(C.PokeData('Value', 'poked by delphi'), 'PokeData Value');
  Pump(700);
  Check(Trim(W.Last) = 'poked by delphi', 'the advise link: TDdeClientItem.OnChange with the poked text (' + Trim(W.Last) + ')');
  Check(C.ExecuteMacro('[bump]', False), 'ExecuteMacro [bump]');
  Pump(700);
  Check(Trim(W.Last) = 'poked by delphi+', 'the advise link after the macro (' + Trim(W.Last) + ')');
  { Its link first: Delphi 7's TDdeClientItem.Destroy frees its Lines,
    then its conversation's OnDetach clears them (a use after free) when
    the conversation is still open. }
  I.DdeItem := '';
  WriteLn('ddeclid: I.Free');
  try
    Freeing := True;
    I.Free;
    Freeing := False;
    WriteLn('ddeclid: I.Free done');
  except
    on E: Exception do WriteLn('ddeclid: exception ', E.ClassName, ': ', E.Message);
  end;
  WriteLn('ddeclid: [quit]');
  C.ExecuteMacro('[quit]', False);
  WriteLn('ddeclid: CloseLink');
  C.CloseLink;
  WriteLn('ddeclid: C.Free');
  C.Free;
  WriteLn('ddeclid: Delphi part done');
end;

procedure RS2(const Exe, What: string);
var
  C: TDdeClientConv;
  S: string;
begin
  C := TDdeClientConv.Create(Application);
  C.ConnectMode := ddeManual;
  Check(Connect(C, Exe, 'RS2DDE', 'Clock'), 'OpenLink RS2DDE|Clock (' + What + ')');
  if C.Conv = 0 then
    Exit;
  Check(C.ExecuteMacro('[set 41]', False), 'ExecuteMacro [set 41] (' + What + ')');
  S := Request(C, 'Counter');
  Check(S = '41', 'RequestData Counter: 41 (' + What + ', ' + S + ')');
  Check(C.PokeData('Text', 'from delphi'), 'PokeData Text (' + What + ')');
  S := Request(C, 'Text');
  Check(S = 'from delphi', 'RequestData Text: the text poked (' + What + ', ' + S + ')');
  C.ExecuteMacro('[quit]', False);
  C.CloseLink;
  C.Free;
end;

procedure PM;
var
  C: TDdeClientConv;
  S: string;
begin
  C := TDdeClientConv.Create(Application);
  C.ConnectMode := ddeManual;
  Check(Connect(C, 'C:\RS2\PMXTEST.EXE DDEMLSERVER', 'PMXDDEML', 'Test'), 'OpenLink PMXDDEML|Test (PM''s PMDDEML server)');
  if C.Conv = 0 then
    Exit;
  S := Request(C, 'Greeting');
  Check(Copy(S, 1, 16) = 'hello from ddeml', 'RequestData Greeting (PM, ' + S + ')');
  C.ExecuteMacro('[bye]', False);
  C.CloseLink;
  C.Free;
end;

begin
  Application.Initialize;
  Delphi;
  RS2('C:\RS2\DDESRV32.EXE', 'Win32 DDEML');
  RS2('C:\RS2\DDESRV16.EXE', 'Windows 3.x DDEML');
  PM;
  WriteLn('ddedelphi done: ', Failures, ' failure(s)');
end.
