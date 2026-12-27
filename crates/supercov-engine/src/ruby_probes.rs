//! What each number a Ruby probe stores proves.
//!
//! The runtime only notes which numbers a phase stored ([`stored`]) and
//! writes them as they are. The plan it ran says what each number means, so the
//! ids, decision vectors and everything they imply are worked out here, once
//! per key and run rather than once per test in the measured process.

use std::collections::{BTreeMap, BTreeSet};

use crate::interned::FastMap;
use crate::ruby_instrumenter::{
    ConditionTree, DerivedLogical, ImpliedPlan, ProbeTarget, RubyProbePlan,
};

/// The numbers of one block share an array in the runtime, a slot each: what a
/// probe has already said in a phase is one array read, which finds the slot
/// filled. The runtime's `BLOCK_BITS`.
pub const RUBY_BLOCK: u64 = 1 << 14;

/// The global a probe hands its number to the first time a phase has it, whose
/// answer fills the slot. One statement and no call: a method took a frame
/// and its lookups, for each statement of each test.
pub const RUBY_HITS: &str = "$__supercov_hits";

const STORED_OPENS: &str = "(::Supercov::P";
const STORED_ENDS: &str = "; true))";

/// Record what `number` says, as an expression that is true.
pub fn stored(number: u64) -> String {
    let slot = format!(
        "::Supercov::P{}[{}]",
        number / RUBY_BLOCK,
        number % RUBY_BLOCK
    );
    format!("({slot} || ({slot} = {RUBY_HITS} << {number}{STORED_ENDS}")
}

/// The first store of `text` as [`stored`] writes it: what comes before it,
/// its number, and what comes after.
pub fn split_stored(text: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = text.split_once(STORED_OPENS)?;
    let (_, rest) = rest.split_once(&format!("{RUBY_HITS} << "))?;
    let (number, after) = rest.split_once(STORED_ENDS)?;
    Some((before, number, after))
}

/// The global Hash of the loops under way, by probe: whether each has entered
/// its body since it was last reached.
pub const RUBY_LOOP_TABLE: &str = "$__supercov_loop";

/// The most conditions of a decision whose every evaluation is numbered.
const NUMBERED_CONDITIONS: usize = 16;

/// What a phase stored.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Stored {
    /// A probe's number, or one of those after it ([`numbers`]).
    Number(u64),
    /// `key:<a digit per condition>:<outcome>`: an evaluation of a decision
    /// whose value the program reads, seen condition by condition: 0 not
    /// evaluated, 1 false, 2 true.
    Evaluation(u64, Vec<u8>, bool),
}

impl Stored {
    /// An evaluation, as the runtime writes it.
    pub fn read_evaluation(text: &str) -> Option<Self> {
        let (key, evaluation) = text.split_once(':')?;
        let (digits, outcome) = evaluation.split_once(':')?;
        let key = key.parse().ok()?;
        let digits = digits
            .bytes()
            .map(|digit| matches!(digit, b'0'..=b'2').then(|| digit - b'0'))
            .collect::<Option<Vec<_>>>()?;
        Some(Self::Evaluation(key, digits, outcome == "1"))
    }

    /// The evaluation the runtime keeps as one number: the decision's own in
    /// the low 32 bits, its outcome above that, then two bits a condition.
    pub fn numbered_evaluation(number: u64) -> Option<Self> {
        let mut conditions = number >> 33;
        let mut digits = Vec::new();
        // A decision has one condition at least.
        loop {
            let digit = (conditions & 3) as u8;
            if digit == 3 {
                return None;
            }
            digits.push(digit);
            conditions >>= 2;
            if conditions == 0 {
                break;
            }
        }
        Some(Self::Evaluation(
            number & u64::from(u32::MAX),
            digits,
            number >> 32 & 1 == 1,
        ))
    }
}

/// How many numbers a probe takes: its own, for what it says first, and one
/// for each other thing it can say.
pub fn numbers(target: &ProbeTarget) -> u64 {
    match target {
        ProbeTarget::Statement { .. }
        | ProbeTarget::Hits { .. }
        | ProbeTarget::Operand { .. }
        | ProbeTarget::Call { .. }
        | ProbeTarget::Truth { .. } => 1,
        ProbeTarget::For { .. }
        | ProbeTarget::Logical { .. }
        | ProbeTarget::Arrival { .. }
        | ProbeTarget::SafeNavigation { .. } => 2,
        ProbeTarget::Try { handlers, .. } => 2 + handlers.len() as u64,
        ProbeTarget::Decision { tree, not, .. } => {
            1 + condition_ends(tree, not).map_or(0, |ends| ends.iter().flatten().flatten().count())
                as u64
        }
    }
}

/// A decision's condition values, as evaluated, and its outcome.
pub type Vector = (Vec<Option<bool>>, bool);

/// Everything one stored number, or one observed id, proves.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Proven {
    pub hits: Vec<String>,
    pub vectors: Vec<(String, Vector)>,
    /// The decision whose condition values do not evaluate to its outcome.
    pub inconsistent: Option<String>,
}

/// The plan, by what its probes store.
pub struct Probes<'a> {
    targets: &'a BTreeMap<u64, ProbeTarget>,
    implied: FastMap<&'a str, &'a ImpliedPlan>,
}

impl<'a> Probes<'a> {
    pub fn new(plan: &'a RubyProbePlan) -> Self {
        Self {
            targets: &plan.probes,
            implied: plan
                .files
                .values()
                .flat_map(|file| &file.implied)
                .map(|(id, implied)| (id.as_str(), implied))
                .collect(),
        }
    }

    /// What storing `stored` proves; `None` when the plan has no such probe.
    pub fn proven(&self, stored: &Stored) -> Option<Proven> {
        let mut proven = Proven::default();
        let mut seen = BTreeSet::new();
        let mut hit = |id: &str| self.expand(id, &mut proven, &mut seen);
        let (key, other) = match stored {
            Stored::Number(number) => {
                let (key, _) = self.targets.range(..=number).next_back()?;
                (*key, (number - key) as usize)
            }
            Stored::Evaluation(key, _, _) => (*key, 0),
        };
        match (self.targets.get(&key)?, other) {
            (ProbeTarget::Statement { id }, 0) => hit(id),
            (ProbeTarget::Hits { ids }, 0) => ids.iter().for_each(|id| hit(id)),
            (ProbeTarget::For { entered, .. }, 0) => hit(entered),
            (ProbeTarget::For { zero, .. }, 1) => hit(zero),
            // Read truthy, then falsy.
            (
                ProbeTarget::Logical {
                    op,
                    short_circuit,
                    evaluated,
                },
                0 | 1,
            ) => hit(if (other == 0) == (op == "or") {
                short_circuit
            } else {
                evaluated
            }),
            (ProbeTarget::Arrival { evaluated, .. }, 0) => hit(evaluated),
            (ProbeTarget::Arrival { short_circuit, .. }, 1) => hit(short_circuit),
            (ProbeTarget::SafeNavigation { called, .. }, 0) => hit(called),
            (ProbeTarget::SafeNavigation { nil, .. }, 1) => hit(nil),
            (ProbeTarget::Try { success, .. }, 0) => hit(success),
            // Raised: past every handler, or taken by one, those before it
            // missed.
            (
                ProbeTarget::Try {
                    raised, handlers, ..
                },
                _,
            ) => {
                hit(raised);
                let missed = match other.checked_sub(2) {
                    None => &handlers[..],
                    Some(taken) => {
                        hit(&handlers.get(taken)?.selected);
                        &handlers[..taken]
                    }
                };
                missed.iter().for_each(|handler| hit(&handler.missed));
            }
            (
                ProbeTarget::Decision {
                    id,
                    width,
                    not,
                    tree,
                    outcome_true,
                    outcome_false,
                    logical,
                    loop_,
                },
                _,
            ) => {
                let (digits, outcome) = match stored {
                    Stored::Evaluation(_, digits, outcome) => (digits.clone(), *outcome),
                    // Its own number is a loop's predicate that ended the
                    // loop before it was entered.
                    Stored::Number(_) if other == 0 => {
                        hit(&loop_.as_ref()?.zero);
                        return Some(proven);
                    }
                    Stored::Number(_) => {
                        let (bits, outcome) = condition_ends(tree, not)?
                            .into_iter()
                            .flatten()
                            .flatten()
                            .nth(other - 1)?;
                        let digits = (0..*width)
                            .map(|index| (bits >> (2 * index) & 3) as u8)
                            .collect();
                        (digits, outcome)
                    }
                };
                let values = (0..*width)
                    .map(|index| match digits.get(index) {
                        Some(1) => Some(not[index]),
                        Some(2) => Some(!not[index]),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                if evaluate(tree, &values) != Some(outcome) {
                    proven.inconsistent = Some(id.clone());
                    return Some(proven);
                }
                hit(if outcome { outcome_true } else { outcome_false });
                logical
                    .iter()
                    .filter_map(|logical| alternative(logical, &values))
                    .for_each(|id| hit(id));
                if let Some(loop_) = loop_.as_ref().filter(|loop_| loop_.until != outcome) {
                    hit(&loop_.entered);
                }
                proven.vectors.push((id.clone(), (values, outcome)));
            }
            _ => return None,
        }
        Some(proven)
    }

    /// What observing `id` proves: itself, and all it implies.
    pub fn implied_by(&self, id: &str) -> Proven {
        let mut proven = Proven::default();
        self.expand(id, &mut proven, &mut BTreeSet::new());
        proven
    }

    fn expand(&self, id: &str, proven: &mut Proven, seen: &mut BTreeSet<String>) {
        if !seen.insert(id.to_owned()) {
            return;
        }
        proven.hits.push(id.to_owned());
        let Some(implied) = self.implied.get(id) else {
            return;
        };
        implied
            .hits
            .iter()
            .for_each(|other| self.expand(other, proven, seen));
        implied.decisions.iter().for_each(|decision| {
            proven.vectors.push((
                decision.id.clone(),
                (vec![Some(decision.value)], decision.value),
            ));
            self.expand(&decision.outcome, proven, seen);
        });
    }
}

/// The alternative of a `&&` or `||` inside a decision that `values` took:
/// none where the evaluation never reached it.
fn alternative<'l>(logical: &'l DerivedLogical, values: &[Option<bool>]) -> Option<&'l String> {
    let any = |leaves: &[usize]| leaves.iter().any(|leaf| values[*leaf].is_some());
    if any(&logical.operand_leaves) {
        Some(&logical.evaluated)
    } else {
        any(&logical.previous_leaves).then_some(&logical.short_circuit)
    }
}

/// The value a decision's conditions evaluate to, left to right; `None` when
/// one it needs was not seen.
fn evaluate(tree: &ConditionTree, values: &[Option<bool>]) -> Option<bool> {
    match tree {
        ConditionTree::Leaf(index) => values[*index],
        ConditionTree::Node { op, items, negate } => {
            let ends = op == "or";
            // The first that ends it, or that was not seen.
            items
                .iter()
                .map(|item| evaluate(item, values))
                .find(|value| *value != Some(!ends))
                .map_or(Some(ends == *negate), |value| {
                    value.map(|_| ends != *negate)
                })
        }
    }
}

/// Where a condition's value decides the whole decision: the evaluation it
/// ends, by whether the condition read true or false.
pub type ConditionEnds = [Option<(u64, bool)>; 2];

/// Each condition's ends, `[when false, when true]`, when every condition is
/// reached with one set of values before it: its own value then names the
/// whole evaluation. `None` where one is reached in more ways than one --
/// `(a || b) && c` reaches `c` through either -- or there are too many.
pub fn condition_ends(tree: &ConditionTree, not: &[bool]) -> Option<Vec<ConditionEnds>> {
    if not.len() > NUMBERED_CONDITIONS {
        return None;
    }
    let [falsy, truthy] = paths(tree, not, vec![0])?;
    let outcomes = falsy
        .into_iter()
        .map(|bits| (bits, false))
        .chain(truthy.into_iter().map(|bits| (bits, true)));
    let mut ends = vec![[None, None]; not.len()];
    // An evaluation ends at the last condition it saw.
    outcomes.for_each(|(bits, outcome)| {
        let last = (63 - bits.leading_zeros() as usize) / 2;
        ends[last][usize::from(bits >> (2 * last) == 2)] = Some((bits, outcome));
    });
    Some(ends)
}

/// The evaluations of `tree` from each of `reached`, by the value it gives.
fn paths(tree: &ConditionTree, not: &[bool], reached: Vec<u64>) -> Option<[Vec<u64>; 2]> {
    match tree {
        ConditionTree::Leaf(index) => {
            let [before] = reached[..] else { return None };
            let read = |digit: u64| vec![before | digit << (2 * index)];
            Some(if not[*index] {
                [read(2), read(1)]
            } else {
                [read(1), read(2)]
            })
        }
        ConditionTree::Node { op, items, negate } => {
            let ends = usize::from(op == "or");
            let mut ended = Vec::new();
            let mut onward = reached;
            items.iter().try_for_each(|item| {
                let mut values = paths(item, not, std::mem::take(&mut onward))?;
                ended.append(&mut values[ends]);
                onward = std::mem::take(&mut values[1 - ends]);
                Some(())
            })?;
            let mut values = [Vec::new(), Vec::new()];
            values[ends ^ usize::from(*negate)] = ended;
            values[(1 - ends) ^ usize::from(*negate)] = onward;
            Some(values)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ruby_instrumenter::{RUBY_PROBE_PLAN_VERSION, build_ruby_obligations};

    /// The plan of one file, its probes numbered from 0.
    fn plan(source: &str) -> RubyProbePlan {
        let mut next = 0;
        let file = build_ruby_obligations("lib/a.rb", source.as_bytes(), &mut next).unwrap();
        RubyProbePlan {
            version: RUBY_PROBE_PLAN_VERSION,
            root: "/project".into(),
            receiver: "$__supercov".into(),
            files: [("lib/a.rb".to_owned(), file.plan)].into(),
            probes: file.probes,
            ractors: false,
        }
    }

    /// The first probe `which` picks, and its number.
    fn probe(plan: &RubyProbePlan, which: impl Fn(&ProbeTarget) -> bool) -> u64 {
        *plan
            .probes
            .iter()
            .find(|(_, target)| which(target))
            .unwrap()
            .0
    }

    /// The last part of each id a number proves.
    fn suffixes(plan: &RubyProbePlan, number: u64) -> Option<Vec<String>> {
        let proven = Probes::new(plan).proven(&Stored::Number(number))?;
        assert_eq!(proven.inconsistent, None);
        Some(
            proven
                .hits
                .iter()
                .map(|id| id.rsplit(':').next().unwrap().to_owned())
                .filter(|suffix| suffix.len() < 24)
                .collect(),
        )
    }

    #[test]
    fn each_number_of_a_probe_proves_one_thing_it_can_say() {
        let plan = plan(
            "for i in xs do\n  p i\nend\nx = a || b\ny = a && b\nh[1] ||= 2\nz = q&.r\nbegin\n  m\nrescue A\n  1\nrescue B\n  2\nend\ndef e; end\n",
        );
        type Which<'a> = &'a dyn Fn(&ProbeTarget) -> bool;
        let cases: [(Which, &[&[&str]]); 6] = [
            (
                &|target| matches!(target, ProbeTarget::For { .. }),
                &[&["entered"], &["zero"]],
            ),
            (
                &|target| matches!(target, ProbeTarget::Logical { op, .. } if op == "or"),
                &[&["short-circuit"], &["evaluated"]],
            ),
            (
                &|target| matches!(target, ProbeTarget::Logical { op, .. } if op == "and"),
                &[&["evaluated"], &["short-circuit"]],
            ),
            (
                &|target| matches!(target, ProbeTarget::Arrival { .. }),
                &[&["evaluated"], &["short-circuit"]],
            ),
            (
                &|target| matches!(target, ProbeTarget::SafeNavigation { .. }),
                &[&["called"], &["nil"]],
            ),
            (
                &|target| matches!(target, ProbeTarget::Try { .. }),
                &[
                    &["success"],
                    &["raised", "missed", "missed"],
                    &["raised", "selected"],
                    &["raised", "selected", "missed"],
                ],
            ),
        ];
        for (which, proves) in cases {
            let key = probe(&plan, which);
            assert_eq!(numbers(&plan.probes[&key]), proves.len() as u64);
            for (offset, proves) in proves.iter().enumerate() {
                assert_eq!(suffixes(&plan, key + offset as u64).unwrap(), *proves);
            }
        }
        // An empty method's entry, whose id is a function's.
        let hits = probe(&plan, |target| matches!(target, ProbeTarget::Hits { .. }));
        let proven = Probes::new(&plan).proven(&Stored::Number(hits)).unwrap();
        assert!(proven.hits[0].starts_with("rb:function:"));
        // Past the last probe's numbers there is nothing.
        let (last, target) = plan.probes.iter().next_back().unwrap();
        assert_eq!(suffixes(&plan, last + numbers(target)), None);
        let try_ = probe(&plan, |target| matches!(target, ProbeTarget::Try { .. }));
        let mut alone = plan.clone();
        alone.probes.retain(|key, _| *key == try_);
        assert_eq!(suffixes(&alone, try_ + 4), None);
        assert_eq!(suffixes(&alone, try_ - 1), None);
    }

    #[test]
    fn a_decisions_numbers_are_its_evaluations_in_order() {
        let source = plan("x = 1 if a && (b || !c)\n");
        let key = probe(&source, |target| {
            matches!(target, ProbeTarget::Decision { .. })
        });
        // One for the probe, and an end for each value of each condition but
        // `a` true and `b` false, which go on.
        assert_eq!(numbers(&source.probes[&key]), 5);
        let probes = Probes::new(&source);
        let seen = (1..5)
            .map(|offset| {
                let proven = probes.proven(&Stored::Number(key + offset)).unwrap();
                let (_, vector) = proven.vectors.into_iter().next().unwrap();
                (vector, suffixes(&source, key + offset).unwrap())
            })
            .collect::<Vec<_>>();
        let (yes, no) = (Some(true), Some(false));
        let short = "short-circuit";
        assert_eq!(
            seen,
            [
                (
                    (vec![no, None, None], false),
                    vec!["false".to_owned(), short.into()]
                ),
                (
                    (vec![yes, yes, None], true),
                    vec!["true".to_owned(), short.into(), "evaluated".into()]
                ),
                (
                    (vec![yes, no, yes], true),
                    vec!["true".to_owned(), "evaluated".into(), "evaluated".into()]
                ),
                (
                    (vec![yes, no, no], false),
                    vec!["false".to_owned(), "evaluated".into(), "evaluated".into()]
                ),
            ]
        );
        // No loop ends before it is entered here, and a number past the last
        // evaluation is none.
        assert_eq!(probes.proven(&Stored::Number(key)), None);
        assert_eq!(probes.proven(&Stored::Number(key + 5)), None);
    }

    #[test]
    fn a_loops_predicate_says_when_the_loop_is_entered_or_was_not() {
        for (source, enters) in [("p 1 while a\n", "true"), ("p 1 until a\n", "false")] {
            let plan = plan(source);
            let key = probe(&plan, |target| {
                matches!(target, ProbeTarget::Decision { .. })
            });
            assert_eq!(suffixes(&plan, key).unwrap(), ["zero"]);
            let entered = (1..3)
                .filter(|offset| {
                    suffixes(&plan, key + offset)
                        .unwrap()
                        .contains(&"entered".to_owned())
                })
                .map(|offset| suffixes(&plan, key + offset).unwrap()[0].clone())
                .collect::<Vec<_>>();
            assert_eq!(entered, [enters], "{source}");
        }
    }

    #[test]
    fn a_decision_reached_in_more_ways_than_it_has_numbers_is_written_out() {
        let wide = format!("x = 1 if {}\n", vec!["a"; 17].join(" && "));
        for source in ["x = 1 if (a || b) && c\n", &wide] {
            let plan = plan(source);
            let key = probe(&plan, |target| {
                matches!(target, ProbeTarget::Decision { .. })
            });
            assert_eq!(numbers(&plan.probes[&key]), 1);
            assert_eq!(suffixes(&plan, key + 1), None);
        }
        let plan = plan("x = 1 if (a || b) && c\n");
        let key = probe(&plan, |target| {
            matches!(target, ProbeTarget::Decision { .. })
        });
        let probes = Probes::new(&plan);
        let written = |digits: &str, outcome: u8| {
            let text = format!("{key}:{digits}:{outcome}");
            probes
                .proven(&Stored::read_evaluation(&text).unwrap())
                .unwrap()
        };
        let proven = written("122", 1);
        assert_eq!(
            proven.vectors[0].1,
            (vec![Some(false), Some(true), Some(true)], true)
        );
        // Values that do not give the outcome, or do not decide it.
        for (digits, outcome) in [("122", 0), ("100", 0), ("22", 1)] {
            let proven = written(digits, outcome);
            assert!(proven.inconsistent.is_some() && proven.hits.is_empty());
        }
    }

    /// Two things a hit implies may imply a third: it is proven once.
    #[test]
    fn what_is_implied_twice_is_proven_once() {
        let mut plan = plan("p 1\n");
        let implies = |ids: &[&str]| ImpliedPlan {
            hits: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..Default::default()
        };
        let file = plan.files.get_mut("lib/a.rb").unwrap();
        file.implied = [
            ("a".to_owned(), implies(&["b", "c"])),
            ("b".to_owned(), implies(&["d"])),
            ("c".to_owned(), implies(&["d"])),
        ]
        .into();
        assert_eq!(
            Probes::new(&plan).implied_by("a").hits,
            ["a", "b", "d", "c"]
        );
    }

    #[test]
    fn an_evaluation_is_read_only_as_it_is_written() {
        assert_eq!(
            Stored::read_evaluation("7:120:1"),
            Some(Stored::Evaluation(7, vec![1, 2, 0], true))
        );
        for text in ["", "x:1:1", "7", "7:3:1", "7:1"] {
            assert_eq!(Stored::read_evaluation(text), None, "{text}");
        }
    }

    #[test]
    fn a_store_is_found_only_as_it_is_written() {
        let text = format!("a {}; b", stored(RUBY_BLOCK + 2));
        let number = (RUBY_BLOCK + 2).to_string();
        assert_eq!(split_stored(&text), Some(("a ", &*number, "; b")));
        for text in [
            "a; b",
            "(::Supercov::P1[2] = nil)",
            "(::Supercov::P1[2] = $__supercov_hits << 9",
        ] {
            assert_eq!(split_stored(text), None, "{text}");
        }
    }

    #[test]
    fn values_a_mutant_would_give_take_one_number_and_prove_nothing() {
        let truth = ProbeTarget::Truth {
            site: "s".into(),
            kinds: Vec::new(),
        };
        assert_eq!(numbers(&truth), 1);
        let mut plan = plan("x\n");
        plan.probes.insert(9, truth);
        assert_eq!(suffixes(&plan, 9), None);
    }
}
