use std::process::Command;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/linker.ld");
    println!("cargo:rerun-if-changed={dir}/linker.ld");

    // The build for the version line: "build N HASH[-dirty] DATE" (the
    // commit count, the short hash, whether tracked files differ from it,
    // the commit's date), so that a boot log says which kernel it is.
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let build = match (git(&["rev-list", "--count", "HEAD"]), git(&["rev-parse", "--short=8", "HEAD"])) {
        (Some(n), Some(hash)) => {
            let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
            let date = git(&["show", "-s", "--format=%cs", "HEAD"]).unwrap_or_default();
            format!("build {n} {hash}{} {date}", if dirty { "-dirty" } else { "" }).trim_end().to_string()
        }
        _ => "build unknown".to_string(),
    };
    println!("cargo:rustc-env=RS2_BUILD={build}");
    // A new commit, or a change to what is staged, makes a new line.
    if let Some(gitdir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={gitdir}/HEAD");
        println!("cargo:rerun-if-changed={gitdir}/index");
        if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={gitdir}/{r}");
        }
        if let Some(common) = git(&["rev-parse", "--git-common-dir"]) {
            let common = std::path::Path::new(&dir).join(common);
            println!("cargo:rerun-if-changed={}/packed-refs", common.display());
            if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
                println!("cargo:rerun-if-changed={}/{r}", common.display());
            }
        }
    }
}
