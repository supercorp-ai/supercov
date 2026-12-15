import os
from pathlib import Path

import pytest

from app import shapes


@pytest.mark.flaky(reruns=1)
def test_worker_crash_keeps_committed_decision_evidence(request):
    marker = Path(os.environ["SUPERCOV_PYTHON_CRASH_MARKER"])
    if not marker.exists():
        # pytest-rerunfailures sends the retry count without waiting for
        # acknowledgement. Read it back over the same connection so xdist
        # cannot report the crash before the controller knows to retry.
        assert request.config.failures_db.get_test_reruns(request.node.nodeid) == 1
        marker.write_text("crashed", encoding="utf-8")
        shapes.negation(True, False)
        os._exit(17)
    assert shapes.negation(True, True) == "both"
