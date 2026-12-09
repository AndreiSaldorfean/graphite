//! Display rows for a tree-diff `FileView`: aligned blocks expanded into one
//! row per screen line, the shorter side padded with filler.

use tree_diff::view::FileView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Ws,
    Chg,
    Fmt,
    Mov,
    /// header band above a cross-file move
    PeerHead,
}

impl Kind {
    fn parse(k: &str) -> Kind {
        match k {
            "ws" => Kind::Ws,
            "chg" => Kind::Chg,
            "fmt" => Kind::Fmt,
            "mov" => Kind::Mov,
            _ => Kind::Eq,
        }
    }

    pub fn changed(self) -> bool {
        matches!(self, Kind::Chg | Kind::Fmt | Kind::Mov | Kind::PeerHead)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// line on the old / new side (None: filler)
    pub o: Option<usize>,
    pub n: Option<usize>,
    pub k: Kind,
    pub block: usize,
    pub change: Option<usize>,
    /// rows of a cross-file move: index into `view.peers`
    pub peer: Option<usize>,
    /// line of the peer file drawn on the side the move left empty
    pub pl: Option<usize>,
}

pub fn build(view: &FileView) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, b) in view.blocks.iter().enumerate() {
        let k = Kind::parse(b.k);
        if let (Kind::Mov, Some(pi)) = (k, b.peer)
            && let Some(p) = view.peers.get(pi)
            && let Some(local) = b.o.or(b.n)
        {
            let local_is_old = b.o.is_some();
            // the whole move is in this block: include peer-only rows too
            let whole = p.local[0] >= local[0] && p.local[1] <= local[1];
            rows.push(Row { o: None, n: None, k: Kind::PeerHead, block: i, change: b.change, peer: Some(pi), pl: None });
            for &[l, pl] in &p.rows {
                let keep = match l {
                    None => whole,
                    Some(l) => l >= local[0] && l < local[1],
                };
                if keep {
                    let (o, n) = if local_is_old { (l, None) } else { (None, l) };
                    rows.push(Row { o, n, k, block: i, change: b.change, peer: Some(pi), pl });
                }
            }
            continue;
        }
        let len = |r: Option<[usize; 2]>| r.map_or(0, |r| r[1] - r[0]);
        let line = |r: Option<[usize; 2]>, j: usize| r.filter(|r| j < r[1] - r[0]).map(|r| r[0] + j);
        for j in 0..len(b.o).max(len(b.n)) {
            rows.push(Row { o: line(b.o, j), n: line(b.n, j), k, block: i, change: b.change, peer: None, pl: None });
        }
    }
    rows
}

/// Row indices where a run of changes starts (for `]c` / `[c`).
pub fn change_starts(rows: &[Row]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut prev_block = usize::MAX;
    for (i, r) in rows.iter().enumerate() {
        if r.k.changed() && r.block != prev_block {
            // adjacent change blocks (e.g. mov right after chg) are one stop
            let contiguous = i > 0 && r.k != Kind::PeerHead && matches!(rows[i - 1].k, Kind::Chg | Kind::Mov | Kind::Fmt);
            if !contiguous {
                out.push(i);
            }
        }
        prev_block = r.block;
    }
    out
}
