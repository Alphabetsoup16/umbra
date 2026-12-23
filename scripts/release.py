"""Build a compact, reproducible ZIP from the reviewed HEAD, never the worktree."""
import hashlib
import io
import os
import json
import tomllib
from pathlib import Path
import re
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
# Commit the new digest only after reviewing the path diff (docs/release.md).
MANIFEST = "ee7123730dd2ab6ce061d3dc889cc6ab974ddde7cfbb2f9e73b134a2344c12b0"


ENGINE = "src/predict/learning/engine/"
ADAPTER = ENGINE + "extension.rs"
WEIGHTS = ENGINE + "weights.rs"
APPROVED = {
    WEIGHTS: "cbb3f193b34719d69ae7a3b516faa6cab36c8cd2e8fc18566e202e8f207674f1",
    ADAPTER: "82d708621fa2d99a8832f06551734bde16e10d951074c3dc56a85da52186c587",
}


def manifest(paths):
    return hashlib.sha256("".join(p + "\n" for p in sorted(paths)).encode()).hexdigest()


def distribution(tree):
    if manifest(tree) != MANIFEST:
        raise SystemExit("Review changed distribution paths against docs/release.md")
    return tree


def git(*args, input=None):
    return subprocess.check_output(["git", "--no-replace-objects", *args], cwd=ROOT, input=input)


def blobs(entries):
    # Keep the original sorted ZIP order and verify every response against the pinned tree.
    request = "".join(blob + "\n" for _, (_, blob) in entries)
    stream = io.BytesIO(git("cat-file", "--batch", input=request.encode("ascii")))
    for name, (mode, blob) in entries:
        header = stream.readline().split()
        if len(header) != 3 or header[:2] != [blob.encode(), b"blob"] or not header[2].isdigit():
            raise SystemExit(f"Unexpected Git object for {name}")
        size = int(header[2])
        data = stream.read(size)
        if len(data) != size or stream.read(1) != b"\n":
            raise SystemExit(f"Incomplete Git object for {name}")
        yield name, mode, data
    if stream.read(1):
        raise SystemExit("Unexpected extra Git output")


def inspect(name, data):
    if name in APPROVED and hashlib.sha256(data).hexdigest() != APPROVED[name]:
        raise SystemExit(f"Unapproved model component in {name}")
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
               ("package.json", "integrations/antigravity/plugin.json", "plugins/umbra/plugin.json",
                            "integrations/hermes/umbra/dashboard/manifest.json"))
        or any([line for line in files[f"integrations/hermes/{plugin}/plugin.yaml"].splitlines()
                if line.startswith(b"version:")] != [f"version: {v}".encode()]
               for plugin in ("hermes-umbra", "umbra"))):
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


def inventory(root):
    # Compare committed modes and object IDs only. Never copy peer files.
    raw = subprocess.check_output(["git", "--no-replace-objects", "ls-tree", "-rz", "HEAD"],
                                  cwd=root, env={k:v for k,v in os.environ.items() if not k.startswith("GIT_")})
    return dict(entry.split(b"\t",1)[::-1] for entry in raw.split(b"\0") if entry)


def check_overlay(public, peer, approved):
    # A delta disappearing is safe. New or edited differences need review.
    differences = {name for name in public.keys() | peer.keys() if public.get(name) != peer.get(name)}
    def signature(name):
        return hashlib.sha256(b"\0".join((name,public.get(name,b""),peer.get(name,b"")))).hexdigest()
    changed = sorted(name for name in differences if signature(name) not in approved)
    if changed:
        for name in changed:
            print(signature(name), repr(name) if name in public else "(peer-only)",file=sys.stderr)
        raise SystemExit(f"Review {len(changed)} unapproved tree differences")


def check_peer(public):
    peer = os.environ.get("UMBRA_RELEASE_PEER")
    if peer:
        root = Path(peer).resolve(strict=True)
        if root == ROOT or not (root/".git").exists():
            raise SystemExit("Expected a separate peer checkout")
        approved = (root/".git/umbra-overlay")
        check_overlay(public, inventory(root),
                      set(approved.read_text().split()) if approved.is_file() else set())


def build():
    tree = git("rev-parse", "--verify", "HEAD^{tree}").strip().decode()
    output = io.BytesIO()
    records = {}
    entries = git("ls-tree", "-rz", tree).rstrip(b"\0").split(b"\0")
    check_peer(dict(entry.split(b"\t",1)[::-1] for entry in entries))
    for record in entries:
        info, raw = record.split(b"\t", 1)
        mode, kind, blob = info.decode().split()
        name = raw.decode("ascii")
        expected = "100755" if name == "scripts/install.sh" else "100644"
        if kind != "blob" or mode != expected or name in records:
            raise SystemExit(f"Review unexpected entry {name!r}")
        records[name] = mode, blob
    files = {}
    with zipfile.ZipFile(output, "w") as archive:
        for name, mode, data in blobs(sorted(distribution(records).items())):
            data.decode("utf-8")
            if b"\0" in data:
                raise SystemExit(f"Review binary content in {name}")
            inspect(name, data)
            files[name] = data
            entry = zipfile.ZipInfo("umbra/" + name)
            entry.create_system = 3
            entry.external_attr = int(mode, 8) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    version(files)
    with zipfile.ZipFile(output) as check:
        if check.testzip() or any(check.read("umbra/" + n) != data for n, data in files.items()):
            raise SystemExit("Archive mismatch")
    return output.getvalue(), len(files)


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
