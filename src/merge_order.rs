//! Tarjan strongly connected components and greedy residual-minimizing merge ordering.

use std::collections::{BTreeMap, BTreeSet};

/// Compute strongly connected components of a directed graph using iterative
/// Tarjan's algorithm (pure `std`, stack-safe on deep graphs).
///
/// Nodes are indexed `0..node_count`. Out-of-range neighbors in `adj` are
/// ignored. Each returned component is sorted ascending.
pub fn tarjan_scc(node_count: usize, adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut index_counter = 0usize;
    let mut indices: Vec<Option<usize>> = vec![None; node_count];
    let mut lowlink = vec![0usize; node_count];
    let mut on_stack = vec![false; node_count];
    let mut tarjan_stack: Vec<usize> = Vec::new();
    let mut call_stack: Vec<(usize, usize)> = Vec::new();
    let mut sccs: Vec<Vec<usize>> = Vec::new();

    for start in 0..node_count {
        if indices[start].is_some() {
            continue;
        }
        indices[start] = Some(index_counter);
        lowlink[start] = index_counter;
        index_counter += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;
        call_stack.push((start, 0));

        while let Some(&(v, edge_idx)) = call_stack.last() {
            let neighbors: &[usize] = adj.get(v).map_or(&[], Vec::as_slice);
            if edge_idx < neighbors.len() {
                if let Some(top) = call_stack.last_mut() {
                    top.1 += 1;
                }
                let w = neighbors[edge_idx];
                if w >= node_count {
                    continue;
                }
                match indices[w] {
                    None => {
                        indices[w] = Some(index_counter);
                        lowlink[w] = index_counter;
                        index_counter += 1;
                        tarjan_stack.push(w);
                        on_stack[w] = true;
                        call_stack.push((w, 0));
                    }
                    Some(w_idx) if on_stack[w] => {
                        lowlink[v] = lowlink[v].min(w_idx);
                    }
                    Some(_) => {}
                }
            } else {
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    lowlink[parent] = lowlink[parent].min(lowlink[v]);
                }
                if indices[v] == Some(lowlink[v]) {
                    let mut comp = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    sccs.push(comp);
                }
            }
        }
    }

    sccs
}

/// How [`plan_merge_order_with`] ranks two units when nothing else tells them apart.
///
/// The same ranking orders every list of units in the plan: `after`, `saves`,
/// `cycles` and `merged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TieBreak {
    /// Compare identifiers as text, so `"10"` comes before `"9"`.
    #[default]
    Id,
    /// Keep the order of the input slice. Sort the units first to rank them by
    /// a key that text comparison gets wrong, such as a number.
    InputOrder,
}

/// One candidate unit in a merge-ordering plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MergeUnit {
    /// Unique identifier for the unit (for example a PR identifier).
    pub id: String,
    /// Resources this unit explicitly asks for / introduces as root entries.
    pub asked: BTreeSet<String>,
    /// Full set of resources this unit would build.
    pub builds: BTreeSet<String>,
}

/// Resources a later unit no longer needs to build after an earlier step lands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SavedWork {
    /// Later unit whose residual build set shrinks.
    pub unit: String,
    /// Resources removed from that unit's residual build set, sorted ascending.
    pub resources: Vec<String>,
}

/// One step in a planned merge order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MergeStep {
    /// 1-based position in the merge order.
    pub position: usize,
    /// Unit identifier chosen at this step.
    pub unit: String,
    /// Direct binding predecessors in the dependency graph, in [`TieBreak`] order.
    pub after: Vec<String>,
    /// Residual resources this unit still builds after all prior steps, sorted ascending.
    pub builds: Vec<String>,
    /// Downstream units whose residual build sets shrink because of this step.
    pub saves: Vec<SavedWork>,
    /// Human-readable explanation for why this unit was chosen next.
    pub reason: String,
}

/// Complete merge order plan with cycle reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MergeOrderPlan {
    /// Units treated as already merged, in [`TieBreak`] order and deduplicated.
    pub merged: Vec<String>,
    /// Planned merge steps in execution order (1-based positions).
    pub steps: Vec<MergeStep>,
    /// Strongly connected components of size >= 2, in [`TieBreak`] order.
    pub cycles: Vec<Vec<String>>,
}

/// Compute a deterministic merge order that builds shared resources once.
///
/// An inferred edge `A -> B` exists when a resource in `B.builds` is in
/// `A.asked` and not in `B.asked`. Additional directed edges `(from, to)` are
/// incorporated from `extra_edges`. Units named in `merged` seed the initially
/// installed resource set and are omitted from `steps`. Strongly connected
/// components of size `>= 2` are reported in `cycles`, with internal cycle
/// edges relaxed so greedy selection proceeds by smallest residual build set,
/// breaking ties by unit identifier ([`TieBreak::Id`]).
pub fn plan_merge_order(
    units: &[MergeUnit],
    extra_edges: &[(String, String)],
    merged: &[String],
) -> MergeOrderPlan {
    plan_merge_order_with(units, extra_edges, merged, TieBreak::Id)
}

/// [`plan_merge_order`] with a choice of how ties are broken.
///
/// When an identifier occurs more than once among the units that are not
/// merged, its first occurrence counts. With [`TieBreak::InputOrder`], names
/// in `merged` that belong to no unit come last, sorted as text.
///
/// ```
/// use std::collections::BTreeSet;
/// use wavesched::merge_order::{plan_merge_order_with, MergeUnit, TieBreak};
///
/// let units = ["9", "10"].map(|id| MergeUnit {
///     id: id.to_string(),
///     asked: BTreeSet::new(),
///     builds: BTreeSet::from([format!("module-{id}")]),
/// });
/// let first = |tie| plan_merge_order_with(&units, &[], &[], tie).steps[0].unit.clone();
/// assert_eq!(first(TieBreak::Id), "10");
/// assert_eq!(first(TieBreak::InputOrder), "9");
/// ```
pub fn plan_merge_order_with(
    units: &[MergeUnit],
    extra_edges: &[(String, String)],
    merged: &[String],
    tie_break: TieBreak,
) -> MergeOrderPlan {
    let mut merged_ids: Vec<String> = merged.to_vec();
    merged_ids.sort();
    merged_ids.dedup();
    if tie_break == TieBreak::InputOrder {
        let mut position: BTreeMap<&str, usize> = BTreeMap::new();
        for (index, unit) in units.iter().enumerate() {
            position.entry(unit.id.as_str()).or_insert(index);
        }
        merged_ids.sort_by_key(|id| position.get(id.as_str()).copied().unwrap_or(usize::MAX));
    }
    let merged_set: BTreeSet<&str> = merged_ids.iter().map(String::as_str).collect();

    let mut installed: BTreeSet<String> = BTreeSet::new();
    for unit in units {
        if merged_set.contains(unit.id.as_str()) {
            installed.extend(unit.builds.iter().cloned());
        }
    }

    // An index into `active` is a unit's rank: every tie and every list below
    // compares indices.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut active: Vec<&MergeUnit> = units
        .iter()
        .filter(|unit| !merged_set.contains(unit.id.as_str()) && seen.insert(unit.id.as_str()))
        .collect();
    if tie_break == TieBreak::Id {
        active.sort_by(|a, b| a.id.cmp(&b.id));
    }
    let n = active.len();

    let mut idx_of: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, unit) in active.iter().enumerate() {
        idx_of.insert(unit.id.as_str(), i);
    }

    let mut adj_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut askers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut builders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, unit) in active.iter().enumerate() {
        for resource in &unit.asked {
            askers.entry(resource.as_str()).or_default().push(index);
        }
        for resource in &unit.builds {
            builders.entry(resource.as_str()).or_default().push(index);
            if !unit.asked.contains(resource) {
                dependents.entry(resource.as_str()).or_default().push(index);
            }
        }
    }
    for (resource, froms) in &askers {
        let Some(tos) = dependents.get(resource) else {
            continue;
        };
        for &from in froms {
            for &to in tos {
                if from != to {
                    adj_sets[from].insert(to);
                }
            }
        }
    }

    for (from_id, to_id) in extra_edges {
        if from_id == to_id {
            continue;
        }
        if let (Some(&from), Some(&to)) = (idx_of.get(from_id.as_str()), idx_of.get(to_id.as_str()))
        {
            adj_sets[from].insert(to);
        }
    }

    let adj: Vec<Vec<usize>> = adj_sets
        .into_iter()
        .map(|targets| targets.into_iter().collect())
        .collect();

    let mut components: Vec<Vec<usize>> = Vec::new();
    let mut which: BTreeMap<usize, usize> = BTreeMap::new();
    for comp in tarjan_scc(n, &adj) {
        if comp.len() < 2 {
            continue;
        }
        for &idx in &comp {
            which.insert(idx, components.len());
        }
        components.push(comp);
    }
    components.sort();
    let cycles: Vec<Vec<String>> = components
        .into_iter()
        .map(|comp| comp.into_iter().map(|i| active[i].id.clone()).collect())
        .collect();

    let mut open: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for (from, targets) in adj.iter().enumerate() {
        for &to in targets {
            let inside = which
                .get(&from)
                .is_some_and(|cid| which.get(&to) == Some(cid));
            if !inside {
                open[to].insert(from);
            }
        }
    }
    let original = open.clone();
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (to, preds) in open.iter().enumerate() {
        for &from in preds {
            successors[from].push(to);
        }
    }

    let mut remaining: BTreeSet<usize> = (0..n).collect();
    let mut steps = Vec::with_capacity(n);

    while !remaining.is_empty() {
        let mut ready: Vec<usize> = remaining
            .iter()
            .copied()
            .filter(|&u| open[u].is_empty())
            .collect();
        if ready.is_empty() {
            ready.extend(remaining.iter().copied());
        }
        let pick = ready
            .into_iter()
            .min_by_key(|&u| (active[u].builds.difference(&installed).count(), u))
            .expect("ready is non-empty");

        let residual: Vec<String> = active[pick]
            .builds
            .difference(&installed)
            .cloned()
            .collect();
        let built: BTreeSet<&str> = residual.iter().map(String::as_str).collect();

        let mut touched = BTreeSet::new();
        for res in &residual {
            if let Some(indexes) = builders.get(res.as_str()) {
                for &other in indexes {
                    if other != pick && remaining.contains(&other) {
                        touched.insert(other);
                    }
                }
            }
        }
        let mut saves = Vec::new();
        for other in touched {
            let resources: Vec<String> = active[other]
                .builds
                .difference(&installed)
                .filter(|res| built.contains(res.as_str()))
                .cloned()
                .collect();
            if !resources.is_empty() {
                saves.push(SavedWork {
                    unit: active[other].id.clone(),
                    resources,
                });
            }
        }

        let count = residual.len();
        let reason = if which.contains_key(&pick) {
            format!("smallest residual build set ({count}) inside a cycle")
        } else {
            format!("smallest residual build set ({count})")
        };

        remaining.remove(&pick);
        for &succ in &successors[pick] {
            open[succ].remove(&pick);
        }
        installed.extend(residual.iter().cloned());

        let after: Vec<String> = original[pick]
            .iter()
            .map(|&p| active[p].id.clone())
            .collect();

        steps.push(MergeStep {
            position: steps.len() + 1,
            unit: active[pick].id.clone(),
            after,
            builds: residual,
            saves,
            reason,
        });
    }

    MergeOrderPlan {
        merged: merged_ids,
        steps,
        cycles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: &str, builds: &[&str], asked: &[&str]) -> MergeUnit {
        MergeUnit {
            id: id.to_string(),
            asked: asked.iter().map(|s| (*s).to_string()).collect(),
            builds: builds.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn tarjan_scc_finds_cycles_and_singletons() {
        let adj = [vec![1, 3], vec![2], vec![1], vec![]];
        let mut sccs = tarjan_scc(4, &adj);
        sccs.sort();
        assert_eq!(sccs, vec![vec![0], vec![1, 2], vec![3]]);
    }

    #[test]
    fn chain_diamond_cycle_merged_and_extra_edges() {
        let lib = "Lib/1.0";
        let mid = "Mid/1.0";
        let app = "App/2.0";

        let chain = plan_merge_order(
            &[
                unit("1", &[lib], &[lib]),
                unit("2", &[mid, lib], &[mid]),
                unit("3", &[app, mid, lib], &[app]),
            ],
            &[],
            &[],
        );
        assert!(chain.cycles.is_empty());
        assert_eq!(chain.steps.len(), 3);
        assert_eq!(chain.steps[0].position, 1);
        assert_eq!(chain.steps[0].unit, "1");
        assert_eq!(chain.steps[0].builds, vec![lib]);
        assert_eq!(chain.steps[0].saves.len(), 2);
        assert_eq!(chain.steps[1].after, vec!["1"]);
        assert_eq!(chain.steps[1].builds, vec![mid]);
        assert_eq!(chain.steps[2].after, vec!["1", "2"]);
        assert_eq!(chain.steps[2].builds, vec![app]);

        let cycle = plan_merge_order(
            &[
                unit("2", &[lib, mid], &[mid]),
                unit("1", &[lib, mid], &[lib]),
            ],
            &[],
            &[],
        );
        assert_eq!(cycle.cycles, vec![vec!["1".to_string(), "2".to_string()]]);
        assert_eq!(cycle.steps[0].unit, "1");
        assert!(cycle.steps[0].reason.contains("inside a cycle"));
        assert!(cycle.steps[1].builds.is_empty());

        let with_merged = plan_merge_order(
            &[
                unit("1", &[lib], &[lib]),
                unit("2", &[mid, lib], &[mid]),
                unit("3", &[app, mid, lib], &[app]),
            ],
            &[],
            &["1".to_string()],
        );
        assert_eq!(with_merged.merged, vec!["1".to_string()]);
        assert_eq!(with_merged.steps.len(), 2);
        assert_eq!(with_merged.steps[0].unit, "2");
        assert_eq!(with_merged.steps[0].builds, vec![mid]);

        let forced = plan_merge_order(
            &[unit("a", &["X/1"], &["X/1"]), unit("b", &["Y/1"], &["Y/1"])],
            &[("b".to_string(), "a".to_string())],
            &[],
        );
        assert_eq!(forced.steps[0].unit, "b");
        assert_eq!(forced.steps[1].unit, "a");
        assert_eq!(forced.steps[1].after, vec!["b".to_string()]);
    }
}
