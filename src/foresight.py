"""Bounded, silent preparation and prequential check-risk evaluation."""
from collections import Counter
import time

MAX_BYTES, MAX_LINES, MAX_START = 4096, 32, 4096
SECONDS, STEPS = 300, 8
LEAD = 5
PROFILES = ("python","node","go")


def span(data, line):
    """Index one window in an already validated blob. Never retain text."""
    start = time.monotonic_ns()
    if not data or not 1 <= line <= MAX_START:
        return
    # Limit scanning to 64 KiB even for a late match in a large file.
    offset = 0
    for _ in range(line-1):
        end = data.find(b"\n",offset,65536)
        if end < 0:
            return
        offset = end+1
    end = offset
    count = 0
    limit = min(len(data),offset+MAX_BYTES)
    while count < MAX_LINES and end < limit:
        nl = data.find(b"\n",end,limit)
        if nl < 0 and limit < len(data):
            break
        end = nl+1 if nl>=0 else limit
        count += 1
    if count:
        return dict(line=line,lines=count,size=end-offset,us=(time.monotonic_ns()-start)//1000)


def forecast(db,project,host,goal,profile,now,decay):
    """Compare pooled and objective-specific rates from strictly prior checks."""
    weights = Counter()
    rows = db.execute("""SELECT goal,action,weight,seen FROM patterns
        WHERE project=? AND host=? AND goal IN ('*',?) AND context=?
        AND seen BETWEEN ? AND ?""",(project,host,goal,"risk:"+profile,now-90*86400,now))
    for kind,label,weight,seen in rows:
        weights[kind,label] = weight*decay(seen,now)

    def rate(key):
        failed = weights[key,"failed"]
        n = failed + weights[key,"passed"]
        return round((failed+1)/(n+2),4) if n>=5 else None

    base, specific = rate("*"),rate(goal)
    paired, gain = weights[goal,"paired"],weights[goal,"gain"]
    selected = "specific" if (specific is not None and base is not None and
                               paired>=7.5 and gain>.02*paired) else "base"
    pick = specific if selected=="specific" else base
    return dict(at=now,profile=profile,goal=goal,base=base,specific=specific,
                selected=selected,warn=pick is not None and pick>=.6,steps=0)


def update(db,project,host,goal,profile,now,decay,values):
    """Bound historical mass to react to change without saturating either outcome."""
    key = (project,host,goal,"risk:"+profile)
    old = {label:weight*decay(seen,now) for label,weight,seen in db.execute(
        """SELECT action,weight,seen FROM patterns WHERE project=? AND host=?
           AND goal=? AND context=? AND seen BETWEEN ? AND ?""",(*key,now-90*86400,now))}
    db.executemany("INSERT OR REPLACE INTO patterns VALUES(?,?,?,?,?,?,?)",
                   [(*key,label,now,old.get(label,0)*.95+value) for label,value in values.items()])


def settle(db,project,host,risk,profile,outcome,now,decay):
    if profile!=risk["profile"] or outcome not in ("passed","failed"):
        return
    base, specific = risk["base"],risk["specific"]
    failed = int(outcome=="failed")
    values = dict(failed=failed,passed=1-failed)
    update(db,project,host,"*",profile,now,decay,values)
    if None not in (base,specific):
        values.update(paired=1,gain=(base-failed)**2-(specific-failed)**2)
    update(db,project,host,risk["goal"],profile,now,decay,values)
    return dict(steps=risk["steps"],failed=failed,delay=now-risk["at"],warn=risk["warn"],
                selected=risk["selected"],base=base,specific=specific)


def advance(db,project,host,now,state,action,goal,profile,outcome,edits,eligible,window,decay):
    """One outstanding window and risk per stream. Never grade across a reset."""
    record = {}
    pending = {}
    for name in ("risk","window"):
        item = state.get("shadow",{}).get(name)
        if item and 0<=now-item["at"]<=SECONDS and item["steps"]<STEPS:
            pending[name] = dict(item,steps=item["steps"]+1)
    if action=="edit":
        old = pending.pop("window",None)
        if old:
            record["match"]=dict(steps=old["steps"],hit=old["key"] in edits,delay=now-old["at"])
        pending.pop("risk",None)
    elif action=="check" and "risk" in pending:
        result = settle(db,project,host,pending.pop("risk"),profile,outcome,now,decay)
        if result:
            record["check"] = result
    if eligible and profile in PROFILES:
        risk = forecast(db,project,host,goal,profile,now,decay)
        pending["risk"] = risk
        record["issued"] = risk["warn"]
    if window:
        pending["window"] = dict(window,at=now,steps=0)
        record["prepared"] = [window["size"],window["us"]]
    return pending,record


def summary(events):
    from statistics import median
    records = [e["experiment"] for e in events if "experiment" in e]
    costs = [r["prepared"] for r in records if "prepared" in r]
    # A rolling window can retain a resolution after its issue row expired.
    matches = []
    checks = []
    for e in events:
        r = e.get("experiment",{})
        for key,issued,group in (("match","prepared",matches),("check","issued",checks)):
            if key in r and e["position"]>=r[key]["steps"]:
                origin = e["line"][e["position"]-r[key]["steps"]]
                if issued in origin.get("experiment",{}):
                    group.append(r[key])
    hits = [m["delay"] for m in matches if m["hit"]]
    paired = [c for c in checks if None not in (c["base"],c["specific"])]
    def brier(policy):
        if paired:
            return round(sum((c[c["selected"] if policy=="adaptive" else policy]-c["failed"])**2
                             for c in paired)/len(paired),4)
    eligible = [c for c in checks if c["base"] is not None]
    warned = [c for c in eligible if c["warn"]]
    leads = [c["delay"] for c in warned if c["failed"]]
    return dict(
        preparation=dict(issued=len(costs),indexed_bytes=sum(b for b,_ in costs),
                         indexing_us=sum(t for _,t in costs),matched=len(hits),
                         different_target=len(matches)-len(hits),ungraded=len(costs)-len(matches),
                         median_lead_seconds=median(hits) if hits else None,
                         tokens_saved=None,time_saved=None),
        risk=dict(issued=sum("issued" in r for r in records),graded=len(checks),
                  cold=sum(c["base"] is None for c in checks),paired=len(paired),
                  selected=Counter(c["selected"] for c in paired),
                  brier={k:brier(k) for k in ("base","specific","adaptive")}),
        simulation=dict(required_lead_seconds=LEAD,alerts=len(warned),
                        timely=sum(t>=LEAD for t in leads),late=sum(t<LEAD for t in leads),
                        false_alarms=len(warned)-len(leads),
                        unwarned_failures=sum(c["failed"] for c in eligible)-len(leads),
                        sent=0,prevented_failures=None))
