package com.supercorp.supercov;

import org.junit.platform.engine.TestExecutionResult;
import org.junit.platform.engine.support.descriptor.ClassSource;
import org.junit.platform.launcher.TestExecutionListener;
import org.junit.platform.launcher.TestIdentifier;
import org.junit.platform.launcher.TestPlan;

/**
 * Binds JVM tests to their evidence through the JUnit Platform rather than by
 * rewriting test source.
 *
 * <p>This is the better half of the problem. Annotations only find tests that
 * are declared as annotated methods, which leaves out every DSL framework —
 * Kotest writes {@code test("name") { }} inside a constructor block, Spock
 * writes {@code def "name"()} in Groovy. The platform sees all of them,
 * because every one of those frameworks is a platform engine, and it sees them
 * with the names the framework itself chose.
 *
 * <p>It also costs the project's test sources nothing. Supercov rewrites
 * product source because it must; rewriting tests as well would put edits in
 * files people read constantly for no measurement it could not get here.
 *
 * <p>Registered by putting its name in
 * {@code META-INF/services/org.junit.platform.launcher.TestExecutionListener}.
 * Supercov writes that file into the instrumented workspace.
 */
public final class SupercovListener implements TestExecutionListener {

  /**
   * The generated configuration class Supercov writes beside the instrumented
   * sources. Looked up reflectively so this listener compiles and ships
   * without it, and so a project that somehow runs it unconfigured degrades to
   * recording nothing rather than failing the suite.
   */
  private static final String CONFIG = "com.supercorp.supercov.SupercovConfig";

  /** The runner this listener speaks for, as the frontend declares it. */
  private static final String RUNNER = "junit-platform";

  private String evidenceDirectory = "supercov-evidence";
  private TestPlan plan;

  @Override
  public void testPlanExecutionStarted(TestPlan plan) {
    this.plan = plan;
    try {
      Class<?> config = Class.forName(CONFIG);
      int[] widths = (int[]) config.getField("WIDTHS").get(null);
      evidenceDirectory = (String) config.getField("EVIDENCE").get(null);
      Supercov.arm(widths);
    } catch (ReflectiveOperationException | ClassCastException e) {
      // Nothing to measure against. Recording nothing is the honest outcome;
      // failing the user's suite over Supercov's own configuration is not.
      Supercov.arm(new int[0]);
    }
  }

  @Override
  public void executionStarted(TestIdentifier identifier) {
    if (identifier.isTest()) {
      Supercov.enterTest(SupercovNames.name(plan, identifier), RUNNER, tags(identifier));
    } else if (testClass(identifier) != null) {
      Supercov.enterSetup(testClass(identifier), RUNNER);
    }
  }

  /**
   * The class a container runs, where it is one: its `@BeforeAll` and
   * `@AfterAll`, its parameter sources and its static initializer run in it,
   * outside every test (a Kotest spec's body too).
   */
  private static String testClass(TestIdentifier identifier) {
    if (!identifier.isContainer()) {
      return null;
    }
    return identifier
        .getSource()
        .filter(source -> source instanceof ClassSource)
        .map(source -> ((ClassSource) source).getClassName())
        .orElse(null);
  }

  /** The test's `@Tag`s, its class's among them, as `--include-tags` reads them. */
  private static String[] tags(TestIdentifier identifier) {
    return identifier.getTags().stream().map(tag -> tag.getName()).distinct().toArray(String[]::new);
  }

  @Override
  public void executionFinished(TestIdentifier identifier, TestExecutionResult result) {
    if (identifier.isTest()) {
      Supercov.exitTest(status(result));
    } else if (testClass(identifier) != null) {
      Supercov.exitSetup(status(result));
    }
  }

  /**
   * JUnit announces a disabled class once. Its discovered tests are still in
   * the plan, including nested tests. Filters have already removed any tests
   * that were never selected.
   */
  @Override
  public void executionSkipped(TestIdentifier identifier, String reason) {
    recordSkipped(identifier);
    if (identifier.isContainer() && plan != null) {
      plan.getDescendants(identifier).forEach(this::recordSkipped);
    }
  }

  private void recordSkipped(TestIdentifier identifier) {
    if (identifier.isTest()) {
      Supercov.skipTest(SupercovNames.name(plan, identifier), RUNNER, tags(identifier));
    }
  }

  /**
   * How the test ended, in the vocabulary the evidence uses.
   *
   * <p>Aborted is a skip rather than a failure: an assumption that did not
   * hold means the test declined to run, and counting its coverage as proven
   * would credit a test that never made its assertions.
   */
  private static String status(TestExecutionResult result) {
    switch (result.getStatus()) {
      case FAILED:
        return "failed";
      case ABORTED:
        return "skipped";
      default:
        return "passed";
    }
  }

  @Override
  public void testPlanExecutionFinished(TestPlan plan) {
    try {
      Supercov.writeInto(evidenceDirectory);
    } catch (Exception e) {
      // The measurement is lost either way; failing the suite as well helps
      // nobody, so this says what happened and lets the tests stand.
      System.err.println("supercov: could not write coverage evidence: " + e);
    }
  }
}
