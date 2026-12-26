package com.supercov.core;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.io.IOException;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** A git repository the tests make. */
public final class Repository {
    public final Path directory;

    public Repository(Path directory) throws IOException, InterruptedException {
        this.directory = directory;
        git("init", "-q", "-b", "main");
    }

    public void commit(String message) throws IOException, InterruptedException {
        git("add", "-A");
        git("commit", "-q", "--allow-empty", "-m", message);
    }

    public void git(String... arguments) throws IOException, InterruptedException {
        List<String> command = new ArrayList<>(Arrays.asList("git", "-c", "user.name=t", "-c", "user.email=t@example.com",
            "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"));
        command.addAll(Arrays.asList(arguments));
        assertEquals(0, new ProcessBuilder(command).directory(directory.toFile()).inheritIO().start().waitFor(), command.toString());
    }
}
