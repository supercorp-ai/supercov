package com.supercov.maven;

import com.supercov.core.Build;
import com.supercov.core.Supercov;
import com.supercov.core.SupercovException;
import com.supercov.core.Words;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TreeSet;
import org.apache.maven.execution.MavenExecutionRequest;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.AbstractMojo;
import org.apache.maven.plugin.MojoExecutionException;
import org.apache.maven.plugin.MojoFailureException;
import org.apache.maven.plugins.annotations.Parameter;
import org.apache.maven.project.MavenProject;
import org.apache.maven.settings.Proxy;

/** A goal that runs Supercov, once for the whole build. */
abstract class SupercovMojo extends AbstractMojo {
    /** The goals that run the tests, with any options they take: {@code verify -Pslow}. */
    @Parameter(property = "supercov.testGoals", defaultValue = "test")
    private String testGoals;

    /** The branch or commit this change is compared with. The branch a pull request merges into, or main or master, where not given. */
    @Parameter(property = "supercov.base")
    private String base;

    /** The share of the changed lines, in percent, that the tests have to run. */
    @Parameter(property = "supercov.minChangedLines")
    private String minChangedLines;

    /** The kinds of mutants that fail the build, such as {@code survived,no-coverage}. */
    @Parameter(property = "supercov.failOn")
    private String failOn;

    /** A copy of Supercov on this machine, used in place of the one downloaded. */
    @Parameter(property = "supercov.binary")
    private String binary;

    /** Where to download Supercov from in place of GitHub: a mirror that has its archives. */
    @Parameter(property = "supercov.downloadUrl")
    private String downloadUrl;

    @Parameter(defaultValue = "${session}", readonly = true, required = true)
    private MavenSession session;

    @Parameter(defaultValue = "${project}", readonly = true, required = true)
    private MavenProject project;

    abstract void act(Supercov supercov) throws IOException, InterruptedException;

    @Override
    public void execute() throws MojoExecutionException, MojoFailureException {
        if (Supercov.isMeasuring()) {
            getLog().info("Supercov is measuring this build already.");
            return;
        }
        // A goal bound to a phase is asked of every module.
        if (!project.equals(session.getTopLevelProject())) {
            return;
        }
        try {
            act(new Supercov(describe(), this::process, message -> getLog().info(message)));
        } catch (SupercovException failure) {
            throw new MojoFailureException(failure.getMessage(), failure);
        } catch (IOException | InterruptedException error) {
            throw new MojoExecutionException("Supercov could not run: " + error.getMessage(), error);
        }
    }

    private Build describe() throws IOException {
        MavenExecutionRequest request = session.getRequest();
        Build build = new Build();
        build.directory = new File(session.getExecutionRootDirectory());
        build.state = new File(project.getBuild().getDirectory(), "supercov");
        build.cache = new File(session.getLocalRepository().getBasedir(), "com/supercov/supercov-cli");
        build.property = "-D";
        build.offline = request.isOffline();
        build.mutants = request.getGoals().stream().anyMatch(goal -> goal.contains("supercov") && goal.endsWith(":mutants"));
        build.base = base;
        build.minChangedLines = minChangedLines;
        build.failOn = failOn;
        build.binary = binary;
        build.downloadUrl = downloadUrl;
        Proxy proxy = session.getSettings().getActiveProxy();
        if (proxy != null) {
            build.proxyHost = proxy.getHost();
            build.proxyPort = proxy.getPort();
        }
        String home = System.getProperty("maven.home");
        build.tests = new ArrayList<>();
        if (new File(build.directory, Supercov.isWindows() ? "mvnw.cmd" : "mvnw").canExecute()) {
            build.tests.add("./mvnw");
        } else {
            build.tests.add("mvn");
            build.commands = home == null ? null : new File(home, "bin");
        }
        build.tests.addAll(Words.of(testGoals));
        build.tests.addAll(given(build.directory.toPath(), home));
        return build;
    }

    /** What this build was given on its command line that changes what the tests do. */
    private List<String> given(Path directory, String home) throws IOException {
        MavenExecutionRequest request = session.getRequest();
        List<String> given = new ArrayList<>();
        Set<String> kept = kept(directory);
        for (String name : new TreeSet<>(session.getUserProperties().stringPropertyNames())) {
            String property = "-D" + name + "=" + session.getUserProperties().getProperty(name);
            if (!name.startsWith("supercov.") && !kept.contains(property)) {
                given.add(property);
            }
        }
        List<String> profiles = new ArrayList<>(request.getActiveProfiles());
        profiles.removeAll(session.getSettings().getActiveProfiles());
        request.getInactiveProfiles().forEach(profile -> profiles.add("!" + profile));
        with(given, "-P", profiles);
        List<String> modules = new ArrayList<>(request.getSelectedProjects());
        request.getExcludedProjects().forEach(module -> modules.add("!" + module));
        with(given, "-pl", modules);
        String make = Objects.toString(request.getMakeBehavior(), "");
        flag(given, "-am", make.equals(MavenExecutionRequest.REACTOR_MAKE_UPSTREAM) || make.equals(MavenExecutionRequest.REACTOR_MAKE_BOTH));
        flag(given, "-amd", make.equals(MavenExecutionRequest.REACTOR_MAKE_DOWNSTREAM) || make.equals(MavenExecutionRequest.REACTOR_MAKE_BOTH));
        File user = new File(System.getProperty("user.home"), ".m2");
        file(given, "-f", request.getPom(), new File(directory.toFile(), "pom.xml"));
        file(given, "-s", request.getUserSettingsFile(), new File(user, "settings.xml"));
        file(given, "-gs", request.getGlobalSettingsFile(), new File(home, "conf/settings.xml"));
        file(given, "-t", request.getUserToolchainsFile(), new File(user, "toolchains.xml"));
        if (request.getDegreeOfConcurrency() > 1) {
            given.add("-T");
            given.add(String.valueOf(request.getDegreeOfConcurrency()));
        }
        flag(given, "-N", !request.isRecursive());
        flag(given, "-o", request.isOffline());
        flag(given, "-B", !request.isInteractiveMode());
        flag(given, "-q", request.getLoggingLevel() == MavenExecutionRequest.LOGGING_LEVEL_ERROR);
        flag(given, "-ntp", request.getTransferListener().getClass().getSimpleName().startsWith("Quiet"));
        flag(given, "-fae", MavenExecutionRequest.REACTOR_FAIL_AT_END.equals(request.getReactorFailureBehavior()));
        flag(given, "-fn", MavenExecutionRequest.REACTOR_FAIL_NEVER.equals(request.getReactorFailureBehavior()));
        return given;
    }

    /** What the build started here is given again without a word from this one. */
    private static Set<String> kept(Path directory) throws IOException {
        Set<String> kept = new HashSet<>(Words.of(Objects.toString(System.getenv("MAVEN_ARGS"), "")));
        Path config = directory.resolve(".mvn/maven.config");
        if (Files.exists(config)) {
            kept.addAll(Words.of(new String(Files.readAllBytes(config), StandardCharsets.UTF_8)));
        }
        return kept;
    }

    private static void with(List<String> given, String option, List<String> values) {
        if (!values.isEmpty()) {
            given.add(option);
            given.add(String.join(",", values));
        }
    }

    private static void flag(List<String> given, String option, boolean set) {
        if (set) {
            given.add(option);
        }
    }

    private static void file(List<String> given, String option, File file, File usual) {
        if (file != null && !file.equals(usual)) {
            given.add(option);
            given.add(file.getPath());
        }
    }

    private int process(List<String> command, Map<String, String> environment, boolean shown) throws IOException, InterruptedException {
        ProcessBuilder builder = new ProcessBuilder(command).directory(new File(session.getExecutionRootDirectory()));
        builder.environment().putAll(environment);
        Process process = builder.start();
        // Maven is told to stop alone where nobody pressed Ctrl-C, as in CI.
        Thread stop = new Thread(process::destroy);
        Runtime.getRuntime().addShutdownHook(stop);
        process.getOutputStream().close();
        Thread errors = new Thread(() -> copy(process.getErrorStream(), shown ? System.err : null));
        errors.start();
        copy(process.getInputStream(), shown ? System.out : null);
        errors.join();
        int exit = process.waitFor();
        Runtime.getRuntime().removeShutdownHook(stop);
        return exit;
    }

    private static void copy(InputStream from, OutputStream to) {
        byte[] buffer = new byte[1 << 13];
        try {
            for (int read = from.read(buffer); read >= 0; read = from.read(buffer)) {
                if (to != null) {
                    to.write(buffer, 0, read);
                    to.flush();
                }
            }
        } catch (IOException closed) {
            // The process is gone; its exit code says how it went.
        }
    }
}
