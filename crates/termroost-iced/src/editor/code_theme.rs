//! The themes code is colored in: in the file editor, in diffs, and in
//! Neovim with Terminal Rooster's setup. Each is a TextMate theme: most come
//! with the syntaxes (the `two-face` crate), Tokyo Night's and Catppuccin's
//! are their projects' own files, in `themes/` (with their licenses).

use std::io::Cursor;
use std::sync::{LazyLock, OnceLock};

use iced::Color;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use two_face::re_exports::syntect::highlighting;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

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
