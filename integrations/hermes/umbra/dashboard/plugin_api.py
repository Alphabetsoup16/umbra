"""One authenticated, read-only endpoint. Only the native CLI interprets Umbra data."""
import json
import os
from pathlib import Path
import pwd
import subprocess
from threading import Lock

from fastapi import APIRouter, HTTPException, Request, Response

router = APIRouter()
# Hermes can remap HOME in its worker. Never resolve programs from a project or PATH.
ACCOUNT = Path(pwd.getpwuid(os.getuid()).pw_dir).resolve()
PROFILE = Path(__file__).resolve().parents[3]
BUSY = Lock()


def executable():
    for path in (ACCOUNT / ".local/lib/umbra/umbra-native", Path("/opt/homebrew/bin/umbra"),
                 Path("/usr/local/bin/umbra")):
        if not path.exists():
            continue
        target = path.resolve(strict=True)
        if path.is_relative_to(ACCOUNT) and target != path:
            continue
        if not path.is_relative_to(ACCOUNT) and not target.is_relative_to(path.parent.parent):
            continue
        if not target.is_file() or not os.access(target, os.X_OK):
            continue
        if all((st := item.stat()).st_uid in (0, os.getuid()) and not st.st_mode & 0o022
               for item in (target, *target.parents)):
            return target
    raise FileNotFoundError("Install Umbra")


def snapshot():
    run = subprocess.run([executable(), "predict", "--dashboard", "--json"], cwd=ACCOUNT,
                         env={"HOME": str(ACCOUNT), "PATH": "/usr/bin:/bin"},
                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                         stderr=subprocess.DEVNULL, check=True, timeout=3)
    if len(run.stdout) > 65536:
        raise ValueError("oversized report")
    data = json.loads(run.stdout)
    if not isinstance(data, dict) or data.get("schema") != 1 or not isinstance(data.get("agents"), dict):
        raise ValueError("incompatible report")
    return data


@router.get("/snapshot")
def read(request: Request, response: Response):
    from hermes_constants import get_hermes_home
    response.headers["Cache-Control"] = "no-store"
    if (not request.client or request.client.host not in ("127.0.0.1", "::1", "localhost")
            or Path(get_hermes_home()).resolve() != PROFILE):
        raise HTTPException(403, "Local plugin profile required")
    if not BUSY.acquire(blocking=False):
        raise HTTPException(503, "Refresh already in progress")
    try:
        return snapshot()
    except (OSError, ValueError, subprocess.SubprocessError, RecursionError):
        raise HTTPException(503, "Check Umbra installation and dashboard support") from None
    finally:
        BUSY.release()
