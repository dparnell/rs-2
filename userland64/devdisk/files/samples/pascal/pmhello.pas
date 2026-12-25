{ A Presentation Manager program:  fpc pmhello.pas
  PMHELLO /T closes its window after a second. }
{$apptype gui}{$mode objfpc}
program pmhello;

uses
  os2def, pmwin, pmgpi;

const
  Greeting = 'Hello from Free Pascal and Presentation Manager';

function WindowProc(Window, Msg: Cardinal; mp1, mp2: Pointer): Pointer; cdecl;
var
  PS: Cardinal;
  R: TRectL;
begin
  Result := nil;
  case Msg of
    wm_Paint:
      begin
        PS := WinBeginPaint(Window, 0, @R);
        WinQueryWindowRect(Window, R);
        WinFillRect(PS, R, clr_White);
        WinDrawText(PS, Length(Greeting), Greeting, R, clr_DarkBlue, clr_White, dt_Center or dt_VCenter);
        WinEndPaint(PS);
      end;
    wm_Timer:
      WinPostMsg(Window, wm_Close, nil, nil);
  else
    Result := WinDefWindowProc(Window, Msg, mp1, mp2);
  end;
end;

var
  Anchor, Queue, Frame, Client, Flags: Cardinal;
  Msg: TQMsg;
begin
  Anchor := WinInitialize(0);
  Queue := WinCreateMsgQueue(Anchor, 0);
  WinRegisterClass(Anchor, 'PasHello', @WindowProc, cs_SizeRedraw, 0);
  Flags := fcf_TitleBar or fcf_SysMenu or fcf_SizeBorder or fcf_MinMax or fcf_TaskList or fcf_ShellPosition;
  Client := 0;
  Frame := WinCreateStdWindow(hwnd_Desktop, ws_Visible, Flags, 'PasHello', 'Free Pascal', 0, 0, 1, Client);
  if Frame = 0 then
    Halt(1);
  if ParamStr(1) = '/T' then
    WinStartTimer(Anchor, Client, 1, 1000);
  while WinGetMsg(Anchor, Msg, 0, 0, 0) do
    WinDispatchMsg(Anchor, Msg);
  WinDestroyWindow(Frame);
  WinDestroyMsgQueue(Queue);
  WinTerminate(Anchor);
end.
