//! Closure sharding with shared-prelude extraction, prerequisite lifting, and LPT packing.

use std::collections::{BTreeMap, BTreeSet};

use crate::dsu::DisjointSet;

/// One root item and its full resource dependency closure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClosureItem {
    /// Root resource identifier owned by this item.
    pub root: String,
    /// Resources in this item's unbuilt dependency closure.
    pub closure: BTreeSet<String>,
}

/// One packed execution shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Shard {
    /// Indices into the input `items` slice, in intra-shard dependency order.
    pub indices: Vec<usize>,
    /// Resources built by this shard, sorted ascending.
    pub resources: Vec<String>,
    /// Sum of resource weights in this shard.
    pub weight: u64,
}

/// Complete shard plan with prelude and lifted prerequisite lists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShardPlan {
    /// Conflict-group index of each input item, numbered by first appearance.
    pub group_of: Vec<usize>,
    /// Zero-based shard index of each input item.
    pub shard_of: Vec<usize>,
    /// Shared resources extracted into the prelude, ordered by `order`.
    pub prelude: Vec<String>,
    /// Sum of resource weights across `prelude`.
    pub prelude_weight: u64,
    /// Non-root resources lifted out of shards and prelude via `lift_set`, ordered by `order`.
    pub lifted: Vec<String>,
    /// Sum of resource weights across `lifted`.
    pub lifted_weight: u64,
    /// Packed non-empty shards.
    pub shards: Vec<Shard>,
}

/// Split `items` into at most `shards` independent shards using root-conflict
/// grouping, shared-prelude extraction, optional `lift_set` lifting, and
/// Longest Processing Time (LPT) packing. Load comparisons use the exact
/// `u128` resource-weight sum so a saturated `u64` total cannot invert
/// shard assignment. Published shard weights still saturate at `u64::MAX`.
///
/// Items whose `root` is equal or appears in another item's `closure` are
/// unioned into the same group. Any resource needed by two or more groups is
/// extracted into `prelude` (unless lifted via `lift_set`). Resources in
/// `lift_set` that are not any item's `root` are lifted out of shards and
/// prelude into `lifted`. Within each shard, `indices` are topologically sorted
/// so every item follows any item whose `root` its `closure` contains. A
/// dependency cycle emits the lowest remaining index and then resumes.
pub fn plan_shards(
    items: &[ClosureItem],
    order: &[String],
    weight: &dyn Fn(&str) -> u64,
    shards: usize,
    lift_set: &BTreeSet<String>,
) -> ShardPlan {
    let n = items.len();
    let mut dsu = DisjointSet::new(n);

    let mut rooted: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        rooted.entry(item.root.as_str()).or_default().push(i);
    }
    for same in rooted.values() {
        for &i in &same[1..] {
            dsu.union(same[0], i);
        }
    }
    for (j, item) in items.iter().enumerate() {
        for res in &item.closure {
            if let Some(indices) = rooted.get(res.as_str()) {
                for &i in indices {
                    dsu.union(i, j);
                }
            }
        }
    }

    // Number groups by their first item index.
    let mut number: BTreeMap<usize, usize> = BTreeMap::new();
    let mut group_of = vec![0; n];
    for (i, slot) in group_of.iter_mut().enumerate() {
        let root = dsu.find(i);
        let next = number.len();
        *slot = *number.entry(root).or_insert(next);
    }
    let groups = number.len();

    let mut members: Vec<Vec<usize>> = vec![Vec::new(); groups];
    let mut group_resources: Vec<BTreeSet<String>> = vec![BTreeSet::new(); groups];
    for (i, item) in items.iter().enumerate() {
        members[group_of[i]].push(i);
        group_resources[group_of[i]].extend(item.closure.iter().cloned());
    }

    let mut needed_by: BTreeMap<&str, usize> = BTreeMap::new();
    for set in &group_resources {
        for res in set {
            *needed_by.entry(res.as_str()).or_default() += 1;
        }
    }
    let shared: BTreeSet<String> = needed_by
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(res, _)| res.to_string())
        .collect();

    let item_roots: BTreeSet<&str> = items.iter().map(|c| c.root.as_str()).collect();
    let mut lift: BTreeSet<String> = BTreeSet::new();
    for res in lift_set {
        if !item_roots.contains(res.as_str()) {
            lift.insert(res.clone());
        }
    }

    let prelude_set: BTreeSet<String> = if lift.is_empty() {
        shared
    } else {
        shared
            .into_iter()
            .filter(|res| !lift.contains(res.as_str()))
            .collect()
    };

    let prelude = order_set(&prelude_set, order);
    let lifted = order_set(&lift, order);
    let prelude_weight = prelude
        .iter()
        .map(|res| weight(res))
        .fold(0u64, u64::saturating_add);
    let lifted_weight = lifted
        .iter()
        .map(|res| weight(res))
        .fold(0u64, u64::saturating_add);

    for set in &mut group_resources {
        set.retain(|res| !prelude_set.contains(res) && !lift.contains(res));
    }
    let group_weight: Vec<u128> = group_resources
        .iter()
        .map(|set| {
            set.iter()
                .map(|res| u128::from(weight(res)))
                .fold(0u128, u128::saturating_add)
        })
        .collect();

    let k = shards.max(1).min(groups.max(1));
    let mut by_weight: Vec<usize> = (0..groups).collect();
    by_weight.sort_by(|a, b| group_weight[*b].cmp(&group_weight[*a]).then(a.cmp(b)));

    let mut load: Vec<(u128, usize)> = vec![(0, 0); k];
    let mut shard_groups: Vec<Vec<usize>> = vec![Vec::new(); k];
    for g in by_weight {
        let target = (0..k)
            .min_by_key(|&s| (load[s].0, load[s].1, s))
            .expect("at least one shard");
        load[target].0 = load[target].0.saturating_add(group_weight[g]);
        load[target].1 += 1;
        shard_groups[target].push(g);
    }

    let mut shard_of = vec![0; n];
    let mut out = Vec::new();
    for (s, gs) in shard_groups.iter().enumerate() {
        if gs.is_empty() {
            continue;
        }
        let shard_idx = out.len();
        let mut indices: Vec<usize> = gs.iter().flat_map(|&g| members[g].clone()).collect();
        indices.sort_unstable();
        for &i in &indices {
            shard_of[i] = shard_idx;
        }
        let set: BTreeSet<String> = gs
            .iter()
            .flat_map(|&g| group_resources[g].clone())
            .collect();
        out.push(Shard {
            indices: line_order(&indices, items),
            resources: set.into_iter().collect(),
            weight: u64::try_from(load[s].0).unwrap_or(u64::MAX),
        });
    }

    ShardPlan {
        group_of,
        shard_of,
        prelude,
        prelude_weight,
        lifted,
        lifted_weight,
        shards: out,
    }
}

fn order_set(set: &BTreeSet<String>, order: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(set.len());
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for res in order {
        if set.contains(res) && seen.insert(res.as_str()) {
            out.push(res.clone());
        }
    }
    for res in set {
        if seen.insert(res.as_str()) {
            out.push(res.clone());
        }
    }
    out
}

fn line_order(members: &[usize], items: &[ClosureItem]) -> Vec<usize> {
    let mut root_owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for &index in members {
        root_owners
            .entry(items[index].root.as_str())
            .or_default()
            .push(index);
    }

    let mut indeg: BTreeMap<usize, usize> = members.iter().map(|&index| (index, 0)).collect();
    let mut succs: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &dependent in members {
        let own_root = items[dependent].root.as_str();
        for res in &items[dependent].closure {
            if res.as_str() == own_root {
                continue;
            }
            let Some(owners) = root_owners.get(res.as_str()) else {
                continue;
            };
            for &owner in owners {
                if owner == dependent || items[owner].root == items[dependent].root {
                    continue;
                }
                succs.entry(owner).or_default().push(dependent);
                *indeg.get_mut(&dependent).expect("member indegree") += 1;
            }
        }
    }

    let mut remaining: BTreeSet<usize> = members.iter().copied().collect();
    let mut ready: BTreeSet<usize> = indeg
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(&index, _)| index)
        .collect();
    let mut out = Vec::with_capacity(members.len());
    while !remaining.is_empty() {
        let pick = ready
            .pop_first()
            .or_else(|| remaining.iter().next().copied())
            .expect("remaining member");
        ready.remove(&pick);
        remaining.remove(&pick);
        out.push(pick);
        if let Some(children) = succs.get(&pick) {
            for &child in children {
                if !remaining.contains(&child) {
                    continue;
                }
                let degree = indeg.get_mut(&child).expect("child indegree");
                *degree = degree.saturating_sub(1);
                if *degree == 0 {
                    ready.insert(child);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closure(root: &str, mods: &[&str]) -> ClosureItem {
        ClosureItem {
            root: root.to_string(),
            closure: mods.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    fn one(_: &str) -> u64 {
        1
    }

    #[test]
    fn shared_dependency_extracts_to_prelude_and_root_dependency_shares_shard() {
        let items = [
            closure("B/1", &["M/1", "A/1", "B/1"]),
            closure("A/1", &["M/1", "A/1"]),
            closure("C/1", &["M/1", "C/1"]),
        ];
        let order: Vec<String> = ["M/1", "A/1", "B/1", "C/1"]
            .into_iter()
            .map(String::from)
            .collect();
        let planned = plan_shards(&items, &order, &one, 8, &BTreeSet::new());
        assert_eq!(planned.group_of, vec![0, 0, 1]);
        assert_eq!(planned.prelude, vec!["M/1".to_string()]);
        assert_eq!(planned.prelude_weight, 1);
        let shard = &planned.shards[planned.shard_of[0]];
        assert_eq!(shard.indices, vec![1, 0]);
        assert_eq!(shard.resources, vec!["A/1".to_string(), "B/1".to_string()]);
    }

    #[test]
    fn lpt_packing_and_lift_set_semantics() {
        let items = [
            closure("A/1", &["A/1"]),
            closure("B/1", &["B/1"]),
            closure("C/1", &["C/1"]),
        ];
        let order: Vec<String> = ["A/1", "B/1", "C/1"]
            .into_iter()
            .map(String::from)
            .collect();
        let weight = |m: &str| match m {
            "A/1" => 10,
            "B/1" => 6,
            _ => 5,
        };
        let planned = plan_shards(&items, &order, &weight, 2, &BTreeSet::new());
        assert_eq!(planned.shards.len(), 2);
        assert_eq!(planned.shards[0].weight, 10);
        assert_eq!(planned.shards[1].weight, 11);
        assert_eq!(planned.shard_of, vec![0, 1, 1]);

        let cuda_items = [
            closure(
                "GROMACS/1-CUDA",
                &["HDF5/1", "UCX-CUDA/1", "GROMACS/1-CUDA"],
            ),
            closure("LAMMPS/1-CUDA", &["UCX-CUDA/1", "LAMMPS/1-CUDA"]),
        ];
        let cuda_order: Vec<String> = ["HDF5/1", "UCX-CUDA/1", "GROMACS/1-CUDA", "LAMMPS/1-CUDA"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut lift = BTreeSet::new();
        lift.insert("HDF5/1".to_string());
        lift.insert("GROMACS/1-CUDA".to_string());
        let lifted = plan_shards(&cuda_items, &cuda_order, &one, 2, &lift);
        assert_eq!(lifted.prelude, vec!["UCX-CUDA/1".to_string()]);
        assert_eq!(lifted.lifted, vec!["HDF5/1".to_string()]);
        assert_eq!(lifted.lifted_weight, 1);
        assert!(lifted.shards[lifted.shard_of[0]]
            .resources
            .contains(&"GROMACS/1-CUDA".to_string()));
    }
}
