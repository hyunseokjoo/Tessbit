#!/usr/bin/env python3
"""Install a local wheel offline and compare its native CLI with the same build.

Validation tooling needs Python >=3.11 and packaging; the installed CLI does not.
"""

import argparse
from email.parser import BytesParser
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

from packaging.version import Version


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def snapshot(root):
    return {str(path.relative_to(root)):
            "directory" if path.is_dir() else digest(path.read_bytes())
            for path in root.rglob("*")}


def invoke(command, stdin, cwd, env):
    return subprocess.run(
        command, input=stdin, capture_output=True, cwd=cwd, env=env, check=False
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wheel", type=Path)
    parser.add_argument("binary", type=Path, help="unstripped binary from this wheel build")
    args = parser.parse_args()
    wheel = args.wheel.resolve(strict=True)
    binary = args.binary.resolve(strict=True)
    repository = Path(__file__).resolve().parents[1]
    cargo = tomllib.loads((repository / "Cargo.toml").read_text())
    rust_version = cargo["package"]["version"]
    expected_version = f"tessbit {rust_version}\n".encode()
    with zipfile.ZipFile(wheel) as archive:
        names = archive.namelist()
        metadata_names = [n for n in names if n.endswith(".dist-info/METADATA")]
        require(len(metadata_names) == 1, "expected one distribution")
        metadata = BytesParser().parsebytes(archive.read(metadata_names[0]))
        require(metadata["Name"] == "tessbit", "unexpected distribution name")
        require(Version(metadata["Version"]) == Version(rust_version), "Rust/wheel version mismatch")
        require(not metadata.get_all("Requires-Dist"), "CLI wheel must have no Python dependencies")
        payload = [n for n in names if not n.endswith("/") and ".dist-info/" not in n]
        require(len(payload) == 1 and payload[0].endswith(".data/scripts/tessbit"),
                f"expected only a native script payload, got {payload}")
        require(archive.read(payload[0]) == binary.read_bytes(), "wheel is not the same native build")

    with tempfile.TemporaryDirectory(prefix="tessbit-wheel-") as directory:
        root = Path(directory)
        home = root / "home"
        cwd = root / "work"
        empty_path = root / "empty-path"
        temporary = root / "tmp"
        cache = root / "cache"
        for path in (home, cwd, empty_path, temporary, cache):
            path.mkdir()
        env = {key: str(home) for key in (
            "HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
            "XDG_STATE_HOME", "APPDATA", "LOCALAPPDATA",
        )}
        env.update(PATH=str(empty_path), TMPDIR=str(temporary), LANG="C", LC_ALL="C",
                   XDG_CACHE_HOME=str(cache),
                   PIP_CONFIG_FILE=os.devnull, PIP_DISABLE_PIP_VERSION_CHECK="1")
        environment = root / "venv"
        # Clear inherited Python/pip settings during environment creation as well.
        created = invoke([sys.executable, "-I", "-m", "venv", str(environment)], b"", cwd, env)
        require(created.returncode == 0, f"venv failed: {created.stderr!r}")
        python = environment / "bin/python"
        install = invoke([
            str(python), "-I", "-m", "pip", "install", "--no-index", "--no-deps",
            "--no-cache-dir", "--only-binary=:all:", str(wheel),
        ], b"", cwd, env)
        require(install.returncode == 0, f"offline install failed: {install.stderr!r}")
        installed = environment / "bin/tessbit"
        require(installed.read_bytes() == binary.read_bytes(), "installed executable differs")
        installed_version = invoke([
            str(python), "-I", "-c",
            "from importlib.metadata import version; print(version('tessbit'))",
        ], b"", cwd, env)
        require(installed_version.returncode == 0, "could not read installed metadata")
        require(Version(installed_version.stdout.decode().strip()) == Version(rust_version),
                "installed distribution/Rust version mismatch")
        env["PATH"] = str(environment / "bin")
        for tool in ("rustc", "cargo", "rustup", "node", "npm"):
            require(shutil.which(tool, path=env["PATH"]) is None, f"unexpected tool: {tool}")
            require(shutil.which(tool, path=str(empty_path)) is None, f"install PATH contains {tool}")
        require(shutil.which("tessbit", path=env["PATH"]) == str(installed), "wrong CLI on PATH")
        # Rosetta can seed HOME/.cache while Python creates the venv. Compare
        # CLI state against the post-install baseline, before invoking Tessbit.
        home_before = snapshot(home)
        cwd_before = snapshot(cwd)

        # These arguments and stdin bytes match src/cli.rs and tests/cli.rs.
        cases = [("version-1", ["--version"], b"", 0, expected_version),
                 ("version-2", ["--version"], b"", 0, expected_version)]
        for label, data in (("empty", b""), ("unicode", "한글\r\n끝".encode()),
                            ("binary", b"\x00\xff\n"),
                            ("rust-module-binary", b"\xff\x00\r\n")):
            cases.append((f"default-{label}", ["filter"], data, 0, data))
            cases.append((f"pass-{label}", ["filter", "--mode", "pass"], data, 0, data))
        cases.append(("unknown-mode", ["filter", "--mode", "unknown"], b"", 2, b""))
        cases.append(("raw-mode", ["filter", "--mode", "raw"], b"", 2, b""))
        results = []
        for label, arguments, stdin, code, stdout in cases:
            direct = invoke([str(binary), *arguments], stdin, cwd, env)
            command = invoke(["tessbit", *arguments], stdin, cwd, env)
            require((direct.returncode, direct.stdout, direct.stderr) ==
                    (command.returncode, command.stdout, command.stderr),
                    f"{label}: direct/installed exit code or output bytes differ")
            require(command.returncode == code and command.stdout == stdout,
                    f"{label}: CLI contract failed: {command}")
            require(bool(command.stderr) == (code != 0), f"{label}: stderr contract failed")
            require(snapshot(home) == home_before and snapshot(cwd) == cwd_before,
                    f"{label}: CLI unexpectedly changed user or project state")
            results.append({"case": label, "args": arguments, "stdin_hex": stdin.hex(),
                            "exit_code": code, "stdout_hex": command.stdout.hex(),
                            "stderr_hex": command.stderr.hex(), "byte_exact": True})
        print(json.dumps({
            "platform": f"{platform.system()} {platform.machine()}",
            "python": platform.python_version(), "wheel": wheel.name,
            "wheel_sha256": digest(wheel.read_bytes()),
            "native_sha256": digest(binary.read_bytes()), "rust_version": rust_version,
            "distribution_version": metadata["Version"], "offline_install": True,
            "install_path": "empty directory", "runtime_path": "temporary venv/bin only",
            "rust_and_node_absent": True, "cases": results,
            "runtime_cache_isolated": True,
            "rosetta_cache_created": (cache / "rosetta").exists() or
                                     (home / ".cache/rosetta").exists(),
            "home_baseline": sorted(home_before), "cli_state_unchanged": True,
        }, indent=2))


if __name__ == "__main__":
    main()
