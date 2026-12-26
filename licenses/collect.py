#!/usr/bin/env python3
"""Print the license texts that have to come with a built Sashlight.

Most crates bring their own. The .txt files here are for the ones that don't, and for
what isn't a crate. Fails if a crate has neither.
"""

import json, os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
# Crates that share a file here
SHARED = {n: "egui" for n in "ecolor eframe egui egui-wgpu egui-winit egui_glow emath epaint epaint_default_fonts".split()}
OTHER = [
    ("Windows Terminal (parts of the default settings and color schemes)", "MIT", "https://github.com/microsoft/terminal", "windows-terminal"),
    ("The Rust standard library", "MIT OR Apache-2.0", "https://github.com/rust-lang/rust", "rust-std"),
]


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return "\n".join(line.rstrip() for line in f.read().splitlines()).strip("\n")


def own(name):
    path = f"{HERE}/{name}.txt"
    return [read(path)] if os.path.exists(path) else []


def bundled(folder):
    found = []
    for at, dirs, files in sorted(os.walk(folder)):
        dirs.sort()
        fonts = any(f.endswith((".ttf", ".otf")) for f in files)
        for f in sorted(files):
            named = re.search(r"licen[cs]e|^(copying|copyright|notice|ofl|ufl)", f, re.I)
            if (named and re.search(r"^[^.]+$|\.(txt|md)$|licen[cs]e[-.]\w+$", f, re.I) and not f.endswith((".rs", ".toml"))) or (fonts and f.endswith(".txt")):
                found.append(read(os.path.join(at, f)))
    return found


def crates():
    host = re.search(r"^host: (.*)$", subprocess.check_output(["rustc", "-vV"], text=True), re.M)[1]
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", host, *sys.argv[1:]]
    meta = json.loads(subprocess.check_output(cmd, cwd=os.path.dirname(HERE)))
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, todo = {root}, [root]
    while todo:
        for d in nodes[todo.pop()]["deps"]:
            if d["pkg"] not in seen and any(k["kind"] is None for k in d["dep_kinds"]):
                seen.add(d["pkg"])
                todo.append(d["pkg"])
    return sorted((p for p in meta["packages"] if p["id"] in seen - {root}), key=lambda p: (p["name"], p["version"]))


texts, missing = {}, []


def add(title, found):
    for t in dict.fromkeys(found):
        texts.setdefault(t, []).append(title)


for title, terms, url, file in OTHER:
    add(f"{title}: {terms}, {url}", own(file))
for p in crates():
    found = own(SHARED.get(p["name"], p["name"])) + bundled(os.path.dirname(p["manifest_path"]))
    if not any(found):
        missing.append(f"{p['name']} {p['version']} ({p['license']}, {p['repository']})")
    add(f"{p['name']} {p['version']}: {p['license']}, {p['repository'] or 'https://crates.io/crates/' + p['name']}", found)
if missing:
    sys.exit("No license text for these. Add licenses/<name>.txt:\n  " + "\n  ".join(missing))

print("Sashlight is under the MIT license, in the file LICENSE. It includes the work of others, under these terms.")
for text, titles in texts.items():
    print("\n" + "=" * 100, *titles, "-" * 100, text, sep="\n")
