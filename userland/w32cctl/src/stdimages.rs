//! COMCTL32's standard toolbar images (TB_ADDBITMAP or TB_LOADIMAGES
//! with HINST_COMMCTRL): the standard set (STD_CUT ... STD_PRINT), the
//! view set (VIEW_LARGEICONS ... VIEW_VIEWMENU) and the history set
//! (HIST_BACK ... HIST_VIEWTREE), small (16 x 16) and large (24 x 24).
//! These are rs2's own drawings, in the same places as Windows' (a
//! program asks for them by index); the large ones are the small ones
//! scaled up.

use alloc::vec::Vec;

use crate::win::*;

/// 16 rows of 16: '.' is transparent, the rest colours (`colour`).
type Art = [&'static str; 16];

fn colour(c: u8) -> u32 {
    match c {
        b'k' => 0x000000,
        b'w' => 0xffffff,
        b'g' => 0xc8c8c8,
        b'd' => 0x808080,
        b'y' => 0xffff00,
        b'o' => 0x808000,
        b'b' => 0x0000ff,
        b'n' => 0x000080,
        b'r' => 0xff0000,
        b'm' => 0x800000,
        b'e' => 0x008000,
        b'l' => 0x00ff00,
        b'c' => 0x00ffff,
        b't' => 0x008080,
        _ => 0,
    }
}

const CUT: Art = [
    "................",
    "....k.....k.....",
    "....k.....k.....",
    "....k.....k.....",
    ".....k...k......",
    ".....k...k......",
    "......k.k.......",
    ".......k........",
    "......k.k.......",
    "....nnn.nnn.....",
    "...n..n.n..n....",
    "...n..n.n..n....",
    "...n..n.n..n....",
    "....nn...nn.....",
    "................",
    "................",
];

const COPY: Art = [
    "................",
    ".kkkkkk.........",
    ".kwwwwkk........",
    ".kwkkwkwk.......",
    ".kwwwwkkkkkkk...",
    ".kwkkkkwwwwwkk..",
    ".kwwwwkwkkkwkwk.",
    ".kwkkkkwwwwwkkkk",
    ".kwwwwkwkkkkwwwk",
    ".kkkkkkwwwwwwwwk",
    "......kwkkkkkkwk",
    "......kwwwwwwwwk",
    "......kwkkkkkkwk",
    "......kwwwwwwwwk",
    "......kkkkkkkkkk",
    "................",
];

const PASTE: Art = [
    "....kkkkkk......",
    ".oookyyyykooo...",
    ".ookkkkkkkkoo...",
    ".oooooooooooo...",
    ".oooookkkkkkkkk.",
    ".oooookwwwwwwwk.",
    ".oooookwkkkkkwk.",
    ".oooookwwwwwwwk.",
    ".oooookwkkkkkwk.",
    ".oooookwwwwwwwk.",
    ".oooookwkkkkkwk.",
    ".oooookwwwwwwwk.",
    ".oooookwkkkwwwk.",
    ".......kkkkkkkk.",
    "................",
    "................",
];

const UNDO: Art = [
    "................",
    "................",
    "....b...........",
    "...bb...........",
    "..bbbbbbbbb.....",
    ".bbbbbbbbbbb....",
    "..bbb......bb...",
    "...bb.......bb..",
    "....b........b..",
    ".............b..",
    ".............b..",
    "............bb..",
    "..........bbb...",
    "........bbb.....",
    "................",
    "................",
];

const DELETE: Art = [
    "................",
    "................",
    "..rr........rr..",
    "..rrr......rrr..",
    "...rrr....rrr...",
    "....rrr..rrr....",
    ".....rrrrrr.....",
    "......rrrr......",
    "......rrrr......",
    ".....rrrrrr.....",
    "....rrr..rrr....",
    "...rrr....rrr...",
    "..rrr......rrr..",
    "..rr........rr..",
    "................",
    "................",
];

const FILENEW: Art = [
    "................",
    "...kkkkkkk......",
    "...kwwwwwkk.....",
    "...kwwwwwkwk....",
    "...kwwwwwkkkk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kwwwwwwwwk...",
    "...kkkkkkkkkk...",
    "................",
];

const FILEOPEN: Art = [
    "................",
    "................",
    "................",
    ".kkkk...........",
    "kyyyyk..........",
    "kyyyyykkkkkkk...",
    "kyyyyyyyyyyyk...",
    "kyyykkkkkkkkkkkk",
    "kyyykooooooooook",
    "kyykooooooooook.",
    "kykooooooooook..",
    "kkooooooooook...",
    "kkkkkkkkkkkkk...",
    "................",
    "................",
    "................",
];

const FILESAVE: Art = [
    "................",
    ".nnnnnnnnnnnnnn.",
    ".nnwwwwwwwwwwnn.",
    ".nnwwwwwwwwwwnn.",
    ".nnwwwwwwwwwwnn.",
    ".nnwwwwwwwwwwnn.",
    ".nnnnnnnnnnnnnn.",
    ".nnnnnnnnnnnnnn.",
    ".nnnggggggggnnn.",
    ".nnnggddggggnnn.",
    ".nnnggddggggnnn.",
    ".nnnggddggggnnn.",
    ".nnnggggggggnnn.",
    ".nnnnnnnnnnnnnn.",
    "................",
    "................",
];

const PRINTPRE: Art = [
    "................",
    ".kkkkkkkkk......",
    ".kwwwwwwwk......",
    ".kwkkkkkwk......",
    ".kwwwwwwwk......",
    ".kwkkkkkwk......",
    ".kwwwwkkkkk.....",
    ".kwwwkwwwwwk....",
    ".kwwkwwbwwwwk...",
    ".kwwkwbwwwwwk...",
    ".kwwkwwwwwwwk...",
    ".kwwkwwwwwwwk...",
    ".kkkkkwwwwwk....",
    "......kkkkkkk...",
    "...........kkk..",
    "............kkk.",
];

const PROPERTIES: Art = [
    "................",
    ".kkkkkkkkkkkkkk.",
    ".knnnnnnnnnnnnk.",
    ".kkkkkkkkkkkkkk.",
    ".kwwwwwwwwwwwwk.",
    ".kwkkwwkkkkkkwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwkkwwkkkkwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwkkwwkkkkkwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwkkwwkkkwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kkkkkkkkkkkkkk.",
    "................",
    "................",
];

const HELP: Art = [
    "................",
    ".....nnnnnn.....",
    "....nn....nn....",
    "....nn....nn....",
    "..........nn....",
    ".........nn.....",
    "........nn......",
    ".......nn.......",
    ".......nn.......",
    ".......nn.......",
    "................",
    ".......nn.......",
    ".......nn.......",
    "................",
    "................",
    "................",
];

const FIND: Art = [
    "................",
    "....kkkkk.......",
    "...kwwwwwk......",
    "..kwwcwwwwk.....",
    "..kwcwwwwwk.....",
    "..kwwwwwwwk.....",
    "..kwwwwwwwk.....",
    "..kwwwwwwwk.....",
    "...kwwwwwk......",
    "....kkkkkdd.....",
    "..........ddd...",
    "...........ddd..",
    "............ddd.",
    ".............dd.",
    "................",
    "................",
];

const REPLACE: Art = [
    "................",
    "...nn...........",
    "..n..n..........",
    "..nnnn....r.....",
    "..n..n....rr....",
    "..n..n.rrrrrr...",
    "..........rr....",
    "..........r.....",
    ".........eee....",
    ".........e..e...",
    ".........eee....",
    ".........e..e...",
    ".........eee....",
    "................",
    "................",
    "................",
];

const PRINT: Art = [
    "................",
    "....kkkkkkk.....",
    "....kwwwwwk.....",
    "....kwkkkwk.....",
    "....kwwwwwk.....",
    "..kkkkkkkkkkk...",
    ".kgggggggggggk..",
    ".kgggggggggllk..",
    ".kgggggggggggk..",
    ".kkkkkkkkkkkkk..",
    ".kdkwwwwwwwkdk..",
    "..kkwkkkkkwkk...",
    "....kwwwwwk.....",
    "....kkkkkkk.....",
    "................",
    "................",
];

const LARGEICONS: Art = [
    "................",
    ".nnnnn...nnnnn..",
    ".nbbbn...nbbbn..",
    ".nbbbn...nbbbn..",
    ".nnnnn...nnnnn..",
    "................",
    ".kkkkk...kkkkk..",
    "................",
    ".nnnnn...nnnnn..",
    ".nbbbn...nbbbn..",
    ".nbbbn...nbbbn..",
    ".nnnnn...nnnnn..",
    "................",
    ".kkkkk...kkkkk..",
    "................",
    "................",
];

const SMALLICONS: Art = [
    "................",
    ".nn.kkkk.nn.kkk.",
    ".nn......nn.....",
    "................",
    ".nn.kkkk.nn.kkk.",
    ".nn......nn.....",
    "................",
    ".nn.kkkk.nn.kkk.",
    ".nn......nn.....",
    "................",
    ".nn.kkkk.nn.kkk.",
    ".nn......nn.....",
    "................",
    "................",
    "................",
    "................",
];

const LIST: Art = [
    "................",
    ".nn.kkkkkk......",
    ".nn.............",
    "................",
    ".nn.kkkkkkkk....",
    ".nn.............",
    "................",
    ".nn.kkkkk.......",
    ".nn.............",
    "................",
    ".nn.kkkkkkk.....",
    ".nn.............",
    "................",
    ".nn.kkkkkk......",
    ".nn.............",
    "................",
];

const DETAILS: Art = [
    "................",
    ".kkkkkkkkkkkkkk.",
    "................",
    ".nn.kkkk.kk.kkk.",
    "................",
    ".nn.kkk..kk.kk..",
    "................",
    ".nn.kkkkk.k.kkk.",
    "................",
    ".nn.kk...kk.kk..",
    "................",
    ".nn.kkkk.kk.kkk.",
    "................",
    "................",
    "................",
    "................",
];

const SORTNAME: Art = [
    "................",
    "..nn.......b....",
    ".n..n......b....",
    ".nnnn......b....",
    ".n..n......b....",
    ".n..n......b....",
    "...........b....",
    ".nnnn......b....",
    "....n......b....",
    "...n.....bbbbb..",
    "..n.......bbb...",
    ".nnnn......b....",
    "................",
    "................",
    "................",
    "................",
];

const SORTSIZE: Art = [
    "................",
    "...........b....",
    ".kk........b....",
    ".kk........b....",
    "...........b....",
    ".kkkk......b....",
    ".kkkk......b....",
    "...........b....",
    ".kkkkkk..bbbbb..",
    ".kkkkkk...bbb...",
    "...........b....",
    ".kkkkkkkk.......",
    ".kkkkkkkk.......",
    "................",
    "................",
    "................",
];

const SORTDATE: Art = [
    "................",
    ".kkkkkkk...b....",
    ".krrrrrk...b....",
    ".kkkkkkk...b....",
    ".kwkwkwk...b....",
    ".kkkkkkk...b....",
    ".kwkwkwk...b....",
    ".kkkkkkk...b....",
    ".kwkwkwk.bbbbb..",
    ".kkkkkkk..bbb...",
    "...........b....",
    "................",
    "................",
    "................",
    "................",
    "................",
];

const SORTTYPE: Art = [
    "................",
    "..rr.......b....",
    ".rrrr......b....",
    "..rr.......b....",
    "...........b....",
    ".eeee......b....",
    ".eeee......b....",
    "...........b....",
    "..n......bbbbb..",
    ".nnn......bbb...",
    "nnnnn......b....",
    "................",
    "................",
    "................",
    "................",
    "................",
];

const PARENTFOLDER: Art = [
    "................",
    "................",
    ".kkkk...........",
    "kyyyyk..........",
    "kyyyykkkkkkkk...",
    "kyyyyyyyyyyyk...",
    "kyyyyyynyyyyk...",
    "kyyyyynnnyyyk...",
    "kyyyynnnnnyyk...",
    "kyyyyyynyyyyk...",
    "kyyyyyynyyyyk...",
    "kyyyyyynnnnyk...",
    "kyyyyyyyyyyyk...",
    "kkkkkkkkkkkkk...",
    "................",
    "................",
];

const NETCONNECT: Art = [
    "................",
    "................",
    ".kkkkkkkkkkkkk..",
    ".kgggggggggggk..",
    ".kggggggggglgk..",
    ".kkkkkkkkkkkkk..",
    "......kk........",
    "......kk........",
    "......kk........",
    ".....kkkk.......",
    "....keeeek......",
    ".....kkkk.......",
    "......kk........",
    "......kk........",
    "...kkkkkkkk.....",
    "................",
];

const NETDISCONNECT: Art = [
    "................",
    "................",
    ".kkkkkkkkkkkkk..",
    ".kgggggggggggk..",
    ".kggggggggggrk..",
    ".kkkkkkkkkkkkk..",
    "......kk........",
    "......kk..r...r.",
    "...........r.r..",
    "............r...",
    "....kkkk...r.r..",
    "....kkkk..r...r.",
    "......kk........",
    "......kk........",
    "...kkkkkkkk.....",
    "................",
];

const NEWFOLDER: Art = [
    ".............y..",
    "...........y.y.y",
    ".kkkk.......yyy.",
    "kyyyyk.....yyyyy",
    "kyyyykkkkkk.yyy.",
    "kyyyyyyyyyyk.y.y",
    "kyyyyyyyyyyk....",
    "kyyyyyyyyyyk....",
    "kyyyyyyyyyyk....",
    "kyyyyyyyyyyk....",
    "kyyyyyyyyyyk....",
    "kkkkkkkkkkkk....",
    "................",
    "................",
    "................",
    "................",
];

const VIEWMENU: Art = [
    "................",
    "................",
    ".nnnnn..........",
    ".nbbbn..........",
    ".nbbbn...kkkkk..",
    ".nnnnn....kkk...",
    "...........k....",
    ".kkkkk..........",
    "................",
    ".nnnnn..........",
    ".nbbbn..........",
    ".nbbbn..........",
    ".nnnnn..........",
    "................",
    ".kkkkk..........",
    "................",
];

const BACK: Art = [
    "................",
    "................",
    "................",
    ".....e..........",
    "....ee..........",
    "...eleeeeeeeee..",
    "..ellllllllllle.",
    ".elllllllllllle.",
    "..ellllllllllle.",
    "...eleeeeeeeee..",
    "....ee..........",
    ".....e..........",
    "................",
    "................",
    "................",
    "................",
];

const FAVORITES: Art = [
    "................",
    ".......k........",
    "......kyk.......",
    "......kyk.......",
    ".....kyyyk......",
    "kkkkkyyyyykkkkk.",
    ".kyyyyyyyyyyyk..",
    "..kyyyyyyyyyk...",
    "...kyyyyyyyk....",
    "...kyyyyyyyk....",
    "..kyyyykyyyyk...",
    "..kyyyk.kyyyk...",
    ".kyyk.....kyyk..",
    ".kkk.......kkk..",
    "................",
    "................",
];

/// Laid over FAVORITES for ADDTOFAVORITES.
const PLUS: Art = [
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
    "............e...",
    "............e...",
    "..........eeeee.",
    "............e...",
    "............e...",
    "................",
    "................",
];

const VIEWTREE: Art = [
    "................",
    ".nnn............",
    ".nbn............",
    ".nnn............",
    "..k.............",
    "..k..nnn........",
    "..kkknbn........",
    "..k..nnn........",
    "..k.............",
    "..k..nnn........",
    "..kkknbn........",
    ".....nnn........",
    "................",
    "................",
    "................",
    "................",
];

/// An image: 16 x 16 colour bytes (b'.' transparent).
type Img = [[u8; 16]; 16];

fn img(a: &Art) -> Img {
    let mut m = [[b'.'; 16]; 16];
    for (y, row) in a.iter().enumerate() {
        for (x, c) in row.bytes().take(16).enumerate() {
            m[y][x] = c;
        }
    }
    m
}

fn mirror(a: &Art) -> Img {
    let mut m = img(a);
    for row in m.iter_mut() {
        row.reverse();
    }
    m
}

fn over(a: &Art, b: &Art) -> Img {
    let mut m = img(a);
    let o = img(b);
    for y in 0..16 {
        for x in 0..16 {
            if o[y][x] != b'.' {
                m[y][x] = o[y][x];
            }
        }
    }
    m
}

/// A set's images, by the standard bitmap's number (IDB_STD_*,
/// IDB_VIEW_*, IDB_HIST_*: small and large alike; the old monochrome
/// numbers as the colour ones).
fn set(id: usize) -> Option<Vec<Img>> {
    Some(match id >> 2 {
        0 => alloc::vec![
            img(&CUT),
            img(&COPY),
            img(&PASTE),
            img(&UNDO),
            mirror(&UNDO),
            img(&DELETE),
            img(&FILENEW),
            img(&FILEOPEN),
            img(&FILESAVE),
            img(&PRINTPRE),
            img(&PROPERTIES),
            img(&HELP),
            img(&FIND),
            img(&REPLACE),
            img(&PRINT),
        ],
        1 => alloc::vec![
            img(&LARGEICONS),
            img(&SMALLICONS),
            img(&LIST),
            img(&DETAILS),
            img(&SORTNAME),
            img(&SORTSIZE),
            img(&SORTDATE),
            img(&SORTTYPE),
            img(&PARENTFOLDER),
            img(&NETCONNECT),
            img(&NETDISCONNECT),
            img(&NEWFOLDER),
            img(&VIEWMENU),
        ],
        2 => alloc::vec![img(&BACK), mirror(&BACK), img(&FAVORITES), over(&FAVORITES, &PLUS), img(&VIEWTREE)],
        _ => return None,
    })
}

/// The size of a set's images: 24 for the large ones (odd numbers).
pub fn size(id: usize) -> i32 {
    if id & 1 != 0 { 24 } else { 16 }
}

/// A standard set as a strip bitmap and its mask (1: transparent), its
/// image size and count.
pub fn load(id: usize) -> Option<(u32, u32, i32, u32)> {
    let imgs = set(id)?;
    let s = size(id);
    let n = imgs.len() as i32;
    let w = s * n;
    let mut px = alloc::vec![0u32; (w * s) as usize];
    let mut mask = alloc::vec![true; (w * s) as usize];
    for (k, m) in imgs.iter().enumerate() {
        for y in 0..s {
            for x in 0..s {
                // Scaled up from 16 for the large set.
                let c = m[(y * 16 / s) as usize][(x * 16 / s) as usize];
                if c != b'.' {
                    let i = (y * w + k as i32 * s + x) as usize;
                    px[i] = colour(c);
                    mask[i] = false;
                }
            }
        }
    }
    Some((make_bitmap(w, s, &px), make_mono(w, s, &mask), s, n as u32))
}
