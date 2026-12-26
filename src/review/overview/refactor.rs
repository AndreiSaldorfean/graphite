//! Pair only unique candidates. The original source ranges remain separate
//! so even a wrong hypothesis can be inspected or ignored.
use super::{Location, Overview, Source, Views};
use crate::diff::raid::Change;
use std::collections::{HashMap, HashSet};

pub(super) fn classify(
    sources: &[Source],
    views: &Views,
    result: &mut Overview,
    edges: &mut [Vec<usize>],
) -> Vec<Change> {
    let mut operations = Vec::new();
    let items = &mut result.items;
    for m in &views.map.changes {
        items[m.id].mechanical = m.identical == Some(true);
    }
    let mut exact = HashMap::<_, [Vec<_>; 2]>::new();
    let mut places = HashMap::<_, [Vec<_>; 2]>::new();
    let mut funcs = Vec::new();
    for s in sources.iter().take_while(|s| !s.outside) {
        for (f, &owner) in s.functions.iter().zip(&s.owners) {
            let node = funcs.len();
            funcs.push(f);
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
        let ([(sa, fa, x, u)], [(sb, fb, y, v)]) = (a.as_slice(), b.as_slice()) else {
            continue;
        };
        if fa.qualified == fb.qualified && sa.path == sb.path {
            continue;
        }
        // Git may align an unchanged method and show only edits to
        // surrounding class boundaries. Still index the scope transfer.
        if let (Some(x), Some(y)) = (*x, *y) {
            if x != y && (items[x].signatures[1].is_some() || items[y].signatures[0].is_some()) {
                continue;
            }
        } else if sa.path != sb.path || fa.name != fb.name || fa.qualified == fb.qualified {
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
        if let (Some(x), Some(y)) = (graph.nodes[*a].item, graph.nodes[*b].item)
            && x == y
            && items[x].movement.is_none()
            && graph.roots[x].len() == 2
            && let Some(label) = funcs[*a].binding_rename(funcs[*b])
        {
            operations.push(Change::pair(
                label.clone(),
                &graph.nodes[*a].site,
                &graph.nodes[*b].site,
                true,
            ));
            items[x].refactoring = Some(label);
            items[x].mechanical = true;
        }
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
    // If both signatures survive except for the declared name, similar
    // bodies can identify a move with edits even without a visible caller.
    // Only compare unique candidates, and never hide these edits.
    for &(a, b, _) in &pairs {
        paired.extend([a, b]);
    }
    let mut signatures = HashMap::<_, [Vec<usize>; 2]>::new();
    for (i, f) in funcs.iter().enumerate() {
        let n = &graph.nodes[i];
        let side = n.site.side;
        if paired.contains(&i)
            || f.global
            || !(24..=8192).contains(&f.body.len())
            || !n
                .item
                .is_some_and(|id| items[id].kind == ["Removed definition", "New definition"][side])
        {
            continue;
        }
        let Some((before, _)) = &f.declaration else { continue };
        let Some(suffix) = f.signature.get(before.trim_start().len() + f.name.len()..) else {
            continue;
        };
        signatures
            .entry((crate::syntax::language(&n.site.path), before.trim_start(), suffix))
            .or_default()[side]
            .push(i);
    }
    for [old, new] in signatures.values() {
        if let ([a], [b]) = (old.as_slice(), new.as_slice())
            && funcs[*a].body != funcs[*b].body
            && similar::TextDiff::configure()
                .timeout(std::time::Duration::from_millis(3))
                .diff_words(&funcs[*a].body, &funcs[*b].body)
                .ratio()
                >= 0.8
        {
            pairs.push((*a, *b, false));
        }
    }
    pairs.sort_unstable();
    for (u, v, clean) in pairs {
        let (a, b) = (&graph.nodes[u], &graph.nodes[v]);
        let owner = |i: usize| funcs[i].qualified.rsplit("::").nth(1);
        let moved = a.site.path != b.site.path || owner(u) != owner(v);
        let action = match (funcs[u].name != funcs[v].name, moved, clean) {
            (false, true, true) if owner(v).is_some() && funcs[u].superclass.as_deref() == owner(v) => {
                "Possible pull up"
            }
            (false, true, true) if owner(u).is_some() && funcs[v].superclass.as_deref() == owner(u) => {
                "Possible push down"
            }
            (true, true, true) => "Move and rename",
            (true, false, true) => "Rename",
            (false, _, true) => "Move",
            _ => "Possible replacement with edits",
        };
        let label = format!("{action} · {} → {}", a.name, b.name);
        operations.push(Change::pair(label.clone(), &a.site, &b.site, clean));
        let (Some(x), Some(y)) = (a.item, b.item) else { continue };
        let changes = if clean {
            Vec::new()
        } else {
            residual(funcs[u], funcs[v], &a.site, &b.site)
        };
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
            item.residual = changes.clone();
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
            let introduced = items[t].kind == ["Removed definition", "New definition"][side]
                || (items[t].movement.is_some()
                    && places
                        .get(&(crate::syntax::language(&target.site.path), &target.name))
                        .is_some_and(|p| p[1 - side].is_empty() && p[side].len() == 1));
            if !introduced || items[t].refactoring.is_some() {
                continue;
            }
            for m in &views.map.changes {
                let (fragment, body) = if side == 1 { (&m.old, &m.new) } else { (&m.new, &m.old) };
                if fragment.file != other.site.path
                    || fragment.start < other.site.start
                    // A simultaneous signature edit can grow a Git move
                    // over the declaration. Require interior lines as well.
                    || (fragment.start==other.site.start &&
                        (fragment.end<=fragment.start+1 || body.end<=target.site.start+1))
                    || fragment.end > other.site.end
                    || body.file != target.site.path
                    || body.start < target.site.start
                    || body.end > target.site.end
                {
                    continue;
                }
                let kind = ["Possible inline", "Possible extraction"][side];
                items[t].kind = kind;
                let label = format!("{kind} · {} in {}", target.name, caller.name);
                let mut op = if side == 1 {
                    Change::pair(label.clone(), &other.site, &caller.site, false)
                } else {
                    Change::pair(label.clone(), &caller.site, &other.site, false)
                };
                op.companion = Some(target.site.clone());
                operations.push(op);
                items[t].refactoring = Some(label);
                items[t].related.push((
                    "Transferred fragment".into(),
                    Location {
                        path: fragment.file.clone(),
                        side: 1 - side,
                        start: fragment.start.max(other.site.start + 1),
                        end: fragment.end,
                    },
                ));
                edges[t].push(m.id);
                edges[m.id].push(t);
                break;
            }
        }
    }
    for (i, item) in items.iter().enumerate() {
        if item.kind != "Signature changed" || item.refactoring.is_some() {
            continue;
        }
        let roots = &graph.roots[i];
        let site = |side| roots.iter().map(|&id| &graph.nodes[id].site).find(|s| s.side == side);
        if let (Some(old), Some(new)) = (site(0), site(1)) {
            operations.push(Change::pair(
                format!("Change signature · {}", item.title),
                old,
                new,
                false,
            ));
        }
    }
    operations
}

// Align definitions after masking only the function name. Keep the original
// line on each side so every preview can navigate to the unmodified snapshot.
fn residual(old: &super::Function, new: &super::Function, a: &Location, b: &Location) -> Vec<(Location, String)> {
    let (Some((ap, asuf)), Some((bp, bsuf))) = (&old.declaration, &new.declaration) else {
        return vec![];
    };
    let (left, right) = (format!("{ap}{}{asuf}", old.name), format!("{bp}{}{bsuf}", new.name));
    let lines = [left.lines().collect::<Vec<_>>(), right.lines().collect::<Vec<_>>()];
    let (lhs, rhs) = (format!("{ap}<name>{asuf}"), format!("{bp}<name>{bsuf}"));
    let diff = similar::TextDiff::configure()
        .timeout(std::time::Duration::from_millis(10))
        .diff_lines(&lhs, &rhs);
    diff.iter_all_changes()
        .filter_map(|change| {
            let (site, line) = match change.tag() {
                similar::ChangeTag::Equal => return None,
                similar::ChangeTag::Delete => (a, change.old_index()?),
                similar::ChangeTag::Insert => (b, change.new_index()?),
            };
            let start = site.start + line;
            let text = lines[site.side].get(line)?.chars().take(240).collect();
            Some((
                Location {
                    start,
                    end: start + 1,
                    ..site.clone()
                },
                text,
            ))
        })
        .take(12)
        .collect()
}
