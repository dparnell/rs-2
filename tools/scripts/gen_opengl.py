#!/usr/bin/env python3
"""OPENGL.DLL's exports and OGL64.DLL's dispatcher (docs/GPU.md, "PGL").

OPENGL.DLL (userland/opengl) is the 32-bit DLL OS/2 programs import, with
OS/2 Warp 4's ordinals (userland/opengl/ordinals.txt). Each entry point is
a stub that puts its ordinal in EAX and calls OGL64.DLL in long mode with
the caller's stack (_System: arguments as dwords, left to right).
OGL64.DLL (userland64/opengl) turns them into System V calls: GL to Mesa
(EGL.DLL), GLU to Mesa's GLU built in, PGL to its own pgl.c.

Signatures come from Mesa's GL registry (gl.xml, work/mesa after
userland64/mesa/build.sh) and GLU's glu.h (work/opengl after
userland64/opengl/build.sh); PGL's are below.

    gen_opengl.py            write the three files
"""

import os
import re
import sys
import xml.etree.ElementTree as ET

ROOT = os.path.normpath(os.path.join(os.path.dirname(__file__), "..", ".."))
GL_XML = os.path.join(ROOT, "work/mesa/mesa-26.3.1/src/mesa/glapi/glapi/registry/gl.xml")
GLU_H = os.path.join(ROOT, "work/opengl/dl/glu-9.0.3/include/GL/glu.h")

# PGL: (return, argument count); every argument is a dword (handles,
# 32-bit pointers, ints), handled in userland64/opengl/pgl.c.
PGL = {
    "pglCreateContext": ("i", 4),
    "pglMakeCurrent": ("i", 3),
    "pglChooseConfig": ("i", 2),
    "pglQueryConfigs": ("i", 1),
    "pglDestroyContext": ("i", 2),
    "pglCopyContext": ("i", 4),
    "pglIsIndirect": ("i", 2),
    "pglSelectColorIndexPalette": ("i", 3),
    "pglUseFont": ("i", 7),
    "pglGetCurrentContext": ("i", 1),
    "pglGetCurrentWindow": ("i", 1),
    "pglWaitGL": ("i", 1),
    "pglWaitPM": ("v", 1),
    "pglSwapBuffers": ("v", 2),
    "pglQueryCapability": ("i", 1),
    "pglQueryVersion": ("v", 3),
    "pglUsePMBitmapFont": ("i", 5),
    "pglGrabFrontBitmap": ("i", 3),
    "pglReleaseFrontBitmap": ("i", 1),
}

# GLU entry points written by hand (32-bit callbacks): glucb.c.
GLU_SPECIAL = {"gluQuadricCallback", "gluTessCallback", "gluNurbsCallback"}
GLU_OBJECTS = ("GLUquadric", "GLUtesselator", "GLUnurbs", "GLUtriangulatorObj", "GLUquadricObj", "GLUnurbsObj")
# GL entry points that also go through pgl.c (single-buffered windows
# are shown when the program flushes).
GL_SPECIAL = {"glFlush", "glFinish"}


def kind(t):
    """How a C type travels in dwords: i (one), f (float), d (two: double), p (pointer)."""
    t = t.strip()
    if "*" in t or "[" in t:
        return "p"
    base = t.replace("const", "").strip()
    if base in ("GLdouble", "GLclampd"):
        return "d"
    if base in ("GLfloat", "GLclampf"):
        return "f"
    if base == "void":
        return "v"
    return "i"


def ordinals():
    out = []
    with open(os.path.join(ROOT, "userland/opengl/ordinals.txt")) as f:
        for line in f:
            if line.startswith("#") or not line.strip():
                continue
            o, n = line.split()
            out.append((int(o), n))
    return out


def gl_signatures():
    sigs = {}
    for cmd in ET.parse(GL_XML).getroot().iter("command"):
        proto = cmd.find("proto")
        if proto is None:
            continue
        name = proto.find("name").text
        ret = "".join(proto.itertext())[: -len(name)].strip()
        params = []
        for p in cmd.findall("param"):
            pname = p.find("name").text
            ptype = "".join(p.itertext())
            ptype = ptype[: ptype.rfind(pname)].strip()
            params.append((ptype, pname))
        sigs[name] = (ret, params)
    return sigs


def glu_signatures():
    sigs = {}
    pat = re.compile(r"GLAPI\s+(.+?)\s*GLAPIENTRY\s+(glu\w+)\s*\((.*?)\);")
    with open(GLU_H) as f:
        for ret, name, args in pat.findall(f.read()):
            params = []
            args = args.strip()
            if args and args != "void":
                for a in args.split(","):
                    a = a.strip()
                    m = re.match(r"(.*?[\s\*])(\w+)(\s*\[\d*\])?$", a)
                    ptype, pname, arr = m.group(1).strip(), m.group(2), m.group(3)
                    if arr:
                        ptype += " *"
                    params.append((ptype, pname))
            sigs[name] = (ret.strip(), params)
    return sigs


def wrapper(o, name, ret, params, call):
    """The C wrapper of entry `o`: arguments from the dword array `a`."""
    args = []
    at = 0
    obj = None
    for ptype, _ in params:
        k = kind(ptype)
        if k == "d":
            args.append(f"D(a + {at})")
            at += 2
        elif k == "f":
            args.append(f"F(a + {at})")
            at += 1
        elif k == "p":
            args.append(f"({ptype})P(a[{at}])")
            if at == 0 and any(x in ptype for x in GLU_OBJECTS):
                obj = args[-1]
            at += 1
        else:
            args.append(f"({ptype})a[{at}]")
            at += 1
    rk = kind(ret)
    if rk in ("f", "d"):
        sys.exit(f"{name}: returns {ret}")
    body = ""
    if obj:
        body += f"ogl_glu_object({obj}); "
    c = f"{call}({', '.join(args)})"
    if rk == "v":
        body += f"{c}; return 0;"
    elif rk == "p":
        body += f"return R({c});"
    else:
        body += f"return (uint32_t){c};"
    return f"static uint32_t e{o}(const uint32_t *a) {{ (void)a; {body} }} /* {name} */\n", at


def main():
    ords = ordinals()
    gl = gl_signatures()
    glu = glu_signatures()
    c = []
    c.append("/* Generated by tools/scripts/gen_opengl.py: OGL64.DLL's dispatcher. Entry n\n"
             " * is OPENGL.DLL's ordinal n; its arguments are the 32-bit caller's\n"
             " * dwords (_System). */\n\n")
    c.append('#include "ogl64.h"\n\n')
    table = []
    words = []
    for o, name in ords:
        if name in PGL:
            r, n = PGL[name]
            params = [("uint32_t", f"a{i}") for i in range(n)]
            w, at = wrapper(o, name, "void" if r == "v" else "uint32_t", params, "ogl_" + name)
        elif name.startswith("glu"):
            if name in GLU_SPECIAL:
                w = f"static uint32_t e{o}(const uint32_t *a) {{ ogl_{name}(P(a[0]), a[1], a[2]); return 0; }} /* {name} */\n"
                at = 3
            else:
                ret, params = glu[name]
                w, at = wrapper(o, name, ret, params, name)
        else:
            ret, params = gl[name]
            w, at = wrapper(o, name, ret, params, ("ogl_" + name) if name in GL_SPECIAL else name)
        c.append(w)
        table.append(f"    [{o}] = e{o},\n")
        words.append(at)
    n = max(o for o, _ in ords) + 1
    c.append(f"\nuint32_t (*const ogl_entries[{n}])(const uint32_t *) = {{\n")
    c.extend(table)
    c.append("};\n")
    with open(os.path.join(ROOT, "userland64/opengl/dispatch.c"), "w") as f:
        f.write("".join(c))

    with open(os.path.join(ROOT, "userland/opengl/exports.def"), "w") as f:
        f.write("; Generated by tools/scripts/gen_opengl.py\n")
        for o, name in ords:
            f.write(f"{name} @{o}\n")
    with open(os.path.join(ROOT, "userland/opengl/src/exports.rs"), "w") as f:
        f.write("//! Generated by tools/scripts/gen_opengl.py: OPENGL.DLL's entry points\n"
                "//! (name = ordinal), each a stub into OGL64.DLL (lib.rs).\n\n"
                "stubs! {\n")
        for o, name in ords:
            f.write(f"    {name} = {o},\n")
        f.write("}\n")
    print(f"gen_opengl: {len(ords)} entry points")


main()
