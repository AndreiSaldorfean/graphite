//! The window and its pages. The bar on top names the pages; each page puts
//! everything its task needs on one screen, always in the same places: what
//! to pick from on the left, what was picked on the right.

use eframe::egui::{self, Align, Align2, Color32, FontId, Id, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::layout::{GAP, Part, card, rule, split, strip};
use super::panes::empty;
use super::theme::{Colors, bold};
use super::widgets::{self, Icon, icon_button, paint_icon};
use crate::app::{FileSel, Page, State};
use crate::diff::analysis::Source;

/// The pages: icon, name, and what they are for.
pub const PAGES: [(Page, Icon, &str, &str); 7] = [
    (Page::Changes, Icon::Changes, "Changes", "Stage, discard and edit local changes; resolve conflicts"),
    (Page::History, Icon::Graph, "History", "The commit graph, and any commit's changes"),
    (Page::Review, Icon::Review, "Review", "Review this branch before it's merged"),
    (Page::Compare, Icon::Compare, "Compare", "Two branches, tags or commits against each other"),
    (Page::Stashes, Icon::Stash, "Stashes", "Stashed changes"),
    (Page::Search, Icon::Search, "Search", "Find when code or a message appeared in the history"),
    (Page::Settings, Icon::Settings, "Settings", "Theme, fonts, editor, AI review"),
];

const BAR_H: f32 = 52.0;
const STATUS_H: f32 = 26.0;

impl State {
    pub fn window_ui(&mut self, ui: &mut Ui) {
        let c = Colors::of(ui);
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, c.canvas);
        let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), BAR_H));
        let status = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - STATUS_H), full.max);
        self.bar(ui, bar);
        let mut body = Rect::from_min_max(Pos2::new(full.left() + GAP, bar.bottom()), Pos2::new(full.right() - GAP, status.top()));
        // beside the page, so stepping through them shows each one in it
        if self.repos_open {
            let [list, rest] = split(ui, &mut self.sizes, "repos", body, Part::Left, 250.0, 180.0..=600.0);
            card(ui, "repos", list, |ui| self.repos_ui(ui));
            body = rest;
        }
        // each page keeps its own scroll positions and focus
        let page = self.page;
        let mut on_page = ui.new_child(egui::UiBuilder::new().id_salt(("page", page)).max_rect(body));
        self.page_ui(&mut on_page, body);
        let mut below = ui.new_child(egui::UiBuilder::new().id_salt("status").max_rect(status));
        self.status_bar(&mut below);
    }

    // ------------------------------------------------------------ the bar

    /// The repository and its branch, the pages, refresh and settings.
    fn bar(&mut self, ui: &mut Ui, rect: Rect) {
        let c = Colors::of(ui);
        let y = rect.center().y;
        let p = ui.painter_at(rect);
        let logo = self.logo.get_or_insert_with(|| {
            let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon-256.png")).expect("the embedded icon is a valid PNG");
            let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
            ui.ctx().load_texture("logo", image, egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR })
        });
        let at = Rect::from_center_size(Pos2::new(rect.left() + 28.0, y), Vec2::splat(30.0));
        p.image(logo.id(), at, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);

        // the pages' names go before the bar runs out of room, the open one's last
        let font = FontId::proportional(13.0);
        let width = |ui: &Ui, text: &str, font: FontId| ui.painter().layout_no_wrap(text.to_string(), font, c.fg).size().x;
        let count = |page: Page| match page {
            Page::Changes => self.status.staged.len() + self.status.unstaged.len() + self.status.conflicted.len(),
            Page::Review => self.review.open_tasks(),
            Page::Stashes => self.stashes.len(),
            _ => 0,
        };
        let pill = |ui: &Ui, n: usize| if n > 0 { width(ui, &n.to_string(), FontId::proportional(11.0)).max(8.0) + 16.0 } else { 0.0 };
        let tab_w = |ui: &Ui, page: Page, name: &str, named: bool| 38.0 + if named { width(ui, name, bold(13.0)) + 6.0 } else { 0.0 } + pill(ui, count(page));
        let tabs = &PAGES[..PAGES.len() - 1];
        let all: f32 = tabs.iter().map(|&(page, _, name, _)| tab_w(ui, page, name, true) + 4.0).sum();
        let right = rect.right() - 12.0 - 2.0 * 36.0;

        // room for the switcher's background, painted once its size is known
        let behind = p.add(egui::Shape::Noop);
        let name = p.text(Pos2::new(at.right() + 10.0, y - 8.0), Align2::LEFT_CENTER, self.repo.name(), bold(13.5), c.fg);
        let room = (right - all - name.left() - 30.0).clamp(90.0, 260.0);
        let mut job = egui::text::LayoutJob::simple_singleline(self.branch.clone(), FontId::proportional(12.0), c.fg_dim);
        job.wrap = egui::text::TextWrapping { max_width: room - 16.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let branch = ui.fonts_mut(|f| f.layout_job(job));
        paint_icon(&p, Rect::from_center_size(Pos2::new(name.left() + 6.0, y + 9.0), Vec2::splat(13.0)), Icon::Branch, c.accent_fg);
        let branch_w = branch.size().x + 16.0;
        p.galley(Pos2::new(name.left() + 16.0, y + 9.0 - branch.size().y / 2.0), branch, c.fg_dim);
        // the name switches repositories
        let mut repos = false;
        let chevron = Rect::from_center_size(Pos2::new(name.right() + 11.0, y - 7.0), Vec2::splat(13.0));
        let end = chevron.right().max(name.left() + branch_w) + 6.0;
        let switcher = Rect::from_min_max(Pos2::new(name.left() - 6.0, y - 19.0), Pos2::new(end, y + 19.0));
        let resp = ui.interact(switcher, Id::unique("bar-repos"), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.repos_open, "Repositories"));
        if self.repos_open || resp.hovered() || resp.has_focus() {
            p.set(behind, egui::Shape::rect_filled(switcher, 8.0, if self.repos_open { c.raised } else { c.list_hover }));
        }
        paint_icon(&p, chevron, if self.repos_open { Icon::ChevronLeft } else { Icon::ChevronDown }, c.fg_dim);
        if resp.on_hover_text(format!("On {}\nSwitch repository (Ctrl+O)", self.branch)).clicked() {
            repos = true;
        }

        let mut x = end + 18.0;
        let named = x + all < right;
        let mut go = None;
        for (i, &(page, icon, name, tip)) in tabs.iter().enumerate() {
            let on = self.page == page;
            let n = count(page);
            let r = Rect::from_min_size(Pos2::new(x, y - 17.0), Vec2::new(tab_w(ui, page, name, named || on), 34.0));
            x = r.right() + 4.0;
            let resp = ui.interact(r, Id::unique(("page-tab", page)), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, name));
            if on {
                p.rect_filled(r, 8.0, c.raised);
                p.rect_stroke(r, 8.0, Stroke::new(1.0, c.border), StrokeKind::Inside);
            } else if resp.hovered() || resp.has_focus() {
                p.rect_filled(r, 8.0, c.list_hover);
            }
            let lit = on || resp.hovered();
            paint_icon(&p, Rect::from_center_size(Pos2::new(r.left() + 19.0, y), Vec2::splat(18.0)), icon, if on { c.accent_fg } else if lit { c.fg } else { c.fg_dim });
            if named || on {
                p.text(Pos2::new(r.left() + 34.0, y), Align2::LEFT_CENTER, name, if on { bold(13.0) } else { font.clone() }, if lit { c.fg } else { c.fg_dim });
            }
            if n > 0 {
                let color = match page {
                    Page::Changes if !self.status.conflicted.is_empty() => c.deleted,
                    Page::Changes | Page::Review => c.modified,
                    _ => c.fg_dim,
                };
                widgets::tinted_badge(&p, Pos2::new(r.right() - 7.0, y), &n.to_string(), color, &c);
            }
            if resp.on_hover_text(format!("{tip}\nCtrl+{}", i + 1)).clicked() {
                go = Some(page);
            }
        }

        let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 0.0))).layout(Layout::right_to_left(Align::Center)));
        let (page, icon, name, _) = PAGES[PAGES.len() - 1];
        let settings = icon_button(&mut tools, icon, &format!("{name}\nCtrl+{}", PAGES.len()));
        if self.page == page {
            p.rect_stroke(settings.rect, 6.0, Stroke::new(1.5, c.accent), StrokeKind::Inside);
        }
        if settings.clicked() {
            go = Some(page);
        }
        if icon_button(&mut tools, Icon::Refresh, "Refresh (F5)").clicked() {
            self.reload_all();
        }
        if let Some(page) = go {
            self.go(page);
        }
        if repos {
            self.toggle_repos();
        }
    }

    // ------------------------------------------------------------ pages

    fn page_ui(&mut self, ui: &mut Ui, rect: Rect) {
        match self.page {
            Page::Changes => self.changes_page(ui, rect),
            Page::History if self.commit.is_none() => card(ui, "graph", rect, |ui| self.graph_ui(ui, false)),
            Page::History => self.commit_page(ui, rect, "history", |s, ui| s.graph_ui(ui, true)),
            Page::Review => self.review_ui(ui, rect),
            Page::Compare => self.compare_page(ui, rect),
            Page::Stashes if self.stashes.is_empty() => {
                card(ui, "stashes", rect, |ui| empty(ui, Icon::Stash, "No stashes", "git stash puts local changes away for later. They show here, with everything they change."));
            }
            Page::Stashes => self.commit_page(ui, rect, "stashes", |s, ui| s.stashes_ui(ui)),
            Page::Search => self.search_page(ui, rect),
            Page::Settings => card(ui, "settings", rect, |ui| self.settings_ui(ui)),
        }
    }

    /// Local changes on the left; the picked file's diff, or the merge
    /// editor for a conflicted one, on the right.
    fn changes_page(&mut self, ui: &mut Ui, rect: Rect) {
        let nothing = self.status.staged.is_empty() && self.status.unstaged.is_empty() && self.status.conflicted.is_empty();
        if nothing && self.operation.is_none() && self.merge_path.is_none() && self.overrides().is_empty() {
            card(ui, "clean", rect, |ui| empty(ui, Icon::Changes, "Nothing to commit", "The working tree is clean. Edit some files, and what changed shows here as soon as you come back to this window."));
            return;
        }
        let [list, main] = split(ui, &mut self.sizes, "changes", rect, Part::Left, 320.0, 200.0..=700.0);
        card(ui, "changes-list", list, |ui| self.files_pane(ui));
        card(ui, "changes-main", main, |ui| {
            if self.merge_path.is_some() {
                self.merge_ui(ui);
            } else {
                self.file_view(ui);
            }
        });
    }

    /// Picking a commit from `list`: the list over the commit's files on the
    /// left, the commit and its diff on the right.
    pub fn commit_page(&mut self, ui: &mut Ui, rect: Rect, key: &str, list: impl FnOnce(&mut Self, &mut Ui)) {
        let [side, main] = split(ui, &mut self.sizes, key, rect, Part::Left, 380.0, 240.0..=800.0);
        let [top, bottom] = split(ui, &mut self.sizes, &format!("{key}-files"), side, Part::Top, 0.62, 120.0..=f32::INFINITY);
        card(ui, "commits", top, |ui| list(self, ui));
        card(ui, "files", bottom, |ui| self.files_pane(ui));
        card(ui, "commit", main, |ui| {
            self.commit_header(ui);
            self.file_view(ui);
        });
    }

    fn compare_page(&mut self, ui: &mut Ui, rect: Rect) {
        let c = Colors::of(ui);
        let [bar, body] = strip(rect, 52.0);
        let mut changed = false;
        card(ui, "compare-bar", bar, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_space(14.0);
                for (i, label) in ["Base", "Compare"].into_iter().enumerate() {
                    if i == 1 && icon_button(ui, Icon::Compare, "Swap the two sides").clicked() {
                        self.compare_inputs.swap(0, 1);
                        changed = true;
                    }
                    ui.label(RichText::new(label).color(c.fg_dim));
                    let current = self.compare_inputs[i].clone();
                    let shown = if current.is_empty() { "Pick a branch, tag or commit".to_string() } else { short(&current) };
                    egui::ComboBox::from_id_salt(("compare", i)).width(240.0).height(440.0).truncate().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).selected_text(shown).show_ui(ui, |ui| {
                        if let Some(Some(rev)) = self.rev_picker(ui, Some(&current), false) {
                            self.compare_inputs[i] = rev;
                            self.focus_query.clear();
                            changed = true;
                            ui.close();
                        }
                    });
                }
                ui.add_space(8.0);
                changed |= ui
                    .checkbox(&mut self.compare_since_base, "Since they diverged")
                    .on_hover_text("On: only what Compare changed since it branched off Base, like a pull request.\nOff: everything that differs between the two.")
                    .changed();
            });
        });
        if changed {
            self.compare_picked();
        }
        if self.compare.is_none() {
            card(ui, "compare-empty", body, |ui| empty(ui, Icon::Compare, "Compare two revisions", "Pick a base and what to compare with it above: branches, tags or commits."));
            return;
        }
        let [list, main] = split(ui, &mut self.sizes, "compare", body, Part::Left, 380.0, 240.0..=800.0);
        card(ui, "compare-list", list, |ui| self.files_pane(ui));
        card(ui, "compare-main", main, |ui| self.file_view(ui));
    }

    fn search_page(&mut self, ui: &mut Ui, rect: Rect) {
        let [bar, body] = strip(rect, 52.0);
        card(ui, "search-bar", bar, |ui| self.search_bar(ui));
        if self.search.is_none() {
            card(ui, "search-empty", body, |ui| empty(ui, Icon::Search, "Search the history", "Find the commits that added or removed matching lines, or whose message matches. Press Enter to search."));
            return;
        }
        let [list, main] = split(ui, &mut self.sizes, "search", body, Part::Left, 440.0, 260.0..=900.0);
        card(ui, "search-results", list, |ui| self.search_results(ui));
        card(ui, "search-main", main, |ui| {
            if self.commit.is_none() {
                super::panes::placeholder(ui, "Click a result to see it in its commit.");
                return;
            }
            // no file list here: the file bar steps through them
            if let Some(id) = self.commit {
                self.order = self.files.iter().map(|f| FileSel { source: Source::Commit(id), path: f.path.clone() }).collect();
            }
            self.commit_header(ui);
            self.file_view(ui);
        });
    }

    // ------------------------------------------------------------ what's picked

    /// The page's commit or stash: its message, who, when, and what to do
    /// with it.
    fn commit_header(&mut self, ui: &mut Ui) {
        let Some(id) = self.commit else { return };
        let c = Colors::of(ui);
        let stash = self.stashes.iter().find(|s| s.id == id).map(|s| (s.index, s.message.clone()));
        let info = self.repo.commit(id);
        let (author, time) = info.as_ref().map_or((String::new(), 0), |i| (i.author.clone(), i.time));
        let title = match (&stash, info) {
            (Some((_, message)), _) => message.clone(),
            (None, Some(i)) => i.summary,
            _ => String::new(),
        };
        let body = if stash.is_some() { String::new() } else { self.repo.body(id).trim().to_string() };
        const OPEN: &str = "commit-message";
        let (mut close, mut history, mut toggle) = (false, false, false);
        let open = self.collapsed.contains(OPEN);

        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 58.0), Sense::hover());
        widgets::avatar(ui.painter(), Pos2::new(rect.left() + 32.0, rect.center().y), 16.0, &author);
        let mut tools = ui.new_child(egui::UiBuilder::new().id_salt("commit-tools").max_rect(rect.shrink2(Vec2::new(12.0, 0.0))).layout(Layout::right_to_left(Align::Center)));
        if matches!(self.page, Page::History | Page::Review) {
            close = icon_button(&mut tools, Icon::Close, "Close, back to the whole list").clicked();
        }
        if self.page != Page::History && stash.is_none() {
            history = icon_button(&mut tools, Icon::External, "Show it in the History").clicked();
        }
        if icon_button(&mut tools, Icon::Copy, "Copy the commit hash").clicked() {
            ui.ctx().copy_text(id.to_string());
        }
        if self.page == Page::History && stash.is_none() && self.can_rewrite(id) && tools.add(egui::Button::new("Edit message")).on_hover_text("Change the commit's message (R)").clicked() {
            self.reword = Some((id, self.repo.full_message(id)));
        }
        if stash.is_some() && tools.add(egui::Button::new("Rename")).on_hover_text("Change the stash's message (F2, or double-click it in the list)").clicked() {
            self.start_stash_rename(ui.ctx(), id);
        }
        // the other pages have it over their files
        if self.page == Page::Search
            && let Some(n) = self.move_count().filter(|&n| n > 0)
        {
            let on = self.shows_map();
            let label = format!("{n} move{}", if n == 1 { "" } else { "s" });
            if tools.add(egui::Button::new(label).selected(on)).on_hover_text("The code this commit moves").clicked() {
                self.map_open = !on;
            }
        }
        if !body.is_empty() {
            let text = RichText::new(if open { "Hide message" } else { "Full message" }).small().color(c.fg_dim);
            toggle = tools.add(egui::Button::new(text).frame(false)).clicked();
        }
        let right = tools.min_rect().left() - 10.0;
        let left = rect.left() + 60.0;
        let mut job = egui::text::LayoutJob::simple_singleline(title.clone(), bold(14.5), c.fg);
        job.wrap = egui::text::TextWrapping { max_width: (right - left).max(20.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
        let g = ui.fonts_mut(|f| f.layout_job(job));
        let title_rect = Rect::from_min_size(Pos2::new(left, rect.center().y - 9.0 - g.size().y / 2.0), g.size());
        let cut = g.elided;
        ui.painter().galley(title_rect.min, g, c.fg);
        if cut {
            ui.interact(title_rect, Id::unique("commit-title"), Sense::hover()).on_hover_text(&title);
        }
        let what = stash.map_or_else(|| id.to_string()[..10].to_string(), |(i, _)| format!("stash@{{{i}}}"));
        let p = ui.painter().with_clip_rect(rect.with_max_x(right).intersect(ui.clip_rect()));
        p.text(Pos2::new(left, rect.center().y + 11.0), Align2::LEFT_CENTER, format!("{author}  ·  {}  ·  {what}", widgets::format_date(time)), FontId::proportional(12.0), c.fg_dim);

        if open && !body.is_empty() {
            egui::ScrollArea::vertical().id_salt("commit-body").max_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
                egui::Frame::NONE.inner_margin(egui::Margin { left: 60, right: 16, top: 0, bottom: 12 }).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(body).color(c.fg)).wrap().selectable(true));
                });
            });
        }
        rule(ui);
        if toggle && !self.collapsed.remove(OPEN) {
            self.collapsed.insert(OPEN.into());
        }
        if close {
            self.close_commit();
        } else if history {
            self.show_in_history(id);
        }
    }

    /// The open file: its name and the way to the next one, then its diff.
    /// Or the code moved in the whole commit or comparison.
    fn file_view(&mut self, ui: &mut Ui) {
        if self.shows_map() {
            self.file_map_ui(ui);
            return;
        }
        let c = Colors::of(ui);
        if let Some(sel) = self.file.clone() {
            let list = match sel.source {
                Source::Staged => &self.status.staged,
                Source::Unstaged => &self.status.unstaged,
                Source::Commit(id) => self.compare_open_commits.get(&id).filter(|_| self.page == Page::Compare).unwrap_or(&self.files),
                Source::Compare(..) => &self.files,
            };
            let status = list.iter().find(|f| f.path == sel.path).map(|f| f.status);
            let at = self.order.iter().position(|o| *o == sel);
            let unsaved = sel.source == Source::Unstaged && self.overrides().iter().any(|(p, _)| *p == sel.path);
            let bar = FileBar { path: &sel.path, status: status.unwrap_or(' '), unsaved, at, of: self.order.len() };
            let (mut stage, mut unstage, mut discard) = (false, false, false);
            let step = file_bar(ui, bar, |ui| {
                if status.is_none() {
                    return;
                }
                match sel.source {
                    Source::Unstaged => {
                        stage = ui.add(egui::Button::new(RichText::new("Stage file").color(Color32::WHITE)).fill(c.focus)).clicked();
                        discard = ui.button("Discard…").clicked();
                    }
                    Source::Staged => unstage = ui.button("Unstage file").clicked(),
                    _ => {}
                }
            });
            let paths = [sel.path.clone()];
            // either way the next file moves up into its place
            if stage {
                self.stage_and_advance(&paths, at);
            } else if unstage {
                self.unstage_files(&paths);
                self.pending_row = at;
            } else if discard {
                self.confirm_discard = Some(vec![sel]);
            } else if let Some(next) = step.and_then(|i| self.order.get(i)).cloned() {
                self.picked.clear();
                self.open(next);
            }
        }
        self.diff_ui(ui);
    }
}

/// A full hash cut short; names as they are.
fn short(rev: &str) -> String {
    if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) { rev[..10].to_string() } else { rev.to_string() }
}

/// A card's heading, with its buttons at the right (first one outermost).
pub fn pane_title(ui: &mut Ui, title: &str, tools: impl FnOnce(&mut Ui)) {
    let c = Colors::of(ui);
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 42.0), Layout::right_to_left(Align::Center), |ui| {
        ui.add_space(10.0);
        tools(ui);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(16.0);
            ui.label(RichText::new(title).font(bold(13.5)).color(c.fg));
        });
    });
}

/// The file on show, and where it is in its list.
pub struct FileBar<'a> {
    pub path: &'a str,
    pub status: char,
    pub unsaved: bool,
    pub at: Option<usize>,
    pub of: usize,
}

/// Draws the bar over a diff, with `tools` before the previous / next
/// buttons. Returns the row to go to.
pub fn file_bar(ui: &mut Ui, file: FileBar, tools: impl FnOnce(&mut Ui)) -> Option<usize> {
    let c = Colors::of(ui);
    let mut step = None;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
    let mut right = ui.new_child(egui::UiBuilder::new().id_salt("file-tools").max_rect(rect.shrink2(Vec2::new(12.0, 0.0))).layout(Layout::right_to_left(Align::Center)));
    if let Some(at) = file.at.filter(|_| file.of > 1) {
        right.add_enabled_ui(at + 1 < file.of, |ui| {
            if icon_button(ui, Icon::ChevronRight, "Next file").clicked() {
                step = Some(at + 1);
            }
        });
        right.label(RichText::new(format!("{} / {}", at + 1, file.of)).small().color(c.fg_dim));
        right.add_enabled_ui(at > 0, |ui| {
            if icon_button(ui, Icon::ChevronLeft, "Previous file").clicked() {
                step = Some(at - 1);
            }
        });
    }
    tools(&mut right);
    let end = right.min_rect().left() - 10.0;

    let p = ui.painter().with_clip_rect(rect.with_max_x(end).intersect(ui.clip_rect()));
    let y = rect.center().y;
    let icon = super::file_icons::for_path(file.path, c.dark);
    p.text(Pos2::new(rect.left() + 24.0, y), Align2::CENTER_CENTER, icon.glyph.to_string(), super::file_icons::font(22.0), icon.color.unwrap_or(c.fg));
    let (dir, name) = file.path.rsplit_once('/').map_or(("", file.path), |(d, n)| (d, n));
    let mut r = p.text(Pos2::new(rect.left() + 38.0, y), Align2::LEFT_CENTER, name, bold(13.0), c.fg);
    if file.unsaved {
        r = p.text(Pos2::new(r.right() + 8.0, y), Align2::LEFT_CENTER, "● unsaved", FontId::proportional(11.5), c.modified);
    }
    let word = match file.status {
        'A' => "added",
        '?' => "untracked",
        'D' => "deleted",
        'R' => "renamed",
        _ => "",
    };
    if !word.is_empty() {
        r = p.text(Pos2::new(r.right() + 8.0, y), Align2::LEFT_CENTER, word, FontId::proportional(11.5), c.status(file.status));
    }
    p.text(Pos2::new(r.right() + 8.0, y), Align2::LEFT_CENTER, dir, FontId::proportional(12.0), c.fg_dim);
    rule(ui);
    step
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn only_hashes_are_shortened() {
        assert_eq!(short("0123456789abcdef0123456789abcdef01234567"), "0123456789");
        assert_eq!(short("feature/a-branch-with-a-rather-long-name"), "feature/a-branch-with-a-rather-long-name");
    }
}
