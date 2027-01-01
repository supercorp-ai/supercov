"""The transform of the Supercov Python frontend: probes into a parsed module.

`supercov_probes` imports this only when it compiles a planned file whose
probed bytecode is not cached yet. Every measured interpreter imports
`supercov_probes`, and most of them -- the children of a subprocess-heavy
suite -- only ever load cached bytecode, so the `ast` module and this
transform stay out of their start-up.

Stdlib only, CPython 3.9 or newer.
"""

from __future__ import annotations

import ast
import copy
import re

from supercov_probes import LAST, MARK, OWN, PROBE_NAMES, FileProbes, SiteProbes

# A function whose statements are in more blocks than this keeps its
# hits as they are: the compiler allows twenty, and one more is needed for theirs.
MOST_BLOCKS = 16
# `match` is newer than the oldest interpreter.
_CASE = getattr(ast, "match_case", ast.ExceptHandler)

def _key(node: ast.stmt) -> tuple[int, int]:
    decorators = getattr(node, "decorator_list", None)
    if decorators:
        first = decorators[0]
        # The plan's span opens at the `@`, one column before the expression.
        return (first.lineno, first.col_offset - 1)
    return (node.lineno, node.col_offset)


_LOAD = ast.Load()
_STORE = ast.Store()

# What gives a function's own locals, or runs code that sees them.
_LOCALS = frozenset(("locals", "vars", "dir", "eval", "exec"))
# What a text without any name `_identifiers` looks for does not have. Only an
# ASCII one tells: elsewhere a name may be spelled in letters that Python
# reads as these.
_NAMED = re.compile(rb"_scv_|\b(?:%s)\b" % "|".join(sorted(_LOCALS)).encode("ascii"))


def _at(node: ast.AST, line: int, column: int) -> ast.AST:
    """Give every node of a generated subtree one source position.

    The position is the statement the probe stands for, so the compiled
    code's line table stays the original file's and a traceback through a
    probe -- there is none, but a profiler's frame is possible -- names the
    real line.
    """
    # `ast.walk` asks each node for each of its fields, which is most of what a
    # probe costs to make.
    nodes = [node]
    while nodes:
        child = nodes.pop()
        for value in child.__dict__.values():
            if type(value) is list:
                nodes += [item for item in value if isinstance(item, ast.AST)]
            elif isinstance(value, ast.AST):
                nodes.append(value)
        child.lineno = line
        child.col_offset = column
        child.end_lineno = line
        child.end_col_offset = column
    return node


def _fields(node: ast.AST) -> list:
    """The node's fields and their values, as `ast.iter_fields` gives them; one
    that is not set is `None`."""
    values = node.__dict__
    return [(field, values.get(field)) for field in node._fields]


def _uses_locals(tree: ast.AST) -> bool:
    """Check the same names as ast.walk, including those in nested functions."""
    nodes = [tree]
    while nodes:
        node = nodes.pop()
        if isinstance(node, ast.Name) and node.id in _LOCALS:
            return True
        for field in node._fields:
            value = getattr(node, field, None)
            if isinstance(value, list):
                for item in value:
                    if isinstance(item, ast.AST):
                        nodes.append(item)
            elif isinstance(value, ast.AST):
                nodes.append(value)
    return False


def _identifiers(tree: ast.AST, text: bytes | None) -> set[str]:
    """The file's names that one of the probes' could be, `_scv_...`, and which
    of `_LOCALS` it has. A string constant like one is taken for a name."""
    if text is not None and text.isascii() and _NAMED.search(text) is None:
        return set()
    names: set[str] = set()
    nodes = [tree]
    while nodes:
        for value in nodes.pop().__dict__.values():
            kind = type(value)
            if kind is str:
                if value.startswith("_scv_") or value in _LOCALS:
                    names.add(value)
            elif kind is list:
                for item in value:
                    if isinstance(item, ast.AST):
                        nodes.append(item)
                    elif type(item) is str and item.startswith("_scv_"):
                        names.add(item)
            elif isinstance(value, ast.AST):
                nodes.append(value)
    return names


def choose_alias(tree: ast.AST, stem: str, text: bytes | None = None) -> str:
    """A module-level name the file does not use anywhere.

    A single leading underscore: a double one would be mangled inside class
    bodies, and the probes there read the same module global as everywhere.
    """
    candidate = f"_scv_{stem}"
    if text is not None and text.isascii() and b"_scv_" not in text:
        return candidate
    taken = _identifiers(tree, text)
    counter = 0
    while candidate in taken:
        counter += 1
        candidate = f"_scv_{stem}{counter}"
    return candidate


def _is_docstring(statement: ast.stmt) -> bool:
    return (
        isinstance(statement, ast.Expr)
        and isinstance(statement.value, ast.Constant)
        and isinstance(statement.value.value, str)
    )


def _is_future_import(statement: ast.stmt) -> bool:
    return isinstance(statement, ast.ImportFrom) and statement.module == "__future__"


def _exits(body: list, make_hit, k: int) -> None:
    """Insert `hit(k)` before every statement that leaves a try body early.

    A `return` anywhere in the body leaves it; a `break` or `continue` leaves
    it only when the loop it belongs to encloses the try. Nested functions,
    classes and lambdas are their own scopes and are not entered.
    """

    def walk(statements: list, loop_depth: int) -> None:
        index = 0
        while index < len(statements):
            statement = statements[index]
            leaves = isinstance(statement, ast.Return) or (
                isinstance(statement, (ast.Break, ast.Continue)) and loop_depth == 0
            )
            if leaves:
                statements.insert(index, make_hit(k, statement.lineno, statement.col_offset))
                index += 1
            elif not isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                nested_loop = isinstance(statement, (ast.For, ast.AsyncFor, ast.While))
                for field, value in _fields(statement):
                    if isinstance(value, list) and value and all(isinstance(item, ast.stmt) for item in value):
                        walk(value, loop_depth + (1 if nested_loop else 0))
                    elif isinstance(value, list):
                        for item in value:
                            # except handlers and match cases carry bodies
                            for inner_field, inner in _fields(item) if isinstance(item, ast.AST) else ():
                                if isinstance(inner, list) and inner and all(isinstance(x, ast.stmt) for x in inner):
                                    walk(inner, loop_depth)
            index += 1

    walk(body, 0)


class _Inserter(ast.NodeTransformer):
    """Insert probes into every statement list of a tree.

    Works field by field rather than by node kind, so `Try`'s handlers and
    `finalbody`, `match_case.body`, `TryStar` on 3.11+ and whatever a later
    interpreter adds are covered the same way.
    """

    def __init__(self, probes: FileProbes, names: dict[str, str], locals_named: bool) -> None:
        self.probes = probes
        self.locals_named = locals_named
        # Only expressions starting on one of these lines need a full span lookup.
        self.decision_lines = {
            span[0] for group in (probes.leaves, probes.decisions, probes.singles) for span in group
        }
        self.hits = names["hits_get"]
        self.value = names["value_probe"]
        self.names = names
        self.inserted = 0
        self._values = getattr(probes, "value_decisions", set())
        self._prefixes: set[int] = set()
        # Tests of `if` and `while` statements whose outcome their branches
        # record: the expression is left as the program wrote it.
        self.branch_tests: set[int] = set()
        self._visitors: dict = {}
        # Decisions whose vector the function being visited keeps in a local:
        # its name, by the decision. `None` outside a function, where a local
        # would be a name of the module's or the class's.
        self.vectors: dict[int, str] | None = None
        # How many hits the function being visited has that can share its slot,
        # or `None` where each fetches it: outside a function, and in
        # one that can be left and entered again in another context (a
        # generator, a coroutine) or that looks at its locals.
        self.askers: int | None = None
        # How many blocks the statement being visited is in, and the most a
        # statement of its function is: the compiler allows twenty.
        self.blocks = self.deepest = 0
        # (limitation id, reason, obligation id): what this file's probes
        # cannot observe, for the runtime to declare.
        self.limitations: list = []

    def _call(self, alias: str, arguments: list, node: ast.AST) -> ast.Call:
        """`alias(*arguments)` positioned on `node`; constants get positions
        too, the wrapped expression keeps its own."""
        call = ast.Call(
            func=ast.Name(id=self.names[alias], ctx=ast.Load()), args=arguments, keywords=[]
        )
        for argument in arguments:
            if isinstance(argument, ast.Constant) and not hasattr(argument, "lineno"):
                _at(argument, node.lineno, node.col_offset)
        _at(call.func, node.lineno, node.col_offset)
        call.lineno, call.col_offset = node.lineno, node.col_offset
        call.end_lineno, call.end_col_offset = node.end_lineno, node.end_col_offset
        self.inserted += 1
        return call

    @staticmethod
    def _span(node: ast.AST):
        return (node.lineno, node.col_offset, node.end_lineno, node.end_col_offset)

    def visit(self, node: ast.AST) -> ast.AST:
        branch_test = id(node) in self.branch_tests
        # Names and constants have no children to transform. They can still
        # be conditions in their own right, like the name in `a and b`.
        kind = type(node)
        if kind is not ast.Name and kind is not ast.Constant:
            visitor = self._visitors.get(kind)
            if visitor is None:
                visitor = self._visitors[kind] = getattr(self, "visit_" + kind.__name__, self.generic_visit)
            node = visitor(node)
        if not isinstance(node, ast.expr) or not hasattr(node, "end_col_offset"):
            return node
        if node.lineno not in self.decision_lines:
            return node
        span = self._span(node)
        # Innermost first: a test that is its own single condition becomes
        # `decision(d, condition(d, 0, test, inv))`.
        leaf = self.probes.leaves.get(span)
        if leaf is not None:
            d, index, inverted = leaf
            if self.vectors and d in self.vectors:
                return self._condition(node, d, index, inverted)
            # The caller of a value decision needs the winning operand.
            probe = "condition_value_probe" if d in self._values else "condition_probe"
            node = self._call(
                probe,
                [ast.Constant(value=d), ast.Constant(value=index), node, ast.Constant(value=inverted)],
                node,
            )
        d = self.probes.decisions.get(span)
        if d is not None and d not in self._prefixes and not (self.vectors and d in self.vectors):
            probe = "decision_value_probe" if d in self._values else "decision_probe"
            node = self._call(probe, [ast.Constant(value=d), node], node)
        slot = None if branch_test else self.probes.singles.get(span)
        if slot is not None:
            # `d1(slot, test)`: the truth as written is the whole vector.
            node = self._call("single_probe", [ast.Constant(value=slot), node], node)
        return node

    def _condition(self, node: ast.expr, d: int, index: int, inverted: bool) -> ast.expr:
        """One condition of a decision kept in a local, which holds the byte
        of what was evaluated so far: `(m := m + T) if node else not (m := m + F)`,
        true where `node` is. The local is never 0: a region has bytes before it.
        The first condition starts it again, whatever left the last evaluation."""
        name = self.vectors[d]  # type: ignore[index]

        def seen(truth: bool) -> ast.expr:
            digit = 2 if truth != inverted else 1
            value: ast.expr = ast.Constant(value=2 * digit * 3**index)
            if index == 0:
                value = ast.Constant(value=self.probes.regions[d] + value.value)  # type: ignore[attr-defined]
            else:
                value = ast.BinOp(left=ast.Name(id=name, ctx=ast.Load()), op=ast.Add(), right=value)
            kept = ast.NamedExpr(target=ast.Name(id=name, ctx=ast.Store()), value=value)
            return _at(kept if truth else ast.UnaryOp(op=ast.Not(), operand=kept), node.lineno, node.col_offset)

        self.inserted += 1
        return ast.copy_location(ast.IfExp(test=node, body=seen(True), orelse=seen(False)), node)

    def visit_BoolOp(self, node: ast.BoolOp) -> ast.AST:
        # A BoolOp inside a decision's tree is observed through its leaves;
        # one outside any decision reports its own short-circuits.
        g = self.probes.boolops.get(self._span(node))
        if g and self._values:
            first, penultimate = node.values[0], node.values[-2]
            d = self.probes.decisions.get(
                (first.lineno, first.col_offset, penultimate.end_lineno, penultimate.end_col_offset)
            )
            if d in self._values:
                return self._value_boolop(node, d, g[0])
        node = self.generic_visit(node)  # type: ignore[assignment]
        if g is None:
            return node
        # `a or b or c` as `a or (b or c)`, the same truths read once each: what
        # each right side gives is marked, so what comes out tells how far the
        # evaluation went.
        right = node.values.pop()
        while node.values:
            left = node.values.pop()
            both = ast.BoolOp(op=node.op, values=[left, self._call("operand_probe", [right], right)])
            both.lineno, both.col_offset = left.lineno, left.col_offset
            both.end_lineno, both.end_col_offset = node.end_lineno, node.end_col_offset
            right = both
        return self._call("boolop_probe", [ast.Constant(value=g), right], node)

    def _value_boolop(self, node: ast.BoolOp, d: int, slots: tuple) -> ast.Call:
        """Observe the decision over all but the last operand in place.
        Wrapping `a or b` in a call inside `a or b or c` changes the jumps
        Python emits and can test the first operand twice. Keep the original chain and put
        a false probe before c (true for and), so we finish the decision
        even if c raises. A short circuit finishes it at the outer call."""
        self._prefixes.add(d)
        node = self.generic_visit(node)  # type: ignore[assignment]
        short = isinstance(node.op, ast.Or)
        last = node.values.pop()
        node.values.append(self._call("decision_probe", [ast.Constant(d), ast.Constant(not short)], last))
        node.values.append(self._call("operand_probe", [last], last))
        return self._call(
            "decision_value_probe", [ast.Constant(d), node, ast.Constant(short), ast.Constant(slots)], node
        )

    def _hit(self, k: int, line: int, column: int) -> ast.stmt:
        # `_at` would walk it: there is one of these for each statement.
        at = {"lineno": line, "col_offset": column, "end_lineno": line, "end_col_offset": column}
        hits = ast.Name(id=self.hits, ctx=_LOAD, **at)
        slot = ast.Call(func=hits, args=[], keywords=[], **at)
        byte = ast.Subscript(value=slot, slice=ast.Constant(value=k, **at), ctx=_STORE, **at)
        if self.askers is not None:
            self.askers += 1
        node = ast.Assign(targets=[byte], value=ast.Constant(value=1, **at), **at)
        # Which byte it stores: a structural probe right before its head's
        # probe is left out, the head standing for both.
        node._scv_k = k
        node._scv_byte = byte
        self.inserted += 1
        return node

    def _hits(self, ks, anchor: ast.AST) -> list[ast.stmt]:
        return [self._hit(k, anchor.lineno, anchor.col_offset) for k in ks]

    def _body(self, statements: list[ast.stmt]) -> list[ast.stmt]:
        out: list[ast.stmt] = []
        for statement in statements:
            k = self.probes.statements.get(_key(statement))
            probe = None if k is None or k in self.probes.led_into else self._hit(k, statement.lineno, statement.col_offset)
            # Nothing may precede a `from __future__` import, so its probe
            # follows it; if the import raises, the module never runs at all.
            if probe is not None and not _is_future_import(statement):
                out.append(probe)
            visited = self.visit(statement)
            if isinstance(visited, list):
                out.extend(visited)
            else:
                out.append(visited)
            if probe is not None and _is_future_import(statement):
                out.append(probe)
        return out

    def _heads(self, first: ast.AST, head) -> bool:
        """Whether `first` is the probe of `head`, or of what that leads into."""
        return head is not None and (head in self.probes.led_into or getattr(first, "_scv_k", None) == head)

    # -- branches ------------------------------------------------------------

    def _branches(self, node: ast.AST) -> ast.AST:
        """A one-condition `if` or `while` records its outcome by the branch
        it takes: a byte store at the head of the body for true, and at the
        head of the `else` -- the program's own, or one added -- for false.

        The interpreter's own test decides the branch, so the condition's
        `__bool__` runs exactly once, as it does without Supercov, and no
        call is made. `while`'s `else` runs when the test is false and not
        after a `break`, which is exactly when the test was evaluated false.
        """
        test = node.test  # type: ignore[attr-defined]
        slot = self.probes.singles.get(self._span(test))
        if slot is None:
            return self._vector_branches(node)
        self.branch_tests.add(id(test))
        try:
            node = self.generic_visit(node)
        finally:
            self.branch_tests.discard(id(test))
        if node.test is not test:  # type: ignore[attr-defined]
            return node
        # A branch that starts with its head's probe records the outcome by
        # that probe alone: the layout says the head implies it.
        when_true, when_false = self.probes.single_heads.get(self._span(test), (None, None))
        first = node.body[0]  # type: ignore[attr-defined]
        if not self._heads(first, when_true):
            node.body.insert(0, self._hit(slot + 1, first.lineno, first.col_offset))  # type: ignore[attr-defined]
        # Without an `else` it is the probe of the statement after this one.
        orelse = node.orelse  # type: ignore[attr-defined]
        if when_false is None or (orelse and not self._heads(orelse[0], when_false)):
            orelse.insert(0, self._hit(slot, test.lineno, test.col_offset))
        return node

    def _vector_branches(self, node: ast.AST) -> ast.AST:
        """An `if` or `while` of several conditions, in a function: each adds
        its digit to a local, and the branch taken stores the vector's byte.
        The bytes are those of the calls that record a decision elsewhere."""
        test = node.test  # type: ignore[attr-defined]
        d = self.probes.decisions.get(self._span(test))
        start = self.probes.regions.get(d)  # type: ignore[arg-type]
        # A mutant's probe takes the span of what it wraps.
        if self.vectors is None or start is None or self.probes.mutant_probes:
            return self.generic_visit(node)
        name = self.vectors[d] = f"{self.hits}_m{start}"  # type: ignore[index]
        node = self.generic_visit(node)
        del self.vectors[d]  # type: ignore[arg-type]

        def store(outcome: int, anchor: ast.AST) -> ast.stmt:
            hit = self._hit(outcome, anchor.lineno, anchor.col_offset)  # type: ignore[attr-defined]
            del hit._scv_k  # type: ignore[attr-defined]
            index: ast.expr = ast.Name(id=name, ctx=ast.Load())
            if outcome:
                index = ast.BinOp(left=index, op=ast.Add(), right=ast.Constant(value=1))
            hit.targets[0].slice = index  # type: ignore[attr-defined]
            return _at(hit, anchor.lineno, anchor.col_offset)  # type: ignore[attr-defined]

        node.body.insert(0, store(1, node.body[0]))  # type: ignore[attr-defined]
        node.orelse.insert(0, store(0, test))  # type: ignore[attr-defined]
        return node

    visit_If = _branches

    def _in_block(self, visit, node: ast.AST, blocks: int = 1):
        self.blocks += blocks
        self.deepest = max(self.deepest, self.blocks)
        try:
            return visit(node)
        finally:
            self.blocks -= blocks

    def visit_While(self, node: ast.While):
        return self._in_block(self._branches, node)

    def visit_With(self, node: ast.With):
        return self._in_block(self.generic_visit, node)

    def visit_Expr(self, node: ast.Expr) -> ast.AST:
        if isinstance(node.value, (ast.Yield, ast.YieldFrom)):
            node._scv_suspends = node.value._scv_statement = True
            # Reserve the block for the finally that refreshes the slot.
            return self._in_block(self.generic_visit, node)
        return self.generic_visit(node)

    def visit_Yield(self, node: ast.AST) -> ast.AST:
        if not getattr(node, "_scv_statement", False):
            self.askers = None
        return self.generic_visit(node)

    visit_YieldFrom = visit_Yield

    # -- loops ---------------------------------------------------------------

    def _loop(self, node: ast.AST):
        """`for`: a local flag set by the body's first statement, checked after
        the whole statement. `entered` and `zero` are exact per execution."""
        span = self._span(node.iter)  # type: ignore[attr-defined]
        plan = self.probes.loops.get(span)
        node = self.generic_visit(node)
        if plan is None:
            return node
        entered, zero = plan
        flag = f"{self.hits}_f{entered}"
        line, column = node.lineno, node.col_offset
        reset = _at(ast.Assign(targets=[ast.Name(id=flag, ctx=ast.Store())], value=ast.Constant(value=0)), line, column)
        first = node.body[0]  # type: ignore[attr-defined]
        # `flag = 1; hits()[entered] = 1`.
        # A body that starts with its head's probe stores the head's byte
        # here instead, and loses that probe: the head implies `entered`.
        head = self.probes.loop_heads.get(entered)
        if head is not None and getattr(first, "_scv_k", None) == head:
            node.body.pop(0)  # type: ignore[attr-defined]
            entered = head
        mark = _at(
            ast.Assign(targets=[ast.Name(id=flag, ctx=ast.Store())], value=ast.Constant(value=1)),
            first.lineno,
            first.col_offset,
        )
        hit = self._hit(entered, first.lineno, first.col_offset)
        del hit._scv_k  # type: ignore[attr-defined]
        node.body[0:0] = [mark, hit]  # type: ignore[attr-defined]
        after = _at(
            ast.If(
                test=ast.UnaryOp(op=ast.Not(), operand=ast.Name(id=flag, ctx=ast.Load())),
                body=[self._hit(zero, line, column)],
                orelse=[],
            ),
            line,
            column,
        )
        self.inserted += 1
        # A loop that never ran always takes its `else`, so the check goes
        # first there: after the statement, an `else` that returns or raises
        # left before it, and `for ...: ... else: return -1` never recorded
        # running zero times.
        orelse = node.orelse  # type: ignore[attr-defined]
        if orelse:
            orelse.insert(0, after)
            return [reset, node]
        return [reset, node, after]

    def visit_For(self, node: ast.For):
        return self._in_block(self._loop, node)

    visit_AsyncFor = _loop

    def visit_GeneratorExp(self, node: ast.GeneratorExp) -> ast.AST:
        # Only the outermost iterator is obtained when creating the generator.
        node.generators[0]._scv_deferred = True  # type: ignore[attr-defined]
        return self.generic_visit(node)

    def visit_comprehension(self, node: ast.comprehension) -> ast.AST:
        span = self._span(node.iter)
        node = self.generic_visit(node)  # type: ignore[assignment]
        plan = self.probes.loops.get(span)
        if plan is not None:
            entered, zero = plan
            args = [ast.Constant(value=entered), ast.Constant(value=zero), node.iter]
            if not node.is_async and getattr(node, "_scv_deferred", False):
                args.append(ast.Constant(value=True))
            node.iter = self._call("aiter_probe" if node.is_async else "iter_probe", args, node.iter)
        return node

    # -- try -----------------------------------------------------------------

    def _try(self, node: ast.AST):
        first = node.body[0]  # type: ignore[attr-defined]
        plan = self.probes.tries.get((first.lineno, first.col_offset))
        star = type(node).__name__ == "TryStar"
        node = self.generic_visit(node)
        if plan is None:
            return node
        success, handlers, raised, has_finally = plan
        body = node.body  # type: ignore[attr-defined]
        # Completing the body is success, and so is leaving it early: a
        # `return`, or a `break`/`continue` whose loop is outside the try.
        _exits(body, self._hit, success)
        last = body[-1]
        body.append(self._hit(success, last.end_lineno or last.lineno, last.col_offset))
        for index, handler in enumerate(node.handlers):  # type: ignore[attr-defined]
            selected, _, _ = handlers[index]
            anchor = handler.body[0]
            probes = [raised, selected] + [
                missed for selected_, missed, bare in handlers[:index] if not bare
            ]
            handler.body[0:0] = self._hits(probes, anchor)
        catch_all = node.handlers and (  # type: ignore[attr-defined]
            node.handlers[-1].type is None  # type: ignore[attr-defined]
            or (isinstance(node.handlers[-1].type, ast.Name) and node.handlers[-1].type.id == "BaseException")  # type: ignore[attr-defined]
        )
        if star:
            # `except*` splits an exception group across handlers; a clause
            # that matched nothing is not a jump a probe can stand in for.
            for _, missed, bare in handlers:
                if not bare:
                    self.limitations.append(
                        (
                            "python-try-star-miss-unobserved",
                            "an except* clause that matched no exception in the group is not observed",
                            self.probes.relative,
                            # A limitation names the obligation, not one of
                            # its alternatives: the handler's id without the
                            # `:missed` the alternative carries.
                            self.probes.ids[missed - self.probes.base].rsplit(":", 1)[0],
                        )
                    )
        if not star and not catch_all:
            # No handler matched: every typed handler was missed, and a
            # `finally` is reached the way an exception reaches it.
            probes = [missed for _, missed, bare in handlers if not bare]
            if has_finally:
                probes.append(raised)
            anchor = node.handlers[-1] if node.handlers else node  # type: ignore[attr-defined]
            handler = ast.ExceptHandler(
                type=ast.Name(id="BaseException", ctx=ast.Load()),
                name=None,
                body=self._hits(probes, anchor) + [ast.Raise(exc=None, cause=None)],
            )
            _at(handler, anchor.lineno, anchor.col_offset)
            for probe in handler.body[:-1]:
                _at(probe, anchor.lineno, anchor.col_offset)
            node.handlers.append(handler)  # type: ignore[attr-defined]
            self.inserted += 1
        return node

    def visit_Try(self, node: ast.AST):
        # Its `finally`, its handlers, and what clears a handler's name.
        return self._in_block(self._try, node, 3)

    visit_TryStar = visit_Try

    # -- match ---------------------------------------------------------------

    def visit_Match(self, node: ast.Match) -> ast.AST:
        plan = self.probes.matches.get((node.lineno, node.col_offset))
        node = self.generic_visit(node)  # type: ignore[assignment]
        if plan is None:
            return node
        cases, no_case = plan
        for index, case in enumerate(node.cases):
            selected, _, _ = cases[index]
            anchor = case.body[0]
            probes = [selected]
            if no_case is not None:
                probes.append(no_case[0])
            probes += [missed for _, missed, irrefutable in cases[:index] if not irrefutable]
            # A later irrefutable case is "not selected" exactly when an
            # earlier one was.
            probes += [missed for _, missed, irrefutable in cases[index + 1 :] if irrefutable]
            case.body[0:0] = self._hits(probes, anchor)
        if not any(irrefutable for _, _, irrefutable in cases):
            probes = [missed for _, missed, irrefutable in cases if not irrefutable]
            if no_case is not None:
                probes.append(no_case[1])
            # match_case has no source coordinates; its pattern does.
            anchor = node.cases[-1].pattern
            wildcard = ast.match_case(
                pattern=ast.MatchAs(pattern=None, name=None),
                guard=None,
                body=self._hits(probes, anchor) or [ast.Pass()],
            )
            _at(wildcard.pattern, anchor.lineno, anchor.col_offset)
            for statement in wildcard.body:
                _at(statement, anchor.lineno, anchor.col_offset)
            node.cases.append(wildcard)
            self.inserted += 1
        return node

    def generic_visit(self, node: ast.AST) -> ast.AST:
        values = node.__dict__
        for field in node._fields:
            value = values.get(field)
            if isinstance(value, list):
                if value and all(isinstance(item, ast.stmt) for item in value):
                    setattr(node, field, self._body(value))
                else:
                    setattr(
                        node,
                        field,
                        [self.visit(item) if isinstance(item, ast.AST) else item for item in value],
                    )
            # One without fields, as `ctx` and an operator are, has nothing in it.
            elif isinstance(value, ast.AST) and value._fields:
                setattr(node, field, self.visit(value))
        return node

    def _function(self, node: ast.AST) -> ast.AST:
        k = self.probes.functions.get(_key(node))  # type: ignore[arg-type]
        outer = self.vectors
        # One that looks at its own locals is to find the program's alone.
        looks = self.locals_named and _uses_locals(node)
        self.vectors = None if looks else {}
        around = self.askers, self.blocks, self.deepest
        self.askers = None if looks or isinstance(node, ast.AsyncFunctionDef) else 0
        self.blocks = self.deepest = 0
        node = self.generic_visit(node)
        self.vectors = outer
        body = node.body  # type: ignore[attr-defined]
        # The entry probe is the first statement, after a docstring so
        # `__doc__` is what the file says it is.
        position = 1 if _is_docstring(body[0]) else 0
        if k is not None:
            first = body[0]
            anchor = body[position] if position < len(body) else first
            # The first statement's probe, right here, stands for the entry.
            head = self.probes.entry_heads.get(k)
            if not self._heads(anchor, head):
                body.insert(position, self._hit(k, anchor.lineno, anchor.col_offset))
        if (self.askers or 0) > 1 and self.deepest <= MOST_BLOCKS:
            self._hold(body, position)
        self.askers, self.blocks, self.deepest = around
        return node

    def _hold(self, body: list, position: int) -> None:
        """Have a function with a loop take its slot once, `last, mark, own =
        hits().seen`, for its hits to store into: fetching it, a call, is most
        of what a store costs. Each probe first asks whether its byte was
        last stored for this very slot, `if last[k] is not mark: own[k] = 1;
        last[k] = mark`. A test can call the same function in a loop of
        its own, so the probes outside the loop can repeat too.

        A byte is in the slot as soon as anything has reached it, as ever: a
        process that is killed keeps it. Nothing is cleared between tests:
        each slot's context brings a mark of its own.

        The locals are deleted on the way out: an exception's traceback keeps
        the frame, and shows what is in it.
        """
        once: list = []
        repeated: list = []
        suspends: list = []
        self._hits_of(body, once, repeated, suspends)
        # A caller may repeat the whole function. For a loop with a single
        # probe, share the lookup when three other probes can reuse it.
        # Leave such a short loop alone if it must refresh after a yield.
        if not repeated or (len(repeated) == 1 and (len(once) < 3 or suspends)):
            return
        own, last, mark = (self.hits + name for name in (OWN, LAST, MARK))
        line, column = body[position].lineno, body[position].col_offset

        def name(of: str, context: ast.expr_context) -> ast.expr:
            return ast.Name(id=of, ctx=context, lineno=line, col_offset=column, end_lineno=line, end_col_offset=column)

        for statements, index in once + repeated:
            hit = statements[index]
            at = {"lineno": hit.lineno, "col_offset": hit.col_offset,
                  "end_lineno": hit.lineno, "end_col_offset": hit.col_offset}
            hit._scv_byte.value = ast.Name(id=own, ctx=_LOAD, **at)
            # Its index is already positioned, either a constant or the
            # local that accumulated a decision's vector. All three uses
            # read it, no visitor changes it after this.
            byte = hit._scv_byte.slice
            seen = ast.Name(id=last, ctx=_LOAD, **at)
            tick = ast.Name(id=mark, ctx=_LOAD, **at)
            check = ast.Subscript(value=seen, slice=byte, ctx=_LOAD, **at)
            write = ast.Subscript(value=seen, slice=byte, ctx=_STORE, **at)
            other = ast.Compare(left=check, ops=[ast.IsNot()], comparators=[tick], **at)
            kept = ast.Assign(targets=[write], value=tick, **at)
            statements[index] = ast.If(test=other, body=[hit, kept], orelse=[], **at)
        names = last, mark, own
        targets = [name(of, ast.Store()) for of in names]
        slot = ast.Call(func=ast.Name(id=self.hits, ctx=ast.Load()), args=[], keywords=[])
        fetch = ast.Assign(
            targets=[ast.Tuple(elts=targets, ctx=ast.Store())],
            value=ast.Attribute(value=slot, attr="seen", ctx=ast.Load()),
        )
        # A generator can resume in a different test, even by throw()
        # or close(). Release the slot before yielding and fetch the
        # resuming context before running any more of the generator.
        for statements, index in reversed(suspends):
            statement = statements[index]
            release = ast.Assign(
                targets=[name(of, ast.Store()) for of in names], value=ast.Constant(value=None)
            )
            resume = _at(copy.deepcopy(fetch), statement.lineno, statement.col_offset)
            around = ast.Try(body=[statement], handlers=[], orelse=[], finalbody=[resume])
            statements[index:index + 1] = [
                _at(release, statement.lineno, statement.col_offset),
                ast.copy_location(around, statement),
            ]
        clear = ast.Delete(targets=[name(of, ast.Del()) for of in names])
        inner = ast.Try(body=body[position:], handlers=[], orelse=[], finalbody=[_at(clear, line, column)])
        inner.lineno, inner.col_offset = line, column
        inner.end_lineno, inner.end_col_offset = body[-1].end_lineno, body[-1].end_col_offset
        body[position:] = [_at(fetch, line, column), inner]

    def _hits_of(self, body: list, once: list, repeated: list, suspends: list) -> None:
        """Where the hits of a function are in its statements: those in the
        body of a loop into `repeated`."""
        for index, statement in enumerate(body):
            if getattr(statement, "_scv_byte", None) is not None:
                once.append((body, index))
            elif getattr(statement, "_scv_suspends", False):
                suspends.append((body, index))
            elif not isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                looped = isinstance(statement, (ast.For, ast.While))
                values = statement.__dict__
                for field in statement._fields:
                    value = values.get(field)
                    if type(value) is list and value:
                        into = repeated if looped and field == "body" else once
                        if isinstance(value[0], ast.stmt):
                            self._hits_of(value, into, repeated, suspends)
                        # Handlers and cases have statements of their own.
                        elif isinstance(value[0], (ast.ExceptHandler, _CASE)):
                            for item in value:
                                self._hits_of(item.body, into, repeated, suspends)

    def visit_ClassDef(self, node: ast.ClassDef) -> ast.AST:
        outer = self.vectors, self.askers
        self.vectors = self.askers = None
        node = self.generic_visit(node)  # type: ignore[assignment]
        self.vectors, self.askers = outer
        return node

    visit_FunctionDef = _function
    visit_AsyncFunctionDef = _function

    def visit_Lambda(self, node: ast.Lambda) -> ast.AST:
        askers = self.askers
        node = self.generic_visit(node)  # type: ignore[assignment]
        # A `yield` in it is its own.
        self.askers = askers
        k = self.probes.lambdas.get(
            (node.lineno, node.col_offset, node.end_lineno, node.end_col_offset)
        )
        if k is not None:
            # A lambda has no statements: its body is wrapped in a call that
            # records the entry and hands the value back unchanged.
            node.body = _at(
                ast.Call(
                    func=ast.Name(id=self.value, ctx=ast.Load()),
                    args=[ast.Constant(value=k), node.body],
                    keywords=[],
                ),
                node.body.lineno,
                node.body.col_offset,
            )  # type: ignore[assignment]
            self.inserted += 1
        return node




def instrument_sites(tree: ast.Module, sites: SiteProbes, alias: str) -> None:
    """Record an assertion site before the first statement on each of its lines."""
    seen: set[int] = set()

    def walk(statements: list) -> None:
        index = 0
        while index < len(statements):
            statement = statements[index]
            if statement.lineno in sites.lines and statement.lineno not in seen:
                seen.add(statement.lineno)
                call = ast.Expr(
                    value=ast.Call(
                        func=ast.Name(id=alias, ctx=ast.Load()),
                        args=[ast.Constant(value=sites.relative), ast.Constant(value=statement.lineno)],
                        keywords=[],
                    )
                )
                statements.insert(index, _at(call, statement.lineno, statement.col_offset))
                index += 1
            for field, value in _fields(statement):
                if isinstance(value, list) and value and all(isinstance(item, ast.stmt) for item in value):
                    walk(value)
                elif isinstance(value, list):
                    for item in value:
                        if isinstance(item, ast.AST):
                            for _, inner in _fields(item):
                                if isinstance(inner, list) and inner and all(isinstance(x, ast.stmt) for x in inner):
                                    walk(inner)
            index += 1

    walk(tree.body)


class _MutantProbes(ast.NodeTransformer):
    """Wraps each expression a mutant's value probe observes, by its span,
    in a call that gives the program the expression's own value and records
    whether the mutant's would have differed (`docs/design/python-mutants.md`).

    Runs before the coverage probes, which find the wrapped expressions by
    the same spans: the call takes the wrapped expression's position.
    """

    # The order probes of one span are applied in: the expression's own
    # operator first, then what is done with its value.
    ORDER = {"compare": 0, "arith": 0, "sign": 0, "method": 0, "none": 1, "iffalse": 2, "iftrue": 2}

    def __init__(self, plans, names) -> None:
        self.names = names
        self.by_span: dict = {}
        for plan in plans:
            (line, column), (end_line, end_column) = plan["span"]
            self.by_span.setdefault((line, column, end_line, end_column), []).append(plan)
        for probes in self.by_span.values():
            probes.sort(key=lambda plan: self.ORDER.get(plan["kind"], 3))

    def _call(self, name, arguments, node):
        # The call takes the expression's span, which the coverage probes
        # find it by; what it adds -- its name, its constants -- an empty
        # span at its start, which no probe names.
        function = _at(ast.Name(id=self.names[name], ctx=ast.Load()), node.lineno, node.col_offset)
        for argument in arguments:
            if isinstance(argument, ast.Constant) and not hasattr(argument, "lineno"):
                _at(argument, node.lineno, node.col_offset)
        call = ast.Call(func=function, args=arguments, keywords=[])
        return ast.copy_location(call, node)

    def visit(self, node):
        node = super().visit(node)
        if not isinstance(node, ast.expr) or not hasattr(node, "end_col_offset"):
            return node
        plans = self.by_span.get((node.lineno, node.col_offset, node.end_lineno, node.end_col_offset))
        if not plans:
            return node
        constant = ast.Constant
        for plan in plans:
            kind = plan["kind"]
            if kind == "compare" and isinstance(node, ast.Compare) and len(node.ops) == 1:
                node = self._call(
                    "mutant_compare",
                    [constant(plan["site"]), constant(plan["original"]), node.left, node.comparators[0]],
                    node,
                )
            elif kind == "arith" and isinstance(node, ast.BinOp):
                node = self._call(
                    "mutant_arith",
                    [constant(plan["site"]), constant(plan["original"]), constant(plan["mutated"]), node.left, node.right],
                    node,
                )
            elif kind == "sign" and isinstance(node, ast.UnaryOp):
                node = self._call(
                    "mutant_sign",
                    [constant(plan["site"]), constant(plan["original"]), constant(plan["mutated"]), node.operand],
                    node,
                )
            elif kind == "method" and isinstance(node, ast.Attribute) and isinstance(node.ctx, ast.Load):
                node = self._call(
                    "mutant_method",
                    [constant(plan["site"]), node.value, constant(node.attr), constant(plan["mutated"])],
                    node,
                )
            elif kind == "none":
                node = self._call("mutant_none", [constant(plan["site"]), node], node)
        tests = [plan for plan in plans if plan["kind"] in ("iffalse", "iftrue")]
        if tests:
            sites = {plan["kind"]: plan["site"] for plan in tests}
            node = self._call(
                "mutant_test",
                [constant(sites.get("iffalse")), constant(sites.get("iftrue")), node],
                node,
            )
        return node


_BINARY = {
    "__add__": ast.Add, "__sub__": ast.Sub, "__mul__": ast.Mult, "__truediv__": ast.Div,
    "__floordiv__": ast.FloorDiv, "__mod__": ast.Mod, "__pow__": ast.Pow, "__lshift__": ast.LShift,
    "__rshift__": ast.RShift, "__and__": ast.BitAnd, "__or__": ast.BitOr, "__xor__": ast.BitXor,
    "__matmul__": ast.MatMult,
}


class _DecidedNone(ast.NodeTransformer):
    """`mn(site, value)` becomes `value if g[i] else mn(site, value, g, i)`,
    and `ma(site, op, mutated, a, b)` `a op b if g[i] else ma(..., g, i)`,
    `g` a list of the module's guards that start false: once a test has seen
    the site's mutant give another value, the mutant is infected, the
    runtime sets `g[i]`, and the program's own expression runs without a
    call. A list keeps the module's globals as they were, which Python's
    lookups of them are specialised on. Only a small expression is written
    twice."""

    LIMIT = 40

    def __init__(self, names: dict[str, str]):
        self.none = names["mutant_none"]
        self.arith = names["mutant_arith"]
        self.guards = names["mutant_decided"]
        self.count = 0

    def visit_Call(self, node: ast.Call) -> ast.AST:
        self.generic_visit(node)
        if not isinstance(node.func, ast.Name):
            return node
        if node.func.id == self.none and len(node.args) == 2:
            value = node.args[1]
        elif node.func.id == self.arith and len(node.args) == 5 and node.args[1].value in _BINARY:
            _, operator, _, left, right = node.args
            value = ast.BinOp(left=left, op=_BINARY[operator.value](), right=right)
            _at(value.op, node.lineno, node.col_offset)
            value.lineno, value.col_offset = node.lineno, node.col_offset
            value.end_lineno, value.end_col_offset = node.end_lineno, node.end_col_offset
        else:
            return node
        if sum(1 for _ in ast.walk(value)) > self.LIMIT:
            return node
        index = self.count
        self.count += 1
        guards = ast.Name(id=self.guards, ctx=ast.Load())
        node.args += [_at(guards, node.lineno, node.col_offset), _at(ast.Constant(index), node.lineno, node.col_offset)]
        test = _at(
            ast.Subscript(value=ast.Name(id=self.guards, ctx=ast.Load()), slice=ast.Constant(index), ctx=ast.Load()),
            node.lineno,
            node.col_offset,
        )
        guarded = ast.IfExp(test=test, body=copy.deepcopy(value), orelse=node)
        guarded.lineno, guarded.col_offset = node.lineno, node.col_offset
        guarded.end_lineno, guarded.end_col_offset = node.end_lineno, node.end_col_offset
        return guarded


def instrument(tree: ast.Module, probes, report=None, text: bytes | None = None) -> ast.Module:
    """Insert the plan's probes into a parsed module, in place. `text` is what
    it was parsed from, where that is known: searched for the names a file may
    not have, it answers for nearly every file without a walk of its tree."""
    if isinstance(probes, SiteProbes):
        alias = choose_alias(tree, "s", text)
        instrument_sites(tree, probes, alias)
        _import_aliases(tree, {"site_probe": alias})
        return tree
    taken = _identifiers(tree, text)
    names = {}
    mutant_probes = getattr(probes, "mutant_probes", None)
    for attribute, stem in PROBE_NAMES.items():
        # A module with no mutant probe binds none of their names, as a plain
        # run's modules did before there were any.
        if attribute.startswith("mutant_") and not mutant_probes:
            continue
        candidate = f"_scv_{stem}"
        counter = 0
        while candidate in taken:
            counter += 1
            candidate = f"_scv_{stem}{counter}"
        taken.add(candidate)
        names[attribute] = candidate
    if mutant_probes:
        _MutantProbes(mutant_probes, names).visit(tree)
    inserter = _Inserter(probes, names, not _LOCALS.isdisjoint(taken))
    inserter.visit(tree)
    guards = 0
    if mutant_probes:
        decided = _DecidedNone(names)
        decided.visit(tree)
        guards = decided.count
    after = _import_aliases(tree, names)
    if guards:
        # Every guard starts false, so the first evaluation of each site
        # calls its probe.
        anchor = tree.body[after - 1]
        start = ast.Assign(
            targets=[ast.Name(id=names["mutant_decided"], ctx=ast.Store())],
            value=ast.BinOp(left=ast.List(elts=[ast.Constant(False)], ctx=ast.Load()), op=ast.Mult(), right=ast.Constant(guards)),
        )
        tree.body.insert(after, _at(start, anchor.lineno, anchor.col_offset))
    if report is not None:
        for limitation in inserter.limitations:
            report(*limitation)
    return tree


def _import_aliases(tree: ast.Module, names: dict[str, str]) -> int:
    # The aliases are read from `__supercov_probes__`, which the runtime
    # puts in builtins, so the probes resolve in whatever namespace the file
    # is executed in. Not an import: a module's import statements are what
    # the program itself can observe (a hooked `__import__`, an import
    # tracker in a child process), and a measured module must not be seen
    # importing anything it does not import itself. After the docstring and
    # any `from __future__` imports, which nothing may precede.
    position = 0
    while position < len(tree.body) and (
        _is_future_import(tree.body[position])
        or (position == 0 and _is_docstring(tree.body[position]))
    ):
        position += 1
    anchor = tree.body[position] if position < len(tree.body) else None
    line, column = (anchor.lineno, anchor.col_offset) if anchor is not None else (1, 0)
    fallback = ast.parse(_bindings(names)).body
    for statement in fallback:
        _at(statement, line, column)
    tree.body[position:position] = fallback
    return position + len(fallback)


def _bindings(names: dict[str, str]) -> str:
    # Fail-safe: probed bytecode can outlive the run in a cache Supercov does
    # not own -- pytest's rewriter caches what it compiles -- and a plain run
    # loading it must still import. Without the runtime the name is not in
    # builtins and the aliases become sinks that accept every probe and
    # record nothing.
    targets = ", ".join(names.values())
    values = ", ".join(f"__supercov_probes__.{attribute}" for attribute in names)
    # Conditions take an inversion flag *after* the value. One generic
    # last-argument sink changes program behavior when cached code outlives
    # the runtime. Keep the callable signatures' value positions explicit.
    fallbacks = {
        "condition_probe": "lambda d, i, value, inverted: not not value",
        "decision_probe": "lambda d, value: not not value",
        "condition_value_probe": "lambda d, i, value, inverted: value",
        "decision_value_probe": "lambda d, value, short=None, slots=None: value",
        "single_probe": "lambda k, value: not not value",
        "iter_probe": "lambda entered, zero, iterable, deferred=False: iterable",
        "site_probe": "lambda file, line: None",
        "mutant_compare": "lambda site, op, a, b: getattr(__import__('operator'), op)(a, b)",
        "mutant_arith": "lambda site, op, mutated, a, b, guards=None, index=0: getattr(__import__('operator'), op)(a, b)",
        "mutant_none": "lambda site, value, guards=None, index=0: value",
        "mutant_sign": "lambda site, op, mutated, operand: getattr(__import__('operator'), op)(operand)",
        "mutant_method": "lambda site, receiver, name, mutated: getattr(receiver, name)",
        "mutant_test": "lambda false_site, true_site, value: value",
        "mutant_decided": "frozenset()",
    }
    sinks = "\n".join(
        f"    {alias} = {fallbacks.get(attribute, '_scv_sink')}"
        for attribute, alias in names.items()
    )
    return (
        f"try:\n    {targets}, = {values},\nexcept NameError:\n"
        f"    class _scv_none:\n        def __getitem__(self, key):\n            return None\n"
        f"    class _scv_sink:\n        def __setitem__(self, key, value):\n            pass\n"
        f"        seen = property(lambda self: (_scv_none(), None, self))\n"
        f"        def __call__(self, *arguments):\n            return arguments[-1] if arguments else self\n"
        f"    _scv_sink = _scv_sink()\n{sinks}\n"
    )


def pickled(attribute: str) -> tuple:
    """What the object `attribute` is a method of is pickled as: the one that
    has it in the process that loads the pickle, or one with its sink.

    cloudpickle, and with it joblib, Ray and Dask, sends a function that
    another process cannot import as its code and the globals that names, the
    probes among them.
    """
    bindings = _bindings({name: name for name in PROBE_NAMES})
    methods = {"get": "hits_get", **{f"_{name}": name for name in PROBE_NAMES}}
    return eval, (
        f"(lambda space: (exec({bindings!r}, space), getattr(space[{attribute!r}], '__self__', None)"
        f" or type('probes', (), {{name: staticmethod(space[probe]) for name, probe in {methods!r}.items()}}))[1])({{}})",
    )
