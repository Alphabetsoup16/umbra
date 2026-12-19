"""Bounded, local Umbra notes. No transcript, model draft or external answer is stored."""
import fcntl
import hashlib
import json
import logging
import os
from pathlib import Path
import re
import stat
import tempfile
import time
PRIVATE = re.compile(
    r"(?i)(?:AIza[\w-]{30,}|/(?:Users|home)/|file://|-----BEGIN [A-Z ]*PRIVATE KEY-----|"
    r"\b(?:sk-(?:proj-)?[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|"
    r"github_pat_[A-Za-z0-9_]{20,}|AKIA[A-Z0-9]{16}|Bearer[ \t]+[A-Za-z0-9_.=-]{16,}))"
)

log = logging.getLogger(__name__)
TTL = 90 * 86400
PERSONAL = "hermes-personal"
SENSITIVE = re.compile(r"(?i)https?://|~/|[\\/]|@|\b(?:passw(?:or)?d|secret|token|auth|credential|api.?key|private key|cookie|bearer)\b|[a-z0-9_-]{32,}")
NOTE = re.compile(r"(?i)(?:remember(?: this)?|save (?:a )?(?:preference|correction)|correction)\s*:\s*([^\r\n]{3,240})")
WORD = re.compile(r"[a-z0-9_]{3,}")
SKIP = set("and the was are with when what that this does can should for how use from about please".split())

# Query expansion is local and one-hop. A related word must match the stored
# subject. Do not turn arbitrary prose into durable embeddings or permissions.
_ALIASES = (
    {"release","deploy","deployment","ship","shipping","publish"},
    {"branch","branches"},
    {"disk","storage","drive"},
    {"ram","memory"},
    {"python","python3"},
    {"node","nodejs","javascript"},
    {"test","tests","testing"},
    {"screenshot","screenshots","snapshot","snapshots"},
    {"dependencies","dependency","package","packages"},
)
_GENERIC = set("which where show tell give keep prefer prefers always want please should would like default this only need also reply replies answer answers response responses concise brief short detailed style format formatting explain include avoid never using used must has have not its our your changes change".split())
_STYLE = set("concise brief short detailed succinct bullets bullet lists points markdown plain english direct friendly formal tables table simple explanations answers responses replies output tone conversational technical language spelling".split())
def terms(text):
    return set(WORD.findall(text.casefold()))-SKIP-_GENERIC

def global_style(text):
    words=set(WORD.findall(text.casefold()))-SKIP
    return bool(words & (_STYLE|{"concise","brief","short","detailed"})) and words <= _GENERIC|_STYLE


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()[:16]

class Lessons:
    def __init__(self, home, clock=time.time):
        self.base = home / ".local/share/umbra/lessons"
        self.clock = clock

    def path(self, scope):
        return self.base / (digest(str(scope)) + ".json")

    def read(self, scope):
        p = self.path(scope)
        try:
            directory = self.base.stat()
            if self.base.resolve()!=self.base or directory.st_uid!=os.getuid() or directory.st_mode & 0o022:
                raise ValueError("Unexpected Umbra location")
            meta = p.lstat()
            if not stat.S_ISREG(meta.st_mode) or meta.st_size > 131072 or meta.st_uid != os.getuid() or meta.st_mode & 0o077:
                raise ValueError("Unsafe lesson file")
            rows = json.loads(p.read_text())
            if not isinstance(rows,list) or not all(isinstance(r,dict) and
                all(isinstance(r.get(k),str) for k in ("id","kind","text","source")) and
                type(r.get("saved")) is int for r in rows):
                raise ValueError("Invalid lesson file")
            return [r for r in rows if 0 <= self.clock()-r["saved"] < TTL]
        except FileNotFoundError:
            return []

    def update(self, scope, row=None, remove=None, *, legacy=()):
        self.base.mkdir(mode=0o700,parents=True,exist_ok=True)
        if self.base.resolve()!=self.base or self.base.stat().st_uid!=os.getuid():
            raise ValueError("Unexpected Umbra location")
        with os.fdopen(os.open(self.base/".lock",os.O_CREAT|os.O_RDWR|os.O_NOFOLLOW,0o600),"r+") as lock:
            fcntl.flock(lock,fcntl.LOCK_EX)
            rows = self.read(scope)
            key = row["id"] if row else remove
            # Retire matching legacy IDs under the same lock as the replacement.
            superseded={key,*legacy}
            keep = [r for r in rows if r["id"] not in superseded]
            found = len(keep)<len(rows)
            if row:
                keep.insert(0,row)
            outcomes=[r for r in keep if r["kind"]=="outcome"]
            if outcomes:
                keep=[r for r in keep if r["kind"]!="outcome"][:64]+outcomes[:24]
            if not row and not found:
                return False
            with tempfile.NamedTemporaryFile(mode="w",dir=self.base,delete=False) as out:
                json.dump(keep[:88],out,ensure_ascii=False)
            try:
                os.replace(out.name,self.path(scope))
            finally:
                Path(out.name).unlink(missing_ok=True)
            return True

    def save(self, scope, kind, text, source, slot=None):
        if not 1<=len(text)<=320 or PRIVATE.search(text) or SENSITIVE.search(text) or not text.isprintable():
            return None
        if kind=="correction" and slot and slot.startswith("fact "):
            slot=re.sub(r"^fact (?:the |an? )?","fact ",slot.casefold())
        key = digest(str(scope)+"|"+kind+"|"+(slot or text).casefold())
        legacy=()
        row=dict(id=key,saved=int(self.clock()),kind=kind,text=text,source=source)
        if kind=="correction" and slot and slot.startswith("fact "):
            legacy=[digest(str(scope)+"|correction|fact "+article+" "+slot[5:]) for article in ("the","a","an")]
        self.update(scope,row,legacy=legacy)
        return key

    def recall(self, scope, question, limit=3):
        query=terms(question)
        subjects=query & set().union(*_ALIASES)
        related=set().union(*(group for group in _ALIASES if group & query))-query
        matches=[]
        for row in self.read(scope):
            if row["kind"]=="outcome":
                continue
            words=terms(row["text"])
            pref=row["kind"]=="preference"
            if pref:
                words=words-_STYLE
                # Shared CLI tips are often queried by a label absent from their prose.
                if row["source"].startswith("shared-"):
                    words |= terms(row["source"].removeprefix("shared-"))
            # Subject terms outweigh a generic shared word such as "capacity".
            score=2*len(query & words)+2*len(subjects & words)+3*len(related & words)
            if score or (pref and global_style(row["text"])):
                matches.append((score,row["kind"]=="correction",row["saved"],row["id"],row["text"]))
        return [{"id":i,"note":note} for _,_,_,i,note in sorted(matches,reverse=True)[:limit]]

def advisory(fn, *args, **kwargs):
    try:
        return fn(*args,**kwargs)
    except (ValueError, OSError, TypeError) as error:
        log.warning("Umbra lesson unavailable (%s)",type(error).__name__)
        return None
