//! Link again when what lld.sh exports changes.
fn main() {
    println!("cargo::rerun-if-changed=../../exports/JSENGINE.txt");
    println!("cargo::rerun-if-changed=../../lld.sh");
}
