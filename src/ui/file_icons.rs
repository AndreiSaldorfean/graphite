//! File type icons: VS Code's Seti icon theme (font and mapping from the
//! VS Code repository; MIT, see assets/seti/LICENSE.txt).
//!
//! assets/seti/icons.json is generated from the theme's JSON: file names and
//! extensions (language ids folded into extensions) to [codepoint, dark
//! colour, light colour].

use std::collections::HashMap;
use std::sync::OnceLock;

use eframe::egui::{Color32, FontFamily, FontId};
use serde::Deserialize;

/// The font's family name in egui.
pub const FAMILY: &str = "seti";
pub const FONT: &[u8] = include_bytes!("../../assets/seti/seti.ttf");

type Entry = (u32, String, String);

#[derive(Deserialize)]
struct Table {
    default: Entry,
    ext: HashMap<String, Entry>,
    names: HashMap<String, Entry>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| serde_json::from_str(include_str!("../../assets/seti/icons.json")).expect("the embedded icon table is valid"))
}

pub struct FileIcon {
    pub glyph: char,
    /// None: the text colour
    pub color: Option<Color32>,
}

/// The icon VS Code shows for `path`: by file name, else by the longest
/// matching extension (`d.ts` before `ts`), else the generic file icon.
pub fn for_path(path: &str, dark: bool) -> FileIcon {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let t = table();
    let entry = t.names.get(&name).or_else(|| name.match_indices('.').find_map(|(i, _)| t.ext.get(&name[i + 1..]))).unwrap_or(&t.default);
    let (code, dark_color, light_color) = entry;
    FileIcon { glyph: char::from_u32(*code).unwrap_or('?'), color: parse_hex(if dark { dark_color } else { light_color }) }
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY.into()))
}

fn parse_hex(s: &str) -> Option<Color32> {
    let v = u32::from_str_radix(s.strip_prefix('#')?, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[cfg(test)]
mod tests {
    use super::for_path;

    #[test]
    fn lookups() {
        let rs = for_path("src/main.rs", true).glyph;
        assert_ne!(rs, for_path("a.py", true).glyph);
        assert_eq!(for_path("Makefile", true).glyph, for_path("x/makefile", true).glyph);
        // the longest extension wins, then shorter ones
        assert_eq!(for_path("a.test.rs", true).glyph, rs);
        assert_eq!(for_path(".gitignore", true).glyph, for_path("x.gitignore", true).glyph);
        // unknown: the generic file icon
        assert_eq!(for_path("weird.zzz", true).glyph, for_path("other.qqq", true).glyph);
    }
}
