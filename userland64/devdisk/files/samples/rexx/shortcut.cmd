/* Makes an object for a program on the desktop, with the Workplace Shell:
       shortcut C:\RS2DEV\samples\c\PMHELLO.EXE Hello                     */
parse arg program title
if program = '' then do
    say 'shortcut PROGRAM [TITLE]'
    exit 1
end
call RxFuncAdd 'SysLoadFuncs', 'REXXUTIL', 'SysLoadFuncs'
call SysLoadFuncs
path = stream(program, 'c', 'query exists')
if path = '' then do
    say 'There is no' program
    exit 1
end
if title = '' then title = filespec('name', path)
setup = 'EXENAME='path';OBJECTID=<SAMPLE_'translate(title, '_', ' ')'>'
if SysCreateObject('WPProgram', title, '<WP_DESKTOP>', setup, 'update') then
    say title 'is on the desktop.'
else do
    say 'The Workplace Shell did not make it.'
    exit 1
end
exit 0
