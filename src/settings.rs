//! User settings and the saved panel sizes, as JSON files under
//! `~/.config/graphite`, plus installed fonts (via fontconfig).

use std::path::PathBuf;
use std::process::Command;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use eframe::epaint::FontColorTransferFunction;
use eframe::epaint::text::{FontTweak, HintingTarget, SmoothHinting, TextOptions, VariationCoords};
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

/// How hard glyph outlines are snapped to the pixel grid.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Hinting {
    /// the font's own shapes, a little soft
    Off,
    /// vertical snapping only, like FreeType's "slight" (GNOME's default)
    Slight,
    /// vertical and horizontal snapping: crispest stems
    Full,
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
    pub hinting: Hinting,
    /// place glyphs at fractional pixel offsets (even spacing, softer edges)
    pub subpixel_positioning: bool,
    /// darken anti-aliased edges in dark mode (bolder, crisper text)
    pub text_contrast: bool,
    /// show who last changed each line, beside the diff
    pub blame: bool,
    /// the code assistant for AI review
    pub assistant: crate::review::assistant::Config,
    /// the folder the list of repositories looks in (empty: the current
    /// repository's parent folder)
    pub repos_root: String,
    /// the File map gives every move its own colour
    pub file_map_colours: bool,
    /// which moves Code movement shows
    pub file_map_filters: crate::diff::map::Filters,
    /// how the Branch Review merges (the last one picked)
    pub review_merge_method: crate::review::MergeMethod,
    /// which whitespace the code marks (· and →)
    pub whitespace: crate::diff::view::Whitespace,
    /// show every space and tab, line endings and invisible characters
    pub special_chars: bool,
    /// ask GitHub or Bitbucket for pull requests and authors' pictures
    pub connect: bool,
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
            hinting: Hinting::Slight,
            subpixel_positioning: false,
            text_contrast: false,
            blame: false,
            assistant: Default::default(),
            repos_root: String::new(),
            file_map_colours: false,
            file_map_filters: Default::default(),
            review_merge_method: Default::default(),
            whitespace: Default::default(),
            special_chars: false,
            connect: true,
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

/// Saves a file only the user can read (it has tokens in it).
pub fn save_private<T: Serialize>(name: &str, value: &T) -> std::io::Result<()> {
    use std::io::Write;
    let dir = config_dir().ok_or_else(|| std::io::Error::other("there is no home folder"))?;
    std::fs::create_dir_all(&dir)?;
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    // a new file takes the old one's place, so it's never readable by others
    let part = dir.join(format!("{name}.part"));
    let _ = std::fs::remove_file(&part);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(&part)?.write_all(text.as_bytes())?;
    std::fs::rename(part, dir.join(name))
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

/// A font family's regular face: its file, its index in a collection, and
/// whether it is a variable font (whose default instance may not be regular).
fn font_file(family: &str) -> Option<(PathBuf, u32, bool)> {
    let out = Command::new("fc-match").args(["-f", "%{family}\n%{file}\n%{index}\n%{variable}", &format!("{family}:style=Regular")]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let found = lines.next()?;
    // fc-match always answers with something; only take the family asked for
    if !found.split(',').any(|f| f.trim().eq_ignore_ascii_case(family)) {
        return None;
    }
    let path = PathBuf::from(lines.next()?);
    // fontconfig packs a variable font's named instance into the high bits
    let index = lines.next().and_then(|i| i.parse::<u32>().ok()).unwrap_or(0) & 0xffff;
    let variable = lines.next().is_some_and(|v| v.trim() == "True");
    Some((path, index, variable))
}

/// How glyphs are rasterized: hinting, sub-pixel positioning and contrast.
fn tweak_for(s: &Settings, mut tweak: FontTweak) -> FontTweak {
    tweak.hinting = Some(s.hinting != Hinting::Off);
    tweak.hinting_target = HintingTarget::Smooth(SmoothHinting {
        light: s.hinting == Hinting::Slight,
        // per-position rendering: stems land on whole pixels
        symmetric_rendering: false,
        preserve_linear_metrics: s.hinting != Hinting::Full,
    });
    tweak.subpixel_binning = Some(s.subpixel_positioning);
    tweak
}

/// Text options of both themes' visuals.
pub fn text_options(s: &Settings, dark: bool) -> TextOptions {
    TextOptions {
        font_hinting: s.hinting != Hinting::Off,
        subpixel_binning: s.subpixel_positioning,
        color_transfer_function: if dark && s.text_contrast { FontColorTransferFunction::DARK_MODE_DEFAULT } else { FontColorTransferFunction::Off },
        ..TextOptions::default()
    }
}

/// Puts the chosen fonts in front of egui's built-in ones (which stay as
/// fallbacks for missing glyphs) and sets the UI text size.
pub fn apply_fonts(ctx: &egui::Context, s: &Settings) {
    let mut defs = FontDefinitions::default();
    // file type icons, in their own family so text never picks them up
    use crate::ui::{file_icons, theme};
    defs.font_data.insert(file_icons::FAMILY.into(), FontData::from_static(file_icons::FONT).into());
    defs.families.insert(FontFamily::Name(file_icons::FAMILY.into()), vec![file_icons::FAMILY.into()]);
    // Inter for the interface: its regular face, and a semibold for titles
    let title = FontFamily::Name(theme::BOLD.into());
    let fallbacks = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    defs.font_data.insert("inter".into(), FontData::from_static(include_bytes!("../assets/inter/Inter-Regular.ttf")).into());
    defs.font_data.insert("inter-semibold".into(), FontData::from_static(include_bytes!("../assets/inter/Inter-SemiBold.ttf")).into());
    defs.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
    defs.families.insert(title.clone(), std::iter::once("inter-semibold".to_string()).chain(fallbacks).collect());
    for (key, family, target) in [("editor", &s.editor_font, FontFamily::Monospace), ("ui", &s.ui_font, FontFamily::Proportional)] {
        if family.is_empty() {
            continue;
        }
        let Some((path, index, variable)) = font_file(family) else { continue };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        if variable {
            data.tweak.coords = VariationCoords::new([("wght", 400.0)]);
        }
        defs.font_data.insert(key.into(), data.into());
        if target == FontFamily::Proportional {
            // titles follow the chosen font too
            defs.families.entry(title.clone()).or_default().insert(0, key.into());
        }
        defs.families.entry(target).or_default().insert(0, key.into());
    }
    for data in defs.font_data.values_mut() {
        let tweak = tweak_for(s, data.tweak.clone());
        std::sync::Arc::make_mut(data).tweak = tweak;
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
