fn main() {
    cc::Build::new().cpp(true).file("src/inside.cpp").compile("inside");
    for f in ["src/inside.cpp", "../../target/std64/libstdc++.a"] {
        println!("cargo::rerun-if-changed={f}");
    }
}
