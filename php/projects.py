"""The projects, and the commands each tool is run with."""

import json
import os
import pathlib

HOME = pathlib.Path.home()
WORK = HOME / "work"
INFECTION = HOME / "tools/infection/vendor/bin/infection"

PROJECTS = {
    "diff": {"source": "src", "env": {}, "phpunit": 13, "driver": True},
    "psr7": {"source": "src", "env": {}, "phpunit": 9, "driver": False},
    "php-parser": {"source": "lib/PhpParser", "env": {}, "phpunit": 9, "driver": False},
    "math": {"source": "src", "env": {"CALCULATOR": "Native"}, "phpunit": 11, "driver": False},
    "math13": {"source": "src", "env": {"CALCULATOR": "Native"}, "phpunit": 13, "driver": True},
}


def directory(name):
    return WORK / name


def environment(name, extra=None):
    env = dict(os.environ)
    env.update(PROJECTS[name]["env"])
    env.update(extra or {})
    return env


def coverage_commands(name):
    """name -> (argv, extra environment, the report it must write)."""
    project = PROJECTS[name]
    source = directory(name) / project["source"]
    phpunit = "vendor/bin/phpunit"
    commands = {"plain": (["php", phpunit], {}, None)}

    def report(tool):
        return f".reports/{tool}.xml"

    commands["pcov"] = (
        ["php", "-d", "extension=pcov.so", "-d", "pcov.enabled=1", "-d", f"pcov.directory={source}",
         phpunit, "--coverage-clover", report("pcov")],
        {}, report("pcov"),
    )
    commands["xdebug-lines"] = (
        ["php", "-d", "zend_extension=xdebug.so", phpunit, "--coverage-clover", report("xdebug-lines")],
        {"XDEBUG_MODE": "coverage"}, report("xdebug-lines"),
    )
    commands["xdebug-paths"] = (
        ["php", "-d", "zend_extension=xdebug.so", phpunit, "--path-coverage", "--coverage-clover", report("xdebug-paths")],
        {"XDEBUG_MODE": "coverage"}, report("xdebug-paths"),
    )
    if project["driver"]:
        turbocov = ["php", "-d", "extension=turbocov.so", "-d", f"turbocov.collect_paths={source}"]
        config = ["-c", "phpunit.turbocov.xml"]
        commands["turbocov-lines"] = (
            [*turbocov, phpunit, *config, "--coverage-clover", report("turbocov-lines")],
            {}, report("turbocov-lines"),
        )
        commands["turbocov-branches"] = (
            [*turbocov, "-d", "turbocov.branches=1", phpunit, *config, "--branch-coverage",
             "--coverage-clover", report("turbocov-branches")],
            {}, report("turbocov-branches"),
        )
        commands["xdebug-branches"] = (
            ["php", "-d", "zend_extension=xdebug.so", phpunit, "--branch-coverage",
             "--coverage-clover", report("xdebug-branches")],
            {"XDEBUG_MODE": "coverage"}, report("xdebug-branches"),
        )
    else:
        commands["turbocov-lines"] = (
            ["php", "-d", "extension=turbocov_as_pcov.so", "-d", "pcov.enabled=1", "-d", f"pcov.directory={source}",
             phpunit, "--coverage-clover", report("turbocov-lines")],
            {}, report("turbocov-lines"),
        )
    return commands


def infection_config(name):
    path = directory(name) / "infection.json"
    path.write_text(json.dumps({
        "source": {"directories": [PROJECTS[name]["source"]]},
        "mutators": {"@default": True},
    }))
    return path


def infection_command(name, *extra):
    source = directory(name) / PROJECTS[name]["source"]
    return [
        "php", str(INFECTION), "--configuration=infection.json", "--threads=max", "--no-progress",
        "--no-interaction", "--logger-github=false",
        f"--initial-tests-php-options=-d extension=pcov.so -d pcov.enabled=1 -d pcov.directory={source}",
        *extra,
    ]
