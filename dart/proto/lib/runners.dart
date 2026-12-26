import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io';

/// Starts one runner process. [port] is where it connects to.
typedef Launch = Future<Process> Function(Map<String, String> environment);

class _Job {
  _Job(this.data);
  final Map<String, Object?> data;
  final result = Completer<Map<String, Object?>>();
  Timer? limit;
  int crashes = 0;
}

class _Runner {
  _Runner(this.process, this.limit);
  final Process process;

  /// How many jobs it may run at once.
  int limit;

  /// Its processor time so far, and how many cores it kept busy lately.
  int used = 0;
  double load = 0;
  Socket? socket;
  final flying = <int, _Job>{};
  bool stopped = false;
}

/// Runner processes that stay up, and the jobs that wait for a place in one.
///
/// Each process starts with [width] jobs at once. While they leave the
/// processor idle, because their tests wait, it gets more, up to [most].
class Runners {
  Runners._(this._server, this._launch, this.processes, this.width, this.most, this.cores) {
    _server.listen(_connected);
    if (most > width) _meter = Timer.periodic(const Duration(milliseconds: 100), (_) => _measure());
  }

  static Future<Runners> start(Launch launch,
      {required int processes, required int width, int most = 1, double cores = 1}) async {
    final runners =
        Runners._(await ServerSocket.bind(InternetAddress.loopbackIPv4, 0), launch, processes, width, most, cores);
    for (var i = 0; i < processes; i++) {
      await runners._open();
    }
    return runners;
  }

  final ServerSocket _server;
  final Launch _launch;
  final int processes;
  final int width;
  final int most;

  /// How many cores one process can keep busy.
  final double cores;
  Timer? _meter;
  final _measured = Stopwatch()..start();
  int widest = 0;
  final _runners = <int, _Runner>{};
  final _waiting = Queue<_Job>();
  var _numbers = 0;
  var _ids = 0;
  var _failures = 0;
  bool _closing = false;
  int jobs = 0;
  int started = 0;
  final output = StringBuffer();

  Future<void> _open() async {
    final number = _numbers++;
    started++;
    final process = await _launch({'SUPERCOV_PORT': '${_server.port}', 'SUPERCOV_RUNNER': '$number'});
    final runner = _runners[number] = _Runner(process, width);
    void keep(String text) {
      if (output.length < 20000) output.write(text);
    }

    process.stdout.transform(const Utf8Decoder(allowMalformed: true)).listen(keep);
    process.stderr.transform(const Utf8Decoder(allowMalformed: true)).listen(keep);
    unawaited(process.exitCode.then((code) {
      _runners.remove(number);
      if (_closing) return;
      if (runner.socket == null && ++_failures > 2) {
        throw StateError('The runner does not start (exit code $code):\n$output');
      }
      for (final job in runner.flying.values) {
        job.limit?.cancel();
        // Whose fault it was shows when each runs by itself.
        if (++job.crashes >= 2 || runner.flying.length == 1) {
          job.result.complete({'outcome': runner.stopped ? 'late' : 'crash', 'message': 'exit code $code'});
        } else {
          _waiting.addFirst(job);
        }
      }
      _open();
    }));
  }

  void _connected(Socket socket) {
    socket.setOption(SocketOption.tcpNoDelay, true);
    _Runner? runner;
    utf8.decoder.bind(socket).transform(const LineSplitter()).listen((line) {
      final message = jsonDecode(line) as Map<String, Object?>;
      if (message['hello'] case final int number) {
        runner = _runners[number]?..socket = socket;
        _next();
        return;
      }
      final job = runner?.flying.remove(message['id']);
      if (job == null) return;
      job.limit?.cancel();
      job.result.complete(message);
      _next();
    }, onError: (Object _) {});
    socket.done.catchError((Object _) {});
  }

  /// Lets processes that are not busy take more jobs.
  void _measure() {
    final seconds = _measured.elapsedMicroseconds / 1e6;
    _measured.reset();
    var all = 0.0;
    for (final runner in _runners.values) {
      final stat = File('/proc/${runner.process.pid}/stat');
      if (!stat.existsSync()) continue;
      final text = stat.readAsStringSync();
      final fields = text.substring(text.lastIndexOf(')') + 2).split(' ');
      final used = int.parse(fields[11]) + int.parse(fields[12]);
      runner.load = (used - runner.used) / 100 / seconds;
      runner.used = used;
      all += runner.load;
    }
    final free = Platform.numberOfProcessors * 0.85 - all;
    for (final runner in _runners.values) {
      if (runner.load > cores * 0.95) {
        runner.limit = runner.limit > width ? runner.limit - 1 : width;
      } else if (_waiting.isNotEmpty &&
          free > 0 &&
          runner.load < cores * 0.75 &&
          runner.flying.length >= runner.limit &&
          runner.limit < most) {
        runner.limit += 1 + runner.limit ~/ 4;
      }
    }
    _next();
  }

  void _next() {
    while (_waiting.isNotEmpty) {
      _Runner? best;
      for (final runner in _runners.values) {
        if (runner.socket == null || runner.stopped || runner.flying.length >= runner.limit) continue;
        if (best == null || runner.flying.length < best.flying.length) best = runner;
      }
      if (best == null) return;
      final job = _waiting.removeFirst();
      final id = job.data['id'] as int;
      final runner = best;
      runner.flying[id] = job;
      if (runner.flying.length > widest) widest = runner.flying.length;
      // The runner stops a job that takes too long by itself, unless the job
      // keeps its only thread busy.
      job.limit = Timer(Duration(milliseconds: (job.data['wall'] as int) + 3000), () {
        runner.stopped = true;
        runner.process.kill(ProcessSignal.sigkill);
      });
      runner.socket!.writeln(jsonEncode(job.data));
    }
  }

  Future<Map<String, Object?>> run(Map<String, Object?> data) {
    jobs++;
    final job = _Job({...data, 'id': ++_ids});
    _waiting.add(job);
    _next();
    return job.result.future;
  }

  Future<void> close() async {
    _closing = true;
    _meter?.cancel();
    for (final runner in _runners.values) {
      runner.process.kill(ProcessSignal.sigkill);
    }
    await _server.close();
  }
}
