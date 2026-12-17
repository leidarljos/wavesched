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
/// identifiers. Transitive dependencies through items outside `items` are
/// preserved so `B` is placed in a later wave than `A` whenever `B -> ... -> A`.
/// Duplicate entries for the same identifier keep their original list order in
/// separate waves. Any dependency cycle falls back safely to single-item waves
/// in input order.
pub fn group_into_waves(
    items: &[String],
    direct_deps: &BTreeMap<String, BTreeSet<String>>,
    weight: &dyn Fn(&str) -> u64,
) -> Vec<DepWave> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }

    let reachable_cache = build_reachable_cache(items.iter().map(String::as_str), direct_deps);

    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];
    for (i, item_i) in items.iter().enumerate() {
        let reach = &reachable_cache[item_i.as_str()];
        for (j, item_j) in items.iter().enumerate() {
            if i == j {
                continue;
            }
            let same_item_earlier = item_i == item_j && j < i;
            let depends_on_j = reach.contains(item_j.as_str());
            if same_item_earlier || depends_on_j {
                dependents[j].push(i);
                in_degree[i] += 1;
            }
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
    let reachable_cache = if direct_deps.is_empty() {
        BTreeMap::new()
    } else {
        build_reachable_cache(
            orders.iter().flat_map(|o| o.iter().map(String::as_str)),
            direct_deps,
        )
    };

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
        let remaining_set: BTreeSet<&str> = if direct_deps.is_empty() {
            BTreeSet::new()
        } else {
            rest.iter().flat_map(|o| o.iter().copied()).collect()
        };
        let free = |item: &str| {
            let not_behind = rest
                .iter()
                .all(|order| !order.iter().skip(1).any(|x| *x == item));
            if !not_behind {
                return false;
            }
            if direct_deps.is_empty() {
                return true;
            }
            reachable_cache.get(item).is_none_or(|deps| {
                deps.iter()
                    .all(|dep| *dep == item || !remaining_set.contains(dep))
            })
        };
        let pick = heads.iter().copied().find(|m| free(m)).unwrap_or(first);
        placed.insert(pick);
        out.push(pick.to_string());
    }
    out
}

fn build_reachable_cache<'a>(
    items: impl IntoIterator<Item = &'a str>,
    direct_deps: &'a BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut cache: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
    for item in items {
        if cache.contains_key(item) {
            continue;
        }
        let mut visited: BTreeSet<&'a str> = BTreeSet::new();
        let mut stack: Vec<&'a str> = Vec::new();
        if let Some(deps) = direct_deps.get(item) {
            for dep in deps {
                stack.push(dep.as_str());
            }
        }
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(nexts) = direct_deps.get(cur) {
                for dep in nexts {
                    if !visited.contains(dep.as_str()) {
                        stack.push(dep.as_str());
                    }
                }
            }
        }
        cache.insert(item, visited);
    }
    cache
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
