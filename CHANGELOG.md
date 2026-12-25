# Changelog

Versions follow semver at 0.x: a minor bump is a feature, a patch is a fix.

## 0.4.0 (2026-12-24)

### Features

- The optional `capnp` feature encodes and decodes the plan input, the wave plan and the merge order plan as Cap'n Proto. `schema/wavesched.capnp` defines PlanInput, WavePlan and MergeOrderPlan. The decoder reads the multi-segment frames that `capnp encode` and the `capnp` crate write. The feature is off by default, and the default build stays `std`-only.

## 0.3.0 (2026-12-23)

### Features

- `merge_order::plan_merge_order_with` takes a `merge_order::TieBreak`. `TieBreak::InputOrder` ranks equal units, and lists units in the plan, in the order of the input. Callers whose identifiers are numbers sort their units first and get `9` before `10`. `plan_merge_order` still compares identifiers as text and returns the same plans as in 0.2.0.

## 0.2.0 (2026-12-18)

### Features

- Compute exact `u128` critical-path timestamps in `cpm::analyze` and expose `CpmReport::time_overflow`, preventing `u64` saturation from shifting critical paths or hiding slacks.
- Replace quadratic descendant `BTreeSet` unions with dense bitsets in `cpm::analyze` and add transitive reduction with bridged prerequisites plus Kahn's algorithm in `wave::plan_waves`.
- Add `line_order` and exact `u128` LPT shard load balancing in `shard`, plus scale and edge-case tests (`tests/edge_scale.rs`).

## 0.1.3 (2026-12-18)

### Maintenance

- Add `CITATION.cff`, `clippy.toml`, and `.github/dependabot.yml` for full repository standards compliance.
- Harden GitHub Actions workflows with `actions/checkout` v7.0.1 SHA pins and `persist-credentials: false`.
- Drop `--locked` from `publish.yml` (`wavesched` is a library crate with `Cargo.lock` gitignored).

## 0.1.2 (2026-12-17)

### Maintenance

- Add `.editorconfig`, `rustfmt.toml`, `deny.toml`, and `SECURITY.md` for full repository standards compliance.

## 0.1.1 (2026-12-17)

### Fixed

- Apply `rustfmt` formatting across `src/` and `tests/` for CI parity.

## 0.1.0 (2026-12-16)

### Added

- Initial `wavesched` release with zero required dependencies and optional `serde` support.
- `dsu::DisjointSet` with min-root canonicalization and sorted components.
- `scope::ResourceScope` normalization, glob/prefix/symbolic conflict detection, `colliding_scopes`, and `audit_touched`.
- `cpm::analyze` weighted Critical Path Method analysis, topological wave layering, transitive reduction, and cycle safety.
- `wave::group_into_waves` and `wave::merge_orders`.
- `fence::plan_batches` and `fence::fence_scopes`.
- `shard::plan_shards` with shared-prelude extraction, lifting, intra-shard ordering, and LPT packing.
- `merge_order::tarjan_scc` and `merge_order::plan_merge_order`.
- `capacity::NodeResources::slots` and `capacity::effective_concurrency`.
- Top-level `plan_waves` orchestrator with iterative live-hold fencing, subtree grouping, `UnscopedPolicy`, and LPT shard packing.
