"""Local document snapshots and bounded passage retrieval. No network or path inputs."""
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import tempfile
import time
import zlib
from contextlib import closing, contextmanager

ROOT = Path.home()/".hermes/cache/documents"
MAX_BYTES = 500_000_000
LIFETIME = 7 * 86400
MAX_ITEM = 32 * 1024 * 1024
HEADING = re.compile(r"(?m)^(?:#{1,5}\s+|(?:[1-9]\d?(?:\.\d+)*\.?|[A-Z])\s+(?=[A-Z])|(?=Abstract$|References$|Limitations$|Conclusion$))([^\n]{3,98})$")
CAPTION = re.compile(r"(?im)^(?:figure|table|fig\.)\s+\d+[.:][^\n]{0,105}")
TABLE = re.compile(r"(?m)^(?:\|[^\n]*\|[ \t]*(?:\n|$)){2,}")
FILES = re.compile(r"[a-f0-9]{64}\.(?:gz|png)")


def key(*parts):
    return hashlib.sha256(json.dumps(parts).encode()).hexdigest()


@contextmanager
def locked():
    ROOT.mkdir(mode=0o700, parents=True, exist_ok=True)
    st = ROOT.stat()
    if ROOT.resolve() != ROOT or st.st_uid != os.getuid() or st.st_mode & 0o077:
        raise ValueError("Unsafe cache")
    fd = os.open(ROOT/".lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    with os.fdopen(fd, "r+") as lock:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("Unsafe cache lock")
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def prune(extra=0, replacing=None):
    now = time.time()
    total = extra
    items = []
    for p in ROOT.iterdir():
        if p.name.startswith(".pending-") and stat.S_ISREG(p.lstat().st_mode):
            p.unlink()
            continue
        if not FILES.fullmatch(p.name):
            continue
        st = p.lstat()
        ttl = 600 if p.suffix == ".png" else LIFETIME
        if not stat.S_ISREG(st.st_mode):
            continue
        if not 0 <= now - st.st_mtime < ttl or st.st_nlink != 1 or st.st_mode & 0o077:
            p.unlink()
            continue
        if p == replacing:
            continue
        total += st.st_size
        items.append((st.st_mtime, p, st.st_size))
    for _, path, size in sorted(items):
        if total <= MAX_BYTES:
            break
        path.unlink()
        total -= size


def save(identity, data, image=False):
    if not re.fullmatch(r"[a-f0-9]{64}", identity) or len(data) > MAX_ITEM:
        raise ValueError("Snapshot limit")
    payload = data if image else gzip.compress(data, compresslevel=2)
    if len(payload) > MAX_BYTES:
        raise ValueError("Cache limit")
    with locked():
        path = ROOT/(identity + (".png" if image else ".gz"))
        prune(len(payload), replacing=path)
        with tempfile.NamedTemporaryFile(dir=ROOT, prefix=".pending-", delete=False) as f:
            tmp = Path(f.name)
            try:
                f.write(payload)
                f.flush()
                os.replace(tmp, path)
            finally:
                tmp.unlink(missing_ok=True)


def load(identity):
    if not re.fullmatch(r"[a-f0-9]{64}", identity):
        raise ValueError("Bad snapshot")
    with locked():
        prune()
        path = ROOT/(identity+".gz")
        try:
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
                st = os.fstat(f.fileno())
                if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_ITEM+65536:
                    return None
                with gzip.GzipFile(fileobj=f) as stream:
                    data = stream.read(MAX_ITEM+1)
                return data if len(data) <= MAX_ITEM else None
        except (FileNotFoundError, gzip.BadGzipFile, EOFError, zlib.error):
            return None


def parts(text, limit=2400):
    """Preserve the entire text, including tables that need multiple windows."""
    start = 0
    while start < len(text):
        end = start + limit
        if end < len(text):
            end = text.rfind("\n", start+limit//2, end)+1 or end
        yield text[start:end]
        start = end


def blocks(pages):
    for num, text in enumerate(pages, 1):
        start = 0
        for table in TABLE.finditer(text):
            yield from ((num, "text", s) for s in parts(text[start:table.start()]) if s.strip())
            yield from ((num, "table", s) for s in parts(table[0], 4800))
            start = table.end()
        yield from ((num, "text", s) for s in parts(text[start:]) if s.strip())


def search(rows, query, limit=4):
    words = list(dict.fromkeys(re.findall(r"\w{2,48}", query.lower())))[:16]
    if not words:
        return []
    with closing(sqlite3.connect(":memory:")) as db:
        db.execute("CREATE VIRTUAL TABLE passages USING fts5(body, tokenize='porter unicode61')")
        db.executemany("INSERT INTO passages VALUES (?)", ((r[2],) for r in rows))
        terms = " OR ".join('"'+word+'"' for word in words)
        return [r[0]-1 for r in db.execute(
            "SELECT rowid FROM passages WHERE passages MATCH ? ORDER BY rank,rowid LIMIT ?",(terms,limit))]


def outline(rows):
    index = []
    for i, (page, kind, body) in enumerate(rows, 1):
        labels = [m[0].strip() for m in HEADING.finditer(body)][:3]
        labels += [m[0].strip() for m in CAPTION.finditer(body)][:2]
        if kind == "table":
            labels.insert(0, "Table "+body.splitlines()[0][:90])
        if labels:
            index.append([i, page, " / ".join(labels)[:145]])
    return index


def select(pages, mode, query="", page=None, end=None, block=None):
    """Return zero-based passage ids. Outline entries alone never count as reads."""
    rows = list(blocks(pages))
    info = outline(rows)
    if block is not None:
        indices = [block-1] if 1 <= block <= len(rows) else []
    elif mode == "search":
        indices = search(rows, query)
        # FTS loses single digits and abbreviations. Prefer explicit numbered
        # mentions, then show nearby rows for inspection without assigning them.
        hit = re.search(r"(?i)\b(tab(?:le)?|fig(?:ure)?)\.?\s+(\d{1,4})\b",query)
        if hit:
            label = r"tab(?:le)?" if hit[1].lower().startswith("t") else r"fig(?:ure)?"
            anchor = re.compile(r"(?i)\b"+label+r"\.?\s+"+hit[2]+r"\b")
            exact = [i for i,r in enumerate(rows) if anchor.search(r[2])][:2]
            focus = []
            for i in exact:
                focus.append(i)
                focus.extend(j for j in (i-1,i+1) if 0<=j<len(rows) and rows[j][1]=="table")
            indices = list(dict.fromkeys(focus+indices))[:4]
    elif mode == "table":
        matches = [i for i, r in enumerate(rows) if r[1] == "table"]
        if query:
            matches = [matches[i] for i in search([rows[j] for j in matches], query)]
        indices = matches[:3]
    elif page:
        indices = [i for i, r in enumerate(rows) if page <= r[0] <= (end or page)]
    else:
        # Survey the opening, methods, quantitative results and limitations.
        indices = [0] if rows else []
        for pattern in (r"method|approach|design", r"results?|evaluation|ablation", r"limitati|conclus|discussion"):
            match = next((n-1 for n, _, title in info if re.search(pattern, title, re.I)), None)
            if match is not None:
                indices.append(match)
        indices += [i for i, r in enumerate(rows) if r[1] == "table"][:1]
    return rows, info, list(dict.fromkeys(indices))


def preview_name(scope, token):
    return key("preview", scope, token)


def take_preview(scope, token):
    """Only the local ACP client that launched the reader can consume a preview."""
    if not scope or not re.fullmatch("[a-f0-9]{32}", token):
        return
    path = ROOT/(preview_name(scope,token)+".png")
    with locked():
        prune()
        if not path.exists() or path.is_symlink() or not path.is_file():
            return
        with os.fdopen(os.open(path,os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK),"rb") as f:
            image = f.read(4000001)
        path.unlink()
        if len(image)<=4000000 and image.startswith(b"\x89PNG\r\n\x1a\n"):
            return image
