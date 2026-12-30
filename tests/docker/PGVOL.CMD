@ECHO OFF
REM PostgreSQL on a volume, until the machine is stopped (crash.sh)
SET DOCKER_ROOT=E:\DOCKER
SET PATH=C:\OS2\APPS;C:\OS2
SET DIR=/var/lib/postgresql
IF "%1"=="17" SET DIR=/var/lib/postgresql/data
docker trace 2
IF "%3" == "new" docker rm -f pg
IF "%3" == "new" docker volume rm pgdata
docker volume ls
docker run -d --name pg -p 5432:5432 -v pgdata:%DIR% -e POSTGRES_PASSWORD=pw %2/postgres:%1-alpine
docker logs -f pg
