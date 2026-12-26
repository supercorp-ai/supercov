package com.supercov.maven;

import com.supercov.core.Supercov;
import java.io.IOException;
import org.apache.maven.plugins.annotations.Mojo;

/** Reports which small changes to the code of this change no test notices. */
@Mojo(name = "mutants", aggregator = true, threadSafe = true)
public class MutantsMojo extends SupercovMojo {
    @Override
    void act(Supercov supercov) throws IOException, InterruptedException {
        supercov.mutants();
    }
}
