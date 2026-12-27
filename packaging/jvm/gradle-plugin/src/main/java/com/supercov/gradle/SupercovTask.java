package com.supercov.gradle;

import com.supercov.core.Build;
import com.supercov.core.Supercov;
import com.supercov.core.Words;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.util.List;
import java.util.Map;
import javax.inject.Inject;
import org.gradle.api.DefaultTask;
import org.gradle.api.provider.Property;
import org.gradle.api.tasks.Internal;
import org.gradle.api.tasks.TaskAction;
import org.gradle.api.tasks.options.Option;
import org.gradle.process.ExecOperations;
import org.gradle.work.DisableCachingByDefault;

/** A task that runs Supercov. It has no declared output, so Gradle always runs it. */
@DisableCachingByDefault(because = SupercovTask.NOT_KEPT)
public abstract class SupercovTask extends DefaultTask {
    static final String NOT_KEPT = "Supercov itself keeps what it measured";

    @Internal
    public abstract Property<Build> getBuild();

    @Inject
    protected abstract ExecOperations getExecOperations();

    @TaskAction
    public void run() throws IOException, InterruptedException {
        if (Supercov.isMeasuring()) {
            getLogger().lifecycle("Supercov is measuring this build already.");
            return;
        }
        act(new Supercov(getBuild().get(), this::process, message -> getLogger().lifecycle(message)));
    }

    abstract void act(Supercov supercov) throws IOException, InterruptedException;

    private int process(List<String> command, Map<String, String> environment, boolean shown) {
        return getExecOperations().exec(process -> {
            process.setWorkingDir(getBuild().get().directory);
            process.setCommandLine(command);
            process.environment(environment);
            process.setIgnoreExitValue(true);
            if (!shown) {
                process.setStandardOutput(new ByteArrayOutputStream());
                process.setErrorOutput(new ByteArrayOutputStream());
            }
        }).getExitValue();
    }

    @DisableCachingByDefault(because = NOT_KEPT)
    public abstract static class Test extends SupercovTask {
        @Override
        void act(Supercov supercov) throws IOException, InterruptedException {
            supercov.test();
        }
    }

    @DisableCachingByDefault(because = NOT_KEPT)
    public abstract static class Changes extends SupercovTask {
        @Override
        void act(Supercov supercov) throws IOException, InterruptedException {
            supercov.changes();
        }
    }

    @DisableCachingByDefault(because = NOT_KEPT)
    public abstract static class Mutants extends SupercovTask {
        @Override
        void act(Supercov supercov) throws IOException, InterruptedException {
            supercov.mutants();
        }
    }

    @DisableCachingByDefault(because = NOT_KEPT)
    public abstract static class Command extends SupercovTask {
        private String arguments = "--help";

        @Option(option = "args", description = "The command and its options, such as \"runs latest gaps\".")
        public void setArguments(String arguments) {
            this.arguments = arguments;
        }

        @Internal
        public String getArguments() {
            return arguments;
        }

        @Override
        void act(Supercov supercov) throws IOException, InterruptedException {
            supercov.run(Words.of(arguments));
        }
    }
}
