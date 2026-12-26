package com.supercov.gradle;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.supercov.core.Repository;
import com.supercov.core.Words;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import org.gradle.testkit.runner.BuildResult;
import org.gradle.testkit.runner.GradleRunner;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;

/** Real builds, in which the plugin downloads Supercov and measures with it. */
class GradleTest {
    private static final String LATEST = "9.9.4";
    private static final String PLUGIN = "plugins { id 'com.supercov' version '" + System.getProperty("supercov.test.version") + "' }\n";
    private static final String REPOSITORY = "maven { url = uri('" + System.getProperty("supercov.test.repository") + "') }";

    @TempDir Path directory;
    private Repository repository;
    private String gradle = LATEST;

    /** The oldest version the plugin supports, the last of the one before, and the newest. */
    @ParameterizedTest
    @ValueSource(strings = {"7.6.6", "8.14.9", LATEST})
    void oneLineInTheSettingsFileIsEnough(String version) throws Exception {
        gradle = version;
        project(PLUGIN);
        String output = succeeds("clean", "supercovTest", "supercovChanges", "supercovMutants", "--configuration-cache", "--parallel");
        assertContains(output, "command: gradle test\n", "Lines      85.71% (6/7)", "Total       2",
            "Nothing changed since", "core/src/main/java/shop/Cart.java  1 line not executed",
            "mutants, on lines changed since main");
        output = succeeds("supercovChanges", "--configuration-cache");
        assertContains(output, "Nothing changed since", "core/src/main/java/shop/Cart.java  1 line not executed");
        assertFalse(output.contains(":core:test"), output);
    }

    /** The message names the command, and a build that only prints help is quick. */
    @ParameterizedTest
    @ValueSource(strings = {"7.6.6", "8.14.9", LATEST})
    void theConfigurationCacheKeepsNoAnswerForOtherOptions(String version) throws Exception {
        gradle = version;
        project(PLUGIN);
        for (String given : Arrays.asList(" -Pours=1 -Dmine=1", " -Pours=1 -Dmine=2", " -Pours=2 --offline", " -x :web:test --continue")) {
            List<String> arguments = new ArrayList<>(Arrays.asList("supercovTest", "--configuration-cache", "-Psupercov.testTasks=help -q"));
            arguments.addAll(Words.of(given));
            assertContains(fails(arguments.toArray(new String[0])), "No run was recorded: gradle help -q" + given + " exited with ");
        }
    }

    @Test
    void theConfigurationCacheIsReused() throws Exception {
        project(PLUGIN);
        String output = "";
        // Gradle's own client sets properties in the first builds.
        for (int build = 0; build < 3; build++) {
            output = succeeds("supercov", "--args=--version", "--configuration-cache");
        }
        assertContains(output, "Reusing configuration cache", "supercov " + System.getProperty("supercov.test.version"));
    }

    @Test
    void whatTheTestsAreGivenIsWhatThisBuildWasGiven() throws Exception {
        project(PLUGIN);
        assertContains(succeeds("supercovTest", "-Psupercov.testTasks=test --info", "-Pours=1", "-x", ":web:test"),
            "command: gradle test --info -Pours=1 -x :web:test\n", "Total       1");
    }

    @Test
    void theTestsRunWithTheLocaleTheyWereGiven() throws Exception {
        project(PLUGIN);
        write("core/src/test/java/shop/LocaleTest.java", "package shop;\n\n"
            + "class LocaleTest {\n    @org.junit.jupiter.api.Test void french() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(\"fr\", java.util.Locale.getDefault().getLanguage());\n    }\n}\n");
        assertContains(succeeds("supercovTest", "-Duser.language=fr"), "command: gradle test\n", "Total       3");
    }

    @Test
    void checkCanDependOnIt() throws Exception {
        project(PLUGIN);
        append("build.gradle", "tasks.register('check') { dependsOn 'supercovChanges', ':core:check', ':web:check' }\n");
        append("gradle.properties", "supercov.testTasks=check\norg.gradle.parallel=true\n");
        String output = succeeds("check", "--configuration-cache");
        assertContains(output, "Supercov is measuring this build already.", "1 line not executed");
        assertTrue(output.indexOf("> Task :web:test\n") < output.indexOf("> Task :supercovChanges"), output);
    }

    @Test
    void aFloorAndSurvivingMutantsFailTheBuild() throws Exception {
        project(PLUGIN);
        assertContains(fails("supercovChanges", "-Psupercov.minChangedLines=100"), "The tests do not run 100% of the changed lines.");
        assertContains(fails("supercovMutants", "-Psupercov.failOn=no-coverage"), "--fail-on no-coverage", "exited with 1");
        assertContains(succeeds("supercovChanges", "-Psupercov.minChangedLines=50"), "1/2  (floor 50%)");
        assertContains(fails("supercovChanges", "-Psupercov.minChangedLine=50"), "Supercov has no setting supercov.minChangedLine.");
        assertContains(fails("supercovChanges", "-Psupercov.base=origin/next"), "This change cannot be compared with origin/next");
    }

    @Test
    void failingTestsAreReportedOnAndFailTheBuild() throws Exception {
        project(PLUGIN);
        write("web/src/test/java/web/WrongTest.java", "package web;\n\n"
            + "class WrongTest {\n    @org.junit.jupiter.api.Test void wrong() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(\"Big\", Page.title(1));\n    }\n}\n");
        assertContains(fails("supercovTest"), "Failed      1", "Lines      ", "The tests did not pass: gradle test exited with 1.");
    }

    @Test
    void theRootBuildFileOrAnInitScriptWillDoToo() throws Exception {
        project("");
        String script = write("../supercov.init.gradle", "initscript {\n    repositories { " + REPOSITORY + " }\n"
            + "    dependencies { classpath 'com.supercov:supercov-gradle-plugin:" + System.getProperty("supercov.test.version") + "' }\n}\n"
            + "apply plugin: com.supercov.gradle.SupercovPlugin\n").normalize().toString();
        assertContains(succeeds("supercovTest", "--init-script", script, "--configuration-cache"),
            "command: gradle test --init-script " + script + "\n", "Total       2");
        write("build.gradle", PLUGIN);
        assertContains(succeeds("supercovTest"), "command: gradle test\n", "Total       2");
        // Both at once add the tasks once.
        assertContains(succeeds("supercovTest", "--init-script", script), "Total       2");
        write("core/build.gradle", PLUGIN);
        assertContains(fails("supercovTest"), "Apply com.supercov in the settings file, or in the root project's build file");
    }

    private void project(String plugin) throws Exception {
        // By its long name, which Windows's temporary directory may not have.
        directory = Files.createDirectory(directory.toRealPath().resolve("shop"));
        repository = new Repository(directory);
        write("settings.gradle", "pluginManagement { repositories { " + REPOSITORY + "; gradlePluginPortal() } }\n" + plugin
            + "rootProject.name = 'shop'\ninclude 'core', 'web'\n");
        write("build.gradle", "");
        String release = System.getProperty("supercov.test.release");
        write("gradle.properties", "supercov.base=main\n" + (release.isEmpty() ? "" : "supercov.downloadUrl=" + release + "\n")
            // The builds started here end soon after the tests do.
            + "org.gradle.daemon.idletimeout=20000\n");
        String module = "plugins { id 'java' }\nrepositories { mavenCentral() }\n"
            + "dependencies {\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.11.4'\n"
            + "    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n}\n"
            + "test { useJUnitPlatform() }\n";
        write("core/build.gradle", module);
        write("web/build.gradle", module + "dependencies { implementation project(':core') }\n");
        write(".gitignore", ".gradle/\nbuild/\n.supercov/\n");
        String cart = "package shop;\n\npublic class Cart {\n    public static int total(int[] prices) {\n        int total = 0;\n"
            + "        for (int price : prices) {\n            total += price;\n        }\n        return total;\n    }\n}\n";
        write("core/src/main/java/shop/Cart.java", cart);
        write("core/src/test/java/shop/CartTest.java", "package shop;\n\nclass CartTest {\n    @org.junit.jupiter.api.Test void adds() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(3, Cart.total(new int[] {1, 2}));\n    }\n}\n");
        write("web/src/main/java/web/Page.java", "package web;\n\npublic class Page {\n    public static String title(int total) {\n"
            + "        return total > 10 ? \"Big\" : \"Small\";\n    }\n}\n");
        write("web/src/test/java/web/PageTest.java", "package web;\n\nclass PageTest {\n    @org.junit.jupiter.api.Test void small() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(\"Small\", Page.title(shop.Cart.total(new int[] {1})));\n    }\n}\n");
        repository.commit("first");
        repository.git("checkout", "-q", "-b", "change");
        write("core/src/main/java/shop/Cart.java", cart.replace("+= price;", "+= price + 0;").replace("        return total;\n",
            "        if (total > 100) {\n            return total - 10;\n        }\n        return total;\n"));
        repository.commit("change");
    }

    private Path write(String file, String contents) throws IOException {
        Path path = directory.resolve(file);
        Files.createDirectories(path.getParent());
        return Files.write(path, contents.getBytes(UTF_8));
    }

    private void append(String file, String contents) throws IOException {
        write(file, new String(Files.readAllBytes(directory.resolve(file)), UTF_8) + contents);
    }

    private String succeeds(String... arguments) {
        return said(runner(arguments).build());
    }

    private String fails(String... arguments) {
        return said(runner(arguments).buildAndFail());
    }

    /** The same on every system: on Windows the test kit gives each build one option more. */
    private static String said(BuildResult result) {
        return result.getOutput().replace("\r\n", "\n").replace(" -Dorg.gradle.vfs.watch=false", "");
    }

    private GradleRunner runner(String... arguments) {
        // Without what CI says of its own run: the branch a pull request
        // merges into is not one of these projects'.
        Map<String, String> environment = new HashMap<>(System.getenv());
        environment.keySet().removeIf(name -> name.startsWith("GITHUB_") || name.startsWith("SUPERCOV_"));
        return GradleRunner.create().withGradleVersion(gradle).withProjectDir(directory.toFile()).withEnvironment(environment)
            .withArguments(arguments);
    }

    private static void assertContains(String output, String... expected) {
        for (String text : expected) {
            assertTrue(output.contains(text), () -> "No \"" + text + "\" in:\n" + output);
        }
    }
}
