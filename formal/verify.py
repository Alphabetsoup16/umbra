"""Developer-only bounded checks. All solver output and synthetic runs are temporary."""
import argparse
from collections import Counter
from hashlib import sha256
from html import escape
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
ART = ROOT / "docs/lifecycle.svg"
ENGINE = "ea787e1e6444cbe2869d8991259aadad9e3ac4a703b7fb71d0b3f907b1daa578"
TLC = "b6cd3c359d6b9f5ee8af6699fb8e0e87606cbbff644954fbe79fd8f4b68da6f7"
FAULTS = {
    "Advice": ("disabled", "unqualified", "excluded", "repeat"),
    "Rewind": ("preview", "unsaved"),
    "Storage": ("partial", "late"),
    "Writer": ("stale", "dirty", "foreign"), "Checks": ("stale", "duplicate", "revoked", "changed")}


def require(condition, problem):
    if not condition:
        raise SystemExit(problem)


def pinned(file, digest):
    path = file.resolve(strict=True)
    require(sha256(path.read_bytes()).hexdigest() == digest, f"Unexpected binary: {path.name}")
    return path


def run(directory, *args, code=0, env=None):
    p = subprocess.run(args, cwd=directory, text=True, env=env, timeout=90,
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    require(p.returncode == code, f"Unexpected exit {p.returncode} from {args[0]}\n{p.stdout[-1800:]}")
    return p.stdout


def diagram(graphs, fingerprint):
    lines = ['<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="450" viewBox="0 0 1000 450" role="img" aria-labelledby="title desc">',
             f'  <!-- model-sha256 {fingerprint} -->',
             '  <title id="title">Writer and shared check lifecycles</title>',
             '  <desc id="desc">Each row shows a source phase, the action and the resulting phase. Only changes of phase are included.</desc>',
             '  <rect width="1000" height="450" rx="20" fill="#10192b"/>',
             '  <g font-family="Helvetica Neue,Arial,sans-serif" font-size="21" fill="#edf3fd">',
             '    <path d="M500 38V361 M40 380H960" stroke="#314059"/>']
    for name, x, color in (("Writer", 40, "#74ebd3"), ("Checks", 530, "#99b7f5")):
        graph = graphs[name]
        first = graph["initial"][0]
        phases = [first]
        for phase in phases:
            phases.extend(e["to"] for e in graph["edges"] if e["from"] == phase and e["to"] not in phases)
        edges = sorted(graph["edges"], key=lambda e: (phases.index(e["from"]), e["to"]))
        require(len(edges) <= 5, "Review diagram layout for new phases")
        lines.append(f'    <text x="{x}" y="55" fill="{color}" font-weight="bold" letter-spacing="3" font-size="17">{name.upper()}</text>')
        for i, edge in enumerate(edges):
            a, b = [escape(json.loads(edge[k])) for k in ("from", "to")]
            label = escape(" / ".join(edge["actions"]))
            lines.extend([f'    <g transform="translate({x} {108 + 58*i})">',
                          f'      <text>{a}</text><text x="315">{b}</text>',
                          f'      <path d="M135 1H290l-7 -5m7 5l-7 5" stroke="{color}" fill="none" stroke-width="2"/>',
                          f'      <text x="212" y="-8" text-anchor="middle" font-size="17" fill="{color}">{label}</text>',
                          '    </g>'])
    lines.extend(['    <text x="40" y="421" font-size="20" fill="#a2b5cc">Only phase changes appear here. A second caller can join a running job without starting another.</text>',
                  '  </g>', '</svg>'])
    return "\n".join(lines) + "\n"


def regression(trace):
    """Convert scalar TLA+ values into the JSON consumed by conform."""
    return [dict(state={k:json.loads(v.lower() if v in ("TRUE","FALSE") else v) for k,v in step["state"].items()},
                 **({"action":step["action"]} if step["action"] else {})) for step in trace]


def verify(args, work):
    engine = pinned(args.engine, ENGINE)
    jar = pinned(args.tlc, TLC) if args.tlc else None
    graphs, fingerprint = {}, sha256()

    def conform(model, steps, reject=False):
        path = work / "steps.json"
        path.write_text(json.dumps(steps))
        result = json.loads(run(work, engine, "conform", "-json", "-trace", path,
                                model + ".tla", code=20 if reject else 0))
        expected = len(steps) - int(reject)
        require(result["matched"] == expected and not result["ignored"] and
                result["status"] == ("mismatch" if reject else "conforms"), result)

    for name, faults in FAULTS.items():
        for suffix in (".tla", ".cfg"):
            file = HERE / (name + suffix)
            if name in ("Writer", "Checks"):
                fingerprint.update(file.read_bytes())
            shutil.copyfile(file, work / file.name)
        spec = name + ".tla"
        good = json.loads(run(work, engine, "-json", "-dump", "projected:phase", name, spec))
        require(good["status"] == "ok" and good["distinct"] > 1 and good["queue"] == 0, good)
        graphs[name] = json.loads((work / (name + ".json")).read_text())
        if jar:
            output = run(work, args.java, "-XX:+UseParallelGC", "-Xmx256m", "-cp", jar,
                         "tlc2.TLC", "-workers", "1", name)
            count = re.search(r"(\d+) distinct states found", output)
            require(count and int(count[1]) == good["distinct"] and "No error has been found" in output,
                    output[-1200:])
        print(name, good["distinct"], "reachable states", "· TLC agrees" if jar else "· Everystate only")
        for fault in faults:
            cfg = (work / (name + ".cfg")).read_text().replace('"none"', json.dumps(fault))
            (work / "broken.cfg").write_text(cfg)
            bad = json.loads(run(work, engine, "-json", "-config", "broken.cfg", spec, code=12))
            require(bad.get("name") == "Safe" and bad["status"] == "invariant", bad)
            if jar:
                failure = run(work, args.java, "-XX:+UseParallelGC", "-Xmx256m", "-cp", jar,
                              "tlc2.TLC", "-workers", "1", "-config", "broken.cfg", name, code=12)
                require("Invariant Safe is violated" in failure, failure[-1200:])
            steps = regression(bad["trace"])
            conform(name, steps, reject=True)
            print("  rejected", fault, "→", " → ".join(s["action"] for s in steps[1:]))
            if args.export:
                with (args.export / f"{name}-{fault}.json").open("x") as f:
                    json.dump(steps, f, indent=2)

    binary = Path(os.environ.get("UMBRA_TEST_CLI",""))
    require(binary.is_absolute() and binary.is_file(),"Set UMBRA_TEST_CLI to the absolute candidate path")
    # The same integration tests run in the ordinary suite without a solver.
    env = dict(os.environ, TMPDIR=str(work), UMBRA_LAB=str(work), UMBRA_MODEL_TRACE="1",
               UMBRA_PREDICT="off", UMBRA_HOME=str(work / "data"))
    output = run(ROOT, "node", "--test", "--test-reporter=tap",
                 "--test-name-pattern=model writer|model checks|stale lease recovery|only simultaneous trusted suites share success",
                 "test/coord.test.mjs", env=env)
    sys.path.insert(0, str(ROOT/"scripts"))
    import native
    output += "\n" + native.contracts(binary, work, trace=True)
    matched = Counter()
    for line in output.splitlines():
        line = line.removeprefix("# ")
        if line.startswith("UMBRA_TRACE "):
            case = json.loads(line.removeprefix("UMBRA_TRACE "))
            name, steps = case["name"], case["steps"]
            require(name in FAULTS and len(steps) >= (2 if name=="Rewind" else 3), "Empty or unexpected CLI trace")
            conform(name, steps)
            if name == "Rewind":
                name = "Restore" if steps[0]["state"]["apply"] else "Preview"
            matched[name] += 1
    require(matched == {"Writer":2, "Checks":2, "Storage":1, "Preview":1, "Restore":1}, "Missing CLI trace")
    print("Seven synthetic CLI traces conform")
    svg = diagram(graphs, fingerprint.hexdigest())
    if args.write:
        ART.write_text(svg)
    require(ART.read_text() == svg, "Regenerate and review docs/lifecycle.svg with --write")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, required=True)
    parser.add_argument("--tlc", type=Path)
    parser.add_argument("--java", default="java")
    parser.add_argument("--export", type=Path, help="Existing directory for generated negative traces")
    parser.add_argument("--write", action="store_true", help="Regenerate the lifecycle diagram")
    with tempfile.TemporaryDirectory(prefix="umbra-formal-") as tmp:
        verify(parser.parse_args(), Path(tmp).resolve())
