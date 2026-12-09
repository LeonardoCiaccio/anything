#!/usr/bin/env python3
"""How long a first index takes: Anything beside the programs it is
compared with, on the same machine and over the same files.

    python3 scripts/bench/index_bench.py --corpus <folder> --anything <anything-cli>

On Linux the others are FSearch (`fsearch`) and plocate (`updatedb`), each
measured if it is installed. On Windows it is Everything, given by the
folder that holds `Everything.exe` and `es.exe`:

    python scripts\\bench\\index_bench.py --corpus X:\\corpus --anything anything-cli.exe ^
        --everything C:\\everything --vhd C:\\bench.vhdx

Every time is that of an index made from nothing: what the program kept
from the run before is deleted first. "Cold" is with nothing of the files
in the memory of the system (on Linux its cache is emptied, which takes
root; on Windows the drive is taken away and attached again, which takes
the corpus being on a virtual disk, `--vhd`). "Warm" is the same again
straight after.

Anything is run three ways: names only, which is what the others do;
names from the file table of the drive (Windows, as Everything does it);
and names with contents, which the others do not have.
"""

import argparse
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time

WINDOWS = os.name == "nt"

# What is searched for in the contents once they are indexed, to say what
# an index is like to use.
SEARCHES = ["spawn_blocking", "tokio"]

# The files Everything is asked to index the contents of: it wants them
# named by their endings. These are the text files of the corpus, all but
# a few; Anything decides by looking, and takes those few as well.
TEXT_ENDINGS = "rs py json md toml h lock rst xml c stderr yml txt yaml s".split()


class Failed(Exception):
    pass


def run(command, env=None, timeout=3600):
    """Run to the end; the seconds it took and what it printed."""
    started = time.perf_counter()
    done = subprocess.run(
        command,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        timeout=timeout,
    )
    seconds = time.perf_counter() - started
    output = done.stdout.decode("utf-8", "replace")
    if done.returncode != 0:
        raise Failed(f"{command[0]} ended with {done.returncode}: {output[-2000:]}")
    return seconds, output


def run_measured(command):
    """As `run`, and the most memory the program had at any moment (its
    own, not that of the programs it started)."""
    started = time.perf_counter()
    process = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL
    )
    output = process.stdout.read().decode("utf-8", "replace")
    if WINDOWS:
        import ctypes
        from ctypes import wintypes

        class Memory(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t)
                for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
            ]

        code = process.wait()
        seconds = time.perf_counter() - started
        memory = Memory()
        memory.cb = ctypes.sizeof(memory)
        psapi = ctypes.WinDLL("psapi")
        psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Memory), wintypes.DWORD]
        psapi.GetProcessMemoryInfo(int(process._handle), ctypes.byref(memory), memory.cb)
        peak = memory.peak
    else:
        _, status, usage = os.wait4(process.pid, 0)
        seconds = time.perf_counter() - started
        code = process.returncode = os.waitstatus_to_exitcode(status)
        peak = usage.ru_maxrss * 1024
    if code != 0:
        raise Failed(f"{command[0]} ended with {code}: {output[-2000:]}")
    return seconds, output, peak


def fresh(folder):
    shutil.rmtree(folder, ignore_errors=True)
    os.makedirs(folder)
    return folder


def size_of(folder):
    total = 0
    for root, _, names in os.walk(folder):
        for name in names:
            try:
                total += os.lstat(os.path.join(root, name)).st_size
            except OSError:
                pass
    return total


def count_corpus(corpus):
    files = folders = size = 0
    text = [0, 0]
    for root, dirnames, filenames in os.walk(corpus):
        folders += len(dirnames)
        files += len(filenames)
        for name in filenames:
            length = os.lstat(os.path.join(root, name)).st_size
            size += length
            if os.path.splitext(name)[1].lstrip(".") in TEXT_ENDINGS:
                text[0] += 1
                text[1] += length
    return files, folders, size, text


# ---------------------------------------------------------------- Anything


class Anything:
    """`anything-cli index` into an empty folder."""

    def __init__(self, cli, corpus, scratch, contents, file_table=False, root=None):
        self.cli = cli
        self.root = root or corpus
        self.data = os.path.join(scratch, "anything")
        self.contents = contents
        self.file_table = file_table
        self.tool = "Anything " + self.version()
        if contents:
            self.what = "names and contents"
        elif file_table:
            self.what = "names, from the file table of the drive"
        else:
            self.what = "names"
        self.index_size = None

    def version(self):
        return run([self.cli, "--version"])[1].split()[-1]

    def load(self):
        self.version()

    def once(self):
        fresh(self.data)
        # Everything in the folder, as the others take it: also what is
        # hidden, and what Anything leaves out unless told otherwise.
        with open(os.path.join(self.data, "config.json"), "w") as config:
            json.dump(
                {"index_hidden": True, "exclude": [], "ntfs_fast_scan": self.file_table},
                config,
            )
        command = [self.cli, "--data-dir", self.data, "index", self.root, "--no-ocr"]
        if not self.contents:
            command.append("--names-only")
        seconds, output, self.memory = run_measured(command)
        found = re.search(r"([\d][\d.,' \u00a0\u202f]*) files and folders indexed", output)
        if not found:
            raise Failed(f"no count in: {output[-2000:]}")
        if self.file_table and "came from the file table" not in output:
            raise Failed(f"the file table was not used: {output[-2000:]}")
        self.index_size = size_of(self.data)
        if self.contents:
            with_text = re.search(r"contents of ([\d][\d.,' \u00a0\u202f]*) files", output)
            self.content_files = int(re.sub(r"\D", "", with_text.group(1))) if with_text else None
            self.searches = {}
            for query in SEARCHES:
                command = [self.cli, "--data-dir", self.data, "search", "--contents", query]
                run(command)
                took, output = run(command)
                counted = re.search(r"([\d][\d.,' \u00a0\u202f]*) results?", output)
                self.searches[query] = {
                    "seconds": round(took, 4),
                    "results": int(re.sub(r"\D", "", counted.group(1))) if counted else None,
                    "own_account": (re.findall(r" in ([\d.]+ m?s)\b", output) or [None])[-1],
                }
        return seconds, int(re.sub(r"\D", "", found.group(1)))

    def cleanup(self):
        shutil.rmtree(self.data, ignore_errors=True)


# ------------------------------------------------------------------- Linux


class FSearch:
    """`fsearch --update-database`, with settings and database of its own."""

    what = "names"

    def __init__(self, corpus, scratch):
        self.corpus = corpus
        self.home = os.path.join(scratch, "fsearch")
        self.tool = run(["fsearch", "--version"])[1].strip()
        self.index_size = None
        # What FSearch itself says the update took, without its start.
        self.own_account = []

    def env(self, debug=False):
        env = dict(os.environ)
        env["XDG_CONFIG_HOME"] = os.path.join(self.home, "config")
        env["XDG_DATA_HOME"] = os.path.join(self.home, "data")
        env["XDG_CACHE_HOME"] = os.path.join(self.home, "cache")
        if debug:
            env["G_MESSAGES_DEBUG"] = "all"
        return env

    def settings(self):
        fresh(self.home)
        # Asked only to update its database, FSearch does not make the
        # folder the database goes into.
        os.makedirs(os.path.join(self.home, "data", "fsearch"))
        folder = os.path.join(self.home, "config", "fsearch")
        os.makedirs(folder)
        with open(os.path.join(folder, "fsearch.conf"), "w") as conf:
            conf.write(
                "[Database]\n"
                "folder_1_active=true\n"
                f"folder_1_path={self.corpus}\n"
                "folder_1_one_file_system=false\n"
                "folder_1_monitor=false\n"
                "folder_1_scan_after_launch=false\n"
                "folder_1_rescan_after=0\n"
                "exclude_hidden_files_and_folders=false\n"
            )

    def load(self):
        run(["fsearch", "--version"])

    def once(self):
        self.settings()
        seconds, output = run(["fsearch", "--update-database"], env=self.env())
        said = re.search(r"finished successfully in ([\d.]+) seconds", output)
        if said:
            self.own_account.append(float(said.group(1)))
        database = os.path.join(self.home, "data", "fsearch", "fsearch.db")
        if not os.path.exists(database):
            raise Failed("fsearch wrote no database")
        self.index_size = os.path.getsize(database)
        return seconds, self.entries

    def prepare(self):
        """FSearch has no command that says how much it holds; its own
        account of the scan does, when asked to talk."""
        self.settings()
        _, output = run(["fsearch", "--update-database"], env=self.env(debug=True))
        sizes = re.findall(r"\[chunk\] splitting: (\d+)", output)
        self.entries = int(sizes[0]) + int(sizes[1]) if len(sizes) >= 2 else None

    def cleanup(self):
        shutil.rmtree(self.home, ignore_errors=True)


class Plocate:
    """`updatedb` of plocate, into a database of its own."""

    what = "names"

    def __init__(self, corpus, scratch):
        self.corpus = corpus
        self.home = os.path.join(scratch, "plocate")
        self.tool = run(["plocate", "--version"])[1].splitlines()[0].strip()
        self.index_size = None

    def load(self):
        run(["updatedb", "--version"])

    def once(self):
        fresh(self.home)
        database = os.path.join(self.home, "plocate.db")
        seconds, _ = run(
            [
                "updatedb",
                "--database-root", self.corpus,
                "--output", database,
                "--require-visibility", "no",
                "--prune-bind-mounts", "no",
                "--prunepaths", "",
                "--prunefs", "",
                "--prunenames", "",
            ]
        )
        self.index_size = os.path.getsize(database)
        _, output = run(["plocate", "--database", database, "--count", self.corpus])
        return seconds, int(output.strip())

    def cleanup(self):
        shutil.rmtree(self.home, ignore_errors=True)


def empty_linux_cache():
    subprocess.run(["sync"], check=True)
    with open("/proc/sys/vm/drop_caches", "w") as knob:
        knob.write("3\n")


# ----------------------------------------------------------------- Windows


class EverythingProgram:
    """One Everything, started and stopped for each index.

    It is told nothing about what to index on the command line; that is in
    its settings file. Which lines it wants there is learnt from the file
    it writes itself when it is first run with none.
    """

    WINDOW = "EVERYTHING_TASKBAR_NOTIFICATION"
    WM_USER = 0x0400
    IS_DB_LOADED = 401

    def __init__(self, folder, scratch, name="everything"):
        import ctypes
        from ctypes import wintypes

        self.exe = os.path.join(folder, "Everything.exe")
        self.es = os.path.join(folder, "es.exe")
        self.home = os.path.join(scratch, name)
        self.ini = os.path.join(self.home, "Everything.ini")
        self.db = os.path.join(self.home, "Everything.db")
        self.defaults = None
        self.process = None
        self.ctypes = ctypes
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.FindWindowW.restype = wintypes.HWND
        user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
        user32.SendMessageTimeoutW.restype = ctypes.c_size_t
        user32.SendMessageTimeoutW.argtypes = [
            wintypes.HWND, wintypes.UINT, ctypes.c_size_t, ctypes.c_ssize_t,
            wintypes.UINT, wintypes.UINT, ctypes.POINTER(ctypes.c_size_t),
        ]
        user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
        self.user32 = user32
        self.wintypes = wintypes
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.OpenProcess.restype = wintypes.HANDLE
        kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
        kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        self.kernel32 = kernel32

        class Memory(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
                (name, ctypes.c_size_t)
                for name in ("peak", "working", "a", "b", "c", "d", "pagefile", "peak_pagefile")
            ]

        self.Memory = Memory
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Memory), wintypes.DWORD]
        self.psapi = psapi
        self.version = self.file_version()

    def open(self):
        """The running Everything, to ask how busy it is."""
        pid = self.wintypes.DWORD(0)
        self.user32.GetWindowThreadProcessId(self.window(), self.ctypes.byref(pid))
        return self.kernel32.OpenProcess(0x1000 | 0x0400, False, pid.value)

    def usage(self, handle):
        """The processor seconds it has used, and its memory at the most."""
        times = [self.wintypes.FILETIME() for _ in range(4)]
        self.kernel32.GetProcessTimes(handle, *[self.ctypes.byref(t) for t in times])
        used = sum((t.dwHighDateTime << 32) | t.dwLowDateTime for t in times[2:]) / 1e7
        memory = self.Memory()
        memory.cb = self.ctypes.sizeof(memory)
        self.psapi.GetProcessMemoryInfo(handle, self.ctypes.byref(memory), memory.cb)
        return used, memory.peak

    def file_version(self):
        return powershell(f"(Get-Item '{self.exe}').VersionInfo.ProductVersion")

    def window(self):
        return self.user32.FindWindowW(self.WINDOW, None)

    def loaded(self):
        window = self.window()
        if not window:
            return False
        answer = self.ctypes.c_size_t(0)
        sent = self.user32.SendMessageTimeoutW(
            window, self.WM_USER, self.IS_DB_LOADED, 0, 0x0002, 200, self.ctypes.byref(answer)
        )
        return bool(sent) and answer.value != 0

    def start(self, timeout=900):
        """Start it; the seconds until it says its database is there."""
        started = self.started = time.perf_counter()
        self.process = subprocess.Popen(
            [self.exe, "-startup", "-config", self.ini, "-db", self.db],
            stdin=subprocess.DEVNULL,
        )
        while not self.loaded():
            if time.perf_counter() - started > timeout:
                self.kill()
                raise Failed("Everything did not finish its database")
            time.sleep(0.002)
        return time.perf_counter() - started

    def count(self, search=None):
        command = [self.es, "-get-result-count"]
        if search:
            command.append(search)
        return int(run(command, timeout=120)[1].strip())

    def stop(self):
        """Ask it to end, which is when it writes its database."""
        started = time.perf_counter()
        subprocess.run([self.exe, "-exit"], stdin=subprocess.DEVNULL, timeout=120)
        while self.window():
            if time.perf_counter() - started > 120:
                self.kill()
                raise Failed("Everything did not end")
            time.sleep(0.005)
        if self.process:
            try:
                self.process.wait(timeout=60)
            except subprocess.TimeoutExpired:
                self.kill()
        self.process = None
        return time.perf_counter() - started

    def kill(self):
        subprocess.run(
            ["taskkill", "/F", "/IM", "Everything.exe"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.process = None

    def learn(self):
        """Run once as it comes: every drive it finds. Returns the seconds
        and how much it listed, and keeps the settings it wrote."""
        fresh(self.home)
        seconds = self.start()
        entries = self.count()
        self.stop()
        with open(self.ini, encoding="utf-8-sig", errors="replace") as ini:
            self.defaults = ini.read()
        return seconds, entries

    def write(self, changes):
        text = self.defaults
        for key, value in changes.items():
            line = re.compile(rf"^{re.escape(key)}=.*$", re.MULTILINE)
            if line.search(text):
                text = line.sub(lambda _: f"{key}={value}", text, count=1)
            else:
                text = text.rstrip("\n") + f"\n{key}={value}\n"
        fresh(self.home)
        with open(self.ini, "w", encoding="utf-8") as ini:
            ini.write(text)

    def setting(self, key):
        found = re.search(rf"^{re.escape(key)}=(.*)$", self.defaults, re.MULTILINE)
        return found.group(1).strip() if found else ""

    def drives(self):
        return [p.strip().strip('"') for p in self.setting("ntfs_volume_paths").split(",")]

    def only_drive(self, drive):
        """The settings with which the one drive is indexed and no other."""
        drive = drive.rstrip("\\").upper() if drive else None
        includes = ["1" if d.upper().rstrip("\\") == drive else "0" for d in self.drives()]
        if drive and "1" not in includes:
            raise Failed(f"Everything knows no drive {drive}: {self.drives()}")
        return {
            "auto_include_fixed_volumes": "0",
            "auto_include_removable_volumes": "0",
            "auto_include_fixed_refs_volumes": "0",
            "auto_include_removable_refs_volumes": "0",
            "ntfs_volume_includes": ",".join(includes),
        }

    def a_list(self, path):
        """A path as one of a list in the settings file, written the way
        the lists there are written."""
        example = self.setting("ntfs_volume_guids") + self.setting("ntfs_volume_paths")
        if "\\\\\\\\" in example:
            path = path.replace("\\", "\\\\")
        return f'"{path}"' if '"' in example else path


class Everything:
    """A first index by Everything: of a drive, from its file table, or of
    a folder, by going through it."""

    def __init__(self, program, corpus, drive=None, folder=None, contents=False, beta=False):
        self.program = program
        self.corpus = corpus
        self.drive = drive
        self.folder = folder
        self.contents = contents
        self.tool = "Everything " + program.version + (" (beta)" if beta else "")
        if contents:
            self.what = "names and contents"
        elif drive:
            self.what = "names, from the file table of the drive"
        elif folder:
            self.what = "names"
        else:
            # What of the times above is Everything coming up at all.
            self.what = "nothing: the program starts and has an empty index"
        self.index_size = None
        self.closing = []
        self.waited = False

    def once(self):
        program = self.program
        changes = program.only_drive(self.drive)
        if self.folder:
            changes["folders"] = program.a_list(self.folder)
        if self.contents:
            changes["content_indexing_enabled"] = "1"
            changes["content_indexing_include_only_files"] = ";".join(
                "*." + ending for ending in TEXT_ENDINGS
            )
        program.write(changes)
        try:
            seconds = program.start()
            if self.contents:
                seconds = self.read_contents()
            search = self.corpus.rstrip("\\") + "\\" if self.corpus else None
            entries = program.count(search)
            while self.expected and entries < self.expected * 0.98:
                # Not all there when it said its database was: the time
                # is the one at which the rest has come.
                if time.perf_counter() - program.started > 600:
                    raise Failed(f"Everything holds {entries} entries of {self.expected}")
                time.sleep(0.02)
                entries = program.count(search)
                seconds = time.perf_counter() - program.started
                self.waited = True
        finally:
            self.closing.append(program.stop())
        self.index_size = os.path.getsize(program.db) if os.path.exists(program.db) else None
        return seconds, entries

    expected = None

    def read_contents(self):
        """Everything says its database is there when it has the names,
        and reads the contents after that. Nothing says when it is done
        but that it stops working: the time is that of the last moment it
        used the processor, seen every twentieth of a second."""
        program = self.program
        handle = program.open()
        try:
            used, _ = program.usage(handle)
            last = time.perf_counter()
            while time.perf_counter() - last < 2.0:
                if time.perf_counter() - program.started > 1800:
                    raise Failed("Everything did not come to rest")
                time.sleep(0.05)
                now, peak = program.usage(handle)
                if now - used > 0.005:
                    used, last = now, time.perf_counter()
            self.memory = peak
        finally:
            program.kernel32.CloseHandle(handle)
        self.searches = {}
        for query in SEARCHES:
            program.count("content:" + query)
            started = time.perf_counter()
            results = program.count("content:" + query)
            self.searches[query] = {
                "seconds": round(time.perf_counter() - started, 4),
                "results": results,
            }
        if not any(search["results"] for search in self.searches.values()):
            raise Failed("Everything found nothing in the contents")
        return last - program.started

    def cleanup(self):
        pass


class VirtualDisk:
    """The disk the corpus is on, which can be taken away and attached
    again: after that Windows has nothing of it in memory."""

    def __init__(self, vhd, corpus, scratch):
        self.vhd = vhd
        self.corpus = corpus
        self.script = os.path.join(scratch, "diskpart.txt")

    def diskpart(self, *lines):
        with open(self.script, "w") as script:
            script.write(f'select vdisk file="{self.vhd}"\n')
            script.write("\n".join(lines) + "\n")
        run(["diskpart", "/s", self.script], timeout=300)

    def remount(self):
        self.diskpart("detach vdisk")
        self.diskpart("attach vdisk")
        waited = time.perf_counter()
        while not os.path.isdir(self.corpus):
            if time.perf_counter() - waited > 60:
                raise Failed(f"{self.corpus} did not come back")
            time.sleep(0.1)
        time.sleep(1.0)


# ------------------------------------------------------------------ report


def powershell(script):
    try:
        return run(["powershell", "-NoProfile", "-Command", script], timeout=120)[1].strip()
    except Exception:
        return "?"


def machine():
    facts = {"system": platform.platform(), "cores": os.cpu_count()}
    if WINDOWS:
        facts["processor"] = powershell("(Get-CimInstance Win32_Processor).Name")
        facts["memory_gb"] = powershell(
            "[math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB)"
        )
        facts["system"] = powershell("(Get-CimInstance Win32_OperatingSystem).Caption")
        # Defender reading along makes every opened file slower.
        facts["defender_realtime"] = powershell("(Get-MpComputerStatus).RealTimeProtectionEnabled")
        return facts
    try:
        with open("/proc/cpuinfo") as info:
            for line in info:
                if line.startswith("model name"):
                    facts["processor"] = line.split(":", 1)[1].strip()
                    break
        with open("/proc/meminfo") as info:
            facts["memory_gb"] = round(int(info.readline().split()[1]) / 1e6)
        with open("/etc/os-release") as release:
            for line in release:
                if line.startswith("PRETTY_NAME="):
                    facts["system"] = line.split("=", 1)[1].strip().strip('"')
        facts["kernel"] = platform.release()
    except Exception as error:  # the times are worth having without these
        facts["note"] = str(error)
    return facts


def filesystem(path):
    try:
        if WINDOWS:
            return powershell(f"(Get-Volume -DriveLetter '{path[0]}').FileSystem")
        return run(["findmnt", "--noheadings", "--output", "FSTYPE", "--target", path])[1].strip()
    except Exception:
        return "?"


def seconds_text(times):
    if not times:
        return "—"
    middle = statistics.median(times)
    text = f"{middle:.2f} s" if middle < 10 else f"{middle:.1f} s"
    return f"{text} ({min(times):.2f}–{max(times):.2f})"


def table(results):
    lines = [
        "| Program | What it indexes | Cold | Warm | Entries | Index on disk |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for r in results:
        if r.get("error"):
            lines.append(f"| {r['tool']} | {r['what']} | failed | | | |")
            continue
        entries = f"{r['entries']:,}" if r.get("entries") is not None else "?"
        size = f"{r['index_size'] / 1e6:.1f} MB" if r.get("index_size") else "?"
        lines.append(
            f"| {r['tool']} | {r['what']} | {seconds_text(r['cold'])} | "
            f"{seconds_text(r['warm'])} | {entries} | {size} |"
        )
    return "\n".join(lines)


def searches_table(results):
    lines = [
        "| Program | Contents of | Most memory while indexing | "
        + " | ".join(f"`{query}`" for query in SEARCHES)
        + " |",
        "| --- | --- | --- |" + " --- |" * len(SEARCHES),
    ]
    for r in results:
        if not r.get("searches"):
            continue
        cells = []
        for query in SEARCHES:
            search = r["searches"].get(query, {})
            own = f", of which the search {search['own_account']}" if search.get("own_account") else ""
            cells.append(f"{search.get('seconds', 0) * 1000:.0f} ms{own} ({search.get('results')} files)")
        files = f"{r['content_files']:,} files" if r.get("content_files") else "?"
        memory = f"{r['memory'] / 1e6:.0f} MB" if r.get("memory") else "?"
        lines.append(f"| {r['tool']} | {files} | {memory} | " + " | ".join(cells) + " |")
    return "\n".join(lines) if len(lines) > 2 else ""


def measure(case, runs, empty_cache, scope):
    result = {"tool": case.tool, "what": case.what, "scope": scope, "cold": [], "warm": []}
    print(f"-- {case.tool}: {case.what} ({scope})", flush=True)
    try:
        if hasattr(case, "prepare"):
            case.prepare()
        entries = None
        if empty_cache:
            for _ in range(runs):
                empty_cache()
                # The files are to be read from the disk, not the program
                # that reads them: one with many libraries would pay for
                # those here.
                if hasattr(case, "load"):
                    case.load()
                seconds, entries = case.once()
                result["cold"].append(round(seconds, 4))
                print(f"   cold {seconds:.3f} s, {entries} entries", flush=True)
        else:
            case.once()  # so that every warm run is one
        for _ in range(runs):
            seconds, entries = case.once()
            result["warm"].append(round(seconds, 4))
            print(f"   warm {seconds:.3f} s, {entries} entries", flush=True)
        result["entries"] = entries
        result["index_size"] = case.index_size
        if getattr(case, "own_account", None):
            result["own_account"] = case.own_account
        for extra in ("searches", "content_files", "memory"):
            if getattr(case, extra, None):
                result[extra] = getattr(case, extra)
        if getattr(case, "closing", None):
            result["closing"] = [round(s, 4) for s in case.closing]
            result["waited_for_entries"] = case.waited
    except Exception as error:
        result["error"] = str(error)
        print(f"   FAILED: {error}", flush=True)
    finally:
        try:
            case.cleanup()
        except Exception:
            pass
    return result


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--corpus", required=True, help="the folder to index")
    parser.add_argument("--anything", help="anything-cli, as built for release")
    parser.add_argument("--everything", help="Windows: the folder with Everything.exe and es.exe")
    parser.add_argument(
        "--everything-beta",
        help="Windows: the same of the Everything in the making (1.5), which can index contents",
    )
    parser.add_argument("--vhd", help="Windows: the virtual disk the corpus is on, for cold runs")
    parser.add_argument("--also-drive", help="Windows: a whole drive to index as well, e.g. C:")
    parser.add_argument("--scratch", help="where the indexes are put (default: beside the corpus)")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--no-contents", action="store_true", help="leave out names with contents")
    parser.add_argument("--out", help="write the results here as JSON")
    args = parser.parse_args()

    corpus = os.path.abspath(args.corpus)
    scratch = fresh(os.path.abspath(args.scratch or corpus.rstrip("\\/") + "-indexes"))
    files, folders, size, text = count_corpus(corpus)
    expected = files + folders
    report = {
        "machine": machine(),
        "corpus": {
            "files": files,
            "folders": folders,
            "bytes": size,
            "text_files_by_ending": text[0],
            "text_bytes_by_ending": text[1],
            "filesystem": filesystem(corpus),
        },
        "runs": args.runs,
        "results": [],
    }
    print(json.dumps({k: report[k] for k in ("machine", "corpus")}, indent=2), flush=True)

    empty_cache = None
    cases = []
    if WINDOWS:
        if args.vhd:
            empty_cache = VirtualDisk(args.vhd, corpus, scratch).remount
        drive = corpus[:2]
        program = None
        if args.everything:
            program = EverythingProgram(args.everything, scratch)
            program.kill()
            seconds, entries = program.learn()
            print(f"Everything as it comes: {entries} entries of {program.drives()} in {seconds:.2f} s")
            print(program.defaults, flush=True)
            report["everything_defaults"] = {
                "seconds": round(seconds, 3),
                "entries": entries,
                "drives": program.drives(),
            }
            cases.append((Everything(program, None), "corpus"))
            case = Everything(program, corpus, drive=drive)
            case.expected = expected
            cases.append((case, "corpus"))
        if args.anything:
            cases.append((Anything(args.anything, corpus, scratch, False, file_table=True), "corpus"))
        if program:
            case = Everything(program, corpus, folder=corpus)
            case.expected = expected
            cases.append((case, "corpus"))
        if args.anything:
            cases.append((Anything(args.anything, corpus, scratch, False), "corpus"))
            if not args.no_contents:
                cases.append((Anything(args.anything, corpus, scratch, True), "corpus"))
        if args.everything_beta and not args.no_contents:
            beta = EverythingProgram(args.everything_beta, scratch, "everything-beta")
            beta.kill()
            seconds, entries = beta.learn()
            print(f"Everything {beta.version} as it comes: {entries} entries in {seconds:.2f} s")
            case = Everything(beta, corpus, folder=corpus, beta=True)
            case.expected = expected
            cases.append((case, "corpus"))
            case = Everything(beta, corpus, folder=corpus, contents=True, beta=True)
            case.expected = expected
            case.content_files = text[0]
            cases.append((case, "corpus"))
        if args.also_drive:
            whole = args.also_drive.rstrip("\\")
            if program:
                cases.append((Everything(program, None, drive=whole), whole))
            if args.anything:
                cases.append(
                    (
                        Anything(args.anything, corpus, scratch, False, file_table=True, root=whole + "\\"),
                        whole,
                    )
                )
    else:
        try:
            empty_linux_cache()
            empty_cache = empty_linux_cache
        except OSError as error:
            print(f"no cold runs: the cache cannot be emptied ({error})")
        if shutil.which("fsearch"):
            cases.append((FSearch(corpus, scratch), "corpus"))
        if shutil.which("updatedb") and shutil.which("plocate"):
            cases.append((Plocate(corpus, scratch), "corpus"))
        if args.anything:
            cases.append((Anything(args.anything, corpus, scratch, False), "corpus"))
            if not args.no_contents:
                cases.append((Anything(args.anything, corpus, scratch, True), "corpus"))

    for case, scope in cases:
        # A whole system drive cannot be taken away, and is not asked for
        # as often: it is there to show the order of size.
        whole = scope != "corpus"
        report["results"].append(
            measure(case, min(args.runs, 3) if whole else args.runs, None if whole else empty_cache, scope)
        )

    shutil.rmtree(scratch, ignore_errors=True)
    lines = [
        f"{files:,} files in {folders:,} folders, {size / 1e6:.0f} MB, on {report['corpus']['filesystem']}; "
        f"{report['machine'].get('processor', '?')}, {report['machine']['cores']} cores, "
        f"{report['machine'].get('memory_gb', '?')} GB; {report['machine']['system']}. "
        f"Median of {args.runs} runs, with the fastest and the slowest.",
        "",
        table([r for r in report["results"] if r["scope"] == "corpus"]),
    ]
    searching = searches_table(report["results"])
    if searching:
        lines += [
            "",
            "Searching the contents, once indexed (a whole run of the command line program each time):",
            "",
            searching,
        ]
    for scope in sorted({r["scope"] for r in report["results"]} - {"corpus"}):
        lines += ["", f"The whole of {scope}:", "", table([r for r in report["results"] if r["scope"] == scope])]
    text = "\n".join(lines)
    print("\n" + text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as out:
            out.write(text + "\n")
    if args.out:
        with open(args.out, "w", encoding="utf-8") as out:
            json.dump(report, out, indent=2)
    if any(r.get("error") for r in report["results"]):
        sys.exit(1)


if __name__ == "__main__":
    main()
