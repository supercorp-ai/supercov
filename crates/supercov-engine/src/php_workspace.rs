//! What a PHP run changes in its copy of the project besides the sources it
//! measures: the runtime is put there, Composer's autoloaders load it, and
//! what reads the project's source as text reads what somebody wrote.

use std::io;
use std::path::Path;

use crate::fault_fs as fs;
use crate::php_project::{PreparedPhpProject, RUNTIME, files_below, loading};
use crate::workspace::{canonicalize_simplified, create_link, patiently};

const RUNTIME_FILES: [(&str, &str); 3] = [
    (
        "supercov_runtime.php",
        include_str!("../runtime-assets/php/supercov_runtime.php"),
    ),
    (
        "supercov_phpunit.php",
        include_str!("../runtime-assets/php/supercov_phpunit.php"),
    ),
    (
        "supercov_phpunit9.php",
        include_str!("../runtime-assets/php/supercov_phpunit9.php"),
    ),
];

/// Packages that read the project's source as text: to say which of its lines
/// can run, or to judge how it is written.
const READERS: [&str; 5] = [
    "pestphp/pest-plugin-arch/src",
    "pestphp/pest/src",
    "phpunit/php-code-coverage/src",
    "phpunit/php-token-stream/src",
    "ta-tikoma/phpunit-architecture-test/src",
];

/// Tools that judge the project's source or rewrite it. In the copy they
/// would find probes nobody wrote.
pub const LINTERS: &[&str] = &[
    "churn",
    "class-leak",
    "composer-dependency-analyser",
    "composer-require-checker",
    "composer-unused",
    "deptrac",
    "duster",
    "ecs",
    "mago",
    "parallel-lint",
    "pdepend",
    "peck",
    "phan",
    "php-cs-fixer",
    "phparkitect",
    "phpcbf",
    "phpcpd",
    "phpcs",
    "phpinsights",
    "phploc",
    "phpmd",
    "phpmetrics",
    "phpmnd",
    "phpstan",
    "phpstan.phar",
    "pint",
    "psalm",
    "psalter",
    "rector",
    "swiss-knife",
    "tlint",
    "twig-cs-fixer",
    "twigcs",
];

/// Says which file an operation failed at.
fn at<T>(path: &Path, done: io::Result<T>) -> Result<T, String> {
    done.map_err(|error| format!("{}: {error}", path.display()))
}

/// Gives the copy of the project at `root`, of which `project` was prepared,
/// what the run needs. `places` spells the copy's directory and the
/// project's.
pub(crate) fn furnish(
    root: &Path,
    workspace: &Path,
    project: &PreparedPhpProject,
    places: &[(String, String)],
) -> Result<(), String> {
    let runtime = workspace.join(RUNTIME);
    let evidence = runtime.join("evidence");
    // fault-site: php-workspace.furnish.create-dir-all
    at(&evidence, fs::create_dir_all(&evidence))?;
    for (name, text) in RUNTIME_FILES {
        let file = runtime.join(name);
        // fault-site: php-workspace.furnish.write
        at(&file, fs::write(&file, text))?;
    }
    crate::threads::parallel_map(&project.instrumented, |(file, text)| {
        rewrite(workspace, file, text)
    })
    .into_iter()
    .collect::<Result<(), _>>()?;
    for vendor in &project.files.vendors {
        link_packages(root, workspace, vendor)?;
        load_runtime(workspace, vendor)?;
        read_authored(workspace, vendor)?;
    }
    let linters = crate::source_tools::tools_and_those_named(LINTERS);
    for directory in &project.files.tools {
        for name in &linters {
            send_home(root, workspace, &format!("{directory}/{name}"), places)?;
        }
    }
    Ok(())
}

/// Puts `text` in the place of a file of the copy. The file itself is kept
/// for what asks the runtime for it (`authored`), and moved rather than
/// written to: one that was linked in is the project's own by another name.
fn rewrite(workspace: &Path, file: &str, text: &[u8]) -> Result<(), String> {
    let place = workspace.join(file);
    let kept = workspace.join(RUNTIME).join("authored").join(file);
    let rewritten = || {
        // fault-site: php-workspace.rewrite.metadata
        let permissions = fs::metadata(&place)?.permissions();
        // fault-site: php-workspace.rewrite.create-dir-all
        fs::create_dir_all(kept.parent().expect("it is in a directory"))?;
        // fault-site: php-workspace.rewrite.rename
        patiently(|| fs::rename(&place, &kept))?;
        // fault-site: php-workspace.rewrite.write
        fs::write(&place, text)?;
        // fault-site: php-workspace.rewrite.set-permissions
        fs::set_permissions(&place, permissions)
    };
    at(&place, rewritten())
}

/// The text of a file of the copy.
fn read(workspace: &Path, file: &str) -> Result<String, String> {
    let path = workspace.join(file);
    // fault-site: php-workspace.read
    at(&path, fs::read_to_string(&path))
}

/// Composer installs a package that is a directory of somebody's
/// (`"type": "path"`) as a link to it, and what a link says of where that is
/// may hold only in the project. One of the project's own is the copy's here,
/// which has probes, and one from elsewhere is where it always was.
fn link_packages(root: &Path, workspace: &Path, vendor: &str) -> Result<(), String> {
    let list = |directory: &Path| {
        // fault-site: php-workspace.link-packages.read-dir
        let entries = fs::read_dir(directory).and_then(Iterator::collect::<Result<Vec<_>, _>>);
        at(directory, entries)
    };
    for owner in list(&root.join(vendor))? {
        if !owner.path().is_dir() {
            continue;
        }
        for package in list(&owner.path())? {
            let from = package.path();
            // One that leads nowhere is left as it is.
            let Some(target) = from
                .is_symlink()
                .then(|| canonicalize_simplified(&from).ok())
                .flatten()
            else {
                continue;
            };
            let target = match target.strip_prefix(root) {
                Ok(inside) => workspace.join(inside),
                Err(_) => target,
            };
            let to = workspace.join(vendor).join(owner.file_name());
            let to = to.join(package.file_name());
            let led = |path: &Path| canonicalize_simplified(path).ok();
            if led(&to).is_some_and(|there| Some(there) == led(&target)) {
                continue;
            }
            let _ = fs::remove_file(&to);
            // fault-site: php-workspace.link-packages.create-link
            at(&to, create_link(&target, &to, true))?;
        }
    }
    Ok(())
}

/// Has the autoloader Composer wrote for `vendor` load the runtime, before
/// any class of PHPUnit's is asked for. Where somebody wrote another in its
/// place, the first measured file to run does that.
fn load_runtime(workspace: &Path, vendor: &str) -> Result<(), String> {
    let file = format!("{vendor}/autoload.php");
    let text = read(workspace, &file)?;
    let loader = "ComposerAutoloaderInit";
    let asked = text.rsplit_once(&format!("return {loader}"));
    let Some((before, (call, after))) =
        asked.and_then(|(before, after)| Some((before, after.split_once(';')?)))
    else {
        return Ok(());
    };
    let runtime = loading(workspace, &file);
    let text = format!(
        "{before}return (static function ($loader) {{{runtime}\\PHPUnit_Supercov::watch();return $loader;}})({loader}{call});{after}"
    );
    rewrite(workspace, &file, text.as_bytes())
}

/// Has the [`READERS`] in `vendor` read each file as it was written.
fn read_authored(workspace: &Path, vendor: &str) -> Result<(), String> {
    for reader in READERS {
        let directory = format!("{vendor}/{reader}");
        if !workspace.join(&directory).is_dir() {
            continue;
        }
        for file in files_below(workspace, &directory)? {
            if let Some(text) = asking_for_authored(&read(workspace, &file)?) {
                rewrite(workspace, &file, text.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// `code` with each file it reads, where a variable names it, asked of the
/// runtime first: `None` where it reads none.
fn asking_for_authored(code: &str) -> Option<String> {
    let in_a_name = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let mut asking = String::new();
    let mut taken = 0;
    for (open, _) in code.match_indices('(') {
        let before = code[..open].trim_end_matches(in_a_name);
        let begins = open + 1;
        let argument = code[begins..].split([',', ')']).next().unwrap_or_default();
        let named = argument.strip_prefix('$').is_some_and(|name| {
            name.chars()
                .all(|character| in_a_name(character) || matches!(character, '-' | '>'))
        });
        let reads = matches!(&code[before.len()..open], "file" | "file_get_contents");
        // A method of somebody's may be called that too.
        let own = ["->", "::", "function "]
            .iter()
            .any(|other| before.ends_with(other));
        if reads && named && !own {
            asking.push_str(&code[taken..begins]);
            asking.push_str(&format!("\\PHPUnit_Supercov::authored({argument})"));
            taken = begins + argument.len();
        }
    }
    asking.push_str(&code[taken..]);
    (taken > 0).then_some(asking)
}

/// Has the tool `file` starts run on the project itself, by the project's own
/// installation of it: what it says is of what somebody wrote, and what it
/// rewrites is that. A tool that is no PHP, or not there, is left alone.
fn send_home(
    root: &Path,
    workspace: &Path,
    file: &str,
    places: &[(String, String)],
) -> Result<(), String> {
    let tool = fs::read(workspace.join(file)).unwrap_or_default();
    let first = tool.split(|byte| *byte == b'\n').next().unwrap_or_default();
    if memchr::memmem::find(first, b"php").is_none() {
        return Ok(());
    }
    let home = root.join(file);
    let launcher = launcher(&home.to_string_lossy(), places);
    rewrite(workspace, file, launcher.as_bytes())
}

/// The PHP that stands in the place of `tool`, a file of the project.
fn launcher(tool: &str, places: &[(String, String)]) -> String {
    let quoted = |text: &str| {
        let text = text.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{text}'")
    };
    let homes = places
        .iter()
        .map(|(copy, project)| format!("{} => {}", quoted(copy), quoted(project)))
        .collect::<Vec<_>>()
        .join(", ");
    let tool = quoted(tool);
    format!(
        r#"#!/usr/bin/env php
<?php

// Supercov runs the command that this tool is part of in a copy of the
// project, whose sources have probes in them. The tool is to see the project.

$argv = (static function (array $argv): array {{
    $homes = [{homes}];
    chdir(strtr(getcwd(), $homes));
    foreach ($argv as $at => $argument) {{
        $argv[$at] = strtr($argument, $homes);
    }}
    $argv[0] = {tool};
    return $_SERVER['argv'] = $argv;
}})($argv);

if (PHP_VERSION_ID < 80000) {{
    // It prints the first line of a program it includes.
    exit((static function (array $argv): int {{
        $php = [PHP_BINARY, '-d', 'memory_limit=' . ini_get('memory_limit')];
        $command = implode(' ', array_map('escapeshellarg', array_merge($php, $argv)));
        return proc_close(proc_open($command, [STDIN, STDOUT, STDERR], $pipes));
    }})($argv));
}}

return require $argv[0];
"#
    )
}
