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

    gen_opengl.py            write the files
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


# GL types that are not dwords on both sides.
QWORD = ("GLint64", "GLuint64", "GLint64EXT", "GLuint64EXT")
INTPTR = ("GLintptr", "GLsizeiptr", "GLintptrARB", "GLsizeiptrARB")
HANDLES = ("GLsync", "GLeglImageOES", "GLeglClientBufferEXT")
# Types no entry point here takes or returns (commands with them are left out).
UNSUPPORTED = ("GLvdpauSurfaceNV", "GLVULKANPROCNV", "GLDEBUGPROCAMD")
# Callbacks into the program: written by hand (wgl.c).
CALLBACKS = {"glDebugMessageCallback", "glDebugMessageCallbackARB"}


def kind(t):
    """How a C type travels: i (a dword), f (float), d (double: two
    dwords), q (64-bit integer: two dwords), s (pointer-sized integer:
    a dword, sign-extended), p (pointer), v (void)."""
    t = t.strip()
    if "*" in t or "[" in t:
        return "p"
    base = t.replace("const", "").strip()
    if base in ("GLdouble", "GLclampd"):
        return "d"
    if base in ("GLfloat", "GLclampf"):
        return "f"
    if base in QWORD:
        return "q"
    if base in INTPTR:
        return "s"
    if base in HANDLES:
        return "p"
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
    """{name: (return type, [(type, name, len)])} of every GL command, and
    the names desktop GL has (its versions and extensions)."""
    root = ET.parse(GL_XML).getroot()
    sigs = {}
    for cmd in root.iter("command"):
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
            params.append((ptype, pname, p.get("len")))
        sigs[name] = (ret, params)
    desktop = set()
    for f in root.iter("feature"):
        if f.get("api") == "gl":
            for c in f.iter("command"):
                desktop.add(c.get("name"))
    for e in root.iter("extension"):
        if "gl" not in e.get("supported", "").split("|"):
            continue
        for req in e.iter("require"):
            if req.get("api") in (None, "gl"):
                for c in req.iter("command"):
                    desktop.add(c.get("name"))
    return sigs, desktop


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
                    params.append((ptype, pname, None))
            sigs[name] = (ret.strip(), params)
    return sigs


def count_expr(ln, offsets):
    """The C expression for a `len` attribute: a number, a parameter or
    COMPSIZE(parameter); None if it is anything else."""
    if ln is None:
        return None
    m = re.fullmatch(r"COMPSIZE\((\w+)\)", ln)
    if m:
        ln = m.group(1)
    if ln.isdigit():
        return ln
    if ln in offsets:
        return f"a[{offsets[ln]}]"
    return None


def wrapper(o, name, ret, params, call, proc=False):
    """The C wrapper of entry `o` (arguments from the dword array `a`) and
    how many dwords it takes; None if a type here cannot travel. With
    `proc`, the function is found through eglGetProcAddress."""
    if any(u in t for t, _, _ in params for u in UNSUPPORTED) or any(u in ret for u in UNSUPPORTED):
        return None
    offsets = {}
    at = 0
    for ptype, pname, _ in params:
        offsets[pname] = at
        at += 2 if kind(ptype) in ("d", "q") else 1
    args = []
    pre = []
    post = []
    obj = None
    for ptype, pname, ln in params:
        k = kind(ptype)
        at = offsets[pname]
        flat = ptype.replace(" ", "")
        pointee = flat.replace("const", "").rstrip("*")
        if flat.count("*") >= 2:
            if flat.startswith("const"):
                # An array of pointers: each widened.
                n = count_expr(ln, offsets)
                if n is None:
                    return None
                pre.append(f"void **t{at} = ogl_ptrs(a[{at}], {n});")
                post.append(f"free(t{at});")
                args.append(f"({ptype})t{at}")
            elif ln == "1":
                # A pointer the call stores: narrowed for the caller.
                pre.append(f"void *t{at} = 0;")
                post.append(f"if (a[{at}]) *(uint32_t *)P(a[{at}]) = R(t{at});")
                args.append(f"({ptype})&t{at}")
            else:
                return None
        elif k == "p" and pointee in INTPTR:
            n = count_expr(ln, offsets)
            if n is None or not flat.startswith("const"):
                return None
            pre.append(f"intptr_t *t{at} = ogl_iptrs(a[{at}], {n});")
            post.append(f"free(t{at});")
            args.append(f"({ptype})t{at}")
        elif k == "d":
            args.append(f"D(a + {at})")
        elif k == "q":
            args.append(f"Q(a + {at})")
        elif k == "f":
            args.append(f"F(a + {at})")
        elif k == "s":
            args.append(f"({ptype})(int32_t)a[{at}]")
        elif k == "p":
            args.append(f"({ptype})P(a[{at}])")
            if at == 0 and any(x in ptype for x in GLU_OBJECTS):
                obj = args[-1]
        else:
            args.append(f"({ptype})a[{at}]")
    words = sum(2 if kind(t) in ("d", "q") else 1 for t, _, _ in params)
    rk = kind(ret)
    if rk in ("f", "d"):
        return None
    body = ""
    if proc:
        body += (f"static __typeof__({name}) *f; "
                 f"if (!f && !(f = (__typeof__({name}) *)ogl_proc(\"{name}\"))) return 0; ")
        call = "f"
    if obj:
        body += f"ogl_glu_object({obj}); "
    body += " ".join(pre) + (" " if pre else "")
    c = f"{call}({', '.join(args)})"
    if rk == "v":
        body += f"{c}; "
        result = "0"
    else:
        cast = {"p": "uint32_t", "q": "uint64_t"}.get(rk, "uint32_t")
        if rk == "p":
            body += f"uint32_t r = R({c}); "
        else:
            body += f"{cast} r = ({cast}){c}; "
        result = "r"
    body += " ".join(post) + (" " if post else "")
    body += f"return {result};"
    return f"static uint64_t e{o}(const uint32_t *a) {{ (void)a; {body} }} /* {name} */\n", words


def wrapper64(o, name, ret, params, call, proc=False, ci=False):
    """The entry of `o` for 64-bit Win32 programs: a function in Windows'
    x64 convention with the C types themselves, so nothing is widened or
    narrowed. It puts its arguments in a structure and has them passed on
    (`c<o>`) on the thread's own stack (ogl_w64_run). With `ci`, color
    index contexts get it first, as dwords (a pointer's high half beside
    them)."""
    fields = [(t, f"a{i}") for i, (t, _, _) in enumerate(params)]
    void = kind(ret) == "v"
    out = []
    if fields or not void:
        out.append(f"struct s{o} {{ " + "".join(f"{t} {n}; " for t, n in fields) + ("" if void else f"{ret} r; ") + "};\n")
        get = f"struct s{o} *s = p; "
    else:
        get = "(void)p; "
    body = get
    if ci:
        words = []
        high = "0"
        for t, n in fields:
            k = kind(t)
            if k == "f":
                words.append(f"FW(s->{n})")
            elif k == "d":
                words += [f"DW(s->{n}, 0)", f"DW(s->{n}, 1)"]
            elif k == "p":
                words.append(f"(uint32_t)(uintptr_t)s->{n}")
                high = f"(uintptr_t)s->{n} >> 32"
            else:
                words.append(f"(uint32_t)s->{n}")
        body += (f"if (ogl_ci_count) {{ uint32_t d[] = {{{', '.join(words or ['0'])}}}; uint64_t r; "
                 f"if (ogl_ci_call64({o}, d, {high}, &r)) {{ {'' if void else f's->r = ({ret})r; '}return; }} }} ")
    if proc:
        body += (f"static __typeof__({name}) *f; "
                 f"if (!f && !(f = (__typeof__({name}) *)ogl_proc(\"{name}\"))) return; ")
        call = "f"
    if params and any(x in params[0][0] for x in GLU_OBJECTS):
        body += "ogl_glu_object((void *)s->a0); "
    body += ("" if void else "s->r = ") + f"{call}({', '.join('s->' + n for _, n in fields)});"
    out.append(f"static void c{o}(void *p) {{ {body} }}\n")
    args = ", ".join(f"{t} {n}" for t, n in fields) or "void"
    if fields or not void:
        run = f"struct s{o} s = {{{', '.join(n for _, n in fields) or '0'}}}; ogl_w64_run(c{o}, &s);" + ("" if void else " return s.r;")
    else:
        run = f"ogl_w64_run(c{o}, 0);"
    out.append(f"static WIN64 {ret} w{o}({args}) {{ {run} }} /* {name} */\n")
    return "".join(out)


# WGL, for Win32 programs (W32GL.DLL): (return, argument count), all
# dwords; handled in userland64/opengl/wgl.c. The ordinals follow GLU's.
WGL = [
    ("wglChoosePixelFormat", "i", 2),
    ("wglDescribePixelFormat", "i", 4),
    ("wglGetPixelFormat", "i", 1),
    ("wglSetPixelFormat", "i", 3),
    ("wglSwapBuffers", "i", 1),
    ("wglCreateContext", "i", 1),
    ("wglDeleteContext", "i", 1),
    ("wglMakeCurrent", "i", 2),
    ("wglGetCurrentContext", "i", 0),
    ("wglGetCurrentDC", "i", 0),
    ("wglShareLists", "i", 2),
    ("wglCopyContext", "i", 3),
    ("wglCreateLayerContext", "i", 2),
    ("wglDescribeLayerPlane", "i", 5),
    ("wglSetLayerPaletteEntries", "i", 5),
    ("wglGetLayerPaletteEntries", "i", 5),
    ("wglRealizeLayerPalette", "i", 3),
    ("wglSwapLayerBuffers", "i", 2),
    ("wglUseFontBitmapsA", "i", 4),
    ("wglUseFontBitmapsW", "i", 4),
    ("wglUseFontOutlinesA", "i", 8),
    ("wglUseFontOutlinesW", "i", 8),
    ("wglSwapMultipleBuffers", "i", 2),
    ("wglGetExtensionsStringARB", "i", 1),
    ("wglGetExtensionsStringEXT", "i", 0),
    ("wglCreateContextAttribsARB", "i", 3),
    ("wglChoosePixelFormatARB", "i", 6),
    ("wglGetPixelFormatAttribivARB", "i", 6),
    ("wglGetPixelFormatAttribfvARB", "i", 6),
    ("wglSwapIntervalEXT", "i", 1),
    ("wglGetSwapIntervalEXT", "i", 0),
    ("wglMakeContextCurrentARB", "i", 3),
    ("wglGetCurrentReadDCARB", "i", 0),
]
WGL_FIRST = 370
# W32GL's own calls into OGL64 (not exported): its start (W32USER's
# Rs2W32DcWindow) and whether wglGetProcAddress has a name.
INTERNAL = [("ogl_w32_init", 420, 1), ("ogl_w32_has", 421, 1)]
assert WGL_FIRST + len(WGL) <= 420
# GLU's functions IBM's OPENGL.DLL has not (GLU 1.2 and 1.3: the
# tessellator's polygons, gluCheckExtension, ...): from here.
GLU_EXTRA_FIRST = 430
# PGL calls OPENGL.DLL does itself (Rust, with GPI: font.rs).
PGL_OWN = {"pglUseFont", "pglUsePMBitmapFont", "pglGrabFrontBitmap", "pglReleaseFrontBitmap"}
# WGL calls W32GL does itself (Rust, not stubs into OGL64).
W32_OWN = {"wglUseFontBitmapsA", "wglUseFontBitmapsW", "wglUseFontOutlinesA", "wglUseFontOutlinesW"}
# GL's other commands (later versions, extensions): from here.
EXT_FIRST = 1000


def main():
    ords = ordinals()
    gl, desktop = gl_signatures()
    glu = glu_signatures()
    c = []
    c.append("/* Generated by tools/scripts/gen_opengl.py: OGL64.DLL's dispatcher. Entry n\n"
             " * is OPENGL.DLL's ordinal n (1-369) or W32GL.DLL's (WGL from 370, GL's\n"
             " * other commands from 1000); its arguments are the 32-bit caller's\n"
             " * dwords (_System or stdcall). */\n\n")
    c.append("#define GL_GLEXT_PROTOTYPES\n#include \"ogl64.h\"\n\n#include <stdlib.h>\n\n")
    table = []
    words = {}
    # The entries for 64-bit Win32 programs (dispatch64.c).
    c64 = []
    table64 = []
    with open(os.path.join(ROOT, "userland64/opengl/ci.c")) as f:
        hooked = set(re.findall(r"OGL_(gl\w+)", f.read()))

    def add64(o, name, ret, params, call, proc=False):
        c64.append(wrapper64(o, name, ret, params, call, proc, name in hooked))
        table64.append(f"    [{o}] = w{o},\n")

    for o, name in ords:
        if name in PGL_OWN:
            words[name] = (o, PGL[name][1])
            continue
        if name in PGL:
            r, n = PGL[name]
            params = [("uint32_t", f"a{i}", None) for i in range(n)]
            w, at = wrapper(o, name, "void" if r == "v" else "uint32_t", params, "ogl_" + name)
        elif name.startswith("glu"):
            if name in GLU_SPECIAL:
                w = f"static uint64_t e{o}(const uint32_t *a) {{ ogl_{name}(P(a[0]), a[1], a[2]); return 0; }} /* {name} */\n"
                at = 3
                add64(o, name, "void", [("void *", "o", None), ("GLenum", "which", None), ("uintptr_t", "fn", None)], "ogl_" + name)
            else:
                ret, params = glu[name]
                w, at = wrapper(o, name, ret, params, name)
                add64(o, name, ret, params, name)
        else:
            ret, params = gl[name]
            w, at = wrapper(o, name, ret, params, ("ogl_" + name) if name in GL_SPECIAL else name)
            add64(o, name, ret, params, ("ogl_" + name) if name in GL_SPECIAL else name)
        c.append(w)
        table.append(f"    [{o}] = e{o},\n")
        words[name] = (o, at)
    w32 = [(o, name) for o, name in ords if not name.startswith("pgl")]
    for i, (name, r, n) in enumerate(WGL):
        o = WGL_FIRST + i
        if name in W32_OWN:
            words[name] = (o, n)
            w32.append((o, name))
            continue
        params = [("uint32_t", f"a{i}", None) for i in range(n)]
        w, at = wrapper(o, name, "uint32_t", params, "ogl_" + name)
        # Handles are numbers of 32 bits, pointers are whole.
        add64(o, name, "uint64_t", [("uint64_t", p, None) for _, p, _ in params], "ogl_" + name)
        c.append(w)
        table.append(f"    [{o}] = e{o},\n")
        words[name] = (o, at)
        w32.append((o, name))
    have = {name for _, name in ords}
    o = GLU_EXTRA_FIRST
    for name in sorted(glu):
        if name in have:
            continue
        ret, params = glu[name]
        w = wrapper(o, name, ret, params, name)
        if w is None:
            continue
        add64(o, name, ret, params, name)
        c.append(w[0])
        table.append(f"    [{o}] = e{o},\n")
        words[name] = (o, w[1])
        w32.append((o, name))
        o += 1
    assert o < EXT_FIRST
    for name, o, n in INTERNAL:
        params = [("uint32_t", f"a{i}", None) for i in range(n)]
        w, at = wrapper(o, name, "uint32_t", params, name)
        add64(o, name, "uint64_t", [("uint64_t", p, None) for _, p, _ in params], name)
        c.append(w)
        table.append(f"    [{o}] = e{o},\n")
    o = EXT_FIRST
    skipped = []
    for name in sorted(desktop - have):
        ret, params = gl[name]
        if name in CALLBACKS:
            w = (f"static uint64_t e{o}(const uint32_t *a) {{ ogl_{name}(a[0], a[1]); return 0; }} /* {name} */\n", 2)
        else:
            w = wrapper(o, name, ret, params, name, proc=True)
        if w is None:
            skipped.append(name)
            continue
        if name in CALLBACKS:
            add64(o, name, "void", [("uintptr_t", "fn", None), ("uintptr_t", "user", None)], "ogl_" + name)
        else:
            add64(o, name, ret, params, name, proc=True)
        c.append(w[0])
        table.append(f"    [{o}] = e{o},\n")
        words[name] = (o, w[1])
        w32.append((o, name))
        o += 1
    n = o
    c.append(f"\nuint64_t (*const ogl_entries[{n}])(const uint32_t *) = {{\n")
    c.extend(table)
    c.append("};\n")
    c.append(f"const unsigned ogl_nentries = {n};\n")
    with open(os.path.join(ROOT, "userland64/opengl/dispatch.c"), "w") as f:
        f.write("".join(c))
    with open(os.path.join(ROOT, "userland64/opengl/dispatch64.c"), "w") as f:
        f.write("/* Generated by tools/scripts/gen_opengl.py: OGL64.DLL's entries for 64-bit\n"
                " * Win32 programs (the 64-bit W32GL.DLL), numbered as dispatch.c's, in\n"
                " * Windows' x64 convention. */\n\n"
                "#define GL_GLEXT_PROTOTYPES\n#include \"ogl64.h\"\n\n"
                "#define WIN64 __attribute__((ms_abi))\n"
                "static inline uint32_t FW(float f) { uint32_t w; memcpy(&w, &f, 4); return w; }\n"
                "static inline uint32_t DW(double d, int i) { uint32_t w[2]; memcpy(w, &d, 8); return w[i]; }\n\n")
        f.write("".join(c64))
        f.write(f"\nvoid *const ogl_entries_w64[{n}] = {{\n" + "".join(table64) + "};\n")
        f.write(f"const unsigned ogl_nentries_w64 = {n};\n")

    with open(os.path.join(ROOT, "userland64/opengl/ordinals.h"), "w") as f:
        f.write("/* Generated by tools/scripts/gen_opengl.py: OGL64.DLL's entry numbers\n"
                " * (dispatch.c) by name. */\n\n")
        for name, (o, _) in sorted(words.items(), key=lambda x: x[1][0]):
            if name.startswith("gl") and not name.startswith("glu"):
                f.write(f"#define OGL_{name} {o}\n")
    with open(os.path.join(ROOT, "userland/opengl/exports.def"), "w") as f:
        f.write("; Generated by tools/scripts/gen_opengl.py\n")
        for o, name in ords:
            f.write(f"{name} @{o}\n")
    with open(os.path.join(ROOT, "userland/opengl/src/exports.rs"), "w") as f:
        f.write("//! Generated by tools/scripts/gen_opengl.py: OPENGL.DLL's entry points\n"
                "//! (name = ordinal), each a stub into OGL64.DLL (lib.rs).\n\n"
                "stubs! {\n")
        for o, name in ords:
            if name not in PGL_OWN:
                f.write(f"    {name} = {o},\n")
        f.write("}\n")

    with open(os.path.join(ROOT, "userland/w32gl/exports.def"), "w") as f:
        f.write("; Generated by tools/scripts/gen_opengl.py\n")
        f.write("wglGetProcAddress @1\n")
        for o, name in w32:
            f.write(f"{name} @{o}\n")
    with open(os.path.join(ROOT, "userland/w32gl/src/exports.rs"), "w") as f:
        f.write("//! Generated by tools/scripts/gen_opengl.py: W32GL.DLL's entry points\n"
                "//! (name = OGL64 entry / bytes of arguments), each a stdcall stub into\n"
                "//! OGL64.DLL (lib.rs).\n\n"
                "stubs! {\n")
        for o, name in w32:
            if name not in W32_OWN:
                f.write(f"    {name} = {o} / {words[name][1] * 4},\n")
        for name, o, n in INTERNAL:
            f.write(f"    {name} = {o} / {n * 4},\n")
        f.write("}\n")
    print(f"gen_opengl: {len(ords)} OPENGL.DLL entry points, {len(w32) + 1} W32GL.DLL's; "
          f"{len(skipped)} GL commands left out")


main()
