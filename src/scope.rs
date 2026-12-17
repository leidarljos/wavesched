//! Resource scope normalization, glob/prefix conflict detection, and touch auditing.

use std::collections::BTreeSet;
use std::fmt;

/// Normalized ownership scope for a path, directory prefix, glob, or symbolic key.
///
/// Path scopes normalize separators (`\` to `/`), strip repeated leading `./`,
/// collapse repeated `//`, and strip trailing `/` unless the entire path is `"/"`.
/// Symbolic scopes contain `:` and no `/` (for example `target:gpu` or `target:*`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ResourceScope(String);

impl ResourceScope {
    /// Normalize a raw scope string into a [`ResourceScope`].
    ///
    /// Trims surrounding whitespace, converts `\` to `/`, collapses repeated
    /// `//`, strips leading `./` repeatedly, and strips trailing `/` unless the
    /// entire string is `"/"`.
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self(String::new());
        }

        let mut collapsed = String::with_capacity(trimmed.len());
        let mut prev_slash = false;
        for ch in trimmed.chars() {
            let ch = if ch == '\\' { '/' } else { ch };
            if ch == '/' {
                if !prev_slash {
                    collapsed.push('/');
                    prev_slash = true;
                }
            } else {
                collapsed.push(ch);
                prev_slash = false;
            }
        }

        let mut s = collapsed.as_str();
        while let Some(rest) = s.strip_prefix("./") {
            s = rest;
        }
        if s.len() > 1 {
            s = s.trim_end_matches('/');
        }
        Self(s.to_string())
    }

    /// Return the normalized scope string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return `true` if `self` is an ownership pattern that covers `path`.
    ///
    /// Supports exact matches, symbolic wildcard patterns (`target:*` covering
    /// `target:gpu`), directory prefixes (`crates/xait` covering
    /// `crates/xait/src/foo.rs`, but not `crates/xait2/src/foo.rs`), and path
    /// globs (`*` for a single segment or inline wildcard, `**` for zero or
    /// more segments).
    pub fn covers(&self, path: &Self) -> bool {
        let a = self.as_str();
        let b = path.as_str();
        if a.is_empty() || b.is_empty() {
            return false;
        }
        if a == b {
            return true;
        }

        let sym_a = is_symbolic(a);
        let sym_b = is_symbolic(b);
        if sym_a || sym_b {
            return sym_a && sym_b && inline_wildcard_match(a, b);
        }

        let (abs_a, segs_a) = split_path(a);
        let (abs_b, segs_b) = split_path(b);
        if abs_a != abs_b {
            return false;
        }

        let pat_a = ownership_pattern(&segs_a);
        segments_cover(&pat_a, &segs_b)
    }

    /// Return `true` if `self` and `other` can match or own a common resource.
    ///
    /// Empty scopes never conflict. Two scopes conflict if either covers the
    /// other, or if their ownership patterns have a non-empty intersection
    /// (conservative with zero false negatives on glob overlap).
    pub fn conflicts_with(&self, other: &Self) -> bool {
        let a = self.as_str();
        let b = other.as_str();
        if a.is_empty() || b.is_empty() {
            return false;
        }
        if a == b {
            return true;
        }

        let sym_a = is_symbolic(a);
        let sym_b = is_symbolic(b);
        if sym_a || sym_b {
            return sym_a && sym_b && inline_wildcards_intersect(a, b);
        }

        let (abs_a, segs_a) = split_path(a);
        let (abs_b, segs_b) = split_path(b);
        if abs_a != abs_b {
            return false;
        }

        let pat_a = ownership_pattern(&segs_a);
        let pat_b = ownership_pattern(&segs_b);
        segments_cover(&pat_a, &segs_b)
            || segments_cover(&pat_b, &segs_a)
            || segments_intersect(&pat_a, &pat_b)
    }
}

impl fmt::Display for ResourceScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for ResourceScope {
    fn from(value: &str) -> Self {
        Self::parse(value)
    }
}

impl From<String> for ResourceScope {
    fn from(value: String) -> Self {
        Self::parse(&value)
    }
}

/// Return sorted, deduplicated scope strings involved in collisions between `a` and `b`.
pub fn colliding_scopes(a: &[ResourceScope], b: &[ResourceScope]) -> Vec<String> {
    let mut hits = BTreeSet::new();
    for x in a {
        for y in b {
            if x.conflicts_with(y) {
                hits.insert(x.as_str().to_string());
                if x != y {
                    hits.insert(y.as_str().to_string());
                }
            }
        }
    }
    hits.into_iter().collect()
}

/// Result of auditing touched paths against declared ownership scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScopeAudit {
    /// Declared ownership scopes, sorted and deduplicated.
    pub declared: Vec<String>,
    /// Touched paths, sorted and deduplicated.
    pub touched: Vec<String>,
    /// Touched paths not covered by any declared scope, sorted and deduplicated.
    pub out_of_scope: Vec<String>,
}

impl ScopeAudit {
    /// Return `true` when every touched path is covered by at least one declared scope.
    pub fn is_clean(&self) -> bool {
        self.out_of_scope.is_empty()
    }
}

/// Audit `touched` paths against `declared` ownership scopes.
///
/// Every non-empty touched path not covered by any scope in `declared` is
/// recorded in [`ScopeAudit::out_of_scope`] (sorted and deduplicated).
pub fn audit_touched(declared: &[ResourceScope], touched: &[ResourceScope]) -> ScopeAudit {
    let declared_set: BTreeSet<String> = declared
        .iter()
        .filter(|s| !s.as_str().is_empty())
        .map(|s| s.as_str().to_string())
        .collect();
    let mut touched_set = BTreeSet::new();
    let mut out_set = BTreeSet::new();

    for path in touched {
        if path.as_str().is_empty() {
            continue;
        }
        touched_set.insert(path.as_str().to_string());
        if !declared.iter().any(|scope| scope.covers(path)) {
            out_set.insert(path.as_str().to_string());
        }
    }

    ScopeAudit {
        declared: declared_set.into_iter().collect(),
        touched: touched_set.into_iter().collect(),
        out_of_scope: out_set.into_iter().collect(),
    }
}

fn is_symbolic(raw: &str) -> bool {
    raw.contains(':') && !raw.contains('/')
}

fn split_path(raw: &str) -> (bool, Vec<&str>) {
    let is_abs = raw.starts_with('/');
    let rest = if is_abs { &raw[1..] } else { raw };
    if rest.is_empty() {
        (is_abs, Vec::new())
    } else {
        (is_abs, rest.split('/').collect())
    }
}

fn ownership_pattern<'a>(segs: &[&'a str]) -> Vec<&'a str> {
    let mut pat = segs.to_vec();
    let ends_with_wildcard = pat.last().is_some_and(|seg| seg.contains('*'));
    if !ends_with_wildcard {
        pat.push("**");
    }
    pat
}

fn inline_wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (n, m) = (p.len(), t.len());
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[n][m] = true;
    for i in (0..n).rev() {
        if p[i] == '*' {
            dp[i][m] = dp[i + 1][m];
        }
    }
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if p[i] == '*' {
                dp[i + 1][j] || dp[i][j + 1]
            } else {
                p[i] == t[j] && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

fn inline_wildcards_intersect(a: &str, b: &str) -> bool {
    let p: Vec<char> = a.chars().collect();
    let q: Vec<char> = b.chars().collect();
    let (n, m) = (p.len(), q.len());
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[n][m] = true;
    for i in (0..n).rev() {
        if p[i] == '*' {
            dp[i][m] = dp[i + 1][m];
        }
    }
    for j in (0..m).rev() {
        if q[j] == '*' {
            dp[n][j] = dp[n][j + 1];
        }
    }
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if p[i] == '*' || q[j] == '*' {
                dp[i + 1][j] || dp[i][j + 1]
            } else {
                p[i] == q[j] && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

fn segments_cover(pat: &[&str], target: &[&str]) -> bool {
    let (n, m) = (pat.len(), target.len());
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[n][m] = true;
    for i in (0..n).rev() {
        if pat[i] == "**" {
            dp[i][m] = dp[i + 1][m];
        }
    }
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if pat[i] == "**" {
                dp[i + 1][j] || dp[i][j + 1]
            } else if target[j] == "**" {
                false
            } else {
                inline_wildcard_match(pat[i], target[j]) && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

fn segments_intersect(a: &[&str], b: &[&str]) -> bool {
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[n][m] = true;
    for i in (0..n).rev() {
        if a[i] == "**" {
            dp[i][m] = dp[i + 1][m];
        }
    }
    for j in (0..m).rev() {
        if b[j] == "**" {
            dp[n][j] = dp[n][j + 1];
        }
    }
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == "**" || b[j] == "**" {
                dp[i + 1][j] || dp[i][j + 1]
            } else {
                inline_wildcards_intersect(a[i], b[j]) && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_normalizes_separators_prefixes_and_slashes() {
        assert_eq!(ResourceScope::parse("  ").as_str(), "");
        assert_eq!(ResourceScope::parse("/").as_str(), "/");
        assert_eq!(ResourceScope::parse("///").as_str(), "/");
        assert_eq!(ResourceScope::parse("\\\\").as_str(), "/");
        assert_eq!(
            ResourceScope::parse("  ././crates\\xait//src/  ").as_str(),
            "crates/xait/src"
        );
        assert_eq!(ResourceScope::parse(".//a//b///").as_str(), "a/b");
        assert_eq!(ResourceScope::parse("./").as_str(), "");
        assert_eq!(ResourceScope::from("target:gpu").to_string(), "target:gpu");
        assert_eq!(
            ResourceScope::from(String::from("./src/lib.rs")).as_str(),
            "src/lib.rs"
        );
    }

    #[test]
    fn directory_prefix_and_boundary_conflicts() {
        let dir = ResourceScope::parse("crates/xait");
        let inside = ResourceScope::parse("crates/xait/src/foo.rs");
        let sibling = ResourceScope::parse("crates/xait2/src/foo.rs");
        let empty = ResourceScope::parse("");

        assert!(dir.covers(&inside));
        assert!(!inside.covers(&dir));
        assert!(dir.conflicts_with(&inside));
        assert!(inside.conflicts_with(&dir));

        assert!(!dir.covers(&sibling));
        assert!(!dir.conflicts_with(&sibling));
        assert!(!empty.conflicts_with(&empty));
        assert!(!empty.conflicts_with(&dir));
    }

    #[test]
    fn symbolic_keys_and_wildcards() {
        let all_targets = ResourceScope::parse("target:*");
        let gpu = ResourceScope::parse("target:gpu");
        let cpu = ResourceScope::parse("target:cpu");
        let crate_key = ResourceScope::parse("crate:vissue-core");
        let path = ResourceScope::parse("crates/vissue-core");

        assert!(all_targets.covers(&gpu));
        assert!(!gpu.covers(&all_targets));
        assert!(all_targets.conflicts_with(&gpu));
        assert!(gpu.conflicts_with(&all_targets));
        assert!(!gpu.conflicts_with(&cpu));
        assert!(!all_targets.conflicts_with(&crate_key));
        assert!(!crate_key.conflicts_with(&path));

        let pat_a = ResourceScope::parse("target:gpu-*");
        let pat_b = ResourceScope::parse("target:*-h100");
        assert!(pat_a.conflicts_with(&pat_b));
    }

    #[test]
    fn glob_covers_and_disjoint_intersection() {
        let deep = ResourceScope::parse("crates/xait/src/**");
        let nested = ResourceScope::parse("crates/xait/src/lint/a.rs");
        let shallow = ResourceScope::parse("crates/xait/src/*");
        let direct = ResourceScope::parse("crates/xait/src/lib.rs");

        assert!(deep.covers(&nested));
        assert!(deep.covers(&ResourceScope::parse("crates/xait/src")));
        assert!(shallow.covers(&direct));
        assert!(!shallow.covers(&nested));

        let rs_glob = ResourceScope::parse("crates/xait/**/*.rs");
        let toml_glob = ResourceScope::parse("crates/xait/**/*.toml");
        let lib_glob = ResourceScope::parse("crates/xait/**/lib.*");
        assert!(!rs_glob.conflicts_with(&toml_glob));
        assert!(rs_glob.conflicts_with(&lib_glob));
        assert!(rs_glob.conflicts_with(&deep));

        let src_glob = ResourceScope::parse("crates/*/src/**");
        let tests_glob = ResourceScope::parse("crates/*/tests/**");
        let xait_glob = ResourceScope::parse("crates/xait/**");
        assert!(!src_glob.conflicts_with(&tests_glob));
        assert!(src_glob.conflicts_with(&xait_glob));
    }

    #[test]
    fn colliding_scopes_and_audit_touched() {
        let a = [
            ResourceScope::parse("crates/xait/src/**"),
            ResourceScope::parse("Cargo.toml"),
        ];
        let b = [
            ResourceScope::parse("crates/xait/src/lint.rs"),
            ResourceScope::parse("README.md"),
        ];
        assert_eq!(
            colliding_scopes(&a, &b),
            vec![
                "crates/xait/src/**".to_string(),
                "crates/xait/src/lint.rs".to_string(),
            ]
        );

        let clean = audit_touched(
            &[ResourceScope::parse("crates/xait/src/**")],
            &[
                ResourceScope::parse("crates/xait/src/lib.rs"),
                ResourceScope::parse("crates/xait/src/lint/a.rs"),
            ],
        );
        assert!(clean.is_clean());
        assert!(clean.out_of_scope.is_empty());

        let dirty = audit_touched(
            &[ResourceScope::parse("crates/xait/src/**")],
            &[
                ResourceScope::parse("crates/xait/src/lib.rs"),
                ResourceScope::parse("Cargo.toml"),
                ResourceScope::parse("crates/other/src/main.rs"),
            ],
        );
        assert!(!dirty.is_clean());
        assert_eq!(
            dirty.out_of_scope,
            vec![
                "Cargo.toml".to_string(),
                "crates/other/src/main.rs".to_string(),
            ]
        );
    }
}
