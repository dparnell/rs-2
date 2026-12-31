#!/usr/bin/env python3
"""FRAME32 (or FRAME64) in a VM with the mouse driven over QMP: drags of
a title bar and a border the program draws itself, and double clicks
(docs/WIN32.md, "Windows without a frame"); PMXTEST: the same with a PM
program (docs/PM.md, "Moving and sizing"). Needs `cargo xtask build`.

usage: python3 -I tools/scripts/frametest.py [FRAME32|FRAME64|PMXTEST]
The run's files are in work/run-mouse-frame32 (serial.log, title.png...);
ends with 0 when every check passed."""
import json, os, re, signal, socket, subprocess, sys, tempfile, time

root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
prog = sys.argv[1] if len(sys.argv) > 1 else 'FRAME32'
run = f'{root}/work/run-mouse-{prog.lower()}'
os.makedirs(run, exist_ok=True)
log = run + '/serial.log'
if os.path.exists(log):
    os.remove(log)
vm = subprocess.Popen(['cargo', 'xtask', 'run', '--built', '--headless', '--usb-tablet', '--timeout', '110',
                       '--init', f'RS2\\{prog}.EXE ' + ('TRACK' if prog == 'PMXTEST' else 'MOUSE')], cwd=root, env=dict(os.environ, RS2_RUN_DIR=run),
                      stdout=open(run + '/xtask.log', 'w'), stderr=subprocess.STDOUT, start_new_session=True)
qmp = None


def q(cmd, **args):
    global qmp
    if qmp is None:
        path = run + '/qemu-qmp.sock'
        if len(path) >= 100:  # as xtask's socket_path
            h = 0xcbf29ce484222325
            for b in run.encode():
                h = (h ^ b) * 0x100000001b3 & (1 << 64) - 1
            path = os.path.join(tempfile.gettempdir(), f'rs2-{h:016x}-qemu-qmp.sock')
        s = socket.socket(socket.AF_UNIX)
        s.connect(path)
        qmp = s.makefile('rw')
        qmp.readline()
        q('qmp_capabilities')
    qmp.write(json.dumps({'execute': cmd, 'arguments': args}) + '\n')
    qmp.flush()
    while True:
        r = json.loads(qmp.readline())
        if 'error' in r:
            raise SystemExit(r)
        if 'return' in r:
            return


def size():
    q('screendump', filename=run + '/size.ppm')
    time.sleep(.2)
    return [int(x) for x in open(run + '/size.ppm', 'rb').read(30).split()[1:3]]


def move(x, y):
    q('input-send-event', events=[{'type': 'abs', 'data': {'axis': a, 'value': int((v + .5) * 32768 / n)}}
                                  for a, v, n in (('x', x, width), ('y', y, height))])
    time.sleep(.1)


def button(down):
    q('input-send-event', events=[{'type': 'btn', 'data': {'down': down, 'button': 'left'}}])
    time.sleep(.1)


def keys(*names):
    for n in names:
        for d in (True, False):
            q('input-send-event', events=[{'type': 'key', 'data': {'down': d, 'key': {'type': 'qcode', 'data': n}}}])
            time.sleep(.1)


def esc():
    keys('esc')


def drag(x, y, to_x, to_y, held=lambda: None):
    move(x - 5, y)
    move(x, y)
    button(True)
    time.sleep(.3)
    for i in range(1, 6):
        move(x + (to_x - x) * i // 5, y + (to_y - y) * i // 5)
    time.sleep(.2)
    held()
    button(False)


def double(x, y):
    move(x, y)
    for d in (True, False, True, False):
        button(d)


STEPS = {
    'title': lambda: drag(300, 165, 380, 215),
    'border': lambda: drag(677, 400, 737, 400),
    'client': lambda: drag(400, 400, 380, 380),
    'small': lambda: drag(717, 380, 400, 380),
    'large': lambda: drag(557, 380, 1000, 380),
    'snap': lambda: drag(857, 380, 790, 380),
    'hold': lambda: drag(400, 190, 420, 100),
    'outline': lambda: drag(400, 160, 420, 180),
    'title2': lambda: drag(400, 165, 440, 205),
    'corner': lambda: drag(638, 488, 500, 350),
    'sizekeys': lambda: keys('right', 'right', 'right', 'right', 'ret'),
    'movekeys': lambda: keys('left', 'left', 'esc'),
    # PMXTEST (its y goes up from 768).
    'pmove': lambda: drag(300, 368, 380, 328),
    'psize': lambda: drag(600, 368, 900, 368),
    'pesc': lambda: drag(400, 368, 460, 300, esc),
    'poutline': lambda: drag(400, 368, 360, 388),
    'pescline': lambda: drag(400, 368, 460, 300, esc),
    'pcorner': lambda: drag(598, 566, 300, 350),
    'ptitle': lambda: drag(340, 278, 400, 308),
    'double': lambda: double(400, 190),
    'again': lambda: double(400, 10),
}
done, text, start = set(), '', time.time()
while vm.poll() is None and time.time() - start < 125:
    time.sleep(.2)
    text = open(log, 'rb').read().decode('latin1') if os.path.exists(log) else ''
    if ' done: ' in text or 'PANIC' in text:
        break
    for name in re.findall(r'(?:frame32|pmxtest) ready: (\w+)', text):
        if name not in done:
            done.add(name)
            width, height = size()
            STEPS[name]()
            q('screendump', filename=f'{run}/{name}.ppm')
if vm.poll() is None:
    os.killpg(vm.pid, signal.SIGTERM)
    vm.wait()
lines = re.findall(r'(?:frame32 (?:FAILED|done)|FAIL |pmxtest done).*', text)
print(f'{prog}, {time.time() - start:.0f} s:', *(lines or ['no result, see ' + log]), sep='\n')
sys.exit(not re.search(r'done: 0 failure', text))
