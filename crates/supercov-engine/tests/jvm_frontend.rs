//! End-to-end proof that instrumented Java compiles, runs, and reports truly.
//!
//! The parser tests hold that rewritten source still parses. Only a real JDK
//! can say it compiles, that `javac -Xlint:all` is content with it, and that
//! the evidence says what actually happened. Skips without a JDK rather than
//! failing a suite the machine cannot run.

use std::path::{Path, PathBuf};
use std::process::Command;

use supercov_engine::coverage_analysis::PointKind;
use supercov_engine::jvm_instrumenter::{
    JvmFileObligations, JvmLanguage, RUNTIME_CLASS, build_jvm_obligations, rewrite,
};
use supercov_engine::owned_evidence::{
    OwnedRunInputs, OwnedTestOutcome, build_frontend_run, jvm_coverage_model, jvm_declaration,
    read_ends, read_evidence,
};

mod common;

fn temporary(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "supercov-jvm-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

const SOURCE: &str = r#"public class Classify {
    public static String classify(int a, boolean b) {
        if (a > 10 && b) {
            return "big";
        }
        if (a == 0) return "zero";
        return "small";
    }

    public static boolean recursive(int n) {
        if ((n > 0 && recursive(n - 1)) || n == 0) return true;
        return false;
    }

    public static boolean assigning(int n) {
        int x;
        if (n > 0 && (n == 1 ? (x = assigning(n - 1) ? 1 : 0) > 0 : false)) return x == 1;
        return n == 0;
    }
}
"#;

// Inside recursive(0) the middle operand is skipped. When that call
// returns, the outer evaluation still has its first operand and skips
// the last. Each invocation must report its own complete vector.
fn check_recursive(vectors: &[supercov_engine::owned_evidence::PackedVector]) {
    let mut keys = vectors
        .iter()
        .filter(|v| v.decision == 1)
        .map(|v| {
            (
                v.key & 0xFF_FFFF,
                (v.key >> 24) & 0xFF_FFFF,
                (v.key >> 48) & 1,
            )
        })
        .collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, [(0b011, 0b011, 1), (0b101, 0b100, 1)]);
}

#[test]
fn instrumented_java_compiles_and_reports_what_actually_ran() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("frontend");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");

    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Classify.java",
        SOURCE,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    write(&root, "Classify.java", &rewrite(SOURCE, &obligations.edits));

    // The harness a generator will produce; written by hand here so the
    // instrumenter is what is under test.
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime source")
            .replace("PROBE_COUNT = 0;", &format!("PROBE_COUNT = {probes};")),
    );
    let widths = obligations
        .decision_widths
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    write(
        &root,
        "Harness.java",
        &format!(
            r#"import com.supercorp.supercov.Supercov;

public class Harness {{
    public static void main(String[] args) throws Exception {{
        Supercov.arm(new int[] {{{widths}}});
        Supercov.enterTest("testZero");
        Classify.classify(0, false);
        Supercov.exitTest();
        Supercov.enterTest("testBig");
        Classify.classify(20, true);
        Supercov.skipTest("disabled", "junit-platform", new String[0]);
        if (!Classify.recursive(1)) throw new AssertionError();
        if (!Classify.assigning(1) || Classify.assigning(2)) throw new AssertionError();
        Supercov.exitTest();
        Supercov.write("evidence.bin");
    }}
}}
"#
        ),
    );

    // -Xlint:all is stricter than the compiler's default and rejects shapes a
    // Java author would not accept in their tree.
    let compile = Command::new(&javac)
        .args([
            "-Xlint:all",
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Classify.java",
            "Harness.java",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "javac rejected instrumented source:\n{}\n--- source ---\n{}",
        String::from_utf8_lossy(&compile.stderr),
        rewrite(SOURCE, &obligations.edits)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Harness"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "the instrumented program failed:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    // The JVM transport is the same shape as Go's, so the same reader decodes
    // it. One format for every language is what keeps the report honest.
    let mut evidence = read_evidence(&std::fs::read(root.join("evidence.bin")).expect("evidence"))
        .expect("decode");
    read_ends(&mut evidence, &obligations.probes);
    // A skip while testBig was active must neither claim its probes nor
    // cause a false report that the two tests ran concurrently.
    assert_eq!(evidence.tests.len(), 3);
    assert!(evidence.tests.iter().all(|test| !test.unattributed));
    let disabled = evidence
        .tests
        .iter()
        .find(|t| t.name == "disabled")
        .unwrap();
    assert_eq!(disabled.status, "skipped");
    assert_eq!(disabled.duration_ms, Some(0));
    assert!(disabled.probes.is_empty() && disabled.vectors.is_empty());
    assert_eq!(evidence.widths, [2, 3, 2]);
    let big = evidence.tests.iter().find(|t| t.name == "testBig").unwrap();
    check_recursive(&big.vectors);

    let vectors = evidence
        .tests
        .iter()
        .flat_map(|test| {
            test.vectors
                .iter()
                .filter(|v| v.decision == 0)
                .map(|vector| vector.key)
        })
        .collect::<Vec<_>>();
    let unpack = |key: u64| {
        (
            key & 0xFF_FFFF,
            (key >> 24) & 0xFF_FFFF,
            (key >> 48) & 1 == 1,
        )
    };
    let mut assigning = big
        .vectors
        .iter()
        .filter(|v| v.decision == 2)
        .map(|v| unpack(v.key))
        .collect::<Vec<_>>();
    assigning.sort();
    assert_eq!(assigning, [(1, 0, false), (3, 1, false), (3, 3, true)]);
    let seen = vectors.iter().map(|key| unpack(*key)).collect::<Vec<_>>();
    // testZero: `a > 10` false, so `b` was never evaluated. If wrapping had
    // broken short-circuiting, bit 1 would be set and the instrumented program
    // would have computed something the original never would.
    assert!(seen.contains(&(0b01, 0b00, false)), "{seen:?}");
    // testBig: both evaluated, both true.
    assert!(seen.contains(&(0b11, 0b11, true)), "{seen:?}");

    // Attribution is exact: neither test claims the other's evidence.
    let zero = &evidence
        .tests
        .iter()
        .find(|t| t.name == "testZero")
        .expect("testZero")
        .probes;
    let big = &evidence
        .tests
        .iter()
        .find(|t| t.name == "testBig")
        .expect("testBig")
        .probes;
    assert!(!zero.is_empty() && !big.is_empty());
    assert_ne!(zero, big);

    std::fs::remove_dir_all(root).unwrap();
}

const KOTLIN_SOURCE: &str = r#"object Classify {
    fun size(s: String?): Int {
        if (s != null) return s.length
        return 0
    }

    @JvmStatic
    fun classify(a: Int, b: Boolean): String {
        if (a > 10 && b) {
            return "big"
        }
        if (a == 0) return "zero"
        return "small"
    }

    fun recursive(n: Int): Boolean {
        if ((n > 0 && recursive(n - 1)) || n == 0) return true
        return false
    }
}
"#;

/// What instrumented Kotlin calls around its conditions, beside it as in a
/// run's copy.
const KOTLIN_CONDITIONS: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovConditions.kt");

fn kotlinc() -> Option<PathBuf> {
    // Through the shared lookup, which knows that on Windows this is a .bat
    // and that a bare name there resolves to .exe and nothing else.
    common::tool("kotlinc")
}

#[test]
fn instrumented_kotlin_compiles_and_reports_what_actually_ran() {
    let _building = common::building();
    // Parsing correctly and compiling correctly are different claims, and only
    // the Kotlin compiler can settle the second.
    let (Some(kotlinc), Some(javac), Some(java)) =
        (kotlinc(), common::tool("javac"), common::tool("java"))
    else {
        common::skip("jvm", "no Kotlin toolchain found");
        return;
    };
    let root = temporary("kotlin");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");

    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Classify.kt",
        KOTLIN_SOURCE,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(KOTLIN_SOURCE, &obligations.edits);
    write(&root, "Classify.kt", &instrumented);

    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime source")
            .replace("PROBE_COUNT = 0;", &format!("PROBE_COUNT = {probes};")),
    );
    let compiled = Command::new(&javac)
        .args(["-d", "classes", "com/supercorp/supercov/Supercov.java"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let widths = obligations
        .decision_widths
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    write(
        &root,
        "Harness.kt",
        &format!(
            r#"import com.supercorp.supercov.Supercov

fun main() {{
    Supercov.arm(intArrayOf({widths}))
    Supercov.enterTest("testZero")
    Classify.classify(0, false)
    Classify.size(null)
    Supercov.exitTest()
    Supercov.enterTest("testBig")
    Classify.classify(20, true)
    check(Classify.recursive(1))
    Classify.size("text")
    Supercov.exitTest()
    Supercov.write("evidence.bin")
}}
"#
        ),
    );

    write(&root, "SupercovConditions.kt", KOTLIN_CONDITIONS);
    let compile = Command::new(&kotlinc)
        .args([
            "-cp",
            "classes",
            "-d",
            "classes",
            "Classify.kt",
            "Harness.kt",
            "SupercovConditions.kt",
            "-nowarn",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "kotlinc rejected instrumented source:\n{}\n--- source ---\n{instrumented}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", "classes", "HarnessKt"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "the instrumented program failed:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let mut evidence = read_evidence(&std::fs::read(root.join("evidence.bin")).expect("evidence"))
        .expect("decode");
    read_ends(&mut evidence, &obligations.probes);
    assert_eq!(evidence.widths, [2, 3]);
    let big = evidence.tests.iter().find(|t| t.name == "testBig").unwrap();
    check_recursive(&big.vectors);
    let seen = evidence
        .tests
        .iter()
        .flat_map(|test| {
            test.vectors
                .iter()
                .filter(|v| v.decision == 0)
                .map(|vector| vector.key)
        })
        .map(|key| {
            (
                key & 0xFF_FFFF,
                (key >> 24) & 0xFF_FFFF,
                (key >> 48) & 1 == 1,
            )
        })
        .collect::<Vec<_>>();
    // Kotlin short-circuits `&&` exactly as Java does, and the wrapper must
    // not change that: `b` is unevaluated when `a > 10` is false.
    assert!(seen.contains(&(0b01, 0b00, false)), "{seen:?}");
    assert!(seen.contains(&(0b11, 0b11, true)), "{seen:?}");
    assert_eq!(evidence.tests.len(), 2);

    // A nullable guard has two outcomes, including the implicit else.
    // Each test must see only its own outcome, even with no wrapper.
    assert!(obligations.manifest.limitations.is_empty());
    let guard = obligations
        .manifest
        .branches
        .iter()
        .find(|branch| branch.source.contains("s != null"))
        .unwrap();
    use supercov_engine::go_instrumenter::GoProbeTarget;
    assert_eq!(guard.alternatives.len(), 2);
    for arm in &guard.alternatives {
        let target = GoProbeTarget::Alternative {
            branch: guard.id.clone(),
            alternative: arm.id.clone(),
        };
        let probe = obligations
            .probes
            .values()
            .find(|p| p.target == target)
            .unwrap();
        let tests = evidence
            .tests
            .iter()
            .filter(|test| test.probes.keys().any(|id| u64::from(*id) == probe.id))
            .map(|test| test.name.as_str())
            .collect::<Vec<_>>();
        let name = match arm.label.as_str() {
            "true" => "testBig",
            "false" => "testZero",
            _ => panic!("unexpected alternative {arm:?}"),
        };
        assert_eq!(tests, [name]);
    }

    std::fs::remove_dir_all(root).unwrap();
}

/// The JUnit 5 standalone runner, if one is already on this machine.
///
/// Deliberately not downloaded by the suite. A test that reaches the network
/// fails on a plane, fails behind a proxy, and turns an unrelated outage into
/// a red build. To enable this test, put the jar somewhere it looks:
///
/// ```text
/// curl -sSLo /tmp/junit5/junit-platform-console-standalone.jar \
///   https://repo1.maven.org/maven2/org/junit/platform/\
///   junit-platform-console-standalone/1.11.4/\
///   junit-platform-console-standalone-1.11.4.jar
/// ```
fn junit_jar() -> Option<PathBuf> {
    ["JUNIT_CONSOLE_JAR"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(PathBuf::from)
        .chain(
            ["/tmp/junit5/junit-platform-console-standalone.jar"]
                .into_iter()
                .map(PathBuf::from),
        )
        .find(|path| path.is_file())
}

const UNDER_TEST: &str = r#"public class Calculator {
    public static String size(int a, boolean loud) {
        if (a > 10 && loud) {
            return "BIG";
        }
        if (a == 0) return "zero";
        return "small";
    }

    public static String unused() {
        return "never";
    }
}
"#;

const SUITE: &str = r#"import org.junit.jupiter.api.Disabled;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Nested;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.assertEquals;

class CalculatorTest {
    @Test
    void zeroIsNamed() {
        assertEquals("zero", Calculator.size(0, false));
    }

    @Test
    void loudAndLargeIsBig() {
        assertEquals("BIG", Calculator.size(20, true));
    }

    @Test
    @DisplayName("same name")
    void first() {
        assertEquals("small", Calculator.size(2, false));
    }

    @Test
    @DisplayName("same name")
    void second() {
        assertEquals("zero", Calculator.size(0, true));
    }

    @Nested
    @Disabled
    class DisabledGroup {
        @Test @Tag("slow") void direct() { Calculator.unused(); }
        @Test @Tag("excluded") void filtered() { Calculator.unused(); }

        @Nested
        class Subgroup {
            @Test void descendant() { Calculator.unused(); }
        }
    }

    @Test
    @Disabled("proves a skipped test is recorded as one")
    void neverRuns() {
        assertEquals("small", Calculator.size(1, false));
    }
}
"#;

#[test]
fn the_platform_listener_attributes_coverage_without_touching_test_source() {
    let _building = common::building();
    // The test source goes in untouched and still comes out attributed, which
    // is the whole point of listening to the platform instead of rewriting
    // tests: the same mechanism covers Kotest and Spock, which declare no
    // annotated methods a rewriter could find.
    let (Some(javac), Some(java), Some(jar)) =
        (common::tool("javac"), common::tool("java"), junit_jar())
    else {
        common::skip("jvm", "no JDK or JUnit runner available");
        return;
    };
    let root = temporary("junit");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");
    for name in ["SupercovListener.java", "SupercovNames.java"] {
        write(
            &root,
            &format!("com/supercorp/supercov/{name}"),
            &std::fs::read_to_string(runtime.with_file_name(name)).expect("listener source"),
        );
    }

    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Calculator.java",
        UNDER_TEST,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    write(
        &root,
        "Calculator.java",
        &rewrite(UNDER_TEST, &obligations.edits),
    );

    // The test source goes in exactly as its author wrote it. Attribution
    // comes from the JUnit Platform listener, which sees every engine's tests
    // — including Kotest's and Spock's, which declare no annotated methods for
    // a rewriter to find.
    write(&root, "CalculatorTest.java", SUITE);

    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime source")
            .replace("PROBE_COUNT = 0;", &format!("PROBE_COUNT = {probes};")),
    );
    let widths = obligations
        .decision_widths
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    write(
        &root,
        "com/supercorp/supercov/SupercovConfig.java",
        &format!(
            r#"package com.supercorp.supercov;

public final class SupercovConfig {{
    public static final int[] WIDTHS = new int[] {{{widths}}};
    public static final String EVIDENCE = "evidence";
}}
"#
        ),
    );
    write(
        &root,
        "META-INF/services/org.junit.platform.launcher.TestExecutionListener",
        "com.supercorp.supercov.SupercovListener\n",
    );

    let classpath = common::classpath(&[&jar.display().to_string(), "."]);
    let compile = Command::new(&javac)
        .args([
            "-cp",
            &classpath,
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "com/supercorp/supercov/SupercovListener.java",
            "com/supercorp/supercov/SupercovNames.java",
            "com/supercorp/supercov/SupercovConfig.java",
            "Calculator.java",
            "CalculatorTest.java",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "javac rejected the instrumented suite:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new(&java)
        .args([
            "-jar",
            &jar.display().to_string(),
            "execute",
            "--class-path",
            ".",
            "--select-class",
            "CalculatorTest",
            "--exclude-tag",
            "excluded",
            "--details=none",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "JUnit reported failures:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    // A directory, because a build may fork more than one JVM to run its tests
    // in parallel and each writes under a name of its own. Here there is one.
    let written = std::fs::read_dir(root.join("evidence"))
        .expect("evidence directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "bin"))
        .collect::<Vec<_>>();
    assert_eq!(written.len(), 1, "{written:?}");
    let mut evidence =
        read_evidence(&std::fs::read(&written[0]).expect("evidence")).expect("decode");
    read_ends(&mut evidence, &obligations.probes);
    let named = evidence
        .tests
        .iter()
        .map(|t| t.name.clone())
        .collect::<Vec<_>>();
    // The names are the framework's own — class then method, as JUnit reports
    // them — so a reader matching this against a test report does not have to
    // translate between two naming schemes.
    assert!(
        named.contains(&"CalculatorTest#zeroIsNamed()".to_owned()),
        "{named:?}"
    );
    assert!(
        named.contains(&"CalculatorTest#loudAndLargeIsBig()".to_owned()),
        "{named:?}"
    );

    // Two tests given one display name are told apart by their methods.
    for method in ["first", "second"] {
        assert!(
            named.contains(&format!("CalculatorTest#same name ({method}())")),
            "{named:?}"
        );
    }

    // How each test ended travels with what it covered, because a failing or
    // skipped test's coverage is not evidence that anything works. A disabled
    // test never starts, so the platform reports it separately: it is recorded
    // as having covered nothing rather than left out of the run entirely.
    let status = |needle: &str| {
        evidence
            .tests
            .iter()
            .find(|t| t.name.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing from {named:?}"))
            .status
            .clone()
    };
    assert_eq!(status("zeroIsNamed"), "passed");
    assert_eq!(status("loudAndLargeIsBig"), "passed");
    assert_eq!(status("neverRuns"), "skipped");
    // JUnit only announces the disabled container. Keep its discovered
    // tests, including nested ones, but leave out the filtered method.
    let skipped = evidence
        .tests
        .iter()
        .filter(|t| t.status == "skipped")
        .collect::<Vec<_>>();
    assert_eq!(skipped.len(), 3, "{named:?}");
    assert_eq!(named.len(), 7, "{named:?}");
    assert!(
        skipped
            .iter()
            .all(|t| t.probes.is_empty() && t.vectors.is_empty())
    );
    let direct = skipped
        .iter()
        .find(|t| t.name.ends_with("#direct()"))
        .unwrap();
    assert_eq!(direct.tags, ["slow"]);
    assert_eq!(status("descendant"), "skipped");

    let zero = evidence
        .tests
        .iter()
        .find(|t| t.name.contains("zeroIsNamed"))
        .unwrap();
    let big = evidence
        .tests
        .iter()
        .find(|t| t.name.contains("loudAndLargeIsBig"))
        .unwrap();
    // Each test reached different code, and neither claims the other's.
    assert_ne!(zero.probes, big.probes);
    // Only the test that passed a large, loud value evaluated the second
    // condition; the other short-circuited before reaching it.
    assert!(
        big.vectors.iter().any(|v| v.key & 0b11 == 0b11),
        "the big case evaluated both conditions: {:?}",
        big.vectors
    );
    assert!(
        zero.vectors.iter().all(|v| v.key & 0b10 == 0),
        "the zero case must never evaluate the second condition: {:?}",
        zero.vectors
    );

    // And the same engine path Go uses turns it into a report. One transport
    // and one reader across languages is what keeps two frontends from
    // disagreeing about what an evaluation was.
    let outcomes = evidence
        .tests
        .iter()
        .map(|test| OwnedTestOutcome {
            name: test.name.clone(),
            runner: String::new(),
            package: "CalculatorTest".into(),
            file: Some("CalculatorTest.java".into()),
            status: "passed".into(),
            attributed: true,
            setup: false,
        })
        .collect::<Vec<_>>();
    let run = build_frontend_run(OwnedRunInputs {
        declaration: jvm_declaration(),
        manifest: &obligations.manifest,
        probes: &obligations.probes,
        evidence: &evidence,
        outcomes: &outcomes,
        run_id: "run_jvm",
        generated_at: "now",
        test_exit_code: 0,
        coverage_model: jvm_coverage_model(),
    });
    let report =
        supercov_engine::coverage_report::analyze_coverage_results(&run.request).expect("report");
    let summary = &report.filters.passed.summary;
    assert_eq!(summary.conditions, 2, "one decision of two conditions");
    // `if (a > 10 && loud)` and `if (a == 0)` both went both ways: four
    // outcomes, each counted once.
    assert_eq!(
        (summary.branches.covered, summary.branches.total),
        (4, 4),
        "{:?}",
        report.view.branches
    );
    assert!(summary.lines.covered > 0);
    // No test calls `unused`, so a report claiming everything covered would be
    // the wrong answer.
    assert!(
        summary.lines.covered < summary.lines.total,
        "{}/{}",
        summary.lines.covered,
        summary.lines.total
    );

    std::fs::remove_dir_all(root).unwrap();
}

/// Per-test MC/DC is what credits an obligation to the test that discharges
/// it, so two tests producing the same vector must both record it. The inline
/// recent-key cache that keeps a looping decision off the runtime's monitor
/// once outlived the test whose vectors it stood in for, and the second test
/// to reach a vector was told it had already been recorded — the obligation
/// was then credited only to whichever test happened to run first.
///
/// Driven through the real runtime and the real transport rather than a
/// reimplementation of either, because the bug lived in the seam between them.
#[test]
fn every_test_records_a_vector_it_produces() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("vector-attribution");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime")
            .replace("PROBE_COUNT = 0;", "PROBE_COUNT = 65539;"),
    );
    write(
        &root,
        "Driver.java",
        r#"import com.supercorp.supercov.Supercov;

public class Driver {
    public static void main(String[] args) throws Exception {
        Supercov.arm(new int[] {2});
        for (String name : new String[] {"first", "second", "third"}) {
            Supercov.enterTest(name);
            // `a && b` with both operands true: one vector, the same each time.
            Supercov.bd(1, 2, 0, Supercov.c(0, 0, 0L, true) && Supercov.c(0, 1, Supercov.prefix(0), true));
            Supercov.wlt(3, -1.0, 0.0);
            Supercov.exitTest();
        }
        // One test, two evaluations of the same expression. Finish the
        // short-circuit in between the operands of the other evaluation.
        Supercov.enterTest("workers");
        boolean first = Supercov.c(0, 0, 0L, true);
        Thread other = new Thread(() -> Supercov.bd(1, 2, 0, Supercov.c(0, 0, 0L, false)));
        other.start();
        other.join();
        Supercov.bd(1, 2, 0, first && Supercov.c(0, 1, Supercov.prefix(0), true));
        // Each worker observes a different relation at the same sites.
        // One lost bit can hide the only value that tells a mutant apart.
        Thread[] workers = new Thread[4];
        java.util.concurrent.CyclicBarrier start = new java.util.concurrent.CyclicBarrier(4);
        int n = 0;
        for (double input : new double[] {-1.0, 0.0, 1.0, Double.NaN}) {
            Thread worker = new Thread(() -> {
                try {
                    for (int slot = 3; slot < Supercov.HITS.length; slot++) {
                        if (slot % 256 == 3) start.await(10, java.util.concurrent.TimeUnit.SECONDS);
                        Supercov.wlt(slot, input, 0.0);
                    }
                } catch (Exception e) { throw new AssertionError(e); }
            });
            workers[n++] = worker;
            worker.start();
        }
        for (Thread worker : workers) worker.join();
        Supercov.exitTest();
        Supercov.write(args[0]);
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Driver.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let evidence_path = root.join("evidence.bin");
    let run = Command::new(&java)
        .args(["-cp", ".", "Driver", evidence_path.to_str().unwrap()])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let evidence = read_evidence(&std::fs::read(&evidence_path).expect("evidence"))
        .expect("the runtime's own transport");
    let recorded: Vec<(&str, usize)> = evidence
        .tests
        .iter()
        .map(|test| (test.name.as_str(), test.vectors.len()))
        .collect();
    assert_eq!(
        recorded,
        vec![("first", 1), ("second", 1), ("third", 1), ("workers", 2)],
        "every test that produced the vector should carry it"
    );
    let workers = &evidence.tests[3].vectors;
    assert_eq!(workers[0].key, 1, "false && _");
    assert_eq!(workers[1], evidence.tests[0].vectors[0], "true && true");
    for test in &evidence.tests[..3] {
        assert!(test.probes.contains(&(3, 1)));
    }
    let values = &evidence.tests[3].probes;
    assert_eq!(values.len(), 65538);
    for &(slot, bits) in values.iter() {
        if slot >= 3 {
            assert_eq!(bits, 15, "missing a worker's comparison at {slot}");
        }
    }
    std::fs::remove_dir_all(root).ok();
}

/// A suite of tens of thousands of tests keeps what each reached until its JVM
/// ends, in a heap its build sized without Supercov: Commons Lang runs 57,450
/// in 512 MB, and ran out after 10,484.
#[test]
fn many_tests_fit_in_the_heap_their_build_gave_them() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("many-tests");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime")
            .replace("PROBE_COUNT = 0;", "PROBE_COUNT = 30000;"),
    );
    // Each test reaches 1,000 probes; the last 5,000 tests reach the same.
    // A class's own work is swept once around each of its tests.
    write(
        &root,
        "Driver.java",
        r#"import com.supercorp.supercov.Supercov;

public class Driver {
    public static void main(String[] args) throws Exception {
        Supercov.arm(new int[] {2, 2});
        Supercov.enterSetup("Suite", "junit-platform");
        for (int test = 0; test < 10000; test++) {
            Supercov.HITS[29000 + test % 3] = test % 2 == 0 ? 2 : 4;
            Supercov.bd(1, 2, 0, Supercov.c(0, 0, 0L, test % 2 == 0) && Supercov.c(0, 1, Supercov.prefix(0), true));
            Supercov.enterTest("test " + test);
            int from = Math.min(test, 5000);
            for (int probe = 0; probe < 1000; probe++) {
                Supercov.HITS[3 + from + probe * 20] = 2;
            }
            Supercov.exitTest();
        }
        Supercov.exitSetup("passed");
        // A single set bit in each position of two full blocks and the tail.
        for (int slot = 29982; slot < Supercov.HITS.length; slot++) {
            Supercov.enterTest("slot " + slot);
            Supercov.HITS[slot] = Integer.MIN_VALUE;
            Supercov.exitTest();
        }
        Supercov.write(args[0]);
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Driver.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let evidence_path = root.join("evidence.bin");
    let run = Command::new(&java)
        .args([
            "-Xmx64m",
            "-cp",
            ".",
            "Driver",
            evidence_path.to_str().unwrap(),
        ])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let evidence = read_evidence(&std::fs::read(&evidence_path).expect("evidence"))
        .expect("the runtime's own transport");
    let test = |name: &str| {
        evidence
            .tests
            .iter()
            .find(|test| test.name == name)
            .unwrap_or_else(|| panic!("{name} is missing"))
    };
    assert_eq!(evidence.tests.len(), 10_019);
    for slot in 29_982..30_000 {
        let isolated = test(&format!("slot {slot}"));
        assert_eq!(isolated.probes.len(), 1);
        assert!(isolated.probes.contains(&(slot, 1 << 31)));
        assert!(isolated.vectors.is_empty());
    }
    for (name, from) in [("test 0", 0), ("test 4321", 4321), ("test 9999", 5000)] {
        let expected = (0..1000)
            .map(|probe| (3 + from + probe * 20, 2))
            .collect::<supercov_engine::owned_evidence::Probes>();
        assert_eq!(test(name).probes, expected, "{name}");
    }
    let setup = test("Suite#<class setup>");
    for probe in 29_000..29_003 {
        assert!(setup.probes.contains(&(probe, 6)), "{:?}", setup.probes);
    }
    assert_eq!(setup.vectors.len(), 2, "{:?}", setup.vectors);
    std::fs::remove_dir_all(root).ok();
}

/// Probes are a store into one shared array, which is what makes them cost a
/// single instruction, and attribution is a sweep of that array at each test
/// boundary. Two tests running at once share the array, so the sweep credits
/// hits to whichever test happens to be current. The runtime must notice and
/// stop attributing rather than emit records that look measured and are not.
///
/// Probe hits survive, because every write stores the same constant and no
/// interleaving changes the result — so a parallel suite still reports what it
/// reached, it just cannot say which test reached it. Condition vectors do
/// not: their state is read-modify-write, so concurrent evaluations describe
/// an evaluation that never happened and they are dropped rather than shown.
#[test]
fn concurrent_tests_lose_attribution_rather_than_get_it_wrong() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("overlap");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/jvm/com/supercorp/supercov/Supercov.java");
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime)
            .expect("runtime")
            .replace("PROBE_COUNT = 0;", "PROBE_COUNT = 4;"),
    );
    write(
        &root,
        "Driver.java",
        r#"import com.supercorp.supercov.Supercov;
import java.util.concurrent.CountDownLatch;

public class Driver {
    public static void main(String[] args) throws Exception {
        Supercov.arm(new int[] {2});
        // Both tests are open at once: the latch makes the overlap certain
        // rather than a race the test hopes to lose.
        CountDownLatch bothStarted = new CountDownLatch(2);
        Runnable body = () -> {
            Supercov.enterTest(Thread.currentThread().getName());
            Supercov.bd(1, 2, 0, Supercov.c(0, 0, 0L, true) && Supercov.c(0, 1, Supercov.prefix(0), true));
            bothStarted.countDown();
            try {
                bothStarted.await();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            Supercov.exitTest();
        };
        Thread first = new Thread(body, "first");
        Thread second = new Thread(body, "second");
        first.start();
        second.start();
        first.join();
        second.join();
        Supercov.write(args[0]);
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Driver.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let evidence_path = root.join("evidence.bin");
    let run = Command::new(&java)
        .args(["-cp", ".", "Driver", evidence_path.to_str().unwrap()])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let complaint = String::from_utf8_lossy(&run.stderr);
    assert!(
        complaint.contains("cannot be attributed to individual tests"),
        "the run should say why attribution is missing, got: {complaint}"
    );

    let evidence = read_evidence(&std::fs::read(&evidence_path).expect("evidence"))
        .expect("the runtime's own transport");
    // Present, named, and credited with nothing. Absence was the older answer
    // and it is the one that misleads: a record that is not there reads
    // downstream as a test that never ran, so a suite of nothing but
    // concurrent tests published no tests at all and `runs <id> test <name>`
    // answered "Test not found" for a test that had just passed.
    //
    // What must not survive is the attribution, and none of it does.
    // Sorted, because the two threads race by design: whichever reaches
    // `enterTest` first is recorded first, and asserting the order would be a
    // test that passes on the machine it was written on.
    let mut names = evidence
        .tests
        .iter()
        .map(|test| test.name.as_str())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        ["first", "second"],
        "both tests ran and both are recorded: {:?}",
        evidence.tests
    );
    for test in &evidence.tests {
        assert!(
            test.unattributed,
            "a record from an overlapped run says it cannot be credited: {test:?}"
        );
        assert!(
            test.probes.is_empty() && test.vectors.is_empty(),
            "attribution nobody can trust should be absent, not present: {test:?}"
        );
        assert_eq!(test.status, "passed", "{test:?}");
    }
    assert!(
        evidence.global.iter().any(|&mask| mask != 0),
        "run-wide totals are a union and should survive the overlap"
    );
    assert_eq!(
        evidence.decision_vectors[0].len(),
        0,
        "condition vectors a race can corrupt should be dropped, not reported"
    );
    std::fs::remove_dir_all(root).ok();
}

/// Instrumented code must run correctly when nothing ever arms the runtime.
///
/// A probe is a bare store into the probe array and nothing checks its bounds,
/// which is what makes it cost one instruction. If arming were the only thing
/// that sized the array, then any run where the listener did not start — a
/// suite in a language Supercov does not parse, a build that never reaches the
/// test task, a framework nobody wrote a listener for — would not merely lose
/// coverage. The first instrumented line would throw
/// ArrayIndexOutOfBoundsException, and Supercov would have turned a passing
/// suite into a failing one. Losing a measurement is acceptable; breaking the
/// thing being measured is not.
#[test]
fn instrumented_code_runs_correctly_when_nothing_arms_the_runtime() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("unarmed");
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Classify.java",
        SOURCE,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    write(&root, "Classify.java", &rewrite(SOURCE, &obligations.edits));

    // The runtime exactly as a workspace gets it, sized for this project, and
    // no listener and no configuration anywhere.
    let probes = obligations.probes.len() + 1;
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java"),
    )
    .expect("runtime");
    let sized = source.replace(
        "static final int PROBE_COUNT = 0; // supercov:probe-count",
        &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
    );
    assert_ne!(
        sized, source,
        "the runtime must declare a substitutable probe count"
    );
    write(&root, "com/supercorp/supercov/Supercov.java", &sized);
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) {
        // The answers the uninstrumented program would give.
        if (!"big".equals(Classify.classify(20, true))) { throw new AssertionError("big"); }
        if (!"zero".equals(Classify.classify(0, false))) { throw new AssertionError("zero"); }
        if (!"small".equals(Classify.classify(1, false))) { throw new AssertionError("small"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Classify.java",
            "Main.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "instrumented code must not break the program it measures:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// Some conditions are not only values: the compiler reads them and narrows a
/// type in the branch below. Java's pattern `instanceof` binds a name whose
/// scope is decided by flow analysis, and Kotlin's `is` and null comparisons
/// produce smart casts. Wrapping such a condition leaves an ordinary boolean
/// expression, the narrowing never happens, and the code after it stops
/// compiling — `cannot find symbol: variable s`, `unresolved reference on
/// receiver of type Any?`.
///
/// This is not a corner: pattern `instanceof` is how Java has been written
/// since 16, and `x != null` guards a great deal of Kotlin. RxJava does not
/// compile without this.
#[test]
fn a_condition_the_compiler_reads_is_left_for_it_to_read() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("narrowing");
    const NARROWING: &str = r#"public class Narrowing {
    public static String describe(Object o) {
        if (o instanceof String s) {
            return "string:" + s.length();
        }
        if (o instanceof Integer i && i > 2) {
            return "big:" + i;
        }
        // A plain instanceof binds nothing, so it is measured in full.
        if (o instanceof Double) {
            return "double";
        }
        return "other";
    }
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Narrowing.java",
        NARROWING,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(NARROWING, &obligations.edits);

    // The condition is untouched, so the compiler still sees the pattern.
    assert!(
        instrumented.contains("if (o instanceof String s) {"),
        "{instrumented}"
    );
    // And the branch is still measured, from inside its arms.
    assert_eq!(
        obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "if")
            .count(),
        3,
        "{:?}",
        obligations.manifest.branches
    );
    // The one that binds nothing keeps its condition observed, so the
    // exception stays as narrow as the language requires.
    assert!(
        instrumented.contains("o instanceof Double"),
        "{instrumented}"
    );
    assert!(
        instrumented.contains(&format!("{RUNTIME_CLASS}.b(")),
        "a condition that narrows nothing is still wrapped:\n{instrumented}"
    );
    // The `if` with no else gains one, holding nothing but the probe.
    assert!(instrumented.contains("else {"), "{instrumented}");

    write(&root, "Narrowing.java", &instrumented);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) {
        // Exactly what the uninstrumented program answers.
        if (!"string:2".equals(Narrowing.describe("hi"))) { throw new AssertionError("string"); }
        if (!"big:7".equals(Narrowing.describe(7))) { throw new AssertionError("big"); }
        if (!"double".equals(Narrowing.describe(1.5))) { throw new AssertionError("double"); }
        if (!"other".equals(Narrowing.describe(1))) { throw new AssertionError("other"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Narrowing.java",
            "Main.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "instrumented pattern matching must still compile:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "and still answer the same:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// A decision that assigns a variable keeps what the compiler knows of it.
///
/// Java's definite assignment reads `&&`, `||`, `!` and `?:`: the classic
/// copy loop `while (!stopped() && (n = in.read(buffer)) >= 0)` uses `n` in
/// its body because the condition assigned it whenever it held. Apache Ant's
/// own `Get` task is written so, and wrapping the condition in one call made
/// it stop compiling.
#[test]
fn a_decision_that_assigns_still_assigns_for_the_compiler() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("assigning");
    const ASSIGNING: &str = r#"public class Assigning {
    static boolean stopped;

    public static int copy(java.io.InputStream in) throws java.io.IOException {
        byte[] buffer = new byte[4];
        int total = 0;
        int length;
        while (!stopped && (length = in.read(buffer)) >= 0) {
            total += length;
        }
        return total;
    }

    public static int first(String s) {
        int n;
        if (s != null && (n = s.length()) > 0) {
            return n;
        }
        return -1;
    }

    public static int orZero(String s) {
        int n;
        if (s == null || (n = s.length()) == 0) {
            return 0;
        }
        return n;
    }

    public static int value(String s) {
        int n;
        return s != null && (n = s.length()) > 1 ? n : -1;
    }
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Assigning.java",
        ASSIGNING,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(ASSIGNING, &obligations.edits);
    // Every one is still a decision whose conditions are observed.
    assert_eq!(decisions, 4, "{instrumented}");
    assert_eq!(
        instrumented.matches(" || true : ").count(),
        4,
        "each outcome is recorded in the arms of a conditional:\n{instrumented}"
    );

    write(&root, "Assigning.java", &instrumented);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) throws Exception {
        // Exactly what the uninstrumented program answers.
        java.io.InputStream in = new java.io.ByteArrayInputStream(new byte[10]);
        if (Assigning.copy(in) != 10) { throw new AssertionError("copy"); }
        if (Assigning.first("abc") != 3 || Assigning.first("") != -1 || Assigning.first(null) != -1) { throw new AssertionError("first"); }
        if (Assigning.orZero("ab") != 2 || Assigning.orZero("") != 0 || Assigning.orZero(null) != 0) { throw new AssertionError("orZero"); }
        if (Assigning.value("ab") != 2 || Assigning.value("a") != -1 || Assigning.value(null) != -1) { throw new AssertionError("value"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-Xlint:all",
            "-Werror",
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Assigning.java",
            "Main.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "a decision that assigns must still compile:\n{}\n--- source ---\n{instrumented}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "and still answer the same:\n{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// Kotlin's version of the same, and the more pervasive one: `x != null` is
/// how a great deal of Kotlin is written, and every one of those guards
/// narrows the type below it.
#[test]
fn kotlins_smart_casts_survive_instrumentation() {
    let _building = common::building();
    let (Some(kotlinc), Some(java)) = (kotlinc(), common::tool("java")) else {
        common::skip("jvm", "no Kotlin toolchain found");
        return;
    };
    let root = temporary("smart-cast");
    const SMART: &str = r#"package app

object Smart {
    fun describe(x: Any?): String {
        if (x is String) {
            return "string:" + x.length
        }
        if (x != null) {
            return "other:" + x.hashCode()
        }
        return "none"
    }
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Smart.kt",
        SMART,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(SMART, &obligations.edits);
    assert!(instrumented.contains("if (x is String)"), "{instrumented}");
    assert!(instrumented.contains("if (x != null)"), "{instrumented}");
    assert_eq!(
        obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "if")
            .count(),
        2,
        "both branches are still measured: {:?}",
        obligations.manifest.branches
    );

    write(&root, "Smart.kt", &instrumented);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    let Some(javac) = common::tool("javac") else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let compile = Command::new(&javac)
        .args(["-d", ".", "com/supercorp/supercov/Supercov.java"])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compile = Command::new(&kotlinc)
        .args(["-cp", ".", "Smart.kt", "-d", "."])
        .current_dir(&root)
        .output()
        .expect("kotlinc");
    assert!(
        compile.status.success(),
        "instrumented smart casts must still compile:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    // And still answer what the uninstrumented code answered.
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) {
        if (!"string:2".equals(app.Smart.INSTANCE.describe("hi"))) { throw new AssertionError("string"); }
        if (!"none".equals(app.Smart.INSTANCE.describe(null))) { throw new AssertionError("none"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args(["-cp", ".", "-d", ".", "Main.java"])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// A record deconstruction pattern binds names of its own and carries no
/// `name` field at all, so the check for one missed it and the condition was
/// wrapped — which is how RxJava stopped compiling. Java 21, so an older
/// compiler skips the case it cannot express while still running every other
/// one: a toolchain that is present but older is not a toolchain that is
/// missing.
#[test]
fn a_record_pattern_is_a_binding_too() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    match common::java_release(&javac) {
        Some(release) if release >= 21 => {}
        Some(release) => {
            eprintln!("[jvm] skipped: record patterns need Java 21, this compiler is {release}");
            return;
        }
        None => {
            eprintln!("[jvm] skipped: could not read the compiler's release");
            return;
        }
    }
    const SOURCE: &str = r#"public class Records {
    public record Pair(int a, int b) {}

    public static String describe(Object o) {
        if (o instanceof Pair(int a, int b)) {
            return "pair:" + (a + b);
        }
        return "other";
    }
}
"#;
    let root = temporary("record-pattern");
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Records.java",
        SOURCE,
        JvmLanguage::Java,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(SOURCE, &obligations.edits);
    assert!(
        instrumented.contains("if (o instanceof Pair(int a, int b)) {"),
        "the pattern must survive untouched:\n{instrumented}"
    );
    assert_eq!(
        obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "if")
            .count(),
        1,
        "and still be measured from its arms"
    );

    write(&root, "Records.java", &instrumented);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) {
        if (!"pair:5".equals(Records.describe(new Records.Pair(2, 3)))) { throw new AssertionError("pair"); }
        if (!"other".equals(Records.describe(1))) { throw new AssertionError("other"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Records.java",
            "Main.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// Every mutant of conditions that bind a name, in one file behind its
/// switches: the file compiles, answers as the source does with none on, and
/// with an `instanceof`'s own mutant on turns the match round. An instance is
/// not matched, any other value fails the cast that binds the name, and null,
/// which no pattern can bind, stays unmatched. Record patterns are Java 21, so
/// an older compiler does the rest.
#[test]
fn a_mutant_of_a_java_pattern_compiles_and_turns_the_match_round() {
    use supercov_engine::{jvm_mutants, jvm_schemata};
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let release = common::java_release(&javac).unwrap_or(0);
    if release < 16 {
        eprintln!("[jvm] skipped: patterns need Java 16, this compiler is {release}");
        return;
    }
    let mut source = String::from(
        r#"import java.util.Map;

public class Patterns {
    static Object conditional(Object o) {
        return o instanceof Class<?> c ? c.getName() : "none";
    }

    static Object both(Object o) {
        if (o instanceof String s && s.length() > 1) {
            return s;
        }
        return "none";
    }

    static Object after(Object o) {
        if (!(o instanceof final Map.Entry<?, ?> e)) {
            return "none";
        }
        return e.getKey();
    }

    static Object loop(Object o) {
        while (!(o instanceof int[] all)) {
            return "none";
        }
        return all.length;
    }
"#,
    );
    // A call of each, by what it is given: an instance, another value, null.
    let mut calls = vec![
        ("conditional", "String.class", "java.lang.String"),
        ("both", "\"ab\"", "ab"),
        ("after", "Map.entry(1, 2)", "1"),
        ("loop", "new int[4]", "4"),
    ];
    if release >= 21 {
        source.push_str(
            r#"
    record Pair(Object a, Object b) {}

    static Object record(Object o) {
        return o instanceof Pair(Integer a, var b) ? a + "," + b : "none";
    }
"#,
        );
        calls.push(("record", "new Patterns.Pair(1, 2)", "1,2"));
    }
    source.push_str("}\n");
    let tree = supercov_engine::jvm_instrumenter::parse(&source, JvmLanguage::Java).expect("java");
    let index = jvm_mutants::ProjectIndex::of([("Patterns.java", source.as_str())]);
    let mutants = jvm_mutants::enumerate(&source, &tree, JvmLanguage::Java, &index);
    let placed = (0..mutants.len()).collect::<Vec<_>>();
    let switched =
        jvm_schemata::switch_source(&source, JvmLanguage::Java, 0, &mutants, &placed).source;

    let mut lines = String::new();
    let mut expected = String::new();
    for (method, instance, answer) in &calls {
        let bound = mutants
            .iter()
            .position(|mutant| {
                mutant.method == *method
                    && mutant.mutator == jvm_mutants::Mutator::NegateConditionals
                    && mutant.original.contains("instanceof ")
            })
            .expect("its `instanceof` has a mutant");
        for (mutant, outcomes) in [
            (-1, [*answer, "none", "none"]),
            (bound as i32, ["none", "ClassCastException", "none"]),
        ] {
            for (given, outcome) in [*instance, "'x'", "null"].iter().zip(outcomes) {
                lines.push_str(&format!(
                    "        say({mutant}, () -> Patterns.{method}({given}));\n"
                ));
                expected.push_str(&format!("{outcome}\n"));
            }
        }
    }
    let root = temporary("pattern-mutants");
    write(&root, "Patterns.java", &switched);
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java"),
        )
        .expect("runtime"),
    );
    write(
        &root,
        "Main.java",
        &format!(
            r#"import com.supercorp.supercov.Supercov;
import java.util.Map;
import java.util.function.Supplier;

public class Main {{
    static void say(int mutant, Supplier<Object> call) {{
        Supercov.setActiveMutant(mutant < 0 ? -1 : 0, mutant);
        try {{
            System.out.println(call.get());
        }} catch (RuntimeException failed) {{
            System.out.println(failed.getClass().getSimpleName());
        }}
    }}

    public static void main(String[] args) {{
{lines}    }}
}}
"#
        ),
    );
    let compile = Command::new(&javac)
        .args([
            "-d",
            ".",
            "com/supercorp/supercov/Supercov.java",
            "Patterns.java",
            "Main.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}\n{switched}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        expected,
        "{lines}{}",
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::remove_dir_all(root).ok();
}

/// An unbraced `if` with no `else`, whose condition narrows a type, wants two
/// edits at exactly the same offset: the brace that closes the arm Supercov
/// braced, and the `else` Supercov synthesised to catch the other outcome. An
/// `if` with no `else` ends precisely where its consequence ends, so the two
/// offsets coincide -- and in the wrong order the `else` lands *inside* the
/// arm, which is not Kotlin. moshi is written in this style throughout, and
/// four of its files stopped compiling.
#[test]
fn a_synthesised_else_lands_outside_the_arm_it_follows() {
    let _building = common::building();
    let root = temporary("one-line-if");
    const TERSE: &str = r#"package app

object Terse {
    fun length(value: String?): Int {
        @Suppress("UNUSED_EXPRESSION") if (value != null) return value.length
        return -1
    }
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Terse.kt",
        TERSE,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(TERSE, &obligations.edits);
    let arm = instrumented
        .lines()
        .find(|line| line.contains("if (value != null)"))
        .expect("the guard survives");
    assert!(
        arm.find("else").expect("an else for the other outcome")
            > arm.rfind("return value.length").expect("the arm itself"),
        "the else follows the arm rather than sitting inside it: {arm}"
    );

    let (Some(kotlinc), Some(java)) = (kotlinc(), common::tool("java")) else {
        common::skip("jvm", "no Kotlin toolchain found");
        return;
    };
    let Some(javac) = common::tool("javac") else {
        common::skip("jvm", "no JDK found");
        return;
    };
    write(&root, "Terse.kt", &instrumented);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    let compile = Command::new(&javac)
        .args(["-d", ".", "com/supercorp/supercov/Supercov.java"])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compile = Command::new(&kotlinc)
        .args(["-cp", ".", "Terse.kt", "-d", "."])
        .current_dir(&root)
        .output()
        .expect("kotlinc");
    assert!(
        compile.status.success(),
        "a one-line if must still compile:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    write(
        &root,
        "Main.java",
        r#"public class Main {
    public static void main(String[] args) {
        if (app.Terse.INSTANCE.length("hi") != 2) { throw new AssertionError("present"); }
        if (app.Terse.INSTANCE.length(null) != -1) { throw new AssertionError("absent"); }
        System.out.println("ok");
    }
}
"#,
    );
    let compile = Command::new(&javac)
        .args(["-cp", ".", "-d", ".", "Main.java"])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&java)
        .args(["-cp", ".", "Main"])
        .current_dir(&root)
        .output()
        .expect("java");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    std::fs::remove_dir_all(root).ok();
}

/// Compile a Kotlin file that has already been instrumented, and say what the
/// compiler said when it refuses.
fn kotlin_still_compiles(name: &str, source: &str, obligations: &JvmFileObligations) -> bool {
    kotlin_prints(name, source, obligations, &[&[]]).is_some()
}

/// What the instrumented Kotlin file's `main` prints, where it has one,
/// compiled with each of `options`; nothing without a Kotlin compiler. An
/// option the compiler at hand no longer takes is passed over.
fn kotlin_prints(
    name: &str,
    source: &str,
    obligations: &JvmFileObligations,
    options: &[&[&str]],
) -> Option<Vec<String>> {
    let Some(kotlinc) = kotlinc() else {
        common::skip("jvm", "no Kotlin toolchain found");
        return None;
    };
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return None;
    };
    let root = temporary(name);
    write(&root, &format!("{name}.kt"), source);
    write(&root, "SupercovConditions.kt", KOTLIN_CONDITIONS);
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
    let probes = obligations.probes.len() + 1;
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime).expect("runtime").replace(
            "static final int PROBE_COUNT = 0; // supercov:probe-count",
            &format!("static final int PROBE_COUNT = {probes}; // supercov:probe-count"),
        ),
    );
    let compile = Command::new(&javac)
        .args(["-d", ".", "com/supercorp/supercov/Supercov.java"])
        .current_dir(&root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let mut printed = Vec::new();
    for options in options {
        // With Kotlin's library in it, so that Java alone runs it.
        let jar = format!("{name}.jar");
        let compile = Command::new(&kotlinc)
            .args(["-cp", ".", "-include-runtime", "-d", &jar])
            .args(["SupercovConditions.kt", &format!("{name}.kt")])
            .args(*options)
            .current_dir(&root)
            .output()
            .expect("kotlinc");
        let said = String::from_utf8_lossy(&compile.stderr);
        if said.contains("is no longer supported") {
            continue;
        }
        assert!(
            compile.status.success(),
            "instrumented Kotlin must still compile {options:?}:\n{said}\n--- source ---\n{source}",
        );
        if source.contains("fun main(") {
            let run = Command::new(&java)
                .arg("-cp")
                .arg(std::env::join_paths([".", &jar]).unwrap())
                .arg(format!("app.{name}Kt"))
                .current_dir(&root)
                .output()
                .expect("java");
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
            printed.push(String::from_utf8_lossy(&run.stdout).trim().to_owned());
        }
    }
    std::fs::remove_dir_all(root).ok();
    Some(printed)
}

/// Kotlin's compiler reads a condition to narrow types in the code after it:
/// an equality with a constant, a safe call's, a function's with a contract.
/// Each of these is measured, and the code after it compiles and answers as
/// before, with this compiler's own rules and with those of Kotlin 1.9, which
/// takes less from a helper's contract.
#[test]
fn what_a_measured_condition_narrows_stays_narrowed() {
    let _building = common::building();
    const NARROWED: &str = r#"package app

import kotlin.contracts.ExperimentalContracts
import kotlin.contracts.contract

enum class Kind { SHORT, LONG; fun size() = name.length }

@OptIn(ExperimentalContracts::class)
fun text(x: Any?): Boolean { contract { returns(true) implies (x is String) }; return x is String }

class Held(val kind: String?) {
    fun stored(): Int { if (this.kind == "ab") return this.kind.length; return 0 }
    fun after(): Int { if (kind != "ab") return 0; return kind.length }
}

fun constant(x: String?): Int = if (x == "ab") x.length else 0
fun empty(x: String?): Int = if (x?.isEmpty() == false) x.length else 0
fun safe(x: String?): Int = if (x?.length == 2 && x[0] == 'a') x.length else 0
fun negated(x: String?): Int = if (!(x != "ab")) x.length else 0
fun turned(x: Kind?): Int { if (Kind.LONG == x) return x.size(); return 0 }
fun either(x: Kind?): Int { if (x == Kind.LONG || x == Kind.SHORT) return x.size(); return 0 }
fun contracted(x: Any?): Int = if (text(x)) x.length else 0
fun named(x: String?): Int { val n = x?.length; if (n == 2) return x.length; return 0 }
fun looped(x: String?): Int { while (x == "ab") { return x.length }; return 0 }
fun cast(x: Any?): Int = if ((x as? String)?.length == 2) x.length else 0
fun picked(x: String?): Int = when { x == "ab" -> x.length; else -> 0 }
fun both(x: String?, y: String?): Int { if (x == "ab" && y == "abc") return x.length + y.length; return 0 }
fun never(why: String): Nothing = throw IllegalStateException(why)
fun assigned(x: Int): Int { val y: Int; if (x > 1) y = 1 else never("small"); return y }

fun main() {
    val texts = listOf<(String?) -> Int>(
        ::constant, ::empty, ::safe, ::negated, ::contracted, ::named, ::looped, ::cast, ::picked,
        { both(it, "abc") }, { Held(it).stored() }, { Held(it).after() },
    )
    println(texts.map { it("ab") } + texts.map { it("xyz") } + texts.map { it(null) })
    println(listOf(turned(Kind.LONG), turned(null), either(Kind.SHORT), either(null), assigned(2)))
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Narrowed.kt",
        NARROWED,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    // The safe cast stays as written, with its outcomes recorded in the arms.
    let instrumented = rewrite(NARROWED, &obligations.edits);
    assert!(
        instrumented.contains("if ((x as? String)?.length == 2)"),
        "{instrumented}"
    );
    assert!(obligations.manifest.limitations.is_empty());
    let Some(printed) = kotlin_prints(
        "Narrowed",
        &instrumented,
        &obligations,
        &[&[], &["-language-version", "1.9"]],
    ) else {
        return;
    };
    let zeros = |count: usize| ", 0".repeat(count);
    let expected = format!(
        "[2, 2, 2, 2, 2, 2, 2, 2, 2, 5, 2, 2, 0, 3, 0, 0, 3{}]\n[4, 0, 5, 0, 1]",
        zeros(7 + 12)
    );
    assert!(!printed.is_empty());
    for printed in printed {
        assert_eq!(printed.replace("\r\n", "\n"), expected);
    }
}

/// `while (node != null)` narrows `node` for the whole loop body, exactly as an
/// `if` would. The `if` path knew that; the loop path did not, and wrapped the
/// condition anyway -- which cost moshi's `LinkedHashTreeMap` eleven errors of
/// the form "Only safe (?.) calls are allowed on a nullable receiver".
///
/// A loop cannot borrow the `if` repair either. An `if` records both outcomes
/// from its two arms; a loop has one arm, and no place to record the exit that
/// a `break` would not also reach. So it records no branch at all rather than
/// one no test could ever close, and says so in the manifest.
#[test]
fn a_loop_condition_that_narrows_a_type_is_left_alone() {
    let _building = common::building();
    const WALK: &str = r#"package app

class Node(val value: Int, val next: Node?)

object Walk {
    fun total(head: Node?): Int {
        var node = head
        var sum = 0
        while (node != null) {
            sum += node.value
            node = node.next
        }
        return sum
    }
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Walk.kt",
        WALK,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(WALK, &obligations.edits);
    assert!(
        instrumented.contains("while (node != null) {"),
        "the condition is untouched: {instrumented}"
    );
    assert!(
        !obligations
            .manifest
            .branches
            .iter()
            .any(|branch| branch.kind == "loop"),
        "and carries no loop obligation no test could close: {:?}",
        obligations.manifest.branches
    );
    assert!(
        obligations
            .manifest
            .limitations
            .iter()
            .any(|limitation| limitation["kind"] == "condition-narrows-a-type"),
        "the manifest says why: {:?}",
        obligations.manifest.limitations
    );
    kotlin_still_compiles("Walk", &instrumented, &obligations);
}

/// Kotlin requires `contract { ... }` to be the *first* statement of its
/// function. The probe that records a function being entered went first by
/// definition, so moshi's `knownNotNull` -- a one-line helper the whole
/// codebase leans on for null assertions -- stopped compiling, and took the
/// callers' return types with it.
#[test]
fn a_contract_stays_the_first_statement() {
    let _building = common::building();
    const CONTRACT: &str = r#"package app

import kotlin.contracts.ExperimentalContracts
import kotlin.contracts.contract

@OptIn(ExperimentalContracts::class)
internal inline fun <T> markNotNull(value: T?) {
    contract { returns() implies (value != null) }
}

@OptIn(ExperimentalContracts::class)
internal inline fun <T> knownNotNull(value: T?): T {
    markNotNull(value)
    return value
}

object Holder {
    fun length(value: String?): Int = knownNotNull(value).length
}
"#;
    let mut next = 0;
    let mut decisions = 0;
    let obligations = build_jvm_obligations(
        "Contract.kt",
        CONTRACT,
        JvmLanguage::Kotlin,
        &mut next,
        &mut decisions,
    )
    .expect("obligations");
    let instrumented = rewrite(CONTRACT, &obligations.edits);
    for line in instrumented.lines() {
        if let Some(contract) = line.find("contract {") {
            assert!(
                line[..contract].find("HITS").is_none(),
                "nothing is written before the contract: {line}"
            );
        }
    }
    // The function is still measured -- the probe moved, it did not vanish.
    assert_eq!(
        obligations
            .manifest
            .points
            .iter()
            .filter(|point| {
                point.kind == PointKind::Function && point.label.as_deref() == Some("markNotNull")
            })
            .count(),
        1,
        "the function still records being entered: {:?}",
        obligations.manifest.points
    );
    kotlin_still_compiles("Contract", &instrumented, &obligations);
}

/// The runtime is compiled by the project's own build, at whatever release the
/// project set -- and a great many published libraries still compile their main
/// source at Java 8: moshi, gson and OkHttp all do. `ProcessHandle`, which the
/// runtime used to name each forked JVM's evidence, is Java 9, so moshi's
/// `compileJava` failed on Supercov's own file and the whole suite with it.
///
/// A JDK too new to accept release 8 says so and the test skips: it is asking
/// whether the runtime uses anything newer than 8, not whether this toolchain
/// can still express 8.
#[test]
fn the_runtime_compiles_at_the_oldest_release_a_project_may_ask_for() {
    let _building = common::building();
    let Some(javac) = common::tool("javac") else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("release-8");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime-assets/jvm");
    write(
        &root,
        "com/supercorp/supercov/Supercov.java",
        &std::fs::read_to_string(runtime.join("com/supercorp/supercov/Supercov.java"))
            .expect("runtime")
            .replace(
                "static final int PROBE_COUNT = 0; // supercov:probe-count",
                "static final int PROBE_COUNT = 4; // supercov:probe-count",
            ),
    );
    let compile = Command::new(&javac)
        .args([
            "--release",
            "8",
            "-d",
            "out",
            "com/supercorp/supercov/Supercov.java",
        ])
        .current_dir(&root)
        .output()
        .expect("javac");
    let complaint = String::from_utf8_lossy(&compile.stderr);
    if !compile.status.success() && complaint.contains("release version 8") {
        common::skip("jvm", "this JDK no longer accepts release 8");
        std::fs::remove_dir_all(root).ok();
        return;
    }
    assert!(
        compile.status.success(),
        "the runtime must compile at release 8:\n{complaint}"
    );
    std::fs::remove_dir_all(root).ok();
}

/// The strong pass's driver with an executor of static methods, and
/// `Suite.java`, compiled into `out`.
fn compile_driver(javac: &Path, root: &Path, suite: &str) {
    let runtime =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/jvm/com/supercorp/supercov");
    for name in ["Supercov.java", "SupercovStrongPass.java"] {
        write(
            root,
            &format!("com/supercorp/supercov/{name}"),
            &std::fs::read_to_string(runtime.join(name)).expect("runtime"),
        );
    }
    write(
        root,
        "com/supercorp/supercov/Driver.java",
        r#"package com.supercorp.supercov;

public class Driver implements SupercovStrongPass.Executor {
  @Override
  public boolean resolve(SupercovStrongPass.Test test) {
    return true;
  }

  @Override
  public void execute(SupercovStrongPass.Test test, SupercovStrongPass.Outcome outcome)
      throws Throwable {
    Class.forName(test.className, true, Thread.currentThread().getContextClassLoader())
        .getMethod(test.name)
        .invoke(null);
  }

  @Override
  public Object unit(SupercovStrongPass.Test test) {
    return test.name.startsWith("unit") ? test.name : null;
  }

  @Override
  public boolean groups(SupercovStrongPass.Test test) {
    return test.name.startsWith("grouped");
  }

  @Override
  public void executeTogether(
      java.util.List<SupercovStrongPass.Test> tests, SupercovStrongPass.Group group) {
    for (SupercovStrongPass.Test test : tests) {
      java.util.List<SupercovStrongPass.Test> one = java.util.Collections.singletonList(test);
      group.started(one);
      SupercovStrongPass.Outcome outcome = new SupercovStrongPass.Outcome();
      try {
        execute(test, outcome);
        group.passed(one);
      } catch (Throwable error) {
        group.notPassed(one);
      }
    }
  }

  static void check(boolean expected, String argument) {
    if (SupercovStrongPass.inherited(argument) != expected) {
      throw new AssertionError(argument);
    }
  }

  public static void main(String[] args) {
    check(true, "-Xmx128m");
    check(true, "-javaagent:/m2/mockito-core-5.12.0.jar");
    check(true, "-javaagent:/org.jacoco.agent/agent.jar");
    check(false, "-javaagent:/m2/org.jacoco.agent-0.8.6-runtime.jar=destfile=/a/b.exec");
    check(false, "-javaagent:jacocoagent.jar");
    check(false, "-agentlib:jdwp=transport=dt_socket");
    if (args.length == 0) {
      SupercovStrongPass.runEverywhere(new Driver(), "com.supercorp.supercov.Driver");
    } else {
      SupercovStrongPass.minion(new Driver(), args);
    }
  }
}
"#,
    );
    write(root, "Suite.java", suite);
    let compile = Command::new(javac)
        .args(["-nowarn", "-d", "out", "Suite.java"])
        .args(
            ["Supercov", "SupercovStrongPass", "Driver"]
                .map(|name| format!("com/supercorp/supercov/{name}.java")),
        )
        .current_dir(root)
        .output()
        .expect("javac");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
}

/// Runs `pass/plan` in two JVMs, and gives it a minute.
fn run_pass(java: &Path, root: &Path, options: &[&str]) {
    let mut pass = Command::new(java)
        .args(options)
        .args(["-cp", "out", "com.supercorp.supercov.Driver"])
        .current_dir(root)
        .env("SUPERCOV_STRONG_JVM_PLAN", root.join("pass/plan"))
        .env("SUPERCOV_STRONG_RESULTS", root.join("pass/results"))
        .env("SUPERCOV_STRONG_CLAIMS", root.join("pass/claims"))
        .env("SUPERCOV_STRONG_BASELINES", root.join("pass/baselines"))
        .env("SUPERCOV_STRONG_JVMS", "2")
        .spawn()
        .expect("java");
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = pass.try_wait().expect("wait") {
            break Some(status);
        }
        if started.elapsed().as_secs() > 60 {
            pass.kill().ok();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(
        status.is_some_and(|status| status.success()),
        "the pass did not end: {status:?}"
    );
}

/// A mutation run's JVMs end although a test leaves threads and a security
/// manager that refuses the exit, and a test's own security manager works in
/// a mutant's class loader: gson's `ReflectionAccessTest` broke both, so its
/// run decided every mutant and then waited forever.
#[test]
fn a_mutant_jvm_ends_whatever_its_tests_left() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("strong-end");
    compile_driver(
        &javac,
        &root,
        r#"import java.security.Permission;

public class Suite {
  static class Loaded {}

  static void install(SecurityManager manager) {
    try {
      System.setSecurityManager(manager);
    } catch (UnsupportedOperationException newerJdk) {
      // Nothing to leave behind.
    }
  }

  public static void restores() {
    final Permission refused = new RuntimePermission("refused");
    install(new SecurityManager() {
      @Override
      public void checkPermission(Permission asked) {
        if (refused.equals(asked)) {
          throw new SecurityException("refused");
        }
      }
    });
    try {
      new Loaded();
    } finally {
      install(null);
    }
  }

  public static void leaves() {
    Thread left = new Thread(() -> {
      while (true) {
        java.util.concurrent.locks.LockSupport.park();
      }
    });
    left.setDaemon(false);
    left.start();
    install(new SecurityManager() {
      @Override
      public void checkPermission(Permission asked) {}

      @Override
      public void checkExit(int status) {
        throw new SecurityException("no exit");
      }
    });
  }
}
"#,
    );
    write(
        &root,
        "pass/plan",
        "T\t0\tSuite\trestores\t1\nT\t1\tSuite\tleaves\t1\nM\t0\tfirst\t0\t0\t.\t0\nM\t1\tsecond\t0\t1\t.\t1\n",
    );
    run_pass(&java, &root, &[]);
    let results = std::fs::read_to_string(root.join("pass/results")).expect("results");
    for id in ["first", "second"] {
        assert!(
            results.contains(&format!(r#""id":"{id}","status":"survived""#)),
            "{results}"
        );
    }
    std::fs::remove_dir_all(root).ok();
}

/// What a mutant's verdict says when its test never ends, at a switch or
/// away from one, takes the heap, fails without the mutant or only the first
/// time it is run, or takes longer here than its limit allows without the
/// mutant too; and when its tests are run in parts by both JVMs, or several
/// in one execution.
#[test]
fn a_mutant_is_judged_by_what_it_does_to_a_test_that_passes_without_it() {
    let _building = common::building();
    let (Some(javac), Some(java)) = (common::tool("javac"), common::tool("java")) else {
        common::skip("jvm", "no JDK found");
        return;
    };
    let root = temporary("strong-verdicts");
    compile_driver(
        &javac,
        &root,
        r#"import com.supercorp.supercov.Supercov;

public class Suite {
  public static void passes() {}

  public static void kills() {
    if (Supercov.on(0, 1)) {
      throw new AssertionError("killed");
    }
  }

  public static void loopsAtItsSwitch() {
    while (Supercov.on(0, 2)) {}
  }

  public static void loopsElsewhere() {
    boolean on = Supercov.on(0, 3);
    while (on) {
      Thread.yield();
    }
  }

  public static void takesTheHeap() {
    java.util.List<int[]> held = new java.util.ArrayList<>();
    while (Supercov.on(0, 4)) {
      held.add(new int[1 << 20]);
    }
  }

  public static void fails() {
    throw new AssertionError("always");
  }

  // Takes longer than its limit, which a measured run of 1 ms gives.
  public static void isSlowerHere() throws Exception {
    boolean on = Supercov.on(0, 9);
    Thread.sleep(on ? 5600 : 5500);
  }

  public static void groupedPasses() {}

  public static void groupedKills() {
    if (Supercov.on(0, 10)) {
      throw new AssertionError("killed");
    }
  }

  // Its failure in the group says nothing: alone it passes.
  public static void groupedFailsInAGroup() {
    if (Thread.currentThread().getName().endsWith("-group")) {
      throw new AssertionError("in a group");
    }
  }

  public static void groupedLoops() {
    while (Supercov.on(0, 11)) {}
  }

  public static void groupedNeverEnds() {
    boolean on = Supercov.on(0, 12);
    while (on) {
      Thread.yield();
    }
  }

  static int times = 0;

  public static void unitOfTwo() {
    if (++times > 1) {
      throw new AssertionError("run twice");
    }
  }

  public static void failsTheFirstTime() throws Exception {
    // Of all the JVMs: the class path is the build's.
    String here = Suite.class.getProtectionDomain().getCodeSource().getLocation().getPath();
    if (new java.io.File(here, "ran").createNewFile()) {
      throw new AssertionError("first");
    }
  }
}
"#,
    );
    // Tests of 3 s in the measured run are a part each.
    write(
        &root,
        "pass/plan",
        "T\t0\tSuite\tpasses\t3000\nT\t1\tSuite\tkills\t3000\nT\t2\tSuite\tloopsAtItsSwitch\t1\n\
         T\t3\tSuite\tloopsElsewhere\t1\nT\t4\tSuite\ttakesTheHeap\t1\nT\t5\tSuite\tfails\t1\n\
         T\t6\tSuite\tfailsTheFirstTime\t1\nT\t7\tSuite\tpasses\t3000\n\
         T\t8\tSuite\tisSlowerHere\t1\n\
         T\t9\tSuite\tgroupedPasses\t1\nT\t10\tSuite\tgroupedFailsInAGroup\t1\n\
         T\t11\tSuite\tgroupedKills\t1\nT\t12\tSuite\tgroupedLoops\t1\n\
         T\t13\tSuite\tgroupedNeverEnds\t1\nT\t14\tSuite\tunitOfTwo\t1\n\
         T\t15\tSuite\tunitOfTwo\t1\n\
         M\t0\tkilled\t0\t1\t.\t0,1,7\nM\t1\tswitch\t0\t2\t.\t2\nM\t2\telsewhere\t0\t3\t.\t3\n\
         M\t3\theap\t0\t4\t.\t4\nM\t4\tfirst\t0\t6\t.\t6\nM\t5\tparts\t0\t7\t.\t0,1,7\n\
         M\t6\tunpassable\t0\t8\t.\t5\nM\t7\tslower\t0\t9\t.\t8\n\
         M\t8\tgroup killed\t0\t10\t.\t9,10,11,12\n\
         M\t9\tgroup survived\t0\t13\t.\t9,10,11,12,13\n\
         M\t10\tgroup switch\t0\t11\t.\t9,10,12,11\n\
         M\t11\tgroup elsewhere\t0\t12\t.\t9,10,13,11\n\
         M\t12\tunit\t0\t14\t.\t14,15,0\n",
    );
    run_pass(&java, &root, &["-Xmx128m"]);
    let results = std::fs::read_to_string(root.join("pass/results")).expect("results");
    let verdict = |id: &str| {
        let line = results
            .lines()
            .filter(|line| line.contains(&format!(r#""id":"{id}""#)))
            .collect::<Vec<_>>();
        assert_eq!(line.len(), 1, "{id}: {results}");
        serde_json::from_str::<serde_json::Value>(line[0]).expect("json")
    };
    for (id, killer) in [
        ("group killed", "groupedKills"),
        ("group switch", "groupedLoops"),
        ("group elsewhere", "groupedNeverEnds"),
    ] {
        assert_eq!(verdict(id)["killedBy"], killer, "{results}");
    }
    // A loop at its switch is ended there once its time is up, or, where the
    // machine gives its thread no processor in the 0.9 s it then has, is left
    // as one that never ends: a timeout all the same.
    const ENDED: &str = "the mutant passed its evaluation limit";
    const LEFT: &str = "ran past its time limit";
    for (id, status, tests, reason) in [
        ("killed", "killed", 2, Some("java.lang.reflect.Invocation")),
        ("switch", "timeout", 1, Some(ENDED)),
        ("elsewhere", "timeout", 1, Some(LEFT)),
        ("heap", "timeout", 1, Some("the mutant ")),
        ("first", "survived", 1, None),
        ("parts", "survived", 3, None),
        ("slower", "survived", 1, None),
        ("unpassable", "survived", 0, Some("no-passing-candidate")),
        (
            "group killed",
            "killed",
            3,
            Some("java.lang.reflect.Invocation"),
        ),
        ("group survived", "survived", 5, None),
        ("group switch", "timeout", 3, Some(ENDED)),
        ("group elsewhere", "timeout", 3, Some(LEFT)),
        ("unit", "survived", 3, None),
    ] {
        let verdict = verdict(id);
        assert_eq!(verdict["status"], status, "{id}: {verdict}");
        assert_eq!(verdict["tests"], tests, "{id}: {verdict}");
        assert_eq!(
            verdict["reason"].as_str().is_some(),
            reason.is_some(),
            "{id}: {verdict}"
        );
        if let Some(reason) = reason {
            let said = verdict["reason"].as_str().unwrap();
            assert!(
                said.starts_with(reason) || (reason == ENDED && said == LEFT),
                "{id}: {verdict}"
            );
        }
    }
    std::fs::remove_dir_all(root).ok();
}
