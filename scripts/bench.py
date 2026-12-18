"""Local hook benchmark. Only disposable data, no model calls or persistent cache."""
import json
import os
from pathlib import Path
import resource
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter

CLI = Path.home() / ".local/lib/umbra/umbra-native"


def bench(home):
    repo = home / "sample"
    repo.mkdir()
    data = home / "state"
    env = dict(HOME=str(home), TMPDIR=str(home), UMBRA_HOME=str(data),
               UMBRA_LAB=str(home), PATH="/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
               GIT_CONFIG_NOSYSTEM="1")

    def run(*args, payload=None):
        return subprocess.check_output(args, cwd=repo, env=env, input=json.dumps(payload), text=True)

    run("git", "init", "-qb", "main")
    source = repo / "sample.py"
    source.write_text("def sample(): return 1\n")
    run("git", "add", "sample.py")
    run("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
    run(CLI, "mode", "managed")
    samples = []
    for i in range(14):
        payload = dict(cwd=str(repo), session_id=f"trial-{i}", tool_name="Read",
                       tool_input=dict(file_path=str(source)))
        start = perf_counter()
        reply = run(CLI, "hook", "codex", "PostToolUse", payload=payload)
        elapsed = (perf_counter() - start) * 1000
        if json.loads(reply) != {}:
            raise RuntimeError("Unexpected hook output")
        if i >= 2:
            samples.append(elapsed)
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    stats = json.loads(run(CLI, "predict", "--stats", "--json"))
    if stats["mode"] != "shadow" or stats["collection"]["codex"]["tool"] != 14:
        raise RuntimeError("Incomplete synthetic observations")
    return dict(samples=len(samples), median_ms=round(median(samples), 2),
                peak_child_kib=peak // 1024 if sys.platform == "darwin" else peak,
                store_bytes=sum(p.stat().st_size for p in data.rglob("*") if p.is_file()))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="umbra-bench-") as tmp:
        print(json.dumps(bench(Path(tmp).resolve())))
