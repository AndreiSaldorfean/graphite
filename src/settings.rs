//! User settings and the saved pane layout, as JSON files under
//! `~/.config/graphite`, plus installed fonts (via fontconfig).

use std::path::PathBuf;
use std::process::Command;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Theme {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum FileView {
    List,
    Tree,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    /// font family for code; empty: the built-in one
    pub editor_font: String,
    pub editor_font_size: f32,
    /// font family for everything else; empty: the built-in one
    pub ui_font: String,
    pub ui_font_size: f32,
    pub vim: bool,
    pub file_view: FileView,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            editor_font: String::new(),
            editor_font_size: 13.0,
            ui_font: String::new(),
            ui_font_size: 13.0,
            vim: true,
            file_view: FileView::List,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        load_json("settings.json").unwrap_or_default()
    }

    pub fn save(&self) {
        save_json("settings.json", self);
    }
}

fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("graphite"))
}

pub fn load_json<T: DeserializeOwned>(name: &str) -> Option<T> {
    let text = std::fs::read_to_string(config_dir()?.join(name)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_json<T: Serialize>(name: &str, value: &T) {
    let Some(dir) = config_dir() else { return };
    let result = std::fs::create_dir_all(&dir).and_then(|_| {
        let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
        std::fs::write(dir.join(name), text)
    });
    if let Err(e) = result {
        eprintln!("graphite: saving {name}: {e}");
    }
}

/// Installed font families.
#[derive(Default)]
pub struct Fonts {
    pub mono: Vec<String>,
    pub all: Vec<String>,
}

impl Fonts {
    /// Asks fontconfig (empty lists if it isn't there).
    pub fn scan() -> Self {
        let list = |pattern: &str| -> Vec<String> {
            let Ok(out) = Command::new("fc-list").args([pattern, "family"]).output() else { return Vec::new() };
            let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| l.split(',').next())
                .map(|f| f.trim().replace('\\', ""))
                .filter(|f| !f.is_empty() && !f.starts_with('.'))
                .collect();
            names.sort_by_key(|n| n.to_lowercase());
            names.dedup();
            names
        };
        Self { mono: list(":spacing=mono"), all: list(":") }
    }
}

/// The file of a font family's regular face, and its index in a collection.
fn font_file(family: &str) -> Option<(PathBuf, u32)> {
    let out = Command::new("fc-match").args(["-f", "%{family}\n%{file}\n%{index}", &format!("{family}:style=Regular")]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let found = lines.next()?;
    // fc-match always answers with something; only take the family asked for
    if !found.split(',').any(|f| f.trim().eq_ignore_ascii_case(family)) {
        return None;
    }
    Some((PathBuf::from(lines.next()?), lines.next().and_then(|i| i.parse().ok()).unwrap_or(0)))
}

/// Puts the chosen fonts in front of egui's built-in ones (which stay as
/// fallbacks for missing glyphs) and sets the UI text size.
pub fn apply_fonts(ctx: &egui::Context, s: &Settings) {
    let mut defs = FontDefinitions::default();
    // file type icons, in their own family so text never picks them up
    use crate::ui::file_icons;
    defs.font_data.insert(file_icons::FAMILY.into(), FontData::from_static(file_icons::FONT).into());
    defs.families.insert(FontFamily::Name(file_icons::FAMILY.into()), vec![file_icons::FAMILY.into()]);
    for (key, family, target) in [("editor", &s.editor_font, FontFamily::Monospace), ("ui", &s.ui_font, FontFamily::Proportional)] {
        if family.is_empty() {
            continue;
        }
        let Some((path, index)) = font_file(family) else { continue };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        defs.font_data.insert(key.into(), data.into());
        defs.families.entry(target).or_default().insert(0, key.into());
    }
    ctx.set_fonts(defs);
    let size = s.ui_font_size;
    ctx.all_styles_mut(|style| {
        use egui::{FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(size - 2.0)),
            (TextStyle::Body, FontId::proportional(size)),
            (TextStyle::Button, FontId::proportional(size)),
            (TextStyle::Heading, FontId::proportional(size + 7.0)),
            (TextStyle::Monospace, FontId::monospace(size)),
        ]
        .into();
    });
}
