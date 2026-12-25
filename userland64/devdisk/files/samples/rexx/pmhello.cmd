/* REXX in a Presentation Manager window:  pmrexx pmhello.cmd
   RxMessageBox is PMREXX's own; PMHELLO /T does without the question.   */
parse upper arg option
say 'Hello from REXX!'
if option = '/T' then exit 0
if RxFuncQuery('RxMessageBox') then do
    say 'Start this with PMREXX: pmrexx pmhello.cmd'
    exit 1
end
answer = RxMessageBox('Do you like it?', 'REXX', 'YesNo', 'Question')
if answer = 6 then say 'Good.'      /* 6: Yes, 7: No */
else say 'A pity.'
exit 0
