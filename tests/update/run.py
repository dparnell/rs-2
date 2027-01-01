#!/usr/bin/env python3
"""Updates of an installed rs2, in QEMU (docs/UPDATE.md, "Testing").

  run.py install ISO LAYOUT     work/update/LAYOUT/base.img: a disk with ISO
                                installed (FAT32, HPFS or JFS) and a user's changes
  run.py update ISO LAYOUT [--http] [--cuts N [--late]] [--halfway NAME] [--bios]
                                a copy of it updated by RS2UPD from ISO (over HTTP:
                                as a release) and compared with it; with --cuts the
                                machine loses its power N times while it is applied

ISO is made by `cargo xtask iso --dist --release`, the next one from it by
`updtool next A.ISO B.ISO v0.9.2`. LAYOUTs can run at the same time.
"""
import argparse, hashlib, http.server, json, os, random, shutil, subprocess, sys, threading, time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TOOL = os.path.join(ROOT, 'tests/update/target/release/updtool')
FW = os.environ.get('RS2_OVMF_DIR', '/opt/homebrew/share/qemu')


def tool(*a):
    return subprocess.run([TOOL, *a], check=True, capture_output=True, text=True).stdout


def there(img, path):
    return subprocess.run([TOOL, 'get', img, path], capture_output=True).returncode == 0


class Vm:
    """One start of the machine; -no-reboot: it ends when rs2 restarts."""

    def __init__(self, d, name, disk=None, cd=None, bios=False, more=()):
        self.log = f'{d}/{name}.log'
        if os.path.exists(self.log):
            os.remove(self.log)
        vars_ = f'{d}/vars.fd'
        if not os.path.exists(vars_):
            shutil.copy(f'{FW}/edk2-i386-vars.fd', vars_)
        c = ['qemu-system-x86_64', '-machine', 'q35', '-cpu', 'max', '-m', '1G', '-smp', '2', '-no-reboot', '-display', 'none',
             '-serial', f'file:{self.log}', '-netdev', 'user,id=n0', '-device', 'e1000,netdev=n0,romfile=']
        if not bios:
            c += ['-drive', f'if=pflash,format=raw,readonly=on,file={FW}/edk2-x86_64-code.fd', '-drive', f'if=pflash,format=raw,file={vars_}']
        if disk:
            c += ['-drive', f'format=raw,file={disk}']
        if cd:
            c += ['-cdrom', cd, '-boot', 'd']
        self.p = subprocess.Popen(c + list(more))
        self.start = time.time()

    def text(self):
        try:
            return open(self.log, 'rb').read().decode('latin1')
        except FileNotFoundError:
            return ''

    def wait(self, limit, for_text=None):
        """Until the machine ends, or says `for_text`; True then."""
        while time.time() - self.start < limit:
            if self.p.poll() is not None:
                return True
            if for_text and for_text in self.text():
                return True
            if 'RS2UPD) ended, code 1' in self.text() or 'did not succeed' in self.text():
                break
            time.sleep(0.2)
        self.kill()
        print(self.text()[-1500:])
        sys.exit(f'{self.log}: failed, or nothing after {limit} s')

    def kill(self):
        self.p.kill()
        self.p.wait()


def install(iso, layout, d):
    # (`a`: the options)
    cd = f'{d}/install.iso'
    shutil.copy(iso, cd)
    tool('cmdline', cd, f'init=OS2\\INSTALL.EXE -- /DISK:1 /NEW:{layout} /YES')
    img = f'{d}/base.img'
    if os.path.exists(img):
        os.remove(img)
    with open(img, 'wb') as f:
        f.truncate(a.size << 20)
    # (The firmware's boot order from before would leave out the disc.)
    if os.path.exists(f'{d}/vars.fd'):
        os.remove(f'{d}/vars.fd')
    vm = Vm(d, 'install', img, cd)
    vm.wait(60)
    os.remove(cd)
    # A user's changes: a file, one in CONFIG.SYS, one in an INI file's place.
    tool('put', img, 'MYFILE.TXT', 'mine')
    tool('put', img, 'CONFIG.SYS', tool('get', img, 'CONFIG.SYS').replace('\r\n', '\\n') + 'SET MINE=KEPT\\n')
    tool('put', img, 'OS2\\MY.INI', 'my settings')
    print(f'{layout}: installed in {time.time() - vm.start:.0f} s:', tool('get', img, 'RS2\\VERSION').strip())


def serve(iso, rate=None):
    """GitHub's list of releases with this ISO, which breaks off once (`rate`: at most so
    many bytes a second)."""
    size = os.path.getsize(iso)
    digest = hashlib.sha256(open(iso, 'rb').read()).hexdigest()
    asked = []

    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            asked.append((self.path, self.headers.get('Range')))
            if self.path == '/releases':
                a = {'name': 'rs2-live.iso', 'state': 'uploaded', 'size': size, 'digest': 'sha256:' + digest,
                     'browser_download_url': f'http://10.0.2.2:{port}/get'}
                b = json.dumps([{'tag_name': 'v0.9.3', 'draft': False, 'prerelease': False, 'published_at': '2027-01-03T00:00:00Z', 'assets': []},
                                {'tag_name': 'v0.9.2', 'draft': False, 'prerelease': False, 'published_at': '2027-01-02T00:00:00Z', 'assets': [a]}]).encode()
                self.send_response(200)
                self.send_header('Content-Length', str(len(b)))
                self.end_headers()
                self.wfile.write(b)
            elif self.path == '/get':
                self.send_response(302)
                self.send_header('Location', '/file')
                self.send_header('Content-Length', '0')
                self.end_headers()
            else:
                r = self.headers.get('Range')
                at = int(r[6:-1]) if r else 0
                self.send_response(206 if r else 200)
                self.send_header('Content-Length', str(size - at))
                self.end_headers()
                with open(iso, 'rb') as f:
                    f.seek(at)
                    left = size - at if r else size // 3
                    while left > 0:
                        b = f.read(min(1 << 20, left))
                        self.wfile.write(b)
                        left -= len(b)
                        if rate:
                            time.sleep(len(b) / rate)

    class Server(http.server.ThreadingHTTPServer):
        def handle_error(self, *a):
            pass  # (The other side went away.)

    s = Server(('127.0.0.1', 0), H)
    port = s.server_address[1]
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return port, asked


def disc(iso, d):
    """A disc with the ISO on it, as a file: too big to be handed over otherwise."""
    dir_, cd = f'{d}/disc', f'{d}/disc.iso'
    shutil.rmtree(dir_, ignore_errors=True)
    os.makedirs(dir_)
    os.link(iso, f'{dir_}/B.ISO')
    subprocess.run(['hdiutil', 'makehybrid', '-quiet', '-ov', '-iso', '-joliet', '-o', cd, dir_], check=True)
    return cd


def update(a, d):
    img = f'{d}/disk.img'
    subprocess.run(['cp', '-c', f'{d}/base.img', img]).returncode and shutil.copy(f'{d}/base.img', img)
    if a.http:
        port, asked = serve(a.iso)
        what, cd = f'/FROM:http://10.0.2.2:{port}/releases', None
    else:
        cd = disc(a.iso, d)
        what = ('D' if a.layout == 'FAT32' else 'E') + ':\\B.ISO'
    tool('cmdline', img, f'init=OS2\\RS2UPD.EXE -- {what} /YES')
    vm = Vm(d, 'prepare', img, cd, a.bios)
    vm.wait(80, 'The update is prepared.')
    time.sleep(1)
    vm.kill()
    print(f'{a.layout}: prepared in {time.time() - vm.start:.0f} s')
    if a.http:
        print('  asked:', asked)
    tool('cmdline', img, 'init=OS2\\CMD.EXE')
    if a.halfway:
        tool('halfway', img, a.halfway)
        print('  kernels:', tool('kernels', img).strip())
    rnd, done = random.Random(a.seed), False
    for i in range(a.cuts):
        vm = Vm(d, f'cut{i}', img, None, a.bios)
        vm.wait(60, ' 99%' if a.late else 'Updating to')
        t = rnd.uniform(0, a.span)
        time.sleep(t)
        if vm.p.poll() is not None:
            print(f'  cut {i}: done before {t:.1f} s')
            break
        shown = vm.text().replace('\r', '\n').strip().split('\n')[-1][-60:]
        vm.kill()
        done = not there(img, 'RS2\\UPDATE\\READY') or 'DONE' in tool('get', img, 'RS2\\UPDATE\\READY')
        print(f'  cut {i} after {t:.2f} s: {shown!r}', tool('kernels', img).strip(), '(all done)' if done else '', flush=True)
        if done:
            break
    if not done and there(img, 'RS2\\UPDATE\\READY'):
        vm = Vm(d, 'apply', img, None, a.bios)
        vm.wait(80)
        print(f'{a.layout}: applied in {time.time() - vm.start:.0f} s')
        if 'The update is complete' not in vm.text():
            print(vm.text()[-2000:])
            sys.exit(f'{a.layout}: not complete')
    def compare():
        r = subprocess.run([TOOL, 'compare', img, a.iso] + (['--files'] if done else []), capture_output=True, text=True)
        print(r.stdout, r.stderr, end='')
        ok = r.returncode == 0
        config = tool('get', img, 'CONFIG.SYS')
        for want in ('SET MINE=KEPT', 'SET ADDED=BY-UPDATE'):
            if config.count(want) != 1:
                ok = False
                print(f'  CONFIG.SYS: {want}: {config.count(want)} times')
        if tool('get', img, 'MYFILE.TXT') != 'mine' or tool('get', img, 'OS2\\MY.INI') != 'my settings':
            ok = False
            print("  the user's files are not what they were")
        return ok

    def after():
        # It starts, as the new version, and has nothing left to do.
        ok = True
        tool('cmdline', img, 'init=OS2\\CMD.EXE -- /C TYPE C:\\RS2\\VERSION')
        vm = Vm(d, 'after', img, None, a.bios)
        vm.wait(60, 'rs2 v0.9.2')
        time.sleep(1)
        if 'applying the update' in vm.text() or 'not shut down cleanly' in vm.text():
            ok = False
            print('  the next start was not a clean one')
        vm.kill()
        return ok

    if done:
        # The power went when all was in place: this start checks the volumes
        # and deletes what is left over.
        tool('cmdline', img, 'init=OS2\\CMD.EXE')
        vm = Vm(d, 'clean', img, None, a.bios)
        vm.wait(60, '[C:\\]')
        time.sleep(1)
        vm.kill()
        ok = compare()
        if a.layout != 'FAT32' and 'consistent' not in vm.text():
            ok = False
            print('  CHKDSK did not run')
    else:
        ok = compare()
        ok = after() and ok
    print(f'{a.layout}: {"PASSED" if ok else "FAILED"}')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('what', choices=['install', 'update'])
    p.add_argument('iso')
    p.add_argument('layout', choices=['FAT32', 'HPFS', 'JFS'])
    p.add_argument('--http', action='store_true')
    p.add_argument('--bios', action='store_true')
    p.add_argument('--cuts', type=int, default=0)
    p.add_argument('--span', type=float, default=30, help='cut within this many seconds of the start of the update')
    p.add_argument('--late', action='store_true', help='count --span from 99 percent: the kernel is being replaced')
    p.add_argument('--halfway', metavar='NAME', help='start applying with the kernel under this name only (KERNEL.NEW, KERNEL.OLD)')
    p.add_argument('--seed', type=int, default=1)
    p.add_argument('--size', type=int, default=3072, help='of the disk to install on, in MB')
    p.add_argument('--dir', help='work/update/LAYOUT')
    a = p.parse_args()
    base = os.path.join(ROOT, 'work/update', a.layout)
    d = a.dir or base
    os.makedirs(d, exist_ok=True)
    if d != base and not os.path.exists(f'{d}/base.img'):
        subprocess.run(['cp', '-c', f'{base}/base.img', f'{d}/base.img'], check=True)
    install(a.iso, a.layout, d) if a.what == 'install' else update(a, d)
