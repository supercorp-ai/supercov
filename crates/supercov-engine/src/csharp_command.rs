//! What a test command takes to be built already, which is not in the copy it
//! is run in.

use std::path::Path;

/// The options that say what is built, each with a value, of `dotnet build`
/// and of those that build before they run.
const BUILT_AS: [&str; 14] = [
    "--arch",
    "--artifacts-path",
    "--configuration",
    "--framework",
    "--os",
    "--output",
    "--property",
    "--runtime",
    "-a",
    "-c",
    "-f",
    "-o",
    "-p",
    "-r",
];

/// Those of them that `dotnet restore` has too.
const RESTORED_AS: [&str; 6] = [
    "--artifacts-path",
    "--property",
    "--runtime",
    "-p",
    "-r",
    "/p",
];

/// Other options with a value, which is no project to build.
const VALUED: [&str; 21] = [
    "--blame-crash-dump-type",
    "--blame-hang-dump-type",
    "--blame-hang-timeout",
    "--collect",
    "--diag",
    "--environment",
    "--filter",
    "--launch-profile",
    "--logger",
    "--max-parallel-test-modules",
    "--results-directory",
    "--settings",
    "--test-adapter-path",
    "--verbosity",
    "-d",
    "-e",
    "-l",
    "-lp",
    "-s",
    "-t",
    "-v",
];

/// A `dotnet test` or `dotnet run`, as far as it says what is built.
#[derive(Default)]
struct Launch {
    targets: Vec<String>,
    /// The options that say how, as they are written.
    options: Vec<Vec<String>>,
    built: bool,
    restored: bool,
}

/// An option's name, without a value written to it: `-c:Release`.
fn option_of(word: &str) -> &str {
    let end = word.find(['=', ':']).unwrap_or(word.len());
    &word[..end]
}

impl Launch {
    fn read(words: &[String]) -> Self {
        let mut launch = Self::default();
        let mut rest = words.iter();
        while let Some(word) = rest.next() {
            let name = option_of(word);
            // `/p:Name=value` as MSBuild has it, and no path.
            let is_property = matches!(name, "/p" | "/property" | "-property");
            if !word.starts_with('-') && !is_property {
                launch.targets.push(word.clone());
                continue;
            }
            launch.built |= word == "--no-build";
            launch.restored |= word == "--no-restore";
            let apart = name.len() == word.len();
            let mut value = || if apart { rest.next().cloned() } else { None };
            if matches!(name, "--project" | "--solution") {
                let joined = word.get(name.len() + 1..).map(str::to_owned);
                launch.targets.extend(joined.or_else(value));
            } else if BUILT_AS.contains(&name) || is_property {
                let option = std::iter::once(word.clone()).chain(value());
                launch.options.push(option.collect());
            } else if VALUED.contains(&name) {
                value();
            }
        }
        launch
    }
}

/// The build that made the program or the tests at `file`: `bin` is in the
/// project's directory, and below it are what it was built as and for.
fn build_of(root: &Path, file: &str) -> Option<Vec<String>> {
    let file = file.replace('\\', "/");
    let parts = file.split('/').collect::<Vec<_>>();
    let bin = parts
        .iter()
        .rposition(|part| part.eq_ignore_ascii_case("bin"))?;
    let directory = parts[..bin].join("/");
    let project = crate::csharp_project::project_in(&root.join(&directory))?;
    let project = [directory.as_str(), &project].into_iter();
    let project = project.filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let mut build = vec![project.join("/")];
    let (_, below) = parts[bin + 1..].split_last()?;
    for (option, value) in ["-c", "-f", "-r"].iter().zip(below) {
        build.extend([(*option).to_owned(), (*value).to_owned()]);
    }
    Some(build)
}

/// The words of a command, a package script's written out.
fn words_of(root: &Path, command: &[String]) -> Vec<String> {
    let named = |word: &String| name_of(word) == "dotnet";
    // One that names it has its words already.
    if command.first().is_some_and(named) {
        return command.to_vec();
    }
    let script = crate::project_discovery::script_command(root, command)
        .unwrap_or_else(|| command.join(" "));
    // One that is not finished does nothing.
    crate::rust_test_runner::shell_words(&script).unwrap_or_default()
}

fn name_of(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.trim_end_matches(".exe")
}

/// The builds that `command` takes to be done, each a command of its own: a
/// project's builds are not in its copy, which has those of the last run.
pub(crate) fn builds_before(root: &Path, command: &[String]) -> Vec<Vec<String>> {
    let words = words_of(root, command);
    let mut builds = Vec::new();
    for words in words.split(|word| matches!(word.as_str(), "&&" | "||" | ";" | "|")) {
        let Some(dotnet) = words.iter().position(|word| name_of(word) == "dotnet") else {
            continue;
        };
        let Some((verb, rest)) = words[dotnet + 1..].split_first() else {
            continue;
        };
        match verb.as_str() {
            // What one command builds, those after it find.
            "build" | "msbuild" | "pack" | "publish" => break,
            "exec" | "run" | "test" | "vstest" => {}
            program if program.ends_with(".dll") => {}
            _ => continue,
        }
        // What comes after it is for the program that is run.
        let own = rest.iter().position(|word| word == "--");
        let launch = Launch::read(&rest[..own.unwrap_or(rest.len())]);
        let files = std::iter::once(verb).chain(&launch.targets);
        let files = files.filter(|target| target.ends_with(".dll") || target.ends_with(".exe"));
        let made = files.filter_map(|file| Some(("build", build_of(root, file)?)));
        let mut asked = made.collect::<Vec<_>>();
        if asked.is_empty() && (launch.built || launch.restored) {
            let options = launch
                .options
                .iter()
                .filter(|option| launch.built || RESTORED_AS.contains(&option_of(&option[0])));
            let target = launch.targets.first().into_iter();
            let arguments = target.chain(options.flatten()).cloned();
            let verb = if launch.built { "build" } else { "restore" };
            asked.push((verb, arguments.collect()));
        }
        for (verb, arguments) in asked {
            let mut build = vec![words[dotnet].clone(), verb.to_owned()];
            build.extend(arguments);
            if !builds.contains(&build) {
                builds.push(build);
            }
        }
    }
    builds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    fn builds(root: &Path, command: &str) -> Vec<String> {
        let command = command.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let builds = builds_before(root, &command);
        builds.iter().map(|build| build.join(" ")).collect()
    }

    #[test]
    fn a_command_that_builds_for_itself_needs_no_build() {
        let root = Path::new("/nowhere");
        for command in [
            "dotnet test",
            "dotnet test Shop.sln -c Release --logger trx",
            "dotnet run --project tests/Shop.Tests",
            "dotnet tool restore",
            "dotnet",
            "make test",
            "./build.sh --no-build",
            "sh -c 'dotnet",
        ] {
            assert_eq!(builds(root, command), Vec::<String>::new(), "{command}");
        }
        // What one command built, the next one finds.
        let script = [
            "sh".to_owned(),
            "-c".to_owned(),
            "dotnet build && dotnet test --no-build".to_owned(),
        ];
        assert_eq!(builds_before(root, &script), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_command_that_takes_the_build_for_done_has_it_done_as_it_says() {
        let root = Path::new("/nowhere");
        for (command, build) in [
            ("dotnet test --no-build", "dotnet build"),
            (
                "dotnet test Shop.sln --no-build -c Release --filter Name=A -f net8.0",
                "dotnet build Shop.sln -c Release -f net8.0",
            ),
            (
                "/opt/dotnet/dotnet test --configuration=Release --no-build /p:Version=2 -v q -- a.b=c",
                "/opt/dotnet/dotnet build --configuration=Release /p:Version=2",
            ),
            (
                "dotnet run --no-build --project tests/Shop.Tests -p A=1",
                "dotnet build tests/Shop.Tests -p A=1",
            ),
            (
                "dotnet test --project=tests/Shop.Tests --no-build",
                "dotnet build tests/Shop.Tests",
            ),
            (
                "dotnet test --no-restore -c Release -p:Version=2 tests",
                "dotnet restore tests -p:Version=2",
            ),
        ] {
            assert_eq!(builds(root, command), [build], "{command}");
        }
    }

    #[test]
    fn tests_that_are_named_by_their_file_are_built_from_the_project_above_it() {
        let root = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
        let project = root.join("tests/Shop.Tests");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("Shop.Tests.csproj"), "<Project/>").unwrap();
        for (command, build) in [
            (
                "dotnet vstest tests/Shop.Tests/bin/Release/net8.0/Shop.Tests.dll",
                "dotnet build tests/Shop.Tests/Shop.Tests.csproj -c Release -f net8.0",
            ),
            (
                "dotnet tests/Shop.Tests/bin/Debug/net8.0/linux-x64/Shop.Tests.dll --filter A",
                "dotnet build tests/Shop.Tests/Shop.Tests.csproj -c Debug -f net8.0 -r linux-x64",
            ),
        ] {
            assert_eq!(builds(&root, command), [build], "{command}");
        }
        // One that no project here makes.
        assert_eq!(builds(&root, "dotnet vstest out/Shop.Tests.dll").len(), 0);
        assert_eq!(builds(&root, "dotnet vstest out/bin/Shop.dll").len(), 0);
    }
}
