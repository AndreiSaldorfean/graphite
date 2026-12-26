//! Pair only unique candidates. The original source ranges remain separate
//! so even a wrong hypothesis can be inspected or ignored.
use super::{Location, Overview, Source, Views};
use std::collections::{HashMap, HashSet};

pub(super) fn classify(sources: &[Source], views: &Views, result: &mut Overview, edges: &mut [Vec<usize>]) {
    let items = &mut result.items;
    for m in &views.map.changes {
        items[m.id].mechanical = m.identical == Some(true);
    }
    let mut exact = HashMap::<_, [Vec<_>; 2]>::new();
    let mut places = HashMap::<_, [Vec<_>; 2]>::new();
    let mut index = 0;
    for s in sources.iter().take_while(|s| !s.outside) {
        for (f, &owner) in s.functions.iter().zip(&s.owners) {
            let node = index;
            index += 1;
            if f.global {
                continue;
            }
            let lang = crate::syntax::language(&s.path);
            exact.entry((lang, &f.body)).or_default()[s.side].push((s, f, owner, node));
            places.entry((lang, &f.qualified)).or_default()[s.side].push(node);
        }
    }
    let graph = &mut result.graph;
    let mut paired = HashSet::new();
    let mut pairs = Vec::new();
    for [a, b] in exact.values() {
        let ([(sa, fa, Some(x), u)], [(sb, fb, Some(y), v)]) = (a.as_slice(), b.as_slice()) else {
            continue;
        };
        if fa.qualified == fb.qualified && sa.path == sb.path {
            continue;
        }
        if x != y && (items[*x].signatures[1].is_some() || items[*y].signatures[0].is_some()) {
            continue;
        }
        let clean = fa.declaration.is_some() && fa.declaration == fb.declaration;
        pairs.push((*u, *v, clean));
        paired.extend([*u, *v]);
    }
    // A changed body can still be paired if a surviving caller exchanged
    // exactly one removed callee for one added callee. Require agreement
    // from every such caller and keep all residual edits visible.
    let mut candidates = HashMap::<usize, HashSet<usize>>::new();
    for [old, new] in places.values() {
        let ([a], [b]) = (old.as_slice(), new.as_slice()) else {
            continue;
        };
        let unique = |node: usize, kind: &str| {
            let targets: HashSet<_> = graph.nodes[node]
                .dependencies
                .iter()
                .filter(|e| {
                    e.kind == "calls"
                        && !paired.contains(&e.to)
                        && graph.nodes[e.to].item.is_some_and(|id| items[id].kind == kind)
                })
                .map(|e| e.to)
                .collect();
            (targets.len() == 1).then(|| *targets.iter().next().unwrap())
        };
        if let (Some(x), Some(y)) = (unique(*a, "Removed definition"), unique(*b, "New definition")) {
            candidates.entry(x).or_default().insert(y);
            candidates.entry(y).or_default().insert(x);
        }
    }
    for (&u, vs) in &candidates {
        if graph.nodes[u].site.side == 0 && vs.len() == 1 {
            let v = *vs.iter().next().unwrap();
            if candidates[&v].len() == 1 {
                pairs.push((u, v, false));
            }
        }
    }
    pairs.sort_unstable();
    for (u, v, clean) in pairs {
        let (a, b) = (&graph.nodes[u], &graph.nodes[v]);
        let (Some(x), Some(y)) = (a.item, b.item) else { continue };
        let action = match (a.name != b.name, a.site.path != b.site.path, clean) {
            (true, true, true) => "Move and rename",
            (true, false, true) => "Rename",
            (false, _, true) => "Move",
            _ => "Possible replacement with edits",
        };
        let label = format!("{action} · {} → {}", a.name, b.name);
        for (id, other, site) in [(x, y, &b.site), (y, x, &a.site)] {
            let item = &mut items[id];
            if item.movement.is_none() {
                item.mechanical = clean
                    && item.spans.iter().all(|l| {
                        let s = if l.side == 0 { &a.site } else { &b.site };
                        s.path == l.path && l.start >= s.start && l.end <= s.end
                    });
            }
            item.refactoring = Some(label.clone());
            if id != other {
                item.related.push(("Paired definition".into(), site.clone()));
                edges[id].push(other);
            }
        }
        for (id, to) in [(x, v), (y, u)] {
            if !graph.roots[id].contains(&to) {
                graph.roots[id].push(to);
            }
        }
    }

    // Extraction and inlining are symmetric. A changed call must coincide
    // with an actual transfer of text between the corresponding functions.
    for caller in &graph.nodes {
        let Some(id) = caller.item else { continue };
        let side = caller.site.side;
        let Some(other) = graph.roots[id]
            .iter()
            .map(|&i| &graph.nodes[i])
            .find(|n| n.site.side != side)
        else {
            continue;
        };
        for link in &caller.dependencies {
            if link.kind != "calls"
                || !items[id]
                    .spans
                    .iter()
                    .any(|l| l.side == side && l.start <= link.line && link.line < l.end)
            {
                continue;
            }
            let target = &graph.nodes[link.to];
            let Some(t) = target.item else { continue };
            if items[t].kind != ["Removed definition", "New definition"][side] || items[t].refactoring.is_some() {
                continue;
            }
            for m in &views.map.changes {
                let (fragment, body) = if side == 1 { (&m.old, &m.new) } else { (&m.new, &m.old) };
                if fragment.file != other.site.path
                    || fragment.start <= other.site.start
                    || fragment.end > other.site.end
                    || body.file != target.site.path
                    || body.start < target.site.start
                    || body.end > target.site.end
                {
                    continue;
                }
                let kind = ["Possible inline", "Possible extraction"][side];
                items[t].kind = kind;
                items[t].refactoring = Some(format!("{kind} · {} in {}", target.name, caller.name));
                items[t].related.push((
                    "Transferred fragment".into(),
                    Location {
                        path: fragment.file.clone(),
                        side: 1 - side,
                        start: fragment.start,
                        end: fragment.end,
                    },
                ));
                edges[t].push(m.id);
                edges[m.id].push(t);
                break;
            }
        }
    }
}
