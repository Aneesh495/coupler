"""Exercise verifier accounting independently of the native compiler."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("verify_qasm.py")

class VerifierTests(unittest.TestCase):
    def run_fixture(self, files, binary):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root/"scripts/python").mkdir(parents=True)
            script=root/"scripts/python/verify_qasm.py"
            shutil.copyfile(SCRIPT,script)
            (root/"circuits").mkdir()
            (root/"target/release").mkdir(parents=True)
            executable=root/"target/release/coupler"
            executable.write_text("#!"+sys.executable+"\n"+binary)
            executable.chmod(0o755)
            for name,data in files.items():
                (root/"circuits"/name).write_bytes(data)
            return subprocess.run([sys.executable,str(script)],capture_output=True,text=True,timeout=10)

    def test_only_successful_circuits_count_as_verified_lines(self):
        r=self.run_fixture({"a.qasm":b"one\ntwo\n","b.qasm":b"bad\n"*3},
                           "import sys\nraise SystemExit(1 if sys.argv[-1].endswith('b.qasm') else 0)\n")
        self.assertEqual(r.returncode,1,r.stderr)
        self.assertIn("1/2 circuits passed",r.stdout)
        self.assertIn("Total Verified OpenQASM 3.0 Code: 2 lines",r.stdout)

    def test_invalid_encoding_does_not_abort_remaining_circuits(self):
        r=self.run_fixture({"a.qasm":b"\xff","b.qasm":b"ok\n"},"raise SystemExit(0)\n")
        self.assertEqual(r.returncode,1,r.stderr)
        self.assertIn("FAIL : circuits/a.qasm",r.stdout)
        self.assertIn("PASS : circuits/b.qasm",r.stdout)
        self.assertIn("1/2 circuits passed",r.stdout)
        self.assertNotIn("Traceback",r.stderr)

    def test_all_successful_circuits_and_empty_corpus(self):
        r=self.run_fixture({"a.qasm":b"ok\n"},"raise SystemExit(0)\n")
        self.assertEqual(r.returncode,0,r.stderr)
        self.assertIn("1/1 circuits passed",r.stdout)
        r=self.run_fixture({},"raise SystemExit(0)\n")
        self.assertEqual(r.returncode,1)
        self.assertIn("No .qasm benchmarks",r.stderr)

if __name__=="__main__":
    unittest.main()
