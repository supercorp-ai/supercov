use super::*;

/// What a test does, given what ran in its process before it.
struct Run<'r> {
    test: usize,
    mutant: Option<usize>,
    before: &'r [usize],
    /// How many processes run tests at the time.
    beside: usize,
    cold: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Does {
    Passes,
    Fails,
    Loops,
    TakesTooLong,
    Ends,
}
use Does::*;

/// A suite whose tests do what a function says, run by a `Round`.
struct Suite<F> {
    round: Round,
    workers: usize,
    does: F,
    /// Every job that ran: its mutant and the tests it ran.
    jobs: Vec<(Option<usize>, Vec<usize>, bool)>,
    /// The jobs whose process is lost, by how many jobs there were before.
    lost: Vec<usize>,
    /// Whether a process cannot fork, and starts anew for each job.
    anew: bool,
    strict: bool,
}

fn limits(workers: usize) -> Limits {
    Limits {
        workers,
        turns: 1000,
        seconds: 60,
    }
}

/// Tests of the classes given, each expected to take a millisecond.
fn listed(classes: &[u32]) -> Vec<Listed> {
    let listed = classes.iter().map(|class| Listed {
        class: *class,
        expected: 1.0,
    });
    listed.collect()
}

fn wanted(mutant: usize, candidates: &[usize]) -> Wanted {
    Wanted {
        mutant,
        own_file: false,
        before_tests: false,
        candidates: candidates.to_vec(),
        others: HashSet::new(),
    }
}

impl<F: Fn(Run) -> Does> Suite<F> {
    fn of(classes: &[u32], mutants: Vec<Wanted>, workers: usize, does: F) -> Self {
        Self {
            round: Round::new(listed(classes), mutants, limits(workers)),
            workers,
            does,
            jobs: Vec::new(),
            lost: Vec::new(),
            anew: false,
            strict: true,
        }
    }

    fn answer(&self, job: &Job, beside: usize) -> Answer {
        let mut answer = Answer {
            outcome: Outcome::Passed,
            why: String::new(),
            ran: Vec::new(),
            failed: Vec::new(),
            needs: Vec::new(),
            strict: self.strict,
            classes: BTreeMap::from([("Vendor".to_owned(), true)]),
            memory: 300 << 20,
            ms: 1,
            cold: job.cold || self.anew,
        };
        let mut before = Vec::new();
        for test in self.round.lists.tests(job.list) {
            let does = (self.does)(Run {
                test: *test,
                mutant: job.mutant,
                before: &before,
                beside,
                cold: job.cold,
            });
            answer.ran.push(Some(*test));
            before.push(*test);
            answer.needs.push(Needs {
                time: 1000 * (*test as u64 + 1),
                before: 10,
                turns: 7,
            });
            let ended = match does {
                Passes => None,
                Fails if job.baseline => {
                    answer.failed.push(*test);
                    None
                }
                Fails => Some((Outcome::Failed, "")),
                Loops => Some((Outcome::Timeout, LOOPS)),
                TakesTooLong => Some((Outcome::Timeout, "it took too long")),
                Ends => Some((Outcome::Died, "it ended")),
            };
            if let Some((outcome, why)) = ended {
                answer.outcome = outcome;
                answer.why = why.to_owned();
                break;
            }
            if job.until == Some(*test) {
                break;
            }
        }
        answer
    }

    /// Runs all there is to do, and gives what each mutant was found to be.
    fn run(&mut self) -> BTreeMap<usize, Finding> {
        let mut found = Vec::new();
        let mut running = VecDeque::new();
        loop {
            match self.round.next() {
                Next::Do(id, job) => {
                    running.push_back((id, job));
                    if running.len() < self.workers {
                        continue;
                    }
                }
                Next::Know(known) => {
                    found.extend(known);
                    continue;
                }
                Next::Wait => assert!(!running.is_empty(), "nothing runs to wait for"),
                Next::Done if running.is_empty() => break,
                Next::Done => {}
            }
            let beside = running.len();
            let (id, job) = running.pop_front().unwrap();
            let answer = self.answer(&job, beside);
            let ran = answer.ran.iter().flatten().copied().collect();
            let number = self.jobs.len();
            self.jobs.push((job.mutant, ran, job.cold));
            found.extend(if self.lost.contains(&number) {
                self.round.lost(id)
            } else {
                self.round.done(id, answer)
            });
        }
        let all = found.len();
        let found = found.into_iter().map(|each| (each.mutant, each.finding));
        let found = found.collect::<BTreeMap<_, _>>();
        assert_eq!(all, found.len(), "one finding for each mutant");
        found
    }

    fn jobs_of(&self, mutant: Option<usize>) -> Vec<Vec<usize>> {
        let jobs = self.jobs.iter().filter(|(theirs, ..)| *theirs == mutant);
        jobs.map(|(_, ran, _)| ran.clone()).collect()
    }
}

fn killed(by: usize) -> Finding {
    Finding::Killed {
        by: Some(by),
        why: String::new(),
    }
}

fn nothing(why: &str) -> Finding {
    Finding::Nothing {
        why: why.to_owned(),
    }
}

/// Quick tests first, up to the first that fails, and nothing more is run
/// for a kill in an order that is known to pass.
#[test]
fn a_mutant_is_killed_by_the_first_test_that_fails() {
    for workers in [1, 4] {
        let mutants = vec![wanted(10, &[0, 1, 2]), wanted(11, &[1, 2]), wanted(12, &[])];
        let mut suite = Suite::of(&[0, 0, 1], mutants, workers, |run| {
            match (run.mutant, run.test) {
                (Some(10), 1 | 2) => Fails,
                _ => Passes,
            }
        });
        let found = suite.run();
        assert_eq!(found[&10], killed(1));
        assert_eq!(found[&11], Finding::Survived);
        assert_eq!(
            found[&12],
            nothing("its tests fail without a mutant as well")
        );
        assert_eq!(suite.jobs_of(Some(10)), [[0, 1]]);
        assert_eq!(suite.jobs_of(Some(11)), [[1, 2]]);
        assert!(suite.round.has_begun() && suite.round.strict);
        assert_eq!(suite.round.may_take(1).0, 7);
        assert!(suite.round.classes["Vendor"]);
        // Shares hold whole classes: class 0's two tests are one.
        let shares = suite.jobs_of(None);
        let expected: &[Vec<usize>] = if workers == 1 {
            &[vec![0, 1, 2]]
        } else {
            &[vec![0, 1], vec![2]]
        };
        assert_eq!(shares, expected);
    }
}

/// A mutant with a file of its own goes first, before anybody has loaded
/// that file, and then those that take longest.
#[test]
fn the_order_of_mutants() {
    let mut mutants = vec![wanted(0, &[0]), wanted(1, &[1, 2]), wanted(2, &[0])];
    mutants[2].own_file = true;
    let mut suite = Suite::of(&[0, 0, 0], mutants, 1, |_| Passes);
    suite.run();
    let order = suite.jobs.iter().filter_map(|(mutant, ..)| *mutant);
    assert_eq!(order.collect::<Vec<_>>(), [2, 1, 0]);
    // The memory and the time a mutant gets come from what its tests need.
    let job = suite.round.mutated(0, None, false);
    assert_eq!((job.seconds, job.memory), (11, 600 << 20));
}

/// What ran a mutant's code comes before a quicker test that did not, and
/// brings the rest of its class.
#[test]
fn tests_that_ran_a_mutant_s_code_come_first() {
    let mut mutant = wanted(0, &[0, 1, 2]);
    mutant.others = HashSet::from([0, 1]);
    let mut suite = Suite::of(&[0, 1, 1], vec![mutant], 1, |_| Passes);
    assert_eq!(suite.run()[&0], Finding::Survived);
    assert_eq!(suite.jobs_of(Some(0)), [[2, 1, 0]]);
}

/// Tests are taken by how long they take, in steps, and those of a class
/// stay together.
#[test]
fn the_order_of_tests() {
    let mut round = Round::new(listed(&[0, 1, 0, 1, 2]), Vec::new(), limits(1));
    for (test, ms) in [(0, 900), (1, 1), (2, 40), (3, 3), (4, 1)] {
        let needs = Needs {
            time: ms * 1000,
            ..Needs::default()
        };
        round.needs.insert(test, needs);
    }
    assert_eq!(
        [0, 1, 2, 3, 4].map(|test| round.step(test)),
        [5, 0, 3, 1, 0]
    );
    assert_eq!(
        round.together(vec![1, 4, 3, 2, 0], &wanted(0, &[])),
        [1, 3, 4, 2, 0]
    );
    assert_eq!(round.next(), Next::Done);
}

/// The first test of a long class can be the fastest of all. Charge
/// only the tests in this job and keep the priority of direct hits.
#[test]
fn the_cost_of_the_selected_tests_of_a_class() {
    let mut round = Round::new(listed(&[0, 1, 2, 0, 0]), Vec::new(), limits(1));
    for (test, ms) in [(0, 1), (1, 3), (2, 5), (3, 600), (4, 600)] {
        round.needs.insert(
            test,
            Needs {
                time: ms * 1000,
                ..Needs::default()
            },
        );
    }
    let mut mutant = wanted(0, &[0, 1, 2, 3, 4]);
    mutant.others.insert(2);
    assert_eq!(
        round.together(vec![0, 1, 3, 4, 2], &mutant),
        [1, 0, 3, 4, 2]
    );
    assert_eq!(round.together(vec![0, 1, 3, 2], &mutant), [0, 3, 1, 2]);
}

/// A loop that has no turns left did that for the mutant. A test that took
/// too long, or whose process ended, may have done so without it.
#[test]
fn what_is_no_failure() {
    let mutants = (0..4).map(|mutant| wanted(mutant, &[1])).collect();
    let mut suite = Suite::of(&[0, 0], mutants, 1, |run| match run.mutant {
        Some(0) => Loops,
        Some(1) => TakesTooLong,
        Some(2) => Ends,
        _ => Passes,
    });
    let found = suite.run();
    let timeout = |why: &str| Finding::Timeout {
        why: why.to_owned(),
    };
    assert_eq!(found[&0], timeout(LOOPS));
    assert_eq!(found[&1], timeout("it took too long"));
    let ended = Finding::Killed {
        by: Some(1),
        why: "it ended".to_owned(),
    };
    assert_eq!(found[&2], ended);
    assert_eq!(found[&3], Finding::Survived);
}

/// A change can hide a failure caused by the order of the tests.
/// Only a run of the original can confirm a failure of the next change.
#[test]
fn a_passing_mutant_is_not_a_control() {
    // Test 1 needs test 0, unless the first change masks the problem.
    let does = |run: Run| match (run.test, run.mutant) {
        (1, Some(0)) => Passes,
        (1, _) if !run.before.contains(&0) => Fails,
        (1, Some(2)) => Fails,
        _ => Passes,
    };
    let mutants = vec![
        wanted(0, &[1]),
        wanted(1, &[1]),
        wanted(2, &[1]),
        wanted(3, &[0]),
    ];
    let mut suite = Suite::of(&[0, 0], mutants, 1, does);
    let found = suite.run();
    assert_eq!(found[&0], Finding::Survived);
    assert_eq!(found[&1], Finding::Survived);
    assert_eq!(found[&2], killed(1));
    assert_eq!(suite.jobs_of(Some(1)), [vec![1], vec![0, 1]]);
    assert_eq!(suite.jobs_of(Some(2)), [vec![1], vec![0, 1]]);
}

/// A failure in an order nobody has run without a mutant is looked at
/// again: here the order alone makes the test fail.
#[test]
fn a_test_that_needs_the_one_before_it() {
    // Test 1 needs test 0, which no mutant's code is run by.
    let does = |run: Run| {
        let needs = run.test == 1 && !run.before.contains(&0);
        let broken = run.mutant == Some(1) && run.test == 1;
        if needs || broken { Fails } else { Passes }
    };
    // Whether 0 is a test some mutant asks for or not, the class whole
    // decides where a mutant's own list does not pass.
    for more in [Vec::new(), vec![wanted(3, &[0])]] {
        let mut mutants = vec![wanted(0, &[1, 2]), wanted(1, &[1, 2]), wanted(2, &[2])];
        mutants.extend(more);
        let mut suite = Suite::of(&[0, 0, 0], mutants, 1, does);
        let found = suite.run();
        assert_eq!(found[&0], Finding::Survived);
        assert_eq!(found[&1], killed(1));
        assert_eq!(found[&2], Finding::Survived);
        assert_eq!(suite.jobs_of(Some(0)), [vec![1], vec![0, 1, 2]]);
        assert_eq!(suite.jobs_of(Some(1)), [vec![1], vec![0, 1]]);
    }
}

/// Tests that pass in no order but the suite's say nothing, and one that
/// fails there is left out.
#[test]
fn a_class_that_does_not_pass_whole() {
    // The tests of class 1 need test 0, of class 0.
    let does = |run: Run| match run.test {
        1 | 2 if !run.before.contains(&0) => Fails,
        _ => Passes,
    };
    let mutants = vec![wanted(0, &[1]), wanted(1, &[0]), wanted(2, &[1])];
    let mut suite = Suite::of(&[0, 1, 1], mutants, 1, does);
    let found = suite.run();
    let order = nothing("its tests pass only in the order of the whole suite");
    assert_eq!(found[&0], order);
    assert_eq!(found[&1], Finding::Survived);
    assert_eq!(found[&2], order);

    // Test 1 alone does: what is left of its class still judges.
    let does = |run: Run| match (run.test, run.mutant) {
        (1, _) if !run.before.contains(&0) => Fails,
        (2, Some(0)) => Fails,
        _ => Passes,
    };
    let mutants = vec![wanted(0, &[1, 2]), wanted(1, &[0])];
    let mut suite = Suite::of(&[0, 1, 1], mutants, 1, does);
    let found = suite.run();
    assert_eq!(found[&0], killed(2));
    assert_eq!(found[&1], Finding::Survived);
}

/// Every change needs the whole class. A passing run of that class can
/// confirm them all, however many changes there are.
#[test]
fn a_passing_class_is_still_available_after_twenty_mutants() {
    let does = |run: Run| match (run.test, run.mutant) {
        (1, _) if !run.before.contains(&0) => Fails,
        (1, Some(30)) => Fails,
        _ => Passes,
    };
    for anew in [false, true] {
        let mutants = (0..31).map(|i| wanted(i, &[1])).collect();
        let mut suite = Suite::of(&[0, 0], mutants, 1, does);
        suite.anew = anew;
        let found = suite.run();
        for i in 0..30 {
            assert_eq!(found[&i], Finding::Survived);
        }
        assert_eq!(found[&30], killed(1));
        for i in 0..31 {
            assert_eq!(suite.jobs_of(Some(i)), [vec![1], vec![0, 1]]);
        }
        // Once to recover test 0 at the start, then once to confirm
        // the failing order with both tests back in the class.
        let controls = suite.jobs_of(None);
        assert_eq!(
            controls.iter().filter(|v| v.as_slice() == [0, 1]).count(),
            2
        );
    }
}

/// A suite built with a mutant on can prepare its tests differently.
/// Check the original class in both modes, once each.
#[test]
fn a_fork_cannot_confirm_a_fresh_suite() {
    let does = |run: Run| {
        if run.test == 1 && !run.before.contains(&0) {
            Fails
        } else {
            Passes
        }
    };
    let changes = (0..3).map(|id| Wanted {
        before_tests: true,
        ..wanted(id, &[1])
    });
    let mut suite = Suite::of(&[0, 0], changes.collect(), 1, does);
    let found = suite.run();
    for i in 0..3 {
        assert_eq!(found[&i], Finding::Survived);
    }
    let controls = suite
        .jobs
        .iter()
        .filter(|(mutant, tests, _)| mutant.is_none() && tests == &[0, 1])
        .map(|(_, _, cold)| *cold)
        .collect::<Vec<_>>();
    assert_eq!(controls, [false, false, true]);
}

/// Where the order goes on breaking something else, it is given up.
#[test]
fn rounds_without_an_end() {
    let classes = [vec![0], vec![1; 40]].concat();
    // Each test of class 1 fails as the first of its process.
    let does = |run: Run| {
        let first = run.test > 0 && run.before.is_empty();
        if first { Fails } else { Passes }
    };
    let mutants = vec![wanted(0, &[30, 31]), wanted(1, &[0])];
    let mut suite = Suite::of(&classes, mutants, 1, does);
    let found = suite.run();
    let order = nothing("its tests pass only in the order of the whole suite");
    assert_eq!(found[&0], order);
    assert_eq!(suite.jobs_of(None).len(), 22);

    // A process that ends before any test says nothing of which to leave out.
    let mut suite = Suite::of(&[0, 1, 1], vec![wanted(0, &[1])], 1, |_| Passes);
    let Next::Do(id, job) = suite.round.next() else {
        panic!()
    };
    let answer = suite.answer(&job, 1);
    suite.round.done(id, answer);
    for expected in [Some(0), None, None] {
        let Next::Do(id, job) = suite.round.next() else {
            panic!()
        };
        assert_eq!(job.mutant, expected);
        let ended = Answer {
            outcome: Outcome::Died,
            ran: Vec::new(),
            needs: Vec::new(),
            ..suite.answer(&job, 1)
        };
        let found = suite.round.done(id, ended);
        assert_eq!(found.is_empty(), job.until.is_none() && !job.baseline);
    }
    assert_eq!(suite.round.next(), Next::Done);
}

/// Tests that fail while others run beside them have the machine to
/// themselves, and so do the mutants.
#[test]
fn tests_that_disturb_each_other() {
    let mutants = vec![wanted(0, &[0]), wanted(1, &[1]), wanted(2, &[2])];
    let mut suite = Suite::of(&[0, 1, 2], mutants, 3, |run| {
        let disturbed = run.test == 1 && run.beside > 1;
        let broken = run.mutant == Some(run.test) && run.test == 2;
        if disturbed || broken { Fails } else { Passes }
    });
    let found = suite.run();
    assert!(suite.round.one_at_a_time);
    assert_eq!(found[&1], Finding::Survived);
    assert_eq!(found[&2], killed(2));

    // One that fails alone as well is no candidate, and its class goes on.
    let mutants = vec![wanted(0, &[0, 1]), wanted(1, &[1]), wanted(2, &[2])];
    let mut suite = Suite::of(&[0, 0, 1], mutants, 3, |run| match run.test {
        1 => Fails,
        _ => Passes,
    });
    let found = suite.run();
    assert!(!suite.round.one_at_a_time);
    assert_eq!(found[&0], Finding::Survived);
    let fail = nothing("its tests fail without a mutant as well");
    assert_eq!(found[&1], fail);
    assert_eq!(found[&2], Finding::Survived);
}

/// Where the command's exit code says a suite without failures failed, it
/// says nothing of a mutant.
#[test]
fn a_suite_that_is_not_strict() {
    let mut suite = Suite::of(&[0], vec![wanted(0, &[0])], 1, |_| Passes);
    suite.strict = false;
    suite.run();
    assert!(!suite.round.strict);
}

/// Code that ran before the tests has run in a fork as well: a survivor is
/// run again from the command's start.
#[test]
fn code_that_runs_before_the_tests() {
    let mutants = vec![wanted(0, &[0, 1]), wanted(1, &[0, 1])];
    let mutants = mutants.into_iter().map(|wanted| Wanted {
        before_tests: true,
        ..wanted
    });
    let mut suite = Suite::of(&[0, 0], mutants.collect(), 2, |run| {
        match (run.mutant, run.cold, run.test) {
            (Some(0), true, 1) => Fails,
            _ => Passes,
        }
    });
    let found = suite.run();
    assert_eq!(found[&0], killed(1));
    assert_eq!(found[&1], Finding::Survived);
    // The kill was looked at from the command's start too.
    let cold = suite.jobs.iter().filter(|(_, _, cold)| *cold);
    assert_eq!(cold.count(), 3);
}

/// A test that did not run a mutant's code itself can only see it in what is
/// made before the tests: those that did are tried first, then all of them in
/// a suite made with the mutant, and only then the others in one made without.
#[test]
fn code_that_runs_before_the_tests_and_in_some_of_them() {
    let mutant = |number: usize, others: &[usize]| Wanted {
        before_tests: true,
        others: others.iter().copied().collect(),
        ..wanted(number, &[0, 1, 2])
    };
    let mutants = || {
        let own_file = Wanted {
            own_file: true,
            ..mutant(4, &[0, 1])
        };
        let (none, all) = (mutant(2, &[]), mutant(3, &[0, 1, 2]));
        vec![mutant(0, &[0, 1]), mutant(1, &[0, 1]), none, all, own_file]
    };
    let does = |run: Run| match (run.mutant, run.cold, run.test) {
        (Some(0), true, 2) => Fails,
        _ => Passes,
    };
    let of = |suite: &Suite<_>, mutant: usize| {
        let jobs = suite.jobs.iter();
        let jobs = jobs.filter(|(theirs, ..)| *theirs == Some(mutant));
        let jobs = jobs.map(|(_, ran, cold)| (ran.clone(), *cold));
        jobs.collect::<Vec<_>>()
    };
    let mut suite = Suite::of(&[0, 1, 2], mutants(), 1, does);
    let found = suite.run();
    assert_eq!(found[&0], killed(2));
    assert_eq!(of(&suite, 0), [(vec![2], false), (vec![2], true)]);
    for survivor in 1..5 {
        assert_eq!(found[&survivor], Finding::Survived);
    }
    let own = [(vec![2], false), (vec![2, 0, 1], true), (vec![0, 1], false)];
    assert_eq!(of(&suite, 1), own);
    let all = vec![0, 1, 2];
    assert_eq!(of(&suite, 2), [(all.clone(), false), (all.clone(), true)]);
    assert_eq!(of(&suite, 3), [(all.clone(), true), (all.clone(), false)]);
    let first = vec![2, 0, 1];
    assert_eq!(
        of(&suite, 4),
        [(first.clone(), false), (first.clone(), true)]
    );

    // Where a process cannot fork, each is made with its mutant.
    let mut suite = Suite::of(&[0, 1, 2], mutants(), 1, does);
    suite.anew = true;
    let found = suite.run();
    assert_eq!(found[&1], Finding::Survived);
    assert_eq!(of(&suite, 1), [(vec![2], false), (first.clone(), true)]);
    assert_eq!(of(&suite, 2), [(all, false)]);
    assert_eq!(of(&suite, 4), [(first, false)]);
}

/// What a process was doing when it was lost is done again, once.
#[test]
fn a_process_that_is_lost() {
    // Jobs: the share, the mutant, and here and there the control.
    let run = |lost: &[usize]| {
        let mut suite = Suite::of(&[0, 0], vec![wanted(0, &[1])], 1, |run| match run.mutant {
            Some(_) => Fails,
            None => Passes,
        });
        suite.lost = lost.to_vec();
        let found = suite.run().remove(&0).unwrap();
        (found, suite.jobs.len())
    };
    assert_eq!(run(&[]), (killed(1), 2));
    assert_eq!(run(&[0]), (killed(1), 3));
    assert_eq!(run(&[1]), (killed(1), 3));
    let twice = nothing("the process that runs its tests ended twice");
    assert_eq!(run(&[1, 2]), (twice, 3));
    // A share lost twice is run by its classes, and then given up.
    let fail = nothing("its tests fail without a mutant as well");
    assert_eq!(run(&[0, 1]), (killed(1), 5));
    assert_eq!(run(&[0, 1, 2, 3]), (fail, 4));

    // A control and a settling that are lost say nothing.
    let mut suite = Suite::of(
        &[0, 0, 0],
        vec![wanted(0, &[1, 2]), wanted(1, &[0])],
        1,
        |run| match run.mutant {
            Some(0) if run.test == 2 => Fails,
            _ => Passes,
        },
    );
    suite.lost = vec![2, 3];
    let found = suite.run();
    let order = nothing("its tests pass only in the order of the whole suite");
    assert_eq!(found[&0], order);
}

/// Two mutants whose lists do not pass wait for the same whole class. Where
/// that no longer has a test of one of them, it says nothing of it, and what
/// the suite has only with a mutant is no test of the list.
#[test]
fn mutants_that_wait_for_the_same_class() {
    // 2 and 3 need 0, 3 fails in the whole class too, and 1 fails always.
    let does = |run: Run| match run.test {
        1 => Fails,
        2 if !run.before.contains(&0) => Fails,
        3 if run.before.len() != 1 => Fails,
        _ => Passes,
    };
    let mutants = vec![
        wanted(0, &[2, 3]),
        wanted(1, &[2]),
        wanted(2, &[3]),
        wanted(3, &[0]),
    ];
    for workers in [1, 3] {
        let mut suite = Suite::of(&[0, 0, 0, 0], mutants.clone(), workers, does);
        let found = suite.run();
        assert_eq!(found[&0], Finding::Survived);
        assert_eq!(found[&1], Finding::Survived);
        assert_eq!(found[&3], Finding::Survived);
    }
}

/// A list that was settled in a fork, and whose tests do not pass where the
/// command starts again, is settled there too.
#[test]
fn a_class_that_passes_only_in_a_fork() {
    let does = |run: Run| match (run.test, run.cold) {
        (1, false) if run.before.is_empty() => Fails,
        (1, true) => Fails,
        _ => Passes,
    };
    let mut mutant = wanted(0, &[1]);
    mutant.before_tests = true;
    let mut suite = Suite::of(&[0, 0, 1], vec![mutant, wanted(1, &[2])], 1, does);
    let found = suite.run();
    let order = nothing("its tests pass only in the order of the whole suite");
    assert_eq!(found[&0], order);
}

/// What is left of a class that was settled is one mutant's own list. Where
/// that does not pass either, it is settled from there, and what was left out
/// of it before is not tried again.
#[test]
fn a_list_that_is_what_is_left_of_a_class() {
    // 1 fails always, and 2 without 0 before it or where the command starts
    // again.
    let does = |run: Run| match (run.test, run.cold) {
        (1, _) | (2, true) => Fails,
        (2, false) if !run.before.contains(&0) => Fails,
        _ => Passes,
    };
    let mut mutant = wanted(0, &[0, 2]);
    mutant.before_tests = true;
    let mut suite = Suite::of(&[0, 0, 0], vec![mutant, wanted(1, &[2])], 1, does);
    let found = suite.run();
    assert_eq!(found[&0], Finding::Survived);
    assert_eq!(found[&1], Finding::Survived);
    let cold = suite.jobs.iter().filter(|(_, _, cold)| *cold);
    let cold = cold.map(|(mutant, ran, _)| (*mutant, ran.clone()));
    let own = (Some(0), vec![0, 2]);
    let without = [(None, vec![0, 2]), (None, vec![0, 2]), (None, vec![0])];
    let all = [vec![own], without.to_vec(), vec![(Some(0), vec![0])]];
    assert_eq!(cold.collect::<Vec<_>>(), all.concat());
}

/// A control that passes without having come to the test in question settles
/// nothing.
#[test]
fn a_control_that_ends_early() {
    let mut suite = Suite::of(&[0, 0], vec![wanted(0, &[1])], 1, |_| Passes);
    suite.round.begun = true;
    let list = suite.round.lists.of(vec![1]);
    let trial = Trial {
        wanted: 0,
        list,
        cold: false,
        then: Vec::new(),
        again: false,
        repeat: None,
        tests: 0,
        ms: 0,
    };
    let mut job = suite.round.mutated(list, None, false);
    job.until = Some(1);
    let doubt = Doubt {
        trial,
        finding: killed(1),
    };
    suite.round.doubts.insert(5, vec![doubt]);
    let answer = Answer {
        ran: Vec::new(),
        ..suite.answer(&job, 1)
    };
    assert_eq!(suite.round.controlled(5, &job, &answer), []);
    let answer = Answer {
        ran: vec![Some(0), None, Some(1)],
        needs: vec![Needs::default(); 3],
        ..suite.answer(&job, 1)
    };
    let whole = suite.round.lists.of(vec![0, 1]);
    assert_eq!(suite.round.settled(whole, &answer), []);
}

/// The other tests of the class ran after 0 in the suite. Here they run
/// without it. Only one check of that order is needed, even if the first
/// mutant fails before the others.
#[test]
fn a_longer_passing_control_confirms_the_shorter_orders() {
    for failures in [[1, 2, 3], [2, 1, 3], [1, 3, 2]] {
        let mut mutants = failures.map(|n| wanted(n, &[1, 2, 3, 4])).to_vec();
        mutants.push(wanted(0, &[0]));
        let mut suite = Suite::of(&[0; 5], mutants, 1, |run| {
            if run.mutant == Some(run.test) && run.test != 0 {
                Fails
            } else {
                Passes
            }
        });
        let found = suite.run();
        assert_eq!(found[&0], Finding::Survived);
        for n in failures {
            assert_eq!(found[&n], killed(n));
            assert_eq!(suite.jobs_of(Some(n)), [(1..=n).collect::<Vec<_>>()]);
        }
        assert_eq!(suite.jobs_of(None), [vec![0, 1, 2, 3, 4], vec![1, 2, 3]]);
    }
}

/// A worker without fork starts a fresh suite even for the first check.
/// That confirms the original order, but not the order that skips test 0.
#[test]
fn a_suite_that_cannot_fork_checks_the_original_order_once() {
    let mutants = vec![
        wanted(0, &[0, 1, 2]),
        wanted(1, &[1, 2]),
        wanted(2, &[1, 2]),
    ];
    let mut suite = Suite::of(&[0; 3], mutants, 1, |run| {
        if run.mutant == Some(run.test) {
            Fails
        } else {
            Passes
        }
    });
    suite.anew = true;
    let found = suite.run();
    for n in 0..3 {
        assert_eq!(found[&n], killed(n));
    }
    assert_eq!(suite.jobs_of(None), [vec![0, 1, 2], vec![1], vec![1, 2]]);
}

/// A failure late in the unmutated run cannot settle even its first test.
/// Check the shorter order separately and retry the other mutant with setup.
#[test]
fn a_longer_failing_control_leaves_the_shorter_check_to_run() {
    let mutants = vec![
        wanted(1, &[1, 2, 3]),
        wanted(2, &[1, 2, 3]),
        wanted(0, &[0]),
    ];
    let mut suite = Suite::of(&[0; 4], mutants, 1, |run| match (run.mutant, run.test) {
        (Some(1), 1) => Fails,
        (_, 2) if !run.before.contains(&0) => Fails,
        _ => Passes,
    });
    let found = suite.run();
    assert_eq!(found[&0], Finding::Survived);
    assert_eq!(found[&1], killed(1));
    assert_eq!(found[&2], Finding::Survived);
    assert_eq!(suite.jobs_of(Some(2)), [vec![1, 2], vec![0, 1, 2, 3]]);
    assert!(suite.jobs_of(None).contains(&vec![1]));
}

/// A test that saw only the suite setup can also fail for reasons of its
/// own. Check the same mutant in the same process mode and test order again.
#[test]
fn an_indirect_failure_has_to_repeat() {
    for anew in [false, true] {
        let attempts = std::cell::Cell::new(0);
        let mutants = (0..4)
            .map(|id| Wanted {
                before_tests: true,
                others: HashSet::from([1]),
                ..wanted(id, &[0, 1])
            })
            .collect();
        let mut suite = Suite::of(&[0, 1], mutants, 2, |run| match (run.mutant, run.test) {
            (Some(0), 1) => {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 { Fails } else { Passes }
            }
            (Some(1), 1) => Fails,
            (Some(2), 0) => Fails,
            _ => Passes,
        });
        suite.anew = anew;
        let found = suite.run();
        assert_eq!(found[&0], Finding::Inconsistent);
        assert_eq!(found[&1], killed(1));
        assert_eq!(found[&2], killed(0));
        assert_eq!(found[&3], Finding::Survived);
        for id in [0, 1] {
            let jobs: Vec<_> = suite.jobs.iter().filter(|(m, ..)| *m == Some(id)).collect();
            assert_eq!(jobs.len(), 3);
            assert_eq!(jobs[1], &(Some(id), vec![0, 1], true));
            assert_eq!(jobs[1], jobs[2]);
        }
        assert_eq!(suite.jobs_of(Some(2)), [vec![0]]);
    }
}

/// A control can show the indirect failure was missing setup. The rerun
/// with the entire class starts with no failure to confirm.
#[test]
fn an_indirect_failure_from_missing_setup_is_discarded() {
    let mut mutant = wanted(0, &[1]);
    mutant.others.insert(1);
    let mut suite = Suite::of(&[0, 0], vec![mutant, wanted(1, &[0])], 1, |run| {
        if run.test == 1 && !run.before.contains(&0) {
            Fails
        } else {
            Passes
        }
    });
    assert_eq!(suite.run()[&0], Finding::Survived);
    assert_eq!(suite.jobs_of(Some(0)), [vec![1], vec![0, 1]]);
}

/// A control can be assigned to a worker that has to restart. It did
/// not confirm the failure seen in a fork. Keep the whole class's
/// eventual passing order in the mode that actually ran it too.
#[test]
fn a_restarted_control_cannot_settle_a_fork() {
    let mut suite = Suite::of(&[0, 0], vec![wanted(0, &[1])], 1, |run| {
        if run.mutant.is_some() { Fails } else { Passes }
    });
    suite.round.queue.clear();
    for (mutant, tests) in [(Some(0), vec![1]), (None, vec![1]), (None, vec![0, 1])] {
        let Next::Do(id, job) = suite.round.next() else {
            panic!("expected a job");
        };
        assert_eq!(job.mutant, mutant);
        assert_eq!(suite.round.lists.tests(job.list), tests);
        suite.anew = mutant.is_none();
        let answer = suite.answer(&job, 1);
        assert!(suite.round.done(id, answer).is_empty());
    }
    let ran = [Some(0), Some(1)];
    assert_eq!(suite.round.passing, trail(true, &ran).collect());
}
