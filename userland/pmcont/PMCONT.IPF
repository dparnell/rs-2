.* PMCONT.HLP: help for the Containers window (userland/pmcont,
.* OS2\PMCONT.EXE). The res= numbers are main.rs's PANEL_*. xtask compiles
.* this file with crates/ipf into OS2\HELP\PMCONT.HLP.
:userdoc.
:title.Containers Help
.*
:h1 res=1 id=general.Containers
:i1.containers
:p.A container is a Linux program with all the files it needs, kept apart
from everything else. This window makes, starts, stops and removes them. It
has three pages&colon.
:dl tsize=16 break=none.
:dt.:link reftype=hd res=3.Containers:elink.
:dd.the containers there are, whether they run or not.
:dt.:link reftype=hd res=4.Images:elink.
:dd.what containers are made from.
:dt.:link reftype=hd res=5.Volumes:elink.
:dd.where containers keep what must outlive them.
:edl.
:p.To begin, choose :hp2.New...:ehp2. on the Containers page and type an
image's name, for example :hp1.postgres&colon.18-alpine:ehp1..
See :link reftype=hd res=6.A new container:elink..
:p.Click the title of a column to sort by it. Click mouse button 2 on a line
for what can be done with it. The line at the bottom says what is going on.
:p.At a command prompt, the command CONTAINER does the same and more&colon.
:hp2.container help:ehp2. lists what.
.*
:h2 res=2 id=keys.Keys
:i1.keys
:dl tsize=20 break=none.
:dt.Tab
:dd.the next page (Shift+Tab&colon. the one before)
:dt.Ctrl+1, 2, 3
:dd.Containers, Images, Volumes
:dt.Up, Down, Page Up, Page Down, Home, End
:dd.move the selection
:dt.Left, Right
:dd.scroll sideways
:dt.a letter
:dd.the next line that starts with it
:dt.Enter
:dd.show a container's details; make a container from an image
:dt.Ctrl+N
:dd.a new container
:dt.Ctrl+G
:dd.get an image
:dt.Ctrl+T
:dd.a terminal in the container
:dt.Ctrl+O
:dd.what the container has written
:dt.Del
:dd.remove what is selected
:dt.F5
:dd.refresh now
:dt.F3
:dd.exit
:edl.
.*
:h2 res=3 id=containers.Containers
:i1.containers
:p.What can be done with the container selected&colon.
:dl tsize=18 break=none.
:dt.Start
:dd.runs it, with its files as they were.
:dt.Stop
:dd.asks its program to end, and ends it after ten seconds if it has not.
:dt.Stop and start
:dd.one after the other.
:dt.End at once
:dd.does not ask the program, which loses what it has not saved.
:dt.Terminal
:dd.a window with a shell in the running container. :hp2.exit:ehp2. closes it.
:dt.Output
:dd.:link reftype=hd res=9.what its program has written:elink..
:dt.Details
:dd.its settings and the programs that run in it.
:dt.Start again by itself
:dd.:link reftype=hd res=8.when it starts without being asked:elink..
:dt.Remove
:dd.:link reftype=hd res=10.deletes it and its own files:elink..
:edl.
:p.The state is :hp2.running:ehp2., :hp2.created:ehp2. (never started),
:hp2.exited:ehp2. with the code its program ended with (0&colon. all was
well), or :hp2.restarting:ehp2. while it waits to be started again.
.*
:h2 res=4 id=images.Images
:i1.images
:p.An image is what containers are made from. One image does for any number of
containers. The size is what it takes on the disk, both as it was fetched and
unpacked; it is unpacked when its first container is made.
:p.:link reftype=hd res=7.Get an image:elink. fetches one.
:hp2.New container:ehp2. makes a container from the image selected.
.*
:h2 res=5 id=volumes.Volumes
:i1.volumes
:p.A volume holds files for containers, and stays when they are removed&colon. a
database's data, for example. A volume is made when the first container that
names it is; see :link reftype=hd res=6.A new container:elink..
:p.A volume can be removed when no container uses it. What is in it is then
gone for good.
.*
:h2 res=6 id=new.A new container
:i1.new container
:dl tsize=18 break=none.
:dt.Image
:dd.choose one, or type the name of one to be fetched. The line under it says
which port the image uses and where it keeps its data, if it tells.
:dt.Name
:dd.what the container is to be called. Without one it gets a name.
:dt.Command
:dd.a program to run in place of the image's own, with its parameters.
:dt.Ports
:dd.the port on this computer, a colon, and the port in the container&colon.
8080&colon.80. Put a space or a comma between several.
:dt.Volumes
:dd.the volume's name, a colon and the directory it is to appear in&colon.
data&colon./var/lib/postgresql. Without one, what the container writes is
removed with it.
:dt.Variables
:dd.settings for the program, each on a line of its own&colon.
POSTGRES_PASSWORD=secret. The image's description says which it knows.
:dt.Start it again
:dd.:link reftype=hd res=8.when it starts without being asked:elink..
:dt.In a terminal window
:dd.the program gets a window to read from and write to, as a shell needs.
Otherwise it runs in the background. Ctrl+P Ctrl+Q in the window leaves the
container running.
:dt.Remove it when it ends
:dd.for something that is to run only once.
:edl.
.*
:h2 res=7 id=get.Get an image
:i1.get an image
:p.Type the image's name as Docker Hub has it&colon.
:hp1.postgres&colon.18-alpine:ehp1.. What follows the colon is the version;
without it you get :hp1.latest:ehp1.. For another registry, put its address
and a slash before the name. The image must be made for x86-64 processors.
:p.The line at the bottom shows how far it is. :hp2.Break off getting it:ehp2.
in the File menu stops; the parts that have arrived are not fetched again the
next time.
.*
:h2 res=8 id=restart.Starting again by itself
:i1.starting again
:dl tsize=24 break=none.
:dt.No
:dd.the container starts only when you start it.
:dt.If it failed
:dd.it is started again when its program ends with an error.
:dt.Always
:dd.it is started again whenever it ends, unless you stop it, and when the
computer starts.
:dt.Unless it was stopped
:dd.the same, but when the computer starts only if you had not stopped it.
:edl.
.*
:h2 res=9 id=log.Output
:i1.output
:p.What the container's program has written, its end at most. New output is
added as it comes; clear :hp2.Show new output as it comes:ehp2. to read or
copy in peace.
.*
:h2 res=10 id=remove.Removing
:i1.removing
:p.Removing a container deletes the files it has written, but no volume that
has a name. Removing an image frees its room on the disk; it can be fetched
again. Removing a volume deletes everything in it, and nothing brings it back.
:p.An image or a volume that a container uses, running or not, cannot be
removed before that container.
:euserdoc.
