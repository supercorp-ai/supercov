part of '../shapes.dart';

int total(Iterable<int> amounts) {
  var total = 0;
  for (final amount in amounts) {
    total += amount;
  }
  for (var i = 0; i < 2; i++) {
    total++;
  }
  while (total > 100) {
    total -= 100;
  }
  do {
    total++;
  } while (total < 5);

  return total;
}

bool within(int low, int value, int high) => low <= value && value < high;
