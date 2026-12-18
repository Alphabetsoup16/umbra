"""Forecast observable workflow steps. No instructions, tool execution or trust decisions."""
from collections import Counter
from hashlib import blake2b
import json
import os
from pathlib import Path
import re
import time

import trajectories
import intentions
import foresight
import decisions
from navigation import SOURCE, EXCLUDE, DIR, read
from predict_store import (CAP, DAY, deliveries, delivery, forget, invalidate_links,
                           store, trim, usage, valid_link)
from retrieval import SAFE, TEST, focus

# A miss needs an observable successor. Silence and missing hooks are censored.
HORIZONS = {"immediate": (1,5), "next": (1,30), "workflow": (3,300), "session": (8,3600)}
PRIOR = {
    "debug": ("locate","edit"), "implement": ("locate","edit"),
    "compare": ("locate","review"), "verify": ("check","review"),
    "review": ("locate","check"), "locate": ("search","inspect"),
    "search": ("inspect","search"), "inspect": ("search","edit"), "attempt": ("inspect","review"),
    "edit": ("check","review"), "passed": ("review",), "failed": ("debug","locate"),
    "inconclusive": ("debug",),
}
LANG = {"py":"python","go":"go", **dict.fromkeys("js mjs cjs ts jsx tsx".split(),"node")}
WINDOW = 3600


def token(salt, *parts):
    return blake2b(json.dumps(parts).encode(),key=salt,digest_size=16).hexdigest()


def eligible(path):
    return (isinstance(path,str) and SAFE.fullmatch(path) and not EXCLUDE.search(path)
            and path.rsplit(".",1)[-1] in SOURCE and not set(path.split("/")) & {"","..","."})


def candidates(paths, hints):
    """Prefer nearby tests after a change, then reuse the existing ranked scan."""
    edits = [p for p in paths[:8] if eligible(p)]
    refs = [s.rpartition(":")[0] for s in hints[:3]]
    for p in edits:
        if TEST.search(p):
            continue
        stem, _, ext = p.rpartition(".")
        if ext == "py":
            refs.append(str(Path(p).with_name("test_"+Path(p).name)))
        elif ext == "go":
            refs.append(stem+"_test.go")
        elif LANG.get(ext) == "node":
            refs.extend([stem+".test."+ext,stem+".spec."+ext])
    return edits, list(dict.fromkeys(p for p in refs if eligible(p) and p not in edits))[:8]


def prepare(root, git, paths, limit=3, *, ranges=None, lines=None, skip=None):
    """Keep at most three references. Verify the tracked blob and local content on use."""
    if not paths:
        return []
    rows = git("--literal-pathspecs","ls-files","--stage","-z","--",*paths).split("\0")
    tracked = {}
    for row in rows:
        meta,_,name = row.partition("\t")
        if meta.startswith(("100644 ","100755 ")) and meta.endswith(" 0"):
            tracked[name] = meta
    result = []
    fd = os.open(root,DIR)
    try:
        for path in paths:
            if path not in tracked:
                continue
            text = read(fd,path)
            if text is not None:
                data = text.encode()
                if ranges is not None and not ranges and path!=skip:
                    ranges[path] = foresight.span(data,lines.get(path,1))
                result.append((path,tracked[path],blake2b(data,digest_size=16).hexdigest()))
            if len(result)==limit:
                break
    finally:
        os.close(fd)
    return result


def decay(seen,now):
    return 2**(-max(0,now-seen)/(14*DAY))


def contexts(seq):
    return ["/".join(seq[-n:]) for n in range(1,min(len(seq),3)+1)]


def learn(db, project, host, goal, keys, action, now):
    for ctx in keys:
        key = (project,host,goal,ctx,action)
        row = db.execute("""SELECT weight,seen FROM patterns WHERE project=? AND host=?
                         AND goal=? AND context=? AND action=?""",key).fetchone()
        weight = 1
        if row and now-90*DAY <= row["seen"] <= now:
            weight += row["weight"]*decay(row["seen"],now)
        db.execute("INSERT OR REPLACE INTO patterns VALUES(?,?,?,?,?,?,?)",(*key,now,min(weight,64)))


def forecast(db, project, host, goal, seq, gaps, prepared, now, omit=()):
    # Back off from the exact recent suffix. Limit the influence of other agents.
    votes = Counter()
    reasons = {}
    def add(action, weight, reason):
        votes[action] += weight
        reasons.setdefault(action,set()).add(reason)
    for i,step in enumerate(PRIOR.get(seq[-1],())):
        add(step, 1.4-i*.5, "workflow prior")
    if prepared and seq[-1] in ("debug","implement"):
        add("edit", .75, "tracked references")
    for step in gaps:
        add(step, 1.5, "open requirement")
    for n,ctx in enumerate(contexts(seq),1):
        rows = db.execute("""SELECT host,action,weight,seen FROM patterns
            WHERE project=? AND goal=? AND context=? AND seen BETWEEN ? AND ?""",
            (project,goal,ctx,now-90*DAY,now))
        for row in rows:
            support = row["weight"]*decay(row["seen"],now)
            if support < 1.5:
                continue
            own = row["host"]==host
            add(row["action"],n*support/(2+support)*(1 if own else .25),
                ("agent" if own else "project")+f" suffix {n}")
    if "check" in omit:
        omit = [*omit,"attempt"]
    ranked = sorted(votes.keys()-set(omit),key=lambda k:(-votes[k],k))
    if not ranked:
        return {},{}
    top = ranked[0]
    if len(ranked)>1 and votes[top]-votes[ranked[1]]<.1 and not gaps:
        return {},{}
    picks = {"next":top}
    if votes[top]>=2 and (len(ranked)==1 or votes[top]-votes[ranked[1]]>=.5):
        picks["immediate"]=top
    # Retrieve similar episodes separately for longer horizons. The score is
    # a rank, never a calibrated probability or permission to perform the step.
    for name in ("workflow","session"):
        prior = gaps or list(PRIOR.get(goal,()))
        options = Counter({step:1/(i+1) for i,step in enumerate(prior)})
        if name=="session" and "review" in gaps:
            options["review"]+=1
        ctx = name+"/"+seq[-1]
        for row in db.execute("""SELECT host,action,weight,seen FROM patterns WHERE
                project=? AND goal=? AND context=? AND seen BETWEEN ? AND ?""",
                (project,goal,ctx,now-90*DAY,now)):
            support = row["weight"]*decay(row["seen"],now)
            if support>=1.5:
                options[row["action"]]+=min(3,support/2)*(1 if row["host"]==host else .25)
                reasons.setdefault(row["action"],set()).add(name+" episodes")
        for step in omit:
            options.pop(step,None)
        if options:
            winner = min(options,key=lambda k:(-options[k],k))
            picks[name]=winner
            if winner in prior:
                reasons.setdefault(winner,set()).add("goal prior")
    return picks,{k:sorted(reasons.get(k,{"goal prior"})) for k in set(picks.values())}


def settle(pending, action, paths, now):
    scores = {}
    keep = []
    for old in pending:
        age = now-old["at"]
        old["steps"]+=1
        for name,pick in list(old["picks"].items()):
            steps,seconds = HORIZONS[name]
            if age<0 or age>seconds:
                del old["picks"][name]
                continue
            if pick==action or old["steps"]>=steps:
                scores.setdefault(name,[]).append([int(pick==action),int(old["base"]==action),age])
                del old["picks"][name]
        if paths and old["refs"] and 0<=age<=300:
            scores.setdefault("file",[]).append([int(bool(paths.intersection(old["refs"]))),0,age])
            old["refs"]=[]
        if old["picks"] or old["refs"] and age<=300 and old["steps"]<8:
            keep.append(old)
    return scores,keep


NEGATIVE = re.compile(r"\b(?:do not|don['’]t|never|without|avoid|no|skip)\b[^.;!\n]*",re.I)


def excluded(prompt):
    """Conservative forecast suppression only. This is never an access policy."""
    negatives=" ".join(NEGATIVE.findall(prompt))
    result=[]
    if re.search(r"\bread[ -]only\b",prompt,re.I) or re.search(r"\b(?:changes?|edits?|write|modify|patch)\b",negatives,re.I):
        result.append("edit")
    if re.search(r"\b(?:tests?|checks?|execute|execution)\b",negatives,re.I):
        result.extend(["check","verify"])
    return result


def parse_request(prompt):
    # Use positive task clauses only. A noun in a filename or a negative
    # instruction is not a request to start verification.
    text = NEGATIVE.sub(" ",prompt.lower())
    text = re.sub(r"[\w/-]+\.[a-z0-9]{1,10}\b"," ",text)
    text = re.sub(r"\b(?:test|review)\s+(?=caller|file|case|name|location|suite|helper|fixture|function|comment)","",text)
    words = re.findall(r"\b[a-z]+\b",text)
    # Keep workflow vocabulary stable, but grade the first requested objective.
    # "Explain why tests fail" and "fix failing tests" have distinct intentions.
    goal = request = None
    for word in words:
        goal = focus(word)
        request = request or intentions.EXTRA.get(word) or goal
        if goal:
            break
    needs = []
    if (goal=="verify" or re.search(r"\b(?:verify|validation|validate|regression|tests|run the test|and test)\b",text)):
        needs.append("check")
    if re.search(r"\b(review|audit|double.check)\b",text):
        needs.append("review")
    return goal,needs,request


def brief(prompt):
    return parse_request(prompt)[:2]


def companions(db,project,host,goal,old,current,refs,now,exposed):
    """Learn single-file transitions only. A bulk patch has no observed ordering."""
    if not current:
        return []
    source,destination = current
    if old and not exposed and old[0]!=source and 0<=now-old[1]<=300:
        learn(db,project,host,goal,["file/"+old[0]],source+destination,now)
    rows=db.execute("""SELECT action,weight,seen FROM patterns
        WHERE project=? AND goal=? AND context=? AND host=? AND seen BETWEEN ? AND ?
        ORDER BY weight DESC,seen DESC LIMIT 8""",
        (project,goal,"file/"+source,host,now-90*DAY,now))
    known={key for key,_ in refs}
    for row in rows:
        key=row["action"][:32]
        if key not in known and row["weight"]*decay(row["seen"],now)>=1.5:
            refs.append([key,row["action"][32:]])
            break
    del refs[3:]
    return [source,now]


def step(db, project, scope, actor, host, now, action, goal, needs, refs, edits, outcome, profile,
         current=None, omit=None, declarations=(), replay=False, capture=None, origin=None, request=None, window=None, target=None, restart=False):
    # A check has host identity but usually no session ID. Never guess among writers.
    if actor is None:
        rows = db.execute("""SELECT actor FROM streams WHERE scope=? AND host=?
                            AND actor<>? AND seen BETWEEN ? AND ? AND json_extract(body,'$.closed')=0
                            LIMIT 2""",(scope,host,token(project,"unassigned",host),now-WINDOW,now)).fetchall()
        actor = rows[0][0] if len(rows)==1 else token(project,"unassigned",host)
    assigned = actor != token(project,"unassigned",host)
    if action=="check" and not assigned:
        return  # Preserve the check receipt in coordination only.
    row = db.execute("SELECT seen,body FROM streams WHERE scope=? AND actor=?",(scope,actor)).fetchone()
    state = json.loads(row["body"]) if row and now-WINDOW<=row["seen"]<=now else {}
    if row and now<row["seen"]:
        return
    if state.get("closed") and state.get("exposed"):
        state={}
    if action=="start" and state and omit is None:
        return
    if action=="stop":
        if state and not state.get("closed"):
            if assigned and not replay and not state.get("exposed"):
                state["follow"]=intentions.issue(db,project,scope,host,now,state,decay)
                state.pop("decision",None)
                if state["follow"]:
                    key = decisions.context("request",state["request"],state["seq"][-1],
                                            state["omit"],state["follow"]["context"],"check" in state["gaps"])
                    state["decision"]=decisions.issue(db,project,host,now,key,decay)
            state["closed"]=True
            state.get("shadow",{}).pop("probe",None)
            db.execute("UPDATE streams SET body=? WHERE scope=? AND actor=?",
                       (json.dumps(state),scope,actor))
        return
    # A delayed association is context for the observed tool, never a request
    # forecast graded against an operation that was already known at routing time.
    linked = origin=="linked"
    if linked:
        state = {"exposed":True} if state.get("exposed") else {}
    intent=goal
    omit = state.get("omit",[]) if omit is None else omit
    # The descriptive linked labels must not change operation deduplication.
    fingerprint = token(project,action,goal,needs,refs,edits,outcome,profile,current,omit,
                        [] if linked else declarations,request,restart)
    if not replay and action!="check" and not state.get("closed") and state.get("last")==fingerprint and now-row["seen"]<=1:
        return

    follow = None
    if origin=="request" and not restart and assigned and not replay and not state.get("exposed"):
        follow = intentions.resolve(db,project,host,now,state.get("follow"),
                                    request,action=="correction",learn)
    # Grade the forecast before a new request resets the old objective.
    decision = None
    if assigned and not replay and not state.get("exposed"):
        issued = state.get("decision")
        if issued and origin=="request" and follow and request and action!="correction":
            decision=decisions.resolve(db,project,host,now,issued,request,learn)
        elif issued and not state.get("closed") and action in decisions.TOOLS and origin!="request":
            decision=decisions.resolve(db,project,host,now,issued,action,learn)

    previous = state.get("goal","unknown")
    changed = bool(intent and previous not in ("unknown",intent))
    # Separate task state from the independent session used by readiness.
    # A normal follow-up can grade a prior intent, never a stale operation.
    fresh = origin=="request" and state.get("closed") and request
    boundary = ("task" if restart else "correction" if action=="correction" else "goal" if changed else
                "task" if fresh else
                "constraints" if state and set(omit)!=set(state.get("omit",[])) else "")
    if boundary:
        # Retain exposure and suppression, discard stale task state and pending credit.
        state = {"exposed":state.get("exposed",False)}
    seq = state.get("seq",[])
    prior_goal = state.get("goal","unknown")
    exposed = state.get("exposed",False)
    trail=state.get("trail",[])
    if not exposed and assigned and action!="start":
        learn(db,project,host,prior_goal,contexts(seq),action,now)
        for name in ("workflow","session"):
            steps,seconds=HORIZONS[name]
            if len(trail)>=steps:
                then,past_goal,signal=trail[-steps]
                if now-then<=seconds:
                    learn(db,project,host,past_goal,[name+"/"+signal],action,now)
    scores,pending = settle(state.get("pending",[]),action,set(edits),now)
    goal = goal or prior_goal
    gaps = state.get("gaps",[])
    gaps = [g for g in dict.fromkeys(gaps+needs) if g not in omit]
    if action=="edit":
        gaps = list(dict.fromkeys(["check","review"]+gaps))
    expected = state.get("profile","")
    if action=="check":
        if outcome=="passed" and (not expected or profile==expected):
            gaps = [g for g in gaps if g!="check"]
        elif "check" not in gaps:
            gaps.insert(0,"check")
    last_edit = state.get("last_edit",[])
    direct = len(refs)
    if action=="edit":
        last_edit = companions(db,project,host,goal,last_edit,current,refs,now,exposed)
    signal = outcome or action
    history, branches = [], []
    if assigned and not exposed:
        history, branches = trajectories.advance(
            db,project,host,goal,now,state.get("history",[]),action,signal,omit,learn,decay)
    if capture is not None:
        capture.extend(branches)
    trail.append([now,goal,signal])
    seq = (seq+[signal])[-3:]
    picks,why = forecast(db,project,host,goal,seq,gaps,refs,now,omit)
    # Capture only the bounded input features known at issue time. Replay can
    # rebuild a fresh candidate without loading the checkout or live weights.
    files=[item[0] for item in refs]
    prediction=dict(picks)
    if files:
        prediction["file"]=files
    expected_profile=(profile or expected) if action!="check" else expected
    if expected_profile:
        prediction["profile"]=expected_profile
    shadow = {}
    if not replay:
        if assigned and not exposed:
            # A clean verification request can start a fresh forecast after a commit.
            eligible = (action=="edit" and bool(current) and len(edits)==1 or
                        origin=="request" and direct and "check" in needs and "check" not in omit)
            prior = {} if state.get("closed") or origin=="request" else state
            shadow, experiment = foresight.advance(
                db,project,host,now,prior,action,goal,profile,outcome,edits,
                eligible,window,decay)
            if (action=="check" and outcome=="failed") or "probe" in prior.get("shadow",{}):
                from recovery import advance
                advance(prior,shadow,experiment,now,action,profile,outcome,target)
        else:
            experiment = {}
        scores["issued"]=list(prediction)
        scores["v3"]=dict(decision_v=1,sid=token(project,scope.hex(),actor),session=token(project,actor),intent=intent,needs=needs,
                          omit=omit,refs=files[:direct],edits=edits,profile=profile,
                          tracked=bool(current),preferences=declarations,forecast=prediction,
                          reset=bool(boundary) or not state,assigned=assigned,transition=changed,
                          branches=branches,boundary=boundary,origin=origin or (
                              "runner" if action=="check" else "tool" if action in
                              ("edit","inspect","attempt","search") else "request"))
        if state.get("closed"):
            scores["v3"]["resumed"]=True
        if linked or origin=="request":
            scores["v3"]["turn_start"]=True
        if linked:
            scores["v3"].update(origin="tool",linked=True,reset=True)
        if decision:
            scores["v3"]["decision"]=decision
        if experiment:
            scores["v3"]["experiment"]=experiment
        if follow:
            scores["v3"]["follow"]=follow
        db.execute("INSERT INTO episodes VALUES(?,?,?,?,?,?,?,?)",
                   (project,host,goal,action,outcome,now,json.dumps(scores,separators=(",",":")),exposed))
    prepared = [item[0] for item in refs]
    if picks or prepared:
        pending.append(dict(at=now,steps=0,picks=picks,base=action,refs=prepared))
    data = dict(goal=goal,history=history,branches=branches,omit=omit,trail=trail[-8:],gaps=gaps,seq=seq,last=fingerprint,refs=refs,
                direct=direct,last_edit=last_edit,profile=expected_profile,
                observed_check=outcome if action=="check" else "" if action=="edit" else state.get("observed_check",""),
                picks=picks,why=why,pending=pending[-8:],closed=False,exposed=exposed)
    if not replay:
        # The previous turn's file hints are not evidence of current overlap.
        continuing = origin!="request" and not linked
        targets = edits or files[:direct] or (state.get("targets",[]) if continuing else [])
        data.update(shadow=shadow,assigned=assigned,targets=targets[:3],
                    request_seen=not continuing or bool(state.get("request_seen") and not state.get("closed")),
                    edited=action=="edit" or (continuing and state.get("edited",False)),
                    request=request if not continuing else state.get("request"))
        if action=="check" and (not expected or profile!=expected):
            data["observed_check"]="inconclusive"
        if assigned and not exposed and (origin=="request" or action in decisions.TOOLS):
            role = "interaction" if origin=="request" else "agent"
            key = decisions.context(role,goal,action if continuing else request or action,omit,
                                    data["observed_check"] or "none","check" in gaps)
            data["decision"]=decisions.issue(db,project,host,now,key,decay)
    db.execute("INSERT OR REPLACE INTO streams VALUES(?,?,?,?,?,?)",
               (project,scope,actor,host,now,json.dumps(data,separators=(",",":"))))
    if not replay:
        trim(db,now)
    return prediction


def ids(db,scope):
    salt = db.execute("SELECT salt FROM meta").fetchone()[0]
    project = bytes.fromhex(token(salt,scope[0]))
    return project,bytes.fromhex(token(project,*scope[1:]))


def excluded_store(home,root):
    """Never use the personal prediction store for a known lab or test runner."""
    mode = os.environ.get("UMBRA_PREDICT")
    if mode=="off":
        return True
    user = Path.home()
    repos = user/"Repos"
    parts = root.relative_to(repos).parts if root.is_relative_to(repos) else ()
    lab = len(parts)>=2 and parts[1] in ("labs","hermes-lab","benchmarks")
    if not lab and mode!="test":
        return False
    return Path(home).resolve()==(user/".local/share/umbra").resolve()


def failure_path(receipts, scope, result):
    """Reuse the first location already validated by the runner. No new source scan."""
    if receipts is None or type(result.get("id")) is not int:
        return
    project,tree,branch,head=scope
    row=receipts.execute("""SELECT locations FROM failures f JOIN jobs j ON f.job=j.id
        WHERE f.job=? AND j.project=? AND f.tree=? AND f.branch=? AND j.base=?
        AND j.profile=? AND j.state='failed' AND j.code=1""",
        (result["id"],project,tree,branch,head,result["profile"])).fetchone()
    if row:
        points=json.loads(row[0])
        if points and isinstance(points[0],dict):
            return points[0].get("path")


def observe(scope,host,session,event,root,git,payload=None,hints=(),result=None,receipts=None):
    """One write per semantic event. This path never returns data to host prompts."""
    home = Path(os.environ["UMBRA_HOME"])
    if excluded_store(home,root):
        return
    if event not in ("SessionStart","UserPromptSubmit","PreInvocation","PostToolUse","Stop","check","signal"):
        return
    payload = payload or {}
    prompt=payload.get("prompt","")[:512]
    if event not in ("UserPromptSubmit","SessionStart","PreInvocation"):
        prompt=""
    restart=bool(re.match(r"(?i)^\s*(?:new|next|separate|different|unrelated)\s+(?:task|topic|question)\s*[:.?!—-]",prompt))
    goal,needs,request = parse_request(prompt)
    linked = payload.get("linked") if event=="signal" else None
    if isinstance(linked,str) and linked and host in ("codex","antigravity"):
        goal,needs,request=parse_request(linked[:240])
    else:
        linked=None
    declarations=[]
    correction=bool(re.match(r"(?i)^\s*(?:correction\b|actually[, :]|instead[, :]|no, )",prompt))
    if prompt:
        from calibration import preferences
        declarations=preferences(prompt,correction)
    elif linked and payload.get("linkedComplete") is True:
        from calibration import linked_signals
        declarations=linked_signals(linked)
    omit=excluded(prompt or linked) if prompt or linked else None
    edits,paths = candidates(payload.get("paths",[]),hints)
    operand = None
    outcome = profile = ""
    if event=="signal":
        action=payload.get("signal")
        if action not in ("search","inspect","attempt"):
            return
        if action=="inspect":
            operand=payload.get("read")
    elif event=="check":
        action="check"
        outcome={0:"passed",1:"failed"}.get(result.get("exit"),"inconclusive")
        profile=result.get("profile","group")
        if profile!="group" and (result.get("source")!="executed" or
                result.get("state")!=outcome or (outcome=="passed" and
                (not result.get("tests") or result.get("skipped")!=0))):
            outcome="inconclusive"
        if outcome=="failed" and profile in foresight.PROFILES:
            operand=failure_path(receipts,scope,result)
    elif event=="PostToolUse":
        if not edits:
            return
        action="edit"
    elif event=="Stop":
        action="stop"
    else:
        action="correction" if correction else goal or "start"
    def record(db, prepared, current, span=None):
        if db.execute("SELECT paused FROM meta").fetchone()[0]:
            return
        if linked and not valid_link(db,payload.get("linkedAt")):
            return
        project,key = ids(db,scope)
        def reference(item):
            path,meta,content=item
            return [token(project,path),token(project,meta,content)]
        refs=[reference(item) for item in prepared]
        actor = (token(project,"unassigned",host) if session=="unknown-session" else
                 token(project,host,session) if session else None)
        now=int(time.time())
        if event=="PreInvocation":
            if not prompt or host!="antigravity" or not actor or session=="unknown-session":
                return
            prior = db.execute("""SELECT 1 FROM streams WHERE scope=? AND actor=? AND seen BETWEEN ? AND ?
                AND json_extract(body,'$.closed')=0 AND json_extract(body,'$.request_seen')=1""",
                (key,actor,now-WINDOW,now)).fetchone()
            if prior:
                delivery(db,project,host,now,0,1)
                return
        accepted = rejected = 0
        if event=="Stop" and host=="hermes" and isinstance(payload.get("signals"),list):
            # An orphaned batch must not recreate a forgotten or closed turn.
            if not db.execute("""SELECT 1 FROM streams WHERE scope=? AND actor=? AND host=?
                    AND seen BETWEEN ? AND ? AND json_extract(body,'$.closed')=0""",
                    (key,actor,host,now-WINDOW,now)).fetchone():
                return
            for entry in payload["signals"][:16]:
                if (isinstance(entry,list) and len(entry)==2 and type(entry[0]) is int and
                        now-3600<=entry[0]<=now and entry[1] in ("search","inspect","attempt")):
                    if step(db,project,key,actor,host,entry[0],entry[1],None,[],[],[],"","") is not None:
                        accepted+=1
                        continue
                rejected+=1
        result=step(db,project,key,actor,host,now,action,goal,needs,refs,
             [token(project,p) for p in edits],outcome,profile,reference(current) if current else None,omit,declarations,
             origin="linked" if linked else "request" if prompt else "lifecycle" if event=="SessionStart" else None,
             request=request,restart=restart,target=token(project,operand) if eligible(operand) else None,
             window=dict(span,key=refs[0][0],digest=refs[0][1]) if span and refs else None)

        if event!="Stop":
            accepted+=int(result is not None)
            rejected+=int(result is None)
        if accepted or rejected:
            delivery(db,project,host,now,accepted,rejected)

    # Start, stop and check events usually require no repository I/O.
    if not paths and not edits:
        with store(home) as db:
            record(db,[],None)
        return
    with store(home) as db:
        if db.execute("SELECT paused FROM meta").fetchone()[0]:
            return
    # One tracked-index lookup per event. Never hold a DB lock across Git.
    single = edits if len(edits)==1 else []
    lines = {}
    for hint in hints[:3]:
        name,_,line = hint.rpartition(":")
        if line.isdecimal() and len(line)<=6:
            lines.setdefault(name,int(line))
    ranges = {}
    prepared=prepare(root,git,single+paths,limit=4 if single else 3,ranges=ranges,
                     lines=lines,skip=single[0] if single else None)
    current=prepared.pop(0) if prepared and prepared[0][0] in single else None
    prepared=prepared[:3]
    if edits or prepared:
        path=edits[0] if edits else prepared[0][0]
        profile=LANG.get(path.rsplit(".",1)[-1],"")
    with store(home) as db:
        record(db,prepared,current,ranges.get(prepared[0][0]) if prepared else None)


def stats(db,project,now):
    hosts,actions,issued = Counter(),Counter(),Counter()
    scored = {}
    influenced = 0
    for row in db.execute("SELECT * FROM episodes WHERE project=? AND seen BETWEEN ? AND ?",
                          (project,now-7*DAY,now)):
        hosts[row["host"]]+=1
        actions[row["action"]]+=1
        if row["exposed"]:
            influenced+=1
            continue
        observations=json.loads(row["scores"])
        observations.pop("v3",None)
        issued.update(observations.pop("issued",[]))
        for name,results in observations.items():
            counts = scored.setdefault(name,Counter())
            for hit,base,age in results:
                counts["evaluated"]+=1
                counts["hits"]+=hit
                if name in ("next","immediate"):
                    counts["repeat_hits"]+=base
                if hit:
                    counts["lead_seconds_total"]+=age
    return dict(hosts=hosts,actions=actions,exposed=influenced,issued=issued,scores=scored,
                patterns=db.execute("SELECT count(*) FROM patterns WHERE project=? AND seen BETWEEN ? AND ?",
                                    (project,now-90*DAY,now)).fetchone()[0])


def inspect(home,scope,root,git,option,mode):
    if excluded_store(home,root):
        return dict(mode="excluded",limit_bytes=CAP,automatic_promotion=False)
    if option == "research":
        from research import run
        result = run(home, scope, mode)
        result["limit_bytes"] = CAP
    else:
        result = report(home,scope,root,git,option,mode)
    rows=result.pop("_rows",None)
    if rows is not None:
        from calibration import analyze
        result.update(analyze(rows,option))
    result["storage_bytes"] = usage(Path(home)/"predict")
    return result


def report(home,scope,root,git,option,mode):
    now = int(time.time())
    with store(home) as db:
        project,key = ids(db,scope)
        if option in ("off","shadow"):
            if option=="off":
                db.execute("DELETE FROM streams")
            invalidate_links(db)
            db.execute("UPDATE meta SET paused=?",(option=="off",))
        if option=="forget":
            forget(db,project)
        paused=db.execute("SELECT paused FROM meta").fetchone()[0]
        result=dict(mode="off" if paused or mode=="off" else "shadow",limit_bytes=CAP)
        if option=="stats":
            result.update(stats(db,project,now),delivery=deliveries(db,project,now))
        if option in ("stats","readiness","preferences","replay"):
            if option!="preferences":
                result["pending_intents"]=db.execute("""SELECT count(*) FROM streams WHERE project=?
                    AND seen BETWEEN ? AND ? AND json_extract(body,'$.exposed')=0
                    AND json_extract(body,'$.follow.at') BETWEEN ? AND ?""",
                    (project,now-WINDOW,now,now-intentions.WINDOW,now)).fetchone()[0]
            result["_rows"]=list(db.execute("""SELECT rowid,* FROM episodes WHERE project=?
                AND seen BETWEEN ? AND ? ORDER BY rowid""",(project,now-7*DAY,now)))
        if option=="forget":
            result["forgotten"]=True
        if option not in ("preview","why") or result["mode"]=="off":
            return result
        row=db.execute("""SELECT * FROM streams WHERE scope=? AND seen BETWEEN ? AND ?
                       ORDER BY seen DESC,rowid DESC LIMIT 1""",(key,now-WINDOW,now)).fetchone()
        if not row:
            return dict(result,forecast={},reason="no recent event at this revision")
        data=json.loads(row["body"])
        data["exposed"]=True
        db.execute("UPDATE streams SET body=? WHERE scope=? AND actor=?",
                   (json.dumps(data),key,row["actor"]))
    age=now-row["seen"]
    active={k:v for k,v in data["picks"].items() if age<=HORIZONS[k][1]}
    result.update(host=row["host"],goal=data["goal"],age_seconds=age,forecast=active,
                  outstanding=data["gaps"],closed=data["closed"],profile_hint=data["profile"],
                  last_check=data["observed_check"],authority="observation only")
    result["branches"]=data.get("branches",[]) if age<=trajectories.SECONDS and not data["closed"] else []
    if option=="why":
        result.update(recent=data["seq"],suppressed=data.get("omit",[]),basis={k:data["why"][k] for k in set(active.values())})
    result["prepared"]=[]
    # A tool-only event may leave the prepared range as the only reference.
    refs=dict(data["refs"])
    window=data.get("shadow",{}).get("window") if option=="why" else None
    if window and 0<=now-window["at"]<=foresight.SECONDS:
        refs.setdefault(window["key"],window["digest"])
    else:
        window=None
    if age<=300 and refs:
        # Resolve opaque identifiers only for an explicit local preview.
        paths=[p for p in git("ls-files","-z").split("\0") if eligible(p) and token(project,p) in refs]
        for path,meta,content in prepare(root,git,paths):
            if refs.get(token(project,path))==token(project,meta,content):
                result["prepared"].append(path)
                if option=="why":
                    key=token(project,path)
                    if window and window["key"]==key and window["digest"]==refs[key]:
                        result["prepared_range"]=dict(path=path,line=window["line"],lines=window["lines"])
                        result.setdefault("origins",{})[path]="rank or companion test"
                        continue
                    rank=list(refs).index(key)
                    result.setdefault("origins",{})[path]="rank or companion test" if rank<data.get("direct",3) else "prior edits"
    return result
