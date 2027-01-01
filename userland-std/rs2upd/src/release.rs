//! Which release is the latest, and whether it is newer than a system.

use serde_json::Value;

const ISO: &str = "rs2-live.iso";

#[derive(Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    /// Published on this day (YYYY-MM-DD).
    pub date: String,
    pub url: String,
    pub size: u64,
    /// In lower-case hexadecimal.
    pub sha256: String,
}

/// The newest release in GitHub's list that has its live ISO (it is attached
/// about an hour after the release is made); drafts and pre-releases do not
/// count.
pub fn latest(list: &Value) -> Option<Release> {
    let all = list.as_array()?.iter().filter(|r| r["draft"] != true && r["prerelease"] != true);
    let mut found: Vec<Release> = all
        .filter_map(|r| {
            let a = r["assets"].as_array()?.iter().find(|a| a["name"] == ISO && a["state"].as_str().is_none_or(|s| s == "uploaded"))?;
            let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
            Some(Release {
                tag: r["tag_name"].as_str()?.to_string(),
                date: r["published_at"].as_str()?.get(..10)?.to_string(),
                url: a["browser_download_url"].as_str()?.to_string(),
                size: a["size"].as_u64()?,
                sha256: (sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha256)?,
            })
        })
        .collect();
    found.sort_by_key(|r| (number(&r.tag), r.date.clone()));
    found.pop()
}

/// v0.0.10 as numbers.
fn number(tag: &str) -> Option<Vec<u32>> {
    tag.strip_prefix('v')?.split('.').map(|n| n.parse().ok()).collect()
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Newer,
    Same,
    Older,
}

/// The release against the system whose `\RS2\VERSION` is `here`: "rs2
/// v0.0.8 COMMIT built DATE" for a release, by number; "rs2 COMMIT built
/// DATE" for a build in between, by day. What says neither is older.
pub fn compare(here: &str, r: &Release) -> Verdict {
    let mut order = None;
    if let (Some(h), Some(n)) = (here.split_whitespace().nth(1).and_then(number), number(&r.tag)) {
        order = Some(n.cmp(&h));
    } else if let Some((_, day)) = here.split_once(" built ") {
        // Built on the day of the release: no way to tell, and most likely
        // from sources after it.
        order = Some(r.date.as_str().cmp(day.trim()).then(std::cmp::Ordering::Less));
    }
    match order {
        None | Some(std::cmp::Ordering::Greater) => Verdict::Newer,
        Some(std::cmp::Ordering::Equal) => Verdict::Same,
        Some(std::cmp::Ordering::Less) => Verdict::Older,
    }
}
