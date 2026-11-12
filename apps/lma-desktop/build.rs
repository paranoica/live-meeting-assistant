fn main() {
    // lma-desktop always links sherpa-onnx (shared) through lma-core's default features, so the
    // installed binary must find libsherpa-onnx-c-api.so / libonnxruntime.so beside itself or in
    // ../lib/lma without LD_LIBRARY_PATH. Mirrors apps/lma/build.rs.
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/lma");
}
