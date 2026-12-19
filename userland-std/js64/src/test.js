// JS64 --test: checks of the engine that need nothing but a script. Each is
// a name and a function that throws or returns something other than true.
"use strict";
const checks = [];
const check = (name, f) => checks.push([name, f]);
function same(a, b) {
  const x = JSON.stringify(a), y = JSON.stringify(b);
  if (x !== y) throw new Error(`${x}, expected ${y}`);
  return true;
}

// ---- The language ----
check("numbers", () => same([0.1 + 0.2, 1 / 3, 1e21, 5e-324, -0 + 0, 2 ** 53, 0xff, 7 % -3, (25).toString(2), (0.000001234).toString(), 1.005.toFixed(2), 123.456.toPrecision(4), parseFloat("3.14abc"), parseInt("z", 36)],
  [0.30000000000000004, 0.3333333333333333, 1e21, 5e-324, 0, 9007199254740992, 255, 1, "11001", "0.000001234", "1.00", "123.5", 3.14, 35]));
check("math", () => Math.abs(Math.sin(1) - 0.8414709848078965) < 1e-15 && Math.abs(Math.exp(1) - Math.E) < 1e-15 && Math.hypot(3, 4) === 5 &&
  Math.fround(5.05) === 5.050000190734863 && Math.imul(0xffffffff, 5) === -5 && Math.clz32(1) === 31 && Math.cbrt(27) === 3 && Math.trunc(-4.7) === -4 && Math.round(-0.5) === 0 && Math.pow(2, 0.5) === Math.SQRT2);
check("bigint", () => { let f = 1n; for (let i = 1n; i <= 50n; i++) f *= i; return same([String(f), String(-7n / 2n), String(2n ** 100n % 1000007n), String(BigInt.asUintN(8, -1n))],
  ["30414093201713378043612608166064768844377641568960512000000000000", "-3", String((2n ** 100n) - ((2n ** 100n) / 1000007n) * 1000007n), "255"]); });
check("strings", () => same(["\u{1f600}".length, [..."a\u{1f600}b"].length, "abc".padStart(5, "*"), "a-b-c".replaceAll("-", "+"), " x ".trim(), "abcabc".lastIndexOf("b"), "ß".toUpperCase(), "\ud800".isWellFormed(), `${1 + 1}`, String.raw`\n`, "x".repeat(3), "b,a".split(",").sort().join()],
  [2, 3, "**abc", "a+b+c", "x", 4, "SS", false, "2", "\\n", "xxx", "a,b"]));
check("classes", () => {
  class A { #x = 1; static made = 0; constructor() { A.made++; } get x() { return this.#x; } bump() { this.#x++; return this; } static #p() { return "p"; } static q() { return A.#p(); } }
  class B extends A { constructor() { super(); this.y = super.bump().x; } get [Symbol.toStringTag]() { return "B"; } }
  return same([new B().y, A.made, A.q(), String(new B()), new B() instanceof A], [2, 1, "p", "[object B]", true]);
});
check("destructuring", () => { const { a: { b = 5, ...rest }, ...more } = { a: { c: 1, d: 2 }, e: 3 }; const [x, , y = 9, ...z] = [1, 2, undefined, 4, 5]; return same([b, rest, more, x, y, z], [5, { c: 1, d: 2 }, { e: 3 }, 1, 9, [4, 5]]); });
check("generators", () => { function* fib() { let [a, b] = [0, 1]; for (;;) { yield a; [a, b] = [b, a + b]; } } const out = []; for (const n of fib()) { if (n > 50) break; out.push(n); } return same([out, fib().drop(5).take(3).toArray()], [[0, 1, 1, 2, 3, 5, 8, 13, 21, 34], [5, 8, 13]]); });
check("closures", () => { const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); return same(fs.map(f => f()), [0, 1, 2]); });
check("exceptions", () => {
  const log = [];
  const f = () => { try { log.push("try"); throw new TypeError("t", { cause: 7 }); } catch (e) { log.push(e.name, e.cause); return "caught"; } finally { log.push("finally"); } };
  log.push(f());
  try { null.x; } catch (e) { log.push(e instanceof TypeError); }
  try { undefinedName; } catch (e) { log.push(e.message); }
  try { eval("a b"); } catch (e) { log.push(e.name); }
  return same(log, ["try", "TypeError", 7, "finally", "caught", true, "undefinedName is not defined", "SyntaxError"]);
});
check("stack of an error", () => { function inner() { return new Error("e").stack; } function outer() { return inner(); } return /inner@.*\n.*outer@/.test(outer()); });
check("stack overflow is an exception", () => { let deep = 0; const f = () => { deep++; f(); }; try { f(); } catch (e) { return e instanceof InternalError && deep > 1000; } });
check("stack overflow in native code", () => { let a = []; for (let i = 0; i < 100000; i++) a = [a]; try { JSON.stringify(a); } catch (e) { return e instanceof InternalError; } });
check("eval and Function", () => { const x = 5; return same([eval("x + 1"), new Function("a", "b", "return a * b")(6, 7), (0, eval)("typeof checks")], [6, 42, "object"]); });
check("proxies and Reflect", () => { const log = []; const p = new Proxy({}, { get: (t, k) => `<${String(k)}>`, has: () => true, set: (t, k, v) => { log.push(k, v); return true; }, ownKeys: () => ["q"], getOwnPropertyDescriptor: () => ({ value: 1, enumerable: true, configurable: true }) }); p.z = 3; return same([p.hello, "x" in p, log, Object.keys(p), Reflect.ownKeys({ b: 1, 2: 1, a: 1 })], ["<hello>", true, ["z", 3], ["q"], ["2", "b", "a"]]); });
check("symbols", () => { const o = { [Symbol.toPrimitive]: h => h === "number" ? 42 : "s" }; return same([+o, `${o}`, Symbol.for("a") === Symbol.for("a"), Symbol("d").description], [42, "s", true, "d"]); });
check("labels and switch", () => { let n = 0; outer: for (let i = 0; i < 5; i++) for (let j = 0; j < 5; j++) { switch (j) { case 3: continue outer; case 1: n += 10; default: n++; } if (i === 3) break outer; } return n === 40; });
check("strict mode", () => { try { Object.freeze([1]).push(2); } catch (e) { return e instanceof TypeError; } });

// ---- The library ----
check("arrays", () => same([[3, 1, 2].toSorted(), [1, [2, [3, [4]]]].flat(Infinity), [1, 2, 3, 4].findLast(n => n % 2), Array.from({ length: 3 }, (_, i) => i * i), [1, 2, 3].includes(NaN), [5, 1, 10].sort(), [5, 1, 10].sort((a, b) => a - b), [1, 2, 3, 4, 5].copyWithin(0, 3), [1, 2, 3].with(1, 9), [..."hello"].reduceRight((a, c) => a + c), [1, 2, 3].at(-1)],
  [[1, 2, 3], [1, 2, 3, 4], 3, [0, 1, 4], false, [1, 10, 5], [1, 5, 10], [4, 5, 3, 4, 5], [1, 9, 3], "olleh", 3]));
check("a big sort is stable", () => { const a = Array.from({ length: 50000 }, (_, i) => ({ k: (i * 7919) % 100, i })); a.sort((x, y) => x.k - y.k); for (let i = 1; i < a.length; i++) if (a[i - 1].k > a[i].k || (a[i - 1].k === a[i].k && a[i - 1].i > a[i].i)) return false; return true; });
check("maps and sets", () => { const m = new Map(); for (let i = 0; i < 10000; i++) m.set("k" + i, i); for (let i = 0; i < 10000; i += 2) m.delete("k" + i); let s = 0; for (const v of m.values()) s += v; return same([m.size, s, [...new Set([1, 2, 3]).union(new Set([3, 4]))], new Map([[NaN, 1]]).get(NaN), Object.groupBy([1, 2, 3], n => n % 2 ? "odd" : "even")], [5000, 25000000, [1, 2, 3, 4], 1, { odd: [1, 3], even: [2] }]); });
check("JSON", () => same([JSON.stringify({ a: [1, "é\n", null, undefined, () => 1], b: undefined, d: new Date(0) }, null, 1), JSON.parse('{"x":[1,2,{"y":"\\u0041"}]}').x[2].y, JSON.parse("[1,2]", (k, v) => Array.isArray(v) ? v : v * 2)], ['{\n "a": [\n  1,\n  "é\\n",\n  null,\n  null,\n  null\n ],\n "d": "1970-01-01T00:00:00.000Z"\n}', "A", [2, 4]]));
check("regular expressions", () => same(["2026-12-19".match(/(?<y>\d+)-(?<m>\d+)/).groups.m, "aBc".replace(/b/i, m => m + m), [..."a1b22".matchAll(/\d+/g)].map(m => m.index), /(?<=\$)\d+/.exec("cost $42")[0], /^\p{Lu}/u.test("Éa"), "x,y;z".split(/[,;]/), /(a+)+b/.test("a".repeat(20) + "b"), /\bfoo\b/y.test("foo"), "aaa".replace(/a/g, "$&$&"), /[\p{L}--[a-z]]/v.test("a")],
  ["12", "aBBc", [1, 3], "42", true, ["x", "y", "z"], true, true, "aaaaaa", false]));
check("typed arrays", () => { const b = new ArrayBuffer(16); const d = new DataView(b); d.setFloat64(0, Math.PI); d.setInt32(8, -2, true); return same([[...new Uint8Array(b, 0, 4)], new Int32Array(b)[2], d.getFloat64(0), [...new Uint8ClampedArray([300, -5, 1.5])], [...Float32Array.of(3, 1, 2).sort()], [...new BigInt64Array([5n]).map(x => -x)].map(String)], [[64, 9, 33, 251], -2, Math.PI, [255, 0, 2], [1, 2, 3], ["-5"]]); });
check("resizable and transferred buffers", () => { const b = new ArrayBuffer(8, { maxByteLength: 1 << 20 }); const v = new Uint8Array(b); b.resize(1 << 20); v[1048575] = 7; const c = b.transfer(); return c.byteLength === 1 << 20 && b.detached && new Uint8Array(c)[1048575] === 7; });
check("a 200 MB buffer", () => { const a = new Uint8Array(200 << 20); a[a.length - 1] = 1; a[0] = 2; return a[0] + a[a.length - 1] + a[1 << 27] === 3; });
check("shared memory and Atomics", () => { if (typeof SharedArrayBuffer === "undefined") return true; const a = new Int32Array(new SharedArrayBuffer(8)); Atomics.add(a, 0, 5); return Atomics.compareExchange(a, 0, 5, 9) === 5 && Atomics.load(a, 0) === 9; });
check("dates", () => same([new Date(Date.UTC(2026, 1, 28) + 864e5).toISOString(), new Date("2026-12-19T12:00:00Z").getTime(), Date.parse("Sat, 19 Dec 2026 12:00:00 GMT"), new Date(NaN).getTime() === null], ["2026-03-01T00:00:00.000Z", 1797681600000, 1797681600000, false]));
check("local time", () => { const d = new Date(2026, 0, 2, 3, 4, 5); return d.getHours() === 3 && d.getDate() === 2 && Math.abs(d.getTimezoneOffset()) <= 840 && Math.abs(Date.now() - new Date(2026, 0, 1)) < 50 * 365 * 864e5; });
check("random numbers", () => { const s = new Set(); for (let i = 0; i < 1000; i++) { const r = Math.random(); if (r < 0 || r >= 1) return false; s.add(r); } return s.size === 1000; });

// ---- Intl: ICU and its data ----
check("Intl numbers", () => same([new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).format(1234567.891), new Intl.NumberFormat("de-DE").format(1234567.891), new Intl.NumberFormat("en", { notation: "compact" }).format(1234567), new Intl.NumberFormat("ar-EG").format(123)], ["$1,234,567.89", "1.234.567,891", "1.2M", "١٢٣"]));
check("Intl dates", () => same([new Intl.DateTimeFormat("en-US", { dateStyle: "full", timeZone: "UTC" }).format(0), new Intl.DateTimeFormat("ja-JP", { dateStyle: "long", timeZone: "UTC" }).format(0), new Date(Date.UTC(2026, 6, 1, 12)).toLocaleString("en-GB", { timeZone: "Australia/Sydney" })], ["Thursday, January 1, 1970", "1970年1月1日", "01/07/2026, 22:00:00"]));
check("Intl collation", () => same([["z", "ä", "a"].sort(new Intl.Collator("de").compare), ["z", "ä", "a"].sort(new Intl.Collator("sv").compare), "a".localeCompare("B"), ["10", "9"].sort(new Intl.Collator("en", { numeric: true }).compare)], [["a", "ä", "z"], ["a", "z", "ä"], -1, ["9", "10"]]));
check("Intl words", () => same([new Intl.PluralRules("ru").select(3), new Intl.ListFormat("en").format(["a", "b", "c"]), new Intl.RelativeTimeFormat("en", { numeric: "auto" }).format(-1, "day"), new Intl.DisplayNames("fr", { type: "region" }).of("DE"), [...new Intl.Segmenter("en", { granularity: "word" }).segment("Hi there")].length], ["few", "a, b, and c", "yesterday", "Allemagne", 3]));
check("normalization", () => same(["e\u0301".normalize("NFC"), "ﬁ".normalize("NFKC"), "İ".toLocaleLowerCase("tr"), "i".toLocaleUpperCase("tr")], ["é", "fi", "i", "İ"]));

// ---- Memory ----
check("garbage collection", () => { let keep = []; for (let i = 0; i < 300000; i++) { const o = { i, s: "s" + i, a: [i] }; if (i % 1000 === 0) keep.push(o); } gc(); return keep.length === 300 && keep.every((o, n) => o.i === n * 1000 && o.s === "s" + o.i && o.a[0] === o.i); });
check("weak references", () => { const m = new WeakMap(); let k = {}; m.set(k, "v"); gc(); return m.get(k) === "v" && new WeakRef(k).deref() === k; });
check("long strings", () => { let s = ""; for (let i = 0; i < 200000; i++) s += String.fromCharCode(97 + i % 26); let h = 0; for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0; return s.length === 200000 && s.slice(26, 52) === "abcdefghijklmnopqrstuvwxyz" && h === 1931467296; });
check("out of memory is an exception", () => { try { const a = []; for (;;) a.push(new ArrayBuffer(2 ** 33)); } catch (e) { return e instanceof RangeError || e instanceof InternalError || e === "out of memory"; } });

// ---- Hot code: the same answers once it is compiled ----
check("hot integers", () => { let h = 0; for (let i = 0; i < 3000000; i++) h = (Math.imul(h, 31) + (i ^ (i >> 3))) | 0; let g = 0; for (let i = 0; i < 1000; i++) g = (Math.imul(g, 31) + (i ^ (i >> 3))) | 0; const f = n => { let x = 0; for (let i = 0; i < n; i++) x = (Math.imul(x, 31) + (i ^ (i >> 3))) | 0; return x; }; return f(1000) === g && f(3000000) === h; });
check("hot floats", () => { const f = n => { let s = 0; for (let k = 0; k < n; k++) s += (k % 2 ? -1 : 1) / (2 * k + 1); return 4 * s; }; return Math.abs(f(1000000) - Math.PI) < 2e-6 && f(1) === 4; });
check("hot objects", () => { class P { constructor(x, y) { this.x = x; this.y = y; } add(o) { return new P(this.x + o.x, this.y + o.y); } } let p = new P(0, 0); const d = new P(1, 2); for (let i = 0; i < 500000; i++) p = p.add(d); return p.x === 500000 && p.y === 1000000; });
check("hot types that change", () => { const f = (a, b) => a + b; let r; for (let i = 0; i < 200000; i++) r = f(i, 1); return same([r, f("a", 1), f(1.5, 2), f(2147483647, 1), String(f(1n, 2n))], [200000, "a1", 3.5, 2147483648, "3"]); });
check("hot calls and exceptions", () => { let n = 0; const f = i => { if (i % 3 === 0) throw i; return i; }; for (let i = 0; i < 100000; i++) { try { n += f(i); } catch (e) { n -= e; } } return n === 1666583334; });
check("hot typed arrays", () => { const a = new Float64Array(4096); for (let r = 0; r < 100; r++) for (let i = 0; i < a.length; i++) a[i] += i * 0.5; return a[4095] === 204750 && a[4096] === undefined; });

// ---- Promises: their jobs run after this script ----
const order = [];
async function later() { order.push("a"); await null; order.push("c"); for await (const x of (async function* () { yield "d"; yield "e"; })()) order.push(x); throw new Error("rejected"); }
later().catch(e => order.push(e.message));
order.push("b");

for (const [name, f] of checks) {
  try {
    const r = f();
    result(name, r === true ? "" : `returned ${r}`);
  } catch (e) {
    result(name, `${e}`);
  }
}
