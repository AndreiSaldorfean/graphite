//! The Overview tab: the functions a branch changes, who uses each, and what
//! recorded test runs showed. Where their code came from is Code movement's
//! business, and every other change is in Diff.
mod graph;
use super::{Analysis, Colors, Op, Part, State, bold, card, pane_title, placeholder, split};
use crate::diff::analysis::Views;
use crate::diff::map::Kind;
use crate::review::{
    behavior,
    overview::{Item, Job, Location, Overview},
};
use crate::diff::view::{DiffKind, DiffView};
use crate::ui::pages::{FileBar, file_bar, segment};
use crate::ui::{file_icons, layout::rule, widgets};
use eframe::egui::{self, Align2, FontId, Pos2, RichText, Sense, Ui, Vec2};

/// Where an item is on its newest side.
fn place(d: &Overview, id: usize) -> &crate::review::overview::graph::Node {
    let roots = &d.graph.roots[id];
    let node = roots.iter().find(|&&n| d.graph.nodes[n].site.side == 1).unwrap_or(&roots[0]);
    &d.graph.nodes[*node]
}

/// How many places use an item's function (or value).
fn uses(d: &Overview, id: usize) -> usize {
    let node = place(d, id);
    let mut from: Vec<usize> = node.dependents.iter().map(|l| l.to).collect();
    from.sort_unstable();
    from.dedup();
    from.len()
}

/// A test, or a helper beside the tests.
fn is_test(d: &Overview, id: usize) -> bool {
    d.items[id].test || place(d, id).name.split("::").any(|m| m == "tests" || m == "test")
}

/// The word at the right of an item's row.
fn tag(item: &Item) -> &'static str {
    match item.kind {
        _ if item.test => "test",
        "New definition" => "new",
        "Removed definition" => "removed",
        "Signature changed" => "signature",
        "Shared value" => "value",
        _ if item.movement.is_some() => "moved, edited",
        _ if item.refactored => "refactored",
        _ => "edited",
    }
}

pub(super) fn show(state: &mut State, ui: &mut Ui, rect: egui::Rect, c: &Colors, ops: &mut Vec<Op>) {
    let (Some(base), Some(head), Some(source)) = (state.review.base, state.review.head, state.review.source()) else {
        return;
    };
    let ctx = ui.ctx().clone();
    let views = match state.analyses.get(source, move || ctx.request_repaint()) {
        Analysis::Ready(v) => v.clone(),
        Analysis::Running => return card(ui, "overview-wait", rect, |ui| placeholder(ui, "Preparing the diff…")),
        Analysis::Failed(e) => return card(ui, "overview-error", rect, |ui| placeholder(ui, e)),
    };
    let ids = [base, head];
    let dir = state.repo.git_dir();
    let workspace = &mut state.review.overview;
    let ctx = ui.ctx().clone();
    let start = |wide| Job::start(dir, ids, views.clone(), wide, move || ctx.request_repaint());
    if matches!(workspace.job, Job::Idle) {
        workspace.job = start(false);
        return;
    }
    workspace.job.poll();
    let data = match &workspace.job {
        Job::Ready(d) => d,
        Job::Failed(e) => return card(ui, "overview-error", rect, |ui| placeholder(ui, e)),
        _ => return card(ui, "overview-wait", rect, |ui| placeholder(ui, "Finding who uses the changed functions…")),
    };
    // a function that only moved or got another name does what it did
    let listed: Vec<usize> = (0..data.items.len()).filter(|&id| !data.items[id].mechanical && !data.graph.roots[id].is_empty()).collect();
    let [left, right] = split(ui, &mut state.sizes, "overview", rect, Part::Left, 320., 200.0..=660.0);
    card(ui, "overview-list", left, |ui| {
        let q = workspace.query.trim().to_lowercase();
        let visible: Vec<usize> = listed
            .iter()
            .copied()
            .filter(|&id| {
                let n = place(data, id);
                q.is_empty() || n.name.to_lowercase().contains(&q) || n.site.path.to_lowercase().contains(&q) || tag(&data.items[id]).contains(&q)
            })
            .collect();
        if !workspace.selected.is_some_and(|id| visible.contains(&id)) {
            // the one most others use says the most
            workspace.selected = visible.iter().copied().max_by_key(|&id| (!is_test(data, id), uses(data, id), std::cmp::Reverse(id)));
        }
        pane_title(ui, "Changed functions", |ui| {
            ui.label(RichText::new(visible.len().to_string()).small().color(c.fg_dim));
        });
        egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 8 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.;
            ui.add(egui::TextEdit::singleline(&mut workspace.query).hint_text("Filter by name or file").desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Group by").small().color(c.fg_dim));
                segment(ui, &mut workspace.by_calls, false, "File", "In the order of the Diff tab", c);
                segment(ui, &mut workspace.by_calls, true, "Calls", "Functions that use one another together", c);
            });
        });
        rule(ui);
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        if workspace.by_calls {
            for (g, group) in data.groups.iter().enumerate() {
                let ids: Vec<usize> = group.iter().copied().filter(|id| visible.contains(id)).collect();
                let Some(&first) = ids.first() else { continue };
                if g < data.connected {
                    groups.push((format!("Around {}", place(data, first).name), ids));
                } else if let Some((_, rest)) = groups.last_mut().filter(|(name, _)| name == "On their own") {
                    rest.extend(ids);
                } else {
                    groups.push(("On their own".into(), ids));
                }
            }
        } else {
            let mut ordered = visible;
            ordered.sort_by_key(|&id| (&place(data, id).site.path, place(data, id).site.start));
            for id in ordered {
                let path = &place(data, id).site.path;
                match groups.last_mut() {
                    Some((p, ids)) if p == path => ids.push(id),
                    _ => groups.push((path.clone(), vec![id])),
                }
            }
        }
        egui::ScrollArea::vertical().id_salt("overview-groups").auto_shrink(false).show(ui, |ui| {
            if groups.is_empty() {
                ui.add_space(24.);
                ui.vertical_centered(|ui| {
                    let same = data.items.iter().enumerate().any(|(id, i)| i.mechanical && !data.graph.roots[id].is_empty());
                    let text = match () {
                        _ if !listed.is_empty() => "Nothing matches the filter.",
                        _ if same => "Functions only moved or got other names.\nCode movement has them.",
                        _ => "No function changed what it does.\nEvery change is in Diff.",
                    };
                    ui.label(RichText::new(text).color(c.fg_dim));
                    if data.skipped > 0 {
                        ui.add_space(8.);
                        let n = data.skipped;
                        ui.label(RichText::new(format!("{n} version{} of the changed files couldn't be read for functions.", if n == 1 { "" } else { "s" })).color(c.modified));
                    }
                });
            }
            for (name, ids) in groups {
                group_row(ui, &name, !workspace.by_calls, c);
                for id in ids {
                    let selected = !workspace.behavior && workspace.selected == Some(id);
                    if item_row(ui, &place(data, id).name, tag(&data.items[id]), uses(data, id), selected, c).clicked() {
                        workspace.selected = Some(id);
                        workspace.behavior = false;
                    }
                }
            }
        });
    });
    let enabled = state.settings.assistant.ready() && !state.review.chat.busy();
    let mut rescan = None;
    let mut picked = None;
    let (top, bottom) = if workspace.behavior || workspace.selected.is_none() {
        (right, None)
    } else {
        let [top, bottom] = split(ui, &mut state.sizes, "overview-code", right, Part::Top, 0.42, 140.0..=f32::INFINITY);
        (top, Some(bottom))
    };
    card(ui, "overview-details", top, |ui| {
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 42.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(12.);
            segment(ui, &mut workspace.behavior, false, "Function", "The picked function, who uses it and what it uses", c);
            segment(ui, &mut workspace.behavior, true, "Test runs", "Compare recorded test results from before and after", c);
        });
        rule(ui);
        egui::Frame::NONE.inner_margin(16).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.;
            egui::ScrollArea::vertical().id_salt(("overview-detail", workspace.behavior, workspace.selected)).auto_shrink(false).show(ui, |ui| {
                if workspace.behavior {
                    runs(ui, &mut workspace.import, ids);
                    return;
                }
                let Some(id) = workspace.selected else {
                    ui.label(RichText::new("Pick a function to see who uses it.").color(c.fg_dim));
                    return;
                };
                let item = &data.items[id];
                let node = place(data, id);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&node.name).font(bold(17.)).color(c.fg));
                    ui.label(RichText::new(tag(item)).color(c.accent_fg));
                    if ui.link(format!("{}:{}", node.site.path, node.site.start + 1)).on_hover_text("Open it in Diff").clicked() {
                        ops.push(Op::Source(node.site.clone()));
                    }
                    ui.add_space(8.);
                    // the move or refactoring it is part of
                    let met = |l: &Location| views.map.changes.iter().filter(|m| m.kind != Kind::Move || item.movement == Some(m.id)).find(|m| {
                        let s = [&m.old, &m.new][l.side];
                        s.file == l.path && s.start < l.end && l.start < s.end
                    });
                    if let Some(m) = item.spans.iter().find_map(met)
                        && ui.button("Before and after").on_hover_text(format!("{}: compare its two versions in Code movement", m.kind.title())).clicked()
                    {
                        ops.push(Op::Move(m.id));
                    }
                    if ui
                        .add_enabled(enabled && item.evidence().next().is_some(), egui::Button::new("✦ Explain this change"))
                        .on_disabled_hover_text("Connect an assistant in Settings → AI Review")
                        .on_hover_text("Ask in the AI Review chat. Sends excerpts of this code to your assistant")
                        .clicked()
                    {
                        ops.push(Op::Explain(item.prompt(&views), item.evidence().cloned().collect()));
                    }
                });
                ui.add_space(4.);
                if workspace.browser.item != Some(id) {
                    workspace.browser.reset(&data.graph, id);
                }
                rescan = graph::show(ui, data, &mut workspace.browser, c, ops);
                seen(ui, item, &workspace.import, ops);
                let b = &workspace.browser;
                picked = Some(shown(data, b.steps[b.selected].node));
                ui.add_space(4.);
                ui.push_id(("prediction", id), |ui| {
                    ui.collapsing("Check my understanding", |ui| {
                        prediction(ui, data, id, workspace.predictions.entry(id).or_default(), &views, enabled, ops);
                    })
                });
            });
        });
    });
    if let Some(wide) = rescan {
        for answer in workspace.predictions.values_mut() {
            answer.revealed = false;
        }
        workspace.browser.item = None;
        workspace.job = start(wide);
    } else if let (Some(rect), Some(s)) = (bottom, picked) {
        code(state, ui, rect, s, ids, c, ops);
    }
}

/// A group's heading: a file, or what its functions have in common.
fn group_row(ui: &mut Ui, name: &str, file: bool, c: &Colors) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.), Sense::hover());
    let p = ui.painter().with_clip_rect(r.shrink2(Vec2::new(12., 0.)).intersect(ui.clip_rect()));
    let y = r.center().y + 2.;
    if file {
        let icon = file_icons::for_path(name, c.dark);
        p.text(Pos2::new(r.left() + 22., y), Align2::CENTER_CENTER, icon.glyph.to_string(), file_icons::font(16.), icon.color.unwrap_or(c.fg));
        crate::diff::view::file_title(&p, Pos2::new(r.left() + 34., y), name, 12.5, c.fg, c.fg_dim);
    } else {
        p.text(Pos2::new(r.left() + 16., y), Align2::LEFT_CENTER, name, bold(12.5), c.fg);
    }
    resp.on_hover_text(name);
}

/// A changed function: its name, then what happened to it and how many use it.
fn item_row(ui: &mut Ui, name: &str, tag: &str, uses: usize, selected: bool, c: &Colors) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), widgets::ROW_H), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
    let p = ui.painter_at(r);
    if selected || resp.hovered() {
        p.rect_filled(widgets::row_shape(r), 6., if selected { c.list_active } else { c.list_hover });
    }
    let y = r.center().y;
    let small = FontId::proportional(11.5);
    let dim = if selected { c.list_active_fg } else { c.fg_dim };
    let mut x = r.right() - 16.;
    if uses > 0 {
        x = p.text(Pos2::new(x, y), Align2::RIGHT_CENTER, format!("used by {uses}"), small.clone(), dim).left() - 10.;
    }
    let left = p.text(Pos2::new(x, y), Align2::RIGHT_CENTER, tag, small, if selected { c.list_active_fg } else { c.accent_fg }).left() - 8.;
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), FontId::proportional(13.), if selected { c.list_active_fg } else { c.fg });
    job.wrap = egui::text::TextWrapping { max_width: (left - r.left() - 34.).max(20.), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = ui.fonts_mut(|f| f.layout_job(job));
    p.galley(Pos2::new(r.left() + 34., y - g.size().y / 2.), g, c.fg);
    resp.on_hover_text(name)
}

/// What test runs saw on an item's changed lines.
fn seen(ui: &mut Ui, item: &Item, import: &behavior::Import, ops: &mut Vec<Op>) {
    for loc in &item.spans {
        for row in &import.observations {
            for probe in row.pair[loc.side].iter().flat_map(|case| &case.probes) {
                if probe.path == loc.path && probe.line > loc.start && probe.line <= loc.end {
                    let text = format!("L{} · {} = {} · {} · input {} · {}", probe.line, probe.name, probe.preview(), row.test, row.input, row.verdict);
                    if ui.link(RichText::new(text).small()).on_hover_text("Open it in Diff").clicked() {
                        ops.push(Op::Source(Location { path: loc.path.clone(), side: loc.side, start: probe.line - 1, end: probe.line }));
                    }
                }
            }
        }
    }
}

/// The picked function's code, for the diff under the graph.
struct Shown {
    site: Location,
    /// the line to scroll to, and its side
    line: (usize, usize),
    /// its file isn't in the branch's diff
    outside: bool,
}

fn shown(d: &Overview, node: usize) -> Shown {
    let node = &d.graph.nodes[node];
    let site = node.site.clone();
    // its first change: on this side, else what the other side has there
    let spans = node.item.map_or(&[][..], |id| &d.items[id].spans);
    let change = spans.iter().filter(|s| s.path == site.path && s.end > s.start).min_by_key(|s| (s.side != site.side, s.start));
    let line = match change {
        // near enough to have the function's first line in view too
        Some(s) if s.side != site.side || s.start > site.start + 12 => (s.side, s.start),
        _ => (site.side, site.start),
    };
    Shown { site, line, outside: node.outside }
}

/// The function's file in the same diff as everywhere else, at the function.
fn code(state: &mut State, ui: &mut Ui, rect: egui::Rect, s: Shown, ids: [git2::Oid; 2], c: &Colors, ops: &mut Vec<Op>) {
    let path = if s.outside {
        s.site.path.clone()
    } else {
        let views = state.review.source().and_then(|source| state.analyses.ready(source));
        let file = views.and_then(|v| v.files.iter().find(|f| [&f.old_path, &f.new_path][s.site.side].as_ref() == Some(&s.site.path)));
        file.and_then(|f| f.new_path.clone().or_else(|| f.old_path.clone())).unwrap_or_else(|| s.site.path.clone())
    };
    let moved = state.review.overview.code.at.as_ref() != Some(&s.site);
    if moved {
        state.review.pending_line = Some(s.line);
        if s.outside {
            let text = state.repo.text_at(ids[s.site.side], &path).unwrap_or_default();
            let views = std::sync::Arc::new(Views::unchanged(&path, &text));
            state.review.overview.code.view = Some((path.clone(), DiffView::new(views, 0, DiffKind::Commit, None)));
        }
        state.review.overview.code.at = Some(s.site);
        state.review.overview.code.file = Some(path.clone());
    }
    let status = state.review.files.iter().find(|f| f.path == path).map_or(' ', |f| f.status);
    card(ui, "overview-code", rect, |ui| {
        file_bar(ui, FileBar { path: &path, status, unsaved: false, at: None, of: 0 }, |ui| {
            if s.outside {
                ui.label(RichText::new("Not changed by this branch").small().color(c.fg_dim));
            } else if ui.button("Open in Diff").clicked() {
                let (side, start) = s.line;
                let old = if side == 0 { state.review.files.iter().find(|f| f.path == path).and_then(|f| f.old_path.clone()) } else { None };
                ops.push(Op::Source(Location { path: old.unwrap_or_else(|| path.clone()), side, start, end: start + 1 }));
            }
        });
        swap(&mut state.review);
        state.review_view(ui, c);
        swap(&mut state.review);
    });
}

/// Trades the Diff tab's file for Overview's, and back.
fn swap(r: &mut crate::review::Review) {
    std::mem::swap(&mut r.file, &mut r.overview.code.file);
    std::mem::swap(&mut r.view, &mut r.overview.code.view);
}

fn runs(ui: &mut Ui, import: &mut behavior::Import, ids: [git2::Oid; 2]) {
    ui.label(RichText::new("Compare test runs").font(bold(17.)));
    ui.label("Paste two JSON test reports, the one from before the branch first. Graphite only compares them and never runs your code.");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Copy a template").clicked() {
            ui.ctx().copy_text(behavior::example(ids));
        }
        if ui.button("Compare").clicked() {
            import.compare(ids);
        }
        if ui.button("Clear").clicked() {
            *import = Default::default();
        }
    });
    if ui
        .add(
            egui::TextEdit::multiline(&mut import.text)
                .code_editor()
                .desired_rows(5)
                .desired_width(f32::INFINITY)
                .hint_text("Paste JSON here")
                .char_limit(1048577),
        )
        .changed()
    {
        import.observations.clear();
        import.properties.clear();
        import.message.clear();
    }
    ui.label(&import.message);
    if !import.properties.is_empty() {
        ui.label(RichText::new("Values seen").font(bold(14.)));
        ui.small("From cases that passed in both runs. Other inputs may give others.");
        for p in &import.properties {
            ui.strong(format!("{} · {}", p.test, p.name));
            ui.columns(2, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    col.small(["Before", "After"][i]);
                    col.label(&p.summaries[i]);
                }
            });
        }
    }
    for o in &import.observations {
        ui.separator();
        ui.strong(format!("{} · {}", o.test, o.verdict));
        ui.monospace(format!("Input  {}", o.input));
        ui.columns(2, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                col.small(["Before", "After"][i]);
                if let Some(case) = &o.pair[i] {
                    col.label(format!("{} · {}", case.status, case.run));
                    col.monospace(&case.output);
                    for p in &case.probes {
                        col.small(format!("{}:{}", p.path, p.line));
                        col.monospace(format!("{} = {}", p.name, p.preview()));
                        if p.values.len() > 6 {
                            col.push_id((&o.test, &o.input, &p.name, i), |ui| {
                                ui.collapsing("All hits", |ui| ui.monospace(format!("{:?}", p.values)))
                            });
                        }
                    }
                } else {
                    col.label("No observation");
                }
            }
        });
    }
}

fn prediction(
    ui: &mut Ui,
    d: &Overview,
    id: usize,
    answer: &mut crate::review::overview::Prediction,
    views: &Views,
    enabled: bool,
    ops: &mut Vec<Op>,
) {
    let item = &d.items[id];
    let question = d.caller_question(id);
    if let Some((target, _, _)) = question {
        ui.label(format!(
            "Name a function that calls {} on the {}.",
            target.name,
            ["target branch", "reviewed branch"][target.site.side]
        ));
        ui.add(
            egui::TextEdit::singleline(&mut answer.guess)
                .hint_text("Function name, e.g. State::reload")
                .char_limit(240),
        );
    }
    ui.label("Which input could expose a difference? Predict the result before and after the edit, and name a test that could disprove your prediction.");
    ui.add(
        egui::TextEdit::multiline(&mut answer.answer)
            .desired_width(f32::INFINITY)
            .desired_rows(3)
            .char_limit(2000),
    );
    if ui.button("Check").clicked() {
        answer.revealed = true;
    }
    if answer.revealed {
        if let Some((target, caller, line)) = question {
            if d.matches_caller(target, &answer.guess) {
                ui.strong("Right, it calls it.");
            } else {
                ui.label("Not found among its callers, though the scan can miss some.");
            }
            let site = Location {
                start: line,
                end: line + 1,
                ..caller.site.clone()
            };
            let text = format!("Example · {} · {}", caller.name, site.label());
            if caller.outside {
                ui.monospace(text);
            } else if ui.link(text).clicked() {
                ops.push(Op::Source(site));
            }
        }
        ui.small("Compare your prediction with the changed code above, or with Test runs.");
        if ui
            .add_enabled(
                enabled && !answer.answer.trim().is_empty() && item.evidence().next().is_some(),
                egui::Button::new("✦ Ask AI to challenge it"),
            )
            .on_hover_text("Ask in the AI Review chat. Sends your prediction and excerpts of this code to your assistant")
            .clicked()
        {
            let prompt = format!(
                "{}\nCheck this reviewer prediction against the cited source. Identify missing evidence and ask one concrete follow-up question. Reviewer prediction: {}",
                item.prompt(views),
                answer.answer
            );
            ops.push(Op::Explain(prompt, item.evidence().cloned().collect()));
        }
    }
}
