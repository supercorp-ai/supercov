#!/usr/bin/env python3
"""Baselines for the C# trial: one project, several tools, one machine.

  bench.py <project> <out> coverage            plain, coverlet, dotnet-coverage in turns
  bench.py <project> <out> stryker <runner> [extra Stryker options]

Each timed command appends a line to <out>/times.jsonl and leaves its output
in <out>/logs. A command that fails is recorded with its exit code: whether a
tool works here is part of what is measured.
"""
import glob
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROJECTS = json.loads((HERE / "projects.json").read_text())
COVERLET = "10.1.1"
DOTNET_COVERAGE = "18.12.0"
STRYKER = "5.2.0"

name, out = sys.argv[1], Path(sys.argv[2]).resolve()
project = PROJECTS[name]
work = Path(os.environ.get("WORK", "work")).resolve()
tools = work / "tools"
(out / "logs").mkdir(parents=True, exist_ok=True)
work.mkdir(parents=True, exist_ok=True)
os.environ.update(
    DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1", DOTNET_SKIP_FIRST_TIME_EXPERIENCE="1",
)


def run(label, command, cwd, limit=1800, env=None, timed=True):
    started = time.monotonic()
    log = out / "logs" / f"{label}.log"
    with log.open("w") as stream:
        stream.write(f"$ {command}\n")
        stream.flush()
        try:
            code = subprocess.run(
                ["bash", "-c", command], cwd=cwd, stdout=stream, stderr=subprocess.STDOUT,
                timeout=limit, env={**os.environ, **(env or {})},
            ).returncode
        except subprocess.TimeoutExpired:
            code = "timeout"
    seconds = round(time.monotonic() - started, 2)
    if timed:
        with (out / "times.jsonl").open("a") as stream:
            stream.write(json.dumps({"project": name, "label": label, "seconds": seconds, "exit": code}) + "\n")
    print(f"{label}: {seconds}s exit {code}", flush=True)
    if code != 0:
        print("\n".join(log.read_text(errors="replace").splitlines()[-25:]), flush=True)
    return code


def clone(label):
    """A clone of its own for each tool: one's packages and outputs never reach another's."""
    at = work / label
    if not at.exists():
        # The whole history: MinVer and Nerdbank.GitVersioning read it.
        run(f"clone-{label}", f"git clone -q {project['repo']} {at} && git -C {at} checkout -q {project['sha']}", work, timed=False)
    return at


def tool(package, version):
    command = {"dotnet-stryker": "dotnet-stryker", "dotnet-coverage": "dotnet-coverage"}[package]
    if not (tools / command).exists():
        run(f"install-{package}", f"dotnet tool install {package} --version {version} --tool-path {tools}", work, timed=False)
    return tools / command


framework = project["framework"]
mtp = project["platform"] == "mtp"


def test_command(extra="", settings=""):
    if project.get("direct"):
        # The project adds its own coverage options to `dotnet test`: its test
        # program run directly is the only plain run it has.
        return f"{project['direct']} {settings.removeprefix('-- ')}".strip()
    target = f"--project {project['test']}" if mtp else project["test"]
    return f"dotnet test {target} -f {framework} {extra} {settings}".strip()


def coverage():
    rounds = int(os.environ.get("ROUNDS", "3"))
    plain, coverlet, microsoft = clone("plain"), clone("coverlet"), clone("microsoft")
    if mtp:
        run("coverlet-add", f"dotnet add {project['test']} package coverlet.MTP --version {COVERLET}", coverlet, timed=False)
    elif "coverlet.collector" not in (coverlet / project["test"]).read_text():
        run("coverlet-add", f"dotnet add {project['test']} package coverlet.collector --version {COVERLET}", coverlet, timed=False)
    collector = tool("dotnet-coverage", DOTNET_COVERAGE)
    for label, at in (("plain", plain), ("coverlet", coverlet), ("microsoft", microsoft)):
        run(f"build-{label}", f"dotnet build {project['test']} -f {framework}", at)
    results = {"plain": out / "plain", "coverlet": out / "coverlet", "microsoft": out / "microsoft"}

    def one(label, mark):
        at = results[label] / mark
        shutil.rmtree(at, ignore_errors=True)
        at.mkdir(parents=True)
        if label == "plain":
            return run(f"plain-{mark}", test_command("--no-build"), plain)
        if label == "coverlet":
            if mtp:
                options = f"-- --coverlet --coverlet-output-format json --coverlet-output-format cobertura --results-directory {at}"
                return run(f"coverlet-{mark}", test_command("--no-build", options), coverlet)
            options = (f'--collect "XPlat Code Coverage" --results-directory {at} -- '
                       "DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=json,cobertura")
            return run(f"coverlet-{mark}", test_command("--no-build", options), coverlet)
        inner = test_command("--no-build")
        return run(f"microsoft-{mark}", f'{collector} collect -f cobertura -o {at}/coverage.cobertura.xml "{inner}"', microsoft)

    order = ["plain", "coverlet", "microsoft"]
    for label in order:
        one(label, "cold")
    for index in range(rounds):
        for label in (order if index % 2 == 0 else order[::-1]):
            one(label, f"r{index + 1}")


def annotate(at):
    """What Stryker.NET asks of a project whose source generator reads mutated
    code: a comment on every method the generator copies."""
    for source in (at / project["source"]).parent.rglob("*.cs"):
        text = source.read_text(encoding="utf-8-sig")
        marked = re.sub(r"(?m)^([ \t]*)(\[Zomp\.SyncMethodGenerator)", r"\1// Stryker disable once all : copied by a source generator\n\1\2", text)
        if marked != text:
            source.write_text(marked, encoding="utf-8")
            print(f"annotated {source.relative_to(at)}", flush=True)


def memory():
    """What takes the machine's memory, every 20 seconds."""
    with (out / "logs" / "memory.log").open("w") as stream:
        while True:
            free = subprocess.run("free -m | sed -n 2p | tr -s ' '; ps -eo rss,comm --sort=-rss --no-headers | head -4 | tr -s ' ' | tr '\n' ';'; ps -e --no-headers | wc -l", shell=True, capture_output=True, text=True).stdout
            stream.write(f"{time.strftime('%H:%M:%S')} {' | '.join(free.split(chr(10)))}\n")
            stream.flush()
            time.sleep(20)


def stryker(runner, extra):
    at = clone(f"stryker-{runner}")
    if "--annotate" in extra:
        extra = [option for option in extra if option != "--annotate"]
        annotate(at)
    # `env:NAME=VALUE` sets a variable for the whole run, builds included.
    env = dict(option[4:].split("=", 1) for option in extra if option.startswith("env:"))
    extra = [option for option in extra if not option.startswith("env:")]
    binary = tool("dotnet-stryker", STRYKER)
    tests = (at / project["test"]).parent
    results = out / f"stryker-{runner}"
    limit = int(os.environ.get("STRYKER_LIMIT", "3300"))
    options = " ".join([
        f"--project {Path(project['source']).name}", f"--target-framework {framework}",
        "-r json -r cleartext -r html", "--verbosity info --log-to-file", f"--output {results}",
        *(["--test-runner mtp"] if runner == "mtp" else []), *map(shlex.quote, extra),
    ])
    # A machine that runs out of memory is lost with its logs, so only the tool may run out.
    bound = f'sudo -E systemd-run --scope -q -p MemoryMax=13G -p MemorySwapMax=0 --uid={os.getuid()} --gid={os.getgid()} env PATH="$PATH" HOME="$HOME"'
    threading.Thread(target=memory, daemon=True).start()
    run(f"stryker-{runner}", f"{bound} {binary} {options}", tests, limit=limit, env=env)
    subprocess.run("sudo dmesg | grep -iE 'out of memory|oom-kill' | tail -5; tail -3 " + str(out / "logs" / "memory.log"), shell=True)
    # The trace log is hundreds of megabytes on a big project: its end says why it stopped.
    for log in glob.glob(str(results / "**" / "*.txt"), recursive=True):
        if os.path.getsize(log) > 20_000_000:
            subprocess.run(f"(head -c 8000000 '{log}'; echo; echo ...; tail -c 8000000 '{log}') > '{log}.cut' && mv '{log}.cut' '{log}'", shell=True)


subprocess.run("nproc; grep -m1 'model name' /proc/cpuinfo; free -g | sed -n 2p; dotnet --list-sdks; dotnet --list-runtimes", shell=True)
if sys.argv[3] == "coverage":
    coverage()
else:
    stryker(sys.argv[4], sys.argv[5:])
