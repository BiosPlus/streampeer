#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage:
  scripts/bump-version.sh <semver>
  scripts/bump-version.sh --check [expected-semver]

Examples:
  scripts/bump-version.sh 0.2.0
  scripts/bump-version.sh --check
  scripts/bump-version.sh --check 0.1.0
EOF
}

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  usage >&2
  exit 2
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

MODE="bump"
VERSION_ARG=""
if [ "$1" = "--check" ]; then
  MODE="check"
  VERSION_ARG="${2:-}"
elif [ "$1" = "-h" ] || [ "$1" = "--help" ]; then
  usage
  exit 0
elif [ "$#" -eq 1 ]; then
  VERSION_ARG="$1"
else
  usage >&2
  exit 2
fi

python3 - "${REPO_ROOT}" "${MODE}" "${VERSION_ARG}" <<'PY'
import json
import pathlib
import re
import sys

repo_root = pathlib.Path(sys.argv[1])
mode = sys.argv[2]
raw_version = sys.argv[3].strip()

SEMVER_RE = re.compile(
    r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$"
)

def normalize_version(v: str) -> str:
    return v[1:] if v.startswith(("v", "V")) else v

def read_json_version(path: pathlib.Path) -> str:
    data = json.loads(path.read_text(encoding="utf-8"))
    ver = data.get("version")
    if not isinstance(ver, str) or not ver.strip():
        raise ValueError(f"Missing string 'version' in {path}")
    return ver.strip()

def write_json_version(path: pathlib.Path, new_ver: str) -> None:
    text = path.read_text(encoding="utf-8")
    updated, count = re.subn(
        r'^(\s*"version"\s*:\s*")([^"]+)(")',
        rf'\g<1>{new_ver}\g<3>',
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if count != 1:
        raise ValueError(f"Could not update 'version' in {path}")
    path.write_text(updated, encoding="utf-8")

def read_cargo_version(path: pathlib.Path) -> str:
    in_pkg = False
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_pkg = stripped == "[package]"
            continue
        if in_pkg:
            m = re.match(r'^version\s*=\s*"([^"]+)"\s*$', stripped)
            if m:
                return m.group(1)
    raise ValueError(f"Missing [package] version in {path}")

def write_cargo_version(path: pathlib.Path, new_ver: str) -> None:
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    in_pkg = False
    replaced = False
    out = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("["):
            in_pkg = stripped == "[package]"
        elif in_pkg and not replaced:
            m = re.match(r'^(\s*version\s*=\s*")([^"]+)(".*)$', line)
            if m:
                line = f"{m.group(1)}{new_ver}{m.group(3)}\n"
                replaced = True
        out.append(line)
    if not replaced:
        raise ValueError(f"Could not update [package] version in {path}")
    path.write_text("".join(out), encoding="utf-8")

def read_pkgbuild_version(path: pathlib.Path) -> str:
    for line in path.read_text(encoding="utf-8").splitlines():
        m = re.match(r"^pkgver=([^\s#]+)\s*$", line.strip())
        if m:
            return m.group(1).strip("'\"")
    raise ValueError(f"Missing pkgver in {path}")

def write_pkgbuild_version(path: pathlib.Path, new_ver: str) -> None:
    text = path.read_text(encoding="utf-8")
    updated, count = re.subn(
        r"^pkgver=.*$",
        f"pkgver={new_ver}",
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if count != 1:
        raise ValueError(f"Could not update pkgver in {path}")
    path.write_text(updated, encoding="utf-8")

targets = [
    ("web/package.json", read_json_version, write_json_version),
    ("desktop/package.json", read_json_version, write_json_version),
    ("desktop/src-tauri/Cargo.toml", read_cargo_version, write_cargo_version),
    ("desktop/src-tauri/tauri.conf.json", read_json_version, write_json_version),
    ("packaging/arch/PKGBUILD", read_pkgbuild_version, write_pkgbuild_version),
]

if mode == "bump":
    target_ver = normalize_version(raw_version)
    if not SEMVER_RE.match(target_ver):
        print(f"error: invalid semver version '{raw_version}'", file=sys.stderr)
        sys.exit(2)
    if "-" in target_ver:
        print(
            f"error: Arch PKGBUILD pkgver cannot contain hyphens ('{target_ver}')",
            file=sys.stderr,
        )
        sys.exit(2)
    for rel_path, _, writer in targets:
        writer(repo_root / rel_path, target_ver)
    print(f"Updated all version files to {target_ver}")
    expected = target_ver
else:
    if raw_version:
        expected = normalize_version(raw_version)
        if not SEMVER_RE.match(expected):
            print(f"error: invalid expected semver '{raw_version}'", file=sys.stderr)
            sys.exit(2)
    else:
        expected = read_json_version(repo_root / "web/package.json")

mismatches = []
for rel_path, reader, _ in targets:
    actual = reader(repo_root / rel_path)
    print(f"  {rel_path}: {actual}")
    if actual != expected:
        mismatches.append((rel_path, actual))

if mismatches:
    print(f"\nerror: version mismatch (expected {expected}):", file=sys.stderr)
    for rel_path, actual in mismatches:
        print(f"  - {rel_path}: found {actual}", file=sys.stderr)
    sys.exit(1)

print(f"OK: all 5 version files match {expected}")
PY
