// JS64 --test, when there is WebAssembly (it needs the JIT): compiled code,
// calls both ways, traps.
"use strict";
(() => {
  if (typeof WebAssembly === "undefined") return;
  const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0,
    1, 6, 1, 96, 1, 127, 1, 127, // the type (i32) -> i32
    2, 11, 1, 3, 101, 110, 118, 3, 98, 97, 114, 0, 0, // import env.bar
    3, 3, 2, 0, 0, 5, 3, 1, 0, 1, // two functions, one page of memory
    7, 14, 2, 3, 102, 97, 99, 0, 1, 4, 112, 101, 101, 107, 0, 2, // fac, peek
    10, 33, 2,
    // n ? n * fac(n - 1) : 1
    21, 0, 32, 0, 69, 4, 127, 65, 1, 5, 32, 0, 32, 0, 65, 1, 107, 16, 1, 108, 11, 11,
    // bar(memory[p])
    9, 0, 32, 0, 40, 2, 0, 16, 0, 11]);
  const check = (name, f) => {
    try { const r = f(); result(name, r === true ? "" : `returned ${r}`); } catch (e) { result(name, `${e}`); }
  };
  let got = [];
  const make = () => new WebAssembly.Instance(new WebAssembly.Module(bytes), { env: { bar: n => { got.push(n); return n + 1; } } }).exports;
  const x = make();
  check("WebAssembly", () => x.fac(10) === 3628800 && x.peek(65532) === 1 && got.join() === "0");
  const traps = f => { try { f(); } catch (e) { return e instanceof WebAssembly.RuntimeError; } };
  check("WebAssembly traps", () => { for (let i = 0; i < 100; i++) if (!traps(() => x.peek(65533)) || !traps(() => x.peek(-4))) return false; return true; });
  check("WebAssembly stack overflow", () => { try { x.fac(-1); } catch (e) { return e instanceof InternalError; } });
  check("WebAssembly after it was hot", () => { let s = 0; for (let i = 0; i < 200000; i++) s = (s + x.fac(i % 10)) | 0; return s === (409114 * 20000 | 0); });
})();
