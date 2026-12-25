//! Deterministic zero-dependency wave, shard, CPM, and resource-conflict scheduler.
//!
//! `wavesched` provides pure-`std`, reproducible scheduling primitives for
//! dependency graphs with resource ownership scopes:
//!
//! - [`dsu`]: disjoint-set union with min-root canonicalization.
//! - [`scope`]: normalized path/glob/symbolic resource scopes and touch audits.
//! - [`cpm`]: Critical Path Method analysis, floats, topological waves, and
//!   Aho-Garey-Ullman transitive reduction.
//! - [`wave`]: dependency wave grouping and order merging.
//! - [`fence`]: active-holder fencing and disjoint batch planning.
//! - [`shard`]: closure sharding with shared-prelude extraction and LPT packing.
//! - [`merge_order`]: iterative Tarjan SCC and residual-minimizing merge ordering.
//! - [`capacity`]: node slot arithmetic and effective concurrency clamping.
//! - [`plan_waves`]: top-level orchestrator combining live-hold fencing, CPM,
//!   scope/subtree conflict clustering, and LPT shard packing per wave.
//! - `wire`: optional Cap'n Proto encoding of the plan input, the wave plan and
//!   the merge order plan.

#![forbid(unsafe_code)]
#![warn(missing_docs, missing_debug_implementations)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

pub mod capacity;
pub mod cpm;
pub mod dsu;
pub mod fence;
pub mod merge_order;
pub mod scope;
pub mod shard;
pub mod wave;
#[cfg(feature = "capnp")]
pub mod wire;

use crate::scope::{colliding_scopes, ResourceScope};

/// One schedulable work item with dependencies, priority, weight, and ownership scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkItem {
    /// Unique identifier for the work item.
    pub id: String,
    /// Human-readable title or summary.
    pub title: String,
    /// Optional project grouping identifier (used by [`UnscopedPolicy::ProjectLock`]).
    pub project: Option<String>,
    /// Optional parent item identifier (used when [`WaveConfig::group_subtrees`] is enabled).
    pub parent: Option<String>,
    /// Scheduling priority where smaller values represent higher priority.
    pub priority: u8,
    /// Estimated work weight (values `< 1` are clamped to `1` during planning).
    pub weight: u64,
    /// Identifiers of prerequisite items that must complete before this item.
    pub deps: Vec<String>,
    /// Declared or inferred resource ownership scopes.
    pub scopes: Vec<ResourceScope>,
    /// Whether `scopes` were inferred heuristically rather than declared explicitly.
    pub inferred_scopes: bool,
}

/// A live claim or active lease that fences conflicting or dependent work items.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LiveHold {
    /// Work item identifier currently held.
    pub id: String,
    /// Active holder identifier (for example a worker seat or agent name).
    pub holder: String,
    /// Resource scopes currently held by `holder`.
    pub scopes: Vec<ResourceScope>,
}

/// Policy controlling how items with no resource scopes are clustered within a wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UnscopedPolicy {
    /// Record unscoped items in [`WavePlan::unscoped`] without forcing serialization.
    #[default]
    Warn,
    /// Union all unscoped items in each wave into a single sequential cluster.
    Serialize,
    /// Union unscoped items in each wave with all items sharing the same `project`.
    ProjectLock,
}

/// Configuration for [`plan_waves`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WaveConfig {
    /// Maximum number of concurrent shards per wave (`0` is treated as `1`).
    pub workers: usize,
    /// When `true`, union siblings sharing `Some(parent)` and union children
    /// with their parent if both appear in the same wave.
    pub group_subtrees: bool,
    /// Clustering policy for items with no declared scopes.
    pub unscoped: UnscopedPolicy,
}

impl Default for WaveConfig {
    fn default() -> Self {
        Self {
            workers: 4,
            group_subtrees: true,
            unscoped: UnscopedPolicy::Warn,
        }
    }
}

/// One packed conflict-free shard inside a [`PlannedWave`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlannedShard {
    /// Zero-based shard index within the wave.
    pub index: usize,
    /// Ordered work item identifiers assigned to this shard.
    pub items: Vec<String>,
    /// Sorted, deduplicated non-empty scope strings owned by this shard.
    pub scopes: Vec<String>,
    /// Sum of clamped item weights (`weight.max(1)`) in this shard.
    pub weight: u64,
    /// Whether this shard contains at least one CPM-critical item.
    pub critical: bool,
    /// Whether any item in this shard has `inferred_scopes == true`.
    pub has_inferred_scopes: bool,
    /// Whether any item in this shard has no non-empty resource scopes.
    pub has_unscoped: bool,
}

/// One topological wave of packed parallel shards.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlannedWave {
    /// Zero-based wave index.
    pub index: usize,
    /// Conflict-free shards scheduled to execute concurrently in this wave.
    pub shards: Vec<PlannedShard>,
    /// Sum of shard weights across this wave.
    pub total_weight: u64,
    /// Maximum weight of any single shard in this wave.
    pub max_shard_weight: u64,
}

/// Complete deterministic wave schedule produced by [`plan_waves`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WavePlan {
    /// Ordered execution waves of conflict-free shards.
    pub waves: Vec<PlannedWave>,
    /// Items fenced by `live_holds` (directly or transitively), sorted by item ID.
    pub waits: Vec<fence::Wait>,
    /// Free items with no resource scopes, sorted by item ID.
    pub unscoped: Vec<String>,
    /// Critical Path Method report computed over all free items.
    pub cpm: cpm::CpmReport,
}

/// Plan conflict-free, CPM-ordered parallel execution waves for `items`.
///
/// 1. Deduplicates and sorts `items` by `id`.
/// 2. Iteratively fences items matching a `LiveHold.id`, conflicting with any
///    `LiveHold.scopes`, or depending on a held or waiting item into `waits`.
/// 3. Runs [`cpm::analyze`] over all remaining free items (`weight.max(1)`).
/// 4. Within each CPM wave (with any cycle nodes placed into a trailing wave),
///    clusters conflicting items via [`dsu::DisjointSet`] using scope
///    conflicts, optional subtree grouping, and `config.unscoped`.
/// 5. Sorts items within clusters, prioritizes critical/high-priority clusters,
///    and LPT-packs clusters into at most `config.workers.max(1)` shards.
pub fn plan_waves(items: &[WorkItem], live_holds: &[LiveHold], config: &WaveConfig) -> WavePlan {
    let mut by_id: BTreeMap<&str, &WorkItem> = BTreeMap::new();
    for item in items {
        by_id.entry(item.id.as_str()).or_insert(item);
    }
    let sorted_items: Vec<&WorkItem> = by_id.into_values().collect();

    // Iterative fixpoint live-hold fencing.
    let mut wait_map: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    loop {
        let mut changed = false;
        for item in &sorted_items {
            let mut new_holders: BTreeSet<String> = BTreeSet::new();
            let mut new_shared: BTreeSet<String> = BTreeSet::new();

            for hold in live_holds {
                let cols = colliding_scopes(&item.scopes, &hold.scopes);
                if item.id == hold.id {
                    new_holders.insert(hold.holder.clone());
                    new_shared.insert(hold.id.clone());
                    new_shared.extend(cols);
                } else if !cols.is_empty() {
                    new_holders.insert(hold.holder.clone());
                    new_shared.extend(cols);
                }
            }

            for dep in &item.deps {
                for hold in live_holds {
                    if hold.id == *dep {
                        new_holders.insert(hold.holder.clone());
                        new_shared.insert(dep.clone());
                    }
                }
                if let Some((dep_holders, _)) = wait_map.get(dep.as_str()) {
                    new_holders.extend(dep_holders.iter().cloned());
                    new_shared.insert(dep.clone());
                }
            }

            if !new_holders.is_empty() || !new_shared.is_empty() {
                let entry = wait_map.entry(item.id.clone()).or_default();
                let prev_h = entry.0.len();
                let prev_s = entry.1.len();
                entry.0.extend(new_holders);
                entry.1.extend(new_shared);
                if entry.0.len() != prev_h || entry.1.len() != prev_s {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let waits: Vec<fence::Wait> = wait_map
        .iter()
        .map(|(item_id, (holders, shared))| fence::Wait {
            item: item_id.clone(),
            holders: holders.iter().cloned().collect(),
            shared: shared.iter().cloned().collect(),
        })
        .collect();

    let free_items: Vec<&WorkItem> = sorted_items
        .into_iter()
        .filter(|item| !wait_map.contains_key(item.id.as_str()))
        .collect();

    let unscoped: Vec<String> = free_items
        .iter()
        .filter(|item| is_unscoped(item))
        .map(|item| item.id.clone())
        .collect();

    let cpm_items: Vec<cpm::CpmItem> = free_items
        .iter()
        .map(|item| cpm::CpmItem {
            id: item.id.clone(),
            weight: item.weight.max(1),
            deps: item.deps.clone(),
        })
        .collect();
    let cpm_report = cpm::analyze(&cpm_items);

    let item_by_id: BTreeMap<&str, &WorkItem> = free_items
        .iter()
        .map(|item| (item.id.as_str(), *item))
        .collect();
    let node_by_id: BTreeMap<&str, &cpm::CpmNode> = cpm_report
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();

    let mut waves = Vec::with_capacity(cpm_report.waves.len());
    for (wave_idx, wave_ids) in cpm_report.waves.iter().enumerate() {
        let wave_items: Vec<&WorkItem> = wave_ids
            .iter()
            .filter_map(|id| item_by_id.get(id.as_str()).copied())
            .collect();
        if wave_items.is_empty() {
            continue;
        }

        let m = wave_items.len();
        let mut dsu = dsu::DisjointSet::new(m);
        union_scope_conflicts(&mut dsu, &wave_items);

        // Optional subtree grouping: siblings with the same parent, and child with parent.
        if config.group_subtrees {
            let pos_by_id: BTreeMap<&str, usize> = wave_items
                .iter()
                .enumerate()
                .map(|(i, item)| (item.id.as_str(), i))
                .collect();
            let mut by_parent: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            for (i, item) in wave_items.iter().enumerate() {
                if let Some(parent) = item.parent.as_deref() {
                    by_parent.entry(parent).or_default().push(i);
                }
            }
            for (parent_id, children) in by_parent {
                for &child_idx in &children[1..] {
                    dsu.union(children[0], child_idx);
                }
                if let Some(&parent_idx) = pos_by_id.get(parent_id) {
                    dsu.union(parent_idx, children[0]);
                }
            }
        }

        // Unscoped item policy.
        match config.unscoped {
            UnscopedPolicy::Warn => {}
            UnscopedPolicy::Serialize => {
                let unscoped_idxs: Vec<usize> = wave_items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| is_unscoped(item))
                    .map(|(i, _)| i)
                    .collect();
                if let Some(&first) = unscoped_idxs.first() {
                    for &idx in &unscoped_idxs[1..] {
                        dsu.union(first, idx);
                    }
                }
            }
            UnscopedPolicy::ProjectLock => {
                let mut unscoped_by_project: BTreeMap<Option<&str>, usize> = BTreeMap::new();
                for (i, item) in wave_items.iter().enumerate() {
                    if is_unscoped(item) {
                        unscoped_by_project
                            .entry(item.project.as_deref())
                            .or_insert(i);
                    }
                }
                for (proj, anchor) in unscoped_by_project {
                    for (i, item) in wave_items.iter().enumerate() {
                        if item.project.as_deref() == proj {
                            dsu.union(anchor, i);
                        }
                    }
                }
            }
        }

        let mut clusters: Vec<WaveCluster<'_>> = dsu
            .components()
            .into_iter()
            .map(|mut comp| {
                comp.sort_by(|&a, &b| {
                    let ia = wave_items[a];
                    let ib = wave_items[b];
                    let ua = node_by_id
                        .get(ia.id.as_str())
                        .map_or(0, |n| n.unblock_count);
                    let ub = node_by_id
                        .get(ib.id.as_str())
                        .map_or(0, |n| n.unblock_count);
                    ia.priority
                        .cmp(&ib.priority)
                        .then_with(|| ub.cmp(&ua))
                        .then_with(|| ia.id.cmp(&ib.id))
                });
                let any_critical = comp.iter().any(|&i| {
                    node_by_id
                        .get(wave_items[i].id.as_str())
                        .is_some_and(|n| n.critical)
                });
                let min_priority = comp
                    .iter()
                    .map(|&i| wave_items[i].priority)
                    .min()
                    .unwrap_or(u8::MAX);
                let max_unblock = comp
                    .iter()
                    .map(|&i| {
                        node_by_id
                            .get(wave_items[i].id.as_str())
                            .map_or(0, |n| n.unblock_count)
                    })
                    .max()
                    .unwrap_or(0);
                let weight = comp
                    .iter()
                    .map(|&i| u128::from(wave_items[i].weight.max(1)))
                    .fold(0u128, u128::saturating_add);
                let first_id = wave_items[comp[0]].id.as_str();
                WaveCluster {
                    members: comp,
                    any_critical,
                    min_priority,
                    max_unblock,
                    weight,
                    first_id,
                }
            })
            .collect();

        clusters.sort_by_key(|c| {
            (
                Reverse(c.any_critical),
                c.min_priority,
                Reverse(c.max_unblock),
                Reverse(c.weight),
                c.first_id,
            )
        });

        let k = config.workers.max(1).min(clusters.len().max(1));
        let mut load: Vec<(u128, usize)> = vec![(0, 0); k];
        let mut shard_buckets: Vec<Vec<usize>> = vec![Vec::new(); k];

        for cluster in clusters {
            let target = (0..k)
                .min_by_key(|&s| (load[s].0, load[s].1, s))
                .expect("at least one shard");
            load[target].0 = load[target].0.saturating_add(cluster.weight);
            load[target].1 += 1;
            shard_buckets[target].extend(cluster.members);
        }

        let mut ranked_shards: Vec<(u8, PlannedShard)> = Vec::new();
        for bucket in shard_buckets {
            if bucket.is_empty() {
                continue;
            }
            let mut shard_items = Vec::with_capacity(bucket.len());
            let mut scope_set = BTreeSet::new();
            let mut shard_weight = 0u64;
            let mut critical = false;
            let mut has_inferred_scopes = false;
            let mut has_unscoped = false;
            let mut min_priority = u8::MAX;

            for idx in bucket {
                let item = wave_items[idx];
                shard_items.push(item.id.clone());
                for sc in &item.scopes {
                    if !sc.as_str().is_empty() {
                        scope_set.insert(sc.as_str().to_string());
                    }
                }
                shard_weight = shard_weight.saturating_add(item.weight.max(1));
                if node_by_id.get(item.id.as_str()).is_some_and(|n| n.critical) {
                    critical = true;
                }
                if item.inferred_scopes {
                    has_inferred_scopes = true;
                }
                if is_unscoped(item) {
                    has_unscoped = true;
                }
                min_priority = min_priority.min(item.priority);
            }

            ranked_shards.push((
                min_priority,
                PlannedShard {
                    index: 0,
                    items: shard_items,
                    scopes: scope_set.into_iter().collect(),
                    weight: shard_weight,
                    critical,
                    has_inferred_scopes,
                    has_unscoped,
                },
            ));
        }

        ranked_shards.sort_by(|(pa, sa), (pb, sb)| {
            let first_a = sa.items.first().map_or("", String::as_str);
            let first_b = sb.items.first().map_or("", String::as_str);
            Reverse(sa.critical)
                .cmp(&Reverse(sb.critical))
                .then_with(|| pa.cmp(pb))
                .then_with(|| Reverse(sa.weight).cmp(&Reverse(sb.weight)))
                .then_with(|| first_a.cmp(first_b))
        });

        let shards: Vec<PlannedShard> = ranked_shards
            .into_iter()
            .enumerate()
            .map(|(idx, (_, mut shard))| {
                shard.index = idx;
                shard
            })
            .collect();

        let total_weight = shards
            .iter()
            .map(|s| s.weight)
            .fold(0u64, u64::saturating_add);
        let max_shard_weight = shards.iter().map(|s| s.weight).max().unwrap_or(0);

        waves.push(PlannedWave {
            index: wave_idx,
            shards,
            total_weight,
            max_shard_weight,
        });
    }

    WavePlan {
        waves,
        waits,
        unscoped,
        cpm: cpm_report,
    }
}

struct WaveCluster<'a> {
    members: Vec<usize>,
    any_critical: bool,
    min_priority: u8,
    max_unblock: usize,
    weight: u128,
    first_id: &'a str,
}

fn union_scope_conflicts(dsu: &mut dsu::DisjointSet, items: &[&WorkItem]) {
    let mut path_owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut symbolic_owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut wilds = Vec::new();

    for (index, item) in items.iter().enumerate() {
        let mut wild = false;
        for scope in &item.scopes {
            let raw = scope.as_str();
            if raw.is_empty() {
                continue;
            }
            if raw.contains('*') {
                wild = true;
                continue;
            }
            if raw.contains(':') && !raw.contains('/') {
                symbolic_owners.entry(raw).or_default().push(index);
            } else {
                path_owners.entry(raw).or_default().push(index);
            }
        }
        if wild {
            wilds.push(index);
        }
    }

    union_exact_owners(dsu, &path_owners);
    union_exact_owners(dsu, &symbolic_owners);
    for (path, owners) in &path_owners {
        let Some(&owner) = owners.first() else {
            continue;
        };
        let mut cursor = parent_scope_path(path);
        while let Some(parent) = cursor {
            if let Some(ancestors) = path_owners.get(parent) {
                if let Some(&ancestor) = ancestors.first() {
                    dsu.union(owner, ancestor);
                }
                break;
            }
            cursor = parent_scope_path(parent);
        }
    }

    for &wild in &wilds {
        for (other, other_item) in items.iter().enumerate() {
            if wild == other {
                continue;
            }
            if scopes_conflict(&items[wild].scopes, &other_item.scopes) {
                dsu.union(wild, other);
            }
        }
    }
}

fn union_exact_owners(dsu: &mut dsu::DisjointSet, owners: &BTreeMap<&str, Vec<usize>>) {
    for group in owners.values() {
        if let Some(&first) = group.first() {
            for &other in &group[1..] {
                dsu.union(first, other);
            }
        }
    }
}

fn parent_scope_path(path: &str) -> Option<&str> {
    if path == "/" {
        return None;
    }
    match path.rfind('/') {
        Some(0) => Some("/"),
        Some(index) => Some(&path[..index]),
        None => None,
    }
}

fn scopes_conflict(left: &[scope::ResourceScope], right: &[scope::ResourceScope]) -> bool {
    left.iter()
        .any(|lhs| right.iter().any(|rhs| lhs.conflicts_with(rhs)))
}

fn is_unscoped(item: &WorkItem) -> bool {
    item.scopes.iter().all(|s| s.as_str().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(
        id: &str,
        project: Option<&str>,
        parent: Option<&str>,
        priority: u8,
        weight: u64,
        deps: &[&str],
        scopes: &[&str],
    ) -> WorkItem {
        WorkItem {
            id: id.to_string(),
            title: format!("task {id}"),
            project: project.map(String::from),
            parent: parent.map(String::from),
            priority,
            weight,
            deps: deps.iter().map(|d| (*d).to_string()).collect(),
            scopes: scopes.iter().copied().map(ResourceScope::parse).collect(),
            inferred_scopes: false,
        }
    }

    #[test]
    fn default_config_and_empty_plan() {
        let cfg = WaveConfig::default();
        assert_eq!(cfg.workers, 4);
        assert!(cfg.group_subtrees);
        assert_eq!(cfg.unscoped, UnscopedPolicy::Warn);

        let plan = plan_waves(&[], &[], &cfg);
        assert!(plan.waves.is_empty());
        assert!(plan.waits.is_empty());
        assert!(plan.unscoped.is_empty());
        assert_eq!(plan.cpm.makespan, 0);
    }

    #[test]
    fn scope_conflicts_and_transitive_live_hold_fencing() {
        let items = [
            work("a", Some("p"), None, 1, 2, &[], &["crates/xait/src/**"]),
            work("b", Some("p"), None, 2, 1, &[], &["crates/xait/src/a.rs"]),
            work("c", Some("p"), None, 2, 1, &["a"], &["crates/other"]),
            work("d", Some("p"), None, 1, 3, &[], &["crates/free"]),
        ];
        let holds = [LiveHold {
            id: "hold-1".to_string(),
            holder: "seat-alpha".to_string(),
            scopes: vec![ResourceScope::parse("crates/xait/src/a.rs")],
        }];
        let plan = plan_waves(&items, &holds, &WaveConfig::default());
        assert_eq!(plan.waits.len(), 3);
        let wait_ids: Vec<&str> = plan.waits.iter().map(|w| w.item.as_str()).collect();
        assert_eq!(wait_ids, vec!["a", "b", "c"]);
        assert_eq!(plan.waits[2].holders, vec!["seat-alpha".to_string()]);
        assert_eq!(plan.waits[2].shared, vec!["a".to_string()]);
        assert_eq!(plan.waves.len(), 1);
        assert_eq!(plan.waves[0].shards.len(), 1);
        assert_eq!(plan.waves[0].shards[0].items, vec!["d".to_string()]);
    }

    #[test]
    fn unscoped_policies_warn_serialize_and_project_lock() {
        let items = [
            work("u1", Some("alpha"), None, 2, 1, &[], &[]),
            work("u2", Some("beta"), None, 2, 1, &[], &[]),
            work("s1", Some("alpha"), None, 2, 1, &[], &["alpha/a.rs"]),
            work("s2", Some("beta"), None, 2, 1, &[], &["beta/b.rs"]),
            work("s3", Some("gamma"), None, 2, 1, &[], &["gamma/c.rs"]),
        ];

        let warn_plan = plan_waves(
            &items,
            &[],
            &WaveConfig {
                workers: 8,
                group_subtrees: true,
                unscoped: UnscopedPolicy::Warn,
            },
        );
        assert_eq!(warn_plan.unscoped, vec!["u1".to_string(), "u2".to_string()]);
        assert_eq!(warn_plan.waves[0].shards.len(), 5);

        let ser_plan = plan_waves(
            &items,
            &[],
            &WaveConfig {
                workers: 8,
                group_subtrees: true,
                unscoped: UnscopedPolicy::Serialize,
            },
        );
        assert_eq!(ser_plan.waves[0].shards.len(), 4);
        assert!(ser_plan.waves[0]
            .shards
            .iter()
            .any(|s| s.items == vec!["u1".to_string(), "u2".to_string()] && s.has_unscoped));

        let lock_plan = plan_waves(
            &items,
            &[],
            &WaveConfig {
                workers: 8,
                group_subtrees: true,
                unscoped: UnscopedPolicy::ProjectLock,
            },
        );
        assert_eq!(lock_plan.waves[0].shards.len(), 3);
        assert!(lock_plan.waves[0]
            .shards
            .iter()
            .any(|s| s.items == vec!["s1".to_string(), "u1".to_string()]));
        assert!(lock_plan.waves[0]
            .shards
            .iter()
            .any(|s| s.items == vec!["s2".to_string(), "u2".to_string()]));
        assert!(lock_plan.waves[0]
            .shards
            .iter()
            .any(|s| s.items == vec!["s3".to_string()] && !s.has_unscoped));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn public_types_implement_serde_traits() {
        fn assert_serde<T: serde::Serialize + for<'de> serde::Deserialize<'de>>() {}
        assert_serde::<dsu::DisjointSet>();
        assert_serde::<scope::ResourceScope>();
        assert_serde::<scope::ScopeAudit>();
        assert_serde::<cpm::CpmItem>();
        assert_serde::<cpm::CpmNode>();
        assert_serde::<cpm::CpmReport>();
        assert_serde::<wave::DepWave>();
        assert_serde::<fence::CandidateSet>();
        assert_serde::<fence::ActiveSet>();
        assert_serde::<fence::Wait>();
        assert_serde::<fence::Batch>();
        assert_serde::<fence::BatchPlan>();
        assert_serde::<shard::ClosureItem>();
        assert_serde::<shard::Shard>();
        assert_serde::<shard::ShardPlan>();
        assert_serde::<merge_order::TieBreak>();
        assert_serde::<merge_order::MergeUnit>();
        assert_serde::<merge_order::SavedWork>();
        assert_serde::<merge_order::MergeStep>();
        assert_serde::<merge_order::MergeOrderPlan>();
        assert_serde::<capacity::SlotDemand>();
        assert_serde::<capacity::NodeResources>();
        assert_serde::<WorkItem>();
        assert_serde::<LiveHold>();
        assert_serde::<UnscopedPolicy>();
        assert_serde::<WaveConfig>();
        assert_serde::<PlannedShard>();
        assert_serde::<PlannedWave>();
        assert_serde::<WavePlan>();
        #[cfg(feature = "capnp")]
        assert_serde::<wire::PlanInput>();
        #[cfg(feature = "capnp")]
        assert_serde::<wire::WireError>();
    }
}
