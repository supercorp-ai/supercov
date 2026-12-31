"""Supercov unittest adapter.

Installed by the runtime in every interpreter. It stays inert inside a pytest
process (the pytest adapter owns identity there, including pytest-run
`TestCase` classes) and otherwise assigns exact test and setup/call/teardown
identity around `unittest.TestCase` execution while recording the outcomes
`unittest.TestResult` reports. It computes no coverage.
"""

import sys as _sys
import unittest
import unittest.case

RUNNER = "unittest"
WORKER = "main"

# unittest leaves its own frames out of a failure's traceback, and knows them
# by this name in a module's globals. The wrappers below are on the way to
# every test method and every assertion, so each failure printed
# `File ".../supercov_unittest.py", line 67, in wrapper` and unittest's own
# `_callTestMethod` above the test's line, and a failed assertion ended in the
# wrapper where it ends at the test. pytest reads the same name for a TestCase.
__unittest = True


def _source_file(test):
    """Where the test method is defined.

    A unittest identity is a dotted module path, not a path, and an assertion
    map selects tests by file and name. A dynamically built case may have no
    module file.
    """
    try:
        module = _sys.modules.get(type(test).__module__)
        return getattr(module, "__file__", None)
    except Exception:
        return None


class _State:
    __slots__ = ("test_id", "phase", "statuses", "xfail")

    def __init__(self, test_id):
        self.test_id = test_id
        self.phase = None
        self.statuses = {}
        self.xfail = False


_active = {}


def install(runtime):
    if getattr(unittest.case.TestCase, "_supercov_patched", False):
        return

    def inert():
        return runtime.pytest_active or runtime.closed

    def enter(test, phase):
        if inert():
            return
        state = _active.get(id(test))
        if state is None:
            state = _active[id(test)] = _State(test.id())
        state.phase = phase
        state.statuses.setdefault(phase, "passed")
        runtime.switch({"worker": WORKER, "test": state.test_id, "retry": 0, "phase": phase})

    def bindings():
        # Copy only the recorder's variables. The test owns the others and
        # can set them in asyncSetUp for the test and its cleanups to read.
        return tuple((var, var.get()) for var in (runtime.context, runtime.hits_var, runtime.values))

    def bind(variables):
        for var, value in variables:
            var.set(value)

    def wrap_phase(owner, name, phase):
        original = getattr(owner, name)

        def wrapper(self, *args, **kwargs):
            enter(self, phase)
            if owner is unittest.case.TestCase or runtime.closed:
                return original(self, *args, **kwargs)
            # From 3.11 the case captures a Context when the suite is
            # collected, before either runner knows the test.
            context = getattr(self, "_asyncioTestContext", None)
            if context is not None:
                context.run(bind, bindings())
                return original(self, *args, **kwargs)

            # On 3.9 and 3.10 a single task takes each method off the
            # case's private queue. It calls task_done just before awaiting
            # the method. Bind in that task, leaving the await itself alone.
            # A wrapper around the await cuts off unittest's traceback
            # before the line of a failed assertion.
            queue = self._asyncioCallsQueue
            done = queue.task_done
            variables = bindings()

            def ready():
                done()
                bind(variables)

            queue.task_done = ready
            try:
                return original(self, *args, **kwargs)
            finally:
                del queue.task_done

        setattr(owner, name, wrapper)

    def wrap_phases(owner):
        wrap_phase(owner, "_callSetUp", "setup")
        wrap_phase(owner, "_callTestMethod", "call")
        wrap_phase(owner, "_callTearDown", "teardown")

    wrap_phases(unittest.case.TestCase)

    # unittest loads asyncio only if the suite actually uses it.
    runtime.probing.after_import("unittest.async_case", lambda module: wrap_phases(module.IsolatedAsyncioTestCase))

    # Every public assert* method marks the phase's first assertion. This
    # stays active under pytest too: a TestCase pytest runs asserts through
    # these methods, inside the call phase the pytest adapter entered.
    def wrap_assertion(name):
        original = getattr(unittest.case.TestCase, name)

        def wrapper(self, *args, **kwargs):
            if not runtime.closed:
                runtime.assertion()
            return original(self, *args, **kwargs)

        wrapper.__name__ = name
        wrapper.__doc__ = original.__doc__
        setattr(unittest.case.TestCase, name, wrapper)

    for name in dir(unittest.case.TestCase):
        if name.startswith("assert") and not name.startswith("assert_") and callable(getattr(unittest.case.TestCase, name)):
            wrap_assertion(name)

    def record(test, status, xfail=False):
        state = _active.get(id(test))
        # A test its decorator skips is reported before any phase is
        # entered; it is still a test with an outcome, and stopTest follows.
        if state is None and status == "skipped" and isinstance(test, unittest.case.TestCase):
            state = _active[id(test)] = _State(test.id())
            state.phase = "call"
        if state is None or state.phase is None:
            return
        state.statuses[state.phase] = status
        state.xfail = state.xfail or xfail

    def wrap_result(name, status, xfail=False):
        original = getattr(unittest.TestResult, name)

        def wrapper(self, test, *args, **kwargs):
            if not inert():
                record(test, status, xfail)
            return original(self, test, *args, **kwargs)

        setattr(unittest.TestResult, name, wrapper)

    wrap_result("addError", "failed")
    wrap_result("addFailure", "failed")
    wrap_result("addSkip", "skipped")
    wrap_result("addExpectedFailure", "skipped", xfail=True)
    wrap_result("addUnexpectedSuccess", "passed", xfail=True)

    original_sub_test = unittest.TestResult.addSubTest

    def add_sub_test(self, test, subtest, err):
        if not inert() and err is not None:
            record(test, "failed")
        return original_sub_test(self, test, subtest, err)

    unittest.TestResult.addSubTest = add_sub_test

    original_stop = unittest.TestResult.stopTest

    def stop_test(self, test):
        if not inert():
            state = _active.pop(id(test), None)
            if state is not None:
                for phase in ("setup", "call", "teardown"):
                    status = state.statuses.get(phase)
                    if status is not None:
                        runtime.outcome(WORKER, state.test_id, 0, phase, status, state.xfail, RUNNER, _source_file(test))
                runtime.switch(None)
        return original_stop(self, test)

    unittest.TestResult.stopTest = stop_test
    unittest.case.TestCase._supercov_patched = True
