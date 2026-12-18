"""Optional, explicit shared test inputs. No registry access or package managers."""
import base64
from contextlib import contextmanager
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess as sp
import tarfile
import time

IMAGE = "postgres:16-alpine@sha256:f2f98726820d0342055351c6e9d36e705f5bfffb3dd53ff556325114b08afb6d"
TOOLS = Path("/Applications/Rancher Desktop.app/Contents/Resources/resources/darwin/bin")
CACHE = Path.home()/".npm/_cacache/content-v2/sha512"
MAX = 8 * 1024**2


def pins(names, head, git):
    if not names:
        return []
    if len(set(names)) != len(names) or len(names)>16:
        raise ValueError("select up to 16 distinct packages")
    if int(git("cat-file","-s",head+":package-lock.json"))>MAX:
        raise ValueError("oversized lockfile")
    lock=json.loads(git("--no-replace-objects","show",head+":package-lock.json"))
    if not isinstance(lock,dict) or lock.get("lockfileVersion") not in (2,3) or not isinstance(lock.get("packages"),dict):
        raise ValueError("requires committed npm lockfile v2 or v3")
    result=[]
    for name in sorted(names):
        if not re.fullmatch(r"(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*",name):
            raise ValueError("invalid package name")
        item=lock["packages"].get("node_modules/"+name)
        if not isinstance(item,dict) or item.get("link") or item.get("hasInstallScript"):
            raise ValueError("requires a locked registry package without install hooks")
        version=item.get("version","")
        url=f"https://registry.npmjs.org/{name}/-/{name.split('/')[-1]}-{version}.tgz"
        if item.get("resolved")!=url or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?",str(version)):
            raise ValueError("unsupported registry or version")
        integrity=str(item.get("integrity",""))
        if not re.fullmatch("sha512-[a-zA-Z0-9+/]{86}==",integrity):
            raise ValueError("requires exact sha512 integrity")
        result.append([name,version,base64.b64decode(integrity[7:],validate=True).hex()])
    return result


def fingerprint(key, options, digest):
    if not options:
        return key
    tools=[]
    if options.get("postgres"):
        for name in ("rdctl","docker"):
            s=(TOOLS/name).stat()
            tools.append((s.st_ino,s.st_size,s.st_mtime_ns))
    return digest(key,options,tools,Path(__file__).read_text(),
                  Path(__file__).with_name("checks.py").read_text())


def stage(packages,dest):
    if not packages:
        return
    modules=dest/"node_modules"
    modules.mkdir(mode=0o700)
    left=32*1024**2
    for name,version,sha in packages:
        path=CACHE/sha[:2]/sha[2:4]/sha[4:]
        if path.resolve()!=path or not path.is_file():
            raise ValueError("approved npm archive missing from offline cache")
        with os.fdopen(os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as f:
            if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                raise ValueError("expected ordinary archive")
            blob=f.read(MAX+1)
        if len(blob)>MAX or hashlib.sha512(blob).hexdigest()!=sha:
            raise ValueError("npm archive size or integrity mismatch")
        target=modules/name
        target.mkdir(parents=True)
        try:
            with gzip.GzipFile(fileobj=io.BytesIO(blob)) as stream:
                raw=stream.read(left+1)
            left-=len(raw)
            if left<0:
                raise ValueError("expanded dependencies exceed 32 MiB")
            with tarfile.open(fileobj=io.BytesIO(raw),mode="r:") as archive:
                for index,entry in enumerate(archive):
                    parts=entry.name.split("/")
                    if (index>=4096 or parts[0]!="package" or len(parts)>32 or
                        any(p.lower() in ("",".","..","node_modules",".git") or "\\" in p for p in parts)):
                        raise ValueError("unsafe package path")
                    if entry.isdir():
                        continue
                    if len(parts)<2 or not entry.isfile() or entry.issparse() or entry.name.endswith(".node"):
                        raise ValueError("unsupported package entry")
                    file=target.joinpath(*parts[1:])
                    file.parent.mkdir(parents=True,exist_ok=True)
                    with file.open("xb") as out:
                        out.write(archive.extractfile(entry).read())
        except (tarfile.TarError,EOFError) as exc:
            raise ValueError("invalid npm archive") from exc
        meta=json.loads((target/"package.json").read_bytes())
        if not isinstance(meta,dict) or meta.get("name")!=name or meta.get("version")!=version:
            raise ValueError("unexpected package identity")
        if any(meta.get(k) for k in ("dependencies","optionalDependencies","peerDependencies","bundledDependencies","bundleDependencies")):
            raise ValueError("only standalone JS packages supported")


def run(args,pulse,timeout=10,optional=False,password=None):
    env={"HOME":str(Path.home()),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin"}
    if password:
        env["POSTGRES_PASSWORD"]=password
    with sp.Popen(args,stdin=sp.DEVNULL,stdout=sp.PIPE,stderr=sp.DEVNULL,
                  cwd="/",start_new_session=True,
                  env=env) as proc:
        end=time.monotonic()+timeout
        try:
            while True:
                try:
                    out=proc.communicate(timeout=.5)[0]
                    break
                except sp.TimeoutExpired:
                    if time.monotonic()>end:
                        raise ValueError("local test service timed out")
                    pulse()
        finally:
            if proc.poll() is None:
                proc.kill()
    if proc.returncode==0:
        return out.decode().strip()
    if not optional:
        raise ValueError("local test service unavailable; check Rancher and cached PostgreSQL image")
    return None


@contextmanager
def postgres(pulse):
    # Same mutex as Poppy's local test harness. Never use a caller's Docker context.
    lock=Path(sp.check_output(["/usr/bin/getconf","DARWIN_USER_TEMP_DIR"],text=True).strip())/"poppy-test-rancher.lock"
    socket="unix://"+str(Path.home()/".rd/docker.sock")
    docker=[TOOLS/"docker","--host",socket]
    rancher=TOOLS/"rdctl"
    owned=False
    name="umbra-test-"+secrets.token_hex(16)
    launched=False
    try:
        lock.mkdir(mode=0o700)
    except FileExistsError:
        raise ValueError("Rancher test lock busy; retry later") from None
    try:
        if run([*docker,"info","--format","{{.Name}}"],pulse,optional=True) is None:
            if (run([rancher,"list-settings"],pulse,optional=True) is None and
                    run(["/usr/bin/pgrep","-x","Rancher Desktop"],pulse,optional=True) is None):
                run([rancher,"start"],pulse,timeout=45)
                owned=True
            for _ in range(90):
                pulse()
                if run([*docker,"info","--format","{{.Name}}"],pulse,optional=True):
                    break
                time.sleep(1)
            else:
                raise ValueError("Rancher readiness timeout")
        pulse()
        password=secrets.token_hex(24)
        launched=True
        run([*docker,"run","--pull=never","--name",name,"--rm","-d","-p","127.0.0.1::5432",
             "--tmpfs","/var/lib/postgresql/data:rw,size=512m","-e","POSTGRES_PASSWORD",
             "--health-cmd=pg_isready -h 127.0.0.1 -U postgres","--health-interval=1s",
             "--health-timeout=2s","--health-retries=30",IMAGE],pulse,timeout=25,password=password)
        for _ in range(35):
            pulse()
            if run([*docker,"inspect","--format","{{.State.Health.Status}}",name],pulse)=="healthy":
                break
            time.sleep(1)
        else:
            raise ValueError("PostgreSQL readiness timeout")
        address=run([*docker,"port",name,"5432/tcp"],pulse)
        if not re.fullmatch(r"127\.0\.0\.1:[0-9]{1,5}",address):
            raise ValueError("expected a loopback port")
        yield f"postgres://postgres:{password}@{address}/postgres?sslmode=disable"
    finally:
        try:
            def cleanup():
                pulse(True)
            if launched:
                removed=run([*docker,"rm","-f",name],cleanup,timeout=20,optional=True)
                if removed is None and run([*docker,"ps","-aq","--filter","name="+name],cleanup)!="":
                    raise ValueError("test database cleanup incomplete")
            if owned and run([*docker,"ps","-q"],cleanup,optional=True)=="":
                run([rancher,"shutdown"],cleanup,timeout=60)
        finally:
            lock.rmdir()
