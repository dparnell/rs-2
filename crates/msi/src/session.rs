//! An install session (MsiOpenPackage): the package, its properties, the
//! directories, features and components, and the action sequences.
//!
//! The session is a state machine: [`Session::run`] performs actions until
//! one needs the outside world (a custom action in a DLL or a program, a
//! dialog), which it hands back as a [`Step`]; the caller performs it,
//! possibly calling into the session meanwhile (MsiGetProperty...), then
//! reports the result with [`Session::resume`].

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::{format, vec};

use crate::cond::{self, Env};
use crate::db::{Database, Value};
use crate::format::{self, Lookup};
use crate::host::*;
use crate::record::Record;

pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_NO_MORE_ITEMS: u32 = 259;
pub const ERROR_INSTALL_USEREXIT: u32 = 1602;
pub const ERROR_INSTALL_FAILURE: u32 = 1603;
pub const ERROR_INSTALL_SUSPEND: u32 = 1604;
pub const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;
pub const ERROR_FUNCTION_FAILED: u32 = 1627;
pub const ERROR_UNKNOWN_PRODUCT: u32 = 1605;
pub const ERROR_INSTALL_ALREADY_RUNNING: u32 = 1618;

// INSTALLSTATE_*.
pub const ST_UNKNOWN: i32 = -1;
pub const ST_ADVERTISED: i32 = 1;
pub const ST_ABSENT: i32 = 2;
pub const ST_LOCAL: i32 = 3;
pub const ST_SOURCE: i32 = 4;

// MSIRUNMODE_*.
pub const RUNMODE_ADMIN: i32 = 0;
pub const RUNMODE_ADVERTISE: i32 = 1;
pub const RUNMODE_MAINTENANCE: i32 = 2;
pub const RUNMODE_ROLLBACKENABLED: i32 = 3;
pub const RUNMODE_LOGENABLED: i32 = 4;
pub const RUNMODE_OPERATIONS: i32 = 5;
pub const RUNMODE_REBOOTATEND: i32 = 6;
pub const RUNMODE_REBOOTNOW: i32 = 7;
pub const RUNMODE_CABINET: i32 = 8;
pub const RUNMODE_SOURCESHORTNAMES: i32 = 9;
pub const RUNMODE_TARGETSHORTNAMES: i32 = 10;
pub const RUNMODE_WINDOWS9X: i32 = 12;
pub const RUNMODE_ZAWENABLED: i32 = 13;
pub const RUNMODE_SCHEDULED: i32 = 16;
pub const RUNMODE_ROLLBACK: i32 = 17;
pub const RUNMODE_COMMIT: i32 = 18;

#[derive(Debug, Clone)]
pub struct Feature {
    pub parent: String,
    pub level: i32,
    pub attributes: i32,
    pub installed: i32,
    pub action: i32,
}

#[derive(Debug, Clone)]
pub struct Component {
    pub id: String,
    pub directory: String,
    pub attributes: i32,
    pub condition: String,
    pub keypath: String,
    pub installed: i32,
    pub action: i32,
}

/// What the caller has to do for the session.
#[derive(Debug, Clone)]
pub enum Step {
    /// The action or sequence asked for has ended with this result.
    Done(u32),
    /// A custom action that needs code outside the engine.
    Custom(Custom),
    /// Show a dialog (the internal UI) and run it to its end: the result
    /// is what the dialog's EndDialog said (ERROR_SUCCESS to go on,
    /// ERROR_INSTALL_USEREXIT, ...).
    Dialog(String),
}

#[derive(Debug, Clone)]
pub struct Custom {
    pub action: String,
    /// The type, all of its bits.
    pub ty: u32,
    pub source: String,
    /// Formatted where the type wants it.
    pub target: String,
    /// The code, for DLLs and programs from the Binary table, or a script.
    pub data: Option<Vec<u8>>,
    /// For programs: the file to run, if the type names one, and the
    /// working directory.
    pub path: String,
    pub dir: String,
}

impl Custom {
    pub fn kind(&self) -> u32 {
        self.ty & 0x3f
    }
    pub fn continue_on_error(&self) -> bool {
        self.ty & 0x40 != 0
    }
    pub fn asynchronous(&self) -> bool {
        self.ty & 0x80 != 0
    }
    pub fn deferred(&self) -> bool {
        self.ty & 0x400 != 0
    }
}

/// An action list being performed: a sequence table, or one action.
#[derive(Debug, Clone)]
struct Frame {
    actions: Vec<(String, String)>,
    at: usize,
    /// The sequence table's name (for the end actions), or empty.
    table: String,
    /// The result so far.
    result: u32,
    /// The ending actions (-1, -2, -3) are running.
    ending: bool,
}

pub struct Session {
    pub db: Database,
    pub props: BTreeMap<String, String>,
    pub features: BTreeMap<String, Feature>,
    pub components: BTreeMap<String, Component>,
    /// Directory -> (target path, source path), each ending in '\'.
    pub dirs: BTreeMap<String, (String, String)>,
    /// Properties set while a dialog's controls run (internal UI).
    pub modes: BTreeMap<i32, bool>,
    stack: Vec<Frame>,
    /// Progress: ticks reported so far and the total.
    pub progress: (u64, u64),
    pub ui_level: u32,
    /// The action now running (for ActionData messages and logs).
    pub current: String,
    /// Deferred custom actions, run at InstallFinalize when this is on.
    pub scheduled: bool,
    pub costed: bool,
    pub package_path: String,
    /// The installer is a 64-bit one (its host gives VersionNT64): the
    /// registry has a 64-bit and a 32-bit view.
    pub views: bool,
    /// The package is for x64 (its Template).
    pub x64: bool,
    /// What each component's files take on disk, in 512-byte units (made
    /// when first asked for), and each feature's components.
    costs: Option<(BTreeMap<String, i32>, BTreeMap<String, Vec<String>>)>,
}

/// Environment access for conditions and formatting, with the host.
pub struct Ctx<'a> {
    pub s: &'a Session,
    pub host: Option<&'a dyn Host>,
}

impl Env for Ctx<'_> {
    fn property(&self, name: &str) -> Option<String> {
        self.s.prop(name)
    }
    fn environment(&self, name: &str) -> Option<String> {
        self.host.and_then(|h| h.environment(name))
    }
    fn feature_action(&self, n: &str) -> Option<i32> {
        self.s.features.get(n).map(|f| f.action)
    }
    fn feature_installed(&self, n: &str) -> Option<i32> {
        self.s.features.get(n).map(|f| f.installed)
    }
    fn component_action(&self, n: &str) -> Option<i32> {
        self.s.components.get(n).map(|c| c.action)
    }
    fn component_installed(&self, n: &str) -> Option<i32> {
        self.s.components.get(n).map(|c| c.installed)
    }
}

impl Lookup for Ctx<'_> {
    fn property(&self, name: &str) -> Option<String> {
        self.s.prop(name)
    }
    fn environment(&self, name: &str) -> Option<String> {
        self.host.and_then(|h| h.environment(name))
    }
    fn file(&self, key: &str, _short: bool) -> Option<String> {
        self.s.file_target(key)
    }
    fn component(&self, key: &str) -> Option<String> {
        let c = self.s.components.get(key)?;
        self.s.dirs.get(&c.directory).map(|d| d.0.clone())
    }
}

/// The long or short half of "short|long".
pub fn long_name(n: &str) -> &str {
    match n.split_once('|') {
        Some((_, l)) => l,
        None => n,
    }
}
pub fn short_name(n: &str) -> &str {
    match n.split_once('|') {
        Some((s, _)) => s,
        None => n,
    }
}

pub fn dir_path(s: &str) -> String {
    let mut s = s.to_string();
    if !s.is_empty() && !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

impl Session {
    fn costs(&mut self) -> &(BTreeMap<String, i32>, BTreeMap<String, Vec<String>>) {
        if self.costs.is_none() {
            let mut c: BTreeMap<String, i32> = BTreeMap::new();
            for r in self.db.rows("File") {
                // Whole clusters of 4 KB.
                let n = (r.int("FileSize").unwrap_or(0).max(0) as u32).div_ceil(4096) as i32 * 8;
                *c.entry(r.s("Component_").to_string()).or_default() += n;
            }
            for r in self.db.rows("ReserveCost") {
                *c.entry(r.s("Component_").to_string()).or_default() += r.int("ReserveLocal").unwrap_or(0) / 512;
            }
            let mut f: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for r in self.db.rows("FeatureComponents") {
                f.entry(r.s("Feature_").to_string()).or_default().push(r.s("Component_").to_string());
            }
            self.costs = Some((c, f));
        }
        self.costs.as_ref().unwrap()
    }

    /// What component `c` takes in `state`, in 512-byte units.
    pub fn component_cost(&mut self, c: &str, state: i32) -> i32 {
        if state == ST_LOCAL { self.costs().0.get(c).copied().unwrap_or(0) } else { 0 }
    }

    /// The same of a feature: its own components' (tree 0), with its
    /// features' (1) or its parents' (2).
    pub fn feature_cost(&mut self, f: &str, tree: i32, state: i32) -> i32 {
        let mut names = alloc::vec![f.to_string()];
        let mut i = 0;
        while i < names.len() && tree != 0 {
            let n = names[i].clone();
            i += 1;
            if tree == 1 {
                names.extend(self.features.iter().filter(|(k, x)| x.parent == n && **k != n).map(|(k, _)| k.clone()));
            } else if let Some(p) = self.features.get(&n).map(|x| x.parent.clone()).filter(|p| !p.is_empty() && !names.contains(p)) {
                names.push(p);
            }
        }
        if state != ST_LOCAL {
            return 0;
        }
        let holds: Vec<String> = {
            let fc = &self.costs().1;
            names.iter().filter_map(|n| fc.get(n)).flatten().cloned().collect()
        };
        // A component whose condition is false is not installed.
        holds.iter().filter(|c| self.components.get(*c).is_some_and(|x| x.condition.is_empty() || self.holds(None, &x.condition))).cloned().collect::<Vec<_>>().iter().fold(0i32, |a, c| a.saturating_add(self.component_cost(c, state)))
    }

    /// The states feature `f` can be put in, a bit for each INSTALLSTATE.
    pub fn valid_states(&self, f: &str) -> Option<u32> {
        let x = self.features.get(f)?;
        let a = x.attributes;
        // Local and (unless the feature says no) absent and advertised;
        // rs2 runs nothing from the source.
        let mut s = 1 << ST_LOCAL;
        if a & 0x10 == 0 {
            s |= 1 << ST_ABSENT;
        }
        if a & 8 == 0 {
            s |= 1 << ST_ADVERTISED;
        }
        Some(s)
    }

    /// A session for a package. `props` are the command line's
    /// (PROPERTY=VALUE pairs), `system` the machine's (VersionNT,
    /// ProgramFilesFolder, ...), from the host.
    pub fn new(db: Database, package_path: &str, system: &[(String, String)], props: &[(String, String)]) -> Session {
        let mut s = Session {
            db,
            props: BTreeMap::new(),
            features: BTreeMap::new(),
            components: BTreeMap::new(),
            dirs: BTreeMap::new(),
            modes: BTreeMap::new(),
            stack: Vec::new(),
            progress: (0, 0),
            ui_level: 5,
            current: String::new(),
            scheduled: false,
            costed: false,
            package_path: package_path.to_string(),
            views: system.iter().any(|p| p.0 == "VersionNT64"),
            x64: false,
            costs: None,
        };
        s.x64 = s.db.summary.platform() == crate::summary::Platform::X64;
        for (k, v) in system {
            s.props.insert(k.clone(), v.clone());
        }
        let rows: Vec<(String, String)> = s.db.rows("Property").map(|r| (r.s("Property").to_string(), r.s("Value").to_string())).collect();
        for (k, v) in rows {
            s.props.insert(k, v);
        }
        let dir = match package_path.rfind('\\') {
            Some(i) => &package_path[..=i],
            None => "",
        };
        s.props.insert("OriginalDatabase".into(), package_path.into());
        s.props.insert("DATABASE".into(), package_path.into());
        if !dir.is_empty() {
            s.props.insert("SourceDir".into(), dir.into());
            s.props.insert("SOURCEDIR".into(), dir.into());
        }
        s.props.insert("PackageCode".into(), s.db.summary.str(crate::summary::PID_REVNUMBER).to_string());
        let lang = s.props.get("ProductLanguage").cloned().unwrap_or_else(|| "1033".into());
        s.props.insert("ProductLanguage".into(), lang);
        for (k, v) in props {
            s.props.insert(k.clone(), v.clone());
        }
        s.load_features();
        s
    }

    pub fn prop(&self, name: &str) -> Option<String> {
        self.props.get(name).cloned().filter(|v| !v.is_empty())
    }
    pub fn get(&self, name: &str) -> String {
        self.props.get(name).cloned().unwrap_or_default()
    }
    pub fn set(&mut self, name: &str, value: &str) {
        if value.is_empty() {
            self.props.remove(name);
        } else {
            self.props.insert(name.to_string(), value.to_string());
        }
        // A directory's property moves the directory (MsiSetTargetPath,
        // or a property set before CostFinalize).
        if self.costed && self.dirs.contains_key(name) && !value.is_empty() {
            self.resolve_dirs();
        }
    }

    pub fn ctx<'a>(&'a self, host: Option<&'a dyn Host>) -> Ctx<'a> {
        Ctx { s: self, host }
    }
    pub fn format(&self, host: Option<&dyn Host>, text: &str) -> String {
        format::format(&self.ctx(host), None, text)
    }
    pub fn condition(&self, host: Option<&dyn Host>, text: &str) -> cond::Cond {
        cond::evaluate(&self.ctx(host), text)
    }
    pub fn holds(&self, host: Option<&dyn Host>, text: &str) -> bool {
        cond::holds(&self.ctx(host), text)
    }

    fn load_features(&mut self) {
        let fs: Vec<(String, Feature)> = self
            .db
            .rows("Feature")
            .map(|r| {
                (
                    r.s("Feature").to_string(),
                    Feature { parent: r.s("Feature_Parent").to_string(), level: r.int("Level").unwrap_or(0), attributes: r.int("Attributes").unwrap_or(0), installed: ST_UNKNOWN, action: ST_UNKNOWN },
                )
            })
            .collect();
        self.features = fs.into_iter().collect();
        let cs: Vec<(String, Component)> = self
            .db
            .rows("Component")
            .map(|r| {
                (
                    r.s("Component").to_string(),
                    Component {
                        id: r.s("ComponentId").to_string(),
                        directory: r.s("Directory_").to_string(),
                        attributes: r.int("Attributes").unwrap_or(0),
                        condition: r.s("Condition").to_string(),
                        keypath: r.s("KeyPath").to_string(),
                        installed: ST_UNKNOWN,
                        action: ST_UNKNOWN,
                    },
                )
            })
            .collect();
        self.components = cs.into_iter().collect();
    }

    /// Short names on the target (SHORTFILENAMES).
    pub fn short_target(&self) -> bool {
        self.prop("SHORTFILENAMES").is_some()
    }
    pub fn short_source(&self) -> bool {
        self.db.summary.int(crate::summary::PID_WORDCOUNT).unwrap_or(0) & 1 != 0
    }

    /// Work out every directory's target and source path (CostInitialize
    /// for sources, CostFinalize for targets; again when a directory's
    /// property changes).
    pub fn resolve_dirs(&mut self) {
        let rows: BTreeMap<String, (String, String)> = self.db.rows("Directory").map(|r| (r.s("Directory").to_string(), (r.s("Directory_Parent").to_string(), r.s("DefaultDir").to_string()))).collect();
        let short_t = self.short_target();
        let short_s = self.short_source();
        let mut done: BTreeMap<String, (String, String)> = BTreeMap::new();
        fn go(
            k: &str,
            rows: &BTreeMap<String, (String, String)>,
            props: &BTreeMap<String, String>,
            done: &mut BTreeMap<String, (String, String)>,
            short_t: bool,
            short_s: bool,
            depth: usize,
        ) -> (String, String) {
            if let Some(d) = done.get(k) {
                return d.clone();
            }
            let (parent, def) = rows.get(k).cloned().unwrap_or_default();
            let (tdef, sdef) = match def.split_once(':') {
                Some((t, s)) => (t.to_string(), s.to_string()),
                None => (def.clone(), def.clone()),
            };
            let pick = |n: &str, short: bool| -> String { if short { short_name(n).to_string() } else { long_name(n).to_string() } };
            let (tname, sname) = (pick(&tdef, short_t), pick(&sdef, short_s));
            let root = parent.is_empty() || parent == k || depth > 64;
            let (ptarget, psource) = if root { (String::new(), String::new()) } else { go(&parent, rows, props, done, short_t, short_s, depth + 1) };
            // The target: a property of the directory's name wins.
            let target = match props.get(k).filter(|v| !v.is_empty()) {
                Some(p) => dir_path(p),
                None if root => {
                    // TARGETDIR and other roots: their property, else
                    // ROOTDRIVE.
                    dir_path(props.get("ROOTDRIVE").map(|s| s.as_str()).unwrap_or("C:\\"))
                }
                None if tname == "." || tname.is_empty() => ptarget.clone(),
                None => format!("{}{}\\", ptarget, tname),
            };
            let source = if root {
                dir_path(props.get("SourceDir").map(|s| s.as_str()).unwrap_or(""))
            } else if sname == "." || sname.is_empty() {
                psource.clone()
            } else {
                format!("{}{}\\", psource, sname)
            };
            done.insert(k.to_string(), (target.clone(), source.clone()));
            (target, source)
        }
        let keys: Vec<String> = rows.keys().cloned().collect();
        for k in &keys {
            go(k, &rows, &self.props, &mut done, short_t, short_s, 0);
        }
        for (k, (t, _)) in &done {
            self.props.insert(k.clone(), t.clone());
        }
        self.dirs = done;
    }

    pub fn file_target(&self, key: &str) -> Option<String> {
        let r = self.db.rows("File").find(|r| r.s("File") == key)?;
        let c = self.components.get(r.s("Component_"))?;
        let d = self.dirs.get(&c.directory)?;
        let n = if self.short_target() { short_name(r.s("FileName")) } else { long_name(r.s("FileName")) };
        Some(format!("{}{}", d.0, n))
    }

    // ---- Sequencing ----

    /// The actions of a sequence table with sequence > 0, in order, and
    /// the ending ones (negative).
    fn sequence(&self, table: &str, ending: Option<u32>) -> Vec<(String, String)> {
        let mut v: Vec<(i32, String, String)> = self
            .db
            .rows(table)
            .filter_map(|r| {
                let n = r.int("Sequence")?;
                let keep = match ending {
                    None => n > 0,
                    Some(res) => {
                        n == match res {
                            ERROR_SUCCESS | ERROR_NO_MORE_ITEMS => -1,
                            ERROR_INSTALL_USEREXIT => -2,
                            ERROR_INSTALL_SUSPEND => -4,
                            _ => -3,
                        }
                    }
                };
                keep.then(|| (n, r.s("Action").to_string(), r.s("Condition").to_string()))
            })
            .collect();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|(_, a, c)| (a, c)).collect()
    }

    /// Start performing a sequence table.
    pub fn start_sequence(&mut self, table: &str) {
        let actions = self.sequence(table, None);
        self.stack.push(Frame { actions, at: 0, table: table.to_string(), result: ERROR_SUCCESS, ending: false });
    }

    /// Start performing one action (MsiDoAction, the top-level INSTALL).
    pub fn start_action(&mut self, name: &str) {
        self.stack.push(Frame { actions: vec![(name.to_string(), String::new())], at: 0, table: String::new(), result: ERROR_SUCCESS, ending: false });
    }

    /// How deep the stack is (a caller running a nested MsiDoAction runs
    /// until it is back at its depth).
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Run until the frames above `base` are done or something needs the
    /// caller.
    pub fn run(&mut self, host: &mut dyn Host, base: usize) -> Step {
        loop {
            if self.stack.len() <= base {
                return Step::Done(ERROR_SUCCESS);
            }
            let top = self.stack.len() - 1;
            let f = &mut self.stack[top];
            if f.at >= f.actions.len() {
                let res = f.result;
                // A sequence table's ending actions.
                if !f.table.is_empty() && !f.ending {
                    let t = f.table.clone();
                    let end = self.sequence(&t, Some(res));
                    let f = &mut self.stack[top];
                    f.ending = true;
                    if !end.is_empty() {
                        f.actions = end;
                        f.at = 0;
                        continue;
                    }
                }
                self.stack.pop();
                if self.stack.len() <= base {
                    return Step::Done(res);
                }
                // The result goes to the action that ran the sequence.
                let r = self.finish(host, res);
                if let Some(s) = r {
                    return s;
                }
                continue;
            }
            let (name, condition) = f.actions[f.at].clone();
            f.at += 1;
            let ending = f.ending;
            if !condition.is_empty() && !self.holds(Some(&*host), &condition) {
                host.log(&format!("Skipping action: {} (condition is false)", name));
                continue;
            }
            match self.perform(host, &name) {
                Some(Step::Done(r)) => {
                    if let Some(s) = self.after(host, r, ending) {
                        return s;
                    }
                }
                Some(s) => return s,
                None => {} // a sequence was pushed
            }
        }
    }

    /// The caller finished a Step (custom action, dialog) with `result`.
    pub fn resume(&mut self, host: &mut dyn Host, result: u32) -> Option<Step> {
        let ending = self.stack.last().map(|f| f.ending).unwrap_or(false);
        self.after(host, result, ending)
    }

    /// An action ended with `r`: go on, or end the frame.
    fn after(&mut self, host: &mut dyn Host, r: u32, ending: bool) -> Option<Step> {
        let name = self.current.clone();
        host.log(&format!("Action ended {}: {}. Return value {}.", self.time(), name, match r {
            ERROR_SUCCESS | ERROR_FUNCTION_NOT_CALLED => 1,
            ERROR_INSTALL_USEREXIT => 2,
            ERROR_NO_MORE_ITEMS => 1,
            _ => 3,
        }));
        let f = self.stack.last_mut()?;
        match r {
            ERROR_SUCCESS | ERROR_FUNCTION_NOT_CALLED => None,
            ERROR_NO_MORE_ITEMS => {
                // Skip the rest of the sequence, successfully.
                f.at = f.actions.len();
                None
            }
            _ => {
                if !ending {
                    f.result = r;
                    f.at = f.actions.len();
                }
                None
            }
        }
    }

    /// A nested sequence (pushed by an action like ExecuteAction) ended.
    fn finish(&mut self, host: &mut dyn Host, res: u32) -> Option<Step> {
        let ending = self.stack.last().map(|f| f.ending).unwrap_or(false);
        self.after(host, res, ending)
    }

    fn time(&self) -> &'static str {
        "0:00:00"
    }

    /// Perform an action: a standard one (inside), a custom one (maybe
    /// handed out), a dialog. None when a sequence was pushed.
    fn perform(&mut self, host: &mut dyn Host, name: &str) -> Option<Step> {
        self.current = name.to_string();
        // A dialog shown from a sequence.
        if self.db.rows("Dialog").any(|r| r.s("Dialog") == name) {
            if self.ui_level < 5 {
                return Some(Step::Done(ERROR_SUCCESS));
            }
            host.log(&format!("Action start {}: {} (dialog).", self.time(), name));
            return Some(Step::Dialog(name.to_string()));
        }
        let ca = self.db.rows("CustomAction").find(|r| r.s("Action") == name).map(|r| (r.int("Type").unwrap_or(0) as u32, r.s("Source").to_string(), r.s("Target").to_string()));
        let text = self.db.rows("ActionText").find(|r| r.s("Action") == name).map(|r| r.s("Description").to_string()).unwrap_or_default();
        let mut rec = Record::new(3);
        rec.fields[1] = Value::Str(name.to_string());
        rec.fields[2] = Value::Str(self.format(Some(&*host), &text));
        let tmpl = self.db.rows("ActionText").find(|r| r.s("Action") == name).map(|r| r.s("Template").to_string()).unwrap_or_default();
        rec.fields[3] = Value::Str(tmpl);
        host.message(MSG_ACTIONSTART, &rec);
        host.log(&format!("Action start {}: {}.", self.time(), name));
        if let Some((ty, source, target)) = ca {
            return Some(self.custom(host, name, ty, &source, &target));
        }
        crate::actions::standard(self, host, name)
    }

    fn custom(&mut self, host: &mut dyn Host, name: &str, ty: u32, source: &str, target: &str) -> Step {
        let kind = ty & 0x3f;
        let in_script = ty & 0x400 != 0;
        // Rollback actions never run (an install that fails stays as it
        // is); commit actions run like deferred ones.
        if in_script && ty & 0x100 != 0 && ty & 0x200 == 0 {
            host.log(&format!("Skipping rollback action {}", name));
            return Step::Done(ERROR_SUCCESS);
        }
        if in_script {
            // Deferred: CustomActionData is the property of the action's
            // name.
            let data = self.get(name);
            self.props.insert("CustomActionData".into(), data);
        }
        let h = Some(&*host);
        let mut c = Custom { action: name.to_string(), ty, source: source.to_string(), target: String::new(), data: None, path: String::new(), dir: String::new() };
        match kind {
            // Set a property / a directory.
            51 => {
                let v = self.format(h, target);
                let src = self.format(h, source);
                host.log(&format!("PROPERTY CHANGE: {} = '{}'", src, v));
                self.set(&src, &v);
                return Step::Done(ERROR_SUCCESS);
            }
            35 => {
                let v = self.format(h, target);
                let v = if v.contains(':') || v.starts_with('\\') { dir_path(&v) } else { format!("{}{}", self.get("TARGETDIR"), dir_path(&v)) };
                self.set(source, &v);
                if !self.costed {
                    self.props.insert(source.to_string(), v);
                } else {
                    self.resolve_dirs();
                }
                return Step::Done(ERROR_SUCCESS);
            }
            // An error message, and the install fails.
            19 => {
                let text = self.error_text(target);
                let mut r = Record::new(0);
                r.fields[0] = Value::Str(self.format(h, &text));
                host.message(MSG_ERROR | 0x10, &r);
                return Step::Done(ERROR_INSTALL_FAILURE);
            }
            // Code from the Binary table: a DLL (1), a program (2), JScript
            // (5), VBScript (6).
            1 | 2 | 5 | 6 => {
                c.data = self.db.rows("Binary").find(|r| r.s("Name") == source).and_then(|r| self.db.stream(r.get("Data")).map(|d| d.to_vec()));
                if c.data.is_none() {
                    host.log(&format!("custom action {}: no Binary {}", name, source));
                    return Step::Done(ERROR_INSTALL_FAILURE);
                }
                c.target = if kind == 2 { self.format(h, target) } else { target.to_string() };
            }
            // An installed file: a DLL (17), a program (18), scripts (21, 22).
            17 | 18 | 21 | 22 => {
                c.path = self.file_target(source).unwrap_or_default();
                c.target = if kind == 18 { self.format(h, target) } else { target.to_string() };
            }
            // A program in a directory (34), from a property (50).
            34 => {
                c.dir = self.dirs.get(source).map(|d| d.0.clone()).unwrap_or_else(|| self.format(h, &format!("[{}]", source)));
                c.target = self.format(h, target);
            }
            50 => {
                c.path = self.get(source);
                c.target = self.format(h, target);
            }
            // Inline scripts (37, 38) and scripts from properties (53, 54).
            37 | 38 => c.data = Some(target.as_bytes().to_vec()),
            53 | 54 => c.data = Some(self.get(source).into_bytes()),
            _ => {
                host.log(&format!("custom action {}: type {} not supported", name, ty));
                return Step::Done(if ty & 0x40 != 0 { ERROR_SUCCESS } else { ERROR_INSTALL_FAILURE });
            }
        }
        self.modes.insert(RUNMODE_SCHEDULED, in_script);
        Step::Custom(c)
    }

    /// The Error table's text for a number (or the text itself).
    pub fn error_text(&self, t: &str) -> String {
        if let Ok(n) = t.trim().parse::<i32>() {
            if let Some(r) = self.db.rows("Error").find(|r| r.int("Error") == Some(n)) {
                return r.s("Message").to_string();
            }
        }
        t.to_string()
    }

    /// Send a numbered error/warning with fields, formatted with the
    /// Error table's template.
    pub fn error(&self, host: &mut dyn Host, kind: u32, num: i32, fields: &[&str]) -> i32 {
        let mut r = Record::new(fields.len() + 1);
        r.fields[1] = Value::Int(num);
        for (i, f) in fields.iter().enumerate() {
            r.fields[i + 2] = Value::Str(f.to_string());
        }
        let tmpl = self.db.rows("Error").find(|x| x.int("Error") == Some(num)).map(|x| x.s("Message").to_string());
        let text = match tmpl {
            Some(t) => format::format(&self.ctx(Some(&*host)), Some(&r), &t),
            None => {
                let mut s = format!("Error {}.", num);
                for f in fields {
                    s.push(' ');
                    s.push_str(f);
                }
                s
            }
        };
        r.fields[0] = Value::Str(text.clone());
        host.log(&text);
        host.message(kind, &r)
    }

    /// MsiGetMode.
    pub fn mode(&self, m: i32) -> bool {
        match m {
            RUNMODE_MAINTENANCE => self.prop("Installed").is_some(),
            RUNMODE_SOURCESHORTNAMES => self.short_source(),
            RUNMODE_TARGETSHORTNAMES => self.short_target(),
            RUNMODE_CABINET => self.db.summary.int(crate::summary::PID_WORDCOUNT).unwrap_or(0) & 2 != 0,
            RUNMODE_LOGENABLED => true,
            _ => self.modes.get(&m).copied().unwrap_or(false),
        }
    }
}
