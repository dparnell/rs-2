# The test server for WebRS2 (tools/scripts/webtest.sh, docs/BROWSER.md):
# serves a directory over HTTP/1.1 with keep-alive, ETag and
# Last-Modified validators (304 for conditional requests), and
# Cache-Control: max-age=3600 for images, no-cache for the rest. /api/time
# answers JSON (no-store) with the connection's number; POST /api/echo
# answers what it was sent. Each request is logged with its connection's
# number, so connections kept open show as repeated numbers.
# Usage: server.py DIR PORT
import hashlib, http.server, itertools, json, os, sys, time
from email.utils import formatdate, parsedate_to_datetime

ROOT, PORT = sys.argv[1], int(sys.argv[2])
CONN = itertools.count(1)

class H(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def setup(self):
        super().setup()
        self.conn = next(CONN)

    def log_message(self, fmt, *args):
        sys.stdout.write('conn=%d %s\n' % (self.conn, fmt % args))
        sys.stdout.flush()

    def send(self, code, body, ctype, extra=()):
        self.send_response(code)
        self.send_header('Content-Type', ctype)
        self.send_header('Content-Length', str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        if self.command != 'HEAD':
            self.wfile.write(body)

    def do_GET(self):
        path = self.path.split('?')[0]
        if path == '/api/time':
            body = json.dumps({'time': time.strftime('%H:%M:%S'), 'connection': self.conn, 'query': self.path.partition('?')[2]}).encode()
            return self.send(200, body, 'application/json', [('Cache-Control', 'no-store')])
        f = os.path.join(ROOT, path.lstrip('/') or 'index.html')
        if os.path.isdir(f):
            f = os.path.join(f, 'index.html')
        if not os.path.isfile(f):
            return self.send(404, b'<h1>Not found</h1>', 'text/html')
        data = open(f, 'rb').read()
        etag = '"%s"' % hashlib.md5(data).hexdigest()[:16]
        mtime = os.path.getmtime(f)
        lm = formatdate(mtime, usegmt=True)
        ext = os.path.splitext(f)[1].lower()
        ctype = {'.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css', '.png': 'image/png', '.json': 'application/json'}.get(ext, 'application/octet-stream')
        cc = 'max-age=3600' if ext == '.png' else 'no-cache'
        extra = [('ETag', etag), ('Last-Modified', lm), ('Cache-Control', cc)]
        inm = self.headers.get('If-None-Match')
        ims = self.headers.get('If-Modified-Since')
        if inm == etag or (inm is None and ims and int(mtime) <= parsedate_to_datetime(ims).timestamp()):
            self.send_response(304)
            for k, v in extra:
                self.send_header(k, v)
            self.end_headers()
            return
        self.send(200, data, ctype, extra)

    do_HEAD = do_GET

    def do_POST(self):
        n = int(self.headers.get('Content-Length') or 0)
        data = self.rfile.read(n)
        if self.path.startswith('/api/echo'):
            body = json.dumps({'got': data.decode('utf-8', 'replace'), 'type': self.headers.get('Content-Type', ''), 'connection': self.conn}).encode()
            return self.send(200, body, 'application/json', [('Cache-Control', 'no-store')])
        return self.send(200, b'<h1>Posted</h1><p>' + data + b'</p>', 'text/html')

http.server.ThreadingHTTPServer(('127.0.0.1', PORT), H).serve_forever()
