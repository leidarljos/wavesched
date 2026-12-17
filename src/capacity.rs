//! Node slot capacity arithmetic and effective concurrency clamping.

/// Resource demand for one worker slot on a single node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SlotDemand {
    /// CPUs required per slot.
    pub cpus: u64,
    /// Memory required per slot, in MiB.
    pub memory_mib: u64,
    /// GPUs required per slot (`0` for CPU-only slots).
    pub gpus: u64,
    /// Whether the scheduler grants exclusive whole-node placement (at most 1 slot).
    pub exclusive_node: bool,
    /// Optional explicit per-node slot ceiling.
    pub max_slots_per_node: Option<u64>,
}

/// Allocatable resources available on a single node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NodeResources {
    /// Allocatable CPUs on the node.
    pub cpus: u64,
    /// Allocatable memory on the node, in MiB.
    pub memory_mib: u64,
    /// Allocatable GPUs on the node.
    pub gpus: u64,
}

impl NodeResources {
    /// Compute the number of concurrent slots of `demand` that fit on this node.
    ///
    /// Returns `0` when `demand.cpus == 0` or `demand.memory_mib == 0`, or when
    /// any requested resource exceeds node capacity. Respects `exclusive_node`
    /// (`min(1, raw)`) and `max_slots_per_node`.
    pub fn slots(&self, demand: &SlotDemand) -> u64 {
        if demand.cpus == 0 || demand.memory_mib == 0 {
            return 0;
        }
        let cpu_mem = (self.cpus / demand.cpus).min(self.memory_mib / demand.memory_mib);
        let raw = self
            .gpus
            .checked_div(demand.gpus)
            .map_or(cpu_mem, |gpu_slots| cpu_mem.min(gpu_slots));
        let capped = raw.min(demand.max_slots_per_node.unwrap_or(u64::MAX));
        if demand.exclusive_node {
            capped.min(1)
        } else {
            capped
        }
    }
}

/// Clamp `requested` concurrency by optional `host_slots` and remaining WIP headroom.
///
/// Returns `0` if `requested == 0`. Otherwise clamps `requested` by `host_slots`
/// (when `Some`) and by `wip_limit.saturating_sub(active_wip)` (when `Some`).
pub fn effective_concurrency(
    requested: usize,
    host_slots: Option<usize>,
    active_wip: usize,
    wip_limit: Option<usize>,
) -> usize {
    if requested == 0 {
        return 0;
    }
    let mut cap = requested;
    if let Some(slots) = host_slots {
        cap = cap.min(slots);
    }
    if let Some(limit) = wip_limit {
        cap = cap.min(limit.saturating_sub(active_wip));
    }
    cap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_slots_handles_cpu_mem_gpu_exclusive_and_caps() {
        let node = NodeResources {
            cpus: 64,
            memory_mib: 128_000,
            gpus: 4,
        };
        let cpu_demand = SlotDemand {
            cpus: 16,
            memory_mib: 32_000,
            gpus: 0,
            exclusive_node: false,
            max_slots_per_node: None,
        };
        assert_eq!(node.slots(&cpu_demand), 4);

        let gpu_demand = SlotDemand {
            cpus: 8,
            memory_mib: 16_000,
            gpus: 2,
            exclusive_node: false,
            max_slots_per_node: None,
        };
        assert_eq!(node.slots(&gpu_demand), 2);

        let exclusive = SlotDemand {
            exclusive_node: true,
            ..cpu_demand
        };
        assert_eq!(node.slots(&exclusive), 1);

        let capped = SlotDemand {
            max_slots_per_node: Some(2),
            ..cpu_demand
        };
        assert_eq!(node.slots(&capped), 2);

        let zero_cpu = SlotDemand {
            cpus: 0,
            ..cpu_demand
        };
        assert_eq!(node.slots(&zero_cpu), 0);

        let zero_mem = SlotDemand {
            memory_mib: 0,
            ..cpu_demand
        };
        assert_eq!(node.slots(&zero_mem), 0);

        let no_gpu_node = NodeResources {
            cpus: 64,
            memory_mib: 128_000,
            gpus: 0,
        };
        assert_eq!(no_gpu_node.slots(&gpu_demand), 0);
        assert_eq!(no_gpu_node.slots(&cpu_demand), 4);
    }

    #[test]
    fn effective_concurrency_clamps_by_slots_and_wip_headroom() {
        assert_eq!(effective_concurrency(0, Some(8), 0, Some(10)), 0);
        assert_eq!(effective_concurrency(4, None, 0, None), 4);
        assert_eq!(effective_concurrency(8, Some(3), 0, None), 3);
        assert_eq!(effective_concurrency(8, Some(6), 5, Some(7)), 2);
        assert_eq!(effective_concurrency(8, Some(6), 9, Some(7)), 0);
    }
}
