package com.supercov.core;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.net.URL;
import java.net.URLConnection;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Properties;
import java.util.function.Consumer;
import java.util.zip.GZIPInputStream;

/**
 * Supercov's own binary for this machine. The first task that needs it
 * downloads it, and every later build on the machine finds it in the cache.
 *
 * <p>The plugin carries the SHA-256 of each platform's archive of the release
 * it belongs to, so what it unpacks is what was released, wherever it came
 * from. The archives are not on Maven Central: eight of them are 100 MB a
 * release.
 */
class Binary {
    /** Milliseconds before each round of attempts: a server that failed is asked again. */
    int[] waits = {0, 1000, 2000, 4000};

    private final Build build;
    private final Properties release;
    private final Consumer<String> log;

    Binary(Build build, Properties release, Consumer<String> log) {
        this.build = build;
        this.release = release;
        this.log = log;
    }

    /** The release this plugin was built with: its version, and each archive's SHA-256. */
    static Properties release() throws IOException {
        Properties release = new Properties();
        try (InputStream file = Binary.class.getResourceAsStream("release.properties")) {
            release.load(file);
        }
        return release;
    }

    Path path() throws IOException, InterruptedException {
        if (build.binary != null) {
            Path given = build.directory.toPath().resolve(build.binary);
            if (!Files.isRegularFile(given)) {
                throw new SupercovException("supercov.binary is " + given + ", which is not a file.");
            }
            return given;
        }
        String version = release.getProperty("version");
        String platform = Platform.current();
        String name = Platform.isWindows() ? "supercov.exe" : "supercov";
        Path directory = build.cache.toPath().resolve(version).resolve(platform);
        Path binary = directory.resolve(name);
        if (Files.isRegularFile(binary)) {
            return binary;
        }
        if (build.offline) {
            throw new SupercovException("Supercov " + version + " is not on this machine yet, and this build is offline."
                + " Run the task once without --offline.");
        }
        Files.createDirectories(directory);
        // Both are made beside the binary and moved into place whole: another
        // build never finds half of one.
        Path archive = Files.createTempFile(directory, "download-", ".tgz");
        Path unpacked = Files.createTempFile(directory, "unpacked-", ".tmp");
        try {
            download(version, platform, archive);
            unpack(archive, name, unpacked);
            unpacked.toFile().setExecutable(true, false);
            place(unpacked, binary);
        } finally {
            Files.deleteIfExists(archive);
            Files.deleteIfExists(unpacked);
        }
        return binary;
    }

    private void download(String version, String platform, Path to) throws IOException, InterruptedException {
        String digest = release.getProperty(platform);
        List<String> failures = new ArrayList<>();
        log.accept("Downloading Supercov " + version + " for " + platform);
        for (int wait : waits) {
            Thread.sleep(wait);
            failures.clear();
            for (String source : sources(version, platform)) {
                String failure = fetch(source, digest, to);
                if (failure == null) {
                    return;
                }
                failures.add("  " + source + ": " + failure);
            }
        }
        throw new SupercovException("Could not download Supercov " + version + ":\n" + String.join("\n", failures)
            + "\nSet supercov.downloadUrl to a mirror that has the file, or supercov.binary to a copy of Supercov on this machine.");
    }

    /** The release on GitHub, then the same file on npm. */
    List<String> sources(String version, String platform) {
        String archive = "supercov-cli-" + platform + "-" + version + ".tgz";
        if (build.downloadUrl != null) {
            return Collections.singletonList(build.downloadUrl.replaceAll("/+$", "") + "/" + archive);
        }
        return Arrays.asList(
            "https://github.com/supercorp-ai/supercov/releases/download/v" + version + "/" + archive,
            "https://registry.npmjs.org/@supercov/cli-" + platform + "/-/cli-" + platform + "-" + version + ".tgz");
    }

    /** Null once {@code to} holds the archive whose digest was asked for, or why it does not. */
    private String fetch(String source, String digest, Path to) {
        try {
            URL url = new URL(source);
            URLConnection connection = build.proxyHost == null || isDirect(url.getHost())
                ? url.openConnection()
                : url.openConnection(new Proxy(Proxy.Type.HTTP, new InetSocketAddress(build.proxyHost, build.proxyPort)));
            connection.setConnectTimeout(30_000);
            connection.setReadTimeout(60_000);
            if (connection instanceof HttpURLConnection) {
                int status = ((HttpURLConnection) connection).getResponseCode();
                if (status != HttpURLConnection.HTTP_OK) {
                    return "HTTP " + status;
                }
            }
            try (InputStream body = connection.getInputStream()) {
                Files.copy(body, to, StandardCopyOption.REPLACE_EXISTING);
            }
            String got = sha256(to);
            return got.equals(digest) ? null : "its SHA-256 is " + got + ", not " + digest + ", so it was not used";
        } catch (IOException error) {
            return error.toString();
        }
    }

    private boolean isDirect(String host) {
        return build.directHosts != null && Arrays.stream(build.directHosts.split("\\|"))
            .anyMatch(pattern -> host.matches("(?i)" + pattern.trim().replace(".", "\\.").replace("*", ".*")));
    }

    private static String sha256(Path file) throws IOException {
        try (InputStream bytes = Files.newInputStream(file)) {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] buffer = new byte[1 << 16];
            for (int read = bytes.read(buffer); read >= 0; read = bytes.read(buffer)) {
                digest.update(buffer, 0, read);
            }
            StringBuilder hex = new StringBuilder();
            for (byte value : digest.digest()) {
                hex.append(String.format("%02x", value));
            }
            return hex.toString();
        } catch (NoSuchAlgorithmException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    /** The archives are npm packages: a gzipped tar with the binary at {@code package/bin/}. */
    private static void unpack(Path archive, String name, Path to) throws IOException {
        try (DataInputStream tar = new DataInputStream(new BufferedInputStream(new GZIPInputStream(Files.newInputStream(archive))))) {
            byte[] header = new byte[512];
            while (true) {
                tar.readFully(header);
                long size = Long.parseLong("0" + text(header, 124, 12), 8);
                boolean wanted = text(header, 0, 100).equals("package/bin/" + name);
                try (OutputStream file = wanted ? new BufferedOutputStream(Files.newOutputStream(to)) : null) {
                    byte[] block = new byte[512];
                    for (long left = size; left > 0; left -= block.length) {
                        tar.readFully(block);
                        if (wanted) {
                            file.write(block, 0, (int) Math.min(left, block.length));
                        }
                    }
                }
                if (wanted) {
                    return;
                }
            }
        } catch (EOFException end) {
            throw new IOException("There is no " + name + " in Supercov's archive.", end);
        }
    }

    private static String text(byte[] header, int start, int length) {
        String field = new String(header, start, length, StandardCharsets.UTF_8);
        int end = field.indexOf('\0');
        return (end < 0 ? field : field.substring(0, end)).trim();
    }

    private static void place(Path unpacked, Path binary) throws IOException {
        try {
            Files.move(unpacked, binary, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException error) {
            // Windows replaces no program that runs: another build placed it
            // first and uses it already.
            if (!Files.isRegularFile(binary)) {
                throw error;
            }
        }
    }
}
