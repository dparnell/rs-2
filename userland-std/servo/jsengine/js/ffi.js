// The module ffi: functions of DLLs, structures and memory for scripts
// (docs/JAVASCRIPT.md). Its other half is src/ffi.rs.

const N = import.meta.native;
delete import.meta.native;

// ---- Types ----

// code: the letter in a signature; get and set: in a DataView.
const number = (code, size, name) => ({ code, size, get: (v, o) => v["get" + name](o, true), set: (v, o, x) => v["set" + name](o, x, true) });
const U64 = number("Q", 8, "BigUint64");
const small = v => v <= 0x1fffffffffffffn ? Number(v) : v;
const T = new Map(Object.entries({
    i8: number("b", 1, "Int8"), u8: number("B", 1, "Uint8"), i16: number("h", 2, "Int16"), u16: number("H", 2, "Uint16"),
    i32: number("i", 4, "Int32"), u32: number("I", 4, "Uint32"), i64: number("q", 8, "BigInt64"), u64: U64,
    f32: number("f", 4, "Float32"), f64: number("d", 8, "Float64"), void: { code: "v", size: 0 },
    pointer: { code: "p", size: 8, get: (v, o) => small(U64.get(v, o)), set: (v, o, x) => U64.set(v, o, BigInt.asUintN(64, BigInt(addressOf(x)))) },
    string: { code: "s", size: 8, get: (v, o) => N.string(U64.get(v, o)), set: (v, o, x, keep) => {
        if (typeof x === "string") keep[o] = x = cstring(x);
        T.get("pointer").set(v, o, x);
    } },
}));
for (const t of T.values()) t.align = t.size;
const integer = t => ({ ...t, set: (v, o, x) => t.set(v, o, t.size === 8 ? BigInt(x) : typeof x === "bigint" ? Number(x) : x) });
for (const n of ["i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64"]) T.set(n, integer(T.get(n)));
// In a 32-bit DLL's structures.
const POINTER32 = { size: 4, align: 4, get: (v, o) => v.getUint32(o, true), set: (v, o, x) => v.setUint32(o, Number(addressOf(x)), true) };
const CHARS = new Set(["CHAR", "UCHAR"]);

/** Give types other names: "ULONG=u32 HWND=ULONG". */
export function types(list) {
    for (const pair of list.trim().split(/\s+/)) {
        const [name, of] = pair.split("=");
        T.set(name, type(of));
    }
}

function type(name) {
    if (typeof name === "function" && name.type) return name.type;
    let n = String(name).trim().replace(/^const\s+/, "");
    if (n.endsWith("*")) return T.get("pointer");
    const t = T.get(n);
    if (!t) throw new TypeError(`"${n}" is not a type that ffi knows`);
    return t;
}

types("CHAR=i8 UCHAR=u8 BYTE=u8 SHORT=i16 USHORT=u16 LONG=i32 ULONG=u32 LONGLONG=i64 ULONGLONG=u64 BOOL=u32 APIRET=u32 " +
    "PSZ=string PCSZ=string PVOID=pointer VOID=void DOUBLE=f64 FLOAT=f32");

// "ULONG freq, ULONG dur": types and names.
function params(text) {
    const list = Array.isArray(text) ? text : String(text ?? "").split(",").filter(p => p.trim());
    return list.map(p => {
        if (typeof p !== "string") return type(p);
        const m = /^(.*?[\s*])\s*(\w+)\s*$/.exec(p.trim());
        return type(m && m[1].trim() !== "const" ? m[1] : p);
    });
}

const signature = (result, list) => {
    for (const t of list) if (!t.code || t.code === "v") throw new TypeError("a structure is passed by its address: use a pointer");
    return result.code + list.map(t => t.code).join("");
};

// ---- Memory ----

/** A buffer below 4 GB that does not move, zeroed: DLLs can keep its address. */
export const alloc = size => N.alloc(size);

/** The memory at an address, as a buffer. Nothing checks that it is there. */
export const view = (address, size) => N.view(address, size);

/** The address of a structure, a ref, or a buffer (or view) of alloc's. */
export function addressOf(x) {
    if (x === null || x === undefined) return 0;
    if (typeof x === "number" || typeof x === "bigint") return x;
    if (typeof x === "object" && "address" in x) return x.address;
    if (typeof x === "function") throw new TypeError("a function needs a type: callback(type, function)");
    return N.address(x);
}

/** The text at an address, up to its NUL; null for address 0. */
export const string = (address, max) => max === undefined ? N.string(addressOf(address)) : N.string(addressOf(address), max);

/** A string in the process's code page: its bytes without a NUL. */
export const encode = text => new Uint8Array(N.encode(text));

/** A string as memory that stays (while the result does), with a NUL. */
export function cstring(text) {
    const b = encode(text), m = new Uint8Array(alloc(b.length + 1));
    m.set(b);
    return m;
}

/** A variable that a DLL's function fills in: ref("ULONG").value. */
export function ref(name, value) {
    const t = type(name);
    if (t.make) return t.make(value);
    const buffer = alloc(t.size), v = new DataView(buffer), keep = {};
    const r = {
        buffer, address: N.address(buffer),
        get value() { return t.get(v, 0, keep); },
        set value(x) { t.set(v, 0, x, keep); },
    };
    if (value !== undefined) r.value = value;
    return r;
}

// ---- Structures ----

/**
 * A structure: struct("POINTL", "LONG x; LONG y") is a class. `new` allocates
 * one, zeroed; at(address) is one that is there; array(n) n of them in a row.
 * With bits32, as 32-bit code has it: pointers of 4 bytes.
 */
export function struct(name, text, { bits32 = false } = {}) {
    const fields = [];
    let size = 0, align = 1;
    for (const f of text.split(";")) {
        if (!f.trim()) continue;
        const m = /^\s*(.+?[\s*])\s*(\w+)\s*(?:\[(\d+)\])?\s*$/.exec(f);
        if (!m) throw new TypeError(`struct ${name}: "${f.trim()}" is not a field`);
        const tname = m[1].trim();
        let t = type(tname);
        if (bits32 && (t.code === "p" || t.code === "s")) t = POINTER32;
        if (!t.size) throw new TypeError(`struct ${name}: ${m[2]} has no size`);
        size = Math.ceil(size / t.align) * t.align;
        fields.push({ name: m[2], t, at: size, n: m[3] === undefined ? undefined : Number(m[3]), chars: CHARS.has(tname) });
        size += t.size * (m[3] === undefined ? 1 : Number(m[3]));
        align = Math.max(align, t.align);
    }
    size = Math.ceil(size / align) * align;

    const C = { [name]: class {
        #buffer; #at; #address; #view; #keep = {};
        constructor(init, buffer, at = 0) {
            this.#buffer = buffer ?? alloc(size);
            this.#at = at;
            this.#address = buffer instanceof ArrayBuffer && view32.has(buffer) ? view32.get(buffer) + at : N.address(this.#buffer) + at;
            this.#view = new DataView(this.#buffer, at, size);
            if (init) Object.assign(this, init);
        }
        get address() { return this.#address; }
        get buffer() { return this.#buffer; }
        static get(s, f) {
            const { t, at } = f;
            if (f.n === undefined) return t.in ? t.in(s.#buffer, s.#at + at) : t.get(s.#view, at, s.#keep);
            if (f.chars) return N.string(s.#address + at, f.n);
            if (t.in) return Array.from({ length: f.n }, (_, i) => t.in(s.#buffer, s.#at + at + i * t.size));
            return array(s.#view, at, t, f.n, s.#keep);
        }
        static set(s, f, x) {
            const { t, at } = f;
            if (f.n === undefined) {
                if (t.in) Object.assign(t.in(s.#buffer, s.#at + at), x);
                else t.set(s.#view, at, x, s.#keep);
                return;
            }
            if (f.chars) {
                // Text with a NUL, cut off where the field ends.
                const b = typeof x === "string" ? encode(x).subarray(0, f.n - 1) : new Uint8Array(x.buffer ?? x, x.byteOffset ?? 0, Math.min(x.byteLength, f.n));
                const to = new Uint8Array(s.#buffer, s.#at + at, f.n);
                to.fill(0);
                to.set(b);
                return;
            }
            const to = C.get(s, f);
            for (let i = 0; i < f.n && i < x.length; i++) if (t.in) Object.assign(to[i], x[i]); else to[i] = x[i];
        }
        static at(address) {
            address = Number(addressOf(address));
            const b = N.view(address, size);
            view32.set(b, address);
            return new C(undefined, b);
        }
        static array(n) {
            const b = alloc(size * n);
            const list = Array.from({ length: n }, (_, i) => new C(undefined, b, i * size));
            Object.defineProperty(list, "address", { value: N.address(b) });
            return list;
        }
        static offset(field) { return fields.find(f => f.name === field)?.at; }
        toJSON() { return Object.fromEntries(fields.map(f => [f.name, this[f.name]])); }
    } }[name];
    for (const f of fields)
        Object.defineProperty(C.prototype, f.name, { get() { return C.get(this, f); }, set(x) { C.set(this, f, x); }, enumerable: true });
    C.size = size;
    C.type = { size, align, in: (buffer, at) => new C(undefined, buffer, at), make: init => new C(init) };
    T.set(name, C.type);
    T.set("P" + name, T.get("pointer"));
    return C;
}

// Buffers of at()'s, which are not alloc's: their addresses.
const view32 = new WeakMap();

// An array in a structure: indexes, length and iteration.
function array(v, at, t, n, keep) {
    const ok = i => typeof i === "string" && /^\d+$/.test(i) && Number(i) < n;
    return new Proxy(Array(n), {
        get: (a, i) => ok(i) ? t.get(v, at + i * t.size, keep) : Reflect.get(a, i),
        has: (a, i) => ok(i) || Reflect.has(a, i),
        set: (a, i, x) => {
            if (!ok(i)) return false;
            t.set(v, at + i * t.size, x, keep);
            return true;
        },
    });
}

// ---- Functions ----

/** A type of functions that DLLs call: callbackType("PFNWP", "MRESULT", "HWND, ULONG, MPARAM, MPARAM"). */
export function callbackType(name, result, text) {
    const sig = signature(type(result), params(text));
    T.set(name, { ...T.get("pointer"), sig, set: (v, o, x) => T.get("pointer").set(v, o, typeof x === "function" ? address(sig, x, false) : x) });
}

// The addresses of scripts' functions: one for each function and signature.
const addresses = new WeakMap();

function address(sig, f, bits32) {
    let of = addresses.get(f);
    if (!of) addresses.set(f, of = {});
    return of[sig + bits32] ??= N.callback(f, sig, bits32);
}

/**
 * The address of a script's function for a DLL that keeps it: of a type of
 * callbackType's, or callback("ULONG(PVOID, ULONG)", f). It stays until
 * release(f).
 */
export function callback(name, f, { bits32 = false } = {}) {
    const m = /^\s*(.+?)\s*\((.*)\)\s*$/s.exec(name);
    const sig = m ? signature(type(m[1]), params(m[2])) : type(name).sig;
    if (!sig) throw new TypeError(`"${name}" is not a type of functions`);
    return address(sig, f, bits32);
}

/** No DLL calls the function any more. */
export function release(f) {
    for (const a of Object.values(addresses.get(f) ?? {})) N.release(a);
    addresses.delete(f);
}

const TWO32 = 2 ** 32;
const modules = new Map();

function open(name, only32) {
    const key = name.toUpperCase() + (only32 ? "|32" : "");
    let m = modules.get(key);
    if (!m) {
        const h = N.load(name, only32);
        modules.set(key, m = { handle: h % TWO32, bits32: h >= TWO32 });
    }
    return m;
}

function bind(at, bits32, result, text, name) {
    const r = type(result), list = params(text), sig = signature(r, list);
    const call = bits32 ? N.call32 : N.call;
    const named = e => { if (e instanceof Error && name) e.message = `${name}: ${e.message}`; return e; };
    const back = list.flatMap((t, i) => t.sig ? [[i, t.sig]] : []);
    const f = (...a) => {
        for (const [i, s] of back) if (typeof a[i] === "function") a[i] = address(s, a[i], bits32);
        return call(at, sig, ...a);
    };
    // (Wrong arguments are told apart from what scripts' own functions throw.)
    const checked = (...a) => {
        if (a.length !== list.length) throw named(new TypeError(`${list.length} arguments expected, not ${a.length}`));
        return f(...a);
    };
    Object.defineProperty(checked, "name", { value: name ?? "" });
    Object.defineProperty(checked, "address", { value: at });
    return checked;
}

class Library {
    #m; #name;
    constructor(name, only32) {
        this.#name = name;
        this.#m = open(name, only32);
    }
    get handle() { return this.#m.handle; }
    get bits32() { return this.#m.bits32; }
    /** The address of a function (a name or an ordinal), 0 if there is none. */
    find(name) { return N.find(this.#m.handle, name); }
    /** A function: lib.func("DosBeep", "APIRET", "ULONG freq, ULONG dur"). */
    func(name, result = "ULONG", text = "") {
        const at = this.find(name);
        if (!at) throw new Error(`${this.#name} has no function ${name}`);
        return bind(at, this.#m.bits32, result, text, typeof name === "string" ? name : `${this.#name}.${name}`);
    }
}

/** A DLL: a 64-bit one, or else a 32-bit one. */
export const load = name => new Library(name, false);

/** A 32-bit DLL, also where there is a 64-bit one of its name. */
export const load32 = name => new Library(name, true);

/** The function at an address. */
export const func = (address, result, text, { bits32 = false } = {}) => bind(Number(addressOf(address)), bits32, result, text);

/** A function of the module os2: found when it is first called. */
export function fn(module, entry, result, name, text) {
    let f;
    const lazy = (...a) => {
        if (!f) {
            const m = open(module, false), at = N.find(m.handle, entry);
            if (!at) throw new Error(`${module} has no function ${name}`);
            f = bind(at, m.bits32, result, text, name);
        }
        return f(...a);
    };
    Object.defineProperty(lazy, "name", { value: name });
    return lazy;
}

/** Run what promises and timers have to do: milliseconds to the next timer, or -1. */
export const turn = () => N.turn();
