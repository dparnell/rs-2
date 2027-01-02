//! Who may use the cameras. A site that was allowed to stays so until the
//! browser ends or the user takes it back; a page that was refused does until
//! it is loaded again. Servo's own notes of permissions are not asked for
//! cameras: they know pages only, and a page that was allowed once could
//! switch the camera on again after the user switched it off.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

use crate::lock;

/// A page that uses a camera or wants to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Page {
    /// The document (Servo's pipeline).
    pub page: String,
    /// The tab.
    pub view: String,
    /// Its origin; `None` for one that is the same as no other, such as a
    /// file's: that is allowed only as itself.
    pub site: Option<String>,
}

#[derive(Default)]
struct Rights {
    sites: HashSet<String>,
    pages: HashMap<String, bool>,
    /// Questions on their way to the user.
    asked: VecDeque<Page>,
}

static RIGHTS: LazyLock<Mutex<Rights>> = LazyLock::new(Mutex::default);

/// What was answered, if it was.
pub fn allowed(p: &Page) -> Option<bool> {
    let r = lock(&RIGHTS);
    match r.pages.get(&p.page) {
        Some(a) => Some(*a),
        None => p.site.as_ref().is_some_and(|s| r.sites.contains(s)).then_some(true),
    }
}

pub fn answer(p: &Page, yes: bool) {
    let mut r = lock(&RIGHTS);
    match &p.site {
        Some(s) if yes => {
            r.sites.insert(s.clone());
            r.pages.remove(&p.page);
        }
        _ => {
            r.pages.insert(p.page.clone(), yes);
        }
    }
}

/// The user took it back from the page, and from its site.
pub(crate) fn revoke(p: &Page) {
    let mut r = lock(&RIGHTS);
    if let Some(s) = &p.site {
        r.sites.remove(s);
    }
    r.pages.insert(p.page.clone(), false);
}

/// Every site has to ask again.
pub fn forget_all() {
    let mut r = lock(&RIGHTS);
    r.sites.clear();
    r.pages.retain(|_, yes| !*yes);
}

pub(crate) fn page_gone(page: &str) {
    lock(&RIGHTS).pages.remove(page);
}

/// Said before a question goes to the browser through Servo, which passes on
/// only the tab: the tab can show another page before the question is there.
pub fn ask(p: &Page) {
    lock(&RIGHTS).asked.push_back(p.clone());
}

/// Who asked, in the order of the questions.
pub fn asked(view: &str) -> Option<Page> {
    let mut r = lock(&RIGHTS);
    let i = r.asked.iter().position(|p| p.view == view)?;
    r.asked.remove(i)
}
