//! Fetching images: the registry protocol (OCI distribution), from Docker
//! Hub and others.

use serde_json::Value;
use url::Url;
use webcore::http::{self, CacheMode, Response};

use crate::store::{self, Image, Res};

/// An image's name, taken apart.
pub struct Name {
    pub host: String,
    pub repo: String,
    /// A tag, or a digest.
    pub tag: String,
    /// As it is shown and kept.
    pub full: String,
}

impl Name {
    pub fn parse(s: &str) -> Res<Name> {
        let (rest, digest) = match s.split_once('@') {
            Some((r, d)) => (r, Some(d)),
            None => (s, None),
        };
        let slash = rest.rfind('/').map_or(0, |i| i + 1);
        let (rest, tag) = match rest[slash..].find(':') {
            Some(i) => (&rest[..slash + i], &rest[slash + i + 1..]),
            None => (rest, "latest"),
        };
        let (host, repo) = match rest.split_once('/') {
            Some((h, r)) if h.contains(['.', ':']) || h == "localhost" => (h, r),
            _ => ("docker.io", rest),
        };
        let ok = |s: &str, more: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || more.as_bytes().contains(&b));
        if !ok(repo, "._-/") || !ok(tag, "._-") || !ok(host, ".-:") || digest.is_some_and(|d| store::blob(d).is_err()) {
            return Err(format!("invalid image name: {s}"));
        }
        let repo = if host == "docker.io" && !repo.contains('/') { format!("library/{repo}") } else { repo.to_string() };
        let shown = if host == "docker.io" { repo.strip_prefix("library/").unwrap_or(&repo).to_string() } else { format!("{host}/{repo}") };
        let full = match digest {
            Some(d) => format!("{shown}@{d}"),
            None => format!("{shown}:{tag}"),
        };
        Ok(Name { host: host.into(), repo, tag: digest.unwrap_or(tag).into(), full })
    }
}

/// Plain HTTP only for this machine and private networks' addresses.
fn plain(host: &str) -> bool {
    let h = host.split(':').next().unwrap_or("");
    let Ok(a) = h.parse::<std::net::Ipv4Addr>() else { return h == "localhost" };
    a.is_loopback() || a.is_private()
}

struct Session {
    base: String,
    repo: String,
    token: Option<String>,
}

const KINDS: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

impl Session {
    fn get(&mut self, path: &str) -> Res<Response> {
        let url = Url::parse(&format!("{}/v2/{}/{path}", self.base, self.repo)).map_err(|e| e.to_string())?;
        for _ in 0..2 {
            let mut h = vec![("Accept".to_string(), if path.starts_with("blobs") { "*/*" } else { KINDS }.to_string())];
            if let Some(t) = &self.token {
                h.push(("Authorization".into(), format!("Bearer {t}")));
            }
            let r = http::request("GET", &url, &h, None, CacheMode::NoStore).map_err(|e| format!("{url}: {e}"))?;
            match r.status {
                200 => return Ok(r),
                401 if self.token.is_none() => {
                    let ask = r.header("www-authenticate").unwrap_or("").to_string();
                    self.token = Some(self.log_in(&ask)?);
                }
                401 | 403 | 404 => return Err(format!("{}: no such image, or it is not public", self.repo)),
                429 => return Err("the registry says: too many requests; try later".into()),
                s => return Err(format!("{url}: {s} {}", r.reason)),
            }
        }
        Err(format!("{}: access denied", self.repo))
    }

    /// An anonymous token, from where the registry's answer says.
    fn log_in(&self, ask: &str) -> Res<String> {
        let rest = ask.strip_prefix("Bearer ").or_else(|| ask.strip_prefix("bearer ")).ok_or("the registry wants a log-in, which CONTAINER does not support")?;
        let field = |n: &str| rest.split(&format!("{n}=\"")).nth(1).and_then(|s| s.split('"').next());
        let mut u = Url::parse(field("realm").ok_or("the registry's log-in address is missing")?).map_err(|e| e.to_string())?;
        if u.scheme() != "https" && !self.base.starts_with("http:") {
            return Err("the registry's log-in address is not https".into());
        }
        {
            let mut q = u.query_pairs_mut();
            if let Some(s) = field("service") {
                q.append_pair("service", s);
            }
            q.append_pair("scope", &format!("repository:{}:pull", self.repo));
        }
        let r = http::request("GET", &u, &[], None, CacheMode::NoStore).map_err(|e| format!("{u}: {e}"))?;
        let v: Value = serde_json::from_slice(&r.body).map_err(|e| format!("{u}: {e}"))?;
        v["token"].as_str().or(v["access_token"].as_str()).map(str::to_string).ok_or_else(|| "the registry gave no token".into())
    }
}

fn size(n: u64) -> String {
    if n >= 10 << 20 { format!("{} MB", n >> 20) } else { format!("{} KB", n.div_ceil(1024)) }
}

pub fn pull(name: &Name) -> Res<Image> {
    let base = match name.host.as_str() {
        "docker.io" => "https://registry-1.docker.io".to_string(),
        h if plain(h) => format!("http://{h}"),
        h => format!("https://{h}"),
    };
    let mut s = Session { base, repo: name.repo.clone(), token: None };
    println!("Pulling {}", name.full);
    let mut want = name.tag.clone();
    // An index leads to the manifest for this kind of machine.
    let manifest = loop {
        let r = s.get(&format!("manifests/{want}"))?;
        if want.starts_with("sha256:") && store::sha256(&r.body) != want {
            return Err(format!("{want}: what arrived has another digest"));
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|e| format!("manifest: {e}"))?;
        let Some(l) = v["manifests"].as_array() else { break v };
        let m = l.iter().find(|m| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == "amd64");
        want = m.and_then(|m| m["digest"].as_str()).filter(|d| *d != want).ok_or("the image is not made for x86-64")?.to_string();
    };
    let digest = |v: &Value| v["digest"].as_str().map(str::to_string).ok_or_else(|| "manifest: a digest is missing".to_string());
    let config = digest(&manifest["config"])?;
    let mut layers = Vec::new();
    for l in manifest["layers"].as_array().ok_or("manifest: no layers")? {
        let kind = l["mediaType"].as_str().unwrap_or("");
        if !kind.ends_with("tar+gzip") && !kind.ends_with("tar.gzip") && !kind.ends_with(".tar") {
            return Err(format!("a layer of type {kind}, which CONTAINER does not know"));
        }
        layers.push((digest(l)?, l["size"].as_u64().unwrap_or(0)));
    }
    if !store::have(&config) {
        let r = s.get(&format!("blobs/{config}"))?;
        store::put(&config, &r.body)?;
    }
    for (i, (d, n)) in layers.iter().enumerate() {
        let short = d.get(7..19).unwrap_or(d);
        if store::have(d) {
            println!("{short}: {}/{} already here", i + 1, layers.len());
            continue;
        }
        println!("{short}: {}/{} fetching, {}", i + 1, layers.len(), size(*n));
        let r = s.get(&format!("blobs/{d}"))?;
        store::put(d, &r.body)?;
    }
    let i = Image { name: name.full.clone(), config, layers: layers.into_iter().map(|l| l.0).collect() };
    store::add(Image { name: i.name.clone(), config: i.config.clone(), layers: i.layers.clone() })?;
    println!("{}: ready", name.full);
    Ok(i)
}
