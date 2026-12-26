//! Authors' pictures, by email. They live in egui's own data, so whatever
//! paints an author finds them without being handed the connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, ColorImage, Id, TextureHandle, TextureOptions};
use image::RgbaImage;

/// A square picture, decoded.
pub type Picture = Arc<RgbaImage>;

/// Wide enough for the largest place it's shown at, on a 2x screen.
const SIDE: u32 = 128;

#[derive(Default)]
struct Faces {
    pictures: HashMap<String, Picture>,
    /// scaled to the pixels they cover: the GPU alone makes small ones jagged
    textures: HashMap<(String, u32), TextureHandle>,
}

fn faces(ctx: &egui::Context) -> Arc<Mutex<Faces>> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Faces>>>(Id::unique("author-faces")).clone())
}

pub fn add(ctx: &egui::Context, email: String, picture: Picture) {
    let faces = faces(ctx);
    let mut f = faces.lock().unwrap();
    f.textures.retain(|(e, _), _| *e != email);
    f.pictures.insert(email, picture);
}

pub fn clear(ctx: &egui::Context) {
    *faces(ctx).lock().unwrap() = Faces::default();
}

/// The picture of who has this email, for a disc of `radius` points.
pub fn texture(ctx: &egui::Context, email: &str, radius: f32) -> Option<egui::TextureId> {
    let faces = faces(ctx);
    let mut f = faces.lock().unwrap();
    if f.pictures.is_empty() {
        return None;
    }
    let side = ((radius * 2.0 * ctx.pixels_per_point()).round() as u32).clamp(1, SIDE);
    let key = (email.to_lowercase(), side);
    if let Some(t) = f.textures.get(&key) {
        return Some(t.id());
    }
    let small = image::imageops::resize(&**f.pictures.get(&key.0)?, side, side, image::imageops::FilterType::Triangle);
    let image = ColorImage::from_rgba_unmultiplied([side as usize; 2], &small);
    let t = ctx.load_texture("author", image, TextureOptions::LINEAR);
    let id = t.id();
    f.textures.insert(key, t);
    Some(id)
}

/// Reads a PNG, JPEG, GIF or WebP; None if it's none of them or unreasonable.
pub fn decode(data: &[u8]) -> Option<Picture> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    Some(Arc::new(img.resize_to_fill(SIDE, SIDE, image::imageops::FilterType::Triangle).into_rgba8()))
}
