package com.supercov.gradle;

import com.supercov.core.Build;
import com.supercov.core.Supercov;
import com.supercov.core.Words;
import java.io.File;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.Callable;
import org.gradle.StartParameter;
import org.gradle.api.GradleException;
import org.gradle.api.Plugin;
import org.gradle.api.Project;
import org.gradle.api.Task;
import org.gradle.api.initialization.Settings;
import org.gradle.api.invocation.Gradle;
import org.gradle.api.plugins.PluginAware;
import org.gradle.api.provider.ProviderFactory;
import org.gradle.util.GradleVersion;

/**
 * Adds Supercov's tasks to the root project. One line in the settings file
 * applies it; so does one in the root project's build file, or in an init
 * script, which adds it to every build on a machine and changes none of them.
 */
public class SupercovPlugin implements Plugin<PluginAware> {
    private static final String TEST = "supercovTest";
    private static final String CHANGES = "supercovChanges";
    private static final String MUTANTS = "supercovMutants";
    private static final List<String> SETTINGS = Arrays.asList("supercov.base", "supercov.binary", "supercov.downloadUrl",
        "supercov.failOn", "supercov.minChangedLines", "supercov.testTasks");
    private static final List<String> LOCALE = Arrays.asList("file.encoding", "user.country", "user.language", "user.variant");

    @Override
    public void apply(PluginAware target) {
        if (target instanceof Settings) {
            ((Settings) target).getGradle().rootProject(SupercovPlugin::register);
        } else if (target instanceof Gradle) {
            // Once the build has had its say: one with the plugin keeps its own.
            ((Gradle) target).rootProject(root -> root.afterEvaluate(SupercovPlugin::register));
        } else if (target instanceof Project && ((Project) target).getParent() == null) {
            register((Project) target);
        } else {
            throw new GradleException("Apply com.supercov in the settings file, or in the root project's build file:"
                + " it measures the whole build from there.");
        }
    }

    private static void register(Project root) {
        if (root.getTasks().getNames().contains(TEST)) {
            return;
        }
        add(root, TEST, SupercovTask.Test.class,
            "Runs the tests and measures what each of them covers.");
        add(root, CHANGES, SupercovTask.Changes.class,
            "Reports which lines of this change no test runs.", TEST);
        add(root, MUTANTS, SupercovTask.Mutants.class,
            "Reports which small changes to the code of this change no test notices.", TEST, CHANGES);
        add(root, "supercov", SupercovTask.Command.class,
            "Runs any Supercov command, given with --args.", TEST, CHANGES, MUTANTS);
    }

    private static void add(Project root, String name, Class<? extends SupercovTask> type, String description, String... after) {
        root.getTasks().register(name, type, task -> {
            task.setGroup("verification");
            task.setDescription(description);
            // Asked only where the task runs, not where one is listed.
            task.getBuild().set(root.provider(() -> describe(root)));
            task.mustRunAfter((Object[]) after);
            task.mustRunAfter((Callable<Set<Task>>) () -> others(root));
        });
    }

    /**
     * What else this build runs, which Supercov waits for: it copies the
     * project, so nothing may write to it meanwhile, and {@code ./gradlew
     * clean supercovTest} runs both at once where the configuration cache is
     * on. What waits for Supercov itself is left out, as {@code check} may.
     */
    private static Set<Task> others(Project root) {
        Map<Task, Boolean> waiting = new HashMap<>();
        for (String asked : root.getGradle().getStartParameter().getTaskNames()) {
            String name = asked.substring(asked.lastIndexOf(':') + 1);
            for (Project project : root.getAllprojects()) {
                if (project.getTasks().getNames().contains(name)) {
                    waits(project.getTasks().getByName(name), waiting);
                }
            }
        }
        waiting.values().removeIf(waits -> waits);
        return waiting.keySet();
    }

    /** Whether {@code task} needs one of Supercov's, asked of it and of all it needs. */
    private static boolean waits(Task task, Map<Task, Boolean> waiting) {
        if (task instanceof SupercovTask) {
            return true;
        }
        Boolean known = waiting.putIfAbsent(task, false);
        if (known != null) {
            return known;
        }
        boolean waits = false;
        for (Task needed : task.getTaskDependencies().getDependencies(task)) {
            waits |= waits(needed, waiting);
        }
        waiting.put(task, waits);
        return waits;
    }

    private static Build describe(Project root) {
        Gradle gradle = root.getGradle();
        StartParameter asked = gradle.getStartParameter();
        Build build = new Build();
        build.directory = root.getProjectDir();
        build.state = root.getLayout().getBuildDirectory().dir("supercov").get().getAsFile();
        build.cache = new File(gradle.getGradleUserHomeDir(), "caches/supercov");
        build.property = "-P";
        build.offline = asked.isOffline();
        build.mutants = asked.getTaskNames().stream().anyMatch(name -> name.endsWith(MUTANTS));
        Map<String, String> settings = settings(root);
        build.base = settings.get("supercov.base");
        build.minChangedLines = settings.get("supercov.minChangedLines");
        build.failOn = settings.get("supercov.failOn");
        build.binary = settings.get("supercov.binary");
        build.downloadUrl = settings.get("supercov.downloadUrl");
        build.tests = new ArrayList<>();
        if (new File(build.directory, Supercov.isWindows() ? "gradlew.bat" : "gradlew").canExecute()) {
            build.tests.add("./gradlew");
        } else {
            build.tests.add("gradle");
            build.commands = new File(gradle.getGradleHomeDir(), "bin");
        }
        build.tests.addAll(Words.of(Objects.toString(settings.get("supercov.testTasks"), "test")));
        build.tests.addAll(given(asked));
        // The build started here finds what this one has, wherever it was
        // given: `-g`, say, or an IDE's own settings.
        build.environment.put("GRADLE_USER_HOME", gradle.getGradleUserHomeDir().getPath());
        build.environment.put("GRADLE_OPTS", options(asked));
        // Read so that the configuration cache keeps no answer for other
        // properties: it does not see that the command line's were read.
        root.getProviders().systemPropertiesPrefixedBy("").get();
        return build;
    }

    /** The settings, which are properties: given with {@code -P}, or kept in {@code gradle.properties}. */
    private static Map<String, String> settings(Project root) {
        ProviderFactory providers = root.getProviders();
        // One with a typo would leave a limit unchecked without a word.
        // Gradle lists them since 8.0.
        if (GradleVersion.current().compareTo(GradleVersion.version("8.0")) >= 0) {
            for (String name : providers.gradlePropertiesPrefixedBy("supercov.").get().keySet()) {
                if (!SETTINGS.contains(name)) {
                    throw new GradleException("Supercov has no setting " + name + ". It has " + String.join(", ", SETTINGS) + ".");
                }
            }
        }
        Map<String, String> settings = new HashMap<>();
        for (String name : SETTINGS) {
            settings.put(name, providers.gradleProperty(name).getOrNull());
        }
        return settings;
    }

    /**
     * The locale and the encoding, which Gradle's client gives every build as
     * if they came from the command line. They may have, and the tests run
     * with them, so the build started here gets them too, out of the command
     * that Supercov records.
     */
    private static String options(StartParameter asked) {
        StringBuilder options = new StringBuilder(Objects.toString(System.getenv("GRADLE_OPTS"), ""));
        for (String name : LOCALE) {
            String value = asked.getSystemPropertiesArgs().get(name);
            if (value != null) {
                options.append(" -D").append(name).append('=').append(value);
            }
        }
        return options.toString().trim();
    }

    /** What this build was given on its command line that changes what the tests do. */
    private static List<String> given(StartParameter asked) {
        List<String> given = new ArrayList<>();
        for (Map.Entry<String, String> property : asked.getProjectProperties().entrySet()) {
            if (!property.getKey().startsWith("supercov.")) {
                given.add("-P" + property.getKey() + "=" + property.getValue());
            }
        }
        for (Map.Entry<String, String> property : asked.getSystemPropertiesArgs().entrySet()) {
            if (!LOCALE.contains(property.getKey())) {
                given.add("-D" + property.getKey() + "=" + property.getValue());
            }
        }
        for (File build : asked.getIncludedBuilds()) {
            given.add("--include-build");
            given.add(build.getPath());
        }
        for (File script : asked.getInitScripts()) {
            given.add("--init-script");
            given.add(script.getPath());
        }
        for (String task : asked.getExcludedTaskNames()) {
            given.add("-x");
            given.add(task);
        }
        if (asked.isOffline()) {
            given.add("--offline");
        }
        if (asked.isContinueOnFailure()) {
            given.add("--continue");
        }
        return given;
    }
}
