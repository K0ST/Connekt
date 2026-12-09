"""Run a scripted Hub as a real child under the system shell."""

from pathlib import Path
import subprocess
import tempfile
from unittest import TestCase, mock


def make_mock_daemon(test: TestCase, body: str) -> Path:
    folder = tempfile.TemporaryDirectory()
    test.addCleanup(folder.cleanup)
    script = Path(folder.name) / "hub"
    script.write_text(body)
    popen = subprocess.Popen

    def launch(command, *args, **kwargs):
        # macOS can inspect a newly created executable for longer than the
        # handshake deadlines being tested. The system shell reads this file
        # as input while still providing a real PID, pipes and exit status.
        if isinstance(command, list) and command and command[0] == str(script):
            command = ["/bin/sh", *command]
        return popen(command, *args, **kwargs)

    patch = mock.patch.object(subprocess, "Popen", launch)
    patch.start()
    test.addCleanup(patch.stop)
    return script
