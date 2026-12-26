//! Scripted screenshots for development: open a commit and file, feed Vim
//! keys, save the window as a PPM image and quit.
//!
//! GRAPHITE_SHOT=out.ppm [GRAPHITE_SHOW=<page>] [GRAPHITE_COMMIT=<rev>|local] [GRAPHITE_FILE=<path>] [GRAPHITE_KEYS=']c<C-d>']
//! [GRAPHITE_MOVED=1: open the popup of the file's first cross-file move]

use eframe::egui::{self, ViewportCommand};

use crate::diff::view::DiffView;

pub struct Shot {
    pub commit: Option<String>,
    pub file: Option<String>,
    keys: Option<String>,
    moved: bool,
    out: String,
    frames: u32,
    started: Option<std::time::Instant>,
    requested: bool,
}

impl Shot {
    pub fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Some(Self {
            out: var("GRAPHITE_SHOT")?,
            commit: var("GRAPHITE_COMMIT"),
            file: var("GRAPHITE_FILE"),
            keys: var("GRAPHITE_KEYS"),
            moved: var("GRAPHITE_MOVED").is_some(),
            frames: 0,
            started: None,
            requested: false,
        })
    }

    pub fn frame(&mut self, ctx: &egui::Context, diff: Option<&mut DiffView>, busy: bool) {
        ctx.request_repaint();
        self.frames += 1;
        match diff {
            Some(diff) => {
                if let Some(keys) = self.keys.take() {
                    diff.queue_keys(&keys);
                }
                if self.moved && diff.open_first_move() {
                    self.moved = false;
                }
            }
            // keys wait for the diff view; without keys, shoot anyway
            None if self.keys.is_some() || self.moved => return,
            None => {}
        }
        if busy {
            return;
        }
        // let focus, layout and any re-analysis settle
        let started = *self.started.get_or_insert_with(std::time::Instant::now);
        if self.frames < 5 || started.elapsed() < std::time::Duration::from_millis(1200) || self.requested {
            return;
        }
        self.requested = true;
        let (out, ctx2) = (self.out.clone(), ctx.clone());
        ctx.request_screenshot(move |img| {
            let mut data = format!("P6\n{} {}\n255\n", img.width(), img.height()).into_bytes();
            for p in img.pixels() {
                data.extend_from_slice(&[p.r(), p.g(), p.b()]);
            }
            if let Err(e) = std::fs::write(&out, data) {
                eprintln!("writing {out}: {e}");
            }
            ctx2.send_viewport_cmd(ViewportCommand::Close);
        });
    }
}
