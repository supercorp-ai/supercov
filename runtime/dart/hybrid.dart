// @dart=3.0
/// What `spawnHybridUri` of `package:test` asks of the program that runs the
/// tests: a server in an isolate that can do what a browser cannot.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';

import 'package:async/async.dart';
import 'package:stream_channel/isolate_channel.dart';
import 'package:stream_channel/stream_channel.dart';
import 'package:test_api/src/backend/remote_exception.dart';

/// What the tests of the file at [path] ask on.
Object channel(String path) {
  final ends = StreamChannelController<Object?>();
  final runner = MultiChannel<Object?>(ends.local);
  runner.stream.listen((message) {
    if (message is! Map || message['type'] != 'spawn-hybrid-uri') return;
    StreamChannelCompleter.fromFuture(_start(message['url'] as String, message['message'], path))
        .pipe(runner.virtualChannel(message['channel'] as int));
  });
  return MultiChannel<Object?>(ends.foreign);
}

Future<StreamChannel<Object?>> _start(String url, Object? message, String path) async {
  final port = ReceivePort(), ended = ReceivePort(), tied = RawReceivePort();
  void close() {
    port.close();
    ended.close();
    tied.close();
  }

  // It ends with the isolate of the tests, also where that is stopped.
  tied.handler = (Object? gone) {
    Isolate.current.addOnExitListener(gone as SendPort);
    tied.close();
  };
  try {
    var uri = Uri.parse(url);
    if (uri.scheme == 'package') {
      uri = await Isolate.resolvePackageUri(uri) ?? uri;
    } else if (uri.scheme.isEmpty) {
      uri = uri.path.startsWith('/')
          ? Directory.current.uri.resolve(url.substring(1))
          : Uri.file(path, windows: Platform.isWindows).resolve(url);
    }
    final code = '''
import 'dart:isolate';
import 'package:test_core/src/runner/hybrid_listener.dart';
import '${'$uri'.replaceAll(r'$', '%24').replaceAll("'", '%27')}' as lib;

void main(_, List data) {
  final gone = RawReceivePort((_) => Isolate.current.kill(priority: Isolate.immediate));
  try {
    (gone as dynamic).keepIsolateAlive = false;
    (data[1] as SendPort).send(gone.sendPort);
  } on NoSuchMethodError {
    gone.close();
  }
  listen(() => lib.hybridMain, data);
}
''';
    final isolate = await Isolate.spawnUri(
        Uri.dataFromString(code, mimeType: 'application/dart', encoding: utf8),
        const [],
        [port.sendPort, tied.sendPort, message],
        packageConfig: await Isolate.packageConfig,
        onExit: ended.sendPort);
    final over = Disconnector<Object?>();
    ended.listen((_) {
      over.disconnect();
      close();
    });
    return IsolateChannel<Object?>.connectReceive(port)
        .transform(over)
        .transformSink(StreamSinkTransformer.fromHandlers(handleDone: (sink) {
      isolate.kill();
      close();
      sink.close();
    }));
  } catch (error, stack) {
    close();
    return StreamChannel(
        Stream.value({'type': 'error', 'error': RemoteException.serialize(error, stack)}), NullStreamSink<Object?>());
  }
}
