//! The whole JVM lifecycle, through a real build system.
//!
//! The frontend test proves instrumented Java and Kotlin compile and that the
//! JUnit Platform listener attributes what they reach. This proves the parts
//! around it: that a project is copied and rewritten without touching the
//! author's tree, that Supercov's runtime, listener and configuration land
//! where the build already looks, that the build runs the suite unchanged, and
//! that a run is published and can be read back.
//!
//! Needs Maven and a JDK, and Maven needs its dependencies resolvable. Skips
//! otherwise rather than failing a suite the machine cannot run.
//!
//! Every test here is `#[ignore]`, and `npm run test:jvm` passes
//! `--include-ignored`. Not because they are unimportant -- they are the only
//! proof the JVM frontend works at all -- but because running a real Gradle or
//! Maven build belongs to a job that provisioned one. The CI job that does
//! sets up a JDK, Gradle with its cache, the Kotlin compiler and the JUnit
//! console runner, and finishes in twelve minutes. `cargo test --workspace`
//! picks them up on any runner that merely happens to have a JDK on it, cold
//! caches and all: the filesystem-safety job went from eleven minutes to over
//! seventy on Windows that way, and would now hit its timeout and fail.
//!
//! A test that needs a toolchain provisioned for it should say so rather than
//! run wherever one is lying around.

use std::path::{Path, PathBuf};
use std::process::Command;

use supercov_engine::coverage_report::{
    ArchiveReportRequest, CoverageReport, ExitCodeInput, analyze_coverage_archive,
};
use supercov_engine::jvm_project::JvmBuild;
use supercov_engine::jvm_run::{DirectJvmRunRequest, DirectJvmRunResult, run_direct_jvm};

/// What each of the run's tests executed, as the first query records it.
fn recorded_executions(result: &DirectJvmRunResult) -> serde_json::Value {
    let root = result
        .run_directory
        .ancestors()
        .nth(3)
        .expect("the project root");
    let inventory = supercov_engine::run_store::discover_runs(root).unwrap();
    let id = result.run_directory.file_name().unwrap().to_str().unwrap();
    let run = supercov_engine::run_store::select_run(&inventory, Some(id)).unwrap();
    serde_json::to_value(
        supercov_engine::source_manifest::executions_of(run)
            .expect("the run records what each test executed"),
    )
    .unwrap()
}

mod common;

fn temporary(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "supercov-jvm-run-{label}-{}-{}",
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

/// A published run's coverage, worked out from its evidence.
fn report_of(result: &DirectJvmRunResult) -> CoverageReport {
    analyze_coverage_archive(&ArchiveReportRequest {
        archive_path: result.run_directory.join("evidence.raw.gz"),
        run_id: result.run_id.clone(),
        generated_at: "2026-01-01T00:00:00.000Z".into(),
        integrity: None,
        test_exit_code: ExitCodeInput::Present(Some(0)),
        test_filter: None,
    })
    .expect("report")
}

const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>example</groupId>
  <artifactId>demo</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.source>17</maven.compiler.source>
    <maven.compiler.target>17</maven.compiler.target>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.10.2</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.2.5</version>
      </plugin>
    </plugins>
  </build>
</project>
"#;

/// `a > 10 && loud` gives two conditions, so MC/DC has something to say. The
/// suite shows one condition's independence and not the other's, which is the
/// difference between a number that measures something and one that does not.
const SOURCE: &str = r#"package app;

public class Calculator {
    public static String size(int a, boolean loud) {
        if (a > 10 && loud) {
            return "BIG";
        }
        return "small";
    }
}
"#;

const SUITE: &str = r#"package app;

import org.junit.jupiter.api.Disabled;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;
import static org.junit.jupiter.api.Assertions.assertEquals;

class CalculatorTest {
    // Two invocations named alike, and one whose name holds a tab: each is
    // its own test, under a name that reads back as one line.
    @ParameterizedTest(name = "value {0}")
    @ValueSource(strings = {"x", "x", "a\tb"})
    void named(String value) {
        assertEquals("small", Calculator.size(value.length(), false));
    }

    @Test
    void bigWhenLoudAndLarge() {
        assertEquals("BIG", Calculator.size(20, true));
    }

    @Test
    void smallOtherwise() {
        assertEquals("small", Calculator.size(1, false));
    }

    @Test
    @Disabled("proves a skipped test is recorded as one")
    void neverRuns() {
        assertEquals("small", Calculator.size(0, true));
    }
}
"#;

fn fixture(root: &Path) {
    write(root, "pom.xml", POM);
    write(root, "src/main/java/app/Calculator.java", SOURCE);
    write(root, "src/test/java/app/CalculatorTest.java", SUITE);
}

/// Maven resolves from the network on a cold cache. A machine without it can
/// still run every other test in the suite.
fn maven_can_resolve(mvn: &Path, root: &Path) -> bool {
    fixture(root);
    Command::new(mvn)
        .args(["-q", "test"])
        .current_dir(root)
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_maven_project_runs_through_its_own_build_and_publishes_what_each_test_reached() {
    let _building = common::building();
    let Some(mvn) = common::tool("mvn") else {
        common::skip("jvm", "no Maven found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("maven-warmup");
        let built = maven_can_resolve(&mvn, &warmup);
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Maven cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("maven");
    fixture(&root);
    let before = std::fs::read_to_string(root.join("src/main/java/app/Calculator.java")).unwrap();

    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![mvn.display().to_string(), "test".into()],
        run_id: "run-jvm-maven".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };

    // The author's tree is untouched: instrumentation happens on a copy, and
    // nothing Supercov generates lands beside the code they wrote.
    assert_eq!(
        std::fs::read_to_string(root.join("src/main/java/app/Calculator.java")).unwrap(),
        before,
        "the project's own sources must come back exactly as they went in"
    );
    assert!(
        !root
            .join("src/main/java/com/supercorp/supercov/Supercov.java")
            .exists(),
        "Supercov's runtime belongs in the workspace, not in the author's tree"
    );

    assert_eq!(result.exit_code, 0);
    assert_eq!(result.build, JvmBuild::Maven);
    assert_eq!(result.source_files, 1);
    // The disabled one included: a test the suite declared and did not run is
    // a fact worth reporting, not an absence worth hiding.
    assert_eq!(result.tests, 6);

    let archive = result.run_directory.join("evidence.raw.gz");
    let entries =
        supercov_engine::evidence_archive::read_archive(&archive).expect("published archive");
    let named = entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect::<Vec<_>>();
    for required in ["coverage-model.json", "frontend.json", "manifest.json"] {
        assert!(named.contains(&required), "{named:?}");
    }
    assert_eq!(
        named
            .iter()
            .filter(|path| path.ends_with("mcdc.json"))
            .count(),
        6,
        "one record per test: {named:?}"
    );

    let records = entries
        .iter()
        .filter(|entry| entry.path.ends_with("mcdc.json"))
        .map(|entry| String::from_utf8(entry.contents.clone()).expect("utf-8"))
        .collect::<Vec<_>>();
    let statuses = records
        .iter()
        .filter(|record| record.contains("\"status\":\"skipped\""))
        .count();
    assert_eq!(statuses, 1, "the disabled test is recorded as skipped");
    assert!(
        records
            .iter()
            .any(|record| record.contains("CalculatorTest#bigWhenLoudAndLarge()")),
        "tests carry the names the framework itself chose"
    );
    for invocation in ["#[1] value x", "#[2] value x", "#[3] value a\\\\tb"] {
        assert!(
            records.iter().any(|record| record.contains(invocation)),
            "{invocation} in {records:?}"
        );
    }
    assert!(
        records
            .iter()
            .all(|record| record.contains("\"runner\":\"junit-platform\"")),
        "{records:?}"
    );
    std::fs::remove_dir_all(root).ok();
}

const BUILD_GRADLE: &str = r#"plugins {
    id 'java'
}

repositories {
    mavenCentral()
}

dependencies {
    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'
    // Gradle 9 requires every project to declare this itself, in exactly the
    // configuration its documentation recommends: on the classpath the tests
    // run with, not the one they compile against.
    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'
}

test {
    useJUnitPlatform()
}

// No warning passes, as a script says it and as a plugin does.
compileJava {
    options.compilerArgs += ['-Xlint:all', '-Werror']
    options.compilerArgumentProviders.add({ ['-Werror'] } as CommandLineArgumentProvider)
}
"#;

fn gradle_fixture(root: &Path) {
    write(root, "settings.gradle", "rootProject.name = 'demo'\n");
    write(root, "build.gradle", BUILD_GRADLE);
    write(root, "src/main/java/app/Calculator.java", SOURCE);
    write(root, "src/test/java/app/CalculatorTest.java", SUITE);
}

#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_gradle_project_runs_through_its_own_build_and_publishes_what_each_test_reached() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("gradle-warmup");
        gradle_fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Gradle cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("gradle");
    gradle_fixture(&root);
    let before = std::fs::read_to_string(root.join("build.gradle")).unwrap();

    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-gradle".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };

    // The launcher dependency goes into the copy, never into the author's own
    // build file.
    assert_eq!(
        std::fs::read_to_string(root.join("build.gradle")).unwrap(),
        before,
        "the project's own build file must come back exactly as it went in"
    );
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.build, JvmBuild::Gradle);
    // The shared suite: two tests, a disabled one, three invocations.
    assert_eq!(result.tests, 6);

    // Run again with nothing changed: Gradle finds the test task up to date,
    // and it runs all the same; what it compiled stays.
    let compiled = root
        .join(".supercov/workspaces/workspace")
        .join(root.file_name().unwrap())
        .join("build/classes/java/main/app/Calculator.class");
    let time = || {
        std::fs::metadata(&compiled)
            .unwrap_or_else(|error| panic!("{}: {error}", compiled.display()))
            .modified()
            .unwrap()
    };
    let first = time();
    let mut diagnostics = Vec::new();
    let again = DirectJvmRunRequest {
        run_id: "run-jvm-gradle-again".into(),
        started_at: "2026-01-01T00:01:00.000Z".into(),
        ..request
    };
    let result = run_direct_jvm(&again, &mut diagnostics)
        .unwrap_or_else(|error| panic!("{error}\n{}", String::from_utf8_lossy(&diagnostics)));
    assert_eq!((result.exit_code, result.tests), (0, 6));
    assert_eq!(time(), first, "the unchanged source was compiled again");
    std::fs::remove_dir_all(root).ok();
}

/// A JUnit 4 subproject, declared through a version catalog the way moshi
/// declares it, in a Kotlin DSL build whose root only aggregates.
fn gradle_junit4_fixture(root: &Path) {
    write(
        root,
        "settings.gradle.kts",
        "rootProject.name = \"demo\"\ninclude(\"core\")\n",
    );
    write(root, "build.gradle.kts", "");
    write(
        root,
        "gradle/libs.versions.toml",
        "[libraries]\njunit = \"junit:junit:4.13.2\"\n",
    );
    write(
        root,
        "core/build.gradle.kts",
        "plugins { java }\n\nrepositories { mavenCentral() }\n\ndependencies {\n    testImplementation(libs.junit)\n}\n\n// No warning passes, as a script says it and as a plugin does.\ntasks.compileJava {\n    options.compilerArgs.addAll(listOf(\"-Xlint:all\", \"-Werror\"))\n    options.compilerArgumentProviders.add(CommandLineArgumentProvider { listOf(\"-Werror\") })\n}\n",
    );
    write(root, "core/src/main/java/app/Calculator.java", SOURCE);
    write(
        root,
        "core/src/test/java/app/CalculatorTest.java",
        "package app;\n\nimport org.junit.Test;\nimport static org.junit.Assert.assertEquals;\n\npublic class CalculatorTest {\n    @Test\n    public void bigWhenLoudAndLarge() {\n        assertEquals(\"BIG\", Calculator.size(20, true));\n    }\n\n    @Test\n    public void smallOtherwise() {\n        assertEquals(\"small\", Calculator.size(1, false));\n    }\n}\n",
    );
}

/// Gradle runs JUnit 4 through a framework of its own, which no platform
/// listener hears. The copy runs the same tests on the platform through
/// Vintage, as Maven's already did, so they are attributed rather than
/// declined -- and the author's build files are left exactly as they were.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_gradle_junit_4_project_runs_on_the_platform_in_the_copy() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("gradle-junit4-warmup");
        gradle_junit4_fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Gradle cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("gradle-junit4");
    gradle_junit4_fixture(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-gradle-junit4".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    let diagnostics = String::from_utf8_lossy(&diagnostics);
    assert_eq!(result.exit_code, 0, "{diagnostics}");
    assert_eq!(result.tests, 2, "{diagnostics}");
    assert!(
        diagnostics.contains("junit-vintage-engine"),
        "{diagnostics}"
    );
    assert!(!diagnostics.contains("not attributed"), "{diagnostics}");
    assert_eq!(
        std::fs::read_to_string(root.join("build.gradle.kts")).unwrap(),
        "",
        "the project's own build file must come back exactly as it went in"
    );
    let records = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive")
    .into_iter()
    .filter(|entry| entry.path.ends_with("mcdc.json"))
    .map(|entry| String::from_utf8(entry.contents).expect("utf-8"))
    .collect::<Vec<_>>();
    assert!(
        records
            .iter()
            .any(|record| record.contains("CalculatorTest#bigWhenLoudAndLarge")),
        "{records:?}"
    );
    // Each test is recorded with the file that declares it: JUnit names the
    // class in full, and matching that on the bare file name left every JVM
    // test without one -- and `tests affected` with nothing to answer about.
    let executions: serde_json::Value = recorded_executions(&result);
    let tests = executions["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2, "{executions}");
    assert!(
        tests
            .iter()
            .all(|t| t["test"]["file"] == "core/src/test/java/app/CalculatorTest.java"),
        "{executions}"
    );
    std::fs::remove_dir_all(root).ok();
}

const TESTNG_POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>example</groupId>
  <artifactId>demo</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.source>17</maven.compiler.source>
    <maven.compiler.target>17</maven.compiler.target>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.testng</groupId>
      <artifactId>testng</artifactId>
      <version>7.10.2</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.2.5</version>
      </plugin>
    </plugins>
  </build>
</project>
"#;

/// TestNG's own idioms: a data provider that runs one method several times,
/// and a skip. Neither has a JUnit Platform equivalent to fall back on. And
/// a `@BeforeClass`, which runs outside every test.
const TESTNG_SUITE: &str = r#"package app;

import org.testng.SkipException;
import org.testng.annotations.BeforeClass;
import org.testng.annotations.DataProvider;
import org.testng.annotations.Test;
import static org.testng.Assert.assertEquals;

public class CalculatorTest {
    @BeforeClass
    public void warm() {
        Calculator.size(0, false);
    }

    @DataProvider(name = "sizes")
    public Object[][] sizes() {
        return new Object[][] {{20, true, "BIG"}, {1, false, "small"}};
    }

    @Test(dataProvider = "sizes")
    public void sizesAreNamed(int a, boolean loud, String expected) {
        assertEquals(Calculator.size(a, loud), expected);
    }

    @Test
    public void notToday() {
        throw new SkipException("nothing to do here");
    }
}
"#;

fn testng_fixture(root: &Path) {
    write(root, "pom.xml", TESTNG_POM);
    write(root, "src/main/java/app/Calculator.java", SOURCE);
    write(root, "src/test/java/app/CalculatorTest.java", TESTNG_SUITE);
}

#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_testng_suite_is_attributed_through_its_own_lifecycle() {
    let _building = common::building();
    // TestNG is the one framework the JUnit Platform does not report, so it
    // needs a listener of its own. Kotest and Spock are platform engines and
    // need nothing extra.
    let Some(mvn) = common::tool("mvn") else {
        common::skip("jvm", "no Maven found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("testng-warmup");
        testng_fixture(&warmup);
        let built = Command::new(&mvn)
            .args(["-q", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip("jvm", "Maven cannot resolve TestNG here");
        return;
    }

    let root = temporary("testng");
    testng_fixture(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![mvn.display().to_string(), "-q".into(), "test".into()],
        run_id: "run-jvm-testng".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };

    // Two data-provider invocations and the skip. The invocations are separate
    // tests because they reach different code, which is the point of a data
    // provider: collapsing them would credit one with what the other proved.
    assert_eq!(
        result.tests,
        3,
        "{diagnostics:?}",
        diagnostics = String::from_utf8_lossy(&diagnostics)
    );

    let archive = result.run_directory.join("evidence.raw.gz");
    let records = supercov_engine::evidence_archive::read_archive(&archive)
        .expect("published archive")
        .into_iter()
        .filter(|entry| entry.path.ends_with("mcdc.json"))
        .map(|entry| String::from_utf8(entry.contents).expect("utf-8"))
        .collect::<Vec<_>>();
    assert!(
        records
            .iter()
            .any(|record| record.contains("CalculatorTest#sizesAreNamed()")),
        "{records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.contains("CalculatorTest#sizesAreNamed()[1]")),
        "a second invocation is its own test: {records:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.contains("\"status\":\"skipped\""))
            .count(),
        1,
        "the skipped test is recorded as one: {records:?}"
    );
    // Attributed by the lifecycle that actually saw it. A project can run both
    // frameworks in one JVM, so a result naming the platform here would claim
    // it was announced by something that never saw it.
    assert!(
        records
            .iter()
            .all(|record| record.contains("\"runner\":\"testng\"")),
        "{records:?}"
    );
    // The `@BeforeClass` runs before TestNG reports a test of its class:
    // what ran outside every test, which every test is credited with.
    assert!(
        records
            .iter()
            .any(|record| record.contains("#<outside every test>")
                && record.contains("\"role\":\"setup\"")
                && !record.contains("\"testFile\"")),
        "{records:?}"
    );
    std::fs::remove_dir_all(root).ok();
}

const KOTLIN_BUILD_GRADLE: &str = r#"plugins {
    id 'org.jetbrains.kotlin.jvm' version '2.2.20'
}

repositories {
    mavenCentral()
}

// Pinned so the Java and Kotlin compilers agree on a target; Gradle refuses
// the build otherwise, and what is under test here is Supercov, not a
// toolchain mismatch.
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

dependencies {
    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'
    testImplementation 'org.jetbrains.kotlin:kotlin-test'
    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'
}

test {
    useJUnitPlatform()
}
"#;

const KOTLIN_SOURCE: &str = r#"package app

object Calculator {
    fun size(a: Int, loud: Boolean): String {
        if (a > 10 && loud) {
            return "BIG"
        }
        return "small"
    }
}
"#;

const KOTLIN_SUITE: &str = r#"package app

import kotlin.test.Test
import kotlin.test.assertEquals

class CalculatorTest {
    @Test
    fun bigWhenLoudAndLarge() {
        assertEquals("BIG", Calculator.size(20, true))
    }

    @Test
    fun smallOtherwise() {
        assertEquals("small", Calculator.size(1, false))
    }
}
"#;

fn kotlin_fixture(root: &Path) {
    write(root, "settings.gradle", "rootProject.name = 'demo'\n");
    write(root, "build.gradle", KOTLIN_BUILD_GRADLE);
    write(root, "src/main/kotlin/app/Calculator.kt", KOTLIN_SOURCE);
    write(root, "src/test/kotlin/app/CalculatorTest.kt", KOTLIN_SUITE);
    // Class bodies written on one line, which the grammar once read as an
    // error, leaving the file unmeasured.
    write(
        root,
        "src/main/kotlin/app/Labels.kt",
        "package app\n\nclass Labels { fun label(loud: Boolean) = if (loud) \"LOUD\" else \"quiet\" }\nobject Names { val name = \"labels\" }\n",
    );
    write(
        root,
        "src/test/kotlin/app/LabelsTest.kt",
        "package app\n\nimport kotlin.test.Test\nimport kotlin.test.assertEquals\n\nclass LabelsTest {\n    @Test\n    fun loudIsUpperCase() {\n        assertEquals(\"LOUD\", Labels().label(true))\n    }\n}\n",
    );
}

#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_kotlin_project_is_measured_like_any_other_jvm_one() {
    let _building = common::building();
    // Kotlin is instrumented by the same rewriter and attributed by the same
    // listener; what differs is only the grammar the obligations come from.
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("kotlin-warmup");
        kotlin_fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip("jvm", "Gradle cannot build this Kotlin project here");
        return;
    }

    let root = temporary("kotlin");
    kotlin_fixture(&root);
    // Valid Kotlin the grammar rejects: a parenthesised call inside a lambda.
    // The file is still compiled and run, but it is said to carry nothing.
    write(
        &root,
        "src/main/kotlin/app/Apply.kt",
        "package app\n\nfun apply(g: (Int) -> Int) = run { (g)(1) }\n",
    );
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-kotlin".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.tests, 3);
    assert_eq!(result.source_files, 2);
    let said = String::from_utf8_lossy(&diagnostics);
    assert!(
        said.contains("could not parse src/main/kotlin/app/Apply.kt"),
        "{said}"
    );

    // The decision the Kotlin source declares is in the published manifest,
    // which is what the numbers are measured against.
    let entries = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive");
    let manifest = String::from_utf8(
        entries
            .into_iter()
            .find(|entry| entry.path == "manifest.json")
            .expect("manifest")
            .contents,
    )
    .expect("utf-8");
    assert!(manifest.contains("Calculator.kt"), "{manifest}");
    assert!(manifest.contains("Labels.kt"), "{manifest}");
    assert!(!manifest.contains("does not parse"), "{manifest}");
    assert_eq!(
        manifest.matches("file-does-not-parse").count(),
        1,
        "{manifest}"
    );
    assert!(
        manifest.contains("\"source\":\"src/main/kotlin/app/Apply.kt\""),
        "{manifest}"
    );
    assert_eq!(manifest.matches("\"conditions\"").count(), 1, "{manifest}");

    // `if (a > 10 && loud)` went both ways, and `if (loud)` only when it
    // was: four outcomes, each counted once.
    let report = report_of(&result);
    let branches = &report.view.summary.branches;
    assert_eq!(
        (branches.covered, branches.total),
        (3, 4),
        "{:?}",
        report.view.branches
    );
    std::fs::remove_dir_all(root).ok();
}

/// Two modules, each with its own source set and its own test JVM. This is
/// the shape most real Java projects have, and almost nothing about a
/// single-module build generalises to it on its own: each module compiles only
/// its own sources, so a runtime written once at the top is invisible to every
/// one of them, and each forks a JVM of its own, so one evidence path would be
/// overwritten by whichever module finished last.
fn multi_module_maven(root: &Path) {
    write(
        root,
        "pom.xml",
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>example</groupId>
  <artifactId>parent</artifactId>
  <version>1.0</version>
  <packaging>pom</packaging>
  <modules>
    <module>core</module>
    <module>app</module>
  </modules>
  <properties>
    <maven.compiler.source>17</maven.compiler.source>
    <maven.compiler.target>17</maven.compiler.target>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.10.2</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
</project>
"#,
    );
    for module in ["core", "app"] {
        write(
            root,
            &format!("{module}/pom.xml"),
            &format!(
                r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent>
    <groupId>example</groupId>
    <artifactId>parent</artifactId>
    <version>1.0</version>
  </parent>
  <artifactId>{module}</artifactId>
</project>
"#
            ),
        );
    }
    write(
        root,
        "core/src/main/java/core/Calc.java",
        &SOURCE
            .replace("package app;", "package core;")
            .replace("class Calculator", "class Calc"),
    );
    write(
        root,
        "core/src/test/java/core/CalcTest.java",
        "package core;\n\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nclass CalcTest {\n    @Test void big() { assertEquals(\"BIG\", Calc.size(20, true)); }\n    @Test void small() { assertEquals(\"small\", Calc.size(1, false)); }\n}\n",
    );
    write(
        root,
        "app/src/main/java/app/Greet.java",
        "package app;\n\npublic class Greet {\n    public static String hi(boolean loud) {\n        if (loud) { return \"HI\"; }\n        return \"hi\";\n    }\n}\n",
    );
    write(
        root,
        "app/src/test/java/app/GreetTest.java",
        "package app;\n\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nclass GreetTest {\n    @Test void loud() { assertEquals(\"HI\", Greet.hi(true)); }\n}\n",
    );
}

#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn every_module_of_a_multi_module_build_is_measured_and_merged() {
    let _building = common::building();
    let Some(mvn) = common::tool("mvn") else {
        common::skip("jvm", "no Maven found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("multi-warmup");
        multi_module_maven(&warmup);
        let built = Command::new(&mvn)
            .args(["-q", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Maven cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("multi");
    multi_module_maven(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![mvn.display().to_string(), "-q".into(), "test".into()],
        run_id: "run-jvm-multi".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.modules, 2);
    assert_eq!(result.source_files, 2);
    // Every module's tests, not just the last one to finish.
    assert_eq!(result.tests, 3);

    let entries = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive");
    let records = entries
        .iter()
        .filter(|entry| entry.path.ends_with("mcdc.json"))
        .map(|entry| String::from_utf8(entry.contents.clone()).expect("utf-8"))
        .collect::<Vec<_>>();
    // The module is the worker, because the module is what forked a JVM.
    assert!(
        records
            .iter()
            .any(|record| record.contains("\"workerId\":\"core\"")),
        "{records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.contains("\"workerId\":\"app\"")),
        "{records:?}"
    );
    // And both modules' obligations are in the one manifest the numbers are
    // measured against.
    let manifest = String::from_utf8(
        entries
            .into_iter()
            .find(|entry| entry.path == "manifest.json")
            .expect("manifest")
            .contents,
    )
    .expect("utf-8");
    assert!(
        manifest.contains("core/src/main/java/core/Calc.java"),
        "{manifest}"
    );
    assert!(
        manifest.contains("app/src/main/java/app/Greet.java"),
        "{manifest}"
    );
    std::fs::remove_dir_all(root).ok();
}

fn multi_project_gradle(root: &Path) {
    write(
        root,
        "settings.gradle",
        "rootProject.name = 'demo'\ninclude 'core', 'app'\n",
    );
    // The root only aggregates: it has no source set of its own, which is the
    // usual shape and the one a root-only dependency declaration would miss.
    write(
        root,
        "build.gradle",
        "subprojects {\n    apply plugin: 'java'\n    repositories { mavenCentral() }\n    dependencies {\n        testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n        testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n    }\n    test { useJUnitPlatform() }\n}\n",
    );
    write(root, "core/build.gradle", "");
    write(root, "app/build.gradle", "");
    write(
        root,
        "core/src/main/java/core/Calc.java",
        "package core;\n\npublic class Calc {\n    public static String size(int a, boolean loud) {\n        if (a > 10 && loud) { return \"BIG\"; }\n        return \"small\";\n    }\n}\n",
    );
    write(
        root,
        "core/src/test/java/core/CalcTest.java",
        "package core;\n\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nclass CalcTest {\n    @Test void big() { assertEquals(\"BIG\", Calc.size(20, true)); }\n}\n",
    );
    write(
        root,
        "app/src/main/java/app/Greet.java",
        "package app;\n\npublic class Greet {\n    public static String hi(boolean loud) {\n        if (loud) { return \"HI\"; }\n        return \"hi\";\n    }\n}\n",
    );
    write(
        root,
        "app/src/test/java/app/GreetTest.java",
        "package app;\n\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nclass GreetTest {\n    @Test void loud() { assertEquals(\"HI\", Greet.hi(true)); }\n}\n",
    );
}

/// A Gradle build whose root only aggregates. A dependency declared in the
/// root reaches none of the subprojects, and the subprojects are where the
/// test sources -- and so the listener Supercov compiles -- actually live.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_multi_project_gradle_build_reaches_every_subproject() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("multi-gradle-warmup");
        multi_project_gradle(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Gradle cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("multi-gradle");
    multi_project_gradle(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-multi-gradle".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.modules, 2);
    assert_eq!(result.tests, 2);
    std::fs::remove_dir_all(root).ok();
}

/// Kotest is the reason the platform listener exists rather than an annotation
/// rewriter: its tests are strings in a constructor block, not annotated
/// methods, so nothing that reads test source can find them. The platform
/// announces them like any other engine's.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_kotest_spec_is_attributed_under_the_names_kotest_reports() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let fixture = |root: &Path| {
        write(root, "settings.gradle", "rootProject.name = 'demo'\n");
        write(
            root,
            "build.gradle",
            &KOTLIN_BUILD_GRADLE.replace(
                "testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n    testImplementation 'org.jetbrains.kotlin:kotlin-test'",
                "testImplementation 'io.kotest:kotest-runner-junit5:5.9.1'",
            ),
        );
        write(root, "src/main/kotlin/app/Calculator.kt", KOTLIN_SOURCE);
        write(
            root,
            "src/test/kotlin/app/CalculatorSpec.kt",
            "package app\n\nimport io.kotest.core.spec.style.StringSpec\nimport io.kotest.matchers.shouldBe\n\nclass CalculatorSpec : StringSpec({\n    \"loud and large is big\" {\n        Calculator.size(20, true) shouldBe \"BIG\"\n    }\n    \"anything else is small\" {\n        Calculator.size(1, false) shouldBe \"small\"\n    }\n})\n",
        );
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("kotest-warmup");
        fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip("jvm", "Gradle cannot build this Kotest project here");
        return;
    }

    let root = temporary("kotest");
    fixture(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-kotest".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.tests, 2);

    let entries = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive");
    let records = entries
        .iter()
        .filter(|entry| entry.path.ends_with("mcdc.json"))
        .map(|entry| String::from_utf8(entry.contents.clone()).expect("utf-8"))
        .collect::<Vec<_>>();
    // The sentence its author wrote, not a method name invented for it.
    assert!(
        records
            .iter()
            .any(|record| record.contains("loud and large is big")),
        "{records:?}"
    );

    // And the Kotlin function it reached is measured at all. A Kotlin function
    // declaration hides its block behind an unnamed node, so asking the
    // grammar for a `body` field answered nothing and every Kotlin function
    // went unrecorded -- silently, because a function with no block is a real
    // thing in Kotlin and the absence read as one of those.
    let manifest = String::from_utf8(
        entries
            .into_iter()
            .find(|entry| entry.path == "manifest.json")
            .expect("manifest")
            .contents,
    )
    .expect("utf-8");
    assert!(manifest.contains("\"kind\":\"function\""), "{manifest}");
    assert!(
        records
            .iter()
            .all(|record| record.contains("kotlin:function:")),
        "both tests enter the function they exercise: {records:?}"
    );
    std::fs::remove_dir_all(root).ok();
}

/// Spock writes its tests in Groovy, which Supercov does not parse: it
/// measures the Java those specifications exercise, not the specifications
/// themselves. That makes a module with a Groovy test set look, to a
/// discovery pass that only reads .java and .kt, like a module with no tests
/// at all -- so it got no listener, recorded nothing, and the unarmed runtime
/// then threw on the first instrumented line. Supercov turned a passing suite
/// into a failing one.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_spock_specification_is_measured_though_its_tests_are_groovy() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let fixture = |root: &Path| {
        write(
            root,
            "settings.gradle",
            "plugins {\n    id 'org.gradle.toolchains.foojay-resolver-convention' version '1.0.0'\n}\nrootProject.name = 'demo'\n",
        );
        write(
            root,
            "build.gradle",
            // Groovy cannot read the newest JDKs' class files, so the build
            // asks for one it can; what is under test is Supercov.
            "plugins {\n    id 'groovy'\n    id 'java'\n}\n\nrepositories { mavenCentral() }\n\njava {\n    toolchain { languageVersion = JavaLanguageVersion.of(21) }\n}\n\ndependencies {\n    testImplementation 'org.spockframework:spock-core:2.3-groovy-4.0'\n    testImplementation 'org.apache.groovy:groovy:4.0.22'\n    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n}\n\ntest { useJUnitPlatform() }\n",
        );
        write(root, "src/main/java/app/Calculator.java", SOURCE);
        write(
            root,
            "src/test/groovy/app/CalculatorSpec.groovy",
            "package app\n\nimport spock.lang.Specification\n\nclass CalculatorSpec extends Specification {\n    def \"loud and large is big\"() {\n        expect:\n        Calculator.size(20, true) == \"BIG\"\n    }\n\n    def \"anything else is small\"() {\n        expect:\n        Calculator.size(1, false) == \"small\"\n    }\n}\n",
        );
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("spock-warmup");
        fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip("jvm", "Gradle cannot build this Spock project here");
        return;
    }

    let root = temporary("spock");
    fixture(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-spock".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    // The suite passes, which is the part that matters most: an unmeasurable
    // test set must cost coverage, never correctness.
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.tests, 2);

    let records = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive")
    .into_iter()
    .filter(|entry| entry.path.ends_with("mcdc.json"))
    .map(|entry| String::from_utf8(entry.contents).expect("utf-8"))
    .collect::<Vec<_>>();
    // Under the sentence its author wrote, as Spock reports it.
    assert!(
        records
            .iter()
            .any(|record| record.contains("CalculatorSpec#loud and large is big")),
        "{records:?}"
    );
    std::fs::remove_dir_all(root).ok();
}

/// A build may fork more than one JVM to run its tests in parallel: Gradle's
/// maxParallelForks and surefire's forkCount both do, and RxJava sets the
/// first to the number of processors. Every fork runs the listener, so a
/// single agreed path meant each overwrote the last and the run kept whichever
/// finished last — 49 of the 406 tests RxJava had actually run.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn every_forked_jvm_is_merged_rather_than_overwriting_the_last() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let fixture = |root: &Path| {
        write(root, "settings.gradle", "rootProject.name = 'demo'\n");
        write(
            root,
            "build.gradle",
            "plugins {\n    id 'java'\n}\n\nrepositories { mavenCentral() }\n\ndependencies {\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n}\n\ntest {\n    useJUnitPlatform()\n    // The whole point: more than one JVM, each writing evidence.\n    maxParallelForks = 4\n    forkEvery = 1\n}\n",
        );
        write(root, "src/main/java/app/Calculator.java", SOURCE);
        // Four classes, forkEvery = 1, so four JVMs.
        for name in ["A", "B", "C", "D"] {
            write(
                root,
                &format!("src/test/java/app/{name}Test.java"),
                &format!(
                    "package app;\n\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nclass {name}Test {{\n    @Test\n    void first() {{ assertEquals(\"BIG\", Calculator.size(20, true)); }}\n    @Test\n    void second() {{ assertEquals(\"small\", Calculator.size(1, false)); }}\n}}\n"
                ),
            );
        }
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("forks-warmup");
        fixture(&warmup);
        let built = Command::new(&gradle)
            .args(["--quiet", "--console=plain", "test"])
            .current_dir(&warmup)
            .output()
            .is_ok_and(|out| out.status.success());
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Gradle cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("forks");
    fixture(&root);
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-forks".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    assert_eq!(result.exit_code, 0);
    // Every test from every fork, not just the fork that finished last.
    assert_eq!(result.tests, 8);

    let records = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive")
    .into_iter()
    .filter(|entry| entry.path.ends_with("mcdc.json"))
    .map(|entry| String::from_utf8(entry.contents).expect("utf-8"))
    .collect::<Vec<_>>();
    for class in ["ATest", "BTest", "CTest", "DTest"] {
        assert!(
            records.iter().any(|record| record.contains(class)),
            "{class} is missing, so a fork was lost: {records:?}"
        );
    }
    std::fs::remove_dir_all(root).ok();
}

fn records_of(result: &DirectJvmRunResult) -> Vec<String> {
    supercov_engine::evidence_archive::read_archive(&result.run_directory.join("evidence.raw.gz"))
        .expect("published archive")
        .into_iter()
        .filter(|entry| entry.path.ends_with("mcdc.json"))
        .map(|entry| String::from_utf8(entry.contents).expect("utf-8"))
        .collect()
}

/// JUnit runs a suite's tests at once when the project asks it to, and two
/// tests sharing one probe array cannot both be credited with what they
/// reached. Everything else in this file runs a suite that never asked, which
/// left both halves of that choice -- recording it against the run, and
/// `--exact-attribution` running the suite in order instead -- resting on the
/// claim that they worked.
#[test]
#[ignore = "drives a real Maven build; run it with `npm run test:jvm`"]
fn a_suite_that_runs_at_once_is_credited_per_test_only_when_asked() {
    let _building = common::building();
    let Some(mvn) = common::tool("mvn") else {
        common::skip("jvm", "no Maven found");
        return;
    };
    let resolvable = common::resolvable("jvm", || {
        let warmup = temporary("maven-parallel-warmup");
        let built = maven_can_resolve(&mvn, &warmup);
        std::fs::remove_dir_all(&warmup).ok();
        built
    });
    if !resolvable {
        common::skip(
            "jvm",
            "Maven cannot resolve this project's dependencies here",
        );
        return;
    }

    let root = temporary("maven-parallel");
    fixture(&root);
    // The project's own choice, which is what makes this a measurement of the
    // suite as its author runs it.
    write(
        &root,
        "src/test/resources/junit-platform.properties",
        "junit.jupiter.execution.parallel.enabled=true\n\
         junit.jupiter.execution.parallel.mode.default=concurrent\n",
    );
    let properties = root.join("src/test/resources/junit-platform.properties");
    let before = std::fs::read_to_string(&properties).unwrap();

    let base = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![mvn.display().to_string(), "test".into()],
        run_id: "run-jvm-as-written".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };

    // As written: the suite keeps its parallelism, and what overlaps belongs
    // to the run.
    let mut diagnostics = Vec::new();
    let as_written = run_direct_jvm(&base, &mut diagnostics).unwrap_or_else(|error| {
        panic!(
            "{error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        )
    });
    let printed = String::from_utf8_lossy(&diagnostics).into_owned();
    assert_eq!(as_written.exit_code, 0, "{printed}");
    assert!(
        printed.contains("recorded against the run rather than against a test"),
        "the suite was left parallel and the run has to say so:\n{printed}"
    );
    assert!(
        printed.contains("--exact-attribution"),
        "and say what to do about it:\n{printed}"
    );
    assert!(
        !printed.contains("turned JUnit's parallel execution off"),
        "nothing was taken away from the suite as written:\n{printed}"
    );
    assert_eq!(
        std::fs::read_to_string(&properties).unwrap(),
        before,
        "the author's own properties are not rewritten"
    );
    // And the records say the same thing the diagnostic does. Saying it only
    // in prose would leave the evidence free to credit a test with whatever
    // ran beside it.
    let overlapped = records_of(&as_written);
    assert!(
        overlapped
            .iter()
            .any(|record| record.contains("\"attribution\":\"run-wide\"")),
        "what overlapped belongs to the run: {overlapped:?}"
    );
    // `a > 10 && loud` went both ways, and that is the run's too, though the
    // values of its parts are not known of tests that run together.
    let branches = report_of(&as_written).view.summary.branches;
    assert_eq!((branches.covered, branches.total), (2, 2));

    // Asked for: the workspace copy runs in order, and each test carries its
    // own coverage.
    let request = DirectJvmRunRequest {
        run_id: "run-jvm-exact".into(),
        exact_attribution: true,
        ..base
    };
    let mut diagnostics = Vec::new();
    let exact = run_direct_jvm(&request, &mut diagnostics).unwrap_or_else(|error| {
        panic!(
            "{error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        )
    });
    let printed = String::from_utf8_lossy(&diagnostics).into_owned();
    assert_eq!(exact.exit_code, 0, "{printed}");
    assert!(
        printed.contains("turned JUnit's parallel execution off"),
        "changing how the suite runs is said out loud:\n{printed}"
    );
    assert_eq!(
        std::fs::read_to_string(&properties).unwrap(),
        before,
        "and it is said about the copy: the author's file is untouched"
    );

    let records = records_of(&exact);
    for name in ["bigWhenLoudAndLarge", "smallOtherwise"] {
        let record = records
            .iter()
            .find(|record| record.contains(name))
            .unwrap_or_else(|| panic!("{name} is in the run: {records:?}"));
        assert!(
            record.contains("\"attribution\":\"exact\""),
            "running them in order is what makes them attributable:\n{record}"
        );
    }
    std::fs::remove_dir_all(root).ok();
}

const LICENSE: &str = "Licensed to the Apache Software Foundation (ASF) under one or more\n contributor license agreements.  See the NOTICE file distributed with\n this work for additional information regarding copyright ownership.\n The ASF licenses this file to You under the Apache License, Version 2.0\n (the \"License\"); you may not use this file except in compliance with\n the License.  You may obtain a copy of the License at\n\n      http://www.apache.org/licenses/LICENSE-2.0\n\n Unless required by applicable law or agreed to in writing, software\n distributed under the License is distributed on an \"AS IS\" BASIS,\n WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.\n See the License for the specific language governing permissions and\n limitations under the License.\n";

/// The shape of an Apache Commons build: JUnit 4, warnings as errors and a
/// license-header check over every file. Each would stop the copy, which
/// holds Supercov's own unlicensed listener and code no warning policy was
/// written for, so each is relaxed there and said so.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_strict_junit_4_build_is_relaxed_only_in_the_copy_and_says_how() {
    let _building = common::building();
    let Some(mvn) = common::tool("mvn") else {
        common::skip("jvm", "no Maven found");
        return;
    };
    let root = temporary("strict");
    write(
        &root,
        "pom.xml",
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!--
 {LICENSE}-->
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>example</groupId>
  <artifactId>strict</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency>
      <groupId>junit</groupId>
      <artifactId>junit</artifactId>
      <version>4.13.2</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.14.0</version>
        <configuration>
          <failOnWarning>true</failOnWarning>
          <compilerArgs>
            <arg>-Xlint:all</arg>
            <arg>-Werror</arg>
          </compilerArgs>
        </configuration>
      </plugin>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.2.5</version>
      </plugin>
      <plugin>
        <groupId>org.apache.rat</groupId>
        <artifactId>apache-rat-plugin</artifactId>
        <version>0.18</version>
        <executions>
          <execution>
            <phase>validate</phase>
            <goals><goal>check</goal></goals>
          </execution>
        </executions>
      </plugin>
    </plugins>
  </build>
</project>
"#
        ),
    );
    let header = format!("/*\n {}*/\n", LICENSE.replace("\n ", "\n * "));
    write(
        &root,
        "src/main/java/strict/Sign.java",
        &format!(
            "{header}package strict;\n\npublic final class Sign {{\n    private Sign() {{}}\n\n    public static int of(int n) {{\n        if (n > 0 && n < 1000) {{\n            return 1;\n        }}\n        return n == 0 ? 0 : -1;\n    }}\n}}\n"
        ),
    );
    write(
        &root,
        "src/test/java/strict/SignTest.java",
        &format!(
            "{header}package strict;\n\nimport static org.junit.Assert.assertEquals;\n\nimport org.junit.Test;\n\npublic class SignTest {{\n    @Test\n    public void signs() {{\n        assertEquals(1, Sign.of(5));\n        assertEquals(0, Sign.of(0));\n        assertEquals(-1, Sign.of(-5));\n        assertEquals(-1, Sign.of(5000));\n    }}\n}}\n"
        ),
    );

    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![mvn.display().to_string(), "-q".into(), "test".into()],
        run_id: "run-jvm-strict".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = run_direct_jvm(&request, &mut diagnostics);
    let said = String::from_utf8_lossy(&diagnostics).into_owned();
    let result = match result {
        Ok(result) => result,
        Err(error) if said.contains("could not be resolved") || said.contains("offline") => {
            common::skip(
                "jvm",
                &format!("Maven cannot resolve the strict build here: {error}"),
            );
            return;
        }
        Err(error) => panic!("run failed: {error}\n--- diagnostics ---\n{said}"),
    };
    assert_eq!(result.exit_code, 0, "{said}");
    assert_eq!(result.tests, 1, "{said}");
    for told in [
        "in the workspace copy only: stopped the build failing on warnings",
        "added junit-vintage-engine to the workspace copy",
        "added -Drat.skip=true",
    ] {
        assert!(said.contains(told), "{told}\n{said}");
    }
    // The author's build file is as it was.
    let pom = std::fs::read_to_string(root.join("pom.xml")).unwrap();
    assert!(pom.contains("<arg>-Werror</arg>") && !pom.contains("vintage"));
    std::fs::remove_dir_all(root).ok();
}

const KOTLIN_VALUES_SOURCE: &str = r#"package app

const val STRICT = true && false

annotation class Marked(val on: Boolean)

@Marked(STRICT || true)
object Logic {
    fun onAxis(x: Int, y: Int): Boolean = x == 0 || y == 0

    fun both(a: Boolean, b: Boolean): Boolean {
        val ok = a && b
        return ok
    }

    fun longEnough(s: String?): Boolean = s != null && s.length > 2

    fun named(s: String?): Boolean = !s.isNullOrEmpty() && s.length > 1

    fun inBand(values: List<Int>): List<Int> = values.filter { it > 0 && it < 10 }

    fun gate(s: String?): String {
        if (!s.isNullOrEmpty() && s.length > 3) {
            return "long"
        }
        return "short"
    }
}
"#;

const KOTLIN_VALUES_SUITE: &str = r#"package app

import kotlin.test.Test
import kotlin.test.assertEquals

class LogicTest {
    @Test
    fun values() {
        assertEquals(true, Logic.onAxis(0, 1))
        assertEquals(false, Logic.both(false, true))
        assertEquals(true, Logic.longEnough("abc"))
        assertEquals(true, Logic.named("ab"))
        assertEquals(listOf(5), Logic.inBand(listOf(5, -1, 20)))
        assertEquals("long", Logic.gate("abcd"))
    }
}
"#;

/// `&&` and `||` used as a value are decisions in Kotlin as in Java, except
/// where a value must stay constant (`const val`, an annotation) or where an
/// operand smart-casts the ones after it -- a null check, or a library call
/// whose contract implies one (`isNullOrEmpty`), which no longer stops a
/// condition compiling either.
#[test]
#[ignore = "drives a real Maven or Gradle build; run it with `npm run test:jvm`"]
fn a_kotlin_logical_value_is_a_decision_unless_it_smart_casts() {
    let _building = common::building();
    let Some(gradle) = common::tool("gradle") else {
        common::skip("jvm", "no Gradle found");
        return;
    };
    let root = temporary("kotlin-values");
    write(&root, "settings.gradle", "rootProject.name = 'values'\n");
    write(&root, "build.gradle", KOTLIN_BUILD_GRADLE);
    write(&root, "src/main/kotlin/app/Logic.kt", KOTLIN_VALUES_SOURCE);
    write(
        &root,
        "src/test/kotlin/app/LogicTest.kt",
        KOTLIN_VALUES_SUITE,
    );
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            gradle.display().to_string(),
            "--quiet".into(),
            "--console=plain".into(),
            "test".into(),
        ],
        run_id: "run-jvm-kotlin-values".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = run_direct_jvm(&request, &mut diagnostics);
    let said = String::from_utf8_lossy(&diagnostics).into_owned();
    let result = match result {
        Ok(result) => result,
        Err(error) if said.contains("Could not resolve") => {
            common::skip(
                "jvm",
                &format!("Gradle cannot resolve the build here: {error}"),
            );
            return;
        }
        Err(error) => panic!("run failed: {error}\n--- diagnostics ---\n{said}"),
    };
    assert_eq!(result.exit_code, 0, "{said}");
    let manifest = supercov_engine::evidence_archive::read_archive(
        &result.run_directory.join("evidence.raw.gz"),
    )
    .expect("published archive")
    .into_iter()
    .find(|entry| entry.path.ends_with("manifest.json"))
    .map(|entry| serde_json::from_slice::<serde_json::Value>(&entry.contents).unwrap())
    .expect("the run declares what it measured");
    let values = manifest["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|decision| decision["kind"] == "value")
        .map(|decision| decision["source"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        ["x == 0 || y == 0", "a && b", "it > 0 && it < 10"],
        "{manifest}"
    );
    let limited = |kind: &str| {
        manifest["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|limitation| limitation["kind"] == kind)
            .count()
    };
    assert_eq!(limited("value-narrows-a-type"), 2, "{manifest}");
    assert_eq!(limited("condition-narrows-a-type"), 1, "{manifest}");
    std::fs::remove_dir_all(root).ok();
}

/// Apache Ant's launcher, from `ANT_HOME`. Not looked up by name: `ant` on a
/// PATH is as likely another tool (Anthropic's CLI installs one).
fn apache_ant() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("ANT_HOME")?);
    let launcher = home
        .join("bin")
        .join(if cfg!(windows) { "ant.bat" } else { "ant" });
    launcher.is_file().then_some(launcher)
}

/// The local Maven repository: under the home directory, which Windows names
/// `USERPROFILE` and sets no `HOME` for.
fn maven_repository() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".m2").join("repository"))
}

/// JUnit 4 and Hamcrest from the local Maven repository, or from
/// `JUNIT4_JAR` and `HAMCREST_JAR`.
fn junit4_jars() -> Option<(PathBuf, PathBuf)> {
    let m2 = maven_repository();
    let pick = |variable: &str, relative: &str| {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .or_else(|| m2.as_ref().map(|m2| m2.join(relative)))
            .filter(|path| path.is_file())
    };
    Some((
        pick("JUNIT4_JAR", "junit/junit/4.13.2/junit-4.13.2.jar")?,
        pick(
            "HAMCREST_JAR",
            "org/hamcrest/hamcrest-core/1.3/hamcrest-core-1.3.jar",
        )?,
    ))
}

/// The shape of Ametys's builds: a thin `build.xml` importing a harness from
/// beside the project, whose `<junit>` sits inside another task and forks a
/// JVM per test class.
fn ant_fixture(top: &Path) -> PathBuf {
    write(
        top,
        "tools/common.xml",
        r#"<project name="harness">
    <import file="../shared.xml"/>
    <property name="classes" location="out/classes"/>
    <property name="tests-dir" location="test"/>
    <target name="compile">
        <mkdir dir="${classes}"/>
        <javac srcdir="main/app/src" destdir="${classes}" includeantruntime="false"/>
    </target>
    <target name="test" depends="compile">
        <mkdir dir="out/test-classes"/>
        <path id="test.classpath">
            <pathelement location="${junit.jar}"/>
            <pathelement location="${hamcrest.jar}"/>
        </path>
        <javac srcdir="${tests-dir}/src" destdir="out/test-classes" includeantruntime="false">
            <classpath><path refid="test.classpath"/><pathelement location="${classes}"/></classpath>
        </javac>
        <sequential>
            <junit fork="true" printsummary="yes" haltonfailure="no" failureproperty="failed">
                <classpath>
                    <path refid="test.classpath"/>
                    <pathelement location="${classes}"/>
                    <pathelement location="out/test-classes"/>
                </classpath>
                <formatter type="plain" usefile="false"/>
                <batchtest><fileset dir="${tests-dir}/src" includes="**/*Test.java"/></batchtest>
            </junit>
        </sequential>
        <fail if="failed" message="tests failed"/>
    </target>
</project>
"#,
    );
    // Beside the harness, as Ametys has them: a file the harness imports,
    // and a wrapper's own build file no import reaches. Each holds a task in
    // a target this build does not run.
    let unrun = |name: &str| {
        format!(
            r#"<project name="{name}"><target name="{name}-only"><junit><batchtest><fileset dir="test/src"/></batchtest></junit></target></project>
"#
        )
    };
    write(top, "shared.xml", &unrun("shared"));
    write(top, "single-test.xml", &unrun("single"));
    let project = top.join("plugins/app");
    write(
        &project,
        "build.xml",
        r#"<project name="app" default="test">
    <property name="common" location="../../tools/common.xml"/>
    <import file="${common}"/>
</project>
"#,
    );
    write(
        &project,
        "main/app/src/app/Calc.java",
        "package app;\n\npublic class Calc {\n  public static int clamp(int value, int high) {\n    if (value > high) {\n      return high;\n    }\n    return value;\n  }\n\n  public static String sign(Object value) {\n    if (value instanceof Integer number && number < 0) {\n      return \"negative\";\n    }\n    else if (value instanceof Integer number) {\n      return \"positive\";\n    }\n    return \"none\";\n  }\n}\n",
    );
    write(
        &project,
        "test/src/app/AllCalcTest.java",
        "package app;\n\nimport org.junit.runner.RunWith;\nimport org.junit.runners.Suite;\n\n@RunWith(Suite.class)\n@Suite.SuiteClasses(CalcTest.class)\npublic class AllCalcTest {}\n",
    );
    write(
        &project,
        "test/src/app/CalcTest.java",
        "package app;\n\nimport static org.junit.Assert.assertEquals;\n\nimport org.junit.BeforeClass;\nimport org.junit.Ignore;\nimport org.junit.Test;\n\npublic class CalcTest {\n  @BeforeClass\n  public static void warm() {\n    Calc.sign(null);\n  }\n\n  @Test\n  public void clampsHighValues() {\n    assertEquals(3, Calc.clamp(5, 3));\n  }\n\n  @Test\n  public void namesASign() {\n    assertEquals(\"negative\", Calc.sign(-1));\n  }\n\n  @Ignore\n  @Test\n  public void notYet() {}\n}\n",
    );
    project
}

#[test]
#[ignore = "runs a real Ant build; npm run test:jvm passes --include-ignored"]
fn an_ant_build_with_its_harness_beside_the_project_is_measured_per_test() {
    let _building = common::building();
    let Some(ant) = apache_ant() else {
        common::skip("jvm", "no Apache Ant in ANT_HOME");
        return;
    };
    let Some((junit, hamcrest)) = junit4_jars() else {
        common::skip("jvm", "no JUnit 4 and Hamcrest jars");
        return;
    };
    let top = temporary("ant-harness");
    let root = ant_fixture(&top);
    let harness = std::fs::read_to_string(top.join("tools/common.xml")).unwrap();
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            ant.display().to_string(),
            format!("-Djunit.jar={}", junit.display()),
            format!("-Dhamcrest.jar={}", hamcrest.display()),
            "test".into(),
        ],
        run_id: "run-jvm-ant-harness".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    let diagnostics = String::from_utf8_lossy(&diagnostics);
    assert_eq!(result.exit_code, 0, "{diagnostics}");
    assert_eq!(result.build, JvmBuild::Ant, "{diagnostics}");
    // Two run and one ignored, each again from a suite that the batch runs
    // too (as Ametys's AllTrashTestCase does), under a name within the suite.
    assert_eq!(result.tests, 6, "{diagnostics}");
    assert_eq!(
        std::fs::read_to_string(top.join("tools/common.xml")).unwrap(),
        harness,
        "the harness outside the project is changed only in the copy"
    );
    let executions: serde_json::Value = recorded_executions(&result);
    let tests = executions["tests"].as_array().unwrap();
    let named = |name: &str| {
        tests
            .iter()
            .find(|test| test["test"]["name"] == name)
            .unwrap_or_else(|| panic!("{name}: {executions}"))
    };
    assert_eq!(
        named("app.CalcTest#clampsHighValues")["test"]["file"],
        "test/src/app/CalcTest.java",
        "{executions}"
    );
    // Each test has its own lines, and the ignored one none.
    assert_eq!(
        named("app.CalcTest#clampsHighValues")["files"]["main/app/src/app/Calc.java"],
        serde_json::json!([2]),
        "{executions}"
    );
    assert_eq!(
        named("app.CalcTest#namesASign")["files"]["main/app/src/app/Calc.java"],
        serde_json::json!([3]),
        "{executions}"
    );
    assert_eq!(
        named("app.CalcTest#notYet")["passed"],
        false,
        "{executions}"
    );
    assert_eq!(
        named("app.CalcTest#notYet")["files"],
        serde_json::json!({}),
        "{executions}"
    );
    let from_suite = named("app.AllCalcTest#app.CalcTest#clampsHighValues");
    assert_eq!(
        from_suite["test"]["file"], "test/src/app/AllCalcTest.java",
        "{executions}"
    );
    assert_eq!(
        from_suite["files"]["main/app/src/app/Calc.java"],
        serde_json::json!([2]),
        "{executions}"
    );
    // The `@BeforeClass` runs outside every test: its class's own work,
    // credited to the file of the suite that ran it.
    let records = records_of(&result);
    for (suite, file) in [
        ("app.CalcTest", "test/src/app/CalcTest.java"),
        ("app.AllCalcTest", "test/src/app/AllCalcTest.java"),
    ] {
        assert!(
            records
                .iter()
                .any(|record| record.contains(&format!("{suite}#<class setup>"))
                    && record.contains("\"role\":\"setup\"")
                    && record.contains(&format!("\"testFile\":\"{file}\""))),
            "{suite}: {records:?}"
        );
    }
    std::fs::remove_dir_all(top).ok();
}

/// JUnit 5 on the platform, from the local Maven repository: what
/// `<junitlauncher>` needs on its classpath.
fn jupiter_jars() -> Option<Vec<PathBuf>> {
    let m2 = maven_repository()?;
    [
        "org/junit/jupiter/junit-jupiter-api/5.10.2/junit-jupiter-api-5.10.2.jar",
        "org/junit/jupiter/junit-jupiter-engine/5.10.2/junit-jupiter-engine-5.10.2.jar",
        "org/junit/platform/junit-platform-commons/1.10.2/junit-platform-commons-1.10.2.jar",
        "org/junit/platform/junit-platform-engine/1.10.2/junit-platform-engine-1.10.2.jar",
        "org/junit/platform/junit-platform-launcher/1.10.2/junit-platform-launcher-1.10.2.jar",
        "org/opentest4j/opentest4j/1.3.0/opentest4j-1.3.0.jar",
        "org/apiguardian/apiguardian-api/1.1.2/apiguardian-api-1.1.2.jar",
    ]
    .iter()
    .map(|relative| Some(m2.join(relative)).filter(|path| path.is_file()))
    .collect()
}

#[test]
#[ignore = "runs a real Ant build; npm run test:jvm passes --include-ignored"]
fn an_ant_build_on_the_junit_platform_is_measured_through_the_platform_listener() {
    let _building = common::building();
    let Some(ant) = apache_ant() else {
        common::skip("jvm", "no Apache Ant in ANT_HOME");
        return;
    };
    let Some(jars) = jupiter_jars() else {
        common::skip("jvm", "no JUnit 5.10.2 jars in ~/.m2");
        return;
    };
    let root = temporary("ant-launcher");
    let classpath = jars
        .iter()
        .map(|jar| format!("<pathelement location=\"{}\"/>", jar.display()))
        .collect::<String>();
    write(
        &root,
        "build.xml",
        &format!(
            r#"<project name="app" default="test">
    <path id="platform">{classpath}</path>
    <target name="test">
        <mkdir dir="out/classes"/>
        <mkdir dir="out/test-classes"/>
        <javac srcdir="src/main" destdir="out/classes" includeantruntime="false"/>
        <javac srcdir="src/test" destdir="out/test-classes" includeantruntime="false">
            <classpath><path refid="platform"/><pathelement location="out/classes"/></classpath>
        </javac>
        <junitlauncher haltOnFailure="true" printSummary="true">
            <classpath>
                <path refid="platform"/>
                <pathelement location="out/classes"/>
                <pathelement location="out/test-classes"/>
            </classpath>
            <testclasses><fileset dir="out/test-classes" includes="**/*Test.class"/><fork/></testclasses>
        </junitlauncher>
    </target>
</project>
"#
        ),
    );
    write(
        &root,
        "src/main/app/Calc.java",
        "package app;\n\npublic class Calc {\n  public static int clamp(int value, int high) {\n    if (value > high) {\n      return high;\n    }\n    return value;\n  }\n}\n",
    );
    write(
        &root,
        "src/test/app/CalcTest.java",
        "package app;\n\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nimport org.junit.jupiter.api.Test;\n\nclass CalcTest {\n  @Test\n  void clampsHighValues() {\n    assertEquals(3, Calc.clamp(5, 3));\n  }\n\n  @Test\n  void keepsLowValues() {\n    assertEquals(1, Calc.clamp(1, 3));\n  }\n}\n",
    );
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![ant.display().to_string(), "test".into()],
        run_id: "run-jvm-ant-launcher".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    let diagnostics = String::from_utf8_lossy(&diagnostics);
    assert_eq!(result.exit_code, 0, "{diagnostics}");
    assert_eq!(result.build, JvmBuild::Ant, "{diagnostics}");
    assert_eq!(result.tests, 2, "{diagnostics}");
    let executions: serde_json::Value = recorded_executions(&result);
    let tests = executions["tests"].as_array().unwrap();
    assert!(
        tests.iter().all(|test| test["attribution"] == "exact"
            && test["files"]["src/main/app/Calc.java"]
                .as_array()
                .is_some_and(|lines| !lines.is_empty())),
        "{executions}"
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
#[ignore = "runs a real Ant build; npm run test:jvm passes --include-ignored"]
fn a_jvm_ant_stops_for_its_timeout_still_leaves_what_it_recorded() {
    let _building = common::building();
    let Some(ant) = apache_ant() else {
        common::skip("jvm", "no Apache Ant in ANT_HOME");
        return;
    };
    let Some((junit, hamcrest)) = junit4_jars() else {
        common::skip("jvm", "no JUnit 4 and Hamcrest jars");
        return;
    };
    let root = temporary("ant-timeout");
    write(
        &root,
        "build.xml",
        r#"<project name="app" default="test">
    <target name="test">
        <mkdir dir="out/classes"/>
        <mkdir dir="out/test-classes"/>
        <path id="test.classpath"><pathelement location="${junit.jar}"/><pathelement location="${hamcrest.jar}"/></path>
        <javac srcdir="src" destdir="out/classes" includeantruntime="false"/>
        <javac srcdir="test" destdir="out/test-classes" includeantruntime="false">
            <classpath><path refid="test.classpath"/><pathelement location="out/classes"/></classpath>
        </javac>
        <junit fork="true" timeout="3000" printsummary="yes" haltonfailure="no">
            <classpath><path refid="test.classpath"/><pathelement location="out/classes"/><pathelement location="out/test-classes"/></classpath>
            <batchtest><fileset dir="test" includes="**/*Test.java"/></batchtest>
        </junit>
    </target>
</project>
"#,
    );
    write(
        &root,
        "src/app/Calc.java",
        "package app;\n\npublic class Calc {\n  public static int clamp(int value, int high) {\n    if (value > high) {\n      return high;\n    }\n    return value;\n  }\n}\n",
    );
    // JUnit 4 runs methods in a fixed order by name hash; FixMethodOrder pins it.
    write(
        &root,
        "test/app/SlowTest.java",
        "package app;\n\nimport static org.junit.Assert.assertEquals;\n\nimport org.junit.FixMethodOrder;\nimport org.junit.Test;\nimport org.junit.runners.MethodSorters;\n\n@FixMethodOrder(MethodSorters.NAME_ASCENDING)\npublic class SlowTest {\n  @Test\n  public void a_clamps() {\n    assertEquals(3, Calc.clamp(5, 3));\n  }\n\n  @Test\n  public void b_hangs() throws Exception {\n    Thread.sleep(60_000);\n  }\n}\n",
    );
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![
            ant.display().to_string(),
            format!("-Djunit.jar={}", junit.display()),
            format!("-Dhamcrest.jar={}", hamcrest.display()),
            "test".into(),
        ],
        run_id: "run-jvm-ant-timeout".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    let diagnostics = String::from_utf8_lossy(&diagnostics);
    let executions: serde_json::Value = recorded_executions(&result);
    let tests = executions["tests"].as_array().unwrap();
    let clamps = tests
        .iter()
        .find(|test| test["test"]["name"] == "app.SlowTest#a_clamps")
        .unwrap_or_else(|| {
            panic!("the test before the timeout is recorded: {executions}\n{diagnostics}")
        });
    assert_eq!(clamps["passed"], true, "{executions}");
    assert!(
        clamps["files"]["src/app/Calc.java"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "{executions}"
    );
    // The test the timeout stopped is recorded once, by the JVM that ran it,
    // as not passing; Ant's own report of it from its JVM records nothing.
    let hangs = tests
        .iter()
        .filter(|test| test["test"]["name"] == "app.SlowTest#b_hangs")
        .collect::<Vec<_>>();
    assert_eq!(hangs.len(), 1, "{executions}");
    assert_eq!(hangs[0]["passed"], false, "{executions}");
    std::fs::remove_dir_all(root).ok();
}

/// TestNG and what it needs to run, from the local Maven repository: 6.14.3,
/// the last line that ships its Ant task in the jar itself.
fn testng_jars() -> Option<Vec<PathBuf>> {
    let m2 = maven_repository()?;
    [
        "org/testng/testng/6.14.3/testng-6.14.3.jar",
        "com/beust/jcommander/1.72/jcommander-1.72.jar",
    ]
    .iter()
    .map(|relative| Some(m2.join(relative)).filter(|path| path.is_file()))
    .collect()
}

#[test]
#[ignore = "runs a real Ant build; npm run test:jvm passes --include-ignored"]
fn an_ant_build_running_testng_is_measured_through_the_testng_listener() {
    let _building = common::building();
    let Some(ant) = apache_ant() else {
        common::skip("jvm", "no Apache Ant in ANT_HOME");
        return;
    };
    let Some(jars) = testng_jars() else {
        common::skip("jvm", "no TestNG 6.14.3 and JCommander 1.72 jars in ~/.m2");
        return;
    };
    let root = temporary("ant-testng");
    let classpath = jars
        .iter()
        .map(|jar| format!("<pathelement location=\"{}\"/>", jar.display()))
        .collect::<String>();
    write(
        &root,
        "build.xml",
        &format!(
            r#"<project name="app" default="test">
    <path id="testng.path">{classpath}</path>
    <taskdef resource="testngtasks" classpathref="testng.path"/>
    <path id="test.path"><path refid="testng.path"/><pathelement location="out/classes"/><pathelement location="out/test-classes"/></path>
    <target name="test">
        <mkdir dir="out/classes"/>
        <mkdir dir="out/test-classes"/>
        <javac srcdir="src" destdir="out/classes" includeantruntime="false"/>
        <javac srcdir="test" destdir="out/test-classes" includeantruntime="false" classpathref="test.path"/>
        <testng classpathref="test.path" outputdir="out/testng" haltonfailure="true">
            <classfileset dir="out/test-classes" includes="**/*Test.class"/>
        </testng>
    </target>
</project>
"#
        ),
    );
    write(
        &root,
        "src/app/Calc.java",
        "package app;\n\npublic class Calc {\n  public static int clamp(int value, int high) {\n    if (value > high) {\n      return high;\n    }\n    return value;\n  }\n}\n",
    );
    write(
        &root,
        "test/app/CalcTest.java",
        "package app;\n\nimport static org.testng.Assert.assertEquals;\n\nimport org.testng.annotations.Test;\n\npublic class CalcTest {\n  @Test\n  public void clampsHighValues() {\n    assertEquals(Calc.clamp(5, 3), 3);\n  }\n\n  @Test\n  public void keepsLowValues() {\n    assertEquals(Calc.clamp(1, 3), 1);\n  }\n}\n",
    );
    let request = DirectJvmRunRequest {
        root: root.clone(),
        command: vec![ant.display().to_string(), "test".into()],
        run_id: "run-jvm-ant-testng".into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        exact_attribution: false,
    };
    let mut diagnostics = Vec::new();
    let result = match run_direct_jvm(&request, &mut diagnostics) {
        Ok(result) => result,
        Err(error) => panic!(
            "run failed: {error}\n--- diagnostics ---\n{}",
            String::from_utf8_lossy(&diagnostics)
        ),
    };
    let diagnostics = String::from_utf8_lossy(&diagnostics);
    assert_eq!(result.exit_code, 0, "{diagnostics}");
    assert_eq!(result.tests, 2, "{diagnostics}");
    let executions: serde_json::Value = recorded_executions(&result);
    let tests = executions["tests"].as_array().unwrap();
    assert!(
        tests
            .iter()
            .all(|test| test["test"]["file"] == "test/app/CalcTest.java"
                && test["files"]["src/app/Calc.java"]
                    .as_array()
                    .is_some_and(|lines| !lines.is_empty())),
        "{executions}"
    );
    std::fs::remove_dir_all(root).ok();
}
