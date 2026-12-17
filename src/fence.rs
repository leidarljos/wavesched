//! Resource-conflict fencing and disjoint batch planning.

use std::collections::{BTreeMap, BTreeSet};

use crate::dsu::DisjointSet;
use crate::scope::{colliding_scopes, ResourceScope};

/// One candidate item and the set of resources it would touch or build.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CandidateSet {
    /// Candidate identifier.
    pub id: String,
    /// Resource names required or built by this candidate.
    pub resources: BTreeSet<String>,
    /// Unresolved prerequisites that prevent scheduling this candidate.
    pub unresolved: Vec<String>,
}

/// An active holder and the resources it currently owns or builds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ActiveSet {
    /// Active holder identifier (for example a PR number or worker seat).
    pub holder: String,
    /// Resource names currently held by this active holder.
    pub resources: BTreeSet<String>,
}

/// A candidate item blocked by one or more active holders.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Wait {
    /// Blocked item identifier.
    pub item: String,
    /// Blocking holder identifiers, sorted and deduplicated.
    pub holders: Vec<String>,
    /// Colliding resource names, scopes, or blocking dependency IDs, sorted and deduplicated.
    pub shared: Vec<String>,
}

/// One planned conflict-free batch of candidate items.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Batch {
    /// 1-based batch index in the plan.
    pub index: usize,
    /// Candidate identifiers in this batch, sorted ascending.
    pub items: Vec<String>,
    /// Union of resources across `items`, sorted ascending.
    pub resources: Vec<String>,
}

/// Complete result of batch planning and active-holder fencing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BatchPlan {
    /// Disjoint batches ready to execute, ordered by 1-based index.
    pub batches: Vec<Batch>,
    /// Candidates waiting on active holders, sorted by candidate identifier.
    pub waits: Vec<Wait>,
    /// Candidates with unresolved prerequisites, keyed by candidate identifier.
    pub unresolved: BTreeMap<String, Vec<String>>,
    /// Candidates whose resource set is empty, sorted ascending.
    pub empty: Vec<String>,
}

/// Plan conflict-free batches of at most `batch_size` candidates (`0` is treated as `1`).
///
/// Candidates with unresolved prerequisites are reported in `unresolved`.
/// Candidates with empty resource sets are reported in `empty`. Candidates
/// sharing any resource with an active holder are fenced into `waits`. Remaining
/// candidates sharing a resource are unioned into connected components and
/// packed by first-fit decreasing component size (ties broken by first item ID).
/// Components larger than `batch_size` form a single batch on their own.
pub fn plan_batches(
    candidates: &[CandidateSet],
    active: &[ActiveSet],
    batch_size: usize,
) -> BatchPlan {
    let size = batch_size.max(1);
    let mut sorted: Vec<&CandidateSet> = candidates.iter().collect();
    sorted.sort_by_key(|c| c.id.as_str());
    sorted.dedup_by(|a, b| a.id == b.id);

    let mut waits = Vec::new();
    let mut unresolved = BTreeMap::new();
    let mut empty = Vec::new();
    let mut live: Vec<&CandidateSet> = Vec::new();

    for cand in sorted {
        if !cand.unresolved.is_empty() {
            unresolved.insert(cand.id.clone(), cand.unresolved.clone());
            continue;
        }
        if cand.resources.is_empty() {
            empty.push(cand.id.clone());
            continue;
        }

        let mut holders = Vec::new();
        let mut shared = BTreeSet::new();
        for act in active {
            let mut hit = false;
            for res in cand.resources.intersection(&act.resources) {
                hit = true;
                shared.insert(res.clone());
            }
            if hit {
                holders.push(act.holder.clone());
            }
        }
        if holders.is_empty() {
            live.push(cand);
        } else {
            holders.sort();
            holders.dedup();
            waits.push(Wait {
                item: cand.id.clone(),
                holders,
                shared: shared.into_iter().collect(),
            });
        }
    }

    let mut dsu = DisjointSet::new(live.len());
    let mut owner: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, cand) in live.iter().enumerate() {
        for res in &cand.resources {
            match owner.get(res.as_str()) {
                Some(&j) => {
                    dsu.union(i, j);
                }
                None => {
                    owner.insert(res.as_str(), i);
                }
            }
        }
    }

    let mut components = dsu.components();
    components.sort_by(|a, b| {
        b.len()
            .cmp(&a.len())
            .then_with(|| live[a[0]].id.cmp(&live[b[0]].id))
    });

    let mut bins: Vec<Vec<usize>> = Vec::new();
    for comp in components {
        if comp.len() >= size {
            bins.push(comp);
            continue;
        }
        match bins
            .iter_mut()
            .find(|bin| bin.len() < size && bin.len() + comp.len() <= size)
        {
            Some(bin) => bin.extend(comp),
            None => bins.push(comp),
        }
    }

    let batches = bins
        .into_iter()
        .enumerate()
        .map(|(n, bin)| {
            let mut items: Vec<String> = bin.iter().map(|&i| live[i].id.clone()).collect();
            items.sort();
            let resources: BTreeSet<String> = bin
                .iter()
                .flat_map(|&i| live[i].resources.iter().cloned())
                .collect();
            Batch {
                index: n + 1,
                items,
                resources: resources.into_iter().collect(),
            }
        })
        .collect();

    BatchPlan {
        batches,
        waits,
        unresolved,
        empty,
    }
}

/// Partition scoped candidates into `(free_ids, waits)` against active scope holders.
///
/// Uses [`ResourceScope::conflicts_with`] to detect collisions between candidate
/// scopes and active holder scopes. Output IDs and wait entries are sorted
/// deterministically by candidate identifier.
pub fn fence_scopes(
    candidates: &[(String, Vec<ResourceScope>)],
    active: &[(String, Vec<ResourceScope>)],
) -> (Vec<String>, Vec<Wait>) {
    let mut sorted: Vec<&(String, Vec<ResourceScope>)> = candidates.iter().collect();
    sorted.sort_by_key(|c| c.0.as_str());
    sorted.dedup_by(|a, b| a.0 == b.0);

    let mut free_ids = Vec::new();
    let mut waits = Vec::new();

    for (id, scopes) in sorted {
        let mut holders = Vec::new();
        let mut shared = BTreeSet::new();
        for (holder, active_scopes) in active {
            let cols = colliding_scopes(scopes, active_scopes);
            if !cols.is_empty() {
                holders.push(holder.clone());
                shared.extend(cols);
            }
        }
        if holders.is_empty() {
            free_ids.push(id.clone());
        } else {
            holders.sort();
            holders.dedup();
            waits.push(Wait {
                item: id.clone(),
                holders,
                shared: shared.into_iter().collect(),
            });
        }
    }

    (free_ids, waits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, res: &[&str]) -> CandidateSet {
        CandidateSet {
            id: id.to_string(),
            resources: res.iter().map(|r| (*r).to_string()).collect(),
            unresolved: Vec::new(),
        }
    }

    #[test]
    fn sharing_candidates_pack_together_and_batches_stay_disjoint() {
        let candidates = [
            cand("A.eb", &["A/1", "lib/1"]),
            cand("B.eb", &["B/1", "lib/1"]),
            cand("C.eb", &["C/1"]),
            cand("D.eb", &["D/1"]),
            cand("E.eb", &["E/1"]),
            cand("F.eb", &["F/1"]),
        ];
        let plan = plan_batches(&candidates, &[], 3);
        let groups: Vec<Vec<String>> = plan.batches.iter().map(|b| b.items.clone()).collect();
        assert_eq!(
            groups,
            vec![
                vec!["A.eb".to_string(), "B.eb".to_string(), "C.eb".to_string()],
                vec!["D.eb".to_string(), "E.eb".to_string(), "F.eb".to_string()],
            ]
        );
        assert_eq!(plan.batches[0].index, 1);
        assert_eq!(plan.batches[1].index, 2);
        assert!(plan.batches[0].resources.contains(&"lib/1".to_string()));
    }

    #[test]
    fn active_fencing_unresolved_empty_and_oversized_components() {
        let mut broken = cand("X.eb", &["X/1"]);
        broken.unresolved = vec!["Y >= 2".to_string()];
        let candidates = [
            cand("Done.eb", &[]),
            broken,
            cand("dask.eb", &["dask/1", "bokeh/3"]),
            cand("P.eb", &["P/1", "core/1"]),
            cand("Q.eb", &["Q/1", "core/1"]),
            cand("R.eb", &["R/1", "core/1"]),
            cand("S.eb", &["S/1", "core/1"]),
        ];
        let active = [ActiveSet {
            holder: "1776".to_string(),
            resources: ["bokeh/3".to_string()].into_iter().collect(),
        }];
        let plan = plan_batches(&candidates, &active, 3);
        assert_eq!(plan.empty, vec!["Done.eb".to_string()]);
        assert!(plan.unresolved.contains_key("X.eb"));
        assert_eq!(plan.waits.len(), 1);
        assert_eq!(plan.waits[0].item, "dask.eb");
        assert_eq!(plan.waits[0].holders, vec!["1776".to_string()]);
        assert_eq!(plan.waits[0].shared, vec!["bokeh/3".to_string()]);
        assert_eq!(plan.batches.len(), 1);
        assert_eq!(plan.batches[0].items.len(), 4);
    }

    #[test]
    fn fence_scopes_separates_conflicting_and_free_candidates() {
        let candidates = [
            (
                "t2".to_string(),
                vec![ResourceScope::parse("crates/xait/src/a.rs")],
            ),
            ("t1".to_string(), vec![ResourceScope::parse("crates/other")]),
        ];
        let active = [(
            "seat-1".to_string(),
            vec![ResourceScope::parse("crates/xait/src/**")],
        )];
        let (free, waits) = fence_scopes(&candidates, &active);
        assert_eq!(free, vec!["t1".to_string()]);
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].item, "t2");
        assert_eq!(waits[0].holders, vec!["seat-1".to_string()]);
        assert_eq!(
            waits[0].shared,
            vec![
                "crates/xait/src/**".to_string(),
                "crates/xait/src/a.rs".to_string(),
            ]
        );
    }
}
