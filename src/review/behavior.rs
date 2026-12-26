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
    #[serde(default)]
    pub probes: Vec<Probe>,
}
#[derive(Deserialize, Clone, Debug)]
pub struct Probe {
    pub path: String,
    pub line: usize,
    pub name: String,
    pub values: Vec<i64>,
}
impl Probe {
    pub fn preview(&self) -> String {
        let n = self.values.len();
        if n == 0 {
            return "No hits".into();
        }
        let first = &self.values[..n.min(6)];
        if n <= 6 {
            format!("{first:?}")
        } else {
            format!("{first:?} … ({n} hits)")
        }
    }
}
pub struct Property {
    pub test: String,
    pub name: String,
    pub summaries: [String; 2],
}

fn describe(values: &[i64]) -> String {
    let Some(min) = values.iter().min() else {
        return "No hits".into();
    };
    let max = values.iter().max().unwrap();
    if values.len() == 1 {
        return format!("One sample · {min}");
    }
    if min == max {
        return format!("Constant {min} · {} hits", values.len());
    }
    let sign = if *min > 0 {
        "positive"
    } else if *max < 0 {
        "negative"
    } else if !values.contains(&0) {
        "nonzero"
    } else {
        "includes zero"
    };
    format!("{min} to {max} · {sign} · {} hits", values.len())
}

// Compare only matched, non-flaky cases. Never extrapolate from missing runs.
fn infer(rows: &[Observation]) -> Vec<Property> {
    let mut groups = BTreeMap::<_, [Vec<i64>; 2]>::new();
    for row in rows {
        let [Some(a), Some(b)] = &row.pair else { continue };
        if a.flaky || b.flaky || a.status != "pass" || b.status != "pass" {
            continue;
        }
        let new: BTreeMap<_, _> = b.probes.iter().map(|p| (&p.name, p)).collect();
        for lhs in &a.probes {
            let Some(rhs) = new.get(&lhs.name) else { continue };
            let pair = groups
                .entry((&row.test, &lhs.name, &lhs.path, lhs.line, &rhs.path, rhs.line))
                .or_default();
            pair[0].extend_from_slice(&lhs.values);
            pair[1].extend_from_slice(&rhs.values);
        }
    }
    groups
        .into_iter()
        .map(|((test, name, a, la, b, lb), values)| Property {
            test: test.clone(),
            name: format!("{name} · {a}:{la} → {b}:{lb}"),
            summaries: values.map(|v| describe(&v)),
        })
        .collect()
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
    pub properties: Vec<Property>,
    pub message: String,
}

impl Import {
    pub fn compare(&mut self, ids: [Oid; 2]) {
        self.observations.clear();
        self.properties.clear();
        match compare(&self.text, ids) {
            Ok(rows) => {
                self.message = format!("{} cases · supplied observations for this comparison only", rows.len());
                self.properties = infer(&rows);
                self.observations = rows;
            }
            Err(e) => self.message = format!("Cannot compare runs · {e}"),
        }
    }
}

fn indexed(cases: Vec<Case>) -> Result<BTreeMap<(String, String), Case>> {
    let mut map = BTreeMap::new();
    for mut c in cases {
        c.probes.sort_by(|a, b| a.name.cmp(&b.name));
        ensure!(
            !c.probes.windows(2).any(|p| p[0].name == p[1].name),
            "repeated probe name"
        );
        for p in &c.probes {
            ensure!(
                !p.name.trim().is_empty()
                    && !p.path.trim().is_empty()
                    && p.line > 0
                    && p.line <= u32::MAX as usize
                    && p.values.len() <= 4096,
                "invalid probe or too many hits"
            );
        }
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
                [Some(a), Some(b)]
                    if a.probes.len() != b.probes.len()
                        || a.probes.iter().zip(&b.probes).any(|(x, y)| x.name != y.name) =>
                {
                    "Probe sets differ"
                }
                [Some(a), Some(b)] if a.probes.iter().zip(&b.probes).any(|(x, y)| x.values != y.values) => {
                    "Runtime values changed"
                }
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
        let mut observed = v.clone();
        let probe = serde_json::json!({"path":"lib.rs","line":2,"name":"result","values":[1,1]});
        for r in observed.as_array_mut().unwrap() {
            r["cases"][0]["probes"] = serde_json::json!([probe]);
        }
        observed[1]["cases"][0]["probes"][0]["values"] = serde_json::json!([0, 5]);
        observed[1]["cases"][0]["probes"][0]["line"] = 3.into();
        assert_eq!(verdict(&observed), "Runtime values changed");
        let props = infer(&compare(&observed.to_string(), ids).unwrap());
        assert_eq!(
            props[0].summaries,
            ["Constant 1 · 2 hits", "0 to 5 · includes zero · 2 hits"]
        );
        observed[0]["cases"][0]["flaky"] = true.into();
        assert!(infer(&compare(&observed.to_string(), ids).unwrap()).is_empty());
        observed[0]["cases"][0]["probes"][0]["line"] = 0.into();
        assert!(compare(&observed.to_string(), ids).is_err());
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
