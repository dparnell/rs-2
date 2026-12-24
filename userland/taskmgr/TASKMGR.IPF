.* TASKMGR.HLP: help for rs2's Task Manager (userland/taskmgr,
.* OS2\TASKMGR.EXE). The res= numbers are main.rs's PANEL_*. xtask compiles
.* this file with crates/ipf into OS2\HELP\TASKMGR.HLP.
:userdoc.
:title.Task Manager Help
.*
:h1 res=1 id=general.Task Manager
:i1.Task Manager
:p.The Task Manager shows the programs that run, how much of the processor
and of the memory each of them uses, and lets you switch to them, end them
or give them another priority. It has three pages&colon.
:dl tsize=16 break=none.
:dt.:link reftype=hd res=3.Applications:elink.
:dd.the programs' windows.
:dt.:link reftype=hd res=4.Processes:elink.
:dd.every process, those without a window too.
:dt.:link reftype=hd res=5.Performance:elink.
:dd.graphs of how busy the processors are and how much memory is in use.
:edl.
:p.Click the title of a column to sort by it, and again to turn the order
around. Drag the right edge of a title to change the width of its column.
Click mouse button 2 on a line for what can be done with it.
:p.The line at the bottom has the totals. The Task Manager remembers its
window position, page, sorting and column widths.
.*
:h2 res=2 id=keys.Keys
:i1.keys
:dl tsize=20 break=none.
:dt.Tab
:dd.the next page (Shift+Tab&colon. the one before)
:dt.Ctrl+1, 2, 3
:dd.Applications, Processes, Performance
:dt.Up, Down, Page Up, Page Down, Home, End
:dd.move the selection
:dt.Left, Right
:dd.scroll sideways
:dt.a letter
:dd.the next line that starts with it
:dt.Enter
:dd.switch to the window, or show the details of the process
:dt.Del
:dd.end the process
:dt.Ctrl+N
:dd.run a program
:dt.F5
:dd.refresh now
:dt.F3
:dd.exit
:edl.
.*
:h2 res=3 id=apps.Applications
:i1.applications
:p.The windows programs have put in the Window List, each with its program
and what that program uses. Double-click one to switch to its window. In the
:hp2.Selected:ehp2. menu&colon.
:dl tsize=18 break=none.
:dt.Switch to
:dd.brings the window to the front.
:dt.Close window
:dd.asks the program to close, as Close in the window's own menu does&colon.
it can ask about work that is not saved.
:dt.Go to process
:dd.shows the program on the Processes page.
:edl.
:p.If a program does not close when asked, :link reftype=hd res=6.end its
process:elink..
.*
:h2 res=4 id=processes.Processes
:i1.processes
:i1.memory
:p.Every process with these columns&colon.
:dl tsize=18 break=none.
:dt.Name
:dd.the program's file. :hp2.(system):ehp2. stands for the kernel's own
threads (disk, network and so on); its memory is the kernel's.
:dt.PID
:dd.the process ID, in decimal.
:dt.CPU %
:dd.its share of the time of all processors since the last update. On a
computer with two processors, a program that keeps one of them busy has 50.
:dt.CPU Time
:dd.the processor time it has used since it started.
:dt.Memory
:dd.its own memory that is in the computer's memory now.
:dt.Committed
:dd.the memory it asked for and may use. Pages it has not touched yet take
no memory.
:dt.Shared
:dd.shared memory and libraries it uses that are in memory. Other processes
may use the same, so these numbers do not add up.
:dt.Threads, Handles
:dd.its threads, and its open files, pipes and devices.
:dt.Priority
:dd.the :link reftype=hd res=7.priority:elink. of its most important thread.
:dt.Type
:dd.PM, text, DOS, Win32 or detached; 16-bit or 64-bit if it is.
:dt.Window or path
:dd.the title of its window or, without one, the program's path.
:edl.
.*
:h2 res=5 id=performance.Performance
:i1.performance
:p.The load of the processors, a graph for each, and the memory in use, now
and over the last 120 updates. With the usual
:link reftype=hd res=10.update speed:elink. that is two minutes. Memory in
use includes the kernel's and the file system's caches.
.*
:h2 res=6 id=end.Ending a process
:i1.ending a process
:p.:hp2.End process:ehp2. in the Selected menu ends a process at once. The
program is not asked and loses what it has not saved, so try
:link reftype=hd res=3.Close window:elink. first.
:p.Some programs belong to the system. Without PMSHELL.EXE, for example,
there is no desktop. The Task Manager says so before it ends one of those.
.*
:h2 res=7 id=priority.Priority
:i1.priority
:p.When more programs want to run than there are processors, those of a
higher class go first&colon. critical, then server, then regular, then idle.
Most programs are regular. :hp2.Idle:ehp2. suits long work that should not
slow anything else down. A busy program of critical priority can keep every
other program, the Task Manager too, from running.
.*
:h2 res=8 id=details.Details
:i1.details
:p.One process in full&colon. its program and parameters, the program that
started it, its times and memory, each thread with its processor time,
priority and state, the files and devices it has open and the libraries it
uses. :hp2.Refresh:ehp2. brings them up to date.
.*
:h2 res=9 id=run.Run a program
:i1.running a program
:p.Type a program or a command, with its parameters, as at a command
prompt. It starts in a session of its own.
.*
:h2 res=10 id=speed.Update speed
:i1.update speed
:p.How often the numbers are brought up to date&colon. twice a second, once
a second or once in four seconds. When paused they change only with
:hp2.Refresh now:ehp2. (F5).
:euserdoc.
