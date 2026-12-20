#!/usr/bin/env python3
"""Two machines on the network for the discovery tests (lansamba.sh):
\\\\MDNSHOST answers mDNS (its address is 10.0.2.2: the host, for a QEMU
guest) and WSDHOST in the workgroup WSDTEST answers WS-Discovery. QEMU's
user networking sends a guest's multicasts from a socket of the host,
which hears them as well. Only requests from this machine are answered.
usage: discohost.py [seconds]"""
import re, socket, struct, sys, threading, time, uuid

ME = uuid.uuid4()
NS = ('xmlns:soap="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" '
      'xmlns:wsd="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:wsdp="http://schemas.xmlsoap.org/ws/2006/02/devprof" '
      'xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07"')


def own_address():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.connect(("239.255.255.250", 3702))
    return s.getsockname()[0]


HOST = own_address()


def join(group, port):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    s.bind((group, port))
    s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(group) + socket.inet_aton(HOST))
    return s


def name(n):
    return b"".join(bytes([len(l)]) + l.encode() for l in n.split(".")) + b"\0"


def mdns():
    s = join("224.0.0.251", 5353)
    out = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    while True:
        q, frm = s.recvfrom(9000)
        if frm[0] != HOST or frm[1] == 5353:
            continue
        rr = lambda n, t, d: name(n) + struct.pack(">HHIH", t, 1, 10, len(d)) + d
        a = rr("mdnshost.local", 1, socket.inet_aton("10.0.2.2"))
        inst = "Found by mDNS._smb._tcp.local"
        if name("_smb._tcp.local") in q.lower():
            rrs = [rr("_smb._tcp.local", 12, name(inst)), rr(inst, 33, struct.pack(">HHH", 0, 0, 445) + name("mdnshost.local")), a]
        elif name("mdnshost.local") in q.lower():
            rrs = [a]
        else:
            continue
        print("mdns", q[12:40], flush=True)
        out.sendto(q[:2] + struct.pack(">HHHHH", 0x8400, 0, len(rrs), 0, 0) + b"".join(rrs), frm)


def envelope(action, to, body):
    return (f'<?xml version="1.0" encoding="utf-8"?><soap:Envelope {NS}><soap:Header><wsa:Action>{action}</wsa:Action>'
            f"<wsa:MessageID>urn:uuid:{uuid.uuid4()}</wsa:MessageID><wsa:RelatesTo>{to}</wsa:RelatesTo></soap:Header>"
            f"<soap:Body>{body}</soap:Body></soap:Envelope>").encode()


def wsd(port):
    """Like wsdd: the probe's answer has no address, the Resolve's has."""
    s = join("239.255.255.250", 3702)
    out = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    disco = "http://schemas.xmlsoap.org/ws/2005/04/discovery/"
    while True:
        q, frm = s.recvfrom(9000)
        q = q.decode("utf-8", "replace")
        m = re.search(r"MessageID>([^<]+)<", q)
        if frm[0] != HOST or not m:
            continue
        epr = f"<wsa:EndpointReference><wsa:Address>urn:uuid:{ME}</wsa:Address></wsa:EndpointReference>"
        if "/discovery/Probe<" in q:
            kind, more = "Probe", ""
        elif "/discovery/Resolve<" in q and str(ME) in q:
            kind, more = "Resolve", f"<wsd:XAddrs>http://{HOST}:{port}/{ME}</wsd:XAddrs>"
        else:
            continue
        print("wsd", kind, flush=True)
        body = f"<wsd:{kind}Matches><wsd:{kind}Match>{epr}{more}</wsd:{kind}Match></wsd:{kind}Matches>"
        out.sendto(envelope(disco + kind + "Matches", m[1], body), frm)


def http(s):
    while True:
        c, frm = s.accept()
        if frm[0] == HOST:
            c.settimeout(2)
            q = c.recv(9000).decode("utf-8", "replace")
            m = re.search(r"MessageID>([^<]+)<", q)
            body = envelope("http://schemas.xmlsoap.org/ws/2004/09/transfer/GetResponse", m[1] if m else "",
                            "<wsdp:FriendlyName>Found by WS-Discovery</wsdp:FriendlyName><pub:Computer>WSDHOST/Workgroup:WSDTEST</pub:Computer>")
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
            print("wsd Get", flush=True)
        c.close()


web = socket.create_server((HOST, 0))
for f, a in [(mdns, ()), (wsd, (web.getsockname()[1],)), (http, (web,))]:
    threading.Thread(target=f, args=a, daemon=True).start()
time.sleep(float(sys.argv[1]) if len(sys.argv) > 1 else 120)
