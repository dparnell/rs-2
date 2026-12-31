@ECHO OFF
REM PostgreSQL on a volume, until the machine is stopped (crash.sh)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
SET DIR=/var/lib/postgresql
IF "%1"=="17" SET DIR=/var/lib/postgresql/data
container trace 2
IF "%4" == "own" GOTO own
SET HOW=no
IF "%4" == "auto" SET HOW=always
container rm -f pg
IF "%3" == "new" container volume rm pgdata
container volume ls
container run -d --restart %HOW% --name pg -p 5432:5432 -v pgdata:%DIR% -e POSTGRES_PASSWORD=pw %2/postgres:%1-alpine
GOTO logs
:own
REM (On its own files: the container is started again.)
IF NOT "%3" == "new" GOTO again
container rm -f pg
container run -d --name pg -p 5432:5432 -e POSTGRES_PASSWORD=pw %2/postgres:%1-alpine
GOTO logs
:again
container ps -a
container start pg
:logs
container logs -f pg
