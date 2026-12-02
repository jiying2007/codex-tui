"""Negative controls for external writer evidence."""
import unittest
from external_writer_regression import MOCK, THREAD, validate_wire


class ExternalWriterObserver(unittest.TestCase):
    def test_fixture_compiles(self):
        compile(MOCK, "external-writer-native-fixture", "exec")

    def test_wire_rejects_any_turn_or_repeated_acquisition(self):
        read = {"method": "thread/read", "params": {"threadId": THREAD}}
        resume = {"method": "thread/resume", "params": {"threadId": THREAD}}
        validate_wire([read, read], "kernel")
        validate_wire([resume, read, read], "conflict")
        for rows in ([resume, read, read], [read], [read, read, {"method": "turn/start"}],
                     [read, read, {"method": "turn/steer"}],
                     [read, read, {"method": "turn/interrupt"}]):
            with self.subTest(rows=rows), self.assertRaises(RuntimeError):
                validate_wire(rows, "kernel")
        with self.assertRaises(RuntimeError):
            validate_wire([resume, resume, read, read], "conflict")


if __name__ == "__main__":
    unittest.main()
