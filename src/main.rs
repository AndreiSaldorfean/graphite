//! graphite: a git viewer — commit graph, stashes, local changes with
//! staging, side-by-side diffs from git (moves from --color-moved) editable with Vim keys,
//! and (later) a merge resolver.

mod app;
mod blame;
mod buffer;
mod devshot;
mod diff;
mod forge;
mod graph;
mod merge;
mod moves;
mod repo;
mod repos;
mod review;
mod search;
mod settings;
mod syntax;
mod trail;
mod ui;
mod vim;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    // a folder that isn't a repository but holds some: browse them, starting
    // with the first one (`graphite ~/Projects`, `graphite suite/build`)
    let dir = std::path::Path::new(&path);
    let found = if dir.is_dir() && !dir.join(".git").exists() { repos::scan(dir) } else { None };
    let (open_at, browse) = match found.as_ref().and_then(repos::first_repo) {
        Some(first) => (first.to_string_lossy().into_owned(), Some(dir.to_path_buf())),
        None => (path.clone(), None),
    };
    let repo = repo::Repo::open(&open_at).with_context(|| format!("opening a git repository at {open_at}"))?;
    let title = format!("graphite — {}", repo.name());

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(&title)
            .with_app_id("graphite")
            .with_icon(std::sync::Arc::new(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).expect("the embedded icon is a valid PNG"),
            ))
            .with_inner_size([1400.0, 900.0])
            // the whole screen (screenshots keep their fixed size)
            .with_maximized(std::env::var_os("GRAPHITE_SHOT").is_none()),
        ..Default::default()
    };
    eframe::run_native(&title, options, Box::new(|_cc| Ok(Box::new(app::App::new(repo, browse)))))
        .map_err(|e| anyhow::anyhow!("{e}"))
}
