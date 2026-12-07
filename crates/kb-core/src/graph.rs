//! Reference graph: forward edges, reverse dependents, cycle detection.

use crate::entry::KnowledgeEntry;
use std::collections::{BTreeMap, BTreeSet};

/// All outgoing id-targets of an entry (refs + evidence + superseded_by).
pub fn outgoing_targets(entry: &KnowledgeEntry) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for r in &entry.front.refs {
        out.push((format!("refs:{}", r.rel), r.target.clone()));
    }
    for t in &entry.front.evidence {
        out.push(("evidence".to_string(), t.clone()));
    }
    if let Some(s) = &entry.front.superseded_by {
        out.push(("superseded_by".to_string(), s.clone()));
    }
    out
}

/// Map id -> set of ids that reference it (any edge kind).
pub fn reverse_index(entries: &[KnowledgeEntry]) -> BTreeMap<String, BTreeSet<String>> {
    let mut rev: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in entries {
        if e.id().is_empty() {
            continue;
        }
        for (_, target) in outgoing_targets(e) {
            rev.entry(target).or_default().insert(e.id().to_string());
        }
    }
    rev
}

/// Transitive impact set: all entries (transitively) depending on `id`.
pub fn impact_of(id: &str, entries: &[KnowledgeEntry]) -> BTreeSet<String> {
    let rev = reverse_index(entries);
    let mut seen = BTreeSet::new();
    let mut stack = vec![id.to_string()];
    while let Some(cur) = stack.pop() {
        if let Some(deps) = rev.get(&cur) {
            for d in deps {
                if seen.insert(d.clone()) {
                    stack.push(d.clone());
                }
            }
        }
    }
    seen.remove(id);
    seen
}

/// Detect reference cycles over `refs` edges (evidence edges included).
/// Returns one representative cycle per strongly-connected-ish walk, each as
/// an ordered node list with the start node repeated at the end.
pub fn find_cycles(entries: &[KnowledgeEntry]) -> Vec<Vec<String>> {
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in entries {
        if e.id().is_empty() {
            continue;
        }
        let targets: Vec<String> = outgoing_targets(e)
            .into_iter()
            .map(|(_, t)| t)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        adj.insert(e.id().to_string(), targets);
    }
    let mut cycles = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = Vec::new();
    let mut in_stack: BTreeSet<String> = BTreeSet::new();

    fn dfs(
        node: &str,
        adj: &BTreeMap<String, Vec<String>>,
        visited: &mut BTreeSet<String>,
        stack: &mut Vec<String>,
        in_stack: &mut BTreeSet<String>,
        cycles: &mut Vec<Vec<String>>,
    ) {
        visited.insert(node.to_string());
        stack.push(node.to_string());
        in_stack.insert(node.to_string());
        if let Some(nexts) = adj.get(node) {
            for n in nexts {
                if !adj.contains_key(n.as_str()) {
                    continue; // unknown targets are KB010, not cycles
                }
                if in_stack.contains(n) {
                    let pos = stack.iter().position(|x| x == n).unwrap_or(0);
                    let mut c: Vec<String> = stack[pos..].to_vec();
                    c.push(n.clone());
                    cycles.push(c);
                } else if !visited.contains(n) {
                    dfs(n, adj, visited, stack, in_stack, cycles);
                }
            }
        }
        stack.pop();
        in_stack.remove(node);
    }

    for node in adj.keys().cloned().collect::<Vec<_>>() {
        if !visited.contains(&node) {
            dfs(
                &node,
                &adj,
                &mut visited,
                &mut stack,
                &mut in_stack,
                &mut cycles,
            );
        }
    }
    cycles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::FrontMatter;

    fn entry(id: &str, refs: Vec<(&str, &str)>) -> KnowledgeEntry {
        KnowledgeEntry {
            file: format!("{id}.md"),
            front: FrontMatter {
                id: Some(id.to_string()),
                refs: refs
                    .into_iter()
                    .map(|(rel, target)| crate::entry::EntryRef {
                        rel: rel.to_string(),
                        target: target.to_string(),
                    })
                    .collect(),
                ..Default::default()
            },
            body: String::new(),
        }
    }

    #[test]
    fn detects_cycle() {
        let es = vec![
            entry("A", vec![("requires", "B")]),
            entry("B", vec![("requires", "A")]),
        ];
        let c = find_cycles(&es);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn impact_is_transitive() {
        let es = vec![
            entry("A", vec![]),
            entry("B", vec![("requires", "A")]),
            entry("C", vec![("requires", "B")]),
        ];
        let imp = impact_of("A", &es);
        assert!(imp.contains("B") && imp.contains("C"));
    }
}
