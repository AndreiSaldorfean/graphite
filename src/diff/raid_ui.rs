//! Shared RAID toolbar, refactoring list and source-linked internal diff.
use super::{
    analysis::Views,
    raid::{Change, Jump},
    view::Palette,
};
use crate::review::overview::Location;
use eframe::egui::{self, Align2, FontId, RichText, Sense, Ui, vec2};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Panel {
    pub plain: bool,
    open: bool,
    selected: Option<usize>,
    query: String,
    edits_only: bool,
    preview: Option<Preview>,
}

impl Panel {
    pub fn select(&mut self, id: usize) {
        self.open = true;
        self.selected = Some(id);
        self.preview = None;
    }

    /// The panel is owned by a single snapshot. Discard its navigation and
    /// cached lines whenever the diff is refreshed, even at the same path.
    pub fn reset(&mut self) {
        *self = Self {
            plain: self.plain,
            ..Default::default()
        };
    }

    pub fn show(&mut self, ui: &mut Ui, views: &Views, file: Option<usize>, current: bool) -> Option<Jump> {
        let index = &views.raid;
        if !current {
            self.reset();
        }
        let n = index.changes.len();
        let here = file
            .and_then(|i| index.markers.get(i))
            .and_then(|sides| sides.iter().find_map(|s| s.first_key_value().map(|(_, id)| *id)));
        ui.horizontal(|ui| {
            ui.add_space(6.);
            ui.selectable_value(&mut self.plain, false, "RAID")
                .on_hover_text("Refactoring-aware diff · R opens a paired comparison");
            if file.is_some()
                && ui
                    .selectable_value(&mut self.plain, true, "Plain")
                    .on_hover_text("Original Git lines without refactoring markers")
                    .clicked()
            {
                self.open = false;
            }
            if self.plain {
                return;
            }
            ui.separator();
            if !current {
                ui.weak("Updating refactorings…");
                return;
            }
            if ui
                .add_enabled(n > 0, egui::Button::new(format!("Refactorings ({n})")))
                .on_hover_text("List operations across all files in this diff")
                .clicked()
            {
                self.open = true;
                self.selected = None;
                self.query.clear();
            }
            if index.skipped > 0 {
                ui.small(format!("{} skipped", index.skipped)).on_hover_text(
                    "Some snapshots exceeded the scan limits or could not be parsed. Git lines remain visible.",
                );
            }
            if let Some(id) = here
                && ui
                    .add(egui::Button::new(&index.changes[id].title).truncate().frame(false))
                    .on_hover_text("Inspect the first operation in this file")
                    .clicked()
            {
                self.select(id);
            }
        });
        if !self.open || self.plain || n == 0 {
            return None;
        }
        let mut open = true;
        let mut jump = None;
        egui::Window::new("RAID · Refactorings")
            .id(ui.scope_id().with("raid-inspector"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(vec2(940., 500.))
            .show(ui.ctx(), |ui| {
                if let Some(id) = self.selected.filter(|&i| i < n) {
                    ui.horizontal(|ui| {
                        if ui.button("All refactorings").clicked() {
                            self.selected = None;
                        }
                        if ui.add_enabled(id > 0, egui::Button::new("Previous")).clicked() {
                            self.select(id - 1);
                        }
                        ui.label(format!("{} / {n}", id + 1));
                        if ui.add_enabled(id + 1 < n, egui::Button::new("Next")).clicked() {
                            self.select(id + 1);
                        }
                        ui.checkbox(&mut self.edits_only, "Edits only")
                            .on_hover_text("Hide identical lines in this comparison");
                    });
                    if self.selected != Some(id) {
                        return;
                    }
                    let c = &index.changes[id];
                    ui.strong(&c.title);
                    ui.small(format!("{} → {}", views.old_label, views.new_label));
                    if c.mechanical {
                        ui.small("Check bindings and callers. Matching text can behave differently in a new scope.");
                    }
                    ui.columns(2, |cols| {
                        for (col, site) in cols.iter_mut().zip(&c.pair) {
                            if col.link(site.label()).on_hover_text("Go to source").clicked() {
                                jump = index.jump(views, site);
                            }
                        }
                    });
                    let preview = self.preview.get_or_insert_with(|| Preview::new(views, c));
                    ui.push_id((id, self.edits_only), |ui| {
                        let height = if c.companion.is_some() {
                            (ui.available_height() * 0.55).max(85.)
                        } else {
                            ui.available_height().max(85.)
                        };
                        preview.paint(ui, self.edits_only, height, &mut jump, views, c);
                        if let Some(site) = &c.companion {
                            ui.separator();
                            let label = if site.side == 1 {
                                "Extracted definition"
                            } else {
                                "Inlined definition"
                            };
                            if ui.link(format!("{label} · {}", site.label())).clicked() {
                                jump = index.jump(views, site);
                            }
                            let f = &views.files[index.files[site.side][&site.path]];
                            let lines = [&f.old_lines, &f.new_lines][site.side];
                            egui::ScrollArea::both()
                                .id_salt("third-site")
                                .auto_shrink([false, false])
                                .show_rows(ui, 18., site.end - site.start, |ui, r| {
                                    for i in r {
                                        let line = i + site.start;
                                        if let Some(segs) = lines.get(line) {
                                            let text = segs.iter().map(|s| s.0.as_str()).collect::<String>();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("{:>5}  {text}", line + 1)).monospace(),
                                                )
                                                .extend(),
                                            );
                                        }
                                    }
                                });
                        }
                    });
                } else {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Filter by name, operation or path")
                            .desired_width(f32::INFINITY),
                    );
                    let q = self.query.to_lowercase();
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        let mut visible = 0;
                        for (i, c) in index.changes.iter().enumerate() {
                            if !q.is_empty()
                                && !c.title.to_lowercase().contains(&q)
                                && !c.sites().any(|s| s.path.to_lowercase().contains(&q))
                            {
                                continue;
                            }
                            visible += 1;
                            let paths = c.sites().map(Location::label).collect::<Vec<_>>().join("   →   ");
                            if ui
                                .add(
                                    egui::Button::new(format!("{}\n{paths}", c.title))
                                        .truncate()
                                        .min_size(vec2(ui.available_width(), 42.)),
                                )
                                .clicked()
                            {
                                self.select(i);
                            }
                        }
                        if visible == 0 {
                            ui.label("No matching refactorings");
                        }
                    });
                }
            });
        self.open = open && jump.is_none();
        if !self.open {
            self.preview = None;
        }
        jump
    }
}

struct Row {
    lines: [Option<usize>; 2],
    changed: bool,
    words: std::cell::OnceCell<[Vec<super::model::Seg>; 2]>,
}
struct Preview {
    text: [Vec<String>; 2],
    rows: Vec<Row>,
    edited: Vec<usize>,
    width: usize,
    limited: bool,
}

impl Preview {
    fn new(v: &Views, c: &Change) -> Self {
        let mut limited = false;
        let text = c.pair.each_ref().map(|s| {
            let f = &v.files[v.raid.files[s.side][&s.path]];
            let lines = [&f.old_lines, &f.new_lines][s.side];
            let mut out = Vec::new();
            let mut bytes = 0;
            for i in s.start..s.end {
                let Some(line) = lines.get(i) else {
                    limited = true;
                    break;
                };
                bytes += line.iter().map(|s| s.0.len()).sum::<usize>();
                if bytes > 2 * 1024 * 1024 || out.len() >= 20000 {
                    limited = true;
                    break;
                }
                let mut value = line.iter().map(|s| s.0.as_str()).collect::<String>();
                if f.cr[s.side].get(i) == Some(&true) {
                    value.push('\r');
                }
                if i + 1 < lines.len() || !f.no_lf[s.side] {
                    value.push('\n');
                }
                out.push(value);
            }
            out
        });
        let width = text
            .iter()
            .flatten()
            .map(|s| super::view::display_col(s, s.len().min(2048)))
            .max()
            .unwrap_or(0);
        let mut rows = Vec::new();
        let mut edited = Vec::new();
        let ops = similar::capture_diff_slices_deadline(
            similar::Algorithm::Myers,
            &text[0],
            &text[1],
            Some(Instant::now() + Duration::from_millis(25)),
        );
        for op in ops {
            let (tag, a, b) = op.as_tag_tuple();
            for i in 0..a.len().max(b.len()) {
                let changed = tag != similar::DiffTag::Equal;
                if changed {
                    edited.push(rows.len());
                }
                rows.push(Row {
                    lines: [
                        (i < a.len()).then_some(a.start + i),
                        (i < b.len()).then_some(b.start + i),
                    ],
                    changed,
                    words: Default::default(),
                });
            }
        }
        Self {
            text,
            rows,
            edited,
            width,
            limited,
        }
    }

    fn words(&self, row: &Row) -> [Vec<super::model::Seg>; 2] {
        let text = [0, 1].map(|s| {
            let Some(i) = row.lines[s] else { return String::new() };
            let original = &self.text[s][i];
            let mut shown = original.trim_end_matches('\n').replace('\r', "␍");
            if !original.ends_with('\n') {
                shown.push_str("  [no LF]");
            }
            if shown.len() > 2048 {
                shown = shown.chars().take(2000).collect();
                shown.push('…');
            }
            shown
        });
        let (a, b) = if row.changed && row.lines.iter().all(Option::is_some) && text.iter().all(|l| l.len() < 1024) {
            super::moved::word_ops_exact(&text[0], &text[1])
        } else {
            Default::default()
        };
        let render = |line: String, ranges: Vec<super::moved::WordRange>| {
            let original = vec![(line, "eq", "")];
            if ranges.is_empty() {
                original
            } else {
                super::moved::tag_words(&original, &ranges)
            }
        };
        let [left, right] = text;
        [render(left, a), render(right, b)]
    }

    fn paint(&self, ui: &mut Ui, only: bool, height: f32, jump: &mut Option<Jump>, v: &Views, c: &Change) {
        if self.limited {
            ui.small("Large comparison truncated. Open the source for full lines.");
        }
        let n = if only { self.edited.len() } else { self.rows.len() };
        if n == 0 {
            ui.label(if only && !self.rows.is_empty() {
                "No differing lines in this preview."
            } else {
                "No text to compare."
            });
            return;
        }
        let pal = Palette::new(ui.visuals().dark_mode);
        let font = FontId::monospace(13.);
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
        let pane = (ui.available_width() / 2. - 10.).max(100.);
        // Synchronized vertical scrolling. Horizontal scrolling is local to
        // each column so a long line never pushes the other version off screen.
        let rh = 21.;
        ui.spacing_mut().item_spacing.y = 0.;
        egui::ScrollArea::vertical()
            .id_salt("paired")
            .auto_shrink([false, false])
            .max_height(height)
            .show_rows(ui, rh, n, |ui, range| {
                ui.horizontal_top(|ui| {
                    for side in 0..2 {
                        ui.allocate_ui_with_layout(
                            vec2(pane, range.len() as f32 * rh),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                egui::ScrollArea::horizontal()
                                    .id_salt(side)
                                    .max_width(pane)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        let width = pane.max((self.width + 12) as f32 * cw);
                                        for i in range.clone() {
                                            let row = &self.rows[if only { self.edited[i] } else { i }];
                                            let (r, resp) = ui.allocate_exact_size(vec2(width, rh), Sense::click());
                                            let Some(line) = row.lines[side] else {
                                                ui.painter().rect_filled(r, 0, pal.filler);
                                                continue;
                                            };
                                            let loc = &c.pair[side];
                                            let number = line + loc.start;
                                            let color = if row.changed {
                                                [pal.del_line, pal.ins_line][side]
                                            } else {
                                                pal.bg
                                            };
                                            let p = ui.painter().with_clip_rect(r);
                                            p.rect_filled(r, 0, color);
                                            p.text(
                                                r.left_center() + vec2(4., 0.),
                                                Align2::LEFT_CENTER,
                                                format!("{:>5}", number + 1),
                                                font.clone(),
                                                pal.line_no,
                                            );
                                            let segs = &row.words.get_or_init(|| self.words(row))[side];
                                            let job = super::view::seg_job(segs, &font, rh, &pal, false);
                                            let galley = p.layout_job(job);
                                            p.galley(r.min + vec2(8. * cw, 0.), galley, pal.fg);
                                            if resp.on_hover_text("Go to source").clicked() {
                                                *jump = v.raid.jump(v, loc).map(|j| Jump { line: number, ..j });
                                            }
                                        }
                                    });
                            },
                        );
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;
    #[test]
    fn raid_keeps_inner_edits_aligned_and_marks_their_words() {
        let a = "fn before(x:i32)->i32 {\n    let scaled = x * 10;\n    scaled + 1\n}\n";
        let b = "fn after(x:i32)->i32 {\n    let scaled = x * 10;\n    scaled + 2\n}\n";
        let v = views_of(&[("a.rs", a)], &[("a.rs", b)]);
        let op = v
            .raid
            .changes
            .iter()
            .find(|c| c.title.contains("before") && c.title.contains("after"))
            .unwrap();
        let preview = Preview::new(&v, op);
        assert_eq!(preview.edited, [0, 2]);
        let words = preview.words(&preview.rows[2]);
        assert!(words[0].iter().any(|s| s.0 == "1" && s.1 != "eq"));
        assert!(words[1].iter().any(|s| s.0 == "2" && s.1 != "eq"));
        assert!(!v.raid.mechanical(0, 0, 2));
    }

    #[test]
    fn raid_jumps_use_the_display_path_of_a_file_rename() {
        let text = "first line\nsecond line\nthird line\n";
        let v = views_of(&[("before.txt", text)], &[("after.txt", text)]);
        let c = &v.raid.changes[0];
        let jump = v.raid.jump(&v, &c.pair[0]).unwrap();
        assert_eq!((jump.path.as_str(), jump.side), ("after.txt", 0));
        assert!(Preview::new(&v, c).edited.is_empty());
    }
}
