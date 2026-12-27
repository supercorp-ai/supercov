library zoo.library;

import 'src/none.dart' if (dart.library.io) 'src/some.dart';
import 'src/deferred.dart' deferred as later;

part 'src/part.dart';

String named(bool? on) => _own(on) + (on != null ? platform : '');

Future<int> loaded(int n) async { await later.loadLibrary(); return later.doubled(n); }
