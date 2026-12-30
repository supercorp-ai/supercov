import unittest

from verdicts import compare, verdicts


ID = "Foo.cs:1:4-1:9:BooleanLiteral:false"
OTHER = [(("Foo.cs", 1, 4, 1, 9), "Boolean", "false", "Killed")]


class Verdicts(unittest.TestCase):
    def test_only_repeat_differs(self):
        counts, conflicts = compare({ID: "killed"}, {ID: "survived"}, OTHER)
        self.assertEqual([{"judgedByBoth": 1, "same": n} for n in (1, 0)], counts)
        self.assertEqual(list(conflicts.values()), [{"again": "survived"}])

    def test_replay_once_when_both_differ(self):
        _, conflicts = compare({ID: "survived"}, {ID: "no-coverage"}, OTHER)
        self.assertEqual(list(conflicts.values()), [{"first": "survived", "again": "no-coverage"}])

    def test_incomplete_or_duplicate_reports_fail(self):
        one = {ID: "killed"}
        row = b'{"id":"a","status":"killed"}\n'
        for data in (b"", row * 2):
            with self.assertRaises(ValueError):
                verdicts(data)
        for again, theirs in (({}, OTHER), (one, OTHER * 2), ({ID: "unviable"}, OTHER)):
            with self.assertRaises(ValueError):
                compare(one, again, theirs)
