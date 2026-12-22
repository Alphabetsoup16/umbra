"""One-shot adapters. Load only the local installed tools, never project modules."""
import importlib.util
import json
import os
from pathlib import Path
import pwd
import re
import runpy
import subprocess
import sys

HOME = Path(pwd.getpwuid(os.getuid()).pw_dir)
H = HOME / ".hermes"
PLUGINS = H / "profiles/mac/plugins"
ROOT = Path.cwd()
os.environ.update(HOME=str(HOME),HERMES_HOME=str(H/"profiles/mac"))
os.umask(0o077)


def notes(bundled=False):
    if bundled:
        module = Path(__file__).resolve().parents[1]/"integrations/hermes/hermes-umbra/lessons.py"
        Lessons = runpy.run_path(str(module))["Lessons"]
    else:
        from umbra_evidence.lessons import Lessons
    store = Lessons(HOME)
    store.base = Path(os.environ.get("UMBRA_HOME", HOME/".local/share/umbra"))/"lessons"
    return store


def evidence():
    name = "umbra_evidence"
    spec = importlib.util.spec_from_file_location(name, PLUGINS / "workspace-evidence/__init__.py")
    package = importlib.util.module_from_spec(spec)
    sys.modules[name] = package
    spec.loader.exec_module(package)
    return package


def papers(args):
    if not (len(args)==2 and args[0]=="search" or len(args) in (2,3) and args[0]=="read"):
        raise ValueError("Use papers search 'public topic' or papers read HTTPS_URL [page].")
    op, value = args[:2]
    if op=="read" and not value.lower().startswith("https://"):
        raise ValueError("Use an HTTPS document URL and separate physical page number.")
    if op=="search" and value.startswith(("/", "file:", "~/")):
        raise ValueError("Use a short, non-sensitive public topic only.")
    if not (PLUGINS/"public-web/__init__.py").is_file():
        raise ValueError("This command requires the optional Hermes public-web plugin.")
    if sys.flags.no_site:
        facts, = (H/"installs").glob("*/facts.json")
        runtime = Path(json.loads(facts.read_text())["packages"]["venv"]["environment"])
        if not runtime.is_relative_to(facts.parent/"environments") or runtime.resolve()!=runtime:
            raise ValueError("Unexpected Hermes runtime.")
        os.execv(runtime/"bin/python",[str(runtime/"bin/python"),"-IB",*([str(Path(__file__).resolve())] if "__file__" in globals() else ["-c",sys.orig_argv[sys.orig_argv.index("-c")+1]]),*sys.argv[1:]])
    sys.path.insert(0,str(H/"hermes-agent"))
    web = runpy.run_path(str(PLUGINS/"public-web/__init__.py"))
    api = web["research"]()
    if op=="search":
        topic = web["approved_phrase"](value,value)
        if not topic or web["_LOCAL_FILES"].search(topic) or re.search(
                r"(?i)\b(password|secret|token|bearer|credentials?|api key|private)\b|[a-z0-9_-]{36,}", topic):
            raise ValueError("Use a short, non-sensitive public topic only.")
        result = json.loads(api["papers"](topic))
        return result, 0 if result.get("success") else 1
    url = web["_public_url"](value)
    page = int(args[2]) if len(args)==3 else 1
    if not url or not 1<=page<=9999 or '#' in value:
        raise ValueError("Use an HTTPS document URL and separate physical page number.")
    result = api["fetch"](url,page)
    return result, 0 if result.get("content") else 1


def verify(pkg):
    from umbra_evidence.trials import Trials
    from umbra_evidence.workflows import Turn
    repo = next((key for key,entry in pkg.REPOS.items() if entry[0]==ROOT),None)
    if not repo:
        raise ValueError("Verifier requires an approved Hermes checkout. No fallback execution.")
    raw = sys.stdin.buffer.read(24001)
    if len(raw)>24000:
        raise ValueError("Request exceeds 24 KB.")
    data = json.loads(raw)
    if not isinstance(data,dict) or data.keys()-{"path","test","edits","contract","regression","test_class"}:
        raise ValueError("Expected path/test or edits/test with optional contract, regression and test_class.")
    if "test" not in data or not ("path" in data or "edits" in data):
        raise ValueError("Supply test and either path or edits.")
    # A fresh tracker runs isolated checks, then discards pending state. No apply command exists here.
    result = Trials(notes()).check("cli",Turn("cli",str(ROOT),private=True),repo,**data)
    candidate = bool(data.get("edits"))
    ok = result.get("status")=="awaiting_user" if candidate else (
        result.get("baseline",{}).get("status")=="passed" and "baseline_checks" in result
        and all(c.get("status")=="passed" for c in result["baseline_checks"]))
    report = {k:result[k] for k in ("test_results","runtime","baseline_checks","candidate_checks",
                "mutations","regression","runs","next") if k in result}
    if not candidate and "baseline_checks" in result:
        report.pop("next",None)
    report.update(scope="isolated candidate" if candidate else "tracked baseline",
                  checks_passed=ok,applied=False,reviewed=False)
    return report, 0 if ok else 1


def command(cmd,args):
    if cmd=="papers":
        return papers(args)
    if cmd=="learn" and len(args)==2:
        tag,text=args
        ident=notes(bundled=True).save(str(ROOT),"preference",text,"shared-"+tag,"shared-"+tag)
        if not ident:
            raise ValueError("Tip not stored.")
        return dict(saved=tag,id=ident),0
    if not (PLUGINS/"workspace-evidence/__init__.py").is_file():
        raise ValueError("This command requires the optional Hermes workspace-evidence plugin.")
    pkg=evidence()
    if cmd=="verify" and args==["--stdin"]:
        return verify(pkg)
    if cmd=="structure" and len(args) in (2,3):
        # A process-local alias only for read-only navigation. Never use for verification.
        pkg.REPOS["current"]=(ROOT,None,())
        # The plugin binds repo_map to a copy of REPOS at import time.
        # Give only navigation the same checkout as the source reader.
        pkg.repo_map=pkg.adapter.Client({"current":ROOT}).repo_map
        return pkg.structure("current",*args),0
    raise ValueError("Check umbra "+cmd+" --help.")


if __name__=="__main__":
    try:
        payload, status=command(sys.argv[1],sys.argv[2:])
        print(json.dumps(payload,ensure_ascii=True))
        sys.exit(status)
    except (ValueError,TypeError,OSError,ImportError,KeyError,subprocess.SubprocessError,RuntimeError) as error:
        print(json.dumps({"error":str(error)[:250] if type(error) is ValueError else "Operation unavailable. Check input and installation."}))
        sys.exit(2)
