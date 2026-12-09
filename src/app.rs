//! The window: stashes on the left, the commit graph in the middle, the
//! selected commit's files (and later its tree-diff view) on the right.

use eframe::egui::{self, Color32, Pos2, Sense, Stroke, Vec2};
use git2::Oid;

use crate::graph;
use crate::repo::{ChangedFile, Commit, Repo, Stash};

const ROW_H: f32 = 22.0;
const LANE_W: f32 = 14.0;
const HISTORY_LIMIT: usize = 5000;

const LANE_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x4e, 0x9a, 0xf0),
    Color32::from_rgb(0xe0, 0x8a, 0x3c),
    Color32::from_rgb(0x5c, 0xb8, 0x6a),
    Color32::from_rgb(0xc0, 0x6c, 0xd8),
    Color32::from_rgb(0xd8, 0x5a, 0x5a),
    Color32::from_rgb(0x3c, 0xb8, 0xb0),
];

pub struct App {
    repo: Repo,
    commits: Vec<Commit>,
    rows: Vec<graph::Row>,
    stashes: Vec<Stash>,
    selected: Option<Oid>,
    files: Vec<ChangedFile>,
    error: Option<String>,
}

impl App {
    pub fn new(repo: Repo) -> Self {
        let mut app = Self { repo, commits: Vec::new(), rows: Vec::new(), stashes: Vec::new(), selected: None, files: Vec::new(), error: None };
        app.reload();
        app
    }

    fn reload(&mut self) {
        let result = (|| -> anyhow::Result<()> {
            self.commits = self.repo.commits(HISTORY_LIMIT)?;
            let input: Vec<_> = self.commits.iter().map(|c| (c.id, c.parents.clone())).collect();
            self.rows = graph::layout(&input);
            self.stashes = self.repo.stashes()?;
            Ok(())
        })();
        self.error = result.err().map(|e| e.to_string());
    }

    fn select(&mut self, id: Oid) {
        self.selected = Some(id);
        match self.repo.changed_files(id) {
            Ok(files) => self.files = files,
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if ui.ctx().input(|i| i.key_pressed(egui::Key::R)) {
            self.reload();
        }

        egui::Panel::left("stashes").default_size(220.0).show(ui, |ui| {
            ui.heading("Stashes");
            ui.separator();
            if self.stashes.is_empty() {
                ui.weak("No stashes");
            }
            let mut clicked = None;
            for s in &self.stashes {
                let label = format!("stash@{{{}}}  {}", s.index, s.message);
                if ui.selectable_label(self.selected == Some(s.id), label).clicked() {
                    clicked = Some(s.id);
                }
            }
            if let Some(id) = clicked {
                self.select(id);
            }
        });

        egui::Panel::right("details").default_size(460.0).show(ui, |ui| {
            ui.heading("Changes");
            ui.separator();
            if let Some(e) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            if self.selected.is_none() {
                ui.weak("Select a commit or a stash");
                return;
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for f in &self.files {
                    ui.monospace(format!("{}  {}", f.status, f.path));
                }
                ui.separator();
                ui.weak("tree-diff side-by-side view: next step");
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let width = self.rows.iter().map(|r| r.width).max().unwrap_or(1) as f32 * LANE_W + 8.0;
            let mut clicked = None;
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW_H, self.commits.len(), |ui, range| {
                for i in range {
                    let (c, row) = (&self.commits[i], &self.rows[i]);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                    let painter = ui.painter_at(rect);
                    if self.selected == Some(c.id) {
                        painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill);
                    } else if resp.hovered() {
                        painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let x = |lane: usize| rect.left() + 8.0 + lane as f32 * LANE_W;
                    let (top, mid, bottom) = (rect.top(), rect.center().y, rect.bottom());
                    let color = |lane: usize| LANE_COLORS[lane % LANE_COLORS.len()];
                    for &(a, b) in &row.edges_in {
                        painter.line_segment([Pos2::new(x(a), top), Pos2::new(x(b), mid)], Stroke::new(1.5, color(a)));
                    }
                    for &(a, b) in &row.edges_out {
                        painter.line_segment([Pos2::new(x(a), mid), Pos2::new(x(b), bottom)], Stroke::new(1.5, color(b)));
                    }
                    painter.circle_filled(Pos2::new(x(row.lane), mid), 4.0, color(row.lane));

                    let text_x = rect.left() + width;
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let fg = ui.visuals().text_color();
                    let weak = ui.visuals().weak_text_color();
                    let id = c.id.to_string();
                    painter.text(Pos2::new(text_x, mid), egui::Align2::LEFT_CENTER, &id[..8], egui::TextStyle::Monospace.resolve(ui.style()), weak);
                    painter.text(Pos2::new(text_x + 80.0, mid), egui::Align2::LEFT_CENTER, &c.summary, font.clone(), fg);
                    painter.text(Pos2::new(rect.right() - 8.0, mid), egui::Align2::RIGHT_CENTER, &c.author, font, weak);
                    if resp.clicked() {
                        clicked = Some(c.id);
                    }
                }
            });
            if let Some(id) = clicked {
                self.select(id);
            }
        });
    }
}
