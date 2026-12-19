//! Deterministic edge-case and large-DAG scaling coverage.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use wavesched::capacity::{effective_concurrency, NodeResources, SlotDemand};
use wavesched::cpm::{analyze, CpmItem};
use wavesched::dsu::DisjointSet;
use wavesched::fence::{fence_scopes, plan_batches, CandidateSet};
use wavesched::merge_order::{plan_merge_order, tarjan_scc, MergeUnit};
use wavesched::scope::ResourceScope;
use wavesched::shard::{plan_shards, ClosureItem};
use wavesched::wave::{group_into_waves, merge_orders};
use wavesched::{plan_waves, LiveHold, UnscopedPolicy, WaveConfig, WorkItem};

const SCALE: usize = 10_000;
const SCALE_BUDGET: Duration = Duration::from_secs(20);

fn item(id: &str, weight: u64, deps: &[&str]) -> CpmItem {
    CpmItem {
        id: id.to_string(),
        weight,
        deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
    }
}

fn dep_map(edges: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
    edges
        .iter()
        .map(|(id, deps)| {
            (
                (*id).to_string(),
                deps.iter().map(|dep| (*dep).to_string()).collect(),
            )
        })
        .collect()
}

fn names(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

fn work(id: &str, weight: u64, deps: &[&str], scopes: &[&str]) -> WorkItem {
    WorkItem {
        id: id.to_string(),
        title: id.to_string(),
        project: None,
        parent: None,
        priority: 1,
        weight,
        deps: deps.iter().map(|dep| (*dep).to_string()).collect(),
        scopes: scopes.iter().copied().map(ResourceScope::parse).collect(),
        inferred_scopes: false,
    }
}

fn closure(root: &str, mods: &[&str]) -> ClosureItem {
    ClosureItem {
        root: root.to_string(),
        closure: mods.iter().map(|name| (*name).to_string()).collect(),
    }
}

fn within(label: &str, budget: Duration, body: impl FnOnce()) {
    let started = Instant::now();
    body();
    let elapsed = started.elapsed();
    assert!(
        elapsed <= budget,
        "{label} took {} ms (budget {} ms)",
        elapsed.as_millis(),
        budget.as_millis()
    );
}

fn naive_waves(
    items: &[String],
    direct_deps: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<Vec<usize>> {
    let n = items.len();
    let mut cache: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for item in items {
        if cache.contains_key(item.as_str()) {
            continue;
        }
        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();
        if let Some(deps) = direct_deps.get(item.as_str()) {
            stack.extend(deps.iter().map(String::as_str));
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
        cache.insert(item.as_str(), visited);
    }

    let mut dependents = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for i in 0..n {
        let reach = &cache[items[i].as_str()];
        for (j, item_j) in items.iter().enumerate() {
            if i == j {
                continue;
            }
            let same_earlier = items[i] == *item_j && j < i;
            if same_earlier || reach.contains(item_j.as_str()) {
                dependents[j].push(i);
                indeg[i] += 1;
            }
        }
    }

    let mut waves = Vec::new();
    let mut placed = vec![false; n];
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    while !ready.is_empty() {
        ready.sort_unstable();
        let mut next_ready = Vec::new();
        for &i in &ready {
            placed[i] = true;
            for &dep_i in &dependents[i] {
                indeg[dep_i] -= 1;
                if indeg[dep_i] == 0 {
                    next_ready.push(dep_i);
                }
            }
        }
        waves.push(ready);
        ready = next_ready;
    }
    for (i, was_placed) in placed.iter().enumerate() {
        if !was_placed {
            waves.push(vec![i]);
        }
    }
    waves
}

fn naive_merge(
    orders: &[Vec<String>],
    direct_deps: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    let mut cache: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    if !direct_deps.is_empty() {
        for order in orders {
            for item in order {
                if cache.contains_key(item.as_str()) {
                    continue;
                }
                let mut visited = BTreeSet::new();
                let mut stack = Vec::new();
                if let Some(deps) = direct_deps.get(item.as_str()) {
                    stack.extend(deps.iter().map(String::as_str));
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
                cache.insert(item.as_str(), visited);
            }
        }
    }

    let mut rest: Vec<Vec<&str>> = orders
        .iter()
        .map(|order| order.iter().map(String::as_str).collect())
        .collect();
    let mut placed = BTreeSet::new();
    let mut out = Vec::new();
    loop {
        for order in &mut rest {
            order.retain(|item| !placed.contains(item));
        }
        let heads: Vec<&str> = rest
            .iter()
            .filter_map(|order| order.first().copied())
            .collect();
        let Some(&first) = heads.first() else {
            break;
        };
        let remaining: BTreeSet<&str> = rest
            .iter()
            .flat_map(|order| order.iter().copied())
            .collect();
        let free = |item: &str| {
            let not_behind = rest
                .iter()
                .all(|order| !order.iter().skip(1).any(|other| *other == item));
            if !not_behind || direct_deps.is_empty() {
                return not_behind;
            }
            cache.get(item).is_none_or(|deps| {
                deps.iter()
                    .all(|dep| *dep == item || !remaining.contains(dep))
            })
        };
        let pick = heads
            .iter()
            .copied()
            .find(|head| free(head))
            .unwrap_or(first);
        placed.insert(pick);
        out.push(pick.to_string());
    }
    out
}

#[test]
fn wave_grouping_matches_pairwise_closure_on_edge_graphs() {
    let cases = vec![
        (
            vec!["a", "b", "c"],
            dep_map(&[("b", &["a"]), ("c", &["b"])]),
        ),
        (
            vec!["a", "b", "c", "d"],
            dep_map(&[("b", &["a"]), ("c", &["a"]), ("d", &["b", "c"])]),
        ),
        (vec!["b", "a"], dep_map(&[("b", &["x"]), ("x", &["a"])])),
        (
            vec!["c", "a"],
            dep_map(&[("c", &["y"]), ("y", &["x"]), ("x", &["a"])]),
        ),
        (vec!["a", "b", "a"], dep_map(&[("b", &["a"])])),
        (vec!["a", "a", "a"], BTreeMap::new()),
        (vec!["a", "b", "a", "b"], BTreeMap::new()),
        (
            vec!["free", "a", "b"],
            dep_map(&[("a", &["b"]), ("b", &["a"])]),
        ),
        (vec!["solo"], dep_map(&[("solo", &["solo"])])),
        (vec!["a", "a"], dep_map(&[("a", &["x"]), ("x", &["a"])])),
        (vec!["a", "b", "c"], BTreeMap::new()),
        (vec!["b", "a"], dep_map(&[("b", &["missing"])])),
        (
            vec!["a", "b", "c"],
            dep_map(&[("c", &["b", "b"]), ("b", &["a"])]),
        ),
        (
            vec!["a", "b"],
            dep_map(&[("a", &["b"]), ("b", &["a", "a"])]),
        ),
        (vec![], BTreeMap::new()),
        (
            vec!["n0", "n1", "n2", "n3"],
            dep_map(&[("n3", &["n2"]), ("n2", &["n1"]), ("n1", &["n0"])]),
        ),
    ];

    for (ids, deps) in cases {
        let items = names(&ids);
        let got: Vec<Vec<usize>> = group_into_waves(&items, &deps, &|_| 1)
            .into_iter()
            .map(|wave| wave.item_indices)
            .collect();
        assert_eq!(got, naive_waves(&items, &deps), "waves for {ids:?}");
    }
}

#[test]
fn merge_orders_matches_transitive_closure_including_cycles() {
    let orders = [names(&["b", "c"]), names(&["a"])];
    let cyclic = dep_map(&[("b", &["a"]), ("a", &["b"]), ("c", &["b"])]);
    assert_eq!(
        merge_orders(&orders, &cyclic),
        naive_merge(&orders, &cyclic)
    );
    assert_eq!(merge_orders(&orders, &cyclic), names(&["b", "a", "c"]));

    let bridged = dep_map(&[("b", &["x"]), ("x", &["a"])]);
    let bridge_orders = [names(&["b", "c"]), names(&["d", "a"])];
    assert_eq!(
        merge_orders(&bridge_orders, &bridged),
        naive_merge(&bridge_orders, &bridged)
    );

    let self_loop = dep_map(&[("a", &["a"]), ("b", &["a"])]);
    let self_orders = [names(&["a", "b"])];
    assert_eq!(
        merge_orders(&self_orders, &self_loop),
        naive_merge(&self_orders, &self_loop)
    );
    assert_eq!(merge_orders(&self_orders, &self_loop), names(&["a", "b"]));
}

#[test]
fn cpm_self_loops_duplicates_disconnects_and_zero_weights() {
    let self_loop = analyze(&[item("a", 4, &["a"])]);
    assert!(!self_loop.has_cycle);
    assert!(!self_loop.time_overflow);
    assert_eq!(self_loop.makespan, 4);
    assert_eq!(self_loop.waves, vec![vec!["a".to_string()]]);
    assert_eq!(self_loop.nodes[0].unblock_count, 0);

    let duplicated = analyze(&[
        item("b", 3, &["a", "a", "a"]),
        item("a", 2, &[]),
        item("a", 9, &["b"]),
    ]);
    assert_eq!(duplicated.total_work, 5);
    assert_eq!(duplicated.makespan, 5);
    assert_eq!(
        duplicated.critical_path,
        vec!["a".to_string(), "b".to_string()]
    );
    assert!(duplicated.redundant_edges.is_empty());
    let a = duplicated.nodes.iter().find(|node| node.id == "a").unwrap();
    assert_eq!(a.weight, 2);
    assert_eq!(a.unblock_count, 1);

    let split = analyze(&[
        item("a", 5, &[]),
        item("b", 1, &["a"]),
        item("c", 3, &[]),
        item("d", 4, &["c"]),
    ]);
    assert_eq!(split.makespan, 7);
    assert_eq!(split.total_work, 13);
    assert_eq!(
        split.waves,
        vec![
            vec!["a".to_string(), "c".to_string()],
            vec!["b".to_string(), "d".to_string()],
        ]
    );
    assert_eq!(split.critical_path, vec!["c".to_string(), "d".to_string()]);
    assert!(!split.time_overflow);

    let zeros = analyze(&[item("a", 0, &[]), item("b", 0, &["a"])]);
    assert_eq!(zeros.makespan, 0);
    assert_eq!(zeros.total_work, 0);
    assert!(zeros.critical_path.is_empty());
    assert!(zeros.nodes.iter().all(|node| !node.critical));

    let missing = analyze(&[item("a", 1, &["ghost"])]);
    assert_eq!(missing.waves, vec![vec!["a".to_string()]]);
    assert!(!missing.has_cycle);

    let unicode = analyze(&[item("文档", 2, &[]), item("节点", 3, &["文档"])]);
    assert_eq!(
        unicode.critical_path,
        vec!["文档".to_string(), "节点".to_string()]
    );
    assert_eq!(unicode.makespan, 5);
}

#[test]
fn cpm_cycle_unblock_counts_follow_every_successor() {
    let rep = analyze(&[
        item("root", 1, &[]),
        item("x", 1, &["y", "root"]),
        item("y", 1, &["x"]),
    ]);
    assert!(rep.has_cycle);
    let count = |id: &str| {
        rep.nodes
            .iter()
            .find(|node| node.id == id)
            .unwrap()
            .unblock_count
    };
    assert_eq!(count("root"), 2);
    assert_eq!(count("x"), 1);
    assert_eq!(count("y"), 1);
    assert!(!rep.time_overflow);
}

#[test]
fn saturated_parallel_weights_do_not_mark_the_short_job_critical() {
    let half = (u64::MAX / 2) + 1;
    let rep = analyze(&[
        item("long-a", half, &[]),
        item("long-b", half, &["long-a"]),
        item("short", 1, &[]),
    ]);
    assert!(rep.time_overflow);
    assert_eq!(
        rep.critical_path,
        vec!["long-a".to_string(), "long-b".to_string()]
    );
    assert!(
        !rep.nodes
            .iter()
            .find(|node| node.id == "short")
            .unwrap()
            .critical
    );
    assert!(rep.work_span_ratio.is_finite());
}

#[test]
fn tarjan_matches_kosaraju_on_loops_and_disconnected_graphs() {
    let graphs: Vec<(usize, Vec<Vec<usize>>)> = vec![
        (0, vec![]),
        (1, vec![vec![0]]),
        (3, vec![vec![1], vec![2], vec![0]]),
        (4, vec![vec![1], vec![0], vec![], vec![3, 9]]),
        (5, vec![vec![1], vec![2], vec![1], vec![4], vec![3]]),
        (3, vec![vec![0, 1], vec![1], vec![]]),
    ];
    for (n, adj) in graphs {
        let mut got = tarjan_scc(n, &adj);
        let mut expect = kosaraju(n, &adj);
        got.sort();
        expect.sort();
        assert_eq!(got, expect);
    }
}

fn kosaraju(n: usize, adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut seen = vec![false; n];
    let mut order = Vec::new();
    for start in 0..n {
        if seen[start] {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        seen[start] = true;
        while let Some((node, edge)) = stack.pop() {
            let neighbors = adj.get(node).map(Vec::as_slice).unwrap_or(&[]);
            if edge < neighbors.len() {
                stack.push((node, edge + 1));
                let next = neighbors[edge];
                if next < n && !seen[next] {
                    seen[next] = true;
                    stack.push((next, 0));
                }
            } else {
                order.push(node);
            }
        }
    }

    let mut rev = vec![Vec::new(); n];
    for (node, neighbors) in adj.iter().enumerate().take(n) {
        for &next in neighbors {
            if next < n {
                rev[next].push(node);
            }
        }
    }
    let mut seen = vec![false; n];
    let mut sccs = Vec::new();
    for start in order.into_iter().rev() {
        if seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let mut comp = Vec::new();
        while let Some(node) = stack.pop() {
            comp.push(node);
            for &next in &rev[node] {
                if !seen[next] {
                    seen[next] = true;
                    stack.push(next);
                }
            }
        }
        comp.sort_unstable();
        sccs.push(comp);
    }
    sccs
}

#[test]
fn dsu_keeps_min_root_across_disconnected_unions() {
    let mut dsu = DisjointSet::new(8);
    assert!(dsu.union(7, 5));
    assert!(dsu.union(6, 4));
    assert!(dsu.union(5, 6));
    assert!(!dsu.union(7, 4));
    for index in [4, 5, 6, 7] {
        assert_eq!(dsu.find(index), 4);
    }
    assert_eq!(dsu.find(0), 0);
    assert_eq!(dsu.find(3), 3);
    let components = dsu.components();
    assert_eq!(components[0], vec![0]);
    assert_eq!(components[1], vec![1]);
    assert!(components.iter().any(|comp| comp == &vec![4, 5, 6, 7]));
}

#[test]
fn scope_clusters_match_pairwise_conflicts() {
    let items = vec![
        work("dir", 1, &[], &["crates/xait"]),
        work("inside", 1, &[], &["crates/xait/src/lib.rs"]),
        work("sibling", 1, &[], &["crates/xait2/src/lib.rs"]),
        work("glob", 1, &[], &["crates/other/**"]),
        work("globbed", 1, &[], &["  crates/other/src/a.rs  "]),
        work("sym-all", 1, &[], &["target : *"]),
        work("sym-gpu", 1, &[], &["target:gpu"]),
        work("sym-cpu", 1, &[], &["target:cpu"]),
        work("blank", 1, &[], &[" \t "]),
        work("also-blank", 1, &[], &["./"]),
        work("abs", 1, &[], &["/var/log"]),
        work("rel", 1, &[], &["var/log/app"]),
        work("uni", 1, &[], &["文档"]),
        work("uni-file", 1, &[], &["./文档/./lib.rs"]),
        work("dotted", 1, &[], &["foo/./bar"]),
        work("dotted-file", 1, &[], &["foo/bar/baz.rs"]),
    ];
    let mut expect = pairwise_scope_components(&items);
    let plan = plan_waves(
        &items,
        &[],
        &WaveConfig {
            workers: items.len(),
            group_subtrees: false,
            unscoped: UnscopedPolicy::Warn,
        },
    );
    let mut got: Vec<BTreeSet<String>> = plan
        .waves
        .iter()
        .flat_map(|wave| wave.shards.iter())
        .map(|shard| shard.items.iter().cloned().collect())
        .collect();
    expect.sort();
    got.sort();
    assert_eq!(got, expect);
    assert!(plan.unscoped.iter().any(|id| id == "blank"));
    assert!(plan.unscoped.iter().any(|id| id == "also-blank"));
}

fn pairwise_scope_components(items: &[WorkItem]) -> Vec<BTreeSet<String>> {
    let mut dsu = DisjointSet::new(items.len());
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            let conflict = items[i]
                .scopes
                .iter()
                .any(|lhs| items[j].scopes.iter().any(|rhs| lhs.conflicts_with(rhs)));
            if conflict {
                dsu.union(i, j);
            }
        }
    }
    dsu.components()
        .into_iter()
        .map(|comp| {
            comp.into_iter()
                .map(|index| items[index].id.clone())
                .collect()
        })
        .collect()
}

#[test]
fn fence_whitespace_unicode_and_duplicate_resources_stay_deterministic() {
    let mut first = CandidateSet {
        id: "dup".to_string(),
        resources: ["lib".to_string()].into_iter().collect(),
        unresolved: Vec::new(),
    };
    let second = CandidateSet {
        id: "dup".to_string(),
        resources: ["other".to_string()].into_iter().collect(),
        unresolved: Vec::new(),
    };
    first.resources.insert(String::new());
    let empty_name = CandidateSet {
        id: "empty-name".to_string(),
        resources: [String::new()].into_iter().collect(),
        unresolved: Vec::new(),
    };
    let unicode = CandidateSet {
        id: "文档".to_string(),
        resources: ["文档/1".to_string()].into_iter().collect(),
        unresolved: Vec::new(),
    };
    let plan = plan_batches(&[first, unicode.clone(), empty_name, second], &[], 2);
    assert_eq!(plan.batches.len(), 2);
    let mut seen = BTreeSet::new();
    for batch in &plan.batches {
        for resource in &batch.resources {
            assert!(seen.insert(resource.clone()), "{resource} repeated");
        }
    }
    let dup_batch = plan
        .batches
        .iter()
        .find(|batch| batch.items.iter().any(|id| id == "dup"))
        .unwrap();
    assert_eq!(
        dup_batch.items,
        vec!["dup".to_string(), "empty-name".to_string()]
    );
    assert!(dup_batch.resources.iter().any(|resource| resource == "lib"));
    assert!(dup_batch.resources.iter().any(String::is_empty));
    assert!(!dup_batch
        .resources
        .iter()
        .any(|resource| resource == "other"));

    let (free, waits) = fence_scopes(
        &[
            (
                "spaced".to_string(),
                vec![ResourceScope::parse("  foo/bar/baz ")],
            ),
            ("uni".to_string(), vec![ResourceScope::parse("文档/a.rs")]),
            (
                "clear".to_string(),
                vec![ResourceScope::parse("other/a.rs")],
            ),
            ("blank".to_string(), vec![ResourceScope::parse("   ")]),
        ],
        &[
            ("seat".to_string(), vec![ResourceScope::parse("foo/./bar")]),
            (
                "uni-seat".to_string(),
                vec![ResourceScope::parse("文档/**")],
            ),
            ("nobody".to_string(), vec![ResourceScope::parse(" \t ")]),
        ],
    );
    assert_eq!(free, vec!["blank".to_string(), "clear".to_string()]);
    assert_eq!(waits.len(), 2);
    assert_eq!(waits[0].item, "spaced");
    assert_eq!(waits[0].holders, vec!["seat".to_string()]);
    assert_eq!(waits[1].item, "uni");
    assert_eq!(waits[1].holders, vec!["uni-seat".to_string()]);

    let held = plan_waves(
        &[work("job", 1, &[], &["foo/bar/baz.rs"])],
        &[LiveHold {
            id: "other".to_string(),
            holder: "seat".to_string(),
            scopes: vec![ResourceScope::parse("  foo/./bar  ")],
        }],
        &WaveConfig::default(),
    );
    assert_eq!(held.waits.len(), 1);
    assert!(held.waves.is_empty());
}

#[test]
fn shard_overflow_keeps_exact_lpt_assignment() {
    let items = [
        closure("A", &["A"]),
        closure("B", &["B"]),
        closure("C", &["C"]),
        closure("D", &["D"]),
        closure("E", &["E"]),
    ];
    let weight = |name: &str| match name {
        "A" | "B" => u64::MAX,
        "C" => 5,
        "D" => 4,
        _ => 3,
    };
    let plan = plan_shards(&items, &[], &weight, 2, &BTreeSet::new());
    assert_eq!(plan.shard_of, vec![0, 1, 0, 1, 1]);
    assert_eq!(plan.shards[0].indices, vec![0, 2]);
    assert_eq!(plan.shards[1].indices, vec![1, 3, 4]);
    assert_eq!(plan.shards[0].weight, u64::MAX);
    assert_eq!(plan.shards[1].weight, u64::MAX);
    assert!(plan.prelude.is_empty());

    for group in 0..items.len() {
        let shard = plan.shard_of[group];
        assert!(plan
            .group_of
            .iter()
            .zip(plan.shard_of.iter())
            .filter(|(group_id, _)| **group_id == plan.group_of[group])
            .all(|(_, other)| *other == shard));
    }
}

#[test]
fn shard_cycle_fallback_and_disconnected_components() {
    let cyclic = [
        closure("a", &["a", "b"]),
        closure("b", &["a", "b"]),
        closure("c", &["c"]),
    ];
    let plan = plan_shards(&cyclic, &[], &|_| 1, 3, &BTreeSet::new());
    assert_eq!(plan.group_of, vec![0, 0, 1]);
    let cyclic_shard = &plan.shards[plan.shard_of[0]];
    assert_eq!(cyclic_shard.indices, vec![0, 1]);
    assert_ne!(plan.shard_of[0], plan.shard_of[2]);
    assert!(plan
        .shards
        .iter()
        .all(|shard| !shard.resources.is_empty() || shard.weight == 0));
}

#[test]
fn plan_waves_is_deterministic_and_clamps_zero_weight() {
    let items = [
        work("b", 0, &["a"], &["b.rs"]),
        work("a", 0, &[], &["a.rs"]),
        work("c", 2, &["missing"], &["c.rs"]),
    ];
    let cfg = WaveConfig {
        workers: 2,
        group_subtrees: false,
        unscoped: UnscopedPolicy::Warn,
    };
    let forward = plan_waves(&items, &[], &cfg);
    let mut reversed = items.clone();
    reversed.reverse();
    assert_eq!(plan_waves(&reversed, &[], &cfg), forward);
    assert_eq!(forward.cpm.total_work, 4);
    assert_eq!(forward.cpm.makespan, 2);
    assert!(!forward.cpm.time_overflow);
    assert_eq!(
        forward.cpm.critical_path,
        vec!["a".to_string(), "b".to_string()]
    );
    assert!(forward.waves.iter().all(|wave| {
        let shard_sum: u64 = wave.shards.iter().map(|shard| shard.weight).sum();
        wave.shards.len() <= 2 && wave.total_weight == shard_sum
    }));

    let duplicated = [
        work("b", 4, &["a"], &["kept.rs"]),
        work("a", 1, &[], &["a.rs"]),
        work("b", 9, &[], &["ignored.rs"]),
    ];
    let kept = plan_waves(&duplicated, &[], &WaveConfig::default());
    assert_eq!(kept.cpm.total_work, 5);
    let b = kept.cpm.nodes.iter().find(|node| node.id == "b").unwrap();
    assert_eq!(b.weight, 4);
    assert_eq!(b.es, 1);
    assert!(kept.waves.iter().all(|wave| {
        wave.shards
            .iter()
            .all(|shard| !shard.scopes.iter().any(|scope| scope == "ignored.rs"))
    }));
}

#[test]
fn plan_waves_reports_a_dependency_cycle_without_panicking() {
    let items = [
        work("free", 2, &[], &["free.rs"]),
        work("a", 2, &["b"], &["a.rs"]),
        work("b", 2, &["a"], &["b.rs"]),
    ];
    let plan = plan_waves(&items, &[], &WaveConfig::default());
    assert!(plan.cpm.has_cycle);
    assert_eq!(plan.cpm.cycle_nodes, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(plan.waves.len(), 2);
    assert_eq!(plan.waves[0].shards[0].items, vec!["free".to_string()]);
    let cycle_items: BTreeSet<&str> = plan.waves[1]
        .shards
        .iter()
        .flat_map(|shard| shard.items.iter().map(String::as_str))
        .collect();
    assert_eq!(cycle_items, ["a", "b"].into_iter().collect::<BTreeSet<_>>());
}

#[test]
fn capacity_extremes_do_not_overflow() {
    let huge = NodeResources {
        cpus: u64::MAX,
        memory_mib: u64::MAX,
        gpus: u64::MAX,
    };
    let one = SlotDemand {
        cpus: 1,
        memory_mib: 1,
        gpus: 1,
        exclusive_node: false,
        max_slots_per_node: None,
    };
    assert_eq!(huge.slots(&one), u64::MAX);
    let too_big = SlotDemand {
        cpus: u64::MAX,
        memory_mib: 1,
        gpus: 0,
        exclusive_node: true,
        max_slots_per_node: Some(u64::MAX),
    };
    let almost = NodeResources {
        cpus: u64::MAX - 1,
        memory_mib: u64::MAX,
        gpus: 0,
    };
    assert_eq!(almost.slots(&too_big), 0);
    assert_eq!(
        effective_concurrency(usize::MAX, Some(usize::MAX), usize::MAX, Some(usize::MAX)),
        0
    );
    assert_eq!(effective_concurrency(4, Some(usize::MAX), 0, None), 4);
}

#[test]
fn merge_self_loop_stays_a_singleton_and_sparse_chain_is_ordered() {
    let alone = plan_merge_order(
        &[MergeUnit {
            id: "a".to_string(),
            asked: BTreeSet::from(["A".to_string()]),
            builds: BTreeSet::from(["A".to_string()]),
        }],
        &[("a".to_string(), "a".to_string())],
        &[],
    );
    assert!(alone.cycles.is_empty());
    assert_eq!(alone.steps.len(), 1);
    assert!(alone.steps[0].after.is_empty());

    let units: Vec<MergeUnit> = (0..32)
        .map(|index| {
            let own = format!("m{index:02}");
            let mut builds = BTreeSet::from([own.clone()]);
            if index > 0 {
                builds.insert(format!("m{prev:02}", prev = index - 1));
            }
            MergeUnit {
                id: format!("{index:02}"),
                asked: BTreeSet::from([own]),
                builds,
            }
        })
        .collect();
    let plan = plan_merge_order(&units, &[], &[]);
    assert!(plan.cycles.is_empty());
    let order: Vec<String> = plan.steps.into_iter().map(|step| step.unit).collect();
    let expect: Vec<String> = (0..32).map(|index| format!("{index:02}")).collect();
    assert_eq!(order, expect);
}

#[test]
fn large_dag_analyses_stay_within_budget() {
    within("cpm chain", SCALE_BUDGET, || {
        let items: Vec<CpmItem> = (0..SCALE)
            .map(|index| {
                let id = format!("n{index:05}");
                let deps = if index == 0 {
                    Vec::new()
                } else {
                    vec![format!("n{prev:05}", prev = index - 1)]
                };
                CpmItem {
                    id,
                    weight: 1,
                    deps,
                }
            })
            .collect();
        let rep = analyze(&items);
        assert!(!rep.time_overflow);
        assert!(!rep.has_cycle);
        assert!(rep.redundant_edges.is_empty());
        assert_eq!(rep.makespan, SCALE as u64);
        assert_eq!(rep.total_work, SCALE as u64);
        assert_eq!(rep.waves.len(), SCALE);
        assert_eq!(rep.max_parallelism, 1);
        assert_eq!(rep.critical_path.len(), SCALE);
        assert_eq!(rep.critical_path.first().unwrap(), "n00000");
        assert_eq!(rep.critical_path.last().unwrap(), "n09999");
        let root = rep.nodes.iter().find(|node| node.id == "n00000").unwrap();
        assert_eq!(root.unblock_count, SCALE - 1);
        assert_eq!(root.total_float, 0);
        assert!(root.critical);
    });

    within("cpm wide", SCALE_BUDGET, || {
        let items: Vec<CpmItem> = (0..SCALE)
            .map(|index| CpmItem {
                id: format!("w{index:05}"),
                weight: 1,
                deps: Vec::new(),
            })
            .collect();
        let rep = analyze(&items);
        assert_eq!(rep.waves.len(), 1);
        assert_eq!(rep.max_parallelism, SCALE);
        assert_eq!(rep.makespan, 1);
        assert_eq!(rep.critical_path, vec!["w00000".to_string()]);
        assert!(rep
            .nodes
            .iter()
            .all(|node| node.unblock_count == 0 && node.critical));
    });

    within("wave chain", SCALE_BUDGET, || {
        let items: Vec<String> = (0..SCALE).map(|index| format!("n{index:05}")).collect();
        let deps = (1..SCALE)
            .map(|index| {
                (
                    format!("n{index:05}"),
                    BTreeSet::from([format!("n{prev:05}", prev = index - 1)]),
                )
            })
            .collect();
        let waves = group_into_waves(&items, &deps, &|_| 1);
        assert_eq!(waves.len(), SCALE);
        assert_eq!(waves[0].item_indices, vec![0]);
        assert_eq!(waves[SCALE - 1].item_indices, vec![SCALE - 1]);
        assert!(waves.iter().all(|wave| wave.weight == 1));
    });

    within("shard chain", SCALE_BUDGET, || {
        let items: Vec<ClosureItem> = (0..SCALE)
            .map(|index| {
                let root = format!("r{index:05}");
                let mut mods = BTreeSet::from([root.clone()]);
                if index > 0 {
                    mods.insert(format!("r{prev:05}", prev = index - 1));
                }
                ClosureItem {
                    root,
                    closure: mods,
                }
            })
            .collect();
        let plan = plan_shards(&items, &[], &|_| 1, 8, &BTreeSet::new());
        assert_eq!(plan.shards.len(), 1);
        assert_eq!(plan.shards[0].indices, (0..SCALE).collect::<Vec<_>>());
        assert!(plan.shard_of.iter().all(|shard| *shard == 0));
        assert_eq!(plan.shards[0].weight, SCALE as u64);
    });

    within("plan_waves wide", SCALE_BUDGET, || {
        let items: Vec<WorkItem> = (0..SCALE)
            .map(|index| {
                work(
                    &format!("job{index:05}"),
                    1,
                    &[],
                    &[&format!("files/{index:05}.rs")],
                )
            })
            .collect();
        let plan = plan_waves(
            &items,
            &[],
            &WaveConfig {
                workers: 8,
                group_subtrees: false,
                unscoped: UnscopedPolicy::Warn,
            },
        );
        assert_eq!(plan.waves.len(), 1);
        assert_eq!(plan.waves[0].shards.len(), 8);
        assert_eq!(plan.waves[0].total_weight, SCALE as u64);
        assert_eq!(plan.waves[0].max_shard_weight, (SCALE / 8) as u64);
        let mut seen = BTreeSet::new();
        for shard in &plan.waves[0].shards {
            assert_eq!(shard.weight, (SCALE / 8) as u64);
            for id in &shard.items {
                assert!(seen.insert(id.clone()));
            }
        }
        assert_eq!(seen.len(), SCALE);
        assert!(!plan.cpm.time_overflow);
    });

    within("merge chain", SCALE_BUDGET, || {
        let units: Vec<MergeUnit> = (0..SCALE)
            .map(|index| {
                let own = format!("m{index:05}");
                let mut builds = BTreeSet::from([own.clone()]);
                if index > 0 {
                    builds.insert(format!("m{prev:05}", prev = index - 1));
                }
                MergeUnit {
                    id: format!("{index:05}"),
                    asked: BTreeSet::from([own]),
                    builds,
                }
            })
            .collect();
        let plan = plan_merge_order(&units, &[], &[]);
        assert!(plan.cycles.is_empty());
        assert_eq!(plan.steps.len(), SCALE);
        assert_eq!(plan.steps[0].unit, "00000");
        assert_eq!(plan.steps[SCALE - 1].unit, "09999");
        assert!(plan
            .steps
            .windows(2)
            .all(|pair| pair[0].unit < pair[1].unit));
    });
}
