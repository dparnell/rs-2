// JS64 --test: the modules ffi and os2, imports, files and timers. A module.
import * as ffi from "ffi";
import * as os2 from "os2";
import { POINTL, RECTL, DosOpen, DosWrite, DosRead, DosClose, DosDelete } from "os2";

const checks = [];
const check = (name, f) => checks.push([name, f]);
const same = (a, b) => {
    const show = v => JSON.stringify(v, (_, x) => typeof x === "bigint" ? x + "n" : x);
    if (show(a) !== show(b)) throw new Error(`${show(a)}, expected ${show(b)}`);
    return true;
};
const throws = (f, text) => {
    try { f(); } catch (e) { if (String(e).includes(text)) return true; throw new Error(`threw ${e}, expected ${text}`); }
    throw new Error(`did not throw ${text}`);
};

// ---- Functions of OS/2 ----
check("os2: a DOSCALLS function and a ref", () => {
    const n = os2.ref?.("ULONG") ?? ffi.ref("ULONG");
    return os2.DosQuerySysInfo(os2.QSV_VERSION_MAJOR, os2.QSV_VERSION_MAJOR, n, 4) === 0 && n.value === 20;
});
check("os2: a file through DOSCALLS", () => {
    const name = "C:\\JS64TEST.TMP", text = "Written by JavaScript: \u00e4\u00f6\u00fc\r\n";
    const h = ffi.ref("ULONG"), action = ffi.ref("ULONG"), n = ffi.ref("ULONG");
    const open = (flags, mode) => DosOpen(name, h, action, 0, os2.FILE_NORMAL, flags, mode, null);
    same(open(os2.OPEN_ACTION_CREATE_IF_NEW | os2.OPEN_ACTION_REPLACE_IF_EXISTS, os2.OPEN_ACCESS_WRITEONLY | os2.OPEN_SHARE_DENYWRITE), 0);
    const bytes = ffi.encode(text);
    same([DosWrite(h.value, bytes, bytes.length, n), n.value, DosClose(h.value)], [0, bytes.length, 0]);
    same(open(os2.OPEN_ACTION_OPEN_IF_EXISTS, os2.OPEN_ACCESS_READONLY | os2.OPEN_SHARE_DENYNONE), 0);
    const back = new Uint8Array(100);
    same([DosRead(h.value, back, 100, n), n.value, DosClose(h.value)], [0, bytes.length, 0]);
    same(bytes.length, text.length);
    same([...back.subarray(0, n.value)], [...bytes]);
    return same([DosDelete(name), DosDelete(name)], [0, 2]);
});
check("os2: structures DosFindFirst fills in", () => {
    const find = ffi.ref("ULONG", 0xffffffff), count = ffi.ref("ULONG", 1), f = new os2.FILEFINDBUF3();
    same(os2.DosFindFirst("C:\\RS2", find, os2.MUST_HAVE_DIRECTORY | os2.FILE_DIRECTORY, f, os2.FILEFINDBUF3.size, count, os2.FIL_STANDARD), 0);
    os2.DosFindClose(find.value);
    return f.achName === "RS2" && (f.attrFile & os2.FILE_DIRECTORY) !== 0;
});
check("os2: strings from a DLL", () => {
    const p = ffi.ref("PVOID");
    const rc = os2.DosScanEnv("PATH", p);
    return rc === 0 && ffi.string(p.value).length > 3 && ffi.string(p.value) === env("PATH");
});
check("os2: the names of functions", () => os2.DosBeep.name === "DosBeep" && typeof os2.WinGetMsg === "function");
check("os2: macros", () => same([os2.MPFROM2SHORT(0x1234, 0xfffe), os2.SHORT1FROMMP(0xfffe1234), os2.SHORT2FROMMP(0xfffe1234), os2.MAKELONG(1, -1), os2.HIUSHORT(-1), os2.TRUE],
    [0xfffe1234, 0x1234, 0xfffe, -65535, 65535, 1]));
check("os2: constants", () => same([os2.WM_CREATE, os2.WC_FRAME, os2.HWND_DESKTOP], [1, 0xffff0001, 1]));

// ---- Any function of any DLL ----
check("ffi: a DLL by name and ordinal", () => {
    const d = ffi.load("DOSCALLS");
    const sysinfo = d.func(348, "ULONG", "ULONG, ULONG, PVOID, ULONG");
    const a = new Uint32Array(2);
    return sysinfo(11, 12, a, 8) === 0 && a[0] === 20;
});
check("ffi: what is not there", () => throws(() => ffi.load("NOSUCH"), "NOSUCH: the DLL cannot be loaded: error 126") &&
    throws(() => ffi.load("DOSCALLS").func("DosNoSuch"), "no function DosNoSuch"));
check("ffi: wrong arguments are errors", () => {
    const f = ffi.callback("u32(u8, i16, pointer)", () => 7);
    const g = ffi.func(f, "u32", "u8 a, i16 b, pointer c");
    return same(g(255, -1, null), 7) && throws(() => g(1, 2), "3 arguments expected, not 2") && throws(() => g(256, 0, 0), "argument 1: 256 is not an unsigned 8-bit integer") &&
        throws(() => g(1, 1.5, 0), "argument 2: is not a 16-bit integer") && throws(() => g(1, 1, {}), "argument 3: is an object without an address") &&
        throws(() => g(1, 1, undefined), "argument 3: is not an address") && throws(() => os2.DosBeep(440), "DosBeep: 2 arguments expected, not 1");
});
check("ffi: integers, floats and arguments on the stack", () => {
    const types = "i8, u8, f32, i16, u16, f64, i32, u32, i64, u64, f64, f64, f64, f64, f64, f64, f64, bool8, pointer".replace("bool8", "BOOL");
    const values = [-1, 200, 0.5, -300, 60000, 1e300, -70000, 4e9, -5n, 2n ** 63n, 1.25, 2, 3, 4, 5, 6, 7.75, 1, 2 ** 40];
    let got;
    const f = ffi.func(ffi.callback(`f64(${types})`, (...a) => { got = a; return a[5]; }), "f64", types);
    const r = f(...values);
    return same(got, values) && same(r, 1e300);
});
check("ffi: results of all sizes", () => {
    const one = (t, v) => ffi.func(ffi.callback(`${t}()`, () => v), t, "")();
    return same([one("i8", -2), one("u8", 254), one("i16", -2), one("u16", 65534), one("i32", -2), one("u32", 0xfffffffe), one("f32", 0.25), one("pointer", 5), one("void", 5)],
        [-2, 254, -2, 65534, -2, 0xfffffffe, 0.25, 5, undefined]) && one("i64", -(2n ** 62n)) === -(2n ** 62n) && one("u64", 2n ** 64n - 1n) === 2n ** 64n - 1n;
});
check("ffi: a 32-bit function and back", () => {
    let got;
    const f = ffi.callback("i32(i32, u32, i16, string, f64, i64)", (...a) => { got = a; return -6; }, { bits32: true });
    const r = ffi.func(f, "i32", "i32, u32, i16, string, f64, i64", { bits32: true })(-1, 0xffffffff, -2, "thirty-two", 0.125, 2n ** 40n);
    return same([r, got], [-6, [-1, 0xffffffff, -2, "thirty-two", 0.125, 2n ** 40n]]);
});
check("ffi: a 32-bit DLL", () => {
    const pm = ffi.load32("PMWIN");
    if (!pm.bits32) throw new Error("not a 32-bit module");
    // WinQueryVersion(hab)
    const version = pm.func("WinQueryVersion", "ULONG", "ULONG")(0);
    return version !== 0;
});
check("ffi: strings in the code page", () => {
    let got;
    const f = ffi.func(ffi.callback("void(pointer, string)", (p, s) => { got = [[...new Uint8Array(ffi.view(p, 4))], s]; }), "void", "string, string");
    f("\u00e4b\u2026".slice(0, 2), "\u00fc\u00df");
    return same(got, [[0x84, 98, 0, got[0][3]], "\u00fc\u00df"]);
});
check("ffi: buffers copied in and out, and others as they are", () => {
    const fill = ffi.func(ffi.callback("pointer(pointer, u32)", (p, n) => { const a = new Uint8Array(ffi.view(p, n)); for (let i = 0; i < n; i++) a[i] *= 2; return p; }), "pointer", "pointer, u32");
    const own = new Uint8Array([1, 2, 3]), low = new Uint8Array(ffi.alloc(3));
    low.set([4, 5, 6]);
    fill(own, 3);
    const p = fill(low, 3);
    return same([[...own], [...low], p === ffi.addressOf(low), p < 2 ** 32], [[2, 4, 6], [8, 10, 12], true, true]) && throws(() => ffi.addressOf(own), "no fixed address");
});

// ---- Structures ----
const Inner = ffi.struct("Inner", "UCHAR a; ULONG b");
const Outer = ffi.struct("Outer", "CHAR tag; LONGLONG big; Inner in; USHORT list[3]; CHAR name[8]; PSZ text; Inner two[2]; f64 d; PVOID p");
check("struct: sizes and places", () => same([POINTL.size, RECTL.size, Inner.size, Outer.size, Outer.offset("big"), Outer.offset("list"), Outer.offset("name"), Outer.offset("text"), Outer.offset("two"), Outer.offset("p")],
    [8, 16, 8, 80, 8, 24, 30, 40, 48, 72]));
check("struct: fields", () => {
    const o = new Outer({ tag: -1, big: 5, in: { a: 1, b: 2 }, list: [7, 8, 9], name: "much too long", text: "hello", d: 0.5 });
    o.two[1].b = 77;
    o.list[1] = 88;
    gc();
    return same([o.tag, o.big, o.in.b, [...o.list], o.name, o.text, o.two[1].b, o.d, o.p], [-1, 5n, 2, [7, 88, 9], "much to", "hello", 77, 0.5, 0]) &&
        same(Outer.at(o.address).name, "much to") && same(Outer.at(o).address, o.address) && JSON.stringify(new POINTL({ x: 1, y: -2 })) === '{"x":1,"y":-2}';
});
check("struct: arrays of them", () => {
    const a = POINTL.array(3);
    a.forEach((p, i) => { p.x = i; });
    return a[2].address === a.address + 16 && POINTL.at(a.address + 16).x === 2;
});
check("struct: as 32-bit code has it", () => ffi.struct("Old", "USHORT a; PVOID p; PSZ s", { bits32: true }).size === 12);
check("memory stays while it is used", () => {
    const keep = [];
    for (let i = 0; i < 3000; i++) { const p = new POINTL({ x: i, y: -i }); if (i % 100 === 0) keep.push(p); }
    gc();
    const fill = []; for (let i = 0; i < 3000; i++) fill.push(new RECTL({ xLeft: 99, yBottom: 99, xRight: 99, yTop: 99 }));
    return keep.every((p, i) => p.x === i * 100 && p.y === -i * 100);
});

// ---- Functions DLLs call ----
check("callback: what it throws comes out of the call", () => {
    const f = ffi.func(ffi.callback("ULONG(ULONG)", n => { if (n) throw new RangeError("from the callback"); return 3; }), "ULONG", "ULONG");
    return throws(() => f(1), "RangeError: from the callback") && f(0) === 3;
});
check("callback: calls in calls", () => {
    const fib = n => n < 2 ? n : call(n - 1) + call(n - 2);
    const call = ffi.func(ffi.callback("ULONG(ULONG)", fib), "ULONG", "ULONG");
    return call(15) === 610;
});
check("callback: released and made again", () => {
    let last;
    for (let i = 0; i < 2000; i++) { const f = () => i; last = ffi.func(ffi.callback("ULONG()", f), "ULONG", "")(); ffi.release(f); if (last !== i) return `${last} for ${i}`; }
    return true;
});
check("callback: the same function has one address", () => { const f = () => 0; return ffi.callback("PFNWP", f) === ffi.callback("PFNWP", f); });

// ---- Modules and the host ----
writeFile("C:\\JS64A.JS", "export const here = import.meta.filename, main = import.meta.main; export let n = 1; export { b } from './JS64B.JS'; export default class A {}");
writeFile("C:\\JS64B.JS", "import * as a from './js64a.js'; export const b = () => a.n + 1; import data from './JS64.JSN' with { type: 'json' }; export { data };");
writeFile("C:\\JS64.JSN", '{"answer": 42}');
const a = await import("C:/JS64A.JS");
check("import of files, around in a circle", () => same([a.here, a.main, a.n, a.b(), a.default.name], ["C:\\JS64A.JS", false, 1, 2, "A"]));
const { data } = await import("C:\\JS64B.JS");
check("import of JSON", () => data.answer === 42);
const missing = await import("C:\\NOSUCH.JS").catch(e => String(e));
check("import of what is not there", () => missing.includes("C:\\NOSUCH.JS: "));
const broken = await (writeFile("C:\\JS64C.JS", "let x = ;"), import("C:\\JS64C.JS")).catch(e => `${e.name} ${e.lineNumber}`);
check("import of a file with an error", () => broken === "SyntaxError 1");
for (const f of ["JS64A.JS", "JS64B.JS", "JS64C.JS", "JS64.JSN"]) DosDelete("C:\\" + f);
const order = [];
await new Promise(done => {
    setTimeout(() => { order.push(3); done(); }, 30);
    setTimeout(() => order.push(2), 10);
    setTimeout(() => { order.push(1); Promise.resolve().then(() => order.push("job")); }, 0);
    clearTimeout(setTimeout(() => order.push("never"), 5));
    let n = 0; const id = setInterval(() => { if (++n === 3) clearInterval(id); order.push("i"); }, 4);
});
check("timers", () => same([order.filter(x => x !== "i"), order.filter(x => x === "i").length], [[1, "job", 2, 3], 3]));
check("files", () => {
    writeFile("C:\\JS64D.TMP", "\u00e4\n"); appendFile("C:\\JS64D.TMP", new Uint8Array([66]));
    const r = [readFile("C:\\JS64D.TMP"), [...readBytes("C:\\JS64D.TMP")]];
    DosDelete("C:\\JS64D.TMP");
    return same(r, ["\u00e4\nB", [0xc3, 0xa4, 10, 66]]) && throws(() => readFile("C:\\JS64D.TMP"), "C:\\JS64D.TMP");
});

for (const [name, f] of checks) {
    try {
        const r = f();
        result(name, r === true ? "" : `returned ${r}`);
    } catch (e) {
        result(name, `${e}`);
    }
}
