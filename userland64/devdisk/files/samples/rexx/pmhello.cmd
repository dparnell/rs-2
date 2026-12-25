/* REXX in a Presentation Manager window:  pmrexx pmhello.cmd
   SAY writes into the window, PULL reads its input line, RxMessageBox
   shows a message box (only in a PM program such as PMREXX: elsewhere it
   is error 40). PMHELLO /T asks nothing.                                 */
parse arg option
say 'Hello from REXX!'
if translate(option) = '/T' then exit 0
signal on syntax name failed
do until answer = 7                                         /* 7 is No */
    say 'What is your name?'
    parse pull name
    if name = '' then name = 'nobody'
    greeting = 'Good' part_of_day()',' name'.'
    say greeting
    answer = RxMessageBox(greeting 'Greet somebody else?', 'PMHELLO', 'YesNo', 'Query')
end
exit 0

part_of_day: procedure
    select
        when time('H') < 12 then return 'morning'
        when time('H') < 18 then return 'afternoon'
        otherwise return 'evening'
    end

failed:
    say 'Error' rc 'in line' sigl':' errortext(rc)
    if rc = 40 then say 'Message boxes need PM: start this with  pmrexx pmhello.cmd'
    exit 1
