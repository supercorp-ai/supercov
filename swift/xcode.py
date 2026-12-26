#!/usr/bin/env python3
"""The prototype on an Xcode project, without a change to the project.

usage: xcode.py <coverage|mutate> <folder> <out> --project <x.xcodeproj> --scheme <s> --destination <d>
                --sources <folder> --hook <test file> [--plan <p>] [--only-testing <id>]... [--files <glob>]...
                [--operators <a,b>] [--jobs <n>]

The rewritten copy is built by the project's own scheme. Two build settings on
the command line are all that Xcode needs to find the probes, and the test
hook goes to the end of a test file of the copy.
"""
import concurrent.futures, fnmatch, json, os, plistlib, re, shutil, subprocess, sys, time

from proto import ANSI, HERE, TESTS, Project, put, read_hits, say, summarize, tool


class Xcode(Project):
    def __init__(self, folder, out, mode, options):
        super().__init__(folder, out, mode, options)
        self.runtime = os.path.join(self.work, mode, "runtime")

    def describe(self):
        self.state["config"] = json.loads(subprocess.check_output(["xcrun", "swiftc", "-frontend", "-print-static-build-config"]))
        root = os.path.join(self.package, self.options["sources"])
        sources = sorted(os.path.relpath(os.path.join(f, n), root) for f, _, names in os.walk(root) for n in names if n.endswith(".swift"))
        self.targets = [{"name": "app", "c99name": "app", "type": "library", "module_type": "SwiftTarget", "path": self.options["sources"], "sources": sources}]
        self.state["package"] = {"targets": self.targets, "settings": {}}

    def modules(self):
        return ["Foundation", "XCTest", "Testing", "Dispatch", "Swift", "_Concurrency", "Darwin", "AppKit", "CoreFoundation", "ObjectiveC", "Combine", "os", "SwiftUI", "CoreGraphics", "Security", "CryptoKit",
                "SystemConfiguration", "UniformTypeIdentifiers", "CoreServices", "zlib"]

    def scaffold(self):
        """One library with the runtime, built before the project."""
        os.makedirs(self.runtime, exist_ok=True)
        slots = 1024
        while slots < self.state["next"] + 16:
            slots *= 2
        self.slots = slots
        rt = os.path.join(HERE, "rt")
        put(os.path.join(self.runtime, "include/sc.h"), open(os.path.join(rt, "sc.h")).read())
        put(os.path.join(self.runtime, "include/module.modulemap"), 'module SupercovRuntime { header "sc.h" export * }\n')
        put(os.path.join(self.runtime, "sc.c"), open(os.path.join(rt, "sc.c")).read())
        put(os.path.join(self.runtime, "sc_config.h"), f"#define SC_SLOTS {slots}\n#define SC_TESTS {TESTS}\n")
        put(os.path.join(self.runtime, "SupercovProbes.swift"), open(os.path.join(rt, "SupercovProbes.swift")).read())
        library = os.path.join(self.runtime, "libSupercovProbes.dylib")
        kit = self.options.get("sdk", "macosx")
        target = f"{os.uname().machine}-apple-" + ("macosx10.15" if kit == "macosx" else "ios13.0-simulator")
        xcrun = ["xcrun", "--sdk", kit]
        root = subprocess.check_output([*xcrun, "--show-sdk-path"]).decode().strip()
        if kit != "macosx":
            # What SwiftPM's test helper does on the Mac: load the bundle and call its `main`.
            put(os.path.join(self.runtime, "helper.c"), '#include <dlfcn.h>\n#include <stdio.h>\nint main(int n, char **v) { void *h = dlopen(v[1], RTLD_NOW); if (!h) { fprintf(stderr, "error: %s\\n", dlerror()); return 9; }\n'
                '  int (*go)(int, char **) = dlsym(h, "main"); return go ? go(n, v) : 8; }\n')
        steps = [[*xcrun, "clang", "-target", target, "-isysroot", root, "-O1", "-c", "sc.c", "-o", "sc.o"],
                 *([[*xcrun, "clang", "-target", target, "-isysroot", root, "helper.c", "-o", "helper"]] if kit != "macosx" else []),
                 [*xcrun, "swiftc", "-target", target, "-sdk", root, "-emit-library", "-emit-module", "-enable-library-evolution", "-module-name", "SupercovProbes", "-parse-as-library", "-I", "include", "SupercovProbes.swift", "sc.o",
                  "-o", library, "-emit-module-path", "SupercovProbes.swiftmodule", "-Xlinker", "-install_name", "-Xlinker", library]]
        # A new library would make Xcode compile every file that imports it again.
        sources = [open(os.path.join(self.runtime, n)).read() for n in ("sc.c", "include/sc.h", "sc_config.h", "SupercovProbes.swift")]
        stamp, mark = json.dumps([steps, sources]), os.path.join(self.runtime, "built.json")
        if not (os.path.exists(library) and os.path.exists(mark) and open(mark).read() == stamp):
            for step in steps:
                done = subprocess.run(step, cwd=self.runtime, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                if done.returncode != 0:
                    sys.exit(done.stdout.decode())
            open(mark, "w").write(stamp)
        hook = os.path.join(self.copy, self.options["hook"])
        original = open(os.path.join(self.package, self.options["hook"])).read()
        put(hook, original + "\n" + open(os.path.join(rt, "SupercovTests.swift")).read() + open(os.path.join(rt, "XcodeMain.swift")).read())

    def xcodebuild(self, *actions):
        o = self.options
        words = ["xcodebuild", "-project", o["project"], "-scheme", o["scheme"], "-destination", o["destination"], "-derivedDataPath", os.path.join(self.work, self.mode, "DerivedData")]
        if o.get("plan"):
            words += ["-testPlan", o["plan"]]
        return words + list(actions) + [f"SWIFT_INCLUDE_PATHS=$(inherited) {self.runtime} {self.runtime}/include", f"OTHER_LDFLAGS=$(inherited) -L{self.runtime} -lSupercovProbes",
                                        "SWIFT_TREAT_WARNINGS_AS_ERRORS=NO", "ENABLE_USER_SCRIPT_SANDBOXING=NO", "CODE_SIGNING_ALLOWED=NO"]

    def build(self):
        self.rounds = []
        for attempt in range(20):
            log = os.path.join(self.out, f"build-{attempt}.log")
            start = time.monotonic()
            with open(log, "wb") as out:
                code = subprocess.run(self.xcodebuild("build-for-testing", "-IDEBuildingContinueBuildingAfterErrors=YES"), cwd=self.copy, stdout=out, stderr=subprocess.STDOUT).returncode
            took = round(time.monotonic() - start, 2)
            text = ANSI.sub("", open(log, errors="replace").read())
            if code == 0:
                self.rounds.append({"seconds": took, "errors": 0})
                self.save()
                return True
            dropped, lost = self.blame(text)
            self.rounds.append({"seconds": took, "errors": len(dropped) + len(lost), "dropped": dropped, "lost": lost[:20]})
            say(f"build {attempt}: {took}s, {len(dropped)} edits rejected, {len(lost)} errors not ours")
            for row in dropped[:15] + lost[:15]:
                say("   ", row)
            if not dropped:
                say(text[-3000:])
                return False
            self.timed("rewrite", self.rewrite)
        return False


    # What the mutant runner asks for.
    def bundles(self):
        phone = self.options.get("sdk")
        base = os.path.join(self.work, self.mode, "DerivedData/Build/Products/Debug" + (f"-{phone}" if phone else ""))
        inside = "" if phone else "Contents/MacOS"
        return base, [{"name": n[:-7], "bundle": os.path.join(base, n), "binary": os.path.join(base, n, inside, n[:-7])} for n in sorted(os.listdir(base)) if n.endswith(".xctest")]

    def commands(self, bundle, xctests, tests):
        """Starts the tests without xcodebuild; in a simulator through simctl."""
        import mutate
        if not self.options.get("sdk"):
            return mutate.commands(bundle, xctests, tests)
        return [["xcrun", "simctl", "spawn", self.options["device"], os.path.join(self.runtime, "helper"), bundle["binary"], "--testing-library", "swift-testing", *mutate.filters(tests)]]

    def launch_env(self, base):
        developer = subprocess.run(["xcode-select", "-p"], stdout=subprocess.PIPE).stdout.decode().strip()
        platform = os.path.join(developer, "Platforms/MacOSX.platform/Developer")
        if self.options.get("sdk"):
            platform = os.path.join(developer, "Platforms/iPhoneSimulator.platform/Developer")
            return {"SIMCTL_CHILD_DYLD_FRAMEWORK_PATH": f"{base}:{platform}/Library/Frameworks", "SIMCTL_CHILD_DYLD_LIBRARY_PATH": f"{base}:{platform}/usr/lib"}
        return {"DYLD_FRAMEWORK_PATH": f"{base}:{platform}/Library/Frameworks", "DYLD_LIBRARY_PATH": f"{base}:{platform}/usr/lib"}

    def whole(self, more):
        """All the chosen tests, as xcodebuild runs them. It passes on what starts with TEST_RUNNER_."""
        chosen = [f"-only-testing:{t}" for t in self.options.get("only-testing", [])]
        return self.xcodebuild("test-without-building", *chosen), {**os.environ, **{"TEST_RUNNER_" + k: v for k, v in more.items()}}


def options_of(words):
    options, at = {}, 0
    while at < len(words):
        name = words[at][2:]
        if name in ("only-testing", "files"):
            options.setdefault(name, []).append(words[at + 1])
        elif name == "operators":
            options[name] = words[at + 1].split(",")
        elif name in ("control", "build-only"):
            options[name] = True
            at -= 1
        else:
            options[name] = words[at + 1]
        at += 2
    return options


def prepare(project):
    project.timed("copy", project.mirror)
    project.describe()
    project.timed("rewrite", project.rewrite)
    project.timed("scaffold", project.scaffold)
    ok = project.timed("build", project.build)
    say(json.dumps({"ok": ok, "times": project.times, "rounds": [{k: r[k] for k in ("seconds", "errors")} for r in project.rounds], "slots": project.state["next"]}))
    return ok


def main():
    mode, folder, out, *words = sys.argv[1:]
    project = Xcode(folder, out, mode, options_of(words))
    if mode == "mutate":
        import mutate
        return mutate.run(project, prepare)
    ok = prepare(project)
    if not ok or project.options.get("build-only"):
        return 0 if ok else 1
    hits = os.path.join(project.out, "hits")
    shutil.rmtree(hits, ignore_errors=True)
    os.makedirs(hits)
    start = time.monotonic()
    with open(os.path.join(project.out, "test.log"), "wb") as log:
        cmd, env = project.whole({"SUPERCOV_OUT": hits})
        code = subprocess.run(cmd, cwd=project.copy, env=env, stdout=log, stderr=subprocess.STDOUT).returncode
    project.times["test"] = round(time.monotonic() - start, 2)
    if mode == "coverage":
        report = summarize(project, hits)
        report |= {"exit": code, "times": project.times}
        json.dump(report, open(os.path.join(project.out, "summary.json"), "w"), indent=1)
        say(json.dumps(report))
    return 0


if __name__ == "__main__":
    sys.exit(main())
