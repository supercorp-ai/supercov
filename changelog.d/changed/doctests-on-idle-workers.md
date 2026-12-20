Rust doctests of a package with few of them run in parallel: while workers would sit idle, the doctests of a file run one per pass instead of one after another in a single pass.
