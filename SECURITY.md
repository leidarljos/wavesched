# Security Policy

`wavesched` is a pure-Rust, `unsafe_code = "forbid"`, zero-required-dependency
library for deterministic wave, shard, CPM, and resource-conflict scheduling.
It performs no filesystem I/O, network I/O, or subprocess execution.

## Supported versions

| Version | Supported |
| --- | --- |
| 0.4.x | Yes |
| 0.3.x | Yes |
| 0.2.x | Yes |
| 0.1.x | Yes |
| main | Yes |

## Trust boundaries

- Graph topologies, effort weights, and resource scope strings supplied by callers are treated as untrusted data: cycles, duplicate edges, self-loops, path-traversal segments (`..`), and degenerate capacities are handled deterministically without panicking.
- Optional `serde` derives only serialize/deserialize plain scheduling structs and enums.
- Encoded Cap'n Proto bodies are untrusted input.
  The optional `capnp` decoder refuses a body above 8 MiB (`MAX_BODY_BYTES`), a malformed or truncated frame, trailing bytes, a frame of more than 511 segments, a body past the 1,048,576-word traversal limit, and a body past the 16-level nesting limit.
  It never falls back to JSON.

## Reporting a vulnerability

Report privately to [rgoswami@ieee.org](mailto:rgoswami@ieee.org).
Include the affected version or git SHA, a reproducer, and the impact.
Do not open a public GitHub issue.
