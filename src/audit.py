"""Read only exact local manifests. Only an explicit CLI argument can reach OSV."""
import json
import os
from pathlib import Path
import re
import runpy
import stat
import sys

api=runpy.run_path(str(Path(__file__).resolve().parents[1]/"integrations/hermes/hermes-umbra/advisories.py"))
NAME=r"(?:@[a-z0-9._-]+/)?[A-Za-z0-9][A-Za-z0-9._/-]{0,159}"
VERSION=r"[0-9][0-9a-zA-Z.+_-]{0,95}"


def manifest(path):
    with os.fdopen(os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as f:
        if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
            raise ValueError("Not a file")
        data=f.read(8*1024*1024+1)
        if len(data)>8*1024*1024:
            raise ValueError("Oversized manifest")
        return data.decode()


def inventory(root):
    rows=set()
    gaps=0
    def add(eco,name,version):
        nonlocal gaps
        if not re.fullmatch(NAME,name) or not re.fullmatch(VERSION,version):
            gaps+=1
        else:
            rows.add(api["identity"](eco,name,version))
    for file in ("package-lock.json","requirements.txt","go.mod"):
        try:
            body=manifest(root/file)
        except FileNotFoundError:
            continue
        if file=="package-lock.json":
            lock=json.loads(body)
            if lock.get("lockfileVersion") not in (2,3):
                raise ValueError("Unsupported lockfile")
            for path,item in lock["packages"].items():
                if not path:
                    continue
                if item.get("link") or "node_modules/" not in path:
                    gaps+=1
                    continue
                add("npm",item.get("name") or path.rsplit("node_modules/",1)[1],item.get("version",""))
        elif file=="requirements.txt":
            for line in body.splitlines():
                line=line.partition("#")[0].strip()
                if line:
                    if m:=re.fullmatch(r"("+NAME+r")\s*==\s*("+VERSION+r")",line):
                        add("PyPI",*m.groups())
                    else:
                        gaps+=1
        else:
            if re.search(r"(?m)^\s*(?:replace|exclude)\b",body):
                gaps+=1
                continue
            block=False
            for line in body.splitlines():
                line=line.partition("//")[0].strip()
                if re.fullmatch(r"require\s*\(",line):
                    block=True
                elif line==")":
                    block=False
                elif line and (block or re.match(r"require\b",line)):
                    if m:=re.fullmatch(r"(?:require\s+)?("+NAME+r")\s+v("+VERSION+r")",line):
                        add("Go",*m.groups())
                    else:
                        gaps+=1
    return sorted(rows),gaps


def main(args):
    if args:
        m=re.fullmatch(r"(npm|Go|PyPI):("+NAME+r")@v?("+VERSION+r")",args[0])
        if len(args)!=1 or not m or any(x in ("",".","..") for x in m[2].split("/")):
            raise ValueError("Expected ecosystem:name@version")
        packages,gaps=[api["identity"](*m.groups())],0
    else:
        packages,gaps=inventory(Path.cwd())
    if not packages or len(packages)>5000:
        print("Incomplete. No supported pins or too many entries.")
        return 2
    snapshot=api["inventory"]()
    missing=matches=0
    for package in packages:
        row=api["lookup"](package,online=bool(args),force=bool(args),snapshot=snapshot)
        if row["ids"] is None:
            missing+=1
        if row["ids"] or args:
            print(*package,api["describe"](row))
        matches+=bool(row["ids"])
    print(f"{len(packages)} pins, {matches} flagged, {missing} unknown/stale, {gaps} unresolved. Version check only.")
    return 1 if matches else 2 if missing or gaps else 0


if __name__=="__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Exception:
        print("Audit incomplete. Check the exact version, manifest or service availability.",file=sys.stderr)
        sys.exit(2)
