#!/usr/bin/env python3
"""Generate the fixtures for the NTFS file table tests: images of small
volumes, each with a list of what is on it as the file system itself
reports it.

Usage: sudo make_ntfs_fixtures.py OUT_DIR
Requires: root, mkntfs and ntfs-3g (package ntfs-3g), FUSE.

For every volume NAME this writes OUT_DIR/NAME.zip with two members:
`volume.img`, the image, and `expected.tsv`, one line per entry below the
root: path (with / between the parts), kind, size, time of the last change
in nanoseconds since 1970, attributes. The kinds are d for a folder, f for
a file, and l for a link or anything else that is not what it seems, about
which the file system has to be asked.
"""
import os, struct, subprocess, sys, tempfile, zipfile

out = os.path.abspath(sys.argv[1])
os.makedirs(out, exist_ok=True)


def run(*command):
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def write(path, data=b"", mtime=None):
    with open(path, "wb") as file:
        file.write(data)
    if mtime is not None:
        os.utime(path, ns=(mtime, mtime))


def attributes(path):
    return struct.unpack(">I", os.getxattr(path, "system.ntfs_attrib_be", follow_symlinks=False))[0]


def set_attributes(path, value):
    os.setxattr(path, "system.ntfs_attrib_be", struct.pack(">I", value))


# What the driver used here cannot say about an entry, or says differently
# from Windows: path below the mount -> (kind, size, time, attributes).
known = {}

REPARSE_POINT = 0x400


def reparse(path, kind, tag, body, size=0):
    """Give `path` a reparse point, and note what is expected of it."""
    status = os.lstat(path)
    flags = attributes(path) | REPARSE_POINT
    os.setxattr(path, "system.ntfs_reparse_data", struct.pack("<IHH", tag, len(body), 0) + body)
    known[path] = (kind, size, status.st_mtime_ns, flags)


def symbolic_link(target):
    name = target.encode("utf-16-le")
    return struct.pack("<HHHHI", 0, len(name), len(name), len(name), 1) + name + name


def junction(target):
    substitute = ("\\??\\" + target).encode("utf-16-le")
    shown = target.encode("utf-16-le")
    return (struct.pack("<HHHH", 0, len(substitute), len(substitute) + 2, len(shown))
            + substitute + b"\0\0" + shown + b"\0\0")


def expected(mount):
    lines = []
    for folder, folders, files in os.walk(mount):
        for name in sorted(folders + files):
            path = os.path.join(folder, name)
            relative = os.path.relpath(path, mount)
            if path in known:
                kind, size, mtime, flags = known[path]
            else:
                status = os.lstat(path)
                kind = "d" if os.path.isdir(path) else "f"
                size = 0 if kind == "d" else status.st_size
                mtime = status.st_mtime_ns
                flags = attributes(path)
            lines.append(f"{relative}\t{kind}\t{size}\t{mtime}\t{flags}")
    return "\n".join(sorted(lines)) + "\n"


def volume(name, megabytes, mkntfs_options, fill):
    with tempfile.TemporaryDirectory() as work:
        image = os.path.join(work, "volume.img")
        mount = os.path.join(work, "mount")
        os.mkdir(mount)
        with open(image, "wb") as file:
            file.truncate(megabytes << 20)
        run("mkntfs", "-F", "-Q", "-L", name, *mkntfs_options, image)
        run("ntfs-3g", "-o", "rw,streams_interface=xattr", image, mount)
        try:
            fill(mount)
            listing = expected(mount)
        finally:
            run("umount", mount)
        target = os.path.join(out, name + ".zip")
        with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
            for member, source in (("volume.img", image),):
                info = zipfile.ZipInfo(member, date_time=(2024, 1, 1, 0, 0, 0))
                info.compress_type = zipfile.ZIP_DEFLATED
                with open(source, "rb") as file:
                    archive.writestr(info, file.read(), compresslevel=9)
            info = zipfile.ZipInfo("expected.tsv", date_time=(2024, 1, 1, 0, 0, 0))
            archive.writestr(info, listing, zipfile.ZIP_DEFLATED, compresslevel=9)
        print(f"{target}: {os.path.getsize(target)} bytes, {len(listing.splitlines())} entries")


DAY = 86_400_000_000_000
T0 = 1_700_000_000_000_000_000


def ordinary(mount):
    """A little of everything a home folder has."""
    join = lambda *parts: os.path.join(mount, *parts)
    os.makedirs(join("Documents", "Letters", "2023"))
    os.makedirs(join("Documents", "Empty folder"))
    os.makedirs(join("Pictures"))
    os.makedirs(join("Projects", "anything", "src"))
    write(join("Documents", "Letters", "to the bank.txt"), b"Dear bank,\n", T0)
    write(join("Documents", "Letters", "2023", "tax return.pdf"), b"%PDF-1.4\n" + b"x" * 5000, T0 + DAY)
    write(join("Documents", "empty.txt"), b"", T0 + 2 * DAY)
    # Larger than a record: kept in clusters of its own.
    write(join("Documents", "thesis.docx"), os.urandom(1) * 300_000, T0 + 3 * DAY)
    # With a hole in it.
    with open(join("Documents", "sparse.bin"), "wb") as file:
        file.truncate(1 << 20)
        file.seek(600_000)
        file.write(b"island")
    os.utime(join("Documents", "sparse.bin"), ns=(T0 + 4 * DAY, T0 + 4 * DAY))
    # Names: accents, other scripts, characters beyond the basic plane,
    # the longest name there can be, upper and lower case.
    write(join("Pictures", "Café in Zürich.jpg"), b"\xff\xd8" + b"j" * 3000, T0 + 5 * DAY)
    write(join("Pictures", "日本語のファイル.png"), b"\x89PNG" + b"p" * 2500, T0 + 6 * DAY)
    write(join("Pictures", "party \U0001F389 2024.gif"), b"GIF89a", T0 + 7 * DAY)
    write(join("Projects", "n" * 255), b"long", T0 + 8 * DAY)
    write(join("Projects", "README.MD"), b"# Upper\n", T0 + 9 * DAY)
    write(join("Projects", "anything", "src", "main.rs"), b"fn main() {}\n", T0 + 10 * DAY)
    write(join("Projects", "anything", "Cargo.toml"), b"[package]\n", T0 + 11 * DAY)
    # A name from the days of eight letters and three, next to the real one.
    write(join("Documents", "a rather long file name.txt"), b"short name too", T0 + 12 * DAY)
    os.setxattr(join("Documents", "a rather long file name.txt"), "system.ntfs_dos_name", b"ARATHE~1.TXT")
    # Hidden, and hidden system.
    write(join("Documents", "desktop.ini"), b"[.ShellClassInfo]\n", T0 + 13 * DAY)
    set_attributes(join("Documents", "desktop.ini"), 0x26)
    os.mkdir(join("Hidden folder"))
    write(join("Hidden folder", "inside.txt"), b"not shown", T0 + 14 * DAY)
    set_attributes(join("Hidden folder"), 0x12)
    # One file under two names in two folders.
    os.link(join("Documents", "Letters", "to the bank.txt"), join("Projects", "bank letter (link).txt"))
    # So many names that they do not fit into one record.
    os.mkdir(join("Links"))
    write(join("Links", "original with many names.dat"), b"m" * 2000, T0 + 15 * DAY)
    for number in range(40):
        os.link(join("Links", "original with many names.dat"),
                join("Links", f"another name for the same file, number {number:02}.dat"))
    # Further streams of data, so many that the attributes spill over.
    write(join("Documents", "with streams.txt"), b"the unnamed stream is what counts" * 40, T0 + 16 * DAY)
    for number in range(12):
        os.setxattr(join("Documents", "with streams.txt"), f"user.stream{number}", b"s" * 150)
    # A link to a file and a junction to a folder, as Windows makes them.
    write(join("Documents", "Letters", "link to the letter.txt"), b"", T0 + 18 * DAY)
    reparse(join("Documents", "Letters", "link to the letter.txt"), "l", 0xA000000C,
            symbolic_link("to the bank.txt"))
    os.mkdir(join("Projects", "junction to the documents"))
    reparse(join("Projects", "junction to the documents"), "l", 0xA0000003,
            junction("C:\\Documents"))
    # A file that Windows keeps compressed, as it does with much of itself:
    # an ordinary file to everybody, of the size it has when unpacked.
    with open(join("Projects", "kept compressed.dll"), "wb") as file:
        file.truncate(70_000)
    os.utime(join("Projects", "kept compressed.dll"), ns=(T0 + 19 * DAY, T0 + 19 * DAY))
    reparse(join("Projects", "kept compressed.dll"), "f", 0x80000017,
            struct.pack("<IIII", 1, 2, 1, 1), size=70_000)
    # A file whose contents are kept elsewhere and fetched when wanted.
    write(join("Documents", "kept in the cloud.docx"), b"c" * 3000, T0 + 20 * DAY)
    reparse(join("Documents", "kept in the cloud.docx"), "l", 0x9000601A, b"\0" * 24)
    # What is gone must stay gone.
    os.mkdir(join("Deleted folder"))
    for number in range(20):
        write(join("Deleted folder", f"gone {number}.tmp"), b"g" * 100)
    for number in range(20):
        os.remove(join("Deleted folder", f"gone {number}.tmp"))
    os.rmdir(join("Deleted folder"))
    write(join("Documents", "old name.txt"), b"renamed", T0 + 17 * DAY)
    os.rename(join("Documents", "old name.txt"), join("Pictures", "new name.txt"))
    # A folder with so many entries that its index leaves the record.
    os.mkdir(join("Many"))
    for number in range(300):
        write(join("Many", f"file {number:03}.txt"), b"x" * (number % 7), T0 + number)


def crowded(mount):
    """So many files on so small a volume that the file table itself is in
    several pieces; and clusters smaller than a record."""
    join = lambda *parts: os.path.join(mount, *parts)
    count = 0
    try:
        for folder in range(200):
            os.mkdir(join(f"folder {folder:02}"))
            # Something after the table every now and then, so that it
            # cannot simply grow where it is.
            write(join(f"block {folder:02}.bin"), bytes([folder]) * 60_000, T0 + folder)
            for number in range(150):
                write(join(f"folder {folder:02}", f"note {number:03}.txt"),
                      b"n" * (number % 5), T0 + folder * 1000 + number)
                count += 1
    except OSError:
        # Full: which is the point.
        pass
    # Make a little room again, in between.
    for folder in range(0, 200, 2):
        path = join(f"block {folder:02}.bin")
        if os.path.exists(path):
            os.remove(path)
    for number in range(40):
        write(join(f"late {number:02}.txt"), b"late", T0 + number)


volume("ordinary", 8, [], ordinary)
volume("crowded", 4, ["-c", "512", "-s", "512"], crowded)
