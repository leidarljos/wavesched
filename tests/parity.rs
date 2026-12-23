//! Integration parity tests for `wavesched` against `eb-stack` and `claimdag`.

use std::collections::{BTreeMap, BTreeSet};

use wavesched::capacity::{effective_concurrency, NodeResources, SlotDemand};
use wavesched::cpm::{analyze, CpmItem};
use wavesched::fence::{fence_scopes, plan_batches, ActiveSet, CandidateSet};
use wavesched::merge_order::{
    plan_merge_order, plan_merge_order_with, tarjan_scc, MergeUnit, TieBreak,
};
use wavesched::scope::{audit_touched, colliding_scopes, ResourceScope};
use wavesched::shard::{plan_shards, ClosureItem};
use wavesched::wave::{group_into_waves, merge_orders};
use wavesched::{plan_waves, LiveHold, UnscopedPolicy, WaveConfig, WorkItem};

fn cand(id: &str, resources: &[&str]) -> CandidateSet {
    CandidateSet {
        id: id.to_string(),
        resources: resources.iter().map(|r| (*r).to_string()).collect(),
        unresolved: Vec::new(),
    }
}

fn closure(root: &str, mods: &[&str]) -> ClosureItem {
    ClosureItem {
        root: root.to_string(),
        closure: mods.iter().map(|m| (*m).to_string()).collect(),
    }
}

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

fn merge_unit(id: &str, builds: &[&str], asked: &[&str]) -> MergeUnit {
    MergeUnit {
        id: id.to_string(),
        asked: asked.iter().map(|s| (*s).to_string()).collect(),
        builds: builds.iter().map(|s| (*s).to_string()).collect(),
    }
}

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
        title: format!("ticket {id}"),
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
fn eb_stack_batch_parity() {
    let candidates = [
        cand("A.eb", &["A/1", "lib/1"]),
        cand("B.eb", &["B/1", "lib/1"]),
        cand("C.eb", &["C/1"]),
        cand("D.eb", &["D/1"]),
        cand("E.eb", &["E/1"]),
        cand("F.eb", &["F/1"]),
    ];
    let p = plan_batches(&candidates, &[], 3);
    let groups: Vec<Vec<String>> = p.batches.iter().map(|b| b.items.clone()).collect();
    assert_eq!(
        groups,
        vec![
            vec!["A.eb".to_string(), "B.eb".to_string(), "C.eb".to_string()],
            vec!["D.eb".to_string(), "E.eb".to_string(), "F.eb".to_string()],
        ]
    );
    assert_eq!(p.batches[0].index, 1);
    assert_eq!(p.batches[1].index, 2);
    assert!(p.batches[0].resources.contains(&"lib/1".to_string()));
    let mut seen = BTreeSet::new();
    for batch in &p.batches {
        for res in &batch.resources {
            assert!(seen.insert(res.clone()), "{res} in two batches");
        }
    }

    // Active-holder wait parity.
    let active = [ActiveSet {
        holder: "1776".to_string(),
        resources: ["bokeh/3".to_string()].into_iter().collect(),
    }];
    let waited = plan_batches(
        &[
            cand("dask.eb", &["dask/1", "bokeh/3"]),
            cand("tmux.eb", &["tmux/3"]),
        ],
        &active,
        3,
    );
    assert_eq!(waited.waits.len(), 1);
    assert_eq!(waited.waits[0].holders, vec!["1776".to_string()]);
    assert_eq!(waited.waits[0].shared, vec!["bokeh/3".to_string()]);
    assert_eq!(waited.batches.len(), 1);
    assert_eq!(waited.batches[0].items, vec!["tmux.eb".to_string()]);

    // Unresolved, empty, and oversized component parity.
    let mut broken = cand("X.eb", &["X/1"]);
    broken.unresolved = vec!["Y >= 2".to_string()];
    let mixed = plan_batches(
        &[
            cand("Done.eb", &[]),
            broken,
            cand("P.eb", &["P/1", "core/1"]),
            cand("Q.eb", &["Q/1", "core/1"]),
            cand("R.eb", &["R/1", "core/1"]),
            cand("S.eb", &["S/1", "core/1"]),
        ],
        &[],
        3,
    );
    assert_eq!(mixed.empty, vec!["Done.eb".to_string()]);
    assert!(mixed.unresolved.contains_key("X.eb"));
    assert_eq!(mixed.batches.len(), 1);
    assert_eq!(mixed.batches[0].items.len(), 4);

    // Input-order independence parity.
    let mut order_test = [
        cand("Z.eb", &["Z/1"]),
        cand("A.eb", &["A/1", "x/1"]),
        cand("M.eb", &["M/1", "x/1"]),
        cand("B.eb", &["B/1"]),
    ];
    let forward = plan_batches(&order_test, &[], 3);
    order_test.reverse();
    assert_eq!(plan_batches(&order_test, &[], 3), forward);
}

#[test]
fn eb_stack_shard_and_wave_parity() {
    let one = |_: &str| 1u64;

    // Shared dependency goes to prelude and lines stay apart.
    let closures = [
        closure("A/1", &["M/1", "A/1"]),
        closure("B/1", &["M/1", "B/1"]),
    ];
    let order: Vec<String> = ["M/1", "A/1", "B/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let planned = plan_shards(&closures, &order, &one, 4, &BTreeSet::new());
    assert_eq!(planned.prelude, vec!["M/1".to_string()]);
    assert_eq!(planned.shards.len(), 2);
    assert_ne!(planned.shard_of[0], planned.shard_of[1]);
    assert_eq!(planned.shards[0].resources, vec!["A/1".to_string()]);

    // Root dependency shares shard and builds first.
    let dep_closures = [
        closure("B/1", &["M/1", "A/1", "B/1"]),
        closure("A/1", &["M/1", "A/1"]),
        closure("C/1", &["M/1", "C/1"]),
    ];
    let dep_order: Vec<String> = ["M/1", "A/1", "B/1", "C/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let dep_plan = plan_shards(&dep_closures, &dep_order, &one, 8, &BTreeSet::new());
    assert_eq!(dep_plan.group_of, vec![0, 0, 1]);
    assert_eq!(dep_plan.prelude, vec!["M/1".to_string()]);
    let shard = &dep_plan.shards[dep_plan.shard_of[0]];
    assert_eq!(shard.indices, vec![1, 0]);
    assert_eq!(shard.resources, vec!["A/1".to_string(), "B/1".to_string()]);

    // LPT weight packing.
    let weighted = [
        closure("A/1", &["A/1"]),
        closure("B/1", &["B/1"]),
        closure("C/1", &["C/1"]),
    ];
    let w_order: Vec<String> = ["A/1", "B/1", "C/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let weight = |m: &str| match m {
        "A/1" => 10,
        "B/1" => 6,
        _ => 5,
    };
    let w_plan = plan_shards(&weighted, &w_order, &weight, 2, &BTreeSet::new());
    assert_eq!(w_plan.shards.len(), 2);
    assert_eq!(w_plan.shards[0].weight, 10);
    assert_eq!(w_plan.shards[1].weight, 11);
    assert_eq!(w_plan.shard_of, vec![0, 1, 1]);

    // Empty closures still get shards without dropping lines.
    let empty_closures = [closure("A/1", &[]), closure("B/1", &[])];
    let empty_plan = plan_shards(&empty_closures, &[], &one, 2, &BTreeSet::new());
    assert_eq!(empty_plan.shards.len(), 2);
    assert_eq!(empty_plan.shards[0].weight, 0);

    // CPU-prerequisite lift parity.
    let cuda_closures = [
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
    let mut cpu_lift = BTreeSet::new();
    cpu_lift.insert("HDF5/1".to_string());
    cpu_lift.insert("GROMACS/1-CUDA".to_string());
    let lifted_plan = plan_shards(&cuda_closures, &cuda_order, &one, 2, &cpu_lift);
    assert_eq!(lifted_plan.prelude, vec!["UCX-CUDA/1".to_string()]);
    assert_eq!(lifted_plan.lifted, vec!["HDF5/1".to_string()]);
    assert!(lifted_plan.shards[lifted_plan.shard_of[0]]
        .resources
        .contains(&"GROMACS/1-CUDA".to_string()));
    assert!(!lifted_plan.shards[lifted_plan.shard_of[0]]
        .resources
        .contains(&"HDF5/1".to_string()));

    // group_into_waves mixed chain + indirect dep + merge_orders parity.
    let mixed: Vec<String> = ["DepA/1", "DepB/1", "RootX/1", "RootY/1", "RootZ/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let mixed_deps = dep_map(&[
        ("DepB/1", &["DepA/1"]),
        ("RootY/1", &["DepB/1"]),
        ("RootZ/1", &["DepA/1"]),
    ]);
    let waves = group_into_waves(&mixed, &mixed_deps, &one);
    assert_eq!(waves.len(), 3);
    assert_eq!(waves[0].item_indices, vec![0, 2]);
    assert_eq!(waves[1].item_indices, vec![1, 4]);
    assert_eq!(waves[2].item_indices, vec![3]);

    let ord_a: Vec<String> = ["M/1", "A/1"].into_iter().map(String::from).collect();
    let ord_b: Vec<String> = ["N/1", "P/1", "M/1", "B/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let merged = merge_orders(&[ord_a, ord_b], &BTreeMap::new());
    let at = |m: &str| merged.iter().position(|x| x == m).unwrap();
    assert_eq!(merged.len(), 5);
    assert!(at("N/1") < at("P/1") && at("P/1") < at("M/1"));
    assert!(at("M/1") < at("A/1") && at("M/1") < at("B/1"));
}

#[test]
fn eb_stack_merge_order_parity() {
    let lib = "Lib/1.0-GCCcore-15.2.0";
    let mid = "Mid/1.0-GCCcore-15.2.0";
    let app = "App/2.0-GCCcore-15.2.0";

    let chain = plan_merge_order(
        &[
            merge_unit("1", &[lib], &[lib]),
            merge_unit("2", &[mid, lib], &[mid]),
            merge_unit("3", &[app, mid, lib], &[app]),
        ],
        &[],
        &[],
    );
    assert!(chain.cycles.is_empty());
    let step_builds: Vec<(&str, Vec<String>)> = chain
        .steps
        .iter()
        .map(|s| (s.unit.as_str(), s.builds.clone()))
        .collect();
    assert_eq!(
        step_builds,
        vec![
            ("1", vec![lib.to_string()]),
            ("2", vec![mid.to_string()]),
            ("3", vec![app.to_string()]),
        ]
    );
    assert_eq!(chain.steps[0].saves[0].resources, vec![lib.to_string()]);
    assert_eq!(chain.steps[1].after, vec!["1".to_string()]);
    assert_eq!(chain.steps[1].saves[0].resources, vec![mid.to_string()]);
    assert_eq!(chain.steps[2].after, vec!["1".to_string(), "2".to_string()]);

    let diamond = plan_merge_order(
        &[
            merge_unit("1", &[lib], &[lib]),
            merge_unit("2", &[app, lib], &[app]),
            merge_unit("3", &["B/1.0", lib], &["B/1.0"]),
        ],
        &[],
        &[],
    );
    assert_eq!(
        diamond
            .steps
            .iter()
            .map(|s| s.unit.as_str())
            .collect::<Vec<_>>(),
        vec!["1", "2", "3"]
    );
    assert_eq!(
        diamond.steps[0]
            .saves
            .iter()
            .map(|s| s.unit.as_str())
            .collect::<Vec<_>>(),
        vec!["2", "3"]
    );

    let cycle = plan_merge_order(
        &[
            merge_unit("2", &[lib, mid], &[mid]),
            merge_unit("1", &[lib, mid], &[lib]),
        ],
        &[],
        &[],
    );
    assert_eq!(cycle.cycles, vec![vec!["1".to_string(), "2".to_string()]]);
    assert!(cycle.steps[0].after.is_empty());
    assert!(cycle.steps[0].reason.contains("inside a cycle"));
    assert_eq!(cycle.steps[0].unit, "1");
    assert_eq!(
        cycle.steps[0].builds,
        vec![lib.to_string(), mid.to_string()]
    );
    assert!(cycle.steps[1].builds.is_empty());

    let tie = plan_merge_order(
        &[
            merge_unit("30", &["A/1", "B/1"], &["A/1", "B/1"]),
            merge_unit("20", &["C/1"], &["C/1"]),
            merge_unit("10", &["D/1"], &["D/1"]),
        ],
        &[],
        &[],
    );
    assert_eq!(
        tie.steps
            .iter()
            .map(|s| s.unit.as_str())
            .collect::<Vec<_>>(),
        vec!["10", "20", "30"]
    );

    let shared = "Shared/1.0";
    let both = plan_merge_order(
        &[
            merge_unit("8", &[shared, "Extra/1"], &[shared, "Extra/1"]),
            merge_unit("4", &[shared], &[shared]),
        ],
        &[],
        &[],
    );
    assert_eq!(both.steps[0].unit, "4");
    assert!(both.steps[0].after.is_empty());
    assert_eq!(both.steps[1].unit, "8");
    assert_eq!(both.steps[1].builds, vec!["Extra/1".to_string()]);

    let with_merged = plan_merge_order(
        &[
            merge_unit("1", &[lib], &[lib]),
            merge_unit("2", &[mid, lib], &[mid]),
            merge_unit("3", &[app, mid, lib], &[app]),
        ],
        &[],
        &["1".to_string()],
    );
    assert_eq!(with_merged.merged, vec!["1".to_string()]);
    assert_eq!(
        with_merged
            .steps
            .iter()
            .map(|s| (s.unit.as_str(), s.builds.clone()))
            .collect::<Vec<_>>(),
        vec![("2", vec![mid.to_string()]), ("3", vec![app.to_string()]),]
    );

    // Direct Tarjan SCC check on two disjoint cycles connected by a bridge.
    let mut sccs = tarjan_scc(5, &[vec![1], vec![0, 2], vec![3], vec![4], vec![2]]);
    sccs.sort();
    assert_eq!(sccs, vec![vec![0, 1], vec![2, 3, 4]]);
}

#[test]
fn eb_stack_capacity_parity() {
    let gpu_node = NodeResources {
        cpus: 128,
        memory_mib: 512_000,
        gpus: 4,
    };
    let req = SlotDemand {
        cpus: 16,
        memory_mib: 64_000,
        gpus: 1,
        exclusive_node: false,
        max_slots_per_node: None,
    };
    assert_eq!(gpu_node.slots(&req), 4);
    assert_eq!(
        gpu_node.slots(&SlotDemand {
            max_slots_per_node: Some(2),
            ..req
        }),
        2
    );
    assert_eq!(
        gpu_node.slots(&SlotDemand {
            exclusive_node: true,
            ..req
        }),
        1
    );
    assert_eq!(gpu_node.slots(&SlotDemand { cpus: 0, ..req }), 0);
    assert_eq!(effective_concurrency(8, Some(4), 1, Some(3)), 2);
    assert_eq!(effective_concurrency(0, Some(4), 0, Some(10)), 0);
}

#[test]
fn claimdag_cpm_parity() {
    let items = [
        CpmItem {
            id: "a".to_string(),
            weight: 1,
            deps: vec![],
        },
        CpmItem {
            id: "b".to_string(),
            weight: 1,
            deps: vec!["a".to_string()],
        },
        CpmItem {
            id: "c".to_string(),
            weight: 1,
            deps: vec!["b".to_string(), "a".to_string()],
        },
        CpmItem {
            id: "d".to_string(),
            weight: 1,
            deps: vec!["a".to_string()],
        },
    ];
    let rep = analyze(&items);
    assert_eq!(rep.total_work, 4);
    assert_eq!(rep.makespan, 3);
    assert_eq!(rep.max_parallelism, 2);
    assert!((rep.work_span_ratio - (4.0 / 3.0)).abs() < 1e-12);
    assert_eq!(
        rep.critical_path,
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
    assert_eq!(
        rep.redundant_edges,
        vec![("a".to_string(), "c".to_string())]
    );
    assert!(!rep.has_cycle);
    assert!(rep.cycle_nodes.is_empty());

    let d_node = rep.nodes.iter().find(|n| n.id == "d").unwrap();
    assert_eq!(d_node.es, 1);
    assert_eq!(d_node.ef, 2);
    assert_eq!(d_node.ls, 2);
    assert_eq!(d_node.lf, 3);
    assert_eq!(d_node.total_float, 1);
    assert_eq!(d_node.free_float, 1);
    assert!(!d_node.critical);
    assert_eq!(d_node.wave, 1);
}

#[test]
fn realistic_multi_ticket_wave_scenario() {
    let base_items = [
        work(
            "ey4q",
            Some("vissue"),
            None,
            1,
            3,
            &[],
            &["crates/vissue-core/src/store.rs"],
        ),
        work(
            "v9bg",
            Some("vissue"),
            None,
            1,
            4,
            &[],
            &["crates/vissue-hud/src/view.rs"],
        ),
        work(
            "30cw",
            Some("xait"),
            None,
            2,
            2,
            &[],
            &["crates/xait/src/**"],
        ),
        work(
            "zoge",
            Some("xait"),
            None,
            2,
            2,
            &[],
            &["crates/xait/src/lint/rules.rs"],
        ),
        work("vpkg", Some("eb-stack"), None, 1, 3, &[], &["src/pkg.rs"]),
        work(
            "30qq",
            Some("eb-stack"),
            None,
            2,
            5,
            &["vpkg"],
            &["src/pkg_cli.rs"],
        ),
        work(
            "22h0",
            Some("leidarljos"),
            None,
            2,
            1,
            &[],
            &["crates/bus/src/lib.rs"],
        ),
        work(
            "22h1",
            Some("leidarljos"),
            Some("22h0"),
            2,
            1,
            &[],
            &["crates/bus/src/c1.rs"],
        ),
        work(
            "22h2",
            Some("leidarljos"),
            Some("22h0"),
            2,
            1,
            &[],
            &["crates/bus/src/c2.rs"],
        ),
        work(
            "22h3",
            Some("leidarljos"),
            Some("22h0"),
            2,
            1,
            &[],
            &["crates/bus/src/c3.rs"],
        ),
        work(
            "22h4",
            Some("leidarljos"),
            Some("22h0"),
            2,
            1,
            &[],
            &["crates/bus/src/c4.rs"],
        ),
        work(
            "22h5",
            Some("leidarljos"),
            Some("22h0"),
            2,
            1,
            &[],
            &["crates/bus/src/c5.rs"],
        ),
    ];

    // 1. Default 4-worker grouped wave plan.
    let cfg = WaveConfig::default();
    let plan = plan_waves(&base_items, &[], &cfg);
    assert!(plan.waits.is_empty());
    assert!(plan.unscoped.is_empty());
    assert_eq!(plan.cpm.makespan, 8);
    assert_eq!(plan.cpm.total_work, 25);
    assert_eq!(
        plan.cpm.critical_path,
        vec!["vpkg".to_string(), "30qq".to_string()]
    );
    assert_eq!(plan.waves.len(), 2);
    assert_eq!(plan.waves[0].total_weight, 20);
    assert_eq!(plan.waves[0].max_shard_weight, 7);
    assert_eq!(plan.waves[0].shards.len(), 4);
    assert!(plan.waves[0].shards[0].critical);
    assert_eq!(
        plan.waves[0].shards[0].items,
        vec!["vpkg".to_string(), "30cw".to_string(), "zoge".to_string()]
    );
    assert_eq!(plan.waves[0].shards[1].items, vec!["v9bg".to_string()]);
    assert_eq!(plan.waves[0].shards[2].items, vec!["ey4q".to_string()]);
    assert_eq!(
        plan.waves[0].shards[3].items,
        vec![
            "22h0".to_string(),
            "22h1".to_string(),
            "22h2".to_string(),
            "22h3".to_string(),
            "22h4".to_string(),
            "22h5".to_string(),
        ]
    );
    assert_eq!(plan.waves[1].shards.len(), 1);
    assert_eq!(plan.waves[1].shards[0].items, vec!["30qq".to_string()]);
    assert!(plan.waves[1].shards[0].critical);

    // 2. Live-hold fencing: hold ey4q by ID and src/pkg.rs by scope (transitively blocks 30qq).
    let holds = [
        LiveHold {
            id: "ey4q".to_string(),
            holder: "seat-1".to_string(),
            scopes: vec![ResourceScope::parse("crates/vissue-core/src/store.rs")],
        },
        LiveHold {
            id: "live-pkg".to_string(),
            holder: "seat-2".to_string(),
            scopes: vec![ResourceScope::parse("src/pkg.rs")],
        },
    ];
    let fenced = plan_waves(&base_items, &holds, &cfg);
    assert_eq!(
        fenced
            .waits
            .iter()
            .map(|w| w.item.as_str())
            .collect::<Vec<_>>(),
        vec!["30qq", "ey4q", "vpkg"]
    );
    assert_eq!(fenced.waits[0].holders, vec!["seat-2".to_string()]);
    assert_eq!(fenced.waits[0].shared, vec!["vpkg".to_string()]);
    assert_eq!(fenced.waits[1].holders, vec!["seat-1".to_string()]);
    assert_eq!(fenced.waits[2].holders, vec!["seat-2".to_string()]);
    assert_eq!(fenced.waves.len(), 1);

    // Also verify direct fence_scopes helper.
    let (free_ids, direct_waits) = fence_scopes(
        &[
            (
                "30cw".to_string(),
                vec![ResourceScope::parse("crates/xait/src/**")],
            ),
            (
                "v9bg".to_string(),
                vec![ResourceScope::parse("crates/vissue-hud")],
            ),
        ],
        &[(
            "seat-x".to_string(),
            vec![ResourceScope::parse("crates/xait/src/lint/rules.rs")],
        )],
    );
    assert_eq!(free_ids, vec!["v9bg".to_string()]);
    assert_eq!(direct_waits.len(), 1);
    assert_eq!(direct_waits[0].item, "30cw");

    // 3. Unscoped policies: Warn vs Serialize vs ProjectLock.
    let mut with_unscoped = base_items.to_vec();
    with_unscoped.push(work("u_vissue", Some("vissue"), None, 2, 1, &[], &[]));
    with_unscoped.push(work("u_xait", Some("xait"), None, 2, 1, &[], &[]));

    let warn = plan_waves(
        &with_unscoped,
        &[],
        &WaveConfig {
            workers: 16,
            group_subtrees: true,
            unscoped: UnscopedPolicy::Warn,
        },
    );
    assert_eq!(
        warn.unscoped,
        vec!["u_vissue".to_string(), "u_xait".to_string()]
    );
    assert_eq!(warn.waves[0].shards.len(), 7);

    let serialized = plan_waves(
        &with_unscoped,
        &[],
        &WaveConfig {
            workers: 16,
            group_subtrees: true,
            unscoped: UnscopedPolicy::Serialize,
        },
    );
    assert_eq!(serialized.waves[0].shards.len(), 6);
    assert!(serialized.waves[0]
        .shards
        .iter()
        .any(|s| s.items == vec!["u_vissue".to_string(), "u_xait".to_string()] && s.has_unscoped));

    let locked = plan_waves(
        &with_unscoped,
        &[],
        &WaveConfig {
            workers: 16,
            group_subtrees: true,
            unscoped: UnscopedPolicy::ProjectLock,
        },
    );
    assert_eq!(locked.waves[0].shards.len(), 4);
    assert!(locked.waves[0].shards.iter().any(|s| {
        s.items
            == vec![
                "ey4q".to_string(),
                "v9bg".to_string(),
                "u_vissue".to_string(),
            ]
            && s.has_unscoped
    }));
    assert!(locked.waves[0].shards.iter().any(|s| {
        s.items == vec!["30cw".to_string(), "u_xait".to_string(), "zoge".to_string()]
            && s.has_unscoped
    }));

    // 4. Touch audit against shard scopes.
    let xait_scopes = [
        ResourceScope::parse("crates/xait/src/**"),
        ResourceScope::parse("crates/xait/src/lint/rules.rs"),
    ];
    let clean_audit = audit_touched(
        &xait_scopes,
        &[
            ResourceScope::parse("crates/xait/src/lint/rules.rs"),
            ResourceScope::parse("crates/xait/src/main.rs"),
        ],
    );
    assert!(clean_audit.is_clean());

    let dirty_audit = audit_touched(
        &xait_scopes,
        &[
            ResourceScope::parse("crates/xait/src/main.rs"),
            ResourceScope::parse("crates/vissue-core/src/store.rs"),
        ],
    );
    assert!(!dirty_audit.is_clean());
    assert_eq!(
        dirty_audit.out_of_scope,
        vec!["crates/vissue-core/src/store.rs".to_string()]
    );
    assert_eq!(
        colliding_scopes(
            &[ResourceScope::parse("crates/xait/src/**")],
            &[ResourceScope::parse("crates/xait/src/lint/rules.rs")],
        ),
        vec![
            "crates/xait/src/**".to_string(),
            "crates/xait/src/lint/rules.rs".to_string(),
        ]
    );
}

#[test]
fn eb_stack_batch_edge_cases_parity() {
    // batch_size == 0 is treated as 1; oversized components stay intact.
    let zero_size = plan_batches(
        &[
            cand("A.eb", &["A/1"]),
            cand("B.eb", &["B/1"]),
            cand("C.eb", &["C/1", "shared/1"]),
            cand("D.eb", &["D/1", "shared/1"]),
        ],
        &[],
        0,
    );
    assert_eq!(zero_size.batches.len(), 3);
    assert_eq!(zero_size.batches[0].index, 1);
    assert_eq!(
        zero_size.batches[0].items,
        vec!["C.eb".to_string(), "D.eb".to_string()]
    );
    assert_eq!(zero_size.batches[1].index, 2);
    assert_eq!(zero_size.batches[1].items, vec!["A.eb".to_string()]);
    assert_eq!(zero_size.batches[2].index, 3);
    assert_eq!(zero_size.batches[2].items, vec!["B.eb".to_string()]);

    // Duplicate IDs keep first entry; unresolved takes precedence over empty;
    // multiple/duplicate active holders are sorted and deduplicated.
    let mut unresolved_empty = cand("U.eb", &[]);
    unresolved_empty.unresolved = vec!["missing >= 1".to_string()];
    let multi_active = [
        ActiveSet {
            holder: "200".to_string(),
            resources: ["z/1", "a/1"].into_iter().map(String::from).collect(),
        },
        ActiveSet {
            holder: "100".to_string(),
            resources: ["m/1", "a/1"].into_iter().map(String::from).collect(),
        },
        ActiveSet {
            holder: "200".to_string(),
            resources: ["b/1".to_string()].into_iter().collect(),
        },
    ];
    let fenced = plan_batches(
        &[
            cand("Dup.eb", &["first/1"]),
            cand("Dup.eb", &["second/1"]),
            cand("Wait.eb", &["z/1", "m/1", "b/1", "a/1", "own/1"]),
            unresolved_empty,
        ],
        &multi_active,
        2,
    );
    assert!(fenced.empty.is_empty());
    assert_eq!(
        fenced.unresolved.get("U.eb"),
        Some(&vec!["missing >= 1".to_string()])
    );
    assert_eq!(fenced.waits.len(), 1);
    assert_eq!(fenced.waits[0].item, "Wait.eb");
    assert_eq!(
        fenced.waits[0].holders,
        vec!["100".to_string(), "200".to_string()]
    );
    assert_eq!(
        fenced.waits[0].shared,
        vec![
            "a/1".to_string(),
            "b/1".to_string(),
            "m/1".to_string(),
            "z/1".to_string(),
        ]
    );
    assert_eq!(fenced.batches.len(), 1);
    assert_eq!(fenced.batches[0].items, vec!["Dup.eb".to_string()]);
    assert_eq!(fenced.batches[0].resources, vec!["first/1".to_string()]);

    // Transitive component union, tie-breaking by first item ID, and FFD backfill.
    let ffd = plan_batches(
        &[
            cand("T1.eb", &["T1/1", "x/1"]),
            cand("T2.eb", &["T2/1", "x/1", "y/1"]),
            cand("T3.eb", &["T3/1", "y/1"]),
            cand("M1.eb", &["M1/1", "m/1"]),
            cand("M2.eb", &["M2/1", "m/1"]),
            cand("B1.eb", &["B1/1", "b/1"]),
            cand("B2.eb", &["B2/1", "b/1"]),
            cand("Z1.eb", &["Z1/1"]),
        ],
        &[],
        4,
    );
    let ffd_groups: Vec<Vec<String>> = ffd.batches.iter().map(|b| b.items.clone()).collect();
    assert_eq!(
        ffd_groups,
        vec![
            vec![
                "T1.eb".to_string(),
                "T2.eb".to_string(),
                "T3.eb".to_string(),
                "Z1.eb".to_string(),
            ],
            vec![
                "B1.eb".to_string(),
                "B2.eb".to_string(),
                "M1.eb".to_string(),
                "M2.eb".to_string(),
            ],
        ]
    );
}

#[test]
fn eb_stack_shard_and_wave_edge_cases_parity() {
    let one = |_: &str| 1u64;

    // Duplicate roots union into one group/shard in input order before dependents.
    let dup_roots = [
        closure("B/1", &["A/1", "B/1"]),
        closure("A/1", &["A/1"]),
        closure("A/1", &["A/1", "extra/1"]),
    ];
    let dup_plan = plan_shards(&dup_roots, &[], &one, 4, &BTreeSet::new());
    assert_eq!(dup_plan.group_of, vec![0, 0, 0]);
    assert_eq!(dup_plan.shard_of, vec![0, 0, 0]);
    assert_eq!(dup_plan.shards.len(), 1);
    assert_eq!(dup_plan.shards[0].indices, vec![1, 2, 0]);
    assert_eq!(
        dup_plan.shards[0].resources,
        vec!["A/1".to_string(), "B/1".to_string(), "extra/1".to_string()]
    );

    // Shared lifted modules leave prelude for lifted; order comes first, then sorted.
    let lift_items = [
        closure("R1/1", &["Pb/1", "Pa/1", "Po/1", "Ls/1", "Lo/1", "R1/1"]),
        closure("R2/1", &["Pb/1", "Pa/1", "Po/1", "Ls/1", "La/1", "R2/1"]),
    ];
    let partial_order: Vec<String> = ["Lo/1", "Po/1"].into_iter().map(String::from).collect();
    let lift_set: BTreeSet<String> = ["Ls/1", "Lo/1", "La/1", "R1/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let lift_weight = |m: &str| if m.starts_with('L') { 3 } else { 2 };
    let lift_plan = plan_shards(&lift_items, &partial_order, &lift_weight, 2, &lift_set);
    assert_eq!(
        lift_plan.prelude,
        vec!["Po/1".to_string(), "Pa/1".to_string(), "Pb/1".to_string()]
    );
    assert_eq!(lift_plan.prelude_weight, 6);
    assert_eq!(
        lift_plan.lifted,
        vec!["Lo/1".to_string(), "La/1".to_string(), "Ls/1".to_string()]
    );
    assert_eq!(lift_plan.lifted_weight, 9);
    assert_eq!(
        lift_plan.shards[lift_plan.shard_of[0]].resources,
        vec!["R1/1".to_string()]
    );
    assert_eq!(
        lift_plan.shards[lift_plan.shard_of[1]].resources,
        vec!["R2/1".to_string()]
    );

    // LPT tie-breaking (load, count, shard_idx), shards == 0 clamp, and empty elision.
    let tie_items = [
        closure("G0/1", &["G0/1"]),
        closure("G1/1", &["G1/1"]),
        closure("G2/1", &["G2/1"]),
        closure("G3/1", &["G3/1"]),
    ];
    let tie_w = |m: &str| match m {
        "G0/1" => 10,
        "G1/1" | "G2/1" => 5,
        _ => 4,
    };
    let tie_plan = plan_shards(&tie_items, &[], &tie_w, 2, &BTreeSet::new());
    assert_eq!(tie_plan.shard_of, vec![0, 1, 1, 0]);
    assert_eq!(tie_plan.shards[0].weight, 14);
    assert_eq!(tie_plan.shards[0].indices, vec![0, 3]);
    assert_eq!(tie_plan.shards[1].weight, 10);
    assert_eq!(tie_plan.shards[1].indices, vec![1, 2]);

    let zero_shards = plan_shards(&tie_items, &[], &tie_w, 0, &BTreeSet::new());
    assert_eq!(zero_shards.shards.len(), 1);
    assert_eq!(zero_shards.shards[0].weight, 24);
    assert_eq!(zero_shards.shard_of, vec![0, 0, 0, 0]);

    let empty_shards = plan_shards(&[], &[], &one, 4, &BTreeSet::new());
    assert!(empty_shards.shards.is_empty());
    assert!(empty_shards.group_of.is_empty());
    assert!(empty_shards.shard_of.is_empty());

    // Intra-shard line_order falls back to input order on a cycle.
    let cyc_closures = [
        closure("A/1", &["A/1", "B/1"]),
        closure("B/1", &["A/1", "B/1"]),
    ];
    let cyc_plan = plan_shards(&cyc_closures, &[], &one, 2, &BTreeSet::new());
    assert_eq!(cyc_plan.shards.len(), 1);
    assert_eq!(cyc_plan.shards[0].indices, vec![0, 1]);

    // group_into_waves: empty, indirect transitive dep, duplicate ordering, cycle fallback.
    assert!(group_into_waves(&[], &BTreeMap::new(), &one).is_empty());

    let indirect: Vec<String> = ["A/1", "B/1"].into_iter().map(String::from).collect();
    let indirect_deps = dep_map(&[("B/1", &["X/1"]), ("X/1", &["A/1"])]);
    let ind_waves = group_into_waves(&indirect, &indirect_deps, &one);
    assert_eq!(ind_waves.len(), 2);
    assert_eq!(ind_waves[0].items, vec!["A/1".to_string()]);
    assert_eq!(ind_waves[1].items, vec!["B/1".to_string()]);

    let dup_items: Vec<String> = ["A/1", "B/1", "A/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let dup_deps = dep_map(&[("B/1", &["A/1"])]);
    let dup_waves = group_into_waves(&dup_items, &dup_deps, &one);
    assert_eq!(dup_waves.len(), 3);
    assert_eq!(dup_waves[0].item_indices, vec![0]);
    assert_eq!(dup_waves[1].item_indices, vec![2]);
    assert_eq!(dup_waves[2].item_indices, vec![1]);

    let cyc_items: Vec<String> = ["Free/1", "A/1", "B/1"]
        .into_iter()
        .map(String::from)
        .collect();
    let cyc_deps = dep_map(&[("A/1", &["B/1"]), ("B/1", &["A/1"])]);
    let cyc_waves = group_into_waves(&cyc_items, &cyc_deps, &one);
    assert_eq!(cyc_waves.len(), 3);
    assert_eq!(cyc_waves[0].item_indices, vec![0]);
    assert_eq!(cyc_waves[1].item_indices, vec![1]);
    assert_eq!(cyc_waves[2].item_indices, vec![2]);

    // merge_orders: transitive dep through external node + contradictory cycle fallback.
    let trans_orders = [
        vec!["B/1".to_string(), "C/1".to_string()],
        vec!["D/1".to_string(), "A/1".to_string()],
    ];
    let trans_deps = dep_map(&[("B/1", &["X/1"]), ("X/1", &["A/1"])]);
    assert_eq!(
        merge_orders(&trans_orders, &trans_deps),
        vec![
            "D/1".to_string(),
            "A/1".to_string(),
            "B/1".to_string(),
            "C/1".to_string(),
        ]
    );

    let conflict_orders = [
        vec!["A/1".to_string(), "B/1".to_string()],
        vec!["B/1".to_string(), "A/1".to_string()],
    ];
    assert_eq!(
        merge_orders(&conflict_orders, &BTreeMap::new()),
        vec!["A/1".to_string(), "B/1".to_string()]
    );
}

#[test]
fn input_order_ranks_numbered_units_by_number() {
    let numbers = [2u64, 9, 10, 11, 100, 101];
    let id = |n: u64| n.to_string();
    let ids = |list: &[u64]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    // 2 provides `base` to 9, 10 and 100. 9 and 10 need each other, and so do
    // 11 and 101. 100 waits for 2, 9 and 10.
    let units: Vec<MergeUnit> = numbers
        .iter()
        .map(|&n| {
            let own = format!("own-{n}");
            let mut builds = vec![own.as_str()];
            if matches!(n, 2 | 9 | 10 | 100) {
                builds.push("base");
            }
            let asked: &[&str] = if n == 2 { &["base"] } else { &[] };
            merge_unit(&id(n), &builds, asked)
        })
        .collect();
    let edges: Vec<(String, String)> =
        [(9, 10), (10, 9), (9, 100), (10, 100), (11, 101), (101, 11)]
            .into_iter()
            .map(|(a, b)| (id(a), id(b)))
            .collect();

    let by_number = plan_merge_order_with(&units, &edges, &[], TieBreak::InputOrder);
    let order = |plan: &wavesched::merge_order::MergeOrderPlan| {
        plan.steps
            .iter()
            .map(|step| step.unit.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&by_number), ids(&[11, 101, 2, 9, 10, 100]));
    assert_eq!(by_number.cycles, vec![ids(&[9, 10]), ids(&[11, 101])]);
    assert_eq!(by_number.steps[5].after, ids(&[2, 9, 10]));
    let saves: Vec<&str> = by_number.steps[2]
        .saves
        .iter()
        .map(|saved| saved.unit.as_str())
        .collect();
    assert_eq!(saves, ["9", "10", "100"]);

    let by_text = plan_merge_order_with(&units, &edges, &[], TieBreak::Id);
    assert_eq!(by_text, plan_merge_order(&units, &edges, &[]));
    assert_eq!(by_text.cycles, vec![ids(&[10, 9]), ids(&[101, 11])]);
    assert_eq!(order(&by_text), ids(&[101, 11, 2, 10, 9, 100]));
}

#[test]
fn input_order_lists_merged_units_and_counts_a_repeated_id_once() {
    let units = [
        merge_unit("9", &["a"], &[]),
        merge_unit("10", &["b"], &[]),
        merge_unit("11", &["a", "b", "c"], &[]),
        merge_unit("11", &["z"], &[]),
    ];
    let merged = ["8", "10", "9", "10", "12"].map(String::from);
    let plan = plan_merge_order_with(&units, &[], &merged, TieBreak::InputOrder);
    assert_eq!(plan.merged, ["9", "10", "12", "8"]);
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].builds, ["c"]);
    assert_eq!(
        plan_merge_order(&units, &[], &merged).merged,
        ["10", "12", "8", "9"]
    );
}

#[test]
fn eb_stack_merge_order_edge_cases_parity() {
    // Exact eb-stack tests/pr_merge_order.rs fixture: 11 & 13 ask freetype, 12 reaches it.
    let ft = "freetype/2.14.1-GCCcore-15.2.0";
    let png = "libpng/1.6.50-GCCcore-15.2.0";
    let gv = "Graphviz/14.0.2-GCCcore-15.2.0";
    let fixture = plan_merge_order(
        &[
            merge_unit("11", &[ft, png], &[ft]),
            merge_unit("12", &[gv, ft, png], &[gv]),
            merge_unit("13", &[ft, png], &[ft]),
        ],
        &[],
        &[],
    );
    assert!(fixture.cycles.is_empty());
    assert_eq!(fixture.steps.len(), 3);
    assert_eq!(fixture.steps[0].position, 1);
    assert_eq!(fixture.steps[0].unit, "11");
    assert!(fixture.steps[0].after.is_empty());
    assert_eq!(
        fixture.steps[0].builds,
        vec![ft.to_string(), png.to_string()]
    );
    assert_eq!(fixture.steps[0].reason, "smallest residual build set (2)");
    assert_eq!(fixture.steps[0].saves.len(), 2);
    assert_eq!(fixture.steps[0].saves[0].unit, "12");
    assert_eq!(
        fixture.steps[0].saves[0].resources,
        vec![ft.to_string(), png.to_string()]
    );
    assert_eq!(fixture.steps[0].saves[1].unit, "13");
    assert_eq!(
        fixture.steps[0].saves[1].resources,
        vec![ft.to_string(), png.to_string()]
    );

    assert_eq!(fixture.steps[1].position, 2);
    assert_eq!(fixture.steps[1].unit, "13");
    assert!(fixture.steps[1].after.is_empty());
    assert!(fixture.steps[1].builds.is_empty());
    assert!(fixture.steps[1].saves.is_empty());
    assert_eq!(fixture.steps[1].reason, "smallest residual build set (0)");

    assert_eq!(fixture.steps[2].position, 3);
    assert_eq!(fixture.steps[2].unit, "12");
    assert_eq!(
        fixture.steps[2].after,
        vec!["11".to_string(), "13".to_string()]
    );
    assert_eq!(fixture.steps[2].builds, vec![gv.to_string()]);
    assert!(fixture.steps[2].saves.is_empty());
    assert_eq!(fixture.steps[2].reason, "smallest residual build set (1)");

    // Cycle breaking drops intra-SCC edges, keeps inter-SCC edges, sorts multiple SCCs,
    // deduplicates extra edges, and ignores self-loops, unknown, and merged endpoints.
    let units = [
        merge_unit("pre", &["P/1", "P/2", "P/3"], &["P/1"]),
        merge_unit("b", &["P/1", "B/1", "C/1"], &["B/1"]),
        merge_unit("c", &["P/1", "B/1", "C/1"], &["C/1"]),
        merge_unit("post", &["B/1", "Q/1"], &["Q/1"]),
        merge_unit("x", &["X/1", "X/2", "X/3", "X/4"], &["X/1"]),
        merge_unit("y", &["Y/1", "Y/2", "Y/3", "Y/4"], &["Y/1"]),
        merge_unit("done", &["D/1"], &["D/1"]),
    ];
    let extra = [
        ("x".to_string(), "y".to_string()),
        ("y".to_string(), "x".to_string()),
        ("pre".to_string(), "b".to_string()),
        ("pre".to_string(), "pre".to_string()),
        ("ghost".to_string(), "pre".to_string()),
        ("done".to_string(), "pre".to_string()),
    ];
    let res = plan_merge_order(&units, &extra, &["done".to_string()]);
    assert_eq!(
        res.cycles,
        vec![
            vec!["b".to_string(), "c".to_string()],
            vec!["x".to_string(), "y".to_string()],
        ]
    );
    let order: Vec<&str> = res.steps.iter().map(|s| s.unit.as_str()).collect();
    assert_eq!(order, vec!["pre", "b", "c", "post", "x", "y"]);
    assert!(res.steps[0].after.is_empty());
    assert_eq!(res.steps[0].reason, "smallest residual build set (3)");
    assert_eq!(res.steps[1].after, vec!["pre".to_string()]);
    assert_eq!(
        res.steps[1].reason,
        "smallest residual build set (2) inside a cycle"
    );
    assert_eq!(res.steps[2].after, vec!["pre".to_string()]);
    assert_eq!(
        res.steps[2].reason,
        "smallest residual build set (0) inside a cycle"
    );
    assert_eq!(res.steps[3].after, vec!["b".to_string()]);
    assert_eq!(res.steps[3].reason, "smallest residual build set (1)");
    assert!(res.steps[4].after.is_empty());
    assert_eq!(
        res.steps[4].reason,
        "smallest residual build set (4) inside a cycle"
    );
    assert!(res.steps[5].after.is_empty());
    assert_eq!(
        res.steps[5].reason,
        "smallest residual build set (4) inside a cycle"
    );
}

#[test]
fn eb_stack_capacity_edge_cases_parity() {
    let req = SlotDemand {
        cpus: 8,
        memory_mib: 8192,
        gpus: 1,
        exclusive_node: false,
        max_slots_per_node: None,
    };

    // Idle + mixed nodes from eb-stack/tests/planning_capacity.rs sum to 3 slots.
    let idle = NodeResources {
        cpus: 16,
        memory_mib: 32768,
        gpus: 4,
    };
    let mixed_remaining = NodeResources {
        cpus: 8,
        memory_mib: 8192,
        gpus: 1,
    };
    assert_eq!(idle.slots(&req), 2);
    assert_eq!(mixed_remaining.slots(&req), 1);
    assert_eq!(idle.slots(&req) + mixed_remaining.slots(&req), 3);

    // Fragmented resources fit per node (0 slots each), not pooled.
    let cpu_frag = NodeResources {
        cpus: 16,
        memory_mib: 1,
        gpus: 4,
    };
    let mem_frag = NodeResources {
        cpus: 1,
        memory_mib: 32768,
        gpus: 4,
    };
    assert_eq!(cpu_frag.slots(&req) + mem_frag.slots(&req), 0);

    // Zero-GPU node serves CPU-only requests and rejects GPU requests.
    let cpu_node = NodeResources {
        cpus: 16,
        memory_mib: 32768,
        gpus: 0,
    };
    let cpu_req = SlotDemand { gpus: 0, ..req };
    assert_eq!(cpu_node.slots(&cpu_req), 2);
    assert_eq!(cpu_node.slots(&req), 0);

    // Zero memory demand, zero slot ceiling, and exclusive node that cannot fit 1 slot.
    assert_eq!(
        idle.slots(&SlotDemand {
            memory_mib: 0,
            ..req
        }),
        0
    );
    assert_eq!(
        idle.slots(&SlotDemand {
            max_slots_per_node: Some(0),
            exclusive_node: true,
            ..req
        }),
        0
    );
    assert_eq!(
        cpu_frag.slots(&SlotDemand {
            exclusive_node: true,
            ..req
        }),
        0
    );

    // effective_concurrency handles zero host slots and active_wip > wip_limit safely.
    assert_eq!(effective_concurrency(4, Some(0), 0, Some(10)), 0);
    assert_eq!(effective_concurrency(4, Some(8), 9, Some(7)), 0);
}
