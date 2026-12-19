//! Categorical shadow experiment. No filesystem, prompts in state, or hint channel.
//! Bit order: investigate, implement, verify, review, explain, deliver.
const N: usize = 6;
const MASK: u8 = (1 << N) - 1;
const HOUR: i64 = 3600;

/// Return direct word matches and a broader phrase-based interpretation.
/// Reject ambiguous input instead of treating quoted or conditional steps as requests.
pub(crate) fn classify(text: &str) -> Option<[u8; 2]> {
    // Clients can frame a single message with blank lines. Bound the raw
    // input before trimming and never join multiple instructions.
    if text.len() > 2048 || text.chars().count() > 512 {
        return None;
    }
    let text = text.trim();
    if text.contains([
        '<', '>', '"', '“', '”', '\x60', '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}',
        '\u{2029}',
    ]) {
        return None;
    }
    let clean = text.to_lowercase().replace('’', "'");
    let words: Vec<_> = clean
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty()
        || words.iter().any(|w| {
            w.starts_with('\'')
                || w.ends_with('\'')
                || w.ends_with("n't")
                || matches!(
                    *w,
                    "developer"
                        | "tool"
                        | "agent"
                        | "automation"
                        | "user"
                        | "dont"
                        | "stop"
                        | "except"
                        | "hypothetically"
                )
        })
        || words.iter().any(|w| {
            matches!(
                *w,
                "unless"
                    | "if"
                    | "said"
                    | "says"
                    | "quoted"
                    | "example"
                    | "assistant"
                    | "system"
                    | "synthetic"
                    | "fixture"
                    | "ignore"
            )
        })
    {
        return None;
    }
    let (mut direct, mut broad) = (0u8, 0u8);
    for (i, w) in words.iter().enumerate() {
        // A trailing exclusion cannot authorize or add another intent.
        if *w == "without" && direct | broad != 0 {
            break;
        }
        if matches!(
            *w,
            "no" | "not"
                | "never"
                | "don't"
                | "without"
                | "skip"
                | "avoid"
                | "only"
                | "instead"
                | "cannot"
                | "can't"
                | "before"
        ) {
            return None;
        }
        direct |= match *w {
            "search" | "find" | "research" | "investigate" | "locate" => 1,
            "implement" | "fix" | "build" | "edit" | "add" | "update" | "refactor" => 2,
            "test" | "tests" | "verify" | "validate" | "benchmark" => 4,
            "review" | "audit" | "inspect" => 8,
            "explain" | "describe" | "why" => 16,
            "commit" | "push" | "release" | "deploy" | "merge" | "publish" => 32,
            _ => 0,
        };
        let next = words.get(i + 1).copied().unwrap_or("");
        broad |= match (*w, next) {
            ("look", "into") | ("dig", "into") | ("track", "down") | ("where", "is") => 1,
            ("wire", "up")
            | ("clean", "up")
            | ("set", "up")
            | ("repair" | "rewrite" | "patch", _) => 2,
            ("run", "checks")
            | ("prove", "it")
            | ("double", "check")
            | ("regression" | "reproduce" | "validation", _) => 4,
            ("take", "stock") | ("look", "over") | ("critique" | "assess", _) => 8,
            ("walk" | "talk", "me") | ("how", "does") | ("summarize", _) => 16,
            ("ship" | "rollout", _) | ("roll", "out") => 32,
            _ => 0,
        };
    }
    Some([direct, direct | broad])
}

struct Counts<const K: usize> {
    total: [u32; K],
    by_intent: [[u32; K]; N],
}
impl<const K: usize> Default for Counts<K> {
    fn default() -> Self {
        Self {
            total: [0; K],
            by_intent: [[0; K]; N],
        }
    }
}
impl<const K: usize> Counts<K> {
    fn pick(&self, mask: u8) -> Option<usize> {
        if self.total.iter().sum::<u32>() < 4 {
            return None;
        }
        let mut score = [0.; K];
        let mut support = 0;
        for (j, row) in self.by_intent.iter().enumerate() {
            if mask & (1 << j) == 0 {
                continue;
            }
            let n = row.iter().sum::<u32>();
            if n == 0 {
                continue;
            }
            support += 1;
            for i in 0..K {
                score[i] += row[i] as f64 / (n + 4) as f64
            }
        }
        if support == 0 {
            score = self.total.map(f64::from)
        }
        let best = score.iter().copied().fold(0., f64::max);
        let mut top = score
            .iter()
            .enumerate()
            .filter_map(|(i, &v)| (v == best).then_some(i));
        let first = top.next()?;
        top.next().is_none().then_some(first)
    }
    fn learn(&mut self, mask: u8, target: usize) {
        self.total[target] += 1;
        for (i, row) in self.by_intent.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                row[target] += 1
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Study {
    // Frequency, priority keyword, all keywords, and phrase expansion.
    action: [Counts<4>; 4],
    follow: Counts<N>,
    pub requests: u32,
    pub combined: u32,
    pub expanded: u32,
    pub first: u32,
    pub scored: [u32; 4],
    pub hits: [u32; 4],
    pub common: u32,
    pub common_hits: [u32; 4],
    pub pairs: u32,
    pub base_matched: u32,
    pub paired: u32,
    pub paired_matched: u32,
    pub issued: u32,
    pub settled: u32,
    pub matched: u32,
    pub ahead_scored: u32,
    pub ahead_hits: u32,
    pub ahead_base_hits: u32,
    pub passed: u32,
    pub failed: u32,
    pub corrections: u32,
}

#[derive(Default)]
pub(crate) struct Stream {
    pending: Option<Pending>,
}
struct Pending {
    at: i64,
    mask: u8,
    follow: Option<usize>,
    baseline: Option<usize>,
    contexts: [u8; 4],
    action: [Option<usize>; 4],
    ahead: Option<(usize, usize)>,
    next_action: Option<(usize, usize)>,
    first: bool,
    checked: bool,
    steps: u8,
}

impl Study {
    pub fn request(&mut self, stream: &mut Stream, at: i64, labels: [u8; 2], correction: bool) {
        let [literal, mask] = labels;
        if correction {
            if let Some(p) = stream.pending.take()
                && (0..=HOUR).contains(&at.saturating_sub(p.at))
            {
                self.corrections += 1;
            }
            return;
        }
        if mask == 0 || mask & !MASK != 0 || literal & mask != literal {
            stream.pending = None;
            return;
        }
        let mut ahead = None;
        if let Some(p) = stream.pending.take()
            && (0..=HOUR).contains(&at.saturating_sub(p.at))
        {
            self.pairs += 1;
            ahead = p.next_action;
            if let Some(choice) = p.follow {
                self.settled += 1;
                if let Some(base) = p.baseline {
                    self.paired += 1;
                    self.base_matched += u32::from(mask & (1 << base) != 0);
                    self.paired_matched += u32::from(mask & (1 << choice) != 0);
                }
                self.matched += u32::from(mask & (1 << choice) != 0);
            }
            for i in 0..N {
                if mask & (1 << i) != 0 {
                    self.follow.learn(p.mask, i);
                }
            }
        }
        self.requests += 1;
        self.combined += u32::from(mask.count_ones() > 1);
        self.expanded += u32::from(mask != literal);
        let follow = if self.pairs >= 4 {
            self.follow.pick(mask)
        } else {
            None
        };
        self.issued += u32::from(follow.is_some());
        let contexts = [0, literal.isolate_lowest_one(), literal, mask];
        let action = std::array::from_fn(|i| self.action[i].pick(contexts[i]));
        stream.pending = Some(Pending {
            at,
            mask,
            follow,
            baseline: self.follow.pick(0),
            contexts,
            action,
            ahead,
            next_action: follow.and_then(|i| self.action[3].pick(1 << i).zip(action[0])),
            first: false,
            checked: false,
            steps: 0,
        });
    }

    pub fn operation(&mut self, stream: &mut Stream, at: i64, op: usize, outcome: Option<bool>) {
        let Some(p) = stream.pending.as_mut() else {
            return;
        };
        if op >= 4 || !(0..=HOUR).contains(&at.saturating_sub(p.at)) {
            stream.pending = None;
            return;
        }
        if p.steps >= 6 || at.saturating_sub(p.at) > 300 {
            return;
        }
        p.steps += 1;
        if !p.first {
            p.first = true;
            self.first += 1;
            if let Some((pred, base)) = p.ahead {
                self.ahead_scored += 1;
                self.ahead_hits += u32::from(pred == op);
                self.ahead_base_hits += u32::from(base == op);
            }
            let common = p.action.iter().all(Option::is_some);
            self.common += u32::from(common);
            for (i, choice) in p.action.iter().enumerate() {
                self.action[i].learn(p.contexts[i], op);
                self.common_hits[i] += u32::from(common && *choice == Some(op));
                if let Some(pred) = choice {
                    self.scored[i] += 1;
                    self.hits[i] += u32::from(*pred == op);
                }
            }
        }
        if op == 3
            && !p.checked
            && let Some(pass) = outcome
        {
            self.passed += u32::from(pass);
            self.failed += u32::from(!pass);
            p.checked = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_are_bounded_and_conservative() {
        assert_eq!(classify("review, fix and run checks"), Some([10, 14]));
        assert_eq!(classify("fix without release"), Some([2, 2]));
        assert_eq!(classify("look into it and roll out"), Some([0, 33]));
        for t in [
            "don't push",
            "don’t ship",
            "if tests pass, publish",
            "‘",
            "developer: push",
            "'deploy now'",
            "assistant: review",
            "fix\nship",
            &"x".repeat(513),
        ] {
            assert_eq!(classify(t), None, "{t}");
        }
    }

    #[test]
    fn outer_whitespace_preserves_labels_and_abstentions() {
        for edge in ["\n", "\r\n", " \t", "\u{2003}", "\n\n"] {
            for input in [
                "find",
                "fix and review",
                "run checks",
                "ship",
                "describe",
                "don't deploy",
                "assistant: edit",
                "if ready, merge",
                "unrecognized",
                "",
            ] {
                assert_eq!(classify(&format!("{edge}{input}{edge}")), classify(input));
            }
        }
        for sep in [
            "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            assert_eq!(classify(&format!("\nreview{sep}publish\n")), None);
        }
        assert_eq!(classify(&format!("{}fix", "\n".repeat(510))), None);
    }

    #[test]
    fn multi_label_transitions_do_not_inflate_warmup() {
        let mut s = Study::default();
        let mut t = Stream::default();
        for i in 0..4 {
            s.request(&mut t, i, [63, 63], false);
        }
        assert_eq!((s.pairs, s.issued, s.combined), (3, 0, 4));
        s.request(&mut t, 4, [2, 2], false);
        s.request(&mut t, 5, [2, 6], false);
        assert_eq!(
            (s.issued, s.matched, s.base_matched, s.expanded),
            (2, 1, 1, 1)
        );
    }

    #[test]
    fn forecasts_are_frozen_before_actions_and_before_the_next_prompt() {
        let mut s = Study::default();
        let mut t = Stream::default();
        for i in 0..7 {
            s.request(&mut t, i, [1, 1], false);
            s.operation(&mut t, i, 1, None);
            s.operation(&mut t, i, 2, None);
        }
        assert_eq!((s.first, s.scored, s.hits), (7, [3; 4], [3; 4]));
        assert_eq!((s.ahead_scored, s.ahead_hits, s.ahead_base_hits), (2, 2, 2));
        assert_eq!((s.issued, s.settled, s.matched), (3, 2, 2));
        s.request(&mut t, 7, [2, 2], false);
        s.operation(&mut t, 7, 2, None);
        assert_eq!((s.ahead_scored, s.ahead_hits, s.matched), (3, 2, 2));
    }

    #[test]
    fn evidence_requires_a_result_and_expires() {
        let mut s = Study::default();
        let mut t = Stream::default();
        for i in [10, 20, 30, 40, 50, 60] {
            s.request(&mut t, i, [4, 4], false);
            match i {
                10 => s.operation(&mut t, i, 3, None),
                20 => s.operation(&mut t, i + 301, 3, Some(true)),
                30 => s.operation(&mut t, i - 1, 3, Some(true)),
                40 => {
                    for _ in 0..6 {
                        s.operation(&mut t, i, 2, None);
                    }
                }
                50 => s.operation(&mut t, i, 3, Some(false)),
                _ => {}
            }
            if i >= 40 {
                s.operation(&mut t, i, 3, Some(true));
            }
        }
        assert_eq!((s.passed, s.failed), (1, 1));
        s.request(&mut t, 61, [0, 0], true);
        s.request(&mut t, 62, [0, 0], true);
        assert_eq!(s.corrections, 1);
    }

    #[test]
    fn controls_train_only_on_their_own_inputs() {
        let mut s = Study::default();
        let mut t = Stream::default();
        for i in 0..6 {
            s.request(&mut t, i, [3, 7], false);
            s.operation(&mut t, i, 1, None);
        }
        assert_eq!(s.action[1].by_intent[1][1], 0);
        assert_eq!(s.action[2].by_intent[1][1], 6);
        assert_eq!(s.action[2].by_intent[2][1], 0);
        assert_eq!(s.action[3].by_intent[2][1], 6);
        assert_eq!((s.common, s.common_hits), (2, [2; 4]));
    }

    #[test]
    fn bad_labels_gaps_and_ties_abstain() {
        let mut s = Study::default();
        let mut t = Stream::default();
        for i in 0..5 {
            s.request(&mut t, i * 3601, [1, 1], false);
            s.operation(&mut t, i * 3601, i as usize % 2, None);
        }
        assert_eq!((s.pairs, s.scored), (0, [0; 4]));
        for bad in [[1, 2], [0, 0], [0, 64]] {
            s.request(&mut t, 15000, bad, false);
        }
        assert_eq!(s.requests, 5);
        assert!(t.pending.is_none());
    }
}
