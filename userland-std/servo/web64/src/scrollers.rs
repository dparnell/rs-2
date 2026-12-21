//! Scroll bars: the page's own (PM scroll bars beside it, `main.rs`) and
//! those of elements inside it that scroll, which WEB64 draws over Servo's
//! picture (Servo draws none) and works itself.
//!
//! What shows a bar follows CSS: `overflow: scroll` always does (without a
//! thumb if there is nothing to scroll), `auto` when the content is bigger
//! than the box, `hidden`, `clip` and `visible` never; `scrollbar-width:
//! none` hides it, `thin` makes it narrower, and `scrollbar-color` colours
//! it. The page's overflow is the root element's, or the body's when the
//! root's is `visible`, as CSS propagates it.
//!
//! A script ([`MEASURE`]) asks the page after each frame. Finding the
//! elements that may scroll means asking every element its style, which is
//! slow on a big page, so that is done in slices of a few milliseconds, and
//! again only when the page has changed (a MutationObserver says so) or its
//! window has another size.

use os2::{SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_SLIDERPOSITION, SB_SLIDERTRACK};

/// How far the page is scrolled, how big it is and its window (CSS pixels),
/// and whether it shows a bar down and across: 0 never, 1 when it is bigger
/// than its window, 2 always.
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct Scrolled {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub vw: f64,
    pub vh: f64,
    pub mode_x: u8,
    pub mode_y: u8,
}

impl Scrolled {
    pub fn down(&self) -> bool {
        self.mode_y == 2 || self.mode_y == 1 && self.h > self.vh + 1.0
    }
    pub fn across(&self) -> bool {
        self.mode_x == 2 || self.mode_x == 1 && self.w > self.vw + 1.0
    }
}

/// The page's state, kept in it under a symbol: the elements that may
/// scroll (`list`, numbered by `gen`), the scan for them, and the element
/// whose thumb is dragged.
const STATE: &str = "var d=document,w=window,K=Symbol.for('rs2.web64.scrollers'),S=w[K];";

pub const MEASURE: &str = concat!(
    "(function(){",
    "var d=document,w=window,root=d.documentElement,body=d.body;if(!root)return '';",
    "var K=Symbol.for('rs2.web64.scrollers'),S=w[K];",
    "if(!S){S={gen:0,list:[],next:[],pos:-1,done:-1e9,dirty:true,vw:0,vh:0,drag:null};",
    "try{Object.defineProperty(w,K,{value:S})}catch(e){}",
    "try{new MutationObserver(function(){S.dirty=true}).observe(d,{childList:true,subtree:true,attributes:true,attributeFilter:['style','class','hidden']})}catch(e){}}",
    "var cs=function(e){return getComputedStyle(e)},rs=cs(root),bs=body?cs(body):null;",
    // The page's overflow: the root's, or the body's if the root's is visible.
    "var vs=rs.overflowX=='visible'&&rs.overflowY=='visible'&&bs?bs:rs;",
    "function vm(v){return rs.scrollbarWidth=='none'||v=='hidden'||v=='clip'?0:v=='scroll'?2:1}",
    "function em(v){return v=='scroll'?2:v=='auto'?1:0}",
    "var se=d.scrollingElement||root,W=innerWidth,H=innerHeight,now=performance.now();",
    "if(W!=S.vw||H!=S.vh){S.vw=W;S.vh=H;S.dirty=true}",
    // The scan for elements that may scroll, a slice at a time.
    "if(S.pos<0&&S.dirty&&now-S.done>2000){S.dirty=false;S.pos=0;S.next=[]}",
    "if(S.pos>=0){var all=d.getElementsByTagName('*');",
    "while(S.pos<all.length&&performance.now()-now<25){var e=all[S.pos++];",
    "if(e===root||e===body&&vs===bs)continue;var s=cs(e);",
    "if(em(s.overflowX)||em(s.overflowY))S.next.push(e)}",
    "if(S.pos>=all.length){S.pos=-1;S.done=performance.now();",
    "var n=S.next;if(n.length!=S.list.length||n.some(function(e,i){return e!==S.list[i]})){S.list=n;S.gen++}}}",
    "var out=[[scrollX,scrollY,se.scrollWidth,se.scrollHeight,W,H,vm(vs.overflowX),vm(vs.overflowY),devicePixelRatio||1,S.pos>=0||S.dirty?1:0,S.gen].join(',')];",
    "S.list.forEach(function(e,i){if(!e.isConnected)return;var s=cs(e);",
    "if(s.visibility!='visible'||s.display=='none'||s.scrollbarWidth=='none')return;",
    "var mx=em(s.overflowX),my=em(s.overflowY),cw=e.clientWidth,ch=e.clientHeight,sw=e.scrollWidth,sh=e.scrollHeight;",
    "var vx=mx==2||mx==1&&sw>cw+1,vy=my==2||my==1&&sh>ch+1;if(!vx&&!vy||!cw||!ch)return;",
    "var r=e.getBoundingClientRect(),x0=r.left+e.clientLeft,y0=r.top+e.clientTop;",
    "var c=[Math.max(0,x0),Math.max(0,y0),Math.min(W,x0+cw),Math.min(H,y0+ch)];",
    // Cut by the boxes around it that clip.
    "for(var p=e.parentElement;p&&p!==root&&c[0]<c[2]&&c[1]<c[3];p=p.parentElement){var ps=cs(p);",
    "if(ps.overflowX=='visible'&&ps.overflowY=='visible')continue;var q=p.getBoundingClientRect(),px=q.left+p.clientLeft,py=q.top+p.clientTop;",
    "c=[Math.max(c[0],px),Math.max(c[1],py),Math.min(c[2],px+p.clientWidth),Math.min(c[3],py+p.clientHeight)]}",
    "if(c[0]>=c[2]||c[1]>=c[3])return;",
    // Not when something else lies over it.
    "var hx=vy?c[2]-3:(c[0]+c[2])/2,hy=vy?(c[1]+c[3])/2:c[3]-3,hit=d.elementFromPoint(hx,hy);",
    "if(hit&&hit!==e&&!e.contains(hit))return;",
    "out.push([i,x0,y0,cw,ch,c.join(','),vx?1:0,vy?1:0,e.scrollLeft,e.scrollTop,sw,sh,s.scrollbarWidth=='thin'?1:0,String(s.scrollbarColor||'auto').replace(/,/g,' ')].join(','))});",
    "return out.join('\\n')})()"
);

/// A rectangle in the page's window: device pixels from its top left.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn cut(self, c: Rect) -> Rect {
        let (x0, y0) = (self.x.max(c.x), self.y.max(c.y));
        let (x1, y1) = ((self.x + self.w).min(c.x + c.w), (self.y + self.h).min(c.y + c.h));
        Rect { x: x0, y: y0, w: (x1 - x0).max(0), h: (y1 - y0).max(0) }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    fn empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// One bar of an element.
#[derive(Clone, Debug)]
pub struct Bar {
    /// The element's number in the page's list, and the list's.
    pub index: usize,
    pub list: u32,
    pub down: bool,
    /// Where it is (all of it, also what is cut off), and what of it shows.
    pub track: Rect,
    pub clip: Rect,
    /// How far it is scrolled, how far it can be, and its box (CSS pixels).
    pub at: f64,
    pub max: f64,
    pub window: f64,
    pub thin: bool,
    pub thumb_colour: Option<u32>,
    pub track_colour: Option<u32>,
}

impl Bar {
    /// The thumb's start along the track and its length (device pixels),
    /// when it is scrolled to `at`; None: nothing to scroll.
    pub fn thumb(&self, at: f64) -> Option<(i32, i32)> {
        if self.max <= 0.0 {
            return None;
        }
        let len = if self.down { self.track.h } else { self.track.w };
        let size = ((len as f64 * self.window / (self.window + self.max)).round() as i32).clamp(16.min(len), len);
        let start = ((len - size) as f64 * (at / self.max).clamp(0.0, 1.0)).round() as i32;
        Some((start, size))
    }

    fn thumb_rect(&self, at: f64) -> Option<Rect> {
        let (start, size) = self.thumb(at)?;
        let t = self.track;
        Some(if self.down { Rect { x: t.x, y: t.y + start, w: t.w, h: size } } else { Rect { x: t.x + start, y: t.y, w: size, h: t.h } })
    }

    /// CSS pixels scrolled per device pixel the thumb moves.
    pub fn per_pixel(&self) -> f64 {
        match self.thumb(self.at) {
            Some((_, size)) => {
                let len = if self.down { self.track.h } else { self.track.w };
                if len > size { self.max / (len - size) as f64 } else { 0.0 }
            }
            None => 0.0,
        }
    }
}

/// Everything measured.
#[derive(Default, Clone, Debug)]
pub struct Measured {
    pub page: Scrolled,
    pub bars: Vec<Bar>,
    /// The scan for elements is not done: measure again soon.
    pub scanning: bool,
}

fn colour(s: &str) -> Option<u32> {
    let n: Vec<f64> = s.split(|c: char| !(c.is_ascii_digit() || c == '.')).filter_map(|v| v.parse().ok()).collect();
    match n[..] {
        [r, g, b, ..] => Some(((r as u32).min(255) << 16) | ((g as u32).min(255) << 8) | (b as u32).min(255)),
        _ => None,
    }
}

pub fn parse(text: &str) -> Measured {
    let mut lines = text.lines();
    let num = |s: &str| s.trim().parse::<f64>().unwrap_or(0.0);
    let first: Vec<f64> = lines.next().unwrap_or("").split(',').map(num).collect();
    let mut m = Measured::default();
    let [x, y, w, h, vw, vh, mx, my, ratio, scanning, list] = first[..] else { return m };
    m.page = Scrolled { x, y, w, h, vw, vh, mode_x: mx as u8, mode_y: my as u8 };
    m.scanning = scanning != 0.0;
    let ratio = if ratio > 0.0 { ratio } else { 1.0 };
    let dev = |v: f64| (v * ratio).round() as i32;
    for l in lines {
        let f: Vec<&str> = l.splitn(17, ',').collect();
        if f.len() < 17 {
            continue;
        }
        let v: Vec<f64> = f[..16].iter().map(|s| num(s)).collect();
        let (x0, y0, cw, ch) = (v[1], v[2], v[3], v[4]);
        let clip = Rect { x: dev(v[5]), y: dev(v[6]), w: dev(v[7]) - dev(v[5]), h: dev(v[8]) - dev(v[6]) };
        let (across, down) = (v[9] != 0.0, v[10] != 0.0);
        let (sl, st, sw, sh) = (v[11], v[12], v[13], v[14]);
        let thin = v[15] != 0.0;
        let (thumb_colour, track_colour) = match f[16].trim() {
            "auto" | "" => (None, None),
            c => {
                let mut parts = c.split(')');
                (parts.next().and_then(colour), parts.next().and_then(colour))
            }
        };
        let t = ((if thin { 8.0 } else { 12.0 }) * ratio).round() as i32;
        let (bx, by, bw, bh) = (dev(x0), dev(y0), dev(x0 + cw) - dev(x0), dev(y0 + ch) - dev(y0));
        let base = Bar { index: v[0] as usize, list: list as u32, down: true, track: Rect::default(), clip, at: 0.0, max: 0.0, window: 0.0, thin, thumb_colour, track_colour };
        if down {
            let track = Rect { x: bx + bw - t, y: by, w: t, h: bh - if across { t } else { 0 } };
            m.bars.push(Bar { track, at: st, max: (sh - ch).max(0.0), window: ch, ..base.clone() });
        }
        if across {
            let track = Rect { x: bx, y: by + bh - t, w: bw - if down { t } else { 0 }, h: t };
            m.bars.push(Bar { down: false, track, at: sl, max: (sw - cw).max(0.0), window: cw, ..base.clone() });
        }
    }
    m
}

/// What the mouse does with a bar.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Before,
    Thumb,
    After,
}

/// The bar and part at (x, y).
pub fn at(bars: &[Bar], x: i32, y: i32) -> Option<(usize, Part)> {
    // (The last drawn is on top.)
    let (i, b) = bars.iter().enumerate().rev().find(|(_, b)| b.track.cut(b.clip).has(x, y))?;
    let along = if b.down { y - b.track.y } else { x - b.track.x };
    Some((
        i,
        match b.thumb(b.at) {
            Some((s, _)) if along < s => Part::Before,
            Some((s, n)) if along < s + n => Part::Thumb,
            Some(_) => Part::After,
            None => Part::Thumb,
        },
    ))
}

/// The rectangles to draw: the bars, the one under the mouse darker, the
/// one whose thumb is dragged at `dragged`'s place.
pub fn overlay(bars: &[Bar], hot: Option<usize>, dragged: Option<(usize, f64)>) -> Vec<embed::gl::Patch> {
    let mut v = Vec::new();
    for (i, b) in bars.iter().enumerate() {
        let track = b.track_colour.unwrap_or(0xf1f1f1);
        let thumb = b.thumb_colour.unwrap_or(0xc1c1c1);
        let drag = dragged.filter(|d| d.0 == i);
        let thumb = if drag.is_some() {
            darker(thumb, 0.62)
        } else if hot == Some(i) {
            darker(thumb, 0.85)
        } else {
            thumb
        };
        let mut put = |r: Rect, c: u32| {
            let r = r.cut(b.clip);
            if !r.empty() {
                v.push([r.x, r.y, r.w, r.h, c as i32]);
            }
        };
        put(b.track, track);
        if let Some(r) = b.thumb_rect(drag.map_or(b.at, |d| d.1)) {
            // Inset from the track's sides, the corners cut off.
            let gap = if b.thin { 1 } else { 2 };
            let r = if b.down { Rect { x: r.x + gap, w: r.w - 2 * gap, ..r } } else { Rect { y: r.y + gap, h: r.h - 2 * gap, ..r } };
            put(Rect { x: r.x + 1, w: r.w - 2, ..r }, thumb);
            put(Rect { y: r.y + 1, h: r.h - 2, ..r }, thumb);
        }
    }
    v
}

fn darker(c: u32, f: f64) -> u32 {
    let ch = |s: u32| ((((c >> s) & 255) as f64 * f) as u32) << s;
    ch(16) | ch(8) | ch(0)
}

/// A script that scrolls bar `b`'s element: by a step of `what` (an SB_
/// command), or, while its thumb is dragged, to `to`.
pub fn scroll_script(b: &Bar, what: u32, to: f64) -> Option<String> {
    let (prop, side) = if b.down { ("scrollTop", "top") } else { ("scrollLeft", "left") };
    let page = (b.window - 40.0).max(b.window * 0.5).max(20.0);
    let el = format!("(function(){{{STATE}if(!S)return;var e=S.gen=={}?S.list[{}]:null;if(!e)return;", b.list, b.index);
    Some(match what {
        SB_LINEUP | SB_LINEDOWN | SB_PAGEUP | SB_PAGEDOWN => {
            let by = match what {
                SB_LINEUP => -40.0,
                SB_LINEDOWN => 40.0,
                SB_PAGEUP => -page,
                _ => page,
            };
            format!("{el}e.scrollTo({{{side}:e.{prop}+({by}),behavior:'instant'}})}})()")
        }
        SB_SLIDERTRACK => format!("{el}S.drag=e;e.scrollTo({{{side}:{to},behavior:'instant'}})}})()"),
        SB_SLIDERPOSITION => format!("{el}S.drag=null;e.scrollTo({{{side}:{to},behavior:'instant'}})}})()"),
        _ => return None,
    })
}
