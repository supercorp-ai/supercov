package com.supercov.core;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Consumer;

/**
 * What both plugins do. Supercov runs the build's own test command in an
 * instrumented copy of the project, so a task here starts a second build:
 * the one {@code supercov -- ./gradlew test} starts from a shell.
 */
public final class Supercov {
    /** How the build tool runs a program and shows what it prints. */
    public interface Processes {
        /** Runs {@code command} in the build's directory and gives its exit code. */
        int run(List<String> command, Map<String, String> environment, boolean shown) throws IOException, InterruptedException;
    }

    private final Build build;
    private final Processes processes;
    private final Consumer<String> log;
    private final Path binary;

    public Supercov(Build build, Processes processes, Consumer<String> log) throws IOException, InterruptedException {
        this.build = build;
        this.processes = processes;
        this.log = log;
        this.binary = new Binary(build, Binary.release(), log).path();
    }

    /**
     * Whether Supercov is measuring this build already. Its own task then has
     * nothing to do: one that {@code check} depends on, say, where the tests
     * to run are {@code check}.
     */
    public static boolean isMeasuring() {
        return System.getenv("SUPERCOV_RUN_ID") != null;
    }

    public static boolean isWindows() {
        return Platform.isWindows();
    }

    /** Refuses a setting that does not exist: one with a typo would leave a limit unchecked without a word. */
    public static void check(Collection<String> given, List<String> settings) {
        for (String name : given) {
            if (name.startsWith("supercov.") && !settings.contains(name)) {
                throw new SupercovException("Supercov has no setting " + name + ". It has " + String.join(", ", settings) + ".");
            }
        }
    }

    /** Runs the tests, measured, and says what they covered. */
    public void test() throws IOException, InterruptedException {
        int exit = measure();
        ask("runs", lastId());
        passed(exit);
    }

    /** Says which lines of this change no test ran. */
    public void changes() throws IOException, InterruptedException {
        String base = base();
        if (build.minChangedLines != null && !build.minChangedLines.matches("\\d+(\\.\\d+)?")) {
            throw new SupercovException("supercov.minChangedLines is a percentage, such as 80, not " + build.minChangedLines + ".");
        }
        int exit = isMeasured() ? 0 : measure();
        ask("runs", lastId(), "gaps", "--diff", base);
        passed(exit);
        if (build.minChangedLines != null
            && ran("runs", lastId(), "check", "--diff", base, "--min-lines", build.minChangedLines) != 0) {
            throw new SupercovException("The tests do not run " + build.minChangedLines + "% of the changed lines."
                + " What Supercov printed says which are left.");
        }
    }

    /** Says which small changes to the code of this change no test notices. */
    public void mutants() throws IOException, InterruptedException {
        List<String> arguments = new ArrayList<>(Arrays.asList("mutants", "--diff", base()));
        if (build.failOn != null) {
            arguments.addAll(Arrays.asList("--fail-on", build.failOn));
        }
        arguments.add("--");
        arguments.addAll(build.tests);
        ask(arguments.toArray(new String[0]));
    }

    /** Runs any command of Supercov's. */
    public void run(List<String> arguments) throws IOException, InterruptedException {
        ask(arguments.toArray(new String[0]));
    }

    private int measure() throws IOException, InterruptedException {
        Files.createDirectories(build.state.toPath());
        Files.deleteIfExists(id());
        Files.deleteIfExists(command());
        Map<String, String> environment = environment();
        environment.put("SUPERCOV_RUN_ID_FILE", id().toString());
        if (build.mutants) {
            environment.put("SUPERCOV_MUTANTS", "1");
        }
        List<String> arguments = new ArrayList<>(Arrays.asList(binary.toString(), "--"));
        arguments.addAll(build.tests);
        int exit = processes.run(arguments, environment, true);
        if (!Files.exists(id())) {
            throw new SupercovException("No run was recorded: " + String.join(" ", build.tests) + " exited with " + exit
                + ". What it printed says why.");
        }
        if (exit == 0) {
            Files.write(command(), build.tests, StandardCharsets.UTF_8);
        }
        return exit;
    }

    /**
     * Whether the last run still stands: it ran the same command, that
     * command passed, and no file has changed since.
     */
    private boolean isMeasured() throws IOException, InterruptedException {
        boolean same = Files.exists(id()) && Files.exists(command())
            && Files.readAllLines(command(), StandardCharsets.UTF_8).equals(build.tests);
        if (!same || processes.run(asked("runs", lastId(), "check", "--min-lines", "0"), environment(), false) != 0) {
            return false;
        }
        log.accept("Nothing changed since " + lastId() + ", so its tests are not run again.");
        return true;
    }

    private Path id() {
        return build.state.toPath().resolve("run-id");
    }

    private Path command() {
        return build.state.toPath().resolve("command");
    }

    private String lastId() throws IOException {
        return new String(Files.readAllBytes(id()), StandardCharsets.UTF_8).trim();
    }

    private void passed(int exit) {
        if (exit != 0) {
            throw new SupercovException("The tests did not pass: " + String.join(" ", build.tests) + " exited with " + exit + ".");
        }
    }

    private void ask(String... arguments) throws IOException, InterruptedException {
        int exit = ran(arguments);
        if (exit != 0) {
            throw new SupercovException("supercov " + String.join(" ", arguments) + " exited with " + exit
                + ". What it printed says why.");
        }
    }

    private int ran(String... arguments) throws IOException, InterruptedException {
        return processes.run(asked(arguments), environment(), true);
    }

    private List<String> asked(String... arguments) {
        List<String> command = new ArrayList<>();
        command.add(binary.toString());
        command.addAll(Arrays.asList(arguments));
        return command;
    }

    private String base() throws IOException, InterruptedException {
        String base = build.base != null ? build.base : Base.of(build.directory, System.getenv());
        if (base == null) {
            throw new SupercovException("There is no main or master branch to compare this change with. Name the branch it left: "
                + build.property + "supercov.base=<branch>");
        }
        // Asked before the tests run, which may take long.
        if (Base.git(build.directory, "merge-base", base, "HEAD") == null) {
            throw new SupercovException("This change cannot be compared with " + base + ": git has no such commit here, or not where this change left it."
                + " Fetch it with its history (actions/checkout takes fetch-depth: 0), or name another branch: "
                + build.property + "supercov.base=<branch>");
        }
        return base;
    }

    /** What the processes started here have beside this one's environment. */
    private Map<String, String> environment() {
        Map<String, String> environment = new HashMap<>(build.environment);
        // The commands Supercov prints name this binary, which is on no PATH.
        environment.put("SUPERCOV_LAUNCHER", Words.quoted(binary.toString(), Platform.isWindows()));
        // The JVM of this build, which an IDE may have chosen without a word
        // in the environment.
        environment.put("JAVA_HOME", Platform.javaHome());
        if (build.commands != null) {
            String path = "PATH";
            for (String name : System.getenv().keySet()) {
                // Windows calls it `Path`, and a second one would be ignored.
                path = name.equalsIgnoreCase("PATH") ? name : path;
            }
            environment.put(path, build.commands + System.getProperty("path.separator") + System.getenv(path));
        }
        return environment;
    }
}
