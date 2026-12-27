import 'dart:async';
import 'dart:ffi' show Abi;
import 'dart:io';
import 'dart:typed_data';

class _Problem implements Exception {
  _Problem(this.message);

  final String message;
}

/// Finds the release of Supercov that was built for this machine, keeps its
/// program in the user's cache, and runs that. The cache is the one that
/// `go run github.com/supercorp-ai/supercov/cmd/supercov` has.
class Launcher {
  Launcher(
    this.version, {
    this.downloads =
        'https://github.com/supercorp-ai/supercov/releases/download',
    this.waits = const [1, 2, 4],
  });

  /// Answers that say nothing about the release itself.
  static const _passing = {0, 408, 429, 500, 502, 503, 504};

  final String version;

  /// Where releases are downloaded.
  final String downloads;

  /// The seconds between one attempt and the next.
  final List<num> waits;

  Future<int> run(List<String> arguments) async {
    try {
      return await _started(await _program(), arguments);
    } on _Problem catch (problem) {
      stderr.writeln('supercov: ${problem.message}');
      return 1;
    }
  }

  Future<int> _started(String program, List<String> arguments) async {
    // The commands Supercov prints can be pasted back into this shell: one
    // activated for the user runs by its own name.
    final activated = Platform.script.path.contains('/global_packages/');
    // Ctrl-C is Supercov's to answer; it reaches both of us. What is sent to
    // this process alone is handed on.
    final Process process;
    final signals = [ProcessSignal.sigint.watch().listen((_) {})];
    try {
      process = await Process.start(
        program,
        arguments,
        environment: activated ? null : {'SUPERCOV_LAUNCHER': 'dart'},
        mode: ProcessStartMode.inheritStdio,
      );
    } on ProcessException catch (error) {
      throw _Problem('$program does not start: ${error.message}');
    }
    if (!Platform.isWindows) {
      for (final signal in [ProcessSignal.sigterm, ProcessSignal.sighup]) {
        signals.add(signal.watch().listen(process.kill));
      }
    }
    final code = await process.exitCode;
    for (final signal in signals) {
      await signal.cancel();
    }
    // One that a signal ended has its number below zero.
    return code < 0 && !Platform.isWindows ? 128 - code : code;
  }

  /// Where the program of this version is, fetched where it is not there yet.
  Future<String> _program() async {
    final name = Platform.isWindows ? 'supercov.exe' : 'supercov';
    final directory = Directory('${_cache()}/supercov/bin/$version');
    final program = File('${directory.path}/$name');
    if (program.existsSync()) return program.path;
    final platform = _platform();
    final archive = 'supercov-cli-$platform-$version.tgz';
    stderr.writeln('supercov: fetching $archive');
    final (status, answer) = await _ask('$downloads/v$version/$archive');
    if (status == 404) throw _Problem('$version has no archive for $platform');
    if (status != 200) {
      throw _Problem('$archive was asked for and GitHub answered $status');
    }
    final content = _unpacked(answer, name);
    Directory? partial;
    try {
      directory.createSync(recursive: true);
      // Another process sees all of the program or none of it.
      partial = directory.createTempSync('.supercov-');
      final whole = File('${partial.path}/$name')..writeAsBytesSync(content);
      if (!Platform.isWindows) Process.runSync('chmod', ['755', whole.path]);
      whole.renameSync(program.path);
    } on FileSystemException catch (error) {
      // On Windows no file takes the place of one that runs.
      if (!program.existsSync()) {
        throw _Problem('${program.path} cannot be written: ${error.message}');
      }
    } finally {
      partial?.deleteSync(recursive: true);
    }
    return program.path;
  }

  /// The file `bin/[name]` of a `.tgz`.
  static Uint8List _unpacked(List<int> archive, String name) {
    try {
      final files = Uint8List.fromList(gzip.decode(archive));
      String text(int from, int length) =>
          String.fromCharCodes(files, from, from + length).split('\x00').first;
      // Each file is a header of 512 bytes and its content, filled up to a
      // multiple of that.
      for (var at = 0; at + 512 <= files.length && files[at] != 0;) {
        final size = int.parse(text(at + 124, 12).trim(), radix: 8);
        if (text(at, 100).endsWith('/bin/$name')) {
          return Uint8List.sublistView(files, at + 512, at + 512 + size);
        }
        at += 512 + (size + 511) ~/ 512 * 512;
      }
    } on FormatException {
      // Said below.
    } on RangeError {
      // Cut short: said below.
    }
    throw _Problem('the archive has no $name');
  }

  /// The status, 0 where nothing answered, and the answer.
  Future<(int, List<int>)> _ask(String url) async {
    final client = HttpClient()
      ..connectionTimeout = const Duration(seconds: 30)
      ..userAgent = 'supercov-pub';
    try {
      for (var attempt = 0;; attempt += 1) {
        var status = 0;
        final answer = BytesBuilder(copy: false);
        try {
          final request = await client.getUrl(Uri.parse(url));
          final response = await request.close();
          await response
              .timeout(const Duration(seconds: 60))
              .forEach(answer.add);
          status = response.statusCode;
        } on IOException {
          // Nothing answered.
        } on TimeoutException {
          // Or it stopped in the middle.
        }
        if (!_passing.contains(status) || attempt == waits.length) {
          return (status, answer.takeBytes());
        }
        final said = status == 0 ? 'did not answer' : 'answered $status';
        final wait = waits[attempt];
        stderr.writeln(
          'supercov: ${Uri.parse(url).host} $said; asking again in $wait s',
        );
        await Future<void>.delayed(
          Duration(milliseconds: (wait * 1000).round()),
        );
      }
    } finally {
      client.close(force: true);
    }
  }

  /// This machine, as the releases call it.
  static String _platform() {
    final platform = switch (Abi.current()) {
      Abi.macosArm64 => 'darwin-arm64',
      Abi.macosX64 => 'darwin-x64',
      Abi.windowsArm64 => 'win32-arm64',
      Abi.windowsX64 => 'win32-x64',
      Abi.linuxArm64 => 'linux-arm64',
      Abi.linuxX64 => 'linux-x64',
      final other => throw _Problem('there is no Supercov for $other'),
    };
    if (!Platform.isLinux) return platform;
    final musl = File('/etc/alpine-release').existsSync() ||
        Directory('/lib').existsSync() &&
            Directory('/lib').listSync().any((file) {
              final name = file.path.split('/').last;
              return name.startsWith('ld-musl-') ||
                  name.startsWith('libc.musl-');
            });
    return '$platform-${musl ? 'musl' : 'gnu'}';
  }

  /// The user's directory for what can be fetched again.
  static String _cache() {
    String? named(String variable) {
      final value = Platform.environment[variable];
      return value == null || value.isEmpty ? null : value;
    }

    final home = named('HOME');
    final cache = switch (Platform.operatingSystem) {
      'windows' => named('LOCALAPPDATA'),
      'macos' => home == null ? null : '$home/Library/Caches',
      _ => named('XDG_CACHE_HOME') ?? (home == null ? null : '$home/.cache'),
    };
    return cache ?? Directory.systemTemp.path;
  }
}
