import 'package:stream_channel/stream_channel.dart';

void hybridMain(StreamChannel<Object?> channel, Object message) {
  channel.sink.add(-(message as int));
}
