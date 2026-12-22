use std::{env, fs, path::Path};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib/lma");
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path");
    }

    let ui = Path::new("ui");
    let skeleton = fs::read_to_string(ui.join("overlay.html")).expect("read ui/overlay.html");
    let css = fs::read_to_string(ui.join("overlay.css")).expect("read ui/overlay.css");
    let js = fs::read_to_string(ui.join("overlay.js")).expect("read ui/overlay.js");

    let html = skeleton.replace("@@LMA_CSS@@\n", &css).replace("@@LMA_JS@@\n", &js);
    if html.contains("@@LMA_CSS@@") || html.contains("@@LMA_JS@@") {
        panic!("overlay.html is missing the @@LMA_CSS@@/@@LMA_JS@@ marker");
    }

    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("overlay.html");
    fs::write(&out, html).expect("write overlay.html");

    println!("cargo:rerun-if-changed=ui/overlay.html");
    println!("cargo:rerun-if-changed=ui/overlay.css");
    println!("cargo:rerun-if-changed=ui/overlay.js");
}
