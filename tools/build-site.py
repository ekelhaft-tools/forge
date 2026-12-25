"""Verify a complete FORGE matrix and stage one static web root. No network.

Staging requires the signed, annotated Git tag vVERSION on the matrix
revision whose message carries the same checksum block as the site. Print
that message with --tag-message, create the tag, then stage.
"""
import argparse
import datetime
import hashlib
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path


REPO = Path(__file__).resolve().parents[1]
SITE = REPO / "site"
MACHINES = {
    "linux": (0x3E, 0xB7),
    "macos": (0x1000007, 0x100000C),
    "windows": (0x8664, 0xAA64),
}
# Stamped with the release; the rest of the site is copied as is.
TEMPLATES = ("index.html", "ai-install.txt", "changes.txt", "update.txt")
STATIC = (
    "style.css", "motion.js", "app.js", "stack.svg", "stack-live.svg", "mark.svg",
    "docs/index.html", "docs/docs.css", "docs/docs.js",
    "impressum/index.html", "datenschutz/index.html", "privacy/index.html",
    ".well-known/security.txt",
)
# Repository file -> served path. Served as .txt so browsers show text.
LICENSES = {"LICENSE-MIT": "LICENSE-MIT.txt", "LICENSE-APACHE": "LICENSE-APACHE.txt"}
# In the matrix: the licences of the third-party code in the binaries.
PARTS = ("LICENSES.txt", "LICENSES-rust.html")


def machine(data, platform):
    if platform == "linux" and data[:6] == b"\x7fELF\x02\x01":
        return struct.unpack_from("<H", data, 18)[0]
    if platform == "macos" and data[:4] == b"\xcf\xfa\xed\xfe":
        return struct.unpack_from("<I", data, 4)[0]
    if platform == "windows" and data[:2] == b"MZ":
        pe = struct.unpack_from("<I", data, 60)[0]
        if data[pe:pe+4] == b"PE\0\0":
            return struct.unpack_from("<H", data, pe+4)[0]
    return None


def verify(matrix):
    """Check the matrix against itself and the checkout. Return the release."""
    files = {name: None for name in ("REVISION", "forge-source.tar.gz", *PARTS)}
    for platform, codes in MACHINES.items():
        for arch, code in zip(("x64", "arm64"), codes, strict=True):
            suffix = ".exe" if platform == "windows" else ""
            files[f"forge-{platform}-{arch}{suffix}"] = (platform, code)
    checksums = {}
    for line in (matrix / "SHA256SUMS").read_text().splitlines():
        digest, name = line.split("  ", 1)
        if name in checksums or name not in files:
            raise ValueError(f"Unexpected checksum entry: {name}")
        checksums[name] = digest
    revision = (matrix / "REVISION").read_text().strip()
    if not re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", revision):
        raise ValueError("Invalid source revision")
    blobs = {}
    for name, spec in files.items():
        data = (matrix / name).read_bytes()
        if checksums.get(name) != hashlib.sha256(data).hexdigest():
            raise ValueError(f"Missing or incorrect SHA-256: {name}")
        if spec and machine(data, spec[0]) != spec[1]:
            raise ValueError(f"Wrong executable format or architecture: {name}")
        blobs[name] = data
    with tarfile.open(matrix / "forge-source.tar.gz", "r:gz") as source:
        if source.pax_headers.get("comment") != revision:
            raise ValueError("Git archive and matrix revisions differ")
        version = tomllib.load(source.extractfile("Cargo.toml"))["package"]["version"]
        if not re.fullmatch(r"\d+\.\d+\.\d+", version):
            raise ValueError("Expected a numeric release version")
        published = {"site/" + name: SITE / name for name in TEMPLATES + STATIC}
        published.update({name: REPO / name for name in LICENSES})
        for member, local in published.items():
            try:
                packed = source.extractfile(member).read()
            except KeyError:
                raise ValueError(f"{member} is missing from the release source") from None
            if packed != local.read_bytes():
                raise ValueError(f"{member} differs from release source")
    if not (SITE / "changes.txt").read_text().startswith(f"FORGE {version} — "):
        raise ValueError("Latest changelog entry must match Cargo.toml")
    for name, spec in files.items():
        if spec and (f"FORGE {version} — ".encode() not in blobs[name]
                     or f"Source revision: {revision}".encode() not in blobs[name]):
            raise ValueError(f"Wrong release version or revision: {name}")
    expires = re.search(r"^Expires: (\S+)$", (SITE / ".well-known/security.txt").read_text(), re.M)
    left = datetime.datetime.fromisoformat(expires[1]) - datetime.datetime.now(datetime.UTC)
    if left < datetime.timedelta(days=30):
        raise ValueError("Renew Expires in site/.well-known/security.txt (RFC 9116)")
    table = "\n".join(f"{digest}  {name}" for name, digest in sorted(checksums.items()))
    return revision, version, table, blobs


def tag_message(version, revision, table):
    return (f"FORGE {version}\n\nSource revision: {revision}\n"
            f"Release directory: https://forge.ekelhaft.tools/releases/{revision}/\n\n"
            f"BEGIN SHA256SUMS\n{table}\nEND SHA256SUMS\n")


def git(*args):
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True)


def check_tag(version, revision, table):
    """The second place for the sums: a signed tag the web server cannot change."""
    tag = f"v{version}"
    raw = git("cat-file", "tag", f"refs/tags/{tag}")
    if raw.returncode:
        raise ValueError(f"Create the signed annotated tag {tag} first (see --tag-message)")
    head, _, body = raw.stdout.partition("\n\n")
    if f"object {revision}\ntype commit\ntag {tag}\n" not in head + "\n":
        raise ValueError(f"Tag {tag} must point to the commit {revision}")
    if not body.startswith(tag_message(version, revision, table)):
        raise ValueError(f"Tag {tag} message differs from --tag-message")
    verified = git("verify-tag", tag)
    if verified.returncode:
        raise ValueError(f"Signature of {tag} does not verify:\n{verified.stderr.strip()}")


def stage(matrix, dest, skip_tag=False):
    revision, version, table, blobs = verify(matrix)
    if skip_tag:
        print("Skipped the tag check: a local rehearsal, never publish this site", file=sys.stderr)
    else:
        check_tag(version, revision, table)
    release = dest / "releases" / revision
    release.mkdir(parents=True)
    for name, data in blobs.items():
        (release / name).write_bytes(data)
    (release / "SHA256SUMS").write_text(table + "\n")
    for name in TEMPLATES:
        page = (SITE / name).read_text()
        for key, value in (("REVISION", revision), ("VERSION", version), ("CHECKSUMS", table)):
            page = page.replace("{{" + key + "}}", value)
        if "{{" in page:
            raise ValueError(f"Unresolved template in {name}")
        (dest / name).write_text(page)
    for name in STATIC:
        (dest / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(SITE / name, dest / name)
    for name, served in LICENSES.items():
        shutil.copyfile(REPO / name, dest / served)
    print(f"Verified FORGE {version} · {revision} · 6 targets + source + licences"
          + ("" if skip_tag else f" · signed tag v{version}"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("matrix", type=Path)
    parser.add_argument("destination", type=Path, nargs="?")
    parser.add_argument("--tag-message", action="store_true",
                        help="print the message for git tag -s and stage nothing")
    parser.add_argument("--skip-tag", action="store_true",
                        help="stage without the signed tag, for a local rehearsal only")
    args = parser.parse_args()
    if args.tag_message:
        revision, version, table, _ = verify(args.matrix)
        sys.stdout.write(tag_message(version, revision, table))
        sys.exit()
    if args.destination is None:
        parser.error("Name a new destination")
    if args.destination.exists() or args.destination.is_symlink():
        parser.error("Choose a new destination")
    args.destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.destination.parent) as tmp:
        root = Path(tmp) / "site"
        stage(args.matrix, root, args.skip_tag)
        root.rename(args.destination)
