//! The conflict editor compares its immutable incoming/current inputs.
//! No operation reads or writes the editable resolution.
use crate::diff::{
    analysis::Views,
    map::FileMap,
    model::{Block, FileView},
    raid::{Index, Jump},
    raid_ui::Panel,
};
use eframe::egui::Ui;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub(super) struct Inputs {
    pending: Option<Receiver<Views>>,
    ready: Option<Views>,
    panel: Panel,
}

impl Inputs {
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
        Self {
            pending,
            ready: None,
            panel: Default::default(),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Jump> {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(v) => self.ready = Some(v),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                    return None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
            self.pending = None;
        }
        let v = self.ready.as_ref()?;
        if v.raid.changes.is_empty() {
            return None;
        }
        self.panel.show(ui, v, None, true)
    }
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
        raid: Index::default(),
    };
    v.raid = Index::build(&v);
    v
}

#[test]
fn raid_compares_conflict_inputs_only() {
    let v = compare(
        "main.rs".into(),
        "fn incoming(){ work(); }\n",
        "fn current(){ work(); }\n",
    );
    assert_eq!(v.raid.changes[0].title, "Rename · incoming → current");
    assert_eq!(v.raid.jump(&v, &v.raid.changes[0].pair[1]).unwrap().side, 1);
}
