// The script debugger (docs/JAVASCRIPT.md, "Debugging"): commands typed by a
// person, answers in text. Runs in a global object of its own beside the
// scripts', which it sees through SpiderMonkey's Debugger API, so looking at
// values runs none of their code. Gets the functions of src/debug.rs and the
// scripts' global object; gives back the function that JsBreak calls.
(function (native, target) {
"use strict";

const dbg = new Debugger;
dbg.allowUnobservedWasm = true;
dbg.allowUnobservedAsmJS = true;
const page = dbg.addDebuggee(target);

let busy = false;       // the debugger runs code of the program's

const say = text => native.say(text + "\n");

// Scripts that are not the program's: the system's modules and typed code.
const OWN = new Set(["ffi", "os2", "os2-macros", "host.js", "debugger", "JS64"]);
const nameOf = script => script.source.displayURL ?? script.source.url ?? "";
const own = script => !script || script.format === "wasm" || OWN.has(nameOf(script));
// The innermost of the program's frames from this one outwards.
const mine = frame => { while (frame && own(frame.script)) frame = frame.older; return frame; };
const shortName = url => url.slice(Math.max(url.lastIndexOf("\\"), url.lastIndexOf("/")) + 1);

// ---- Values ----

// Functions made before the program runs, which so cannot change them: they
// look into objects whose contents are not properties.
const helpers = page.executeInGlobal(`(({ apply }, each, eachOf, text, time) => ({
    entries(m, n) { const a = []; apply(each, m, [(v, k) => { if (a.length < 2 * n) { a[a.length] = k; a[a.length] = v; } }]); return a; },
    members(s, n) { const a = []; apply(eachOf, s, [v => { if (a.length < n) a[a.length] = v; }]); return a; },
    text: o => apply(text, o, []),
    time: o => apply(time, o, []),
}))({ apply: Reflect.apply }, Map.prototype.forEach, Set.prototype.forEach, RegExp.prototype.toString, Date.prototype.getTime)`, { url: "debugger" }).return;
function help(name, ...list) {
    const was = busy;
    busy = true;
    try {
        return helpers.getOwnPropertyDescriptor(name).value.call(undefined, ...list).return;
    } finally {
        busy = was;
    }
}

const cut = (s, n) => s.length > n ? s.slice(0, n) + "..." : s;
const plain = name => /^[\w$]+$/.test(name) ? name : JSON.stringify(name);

function value(object, name) {
    for (let o = object; o && !o.isProxy; o = o.proto) {
        const d = o.getOwnPropertyDescriptor(name);
        if (d) return d.value;
    }
    return undefined;
}

function show(v, depth = 0) {
    if (typeof v === "string") return JSON.stringify(depth ? cut(v, 60) : cut(v, 4000));
    if (typeof v === "bigint") return v + "n";
    if (Object.is(v, -0)) return "-0";
    if (typeof v === "symbol") return v.toString();
    if (v === null || typeof v !== "object") return String(v);
    if (!(v instanceof Debugger.Object))
        return v.optimizedOut ? "(optimized away)" : v.uninitialized ? "(not set yet)" : "(not there)";
    if (v.isProxy) return "Proxy";
    if (v.callable) return `[${v.isClassConstructor ? "class" : "function"} ${v.displayName || v.name || "(anonymous)"}]`;
    try {
        return showObject(v, depth);
    } catch (e) {
        return `[${v.class}]`;
    }
}

function showObject(o, depth) {
    if (/Error$/.test(o.class)) {
        const stack = value(o, "stack");
        const head = `${value(o, "name") ?? "Error"}: ${value(o, "message") ?? ""}`;
        return depth || typeof stack !== "string" || !stack ? head : head + "\n    " + stack.trimEnd().replaceAll("\n", "\n    ");
    }
    if (o.class === "Date") { const t = help("time", o); return isNaN(t) ? "Invalid Date" : new Date(t).toISOString(); }
    if (o.class === "RegExp") return help("text", o);
    const kind = value(o, "constructor");
    const name = kind instanceof Debugger.Object && kind.callable && kind.name || o.class;
    if (o.class === "Promise") return `Promise { ${o.promiseState === "pending" ? "pending" : (o.promiseState === "rejected" ? "rejected: " : "") + show(o.promiseState === "rejected" ? o.promiseReason : o.promiseValue, depth + 1)} }`;
    const array = o.class === "Array", typed = /^(Big)?(Ui|I|Fl|U).*\d+(Clamped)?Array$/.test(o.class);
    if (depth > 2) return array ? "[...]" : `[${name}]`;
    const parts = [];
    let more = 0, open = "{ ", close = " }";
    if (array || typed) {
        const n = array ? value(o, "length") : o.getOwnPropertyNames().length;
        for (let i = 0; i < Math.min(n, 100); i++) parts.push(typed ? show(value(o, String(i)), 1) : member(o, String(i), depth));
        more = n - parts.length;
        [open, close] = ["[", "]"];
    } else if (o.class === "Map" || o.class === "Set") {
        const map = o.class === "Map", each = map ? 2 : 1;
        const list = help(map ? "entries" : "members", o, 100), n = value(list, "length") / each;
        for (let i = 0; i < n; i++) parts.push((map ? show(value(list, String(2 * i)), depth + 1) + " => " : "") + show(value(list, String(each * i + each - 1)), depth + 1));
        more = o.getProperty("size").return - n;
    } else {
        const names = o.getOwnPropertyNames();
        for (const n of names.slice(0, 100)) parts.push(`${plain(n)}: ${member(o, n, depth)}`);
        more = names.length - parts.length;
    }
    if (more > 0) parts.push(`... ${more} more`);
    const prefix = array || name === "Object" ? "" : name + " ";
    if (!parts.length) return prefix + open.trim() + close.trim();
    const line = parts.join(", ");
    if (line.length < 70 && !line.includes("\n")) return prefix + open + line + close;
    return `${prefix}${open.trim()}\n${parts.map(p => "  " + p.replaceAll("\n", "\n  ")).join(",\n")}\n${close.trim()}`;
}

function member(o, name, depth) {
    const d = o.getOwnPropertyDescriptor(name);
    if (!d) return "(empty)";
    return "value" in d ? show(d.value, depth + 1) : "(getter)";
}

// ---- Sources and breakpoints ----

// url -> {url, source, tops: the scripts of its top level}
const files = new Map;
const all = script => [script, ...script.getChildScripts().flatMap(all)];
const scriptsOf = file => file.tops.flatMap(all);

// {id, file or func, line, condition, once, places: Map(script -> offset)}
const breaks = new Map;
let lastId = 0;

const same = (url, name) => {
    url = url.toLowerCase().replaceAll("/", "\\");
    name = name.toLowerCase().replaceAll("/", "\\");
    return url === name || url.endsWith("\\" + name);
};

// Put a breakpoint into the scripts of these files. True: there is a place.
function put(b, list) {
    let found = false;
    for (const file of list) {
        if (b.file && !same(file.url, b.file)) continue;
        for (const top of file.tops) {
            // The first line with code from the one asked for on, there the
            // leftmost place.
            let best = null;
            for (const script of all(top)) {
                if (b.func && script.displayName !== b.func) continue;
                const from = b.func ? script.startLine : b.line;
                let places = [];
                try { places = script.getPossibleBreakpoints({ minLine: from, maxLine: from + (b.func ? 100000 : 20) }); } catch (e) { }
                for (const p of places) {
                    if (p.lineNumber < from) continue;
                    if (!best || p.lineNumber < best.p.lineNumber || p.lineNumber === best.p.lineNumber && p.columnNumber < best.p.columnNumber)
                        best = { script, p };
                }
            }
            if (!best) continue;
            found = true;
            if (b.places.has(best.script)) continue;
            b.places.set(best.script, best.p.offset);
            b.at = `${shortName(file.url)}:${best.p.lineNumber}`;
            best.script.setBreakpoint(best.p.offset, b);
        }
    }
    return found;
}

function hit(frame) {
    if (busy) return undefined;
    // (A step has just stopped here.)
    if (stepped && stepped.frame === frame && stepped.offset === frame.offset) { stepped = null; return undefined; }
    if (this.condition) {
        const c = evaluate(frame, this.condition);
        if (c && "throw" in c) say(`Breakpoint ${this.id}: its condition throws ${show(c.throw, 1)}`);
        else if (c && !truth(c.return)) return undefined;
    }
    if (this.once) remove(this);
    return pause(frame, this.once ? "" : `Breakpoint ${this.id}`);
}

const truth = v => v instanceof Debugger.Object || Boolean(v);

function remove(b) {
    for (const script of b.places.keys()) script.clearBreakpoint(b);
    breaks.delete(b.id);
}

function add(where, condition, once) {
    const b = { id: 0, condition, once, places: new Map, at: null, hit };
    const m = /^(?:(.+):)?(\d+)$/.exec(where);
    if (m) {
        b.file = m[1] ?? (here() ? nameOf(here().script) : undefined);
        b.line = Number(m[2]);
        if (!b.file) throw new Error("say which file: break FILE:LINE");
    } else {
        b.func = where;
    }
    b.id = ++lastId;
    breaks.set(b.id, b);
    put(b, files.values());
    return b;
}

const place = b => b.at ?? `${b.func ?? `${shortName(b.file)}:${b.line}`} (not loaded yet)`;

dbg.onNewScript = script => {
    if (own(script)) return;
    const url = nameOf(script);
    let file = files.get(url);
    if (!file) files.set(url, file = { url, source: script.source, tops: [] });
    file.source = script.source;
    file.tops.push(script);
    // (Many scripts of one name, as eval makes them: the last are enough.)
    if (file.tops.length > 50) file.tops.shift();
    for (const b of breaks.values()) put(b, [{ ...file, tops: [script] }]);
};

const lines = file => file.lines?.of === file.source ? file.lines : Object.assign(String(file.source.text).split(/\r?\n/), { of: file.source });
function linesOf(url) {
    const file = files.get(url);
    return file ? file.lines = lines(file) : [];
}

// ---- Stopping and stepping ----

let stepped = null;     // where a step stopped on a breakpoint
let armed = new Set;    // frames with onStep or onPop
let starting = true;
let frames = [], chosen = 0;
let last = undefined;   // the last value printed, $
let repeat = "";
let listed = null;      // {url, line} where "list" goes on
let gone = false;       // nobody asks any more
const here = () => frames[chosen];

const spot = frame => frame.script.getOffsetMetadata(frame.offset);

function disarm() {
    dbg.onEnterFrame = undefined;
    for (const f of armed) {
        try { f.onStep = undefined; f.onPop = undefined; } catch (e) { }
    }
    armed.clear();
}

function step(how, frame) {
    disarm();
    const line = spot(frame).lineNumber;
    armed.add(frame);
    if (how !== "finish") frame.onStep = function () {
        const at = spot(this);
        return busy || !at.isStepStart || at.lineNumber === line ? undefined : pause(this, "", true);
    };
    frame.onPop = popped;
    if (how === "step") dbg.onEnterFrame = entered;
}

// Stop at the first statement of a function that is entered.
function entered(frame) {
    if (busy || own(frame.script)) return undefined;
    disarm();
    armed.add(frame);
    frame.onStep = function () {
        return busy || !spot(this).isStepStart ? undefined : pause(this, "", true);
    };
    frame.onPop = popped;
    return undefined;
}

// A frame that was stepped in ends: stop in the one that called it.
function popped(completion) {
    // (An await: the frame comes back, with its hooks.)
    if (busy || completion?.await) return undefined;
    const up = mine(this.older);
    disarm();
    if (up) {
        armed.add(up);
        up.onStep = function () { return busy ? undefined : pause(this, "", true); };
        up.onPop = popped;
    }
    return undefined;
}

// Answer: what the hook gives back; null ends the script.
function pause(frame, why, step_) {
    if (busy || gone) return undefined;
    frame = mine(frame);
    disarm();
    starting = false;
    stepped = null;
    frames = [];
    for (let f = frame; f && frames.length < 200; f = f.older) if (!own(f.script)) frames.push(f);
    chosen = 0;
    listed = null;
    if (why) say(why);
    if (frame) where(true);
    const how = ask();
    const at = frame;
    frames = [];
    if (gone) return undefined;
    if (how === "quit") { native.stop(); return null; }
    if (at && how !== "continue") step(how, at);
    else if (!at && how !== "continue") dbg.onEnterFrame = entered;
    // (A breakpoint at the same place comes next.)
    if (step_ && at.script.getBreakpoints(at.offset).length) stepped = { frame: at, offset: at.offset };
    return undefined;
}

const title = f => f.callee?.displayName || ({ global: "(script)", module: "(module)", eval: "(eval)", debugger: "(debugger)" })[f.type] || "(anonymous)";

function where(text) {
    const f = here(), at = spot(f), url = nameOf(f.script);
    say(`${title(f)} at ${shortName(url)}:${at.lineNumber}`);
    if (text) row(url, at.lineNumber);
}

function row(url, n) {
    const text = linesOf(url)[n - 1];
    if (text === undefined) return false;
    const f = here();
    const now = f && nameOf(f.script) === url && spot(f).lineNumber === n;
    const stop = [...breaks.values()].some(b => b.at === `${shortName(url)}:${n}`);
    say(`${stop ? "*" : " "}${now ? ">" : " "}${String(n).padStart(5)}  ${text}`);
    return true;
}

dbg.onEnterFrame = frame => {
    if (busy || !starting || own(frame.script)) return undefined;
    return entered(frame);
};
dbg.onDebuggerStatement = frame => busy ? undefined : pause(frame, "debugger statement");
dbg.uncaughtExceptionHook = e => {
    say(`The debugger failed: ${e}\n${e.stack ?? ""}`);
    busy = false;
    return undefined;
};

let catching = "uncaught";
let thrown = null;      // what is thrown now: {value, frame, outer}
function onThrow(frame, v) {
    if (busy) return undefined;
    // (It comes for each frame that the exception leaves.)
    if (thrown && Object.is(thrown.value, v) && thrown.frame !== frame && thrown.outer.has(frame)) return undefined;
    thrown = { value: v, frame, outer: new Set };
    let caught = frame.script.isInCatchScope(frame.offset);
    for (let f = frame.older; f; f = f.older) {
        thrown.outer.add(f);
        caught ||= Boolean(f.script) && f.script.format !== "wasm" && f.script.isInCatchScope(f.offset);
    }
    if (catching === "uncaught" && caught || !mine(frame)) return undefined;
    return pause(frame, `${caught ? "Exception" : "Uncaught exception"}: ${show(v, 1)}`);
}
dbg.onExceptionUnwind = onThrow;

// ---- Commands ----

function evaluate(frame, code) {
    const was = busy;
    busy = true;
    try {
        const names = { $: last };
        const options = { url: "debugger" };
        return frame ? frame.evalWithBindings(code, names, options) : page.executeInGlobalWithBindings(code, names, options);
    } finally {
        busy = was;
    }
}

function print(code) {
    if (!code) throw new Error("print what?");
    const c = evaluate(here(), code.startsWith("{") ? `(${code})` : code);
    if (!c) return say("(stopped)");
    if ("throw" in c) return say(`throws ${show(c.throw, 1)}`);
    last = c.return;
    say(show(last));
}

function locals() {
    const f = here();
    if (!f) throw new Error("no function runs now");
    let any = false;
    if (f.this instanceof Debugger.Object && f.type === "call" && !f.script.isArrowFunction && f.this !== page) { say(`this = ${show(f.this, 1)}`); any = true; }
    for (let e = f.environment, inner = true; e; e = e.parent) {
        // (The global object's own names are not the program's.)
        if (e.type === "object" || e.type === "with") continue;
        const names = e.names().filter(n => n !== "arguments" && !n.startsWith("*"));
        if (!e.parent || e.parent.type === "object" && !names.length) continue;
        if (!names.length) continue;
        if (!inner && e.scopeKind !== "lexical") say(`-- ${e.calleeScript ? title({ callee: { displayName: e.calleeScript.displayName } }) : "outside"}:`);
        for (const n of names) say(`${n} = ${show(e.getVariable(n), 1)}`);
        any = true;
        if (e.calleeScript) inner = false;
    }
    if (!any) say("No variables here.");
}

function list(where_) {
    let url, from;
    const m = /^(?:(.+):)?(\d+)$/.exec(where_);
    if (m) {
        const file = m[1] ? [...files.values()].find(f => same(f.url, m[1])) : files.get(listed?.url ?? (here() && nameOf(here().script)));
        if (!file) throw new Error(m[1] ? `${m[1]} is not loaded` : "say which file: list FILE:LINE");
        [url, from] = [file.url, Math.max(Number(m[2]) - 5, 1)];
    } else if (where_) {
        throw new Error("list, list LINE or list FILE:LINE");
    } else if (listed) {
        [url, from] = [listed.url, listed.line];
    } else if (here()) {
        [url, from] = [nameOf(here().script), Math.max(spot(here()).lineNumber - 5, 1)];
    } else {
        throw new Error("say which file: list FILE:LINE");
    }
    let n = from;
    while (n < from + 11 && row(url, n)) n++;
    if (n === from) say("The file ends before that.");
    listed = { url, line: n };
}

function choose(n) {
    if (!frames.length) throw new Error("no function runs now");
    if (!(n >= 0 && n < frames.length)) throw new Error(`the frames are 0 to ${frames.length - 1}`);
    chosen = n;
    listed = null;
    where(true);
}

function breakAt(rest, once) {
    if (!rest) {
        if (!breaks.size) say("No breakpoints.");
        for (const b of breaks.values()) say(`${b.id}  ${place(b)}${b.condition ? ` if ${b.condition}` : ""}`);
        return;
    }
    const m = /^(\S+)(?:\s+if\s+(.+))?$/.exec(rest);
    if (!m) throw new Error("break LINE, break FILE:LINE or break FUNCTION, then perhaps: if CONDITION");
    if (m[2]) {
        const wrong = Debugger.isCompilableUnit?.(m[2]) === false;
        if (wrong) throw new Error("the condition is not finished");
    }
    const b = add(m[1], m[2], once);
    if (!once) say(`Breakpoint ${b.id} at ${place(b)}`);
    return b;
}

const HELP = `
continue, c           go on
step, s               to the next line, into functions
next, n               to the next line, over functions
finish, f             to the end of this function
until, u LINE         go on to that line
break, b LINE         stop there; also FILE:LINE or a function's name,
                      and "if CONDITION" after it; alone: list them
delete, d N           remove breakpoint N ("delete all": every one)
catch uncaught        stop on exceptions that nothing catches (also: catch
                      all, catch off)
where, w              the functions that run
up, down, frame N     look at another one of them
locals, l             the variables, inside to outside
print, p EXPRESSION   its value ($ is the last one); it can set variables
list, ls [LINE]       the source (again: what follows)
files                 the files that are loaded
quit, q               end the program
An empty line does the last step again. Anything else is printed as an
expression. Ctrl+C stops the program while it runs.`;

const names = { c: "continue", s: "step", n: "next", f: "finish", u: "until", b: "break", d: "delete", w: "where", bt: "where", l: "locals", p: "print", ls: "list", q: "quit", h: "help", "?": "help" };

// A command; gives how to go on, if it is one to go on.
function command(text) {
    const m = /^(\S+)\s*(.*)$/s.exec(text);
    const word = names[m[1]] ?? m[1], rest = m[2].trim();
    // ("step = 3" and the like are the program's.)
    if (/^([=.[(+*/%&|^<>-]|instanceof\b|in\b)/.test(rest) && word !== "print" && word !== "list") return void print(text);
    switch (word) {
        case "continue": case "quit": return word;
        case "step": return word;
        case "next": case "finish": return word;
        case "until": if (!rest) throw new Error("until LINE"); breakAt(rest, true); return "continue";
        case "break": return void breakAt(rest, false);
        case "delete": {
            if (rest === "all") { for (const b of [...breaks.values()]) remove(b); return; }
            const b = breaks.get(Number(rest));
            if (!b) throw new Error("delete NUMBER: break shows them");
            return void remove(b);
        }
        case "catch": {
            if (rest) {
                if (!["all", "uncaught", "off"].includes(rest)) throw new Error("catch all, catch uncaught or catch off");
                catching = rest;
                dbg.onExceptionUnwind = rest === "off" ? undefined : onThrow;
            }
            return void say(`Stops on ${catching === "off" ? "no" : catching} exceptions.`);
        }
        case "where":
            if (!frames.length) return void say("No function of the program's runs now.");
            return void frames.forEach((f, i) => say(`${i === chosen ? ">" : " "}${String(i).padStart(3)}  ${title(f)} at ${shortName(nameOf(f.script))}:${spot(f).lineNumber}`));
        case "up": return void choose(chosen + 1);
        case "down": return void choose(chosen - 1);
        case "frame": return void choose(rest ? Number(rest) : chosen);
        case "locals": return void locals();
        case "print": return void print(rest);
        case "list": return void list(rest);
        case "files": return void [...files.keys()].forEach(f => say(f));
        case "help": return void say(HELP.trim());
        default: print(text);
    }
}

function ask() {
    for (;;) {
        // (Window procedures may run while it waits: they do not stop.)
        busy = true;
        let text = native.ask("(debug) ");
        busy = false;
        if (text === null) {
            // Nobody is there: the program goes on by itself.
            gone = true;
            disarm();
            dbg.removeAllDebuggees();
            return "continue";
        }
        text = text.trim();
        if (!text) text = repeat;
        repeat = "";
        if (!text) continue;
        try {
            const how = command(text);
            if (how || /^(ls|list|up|down)\b/.test(text)) repeat = how === "quit" || /^(u|until)\b/.test(text) ? "" : text.replace(/^(ls|list)\b.*/, "list");
            if (how) return how;
        } catch (e) {
            say(e instanceof Error ? e.message : String(e));
        }
    }
}

// JsBreak was called. False: the script ends.
return () => {
    if (busy || gone || frames.length) return true;
    const frame = mine(dbg.getNewestFrame());
    return pause(frame, frame ? "Interrupted" : "Interrupted while the program waits") !== null;
};
})
