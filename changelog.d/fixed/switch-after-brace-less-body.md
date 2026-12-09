- A strong mutation pass of JavaScript or TypeScript no longer breaks its
  switched build after a statement that ends with a one-statement body and no
  `;` (`} else line(x)`, `if (fresh) return value`, a loop's or a label's):
  the next statement's expression switch opened with `(` and called what the
  body ended with, so the test files that loaded it failed with no mutant on
  and every mutant they covered was an error. The statement is now closed
  first. A test file that does not finish without a mutant also no longer
  decides a mutant while another of its test files may kill it.
