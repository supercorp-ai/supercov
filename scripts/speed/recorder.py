"""Measure rustc on Supercov's recorder, separately from any project build."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

# Layout sizes and digests from semver 1.0.23, bytes 1.7.2 and Supercov.
layouts = {
    "semver": (1428, 626, 208, 43, 14, "0e0a00b5908d",
               "f9ce5594b586749db6ca5ffa62ef51a3b957d297c481390b11863c71372e5dac"),
    "bytes": (2300, 2012, 243, 58, 23, "9902339d06b2",
              "e164dad4f94030d25be193870941066f94a9016332e303155392c3429398330e"),
    "supercov": (287403, 99711, 28222, 41, 41, "25bcd36d90fa",
                 "5b8c920da98af82b4e8e5bcb8bb6201a461b6c84370e9d7ee11aa713773ab6b7"),
}
options = {
    "current": [],
    "single": ["-Ccodegen-units=1"],
    "two": ["-Ccodegen-units=2"],
    "separate": ["-Clto=off"],
    "pair": ["-Clto=off", "-Ccodegen-units=2"],
    "four": ["-Clto=off", "-Ccodegen-units=4"],
}
template = Path("crates/supercov-engine/runtime-assets/rust-region-runtime.rs").read_text()


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def source(layout):
    hits, assertions, decisions, cfgs, stamps, token, expected = layout
    text = template
    for key, value in {
        "HITS": hits, "ASSERTIONS": assertions, "DECISIONS": decisions,
        "CFGS": cfgs, "STAMPS": stamps, "TOKEN": token, "INLINE": "never",
        "REGION_EXPORT": "__supercov_region_native",
        "CLEAR_EXPORT": "__supercov_clear_native",
    }.items():
        text = text.replace("__SUPERCOV_" + key + "__", str(value))
    assert digest(text.encode()) == expected
    return text


def check(region, layout, kind, slots):
    """Check all sequence numbers and normalize only the single thread ID."""
    hits, assertions, decisions, cfgs, stamps, _, _ = layout
    data = bytearray(region.read_bytes())
    assert data[:8] == b"SCVRGN01"
    body = (hits + assertions + stamps + (cfgs + 7) // 8) * 8 + decisions * 256
    start = 128 + (((body + 4095) // 4096 + 63) // 64) * 8
    amount = {"hit": 6, "branch": 6, "vectors": 4, "wide": 8}[kind] * slots
    assert struct.unpack_from("<I", data, 40)[0] == amount
    offsets = []
    if kind in ("hit", "branch"):
        count = (5 if kind == "hit" else 2) * slots
        offsets.extend(start + 8 * n for n in range(count))
    if kind == "hit":
        offsets.extend(start + 8 * (hits + n) for n in range(slots))
    else:
        width = {"branch": 2, "vectors": 4, "wide": 8}[kind]
        for n in range(slots * (2 if kind == "branch" else 1)):
            base = start + (hits + assertions) * 8 + n * 256
            for index in range(width):
                entry = base + index * 32
                assert data[entry] == 2
                offsets.append(entry + 8)
    assert len(offsets) == amount
    threads, seen = set(), set()
    for offset in offsets:
        thread, sequence = struct.unpack_from("<II", data, offset)
        threads.add(thread)
        seen.add(sequence)
        data[offset:offset+4] = bytes(4)
    assert len(threads) == 1 and 0 not in threads
    assert seen == set(range(1, amount + 1))
    return digest(data)


def run(args, **env):
    start = time.perf_counter_ns() if measure else 0
    output = subprocess.check_output(args, env=dict(os.environ, **env), timeout=70)
    return (time.perf_counter_ns() - start if measure else None), output


def compare(project, root):
    layout = layouts[project]
    name = "supercov_collector_" + layout[5]
    slots = 4096 if project == "supercov" else 64
    code = root / "collector.rs"
    code.write_text(source(layout))
    harness = root / "probe.rs"
    harness.write_text(probe.replace("CRATE", name).replace("COUNT", str(slots)))
    expected = {}
    library = root / ("lib" + name + ".rlib")
    exe = root / "probe"
    # Rotate first position and reverse the second set of rotations.
    order = list(options)
    for rep in range(-1, 2 * len(options) if measure else 1):
        rotation = rep % len(order)
        labels = order[rotation:] + order[:rotation]
        if rep >= len(order):
            labels.reverse()
        for label in labels:
            elapsed, _ = run(["rustc", "--edition=2021", "--crate-name", name,
                              "--crate-type=rlib", "-O", *options[label],
                              "--out-dir", root, code])
            row = dict(project=project, round=rep, label=label, build=elapsed,
                       bytes=library.stat().st_size, tests={})
            if project == "supercov" or rep == -1:
                row["link"], _ = run(["rustc", "--edition=2021", "--extern",
                                      f"{name}={library}", "-Copt-level=2",
                                      "--out-dir", root, harness])
                for kind in ("hit", "branch", "vectors", "wide"):
                    with tempfile.TemporaryDirectory(dir=root) as evidence:
                        cost, out = run([exe, "4000000", kind], SUPERCOV_RUST_EVIDENCE_DIR=evidence)
                        region, = Path(evidence).iterdir()
                        facts = (check(region, layout, kind, slots), out.decode().strip())
                        assert expected.setdefault(kind, facts) == facts
                        row["tests"][kind] = dict(time=cost, digest=facts[0], result=facts[1])
                exe.unlink()
            library.unlink()
            results.append(row)
        print(project, rep, flush=True)


probe = r"""
extern crate CRATE as native;
use native::recorder::*;
static C: Collector = Collector::new(&[(1, true), (2, false)], (1, 128));
const N: u32 = COUNT;
fn main() {
    let n = std::env::args().nth(1).unwrap().parse::<u32>().unwrap();
    let ctx = std::env::args().nth(2).unwrap();
    let mut out = 0;
    for i in 0..n {
        let slot = i & (N - 1);
        let value = i & N != 0;
        match ctx.as_str() {
            "hit" => {
                C.hit(slot);
                C.hit_pair(N + slot, 2 * N + slot);
                C.hit(3 * N + slot);
                C.assertion_hit(slot, 4 * N + slot);
            }
            "branch" => {
                out += C.branch(value, slot, slot, slot + N) as u64;
                out += C.single_condition(!value, slot + N) as u64;
            }
            "vectors" => {
                let mut frame = DecisionFrame::new(slot, 2);
                let a = condition(value, &mut frame, 0);
                let b = condition(i & (2 * N) != 0, &mut frame, 1);
                out += C.decision(a && b, &mut frame) as u64;
            }
            "wide" => {
                let mut frame = DecisionFrame::new(slot, 3);
                let a = condition(value, &mut frame, 0);
                let b = condition(i & (2 * N) != 0, &mut frame, 1);
                let c = condition(i & (4 * N) != 0, &mut frame, 2);
                out += C.decision(a ^ b ^ c, &mut frame) as u64;
            }
            _ => panic!(),
        }
    }
    println!("{}", out);
}
"""

if __name__ == "__main__":
    measure = sys.platform == "linux"
    compiler = subprocess.check_output(["rustc", "-vV"], text=True)
    assert compiler.startswith("rustc 1.95.0 ")
    results = []
    with tempfile.TemporaryDirectory() as temp:
        for project in layouts:
            compare(project, Path(temp))
    if measure:
        report = dict(compiler=compiler, flags=options, results=results)
        Path("recorder.json").write_text(json.dumps(report, indent=2) + "\n")
