use std::{env, fmt::Write, fs, path::Path};

const FONTS: [(&str, &str, &str, &str); 6] = [
    ("Inter", "400 700", CYRILLIC, "inter-cyrillic.woff2"),
    ("Inter", "400 700", LATIN, "inter-latin.woff2"),
    ("IBM Plex Mono", "400", CYRILLIC, "plex-mono-400-cyrillic.woff2"),
    ("IBM Plex Mono", "400", LATIN, "plex-mono-400-latin.woff2"),
    ("IBM Plex Mono", "500", CYRILLIC, "plex-mono-500-cyrillic.woff2"),
    ("IBM Plex Mono", "500", LATIN, "plex-mono-500-latin.woff2"),
];
const CYRILLIC: &str = "U+0301,U+0400-045F,U+0490-0491,U+04B0-04B1,U+2116";
const LATIN: &str = "U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD";
const FONTS_MARK: &str = "/*@@LMA_FONTS@@*/";

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn font_faces(ui: &Path) -> String {
    let mut css = String::new();
    for (family, weight, range, file) in FONTS {
        let path = ui.join("fonts").join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let data =
            base64(&fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())));
        writeln!(
            css,
            "@font-face{{font-family:\"{family}\";font-weight:{weight};font-display:block;src:url(data:font/woff2;base64,{data}) format(\"woff2\");unicode-range:{range}}}"
        )
        .unwrap();
    }
    css
}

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

    let settings = fs::read_to_string(ui.join("settings.html")).expect("read ui/settings.html");
    let fonts = font_faces(ui);
    let out = env::var("OUT_DIR").unwrap();
    for (name, page) in [("overlay.html", html), ("settings.html", settings)] {
        assert!(page.contains(FONTS_MARK), "{name} is missing the {FONTS_MARK} marker");
        fs::write(Path::new(&out).join(name), page.replace(FONTS_MARK, &fonts))
            .expect("write the page");
    }

    println!("cargo:rerun-if-changed=ui/overlay.html");
    println!("cargo:rerun-if-changed=ui/overlay.css");
    println!("cargo:rerun-if-changed=ui/overlay.js");
    println!("cargo:rerun-if-changed=ui/settings.html");
}
