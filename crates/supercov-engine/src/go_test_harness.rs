//! Binding Go's test functions to the evidence they produce.
//!
//! Attribution needs two things the source does not have: every test function
//! announcing itself, and somewhere to write the evidence once the package has
//! finished. Go gives exactly one after-all hook, `TestMain`, so this augments
//! the package's own when it has one and synthesises it when it does not.
//!
//! The wrapping is deliberate rather than a deferred call. The idiomatic
//! `TestMain` ends in `os.Exit(m.Run())`, and `os.Exit` runs no deferred
//! function, so a `defer` there would silently produce no evidence for exactly
//! the projects that wrote the most careful harness.

use std::collections::BTreeSet;

use tree_sitter::Node;

use crate::go_instrumenter::{GoEdit, GoInstrumenterError, RUNTIME_IMPORT, import_edit_in, parse};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoTestFile {
    /// Test functions this file declares, in source order.
    pub tests: Vec<String>,
    /// Functions `go test` runs that get a checkpoint rather than an
    /// announcement, because nothing they reach can be credited to them: a
    /// test that calls `t.Parallel()`, whose work runs alongside other tests;
    /// and an Example or Fuzz target, which takes no `*testing.T` to be named
    /// by. What they reach is swept into the run-wide totals all the same.
    pub unattributed: Vec<String>,
    /// True when this file declares `TestMain`, which the package may only
    /// have one of.
    pub declares_test_main: bool,
    pub edits: Vec<GoEdit>,
}

/// A function declaration's name: a tree with no error gives every one its
/// name.
fn function_name(node: Node, source: &str) -> String {
    let name = node
        .child_by_field_name("name")
        .expect("a function declaration has its name");
    source[name.byte_range()].to_owned()
}

/// Go's own rule for what the toolchain will run as a test, from
/// `cmd/go/internal/load/test.go`: the prefix, then either nothing or a rune
/// that is not lowercase.
///
/// So a bare `Test` is a test, and `Testify` is not — the `i` makes it an
/// ordinary function that merely starts with the word. Guessing differently
/// from the toolchain would attribute evidence to something `go test` never
/// runs, or miss a test that it does.
fn is_test_function(name: &str) -> bool {
    name.strip_prefix("Test")
        .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_lowercase()))
}

/// `go test` runs more than `TestX`. An `ExampleX` with an "Output:" comment
/// runs like any other test, and a `FuzzX` runs its seed corpus. Neither takes
/// a `*testing.T`, so neither can be announced -- but both reach product code,
/// and where the end-of-run write is never made, everything they reach has to
/// be swept before they return or it is never recorded at all.
///
/// samber/lo has three and a half thousand lines of examples and a TestMain
/// that ends in goleak's VerifyTestMain, which exits the process itself. Its
/// example coverage survived or did not according to which test happened to
/// checkpoint last, and the run reported anywhere between 74% and 95% of the
/// same suite.
fn is_checkpoint_only_function(name: &str, node: Node, source: &str) -> bool {
    let after = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_lowercase()))
    };
    if after("Example") {
        // An example takes nothing and returns nothing; anything else that
        // starts with the word is an ordinary function.
        return first_parameter(node).is_none();
    }
    after("Fuzz") && parameter_type(node, source).as_deref() == Some("*testing.F")
}

fn first_parameter<'t>(node: Node<'t>) -> Option<Node<'t>> {
    let parameters = node
        .child_by_field_name("parameters")
        .expect("a function declaration has its parameter list");
    let mut cursor = parameters.walk();
    parameters
        .children(&mut cursor)
        .find(|child| child.kind() == "parameter_declaration")
}

fn parameter_type(node: Node, source: &str) -> Option<String> {
    let kind = first_parameter(node)?
        .child_by_field_name("type")
        .expect("a parameter declaration has its type");
    Some(source[kind.byte_range()].trim().to_owned())
}

/// What the test calls its `*testing.T`, which the announcement needs in order
/// to read the outcome from it. Almost always `t`, but nothing requires that,
/// and a harness that assumed it would fail to compile on the files that
/// chose otherwise.
fn parameter_name(node: Node, source: &str) -> Option<String> {
    let name = first_parameter(node)?.child_by_field_name("name")?;
    let text = source[name.byte_range()].trim();
    // `func TestX(*testing.T)` is legal and names nothing there is to read:
    // it has no name, as `_` names nothing. A name the parser read is never
    // empty: a file it could only recover from is not instrumented.
    (text != "_").then(|| text.to_owned())
}

/// Instrument one `_test.go` file so every test announces itself.
///
/// `serialised` says the run was asked for exact attribution and the command
/// carries `-parallel=1`, so a test that calls `t.Parallel()` is the only test
/// running while its probes fire. It can then be announced like any other, and
/// the run credits it with what it reached. Without that, announcing it would
/// bind whatever ran beside it to its name.
pub fn instrument_test_file(
    source: &str,
    alias: &str,
    evidence_path: &str,
    serialised: bool,
) -> Result<GoTestFile, GoInstrumenterError> {
    let tree = parse(source)?;
    let mut file = GoTestFile {
        tests: Vec::new(),
        unattributed: Vec::new(),
        declares_test_main: false,
        edits: Vec::new(),
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "function_declaration" {
            continue;
        }
        let name = function_name(child, source);
        let Some(body) = child.child_by_field_name("body") else {
            continue;
        };
        if name == "TestMain" {
            file.declares_test_main = true;
            // Whether there will be an end-of-run write decides how eagerly
            // the runtime has to persist, so the wrapping is decided first and
            // the destination written with the answer.
            let mut wrapping = Vec::new();
            let wrapped = wrap_run_calls(body, source, alias, evidence_path, &mut wrapping);
            file.edits.push(GoEdit {
                at: body.start_byte() + 1,
                rank: 100,
                // On the brace's line, as every insertion into a test file
                // is: lines of its own would move the lines below it.
                text: format!(
                    "{alias}.Arm({SIZES}); {alias}.Destination(\"{evidence_path}\", {});",
                    !wrapped
                ),
            });
            file.edits.extend(wrapping);
            continue;
        }
        if !is_test_function(&name) {
            if is_checkpoint_only_function(&name, child, source) {
                file.unattributed.push(name.clone());
                // A Fuzz target takes a *testing.F, which reports an outcome
                // the same way a *testing.T does. An Example takes nothing at
                // all, so the only honest status for it is that it ran: `go
                // test` fails the run when an Example's output does not match,
                // and the run's own exit code carries that.
                // Of these, only a Fuzz target takes a parameter at all, and
                // only a `*testing.F` makes it one.
                let record = match parameter_name(child, source) {
                    Some(parameter) => {
                        format!("defer {alias}.Unattributed({parameter}, \"{name}\")();")
                    }
                    None => format!(
                        "defer func() {{ {alias}.Ran(\"{name}\", \"unknown\"); {alias}.Checkpoint() }}();"
                    ),
                };
                file.edits.push(GoEdit {
                    at: body.start_byte() + 1,
                    rank: 100,
                    text: record,
                });
            }
            continue;
        }
        // `func TestX(t *testing.T)` is a test; `func TestX(b *testing.B)` is
        // not, whatever its name suggests.
        if parameter_type(child, source).as_deref() != Some("*testing.T") {
            continue;
        }
        file.tests.push(name.clone());
        // Serialised, and the test pauses itself: the announcement waits until
        // `t.Parallel()` has returned, which is when this test is the one
        // running.
        let announce_at = if serialised && calls_parallel(body, source) {
            own_parallel_call_end(body, source).unwrap_or(body.start_byte() + 1)
        } else {
            body.start_byte() + 1
        };
        if calls_parallel(body, source) && !serialised {
            // Announcing it would bind whatever runs next to this test, and
            // what runs next includes the other parallel tests. Its coverage
            // still counts run-wide; it simply belongs to no test, which is
            // the truth rather than a guess dressed as a measurement.
            //
            // It still gets a checkpoint. Go resumes parallel tests after the
            // serial ones are done, so without one there is no announcement
            // left to sweep at and everything the parallel phase reached sits
            // in the probe array until the process ends -- which, where the
            // end-of-run write is never reached, means it is never recorded.
            file.unattributed.push(name.clone());
            // Named, with its real outcome, and credited with nothing. Leaving
            // it out of the evidence entirely was what made a suite of
            // parallel tests publish zero tests: `runs <id> test <name>`
            // answered "Test not found" for a test that had just passed, and
            // affected-test selection returned an empty set for a change those
            // tests exercised.
            let record = match parameter_name(child, source) {
                Some(parameter) => {
                    format!("defer {alias}.Unattributed({parameter}, \"{name}\")();")
                }
                // `func TestX(*testing.T)` names nothing to read an outcome
                // from, and is reported as having passed unless the run says
                // otherwise -- the same rule the announced path uses.
                None => format!(
                    "defer func() {{ {alias}.Ran(\"{name}\", \"passed\"); {alias}.Checkpoint() }}();"
                ),
            };
            file.edits.push(GoEdit {
                at: body.start_byte() + 1,
                rank: 100,
                text: record,
            });
            continue;
        }
        // Straight to the runtime, with nothing of the package's own between
        // them: zap builds one of its test files alone in a directory of its
        // own, where no generated file is beside it.
        // On the line it follows, and ended with a semicolon. Lines of its own
        // moved every line below them: a failure in the third test of a file
        // read `crypto_test.go:26` for line 21. The semicolon matters: a body
        // written on one line puts its first statement straight after the
        // brace, and an announcement run into it would not compile. After
        // `t.Parallel()` it needs one before it as well.
        let after = if announce_at == body.start_byte() + 1 {
            ""
        } else {
            "; "
        };
        let announcement = match parameter_name(child, source) {
            Some(parameter) => {
                format!("{after}defer {alias}.Test({parameter}, \"{name}\")();")
            }
            None => format!("{after}defer {alias}.EnterTest(\"{name}\")();"),
        };
        file.edits.push(GoEdit {
            at: announce_at,
            rank: 100,
            text: announcement,
        });
    }
    // Every edit names the runtime, and an import nothing names does not
    // compile.
    if !file.edits.is_empty()
        && let Some(import) = import_edit_in(&tree, alias, RUNTIME_IMPORT)
    {
        file.edits.push(import);
    }
    Ok(file)
}

/// Where a test's own `t.Parallel()` call ends, if it makes one directly.
///
/// `t.Parallel()` does not return until the serial phase is over and this test
/// is the one being run, so a statement after it runs with the test actually
/// running. That is the only place an announcement can go when the run is
/// serialised: at the top of the body it would fire while every other parallel
/// test was also entering and pausing, all of them open at once, and the
/// runtime would rightly give up on attributing any of them.
///
/// Only a call the test makes itself counts. `t.Parallel()` inside a subtest
/// closure pauses the subtest, not this function, so there is nothing to wait
/// for here.
fn own_parallel_call_end(body: Node, source: &str) -> Option<usize> {
    // A block holds its statements in a `statement_list`, not directly, so the
    // statements are one level further down than a block's own children.
    let statements = {
        let mut cursor = body.walk();
        body.children(&mut cursor)
            .find(|child| child.kind() == "statement_list")
            .unwrap_or(body)
    };
    // A body that calls `t.Parallel()` has a statement at least.
    let mut cursor = statements.walk();
    statements
        .children(&mut cursor)
        .filter(Node::is_named)
        .find_map(|statement| {
            // The grammar wraps a call standing alone as a statement in an
            // `expression_statement`; it is never a statement's child on its own.
            let call = match statement.kind() {
                "expression_statement" => match statement.named_child(0) {
                    Some(inner) if inner.kind() == "call_expression" => inner,
                    // Some other expression standing alone -- a channel receive,
                    // say -- which is not the call being looked for; the next
                    // statement might be.
                    _ => return None,
                },
                _ => return None,
            };
            callee(call, source)
                .is_some_and(|function| function.ends_with(".Parallel"))
                .then(|| statement.end_byte())
        })
}

/// What a call expression calls, as written; nothing for any other node.
/// The grammar gives every call its function, even in a tree it recovered.
fn callee<'s>(node: Node, source: &'s str) -> Option<&'s str> {
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node
        .child_by_field_name("function")
        .expect("a call has its function");
    Some(source[function.byte_range()].trim_end())
}

/// Whether a test hands itself to Go's parallel scheduler.
///
/// Detected from the source rather than at runtime, because by the time
/// `t.Parallel()` returns the test has already been descheduled and anything
/// observed afterwards may belong to another one.
fn calls_parallel(node: Node, source: &str) -> bool {
    if callee(node, source).is_some_and(|function| function.ends_with(".Parallel")) {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(Node::is_named)
        .any(|child| calls_parallel(child, source))
}

fn wrap_run_calls(
    node: Node,
    source: &str,
    alias: &str,
    evidence: &str,
    edits: &mut Vec<GoEdit>,
) -> bool {
    if callee(node, source).is_some_and(|function| function.ends_with(".Run")) {
        edits.push(GoEdit {
            at: node.start_byte(),
            rank: 50,
            text: format!("{alias}.Finish("),
        });
        edits.push(GoEdit {
            at: node.end_byte(),
            rank: 50,
            text: format!(", \"{evidence}\")"),
        });
        return true;
    }
    let mut cursor = node.walk();
    let mut wrapped = false;
    for child in node.children(&mut cursor) {
        if child.is_named() {
            wrapped |= wrap_run_calls(child, source, alias, evidence, edits);
        }
    }
    wrapped
}

/// The runtime's file that sizes the probe array for `probe_count` probes,
/// rounded up: an edit that adds or removes a few leaves the file, and so
/// what Go built of the runtime, as they were.
pub fn probe_size_file(probe_count: usize) -> String {
    format!(
        "// Code generated by Supercov. DO NOT EDIT.\n\npackage supercov\n\nconst size = {}\n",
        probe_count.max(1).next_multiple_of(1024)
    )
}

/// What a `TestMain` of the author's arms the runtime with, where the counts
/// go once the project's probes are counted: [`Harness::completed`].
const SIZES: &str = "__supercovSizes";

/// A directory's generated test file.
pub const GENERATED_TEST_FILE: &str = "supercov_generated_test.go";

/// A test file, as the file generated beside it sees it.
#[derive(Debug, Clone, Default)]
pub struct HarnessedFile {
    /// It is one of the directory's external tests, `foo_test` beside `foo`.
    pub external: bool,
    /// What must hold for the build to take it, as a `//go:build` line says
    /// it; nothing where every build does.
    pub constraint: Option<String>,
    pub declares_test_main: bool,
}

/// What a directory's tests are told of the run.
pub struct Harness<'a> {
    pub alias: &'a str,
    pub import: &'a str,
    pub probe_count: usize,
    pub decision_widths: &'a [u8],
    pub evidence_path: &'a str,
}

/// When the build takes any of `files`, always being an expression that says
/// nothing: never where there is none.
fn any_built<'a>(files: impl Iterator<Item = &'a HarnessedFile>) -> Option<Option<String>> {
    let conditions = files
        .map(|file| file.constraint.as_deref())
        .collect::<BTreeSet<_>>();
    (!conditions.is_empty()).then(|| {
        let conditions = conditions.into_iter().collect::<Option<Vec<_>>>()?;
        Some(conditions.join(" || "))
    })
}

impl Harness<'_> {
    /// The number of probes, and each decision's conditions. The runtime
    /// sizes a decision's vector from this, so a width that is wrong would
    /// record vectors of the wrong shape.
    fn sizes(&self) -> String {
        let widths = self
            .decision_widths
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        format!("{}, []uint8{{{widths}}}", self.probe_count)
    }

    /// An instrumented test file with what was not known as it was
    /// instrumented: where the runtime is imported from, and its sizes.
    pub fn completed(&self, text: &str) -> String {
        text.replace(RUNTIME_IMPORT, self.import)
            .replace(SIZES, &self.sizes())
    }

    /// The file that gives one directory's tests the `TestMain` that arms the
    /// runtime and writes what it recorded, where the author wrote none. The
    /// directory's own package is `package`.
    ///
    /// Go builds the tests into one program from two packages at most, `foo`
    /// and the external `foo_test`, with one `TestMain` between them. Which of
    /// the author's files are in the build is the build's to say, by its tags
    /// and the system it is for, so the generated file repeats what the files
    /// it is there for are constrained by: a `TestMain` behind `//go:build
    /// integration` leaves room for a generated one in every other build, and
    /// a directory of nothing but such tests has no test file, as it has
    /// without Supercov.
    pub fn test_main(&self, package: &str, tests: &[HarnessedFile]) -> Option<String> {
        let any = any_built(tests.iter())?;
        let condition = match any_built(tests.iter().filter(|file| file.declares_test_main)) {
            None => any,
            Some(own) => {
                let any = any.map_or_else(String::new, |any| format!("({any}) && "));
                Some(format!("{any}!({})", own?))
            }
        };
        // In a package every build tests: a file added to one the build does
        // not test compiles it for nothing.
        let suffix = [("", false), ("_test", true)]
            .into_iter()
            .map(|(suffix, external)| {
                let of = tests.iter().filter(|file| file.external == external);
                (suffix, any_built(of))
            })
            .filter(|(_, built)| built.is_some())
            .min_by_key(|(_, built)| *built != Some(None))
            .map(|(suffix, _)| suffix)
            .expect("a test is of one package or the other");
        let Self {
            alias,
            import,
            evidence_path,
            ..
        } = self;
        let sizes = self.sizes();
        let constraint = condition.map_or_else(String::new, |expression| {
            format!("//go:build {expression}\n\n")
        });
        Some(format!(
            "// Code generated by Supercov. DO NOT EDIT.\n\n{constraint}package {package}{suffix}\n\nimport (\n\t\"os\"\n\t\"testing\"\n\n\t{alias} \"{import}\"\n)\n\nfunc TestMain(m *testing.M) {{\n\t{alias}.Arm({sizes})\n\t{alias}.Destination(\"{evidence_path}\", false)\n\tos.Exit({alias}.Finish(m.Run(), \"{evidence_path}\"))\n}}\n"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::go_instrumenter::rewrite;

    fn instrumented(source: &str) -> (GoTestFile, String) {
        let file =
            instrument_test_file(source, "__supercov", "evidence.bin", false).expect("instrument");
        let out = rewrite(source, &file.edits);
        parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        (file, without_positions(&out))
    }

    /// The rewritten text without the comments that tell Go where what
    /// follows an insertion was written (`/*line :9:10*/`), which is how the
    /// tests here read it.
    fn without_positions(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find("/*line :") {
            out.push_str(&rest[..at]);
            let end = rest[at..].find("*/").expect("a comment ends") + 2;
            rest = &rest[at + end..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn go_s_own_rule_decides_what_counts_as_a_test() {
        // `Test` followed by a non-lowercase rune, taking *testing.T. A
        // benchmark named like a test is not one, and neither is a helper.
        let (file, _) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc Test(t *testing.T) {}\nfunc TestOne(t *testing.T) {}\nfunc Testify(t *testing.T) {}\nfunc TestBench(b *testing.B) {}\nfunc helper(t *testing.T) {}\n",
        );
        // Bare `Test` counts; `Testify` does not, because the rune after the
        // prefix is lowercase. This is the toolchain's rule, not a guess at it.
        assert_eq!(file.tests, ["Test", "TestOne"]);
    }

    #[test]
    fn an_existing_test_main_is_wrapped_rather_than_deferred_into() {
        // `os.Exit(m.Run())` runs no deferred function, so a defer here would
        // produce no evidence for exactly the projects with the most careful
        // harness. The run call is wrapped instead.
        let (file, out) = instrumented(
            "package p\n\nimport (\n\t\"os\"\n\t\"testing\"\n)\n\nfunc TestMain(m *testing.M) {\n\tos.Exit(m.Run())\n}\n",
        );
        assert!(file.declares_test_main);
        assert!(
            out.contains("__supercov.Finish(m.Run(), \"evidence.bin\")"),
            "{out}"
        );
        let completed = harness().completed(&out);
        assert!(
            completed.contains("__supercov.Arm(42, []uint8{2, 3}); __supercov.Destination(")
                && completed.contains("import __supercov \"example.com/rt\""),
            "{completed}"
        );
        assert!(
            !out.contains("defer __supercov.Write"),
            "a defer would never run:\n{out}"
        );
    }

    #[test]
    fn a_package_without_test_main_gets_one_and_never_two() {
        // Go allows a package exactly one TestMain, so it is generated only
        // where the package has none.
        let generated = harness().test_main("p", &[file("")]).expect("one file");
        assert!(
            generated.contains("__supercov.Arm(42, []uint8{2, 3})"),
            "the runtime sizes its vectors from this:\n{generated}"
        );
        assert!(
            generated.contains("func TestMain(m *testing.M)"),
            "{generated}"
        );
        assert!(
            generated.contains("os.Exit"),
            "the generated harness preserves the exit code"
        );
        assert_eq!(harness().test_main("p", &[main("")]), None);
    }

    fn harness() -> Harness<'static> {
        Harness {
            alias: "__supercov",
            import: "example.com/rt",
            probe_count: 42,
            decision_widths: &[2, 3],
            evidence_path: "e.bin",
        }
    }

    /// A test file, constrained by `constraint` where that says anything.
    fn file(constraint: &str) -> HarnessedFile {
        HarnessedFile {
            constraint: (!constraint.is_empty()).then(|| constraint.to_owned()),
            ..HarnessedFile::default()
        }
    }

    fn main(constraint: &str) -> HarnessedFile {
        HarnessedFile {
            declares_test_main: true,
            ..file(constraint)
        }
    }

    fn external(file: HarnessedFile) -> HarnessedFile {
        HarnessedFile {
            external: true,
            ..file
        }
    }

    #[test]
    fn a_directory_s_tests_get_one_test_main_in_every_build_that_has_them() {
        for (tests, expected) in [
            // Tests of one package, its own or an external one.
            (vec![file("")], Some("package p|always")),
            (vec![external(file(""))], Some("package p_test|always")),
            // Two packages are one program.
            (vec![file(""), external(file(""))], Some("package p|always")),
            // The author's TestMain stands for the program's, in either.
            (vec![main("")], None),
            (vec![file(""), external(main(""))], None),
            // One the build may leave out leaves room for a generated one.
            (
                vec![file(""), main("(integration)")],
                Some("package p|!((integration))"),
            ),
            // A directory with no test file in this build has none for ours.
            (
                vec![external(file("(integration)"))],
                Some("package p_test|(integration)"),
            ),
            (
                vec![file("(unix)"), file("(windows)"), main("(windows)")],
                Some("package p|((unix) || (windows)) && !((windows))"),
            ),
            // It goes where the build always has a test.
            (
                vec![file("(linux)"), external(file(""))],
                Some("package p_test|always"),
            ),
            (
                vec![file(""), external(file("(linux)"))],
                Some("package p|always"),
            ),
            (vec![], None),
        ] {
            let generated = harness().test_main("p", &tests).map(|text| {
                parse(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
                let mut lines = text.lines().skip(2);
                let first = lines.next().unwrap();
                match first.strip_prefix("//go:build ") {
                    Some(constraint) => format!("{}|{constraint}", lines.nth(1).unwrap()),
                    None => format!("{first}|always"),
                }
            });
            assert_eq!(generated.as_deref(), expected, "{tests:?}");
        }
    }

    #[test]
    fn a_serialised_parallel_test_is_announced_after_it_resumes() {
        // `t.Parallel()` does not return until the serial phase is over, so an
        // announcement above it fires while every other parallel test is also
        // entering and pausing. All of them would be open at once and the
        // runtime would give up attributing any of them -- which is how asking
        // for exact attribution produced a run with no tests in it at all.
        let file = instrument_test_file(
            "package p\n\nimport \"testing\"\n\nfunc TestParallel(t *testing.T) {\n\tt.Parallel()\n\tdoWork()\n}\n",
            "__supercov",
            "evidence.bin",
            true,
        )
        .expect("instrument");
        let out = rewrite(
            "package p\n\nimport \"testing\"\n\nfunc TestParallel(t *testing.T) {\n\tt.Parallel()\n\tdoWork()\n}\n",
            &file.edits,
        );
        parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        assert!(file.unattributed.is_empty(), "{file:?}");
        let parallel = out.find("t.Parallel()").expect("the call");
        let announced = out
            .find("__supercov.Test(t, \"TestParallel\")")
            .expect("announced");
        assert!(
            parallel < announced,
            "the announcement has to wait for the test to resume:\n{out}"
        );
    }

    /// Run in parallel, a test that pauses itself belongs to no test: it is
    /// named with its outcome, read from its parameter, or reported passed
    /// where it names none.
    #[test]
    fn a_parallel_test_left_unserialised_is_named_with_no_coverage() {
        let source = "package p\n\nimport \"testing\"\n\nfunc TestNamed(t *testing.T) {\n\tt.Parallel()\n}\n\nfunc TestUnnamed(*testing.T) {\n\tsuite.Parallel()\n}\n";
        let file =
            instrument_test_file(source, "__supercov", "evidence.bin", false).expect("instrument");
        assert_eq!(file.unattributed, ["TestNamed", "TestUnnamed"]);
        let out = rewrite(source, &file.edits);
        parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        assert!(
            out.contains("defer __supercov.Unattributed(t, \"TestNamed\")();"),
            "{out}"
        );
        assert!(
            out.contains("__supercov.Ran(\"TestUnnamed\", \"passed\")"),
            "{out}"
        );
    }

    #[test]
    fn a_serialised_run_leaves_a_serial_test_where_it_was() {
        // `serialised` only moves the announcement for a test that pauses
        // itself. A serial test in the same run has no `t.Parallel()` to wait
        // for, and putting its announcement anywhere but the top of the body
        // would leave whatever ran first uncredited.
        //
        // Measured rather than guessed: the decision that reads `serialised &&
        // calls_parallel(..)` had no witness for the second operand until this
        // existed, so nothing showed the two apart.
        let source =
            "package p\n\nimport \"testing\"\n\nfunc TestSerial(t *testing.T) {\n\tdoWork()\n}\n";
        let file =
            instrument_test_file(source, "__supercov", "evidence.bin", true).expect("instrument");
        let out = rewrite(source, &file.edits);
        parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        assert!(file.unattributed.is_empty(), "{file:?}");
        let announced = out
            .find("__supercov.Test(t, \"TestSerial\")")
            .expect("announced");
        let work = out.find("doWork()").expect("body");
        assert!(
            announced < work,
            "a serial test is announced before anything it calls:\n{out}"
        );
    }

    #[test]
    fn a_test_file_is_read_past_whatever_else_it_declares() {
        // A `_test.go` holds more than functions -- fixtures, tables, helper
        // types -- and the scan has to walk past all of it rather than stop.
        let (file, out) = instrumented(concat!(
            "package p\n\nimport \"testing\"\n\n",
            "type fixture struct{ n int }\n\n",
            "var cases = []fixture{{1}, {2}}\n\n",
            "const limit = 3\n\n",
            "func TestOne(t *testing.T) {\n\tdoWork()\n}\n",
        ));
        assert_eq!(file.tests, ["TestOne"]);
        assert!(out.contains("__supercov.Test(t, \"TestOne\")"), "{out}");
    }

    #[test]
    fn a_parallel_call_is_found_wherever_the_test_makes_it() {
        // `t.Parallel()` first is the shape every other test here uses, and it
        // is not the shape most suites are written in: a test sets something
        // up and then hands itself to the scheduler. The scan has to walk past
        // whatever came before, which is a path nothing exercised -- the
        // measurement showed the statement loop only ever matching on its
        // first look.
        let source = concat!(
            "package p\n\nimport \"testing\"\n\n",
            "func TestLater(t *testing.T) {\n",
            "\tsetUp()\n",
            "\tname := \"x\"\n",
            "\t<-ready\n",
            "\tt.Parallel()\n",
            "\tdoWork(name)\n}\n",
        );
        let file =
            instrument_test_file(source, "__supercov", "evidence.bin", true).expect("instrument");
        let out = rewrite(source, &file.edits);
        parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        assert!(file.unattributed.is_empty(), "{file:?}");
        let parallel = out.find("t.Parallel()").expect("the call");
        let announced = out
            .find("__supercov.Test(t, \"TestLater\")")
            .expect("announced");
        assert!(
            parallel < announced,
            "the announcement still waits for the call, wherever it is:\n{out}"
        );
        // And it waits for that call rather than landing after the setup it
        // happened to follow.
        let work = out.find("doWork(name)").expect("body");
        assert!(announced < work, "{out}");
    }

    #[test]
    fn a_function_with_no_body_is_walked_past() {
        // Go declares a function with no body when the implementation is in
        // assembly. It is not a test, it has nothing to instrument, and the
        // scan has to keep going rather than reach for a body that is not
        // there.
        let (file, out) = instrumented(concat!(
            "package p\n\nimport \"testing\"\n\n",
            "func fastSum(a, b int) int\n\n",
            "func TestOne(t *testing.T) {\n\tdoWork()\n}\n",
        ));
        assert_eq!(file.tests, ["TestOne"]);
        assert!(out.contains("__supercov.Test(t, \"TestOne\")"), "{out}");
    }

    /// Serialised, a test that pauses itself only inside an `if` makes no
    /// call of its own to wait for: it is announced at the top of its body.
    #[test]
    fn a_serialised_test_that_pauses_only_conditionally_is_announced_first() {
        let source = "package p\n\nimport \"testing\"\n\nfunc TestMaybe(t *testing.T) {\n\tdoWork()\n\tif slow {\n\t\tt.Parallel()\n\t}\n}\n";
        let file =
            instrument_test_file(source, "__supercov", "evidence.bin", true).expect("instrument");
        let out = rewrite(source, &file.edits);
        let announced = out
            .find("__supercov.Test(t, \"TestMaybe\")")
            .expect("announced");
        assert!(announced < out.find("doWork()").unwrap(), "{out}");
        // A file of nothing at all has no declaration to walk.
        let empty = instrument_test_file("", "__supercov", "evidence.bin", false);
        assert!(empty.unwrap().edits.is_empty());
    }

    #[test]
    fn a_test_file_with_nothing_in_it_is_read_without_complaint() {
        // The loop over a file's declarations has to survive having none.
        let file = instrument_test_file("package p\n", "__supercov", "evidence.bin", false)
            .expect("instrument");
        assert!(file.tests.is_empty());
        assert!(file.edits.is_empty(), "{file:?}");
        assert!(!file.declares_test_main);
    }

    #[test]
    fn a_parallel_test_is_named_rather_than_attributed_by_guesswork() {
        // Go runs these alongside each other. Binding probes to whichever was
        // most recently announced would produce per-test numbers that look
        // exact and are not; the coverage still counts run-wide.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestSerial(t *testing.T) {\n\tdoWork()\n}\n\nfunc TestParallel(t *testing.T) {\n\tt.Parallel()\n\tdoWork()\n}\n",
        );
        assert_eq!(file.tests, ["TestSerial", "TestParallel"]);
        assert_eq!(file.unattributed, ["TestParallel"]);
        assert!(out.contains("__supercov.Test(t, \"TestSerial\")"), "{out}");
        // It is named, and it claims nothing. Those are different edits: the
        // announcement binds whatever runs next to the test, and what runs
        // next includes the other parallel tests. This one records that the
        // test ran and how it ended, and credits it with no coverage at all.
        //
        // Leaving the name out entirely was the other extreme, and it read
        // downstream as a test that never ran: a package of nothing but
        // parallel tests published zero tests, so asking for one by name
        // answered "Test not found" for a test that had just passed.
        assert!(
            out.contains("__supercov.Unattributed(t, \"TestParallel\")"),
            "{out}"
        );
        assert!(
            !out.contains("__supercov.Test(t, \"TestParallel\")"),
            "a parallel test must not claim what ran beside it:\n{out}"
        );
    }

    #[test]
    fn a_file_gains_the_runtime_s_import_only_where_it_names_the_runtime() {
        // Go rejects an import nothing mentions, so one in a file nothing was
        // put into does not fail to measure -- it fails to compile, and
        // Supercov breaks the suite it was asked to measure.
        for (body, names) in [
            (
                "import \"testing\"\n\nfunc TestWork(t *testing.T) {\n\tdoWork()\n}\n",
                true,
            ),
            (
                "import \"testing\"\n\nfunc FuzzWork(f *testing.F) {\n\tdoWork()\n}\n",
                true,
            ),
            (
                "func ExampleWork() {\n\tdoWork()\n\t// Output: 1\n}\n",
                true,
            ),
            // `export_test.go`, which shows the external tests what is not
            // exported.
            ("var Hidden = hidden\n", false),
        ] {
            let (file, out) = instrumented(&format!("package p\n\n{body}"));
            assert_eq!(out.contains(RUNTIME_IMPORT), names, "{out}");
            assert_eq!(out.contains("__supercov."), names, "{out}");
            assert_eq!(file.edits.is_empty(), !names, "{file:?}");
        }
    }

    #[test]
    fn a_test_whose_subtests_run_in_parallel_cannot_claim_them_either() {
        // `t.Run(name, func(t *testing.T) { t.Parallel() })` is how a Go suite
        // usually reaches for parallelism, and it is the same problem one
        // level down: Go resumes the parallel subtests after the parent
        // returns, so what they reach arrives with no announcement standing
        // and cannot be credited to the parent that started them.
        //
        // The parent is therefore checkpointed rather than announced. It costs
        // the parent its own attribution -- the serial part of its body is
        // swept in with the rest -- which is the honest reading: nothing can
        // say which of the two it came from.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestGroup(t *testing.T) {\n\tsetUp()\n\tfor _, c := range cases {\n\t\tt.Run(c.name, func(t *testing.T) {\n\t\t\tt.Parallel()\n\t\t\tdoWork(c)\n\t\t})\n\t}\n}\n",
        );
        assert_eq!(file.tests, ["TestGroup"]);
        assert_eq!(file.unattributed, ["TestGroup"]);
        assert!(
            !out.contains("__supercov.Test(t, \"TestGroup\")"),
            "a parent cannot claim what its parallel subtests reached:\n{out}"
        );
        assert!(
            out.contains("__supercov.Unattributed(t, \"TestGroup\")"),
            "{out}"
        );

        // Where the subtests are serial there is nothing to run beside them,
        // and the parent is named for all of it as before.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestGroup(t *testing.T) {\n\tt.Run(\"one\", func(t *testing.T) {\n\t\tdoWork()\n\t})\n}\n",
        );
        assert!(file.unattributed.is_empty(), "{file:?}");
        assert!(out.contains("__supercov.Test(t, \"TestGroup\")"), "{out}");
    }

    #[test]
    fn an_example_is_swept_even_though_it_cannot_be_announced() {
        // `go test` runs an Example with an Output comment like any other
        // test, and a Fuzz target runs its seed corpus, but neither takes a
        // *testing.T and neither can be attributed. What they reach still has
        // to be swept before they return: where TestMain never returns --
        // goleak's VerifyTestMain exits the process itself -- the only writes
        // are the ones made at a boundary, and anything reached after the last
        // one is never recorded. samber/lo has three and a half thousand lines
        // of examples, and reported between 74% and 95% of one unchanged suite
        // depending on which test finished last.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc ExampleWork() {\n\tdoWork()\n\t// Output: 1\n}\n\nfunc FuzzWork(f *testing.F) {\n\tdoWork()\n}\n\nfunc Examples(t *testing.T) {\n\tdoWork()\n}\n\nfunc ExampleHelper(x int) {\n\tdoWork()\n}\n\nfunc FuzzNothing() {\n\tdoWork()\n}\n",
        );
        // Both are swept before they return, and both are named for having
        // run. The Example sweeps by name because it has no receiver to read
        // an outcome from.
        assert!(
            out.contains("Ran(\"ExampleWork\", \"unknown\"); __supercov.Checkpoint()"),
            "{out}"
        );
        // A Fuzz target takes a *testing.F, which reports an outcome the same
        // way a *testing.T does, so its status is read rather than guessed.
        assert!(
            out.contains("__supercov.Unattributed(f, \"FuzzWork\")"),
            "{out}"
        );
        assert!(
            file.unattributed.contains(&"ExampleWork".to_owned()),
            "{file:?}"
        );
        assert!(
            file.unattributed.contains(&"FuzzWork".to_owned()),
            "{file:?}"
        );
        // `Examples` is an ordinary function whose name starts with the word,
        // exactly as `Testify` is, and one taking arguments is not an example
        // `go test` will ever run.
        assert!(file.tests.is_empty(), "{file:?}");
        assert!(!out.contains("\"Examples\""), "{out}");
        assert!(!out.contains("\"ExampleHelper\""), "{out}");
        // Nor is a Fuzz function that takes no *testing.F.
        assert!(!out.contains("\"FuzzNothing\""), "{out}");
    }

    #[test]
    fn the_announcement_uses_whatever_the_test_called_its_t() {
        // `t` is the convention, not a rule. A harness that assumed it would
        // fail to compile on the files that chose otherwise.
        let (_, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestOne(tt *testing.T) {\n\tdoWork()\n}\n",
        );
        assert!(out.contains("__supercov.Test(tt, \"TestOne\")"), "{out}");
    }

    #[test]
    fn a_test_that_names_no_t_still_gets_bound() {
        // `func TestX(*testing.T)` is legal Go and there is nothing to read an
        // outcome from, so it announces itself directly and is reported as
        // having passed unless the run says otherwise.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestOne(*testing.T) {\n\tdoWork()\n}\n",
        );
        assert_eq!(file.tests, ["TestOne"]);
        assert!(out.contains("__supercov.EnterTest(\"TestOne\")"), "{out}");
    }

    #[test]
    fn a_test_file_using_go_1_26_new_is_still_instrumented() {
        // A source file that could not be parsed was dropped and the run went
        // on; a test file that could not be parsed took the whole run down
        // with it, exit 1. Both came from the same construct, and neither is
        // the author's mistake -- `new` has taken a value since Go 1.26.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {\n\twant := new(\"hello\")\n\tif *greet() != *want {\n\t\tt.Fatal(\"bad\")\n\t}\n}\n",
        );
        assert_eq!(file.tests, ["TestOne"]);
        assert!(out.contains("__supercov.Test(t, \"TestOne\")"), "{out}");
        // And what is written back is the author's own file, not the stand-in
        // the parse read.
        assert!(out.contains("new(\"hello\")"), "{out}");
        assert!(!out.contains("nEw"), "{out}");
    }

    #[test]
    fn a_test_announces_itself_before_anything_it_calls() {
        let (_, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {\n\tdoWork()\n}\n",
        );
        let body = out.find("TestOne").unwrap();
        let enter = out
            .find("__supercov.Test(t, \"TestOne\")")
            .expect("announcement");
        let work = out.find("doWork()").unwrap();
        assert!(body < enter && enter < work, "{out}");
    }

    #[test]
    fn a_test_written_on_one_line_still_compiles() {
        // A body on one line puts its first statement immediately after the
        // brace. An announcement inserted there with nothing after it runs
        // straight into that statement, and the file stops being Go -- so
        // Supercov breaks the suite it was asked to measure.
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) { if work() != 1 { t.Fatal(\"no\") } }\n",
        );
        assert_eq!(file.tests, ["TestOne"]);
        // `instrumented` parses the result, so reaching here is most of the
        // claim; this says the announcement ends before the statement begins.
        assert!(
            out.contains("{defer __supercov.Test(t, \"TestOne\")(); if work() != 1"),
            "{out}"
        );

        // The same for a TestMain nobody spread over several lines.
        let (_, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestMain(m *testing.M) { os.Exit(m.Run()) }\n",
        );
        assert!(out.contains("Arm(__supercovSizes); "), "{out}");
    }

    #[test]
    fn a_rewritten_test_file_has_the_lines_it_had() {
        // Go reports a failure by its line. The announcement used to take two
        // lines of its own in every test, the import one more, and TestMain's
        // arming two: the third test of a file failed at `:26` for line 21.
        let source = "package p\n\nimport \"testing\"\n\nfunc TestMain(m *testing.M) {\n\tos.Exit(m.Run())\n}\n\nfunc TestOne(t *testing.T) {\n\tdoWork()\n}\n\nfunc TestParallel(t *testing.T) {\n\tt.Parallel()\n\tdoWork()\n}\n\nfunc FuzzIt(f *testing.F) {\n\tdoWork()\n}\n";
        for serialised in [false, true] {
            let file = instrument_test_file(source, "__supercov", "evidence", serialised).unwrap();
            let out = crate::go_instrumenter::rewrite(source, &file.edits);
            assert_eq!(out.lines().count(), source.lines().count(), "{out}");
            // And each line still begins as it did.
            for (written, rewritten) in source.lines().zip(out.lines()) {
                let start = written.split(['(', '{']).next().unwrap_or(written);
                assert!(
                    rewritten.starts_with(start),
                    "{written:?} became {rewritten:?}"
                );
            }
            parse(&out).unwrap();
        }
    }

    #[test]
    fn a_test_main_that_never_calls_run_makes_the_runtime_persist_eagerly() {
        // The idiomatic TestMain ends in os.Exit(m.Run()), which the harness
        // wraps so everything is written at the end. A TestMain that hands `m`
        // to something else -- goleak's VerifyTestMain, testcontainers, a
        // hand-written harness -- runs the suite and exits itself, and Go can
        // run no code on os.Exit. Then the only evidence that survives is what
        // was already written, so every checkpoint has to persist rather than
        // wait out the window: samber/lo's parallel phase finishes inside one,
        // and with a window it recorded 36% of its statements where the same
        // run records 86% without.
        let (_, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc TestMain(m *testing.M) {\n\tgoleak.VerifyTestMain(m)\n}\n",
        );
        assert!(
            out.contains(".Destination(\"evidence.bin\", true)"),
            "{out}"
        );
        assert!(
            !out.contains(".Finish("),
            "there is no m.Run() here to wrap:\n{out}"
        );

        // Where the end-of-run write does happen, the window is safe and the
        // per-test write is not paid.
        let (_, out) = instrumented(
            "package p\n\nimport (\n\t\"os\"\n\t\"testing\"\n)\n\nfunc TestMain(m *testing.M) {\n\tos.Exit(m.Run())\n}\n",
        );
        assert!(
            out.contains(".Destination(\"evidence.bin\", false)"),
            "{out}"
        );
        assert!(out.contains(".Finish(m.Run()"), "{out}");
    }

    /// A Fuzz-named function that takes a `*testing.T` is a helper; a Fuzz
    /// target whose `*testing.F` is `_` is recorded as having run, as an
    /// Example is; and a test whose `*testing.T` is `_` is still announced.
    #[test]
    fn a_parameter_named_nothing_is_not_read() {
        let (file, out) = instrumented(
            "package p\n\nimport \"testing\"\n\nfunc FuzzHelper(t *testing.T) {}\nfunc FuzzBlank(_ *testing.F) {}\nfunc TestBlank(_ *testing.T) {}\n",
        );
        assert_eq!(file.unattributed, ["FuzzBlank"]);
        assert_eq!(file.tests, ["TestBlank"]);
        assert!(
            out.contains("__supercov.Ran(\"FuzzBlank\", \"unknown\")"),
            "{out}"
        );
        assert!(!out.contains("FuzzHelper\", \"unknown\""), "{out}");
    }

    /// The runtime's import goes after the package clause; a file with none
    /// gets none, rather than one in the wrong place.
    #[test]
    fn a_file_with_no_package_clause_gets_no_import() {
        let file = instrument_test_file(
            "func TestMain(m *testing.M) { m.Run() }\n",
            "__supercov",
            "evidence.bin",
            false,
        )
        .unwrap();
        assert!(file.declares_test_main);
        assert!(
            !file.edits.iter().any(|edit| edit.text.contains("import")),
            "{:?}",
            file.edits
        );
    }
}
