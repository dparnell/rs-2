// WebRS2's DOM for scripts, written over native primitives (__dom_*:
// node ids of the page's document; __timer_*, __xhr_*: the host). What a
// page's scripts can use: document.getElementById/querySelector(All)/
// getElementsBy*, createElement/createTextNode, element.textContent/
// innerHTML/innerText, attributes, id/className/classList/dataset, style.*,
// appendChild/removeChild/insertBefore/remove, the tree's links,
// document.title/write/cookie, form controls' value/checked, events
// (addEventListener with capture and bubbling, on* attributes and
// properties, Event/CustomEvent, dispatchEvent, element.click()),
// setTimeout/setInterval/requestAnimationFrame, XMLHttpRequest and fetch()
// (over the browser's HTTP), URL/URLSearchParams, console, location (setting
// it navigates), history, navigator, localStorage.
(function (g) {
  var cache = new Map();
  function wrap(id) {
    if (id === null || id === undefined || id < 0) return null;
    var w = cache.get(id);
    if (w) return w;
    var t = __dom_type(id);
    w = Object.create(t === 1 ? ElementProto : t === 9 ? DocumentProto : NodeProto);
    Object.defineProperty(w, "__id", { value: id });
    cache.set(id, w);
    return w;
  }
  function ids(list) { return list.map(wrap); }
  function camelToKebab(k) { return k.replace(/[A-Z]/g, function (c) { return "-" + c.toLowerCase(); }); }
  function parseStyle(s) {
    var m = {};
    (s || "").split(";").forEach(function (d) {
      var i = d.indexOf(":");
      if (i > 0) m[d.slice(0, i).trim().toLowerCase()] = d.slice(i + 1).trim();
    });
    return m;
  }
  function writeStyle(el, m) {
    var s = Object.keys(m).filter(function (k) { return m[k] !== ""; }).map(function (k) { return k + ": " + m[k]; }).join("; ");
    __dom_set_attr(el.__id, "style", s);
  }
  var listeners = new Map();
  var handlerProps = new Map();
  var compiled = new Map();

  var NodeProto = {
    get nodeType() { return __dom_type(this.__id); },
    get parentNode() { return wrap(__dom_parent(this.__id)); },
    get parentElement() { var p = wrap(__dom_parent(this.__id)); return p && p.nodeType === 1 ? p : null; },
    get childNodes() { return ids(__dom_children(this.__id, false)); },
    get firstChild() { var c = __dom_children(this.__id, false); return c.length ? wrap(c[0]) : null; },
    get lastChild() { var c = __dom_children(this.__id, false); return c.length ? wrap(c[c.length - 1]) : null; },
    get nextSibling() { return wrap(__dom_sibling(this.__id, 1, false)); },
    get previousSibling() { return wrap(__dom_sibling(this.__id, -1, false)); },
    get textContent() { return __dom_text(this.__id); },
    set textContent(v) { __dom_set_text(this.__id, String(v)); },
    get nodeValue() { return this.nodeType === 3 ? __dom_text(this.__id) : null; },
    set nodeValue(v) { if (this.nodeType === 3) __dom_set_text(this.__id, String(v)); },
    get data() { return this.nodeValue; },
    set data(v) { this.nodeValue = v; },
    appendChild: function (c) { __dom_insert(this.__id, c.__id, -1); return c; },
    append: function () { for (var i = 0; i < arguments.length; i++) { var a = arguments[i]; this.appendChild(typeof a === "string" ? document.createTextNode(a) : a); } },
    prepend: function () { for (var i = arguments.length - 1; i >= 0; i--) { var a = arguments[i]; var n = typeof a === "string" ? document.createTextNode(a) : a; this.insertBefore(n, this.firstChild); } },
    insertBefore: function (c, ref) { __dom_insert(this.__id, c.__id, ref ? ref.__id : -1); return c; },
    removeChild: function (c) { __dom_remove(c.__id); return c; },
    replaceChild: function (n, old) { this.insertBefore(n, old); __dom_remove(old.__id); return old; },
    remove: function () { __dom_remove(this.__id); },
    contains: function (n) { while (n) { if (n === this) return true; n = n.parentNode; } return false; },
    hasChildNodes: function () { return __dom_children(this.__id, false).length > 0; },
    addEventListener: function (type, fn, opts) { addL(this, type, fn, opts); },
    removeEventListener: function (type, fn, opts) { removeL(this, type, fn, opts); },
    dispatchEvent: function (ev) { return dispatch(this, ev); },
    cloneNode: function () { return wrap(__dom_clone(this.__id)); },
  };

  var ElementProto = Object.create(NodeProto);
  Object.assign(ElementProto, {
    getAttribute: function (n) { return __dom_attr(this.__id, String(n)); },
    setAttribute: function (n, v) { __dom_set_attr(this.__id, String(n), String(v)); },
    removeAttribute: function (n) { __dom_remove_attr(this.__id, String(n)); },
    hasAttribute: function (n) { return __dom_attr(this.__id, String(n)) !== null; },
    querySelector: function (s) { var r = __dom_query(this.__id, String(s), false); return r.length ? wrap(r[0]) : null; },
    querySelectorAll: function (s) { return ids(__dom_query(this.__id, String(s), true)); },
    getElementsByTagName: function (t) { return ids(__dom_query(this.__id, String(t), true)); },
    getElementsByClassName: function (c) { return ids(__dom_query(this.__id, "." + String(c).trim().split(/\s+/).join("."), true)); },
    matches: function (s) { return __dom_matches(this.__id, String(s)); },
    closest: function (s) { var n = this; while (n && n.nodeType === 1) { if (n.matches(s)) return n; n = n.parentNode; } return null; },
    focus: function () { var f = __focused(); if (f === this.__id) return; if (f >= 0) dispatch(wrap(f), mkEvent("blur", {})); __set_focus(this.__id); dispatch(this, mkEvent("focus", {})); },
    blur: function () { if (__focused() === this.__id) { __set_focus(-1); dispatch(this, mkEvent("blur", {})); } },
    click: function () { activate(this, mkEvent("click", { bubbles: true, cancelable: true })); },
    submit: function () { if (this.localName === "form") __submit(this.__id); },
    requestSubmit: function () { if (this.localName === "form" && dispatch(this, mkEvent("submit", { bubbles: true, cancelable: true }))) __submit(this.__id); },
    reset: function () {},
    select: function () {}, setSelectionRange: function () {}, scrollIntoView: function () {}, scrollTo: function () {}, scrollBy: function () {},
    getClientRects: function () { return []; },
    attachShadow: function () { return this; },
    toggleAttribute: function (n, f) { var has = this.hasAttribute(n); var want = f === undefined ? !has : !!f; if (want) this.setAttribute(n, ""); else this.removeAttribute(n); return want; },
    getAttributeNames: function () { return []; },
    getBoundingClientRect: function () { return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; },
    insertAdjacentHTML: function (pos, html) { __dom_insert_html(this.__id, String(pos).toLowerCase(), String(html)); },
  });
  Object.defineProperties(ElementProto, {
    tagName: { get: function () { return __dom_tag(this.__id).toUpperCase(); } },
    nodeName: { get: function () { return __dom_tag(this.__id).toUpperCase(); } },
    localName: { get: function () { return __dom_tag(this.__id); } },
    id: { get: function () { return this.getAttribute("id") || ""; }, set: function (v) { this.setAttribute("id", v); } },
    className: { get: function () { return this.getAttribute("class") || ""; }, set: function (v) { this.setAttribute("class", v); } },
    href: { get: function () { var h = this.getAttribute("href"); return h === null ? "" : __resolve(h); }, set: function (v) { this.setAttribute("href", v); } },
    src: { get: function () { var h = this.getAttribute("src"); return h === null ? "" : __resolve(h); }, set: function (v) { this.setAttribute("src", v); } },
    value: { get: function () { var t = this.localName; return t === "input" || t === "textarea" || t === "select" ? __dom_value(this.__id) : this.getAttribute("value") || ""; },
             set: function (v) { var t = this.localName; if (t === "input" || t === "textarea" || t === "select") __dom_set_value(this.__id, String(v)); else this.setAttribute("value", v); } },
    defaultValue: { get: function () { return this.getAttribute("value") || ""; }, set: function (v) { this.setAttribute("value", v); } },
    checked: { get: function () { return __dom_checked(this.__id); }, set: function (v) { __dom_set_checked(this.__id, !!v); } },
    defaultChecked: { get: function () { return this.hasAttribute("checked"); } },
    disabled: { get: function () { return this.hasAttribute("disabled"); }, set: function (v) { if (v) this.setAttribute("disabled", ""); else this.removeAttribute("disabled"); } },
    name: { get: function () { return this.getAttribute("name") || ""; }, set: function (v) { this.setAttribute("name", v); } },
    type: { get: function () { var t = this.getAttribute("type"); return t ? t.toLowerCase() : this.localName === "input" ? "text" : this.localName === "button" ? "submit" : ""; }, set: function (v) { this.setAttribute("type", v); } },
    placeholder: { get: function () { return this.getAttribute("placeholder") || ""; }, set: function (v) { this.setAttribute("placeholder", v); } },
    title: { get: function () { return this.getAttribute("title") || ""; }, set: function (v) { this.setAttribute("title", v); } },
    alt: { get: function () { return this.getAttribute("alt") || ""; }, set: function (v) { this.setAttribute("alt", v); } },
    action: { get: function () { var h = this.getAttribute("action"); return __resolve(h === null ? "" : h); }, set: function (v) { this.setAttribute("action", v); } },
    method: { get: function () { return (this.getAttribute("method") || "get").toLowerCase(); }, set: function (v) { this.setAttribute("method", v); } },
    form: { get: function () { return this.closest("form"); } },
    elements: { get: function () { return this.querySelectorAll("input,select,textarea,button"); } },
    options: { get: function () { return this.querySelectorAll("option"); } },
    selectedIndex: { get: function () { var o = this.querySelectorAll("option"), v = this.value; for (var i = 0; i < o.length; i++) if ((o[i].getAttribute("value") !== null ? o[i].getAttribute("value") : o[i].textContent.trim()) === v) return i; return -1; },
                     set: function (i) { var o = this.querySelectorAll("option")[i]; if (o) this.value = o.getAttribute("value") !== null ? o.getAttribute("value") : o.textContent.trim(); } },
    selected: { get: function () { var s = this.closest("select"); return s ? s.value === this.value : this.hasAttribute("selected"); } },
    text: { get: function () { return this.textContent; }, set: function (v) { this.textContent = v; } },
    tabIndex: { get: function () { return +(this.getAttribute("tabindex") || 0); }, set: function (v) { this.setAttribute("tabindex", v); } },
    offsetWidth: { get: function () { return 0; } }, offsetHeight: { get: function () { return 0; } },
    offsetTop: { get: function () { return 0; } }, offsetLeft: { get: function () { return 0; } }, offsetParent: { get: function () { return null; } },
    clientWidth: { get: function () { return 0; } }, clientHeight: { get: function () { return 0; } },
    scrollTop: { get: function () { return 0; }, set: function () {} }, scrollLeft: { get: function () { return 0; }, set: function () {} },
    scrollWidth: { get: function () { return 0; } }, scrollHeight: { get: function () { return 0; } },
    hidden: { get: function () { return this.hasAttribute("hidden"); }, set: function (v) { if (v) this.setAttribute("hidden", ""); else this.removeAttribute("hidden"); } },
    children: { get: function () { return ids(__dom_children(this.__id, true)); } },
    childElementCount: { get: function () { return __dom_children(this.__id, true).length; } },
    firstElementChild: { get: function () { var c = __dom_children(this.__id, true); return c.length ? wrap(c[0]) : null; } },
    lastElementChild: { get: function () { var c = __dom_children(this.__id, true); return c.length ? wrap(c[c.length - 1]) : null; } },
    nextElementSibling: { get: function () { return wrap(__dom_sibling(this.__id, 1, true)); } },
    previousElementSibling: { get: function () { return wrap(__dom_sibling(this.__id, -1, true)); } },
    innerHTML: { get: function () { return __dom_html(this.__id, false); }, set: function (v) { __dom_set_html(this.__id, String(v)); } },
    outerHTML: { get: function () { return __dom_html(this.__id, true); } },
    innerText: { get: function () { return this.textContent; }, set: function (v) { this.textContent = v; } },
    dataset: { get: function () { var el = this; return new Proxy({}, {
      get: function (t, k) { return el.getAttribute("data-" + camelToKebab(String(k))) || undefined; },
      set: function (t, k, v) { el.setAttribute("data-" + camelToKebab(String(k)), v); return true; } }); } },
    classList: { get: function () {
      var el = this;
      function list() { return (el.getAttribute("class") || "").split(/\s+/).filter(function (x) { return x; }); }
      return {
        contains: function (c) { return list().indexOf(c) >= 0; },
        add: function () { var l = list(); for (var i = 0; i < arguments.length; i++) if (l.indexOf(arguments[i]) < 0) l.push(arguments[i]); el.setAttribute("class", l.join(" ")); },
        remove: function () { var a = Array.prototype.slice.call(arguments); el.setAttribute("class", list().filter(function (x) { return a.indexOf(x) < 0; }).join(" ")); },
        toggle: function (c, force) { var has = this.contains(c); var want = force === undefined ? !has : !!force; if (want && !has) this.add(c); if (!want && has) this.remove(c); return want; },
        get length() { return list().length; },
        item: function (i) { return list()[i] || null; },
      };
    } },
    style: { get: function () {
      var el = this;
      return new Proxy({}, {
        get: function (t, k) {
          if (k === "setProperty") return function (n, v) { var m = parseStyle(el.getAttribute("style")); m[String(n)] = String(v); writeStyle(el, m); };
          if (k === "removeProperty") return function (n) { var m = parseStyle(el.getAttribute("style")); delete m[String(n)]; writeStyle(el, m); };
          if (k === "cssText") return el.getAttribute("style") || "";
          return parseStyle(el.getAttribute("style"))[camelToKebab(String(k))] || "";
        },
        set: function (t, k, v) {
          if (k === "cssText") { el.setAttribute("style", String(v)); return true; }
          var m = parseStyle(el.getAttribute("style")); m[camelToKebab(String(k))] = String(v); writeStyle(el, m); return true;
        },
      });
    } },
  });

  var DocumentProto = Object.create(ElementProto);
  Object.defineProperties(DocumentProto, {
    documentElement: { get: function () { var c = __dom_children(0, true); return c.length ? wrap(c[0]) : null; } },
    body: { get: function () { var r = __dom_query(0, "body", false); return r.length ? wrap(r[0]) : null; } },
    head: { get: function () { var r = __dom_query(0, "head", false); return r.length ? wrap(r[0]) : null; } },
    title: { get: function () { var r = __dom_query(0, "title", false); return r.length ? __dom_text(r[0]).trim() : ""; },
             set: function (v) {
               var r = __dom_query(0, "title", false), t;
               if (r.length) t = r[0];
               else { var h = __dom_query(0, "head", false); if (!h.length) return; t = __dom_create("title"); __dom_insert(h[0], t, -1); }
               __dom_set_text(t, String(v));
             } },
    readyState: { get: function () { return __ready_state(); } },
    cookie: { get: function () { return __cookie(); }, set: function (v) { __set_cookie(String(v)); } },
    activeElement: { get: function () { var f = __focused(); return f >= 0 ? wrap(f) : this.body; } },
    currentScript: { get: function () { return typeof __current_script === "number" && __current_script >= 0 ? wrap(__current_script) : null; } },
    forms: { get: function () { return ids(__dom_query(0, "form", true)); } },
    images: { get: function () { return ids(__dom_query(0, "img", true)); } },
    links: { get: function () { return ids(__dom_query(0, "a[href]", true)); } },
    scripts: { get: function () { return ids(__dom_query(0, "script", true)); } },
    visibilityState: { get: function () { return "visible"; } },
    hidden: { get: function () { return false; } },
    URL: { get: function () { return g.location.href; } },
    referrer: { get: function () { return ""; } },
    location: { get: function () { return g.location; } },
    defaultView: { get: function () { return g; } },
  });
  Object.assign(DocumentProto, {
    getElementById: function (id) { var r = __dom_by_id(String(id)); return r < 0 ? null : wrap(r); },
    createElement: function (t) { return wrap(__dom_create(String(t).toLowerCase())); },
    createElementNS: function (ns, t) { return wrap(__dom_create(String(t).toLowerCase())); },
    createTextNode: function (s) { return wrap(__dom_create_text(String(s))); },
    createDocumentFragment: function () { return wrap(__dom_create("div")); },
    createComment: function () { return wrap(__dom_create_text("")); },
    write: function () { __dom_write(Array.prototype.join.call(arguments, "")); },
    createEvent: function () { var e = new Event(""); e.initEvent = function (t, b, c) { this.type = String(t); this.bubbles = !!b; this.cancelable = !!c; }; e.initCustomEvent = function (t, b, c, d) { this.initEvent(t, b, c); this.detail = d; }; return e; },
    hasFocus: function () { return true; },
    elementFromPoint: function () { return null; },
    getElementsByName: function (n) { return ids(__dom_query(0, "[name=\"" + String(n).replace(/"/g, "\\\"") + "\"]", true)); },
    writeln: function () { __dom_write(Array.prototype.join.call(arguments, "") + "\n"); },
  });

  // on* properties and attributes.
  var EVENT_NAMES = ["click", "dblclick", "mousedown", "mouseup", "mouseover", "mouseout", "mousemove", "mouseenter", "mouseleave", "contextmenu",
    "keydown", "keyup", "keypress", "input", "change", "submit", "reset", "focus", "blur", "load", "error", "scroll", "resize", "select", "wheel"];
  EVENT_NAMES.forEach(function (t) {
    Object.defineProperty(ElementProto, "on" + t, {
      get: function () { var m = handlerProps.get(this.__id); return m && m[t] || null; },
      set: function (fn) { var m = handlerProps.get(this.__id); if (!m) { m = {}; handlerProps.set(this.__id, m); } m[t] = typeof fn === "function" ? fn : null; },
    });
  });
  function keyOf(t) { return t === g ? -2 : t.__id; }
  function addL(t, type, fn, opts) {
    if (!fn) return;
    var capture = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
    var once = !!(opts && typeof opts === "object" && opts.once);
    var k = keyOf(t), m = listeners.get(k);
    if (!m) { m = {}; listeners.set(k, m); }
    var l = m[type] || (m[type] = []);
    for (var i = 0; i < l.length; i++) if (l[i].fn === fn && l[i].capture === capture) return;
    l.push({ fn: fn, capture: capture, once: once });
  }
  function removeL(t, type, fn, opts) {
    var capture = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
    var m = listeners.get(keyOf(t)), l = m && m[type];
    if (!l) return;
    for (var i = 0; i < l.length; i++) if (l[i].fn === fn && l[i].capture === capture) { l.splice(i, 1); return; }
  }
  function report(where, e) { __log("error in " + where + " handler: " + (e && e.stack ? e + "" : e)); if (typeof g.onerror === "function") { try { g.onerror(String(e), "", 0, 0, e); } catch (x) {} } }
  function Event(type, init) {
    init = init || {};
    this.type = String(type); this.bubbles = !!init.bubbles; this.cancelable = !!init.cancelable; this.composed = !!init.composed;
    this.defaultPrevented = false; this.target = null; this.currentTarget = null; this.eventPhase = 0;
    this.timeStamp = __now_ms(); this.isTrusted = false; this._stop = false; this._stopNow = false;
  }
  Event.prototype.preventDefault = function () { if (this.cancelable) this.defaultPrevented = true; };
  Event.prototype.stopPropagation = function () { this._stop = true; };
  Event.prototype.stopImmediatePropagation = function () { this._stop = true; this._stopNow = true; };
  Event.prototype.composedPath = function () { var p = []; for (var n = this.target; n; n = n.parentNode) p.push(n); p.push(g); return p; };
  Object.defineProperty(Event.prototype, "returnValue", { get: function () { return !this.defaultPrevented; }, set: function (v) { if (!v) this.preventDefault(); } });
  Object.defineProperty(Event.prototype, "srcElement", { get: function () { return this.target; } });
  Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;
  function sub(name, fields) {
    var C = function (type, init) { Event.call(this, type, init); init = init || {}; var self = this; fields.forEach(function (f) { self[f[0]] = init[f[0]] !== undefined ? init[f[0]] : f[1]; }); };
    C.prototype = Object.create(Event.prototype); C.prototype.constructor = C;
    g[name] = C;
    return C;
  }
  var MOUSE = [["clientX", 0], ["clientY", 0], ["pageX", 0], ["pageY", 0], ["screenX", 0], ["screenY", 0], ["offsetX", 0], ["offsetY", 0], ["button", 0], ["buttons", 0],
    ["ctrlKey", false], ["altKey", false], ["shiftKey", false], ["metaKey", false], ["detail", 0], ["relatedTarget", null]];
  var KEY = [["key", ""], ["code", ""], ["keyCode", 0], ["which", 0], ["charCode", 0], ["ctrlKey", false], ["altKey", false], ["shiftKey", false], ["metaKey", false], ["repeat", false], ["location", 0], ["isComposing", false]];
  g.Event = Event;
  sub("CustomEvent", [["detail", null]]);
  sub("UIEvent", [["detail", 0], ["view", null]]);
  sub("MouseEvent", MOUSE);
  sub("PointerEvent", MOUSE.concat([["pointerId", 1], ["pointerType", "mouse"]]));
  sub("WheelEvent", MOUSE.concat([["deltaX", 0], ["deltaY", 0], ["deltaZ", 0], ["deltaMode", 0]]));
  sub("KeyboardEvent", KEY);
  sub("InputEvent", [["data", null], ["inputType", ""], ["isComposing", false]]);
  sub("FocusEvent", [["relatedTarget", null]]);
  sub("SubmitEvent", [["submitter", null]]);
  sub("ProgressEvent", [["loaded", 0], ["total", 0], ["lengthComputable", false]]);
  sub("ErrorEvent", [["message", ""], ["error", null]]);
  function mkEvent(type, init) {
    var C = /^(click|dblclick|mouse|contextmenu)/.test(type) ? g.MouseEvent : /^key/.test(type) ? g.KeyboardEvent : type === "input" ? g.InputEvent
      : type === "focus" || type === "blur" ? g.FocusEvent : type === "submit" ? g.SubmitEvent : Event;
    var e = new C(type, init);
    e.isTrusted = true;
    return e;
  }
  function handlerOf(node, type) {
    if (node === g) {
      if (typeof g["on" + type] === "function") return g["on" + type];
      // <body onload> and friends are the window's.
      if (type === "load" || type === "resize" || type === "scroll") { var b = g.document.body; if (b) return attrHandler(b, type); }
      return null;
    }
    var m = handlerProps.get(node.__id);
    if (m && m[type]) return m[type];
    if (node.nodeType !== 1) return null;
    return attrHandler(node, type);
  }
  function attrHandler(node, type) {
    var code = __dom_attr(node.__id, "on" + type);
    if (code === null) return null;
    var key = node.__id + " " + type, c = compiled.get(key);
    if (c && c[0] === code) return c[1];
    var fn = null;
    try { fn = new Function("event", code); } catch (e) { __log("error in on" + type + " attribute: " + e); }
    compiled.set(key, [code, fn]);
    return fn;
  }
  function invoke(node, ev, phase) {
    ev.currentTarget = node;
    var m = listeners.get(keyOf(node)), list = m && m[ev.type];
    if (list && list.length) {
      list = list.slice();
      for (var i = 0; i < list.length; i++) {
        var l = list[i];
        if (phase === 1 && !l.capture || phase === 3 && l.capture) continue;
        if (l.once) removeL(node, ev.type, l.fn, l.capture);
        try {
          if (typeof l.fn === "function") l.fn.call(node, ev);
          else if (l.fn && typeof l.fn.handleEvent === "function") l.fn.handleEvent(ev);
        } catch (e) { report(ev.type, e); }
        if (ev._stopNow) return;
      }
    }
    if (phase !== 1) {
      var h = handlerOf(node, ev.type);
      if (h) {
        var r;
        try { r = h.call(node, ev); } catch (e) { report("on" + ev.type, e); }
        if (r === false) ev.preventDefault();
      }
    }
  }
  // Fire an event; false if its default action was prevented.
  function dispatch(target, ev) {
    // window.event (Internet Explorer's) while the handlers run.
    var outer = g.event;
    g.event = ev;
    try { return dispatch1(target, ev); } finally { g.event = outer; }
  }
  function dispatch1(target, ev) {
    ev.target = target;
    var path = [];
    if (target !== g) {
      for (var n = target.parentNode; n; n = n.parentNode) path.push(n);
      if (ev.type !== "load") path.push(g);
    }
    ev.eventPhase = 1;
    for (var i = path.length - 1; i >= 0 && !ev._stop; i--) invoke(path[i], ev, 1);
    if (!ev._stop) { ev.eventPhase = 2; invoke(target, ev, 2); }
    if (ev.bubbles) {
      ev.eventPhase = 3;
      for (var j = 0; j < path.length && !ev._stop; j++) invoke(path[j], ev, 3);
    }
    ev.eventPhase = 0; ev.currentTarget = null;
    return !ev.defaultPrevented;
  }
  // element.click(): the event, then what a click does.
  function activate(el, ev) {
    var t = el.localName, ty = el.type;
    var toggled = t === "input" && (ty === "checkbox" || ty === "radio");
    var was = toggled && el.checked;
    if (toggled) el.checked = ty === "radio" ? true : !was;
    if (!dispatch(el, ev)) { if (toggled) el.checked = was; return; }
    if (toggled) { dispatch(el, mkEvent("input", { bubbles: true })); dispatch(el, mkEvent("change", { bubbles: true })); return; }
    var a = el.closest("a[href]");
    if (a) { var h = a.getAttribute("href"); if (h && !/^javascript:/i.test(h)) __navigate(h); return; }
    if ((t === "input" && (ty === "submit" || ty === "image")) || (t === "button" && ty === "submit")) {
      var f = el.closest("form");
      if (f && dispatch(f, mkEvent("submit", { bubbles: true, cancelable: true }))) __submit(f.__id);
    }
  }
  var BUBBLES = { click: 1, dblclick: 1, mousedown: 1, mouseup: 1, mousemove: 1, mouseover: 1, mouseout: 1, contextmenu: 1, keydown: 1, keyup: 1, keypress: 1,
    input: 1, change: 1, submit: 1, reset: 1, DOMContentLoaded: 1, select: 1, wheel: 1, focusin: 1, focusout: 1 };
  var CANCELABLE = { click: 1, dblclick: 1, mousedown: 1, mouseup: 1, contextmenu: 1, keydown: 1, keypress: 1, submit: 1, reset: 1, wheel: 1 };
  // From the browser: an event at node `id` (0 the document, -2 the
  // window). Returns true if the default action was prevented.
  g.__host_event = function (type, id, init) {
    var i = JSON.parse(init);
    i.bubbles = !!BUBBLES[type]; i.cancelable = !!CANCELABLE[type];
    if (type === "keypress") i.charCode = i.keyCode;
    i.which = i.keyCode || (i.button || 0) + 1;
    i.pageX = i.clientX; i.pageY = i.clientY;
    var target = id === -2 ? g : id < 0 ? g.document : wrap(id);
    if (!target) return false;
    if (type === "input") i.inputType = "insertText";
    var ev = mkEvent(type, i);
    var ok = dispatch(target, ev);
    if (type === "focus" || type === "blur") dispatch(target, mkEvent(type === "focus" ? "focusin" : "focusout", { bubbles: true }));
    return !ok;
  };

  g.document = wrap(0);
  g.window = g;
  g.self = g;
  g.top = g;
  g.parent = g;
  g.frames = g;
  g.globalThis = g;
  g.opener = null;
  g.closed = false;
  g.name = "";
  g.addEventListener = function (type, fn, opts) { addL(g, String(type), fn, opts); };
  g.removeEventListener = function (type, fn, opts) { removeL(g, String(type), fn, opts); };
  g.dispatchEvent = function (ev) { return dispatch(g, ev); };
  g.EventTarget = function () {};
  g.EventTarget.prototype = { addEventListener: function (t, f, o) { addL(this, t, f, o); }, removeEventListener: function (t, f, o) { removeL(this, t, f, o); } };

  var href = __location();
  function urlParts(h) { var p = __url_parse(h); return p ? JSON.parse(p) : null; }
  var loc = urlParts(href) || { href: href, protocol: "", host: "", hostname: "", port: "", pathname: "/", search: "", hash: "", origin: "" };
  g.location = {
    get href() { return loc.href; }, set href(v) { __navigate(String(v)); },
    get protocol() { return loc.protocol; }, get host() { return loc.host; }, get hostname() { return loc.hostname; },
    get port() { return loc.port; }, get pathname() { return loc.pathname; }, set pathname(v) { __navigate(String(v)); },
    get search() { return loc.search; }, set search(v) { v = String(v); __navigate((v[0] === "?" ? "" : "?") + v); },
    get hash() { return loc.hash; }, set hash(v) { v = String(v); loc.hash = v ? (v[0] === "#" ? v : "#" + v) : ""; },
    get origin() { return loc.origin; },
    toString: function () { return loc.href; },
    assign: function (u) { __navigate(String(u)); }, replace: function (u) { __navigate(String(u)); }, reload: function () { __reload(); },
  };
  g.history = { length: 1, state: null, back: function () { __history(-1); }, forward: function () { __history(1); }, go: function (n) { __history(+n || 0); },
                pushState: function (s) { this.state = s; }, replaceState: function (s) { this.state = s; }, scrollRestoration: "auto" };
  g.navigator = { userAgent: __user_agent(), appName: "Netscape", appVersion: "5.0", vendor: "", language: "en", languages: ["en"], platform: "OS/2",
                  cookieEnabled: true, onLine: true, hardwareConcurrency: 1, maxTouchPoints: 0, javaEnabled: function () { return false; },
                  sendBeacon: function () { return true; } };
  g.screen = { width: 1024, height: 768, availWidth: 1024, availHeight: 768, colorDepth: 24, pixelDepth: 24 };
  Object.defineProperty(g, "innerWidth", { get: function () { return __viewport()[0]; }, configurable: true });
  Object.defineProperty(g, "innerHeight", { get: function () { return __viewport()[1]; }, configurable: true });
  Object.defineProperty(g, "outerWidth", { get: function () { return __viewport()[0]; }, configurable: true });
  Object.defineProperty(g, "outerHeight", { get: function () { return __viewport()[1]; }, configurable: true });
  g.devicePixelRatio = 1;
  g.scrollX = g.scrollY = g.pageXOffset = g.pageYOffset = 0;
  g.scrollTo = g.scroll = g.scrollBy = function () {};
  g.focus = g.blur = g.print = g.stop = function () {};
  g.open = function (u) { if (u) __navigate(String(u)); return null; };
  g.close = function () {};
  function fmt(args) { return Array.prototype.map.call(args, function (a) { try { return typeof a === "string" ? a : a instanceof Error ? String(a) : JSON.stringify(a); } catch (e) { return String(a); } }).join(" "); }
  g.console = { log: function () { __log(fmt(arguments)); }, info: function () { __log(fmt(arguments)); },
                warn: function () { __log("warning: " + fmt(arguments)); }, error: function () { __log("error: " + fmt(arguments)); },
                debug: function () {}, trace: function () {}, group: function () {}, groupCollapsed: function () {}, groupEnd: function () {}, table: function () {},
                time: function () {}, timeEnd: function () {}, assert: function (c) { if (!c) __log("assertion failed: " + fmt(Array.prototype.slice.call(arguments, 1))); } };

  // Timers: the host keeps their times; the functions are here.
  var timerFns = {};
  function timer(repeat, fn, ms, args) {
    var id = __timer_set(+ms || 0, repeat);
    timerFns[id] = [fn, args];
    return id;
  }
  g.setTimeout = function (fn, ms) { return timer(false, fn, ms, Array.prototype.slice.call(arguments, 2)); };
  g.setInterval = function (fn, ms) { return timer(true, fn, ms, Array.prototype.slice.call(arguments, 2)); };
  g.clearTimeout = g.clearInterval = function (id) { if (id in timerFns) { delete timerFns[id]; __timer_clear(+id); } };
  g.__fire_timer = function (id, last) {
    var t = timerFns[id];
    if (!t) return;
    if (last) delete timerFns[id];
    try { if (typeof t[0] === "function") t[0].apply(g, t[1]); else (0, eval)(String(t[0])); } catch (e) { __log("error in timer: " + e); }
  };
  g.requestAnimationFrame = function (fn) { return g.setTimeout(function () { fn(__now_ms()); }, 16); };
  g.cancelAnimationFrame = function (id) { g.clearTimeout(id); };
  g.requestIdleCallback = function (fn) { return g.setTimeout(function () { fn({ didTimeout: false, timeRemaining: function () { return 10; } }); }, 1); };
  g.cancelIdleCallback = function (id) { g.clearTimeout(id); };
  g.queueMicrotask = function (fn) { Promise.resolve().then(fn); };
  g.performance = { now: function () { return __now_ms(); }, timeOrigin: Date.now(), mark: function () {}, measure: function () {}, getEntriesByType: function () { return []; }, getEntriesByName: function () { return []; } };

  g.alert = function (m) { __alert(m === undefined ? "" : String(m)); };
  g.confirm = function (m) { return __confirm(m === undefined ? "" : String(m)); };
  g.prompt = function (m, d) { return __prompt(m === undefined ? "" : String(m), d === undefined || d === null ? "" : String(d)); };
  // In a WebBrowser control (__has_host): the program's objects in the
  // page and the page's objects in the program, as Internet Explorer's
  // MSHTML shows them.
  //
  // A host object (window.external is host object 0, IDocHostUIHandler::
  // GetExternal's; others are IDispatch objects the program passed in, such
  // as event handlers): reading a member gives a function that calls the
  // method, which used as a value (compared, joined to a string) reads the
  // property; setting one puts the property; calling the object itself
  // calls its default member.
  //
  // The page's objects the program holds are numbered (__ie_invoke's
  // first argument): 0 is the document, 1 the window. Values cross as
  // {__obj: n, kind} and {__host: id}.
  if (__has_host()) {
    var ieObjs = [g.document, g], ieIds = new Map([[g.document, 0], [g, 1]]), hosts = new Map(), hostIds = new WeakMap();
    var ieKind = function (o) {
      if (o === g.document) return "document";
      if (o === g) return "window";
      if (Array.isArray(o)) return "collection";
      if (typeof o === "function") return "function";
      if (o === g.location) return "location";
      if (o instanceof g.Event) return "event";
      if (o.nodeType === 1) return "element:" + o.tagName;
      if (o.nodeType === 3) return "text";
      if (typeof o.setProperty === "function" && o.cssText !== undefined) return "style";
      return "object";
    };
    var ieOut = function (v) {
      if (v === null || v === undefined) return v;
      var t = typeof v;
      if (t !== "object" && t !== "function") return v;
      if (hostIds.has(v)) return { __host: hostIds.get(v) };
      var i = ieIds.get(v);
      if (i === undefined) { i = ieObjs.length; ieObjs.push(v); ieIds.set(v, i); }
      return { __obj: i, kind: ieKind(v) };
    };
    var ieIn = function (v) {
      if (v && typeof v === "object") {
        if (v.__obj !== undefined) return ieObjs[v.__obj];
        if (v.__host !== undefined) return hostObj(v.__host);
      }
      return v;
    };
    var hostCall = function (kind, id, name, args) { return ieIn(__external(kind, id, name, Array.prototype.map.call(args, ieOut))); };
    var hostObj = function (id) {
      var h = hosts.get(id);
      if (h) return h;
      h = new Proxy(function () {}, {
        get: function (t, n) {
          if (typeof n !== "string" || n === "then" || n === "toJSON") return undefined;
          // As a function (handler.call(target, event)): itself.
          if (n === "call" || n === "apply" || n === "bind") return Function.prototype[n];
          var f = function () { return hostCall(0, id, n, arguments); };
          f[Symbol.toPrimitive] = f.toString = f.valueOf = function () { return hostCall(1, id, n, []); };
          return f;
        },
        set: function (t, n, v) { if (typeof n === "string") hostCall(2, id, n, [v]); return true; },
        // As an event handler: Internet Explorer calls it with no arguments.
        apply: function () { return hostCall(0, id, "", []); }
      });
      hosts.set(id, h);
      hostIds.set(h, id);
      return h;
    };
    g.external = hostObj(0);
    var byName = function (list, n) { return list.filter(function (e) { return e.id === n || e.getAttribute("name") === n; }); };
    // A collection's item(name or index[, index]) and tags(tag).
    var item = function (list, a, b) {
      if (typeof a === "number") return list[a] || null;
      var m = byName(list, String(a));
      if (typeof b === "number") return m[b] || null;
      return m.length === 0 ? null : m.length === 1 ? m[0] : m;
    };
    var ieName = function (o, n) {
      if (typeof o !== "object" && typeof o !== "function") return n;
      if (n in o) return n;
      var l = n.charAt(0).toLowerCase() + n.slice(1);
      if (l in o) return l;
      return n;
    };
    // MSHTML's names that the DOM does not have.
    var ieGet = function (o, n) {
      if (Array.isArray(o)) {
        if (n === "item" || n === "namedItem") return function (a, b) { return item(o, a, b); };
        if (n === "tags") return function (t) { t = String(t).toUpperCase(); return o.filter(function (e) { return e.tagName === t; }); };
        if (n === "length") return o.length;
      }
      if (o === g.document) {
        if (n === "parentWindow" || n === "Script") return g;
        if (n === "all") return g.document.getElementsByTagName("*");
      }
      if (o === g && n === "execScript") return function (code) { return (0, eval)(String(code)); };
      if ((n === "attachEvent" || n === "detachEvent") && o && (o === g || o.nodeType)) {
        var add = n === "attachEvent";
        return function (t, f) { t = String(t).replace(/^on/i, ""); if (add) o.addEventListener(t, f); else o.removeEventListener(t, f); return true; };
      }
      if (o && o.nodeType === 1) {
        if (n === "all") return o.getElementsByTagName("*");
        if (n === "document" || n === "ownerDocument") return g.document;
        if (n === "innerText" && !("innerText" in o)) return o.textContent;
        if (n === "sourceIndex") return g.document.getElementsByTagName("*").indexOf(o);
      }
      return o[ieName(o, n)];
    };
    var ieSet = function (o, n, v) {
      if (o && o.nodeType === 1 && n === "innerText" && !("innerText" in o)) n = "textContent";
      o[ieName(o, n)] = v;
    };
    // kind: 0 call, 1 get, 2 put, 3 get or call (a method called with no
    // arguments, a property read).
    g.__ie_invoke = function (h, kind, name, args) {
      var o = ieObjs[h];
      if (o === undefined) throw new Error("the object is not there any more");
      args = Array.prototype.map.call(args, ieIn);
      if (kind === 2) { ieSet(o, name, args[0]); return undefined; }
      var r;
      if (name === "") {
        if (typeof o === "function") r = o.apply(null, args);
        else if (Array.isArray(o) && args.length) r = item(o, args[0], args[1]);
        else r = o;
      } else {
        var v = ieGet(o, name);
        if (kind === 1) r = v;
        else if (typeof v === "function") r = v.apply(o, args);
        else if (kind === 3 && args.length === 0) r = v;
        else if (Array.isArray(v) && args.length) r = item(v, args[0], args[1]);
        else throw new Error("Object doesn't support this property or method: " + name);
      }
      return ieOut(r);
    };
  }
  g.getComputedStyle = function (el) { return el.style; };
  g.matchMedia = function (q) {
    var w = __viewport()[0], m = /\((min|max)-width:\s*([\d.]+)px\)/.exec(q || ""), r = false;
    if (m) r = m[1] === "min" ? w >= +m[2] : w <= +m[2];
    return { matches: r, media: q, onchange: null, addListener: function () {}, removeListener: function () {}, addEventListener: function () {}, removeEventListener: function () {} };
  };
  var store = {};
  g.localStorage = g.sessionStorage = { getItem: function (k) { return k in store ? store[k] : null; }, setItem: function (k, v) { store[k] = String(v); },
                                        removeItem: function (k) { delete store[k]; }, clear: function () { store = {}; }, key: function (i) { return Object.keys(store)[i] || null; },
                                        get length() { return Object.keys(store).length; } };
  function Observer() { this.observe = function () {}; this.unobserve = function () {}; this.disconnect = function () {}; this.takeRecords = function () { return []; }; }
  g.MutationObserver = g.ResizeObserver = g.IntersectionObserver = g.PerformanceObserver = Observer;
  g.Node = { ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 };
  g.HTMLElement = g.Element = function () {};
  g.HTMLElement.prototype = ElementProto;
  g.customElements = { define: function () {}, get: function () { return undefined; }, whenDefined: function () { return Promise.resolve(); } };

  // URL and URLSearchParams.
  function URLSearchParams(init) {
    this._p = [];
    if (init === undefined || init === null) return;
    if (typeof init === "object") {
      if (Array.isArray(init)) { for (var i = 0; i < init.length; i++) this._p.push([String(init[i][0]), String(init[i][1])]); }
      else for (var k in init) this._p.push([k, String(init[k])]);
      return;
    }
    var s = String(init).replace(/^\?/, "");
    if (!s) return;
    var self = this;
    s.split("&").forEach(function (kv) {
      if (!kv) return;
      var i = kv.indexOf("="), k = i < 0 ? kv : kv.slice(0, i), v = i < 0 ? "" : kv.slice(i + 1);
      var d = function (x) { try { return decodeURIComponent(x.replace(/\+/g, " ")); } catch (e) { return x; } };
      self._p.push([d(k), d(v)]);
    });
  }
  URLSearchParams.prototype = {
    get: function (k) { for (var i = 0; i < this._p.length; i++) if (this._p[i][0] === k) return this._p[i][1]; return null; },
    getAll: function (k) { return this._p.filter(function (p) { return p[0] === k; }).map(function (p) { return p[1]; }); },
    has: function (k) { return this.get(k) !== null; },
    set: function (k, v) { this.delete(k); this._p.push([String(k), String(v)]); },
    append: function (k, v) { this._p.push([String(k), String(v)]); },
    delete: function (k) { this._p = this._p.filter(function (p) { return p[0] !== k; }); },
    forEach: function (fn, t) { var self = this; this._p.forEach(function (p) { fn.call(t, p[1], p[0], self); }); },
    keys: function () { return this._p.map(function (p) { return p[0]; })[Symbol.iterator](); },
    values: function () { return this._p.map(function (p) { return p[1]; })[Symbol.iterator](); },
    entries: function () { return this._p.map(function (p) { return [p[0], p[1]]; })[Symbol.iterator](); },
    toString: function () { var e = function (x) { return encodeURIComponent(x).replace(/%20/g, "+"); }; return this._p.map(function (p) { return e(p[0]) + "=" + e(p[1]); }).join("&"); },
  };
  URLSearchParams.prototype[Symbol.iterator] = function () { return this.entries(); };
  g.URLSearchParams = URLSearchParams;
  function URL(u, base) {
    var p = __url_parse(String(u), base === undefined ? null : String(base));
    if (!p) throw new TypeError("Invalid URL: " + u);
    p = JSON.parse(p);
    for (var k in p) this[k] = p[k];
    this.searchParams = new URLSearchParams(this.search);
    this.username = ""; this.password = "";
  }
  URL.prototype.toString = URL.prototype.toJSON = function () { return this.href; };
  URL.createObjectURL = function () { return "blob:"; };
  URL.revokeObjectURL = function () {};
  g.URL = URL;

  // XMLHttpRequest over the browser's HTTP; send() with async answers
  // through the host later, sync at once.
  var xhrs = {}, nextXhr = 1;
  function XMLHttpRequest() {
    this.readyState = 0; this.status = 0; this.statusText = ""; this.responseText = ""; this.response = ""; this.responseType = "";
    this.responseURL = ""; this.responseXML = null; this.timeout = 0; this.withCredentials = false;
    this._h = []; this._rh = ""; this._l = {};
    this.upload = { addEventListener: function () {}, removeEventListener: function () {} };
  }
  XMLHttpRequest.UNSENT = 0; XMLHttpRequest.OPENED = 1; XMLHttpRequest.HEADERS_RECEIVED = 2; XMLHttpRequest.LOADING = 3; XMLHttpRequest.DONE = 4;
  XMLHttpRequest.prototype = {
    open: function (m, u, async) { this._m = String(m).toUpperCase(); this._u = String(u); this._async = async !== false; this._h = []; this.readyState = 1; this._fire("readystatechange"); },
    setRequestHeader: function (n, v) { this._h.push(String(n), String(v).replace(/\n/g, " ")); },
    overrideMimeType: function () {},
    send: function (body) {
      var b = body === undefined || body === null ? null : typeof body === "string" ? body : body instanceof URLSearchParams ? body.toString() : typeof body === "object" && body._form ? body._enc() : String(body);
      if ((body instanceof URLSearchParams || body && body._form) && !this._h.some(function (x, i) { return i % 2 === 0 && /^content-type$/i.test(x); })) this._h.push("Content-Type", "application/x-www-form-urlencoded;charset=UTF-8");
      var id = nextXhr++;
      this._id = id;
      if (this._async) xhrs[id] = this;
      this._fire("loadstart");
      var r = __xhr_send(id, this._m, this._u, this._h.join("\n"), b, this._async);
      if (!this._async) this._done(JSON.parse(r));
    },
    abort: function () { if (this._id) delete xhrs[this._id]; this.readyState = 0; this._fire("abort"); },
    getResponseHeader: function (n) {
      n = String(n).toLowerCase();
      var lines = this._rh.split("\r\n"), out = null;
      for (var i = 0; i < lines.length; i++) { var j = lines[i].indexOf(": "); if (j > 0 && lines[i].slice(0, j) === n) out = out === null ? lines[i].slice(j + 2) : out + ", " + lines[i].slice(j + 2); }
      return out;
    },
    getAllResponseHeaders: function () { return this._rh; },
    addEventListener: function (t, fn) { (this._l[t] || (this._l[t] = [])).push(fn); },
    removeEventListener: function (t, fn) { var l = this._l[t]; if (l) { var i = l.indexOf(fn); if (i >= 0) l.splice(i, 1); } },
    _fire: function (t) {
      var ev = new g.ProgressEvent(t, {}); ev.target = ev.currentTarget = this;
      var h = this["on" + t];
      try { if (typeof h === "function") h.call(this, ev); } catch (e) { report("XMLHttpRequest " + t, e); }
      var l = (this._l[t] || []).slice();
      for (var i = 0; i < l.length; i++) { try { l[i].call(this, ev); } catch (e) { report("XMLHttpRequest " + t, e); } }
    },
    _done: function (r) {
      if (r.error) { this.readyState = 4; this.status = 0; this._fire("readystatechange"); this._fire("error"); this._fire("loadend"); return; }
      this.status = r.status; this.statusText = r.statusText; this._rh = r.headers; this.responseURL = r.url;
      this.readyState = 2; this._fire("readystatechange");
      this.readyState = 3; this.responseText = r.body; this._fire("readystatechange"); this._fire("progress");
      if (this.responseType === "json") { try { this.response = JSON.parse(r.body); } catch (e) { this.response = null; } }
      else if (this.responseType === "document") { this.response = null; }
      else this.response = r.body;
      this.readyState = 4; this._fire("readystatechange"); this._fire("load"); this._fire("loadend");
    },
  };
  g.XMLHttpRequest = XMLHttpRequest;
  g.__xhr_done = function (id, json) { var x = xhrs[id]; if (!x) return; delete xhrs[id]; x._done(JSON.parse(json)); };

  function Headers(init) {
    this._m = {};
    if (!init) return;
    var self = this;
    if (typeof init === "string") { init.split("\r\n").forEach(function (l) { var i = l.indexOf(": "); if (i > 0) self.append(l.slice(0, i), l.slice(i + 2)); }); }
    else if (init instanceof Headers) init.forEach(function (v, k) { self.append(k, v); });
    else if (Array.isArray(init)) init.forEach(function (p) { self.append(p[0], p[1]); });
    else for (var k in init) this.append(k, init[k]);
  }
  Headers.prototype = {
    append: function (k, v) { k = String(k).toLowerCase(); this._m[k] = k in this._m ? this._m[k] + ", " + v : String(v); },
    set: function (k, v) { this._m[String(k).toLowerCase()] = String(v); },
    get: function (k) { k = String(k).toLowerCase(); return k in this._m ? this._m[k] : null; },
    has: function (k) { return String(k).toLowerCase() in this._m; },
    delete: function (k) { delete this._m[String(k).toLowerCase()]; },
    forEach: function (fn, t) { for (var k in this._m) fn.call(t, this._m[k], k, this); },
    entries: function () { var m = this._m; return Object.keys(m).map(function (k) { return [k, m[k]]; })[Symbol.iterator](); },
    keys: function () { return Object.keys(this._m)[Symbol.iterator](); },
  };
  Headers.prototype[Symbol.iterator] = function () { return this.entries(); };
  function Response(body, init) {
    init = init || {};
    this._b = body === undefined || body === null ? "" : String(body);
    this.status = init.status === undefined ? 200 : init.status; this.statusText = init.statusText || "";
    this.ok = this.status >= 200 && this.status < 300; this.headers = new Headers(init.headers);
    this.url = init.url || ""; this.redirected = false; this.type = "basic"; this.bodyUsed = false;
  }
  Response.prototype = {
    text: function () { this.bodyUsed = true; return Promise.resolve(this._b); },
    json: function () { this.bodyUsed = true; var b = this._b; return new Promise(function (res) { res(JSON.parse(b)); }); },
    clone: function () { return new Response(this._b, { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url }); },
    arrayBuffer: function () { return Promise.reject(new TypeError("arrayBuffer() is not supported")); },
    blob: function () { return Promise.reject(new TypeError("blob() is not supported")); },
  };
  function Request(u, init) { init = init || {}; this.url = String(u); this.method = (init.method || "GET").toUpperCase(); this.headers = new Headers(init.headers); this.body = init.body; }
  g.Headers = Headers; g.Response = Response; g.Request = Request;
  g.AbortController = function () { this.signal = { aborted: false, addEventListener: function () {}, removeEventListener: function () {} }; this.abort = function () { this.signal.aborted = true; }; };
  g.fetch = function (input, init) {
    init = init || {};
    var url = typeof input === "string" ? input : input instanceof Request ? input.url : input && input.href ? input.href : String(input);
    var method = init.method || (input instanceof Request ? input.method : "GET");
    var headers = new Headers(init.headers || (input instanceof Request ? input.headers : undefined));
    var body = init.body !== undefined ? init.body : input instanceof Request ? input.body : null;
    return new Promise(function (resolve, reject) {
      var x = new XMLHttpRequest();
      x.open(method, url, true);
      headers.forEach(function (v, k) { x.setRequestHeader(k, v); });
      x.onload = function () { resolve(new Response(x.responseText, { status: x.status, statusText: x.statusText, headers: x._rh, url: x.responseURL })); };
      x.onerror = function () { reject(new TypeError("Failed to fetch")); };
      x.send(body);
    });
  };
  g.FormData = function (form) {
    this._form = true; this._p = new URLSearchParams();
    if (form && form.querySelectorAll) {
      var self = this;
      form.querySelectorAll("input,select,textarea").forEach(function (el) {
        var n = el.getAttribute("name"); if (!n || el.hasAttribute("disabled")) return;
        var t = el.type;
        if ((t === "checkbox" || t === "radio") && !el.checked) return;
        if (t === "submit" || t === "button" || t === "image" || t === "reset" || t === "file") return;
        self._p.append(n, el.value);
      });
    }
  };
  g.FormData.prototype = {
    append: function (k, v) { this._p.append(k, v); }, set: function (k, v) { this._p.set(k, v); }, get: function (k) { return this._p.get(k); },
    getAll: function (k) { return this._p.getAll(k); }, has: function (k) { return this._p.has(k); }, delete: function (k) { this._p.delete(k); },
    entries: function () { return this._p.entries(); }, forEach: function (f, t) { this._p.forEach(f, t); },
    _enc: function () { return this._p.toString(); },
  };
})(this);
