"""Private, disposable prediction state. No dependency on the coordination database."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
import stat

AGENTS = ("codex", "antigravity", "claude", "hermes")
MIB = 1 << 20
CAP = 128 * MIB
# A rollback journal can hold every original page plus headers. Keep a generous
# reserve and prohibit cache spills, extra WALs and on-disk temporary tables.
PAGES = 48 * MIB // 4096
DAY = 86400
TABLES = {"streams": (512, 3600), "episodes": (16000, 7*DAY), "patterns": (16000, 90*DAY)}
SCHEMA = ";".join(json.loads((Path(__file__).resolve().parents[2]/"resources/schema.json").read_text())["predict"]) + ";"


def usage(folder):
    total = 0
    for path in folder.iterdir():
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue  # Another short transaction just removed its journal.
        if (path.name not in ("state.sqlite", "state.sqlite-journal") or
                not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or
                info.st_mode & 0o077 or info.st_nlink != 1):
            raise ValueError("unexpected prediction storage")
        total += max(info.st_size, info.st_blocks * 512)
    return total


@contextmanager
def store(home):
    folder = Path(home)/"predict"
    folder.mkdir(mode=0o700,exist_ok=True)
    info = folder.lstat()
    if (not stat.S_ISDIR(info.st_mode) or info.st_mode & 0o077 or
            info.st_uid != os.getuid() or usage(folder) > CAP):
        raise ValueError("unsafe prediction store")
    path = folder/"state.sqlite"
    if not path.exists():
        os.close(os.open(path,os.O_CREAT|os.O_WRONLY|os.O_NOFOLLOW|os.O_EXCL,0o600))
    db = sqlite3.connect(path, timeout=.020, isolation_level=None)
    db.row_factory = sqlite3.Row
    try:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA cache_spill=OFF")
        db.execute("PRAGMA secure_delete=ON")
        if (db.execute("PRAGMA journal_mode").fetchone()[0] != "delete" or
                db.execute("PRAGMA page_size").fetchone()[0] != 4096 or
                db.execute(f"PRAGMA max_page_count={PAGES}").fetchone()[0] != PAGES):
            raise ValueError("unbounded prediction database")
        db.execute("BEGIN IMMEDIATE")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if not version:
            for stmt in SCHEMA.split(";"):
                if stmt.strip():
                    db.execute(stmt)
        elif version != 1:
            raise ValueError("unknown prediction schema")
        yield db
        db.commit()
    finally:
        db.close()


def trim(db, now):
    # Bound work after long idle periods. Expired rows are excluded at read time.
    for name,(limit,ttl) in TABLES.items():
        db.execute(f"""DELETE FROM {name} WHERE rowid IN
            (SELECT rowid FROM {name} WHERE seen<? ORDER BY seen LIMIT 64)""",(now-ttl,))
        db.execute(f"""DELETE FROM {name} WHERE rowid IN
            (SELECT rowid FROM {name} WHERE seen>? LIMIT 64)""",(now+1,))
        count = db.execute(f"SELECT count(*) FROM {name}").fetchone()[0]
        if count > limit:
            db.execute(f"""DELETE FROM {name} WHERE rowid IN
                (SELECT rowid FROM {name} ORDER BY seen,rowid LIMIT ?)""",(count-limit+16,))


def delivery(db, project, host, now, accepted, rejected):
    """Bounded hourly counters. Never retain identifiers for rejected requests."""
    hour = now // 3600
    db.execute("""CREATE TABLE IF NOT EXISTS delivery(
        project BLOB, host TEXT, hour INTEGER, accepted INTEGER, rejected INTEGER,
        PRIMARY KEY(project,host,hour))""")
    db.execute("""INSERT INTO delivery VALUES(?,?,?,?,?) ON CONFLICT(project,host,hour)
        DO UPDATE SET accepted=accepted+excluded.accepted, rejected=rejected+excluded.rejected""",
        (project,host,hour,accepted,rejected))
    db.execute("DELETE FROM delivery WHERE hour<=? OR hour>?",(hour-168,hour))
    if db.execute("SELECT count(*) FROM delivery").fetchone()[0] > 2048:
        db.execute("DELETE FROM delivery WHERE rowid IN (SELECT rowid FROM delivery ORDER BY hour,rowid LIMIT 64)")


def deliveries(db, project, now):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='delivery'").fetchone():
        return {}
    return {host:dict(received=ok+skip,accepted=ok,rejected=skip)
            for host,ok,skip in db.execute("""SELECT host,sum(accepted),sum(rejected) FROM delivery
                WHERE project=? AND hour BETWEEN ? AND ? GROUP BY host""",(project,now//3600-167,now//3600))}


def invalidate_links(db):
    # An outside-Git turn has no project yet. Fence only unbound delayed inputs.
    import time
    db.execute("CREATE TABLE IF NOT EXISTS link_boundary(id INTEGER PRIMARY KEY, at INTEGER)")
    db.execute("INSERT OR REPLACE INTO link_boundary VALUES(1,?)",(time.time_ns()//1_000_000,))


def valid_link(db, at):
    if type(at) is not int:
        return False
    if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='link_boundary'").fetchone():
        return True
    return at > db.execute("SELECT at FROM link_boundary WHERE id=1").fetchone()[0]


def forget(db, project):
    invalidate_links(db)
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='delivery'").fetchone():
        db.execute("DELETE FROM delivery WHERE project=?", (project,))
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='research'").fetchone():
        db.execute("DELETE FROM research WHERE project=?", (project,))
    for table in TABLES:
        db.execute(f"DELETE FROM {table} WHERE project=?",(project,))
