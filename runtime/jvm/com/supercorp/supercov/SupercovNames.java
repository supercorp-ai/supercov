package com.supercorp.supercov;

import org.junit.platform.engine.support.descriptor.ClassSource;
import org.junit.platform.engine.support.descriptor.MethodSource;
import org.junit.platform.launcher.TestIdentifier;
import org.junit.platform.launcher.TestPlan;

/**
 * What a test of the JUnit Platform is called: the listener records it by this
 * name, and a strong pass finds it again by the same one.
 */
final class SupercovNames {
  private SupercovNames() {}

  /**
   * The name the framework itself chose, qualified by whatever contains it.
   *
   * <p>A Kotest test is named by its string and a JUnit one by its method, and
   * both read the way their author wrote them. Inventing a scheme here would
   * disagree with every other tool the project uses, and a reader matching a
   * coverage report against a test report should not have to translate.
   */
  static String name(TestPlan plan, TestIdentifier identifier) {
    StringBuilder qualified = new StringBuilder(invocation(plan, identifier));
    TestIdentifier current = identifier;
    while (plan != null) {
      TestIdentifier parent = plan.getParent(current).orElse(null);
      // The engine itself is not a useful part of a test's name.
      if (parent == null || !plan.getParent(parent).isPresent()) {
        break;
      }
      qualified.insert(0, containerName(plan, parent) + "#");
      current = parent;
    }
    return Supercov.printable(qualified.toString());
  }

  /**
   * A display name, with its method behind it where another method of the
   * class has the same one: two tests whose {@code @DisplayName} was copied
   * are two tests, and detekt has them.
   */
  private static String label(TestPlan plan, TestIdentifier identifier) {
    String display = identifier.getDisplayName();
    TestIdentifier parent = plan == null ? null : plan.getParent(identifier).orElse(null);
    if (parent == null || method(identifier) == null) {
      return display;
    }
    for (TestIdentifier sibling : plan.getChildren(parent)) {
      if (display.equals(sibling.getDisplayName())
          && !identifier.getUniqueId().equals(sibling.getUniqueId())) {
        return display + " (" + method(identifier) + ")";
      }
    }
    return display;
  }

  /** The method a test or a template is, with its parameters' types. */
  private static String method(TestIdentifier identifier) {
    return identifier
        .getSource()
        .filter(source -> source instanceof MethodSource)
        .map(source -> (MethodSource) source)
        .map(
            source ->
                source.getMethodName()
                    + "("
                    + (source.getMethodParameterTypes() == null
                        ? ""
                        : source.getMethodParameterTypes())
                    + ")")
        .orElse(null);
  }

  /**
   * A display name that tells one invocation from another.
   *
   * <p>A parameterized or dynamic test is one method run many times, and its
   * author may name every run the same ({@code @ParameterizedTest(name =
   * "testing: {0}")} over arguments that print alike). Those are different
   * tests with different outcomes and different coverage, so each keeps the
   * index the platform gave it -- {@code [3]}, as JUnit's own default names
   * read -- which is stable from run to run, unlike a counter of repeats.
   */
  static String invocation(TestPlan plan, TestIdentifier identifier) {
    String display = identifier.getDisplayName();
    String id = identifier.getUniqueId();
    int segment = id.lastIndexOf("/[");
    if (segment < 0) {
      return label(plan, identifier);
    }
    String last = id.substring(segment + 2, id.length() - (id.endsWith("]") ? 1 : 0));
    int colon = last.indexOf(":#");
    if (colon < 0) {
      return label(plan, identifier);
    }
    String index = "[" + last.substring(colon + 2) + "]";
    return display.startsWith(index) ? display : index + " " + display;
  }

  /**
   * What to call a container: its class's fully qualified name where the
   * platform reports one, and its display name otherwise.
   *
   * <p>A display name is the simple class name, and two classes with the same
   * simple name in different packages are different tests — gson has several.
   * Naming them the same makes two tests one, which the reader refuses
   * outright rather than silently merge. Anything without a class source, such
   * as a Kotest or Spock nesting level, keeps the wording its author chose.
   */
  static String containerName(TestPlan plan, TestIdentifier identifier) {
    return identifier
        .getSource()
        .filter(source -> source instanceof ClassSource)
        .map(source -> ((ClassSource) source).getClassName())
        .orElseGet(() -> label(plan, identifier));
  }
}
