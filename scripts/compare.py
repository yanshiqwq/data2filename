#!/usr/bin/env python3
"""Interleaved D2F CLI comparison. Unix requires cc. Run on the target filesystem."""
import argparse
import ctypes as ct
import hashlib
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
import sys
import tempfile
import time

# A small launcher avoids inheriting the Python interpreter's RSS high-water mark.
UNIX = r"""
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static double now(void){
    struct timespec ts;
    if(clock_gettime(CLOCK_MONOTONIC,&ts)) exit(125);
    return ts.tv_sec + 1e-9 * ts.tv_nsec;
}
int main(int argc, char **argv) {
    if(argc<2) return 123;
    double start = now();
    pid_t pid = fork();
    if(pid<0) return 122;
    if(!pid){ execv(argv[1],argv+1); perror(argv[1]); _exit(127); }
    struct rusage ru={0}; int status=0;
    while(wait4(pid,&status,0,&ru)<0) if(errno!=EINTR) return 121;
    fprintf(stderr,"\nMEASURE %.9f %ld\n",now()-start,(long)ru.ru_maxrss);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128+WTERMSIG(status);
}
"""

def windows_measure(argv):
    class Counters(ct.Structure):
        _fields_ = [("cb", ct.c_uint32), ("faults", ct.c_uint32),
                    ("peak", ct.c_size_t), ("rest", ct.c_size_t * 7)]
    api = ct.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
    api.argtypes = [ct.c_void_p, ct.POINTER(Counters), ct.c_uint32]
    api.restype = ct.c_int
    counters = Counters()
    counters.cb = ct.sizeof(counters)
    peak = 0
    with tempfile.TemporaryFile() as log:
        start = time.perf_counter()
        with subprocess.Popen(argv, stdout=log, stderr=subprocess.STDOUT) as proc:
            while True:
                if api(int(proc._handle), ct.byref(counters), counters.cb):
                    peak = max(peak, counters.peak)
                if proc.returncode is not None:
                    break
                try:
                    proc.wait(timeout=0.001)
                    elapsed = time.perf_counter()-start
                except subprocess.TimeoutExpired:
                    pass
            log.seek(0)
            output = log.read()
            if proc.returncode:
                raise RuntimeError((argv, proc.returncode, output))
            if not peak:
                raise RuntimeError("GetProcessMemoryInfo returned no peak working set")
    return elapsed, peak, output

def make_meter(root):
    if os.name == "nt":
        return windows_measure
    launcher = root/"meter"
    subprocess.run(["cc", "-O2", "-x", "c", "-", "-o", launcher],
                   input=UNIX.encode(), check=True)
    def measure(argv):
        p = subprocess.run([launcher, *argv], capture_output=True)
        if p.returncode:
            raise RuntimeError((argv, p.returncode, p.stderr, p.stdout))
        _, wall, rss = p.stderr.splitlines()[-1].split()
        size = int(rss) * (1 if sys.platform == "darwin" else 1024)
        if not size:
            raise RuntimeError("wait4 returned no RSS")
        return float(wall), size, p.stdout
    return measure

def sample(size):
    # Same xorshift stream as scripts/smoke_benchmark.py.
    x = 0x8F319A27D45B61C3
    data = bytearray(size)
    for i in range(size):
        x ^= (x << 13) & 0xFFFFFFFFFFFFFFFF
        x ^= x >> 7
        x ^= (x << 17) & 0xFFFFFFFFFFFFFFFF
        data[i] = (x >> 24) & 255
    return bytes(data)

def file_names(box):
    names = []
    with os.scandir(box) as entries:
        for f in entries:
            if not f.is_file(follow_symlinks=False) or f.stat(follow_symlinks=False).st_size:
                raise ValueError(f"expected empty regular file: {f.path}")
            names.append(f.name)
    if not names:
        raise ValueError("empty dataset")
    return sorted(names)

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--rounds", type=int, default=5)
    p.add_argument("--size", type=int, default=1048576, help="input bytes")
    p.add_argument("--work-dir", type=Path, default=Path.cwd())
    p.add_argument("--json", type=Path)
    p.add_argument("--warmups", type=int, default=0, help="excluded warmup pairs")
    args = p.parse_args()
    if args.rounds < 1 or args.size < 1 or args.warmups < 0:
        p.error("rounds and size must be positive, warmups nonnegative")
    binaries = {k: getattr(args,k).resolve(strict=True) for k in ("baseline","candidate")}
    data = sample(args.size)
    results = {"platform": platform.platform(), "machine": platform.machine(),
               "input_bytes": len(data), "input_sha256": hashlib.sha256(data).hexdigest(),
               "executables": {k: hashlib.sha256(v.read_bytes()).hexdigest() for k,v in binaries.items()},
               "warmup_pairs": args.warmups, "rounds": args.rounds, "samples": []}
    print(json.dumps(results), flush=True)
    reference = None
    with tempfile.TemporaryDirectory(prefix="d-", dir=args.work_dir.resolve()) as work:
        root = Path(work)
        meter = make_meter(root)
        src = root/("sample_1MiB.binary" if args.size == 1048576 else "sample.binary")
        src.write_bytes(data)
        for index in range(-args.warmups, args.rounds):
            for label in list(binaries)[::(-1 if index%2 else 1)]:
                with tempfile.TemporaryDirectory(prefix="", dir=root) as run:
                    box, out = Path(run)/"b", Path(run)/"r"
                    row = {"round": index+1, "binary": label}
                    for op, command in (("encode", [src,box]), ("inspect", [box]), ("decode", [box,out])):
                        seconds, rss, stdout = meter([binaries[label],op,*command])
                        if op == "inspect" and b"Status: complete" not in stdout:
                            raise RuntimeError(("inspect did not report complete", stdout))
                        row[op+"_ms"] = seconds*1e3
                        row[op+"_peak_bytes"] = rss
                        if op=="encode":
                            names = file_names(box)
                            if reference is None:
                                reference = names
                                results["files"] = len(names)
                                results["names_sha256"] = hashlib.sha256("\n".join(names).encode()).hexdigest()
                            elif names != reference:
                                raise ValueError(f"filename mismatch in round {index+1} for {label}")
                    if out.read_bytes() != data:
                        raise ValueError("restored content mismatch")
                    row["roundtrip_ms"] = row["encode_ms"] + row["decode_ms"]
                    if index>=0:
                        results["samples"].append(row)
                    print(json.dumps(row), flush=True)
    fields = list(row)[2:]
    results["medians"] = medians = {}
    for label in binaries:
        rows = [r for r in results["samples"] if r["binary"]==label]
        medians[label] = {k:median(r[k] for r in rows) for k in fields}
        medians[label]["roundtrip_mib_s"] = args.size*1000/1048576/medians[label]["roundtrip_ms"]
    results["speedup"] = {k:medians["baseline"][k]/medians["candidate"][k] for k in fields if k.endswith("_ms")}
    print(json.dumps({k:v for k,v in results.items() if k!="samples"},indent=2))
    if args.json:
        args.json.write_text(json.dumps(results, indent=2)+"\n", encoding="utf-8")

if __name__=="__main__":
    main()
