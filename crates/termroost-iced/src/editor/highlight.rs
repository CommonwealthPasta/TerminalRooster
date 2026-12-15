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
//! Reading code to color it is slow (Rust: some 70 µs a line), and it goes
//! from the top: a line's colors depend on the lines above it. So the
//! editor's highlighter reads a little each frame, before the editor colors
//! the lines in view from what it kept, and the lines scrolled past are read
//! in the frames after instead of holding up the one they were passed in.
//! The file in miniature beside the text is drawn from the same.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use iced::advanced::text;
use iced::advanced::text::highlighter::Format;
use iced::{Color, Font, font};
use two_face::re_exports::syntect::{dumps, highlighting, parsing};

use super::DocId;
use super::code_theme::{self, CodeTheme};
use crate::theme::MONO;

/// The languages: the ones iced's highlighter has.
static SYNTAXES: LazyLock<parsing::SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);

/// C# and Java, for those in [`SYNTAXES`], whose grammars are from 2019. They
/// took the braces of C#'s patterns (`x is { } y`) and those in Java's text
/// blocks for a block's: one was marked as an error, or ended the method, and
/// the code after it lost its colors. These are read by `build.rs` from
/// `syntaxes/`.
static OWN: LazyLock<parsing::SyntaxSet> = LazyLock::new(|| {
    let own = include_bytes!(concat!(env!("OUT_DIR"), "/own.syntaxes"));
    dumps::from_uncompressed_data(own).expect("build.rs wrote it")
});

/// The language `token` names (see [`token`]), and the set it is from; plain
/// text for one not known.
fn language_of(token: &str) -> (&'static parsing::SyntaxSet, &'static parsing::SyntaxReference) {
    let named = |set: &'static parsing::SyntaxSet| Some((set, set.find_syntax_by_token(token)?));
    named(&OWN).or_else(|| named(&SYNTAXES)).unwrap_or_else(|| (&SYNTAXES, SYNTAXES.find_syntax_plain_text()))
}

/// How far apart the highlighter remembers where it was, in lines: after a
/// change it reads again from the last such line before it.
const LINES_PER_SNAPSHOT: usize = 50;

/// Where reading has got to: the state of the parse, and the scopes open.
type Place = (parsing::ParseState, parsing::ScopeStack);

/// Reads code line by line, and says how each piece of a line looks.
pub struct Highlighter {
    /// The languages `syntax` is one of.
    syntaxes: &'static parsing::SyntaxSet,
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
        let (syntaxes, syntax) = language_of(token);
        let rules = theme.rules();
        Highlighter {
            syntaxes,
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
        read_line(self.syntaxes, &self.rules, self.page, place, line)
    }

    /// The line read next.
    pub fn current_line(&self) -> usize {
        self.current_line
    }
}

/// The pieces of `line`, read on from `place` in one of the languages in
/// `syntaxes`, and how each looks by `rules`; `place` goes on past the line.
fn read_line<'a>(
    syntaxes: &parsing::SyntaxSet,
    rules: &'a highlighting::Highlighter<'static>,
    page: highlighting::Color,
    place: &'a mut Place,
    line: &str,
) -> impl Iterator<Item = (Range<usize>, Highlight)> + use<'a> {
    let (parser, stack) = place;
    let ops = parser.parse_line(line, syntaxes).unwrap_or_default();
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

/// A piece of a line and how it looks: where it ends, in bytes, its color
/// (none: the text's own), and whether it is bold or italic. The minimap
/// draws only the color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Piece {
    pub end: u32,
    pub color: Option<[u8; 4]>,
    pub bold: bool,
    pub italic: bool,
}

impl Piece {
    fn highlight(self) -> Highlight {
        let color = self.color.map(|[r, g, b, a]| Color::from_rgba8(r, g, b, f32::from(a) / 255.0));
        Highlight { color, bold: self.bold, italic: self.italic }
    }
}

/// How a line looks: its pieces in order, pieces next to each other that
/// look the same as one; and a print of its text, which tells whether it is
/// still the line they are of.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    print: u64,
    pieces: Box<[Piece]>,
}

fn look_of(line: &str, pieces: impl Iterator<Item = (Range<usize>, Highlight)>) -> Look {
    let mut look: Vec<Piece> = Vec::new();
    for (range, highlight) in pieces {
        let piece = Piece {
            end: u32::try_from(range.end).unwrap_or(u32::MAX),
            color: highlight.color.map(Color::into_rgba8),
            bold: highlight.bold,
            italic: highlight.italic,
        };
        match look.last_mut() {
            Some(last) if Piece { end: last.end, ..piece } == *last => last.end = piece.end,
            _ => look.push(piece),
        }
    }
    Look { print: fingerprint(line), pieces: look.into_boxed_slice() }
}

/// The pieces of a look, as the editor colors a line with them.
fn spans(pieces: &[Piece]) -> impl Iterator<Item = (Range<usize>, Highlight)> + '_ {
    let mut start = 0;
    pieces.iter().map(move |piece| {
        let range = start..piece.end as usize;
        start = range.end;
        (range, piece.highlight())
    })
}

/// What tells a line's text from another's, near enough.
fn fingerprint(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

/// A line longer than this, in bytes, is read only once it is in view (or
/// above it): one line of minified code or data can take longer than a
/// frame.
const LONGEST_AHEAD: usize = 4096;
/// After an edit, how long the lines in view may take to be read again,
/// before those not got to show as they looked before it: when there are
/// no more than [`EDIT_LINES`] to read down to the end of the view, as
/// when typing in it. An edit far above the view (a rename across the
/// file, formatting) is read at the usual pace.
const EDIT_BUDGET: Duration = Duration::from_millis(25);
const EDIT_LINES: usize = 300;
/// The lines in view are guessed at (see [`Guess`]) when they are this
/// many lines past those read.
const GUESS_GAP: usize = 200;
/// How far above the lines in view a guess starts reading.
const GUESS_BACK: usize = 40;

/// The file editor's highlighter, started over for each file.
///
/// It reads the file's lines in order, as far at a time as it is given
/// (see [`DocHighlighter::prepare`]), and keeps how each looks: the editor
/// colors its text from what it kept, so scrolling never waits for the lines
/// it passes to be read. Lines in view it hasn't got to yet keep the colors
/// they had before an edit made them be read again, or else take those of a
/// guess, or are plain, until it gets there.
pub struct DocHighlighter {
    reader: Highlighter,
    /// How each line read looks, from the first: the reader is past them.
    read: Vec<Look>,
    /// The first line whose colors in the editor's text may not be its own
    /// yet: those above it have theirs.
    colored: usize,
    /// The lines in view, as the editor last said.
    view: Range<usize>,
    /// The line the editor colors next: it goes a line at a time from
    /// [`text::Highlighter::current_line`] on.
    at: Cell<usize>,
    /// Lines in view far past those read, read as though the file began a
    /// little above them.
    guess: Option<Guess>,
    /// How lines past those read looked before an edit made them be read
    /// again, from the line given on.
    before: Option<(usize, Vec<Look>)>,
    /// The text changed since the editor last prepared.
    edited: bool,
}

/// Lines read from a little above the lines in view, as though the file
/// began there, as a text editor does that colors a long file from where it
/// is shown (Vim's "sync"): right unless something opened far above them
/// (a long comment, a string) runs on into them.
struct Guess {
    from: usize,
    place: Place,
    looks: Vec<Look>,
}

impl DocHighlighter {
    fn of(settings: &Settings) -> DocHighlighter {
        DocHighlighter {
            reader: Highlighter::new(settings.theme, &settings.token),
            read: Vec::new(),
            colored: 0,
            view: 0..0,
            at: Cell::new(0),
            guess: None,
            before: None,
            edited: false,
        }
    }

    /// How line `line` looks, its pieces in order: `None` if it wasn't read
    /// (nor guessed at, nor read before an edit).
    pub fn look(&self, line: usize) -> Option<&[Piece]> {
        let before = || {
            let (from, looks) = self.before.as_ref()?;
            looks.get(line.checked_sub(*from)?)
        };
        let guess = || {
            let guess = self.guess.as_ref()?;
            guess.looks.get(line.checked_sub(guess.from)?)
        };
        self.read.get(line).or_else(before).or_else(guess).map(|look| &*look.pieces)
    }

    /// Before the editor colors the lines in `view`: reads on, down to line
    /// `until` (not included), each line's text as `text` gives it, until
    /// `deadline` at most; first, the lines in view far past those read are
    /// guessed at. After an edit the lines in view may take longer. Says
    /// whether it got as far as it goes: the next frames read on if not.
    pub fn prepare<'t>(
        &mut self,
        view: Range<usize>,
        until: usize,
        text: impl Fn(usize) -> Option<&'t str>,
        deadline: Instant,
    ) -> bool {
        self.view = view.clone();
        let mut done = true;
        if self.read.len() + GUESS_GAP < view.start {
            done &= self.guess_at(view.clone(), &text, deadline);
        }
        if std::mem::take(&mut self.edited) && view.end.saturating_sub(self.read.len()) <= EDIT_LINES {
            done &= self.read_on(view.end, &text, deadline.max(Instant::now() + EDIT_BUDGET));
        }
        done &= self.read_on(until.max(view.end), &text, deadline);
        // What was read takes the place of what stood in for it.
        let read = self.read.len();
        if self.guess.as_ref().is_some_and(|guess| read >= guess.from + guess.looks.len()) {
            self.guess = None;
        }
        if self.before.as_ref().is_some_and(|(from, looks)| read >= from + looks.len()) {
            self.before = None;
        }
        done
    }

    /// Reads on down to line `until`, until `deadline`. Says whether it got
    /// as far as it goes: there, to the end of the text, or to a line too
    /// long to read out of view.
    fn read_on<'t>(&mut self, until: usize, text: &impl Fn(usize) -> Option<&'t str>, deadline: Instant) -> bool {
        loop {
            let at = self.read.len();
            let Some(line) = text(at).filter(|_| at < until) else { return true };
            if line.len() > LONGEST_AHEAD && at >= self.view.end {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            let look = look_of(line, self.reader.highlight_line(line));
            self.read.push(look);
        }
    }

    /// Guesses at the lines in `view`, reading from a little above them, or
    /// on from where the last guess got to if that reaches them. Says
    /// whether it got to the end of the view.
    fn guess_at<'t>(
        &mut self,
        view: Range<usize>,
        text: &impl Fn(usize) -> Option<&'t str>,
        deadline: Instant,
    ) -> bool {
        let start = view.start.saturating_sub(GUESS_BACK);
        let goes_on =
            self.guess.as_ref().is_some_and(|guess| guess.from <= start && start <= guess.from + guess.looks.len());
        if !goes_on {
            let place = (parsing::ParseState::new(self.reader.syntax), parsing::ScopeStack::new());
            self.guess = Some(Guess { from: start, place, looks: Vec::new() });
        }
        let Some(guess) = self.guess.as_mut() else { return true };
        // What scrolled out far above isn't kept.
        if start > guess.from + 4 * GUESS_BACK {
            guess.looks.drain(..start - guess.from);
            guess.from = start;
        }
        loop {
            let at = guess.from + guess.looks.len();
            let Some(line) = text(at).filter(|_| at < view.end) else { return true };
            if Instant::now() >= deadline {
                return false;
            }
            let Highlighter { syntaxes, rules, page, .. } = &self.reader;
            let look = look_of(line, read_line(syntaxes, rules, *page, &mut guess.place, line));
            guess.looks.push(look);
        }
    }

    /// The line the editor is to color from: the first whose colors may not
    /// be its own, unless that is above the lines in view and what is read
    /// doesn't reach them yet. Those between are colored once it does.
    fn colors_from(&self) -> usize {
        if self.read.len() >= self.view.start { self.colored } else { self.colored.max(self.view.start) }
    }

    /// How line `at` looks while it isn't read: as it looked before an edit
    /// (also a line or two from where it was, lines having come or gone
    /// above it), or as guessed, if it has the text it had then.
    fn stand_in(&self, at: usize, line: &str) -> Option<&Look> {
        let print = fingerprint(line);
        let before = self.before.as_ref().and_then(|(from, looks)| {
            let i = at.checked_sub(*from)?;
            [0, -1, 1, -2, 2].into_iter().find_map(|d| looks.get(i.checked_add_signed(d)?).filter(|l| l.print == print))
        });
        let guess = || {
            let guess = self.guess.as_ref()?;
            guess.looks.get(at.checked_sub(guess.from)?).filter(|l| l.print == print)
        };
        before.or_else(guess)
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
        *self = DocHighlighter::of(settings);
    }

    /// The text changed from `line` on: the lines from before it are read
    /// again. Until they are, those in view keep the colors they had.
    fn change_line(&mut self, line: usize) {
        self.edited = true;
        self.colored = self.colored.min(line);
        // A guess the change is in is guessed again (one below it doesn't
        // read what is above it); until then, the lines it had stand in for
        // themselves, as after any edit.
        if let Some(guess) = self.guess.take_if(|guess| (guess.from..guess.from + guess.looks.len()).contains(&line))
            && self.before.is_none()
        {
            self.before = Some((guess.from, guess.looks));
        }
        if line >= self.read.len() {
            return;
        }
        self.reader.change_line(line);
        let from = self.reader.current_line();
        let mut looked = self.read.split_off(from);
        // What an earlier edit kept, past what has been read again since.
        if let Some((kept_from, kept)) = self.before.take() {
            let past = from + looked.len();
            if kept_from <= past {
                looked.extend(kept.into_iter().skip(past - kept_from));
            }
        }
        self.before = Some((from, looked));
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let at = self.at.get();
        self.at.set(at + 1);
        if let Some(look) = self.read.get(at) {
            if at == self.colored {
                self.colored += 1;
            }
            return Box::new(spans(&look.pieces));
        }
        match self.stand_in(at, line) {
            Some(look) => Box::new(spans(&look.pieces)),
            None => Box::new(std::iter::empty()),
        }
    }

    /// Where the editor colors from, which it asks just before it does.
    fn current_line(&self) -> usize {
        let from = self.colors_from();
        self.at.set(from);
        from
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

    /// Lines of C# with braces and brackets that aren't a block's.
    const CSHARP: [&str; 14] = [
        "if (a is { } b) { }",
        "if (a is not { } b) { }",
        "if (a is not null and not { }) { }",
        "if (a is A { X: > 1 and < 5, Y: \"b\" } b) { }",
        "if (a is A { X: 1 } or B { Y.Z: 2 } b) { }",
        "if (a is A { X: { } x }) { }",
        "if (a is [1, .., 3]) { }",
        "var b = a switch { { X: 1 } => 1, A { } or B { } => 2, not { } => 3, _ => 4 };",
        "var b = a with { X = 1 };",
        "int[] b = [1, 2, 3];",
        "var b = \"\"\"{ \"a\": \"\"\";",
        "var b = $\"{a:F2} b {a}\";",
        "var b = (x: 1, y: A<int, string>(2));",
        "using var b = new A() { X = { 1, 2 } };",
    ];

    /// Java since 13, in a method: what the grammar it had didn't know.
    const JAVA: [&str; 16] = [
        "String b = \"\"\"\n    { \\\"\"\" \"a\": {\n    \"\"\".trim();",
        "int b = switch (a) { case 1, 2 -> 3; case B -> { yield 4; } default -> 5; };",
        "int b = switch (a) { case B(var c, D(int d, _)) when c > 1 && d(e -> e) -> c; case null, default -> 2; };",
        "switch (a) { case \"b\": c(); break; default: d(); }",
        "c(switch (a) { case B b -> 1; default -> 2; }, d);",
        "if (a instanceof B b && b.c()) { }",
        "if (a instanceof final B b) { }",
        "if (a instanceof B<C>(int c, D(var d, var e)) && c > d) { }",
        "record B<C>(@D(\"e\") int c, C... d) implements E { B { c = 1; } }",
        "enum B { C(1), D { void e() { } }; B(int c) { } }",
        "sealed interface B permits C, d.E { }",
        "final class B { void c() { int yield = 1; } }",
        "B @C [] b = new @C B[] { null };",
        "b((c, d) -> { e(); });",
        "b((int c,\n   int d) -> {\n   e(); });",
        "A<B>.C<D> b = null;",
    ];

    /// The lines before one of [`CSHARP`] or [`JAVA`], which is in a method.
    const IN_METHOD: [&str; 4] = ["class A", "{", "    void B()", "    {"];

    #[test]
    fn newer_csharp_and_java_leaves_the_code_after_it_its_colors() {
        for theme in CodeTheme::ALL {
            for (token, cases) in [("cs", &CSHARP[..]), ("java", &JAVA[..])] {
                // The line after each looks as it does after a plain one.
                let after = |case: &str| {
                    let mut h = Highlighter::new(theme, token);
                    for line in IN_METHOD.into_iter().chain(case.lines()) {
                        h.highlight_line(line).for_each(drop);
                    }
                    h.highlight_line("return C(d, \"e\");").collect::<Vec<_>>()
                };
                let expected = after("C();");
                for case in cases {
                    assert_eq!(after(case), expected, "{theme}: {case}");
                }
            }
        }
    }

    #[test]
    fn nothing_in_newer_csharp_and_java_is_marked_as_an_error() {
        for (token, cases) in [("cs", &CSHARP[..]), ("java", &JAVA[..])] {
            let (syntaxes, syntax) = language_of(token);
            for case in cases {
                let (mut parser, mut stack) = (parsing::ParseState::new(syntax), parsing::ScopeStack::new());
                for line in IN_METHOD.into_iter().chain(case.lines()).chain(["    }", "}", "class C { }"]) {
                    for (_, op) in parser.parse_line(line, syntaxes).unwrap() {
                        stack.apply(&op).unwrap();
                        let invalid = stack.scopes.iter().find(|s| s.build_string().starts_with("invalid"));
                        assert_eq!(invalid, None, "{case}");
                    }
                }
                assert_eq!(stack.to_string().trim(), format!("source.{token}"), "every block is closed: {case}");
            }
        }
    }

    #[test]
    fn a_java_doc_comment_ends() {
        let mut h = Highlighter::new(CodeTheme::Ocean, "java");
        let plain: Vec<Highlight> = h.highlight_line("int a = 1;").map(|(_, x)| x).collect();
        for line in ["/**", " * <p>A {@code b} <a href=\"c\">d</a> &amp;", " * @param e f", " */"] {
            h.highlight_line(line).for_each(drop);
        }
        assert_eq!(h.highlight_line("int a = 1;").map(|(_, x)| x).collect::<Vec<_>>(), plain);
    }

    #[test]
    fn the_own_grammars_lack_nothing() {
        assert!(OWN.find_unlinked_contexts().is_empty(), "{:?}", OWN.find_unlinked_contexts());
        let names = ["Program.cs", "build.csx", "PROGRAM.CS", "build.cake", "Main.java"];
        for (name, language) in names.into_iter().zip(["C#", "C#", "C#", "C#", "Java"]) {
            let (syntaxes, syntax) = language_of(&token(Path::new(name)));
            assert!(std::ptr::eq(syntaxes, &*OWN), "{name}");
            assert_eq!(syntax.name, language, "{name}");
        }
        assert_eq!(language_of("rs").1.name, "Rust");
        assert_eq!(language_of("no such language").1.name, "Plain Text");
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

    fn doc_highlighter() -> DocHighlighter {
        DocHighlighter::new(&Settings::new(DocId(1), Path::new("a.rs"), CodeTheme::Ocean))
    }

    fn far() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    fn reads(lines: &[&'static str]) -> impl Fn(usize) -> Option<&'static str> {
        let lines = lines.to_vec();
        move |line| lines.get(line).copied()
    }

    /// How the editor colors `lines` in `view`, as iced's editor does: from
    /// where the highlighter says, a line at a time, down to the last one
    /// in view. The colors of each line it colors, by line.
    fn editor_colors(h: &mut DocHighlighter, lines: &[&str], view: Range<usize>) -> Vec<(usize, Vec<Highlight>)> {
        let from = h.current_line();
        (from..view.end.min(lines.len()))
            .map(|line| (line, h.highlight_line(lines[line]).map(|(_, x)| x).collect()))
            .collect()
    }

    /// The colors of `lines` read in one go, from the first.
    fn exact(lines: &[&str]) -> Vec<Vec<Highlight>> {
        let mut h = Highlighter::new(CodeTheme::Ocean, "rs");
        lines
            .iter()
            .map(|line| look_of(line, h.highlight_line(line)).pieces.iter().map(|p| p.highlight()).collect())
            .collect()
    }

    const CODE: [&str; 5] = ["/* a", "b", "*/", "let x = 1;", "// done"];

    #[test]
    fn the_editor_colors_from_what_was_read() {
        let mut h = doc_highlighter();
        assert!(h.prepare(0..3, 5, reads(&CODE), far()));
        assert_eq!(h.read.len(), 5, "down to where it was asked");
        let colored = editor_colors(&mut h, &CODE, 0..3);
        let whole = exact(&CODE);
        assert_eq!(colored, (0..3).map(|line| (line, whole[line].clone())).collect::<Vec<_>>());
        assert_eq!(h.current_line(), 3, "those are colored");
        // The comment and the code after it look different.
        assert_ne!(whole[1], whole[3]);
        assert!(h.look(4).is_some(), "the minimap has the lines read past the view");
    }

    #[test]
    fn reading_stops_when_its_time_is_up_and_goes_on_later() {
        let mut h = doc_highlighter();
        assert!(!h.prepare(0..5, 5, reads(&CODE), Instant::now()));
        assert!(h.read.is_empty());
        // Not read: plain, and still to be colored.
        assert!(editor_colors(&mut h, &CODE, 0..5).iter().all(|(_, colors)| colors.is_empty()));
        assert_eq!(h.current_line(), 0);
        assert!(h.prepare(0..5, 5, reads(&CODE), far()));
        assert_eq!(editor_colors(&mut h, &CODE, 0..5).len(), 5);
        assert_eq!(h.current_line(), 5);
    }

    #[test]
    fn an_edit_keeps_the_colors_lines_had_until_they_are_read_again() {
        let mut h = doc_highlighter();
        assert!(h.prepare(0..5, 5, reads(&CODE), far()));
        let _ = editor_colors(&mut h, &CODE, 0..5);
        let whole = exact(&CODE);
        // Typed in the second line; then a line came in above the third.
        let typed = ["/* a", "bc", "new", "*/", "let x = 1;", "// done"];
        h.change_line(1);
        assert_eq!(h.reader.current_line(), 0, "read again from before it");
        assert!(h.read.is_empty());
        // Colored before anything is read again: from the line changed, the
        // lines whose text is as it was look as they did, also those moved
        // down a line; the new text is plain.
        let colored = editor_colors(&mut h, &typed, 0..6);
        assert_eq!(colored[0].0, 1, "from the line changed");
        let by_line = |line: usize| colored.iter().find(|(at, _)| *at == line).unwrap().1.clone();
        assert!(by_line(1).is_empty() && by_line(2).is_empty(), "new text");
        assert_eq!((3..6).map(by_line).collect::<Vec<_>>(), whole[2..]);
        // Once read again, as they are now.
        assert!(h.prepare(0..6, 6, reads(&typed), far()));
        assert!(h.before.is_none(), "what stood in is let go");
        let colored: Vec<_> = editor_colors(&mut h, &typed, 0..6).into_iter().map(|(_, colors)| colors).collect();
        assert_eq!(colored, exact(&typed)[1..]);
    }

    #[test]
    fn lines_in_view_far_past_those_read_are_guessed_at_until_read() {
        // A comment opened at the top runs on far down: the guess, read
        // from a little above the view, can't know.
        let mut lines = vec!["/* a"];
        lines.extend(std::iter::repeat_n("let x = 1;", 1000));
        let view = 900..950;
        let mut h = doc_highlighter();
        assert!(h.guess_at(view.clone(), &reads(&lines), far()));
        let guess = h.guess.as_ref().unwrap();
        assert_eq!((guess.from, guess.from + guess.looks.len()), (900 - GUESS_BACK, 950));
        h.view = view.clone();
        assert_eq!(h.current_line(), 900, "the editor colors the view, not from the top");
        let colored = editor_colors(&mut h, &lines, view.clone());
        let code = exact(&["let x = 1;"]).remove(0);
        assert!(colored.iter().all(|(_, colors)| *colors == code), "guessed as code");
        assert_eq!(h.colored, 0, "only read lines count as colored");

        // Read: the comment, as it is.
        assert!(h.prepare(view.clone(), 950, reads(&lines), far()));
        assert!(h.guess.is_none());
        assert_eq!(h.current_line(), 0, "everything above is colored now too");
        let colored = editor_colors(&mut h, &lines, view);
        let comment = exact(&lines[..2]).remove(1);
        assert!(colored[900..].iter().all(|(_, colors)| *colors == comment));
        assert_ne!(comment, code);
    }

    #[test]
    fn a_guess_goes_on_as_the_view_moves_down_a_little_and_starts_over_after_a_jump() {
        let lines: Vec<&str> = std::iter::repeat_n("let x = 1;", 5000).collect();
        let mut h = doc_highlighter();
        assert!(h.guess_at(1000..1050, &reads(&lines), far()));
        assert!(h.guess_at(1030..1080, &reads(&lines), far()));
        let guess = h.guess.as_ref().unwrap();
        assert_eq!((guess.from, guess.looks.len()), (1000 - GUESS_BACK, 1080 - 1000 + GUESS_BACK), "went on");
        assert!(h.guess_at(3000..3050, &reads(&lines), far()));
        let guess = h.guess.as_ref().unwrap();
        assert_eq!((guess.from, guess.looks.len()), (3000 - GUESS_BACK, 50 + GUESS_BACK), "started over");
    }

    #[test]
    fn an_edit_in_a_guess_has_it_guessed_again_the_lines_standing_in_meanwhile() {
        let lines: Vec<&str> = std::iter::repeat_n("let x = 1;", 2000).collect();
        let mut h = doc_highlighter();
        assert!(h.guess_at(1000..1050, &reads(&lines), far()));
        // A change above it changes nothing a guess reads.
        h.change_line(0);
        assert!(h.guess.is_some() && h.before.is_none());
        // A change in it: guessed again; its lines stand in meanwhile.
        h.change_line(1020);
        assert!(h.guess.is_none());
        assert!(h.stand_in(1030, "let x = 1;").is_some());
        assert!(h.stand_in(1020, "let x = 12;").is_none(), "not the line it was");
        // Far from what is read: an edit there is read at the usual pace.
        assert!(!h.prepare(1000..1050, 1050, reads(&lines), Instant::now()));
        assert!(h.read.is_empty());
        assert!(h.prepare(1000..1050, 1050, reads(&lines), far()));
        assert!(h.guess.is_none() && h.before.is_none(), "read: neither is needed");
    }

    #[test]
    fn a_line_too_long_is_read_only_in_view() {
        let long = format!("let s = \"{}\";", "x".repeat(LONGEST_AHEAD));
        let lines = ["let a = 1;", long.as_str(), "let b = 2;"];
        let text = |line: usize| lines.get(line).copied();
        let mut h = doc_highlighter();
        assert!(h.prepare(0..1, 3, text, far()), "as far as it goes");
        assert_eq!(h.read.len(), 1);
        assert!(h.prepare(0..2, 3, text, far()));
        assert_eq!(h.read.len(), 3);
    }

    #[test]
    fn another_file_starts_over() {
        let mut h = doc_highlighter();
        assert!(h.prepare(0..5, 5, reads(&CODE), far()));
        h.update(&Settings::new(DocId(2), Path::new("b.rs"), CodeTheme::Ocean));
        assert!(h.read.is_empty() && h.look(0).is_none());
        assert_eq!(h.current_line(), 0);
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
