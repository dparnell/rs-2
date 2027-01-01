#!/usr/bin/env python3
"""The servers SCHAN32.EXE and SCHAN64.EXE speak with, on the host (the
programs reach it as 10.0.2.2, QEMU's user network): TLS by Python's ssl
(OpenSSL), and an http server with the authority's certificate, its list of
withdrawn certificates and its answers about them (OCSP). Everything is
made anew at the start, in a directory of its own, for some days.

    tlsserver.py [host the certificates' addresses name, 10.0.2.2]
"""
import base64, http.server, os, socket, ssl, subprocess, sys, tempfile, threading, urllib.parse

HOST = sys.argv[1] if len(sys.argv) > 1 else "10.0.2.2"
WEB = 14480
d = tempfile.mkdtemp(prefix="tlsserver")
P256 = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"]
P384 = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:secp384r1"]
RSA = ["-newkey", "rsa:2048"]
LIST = f"crlDistributionPoints = URI:http://{HOST}:{WEB}/list.crl\n"
ASK = f"authorityInfoAccess = OCSP;URI:http://{HOST}:{WEB}/ocsp\n"
DEAD = f"crlDistributionPoints = URI:http://{HOST}:{WEB}/none.crl\n"

# name: port, key, where withdrawal is said, dates, authority, versions
V12, V13 = ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3
NOW = ("260101000000Z", "491231000000Z")
SERVERS = {
    "good": (14430, P256, LIST, NOW, "ca", V12, V13),
    "rsa": (14431, RSA, LIST, NOW, "ca", V12, V12),
    "p384": (14432, P384, ASK, NOW, "ca", V13, V13),
    "stranger": (14433, P256, "", NOW, "other", V12, V13),
    "old": (14434, P256, LIST, ("200101000000Z", "210101000000Z"), "ca", V12, V13),
    "gone": (14435, P256, LIST, NOW, "ca", V12, V13),
    "goneask": (14436, P256, ASK, NOW, "ca", V12, V13),
    "nolist": (14437, P256, "", NOW, "ca", V12, V13),
    "offline": (14438, P256, DEAD, NOW, "ca", V12, V13),
}


def run(*a, **k):
    r = subprocess.run(["openssl", *a], cwd=d, capture_output=True, **k)
    if r.returncode:
        sys.exit(f"openssl {' '.join(a)}: {r.stderr.decode()}")


def make():
    with open(f"{d}/c", "w") as f:
        f.write("[ca]\ndefault_ca=d\n[d]\ndatabase=index\nserial=serial\ncrlnumber=number\nnew_certs_dir=.\ndefault_md=sha256\npolicy=p\nunique_subject=no\n[p]\ncommonName=supplied\n")
        for n, s in SERVERS.items():
            f.write(f"[{n}]\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:test.example,DNS:*.wild.example,IP:{HOST}\n{s[2]}")
    open(f"{d}/index", "w").close()
    for n, t in (("serial", "1001"), ("number", "01")):
        with open(f"{d}/{n}", "w") as f:
            f.write(t + "\n")
    for a in ("ca", "other"):
        run("req", "-x509", *RSA, "-nodes", "-keyout", f"{a}.key", "-out", f"{a}.pem", "-days", "60", "-subj", f"/CN=rs2 test {a}", "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    run("x509", "-in", "ca.pem", "-outform", "der", "-out", "ca.cer")
    for n, (_, key, _, dates, a, _, _) in SERVERS.items():
        run("req", *key, "-nodes", "-keyout", f"{n}.key", "-out", f"{n}.csr", "-subj", f"/CN={n}")
        run("ca", "-batch", "-config", "c", "-in", f"{n}.csr", "-out", f"{n}.pem", "-cert", f"{a}.pem", "-keyfile", f"{a}.key", "-extensions", n, "-startdate", dates[0], "-enddate", dates[1], "-notext")
        if n.startswith("gone"):
            run("ca", "-config", "c", "-revoke", f"{n}.pem", "-cert", "ca.pem", "-keyfile", "ca.key")
    run("ca", "-config", "c", "-gencrl", "-crldays", "30", "-cert", "ca.pem", "-keyfile", "ca.key", "-out", "list.pem")
    run("crl", "-in", "list.pem", "-outform", "der", "-out", "list.crl")


class Web(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = None
        if self.path in ("/ca.cer", "/ca.pem", "/list.crl"):
            with open(d + self.path, "rb") as f:
                body = f.read()
        elif self.path.startswith("/ocsp/"):
            q = base64.b64decode(urllib.parse.unquote(self.path[6:]))
            n = tempfile.mktemp(dir=d)
            with open(n, "wb") as f:
                f.write(q)
            run("ocsp", "-index", "index", "-CA", "ca.pem", "-rsigner", "ca.pem", "-rkey", "ca.key", "-rmd", "sha256", "-reqin", n, "-respout", n + ".r", "-ndays", "10")
            with open(n + ".r", "rb") as f:
                body = f.read()
        print("http", self.path[:40], "none" if body is None else len(body), flush=True)
        self.send_response(404 if body is None else 200)
        self.send_header("Content-Length", str(len(body or b"")))
        self.end_headers()
        self.wfile.write(body or b"")

    def log_message(self, *a):
        pass


def talk(name, ctx, s):
    """What comes goes back; "bye\\n" ends it, from this side."""
    s.settimeout(30)
    try:
        with ctx.wrap_socket(s, server_side=True) as t:
            print(name, t.version(), t.cipher()[0], t.selected_alpn_protocol(), flush=True)
            while data := t.recv(65536):
                if data.endswith(b"bye\n"):
                    t.unwrap()
                    return
                t.sendall(data)
    except OSError as e:
        print(name, e, flush=True)


def serve(name, port, low, high):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version, ctx.maximum_version = low, high
    ctx.load_cert_chain(f"{d}/{name}.pem", f"{d}/{name}.key")
    ctx.set_alpn_protocols(["h2", "http/1.1"])
    l = socket.create_server(("127.0.0.1", port))
    while True:
        s, _ = l.accept()
        threading.Thread(target=talk, args=(name, ctx, s), daemon=True).start()


make()
for n, s in SERVERS.items():
    threading.Thread(target=serve, args=(n, s[0], s[5], s[6]), daemon=True).start()
print("ready", d, flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", WEB), Web).serve_forever()
