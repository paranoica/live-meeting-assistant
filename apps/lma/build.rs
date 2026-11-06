fn main() {
    // sherpa-onnx is linked as shared libraries: its prebuilt static archives use the pre-C++11
    // libstdc++ ABI, and their std::regex instantiations replace whisper.cpp's at link time.
    // Its build script copies the .so files next to the binary but cannot set a dependent
    // crate's rpath, so do it here: beside the binary, or in ../lib/lma once installed.
    if std::env::var_os("CARGO_FEATURE_SHERPA").is_some() {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/lma");
    }
}
