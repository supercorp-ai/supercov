"""Export the measured compiler's C# edits without changing the timed executable."""
import json
from pathlib import Path
import subprocess
import tempfile


def export_edits(project, destination):
    # Each benchmark uses one fresh clone and one SDK. Dependencies can
    # compile the same sources for more than one target framework.
    # Require exactly the compiler and workspace the run left in that clone.
    store = project / ".supercov"
    response, = (store / "cache/csharp").glob("*/for-*/compiler.rsp")
    home = response.parent.parent
    maps, = (store / "workspaces").glob("workspace/*/.supercov/csharp/maps")
    copy = maps.parents[2]
    paths = maps.read_text().splitlines()
    if not paths or len(paths) % 2:
        raise ValueError(f"incomplete list of C# build maps in {maps}")
    requests = [Path(path).with_suffix(".asked.json") for path in paths[::2]]
    lines = response.read_text().splitlines()
    references = [Path(line[3:].strip('"')) for line in lines if line.startswith("/r:")]
    roslyn, = [file.parent for file in references if file.name == "Microsoft.CodeAnalysis.CSharp.dll"]
    # Reuse the SDK's own references and language version. Only the entry
    # point and output change. Leave the measured compiler and caches alone.
    with tempfile.TemporaryDirectory() as working:
        binary = Path(working) / "edits.dll"
        source = Path(__file__).with_name("Export.cs").resolve()
        args = [line for line in lines if not line.startswith("/out:")]
        args.extend([f'/out:"{binary}"', "/main:Supercov.Compiler.Export", f'"{source}"'])
        script = Path(working) / "edits.rsp"
        script.write_text("\n".join(args))
        subprocess.run(["dotnet", "exec", roslyn / "csc.dll", "/noconfig", f"@{script}"], check=True)
        config = response.with_name("compiler.runtimeconfig.json")
        subprocess.run(["dotnet", "exec", "--runtimeconfig", config, binary, roslyn, home, copy,
                        destination, *requests], check=True)

    return read_edits(destination.read_bytes())


def read_edits(listed):
    """Keep distinct edits from different builds of the same source."""
    result = {}
    seen = {}
    for line in listed.splitlines():
        edit = json.loads(line)
        key = edit["id"]
        pair = edit["original"], edit["replacement"]
        build = edit["project"], edit["framework"], key
        if seen.setdefault(build, pair) != pair:
            raise ValueError(f"conflicting C# edits within one build for {key}")
        result.setdefault(key, set()).add(pair)
    if not result:
        raise ValueError("the compiler exported no C# edits")
    return result
