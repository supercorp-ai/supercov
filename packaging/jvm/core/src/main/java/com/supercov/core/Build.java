package com.supercov.core;

import java.io.File;
import java.io.Serializable;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** What a plugin says of the build it runs in. Gradle keeps it in its configuration cache. */
public final class Build implements Serializable {
    private static final long serialVersionUID = 1L;

    /** The build's root: Supercov measures from here. */
    public File directory;
    /** Where the last run's id is kept between tasks, in the build's own output. */
    public File state;
    /** Where the binary is kept, for every build on the machine. */
    public File cache;
    /** The command that runs the tests, such as {@code ./gradlew test}. */
    public List<String> tests;
    /** Where the build tool's own command is, for a build without a wrapper; null with one. */
    public File commands;
    /** What the build tool's own processes are to find in their environment. */
    public Map<String, String> environment = new HashMap<>();
    /** How the build tool is given a property: {@code -P} or {@code -D}. */
    public String property;
    /** Whether the mutants are asked for too, so that one run of the tests serves them as well. */
    public boolean mutants;
    public boolean offline;

    /** The settings, null where not given. */
    public String base;
    public String minChangedLines;
    public String failOn;
    public String binary;
    public String downloadUrl;
    /** The proxy the build tool is set up with, where the JVM does not know it. */
    public String proxyHost;
    public int proxyPort;
    /** The hosts reached without that proxy, as Maven's settings write them: {@code localhost|*.example.com}. */
    public String directHosts;
}
