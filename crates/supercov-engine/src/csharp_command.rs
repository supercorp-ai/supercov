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
const VALUED: [&str; 32] = [
    "--blame-crash-dump-type",
    "--blame-hang-dump-type",
    "--blame-hang-timeout",
    "--collect",
    "--config-file",
    "--device",
    "--diag",
    "--diagnostic-output-directory",
    "--environment",
    "--filter",
    "--launch-profile",
    "--logger",
    "--max-parallel-test-modules",
    "--maximum-failed-tests",
    "--minimum-expected-tests",
    "--project",
    "--results-directory",
    "--root-directory",
    "--settings",
    "--show-test-results",
    "--solution",
    "--test-adapter-path",
    "--test-modules",
    "--timeout",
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
    /// The project or the solution, or the directory it is in.
    target: Option<String>,
    /// Programs and tests that are there already, by their files.
    files: Vec<String>,
    /// The same, by a pattern of their files.
    modules: Option<String>,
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

fn is_program(word: &str) -> bool {
    word.ends_with(".dll") || word.ends_with(".exe")
}

impl Launch {
    fn read(root: &Path, words: &[String]) -> Self {
        let mut launch = Self::default();
        let mut rest = words.iter();
        while let Some(word) = rest.next() {
            let name = option_of(word);
            // `/p:Name=value` as MSBuild has it, and no path.
            let is_property = matches!(name, "/p" | "/property" | "-property");
            if !word.starts_with('-') && !is_property {
                if is_program(word) {
                    launch.files.push(word.clone());
                // A test framework's own options have values too.
                } else if launch.target.is_none() && root.join(word).exists() {
                    launch.target = Some(word.clone());
                }
                continue;
            }
            launch.built |= word == "--no-build";
            launch.restored |= word == "--no-restore";
            let says_how = BUILT_AS.contains(&name) || is_property;
            let mut option = vec![word.clone()];
            let mut value = word.get(name.len() + 1..).map(str::to_owned);
            if value.is_none() && (says_how || VALUED.contains(&name)) {
                value = rest.next().cloned();
                option.extend(value.clone());
            }
            match name {
                "--project" | "--solution" => launch.target = value,
                "--test-modules" => launch.modules = value,
                // Under Microsoft's testing platform it is how much is said.
                "--output" if value.as_deref().is_some_and(is_verbosity) => {}
                _ if says_how || name == "--use-current-runtime" || name == "--ucr" => {
                    launch.options.push(option);
                }
                _ => {}
            }
        }
        launch
    }
}

fn is_verbosity(output: &str) -> bool {
    output.eq_ignore_ascii_case("detailed") || output.eq_ignore_ascii_case("normal")
}

/// How the tests were built that a pattern of their files names, as far as it
/// says so.
fn configuration_of(modules: &str) -> Vec<String> {
    let mut parts = modules.split(['/', '\\']);
    let configuration = parts
        .find(|part| part.eq_ignore_ascii_case("release") || part.eq_ignore_ascii_case("debug"));
    let option = configuration.map(|configuration| ["-c", configuration]);
    option.into_iter().flatten().map(str::to_owned).collect()
}

/// The build that made the program or the tests at `file`: `bin` is in the
/// project's directory, and below it are what it was built as and for.
fn build_of(root: &Path, file: &str) -> Option<Vec<String>> {
    let file = file.replace('\\', "/");
    let mut parts = file.split('/').collect::<Vec<_>>();
    parts.pop();
    let bin = parts
        .iter()
        .rposition(|part| part.eq_ignore_ascii_case("bin"))?;
    let directory = parts[..bin].join("/");
    let project = crate::csharp_project::project_in(&root.join(&directory))?;
    let project = [directory.as_str(), &project].into_iter();
    let project = project.filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let mut build = vec![project.join("/")];
    for (option, value) in ["-c", "-f", "-r"].iter().zip(&parts[bin + 1..]) {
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
            program if is_program(program) => {}
            _ => continue,
        }
        // What comes after it is for the program that is run.
        let own = rest.iter().position(|word| word == "--");
        let launch = Launch::read(root, &rest[..own.unwrap_or(rest.len())]);
        let files = std::iter::once(verb).chain(&launch.files);
        let files = files.filter(|file| is_program(file));
        let made = files.filter_map(|file| Some(("build", build_of(root, file)?)));
        let mut asked = made.collect::<Vec<_>>();
        if let Some(modules) = &launch.modules {
            asked.push(("build", configuration_of(modules)));
        } else if asked.is_empty() && (launch.built || launch.restored) {
            let options = launch
                .options
                .iter()
                .filter(|option| launch.built || RESTORED_AS.contains(&option_of(&option[0])));
            let target = launch.target.iter();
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

/// Whether `dotnet test` in `root` hands what it does not know to the tests,
/// and not to MSBuild: Microsoft's testing platform runs them there.
fn is_testing_platform(root: &Path) -> bool {
    let files = root
        .ancestors()
        .flat_map(|directory| ["global.json", "dotnet.config"].map(|name| directory.join(name)));
    let mut texts = files.filter_map(|file| std::fs::read_to_string(file).ok());
    texts.any(|text| text.contains("Microsoft.Testing.Platform"))
}

/// The same command with a build of one process, where it is a `dotnet test`
/// that does not say how many it has. MSBuild starts one for each core, and
/// they end with the run: in a build of a few projects, starting them takes
/// longer than they save.
pub(crate) fn in_one_process(root: &Path, command: &[String]) -> Vec<String> {
    let own = command.iter().position(|word| word == "--");
    let own = &command[..own.unwrap_or(command.len())];
    let says = |word: &String| {
        let name = option_of(word).trim_start_matches(['-', '/']);
        let name = name.to_ascii_lowercase();
        let is_option = word.starts_with(['-', '/']);
        is_program(word) || is_option && ["m", "maxcpucount"].contains(&&*name)
    };
    let is_open = match own {
        [dotnet, verb, rest @ ..] => {
            name_of(dotnet) == "dotnet" && verb == "test" && !rest.iter().any(says)
        }
        _ => false,
    };
    let mut command = command.to_vec();
    if is_open && !is_testing_platform(root) {
        command.insert(2, "-m:1".into());
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    /// A solution with one project of tests.
    fn shop() -> TestDirectory {
        let root = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
        std::fs::create_dir_all(root.join("tests/Shop.Tests")).unwrap();
        for file in ["Shop.sln", "tests/Shop.Tests/Shop.Tests.csproj"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        root
    }

    fn builds(root: &Path, command: &str) -> Vec<String> {
        let command = command.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let builds = builds_before(root, &command);
        builds.iter().map(|build| build.join(" ")).collect()
    }

    #[test]
    fn a_small_build_has_one_process() {
        let root = shop();
        let given = |command: &str| {
            let command = command.split(' ').map(str::to_owned).collect::<Vec<_>>();
            in_one_process(&root, &command).join(" ")
        };
        for (command, expected) in [
            ("dotnet test", "dotnet test -m:1"),
            (
                "/opt/dotnet/dotnet.exe test tests -f net9.0 -- -m:2 a.dll",
                "/opt/dotnet/dotnet.exe test -m:1 tests -f net9.0 -- -m:2 a.dll",
            ),
        ] {
            assert_eq!(given(command), expected);
        }
        for command in [
            "dotnet",
            "dotnet run --project tests",
            "make test",
            "-- dotnet test",
            "dotnet test -m",
            "dotnet test /M:4",
            "dotnet test --maxcpucount:2",
            "dotnet test bin/Shop.Tests.dll",
        ] {
            assert_eq!(given(command), command);
        }
        let platform = r#"{"test": {"runner": "Microsoft.Testing.Platform"}}"#;
        std::fs::write(root.join("global.json"), platform).unwrap();
        assert_eq!(given("dotnet test"), "dotnet test");
    }

    #[test]
    fn a_command_that_builds_for_itself_needs_no_build() {
        let root = shop();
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
            assert_eq!(builds(&root, command), Vec::<String>::new(), "{command}");
        }
        // What one command built, the next one finds.
        let script = [
            "sh".to_owned(),
            "-c".to_owned(),
            "dotnet build && dotnet test --no-build".to_owned(),
        ];
        assert_eq!(builds_before(&root, &script), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_command_that_takes_the_build_for_done_has_it_done_as_it_says() {
        let root = shop();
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
            // The first that is there is what is tested, and a build that
            // two commands need is made once.
            (
                "dotnet test Shop.sln tests --no-build && dotnet test --no-build Shop.sln",
                "dotnet build Shop.sln",
            ),
            (
                "dotnet test --no-build --use-current-runtime",
                "dotnet build --use-current-runtime",
            ),
        ] {
            assert_eq!(builds(&root, command), [build], "{command}");
        }
    }

    /// `dotnet test` where the project asks for Microsoft's own testing
    /// platform, which has options of other names, and those of the test
    /// framework beside them.
    #[test]
    fn a_command_of_the_testing_platform_is_read_as_it_reads_it() {
        let root = shop();
        for (command, build) in [
            (
                "dotnet test --solution Shop.sln --no-build --output Detailed --ucr -c Release",
                "dotnet build Shop.sln --ucr -c Release",
            ),
            (
                "dotnet test --no-build --filter-class Shop.PriceTests --minimum-expected-tests 3",
                "dotnet build",
            ),
            (
                "dotnet test --test-modules **/bin/Release/net10.0/*.Tests.dll",
                "dotnet build -c Release",
            ),
            (
                "dotnet test --test-modules **/bin/debug/*.Tests.dll",
                "dotnet build -c debug",
            ),
            ("dotnet test --no-build --output normal", "dotnet build"),
            (
                "dotnet test --test-modules=artifacts/bin/**/*.Tests.dll --root-directory tests",
                "dotnet build",
            ),
        ] {
            assert_eq!(builds(&root, command), [build], "{command}");
        }
        assert_eq!(
            builds(&root, "dotnet test --no-build --output out"),
            ["dotnet build --output out"]
        );
    }

    #[test]
    fn tests_that_are_named_by_their_file_are_built_from_the_project_above_it() {
        let root = shop();
        for (command, build) in [
            (
                "dotnet vstest tests/Shop.Tests/bin/Release/net8.0/Shop.Tests.dll",
                "dotnet build tests/Shop.Tests/Shop.Tests.csproj -c Release -f net8.0",
            ),
            (
                "dotnet tests/Shop.Tests/bin/Debug/net8.0/linux-x64/Shop.Tests.dll --filter A",
                "dotnet build tests/Shop.Tests/Shop.Tests.csproj -c Debug -f net8.0 -r linux-x64",
            ),
            (
                "dotnet vstest tests/Shop.Tests/bin/Shop.Tests.exe",
                "dotnet build tests/Shop.Tests/Shop.Tests.csproj",
            ),
        ] {
            assert_eq!(builds(&root, command), [build], "{command}");
        }
        // One that no project here makes.
        assert_eq!(builds(&root, "dotnet vstest out/Shop.Tests.dll").len(), 0);
        assert_eq!(builds(&root, "dotnet vstest out/bin/Shop.dll").len(), 0);
    }
}
