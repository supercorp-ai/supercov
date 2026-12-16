- Rust mutation runs now build functions where `#[cfg]` chooses which
  expression returns the value. Supercov records the value of the expression
  the compiler kept.
- Rust mutation runs preserve the width of shifts such as `(1 << n) - 1`.
  Recording a value could previously panic when the shift count reached 32
  even though the original function used a 64-bit integer.
