//! Who uses a function, or what it uses, as a graph that can be walked.
use super::*;
use crate::review::overview::graph::{Browser, Graph};
use egui::{Rect, Stroke, StrokeKind, vec2};
use std::collections::HashMap;

/// Returns whether to scan again: Some(true) to look in the whole repository.
pub(super) fn show(ui: &mut Ui, d: &Overview, b: &mut Browser, views: &Views, c: &Colors, ops: &mut Vec<Op>, import: &behavior::Import) -> Option<bool> {
    let g = &d.graph;
    let &root = b.history.last()?;
    let mut rescan = None;
    ui.horizontal_wrapped(|ui| {
        let old = b.dependencies;
        segment(ui, &mut b.dependencies, false, "Who uses it", "What may notice this change", c);
        segment(ui, &mut b.dependencies, true, "What it uses", "What this function relies on", c);
        if old != b.dependencies {
            b.focus(g, root);
        }
        // the function on both sides of the diff
        let roots = &g.roots[b.item.unwrap()];
        if roots.len() > 1 {
            ui.add_space(12.);
            for &idx in roots {
                let n = &g.nodes[idx];
                let mut picked = root;
                if segment(ui, &mut picked, idx, ["Before", "After"][n.site.side], &format!("{}, {}:{}", n.name, n.site.path, n.site.start + 1), c) {
                    b.focus(g, idx);
                }
            }
        }
        ui.add_space(12.);
        let mut wide = d.wide;
        if ui.checkbox(&mut wide, "Look in the whole repository").on_hover_text("Also search the files this branch doesn't change").changed() {
            rescan = Some(wide);
        }
    });
    let tests = b.steps.iter().skip(1).filter(|s| g.nodes[s.node].test).count();
    let others = b.steps.len() - 1 - tests;
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let mut scope = if d.wide { format!("{} searched", count(d.scanned, "more file")) } else { "only changed files searched".to_owned() };
    if d.limited {
        scope += ", stopped at the limit";
    }
    if d.skipped > 0 {
        scope += &format!(", {} could not be parsed", d.skipped);
    }
    let found = format!("{} and {}, directly or through others · {scope}", count(others, "function"), count(tests, "test"));
    ui.label(RichText::new(found).small().color(c.fg_dim)).on_hover_text(format!("Found by name. Calls through macros or dynamic dispatch can be missing, and {} that several functions share are left out.", count(d.ambiguous, "name")));
    if b.steps.len() == 1 {
        let text = match (b.dependencies, d.wide) {
            (true, _) => "It uses nothing else that was found.",
            (false, true) => "Nothing was found that uses it.",
            (false, false) => "No changed file uses it. Look in the whole repository to find who does.",
        };
        ui.label(text);
    } else {
        canvas(ui, g, b, c);
        steps(ui, g, b, c, ops);
    }
    let node = &g.nodes[b.steps[b.selected].node];
    ui.add_space(4.);
    if let Some(id) = node.item {
        ui.label(RichText::new(if b.selected == 0 { "Changed code".to_owned() } else { format!("Changed code of {}", node.name) }).font(bold(14.)));
        changed_code(ui, &d.items[id], views, c, ops, import);
    } else {
        ui.label(RichText::new(format!("{} (not changed)", node.name)).font(bold(14.)));
        ui.monospace(&node.preview);
    }
    rescan
}

/// The picked function of the graph: how it's linked, and the way on.
fn steps(ui: &mut Ui, g: &Graph, b: &mut Browser, c: &Colors, ops: &mut Vec<Op>) {
    let mut focus = None;
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(b.selected > 0, |ui| {
            if widgets::icon_button(ui, widgets::Icon::ChevronLeft, "Previous function").clicked() {
                b.selected -= 1;
            }
        });
        ui.label(RichText::new(format!("{} / {}", b.selected + 1, b.steps.len())).small().color(c.fg_dim));
        ui.add_enabled_ui(b.selected + 1 < b.steps.len(), |ui| {
            if widgets::icon_button(ui, widgets::Icon::ChevronRight, "Next function").clicked() {
                b.selected += 1;
            }
        });
        if b.selected != 0 && ui.button("Start from here").on_hover_text("Follow the links from this function instead").clicked() {
            focus = Some(b.steps[b.selected].node);
        }
        if b.history.len() > 1 && ui.button("Back").clicked() {
            b.history.pop();
            focus = b.history.last().copied();
        }
        let step = &b.steps[b.selected];
        let Some((parent, link)) = step.parent else { return };
        let (a, z) = if b.dependencies { (parent, step.node) } else { (step.node, parent) };
        let origin = if link.kind == "written by" { z } else { a };
        let site = Location { start: link.line, end: link.line + 1, ..g.nodes[origin].site.clone() };
        ui.label(format!("{} {} {}", g.nodes[a].name, link.kind, g.nodes[z].name));
        let at = format!("{}:{}", site.path, site.start + 1);
        if g.nodes[origin].outside {
            ui.label(RichText::new(at).color(c.fg_dim));
        } else if ui.link(at).on_hover_text("Open it in Diff").clicked() {
            ops.push(Op::Source(site));
        }
    });
    let step = b.steps[b.selected].node;
    let links = g.links(step, !b.dependencies);
    // the graph shows one way to each function: here are all of them
    if links.len() > 1 {
        ui.push_id(("links", step), |ui| {
            ui.collapsing(format!("All {} direct links of {}", links.len(), g.nodes[step].name), |ui| {
                for l in links {
                    let (node, target) = (&g.nodes[step], &g.nodes[l.to]);
                    let (a, z) = if b.dependencies { (node, target) } else { (target, node) };
                    let text = format!("{} {} {}, line {}", a.name, l.kind, z.name, l.line + 1);
                    if ui.link(text).on_hover_text(&target.site.path).clicked() {
                        focus = Some(l.to);
                    }
                }
            })
        });
    }
    if let Some(id) = focus {
        b.focus(g, id);
    }
}

fn canvas(ui: &mut Ui, g: &Graph, b: &mut Browser, c: &Colors) {
    // A horizontal, layered spanning tree. Limit layout cost on large
    // repositories. Focusing a node starts a new traversal from that point.
    let count = b.steps.len().min(120);
    if b.steps.len() > count {
        ui.small("Showing the first 120. Step through them for the rest.");
    }
    let mut rows = HashMap::new();
    let mut boxes = HashMap::new();
    let mut size = vec2(0., 0.);
    for s in &b.steps[..count] {
        let row = rows.entry(s.depth).or_insert(0);
        let offset = vec2(6. + 206. * s.depth as f32, 6. + 70. * *row as f32);
        *row += 1;
        boxes.insert(s.node, offset);
        size = size.max(offset + vec2(176., 62.));
    }
    egui::ScrollArea::both()
        .id_salt(("dependency-map", b.steps[0].node, b.dependencies))
        .auto_shrink([false, true])
        .max_height(280.)
        .show(ui, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let bounds = |id| Rect::from_min_size(rect.min + boxes[&id], vec2(170., 54.));
            for s in &b.steps[1..count] {
                let Some((parent, _)) = s.parent else { continue };
                let a = bounds(parent).right_center();
                let z = bounds(s.node).left_center();
                let stroke = Stroke::new(
                    1.5,
                    if b.steps[b.selected].node == s.node {
                        c.accent_fg
                    } else {
                        c.fg_dim
                    },
                );
                let p = a + vec2(15., 0.);
                let q = egui::pos2(p.x, z.y);
                ui.painter().line_segment([a, p], stroke);
                ui.painter().line_segment([p, q], stroke);
                ui.painter().arrow(q, z - q, stroke);
            }
            for (i, s) in b.steps[..count].iter().enumerate() {
                let n = &g.nodes[s.node];
                let r = bounds(s.node);
                let resp = ui
                    .interact(r, ui.scope_id().with(s.node), Sense::click())
                    .on_hover_text(format!("{}\n{}", n.name, n.site.label()));
                if resp.clicked() {
                    b.selected = i;
                }
                let active = i == b.selected;
                let p = ui.painter();
                p.rect_filled(
                    r,
                    6,
                    if active {
                        c.list_active
                    } else if resp.hovered() {
                        c.list_hover
                    } else {
                        c.raised
                    },
                );
                p.rect_stroke(
                    r,
                    6,
                    Stroke::new(1., if active { c.accent_fg } else { c.border }),
                    StrokeKind::Inside,
                );
                let pen = p.with_clip_rect(r.shrink(5.));
                pen.text(
                    r.min + vec2(9., 8.),
                    Align2::LEFT_TOP,
                    &n.name,
                    FontId::monospace(13.),
                    c.fg,
                );
                let tag = if n.test {
                    "Test"
                } else if n.item.is_some() {
                    "Changed"
                } else {
                    "Unchanged"
                };
                pen.text(
                    r.min + vec2(9., 30.),
                    Align2::LEFT_TOP,
                    format!("{tag} · line {}", n.site.start + 1),
                    FontId::proportional(12.),
                    if n.item.is_some() { c.accent_fg } else { c.fg_dim },
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::overview::graph::{Link, Node};

    #[test]
    fn clicking_a_node_selects_its_path_and_focus_can_reverse_direction() {
        let node = |name: &str| Node {
            name: name.into(),
            site: Location {
                path: "a.rs".into(),
                side: 1,
                start: 0,
                end: 1,
            },
            preview: String::new(),
            outside: false,
            item: None,
            test: false,
            dependencies: vec![],
            dependents: vec![],
        };
        let mut g = Graph {
            nodes: vec![node("leaf"), node("caller")],
            roots: vec![vec![0]],
        };
        g.nodes[0].dependents.push(Link {
            to: 1,
            kind: "calls",
            line: 2,
        });
        g.nodes[1].dependencies.push(Link {
            to: 0,
            kind: "calls",
            line: 2,
        });
        let mut b = Browser::default();
        b.reset(&g, 0);
        let ctx = egui::Context::default();
        let render = |events, b: &mut Browser| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(760., 540.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let c = Colors::of(ui);
                    canvas(ui, &g, b, &c);
                },
            );
            out.textures_delta.clear();
            out
        };
        let out = render(vec![], &mut b);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "caller" => Some(t.pos + vec2(4., 4.)),
                _ => None,
            })
            .unwrap();
        for pressed in [true, false] {
            let _ = render(
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                &mut b,
            );
        }
        assert_eq!(b.selected, 1);
        b.dependencies = true;
        b.focus(&g, b.steps[b.selected].node);
        assert_eq!(b.steps[1].node, 0);
        assert_eq!(b.history, [0, 1]);
    }
}
