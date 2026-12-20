// The debugger's side of the browser's developer tools (docs/SERVO.md,
// "Developer tools"): runs in Servo's debugger global, one per script thread,
// in place of Servo's own debugger.js, which speaks Firefox's protocol.
//
// Questions come as "eval" events whose code is JSON, {op, ...}; each gets
// one answer, JSON too, as a string. News goes out through push(). Pages'
// objects are seen through SpiderMonkey's Debugger API, so a page neither
// notices nor can fool the tools into running its code by looking at values.
"use strict";

const dbg = new Debugger;
dbg.allowUnobservedWasm = true;
dbg.allowUnobservedAsmJS = true;

// Pages: key -> {global, pipeline, last, watch}
const pages = new Map;
// Objects shown in the console, by number, for looking into them.
const held = new Map;
const ids = new Map;
let nextId = 1;
const HELD_MAX = 5000;
// Sources by number; breakpoints: url -> Map(line -> condition).
const sources = new Map;
const breakpoints = new Map;
let pauseOnErrors = false;
let paused = null;      // {frames}
let stepping = null;

const keyOf = p => p.namespaceId + "," + p.index;
const plainId = p => ({ namespaceId: p.namespaceId, index: p.index });

function push(news) {
    registerObjectActor(JSON.stringify({ ObjectValue: { class: JSON.stringify(news) } }));
}

// ---- Values ----

const cut = (s, n) => s.length > n ? s.slice(0, n) + "…" : s;

function hold(object) {
    const old = ids.get(object);
    if (old !== undefined) return old;
    const id = nextId++;
    held.set(id, object);
    ids.set(object, id);
    if (held.size > HELD_MAX) {
        const [first, o] = held.entries().next().value;
        held.delete(first);
        ids.delete(o);
    }
    return id;
}

// A property's value without running the page's code: getters only if they
// are the browser's own.
function peek(object, name) {
    try {
        for (let o = object; o; o = o.proto) {
            const d = o.getOwnPropertyDescriptor(name);
            if (!d) continue;
            if ("value" in d) return d.value;
            if (d.get && d.get.callable && !d.get.script) return d.get.call(object)?.return;
            return undefined;
        }
    } catch (e) { }
    return undefined;
}

function isNode(o) {
    for (let p = o.proto; p; p = p.proto) {
        if (p.class === "NodePrototype" || p.class === "Node") return true;
        const c = p.getOwnPropertyDescriptor("constructor")?.value;
        if (c && typeof c === "object" && c.callable && c.name === "Node") return true;
    }
    return false;
}

function className(o) {
    try {
        const c = peek(o, "constructor");
        if (c && typeof c === "object" && c.callable && c.name) return c.name;
    } catch (e) { }
    return o.class;
}

const isError = o => /Error$|^DOMException$/.test(o.class);

// One line for an object.
function summary(o) {
    try {
        if (o.isProxy) return "Proxy";
        if (o.callable) return (o.isClassConstructor ? "class " : "ƒ ") + (o.displayName || o.name || "") + (o.parameterNames ? "(" + o.parameterNames.map(n => n ?? "…").join(", ") + ")" : "()");
        switch (o.class) {
            case "Array": return `Array(${o.getOwnPropertyDescriptor("length")?.value})`;
        }
        if (isError(o)) {
            const stack = peek(o, "stack");
            const head = `${peek(o, "name") ?? "Error"}: ${peek(o, "message") ?? ""}`;
            return typeof stack === "string" && stack ? head + "\n" + stack.trimEnd().split("\n").map(l => "    " + l).join("\n") : head;
        }
        switch (o.class) {
            case "RegExp": return "/" + peek(o, "source") + "/" + peek(o, "flags");
            case "Date": { const t = peek(o, "toISOString"); try { return t.call(o).return ?? "Invalid Date"; } catch (e) { return "Invalid Date"; } }
            case "Map": case "Set": return `${o.class}(${peek(o, "size")})`;
            case "Promise": return `Promise {<${o.promiseState}>}`;
        }
        if (isNode(o)) {
            const type = peek(o, "nodeType"), name = peek(o, "localName");
            if (type === 1) {
                const id = peek(o, "id"), cls = peek(o, "className");
                return `<${name}${id ? "#" + id : ""}${typeof cls === "string" && cls.trim() ? "." + cls.trim().split(/\s+/).join(".") : ""}>`;
            }
            if (type === 3) return `#text ${JSON.stringify(cut(String(peek(o, "data")), 60))}`;
        }
        const n = peek(o, "length");
        const name = className(o);
        return typeof n === "number" && /Array|List|Collection/.test(name) ? `${name}(${n})` : name;
    } catch (e) {
        return o.class;
    }
}

// {t: type, v: text} and for objects id, kind and, unless `brief`, a few
// properties in p: [name, value].
function describe(v, brief) {
    if (v === null) return { t: "null", v: "null" };
    switch (typeof v) {
        case "undefined": return { t: "undefined", v: "undefined" };
        case "string": return { t: "string", v: cut(v, 20000) };
        case "number": return { t: "number", v: Object.is(v, -0) ? "-0" : String(v) };
        case "bigint": return { t: "number", v: v + "n" };
        case "symbol": return { t: "symbol", v: v.toString() };
        case "boolean": return { t: "boolean", v: String(v) };
    }
    if (!(v instanceof Debugger.Object)) {
        return { t: "undefined", v: v.optimizedOut ? "(optimized out)" : v.uninitialized ? "(not set yet)" : "(not there)" };
    }
    const kind = v.callable ? "function" : v.class === "Array" ? "array" : isError(v) ? "error" : isNode(v) ? "node" : "object";
    const r = { t: "object", kind, v: brief && kind === "error" ? cut(summary(v), 200).split("\n")[0] : summary(v), id: hold(v) };
    if (brief || kind === "function" || kind === "error" || kind === "node" || v.isProxy) return r;
    const p = [];
    try {
        if (v.class === "Map" || v.class === "Set") {
            for (const [k, x] of entries(v, 6)) p.push([k === null ? null : oneLine(k), describe(x, true)]);
            r.map = v.class === "Map";
        } else {
            const names = v.getOwnPropertyNames();
            for (const n of names) {
                if (kind === "array" && n === "length") continue;
                if (p.length >= (kind === "array" ? 20 : 6)) { r.more = true; break; }
                const d = v.getOwnPropertyDescriptor(n);
                if (!d || kind === "object" && !d.enumerable) continue;
                p.push([kind === "array" && /^\d+$/.test(n) ? null : n, "value" in d ? describe(d.value, true) : { t: "getter", v: "(...)" }]);
            }
        }
    } catch (e) { }
    r.p = p;
    return r;
}

function oneLine(v) {
    const d = describe(v, true);
    return d.t === "string" ? JSON.stringify(cut(d.v, 40)) : cut(d.v, 60);
}

// The entries of a Map or Set, at most n: [key or null, value].
function entries(o, n) {
    const out = [];
    const iterator = peek(o, "entries").call(o).return;
    const next = peek(iterator, "next");
    while (out.length < n) {
        const step = next.call(iterator).return;
        if (peek(step, "done")) break;
        const pair = peek(step, "value");
        out.push([o.class === "Map" ? peek(pair, "0") : null, peek(pair, "1")]);
    }
    return out;
}

// What opens under an object: [{n: name, v: value, dim, get}].
function members(o, from, count) {
    const rows = [];
    if (o.isProxy) {
        return { rows: [{ n: "[[Target]]", v: describe(o.proxyTarget) }, { n: "[[Handler]]", v: describe(o.proxyHandler) }], total: 2 };
    }
    const names = o.getOwnPropertyNames();
    if (from === 0) {
        if (o.class === "Promise") {
            rows.push({ n: "[[State]]", v: describe(o.promiseState) });
            if (o.promiseState === "fulfilled") rows.push({ n: "[[Result]]", v: describe(o.promiseValue) });
            if (o.promiseState === "rejected") rows.push({ n: "[[Reason]]", v: describe(o.promiseReason) });
        }
        if (o.class === "Map" || o.class === "Set") {
            for (const [k, x] of entries(o, 500)) rows.push({ n: k === null ? "•" : oneLine(k) + " =>", v: describe(x) });
        }
    }
    for (const n of names.slice(from, from + count)) {
        const d = o.getOwnPropertyDescriptor(n);
        if (!d) continue;
        if ("value" in d) rows.push({ n, v: describe(d.value), dim: !d.enumerable });
        else rows.push({ n, v: { t: "getter", v: d.get ? "(...)" : "(write only)" }, get: d.get ? hold(o) : undefined, dim: !d.enumerable });
    }
    const total = names.length;
    if (from + count >= total) {
        for (const s of o.getOwnPropertySymbols()) {
            const d = o.getOwnPropertyDescriptor(s);
            if (d && "value" in d) rows.push({ n: s.toString(), v: describe(d.value), dim: true });
        }
        // The browser's own getters of a prototype are what one wants to see
        // of a DOM object.
        for (let p = o.proto; p; p = p.proto) {
            if (p.class === "Object" && !p.proto) break;
            if (o.callable || o.class === "Array") break;
            for (const n of p.getOwnPropertyNames()) {
                const d = p.getOwnPropertyDescriptor(n);
                if (d?.get && !d.get.script && n !== "__proto__" && !rows.some(r => r.n === n)) rows.push({ n, v: { t: "getter", v: "(...)" }, get: hold(o), dim: true });
            }
        }
        if (o.proto) rows.push({ n: "[[Prototype]]", v: describe(o.proto, true), dim: true });
    }
    return { rows, total };
}

// ---- Pages ----

function pageOf(pipeline) {
    const p = pages.get(keyOf(pipeline));
    if (!p) throw new Error("this page is not there any more");
    return p;
}

function announce(source, global) {
    const page = [...pages.values()].find(p => p.global === global);
    if (!page || source.introductionType === "debugger eval" || sources.get(source.id) === source) return;
    sources.set(source.id, source);
    let text = "";
    try { text = source.text; } catch (e) { }
    if (typeof text !== "string") return;
    notifyNewSource({
        pipelineId: page.pipeline,
        workerId: null,
        spidermonkeyId: source.id,
        url: source.url ?? "",
        urlOverride: source.displayURL ?? null,
        text,
        introductionType: source.introductionType ?? "scriptElement",
    });
}

dbg.onNewScript = script => {
    if (script.format === "wasm") return;
    announce(script.source, script.global);
    const wanted = breakpoints.get(script.source.displayURL ?? script.source.url);
    if (wanted) for (const [line, condition] of wanted) setIn(script, line, condition);
};

dbg.uncaughtExceptionHook = e => {
    push({ k: "internal", text: `${e} at ${e.fileName}:${e.lineNumber}` });
    return undefined;
};

addEventListener("addDebuggee", ({ global, pipelineId, workerId }) => {
    const key = keyOf(pipelineId);
    if (workerId !== null && workerId !== undefined) {
        // (Workers: only for describing what they write to the console.)
        pages.set("worker", { global: dbg.makeGlobalObjectReference(global), pipeline: plainId(pipelineId) });
        return;
    }
    if (pages.has(key)) return;
    const debuggee = dbg.addDebuggee(global);
    pages.set(key, { global: debuggee, pipeline: plainId(pipelineId), last: undefined });
    // Scripts from before the tools were opened.
    const seen = new Set;
    for (const script of dbg.findScripts({ global: debuggee })) {
        if (script.format === "wasm" || seen.has(script.source)) continue;
        seen.add(script.source);
        announce(script.source, debuggee);
    }
    for (const [url, lines] of breakpoints) for (const [line, condition] of lines) setAt(url, line, condition);
});

// Called for each value that a page gives to the console.
setGetFunctionParameterNamesCallback(value => {
    try {
        if (value === null || typeof value !== "object" && typeof value !== "function") return [JSON.stringify(describe(value))];
        for (const p of pages.values()) {
            let v = p.global.makeDebuggeeValue(value);
            v = v.unwrap() ?? v;
            return [JSON.stringify(describe(v))];
        }
    } catch (e) {
        return [JSON.stringify({ t: "undefined", v: `(not readable: ${e.message})` })];
    }
    return [JSON.stringify({ t: "undefined", v: "(object)" })];
});

// ---- Breakpoints and stepping ----

function setIn(script, line, condition) {
    let offsets = [];
    try {
        offsets = script.getPossibleBreakpoints({ line });
    } catch (e) { }
    const first = offsets.sort((a, b) => a.columnNumber - b.columnNumber)[0];
    if (!first) return false;
    // (It may be there: set as the script came, then as its page did.)
    if (script.getBreakpoints(first.offset).length) return true;
    script.setBreakpoint(first.offset, {
        line,
        hit(frame) {
            if (condition) {
                const c = frame.eval(condition);
                if (c && "return" in c && !c.return) return undefined;
            }
            return pause(frame, "breakpoint");
        },
    });
    return true;
}

const scriptsOf = url => dbg.findScripts().filter(s => s.format !== "wasm" && (s.source.displayURL ?? s.source.url) === url);

function setAt(url, line, condition) {
    // (Of nested functions the innermost with code on the line.)
    const all = scriptsOf(url).filter(s => s.startLine <= line && line < s.startLine + s.lineCount);
    all.sort((a, b) => a.lineCount - b.lineCount);
    return all.some(s => setIn(s, line, condition));
}

function clearAll() {
    for (const s of dbg.findScripts()) if (s.format !== "wasm") s.clearAllBreakpoints();
    for (const [url, lines] of breakpoints) for (const [line, condition] of lines) setAt(url, line, condition);
}

function place(frame) {
    const m = frame.script.getOffsetMetadata(frame.offset);
    return { line: m.lineNumber, column: m.columnNumber };
}

function unstep(frame) {
    dbg.onEnterFrame = undefined;
    for (let f = frame; f; f = f.older) {
        f.onStep = undefined;
        f.onPop = undefined;
    }
}

function pause(frame, why, value) {
    if (paused) return undefined;
    const page = [...pages.values()].find(p => p.global === frame.script?.global);
    if (!page) return undefined;
    unstep(frame);
    const frames = [];
    for (let f = frame; f && frames.length < 100; f = f.older) if (f.script) frames.push(f);
    paused = { frames };
    stepping = null;
    const rows = frames.map(f => ({
        name: f.callee?.displayName || (f.type === "global" ? "(global)" : f.type === "module" ? "(module)" : f.type === "eval" ? "(eval)" : "(anonymous)"),
        url: f.script.source.displayURL ?? f.script.source.url ?? "",
        source: f.script.source.id,
        ...place(f),
    }));
    push({ k: "paused", pipeline: page.pipeline, why, value: value === undefined ? undefined : describe(value, true), frames: rows });
    try {
        // Until "resume".
        pauseAndRespond(page.pipeline, { frameActorId: "", column: rows[0].column, line: rows[0].line }, { type_: why });
    } finally {
        paused = null;
    }
    push({ k: "resumed", pipeline: page.pipeline });
    if (stepping) step(stepping, frame);
    return undefined;
}

function step(how, frame) {
    const start = place(frame);
    const stop = function () {
        const at = place(this);
        if (this === frame && at.line === start.line) return undefined;
        if (!this.script.getOffsetMetadata(this.offset).isStepStart) return undefined;
        return pause(this, "step");
    };
    const popped = function () {
        const up = this.older;
        unstep(this);
        if (up && up.script) up.onStep = function () { return pause(this, "step"); };
        return undefined;
    };
    if (how !== "out") frame.onStep = stop;
    frame.onPop = popped;
    if (how === "in") dbg.onEnterFrame = f => {
        if (![...pages.values()].some(p => p.global === f.script?.global)) return undefined;
        return pause(f, "step");
    };
}

dbg.onDebuggerStatement = frame => pause(frame, "debugger");

function watchErrors(on) {
    pauseOnErrors = on;
    dbg.onExceptionUnwind = on ? (frame, value) => {
        // (Once, where it is thrown.)
        if (watchErrors.last === value && value !== undefined) return undefined;
        watchErrors.last = value;
        return pause(frame, "exception", value);
    } : undefined;
}

addEventListener("resume", ({ resumeLimitType }) => {
    stepping = resumeLimitType || null;
});

// ---- Questions ----

// Runs in the page: the element at a path from the document (see
// element_path in Servo's devtools.rs).
const FIND = `(function (path) {
    let n = document;
    for (const s of path.split("/")) {
        if (!n) return null;
        if (s !== "") n = s === "s" ? n.shadowRoot : n.children[s];
    }
    return n;
})`;
const PATH = `(function (n) {
    const steps = [];
    while (n) {
        if (n.nodeType === 9) return steps.reverse().join("/");
        if (n.nodeType === 11) { if (!n.host) return null; steps.push("s"); n = n.host; continue; }
        if (n.nodeType === 1 && n.parentNode) steps.push(Array.prototype.indexOf.call(n.parentNode.children, n));
        n = n.parentNode;
    }
    return null;
})`;

const run = (page, code) => {
    const r = page.global.executeInGlobal(code, { url: "developer tools" });
    if (!r) throw new Error("the script was stopped");
    if ("throw" in r) throw new Error(r.throw instanceof Debugger.Object ? summary(r.throw).split("\n")[0] : String(r.throw));
    return r.return;
};
const call = (page, code, ...args) => {
    const r = run(page, code).call(undefined, ...args);
    if (!r) throw new Error("the script was stopped");
    if ("throw" in r) throw new Error(r.throw instanceof Debugger.Object ? summary(r.throw).split("\n")[0] : String(r.throw));
    return r.return;
};
const find = (page, path) => typeof path === "string" ? call(page, FIND, path) : undefined;

function completion(page, c) {
    if (c === null) return { error: true, value: { t: "undefined", v: "(stopped)" } };
    if ("throw" in c) return { error: true, value: describe(c.throw) };
    page.last = c.return;
    return { value: describe(c.return) };
}

const ops = {
    eval({ code, path, frame }, page) {
        const bindings = { $_: page.last };
        try { bindings.$0 = find(page, path) ?? null; } catch (e) { bindings.$0 = null; }
        if (!page.global.getProperty("$")?.return) {
            bindings.$ = run(page, "(function $(s, e = document) { return e.querySelector(s); })");
        }
        if (!page.global.getProperty("$$")?.return) {
            bindings.$$ = run(page, "(function $$(s, e = document) { return [...e.querySelectorAll(s)]; })");
        }
        const go = code => frame !== undefined && paused?.frames[frame]
            ? paused.frames[frame].evalWithBindings(code, bindings)
            : page.global.executeInGlobalWithBindings(code, bindings, { url: "console" });
        // {a: 1} is meant as an object, not as a block.
        const t = code.trim();
        if (/^\{[^]*\}$/.test(t)) {
            const c = go(`(${t}\n)`);
            if (!(c && "throw" in c && c.throw instanceof Debugger.Object && peek(c.throw, "name") === "SyntaxError")) return completion(page, c);
        }
        return completion(page, go(code));
    },
    members({ id, from, count }) {
        const o = held.get(id);
        if (!o) throw new Error("the browser has let go of this object");
        return members(o, from ?? 0, count ?? 200);
    },
    getter({ id, name }) {
        const o = held.get(id);
        if (!o) throw new Error("the browser has let go of this object");
        const r = o.getProperty(name);
        return r && "return" in r ? describe(r.return) : { t: "error", v: r ? oneLine(r.throw) : "(stopped)" };
    },
    // Names that go on with what is typed: the part before the last dot is
    // looked up without running the page's code.
    complete({ chain, frame }, page) {
        const last = chain[chain.length - 1];
        const names = new Set;
        const add = o => { for (let n = 0; o && n < 10; o = o.proto, n++) for (const k of o.getOwnPropertyNames()) if (k.startsWith(last) && /^[\p{ID_Start}$_][\p{ID_Continue}$]*$/u.test(k)) names.add(k); };
        if (chain.length === 1) {
            for (let e = frame !== undefined ? paused?.frames[frame]?.environment : null; e; e = e.parent) if (e.type === "declarative") for (const k of e.names()) if (k.startsWith(last)) names.add(k);
            for (const k of page.global.asEnvironment().names()) if (k.startsWith(last)) names.add(k);
            add(page.global);
        } else {
            let o = page.global;
            let first = true;
            for (const k of chain.slice(0, -1)) {
                let v;
                if (first && k === "$_") v = page.last;
                else {
                    v = peek(o, k);
                    if (v === undefined && first) try { v = page.global.asEnvironment().getVariable(k); } catch (e) { }
                }
                first = false;
                if (typeof v === "string") v = peek(page.global, "String") && peek(peek(page.global, "String"), "prototype");
                if (!(v instanceof Debugger.Object)) return [];
                o = v;
            }
            add(o);
        }
        return [...names].sort().slice(0, 100);
    },
    // Where the element behind an object is.
    pathof({ id }, page) {
        const o = held.get(id);
        if (!o) throw new Error("the browser has let go of this object");
        const p = call(page, PATH, o);
        if (p === null) throw new Error("this node is not in the document");
        return p;
    },
    // Stop at the next script that runs.
    pause() {
        dbg.onEnterFrame = f => [...pages.values()].some(p => p.global === f.script?.global) ? pause(f, "interrupted") : undefined;
        return true;
    },
    // Paths of the elements that a search finds: a selector, else text.
    search({ text }, page) {
        return JSON.parse(call(page, `(function (t) {
            let found = [];
            try { found = [...document.querySelectorAll(t)]; } catch (e) { }
            if (!found.length) {
                const l = t.toLowerCase();
                const w = document.createTreeWalker(document, NodeFilter.SHOW_ELEMENT);
                for (let e; (e = w.nextNode()) && found.length < 500;) {
                    if (e.localName.includes(l) || [...e.attributes].some(a => a.name.toLowerCase().includes(l) || a.value.toLowerCase().includes(l))
                        || [...e.childNodes].some(c => c.nodeType === 3 && c.data.toLowerCase().includes(l))) found.push(e);
                }
            }
            return JSON.stringify(found.slice(0, 500).map(${PATH}).filter(p => p !== null));
        })`, text));
    },
    node({ path, act, text }, page) {
        const n = find(page, path);
        if (!n) throw new Error("the element is not there any more");
        switch (act) {
            case "object": return describe(n);
            case "html": return call(page, "(function (n) { return n.nodeType === 9 ? n.documentElement.outerHTML : n.outerHTML; })", n);
            case "sethtml": return call(page, `(function (n, t) {
                if (n === document.documentElement) n.innerHTML = t; else n.outerHTML = t;
            })`, n, text), true;
            case "delete": return call(page, "(function (n) { n.remove(); })", n), true;
            case "scroll": return call(page, "(function (n) { n.scrollIntoView({ block: 'center' }); })", n), true;
            case "hide": return call(page, `(function (n) {
                if (n.style.getPropertyValue("visibility") === "hidden") n.style.removeProperty("visibility"); else n.style.setProperty("visibility", "hidden", "important");
            })`, n), true;
            case "selector": return call(page, `(function (n) {
                const steps = [];
                for (; n && n.nodeType === 1; n = n.parentNode) {
                    if (n.id && n.getRootNode().querySelectorAll("#" + CSS.escape(n.id)).length === 1) { steps.unshift("#" + CSS.escape(n.id)); break; }
                    const same = n.parentNode ? [...n.parentNode.children].filter(c => c.localName === n.localName) : [n];
                    steps.unshift(CSS.escape(n.localName) + (same.length > 1 ? ":nth-of-type(" + (same.indexOf(n) + 1) + ")" : ""));
                }
                return steps.join(" > ");
            })`, n);
        }
        throw new Error(act);
    },
    // Change a declaration of a style sheet's rule, or take it away.
    rule({ path, sheet, selector, name, value, priority }, page) {
        return call(page, `(function (n, sheet, selector, name, value, priority) {
            const root = n ? n.getRootNode() : document;
            const s = (root.styleSheets ?? document.styleSheets)[sheet];
            const walk = list => {
                for (const r of list) {
                    if (r.selectorText === selector && r.style) {
                        if (value === "") r.style.removeProperty(name); else r.style.setProperty(name, value, priority);
                        return true;
                    }
                    if (r.cssRules && walk(r.cssRules)) return true;
                }
                return false;
            };
            return walk(s.cssRules);
        })`, find(page, path) ?? null, sheet, selector, name, value, priority ?? "");
    },
    storage({ which, key, value, act }, page) {
        return JSON.parse(call(page, `(function (which, act, key, value) {
            const s = window[which];
            if (act === "set") s.setItem(key, value);
            if (act === "remove") s.removeItem(key);
            if (act === "clear") s.clear();
            const all = [];
            for (let i = 0; i < s.length; i++) { const k = s.key(i); all.push([k, s.getItem(k).slice(0, 20000)]); }
            return JSON.stringify(all);
        })`, which, act ?? "", key ?? "", value ?? ""));
    },
    // Say once when the document changes, until asked again.
    watch(_, page) {
        page.dirty = false;
        if (page.watch) return true;
        page.watch = true;
        const tell = page.global.makeDebuggeeNativeFunction(function () {
            if (!page.dirty) { page.dirty = true; push({ k: "dom", pipeline: page.pipeline }); }
        });
        call(page, `(function (tell) {
            new MutationObserver(() => tell()).observe(document, { childList: true, attributes: true, characterData: true, subtree: true });
        })`, tell);
        return true;
    },
    timing(_, page) {
        return JSON.parse(run(page, `(function () {
            const t = performance.timing ?? {}, n = performance.getEntriesByType("navigation")[0] ?? {};
            const at = k => n[k] || (t[k] && t.navigationStart ? t[k] - t.navigationStart : 0);
            return JSON.stringify({ dom: at("domContentLoadedEventEnd"), load: at("loadEventEnd") });
        })()`));
    },
    breakpoint({ url, line, condition, off }) {
        let lines = breakpoints.get(url);
        if (off) {
            lines?.delete(line);
            if (lines && !lines.size) breakpoints.delete(url);
            clearAll();
            return true;
        }
        if (!lines) breakpoints.set(url, lines = new Map);
        lines.set(line, condition ?? "");
        return setAt(url, line, condition);
    },
    lines({ url }) {
        const lines = new Set;
        for (const s of scriptsOf(url)) try { for (const b of s.getPossibleBreakpoints()) lines.add(b.lineNumber); } catch (e) { }
        return [...lines];
    },
    text({ url }) {
        return scriptsOf(url).find(s => s.source?.text)?.source.text ?? null;
    },
    errors({ on }) {
        watchErrors(on);
        return true;
    },
    scopes({ frame }) {
        const f = paused?.frames[frame];
        if (!f) throw new Error("not paused");
        const all = [{ name: "this", rows: [{ n: "this", v: describe(f.this, true) }] }];
        for (let e = f.environment; e; e = e.parent) {
            if (e.type === "object" || !e.parent) {
                // (The global's variables are too many; its object opens.)
                if (e.type === "object" && e.object) all.push({ name: e.parent ? "With" : "Global", rows: [{ n: className(e.object), v: describe(e.object, true) }] });
                continue;
            }
            const rows = [];
            for (const n of e.names().slice(0, 300)) {
                let v;
                try { v = e.getVariable(n); } catch (x) { continue; }
                rows.push({ n, v: describe(v) });
            }
            if (rows.length) all.push({ name: e.scopeKind === "function" || e.calleeScript ? "Local" : e.scopeKind === "module" ? "Module" : "Block", rows });
        }
        return all;
    },
    // A page is left while it is stopped: nothing stops it again.
    free() {
        for (const s of dbg.findScripts()) if (s.format !== "wasm") s.clearAllBreakpoints();
        dbg.onEnterFrame = undefined;
        return true;
    },
    // Forget what the console shows, or a page that was left, or all.
    release() {
        held.clear();
        ids.clear();
        return true;
    },
    forget(_, page) {
        dbg.removeDebuggee(page.global);
        pages.delete(keyOf(page.pipeline));
        const left = new Set(dbg.findSources?.().map(s => s.id) ?? []);
        for (const id of sources.keys()) if (!left.has(id)) sources.delete(id);
        return true;
    },
    close() {
        breakpoints.clear();
        for (const s of dbg.findScripts()) if (s.format !== "wasm") s.clearAllBreakpoints();
        watchErrors(false);
        dbg.onEnterFrame = undefined;
        dbg.removeAllDebuggees();
        pages.clear();
        held.clear();
        ids.clear();
        sources.clear();
        return true;
    },
};

addEventListener("eval", event => {
    let answer;
    try {
        const q = JSON.parse(event.code);
        const alone = ["members", "getter", "release", "close", "breakpoint", "lines", "errors", "scopes", "pause", "free"].includes(q.op);
        answer = { r: ops[q.op](q, alone ? null : pageOf(event.pipelineId)) ?? null };
    } catch (e) {
        answer = { e: e.message ?? String(e) };
    }
    evalResult(event, { serializedValue: JSON.stringify({ StringValue: JSON.stringify(answer) }), exceptionMessage: null, hasException: false });
});
