package com.supercov.maven;

import com.supercov.core.Supercov;
import java.io.IOException;
import org.apache.maven.plugins.annotations.Mojo;

/** Reports which lines of this change no test runs. */
@Mojo(name = "changes", aggregator = true, threadSafe = true)
public class ChangesMojo extends SupercovMojo {
    @Override
    void act(Supercov supercov) throws IOException, InterruptedException {
        supercov.changes();
    }
}
