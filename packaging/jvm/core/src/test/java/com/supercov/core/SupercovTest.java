package com.supercov.core;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.api.function.Executable;

/** What is run, and when: the processes are only written down here. */
class SupercovTest {
    @TempDir Path directory;
    private final Build build = new Build();
    private final List<String> ran = new ArrayList<>();
    private final List<String> hidden = new ArrayList<>();
    /** That of the tests' own command. */
    private Map<String, String> environment;
    /** The exit codes that are not 0, by a word of the command. */
    private final Map<String, Integer> exits = new HashMap<>();
    private boolean records = true;
    private int runs;

    @BeforeEach
    void describe() throws Exception {
        Repository repository = new Repository(directory);
        Files.write(directory.resolve("supercov"), new byte[] {1});
        repository.commit("first");
        build.directory = directory.toFile();
        build.state = directory.resolve("build/supercov").toFile();
        build.binary = "supercov";
        build.base = "main";
        build.property = "-P";
        build.tests = Arrays.asList("./gradlew", "test");
    }

    @Test
    void theTestsAreMeasuredAndTheRunIsShown() throws Exception {
        supercov().test();
        assertRan("-- ./gradlew test", "runs run_1");
        assertEquals(directory.resolve("build/supercov/run-id").toString(), environment.get("SUPERCOV_RUN_ID_FILE"));
        assertEquals(Words.quoted(directory.resolve("supercov").toString(), Platform.isWindows()), environment.get("SUPERCOV_LAUNCHER"));
        assertTrue(new File(environment.get("JAVA_HOME"), "bin").isDirectory(), environment.toString());
        assertFalse(environment.containsKey("SUPERCOV_MUTANTS"));
        assertFalse(environment.keySet().stream().anyMatch(name -> name.equalsIgnoreCase("PATH")), environment.toString());
    }

    @Test
    void aBuildWithoutAWrapperFindsTheCommandItWasStartedWith() throws Exception {
        build.commands = new File("/gradle/bin");
        build.environment.put("GRADLE_OPTS", "-Dx=1");
        build.mutants = true;
        supercov().test();
        String path = System.getenv().containsKey("Path") ? "Path" : "PATH";
        assertEquals(new File("/gradle/bin") + File.pathSeparator + System.getenv(path), environment.get(path));
        assertEquals("-Dx=1", environment.get("GRADLE_OPTS"));
        assertEquals("1", environment.get("SUPERCOV_MUTANTS"));
    }

    @Test
    void failingTestsAreReportedOnAndFailTheBuild() throws Exception {
        exits.put("--", 1);
        assertFails("The tests did not pass: ./gradlew test exited with 1.", () -> supercov().test());
        assertRan("-- ./gradlew test", "runs run_1");
        // What failed is never taken for an answer later.
        assertFails("The tests did not pass", () -> supercov().changes());
        assertRan("-- ./gradlew test", "runs run_2 gaps --diff main");
    }

    @Test
    void aCommandThatRecordedNothingFailsTheBuild() throws Exception {
        supercov().test();
        records = false;
        ran.clear();
        assertFails("No run was recorded: ./gradlew test exited with 0.", () -> supercov().test());
        assertRan("-- ./gradlew test");
    }

    @Test
    void theTestsRunAgainOnlyWhereSomethingChanged() throws Exception {
        supercov().changes();
        assertRan("-- ./gradlew test", "runs run_1 gaps --diff main");
        supercov().changes();
        assertRan("runs run_1 gaps --diff main");
        assertEquals(Arrays.asList("runs run_1 check --min-lines 0"), hidden);
        exits.put("check", 2);
        supercov().changes();
        assertRan("-- ./gradlew test", "runs run_2 gaps --diff main");
        exits.clear();
        build.tests = Arrays.asList("./gradlew", "check");
        supercov().changes();
        assertRan("-- ./gradlew check", "runs run_3 gaps --diff main");
    }

    @Test
    void aFloorOnTheChangedLinesFailsTheBuild() throws Exception {
        build.minChangedLines = "80%";
        assertFails("supercov.minChangedLines is a percentage", () -> supercov().changes());
        assertRan();
        build.minChangedLines = "80.5";
        supercov().changes();
        assertRan("-- ./gradlew test", "runs run_1 gaps --diff main", "runs run_1 check --diff main --min-lines 80.5");
        exits.put("80.5", 1);
        assertFails("The tests do not run 80.5% of the changed lines.", () -> supercov().changes());
        assertRan("runs run_1 gaps --diff main", "runs run_1 check --diff main --min-lines 80.5");
    }

    @Test
    void theMutantsCommandMeasuresForItself() throws Exception {
        supercov().mutants();
        assertRan("mutants --diff main -- ./gradlew test");
        build.failOn = "survived,no-coverage";
        exits.put("mutants", 1);
        assertFails("supercov mutants --diff main --fail-on survived,no-coverage -- ./gradlew test exited with 1.", () -> supercov().mutants());
        assertRan("mutants --diff main --fail-on survived,no-coverage -- ./gradlew test");
    }

    @Test
    void anyCommandCanBeRun() throws Exception {
        supercov().run(Arrays.asList("runs", "latest", "gaps"));
        assertRan("runs latest gaps");
    }

    @Test
    void aBaseThatIsNotHereIsSaidBeforeTheTestsRun() {
        build.base = "origin/main";
        assertFails("This change cannot be compared with origin/main", () -> supercov().changes());
        assertFails("-Psupercov.base=<branch>", () -> supercov().mutants());
        assertRan();
    }

    private Supercov supercov() throws IOException, InterruptedException {
        return new Supercov(build, (command, with, shown) -> {
            assertEquals(directory.resolve("supercov").toString(), command.get(0));
            String arguments = String.join(" ", command.subList(1, command.size()));
            (shown ? ran : hidden).add(arguments);
            boolean measured = arguments.startsWith("-- ");
            if (measured) {
                environment = with;
            }
            if (measured && records) {
                Files.write(new File(with.get("SUPERCOV_RUN_ID_FILE")).toPath(), ("run_" + ++runs + "\n").getBytes(UTF_8));
            }
            for (Map.Entry<String, Integer> exit : exits.entrySet()) {
                if (exit.getKey().equals("--") ? measured : arguments.contains(exit.getKey())) {
                    return exit.getValue();
                }
            }
            return 0;
        }, message -> { });
    }

    private void assertRan(String... commands) {
        assertEquals(Arrays.asList(commands), ran);
        ran.clear();
    }

    private static void assertFails(String message, Executable action) {
        String said = assertThrows(SupercovException.class, action).getMessage();
        assertTrue(said.contains(message), said);
    }
}
