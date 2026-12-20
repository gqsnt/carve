"""Exit races in the Linux replay-load observer."""
from pathlib import Path
import subprocess
import unittest
from unittest.mock import Mock, patch

from evidence import Invalid
from loopback import confirm_client_exit


class ClientExit(unittest.TestCase):
    def setUp(self):
        self.client = Mock(pid=1)
        self.client.poll.return_value = None

    def test_missing_live_sample_is_invalid_even_if_client_will_exit(self):
        self.client.wait.return_value = 0
        for status in ("", "State:\tR (running)\nVmSize:\t64 kB\n"):
            with patch.object(Path, "read_text", return_value=status):
                with self.assertRaisesRegex(Invalid, "lost client sensor"):
                    confirm_client_exit(self.client)
        self.client.wait.assert_not_called()

    def test_released_memory_requires_successful_reap(self):
        with patch.object(Path, "read_text", return_value="State:\tZ (zombie)\n"):
            self.client.wait.return_value = 0
            confirm_client_exit(self.client)
            self.client.wait.assert_called_once_with(timeout=.25)
            self.client.wait.return_value = 1
            with self.assertRaises(Invalid):
                confirm_client_exit(self.client)
            self.client.wait.side_effect = subprocess.TimeoutExpired("load", .25)
            with self.assertRaises(subprocess.TimeoutExpired):
                confirm_client_exit(self.client)

    def test_reaped_child_still_requires_success(self):
        self.client.poll.return_value = 0
        confirm_client_exit(self.client)
        self.client.poll.return_value = -9
        with self.assertRaises(Invalid):
            confirm_client_exit(self.client)
        self.client.wait.assert_not_called()


if __name__ == "__main__":
    unittest.main()
