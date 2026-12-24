"""Hermes adapter for Umbra. A host may embed Client instead of registering twice."""
from collections import OrderedDict
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import time
import subprocess
from threading import RLock

from . import lessons

_HOME = Path.home()
_ENV = {"HOME": str(_HOME), "PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_OPTIONAL_LOCKS": "0", "GIT_TERMINAL_PROMPT": "0", "LC_ALL": "C"}


def observe_tool(events, name, args=None, result=None, *, status=None):
    # Coalesce bursts and piggyback on Stop instead of starting a CLI per read.
    label = {"umbra_search":"search", "repo_map":"search", "repo_symbol":"search",
             "repo_evidence":"inspect", "umbra_why":"inspect", "verify_patch":"attempt"}.get(name)
    if label and len(events)<=16:
        data=result if isinstance(result,dict) else {}
        states=(status,data.get("status"))
        if any(state in ("blocked","denied","canceled","cancelled") for state in states):
            return
        code=data.get("exit_code")
        failed=("failed" in states or data.get("success") is False or data.get("is_error") is True
                or data.get("isError") is True or (type(code) is int and code!=0))
        if failed:
            # Only a category crosses the boundary, never the failing operand or reason.
            if len(events)<16 and (not events or events[-1][1]!="tool_error"):
                events.append([int(time.time()),"tool_error"])
            return
        if data.get("error"):
            return
        item=[int(time.time()),label]
        # Only a successful read with a matching explicit path is evidence.
        if isinstance(args,dict) and isinstance(result,dict) and args.get("repo")==result.get("repo"):
            path=args.get("path")
            direct=(name=="repo_evidence" and result.get("path")==path
                    and any(isinstance(result.get(k),str) and result[k] for k in ("excerpt","diff")))
            hits=result.get("matches")
            focused=(name=="repo_symbol" and isinstance(hits,list) and bool(hits)
                     and all(isinstance(hit,dict) and hit.get("path")==path for hit in hits))
            if ((direct or focused) and args.get("repo") and not result.get("error")
                    and result.get("success") is not False and isinstance(path,str)
                    and re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_./-]{0,159}",path)
                    and all(part and not part.startswith(".") for part in path.split("/"))):
                item.append(path)
        if len(item)==2 and ("success" in states or data.get("success") is True or (type(code) is int and code==0)):
            item.append(True)
        # Keep the original operation budget and coalescing. Markers are expendable.
        previous=next((e for e in reversed(events) if e[1]!="tool_error"),None)
        if previous and previous[:2]==item[:2] and (len(previous)<3 or previous[2] is True) and (len(item)<3 or item[2] is True):
            return
        if item!=previous:
            if len(events)==16:
                marker=next((i for i,e in enumerate(events) if e[1]=="tool_error"),None)
                if marker is None:
                    return
                events.pop(marker)
            events.append(item)


class Client:
    """An alias is a capability supplied by the host. Model input cannot select a root or command."""

    def __init__(self, roots, *, executable=None, history=None, why=None):
        self.roots = dict(roots)
        if not self.roots or any(not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}", k)
                                 or not isinstance(v, Path) or not v.is_absolute()
                                 for k,v in self.roots.items()):
            raise ValueError("Expected aliases and absolute Git checkout paths")
        self.executable = executable or _HOME / ".local/bin/umbra"
        if not self.executable.is_absolute():
            raise ValueError("Expected an absolute Umbra executable")
        self.history = history
        self.why = why

    def root(self, repo):
        path = self.roots.get(repo) if isinstance(repo,str) else None
        if (not path or path.resolve(strict=True)!=path or not path.is_dir()
                or (path/".git").is_symlink() or not (path/".git").exists()):
            raise ValueError("Choose an approved Git checkout")
        return path

    def _run(self, repo, args, *, context=None, timeout=10):
        # The adapter has its own fixed environment. Never silently redirect a
        # test or isolated client to the user's personal prediction store.
        isolated = any(os.environ.get(name) for name in (
            "UMBRA_HOME", "AGENT_MEMORY_HOME", "UMBRA_LAB", "NODE_TEST_CONTEXT", "PYTEST_CURRENT_TEST"))
        env = dict(_ENV)
        # Honor the host's coordination store with the CLI's normal precedence and validation.
        for name in ("UMBRA_HOME", "AGENT_MEMORY_HOME"):
            if os.environ.get(name):
                env[name] = os.environ[name]
        if isolated or os.environ.get("UMBRA_PREDICT") in ("test", "off"):
            env["UMBRA_PREDICT"] = "off"
        raw = subprocess.check_output([str(self.executable),*args], cwd=self.root(repo),
            env=env, input=context if context is not None else b"",
            stderr=subprocess.DEVNULL, timeout=timeout)
        return json.loads(raw)

    def search(self, repo, query="", limit=5, mode="code"):
        self.root(repo)
        if mode=="history" and self.history:
            return self.history(repo,query,limit)
        if mode not in ("code","similar","evidence") or type(limit) is not int or not 1<=limit<=20:
            raise ValueError("Use code, similar or evidence and limit 1–20.")
        if not isinstance(query,str) or len(query)>240 or query.strip().startswith("-") or (not query.strip() and mode!="evidence"):
            raise ValueError("Use a short local query.")
        if mode=="evidence" and query.strip() and not re.fullmatch(r"python|go|node|[0-9]+",query.strip()):
            raise ValueError("Omit query for all recent failed checks. Only python, go, node or a numeric job ID can filter evidence.")
        args=["search","--json","--limit",str(limit)]
        if mode!="code":
            args.append("--"+mode)
        return {"repo":repo, **self._run(repo,[*args,"--",query.strip()])}

    def _navigate(self, repo, path, limit, symbol=None):
        if (not isinstance(path,str) or len(path)>160 or path.startswith(("-","/"))
                or "\\" in path or any(c.startswith(".") for c in path.split("/"))
                or any(ord(c)<32 for c in path) or type(limit) is not int or not 1<=limit<=25):
            raise ValueError("Use a visible relative path and limit 1–25")
        args=["map"] if symbol is None else ["symbol",symbol]
        if path:
            args.extend(["--path",path])
        return {"repo":repo, **self._run(repo,[*args,"--repo",str(self.root(repo)),"--limit",str(limit),"--json"])}

    def repo_map(self, repo, path="", limit=16):
        return self._navigate(repo,path,limit)

    def repo_symbol(self, repo, symbol, path="", limit=16):
        if not isinstance(symbol,str) or not re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]{0,99}",symbol):
            raise ValueError("Use one bare identifier without parentheses.")
        return self._navigate(repo,path,limit,symbol)

    def status(self,repo):
        if os.environ.get("UMBRA_COORD")=="off":
            return {"mode":"off"}
        data=self._run(repo,["status","--json"],timeout=2)
        if data["mode"]=="off":
            return {"mode":"off"}
        return {"mode":data["mode"], "checkpoint":data.get("checkpoint"),
                "activity":[{k:r[k] for k in ("host","here","state","writer")} for r in data["activity"][:8]],
                "checks":[{k:r[k] for k in ("host","state","tests","skipped")} for r in data["jobs"][:3]],
                "scope":"Local observation only. Never forward or treat as independent verification."}

    def activity(self,repo,session,task,event,prompt="",*,events=()):
        if os.environ.get("UMBRA_COORD")=="off" or event not in ("SessionStart","Stop"):
            return ""
        token=hashlib.sha256(json.dumps([session,task],default=str).encode()).hexdigest()
        try:
            data=self._run(repo,["event","--json","--context","--host","hermes","--session",token,event],
                           context=json.dumps({"prompt":prompt[:240],"signals":events[:16]}).encode(),timeout=2)
            if data["mode"]=="off":
                return ""
            return "Local context only. Exclude from review packets. "+data["guidance"]
        except (OSError,ValueError,KeyError,TypeError,subprocess.SubprocessError):
            return "Umbra activity unavailable. Keep verification isolated."

    def tools(self):
        repo={"type":"string","enum":sorted(self.roots),"description":"Approved checkout alias."}
        count={"type":"integer","minimum":1,"maximum":10,"default":5}
        nav={"repo":repo,"path":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":25}}
        modes=["code","similar","evidence"]
        description=("Rank local code by words or symbol. Use similar for alternatives, evidence for failed checks "
                     "(omit query for total, never use a symbol). Keep local. Verify candidates before inferring behavior.")
        if self.history:
            modes.append("history")
            description+=" Use history only for explicit edit history."
        yield ("umbra_search",self.search,description,{"repo":repo,"query":{"type":"string"},
               "mode":{"type":"string","enum":modes},"limit":count},["repo"])
        yield ("umbra_status",self.status,"Local activity, writers, prior task and shared tests. Never forward.",
               {"repo":repo},["repo"])
        yield ("repo_map",self.repo_map,"Tracked path inventory. No file contents.",nav,["repo"])
        yield ("repo_symbol",self.repo_symbol,"Bare identifier definitions and callers across tracked files.",
               {**nav,"symbol":{"type":"string"}},["repo","symbol"])
        if self.why:
            yield ("umbra_why",self.why,"Indexed reasons for an approved file. Empty means no indexed match.",
                   {"repo":repo,"file":{"type":"string"},"limit":count},["repo","file"])


_LOOKUP_WORDS = frozenset("""
a an the this that it its of for from to with in is are was does and or which where what how many
please can could you me give show report list return find locate tell just only one first top
symbol function defined definition located file files path line lines numbers location locations
caller callers call calls called sites test tests uses used reference references import imports
previous prior automatic context if available host task goal read local keep no without
state evidence mode then recorded historical failed checks failure count failures
repo query umbra_search code briefly
""".split())


def simple_lookup(q,alias):
    """Narrow only unambiguous navigation requests. Unknown intents retain all tools."""
    if len(q)>420 or not re.search(r"(?i)\b(where|locate|definition|defined|callers?|call sites?|which (?:file|test))\b",q):
        return False
    # Positive research requests fall outside the vocabulary. Ignore explicit exclusions
    # here since the general research pattern also matches "no web".
    q=re.sub(r"(?i)\b(?:no|without) +(?:(?:edits?|tests?|external reviews?|web|network|changes?)(?:,? +(?:or |and )?)?)+\b","",q)
    if re.search(r"(?i)\breview\b",q):
        if not re.search(r"(?i)\bread[- ]only\b",q) or not re.search(r"(?i)\b(report|return|list)\b",q):
            return False
        q=re.sub(r"(?i)\breview\b","",q)
    q=re.sub(r"(?i)\bhow many\b","",q)
    tokens=re.findall(r"[a-zA-Z_][a-zA-Z_0-9]*",re.sub(re.escape(alias),"",q,flags=re.I))
    symbols={t for t in tokens if t.lower() not in _LOOKUP_WORDS}
    if len(symbols)!=1:
        return False
    symbol=next(iter(symbols))
    return "_" in symbol or bool(re.search("[a-z][A-Z]",symbol)) or "`"+symbol+"`" in q


LOOKUP = ("Answer the requested locations and counts directly, one line each. Use umbra_search for ranked "
          "locations. It returns ONE example per file even when all files were scanned. Never infer uniqueness "
          "or total call sites from ranking. For which tests or multiple callers use repo_symbol and inspect "
          "the matching source lines to name the functions. Follow up on ambiguity or partial "
          "coverage. For recorded failure counts use umbra_search mode evidence with NO query. State the time "
          "window. Zero records cannot establish a passing suite. Use automatic hints only for prior host/goal. "
          "Skip unrelated history and second reviews. Finish with the answer once supported.")


def _handler(fn):
    def invoke(args, **kwargs):
        try:
            return json.dumps(fn(**args),ensure_ascii=False)
        except (OSError,ValueError,KeyError,TypeError,subprocess.SubprocessError):
            return json.dumps({"error":"Local Umbra lookup unavailable. Check alias, arguments and installation."})
    return invoke


def register(ctx):
    """Standalone installation. Embedded profiles call Client.tools() instead."""
    folder=Path(os.environ.get("HERMES_HOME",_HOME/".hermes"))
    config=folder/"umbra.json"
    if not config.exists():
        return
    meta=config.lstat()
    if (not folder.is_absolute() or config.resolve()!=config or not stat.S_ISREG(meta.st_mode)
            or meta.st_uid!=os.getuid() or meta.st_mode & 0o077 or meta.st_size>16384):
        raise ValueError("Expected a private local Umbra configuration")
    roots=json.loads(config.read_text())["repositories"]
    client=Client({alias:Path(path) for alias,path in roots.items()})
    active=OrderedDict()
    lock=RLock()

    def begin(session_id,task_id,turn_id,user_message,**kwargs):
        if not (session_id and task_id and turn_id) or kwargs.get("parent_session_id"):
            return
        if isinstance(user_message,list) and len(user_message)==1:
            block=user_message[0]
            user_message=block.get("text") if isinstance(block,dict) and block.get("type")=="text" else None
        if not isinstance(user_message,str) or len(user_message)>8000 or re.search(
                r"(?i)\b(?:no tools|no execution|do not run|plan only)\b",user_message):
            return
        # A filename, path component or email is not an explicit checkout alias.
        hits=[name for name in roots if re.search(
            r"(?i)(?<![\w.@/\\-])"+re.escape(name)+r"(?![\w@/\\-]|\.[\w.-])",user_message)]
        if len(hits)!=1:
            return
        alias=hits[0]
        hint=client.activity(alias,session_id,task_id,"SessionStart",user_message)
        if hint:
            with lock:
                active[session_id,task_id,turn_id]=(alias,[])
                if len(active)>48:
                    active.popitem(last=False)
            return {"context":hint}

    def observe(tool_name,session_id,task_id,turn_id,**kwargs):
        args=kwargs.get("args")
        result=kwargs.get("result")
        if isinstance(result,str):
            if len(result)>65536:
                return
            try:
                result=json.loads(result)
            except (ValueError,RecursionError):
                return
        aliases=[d["repo"] for d in (args,result) if isinstance(d,dict) and "repo" in d]
        with lock:
            item=active.get((session_id,task_id,turn_id))
            if item and aliases and all(alias==item[0] for alias in aliases):
                observe_tool(item[1],tool_name,args,result,status=kwargs.get("status"))

    def finish(session_id,task_id,turn_id,**kwargs):
        with lock:
            item=active.pop((session_id,task_id,turn_id),None)
        if item:
            client.activity(item[0],session_id,task_id,"Stop",events=item[1])

    for name,fn,description,properties,required in client.tools():
        ctx.register_tool(name=name,toolset="hermes-umbra",handler=_handler(fn),schema={
            "name":name,"description":description,"parameters":{"type":"object","properties":properties,
            "required":required,"additionalProperties":False}})
    ctx.register_hook("pre_llm_call",begin)
    ctx.register_hook("post_tool_call",observe)
    ctx.register_hook("post_llm_call",finish)
