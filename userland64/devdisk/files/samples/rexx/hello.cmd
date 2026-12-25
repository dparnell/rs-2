/* REXX: this language is part of rs2 (docs: REXX.INF, HELP REXX), and a
   .CMD file that begins with a comment like this one is a REXX program.
       hello one two                                                      */
parse version language .
parse arg arguments
call RxFuncAdd 'SysLoadFuncs', 'REXXUTIL', 'SysLoadFuncs'
call SysLoadFuncs

say 'Hello from' language 'on OS/2' SysOS2Ver()':' sum(100)
do i = 1 to words(arguments)
    say 'Argument' i':' word(arguments, i)
end

/* Numbers have as many digits as are asked for. */
numeric digits 30
say '2 ** 90 =' 2 ** 90

/* Stems are arrays with any index: the letters of a text, counted. */
text = 'the quick brown fox jumps over the lazy dog'
count. = 0
do i = 1 to length(text)
    c = substr(text, i, 1)
    count.c = count.c + 1
end
say 'o:' count.o 'times, e:' count.e 'times'

/* The other commands' output, by way of the queue. */
'@ver | rxqueue'
do while queued() > 0
    parse pull line
    if line \= '' then say 'VER says:' line
end

/* The files here, the largest first. */
call SysFileTree '*', 'file', 'FT'
do i = 1 to file.0
    parse var file.i . size . name
    size.i = right(size, 12) filespec('name', strip(name))
end
size.0 = file.0
call SysStemSort 'size', 'D'
do i = 1 to min(3, size.0)
    say size.i
end
exit 0

sum: procedure
    parse arg n
    total = 0
    do i = 1 to n
        total = total + i
    end
    return total
