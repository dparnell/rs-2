@ECHO OFF
REM PostgreSQL in a container: PG VERSION REGISTRY (tests/docker/run.sh)
SET DOCKER_ROOT=E:\DOCKER
SET PATH=C:\OS2\APPS;C:\OS2
docker trace 2
docker run -d --name pg -p 5432:5432 -e POSTGRES_PASSWORD=pw %2/postgres:%1-alpine
IF ERRORLEVEL 1 GOTO end
:wait
docker exec pg sleep 1
docker exec pg pg_isready -q -h 127.0.0.1 -U postgres
IF ERRORLEVEL 1 GOTO wait
ECHO == queries
docker exec pg psql -U postgres -c "create table t(a int primary key, b text); insert into t select i, md5(i::text) from generate_series(1,50000) i; create index on t(b); analyze t;"
docker exec pg psql -U postgres -c "select count(*), min(b), max(b) from t"
docker exec pg psql -U postgres -c "set max_parallel_workers_per_gather=2; set min_parallel_table_scan_size=0; set parallel_setup_cost=0; explain (analyze, costs off, timing off) select sum(length(b)) from t"
ECHO == pgbench
docker exec pg pgbench -q -i -s 2 -U postgres postgres
docker exec pg pgbench -c 8 -j 2 -T 8 -U postgres postgres
docker exec pg psql -U postgres -c "vacuum full" -c checkpoint
docker exec pg psql -U postgres -tc "select 'before', (select sum(abalance) from pgbench_accounts) = (select sum(delta) from pgbench_history)"
ECHO == stop and start
docker stop pg
docker ps -a
docker start pg
:wait2
docker exec pg sleep 1
docker exec pg pg_isready -q -h 127.0.0.1 -U postgres
IF ERRORLEVEL 1 GOTO wait2
docker exec pg psql -U postgres -tc "select 'after', (select sum(abalance) from pgbench_accounts) = (select sum(delta) from pgbench_history), (select count(*) from t)"
ECHO == ready for outside
docker exec pg sh -c "until psql -qtU postgres -c 'select count(*) from o' 2>/dev/null | grep -q 120; do sleep 1; done"
docker exec pg sleep 2
docker top pg
docker logs pg
docker stop pg
docker rm pg
ECHO == done
:end
