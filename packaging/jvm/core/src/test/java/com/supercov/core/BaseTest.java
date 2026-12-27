package com.supercov.core;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;

import java.io.IOException;
import java.nio.file.Path;
import java.util.Collections;
import java.util.HashMap;
import java.util.Map;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class BaseTest {
    @TempDir Path directory;

    @Test
    void aPullRequestIsComparedWithTheBranchItMergesInto() throws Exception {
        for (String target : new String[] {"GITHUB_BASE_REF", "CI_MERGE_REQUEST_TARGET_BRANCH_NAME", "CHANGE_TARGET",
            "SYSTEM_PULLREQUEST_TARGETBRANCHNAME", "BITBUCKET_PR_DESTINATION_BRANCH"}) {
            assertEquals("origin/release/2", base(Collections.singletonMap(target, "release/2")), target);
        }
    }

    @Test
    void elsewhereItIsTheRemotesDefaultBranchOrMainOrMaster() throws Exception {
        // Not a repository, and one with no branch of such a name.
        assertNull(base(Collections.emptyMap()));
        Repository repository = new Repository(directory);
        repository.commit("first");
        repository.git("checkout", "-q", "-b", "change");
        repository.git("branch", "-m", "main", "trunk");
        assertNull(base(Collections.emptyMap()));
        repository.git("branch", "master");
        assertEquals("master", base(Collections.emptyMap()));
        repository.git("branch", "main");
        assertEquals("main", base(Collections.emptyMap()));
        repository.git("update-ref", "refs/remotes/origin/master", "HEAD");
        assertEquals("origin/master", base(Collections.emptyMap()));
        repository.git("update-ref", "refs/remotes/origin/main", "HEAD");
        assertEquals("origin/main", base(Collections.emptyMap()));
        repository.git("update-ref", "refs/remotes/origin/develop", "HEAD");
        repository.git("symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/develop");
        // Git warns of this one, and answers all the same.
        repository.git("config", "core.fsyncObjectFiles", "true");
        assertEquals("origin/develop", base(Collections.emptyMap()));
        // GitHub leaves the variable empty where there is no pull request.
        Map<String, String> push = new HashMap<>();
        push.put("GITHUB_BASE_REF", "");
        assertEquals("origin/develop", base(push));
    }

    private String base(Map<String, String> environment) throws IOException, InterruptedException {
        return Base.of(directory.toFile(), environment);
    }
}
