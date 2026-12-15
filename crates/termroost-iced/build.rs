//! Embeds the app icons from `packaging/icons/`:
//! - the 64x64 PNG as raw RGBA for the window icon (all platforms);
//! - `terminalrooster.ico` as the executable's icon on Windows.
//!
//! Reads the grammars in `src/editor/syntaxes/` for the file editor: read
//! while the app runs, they would hold up the first file opened by a tenth of
//! a second or two.

use std::path::Path;

use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);

    let mut syntaxes = SyntaxSetBuilder::new();
    for name in ["csharp", "java", "javadoc"] {
        let file = format!("{}/src/editor/syntaxes/{name}.sublime-syntax", env!("CARGO_MANIFEST_DIR"));
        println!("cargo:rerun-if-changed={file}");
        let grammar = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("cannot read {file}: {e}"));
        // The editor's lines come without their ends (`false`).
        let grammar = SyntaxDefinition::load_from_str(&grammar.replace('\r', ""), false, None)
            .unwrap_or_else(|e| panic!("cannot read {file}: {e}"));
        syntaxes.add(grammar);
    }
    syntect::dumps::dump_to_uncompressed_file(&syntaxes.build(), out.join("own.syntaxes")).unwrap();

    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/icons");

    let png = icons.join("terminalrooster-64.png");
    println!("cargo:rerun-if-changed={}", png.display());
    let icon = image::open(&png).unwrap_or_else(|e| panic!("cannot read {}: {e}", png.display()));
    let rgba = icon.resize_exact(64, 64, image::imageops::FilterType::Lanczos3).to_rgba8();
    std::fs::write(out.join("icon-64.rgba"), rgba.as_raw()).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico = icons.join("terminalrooster.ico");
        println!("cargo:rerun-if-changed={}", ico.display());
        let mut res = winresource::WindowsResource::new();
        res.set_icon(&ico.to_string_lossy());
        res.set("ProductName", "Terminal Rooster");
        res.set("FileDescription", "Terminal Rooster");
        if let Err(e) = res.compile() {
            // Missing resource compiler: build anyway, just without the .exe icon.
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}
