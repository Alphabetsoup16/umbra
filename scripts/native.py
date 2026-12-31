"""Test in a disposable Cargo home and publish only the verified executable."""
import argparse
import hashlib
import json
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sqlite3
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(".local/lib/umbra/umbra-native")


def publish(source, home):
    target = home / BINARY
    target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if target.parent.resolve() != target.parent or target.parent.stat().st_mode & 0o022:
        raise RuntimeError("Expected a private executable directory")
    with tempfile.TemporaryDirectory(dir=target.parent) as staging:
        candidate = Path(staging) / source.name
        shutil.copyfile(source, candidate)
        candidate.chmod(0o700)
        candidate.replace(target)


def isolation(binary, home):
    # Exercise every test marker with a disposable default store and no interpreter.
    for marker in ("UMBRA_LAB","PYTEST_CURRENT_TEST","NODE_TEST_CONTEXT","UMBRA_PREDICT"):
        for mode in ("test","off"):
            env = dict(HOME=str(home), PATH="/var/empty", SECRET="sentinel")
            env[marker] = "test" if marker=="UMBRA_PREDICT" else "private test name"
            if mode=="off":
                env["UMBRA_PREDICT"]="off"
            result = subprocess.check_output([binary,"predict","--stats","--json"],env=env,cwd=home/"sample project")
            if json.loads(result)["mode"]!="excluded" or (home/".local/share/umbra/predict").exists():
                raise RuntimeError("Prediction isolation failed")
    print("8 isolation checks passed")


def contracts(binary, lab, *, trace=False):
    """Exercise the supplied executable with isolated, synthetic hook events."""
    with tempfile.TemporaryDirectory(dir=lab) as home:
        env = dict(HOME=home, TMPDIR=home, UMBRA_HOME=home+"/state", UMBRA_LAB="1",
                   UMBRA_PREDICT="test", UMBRA_TEST_CLI=str(binary.resolve()), UMBRA_MODEL_TRACE=str(int(trace)),
                   GIT_CONFIG_NOSYSTEM="1", PATH="/usr/bin:/bin")
        return subprocess.run([sys.executable, "-ISB", ROOT/"test/test_hooks.py", "-k", "test_contract"],
                              cwd=home, env=env, check=True, timeout=120, text=True,
                              stdout=subprocess.PIPE).stdout


def compare_cli(run, binary, cli):
    cases = ["--version", "status --json", "doctor --json", "review sample --json",
             "predict --stats --json", "predict --readiness --json", "search sample --json",
             "status --help", "status --bad-flag", "search --history --help", "predict --help",
             "hook codex PostToolUse", "unknown"]
    for case in cases:
        def result(*prefix):
            p = run(*prefix, *case.split(), check=False, data=b"{}")
            return p.returncode, json.loads(p.stdout) if "--json" in case and p.stdout else p.stdout, p.stderr
        before, after = result(binary), result(cli)
        if case in ("status --bad-flag","unknown"):
            marker=b"--bad-flag" if case.startswith("status") else b'Unknown command "unknown"'
            if before[0]!=2 or after[0]!=2 or before != after or marker not in after[2]+after[1]:
                raise RuntimeError(f"Invalid usage accepted for {case}: {after}")
            continue
        if before != after or (case not in ("status --bad-flag", "unknown") and after[0]):
            raise RuntimeError(f"Parity failed for {case}: {str(before)[:180]} vs {str(after)[:180]}")
    print(len(cases), "CLI parity checks passed")


def parity(binary, home):
    home.mkdir()
    repo = home / "sample project"
    repo.mkdir()
    env = dict(HOME=str(home), UMBRA_HOME=str(home / "state"), UMBRA_LAB="1",
               TMPDIR=str(home), GIT_CONFIG_NOSYSTEM="1",
               PATH="/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")

    def run(*args, check=True, data=b""):
        return subprocess.run(args, env=env, cwd=repo, input=data, capture_output=True, check=check)

    run("git", "init", "-qb", "main")
    (repo / "test_sample.py").write_text("def test_sample(): assert True\n")
    (repo / "sample.py").write_text("def sample(): return 1\n")
    run("git", "add", ".")
    run("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
    isolation(binary, home)
    # Malformed events cannot authorize a write or snapshot the ambient checkout.
    for invalid in (b"{", b"null", b"[]"):
        response=run(binary,"hook","codex","PreToolUse",data=invalid)
        equal_decision=json.loads(response.stdout)["hookSpecificOutput"]["permissionDecision"]
        if equal_decision!="deny":
            raise RuntimeError("Invalid pre-tool payload accepted")
        run(binary,"hook","codex","SessionStart",data=invalid)
    if run("git","for-each-ref","refs/umbra").stdout:
        raise RuntimeError("Malformed hook created checkpoint")
    cli = home / ".local/bin/umbra"
    publish(binary, home)
    run(home/BINARY,"setup","--apply")
    if str(home/BINARY) not in cli.read_text() or b"Already current" not in run(home/BINARY,"doctor","--setup").stdout:
        raise RuntimeError("Launcher activation failed")
    launcher=(cli,)
    # Bootstrap both schemas with no Node or Python bindings.
    run(binary,"status","--json")
    run(binary,"predict","--json")
    run(*launcher, "status", "--json")
    compare_cli(run, binary, cli)
    for args in [("status", "--json"), ("predict", "--stats", "--json")]:
        timings = [[], []]
        for i in range(10):
            for j in [i % 2, 1 - i % 2]:
                start = time.perf_counter()
                run((cli, binary)[j], *args)
                timings[j].append((time.perf_counter() - start) * 1000)
        print(args[0], "Launcher / direct median ms", *(round(median(t), 2) for t in timings))
    # Neither interpreter can service a request in this lane.
    native = (binary,)
    def answer(prefix, *args, payload=None):
        return json.loads(run(*prefix, *args, data=json.dumps(payload).encode()).stdout)

    def equal(a, b):
        if a != b:
            raise RuntimeError(f"Native mismatch: {str(a)[:320]} != {str(b)[:320]}")

    # Offline audit must never infer clean from missing or stale evidence.
    import hashlib
    with tempfile.TemporaryDirectory(dir=home) as work:
        w=Path(work)
        def audit(*args):
            return subprocess.run([binary,"audit",*args],env=dict(env,PATH="/var/empty"),cwd=w,capture_output=True)
        (w/"package-lock.json").write_text(json.dumps(dict(lockfileVersion=3,packages={"node_modules/fixture":{"version":"1.2.3"}})))
        (w/"go.mod").write_text("require (\nexample.org/mod v1.2.3\n)\n")
        (w/"requirements.txt").write_text("Lab_Package==1.2.3\n")
        equal(audit().returncode,2)
        equal(audit("--public","npm:../fixture@1").returncode,2)
        cache=Path(env["UMBRA_HOME"])/"advisories"
        keys=[hashlib.sha256(json.dumps([eco,name,"1.2.3"]).encode()).hexdigest()
              for eco,name in [("npm","fixture"),("Go","example.org/mod"),("PyPI","lab-package")]]
        pins=dict.fromkeys(keys,[])
        def save(when):
            file=cache/"inventory.json"
            file.write_text(json.dumps(dict(time=when,pins=pins)))
            file.chmod(0o600)
        save(int(time.time()))
        equal(audit().returncode,0)
        pins[keys[0]]=["MAL-12345"]
        save(int(time.time()))
        result=audit()
        equal(result.returncode,1)
        equal(b"Malicious package report" in result.stdout,True)
        save(0)
        equal(audit().returncode,2)
        (w/"requirements.txt").unlink()
        (w/"requirements.txt").symlink_to(w/"go.mod")
        equal(audit().returncode,2)
    # Test approval fingerprints with the real verifier but only disposable inputs.
    with tempfile.TemporaryDirectory(dir=home) as tmp:
        fixture=Path(tmp)
        runner=dict(env, UMBRA_HOME=str(fixture/"private"))
        def isolated(prefix,*args):
            return json.loads(subprocess.check_output([*prefix,*args],env=runner,cwd=repo))
        isolated(native,"mode","managed")
        test=repo/"test"/"a.test.mjs"
        test.parent.mkdir()
        test.write_text("import test from 'node:test';test('fixture',()=>{});\n")
        run("git","add","test")
        def commit():
            run("git","-c","user.name=Fixture","-c","user.email=test@example.invalid","commit","-qm","fixture")
        commit()
        isolated(launcher,"trust","node","test/a.test.mjs","--include","test")
        for expected in (True,False):
            left=isolated(launcher,"status","--json")
            right=isolated(native,"status","--json")
            equal(left,right)
            equal(right["profiles"]["node"]["current"],expected)
            equal(isolated(launcher,"predict","--preferences","--json"),isolated(native,"predict","--preferences","--json"))
            if expected:
                test.write_text("// changed\n")
                run("git","add","test")
                commit()
        run("git","rm","-q","test/a.test.mjs")
        commit()
    print("Native offline audit and scoped approval drift checks passed")

    run(binary,"mode","managed")
    equal(answer(launcher,"status","--json")["mode"],"managed")
    for cmd in ["--version","--help","help predict","status --help","hook --help"]:
        equal(run(*native,*cmd.split()).stdout,run(*launcher,*cmd.split()).stdout)
    equal(run(*native,"search","sample").stdout, run(*launcher,"search","sample").stdout)
    for args in [("review","sample","--json"),("symbol","sample","--json"),("search","sample","--json"),("search","sample","--similar","--json"),("status","--json"), ("doctor","--json"), ("map","--json"), ("review", "--json"), ("sweep", "--json"), ("predict", "--json")]:
        equal(answer(launcher, *args), answer(native, *args))
    run(*launcher, "event", "--context", "--json", "--host", "codex", "--session", "synthetic",
        "--", "UserPromptSubmit", data=b'{"prompt":"review the change"}')
    for args in [("predict", "--why", "--json"), ("predict", "--json")]:
        actual = answer(native, *args)
        expected = answer(launcher, *args)
        if abs(actual.pop("age_seconds") - expected.pop("age_seconds")) > 1:
            raise RuntimeError("Incorrect horizon clock")
        equal(actual, expected)
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        equal(db.execute("SELECT json_extract(body,'$.exposed') FROM streams").fetchall(), [(1,)])
    run(*launcher, "event", "--context", "--json", "--host", "codex", "--session", "prepared",
        "--", "PostToolUse", data=b'{"paths":["sample.py"]}')
    sample = repo / "test_sample.py"
    before = sample.read_bytes()
    for changed in (False, True):
        if changed:
            sample.write_text("def sample(): return 2\n")
        actual = answer(native, "predict", "--why", "--json")
        expected = answer(launcher, "predict", "--why", "--json")
        equal(actual["prepared"], [] if changed else ["test_sample.py"])
        actual.pop("age_seconds")
        expected.pop("age_seconds")
        equal(actual, expected)
    sample.write_bytes(before)
    # Score a populated store before injecting malformed or sparse legacy rows.
    for view in ("--stats","--readiness","--replay"):
        expected = answer(launcher,"predict",view,"--json")
        actual = answer(native,"predict",view,"--json")
        if view=="--replay":
            for host in actual["by_host"].values():
                extra=host["challengers"]
                equal(extra["automatic_promotion"],False)
                equal(extra["scope"],"adjacent_tools_30s")
        equal(actual,expected)
    # Use temporary rows in the disposable store. Exposed, unassigned,
    # linked and repeated same-session signals cannot create a preference.
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        project = db.execute("SELECT project FROM episodes LIMIT 1").fetchone()[0]
        last_episode = db.execute("SELECT max(rowid) FROM episodes").fetchone()[0]
        for i in range(10):
            event = dict(sid="fixture",session=str(min(i,2)),assigned=i!=7,linked=i in [4,5],
                         reset=i in [0,4],edits=[],profile=None,preferences=[["correction" if i%2 else "instruction","read_only"]])
            db.execute("INSERT INTO episodes VALUES(?,?,?,?,?,?,?,?)",
                       (project,"codex","review","inspect" if i%2 else "search","unknown",
                        int(time.time())-(8*86400 if i==9 else 0),json.dumps({"v3":event}),int(i==8)))
    args=("predict","--preferences","--json")
    # Legacy rows with no known origin cannot establish a human preference.
    equal(answer(native,*args)["inferred_candidates"], {})
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        db.execute("""UPDATE episodes SET action='review',
                    scores=json_set(scores,'$.v3.origin','request')
                    WHERE rowid>? AND json_extract(scores,'$.v3.linked')=0""",(last_episode,))
    signals=answer(native,*args)
    equal(signals,answer(launcher,*args))
    equal(signals["inferred_candidates"],{"read_only":3})
    equal(signals["linked_correction_signals"],{"read_only":1})
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        db.execute("DELETE FROM episodes WHERE rowid>?",(last_episode,))
    # Controls are tested only under the synthetic store, including a sibling project.
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        db.execute("INSERT INTO patterns VALUES(?,?,?,?,?,?,?)",
                   (b"sibling", "codex", "debug", "read", "edit", int(time.time()), 1))
    for view, mode in [("--off", "off"), ("--shadow", "shadow"), ("--forget", "shadow")]:
        equal(answer(native, "predict", view, "--json")["mode"], mode)
        equal(answer(launcher,"predict","--json")["mode"], mode)
    with sqlite3.connect(home / "state/predict/state.sqlite") as db:
        equal(db.execute("SELECT project FROM patterns").fetchall(), [(b"sibling",)])
        equal(db.execute("SELECT count(*) FROM streams").fetchone(), (0,))
        equal(db.execute("SELECT count(*) FROM link_boundary").fetchone(), (1,))
    private = dict(env, UMBRA_HOME=str(home / ".local/share/umbra"))
    excluded = subprocess.check_output([binary, "predict", "--forget", "--json"], env=private, cwd=repo)
    equal(json.loads(excluded)["mode"],"excluded")
    if (home / ".local/share/umbra/predict").exists():
        raise RuntimeError("Test marker wrote to the synthetic personal store")
    # The bare binary must protect ignored content and the real index.
    index = run("git", "write-tree").stdout
    protected = repo / "local.txt"
    protected.write_text("fixture")
    run("git", "add", "local.txt")
    target = run("git", "write-tree").stdout.decode().strip()
    snap = run("git","-c","user.name=Fixture","-c","user.email=test@example.invalid",
               "commit-tree",target,"-m","fixture").stdout.decode().strip()
    run("git","restore","--staged","--","local.txt")
    (repo / ".gitignore").write_text("local.txt\n")
    protected.write_text("preserve")
    run(binary,"rewind",snap)
    equal(run(binary,"rewind",snap,"--apply",check=False).returncode,1)
    equal(protected.read_text(),"preserve")
    equal(run("git","write-tree").stdout,index)
    run("git","add","-f","local.txt")
    staged=run("git","write-tree").stdout
    protected.write_text("unstaged")
    run(binary,"rewind",snap)
    equal(run(binary,"rewind",snap,"--apply",check=False).returncode,1)
    equal(protected.read_text(),"unstaged")
    equal(run("git","write-tree").stdout,staged)
    run("git","restore","--staged","--","local.txt")
    (repo / ".gitignore").unlink()
    run(binary,"rewind",snap)
    run(binary,"rewind",snap,"--apply")
    equal(protected.read_text(),"fixture")
    run(binary,"rewind","HEAD")
    run(binary,"rewind","HEAD","--apply")
    equal(protected.exists(),False)
    equal(run("git","write-tree").stdout,index)
    # Model a checkpoint created on a different filesystem. Git's tree
    # stores decomposed bytes while the checkout reports composed names.
    run("git", "config", "core.precomposeunicode", "true")
    blob = run("git", "rev-parse", "HEAD:sample.py").stdout.decode().strip()
    for name in ("Cafe\u0301.txt", "Cafe\u0301.txt/nested"):
        run("git", "-c", "core.precomposeunicode=false", "update-index", "--add",
            "--cacheinfo", "100644", blob, name)
        tree = run("git", "write-tree").stdout.decode().strip()
        assert name.encode() in run("git", "ls-tree", "-rz", "--name-only", tree).stdout
        cross = run("git","-c","user.name=Fixture","-c","user.email=test@example.invalid",
                    "commit-tree",tree,"-m","cross-platform fixture").stdout.decode().strip()
        run("git", "read-tree", index.decode().strip())
        (repo / ".gitignore").write_text("*.txt\n")
        ignored = repo / "Café.txt"
        ignored.write_text("preserve")
        refs = run("git", "for-each-ref", "refs/umbra/safety").stdout
        run(binary, "rewind", cross)
        blocked = run(binary, "rewind", cross, "--apply", check=False)
        equal(blocked.returncode, 1)
        equal(ignored.read_text(), "preserve")
        equal(run("git", "write-tree").stdout, index)
        equal(run("git", "for-each-ref", "refs/umbra/safety").stdout, refs)
        ignored.unlink()
        (repo / ".gitignore").unlink()
    print("Native recovery preserved ignored files and the index")
    # Exercise both history writers against the same disposable SQLite store.
    for key in ["compatibility", "regression"]:
        saved = answer(native, "learn", key)
        equal(saved, answer(launcher, "learn", key))
    equal(answer(native, "recall"), answer(launcher, "recall"))
    equal(answer(native, "lessons", "--json"), answer(launcher, "lessons", "--json"))
    state = Path(env["UMBRA_HOME"])
    common = dict(harness="codex", repo_root=str(repo), repo_name=repo.name, session_id="s",
                  created_at="2026-01-01T12:34:56.123Z", prompt_excerpt="line 1\n'quoted' π 🪴")
    edit = dict(common, type="provenance", id="e1", file_path="sample.py", tool_name="Edit")
    checkpoint = dict(common, type="checkpoint", id="c1", turn_num=1, git_ref="refs/umbra/fixture",
                      tree_sha="a"*40, commit_sha="b"*40, base_head="c"*40)
    spool = state / "spool.jsonl"
    for prefix, row in [(native,edit),(launcher,checkpoint),(native,checkpoint),(launcher,edit)]:
        spool.write_text(json.dumps(row)+"\n")
        equal(answer(prefix, "sync"), {"drained":1})
    for args in [("why","sample.py"),("stats",),("search","--history","quoted"),("checkpoints",)]:
        equal(answer(native,*args,"--json"),answer(launcher,*args,"--json"))
        equal(run(*native,*args).stdout,run(*launcher,*args).stdout)
    for name in json.loads((ROOT/"resources/help.json").read_text())["commands"]:
        equal(run(*native,"help",name).stdout,run(*launcher,"help",name).stdout)
    equal(answer(native, "stats","--json")["checkpointCount"],1)
    equal(answer(native, "why","sample.py","--json")[0]["prompt_excerpt"],common["prompt_excerpt"])
    print("Native lesson and SQLite history interoperability passed")
    duck = shutil.which("duckdb",path=env["PATH"])
    if duck:
        source = state / "memory.duckdb"
        schema = json.loads((ROOT/"resources/schema.json").read_text())["history"]
        def legacy(sql):
            run(duck, "-no-init", source, "-c", sql)
        legacy(";".join(s.replace("created_at TEXT","created_at TIMESTAMP") for s in schema[:2]))
        legacy("""INSERT INTO edit_provenance VALUES
            ('e2','codex','/test','test','example.py','Edit','','','','s',1,'','π ''quoted''','2026-01-01 12:34:56.123456');
            INSERT INTO turn_checkpoints VALUES
            ('c2','codex','/test','test','s',2,'refs/umbra/test','a','b','c','','','','','2026-01-01 12:34:56.123');""")
        def migrate():
            return answer(native,"sync","--import-duckdb")
        archive_bytes = source.read_bytes()
        for n in [1,0]:
            receipt = migrate()
            equal(receipt["verified"],dict(edits=1,checkpoints=1))
            equal(receipt["inserted"],dict(edits=n,checkpoints=n))
            equal(source.read_bytes(),archive_bytes)
        legacy("""INSERT INTO edit_provenance SELECT * REPLACE ('e3' AS id) FROM edit_provenance;
               UPDATE turn_checkpoints SET git_ref='conflict';""")
        equal(run(*native,"sync","--import-duckdb",check=False).returncode,2)
        with sqlite3.connect(state/"history/state.sqlite") as db:
            equal(db.execute("SELECT count(*) FROM edit_provenance").fetchone(),(2,))
            equal(db.execute("SELECT prompt_excerpt, created_at FROM edit_provenance WHERE id='e2'").fetchone(),
                  ("π 'quoted'", "2026-01-01T12:34:56.123456Z"))
            equal(db.execute("SELECT git_ref FROM turn_checkpoints WHERE id='c2'").fetchone(),("refs/umbra/test",))
            equal(db.execute("PRAGMA integrity_check").fetchone(),("ok",))
        print("DuckDB migration, repeat import and rollback passed")
    else:
        print("Skipped legacy import test (DuckDB CLI absent)")
    who = ("--host", "codex", "--session", "writer")
    # The two runtimes must agree on normalized keys while Git sees the actual spelling.
    name="Café-Straße-Σ.py"
    grant=answer(launcher,"claim",*who,name,"--json")
    generation=str(grant["generation"])
    equal(answer(native,"claim",*who,"Cafe\u0301-STRASSE-ς.py","--json")["generation"],grant["generation"])
    with sqlite3.connect(home/"state/live/state.sqlite") as db:
        equal(len(json.loads(db.execute("SELECT paths FROM leases").fetchone()[0])),1)
    (repo/name).write_text("pass\n")
    run("git","add","--",name)
    guard=(*who,"--generation",generation,"--json")
    equal(answer(native,"guard",*guard),answer(launcher,"guard",*guard))
    run("git","restore","--staged","--",name)
    (repo/name).unlink()
    answer(native,"release",*guard)
    run("git","switch","--detach")
    equal(answer(native,"status","--json"),answer(launcher,"status","--json"))
    run("git","switch","main")
    print("Unicode claims, guarded paths and detached HEAD passed")
    grant = answer(native, "claim", *who, "sample.py", "--json")
    fence = (*who, "--generation", str(grant["generation"]))
    if not grant["generation"] or not grant["activity"][0]["writer"]:
        raise RuntimeError("Missing lease")
    conflict = run(*native, "claim", "--host", "claude", "--session", "other", "sample.py", check=False)
    equal(conflict.returncode, 2)
    if not json.loads(conflict.stdout)["blocked"]:
        raise RuntimeError("Missing conflict receipt")
    file = repo / "sample.py"
    file.write_text("def sample(): return 7\n")
    run("git", "add", "sample.py")
    report = answer(native, "guard", *fence, "--json")
    equal(report, answer(launcher, "guard", *fence, "--json"))
    pinned = ("guard", *fence, "--expect", report["review"], "--json")
    equal(answer(native, *pinned)["matched"], True)
    file.write_text("def sample(): return 8\n")
    run("git", "add", "sample.py")
    for prefix in (native, launcher):
        equal(run(*prefix, *pinned, check=False).returncode, 2)
        equal(run(*prefix, "release", *fence, check=False).returncode, 2)
    run("git", "restore", "--source=HEAD", "--staged", "--worktree", "--", "sample.py")
    equal(answer(native, "release", *fence, "--json")["generation"], None)
    replacement = answer(native, "claim", *who, "sample.py", "--json")
    if replacement["generation"] <= grant["generation"]:
        raise RuntimeError("Generation reused")
    equal(run(*native, "release", *fence, check=False).returncode, 2)
    recovery = ("recover", "--generation", str(replacement["generation"]), "--json")
    equal(run(*native, *recovery, check=False).returncode, 2)
    with sqlite3.connect(home / "state/live/state.sqlite") as db:
        db.execute("UPDATE leases SET seen=0")
    equal(answer(native, *recovery)["stale_claims"], [])
    print("Writer fences, change detection, release and stale recovery passed")
    cmd = ("hook", "codex", "PreToolUse")
    payload = dict(session_id="fixture", cwd=str(repo), tool_name="Edit", tool_input=dict(file_path="sample.py"))
    equal(answer(native, *cmd, payload=payload), {})
    equal(answer(launcher, *cmd, payload=payload), {})
    rename = dict(payload, tool_name="apply_patch", tool_input={"command":"*** Begin Patch\n*** Update File: sample.py\n*** Move to: nested/new.py\n*** End Patch"})
    equal(answer(native, *cmd, payload=rename), {})
    with sqlite3.connect(home / "state/live/state.sqlite") as db:
        paths = json.loads(db.execute("SELECT paths FROM leases").fetchone()[0])
        equal(len(paths), 2)
        equal(answer(launcher, *cmd, payload=rename), {})
        equal(json.loads(db.execute("SELECT paths FROM leases").fetchone()[0]), paths)
    equal(answer(launcher, "doctor", "--json"), answer(native, "doctor", "--json"))
    for host, event in [("claude", dict(payload, session_id="other")),
                        ("antigravity", dict(cwd=str(repo), conversationId="other",
                            toolCall=dict(name="write_to_file", args=dict(TargetFile=str(repo / "sample.py")))))]:
        args = ("hook", host, "PreToolUse")
        expected = answer(launcher, *args, payload=event)
        if "deny" not in json.dumps(expected):
            raise RuntimeError("The conflict fixture failed")
        equal(answer(native, *args, payload=event), expected)
    with sqlite3.connect(home / "state/live/state.sqlite") as db:
        equal(db.execute("SELECT count(*) FROM leases").fetchone(), (1,))
        db.execute("UPDATE leases SET seen=0")
    equal(answer(native, *cmd, payload=payload), answer(launcher, *cmd, payload=payload))
    with sqlite3.connect(home / "state/live/state.sqlite") as db:
        db.execute("DELETE FROM leases")
        db.execute("UPDATE sessions SET seen=0")
    equal(answer(native, "sweep", "--json"), answer(launcher, "sweep", "--json"))
    expired = answer(native, "sweep", "--apply", "--json")
    if not expired["removed"] or answer(launcher, "sweep", "--json")["expired"]:
        raise RuntimeError("Sweep did not expire fixture sessions")
    (repo / "sample.py").write_text("changed")
    equal(answer(native, *cmd, payload=payload), answer(launcher, *cmd, payload=payload))
    equal(answer(native, "review", "--json"), answer(launcher, "review", "--json"))
    for size in [0, 1024 * 1024 + 10]:
        event = dict(payload, tool_name="apply_patch", tool_input=dict(
            patch="*** Update File: sample.py\n", padding="x" * size))
        equal(answer(native, *cmd, payload=event), answer(launcher, *cmd, payload=event))
    print("Native lease, conflict, expiry, preview, review and large input checks passed")
    # Force a real race between independent native processes on the same checkout.
    run("git", "restore", "--", "sample.py")
    with ThreadPoolExecutor(max_workers=8) as pool:
        replies = list(pool.map(lambda n: answer(native, *cmd, payload=dict(payload, session_id=f"race-{n}")), range(8)))
    equal(sum(r == {} for r in replies), 1)
    equal(sum("deny" in json.dumps(r) for r in replies), 7)
    with sqlite3.connect(home / "state/live/state.sqlite") as db:
        equal(db.execute("SELECT count(*) FROM leases").fetchone(), (1,))
    for path, body in {
        "src/orders.py": '# sample()\ndef sample(x):\n    return x\n',
        "src/test_orders.py": 'print("sample")\nsample(1)\n',
        "lib/main.rs": '// sample()\nfn sample() {}\n',
        "lib/impl.js": '/* sample() */\nconst a = sample()\n',
        "vendor/hidden.py": "sample(2)",
        "build/cache.rs": "sample(3)",
        "hidden_secret.py": "sample(4)",
        "src/big.py": "x" * 524289,
        "src/binary.py": "sample()\x00",
        "src/linked.py": "sample()",
        "package.json": "{}",
    }.items():
        target = repo / path
        target.parent.mkdir(exist_ok=True)
        target.write_text(body)
    run("git", "add", ".")
    (repo / "src/linked.py").unlink()
    (repo / "src/linked.py").symlink_to(repo / "sample.py")
    for command in ["map --limit 4", "map --path src", "search sample", "search --similar sample",
                    "search orders", "symbol sample", "symbol sample --limit 2", "review"]:
        args = [*command.split(), "--json"]
        expected, actual = answer(launcher, *args), answer(native, *args)
        equal(actual, expected)
        if command.startswith(("symbol", "search")):
            equal(actual["skipped"], 3)
    print("Eight concurrent writers and eight launcher comparisons passed")
    (home / BINARY).unlink()
    if run(cli,"status","--json",check=False).returncode==0:
        raise RuntimeError("Missing native executable fell back silently")
    run(binary,"setup","--remove","--apply")
    if cli.exists():
        raise RuntimeError("Launcher rollback failed")


def integration(binary, lab):
    """Exercise the native executable with a disposable home."""
    if any((p/".git").exists() for p in (lab,*lab.parents)):
        raise RuntimeError("Choose TMPDIR outside Git for cross-repository hook tests")
    version = json.loads((ROOT/"package.json").read_text())["version"]
    if subprocess.check_output([binary, "--version"], text=True).strip() != f"umbra {version}":
        raise RuntimeError("Candidate version mismatch")
    with binary.open("rb") as source:
        print("Integration candidate",version,hashlib.file_digest(source,"sha256").hexdigest(),flush=True)
    subprocess.run([sys.executable,"-IB",ROOT/"scripts/bench.py","--cli",binary,"--gate"],check=True,timeout=120)
    home=lab/"isolated"
    tmp=home/"tmp"
    tmp.mkdir(parents=True)
    checkout=home/"source"
    for folder in ("resources","test","scripts","integrations"):
        directory=ROOT/folder
        shutil.copytree(directory,checkout/folder,symlinks=True,
                        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", ".DS_Store"))
    shutil.copy2(ROOT/"package.json",checkout/"package.json")
    # Expose only the selected interpreter, not the caller's entire PATH.
    tools = home/"tools"
    tools.mkdir()
    (tools/"python3").symlink_to(sys.executable)
    env=dict(HOME=str(home),TMPDIR=str(tmp),UMBRA_LAB=str(tmp),UMBRA_HOME=str(home/"state"),
             PATH=f"{tools}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",GIT_CONFIG_NOSYSTEM="1")
    publish(binary,home)
    env["UMBRA_TEST_CLI"]=str(home/BINARY)
    suites=sorted((checkout/"test").glob("*.test.mjs"))
    subprocess.run(["node","--test",*suites],cwd=checkout,env=env,check=True,timeout=360)



def build(lab, offline=False, *, portable=False):
    target = lab / "target"
    env = dict(os.environ, CARGO_HOME=str(lab / "cargo"), CARGO_TARGET_DIR=str(target),
               CARGO_INCREMENTAL="0", CARGO_NET_OFFLINE="true", CARGO_BUILD_JOBS="2")
    if offline:
        env["CARGO_HOME"] = os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join((
        f"--remap-path-prefix={lab}=/build", f"--remap-path-prefix={ROOT}=/umbra",
        f"--remap-path-prefix={env['CARGO_HOME']}=/cargo"))
    host = subprocess.check_output(["rustc", "--print", "host-tuple"], env=env, text=True).strip()
    if not offline:
        subprocess.run(["cargo", "fetch", "--locked", "--target", host], cwd=ROOT,
                       env=dict(env, CARGO_NET_OFFLINE="false"), check=True)
    features = " --features portable-sqlite" if portable else ""
    for command in ("fmt --check", f"clippy --frozen --all-targets{features} -- -D warnings",
                    f"test --frozen{features}", f"build --frozen --release{features}"):
        subprocess.run(["cargo", *command.split()], cwd=ROOT, env=env, check=True)
    return target / "release/umbra-native"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--install", action="store_true")
    parser.add_argument("--offline", action="store_true", help="Use already cached, locked crates")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Checks require assertions")
    subprocess.run([sys.executable, "-IB", "docs/check.py"], cwd=ROOT, check=True)
    subprocess.run([sys.executable, "-IB", "scripts/release_test.py"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="umbra-native-") as directory:
        lab = Path(directory).resolve()
        binary = build(lab, offline=args.offline)
        target = lab / "target"
        parity(binary, lab / "test home")
        print("Temporary target bytes", sum(p.stat().st_size for p in target.rglob("*") if p.is_file()),
              "binary bytes", binary.stat().st_size)
        integration(binary, lab)
        sys.path.insert(0, str(ROOT / "scripts"))
        import package_test
        package_test.check(binary, lab)
        if args.install:
            publish(binary, Path.home().resolve())
            print("Preview with ~/.local/lib/umbra/umbra-native setup --check")


if __name__ == "__main__":
    main()
