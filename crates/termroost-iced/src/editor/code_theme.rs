//! The themes code is colored in: in the file editor, in diffs, and in
//! Neovim with Terminal Rooster's setup. Each is a TextMate theme: most come
//! with the syntaxes (the `two-face` crate), Tokyo Night's and Catppuccin's
//! are their projects' own files, in `themes/` (with their licenses).

use std::io::Cursor;
use std::sync::{LazyLock, OnceLock};

use iced::Color;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use termroost_core::lsp::nvim::{Colors, Ink};
use two_face::re_exports::syntect::highlighting;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use super::highlight;

/// A theme for code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodeTheme {
    TokyoNight,
    TokyoNightStorm,
    TokyoNightMoon,
    CatppuccinMocha,
    CatppuccinMacchiato,
    CatppuccinFrappe,
    OneDark,
    Dracula,
    GruvboxDark,
    Nord,
    Monokai,
    SolarizedDark,
    Ocean,
    CatppuccinLatte,
    GitHubLight,
    InspiredGitHub,
    OneLight,
    GruvboxLight,
    SolarizedLight,
}

/// Where a theme's colors are read from.
enum Source {
    /// A theme that comes with the syntaxes.
    Embedded(EmbeddedThemeName),
    /// A `.tmTheme` file's text.
    File(&'static str),
}

/// The themes that come with the syntaxes, each read when first used.
static EMBEDDED: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

/// The least contrast line numbers have with their page.
const NUMBERS_CONTRAST: f32 = 1.6;

/// The colors of the page code is on, in the file editor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    pub background: Color,
    /// Text no rule of the theme colors, and the cursor.
    pub text: Color,
    pub selection: Color,
    /// The line numbers.
    pub numbers: Color,
}

impl CodeTheme {
    /// Every theme: the dark ones, then the light ones.
    pub const ALL: [CodeTheme; 19] = [
        CodeTheme::TokyoNight,
        CodeTheme::TokyoNightStorm,
        CodeTheme::TokyoNightMoon,
        CodeTheme::CatppuccinMocha,
        CodeTheme::CatppuccinMacchiato,
        CodeTheme::CatppuccinFrappe,
        CodeTheme::OneDark,
        CodeTheme::Dracula,
        CodeTheme::GruvboxDark,
        CodeTheme::Nord,
        CodeTheme::Monokai,
        CodeTheme::SolarizedDark,
        CodeTheme::Ocean,
        CodeTheme::CatppuccinLatte,
        CodeTheme::GitHubLight,
        CodeTheme::InspiredGitHub,
        CodeTheme::OneLight,
        CodeTheme::GruvboxLight,
        CodeTheme::SolarizedLight,
    ];

    /// The theme code gets where none is chosen: one for a dark interface,
    /// one for a light one.
    pub fn default_for(dark: bool) -> CodeTheme {
        if dark { CodeTheme::Ocean } else { CodeTheme::InspiredGitHub }
    }

    /// The name it is stored under, and that its Neovim colorscheme ends in.
    pub fn id(self) -> &'static str {
        match self {
            CodeTheme::TokyoNight => "tokyo-night",
            CodeTheme::TokyoNightStorm => "tokyo-night-storm",
            CodeTheme::TokyoNightMoon => "tokyo-night-moon",
            CodeTheme::CatppuccinMocha => "catppuccin-mocha",
            CodeTheme::CatppuccinMacchiato => "catppuccin-macchiato",
            CodeTheme::CatppuccinFrappe => "catppuccin-frappe",
            CodeTheme::CatppuccinLatte => "catppuccin-latte",
            CodeTheme::OneDark => "one-dark",
            CodeTheme::OneLight => "one-light",
            CodeTheme::Dracula => "dracula",
            CodeTheme::GruvboxDark => "gruvbox-dark",
            CodeTheme::GruvboxLight => "gruvbox-light",
            CodeTheme::Nord => "nord",
            CodeTheme::Monokai => "monokai",
            CodeTheme::SolarizedDark => "solarized-dark",
            CodeTheme::SolarizedLight => "solarized-light",
            CodeTheme::Ocean => "ocean",
            CodeTheme::GitHubLight => "github-light",
            CodeTheme::InspiredGitHub => "inspired-github",
        }
    }

    pub fn from_id(id: &str) -> Option<CodeTheme> {
        CodeTheme::ALL.into_iter().find(|theme| theme.id() == id)
    }

    /// Its name, as people know it.
    pub fn name(self) -> &'static str {
        match self {
            CodeTheme::TokyoNight => "Tokyo Night",
            CodeTheme::TokyoNightStorm => "Tokyo Night Storm",
            CodeTheme::TokyoNightMoon => "Tokyo Night Moon",
            CodeTheme::CatppuccinMocha => "Catppuccin Mocha",
            CodeTheme::CatppuccinMacchiato => "Catppuccin Macchiato",
            CodeTheme::CatppuccinFrappe => "Catppuccin Frappé",
            CodeTheme::CatppuccinLatte => "Catppuccin Latte",
            CodeTheme::OneDark => "One Dark",
            CodeTheme::OneLight => "One Light",
            CodeTheme::Dracula => "Dracula",
            CodeTheme::GruvboxDark => "Gruvbox Dark",
            CodeTheme::GruvboxLight => "Gruvbox Light",
            CodeTheme::Nord => "Nord",
            CodeTheme::Monokai => "Monokai",
            CodeTheme::SolarizedDark => "Solarized Dark",
            CodeTheme::SolarizedLight => "Solarized Light",
            CodeTheme::Ocean => "Ocean",
            CodeTheme::GitHubLight => "GitHub Light",
            CodeTheme::InspiredGitHub => "Inspired GitHub",
        }
    }

    fn source(self) -> Source {
        use EmbeddedThemeName as Name;
        match self {
            CodeTheme::TokyoNight => Source::File(include_str!("themes/tokyonight_night.tmTheme")),
            CodeTheme::TokyoNightStorm => Source::File(include_str!("themes/tokyonight_storm.tmTheme")),
            CodeTheme::TokyoNightMoon => Source::File(include_str!("themes/tokyonight_moon.tmTheme")),
            CodeTheme::CatppuccinMocha => Source::File(include_str!("themes/catppuccin_mocha.tmTheme")),
            CodeTheme::CatppuccinMacchiato => Source::File(include_str!("themes/catppuccin_macchiato.tmTheme")),
            CodeTheme::CatppuccinFrappe => Source::File(include_str!("themes/catppuccin_frappe.tmTheme")),
            CodeTheme::CatppuccinLatte => Source::File(include_str!("themes/catppuccin_latte.tmTheme")),
            CodeTheme::OneDark => Source::Embedded(Name::TwoDark),
            CodeTheme::OneLight => Source::Embedded(Name::OneHalfLight),
            CodeTheme::Dracula => Source::Embedded(Name::Dracula),
            CodeTheme::GruvboxDark => Source::Embedded(Name::GruvboxDark),
            CodeTheme::GruvboxLight => Source::Embedded(Name::GruvboxLight),
            CodeTheme::Nord => Source::Embedded(Name::Nord),
            CodeTheme::Monokai => Source::Embedded(Name::MonokaiExtended),
            CodeTheme::SolarizedDark => Source::Embedded(Name::SolarizedDark),
            CodeTheme::SolarizedLight => Source::Embedded(Name::SolarizedLight),
            CodeTheme::Ocean => Source::Embedded(Name::Base16OceanDark),
            CodeTheme::GitHubLight => Source::Embedded(Name::Github),
            CodeTheme::InspiredGitHub => Source::Embedded(Name::InspiredGithub),
        }
    }

    /// Its rules, read when first asked for.
    pub(crate) fn rules(self) -> &'static highlighting::Theme {
        static READ: [OnceLock<highlighting::Theme>; CodeTheme::ALL.len()] =
            [const { OnceLock::new() }; CodeTheme::ALL.len()];
        READ[self as usize].get_or_init(|| match self.source() {
            Source::Embedded(name) => EMBEDDED.get(name).clone(),
            Source::File(text) => highlighting::ThemeSet::load_from_reader(&mut Cursor::new(text))
                .expect("a theme file that comes with the program reads"),
        })
    }

    /// The page it puts code on.
    pub fn page(self) -> Page {
        let settings = &self.rules().settings;
        // Solid, both: a few themes give their text an opacity, which the
        // tools they are made for don't read.
        let solid = |c: highlighting::Color| Color { a: 1.0, ..color(c) };
        let background = settings.background.map_or(Color::BLACK, solid);
        let text = settings.foreground.map_or(Color::WHITE, solid);
        let muted = text.scale_alpha(0.42);
        // Some themes' own color for line numbers barely shows on their page.
        let numbers = settings.gutter_foreground.map(color).filter(|c| {
            let shown = Color { a: 1.0, ..crate::theme::mix(background, *c, c.a) };
            shown.relative_contrast(background) >= NUMBERS_CONTRAST
        });
        Page {
            background,
            text,
            selection: settings.selection.map_or(text.scale_alpha(0.25), color),
            numbers: numbers.unwrap_or(muted),
        }
    }

    /// Whether its page is dark.
    pub fn is_dark(self) -> bool {
        self.page().background.relative_luminance() < 0.4
    }
}

/// The kinds of code Neovim's colorscheme tells apart, each by the names a
/// TextMate grammar gives it: the first one a theme has a rule for counts.
mod kinds {
    pub const COMMENT: &[&str] = &["source comment.line"];
    pub const STRING: &[&str] = &["source string.quoted.double"];
    pub const ESCAPE: &[&str] = &["source string.quoted.double constant.character.escape"];
    pub const NUMBER: &[&str] = &["source constant.numeric"];
    pub const CONSTANT: &[&str] = &["source constant.language"];
    pub const KEYWORD: &[&str] = &["source keyword.control"];
    pub const STORAGE: &[&str] = &["source storage.type"];
    pub const OPERATOR: &[&str] = &["source keyword.operator"];
    pub const FUNCTION: &[&str] = &["source entity.name.function"];
    pub const TYPE: &[&str] =
        &["source entity.name.type", "source support.type", "source entity.name.class", "source storage.type"];
    pub const VARIABLE: &[&str] = &["source variable.other.readwrite", "source variable"];
    pub const PARAMETER: &[&str] = &["source variable.parameter"];
    pub const PROPERTY: &[&str] =
        &["source variable.other.member", "source variable.other.property", "source meta.property-name"];
    pub const TAG: &[&str] = &["text.html entity.name.tag"];
    pub const ATTRIBUTE: &[&str] = &["text.html entity.other.attribute-name"];
    pub const PUNCTUATION: &[&str] = &["source punctuation.separator", "source punctuation"];
    pub const HEADING: &[&str] =
        &["text.html.markdown markup.heading entity.name.section", "text.html.markdown markup.heading"];
    pub const LINK: &[&str] = &["text.html.markdown markup.underline.link"];
    pub const INVALID: &[&str] = &["source invalid.illegal", "source invalid"];
    pub const ADDED: &[&str] = &["source.diff markup.inserted.diff"];
    pub const CHANGED: &[&str] = &["source.diff markup.changed.diff"];
    pub const REMOVED: &[&str] = &["source.diff markup.deleted.diff"];
}

impl CodeTheme {
    /// Its colors as the colorscheme of Terminal Rooster's Neovim setup
    /// takes them: on its own page, or on a terminal's, given that one's
    /// background and text colors.
    pub fn for_neovim(self, terminal: Option<(Color, Color)>) -> Colors {
        let own = self.page();
        let (background, text) = terminal.unwrap_or((own.background, own.text));
        // Neovim takes solid colors: what a see-through one comes to on the page.
        let solid = |c: Color| hex(crate::theme::mix(background, Color { a: 1.0, ..c }, c.a));
        let found = |kinds: &[&str]| kinds.iter().find_map(|scopes| highlight::look(self, scopes));
        let ink = |kinds: &[&str]| {
            let look = found(kinds).unwrap_or_default();
            Ink { color: solid(look.color.unwrap_or(text)), bold: look.bold, italic: look.italic }
        };
        let dark = background.relative_luminance() < 0.4;
        let mixed = |amount: f32| hex(crate::theme::mix(background, text, amount));
        let line = self.rules().settings.line_highlight.map(color);
        // What is wrong or removed is red, and what is added green: the
        // theme's own, where it has one that shows on the page.
        let shows = |c: &Color| c.relative_contrast(background) >= 3.0 && c.r.max(c.g).max(c.b) >= 0.3;
        let marked = |kinds: &[&str], hue: f32, within: f32| {
            let marks = kinds.iter().filter_map(|scopes| highlight::mark(self, scopes));
            let own = marks.chain(found(kinds).and_then(|look| look.color));
            own.map(|c| crate::theme::mix(background, Color { a: 1.0, ..c }, c.a))
                .find(|c| shows(c) && hue_distance(*c, hue).is_some_and(|far| far <= within))
                .map(hex)
        };
        let red = |kinds: &[&str]| marked(kinds, 0.0, 35.0);
        let fallback = |colors: [&str; 2]| colors[usize::from(dark)].to_owned();
        let error = red(kinds::INVALID).or_else(|| red(kinds::REMOVED)).unwrap_or_else(|| fallback(RED));
        let removed = red(kinds::REMOVED).unwrap_or_else(|| error.clone());
        let added = marked(kinds::ADDED, 135.0, 65.0).unwrap_or_else(|| fallback(GREEN));
        // Warnings are amber: the theme's color nearest to that, if it has one.
        let warm = [kinds::PARAMETER, kinds::NUMBER, kinds::CONSTANT, kinds::TYPE, kinds::ATTRIBUTE, kinds::CHANGED];
        let warning = warm
            .into_iter()
            .filter_map(|kinds| found(kinds).and_then(|look| look.color))
            .filter_map(|c| hue_distance(c, 40.0).filter(|far| *far <= 25.0).map(|far| (far, c)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or_else(|| fallback(AMBER), |(_, c)| solid(c));
        let changed = found(kinds::CHANGED)
            .and_then(|look| look.color)
            .map(|c| crate::theme::mix(background, Color { a: 1.0, ..c }, c.a))
            .filter(shows)
            .map_or_else(|| warning.clone(), hex);
        Colors {
            plugin: None,
            name: self.name().to_owned(),
            dark,
            page: terminal.is_none(),
            background: hex(background),
            foreground: hex(text),
            // On a terminal's page, the theme's own would be for another one.
            selection: if terminal.is_some() { mixed(0.2) } else { solid(own.selection) },
            line: line.filter(|_| terminal.is_none()).map_or_else(|| mixed(0.06), solid),
            numbers: if terminal.is_some() { mixed(0.42) } else { solid(own.numbers) },
            comment: ink(kinds::COMMENT),
            string: ink(kinds::STRING),
            escape: ink(kinds::ESCAPE),
            number: ink(kinds::NUMBER),
            constant: ink(kinds::CONSTANT),
            keyword: ink(kinds::KEYWORD),
            storage: ink(kinds::STORAGE),
            operator: ink(kinds::OPERATOR),
            function: ink(kinds::FUNCTION),
            ty: ink(kinds::TYPE),
            variable: ink(kinds::VARIABLE),
            parameter: ink(kinds::PARAMETER),
            property: ink(kinds::PROPERTY),
            tag: ink(kinds::TAG),
            attribute: ink(kinds::ATTRIBUTE),
            punctuation: ink(kinds::PUNCTUATION),
            heading: ink(kinds::HEADING),
            link: ink(kinds::LINK),
            error,
            warning,
            added,
            changed,
            removed,
        }
    }
}

/// What is wrong or removed, what is added, and what to mind, where a theme
/// has no color for it: on a light page, and on a dark one.
const RED: [&str; 2] = ["#c4302b", "#e06c75"];
const GREEN: [&str; 2] = ["#2a7f3a", "#98c379"];
const AMBER: [&str; 2] = ["#9a6700", "#e0af68"];

/// How far `c`'s hue is from `hue`, in degrees. None for a gray.
fn hue_distance(c: Color, hue: f32) -> Option<f32> {
    let (max, min) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
    let spread = max - min;
    if max <= 0.0 || spread / max < 0.3 {
        return None;
    }
    let own = 60.0
        * if max == c.r {
            ((c.g - c.b) / spread).rem_euclid(6.0)
        } else if max == c.g {
            (c.b - c.r) / spread + 2.0
        } else {
            (c.r - c.g) / spread + 4.0
        };
    let far = (own - hue).abs();
    Some(far.min(360.0 - far))
}

/// A solid color as `#rrggbb`.
fn hex(c: Color) -> String {
    let [r, g, b, _] = c.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A theme's color as the interface draws it.
pub(crate) fn color(c: highlighting::Color) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, f32::from(c.a) / 255.0)
}

impl std::fmt::Display for CodeTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Serialize for CodeTheme {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for CodeTheme {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let id = String::deserialize(d)?;
        CodeTheme::from_id(&id).ok_or_else(|| serde::de::Error::custom(format!("unknown theme {id:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_reads_and_has_a_page() {
        for theme in CodeTheme::ALL {
            let rules = theme.rules();
            assert!(!rules.scopes.is_empty(), "{theme}");
            assert!(rules.settings.background.is_some() && rules.settings.foreground.is_some(), "{theme}");
            let page = theme.page();
            assert_eq!((page.background.a, page.text.a), (1.0, 1.0), "{theme}: a page and its text are solid");
            // Text reads on its page, and the line numbers show.
            assert!(page.text.relative_contrast(page.background) > 4.0, "{theme}");
            let numbers = Color { a: 1.0, ..crate::theme::mix(page.background, page.numbers, page.numbers.a) };
            assert!(numbers.relative_contrast(page.background) >= NUMBERS_CONTRAST, "{theme}");
        }
    }

    #[test]
    fn the_dark_themes_are_listed_first() {
        let tones: Vec<bool> = CodeTheme::ALL.into_iter().map(CodeTheme::is_dark).collect();
        let dark = tones.iter().take_while(|dark| **dark).count();
        assert_eq!(dark, 13);
        assert!(tones[dark..].iter().all(|dark| !dark), "{tones:?}");
        assert!(CodeTheme::default_for(true).is_dark() && !CodeTheme::default_for(false).is_dark());
    }

    /// The red, green and blue of `#rrggbb`.
    fn rgb(hex: &str) -> [u8; 3] {
        assert!(hex.len() == 7 && hex.starts_with('#'), "{hex}");
        [1, 3, 5].map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or_else(|_| panic!("{hex}")))
    }

    fn shown(hex: &str) -> Color {
        let [r, g, b] = rgb(hex);
        Color::from_rgb8(r, g, b)
    }

    #[test]
    fn neovim_gets_each_themes_colors_on_its_page() {
        for theme in CodeTheme::ALL {
            let colors = theme.for_neovim(None);
            let page = theme.page();
            assert!(colors.page && colors.dark == theme.is_dark(), "{theme}");
            assert_eq!((shown(&colors.background), shown(&colors.foreground)), (page.background, page.text), "{theme}");
            // Every color is one Neovim takes, and code reads on the page.
            let json = serde_json::to_value(&colors).unwrap();
            for (key, value) in json.as_object().unwrap() {
                let color = value.as_str().or_else(|| value.get("color")?.as_str());
                if let Some(color) = color.filter(|_| key != "name") {
                    let _ = rgb(color);
                }
            }
            for ink in [&colors.string, &colors.keyword, &colors.function, &colors.number, &colors.variable] {
                assert!(shown(&ink.color).relative_contrast(page.background) > 2.5, "{theme}: {ink:?}");
            }
            assert!(shown(&colors.comment.color).relative_contrast(page.background) > 1.8, "{theme}");
            for (what, color) in [("error", &colors.error), ("warning", &colors.warning), ("added", &colors.added)] {
                assert!(shown(color).relative_contrast(page.background) > 2.0, "{theme}: {what} {color}");
            }
            let [r, g, b] = rgb(&colors.error);
            assert!(r > g && r > b, "{theme}: what is wrong is red, {}", colors.error);
            let [r, g, _] = rgb(&colors.added);
            assert!(g > r, "{theme}: what is added is green, {}", colors.added);
            assert_ne!(colors.comment.color, colors.keyword.color, "{theme}");
        }
        // A theme's own way of writing: Tokyo Night's comments lean.
        assert!(CodeTheme::TokyoNight.for_neovim(None).comment.italic);
        assert_eq!(CodeTheme::TokyoNight.for_neovim(None).warning, "#e0af68");
    }

    #[test]
    fn neovim_keeps_a_terminals_page_when_told_of_it() {
        let (background, text) = (Color::from_rgb8(0x1a, 0x1b, 0x26), Color::from_rgb8(0xc0, 0xca, 0xf5));
        let colors = CodeTheme::Ocean.for_neovim(Some((background, text)));
        assert!(!colors.page && colors.dark);
        assert_eq!((colors.background.as_str(), colors.foreground.as_str()), ("#1a1b26", "#c0caf5"));
        // The code's colors are the theme's; what is around it goes by the terminal.
        assert_eq!(colors.string, CodeTheme::Ocean.for_neovim(None).string);
        assert_ne!(colors.selection, CodeTheme::Ocean.for_neovim(None).selection);
        assert_eq!(colors.punctuation.color, "#c0caf5", "what the theme leaves plain is in the terminal's text color");
        let light = CodeTheme::InspiredGitHub.for_neovim(Some((Color::WHITE, Color::BLACK)));
        assert!(!light.dark && !light.page);
    }

    #[test]
    fn themes_are_stored_by_a_name_of_their_own() {
        for (at, theme) in CodeTheme::ALL.into_iter().enumerate() {
            assert_eq!(theme as usize, at, "{theme}: listed where it is declared");
            assert_eq!(CodeTheme::from_id(theme.id()), Some(theme));
            let json = serde_json::to_string(&theme).unwrap();
            assert_eq!(json, format!("\"{}\"", theme.id()));
            assert_eq!(serde_json::from_str::<CodeTheme>(&json).unwrap(), theme);
        }
        assert!(serde_json::from_str::<CodeTheme>("\"no-such\"").is_err());
    }
}
