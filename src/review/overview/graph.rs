//! Edges point from a dependent to a dependency. Reverse traversal
//! answers "what may be affected?" without crossing revisions.
use super::{Location, Overview, Source};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub roots: Vec<Vec<usize>>,
}
pub struct Node {
    pub name: String,
    pub site: Location,
    pub item: Option<usize>,
    pub preview: String,
    pub test: bool,
    pub outside: bool,
    pub dependencies: Vec<Link>,
    pub dependents: Vec<Link>,
}
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub to: usize,
    pub kind: &'static str,
    pub line: usize,
}
#[derive(Debug)]
pub struct Step {
    pub node: usize,
    pub depth: usize,
    pub parent: Option<(usize, Link)>,
}

impl Graph {
    pub fn links(&self, id: usize, impact: bool) -> &[Link] {
        let n = &self.nodes[id];
        if impact { &n.dependents } else { &n.dependencies }
    }

    // One shortest path per reachable definition. Renderers can still inspect
    // every adjacent edge, including back edges and diamond joins.
    pub fn walk(&self, start: usize, impact: bool) -> Vec<Step> {
        let mut seen = HashSet::from([start]);
        let mut pending = VecDeque::from([Step {
            node: start,
            depth: 0,
            parent: None,
        }]);
        let mut steps = Vec::new();
        while let Some(step) = pending.pop_front() {
            for &link in self.links(step.node, impact) {
                if seen.insert(link.to) {
                    pending.push_back(Step {
                        node: link.to,
                        depth: step.depth + 1,
                        parent: Some((step.node, link)),
                    });
                }
            }
            steps.push(step);
        }
        steps
    }
    fn connect(&mut self, from: usize, to: usize, kind: &'static str, line: usize) {
        self.nodes[from].dependencies.push(Link { to, kind, line });
        self.nodes[to].dependents.push(Link { to: from, kind, line });
    }
}

pub(super) fn index(sources: &[Source], result: &mut Overview, groups: &mut [Vec<usize>]) {
    let mut graph = Graph {
        roots: vec![vec![]; result.items.len()],
        ..Default::default()
    };
    let mut defs = HashMap::new();
    let mut functions = vec![];
    for s in sources {
        let lang = crate::syntax::language(&s.path);
        for (f, &owner) in s.functions.iter().zip(&s.owners) {
            let id = graph.nodes.len();
            let site = Location {
                side: s.side,
                path: s.path.clone(),
                start: f.start,
                end: f.end,
            };
            if let Some(i) = owner {
                graph.roots[i].push(id);
            }
            graph.nodes.push(Node {
                name: f.qualified.clone(),
                site,
                item: owner,
                preview: f.preview.clone(),
                test: f.test,
                outside: s.outside,
                dependencies: vec![],
                dependents: vec![],
            });
            functions.push((s, f));
            let qualified = f.qualified.rsplit_once("::").map(|(prefix, _)| {
                prefix
                    .rfind("::")
                    .map_or(f.qualified.as_str(), |pos| &f.qualified[pos + 2..])
            });
            let on_value = f.method.then(|| format!(".{}", f.name));
            for name in std::iter::once(f.name.as_str()).chain(qualified).chain(on_value.as_deref()) {
                defs.entry((s.side, lang, f.global, name.to_owned()))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
            }
        }
    }
    let mut ambiguous = HashSet::new();
    for (from, (s, f)) in functions.into_iter().enumerate() {
        let lang = crate::syntax::language(&s.path);
        let calls = f.calls.iter().map(|(n, l)| (n, *l, false, false));
        let accesses = f.accesses.iter().map(|(n, l, w)| (n, *l, true, *w));
        for (name, line, global, write) in calls.chain(accesses) {
            let key = (s.side, lang, global, name.clone());
            let Some(dest) = defs.get(&key) else { continue };
            let Some(to) = *dest else {
                ambiguous.insert(key);
                continue;
            };
            if write {
                graph.connect(to, from, "written by", line);
            } else {
                graph.connect(from, to, if global { "reads" } else { "calls" }, line);
            }
        }
    }
    result.ambiguous = ambiguous.len();
    for n in &graph.nodes {
        for edge in &n.dependencies {
            let other = &graph.nodes[edge.to];
            if let (Some(a), Some(b)) = (n.item, other.item)
                && a != b
            {
                groups[a].push(b);
                groups[b].push(a);
            }
            if edge.kind != "calls" {
                continue;
            }
            if n.item == other.item {
                continue;
            }
            if let Some(id) = other.item
                && !n.outside
            {
                let role = if n.test { "Possible test" } else { "Possible caller" };
                let loc = Location {
                    start: edge.line,
                    end: edge.line + 1,
                    ..n.site.clone()
                };
                result.items[id].related.push((format!("{role} · {}", n.name), loc));
                if let Some(caller) = n.item {
                    result.items[caller]
                        .related
                        .push((format!("May call {}", other.name), other.site.clone()));
                }
            }
            if let Some(id) = other.item
                && n.item.is_none()
                && n.outside
            {
                let role = if n.test { "test" } else { "caller" };
                result.items[id].outside.push(format!(
                    "Possible {role} · {}  {}\n{}",
                    n.name,
                    n.site.label(),
                    n.preview
                ));
            }
        }
        // A shared variable may be unchanged even when both its writers
        // and readers changed. Connect these edits without a quadratic join.
        let mut writes = n
            .dependencies
            .iter()
            .filter(|l| l.kind == "written by")
            .filter_map(|l| graph.nodes[l.to].item);
        if let Some(first) = writes.next() {
            for id in writes.chain(
                n.dependents
                    .iter()
                    .filter(|l| l.kind == "reads")
                    .filter_map(|l| graph.nodes[l.to].item),
            ) {
                if id != first {
                    groups[first].push(id);
                    groups[id].push(first);
                }
            }
        }
    }
    result.graph = graph;
}

#[derive(Default)]
pub struct Browser {
    pub open: bool,
    pub dependencies: bool,
    pub item: Option<usize>,
    pub history: Vec<usize>,
    pub steps: Vec<Step>,
    pub selected: usize,
}
impl Browser {
    pub fn reset(&mut self, g: &Graph, id: usize) {
        self.history.clear();
        self.item = Some(id);
        self.steps.clear();
        let roots = &g.roots[id];
        if let Some(&node) = roots
            .iter()
            .find(|&&n| g.nodes[n].site.side == 1)
            .or_else(|| roots.first())
        {
            self.focus(g, node);
        }
    }
    pub fn focus(&mut self, g: &Graph, id: usize) {
        if self.history.last() != Some(&id) {
            self.history.push(id);
        }
        self.steps = g.walk(id, !self.dependencies);
        self.selected = 0;
    }
}
