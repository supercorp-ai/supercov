package com.supercov.core;

import java.io.File;
import java.util.Locale;

/** This machine, as Supercov's releases name it: {@code linux-x64-gnu}. */
final class Platform {
    private Platform() {}

    static String current() {
        return name(System.getProperty("os.name"), System.getProperty("os.arch"), isMusl());
    }

    static boolean isWindows() {
        return File.separatorChar == '\\';
    }

    /** Where the JVM that runs this build is. Java 8 names the JRE inside it. */
    static String javaHome() {
        File home = new File(System.getProperty("java.home"));
        return (home.getName().equals("jre") ? home.getParentFile() : home).getPath();
    }

    static String name(String system, String architecture, boolean musl) {
        String os = system.toLowerCase(Locale.ROOT);
        String processor = processor(architecture.toLowerCase(Locale.ROOT));
        if (processor != null && os.startsWith("mac")) {
            return "darwin-" + processor;
        }
        if (processor != null && os.startsWith("windows")) {
            return "win32-" + processor;
        }
        if (processor != null && os.startsWith("linux")) {
            return "linux-" + processor + (musl ? "-musl" : "-gnu");
        }
        throw new SupercovException("Supercov has no release for " + system + " on " + architecture
            + ". It runs on Linux, macOS and Windows, on x64 and ARM64.");
    }

    private static String processor(String architecture) {
        switch (architecture) {
            case "amd64":
            case "x86_64":
            case "x64":
                return "x64";
            case "aarch64":
            case "arm64":
                return "arm64";
            default:
                return null;
        }
    }

    /**
     * musl installs its loader under a name of its own. A glibc system may have
     * it too, and runs the musl release as well: that one needs no library.
     */
    private static boolean isMusl() {
        String[] libraries = new File("/lib").list();
        if (libraries != null) {
            for (String library : libraries) {
                if (library.startsWith("ld-musl-") || library.startsWith("libc.musl-")) {
                    return true;
                }
            }
        }
        return new File("/etc/alpine-release").exists();
    }
}
