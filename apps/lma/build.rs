fn main() {
    if std::env::var_os("CARGO_FEATURE_SHERPA").is_some() {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/lma");
    }
}
