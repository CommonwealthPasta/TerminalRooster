//! Syntax highlighting in the file editor, by the file's name, in the colors
//! of a [`CodeTheme`]. Diffs (`diff_lines`) take their language and colors
//! from here too, so a change looks like the file.
//!
//! The highlighter is iced's (`iced_highlighter` 0.14, see
//! `LICENSE-iced.txt`), made to take any theme: iced's own knows five.
//!
//! The editor's highlighter starts over only when its settings change, and
//! one editor shows every file in turn: switching between two `.rs` files
//! would keep the first one's state. So the settings name the file too.
//!
//! The editor colors the lines down to the last one in view. Its highlighter
//! keeps how each looks, for the file in miniature beside the text, and reads
//! on past them for the lines the miniature shows further down.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Instant;

use iced::advanced::text;
use iced::advanced::text::highlighter::Format;
use iced::{Color, Font, font};
use two_face::re_exports::syntect::{highlighting, parsing};

use super::DocId;
use super::code_theme::{self, CodeTheme};
use crate::theme::MONO;

/// The languages: the ones iced's highlighter has.
static SYNTAXES: LazyLock<parsing::SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);

/// How far apart the highlighter remembers where it was, in lines: after a
/// change it reads again from the last such line before it.
const LINES_PER_SNAPSHOT: usize = 50;

/// Where reading has got to: the state of the parse, and the scopes open.
type Place = (parsing::ParseState, parsing::ScopeStack);

/// Reads code line by line, and says how each piece of a line looks.
pub struct Highlighter {
    syntax: &'static parsing::SyntaxReference,
    rules: highlighting::Highlighter<'static>,
    /// The page color of the theme, which marks nothing as text.
    page: highlighting::Color,
    caches: Vec<Place>,
    current_line: usize,
}

impl Highlighter {
    /// For code in the language `token` names (see [`token`]), in the
    /// colors of `theme`.
    pub fn new(theme: CodeTheme, token: &str) -> Highlighter {
        let syntax = SYNTAXES.find_syntax_by_token(token).unwrap_or_else(|| SYNTAXES.find_syntax_plain_text());
        let rules = theme.rules();
        Highlighter {
            syntax,
            rules: highlighting::Highlighter::new(rules),
            page: rules.settings.background.unwrap_or(highlighting::Color::BLACK),
            caches: vec![(parsing::ParseState::new(syntax), parsing::ScopeStack::new())],
            current_line: 0,
        }
    }

    /// The text changed at `line`: reading goes on from before it. A line
    /// not read yet changes nothing. (iced's highlighter jumps ahead to it,
    /// and lines between would never be read.)
    pub fn change_line(&mut self, line: usize) {
        if line >= self.current_line {
            return;
        }
        let snapshot = line / LINES_PER_SNAPSHOT;
        if snapshot <= self.caches.len() {
            self.caches.truncate(snapshot);
            self.current_line = snapshot * LINES_PER_SNAPSHOT;
        } else {
            self.caches.truncate(1);
            self.current_line = 0;
        }
        let (parser, stack) = self
            .caches
            .last()
            .cloned()
            .unwrap_or_else(|| (parsing::ParseState::new(self.syntax), parsing::ScopeStack::new()));
        self.caches.push((parser, stack));
    }

    /// The pieces of the next line, and how each looks.
    pub fn highlight_line<'a>(&'a mut self, line: &str) -> impl Iterator<Item = (Range<usize>, Highlight)> + use<'a> {
        if self.current_line / LINES_PER_SNAPSHOT >= self.caches.len() {
            let last = self.caches.last().expect("the first line's state is kept").clone();
            self.caches.push(last);
        }
        self.current_line += 1;
        let place = self.caches.last_mut().expect("the first line's state is kept");
        read_line(&self.rules, self.page, place, line)
    }

    /// The line read next.
    pub fn current_line(&self) -> usize {
        self.current_line
    }

    /// Where reading has got to: before the line read next.
    fn place(&self) -> &Place {
        self.caches.last().expect("the first line's state is kept")
    }
}

/// The pieces of `line`, read on from `place` with `rules`, and how each
/// looks; `place` goes on past the line.
fn read_line<'a>(
    rules: &'a highlighting::Highlighter<'static>,
    page: highlighting::Color,
    place: &'a mut Place,
    line: &str,
) -> impl Iterator<Item = (Range<usize>, Highlight)> + use<'a> {
    let (parser, stack) = place;
    let ops = parser.parse_line(line, &SYNTAXES).unwrap_or_default();
    // Each piece ends where the next change of scope is, and the last one
    // where the line does.
    let ends = ops.iter().map(|(at, _)| *at).chain([line.len()]).collect::<Vec<_>>();
    let changes = std::iter::once(parsing::ScopeStackOp::Noop).chain(ops.into_iter().map(|(_, op)| op));
    let mut start = 0;
    ends.into_iter().zip(changes).filter_map(move |(end, op)| {
        let _ = stack.apply(&op);
        let range = start..end;
        start = end;
        (!range.is_empty()).then(|| (range, Highlight::of(rules.style_mod_for_stack(&stack.scopes), page)))
    })
}

/// How a piece of code looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Highlight {
    /// Its color; none: the text's own.
    pub color: Option<Color>,
    pub bold: bool,
    pub italic: bool,
}

impl Highlight {
    /// What a theme's `style` comes to on a page of color `page`. Themes
    /// mark what a language doesn't allow (a key without quotes in JSON) by
    /// a background, some under text in the color of the page. Backgrounds
    /// aren't drawn here, which would leave that text invisible: it gets
    /// the color of its background instead.
    fn of(style: highlighting::StyleModifier, page: highlighting::Color) -> Highlight {
        let color = match (style.foreground, style.background) {
            (Some(text), Some(mark)) if text == page && mark != page => Some(mark),
            (text, _) => text,
        };
        let font = style.font_style.unwrap_or_default();
        Highlight {
            color: color.map(code_theme::color),
            bold: font.contains(highlighting::FontStyle::BOLD),
            italic: font.contains(highlighting::FontStyle::ITALIC),
        }
    }

    /// The bundled monospaced font in its weight and style, when it is bold
    /// or italic. (Not the generic monospaced family, which isn't the
    /// bundled font: such code came out in another font, narrower, out of
    /// line.)
    pub fn font(&self) -> Option<Font> {
        (self.bold || self.italic).then_some(Font {
            weight: if self.bold { font::Weight::Bold } else { font::Weight::Normal },
            style: if self.italic { font::Style::Italic } else { font::Style::Normal },
            ..MONO
        })
    }

    /// Its color and font, for the editor's text.
    pub fn format(&self) -> Format<Font> {
        Format { color: self.color, font: self.font() }
    }
}

/// How `theme` writes code of the kind `scopes` name (as a TextMate grammar
/// names it, outermost first: `source.rust comment.line`). `None` when no
/// rule of the theme is for it.
pub(crate) fn look(theme: CodeTheme, scopes: &str) -> Option<Highlight> {
    let rules = theme.rules();
    let stack: parsing::ScopeStack = scopes.parse().ok()?;
    let style = highlighting::Highlighter::new(rules).style_mod_for_stack(&stack.scopes);
    let page = rules.settings.background.unwrap_or(highlighting::Color::BLACK);
    let look = Highlight::of(style, page);
    look.color.is_some().then_some(look)
}

/// The color `theme` marks code of the kind `scopes` name with: that of a
/// background it puts under it, else that of its text.
pub(crate) fn mark(theme: CodeTheme, scopes: &str) -> Option<Color> {
    let rules = theme.rules();
    let stack: parsing::ScopeStack = scopes.parse().ok()?;
    let style = highlighting::Highlighter::new(rules).style_mod_for_stack(&stack.scopes);
    style.background.filter(|mark| Some(*mark) != rules.settings.background).or(style.foreground).map(code_theme::color)
}

/// How a piece of a line is drawn in miniature: where it ends, in bytes,
/// and in which color (none: the text's own).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Piece {
    pub end: u32,
    pub color: Option<[u8; 4]>,
}

/// How a line looks in miniature, from the pieces read of it: pieces next
/// to each other of one color are one.
fn look_of(pieces: impl Iterator<Item = (Range<usize>, Highlight)>) -> Box<[Piece]> {
    let mut look: Vec<Piece> = Vec::new();
    for (range, highlight) in pieces {
        let end = u32::try_from(range.end).unwrap_or(u32::MAX);
        let color = highlight.color.map(Color::into_rgba8);
        match look.last_mut() {
            Some(last) if last.color == color => last.end = end,
            _ => look.push(Piece { end, color }),
        }
    }
    look.into_boxed_slice()
}

/// What tells a line's text from another's, near enough.
fn fingerprint(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

/// A line longer than this, in bytes, isn't read ahead of the editor: one
/// line of minified code or data can take longer than a frame. It and the
/// lines after it are colored once the editor gets to them.
const LONGEST_AHEAD: usize = 4096;

/// The file editor's highlighter, started over for each file. Asked to, it
/// keeps how each line it read looks, and reads on ahead of the editor.
pub struct DocHighlighter {
    reader: Highlighter,
    /// Whether to keep how lines look.
    keep: bool,
    /// How the lines read look, from the first: as many as were read.
    read: Vec<Box<[Piece]>>,
    /// Lines past those, read ahead.
    ahead: Option<Ahead>,
    /// The text changed since lines were read ahead: they may not hold.
    edited: bool,
}

/// Lines read past those the editor had read.
struct Ahead {
    /// The first one: the line the editor reads next.
    from: usize,
    /// Where reading was there.
    start: Place,
    /// Where it has got to.
    place: Place,
    /// Each line read: a fingerprint of its text, and how it looks.
    lines: Vec<(u64, Box<[Piece]>)>,
}

impl DocHighlighter {
    fn of(settings: &Settings) -> DocHighlighter {
        DocHighlighter {
            reader: Highlighter::new(settings.theme, &settings.token),
            keep: false,
            read: Vec::new(),
            ahead: None,
            edited: false,
        }
    }

    /// Keeps how lines look, or no longer does: only the file's minimap
    /// needs it. Once on, the lines already read are read again, to keep
    /// how they look too.
    pub fn keep_looks(&mut self, keep: bool) {
        if keep != self.keep {
            self.keep = keep;
            self.read = Vec::new();
            self.ahead = None;
            if keep {
                self.reader.change_line(0);
            }
        }
    }

    /// How line `line` looks, its pieces in order: `None` if it wasn't read.
    pub fn look(&self, line: usize) -> Option<&[Piece]> {
        let ahead = || {
            let ahead = self.ahead.as_ref()?;
            ahead.lines.get(line.checked_sub(ahead.from)?).map(|(_, look)| look)
        };
        self.read.get(line).or_else(ahead).map(|look| &**look)
    }

    /// Reads on past the lines the editor read, up to line `until` (not
    /// included), each line's text as `text` gives it, and no longer than
    /// until `deadline`. Says whether it got as far as it goes: there, to
    /// the end of the text, or to a line too long to read ahead.
    pub fn read_ahead<'t>(&mut self, until: usize, text: impl Fn(usize) -> Option<&'t str>, deadline: Instant) -> bool {
        if !self.keep {
            return true;
        }
        let next = self.read.len();
        if std::mem::take(&mut self.edited) {
            // What was read ahead holds if the editor got to where it
            // starts as before, and its lines are as they were. Typing in
            // a line keeps the lines below as they looked.
            let holds = self.ahead.as_ref().is_some_and(|ahead| {
                ahead.from == next
                    && ahead.start == *self.reader.place()
                    && ahead
                        .lines
                        .iter()
                        .enumerate()
                        .all(|(i, (print, _))| text(next + i).map(fingerprint) == Some(*print))
            });
            if !holds {
                self.ahead = None;
            }
        }
        // The editor read on into the lines read ahead: those are its now.
        if let Some(ahead) = &mut self.ahead
            && ahead.from != next
        {
            if ahead.from < next && next <= ahead.from + ahead.lines.len() {
                ahead.lines.drain(..next - ahead.from);
                ahead.from = next;
                ahead.start = self.reader.place().clone();
            } else {
                self.ahead = None;
            }
        }
        if until <= next {
            return true;
        }
        let reader = &self.reader;
        let ahead = self.ahead.get_or_insert_with(|| Ahead {
            from: next,
            start: reader.place().clone(),
            place: reader.place().clone(),
            lines: Vec::new(),
        });
        loop {
            let at = ahead.from + ahead.lines.len();
            let Some(line) = text(at).filter(|line| at < until && line.len() <= LONGEST_AHEAD) else { return true };
            let look = look_of(read_line(&reader.rules, reader.page, &mut ahead.place, line));
            ahead.lines.push((fingerprint(line), look));
            if at + 1 < until && Instant::now() >= deadline {
                return false;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    doc: DocId,
    theme: CodeTheme,
    token: String,
}

impl Settings {
    /// For file `path` (shown as `doc`), in the colors of `theme`.
    pub fn new(doc: DocId, path: &Path, theme: CodeTheme) -> Settings {
        Settings { doc, theme, token: token(path) }
    }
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

impl text::Highlighter for DocHighlighter {
    type Settings = Settings;
    type Highlight = Highlight;
    type Iterator<'a> = Box<dyn Iterator<Item = (Range<usize>, Highlight)> + 'a>;

    fn new(settings: &Settings) -> Self {
        DocHighlighter::of(settings)
    }

    fn update(&mut self, settings: &Settings) {
        // Starts over, also for another file of the same language.
        let keep = self.keep;
        *self = DocHighlighter::of(settings);
        self.keep = keep;
    }

    fn change_line(&mut self, line: usize) {
        self.reader.change_line(line);
        self.read.truncate(self.reader.current_line());
        self.edited = true;
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        if !self.keep {
            return Box::new(self.reader.highlight_line(line));
        }
        let pieces: Vec<(Range<usize>, Highlight)> = self.reader.highlight_line(line).collect();
        self.read.push(look_of(pieces.iter().cloned()));
        Box::new(pieces.into_iter())
    }

    fn current_line(&self) -> usize {
        self.reader.current_line()
    }
}

#[cfg(test)]
mod tests {
    use two_face::re_exports::syntect::parsing::SyntaxSet;

    use super::*;

    /// The syntaxes the highlighter has.
    fn syntaxes() -> &'static SyntaxSet {
        &SYNTAXES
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
            assert_eq!(language(set, name), expected, "{name}");
        }
        assert_eq!(language(set, "config"), "none", "git's and ssh's `config` aren't XML");
        assert_eq!(language(set, "notes.backup"), "none");
        for name in ["c.in", "go.sample", "java.old"] {
            assert_eq!(language(set, name), "none", "{name}: a copy's stem alone names no format");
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
        let a = Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Ocean);
        let b = Settings::new(DocId(2), Path::new("b.rs"), CodeTheme::Ocean);
        assert_ne!(a, b);
        assert_eq!(a, Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Ocean));
        assert_ne!(a, Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Dracula), "the theme changed");
    }

    #[test]
    fn a_line_is_cut_into_pieces_that_cover_it() {
        let line = "fn main() { let s = \"a\"; } // done";
        for theme in CodeTheme::ALL {
            let mut h = Highlighter::new(theme, "rs");
            let pieces: Vec<(Range<usize>, Highlight)> = h.highlight_line(line).collect();
            let mut at = 0;
            for (range, _) in &pieces {
                assert_eq!(range.start, at, "{theme}: no gap, no overlap");
                assert!(range.end > range.start, "{theme}");
                at = range.end;
            }
            assert_eq!(at, line.len(), "{theme}");
            // The comment isn't the color of the keyword.
            let color_at = |text: &str| {
                let from = line.find(text).unwrap();
                pieces.iter().find(|(range, _)| range.contains(&from)).unwrap().1.color
            };
            assert_ne!(color_at("fn"), color_at("// done"), "{theme}");
            assert_eq!(h.current_line(), 1);
        }
    }

    #[test]
    fn reading_goes_on_from_the_line_before() {
        // A comment opened on one line runs on in the next.
        let mut h = Highlighter::new(CodeTheme::Ocean, "rs");
        let comment = h.highlight_line("/* a").last().unwrap().1;
        let inside: Vec<Highlight> = h.highlight_line("let x = 1;").map(|(_, x)| x).collect();
        assert!(inside.iter().all(|x| x.color == comment.color), "{inside:?}");
        // Started over, the same line is code.
        h.change_line(0);
        assert_eq!(h.current_line(), 0);
        h.highlight_line("// a").for_each(drop);
        let code: Vec<Highlight> = h.highlight_line("let x = 1;").map(|(_, x)| x).collect();
        assert!(code.iter().any(|x| x.color != comment.color), "{code:?}");
    }

    #[test]
    fn a_change_past_the_lines_read_changes_nothing() {
        let mut h = Highlighter::new(CodeTheme::Ocean, "rs");
        h.highlight_line("/* a").for_each(drop);
        h.highlight_line("b").for_each(drop);
        h.change_line(60);
        assert_eq!(h.current_line(), 2, "no lines skipped");
        h.change_line(2);
        assert_eq!(h.current_line(), 2);
        h.change_line(1);
        assert_eq!(h.current_line(), 0);
    }

    use iced::advanced::text::Highlighter as _;

    /// A file's highlighter, as the editor makes it with the minimap on.
    fn doc_highlighter() -> DocHighlighter {
        let mut h = DocHighlighter::new(&Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Ocean));
        h.keep_looks(true);
        h
    }

    /// How each of `lines` looks to `h`, as far as it read them.
    fn looks(h: &DocHighlighter, lines: usize) -> Vec<Option<Vec<Piece>>> {
        (0..lines).map(|line| h.look(line).map(<[Piece]>::to_vec)).collect()
    }

    /// The editor reads `lines` from `from` on, as it colors them.
    fn editor_reads(h: &mut DocHighlighter, from: usize, lines: &[&str]) {
        for line in &lines[from..] {
            h.highlight_line(line).for_each(drop);
        }
    }

    fn far() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    const CODE: [&str; 5] = ["/* a", "b", "*/", "let x = 1;", "// done"];

    #[test]
    fn the_lines_read_are_kept() {
        let mut h = doc_highlighter();
        editor_reads(&mut h, 0, &CODE[..3]);
        let seen = looks(&h, 4);
        assert!(seen[..3].iter().all(Option::is_some) && seen[3].is_none(), "{seen:?}");
        // The comment and the code after it look different.
        editor_reads(&mut h, 3, &CODE[..4]);
        let comment = h.look(1).unwrap()[0].color;
        assert!(h.look(3).unwrap().iter().any(|piece| piece.color != comment));
        // A change: from before it, the lines are read again.
        h.change_line(1);
        assert_eq!(looks(&h, 1), [None]);
        editor_reads(&mut h, 0, &CODE[..4]);
        assert_eq!(h.look(1).unwrap()[0].color, comment);
    }

    #[test]
    fn reading_ahead_goes_on_from_where_the_editor_stopped() {
        // Read in one go by the editor.
        let mut whole = doc_highlighter();
        editor_reads(&mut whole, 0, &CODE);
        // The editor stops after the first line; the rest is read ahead.
        let mut h = doc_highlighter();
        editor_reads(&mut h, 0, &CODE[..1]);
        let text = |line: usize| CODE.get(line).copied();
        assert!(h.read_ahead(10, text, far()), "to the end of the text");
        assert_eq!(looks(&h, 5), looks(&whole, 5), "the comment opened in the first line goes on");
        assert_eq!(h.look(5), None);

        // The editor reads on into them: they look the same.
        editor_reads(&mut h, 1, &CODE[..3]);
        assert!(h.read_ahead(5, text, far()));
        assert_eq!(looks(&h, 5), looks(&whole, 5));
    }

    #[test]
    fn lines_read_ahead_hold_while_reading_gets_to_them_the_same() {
        let mut h = doc_highlighter();
        editor_reads(&mut h, 0, &CODE[..2]);
        let text = |line: usize| CODE.get(line).copied();
        assert!(h.read_ahead(5, text, far()));
        let before = looks(&h, 5);
        // Typed in the first line, which is read again: the comment it
        // opens is still open, so what was read ahead holds.
        let typed = ["/* ab", "b", "*/", "let x = 1;", "// done"];
        h.change_line(0);
        editor_reads(&mut h, 0, &typed[..2]);
        assert!(h.ahead.as_ref().is_some_and(|ahead| ahead.from == 2 && ahead.lines.len() == 3));
        assert!(h.read_ahead(5, |line| typed.get(line).copied(), far()));
        assert!(h.ahead.as_ref().is_some_and(|ahead| ahead.from == 2 && ahead.lines.len() == 3), "kept");
        assert_eq!(looks(&h, 5)[1..], before[1..], "the lines below look as they did");

        // Now the first line closes its comment: what follows is code.
        let closed = ["/* a */", "b", "*/", "let x = 1;", "// done"];
        h.change_line(0);
        editor_reads(&mut h, 0, &closed[..2]);
        assert!(h.read_ahead(5, |line| closed.get(line).copied(), far()));
        let mut whole = doc_highlighter();
        editor_reads(&mut whole, 0, &closed);
        assert_eq!(looks(&h, 5), looks(&whole, 5));
        assert_ne!(looks(&h, 5), before);

        // A line below changed, read the same way up to it: read again.
        let below = ["/* a */", "b", "*/", "let y = 2;", "// done"];
        h.change_line(0);
        editor_reads(&mut h, 0, &below[..2]);
        assert!(h.read_ahead(5, |line| below.get(line).copied(), far()));
        let mut whole = doc_highlighter();
        editor_reads(&mut whole, 0, &below);
        assert_eq!(looks(&h, 5), looks(&whole, 5));
    }

    #[test]
    fn reading_ahead_stops_at_a_line_too_long() {
        let long = format!("let s = \"{}\";", "x".repeat(LONGEST_AHEAD));
        let lines = ["let a = 1;", long.as_str(), "let b = 2;"];
        let mut h = doc_highlighter();
        assert!(h.read_ahead(3, |line| lines.get(line).copied(), far()), "as far as it goes");
        assert_eq!(looks(&h, 3).iter().map(Option::is_some).collect::<Vec<_>>(), [true, false, false]);
        // The editor reads it when it is in view.
        editor_reads(&mut h, 0, &lines[..2]);
        assert!(h.read_ahead(3, |line| lines.get(line).copied(), far()));
        assert!(looks(&h, 3).iter().all(Option::is_some));
    }

    #[test]
    fn looks_are_kept_only_when_asked() {
        let mut h = DocHighlighter::new(&Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Ocean));
        editor_reads(&mut h, 0, &CODE[..2]);
        assert_eq!(looks(&h, 2), [None, None]);
        assert!(h.read_ahead(5, |line| CODE.get(line).copied(), far()));
        assert_eq!(looks(&h, 5), [None, None, None, None, None], "nothing read ahead either");
        // Asked to: the editor reads from the start again.
        h.keep_looks(true);
        assert_eq!(h.current_line(), 0);
        editor_reads(&mut h, 0, &CODE[..2]);
        assert!(looks(&h, 2).iter().all(Option::is_some));
        // Another file: still kept.
        h.update(&Settings::new(DocId(2), Path::new("b.rs"), CodeTheme::Ocean));
        editor_reads(&mut h, 0, &CODE[..1]);
        assert!(h.look(0).is_some());
        h.keep_looks(false);
        assert_eq!(h.look(0), None);
    }

    #[test]
    fn reading_ahead_stops_when_its_time_is_up() {
        let mut h = doc_highlighter();
        let text = |line: usize| CODE.get(line).copied();
        // Its time is up at once: a line each time.
        assert!(!h.read_ahead(3, text, Instant::now()));
        assert_eq!(looks(&h, 3).iter().filter(|look| look.is_some()).count(), 1);
        assert!(!h.read_ahead(3, text, Instant::now()));
        assert!(h.read_ahead(3, text, Instant::now()), "the last one");
        assert!(h.read_ahead(3, text, Instant::now()), "nothing left");
        assert!(looks(&h, 3).iter().all(Option::is_some));
    }

    #[test]
    fn bold_and_italic_code_is_in_the_bundled_font() {
        // The light theme has bold keywords and italic comments.
        let mut h = Highlighter::new(CodeTheme::InspiredGitHub, "py");
        let fonts: Vec<Font> = h.highlight_line("def f(): pass  # done").filter_map(|(_, x)| x.format().font).collect();
        assert!(fonts.iter().any(|f| f.weight == iced::font::Weight::Bold), "{fonts:?}");
        assert!(fonts.iter().any(|f| f.style == iced::font::Style::Italic), "{fonts:?}");
        assert!(fonts.iter().all(|f| f.family == MONO.family), "{fonts:?}");
    }

    #[test]
    fn what_a_language_doesnt_allow_stays_readable() {
        // A key without quotes isn't JSON: some themes give it the page's
        // color, on a background that isn't drawn.
        for theme in CodeTheme::ALL {
            let page = theme.page().background;
            let mut h = Highlighter::new(theme, "json");
            let colors: Vec<Option<Color>> = h.highlight_line("{ key: 1 }").map(|(_, x)| x.color).collect();
            assert!(colors.iter().any(Option::is_some), "{theme}");
            assert!(!colors.contains(&Some(page)), "{theme}: {colors:?}");
        }
        // Ocean is one that does.
        let rules = CodeTheme::Ocean.rules();
        let invalid = highlighting::Highlighter::new(rules)
            .style_mod_for_stack(&"source.json invalid.illegal".parse::<parsing::ScopeStack>().unwrap().scopes);
        assert_eq!(invalid.foreground, rules.settings.background);
        let red = Color::from_rgb8(0xbf, 0x61, 0x6a);
        assert_eq!(Highlight::of(invalid, rules.settings.background.unwrap()).color, Some(red));
    }
}
