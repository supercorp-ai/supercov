// @dart=3.0
/// `runner.dart` for Flutter: each job in an engine of its own, all of them in
/// one process.
library;

import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:ui' show IsolateNameServer, PlatformDispatcher;

import 'package:flutter_test/flutter_test.dart' show LocalFileComparator, autoUpdateGoldenFiles, goldenFileComparator;

import 'runner.dart';

final _process = DynamicLibrary.process();

typedef _Pair = void Function(Pointer<Uint8>, Pointer<Uint8>);
typedef _NativePair = Void Function(Pointer<Uint8>, Pointer<Uint8>);

/// Starts an engine that runs a function of this program: from Flutter 3.16.
final _spawn = _process.lookupFunction<_NativePair, _Pair>('Spawn');
final _allowExit = _process.lookupFunction<Void Function(), void Function()>('ForceShutdownIsolate');

final _ole = DynamicLibrary.open('ole32.dll');
final _allocate = Platform.isWindows
    ? _ole.lookupFunction<Pointer<Uint8> Function(IntPtr), Pointer<Uint8> Function(int)>('CoTaskMemAlloc')
    : _process.lookupFunction<Pointer<Uint8> Function(IntPtr), Pointer<Uint8> Function(int)>('malloc');
final _free = Platform.isWindows
    ? _ole.lookupFunction<Void Function(Pointer<Uint8>), void Function(Pointer<Uint8>)>('CoTaskMemFree')
    : _process.lookupFunction<Void Function(Pointer<Uint8>), void Function(Pointer<Uint8>)>('free');

Pointer<Uint8> _text(String text) {
  final bytes = utf8.encode(text);
  final pointer = _allocate(bytes.length + 1);
  pointer.asTypedList(bytes.length + 1)
    ..setAll(0, bytes)
    ..[bytes.length] = 0;
  return pointer;
}

void _prepare(TestFile file) {
  goldenFileComparator = LocalFileComparator(Uri.file(file.path, windows: Platform.isWindows));
  autoUpdateGoldenFiles = false;
}

/// What the engine started by `run` does.
void child(List<TestFile> files) {
  final job = jsonDecode(PlatformDispatcher.instance.defaultRouteName) as Json;
  final port = IsolateNameServer.lookupPortByName('supercov-${job['id']}')!;
  Isolate.current.addOnExitListener(port);
  _prepare(files[job['file'] as int]);
  work(files, job, true, port.send, (result) {
    _allowExit();
    Isolate.exit(port, jsonEncode(result));
  });
}

/// Runs each job in an engine, or the only one here where this Flutter cannot
/// start another.
Future<void> run(List<TestFile> files) {
  final many = _process.providesSymbol('Spawn') && _process.providesSymbol('ForceShutdownIsolate');
  return connect((job) {
    if (!many) {
      final watch = Watch(job, last: Watch.leave);
      _prepare(files[job['file'] as int]);
      return work(files, job, true, watch.port.sendPort.send, (result) => watch.port.sendPort.send(jsonEncode(result)));
    }
    final watch = Watch(job);
    IsolateNameServer.registerPortWithName(watch.port.sendPort, 'supercov-${job['id']}');
    final entry = _text('child'), route = _text(jsonEncode(job));
    _spawn(entry, route);
    _free(entry);
    _free(route);
  }, single: !many);
}
