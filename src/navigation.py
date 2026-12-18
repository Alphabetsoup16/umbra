"""On-demand tracked path inventory and lexical symbol candidates. No project imports."""
import collections
import json
import os
import re
import stat
import subprocess
import sys
import time

SOURCE = set("c cc cpp cxx h hh hpp hxx m mm metal swift py pyi js jsx ts tsx mjs cjs go rs java kt rb sh".split())
VISIBLE = SOURCE | set("ini toml cfg md txt cmake yaml yml".split())
EXCLUDE = re.compile(r"(?i)(?:^|/)(?:\.|node_modules/|vendor/|build/|dist/|generated/|target/|[^/]*(?:credentials|password|secret|private_key)|[^/]*\.(?:min|generated)\.)")
MAX_FILE = 512 * 1024
DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW


def read(root, path):
    directory = os.dup(root)
    try:
        *parents, name = path.split("/")
        for part in parents:
            child = os.open(part, DIR, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_size > MAX_FILE:
                return
            data = os.read(fd, MAX_FILE + 1)
            if len(data) == info.st_size and b"\0" not in data:
                return data.decode()
        finally:
            os.close(fd)
    except (OSError, UnicodeError):
        return
    finally:
        os.close(directory)


# Mask common strings and comments without changing line offsets.
STRINGS = '"(?:\\\\.|[^"\\\\\\n])*"|\'(?:\\\\.|[^\'\\\\\\n])*\''
C_MASK = re.compile(STRINGS + r"|//[^\n]*|/\*[\s\S]*?(?:\*/|\Z)|`[^`]*`")
PY_MASK = re.compile(r'"""[\s\S]*?"""|' + "'''[\\s\\S]*?'''|" + STRINGS + r"|#[^\n]*")
KINDS = ("definition", "call", "declaration", "reference")


def classify(before, after):
    if re.search(r"\b(?:def|class|struct|enum|interface|type|trait|fn|func|function|let|var|const|define)\s+$", before):
        return "definition"
    if not after.startswith("("):
        return "reference"
    if re.match(r"\([^;{}]*?\)\s*(?:const\s*)?(?:noexcept\s*)?(?:override\s*)?\{", after) and not re.search(r"\b(?:if|while|for)\b", before):
        return "definition"
    if re.fullmatch(r"\s*(?!return\b|throw\b)[\w:<>*&]+(?:\s+[\w:<>*&]+)*\s+[*&]*", before):
        return "declaration"
    return "call"


def run(mode, query, limit, scope, deadline=None):
    # Require the current directory itself to be a worktree root.
    def git(*args):
        return subprocess.check_output(["git", "-c", "core.fsmonitor=false", *args], timeout=4)
    if git("rev-parse", "--show-prefix").strip():
        raise ValueError("Expected a repository root")
    rank = None
    if mode in ("rank","similar"):
        from retrieval import Rank
        rank = Rank(query, mode=="similar")
    rows = git("ls-files", "--stage", "-z").split(b"\0")[:-1]
    paths = []
    for row in rows:
        meta, _, raw = row.partition(b"\t")
        path = raw.decode(errors="replace")
        ext = path.rsplit(".", 1)[-1].lower()
        if (meta.startswith((b"100644 ", b"100755 ")) and meta.endswith(b" 0")
                and ext in (SOURCE if rank or mode == "symbol" else VISIBLE)
                and re.fullmatch(r"[\w+@() /.-]{1,220}", path) and not EXCLUDE.search(path)
                and scope.lower() in path.lower()):
            paths.append(path)
    result = dict(tracked_entries=len(rows), eligible=len(paths))
    if mode == "map":
        groups = collections.Counter(p.split("/")[0] if "/" in p else "(root)" for p in paths)
        # Round-robin samples keep large early folders from crowding out other modules.
        buckets = collections.defaultdict(collections.deque)
        for p in paths:
            buckets[p.split("/")[0] if "/" in p else "(root)"].append(p)
        sample = []
        while len(sample) < min(limit, len(paths)):
            for name, _ in groups.most_common():
                if buckets[name]:
                    sample.append(buckets[name].popleft())
                    if len(sample) == limit:
                        break
        folders = collections.Counter(p.rpartition("/")[0] or "(root)" for p in paths)
        result.update(top_level=groups.most_common(12), busiest_dirs=folders.most_common(10),
                      paths=sorted(sample), truncated=len(paths)>limit,
                      scope="Tracked index paths only. Narrow by path substring. Verify current contents with repo_evidence.")
        return result
    pattern = re.compile(r"\b" + re.escape(query) + r"\b")
    counts = collections.Counter()
    hits = {k: [] for k in KINDS}
    size = scanned = skipped = 0
    skipped_paths = []
    root = os.open(".", DIR)
    try:
        if rank:
            paths.sort(key=lambda p: -len(rank.terms & rank.path_words(p)))
        for path in paths:
            if deadline and time.monotonic()>=deadline:
                break
            if scanned + skipped >= 4000 or size >= 32 * 1024 * 1024:
                break
            text = read(root, path)
            if text is None:
                skipped += 1
                if len(skipped_paths) < 4:
                    skipped_paths.append(path)
                continue
            scanned += 1
            size += len(text.encode())
            if rank and not rank.pattern.search(text):
                rank.add(path,"",classify)
                continue
            if not rank and query not in text:
                continue
            mask = PY_MASK if path.endswith((".py", ".pyi", ".sh", ".rb")) else C_MASK
            code = mask.sub(lambda m: " " + "\n" * m[0].count("\n"), text)
            if rank:
                rank.add(path,code,classify)
                continue
            start = 0
            line = 1
            for match in pattern.finditer(code):
                line += code.count("\n", start, match.start())
                start = match.end()
                before = code[max(0, match.start()-180):match.start()].split("\n")[-1]
                kind = classify(before, code[start:start+400].lstrip())
                counts[kind] += 1
                if len(hits[kind]) < limit:
                    hits[kind].append(dict(path=path, line=line, kind=kind))
    finally:
        os.close(root)
    result.update(scanned=scanned, skipped=skipped, skipped_examples=skipped_paths, partial=scanned<len(paths), counts=counts,
                  matches=[hit for k in KINDS for hit in hits[k]][:limit],
                  truncated=sum(counts.values())>limit,
                  scope="Lexical candidates only. Verify hits with repo_evidence. Skipped files exceed 512 KiB or failed safe text checks. Do not reopen them. Report gaps. No overload or dynamic dispatch resolution.")
    if rank:
        result.pop("counts")
        result.update(rank.finish(limit))
    return result


if __name__ == "__main__":
    mode, query, limit, scope = sys.argv[1:]
    print(json.dumps(run(mode, query, int(limit), scope)))
