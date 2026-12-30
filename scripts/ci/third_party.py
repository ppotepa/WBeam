#!/usr/bin/env python3
"""Writes the licences of everything that is built into the programs.

third_party.py OUTPUT   (after cargo has fetched the crates and npm ci has run)
"""
import json
import subprocess
import sys
import textwrap
import xml.etree.ElementTree as ElementTree
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PANEL = ROOT / "desktop/apps/desktop-tauri"
MANIFESTS = [ROOT / "host/rust/Cargo.toml", PANEL / "src-tauri/Cargo.toml"]
# Compiled into the streamer; their notices are at their head, and the full
# licence texts that those only name lie next to them.
PROTOCOLS = ROOT / "host/rust/crates/wbeamd-streamer/protocols"
NAMES = ("license", "licence", "copying", "notice", "unlicense")


def licence_texts(directory: Path) -> list[str]:
    files = sorted(p for p in directory.iterdir() if p.is_file() and p.name.lower().startswith(NAMES))
    return [p.read_text(encoding="utf-8", errors="replace").strip() for p in files]


def crates(manifest: Path):
    output = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", "x86_64-unknown-linux-gnu",
         "--manifest-path", str(manifest)],
        check=True, capture_output=True, text=True).stdout
    data = json.loads(output)
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    waiting, seen = list(data["workspace_members"]), set()
    while waiting:
        current = waiting.pop()
        if current in seen:
            continue
        seen.add(current)
        # What only tests need is not in the programs.
        waiting += [d["pkg"] for d in nodes[current]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]
    for package in (packages[i] for i in seen):
        if package["source"]:
            yield package["name"], package["version"], package["license"] or "see the text", Path(package["manifest_path"]).parent


def protocols() -> list[str]:
    lines = []
    for path in sorted(PROTOCOLS.glob("*.xml")):
        notice = ElementTree.parse(path).getroot().findtext("copyright", "")
        lines += ["", f"Wayland protocols of {path.name}:", textwrap.dedent(notice).strip()]
    return lines


def javascript():
    lock = json.loads((PANEL / "package-lock.json").read_text(encoding="utf-8"))
    for path, entry in lock["packages"].items():
        if path and not entry.get("dev"):
            yield path.split("node_modules/")[-1], entry["version"], entry.get("license", "see the text"), PANEL / path


def main() -> int:
    found, texts = {}, {}
    for source in [*map(crates, MANIFESTS), javascript()]:
        for name, version, licence, directory in source:
            found[(name, version)] = licence
            for text in licence_texts(directory) if directory.is_dir() else []:
                texts.setdefault(text, set()).add(f"{name} {version}")
    for text in licence_texts(PROTOCOLS):
        texts.setdefault(text, set()).add("Wayland protocols of kwin.xml")
    if len(found) < 50:
        print(f"only {len(found)} parts found, that can't be right", file=sys.stderr)
        return 1
    lines = ["Parts by others that are built into WayBeam", ""]
    lines += [f"{name} {version}: {licence}" for (name, version), licence in sorted(found.items())]
    lines += ["", "GStreamer (LGPL-2.1-or-later), GTK, WebKitGTK and libevdi (LGPL-2.1) are used as shared",
              "libraries of the system and are not part of this package.", ""]
    lines += [*protocols(), ""]
    for text, users in sorted(texts.items(), key=lambda item: sorted(item[1])):
        lines += ["-" * 78, ", ".join(sorted(users)), "", text, ""]
    Path(sys.argv[1]).write_text("\n".join(lines), encoding="utf-8")
    print(f"{len(found)} parts, {len(texts)} licence texts")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
