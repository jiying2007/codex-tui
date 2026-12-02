"""Negative controls for the collaboration evidence observer."""
import unittest
from handoff_regression import MOCK, TASK, validate_wire

class HandoffObserver(unittest.TestCase):
    def test_fixture_compiles(self):
        compile(MOCK, "isolated-native-fixture", "exec")

    def test_wire_negative_controls(self):
        read = {"method": "thread/read", "params": {"threadId": "recipient"}}
        start = {"method": "turn/start", "params": {"threadId": "recipient",
                 "input": [{"text": "[WorkRef fixture]\n" + TASK}]}, "reservationAtStart": True}
        validate_wire([read, start], True)
        validate_wire([read], False)
        for rows in ([start], [start, read], [read, start, start],
                     [read, dict(start, reservationAtStart=False)],
                     [read, {"method": "turn/steer"}]):
            with self.subTest(rows=rows), self.assertRaises(RuntimeError):
                validate_wire(rows, True)

if __name__ == "__main__":
    unittest.main()
