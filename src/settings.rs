//! User-adjustable UI settings, persisted in the XDG config directory.
//! Contains no host-specific paths; only cosmetic/behavioural preferences.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

pub fn xdg_base(variable: &str, fallback: &str) -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute(variable).or_else(|| absolute("HOME").map(|home| home.join(fallback)))
}

/// $XDG_CONFIG_HOME/llmtop/<file>, falling back to ~/.config/llmtop/<file>.
pub fn xdg_path(file: &str) -> Option<PathBuf> {
    xdg_base("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("llmtop").join(file))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Classic,
    Nord,
    Amber,
    Dracula,
    Gruvbox,
    Catppuccin,
    #[serde(rename = "tokyo-night")]
    TokyoNight,
    #[serde(rename = "high-contrast")]
    HighContrast,
}
impl std::fmt::Display for Theme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Theme::Classic => "classic",
            Theme::Nord => "nord",
            Theme::Amber => "amber",
            Theme::Dracula => "dracula",
            Theme::Gruvbox => "gruvbox",
            Theme::Catppuccin => "catppuccin",
            Theme::TokyoNight => "tokyo-night",
            Theme::HighContrast => "high-contrast",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GraphSymbol {
    #[default]
    #[serde(alias = "braille", alias = "block")]
    Bar,
    Line,
    Dot,
}
impl std::fmt::Display for GraphSymbol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            GraphSymbol::Bar => "bar",
            GraphSymbol::Line => "line",
            GraphSymbol::Dot => "dot",
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub update_ms: u64,
    pub graph_symbol: GraphSymbol,
    pub rounded: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Classic,
            update_ms: 500,
            graph_symbol: GraphSymbol::Bar,
            rounded: true,
        }
    }
}

impl Settings {
    pub const THEMES: [Theme; 8] = [
        Theme::Classic,
        Theme::Nord,
        Theme::Amber,
        Theme::Dracula,
        Theme::Gruvbox,
        Theme::Catppuccin,
        Theme::TokyoNight,
        Theme::HighContrast,
    ];
    pub const SYMBOLS: [GraphSymbol; 3] = [GraphSymbol::Bar, GraphSymbol::Line, GraphSymbol::Dot];
    pub const UPDATES: [u64; 5] = [50, 250, 500, 1000, 2000];

    /// (label, value, help) rows shown in the options menu.
    pub fn items(&self) -> [(&'static str, String, &'static str); 4] {
        [
            (
                "Color theme",
                format!("{}", self.theme),
                "Color palette for borders, charts and highlights.",
            ),
            (
                "Update ms",
                self.update_ms.to_string(),
                "How often engine metrics are polled.",
            ),
            (
                "Graph symbol",
                format!("{}", self.graph_symbol),
                "Filled bars, dots, or a dotted line.",
            ),
            (
                "Rounded corners",
                self.rounded.to_string(),
                "Use rounded border corners.",
            ),
        ]
    }

    pub fn cycle_theme(&mut self, dir: i32) {
        let i = Self::THEMES
            .iter()
            .position(|t| *t == self.theme)
            .unwrap_or(0);
        self.theme =
            Self::THEMES[(i as i64 + dir as i64).rem_euclid(Self::THEMES.len() as i64) as usize];
    }
    pub fn cycle_symbol(&mut self, dir: i32) {
        let i = Self::SYMBOLS
            .iter()
            .position(|t| *t == self.graph_symbol)
            .unwrap_or(0);
        self.graph_symbol = Self::SYMBOLS[(i as i64 + dir as i64).rem_euclid(3) as usize];
    }
    pub fn cycle_update(&mut self, dir: i32) {
        let default = Self::default().update_ms;
        let i = Self::UPDATES
            .iter()
            .position(|t| *t == self.update_ms)
            .or_else(|| Self::UPDATES.iter().position(|t| *t == default))
            .unwrap_or(0);
        self.update_ms =
            Self::UPDATES[(i as i64 + dir as i64).rem_euclid(Self::UPDATES.len() as i64) as usize];
    }
    pub fn toggle_rounded(&mut self) {
        self.rounded = !self.rounded;
    }

    pub fn path() -> Option<PathBuf> {
        xdg_path("settings.toml")
    }
    pub fn load() -> Self {
        let mut settings: Self = Self::path()
            .and_then(|p| fs::File::open(p).ok())
            .and_then(|f| {
                let mut text = String::new();
                let n = f.take(4097).read_to_string(&mut text).ok()?;
                (n <= 4096).then_some(text)
            })
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default();
        settings.sanitize();
        settings
    }
    /// Reset fields whose persisted value is no longer selectable; unknown
    /// update intervals fall back to the default.
    fn sanitize(&mut self) {
        if !Self::UPDATES.contains(&self.update_ms) {
            self.update_ms = Self::default().update_ms;
        }
    }
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("cannot determine config directory (set HOME)")?;
        self.save_to(&path)
    }
    pub fn save_to(&self, path: &std::path::Path) -> Result<()> {
        let parent = path.parent().context("missing settings directory")?;
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        temp.persist(path)
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_toml() {
        let s = Settings::default();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.theme, Theme::Classic);
        assert_eq!(back.update_ms, 500);
    }

    #[test]
    fn cycles_wrap_in_both_directions() {
        let mut s = Settings::default();
        s.cycle_theme(1);
        assert_eq!(s.theme, Theme::Nord);
        s.cycle_theme(-1);
        s.cycle_theme(-1);
        // Backwards past the first theme wraps to the last of the full list.
        assert_eq!(s.theme, Theme::HighContrast);
        s.cycle_update(-1);
        assert_eq!(s.update_ms, 250);
        s.cycle_symbol(1);
        assert_eq!(s.graph_symbol, GraphSymbol::Line);
    }

    #[test]
    fn theme_cycle_visits_every_theme_and_wraps() {
        // A full forward cycle visits every theme exactly once and returns.
        let mut s = Settings::default();
        let mut seen = vec![s.theme];
        for _ in 1..Settings::THEMES.len() {
            s.cycle_theme(1);
            seen.push(s.theme);
        }
        let mut sorted = seen.clone();
        sorted.sort_by_key(|t| Settings::THEMES.iter().position(|x| x == t).unwrap());
        assert_eq!(sorted, Settings::THEMES);
        s.cycle_theme(1);
        assert_eq!(s.theme, Theme::Classic);
        // Backwards from the first theme wraps through the whole list.
        s.cycle_theme(-1);
        assert_eq!(s.theme, Settings::THEMES[Settings::THEMES.len() - 1]);
        // Large steps wrap identically to single steps.
        let mut big = Settings::default();
        for _ in 0..3 {
            big.cycle_theme(7);
        }
        assert_eq!(big.theme, Settings::THEMES[21 % Settings::THEMES.len()]);
    }

    #[test]
    fn themes_list_is_the_documented_order() {
        assert_eq!(
            Settings::THEMES,
            [
                Theme::Classic,
                Theme::Nord,
                Theme::Amber,
                Theme::Dracula,
                Theme::Gruvbox,
                Theme::Catppuccin,
                Theme::TokyoNight,
                Theme::HighContrast,
            ]
        );
    }

    #[test]
    fn every_theme_name_round_trips_through_toml() {
        for theme in Settings::THEMES {
            let s = Settings {
                theme,
                ..Default::default()
            };
            let text = toml::to_string_pretty(&s).unwrap();
            // The persisted name is the lowercase-hyphenated display name.
            assert!(
                text.contains(&format!("theme = \"{}\"", theme)),
                "{theme} missing from {text}"
            );
            let back: Settings = toml::from_str(&text).unwrap();
            assert_eq!(back.theme, theme);
        }
        // Hyphenated names parse from their exact config spelling.
        let s: Settings = toml::from_str("theme = \"tokyo-night\"").unwrap();
        assert_eq!(s.theme, Theme::TokyoNight);
        let s: Settings = toml::from_str("theme = \"high-contrast\"").unwrap();
        assert_eq!(s.theme, Theme::HighContrast);
    }

    #[test]
    fn update_cycle_includes_fifty_and_wraps_the_full_cycle() {
        let mut s = Settings::default();
        assert_eq!(s.update_ms, 500);
        // A full forward cycle visits every selectable interval once.
        let mut seen = vec![s.update_ms];
        for _ in 1..Settings::UPDATES.len() {
            s.cycle_update(1);
            seen.push(s.update_ms);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, Settings::UPDATES);
        assert!(seen.contains(&50));
        // One more step returns to where the cycle started.
        s.cycle_update(1);
        assert_eq!(s.update_ms, 500);
        // Backwards from the default wraps through 50 to the top interval.
        s.cycle_update(-1);
        assert_eq!(s.update_ms, 250);
        s.cycle_update(-1);
        assert_eq!(s.update_ms, 50);
        s.cycle_update(-1);
        assert_eq!(s.update_ms, 2000);
    }

    #[test]
    fn sanitize_keeps_selectable_intervals_and_resets_unknown_ones() {
        let mut s = Settings {
            update_ms: 50,
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.update_ms, 50);
        let mut s = Settings {
            update_ms: 750,
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.update_ms, 500);
    }

    #[test]
    fn saved_fifty_millisecond_interval_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let s = Settings {
            update_ms: 50,
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        let mut loaded: Settings = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.update_ms, 50);
        loaded.sanitize();
        assert_eq!(loaded.update_ms, 50);
    }

    #[test]
    fn save_and_load_via_explicit_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let s = Settings {
            theme: Theme::Amber,
            update_ms: 2000,
            rounded: false,
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        let loaded: Settings = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.theme, Theme::Amber);
        assert_eq!(loaded.update_ms, 2000);
        assert!(!loaded.rounded);
    }
}
