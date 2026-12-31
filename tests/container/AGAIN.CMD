@ECHO OFF
REM Containers that start by themselves: AGAIN 1|3|4 REGISTRY
REM (tests/container/again.sh; its second start runs no command at all)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
IF NOT %1 == 1 GOTO later
SET LOOP=trap 'echo bye; exit 0' TERM; echo up; while :; do sleep 1; done
container run -d --restart sometimes %2/alpine true
container run -d --rm --restart always %2/alpine true
container run -d --restart always --name web -p 5432:80 %2/alpine nc -lk -p 80 -e hostname
container run -d --restart always --name ends %2/alpine sh -c "echo up; sleep 1"
container run -d --restart on-failure:3 --name fails %2/alpine sh -c "echo try; exit 4"
container run -d --restart on-failure --name good %2/alpine sh -c "echo try"
container run -d --restart on-failure --name third %2/alpine sh -c "echo x >> /n; echo try; [ $(wc -l < /n) = 3 ]"
container run -d --restart always --name nofile %2/alpine /none
container run -d --restart unless-stopped --name unless %2/alpine sh -c "%LOOP%"
container run -d --restart unless-stopped --name unless2 %2/alpine sh -c "%LOOP%"
container run -d --restart always --name always2 %2/alpine sh -c "%LOOP%"
container run -d --restart no --name no %2/alpine sh -c "%LOOP%"
container create --restart always --name made %2/alpine sh -c "%LOOP%"
container run -d --restart always --name gone %2/alpine sh -c "exit 1"
container stop unless2 always2
container exec unless sleep 4
container rm -f gone
container stop ends
container exec unless sleep 2
:show
container ps -a
ECHO fails:
container logs fails
ECHO good:
container logs good
ECHO third:
container logs third
ECHO unless:
container logs unless
ECHO unless2:
container logs unless2
ECHO always2:
container logs always2
IF %1 == 3 GOTO down
ECHO == stop here
container exec unless sleep 100
GOTO end
:down
DETACH C:\OS2\QEMUGA.EXE
ECHO == shut it down
container exec unless sleep 100
GOTO end
:later
container exec unless sleep 3
GOTO show
:end
ECHO == done
