//! Critical Path Method (CPM) schedule analysis, topological wave layering,
//! work/span parallelism bounds (Brent's theorem), and transitive reduction.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Input item for Critical Path Method analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CpmItem {
    /// Unique identifier for the work item.
    pub id: String,
    /// Work duration or cost weight.
    pub weight: u64,
    /// Identifiers of prerequisite items that must complete before this item.
    pub deps: Vec<String>,
}

/// Computed CPM schedule metrics for one work item.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CpmNode {
    /// Item identifier.
    pub id: String,
    /// Item duration or cost weight.
    pub weight: u64,
    /// Earliest start time.
    pub es: u64,
    /// Earliest finish time (`es + weight`).
    pub ef: u64,
    /// Latest start time without delaying overall makespan.
    pub ls: u64,
    /// Latest finish time without delaying overall makespan.
    pub lf: u64,
    /// Total float (`ls - es`).
    pub total_float: u64,
    /// Free float before delaying any immediate successor's `es`.
    pub free_float: u64,
    /// Whether this item sits on a critical path (`makespan > 0 && total_float == 0`).
    pub critical: bool,
    /// Zero-based topological execution wave index.
    pub wave: usize,
    /// Number of distinct transitive dependents reachable from this item.
    pub unblock_count: usize,
}

/// Complete CPM schedule report over a set of work items.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CpmReport {
    /// Sum of weights across acyclic items.
    pub total_work: u64,
    /// Critical path span (maximum earliest finish time).
    pub makespan: u64,
    /// Average parallelism ratio `total_work / makespan` (`0.0` when `makespan == 0`).
    pub work_span_ratio: f64,
    /// Maximum number of items in any topological wave.
    pub max_parallelism: usize,
    /// Topological execution waves; each wave holds sorted item identifiers.
    pub waves: Vec<Vec<String>>,
    /// One deterministic longest critical path from root to sink.
    pub critical_path: Vec<String>,
    /// Per-node CPM schedule metrics sorted by `(wave, total_float, id)`.
    pub nodes: Vec<CpmNode>,
    /// Transitive-reduction redundant edges `(parent, child)` sorted lexicographically.
    pub redundant_edges: Vec<(String, String)>,
    /// Whether any dependency cycle was detected.
    pub has_cycle: bool,
    /// Sorted identifiers of items participating in or blocked by a cycle.
    pub cycle_nodes: Vec<String>,
    /// Whether a published `u64` timestamp or acyclic weight sum saturated.
    ///
    /// Sums are computed in `u128`. Criticality, float ordering, and
    /// [`CpmReport::critical_path`] use those exact sums; the `u64` fields
    /// saturate at [`u64::MAX`] when this flag is set.
    #[cfg_attr(feature = "serde", serde(default))]
    pub time_overflow: bool,
}

/// Run deterministic Critical Path Method analysis over `items`.
///
/// Duplicate item IDs are deduplicated deterministically (first occurrence per
/// sorted ID). Dependencies not present in `items` and self-loops are ignored.
/// Dependency cycles never panic: unvisited items are reported in `cycle_nodes`
/// and placed into a final wave after all acyclic waves. Critical-path sums use
/// `u128`, so a `u64` overflow sets [`CpmReport::time_overflow`] and saturates
/// the published fields without moving the critical path.
pub fn analyze(items: &[CpmItem]) -> CpmReport {
    let mut by_id: BTreeMap<&str, &CpmItem> = BTreeMap::new();
    for item in items {
        by_id.entry(item.id.as_str()).or_insert(item);
    }
    let sorted: Vec<&CpmItem> = by_id.into_values().collect();
    let n = sorted.len();

    if n == 0 {
        return CpmReport {
            total_work: 0,
            makespan: 0,
            work_span_ratio: 0.0,
            max_parallelism: 0,
            waves: Vec::new(),
            critical_path: Vec::new(),
            nodes: Vec::new(),
            redundant_edges: Vec::new(),
            has_cycle: false,
            cycle_nodes: Vec::new(),
            time_overflow: false,
        };
    }

    let mut idx_of: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, item) in sorted.iter().enumerate() {
        idx_of.insert(item.id.as_str(), i);
    }

    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];

    for (child_idx, item) in sorted.iter().enumerate() {
        let mut seen_p: BTreeSet<usize> = BTreeSet::new();
        for dep in &item.deps {
            let Some(&p_idx) = idx_of.get(dep.as_str()) else {
                continue;
            };
            if p_idx != child_idx && seen_p.insert(p_idx) {
                succs[p_idx].push(child_idx);
                preds[child_idx].push(p_idx);
                indeg[child_idx] += 1;
            }
        }
    }
    for list in &mut succs {
        list.sort_unstable();
    }
    for list in &mut preds {
        list.sort_unstable();
    }

    // Kahn topological sort with longest-hop wave depth.
    let mut queue: VecDeque<usize> = VecDeque::new();
    for (i, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            queue.push_back(i);
        }
    }
    let mut topo: Vec<usize> = Vec::with_capacity(n);
    let mut in_topo: Vec<bool> = vec![false; n];
    let mut wave_of: Vec<usize> = vec![0; n];

    while let Some(u) = queue.pop_front() {
        topo.push(u);
        in_topo[u] = true;
        for &v in &succs[u] {
            wave_of[v] = wave_of[v].max(wave_of[u] + 1);
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 {
                queue.push_back(v);
            }
        }
    }

    let mut cycle_indices: Vec<usize> = Vec::new();
    for (i, &visited) in in_topo.iter().enumerate() {
        if !visited {
            cycle_indices.push(i);
        }
    }
    let cycle_nodes: Vec<String> = cycle_indices
        .iter()
        .map(|&i| sorted[i].id.clone())
        .collect();
    let has_cycle = !cycle_nodes.is_empty();

    // Forward and backward passes use exact u128 timestamps. Published u64
    // fields saturate, and `time_overflow` records that loss.
    let mut overflow = false;
    let mut es = vec![0u128; n];
    let mut ef = vec![0u128; n];
    for &u in &topo {
        let start = preds[u]
            .iter()
            .filter(|&&p| in_topo[p])
            .map(|&p| ef[p])
            .max()
            .unwrap_or(0);
        es[u] = start;
        ef[u] = add_time(start, u128::from(sorted[u].weight), &mut overflow);
    }
    let makespan_exact = topo.iter().map(|&u| ef[u]).max().unwrap_or(0);
    let mut total_work_exact = 0u128;
    for &u in &topo {
        total_work_exact = add_time(
            total_work_exact,
            u128::from(sorted[u].weight),
            &mut overflow,
        );
    }

    let mut lf = vec![makespan_exact; n];
    let mut ls = vec![makespan_exact; n];
    let mut rem_span = vec![0u128; n];
    for &u in topo.iter().rev() {
        let finish = succs[u]
            .iter()
            .filter(|&&v| in_topo[v])
            .map(|&v| ls[v])
            .min()
            .unwrap_or(makespan_exact);
        lf[u] = finish;
        ls[u] = finish.saturating_sub(u128::from(sorted[u].weight));

        let best_succ = succs[u]
            .iter()
            .filter(|&&v| in_topo[v])
            .map(|&v| rem_span[v])
            .max()
            .unwrap_or(0);
        rem_span[u] = add_time(u128::from(sorted[u].weight), best_succ, &mut overflow);
    }

    // Build topological waves (plus a trailing wave for any cycle nodes).
    let acyclic_wave_count = if topo.is_empty() {
        0
    } else {
        topo.iter().map(|&u| wave_of[u]).max().unwrap_or(0) + 1
    };
    let mut waves: Vec<Vec<String>> = vec![Vec::new(); acyclic_wave_count];
    for &u in &topo {
        waves[wave_of[u]].push(sorted[u].id.clone());
    }
    for wave in &mut waves {
        wave.sort();
    }
    if has_cycle {
        let cycle_wave_idx = waves.len();
        for &i in &cycle_indices {
            wave_of[i] = cycle_wave_idx;
            es[i] = makespan_exact;
            ef[i] = add_time(makespan_exact, u128::from(sorted[i].weight), &mut overflow);
            ls[i] = makespan_exact;
            lf[i] = ef[i];
        }
        waves.push(cycle_nodes.clone());
    }
    let max_parallelism = waves.iter().map(Vec::len).max().unwrap_or(0);

    // Deterministic longest critical path from a critical root to a critical sink.
    let mut critical_path = Vec::new();
    if makespan_exact > 0 {
        let start = (0..n)
            .find(|&i| in_topo[i] && preds[i].is_empty() && es[i] == 0 && ls[i] == 0)
            .or_else(|| (0..n).find(|&i| in_topo[i] && es[i] == 0 && ls[i] == 0));
        if let Some(mut cur) = start {
            let mut visited_cp: BTreeSet<usize> = BTreeSet::new();
            while visited_cp.insert(cur) {
                critical_path.push(sorted[cur].id.clone());
                let next = succs[cur]
                    .iter()
                    .copied()
                    .filter(|&v| {
                        in_topo[v] && !visited_cp.contains(&v) && ls[v] == es[v] && es[v] == ef[cur]
                    })
                    .max_by(|&a, &b| rem_span[a].cmp(&rem_span[b]).then_with(|| b.cmp(&a)));
                match next {
                    Some(v) => cur = v,
                    None => break,
                }
            }
        }
    }

    let descendants = acyclic_descendants(n, &topo, &succs, &in_topo);
    let mut redundant_edges = Vec::new();
    for (u, &visited) in in_topo.iter().enumerate() {
        if !visited {
            continue;
        }
        for &v in &succs[u] {
            if !in_topo[v] {
                continue;
            }
            let indirect = succs[u]
                .iter()
                .any(|&w| w != v && in_topo[w] && descendants.contains(w, v));
            if indirect {
                redundant_edges.push((sorted[u].id.clone(), sorted[v].id.clone()));
            }
        }
    }
    redundant_edges.sort();

    let unblock_counts: Vec<usize> = if !has_cycle {
        (0..n).map(|i| descendants.count(i)).collect()
    } else {
        let mut seen = vec![0u32; n];
        (0..n)
            .map(|start| {
                let stamp = u32::try_from(start).unwrap_or(0).saturating_add(1);
                if stamp == 1 {
                    seen.fill(0);
                }
                count_reachable(start, &succs, &mut seen, stamp)
            })
            .collect()
    };

    let mut exact_tf = vec![0u128; n];
    let mut exact_ff = vec![0u128; n];
    let mut critical = vec![false; n];
    for i in 0..n {
        if in_topo[i] {
            exact_tf[i] = ls[i].saturating_sub(es[i]);
            exact_ff[i] = succs[i]
                .iter()
                .filter(|&&v| in_topo[v])
                .map(|&v| es[v].saturating_sub(ef[i]))
                .min()
                .unwrap_or_else(|| makespan_exact.saturating_sub(ef[i]));
            critical[i] = makespan_exact > 0 && exact_tf[i] == 0;
        }
    }

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        wave_of[a]
            .cmp(&wave_of[b])
            .then_with(|| exact_tf[a].cmp(&exact_tf[b]))
            .then_with(|| sorted[a].id.cmp(&sorted[b].id))
    });

    let nodes = order
        .into_iter()
        .map(|i| CpmNode {
            id: sorted[i].id.clone(),
            weight: sorted[i].weight,
            es: publish_u64(es[i], &mut overflow),
            ef: publish_u64(ef[i], &mut overflow),
            ls: publish_u64(ls[i], &mut overflow),
            lf: publish_u64(lf[i], &mut overflow),
            total_float: publish_u64(exact_tf[i], &mut overflow),
            free_float: publish_u64(exact_ff[i], &mut overflow),
            critical: critical[i],
            wave: wave_of[i],
            unblock_count: unblock_counts[i],
        })
        .collect();

    let makespan = publish_u64(makespan_exact, &mut overflow);
    let total_work = publish_u64(total_work_exact, &mut overflow);
    let work_span_ratio = if makespan_exact > 0 {
        (total_work_exact as f64) / (makespan_exact as f64)
    } else {
        0.0
    };

    CpmReport {
        total_work,
        makespan,
        work_span_ratio,
        max_parallelism,
        waves,
        critical_path,
        nodes,
        redundant_edges,
        has_cycle,
        cycle_nodes,
        time_overflow: overflow,
    }
}

fn add_time(left: u128, right: u128, overflow: &mut bool) -> u128 {
    match left.checked_add(right) {
        Some(sum) => sum,
        None => {
            *overflow = true;
            u128::MAX
        }
    }
}

fn publish_u64(value: u128, overflow: &mut bool) -> u64 {
    if value > u128::from(u64::MAX) {
        *overflow = true;
        u64::MAX
    } else {
        u64::try_from(value).unwrap_or(u64::MAX)
    }
}

struct BitRows {
    words: usize,
    data: Vec<u64>,
}

impl BitRows {
    fn new(n: usize) -> Self {
        let words = n.div_ceil(64);
        Self {
            words,
            data: vec![0; n.saturating_mul(words)],
        }
    }

    fn set(&mut self, row: usize, bit: usize) {
        let index = row * self.words + bit / 64;
        self.data[index] |= 1u64 << (bit % 64);
    }

    fn or_row(&mut self, dst: usize, src: usize) {
        let words = self.words;
        if words == 0 || dst == src {
            return;
        }
        if dst < src {
            let (left, right) = self.data.split_at_mut(src * words);
            let from = &right[..words];
            let into = &mut left[dst * words..dst * words + words];
            for (slot, add) in into.iter_mut().zip(from.iter()) {
                *slot |= *add;
            }
        } else {
            let (left, right) = self.data.split_at_mut(dst * words);
            let from = &left[src * words..src * words + words];
            let into = &mut right[..words];
            for (slot, add) in into.iter_mut().zip(from.iter()) {
                *slot |= *add;
            }
        }
    }

    fn contains(&self, row: usize, bit: usize) -> bool {
        let index = row * self.words + bit / 64;
        self.data[index] & (1u64 << (bit % 64)) != 0
    }

    fn count(&self, row: usize) -> usize {
        let start = row * self.words;
        self.data[start..start + self.words]
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum()
    }
}

fn acyclic_descendants(
    n: usize,
    topo: &[usize],
    succs: &[Vec<usize>],
    in_topo: &[bool],
) -> BitRows {
    let mut rows = BitRows::new(n);
    for &u in topo.iter().rev() {
        for &v in &succs[u] {
            if in_topo[v] {
                rows.set(u, v);
                rows.or_row(u, v);
            }
        }
    }
    rows
}

fn count_reachable(start: usize, succs: &[Vec<usize>], seen: &mut [u32], stamp: u32) -> usize {
    let mut stack = Vec::new();
    let mut count = 0usize;
    for &v in &succs[start] {
        if v != start && seen[v] != stamp {
            seen[v] = stamp;
            stack.push(v);
            count += 1;
        }
    }
    while let Some(cur) = stack.pop() {
        for &next in &succs[cur] {
            if next != start && seen[next] != stamp {
                seen[next] = stamp;
                stack.push(next);
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, weight: u64, deps: &[&str]) -> CpmItem {
        CpmItem {
            id: id.to_string(),
            weight,
            deps: deps.iter().map(|d| (*d).to_string()).collect(),
        }
    }

    #[test]
    fn empty_input_produces_zero_report() {
        let rep = analyze(&[]);
        assert_eq!(rep.total_work, 0);
        assert_eq!(rep.makespan, 0);
        assert_eq!(rep.work_span_ratio, 0.0);
        assert_eq!(rep.max_parallelism, 0);
        assert!(rep.waves.is_empty());
        assert!(rep.critical_path.is_empty());
        assert!(rep.nodes.is_empty());
        assert!(rep.redundant_edges.is_empty());
        assert!(!rep.has_cycle);
        assert!(rep.cycle_nodes.is_empty());
    }

    #[test]
    fn unit_weight_claimdag_parity_and_redundant_edges() {
        let items = [
            item("a", 1, &[]),
            item("b", 1, &["a"]),
            item("c", 1, &["b", "a"]),
            item("d", 1, &["a"]),
        ];
        let rep = analyze(&items);
        assert_eq!(rep.total_work, 4);
        assert_eq!(rep.makespan, 3);
        assert_eq!(rep.max_parallelism, 2);
        assert!((rep.work_span_ratio - (4.0 / 3.0)).abs() < 1e-12);
        assert_eq!(rep.critical_path, vec!["a", "b", "c"]);
        assert_eq!(
            rep.redundant_edges,
            vec![("a".to_string(), "c".to_string())]
        );
        assert!(!rep.has_cycle);

        let a_node = rep.nodes.iter().find(|n| n.id == "a").unwrap();
        assert_eq!(a_node.unblock_count, 3);
        assert!(a_node.critical);

        let d_node = rep.nodes.iter().find(|n| n.id == "d").unwrap();
        assert_eq!(d_node.es, 1);
        assert_eq!(d_node.ef, 2);
        assert_eq!(d_node.ls, 2);
        assert_eq!(d_node.lf, 3);
        assert_eq!(d_node.total_float, 1);
        assert_eq!(d_node.free_float, 1);
        assert!(!d_node.critical);
        assert_eq!(d_node.wave, 1);
        assert_eq!(d_node.unblock_count, 0);
    }

    #[test]
    fn weighted_dag_separates_hop_waves_from_time_span() {
        let items = [
            item("a", 10, &[]),
            item("b", 2, &["a"]),
            item("c", 1, &[]),
            item("d", 3, &["c"]),
            item("e", 1, &["b", "d"]),
        ];
        let rep = analyze(&items);
        assert_eq!(rep.total_work, 17);
        assert_eq!(rep.makespan, 13);
        assert_eq!(rep.critical_path, vec!["a", "b", "e"]);
        assert_eq!(
            rep.waves,
            vec![
                vec!["a".to_string(), "c".to_string()],
                vec!["b".to_string(), "d".to_string()],
                vec!["e".to_string()],
            ]
        );
        let d_node = rep.nodes.iter().find(|n| n.id == "d").unwrap();
        assert_eq!(d_node.es, 1);
        assert_eq!(d_node.ef, 4);
        assert_eq!(d_node.ls, 9);
        assert_eq!(d_node.lf, 12);
        assert_eq!(d_node.total_float, 8);
        assert_eq!(d_node.free_float, 8);
    }

    #[test]
    fn cycles_are_reported_safely_without_panicking() {
        let items = [
            item("root", 4, &[]),
            item("x", 2, &["y", "root"]),
            item("y", 3, &["x"]),
        ];
        let rep = analyze(&items);
        assert!(rep.has_cycle);
        assert_eq!(rep.cycle_nodes, vec!["x".to_string(), "y".to_string()]);
        assert_eq!(rep.total_work, 4);
        assert_eq!(rep.makespan, 4);
        assert_eq!(rep.critical_path, vec!["root".to_string()]);
        assert_eq!(
            rep.waves,
            vec![
                vec!["root".to_string()],
                vec!["x".to_string(), "y".to_string()],
            ]
        );
        assert!(!rep.time_overflow);
    }

    #[test]
    fn saturated_u64_sums_keep_the_true_critical_path() {
        let items = [
            item("a", u64::MAX, &[]),
            item("b", u64::MAX, &["a"]),
            item("c", 1, &[]),
        ];
        let rep = analyze(&items);
        assert!(rep.time_overflow);
        assert!(!rep.has_cycle);
        assert_eq!(rep.makespan, u64::MAX);
        assert_eq!(rep.total_work, u64::MAX);
        assert_eq!(rep.critical_path, vec!["a".to_string(), "b".to_string()]);
        assert!(rep.nodes.iter().find(|n| n.id == "a").unwrap().critical);
        assert!(rep.nodes.iter().find(|n| n.id == "b").unwrap().critical);
        let off = rep.nodes.iter().find(|n| n.id == "c").unwrap();
        assert!(!off.critical);
        assert_eq!(off.es, 0);
        assert_eq!(off.ef, 1);

        let single = analyze(&[item("only", u64::MAX, &["only"])]);
        assert!(!single.time_overflow);
        assert!(!single.has_cycle);
        assert_eq!(single.makespan, u64::MAX);
        assert_eq!(single.critical_path, vec!["only".to_string()]);
    }
}
