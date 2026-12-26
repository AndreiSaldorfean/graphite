//! Compare user-supplied observations. Only explicit imports, never a test runner.
use anyhow::{Result, ensure};
use git2::Oid;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Report {
    revision: String,
    harness: String,
    environment: String,
    cases: Vec<Case>,
}
#[derive(Deserialize, Clone, Debug)]
pub struct Case {
    test: String,
    input: String,
    pub status: String,
    pub output: String,
    pub run: String,
    #[serde(default)]
    flaky: bool,
}
pub struct Observation {
    pub test: String,
    pub input: String,
    pub pair: [Option<Case>; 2],
    pub verdict: &'static str,
}

#[derive(Default)]
pub struct Import {
    pub text: String,
    pub observations: Vec<Observation>,
    pub message: String,
}

impl Import {
    pub fn compare(&mut self, ids: [Oid; 2]) {
        self.observations.clear();
        match compare(&self.text, ids) {
            Ok(rows) => {
                self.message = format!("{} cases · supplied observations for this comparison only", rows.len());
                self.observations = rows;
            }
            Err(e) => self.message = format!("Cannot compare runs · {e}"),
        }
    }
}

fn indexed(cases: Vec<Case>) -> Result<BTreeMap<(String, String), Case>> {
    let mut map = BTreeMap::new();
    for c in cases {
        ensure!(
            !c.test.trim().is_empty() && !c.run.trim().is_empty() && !c.status.trim().is_empty(),
            "missing test, status or run ID"
        );
        let key = (c.test.clone(), c.input.clone());
        ensure!(map.insert(key, c).is_none(), "duplicate test and input");
    }
    Ok(map)
}

fn compare(text: &str, ids: [Oid; 2]) -> Result<Vec<Observation>> {
    ensure!(text.len() <= 1024 * 1024, "paste at most 1 MiB");
    let [base, head]: [Report; 2] = serde_json::from_str(text)?;
    ensure!(
        base.revision == ids[0].to_string() && head.revision == ids[1].to_string(),
        "expected merge base and branch head, in order"
    );
    ensure!(
        !base.harness.trim().is_empty()
            && !base.environment.trim().is_empty()
            && base.harness == head.harness
            && base.environment == head.environment,
        "incompatible harness or environment"
    );
    let mut a = indexed(base.cases)?;
    let mut b = indexed(head.cases)?;
    let keys: BTreeSet<_> = a.keys().chain(b.keys()).cloned().collect();
    ensure!(!keys.is_empty(), "no test cases");
    Ok(keys
        .into_iter()
        .map(|key| {
            let pair = [a.remove(&key), b.remove(&key)];
            let verdict = match &pair {
                [None, _] => "Missing base run",
                [_, None] => "Missing head run",
                [Some(a), Some(b)] if a.flaky || b.flaky => "Flaky · inconclusive",
                [Some(a), Some(b)] if a.status != b.status => "Status changed",
                [Some(a), Some(b)] if a.output != b.output => "Output changed",
                _ => "Same observation",
            };
            Observation {
                test: key.0,
                input: key.1,
                pair,
                verdict,
            }
        })
        .collect())
}

pub fn example(ids: [Oid; 2]) -> String {
    let reports=ids.map(|id|serde_json::json!({"revision":id.to_string(),"environment":"replace","harness":"replace","cases":[{"test":"replace","input":"","status":"","output":"","run":""}]}));
    serde_json::to_string_pretty(&reports).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_only_compatible_observations() {
        let ids = [Oid::ZERO_SHA1, Oid::from_bytes(&[1; 20]).unwrap()];
        let mut v: serde_json::Value = serde_json::from_str(&example(ids)).unwrap();
        for r in v.as_array_mut().unwrap() {
            r["cases"][0]["run"] = "build".into();
            r["cases"][0]["status"] = "pass".into();
        }
        let verdict = |v: &serde_json::Value| compare(&v.to_string(), ids).unwrap()[0].verdict;
        assert_eq!(verdict(&v), "Same observation");
        v[1]["cases"][0]["output"] = "new".into();
        assert_eq!(verdict(&v), "Output changed");
        v[1]["cases"][0]["status"] = "fail".into();
        assert_eq!(verdict(&v), "Status changed");
        v[1]["cases"][0]["flaky"] = true.into();
        assert_eq!(verdict(&v), "Flaky · inconclusive");
        v[1]["cases"][0]["input"] = "different".into();
        assert_eq!(compare(&v.to_string(), ids).unwrap().len(), 2);
        assert!(compare(&v.to_string(), [ids[1], ids[0]]).is_err());
        v[1]["environment"] = "other".into();
        assert!(compare(&v.to_string(), ids).is_err());
    }
}
