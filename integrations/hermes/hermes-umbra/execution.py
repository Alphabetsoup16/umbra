"""Single-job Apple Container runner. Never interpret user input on the host."""
from contextlib import contextmanager
import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import selectors
import stat
import subprocess as sp
import time

TOOL_PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
CLI = next((str(p) for folder in TOOL_PATH.split(":")
            if (p := Path(folder)/"container").is_file() and os.access(p,os.X_OK)), None)
VERSION = "1.8.0"
IMAGES = {
    "rust": "rust@sha256:a0112df77ceac6c8b3d3d9717aa1cd7da88ff8c6ca26a2eec979fe208bf10cfa",
    "python": "python@sha256:21517f4067e3d60818c18f0ec34c45a0d174fad00157df8e749235fbf34e45b6",
    "node": "node@sha256:a85c917db887075c282eb60f0877fc22fe5e125ba27b6b35e8a711992fa0b483",
    "go": "golang@sha256:65d3a95d796975da5652187b1a07f045db323be4f36a9549d40b7a6ae36f51dc",
}
# Apple Container wraps a single manifest in a local OCI index. Check both identifiers.
INDEX = {
    "rust": "sha256:593329ee162db7dc957184f39ffb8d298918fe998a3fa38090776f000cc3905d",
    "python":"sha256:e7f59b6fa32353970efa576c3dca2509497ac804b24babb9c59204a7e811fe33",
    "node":"sha256:59b787cb74dbed78376be612780d4a6bb4f4f7a6f90780f5cf64ca834d0663f1",
    "go":"sha256:fe5c5b2bf00e0eb3392350549bfc12a74540f94dc59350ff2088818c3d99d881",
}
# Only these literal scripts reach the guest shell. Source arrives over stdin.
GUEST = {
    "rust": "rustc --edition=2024 --crate-name probe -o /tmp/probe - && exec /tmp/probe",
    "python": "exec python3 -I -B -",
    "node": "exec node --no-warnings -",
    "go": "cat > main.go && exec go run main.go",
}
ENV = {"HOME":pwd.getpwuid(os.getuid()).pw_dir, "PATH":TOOL_PATH,
       "LANG":"en_US.UTF-8"}
LIMIT = 12288


def ctl(*args, timeout=12, check=True):
    if not CLI:
        raise ValueError("Apple Container unavailable in trusted tool directories.")
    return sp.run([CLI,*args],cwd="/",env=ENV,stdin=sp.DEVNULL,capture_output=True,
                  text=True,timeout=timeout,check=check)


def compatible_cli():
    return ctl("--version",timeout=5).stdout.startswith(f"container CLI version {VERSION} ")


def status():
    reply = ctl("system","status","--format","json",check=False)
    data = json.loads(reply.stdout)
    if data["status"] not in ("running","unregistered","stopped"):
        raise ValueError("Container state unknown. Check container system status.")
    return data


@contextmanager
def exclusive(root):
    # A nonblocking advisory lock on an existing private host directory, never guest data.
    if root.resolve(strict=True)!=root:
        raise ValueError("Redirected runtime state directory.")
    fd = os.open(root,os.O_DIRECTORY|os.O_NOFOLLOW|os.O_RDONLY)
    try:
        st=os.fstat(fd)
        if st.st_uid!=os.getuid() or st.st_mode & 0o022:
            raise ValueError("Unsafe runtime state directory.")
        fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


# A change here is a policy change. Only operator provisioning touches a registry.
# ecosystem, package, version, archive SHA-256, immutable-by-hash URL, import hint
PACKAGES = {
    "python": (
        "PyPI", "packaging", "26.4",
        "81383611a09c1bc0b08b76e0fd5829d7c6824c65b27a6aee339da133f4233ea2",
        "https://files.pythonhosted.org/packages/ba/7b/5504f91c9c2733f693d7759e50ede5d27119d4da7e5836c46d3b5ff81d56/packaging-26.4-py3-none-any.whl",
        r"\b(?:from|import)\s+packaging\b"),
    "node": (
        "npm", "decimal.js", "10.6.0",
        "433210122e8149972f64054c54b0ce0872e5f15a3c5835aab57ff1a8e6d071b1",
        "https://registry.npmjs.org/decimal.js/-/decimal.js-10.6.0.tgz",
        r"""\b(?:(?:require|import)\s*\(\s*|(?:from|import)\s*)['"]decimal\.js['"]"""),
    "go": (
        "Go", "github.com/google/uuid", "1.6.0",
        "d0f02f377217f42702e259684e06441edbf5140dddcc34ba9bea56038b38a6ed",
        "https://proxy.golang.org/github.com/google/uuid/@v/v1.6.0.zip",
        r'["\x60]github\.com/google/uuid["\x60]'),
}
MAX_ARCHIVE = 256 * 1024


class PackageError(ValueError):
    pass


def verified(data, digest):
    if len(data)>MAX_ARCHIVE or hashlib.sha256(data).hexdigest()!=digest:
        raise PackageError("Unverified sandbox package.")
    return data


def cached(root, digest):
    # Open once and use precisely the bytes checked here, never a host mount.
    path=root/("pkg-"+digest)
    with os.fdopen(os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as file:
        st=os.fstat(file.fileno())
        if (not stat.S_ISREG(st.st_mode) or st.st_uid!=os.getuid() or
                st.st_nlink!=1 or st.st_mode & 0o077):
            raise PackageError("Unsafe sandbox package.")
        return verified(file.read(MAX_ARCHIVE+1),digest)


def restore_packages(root):
    """Under the runner lock. No redirects, proxies, tokens or package managers."""
    import http.client
    import tempfile
    from urllib.parse import urlsplit
    for _,name,version,digest,url,_ in PACKAGES.values():
        try:
            cached(root,digest)
        except FileNotFoundError:
            target=urlsplit(url)
            if target.scheme!="https" or target.netloc not in (
                    "files.pythonhosted.org","registry.npmjs.org","proxy.golang.org"):
                raise PackageError("Unapproved registry.")
            con=http.client.HTTPSConnection(target.netloc,timeout=12)
            try:
                con.request("GET",target.path)
                with con.getresponse() as response:
                    if response.status!=200:
                        raise PackageError("Registry did not serve the pinned archive.")
                    data=verified(response.read(MAX_ARCHIVE+1),digest)
            finally:
                con.close()
            with tempfile.NamedTemporaryFile(dir=root,delete=False) as tmp:
                path=Path(tmp.name)
                try:
                    tmp.write(data)
                    tmp.flush()
                    os.link(path,root/("pkg-"+digest))
                finally:
                    path.unlink(missing_ok=True)
            cached(root,digest)
        print("Verified",name,version)


def prepare(root,language,code):
    _,name,version,digest,_,pattern=PACKAGES[language]
    source=code.encode()
    if not re.search(pattern,code):
        return source,[]
    try:
        data=cached(root,digest)
    except OSError as exc:
        raise PackageError("Reviewed sandbox package unavailable.") from exc
    return base64.b64encode(data)+b"\n"+source,[dict(name=name,version=version,sha256=digest)]


def package_setup(language,entry):
    # No custom scripts. Even approved metadata must fit a narrow shell-safe grammar.
    name,version,digest=entry["name"],entry["version"],entry["sha256"]
    if (not re.fullmatch(r"[0-9a-f]{64}",digest) or
            not re.fullmatch(r"[0-9]{1,6}(?:\.[0-9]{1,6}){1,3}",version)):
        raise PackageError("Invalid package pin.")
    if language=="go":
        if not re.fullmatch(r"github\.com/[a-z0-9][a-z0-9_-]{0,49}/[a-z0-9][a-z0-9_-]{0,49}",name):
            raise PackageError("Unsupported module path.")
        return f"unzip -q bundle -d src && mv src/{name}@v{version} src/{name} && export GOPATH=/tmp"
    if not re.fullmatch(r"[a-z][a-z0-9_-]{0,60}(?:\.[a-z0-9_-]+)?",name) or len(name)>64:
        raise PackageError("Unsupported package name.")
    if language=="python":
        return "unzip -q bundle -d lib && export PYTHONPATH=/tmp/lib"
    return f"mkdir -p node_modules && tar -xzf bundle -C node_modules && mv node_modules/package node_modules/{name}"


def approvals(folder):
    def check(ok):
        if not ok:
            raise PackageError("Invalid package approval.")
    out={}
    for file in folder.glob("allow-*.json"):
        with os.fdopen(os.open(file,os.O_NOFOLLOW|os.O_RDONLY|os.O_NONBLOCK),"rb") as f:
            st=os.fstat(f.fileno())
            check(stat.S_ISREG(st.st_mode) and st.st_nlink==1 and st.st_uid==os.getuid()
                    and not st.st_mode & 0o077 and st.st_size<=512)
            raw=f.read(513)
        check(file.name=="allow-"+hashlib.sha256(raw).hexdigest()+".json")
        lang,pin=json.loads(raw)
        check(lang in PACKAGES and set(pin)=={"name","version","sha256"})
        package_setup(lang,pin)
        key=lang,pin["name"]
        check(key not in out)
        out[key]=pin
    return out


def command(name, language, *, packages=()):
    script=GUEST[language]
    if packages and language=="python":
        script="exec python3 -B -P -S -"
    for entry in reversed(packages):
        setup=package_setup(language,entry)
        digest=entry["sha256"]
        script=('IFS= read -r blob && printf "%s" "$blob" | base64 -d > bundle && '
                f'echo "{digest}  bundle" | sha256sum -c -s - && '
                +setup+' && rm bundle && unset blob && '+script)
    image="docker.io/library/"+IMAGES[language]
    return [CLI,"run","-i","--rm","--progress","none","--name",name,
        "--network","none","--no-dns","--read-only","--cap-drop","ALL",
        "--user","65534:65534","--platform","linux/arm64",
        "--cpus","2","--memory","2G" if language in ("go","rust") else "1G",
        "--tmpfs","/tmp:size=512m,mode=1777","--workdir","/tmp",
        "--ulimit","nproc=128","--ulimit","nofile=256","--ulimit","core=0",
        "--env","HOME=/tmp","--env","GOTOOLCHAIN=local","--env","GOPROXY=off",
        "--env","GOSUMDB=off","--env","CGO_ENABLED=0","--env","GO111MODULE=off",
        "--entrypoint","/bin/sh",image,"-c",
        'umask 077; exec timeout -s KILL 60 /bin/sh -c "$1"', "umbra",script]


def stream(args, source, seconds):
    # Drain both directions with a wall clock and a byte ceiling even without newlines.
    deadline=time.monotonic()+seconds
    output=bytearray()
    with sp.Popen(args,cwd="/",env=ENV,stdin=sp.PIPE,stdout=sp.PIPE,stderr=sp.STDOUT,
                  bufsize=0) as child, selectors.DefaultSelector() as sel:
        try:
            for pipe in (child.stdin,child.stdout):
                os.set_blocking(pipe.fileno(),False)
            sel.register(child.stdout,selectors.EVENT_READ)
            sel.register(child.stdin,selectors.EVENT_WRITE)
            while sel.get_map():
                ready=sel.select(max(0,deadline-time.monotonic()))
                if not ready or time.monotonic()>=deadline:
                    return "timeout",None,bytes(output)
                for key,_ in ready:
                    if key.fileobj is child.stdin:
                        try:
                            source=source[os.write(key.fd,source[:4096]):]
                        except BrokenPipeError:
                            source=b""
                        if not source:
                            sel.unregister(child.stdin)
                            child.stdin.close()
                    else:
                        chunk=os.read(key.fd,4096)
                        if not chunk:
                            sel.unregister(child.stdout)
                        output.extend(chunk)
                        if len(output)>LIMIT:
                            return "output_limit",None,bytes(output[:LIMIT])
            try:
                code=child.wait(timeout=max(0,deadline-time.monotonic()))
            except sp.TimeoutExpired:
                return "timeout",None,bytes(output)
            return ("completed" if code==0 else "failed"),code,bytes(output)
        finally:
            if child.poll() is None:
                child.kill()


class PressureError(RuntimeError):
    pass


def run(root, language, code, *, seconds=75, approved=None, stdlib_only=False):
    if not isinstance(language,str) or language not in IMAGES:
        raise ValueError("Choose python, node, go or rust.")
    if not isinstance(code,str) or not code.strip() or "\x00" in code or len(code.encode())>32768:
        raise ValueError("Use a nonempty UTF-8 program up to 32 KiB.")
    src=code.encode()
    name="umbra-"+secrets.token_hex(12)
    start=time.monotonic()
    with exclusive(root):
        if stdlib_only or language=="rust":
            if approved is not None:
                raise PackageError("Standard library only.")
            payload,packages=src,[]
        else:
            payload,packages=prepare(root,language,code)
        if approved is not None:
            entry=dict(approved)
            package_setup(language,entry)
            if set(entry)!={"name","version","sha256"} or entry["name"]==PACKAGES[language][1]:
                raise PackageError("Invalid additional package.")
            if approvals(root).get((language,entry["name"]))!=entry:
                raise PackageError("Missing exact package approval.")
            data=cached(root,entry["sha256"])
            payload=base64.b64encode(data)+b"\n"+payload
            packages.insert(0,entry)
        if not compatible_cli():
            raise ValueError("Apple Container version changed. Review before running.")
        pressure=sp.check_output(["/usr/sbin/sysctl","-n","kern.memorystatus_vm_pressure_level"],
                                env=ENV,cwd="/",timeout=3,text=True).strip()
        if pressure!="1":
            raise PressureError("Resource pressure")
        initial=status()
        own=initial["status"]=="unregistered"
        if initial["status"]=="stopped":
            raise ValueError("Existing Apple Container service is stopped. Check service ownership.")
        launched=False
        try:
            if own:
                ctl("system","start","--disable-kernel-install",timeout=35)
            state=status()
            if state["status"]!="running" or state["server"]["version"]!=VERSION:
                raise ValueError("Apple Container server not ready or incompatible.")
            image="docker.io/library/"+IMAGES[language]
            inspect=ctl("image","inspect",image,check=False)
            if inspect.returncode or json.loads(inspect.stdout)[0]["configuration"]["descriptor"]["digest"]!=INDEX[language]:
                raise ValueError("Reviewed image is missing. No automatic downloads or native fallback.")
            launched=True
            result,exit_code,out=stream(command(name,language,packages=packages),payload,seconds)
        finally:
            if launched:
                ctl("delete","--force",name,check=False)
            after=status()
            if after["status"]=="running":
                if own and after["resources"]["containersTotal"]==0:
                    ctl("system","stop",timeout=30)
                elif launched and ctl("inspect",name,check=False).returncode==0:
                    raise ValueError("Job cleanup incomplete. Inspect Apple Container.")
    return dict(status=result,exit_code=exit_code,language=language,image=image,
                source_sha256=hashlib.sha256(src).hexdigest(),elapsed_ms=round((time.monotonic()-start)*1000),
                untrusted_output=re.sub(r"[\x00-\x08\x0b-\x1f\x7f]","",out.decode(errors="replace")),
                network="none",host_mounts=False,packages=packages)


def restore_images(root):
    """Operator-only provisioning. Execution itself never pulls a missing image."""
    with exclusive(root):
        restore_packages(root)
        own=status()["status"]=="unregistered"
        try:
            if own:
                ctl("system","start","--enable-kernel-install",timeout=150)
            for key,ref in IMAGES.items():
                image="docker.io/library/"+ref
                result=ctl("image","inspect",image,check=False)
                if result.returncode:
                    ctl("image","pull","--platform","linux/arm64","--progress","none",image,timeout=240)
                    result=ctl("image","inspect",image)
                if json.loads(result.stdout)[0]["configuration"]["descriptor"]["digest"]!=INDEX[key]:
                    raise ValueError("Image index mismatch. Review release and image pins.")
                print("Verified",key,ref)
        finally:
            if own and status().get("resources",{}).get("containersTotal")==0:
                ctl("system","stop",timeout=30)
