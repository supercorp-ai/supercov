package com.supercov.maven;

import com.supercov.core.Supercov;
import java.io.IOException;
import org.apache.maven.plugins.annotations.Mojo;

/** Runs the tests and measures what each of them covers. */
@Mojo(name = "test", aggregator = true, threadSafe = true)
public class TestMojo extends SupercovMojo {
    @Override
    void act(Supercov supercov) throws IOException, InterruptedException {
        supercov.test();
    }
}
