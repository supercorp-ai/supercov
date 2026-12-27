import 'dart:io';

import 'package:supercov/src/launcher.dart';
import 'package:supercov/src/version.dart';

/// Runs the Supercov of the version that is installed.
Future<void> main(List<String> arguments) async {
  exit(await Launcher(version).run(arguments));
}
