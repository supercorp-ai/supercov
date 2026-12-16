- Rust mutation runs now select just the doctests that reached each mutant.
  Passing a full example name to rustdoc could run the entire package and
  credit a failure from an unrelated example. Supercov now checks which
  examples actually ran before reporting a kill or a survivor.
