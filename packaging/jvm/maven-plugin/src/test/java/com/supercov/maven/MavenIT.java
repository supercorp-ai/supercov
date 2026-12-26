package com.supercov.maven;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.supercov.core.Repository;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;

/** Real builds, in which the plugin downloads Supercov and measures with it. */
class MavenIT {
    private static final String LATEST = "3.10.3";
    private static final String VERSION = System.getProperty("supercov.test.version");
    /** Whether they download this version's release, as every other build does, or its archive in packaging/jvm/build. */
    private static final boolean RELEASED = Boolean.getBoolean("released");
    private static final String REPOSITORY = "-Dmaven.repo.local=" + System.getProperty("supercov.test.repository");
    private static final String PLUGIN = "<groupId>com.supercov</groupId><artifactId>supercov-maven-plugin</artifactId><version>" + VERSION + "</version>";

    @TempDir Path directory;
    private String maven = LATEST;

    /** The oldest Maven the plugin supports, the newest, and the next. */
    @ParameterizedTest
    @ValueSource(strings = {"3.6.3", LATEST, "4.0.0-rc-7"})
    void oneEntryInThePomIsEnough(String version) throws Exception {
        maven = version;
        project("<plugin>" + PLUGIN + "</plugin>");
        String output = run(0, "clean", "supercov:test", "supercov:changes", "supercov:mutants");
        assertContains(output, "command: mvn test " + REPOSITORY + " -B -ntp\n", "Lines      83.33% (5/6)", "Total       2",
            "Nothing changed since", "core/src/main/java/shop/Cart.java  1 line not executed",
            "mutants, on lines changed since main");
        // Maven 4 marks what a plugin prints; Supercov's reports are as they are.
        assertContains(output, "\nCoverage\n");
        assertTrue(output.indexOf(":test (default-cli)") < output.indexOf("[supercov] detected a Maven project"), output);
    }

    @Test
    void withoutAnEntryTheGoalIsGivenItsFullName() throws Exception {
        project("");
        String goal = "com.supercov:supercov-maven-plugin:" + VERSION + ":";
        assertContains(run(0, goal + "test"), "Total       2");
        assertContains(run(0, goal + "run", "-Dsupercov.args=--version"), "supercov " + VERSION);
        assertContains(run(0, goal + "help"), "supercov:changes", "supercov:mutants", "supercov:test");
    }

    @ParameterizedTest
    @ValueSource(strings = {"3.6.3", LATEST, "4.0.0-rc-7"})
    void whatTheTestsAreGivenIsWhatThisBuildWasGiven(String version) throws Exception {
        maven = version;
        project("<plugin>" + PLUGIN + "</plugin>");
        write(".mvn/maven.config", "-Dkept=1\n-Dchanged=1\n");
        write("settings.xml", "<settings/>");
        assertContains(
            run(0, "supercov:test", "-Dsupercov.testGoals=verify -DskipITs", "-Dchanged=2", "-D", "words=a b", "-Pfast,!slow", "-pl", "core", "-am",
                "-T", "2", "-fae", "-s", "settings.xml"),
            "command: mvn verify -DskipITs -Dchanged=2 " + REPOSITORY + " -Dwords=a b -P fast,!slow -pl core -am -s "
                + directory.resolve("settings.xml") + " -T 2 -B -ntp -fae\n",
            "Total       1");
    }

    /** Asked of every module, and of the build that Supercov starts. */
    @Test
    void aGoalBoundToAPhaseRunsOnce() throws Exception {
        project("<plugin>" + PLUGIN + "<executions><execution><phase>verify</phase><goals><goal>test</goal></goals></execution></executions>"
            + "<configuration><testGoals>verify</testGoals></configuration></plugin>");
        String output = run(0, "verify");
        assertContains(output, "Supercov is measuring this build already.", "command: mvn verify");
        assertEquals(output.indexOf("  Total       2"), output.lastIndexOf("  Total       2"), output);
    }

    @Test
    void failingTestsAFloorAndSurvivingMutantsFailTheBuild() throws Exception {
        project("<plugin>" + PLUGIN + "</plugin>");
        assertContains(run(1, "supercov:changes", "-Dsupercov.minChangedLines=100"), "The tests do not run 100% of the changed lines.");
        assertContains(run(0, "supercov:changes", "-Dsupercov.minChangedLines=50"), "1/2  (floor 50%)");
        assertContains(run(1, "supercov:mutants", "-Dsupercov.failOn=no-coverage"), "--fail-on no-coverage", "exited with 1");
        assertContains(run(1, "supercov:changes", "-Dsupercov.minChangedLine=50"), "Supercov has no setting supercov.minChangedLine.");
        assertContains(run(1, "supercov:changes", "-Dsupercov.base=origin/next"), "This change cannot be compared with origin/next");
        write("web/src/test/java/web/WrongTest.java", "package web;\n\n"
            + "class WrongTest {\n    @org.junit.jupiter.api.Test void wrong() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(\"Big\", Page.title(1));\n    }\n}\n");
        assertContains(run(1, "supercov:test"), "Failed      1", "The tests did not pass: mvn test");
    }

    private void project(String plugin) throws Exception {
        // By its long name, which Windows's temporary directory may not have.
        directory = Files.createDirectory(directory.toRealPath().resolve("shop"));
        Repository repository = new Repository(directory);
        write("pom.xml", "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n<modelVersion>4.0.0</modelVersion>\n"
            + "<groupId>shop</groupId><artifactId>shop</artifactId><version>1</version><packaging>pom</packaging>\n"
            + "<modules><module>core</module><module>web</module></modules>\n"
            + "<properties><maven.compiler.release>8</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>"
            + "<supercov.base>main</supercov.base>" + (RELEASED ? "" : "<supercov.downloadUrl>" + Paths.get("../build/release").toUri() + "</supercov.downloadUrl>")
            + "</properties>\n"
            + "<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.14.5</version><scope>test</scope></dependency></dependencies>\n"
            + "<build><pluginManagement><plugins>\n"
            // The last that run in Maven 3.6.3.
            + managed("clean", "3.4.0") + managed("resources", "3.3.1") + managed("compiler", "3.14.0") + managed("surefire", "3.5.4") + managed("jar", "3.4.2")
            + "</plugins></pluginManagement><plugins>" + plugin + "</plugins></build>\n"
            + "<profiles><profile><id>fast</id></profile><profile><id>slow</id></profile></profiles>\n</project>\n");
        module("core", "");
        module("web", "<dependencies><dependency><groupId>shop</groupId><artifactId>core</artifactId><version>1</version></dependency></dependencies>");
        write(".gitignore", "target/\n.supercov/\n");
        String cart = "package shop;\n\npublic class Cart {\n    public static int total(int[] prices) {\n        int total = 0;\n"
            + "        for (int price : prices) {\n            total += price;\n        }\n        return total;\n    }\n}\n";
        write("core/src/main/java/shop/Cart.java", cart);
        write("core/src/test/java/shop/CartTest.java", "package shop;\n\nclass CartTest {\n    @org.junit.jupiter.api.Test void adds() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(3, Cart.total(new int[] {1, 2}));\n    }\n}\n");
        write("web/src/main/java/web/Page.java", "package web;\n\npublic class Page {\n"
            + "    public static String title(int total) { return total > 10 ? \"Big\" : \"Small\"; }\n}\n");
        write("web/src/test/java/web/PageTest.java", "package web;\n\nclass PageTest {\n    @org.junit.jupiter.api.Test void small() {\n"
            + "        org.junit.jupiter.api.Assertions.assertEquals(\"Small\", Page.title(shop.Cart.total(new int[] {1})));\n    }\n}\n");
        repository.commit("first");
        repository.git("checkout", "-q", "-b", "change");
        write("core/src/main/java/shop/Cart.java", cart.replace("+= price;", "+= price + 0;").replace("        return total;\n",
            "        if (total > 100) {\n            return total - 10;\n        }\n        return total;\n"));
        repository.commit("change");
    }

    private static String managed(String plugin, String version) {
        return "<plugin><artifactId>maven-" + plugin + "-plugin</artifactId><version>" + version + "</version></plugin>\n";
    }

    private void module(String name, String dependencies) throws IOException {
        write(name + "/pom.xml", "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n<modelVersion>4.0.0</modelVersion>\n"
            + "<parent><groupId>shop</groupId><artifactId>shop</artifactId><version>1</version></parent>\n<artifactId>" + name + "</artifactId>\n"
            + dependencies + "\n</project>\n");
    }

    private void write(String file, String contents) throws IOException {
        Path path = directory.resolve(file);
        Files.createDirectories(path.getParent());
        Files.write(path, contents.getBytes(UTF_8));
    }

    private String run(int exit, String... arguments) throws Exception {
        boolean windows = File.separatorChar == '\\';
        List<String> command = new ArrayList<>(Arrays.asList(
            Paths.get("target/maven/apache-maven-" + maven + "/bin/mvn" + (windows ? ".cmd" : "")).toAbsolutePath().toString(), "-B", "-ntp", REPOSITORY));
        command.addAll(Arrays.asList(arguments));
        ProcessBuilder builder = new ProcessBuilder(command).directory(directory.toFile()).redirectErrorStream(true);
        // Without what CI says of its own run: the branch a pull request
        // merges into is not one of these projects'.
        builder.environment().keySet().removeIf(name -> name.startsWith("GITHUB_") || name.startsWith("SUPERCOV_"));
        // What it says, the tests' build is told by it too, and not by its
        // command. GitHub's setup-java has it say -ntp.
        builder.environment().merge("MAVEN_ARGS", "-Dsaid=1 -ntp", (given, more) -> given + " " + more);
        Process process = builder.start();
        process.getOutputStream().close();
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        try (InputStream from = process.getInputStream()) {
            byte[] buffer = new byte[1 << 13];
            for (int read = from.read(buffer); read >= 0; read = from.read(buffer)) {
                output.write(buffer, 0, read);
            }
        }
        String said = new String(output.toByteArray(), UTF_8).replace("\r\n", "\n");
        assertEquals(exit, process.waitFor(), said);
        return said;
    }

    private static void assertContains(String output, String... expected) {
        for (String text : expected) {
            assertTrue(output.contains(text), () -> "No \"" + text + "\" in:\n" + output);
        }
    }
}
