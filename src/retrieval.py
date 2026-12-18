"""Bounded lexical ranking. Keep source, query text and test output out of shared state."""
import argparse
import json
import re
import time

STOP = set("a an and are do does find for from how i in is it me of on or other show similar that the this to use uses what where which with".split())
SPLIT = re.compile(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])")
IDENT = re.compile(r"[A-Za-z_$][\w$]*")
TEST = re.compile(r"(?i)(?:^|[./_-])tests?(?:[./_-]|$)|\.spec\.")
SAFE = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_./-]{0,159}")


def words(s):
    return {w.removesuffix("s") if len(w)>4 and not w.endswith("ss") else w
            for w in re.findall("[a-z0-9]+", SPLIT.sub(" ",s).lower()) if w not in STOP}


class Rank:
    path_words = staticmethod(words)
    def __init__(self, query, similar):
        self.terms = words(query)
        if not 1 <= len(self.terms) <= 16:
            raise ValueError("Use 1 to 16 distinctive terms")
        self.exact = query.casefold()
        self.similar = similar or "similar" in query.lower().split()
        self.rows = []
        self.pattern = re.compile("|".join(map(re.escape, sorted(self.terms))), re.I)

    def add(self, path, code, classify):
        context = self.terms & words(path)
        best = None
        for i, line in enumerate(code.splitlines(),1):
            if len(line)>4096 or not self.pattern.search(line):
                continue
            for m in IDENT.finditer(line):
                name = m[0]
                hit = self.terms & words(name)
                if not hit:
                    continue
                kind = classify(line[max(0,m.start()-180):m.start()],line[m.end():m.end()+400].lstrip())
                exact = name.casefold()==self.exact
                score = 10*len(hit | context) + 5*len(hit) + len(context)
                score += 6 if kind=="definition" else 2 if kind=="call" else 0
                score += (-20 if self.similar else 12) if exact else 0
                if TEST.search(path):
                    score -= 3
                if best is None or score>best[0]:
                    best = (score, dict(path=path,line=i,kind=kind,test=bool(TEST.search(path))))
        if best:
            self.rows.append(best)
        elif context == self.terms:
            self.rows.append((5*len(context),dict(path=path,line=1,kind="filename",test=bool(TEST.search(path)))))

    def finish(self, limit):
        rows = sorted(self.rows,key=lambda r:(-r[0],r[1]["path"]))
        return dict(matches=[r for _,r in rows[:limit]], truncated=len(rows)>limit,
                    scope="Ranked lexical candidates, one per tracked source file. Verify current lines. Similarity uses shared identifier and path terms.")


def search(args, run, evidence):
    p = argparse.ArgumentParser(prog="umbra search",allow_abbrev=False)
    p.add_argument("query",nargs="?",default="")
    group = p.add_mutually_exclusive_group()
    group.add_argument("--similar",action="store_true")
    group.add_argument("--evidence",action="store_true")
    p.add_argument("--limit",type=int,default=6)
    p.add_argument("--path",default="")
    p.add_argument("--json",action="store_true")
    a = p.parse_args(args)
    if not 1<=a.limit<=20 or len(a.query)>240 or len(a.path)>160:
        raise ValueError("Expected a short query and limit 1–20")
    if a.evidence:
        if a.path:
            raise ValueError("Use a profile or job number for evidence")
        db,scope = evidence()
        rows = [] if db is None else db.execute("""select id,profile,host,state,tests,skipped,locations from jobs
            join failures on job=id where project=? and tree=? and branch=? and base=?
            and state='failed' and seen between ? and ? and (?='' or profile=? or cast(id as text)=?)
            order by id desc limit ?""",(*scope,time.time()-86400,time.time(),a.query,a.query,a.query,a.limit+1))
        hits = [dict(r,locations=json.loads(r["locations"])) for r in rows]
        return dict(matches=hits[:a.limit],truncated=len(hits)>a.limit,
                    scope="Historical failed checks here on this branch and HEAD within 24h. Up to five verified locations per run. Recheck working changes.")
    return run("similar" if a.similar else "rank",a.query,a.limit,a.path)


def locations(profile, details, root, allowed):
    """Accept only locations backed by a known input. Discard all runtime labels."""
    from navigation import EXCLUDE, read, DIR
    import os
    if not isinstance(details,list):
        return []
    result = []
    fd = os.open(root,DIR)
    try:
        candidates = sorted(p for p in allowed if p.endswith("_test.go")) if profile=="go" else []
        sources = {}
        if 0<len(candidates)<=250:
            size = 0
            for path in candidates:
                if EXCLUDE.search(path) or not SAFE.fullmatch(path):
                    continue
                code = read(fd,path) or ""
                size += len(code)
                if size>8388608:
                    return []
                sources[path] = code
        for item in details[:5]:
            if profile=="go":
                if not isinstance(item,str) or not re.fullmatch("Test[A-Za-z0-9_]{1,100}",item):
                    continue
                pattern = re.compile(r"(?m)^func\s+"+item+r"\s*\(")
                hits = []
                for path,code in sources.items():
                    match = pattern.search(code)
                    if match:
                        hits.append((path,code.count("\n",0,match.start())+1))
                if len(hits)!=1:
                    continue
                path,line = hits[0]
            elif isinstance(item,list) and len(item)==2:
                path,line = item
                if (not isinstance(path,str) or not SAFE.fullmatch(path) or path not in allowed
                        or EXCLUDE.search(path) or type(line)!=int or not 1<=line<=len((read(fd,path) or "").splitlines())):
                    continue
            else:
                continue
            point = dict(path=path,line=line)
            if point not in result:
                result.append(point)
    finally:
        os.close(fd)
    return result


def focus(prompt):
    for kind, pattern in (("debug","debug|fix|fail(?:s|ing|ed)?|repair|regression"),
                          ("compare","similar|reuse|compare|analogous"),
                          ("verify","test|tests|verify|validate"),
                          ("review","review|audit|inspect"),
                          ("implement","implement|build|add|refactor|update"),
                          ("locate","locate|find|where|caller|callers|definition")):
        if re.search(r"\b("+pattern+r")\b",prompt,re.I):
            return kind


def references(row):
    value=json.loads(row["files"])
    return dict(files=value,candidates=[]) if isinstance(value,list) else value


def resume(db, scope, owner, host, now, event, payload, hints):
    from navigation import EXCLUDE, SOURCE
    where = "project=? and tree=? and branch=? and base=? and seen between ? and ?"
    params = (*scope,now-86400,now)
    current = db.execute("select * from tasks where "+where+" and owner=?",(*params,owner)).fetchone()
    kind = focus(payload.get("prompt","")) if event in ("SessionStart","UserPromptSubmit","PostToolUse") else None
    refs = references(current) if current and (not kind or event=="PostToolUse") else dict(files=[],candidates=hints)
    files = refs["files"]
    if event=="PostToolUse":
        for path in payload.get("paths",[])[:8]:
            if (isinstance(path,str) and SAFE.fullmatch(path) and not EXCLUDE.search(path)
                    and path.rsplit(".",1)[-1] in SOURCE and path not in files):
                files.append(path)
    prior = db.execute("select host,kind,files,seen from tasks where "+where+" order by seen desc limit 1",params).fetchone()
    if kind or event=="PostToolUse" and files:
        refs["files"]=files[-4:]
        db.execute("insert or replace into tasks values(?,?,?,?,?,?,?,?,?)",
                   (*scope,owner,host,kind or (current["kind"] if current else "edit"),json.dumps(refs),now))
    if not prior:
        return
    prior_refs = references(prior)
    return dict(host=prior["host"],goal=prior["kind"],seen=prior["seen"],**prior_refs,
                next="review working diff and verify" if prior_refs["files"] else "recheck current source")


def suggest(prompt,run):
    """Only short coding requests trigger a best-effort scan. Never persist the query."""
    kind = focus(prompt)
    if not kind or re.search(r"(?i)no tools|do not run|plan only|no execution",prompt):
        return []
    terms = [w for w in IDENT.findall(prompt) if len(w)>=3 and w.lower() not in STOP
             and not focus(w) and w.lower() not in ("please","can","you","code","implementation","function")]
    if not terms:
        return []
    import subprocess
    try:
        data = run("similar" if kind=="compare" else "rank"," ".join(terms[:6]),3,"",time.monotonic()+.14)
    except (ValueError,OSError,subprocess.SubprocessError):
        return []
    refs = [f"{r['path']}:{r['line']}" for r in data["matches"] if SAFE.fullmatch(r["path"])]
    return refs
