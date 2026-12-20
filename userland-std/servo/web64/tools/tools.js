// The panel of WEB64's developer tools (docs/SERVO.md, "Developer tools").
// What it shows comes from pages that one may not trust: nothing of it is
// ever used as HTML, only as text.
//
// Questions and commands go out as JSON through console.log, which the
// browser catches (tools.rs); answers and news come in through R().
"use strict";

const $ = id => document.getElementById(id);
const all = (s, e = document) => [...e.querySelectorAll(s)];
function el(tag, cls, ...kids) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    for (const k of kids) if (k !== null && k !== undefined) e.append(k);
    return e;
}
const empty = (e, ...kids) => e.replaceChildren(...kids.filter(k => k !== null && k !== undefined));
const cut = (s, n) => s.length > n ? s.slice(0, n) + "…" : s;
const fileOf = u => { try { const x = new URL(u); return x.protocol === "data:" ? "data:…" : x.pathname.split("/").pop() || x.host; } catch (e) { return cut(u || "", 40); } };

let count = 0;
const waiting = new Map;
const say = m => console.log(JSON.stringify(m).replaceAll("%", "\\u0025"));
// Ask the engine (c: ...) or the browser (a: ...).
const ask = m => new Promise((good, bad) => {
    m.n = ++count;
    waiting.set(m.n, { good, bad });
    say(m);
});
const js = q => ask({ c: "js", page, q });
const noted = e => note(String(e.message ?? e));

let page = null;        // the document looked at
let frames = [];
let view = "";
let theme = "";

function note(text) {
    $("found").textContent = cut(text, 90);
    clearTimeout(note.t);
    note.t = setTimeout(() => { $("found").textContent = ""; }, 5000);
}

function R(list) {
    const lines = [];
    for (const m of list) {
        if (m.n !== undefined) {
            const w = waiting.get(m.n);
            waiting.delete(m.n);
            if (w) "e" in m ? w.bad(new Error(m.e)) : w.good(m.r);
        } else if (m.k === "console") lines.push(...m.entries);
        else {
            if (lines.length) logAll(lines.splice(0));
            (news[m.k] ?? (() => { }))(m);
        }
    }
    if (lines.length) logAll(lines);
}

const news = {
    open(m) {
        entries.length = 0;
        requests.clear();
        sources = m.sources;
        errors = 0;
        empty($("log"));
        unpause();
        page = null;
        setFrames(m.frames, true);
        follow();
        logAll(m.console);
        for (const r of m.requests) requests.set(r.n, r);
        drawRequests();
        drawFiles();
    },
    frames(m) { setFrames(m.frames, m.top); if (m.top) { later(follow, 700); } },
    sources(m) { sources = m.sources; drawFiles(); },
    leaves() {
        unpause();
        if (!$("keep").checked) {
            entries.length = 0;
            errors = 0;
            showErrors();
            empty($("log"));
            requests.clear();
            drawRequests();
        } else {
            $("log").append(el("div", "none", "- another page -"));
        }
    },
    clear() { if (!$("keep").checked) { entries.length = 0; empty($("log")); errors = 0; showErrors(); } },
    net(m) { for (const r of m.requests) requests.set(r.n, r); later(drawRequests, 200); },
    dom(m) { if (m.page === page) { stale = true; if (view === "elements") later(refresh, 1000); } },
    paused(m) { pausedAt(m); },
    resumed() { unpause(); },
    internal(m) { logAll([{ level: "error", args: ["Developer tools: " + m.text], time: Date.now() }]); },
    show(m) { show(m.view); },
    inspect(m) { show("elements"); if (m.page) choose(m.page); reveal(m.path); },
    unpick() { $("pick").classList.remove("on"); },
    html() { openDocument(); },
};

const timers = new Map;
function later(f, ms) {
    if (!timers.has(f)) timers.set(f, setTimeout(() => { timers.delete(f); f(); }, ms));
}

// ---- The window's parts ----

function show(v) {
    if (v !== view) {
        view = v;
        for (const e of all(".view")) e.classList.toggle("on", e.id === v);
        for (const b of all("#tabs button[data-v]")) b.classList.toggle("on", b.dataset.v === v);
        if (page) say({ c: "highlight", page, node: "" });
        say({ a: "view", view: v });
    }
    if (v === "elements" && (stale || !root)) refresh();
    if (v === "console") { const l = $("log"); l.scrollTop = l.scrollHeight; $("line").focus(); }
    if (v === "sources") { drawFiles(); drawCode(); }
    if (v === "network") drawRequests();
    if (v === "storage") drawStorage();
}
for (const b of all("#tabs button[data-v]")) b.onclick = () => show(b.dataset.v);
$("close").onclick = () => say({ a: "close" });
$("pick").onclick = () => say({ a: "pick", on: $("pick").classList.toggle("on") });
$("errors").onclick = () => show("console");

function setFrames(list, top) {
    frames = list;
    const s = $("frame");
    empty(s, ...list.map(f => { const o = el("option", "", (f.frame ? "Frame: " : "") + cut(f.title || f.url, 50)); o.value = f.page; return o; }));
    s.style.display = list.length > 1 ? "" : "none";
    const still = list.some(f => f.page === page);
    if (!still || top) {
        const next = list[0]?.page ?? null;
        if (next !== page) choose(next);
    }
    s.value = page;
}
function choose(p) {
    if (p === page) return;
    page = p;
    $("frame").value = p;
    root = chosen = null;
    stale = true;
    empty($("tree"));
    empty($("side"));
    empty($("crumbs"));
    if (view === "elements") refresh();
    if (view === "storage") drawStorage();
    if (theme) say({ c: "theme", page, theme });
}
$("frame").onchange = e => choose(e.target.value);

// ---- Elements ----

// A node: {i: what the engine says, up, kids, open, row, box}
let root = null, chosen = null, stale = true, busy = false;
const KIDS = 300;

const isOpenable = n => n.i.children > 0 && !lone(n);
// An element with only a short text is one row.
const lone = n => n.i.type === 1 && n.kids?.length === 1 && n.kids[0].i.type === 3 && (n.kids[0].i.value ?? "").length < 80 && !n.kids[0].i.value.includes("\n");

function path(n) {
    const steps = [];
    for (; n?.up; n = n.up) {
        if (n.i.type === 11) steps.push("s");
        else if (n.i.type === 1) steps.push(n.up.kids.filter(k => k.i.type === 1).indexOf(n));
    }
    return steps.reverse().join("/");
}

async function fill(n) {
    const list = await ask({ c: "children", page, node: n.i.id });
    const old = new Map((n.kids ?? []).map(k => [k.i.id, k]));
    n.kids = list.filter(i => i.type !== 3 || (i.value ?? "").trim()).map(i => {
        const k = old.get(i.id) ?? { up: n };
        k.i = i;
        return k;
    });
    n.i.children = list.length;
    // Short texts are shown with their element.
    await Promise.all(n.kids.filter(k => k.i.type === 1 && k.i.children === 1 && !k.kids).slice(0, KIDS).map(async k => {
        try { k.kids = (await ask({ c: "children", page, node: k.i.id })).map(i => ({ up: k, i })); } catch (e) { }
    }));
}

async function refresh() {
    if (busy) { later(refresh, 300); return; }
    const p = page;
    if (!p) return;
    busy = true;
    stale = false;
    try {
        const i = await ask({ c: "root", page: p });
        if (p !== page) return;
        if (!root || root.i.id !== i.id) {
            root = { i, open: true };
            await fill(root);
            const html = root.kids.find(k => k.i.type === 1);
            if (html) {
                html.open = true;
                await fill(html);
                const body = html.kids.find(k => k.i.name.toLowerCase() === "body");
                if (body) { body.open = true; await fill(body); }
            }
        } else {
            const open = [];
            const walk = n => { if (n.open && open.length < 200) { open.push(n); (n.kids ?? []).forEach(walk); } };
            walk(root);
            for (const n of open) {
                if (n.up && !n.up.kids.includes(n)) continue;
                try { await fill(n); } catch (e) { }
                if (p !== page) return;
            }
        }
        drawTree();
        if (chosen && !attached(chosen)) select(null);
        js({ op: "watch" }).catch(() => { });
    } catch (e) {
        if (p === page) empty($("tree"), el("div", "none", String(e.message)));
    } finally {
        busy = false;
        if (p !== page) refresh();
    }
}
const attached = n => { for (; n.up; n = n.up) if (!n.up.kids?.includes(n)) return false; return n === root; };

const VOID = /^(area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr)$/;

function drawNode(n, depth, out) {
    const i = n.i, row = el("div", "row");
    n.row = row;
    row.node = n;
    row.style.paddingLeft = 4 + depth * 12 + "px";
    if (n === chosen) row.classList.add("sel");
    const openable = isOpenable(n);
    const tw = el("span", "tw" + (openable ? n.open ? " op" : " cl" : ""));
    if (openable) tw.onclick = e => { e.stopPropagation(); toggle(n); };
    row.append(tw);
    if (i.type === 1) {
        const name = i.name.toLowerCase();
        if (i.hidden) row.classList.add("hid");
        row.append(el("span", "tag", "<" + name));
        for (const [a, v] of i.attrs) {
            const s = el("span", "", " ", el("span", "an", a), v === "" ? "" : "=", v === "" ? "" : el("span", "av", '"' + cut(v, 200) + '"'));
            s.edit = () => editAttribute(n, s, a, v);
            row.append(s);
        }
        row.append(el("span", "tag", ">"));
        if (lone(n)) {
            const t = el("span", "", n.kids[0].i.value);
            row.append(t, el("span", "tag", `</${name}>`));
        } else if (openable && !n.open) row.append(el("span", "dt", "…"), el("span", "tag", `</${name}>`));
        else if (!openable && !VOID.test(name)) row.append(el("span", "tag", `</${name}>`));
        if (i.events) row.append(el("span", "badge", "event"));
        if (i.display && /flex|grid/.test(i.display)) row.append(el("span", "badge", i.display));
    } else if (i.type === 3) row.append('"' + cut((i.value ?? "").trim(), 400) + '"');
    else if (i.type === 8) row.append(el("span", "cm", `<!--${cut(i.value ?? "", 400)}-->`));
    else if (i.type === 10) row.append(el("span", "dt", `<!DOCTYPE ${i.doctype ?? i.name}>`));
    else if (i.type === 11) row.append(el("span", "dt", `#shadow-root (${i.shadow ?? "open"})`));
    else row.append(el("span", "dt", i.name));
    row.title = i.type === 1 ? "Double-click an attribute to change it" : "";
    out.push(row);
    if (n.open && openable) {
        const kids = n.kids ?? [];
        kids.slice(0, n.shown ?? KIDS).forEach(k => drawNode(k, depth + 1, out));
        if (kids.length > (n.shown ?? KIDS)) {
            const m = el("div", "row more", `… ${kids.length - (n.shown ?? KIDS)} more`);
            m.style.paddingLeft = 18 + (depth + 1) * 12 + "px";
            m.onclick = () => { n.shown = (n.shown ?? KIDS) + KIDS; drawTree(); };
            out.push(m);
        }
        if (i.type === 1) {
            const end = el("div", "row", el("span", "tw"), el("span", "tag", `</${i.name.toLowerCase()}>`));
            end.style.paddingLeft = row.style.paddingLeft;
            end.node = n;
            out.push(end);
        }
    }
}
function drawTree() {
    if (!root || editing) return;
    const out = [], box = $("tree").parentNode, at = box.scrollTop;
    for (const k of root.kids ?? []) drawNode(k, 0, out);
    empty($("tree"), ...out);
    box.scrollTop = at;
}
async function toggle(n, open = !n.open) {
    if (open && (!n.kids || !n.open)) try { await fill(n); } catch (e) { return noted(e); }
    n.open = open;
    drawTree();
}
$("tree").onclick = e => { const n = e.target.closest(".row")?.node; if (n) select(n); };
$("tree").ondblclick = e => {
    const row = e.target.closest(".row");
    // (The row is higher than its text.)
    const at = [...row?.children ?? []].find(s => { const r = s.getBoundingClientRect(); return s.edit && r.left <= e.clientX && e.clientX < r.right; });
    if (at) at.edit();
    else if (row?.node && isOpenable(row.node)) toggle(row.node);
};
$("tree").onmousemove = e => {
    const n = e.target.closest(".row")?.node;
    if (n !== $("tree").over) {
        $("tree").over = n;
        say({ c: "highlight", page, node: n?.i.type === 1 ? n.i.id : "" });
    }
};
$("tree").onmouseleave = () => { $("tree").over = undefined; say({ c: "highlight", page, node: "" }); };

function select(n) {
    chosen = n;
    for (const r of all("#tree .sel")) r.classList.remove("sel");
    n?.row?.classList.add("sel");
    const crumbs = [];
    for (let x = n; x?.up; x = x.up) if (x.i.type === 1) {
        const id = x.i.attrs.find(a => a[0] === "id"), cls = x.i.attrs.find(a => a[0] === "class");
        const a = el("a", "", cut(x.i.name.toLowerCase() + (id ? "#" + id[1] : "") + (cls && cls[1].trim() ? "." + cls[1].trim().split(/\s+/)[0] : ""), 40));
        a.onclick = () => { select(x); x.row?.scrollIntoView({ block: "nearest" }); };
        crumbs.unshift(a);
    }
    empty($("crumbs"), ...crumbs);
    drawSide();
}

// Open the tree down to the element at a path.
async function reveal(p) {
    if (p === null || p === undefined) return;
    for (let i = 0; busy && i < 100; i++) await new Promise(r => setTimeout(r, 50));
    if (!root || stale) await refresh();
    let n = root;
    try {
        for (const s of String(p).split("/")) {
            if (!n || s === "") break;
            if (!n.kids || !n.open) await fill(n);
            n.open = true;
            const next = s === "s" ? n.kids.find(k => k.i.type === 11) : n.kids.filter(k => k.i.type === 1)[+s];
            if (next) n.shown = Math.max(n.shown ?? KIDS, n.kids.indexOf(next) + 50);
            n = next;
        }
    } catch (e) { return noted(e); }
    if (!n || n === root) return note("the element is not there any more");
    drawTree();
    select(n);
    n.row?.scrollIntoView({ block: "center" });
}

let editing = false;
function editor(place, value, done, big) {
    const i = el(big ? "textarea" : "input");
    i.value = value;
    if (big) i.style.cssText = "width:98%;height:180px;display:block;font-family:monospace;margin:4px";
    else i.style.width = Math.min(420, Math.max(60, value.length * 8 + 20)) + "px";
    editing = true;
    let over = false;
    const end = ok => {
        if (over) return;
        over = true;
        editing = false;
        done(ok && i.value !== value ? i.value : null);
    };
    i.onkeydown = e => {
        e.stopPropagation();
        if (e.key === "Enter" && (!big || e.ctrlKey)) { e.preventDefault(); end(true); }
        if (e.key === "Escape") end(false);
    };
    i.onblur = () => end(true);
    i.onclick = i.ondblclick = e => e.stopPropagation();
    place.replaceWith(i);
    i.focus();
    if (!big) i.select();
    return i;
}
const changed = () => { stale = true; setTimeout(() => { refresh(); drawSide(); }, 150); };
const setAttribute = (n, name, value) => { ask({ c: "attribute", page, node: n.i.id, name, value }).then(changed, noted); };
// name="value", or nothing to take it away.
function editAttribute(n, place, name, value) {
    editor(place, name ? `${name}="${value}"` : "", t => {
        if (t === null) return drawTree();
        // (One or several, read as HTML reads them.)
        const now = [...new DOMParser().parseFromString(`<i ${t}></i>`, "text/html").body.firstChild?.attributes ?? []];
        if (name && !now.some(x => x.name === name)) setAttribute(n, name, null);
        for (const x of now) setAttribute(n, x.name, x.value);
        if (!name && !now.length) drawTree();
    });
}
async function nodeAct(act) {
    const n = chosen;
    if (!n || n.i.type !== 1) return note("choose an element first");
    try {
        if (act === "attr") {
            const s = el("span");
            n.row.append(" ", s);
            return editAttribute(n, s, "", "");
        }
        const p = path(n);
        if (act === "html") {
            const html = await js({ op: "node", path: p, act: "html" });
            const s = el("div");
            n.row.after(s);
            return editor(s, html, async t => {
                try { if (t !== null) await js({ op: "node", path: p, act: "sethtml", text: t }); } catch (e) { noted(e); }
                changed();
                drawTree();
            }, true);
        }
        if (act === "copy" || act === "selector") {
            say({ a: "copy", text: await js({ op: "node", path: p, act: act === "copy" ? "html" : act }) });
            return note("copied");
        }
        await js({ op: "node", path: p, act });
        changed();
    } catch (e) { noted(e); }
}
for (const b of all("button[data-n]")) b.onclick = () => nodeAct(b.dataset.n);

let hits = [], hit = 0;
$("find").onkeydown = async e => {
    if (e.key !== "Enter") return;
    const t = $("find").value.trim();
    if (!t) return;
    try {
        if (t !== $("find").last) { hits = await js({ op: "search", text: t }); hit = -1; $("find").last = t; }
        if (!hits.length) { $("find").last = null; return note("nothing found"); }
        hit = (hit + (e.shiftKey ? hits.length - 1 : 1)) % hits.length;
        if (hit < 0) hit = hits.length - 1;
        $("found").textContent = `${hit + 1} of ${hits.length}`;
        await reveal(hits[hit]);
    } catch (x) { noted(x); }
};
document.addEventListener("keydown", e => {
    if (view !== "elements" || e.target.matches("input, textarea, select") || !chosen) return;
    const rows = all("#tree .row").filter(r => r.node?.row === r), at = rows.indexOf(chosen.row);
    const to = r => { if (r) { select(r.node); r.node.row.scrollIntoView({ block: "nearest" }); } };
    if (e.key === "ArrowDown") to(rows[at + 1]);
    else if (e.key === "ArrowUp") to(rows[at - 1]);
    else if (e.key === "ArrowRight") { if (isOpenable(chosen) && !chosen.open) toggle(chosen); else to(rows[at + 1]); }
    else if (e.key === "ArrowLeft") { if (chosen.open && isOpenable(chosen)) toggle(chosen); else if (chosen.up?.row) to(chosen.up.row); }
    else if (e.key === "Delete") nodeAct("delete");
    else return;
    e.preventDefault();
});

// The side: styles and the like of the element chosen.
let side = "styles";
for (const b of all("button[data-s]")) b.onclick = () => { side = b.dataset.s; drawSide(); };
async function drawSide() {
    for (const b of all("button[data-s]")) b.classList.toggle("on", b.dataset.s === side);
    const n = chosen, box = $("side");
    if (!n || n.i.type !== 1) return empty(box, el("div", "none", "Choose an element: click it in the tree, or use Pick."));
    const mine = drawSide.n = (drawSide.n ?? 0) + 1;
    try {
        const parts = await sides[side](n);
        if (mine === drawSide.n && !editing) { const at = box.scrollTop; empty(box, ...parts); box.scrollTop = at; }
    } catch (e) {
        if (mine === drawSide.n) empty(box, el("div", "none", String(e.message)));
    }
}
const COLOUR = /#[0-9a-f]{3,8}\b|\b(?:rgb|hsl|hwb|lab|lch|oklab|oklch)a?\([^()]*\)/i;
function valueText(v) {
    const s = el("span"), m = v.match(COLOUR);
    if (m) { const w = el("span", "sw"); w.style.background = m[0]; s.append(w); }
    s.append(v);
    return s;
}
const off = new Map;    // declarations switched off here: key -> [[name, value, priority]]

const sides = {
    async styles(n) {
        const s = await ask({ c: "styles", page, node: n.i.id });
        const rules = [{ own: true, selector: "element.style", body: s.own ?? [] }, ...s.rules];
        // Who wins: important ones first, then in the order shown.
        const won = new Map;
        for (const r of rules) for (const d of r.body) if (d[2]) won.has(d[0]) || won.set(d[0], d);
        for (const r of rules) for (const d of r.body) won.has(d[0]) || won.set(d[0], d);
        return rules.map(r => {
            const key = page + "|" + (r.own ? n.i.id : r.sheet + "|" + r.selector);
            const set = async (name, value, priority) => {
                try {
                    if (r.own) await ask({ c: "setstyle", page, node: n.i.id, name, value, priority });
                    else if (!await js({ op: "rule", path: path(n), sheet: r.sheet, selector: r.selector, name, value, priority })) throw new Error("this rule cannot be changed");
                } catch (e) { noted(e); }
                changed();
            };
            const line = (d, isOff) => {
                const [name, value, priority] = d;
                const c = el("input");
                c.type = "checkbox";
                c.checked = !isOff;
                c.onchange = () => {
                    const l = (off.get(key) ?? []).filter(x => x[0] !== name);
                    if (!c.checked) l.push(d);
                    off.set(key, l);
                    set(name, c.checked ? value : "", priority);
                };
                const v = valueText(value + (priority ? " !important" : ""));
                v.onclick = () => { if (!r.system) editor(v, value + (priority ? " !important" : ""), t => {
                    if (t === null) return drawSide();
                    set(name, t.replace(/\s*!\s*important\s*;?\s*$/i, "").replace(/;\s*$/, "").trim(), /!\s*important/i.test(t) ? "important" : "");
                }); };
                return el("div", "decl" + (isOff ? " off" : won.get(name) !== d ? " lost" : ""), r.system ? null : c, el("span", "pn", name), ": ", v, ";");
            };
            const src = el("span", "src", r.own ? "" : r.system ? "browser" : r.href && !path(n).includes("s") ? fileOf(r.href) : "<style>");
            const add = el("div", "", "}");
            if (!r.system) {
                add.title = "Click to add a declaration";
                add.onclick = () => {
                    const s = el("span");
                    add.before(s);
                    editor(s, "", t => {
                        const m = t?.match(/^\s*([\w-]+)\s*:\s*([^;]*?)\s*(!\s*important)?\s*;?\s*$/i);
                        if (m) set(m[1], m[2], m[3] ? "important" : ""); else drawSide();
                    }).placeholder = "name: value";
                };
            }
            return el("div", "rule", src, (r.layers?.length ? `@layer ${r.layers.join(".")} ` : "") + r.selector + " {", ...r.body.map(d => line(d)), ...(off.get(key) ?? []).filter(d => !r.body.some(b => b[0] === d[0])).map(d => line(d, true)), add);
        });
    },
    async computed(n) {
        const l = await ask({ c: "computed", page, node: n.i.id });
        const f = el("input", "grow");
        f.placeholder = "Filter";
        f.value = sides.filter ?? "";
        const rows = l.map(d => el("div", "kv", el("span", "", d[0]), valueText(d[1])));
        const go = () => { sides.filter = f.value; rows.forEach((r, i) => { r.style.display = (l[i][0] + " " + l[i][1]).includes(f.value.toLowerCase()) ? "" : "none"; }); };
        f.oninput = go;
        go();
        return [el("div", "bar", f), ...rows];
    },
    async layout(n) {
        const l = await ask({ c: "layout", page, node: n.i.id });
        const get = (o, ...names) => { for (const k of names) if (o?.[k] !== undefined) return o[k]; return "-"; };
        const px = v => v === "-" ? v : String(v).replace(/px$/, "").replace(/(\.\d\d)\d+/, "$1");
        const four = (kind, suffix = "") => ["top", "right", "bottom", "left"].map(s => px(get(l, `${kind}-${s}${suffix}`, kind + s[0].toUpperCase() + s.slice(1) + (suffix ? "Width" : ""), `${kind}_${s}${suffix.replace("-", "_")}`)));
        const box = (name, [t, r, b, lft], inner) => el("div", "box", el("b", "", name), el("div", "", t), el("div", "mid", lft, el("div", "grow", inner), r), el("div", "", b));
        const size = `${px(get(l, "width"))} × ${px(get(l, "height"))}`;
        const rest = ["position", "display", "z-index", "box-sizing", "float", "line-height"].map(k => [k, get(l, k, k.replace(/-(.)/g, (_, c) => c.toUpperCase()), k.replace("-", "_"))]).filter(x => x[1] !== "-");
        return [box("margin", four("margin"), box("border", four("border", "-width"), box("padding", four("padding"), el("div", "box", size)))), ...rest.map(([k, v]) => el("div", "kv", el("span", "", k), el("span", "", String(v))))];
    },
    async events(n) {
        const l = await ask({ c: "listeners", page, node: n.i.id });
        if (!l.length) return [el("div", "none", "No event listeners on this element itself.")];
        return l.map(([t, c]) => el("div", "kv", el("span", "", t), el("span", "", c ? "capturing" : "bubbling")));
    },
};
$("dark").onclick = () => {
    theme = theme === "" ? "dark" : theme === "dark" ? "light" : "";
    $("dark").textContent = "Colours: " + (theme || "as set");
    ask({ c: "theme", page, theme }).then(() => setTimeout(drawSide, 300), noted);
};

// ---- Console ----

const entries = [];
let errors = 0;

function showErrors() { $("errors").textContent = errors ? `${errors} error${errors > 1 ? "s" : ""}` : ""; }

// A value as debugger.js describes it.
function value(d, top) {
    if (typeof d === "string") return el("span", "", linked(d));
    if (d.t !== "object") {
        if (d.t === "string") return top ? el("span", "", linked(d.v)) : el("span", "s", JSON.stringify(d.v));
        return el("span", d.t === "number" || d.t === "boolean" ? "num" : "u", d.v);
    }
    const o = el("span", "obj"), head = el("span", "head"), tw = el("span", d.id ? "tw cl" : "");
    const name = el("span", d.kind === "function" ? "fn" : d.kind === "node" ? "nd" : "", cut(d.v, 2000));
    head.append(tw, name);
    if (d.p) {
        const arr = d.kind === "array";
        head.append(arr ? " [" : " {");
        d.p.forEach(([k, v], i) => head.append(i ? ", " : "", k !== null && k !== undefined ? el("span", "k", String(k)) : "", k !== null && k !== undefined ? d.map ? " => " : ": " : "", v.t === "object" ? cut(v.v, 60) : value(v.t === "string" ? { ...v, v: cut(v.v, 80) } : v)));
        head.append(d.more ? ", …" : "", arr ? "]" : "}");
    }
    if (d.kind === "node" && d.id) name.onclick = e => { e.stopPropagation(); js({ op: "pathof", id: d.id }).then(p => { show("elements"); reveal(p); }, noted); };
    o.append(head);
    if (d.id) {
        let kids = null;
        head.onclick = async () => {
            if (kids) { kids.remove(); kids = null; tw.className = "tw cl"; return; }
            kids = el("div", "kids");
            tw.className = "tw op";
            o.append(kids);
            await more(kids, d.id, 0);
        };
    }
    return o;
}
async function more(box, id, from) {
    let m;
    try { m = await js({ op: "members", id, from }); } catch (e) { box.append(el("div", "u", e.message)); return; }
    for (const r of m.rows) box.append(member(r));
    if (m.total > from + 200) {
        const a = el("div", "more", `… ${m.total - from - 200} more`);
        a.onclick = () => { a.remove(); more(box, id, from + 200); };
        box.append(a);
    }
    if (!m.rows.length) box.append(el("div", "u", "(nothing)"));
}
function member(r) {
    const v = value(r.v);
    if (r.get) {
        v.style.cursor = "pointer";
        v.title = "Ask for the value (runs the getter)";
        v.onclick = () => js({ op: "getter", id: r.get, name: r.n }).then(d => v.replaceWith(value(d)), noted);
    }
    return el("div", r.dim ? "dim" : "", el("span", "k", r.n), ": ", v);
}
// Text with its addresses as links.
function linked(text) {
    const f = document.createDocumentFragment();
    let at = 0;
    for (const m of text.matchAll(/\b(?:https?|file):\/\/[^\s"'<>)\]]+/g)) {
        f.append(text.slice(at, m.index));
        const p = m[0].match(/^(.*?):(\d+)(?::(\d+))?$/), a = el("a", "", m[0]);
        a.onclick = e => { e.stopPropagation(); p && sources.some(s => s.url === p[1]) ? openSource(p[1], +p[2]) : say({ a: "tab", url: m[0] }); };
        f.append(a);
        at = m.index + m[0].length;
    }
    f.append(text.slice(at));
    return f;
}
const place = (url, line) => {
    const a = el("a", "at", url ? `${fileOf(url)}${line ? ":" + line : ""}` : "");
    a.title = url ?? "";
    a.onclick = () => openSource(url, line);
    return a;
};
const SIGN = { error: "x", warn: "!", info: "i" };

function logAll(list) {
    const log = $("log"), end = log.scrollHeight - log.scrollTop - log.clientHeight < 30 || view !== "console";
    const out = document.createDocumentFragment();
    for (const e of list) {
        if (e.level === "error") errors++;
        const same = JSON.stringify([e.level, e.url, e.line, e.args.map(a => typeof a === "string" ? a : a.id ? Math.random() : a.v)]);
        const last = entries[entries.length - 1];
        if (last?.same === same && last.row) {
            last.times++;
            if (last.badge) last.badge.textContent = last.times;
            else last.row.children[0].after(last.badge = el("span", "times", String(last.times)));
            continue;
        }
        e.same = same;
        e.times = 1;
        const body = el("div", "body");
        if (e.worker) body.append(el("span", "badge", "worker"), " ");
        if (e.uncaught) body.append("Uncaught ");
        e.args.forEach((a, i) => body.append(i ? " " : "", value(a, true)));
        if (e.stack?.length && /error|warn|trace/.test(e.level)) {
            const s = el("div", "stack");
            for (const f of e.stack.slice(0, 30)) { const p = place(f.url, f.line); p.className = ""; s.append(el("div", "", (f.name || "(anonymous)") + "  ", p)); }
            if (e.level !== "trace") {
                const t = el("span", "more", "  stack");
                s.style.display = "none";
                t.onclick = () => { s.style.display = s.style.display ? "" : "none"; };
                body.append(t);
            }
            body.append(s);
        }
        e.row = el("div", "msg " + e.level, el("span", "ic", SIGN[e.level] ?? ""), body, place(e.url, e.line));
        if (e.time) e.row.title = new Date(e.time).toLocaleTimeString();
        add(e, out);
    }
    log.append(out);
    while (entries.length > 2000) entries.shift().row.remove();
    showErrors();
    if (end) log.scrollTop = log.scrollHeight;
}
function add(e, to) {
    entries.push(e);
    filterOne(e);
    to.append(e.row);
}
const kindOf = e => e.css ? "css" : e.level === "error" ? "error" : e.level === "warn" ? "warn" : e.level === "debug" ? "debug" : "log";
function filterOne(e) {
    const t = $("cfilter").value.toLowerCase();
    e.row.style.display = e.repl || document.querySelector(`input[data-l=${kindOf(e)}]`).checked && (!t || e.row.textContent.toLowerCase().includes(t)) ? "" : "none";
}
$("cfilter").oninput = () => entries.forEach(filterOne);
for (const c of all("input[data-l]")) c.onchange = $("cfilter").oninput;
$("keep").onchange = e => ask({ c: "keep", on: e.target.checked });
$("wipe").onclick = () => {
    ask({ c: "clear", what: "console" });
    if (page) js({ op: "release" }).catch(() => { });
    entries.length = errors = 0;
    showErrors();
    empty($("log"));
};

const past = [];
let back = 0;
const line = $("line");
const size = () => { line.style.height = "18px"; line.style.height = Math.min(120, line.scrollHeight) + "px"; };
line.oninput = () => { size(); guess(); };
line.onkeydown = async e => {
    if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        const code = line.value;
        if (!code.trim()) return;
        past.push(code);
        back = past.length;
        line.value = "";
        size();
        guess.n = (guess.n ?? 0) + 1;
        guesses([]);
        print("in", "›", el("span", "", code));
        try {
            const r = await js({ op: "eval", code, path: chosen ? path(chosen) : undefined, frame: stopped ? frameAt : undefined });
            print(r.error ? "error" : "out", r.error ? "x" : "‹", value(r.value));
        } catch (x) { print("error", "x", x.message); }
    } else if (e.key === "ArrowUp" && !line.value.slice(0, line.selectionStart).includes("\n") && back > 0) {
        e.preventDefault();
        line.value = past[--back];
        size();
    } else if (e.key === "ArrowDown" && !line.value.slice(line.selectionEnd).includes("\n") && back < past.length) {
        e.preventDefault();
        line.value = past[++back] ?? "";
        size();
    } else if (e.key === "Tab" && guessed.length) {
        e.preventDefault();
        // As far as all agree.
        let t = guessed[0];
        for (const g of guessed) while (!g.startsWith(t)) t = t.slice(0, -1);
        take(guessed.length > 1 && t.length === stem.length ? guessed[0] : t);
    } else if (e.key === "Escape") guesses([]);
    else if (e.key === "l" && e.ctrlKey) { e.preventDefault(); $("wipe").click(); }
};
function print(cls, sign, what) {
    const log = $("log");
    const e = { repl: true, row: el("div", "msg " + cls, el("span", "ic", sign), el("div", "body", what)) };
    add(e, log);
    log.scrollTop = log.scrollHeight;
}
let guessed = [], stem = "";
async function guess() {
    const before = line.value.slice(0, line.selectionStart);
    const m = before.match(/(?:[\p{ID_Start}$_][\p{ID_Continue}$]*\s*\??\.\s*)*(?:[\p{ID_Start}$_][\p{ID_Continue}$]*)?$/u);
    const chain = m ? m[0].split(/\s*\??\.\s*/) : [""];
    stem = chain[chain.length - 1];
    if (!page || chain.length === 1 && !stem || m && /[\])"'`.]$/.test(before.slice(0, m.index))) return guesses([]);
    const mine = guess.n = (guess.n ?? 0) + 1;
    try {
        const l = await js({ op: "complete", chain, frame: stopped ? frameAt : undefined });
        if (mine === guess.n) guesses(l.filter(x => x !== stem));
    } catch (e) { }
}
function guesses(l) {
    guessed = l;
    const g = $("guess");
    g.style.display = l.length ? "block" : "none";
    empty(g, ...l.map(x => { const a = el("a", "", x); a.onmousedown = e => { e.preventDefault(); take(x); }; return a; }));
}
function take(x) {
    const at = line.selectionStart;
    line.setRangeText(x, at - stem.length, at, "end");
    guess();
}

// ---- Sources ----

let sources = [];
let file = null;        // {key, url, text, rows, find}
const points = new Map; // url -> Map(line -> condition)
let stopped = null, frameAt = 0;

async function drawFiles() {
    if (view !== "sources") return;
    const box = $("files"), out = [];
    const item = (name, title, key, go) => {
        const d = el("div", file?.key === key ? "on" : "", name || "(no name)");
        d.title = title;
        d.onclick = go;
        return d;
    };
    const shown = new Set;
    for (const f of frames) {
        out.push(el("h4", "", (f.frame ? "Frame: " : "") + cut(f.title || f.url, 60)));
        out.push(item(fileOf(f.url) || f.url, f.url, "html" + f.page, () => openDocument(f.page)));
        for (const s of sources) {
            if (s.page !== f.page || s.url === f.url || shown.has(s.url + s.n)) continue;
            shown.add(s.url + s.n);
            out.push(item(fileOf(s.url), s.url, "js" + s.n, () => openSource(s.url, 0, s.n)));
        }
    }
    const mine = drawFiles.n = (drawFiles.n ?? 0) + 1;
    empty(box, ...out);
    let sheets = [];
    try { sheets = page ? await ask({ c: "sheets", page }) : []; } catch (e) { }
    if (mine !== drawFiles.n) return;
    const own = sheets.filter(s => !s.system);
    if (own.length) box.append(el("h4", "", "Style sheets"));
    for (const s of own) box.append(item(s.url ? fileOf(s.url) : s.title || `<style> ${s.n + 1}`, s.url ?? "", "css" + s.n, () => openSheet(s)));
}

async function open(key, url, get, line) {
    show("sources");
    if (file?.key !== key || !file.text) {
        let text;
        try { text = await get(); } catch (e) { text = "(" + e.message + ")"; }
        file = { key, url, text: text ?? "(no text)" };
        file.rows = [];
        // Very long lines are shown in pieces.
        file.text.split(/\r\n|\r|\n/).forEach((t, i) => {
            for (let at = 0; at === 0 || at < t.length; at += 1500) file.rows.push({ line: at ? 0 : i + 1, real: i + 1, text: t.slice(at, at + 1500).replaceAll("\t", "    ") });
        });
        file.comment = new Set;
        if (file.text.length < 3e6) for (const m of file.text.matchAll(/\/\*[^]*?\*\/|<!--[^]*?-->/g)) {
            const n = m[0].split("\n").length;
            if (n > 1) { const from = file.text.slice(0, m.index).split("\n").length; for (let i = 1; i < n; i++) file.comment.add(from + i); }
        }
        $("fname").textContent = url || key;
        $("scount").textContent = "";
        $("code").scrollTop = 0;
        drawFiles();
    }
    file.mark = line || 0;
    if (line) $("code").scrollTop = Math.max(0, file.rows.findIndex(r => r.real === line) * 16 - $("code").clientHeight / 3);
    drawCode();
}
function openDocument(p = page) {
    const f = frames.find(f => f.page === p);
    return open("html" + p, f?.url, () => ask({ c: "html", page: p }));
}
// Another page: the same file of it is shown if it has one.
async function follow() {
    if (!file) return;
    if (file.key.startsWith("html") ? frames.some(f => "html" + f.page === file.key) : file.key.startsWith("js") && sources.some(s => "js" + s.n === file.key && frames.some(f => f.page === s.page))) return;
    const url = file.url, at = $("code").scrollTop;
    const known = /^(html|js)/.test(file.key) && (frames.some(f => f.url === url) || sources.some(s => s.url === url && frames.some(f => f.page === s.page)));
    file = null;
    if (known && view === "sources") {
        await openSource(url);
        $("code").scrollTop = at;
        return drawCode();
    }
    $("fname").textContent = "";
    if (view === "sources") { drawFiles(); drawCode(); }
}
const openSheet = s => open("css" + s.n, s.url, () => ask({ c: "sheet", page, sheet: s.n }));
function openSource(url, line, n) {
    const f = frames.find(f => f.url === url);
    const s = n !== undefined ? sources.find(s => s.n === n) : sources.find(s => s.url === url);
    if (f && n === undefined) return open("html" + f.page, url, () => ask({ c: "html", page: f.page }), line);
    if (s) return open("js" + s.n, url, () => ask({ c: "source", source: s.n }).catch(e => js({ op: "text", url }).then(t => { if (t === null) throw e; return t; })), line);
    show("sources");
    const r = [...requests.values()].find(r => r.url === url);
    if (r) return open("net" + r.n, url, async () => (await ask({ c: "body", request: r.n }))?.text ?? "(not kept)", line);
    open("gone", url, async () => "(this file is not known: load the page again with the tools open)");
}

const WORDS = /(\/\/.*$|\/\*.*?(?:\*\/|$)|<!--.*?(?:-->|$))|("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`?)|\b(async|await|break|case|catch|class|const|continue|debugger|default|delete|do|else|export|extends|false|finally|for|from|function|if|import|in|instanceof|let|new|null|of|return|static|super|switch|this|throw|true|try|typeof|undefined|var|void|while|yield)\b|\b(\d[\w.]*)\b/g;
function coloured(t, comment) {
    const f = document.createDocumentFragment();
    let at = 0;
    if (comment) {
        const e = t.search(/\*\/|-->/);
        at = e < 0 ? t.length : e + (t[e] === "*" ? 2 : 3);
        f.append(el("span", "cc", t.slice(0, at)));
    }
    WORDS.lastIndex = at;
    for (let m; (m = WORDS.exec(t));) {
        // (The // of an address is no comment.)
        if (m[1]?.startsWith("//") && t[m.index - 1] === ":") { WORDS.lastIndex = m.index + 2; continue; }
        f.append(t.slice(at, m.index), el("span", m[1] ? "cc" : m[2] ? "cs" : m[3] ? "ck" : "cn", m[0]));
        at = m.index + m[0].length;
    }
    f.append(t.slice(at));
    return f;
}
// Only the lines in sight exist.
function drawCode() {
    const box = $("code");
    if (!file) return empty(box, el("div", "none", "Choose a file. Click a line's number to stop there (with Ctrl: only if a condition holds)."));
    const first = Math.max(0, Math.floor(box.scrollTop / 16) - 10), last = Math.min(file.rows.length, first + Math.ceil(box.clientHeight / 16) + 20);
    const tall = el("div");
    tall.style.cssText = `height:${file.rows.length * 16}px;width:${Math.min(12000, (file.wide ??= file.rows.reduce((a, r) => Math.max(a, r.text.length), 0)) * 7.3 + 90)}px`;
    const marks = points.get(file.url), out = [tall];
    const now = stopped && stopped.frames[frameAt]?.url === file.url ? stopped.frames[frameAt].line : 0;
    for (let i = first; i < last; i++) {
        const r = file.rows[i];
        const g = el("span", "g" + (r.line && marks?.has(r.line) ? " bp" : ""), r.line ? String(r.line) : "");
        g.title = marks?.get(r.line) || "";
        g.onclick = e => point(file.url, r.real, e.ctrlKey);
        const d = el("div", "ln" + (now === r.real ? " now" : file.mark === r.real || file.hits?.[file.hit] === i ? " found" : ""), g, coloured(r.text, file.comment.has(r.real) && r.line));
        d.style.top = i * 16 + "px";
        out.push(d);
    }
    const top = box.scrollTop, left = box.scrollLeft;
    empty(box, ...out);
    box.scrollTop = top;
    box.scrollLeft = left;
}
$("code").onscroll = () => later(drawCode, 16);
addEventListener("resize", () => { if (view === "sources") later(drawCode, 50); });

$("sfind").onkeydown = e => {
    if (e.key !== "Enter" || !file) return;
    const t = $("sfind").value.toLowerCase();
    if (!t) return;
    if (file.find !== t) { file.find = t; file.hits = []; file.hit = -1; file.rows.forEach((r, i) => { if (r.text.toLowerCase().includes(t)) file.hits.push(i); }); }
    const n = file.hits.length;
    if (!n) { $("scount").textContent = "not found"; return; }
    file.hit = (file.hit + (e.shiftKey ? n - 1 : 1) + n) % n;
    $("scount").textContent = `${file.hit + 1} of ${n}`;
    file.mark = 0;
    $("code").scrollTop = Math.max(0, file.hits[file.hit] * 16 - $("code").clientHeight / 3);
    drawCode();
};
$("sline").onkeydown = e => {
    if (e.key !== "Enter" || !file) return;
    file.mark = +$("sline").value;
    $("code").scrollTop = Math.max(0, file.rows.findIndex(r => r.real === file.mark) * 16 - $("code").clientHeight / 3);
    drawCode();
};

async function point(url, line, withCondition) {
    if (!url || !page) return;
    let m = points.get(url);
    if (!m) points.set(url, m = new Map);
    if (m.has(line) && !withCondition) {
        m.delete(line);
        if (!m.size) points.delete(url);
        js({ op: "breakpoint", url, line, off: true }).catch(noted);
    } else {
        let condition = "";
        if (withCondition) {
            condition = prompt(`Stop at line ${line} only if this is true:`, m.get(line) ?? "");
            if (condition === null) return;
            if (m.has(line)) await js({ op: "breakpoint", url, line, off: true });
        }
        m.set(line, condition);
        js({ op: "breakpoint", url, line, condition }).then(ok => { if (!ok) $("scount").textContent = "stops once this line's code is loaded (load the page again)"; }, noted);
    }
    drawCode();
    drawPoints();
}
function drawPoints() {
    const out = [];
    for (const [url, m] of points) for (const [line, c] of m) {
        const d = el("div", "it", `${fileOf(url)}:${line} `, c ? el("small", "", "if " + c) : "");
        d.onclick = () => openSource(url, line);
        out.push(d);
    }
    empty($("bps"), ...(out.length ? out : [el("div", "none", "Click a line's number")]));
}
$("onerror").onchange = e => js({ op: "errors", on: e.target.checked }).catch(noted);

const WHY = { breakpoint: "Stopped at a breakpoint", debugger: "Stopped at a debugger statement", exception: "Stopped: exception ", step: "Stopped after a step", interrupted: "Stopped" };
function pausedAt(m) {
    stopped = m;
    frameAt = 0;
    const s = $("stopped");
    s.style.display = "block";
    empty(s, WHY[m.why] ?? m.why, m.value ? value(m.value) : null);
    $("go").textContent = "Resume";
    buttons();
    if (m.page !== page) choose(m.page);
    frame(0);
}
function unpause() {
    stopped = null;
    $("stopped").style.display = "none";
    $("go").textContent = "Pause";
    $("scount").textContent = "";
    empty($("stack"), el("div", "none", "Not stopped"));
    empty($("scopes"));
    buttons();
    if (view === "sources") drawCode();
}
const buttons = () => { for (const b of ["over", "in", "out"]) $(b).disabled = !stopped; };
async function frame(n) {
    frameAt = n;
    const f = stopped.frames[n];
    empty($("stack"), ...stopped.frames.map((f, i) => {
        const d = el("div", "it" + (i === n ? " on" : ""), f.name + " ", el("small", "", `${fileOf(f.url)}:${f.line}`));
        d.onclick = () => frame(i);
        return d;
    }));
    openSource(f.url, f.line);
    try {
        const scopes = await js({ op: "scopes", frame: n });
        empty($("scopes"), ...scopes.map(s => el("div", "it", el("small", "", s.name), ...s.rows.map(member))));
    } catch (e) { empty($("scopes"), el("div", "none", e.message)); }
}
const go = how => ask({ c: "resume", how }).catch(() => { });
$("go").onclick = () => stopped ? go() : js({ op: "pause" }).then(() => { $("scount").textContent = "stops at the next script"; }, noted);
$("over").onclick = () => go("next");
$("in").onclick = () => go("step");
$("out").onclick = () => go("finish");
document.addEventListener("keydown", e => {
    if (!stopped) {
        if (e.key === "F11") { e.preventDefault(); say({ a: "full" }); }
        return;
    }
    if (e.key === "F8") go();
    else if (e.key === "F10") go("next");
    else if (e.key === "F11") go(e.shiftKey ? "finish" : "step");
    else return;
    e.preventDefault();
});

// ---- Network ----

const requests = new Map;
let request = null, kind = "all", part = "heads";
const KINDS = { all: "All", doc: "Documents", js: "Scripts", css: "Styles", img: "Images", font: "Fonts", xhr: "XHR", other: "Other" };
const sortOf = r => {
    const k = r.kind ?? "", t = r.type ?? "";
    return /^(document|iframe|frame)$/.test(k) ? "doc" : /script|worker/.test(k) ? "js" : /style/.test(k) ? "css" : /image/.test(k) ? "img" : /font/.test(k) ? "font" : k === "xhr" ? "xhr"
        : /image\//.test(t) ? "img" : /font/.test(t) ? "font" : /javascript/.test(t) ? "js" : /css/.test(t) ? "css" : k === "none" || k === "" ? "xhr" : "other";
};
for (const k in KINDS) {
    const b = el("button", k === "all" ? "on" : "", KINDS[k]);
    b.onclick = () => { kind = k; for (const x of all("#kinds button")) x.classList.toggle("on", x === b); drawRequests(); };
    $("kinds").append(b, " ");
}
const bytes = n => n === undefined || n === null ? "" : n < 1000 ? n + " B" : n < 1e6 ? (n / 1e3).toFixed(1) + " kB" : (n / 1e6).toFixed(2) + " MB";
const time = t => t === undefined || t === null ? "" : t < 1000 ? Math.round(t) + " ms" : (t / 1000).toFixed(2) + " s";

$("nfilter").oninput = () => drawRequests();
$("nclear").onclick = () => { ask({ c: "clear", what: "net" }); requests.clear(); request = null; $("detail").style.display = "none"; drawRequests(); };
function drawRequests() {
    if (view !== "network") return;
    $("network").classList.toggle("slim", $("detail").style.display !== "none");
    const t = $("nfilter").value.toLowerCase(), list = [...requests.values()];
    const start = Math.min(...list.map(r => r.start)), end = Math.max(...list.map(r => r.start + (r.time ?? r.wait ?? 0)), start + 1);
    const out = [];
    let size = 0;
    for (const r of list) {
        size += r.size ?? 0;
        if (kind !== "all" && sortOf(r) !== kind || t && !r.url.toLowerCase().includes(t)) continue;
        let u = null;
        try { u = new URL(r.url); } catch (e) { }
        const bar = el("div", "wf"), scale = 100 / (end - start);
        const wait = el("i"), got = el("i");
        wait.style.cssText = `left:${(r.start - start) * scale}%;width:${(r.wait ?? 0) * scale}%`;
        got.style.cssText = `left:${(r.start - start + (r.wait ?? 0)) * scale}%;width:${Math.max(0, (r.time ?? 0) - (r.wait ?? 0)) * scale}%`;
        bar.append(wait, got);
        const tr = el("tr", (r.n === request ? "on" : "") + (r.status >= 400 || r.status === 0 ? " bad" : ""), ...[r.status === undefined ? "…" : r.status || "failed", r.method, (u ? u.pathname.split("/").pop() || "/" : cut(r.url, 60)) + (u?.search ?? ""), u?.host ?? "", (r.type ?? "").split(";")[0].replace(/^(application|text)\//, "").replace("javascript", "js") || r.kind, r.cached ? "cached" : bytes(r.size), time(r.time ?? r.wait)].map(x => el("td", "", String(x))), el("td", "", bar));
        tr.children[2].title = cut(r.url, 1000);
        tr.onclick = () => { request = r.n; $("detail").style.display = ""; drawRequests(); drawDetail(); };
        out.push(tr);
    }
    empty($("reqs"), ...out);
    $("facts").textContent = list.length ? `${list.length} requests, ${bytes(size)}, ${time(end - start)}` : "Nothing yet: load the page again to see its requests.";
    if (list.length && page) js({ op: "timing" }).then(t => { if (t.load > 0) $("facts").textContent += `; document ready after ${time(t.dom)}, loaded after ${time(t.load)}`; }, () => { });
}
for (const b of all("button[data-d]")) b.onclick = () => { part = b.dataset.d; drawDetail(); };
$("dclose").onclick = () => { request = null; $("detail").style.display = "none"; drawRequests(); };
$("ntab").onclick = () => { const r = requests.get(request); if (r) say({ a: "tab", url: r.url }); };
$("curl").onclick = () => {
    const r = requests.get(request), q = s => "'" + s.replaceAll("'", "'\\''") + "'";
    if (r) say({ a: "copy", text: ["curl " + q(r.url), ...(r.method !== "GET" ? ["-X " + r.method] : []), ...r.sent.map(h => "-H " + q(h.join(": "))), ...(r.posted ? ["--data-raw " + q(r.posted)] : [])].join(" ") });
};
const table = l => (l ?? []).map(([k, v]) => el("div", "", el("b", "", k + ": "), v));
const pretty = t => { try { return /^\s*[[{]/.test(t) && t.length < 2e6 ? JSON.stringify(JSON.parse(t), null, 2) : t; } catch (e) { return t; } };
const plain = t => { const p = el("div", "heads scroll", cut(t, 300000)); p.style.whiteSpace = "pre-wrap"; return p; };
async function drawDetail() {
    for (const b of all("button[data-d]")) b.classList.toggle("on", b.dataset.d === part);
    const r = requests.get(request), box = $("dbody");
    if (!r) return empty(box);
    if (part === "heads") return empty(box, el("div", "heads scroll", el("div", "", `${r.method} ${r.url}`), el("div", "", `Status: ${r.status ?? "…"} ${r.text ?? ""}`), el("h4", "", "Received"), ...table(r.got), el("h4", "", "Sent"), ...table(r.sent)));
    if (part === "posted") return empty(box, plain(r.posted ? pretty(r.posted) : "(nothing was sent with it)"));
    if (part === "security") {
        const s = r.security;
        return empty(box, el("div", "heads scroll", ...(s ? table([["Connection", s.state], ["Protocol", s.protocol ?? "?"], ["Cipher", s.cipher ?? "?"], ["Application protocol", s.alpn ?? "http/1.1"], ["Strict transport security", s.hsts ? "yes" : "no"], ["Certificates sent", String(s.certificates)]]) : [r.url.startsWith("https:") ? "(not known: the connection was there already)" : "Not encrypted."])));
    }
    let b = null;
    try { b = await ask({ c: "body", request: r.n }); } catch (e) { return empty(box, plain("(" + e.message + ")")); }
    if (request !== r.n || part !== "body") return;
    if (!b) return empty(box, plain("(not kept: it was empty, or came while the tools were closed)"));
    const note = r.cut ? el("div", "none", `Only the first ${bytes(1 << 20)} of ${bytes(r.size)} are kept.`) : null;
    if (/^image\//.test(r.type ?? "") && !r.cut) {
        const i = el("img");
        i.style.cssText = "max-width:100%;background:repeating-conic-gradient(#ddd 0 25%,#fff 0 50%) 0/16px 16px";
        const t = el("div", "none");
        i.onload = () => { t.textContent = `${i.naturalWidth} × ${i.naturalHeight}`; };
        const data = b.base64 ?? btoa(unescape(encodeURIComponent(b.text)));
        i.src = `data:${r.type.split(";")[0]};base64,${data}`;
        return empty(box, el("div", "scroll", i, t));
    }
    empty(box, note, plain(b.text !== undefined ? pretty(b.text) : `(${bytes(r.size)} that are no text)`));
}

// ---- Storage ----

let which = "cookies", kept = null;
for (const b of all("button[data-w]")) b.onclick = () => { which = b.dataset.w; kept = null; drawStorage(); };
$("stre").onclick = () => drawStorage();
$("stfilter").oninput = () => drawStorage();
async function drawStorage(list) {
    for (const b of all("button[data-w]")) b.classList.toggle("on", b.dataset.w === which);
    const cookies = which === "cookies", url = frames.find(f => f.page === page)?.url ?? "";
    let l = [];
    try { l = list ?? (cookies ? await ask({ a: "cookies", url }) : await js({ op: "storage", which })); } catch (e) { return empty($("stbody"), el("div", "none", e.message)); }
    const t = $("stfilter").value.toLowerCase();
    const heads = cookies ? ["Name", "Value", "Domain", "Path", "Ends", "Marks"] : ["Key", "Value"];
    const rows = l.filter(r => !t || (r[0] + r[1]).toLowerCase().includes(t)).map(r => {
        const tr = el("tr", kept?.[0] === r[0] ? "on" : "", ...r.map(c => { const d = el("td", "", cut(c, 500)); d.title = cut(c, 2000); return d; }));
        tr.onclick = () => { kept = r; for (const x of all("#stbody tr")) x.classList.toggle("on", x === tr); };
        tr.children[1].ondblclick = () => {
            const s = el("span");
            empty(tr.children[1], s);
            editor(s, r[1], v => v === null ? drawStorage() : change("set", r, v));
        };
        return tr;
    });
    const table = el("table", "", el("thead", "", el("tr", "", ...heads.map(h => el("th", "", h)))), el("tbody", "", ...rows));
    empty($("stbody"), table, rows.length ? null : el("div", "none", "Nothing is kept here for this page."));
}
async function change(act, r, value) {
    try {
        if (which === "cookies") await ask({ a: "cookies", url: frames.find(f => f.page === page)?.url ?? "", act, name: r?.[0], domain: r?.[2], path: r?.[3], value });
        else await js({ op: "storage", which, act, key: r?.[0], value });
    } catch (e) { alert(e.message); }
    kept = act === "set" ? r : null;
    drawStorage();
}
$("stdel").onclick = () => kept && change("remove", kept);
$("stall").onclick = () => confirm("Delete everything in this list?") && change("clear");
$("stadd").onclick = () => {
    const name = prompt(which === "cookies" ? "Name of the cookie:" : "Key:", "");
    if (name) change("set", [name], prompt("Value:", "") ?? "");
};

unpause();
drawPoints();
say({ a: "ready" });
