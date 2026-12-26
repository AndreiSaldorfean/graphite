use super::*;
use crate::review::overview::{
    Overview,
    graph::{Browser, Graph},
};
use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, vec2};
use std::collections::HashMap;

pub(super) fn show(
    ui: &mut Ui,
    d: &Overview,
    b: &mut Browser,
    views: &Views,
    c: &Colors,
    ops: &mut Vec<Op>,
    import: &behavior::Import,
) {
    let g = &d.graph;
    let Some(&root) = b.history.last() else {
        ui.label("Choose a Rust or C definition to explore its dependencies.");
        return;
    };
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(b.history.len() > 1, egui::Button::new("Back")).clicked() {
            b.history.pop();
            b.focus(g, *b.history.last().unwrap());
        }
        for &idx in &g.roots[b.item.unwrap()] {
            let n = &g.nodes[idx];
            if ui
                .selectable_label(idx == root, format!("{} · {}", ["Base", "Head"][n.site.side], n.name))
                .on_hover_text(n.site.label())
                .clicked()
            {
                b.focus(g, idx);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        let old = b.dependencies;
        ui.selectable_value(&mut b.dependencies, false, "Impact");
        ui.selectable_value(&mut b.dependencies, true, "Dependencies");
        if old != b.dependencies {
            b.focus(g, *b.history.last().unwrap());
        }
        let tests = b.steps.iter().skip(1).filter(|s| g.nodes[s.node].test).count();
        ui.small(format!("{} reachable · {tests} tests", b.steps.len() - 1));
    });
    ui.small(if b.dependencies {
        "Follow calls, reads and shared value writers. Each node shows one shortest path."
    } else {
        "Follow possible callers and readers downstream of a change. Each node shows one shortest path."
    });
    if b.steps.len() == 1 {
        ui.label(if d.wide {
            "No unambiguous links found in the scan."
        } else {
            "No links in changed files. Enable Search unchanged callers for a wider scan."
        });
    } else {
        canvas(ui, g, b, c);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(b.selected > 0, egui::Button::new("Previous")).clicked() {
            b.selected -= 1;
        }
        ui.label(format!("{} / {}", b.selected + 1, b.steps.len()));
        if ui
            .add_enabled(b.selected + 1 < b.steps.len(), egui::Button::new("Next"))
            .clicked()
        {
            b.selected += 1;
        }
        if ui
            .add_enabled(b.selected != 0, egui::Button::new("Focus here"))
            .clicked()
        {
            b.focus(g, b.steps[b.selected].node);
        }
    });
    let step = &b.steps[b.selected];
    let node = &g.nodes[step.node];
    ui.strong(&node.name);
    ui.monospace(node.site.label());
    if let Some((parent, link)) = step.parent {
        let (a, z) = if b.dependencies {
            (parent, step.node)
        } else {
            (step.node, parent)
        };
        let origin = if link.kind == "written by" { z } else { a };
        let site = Location {
            start: link.line,
            end: link.line + 1,
            ..g.nodes[origin].site.clone()
        };
        ui.label(format!("{} {} {}", g.nodes[a].name, link.kind, g.nodes[z].name));
        if g.nodes[origin].outside {
            ui.small(site.label());
        } else if ui.link(site.label()).clicked() {
            ops.push(Op::Source(site));
        }
    }
    let links = g.links(step.node, !b.dependencies);
    let mut focus = None;
    if !links.is_empty() {
        ui.push_id(("links", step.node), |ui| {
            ui.collapsing(format!("All direct links ({})", links.len()), |ui| {
                for l in links {
                    let target = &g.nodes[l.to];
                    let (a, z) = if b.dependencies { (node, target) } else { (target, node) };
                    if ui
                        .link(format!("{} {} {} · L{}", a.name, l.kind, z.name, l.line + 1))
                        .on_hover_text(target.site.label())
                        .clicked()
                    {
                        focus = Some(l.to);
                    }
                }
            })
        });
    }
    if let Some(id) = node.item {
        super::details(ui, &d.items[id], views, c, ops, import);
    } else {
        ui.small("Definition preview · unchanged");
        ui.monospace(&node.preview);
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
        ui.small("Showing the first 120 nodes. Next visits all results. Focus here opens a subtree.");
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
                    format!("{tag} · L{}", n.site.start + 1),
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
