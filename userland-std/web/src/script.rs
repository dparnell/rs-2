//! A page's script thread: it owns the page's JavaScript runtime (webjs)
//! once the page has loaded, and serves the window's events, the
//! runtime's timers and the answers to its requests. When the scripts
//! have changed the document it styles a copy (webcore::page, with the
//! style sheets it has) and posts it to the window, one at a time: the
//! window acknowledges each once it has laid it out, and changes made
//! meanwhile go with the next.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Instant;

use webcore::dom::NodeId;
use webcore::page::{Page, SheetCache};
use webcore::Url;

use crate::pm::post;
use crate::{GENERATION, WMU_JSACTION, WMU_JSREPLY, WMU_JSUPDATE};

/// What the window sends its page's script thread.
pub enum JsMsg {
    /// An event; a reply (WMU_JSREPLY) says whether its default action was
    /// prevented, unless `seq` is 0. `value`/`checked`: the control's state
    /// as the user left it.
    Event { seq: u32, ev: webjs::Event, value: Option<String>, checked: Option<bool> },
    Resize(f32, f32),
    /// The last update has been laid out.
    Ack,
    Xhr(webjs::XhrDone),
    /// The control has asked for the page's objects (embed.rs).
    Dom,
    Quit,
}

/// What the scripts changed: the page styled again (if the document
/// changed), and form controls' new values (node, value, checked).
pub struct Update {
    pub page: Option<Box<Page>>,
    pub controls: Vec<(NodeId, String, bool)>,
}

pub fn log(lines: &[String], url: &Url, head: Option<String>) {
    if lines.is_empty() && head.is_none() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("WEB.LOG") {
        use std::io::Write;
        if let Some(h) = head {
            let _ = writeln!(f, "{url}: {h}");
        }
        for l in lines.iter().take(50) {
            let _ = writeln!(f, "  {l}");
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(mut rt: webjs::Runtime<'static>, rx: Receiver<JsMsg>, client: u32, generation: u32, url: Url, mut size: (f32, f32), mut cache: SheetCache, status: u16) {
    let mut awaiting = false;
    let mut logged = 0usize;
    loop {
        // Requests of the control's that came before this page's thread.
        crate::embed::serve(&mut |i| rt.invoke(i));
        let wait = rt.next_timer().map(|t| t.saturating_duration_since(Instant::now()));
        let msg = match wait {
            Some(d) => match rx.recv_timeout(d) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            },
        };
        if GENERATION.load(Ordering::SeqCst) != generation {
            break;
        }
        match msg {
            Some(JsMsg::Quit) => break,
            Some(JsMsg::Ack) => awaiting = false,
            Some(JsMsg::Resize(w, h)) => {
                size = (w, h);
                rt.resize(size);
            }
            Some(JsMsg::Event { seq, ev, value, checked }) => {
                if value.is_some() || checked.is_some() {
                    rt.set_control(ev.target, value, checked);
                }
                let prevented = !ev.kind.is_empty() && rt.dispatch(&ev);
                if seq != 0 {
                    post(client, WMU_JSREPLY, seq | (prevented as u32) << 31, generation);
                }
            }
            Some(JsMsg::Xhr(d)) => rt.xhr_done(d),
            Some(JsMsg::Dom) => crate::embed::serve(&mut |i| rt.invoke(i)),
            None => {}
        }
        rt.run_timers(Instant::now());
        let lines = rt.take_log();
        if logged < 500 && !lines.is_empty() {
            logged += lines.len();
            log(&lines, &url, None);
        }
        for a in rt.take_actions() {
            post(client, WMU_JSACTION, Box::into_raw(Box::new(a)) as u32, generation);
        }
        if !awaiting {
            let dirty = rt.take_dirty();
            let controls = rt.take_controls();
            if dirty || !controls.is_empty() {
                let page = dirty.then(|| {
                    let mut p = webcore::page::from_dom_cached(url.clone(), rt.snapshot(), size, &|_| {}, &mut cache);
                    p.status = status;
                    Box::new(p)
                });
                post(client, WMU_JSUPDATE, Box::into_raw(Box::new(Update { page, controls })) as u32, generation);
                awaiting = true;
            }
        }
    }
}
