"""Build a private Apple Silicon candidate from an approved Git snapshot. Never publish."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native
import package_test
import release


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def inventory(lab, root):
    """Include actual license texts for the locked Apple build, including build dependencies."""
    env = dict(os.environ, CARGO_HOME=str(lab / "cargo"), CARGO_TARGET_DIR=str(lab / "target"))
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--frozen", "--filter-platform", "aarch64-apple-darwin"],
        cwd=root, env=env))
    locked = {p["name"] + "@" + p["version"]: p.get("checksum")
              for p in tomllib.loads((root / "Cargo.lock").read_text())["package"]}
    texts = {}
    for p in sorted(meta["packages"], key=lambda p: p["id"]):
        if p["id"] == meta["resolve"]["root"]:
            continue
        key = p["name"] + "@" + p["version"]
        if not locked.get(key) or p["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise SystemExit("Review dependency " + key)
        folder = Path(p["manifest_path"]).parent
        licenses = sorted(folder.glob("LICENSE*")) + sorted(folder.glob("NOTICE*"))
        if not licenses or not p["license"]:
            raise SystemExit("Review missing license for " + key)
        texts[key] = {"license": p["license"], "checksum": locked[key],
                      "files": {f.name: f.read_text() for f in licenses}}
    return json.dumps(texts, sort_keys=True, indent=2, ensure_ascii=False).encode() + b"\n"


def formula(version, sha, repository):
    if not re.fullmatch(r"[\w-]+/[\w-]+", repository, re.ASCII):
        raise SystemExit("Expected GitHub owner/repository")
    return f'''class Umbra < Formula
  desc "Local workflow predictions and project memory for coding agents"
  homepage "https://github.com/{repository}"
  url "https://github.com/{repository}/releases/download/v{version}/umbra-{version}-source.zip"
  version "{version}"
  sha256 "{sha}"
  license "Apache-2.0"

  depends_on "rust" => :build
  depends_on :macos
  depends_on arch: :arm64

  def install
    system "cargo", "build", "--release", "--locked", "--bin", "umbra-native"
    bin.install "target/release/umbra-native" => "umbra"
    doc.install "LICENSE", "THIRD_PARTY_NOTICES.md", "SECURITY.md"
    (doc/"docs").install "docs/privacy.md"
  end

  def caveats
    <<~EOS
      Run umbra demo to try a prediction without connecting an agent.
      Preview optional account-wide hooks with #{{opt_bin}}/umbra setup.
      Upgrades preserve your Predict setting. See umbra predict --help for controls.
    EOS
  end

  test do
    assert_equal "umbra #{{version}}", shell_output("#{{bin}}/umbra --version").strip
    assert_match "MATCH", shell_output("#{{bin}}/umbra demo")
    assert_match "MISS", shell_output("#{{bin}}/umbra demo --edit")
    assert_match "--auto", shell_output("#{{bin}}/umbra predict --help")
  end
end
'''


def assemble(lab, out, args):
    source, count = release.build()
    snapshot = lab / "snapshot.zip"
    snapshot.write_bytes(source)
    with zipfile.ZipFile(snapshot) as z:
        for entry in z.infolist():
            path = Path(z.extract(entry, lab))
            path.chmod((entry.external_attr >> 16) & 0o777)
    root = lab / "umbra"
    native.ROOT = root
    v = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
    src = out / f"umbra-{v}-source.zip"
    shutil.copyfile(snapshot, src)
    run(sys.executable, "-IB", "docs/check.py", cwd=root)
    tap = out / "Formula"
    tap.mkdir()
    recipe = tap / "umbra.rb"
    recipe.write_text(formula(v, digest(src), args.repository))
    run("/usr/bin/ruby", "-c", recipe)
    binary = native.build(lab)
    native.parity(binary, lab / "test home")
    native.integration(binary, lab)
    if subprocess.check_output(["/usr/bin/lipo", "-archs", binary]).strip() != b"arm64":
        raise SystemExit("Unexpected executable architecture")
    if args.source_only:
        inventory(lab, root)
        package_test.check(binary, lab)
        checksums(out)
        print(count, "source files. Source and formula only.")
        return
    if args.identity:
        run("/usr/bin/codesign", "--force", "--options", "runtime", "--timestamp",
            "--sign", args.identity, binary)
        run("/usr/bin/codesign", "--verify", "--strict", "-R",
            'anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists', binary)
    run("/usr/bin/codesign", "--verify", "--strict", binary)
    files = {n: (root / n).read_bytes() for n in ("LICENSE", "THIRD_PARTY_NOTICES.md", "SECURITY.md")}
    files.update({"umbra": binary.read_bytes(), "privacy.md": (root / "docs/privacy.md").read_bytes(),
                  "dependencies.json": inventory(lab, root)})
    # Keep the package readable offline without shipping the full source documentation.
    files["SECURITY.md"] = files["SECURITY.md"].replace(b"(docs/privacy.md)", b"(privacy.md)")
    files["privacy.md"] = re.sub(rb"\[([^\]]+)\]\((?!https://)[^)]+\)", rb"\1", files["privacy.md"])
    archive = out / f"umbra-{v}-macos-arm64.zip"
    with zipfile.ZipFile(archive, "x") as z:
        for name, data in files.items():
            release.inspect(name, data)
            if os.fsencode(lab) in data:
                raise SystemExit("Embedded build path in " + name)
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == "umbra" else 0o100644) << 16
            z.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    unpack = lab / "product"
    run("/usr/bin/unzip", "-q", archive, "-d", unpack)
    if {p.name: p.read_bytes() for p in unpack.iterdir()} != files:
        raise SystemExit("Product mismatch")
    if subprocess.check_output([unpack / "umbra", "--version"]).strip() != f"umbra {v}".encode():
        raise SystemExit("Executable version mismatch")
    package_test.check(unpack / "umbra", lab)
    checksums(out)
    if args.notary_profile:
        ticket = subprocess.check_output(["/usr/bin/xcrun", "notarytool", "submit", archive,
            "--keychain-profile", args.notary_profile, "--wait", "--output-format", "json"])
        if json.loads(ticket)["status"] != "Accepted":
            raise SystemExit("Apple did not accept this archive")
        run("/usr/sbin/spctl", "--assess", "--type", "execute", unpack / "umbra")
    print(count, "source files. Private candidate only. No release or tap published.")


def checksums(out):
    checks = "".join(f"{digest(p)}  {p.relative_to(out)}\n" for p in sorted(out.rglob("*")) if p.is_file())
    (out / "SHA256SUMS").write_text(checks)
    run("/usr/bin/shasum", "-a", "256", "-c", "SHA256SUMS", cwd=out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--repository", required=True, help="future GitHub release owner/repository")
    parser.add_argument("--identity", help="Developer ID Application certificate, contacts Apple for timestamp")
    parser.add_argument("--notary-profile", help="explicitly upload the binary ZIP to Apple for notarization")
    parser.add_argument("--source-only", action="store_true",
                        help="validate the native build but ship only the source ZIP and formula")
    args = parser.parse_args()
    if args.source_only and (args.identity or args.notary_profile):
        parser.error("Signing requires a binary package")
    if not __debug__:
        parser.error("Do not disable package test assertions")
    formula("0.0.0", "0" * 64, args.repository)
    if args.notary_profile and not args.identity:
        parser.error("Notarization requires a Developer ID identity")
    if args.identity and not args.identity.startswith("Developer ID Application: "):
        parser.error("Expected a Developer ID Application identity")
    dest = args.directory.resolve()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("Use an Apple Silicon Mac")
    if dest.exists() or dest.is_relative_to(release.ROOT) or not dest.parent.is_dir():
        parser.error("Choose a new directory outside the repository")
    if release.git("status", "--porcelain"):
        parser.error("Package a clean, reviewed commit")
    with tempfile.TemporaryDirectory(prefix=".umbra-output-", dir=dest.parent) as staging:
        with tempfile.TemporaryDirectory(prefix="umbra-build-") as d:
            assemble(Path(d).resolve(), Path(staging), args)
        if dest.exists():
            raise SystemExit("Destination changed")
        Path(staging).rename(dest)


if __name__ == "__main__":
    main()
