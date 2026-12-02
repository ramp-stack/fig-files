#!/usr/bin/env python3
"""Prepare a disposable native screenshot app; never build or launch it.

Run from any directory. Production source is copied to target/store-capture,
then only the capture copy receives the in-memory fixtures and startup hook.
"""

from pathlib import Path
import json
import re
import shutil


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
DESTINATION = PROJECT / "target" / "store-capture"
CAPTURE_NAME = "fig-files-store-capture"


def replace_once(text: str, old: str, new: str, description: str) -> str:
    if text.count(old) != 1:
        raise RuntimeError(f"Expected one {description}; update the capture adapter.")
    return text.replace(old, new, 1)


def section(text: str, heading: str, transform) -> str:
    pattern = re.compile(
        rf"(^\[{re.escape(heading)}\]\n)(.*?)(?=^\[|\Z)",
        re.MULTILINE | re.DOTALL,
    )
    if len(pattern.findall(text)) != 1:
        raise RuntimeError(f"Expected one [{heading}] in Cargo.toml.")
    return pattern.sub(lambda match: match[1] + transform(match[2]), text, count=1)


def prepare_manifest(original: str) -> str:
    def package(body: str) -> str:
        body = replace_once(
            body, 'name = "fig-files"', f'name = "{CAPTURE_NAME}"', "package name"
        )
        return replace_once(
            body,
            'default-run = "fig-files"',
            f'default-run = "{CAPTURE_NAME}"',
            "default binary",
        )

    result = section(original, "package", package)

    # Dependencies with local paths must retain the production source location
    # when their manifest moves two directories farther down the project tree.
    result = re.sub(
        r'\bpath\s*=\s*"([^"\n]+)"',
        lambda match: "path = "
        + json.dumps(str((PROJECT / match[1]).resolve())),
        result,
    )

    def dependencies(body: str) -> str:
        if re.search(r"^tokio\s*=", body, re.MULTILINE):
            raise RuntimeError("Capture Tokio dependency already exists; check its sync feature.")
        return (
            'tokio = { version = "1", default-features = false, features = ["sync"] }\n'
            + body
        )

    result = section(result, "dependencies", dependencies)
    result += (
        '\n[[bin]]\n'
        f'name = "{CAPTURE_NAME}"\n'
        'path = "src/lib.rs"\n'
        'test = false\n'
        'bench = false\n'
    )

    if "[profile.dev]\n" in result:
        def dev_profile(body: str) -> str:
            body = re.sub(r"^(debug|incremental)\s*=.*\n", "", body, flags=re.MULTILINE)
            return "debug = 0\nincremental = false\n" + body

        result = section(result, "profile.dev", dev_profile)
    else:
        result += "\n[profile.dev]\ndebug = 0\nincremental = false\n"
    return result


def prepare_lock(original: str) -> str:
    pattern = re.compile(
        r'(^\[\[package\]\]\nname = "fig-files"\n)(.*?)(?=^\[\[package\]\]|\Z)',
        re.MULTILINE | re.DOTALL,
    )
    if len(pattern.findall(original)) != 1:
        raise RuntimeError("Expected one Fig Files package in Cargo.lock.")

    def package(match) -> str:
        body = match[2]
        dependency_list = re.search(r"dependencies = \[\n(.*?)\n\]", body, re.DOTALL)
        if dependency_list is None:
            raise RuntimeError("Missing Fig Files dependency list in Cargo.lock.")
        dependencies = dependency_list[1].splitlines()
        if ' "tokio",' not in dependencies:
            dependencies.append(' "tokio",')
        body = body[:dependency_list.start(1)] + "\n".join(sorted(dependencies)) + body[dependency_list.end(1):]
        return f'[[package]]\nname = "{CAPTURE_NAME}"\n' + body

    return pattern.sub(package, original, count=1)


def prepare_library(original: str) -> str:
    result = replace_once(
        original, "mod browser;", "mod store_capture;\nmod browser;", "browser module"
    )
    result = replace_once(
        result,
        "        invitation_delivery::start(&ctx.air);",
        "        ctx.air = store_capture::sample_air();",
        "application startup",
    )
    result = replace_once(
        result,
        "        runtime::FileRuntime::new(app.build(ctx), theme)",
        "        let mut ui = app.build(ctx);\n"
        "        store_capture::open_screen(ctx, &theme, ui.as_mut());\n"
        "        runtime::FileRuntime::new(ui, theme)",
        "native application wrapper",
    )
    return result + (
        '\n#[cfg(any(target_os = "ios", target_arch = "wasm32"))]\n'
        "pub fn main() { maverick_main() }\n"
    )


def main() -> None:
    # Validate all source adapters before overwriting an existing capture copy.
    manifest = prepare_manifest((PROJECT / "Cargo.toml").read_text())
    lock = prepare_lock((PROJECT / "Cargo.lock").read_text())
    library = prepare_library((PROJECT / "src" / "lib.rs").read_text())
    fixtures = HERE / "fixtures.rs"
    samples = [HERE / "samples" / name for name in ("coast.svg", "project-brief.pdf")]
    for path in [fixtures, *samples]:
        if not path.is_file():
            raise FileNotFoundError(path)

    DESTINATION.mkdir(parents=True, exist_ok=True)
    for folder in ("src", "resources", "ios"):
        shutil.copytree(PROJECT / folder, DESTINATION / folder, dirs_exist_ok=True)
    (DESTINATION / "Cargo.toml").write_text(manifest)
    (DESTINATION / "Cargo.lock").write_text(lock)
    (DESTINATION / "src" / "lib.rs").write_text(library)
    shutil.copy2(fixtures, DESTINATION / "src" / "store_capture.rs")
    sample_destination = DESTINATION / "samples"
    sample_destination.mkdir(parents=True, exist_ok=True)
    for sample in samples:
        shutil.copy2(sample, sample_destination / sample.name)
    print(f"Prepared {DESTINATION}")
    print("Production sources are unchanged. No build or simulator was started.")


if __name__ == "__main__":
    main()
