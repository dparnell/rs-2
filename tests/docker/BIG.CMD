@ECHO OFF
REM Files larger than the memory: BIG 1|2 REGISTRY (tests/docker/big.sh)
SET DOCKER_ROOT=E:\DOCKER
SET PATH=C:\OS2\APPS;C:\OS2
IF %1 == 2 GOTO second
IF %1 == 3 GOTO full
docker run --name a -v big:/d %2/alpine sh -c "cd /d; dd if=/dev/urandom of=0 bs=1M count=100 2>/dev/null; for i in 1 2 3 4 5 6 7; do (echo $i; cat 0) > $i; done; md5sum ? > sums; sync"
ECHO == volume
docker run --rm -v big:/d %2/alpine sh -c "cd /d; md5sum -c sums | grep -c OK; grep -E 'MemTotal|MemFree|Cached' /proc/meminfo; df -m /d | tail -1"
ECHO == own layer
docker run --name b -v big:/d %2/alpine sh -c "mkdir /x; cp /d/? /x; cd /x; md5sum -c /d/sums | grep -c OK; echo tail >> 3; tail -c 5 3"
DIR E:\DOCKER\SCRATCH
docker rm a b
DIR E:\DOCKER\SCRATCH
docker volume ls
docker images
GOTO end
:second
DIR E:\DOCKER\SCRATCH
docker run --rm -v big:/d %2/alpine sh -c "cd /d; md5sum -c sums | grep -c OK"
docker run -d --name c %2/alpine sleep 100
docker rmi %2/alpine
docker rm -f c
docker rmi %2/alpine
docker volume rm big
DIR E:\DOCKER\IMAGES
DIR E:\DOCKER\VOLUMES
DIR E:\DOCKER\SCRATCH
GOTO end
:full
REM (A disk of 200 MB.)
docker run --rm -v v:/d %2/alpine sh -c "echo first > /d/a; sync; for d in /d /tmp; do dd if=/dev/zero of=$d/f bs=1M count=600 2>&1 | grep -v records; rm $d/f; echo more > $d/b; done; dd if=/dev/urandom of=/d/c bs=1M count=50 2>&1 | tail -1; md5sum /d/c > /d/sum; sync; echo $?; df -m /d | tail -1"
docker run --rm -v v:/d %2/alpine sh -c "cat /d/a /d/b; md5sum -c /d/sum; ls /d"
:end
ECHO == done
