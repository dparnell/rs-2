// What scripts have in JS64 and in programs that create an engine with
// JSF_HOST (docs/JAVASCRIPT.md). Gets the functions of src/host.rs; gives
// back the function that runs the timers that are due.
(function (native) {
    "use strict";
    const { write, writeError } = native;

    // A value as console.log shows it.
    function show(v, depth, seen) {
        if (typeof v === "string") return depth ? JSON.stringify(v) : v;
        if (typeof v === "bigint") return v + "n";
        if (typeof v === "symbol") return v.toString();
        if (typeof v === "function") return `[${/^class\b/.test(Function.prototype.toString.call(v)) ? "class" : "function"} ${v.name || "(anonymous)"}]`;
        if (Object.is(v, -0)) return "-0";
        if (typeof v !== "object" || v === null) return String(v);
        if (v instanceof Error) return `${v}${v.stack ? "\n    " + v.stack.trimEnd().replaceAll("\n", "\n    ") : ""}`;
        if (v instanceof Date) return isNaN(v) ? "Invalid Date" : v.toISOString();
        if (v instanceof RegExp) return String(v);
        if (seen.includes(v)) return "[circular]";
        const name = v.constructor?.name;
        if (depth > 3) return Array.isArray(v) ? "[...]" : `[${name ?? "object"}]`;
        const inner = [...seen, v];
        const one = x => show(x, depth + 1, inner);
        const cut = (list, n) => n > 100 ? [...list, `... ${n - 100} more`] : list;
        let parts, open = "{ ", close = " }", prefix = name === "Object" || !name ? "" : name + " ";
        if (Array.isArray(v) || (ArrayBuffer.isView(v) && !(v instanceof DataView))) {
            parts = cut(Array.from({ length: Math.min(v.length, 100) }, (_, i) => one(v[i])), v.length);
            [open, close] = ["[", "]"];
            if (Array.isArray(v)) prefix = "";
        } else if (v instanceof Map) {
            parts = cut([...v].slice(0, 100).map(([k, x]) => `${one(k)} => ${one(x)}`), v.size);
        } else if (v instanceof Set) {
            parts = cut([...v].slice(0, 100).map(one), v.size);
        } else {
            if (v instanceof ArrayBuffer) return `ArrayBuffer(${v.byteLength})`;
            const keys = Object.keys(v);
            parts = cut(keys.slice(0, 100).map(k => `${/^[\w$]+$/.test(k) ? k : JSON.stringify(k)}: ${one(v[k])}`), keys.length);
        }
        if (!parts.length) return `${prefix}${open.trim()}${close.trim()}`;
        const line = parts.join(", ");
        if (line.length < 72 && !line.includes("\n")) return `${prefix}${open}${line}${close}`;
        return `${prefix}${open.trim()}\n${parts.map(p => "  " + p.replaceAll("\n", "\n  ")).join(",\n")}\n${close.trim()}`;
    }

    const line = list => list.map(v => show(v, 0, [])).join(" ") + "\n";
    const counts = new Map(), times = new Map();
    const log = (...list) => write(line(list));
    const warn = (...list) => writeError(line(list));
    const console = {
        log, info: log, debug: log, warn, error: warn,
        assert: (ok, ...list) => { if (!ok) warn("Assertion failed", ...list); },
        count: (name = "default") => { counts.set(name, (counts.get(name) ?? 0) + 1); log(`${name}: ${counts.get(name)}`); },
        time: (name = "default") => { times.set(name, native.now()); },
        timeEnd: (name = "default") => { log(`${name}: ${(native.now() - times.get(name)).toFixed(2)} ms`); times.delete(name); },
        trace: (...list) => warn(...list, "\n" + new Error().stack.split("\n").slice(1).join("\n")),
    };

    // Timers: due at `at`, the earlier made first.
    const timers = new Map();
    let last = 0;
    const start = (f, ms, again, list) => {
        if (typeof f !== "function") throw new TypeError("a timer needs a function");
        ms = Math.max(Number(ms) || 0, again ? 1 : 0);
        timers.set(++last, { f, list, at: native.now() + ms, every: again ? ms : 0 });
        return last;
    };
    const stop = id => { timers.delete(id); };

    const globals = {
        console,
        print: (...list) => write(list.map(String).join(" ") + "\n"),
        readLine: (prompt = "") => { if (prompt !== "") write(String(prompt)); return native.readLine(); },
        readFile: native.readFile,
        readBytes: name => new Uint8Array(native.readBytes(name)),
        writeFile: (name, data) => native.writeFile(name, data, false),
        appendFile: (name, data) => native.writeFile(name, data, true),
        load: native.load, env: native.env, now: native.now, sleep: native.sleep, gc: native.gc, quit: native.quit,
        setTimeout: (f, ms, ...list) => start(f, ms, false, list),
        setInterval: (f, ms, ...list) => start(f, ms, true, list),
        clearTimeout: stop, clearInterval: stop,
        args: [],
    };
    for (const [name, value] of Object.entries(globals))
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: false });

    const next = () => {
        let best = -1;
        for (const [id, t] of timers) if (best < 0 || t.at < timers.get(best).at) best = id;
        return best;
    };
    return () => {
        const until = native.now();
        for (let id; (id = next()) >= 0 && timers.get(id).at <= until;) {
            const t = timers.get(id);
            if (t.every) t.at = Math.max(t.at + t.every, until + 0.01);
            else timers.delete(id);
            t.f(...t.list);
            // The promises' jobs of one timer come before the next timer.
            if (next() >= 0 && timers.get(next()).at <= until) return 0;
        }
        const id = next();
        return id < 0 ? -1 : Math.min(Math.max(Math.ceil(timers.get(id).at - native.now()), 0), 0x7fffffff);
    };
})
