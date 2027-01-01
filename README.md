# wavesched

Deterministic zero-dependency wave, shard, Critical Path Method (CPM), and resource-conflict scheduler for Rust (`std`-only, optional `serde`).

## Features

- **Zero required dependencies**: pure Rust standard library with deterministic `BTreeMap`/`BTreeSet` ordering everywhere.
- **No unsafe code**: `#![forbid(unsafe_code)]`, MSRV 1.85 (edition 2021).
- **Optional serialization**: enable `--features serde` to derive `serde::Serialize` and `serde::Deserialize` on all public types.
- **Optional Cap'n Proto**: enable `--features capnp` to encode and decode the plan input, the wave plan and the merge order plan with `schema/wavesched.capnp`.

## Modules

| Module | Purpose |
|---|---|
| `dsu` | Disjoint-set union with min-root canonicalization and sorted components |
| `scope` | Normalized path, directory-prefix, glob (`*`, `**`), and symbolic (`target:*`) scopes, conflict detection, and touch auditing |
| `cpm` | Critical Path Method (`ES`, `EF`, `LS`, `LF`, total/free float, critical path, Brent `W/D` ratio, topological waves, Aho-Garey-Ullman transitive reduction, cycle safety) |
| `wave` | Topological dependency wave grouping and multi-order merging |
| `fence` | Active-holder fencing, disjoint batch planning, and scope fencing |
| `shard` | Closure sharding with shared-prelude extraction, prerequisite lifting, intra-shard topological ordering, and LPT packing |
| `merge_order` | Pure-`std` iterative Tarjan SCC and greedy residual-minimizing merge ordering, with ties broken by identifier or by input order |
| `capacity` | Node CPU/memory/GPU slot arithmetic and effective concurrency clamping |
| `plan_waves` | Top-level wave orchestrator combining live-hold fencing, CPM, conflict/subtree clustering, unscoped policies, and LPT shard packing |
| `wire` | Cap'n Proto encoding of the plan input, the wave plan and the merge order plan, with the `capnp` feature |

## Usage

```toml
[dependencies]
wavesched = "0.4"
```

With serialization support:

```toml
[dependencies]
wavesched = { version = "0.4", features = ["serde"] }
```

## Example

```rust
use wavesched::scope::ResourceScope;
use wavesched::{plan_waves, WaveConfig, WorkItem};

let items = vec![
    WorkItem {
        id: "core".to_string(),
        title: "Update core crate".to_string(),
        project: Some("app".to_string()),
        parent: None,
        priority: 1,
        weight: 3,
        deps: vec![],
        scopes: vec![ResourceScope::parse("crates/core/src/**")],
        inferred_scopes: false,
    },
    WorkItem {
        id: "cli".to_string(),
        title: "Wire CLI command".to_string(),
        project: Some("app".to_string()),
        parent: None,
        priority: 2,
        weight: 2,
        deps: vec!["core".to_string()],
        scopes: vec![ResourceScope::parse("crates/cli/src/**")],
        inferred_scopes: false,
    },
];

let plan = plan_waves(&items, &[], &WaveConfig::default());
assert_eq!(plan.waves.len(), 2);
assert_eq!(plan.cpm.makespan, 5);
```

## License

Dual-licensed under either MIT (`LICENSE-MIT`) or Apache-2.0 (`LICENSE-APACHE`), at your option.
