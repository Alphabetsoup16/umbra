"""Local hook benchmark. Only disposable data, no model calls or persistent cache."""
import argparse
from collections import Counter
from hashlib import blake2b
import json
import sqlite3
from pathlib import Path
import resource
from statistics import median, quantiles
import subprocess
import sys
import tempfile
from time import perf_counter, sleep, time

CLI = Path.home() / ".local/lib/umbra/umbra-native"


def expected_sessions(project, view, samples):
    # Mirror the public keyed session encoding, without recording prompt text.
    def token(parts):
        return blake2b(json.dumps(parts).encode(), key=project, digest_size=16).hexdigest()
    return [token([token(["codex", f"{view}-{i}"])]) for i in range(samples)]


def verify_writes(db, start, view, samples):
    project, = db.execute("SELECT project FROM episodes LIMIT 1").fetchone()
    expected = Counter(expected_sessions(project, view, samples))
    actual = Counter(row[0] for row in db.execute(
        "SELECT json_extract(scores,'$.v3.session') FROM episodes WHERE rowid>?", (start,)))
    if actual != expected:
        raise RuntimeError(f"{view}: missing, duplicate or unexpected sessions")


def stress(cli, repo, data, env):
    """Overlap near-capacity reads with writes, checking exact retention."""
    samples = 5
    rows = 15900
    result = {}
    db = sqlite3.connect(data / "predict/state.sqlite")
    try:
        # Repeat actual, synthetic hook payloads. Leave headroom for all writes.
        records = db.execute("SELECT * FROM episodes ORDER BY rowid").fetchall()
        now = int(time())
        def copies():
            for i in range(rows):
                row = records[i % len(records)]
                scores = json.loads(row[6])
                scores["v3"]["sid"] = str(i // 50)
                yield (*row[:5], now - rows + i, json.dumps(scores, separators=(",", ":")), 0)
        with db:
            db.execute("DELETE FROM episodes")
            db.executemany("INSERT INTO episodes VALUES(?,?,?,?,?,?,?,?)", copies())
        for view in ("control", "--summary", "--stats", "--readiness"):
            times = []
            before = db.execute("SELECT count(*) FROM episodes").fetchone()[0]
            start_id, = db.execute("SELECT max(rowid) FROM episodes").fetchone()
            for i in range(samples):
                reader = None
                if view != "control":
                    reader = subprocess.Popen([cli,"predict",view,"--json"],cwd=repo,env=env,
                                              stdout=subprocess.DEVNULL)
                try:
                    if reader:
                        sleep(.008)
                    start = perf_counter()
                    subprocess.run([cli,"hook","codex","UserPromptSubmit"],cwd=repo,env=env,
                                   input=json.dumps(dict(cwd=str(repo),session_id=f"{view}-{i}",
                                                         prompt="Locate sample")),text=True,
                                   stdout=subprocess.DEVNULL,timeout=10,check=True)
                    times.append((perf_counter()-start)*1000)
                    if reader and reader.wait(timeout=30):
                        raise RuntimeError(f"{view} failed")
                finally:
                    if reader and reader.poll() is None:
                        reader.kill()
                        reader.wait()
            verify_writes(db, start_id, view, samples)
            delta = db.execute("SELECT count(*) FROM episodes").fetchone()[0] - before
            result[view] = dict(retained=delta, expected=samples, median_ms=round(median(times),2),
                                max_ms=round(max(times),2))
            if delta != samples:
                raise RuntimeError(f"{view}: {delta} of {samples} observations retained")
    finally:
        db.close()
    return result


def bench(home,cli=CLI,full=False,files=0):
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
    run(cli, "mode", "managed")
    samples = []
    for i in range(14):
        payload = dict(cwd=str(repo), session_id=f"trial-{i}", tool_name="Read",
                       tool_input=dict(file_path=str(source)))
        start = perf_counter()
        reply = run(cli, "hook", "codex", "PostToolUse", payload=payload)
        elapsed = (perf_counter() - start) * 1000
        if json.loads(reply) != {}:
            raise RuntimeError("Unexpected hook output")
        if i >= 2:
            samples.append(elapsed)
    stats = json.loads(run(cli, "predict", "--stats", "--json"))
    if stats["mode"] != "shadow" or stats["collection"]["codex"]["tool"] != 14:
        raise RuntimeError("Incomplete synthetic observations")
    ordinary = sum(p.stat().st_size for p in data.rglob("*") if p.is_file())
    extra = stress(cli,repo,data,env) if full else {}
    # Interleave the same requests with delivery enabled and disabled.
    (repo/"fee.ts").write_text("export const serviceFee = 37;\n")
    (repo/"total.ts").write_text("import {serviceFee} from './fee.ts'; export const total=serviceFee+1;\n")
    if files:
        noise = repo / "other"
        noise.mkdir()
        for i in range(files):
            (noise/f"unit{i}.ts").write_text(f"export const other{i} = {i};\n")
        run("git", "add", "other")
    run("git","add","fee.ts","total.ts")
    run("git","-c","user.name=Fixture","-c","user.email=test@example.invalid","commit","-qm","context")
    timings = {"enabled": [], "disabled": []}
    for i in range(14):
        for on in (i%2,1-i%2):
            run(cli,"predict","--context-on" if on else "--context-off")
            request = dict(cwd=str(repo),session_id=f"context-{i}-{on}",prompt="Compare fee.ts and total.ts")
            start = perf_counter()
            response = run(cli,"hook","codex","UserPromptSubmit",payload=request)
            elapsed = (perf_counter()-start)*1000
            if ("serviceFee = 37" in response) != bool(on):
                raise RuntimeError("Incorrect context delivery")
            if i>=2:
                timings["enabled" if on else "disabled"].append(elapsed)
    context = {key:dict(median_ms=round(median(times),2),
                       p95_ms=round(quantiles(times,n=100,method="inclusive")[94],2))
               for key,times in timings.items()}
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    return dict(extra_files=files, samples=len(samples), context=context, stress=extra, binary_bytes=cli.stat().st_size,
                p95_ms=round(quantiles(samples, n=100, method="inclusive")[94], 2),
                ordinary_bytes=ordinary, median_ms=round(median(samples), 2),
                peak_child_kib=peak // 1024 if sys.platform == "darwin" else peak,
                store_bytes=sum(p.stat().st_size for p in data.rglob("*") if p.is_file()))


def budget(result):
    """Fixed release workload only. Retry noisy wall-clock failures once."""
    limits = {"binary_bytes": 4 << 20, "ordinary_bytes": 192 << 10, "store_bytes": 10 << 20}
    for key, limit in limits.items():
        if result[key] > limit:
            raise SystemExit(f"{key} exceeds {limit} bytes")
    if not result["stress"] or result["samples"] != 12 or result["extra_files"]:
        raise ValueError("Expected the standard stress benchmark")
    return result["p95_ms"] <= 30 and result["context"]["enabled"]["p95_ms"] <= 90


def compare(before, after):
    """Timing is advisory. Check size on identical workloads and fail on lost writes."""
    if before.get("extra_files",0) != after.get("extra_files",0) or before["samples"] != after["samples"] or before["stress"].keys() != after["stress"].keys():
        raise ValueError("Different benchmark workloads")
    for key in ("binary_bytes", "ordinary_bytes", "store_bytes", "peak_child_kib", "median_ms", "p95_ms"):
        ratio = after[key] / max(1, before[key])
        print(f"{key}: {ratio:.2f}x baseline", file=sys.stderr)
        if key in ("binary_bytes", "ordinary_bytes", "store_bytes") and ratio > 1.10:
            raise SystemExit(f"Review {key} growth above 10%")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gate",action="store_true",help="Enforce release budgets on the standard stress workload")
    parser.add_argument("--stress",action="store_true",help="Check concurrent reports against 15,900 synthetic events")
    parser.add_argument("--cli",type=Path,default=CLI,help="Reviewed Umbra executable")
    parser.add_argument("--baseline", type=Path, help="Compare with a JSON run on the same machine")
    parser.add_argument("--files",type=int,default=0,help="Extra tracked TypeScript files for named request timing (0–5000)")
    args = parser.parse_args()
    if not 0 <= args.files <= 5000:
        parser.error("--files must be between 0 and 5000")
    if args.gate and args.files:
        parser.error("Use --gate without --files")
    cli = args.cli.resolve(strict=True)
    for _ in range(2):
        with tempfile.TemporaryDirectory(prefix="umbra-bench-") as tmp:
            result = bench(Path(tmp).resolve(), cli, args.stress or args.gate, args.files)
        if not args.gate or budget(result):
            break
        print("Latency above budget, retrying", result, file=sys.stderr)
    else:
        raise SystemExit("Repeated p95 above 30 ms for reads or 90 ms with context")
    print(json.dumps(result))
    if args.baseline:
        compare(json.loads(args.baseline.read_text()), result)
