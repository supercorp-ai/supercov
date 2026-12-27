//! What a PHP run changes in its copy of the project besides the sources it
//! measures: the runtime is put there, Composer's autoloaders load it, and
//! what reads the project's source as text reads what somebody wrote.

use std::io;
use std::path::Path;

use crate::fault_fs as fs;
use crate::php_project::{PhpFiles, RUNTIME, files_below, loading};
use crate::workspace::{canonicalize_simplified, create_link, patiently};

const RUNTIME_FILES: [(&str, &str); 4] = [
    (
        "supercov_runtime.php",
        include_str!("../runtime-assets/php/supercov_runtime.php"),
    ),
    (
        "supercov_shared.php",
        include_str!("../runtime-assets/php/supercov_shared.php"),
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

/// Those of a copy in which mutants are run. The first has the other's name:
/// what loads the runtime loads this one.
const STRONG_FILES: [(&str, &str); 7] = [
    (
        "supercov_runtime.php",
        include_str!("../runtime-assets/php/supercov_strong.php"),
    ),
    (
        "supercov_shared.php",
        include_str!("../runtime-assets/php/supercov_shared.php"),
    ),
    (
        "supercov_phpunit.php",
        include_str!("../runtime-assets/php/supercov_phpunit.php"),
    ),
    (
        "supercov_phpunit9.php",
        include_str!("../runtime-assets/php/supercov_phpunit9.php"),
    ),
    (
        "supercov_strong_phpunit.php",
        include_str!("../runtime-assets/php/supercov_strong_phpunit.php"),
    ),
    (
        "supercov_strong_phpunit9.php",
        include_str!("../runtime-assets/php/supercov_strong_phpunit9.php"),
    ),
    (
        "supercov_suite.php",
        include_str!("../runtime-assets/php/supercov_suite.php"),
    ),
];

/// What a copy is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// To say what the tests reach.
    Coverage,
    /// To run the tests with mutants: what the linters say is known.
    Mutants,
}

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

/// Gives the copy of the project at `root` what the run needs: `rewritten`
/// are its files that have another text. `places` spells the copy's directory
/// and the project's.
pub(crate) fn furnish(
    root: &Path,
    workspace: &Path,
    files: &PhpFiles,
    rewritten: &[(String, Vec<u8>)],
    purpose: Purpose,
    places: &[(String, String)],
) -> Result<(), String> {
    let runtime_files = match purpose {
        Purpose::Coverage => RUNTIME_FILES.as_slice(),
        Purpose::Mutants => STRONG_FILES.as_slice(),
    };
    let runtime = workspace.join(RUNTIME);
    let evidence = runtime.join("evidence");
    // fault-site: php-workspace.furnish.create-dir-all
    at(&evidence, fs::create_dir_all(&evidence))?;
    runtime_files.iter().try_for_each(|(name, text)| {
        let file = runtime.join(name);
        // fault-site: php-workspace.furnish.write
        at(&file, fs::write(&file, text))
    })?;
    crate::threads::parallel_map(rewritten, |(file, text)| rewrite(workspace, file, text))
        .into_iter()
        .collect::<Result<(), _>>()?;
    for vendor in &files.vendors {
        link_packages(root, workspace, vendor)?;
        load_runtime(workspace, vendor)?;
        read_authored(workspace, vendor)?;
    }
    let linters = crate::source_tools::tools_and_those_named(LINTERS);
    let directories = files.tools.iter();
    directories
        .flat_map(|directory| {
            linters
                .iter()
                .map(move |name| format!("{directory}/{name}"))
        })
        .try_for_each(|tool| send_home(root, workspace, &tool, purpose, places))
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
    let owners = list(&root.join(vendor))?;
    let owners = owners.iter().map(fs::DirEntry::path);
    let packages = owners
        .filter(|owner| owner.is_dir())
        .map(|owner| list(&owner))
        .collect::<Result<Vec<_>, _>>()?;
    let packages = packages.iter().flatten().map(fs::DirEntry::path);
    for from in packages.filter(|package| package.is_symlink()) {
        let leads = |path: &Path| canonicalize_simplified(path).ok();
        // One that leads nowhere is left as it is.
        let Some(target) = leads(&from) else {
            continue;
        };
        let target = match target.strip_prefix(root) {
            Ok(inside) => workspace.join(inside),
            Err(_) => target,
        };
        let to = workspace.join(from.strip_prefix(root).expect("it is in the project"));
        if leads(&to).is_some_and(|there| Some(there) == leads(&target)) {
            continue;
        }
        let _ = fs::remove_file(&to);
        // fault-site: php-workspace.link-packages.create-link
        at(&to, create_link(&target, &to, true))?;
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
        let files = files_below(workspace, &directory)?;
        files.iter().try_for_each(|file| {
            let asking = asking_for_authored(&read(workspace, file)?);
            asking.map_or(Ok(()), |text| rewrite(workspace, file, text.as_bytes()))
        })?;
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
    purpose: Purpose,
    places: &[(String, String)],
) -> Result<(), String> {
    let tool = fs::read(workspace.join(file)).unwrap_or_default();
    let first = tool.split(|byte| *byte == b'\n').next().unwrap_or_default();
    if memchr::memmem::find(first, b"php").is_none() {
        return Ok(());
    }
    let home = root.join(file);
    let launcher = match purpose {
        Purpose::Coverage => launcher(&home.to_string_lossy(), places),
        Purpose::Mutants => "#!/usr/bin/env php\n<?php\n".to_owned(),
    };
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
        return proc_close(proc_open(array_merge($php, $argv), [STDIN, STDOUT, STDERR], $pipes));
    }})($argv));
}}

return require $argv[0];
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::php_project::{discover_php_files, prepare_php_project};
    use crate::test_directory::TestDirectory;

    const AUTOLOAD: &str = "<?php\n\nif (PHP_VERSION_ID < 50600) {\n    exit(1);\n}\n\nrequire_once __DIR__ . '/composer/autoload_real.php';\n\nreturn ComposerAutoloaderInit0123::getLoader();\n";

    /// A project whose packages Composer installed, and its copy.
    struct Copied {
        root: TestDirectory,
        workspace: TestDirectory,
        places: Vec<(String, String)>,
    }

    fn directory() -> TestDirectory {
        let made = tempfile::tempdir().unwrap().keep();
        TestDirectory::adopt(canonicalize_simplified(&made).unwrap())
    }

    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn text(root: &Path, file: &str) -> String {
        fs::read_to_string(root.join(file)).unwrap()
    }

    impl Copied {
        fn new(files: &[(&str, &str)]) -> Self {
            let (root, workspace) = (directory(), directory());
            let installed = [
                ("vendor/autoload.php", AUTOLOAD),
                ("vendor/composer/autoload_real.php", "<?php\n"),
                ("src/a.php", "<?php f();\n"),
            ];
            for (file, text) in installed.iter().chain(files) {
                write(&root, file, text);
                write(&workspace, file, text);
            }
            let places = vec![(
                workspace.to_string_lossy().into_owned(),
                root.to_string_lossy().into_owned(),
            )];
            Self {
                root,
                workspace,
                places,
            }
        }

        fn furnish(&self) -> Result<(), String> {
            let files = discover_php_files(&self.root, "phpunit", false)?;
            let project = prepare_php_project(&self.workspace, files, None)?;
            furnish(
                &self.root,
                &self.workspace,
                &project.files,
                &project.instrumented,
                Purpose::Coverage,
                &self.places,
            )
        }
    }

    /// The copy has the runtime, and its autoloader loads it. A source has
    /// its probes, and what somebody wrote is beside the runtime.
    #[test]
    fn a_copy_is_given_the_runtime_and_the_probes() {
        let copy = Copied::new(&[]);
        copy.furnish().unwrap();
        for (name, written) in RUNTIME_FILES {
            assert_eq!(text(&copy.workspace, &format!("{RUNTIME}/{name}")), written);
        }
        assert!(copy.workspace.join(RUNTIME).join("evidence").is_dir());
        let source = text(&copy.workspace, "src/a.php");
        assert!(
            source.contains("\\PHPUnit_Supercov::$h[1]=1;f();"),
            "{source}"
        );
        assert_eq!(
            text(&copy.workspace, &format!("{RUNTIME}/authored/src/a.php")),
            "<?php f();\n"
        );
        assert_eq!(text(&copy.root, "src/a.php"), "<?php f();\n");

        let autoload = text(&copy.workspace, "vendor/autoload.php");
        let (before, after) = autoload.split_once("return ").unwrap();
        assert!(AUTOLOAD.starts_with(before));
        assert!(
            after.starts_with("(static function ($loader) {if("),
            "{after}"
        );
        let ends = "\\PHPUnit_Supercov::watch();return $loader;})(ComposerAutoloaderInit0123::getLoader());\n";
        assert!(after.ends_with(ends), "{after}");
    }

    /// A project without Composer has nothing else to be given.
    #[test]
    fn a_copy_without_packages_is_given_the_runtime() {
        let (root, workspace) = (directory(), directory());
        write(&root, "a.php", "<?php f();");
        write(&workspace, "a.php", "<?php f();");
        let files = discover_php_files(&root, "php a.php", false).unwrap();
        let project = prepare_php_project(&workspace, files, None).unwrap();
        furnish(
            &root,
            &workspace,
            &project.files,
            &project.instrumented,
            Purpose::Coverage,
            &[],
        )
        .unwrap();
        assert!(text(&workspace, "a.php").contains("$h[1]=1;f();"));
        assert!(
            workspace
                .join(RUNTIME)
                .join("supercov_runtime.php")
                .is_file()
        );
    }

    /// Where the packages' autoloader is not as Composer writes one, it is
    /// left as it is.
    #[test]
    fn an_autoloader_somebody_wrote_is_left_alone() {
        for written in [
            "<?php\nreturn require 'other.php';\n",
            "<?php\nreturn ComposerAutoloaderInit0123::getLoader()",
        ] {
            let copy = Copied::new(&[]);
            write(&copy.workspace, "vendor/autoload.php", written);
            copy.furnish().unwrap();
            assert_eq!(text(&copy.workspace, "vendor/autoload.php"), written);
        }
    }

    /// A file that was linked into the copy is the project's by another name.
    #[test]
    fn a_file_linked_into_the_copy_stays_as_it_was_in_the_project() {
        let copy = Copied::new(&[]);
        for file in ["src/a.php", "vendor/autoload.php"] {
            fs::remove_file(copy.workspace.join(file)).unwrap();
            fs::hard_link(copy.root.join(file), copy.workspace.join(file)).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = std::fs::Permissions::from_mode(0o755);
            fs::set_permissions(copy.root.join("src/a.php"), executable).unwrap();
        }
        copy.furnish().unwrap();
        assert_eq!(text(&copy.root, "src/a.php"), "<?php f();\n");
        assert_eq!(text(&copy.root, "vendor/autoload.php"), AUTOLOAD);
        assert_ne!(text(&copy.workspace, "vendor/autoload.php"), AUTOLOAD);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let kept = fs::metadata(copy.workspace.join("src/a.php")).unwrap();
            assert_eq!(kept.permissions().mode() & 0o777, 0o755);
        }
    }

    /// What reads source as text asks the runtime for what somebody wrote.
    #[test]
    fn what_reads_source_as_text_reads_what_was_written() {
        let reads = "<?php\nfunction f($file) { return file_get_contents($file); }\n";
        let copy = Copied::new(&[
            (
                "vendor/phpunit/php-code-coverage/src/deep/Parser.php",
                reads,
            ),
            ("vendor/phpunit/php-code-coverage/src/Other.php", "<?php\n"),
            ("vendor/phpunit/php-code-coverage/tests/Test.php", reads),
            ("vendor/phpunit/phpunit/src/Runner.php", reads),
        ]);
        copy.furnish().unwrap();
        let asks = "<?php\nfunction f($file) { return file_get_contents(\\PHPUnit_Supercov::authored($file)); }\n";
        let of = |file: &str| text(&copy.workspace, &format!("vendor/phpunit/{file}"));
        assert_eq!(of("php-code-coverage/src/deep/Parser.php"), asks);
        assert_eq!(of("php-code-coverage/src/Other.php"), "<?php\n");
        assert_eq!(of("php-code-coverage/tests/Test.php"), reads);
        assert_eq!(of("phpunit/src/Runner.php"), reads);
    }

    #[test]
    fn a_file_named_by_a_variable_is_asked_of_the_runtime() {
        for (reads, asks) in [
            ("$a = file($b);", "$a = file(@($b));"),
            (
                "\\file_get_contents($this->file, true)",
                "\\file_get_contents(@($this->file), true)",
            ),
            ("file($a) . file($b)", "file(@($a)) . file(@($b))"),
            ("(file($a", "(file(@($a)"),
        ] {
            let asks = asks.replace('@', "\\PHPUnit_Supercov::authored");
            assert_eq!(asking_for_authored(reads), Some(asks), "{reads}");
        }
        for other in [
            "file('a.php')",
            "file(__FILE__)",
            "file($a . 'b')",
            "file($a['b'])",
            "a_file($b)",
            "is_file($b)",
            "$this->file($b)",
            "A::file($b)",
            "function file($b)",
            "fopen($b)",
            "($b)",
            "$c = 1;",
        ] {
            assert_eq!(asking_for_authored(other), None, "{other}");
        }
    }

    /// A linter that is part of the command reads the project, not the copy.
    #[test]
    fn a_linter_is_sent_to_the_project() {
        let tool = "#!/usr/bin/env php\n<?php\n";
        let manifest = r#"{"config": {"bin-dir": "bin"}}"#;
        let copy = Copied::new(&[
            ("composer.json", manifest),
            ("bin/phpcs", tool),
            ("vendor/bin/phpstan", tool),
            ("vendor/bin/pint", "#!/bin/sh\n"),
            ("vendor/bin/ecs", ""),
            ("vendor/bin/phpunit", tool),
        ]);
        copy.furnish().unwrap();
        for file in ["bin/phpcs", "vendor/bin/phpstan"] {
            let launcher = text(&copy.workspace, file);
            let home = copy.root.join(file);
            let home = home.to_string_lossy().replace('\\', "\\\\");
            assert!(launcher.starts_with("#!/usr/bin/env php\n<?php\n\n"));
            assert!(
                launcher.contains(&format!("$argv[0] = '{home}';")),
                "{launcher}"
            );
        }
        for (file, written) in [
            ("vendor/bin/pint", "#!/bin/sh\n"),
            ("vendor/bin/ecs", ""),
            ("vendor/bin/phpunit", tool),
        ] {
            assert_eq!(text(&copy.workspace, file), written);
        }
        let quoted = launcher("/it's", &[("C:\\w".into(), "/it's".into())]);
        assert!(
            quoted.contains(r"$homes = ['C:\\w' => '/it\'s'];"),
            "{quoted}"
        );
        assert!(quoted.contains(r"$argv[0] = '/it\'s';"), "{quoted}");
    }

    /// A package that is a directory of the project's is the copy's there, and
    /// one from elsewhere is where it was.
    #[test]
    fn a_link_to_a_package_leads_to_the_copy_s_own() {
        let copy = Copied::new(&[
            ("packages/own/a.php", "<?php\n"),
            ("packages/right/a.php", "<?php\n"),
            ("vendor/acme/installed/a.php", "<?php\n"),
            ("vendor/acme/file.txt", ""),
        ]);
        let elsewhere = directory();
        write(&elsewhere, "a.php", "<?php\n");
        let link = |root: &Path, target: &Path, name: &str| {
            create_link(target, &root.join("vendor/acme").join(name), true).unwrap();
        };
        let (root, workspace) = (&*copy.root, &*copy.workspace);
        link(root, &root.join("packages/own"), "own");
        link(root, &root.join("packages/right"), "right");
        link(root, &elsewhere, "other");
        link(root, &root.join("packages/gone"), "gone");
        // As a copy finds them: one leads into the project, one is right as
        // it is, and one is missing.
        link(workspace, &root.join("packages/own"), "own");
        link(workspace, &workspace.join("packages/right"), "right");
        copy.furnish().unwrap();
        let leads = |name: &str| {
            let link = workspace.join("vendor/acme").join(name);
            canonicalize_simplified(&link).ok()
        };
        assert_eq!(leads("own"), Some(workspace.join("packages/own")));
        assert_eq!(leads("right"), Some(workspace.join("packages/right")));
        assert_eq!(leads("other"), Some(elsewhere.to_path_buf()));
        assert_eq!(leads("gone"), None);
        assert_eq!(
            leads("installed"),
            Some(workspace.join("vendor/acme/installed"))
        );
    }

    /// Every step that fails says which file it was at.
    #[test]
    fn a_step_that_fails_names_the_file() {
        let reads = "<?php f(file($a));\n";
        for (fault, file) in [
            (
                "fs.create_dir_all#php-workspace.furnish.create-dir-all",
                ".supercov/php/evidence",
            ),
            (
                "fs.write#php-workspace.furnish.write",
                ".supercov/php/supercov_runtime.php",
            ),
            ("fs.metadata#php-workspace.rewrite.metadata", "src/a.php"),
            (
                "fs.create_dir_all#php-workspace.rewrite.create-dir-all",
                "src/a.php",
            ),
            ("fs.rename#php-workspace.rewrite.rename", "src/a.php"),
            ("fs.write#php-workspace.rewrite.write", "src/a.php"),
            (
                "fs.set_permissions#php-workspace.rewrite.set-permissions",
                "src/a.php",
            ),
            (
                "fs.read_dir#php-workspace.link-packages.read-dir",
                "~vendor",
            ),
            (
                "fs.read_dir entry#php-workspace.link-packages.read-dir@2",
                "~vendor/",
            ),
            (
                "fs.symlink#php-workspace.link-packages.create-link",
                "vendor/pestphp/own",
            ),
            (
                "fs.read_to_string#php-workspace.read",
                "vendor/autoload.php",
            ),
            (
                "fs.rename#php-workspace.rewrite.rename@2",
                "vendor/autoload.php",
            ),
            (
                "fs.read_to_string#php-workspace.read@2",
                "vendor/pestphp/pest/src/A.php",
            ),
            (
                "fs.rename#php-workspace.rewrite.rename@3",
                "vendor/pestphp/pest/src/A.php",
            ),
            (
                "fs.rename#php-workspace.rewrite.rename@4",
                "vendor/bin/phpcs",
            ),
        ] {
            let link = fault.contains("symlink");
            if link && cfg!(windows) {
                continue;
            }
            let copy = Copied::new(&[
                ("vendor/pestphp/pest/src/A.php", reads),
                ("vendor/bin/phpcs", "#!/usr/bin/env php\n"),
            ]);
            if link {
                let target = copy.root.join("src");
                create_link(&target, &copy.root.join("vendor/pestphp/own"), true).unwrap();
            }
            let error = crate::fault::during(fault, || copy.furnish()).unwrap_err();
            // It lists the project's own directories, in any order.
            let named = match file.strip_prefix('~') {
                Some(own) => copy.root.join(own),
                None => copy.workspace.join(file),
            };
            let mut named = named.display().to_string();
            if !file.ends_with('/') {
                named.push_str(": ");
            }
            let error = error.replace('\\', "/");
            assert!(
                error.starts_with(&named.replace('\\', "/")),
                "{fault}: {error}"
            );
        }
    }

    /// Where mutants are tested, a tool of the project that a test starts
    /// does nothing: its mutants would change what it says.
    #[test]
    fn a_tool_does_nothing_where_mutants_are_tested() {
        let copy = Copied::new(&[("vendor/bin/phpcs", "#!/usr/bin/env php\n<?php run();\n")]);
        let files = discover_php_files(&copy.root, "phpunit", false).unwrap();
        let (root, workspace) = (&copy.root, &copy.workspace);
        furnish(root, workspace, &files, &[], Purpose::Mutants, &copy.places).unwrap();
        let tool = std::fs::read_to_string(workspace.join("vendor/bin/phpcs")).unwrap();
        assert_eq!(tool, "#!/usr/bin/env php\n<?php\n");
    }

    /// A directory of a package that reads source is listed before anything
    /// in it is read.
    #[test]
    fn a_package_that_cannot_be_listed_fails_the_run() {
        let copy = Copied::new(&[("vendor/pestphp/pest/src/A.php", "<?php\n")]);
        let files = discover_php_files(&copy.root, "phpunit", false).unwrap();
        let failed = crate::fault::during("fs.read_dir#php-project.walk.read-dir", || {
            let (root, workspace) = (&copy.root, &copy.workspace);
            furnish(root, workspace, &files, &[], Purpose::Mutants, &copy.places)
        });
        let error = failed.unwrap_err();
        assert!(error.starts_with("could not read "), "{error}");
    }
}
