/* ORXSRV.CMD: a program that uses SOM, which starts Object REXX's SOM
   server activity. With ORXSTART.CMD, the repro of IBM's Object REXX
   hang in processes with an id below 10 (docs/REXX.md, "IBM's Object
   REXX on rs2: the second program in a process"). */
o = .som~import('SOMObject')~new
say 'ORXSRV:' o~somGetClassName
