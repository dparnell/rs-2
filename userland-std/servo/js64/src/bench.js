// JS64 --bench: how long a few loops take, in milliseconds.
const bench = (name, f) => { const t = now(); f(); print(`${name}: ${(now() - t).toFixed(0)} ms`); };
bench("integers (10 million)", () => { let h = 0; for (let i = 0; i < 1e7; i++) h = (Math.imul(h, 31) + i) | 0; return h; });
bench("floats (10 million)", () => { let s = 0; for (let i = 1; i < 1e7; i++) s += 1 / i; return s; });
bench("calls: fib(27)", () => { const fib = n => n < 2 ? n : fib(n - 1) + fib(n - 2); return fib(27); });
bench("objects (1 million)", () => { let o = null; for (let i = 0; i < 1e6; i++) o = { next: i % 100 ? o : null, i }; return o; });
bench("strings (1 million)", () => { const m = new Map(); for (let i = 0; i < 1e6; i++) m.set("k" + (i % 1000), i); return m.size; });
bench("sort (200000)", () => Array.from({ length: 2e5 }, (_, i) => (i * 7919) % 200003).sort((a, b) => a - b));
bench("regular expression", () => "the quick brown fox ".repeat(20000).replace(/(\w+) (\w+)/g, "$2 $1"));
bench("JSON", () => { const a = Array.from({ length: 50000 }, (_, i) => ({ i, s: "x" + i })); return JSON.parse(JSON.stringify(a)).length; });
