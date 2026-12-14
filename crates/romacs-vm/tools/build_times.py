#!/usr/bin/env python3
"""Measure cold target builds and touched-source rebuilds, excluding downloads."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = ROOT.parents[1]


def build_times(crate, env):
    workspace = crate.parents[1]
    source = (crate / "src/lib.rs").resolve(strict=True)
    if not source.is_relative_to(workspace):
        raise ValueError(f"{source} points outside the private workspace")
    builds = []
    for profile in ("dev", "release"):
        command = ["cargo", "build", "--locked", "--offline", "--manifest-path", str(crate / "Cargo.toml")]
        if profile == "release":
            command.append("--release")
        for mode in ("clean", "unchanged", "touched-source"):
            if mode == "touched-source":
                os.utime(source)
            start = time.perf_counter()
            result = subprocess.run(command, cwd=workspace, env=env, capture_output=True, text=True, check=True)
            builds.append(dict(profile=profile, mode=mode, seconds=time.perf_counter() - start,
                               output=result.stdout + result.stderr))
    return builds


def line_counts(crate):
    return {str(path.relative_to(crate)): len(path.read_text().splitlines())
            for path in sorted(crate.rglob("*"))
            if path.is_file() and path.suffix in (".rs", ".py", ".toml")}


def measure():
    private_tmpdir = runpy.run_path(str(WORKSPACE / "tools/dev-loop"))["private_tmpdir"]
    with private_tmpdir(os.environ) as scratch:
        work = Path(scratch).resolve()
        target = str(work / "target")
        env = dict(os.environ, TMPDIR=str(work), CARGO_TARGET_DIR=target, CARGO_BUILD_BUILD_DIR=target)
        if directory := env.get("ROMACS_TOOLCHAIN_BIN"):
            env["PATH"] = os.pathsep.join((env.get("PATH", os.defpath), directory))
        ignored = shutil.ignore_patterns(".git", "target", "__pycache__", ".lake", work.name)
        workspace = shutil.copytree(WORKSPACE, work / "workspace", symlinks=True, ignore=ignored)
        crate = workspace / ROOT.relative_to(WORKSPACE)
        toolchain = subprocess.check_output([env.get("RUSTC") or "rustc", "-Vv"], cwd=workspace,
                                            env=env, text=True)
        return dict(toolchain=toolchain,
                    note="Cached registry sources; fresh target directory. Default dev incremental compilation; effective workspace release profile, not incremental rustc (workspace root overrides crate-local LTO).",
                    builds=build_times(crate, env), lines=line_counts(crate))


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    report = json.dumps(measure(), indent=2)
    args.output.write_text(report + "\n")
    print(report)


if __name__ == "__main__":
    main()
