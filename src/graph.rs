//! Lane layout for the commit graph.
//!
//! Commits arrive newest first with children before parents. Each lane holds
//! the commit it is waiting for; a commit takes the first lane waiting for it
//! (others waiting for it merge in), then its first parent continues in that
//! lane and further parents get lanes of their own.

use git2::Oid;

/// Where one commit sits and which lines to draw on its row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// the commit's lane
    pub lane: usize,
    /// lines from the top edge of the row to its dot or straight through:
    /// (lane at the top, lane at the dot / bottom)
    pub edges_in: Vec<(usize, usize)>,
    /// lines from the dot or straight through to the bottom edge
    pub edges_out: Vec<(usize, usize)>,
    /// lanes in use after this row (for the column width)
    pub width: usize,
}

pub fn layout(commits: &[(Oid, Vec<Oid>)]) -> Vec<Row> {
    let mut lanes: Vec<Option<Oid>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for (id, parents) in commits {
        let waiting: Vec<usize> = (0..lanes.len()).filter(|&l| lanes[l] == Some(*id)).collect();
        let lane = match waiting.first() {
            Some(&l) => l,
            None => free_lane(&mut lanes),
        };

        let mut edges_in = Vec::new();
        for (l, w) in lanes.iter().enumerate() {
            match w {
                Some(w) if w == id => edges_in.push((l, lane)),
                Some(_) => edges_in.push((l, l)),
                None => {}
            }
        }
        for &l in &waiting {
            lanes[l] = None;
        }

        let mut edges_out = Vec::new();
        for (l, w) in lanes.iter().enumerate() {
            if w.is_some() {
                edges_out.push((l, l));
            }
        }
        for (k, p) in parents.iter().enumerate() {
            // a parent another lane already waits for: join that lane
            let target = match lanes.iter().position(|w| *w == Some(*p)) {
                Some(l) => l,
                None if k == 0 => {
                    lanes[lane] = Some(*p);
                    lane
                }
                None => {
                    let l = free_lane(&mut lanes);
                    lanes[l] = Some(*p);
                    l
                }
            };
            edges_out.push((lane, target));
        }
        while lanes.last() == Some(&None) {
            lanes.pop();
        }
        rows.push(Row { lane, edges_in, edges_out, width: lanes.len().max(lane + 1) });
    }
    rows
}

fn free_lane(lanes: &mut Vec<Option<Oid>>) -> usize {
    match lanes.iter().position(|w| w.is_none()) {
        Some(l) => l,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).unwrap()
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let rows = layout(&[(oid(3), vec![oid(2)]), (oid(2), vec![oid(1)]), (oid(1), vec![])]);
        assert!(rows.iter().all(|r| r.lane == 0));
        assert_eq!(rows[2].edges_out, vec![]);
    }

    #[test]
    fn merge_opens_and_closes_a_lane() {
        // 4 merges 3 (main) and 2 (branch); both come from 1
        let rows = layout(&[
            (oid(4), vec![oid(3), oid(2)]),
            (oid(3), vec![oid(1)]),
            (oid(2), vec![oid(1)]),
            (oid(1), vec![]),
        ]);
        assert_eq!(rows.iter().map(|r| r.lane).collect::<Vec<_>>(), vec![0, 0, 1, 0]);
        assert_eq!(rows[0].edges_out, vec![(0, 0), (0, 1)]);
        // the branch joins main's lane at the fork point
        assert_eq!(rows[2].edges_out, vec![(0, 0), (1, 0)]);
        assert_eq!(rows[3].edges_in, vec![(0, 0)]);
    }
}
