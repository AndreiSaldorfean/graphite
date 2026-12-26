//! Which commits came in with which pull request, from the shape of the
//! history: a merged pull request brought in what its merge commit reaches
//! and the branch it went into did not have. Works offline.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::path::Path;

use git2::{Oid, Repository, Sort};

/// Commits read at most, newest first.
const LIMIT: usize = 100_000;

/// The pull request of each commit that came in by a merge commit. `number`
/// tells a merge commit's pull request from its hash and first line.
pub fn find(git_dir: &Path, number: impl Fn(Oid, &str) -> Option<u64>) -> Result<HashMap<Oid, u64>, git2::Error> {
    let repo = Repository::open(git_dir)?;
    let mut walk = repo.revwalk()?;
    // parents after children: `inside` relies on it
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    let _ = walk.push_head();
    walk.push_glob("refs/heads/*")?;
    walk.push_glob("refs/remotes/*")?;
    let (mut ids, mut parents, mut merges) = (Vec::new(), Vec::new(), Vec::new());
    for id in walk.take(LIMIT) {
        let c = repo.find_commit(id?)?;
        if c.parent_count() > 1
            && let Some(n) = number(c.id(), &String::from_utf8_lossy(c.summary_bytes().unwrap_or_default()))
        {
            merges.push((ids.len(), n));
        }
        ids.push(c.id());
        parents.push(c.parent_ids().collect::<Vec<_>>());
    }
    let at: HashMap<Oid, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let parents: Vec<Vec<usize>> = parents.iter().map(|p| p.iter().filter_map(|id| at.get(id).copied()).collect()).collect();
    let mut found = HashMap::new();
    // oldest first: a pull request merged into another's branch keeps its own
    for &(merge, n) in merges.iter().rev() {
        for i in inside(&parents, merge) {
            found.entry(ids[i]).or_insert(n);
        }
    }
    Ok(found)
}

/// The commits a merge brought in: reached from its other parents, but not
/// from its first. Commits are numbered children first.
fn inside(parents: &[Vec<usize>], merge: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let [first, others @ ..] = parents[merge].as_slice() else { return out };
    // commits waiting, by whether the first parent reaches them
    let mut had: HashMap<usize, bool> = HashMap::from([(*first, true)]);
    let mut queue = BinaryHeap::from([Reverse(*first)]);
    let mut new = 0;
    for &o in others {
        if let std::collections::hash_map::Entry::Vacant(e) = had.entry(o) {
            e.insert(false);
            queue.push(Reverse(o));
            new += 1;
        }
    }
    while new > 0
        && let Some(Reverse(i)) = queue.pop()
    {
        // all its children were here already, so this is final
        let old = had.remove(&i).unwrap_or(true);
        if !old {
            new -= 1;
            out.push(i);
        }
        for &p in &parents[i] {
            match had.get_mut(&p) {
                None => {
                    had.insert(p, old);
                    queue.push(Reverse(p));
                    new += usize::from(!old);
                }
                Some(h) if old && !*h => {
                    *h = true;
                    new -= 1;
                }
                Some(_) => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_merge_brings_in() {
        // 0 merges 2 into 1; 2 had merged 1's parent 4 in: 2-(3,4), 3-5, 1-4, 4-5
        let parents = [vec![1, 2], vec![4], vec![3, 4], vec![5], vec![5], vec![]];
        assert_eq!(inside(&parents, 0), [2, 3]);
        assert!(inside(&parents, 1).is_empty());
        // unrelated histories
        assert_eq!(inside(&[vec![1, 2], vec![], vec![3], vec![]], 0), [2, 3]);
    }

    #[test]
    fn a_nested_pull_request_keeps_its_commits() {
        let dir = std::env::temp_dir().join(format!("graphite-members-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = Repository::init(&dir).unwrap();
        let mut time = 0;
        let mut commit = |text: &str, parents: &[Oid]| {
            time += 60;
            let who = git2::Signature::new("t", "t@t", &git2::Time::new(time, 0)).unwrap();
            let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
            let parents: Vec<_> = parents.iter().map(|&p| repo.find_commit(p).unwrap()).collect();
            repo.commit(None, &who, &who, text, &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
        };
        let base = commit("base", &[]);
        let outer = commit("outer", &[base]);
        let inner = commit("inner", &[outer]);
        let m2 = commit("Merge pull request #2 from o/inner", &[outer, inner]);
        let direct = commit("direct", &[base]);
        let m1 = commit("Merge pull request #1 from o/outer", &[direct, m2]);
        repo.reference("refs/heads/x", m1, true, "").unwrap();
        let found = find(repo.path(), |_, s| super::super::Kind::GitHub.number_in(s).map(|(n, _)| n)).unwrap();
        assert_eq!(found, HashMap::from([(outer, 1), (m2, 1), (inner, 2)]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
