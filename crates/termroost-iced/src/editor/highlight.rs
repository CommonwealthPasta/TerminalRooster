//! Syntax highlighting in the file editor, by the file's extension. Diffs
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

/// What the highlighter knows a language by: the file's extension, or its
/// name when it has none (`Makefile`, `Dockerfile`).
pub(crate) fn token(path: &Path) -> String {
    path.extension().or_else(|| path.file_name()).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default()
}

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
    use super::*;

    #[test]
    fn languages_are_known_by_extension_or_name() {
        assert_eq!(token(Path::new("/w/src/main.rs")), "rs");
        assert_eq!(token(Path::new("/w/Makefile")), "Makefile");
        assert_eq!(token(Path::new("/w/.gitignore")), ".gitignore", "a dot file has no extension");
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
