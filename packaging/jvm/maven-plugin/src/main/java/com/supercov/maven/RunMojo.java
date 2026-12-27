package com.supercov.maven;

import com.supercov.core.Supercov;
import com.supercov.core.Words;
import java.io.IOException;
import org.apache.maven.plugins.annotations.Mojo;
import org.apache.maven.plugins.annotations.Parameter;

/** Runs any Supercov command. */
@Mojo(name = "run", aggregator = true, threadSafe = true)
public class RunMojo extends SupercovMojo {
    /** The command and its options, such as {@code runs latest gaps}. */
    @Parameter(property = "supercov.args", defaultValue = "--help")
    private String args;

    @Override
    void act(Supercov supercov) throws IOException, InterruptedException {
        supercov.run(Words.of(args));
    }
}
