"""Check that the wheel's executable writes a dummy Plutus V1 redeemer."""

import json
import pathlib
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    output = pathlib.Path(tmp) / "dummy.json"
    subprocess.run([sys.argv[1], "--plutus-v1", "--out-file", str(output)], check=True)
    data = json.loads(output.read_text(encoding="utf-8"))
    assert data["constructor"] == 0 and len(data["fields"]) == 9
