#!/usr/bin/env python3
"""Checks the capability-layering rules between workspace crates (see CLAUDE.md).

Only normal and build dependencies count; dev-dependencies may reach anywhere.
"""

import json
import subprocess
import sys
from pathlib import Path

INTERFACES = {"arch-interfaces", "platform-interfaces", "irq-interfaces", "boot"}
# Shared data types: anyone may depend on them, they depend on no workspace crate.
LEAVES = {"kernel-types"}
FACADES = {"arch": "arch-interfaces", "platform": "platform-interfaces"}
# Concrete backend (or the in-kernel test runner) -> the only crates that may depend on it.
IMPLEMENTATIONS = {
    "kernel-tests": {"kernel"},
    "arch-x86_64": {"arch"},
    "platform-pc-x86_64": {"platform"},
    # x86 register helpers shared with `core_local`'s gs-base access and the platform's locks.
    "arch-x86_64-primitives": {"arch-x86_64", "core_local", "platform-pc-x86_64"},
}
# Every crate in here is a standalone utility: a leaf, like `LEAVES`.
STANDALONE_DIR = Path(__file__).resolve().parent.parent / "crates"
# The composition root. Nothing may depend on it.
BINARY = "kernel"
# Host test helpers: dev-dependency only.
TEST_ONLY = {"test-host"}
# Test table and report protocol, shared by kernel and harness: depends on neither.
TEST_PROTOCOL = {"ktest", "test-gen"}
# Host-only tools: read kernel images, never link into them.
HOST_TOOLS = {"harness"}


def workspace_packages():
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return json.loads(out)["packages"]


def workspace_edges(packages):
    names = {p["name"] for p in packages}
    return {
        p["name"]: {
            d["name"] for d in p["dependencies"] if d["name"] in names and d["kind"] != "dev"
        }
        for p in packages
    }


def standalone_crates(packages):
    return {p["name"] for p in packages if STANDALONE_DIR in Path(p["manifest_path"]).parents}


def violations(edges, standalone=frozenset()):
    leaves = LEAVES | standalone
    found = []
    for crate, deps in sorted(edges.items()):
        for dep in sorted(deps):
            if dep == BINARY:
                found.append(f"{crate} depends on the binary crate {dep}")
            if dep in TEST_ONLY:
                found.append(f"{crate} depends on {dep}, which may only be a dev-dependency")
            if dep in IMPLEMENTATIONS and crate not in IMPLEMENTATIONS[dep]:
                allowed = ", ".join(sorted(IMPLEMENTATIONS[dep]))
                found.append(f"{crate} depends on {dep}, only {allowed} may")
            if dep in HOST_TOOLS:
                found.append(f"{crate} depends on the host tool {dep}")
            if crate in HOST_TOOLS and dep not in TEST_PROTOCOL:
                found.append(f"host tool {crate} depends on kernel crate {dep}")
            if crate in TEST_PROTOCOL and dep not in TEST_PROTOCOL:
                found.append(f"test protocol crate {crate} depends on {dep}")
            if crate in leaves:
                found.append(f"leaf crate {crate} depends on workspace crate {dep}")
            if crate in INTERFACES and dep not in INTERFACES | leaves:
                found.append(f"interface crate {crate} depends on non-interface crate {dep}")
        if crate in FACADES:
            extra = (
                deps
                - {FACADES[crate]}
                - leaves
                - {i for i, users in IMPLEMENTATIONS.items() if crate in users}
            )
            for dep in sorted(extra):
                found.append(f"facade {crate} depends on {dep}")
    return found


def main():
    packages = workspace_packages()
    found = violations(workspace_edges(packages), standalone_crates(packages))
    for line in found:
        print(f"edge violation: {line}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
