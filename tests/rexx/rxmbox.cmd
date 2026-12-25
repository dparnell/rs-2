/* RXMBOX.CMD: RxMessageBox, on IBM's REXX and rs2's, classic and Object.
     RXMBOX [file]      outside Presentation Manager: every call is error 40
     PMREXX RXMBOX.CMD PM [file]
                        shows ten boxes; each says which key to press
   Results go to the screen, or to the file. */
parse upper arg mode file .
if mode \= 'PM' then parse upper arg file .
passed = 0; failed = 0
parse version version
call out 'RxMessageBox on' version
if mode = 'PM' then do
    call box 1, 'Enter', "'%', , ,"                                     /* no title, no styles */
    call box 2, 'Esc', "'%', 'Title', 'OKCANCEL', 'QUERY'"
    call box 4, 'Enter', "'%', 'Title', 'RetryCancel', 'Hand'"
    call box 3, 'Enter', "'%', 'Title', 'abortretryignore', 'warning'"
    call box 6, 'Enter', "'%', , 'YesNo', 'Question'"
    call box 2, 'Esc', "'%', 'Title', 'YESNOCANCEL', 'INFORMATION'"
    call box 2, 'Enter', "'%', '', 'CANCEL', 'NONE'"
    call box 9, 'Enter', "'%', 'Title', 'ENTER', 'ASTERISK'"            /* the books say 8 */
    call box 9, 'Enter', "'%', 'Title', 'ENTERCANCEL', 'EXCLAMATION'"
    call box 7, 'N', "'%', 'Title', 'YESNO', 'ERROR'"
end
else do
    call bad "'text'"
    call bad "'text', 'title', 'OK', 'NONE'"
end
call bad ""
call bad ", 'title'"
call bad "'text', , 'MAYBE'"
call bad "'text', , ''"
call bad "'text', , ' OK'"
call bad "'text', , 'YES'"
call bad "'text', , 'OK', 'SMILE'"
call bad "'text', , 'OK', ''"
call bad "'text', 'title', 'OK', 'NONE', 'more'"
call out 'RXMBOX:' passed 'passed,' failed 'failed'
exit failed

box: procedure expose passed failed file count
    parse arg want, key, args
    if symbol('count') = 'LIT' then count = 0
    count = count + 1
    text = 'Box' count': press' key
    args = left(args, 1) || text || substr(args, 3)
    call try args
    call verdict result, want, args
    return

bad: procedure expose passed failed file
    parse arg args
    call try args
    call verdict result, 'error 40', args
    return

try: procedure
    parse arg args
    signal on syntax
    interpret 'r = RxMessageBox('args')'
    return r
syntax:
    return 'error' rc

verdict: procedure expose passed failed file
    parse arg got, want, args
    if got = want then passed = passed + 1
    else failed = failed + 1
    call out word('FAIL ok', 1 + (got = want)) 'RxMessageBox('args') =' got copies('(expected' want')', got \= want)
    return

out: procedure expose file
    parse arg line
    if file = '' then say line
    else do
        call lineout file, line
        call lineout file
    end
    return
