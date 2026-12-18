"""Shared local OSV decisions. No repository contents, URLs or approval tokens in cache."""
import fcntl
import hashlib
import http.client
import json
import os
from pathlib import Path
import pwd
import re
import stat
import tempfile
import time

HOME = Path(pwd.getpwuid(os.getuid()).pw_dir)
CACHE = HOME / ".local/share/umbra/advisories"
TTL = 86400
ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]{1,95}")
CVE = re.compile(r"CVE-\d{4}-\d{4,}")
SHA = re.compile(r"[a-f0-9]{64}")


def fetch(host, path, limit=524288, query=None):
    conn = http.client.HTTPSConnection(host, timeout=7)
    try:
        conn.request("POST" if query else "GET", path, json.dumps(query) if query else None,
                     {"Content-Type": "application/json"} if query else {})
        with conn.getresponse() as response:
            if response.status != 200:
                raise ValueError("Advisory service unavailable")
            data = response.read(limit + 1)
            if not 0 < len(data) <= limit:
                raise ValueError("Incomplete advisory response")
            return data
    finally:
        conn.close()


def identity(eco, name, version):
    if eco == "PyPI":
        name = re.sub(r"[-_.]+", "-", name).lower()
    if eco == "Go":
        version = version.removeprefix("v")
    return eco, name, version


def key(package):
    return hashlib.sha256(json.dumps(package).encode()).hexdigest()


def read(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as f:
        st = os.fstat(fd)
        if (not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_uid != os.getuid()
                or st.st_mode & 0o077 or st.st_size > 524288):
            raise ValueError("Unsafe advisory file")
        return json.loads(f.read(524289))


def write(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        tmp = Path(f.name)
        try:
            f.write(json.dumps(data).encode())
            f.flush()
            os.replace(tmp, path)
        finally:
            tmp.unlink(missing_ok=True)


def fresh(row, now):
    return isinstance(row, dict) and type(row.get("time")) is int and 0 <= now-row["time"] < TTL


def kev(folder, cves, now, request):
    if not cves:
        return []
    try:
        path = folder / "kev.json"
        row = read(path)
        if not fresh(row, now):
            data = json.loads(request("www.cisa.gov", "/sites/default/files/feeds/known_exploited_vulnerabilities.json",
                                      limit=8*1024*1024))
            ids = [v["cveID"] for v in data["vulnerabilities"]]
            if not ids or len(ids) != data["count"] or not all(CVE.fullmatch(i) for i in ids):
                return None
            row = dict(time=now, ids=ids)
            write(path, row)
        return sorted(cves.intersection(row["ids"]))
    except (ValueError, OSError, TypeError, KeyError, http.client.HTTPException):
        return None  # Missing enrichment never clears the underlying OSV finding.


def ensure_private(folder):
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    st = folder.stat()
    if folder.resolve() != folder or st.st_uid != os.getuid() or st.st_mode & 0o077:
        raise ValueError("Unsafe advisory directory")


def save_inventory(entries, started, folder=CACHE):
    """One bounded, version-only snapshot of the reviewed qwen audit."""
    ensure_private(folder)
    pins={key(identity(*package)):sorted(ids) for package,ids in entries.items()}
    row=dict(time=started,pins=pins)
    if len(json.dumps(row))>524288:
        raise ValueError("Oversized advisory snapshot")
    write(folder/"inventory.json",row)


def inventory(folder=CACHE):
    ensure_private(folder)
    row=read(folder/"inventory.json")
    if not fresh(row,int(time.time())):
        return {}
    pins=row["pins"]
    if not isinstance(pins,dict) or not all(isinstance(ids,list) and
            all(isinstance(i,str) and ID.fullmatch(i) for i in ids) for ids in pins.values()):
        raise ValueError("Invalid inventory")
    return pins


def lookup(package, digest="", *, online=False, force=False, folder=CACHE, request=fetch, snapshot=None):
    """Use a fresh exact pin for execution. Version-only CLI reads confer no execution rights."""
    eco, name, version = package
    if eco not in ("PyPI","Go","npm") or (digest and not SHA.fullmatch(digest)):
        raise ValueError("Bad identity")
    ensure_private(folder)
    path = folder / (key(package)+".json")
    with os.fdopen(os.open(folder/".lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600),"r+") as lock:
        if not stat.S_ISREG(os.fstat(lock.fileno()).st_mode):
            raise ValueError("Invalid lock")
        fcntl.flock(lock,fcntl.LOCK_EX)
        now = int(time.time())
        row = read(path)
        if row is not None and (not isinstance(row,dict) or row.get("key")!=path.stem
                or not isinstance(row.get("ids"),list)
                or not all(isinstance(i,str) and ID.fullmatch(i) for i in row["ids"])
                or (row.get("kev") is not None and (not isinstance(row["kev"],list)
                    or not all(isinstance(i,str) and CVE.fullmatch(i) for i in row["kev"])))):
            row=None
        pins=inventory(folder) if snapshot is None else snapshot
        findings=pins.get(path.stem)
        if findings and not force:
            return {"ids":findings}
        if (not force and fresh(row,now) and (row["ids"] or not digest or row.get("sha256")==digest)):
            return row
        if not online:
            return {"ids":None if digest else findings}
        if row and not row["ids"]:
            # A failed refresh must never leave an earlier clean result usable.
            path.unlink()
        query = dict(package=dict(name=name,ecosystem=eco),version=version)
        data = json.loads(request("api.osv.dev","/v1/query",query=query))
        if data != {} and (not isinstance(data,dict) or set(data)!={"vulns"} or
                           not isinstance(data["vulns"],list) or not data["vulns"]):
            raise ValueError("Incomplete OSV response")
        ids, cves = set(), set()
        for item in data.get("vulns",[]):
            if not isinstance(item,dict) or not isinstance(item.get("id"),str) or not ID.fullmatch(item["id"]):
                raise ValueError("Invalid OSV record")
            ids.add(item["id"])
            if not isinstance(item.get("aliases",[]),list):
                raise ValueError("Invalid OSV aliases")
            for alias in [item["id"],*item.get("aliases",[])]:
                if isinstance(alias,str) and CVE.fullmatch(alias):
                    cves.add(alias)
        row = dict(key=path.stem,time=now,sha256=digest,ids=sorted(ids),kev=None)
        # Publish a block before attempting optional enrichment.
        write(path,row)
        if cves:
            row["kev"]=kev(folder,cves,now,request)
            write(path,row)
        return {"ids":findings} if findings and not ids else row


def describe(row):
    ids=row["ids"]
    if ids is None:
        return "Unknown or stale. Refresh before use."
    if not ids:
        return "No known OSV matches"
    label="Malicious package report" if any(i.startswith("MAL-") for i in ids) else "OSV advisory"
    if row.get("kev"):
        label+=" (CISA known exploited: "+", ".join(row["kev"][:4])+")"
    return label+" — "+", ".join(ids[:6])
