//! User-adjustable UI settings, persisted in the XDG config directory.
//! Contains no host-specific paths; only cosmetic/behavioural preferences.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

/// $XDG_CONFIG_HOME/llmtop/<file>, falling back to ~/.config/llmtop/<file>.
pub fn xdg_path(file: &str) -> Option<PathBuf> {
    let dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        PathBuf::from(xdg)
    } else {
        PathBuf::from(
            std::env::var("HOME")
                .ok()
                .filter(|h| !h.trim().is_empty())?,
        )
        .join(".config")
    };
    Some(dir.join("llmtop").join(file))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Classic,
    Nord,
    Amber,
}
impl std::fmt::Display for Theme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Theme::Classic => "classic",
            Theme::Nord => "nord",
            Theme::Amber => "amber",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GraphSymbol {
    #[default]
    Braille,
    Bar,
    Block,
    Dot,
}
impl std::fmt::Display for GraphSymbol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            GraphSymbol::Braille => "braille",
            GraphSymbol::Bar => "bar",
            GraphSymbol::Block => "block",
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
            graph_symbol: GraphSymbol::Braille,
            rounded: true,
        }
    }
}

impl Settings {
    pub const THEMES: [Theme; 3] = [Theme::Classic, Theme::Nord, Theme::Amber];
    pub const SYMBOLS: [GraphSymbol; 4] = [
        GraphSymbol::Braille,
        GraphSymbol::Bar,
        GraphSymbol::Block,
        GraphSymbol::Dot,
    ];
    pub const UPDATES: [u64; 4] = [250, 500, 1000, 2000];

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
                "Marker used to draw the charts.",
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
        self.theme = Self::THEMES[(i as i64 + dir as i64).rem_euclid(3) as usize];
    }
    pub fn cycle_symbol(&mut self, dir: i32) {
        let i = Self::SYMBOLS
            .iter()
            .position(|t| *t == self.graph_symbol)
            .unwrap_or(0);
        self.graph_symbol = Self::SYMBOLS[(i as i64 + dir as i64).rem_euclid(4) as usize];
    }
    pub fn cycle_update(&mut self, dir: i32) {
        let i = Self::UPDATES
            .iter()
            .position(|t| *t == self.update_ms)
            .unwrap_or(1);
        self.update_ms = Self::UPDATES[(i as i64 + dir as i64).rem_euclid(4) as usize];
    }
    pub fn toggle_rounded(&mut self) {
        self.rounded = !self.rounded;
    }

    pub fn path() -> Option<PathBuf> {
        xdg_path("settings.toml")
    }
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("cannot determine config directory (set HOME)")?;
        self.save_to(&path)
    }
    pub fn save_to(&self, path: &std::path::Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        fs::write(path, toml::to_string_pretty(self)?)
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
        assert_eq!(s.theme, Theme::Amber);
        s.cycle_update(-1);
        assert_eq!(s.update_ms, 250);
        s.cycle_symbol(1);
        assert_eq!(s.graph_symbol, GraphSymbol::Bar);
    }

    #[test]
    fn save_and_load_via_explicit_path() {
        let dir = std::env::temp_dir().join(format!("llmtop-settings-{}", std::process::id()));
        let path = dir.join("settings.toml");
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
        let _ = fs::remove_dir_all(dir);
    }
}
