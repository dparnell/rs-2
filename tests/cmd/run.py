#!/usr/bin/env python3
"""Prepare, normalise and compare runs of the CMD.EXE comparison scripts.

  run.py prepare DIR            the scripts with CR LF, and GO.CMD, into DIR
  run.py check DIR LETTER       the outputs against tests/cmd/expected
  run.py expect DIR LETTER      keep the outputs as the expected ones
  run.py compare DIR A B [NN..] differences of the outputs A01.TXT and B01.TXT

GO.CMD LETTER INTERPRETER SOURCE WORK: runs each script with INTERPRETER in
a new directory WORK\\LETTERnn and leaves its output in SOURCE\\LETTERnn.TXT.
"""
import difflib, os, re, struct, sys
HERE = os.path.dirname(os.path.abspath(__file__))

def prepare(d):
    os.makedirs(d, exist_ok=True)
    names = sorted(n for n in os.listdir(HERE) if n.endswith(('.CMD', '.TXT')))
    for n in names:
        t = open(os.path.join(HERE, n), 'rb').read().replace(b'\r\n', b'\n').replace(b'\n', b'\r\n')
        open(os.path.join(d, n), 'wb').write(t)
    tests = [n[1:3] for n in names if re.match(r'T\d\d\.CMD', n)]
    # (`cmd` in the scripts is to be the interpreter tested, too.)
    L = ['@echo off', 'md %4', 'md %4\\%1', 'copy %2 %4\\%1\\CMD.EXE >nul', 'set PATH=%4\\%1;%PATH%', 'set COMSPEC=%4\\%1\\CMD.EXE', 'set PROMPT=($r)$p$g']
    for t in tests:
        w = '%4\\%1' + t
        files = [n for n in names if n[0] in 'SIE'] + ['T%s.CMD' % t]
        L += ['md ' + w] + ['copy %%3\\%s %s >nul' % (f, w) for f in files]
        L += ['cd ' + w, '%%COMSPEC%% /C T%s.CMD >%%4\\%%1%s.TXT 2>&1 <nul' % (t, t), 'copy %%4\\%%1%s.TXT %%3 >nul' % t, 'cd \\']
    L += ['echo done >%3\\%1DONE.TXT']
    open(os.path.join(d, 'GO.CMD'), 'wb').write('\r\n'.join(L + ['']).encode())

def messages(path):
    """(number, pattern) of the messages of a message file."""
    b = open(path, 'rb').read()
    n, first = struct.unpack_from('<HH', b, 11)
    at = struct.unpack_from('<H', b, 18)[0]
    o = list(struct.unpack_from('<%dI' % n, b, at)) + [len(b)]
    for i in range(n):
        t = b[o[i]:o[i + 1]]
        kind, t = chr(t[0]), t[1:].decode('cp850').replace('%0', '').split()
        if not t or kind in '?H':
            continue
        r = r'\s+'.join(re.sub(r'%\d', r'([^\n]*?)', re.escape(w).replace('\\%', '%')) for w in t)
        r = r.replace('%%', '%')
        num = 'SYS%04d' % (first + i)
        yield num, (num + r':\s+' if kind in 'EW' else '(?m:^)') + r + r'(?=\s|$)', len(r), kind

# The texts of rs2's messages are its own, IBM's CMD.EXE has IBM's in it:
# both become the message's number. (RS2_MSG=file,file)
MESSAGES = sorted((m for f in os.environ.get('RS2_MSG', '').split(',') if f for m in messages(f)), key=lambda m: -m[2])

# Those without a number that CMD prints.
PLAIN = {'SYS%04d' % n for n in (110, 1032, 1047, 1049, 1050, 1051, 1053, 1060, 1062, 1068, 1070, 1074, 1075, 1076, 1077, 1082, 1084, 1090,
                                 1119, 1243, 1249, 1514, 1516, 1673, 1674, 1766, 1813, 1907, 3155, 3156)}

def numbers(t):
    have = set(re.findall(r'SYS\d{4}', t))
    for num, pat, size, kind in MESSAGES:
        if (num in have) if kind in 'EW' else num in PLAIN:
            t = re.sub(pat, lambda m: '{%s%s}' % (num, ''.join(' ' + (g or '') for g in m.groups())), t)
    return t

def norm(p):
    t = open(p, 'rb').read().decode('cp850').replace('\r\n', '\n')
    t = re.sub(r'(?i)\b[A-Z]:\\[^\\\s>]*\\[A-Z](\d\d)(?!\d)', r'C:\\CT\\@\1', t)
    t = re.sub(r'\b(?:Sun|Mon|Tue|Wed|Thu|Fri|Sat) +\d\d?-\d\d-\d{4}\b', 'Day DD-DD-DDDD', t)
    t = re.sub(r'\b\d\d?-\d\d-\d\d\b', 'DD-DD-DD', t)
    t = re.sub(r'(?i)\b(?:[A-Z]:\\[^;\s>]*;)+(?:[A-Z]:\\[^;\s>]*)?', '<PATH>', t)
    t = re.sub(r'\b\d\d?:\d\d:\d\d\.\d\d\b', 'TT:TT:TT', t)
    t = re.sub(r' +[\d,]+( K)? bytes free', ' N bytes free', t)
    t = re.sub(r'(?i)(COMSPEC=).*', r'\1CMD', t)
    # The scripts' own directories and outputs, which DIR .. shows.
    t = re.sub(r'(?m)^[HIRW](\d\d| |$)', r'@\1', t)
    t = re.sub(r'(?m)^(@\d\d +TXT) +\d+', r'\1 N', t)
    t = re.sub(r'(?m)^(?:OS/2|rs2) Command Interpreter version [\d.]+\n.*\n', '<BANNER>\n', t)
    t = re.sub(r'(?m)^The (?:Operating System/2|rs2) Version is [\d.]+ *$', '<VERSION>', t)
    t = re.sub(r'[ \d]\d:\d\d[ap]\b', 'TT:TTx', t)
    t = re.sub(r' +\d+ bytes free', ' N bytes free', t)
    t = re.sub(r'\b[0-9A-F]{4}:[0-9A-F]{4}\b', 'SSSS:SSSS', t)
    t = re.sub(r'(\d)><', r'\1>>', numbers(t)).replace('((null))', '()')  # (IBM's CMD prints >> as ><)
    t = re.sub(r'(TXT N  DD-DD-DD  TT:TTx\n\{SYS1060 +\d+) \d+', r'\1 N', t)
    t = re.sub(r'\{SYS1516 .*\}', '{SYS1516}', t)
    return t.replace('\r', '<CR>').split('\n')

def compare(d, a, b, only):
    bad = 0
    for f in sorted(os.listdir(d)):
        m = re.match(r'%s(\d\d)\.TXT$' % a, f, re.I)
        if not m or only and m[1] not in only:
            continue
        q = os.path.join(d, b + m[1] + '.TXT')
        if not os.path.exists(q):
            print('missing', q); bad += 1; continue
        empty = [p for p in (os.path.join(d, f), q) if not os.path.getsize(p)]
        if empty:
            print('EMPTY (did the script run?)', *empty); bad += 1; continue
        x = [l for l in difflib.unified_diff(norm(os.path.join(d, f)), norm(q), a + m[1], b + m[1], lineterm='', n=2)]
        bad += sum(l.startswith('@@') for l in x)
        print('\n'.join(x) if x else 'T%s same' % m[1])
    print(bad, 'difference(s)')
    return bad

EXPECTED = os.path.join(HERE, 'expected')

def expect(d, letter, save):
    """Outputs of rs2's CMD against the ones kept in expected/ (save: keep these)."""
    bad = 0
    for n in sorted(n for n in os.listdir(HERE) if re.match(r'T\d\d\.CMD', n)):
        f, t = os.path.join(EXPECTED, n[:3] + '.txt'), '\n'.join(norm(os.path.join(d, letter + n[1:3] + '.TXT')))
        t = re.sub(r'(?m)[ \t]+$', '', t).rstrip() + '\n'
        if len(t) < 2: sys.exit(n + ': no output')
        if save:
            os.makedirs(EXPECTED, exist_ok=True)
            open(f, 'w').write(t)
            continue
        x = list(difflib.unified_diff(open(f).read().split('\n'), t.split('\n'), 'expected', 'now', lineterm='', n=2))
        bad += bool(x)
        print('\n'.join(x) if x else n[:3] + ' same')
    return bad

if sys.argv[1] == 'prepare': prepare(sys.argv[2])
elif sys.argv[1] in ('check', 'expect'): sys.exit(expect(sys.argv[2], sys.argv[3], sys.argv[1] == 'expect') > 0)
else: sys.exit(compare(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5:]) > 0)
