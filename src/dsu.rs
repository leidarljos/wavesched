//! Deterministic disjoint-set union (union-find) with min-root canonicalization.

use std::collections::BTreeMap;

/// Disjoint-set union over dense indices `0..len`.
///
/// Every merge attaches the larger component root under the smaller root, so
/// the representative of each connected component is always its minimum index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    /// Create a disjoint-set forest of `len` singleton elements `0..len`.
    pub fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    /// Number of elements tracked by this disjoint-set forest.
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Returns `true` when the forest contains no elements.
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// Find the canonical (minimum-index) representative of `x` using path halving.
    ///
    /// # Panics
    ///
    /// Panics if `x >= self.len()`.
    pub fn find(&mut self, x: usize) -> usize {
        let mut cur = x;
        while self.parent[cur] != cur {
            self.parent[cur] = self.parent[self.parent[cur]];
            cur = self.parent[cur];
        }
        cur
    }

    /// Merge the components containing `a` and `b`.
    ///
    /// Uses min-root canonicalization (`parent[ra.max(rb)] = ra.min(rb)`).
    /// Returns `true` if `a` and `b` were in different components and were merged.
    ///
    /// # Panics
    ///
    /// Panics if `a >= self.len()` or `b >= self.len()`.
    pub fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        self.parent[ra.max(rb)] = ra.min(rb);
        true
    }

    /// Return all connected components.
    ///
    /// Each component is sorted ascending, and the outer vector is sorted by
    /// each component's first (minimum) element.
    pub fn components(&mut self) -> Vec<Vec<usize>> {
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..self.parent.len() {
            let root = self.find(i);
            groups.entry(root).or_default().push(i);
        }
        groups.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_singleton_sets() {
        let mut empty = DisjointSet::new(0);
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(empty.components().is_empty());

        let mut single = DisjointSet::new(1);
        assert!(!single.is_empty());
        assert_eq!(single.len(), 1);
        assert_eq!(single.find(0), 0);
        assert!(!single.union(0, 0));
        assert_eq!(single.components(), vec![vec![0]]);
    }

    #[test]
    fn min_root_canonicalization_and_sorted_components() {
        let mut dsu = DisjointSet::new(6);
        assert!(dsu.union(4, 2));
        assert!(dsu.union(5, 4));
        assert!(!dsu.union(2, 5));
        assert!(dsu.union(3, 1));

        assert_eq!(dsu.find(5), 2);
        assert_eq!(dsu.find(4), 2);
        assert_eq!(dsu.find(3), 1);
        assert_eq!(dsu.components(), vec![vec![0], vec![1, 3], vec![2, 4, 5]]);
    }

    #[test]
    fn path_halving_preserves_min_root_on_deep_chain() {
        let mut dsu = DisjointSet::new(16);
        for i in (1..16).rev() {
            assert!(dsu.union(i, i - 1));
        }
        for i in 0..16 {
            assert_eq!(dsu.find(i), 0);
        }
        assert_eq!(dsu.components(), vec![(0..16).collect::<Vec<_>>()]);
    }
}
