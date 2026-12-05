# oxc_codegen 0.133.0, patched

Upstream's code generator maps where each node starts. Supercov's instrumented
copy is read back through that map by a project's own coverage tools (Jest and
Vitest's istanbul, c8, Node's own coverage), which find where a statement, a
function or a branch ends from the segments around it. With starts alone they
found ends a column off, or none.

The patch: `Gen::print` and `GenExpr::print_expr` map the position after each
node they print to where that node ends in the source
(`Codegen::add_source_mapping_after` in `src/lib.rs`). Nothing else changes.

To update: copy the new release's crate over this directory, then apply the
two calls and the method again.
