/* ORXSTART.CMD: a program that runs a message on another activity. */
m = .message~new('abc', 'REVERSE')
m~start
say 'ORXSTART:' m~result
