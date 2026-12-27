import 'package:shop/greeting.dart';

void main(List<String> arguments) {
  print(greeting(arguments.first, loud: arguments.contains('--loud')));
}
