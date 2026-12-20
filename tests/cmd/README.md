# CMD.EXE against the original

The scripts `T01.CMD`.. print, one after the other, how CMD.EXE reads and
runs commands: the echo, redirection, `&&` and `||`, blocks, `IF`, `FOR`,
`GOTO`, `CALL`, `SETLOCAL`, `SET`, `DIR`, `COPY`, `DEL`, `TYPE`, `REN`, `MOVE`,
`MD`, `RD`, `DATE`, `TIME`, exit codes and messages. `T90.CMD` has the cases in
which rs2's CMD is different on purpose.

1. `python3 run.py prepare DIR` writes the scripts and `GO.CMD` to a
   directory the system under test can read (a share or a diskette image).
2. There: `GO LETTER INTERPRETER SOURCE WORK`, for example
   `F:\VT\GO R F:\VT\CMDR.EXE F:\VT C:\CT`, with an interpreter of any
   system. The outputs go to `SOURCE` as `R01.TXT`...
3. `RS2_MSG=work/userland/OSO001.MSG python3 run.py check DIR R` compares
   them with `expected/` (rs2's CMD on a FAT drive). `run.py compare DIR A B`
   compares two runs, such as the original's on Warp 4.52 and rs2's; the
   message file of each has to be in `RS2_MSG`, so that messages compare by
   number. `run.py expect DIR R` keeps a run as the expected one.

Letters are `H`, `I`, `R` and `W`. `WORK` must not exist and needs about 2 MB.
Dates, sizes of free space, versions and paths are made the same first.
