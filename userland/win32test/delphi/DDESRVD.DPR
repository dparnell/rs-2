{ DDESRVD: a DDE server made with Delphi 7's VCL (DdeMan: TDdeServerConv,
  TDdeServerItem), service DDESRVD, topic Topic1, item Value. "[bump]"
  appends "+" to Value (advised), "[quit]" ends it. }
program ddesrvd;
{$APPTYPE CONSOLE}
uses Windows, SysUtils, Classes, Forms, DdeMan;

type
  TSrv = class(TComponent)
  public
    Conv: TDdeServerConv;
    Item: TDdeServerItem;
    Quit: Boolean;
    procedure DoMacro(Sender: TObject; Msg: TStrings);
    procedure DoPoke(Sender: TObject);
    procedure DoClose(Sender: TObject);
  end;

var
  QuitAsked: Boolean;

procedure TSrv.DoClose(Sender: TObject);
begin
  WriteLn('ddesrvd: conversation closed');
  if QuitAsked then
    Quit := True;
end;

procedure TSrv.DoMacro(Sender: TObject; Msg: TStrings);
begin
  WriteLn('ddesrvd: macro ', Trim(Msg.Text));
  if Pos('[quit]', Msg.Text) > 0 then
    { Once the client has ended the conversation. }
    QuitAsked := True
  else if Pos('[bump]', Msg.Text) > 0 then
    Item.Text := Item.Text + '+';
end;

procedure TSrv.DoPoke(Sender: TObject);
begin
  WriteLn('ddesrvd: poked ', Item.Text);
end;

var
  S: TSrv;
  F: TForm;
begin
  Application.Initialize;
  S := TSrv.Create(Application);
  { On a form, as a Delphi program has them (DdeMan looks for the items
    among the conversation's form's components). }
  F := TForm.CreateNew(Application);
  S.Conv := TDdeServerConv.Create(F);
  S.Conv.Name := 'Topic1';
  S.Conv.OnExecuteMacro := S.DoMacro;
  S.Conv.OnClose := S.DoClose;
  S.Item := TDdeServerItem.Create(F);
  S.Item.Name := 'Value';
  S.Item.ServerConv := S.Conv;
  S.Item.Text := 'hello from delphi';
  S.Item.OnPokeData := S.DoPoke;
  WriteLn('ddesrvd: serving');
  while not S.Quit do
    Application.HandleMessage;
  { Its components go before DdeMan's finalization ends the DDEML
    instance (Forms' would free them after it). (It ends only once the
    client has closed the conversation: DdeMan's finalization,
    FreeAndNil(ddeMgr), clears ddeMgr before TDdeMgr.Destroy frees the
    conversations still open, whose TDdeSrvrConv.Destroy reads
    ddeMgr.DdeInstId: a nil read.) }
  F.Free;
  WriteLn('ddesrvd: done');
end.
