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
  _Runner(this.process);
  final Process process;
  Socket? socket;
  final flying = <int, _Job>{};
  bool stopped = false;
}

/// Runner processes that stay up, and the jobs that wait for a place in one.
class Runners {
  Runners._(this._server, this._launch, this.processes, this.width) {
    _server.listen(_connected);
  }

  static Future<Runners> start(Launch launch, {required int processes, required int width}) async {
    final runners = Runners._(await ServerSocket.bind(InternetAddress.loopbackIPv4, 0), launch, processes, width);
    for (var i = 0; i < processes; i++) {
      await runners._open();
    }
    return runners;
  }

  final ServerSocket _server;
  final Launch _launch;
  final int processes;
  final int width;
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
    final runner = _runners[number] = _Runner(process);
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

  void _next() {
    while (_waiting.isNotEmpty) {
      _Runner? best;
      for (final runner in _runners.values) {
        if (runner.socket == null || runner.stopped || runner.flying.length >= width) continue;
        if (best == null || runner.flying.length < best.flying.length) best = runner;
      }
      if (best == null) return;
      final job = _waiting.removeFirst();
      final id = job.data['id'] as int;
      final runner = best;
      runner.flying[id] = job;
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
    for (final runner in _runners.values) {
      runner.process.kill(ProcessSignal.sigkill);
    }
    await _server.close();
  }
}
