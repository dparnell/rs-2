#!/usr/bin/env python3
"""A small PostgreSQL client for tests (protocol 3, SCRAM-SHA-256, no TLS):
pgclient.py PORT PASSWORD [CLIENTS]: waits for the server, then checks
queries from outside, one after the other and from CLIENTS at once.

pgclient.py PORT PASSWORD crash FILE: checks that every row FILE has is
there (and nothing else that cannot be), then adds rows from four clients
until the server goes away, writing down in FILE what it confirmed."""
import base64, hashlib, hmac, os, socket, struct, sys, threading, time


class Pg:
    def __init__(self, port, password, user="postgres", db="postgres"):
        self.s = socket.create_connection(("127.0.0.1", port), 10)
        self.s.settimeout(40)
        self.buf = b""
        m = struct.pack("!i", 196608) + f"user\0{user}\0database\0{db}\0\0".encode()
        self.s.sendall(struct.pack("!i", len(m) + 4) + m)
        while True:
            t, b = self.msg()
            if t == b"R":
                k = struct.unpack("!i", b[:4])[0]
                if k == 10:
                    nonce = base64.b64encode(os.urandom(18)).decode()
                    bare = f"n=,r={nonce}"
                    d = ("n,," + bare).encode()
                    self.send(b"p", b"SCRAM-SHA-256\0" + struct.pack("!i", len(d)) + d)
                elif k == 11:
                    first = b[4:].decode()
                    f = dict(x.split("=", 1) for x in first.split(","))
                    assert f["r"].startswith(nonce)
                    salted = hashlib.pbkdf2_hmac("sha256", password.encode(), base64.b64decode(f["s"]), int(f["i"]))
                    mac = lambda k, d: hmac.new(k, d, "sha256").digest()
                    ck = mac(salted, b"Client Key")
                    last = f"c=biws,r={f['r']}"
                    auth = f"{bare},{first},{last}".encode()
                    proof = bytes(a ^ c for a, c in zip(ck, mac(hashlib.sha256(ck).digest(), auth)))
                    self.want = mac(mac(salted, b"Server Key"), auth)
                    self.send(b"p", f"{last},p={base64.b64encode(proof).decode()}".encode())
                elif k == 12:
                    assert base64.b64decode(b[4:].decode()[2:]) == self.want, "server signature"
                elif k:
                    raise Exception(f"authentication {k}")
            elif t == b"E":
                raise Exception(b.replace(b"\0", b" ").decode())
            elif t == b"Z":
                return

    def send(self, t, b):
        self.s.sendall(t + struct.pack("!i", len(b) + 4) + b)

    def take(self, n):
        while len(self.buf) < n:
            d = self.s.recv(65536)
            if not d:
                raise ConnectionError("closed")
            self.buf += d
        d, self.buf = self.buf[:n], self.buf[n:]
        return d

    def msg(self):
        h = self.take(5)
        return h[:1], self.take(struct.unpack("!i", h[1:])[0] - 4)

    def q(self, sql):
        self.send(b"Q", sql.encode() + b"\0")
        rows, err = [], None
        while True:
            t, b = self.msg()
            if t == b"D":
                n, o, r = struct.unpack("!h", b[:2])[0], 2, []
                for _ in range(n):
                    l = struct.unpack("!i", b[o : o + 4])[0]
                    o += 4
                    r.append(None if l < 0 else b[o : o + l].decode())
                    o += max(l, 0)
                rows.append(r)
            elif t == b"E":
                err = b.replace(b"\0", b" ").decode()
            elif t == b"Z":
                if err:
                    raise Exception(err)
                return rows


def after_crash(c, port, pw, name):
    c.q("create table if not exists k(who int, i int, t text, primary key(who, i))")
    known = [tuple(map(int, l.split())) for l in open(name)] if os.path.exists(name) else []
    have = {(int(a), int(b)) for a, b in c.q("select who, i from k where t = repeat(md5(i::text), 20)")}
    total = int(c.q("select count(*) from k")[0][0])
    lost = [k for k in known if k not in have]
    # One more than confirmed may be there for each client.
    more = len(have) - len(set(known))
    print(f"confirmed before: {len(known)}, there: {len(have)} of {total}, lost: {len(lost)}", flush=True)
    if lost or total != len(have) or more > 4:
        print("FAILED", lost[:5], flush=True)
        sys.exit(1)
    lock, out = threading.Lock(), open(name, "a")

    def work(k):
        p = Pg(port, pw)
        i = int(p.q(f"select coalesce(max(i), 0) from k where who = {k}")[0][0])
        with lock:
            for j in range(1, i + 1):
                if (k, j) not in known:
                    out.write(f"{k} {j}\n")
        try:
            while True:
                i += 1
                p.q(f"insert into k values ({k}, {i}, repeat(md5('{i}'), 20))")
                with lock:
                    out.write(f"{k} {i}\n")
                    out.flush()
        except (OSError, ConnectionError):
            pass

    ts = [threading.Thread(target=work, args=(k,)) for k in range(4)]
    [t.start() for t in ts]
    print("adding", flush=True)
    [t.join() for t in ts]


def main():
    port, pw = int(sys.argv[1]), sys.argv[2]
    crash = sys.argv[3:4] == ["crash"]
    n = 6 if crash or len(sys.argv) < 4 else int(sys.argv[3])
    end = time.time() + 150
    while True:
        try:
            c = Pg(port, pw)
            break
        except Exception as e:
            if time.time() > end:
                sys.exit(f"no connection: {e}")
            time.sleep(1)
    if crash:
        return after_crash(c, port, pw, sys.argv[4])
    print("outside:", c.q("select version()")[0][0])
    try:
        Pg(port, "wrong")
        sys.exit("a wrong password was accepted")
    except Exception as e:
        assert "password authentication failed" in str(e), e
    c.q("create table if not exists o(id serial primary key, who int, t text)")
    c.q("truncate o")
    bad = []

    def work(k):
        try:
            p = Pg(port, pw)
            for i in range(20):
                p.q(f"insert into o(who, t) values ({k}, repeat('x', {i * 100}))")
            big = p.q("select string_agg(md5(i::text), '') from generate_series(1, 20000) i")[0][0]
            assert hashlib.md5(big.encode()).hexdigest() == hashlib.md5("".join(hashlib.md5(str(i).encode()).hexdigest() for i in range(1, 20001)).encode()).hexdigest()
        except Exception as e:
            bad.append(f"client {k}: {e!r}")

    ts = [threading.Thread(target=work, args=(k,)) for k in range(n)]
    [t.start() for t in ts]
    [t.join() for t in ts]
    got = c.q("select count(*), count(distinct who), sum(length(t)) from o")[0]
    ok = not bad and got == [str(20 * n), str(n), str(19000 * n)]
    print("outside:", n, "clients at once:", got, "ok" if ok else "FAILED", *bad)
    sys.exit(not ok)


main()
