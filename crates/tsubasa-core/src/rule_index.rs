//! Immutable keyword automaton. Match priority is source order, independent of
//! substring position or length. Only the earliest output per state is needed.
use std::collections::{HashMap, VecDeque};

#[derive(Default, Debug)]
struct Node {
    next: HashMap<u8, usize>,
    fail: usize,
    first: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct KeywordIndex(Vec<Node>);

impl Default for KeywordIndex {
    fn default() -> Self { Self(vec![Node::default()]) }
}

impl KeywordIndex {
    pub fn new<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Self {
        let mut nodes = vec![Node::default()];
        for (index, pattern) in patterns.into_iter().enumerate() {
            let mut state = 0;
            for byte in pattern.bytes() {
                state = if let Some(&next) = nodes[state].next.get(&byte) { next } else {
                    let next = nodes.len();
                    nodes.push(Node::default());
                    nodes[state].next.insert(byte, next);
                    next
                };
            }
            nodes[state].first.get_or_insert(index);
        }
        let mut queue: VecDeque<usize> = nodes[0].next.values().copied().collect();
        while let Some(parent) = queue.pop_front() {
            let children: Vec<_> = nodes[parent].next.iter().map(|(&b, &n)| (b, n)).collect();
            for (byte, child) in children {
                let mut fail = nodes[parent].fail;
                while fail != 0 && !nodes[fail].next.contains_key(&byte) { fail = nodes[fail].fail; }
                let fail = nodes[fail].next.get(&byte).copied().unwrap_or(0);
                nodes[child].fail = fail;
                nodes[child].first = match (nodes[child].first, nodes[fail].first) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                queue.push_back(child);
            }
        }
        Self(nodes)
    }

    pub fn first(&self, text: &str) -> Option<usize> {
        let mut state = 0;
        let mut first: Option<usize> = None;
        for byte in text.bytes() {
            while state != 0 && !self.0[state].next.contains_key(&byte) { state = self.0[state].fail; }
            state = self.0[state].next.get(&byte).copied().unwrap_or(0);
            if let Some(index) = self.0[state].first {
                first = Some(first.map_or(index, |old| old.min(index)));
                if first == Some(0) { break; }
            }
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automaton_matches_linear_source_priority() {
        let patterns = ["she", "he", "hers", "his", "x", "aab", "ab", "b", "例"];
        let index = KeywordIndex::new(patterns);
        for text in ["ushers", "hishe", "xaaab", "nothing", "例子", "bxaab", "hehe"] {
            assert_eq!(index.first(text), patterns.iter().position(|p| text.contains(p)));
        }
        // Exhaustive short binary strings exercise overlapping/failure links.
        for n in 0..1024 {
            let text: String = (0..10).map(|i| if n & (1 << i) == 0 { 'a' } else { 'b' }).collect();
            assert_eq!(index.first(&text), patterns.iter().position(|p| text.contains(p)));
        }
    }
}
