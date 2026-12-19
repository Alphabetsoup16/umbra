"""Shared execution of explicitly trusted test profiles."""
from contextlib import ExitStack
import json
from copy import copy
import languages
import os
from pathlib import Path
import platform
import re
import signal
import subprocess
import sys
import tempfile
import time
from hashlib import sha256

RUNNER = """
import sys, unittest, json, os, signal, threading, time
parent = int(sys.argv[2])
def monitor():
    deadline = time.monotonic() + 62
    while os.getppid() == parent and time.monotonic() < deadline:
        time.sleep(.3)
    os.killpg(os.getpgrp(), signal.SIGKILL)
threading.Thread(target=monitor,daemon=True).start()
sys.path.insert(0,os.getcwd())
suite=unittest.defaultTestLoader.discover('.')
import inspect
points=[]
class Report(unittest.TextTestResult):
    def note(self,test):
        try:
            method=getattr(test,test._testMethodName)
            points.append([os.path.relpath(inspect.getfile(method)),method.__code__.co_firstlineno])
        except (AttributeError,TypeError,ValueError,OSError):
            pass
    def addFailure(self,test,err):
        if len(points)<5: self.note(test)
        super().addFailure(test,err)
    def addError(self,test,err):
        if len(points)<5: self.note(test)
        super().addError(test,err)
    def addSubTest(self,test,subtest,err):
        if err and len(points)<5: self.note(test)
        super().addSubTest(test,subtest,err)
r=unittest.TextTestRunner(resultclass=Report,stream=open(os.devnull,'w')).run(suite)
with open(sys.argv[1],'x') as f:
    json.dump([r.testsRun,len(r.skipped),points],f)
sys.exit(1 if not r.wasSuccessful() else 2 if r.skipped or r.expectedFailures or not r.testsRun else 0)
"""


def snapshot(root, head, git, digest, dest=None):
    if (git("rev-parse","HEAD") != head or
            git("status","--porcelain","--ignored","--untracked-files=all")):
        raise ValueError("requires clean checkout without ignored files")
    rows = git("ls-tree","-rz",head).split("\0")[:-1]
    if len(rows)>1000:
        raise ValueError("suite too large for pilot")
    inputs = []
    size = 0
    for row in rows:
        meta, name = row.split("\t",1)
        path = root/name
        if (not meta.startswith("100644 blob ") or not path.is_file() or path.is_symlink()
                or path.resolve()!=path or path.stat().st_mode & 0o111):
            raise ValueError("requires ordinary tracked files")
        size += path.stat().st_size
        if size>8*1024**2:
            raise ValueError("suite too large for pilot")
        data=path.read_bytes()
        inputs.append((name,sha256(data).hexdigest()))
        if dest:
            target=dest/name
            target.parent.mkdir(parents=True,exist_ok=True)
            with target.open("xb") as f:
                f.write(data)
    return digest(head, inputs, RUNNER, sys.executable, sys.version, platform.platform(),
                  Path(sys.executable).stat().st_mtime_ns, "isolated-v1")


def result(row, observed):
    return dict(id=row["id"], profile=row["profile"], source="observed" if observed else "executed", state=row["state"],
                exit=row["code"] if row["code"] is not None else 2, tests=row["tests"], skipped=row["skipped"])


def grants(raw):
    if not raw:
        return {}
    if re.fullmatch("[a-f0-9]{64}",raw):
        return {"python":{"key":raw,"targets":[]}}
    return json.loads(raw)


def current_grant(profile, approval, head, git, digest):
    resources=approval.get("resources")
    if resources:
        import test_resources
        try:
            if approval.get("runtime")!=test_resources.fingerprint("",resources,digest):
                return False
        except OSError:
            return False
    if not approval.get("include"):
        return approval.get("head",head)==head
    try:
        paths=languages.input_paths(profile,approval["include"])
        base=languages.scoped_key(
            profile,paths,approval["targets"],head,git,digest,languages.tool(profile))
        return approval["key"]==(test_resources.fingerprint(base,resources,digest) if resources else base)
    except (OSError,ValueError,subprocess.SubprocessError):
        return False


def check(a, db, root, project, head, trusted, git, digest):
    profiles=grants(trusted)
    if a.arg:
        return single(a, db, root, project, head, profiles.get(a.arg), git, digest)
    profiles={k:v for k,v in profiles.items() if v.get("include") or v.get("head",head)==head}
    stale=[k for k,v in profiles.items() if not current_grant(k,v,head,git,digest)]
    if stale:
        raise ValueError("review changed inputs or select a current profile explicitly: "+", ".join(stale))
    if not profiles:
        raise ValueError("no approved profiles for this revision")
    results=[]
    for name in sorted(profiles):
        request=copy(a)
        request.arg=name
        results.append(single(request,db,root,project,head,profiles[name],git,digest))
    if len(results)==1:
        return results[0]
    return dict(results=results,exit=max(r["exit"] for r in results))


def single(a, db, root, project, head, approval, git, digest):
    os.chdir(root)
    if a.resource is not None and not re.fullmatch("[a-z0-9-]{1,32}", a.resource):
        raise ValueError("invalid resource")
    # spawnSync can outlive a killed Node process. Check direct parentage,
    # not whether a potentially recycled PID exists. Never pass this to tests.
    cli_pid = int(os.environ["UMBRA_CLI_PID"])

    def attached():
        return os.getppid() == cli_pid

    resource=digest(a.resource) if a.resource else None
    with tempfile.TemporaryDirectory(prefix="umbra-check-") as temp:
        dest=Path(temp)/"suite"
        dest.mkdir()
        receipt=Path(temp)/"result"
        profile=a.arg
        targets=a.args[1:] if a.cmd=="trust" else (approval or {}).get("targets",[])
        if a.cmd=="check" and not approval:
            raise ValueError("untrusted profile")
        include=sorted(set(a.include)) if a.cmd=="trust" else approval.get("include",[])
        resources={} if a.cmd=="trust" else approval.get("resources",{})
        if a.npm or a.postgres or resources:
            import test_resources
            if a.postgres:
                resources["postgres"]=test_resources.IMAGE
            if a.npm:
                resources["npm"]=test_resources.pins(a.npm,head,git)
        if profile=="python":
            if targets:
                raise ValueError("python uses unittest discovery")
            fingerprint=snapshot(root,head,git,digest,dest)
            def current():
                return snapshot(root,head,git,digest)
        else:
            fingerprint,targets,entries,identity=languages.plan(profile,targets,head,git,digest,include)
            def bind(key):
                return test_resources.fingerprint(key,resources,digest) if resources else key
            fingerprint=bind(fingerprint)
            def current():
                return bind(languages.plan(profile,targets,head,git,digest,include)[0])
            if resources.get("npm") and a.cmd=="trust":
                test_resources.stage(resources["npm"],dest)
        def permissions():
            row=db.execute("select trusted from config where project=? and mode='managed'",(project,)).fetchone()
            if not row:
                return {}
            return grants(row[0])
        if a.cmd=="trust":
            with db:
                db.execute("begin immediate")
                profiles=permissions()
                profiles[profile]=dict(key=fingerprint,head=head,targets=targets)
                if resources:
                    profiles[profile].update(resources=resources,runtime=test_resources.fingerprint("",resources,digest))
                if include:
                    profiles[profile]["include"]=include
                if not db.execute("update config set trusted=? where project=? and mode='managed'",(json.dumps(profiles),project)).rowcount:
                    raise ValueError("managed mode required")
            return dict(trusted=head,profile=profile,targets=targets,**resources,**({"include":include} if include else {}))
        if fingerprint!=approval["key"]:
            raise ValueError("untrusted inputs. Review the suite before authorizing it.")
        key=digest(project,profile,head,fingerprint,resource)
        limit=60 if profile=="python" else 420 if resources.get("postgres") else 180
        now=time.time()
        with db:
            db.execute("begin immediate")
            db.execute("update jobs set state='abandoned',code=2 where state='running' and (seen<? or seen>?)",(now-10,now+1))
            if permissions().get(profile)!=approval:
                raise ValueError("profile revoked")
            if not attached():
                raise ValueError("CLI disconnected")
            peer=None if a.fresh else db.execute("select * from jobs where key=? and state='running'",(key,)).fetchone()
            if not peer:
                if resource and db.execute("select 1 from jobs where resource=? and state='running'",(resource,)).fetchone():
                    raise ValueError("resource busy, retry later")
                job=db.execute("insert into jobs(project,key,host,base,started,seen,state,resource,profile) values(?,?,?,?,?,?,'running',?,?)",
                               (project,digest(key,os.urandom(16).hex()) if a.fresh else key,a.host,head,now,now,resource,profile)).lastrowid
        def valid():
            return permissions().get(profile)==approval and current()==fingerprint
        start=time.monotonic()
        if peer:
            while True:
                if not attached():
                    raise ValueError("follower disconnected")
                time.sleep(.08)
                row=db.execute("select * from jobs where id=?",(peer["id"],)).fetchone()
                if not row or time.monotonic()-start>limit+5 or time.time()-row["seen"]>10:
                    raise ValueError("shared evidence expired")
                if row["state"]!="running":
                    if not valid():
                        raise ValueError("inputs changed")
                    return result(row,True)
        def pulse(cleaning=False):
            if not cleaning and (not attached() or permissions().get(profile)!=approval):
                raise ValueError("owner disconnected or profile revoked")
            now=time.time()
            with db:
                alive=db.execute("update jobs set seen=? where id=? and state='running' and seen between ? and ?",
                                 (now,job,now-10,now+1)).rowcount
            if not cleaning and (not alive or time.monotonic()-start>limit):
                raise ValueError("check timed out or lost ownership")

        points=[]
        state,code,count,skipped="invalid",2,None,None
        try:
            env={"PATH":"/usr/bin:/bin","HOME":temp,"LC_ALL":"C"}
            command=[sys.executable,"-ISB","-c",RUNNER,str(receipt),str(os.getpid())]
            if profile!="python":
                languages.materialize(entries,dest)
                if resources.get("npm"):
                    test_resources.stage(resources["npm"],dest)
                env.update(PATH=languages.TOOL_PATH,TMPDIR=temp,LANG="en_US.UTF-8")
                command=[sys.executable,"-ISB",str(languages.HERE),str(os.getpid()),str(receipt),
                         profile,json.dumps([targets,identity])]
                if not attached() or not valid():
                    raise ValueError("owner disconnected or inputs changed")
            with ExitStack() as stack:
                if resources.get("postgres"):
                    env["DATABASE_URL"]=stack.enter_context(test_resources.postgres(pulse))
                    pulse()
                    if not valid():
                        raise ValueError("inputs changed during startup")
                child=stack.enter_context(subprocess.Popen(command,cwd=dest,
                                  stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                                  start_new_session=True,env=env))
                try:
                    while child.poll() is None:
                        try:
                            child.wait(timeout=.5)
                        except subprocess.TimeoutExpired:
                            pulse()
                finally:
                    if child.poll() is None:
                        os.killpg(child.pid,signal.SIGKILL)
            if receipt.is_file() and not receipt.is_symlink() and receipt.stat().st_size<=8192 and valid():
                count,skipped,details=json.loads(receipt.read_text())
                if type(count)!=int or type(skipped)!=int or not (0<=count<=2147483647 and 0<=skipped<=2147483647):
                    raise ValueError("invalid test counts")
                if child.returncode==0 and count>0 and not skipped:
                    state,code="passed",0
                elif child.returncode==1:
                    from retrieval import locations
                    allowed=set(git("ls-files","-z").split("\0")) if profile=="python" else set(entries)
                    points=locations(profile,details,root,allowed)
                    state,code="failed",1
        finally:
            with db:
                db.execute("begin immediate")
                now=time.time()
                if not attached() or permissions().get(profile)!=approval:
                    state,code,count,skipped="abandoned",2,None,None
                if not db.execute("""update jobs set state=?,code=?,tests=?,skipped=?,seen=?
                    where id=? and state='running' and seen between ? and ?""",
                    (state,code,count,skipped,now,job,now-10,now+1)).rowcount:
                    raise ValueError("lost ownership")
                if state=="failed":
                    db.execute("insert into failures values(?,?,?,?)",
                               (job,a.scope[1],a.scope[2],json.dumps(points)))
        return result(db.execute("select * from jobs where id=?",(job,)).fetchone(),False)
