import argparse
import json
import lzma
import re
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from collections.abc import Callable
from http.client import HTTPException
from pathlib import Path
from typing import Any

HERE = Path(__file__).parent
FEDORA = ("44", "45")
UBUNTU = {"24.04": "noble", "26.04": "resolute"}
LAUNCHPAD = "https://api.launchpad.net/1.0/ubuntu"
DEBIAN_SECURITY = (
    "https://security.debian.org/debian-security/dists/trixie-security/main/source/Sources.xz"
)

Offer = tuple[str, str]


def download(url: str, accept: str = "*/*") -> bytes:
    request = urllib.request.Request(url, headers={"Accept": accept, "User-Agent": "mutter-watch"})
    for wait in (5, 20, 0):
        try:
            with urllib.request.urlopen(request, timeout=30) as reply:
                return reply.read()
        except (OSError, HTTPException):
            if not wait:
                raise
            time.sleep(wait)
    raise AssertionError


def fetch(url: str) -> Any:
    return json.loads(download(url, "application/json"))


def order(version: str) -> tuple[tuple[tuple[int, int, str], ...], ...]:
    upstream, _, revision = version.partition("-")
    return pieces(upstream), pieces(revision)


def pieces(version: str) -> tuple[tuple[int, int, str], ...]:
    parts = []
    for part in re.findall(r"\d+|[A-Za-z]+|~", version):
        if part == "~":
            parts.append((-1, 0, ""))
        elif part.isdigit():
            parts.append((2, int(part), ""))
        else:
            parts.append((1, 0, part))
    return (*parts, (0, 0, ""))


def newest(ours: str, offers: list[Offer]) -> Offer | None:
    newer = [offer for offer in offers if order(offer[0]) > order(ours)]
    return max(newer, key=lambda offer: order(offer[0]), default=None)


def pinned(system: str) -> str:
    text = (HERE / "deb.sh").read_text()
    found = re.search(rf"^\s*{re.escape(system)}\).*\bversion=(\S+)", text, re.M)
    if not found:
        raise LookupError(f"deb.sh has no version for {system}")
    return found[1]


def ubuntu(release: str) -> tuple[str, list[Offer]]:
    query = urllib.parse.urlencode(
        {
            "ws.op": "getPublishedSources",
            "source_name": "mutter",
            "exact_match": "true",
            "status": "Published",
            "distro_series": f"{LAUNCHPAD}/{UBUNTU[release]}",
        }
    )
    entries = fetch(f"{LAUNCHPAD}/+archive/primary?{query}")["entries"]
    offers = [(e["source_package_version"], e["pocket"].lower()) for e in entries]
    return pinned(f"ubuntu-{release}"), offers


def debian_offers(found: dict[str, dict[str, dict[str, Any]]]) -> list[Offer]:
    return [(v["source_version"], suite) for suite, vs in found.items() for v in vs.values()]


def source_version(packed: bytes) -> str | None:
    for entry in lzma.decompress(packed).decode().split("\n\n"):
        if re.match(r"Package: mutter$", entry.lstrip(), re.M):
            found = re.search(r"^Version: (\S+)$", entry, re.M)
            return found[1] if found else None
    return None


def debian() -> tuple[str, list[Offer]]:
    suites = "trixie,trixie-updates,trixie-proposed-updates"
    reply = fetch(f"https://api.ftp-master.debian.org/madison?package=mutter&f=json&s={suites}")
    offers = debian_offers(reply[0]["mutter"])
    security = source_version(download(DEBIAN_SECURITY))
    return pinned("debian-13"), offers + ([(security, "security")] if security else [])


def fedora(release: str) -> tuple[str, list[Offer]]:
    builds = fetch(
        "https://copr.fedorainfracloud.org/api_3/build/list"
        "?ownername=paranoica&projectname=sidepanel&packagename=mutter"
    )["items"]
    ours = [
        b["source_package"]["version"].split(".lma")[0]
        for b in builds
        if b["state"] == "succeeded" and f"fedora-{release}-x86_64" in b["chroots"]
    ]
    updates = fetch(
        f"https://bodhi.fedoraproject.org/updates/?packages=mutter&releases=F{release}"
        "&status=pending&status=testing&status=stable"
    )["updates"]
    offers = [
        (build["nvr"].removeprefix("mutter-").removesuffix(f".fc{release}"), update["status"])
        for update in updates
        for build in update["builds"]
        if re.match(r"mutter-\d", build["nvr"])
    ]
    return max(ours, key=order), offers


def arch() -> tuple[str, list[Offer]]:
    ours = fetch("https://aur.archlinux.org/rpc/v5/info?arg[]=mutter-lma")["results"][0]["Version"]
    found = fetch("https://archlinux.org/packages/search/json/?name=mutter")["results"]
    return ours.split("-")[0], [(p["pkgver"], p["repo"]) for p in found]


def report(title: str, body: str) -> None:
    listed = subprocess.run(
        ["gh", "issue", "list", "--state", "all", "--limit", "500", "--json", "title"],
        check=True,
        capture_output=True,
        text=True,
    )
    if title in {issue["title"] for issue in json.loads(listed.stdout)}:
        return
    subprocess.run(
        ["gh", "issue", "create", "--title", title, "--body", body, "--assignee", "paranoica"],
        check=True,
        capture_output=True,
        text=True,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Find Mutter versions that need our patches")
    parser.add_argument("--report", action="store_true", help="open an issue for each one")
    args = parser.parse_args()
    systems: dict[str, Callable[[], tuple[str, list[Offer]]]] = {
        **{f"Ubuntu {r}": lambda r=r: ubuntu(r) for r in UBUNTU},
        "Debian 13": debian,
        **{f"Fedora {r}": lambda r=r: fedora(r) for r in FEDORA},
        "Arch": arch,
    }
    broken = False
    for name, look in systems.items():
        try:
            ours, offers = look()
            if not offers:
                raise LookupError("no versions found")
        except (OSError, LookupError, ValueError, HTTPException, lzma.LZMAError) as error:
            print(f"{name}: cannot check: {error!r}", file=sys.stderr)
            broken = True
            continue
        found = newest(ours, offers)
        if not found:
            print(f"{name}: {ours} is the newest")
            continue
        version, place = found
        print(f"{name}: ours is {ours}, {place} has {version}")
        if not args.report:
            continue
        try:
            report(
                f"{name}: Mutter {version} needs the patches",
                f"The patched package is {ours}, `{place}` of {name} has {version}. Once it "
                "reaches users, an update replaces the patched Mutter and the panel shows up "
                "in a shared screen on GNOME.\n\nRebase the patches and publish the package.",
            )
        except subprocess.CalledProcessError as error:
            print(f"{name}: cannot open an issue: {error.stderr}", file=sys.stderr)
            broken = True
    return int(broken)


if __name__ == "__main__":
    sys.exit(main())
