//! Functions renamed or given another signature on only one side of a
//! conflict: a menu in the merge editor lists them and scrolls both sides
//! there. It compares the two inputs and never touches the result.
use crate::diff::{
    analysis::Views,
    map::{FileMap, MapChange},
    model::{Block, FileView},
};
use eframe::egui::Ui;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub(super) struct Between {
    pending: Option<Receiver<Views>>,
    found: Vec<MapChange>,
    /// the lines to scroll to (incoming, current)
    pub picked: Option<[usize; 2]>,
}

impl Between {
    pub fn new(path: &str, incoming: Option<String>, current: Option<String>) -> Self {
        let path = path.to_owned();
        let pending = match (incoming, current) {
            (Some(a), Some(b))
                if a != b && a.len().max(b.len()) <= 2 * 1024 * 1024 && crate::syntax::language(&path).is_some() =>
            {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(compare(path, &a, &b));
                });
                Some(rx)
            }
            _ => None,
        };
        Self { pending, found: Vec::new(), picked: None }
    }

    /// "Refactorings 2 ▾", if there are any.
    pub fn menu(&mut self, ui: &mut Ui) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(v) => self.found = v.map.changes,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
            self.pending = None;
        }
        if self.found.is_empty() {
            return;
        }
        let button = ui.menu_button(format!("Refactorings {} ▾", self.found.len()), |ui| {
            for c in &self.found {
                if ui.button(label(c)).clicked() {
                    self.picked = Some([c.old.start, c.new.start]);
                    ui.close();
                }
            }
        });
        button.response.on_hover_text("Functions that have another name or signature in Incoming than in Current. Pick one to see it on both sides.");
    }
}

fn label(c: &MapChange) -> String {
    let name = |n: &Option<String>| n.clone().unwrap_or_default();
    let (a, b) = (name(&c.old_what), name(&c.what));
    if a == b { format!("{}: {b}", c.kind.title()) } else { format!("{}: {a} → {b}", c.kind.title()) }
}

fn compare(path: String, incoming: &str, current: &str) -> Views {
    let [a, b] = [incoming, current].map(|s| s.split_inclusive('\n').collect::<Vec<_>>());
    let blocks = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &a,
        &b,
        Some(Instant::now() + Duration::from_millis(40)),
    )
    .into_iter()
    .map(|op| {
        let (kind, old, new) = op.as_tag_tuple();
        let span = |r: std::ops::Range<usize>| (!r.is_empty()).then_some([r.start, r.end]);
        Block {
            k: if kind == similar::DiffTag::Equal { "eq" } else { "chg" },
            o: span(old),
            n: span(new),
            change: None,
        }
    })
    .collect();
    let lines = |s: &str| s.lines().map(|l| vec![(l.to_owned(), "eq", "")]).collect();
    let file = FileView {
        language: crate::syntax::language(&path),
        old_path: Some(path.clone()),
        new_path: Some(path),
        status: "modified",
        old_lines: lines(incoming),
        new_lines: lines(current),
        blocks,
        annotations: Vec::new(),
        no_lf: [incoming, current].map(|s| !s.ends_with('\n')),
        cr: [a, b].map(|lines| lines.iter().map(|s| s.ends_with("\r\n")).collect()),
    };
    let files = vec![file];
    let mut v = Views {
        old_label: "Incoming".into(),
        new_label: "Current".into(),
        map: FileMap::of(&files, &[]),
        files,
        marks: Default::default(),
    };
    crate::diff::refactorings::find(&mut v);
    v
}

#[test]
fn compares_the_two_sides_of_a_conflict() {
    let v = compare(
        "main.rs".into(),
        "fn incoming(){ work(); }\n",
        "fn current(){ work(); }\n",
    );
    assert_eq!(v.map.changes.iter().map(label).collect::<Vec<_>>(), ["Renamed: incoming → current"]);
}
