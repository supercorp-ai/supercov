package com.supercov.core;

import static java.nio.charset.StandardCharsets.UTF_8;
import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.stream.Collectors;
import java.util.stream.Stream;
import java.util.zip.GZIPOutputStream;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class BinaryTest {
    private static final String PLATFORM = Platform.current();
    private static final String NAME = Platform.isWindows() ? "supercov.exe" : "supercov";
    private static final byte[] PROGRAM = new String(new char[700]).replace('\0', 'x').getBytes(UTF_8);

    @TempDir Path directory;
    private HttpServer server;
    /** What each path answers, in turn; the last answer stays. */
    private final Map<String, List<byte[]>> answers = new HashMap<>();
    private final List<String> asked = new ArrayList<>();
    private final Build build = new Build();
    private final Properties release = new Properties();

    @BeforeEach
    void start() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            String path = exchange.getRequestURI().getPath();
            asked.add(path);
            List<byte[]> left = answers.getOrDefault(path, new ArrayList<>());
            byte[] body = left.isEmpty() ? null : left.size() > 1 ? left.remove(0) : left.get(0);
            exchange.sendResponseHeaders(body == null ? 503 : 200, body == null ? -1 : body.length);
            if (body != null) {
                exchange.getResponseBody().write(body);
            }
            exchange.close();
        });
        server.start();
        build.directory = directory.toFile();
        build.cache = directory.resolve("cache").toFile();
        build.downloadUrl = url("/mirror/");
        release.setProperty("version", "1.2.3");
    }

    @AfterEach
    void stop() {
        server.stop(0);
    }

    @Test
    void theBinaryIsDownloadedOnceAndCanBeRun() throws Exception {
        byte[] archive = archive("package/package.json", "{}", "package/bin/" + NAME, new String(PROGRAM, UTF_8));
        answer("/mirror/supercov-cli-" + PLATFORM + "-1.2.3.tgz", archive);
        expect(archive);
        Path binary = path();
        assertEquals(directory.resolve("cache/1.2.3").resolve(PLATFORM).resolve(NAME), binary);
        assertArrayEquals(PROGRAM, Files.readAllBytes(binary));
        assertTrue(Files.isExecutable(binary));
        assertEquals(Arrays.asList(NAME), files(binary.getParent()));
        assertEquals(1, asked.size());
        // Found again, and also where there is no network.
        build.offline = true;
        assertEquals(binary, path());
        assertEquals(1, asked.size());
    }

    @Test
    void whatWasNotReleasedIsNotUsed() throws Exception {
        byte[] archive = archive("package/bin/" + NAME, "changed");
        answer("/mirror/supercov-cli-" + PLATFORM + "-1.2.3.tgz", archive);
        expect(archive("package/bin/" + NAME, "released"));
        String message = assertThrows(SupercovException.class, this::path).getMessage();
        assertTrue(message.contains("its SHA-256 is " + sha256(archive) + ", not " + release.getProperty(PLATFORM)), message);
        assertTrue(message.contains("supercov.downloadUrl") && message.contains("supercov.binary"), message);
        assertEquals(Arrays.asList(), files(directory.resolve("cache/1.2.3").resolve(PLATFORM)));
    }

    /** One server fails, or serves something else; the next has the file. */
    @Test
    void theNextServerAndTheNextRoundAreTried() throws Exception {
        byte[] archive = archive("package/bin/" + NAME, "released");
        answer("/github", "a login page".getBytes(UTF_8));
        answer("/npm", null, archive);
        expect(archive);
        Binary binary = binary("/github", "/npm");
        assertEquals("released", new String(Files.readAllBytes(binary.path()), UTF_8));
        assertEquals(Arrays.asList("/github", "/npm", "/github", "/npm"), asked);
    }

    @Test
    void aReleaseIsOnGithubAndOnNpm() {
        build.downloadUrl = null;
        assertEquals(
            Arrays.asList(
                "https://github.com/supercorp-ai/supercov/releases/download/v1.2.3/supercov-cli-linux-x64-gnu-1.2.3.tgz",
                "https://registry.npmjs.org/@supercov/cli-linux-x64-gnu/-/cli-linux-x64-gnu-1.2.3.tgz"),
            new Binary(build, release, message -> { }).sources("1.2.3", "linux-x64-gnu"));
    }

    @Test
    void aMirrorMayBeADirectory() throws Exception {
        byte[] archive = archive("package/bin/" + NAME, "released");
        Files.write(directory.resolve("supercov-cli-" + PLATFORM + "-1.2.3.tgz"), archive);
        expect(archive);
        build.downloadUrl = directory.toUri().toString();
        assertEquals("released", new String(Files.readAllBytes(path()), UTF_8));
    }

    @Test
    void theProxyIsUsedButForTheHostsReachedWithoutIt() throws Exception {
        byte[] archive = archive("package/bin/" + NAME, "released");
        answer("/mirror/supercov-cli-" + PLATFORM + "-1.2.3.tgz", archive);
        expect(archive);
        // The server is the proxy, and the only one that knows this mirror.
        build.downloadUrl = "http://mirror.invalid/mirror";
        build.proxyHost = "127.0.0.1";
        build.proxyPort = server.getAddress().getPort();
        build.directHosts = "localhost|*.example.com";
        path();
        // The server is the mirror, and there is no such proxy.
        build.cache = directory.resolve("another").toFile();
        build.downloadUrl = url("/mirror");
        build.proxyHost = "proxy.invalid";
        assertThrows(SupercovException.class, this::path);
        build.directHosts = "localhost|127.0.*";
        path();
        assertEquals(2, asked.size());
    }

    @Test
    void anArchiveWithoutTheBinaryIsSaidToBeOne() throws Exception {
        byte[] archive = archive("package/package.json", "{}");
        answer("/mirror/supercov-cli-" + PLATFORM + "-1.2.3.tgz", archive);
        expect(archive);
        assertEquals("There is no " + NAME + " in Supercov's archive.", assertThrows(IOException.class, this::path).getMessage());
    }

    @Test
    void anOfflineBuildSaysWhatItNeeds() {
        build.offline = true;
        String message = assertThrows(SupercovException.class, this::path).getMessage();
        assertTrue(message.contains("offline"), message);
        assertEquals(Arrays.asList(), asked);
    }

    @Test
    void aGivenBinaryIsUsedFromTheProjectsDirectory() throws Exception {
        build.binary = "tools/supercov";
        assertThrows(SupercovException.class, this::path);
        Files.createDirectories(directory.resolve("tools"));
        Files.write(directory.resolve("tools/supercov"), PROGRAM);
        assertEquals(directory.resolve("tools/supercov"), path());
        assertEquals(Arrays.asList(), asked);
    }

    private Path path() throws IOException, InterruptedException {
        return binary().path();
    }

    private Binary binary(String... sources) {
        Binary binary = new Binary(build, release, message -> { }) {
            @Override
            List<String> sources(String version, String platform) {
                return sources.length == 0
                    ? super.sources(version, platform)
                    : Stream.of(sources).map(source -> url(source)).collect(Collectors.toList());
            }
        };
        binary.waits = new int[] {0, 1};
        return binary;
    }

    private String url(String path) {
        return "http://127.0.0.1:" + server.getAddress().getPort() + path;
    }

    private void answer(String path, byte[]... bodies) {
        answers.put(path, new ArrayList<>(Arrays.asList(bodies)));
    }

    private void expect(byte[] archive) throws Exception {
        release.setProperty(PLATFORM, sha256(archive));
    }

    private static String sha256(byte[] bytes) throws Exception {
        StringBuilder hex = new StringBuilder();
        for (byte value : MessageDigest.getInstance("SHA-256").digest(bytes)) {
            hex.append(String.format("%02x", value));
        }
        return hex.toString();
    }

    private static List<String> files(Path directory) throws IOException {
        try (Stream<Path> files = Files.list(directory)) {
            return files.map(file -> file.getFileName().toString()).collect(Collectors.toList());
        }
    }

    /** A gzipped tar of the files given by name and contents. */
    private static byte[] archive(String... files) throws IOException {
        ByteArrayOutputStream archive = new ByteArrayOutputStream();
        try (OutputStream tar = new GZIPOutputStream(archive)) {
            for (int file = 0; file < files.length; file += 2) {
                byte[] contents = files[file + 1].getBytes(UTF_8);
                byte[] header = new byte[512];
                System.arraycopy(files[file].getBytes(UTF_8), 0, header, 0, files[file].length());
                byte[] size = String.format("%011o", contents.length).getBytes(UTF_8);
                System.arraycopy(size, 0, header, 124, size.length);
                tar.write(header);
                tar.write(Arrays.copyOf(contents, (contents.length + 511) / 512 * 512));
            }
            tar.write(new byte[1024]);
        }
        return archive.toByteArray();
    }
}
