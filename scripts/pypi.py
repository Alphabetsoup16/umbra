"""Build the reviewed public native CLI as an Apple Silicon wheel."""
from pathlib import Path
import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import native
import package_test
import release

TAG = "py3-none-macosx_13_0_arm64"


PROJECT = "https://github.com/Alphabetsoup16/umbra"
DESCRIPTION = f"""# Umbra

**Give your coding agent intuition about what comes next.**

A test fails. Do you usually inspect the caller, change the implementation or check
another test first? Umbra learns from the steps your coding agents take in Git
projects. It compares each forecast with what actually happens, including whether
a simple guess would have done better.

In a managed project, Umbra can offer a short hint when a pattern consistently
beats those simpler guesses. You can also keep it in shadow mode to measure
predictions silently. Predictions never run commands or grant permissions.

Version 5 adds a local comparison of proposed context against confirmed reads.
Run `umbra predict --summary` for observed tool counts and available token receipts.
The new router learns in shadow. Discovered dependencies are never attached.
[See how routing is measured]({PROJECT}/blob/main/docs/predict.md#turn-accounting-and-adaptive-routing).

Optional source context is off by default. In a managed repository,
`umbra predict --context-on` allows small named source files to reach
your agent and its provider. Use `umbra predict --context-off` to revoke it.
[Review the benchmark and privacy limits]({PROJECT}/blob/main/docs/predict.md#source-context).

## Try it in a minute

This wheel includes the native Rust CLI for **Apple Silicon Macs running macOS 13
or later**. Use an arm64 Python. No Rust toolchain, model download or API key
is required. Choose one installation method if you already use Homebrew.

```sh
python3 -m venv "$HOME/.local/share/umbra-cli"
source "$HOME/.local/share/umbra-cli/bin/activate"
python -m pip install --only-binary=:all: umbra-cli
umbra demo
```

The demo uses sample data. Installation leaves your agent settings alone.
In a Git project, try `umbra symbol parseInvoice validateInvoice --json`
with names from your code. Find up to eight names in a single scan, with
separate results for each and no source text in the reply.

## Connect an agent

Run `umbra setup` to preview the changes for detected clients. Review the scope
before running `umbra setup --apply` in a trusted Git project with a commit.
Confirm the listed account changes in a terminal. Enter cancels. At the separate
project prompt, answer yes for managed claims and qualified hints for this project and
its linked worktrees. Enter keeps advisory mode. Changing mode clears test
approvals. Scripts can opt in with `umbra setup --apply --managed`.
Check installed files with `umbra doctor --setup`. In a fresh trusted agent
session, ask about a file and verify requests and tools with `umbra status`.

- **Predict locally.** In a Git project, use `umbra predict --shadow` to keep
  learning silent across managed projects in this data home.
- **Understand a change.** Use `umbra why path/to/file` to trace recorded edits.
- **Coordinate work.** Managed agents can reserve files and share approved checks
  when they work on the same checkout.

Prediction runs locally on demand. Connected hooks can retain local prompt
excerpts, paths and checkpoints. Review the [trust guide]({PROJECT}/blob/main/TRUST.md)
before connecting sensitive projects.

[Setup, upgrades and removal]({PROJECT}/blob/main/docs/release.md#python-installation)
· [How predictions work]({PROJECT}/blob/main/docs/predict.md)
· [Report an issue]({PROJECT}/issues)
"""


def pack(binary, version, stage):
    data = binary.read_bytes()
    if subprocess.check_output(["lipo", "-archs", binary]).strip() != b"arm64":
        raise ValueError("Expected Apple Silicon")
    if b"minos 13.0\n" not in subprocess.check_output(["otool", "-l", binary]):
        raise ValueError("Expected macOS deployment target 13.0")
    if b"libsqlite3" in subprocess.check_output(["otool", "-L", binary]):
        raise ValueError("Wheel must not depend on the host SQLite version")
    release.inspect("umbra", data)
    dist = "umbra_cli-" + version
    tree = stage / "wheel"
    info = tree / (dist + ".dist-info")
    info.mkdir(parents=True)
    (info / "METADATA").write_text(
        f"Metadata-Version: 2.4\nName: umbra-cli\nVersion: {version}\n"
        "Summary: Learn how your coding agents work and predict their next steps locally.\n"
        "License-Expression: Apache-2.0\nLicense-File: LICENSE\n"
        "License-File: THIRD_PARTY_NOTICES.md\n"
        f"Project-URL: Source, {PROJECT}\n"
        f"Project-URL: Documentation, {PROJECT}/blob/main/docs/guide.md\n"
        f"Project-URL: Issues, {PROJECT}/issues\n"
        "Description-Content-Type: text/markdown\n\n"
        + DESCRIPTION)
    (info / "WHEEL").write_text(
        f"Wheel-Version: 1.0\nGenerator: umbra\nRoot-Is-Purelib: false\nTag: {TAG}\n")
    (info / "licenses").mkdir()
    for name in ("LICENSE","THIRD_PARTY_NOTICES.md"):
        shutil.copyfile(ROOT/name, info/"licenses"/name)
    script = tree / (dist + ".data") / "scripts" / "umbra"
    script.parent.mkdir(parents=True)
    script.write_bytes(data)
    script.chmod(0o755)
    subprocess.run([sys.executable,"-IB","-m","wheel","pack",tree,"-d",stage],check=True)
    wheel = stage / f"{dist}-{TAG}.whl"
    with zipfile.ZipFile(wheel) as archive:
        expected = {str(p.relative_to(tree)) for p in tree.rglob("*") if p.is_file()}
        expected.add(dist+".dist-info/RECORD")
        if sorted(archive.namelist()) != sorted(expected) or archive.testzip():
            raise ValueError("Unexpected wheel contents")
        if archive.read(str(script.relative_to(tree))) != data:
            raise ValueError("Binary changed")
    return wheel


def smoke(wheel, version, home):
    home.mkdir(mode=0o700)
    env = dict(HOME=str(home), UMBRA_LAB="1", UMBRA_HOME=str(home/"state"),
               TMPDIR=str(home), PATH="/usr/bin:/bin", GIT_CONFIG_NOSYSTEM="1")
    prefix = home/".local/share/umbra-cli"
    cli, launcher = prefix/"bin/umbra", home/".local/bin/umbra"

    def run(*args, reject=False):
        result = subprocess.run(args,env=env,cwd=home,capture_output=True,text=True)
        if (result.returncode == 0) == reject:
            raise RuntimeError(f"{args[0]} failed expectation: {result.stderr}")
        return result.stdout.strip()

    run(sys.executable,"-Im","venv",prefix)
    pip = [prefix/"bin/python","-Im","pip","--isolated","--disable-pip-version-check","--no-cache-dir"]
    install = [*pip,"install","--no-index","--no-deps",wheel]
    run(*install)
    if launcher.exists() or run(cli,"--version") != "umbra "+version:
        raise ValueError("Unexpected install state")
    package_test.check(cli, home)
    native.contracts(cli, home)
    wrong = home/"unexpected"
    shutil.copy(cli,wrong)
    run(wrong,"setup","--apply",reject=True)
    prefix.chmod(0o777)
    try:
        run(cli,"setup","--apply",reject=True)
    finally:
        prefix.chmod(0o700)
    run(cli,"setup")
    if launcher.exists():
        raise ValueError("Preview wrote launcher")
    run(cli,"setup","--apply")
    run(*install,"--force-reinstall")
    if run(launcher,"--version") != "umbra "+version or "Already current" not in run(cli,"doctor","--setup"):
        raise ValueError("Reinstall changed hook wiring")
    run(cli,"setup","--remove","--apply")
    run(*pip,"uninstall","-y","umbra-cli")
    if cli.exists() or launcher.exists():
        raise ValueError("Removal incomplete")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output",type=Path)
    parser.add_argument("--offline",action="store_true")
    args = parser.parse_args()
    if not __debug__ or release.git("status","--porcelain") or args.output.exists():
        parser.error("Use a clean checkout and new output directory with assertions enabled")
    version = tomllib.loads((ROOT/"Cargo.toml").read_text())["package"]["version"]
    if os.environ.get("GITHUB_REF_NAME","v"+version) != "v"+version:
        parser.error("Tag must match Cargo.toml")
    release.build()
    os.environ.update(MACOSX_DEPLOYMENT_TARGET="13.0",UMBRA_LAB="1")
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp).resolve()
        binary = native.build(stage,args.offline,portable=True)
        wheel = pack(binary,version,stage)
        smoke(wheel,version,stage/"test home")
        args.output.mkdir()
        shutil.copyfile(wheel,args.output/wheel.name)
        print(hashlib.sha256(wheel.read_bytes()).hexdigest(),wheel.name)


if __name__ == "__main__":
    main()
