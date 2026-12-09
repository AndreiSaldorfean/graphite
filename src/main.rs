//! graphite: a read-only git viewer — commit graph, stashes, tree-diff
//! powered side-by-side diffs and (later) a merge resolver.

mod app;
mod graph;
mod repo;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let repo = repo::Repo::open(&path).with_context(|| format!("opening a git repository at {path}"))?;
    let title = format!("graphite — {}", repo.name());

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(&title)
            .with_app_id("graphite")
            .with_icon(std::sync::Arc::new(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).expect("the embedded icon is a valid PNG"),
            ))
            .with_inner_size([1400.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native(&title, options, Box::new(|_cc| Ok(Box::new(app::App::new(repo)))))
        .map_err(|e| anyhow::anyhow!("{e}"))
}
