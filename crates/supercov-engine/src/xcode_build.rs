//! Readies an Xcode project of the copy for a build with probes in it.
//!
//! Xcode's own plan of the build says what is compiled, and how
//! (`crate::xcode_plan`): nothing is read from the project itself. The sources
//! are rewritten where they stand, as a package's are (`crate::swift_build`).
//! What they call is in a library that is built beside the project, one for
//! each platform, and that the build finds by settings on its command line.
//! Another, which only bundles of tests link, says which test is running.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::csharp_tools::{failed, short};
use crate::fault_fs as fs;
use crate::swift_build::{
    Build, Package, Readied, Run, Target, digest, evidence_in, files_below, packages_of, place_of,
    telling, write,
};
use crate::swift_command::Launch;
use crate::swift_tools::{Toolchain, text_of, version};
use crate::xcode_command::Xcode;
use crate::xcode_plan::Compiled;

/// What says how a project is built, by how its name ends.
const CONFIGURATION: [&str; 7] = [
    ".pbxproj",
    ".xcconfig",
    ".xcscheme",
    ".xctestplan",
    ".xcworkspacedata",
    "Package.resolved",
    "Package.swift",
];

/// A platform that something of the project is built for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Platform {
    /// Its directory, as `$(PLATFORM_NAME)$(EFFECTIVE_PLATFORM_NAME)` says.
    name: String,
    sdk: String,
}

impl Platform {
    /// Of `arm64-apple-ios17.0-simulator` and the SDK's directory.
    fn of(target: &str, sdk: &str) -> Self {
        let name = Path::new(sdk).file_stem().unwrap_or_default();
        let name = name.to_string_lossy().to_lowercase();
        let name = name.trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.');
        let effective = match name {
            _ if target.ends_with("-macabi") => "-maccatalyst".to_owned(),
            "macosx" => String::new(),
            name => format!("-{name}"),
        };
        Self {
            name: format!("{name}{effective}"),
            sdk: sdk.to_owned(),
        }
    }

    /// Xcode's directory of the platform, where XCTest and Testing are.
    fn developer(&self) -> PathBuf {
        let place = Path::new(&self.sdk).ancestors().nth(2);
        place.unwrap_or(Path::new("/")).to_owned()
    }
}

/// `arm64`, `apple`, `ios`, `17.0` and `-simulator` of a target.
fn parts(target: &str) -> Option<(&str, &str, &str)> {
    let mut parts = target.splitn(4, '-');
    let (_, _, system) = (parts.next()?, parts.next()?, parts.next()?);
    let at = system.find(|letter: char| letter.is_ascii_digit())?;
    let (name, version) = system.split_at(at);
    let environment = &target[target.len() - parts.next().map_or(0, |rest| rest.len() + 1)..];
    Some((name, version, environment))
}

fn value_of<'a>(words: &'a [String], name: &str) -> Option<&'a str> {
    let mut pairs = words.windows(2);
    pairs.find(|pair| pair[0] == name).map(|pair| &*pair[1])
}

/// The compiler's words that decide which code is compiled, of all those that
/// Xcode gives it.
fn words_of(arguments: &[String]) -> Vec<String> {
    let mut words = telling(arguments);
    for name in ["-swift-version", "-sdk", "-target"] {
        let Some(value) = value_of(arguments, name) else {
            continue;
        };
        words.extend([name.to_owned(), value.to_owned()]);
    }
    words
}

/// Where the build of the copy goes: where the command has it, unless that is a
/// place of the user's own.
pub(crate) fn derived(project: &Xcode, copy: &Path, from: &Path, place: &Path) -> PathBuf {
    let asked = project.derived.as_ref();
    let asked = asked.map(|asked| crate::swift_build::plain(&from.join(asked)));
    asked
        .filter(|asked| asked.starts_with(copy))
        .unwrap_or_else(|| place.join("derived"))
}

/// The settings that a build finds Supercov's part by, kept in `place`.
pub(crate) fn settings(place: &Path) -> Vec<String> {
    // An app of this Mac may be kept from every file but its own: it gets to
    // write what its tests reached.
    let entitled = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>com.apple.security.temporary-exception.files.absolute-path.read-write</key><array><string>{}/</string></array></dict></plist>",
        evidence_in(place).display()
    );
    let place = place.join("library").display().to_string();
    let platform = format!("\"{place}/$(PLATFORM_NAME)$(EFFECTIVE_PLATFORM_NAME)\"");
    vec![
        format!("SWIFT_INCLUDE_PATHS=$(inherited) \"{place}/include\" {platform}"),
        format!(
            "OTHER_LDFLAGS=$(inherited) -L{platform} -lSupercovProbes $(SUPERCOV_LINK_$(WRAPPER_EXTENSION))"
        ),
        "SUPERCOV_LINK_xctest=-lSupercovTests".into(),
        "SWIFT_TREAT_WARNINGS_AS_ERRORS=NO".into(),
        "CODE_SIGN_ENTITLEMENTS_CONTENTS=$(SUPERCOV_ENTITLED_$(PLATFORM_NAME))".into(),
        format!("SUPERCOV_ENTITLED_macosx={entitled}"),
    ]
}

impl Build<'_> {
    /// Asks Xcode what the project is made of, unless nothing that says so has
    /// changed.
    pub(crate) fn describe_project(&mut self, project: &Xcode) -> Result<(), String> {
        let mut seen = Sha256::new();
        seen.update(version());
        seen.update(env!("CARGO_PKG_VERSION"));
        seen.update(&self.toolchain.identity);
        seen.update(format!("{:?}{:?}", project.options, project.settings));
        seen.update(format!("{}", project.tests()));
        seen.update(settings(&self.place).join(" "));
        files_below(self.copy, &mut |file| {
            if self.is_output(file) {
                return;
            }
            let name = file.as_os_str().as_encoded_bytes();
            seen.update(name);
            if CONFIGURATION
                .iter()
                .any(|end| name.ends_with(end.as_bytes()))
            {
                seen.update(fs::read(file).unwrap_or_default());
            }
        });
        let seen = short(seen);
        if seen == self.package.described {
            return Ok(());
        }
        let (derived, words) = self.words_of_build(project);
        let environment = &self.toolchain.environment;
        let planned = crate::xcode_plan::plan(environment, &words, self.from, &derived)?;
        self.package.targets = self.project_targets(planned)?;
        self.package.described = seen;
        Ok(())
    }

    /// Where the build goes, and the words of the command for it.
    pub(crate) fn words_of_build(&self, project: &Xcode) -> (PathBuf, Vec<String>) {
        let action = match project.tests() {
            true => "build-for-testing",
            false => "build",
        };
        let derived = derived(project, self.copy, self.from, &self.place);
        let to = derived.display().to_string();
        let mut words = project.words(&[action], &to, &settings(&self.place));
        // So that one build says all that the compiler refuses.
        words.push("-IDEBuildingContinueBuildingAfterErrors=YES".into());
        (derived, words)
    }

    fn project_targets(&self, planned: Vec<Compiled>) -> Result<Vec<Target>, String> {
        let mut found = Vec::new();
        for of in planned {
            let target = value_of(&of.words, "-target").unwrap_or_default();
            let runs_here = ["-simulator", "-macabi"].iter();
            if !target.contains("-macos") && !runs_here.clone().any(|end| target.ends_with(end)) {
                return Err(format!(
                    "it is built for a device ({target}), and what tests reach there cannot be read: name a simulator or this Mac as the -destination"
                ));
            }
            // What a build makes itself is in no place of the project's.
            let sources = of.sources.iter().filter_map(|path| self.named(path));
            let sources = sources.filter(|path| {
                let of_another = crate::swift_project::beside(path) == Some("dependency");
                !of_another && !path.starts_with(".supercov/")
            });
            found.push(Target {
                module: value_of(&of.words, "-module-name")
                    .unwrap_or(&of.target)
                    .to_owned(),
                kind: if of.is_tests { "test" } else { "library" }.into(),
                swift: true,
                words: words_of(&of.words),
                sources: sources.collect(),
                name: of.target,
            });
        }
        // A file may be in several targets, and is rewritten once: as the
        // first that is not of tests has it.
        found.sort_by_key(Target::is_tests);
        let mut seen = BTreeSet::new();
        for target in &mut found {
            target.sources.retain(|path| seen.insert(path.clone()));
        }
        Ok(found)
    }

    fn platforms(&self) -> BTreeMap<Platform, Vec<&Target>> {
        let mut platforms = BTreeMap::<_, Vec<_>>::new();
        for target in &self.package.targets {
            let of = |name: &str| value_of(&target.words, name).unwrap_or_default();
            let platform = Platform::of(of("-target"), of("-sdk"));
            platforms.entry(platform).or_default().push(target);
        }
        platforms
    }

    /// What `canImport` may answer yes to: what the SDKs have, what the project
    /// itself is made of, and the targets of the packages it uses.
    pub(crate) fn project_modules(&self) -> BTreeSet<String> {
        let mut found = BTreeSet::from(["Swift".to_owned()]);
        let mut add = |directory: &Path| {
            let entries = fs::read_dir(directory).into_iter().flatten().flatten();
            found.extend(entries.filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let ends = [".framework", ".swiftmodule"];
                let name = ends.iter().find_map(|end| name.strip_suffix(end))?;
                Some(name.to_owned())
            }));
        };
        for platform in self.platforms().keys() {
            let sdk = Path::new(&platform.sdk);
            add(&sdk.join("System/Library/Frameworks"));
            add(&sdk.join("usr/lib/swift"));
            add(&platform.developer().join("Library/Frameworks"));
        }
        let project = self.launch.project.as_ref();
        let derived = project.map(|project| derived(project, self.copy, self.from, &self.place));
        let checkouts = derived.map(|derived| derived.join("SourcePackages/checkouts"));
        let checkouts = checkouts.and_then(|checkouts| fs::read_dir(checkouts).ok());
        for package in checkouts.into_iter().flatten().flatten() {
            let sources = fs::read_dir(package.path().join("Sources"));
            let sources = sources.into_iter().flatten().flatten();
            found.extend(sources.filter_map(|entry| entry.file_name().into_string().ok()));
        }
        found
    }

    /// Whether the build wrote it.
    fn is_output(&self, file: &Path) -> bool {
        let output = self.package.output.as_str();
        !output.is_empty() && file.starts_with(self.copy.join(output))
    }

    /// All that is there beside the sources that were rewritten, by when it was
    /// written: a build is of that too.
    fn around(&self) -> String {
        let mut around = Sha256::new();
        files_below(self.copy, &mut |file| {
            let local = file.strip_prefix(self.copy).unwrap_or(file).to_str();
            let is_ours = local.is_some_and(|path| self.package.written.contains_key(path));
            if is_ours || self.is_output(file) {
                return;
            }
            around.update(file.as_os_str().as_encoded_bytes());
            if let Ok(about) = fs::metadata(file) {
                around.update(format!("{} {:?}", about.len(), about.modified().ok()));
            }
        });
        short(around)
    }

    /// The libraries, one for each platform that something is built for.
    pub(crate) fn furnish_project(&mut self) -> Result<(), String> {
        self.package.around = self.around();
        let (settings, hits) = self.numbers_and_folder();
        let place = self.place.join("library");
        for (path, text) in [
            ("include/sc.h", text_of("sc.h")),
            ("include/sc_testing.h", text_of("sc_testing.h")),
            ("include/sc_library.h", ""),
            ("include/sc_hits.h", &hits),
            ("include/module.modulemap", crate::swift_build::MAP),
            ("sc.c", text_of("sc.c")),
            ("sc_config.h", &settings),
            ("start.c", text_of("start.c")),
            ("turn.c", text_of("turn.c")),
            ("host.c", text_of("host.c")),
            ("SupercovHost.swift", text_of("SupercovHost.swift")),
            ("SupercovProbes.swift", text_of("SupercovProbes.swift")),
            ("SupercovTests.swift", text_of("SupercovTests.swift")),
        ] {
            write(&place.join(path), text.as_bytes())?;
        }
        let sources = digest(format!("{} {settings} {hits}", self.toolchain.identity).as_bytes());
        let platforms = self.platforms();
        let mut platforms = platforms.iter().collect::<Vec<_>>();
        // Macros, and tools that a build runs, are this Mac's own.
        let here = Platform {
            name: "macosx".into(),
            sdk: self.sdk_of("macosx")?,
        };
        let nothing = Vec::new();
        if !platforms
            .iter()
            .any(|(platform, _)| platform.name == here.name)
        {
            platforms.push((&here, &nothing));
        }
        let built = crate::threads::parallel_map(&platforms, |(platform, targets)| {
            let library = Library {
                toolchain: self.toolchain,
                place: &place,
                platform,
                // A library is of use only to what is built for as new a
                // system as it is, and nothing older.
                target: oldest(targets.iter().copied()),
                tests: oldest(targets.iter().copied().filter(|target| target.is_tests())),
            };
            library.build(&sources)
        });
        built.into_iter().collect()
    }

    fn sdk_of(&self, name: &str) -> Result<String, String> {
        let words = ["--sdk", name, "--show-sdk-path"];
        let said = self.toolchain.run("xcrun", &words, None)?;
        Ok(String::from_utf8_lossy(&said.stdout).trim().to_owned())
    }
}

impl Run<'_> {
    /// Builds the Xcode project that `arguments` are about, with probes in it,
    /// and has them run what was built.
    pub(crate) fn ready_project(&self, arguments: &mut Vec<OsString>) -> Readied {
        let Some(project) = Xcode::read(&crate::swift_build::words_of(arguments)) else {
            return Ok(None);
        };
        // One that only runs tests may name what was built, and no project.
        let last = || {
            let mut packages = packages_of(self.copy).into_iter();
            let is_it =
                |place: &Path, package: &Package| package.is_project && evidence_in(place).is_dir();
            Some(packages.find(|(place, package)| is_it(place, package))?.0)
        };
        let file = project.file_in(self.from);
        let file = file.filter(|file| file.starts_with(self.copy));
        let of = |file: &PathBuf| {
            Some(place_of(
                self.copy,
                file.strip_prefix(self.copy).ok()?.to_str()?,
            ))
        };
        let place = match file.as_ref().and_then(of) {
            None if project.builds() => return Ok(None),
            Some(place) => place,
            None => match last() {
                Some(place) => place,
                None => return Ok(None),
            },
        };
        let launch = Launch {
            tests: project.runs_tests(),
            project: Some(project.clone()),
            ..Launch::default()
        };
        let derived = derived(&project, self.copy, self.from, &place);
        let built = if let Some(file) = file.filter(|_| project.builds()) {
            let directory = file.parent().unwrap_or(&file).to_owned();
            match self.build(launch, place.clone(), directory, derived.clone())? {
                Ok((_, built)) => Some(Ok(built)),
                Err(said) => return Ok(Some(Err(said))),
            }
        } else if evidence_in(&place).is_dir() {
            None
        } else {
            return Ok(None);
        };
        let ours = |end: &str| evidence_in(&place).join(format!("{}.{end}", std::process::id()));
        let results = match &project.results {
            Some(own) => self.from.join(own),
            None => ours("xcresult"),
        };
        if project.runs_tests() {
            write(&ours("results"), results.display().to_string().as_bytes())?;
        }
        let settings = settings(&place);
        let (derived, results) = (derived.display().to_string(), results.display().to_string());
        let words = project.itself(built.is_some(), &derived, &results, &settings);
        *arguments = words.into_iter().map(OsString::from).collect();
        Ok(built)
    }
}

/// Where the project in `place` has Supercov's part for `target`, and Xcode's
/// directory of its platform.
pub(crate) fn library_of(place: &Path, target: &Target) -> (PathBuf, PathBuf) {
    let of = |name: &str| value_of(&target.words, name).unwrap_or_default();
    let platform = Platform::of(of("-target"), of("-sdk"));
    let developer = platform.developer();
    (place.join("library").join(platform.name), developer)
}

/// The oldest system that one of `targets` is built for.
fn oldest<'a>(targets: impl Iterator<Item = &'a Target>) -> Option<String> {
    let targets = targets.filter_map(|target| value_of(&target.words, "-target"));
    let oldest = targets.min_by_key(|target| {
        let version = parts(target).map_or("", |(_, version, _)| version);
        crate::swift_build::numbers(version)
    });
    oldest.map(str::to_owned)
}

/// Supercov's part for one platform.
struct Library<'a> {
    toolchain: &'a Toolchain,
    place: &'a Path,
    platform: &'a Platform,
    target: Option<String>,
    tests: Option<String>,
}

impl Library<'_> {
    /// Builds it, unless what is there is of the same `sources`: another would
    /// have everything that imports it compiled again.
    fn build(&self, sources: &str) -> Result<(), String> {
        let place = self.place.join(&self.platform.name);
        let of = format!(
            "{sources} {:?} {:?} {}",
            self.target, self.tests, self.platform.sdk
        );
        let mark = place.join("of");
        if fs::read_to_string(&mark).is_ok_and(|before| before == of) {
            return Ok(());
        }
        // fault-site: xcode-build.library
        fs::create_dir_all(&place).map_err(|error| failed(&place, error))?;
        let architectures = ["arm64", "x86_64"];
        let done = crate::threads::parallel_map(&architectures, |of| self.of(&place, of));
        done.into_iter().collect::<Result<Vec<()>, _>>()?;
        for (name, whole) in [
            ("libSupercovProbes", "libSupercovProbes.dylib"),
            ("libSupercovTests", "libSupercovTests.dylib"),
            ("host", "host"),
        ] {
            if name != "libSupercovProbes" && self.tests.is_none() {
                continue;
            }
            let file = |name: &str| place.join(name).display().to_string();
            let words = [
                "-create",
                &file(&format!("{name}-arm64")),
                &file(&format!("{name}-x86_64")),
                "-output",
                &file(whole),
            ];
            self.toolchain.run("lipo", &words, None)?;
        }
        write(&mark, of.as_bytes())
    }

    fn of(&self, place: &Path, architecture: &str) -> Result<(), String> {
        let (name, version, environment) = match &self.target {
            Some(target) => parts(target).ok_or_else(|| format!("no known target: {target}"))?,
            None => ("macos", "11.0", ""),
        };
        let target = |version: &str| format!("{architecture}-apple-{name}{version}{environment}");
        let sdk = &self.platform.sdk;
        let at = |name: String| place.join(name).display().to_string();
        let compiled = |source: &str| -> Result<String, String> {
            let object = at(format!("{source}-{architecture}.o"));
            let words = [
                "-target",
                &target(version),
                "-isysroot",
                sdk,
                "-O2",
                "-c",
                source,
                "-o",
                &object,
            ];
            self.toolchain.run("clang", &words, Some(self.place))?;
            Ok(object)
        };
        let support = format!("{sdk}/System/iOSSupport/System/Library/Frameworks");
        let library = |module: &str, target: &str, more: &[&str]| {
            let output = at(format!("lib{module}-{architecture}"));
            let installed = at(format!("lib{module}.dylib"));
            let mut words = vec![
                "-target",
                target,
                "-sdk",
                sdk,
                "-emit-library",
                "-parse-as-library",
                "-suppress-warnings",
                "-O",
                "-module-name",
                module,
                "-I",
                "include",
                "-framework",
                "CoreFoundation",
                "-o",
                &output,
                "-Xlinker",
                "-install_name",
                "-Xlinker",
                &installed,
            ];
            if environment == "-macabi" {
                // What a Mac has of an iPhone's frameworks.
                words.extend(["-Fsystem", &support]);
            }
            words.extend(more);
            self.toolchain
                .run("swiftc", &words, Some(self.place))
                .map(drop)
        };
        let modules = place.join("SupercovProbes.swiftmodule");
        fs::create_dir_all(&modules).map_err(|error| failed(&modules, error))?;
        let module = modules.join(format!(
            "{architecture}-apple-{name}{environment}.swiftmodule"
        ));
        let module = module.display().to_string();
        let (runtime, turn) = (compiled("sc.c")?, compiled("turn.c")?);
        let words = [
            "SupercovProbes.swift",
            "-emit-module-path",
            &module,
            "-enable-library-evolution",
            "-enable-experimental-feature",
            "BuiltinModule",
            &runtime,
            &turn,
        ];
        library("SupercovProbes", &target(version), &words)?;
        let Some(tests) = &self.tests else {
            return Ok(());
        };
        let probes = at(format!("libSupercovProbes-{architecture}"));
        let start = compiled("start.c")?;
        let developer = self.platform.developer();
        let frameworks = developer.join("Library/Frameworks").display().to_string();
        let libraries = developer.join("usr/lib").display().to_string();
        let version = parts(tests).map_or(version, |(_, version, _)| version);
        let host = at(format!("host-{architecture}"));
        let words = [
            "-target",
            &target(version),
            "-isysroot",
            sdk,
            "-framework",
            "CoreFoundation",
            "host.c",
            "-o",
            &host,
        ];
        self.toolchain.run("clang", &words, Some(self.place))?;
        let words = [
            "SupercovTests.swift",
            "SupercovHost.swift",
            &*start,
            &probes,
            "-F",
            &frameworks,
            "-I",
            &libraries,
            "-L",
            &libraries,
            "-Xlinker",
            "-rpath",
            "-Xlinker",
            &frameworks,
            "-Xlinker",
            "-rpath",
            "-Xlinker",
            &libraries,
        ];
        library("SupercovTests", &target(version), &words)
    }
}
