# 0001 Optional Cap'n Proto encoding of plan input and wave plan

Status: accepted

## Context

wavesched is a deterministic planner written in `std`.
Callers that move a plan input or a wave plan across a process need a
binary contract for those values.
wavesched had no Cap'n Proto schema.
ttech-dev-standards v0.8.1 says a shared cross-service contract lives in
`ttech-shared/schema/`, and the Rule of Two says there are no exceptions
for new contracts.

## Decision

wavesched gains an optional `capnp` feature, off by default.
`schema/wavesched.capnp` defines PlanInput, WavePlan, WorkItem,
LiveHold, WaveUnscoped, WaveConfig, PlannedWave, PlannedShard, Wait,
CpmReport, CpmNode, EdgePair, MergeOrderPlan, MergeStep and SavedWork.
Ordinals in each struct and enum are consecutive from @0 and are never
renumbered.
The `wire` module encodes and decodes PlanInput, WavePlan and
MergeOrderPlan as one unpacked Cap'n Proto frame.
The default build stays `std`-only.
The codec itself uses only `std`, so the `capnp` feature adds no
dependency.
Tracker reads stay outside this crate.

The encoder writes one segment.
The decoder reads frames of up to 511 segments, the limit of the C++ and
Rust Cap'n Proto readers.
It follows near, backward, far and double-far pointers, so a body that
`capnp encode` or the `capnp` crate writes decodes.

The decoder refuses a body above 8 MiB before it decodes.
It applies a nesting limit of 16 and a traversal limit of 1,048,576
words.
Before it reads a field, the decoder follows every pointer of the body
once, so a field of a later schema counts toward both limits.
The traversal limit charges words as the C++ reader does, so a body
that points at the same words many times exceeds it.
The root struct is one nesting level, and each struct, list and Text
below it is one more.
A struct inside a list is one level below that list.
The deepest path in the schema is seven levels.
The decoder refuses trailing bytes, schema version 0 and an unknown
schema version, an omitted required pointer, and an unset or unknown
WaveUnscoped value.
MergeOrderPlan carries no schema version.
Every pointer field is required, except WorkItem.project and
WorkItem.parent, whose omitted Text is None.
A title, a reason and a scope string can be any text.
`PlannedShard.scopes`, `Wait.shared`, `MergeStep.builds` and
`SavedWork.resources` can be any text too, and are kept as written.
Every other Text field is an identifier.
The encoder and the decoder both refuse an identifier with leading or
trailing whitespace or a control character.
`WorkItem.scopes` and `LiveHold.scopes` are written with
`ResourceScope::as_str` and read with `ResourceScope::parse`, so the
decoder accepts and normalizes a non-canonical string in those two
fields.
With the `serde` feature, WireError and the other public types of the
`wire` module derive the serde traits, as every public type does.
The decoder never falls back to JSON.

wavesched owns `schema/wavesched.capnp`.
Other leidarljos repositories import a pinned copy of that file.
This is the owner's recorded decision for leidarljos-owned contracts.
Consolidation of the pinned copies into ttech-shared is waived.

## Alternatives Considered

A dependency on the `capnp` crate would generate bindings with the Cap'n
Proto compiler.
That compiler is not needed to build wavesched when the codec is written
in `std`.
Keeping the codec in `std` leaves the default build and the `capnp`
feature free of a new dependency.

A decoder that reads only single-segment frames would be shorter.
`capnp encode` and the `capnp` crate split a message above about 1,024
words into segments joined by far pointers, so that decoder would refuse
a PlanInput of a few dozen items from either writer.

Putting the schema in ttech-shared would add a TurtleTech dependency.
leidarljos has no TurtleTech dependency today.
Importing the owning leidarljos schema gives one schema for this
contract.

## Risk and Rollback

A later change of a field ordinal would break existing bodies.
New fields are appended.
Rollback is to disable the `capnp` feature and remove
`schema/wavesched.capnp`, `src/wire.rs`, `tests/capnp_contract.rs`,
`tests/fixtures/` and `scripts/capnp-fixtures.sh`.
The planner functions stay as they are.

## Verification

`capnp compile` accepts `schema/wavesched.capnp`.
`scripts/capnp-fixtures.sh` checks that each `.hex` file in
`tests/fixtures/` is the `capnp encode` body of the `.txt` file with the
same name, and that the `.segments.hex` file is the same message written
with `--segment-size=8`.
`tests/capnp_contract.rs` checks that the encoder writes those bodies
byte for byte, that both forms decode to the fixture values, and each
decoding rule above.
It also checks every truncated frame, every single-bit flip and frames
of 511 and 512 segments.
