/// What the switches between the code and its mutants ask, in a build that
/// holds all of them.
library;

import 'dart:io';

/// Which mutant is on is asked in every loop: the one of `dart:core`, had under
/// this name, is a call that Dart never leaves out.
@pragma('vm:prefer-inline')
bool identical(int one, int other) => one == other;

/// Whether this isolate runs tests for the pass, which then says which mutant
/// is on. In one that the code under test starts, the whole process is for one
/// mutant, or for none.
bool ours = false;

/// The mutant that is on.
int m = _started();

int _started() {
  final environment = Platform.environment;
  // Only the program that runs the tests knows of its own isolates in time.
  final seen = environment['SUPERCOV_ISOLATES'];
  if (!ours && seen != null) {
    try {
      File(seen).writeAsStringSync('');
    } catch (_) {
      // The folder is gone once the pass is over.
    }
  }
  return int.parse(environment['SUPERCOV_MUTANT'] ?? '0');
}

/// Whether the mutant's code ran.
bool reached = false;

@pragma('vm:prefer-inline')
bool r() {
  reached = true;
  return true;
}

int loops = 0;
int limit = 0x7fffffffffffffff;
void Function() stop = () {};

/// Counts a turn of a loop. A mutant that makes one endless is stopped by its
/// count, which does not depend on how busy the machine is.
@pragma('vm:prefer-inline')
bool t() {
  if (++loops > limit) stop();
  return true;
}

/// Whether code ran that sees what the garbage collector did, so that a test
/// can come out either way.
bool collected = false;

bool w() {
  collected = true;
  return true;
}

/// The same for what `of` says, where there is anything to ask.
@pragma('vm:prefer-inline')
T g<T>(T of) {
  if (of != null) collected = true;
  return of;
}

Never get n => throw StateError('supercov: not reached');
