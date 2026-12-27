package com.supercorp.supercov;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * The strong pass inside the build's own test JVM, as PIT's minion runs it:
 * the build compiles the strong copy once and starts its test JVM, and this
 * runs each mutant of the plan against its candidate tests in that JVM,
 * switching mutants between test executions. A framework's driver
 * ({@code SupercovStrong} for the JUnit Platform, {@code SupercovStrongTestNG})
 * starts it and gives it an {@link Executor} that runs one test.
 *
 * <p>A test that passes with the mutant says nothing about it, whatever it
 * does without one, so a test is first run without a mutant (its baseline)
 * when one fails it: a test that fails then too is no candidate, and one that
 * passes fails with the mutant again before it kills it. A kill is confirmed
 * by running the killing test again without the mutant: a JVM whose state a
 * mutant changed for good (a static cache filled with a mutated value) fails
 * it too, and the pass stops so that the engine starts a fresh JVM for the
 * rest. As that JVM cannot tell which of the two it was, the test has its
 * baseline first from there on, and every test once three have failed so. A test past its time limit leaves a thread that will not stop: the
 * verdict is written and this JVM takes no more mutants.
 *
 * <p>The plan is {@code SUPERCOV_STRONG_JVM_PLAN}, written by the engine:
 * {@code T} lines name tests ({@code T, index, class, name, measured ms}),
 * {@code M} lines mutants ({@code M, row, id, file slot, index, modules,
 * candidates}). Verdicts are appended to {@code SUPERCOV_STRONG_RESULTS} as
 * JSON lines, one write per line. Several JVMs share a pass through
 * {@code SUPERCOV_STRONG_CLAIMS}: each mutant goes to the first that claims
 * it.
 */
public final class SupercovStrongPass {

  static final String PLAN = "SUPERCOV_STRONG_JVM_PLAN";
  static final String RESULTS = "SUPERCOV_STRONG_RESULTS";
  static final String CLAIMS = "SUPERCOV_STRONG_CLAIMS";
  /**
   * Where the JVMs of a pass share their baselines, one line a test:
   * {@code index, passed, ms, unrepeatable, runs}. A test's baseline is run
   * once for the whole pass, every round included, not once in each JVM: each
   * JVM runs a test in a fresh class loader and a working directory of its
   * own, so another JVM's baseline is what its own would be, and a kill is
   * still confirmed in the JVM that saw it.
   */
  static final String BASELINES = "SUPERCOV_STRONG_BASELINES";
  /** Set in a JVM a driver started to share the pass. */
  static final String MINION = "supercov.strong.minion";
  /** The file such a JVM says its end in. */
  private static final String END = "supercov.strong.end";

  /** Runs one test of a framework. */
  public interface Executor {
    /** Whether the test can run in this JVM: its class is this module's. */
    boolean resolve(Test test);

    /** Runs the test, recording how it ended in {@code outcome}. */
    void execute(Test test, Outcome outcome) throws Throwable;

    /**
     * What the test is run by: two tests of one unit are the same run (each
     * invocation of a TestNG data provider). Null where each is its own.
     */
    default Object unit(Test test) {
      return null;
    }

    /** Whether the test may be run with others in one execution. */
    default boolean groups(Test test) {
      return false;
    }

    /** Runs the tests in one execution, saying of each how it ended. */
    default void executeTogether(List<Test> tests, Group group) throws Throwable {
      throw new UnsupportedOperationException();
    }
  }

  /**
   * Tests run with a mutant in one execution of the framework: starting one
   * costs more than most tests do. Only a test that passed is taken from it.
   * Every other runs again alone, and that run is what counts.
   */
  public static final class Group {
    private final java.util.Set<Test> passed = java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
    private final java.util.Set<Test> others = java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
    private final Switches switches;
    private boolean spoiled;
    private boolean expired;
    private List<Test> running = new ArrayList<>();
    private long runningSince = System.nanoTime();

    Group(Switches switches) {
      this.switches = switches;
    }

    public synchronized void started(List<Test> tests) {
      if (tests != running) {
        running = tests;
        runningSince = System.nanoTime();
      }
    }

    public synchronized void passed(List<Test> tests) {
      if (!expired) {
        passed.addAll(tests);
      }
    }

    /**
     * They failed, or did not run to their end. The first such test is
     * likely the one that kills the mutant, once it has run alone: the
     * mutant's next evaluation ends each test after it.
     */
    public synchronized void notPassed(List<Test> tests) {
      others.addAll(tests);
      if (!expired) {
        expired = true;
        switches.expire();
      }
    }

    /** Something around the tests failed: none of them has an outcome. */
    public synchronized void spoil() {
      spoiled = true;
    }

    /** The time is up: the tests running now, and those after, did not pass. */
    synchronized void expire() {
      expired = true;
      others.addAll(running);
    }

    synchronized boolean hasPassed(Test test) {
      return !spoiled && passed.contains(test) && !others.contains(test);
    }

    /** The test running now, where one is, and since when. */
    synchronized Test current() {
      return running.isEmpty() ? null : running.get(0);
    }

    synchronized long currentMillis() {
      return (System.nanoTime() - runningSince) / 1_000_000L;
    }
  }

  public static final class Test {
    final int index;
    public final String className;
    public final String name;
    /** How long the measured run took for it, where it said; 0 where not. */
    final long measuredMillis;
    /** The module whose JVM runs it. */
    final String module;
    /** What the executor found for it (a unique id, a method). */
    public Object handle;
    /** Whether the executor found it, once asked: its class is loaded for that. */
    Boolean found;
    Boolean baseline;
    long baselineMillis;
    /** Whether it failed when run a second time with no mutant. */
    boolean unrepeatable;
    /** Whether the baseline is one run, after a mutant's failed. */
    boolean once;

    Test(int index, String className, String name, long measuredMillis, String module) {
      this.index = index;
      this.className = className;
      this.name = name;
      this.measuredMillis = measuredMillis;
      this.module = module;
    }

    /** How long it takes, as far as anything has said. */
    private long millis() {
      return Math.max(measuredMillis, baselineMillis);
    }

    /**
     * Past it a mutant is a timeout: three times what the test takes, and
     * 5 s. PIT's is 1.25 times, and 4 s.
     */
    long limitMillis() {
      return millis() * 3 + 5_000L;
    }

    /** Past it the test is likely not to end: another JVM takes this one's place. */
    long expectedMillis() {
      return millis() * 3 / 2 + 1_000L;
    }
  }

  static final class Mutant {
    final int row;
    final String id;
    final int file;
    final int index;
    final List<String> modules;
    final List<Integer> candidates;

    Mutant(int row, String id, int file, int index, List<String> modules, List<Integer> candidates) {
      this.row = row;
      this.id = id;
      this.file = file;
      this.index = index;
      this.modules = modules;
      this.candidates = candidates;
    }
  }

  /** How one execution of one test ended. */
  public static final class Outcome {
    public boolean failed;
    boolean timedOut;
    public boolean mutantTimeout;
    /** The limit the run was ended at, in milliseconds; 0 where none was. */
    long endedAt;
    boolean heapExhausted;
    public String reason;

    /** Records a failure, keeping the first one's reason. */
    public void fail(Throwable error) {
      failed = true;
      // JUnit and build tools may wrap either limit. Check the type, since
      // an assertion's text alone can also say "Java heap space".
      for (Throwable cause = error; cause != null; cause = cause.getCause()) {
        if (cause.getClass().getName().equals("com.supercorp.supercov.Supercov$MutantTimeoutError")) {
          mutantTimeout = true;
        }
        if (cause instanceof OutOfMemoryError
            && (String.valueOf(cause.getMessage()).startsWith("Java heap space")
                || "GC overhead limit exceeded".equals(cause.getMessage()))) {
          heapExhausted = true;
        }
        if (cause.getCause() == cause) {
          break;
        }
      }
      if (reason == null && error != null) {
        String message = String.valueOf(error);
        reason = message.length() > 300 ? message.substring(0, 300) : message;
      }
    }
  }

  private final Map<Integer, Test> tests = new HashMap<>();
  private final List<Mutant> mutants = new ArrayList<>();
  private final String results;
  private final File claims;
  private final File baselines;
  /** The mutants this module already has a verdict for, from earlier JVMs. */
  private final java.util.Set<String> decided;
  private final String module;
  private final Executor executor;
  /** Where this JVM's time went, written as the pass's summary line. */
  private final Profile profile = new Profile();

  SupercovStrongPass(Executor executor, String module) throws IOException {
    this.executor = executor;
    this.module = module;
    this.results = System.getenv(RESULTS);
    String claimed = System.getenv(CLAIMS);
    this.claims = claimed == null ? null : new File(claimed);
    String shared = System.getenv(BASELINES);
    this.baselines = shared == null ? null : new File(shared);
    this.decided = decided(results, module);
    try (BufferedReader reader =
        new BufferedReader(
            new InputStreamReader(new FileInputStream(System.getenv(PLAN)), StandardCharsets.UTF_8))) {
      String line;
      while ((line = reader.readLine()) != null) {
        String[] parts = line.split("\t", -1);
        if (parts[0].equals("T") && parts.length >= 5) {
          int index = Integer.parseInt(parts[1]);
          tests.put(
              index,
              new Test(
                  index,
                  unescape(parts[2]),
                  unescape(parts[3]),
                  Long.parseLong(parts[4]),
                  parts.length > 5 ? unescape(parts[5]) : "."));
        } else if (parts[0].equals("M") && parts.length >= 7) {
          List<String> modules = new ArrayList<>();
          for (String each : parts[5].split(",")) {
            if (!each.isEmpty()) {
              modules.add(each);
            }
          }
          List<Integer> candidates = new ArrayList<>();
          for (String each : parts[6].split(",")) {
            if (!each.isEmpty()) {
              candidates.add(Integer.parseInt(each));
            }
          }
          mutants.add(
              new Mutant(
                  Integer.parseInt(parts[1]),
                  unescape(parts[2]),
                  Integer.parseInt(parts[3]),
                  Integer.parseInt(parts[4]),
                  modules,
                  candidates));
        }
      }
    }
  }

  /** The module this JVM tests, as the strong copy's configuration names it. */
  static String module() {
    try {
      return (String)
          Class.forName("com.supercorp.supercov.SupercovConfig").getField("MODULE").get(null);
    } catch (ReflectiveOperationException | ClassCastException e) {
      return ".";
    }
  }

  /** Whether a strong pass asks this JVM to run it, once. */
  private static boolean started = false;

  static synchronized boolean shouldStart() {
    if (System.getenv(PLAN) == null || started || Boolean.getBoolean(MINION)) {
      return false;
    }
    started = true;
    return true;
  }

  /** Runs the pass here or in the JVMs it starts, and waits for them. */
  static void runEverywhere(Executor executor, String framework) {
    String claims = System.getenv(CLAIMS);
    try {
      // Where the pass has JVMs of its own, they run every mutant and this
      // one waits: theirs is the JIT the pass sets (see `command`).
      if (jvms() == 1 || claims == null) {
        new SupercovStrongPass(executor, module()).run();
      } else if (!runMinions(framework, claims)) {
        // None of its JVMs could start (a JVM that refuses an option the
        // pass gives it): this one runs the pass as it would alone.
        System.err.println("supercov: the strong pass's own JVMs did not start; it runs here");
        new SupercovStrongPass(executor, module()).run();
      }
    } catch (Throwable error) {
      System.err.println("supercov: the strong pass stopped: " + error);
      error.printStackTrace();
    } finally {
      Supercov.clearActiveMutant();
      try {
        rounds(framework);
      } catch (Throwable error) {
        // The engine starts the build again for what is left.
        System.err.println("supercov: the strong pass's further rounds stopped: " + error);
      }
      for (File tree : trees) {
        removeTree(tree);
      }
      trees.clear();
    }
  }

  /** How many JVMs run the pass at once: {@code SUPERCOV_STRONG_JVMS}, one by default. */
  private static int jvms() {
    try {
      return Math.max(1, Integer.parseInt(System.getenv("SUPERCOV_STRONG_JVMS").trim()));
    } catch (NumberFormatException | NullPointerException e) {
      return 1;
    }
  }

  /** A JVM the pass started, and the file it says its end in. */
  private static final class Minion {
    final Process process;
    final File end;

    Minion(Process process, File end) {
      this.process = process;
      this.end = end;
    }

    /** What it said as it ended: 0 for nothing yet. */
    int said() {
      try (FileInputStream in = new FileInputStream(end)) {
        return Math.max(0, in.read());
      } catch (IOException e) {
        return 0;
      }
    }

    /** Whether it waits for a test that is likely not to end. */
    boolean waits() {
      return waiting(end).exists();
    }

    /** Whether it has ended: one that said so and runs on is stopped. */
    boolean ended() throws InterruptedException {
      // A test's leftovers may keep it running (a security manager that
      // refuses the exit, and threads).
      if (process.isAlive()
          && said() != 0
          && !process.waitFor(END_MILLIS, java.util.concurrent.TimeUnit.MILLISECONDS)) {
        process.destroyForcibly().waitFor();
      }
      return !process.isAlive();
    }
  }

  private static File waiting(File end) {
    return new File(end.getPath() + "-waiting");
  }

  /** A JVM that ends because no mutant is left to take. */
  private static final int DONE = 1;
  /** A JVM that ends because a mutant left it so that it can run no other. */
  private static final int RETIRED = 2;

  /**
   * Runs the plan's mutants in {@link #jvms} JVMs, as PIT runs more minions:
   * each claims mutants as the others do, so none is run twice. A mutant
   * that never ends holds its JVM until its time limit, and often for good;
   * another takes that JVM's place at once. Whether any of them ran.
   */
  private static boolean runMinions(String framework, String claims) {
    int wanted = jvms();
    int most = wanted * 3;
    int started = 0;
    boolean any = false;
    boolean done = false;
    List<Minion> running = new ArrayList<>();
    try {
      do {
        int working = 0;
        for (java.util.Iterator<Minion> each = running.iterator(); each.hasNext(); ) {
          Minion minion = each.next();
          if (!minion.ended()) {
            working += minion.waits() ? 0 : 1;
            continue;
          }
          each.remove();
          int said = minion.said();
          any |= said != 0;
          done |= said == DONE;
          if (said == 0) {
            // It could not start, or something ended it: another may fare
            // no better.
            wanted--;
          }
        }
        for (; !done && working < wanted && running.size() < most; working++) {
          Minion minion = start(framework, claims, started++);
          if (minion == null) {
            wanted = 0;
          } else {
            running.add(minion);
          }
        }
        Thread.sleep(running.isEmpty() ? 0 : 10);
      } while (!running.isEmpty());
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
    return any;
  }

  /** What a JVM that said it is done gets to exit in. */
  private static final long END_MILLIS = 2_000L;

  /** How many further rounds of fresh JVMs a pass starts itself, at most. */
  static final int ROUNDS = 11;

  /**
   * The rounds the engine would otherwise start the build again for: the
   * mutants whose JVM ended before their verdict, in fresh JVMs started from
   * this one. Each is the same JVM the build starts (its java, options and
   * class path), so a round here is what a round of a new build is, without
   * the build tool's start and its compilation. They stop where a round
   * decides nothing new, and the engine carries on from there.
   */
  static void rounds(String framework) throws IOException {
    String plan = System.getenv(PLAN);
    String results = System.getenv(RESULTS);
    String claims = System.getenv(CLAIMS);
    if (plan == null || results == null || claims == null) {
      return;
    }
    String module = module();
    int before = -1;
    for (int round = 1; round <= ROUNDS; round++) {
      java.util.Set<String> decided = decided(results, module);
      boolean left = false;
      for (String[] mutant : planMutants(plan, module)) {
        left |= !decided.contains(mutant[0]);
      }
      if (!left || decided.size() == before) {
        return;
      }
      before = decided.size();
      runMinions(framework, claims + "-" + round);
    }
  }

  /** A test that takes this long is worth compiling well. */
  private static final long LONG_MILLIS = 2_000L;

  /** What the plan's longest test took in the measured run. */
  static long longestMillis(String plan) {
    long longest = 0;
    for (String line : lines(new File(plan))) {
      String[] parts = line.split("\t", -1);
      if (parts[0].equals("T")) {
        longest = Math.max(longest, Long.parseLong(parts[4]));
      }
    }
    return longest;
  }

  /** The plan's mutants this module runs: each one's id. */
  private static List<String[]> planMutants(String plan, String module) throws IOException {
    List<String[]> found = new ArrayList<>();
    try (BufferedReader reader =
        new BufferedReader(new InputStreamReader(new FileInputStream(plan), StandardCharsets.UTF_8))) {
      String line;
      while ((line = reader.readLine()) != null) {
        String[] parts = line.split("\t", -1);
        if (parts[0].equals("M") && parts.length >= 7
            && java.util.Arrays.asList(parts[5].split(",")).contains(module)) {
          found.add(new String[] {unescape(parts[2])});
        }
      }
    }
    return found;
  }

  /**
   * The mutants that have a verdict for {@code module} in the results: a
   * whole one, or this module's part of one whose tests span modules.
   */
  static java.util.Set<String> decided(String results, String module) {
    java.util.Set<String> found = new java.util.HashSet<>();
    if (results == null) {
      return found;
    }
    File file = new File(results);
    if (!file.isFile()) {
      return found;
    }
    try (BufferedReader reader =
        new BufferedReader(new InputStreamReader(new FileInputStream(file), StandardCharsets.UTF_8))) {
      String line;
      while ((line = reader.readLine()) != null) {
        String id = field(line, "\"id\":");
        if (id != null) {
          found.add(id);
          continue;
        }
        String mutant = field(line, "\"mutant\":");
        String of = field(line, "\"module\":");
        if (mutant != null && line.contains("\"partial\":true") && module.equals(of)) {
          found.add(mutant);
        }
      }
    } catch (IOException e) {
      // Nothing known: each mutant is run.
    }
    return found;
  }

  /** The JSON string after {@code key} in a line this pass wrote. */
  static String field(String line, String key) {
    int at = line.indexOf(key);
    if (at < 0 || at + key.length() >= line.length() || line.charAt(at + key.length()) != '"') {
      return null;
    }
    StringBuilder value = new StringBuilder();
    for (int i = at + key.length() + 1; i < line.length(); i++) {
      char c = line.charAt(i);
      if (c == '"') {
        return value.toString();
      }
      if (c == '\\' && i + 1 < line.length()) {
        char next = line.charAt(++i);
        value.append(next == 'n' ? '\n' : next == 'r' ? '\r' : next == 't' ? '\t' : next);
      } else {
        value.append(c);
      }
    }
    return null;
  }

  /**
   * Another JVM for the pass: this one again (its java, its options, its
   * class path) with the framework driver's {@code main} as the entry.
   * {@code null} where it cannot be started.
   */
  private static Minion start(String framework, String claims, int index) {
    List<String> command = new ArrayList<>();
    command.add(new File(new File(System.getProperty("java.home"), "bin"), "java").getPath());
    try {
      for (Object argument : (List<?>) management("RuntimeMXBean", "getInputArguments")) {
        if (inherited((String) argument)) {
          command.add((String) argument);
        }
      }
    } catch (Throwable e) {
      // No management API: the minions run with defaults.
    }
    // Surefire enables assertions through its class loader, not `-ea`: a
    // minion asks for them on its command line instead.
    if (assertionsOn()) {
      command.add("-ea");
    }
    // C1 alone where the JVMs leave C2 no processor: each mutant's classes
    // are loaded afresh, so code the JIT compiles is thrown away with its
    // loader, and C2's compilations of it took as much processor time as the
    // tests did. With processors to spare it ends the pass a fifth sooner,
    // and a test that runs for seconds needs it: java-diff-utils' over
    // 90,000 lines takes 4 s with it and a minute without.
    if (jvms() * 2 > Runtime.getRuntime().availableProcessors()
        && longestMillis(System.getenv(PLAN)) < LONG_MILLIS) {
      command.add("-XX:TieredStopAtLevel=1");
    }
    // Each mutant's classes are loaded, and so verified, afresh: the
    // project's compiler wrote them, and verifying them again for every
    // mutant was much of what a mutant's first test cost.
    command.add("-XX:+UnlockDiagnosticVMOptions");
    command.add("-XX:-BytecodeVerificationRemote");
    command.add("-D" + MINION + "=true");
    File cwd = new File(System.getProperty("user.dir")).getAbsoluteFile();
    File base = new File(claims).getAbsoluteFile().getParentFile();
    ProcessBuilder builder = new ProcessBuilder(command).inheritIO();
    builder.environment().put(CLAIMS, claims);
    // What it says on stderr, beside the pass's other files: a build may
    // keep its test JVM's output to itself.
    builder.redirectError(
        ProcessBuilder.Redirect.appendTo(new File(base, "jvm-" + index + ".log")));
    // A directory of its own: tests that write files where they run
    // (`new File("test.txt")`) would otherwise see the files another
    // JVM's test made or deleted meanwhile.
    String name = "jvm-" + Long.toHexString(System.nanoTime()) + "-" + index;
    File directory = new File(base, name);
    File temporary = new File(base, name + "-tmp");
    if (linkedTree(cwd, directory, base) && temporary.mkdirs()) {
      builder.directory(directory);
      command.add("-Duser.dir=" + directory.getPath());
      command.add("-Djava.io.tmpdir=" + temporary.getPath());
      trees.add(directory);
      trees.add(temporary);
    }
    File end = new File(base, name + "-end");
    command.add("-D" + END + "=" + end.getPath());
    command.add("-cp");
    command.add(System.getProperty("java.class.path"));
    command.add(framework);
    command.add(module());
    try {
      return new Minion(builder.start(), end);
    } catch (IOException e) {
      System.err.println("supercov: could not start another JVM for the strong pass: " + e);
      return null;
    }
  }

  /**
   * Whether another JVM takes this JVM's option. A debugger's agent listens
   * on one port, which a second JVM cannot. JaCoCo's rewrites each class as
   * it is loaded, here for every mutant, for a report of this JVM's tests:
   * those the pass runs are no part of it.
   */
  static boolean inherited(String argument) {
    return !argument.startsWith("-agentlib:jdwp")
        && !argument.startsWith("-Xrunjdwp")
        && !(argument.startsWith("-javaagent:")
            && new File(argument.substring("-javaagent:".length()).split("=", 2)[0])
                .getName()
                .matches("(org\\.jacoco\\.agent|jacocoagent).*\\.jar"));
  }

  /** The working directories made for the other JVMs, removed once they end. */
  private static final List<File> trees = new ArrayList<>();

  /** How many links a JVM's working directory is made of at most. */
  private static final int TREE_LINKS = 50_000;

  /**
   * {@code to} made as {@code from} is: its directories made afresh and
   * every file in them a link to the original, so a test reads the
   * project's files as they are and the files it makes or deletes are its
   * JVM's alone. Past {@link #TREE_LINKS} a directory is linked whole. False
   * where links cannot be made (Windows without the right): the JVM then
   * shares the directory, as before.
   */
  static boolean linkedTree(File from, File to, File skip) {
    try {
      int[] links = {0};
      java.nio.file.Files.createDirectories(skip.toPath());
      link(from.toPath(), to.toPath(), skip.toPath().toRealPath(), links);
      return true;
    } catch (IOException | UnsupportedOperationException | SecurityException e) {
      System.err.println(
          "supercov: the strong pass's JVMs share one working directory: " + e.getMessage());
      return false;
    }
  }

  private static void link(
      java.nio.file.Path from, java.nio.file.Path to, java.nio.file.Path skip, int[] links)
      throws IOException {
    java.nio.file.Files.createDirectories(to);
    try (java.nio.file.DirectoryStream<java.nio.file.Path> entries =
        java.nio.file.Files.newDirectoryStream(from)) {
      for (java.nio.file.Path entry : entries) {
        java.nio.file.Path target = to.resolve(entry.getFileName().toString());
        boolean directory =
            java.nio.file.Files.isDirectory(entry, java.nio.file.LinkOption.NOFOLLOW_LINKS);
        // The pass's own directory, where these trees are made.
        if (directory && entry.toRealPath().equals(skip)) {
          continue;
        }
        links[0]++;
        if (links[0] < TREE_LINKS && directory) {
          link(entry, target, skip, links);
        } else {
          java.nio.file.Files.createSymbolicLink(target, entry);
        }
      }
    }
  }

  /** Removes a working directory made of links, never what they point to. */
  static void removeTree(File tree) {
    try {
      java.nio.file.Files.walkFileTree(
          tree.toPath(),
          new java.nio.file.SimpleFileVisitor<java.nio.file.Path>() {
            @Override
            public java.nio.file.FileVisitResult visitFile(
                java.nio.file.Path file, java.nio.file.attribute.BasicFileAttributes attributes)
                throws IOException {
              java.nio.file.Files.delete(file);
              return java.nio.file.FileVisitResult.CONTINUE;
            }

            @Override
            public java.nio.file.FileVisitResult postVisitDirectory(
                java.nio.file.Path directory, IOException error) throws IOException {
              java.nio.file.Files.delete(directory);
              return java.nio.file.FileVisitResult.CONTINUE;
            }
          });
    } catch (IOException e) {
      // Left for the engine, which removes the pass's directory.
    }
  }

  /** A minion's whole life: the pass, then the JVM's end. */
  static void minion(Executor executor, String[] args) {
    started = true;
    // Open from the start: a security manager a test leaves behind may refuse
    // both a new file and the exit, and it is not asked about an open one.
    FileOutputStream end = null;
    int said = RETIRED;
    try {
      end = new FileOutputStream(System.getProperty(END));
      if (new SupercovStrongPass(executor, args.length > 0 ? args[0] : module()).run()) {
        said = DONE;
      }
    } catch (Throwable error) {
      System.err.println("supercov: a strong pass JVM stopped: " + error);
      error.printStackTrace();
    }
    try {
      end.write(said);
    } catch (Throwable error) {
      // The exit below says as much.
    }
    // A test may have left threads running: the JVM ends with the pass.
    Runtime.getRuntime().halt(0);
  }

  /** Runs the mutants no other JVM takes; false where one ended this JVM's part. */
  boolean run() throws IOException {
    profile.begin();
    try {
      return runMutants();
    } finally {
      profile.write(results, module);
    }
  }

  private boolean runMutants() throws IOException {
    for (Mutant mutant : mutants) {
      List<String> missing = new ArrayList<>();
      List<Test> mine = candidates(mutant, missing);
      if ((mine.isEmpty() && missing.isEmpty()) || !claim(mutant)) {
        continue;
      }
      if (!runMutant(mutant, mine, missing)) {
        // This JVM cannot be trusted with another mutant.
        System.err.println("supercov: this JVM takes no more mutants after " + mutant.id);
        return false;
      }
    }
    // Every mutant is taken. One whose tests take long is run in parts, and
    // this JVM runs those its own JVM has not come to, instead of waiting.
    for (Mutant mutant : mutants) {
      List<String> missing = new ArrayList<>();
      List<List<Test>> parts = parts(candidates(mutant, missing));
      if (parts.size() > 1 && !runParts(mutant, parts, missing)) {
        System.err.println("supercov: this JVM takes no more mutants after " + mutant.id);
        return false;
      }
    }
    return true;
  }

  /**
   * The tests of this module to run {@code mutant} against, and in
   * {@code missing} the names of those this JVM does not find: none where
   * the mutant has its verdict.
   */
  private List<Test> candidates(Mutant mutant, List<String> missing) {
    List<Test> mine = new ArrayList<>();
    if (!mutant.modules.contains(module) || decided.contains(mutant.id)) {
      return mine;
    }
    for (int candidate : mutant.candidates) {
      Test test = tests.get(candidate);
      if (test == null || !test.module.equals(module)) {
        continue;
      }
      if (test.found == null) {
        test.found = executor.resolve(test);
      }
      if (test.found) {
        mine.add(test);
      } else {
        missing.add(test.name);
      }
    }
    return mine;
  }

  /** What the tests of one part of a mutant's took in the measured run, at least. */
  static final long PART_MILLIS = 2_000L;

  /**
   * The candidates in their order, in parts of {@link #PART_MILLIS} or more;
   * one part where this JVM shares the pass with no other. The plan alone
   * says where a part ends, and each is run in a loader of its own, so a
   * verdict does not depend on which JVM ran what.
   */
  private List<List<Test>> parts(List<Test> candidates) {
    List<List<Test>> parts = new ArrayList<>();
    List<Test> part = new ArrayList<>();
    long millis = 0;
    long left = 0;
    for (Test test : candidates) {
      left += test.measuredMillis;
    }
    for (Test test : candidates) {
      // What is left would be too little for a part: it stays with this one.
      if (claims != null && millis >= PART_MILLIS && left >= PART_MILLIS) {
        parts.add(part);
        part = new ArrayList<>();
        millis = 0;
      }
      part.add(test);
      millis += test.measuredMillis;
      left -= test.measuredMillis;
    }
    parts.add(part);
    return parts;
  }

  /** Whether this JVM took the mutant; another may have. */
  private boolean claim(Mutant mutant) {
    return claims == null || taken(claimed(mutant, ""));
  }

  /** The file that says {@code what} of a mutant of this module is taken or done. */
  private File claimed(Mutant mutant, String what) {
    return new File(claims, module.replaceAll("[^A-Za-z0-9]", "_") + "-" + mutant.row + what);
  }

  /** Whether this JVM is the first to make {@code file}. */
  private static boolean taken(File file) {
    try {
      file.getParentFile().mkdirs();
      return file.createNewFile();
    } catch (IOException e) {
      return true;
    }
  }

  /** How a mutant's tests, or a part of them, ended. */
  private static final class Verdict {
    /** {@code null} where there is none: the JVM could not be trusted. */
    String status;
    String killedBy;
    String reason;
    /** The first candidate that fails when run a second time. */
    String unrepeatable;
    int ran;
    long millis;
    /** Whether the JVM may run another mutant after it. */
    boolean trusted = true;

    Verdict end(String status, String killedBy, String reason) {
      this.status = status;
      this.killedBy = killedBy;
      this.reason = reason;
      return this;
    }

    Verdict untrusted() {
      trusted = false;
      return this;
    }

    /** Whether the tests after these are to be run: none of these ended it. */
    boolean goesOn() {
      return SURVIVED.equals(status);
    }

    String line() {
      StringBuilder line = new StringBuilder("{\"ran\":\"").append(ran);
      line.append("\",\"millis\":\"").append(millis).append('"');
      String[] names = {"status", "killedBy", "reason", "unrepeatable"};
      String[] values = {status, killedBy, reason, unrepeatable};
      for (int i = 0; i < names.length; i++) {
        if (values[i] != null) {
          line.append(",\"").append(names[i]).append("\":");
          json(line, values[i]);
        }
      }
      return line.append("}\n").toString();
    }

    static Verdict read(String line) {
      Verdict verdict = new Verdict();
      verdict.ran = Integer.parseInt(field(line, "\"ran\":"));
      verdict.millis = Long.parseLong(field(line, "\"millis\":"));
      verdict.unrepeatable = field(line, "\"unrepeatable\":");
      return verdict.end(
          field(line, "\"status\":"), field(line, "\"killedBy\":"), field(line, "\"reason\":"));
    }
  }

  private static final String SURVIVED = "survived";

  /** Runs one mutant; false when the JVM must stop after it. */
  private boolean runMutant(Mutant mutant, List<Test> candidates, List<String> missing)
      throws IOException {
    profile.mutants++;
    List<List<Test>> parts = parts(candidates);
    if (parts.size() > 1) {
      return runParts(mutant, parts, missing);
    }
    Verdict verdict = runTests(mutant, candidates);
    conclude(mutant, verdict, missing);
    return verdict.trusted;
  }

  /**
   * Runs the parts of {@code mutant}'s tests no other JVM has taken, in
   * order, until one of them ends it; false when the JVM must stop after it.
   * Whichever JVM ends the last part that counts writes the verdict.
   */
  private boolean runParts(Mutant mutant, List<List<Test>> parts, List<String> missing)
      throws IOException {
    for (int part = 0; part < parts.size() && !concluded(mutant, parts.size(), missing); part++) {
      if (!taken(claimed(mutant, "-part-" + part))) {
        continue;
      }
      Verdict verdict = runTests(mutant, parts.get(part));
      File written = claimed(mutant, "-ran-" + part + "-written");
      try (FileOutputStream out = new FileOutputStream(written)) {
        out.write(verdict.line().getBytes(StandardCharsets.UTF_8));
      }
      java.nio.file.Files.move(written.toPath(), claimed(mutant, "-ran-" + part).toPath());
      if (!verdict.trusted) {
        concluded(mutant, parts.size(), missing);
        return false;
      }
    }
    concluded(mutant, parts.size(), missing);
    return true;
  }

  /**
   * Whether no part of the mutant's is left to start: one ended it, or all
   * are done. Writes its verdict once every part before that is done: what
   * it would have been, had they run one after the other.
   */
  private boolean concluded(Mutant mutant, int parts, List<String> missing) throws IOException {
    if (claimed(mutant, "-done").exists()) {
      return true;
    }
    Verdict whole = new Verdict().end(SURVIVED, null, null);
    boolean waiting = false;
    for (int part = 0; part < parts && whole.goesOn(); part++) {
      File ran = claimed(mutant, "-ran-" + part);
      if (!ran.exists()) {
        waiting = true;
        continue;
      }
      Verdict verdict =
          Verdict.read(
              new String(java.nio.file.Files.readAllBytes(ran.toPath()), StandardCharsets.UTF_8));
      whole.ran += verdict.ran;
      whole.millis += verdict.millis;
      if (whole.unrepeatable == null) {
        whole.unrepeatable = verdict.unrepeatable;
      }
      whole.end(verdict.status, verdict.killedBy, verdict.reason);
    }
    if (!waiting && taken(claimed(mutant, "-done"))) {
      conclude(mutant, whole, missing);
    }
    return !waiting || !whole.goesOn();
  }

  /** Writes the verdict, where there is one. */
  private void conclude(Mutant mutant, Verdict verdict, List<String> missing) throws IOException {
    if (verdict.status == null) {
      return;
    }
    if (verdict.goesOn() && !missing.isEmpty()) {
      // A candidate this JVM could not find may be the one that kills it.
      verdict.end("error", null,
          "its candidate test " + missing.get(0) + " was not found in the build's test JVM"
              + (missing.size() > 1 ? " (and " + (missing.size() - 1) + " more)" : ""));
    } else if (verdict.goesOn()) {
      verdict.reason = verdict.ran == 0 ? "no-passing-candidate" : null;
      if (verdict.unrepeatable != null) {
        verdict.reason =
            "its candidate " + verdict.unrepeatable
                + " fails when run a second time, so it was not run";
      }
    }
    write(mutant, verdict);
  }

  /** Runs {@code mutant} against {@code candidates}, one after the other. */
  private Verdict runTests(Mutant mutant, List<Test> candidates) {
    long started = System.nanoTime();
    Verdict verdict = new Verdict();
    try {
      return runTests(mutant, candidates, verdict);
    } catch (OutOfMemoryError error) {
      // A mutant's test holds the heap and will not end. Another JVM has
      // the next try, and first says how each test does without the mutant.
      verdict.end(null, null, null);
      suspect(EVERY_TEST);
      return verdict.untrusted();
    } finally {
      verdict.millis = (System.nanoTime() - started) / 1_000_000L;
    }
  }

  private Verdict runTests(Mutant mutant, List<Test> candidates, Verdict verdict) {
    ClassLoader mutated = fresh();
    java.util.Set<Object> units = new java.util.HashSet<>();
    Group group = null;
    Test stuck = null;
    int grouped = 0;
    int size = FIRST_GROUP;
    for (int at = 0; at < candidates.size(); at++) {
      Test test = candidates.get(at);
      Object unit = executor.unit(test);
      if (unit != null && units.contains(unit)) {
        verdict.ran++;
        continue;
      }
      // The first runs alone: the plan has the likeliest to fail first.
      if (at > 0 && at >= grouped) {
        List<Test> together = together(candidates, at, size, units);
        grouped = at + 1;
        if (together.size() > 1) {
          grouped = candidates.indexOf(together.get(together.size() - 1)) + 1;
          size *= 4;
          Switches switches = Switches.of(mutated);
          group = new Group(switches);
          stuck = executeTogether(together, mutant, mutated, switches, group);
          if (stuck != null) {
            verdict.untrusted();
          }
        }
      }
      if (group != null && group.hasPassed(test)) {
        verdict.ran++;
        continue;
      }
      boolean each = baselineIsFirst(test);
      if (test.baseline == null && sharedBaseline(test)) {
        profile.sharedBaselines++;
      }
      if (each && (test.baseline == null || test.once)) {
        Outcome baseline = baseline(test);
        if (baseline.timedOut) {
          return verdict
              .end("error", null, "its test " + test.name + " ran past its time without a mutant")
              .untrusted();
        }
        if (test.baseline) {
          // Once more: a test that leaves what fails it the next time (a
          // file it makes and never deletes) cannot tell a mutant from its
          // own leftovers. It is no candidate, and says so.
          long second = System.nanoTime();
          Outcome again = execute(test, false, -1, -1);
          profile.baselines++;
          profile.baselineNanos += System.nanoTime() - second;
          if (again.failed || again.timedOut) {
            test.baseline = false;
            test.unrepeatable = true;
            System.err.println(
                "supercov: " + test.name + " fails when run a second time: " + again.reason);
          }
        }
        test.once = false;
        shareBaseline(test);
      }
      boolean known = test.baseline != null;
      if (known && !test.baseline) {
        if (test.unrepeatable && verdict.unrepeatable == null) {
          verdict.unrepeatable = test.name;
        }
        continue;
      }
      verdict.ran++;
      long run = System.nanoTime();
      Outcome outcome;
      if (test == stuck) {
        // It ran to its limit with the others, and has not ended.
        outcome = new Outcome();
        outcome.timedOut = true;
        outcome.endedAt = test.limitMillis();
      } else {
        outcome = execute(test, true, mutant.file, mutant.index, mutated);
      }
      profile.runs++;
      profile.runNanos += System.nanoTime() - run;
      profile.measuredMillis += test.measuredMillis;
      if (verdict.ran == 1) {
        profile.firstRunNanos += System.nanoTime() - run;
      }
      if (outcome.timedOut || outcome.mutantTimeout) {
        long ended = outcome.endedAt;
        boolean still = outcome.timedOut;
        if (!known) {
          if (baseline(test).timedOut || !test.baseline) {
            // Not the mutant's doing, or this JVM's by now: no verdict here.
            baselineFirst(test);
            return verdict.untrusted();
          }
          test.once = true;
          shareBaseline(test);
        } else if (ended > 0) {
          slower(test);
        }
        // The limit comes from the measured run or another JVM, and a test
        // of seconds takes several times as long in one that compiles less
        // or shares its processors. Where it takes half its limit or more
        // here without the mutant, being ended there says nothing of the
        // mutant: it runs again, to the limit of the time it takes here.
        for (int i = 0; test.millis() * 2 > ended && ended > 0 && i < LONGER_LIMITS; i++) {
          outcome = execute(test, true, mutant.file, mutant.index);
          profile.runs++;
          still |= outcome.timedOut;
          ended = outcome.endedAt;
          if (ended > 0) {
            slower(test);
          }
        }
        if (still) {
          verdict.untrusted();
        }
      }
      if (outcome.timedOut || outcome.mutantTimeout) {
        verdict.end(
            "timeout",
            test.name,
            outcome.timedOut
                ? "ran past its time limit"
                : "the mutant passed its evaluation limit");
        // A thread that never ends has left the verdict untrusted above.
        return verdict;
      }
      if (outcome.failed) {
        long confirm = System.nanoTime();
        Outcome confirmation = execute(test, false, -1, -1);
        profile.confirmations++;
        profile.confirmNanos += System.nanoTime() - confirm;
        if (confirmation.failed || confirmation.timedOut) {
          if (!each) {
            baselineFirst(test);
          }
          // The mutant left the JVM so that the test fails without it: no
          // verdict here, and a fresh JVM for the rest.
          System.err.println(
              "supercov: " + test.name + " fails without the mutant too after it ran: "
                  + confirmation.reason);
          return verdict.untrusted();
        }
        // An allocating loop may run out of heap before its deadline.
        // Only classify a heap failure after the clean control above.
        if (outcome.heapExhausted) {
          return verdict
              .end("timeout", test.name, "the mutant exhausted the JVM heap")
              .untrusted();
        }
        if (!known) {
          test.baseline = true;
          test.once = true;
          test.baselineMillis = (System.nanoTime() - confirm) / 1_000_000L;
          shareBaseline(test);
          // It has passed only after it failed: a test that fails the first
          // time it is run would too. The mutant's doing fails it again.
          long again = System.nanoTime();
          Outcome repeated = execute(test, true, mutant.file, mutant.index, mutated);
          profile.confirmations++;
          profile.confirmNanos += System.nanoTime() - again;
          if (repeated.timedOut) {
            verdict.untrusted();
          } else if (!repeated.failed && !repeated.mutantTimeout) {
            System.err.println(
                "supercov: " + test.name + " failed once and passed the second time with "
                    + mutant.id + ": " + outcome.reason);
            continue;
          }
        }
        return verdict.end("killed", test.name, outcome.reason);
      }
      if (unit != null) {
        units.add(unit);
      }
    }
    return verdict.end(SURVIVED, null, null);
  }

  /** How many tests run together after the first; four times as many each time. */
  private static final int FIRST_GROUP = 8;
  /**
   * A test that takes longer runs alone: starting the framework is little of
   * it, and in a group it may run for nothing, beside one that kills the
   * mutant.
   */
  private static final long GROUPED_MILLIS = 10L;
  /** What the tests of one group take at most. */
  private static final long GROUP_MILLIS = 50L;

  /** The candidates from {@code from} on to run in one execution, at most {@code size}. */
  private List<Test> together(
      List<Test> candidates, int from, int size, java.util.Set<Object> units) {
    List<Test> together = new ArrayList<>();
    long millis = 0;
    for (int i = from; i < candidates.size() && together.size() < size; i++) {
      Test test = candidates.get(i);
      if (test.baseline == null && sharedBaseline(test)) {
        profile.sharedBaselines++;
      }
      if (!executor.groups(test)
          || test.measuredMillis > GROUPED_MILLIS
          || baselineIsFirst(test)
          || Boolean.FALSE.equals(test.baseline)
          || units.contains(executor.unit(test))) {
        continue;
      }
      // Not a baseline's time: that one loaded the test's classes.
      millis += test.measuredMillis;
      if (millis > GROUP_MILLIS) {
        break;
      }
      together.add(test);
    }
    return together;
  }

  /**
   * Runs the tests in one execution with the mutant on, each one's end in
   * {@code group}. Past what they take together the mutant's next evaluation
   * ends them, and those it ended run alone. The test that has not ended at
   * its own limit all the same, or null.
   */
  private Test executeTogether(
      final List<Test> tests,
      Mutant mutant,
      ClassLoader loader,
      Switches switches,
      final Group group) {
    long began = System.nanoTime();
    long expected = 1_000L;
    for (Test test : tests) {
      expected += test.millis() * 3 / 2;
    }
    switches.on(mutant.file, mutant.index);
    Thread worker =
        new Thread(
            () -> {
              try {
                executor.executeTogether(tests, group);
              } catch (Throwable error) {
                group.spoil();
              }
            },
            "supercov-strong-group");
    worker.setDaemon(true);
    worker.setContextClassLoader(loader);
    Test stuck = null;
    try {
      worker.start();
      worker.join(expected);
      if (worker.isAlive()) {
        group.expire();
        switches.expire();
        settle(worker);
        while (worker.isAlive() && stuck == null) {
          Test current = group.current();
          Test waited = current == null ? tests.get(0) : current;
          if (group.currentMillis() >= waited.limitMillis() * 3 / 2) {
            stuck = waited;
          } else {
            worker.join(20L);
          }
        }
      }
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      group.spoil();
    }
    switches.off();
    profile.groups++;
    profile.groupedRuns += tests.size();
    profile.groupNanos += System.nanoTime() - began;
    return stuck;
  }

  /** Runs {@code test} without a mutant, and keeps whether it passed, and in what time. */
  private Outcome baseline(Test test) {
    long before = System.nanoTime();
    Outcome outcome = execute(test, false, -1, -1);
    test.baselineMillis = (System.nanoTime() - before) / 1_000_000L;
    test.baseline = !outcome.failed && !outcome.timedOut;
    profile.baselines++;
    profile.baselineNanos += System.nanoTime() - before;
    return outcome;
  }

  /** How often a mutant runs again to a longer limit. */
  private static final int LONGER_LIMITS = 3;

  /**
   * Runs {@code test} without a mutant for how long it takes here, after a
   * mutant's run was ended at its limit: kept where it passes and takes
   * longer than was known.
   */
  private void slower(Test test) {
    long before = System.nanoTime();
    Outcome outcome = execute(test, false, -1, -1);
    long millis = (System.nanoTime() - before) / 1_000_000L;
    profile.baselines++;
    profile.baselineNanos += System.nanoTime() - before;
    if (!outcome.failed && !outcome.timedOut && millis > test.baselineMillis) {
      test.baselineMillis = millis;
      shareBaseline(test);
    }
  }

  /** How many tests failed without a mutant after one, until every test is suspect. */
  private static final int SUSPECTS = 3;

  private static final String EVERY_TEST = "all";
  private java.util.Set<String> suspects = new java.util.HashSet<>();
  private long suspectsRead = 0;

  /** The tests to run without a mutant first, a line each. */
  private File suspectsFile() {
    return new File(baselines.getPath() + "-first");
  }

  /** Whether {@code test} runs without a mutant before it runs with one. */
  private boolean baselineIsFirst(Test test) {
    if (baselines == null) {
      return true;
    }
    long length = suspectsFile().length();
    if (length != suspectsRead) {
      suspects = lines(suspectsFile());
      suspectsRead = length;
    }
    return suspects.size() >= SUSPECTS
        || suspects.contains(String.valueOf(test.index))
        || suspects.contains(EVERY_TEST);
  }

  /** From here on, the pass's JVMs run the test without a mutant first. */
  private void baselineFirst(Test test) {
    test.baseline = null;
    suspect(String.valueOf(test.index));
  }

  private void suspect(String which) {
    if (baselines == null) {
      return;
    }
    try (FileOutputStream out = new FileOutputStream(suspectsFile(), true)) {
      out.write((which + "\n").getBytes(StandardCharsets.UTF_8));
    } catch (IOException e) {
      // The next JVM finds it as this one did.
    }
  }

  /**
   * Where this JVM's time went: from its start to the pass's, the
   * baselines, the runs with a mutant (the first test of each, in a loader
   * of its own, apart), the confirmations, the classes loaded and the time
   * the JIT took. One JSON line beside the verdicts, {@code summary} set.
   */
  static final class Profile {
    long began;
    long uptimeAtBegin;
    long classesAtBegin;
    long compileAtBegin;
    int mutants;
    int baselines;
    int sharedBaselines;
    long baselineNanos;
    int runs;
    long runNanos;
    /** What the measured run took for the tests run with a mutant. */
    long measuredMillis;
    long firstRunNanos;
    int confirmations;
    long confirmNanos;
    /** The executions that ran several tests, and how many those were. */
    int groups;
    int groupedRuns;
    long groupNanos;

    void begin() {
      began = System.nanoTime();
      try {
        uptimeAtBegin = (Long) management("RuntimeMXBean", "getUptime");
        classesAtBegin = (Long) management("ClassLoadingMXBean", "getTotalLoadedClassCount");
        compileAtBegin = compileMillis();
      } catch (Throwable e) {
        // No management API: those fields stay 0.
      }
    }

    private static long compileMillis() throws Exception {
      return (Long) management("CompilationMXBean", "getTotalCompilationTime");
    }

    void write(String results, String module) {
      if (results == null) {
        return;
      }
      long classes = 0;
      long compile = 0;
      try {
        classes =
            (Long) management("ClassLoadingMXBean", "getTotalLoadedClassCount") - classesAtBegin;
        compile = compileMillis() - compileAtBegin;
      } catch (Throwable e) {
        // No management API.
      }
      StringBuilder line = new StringBuilder("{\"summary\":true,\"driver\":\"jvm\",\"module\":");
      json(line, module);
      line.append(",\"minion\":").append(Boolean.getBoolean(MINION));
      line.append(",\"jvmStartMs\":").append(uptimeAtBegin);
      line.append(",\"passMs\":").append((System.nanoTime() - began) / 1_000_000L);
      line.append(",\"mutants\":").append(mutants);
      line.append(",\"baselines\":").append(baselines);
      line.append(",\"baselineMs\":").append(baselineNanos / 1_000_000L);
      line.append(",\"sharedBaselines\":").append(sharedBaselines);
      line.append(",\"runs\":").append(runs);
      line.append(",\"runMs\":").append(runNanos / 1_000_000L);
      line.append(",\"firstRunMs\":").append(firstRunNanos / 1_000_000L);
      line.append(",\"measuredMs\":").append(measuredMillis);
      line.append(",\"confirmations\":").append(confirmations);
      line.append(",\"confirmMs\":").append(confirmNanos / 1_000_000L);
      line.append(",\"groups\":").append(groups);
      line.append(",\"groupedRuns\":").append(groupedRuns);
      line.append(",\"groupMs\":").append(groupNanos / 1_000_000L);
      line.append(",\"classesLoaded\":").append(classes);
      line.append(",\"jitMs\":").append(compile);
      line.append("}\n");
      try (FileOutputStream out = new FileOutputStream(results, true)) {
        out.write(line.toString().getBytes(StandardCharsets.UTF_8));
      } catch (IOException e) {
        // The profile is for reading, not for verdicts.
      }
    }
  }

  /** A file's lines, as a set; none where it cannot be read. */
  private static java.util.Set<String> lines(File file) {
    try {
      return new java.util.HashSet<>(
          java.nio.file.Files.readAllLines(file.toPath(), StandardCharsets.UTF_8));
    } catch (IOException e) {
      return new java.util.HashSet<>();
    }
  }

  /** What the other JVMs' baselines said, by test, as far as the file is read. */
  private final Map<Integer, String[]> shared = new HashMap<>();
  private long sharedRead = 0;

  /** Takes another JVM's baseline of {@code test}, where one ran: whether it did. */
  private boolean sharedBaseline(Test test) {
    if (baselines == null) {
      return false;
    }
    if (baselines.length() > sharedRead) {
      try (java.io.RandomAccessFile file = new java.io.RandomAccessFile(baselines, "r")) {
        byte[] bytes = new byte[(int) (file.length() - sharedRead)];
        file.seek(sharedRead);
        file.readFully(bytes);
        String text = new String(bytes, StandardCharsets.UTF_8);
        // A line cut short by a JVM still writing it says nothing yet. Its
        // characters are a byte each.
        int whole = text.lastIndexOf('\n') + 1;
        for (String line : text.substring(0, whole).split("\n")) {
          String[] parts = line.split("\t", -1);
          if (parts.length >= 5) {
            shared.put(Integer.parseInt(parts[0]), parts);
          }
        }
        sharedRead += whole;
      } catch (IOException | NumberFormatException e) {
        // Run it here instead.
      }
    }
    String[] parts = shared.get(test.index);
    if (parts == null) {
      return false;
    }
    test.baselineMillis = Long.parseLong(parts[2]);
    test.unrepeatable = parts[3].equals("1");
    test.once = parts[4].equals("1");
    test.baseline = parts[1].equals("1");
    return true;
  }

  /** Gives this JVM's baseline of {@code test} to the others, in one write. */
  private void shareBaseline(Test test) {
    if (baselines == null) {
      return;
    }
    String line =
        test.index + "\t" + (test.baseline ? "1" : "0") + "\t" + test.baselineMillis + "\t"
            + (test.unrepeatable ? "1" : "0") + "\t" + (test.once ? "1" : "2") + "\n";
    try (FileOutputStream out = new FileOutputStream(baselines, true)) {
      out.write(line.getBytes(StandardCharsets.UTF_8));
    } catch (IOException e) {
      // The others run it themselves.
    }
  }

  private Outcome execute(final Test test, boolean mutated, int file, int index) {
    return execute(test, mutated, file, index, fresh());
  }

  /**
   * Runs one test in {@code loader}, the mutant on in that loader's copy of
   * the runtime. A loader of its own for each mutant gives the project's
   * classes fresh static state, as a fresh JVM would: a cache a test filled
   * without the mutant (or with another) no longer hides the mutant's code.
   */
  private Outcome execute(
      final Test test, boolean mutated, int file, int index, final ClassLoader loader) {
    final Outcome outcome = new Outcome();
    Switches switches = Switches.of(loader);
    if (mutated) {
      switches.on(file, index);
    } else {
      switches.off();
    }
    Thread worker =
        new Thread(
            () -> {
              try {
                executor.execute(test, outcome);
              } catch (Throwable error) {
                outcome.fail(error);
              }
            },
            "supercov-strong-" + test.index);
    worker.setDaemon(true);
    worker.setContextClassLoader(loader);
    try {
      worker.start();
      if (mutated) {
        outcome.endedAt = await(worker, test, switches);
      } else {
        // A baseline gets a minute more: nothing may have measured it yet.
        worker.join(test.limitMillis() + 60_000L);
      }
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    } catch (OutOfMemoryError error) {
      // The test's allocations left this thread none: that is how it ended,
      // once it has.
      outcome.failed = true;
      outcome.heapExhausted = true;
      outcome.reason = "java.lang.OutOfMemoryError";
      for (int i = 0; i < 10 && worker.isAlive(); i++) {
        try {
          switches.expire();
          settle(worker);
        } catch (OutOfMemoryError still) {
          // The next try, after the collector's next.
        }
      }
    }
    if (worker.isAlive()) {
      outcome.timedOut = true;
    }
    if (mutated && switches.limitReached()) {
      outcome.mutantTimeout = true;
    }
    switches.off();
    return outcome;
  }

  private static final long SETTLE_MILLIS = 300L;

  /**
   * Waits for a test run with a mutant, until its limit. Time it did not get
   * a processor in is not its own: a pass runs more JVMs than usual while
   * some wait. Past the limit the mutant's next evaluation ends the test:
   * the limit, where it came to that, or 0.
   */
  private static long await(Thread worker, Test test, Switches switches)
      throws InterruptedException {
    long started = System.nanoTime();
    worker.join(test.expectedMillis());
    if (!worker.isAlive()) {
      return 0;
    }
    String end = System.getProperty(END);
    File waiting = end == null ? null : waiting(new File(end));
    if (waiting != null) {
      taken(waiting);
    }
    long limit = test.limitMillis();
    long ended = 0;
    while (worker.isAlive()) {
      long wall = (System.nanoTime() - started) / 1_000_000L;
      if (wall >= limit
          && (wall >= limit * 3 / 2
              || worker.getState() != Thread.State.RUNNABLE
              || processorMillis(worker) >= limit)) {
        ended = limit;
        switches.expire();
        settle(worker);
        break;
      }
      worker.join(Math.max(20L, Math.min(200L, limit - wall)));
    }
    if (waiting != null) {
      waiting.delete();
    }
    return ended;
  }

  /**
   * What the JVM's management API says. Asked for by name: tests that are part of a Java module
   * compile this with them, and few modules read {@code java.management}.
   */
  private static Object management(String bean, String method, Object... arguments)
      throws Exception {
    String api = "java.lang.management.";
    Object found = Class.forName(api + "ManagementFactory").getMethod("get" + bean).invoke(null);
    Class<?>[] types = new Class<?>[arguments.length];
    Arrays.fill(types, long.class);
    return Class.forName(api + bean).getMethod(method, types).invoke(found, arguments);
  }

  /** How long the thread has had a processor; no limit where nothing says. */
  private static long processorMillis(Thread worker) {
    try {
      long nanos = (Long) management("ThreadMXBean", "getThreadCpuTime", worker.getId());
      return nanos < 0 ? Long.MAX_VALUE : nanos / 1_000_000L;
    } catch (Throwable e) {
      return Long.MAX_VALUE;
    }
  }

  /**
   * Gives a test that is to end now {@link #SETTLE_MILLIS} to. A mutant's next
   * evaluation ends its test, but none comes while the machine is too busy to
   * run it: one that had less than half of that time a processor gets more.
   */
  private static void settle(Thread worker) {
    try {
      long had = processorMillis(worker);
      worker.join(SETTLE_MILLIS);
      if (worker.getState() == Thread.State.RUNNABLE
          && had != Long.MAX_VALUE
          && processorMillis(worker) - had < SETTLE_MILLIS / 2) {
        worker.join(2 * SETTLE_MILLIS);
      }
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
  }

  /** A loader's copy of the runtime's switches, reached reflectively. */
  static final class Switches {
    private final Class<?> runtime;

    private Switches(Class<?> runtime) {
      this.runtime = runtime;
    }

    static Switches of(ClassLoader loader) {
      try {
        return new Switches(Class.forName("com.supercorp.supercov.Supercov", true, loader));
      } catch (ClassNotFoundException e) {
        return new Switches(Supercov.class);
      }
    }

    // The JVM's own copy is switched too: code loaded from a jar (another
    // module's, packaged) is not reloaded, and calls that copy.
    void on(int file, int index) {
      call("setActiveMutant", file, index);
      if (runtime != Supercov.class) {
        Supercov.setActiveMutant(file, index);
      }
    }

    /** Has the mutant's next evaluation end the test. */
    void expire() {
      call("expireActiveMutant");
      if (runtime != Supercov.class) {
        Supercov.expireActiveMutant();
      }
    }

    void off() {
      call("clearActiveMutant");
      if (runtime != Supercov.class) {
        Supercov.clearActiveMutant();
      }
    }

    boolean limitReached() {
      Object reached = call("mutantTimedOut");
      return Boolean.TRUE.equals(reached) || Supercov.mutantTimedOut();
    }

    private Object call(String name, int... arguments) {
      try {
        Class<?>[] types = new Class<?>[arguments.length];
        Object[] values = new Object[arguments.length];
        for (int i = 0; i < arguments.length; i++) {
          types[i] = int.class;
          values[i] = arguments[i];
        }
        return runtime.getMethod(name, types).invoke(null, values);
      } catch (ReflectiveOperationException e) {
        throw new IllegalStateException(e);
      }
    }
  }

  /** The directories the project's own classes load from: reloaded per mutant. */
  private static java.net.URL[] roots;

  private static synchronized java.net.URL[] roots() {
    if (roots != null) {
      return roots;
    }
    // Every directory on the class path: the project's compiled classes
    // (Gradle keeps Java's and Kotlin's apart, and a reactor's other
    // modules are directories too); jars are libraries, loaded once. A
    // surefire fork's class path is the manifest of its booter jar.
    List<java.net.URL> found = new ArrayList<>();
    String path = System.getProperty("java.class.path", "");
    for (String entry : path.split(java.io.File.pathSeparator)) {
      if (entry.isEmpty()) {
        continue;
      }
      File file = new File(entry);
      if (file.isDirectory()) {
        add(found, file);
      } else if (file.getName().startsWith("surefirebooter") && file.isFile()) {
        try (java.util.jar.JarFile jar = new java.util.jar.JarFile(file)) {
          java.util.jar.Manifest manifest = jar.getManifest();
          String classPath =
              manifest == null ? null : manifest.getMainAttributes().getValue("Class-Path");
          if (classPath != null) {
            for (String url : classPath.trim().split("\\s+")) {
              try {
                File listed = new File(new java.net.URI(url));
                if (listed.isDirectory()) {
                  add(found, listed);
                }
              } catch (java.net.URISyntaxException | IllegalArgumentException e) {
                // Not a file URL.
              }
            }
          }
        } catch (IOException e) {
          // No manifest to read.
        }
      }
    }
    // Where the runtime and the configuration were loaded from, whatever
    // the class path says.
    for (String name :
        new String[] {"com.supercorp.supercov.Supercov", "com.supercorp.supercov.SupercovConfig"}) {
      try {
        java.net.URL location =
            Class.forName(name, false, SupercovStrongPass.class.getClassLoader())
                .getProtectionDomain()
                .getCodeSource()
                .getLocation();
        if (location != null) {
          File file = new File(location.toURI());
          if (file.isDirectory()) {
            add(found, file);
          }
        }
      } catch (ClassNotFoundException | SecurityException | NullPointerException
          | java.net.URISyntaxException | IllegalArgumentException e) {
        // That half of the project has no root of its own here.
      }
    }
    roots = found.toArray(new java.net.URL[0]);
    return roots;
  }

  private static void add(List<java.net.URL> found, File directory) {
    try {
      java.net.URL url = directory.getAbsoluteFile().toURI().toURL();
      if (!found.contains(url)) {
        found.add(url);
      }
    } catch (java.net.MalformedURLException e) {
      // A directory always has a URL.
    }
  }

  /** A loader that loads the project's classes afresh, and the rest as the JVM does. */
  static ClassLoader fresh() {
    return new Fresh(roots(), SupercovStrongPass.class.getClassLoader());
  }

  /**
   * Whether the project's classes run with assertions: Gradle passes `-ea`,
   * Surefire sets them on its class loader, which a new loader does not
   * inherit, and Java `assert` statements are how many tests check.
   */
  static boolean assertionsOn() {
    return SupercovStrongPass.class.desiredAssertionStatus();
  }

  /** Classes no project directory holds, so that each loader does not look again. */
  private static final java.util.Set<String> LIBRARIES =
      java.util.concurrent.ConcurrentHashMap.newKeySet();

  /** The project's classes as compiled, by name. */
  private static final Map<String, Compiled> COMPILED =
      new java.util.concurrent.ConcurrentHashMap<>();

  private static final class Compiled {
    final byte[] bytes;
    final java.security.CodeSource source;

    Compiled(byte[] bytes, java.net.URL root) {
      this.bytes = bytes;
      this.source = new java.security.CodeSource(root, (java.security.CodeSigner[]) null);
    }

    /** From the first root that has it; null where none does, or it cannot be read. */
    static Compiled read(String name, java.net.URL[] roots) {
      String path = name.replace('.', '/') + ".class";
      try {
        for (java.net.URL root : roots) {
          File file = new File(new File(root.toURI()), path);
          if (file.isFile()) {
            return new Compiled(java.nio.file.Files.readAllBytes(file.toPath()), root);
          }
        }
      } catch (IOException | java.net.URISyntaxException | RuntimeException e) {
        // A test's security manager may refuse it: the loader's own way then.
      }
      return null;
    }
  }

  private static final class Fresh extends java.net.URLClassLoader {
    Fresh(java.net.URL[] roots, ClassLoader parent) {
      super(roots, parent);
      setDefaultAssertionStatus(assertionsOn());
    }

    /**
     * The class, defined as {@code URLClassLoader} does, from bytes read once
     * for all the loaders: no test changes a compiled class.
     */
    @Override
    protected Class<?> findClass(String name) throws ClassNotFoundException {
      Compiled compiled = COMPILED.get(name);
      if (compiled == null) {
        compiled = Compiled.read(name, getURLs());
        if (compiled == null) {
          return super.findClass(name);
        }
        COMPILED.put(name, compiled);
      }
      int dot = name.lastIndexOf('.');
      if (dot > 0 && getPackage(name.substring(0, dot)) == null) {
        try {
          definePackage(name.substring(0, dot), null, null, null, null, null, null, null);
        } catch (IllegalArgumentException e) {
          // Another thread defined it.
        }
      }
      return defineClass(name, compiled.bytes, 0, compiled.bytes.length, compiled.source);
    }

    @Override
    protected Class<?> loadClass(String name, boolean resolve) throws ClassNotFoundException {
      synchronized (getClassLoadingLock(name)) {
        Class<?> loaded = findLoadedClass(name);
        // The drivers stay the JVM's own: they hold the pass. The JDK's
        // classes are never the project's, and looking for one reads files: a
        // test's security manager is asked first, and answering loads the
        // JDK's classes here again (`ClassCircularityError`).
        if (loaded == null
            && !name.startsWith("java.")
            && !name.startsWith("com.supercorp.supercov.SupercovStrong")
            && !LIBRARIES.contains(name)) {
          try {
            loaded = findClass(name);
          } catch (ClassNotFoundException notTheProjects) {
            LIBRARIES.add(name);
          }
        }
        if (loaded == null) {
          return super.loadClass(name, resolve);
        }
        if (resolve) {
          resolveClass(loaded);
        }
        return loaded;
      }
    }
  }

  private void write(Mutant mutant, Verdict verdict) throws IOException {
    boolean partial = mutant.modules.size() > 1;
    StringBuilder line = new StringBuilder();
    line.append('{');
    if (partial) {
      line.append("\"partial\":true,\"row\":").append(mutant.row).append(",\"module\":");
      json(line, module);
      line.append(",\"mutant\":");
    } else {
      line.append("\"id\":");
    }
    json(line, mutant.id);
    line.append(",\"status\":");
    json(line, verdict.status);
    if (verdict.killedBy != null) {
      line.append(",\"killedBy\":");
      json(line, verdict.killedBy);
    }
    line.append(",\"tests\":").append(verdict.ran);
    line.append(",\"durationMs\":").append(verdict.millis);
    if (verdict.reason != null) {
      line.append(",\"reason\":");
      json(line, verdict.reason);
    }
    line.append("}\n");
    byte[] bytes = line.toString().getBytes(StandardCharsets.UTF_8);
    try (FileOutputStream out = new FileOutputStream(results, true)) {
      out.write(bytes);
    }
  }

  static void json(StringBuilder out, String text) {
    out.append('"');
    for (int i = 0; i < text.length(); i++) {
      char c = text.charAt(i);
      switch (c) {
        case '"':
          out.append("\\\"");
          break;
        case '\\':
          out.append("\\\\");
          break;
        case '\n':
          out.append("\\n");
          break;
        case '\r':
          out.append("\\r");
          break;
        case '\t':
          out.append("\\t");
          break;
        default:
          if (c < 0x20) {
            out.append(String.format("\\u%04x", (int) c));
          } else {
            out.append(c);
          }
      }
    }
    out.append('"');
  }

  static String unescape(String text) {
    if (text.indexOf('\\') < 0) {
      return text;
    }
    StringBuilder out = new StringBuilder(text.length());
    for (int i = 0; i < text.length(); i++) {
      char c = text.charAt(i);
      if (c == '\\' && i + 1 < text.length()) {
        char next = text.charAt(++i);
        out.append(next == 't' ? '\t' : next == 'n' ? '\n' : next);
      } else {
        out.append(c);
      }
    }
    return out.toString();
  }
}
