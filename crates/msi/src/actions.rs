//! The standard actions.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::format;

use crate::db::Value;
use crate::host::*;
use crate::record::Record;
use crate::session::*;

/// Where rs2 keeps what is installed (the layout is rs2's own; programs go
/// through the API): one key per product, under it the values below and
/// Features\NAME = state, Components\NAME = path.
pub const PRODUCTS: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\Products";
pub const UPGRADE_CODES: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UpgradeCodes";
/// Qualified components (PublishComponents): a key per category GUID, a
/// value per qualifier: [product code, component GUID, application data].
pub const QUALIFIED: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\QualifiedComponents";
pub const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

fn s(v: &str) -> RegVal {
    RegVal::Sz(v.to_string())
}

/// Perform a standard action. None when it pushed a sequence.
pub fn standard(se: &mut Session, host: &mut dyn Host, name: &str) -> Option<Step> {
    let r = match name {
        "INSTALL" => return install(se),
        "ExecuteAction" => {
            // The features the UI chose go to the execute sequence's
            // costing (as Windows' client passes them to its server).
            if se.costed && se.ui_level >= 4 {
                let mut add = Vec::new();
                let mut rem = Vec::new();
                for (n, f) in &se.features {
                    if f.action == ST_LOCAL {
                        add.push(n.clone());
                    } else if f.action == ST_ABSENT && f.installed == ST_LOCAL {
                        rem.push(n.clone());
                    }
                }
                if !add.is_empty() {
                    se.set("ADDLOCAL", &add.join(","));
                }
                if !rem.is_empty() {
                    se.set("REMOVE", &rem.join(","));
                }
            }
            se.start_sequence(if se.get("EXECUTEACTION").is_empty() || se.get("EXECUTEACTION") == "INSTALL" { "InstallExecuteSequence" } else { "AdminExecuteSequence" });
            return None;
        }
        "LaunchConditions" => launch_conditions(se, host),
        "AppSearch" => app_search(se, host),
        "FindRelatedProducts" => find_related(se, host),
        "CostInitialize" => {
            se.set("CostingComplete", "0");
            se.resolve_dirs();
            ERROR_SUCCESS
        }
        "FileCost" => ERROR_SUCCESS,
        "CostFinalize" => cost_finalize(se, host),
        "InstallValidate" => {
            // Progress total: one tick per byte of files to install.
            let total: u64 = files_to_install(se).iter().map(|f| f.size as u64).sum();
            se.progress = (0, total);
            let mut r = Record::new(4);
            r.fields[1] = Value::Int(0); // reset
            r.fields[2] = Value::Int(total.min(i32::MAX as u64) as i32);
            r.fields[3] = Value::Int(0);
            r.fields[4] = Value::Int(0);
            host.message(MSG_PROGRESS, &r);
            ERROR_SUCCESS
        }
        "InstallInitialize" => {
            se.scheduled = true;
            ERROR_SUCCESS
        }
        "InstallFinalize" => {
            se.scheduled = false;
            ERROR_SUCCESS
        }
        "CreateFolders" => create_folders(se, host),
        "InstallFiles" => match install_files(se, host) {
            ERROR_SUCCESS => publish_assemblies(se, host),
            e => e,
        },
        "DuplicateFiles" => duplicate_files(se, host),
        "RemoveFiles" => {
            unpublish_assemblies(se, host);
            remove_files(se, host)
        }
        "RemoveFolders" => remove_folders(se, host),
        "WriteRegistryValues" => batched(se, host, |se, host| write_registry(se, host, true)),
        "RemoveRegistryValues" => batched(se, host, |se, host| write_registry(se, host, false)),
        "WriteIniValues" => write_ini(se, host, true),
        "RemoveIniValues" => write_ini(se, host, false),
        "WriteEnvironmentStrings" => environment(se, host, true),
        "RemoveEnvironmentStrings" => environment(se, host, false),
        "CreateShortcuts" => shortcuts(se, host, true),
        "RemoveShortcuts" => shortcuts(se, host, false),
        "SelfRegModules" => self_reg(se, host, true),
        "RegisterFonts" => register_fonts(se, host, true),
        "PublishComponents" => batched(se, host, |se, host| publish_components(se, host, true)),
        "UnpublishComponents" => batched(se, host, |se, host| publish_components(se, host, false)),
        "UnregisterFonts" => register_fonts(se, host, false),
        "SelfUnregModules" => self_reg(se, host, false),
        "RegisterProduct" | "PublishProduct" => batched(se, host, |se, host| register_product(se, host)),
        "PublishFeatures" => batched(se, host, |se, host| publish_features(se, host)),
        "ProcessComponents" => batched(se, host, |se, host| process_components(se, host)),
        "RemoveExistingProducts" => remove_existing(se, host),
        "ValidateProductID" => {
            if se.prop("ProductID").is_none() {
                let pid = se.get("PIDKEY");
                if !pid.is_empty() {
                    se.set("ProductID", &pid);
                }
            }
            ERROR_SUCCESS
        }
        "SetODBCFolders" | "MigrateFeatureStates" | "AllocateRegistrySpace" | "IsolateComponents" | "ResolveSource" | "ScheduleReboot" | "ForceReboot"
        | "DisableRollback" | "InstallAdminPackage" | "InstallSFPCatalogFile" | "InstallExecute" | "InstallExecuteAgain" | "BindImage" | "PatchFiles"
        | "MoveFiles" | "RemoveDuplicateFiles" | "RegisterUser" | "UnpublishFeatures" | "MsiPublishAssemblies"
        | "MsiUnpublishAssemblies" | "RegisterComPlus"
        | "UnregisterComPlus" | "InstallODBC" | "RemoveODBC" | "SetAllUsers" | "MsiConfigureServices" | "MsiInstallDRM" | "MsiUnpublishAssembly" | "CreateUserAccounts" => {
            host.log(&format!("{}: nothing to do on rs2", name));
            ERROR_SUCCESS
        }
        "InstallServices" => install_services(se, host),
        "StopServices" => control_services(se, host, 2),
        "DeleteServices" => control_services(se, host, 8),
        "StartServices" => control_services(se, host, 1),
        "RegisterClassInfo" => batched(se, host, |se, host| class_info(se, host, true)),
        "UnregisterClassInfo" => batched(se, host, |se, host| class_info(se, host, false)),
        "RegisterProgIdInfo" => batched(se, host, |se, host| progid_info(se, host, true)),
        "UnregisterProgIdInfo" => batched(se, host, |se, host| progid_info(se, host, false)),
        "RegisterExtensionInfo" => batched(se, host, |se, host| extension_info(se, host, true)),
        "UnregisterExtensionInfo" => batched(se, host, |se, host| extension_info(se, host, false)),
        "RegisterMIMEInfo" => batched(se, host, |se, host| mime_info(se, host, true)),
        "UnregisterMIMEInfo" => batched(se, host, |se, host| mime_info(se, host, false)),
        "RegisterTypeLibraries" => type_libraries(se, host, true),
        "UnregisterTypeLibraries" => type_libraries(se, host, false),
        "UnregisterProduct" => batched(se, host, |se, host| unregister_product(se, host)),
        "CCPSearch" => ccp_search(se, host, false),
        "RMCCPSearch" => ccp_search(se, host, true),
        _ => {
            host.log(&format!("{}: unknown action", name));
            ERROR_FUNCTION_NOT_CALLED
        }
    };
    Some(Step::Done(r))
}

/// An action that writes much to the registry.
fn batched(se: &mut Session, host: &mut dyn Host, f: impl FnOnce(&mut Session, &mut dyn Host) -> u32) -> u32 {
    host.reg_batch(true);
    let r = f(se, host);
    host.reg_batch(false);
    r
}

/// The top-level INSTALL: the UI sequence (if the UI is full or reduced),
/// whose ExecuteAction runs the execute sequence; else the execute
/// sequence alone.
fn install(se: &mut Session) -> Option<Step> {
    // UILevel: what the sequences' conditions see of the UI's level (2
    // none, 3 basic, 4 reduced, 5 full; Oracle's JDK package waits for its
    // bootstrapper only at 2).
    se.props.insert("UILevel".into(), alloc::format!("{}", se.ui_level));
    if se.ui_level >= 4 && se.db.table("InstallUISequence").is_some_and(|t| !t.rows.is_empty()) {
        se.start_sequence("InstallUISequence");
    } else {
        se.start_sequence("InstallExecuteSequence");
    }
    None
}

fn launch_conditions(se: &mut Session, host: &mut dyn Host) -> u32 {
    let rows: Vec<(String, String)> = se.db.rows("LaunchCondition").map(|r| (r.s("Condition").to_string(), r.s("Description").to_string())).collect();
    for (c, d) in rows {
        if !se.holds(Some(&*host), &c) {
            let text = se.format(Some(&*host), &d);
            host.log(&format!("LaunchCondition failed: {} ({})", c, text));
            let mut r = Record::new(0);
            r.fields[0] = Value::Str(text);
            host.message(MSG_ERROR | 0x10, &r);
            return ERROR_INSTALL_FAILURE;
        }
    }
    ERROR_SUCCESS
}

fn root_of(se: &Session, r: i32) -> u32 {
    match r {
        0 => HKCR,
        1 => HKCU,
        2 => HKLM,
        3 => HKU,
        _ => {
            if se.get("ALLUSERS").is_empty() {
                HKCU
            } else {
                HKLM
            }
        }
    }
}

/// Whether a component is a 64-bit one (msidbComponentAttributes64bit).
fn is64(se: &Session, comp: &str) -> bool {
    se.components.get(comp).is_some_and(|c| c.attributes & 256 != 0)
}

/// The registry view a component's keys go to, for a root key (0 when the
/// installer is a 32-bit one: there is one view).
fn view(se: &Session, comp: &str) -> u32 {
    match (se.views, is64(se, comp)) {
        (false, _) => 0,
        (true, true) => VIEW64,
        (true, false) => VIEW32,
    }
}

/// HKLM for the Uninstall key: a 32-bit package's is in the 32-bit view.
fn uninstall_root(se: &Session) -> u32 {
    if se.views && !se.x64 { HKLM | VIEW32 } else { HKLM }
}

fn app_search(se: &mut Session, host: &mut dyn Host) -> u32 {
    let rows: Vec<(String, String)> = se.db.rows("AppSearch").map(|r| (r.s("Property").to_string(), r.s("Signature_").to_string())).collect();
    for (prop, sig) in rows {
        if let Some(v) = locate(se, host, &sig, 0) {
            host.log(&format!("AppSearch: Property: {}, Signature: {}, value {}", prop, sig, v));
            se.set(&prop, &v);
        }
    }
    ERROR_SUCCESS
}

/// CCPSearch (RMCCPSearch: `removable`): is a qualifying product for an
/// upgrade there? CCP_Success = 1 if one of the CCPSearch table's
/// signatures is found. CCPSearch looks where the locators say on this
/// machine; RMCCPSearch only below the drive the user picked (CCP_DRIVE,
/// the locators whose parent it is).
fn ccp_search(se: &mut Session, host: &mut dyn Host, removable: bool) -> u32 {
    let sigs: Vec<String> = se.db.rows("CCPSearch").map(|r| r.s("Signature_").to_string()).collect();
    for sig in sigs {
        let v = if removable {
            let drive = se.get("CCP_DRIVE");
            if drive.is_empty() {
                break;
            }
            let rows: Vec<(String, u32)> = se.db.rows("DrLocator").filter(|r| r.s("Signature_") == sig && r.s("Parent") == "CCP_DRIVE").map(|r| (r.s("Path").to_string(), r.int("Depth").unwrap_or(0) as u32)).collect();
            rows.into_iter().find_map(|(path, depth)| {
                let path = se.format(Some(&*host), &path);
                let dir = format!("{}{}", dir_path(&drive), path.trim_start_matches('\\'));
                find_below(se, host, &sig, &dir_path(&dir), depth)
            })
        } else {
            locate(se, host, &sig, 0)
        };
        if let Some(v) = v {
            host.log(&format!("{}: found {} at {}", if removable { "RMCCPSearch" } else { "CCPSearch" }, sig, v));
            se.set("CCP_Success", "1");
            return ERROR_SUCCESS;
        }
    }
    host.log(&format!("{}: no qualifying product found", if removable { "RMCCPSearch" } else { "CCPSearch" }));
    ERROR_SUCCESS
}

/// Parse "8.9.9999" as a file version (missing parts 0).
fn parse_version(v: &str) -> Option<u64> {
    let mut n = 0u64;
    let mut parts = 0;
    for p in v.trim().split('.') {
        if parts == 4 {
            return None;
        }
        n = n << 16 | p.trim().parse::<u16>().ok()? as u64;
        parts += 1;
    }
    Some(n << (16 * (4 - parts)))
}

/// Does a file match a Signature table row (versions and sizes; dates and
/// languages are not checked)?
fn matches(se: &Session, host: &mut dyn Host, sig: &str, path: &str, size: Option<u64>) -> bool {
    let Some(r) = se.db.rows("Signature").find(|r| r.s("Signature") == sig) else { return false };
    let (minv, maxv) = (r.s("MinVersion").to_string(), r.s("MaxVersion").to_string());
    let (mins, maxs) = (r.int("MinSize"), r.int("MaxSize"));
    if let Some(size) = size {
        if mins.map_or(false, |m| size < m as u32 as u64) || maxs.map_or(false, |m| size > m as u32 as u64) {
            return false;
        }
    }
    if !minv.is_empty() || !maxv.is_empty() {
        let Some(v) = host.file_version(path) else { return false };
        if parse_version(&minv).map_or(false, |m| v < m) || parse_version(&maxv).map_or(false, |m| v > m) {
            return false;
        }
    }
    true
}

/// The Signature table's file name of a signature (None: a directory
/// signature).
fn sig_file(se: &Session, sig: &str) -> Option<String> {
    se.db.rows("Signature").find(|r| r.s("Signature") == sig).map(|r| long_name(r.s("FileName")).to_string())
}

/// Look for a signature in a directory (`dir` ends in \\) and `depth`
/// levels of subdirectories: a file signature's file path, or for a
/// directory signature the directory.
fn find_below(se: &Session, host: &mut dyn Host, sig: &str, dir: &str, depth: u32) -> Option<String> {
    let file = sig_file(se, sig);
    let mut todo = alloc::vec![(dir.to_string(), 0u32)];
    let mut seen = 0usize;
    while let Some((d, lvl)) = todo.pop() {
        seen += 1;
        if seen > 20_000 {
            break;
        }
        let entries = host.list_dir(&d);
        match &file {
            Some(f) => {
                if let Some((n, _, size)) = entries.iter().find(|e| !e.1 && e.0.eq_ignore_ascii_case(f)) {
                    let p = format!("{}{}", d, n);
                    if matches(se, host, sig, &p, Some(*size)) {
                        return Some(p);
                    }
                }
                // A system DLL the host has without a file (.NET 4's
                // package looks for WINDOWSCODECS.DLL): its version alone.
                if lvl == 0 && d.eq_ignore_ascii_case(&se.get("SystemFolder")) {
                    let p = format!("{}{}", d, f);
                    if host.file_version(&p).is_some() && matches(se, host, sig, &p, None) {
                        return Some(p);
                    }
                }
                // Without a listing (a host that has none): the file itself.
                if entries.is_empty() && lvl == 0 {
                    let p = format!("{}{}", d, f);
                    if host.exists(&p) && matches(se, host, sig, &p, None) {
                        return Some(p);
                    }
                }
            }
            None => {
                if host.exists(&d) {
                    return Some(d);
                }
            }
        }
        if lvl < depth {
            for (n, isdir, _) in entries.iter().rev() {
                if *isdir && n != "." && n != ".." {
                    todo.push((format!("{}{}\\", d, n), lvl + 1));
                }
            }
        }
    }
    None
}

/// Find a signature through its locators (RegLocator, CompLocator,
/// IniLocator, DrLocator, in that order): the file's path for a file
/// signature (the Signature table), else the directory or value.
/// `nest` guards DrLocator parent chains.
fn locate(se: &Session, host: &mut dyn Host, sig: &str, nest: u32) -> Option<String> {
    if nest > 8 {
        return None;
    }
    let is_file = sig_file(se, sig).is_some();
    // A path a locator gave: for a file signature a directory to look in
    // (or, `file`, the file itself).
    let check = |host: &mut dyn Host, p: String, file: bool| -> Option<String> {
        if !is_file {
            return if host.exists(&p) { Some(p) } else { None };
        }
        if file {
            return if host.exists(&p) && matches(se, host, sig, &p, None) { Some(p) } else { None };
        }
        find_below(se, host, sig, &dir_path(&p), 0)
    };
    let regs: Vec<(u32, String, String, i32)> = se.db.rows("RegLocator").filter(|r| r.s("Signature_") == sig).map(|r| (root_of(se, r.int("Root").unwrap_or(2)), r.s("Key").to_string(), r.s("Name").to_string(), r.int("Type").unwrap_or(0))).collect();
    for (root, key, name, ty) in regs {
        // msidbLocatorType64bit.
        let root = match (se.views, ty & 0x10 != 0) {
            (false, _) => root,
            (true, true) => root | VIEW64,
            (true, false) => root | VIEW32,
        };
        let key = se.format(Some(&*host), &key);
        let name = se.format(Some(&*host), &name);
        let Some(v) = host.reg_get(root, &key, &name) else { continue };
        let t = v.text();
        let found = match ty & 0xf {
            // Raw: the value as text, #-prefixed numbers.
            2 => Some(t),
            // A directory.
            0 => {
                if is_file { check(host, t, false) } else { check(host, dir_path(&t), false) }
            }
            // A file path.
            1 => check(host, t, true),
            _ => Some(t),
        };
        if found.is_some() {
            return found;
        }
    }
    let comps: Vec<String> = se.db.rows("CompLocator").filter(|r| r.s("Signature_") == sig).map(|r| r.s("ComponentId").to_string()).collect();
    for id in comps {
        let path = host.reg_enum(HKLM, PRODUCTS, true).into_iter().find_map(|p| host.reg_get(HKLM, &format!("{}\\{}\\ComponentIds", PRODUCTS, p), &id));
        if let Some(v) = path {
            return Some(v.text());
        }
    }
    let inis: Vec<(String, String, String)> = se.db.rows("IniLocator").filter(|r| r.s("Signature_") == sig).map(|r| (long_name(r.s("FileName")).to_string(), r.s("Section").to_lowercase(), r.s("Key").to_lowercase())).collect();
    for (file, sec, key) in inis {
        let file = format!("{}{}", se.get("WindowsFolder"), file);
        let Some(d) = host.read_file(&file) else { continue };
        let text: String = d.iter().map(|&b| b as char).collect();
        let mut cur = String::new();
        for l in text.lines() {
            let l = l.trim();
            if l.starts_with('[') {
                cur = l.trim_matches(|c| c == '[' || c == ']').to_lowercase();
            } else if cur == sec {
                if let Some((k, v)) = l.split_once('=') {
                    if k.trim().to_lowercase() == key {
                        return Some(v.trim().to_string());
                    }
                }
            }
        }
    }
    let drs: Vec<(String, String, u32)> = se.db.rows("DrLocator").filter(|r| r.s("Signature_") == sig).map(|r| (r.s("Parent").to_string(), r.s("Path").to_string(), r.int("Depth").unwrap_or(0) as u32)).collect();
    for (parent, path, depth) in drs {
        let path = se.format(Some(&*host), &path);
        let bases: Vec<String> = if !parent.is_empty() {
            // The parent signature's directory (a file's: where it is).
            match locate(se, host, &parent, nest + 1) {
                Some(p) if sig_file(se, &parent).is_some() => alloc::vec![p.rsplit_once('\\').map(|(d, _)| dir_path(d)).unwrap_or_default()],
                Some(p) => alloc::vec![dir_path(&p)],
                None => continue,
            }
        } else if path.len() >= 2 && (path.as_bytes()[1] == b':' || path.starts_with("\\\\")) {
            alloc::vec![String::new()]
        } else {
            // No drive: every fixed drive.
            host.fixed_drives()
        };
        for b in bases {
            let dir = if path.is_empty() { b } else if b.is_empty() { path.clone() } else { format!("{}{}", b, path.trim_start_matches('\\')) };
            if dir.is_empty() {
                continue;
            }
            if let Some(v) = find_below(se, host, sig, &dir_path(&dir), depth) {
                return Some(v);
            }
        }
    }
    None
}

/// The products installed with an upgrade code.
pub fn related_products(host: &mut dyn Host, upgrade: &str) -> Vec<String> {
    host.reg_enum(HKLM, &format!("{}\\{}", UPGRADE_CODES, upgrade), false)
}

pub fn product_value(host: &mut dyn Host, product: &str, name: &str) -> Option<String> {
    host.reg_get(HKLM, &format!("{}\\{}", PRODUCTS, product), name).map(|v| v.text())
}

fn version_num(v: &str) -> u64 {
    let mut n = 0u64;
    let parts: Vec<u64> = v.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect();
    for i in 0..4 {
        n = (n << 16) | (*parts.get(i).unwrap_or(&0) & 0xffff);
    }
    n
}

fn find_related(se: &mut Session, host: &mut dyn Host) -> u32 {
    // Only at a first installation: one that changes, repairs or removes an
    // installed product would find the product itself.
    let pc = se.get("ProductCode");
    if product_value(host, &pc, "VersionString").is_some() {
        host.log("FindRelatedProducts: the product is installed, skipped");
        return ERROR_SUCCESS;
    }
    let rows: Vec<(String, String, String, i32, String)> = se
        .db
        .rows("Upgrade")
        .map(|r| (r.s("UpgradeCode").to_string(), r.s("VersionMin").to_string(), r.s("VersionMax").to_string(), r.int("Attributes").unwrap_or(0), r.s("ActionProperty").to_string()))
        .collect();
    for (code, vmin, vmax, attr, prop) in rows {
        for p in related_products(host, &code) {
            let v = version_num(&product_value(host, &p, "VersionString").unwrap_or_default());
            let ok_min = vmin.is_empty() || if attr & 0x100 != 0 { v >= version_num(&vmin) } else { v > version_num(&vmin) };
            let ok_max = vmax.is_empty() || if attr & 0x200 != 0 { v <= version_num(&vmax) } else { v < version_num(&vmax) };
            if ok_min && ok_max {
                let mut cur = se.get(&prop);
                if !cur.is_empty() {
                    cur.push(';');
                }
                cur.push_str(&p);
                se.set(&prop, &cur);
                host.log(&format!("FindRelatedProducts: {} = {}", prop, cur));
            }
        }
    }
    ERROR_SUCCESS
}

fn list_has(list: &str, f: &str) -> Option<bool> {
    if list.is_empty() {
        return None;
    }
    Some(list == "ALL" || list.split(',').any(|x| x.trim() == f))
}

fn cost_finalize(se: &mut Session, host: &mut dyn Host) -> u32 {
    se.resolve_dirs();
    se.costed = true;
    // Installed states from what was registered.
    let pc = se.get("ProductCode");
    let installed = product_value(host, &pc, "VersionString").is_some();
    if installed && se.prop("Installed").is_none() {
        se.set("Installed", &product_value(host, &pc, "InstallDate").unwrap_or_else(|| "1".into()));
    }
    let names: Vec<String> = se.features.keys().cloned().collect();
    for f in &names {
        let st = host.reg_get(HKLM, &format!("{}\\{}\\Features", PRODUCTS, pc), f).map(|v| v.text());
        se.features.get_mut(f).unwrap().installed = match st.as_deref() {
            Some("3") => ST_LOCAL,
            Some("4") => ST_SOURCE,
            Some(_) => ST_ABSENT,
            None => if installed { ST_ABSENT } else { ST_UNKNOWN },
        };
    }
    // Levels from the Condition table.
    let conds: Vec<(String, i32, String)> = se.db.rows("Condition").map(|r| (r.s("Feature_").to_string(), r.int("Level").unwrap_or(0), r.s("Condition").to_string())).collect();
    for (f, l, c) in conds {
        if se.holds(Some(&*host), &c) {
            if let Some(x) = se.features.get_mut(&f) {
                x.level = l;
            }
        }
    }
    let level: i32 = se.get("INSTALLLEVEL").parse().unwrap_or(1);
    let (addlocal, addsource, adddefault, remove, reinstall) = (se.get("ADDLOCAL"), se.get("ADDSOURCE"), se.get("ADDDEFAULT"), se.get("REMOVE"), se.get("REINSTALL"));
    let any_list = !(addlocal.is_empty() && addsource.is_empty() && adddefault.is_empty() && remove.is_empty() && reinstall.is_empty());
    for f in &names {
        let x = se.features.get(f).unwrap().clone();
        let mut a = ST_UNKNOWN;
        if any_list {
            if list_has(&addlocal, f) == Some(true) || list_has(&adddefault, f) == Some(true) || list_has(&addsource, f) == Some(true) {
                a = ST_LOCAL;
            }
            if list_has(&reinstall, f) == Some(true) && x.installed == ST_LOCAL {
                a = ST_LOCAL;
            }
            if list_has(&remove, f) == Some(true) {
                a = ST_ABSENT;
            }
            if a == ST_UNKNOWN && !installed && x.level > 0 && x.level <= level && addlocal.is_empty() && adddefault.is_empty() && addsource.is_empty() && remove.is_empty() {
                a = ST_LOCAL;
            }
        } else if !installed {
            if x.level > 0 && x.level <= level {
                a = ST_LOCAL;
            }
        }
        se.features.get_mut(f).unwrap().action = a;
    }
    // Children of an absent parent are absent; of a new parent, follow it
    // unless they say otherwise (attributes 0x2: follow parent).
    for _ in 0..8 {
        for f in &names {
            let p = se.features[f].parent.clone();
            if p.is_empty() {
                continue;
            }
            let pa = se.features.get(&p).map(|x| x.action).unwrap_or(ST_UNKNOWN);
            if pa == ST_ABSENT && se.features[f].action == ST_LOCAL {
                se.features.get_mut(f).unwrap().action = ST_ABSENT;
            }
            if pa == ST_ABSENT && se.features[f].installed == ST_LOCAL {
                se.features.get_mut(f).unwrap().action = ST_ABSENT;
            }
        }
    }
    for f in &names {
        let x = &se.features[f];
        let (fi, fa) = (x.installed, x.action);
        host.log(&format!("Feature: {}; Installed: {}; Request: {}; Action: {}", f, st_name(fi), st_name(fa), st_name(fa)));
    }
    // Components: local if a feature of theirs is going local, absent if
    // all their features are going away.
    let fc: Vec<(String, String)> = se.db.rows("FeatureComponents").map(|r| (r.s("Feature_").to_string(), r.s("Component_").to_string())).collect();
    let mut of: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for (f, c) in &fc {
        of.entry(c).or_default().push(f);
    }
    let cnames: Vec<String> = se.components.keys().cloned().collect();
    for c in &cnames {
        let feats: Vec<&String> = of.remove(c.as_str()).unwrap_or_default();
        let st = host.reg_get(HKLM, &format!("{}\\{}\\Components", PRODUCTS, pc), c).map(|v| v.text());
        let inst = if st.is_some() { ST_LOCAL } else if installed { ST_ABSENT } else { ST_UNKNOWN };
        let going = feats.iter().any(|f| se.features.get(*f).is_some_and(|x| x.action == ST_LOCAL || (x.action == ST_UNKNOWN && x.installed == ST_LOCAL)));
        let leaving = !feats.is_empty() && feats.iter().all(|f| se.features.get(*f).is_some_and(|x| x.action == ST_ABSENT || (x.action == ST_UNKNOWN && x.installed != ST_LOCAL)));
        let cond = se.components[c].condition.clone();
        let mut a = ST_UNKNOWN;
        if going && (cond.is_empty() || se.holds(Some(&*host), &cond)) {
            a = if inst == ST_LOCAL && feats.iter().all(|f| se.features[*f].action == ST_UNKNOWN) { ST_UNKNOWN } else { ST_LOCAL };
        } else if leaving && inst == ST_LOCAL {
            a = ST_ABSENT;
        }
        let x = se.components.get_mut(c).unwrap();
        x.installed = inst;
        x.action = a;
    }
    se.set("CostingComplete", "1");
    // OutOfDiskSpace and friends: there is room.
    se.set("OutOfDiskSpace", "0");
    se.set("OutOfNoRbDiskSpace", "0");
    se.set("PrimaryVolumeSpaceAvailable", "1000000");
    se.set("PrimaryVolumeSpaceRequired", "0");
    se.set("PrimaryVolumeSpaceRemaining", "1000000");
    ERROR_SUCCESS
}

fn st_name(s: i32) -> &'static str {
    match s {
        ST_LOCAL => "Local",
        ST_SOURCE => "Source",
        ST_ABSENT => "Absent",
        ST_ADVERTISED => "Advertise",
        _ => "Null",
    }
}

fn comp_dir(se: &Session, comp: &str) -> Option<String> {
    let c = se.components.get(comp)?;
    se.dirs.get(&c.directory).map(|d| d.0.clone())
}

fn create_folders(se: &mut Session, host: &mut dyn Host) -> u32 {
    let rows: Vec<(String, String)> = se.db.rows("CreateFolder").map(|r| (r.s("Directory_").to_string(), r.s("Component_").to_string())).collect();
    for (d, c) in rows {
        if se.components.get(&c).map(|x| x.action) != Some(ST_LOCAL) {
            continue;
        }
        if let Some(p) = se.dirs.get(&d).map(|x| x.0.clone()) {
            host.create_dir(&p);
        }
    }
    ERROR_SUCCESS
}

#[derive(Debug, Clone)]
pub struct FileJob {
    pub key: String,
    pub target: String,
    pub source_name: String,
    pub source_dir: String,
    pub size: u32,
    pub sequence: i32,
    pub attributes: i32,
}

fn files_to_install(se: &Session) -> Vec<FileJob> {
    let mut v = Vec::new();
    let short_s = se.short_source();
    let global = global_assemblies(se);
    for r in se.db.rows("File") {
        let comp = r.s("Component_");
        if se.components.get(comp).map(|x| x.action) != Some(ST_LOCAL) {
            continue;
        }
        let Some(mut target) = se.file_target(r.s("File")) else { continue };
        // A file of the global assembly cache: publish_assemblies puts it
        // there.
        if let Some(a) = global.get(comp) {
            target = format!("{}{}", a.staged(se), long_name(r.s("FileName")));
        }
        let c = &se.components[comp];
        let src_dir = se.dirs.get(&c.directory).map(|d| d.1.clone()).unwrap_or_default();
        let n = r.s("FileName");
        v.push(FileJob {
            key: r.s("File").to_string(),
            target,
            source_name: if short_s { short_name(n) } else { long_name(n) }.to_string(),
            source_dir: src_dir,
            size: r.int("FileSize").unwrap_or(0) as u32,
            sequence: r.int("Sequence").unwrap_or(0),
            attributes: r.int("Attributes").unwrap_or(0),
        });
    }
    v.sort_by_key(|f| f.sequence);
    v
}

/// An assembly for .NET's global assembly cache: a component that
/// MsiAssembly lists without an application's file.
struct Assembly {
    /// Its number, for the directory its files are unpacked into.
    n: usize,
    /// MsiAssemblyName, names in small letters.
    name: BTreeMap<String, String>,
}

impl Assembly {
    fn staged(&self, se: &Session) -> String {
        format!("{}assembly\\tmp\\{:04}\\", se.get("WindowsFolder"), self.n)
    }
    /// Its directory, for a CLR ("v4.0.30319").
    fn dir(&self, se: &Session, clr: &str) -> String {
        let get = |k: &str| self.name.get(k).map_or("", |v| v.as_str());
        let culture = if get("culture").eq_ignore_ascii_case("neutral") { "" } else { get("culture") };
        let (root, prefix) = if clr.starts_with("v4") { ("Microsoft.NET\\assembly", "v4.0_") } else { ("assembly", "") };
        let kind = match get("processorarchitecture").to_ascii_lowercase().as_str() {
            "x86" => "GAC_32",
            "amd64" | "ia64" => "GAC_64",
            _ if clr.starts_with("v1") => "GAC",
            _ => "GAC_MSIL",
        };
        format!("{}{root}\\{kind}\\{}\\{prefix}{}_{culture}_{}\\", se.get("WindowsFolder"), get("name"), get("version"), get("publickeytoken").to_ascii_lowercase())
    }
}

fn global_assemblies(se: &Session) -> BTreeMap<String, Assembly> {
    let mut v = BTreeMap::new();
    for (n, r) in se.db.rows("MsiAssembly").enumerate() {
        // (Attributes 1: Windows' own side-by-side ones.)
        if r.s("File_Application").is_empty() && r.int("Attributes").unwrap_or(0) == 0 {
            v.insert(r.s("Component_").to_string(), Assembly { n, name: BTreeMap::new() });
        }
    }
    if !v.is_empty() {
        for r in se.db.rows("MsiAssemblyName") {
            if let Some(a) = v.get_mut(r.s("Component_")) {
                a.name.insert(r.s("Name").to_ascii_lowercase(), r.s("Value").to_string());
            }
        }
    }
    v
}

/// The CLR an assembly was made for, from its metadata.
fn clr_version(d: &[u8]) -> Option<String> {
    let i = d.windows(4).position(|w| w == b"BSJB")?;
    let t: Vec<u8> = d.get(i + 16..)?.iter().copied().take_while(|&c| c != 0).take(32).collect();
    String::from_utf8(t).ok()
}

/// Files of assemblies for the global cache, by component.
fn assembly_files(se: &Session, action: i32) -> Vec<(Assembly, Vec<String>)> {
    let all = global_assemblies(se);
    if all.is_empty() {
        return Vec::new();
    }
    let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in se.db.rows("File") {
        files.entry(r.s("Component_").to_string()).or_default().push(long_name(r.s("FileName")).to_string());
    }
    all.into_iter().filter(|(c, _)| se.components.get(c).map(|x| x.action) == Some(action)).filter_map(|(c, a)| Some((a, files.remove(&c)?))).collect()
}

fn publish_assemblies(se: &mut Session, host: &mut dyn Host) -> u32 {
    for (a, files) in assembly_files(se, ST_LOCAL) {
        let from = a.staged(se);
        let clr = files.iter().filter_map(|f| clr_version(&host.read_file(&format!("{from}{f}"))?)).next().unwrap_or_else(|| "v2".into());
        let to = a.dir(se, &clr);
        host.log(&format!("Assembly {} to {to}", a.name.get("name").map_or("", |n| n.as_str())));
        host.create_dir(&to);
        for f in &files {
            let (x, y) = (format!("{from}{f}"), format!("{to}{f}"));
            if !host.copy_file(&x, &y) {
                se.error(host, MSG_ERROR | 0x10, 1304, &[&y]);
                return ERROR_INSTALL_FAILURE;
            }
            host.delete_file(&x);
        }
        host.remove_dir(from.trim_end_matches('\\'));
    }
    ERROR_SUCCESS
}

fn unpublish_assemblies(se: &mut Session, host: &mut dyn Host) {
    for (a, files) in assembly_files(se, ST_ABSENT) {
        for clr in ["v4", "v2", "v1"] {
            let dir = a.dir(se, clr);
            for f in &files {
                host.delete_file(&format!("{dir}{f}"));
            }
            host.remove_dir(dir.trim_end_matches('\\'));
        }
    }
}

fn tick(se: &mut Session, host: &mut dyn Host, n: u64) {
    se.progress.0 += n;
    let mut r = Record::new(2);
    r.fields[1] = Value::Int(2); // increment
    r.fields[2] = Value::Int(n.min(i32::MAX as u64) as i32);
    host.message(MSG_PROGRESS, &r);
}

fn action_data(host: &mut dyn Host, fields: &[&str]) {
    let mut r = Record::new(fields.len());
    for (i, f) in fields.iter().enumerate() {
        r.fields[i + 1] = Value::Str(f.to_string());
    }
    host.message(MSG_ACTIONDATA, &r);
}

fn parent_dir(p: &str) -> &str {
    match p.rfind('\\') {
        Some(i) => &p[..=i],
        None => "",
    }
}

fn install_files(se: &mut Session, host: &mut dyn Host) -> u32 {
    let jobs = files_to_install(se);
    if jobs.is_empty() {
        return ERROR_SUCCESS;
    }
    let compressed_pkg = se.db.summary.int(crate::summary::PID_WORDCOUNT).unwrap_or(0) & 2 != 0;
    let media: Vec<(i32, i32, String)> = {
        let mut m: Vec<(i32, i32, String)> = se.db.rows("Media").map(|r| (r.int("DiskId").unwrap_or(0), r.int("LastSequence").unwrap_or(0), r.s("Cabinet").to_string())).collect();
        m.sort_by_key(|x| x.1);
        m
    };
    let source_root = dir_path(&se.get("SourceDir"));
    // Files from each cabinet, by the cabinet's name for them (File key).
    let mut by_cab: BTreeMap<String, Vec<FileJob>> = BTreeMap::new();
    for j in jobs {
        let compressed = if j.attributes & 0x2000 != 0 { false } else if j.attributes & 0x4000 != 0 { true } else { compressed_pkg };
        let cab = media.iter().find(|m| m.1 >= j.sequence).map(|m| m.2.clone()).unwrap_or_default();
        if compressed && !cab.is_empty() {
            by_cab.entry(cab).or_default().push(j);
        } else {
            // An uncompressed file in the source tree.
            let from = format!("{}{}", j.source_dir, j.source_name);
            action_data(host, &[&j.source_name, &parent_dir(&j.target).to_string(), &j.size.to_string()]);
            host.create_dir(parent_dir(&j.target));
            if !host.copy_file(&from, &j.target) {
                // The source missing, or the target not written.
                if host.exists(&from) {
                    se.error(host, MSG_ERROR | 0x10, 1304, &[&j.target]);
                } else {
                    se.error(host, MSG_ERROR | 0x10, 1308, &[&from]);
                }
                return ERROR_INSTALL_FAILURE;
            }
            tick(se, host, j.size as u64);
        }
    }
    for (cab, jobs) in by_cab {
        let mut src: alloc::boxed::Box<dyn cab::Source> = if let Some(stream) = cab.strip_prefix('#') {
            match se.db.streams.get(stream) {
                Some(d) => alloc::boxed::Box::new(VecSource(d.clone())),
                None => {
                    se.error(host, MSG_ERROR | 0x10, 1311, &[&cab]);
                    return ERROR_INSTALL_FAILURE;
                }
            }
        } else {
            let path = format!("{}{}", source_root, cab);
            match host.open_read(&path) {
                Some(s) => s,
                None => {
                    se.error(host, MSG_ERROR | 0x10, 1311, &[&path]);
                    return ERROR_INSTALL_FAILURE;
                }
            }
        };
        let c = match cab::Cabinet::open::<()>(&mut *src) {
            Ok(c) => c,
            Err(_) => {
                se.error(host, MSG_ERROR | 0x10, 1335, &[&cab]);
                return ERROR_INSTALL_FAILURE;
            }
        };
        // The cabinet's files that are wanted, and where they go.
        let want: BTreeMap<String, FileJob> = jobs.into_iter().map(|j| (j.key.clone(), j)).collect();
        let mut open: Option<(usize, FileId)> = None;
        let mut failed: Option<String> = None;
        let mut done: BTreeSet<usize> = BTreeSet::new();
        let r = c.extract::<()>(&mut *src, &mut |i, d| {
            let f = &c.files[i];
            let Some(j) = want.get(&f.name()) else { return Ok(()) };
            if open.map(|o| o.0) != Some(i) {
                if let Some((k, h)) = open.take() {
                    let ff = &c.files[k];
                    host.close_file(h, ff.date, ff.time, (ff.attribs & 0x27) as u32);
                    done.insert(k);
                }
                action_data(host, &[&long_name(&j.source_name).to_string(), &parent_dir(&j.target).to_string(), &f.size.to_string()]);
                host.log(&format!("Installing {} to {}", f.name(), j.target));
                host.create_dir(parent_dir(&j.target));
                match host.create_file(&j.target) {
                    Some(h) => open = Some((i, h)),
                    None => {
                        failed = Some(j.target.clone());
                        return Err(());
                    }
                }
            }
            if !host.write_file(open.unwrap().1, d) {
                failed = Some(j.target.clone());
                return Err(());
            }
            se.progress.0 += d.len() as u64;
            let mut r = Record::new(2);
            r.fields[1] = Value::Int(2);
            r.fields[2] = Value::Int(d.len() as i32);
            host.message(MSG_PROGRESS, &r);
            Ok(())
        });
        if let Some((k, h)) = open.take() {
            let ff = &c.files[k];
            host.close_file(h, ff.date, ff.time, (ff.attribs & 0x27) as u32);
            done.insert(k);
        }
        if let Some(t) = failed {
            // The target not made or written (1304, "Error writing to file").
            se.error(host, MSG_ERROR | 0x10, 1304, &[&t]);
            return ERROR_INSTALL_FAILURE;
        }
        if r.is_err() {
            se.error(host, MSG_ERROR | 0x10, 1335, &[&cab]);
            return ERROR_INSTALL_FAILURE;
        }
        for (k, j) in &want {
            if !c.files.iter().enumerate().any(|(i, f)| f.name() == *k && done.contains(&i)) {
                host.log(&format!("InstallFiles: {} is not in cabinet {}", k, cab));
                se.error(host, MSG_ERROR | 0x10, 1334, &[k, &cab]);
                let _ = j;
                return ERROR_INSTALL_FAILURE;
            }
        }
    }
    ERROR_SUCCESS
}

struct VecSource(Vec<u8>);
impl cab::Source for VecSource {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let o = off as usize;
        match self.0.get(o..o + buf.len()) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }
}

fn duplicate_files(se: &mut Session, host: &mut dyn Host) -> u32 {
    let rows: Vec<(String, String, String, String)> = se.db.rows("DuplicateFile").map(|r| (r.s("Component_").to_string(), r.s("File_").to_string(), r.s("DestName").to_string(), r.s("DestFolder").to_string())).collect();
    for (c, f, name, folder) in rows {
        if se.components.get(&c).map(|x| x.action) != Some(ST_LOCAL) {
            continue;
        }
        let Some(from) = se.file_target(&f) else { continue };
        let dir = if folder.is_empty() { comp_dir(se, &c).unwrap_or_default() } else { se.dirs.get(&folder).map(|d| d.0.clone()).unwrap_or_else(|| dir_path(&se.get(&folder))) };
        let to = format!("{}{}", dir, if name.is_empty() { from.rsplit('\\').next().unwrap_or("").to_string() } else { long_name(&name).to_string() });
        host.create_dir(&dir);
        host.copy_file(&from, &to);
    }
    ERROR_SUCCESS
}

fn remove_files(se: &mut Session, host: &mut dyn Host) -> u32 {
    // The package's own files of components going away.
    let keys: Vec<(String, String)> = se.db.rows("File").map(|r| (r.s("File").to_string(), r.s("Component_").to_string())).collect();
    for (k, c) in keys {
        if se.components.get(&c).map(|x| x.action) == Some(ST_ABSENT) {
            if let Some(t) = se.file_target(&k) {
                host.delete_file(&t);
            }
        }
    }
    // The RemoveFile table: InstallMode 1 install, 2 uninstall, 3 both.
    let rows: Vec<(String, String, String, i32)> = se.db.rows("RemoveFile").map(|r| (r.s("Component_").to_string(), r.s("FileName").to_string(), r.s("DirProperty").to_string(), r.int("InstallMode").unwrap_or(0))).collect();
    for (c, name, dirprop, mode) in rows {
        let a = se.components.get(&c).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        let go = (a == ST_LOCAL && mode & 1 != 0) || (a == ST_ABSENT && mode & 2 != 0);
        if !go || name.is_empty() {
            continue;
        }
        let dir = dir_path(&se.get(&dirprop));
        if dir.is_empty() {
            continue;
        }
        let n = long_name(&name);
        if n.contains('*') || n.contains('?') {
            continue; // wildcards: left (rs2's host has no FindFirstFile here)
        }
        host.delete_file(&format!("{}{}", dir, n));
    }
    remove_empty_dirs(se, host);
    ERROR_SUCCESS
}

/// Windows Installer's system folder properties.
const SYSTEM_FOLDERS: [&str; 26] = [
    "AdminToolsFolder", "AppDataFolder", "CommonAppDataFolder", "CommonFiles64Folder", "CommonFilesFolder", "DesktopFolder", "FavoritesFolder",
    "FontsFolder", "LocalAppDataFolder", "MyPicturesFolder", "NetHoodFolder", "PersonalFolder", "PrintHoodFolder", "ProgramFiles64Folder",
    "ProgramFilesFolder", "ProgramMenuFolder", "RecentFolder", "SendToFolder", "StartMenuFolder", "StartupFolder", "System16Folder",
    "System64Folder", "SystemFolder", "TempFolder", "TemplateFolder", "WindowsFolder",
];

/// The folders the removed components' files were in, and those above them
/// that the package names, go when nothing is left in them. The system's
/// folders (ProgramFilesFolder, ProgramMenuFolder, ...) stay.
fn remove_empty_dirs(se: &Session, host: &mut dyn Host) {
    let parents: BTreeMap<String, String> = se.db.rows("Directory").map(|r| (r.s("Directory").to_string(), r.s("Directory_Parent").to_string())).collect();
    let system = |d: &str| d == "TARGETDIR" || SYSTEM_FOLDERS.contains(&d);
    let path = |d: &str| se.dirs.get(d).map(|x| dir_path(&x.0).to_lowercase());
    let kept: BTreeSet<String> = parents.keys().filter(|d| system(d)).filter_map(|d| path(d)).collect();
    let mut gone = BTreeSet::new();
    for r in se.db.rows("Component") {
        if se.components.get(r.s("Component")).map(|x| x.action) != Some(ST_ABSENT) {
            continue;
        }
        let mut d = r.s("Directory_").to_string();
        for _ in 0..64 {
            if d.is_empty() || system(&d) || path(&d).is_none_or(|p| kept.contains(&p)) {
                break;
            }
            gone.insert(dir_path(&se.dirs[&d].0));
            d = parents.get(&d).cloned().unwrap_or_default();
        }
    }
    // The deepest first; one with something in it cannot be removed.
    let mut gone: Vec<String> = gone.into_iter().collect();
    gone.sort_by_key(|p| core::cmp::Reverse(p.len()));
    for p in gone {
        if host.remove_dir(&p) {
            host.log(&format!("removed the empty folder {p}"));
        }
    }
}

fn remove_folders(se: &mut Session, host: &mut dyn Host) -> u32 {
    let rows: Vec<(String, String, String, i32)> = se.db.rows("RemoveFile").map(|r| (r.s("Component_").to_string(), r.s("FileName").to_string(), r.s("DirProperty").to_string(), r.int("InstallMode").unwrap_or(0))).collect();
    for (c, name, dirprop, mode) in rows {
        let a = se.components.get(&c).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        if !((a == ST_LOCAL && mode & 1 != 0) || (a == ST_ABSENT && mode & 2 != 0)) || !name.is_empty() {
            continue;
        }
        let dir = dir_path(&se.get(&dirprop));
        if !dir.is_empty() {
            host.remove_dir(&dir);
        }
    }
    let cf: Vec<(String, String)> = se.db.rows("CreateFolder").map(|r| (r.s("Directory_").to_string(), r.s("Component_").to_string())).collect();
    for (d, c) in cf {
        if se.components.get(&c).map(|x| x.action) == Some(ST_ABSENT) {
            if let Some(p) = se.dirs.get(&d).map(|x| x.0.clone()) {
                host.remove_dir(&p);
            }
        }
    }
    ERROR_SUCCESS
}

/// A Registry table value: "#x..." binary, "#%..." expandable, "#n" a
/// DWORD, "[~]" separates a multi-string; else a string.
fn reg_value(v: &str) -> RegVal {
    if let Some(h) = v.strip_prefix("#x").or_else(|| v.strip_prefix("#X")) {
        let h: Vec<u8> = h.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
        let mut b = Vec::new();
        let start = h.len() % 2;
        if start == 1 {
            b.push(hexv(h[0]));
        }
        for p in h[start..].chunks(2) {
            b.push(hexv(p[0]) << 4 | hexv(p[1]));
        }
        return RegVal::Binary(b);
    }
    if let Some(e) = v.strip_prefix("#%") {
        return RegVal::ExpandSz(e.to_string());
    }
    if let Some(n) = v.strip_prefix('#') {
        if let Some(rest) = n.strip_prefix('#') {
            return RegVal::Sz(format!("#{}", rest));
        }
        if let Ok(x) = n.trim().parse::<i64>() {
            return RegVal::Dword(x as u32);
        }
        return RegVal::Sz(n.to_string());
    }
    if v.contains('\0') {
        let parts: Vec<String> = v.split('\0').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
        return RegVal::MultiSz(parts);
    }
    RegVal::Sz(v.to_string())
}

fn hexv(c: u8) -> u8 {
    (c as char).to_digit(16).unwrap_or(0) as u8
}

fn write_registry(se: &mut Session, host: &mut dyn Host, install: bool) -> u32 {
    let rows: Vec<(i32, String, String, Value, String)> = se.db.rows("Registry").map(|r| (r.int("Root").unwrap_or(-1), r.s("Key").to_string(), r.s("Name").to_string(), r.get("Value").clone(), r.s("Component_").to_string())).collect();
    for (root, key, name, value, comp) in rows {
        let a = se.components.get(&comp).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        let root = root_of(se, root) | view(se, &comp);
        let key = se.format(Some(&*host), &key);
        if install && a == ST_LOCAL {
            if value.is_null() && (name == "+" || name == "*" || name.is_empty()) {
                host.reg_set(root, &key, "", None);
                continue;
            }
            if value.is_null() && name == "-" {
                continue;
            }
            let n = if name == "+" || name == "-" || name == "*" { String::new() } else { se.format(Some(&*host), &name) };
            let v = se.format(Some(&*host), value.as_str());
            let mut rv = reg_value(&v);
            if let RegVal::MultiSz(parts) = &rv {
                // [~] at the start appends, at the end prepends: merge.
                if let Some(RegVal::MultiSz(old)) = host.reg_get(root, &key, &n) {
                    let mut all = parts.clone();
                    if v.starts_with('\0') {
                        all = old.into_iter().chain(parts.iter().cloned()).collect();
                    } else if v.ends_with('\0') {
                        all = parts.iter().cloned().chain(old).collect();
                    }
                    rv = RegVal::MultiSz(all);
                }
            }
            action_data(host, &[&key, &n, &rv.text()]);
            host.reg_set(root, &key, &n, Some(&rv));
        } else if !install && a == ST_ABSENT {
            if name == "-" || name == "*" {
                host.reg_delete_key(root, &key);
            } else {
                let n = if name == "+" { String::new() } else { se.format(Some(&*host), &name) };
                host.reg_delete_value(root, &key, &n);
                remove_empty_keys(host, root, &key);
            }
        }
    }
    if !install {
        // RemoveRegistry: keys and values to take away on install.
        let rows: Vec<(i32, String, String, String)> = se.db.rows("RemoveRegistry").map(|r| (r.int("Root").unwrap_or(-1), r.s("Key").to_string(), r.s("Name").to_string(), r.s("Component_").to_string())).collect();
        for (root, key, name, comp) in rows {
            if se.components.get(&comp).map(|x| x.action) != Some(ST_LOCAL) {
                continue;
            }
            let root = root_of(se, root) | view(se, &comp);
            let key = se.format(Some(&*host), &key);
            if name == "-" {
                host.reg_delete_key(root, &key);
            } else {
                host.reg_delete_value(root, &key, &se.format(Some(&*host), &name));
            }
        }
    }
    ERROR_SUCCESS
}

/// A key whose last value was removed goes, and those above it that are
/// empty then, as with Windows Installer; not the ones Windows has itself.
fn remove_empty_keys(host: &mut dyn Host, root: u32, key: &str) {
    const OWN: [&str; 6] = ["classes", "clsid", "interface", "typelib", "appid", "microsoft"];
    let mut key = key.trim_matches('\\');
    loop {
        let parts: Vec<String> = key.split('\\').map(|p| p.to_ascii_lowercase()).collect();
        let vendors = match parts[0].as_str() {
            "software" => &parts[1..],
            _ if root & 0xf == 0 => &parts[..],
            _ => return,
        };
        if vendors.iter().all(|p| OWN.contains(&p.as_str())) || !host.reg_enum(root, key, false).is_empty() || !host.reg_enum(root, key, true).is_empty() {
            return;
        }
        host.reg_delete_key(root, key);
        let Some(i) = key.rfind('\\') else { return };
        key = &key[..i];
    }
}

fn write_ini(se: &mut Session, host: &mut dyn Host, install: bool) -> u32 {
    let table = if install { "IniFile" } else { "RemoveIniFile" };
    let rows: Vec<(String, String, String, String, String, i32, String)> = se
        .db
        .rows(table)
        .map(|r| (r.s("FileName").to_string(), r.s("DirProperty").to_string(), r.s("Section").to_string(), r.s("Key").to_string(), r.s("Value").to_string(), r.int("Action").unwrap_or(0), r.s("Component_").to_string()))
        .collect();
    for (file, dirp, sec, key, val, action, comp) in rows {
        if se.components.get(&comp).map(|x| x.action) != Some(ST_LOCAL) {
            continue;
        }
        let dir = if dirp.is_empty() { se.get("WindowsFolder") } else { dir_path(&se.get(&dirp)) };
        let path = format!("{}{}", dir, long_name(&file));
        let (sec, key, val) = (se.format(Some(&*host), &sec), se.format(Some(&*host), &key), se.format(Some(&*host), &val));
        // Actions: 0 add line, 1 create line, 3 add tag (IniFile); 2
        // remove line, 4 remove tag (RemoveIniFile).
        let remove = !install || action == 2 || action == 4;
        host.ini_write(&path, &sec, &key, if remove { None } else { Some(&val) });
    }
    ERROR_SUCCESS
}

fn environment(se: &mut Session, host: &mut dyn Host, install: bool) -> u32 {
    let rows: Vec<(String, String, String)> = se.db.rows("Environment").map(|r| (r.s("Name").to_string(), r.s("Value").to_string(), r.s("Component_").to_string())).collect();
    for (name, value, comp) in rows {
        let a = se.components.get(&comp).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        // Name prefixes: = create, + create on install, - remove on
        // uninstall, ! remove on install, * system (else user).
        let mut n = name.as_str();
        let mut system = false;
        let mut remove_on_install = false;
        while let Some(c) = n.chars().next() {
            match c {
                '=' | '+' | '-' => n = &n[1..],
                '!' => {
                    remove_on_install = true;
                    n = &n[1..]
                }
                '*' => {
                    system = true;
                    n = &n[1..]
                }
                _ => break,
            }
        }
        if install && a == ST_LOCAL {
            if remove_on_install {
                host.set_environment(n, None, system);
                continue;
            }
            let v = se.format(Some(&*host), &value);
            // [~] marks where the old value goes: "[~];x" appends x.
            let old = host.environment(n).unwrap_or_default();
            let v = if v.contains('\0') {
                let v = v.replace('\0', &old);
                v.trim_matches(';').to_string()
            } else {
                v
            };
            host.set_environment(n, Some(&v), system);
        } else if !install && a == ST_ABSENT {
            host.set_environment(n, None, system);
        }
    }
    ERROR_SUCCESS
}

/// CreateShortcuts (`install`) and RemoveShortcuts: the Shortcut table's
/// .lnk files for the components installed or going away. An icon from
/// the Icon table is written where Windows Installer keeps them,
/// `[WindowsFolder]Installer\[ProductCode]\<name>`.
fn shortcuts(se: &mut Session, host: &mut dyn Host, install: bool) -> u32 {
    struct Row {
        dir: String,
        name: String,
        comp: String,
        target: String,
        args: String,
        desc: String,
        icon: String,
        index: i32,
        wkdir: String,
    }
    let rows: Vec<Row> = se
        .db
        .rows("Shortcut")
        .map(|r| Row {
            dir: r.s("Directory_").to_string(),
            name: r.s("Name").to_string(),
            comp: r.s("Component_").to_string(),
            target: r.s("Target").to_string(),
            args: r.s("Arguments").to_string(),
            desc: r.s("Description").to_string(),
            icon: r.s("Icon_").to_string(),
            index: r.int("IconIndex").unwrap_or(0),
            wkdir: r.s("WkDir").to_string(),
        })
        .collect();
    let want = if install { ST_LOCAL } else { ST_ABSENT };
    for r in rows {
        if se.components.get(&r.comp).map(|x| x.action) != Some(want) {
            continue;
        }
        let Some(d) = se.dirs.get(&r.dir).map(|x| x.0.clone()) else { continue };
        let path = format!("{}{}.lnk", d, long_name(&r.name));
        if !install {
            host.delete_file(&path);
            // The package's own folder too, once it is empty (its Start
            // menu folder), not a system folder (DesktopFolder,
            // ProgramMenuFolder).
            if !r.dir.ends_with("Folder") {
                host.remove_dir(&d);
            }
            continue;
        }
        // The target: a feature (advertised) is the component's key file;
        // else formatted text.
        let t = if se.features.contains_key(&r.target) {
            let kp = se.components[&r.comp].keypath.clone();
            se.file_target(&kp).unwrap_or_default()
        } else {
            se.format(Some(&*host), &r.target)
        };
        let wd = if r.wkdir.is_empty() { String::new() } else { se.dirs.get(&r.wkdir).map(|x| x.0.clone()).unwrap_or_default() };
        host.create_dir(&d);
        let args = se.format(Some(&*host), &r.args);
        let desc = se.format(Some(&*host), &r.desc);
        let icon = if r.icon.is_empty() { None } else { icon_file(se, host, &r.icon) };
        host.shortcut(&path, &t, &args, &wd, &desc, icon.as_deref().map(|i| (i, r.index)));
    }
    ERROR_SUCCESS
}

/// An Icon table entry as a file (written once).
fn icon_file(se: &mut Session, host: &mut dyn Host, name: &str) -> Option<String> {
    let dir = format!("{}Installer\\{}\\", se.get("WindowsFolder"), se.get("ProductCode"));
    let path = format!("{}{}", dir, name);
    if host.exists(&path) {
        return Some(path);
    }
    let data = se.db.rows("Icon").find(|r| r.s("Name") == name).and_then(|r| se.db.stream(r.get("Data")))?;
    host.create_dir(&dir);
    let f = host.create_file(&path)?;
    let ok = host.write_file(f, &data);
    host.close_file(f, 0, 0, 0x20);
    ok.then_some(path)
}

fn self_reg(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let files: Vec<String> = se.db.rows("SelfReg").map(|r| r.s("File_").to_string()).collect();
    for f in files {
        let comp = se.db.rows("File").find(|r| r.s("File") == f).map(|r| r.s("Component_").to_string()).unwrap_or_default();
        let a = se.components.get(&comp).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        if (register && a == ST_LOCAL) || (!register && a == ST_ABSENT) {
            if let Some(p) = se.file_target(&f) {
                host.self_register(&p, register);
            }
        }
    }
    ERROR_SUCCESS
}

/// What CreateService writes for a service: its key here.
const SERVICES: &str = "System\\CurrentControlSet\\Services\\";

/// InstallServices: the ServiceInstall table's services of the components
/// installed, each run from its component's key file.
fn install_services(se: &mut Session, host: &mut dyn Host) -> u32 {
    let cols = ["Name", "DisplayName", "LoadOrderGroup", "Dependencies", "StartName", "Arguments", "Component_", "Description"];
    let rows: Vec<(Vec<String>, [i32; 3])> = se
        .db
        .rows("ServiceInstall")
        .map(|r| (cols.iter().map(|c| r.s(c).to_string()).collect(), ["ServiceType", "StartType", "ErrorControl"].map(|c| r.int(c).unwrap_or(0))))
        .collect();
    for (t, n) in rows {
        let comp = &t[6];
        if se.components.get(comp).map(|x| x.action) != Some(ST_LOCAL) {
            continue;
        }
        let file = se.db.rows("Component").find(|r| r.s("Component") == comp.as_str()).map(|r| r.s("KeyPath").to_string()).unwrap_or_default();
        let Some(path) = se.file_target(&file) else { continue };
        let f: Vec<String> = t.iter().map(|x| se.format(Some(&*host), x)).collect();
        let key = format!("{SERVICES}{}", f[0]);
        let mut image = if path.contains(' ') { format!("\"{path}\"") } else { path };
        if !f[5].is_empty() {
            image = format!("{image} {}", f[5]);
        }
        host.log(&format!("Installing service {} ({})", f[0], image));
        let sz = |s: &str| Some(RegVal::Sz(s.to_string())).filter(|_| !s.is_empty());
        let deps: Vec<String> = f[3].split('\0').filter(|d| !d.is_empty()).map(|d| d.to_string()).collect();
        let vals = [
            ("Type", Some(RegVal::Dword(n[0] as u32))),
            ("Start", Some(RegVal::Dword(n[1] as u32))),
            // (0x8000: the installation fails without it.)
            ("ErrorControl", Some(RegVal::Dword(n[2] as u32 & 0x7fff))),
            ("ImagePath", Some(RegVal::ExpandSz(image))),
            ("DisplayName", sz(if f[1].is_empty() { &f[0] } else { &f[1] })),
            ("Group", sz(&f[2])),
            ("DependOnService", Some(RegVal::MultiSz(deps)).filter(|v| !matches!(v, RegVal::MultiSz(d) if d.is_empty()))),
            ("ObjectName", sz(if f[4].is_empty() { "LocalSystem" } else { &f[4] })),
            ("Description", sz(&f[7])),
        ];
        for (name, v) in vals {
            if let Some(v) = v
                && !host.reg_set(HKLM, &key, name, Some(&v))
            {
                // "Service could not be installed"
                se.error(host, MSG_ERROR | 0x10, 1923, &[&f[1], &f[0]]);
                return ERROR_INSTALL_FAILURE;
            }
        }
    }
    ERROR_SUCCESS
}

/// StartServices (1), StopServices (2), DeleteServices (8): what the
/// ServiceControl table asks for when a component is installed, or, four
/// bits up, removed.
fn control_services(se: &mut Session, host: &mut dyn Host, what: i32) -> u32 {
    let rows: Vec<(String, String, i32, String)> =
        se.db.rows("ServiceControl").map(|r| (r.s("Name").to_string(), r.s("Arguments").to_string(), r.int("Event").unwrap_or(0), r.s("Component_").to_string())).collect();
    for (name, args, event, comp) in rows {
        let wanted = match se.components.get(&comp).map(|x| x.action) {
            Some(ST_LOCAL) => event & what != 0,
            Some(ST_ABSENT) => event & what << 4 != 0,
            _ => false,
        };
        let name = se.format(Some(&*host), &name);
        let key = format!("{SERVICES}{name}");
        if !wanted || name.is_empty() || host.reg_get(HKLM, &key, "ImagePath").is_none() {
            continue;
        }
        match what {
            8 => {
                host.log(&format!("Deleting service {name}"));
                host.reg_delete_key(HKLM, &key);
            }
            _ => {
                let args = se.format(Some(&*host), &args);
                let ok = host.control_service(&name, &args, what == 1);
                host.log(&format!("{} service {name}: {}", if what == 1 { "Starting" } else { "Stopping" }, if ok { "done" } else { "it did not" }));
            }
        }
    }
    ERROR_SUCCESS
}

/// PublishComponents / UnpublishComponents: the PublishComponent table's
/// qualified components (a category GUID and a qualifier naming a
/// component, with data for the program) of components installed
/// (removed), for MsiProvideQualifiedComponent and
/// MsiEnumComponentQualifiers (Office finds its Assistant characters,
/// templates and converters so).
fn publish_components(se: &mut Session, host: &mut dyn Host, publish: bool) -> u32 {
    let pc = se.get("ProductCode");
    if pc.is_empty() {
        return ERROR_SUCCESS;
    }
    let rows: Vec<(String, String, String, String)> = se
        .db
        .rows("PublishComponent")
        .map(|r| (r.s("ComponentId").to_string(), r.s("Qualifier").to_string(), r.s("Component_").to_string(), r.s("AppData").to_string()))
        .collect();
    for (cat, qual, comp, data) in rows {
        let Some(c) = se.components.get(&comp) else { continue };
        let key = format!("{}\\{}", QUALIFIED, cat);
        if publish && c.action == ST_LOCAL {
            let v = RegVal::MultiSz(alloc::vec![pc.clone(), c.id.clone(), data]);
            host.reg_set(HKLM, &key, &qual, Some(&v));
        } else if !publish && c.action == ST_ABSENT || se.get("REMOVE") == "ALL" {
            host.reg_delete_value(HKLM, &key, &qual);
        }
    }
    ERROR_SUCCESS
}

/// Where Windows lists the fonts it loads at startup (rs2's GDI adds
/// them when a program asks for them).
const FONTS_KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";

/// RegisterFonts / UnregisterFonts: the Font table's files of components
/// installed (removed) listed in (taken from) the fonts key, under their
/// title, or the font's full name and " (TrueType)" without one; a file
/// in the Fonts folder by its bare name.
fn register_fonts(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let rows: Vec<(String, String)> = se.db.rows("Font").map(|r| (r.s("File_").to_string(), r.s("FontTitle").to_string())).collect();
    let fonts_dir = se.get("FontsFolder");
    for (f, title) in rows {
        let comp = se.db.rows("File").find(|r| r.s("File") == f).map(|r| r.s("Component_").to_string()).unwrap_or_default();
        let a = se.components.get(&comp).map(|x| x.action).unwrap_or(ST_UNKNOWN);
        if (register && a != ST_LOCAL) || (!register && a != ST_ABSENT) {
            continue;
        }
        let Some(path) = se.file_target(&f) else { continue };
        let title = if !title.is_empty() {
            title
        } else {
            match host.read_file(&path).and_then(|d| font_full_name(&d)) {
                Some(n) => format!("{} (TrueType)", n),
                None => continue,
            }
        };
        let (dir, name) = path.rsplit_once('\\').map(|(d, n)| (format!("{}\\", d), n.to_string())).unwrap_or_default();
        let data = if !fonts_dir.is_empty() && dir.eq_ignore_ascii_case(&fonts_dir) { name } else { path.clone() };
        if register {
            host.reg_set(HKLM, FONTS_KEY, &title, Some(&s(&data)));
            host.log(&format!("font {} = {}", title, data));
        } else {
            host.reg_delete_value(HKLM, FONTS_KEY, &title);
        }
    }
    ERROR_SUCCESS
}

/// A TrueType or OpenType font's full name (name ID 4; Windows' English
/// one first), from the first font of a collection.
pub fn font_full_name(d: &[u8]) -> Option<String> {
    let be16 = |o: usize| d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let be32 = |o: usize| d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let base = if d.get(..4)? == b"ttcf" { be32(12)? } else { 0 };
    let n = be16(base + 4)?;
    let name = (0..n.min(64)).map(|i| base + 12 + 16 * i).find(|&r| d.get(r..r + 4) == Some(b"name"))?;
    let t = be32(name + 8)?;
    let (count, strings) = (be16(t + 2)?, t + be16(t + 4)?);
    let mut best: Option<(u32, String)> = None;
    for i in 0..count.min(1024) {
        let r = t + 6 + 12 * i;
        let (plat, enc, lang, id, len, off) = (be16(r)?, be16(r + 2)?, be16(r + 4)?, be16(r + 6)?, be16(r + 8)?, be16(r + 10)?);
        if id != 4 {
            continue;
        }
        let raw = d.get(strings + off..strings + off + len)?;
        let (rank, text) = match plat {
            3 if enc <= 1 || enc == 10 => {
                let w: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                (if lang == 0x409 { 3 } else { 2 }, String::from_utf16_lossy(&w))
            }
            1 if enc == 0 => (1, raw.iter().map(|&c| if c < 0x80 { c as char } else { '?' }).collect()),
            _ => continue,
        };
        if best.as_ref().is_none_or(|b| rank > b.0) {
            best = Some((rank, text));
        }
    }
    best.map(|b| b.1).filter(|n| !n.is_empty())
}

/// A GUID as Windows Installer names registry keys with it: the first
/// three groups backwards, then each two digits of the others.
pub fn packed(guid: &str) -> Option<String> {
    let h: Vec<char> = guid.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_uppercase()).collect();
    if h.len() != 32 {
        return None;
    }
    let mut at = 0;
    let mut out = String::new();
    for n in [8, 4, 4, 2, 2, 2, 2, 2, 2, 2, 2] {
        out.extend(h[at..at + n].iter().rev());
        at += n;
    }
    Some(out)
}

/// The keys other programs look for installed products in (ArtCraft's
/// launcher: who a product is installed for), as Windows Installer has
/// them: `Products\packed product code`, `UpgradeCodes\packed upgrade code`.
/// For everyone they are in HKLM, for one user in HKCU.
fn advertised(everyone: bool) -> (u32, &'static str) {
    if everyone { (HKLM, "SOFTWARE\\Classes\\Installer") } else { (HKCU, "Software\\Microsoft\\Installer") }
}

fn advertise(se: &Session, host: &mut dyn Host) {
    let everyone = !se.get("ALLUSERS").is_empty();
    let (root, at) = advertised(everyone);
    let Some(pc) = packed(&se.get("ProductCode")) else { return };
    let key = format!("{at}\\Products\\{pc}");
    let v = se.get("ProductVersion");
    let mut v = v.split('.').map(|x| x.trim().parse::<u32>().unwrap_or(0));
    let mut part = || v.next().unwrap_or(0);
    let version = part() << 24 | (part() & 0xff) << 16 | part() & 0xffff;
    let mut set = |k: &str, n: &str, v: RegVal| {
        host.reg_set(root, k, n, Some(&v));
    };
    set(&key, "ProductName", s(&se.get("ProductName")));
    set(&key, "PackageCode", s(&packed(&se.get("PackageCode")).unwrap_or_default()));
    set(&key, "Language", RegVal::Dword(se.get("ProductLanguage").trim().parse().unwrap_or(0)));
    set(&key, "Version", RegVal::Dword(version));
    set(&key, "Assignment", RegVal::Dword(everyone as u32));
    set(&key, "AdvertiseFlags", RegVal::Dword(0x184));
    set(&key, "InstanceType", RegVal::Dword(0));
    set(&key, "AuthorizedLUAApp", RegVal::Dword(0));
    set(&key, "DeploymentFlags", RegVal::Dword(3));
    let list = format!("{key}\\SourceList");
    let file = se.package_path.rsplit('\\').next().unwrap_or("").to_string();
    set(&list, "PackageName", s(&file));
    set(&list, "LastUsedSource", RegVal::ExpandSz(format!("n;1;{}", se.get("SourceDir"))));
    set(&format!("{list}\\Net"), "1", RegVal::ExpandSz(se.get("SourceDir")));
    if let Some(up) = packed(&se.get("UpgradeCode")) {
        set(&format!("{at}\\UpgradeCodes\\{up}"), &pc, s(""));
    }
}

/// Take product `pc` out of them again, whoever it was installed for.
fn unadvertise(host: &mut dyn Host, pc: &str, upgrade: &str) {
    let Some(pc) = packed(pc) else { return };
    for everyone in [true, false] {
        let (root, at) = advertised(everyone);
        host.reg_delete_key(root, &format!("{at}\\Products\\{pc}"));
        if let Some(up) = packed(upgrade) {
            let k = format!("{at}\\UpgradeCodes\\{up}");
            host.reg_delete_value(root, &k, &pc);
            if host.reg_enum(root, &k, false).is_empty() {
                host.reg_delete_key(root, &k);
            }
        }
    }
}

fn register_product(se: &mut Session, host: &mut dyn Host) -> u32 {
    let pc = se.get("ProductCode");
    if pc.is_empty() || se.get("REMOVE") == "ALL" {
        return ERROR_SUCCESS;
    }
    let key = format!("{}\\{}", PRODUCTS, pc);
    let set = |host: &mut dyn Host, k: &str, n: &str, v: &str| {
        host.reg_set(HKLM, k, n, Some(&s(v)));
    };
    let today = se.get("Date");
    let pairs = [
        ("ProductName", se.get("ProductName")),
        ("VersionString", se.get("ProductVersion")),
        ("Publisher", se.get("Manufacturer")),
        ("Language", se.get("ProductLanguage")),
        ("PackageCode", se.get("PackageCode")),
        ("UpgradeCode", se.get("UpgradeCode")),
        ("InstallLocation", se.get("ARPINSTALLLOCATION")),
        ("InstallSource", se.get("SourceDir")),
        ("LocalPackage", se.get("RS2LOCALPACKAGE")),
        ("PackageName", se.package_path.rsplit('\\').next().unwrap_or("").to_string()),
        ("InstallDate", today.clone()),
        ("AssignmentType", if se.get("ALLUSERS").is_empty() { "0".into() } else { "1".into() }),
        ("ProductID", se.get("ProductID")),
        ("RegOwner", se.get("USERNAME")),
        ("RegCompany", se.get("COMPANYNAME")),
        ("HelpLink", se.get("ARPHELPLINK")),
        ("URLInfoAbout", se.get("ARPURLINFOABOUT")),
        ("URLUpdateInfo", se.get("ARPURLUPDATEINFO")),
        ("Transforms", se.get("TRANSFORMS")),
    ];
    for (n, v) in &pairs {
        set(host, &key, n, v);
    }
    let up = se.get("UpgradeCode");
    if !up.is_empty() {
        host.reg_set(HKLM, &format!("{}\\{}", UPGRADE_CODES, up), &pc, Some(&s("")));
    }
    advertise(se, host);
    // Add/Remove Programs.
    if se.prop("ARPSYSTEMCOMPONENT").is_none() {
        let u = format!("{}\\{}", UNINSTALL, pc);
        let root = uninstall_root(se);
        let set = |host: &mut dyn Host, k: &str, n: &str, v: &str| {
            host.reg_set(root, k, n, Some(&s(v)));
        };
        set(host, &u, "DisplayName", &se.get("ProductName"));
        set(host, &u, "DisplayVersion", &se.get("ProductVersion"));
        set(host, &u, "Publisher", &se.get("Manufacturer"));
        set(host, &u, "InstallLocation", &se.get("ARPINSTALLLOCATION"));
        set(host, &u, "InstallSource", &se.get("SourceDir"));
        set(host, &u, "InstallDate", &today);
        set(host, &u, "UninstallString", &format!("MsiExec.exe /X{}", pc));
        host.reg_set(root, &u, "WindowsInstaller", Some(&RegVal::Dword(1)));
        if let Some(i) = se.prop("ARPPRODUCTICON") {
            set(host, &u, "DisplayIcon", &i);
        }
        if se.prop("ARPNOMODIFY").is_some() {
            host.reg_set(root, &u, "NoModify", Some(&RegVal::Dword(1)));
        }
        if se.prop("ARPNOREMOVE").is_some() {
            host.reg_set(root, &u, "NoRemove", Some(&RegVal::Dword(1)));
        }
        if se.prop("ARPNOREPAIR").is_some() {
            host.reg_set(root, &u, "NoRepair", Some(&RegVal::Dword(1)));
        }
    }
    ERROR_SUCCESS
}

fn publish_features(se: &mut Session, host: &mut dyn Host) -> u32 {
    let pc = se.get("ProductCode");
    if pc.is_empty() || se.get("REMOVE") == "ALL" {
        return ERROR_SUCCESS;
    }
    let names: Vec<(String, i32, i32)> = se.features.iter().map(|(k, f)| (k.clone(), f.installed, f.action)).collect();
    for (f, inst, act) in names {
        let st = if act == ST_UNKNOWN { inst } else { act };
        let st = if st == ST_UNKNOWN { ST_ABSENT } else { st };
        host.reg_set(HKLM, &format!("{}\\{}\\Features", PRODUCTS, pc), &f, Some(&s(&st.to_string())));
    }
    ERROR_SUCCESS
}

fn process_components(se: &mut Session, host: &mut dyn Host) -> u32 {
    let pc = se.get("ProductCode");
    if pc.is_empty() {
        return ERROR_SUCCESS;
    }
    let names: Vec<String> = se.components.keys().cloned().collect();
    for c in names {
        let x = se.components[&c].clone();
        let k = format!("{}\\{}\\Components", PRODUCTS, pc);
        let ki = format!("{}\\{}\\ComponentIds", PRODUCTS, pc);
        if x.action == ST_LOCAL {
            // The key path: a file's path, a registry key's, or the
            // directory.
            let path = if x.keypath.is_empty() || x.attributes & 4 != 0 { comp_dir(se, &c).unwrap_or_default() } else { se.file_target(&x.keypath).unwrap_or_else(|| comp_dir(se, &c).unwrap_or_default()) };
            host.reg_set(HKLM, &k, &c, Some(&s(&path)));
            if !x.id.is_empty() {
                host.reg_set(HKLM, &ki, &x.id, Some(&s(&path)));
            }
        } else if x.action == ST_ABSENT {
            host.reg_delete_value(HKLM, &k, &c);
            if !x.id.is_empty() {
                host.reg_delete_value(HKLM, &ki, &x.id);
            }
        }
    }
    if se.get("REMOVE") == "ALL" {
        return unregister_product(se, host);
    }
    ERROR_SUCCESS
}

fn unregister_product(se: &mut Session, host: &mut dyn Host) -> u32 {
    let pc = se.get("ProductCode");
    if pc.is_empty() {
        return ERROR_SUCCESS;
    }
    host.reg_delete_key(HKLM, &format!("{}\\{}", PRODUCTS, pc));
    host.reg_delete_key(uninstall_root(se), &format!("{}\\{}", UNINSTALL, pc));
    let up = se.get("UpgradeCode");
    if !up.is_empty() {
        host.reg_delete_value(HKLM, &format!("{}\\{}", UPGRADE_CODES, up), &pc);
    }
    unadvertise(host, &pc, &up);
    ERROR_SUCCESS
}

fn remove_existing(se: &mut Session, host: &mut dyn Host) -> u32 {
    // Products FindRelatedProducts found for upgrade rows that remove
    // (not OnlyDetect, attribute 2): their registration goes; their files
    // are overwritten by this install.
    let rows: Vec<(String, i32)> = se.db.rows("Upgrade").map(|r| (r.s("ActionProperty").to_string(), r.int("Attributes").unwrap_or(0))).collect();
    for (prop, attr) in rows {
        if attr & 2 != 0 {
            continue;
        }
        for p in se.get(&prop).split(';').filter(|p| !p.is_empty()).map(|p| p.to_string()).collect::<Vec<_>>() {
            host.log(&format!("RemoveExistingProducts: {} (registration only)", p));
            let up = host.reg_get(HKLM, &format!("{}\\{}", PRODUCTS, p), "UpgradeCode").map_or(String::new(), |v| v.text());
            unadvertise(host, &p, &up);
            host.reg_delete_value(HKLM, &format!("{}\\{}", UPGRADE_CODES, up), &p);
            host.reg_delete_key(HKLM, &format!("{}\\{}", PRODUCTS, p));
            host.reg_delete_key(HKLM, &format!("{}\\{}", UNINSTALL, p));
            if se.views {
                host.reg_delete_key(HKLM | VIEW32, &format!("{}\\{}", UNINSTALL, p));
            }
        }
    }
    ERROR_SUCCESS
}

// ---- COM classes, ProgIDs, extensions, MIME types, type libraries ----

/// Whether a component is being installed (`register`) or removed.
fn comp_acts(se: &Session, comp: &str, register: bool) -> bool {
    let a = se.components.get(comp).map(|x| x.action).unwrap_or(ST_UNKNOWN);
    if register { a == ST_LOCAL } else { a == ST_ABSENT || se.get("REMOVE") == "ALL" }
}

/// The full path of a component's key file.
fn comp_key_file(se: &Session, comp: &str) -> Option<String> {
    let kp = se.components.get(comp)?.keypath.clone();
    if kp.is_empty() {
        return None;
    }
    se.file_target(&kp)
}

fn base_name(p: &str) -> &str {
    p.rsplit('\\').next().unwrap_or(p)
}

/// The icon file of the Icon table's entry (written out), "path,index".
fn icon_ref(se: &mut Session, host: &mut dyn Host, icon: &str, index: Option<i32>) -> Option<String> {
    if icon.is_empty() {
        return None;
    }
    let f = icon_file(se, host, icon)?;
    Some(format!("{},{}", f, index.unwrap_or(0)))
}

/// RegisterClassInfo / UnregisterClassInfo: the Class table's COM
/// classes of components installed (removed), under HKCR\CLSID: the
/// description, the server (the component's key file; LocalServer's
/// with the arguments), ProgID, VersionIndependentProgID, AppID,
/// InprocHandler, DefaultIcon.
fn class_info(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    struct Cls {
        clsid: String,
        context: String,
        comp: String,
        progid: String,
        desc: String,
        appid: String,
        icon: String,
        icon_index: Option<i32>,
        handler: String,
        arg: String,
        attrs: i32,
    }
    let rows: Vec<Cls> = se
        .db
        .rows("Class")
        .map(|r| Cls {
            clsid: r.s("CLSID").to_string(),
            context: r.s("Context").to_string(),
            comp: r.s("Component_").to_string(),
            progid: r.s("ProgId_Default").to_string(),
            desc: r.s("Description").to_string(),
            appid: r.s("AppId_").to_string(),
            icon: r.s("Icon_").to_string(),
            icon_index: r.int("IconIndex"),
            handler: r.s("DefInprocHandler").to_string(),
            arg: r.s("Argument").to_string(),
            attrs: r.int("Attributes").unwrap_or(0),
        })
        .collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    for c in rows {
        if !comp_acts(se, &c.comp, register) {
            continue;
        }
        let key = format!("CLSID\\{}", c.clsid);
        let hkcr = HKCR | view(se, &c.comp);
        if !register {
            host.reg_delete_key(hkcr, &key);
            continue;
        }
        let Some(file) = comp_key_file(se, &c.comp) else { continue };
        // 0x1 (msidbClassAttributesRelativePath): the file's name alone.
        let file = if c.attrs & 1 != 0 { base_name(&file).to_string() } else { file };
        let mut server = file.clone();
        if !c.arg.is_empty() {
            server = format!("{} {}", server, se.format(Some(&*host), &c.arg));
        }
        action_data(host, &[&c.clsid, &c.desc]);
        if done.insert(c.clsid.clone()) && !c.desc.is_empty() {
            host.reg_set(hkcr, &key, "", Some(&s(&c.desc)));
        }
        host.reg_set(hkcr, &format!("{}\\{}", key, c.context), "", Some(&s(&server)));
        if !c.progid.is_empty() {
            host.reg_set(hkcr, &format!("{}\\ProgID", key), "", Some(&s(&c.progid)));
            // The version-independent ProgID: the one whose child is this.
            if let Some((vi, _)) = se.db.rows("ProgId").find(|r| r.s("ProgId") == c.progid).map(|r| (r.s("ProgId_Parent").to_string(), ())) {
                if !vi.is_empty() {
                    host.reg_set(hkcr, &format!("{}\\VersionIndependentProgID", key), "", Some(&s(&vi)));
                }
            }
        }
        if !c.appid.is_empty() {
            host.reg_set(hkcr, &key, "AppID", Some(&s(&c.appid)));
            app_id(se, host, hkcr, &c.appid);
        }
        if !c.handler.is_empty() {
            let h = match c.handler.as_str() {
                "1" => "ole2.dll",
                "2" | "3" => "ole32.dll",
                x => x,
            };
            let sub = if c.context.ends_with("32") { "InprocHandler32" } else { "InprocHandler" };
            host.reg_set(hkcr, &format!("{}\\{}", key, sub), "", Some(&s(h)));
        }
        if let Some(i) = icon_ref(se, host, &c.icon, c.icon_index) {
            host.reg_set(hkcr, &format!("{}\\DefaultIcon", key), "", Some(&s(&i)));
        }
    }
    ERROR_SUCCESS
}

/// The AppId table's entry for a class: HKCR\AppID\{id}.
fn app_id(se: &mut Session, host: &mut dyn Host, hkcr: u32, id: &str) {
    let Some((rs, lsvc, dllsur, act, sp, rr)) = se.db.rows("AppId").find(|r| r.s("AppId") == id).map(|r| {
        (
            r.s("RemoteServerName").to_string(),
            r.s("LocalService").to_string(),
            r.s("DllSurrogate").to_string(),
            r.int("ActivateAtStorage"),
            r.s("ServiceParameters").to_string(),
            r.int("RunAsInteractiveUser"),
        )
    }) else {
        return;
    };
    let key = format!("AppID\\{}", id);
    host.reg_set(hkcr, &key, "", None);
    let str_vals = [("RemoteServerName", rs), ("LocalService", lsvc), ("DllSurrogate", dllsur), ("ServiceParameters", sp)];
    for (n, v) in str_vals {
        if !v.is_empty() {
            let v = se.format(Some(&*host), &v);
            host.reg_set(hkcr, &key, n, Some(&s(&v)));
        }
    }
    if act == Some(1) {
        host.reg_set(hkcr, &key, "ActivateAtStorage", Some(&s("Y")));
    }
    if rr == Some(1) {
        host.reg_set(hkcr, &key, "RunAs", Some(&s("Interactive User")));
    }
}

/// The class a ProgID stands for: its own, else its parent's.
fn progid_class(se: &Session, progid: &str) -> Option<String> {
    let mut p = progid.to_string();
    for _ in 0..4 {
        let (cls, parent) = se.db.rows("ProgId").find(|r| r.s("ProgId") == p).map(|r| (r.s("Class_").to_string(), r.s("ProgId_Parent").to_string()))?;
        if !cls.is_empty() {
            return Some(cls);
        }
        if parent.is_empty() {
            return None;
        }
        p = parent;
    }
    None
}

/// The component of a class (any of its contexts).
fn class_comp(se: &Session, clsid: &str) -> Option<String> {
    se.db.rows("Class").find(|r| r.s("CLSID") == clsid).map(|r| r.s("Component_").to_string())
}

/// RegisterProgIdInfo / UnregisterProgIdInfo: the ProgId table's names of
/// classes registered (or those of extensions), under HKCR: the
/// description, CLSID, CurVer (a version-independent one's current
/// version), DefaultIcon.
fn progid_info(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let rows: Vec<(String, String, String, String, Option<i32>)> = se
        .db
        .rows("ProgId")
        .map(|r| (r.s("ProgId").to_string(), r.s("ProgId_Parent").to_string(), r.s("Description").to_string(), r.s("Icon_").to_string(), r.int("IconIndex")))
        .collect();
    for (progid, parent, desc, icon, index) in rows {
        let cls = progid_class(se, &progid);
        // Whose component decides: the class's, else an extension's.
        let comp = cls
            .as_deref()
            .and_then(|c| class_comp(se, c))
            .or_else(|| se.db.rows("Extension").find(|r| r.s("ProgId_") == progid).map(|r| r.s("Component_").to_string()));
        let Some(comp) = comp else { continue };
        if !comp_acts(se, &comp, register) {
            continue;
        }
        let hkcr = HKCR | view(se, &comp);
        if !register {
            host.reg_delete_key(hkcr, &progid);
            continue;
        }
        action_data(host, &[&progid]);
        if !desc.is_empty() {
            host.reg_set(hkcr, &progid, "", Some(&s(&desc)));
        } else {
            host.reg_set(hkcr, &progid, "", None);
        }
        if let Some(c) = &cls {
            host.reg_set(hkcr, &format!("{}\\CLSID", progid), "", Some(&s(c)));
        }
        if parent.is_empty() {
            // Version-independent: CurVer is its child (the current one).
            if let Some(child) = se.db.rows("ProgId").find(|r| r.s("ProgId_Parent") == progid).map(|r| r.s("ProgId").to_string()) {
                host.reg_set(hkcr, &format!("{}\\CurVer", progid), "", Some(&s(&child)));
            }
        }
        if let Some(i) = icon_ref(se, host, &icon, index) {
            host.reg_set(hkcr, &format!("{}\\DefaultIcon", progid), "", Some(&s(&i)));
        }
    }
    ERROR_SUCCESS
}

/// RegisterExtensionInfo / UnregisterExtensionInfo: the Extension table's
/// file extensions of components installed (removed), under HKCR: the
/// ProgID, Content Type, and the Verb table's commands (the component's
/// key file and the verb's arguments) under the ProgID's shell key.
fn extension_info(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let rows: Vec<(String, String, String, String)> = se
        .db
        .rows("Extension")
        .map(|r| (r.s("Extension").to_string(), r.s("Component_").to_string(), r.s("ProgId_").to_string(), r.s("MIME_").to_string()))
        .collect();
    for (ext, comp, progid, mime) in rows {
        if !comp_acts(se, &comp, register) {
            continue;
        }
        let hkcr = HKCR | view(se, &comp);
        let key = format!(".{}", ext);
        if !register {
            if !progid.is_empty() && host.reg_get(hkcr, &key, "").map(|v| v.text()) == Some(progid.clone()) {
                host.reg_delete_key(hkcr, &key);
            }
            continue;
        }
        action_data(host, &[&ext]);
        if !progid.is_empty() {
            host.reg_set(hkcr, &key, "", Some(&s(&progid)));
        } else {
            host.reg_set(hkcr, &key, "", None);
        }
        if !mime.is_empty() {
            host.reg_set(hkcr, &key, "Content Type", Some(&s(&mime)));
        }
        let Some(file) = comp_key_file(se, &comp) else { continue };
        let owner = if progid.is_empty() { key.clone() } else { progid.clone() };
        let mut verbs: Vec<(i32, String, String, String)> = se
            .db
            .rows("Verb")
            .filter(|r| r.s("Extension_") == ext)
            .map(|r| (r.int("Sequence").unwrap_or(i32::MAX), r.s("Verb").to_string(), r.s("Command").to_string(), r.s("Argument").to_string()))
            .collect();
        verbs.sort();
        for (i, (_, verb, command, arg)) in verbs.iter().enumerate() {
            let vk = format!("{}\\shell\\{}", owner, verb);
            if !command.is_empty() {
                host.reg_set(hkcr, &vk, "", Some(&s(command)));
            }
            let arg = se.format(Some(&*host), arg);
            let cmd = if arg.is_empty() { format!("\"{}\"", file) } else { format!("\"{}\" {}", file, arg) };
            host.reg_set(hkcr, &format!("{}\\command", vk), "", Some(&s(&cmd)));
            if i == 0 {
                host.reg_set(hkcr, &format!("{}\\shell", owner), "", Some(&s(verb)));
            }
        }
    }
    ERROR_SUCCESS
}

/// RegisterMIMEInfo / UnregisterMIMEInfo: the MIME table's content types
/// of extensions registered, under HKCR\MIME\Database\Content Type.
fn mime_info(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let rows: Vec<(String, String, String)> = se.db.rows("MIME").map(|r| (r.s("ContentType").to_string(), r.s("Extension_").to_string(), r.s("CLSID").to_string())).collect();
    for (ct, ext, clsid) in rows {
        let Some(comp) = se.db.rows("Extension").find(|r| r.s("Extension") == ext).map(|r| r.s("Component_").to_string()) else { continue };
        if !comp_acts(se, &comp, register) {
            continue;
        }
        let hkcr = HKCR | view(se, &comp);
        let key = format!("MIME\\Database\\Content Type\\{}", ct);
        if !register {
            host.reg_delete_key(hkcr, &key);
            continue;
        }
        host.reg_set(hkcr, &key, "Extension", Some(&s(&format!(".{}", ext))));
        if !clsid.is_empty() {
            host.reg_set(hkcr, &key, "CLSID", Some(&s(&clsid)));
        }
    }
    ERROR_SUCCESS
}

/// RegisterTypeLibraries / UnregisterTypeLibraries: the TypeLib table's
/// libraries in components installed (removed), by RegisterTypeLib (the
/// host's), which registers their interfaces too; else their keys under
/// HKCR\TypeLib.
fn type_libraries(se: &mut Session, host: &mut dyn Host, register: bool) -> u32 {
    let rows: Vec<(String, i32, String, i32, String, String)> = se
        .db
        .rows("TypeLib")
        .map(|r| (r.s("LibID").to_string(), r.int("Language").unwrap_or(0), r.s("Component_").to_string(), r.int("Version").unwrap_or(0), r.s("Description").to_string(), r.s("Directory_").to_string()))
        .collect();
    for (libid, lang, comp, version, desc, dir) in rows {
        if !comp_acts(se, &comp, register) {
            continue;
        }
        let hkcr = HKCR | view(se, &comp);
        let Some(file) = comp_key_file(se, &comp) else { continue };
        action_data(host, &[&libid, &file]);
        if host.register_type_lib(&file, register) {
            continue;
        }
        // Version: the minor in the low 8 bits, the major above.
        let ver = format!("{}.{:x}", (version >> 8) & 0xffff, version & 0xff);
        let key = format!("TypeLib\\{}\\{}", libid, ver);
        if !register {
            host.reg_delete_key(hkcr, &key);
            continue;
        }
        if !desc.is_empty() {
            host.reg_set(hkcr, &key, "", Some(&s(&desc)));
        }
        host.reg_set(hkcr, &format!("{}\\{:x}\\{}", key, lang, if se.views && is64(se, &comp) { "win64" } else { "win32" }), "", Some(&s(&file)));
        host.reg_set(hkcr, &format!("{}\\FLAGS", key), "", Some(&s("0")));
        let help = if dir.is_empty() { parent_dir(&file).to_string() } else { se.get(&dir) };
        if !help.is_empty() {
            host.reg_set(hkcr, &format!("{}\\HELPDIR", key), "", Some(&s(help.trim_end_matches('\\'))));
        }
    }
    ERROR_SUCCESS
}
