@ECHO OFF
REM PostgreSQL in a container: PG VERSION REGISTRY (tests/container/run.sh)
SET CONTAINER_ROOT=E:\LINUX
SET PATH=C:\OS2\APPS;C:\OS2
container trace 2
container rm -f pg
container run -d --name pg -p 5432:5432 -e POSTGRES_PASSWORD=pw %2/postgres:%1-alpine
IF ERRORLEVEL 1 GOTO end
:wait
container exec pg sleep 1
container exec pg pg_isready -q -h 127.0.0.1 -U postgres
IF ERRORLEVEL 1 GOTO wait
ECHO == queries
container exec pg psql -U postgres -c "create table t(a int primary key, b text); insert into t select i, md5(i::text) from generate_series(1,50000) i; create index on t(b); analyze t;"
container exec pg psql -U postgres -c "select count(*), min(b), max(b) from t"
container exec pg psql -U postgres -c "set max_parallel_workers_per_gather=2; set min_parallel_table_scan_size=0; set parallel_setup_cost=0; explain (analyze, costs off, timing off) select sum(length(b)) from t"
ECHO == pgbench
container exec pg pgbench -q -i -s 2 -U postgres postgres
container exec pg pgbench -c 8 -j 2 -T 8 -U postgres postgres
container exec pg psql -U postgres -c "vacuum full" -c checkpoint
container exec pg psql -U postgres -tc "select 'before', (select sum(abalance) from pgbench_accounts) = (select sum(delta) from pgbench_history)"
ECHO == stop and start
container stop pg
container ps -a
container start pg
:wait2
container exec pg sleep 1
container exec pg pg_isready -q -h 127.0.0.1 -U postgres
IF ERRORLEVEL 1 GOTO wait2
container exec pg psql -U postgres -tc "select 'after', (select sum(abalance) from pgbench_accounts) = (select sum(delta) from pgbench_history), (select count(*) from t)"
ECHO == ready for outside
container exec pg sh -c "until psql -qtU postgres -c 'select count(*) from o' 2>/dev/null | grep -q 120; do sleep 1; done"
container exec pg sleep 2
container top pg
container logs pg
container stop pg
container rm pg
ECHO == done
:end
