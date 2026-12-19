//! Topological dependency waves and multi-order merging.

use std::collections::{BTreeMap, BTreeSet};

/// One topological wave of mutually independent items.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DepWave {
    /// Zero-based wave number; all prerequisites of wave `k` appear in waves `< k`.
    pub index: usize,
    /// Zero-based indices into the input item slice, sorted ascending.
    pub item_indices: Vec<usize>,
    /// Item identifiers corresponding 1-to-1 with `item_indices`.
    pub items: Vec<String>,
    /// Sum of weights across `items`.
    pub weight: u64,
}

/// Partition an ordered list of items into topological dependency waves.
///
/// `direct_deps` maps each item identifier to its direct prerequisite
/// identifiers. A path through identifiers that are not in `items` still
/// orders the two endpoints. Duplicate entries for the same identifier keep
/// their original list order in separate waves, unless that identifier can
/// reach itself and the duplicates collapse into a cycle. Any dependency
/// cycle falls back safely to single-item waves in input order.
///
/// Scheduling edges are the direct (and externally bridged) prerequisites,
/// not the full transitive closure, so a sparse chain stays linear in the
/// number of items and dependency edges.
pub fn group_into_waves(
    items: &[String],
    direct_deps: &BTreeMap<String, BTreeSet<String>>,
    weight: &dyn Fn(&str) -> u64,
) -> Vec<DepWave> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }

    let mut positions: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, id) in items.iter().enumerate() {
        positions.entry(id.as_str()).or_default().push(i);
    }
    let anchors: BTreeSet<&str> = positions.keys().copied().collect();
    let prereqs = bridged_prereqs(&anchors, direct_deps);

    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];
    for (i, id) in items.iter().enumerate() {
        let mut preds = BTreeSet::new();
        if let Some(ids) = prereqs.get(id.as_str()) {
            for pred_id in ids {
                if let Some(occs) = positions.get(pred_id) {
                    for &j in occs {
                        if j != i {
                            preds.insert(j);
                        }
                    }
                }
            }
        }
        let self_reachable = prereqs
            .get(id.as_str())
            .is_some_and(|ids| ids.contains(id.as_str()));
        if let Some(occs) = positions.get(id.as_str()) {
            let pos = occs.binary_search(&i).expect("index recorded for item");
            if self_reachable {
                if occs.len() > 1 {
                    preds.insert(occs[(pos + 1) % occs.len()]);
                }
            } else if pos > 0 {
                preds.insert(occs[pos - 1]);
            }
        }
        in_degree[i] = preds.len();
        for j in preds {
            dependents[j].push(i);
        }
    }

    let mut waves: Vec<DepWave> = Vec::new();
    let mut placed = vec![false; n];
    let mut ready: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();

    while !ready.is_empty() {
        ready.sort_unstable();
        let mut next_ready = Vec::new();
        let mut wave_items = Vec::with_capacity(ready.len());
        let mut wave_weight = 0u64;
        for &i in &ready {
            placed[i] = true;
            wave_items.push(items[i].clone());
            wave_weight = wave_weight.saturating_add(weight(&items[i]));
            for &dep_i in &dependents[i] {
                in_degree[dep_i] -= 1;
                if in_degree[dep_i] == 0 {
                    next_ready.push(dep_i);
                }
            }
        }
        waves.push(DepWave {
            index: waves.len(),
            item_indices: ready,
            items: wave_items,
            weight: wave_weight,
        });
        ready = next_ready;
    }

    for (i, &was_placed) in placed.iter().enumerate() {
        if !was_placed {
            waves.push(DepWave {
                index: waves.len(),
                item_indices: vec![i],
                items: vec![items[i].clone()],
                weight: weight(&items[i]),
            });
        }
    }

    waves
}

/// Merge multiple dependency orders into one order that respects every input
/// order and any transitive prerequisites declared in `direct_deps`.
///
/// An item is eligible next when it heads an input order, does not appear after
/// the head of any other input order, and has no unplaced prerequisite
/// reachable through `direct_deps`. Contradictory orders or cycles fall back
/// safely to the first remaining head.
pub fn merge_orders(
    orders: &[Vec<String>],
    direct_deps: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    let mut rest: Vec<Vec<&str>> = orders
        .iter()
        .map(|order| order.iter().map(String::as_str).collect())
        .collect();
    let reach = if direct_deps.is_empty() {
        None
    } else {
        Some(AnchorReach::build(
            orders
                .iter()
                .flat_map(|order| order.iter().map(String::as_str)),
            direct_deps,
        ))
    };
    let mut unplaced = reach.as_ref().map(AnchorReach::full_mask);

    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    loop {
        for order in &mut rest {
            order.retain(|item| !placed.contains(item));
        }
        let heads: Vec<&str> = rest.iter().filter_map(|o| o.first().copied()).collect();
        let Some(&first) = heads.first() else {
            break;
        };
        let free = |item: &str| {
            let not_behind = rest
                .iter()
                .all(|order| !order.iter().skip(1).any(|x| *x == item));
            if !not_behind {
                return false;
            }
            match (&reach, &unplaced) {
                (Some(reach), Some(mask)) => reach.allows(item, mask),
                _ => true,
            }
        };
        let pick = heads.iter().copied().find(|m| free(m)).unwrap_or(first);
        placed.insert(pick);
        if let (Some(reach), Some(mask)) = (&reach, unplaced.as_mut()) {
            reach.clear_bit(pick, mask);
        }
        out.push(pick.to_string());
    }
    out
}

/// Prerequisites in `anchors` reached by walking through non-anchor nodes only.
///
/// Stopping at the first anchor keeps the wave graph sparse. Self-ids are
/// included when an anchor can reach itself.
fn bridged_prereqs<'a>(
    anchors: &BTreeSet<&'a str>,
    direct_deps: &'a BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut out = BTreeMap::new();
    for &item in anchors {
        let mut found = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack = Vec::new();
        if let Some(deps) = direct_deps.get(item) {
            stack.extend(deps.iter().map(String::as_str));
        }
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if anchors.contains(cur) {
                found.insert(cur);
                continue;
            }
            if let Some(nexts) = direct_deps.get(cur) {
                for dep in nexts {
                    if !seen.contains(dep.as_str()) {
                        stack.push(dep.as_str());
                    }
                }
            }
        }
        out.insert(item, found);
    }
    out
}

struct AnchorReach<'a> {
    anchors: Vec<&'a str>,
    bit_of: BTreeMap<&'a str, usize>,
    words: usize,
    rows: Vec<u64>,
}

impl<'a> AnchorReach<'a> {
    fn build(
        ids: impl IntoIterator<Item = &'a str>,
        direct_deps: &'a BTreeMap<String, BTreeSet<String>>,
    ) -> Self {
        let anchors: Vec<&str> = ids
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let bit_of = anchors
            .iter()
            .enumerate()
            .map(|(bit, id)| (*id, bit))
            .collect::<BTreeMap<_, _>>();
        let words = anchors.len().div_ceil(64);
        let rows = dag_anchor_rows(&anchors, &bit_of, direct_deps)
            .unwrap_or_else(|| slow_anchor_rows(&anchors, &bit_of, direct_deps));
        Self {
            anchors,
            bit_of,
            words,
            rows,
        }
    }

    fn full_mask(&self) -> Vec<u64> {
        if self.anchors.is_empty() {
            return Vec::new();
        }
        let mut mask = vec![u64::MAX; self.words];
        let tail = self.anchors.len() % 64;
        if tail != 0 {
            let last = self.words - 1;
            mask[last] = (1u64 << tail) - 1;
        }
        mask
    }

    fn allows(&self, item: &str, unplaced: &[u64]) -> bool {
        let Some(&bit) = self.bit_of.get(item) else {
            return true;
        };
        let start = bit * self.words;
        for (word, unplaced_word) in unplaced.iter().enumerate() {
            let mut hit = self.rows[start + word] & unplaced_word;
            if bit / 64 == word {
                hit &= !(1u64 << (bit % 64));
            }
            if hit != 0 {
                return false;
            }
        }
        true
    }

    fn clear_bit(&self, item: &str, unplaced: &mut [u64]) {
        if let Some(&bit) = self.bit_of.get(item) {
            let word = bit / 64;
            unplaced[word] &= !(1u64 << (bit % 64));
        }
    }
}

fn dag_anchor_rows<'a>(
    anchors: &[&'a str],
    bit_of: &BTreeMap<&'a str, usize>,
    direct_deps: &'a BTreeMap<String, BTreeSet<String>>,
) -> Option<Vec<u64>> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<&str> = anchors.to_vec();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if let Some(deps) = direct_deps.get(cur) {
            stack.extend(deps.iter().map(String::as_str));
        }
    }
    let nodes: Vec<&str> = seen.into_iter().collect();
    let node_of: BTreeMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(idx, id)| (*id, idx))
        .collect();
    let n = nodes.len();
    let mut indeg = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (u, id) in nodes.iter().enumerate() {
        if let Some(deps) = direct_deps.get(*id) {
            for dep in deps {
                let v = node_of[dep.as_str()];
                indeg[u] += 1;
                dependents[v].push(u);
            }
        }
    }

    let words = anchors.len().div_ceil(64);
    let mut bits = vec![0u64; n.saturating_mul(words)];
    let mut ready: Vec<usize> = indeg
        .iter()
        .enumerate()
        .filter(|(_, deg)| **deg == 0)
        .map(|(idx, _)| idx)
        .collect();
    let mut processed = 0usize;
    while let Some(u) = ready.pop() {
        processed += 1;
        if let Some(deps) = direct_deps.get(nodes[u]) {
            for dep in deps {
                let v = node_of[dep.as_str()];
                if let Some(&bit) = bit_of.get(dep.as_str()) {
                    bits[u * words + bit / 64] |= 1u64 << (bit % 64);
                }
                or_bit_row(&mut bits, u, v, words);
            }
        }
        for &parent in &dependents[u] {
            indeg[parent] -= 1;
            if indeg[parent] == 0 {
                ready.push(parent);
            }
        }
    }
    if processed != n {
        return None;
    }

    let mut rows = vec![0u64; anchors.len().saturating_mul(words)];
    for (bit, id) in anchors.iter().enumerate() {
        let node = node_of[id];
        rows[bit * words..(bit + 1) * words]
            .copy_from_slice(&bits[node * words..(node + 1) * words]);
    }
    Some(rows)
}

fn or_bit_row(bits: &mut [u64], dst: usize, src: usize, words: usize) {
    if words == 0 || dst == src {
        return;
    }
    if dst < src {
        let (left, right) = bits.split_at_mut(src * words);
        let from = &right[..words];
        let into = &mut left[dst * words..dst * words + words];
        for (slot, add) in into.iter_mut().zip(from.iter()) {
            *slot |= *add;
        }
    } else {
        let (left, right) = bits.split_at_mut(dst * words);
        let from = &left[src * words..src * words + words];
        let into = &mut right[..words];
        for (slot, add) in into.iter_mut().zip(from.iter()) {
            *slot |= *add;
        }
    }
}

fn slow_anchor_rows<'a>(
    anchors: &[&'a str],
    bit_of: &BTreeMap<&'a str, usize>,
    direct_deps: &'a BTreeMap<String, BTreeSet<String>>,
) -> Vec<u64> {
    let words = anchors.len().div_ceil(64);
    let mut rows = vec![0u64; anchors.len().saturating_mul(words)];
    for (bit, start) in anchors.iter().enumerate() {
        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();
        if let Some(deps) = direct_deps.get(*start) {
            stack.extend(deps.iter().map(String::as_str));
        }
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(&reached) = bit_of.get(cur) {
                rows[bit * words + reached / 64] |= 1u64 << (reached % 64);
            }
            if let Some(nexts) = direct_deps.get(cur) {
                for dep in nexts {
                    if !visited.contains(dep.as_str()) {
                        stack.push(dep.as_str());
                    }
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep_map(edges: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        edges
            .iter()
            .map(|(k, vs)| {
                (
                    (*k).to_string(),
                    vs.iter().map(|v| (*v).to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn waves_group_independent_and_transitive_deps_with_weights() {
        let items: Vec<String> = ["A/1", "B/1", "C/1", "D/1"]
            .into_iter()
            .map(String::from)
            .collect();
        let deps = dep_map(&[
            ("B/1", &["A/1"]),
            ("C/1", &["A/1"]),
            ("D/1", &["B/1", "C/1"]),
        ]);
        let weight = |name: &str| match name {
            "A/1" => 2,
            "B/1" => 3,
            "C/1" => 5,
            _ => 7,
        };
        let waves = group_into_waves(&items, &deps, &weight);
        assert_eq!(waves.len(), 3);
        assert_eq!(waves[0].item_indices, vec![0]);
        assert_eq!(waves[0].weight, 2);
        assert_eq!(waves[1].item_indices, vec![1, 2]);
        assert_eq!(waves[1].weight, 8);
        assert_eq!(waves[2].item_indices, vec![3]);
        assert_eq!(waves[2].weight, 7);
    }

    #[test]
    fn waves_handle_indirect_duplicates_and_cycles() {
        let indirect: Vec<String> = ["A/1", "B/1"].into_iter().map(String::from).collect();
        let indirect_deps = dep_map(&[("B/1", &["X/1"]), ("X/1", &["A/1"])]);
        let waves = group_into_waves(&indirect, &indirect_deps, &|_| 1);
        assert_eq!(waves.len(), 2);
        assert_eq!(waves[0].items, vec!["A/1"]);
        assert_eq!(waves[1].items, vec!["B/1"]);

        let dup: Vec<String> = ["A/1", "A/1"].into_iter().map(String::from).collect();
        let waves = group_into_waves(&dup, &BTreeMap::new(), &|_| 1);
        assert_eq!(waves.len(), 2);
        assert_eq!(waves[0].item_indices, vec![0]);
        assert_eq!(waves[1].item_indices, vec![1]);

        let cyclic: Vec<String> = ["A/1", "B/1"].into_iter().map(String::from).collect();
        let cyc_deps = dep_map(&[("A/1", &["B/1"]), ("B/1", &["A/1"])]);
        let waves = group_into_waves(&cyclic, &cyc_deps, &|_| 4);
        assert_eq!(waves.len(), 2);
        assert_eq!(waves[0].items, vec!["A/1"]);
        assert_eq!(waves[0].weight, 4);
        assert_eq!(waves[1].items, vec!["B/1"]);
        assert_eq!(waves[1].weight, 4);
    }

    #[test]
    fn merge_orders_preserves_input_orders_and_direct_deps() {
        let a: Vec<String> = ["M/1", "A/1"].into_iter().map(String::from).collect();
        let b: Vec<String> = ["N/1", "P/1", "M/1", "B/1"]
            .into_iter()
            .map(String::from)
            .collect();
        let merged = merge_orders(&[a, b], &BTreeMap::new());
        let pos = |m: &str| merged.iter().position(|x| x == m).unwrap();
        assert_eq!(merged.len(), 5);
        assert!(pos("N/1") < pos("P/1") && pos("P/1") < pos("M/1"));
        assert!(pos("M/1") < pos("A/1") && pos("M/1") < pos("B/1"));

        let orders = [
            vec!["B/1".to_string(), "C/1".to_string()],
            vec!["A/1".to_string()],
        ];
        let deps = dep_map(&[("B/1", &["A/1"])]);
        let merged_with_deps = merge_orders(&orders, &deps);
        assert_eq!(merged_with_deps, vec!["A/1", "B/1", "C/1"]);
    }
}
