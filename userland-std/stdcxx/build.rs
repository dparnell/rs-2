//! Compiled as any crate does its C and C++: the cc crate, with the
//! compilers .cargo/config.toml names (cc64.sh, cxx64.sh).
fn main() {
    let cxxtest = "../../userland64/c/samples/cxxtest.cpp";
    cc::Build::new().cpp(true).std("c++23").file("src/mixed.cpp").file(cxxtest).compile("stdcxx_cpp");
    cc::Build::new().flag("-fstack-protector-all").file("src/layout.c").compile("stdcxx_c");
    for f in ["src/mixed.cpp", "src/layout.c", cxxtest, "../include64", "../../target/std64/libc.a", "../../target/std64/libstdc++.a"] {
        println!("cargo::rerun-if-changed={f}");
    }
}
