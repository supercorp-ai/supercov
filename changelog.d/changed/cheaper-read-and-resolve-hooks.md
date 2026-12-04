- JavaScript test processes under Supercov do less work for each file they
  read and each module they resolve. The answers are the same. Measured with
  Speed: Rallly's Vitest run went from 1.12x to 1.09x the instructions of a
  plain run, and Bulletproof's from 1.14x to 1.11x.
