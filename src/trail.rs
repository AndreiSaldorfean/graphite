//! The way back from following blame: the places a line was blamed from and
//! the commits that opened, like a browser's back and forward.

use git2::Oid;

use crate::app::{CompareTab, FileSel, Page, State};

/// Places kept at most.
const LIMIT: usize = 100;

/// A line of a diff on a page, to find it that way again.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    page: Page,
    commit: Option<Oid>,
    file: FileSel,
    /// side and line of the cursor
    at: (usize, usize),
    /// the first row on screen; None: the line in the middle
    top: Option<f32>,
    /// what the Compare page compared, and its tab
    compare: Option<(String, String, CompareTab)>,
    /// the Review page's tab
    review: crate::review::Sub,
}

impl Spot {
    /// The same diff, wherever in it.
    fn same_diff(&self, o: &Spot) -> bool {
        self.page == o.page && self.file == o.file
    }

    pub fn label(&self) -> String {
        let name = self.file.path.rsplit('/').next().unwrap_or_default();
        let whose = self.commit.map_or_else(|| format!("{:?}", self.page), |id| id.to_string()[..8].to_string());
        format!("{name}, line {} ({whose})", self.at.1 + 1)
    }
}

#[derive(Default)]
pub struct Trail {
    spots: Vec<Spot>,
    /// the one last gone to
    at: usize,
}

impl Trail {
    pub fn is_empty(&self) -> bool {
        self.spots.is_empty()
    }

    /// Goes from one place to a new one; what was ahead is forgotten.
    fn follow(&mut self, from: Spot, to: Spot) {
        let here = self.spots.get(self.at).is_some_and(|s| s.same_diff(&from));
        self.spots.truncate(if here { self.at } else { self.at + 1 });
        self.spots.extend([from, to]);
        let extra = self.spots.len().saturating_sub(LIMIT);
        self.spots.drain(..extra);
        self.at = self.spots.len() - 1;
    }

    /// Where a step back (or forward) leads from `now`. From somewhere else
    /// than the place last gone to, back is that place.
    pub fn next(&self, now: Option<&Spot>, back: bool) -> Option<&Spot> {
        self.spots.get(self.index(now, back)?)
    }

    fn index(&self, now: Option<&Spot>, back: bool) -> Option<usize> {
        let here = self.spots.get(self.at).is_some_and(|s| now.is_some_and(|n| s.same_diff(n)));
        match (back, here) {
            (true, false) => Some(self.at),
            (true, true) => self.at.checked_sub(1),
            (false, _) => Some(self.at + 1),
        }
        .filter(|&i| i < self.spots.len())
    }

    fn step(&mut self, now: Option<Spot>, back: bool) -> Option<Spot> {
        let to = self.index(now.as_ref(), back)?;
        // as it is now, not as it was come to
        if let Some(n) = now.filter(|n| n.same_diff(&self.spots[self.at])) {
            self.spots[self.at] = n;
        }
        self.at = to;
        Some(self.spots[to].clone())
    }
}

impl State {
    /// The diff on show, and where in it the cursor is.
    pub fn spot(&self) -> Option<Spot> {
        let (file, d) = self.diff.as_ref()?;
        // on another page, or not this file any more
        if self.file.as_ref() != Some(file) || self.shows_map() {
            return None;
        }
        Some(Spot {
            page: self.page,
            commit: self.commit,
            file: file.clone(),
            at: d.cursor(),
            top: d.scroll_rows(),
            compare: self.compare.as_ref().filter(|_| self.page == Page::Compare).map(|c| (c.old_name.clone(), c.new_name.clone(), self.compare_tab)),
            review: self.review.sub,
        })
    }

    /// Opens the commit behind a blamed line in the History, at that line.
    pub fn follow_blame(&mut self, from: (usize, usize), commit: Oid, path: &str, line: usize) {
        let Some(mut spot) = self.spot() else { return };
        spot.at = from;
        self.show_in_history(commit);
        if self.commit != Some(commit) {
            return; // it couldn't be read, and that's on the status bar
        }
        self.open_at(commit, path, 1, line);
        let Some(file) = self.file.clone() else { return };
        let to = Spot { page: self.page, commit: Some(commit), file, at: (1, line), top: None, compare: None, review: self.review.sub };
        self.trail.follow(spot, to);
    }

    /// Back to where a line was blamed from, or forward again.
    pub fn step_trail(&mut self, back: bool) {
        let now = self.spot();
        let Some(to) = self.trail.step(now, back) else { return };
        self.go(to.page);
        match to.page {
            Page::Compare => {
                if let Some((old, new, tab)) = &to.compare {
                    if self.compare.as_ref().is_none_or(|c| (&c.old_name, &c.new_name) != (old, new)) {
                        self.compare_revs(old, new);
                    }
                    self.show_compare_tab(*tab);
                }
            }
            Page::Review => self.review.sub = to.review,
            _ => {}
        }
        if let Some(id) = to.commit {
            if to.page == Page::History {
                self.show_in_history(id);
            } else {
                self.pick_commit(id);
            }
        }
        self.open(to.file.clone());
        self.pending_goto = Some((to.file.path, to.at.0, to.at.1));
        self.pending_top = to.top;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::analysis::Source;

    fn spot(path: &str, line: usize) -> Spot {
        Spot { page: Page::History, commit: None, file: FileSel { source: Source::Unstaged, path: path.into() }, at: (1, line), top: None, compare: None, review: crate::review::Sub::Commits }
    }

    #[test]
    fn back_and_forward() {
        let mut t = Trail::default();
        assert_eq!(t.step(None, true), None);
        t.follow(spot("a", 1), spot("b", 2));
        // the cursor moved before blaming again: that's where to come back to
        t.follow(spot("b", 5), spot("c", 3));
        assert_eq!(t.next(Some(&spot("c", 3)), false), None);
        assert_eq!(t.step(Some(spot("c", 9)), true), Some(spot("b", 5)));
        assert_eq!(t.step(Some(spot("b", 5)), true), Some(spot("a", 1)));
        assert_eq!(t.step(Some(spot("a", 1)), true), None);
        assert_eq!(t.step(Some(spot("a", 1)), false), Some(spot("b", 5)));
        assert_eq!(t.step(Some(spot("b", 5)), false), Some(spot("c", 9)));
        // wandered off: back is the last place, not the one before it
        assert_eq!(t.step(Some(spot("x", 0)), true), Some(spot("c", 9)));
        assert_eq!(t.step(None, true), Some(spot("c", 9)));
        // a new way forgets the one ahead
        t.step(Some(spot("c", 9)), true);
        t.follow(spot("b", 6), spot("d", 0));
        assert_eq!(t.spots, [spot("a", 1), spot("b", 6), spot("d", 0)]);
        for i in 0..200 {
            t.follow(spot("d", i), spot("d", i + 1));
        }
        assert!(t.spots.len() <= LIMIT && t.at == t.spots.len() - 1);
    }
}
