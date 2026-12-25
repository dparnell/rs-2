# Python on rs2 (tests/lang64/python.sh): what is different here from other systems.
import ctypes, importlib, os, signal, socket, subprocess, sys, tempfile, threading, time, traceback

failed = 0


def test(f):
    global failed
    try:
        f()
        print(f.__name__, "ok", flush=True)
    except BaseException:
        failed += 1
        print(f.__name__, "FAILED", flush=True)
        traceback.print_exc(file=sys.stdout)


def py(code, **a):
    return subprocess.Popen([sys.executable, "-c", code], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, **a)


@test
def modules():
    for m in """asyncio bz2 ctypes datetime decimal email fcntl getpass hashlib http.client json lzma mmap os2 pathlib
             pickle pip pwd resource select shelve sqlite3 ssl tomllib unicodedata urllib.request uuid venv xml.etree.ElementTree
             xmlrpc.client zipfile zlib zoneinfo""".split():
        importlib.import_module(m)


@test
def paths():
    import pathlib, urllib.request
    assert os.path.abspath("E:/a\\..\\b") == "E:\\b" and os.sep == "\\" and os.pathsep == ";"
    assert str(pathlib.Path("E:/x") / "y") == "E:\\x\\y" and pathlib.Path("E:\\x y").as_uri() == "file:///E:/x%20y"
    assert urllib.request.url2pathname("///E:/x%20y") == "E:\\x y"
    assert os.path.isdir("E:\\") and not os.path.exists("Q:\\")
    assert os.path.isdir(os.path.expanduser("~")) or os.path.expanduser("~")


@test
def files():
    with tempfile.TemporaryDirectory() as d:
        n = os.path.join(d, "a file.txt")
        with open(n, "w", encoding="utf-8") as f:
            f.write("a\né\n")
        assert open(n, "rb").read() == "a\r\né\r\n".encode() and open(n, encoding="utf-8").read() == "a\né\n"
        os.replace(n, n + "2")
        assert [e.path for e in os.scandir(d)] == [n + "2"]


@test
def processes():
    r = subprocess.run([sys.executable, "-c", "import sys; print(sys.argv[1:], sys.stdin.read()); sys.exit(3)", "a b", 'q"t', ""],
                       input="hello", capture_output=True, text=True)
    assert r.returncode == 3 and r.stdout == "['a b', 'q\"t', ''] hello\n", r
    assert subprocess.check_output('echo "a  b" c', shell=True, text=True) == '"a  b" c\n'
    assert subprocess.check_output("cd", shell=True, cwd="C:\\OS2", text=True).strip() == "C:\\OS2"
    os.environ["PYCHECK"] = "here"
    p = py("import os; print(os.environ['PYCHECK'])")
    assert p.communicate()[0] == "here\n"
    p = py("import time; time.sleep(30)")
    p.kill()
    assert p.wait() == -signal.SIGTERM
    try:
        subprocess.run(["nosuchprogram"])
        assert 0
    except FileNotFoundError:
        pass


@test
def interrupts():
    for wait in ("time.sleep(20)", "threading.Event().wait(20)", "input()", "select.select([s], [], [], 20)",
                 "subprocess.run([sys.executable, '-c', 'import time; time.sleep(5)'])"):
        p = py("import time, threading, select, socket, subprocess, sys\ns = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen()\n"
               f"print('ready', flush=True)\ntry: {wait}\nexcept KeyboardInterrupt: print('interrupted')")
        p.stdout.readline()
        time.sleep(0.3)
        os.kill(p.pid, signal.SIGINT)
        assert p.stdout.read() == "interrupted\n", wait
        p.wait()


@test
def threads():
    import concurrent.futures
    old = sys.getswitchinterval()
    sys.setswitchinterval(1e-6)
    with concurrent.futures.ThreadPoolExecutor(8) as x:
        assert sum(x.map(lambda n: sum(range(n)), range(2000))) == sum(sum(range(n)) for n in range(2000))
    sys.setswitchinterval(old)


@test
def network():
    import asyncio, http.server, urllib.request

    async def upper(r, w):
        w.write((await r.readline()).upper())
        await w.drain()
        w.close()

    async def main():
        s = await asyncio.start_server(upper, "127.0.0.1", 0)
        r, w = await asyncio.open_connection("127.0.0.1", s.sockets[0].getsockname()[1])
        w.write(b"abc\n")
        assert await r.readline() == b"ABC\n"
        w.close()
        s.close()
        p = await asyncio.create_subprocess_exec(sys.executable, "-c", "print(42)", stdout=-1)
        assert (await p.communicate())[0].strip() == b"42"

    asyncio.run(main())
    s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    assert b"pycheck.py" in urllib.request.urlopen("http://127.0.0.1:%d/" % s.server_port).read()
    s.shutdown()


@test
def databases():
    import shelve, sqlite3
    with tempfile.TemporaryDirectory() as d:
        n = os.path.join(d, "a.db")
        c = sqlite3.connect(n, timeout=0.3)
        c.execute("create table t(x)")
        c.commit()
        # Another process reads: no writing until it is done.
        p = py("import sqlite3, sys\nc = sqlite3.connect(sys.stdin.readline().strip(), isolation_level=None)\nc.execute('begin')\n"
               "c.execute('select * from t').fetchall()\nprint('reading', flush=True)\ninput()\nc.close()")
        p.stdin.write(n + "\n")
        p.stdin.flush()
        assert p.stdout.readline() == "reading\n"
        try:
            c.execute("insert into t values(1)")
            c.commit()
            assert 0, "written while another reads"
        except sqlite3.OperationalError as e:
            assert "locked" in str(e)
        c.rollback()
        p.communicate("\n")
        c.execute("insert into t values(1)")
        c.commit()
        c.close()
        with shelve.open(os.path.join(d, "s")) as s:
            s["a"] = [1, 2]
        with shelve.open(os.path.join(d, "s")) as s:
            assert s["a"] == [1, 2]


@test
def os2_calls():
    import os2
    v = (os2.ULONG * 2)()
    assert os2.DOSCALLS.DosQuerySysInfo(os2.QSV_VERSION_MAJOR, os2.QSV_VERSION_MAJOR + 1, v, 8) == 0 and v[0] == 20
    c = ctypes.CDLL("LIBC64")
    a = (ctypes.c_int * 5)(5, 3, 9, 1, 2)
    P = ctypes.POINTER(ctypes.c_int)
    c.qsort(a, 5, 4, ctypes.CFUNCTYPE(ctypes.c_int, P, P)(lambda x, y: x[0] - y[0]))
    assert list(a) == [1, 2, 3, 5, 9]
    assert ctypes.pythonapi.Py_IsInitialized() == 1


@test
def security():
    import hashlib, ssl, zoneinfo, datetime
    assert hashlib.sha256(b"abc").hexdigest().startswith("ba7816bf")
    assert ssl.create_default_context().cert_store_stats()["x509_ca"] > 100
    assert datetime.datetime(2026, 7, 1, tzinfo=zoneinfo.ZoneInfo("Europe/Berlin")).utcoffset().seconds == 7200


@test
def environments():
    subprocess.run([sys.executable, "-m", "venv", "--without-pip", "E:\\env"], check=True)
    r = subprocess.check_output(["E:\\env\\bin\\python.exe", "-c", "import sys; print(sys.prefix)"], text=True)
    assert r.strip().lower() == "e:\\env", r


print(f"pycheck: {failed} failed", flush=True)
