- **Kotlin: the lines inside a lambda are counted.** A lambda written over
  several lines (`items.map { item ->` and what follows) counted for nothing,
  so a line no test ran was not reported. Coverage of a Kotlin project may go up or down. A lambda
  on one line stays part of that line.
