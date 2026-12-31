@ECHO OFF
REM rm -f and stop of a container that is just being started: RACE N REGISTRY
REM (tests/container/race.sh)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
IF %1 == 1 GOTO make
container rm -f w
container volume rm data
container stop s
:make
FOR %%I IN (1 2 3 4) DO CALL F:\RACE1.CMD %2
container run -d --restart always --name w -v data:/d %2/alpine sh -c "while :; do dd if=/dev/urandom of=/d/f bs=1M count=60 2>/dev/null; done"
IF %1 == 1 container run -d --restart unless-stopped --name s %2/alpine sleep 1000
IF NOT %1 == 1 container update --restart always s
IF NOT %1 == 1 container start s
container exec w sleep 4
container ps -a
ECHO == stop here
container exec w sleep 100
