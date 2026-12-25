/* REXX in a Presentation Manager window:  pmrexx pmhello.cmd
   SAY writes into the window, PULL reads its input line. PMHELLO /T asks
   nothing.                                                               */
parse arg option
say 'Hello from REXX!'
if translate(option) = '/T' then exit 0
say 'What is your name?'
parse pull name
if name = '' then name = 'nobody'
say 'Good' part_of_day()',' name'.'
exit 0

part_of_day: procedure
    select
        when time('H') < 12 then return 'morning'
        when time('H') < 18 then return 'afternoon'
        otherwise return 'evening'
    end
