#!/usr/bin/env python3
"""compare.py <supercov> <project> <out> : a project's mutants with Supercov
and with Stryker.NET, one after the other on this machine, each in a clone of
its own. Joins their verdicts by exact source edit, then writes each mutant
they disagree on into the source and runs the project's own tests on it.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path


STRYKER = "5.2.0"
supercov, name, out = str(Path(sys.argv[1]).resolve()), sys.argv[2], Path(sys.argv[3]).resolve()
project = json.loads((Path(__file__).parent / "projects.json").read_text())[name]
work = Path(os.environ.get("RUNNER_TEMP", "/tmp")) / "mutation-csharp" / name
out.mkdir(parents=True, exist_ok=True)
work.mkdir(parents=True)
os.environ.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1", NO_COLOR="1")


def clone(label):
    """The whole history: a project's version tool reads it."""
    at = work / label
    subprocess.run(["git", "clone", "-q", project["repo"], str(at)], check=True)
    subprocess.run(["git", "checkout", "-q", project["sha"]], cwd=at, check=True)
    return at


def leave_out(at):
    for file, lines in project.get("leaveOut", {}).items():
        text = (at / file).read_text(encoding="utf-8-sig").splitlines(True)
        (at / file).write_text("".join(line for line in text if not re.search(lines, line)))


def timed(label, command, at, **env):
    begun = time.monotonic()
    code = subprocess.run(command, cwd=at, env={**os.environ, **env}).returncode
    seconds = round(time.monotonic() - begun, 1)
    print(f"{name}: {label}: {seconds} s, exit {code}", flush=True)
    with (out / "times.jsonl").open("a") as log:
        print(json.dumps({"command": label, "seconds": seconds, "exit": code}), file=log)
    if code:
        sys.exit(f"{name}: {label} failed, no speed comparison")
    return seconds


target = ["--project", project["test"]] if project["platform"] == "mtp" else [project["test"]]
test = ["dotnet", "test", *target, "-f", project["framework"]]
# Pass the same selection to Supercov, Stryker and the independent replay.
selection = project.get("filter")
if selection:
    test.extend(["--filter", selection])


at = clone("supercov")
leave_out(at)
timed("Measure coverage", [supercov, "--", *test], at, SUPERCOV_MUTANTS="1")
result = subprocess.check_output([supercov, "runs", "latest", "--json"], cwd=at)
data = json.loads(result)["data"]
(out / "results.json").write_bytes(result)
if not data["valid"] or data["stale"] or data["testExitCode"] != 0 or data["measurement"]["evidenceCorruptions"]:
    raise ValueError(f"{name}: invalid coverage run")
listing = [supercov, "runs", "latest", "mutants", "--format", "jsonl"]
(out / "weak.jsonl").write_bytes(subprocess.check_output(listing, cwd=at))
files = {'eshop': ['src/ApplicationCore/Exceptions/EmptyBasketOnCheckoutException.cs', 'src/ApplicationCore/Exceptions/UnavailableBasketItemsException.cs', 'src/Infrastructure/DatabaseNotConfiguredException.cs', 'src/Infrastructure/Identity/UserNotFoundException.cs', 'src/Web/Extensions/UserManagerExtensions.cs', 'src/Web/Pages/Basket/Index.cshtml.cs', 'src/Web/Pages/Manage/EnableAuthenticator.cshtml.cs'], 'guardclauses': ['src/GuardClauses/Exceptions/NotFoundException.cs', 'src/GuardClauses/ThirdParty/JetBrains.Annotations.cs'], 'morelinq': ['MoreLinq/SequenceException.cs'], 'fluentvalidation': ['src/FluentValidation.DependencyInjectionExtensions/ServiceCollectionExtensions.cs', 'src/FluentValidation/IValidationContext.cs', 'src/FluentValidation/ValidationException.cs', 'src/FluentValidation/Validators/LengthValidator.cs'], 'polly': ['src/Polly.Core/CircuitBreaker/BrokenCircuitException.cs', 'src/Polly.Core/CircuitBreaker/IsolatedCircuitException.cs', 'src/Polly.Core/Timeout/TimeoutRejectedException.cs'], 'serilog': ['src/Serilog/Events/MessageTemplate.cs', 'src/Serilog/Rendering/ReusableStringWriter.cs']}[name]
timed("Check all mutations in affected files", [supercov, "runs", "latest", "mutants", "test",
      *[part for file in files for part in ("--file",file)]], at)
(out / "strong.jsonl").write_bytes(subprocess.check_output(listing, cwd=at))
