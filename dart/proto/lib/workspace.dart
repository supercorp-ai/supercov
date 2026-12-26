import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:pub_semver/pub_semver.dart';

/// The copy of the project the tests run in. The checkout is only read.
class Workspace {
  Workspace._(this.package, this.root, this.copy, this.configPath, this.language);

  /// The package under test, in the checkout.
  final String package;

  /// The directory that is copied: the smallest one that holds the package and
  /// every package it depends on by path.
  final String root;
  final String copy;

  /// `.dart_tool/package_config.json` in the checkout.
  final String configPath;
  final Version language;

  String get packageCopy => p.join(copy, p.relative(package, from: root));
  String get evidence => p.join(state, 'evidence');
  String get state => '$copy.supercov';
  String get configCopy => p.join(copy, p.relative(configPath, from: root));
  String get name => p.basename(package);

  static Workspace open(String package, {String? base}) {
    package = p.canonicalize(package);
    var directory = package;
    File config;
    while (true) {
      config = File(p.join(directory, '.dart_tool', 'package_config.json'));
      if (config.existsSync()) break;
      if (p.dirname(directory) == directory) throw StateError('No package_config.json: run pub get first');
      directory = p.dirname(directory);
    }
    final json = jsonDecode(config.readAsStringSync()) as Map<String, Object?>;
    final cache = Platform.environment['PUB_CACHE'] ?? p.join(Platform.environment['HOME'] ?? '/', '.pub-cache');
    var root = p.canonicalize(p.dirname(p.dirname(config.path)));
    var language = Version(3, 0, 0);
    for (final entry in (json['packages'] as List).cast<Map<String, Object?>>()) {
      final uri = Uri.parse(entry['rootUri'] as String);
      if (uri.hasScheme) continue; // the pub cache or the SDK
      final path = p.canonicalize(p.join(p.dirname(config.path), p.fromUri(uri)));
      if (p.isWithin(cache, path)) continue;
      while (path != root && !p.isWithin(root, path)) {
        root = p.dirname(root);
      }
      if (path == package) language = Version.parse('${entry['languageVersion']}.0');
    }
    base ??= p.join(Directory.systemTemp.path, 'supercov-dart');
    var hash = 5381;
    for (final unit in root.codeUnits) {
      hash = (hash * 33 ^ unit) & 0xffffffff;
    }
    final copy = p.join(base, '${p.basename(root)}-${hash.toRadixString(16)}', p.basename(root));
    return Workspace._(package, root, copy, config.path, language);
  }

  static const _left = {'.git', 'node_modules', '.gradle', 'Pods', '.idea', '.symlinks', 'coverage'};

  static final _resolution = RegExp(r'\.dart_tool/(package_config\.json|package_graph\.json|version|pub/)');
  static bool _cached(String relative) => relative.contains('.dart_tool/') && !_resolution.hasMatch(relative);

  /// Brings the copy up to date: files whose size or time changed, new files
  /// and removed ones. [written] are the files the instrumenter writes itself.
  /// Returns the relative paths that changed.
  List<String> sync(bool Function(String relative) written) {
    final changed = <String>[];
    final seen = <String>{};
    void walk(Directory from) {
      for (final entity in from.listSync(followLinks: false)) {
        final relative = p.relative(entity.path, from: root);
        final base = p.basename(relative);
        if (entity is Directory) {
          if (_left.contains(base)) continue;
          if (base == 'build' && File(p.join(from.path, 'pubspec.yaml')).existsSync()) continue;
          if (base == 'flutter_build' || base == 'dart_mutant') continue;
          Directory(p.join(copy, relative)).createSync(recursive: true);
          walk(entity);
        } else if (entity is Link) {
          final link = Link(p.join(copy, relative));
          seen.add(relative);
          if (!link.existsSync()) link.createSync(entity.targetSync(), recursive: true);
        } else if (entity is File) {
          seen.add(relative);
          final source = entity.statSync();
          if (written(relative)) continue;
          final target = File(p.join(copy, relative));
          final old = target.statSync();
          // The copy keeps compiler caches of its own.
          if (old.type == FileSystemEntityType.file && _cached(relative)) continue;
          if (old.type == FileSystemEntityType.file && old.size == source.size && old.modified == source.modified) {
            continue;
          }
          entity.copySync(target.path);
          target.setLastModifiedSync(source.modified);
          changed.add(relative);
        }
      }
    }

    Directory(copy).createSync(recursive: true);
    walk(Directory(root));
    final list = File(p.join(state, 'files.txt'));
    if (list.existsSync()) {
      for (final old in list.readAsLinesSync()) {
        if (!seen.contains(old)) {
          final file = File(p.join(copy, old));
          if (file.existsSync()) file.deleteSync();
          changed.add(old);
        }
      }
    }
    list
      ..createSync(recursive: true)
      ..writeAsStringSync(seen.join('\n'));
    return changed;
  }
}
