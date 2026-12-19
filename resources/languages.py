"""Small, explicit offline Go and Node profiles. Executed in a private Git snapshot."""
import json
import os
from pathlib import Path
import platform
import pwd
import re
import signal
import subprocess as sp
import sys
import threading
import time

HERE = Path(__file__).resolve()
REPORTER = HERE.with_name("node-report.mjs")
TOOL_PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
NODE_TEST = re.compile(r"(?:^|/)(?:[^/]+\.(?:test|spec)|test|test-[^/]+)\.[cm]?js$")
SAFE = re.compile(r"[\w@+.-][\w@+./-]*")
GO_ARGS = ["test", "-json", "-mod=readonly", "-count=1", "-p=2", "-timeout=90s"]
NODE_ARGS = ["--test", "--test-concurrency=2", "--test-reporter="+str(REPORTER)]


def tool(profile):
    if profile not in ("node","go"):
        raise ValueError("unknown test runtime")
    candidates = (Path(folder)/profile for folder in TOOL_PATH.split(":"))
    match = next((p for p in candidates if p.is_file() and os.access(p,os.X_OK)), None)
    if not match:
        raise ValueError(f"{profile} unavailable in trusted tool directories")
    exe = match.resolve(strict=True)
    st = exe.stat()
    return [str(exe), st.st_size, st.st_mtime_ns, st.st_ino]


def input_paths(profile, include):
    if not include:
        return []
    if profile not in ("node","go") or len(include)>128:
        raise ValueError("carryover requires explicit Go or Node inputs")
    for path in include:
        if (not SAFE.fullmatch(path) or path.startswith("-")
                or set(path.lower().split("/")) & {"", ".", "..", ".git"}):
            raise ValueError("use literal repository-relative input paths")
    manifests = (["go.mod","go.sum","go.work","go.work.sum"] if profile=="go" else
                 ["package.json","package-lock.json","npm-shrinkwrap.json","pnpm-lock.yaml","yarn.lock"])
    return sorted(set(include+manifests))


def scoped_key(profile, paths, targets, head, git, digest, identity):
    # Tree IDs cover every nested name, blob and file mode, including new files.
    trees=git("--no-replace-objects","--literal-pathspecs","ls-tree","--full-tree","-z",head,"--",*paths)
    return digest("scoped-1",profile,paths,trees,targets,identity,platform.platform(),
                  HERE.read_text(),REPORTER.read_text() if profile=="node" else "")


def plan(profile, targets, head, git, digest, include=None):
    if git("rev-parse","HEAD") != head or git("status","--porcelain","--untracked-files=all"):
        raise ValueError("requires a clean checkout")
    entries = {}
    size = 0
    paths=input_paths(profile,include)
    for row in git("--no-replace-objects","--literal-pathspecs","ls-tree","-rlz",head,"--",*paths).split("\0")[:-1]:
        info,name = row.split("\t",1)
        mode,kind,oid,length = info.split()
        if (mode not in ("100644","100755") or kind!="blob"
                or any(x in ("",".","..",".git") for x in name.split("/"))):
            raise ValueError("only regular tracked files are supported")
        size += int(length)
        if len(entries)>=12000 or size>128*1024**2:
            raise ValueError("tracked snapshot exceeds the shared test limit")
        entries[name]=(oid,int(length),mode)
    for path in include or []:
        if path not in entries and not any(p.startswith(path+"/") for p in entries):
            raise ValueError("missing approved input")
    if profile=="go":
        if "go.mod" not in entries:
            raise ValueError("Go requires a root go.mod")
        targets=targets or ["./..."]
        for target in targets:
            if target not in (".","./...") and not (
                    target.startswith("./") and SAFE.fullmatch(target[2:])
                    and not set(target.split("/")[1:]).intersection({"",".","..","..."})):
                raise ValueError("use local Go packages such as ./internal/events")
        args=GO_ARGS
    else:
        targets=targets or sorted(p for p in entries if NODE_TEST.search(p))
        if not targets or any(p not in entries or p.startswith("-") or not SAFE.fullmatch(p)
                              or not NODE_TEST.search(p) for p in targets):
            raise ValueError("select tracked Node test files such as test/example.test.mjs")
        args=NODE_ARGS
    if len(targets)>256 or len(set(targets))!=len(targets):
        raise ValueError("too many or duplicate targets")
    identity=tool(profile)
    if paths:
        return scoped_key(profile,paths,targets,head,git,digest,identity),targets,entries,identity
    key=digest("offline-1",profile,head,git("rev-parse",head+"^{tree}"),targets,identity,
               args,platform.platform(),HERE.read_text(),REPORTER.read_text() if profile=="node" else "")
    return key,targets,entries,identity


def materialize(entries,dest):
    # Only the elected owner reads blobs. No checkout filters, ignored files or local configs.
    with sp.Popen(["/usr/bin/git","cat-file","--batch"],stdin=sp.PIPE,stdout=sp.PIPE,
                  stderr=sp.DEVNULL,env={"PATH":"/usr/bin:/bin","GIT_NO_REPLACE_OBJECTS":"1",
                                        "GIT_NO_LAZY_FETCH":"1","GIT_CONFIG_GLOBAL":"/dev/null"}) as proc:
        for name,(oid,length,mode) in entries.items():
            proc.stdin.write((oid+"\n").encode())
            proc.stdin.flush()
            if proc.stdout.readline().split()!=[oid.encode(),b"blob",str(length).encode()]:
                raise ValueError("missing snapshot blob")
            data=proc.stdout.read(length)
            if len(data)!=length or proc.stdout.read(1)!=b"\n":
                raise ValueError("incomplete snapshot")
            path=dest/name
            path.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
            with path.open("xb") as f:
                f.write(data)
            if mode=="100755":
                path.chmod(0o700)
        proc.stdin.close()
        if proc.wait(timeout=4):
            raise ValueError("snapshot failed")


FAILURES = []


def node(exe,targets):
    # Umbra's own install tests expect a local CLI pointing at this exact checkout.
    if Path("bin/umbra.mjs").is_file() and Path("package.json").is_file() and json.loads(
            Path("package.json").read_text()).get("name")=="umbra":
        link=Path.home()/".local/bin/umbra"
        link.parent.mkdir(parents=True)
        link.symlink_to(Path.cwd()/"bin/umbra.mjs")
    r=sp.run([exe,*NODE_ARGS,*targets],stdout=sp.PIPE)
    if not r.stdout:
        return 2,0,0
    info=json.loads(r.stdout)
    FAILURES.extend(info.get("failures",[])[:5])
    count=info["tests"]
    skipped=info["skipped"]+info["todo"]
    if r.returncode or not info["success"] or info["failed"]:
        return 1,count,skipped
    if info["files"]!=len(targets) or info["cancelled"] or skipped or not count or info["passed"]!=count:
        return 2,count,skipped
    return 0,count,0


def go(exe,targets):
    home=Path(pwd.getpwuid(os.getuid()).pw_dir)
    os.environ.update(GOTOOLCHAIN="local",GOENV="off",GOPROXY="off",GOSUMDB="off",
                      GOWORK="off",GOVCS="*:off",GOMAXPROCS="2",GOTELEMETRY="off",
                      GOCACHE=str(home/"Library/Caches/go-build"),GOMODCACHE=str(home/"go/pkg/mod"))
    mod=json.loads(sp.check_output([exe,"mod","edit","-json"]))
    if any(not r["New"].get("Version") for r in mod.get("Replace") or []):
        return 2,0,0
    if sp.run([exe,"mod","verify"],stdout=sp.DEVNULL).returncode:
        return 2,0,0
    count=skips=0
    started=set()
    ended=set()
    failed=False
    with sp.Popen([exe,*GO_ARGS,*targets],stdout=sp.PIPE) as proc:
        for line in proc.stdout:
            event=json.loads(line)
            action=event["Action"]
            name=event.get("Test")
            package=event.get("Package")
            if action in ("fail","build-fail"):
                failed=True
                if name and len(FAILURES)<5 and name.split("/")[0] not in FAILURES:
                    FAILURES.append(name.split("/")[0])
            if name:
                # Top-level tests count once even when they have subtests.
                if action=="skip":
                    skips+=1
                if "/" not in name and action in ("pass","fail","skip"):
                    count+=1
            elif action=="start":
                started.add(package)
            elif action in ("pass","skip","fail"):
                ended.add(package)
    if failed or proc.returncode:
        return 1,count,skips
    if not count or skips or not started or started!=ended:
        return 2,count,skips
    return 0,count,0


if __name__=="__main__":
    parent,receipt,profile,details=sys.argv[1:]
    def watch():
        deadline=time.monotonic()+185
        while os.getppid()==int(parent) and time.monotonic()<deadline:
            time.sleep(.3)
        os.killpg(os.getpgrp(),signal.SIGKILL)
    threading.Thread(target=watch,daemon=True).start()
    targets,identity=json.loads(details)
    if identity!=tool(profile):
        sys.exit(2)
    code,count,skips={"go":go,"node":node}[profile](identity[0],targets)
    with open(receipt,"x") as f:
        json.dump([count,skips,FAILURES],f)
    sys.exit(code)
