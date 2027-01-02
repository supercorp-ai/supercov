//! Which process does what next while a suite's mutants are tested, and what
//! comes of it. Nothing here starts a process or waits for one.
//!
//! First the tests run without a mutant, in shares, for what they need and
//! whether they pass. Then each mutant runs the tests that reached it, the
//! quick ones first, until one fails. That it failed counts once the same
//! tests are known to pass in the same order without the mutant: where
//! nothing says so yet, a run without one does. A failure from a test
//! that did not itself run the changed code must also repeat.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

/// A test of the suite, in the suite's order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Listed {
    /// The test class it is in, by a number.
    pub(super) class: u32,
    /// How long it took when the run was measured, in milliseconds.
    pub(super) expected: f64,
}

/// A mutant, as far as this suite is about it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Wanted {
    /// Which it is in the pass.
    pub(super) mutant: usize,
    /// Whether it has a file of its own.
    pub(super) own_file: bool,
    /// Whether its code also runs before any test does, as what makes a
    /// test's data does: a fork of the loaded suite has done that already.
    pub(super) before_tests: bool,
    pub(super) candidates: Vec<usize>,
    /// Those of them that did not run its code themselves.
    pub(super) others: HashSet<usize>,
}

/// What the pass allows a process.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) workers: usize,
    /// The turns of loops a test may take beyond 20 times what it takes.
    pub(super) turns: u64,
    /// How long the tests may take before anything is known of them.
    pub(super) seconds: u64,
}

/// A number for a list of tests, which a process is told of once.
pub(super) type ListId = usize;

/// Something for a process to do.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Job {
    pub(super) list: ListId,
    pub(super) mutant: Option<usize>,
    /// The last test to run, if not the list's.
    pub(super) until: Option<usize>,
    /// Whether to go on after a test that fails, and say what each needs.
    pub(super) baseline: bool,
    /// Whether to start the command again rather than fork it.
    pub(super) cold: bool,
    pub(super) seconds: u64,
    /// In bytes, or -1.
    pub(super) memory: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Passed,
    Failed,
    Timeout,
    /// The process ended before it had said how it went.
    Died,
}

/// What a test needed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Needs {
    /// All in microseconds; the last is what came before it, like its class.
    pub(super) time: u64,
    pub(super) before: u64,
    pub(super) turns: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Answer {
    pub(super) outcome: Outcome,
    pub(super) why: String,
    /// The tests it ran, in order: `None` for one the suite has only with
    /// the mutant.
    pub(super) ran: Vec<Option<usize>>,
    pub(super) failed: Vec<usize>,
    pub(super) needs: Vec<Needs>,
    /// Whether the command's own exit code would say that all is well.
    pub(super) strict: bool,
    /// The classes loaded on the way, and whether each is a dependency's.
    pub(super) classes: BTreeMap<String, bool>,
    pub(super) memory: i64,
    pub(super) ms: u64,
    pub(super) cold: bool,
}

/// What a suite says of a mutant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Finding {
    Killed {
        by: Option<usize>,
        why: String,
    },
    Timeout {
        why: String,
    },
    Survived,
    /// Two runs of the mutant disagreed on an indirect failure.
    Inconsistent,
    /// No test of the suite can say anything.
    Nothing {
        why: String,
    },
}

/// A finding, with how many tests were run for it and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) mutant: usize,
    pub(super) finding: Finding,
    pub(super) tests: u64,
    pub(super) ms: u64,
}

#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Do(u64, Job),
    /// Nothing to do, but something is known.
    Know(Vec<Found>),
    /// Something that runs now decides what there is to do.
    Wait,
    Done,
}

/// A mutant on its way.
#[derive(Debug, Clone)]
struct Trial {
    wanted: usize,
    list: ListId,
    cold: bool,
    /// What is still to be tried if these tests pass, and whether in a suite
    /// made with the mutant on.
    then: Vec<(ListId, bool)>,
    /// Whether a process that ran it was lost.
    again: bool,
    /// An indirect failure needs the same test to fail again in this order.
    repeat: Option<(Outcome, Box<[Option<usize>]>)>,
    tests: u64,
    ms: u64,
}

/// A mutant's run that ended early, and the end of the tests it ran.
#[derive(Debug)]
struct Doubt {
    trial: Trial,
    finding: Finding,
}

#[derive(Debug)]
enum Task {
    /// Some classes' tests without a mutant. Where some fail, first all of
    /// them run again with nothing beside them, and then each class alone
    /// and whole.
    Share {
        stage: Stage,
        again: bool,
    },
    /// The start of a list without a mutant, for the doubts it settles.
    Control {
        key: u64,
        length: usize,
    },
    /// Whole classes without a mutant, in the place of a list whose tests
    /// do not pass in its order.
    Settle(ListId),
    Trial(Trial),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Beside,
    Alone,
    Class,
}

#[derive(Debug, Default)]
struct List {
    tests: Vec<usize>,
    /// Those of the same with a class's tests all there, once needed.
    whole: Option<ListId>,
    /// The trials that wait for it, if it is being settled.
    settling: Option<Vec<Trial>>,
    /// The whole list passed in order without a mutant. A fresh process
    /// and a fork of a loaded suite can see different setup.
    confirmed: [bool; 2],
    rounds: u32,
    hopeless: bool,
}

/// One suite and what is known of it.
pub(super) struct Round {
    pub(super) tests: Vec<Listed>,
    wanted: Vec<Wanted>,
    limits: Limits,
    pub(super) lists: Lists,
    /// By number, what is being done.
    running: BTreeMap<u64, (Task, Job)>,
    next: u64,
    urgent: VecDeque<(Task, Job)>,
    queue: VecDeque<(Task, Job)>,
    /// Whether the tests have to run one process at a time.
    pub(super) one_at_a_time: bool,
    /// Whether the mutants' turn has come.
    begun: bool,
    /// Whether each process starts anew here, whatever is asked for.
    never_forks: bool,
    needs: HashMap<usize, Needs>,
    /// Tests that fail without a mutant.
    failing: BTreeSet<usize>,
    pub(super) strict: bool,
    pub(super) classes: BTreeMap<String, bool>,
    memory: i64,
    /// The runs of tests, from the first to one of them, that are known to
    /// pass, as hashes.
    passing: HashSet<u64>,
    doubts: HashMap<u64, Vec<Doubt>>,
}

/// The lists of tests jobs run.
#[derive(Default)]
pub(super) struct Lists {
    all: Vec<List>,
    known: HashMap<Vec<usize>, ListId>,
}

impl Lists {
    fn of(&mut self, tests: Vec<usize>) -> ListId {
        if let Some(list) = self.known.get(&tests) {
            return *list;
        }
        let list = self.all.len();
        self.known.insert(tests.clone(), list);
        self.all.push(List {
            tests,
            ..List::default()
        });
        list
    }

    pub(super) fn tests(&self, list: ListId) -> &[usize] {
        &self.all[list].tests
    }
}

/// A hash of which tests ran, in order, after each of them. A failed
/// mutant needs only the last hash, even for thousands of tests.
fn trail(cold: bool, ran: &[Option<usize>]) -> impl Iterator<Item = u64> {
    let mut hasher = DefaultHasher::new();
    cold.hash(&mut hasher);
    ran.iter().flatten().map(move |test| {
        test.hash(&mut hasher);
        hasher.finish()
    })
}

/// The same for a process that ran no test of a list.
fn at_once(cold: bool, list: ListId) -> u64 {
    let mut hasher = DefaultHasher::new();
    (cold, "nothing ran", list).hash(&mut hasher);
    hasher.finish()
}

/// A share's tests, and how long they are expected to take.
type Share = (f64, Vec<usize>);

impl Round {
    pub(super) fn new(tests: Vec<Listed>, wanted: Vec<Wanted>, limits: Limits) -> Self {
        let mut round = Self {
            tests,
            wanted,
            limits,
            lists: Lists::default(),
            running: BTreeMap::new(),
            next: 0,
            urgent: VecDeque::new(),
            queue: VecDeque::new(),
            one_at_a_time: false,
            begun: false,
            never_forks: false,
            needs: HashMap::new(),
            failing: BTreeSet::new(),
            strict: true,
            classes: BTreeMap::new(),
            memory: 0,
            passing: HashSet::new(),
            doubts: HashMap::new(),
        };
        let asked = round.wanted.iter().flat_map(|wanted| &wanted.candidates);
        let asked = asked.copied().collect::<BTreeSet<_>>();
        for tests in round.shares(&asked) {
            round.share(tests, Stage::Beside, false);
        }
        round
    }

    /// `asked` in shares of about the same length, a class in one of them.
    fn shares(&self, asked: &BTreeSet<usize>) -> Vec<Vec<usize>> {
        let mut classes = self.by_class(asked);
        classes.sort_by(|(one, _), (other, _)| other.total_cmp(one));
        let count = if self.limits.workers == 1 {
            1
        } else {
            self.limits.workers * 3
        };
        let mut shares = vec![Share::default(); count];
        for (time, tests) in classes {
            let shortest = shares
                .iter_mut()
                .min_by(|(one, _), (other, _)| one.total_cmp(other))
                .expect("there is one");
            shortest.0 += time;
            shortest.1.extend(tests);
        }
        shares.sort_by(|(one, _), (other, _)| other.total_cmp(one));
        shares
            .into_iter()
            .filter(|(_, tests)| !tests.is_empty())
            .map(|(_, mut tests)| {
                tests.sort_unstable();
                tests
            })
            .collect()
    }

    fn by_class(&self, tests: &BTreeSet<usize>) -> Vec<Share> {
        let mut classes = BTreeMap::<u32, Share>::new();
        for test in tests {
            let listed = &self.tests[*test];
            let class = classes.entry(listed.class).or_default();
            class.0 += listed.expected.max(0.1);
            class.1.push(*test);
        }
        classes.into_values().collect()
    }

    fn share(&mut self, tests: Vec<usize>, stage: Stage, again: bool) {
        let job = Job {
            list: self.lists.of(tests),
            mutant: None,
            until: None,
            baseline: true,
            cold: false,
            seconds: self.limits.seconds,
            memory: -1,
        };
        self.queue.push_back((Task::Share { stage, again }, job));
    }

    /// What to do now.
    pub(super) fn next(&mut self) -> Next {
        let alone = |(task, _): &(Task, Job)| {
            matches!(
                task,
                Task::Share {
                    stage: Stage::Alone | Stage::Class,
                    ..
                }
            )
        };
        let busy = !self.running.is_empty();
        let mut ahead = self.running.values().chain(self.queue.front());
        let one = self.one_at_a_time || ahead.any(alone);
        if busy && one {
            return Next::Wait;
        }
        if !busy && !self.begun && self.queue.is_empty() {
            let nothing = self.begin();
            if !nothing.is_empty() {
                return Next::Know(nothing);
            }
        }
        let task = self.urgent.pop_front().or_else(|| self.queue.pop_front());
        match task {
            Some((Task::Control { key, .. }, _)) if self.passing.contains(&key) => {
                Next::Know(self.confirmed(key))
            }
            Some((task, job)) => {
                self.next += 1;
                self.running.insert(self.next, (task, job.clone()));
                Next::Do(self.next, job)
            }
            None if busy => Next::Wait,
            None => Next::Done,
        }
    }

    /// Whether all is known that the tests say without a mutant.
    pub(super) fn has_begun(&self) -> bool {
        self.begun
    }

    /// Lines the mutants up, those with a file of their own first, while
    /// nobody has loaded the file yet, and then those that take longest.
    fn begin(&mut self) -> Vec<Found> {
        self.begun = true;
        let mut trials = Vec::new();
        let mut nothing = Vec::new();
        for (at, wanted) in self.wanted.iter().enumerate() {
            let mut tests = wanted.candidates.clone();
            tests.retain(|test| !self.failing.contains(test));
            if tests.is_empty() {
                nothing.push(Found {
                    mutant: wanted.mutant,
                    finding: Finding::Nothing {
                        why: "its tests fail without a mutant as well".to_owned(),
                    },
                    tests: 0,
                    ms: 0,
                });
                continue;
            }
            tests.sort_by_key(|test| (wanted.others.contains(test), self.step(*test), *test));
            let all = self.lists.of(self.together(tests.clone(), wanted));
            let mut then = Vec::new();
            if wanted.before_tests && wanted.own_file {
                // A suite that has its file is made with it at once.
                then.extend([(all, false), (all, true)]);
            } else if wanted.before_tests {
                // A test that did not run its code itself sees it only in
                // what is made before the tests: those that did are tried
                // first, and then all of them in a suite made with it.
                let ran = tests.partition_point(|test| !wanted.others.contains(test));
                let others = tests.split_off(ran);
                for (tests, cold) in [(tests, false), (Vec::new(), true), (others, false)] {
                    if cold {
                        then.push((all, true));
                    } else if !tests.is_empty() {
                        then.push((self.lists.of(self.together(tests, wanted)), false));
                    }
                }
            } else {
                then.push((all, false));
            }
            let (list, cold) = then.remove(0);
            trials.push((at, wanted.own_file, all, (list, cold, then)));
        }
        trials.sort_by_key(|(at, own_file, all, _)| {
            let time = self.time(self.lists.tests(*all));
            (!*own_file, std::cmp::Reverse(time), *at)
        });
        for (wanted, _, _, (list, cold, then)) in trials {
            self.queue_trial(
                Trial {
                    wanted,
                    list,
                    cold,
                    then,
                    again: false,
                    repeat: None,
                    tests: 0,
                    ms: 0,
                },
                false,
            );
        }
        nothing
    }

    /// PHPUnit runs a class whole. One quick test can bring thousands of
    /// slow ones with it. Among classes with the same priority, put those
    /// costing seconds after the short ones. Keep the order of the first
    /// test for ties, including all classes taking less than a second.
    fn together(&self, tests: Vec<usize>, wanted: &Wanted) -> Vec<usize> {
        let mut classes = Vec::<(u32, Vec<usize>)>::new();
        let mut places = HashMap::new();
        tests.into_iter().for_each(|test| {
            let class = self.tests[test].class;
            let place = *places.entry(class).or_insert(classes.len());
            if place == classes.len() {
                classes.push((class, Vec::new()));
            }
            classes[place].1.push(test);
        });
        classes.sort_by_cached_key(|(_, tests)| {
            (
                wanted.others.contains(&tests[0]),
                self.time(tests) / 1_000_000,
            )
        });
        classes.into_iter().flat_map(|(_, tests)| tests).collect()
    }

    /// Tests that take about as long are in the suite's order.
    fn step(&self, test: usize) -> u32 {
        let milliseconds = self.of(test).time / 1000;
        (milliseconds / 2)
            .checked_ilog(4)
            .map_or(0, |step| step + 1)
    }

    fn of(&self, test: usize) -> Needs {
        self.needs.get(&test).copied().unwrap_or_default()
    }

    /// How many turns of loops a test takes, and how many seconds it may with
    /// a mutant: a loop that has turns left can take ever longer for each.
    pub(super) fn may_take(&self, test: usize) -> (u64, u64) {
        let needs = self.of(test);
        (needs.turns, SECONDS + needs.time.div_ceil(50_000))
    }

    /// How long tests take with what their classes need, in microseconds.
    fn time(&self, tests: &[usize]) -> u64 {
        let needs = tests.iter().map(|test| self.of(*test));
        needs.map(|needs| needs.time + needs.before).sum()
    }

    fn mutated(&self, list: ListId, mutant: Option<usize>, cold: bool) -> Job {
        Job {
            list,
            mutant,
            until: None,
            baseline: false,
            cold,
            seconds: 10 + (3 * self.time(self.lists.tests(list))).div_ceil(1_000_000),
            memory: (2 * self.memory).max(256 << 20),
        }
    }

    fn queue_trial(&mut self, trial: Trial, urgent: bool) {
        let mutant = self.wanted[trial.wanted].mutant;
        let job = self.mutated(trial.list, Some(mutant), trial.cold);
        let queue = if urgent {
            &mut self.urgent
        } else {
            &mut self.queue
        };
        queue.push_back((Task::Trial(trial), job));
    }

    /// Takes in how something went, and says what is known by that.
    pub(super) fn done(&mut self, id: u64, answer: Answer) -> Vec<Found> {
        let (task, job) = self.running.remove(&id).expect("it was given out");
        match task {
            Task::Share { stage, .. } => {
                self.shared(stage, job.list, &answer);
                Vec::new()
            }
            Task::Control { key, .. } => self.controlled(key, &job, &answer),
            Task::Settle(list) => self.settled(list, &answer),
            Task::Trial(trial) => self.tried(trial, answer),
        }
    }

    /// Takes in that the process that did something is gone.
    pub(super) fn lost(&mut self, id: u64) -> Vec<Found> {
        let (task, job) = self.running.remove(&id).expect("it was given out");
        let gone = Answer {
            outcome: Outcome::Died,
            why: String::new(),
            ran: Vec::new(),
            failed: Vec::new(),
            needs: Vec::new(),
            strict: false,
            classes: BTreeMap::new(),
            memory: 0,
            ms: 0,
            cold: job.cold,
        };
        match task {
            Task::Share {
                stage,
                again: false,
            } => {
                self.queue
                    .push_front((Task::Share { stage, again: true }, job));
                Vec::new()
            }
            Task::Trial(trial) if !trial.again => {
                let trial = Trial {
                    again: true,
                    ..trial
                };
                self.queue_trial(trial, true);
                Vec::new()
            }
            Task::Trial(trial) => {
                let why = "the process that runs its tests ended twice".to_owned();
                vec![self.found(&trial, Finding::Nothing { why })]
            }
            Task::Share { stage, .. } => {
                self.shared(stage, job.list, &gone);
                Vec::new()
            }
            Task::Control { key, .. } => self.controlled(key, &job, &gone),
            Task::Settle(list) => self.settled(list, &gone),
        }
    }

    fn shared(&mut self, stage: Stage, list: ListId, answer: &Answer) {
        let tests = self.lists.tests(list).to_vec();
        let ended = answer.outcome == Outcome::Passed;
        let last_try = stage == Stage::Class;
        if ended && answer.failed.is_empty() {
            // A worker without fork starts a fresh process for every job,
            // including this first run of the original tests.
            self.passing.extend(trail(answer.cold, &answer.ran));
            // It failed while others ran beside it, and not alone.
            self.one_at_a_time |= stage == Stage::Alone;
        }
        for (test, needs) in answer.ran.iter().zip(&answer.needs) {
            self.needs.extend(test.map(|test| (test, *needs)));
        }
        self.memory = self.memory.max(answer.memory);
        let classes = answer.classes.iter();
        self.classes
            .extend(classes.map(|(class, theirs)| (class.clone(), *theirs)));
        let wrong = if ended {
            answer.failed.iter().copied().collect::<BTreeSet<_>>()
        } else {
            tests.iter().copied().collect()
        };
        if wrong.is_empty() || last_try {
            self.strict &= answer.strict;
            self.failing.extend(wrong);
        } else if stage == Stage::Beside && self.limits.workers > 1 {
            self.share(tests, Stage::Alone, false);
        } else {
            self.strict = false;
            let classes = wrong.iter().map(|test| self.tests[*test].class);
            let classes = classes.collect::<BTreeSet<_>>();
            classes.into_iter().for_each(|class| {
                // With the tests no mutant asks for: one may need another.
                let all = 0..self.tests.len();
                let of_class = all.filter(|test| self.tests[*test].class == class);
                self.share(of_class.collect(), Stage::Class, false);
            });
        }
    }

    fn found(&self, trial: &Trial, finding: Finding) -> Found {
        Found {
            mutant: self.wanted[trial.wanted].mutant,
            finding,
            tests: trial.tests,
            ms: trial.ms,
        }
    }

    fn tried(&mut self, mut trial: Trial, answer: Answer) -> Vec<Found> {
        trial.tests += answer.ran.len() as u64;
        trial.ms += answer.ms;
        let last = answer.ran.last().copied().flatten();
        if let Some((outcome, order)) = trial.repeat.take() {
            let finding = if (trial.cold, outcome, &*order)
                == (answer.cold, answer.outcome, answer.ran.as_slice())
            {
                Finding::Killed {
                    by: last,
                    why: answer.why,
                }
            } else {
                Finding::Inconsistent
            };
            return vec![self.found(&trial, finding)];
        }
        let own_file = self.wanted[trial.wanted].own_file;
        if answer.cold && !trial.cold {
            self.never_forks |= !own_file;
            let done = trial.list;
            trial.then.retain(|(list, _)| !own_file && *list != done);
        }
        trial.cold = answer.cold;
        let finding = match answer.outcome {
            Outcome::Passed => {
                // A mutant can mask a failure caused by the order of the tests.
                // Only a run without a mutant can establish a passing order.
                let never_forks = self.never_forks;
                trial.then.retain(|(_, cold)| *cold || !never_forks);
                if !trial.then.is_empty() {
                    (trial.list, trial.cold) = trial.then.remove(0);
                    self.queue_trial(trial, false);
                    return Vec::new();
                }
                return vec![self.found(&trial, Finding::Survived)];
            }
            Outcome::Timeout if answer.why == LOOPS => {
                return vec![self.found(&trial, Finding::Timeout { why: answer.why })];
            }
            Outcome::Timeout => Finding::Timeout { why: answer.why },
            Outcome::Failed | Outcome::Died => Finding::Killed {
                by: last,
                why: answer.why,
            },
        };
        let key = trail(answer.cold, &answer.ran).last();
        let key = key.unwrap_or_else(|| at_once(answer.cold, trial.list));
        let until = answer.ran.iter().rev().find_map(|test| *test);
        let length = answer.ran.len();
        if let Finding::Killed { by: Some(test), .. } = finding
            && self.wanted[trial.wanted].others.contains(&test)
        {
            trial.repeat = Some((answer.outcome, answer.ran.into_boxed_slice()));
        }
        if self.passing.contains(&key) {
            return self.checked(Doubt { trial, finding }).into_iter().collect();
        }
        if !self.doubts.contains_key(&key) {
            let mut job = self.mutated(trial.list, None, answer.cold);
            job.until = until;
            self.queue_control(key, job, length);
        }
        self.doubts
            .entry(key)
            .or_default()
            .push(Doubt { trial, finding });
        Vec::new()
    }

    /// A later failure in the same list can ask for more of the same tests.
    /// Check the longest order first. Only the tests that actually passed
    /// without a mutant will count toward any shorter check.
    fn queue_control(&mut self, key: u64, job: Job, length: usize) {
        let control = Task::Control { key, length };
        if job.until.is_none() || job.until == self.lists.tests(job.list).last().copied() {
            self.urgent.push_back((control, job));
            return;
        }
        // Keep both the scan and the wait short even for a very large file.
        let ahead = self
            .queue
            .iter()
            .take(16)
            .take_while(|(task, next)| {
                next.list == job.list
                    && next.cold == job.cold
                    && !matches!(task, Task::Control { length: other, .. } if *other < length)
            })
            .count();
        self.queue.insert(ahead, (control, job));
    }

    fn take_doubts(&mut self, key: u64) -> Vec<Doubt> {
        self.doubts.remove(&key).expect("a control has its doubts")
    }

    fn checked(&mut self, doubt: Doubt) -> Option<Found> {
        if doubt.trial.repeat.is_some() {
            self.queue_trial(doubt.trial, true);
            return None;
        }
        Some(self.found(&doubt.trial, doubt.finding))
    }

    fn confirmed(&mut self, key: u64) -> Vec<Found> {
        self.take_doubts(key)
            .into_iter()
            .filter_map(|doubt| self.checked(doubt))
            .collect()
    }

    /// Takes in how a list went without a mutant, up to where one failed.
    fn controlled(&mut self, key: u64, job: &Job, answer: &Answer) -> Vec<Found> {
        let there = job
            .until
            .is_none_or(|test| answer.ran.contains(&Some(test)));
        if answer.outcome == Outcome::Passed && there && job.cold == answer.cold {
            self.passing.extend(trail(answer.cold, &answer.ran));
            self.passing.insert(key);
            return self.confirmed(key);
        }
        self.take_doubts(key)
            .into_iter()
            .filter_map(|doubt| self.with_whole_classes(doubt.trial))
            .collect()
    }

    /// Has a mutant whose tests do not pass in this order run them as the
    /// suite does, their classes whole.
    fn with_whole_classes(&mut self, mut trial: Trial) -> Option<Found> {
        // This order also failed without a mutant. Its failure is no evidence.
        trial.repeat = None;
        let list = &self.lists.all[trial.list];
        let whole = match list.whole {
            Some(whole) => whole,
            // It is one of these itself.
            None if list.rounds > 0 => trial.list,
            None => {
                let classes = list.tests.iter().map(|test| self.tests[*test].class);
                let classes = classes.collect::<BTreeSet<_>>();
                let all = (0..self.tests.len()).filter(|test| {
                    classes.contains(&self.tests[*test].class) && !self.failing.contains(test)
                });
                let whole = self.lists.of(all.collect());
                self.lists.all[trial.list].whole = Some(whole);
                whole
            }
        };
        let expanded = trial.list != whole;
        trial.list = whole;
        self.settle(trial, expanded)
    }

    fn settle(&mut self, trial: Trial, expanded: bool) -> Option<Found> {
        let whole = trial.list;
        let list = &mut self.lists.all[whole];
        let mut candidates = self.wanted[trial.wanted].candidates.iter();
        if list.hopeless || !candidates.any(|test| list.tests.contains(test)) {
            let why = "its tests pass only in the order of the whole suite".to_owned();
            return Some(self.found(&trial, Finding::Nothing { why }));
        }
        if let Some(waiting) = &mut list.settling {
            waiting.push(trial);
            return None;
        }
        // The same missing setup can affect many mutants. Run each
        // with that setup, without spending a retry on another control.
        // If this very order failed, it needs a fresh check.
        let confirmed = &mut list.confirmed[usize::from(trial.cold)];
        if expanded && *confirmed {
            self.queue_trial(trial, true);
            return None;
        }
        *confirmed = false;
        list.rounds += 1;
        // Known to pass by now, or tried often enough.
        if list.rounds > 20 {
            list.hopeless = true;
            return self.settle(trial, false);
        }
        let cold = trial.cold;
        list.settling = Some(vec![trial]);
        let job = Job {
            baseline: true,
            seconds: self.limits.seconds,
            memory: -1,
            ..self.mutated(whole, None, cold)
        };
        self.urgent.push_back((Task::Settle(whole), job));
        None
    }

    fn settled(&mut self, list: ListId, answer: &Answer) -> Vec<Found> {
        let waiting = self.lists.all[list].settling.take();
        let waiting = waiting.expect("a list is settled for somebody");
        let ran = answer.ran.iter().zip(&answer.needs);
        ran.filter_map(|(test, needs)| test.map(|test| (test, *needs)))
            .for_each(|(test, needs)| {
                self.needs.entry(test).or_insert(needs);
            });
        let mut left = self.lists.tests(list).to_vec();
        let wrong = match answer.outcome {
            Outcome::Passed => answer.failed.clone(),
            _ => answer.ran.last().copied().flatten().into_iter().collect(),
        };
        if answer.outcome == Outcome::Passed && wrong.is_empty() {
            self.lists.all[list].confirmed[usize::from(answer.cold)] = answer
                .ran
                .iter()
                .copied()
                .eq(left.iter().copied().map(Some));
            self.passing.extend(trail(answer.cold, &answer.ran));
            // The command would fail for what is no failure of a test's.
            self.strict &= answer.strict;
            let waiting = waiting.into_iter();
            waiting.for_each(|trial| self.queue_trial(trial, true));
            return Vec::new();
        }
        left.retain(|test| !wrong.contains(test));
        let rounds = self.lists.all[list].rounds;
        let next = self.lists.of(left);
        let nothing = wrong.is_empty() || self.lists.tests(next).is_empty();
        self.lists.all[next].rounds = self.lists.all[next].rounds.max(rounds);
        self.lists.all[next].hopeless |= nothing;
        let waiting = waiting.into_iter();
        waiting
            .filter_map(|trial| {
                self.settle(
                    Trial {
                        list: next,
                        ..trial
                    },
                    false,
                )
            })
            .collect()
    }
}

/// The seconds a test may take with a mutant beyond 20 times what it takes.
const SECONDS: u64 = 10;

/// What a process says whose loop had no turns left.
pub(super) const LOOPS: &str = "a loop did not end";

#[cfg(test)]
mod tests;
