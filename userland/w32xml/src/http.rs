//! XMLHTTP (IXMLHttpRequest): HTTP/1.0 requests over W32SOCK (Winsock),
//! made at send, which returns when the answer is in (also when open
//! asked for an asynchronous request: onreadystatechange is then called
//! once, at state 4). Plain http only. load() of an http URL uses it too.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::com_thunks;

unsafe extern "stdcall" {
    #[link_name = "W32SOCK.WSAStartup"]
    fn WSAStartup(ver: u32, data: *mut u8) -> i32;
    #[link_name = "W32SOCK.socket"]
    fn socket(af: i32, ty: i32, proto: i32) -> u32;
    #[link_name = "W32SOCK.connect"]
    fn connect(s: u32, addr: *const u8, len: i32) -> i32;
    #[link_name = "W32SOCK.send"]
    fn send(s: u32, buf: *const u8, len: i32, flags: i32) -> i32;
    #[link_name = "W32SOCK.recv"]
    fn recv(s: u32, buf: *mut u8, len: i32, flags: i32) -> i32;
    #[link_name = "W32SOCK.closesocket"]
    fn closesocket(s: u32) -> i32;
    #[link_name = "W32SOCK.gethostbyname"]
    fn gethostbyname(name: *const u8) -> *const u8;
}

pub struct Response {
    pub status: i32,
    pub status_text: String,
    pub headers: String,
    pub body: Vec<u8>,
}

/// One request; None when the server cannot be reached.
pub fn request(method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Option<Response> {
    let rest = url.get(7..).filter(|_| url[..7].eq_ignore_ascii_case("http://"))?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    let (host, port) = match hostport.rfind(':') {
        Some(i) => (&hostport[..i], hostport[i + 1..].parse().ok()?),
        None => (hostport, 80u16),
    };
    let mut wsa = [0u8; 400];
    unsafe { WSAStartup(0x202, wsa.as_mut_ptr()) };
    let dotted: Vec<u8> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    let addr = if dotted.len() == 4 && host.split('.').count() == 4 {
        [dotted[0], dotted[1], dotted[2], dotted[3]]
    } else {
        let mut hz: Vec<u8> = host.bytes().collect();
        hz.push(0);
        let he = unsafe { gethostbyname(hz.as_ptr()) };
        if he.is_null() {
            return None;
        }
        // hostent: h_name, h_aliases, h_addrtype (short), h_length, h_addr_list.
        unsafe {
        let list = *(he.add(12) as *const *const *const u8);
        if list.is_null() || (*list).is_null() {
            return None;
        }
        core::ptr::read_unaligned(*list as *const [u8; 4])
        }
    };
    let mut sa = [0u8; 16];
    sa[0] = 2;
    sa[2..4].copy_from_slice(&port.to_be_bytes());
    sa[4..8].copy_from_slice(&addr);
    let s = unsafe { socket(2, 1, 6) };
    if s == u32::MAX {
        return None;
    }
    if unsafe { connect(s, sa.as_ptr(), 16) } != 0 {
        unsafe { closesocket(s) };
        return None;
    }
    let mut req = alloc::format!("{method} {path} HTTP/1.0\r\nHost: {hostport}\r\nUser-Agent: Mozilla/4.0 (compatible; MSXML 3.0)\r\n");
    let mut has_len = false;
    for (k, v) in headers {
        has_len |= k.eq_ignore_ascii_case("content-length");
        req.push_str(&alloc::format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() && !has_len {
        req.push_str(&alloc::format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    let mut out = req.into_bytes();
    out.extend_from_slice(body);
    let mut done = 0;
    while done < out.len() {
        let n = unsafe { send(s, out[done..].as_ptr(), (out.len() - done) as i32, 0) };
        if n <= 0 {
            unsafe { closesocket(s) };
            return None;
        }
        done += n as usize;
    }
    let mut resp = Vec::new();
    let mut buf = alloc::vec![0u8; 8192];
    loop {
        let n = unsafe { recv(s, buf.as_mut_ptr(), buf.len() as i32, 0) };
        if n <= 0 {
            break;
        }
        resp.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { closesocket(s) };
    let end = resp.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&resp[..end]).into_owned();
    let body = resp[end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.splitn(3, ' ');
    parts.next();
    let status = parts.next()?.parse().ok()?;
    let status_text = parts.next().unwrap_or("").into();
    let headers: Vec<&str> = lines.collect();
    let mut hs = headers.join("\r\n");
    if !hs.is_empty() {
        hs.push_str("\r\n");
    }
    Some(Response { status, status_text, headers: hs, body })
}

/// load()'s http: the body of a 200 answer.
pub fn fetch(url: &str) -> Option<Vec<u8>> {
    let r = request("GET", url, &[], &[])?;
    if r.status == 200 { Some(r.body) } else { None }
}

#[repr(C)]
pub struct HttpObj {
    h: Hdr,
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    resp: Option<Response>,
    ready: i32,
    onready: u32,
}

pub fn new() -> u32 {
    Box::into_raw(Box::new(HttpObj { h: Hdr { vtbl: HTTP_VTBL.0.as_ptr(), refs: 1, tag: T_HTTP }, method: String::new(), url: String::new(), headers: Vec::new(), resp: None, ready: 0, onready: 0 })) as u32
}

pub unsafe fn free(p: *mut Hdr) {
    let o = unsafe { Box::from_raw(p as *mut HttpObj) };
    release(o.onready);
}

type This = *mut HttpObj;

fn me<'a>(this: This) -> &'a mut HttpObj {
    unsafe { &mut *this }
}

const E_PENDING: u32 = 0x8000_000A;
const E_UNEXPECTED: u32 = 0x8000_FFFF;

fn pending() -> u32 {
    err(E_PENDING, "The data necessary to complete this operation is not yet available.")
}

unsafe extern "C" fn open(this: This, method: u32, url: u32, _async: Variant, _user: Variant, _pw: Variant) -> u32 {
    let o = me(this);
    o.method = from_bstr(method).to_ascii_uppercase();
    o.url = from_bstr(url);
    o.headers.clear();
    o.resp = None;
    o.ready = 1;
    S_OK
}

unsafe extern "C" fn set_header(this: This, k: u32, v: u32) -> u32 {
    let o = me(this);
    if o.ready != 1 {
        return err(E_UNEXPECTED, "This method cannot be called until the open method has been called.");
    }
    o.headers.push((from_bstr(k), from_bstr(v)));
    S_OK
}

unsafe extern "C" fn get_header(this: This, k: u32, out: *mut u32) -> u32 {
    let o = me(this);
    let Some(r) = &o.resp else { return pending() };
    let want = from_bstr(k);
    let v = r.headers.split("\r\n").find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim().eq_ignore_ascii_case(&want).then(|| String::from(v.trim()))
    });
    put_bstr(out, &v.unwrap_or_default())
}

unsafe extern "C" fn all_headers(this: This, out: *mut u32) -> u32 {
    match &me(this).resp {
        Some(r) => put_bstr(out, &r.headers),
        None => pending(),
    }
}

unsafe extern "C" fn send_m(this: This, body: Variant) -> u32 {
    let o = me(this);
    if o.ready != 1 {
        return err(E_UNEXPECTED, "This method cannot be called until the open method has been called.");
    }
    let v = body.deref();
    let data: Vec<u8> = if v.vt == VT_ARRAY | VT_UI1 && v.lo != 0 {
        let sa = v.lo as *const u32;
        unsafe { core::slice::from_raw_parts(*sa.add(3) as *const u8, *sa.add(4) as usize) }.to_vec()
    } else if let Some((d, n)) = node_of(v.unk()) {
        let d = unsafe { &*d };
        if n == 0 { crate::docm::saved_bytes(d) } else { crate::ser::xml(d, n, true).into_bytes() }
    } else if v.is_null_or_empty() {
        Vec::new()
    } else {
        v.to_string().unwrap_or_default().into_bytes()
    };
    o.ready = 2;
    let r = request(&o.method, &o.url, &o.headers, &data);
    let ok = r.is_some();
    o.resp = r;
    o.ready = 4;
    if o.onready != 0 {
        let params = [0u32; 4];
        let null_iid = [0u8; 16];
        let cb = o.onready;
        let invoke: unsafe extern "stdcall" fn(u32, i32, *const u8, u32, u32, *const u32, u32, u32, u32) -> u32 = unsafe { core::mem::transmute(vfn(cb, 6)) };
        add_ref(cb);
        unsafe { invoke(cb, 0, null_iid.as_ptr(), 0, 1, params.as_ptr(), 0, 0, 0) };
        release(cb);
    }
    if ok {
        S_OK
    } else {
        // INET_E_RESOURCE_NOT_FOUND
        err(0x800C_0005, &alloc::format!("The system cannot locate the resource specified ({} {}).", o.method, o.url))
    }
}

unsafe extern "C" fn abort(this: This) -> u32 {
    me(this).ready = 0;
    S_OK
}

unsafe extern "C" fn status(this: This, out: *mut i32) -> u32 {
    match &me(this).resp {
        Some(r) => put_i32(out, r.status),
        None => pending(),
    }
}

unsafe extern "C" fn status_text(this: This, out: *mut u32) -> u32 {
    match &me(this).resp {
        Some(r) => put_bstr(out, &r.status_text),
        None => pending(),
    }
}

unsafe extern "C" fn response_xml(this: This, out: *mut u32) -> u32 {
    let o = me(this);
    let doc = crate::new_document();
    if let Some(r) = &o.resp {
        if let Some((d, _)) = node_of(doc) {
            crate::docm::load_text(d, &crate::enc::decode(&r.body), &o.url);
        }
    }
    put_obj(out, doc)
}

unsafe extern "C" fn response_text(this: This, out: *mut u32) -> u32 {
    match &me(this).resp {
        Some(r) => put_bstr(out, &crate::enc::decode(&r.body)),
        None => pending(),
    }
}

unsafe extern "C" fn response_body(this: This, out: *mut Variant) -> u32 {
    let Some(r) = &me(this).resp else { return pending() };
    let sa = unsafe { SafeArrayCreateVector(VT_UI1, 0, r.body.len() as u32) };
    if sa == 0 {
        return E_OUTOFMEMORY;
    }
    unsafe { core::ptr::copy_nonoverlapping(r.body.as_ptr(), *((sa + 12) as *const *mut u8), r.body.len()) };
    put_var(out, Variant { vt: VT_ARRAY | VT_UI1, lo: sa, ..Default::default() })
}

unsafe extern "C" fn response_stream(_this: This, out: *mut Variant) -> u32 {
    put_var(out, Variant::default());
    E_NOTIMPL
}

unsafe extern "C" fn ready_state(this: This, out: *mut i32) -> u32 {
    put_i32(out, me(this).ready)
}

unsafe extern "C" fn put_onready(this: This, cb: u32) -> u32 {
    let o = me(this);
    add_ref(cb);
    let old = core::mem::replace(&mut o.onready, cb);
    release(old);
    S_OK
}

com_thunks! {
    __h_open => open, 60;
    __h_set_header => set_header, 12;
    __h_get_header => get_header, 12;
    __h_all_headers => all_headers, 8;
    __h_send => send_m, 20;
    __h_abort => abort, 4;
    __h_status => status, 8;
    __h_status_text => status_text, 8;
    __h_xml => response_xml, 8;
    __h_text => response_text, 8;
    __h_body => response_body, 8;
    __h_stream => response_stream, 8;
    __h_ready => ready_state, 8;
    __h_onready => put_onready, 8;
}

pub static HTTP_VTBL: Vtbl<21> = Vtbl([
    __x_qi,
    __x_addref,
    __x_release,
    __x_disp_count,
    __x_disp_typeinfo,
    __x_disp_ids,
    __x_disp_invoke,
    __h_open,
    __h_set_header,
    __h_get_header,
    __h_all_headers,
    __h_send,
    __h_abort,
    __h_status,
    __h_status_text,
    __h_xml,
    __h_text,
    __h_body,
    __h_stream,
    __h_ready,
    __h_onready,
]);
