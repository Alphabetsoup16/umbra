"""Opt-in Hermes scratch storage. Host supplies an existing root and a trusted thread ID."""
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import time

MAX_FILES = 32
MAX_BYTES = 32768
TTL = 86400
_DIR = os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW
_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]{0,62}(?:\.[A-Za-z0-9_-]{1,16}){0,3}")
_SLOT = re.compile(r"tmp-[0-9a-f]{32}")


def _check(info, device):
    if (info.st_dev != device or info.st_uid != os.getuid() or info.st_mode & 0o077):
        raise ValueError("Unexpected scratch permissions, owner or volume.")


@contextmanager
def _directory(parent, name, create=False):
    if create:
        try:
            os.mkdir(name, 0o700, dir_fd=parent)
        except FileExistsError:
            pass
    fd = os.open(name, _DIR, dir_fd=parent)
    try:
        _check(os.fstat(fd), os.fstat(parent).st_dev)
        yield fd
    finally:
        os.close(fd)


@contextmanager
def _store(root):
    if not root.is_absolute() or ".." in root.parts or root == Path("/"):
        raise ValueError("Expected an absolute workspace root.")
    fd = os.open("/", _DIR)
    try:
        for part in root.parts[1:]:
            child = os.open(part, _DIR, dir_fd=fd)
            os.close(fd)
            fd = child
        info = os.fstat(fd)
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise ValueError("Unsafe workspace root.")
        with _directory(fd, "runtime", True) as runtime, _directory(runtime, "scratch", True) as store:
            fcntl.flock(store, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield store
    finally:
        os.close(fd)


def _read(fd, name):
    source = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
    try:
        info = os.fstat(source)
        _check(info, os.fstat(fd).st_dev)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > MAX_BYTES:
            raise ValueError("Expected a small private regular file.")
        data = os.read(source, MAX_BYTES+1)
        if len(data) != info.st_size:
            raise ValueError("File changed while reading.")
        return data
    finally:
        os.close(source)


def _atomic(fd, name, data, replace):
    tmp = ".write-"+secrets.token_hex(12)
    out = os.open(tmp, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600, dir_fd=fd)
    try:
        with os.fdopen(out,"wb") as stream:
            stream.write(data)
        if replace:
            os.replace(tmp, name, src_dir_fd=fd, dst_dir_fd=fd)
        else:
            os.link(tmp, name, src_dir_fd=fd, dst_dir_fd=fd, follow_symlinks=False)
    finally:
        try:
            os.unlink(tmp, dir_fd=fd)
        except FileNotFoundError:
            pass


def _digest(data):
    return hashlib.sha256(data).hexdigest()


def _files(store, slot):
    state = json.loads(_read(store, "."+slot))
    if (not isinstance(state, dict) or len(state)>MAX_FILES or
            any(not _NAME.fullmatch(k) or not isinstance(v,str) or not re.fullmatch("[0-9a-f]{64}",v)
                for k,v in state.items())):
        raise ValueError("Invalid workspace manifest.")
    return state


def _verified(fd, name, files):
    data = _read(fd,name)
    if _digest(data) != files[name]:
        raise ValueError("This file changed outside Umbra. Left untouched.")
    return data


def _remove(store, slot):
    files = _files(store, slot)
    with _directory(store,slot) as fd:
        if set(os.listdir(fd)) != set(files):
            raise ValueError("Unexpected workspace contents. Left untouched.")
        for name in files:
            _verified(fd,name,files)
        for name in files:
            os.unlink(name,dir_fd=fd)
    os.rmdir(slot,dir_fd=store)
    os.unlink("."+slot,dir_fd=store)


def _expire(store):
    cutoff = time.time()-TTL
    for name in os.listdir(store):
        if name.startswith(".") and _SLOT.fullmatch(name[1:]):
            try:
                if os.stat(name,dir_fd=store,follow_symlinks=False).st_mtime < cutoff:
                    _remove(store,name[1:])
            except (OSError,ValueError,RecursionError):
                continue  # Unknown or user-modified data is never recursively deleted.


def workspace(root, session, *, action, name=None, content=None):
    """No shell, user-selected directory or arbitrary file operations."""
    if not isinstance(session,str) or not session.strip():
        raise ValueError("Missing trusted session.")
    if action not in ("create","list","read","write","cleanup"):
        raise ValueError("Unknown workspace action.")
    if action in ("read","write"):
        if not isinstance(name,str) or not _NAME.fullmatch(name):
            raise ValueError("Use a single visible filename without directories.")
    elif name is not None:
        raise ValueError("Unexpected filename.")
    if action == "write":
        if not isinstance(content,str) or "\0" in content or len(content.encode())>MAX_BYTES:
            raise ValueError("Use UTF-8 text up to 32 KiB.")
    elif content is not None:
        raise ValueError("Unexpected content.")
    slot = "tmp-"+_digest(session.encode())[:32]
    path = root/"runtime"/"scratch"/slot
    with _store(root) as store:
        _expire(store)
        created = False
        if "."+slot not in os.listdir(store):
            if action not in ("create","write"):
                return {"exists":False}
            if len(os.listdir(store))>=128:
                raise ValueError("Scratch store is full.")
            os.mkdir(slot,0o700,dir_fd=store)
            _atomic(store,"."+slot,b"{}",False)
            created = True
        if action=="cleanup":
            _remove(store,slot)
            return {"exists":False,"removed":True}
        files = _files(store,slot)
        result = {"directory":str(path),"created":created,"exists":True,"idle_hours":24}
        with _directory(store,slot) as fd:
            if action=="write":
                if name not in files and len(files)>=MAX_FILES:
                    raise ValueError("Workspace file limit reached.")
                if name in files:
                    _verified(fd,name,files)
                data = content.encode()
                _atomic(fd,name,data,name in files)
                files[name] = _digest(data)
                _atomic(store,"."+slot,json.dumps(files).encode(),True)
                result.update(written=name,bytes=len(_verified(fd,name,files)),sha256=files[name])
            elif action=="read":
                if name not in files:
                    raise ValueError("File is not managed by this thread.")
                result.update(name=name,content=_verified(fd,name,files).decode(),sha256=files[name])
            result["managed_files"] = sorted(files)
            os.utime("."+slot,dir_fd=store,follow_symlinks=False)
        return result
