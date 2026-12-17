//! rs2's own icons for the desktop shell (RS2SHELL.EXE): drives, the
//! Drives and Command Prompts folders, command prompts, shutdown, the
//! minimized window viewer and the window list. Drawn from simple shapes
//! in the style of `sysptr`, at 32 x 32 and 16 x 16; nothing here is
//! copied from IBM's.

use gpi::icon::{rgb, Image};

use crate::sysptr::{self, Pen, BLACK, DARK, FACE, GREY, NAVY, WHITE};

pub const HARD_DISK: u32 = 1;
pub const CD_ROM: u32 = 2;
pub const DRIVES: u32 = 3;
pub const SHUTDOWN: u32 = 4;
pub const PROMPT_WINDOW: u32 = 5;
pub const PROMPT_FULL_SCREEN: u32 = 6;
pub const PROMPTS: u32 = 7;
pub const MINIMIZED: u32 = 8;
pub const WINDOW_LIST: u32 = 9;
pub const DESKTOP: u32 = 10;
/// The Assistance Center folder (a lifebuoy).
pub const ASSISTANCE: u32 = 11;
/// The Information folder (a folder with an "i").
pub const INFO_FOLDER: u32 = 12;
/// The Help Index and Glossary (a help book).
pub const INDEX: u32 = 13;
/// Internet objects (a globe).
pub const INTERNET: u32 = 14;
/// Find (a magnifying glass).
pub const FIND: u32 = 15;
/// The LaunchPad (a bar of buttons).
pub const LAUNCHPAD: u32 = 16;
/// The Keyboard object (a keyboard).
pub const KEYBOARD: u32 = 17;
/// The Mouse object (a mouse).
pub const MOUSE: u32 = 18;
/// The Sound object (a loudspeaker).
pub const SOUND: u32 = 19;
/// The Color Palette (a painter's palette).
pub const COLOR_PALETTE: u32 = 20;
/// The Scheme Palette (windows in different colours).
pub const SCHEME_PALETTE: u32 = 21;
/// The System object (a computer).
pub const SYSTEM: u32 = 22;
/// The Font Palette (letters on a page).
pub const FONT_PALETTE: u32 = 23;
/// The Shredder (a shredder with strips coming out).
pub const SHREDDER: u32 = 24;
/// The Network folder (computers on a cable).
pub const NETWORK: u32 = 25;
/// A printer.
pub const PRINTER: u32 = 26;
/// The System Clock.
pub const CLOCK: u32 = 27;
/// The Connections folder (a folder with a plug).
pub const CONNECTIONS: u32 = 28;
/// The Printers folder (a folder with a printer).
pub const PRINTERS: u32 = 29;
/// Highest icon id.
/// The WarpCenter: a bar across the top of a screen.
pub const WARPCENTER: u32 = 30;
/// Lockup: a padlock.
pub const LOCKUP: u32 = 31;
/// A WarpCenter tray: a row of small objects on a ledge.
pub const TRAY: u32 = 32;
/// Running on battery.
pub const BATTERY: u32 = 33;
/// On external power: a plug.
pub const PLUG: u32 = 34;
/// The WarpCenter's mail indicator, no new mail: a pale envelope.
pub const MAIL: u32 = 35;
/// New mail delivered: an envelope with a stamp and an address.
pub const MAIL_NEW: u32 = 36;
/// The Command Prompts and Printers folders with a view open.
pub const PROMPTS_OPEN: u32 = 37;
pub const PRINTERS_OPEN: u32 = 38;
pub const LAST: u32 = 38;

const SILVER: u32 = 0xffe0_e0e8;

fn hard_disk(p: &mut Pen, dx: f64, dy: f64, s: f64) {
    let (x0, y0) = (dx, dy);
    let r = |x: f64, y: f64| (x0 + x * s, y0 + y * s);
    let (a, b) = (r(2.0, 9.0), r(30.0, 22.0));
    p.rect(a.0, a.1, b.0, b.1, FACE);
    let (c, d) = (r(2.0, 9.0), r(30.0, 13.0));
    p.rect(c.0, c.1, d.0, d.1, rgb(0x9a9aa2));
    p.frame(a.0, a.1, b.0, b.1, DARK);
    let (e, f) = (r(5.0, 16.0), r(20.0, 17.0));
    p.rect(e.0, e.1, f.0, f.1, DARK);
    let led = r(25.5, 16.5);
    p.disc(led.0, led.1, 1.8 * s.max(0.6), rgb(0x30d040), rgb(0x107020));
}

/// A small folder (12 x 9) at (x, y).
fn folder_at(p: &mut Pen, x: f64, y: f64) {
    p.polygon(&[(x, y), (x + 9.0, y), (x + 9.0, y + 7.0), (x + 4.0, y + 7.0), (x + 3.0, y + 8.5), (x, y + 8.5)], rgb(0xf0c040), rgb(0x806020));
}

fn folder(p: &mut Pen) {
    p.polygon(&[(2.0, 4.0), (30.0, 4.0), (30.0, 24.0), (14.0, 24.0), (12.0, 27.0), (3.0, 27.0), (2.0, 25.0)], rgb(0xf0c040), rgb(0x806020));
    p.rect(3.0, 21.5, 29.0, 22.5, rgb(0xc09030));
}

/// A window: frame, title bar and a client of the given colour.
fn window(p: &mut Pen, x0: f64, y0: f64, x1: f64, y1: f64, client: u32) {
    p.rect(x0, y0, x1, y1, FACE);
    p.frame(x0, y0, x1, y1, DARK);
    let t = (y1 - y0) / 6.0;
    p.rect(x0 + 1.0, y1 - t - 1.0, x1 - 1.0, y1 - 1.0, NAVY);
    p.rect(x0 + 2.0, y0 + 2.0, x1 - 2.0, y1 - t - 2.0, client);
}

fn printer(p: &mut Pen, dx: f64, dy: f64, s: f64) {
    let r = |x: f64, y: f64| (dx + x * s, dy + y * s);
    let (a, b) = (r(8.0, 16.0), r(24.0, 28.0));
    p.rect(a.0, a.1, b.0, b.1, WHITE);
    p.frame(a.0, a.1, b.0, b.1, DARK);
    let (c, d) = (r(2.0, 6.0), r(30.0, 18.0));
    p.rect(c.0, c.1, d.0, d.1, FACE);
    p.frame(c.0, c.1, d.0, d.1, DARK);
    let (e, f) = (r(7.0, 3.0), r(25.0, 9.0));
    p.rect(e.0, e.1, f.0, f.1, WHITE);
    p.frame(e.0, e.1, f.0, f.1, DARK);
    let led = r(26.0, 14.0);
    p.disc(led.0, led.1, 1.3 * s.max(0.6), rgb(0x30d040), rgb(0x107020));
}

fn computer(p: &mut Pen, x: f64, y: f64) {
    p.rect(x, y, x + 11.0, y + 9.0, FACE);
    p.frame(x, y, x + 11.0, y + 9.0, DARK);
    p.rect(x + 1.5, y + 2.0, x + 9.5, y + 7.5, rgb(0x2e6e8e));
    p.rect(x + 3.0, y - 2.0, x + 8.0, y, GREY);
}

fn prompt_text(p: &mut Pen, cx: f64, cy: f64, h: f64) {
    p.glyph(b'>', cx, cy, h, rgb(0xd0d0d0));
    p.rect(cx + h * 0.55, cy - h * 0.5, cx + h * 1.25, cy - h * 0.5 + h * 0.2, rgb(0xd0d0d0));
}

fn draw(id: u32, size: i32) -> Option<Image> {
    let mut p = Pen::new(size);
    match id {
        HARD_DISK => hard_disk(&mut p, 0.0, 0.0, 1.0),
        CD_ROM => {
            p.disc(16.0, 16.0, 14.0, SILVER, DARK);
            p.disc(16.0, 16.0, 10.0, rgb(0xc8d8f0), rgb(0xb0c0e0));
            p.disc(16.0, 16.0, 5.0, rgb(0xa0a0a8), DARK);
            p.disc(16.0, 16.0, 2.2, WHITE, DARK);
            p.line((9.0, 23.0), (12.5, 19.5), 1.5, WHITE);
        }
        DRIVES => {
            folder(&mut p);
            hard_disk(&mut p, 6.0, 1.0, 0.65);
        }
        SHUTDOWN => {
            p.disc(16.0, 16.0, 14.5, rgb(0xc03028), DARK);
            p.disc(16.0, 15.0, 8.5, WHITE, WHITE);
            p.disc(16.0, 15.0, 6.0, rgb(0xc03028), rgb(0xc03028));
            p.rect(13.0, 18.0, 19.0, 26.0, rgb(0xc03028));
            p.line((16.0, 15.5), (16.0, 25.0), 3.0, WHITE);
        }
        PROMPT_WINDOW => {
            window(&mut p, 2.0, 4.0, 30.0, 28.0, BLACK);
            prompt_text(&mut p, 9.0, 14.0, 8.0);
        }
        PROMPT_FULL_SCREEN => {
            // A monitor on a stand.
            p.rect(12.0, 3.0, 20.0, 6.0, GREY);
            p.rect(8.0, 2.0, 24.0, 3.5, DARK);
            p.rect(2.0, 6.0, 30.0, 29.0, FACE);
            p.frame(2.0, 6.0, 30.0, 29.0, DARK);
            p.rect(4.0, 8.0, 28.0, 27.0, BLACK);
            prompt_text(&mut p, 9.0, 17.0, 8.0);
        }
        PROMPTS => {
            folder(&mut p);
            window(&mut p, 9.0, 5.0, 25.0, 19.0, BLACK);
            p.glyph(b'>', 13.0, 10.5, 5.0, rgb(0xd0d0d0));
        }
        PROMPTS_OPEN => {
            sysptr::open_folder(&mut p);
            window(&mut p, 10.0, 3.0, 25.0, 16.0, BLACK);
            p.glyph(b'>', 14.0, 7.5, 5.0, rgb(0xd0d0d0));
        }
        PRINTERS_OPEN => {
            sysptr::open_folder(&mut p);
            printer(&mut p, 8.0, 1.0, 0.55);
        }
        MINIMIZED => {
            window(&mut p, 2.0, 4.0, 30.0, 28.0, WHITE);
            for (i, c) in [rgb(0x2050c0), rgb(0x20a060), rgb(0xd09020)].into_iter().enumerate() {
                let x = 5.0 + i as f64 * 8.0;
                p.rect(x, 8.0, x + 6.0, 14.0, c);
                p.frame(x, 8.0, x + 6.0, 14.0, DARK);
                p.rect(x, 16.0, x + 6.0, 17.0, GREY);
            }
        }
        WINDOW_LIST => {
            window(&mut p, 2.0, 4.0, 30.0, 28.0, WHITE);
            p.rect(5.0, 18.0, 27.0, 21.0, NAVY);
            for k in 0..3 {
                let y = 7.0 + k as f64 * 4.0;
                p.rect(5.0, y, 24.0, y + 1.5, GREY);
            }
        }
        ASSISTANCE => {
            // A lifebuoy: red with four white bands, a "?" in its middle.
            let red = rgb(0xd03828);
            p.disc(16.0, 16.0, 14.5, red, DARK);
            for (dx, dy) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                p.line((16.0 + dx * 6.0, 16.0 + dy * 6.0), (16.0 + dx * 10.5, 16.0 + dy * 10.5), 5.0, WHITE);
            }
            p.disc(16.0, 16.0, 7.0, rgb(0x2050c0), DARK);
            p.glyph(b'?', 16.0, 16.0, 9.0, WHITE);
        }
        INFO_FOLDER => {
            folder(&mut p);
            p.disc(16.0, 12.5, 7.0, rgb(0x2050c0), DARK);
            p.glyph(b'i', 16.0, 12.5, 9.0, WHITE);
        }
        INDEX => {
            // A closed book (blue cover, white pages) with a "?".
            p.rect(7.0, 3.0, 26.0, 7.0, WHITE);
            p.frame(7.0, 3.0, 26.0, 7.0, DARK);
            p.rect(5.0, 5.0, 24.0, 29.0, rgb(0x2050c0));
            p.frame(5.0, 5.0, 24.0, 29.0, DARK);
            p.rect(7.0, 5.0, 8.0, 29.0, rgb(0x103080));
            p.glyph(b'?', 16.0, 17.0, 12.0, WHITE);
        }
        INTERNET => {
            // A globe: blue sea, green land, meridians and parallels.
            let sea = rgb(0x3070d0);
            p.disc(16.0, 16.0, 14.0, sea, DARK);
            let land = rgb(0x40a040);
            p.disc(11.0, 19.0, 5.0, land, land);
            p.disc(20.0, 10.0, 4.5, land, land);
            p.disc(22.0, 22.0, 3.0, land, land);
            for y in [9.0, 16.0, 23.0] {
                p.line((4.0, y), (28.0, y), 0.8, rgb(0xd0e0f0));
            }
            p.line((16.0, 2.5), (16.0, 29.5), 0.8, rgb(0xd0e0f0));
        }
        FIND => {
            p.line((19.0, 13.0), (28.0, 4.0), 4.0, rgb(0x806020));
            p.disc(13.0, 19.0, 9.5, rgb(0x404040), DARK);
            p.disc(13.0, 19.0, 7.0, rgb(0xc8e0f8), rgb(0xa0c0e0));
            p.line((9.0, 22.0), (12.0, 25.0), 1.5, WHITE);
        }
        WARPCENTER => {
            // A screen with a bar along its top, buttons and a clock on it.
            p.rect(2.0, 4.0, 30.0, 28.0, rgb(0x3a7aa8));
            p.frame(2.0, 4.0, 30.0, 28.0, DARK);
            p.rect(3.0, 21.0, 29.0, 27.0, FACE);
            p.rect(3.0, 20.0, 29.0, 21.0, DARK);
            for (i, c) in [rgb(0x2050c0), rgb(0x20a060), rgb(0xd09020)].into_iter().enumerate() {
                let x = 4.5 + i as f64 * 5.0;
                p.rect(x, 22.0, x + 3.5, 26.0, c);
            }
            p.rect(22.0, 22.0, 28.0, 26.0, BLACK);
            p.rect(23.0, 23.5, 27.0, 24.5, rgb(0x30d040));
        }
        LOCKUP => {
            // The shackle: two legs and an arch over them.
            let arch = [(11.0, 16.0), (11.0, 23.0), (12.5, 26.5), (16.0, 28.0), (19.5, 26.5), (21.0, 23.0), (21.0, 16.0)];
            for w in arch.windows(2) {
                p.line(w[0], w[1], 3.0, rgb(0x707880));
            }
            p.rect(6.0, 3.0, 26.0, 17.0, rgb(0xd8b030));
            p.frame(6.0, 3.0, 26.0, 17.0, rgb(0x705010));
            p.disc(16.0, 11.5, 2.2, DARK, DARK);
            p.rect(15.2, 6.0, 16.8, 11.0, DARK);
        }
        TRAY => {
            p.polygon(&[(1.0, 6.0), (31.0, 6.0), (27.0, 11.0), (5.0, 11.0)], rgb(0xb08850), rgb(0x604020));
            p.rect(6.0, 11.0, 13.0, 20.0, rgb(0x2050c0));
            p.frame(6.0, 11.0, 13.0, 20.0, DARK);
            folder_at(&mut p, 15.0, 11.0);
            p.disc(26.0, 15.0, 3.5, rgb(0xd03828), DARK);
        }
        BATTERY => {
            p.rect(3.0, 9.0, 27.0, 23.0, WHITE);
            p.frame(3.0, 9.0, 27.0, 23.0, DARK);
            p.rect(27.0, 13.0, 30.0, 19.0, DARK);
            p.rect(5.0, 11.0, 19.0, 21.0, rgb(0x30a040));
        }
        MAIL | MAIL_NEW => {
            // An envelope (as IBM's: dark blue edge, white, a red stamp
            // and blue address lines when there is new mail).
            let new = id == MAIL_NEW;
            let (edge, face) = if new { (rgb(0x000080), WHITE) } else { (rgb(0x808890), rgb(0xe8e8e8)) };
            p.rect(3.0, 7.0, 29.0, 25.0, face);
            p.frame(3.0, 7.0, 29.0, 25.0, edge);
            p.frame(4.0, 8.0, 28.0, 24.0, edge);
            if new {
                p.rect(22.0, 18.0, 26.0, 22.0, rgb(0xff0000));
                p.rect(7.0, 20.0, 10.0, 22.0, rgb(0x0000ff));
                p.rect(11.0, 13.0, 21.0, 14.0, rgb(0x0000ff));
                p.rect(11.0, 10.5, 21.0, 11.5, rgb(0x0000ff));
            } else {
                // The flap.
                p.line((4.5, 23.5), (16.0, 15.0), 1.0, edge);
                p.line((16.0, 15.0), (27.5, 23.5), 1.0, edge);
            }
        }
        PLUG => {
            p.line((10.0, 22.0), (10.0, 29.0), 2.5, DARK);
            p.line((22.0, 22.0), (22.0, 29.0), 2.5, DARK);
            p.polygon(&[(5.0, 22.0), (27.0, 22.0), (27.0, 14.0), (20.0, 8.0), (12.0, 8.0), (5.0, 14.0)], rgb(0x404850), BLACK);
            p.line((16.0, 8.0), (16.0, 2.0), 3.0, BLACK);
        }
        LAUNCHPAD => {
            // A bar of buttons with a drawer open above one.
            p.rect(2.0, 6.0, 30.0, 16.0, FACE);
            p.frame(2.0, 6.0, 30.0, 16.0, DARK);
            for (i, c) in [rgb(0x2050c0), rgb(0x20a060), rgb(0xd09020)].into_iter().enumerate() {
                let x = 5.0 + i as f64 * 8.5;
                p.rect(x, 8.5, x + 6.0, 13.5, c);
                p.frame(x, 8.5, x + 6.0, 13.5, DARK);
            }
            p.rect(12.5, 17.0, 21.5, 28.0, WHITE);
            p.frame(12.5, 17.0, 21.5, 28.0, DARK);
            p.rect(14.5, 23.0, 19.5, 26.0, rgb(0xc03028));
            p.rect(14.5, 19.0, 19.5, 22.0, rgb(0x2050c0));
        }
        KEYBOARD => {
            p.rect(1.0, 8.0, 31.0, 22.0, FACE);
            p.frame(1.0, 8.0, 31.0, 22.0, DARK);
            for row in 0..3 {
                let y = 17.5 - row as f64 * 3.5;
                for k in 0..8 {
                    let x = 3.5 + k as f64 * 3.2 + if row == 1 { 1.0 } else { 0.0 };
                    p.rect(x, y, x + 2.4, y + 2.4, WHITE);
                }
            }
            p.rect(9.0, 10.0, 23.0, 12.0, WHITE);
            p.line((16.0, 22.0), (16.0, 29.0), 1.2, DARK);
        }
        MOUSE => {
            p.disc(16.0, 13.0, 9.0, WHITE, DARK);
            p.rect(7.5, 13.0, 24.5, 21.0, WHITE);
            p.disc(16.0, 20.0, 8.5, WHITE, DARK);
            p.rect(8.0, 13.0, 24.0, 20.0, WHITE);
            p.line((7.5, 13.0), (7.5, 20.0), 1.0, DARK);
            p.line((24.5, 13.0), (24.5, 20.0), 1.0, DARK);
            p.line((8.0, 18.0), (24.0, 18.0), 1.0, DARK);
            p.line((16.0, 18.0), (16.0, 28.0), 1.0, DARK);
            p.line((16.0, 28.0), (20.0, 31.0), 1.0, DARK);
        }
        SOUND => {
            p.rect(4.0, 12.0, 10.0, 20.0, GREY);
            p.frame(4.0, 12.0, 10.0, 20.0, DARK);
            for i in 0..8 {
                let t = i as f64;
                p.line((10.0 + t, 12.0 - t), (10.0 + t, 20.0 + t), 1.2, GREY);
            }
            p.line((10.0, 12.0), (17.0, 5.0), 1.0, DARK);
            p.line((10.0, 20.0), (17.0, 27.0), 1.0, DARK);
            p.line((17.0, 5.0), (17.0, 27.0), 1.0, DARK);
            for (r, x) in [(4.0, 21.0), (7.0, 25.0)] {
                p.line((x, 16.0 - r), (x + 2.0, 16.0), 1.2, NAVY);
                p.line((x + 2.0, 16.0), (x, 16.0 + r), 1.2, NAVY);
            }
        }
        COLOR_PALETTE => {
            p.disc(16.0, 16.0, 14.0, rgb(0xd8b070), DARK);
            p.disc(21.0, 10.0, 3.5, rgb(0xa0a0a0), rgb(0xa0a0a0));
            for (x, y, c) in [(9.0, 17.0, 0xd03828), (12.0, 24.0, 0xe0c020), (19.0, 25.0, 0x20a060), (24.0, 19.0, 0x2050c0), (10.0, 10.0, 0x8040a0)] {
                p.disc(x, y, 3.0, rgb(c), DARK);
            }
        }
        SCHEME_PALETTE => {
            for (i, (title, body)) in [(0x000080u32, 0xffffffu32), (0x6e3c64, 0xfaf5f0), (0x00ffff, 0x000000)].into_iter().enumerate() {
                let o = i as f64 * 5.0;
                let (l, b, r, t) = (2.0 + o, 2.0 + o, 20.0 + o, 18.0 + o);
                p.rect(l, b, r, t, rgb(body));
                p.rect(l, t - 4.0, r, t, rgb(title));
                p.frame(l, b, r, t, DARK);
            }
        }
        FONT_PALETTE => {
            // A page with large and small letters.
            p.rect(5.0, 2.0, 27.0, 30.0, WHITE);
            p.frame(5.0, 2.0, 27.0, 30.0, DARK);
            p.glyph(b'A', 12.0, 21.0, 13.0, NAVY);
            p.glyph(b'a', 21.0, 22.0, 9.0, rgb(0xc03028));
            for k in 0..3 {
                let y = 6.0 + k as f64 * 3.0;
                p.rect(8.0, y, 24.0, y + 1.2, GREY);
            }
        }
        SYSTEM => {
            // A computer: a screen on a box.
            p.rect(3.0, 3.0, 29.0, 9.0, FACE);
            p.frame(3.0, 3.0, 29.0, 9.0, DARK);
            p.rect(20.0, 5.0, 26.0, 6.5, DARK);
            p.rect(13.0, 9.0, 19.0, 11.0, GREY);
            window(&mut p, 5.0, 11.0, 27.0, 29.0, rgb(0x2e6e8e));
        }
        SHREDDER => {
            // Paper going into a shredder, strips falling out below.
            p.rect(9.0, 18.0, 23.0, 30.0, WHITE);
            p.frame(9.0, 18.0, 23.0, 30.0, DARK);
            for k in 0..3 {
                let y = 21.0 + k as f64 * 3.0;
                p.rect(11.0, y, 21.0, y + 1.0, GREY);
            }
            p.rect(3.0, 12.0, 29.0, 20.0, rgb(0x505860));
            p.frame(3.0, 12.0, 29.0, 20.0, DARK);
            p.rect(7.0, 17.0, 25.0, 18.0, BLACK);
            for k in 0..5 {
                let x = 9.0 + k as f64 * 3.2;
                p.rect(x, 2.0 + (k % 2) as f64 * 2.0, x + 1.8, 12.0, WHITE);
                p.frame(x, 2.0 + (k % 2) as f64 * 2.0, x + 1.8, 12.0, GREY);
            }
        }
        NETWORK => {
            p.line((4.0, 6.0), (28.0, 6.0), 1.5, DARK);
            for (x, y) in [(2.0, 18.0), (19.0, 18.0)] {
                p.line((x + 5.5, y - 2.0), (x + 5.5, 6.0), 1.2, DARK);
                computer(&mut p, x, y);
            }
            p.line((16.0, 10.0), (16.0, 6.0), 1.2, DARK);
            computer(&mut p, 10.5, 8.5);
        }
        PRINTER => printer(&mut p, 0.0, 0.0, 1.0),
        CLOCK => {
            p.disc(16.0, 16.0, 14.5, rgb(0x2050c0), DARK);
            p.disc(16.0, 16.0, 12.0, WHITE, rgb(0x103080));
            // sin of 0, 30, ..., 330 degrees.
            const SIN: [f64; 12] = [0.0, 0.5, 0.866, 1.0, 0.866, 0.5, 0.0, -0.5, -0.866, -1.0, -0.866, -0.5];
            for k in 0..12 {
                let (s, c) = (SIN[k], SIN[(k + 3) % 12]);
                p.line((16.0 + s * 9.5, 16.0 + c * 9.5), (16.0 + s * 11.0, 16.0 + c * 11.0), 1.2, DARK);
            }
            p.line((16.0, 16.0), (16.0, 25.0), 1.6, DARK);
            p.line((16.0, 16.0), (22.0, 13.0), 2.0, DARK);
            p.disc(16.0, 16.0, 1.3, rgb(0xc03028), rgb(0xc03028));
        }
        CONNECTIONS => {
            folder(&mut p);
            // A plug with its cable.
            p.rect(11.0, 9.0, 21.0, 17.0, FACE);
            p.frame(11.0, 9.0, 21.0, 17.0, DARK);
            p.rect(13.0, 17.0, 14.5, 21.0, SILVER);
            p.rect(17.5, 17.0, 19.0, 21.0, SILVER);
            p.line((16.0, 9.0), (16.0, 5.0), 1.6, DARK);
        }
        PRINTERS => {
            folder(&mut p);
            printer(&mut p, 7.0, 3.0, 0.6);
        }
        DESKTOP => {
            p.rect(2.0, 5.0, 30.0, 27.0, rgb(0x2e6e8e));
            p.frame(2.0, 5.0, 30.0, 27.0, DARK);
            let small = sysptr::icon(sysptr::SPTR_FOLDER, (size / 3).max(6))?;
            let off = (size as f64 * 0.16) as i32;
            for y in 0..small.h {
                for x in 0..small.w {
                    let v = small.at(x, y);
                    if v != gpi::icon::TRANSPARENT {
                        p.img.set(off + x, size - off - small.h + y - size / 10, v);
                    }
                }
            }
        }
        _ => return None,
    }
    Some(p.img)
}

/// Icon `id` as (32 x 32 image, 16 x 16 mini image).
pub fn icon(id: u32) -> Option<(Image, Image)> {
    Some((draw(id, sysptr::SIZE)?, draw(id, sysptr::MINI)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_drawn() {
        for id in 1..=LAST {
            let (a, b) = icon(id).unwrap_or_else(|| panic!("icon {id}"));
            assert_eq!((a.w, a.h, b.w, b.h), (32, 32, 16, 16));
            assert!(!a.is_blank() && !b.is_blank(), "icon {id} blank");
        }
        assert!(icon(LAST + 1).is_none());
        assert_ne!(icon(HARD_DISK).unwrap().0, icon(CD_ROM).unwrap().0);
    }

    /// `cargo test -p pmwin shellicons -- --ignored`: the icons on a grey
    /// sheet, magnified, as rs2-shellicons.ppm in the temporary directory.
    #[test]
    #[ignore]
    fn write_sheet() {
        extern crate std;
        let z = 3;
        let cell = 34 * z + 18 * z;
        let n = LAST as i32;
        let (w, h) = (cell * n, 36 * z);
        let mut px = std::vec![0x00a0_a0a0u32; (w * h) as usize];
        for id in 1..=LAST {
            let (big, mini) = icon(id).unwrap();
            let x0 = (id as i32 - 1) * cell;
            for (img, x0) in [(&big, x0), (&mini, x0 + 34 * z)] {
                for y in 0..img.h {
                    for x in 0..img.w {
                        let c = img.at(x, y);
                        if c == gpi::icon::TRANSPARENT {
                            continue;
                        }
                        for dy in 0..z {
                            for dx in 0..z {
                                let (sx, sy) = (x0 + x * z + dx, (img.h - 1 - y) * z + dy + z);
                                px[(sy * w + sx) as usize] = c & 0xffffff;
                            }
                        }
                    }
                }
            }
        }
        let mut out = std::format!("P6\n{w} {h}\n255\n").into_bytes();
        for c in px {
            out.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8]);
        }
        std::fs::write(std::env::temp_dir().join("rs2-shellicons.ppm"), out).unwrap();
    }
}
