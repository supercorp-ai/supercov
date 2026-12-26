package com.supercov.core;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;

/** The branch a change is compared with, for a build that does not name one. */
final class Base {
    /**
     * Where a CI service names the branch a pull request merges into: GitHub
     * Actions, GitLab CI, Jenkins, Azure Pipelines and Bitbucket Pipelines.
     */
    private static final List<String> TARGETS = Arrays.asList(
        "GITHUB_BASE_REF",
        "CI_MERGE_REQUEST_TARGET_BRANCH_NAME",
        "CHANGE_TARGET",
        "SYSTEM_PULLREQUEST_TARGETBRANCHNAME",
        "BITBUCKET_PR_DESTINATION_BRANCH");

    private Base() {}

    /** Null where nothing names one. */
    static String of(File directory, Map<String, String> environment) throws IOException, InterruptedException {
        for (String target : TARGETS) {
            String branch = environment.get(target);
            if (branch != null && !branch.isEmpty()) {
                return "origin/" + branch;
            }
        }
        // What the remote calls its default branch; a clone made for CI often
        // does not have it.
        String head = git(directory, "symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD");
        if (head != null) {
            return head;
        }
        for (String branch : Arrays.asList("origin/main", "origin/master", "main", "master")) {
            if (git(directory, "rev-parse", "--verify", "--quiet", branch + "^{commit}") != null) {
                return branch;
            }
        }
        return null;
    }

    /** The first line git prints, or null where it fails. */
    static String git(File directory, String... arguments) throws IOException, InterruptedException {
        List<String> command = new ArrayList<>(Arrays.asList("git"));
        command.addAll(Arrays.asList(arguments));
        // A warning of git's is no answer.
        File nowhere = new File(Platform.isWindows() ? "NUL" : "/dev/null");
        Process git = new ProcessBuilder(command).directory(directory).redirectError(nowhere).start();
        git.getOutputStream().close();
        try (BufferedReader output = new BufferedReader(new InputStreamReader(git.getInputStream(), StandardCharsets.UTF_8))) {
            String line = output.readLine();
            return git.waitFor() == 0 ? line : null;
        }
    }
}
