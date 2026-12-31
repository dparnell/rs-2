@ECHO OFF
REM container update --restart: UPDATE 1|2|3 REGISTRY (tests/container/update.sh)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
IF NOT %1 == 1 GOTO later
SET LOOP=echo up; while :; do sleep 1; done
container run -d --name on %2/alpine sh -c "%LOOP%"
container run -d --name off --restart always %2/alpine sh -c "%LOOP%"
container run -d --name stopped %2/alpine sh -c "%LOOP%"
container run -d --name ended %2/alpine true
container run -d --name short %2/alpine sh -c "echo try; sleep 2; exit 7"
container run -d --name endless --restart always %2/alpine false
container run -d --name later %2/alpine sh -c "%LOOP%"
container run -d --rm --name gone %2/alpine sleep 100
container kill stopped
container update --restart always on
container update --restart no off endless
container update --restart=unless-stopped stopped ended
container update --restart on-failure:2 short
container update --restart always gone
container update --restart sometimes on
container update --restart always
container update --restart always nobody
container exec on sleep 9
container logs short
container ps -a
ECHO == stop here
container exec on sleep 100
GOTO end
:later
container ps -a
container exec on sleep 2
container ps -a
container logs later
REM One that nothing has opened since the start.
IF %1 == 2 container update --restart always later
ECHO == stop here
container exec on sleep 100
:end
ECHO == done
