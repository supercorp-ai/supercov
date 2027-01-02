"""Compare the sources the two CLIs actually leave for Cargo."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile


# Same revisions and cargo test commands as the Rust coverage comparison.
PROJECTS = [
    ("rust-semver", "https://github.com/dtolnay/semver", "1.0.23",
     "69efd3cc770ead273a06ad1788477b3092996d29", "cargo test --tests", "src/lib.rs"),
    ("rust-ripgrep", "https://github.com/BurntSushi/ripgrep", "14.1.1",
     "4649aa9700619f94cf9c66876e9549d83420e16c", "cargo test --workspace --tests", "crates/core/main.rs"),
    ("rust-bytes", "https://github.com/tokio-rs/bytes", "v1.7.2",
     "d7c1d658d90c922eeee1dbc29bc6f6fd9a1a1a66", "cargo test --tests", "src/bytes.rs"),
    ("rust-serde-json", "https://github.com/serde-rs/json", "v1.0.128",
     "d96b1d9b643b49a0bb92a8cf280daf6aa08f37cc", "cargo test --tests", "src/value/mod.rs"),
    ("rust-url", "https://github.com/servo/rust-url", "v2.5.4",
     "d77dfb467f8dd0c1fa181b3dfbc46e7cbe252021", "cargo test --package url --tests", "url/src/parser.rs"),
    ("rust-indexmap", "https://github.com/indexmap-rs/indexmap", "2.7.0",
     "539b40115139a0394a3b84386c133810655051d2", "cargo test --tests", "src/util.rs"),
    ("rust-chrono", "https://github.com/chronotope/chrono", "v0.4.39",
     "8b863490d88ba098038392c8aa930012ffd0c439", "cargo test --tests", "src/weekday.rs"),
    ("rust-itertools", "https://github.com/rust-itertools/itertools", "v0.13.0",
     "d5084d15e959b85d89a49e5cd33ad6267bc541a3", "cargo test --tests", "src/size_hint.rs"),
]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sources(directory):
    return {str(path.relative_to(directory)): digest(path)
            for path in sorted(directory.rglob("*"))
            if path.is_file() and (path.suffix == ".rs" or path.name in {"Cargo.toml", "Cargo.lock"})
            and ".git" not in path.relative_to(directory).parts
            and "target" not in path.relative_to(directory).parts}


def prepared(copied, edit):
    # The engine source digest contributes to the manifest token, crate stamps
    # and Cargo selection. Keep the raw hashes and these exact values as well.
    raw = sources(copied)
    assert edit in raw and "Cargo.lock" in raw
    collector = ".supercov/recorder/collector.rs"
    declaration = rb'const TOKEN: &\[u8\] = b"([0-9a-f]{12})";'
    token, = re.findall(declaration, (copied / collector).read_bytes())
    selection = None
    stamps = {}
    canonical = dict(raw)
    for name in raw:
        if not name.endswith(".rs"):
            continue
        text = (copied / name).read_bytes()
        if token not in text:
            continue
        found, = re.findall(declaration, text)
        assert found == token
        if name != collector:
            suffix = hashlib.sha256(name.encode()).hexdigest()[:12].encode()
            for symbol in [b"__supercov_region_", b"__supercov_clear_"]:
                assert text.count(symbol + token + suffix + b"()") == 1
            pattern = rb'(native::Collector::new\(COMPILED, \(\d+, )(\d+)(\)\);)'
            (_, stamp, _), = re.findall(pattern, text)
            assert 0 < int(stamp) < 2**64 and int(stamp) % 2
            stamps[name] = stamp.decode()
            text = re.sub(pattern, rb'\g<1>STAMP\g<3>', text)
            key, = re.findall(rb'option_env!\("(SUPERCOV_BUILD_[0-9a-f]{64})"\)', text)
            assert selection is None or selection == key
            selection = key
            assert text.count(key) == 1
            text = text.replace(key, b"SUPERCOV_BUILD_SELECTION")
        for prefix in [b'const TOKEN: &[u8] = b"', b'SUPERCOV_RUST_EVIDENCE_DIR_',
                       b'extern crate supercov_collector_', b'__supercov_region_', b'__supercov_clear_']:
            text = text.replace(prefix + token, prefix + b'TOKEN')
        assert token not in text, name
        canonical[name] = hashlib.sha256(text).hexdigest()
    assert stamps
    return {"sources": canonical, "raw": raw, "token": token.decode(),
            "selection": selection.decode(), "stamps": stamps}


def collect(root, binary, command, edit):
    def measure():
        result = subprocess.run([binary, "--", *command.split()], cwd=root, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True)
        if result.returncode:
            print(result.stdout[-4096:], flush=True)
            result.check_returncode()
        tests, = re.findall(r"Rust coverage: (\d+) test\(s\)", result.stdout)
        copied = root / ".supercov/workspaces/workspace" / root.name
        assert int(tests)
        return {"tests": int(tests), **prepared(copied, edit)}

    original = measure()
    with (root / edit).open("a") as out:
        out.write("\n#[allow(dead_code)]\nfn supercov_edited() -> u32 {\n    1729\n}\n")
    edited = measure()
    assert original["sources"][edit] != edited["sources"][edit]
    return {"original": original, "edited": edited}


def compare(project, binaries, temp):
    name, url, tag, commit, command, edit = project
    repo = temp / "source"
    subprocess.run(["git", "clone", "--depth=1", "--branch", tag, url, repo], check=True)
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip()
    assert revision == commit
    subprocess.run(["cargo", "fetch"], cwd=repo, check=True)
    inputs = sources(repo)
    rows = {}
    for binary in binaries:
        checkout = temp / binary.name / "public"
        subprocess.run(["git", "clone", "--no-local", repo, checkout], check=True)
        (checkout / "Cargo.lock").write_bytes((repo / "Cargo.lock").read_bytes())
        assert sources(checkout) == inputs
        rows[binary.name] = collect(checkout, binary, command, edit)
    before, after = rows.values()
    for case in before:
        a, b = before[case]["sources"], after[case]["sources"]
        differences = sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))
        print(name, case, len(a), len(b), differences, flush=True)
    return {"revision": revision, "input": inputs, "results": rows}


if __name__ == "__main__":
    tools = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    assert len(tools) == 2 and tools[0].name != tools[1].name
    data = {"binaries": {p.name: digest(p) for p in tools}, "projects": {}}
    for project in PROJECTS:
        with tempfile.TemporaryDirectory() as folder:
            data["projects"][project[0]] = compare(project, tools, Path(folder).resolve())
        Path("prepared.json").write_text(json.dumps(data, indent=2) + "\n")
    for project in data["projects"].values():
        before, after = project["results"].values()
        for case in before:
            assert before[case]["sources"] == after[case]["sources"]
            assert before[case]["tests"] == after[case]["tests"]
            assert before[case]["stamps"].keys() == after[case]["stamps"].keys()
