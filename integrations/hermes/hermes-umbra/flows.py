"""Local decisions are independent of the model. Reports are never capabilities."""
from collections import Counter
import fcntl
import hashlib
import json
import os
import re
import stat
import time

LANGUAGES = {"rust": "rust", "python": r"python(?:3)?|py", "node": r"node(?:\.js)?|javascript|js|mjs", "go": r"go|golang"}
DENY = re.compile(r"(?i)\b(?:do not|don['’]t|never|no (?:tools?|execution|code execution|running|sandbox|commands?|tests?)|without (?:running|executing)|dry run|plan only|read.only|skip execution|avoid running)\b")
RULES = {
    "intent":"Run only a directly requested offline Python, Node, Go or Rust example or a minimal inline review probe. Otherwise explain or inspect it.",
    "budget":"The turn has used its two attempts. Report the last result.",
    "busy":"One VM is active. Retry later. Do not use a native shell.",
    "unavailable":"Offline VM unavailable. Check qwen doctor. Do not run locally or download dependencies.",
    "private":"Keep local evidence on this machine. Use local reasoning or a public-only question.",
    "search":"Use one exact public topic or an already verified URL.",
    "fetch":"Open the verified root and use only exact returned links.",
    "workspace":"Use the current thread's permitted scratch actions only.",
    "package":"Reviewed package missing or invalid. Check qwen doctor. Never fetch a replacement or switch to the host.",
    "pressure":"Memory pressure is high. Wait for resources before retrying.",
}
EVENTS = {"review","patch","run","search","fetch","workspace","delegate"}
OUTCOMES = {"started","unknown","approved","declined","completed","failed","timeout","output_limit","recovered","blocked","isolated"}


def requested(prompt):
    if not isinstance(prompt,str) or len(prompt)>8000:
        return set()
    clean = re.sub(r"(?s)```.*?```|~~~.*?~~~|`[^`]*`", " ", prompt).strip()
    if DENY.search(clean) or re.search(r"(?i)^(?:how|what|why|explain|review|search|summarize|research|read|show me how)\b", clean):
        return set()
    if not re.search(r"(?i)^(?:(?:please|can you|could you|let['’]s|okay|now|locally|local only|in (?:the |a )?(?:offline )?(?:sandbox|vm))[, ]+)*(?:run|execute|try|test|compile|write and run)\b",clean):
        return set()
    return {key for key,pattern in LANGUAGES.items() if re.search(r"(?i)\b(?:"+pattern+r")\b",clean)}


def review_probe(prompt):
    """Only direct inline code reviews. Never infer authority from excerpt text."""
    if not isinstance(prompt,str) or len(prompt)>8000:
        return set()
    header,_,body=prompt.strip().partition("\n")
    # Excerpts can describe invariants ("never a …"). Keep prohibitions in comments effective.
    if DENY.search(header) or DENY.search(re.sub(r"(?i)\bnever an?\b","",body)):
        return set()
    if (len(header)>512 or not re.match(
            r"(?i)^(?:(?:please|could you|can you|independently|locally) )*"
            r"(?:audit|review|debug|simplify|refactor|verify|check|suggest|find)\b",header)
            or re.search(r"(?i)\b(?:search|web|research|external|install)\b",header)
            or re.search(r"(?i)\b(?:static only|no (?:other |more )?tools?|no vm|no containers?|without tools?|explain only|no (?:compiling|compilation|probes?|code runs?)|skip (?:tools|compilation)|avoid execution|static (?:analysis|review) only|without (?:compiling|tools))\b",prompt)
            or not re.search(r"(?im)^\s*(?:\x60{3}|(?:pub(?:\(\w+\))? |async )*(?:fn|def|func|function)\s+\w+\s*\()",body)):
        return set()
    langs={k for k,v in LANGUAGES.items() if re.search(r"(?i)\b(?:"+v+r")\b",header)}
    return langs if len(langs)==1 else set()


def label(tool):
    if tool in ("public_web_fetch","public_web_search","paper_search"):
        return "public-untrusted"
    if tool.startswith("mac_") or tool in ("session_search","umbra_workspace"):
        return "local"
    if tool=="umbra_run":
        return "guest-untrusted"
    if tool.startswith(("umbra_","repo_")) or tool=="verify_patch":
        return "project"
    return "unknown"


def permits(destination, origins):
    # Public tool arguments separately require exact provenance from the public gate.
    if destination=="analyst-research":
        return origins=={"public-untrusted"}
    if destination=="review-preview":
        return origins <= {"public-untrusted","project"}
    if destination=="vm":
        return origins <= {"project","local","guest-untrusted","public-untrusted"}
    return False


def fingerprint(*parts):
    return hashlib.sha256(json.dumps(parts,sort_keys=True,separators=(",",":")).encode()).hexdigest()


# Optional observations are kept separate from action/recovery receipts.
SIGNALS = {
    "planning": {"enforced","advisory","observe","progress","stalled"},
    "discovery": {"enforced","advisory","observe","progress","stalled"},
    "analyst": {"enforced","advisory","observe","delivered"},
    "topic": {"enforced","advisory","observe","resolved","ambiguous"},
    "boundary": {"private","unverified","intent","scope","resource"},
}


def signal(root, kind, outcome):
    if kind not in SIGNALS or outcome not in SIGNALS[kind]:
        raise ValueError("Invalid observation")
    _append(root,"umbra-assistance.jsonl",[int(time.time()),kind,outcome])


def signals(root):
    totals=Counter()
    try:
        with os.fdopen(os.open(root/"umbra-assistance.jsonl",os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as file:
            info=os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid!=os.getuid() or info.st_mode & 0o077 or info.st_nlink!=1:
                return totals
            now=time.time()
            for line in file.read(66000).splitlines():
                try:
                    stamp,kind,outcome=json.loads(line)
                    if type(stamp) is int and now-7*86400<=stamp<=now and outcome in SIGNALS.get(kind,()):
                        totals[kind,outcome]+=1
                except (ValueError,TypeError,RecursionError):
                    continue
    except OSError:
        pass
    return totals


def record(root, event, outcome, rule="", receipt=""):
    """Append only fixed vocabulary and non-reusable digests. No raw content or session IDs."""
    if (event not in EVENTS or outcome not in OUTCOMES or rule and rule not in RULES
            or receipt and not re.fullmatch("[0-9a-f]{64}",receipt)):
        raise ValueError("Invalid policy event")
    _append(root,"umbra-events.jsonl",[int(time.time()),event,outcome,rule,receipt])


def _append(root,filename,fields):
    try:
        if not root.is_dir() or root.resolve()!=root:
            return
        fd=os.open(root/filename,os.O_RDWR|os.O_CREAT|os.O_NOFOLLOW|os.O_NONBLOCK,0o600)
        with os.fdopen(fd,"r+b",buffering=0) as f:
            info=os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_uid!=os.getuid() or info.st_mode & 0o077 or info.st_nlink!=1:
                return
            fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
            payload=(json.dumps(fields)+"\n").encode()
            if os.fstat(fd).st_size+len(payload)>65536:
                f.truncate(0)
            f.seek(0,2)
            f.write(payload)
    except OSError:
        pass  # Optional feedback cannot authorize a call or change the operation's result.


def summary(root):
    totals=Counter()
    try:
        with os.fdopen(os.open(root/"umbra-events.jsonl",os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as f:
            for line in f.read(66000).splitlines():
                try:
                    when,event,outcome,rule,_=json.loads(line)
                    if when>time.time()-7*86400 and event in EVENTS and outcome in OUTCOMES:
                        if outcome=="blocked" and rule in RULES:
                            totals[event+"/"+rule]+=1
                except (ValueError,TypeError,RecursionError):
                    continue
    except OSError:
        pass
    return totals.most_common(5)


def unsettled(root, now=None):
    """Diagnostic only. Unfinished receipts never authorize recovery or a retry."""
    now=time.time() if now is None else now
    pending={}
    try:
        with os.fdopen(os.open(root/"umbra-events.jsonl",os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK),"rb") as f:
            info=os.fstat(f.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid!=os.getuid() or info.st_mode & 0o077 or info.st_nlink!=1:
                return []
            for line in f.read(66000).splitlines():
                try:
                    when,action,state,_,receipt=json.loads(line)
                    if (type(when)!=int or not now-7*86400<=when<=now or action not in ("run","patch","review")
                            or not isinstance(receipt,str) or not re.fullmatch("[a-f0-9]{64}",receipt)):
                        continue
                    key=action,receipt
                    if state in ("started","unknown"):
                        pending[key]=(state,when)
                    elif state in ("completed","failed","blocked","timeout","output_limit"):
                        pending.pop(key,None)
                except (ValueError,TypeError,RecursionError):
                    continue
    except OSError:
        return []
    return [(action,receipt[:12]) for (action,receipt),(state,when) in pending.items()
            if state=="unknown" or now-when>300][-5:]


# Profile-wide research has no repository identity. Keep these anonymous turns
# separate from project Predict, approvals, preferences and verification receipts.
_RESEARCH = {
    "public_web_search": "web", "paper_search": "paper",
    "public_web_fetch": "read", "calculate": "math",
}
_STATES = ("ok", "blocked", "failed", "empty")
_CODES = {kind+"."+state for kind in _RESEARCH.values() for state in _STATES}
_TRACE = "umbra-research.jsonl"


def research_step(tool, data, status):
    kind = _RESEARCH.get(tool)
    if not kind:
        return None
    if status in ("blocked", "canceled", "cancelled") or (
            isinstance(data, dict) and (data.get("privacy_block") or data.get("blocked_by_policy"))):
        state = "blocked"
    elif (status == "failed" or not isinstance(data, dict)
          or data.get("error") or data.get("success") is False):
        state = "failed"
    else:
        body = data.get("data")
        rows = body.get("web") if isinstance(body, dict) else data.get("results")
        key = {"read": "content", "math": "exact"}.get(kind, "url")
        useful = isinstance(rows, list) and any(
            isinstance(row, dict) and not row.get("error") and not row.get("blocked_by_policy")
            and ((isinstance(row.get(key), str) and row[key].strip())
                 or (kind == "math" and type(row.get(key)) in (int, float)))
            for row in rows[:16])
        state = "ok" if useful else "empty"
    return kind+"."+state


def record_research(root, steps):
    if (not steps or len(steps) > 32 or any(os.environ.get(key) for key in (
            "UMBRA_HOME", "AGENT_MEMORY_HOME", "UMBRA_LAB", "NODE_TEST_CONTEXT", "PYTEST_CURRENT_TEST"))
            or os.environ.get("UMBRA_PREDICT") in ("off", "test")
            or os.environ.get("UMBRA_COORD") == "off"):
        return
    if all(isinstance(step, str) and step in _CODES for step in steps):
        _append(root, _TRACE, [int(time.time()), steps])


def research_replay(root):
    """Predict the next tool and its usable-result rate from completed prior turns."""
    from collections import defaultdict
    stats = Counter()
    transitions = defaultdict(Counter)
    actions = Counter()
    results = defaultdict(Counter)
    now = int(time.time())
    last = 0
    try:
        with os.fdopen(os.open(root/_TRACE, os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK), "rb") as f:
            info = os.fstat(f.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                    or info.st_mode & 0o077 or info.st_nlink != 1 or info.st_size > 65536):
                return stats
            lines = f.read(65536).splitlines()
    except OSError:
        return stats
    for line in lines:
        try:
            row = json.loads(line)
        except (ValueError, RecursionError):
            continue
        if not isinstance(row, list) or len(row) != 2:
            continue
        stamp, steps = row
        if (type(stamp) is not int or not now-604800 <= stamp <= now or
                not isinstance(steps, list) or not 1 <= len(steps) <= 32 or
                not all(isinstance(step, str) and step in _CODES for step in steps)):
            continue
        if stamp < last:
            return Counter(clock_reversal=1)
        last = stamp
        stats["turns"] += 1
        stats.update(steps)
        pairs = list(zip(steps, steps[1:]))
        for prev, step in pairs:
            tool, outcome = step.split(".")
            ok = int(outcome == "ok")
            stats["pairs"] += 1
            if not prev.endswith(".ok"):
                path = "retry" if prev.split(".")[0] == tool else "switch"
                stats[path] += 1
                stats[path+"_ok"] += ok
            if not actions:
                continue
            stats["scored"] += 1
            prior = actions.most_common(1)[0][0]
            choice = transitions[prev].most_common(1)
            stats["frequency"] += prior == tool
            stats["hits"] += (choice[0][0] if choice else prior) == tool
            # Compare the outcome forecast to the same tool without prior context.
            base = results[tool]
            conditional = results[prev, tool]
            rate = (1 + base["ok"]) / (2 + base["total"])
            forecast = (conditional["ok"] + 4*rate) / (conditional["total"] + 4)
            stats["brier_sum"] += (forecast-ok)**2
            stats["baseline_sum"] += (rate-ok)**2
        for prev, step in pairs:
            tool, outcome = step.split(".")
            transitions[prev][tool] += 1
            actions[tool] += 1
            for key in (tool, (prev, tool)):
                results[key]["ok"] += outcome == "ok"
                results[key]["total"] += 1
    return stats
