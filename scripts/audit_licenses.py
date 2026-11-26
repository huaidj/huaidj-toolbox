#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Reproduce current Cargo license declarations/notices; no release-clearance claim.

Python 3.11+, stdlib only. Reads source/vendor; writes only the requested output
directory. Exit 0: mechanically complete. Exit 2: missing or inconsistent input.
"""
import argparse
import hashlib
import json
import pathlib
import sys
import tomllib


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def load(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


def audit(source, vendor):
    root = load(source / "Cargo.toml")
    lock_bytes = (source / "Cargo.lock").read_bytes()
    locked = tomllib.loads(lock_bytes.decode("utf-8"))
    errors, packages, owned, chunks = [], [], [], []
    supplement_path = source / "LICENSES/DEPENDENCY_NOTICE_SOURCES.json"
    supplements = {}
    if supplement_path.is_file():
        supplements = {p["package"]: p for p in json.loads(supplement_path.read_text(encoding="utf-8-sig"))["packages"]}
    default_license = root["workspace"].get("package", {}).get("license")
    for member in root["workspace"]["members"]:
        path = source / member / "Cargo.toml"
        package = load(path)["package"]
        license_id = package.get("license")
        if isinstance(license_id, dict) and license_id.get("workspace"):
            license_id = default_license
        if license_id != "GPL-3.0-or-later":
            errors.append(f"workspace_license:{member}")
        owned.append({"name": package["name"], "version": package["version"],
                      "path": member, "license": license_id,
                      "manifest_sha256": digest(path.read_bytes())})
    for package in locked["package"]:
        if not package.get("source", "").startswith("registry+"):
            continue
        name, version = package["name"], package["version"]
        folder = vendor / f"{name}-{version}"
        manifest_path, checksum_path = folder / "Cargo.toml", folder / ".cargo-checksum.json"
        if not manifest_path.is_file() or not checksum_path.is_file():
            errors.append(f"missing_vendor:{name}@{version}")
            continue
        meta = load(manifest_path)["package"]
        checksums = json.loads(checksum_path.read_text(encoding="utf-8"))
        if meta.get("name") != name or meta.get("version") != version:
            errors.append(f"manifest_identity:{name}@{version}")
        if checksums.get("package") != package.get("checksum"):
            errors.append(f"package_checksum:{name}@{version}")
        license_id, license_file = meta.get("license"), meta.get("license-file")
        if not license_id and not license_file:
            errors.append(f"no_license_declaration:{name}@{version}")
        if name == "base85" or license_id == "MPL-2.0-no-copyleft-exception":
            errors.append(f"incompatible_declared_dependency:{name}@{version}")
        candidates = []
        for path in folder.rglob("*"):
            if not path.is_file() or any(part in {".git", "target", "node_modules"} for part in path.relative_to(folder).parts):
                continue
            upper = path.name.upper()
            if upper.startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE")):
                candidates.append(path)
        if license_file:
            path = folder / license_file
            if folder.resolve() not in path.resolve().parents or not path.is_file():
                errors.append(f"missing_declared_license_file:{name}@{version}")
            elif path not in candidates:
                candidates.append(path)
        notices = []
        for path in sorted(set(candidates)):
            relative = path.relative_to(folder).as_posix()
            raw = path.read_bytes()
            actual = digest(raw)
            expected = checksums.get("files", {}).get(relative)
            if expected != actual:
                errors.append(f"notice_checksum:{name}@{version}:{relative}")
            try:
                content = raw.decode("utf-8")
            except UnicodeDecodeError:
                errors.append(f"notice_not_utf8:{name}@{version}:{relative}")
                continue
            notices.append({"path": relative, "bytes": len(raw), "sha256": actual})
            chunks.append(f"\n{'='*72}\nPACKAGE: {name} {version}\nDECLARED LICENSE: {license_id or license_file}\nFILE: {relative}\nSHA256: {actual}\n{'='*72}\n\n{content}\n")
        if not notices:
            extra = supplements.get(f"{name}@{version}", {})
            vcs_path = folder / ".cargo_vcs_info.json"
            vcs = json.loads(vcs_path.read_text(encoding="utf-8")) if vcs_path.is_file() else {}
            commit = vcs.get("git", {}).get("sha1")
            for info in extra.get("files", []):
                path = source / info["path"]
                if source.resolve() not in path.resolve().parents or not path.is_file():
                    errors.append(f"supplement_path:{name}@{version}")
                    continue
                raw = path.read_bytes()
                if digest(raw) != info["sha256"]:
                    errors.append(f"supplement_checksum:{name}@{version}")
                    continue
                if commit and info.get("upstream_commit") != commit and info.get("kind") != "standard_license_text":
                    errors.append(f"supplement_commit:{name}@{version}")
                    continue
                notices.append({**info, "bytes": len(raw), "origin": "supplement"})
                chunks.append(f"\n{'='*72}\nPACKAGE: {name} {version}\nDECLARED LICENSE: {license_id or license_file}\nSUPPLEMENT: {info['path']}\nSOURCE: {info.get('url', info.get('source', 'see supplement index'))}\nSHA256: {info['sha256']}\n{'='*72}\n\n{raw.decode('utf-8')}\n")
        if not notices:
            errors.append(f"no_notice_file:{name}@{version}")
        packages.append({"name": name, "version": version, "registry_source": package["source"],
                         "package_checksum": package.get("checksum"), "declared_license": license_id,
                         "declared_license_file": license_file, "repository": meta.get("repository"),
                         "authors": meta.get("authors", []), "manifest_sha256": digest(manifest_path.read_bytes()),
                         "license_files": notices})
    archive = ("坏DJ工具箱 third-party dependency notices\n"
               "Generated from the exact Cargo.lock and matching vendored packages.\n"
               "Original notice contents follow; each component retains its own terms.\n"
               "All lockfile platforms are included; no claim every entry is linked.\n"
               "This inventory is not complete binary redistribution clearance.\n" + "".join(chunks)).encode("utf-8")
    report = {"schema": "mixtape.third-party-licenses.v1", "project_license": "GPL-3.0-or-later",
              "cargo_lock_sha256": digest(lock_bytes), "workspace_members": owned,
              "registry_package_count": len(packages), "notice_file_count": sum(len(p["license_files"]) for p in packages),
              "scope": "all Cargo.lock registry dependencies; native libraries/borrowed code/services separately in THIRD_PARTY_NOTICES.md",
              "legal_clearance_claimed": False, "errors": errors,
              "notice_supplement_index_sha256": digest(supplement_path.read_bytes()) if supplement_path.is_file() else None,
              "notice_archive": {"path": "THIRD_PARTY_LICENSES.txt", "bytes": len(archive), "sha256": digest(archive)},
              "packages": packages}
    return report, archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[1])
    parser.add_argument("--vendor", type=pathlib.Path, required=True)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    args = parser.parse_args()
    try:
        report, archive = audit(args.source.resolve(), args.vendor.resolve())
    except (OSError, KeyError, ValueError) as exc:
        print(json.dumps({"status": "INPUT_ERROR", "error_type": type(exc).__name__, "message": str(exc)}))
        return 2
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "THIRD_PARTY_DEPENDENCIES.json").write_text(json.dumps(report, ensure_ascii=False, indent=2)+"\n", encoding="utf-8")
    (args.out / "THIRD_PARTY_LICENSES.txt").write_bytes(archive)
    print(json.dumps({"status": "MECHANICAL_PASS" if not report["errors"] else "NEEDS_REVIEW",
                      "registry_packages": report["registry_package_count"], "notice_files": report["notice_file_count"],
                      "errors": report["errors"]}, ensure_ascii=False))
    return 2 if report["errors"] else 0


if __name__ == "__main__":
    sys.exit(main())
