//! What each number a Ruby probe stores proves.
//!
//! The runtime only notes which numbers a phase stored ([`RUBY_HIT_TABLE`]) and
//! writes them as they are. The plan it ran says what each number means, so the
//! ids, decision vectors and everything they imply are worked out here, once
//! per key and run rather than once per test in the measured process.

use std::collections::{BTreeMap, BTreeSet};

use crate::interned::FastMap;
use crate::ruby_instrumenter::{
    ConditionTree, DerivedLogical, ImpliedPlan, ProbeTarget, RubyProbePlan,
};

/// The global Hash a probe that only says "this happened" stores into: one
/// instruction and no call, where a method took a frame and its lookups.
pub const RUBY_HIT_TABLE: &str = "$__supercov_hit";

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
        let mut parts = text.split(':');
        let key = parts.next()?.parse().ok()?;
        let digits = parts
            .next()?
            .bytes()
            .map(|digit| matches!(digit, b'0'..=b'2').then(|| digit - b'0'))
            .collect::<Option<Vec<_>>>()?;
        Some(Self::Evaluation(key, digits, parts.next()? == "1"))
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
            for item in items {
                if evaluate(item, values)? == ends {
                    return Some(ends != *negate);
                }
            }
            Some(ends == *negate)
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
    for (bits, outcome) in outcomes {
        let last = (63 - bits.leading_zeros() as usize) / 2;
        ends[last][usize::from(bits >> (2 * last) == 2)] = Some((bits, outcome));
    }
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
            for item in items {
                let mut values = paths(item, not, onward)?;
                ended.append(&mut values[ends]);
                onward = std::mem::take(&mut values[1 - ends]);
            }
            let mut values = [Vec::new(), Vec::new()];
            values[ends ^ usize::from(*negate)] = ended;
            values[(1 - ends) ^ usize::from(*negate)] = onward;
            Some(values)
        }
    }
}
