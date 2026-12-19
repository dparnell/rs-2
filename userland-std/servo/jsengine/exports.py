#!/usr/bin/env python3
"""exports.py: write ../../exports/JSENGINE.txt, the C and C++ functions and
data of SpiderMonkey that the mozjs crate declares and its archives define:
JSENGINE.DLL exports them for Servo (docs/JAVASCRIPT.md, "The DLL"). To be run again
(after building jsengine) when mozjs changes."""
import glob, os, re, subprocess, sys
here = os.path.dirname(os.path.abspath(__file__))
t = os.path.join(here, '../target/dyn/x86_64-unknown-linux-gnu/release/build/mozjs_sys/*/out/build')
build = max((d for d in glob.glob(t) if os.path.exists(d + '/js/src/build/libjs_static.a')), key=os.path.getmtime)
names = set()
for f in ('jsapi.rs', 'gluebindings.rs'):
    s = open(f'{build}/{f}').read()
    names |= set(re.findall(r'link_name = "(?:\\u\{1\})?([^"]+)"', s))
    names |= set(re.findall(r'^\s*pub (?:fn|static(?: mut)?) (\w+)', s, re.M))
root = subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip()
nm = glob.glob(root + '/lib/rustlib/*/bin/llvm-nm')[0]
archives = [f'{build}/js/src/build/libjs_static.a', f'{build}/libjsapi.a', f'{build}/libjsglue.a']
out = subprocess.run([nm, '--defined-only', '--extern-only', '-j', *archives], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout
# abort: rustc exports no weak symbol, and C code in Servo calls it.
have = sorted(names & set(out.split()) | {"abort"})
open(os.path.join(here, '../../exports/JSENGINE.txt'), 'w').write('\n'.join(have) + '\n')
print(len(have), 'of', len(names), 'names')
