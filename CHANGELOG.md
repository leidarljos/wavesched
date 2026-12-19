# Changelog

Versions follow semver at 0.x: a minor bump is a feature, a patch is a fix.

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
