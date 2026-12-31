#!/usr/bin/env python3
"""A registry for tests: serves images that work/linux/NAME-TAG/ has
(manifest.json, config.json, layerN.tgz) to a VM, which reaches it as
10.0.2.2:PORT.  registry.py DIR [PORT]   (run with python3 -I)"""
import http.server, json, os, sys

top = os.path.abspath(sys.argv[1])
blobs, tags = {}, {}
for d in sorted(os.listdir(top)):
    m = os.path.join(top, d, "manifest.json")
    if not os.path.exists(m):
        continue
    man = json.load(open(m))
    name, tag = d.split("-", 1) if not d.startswith("hello-world") else ("hello-world", d[12:])
    tags[f"{name}:{tag}"] = m
    blobs[man["config"]["digest"]] = os.path.join(top, d, "config.json")
    for i, l in enumerate(man["layers"]):
        blobs[l["digest"]] = os.path.join(top, d, f"layer{i}.tgz")


class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        p = self.path.split("/")
        f = None
        if len(p) == 5 and p[1] == "v2":
            f = tags.get(f"{p[2]}:{p[4]}") if p[3] == "manifests" else blobs.get(p[4])
        body = open(f, "rb").read() if f else b"{}"
        self.send_response(200 if f else 404)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[2]) if len(sys.argv) > 2 else 5055), H).serve_forever()
