//! Hint labels: short key sequences for the things a reader can act on.
//!
//! Ported from rho-browser's content script, which ports VimFx's n-ary
//! Huffman labels: a larger target gets a shorter label, and no label is
//! a prefix of another, so typing a full label picks exactly one target.

/// The keys labels are made of, in order of preference: VimFx's defaults,
/// as rho-browser uses them.
pub const HINT_CHARS: &str = "fjdkslaghrueiwoncmv";

enum Tree {
    Leaf { index: usize, weight: f64 },
    Branch { children: Vec<Tree>, weight: f64 },
}

impl Tree {
    fn weight(&self) -> f64 {
        match self {
            Tree::Leaf { weight, .. } | Tree::Branch { weight, .. } => *weight,
        }
    }

    fn branch(children: Vec<Tree>) -> Tree {
        let weight = children.iter().map(Tree::weight).sum();
        Tree::Branch { children, weight }
    }

    /// The last child added is the heaviest; it takes the first key.
    fn assign(&self, alphabet: &[char], prefix: &str, labels: &mut [String]) {
        match self {
            Tree::Leaf { index, .. } => labels[*index] = prefix.to_owned(),
            Tree::Branch { children, .. } => {
                for (key, child) in alphabet.iter().zip(children.iter().rev()) {
                    child.assign(alphabet, &format!("{prefix}{key}"), labels);
                }
            }
        }
    }
}

/// One label per weight, index for index. Weights are target sizes (for
/// example areas in px); a heavier target gets a label no longer than a
/// lighter one's.
pub fn hint_labels(weights: &[f64]) -> Vec<String> {
    let alphabet: Vec<char> = HINT_CHARS.chars().collect();
    let mut labels = vec![String::new(); weights.len()];
    if let Some(tree) = hint_tree(weights, alphabet.len()) {
        // A lone target still needs a key, so it hangs under a branch.
        let tree = match tree {
            leaf @ Tree::Leaf { .. } => Tree::branch(vec![leaf]),
            branch => branch,
        };
        tree.assign(&alphabet, "", &mut labels);
    }
    labels
}

fn hint_tree(weights: &[f64], branches: usize) -> Option<Tree> {
    let mut sorted: Vec<Tree> = weights
        .iter()
        .enumerate()
        .map(|(index, &weight)| Tree::Leaf {
            index,
            weight: weight.max(1.0),
        })
        .collect();
    match sorted.len() {
        0 => return None,
        1 => return sorted.pop(),
        _ => {}
    }
    // Heaviest first, so the lightest are popped off the end.
    sorted.sort_by(|a, b| b.weight().total_cmp(&a.weight()));
    let points_count = (sorted.len() - 1).div_ceil(branches - 1);
    let padding = 1 + (branches - 1) * points_count - sorted.len();

    // Branches built so far, lightest first; `next_point` is the lightest
    // not yet taken into a parent.
    let mut points: std::collections::VecDeque<Tree> = std::collections::VecDeque::new();
    let mut built = 0;
    if padding > 0 {
        let children = (0..branches - padding)
            .filter_map(|_| sorted.pop())
            .collect();
        points.push_back(Tree::branch(children));
        built = 1;
    }
    while built < points_count {
        let mut children = Vec::with_capacity(branches);
        for _ in 0..branches {
            let take_point = match (points.front(), sorted.last()) {
                (Some(point), Some(element)) => point.weight() <= element.weight(),
                (Some(_), None) => true,
                (None, _) => false,
            };
            let lowest = if take_point {
                points.pop_front()
            } else {
                sorted.pop()
            };
            children.push(lowest.expect("the tree has exactly enough nodes"));
        }
        points.push_back(Tree::branch(children));
        built += 1;
    }
    points.pop_back()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_prefix_free(labels: &[String]) -> bool {
        labels.iter().enumerate().all(|(i, a)| {
            labels
                .iter()
                .enumerate()
                .all(|(j, b)| i == j || !b.starts_with(a.as_str()))
        })
    }

    #[test]
    fn a_lone_target_gets_the_first_key() {
        assert_eq!(hint_labels(&[10.0]), vec!["f"]);
    }

    #[test]
    fn few_targets_get_one_key_each_heaviest_first() {
        // Index 1 is the largest, so it gets `f`; then index 2, then 0.
        assert_eq!(hint_labels(&[1.0, 300.0, 20.0]), vec!["d", "f", "j"]);
    }

    #[test]
    fn many_targets_get_prefix_free_labels_and_big_ones_stay_short() {
        // 19 keys: 40 targets cannot all have one key.
        let mut weights: Vec<f64> = (0..40).map(|i| 10.0 + i as f64).collect();
        weights[7] = 1_000_000.0;
        let labels = hint_labels(&weights);
        assert!(is_prefix_free(&labels), "{labels:?}");
        assert!(labels.iter().all(|label| !label.is_empty()));
        assert_eq!(labels[7].len(), 1, "{labels:?}");
        let longest = labels.iter().map(String::len).max().unwrap();
        assert_eq!(longest, 2, "{labels:?}");
        let mut unique = labels.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), labels.len());
    }

    #[test]
    fn exactly_the_alphabet_fills_one_level() {
        let labels = hint_labels(&vec![5.0; HINT_CHARS.len()]);
        assert!(labels.iter().all(|label| label.len() == 1), "{labels:?}");
        let twenty = hint_labels(&vec![5.0; HINT_CHARS.len() + 1]);
        assert!(is_prefix_free(&twenty), "{twenty:?}");
        assert_eq!(
            twenty.iter().filter(|label| label.len() == 2).count(),
            2,
            "{twenty:?}"
        );
    }
}
