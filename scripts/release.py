"""Build a private, reproducible ZIP from the reviewed HEAD, never the worktree."""
import hashlib
import io
import json
import tomllib
from pathlib import Path
import re
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
# Commit the new digest only after reviewing the path diff (docs/release.md).
MANIFEST = "3c9d06d019d168dddefcb3cbdcdadb0e42a154c1a1879b1216ca8527b97422bb"


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args], cwd=ROOT)


def inspect(name, data):
    # Synthetic redaction tests deliberately include two fictitious home paths.
    if name == "test/shared.test.mjs":
        data = data.replace(b"/Users/" + b"example/private", b"")
    if name == "test/test_learning.py":
        data = data.replace(b"/Users/" + b"demo/test", b"")
    if (str(Path.home()).encode() in data or
        re.search(rb"/(?:Users|home)/[A-Za-z0-9_.-]+/|-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----|(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{30,}|AKIA[A-Z0-9]{16}", data)):
        raise SystemExit(f"Review potential private data in {name}")


def version(files):
    crate = tomllib.loads(files["Cargo.toml"].decode())["package"]
    locked = tomllib.loads(files["Cargo.lock"].decode())["package"]
    v = crate["version"]
    if (not re.fullmatch(r"[0-9]+[.][0-9]+[.][0-9]+", v)
        or [p["version"] for p in locked if p["name"] == crate["name"]] != [v]
        or any(json.loads(files[name])["version"] != v for name in
               ("package.json", "integrations/antigravity/plugin.json", "plugins/umbra/plugin.json"))
        or f"version: {v}".encode() not in files["integrations/hermes/hermes-umbra/plugin.yaml"].splitlines()):
        raise SystemExit("Review release version mismatch")
    plugin = json.loads(files["plugins/umbra/plugin.json"])
    catalog = json.loads(files[".agents/plugins/marketplace.json"])
    entry, = catalog["plugins"]
    if (entry["name"] != plugin["name"] or plugin["name"] != "umbra"
            or entry["source"] != {"source": "local", "path": "./plugins/umbra"}
            or entry["policy"]["installation"] != "AVAILABLE"
            or set(plugin) != {"$schema", "name", "version", "description", "extensions"}
            or set(plugin["extensions"]) != {"com.openai"}
            or set(plugin["extensions"]["com.openai"]) != {"interface"}
            or not files["plugins/umbra/skills/umbra-setup/SKILL.md"].startswith(b"---\nname: umbra-setup\n")):
        raise SystemExit("Review Codex onboarding plugin and marketplace")
    return v


def build():
    tree = git("rev-parse", "--verify", "HEAD^{tree}").strip().decode()
    output = io.BytesIO()
    names = set()
    files = {}
    with zipfile.ZipFile(output, "w") as archive:
        for record in git("ls-tree", "-rz", tree).rstrip(b"\0").split(b"\0"):
            info, raw = record.split(b"\t", 1)
            mode, kind, blob = info.decode().split()
            name = raw.decode("ascii")
            if kind != "blob" or mode not in {"100644", "100755"} or name.lower() in names:
                raise SystemExit(f"Review unexpected entry {name!r}")
            executable = name in {"bin/umbra.mjs", "scripts/install.sh"}
            if (mode == "100755") != executable:
                raise SystemExit(f"Review executable mode for {name}")
            names.add(name.lower())
            data = git("cat-file", "blob", blob)
            data.decode("utf-8")
            if b"\0" in data:
                raise SystemExit(f"Review binary content in {name}")
            inspect(name, data)
            files[name] = data
            entry = zipfile.ZipInfo("umbra/" + name)
            entry.create_system = 3
            entry.external_attr = int(mode, 8) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    paths = "".join(n + "\n" for n in sorted(files))
    if hashlib.sha256(paths.encode()).hexdigest() != MANIFEST:
        raise SystemExit("Review changed distribution paths against docs/release.md")
    version(files)
    with zipfile.ZipFile(output) as check:
        if check.testzip() or any(check.read("umbra/" + n) != data for n, data in files.items()):
            raise SystemExit("Archive mismatch")
    return output.getvalue(), len(names)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Supply a new ZIP path outside the checkout")
    dest = Path(sys.argv[1]).resolve()
    if dest.is_relative_to(ROOT) or dest.suffix != ".zip":
        raise SystemExit("Choose a ZIP outside the checkout")
    data, count = build()
    with dest.open("xb") as stream:
        stream.write(data)
    print(count, "files", "SHA256", hashlib.sha256(data).hexdigest())
