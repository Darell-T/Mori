#!/usr/bin/env python3
"""Verify nested clippy.toml files repeat workspace base limits."""

from pathlib import Path
import sys
import tempfile
import tomllib


def load_toml(path: Path) -> dict:
    with path.open("rb") as handle:
        return tomllib.load(handle)


def disallowed_paths(config: dict) -> set[str]:
    items = config.get("disallowed-methods", [])
    return {item["path"] for item in items if isinstance(item, dict) and "path" in item}


def crate_uses_gpui(crate_dir: Path) -> bool:
    manifest = crate_dir / "Cargo.toml"
    if not manifest.is_file():
        return False
    return "gpui" in manifest.read_text(encoding="utf-8")


def check_workspace(root: Path) -> list[str]:
    root_config_path = root / "clippy.toml"
    if not root_config_path.is_file():
        return ["missing root clippy.toml"]

    root_config = load_toml(root_config_path)
    scalar_rules = {
        key: value
        for key, value in root_config.items()
        if not isinstance(value, (list, dict))
    }
    gpui_bans = {p for p in disallowed_paths(root_config) if p.startswith("gpui::")}

    errors: list[str] = []
    for folder in ("crates", "tools"):
        base = root / folder
        if not base.is_dir():
            continue
        for nested in sorted(base.rglob("clippy.toml")):
            rel = nested.relative_to(root).as_posix()
            nested_config = load_toml(nested)
            for key, expected in scalar_rules.items():
                actual = nested_config.get(key)
                if actual != expected:
                    errors.append(
                        f"{rel}: expected {key} = {expected!r} (from root clippy.toml), got {actual!r}"
                    )
            if crate_uses_gpui(nested.parent):
                missing = sorted(gpui_bans - disallowed_paths(nested_config))
                for path in missing:
                    errors.append(
                        f"{rel}: crate depends on gpui so disallowed-methods must repeat {path!r}"
                    )
    return errors


def self_test() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "clippy.toml").write_text(
            'max-fn-params-bools = 1\nmax-struct-bools = 1\n'
            'disallowed-methods = [{ path = "gpui::Animation::new", reason = "use motion" }]\n',
            encoding="utf-8",
        )
        ok_dir = root / "crates" / "engine"
        ok_dir.mkdir(parents=True)
        (ok_dir / "Cargo.toml").write_text('[package]\nname = "engine"\n', encoding="utf-8")
        (ok_dir / "clippy.toml").write_text(
            "max-fn-params-bools = 1\nmax-struct-bools = 1\n", encoding="utf-8"
        )
        assert check_workspace(root) == [], "matching nested config should pass"

        bad_dir = root / "crates" / "ui"
        bad_dir.mkdir(parents=True)
        (bad_dir / "Cargo.toml").write_text(
            '[package]\nname = "ui"\n[dependencies]\ngpui = "0.1"\n', encoding="utf-8"
        )
        (bad_dir / "clippy.toml").write_text("max-fn-params-bools = 1\n", encoding="utf-8")
        errs = check_workspace(root)
        assert len(errs) == 2, f"expected 2 errors, got {errs}"
    print("clippy-config-check self-test passed")
    return 0


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        return self_test()
    root = Path(__file__).resolve().parent.parent
    errors = check_workspace(root)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    print("clippy.toml configs in sync")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
