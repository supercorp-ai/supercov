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
    # Its two parsers are generated tables with 8,000 mutants each.
    "php-parser": {"source": "lib/PhpParser", "env": {}, "phpunit": 9, "driver": False,
                   "filter": "^(?!lib/PhpParser/Parser/Php[78]\\.php)", "excludes": ["Parser/Php7.php", "Parser/Php8.php"]},
    "math": {"source": "src", "env": {"CALCULATOR": "Native"}, "phpunit": 11, "driver": False},
    # The files whose mutants need seconds of tests, not minutes.
    "math-part": {"source": "src", "env": {"CALCULATOR": "Native"}, "phpunit": 11, "driver": False,
                  "filter": "^src/(BigRational|BigInteger|RoundingMode|Exception/)", "excludes": ["BigDecimal.php", "BigNumber.php", "Internal"]},
    "termwind": {"source": "src", "env": {}, "phpunit": 13, "driver": True, "runner": "vendor/bin/pest"},
    "period": {"source": "src", "env": {}, "phpunit": 13, "driver": True, "runner": "vendor/bin/pest"},
    # A Laravel package: a whole application is started for each test, with a database in memory.
    "pennant": {"source": "src", "env": {}, "phpunit": 13, "driver": False},
    "math13": {"source": "src", "env": {"CALCULATOR": "Native"}, "phpunit": 13, "driver": True},
}


def directory(name):
    return WORK / name


def source(name):
    return directory(name) / PROJECTS[name]["source"]


def environment(name, extra=None):
    env = dict(os.environ)
    env.update(PROJECTS[name]["env"])
    env.update(extra or {})
    return env


def settings(name, tool, **values):
    """An ini directory added to PHP's own through the environment, so the
    processes PHPUnit starts for isolated tests load the same extension."""
    where = HOME / "ini" / name / tool
    where.mkdir(parents=True, exist_ok=True)
    lines = [f"{key.replace('__', '.')} = {value}" for key, value in values.items()]
    (where / "90-tool.ini").write_text("\n".join(lines) + "\n")
    return {"PHP_INI_SCAN_DIR": f":{where}"}


def coverage_commands(name):
    """name -> (argv, extra environment, the report it must write)."""
    project = PROJECTS[name]
    here = source(name)
    phpunit = ["php", "vendor/bin/phpunit"]
    commands = {"plain": (phpunit, {}, None)}

    def add(tool, arguments, env):
        report = f".reports/{tool}.xml"
        commands[tool] = ([*phpunit, *arguments, "--coverage-clover", report], env, report)

    add("pcov", [], settings(name, "pcov", extension="pcov.so", pcov__enabled=1, pcov__directory=here))
    xdebug = settings(name, "xdebug", zend_extension="xdebug.so", xdebug__mode="coverage")
    add("xdebug-lines", [], xdebug)
    if project["driver"]:
        config = ["-c", "phpunit.turbocov.xml"]
        add("turbocov-lines", config,
            settings(name, "turbocov", extension="turbocov.so", turbocov__collect_paths=here))
        add("turbocov-branches", [*config, "--branch-coverage"],
            settings(name, "turbocov-branches", extension="turbocov.so", turbocov__collect_paths=here,
                     turbocov__branches=1))
        add("xdebug-branches", ["--branch-coverage"], xdebug)
    else:
        add("turbocov-lines", [], settings(name, "turbocov-as-pcov", extension="turbocov_as_pcov.so",
                                           pcov__enabled=1, pcov__directory=here))
        # PHPUnit 9 can keep its analysis of the source files between runs, if it is told where.
        for tool in ("pcov", "turbocov-lines"):
            commands[f"{tool}-cached"] = ([*phpunit, "--coverage-cache", f".cache-{tool}", "--coverage-clover", f".reports/{tool}-cached.xml"],
                                          commands[tool][1], f".reports/{tool}-cached.xml")
    add("xdebug-paths", ["--path-coverage"], xdebug)
    return commands


def infection_config(name, phar=""):
    path = directory(name) / "infection.json"
    where = {"directories": [PROJECTS[name]["source"]]}
    if "excludes" in PROJECTS[name]:
        where["excludes"] = PROJECTS[name]["excludes"]
    path.write_text(json.dumps({
        "source": where,
        "mutators": {"@default": True},
        **({"phpUnit": {"customPath": phar}} if phar else {}),
    }))
    return path


def infection_command(name, *extra):
    """PCOV is loaded everywhere but only switched on for the first run, which
    is what a project with PCOV installed gets."""
    env = settings(name, "infection", extension="pcov.so", pcov__enabled=0)
    return [
        "php", str(INFECTION), "--configuration=infection.json", "--threads=max", "--no-progress",
        "--no-interaction", "--logger-github=false",
        f"--initial-tests-php-options=-d pcov.enabled=1 -d pcov.directory={source(name)}",
        *extra,
    ], env
