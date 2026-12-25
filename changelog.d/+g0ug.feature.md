The optional `capnp` feature encodes and decodes the plan input, the
wave plan and the merge order plan as Cap'n Proto.
`schema/wavesched.capnp` defines PlanInput, WavePlan and
MergeOrderPlan.
The decoder reads the multi-segment frames that `capnp encode` and the
`capnp` crate write.
The feature is off by default, and the default build stays `std`-only.
