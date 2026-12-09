#!/usr/bin/env python3
"""The files that the index times in the README are measured on.

    python3 scripts/bench/make_corpus.py <folder>

Two things that are the same wherever this is run, so that the times of
one machine can be set beside those of another:

* the sources of every Rust crate this project depends on, for every
  system (`cargo vendor`, by `Cargo.lock`);
* the sources of CPython 3.13.1: its standard library, its documentation
  and the interpreter itself.

Together just under 40,000 files in 7,000 folders, 900 MB.
"""

import hashlib
import os
import subprocess
import sys
import tarfile
import urllib.request

PYTHON_URL = "https://www.python.org/ftp/python/3.13.1/Python-3.13.1.tgz"
PYTHON_SHA256 = "1513925a9f255ef0793dbf2f78bb4533c9f184bdd0ad19763fd7f47a400a7c55"

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def crates(target):
    subprocess.run(
        ["cargo", "vendor", "--locked", target],
        cwd=REPO,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def python(target, scratch):
    archive = os.path.join(scratch, "python.tgz")
    with urllib.request.urlopen(PYTHON_URL, timeout=120) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != PYTHON_SHA256:
        sys.exit(f"{PYTHON_URL}: not the file this script was written for")
    with open(archive, "wb") as out:
        out.write(data)
    with tarfile.open(archive) as tar:
        # Regular files only: a link cannot be made everywhere, and the
        # archive has none that matter.
        members = [m for m in tar if m.isfile() or m.isdir()]
        tar.extractall(target, members=members, filter="data")
    os.remove(archive)


def count(folder):
    files = folders = size = 0
    for root, dirnames, filenames in os.walk(folder):
        folders += len(dirnames)
        files += len(filenames)
        for name in filenames:
            size += os.lstat(os.path.join(root, name)).st_size
    return files, folders, size


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    corpus = os.path.abspath(sys.argv[1])
    if os.path.exists(corpus) and os.listdir(corpus):
        sys.exit(f"{corpus} is not empty")
    os.makedirs(corpus, exist_ok=True)
    crates(os.path.join(corpus, "crates"))
    python(os.path.join(corpus, "python"), os.path.dirname(corpus))
    files, folders, size = count(corpus)
    print(f"{corpus}: {files} files in {folders} folders, {size / 1e6:.0f} MB")


if __name__ == "__main__":
    main()
