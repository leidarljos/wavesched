@0xa0661d6051a0d130;

# Cap'n Proto contract for the wavesched plan input and wave plan.
# Ordinals in each struct and enum are consecutive from @0 and are never renumbered.
# A new field is appended after the last field of its struct.
# Every pointer field is required, except WorkItem.project and WorkItem.parent.
# Scopes are the strings of wavesched::scope::ResourceScope.

struct PlanInput {
  schemaVersion @0 :UInt16;
  items @1 :List(WorkItem);
  liveHolds @2 :List(LiveHold);
  config @3 :WaveConfig;
}

struct WorkItem {
  id @0 :Text;
  title @1 :Text;
  project @2 :Text;  # Omitted means None.
  parent @3 :Text;  # Omitted means None.
  priority @4 :UInt8;
  weight @5 :UInt64;
  deps @6 :List(Text);
  scopes @7 :List(Text);
  inferredScopes @8 :Bool;
}

struct LiveHold {
  id @0 :Text;
  holder @1 :Text;
  scopes @2 :List(Text);
}

enum WaveUnscoped {
  unset @0;  # Refused by the decoder.
  warn @1;
  serialize @2;
  projectLock @3;
}

struct WaveConfig {
  workers @0 :UInt64;
  groupSubtrees @1 :Bool;
  unscoped @2 :WaveUnscoped;
}

struct PlannedShard {
  index @0 :UInt64;
  items @1 :List(Text);
  scopes @2 :List(Text);
  weight @3 :UInt64;
  critical @4 :Bool;
  hasInferredScopes @5 :Bool;
  hasUnscoped @6 :Bool;
}

struct PlannedWave {
  index @0 :UInt64;
  shards @1 :List(PlannedShard);
  totalWeight @2 :UInt64;
  maxShardWeight @3 :UInt64;
}

struct Wait {
  item @0 :Text;
  holders @1 :List(Text);
  shared @2 :List(Text);
}

struct CpmNode {
  id @0 :Text;
  weight @1 :UInt64;
  es @2 :UInt64;
  ef @3 :UInt64;
  ls @4 :UInt64;
  lf @5 :UInt64;
  totalFloat @6 :UInt64;
  freeFloat @7 :UInt64;
  critical @8 :Bool;
  wave @9 :UInt64;
  unblockCount @10 :UInt64;
}

struct EdgePair {
  from @0 :Text;
  to @1 :Text;
}

struct CpmReport {
  totalWork @0 :UInt64;
  makespan @1 :UInt64;
  workSpanRatio @2 :Float64;
  maxParallelism @3 :UInt64;
  waves @4 :List(List(Text));
  criticalPath @5 :List(Text);
  nodes @6 :List(CpmNode);
  redundantEdges @7 :List(EdgePair);
  hasCycle @8 :Bool;
  cycleNodes @9 :List(Text);
  timeOverflow @10 :Bool;
}

struct WavePlan {
  schemaVersion @0 :UInt16;
  waves @1 :List(PlannedWave);
  waits @2 :List(Wait);
  cpm @3 :CpmReport;
  unscoped @4 :List(Text);
}

struct MergeOrderPlan {
  merged @0 :List(Text);
  steps @1 :List(MergeStep);
  cycles @2 :List(List(Text));
}

struct MergeStep {
  position @0 :UInt64;
  unit @1 :Text;
  after @2 :List(Text);
  builds @3 :List(Text);
  saves @4 :List(SavedWork);
  reason @5 :Text;
}

struct SavedWork {
  unit @0 :Text;
  resources @1 :List(Text);
}
