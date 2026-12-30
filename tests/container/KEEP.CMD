@ECHO OFF
REM Containers through restarts: KEEP 1|2|3|4 REGISTRY (tests/container/keep.sh)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
IF %1 == 1 GOTO first
ECHO == there
container ps -a
container logs a
container logs loop | find /C "tick"
container run --name a %2/alpine true
container volume rm named
container rmi %2/alpine
IF %1 == 3 GOTO third
IF %1 == 4 GOTO fourth
ECHO == again
container start a
container wait a
container logs a
container start made
container wait made
container logs made
container cp loop:/start E:\OWN.TXT
container cp E:\OWN.TXT made:/copied
container cp made:/copied E:\OWN2.TXT
TYPE E:\OWN2.TXT
container start loop
container exec loop sh -c "cat /etc/hostname; cat /start /anon/start; echo second >> /own; tail -n 1 /own; echo $FOO; pwd"
container exec loop sh -c "sleep 3; sync"
container start term
container exec term sleep 1
container logs term
ECHO == stop here
container exec loop sleep 100
GOTO end
:third
ECHO == after power failure
container start loop
container exec loop sh -c "tail -n 1 /own; wc -l < /start"
container rm a made broken
DIR E:\LINUX\CONTAIN
DETACH C:\OS2\QEMUGA.EXE
ECHO == shut it down
container exec loop sleep 100
GOTO end
:fourth
container logs loop | find /C "bye"
container rm loop term gone a
container ps -a
container volume rm named
container rmi %2/alpine
container ps -a
DIR E:\LINUX\CONTAIN
DIR E:\LINUX\IMAGES
DIR E:\LINUX\SCRATCH
GOTO end
:first
container run --name a -v named:/n %2/alpine sh -c "echo run >> /own; cat /own; echo err >&2; echo keep > /n/f; rm /etc/motd; ls /etc/motd; exit 3"
container create --name made -w /tmp %2/alpine sh -c "pwd; echo made here"
container run -d --name loop -h looper -e FOO=bar -w /srv -v anon:/x %2/alpine sh -c "trap 'echo bye; exit 5' TERM; mkdir -p /anon; date >> /start; date >> /anon/start; while :; do echo tick; sleep 1; done"
container run -d -t --name term %2/alpine sh -c "echo on a terminal; tty; sleep 1"
container run --rm --name gone %2/alpine sh -c "echo short"
container run -d --rm --name gone %2/alpine sleep 100
container exec loop sleep 4
container ps -a
DIR E:\LINUX\CONTAIN
ECHO == stop here
container exec loop sleep 100
:end
ECHO == done
