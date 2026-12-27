String greeting(String name, {bool loud = false}) {
  final text = 'Hello, $name';
  return loud ? text.toUpperCase() : text;
}

int fibonacci(int n) => n < 2 ? n : fibonacci(n - 1) + fibonacci(n - 2);
