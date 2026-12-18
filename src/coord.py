"""One-shot coordination. Git and children run outside SQLite write transactions."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import time
import unicodedata

os.umask(0o077)
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from navigation import run, EXCLUDE
from predict_store import AGENTS

GUIDE = ("Umbra reuse check. Trace callers and tests, reuse existing helpers or built-ins, "
         "make the smallest complete change. Reproduce risky edges before and after. "
         "Review scope and dependencies, report gaps.")
HOSTS = (*AGENTS, "human")
ENV = dict(PATH="/usr/bin:/bin", LC_ALL="C", GIT_OPTIONAL_LOCKS="0",
           GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_TERMINAL_PROMPT="0")
LEASE = 900


def digest(*parts):
    return hashlib.sha256(json.dumps(parts, sort_keys=True).encode()).hexdigest()


def git(*args, cwd=None):
    return subprocess.check_output(["/usr/bin/git", "-c", "core.fsmonitor=false", *args],
                                   cwd=cwd, env=ENV, stderr=subprocess.DEVNULL, timeout=6).decode().rstrip("\n")


def identity(cwd):
    data = git("rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir",
               "--git-dir", "HEAD", cwd=cwd).splitlines()
    root, common, checkout, head = data
    return Path(root).resolve(), digest(os.path.realpath(common)), digest(os.path.realpath(checkout)), head


def connect(home, readonly=False):
    folder = Path(home) / "live"
    if not readonly:
        folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = folder / "state.sqlite"
    for p in (folder.parent, folder, path):
        if p.is_symlink() or (p.exists() and (p.stat().st_uid != os.getuid() or p.stat().st_mode & 0o022)):
            raise ValueError("unsafe coordination location")
    if readonly and not path.exists():
        return None
    if folder.stat().st_mode & 0o077 or path.exists() and (path.stat().st_mode & 0o077 or path.stat().st_nlink != 1):
        raise ValueError("private permissions required")
    db = sqlite3.connect(path.absolute().as_uri()+"?mode=ro", uri=True, timeout=.65) if readonly else sqlite3.connect(path, timeout=.65)
    db.row_factory = sqlite3.Row
    if db.execute("pragma user_version").fetchone()[0] not in (0, 1, 2):
        raise ValueError("unknown database version")
    if readonly:
        return db if db.execute("select 1 from sqlite_master where type='table' and name='failures'").fetchone() else None
    # Rust and Python share the schema and recheck the version under the writer lock.
    if db.execute("pragma user_version").fetchone()[0] != 2 or not db.execute(
            "SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='expire_failure'").fetchone():
        with db:
            db.execute("begin immediate")
            if db.execute("pragma user_version").fetchone()[0] not in (0, 1, 2):
                raise ValueError("unknown database version")
            if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='jobs'").fetchone():
                if "profile" not in {r[1] for r in db.execute("pragma table_info(jobs)")}:
                    db.execute("alter table jobs add column profile text default 'python'")
            for statement in json.loads((HERE/"schema.json").read_text())["live"]:
                db.execute(statement)
    return db


def normalize(path):
    return unicodedata.normalize("NFC", path).casefold()


def paths_for(root, paths):
    result = set()
    for name in paths:
        p = Path(name)
        if p.is_symlink() or p.is_dir():
            raise ValueError("claim regular files only")
        rel = p.resolve().relative_to(root).as_posix()
        if ".git" in Path(rel).parts or any(ord(c) < 32 for c in rel):
            raise ValueError("invalid path")
        result.add(digest(normalize(rel)))
    return sorted(result)


def review(root, symbol):
    os.chdir(root)
    tracked = git("ls-files", "-z").split("\0")
    manifests = [p for p in tracked if Path(p).name in
                 ("package.json", "go.mod", "Cargo.toml", "pyproject.toml", "requirements.txt", "Gemfile")
                 and not EXCLUDE.search(p)]
    changed = set(filter(None, git("diff", "--no-ext-diff", "--no-renames", "--name-only", "-z", "HEAD").split("\0")))
    new = set(filter(None, git("ls-files", "--others", "--exclude-standard", "-z").split("\0")))
    files = changed | new
    tests = [p for p in files if re.search(r"(^|[/_.-])(tests?|spec)([/_.-]|$)", p, re.I)]
    result = dict(guidance=GUIDE, manifests=manifests[:10], changed=len(files),
                  dependency_changes=any(re.search(r"(package.*json|go\.(mod|sum)|requirements.*txt|pyproject.toml|\.lock)$", p) for p in files),
                  test_files_touched=len(tests), test_evidence="unknown",
                  review=["Check untouched callers and fixtures", "Remove speculative layers and unrelated edits"])
    if symbol:
        if not re.fullmatch(r"[A-Za-z_]\w{0,79}", symbol):
            raise ValueError("expected an identifier")
        result["candidates"] = run("symbol", symbol, 16, "")
        for item in result["candidates"]["matches"]:
            item["untouched"] = item["path"] not in files
    return result


def guard(lease, branch, head, root):
    if not lease or lease["branch"] != branch or lease["base"] != head or not branch:
        raise ValueError("checkout changed or missing claim")
    staged = set(filter(None, git("diff", "--cached", "--no-renames", "--name-only", "-z", "HEAD").split("\0")))
    if not staged or git("diff", "--no-ext-diff", "--name-only") or git("ls-files","--others","--exclude-standard"):
        raise ValueError("stage only reviewed paths and resolve unrelated changes first")
    if not set(paths_for(root, staged)).issubset(json.loads(lease["paths"])):
        raise ValueError("unclaimed staged paths")
    return digest(lease["gen"], branch, head, git("write-tree"))


def shadow(*args, **kwargs):
    # Optional analysis is downstream of authoritative decisions and transactions.
    try:
        from predict import observe
        observe(*args, **kwargs)
    except Exception:
        # A locked, full, corrupt or unsupported store must not alter hook output.
        return


def main(a):
    root, project, tree, head = identity(".")
    if a.cmd == "review":
        return review(root, a.arg)
    if a.cmd == "search":
        from retrieval import search
        os.chdir(root)
        def evidence():
            return connect(os.environ["UMBRA_HOME"],readonly=True), (project,tree,git("branch","--show-current"),head)
        return search(a.args,run,evidence)
    db = connect(os.environ["UMBRA_HOME"])
    branch = git("branch", "--show-current")
    scope = (project,tree,branch,head)
    owner = digest(a.host, a.session)
    now = time.time()
    key = (project, tree, owner)
    mode, trusted = db.execute("select mode,trusted from config where project=?", (project,)).fetchone() or ("advisory", None)
    if a.cmd == "predict":
        from predict import inspect
        os.chdir(root)
        info=inspect(os.environ["UMBRA_HOME"],scope,root,git,a.view,mode)
        if a.view=="preferences":
            from checks import current_grant, grants
            info["project_requirements"]={"coordination":mode,"current_test_grants":sorted(
                k for k,v in grants(trusted).items() if current_grant(k,v,head,git,digest))}
        return info
    if a.cmd == "mode":
        if a.arg not in ("advisory", "managed", "off"):
            raise ValueError("expected advisory, managed or off")
        with db:
            db.execute("insert or replace into config values(?,?,NULL)", (project, a.arg))
        return dict(mode=a.arg)
    if a.cmd == "sweep":
        with db:
            db.execute("begin immediate")
            if a.apply:
                db.execute("update jobs set state='abandoned',code=2 where project=? and state='running' and seen<?",(project,now-10))
            n = 0
            for table, where in (("tasks","1"),("sessions","tree not in (select tree from leases)"),("jobs","state!='running'")):
                query = f"from {table} where project=? and seen<? and {where}"
                params = (project, now-86400)
                n += db.execute("select count(*) "+query, params).fetchone()[0]
                if a.apply:
                    db.execute("delete "+query, params)
            return dict(expired=n, removed=n if a.apply else 0)
    if a.cmd in ("check","trust"):
        if mode != "managed" or (a.arg not in ("python","node","go") and not (a.cmd=="check" and a.arg is None)):
            raise ValueError("requires managed mode and a supported profile (python, go, node)")
        a.scope=scope
        from checks import check
        report=check(a, db, root, project, head, trusted, git, digest)
        if a.cmd=="check" and not any(r.get("source")=="observed" for r in report.get("results",[report])):
            # Only for prediction, after execution. Never use this identity for ownership or grants.
            session = a.session or (os.environ.get("UMBRA_CHECK_THREAD") if a.host=="codex" else None)
            shadow(scope,a.host,session,"check",root,git,result=report,receipts=db)
        return report
    if a.cmd == "isolate":
        if mode != "managed" or a.arg != head or not re.fullmatch(r"[a-f0-9]{40,64}", head):
            raise ValueError("provide current full base SHA in managed mode")
        import secrets
        label = "umbra-" + secrets.token_hex(6)
        parent = Path.home()/".codex/worktrees" if a.host == "codex" else root.parent
        target = parent/label/root.name
        git("worktree","add","-b","umbra/"+label,str(target),head)
        other, shared, checkout, base = identity(target)
        if other != target.resolve() or shared != project or checkout == tree or base != head:
            raise ValueError("unexpected worktree")
        return dict(switch_to=str(target), base=head, next="Change directories and claim there before editing.")
    if a.cmd in ("event","claim","release","guard") and not a.session:
        raise ValueError("session required")
    if a.cmd == "event" and a.arg not in ("SessionStart","UserPromptSubmit","PreInvocation","PreToolUse","PostToolUse","Stop"):
        raise ValueError("unknown event")
    if a.cmd == "event" and mode == "off":
        return dict(mode=mode, guidance="")
    edit = a.cmd == "claim" or a.cmd == "event" and a.arg == "PreToolUse" and mode == "managed"
    try:
        paths = paths_for(root,a.paths) if edit else []
    except (OSError,ValueError):
        if edit:
            return dict(blocked="Cannot safely claim these paths. Verify the checkout and file types.")
        raise
    if edit and (mode != "managed" or not paths):
        raise ValueError("managed claim requires file paths")
    clean = not git("status","--porcelain","--untracked-files=all") if edit or a.cmd in ("release","recover") else False
    os.chdir(root)
    if a.cmd == "guard":
        lease = db.execute("select * from leases where project=? and tree=? and owner=?",key).fetchone()
        token = guard(lease, branch, head, root)
        if mode!="managed" or lease["gen"] != a.generation or not 0 <= now-lease["seen"] < LEASE:
            raise ValueError("invalid lease")
        if a.expect is not None and a.expect != token:
            raise ValueError("reviewed content changed")
        if (identity(".")!=(root,project,tree,head) or git("branch","--show-current")!=branch
                or not db.execute("select 1 from leases where tree=? and gen=? and owner=?",(tree,a.generation,owner)).fetchone()):
            raise ValueError("ownership changed")
        return dict(review=token, matched=bool(a.expect))
    payload = {}
    if a.cmd=="event" and a.context:
        payload = json.loads(sys.stdin.read(4096))
        if not isinstance(payload,dict) or not isinstance(payload.get("prompt",""),str) or not isinstance(payload.get("paths",[]),list):
            raise ValueError("invalid context")
    if a.cmd=="event" and a.arg=="PreInvocation":
        if a.host=="antigravity" and payload.get("prompt"):
            shadow(scope,a.host,a.session,a.arg,root,git,payload)
        return dict(mode=mode)
    # Read-only tool observations must never become edits, task hints or leases.
    if a.cmd=="event" and a.arg=="PostToolUse" and "signal" in payload:
        if mode!="managed":
            payload.pop("linked",None)
        shadow(scope,a.host,a.session,"signal",root,git,payload)
        return dict(mode=mode)
    hints = []
    if a.cmd=="event" and (a.arg=="SessionStart" or a.arg=="UserPromptSubmit" and mode=="managed") and payload.get("prompt"):
        from retrieval import suggest
        hints=suggest(payload["prompt"],run)
    blocked = None
    checkpoint = None
    with db:
        db.execute("begin immediate")
        if a.cmd=="event" and a.arg=="SessionStart":
            db.execute("delete from tasks where seen<?",(now-86400,))
            db.execute("delete from sessions where project=? and seen<? and tree not in (select tree from leases)", (project,now-86400))
            db.execute("delete from jobs where project=? and state!='running' and seen<?",(project,now-86400))
        if edit and not db.execute("select 1 from config where project=? and mode='managed'",(project,)).fetchone():
            raise ValueError("mode changed")
        lease = db.execute("select * from leases where tree=?", (tree,)).fetchone()
        if edit:
            if lease and lease["owner"] != owner:
                blocked = "Checkout already claimed. Pause or use umbra isolate in a separate branch."
            elif lease and (lease["branch"]!=branch or lease["base"]!=head or not 0<=now-lease["seen"]<LEASE):
                blocked = "Lease expired or HEAD moved. Reconcile and release before continuing."
            elif not lease and not clean:
                blocked = "Checkout already dirty. Preserve changes and isolate."
            elif lease:
                paths = sorted(set(paths+json.loads(lease["paths"])))
                db.execute("update leases set paths=?,seen=? where tree=?", (json.dumps(paths),now,tree))
            else:
                db.execute("insert into leases(project,tree,owner,branch,base,paths,seen) values(?,?,?,?,?,?,?)",
                           (*key,branch,head,json.dumps(paths),now))
        if a.cmd == "recover":
            if (not clean or not lease or lease["gen"]!=a.generation or
                    now-lease["seen"] < LEASE or lease["project"]!=project):
                raise ValueError("only a stale, clean checkout can be recovered")
            db.execute("delete from leases where tree=? and gen=?",(tree,a.generation))
            db.execute("update sessions set state='completed',seen=? where project=? and tree=? and owner=?",
                       (now,project,tree,lease["owner"]))
        if a.cmd == "release":
            if not clean or not db.execute("delete from leases where project=? and tree=? and owner=? and gen=?",
                                           (*key,a.generation)).rowcount:
                raise ValueError("dirty checkout or incorrect lease")
        if a.cmd == "event" and mode=="managed" and a.arg in ("PostToolUse","UserPromptSubmit"):
            db.execute("update leases set seen=? where project=? and tree=? and owner=? and branch=? and base=? and seen between ? and ?",
                       (now,*key,branch,head,now-LEASE,now))
        if a.cmd in ("event","claim","release"):
            state = "blocked" if blocked else "completed" if a.cmd=="release" else "idle" if a.arg=="Stop" else "active"
            db.execute("insert or replace into sessions values(?,?,?,?,?,?,?,?)", (*key,a.host,branch,head,state,now))
        if mode!="off" and a.cmd in ("status","event"):
            from retrieval import resume
            checkpoint=resume(db,scope,owner,a.host,now,a.arg,payload,hints)
        leases = list(db.execute("select * from leases where project=?", (project,)))
        # Keep current checkout ownership visible before any client truncates readers.
        sessions = list(db.execute("""
            SELECT s.*, l.gen AS writer_gen
            FROM sessions AS s LEFT JOIN leases AS l
              ON l.project=s.project AND l.tree=s.tree AND l.owner=s.owner
            WHERE s.project=? AND (s.seen>? OR l.gen IS NOT NULL)
            ORDER BY (l.gen IS NOT NULL) DESC, (s.tree=?) DESC, s.seen DESC
            LIMIT 32
        """, (project, now-86400, tree)))
        jobs = [dict(j) for j in db.execute("select id,profile,host,base,started,seen,state,code,tests,skipped from jobs where project=? order by id desc limit 5",(project,))]
    if a.cmd=="event" and not blocked:
        shadow(scope,a.host,a.session,a.arg,root,git,payload,hints)
    mine = next((l for l in leases if (l["tree"],l["owner"])==(tree,owner)),None)
    overlap = sum(bool(set(paths).intersection(json.loads(l["paths"]))) for l in leases if l["tree"]!=tree)
    def age(t):
        return "stale" if not 0<=now-t<LEASE else None
    activity = [dict(host=s["host"], checkout=s["tree"][:10], here=s["tree"]==tree,
                     state=age(s["seen"]) or s["state"], seen=s["seen"], base=s["base"][:12],
                     writer=s["writer_gen"] is not None)
                for s in sessions]
    for job in jobs:
        if job["state"]=="running" and now-job["seen"]>10:
            job["state"]="stale"
    profiles={}
    if trusted:
        from checks import grants, current_grant
        profiles=grants(trusted)
    approved=sorted(k for k,v in profiles.items() if current_grant(k,v,head,git,digest))
    guide = GUIDE+" Mode "+mode+". "
    if mode=="managed":
        guide+="Use umbra status. Pause for another writer. "
        if a.host!="hermes" and len(approved)!=len(profiles):
            guide+="Some test approvals are stale. Inspect status and run only current profiles. "
        elif a.host!="hermes" and approved:
            guide+="For relevant tests use umbra check ("+", ".join(approved)+"). "
        elif a.host=="hermes":
            guide+="Read only. Respect writers. Use existing verification and approval tools. "
    guide+=" ".join(
        f"{s['host']} {s['state']} {'writer' if s['writer'] else 'reader'} "
        f"({'here' if s['here'] else 'other checkout'})." for s in activity[:5]
    )
    if mine:
        guide+=" Current lease "+str(mine["gen"])+"."
    if jobs and mode!="off":
        guide+=" Last project check "+jobs[0]["state"]+" (observe only)."
        if jobs[0]["state"]=="failed":
            failure=db.execute("""select locations from failures join jobs on job=id
                where project=? and tree=? and branch=? and base=? and id=? and seen between ? and ?""",
                (*scope,jobs[0]["id"],now-86400,now)).fetchone()
            if failure:
                guide+=" Historical failure #"+str(jobs[0]["id"])+" "+jobs[0]["profile"]+" "+failure[0]+". Recheck current files."
    if mode!="off":
        tool = "umbra_search" if a.host=="hermes" else "umbra search"
        guide+=" Use "+tool+" for ranked code, similar implementations and failed checks."
        if hints:
            guide+=" Candidate locations (partial, local data only) "+json.dumps(hints)+"."
        if checkpoint:
            guide+=" Prior task host="+checkpoint["host"]+" goal="+checkpoint["goal"]+" (unverified). "+checkpoint["next"].capitalize()+"."
            if checkpoint["files"]:
                guide+=" Local file hints only "+json.dumps(checkpoint["files"])+"."
            elif checkpoint["candidates"] and not hints:
                guide+=" Prior candidate locations (unverified) "+json.dumps(checkpoint["candidates"])+"."
    result = dict(checkpoint=checkpoint,mode=mode, activity=activity, jobs=jobs, overlap=overlap, guidance=guide,
                  generation=mine["gen"] if mine else None, blocked=blocked,
                  stale_claims=[l["gen"] for l in leases if age(l["seen"])])
    result["profile_trusted"]=bool(approved)
    result["profiles"]={k:dict(revision=v.get("head"),targets=v["targets"],current=k in approved,include=v.get("include",[]),**v.get("resources",{}))
                        for k,v in profiles.items()}
    if a.cmd == "doctor":
        result.update(schema=2, database_bytes=(Path(os.environ["UMBRA_HOME"])/"live/state.sqlite").stat().st_size,
                      hooks="Verify actual delivery per client. Shell edits bypass file hooks.")
    return result


if __name__ == "__main__":
    if sys.argv[1:2]==["predict"]:
        parser=argparse.ArgumentParser(allow_abbrev=False)
        parser.add_argument("--json",action="store_true")
        views=parser.add_mutually_exclusive_group()
        for view in ("why","stats","readiness","replay","research","preferences","off","shadow","forget"):
            views.add_argument("--"+view,action="store_const",const=view,dest="view")
        parser.set_defaults(cmd="predict",view="preview",host="human",session="")
        a=parser.parse_args(sys.argv[2:])
        try:
            print(json.dumps(main(a),indent=None if a.json else 2))
        except (OSError,ValueError,sqlite3.Error,subprocess.SubprocessError) as e:
            print(json.dumps(dict(unavailable=type(e).__name__)))
            sys.exit(2)
        sys.exit(0)
    if sys.argv[1:2]==["search"]:
        try:
            response=main(argparse.Namespace(cmd="search",args=sys.argv[2:],host="human",session=""))
            if "--json" in sys.argv:
                print(json.dumps(response))
            else:
                for r in response["matches"]:
                    if "path" in r:
                        print(f"{r['path']}:{r['line']}",r["kind"])
                    else:
                        print("check",r["id"],r["profile"],r["state"],"tests",r["tests"],
                              *(f"{p['path']}:{p['line']}" for p in r["locations"]))
                print(response["scope"])
                if response.get("partial") or response["truncated"]:
                    print("Partial results. Narrow the query.")
        except (OSError,ValueError,sqlite3.Error,subprocess.SubprocessError) as e:
            print(json.dumps(dict(unavailable=str(e) if type(e)==ValueError else type(e).__name__)))
            sys.exit(2)
        sys.exit(0)
    parser=argparse.ArgumentParser(allow_abbrev=False)
    parser.add_argument("cmd",choices="mode event status doctor claim release recover guard trust check review isolate sweep".split())
    parser.add_argument("--host",choices=HOSTS,default="human")
    parser.add_argument("--session",default="")
    parser.add_argument("--generation",type=int)
    parser.add_argument("--npm",action="append",default=[])
    parser.add_argument("--postgres",action="store_true")
    parser.add_argument("--include",action="append",default=[])
    parser.add_argument("--expect")
    parser.add_argument("--resource")
    for flag in ("apply","fresh","json","context"):
        parser.add_argument("--"+flag,action="store_true")
    parser.add_argument("args",nargs="*")
    a=parser.parse_intermixed_args()
    a.arg=a.args[0] if a.args else None
    a.paths=a.args if a.cmd=="claim" else a.args[1:]
    if a.npm and (a.cmd!="trust" or a.arg!="node"):
        parser.error("--npm requires trust node")
    if a.postgres and (a.cmd!="trust" or a.arg!="go"):
        parser.error("--postgres requires trust go")
    if a.include and (a.cmd!="trust" or a.arg not in ("go","node")):
        parser.error("--include only applies to trust go or trust node")
    if (a.context and a.cmd!="event" or a.cmd not in ("event","claim","trust") and len(a.args)>1 or
            a.cmd in ("status","doctor","release","recover","guard","sweep") and a.args or
            a.expect is not None and a.cmd!="guard" or a.resource is not None and a.cmd!="check" or
            a.apply and a.cmd!="sweep" or a.fresh and a.cmd!="check"):
        parser.error("unexpected arguments")
    try:
        response=main(a)
        if a.cmd=="status" and not a.json:
            print("Umbra",response["mode"],"·",len(response["activity"]),"recent sessions")
            for name,approval in response["profiles"].items():
                basis="inputs" if approval["include"] else "revision"
                print(name, "approved" if approval["current"] else "stale", basis, *approval["targets"][:6])
                if approval.get("postgres"):
                    print("  disposable PostgreSQL",approval["postgres"])
                for package,version,_ in approval.get("npm",[]):
                    print("  offline",package,version)
            if response["checkpoint"]:
                print("Prior task",json.dumps(response["checkpoint"]))
            for row in response["activity"]:
                print(row["host"],row["state"],"writer" if row["writer"] else "reader",
                      "here" if row["here"] else row["checkout"],row["base"])
            for job in response["jobs"]:
                print("check", job["id"],job["host"],job["state"],"tests",job["tests"],"skipped",job["skipped"])
            if response["stale_claims"]:
                print("Stale leases",*response["stale_claims"])
            if response["generation"]:
                print("Your generation",response["generation"])
        else:
            print(json.dumps(response,indent=None if a.json else 2))
        sys.exit(2 if response.get("blocked") else response.get("exit",0))
    except (OSError,ValueError,sqlite3.Error,subprocess.SubprocessError) as e:
        print(json.dumps(dict(unavailable=str(e) if type(e)==ValueError else type(e).__name__)))
        sys.exit(2)
