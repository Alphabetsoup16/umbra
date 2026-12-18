"""Offline consistency checks for Umbra's documented Markdown and SVG conventions."""
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "src"))
import calibration
import predict_store


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def check_svg(path):
    require(path.stat().st_size <= 32768, f"{path.name} exceeds the 32 KiB design budget")
    svg = ElementTree.parse(path).getroot()
    ids = {el.get("id") for el in svg.iter() if el.get("id")}
    require(svg.get("viewBox") and svg.get("role") == "img", f"{path.name} needs a viewBox and image role")
    for tag in ("title", "desc"):
        el = svg.find("{*}" + tag)
        require(el is not None and (el.text or "").strip() and
                el.get("id") in svg.get("aria-labelledby", "").split(), f"{path.name} needs a labelled {tag}")
    for el in svg.iter():
        tag = el.tag.split("}")[-1]
        require(tag not in {"script", "image", "foreignObject", "style", "animate", "animateTransform", "set"},
                f"{path.name} contains unsupported {tag}")
        for attr, value in el.attrib.items():
            name = attr.split("}")[-1]
            require(not name.startswith("on") and name != "style", f"{path.name} contains {name}")
            if name == "href" or "url(" in value:
                ref = value if name == "href" else value.removeprefix("url(").removesuffix(")")
                require(ref.startswith("#") and ref[1:] in ids, f"{path.name} invalid reference {value}")


def main():
    docs = ROOT / "docs"
    pages = [*sorted(ROOT.glob("*.md")), ROOT / "formal/README.md", *sorted(docs.glob("*.md"))]
    commands = set()
    links = 0
    for page in pages:
        text = page.read_text()
        require(text.count("```") % 2 == 0, f"Unclosed code fence in {page.name}")
        commands.update(re.findall(r"\bumbra ([a-z][a-z-]*)\b", text))
        for image, label, link in re.findall(r"(!?)\[([^\]]*)\]\(([^)]+)\)", text):
            require(not image or label.strip(), f"Missing alt text in {page.name}")
            if link.startswith("https://") and not image:
                continue
            name, _, anchor = link.partition("#")
            target = (page.parent / name).resolve() if name else page
            require(target.is_relative_to(ROOT) and target.exists(), f"{page.name} broken link {link}")
            if anchor:
                headings = re.findall(r"^#+ (.+)$", target.read_text(), re.M)
                slugs = {re.sub("[^a-z0-9 -]", "", h.lower()).replace(" ", "-") for h in headings}
                require(anchor in slugs, f"{page.name} missing heading {link}")
            links += 1

    script = 'import {COMMAND_HELP} from "./src/help.mjs"; console.log(JSON.stringify(Object.keys(COMMAND_HELP)))'
    public = set(json.loads(subprocess.check_output(
        ["node", "--input-type=module", "-e", script], cwd=ROOT))) - {"hook"}
    missing = public - commands
    unknown = commands - public - {"help", "hook"}
    require(not (missing or unknown), f"Undocumented commands {sorted(missing)}, unknown examples {sorted(unknown)}")

    reference = (docs / "predict.md").read_text()
    for phrase in (f"{calibration.MIN_EVENTS:,} eligible events", f"{calibration.MIN_CASES} graded forecasts",
                   f"{calibration.MIN_SESSIONS} contributing sessions",
                   f"{predict_store.CAP // predict_store.MIB} MiB budget"):
        require(phrase in reference, f"Check Predict reference against {phrase}")
    fingerprint = sha256()
    for model in ("Writer", "Checks"):
        for suffix in (".tla", ".cfg"):
            fingerprint.update((ROOT / "formal" / (model + suffix)).read_bytes())
    require(f"model-sha256 {fingerprint.hexdigest()}" in (docs / "lifecycle.svg").read_text(),
            "Model changed. Run the formal checks with --write and review the generated diagram.")
    palette = set(re.findall(r"#[a-f0-9]{6}", (ROOT / "DESIGN.md").read_text()))
    used = set()
    for svg in docs.glob("*.svg"):
        check_svg(svg)
        art = svg.read_text()
        require('font-family="Helvetica Neue,Arial,sans-serif"' in art or '<text' not in art,
                f"{svg.name} uses a different label typeface")
        used.update(re.findall(r"#[a-f0-9]{6}", art))
    require(palette and palette <= used, f"Design colors missing from artwork {sorted(palette - used)}")
    print(f"Docs OK · {links} local links · {len(public)} public commands · Predict limits · SVG checks")


if __name__ == "__main__":
    main()
