mod graph;
use super::{Analysis, Colors, Op, Part, State, card, placeholder, split};
use crate::diff::analysis::Views;
use crate::review::{
    behavior,
    overview::{Item, Job, Location},
};
use eframe::egui::{self, RichText, Ui};

pub(super) fn show(state: &mut State, ui: &mut Ui, rect: egui::Rect, c: &Colors, ops: &mut Vec<Op>) {
    let (Some(base), Some(head), Some(source)) = (state.review.base, state.review.head, state.review.source()) else {
        return;
    };
    let ctx = ui.ctx().clone();
    let views = match state.analyses.get(source, move || ctx.request_repaint()) {
        Analysis::Ready(v) => v.clone(),
        Analysis::Running => return card(ui, "overview-wait", rect, |ui| placeholder(ui, "Preparing diff…")),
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
        _ => {
            return card(ui, "overview-wait", rect, |ui| {
                placeholder(ui, "Finding definitions and callers…")
            });
        }
    };
    let [left, right] = split(ui, &mut state.sizes, "overview", rect, Part::Left, 340., 200.0..=660.0);
    let mut rescan = None;
    card(ui, "overview-list", left, |ui| {
        egui::Frame::NONE.inner_margin(12).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(!workspace.behavior && !workspace.browser.open, "Changes")
                    .clicked()
                {
                    workspace.browser.open = false;
                    workspace.behavior = false;
                }
                if ui
                    .selectable_label(!workspace.behavior && workspace.browser.open, "Graph")
                    .clicked()
                {
                    workspace.browser.open = true;
                    workspace.behavior = false;
                }
                if ui.selectable_label(workspace.behavior, "Test runs").clicked() {
                    workspace.behavior = true;
                }
            });
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut workspace.query)
                    .hint_text("Find symbol, path or kind")
                    .desired_width(f32::INFINITY),
            );
            let mechanical = data.items.iter().filter(|i| i.mechanical).count();
            if mechanical > 0 {
                ui.checkbox(
                    &mut workspace.hide_mechanical,
                    format!("Hide exact moves and renames ({mechanical})"),
                )
                .on_hover_text("Text can change meaning in a new scope. Hidden changes stay in Diff.");
            }
            let q = workspace.query.trim().to_lowercase();
            let matches = |id: usize| {
                let item = &data.items[id];
                if workspace.hide_mechanical && item.mechanical {
                    return false;
                }
                q.is_empty()
                    || item.refactoring.as_ref().is_some_and(|s| s.to_lowercase().contains(&q))
                    || item.title.to_lowercase().contains(&q)
                    || item.kind.to_lowercase().contains(&q)
                    || item.spans.iter().any(|s| s.path.to_lowercase().contains(&q))
            };
            let visible: Vec<_> = data
                .groups
                .iter()
                .flatten()
                .copied()
                .filter(|&id| matches(id))
                .collect();
            if !workspace.selected.is_some_and(matches) {
                workspace.selected = visible.first().copied();
            }
            ui.horizontal_wrapped(|ui| {
                ui.small(format!("{} / {} items", visible.len(), data.items.len()));
                ui.checkbox(&mut workspace.flat, "Ungroup");
            });
            let mut wide = data.wide;
            if ui
                .checkbox(&mut wide, "Search unchanged callers")
                .on_hover_text("Also scan unchanged files with supported syntax at the branch head")
                .changed()
            {
                rescan = Some(wide);
            }
            let scope = if data.wide {
                format!(
                    "{} additional files{}",
                    data.scanned,
                    if data.limited { " · limit reached" } else { "" }
                )
            } else {
                "Changed files only".into()
            };
            ui.small(format!(
                "{scope} · {} skipped · {} ambiguous names",
                data.skipped, data.ambiguous
            ));
            ui.separator();
            egui::ScrollArea::vertical().id_salt("overview-groups").show(ui, |ui| {
                ui.set_width(ui.available_width());
                let flat;
                let groups = if workspace.flat {
                    let mut ordered = visible;
                    ordered.sort_by_key(|&id| data.items[id].spans.first().map(|s| (&s.path, s.start)));
                    flat = vec![ordered];
                    &flat
                } else {
                    &data.groups
                };
                for (g, group) in groups.iter().enumerate() {
                    let Some(&first_id) = group.iter().find(|&&id| matches(id)) else {
                        continue;
                    };
                    let first = &data.items[first_id];
                    let count = group.iter().filter(|&&id| matches(id)).count();
                    let linked = g < data.connected;
                    if !workspace.flat {
                        let label = if linked {
                            format!("{} · {} related", first.title, count)
                        } else {
                            format!("{} · {}", first.kind, count)
                        };
                        ui.add_space(6.);
                        ui.label(RichText::new(label).strong().color(c.accent_fg));
                    }
                    for &id in group {
                        if !matches(id) {
                            continue;
                        }
                        let item = &data.items[id];
                        let path = item.spans.first().map(Location::label).unwrap_or_default();
                        let label = if item.spans.first().is_some_and(|s| s.path == item.title) {
                            path
                        } else {
                            format!("{}\n{path}", item.title)
                        };
                        let label = if let Some(action) = &item.refactoring {
                            format!(
                                "{action}\n{path}",
                                path = item.spans.first().map(Location::label).unwrap_or_default()
                            )
                        } else {
                            label
                        };
                        if ui
                            .add(
                                egui::Button::selectable(!workspace.behavior && workspace.selected == Some(id), label)
                                    .truncate(),
                            )
                            .on_hover_text(&item.title)
                            .clicked()
                        {
                            workspace.selected = Some(id);
                            workspace.browser.item = None;
                            workspace.behavior = false;
                        }
                    }
                }
            });
        });
    });
    let enabled = state.settings.assistant.ready() && !state.review.chat.busy();
    card(ui, "overview-details", right, |ui| {
        egui::Frame::NONE.inner_margin(16).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.;
            egui::ScrollArea::vertical()
                .id_salt(("detail", workspace.behavior, workspace.browser.open, workspace.selected))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if workspace.behavior {
                        runs(ui, &mut workspace.import, ids);
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Intent");
                        if let Some((commit, _)) = state.review.commits.first()
                            && ui
                                .link(&commit.summary)
                                .on_hover_text("Latest commit message · open commit")
                                .clicked()
                        {
                            ops.push(Op::OpenCommit(commit.id));
                        }
                        ui.small(format!(
                            "{} commit{} · {} files",
                            state.review.total_commits,
                            if state.review.total_commits == 1 { "" } else { "s" },
                            state.review.files.len()
                        ));
                    });
                    ui.separator();
                    let Some(id) = workspace.selected else {
                        ui.label("No matching changes. All files remain available in Diff.");
                        return;
                    };
                    let item = &data.items[id];
                    if workspace.browser.open {
                        if workspace.browser.item != Some(id) {
                            workspace.browser.reset(&data.graph, id);
                        }
                        graph::show(ui, data, &mut workspace.browser, &views, c, ops, &workspace.import);
                        return;
                    }
                    ui.heading(&item.title);
                    if let Some(action) = &item.refactoring {
                        ui.strong(action);
                    }
                    if item.mechanical {
                        ui.small("Matching text can behave differently in another scope. Check callers and bindings.");
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(c.accent_fg, item.kind);
                        if !data.graph.roots[id].is_empty() && ui.button("Explore graph").clicked() {
                            workspace.browser.open = true;
                        }
                        if item.test {
                            let name = item.title.split("::").last().unwrap_or(&item.title);
                            let related: Vec<_> = workspace
                                .import
                                .observations
                                .iter()
                                .filter(|o| o.test == item.title || o.test == name)
                                .collect();
                            if related.is_empty() {
                                ui.label("Test source · result unknown");
                            }
                            for o in related {
                                if ui.link(format!("Matching test name · {}", o.verdict)).clicked() {
                                    workspace.behavior = true;
                                }
                            }
                        }
                        if let Some(idx) = item.movement {
                            let m = &views.map.changes[idx];
                            ui.small(format!("{:.2}% line similarity", 100. * m.similarity));
                            let visible = state.settings.file_map_filters.keeps(m, views.map.is_edited(idx));
                            if ui
                                .add_enabled(visible, egui::Button::new("Compare move"))
                                .on_disabled_hover_text("Hidden by Code movement filters. Both ends are linked below.")
                                .clicked()
                            {
                                ops.push(Op::Move(idx));
                            }
                        }
                        if ui
                            .add_enabled(
                                enabled && item.evidence().next().is_some(),
                                egui::Button::new("Explain selection"),
                            )
                            .on_disabled_hover_text("Requires a source range and an available assistant in Settings")
                            .on_hover_text("Send source excerpts and the review context to your configured assistant")
                            .clicked()
                        {
                            ops.push(Op::Explain(item.prompt(&views), item.evidence().cloned().collect()));
                        }
                    });
                    ui.push_id(("prediction", id), |ui| {
                        ui.collapsing("Check my understanding", |ui| {
                            prediction(
                                ui,
                                data,
                                id,
                                workspace.predictions.entry(id).or_default(),
                                &views,
                                enabled,
                                ops,
                            );
                        })
                    });
                    details(ui, item, &views, c, ops, &workspace.import);
                });
        });
    });
    if let Some(wide) = rescan {
        for answer in workspace.predictions.values_mut() {
            answer.revealed = false;
        }
        workspace.browser.item = None;
        workspace.job = start(wide);
    }
}

fn details(ui: &mut Ui, item: &Item, views: &Views, c: &Colors, ops: &mut Vec<Op>, import: &behavior::Import) {
    if item.signatures[0] != item.signatures[1] {
        for (i, s) in item.signatures.iter().enumerate() {
            if let Some(text) = s {
                ui.label(RichText::new(text).monospace().color([c.deleted, c.added][i]));
            }
        }
    }
    if !item.residual.is_empty() {
        ui.strong("Remaining edits");
        ui.small("Compared after masking the function name. First 12 differing lines.");
        for (loc, text) in &item.residual {
            if ui.link(loc.label()).clicked() {
                ops.push(Op::Source(loc.clone()));
            }
            ui.label(RichText::new(text).monospace().color([c.deleted, c.added][loc.side]));
        }
    }
    if !item.related.is_empty() || !item.outside.is_empty() {
        ui.separator();
        ui.strong("Related definitions and calls");
        ui.small("Syntax matches only. Duplicate targets are omitted. Calls through macros and dynamic dispatch may be missing.");
        for (why, loc) in &item.related {
            ui.horizontal_wrapped(|ui| {
                ui.label(why);
                if ui.link(loc.label()).clicked() {
                    ops.push(Op::Source(loc.clone()));
                }
            });
        }
        if !item.outside.is_empty() {
            ui.collapsing(
                format!("{} possible calls outside the diff", item.outside.len()),
                |ui| {
                    for line in &item.outside {
                        ui.monospace(line);
                    }
                },
            );
        }
    }
    ui.separator();
    ui.strong("Source changes");
    for loc in &item.spans {
        if ui.link(loc.label()).clicked() {
            ops.push(Op::Source(loc.clone()));
        }
        let Some(f) = views
            .files
            .iter()
            .find(|f| [f.old_path.as_ref(), f.new_path.as_ref()][loc.side] == Some(&loc.path))
        else {
            continue;
        };
        let lines = [&f.old_lines, &f.new_lines][loc.side];
        for row in &import.observations {
            if let Some(case) = &row.pair[loc.side] {
                for probe in &case.probes {
                    if probe.path == loc.path && probe.line > loc.start && probe.line <= loc.end {
                        ui.small(format!(
                            "L{} · {} = {} · {} · input {} · {}",
                            probe.line,
                            probe.name,
                            probe.preview(),
                            row.test,
                            row.input,
                            row.verdict
                        ));
                    }
                }
            }
        }
        let count = loc.end - loc.start;
        if count == 0 {
            ui.small("File event · inspect in Diff");
            continue;
        }
        let text = lines
            .iter()
            .take(loc.end)
            .skip(loc.start)
            .take(7)
            .map(|row| row.iter().flat_map(|seg| seg.0.chars()).take(240).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        ui.label(RichText::new(text).monospace().color([c.deleted, c.added][loc.side]));
        if count > 7 {
            ui.small(format!("{} more lines in Diff", count - 7));
        }
    }
}

fn runs(ui: &mut Ui, import: &mut behavior::Import, ids: [git2::Oid; 2]) {
    ui.heading("Observed behavior");
    ui.label("Paste two JSON test reports in base, head order. This compares recorded cases locally and never runs the checkout.");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Copy JSON template").clicked() {
            ui.ctx().copy_text(behavior::example(ids));
        }
        if ui.button("Compare reports").clicked() {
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
        ui.heading("Observed properties");
        ui.small("Matched passing cases only. These patterns may change on other inputs.");
        for p in &import.properties {
            ui.strong(format!("{} · {}", p.test, p.name));
            ui.columns(2, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    col.small(["Merge base", "Branch head"][i]);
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
                col.small(["Merge base", "Branch head"][i]);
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
    d: &crate::review::overview::Overview,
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
            "Name a direct caller of {} on the {}.",
            target.name,
            ["merge base", "branch head"][target.site.side]
        ));
        ui.add(
            egui::TextEdit::singleline(&mut answer.guess)
                .hint_text("Qualified function name")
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
    if ui.button("Check against evidence").clicked() {
        answer.revealed = true;
    }
    if answer.revealed {
        if let Some((target, caller, line)) = question {
            if d.matches_caller(target, &answer.guess) {
                ui.strong("Matches a direct call in the scan.");
            } else {
                ui.label("No direct match in the scan. The analyzer can miss callers.");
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
        ui.small("Trace the changed lines below and compare with Test runs. Source alone cannot verify the predicted result.");
        if ui
            .add_enabled(
                enabled && !answer.answer.trim().is_empty() && item.evidence().next().is_some(),
                egui::Button::new("Ask AI to challenge my prediction"),
            )
            .on_hover_text("Send the prediction and source evidence to the configured assistant")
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
