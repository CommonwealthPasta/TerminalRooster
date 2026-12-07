//! Syntax highlighting in the file editor, by the file's name. Diffs
//! (`diff_lines`) take their language and colors from here too, so a
//! change looks like the file.
//!
//! iced's highlighter starts over only when its settings change, and one
//! editor shows every file in turn: switching between two `.rs` files would
//! keep the first one's state. So the settings name the file too.

use std::path::Path;

use iced::advanced::text::Highlighter;
use iced::advanced::text::highlighter::Format;
use iced::highlighter;
use iced::{Color, Font};

use super::DocId;
use crate::theme::MONO;

/// iced's highlighter, started over for each file.
pub struct DocHighlighter(highlighter::Highlighter);

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    doc: DocId,
    inner: highlighter::Settings,
}

impl Settings {
    /// For file `path` (shown as `doc`), in colors for a dark or light interface.
    pub fn new(doc: DocId, path: &Path, dark: bool) -> Settings {
        Settings { doc, inner: highlighter::Settings { theme: theme(dark), token: token(path) } }
    }
}

/// The colors code gets in a dark or a light interface.
pub(crate) fn theme(dark: bool) -> highlighter::Theme {
    if dark { highlighter::Theme::Base16Ocean } else { highlighter::Theme::InspiredGitHub }
}

/// What the highlighter knows a file's language by. It is asked with one
/// word, which it takes for an extension (`rs`), or for a file's whole name
/// (`Makefile`, `Cargo.lock`): the word to ask with is chosen here, also
/// for the many files written in a format under another name (`.csproj` is
/// XML, `.jsonc` JSON).
pub(crate) fn token(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    token_of(&name).to_owned()
}

fn token_of(name: &str) -> &str {
    let is = |other: &&str| name.eq_ignore_ascii_case(other);
    if let Some((_, format)) = NAMES.iter().find(|(names, _)| names.iter().any(is)) {
        return format;
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("dockerfile.") {
        return "Dockerfile";
    }
    if lower.starts_with(".env.") {
        return ".env";
    }
    // What other tools leave alone, listed the way git's is.
    if lower.starts_with('.') && lower.ends_with("ignore") {
        return ".gitignore";
    }
    if lower.ends_with(".txt") && (lower.starts_with("requirements") || lower.starts_with("constraints")) {
        return "requirements.txt";
    }
    // Names and double extensions the highlighter knows: the longest first.
    let dots = name.char_indices().filter(|(_, c)| *c == '.').map(|(i, _)| i + 1);
    for start in std::iter::once(0).chain(dots) {
        if KNOWN_WITH_DOT.contains(&&lower[start..]) {
            return &name[start..];
        }
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => {
            let ext_lower = &lower[stem.len() + 1..];
            if let Some((_, format)) = EXTENSIONS.iter().find(|(exts, _)| exts.contains(&ext_lower)) {
                format
            } else if COPIES.contains(&ext_lower) && stem.contains('.') {
                // `settings.json.example` is written as `settings.json` is.
                // (`c.in` isn't C: a stem alone names no format.)
                token_of(stem)
            } else {
                ext
            }
        }
        // No extension (`Makefile`), or a dot file (`.gitconfig`).
        _ => name,
    }
}

/// Files known by their whole name, and the highlighter's word for what
/// they are written in.
const NAMES: &[(&[&str], &str)] = &[
    (&[".babelrc", ".swcrc", ".jshintrc", ".bowerrc", ".luaurc", "composer.lock", "flake.lock", "deno.lock"], "json"),
    // Written as YAML or as JSON, which YAML takes in.
    (&[".prettierrc", ".eslintrc", ".stylelintrc"], "yaml"),
    (&[".clang-format", ".clang-tidy", ".clangd", ".yamllint", ".gemrc", "pubspec.lock", "Podfile.lock"], "yaml"),
    (&[".npmrc", ".pypirc", ".flake8", ".wslconfig"], "ini"),
    (&["Containerfile"], "Dockerfile"),
    (&["Jenkinsfile"], "groovy"),
    (&["APKBUILD"], "sh"),
    // Meson's language reads like Python; the highlighter would take
    // `.build` for another tool's XML.
    (&["meson.build", "Tiltfile"], "py"),
    (&["cabal.project"], "cabal"),
    // Close enough to color what matters: Go's module files have Go's
    // comments and strings, dune's are lists as Lisp writes them.
    (&["go.mod", "go.work"], "go"),
    (&["dune", "dune-project", "dune-workspace"], "lisp"),
];

/// Extensions of files written in a format the highlighter knows under
/// another one, in lowercase.
const EXTENSIONS: &[(&[&str], &str)] = &[
    (
        &[
            "jsonc",
            "jsonl",
            "ndjson",
            "geojson",
            "topojson",
            "jsonld",
            "webmanifest",
            "har",
            "arb",
            "gltf",
            "avsc",
            "sarif",
            "tsbuildinfo",
            "code-workspace",
            "code-snippets",
        ],
        "json",
    ),
    // Keys without quotes and single-quoted text, as in JavaScript.
    (&["json5"], "js"),
    (
        &[
            // Visual Studio's and MSBuild's.
            "csproj",
            "vbproj",
            "fsproj",
            "vcxproj",
            "vcproj",
            "shproj",
            "projitems",
            "proj",
            "props",
            "targets",
            "slnx",
            "nuspec",
            "resx",
            "resw",
            "config",
            "manifest",
            "appxmanifest",
            "vsixmanifest",
            "ruleset",
            "runsettings",
            "pubxml",
            "user",
            "filters",
            "ps1xml",
            "dbml",
            "edmx",
            "natvis",
            "dotsettings",
            "axaml",
            // Apple's.
            "plist",
            "xib",
            "storyboard",
            "entitlements",
            "xcscheme",
            // Others.
            "xsl",
            "xlf",
            "xliff",
            "wxs",
            "wxi",
            "kml",
            "gpx",
            "iml",
            "ui",
            "qrc",
            "fxml",
            "glade",
            "wsdl",
            "tmlanguage",
            "tmtheme",
        ],
        "xml",
    ),
    (&["cff"], "yaml"),
    // systemd's units.
    (&["service", "socket", "timer", "mount", "target", "cnf"], "ini"),
    (&["mjs", "cjs", "es6"], "js"),
    // TypeScript's highlighter also reads the markup in JavaScript.
    (&["jsx"], "tsx"),
    // A header is as often C++ as C, and C++'s highlighter reads both.
    (&["h", "ino", "cu", "cuh", "tpp", "ixx", "cppm"], "cpp"),
    // F#, far more often than a shader.
    (&["fs"], "fsx"),
    (&["mdx", "mdc"], "md"),
    // Their markup is colored; the code in it is not.
    (&["cshtml", "razor", "astro", "ejs", "hbs", "handlebars", "mustache"], "html"),
    (&["njk", "nunjucks"], "html.j2"),
    (&["pcss", "postcss"], "css"),
    (&["psql", "pgsql", "mysql"], "sql"),
    (&["hsc", "hs-boot"], "hs"),
    (&["zon"], "zig"),
    (&["ron"], "rs"),
    (&["cake"], "cs"),
    (&["nomad"], "hcl"),
    (&["rej"], "diff"),
];

/// Endings of a copy kept beside a file, in lowercase: what is before one
/// names the format.
const COPIES: &[&str] =
    &["orig", "bak", "old", "backup", "tmp", "dist", "example", "sample", "template", "default", "in"];

/// The whole names and double extensions the highlighter knows, in
/// lowercase: asked for by the last extension alone, it wouldn't know them.
/// (Its many `.env.*` names are left out: [`token_of`] sees to those.)
const KNOWN_WITH_DOT: &[&str] = &[
    "cargo.lock",
    "cmakecache.txt",
    "cmakelists.txt",
    "coffee.erb",
    "conf.erb",
    "config.ru",
    "cron.d",
    "css.erb",
    "css.less",
    "css.liquid",
    "done.txt",
    "env.example",
    "env.sample",
    "env.template",
    "gopkg.lock",
    "h++.in",
    "h.in",
    "hh.in",
    "hpp.in",
    "htm.j2",
    "html.eex",
    "html.erb",
    "html.j2",
    "html.leex",
    "html.twig",
    "hxx.in",
    "js.erb",
    "known_hosts.old",
    "ls.erb",
    "makefile.am",
    "makefile.in",
    "mime.types",
    "nginx.conf",
    "pb.txt",
    "pdm.lock",
    "pipfile.lock",
    "poetry.lock",
    "proto.text",
    "pxd.in",
    "pxi.in",
    "pyx.in",
    "requirements.in",
    "requirements.txt",
    "resolv.conf",
    "ruby.rail",
    "sql.erb",
    "todo.txt",
    "uv.lock",
    "xhtml.j2",
    "xml.j2",
];

impl Highlighter for DocHighlighter {
    type Settings = Settings;
    type Highlight = highlighter::Highlight;
    type Iterator<'a> = <highlighter::Highlighter as Highlighter>::Iterator<'a>;

    fn new(settings: &Settings) -> Self {
        DocHighlighter(highlighter::Highlighter::new(&settings.inner))
    }

    fn update(&mut self, settings: &Settings) {
        // Starts over, also for another file of the same language.
        self.0.update(&settings.inner);
    }

    fn change_line(&mut self, line: usize) {
        self.0.change_line(line);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        self.0.highlight_line(line)
    }

    fn current_line(&self) -> usize {
        self.0.current_line()
    }
}

/// The color of a highlight (none: the text's own). The dark theme marks
/// what a language doesn't allow (a key without quotes in JSON) by a red
/// background under text in the color of the page. Backgrounds aren't
/// drawn here, which would leave that text invisible: it is red instead,
/// as in the light theme.
pub(crate) fn color(highlight: &highlighter::Highlight) -> Option<Color> {
    const PAGE: Color = Color::from_rgb8(0x2b, 0x30, 0x3b);
    const MARKED: Color = Color::from_rgb8(0xbf, 0x61, 0x6a);
    highlight.color().map(|c| if c == PAGE { MARKED } else { c })
}

/// The text format of a highlight: its color, and for bold or italic code
/// the bundled monospaced font in that weight and style. (iced's own format
/// names the generic monospaced family instead, which isn't the bundled
/// font: such code came out in another font, narrower, out of line.)
pub fn format(highlight: &highlighter::Highlight, _theme: &iced::Theme) -> Format<Font> {
    let font = highlight.font().map(|f| Font { weight: f.weight, style: f.style, ..MONO });
    Format { color: color(highlight), font }
}

#[cfg(test)]
mod tests {
    use two_face::re_exports::syntect::parsing::SyntaxSet;

    use super::*;

    /// The syntaxes iced's highlighter has.
    fn syntaxes() -> SyntaxSet {
        two_face::syntax::extra_no_newlines()
    }

    /// The language the highlighter takes file `name` to be in.
    fn language(set: &SyntaxSet, name: &str) -> String {
        let found = set.find_syntax_by_token(&token(Path::new(name)));
        found.map_or_else(|| "none".to_owned(), |s| s.name.clone())
    }

    #[test]
    fn languages_are_known_by_extension_or_name() {
        assert_eq!(token(Path::new("/w/src/main.rs")), "rs");
        assert_eq!(token(Path::new("/w/Makefile")), "Makefile");
        assert_eq!(token(Path::new("/w/.gitignore")), ".gitignore", "a dot file has no extension");
        assert_eq!(token(Path::new("/w/NOTES.TXT")), "TXT");
        assert_eq!(token(Path::new("/w/archive.tar.gz")), "gz");
        assert_eq!(token(Path::new("/")), "");
    }

    #[test]
    fn common_formats_are_colored_under_their_other_names() {
        let set = syntaxes();
        let cases = [
            ("data.json", "JSON"),
            ("tsconfig.jsonc", "JSON"),
            ("events.jsonl", "JSON"),
            ("app_en.arb", "JSON"),
            (".babelrc", "JSON"),
            ("settings.JSON5", "JavaScript"),
            ("pom.xml", "XML"),
            ("App.csproj", "XML"),
            ("Directory.Build.props", "XML"),
            ("App.slnx", "XML"),
            ("web.config", "XML"),
            ("Info.plist", "XML"),
            ("Main.axaml", "XML"),
            ("Cargo.toml", "TOML"),
            ("Cargo.lock", "TOML"),
            ("uv.lock", "TOML"),
            ("pubspec.yaml", "YAML"),
            ("pubspec.lock", "YAML"),
            (".clang-format", "YAML"),
            (".prettierrc", "YAML"),
            (".npmrc", "INI"),
            ("app.service", "INI"),
            (".env.staging.local", "DotENV"),
            (".dockerignore", "Git Ignore"),
            ("Dockerfile.dev", "Dockerfile"),
            ("CMakeLists.txt", "CMake"),
            ("requirements-dev.txt", "Requirements.txt"),
            ("Makefile.in", "Makefile"),
            ("index.html.j2", "HTML (Jinja2)"),
            ("config.h.in", "CMake C Header"),
            ("settings.json.example", "JSON"),
            ("Cargo.toml.orig", "TOML"),
            ("App.jsx", "TypeScriptReact"),
            ("vite.config.mjs", "JavaScript"),
            ("util.h", "C++"),
            ("Program.fs", "F#"),
            ("Index.cshtml", "HTML"),
            ("README.mdx", "Markdown"),
            ("go.mod", "Go"),
            ("dune-project", "Lisp"),
            ("cabal.project", "Cabal"),
            ("meson.build", "Python"),
        ];
        for (name, expected) in cases {
            assert_eq!(language(&set, name), expected, "{name}");
        }
        assert_eq!(language(&set, "config"), "none", "git's and ssh's `config` aren't XML");
        assert_eq!(language(&set, "notes.backup"), "none");
        for name in ["c.in", "go.sample", "java.old"] {
            assert_eq!(language(&set, name), "none", "{name}: a copy's stem alone names no format");
        }
    }

    #[test]
    fn every_format_named_here_is_one_the_highlighter_has() {
        let set = syntaxes();
        let formats = NAMES.iter().chain(EXTENSIONS).map(|(_, format)| *format);
        for format in formats.chain([".env", ".gitignore", "Dockerfile", "requirements.txt"]) {
            let found = set.find_syntax_by_token(format);
            assert!(found.is_some_and(|s| s.name != "Plain Text"), "{format}");
        }
        for (exts, _) in EXTENSIONS {
            for ext in *exts {
                assert_eq!(*ext, ext.to_ascii_lowercase(), "extensions are compared in lowercase");
            }
        }
    }

    #[test]
    fn the_names_with_a_dot_are_the_highlighters() {
        // If the highlighter's syntaxes change, so does this list.
        let set = syntaxes();
        let mut theirs: Vec<String> = set
            .syntaxes()
            .iter()
            .flat_map(|s| &s.file_extensions)
            .filter(|e| e.char_indices().any(|(i, c)| c == '.' && i > 0))
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| !e.starts_with(".env."))
            .collect();
        theirs.sort();
        theirs.dedup();
        assert_eq!(theirs, KNOWN_WITH_DOT);
    }

    #[test]
    fn another_file_of_the_same_language_starts_over() {
        let a = Settings::new(DocId(1), Path::new("a.rs"), true);
        let b = Settings::new(DocId(2), Path::new("b.rs"), true);
        assert_ne!(a, b);
        assert_eq!(a, Settings::new(DocId(1), Path::new("a.rs"), true));
        assert_ne!(a, Settings::new(DocId(1), Path::new("a.rs"), false), "the theme changed");
    }

    #[test]
    fn bold_and_italic_code_is_in_the_bundled_font() {
        // The light theme has bold keywords and italic comments.
        let settings = highlighter::Settings { theme: theme(false), token: "py".into() };
        let mut h = highlighter::Highlighter::new(&settings);
        let theme = iced::Theme::Light;
        let fonts: Vec<Font> =
            h.highlight_line("def f(): pass  # done").filter_map(|(_, x)| format(&x, &theme).font).collect();
        assert!(fonts.iter().any(|f| f.weight == iced::font::Weight::Bold), "{fonts:?}");
        assert!(fonts.iter().any(|f| f.style == iced::font::Style::Italic), "{fonts:?}");
        assert!(fonts.iter().all(|f| f.family == MONO.family), "{fonts:?}");
    }

    #[test]
    fn what_a_language_doesnt_allow_stays_readable() {
        // A key without quotes isn't JSON: the dark theme gives it the
        // page's color, on a background that isn't drawn.
        let page = Color::from_rgb8(0x2b, 0x30, 0x3b);
        for dark in [true, false] {
            let settings = highlighter::Settings { theme: theme(dark), token: "json".into() };
            let mut h = highlighter::Highlighter::new(&settings);
            let colors: Vec<Option<Color>> = h.highlight_line("{ key: 1 }").map(|(_, x)| color(&x)).collect();
            assert!(colors.iter().any(Option::is_some), "dark: {dark}");
            assert!(!colors.contains(&Some(page)), "dark: {dark}, {colors:?}");
        }
        let settings = highlighter::Settings { theme: theme(true), token: "json".into() };
        let mut h = highlighter::Highlighter::new(&settings);
        assert!(h.highlight_line("{ key: 1 }").any(|(_, x)| x.color() == Some(page)), "the theme still does that");
    }
}
