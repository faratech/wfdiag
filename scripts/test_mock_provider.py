"""Exercise the same loopback bind and identity handoff as the Windows harness."""

from contextlib import ExitStack
import http.client
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parent
PROVIDER = ROOT / "lib" / "mock-provider.py"


class LocalMockTests(unittest.TestCase):
    def test_two_fixtures_publish_their_own_listener_and_instance(self):
        with ExitStack() as stack:
            active = []
            for _ in range(2):
                folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))
                script = folder / PROVIDER.name
                shutil.copyfile(PROVIDER, script)
                proc = stack.enter_context(subprocess.Popen(
                    [sys.executable, "-u", str(script), "--port", "0", "--signal-ready"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                ))
                stack.callback(proc.terminate)
                descriptor = folder / "mock-provider.ready.json"
                end = time.monotonic() + 10
                while not descriptor.exists() and proc.poll() is None and time.monotonic() < end:
                    time.sleep(0.025)
                self.assertTrue(descriptor.is_file(), "mock never signalled readiness")
                data = json.loads(descriptor.read_text(encoding="utf-8"))
                self.assertEqual(data["pid"], proc.pid)
                self.assertRegex(data["instance"], r"^[0-9a-f]{32}$")
                self.assertTrue(0 < data["port"] <= 65535)
                active.append(data)

            self.assertNotEqual(active[0]["instance"], active[1]["instance"])
            self.assertNotEqual(active[0]["port"], active[1]["port"])
            for data in active:
                connection = http.client.HTTPConnection("127.0.0.1", data["port"], timeout=5)
                try:
                    connection.request("GET", "/v1/models")
                    response = connection.getresponse()
                    self.assertEqual(response.status, 200)
                    self.assertEqual(response.getheader("X-WFDiag-Instance"), data["instance"])
                    self.assertEqual(json.loads(response.read()), {"data": []})
                finally:
                    connection.close()

    def test_review_checks_the_live_fixture_and_disallows_redirects(self):
        script = (ROOT / "test-reactor-ai-flows.ps1").read_text(encoding="utf-8")
        self.assertIn("$request.Proxy = $null", script)
        self.assertIn("$request.AllowAutoRedirect = $false", script)
        self.assertIn("$listeners[0].OwningProcess -ne $mockDescriptor.pid", script)
        self.assertIn('$response.Headers["X-WFDiag-Instance"] -ceq $Instance', script)
        self.assertLess(script.index('$evidence.startupStage = "ready"'),
                        script.index("customEndpoint = $mockEndpoint"))
        self.assertLess(script.index("if (-not (Test-MockResponse"),
                        script.index("Invoke-UiaButtonElement -Element $review.element"))
        self.assertIn("already occupied", script)


if __name__ == "__main__":
    unittest.main()
