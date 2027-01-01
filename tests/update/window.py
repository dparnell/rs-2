#!/usr/bin/env python3
"""The Update rs2 window (PMUPD.EXE), in QEMU (docs/UPDATE.md, "Testing").

  window.py ISO LAYOUT WHAT   work/update/LAYOUT/base.img (run.py install) with its
                              desktop and the window open. WHAT happens there:
    release   a release is found, its download stopped and gone on with, the
              computer restarted from the window, and the update applied
    iso       the same with an ISO file the user chooses
    cancel    the update is cancelled when it is prepared
    error     there is no list of releases

Pictures of each step are in work/update/window-WHAT.
"""
import json, os, re, socket, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run

iso, layout, what = sys.argv[1:]
d = os.path.join(run.ROOT, 'work/update', f'window-{what}')
os.makedirs(d, exist_ok=True)
img = f'{d}/disk.img'
subprocess.run(['cp', '-c', f'{d}/../{layout}/base.img', img], check=True)
port, asked = run.serve(iso, 80 << 20)
run.tool('put', img, 'STARTUP.CMD', f'@START PMUPD.EXE /FROM:http://10.0.2.2:{1 if what == "error" else port}/releases\\nEXIT\\n')
run.tool('cmdline', img, 'x=1')
sock = f'/tmp/rs2-window-{os.getpid()}.sock'
vm = run.Vm(d, 'window', img, run.disc(iso, d) if what == 'iso' else None, more=['-qmp', f'unix:{sock},server,nowait'])


def q(cmd, **args):
    global f
    if not f:
        s = socket.socket(socket.AF_UNIX)
        s.connect(sock)
        f = s.makefile('rw')
        f.readline()
        q('qmp_capabilities')
    f.write(json.dumps({'execute': cmd, 'arguments': args}) + '\n')
    f.flush()
    while 'return' not in (r := json.loads(f.readline())):
        if 'error' in r:
            raise SystemExit(r)


f = None
at = 0


def key(*names):
    """Press them together."""
    for down in (True, False):
        for n in names if down else names[::-1]:
            q('input-send-event', events=[{'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': n}}}])
            time.sleep(.08)


def shot(name):
    time.sleep(.4)
    q('screendump', filename=f'{d}/{name}.png', format='png')


def state(want, limit=60):
    """Until the window says it is in this state (or says that)."""
    global at
    end = time.time() + limit
    while time.time() < end:
        t = vm.text()
        if m := re.compile(r'\[pmupd\] .*' + want + '.*').search(t, at):
            at = m.end()
            print(f'{time.time() - vm.start:5.0f} s  {m[0].strip()}', flush=True)
            return
        if vm.p.poll() is not None:
            break
        time.sleep(.1)
    if vm.p.poll() is None:
        shot('failed')
    vm.kill()
    print(vm.text()[at:][-2500:])
    sys.exit(f'FAILED: no "{want}"')


def type_(s):
    for c in s:
        key(*{':': ('shift', 'semicolon'), '\\': ('backslash',), '.': ('dot',)}.get(c, (c.lower(),)))


if what == 'error':
    state('Failed:')
    shot('error')
    key('alt', 't')
    state('Checking:')
    state('Failed:')
    vm.kill()
    print('PASSED')
    sys.exit()
state('Newer:')
shot('newer')
if what == 'iso':
    key('alt', 'i')
    time.sleep(2)
    type_(('D' if layout == 'FAT32' else 'E') + ':\\B.ISO')
    shot('dialog')
    key('ret')
    state('Reading:')
    time.sleep(3)
    shot('question')
    key('ret')
else:
    key('alt', 'd')
    state('Working:')
    time.sleep(3)
    shot('download')
    key('alt', 's')
    state('Newer: Stopped')
    shot('stopped')
    key('ret')
    state('Checking the download')
    shot('checking')
state('Ready:', 110)
shot('ready')
if what == 'cancel':
    key('alt', 'c')
    state('Newer:')
    shot('cancelled')
    vm.kill()
    left = [n for n in ('READY', 'RS2LIVE.ISO', 'APPLY.EXE', 'CHKDSK.EXE') if run.there(img, 'RS2\\UPDATE\\' + n)]
    print('FAILED, left over:' if left else 'PASSED', *left)
    sys.exit(bool(left))
key('ret')
time.sleep(1)
shot('restart')
key('ret')
vm.wait(time.time() - vm.start + 40)
print('restarted; asked:', len(asked), 'requests,', sum(1 for a in asked if a[1]), 'for the rest of a file')
vm = run.Vm(d, 'apply', img)
vm.wait(60)
ok = 'The update is complete' in vm.text()
r = subprocess.run([run.TOOL, 'compare', img, iso], capture_output=True, text=True)
print(r.stdout, r.stderr, end='')
print('PASSED' if ok and r.returncode == 0 else 'FAILED')
sys.exit(not (ok and r.returncode == 0))
