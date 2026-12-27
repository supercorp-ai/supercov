//! Microsoft's compiler, and Clang where it takes that one's place: what their
//! options mean, how Windows writes a command down, and what their errors look
//! like. The rest of Supercov knows GCC's ways.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::cpp_project::is_unit;

/// Which of the two a compiler is, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cl {
    Microsoft,
    Clang,
}

impl Cl {
    pub(crate) fn of(compiler: &Path) -> Option<Self> {
        // A path of Windows' has other separators than where this may run.
        let name = compiler.to_string_lossy().to_ascii_lowercase();
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        match name.trim_end_matches(".exe") {
            "cl" => Some(Self::Microsoft),
            name if name.starts_with("clang-cl") => Some(Self::Clang),
            _ => None,
        }
    }

    /// What is added to every command: probes are nothing to warn of, and a
    /// file with them has more sections than an object holds unasked.
    pub(crate) fn quiet(self) -> &'static [&'static str] {
        match self {
            Self::Microsoft => &["/w", "/bigobj"],
            Self::Clang => &["/w", "/bigobj", "-Wno-narrowing", "-Wno-invalid-constexpr"],
        }
    }

    /// What makes errors say where they are, to the column.
    pub(crate) fn precise(self) -> &'static [&'static str] {
        match self {
            Self::Microsoft => &["/diagnostics:column"],
            Self::Clang => &["/clang:-ferror-limit=0", "/clang:-fno-caret-diagnostics"],
        }
    }
}

/// Options of a directory that headers are looked for in.
pub(crate) const DIRECTORIES: [&str; 6] =
    ["/I", "-I", "/external:I", "-external:I", "/imsvc", "-imsvc"];

/// Whether an argument asks for warnings or makes an error of one, leaves the object for the
/// linker to compile, or has the compiler skip what is in front of a header it
/// has read before: the runtime is.
pub(crate) fn is_left_out(argument: &OsStr) -> bool {
    let text = argument.to_string_lossy();
    let Some(option) = text.strip_prefix(['/', '-']) else {
        return false;
    };
    let numbered = option.strip_prefix("we").or(option.strip_prefix('W'));
    matches!(option, "GL" | "Wall" | "sdl")
        || numbered.is_some_and(|number| number.starts_with(|digit: char| digit.is_ascii_digit()))
        || ["WX", "Werror", "Yc", "Yu", "analyze", "flto"]
            .iter()
            .any(|start| option.starts_with(start))
}

/// What a command asks for.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    /// Where in the arguments the sources are.
    pub(crate) sources: Vec<usize>,
    /// The object file, or the directory of them, if it says.
    pub(crate) objects: Option<String>,
    /// The header it would keep compiled, where it does.
    pub(crate) header: Option<String>,
    pub(crate) compiles: bool,
}

/// Options whose value is the next argument if nothing is right behind them.
const WITH_A_VALUE: [&str; 13] = [
    "D",
    "FI",
    "Fd:",
    "Fe:",
    "Fo:",
    "Fp:",
    "I",
    "Tc",
    "Tp",
    "U",
    "Xclang",
    "external:I",
    "imsvc",
];

impl Asked {
    pub(crate) fn of(arguments: &[OsString]) -> Self {
        let mut asked = Self {
            compiles: true,
            ..Self::default()
        };
        let mut every = false;
        let mut only_files = false;
        let mut keeps_header = false;
        let mut header = None;
        let mut unknown = Vec::new();
        let mut index = 0;
        while index < arguments.len() {
            let text = arguments[index].to_string_lossy();
            let option = text.strip_prefix(['/', '-']).filter(|_| !only_files);
            let Some(option) = option else {
                unknown.push(index);
                index += 1;
                continue;
            };
            let apart = WITH_A_VALUE.contains(&option);
            // What the two letters of an option are followed by.
            let value = || {
                let joined = &option[2..];
                let joined = joined.strip_prefix(':').unwrap_or(joined);
                let next = arguments.get(index + 1).filter(|_| apart);
                Some(next.map_or(joined.to_owned(), |next| {
                    next.to_string_lossy().into_owned()
                }))
            };
            match option {
                // What comes after it is the linker's.
                "link" => break,
                "-" => only_files = true,
                "E" | "EP" | "P" | "Zs" | "?" | "help" | "HELP" => asked.compiles = false,
                "TC" | "TP" => every = true,
                _ if option.starts_with("scanDependencies") => asked.compiles = false,
                _ if option.starts_with("Tc") || option.starts_with("Tp") => {
                    asked.sources.push(index + usize::from(apart));
                }
                _ if option.starts_with("Fo") => asked.objects = value(),
                _ if option.starts_with("Fp") => header = value(),
                _ if option.starts_with("Yc") => keeps_header = true,
                _ => {}
            }
            index += 1 + usize::from(apart);
        }
        let is_source = |index: &usize| {
            let text = arguments[*index].to_string_lossy();
            let ending = text.rsplit(['/', '\\']).next().unwrap_or_default();
            let ending = ending.rsplit_once('.').map_or("", |(_, ending)| ending);
            let linked = ["def", "exp", "lib", "obj", "res"];
            is_unit(&text) || every && !linked.iter().any(|name| ending.eq_ignore_ascii_case(name))
        };
        asked
            .sources
            .extend(unknown.iter().filter(|at| is_source(at)));
        asked.sources.sort_unstable();
        asked.compiles &= !asked.sources.is_empty();
        asked.header = header.filter(|_| keeps_header);
        asked
    }

    /// Whether Clang takes the objects away once they are linked: it keeps
    /// them only where it is told a place for them. Two of one name would be
    /// one there.
    pub(crate) fn loses_its_objects(&self, arguments: &[OsString]) -> bool {
        let sources = self.sources.iter().map(|index| &arguments[*index]);
        let names = sources.map(|source| self.object(&source.to_string_lossy()));
        let names = names.collect::<std::collections::BTreeSet<_>>();
        self.compiles
            && self.objects.is_none()
            && names.len() == self.sources.len()
            && !arguments
                .iter()
                .any(|argument| argument == "/c" || argument == "-c")
    }

    /// The object of a source, from the directory the compiler runs in.
    pub(crate) fn object(&self, source: &str) -> PathBuf {
        // `/Tcfile.c`, where the option is one word with the file.
        let options = ["/Tc", "/Tp", "-Tc", "-Tp"];
        let source = options
            .iter()
            .find_map(|option| source.strip_prefix(option))
            .unwrap_or(source);
        let name = source.rsplit(['/', '\\']).next().unwrap_or_default();
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let name = format!("{stem}.obj");
        match self.objects.as_deref().unwrap_or_default() {
            "" => PathBuf::from(name),
            place if place.ends_with(['/', '\\']) => Path::new(place).join(name),
            place if Path::new(place).extension().is_none() => {
                PathBuf::from(format!("{place}.obj"))
            }
            place => PathBuf::from(place),
        }
    }
}

/// A file's text, which is of 16 bits for a character where it says so.
pub(crate) fn decoded(bytes: &[u8]) -> String {
    let Some(wide) = bytes.strip_prefix(b"\xff\xfe") else {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        return String::from_utf8_lossy(bytes).into_owned();
    };
    letters(wide)
}

/// Text of 16 bits for a character, without a mark that says so.
pub(crate) fn letters(bytes: &[u8]) -> String {
    let letters = bytes.as_chunks::<2>().0.iter();
    let letters = letters.map(|letter| u16::from_le_bytes(*letter));
    String::from_utf16_lossy(&letters.collect::<Vec<_>>())
}

/// The words of a command, or of a file of them, as programs of Windows read
/// them: a `\` counts for itself but in front of a quote.
pub(crate) fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut quoted = false;
    let mut slashes = 0;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\' {
            slashes += 1;
            continue;
        }
        let before = if character == '"' {
            slashes / 2
        } else {
            slashes
        };
        if slashes > 0 {
            word.get_or_insert_default().push_str(&"\\".repeat(before));
        }
        let escaped = character == '"' && slashes % 2 == 1;
        slashes = 0;
        if character == '"' && !escaped {
            let word = word.get_or_insert_default();
            if quoted && characters.next_if_eq(&'"').is_some() {
                word.push('"');
            } else {
                quoted = !quoted;
            }
        } else if character.is_whitespace() && !quoted {
            words.extend(word.take());
        } else {
            word.get_or_insert_default().push(character);
        }
    }
    if slashes > 0 {
        word.get_or_insert_default().push_str(&"\\".repeat(slashes));
    }
    words.extend(word);
    words
}

/// The arguments of a process by its command line. The first is a program's
/// name, in which nothing is escaped.
pub(crate) fn command_line(text: &str) -> Vec<String> {
    let text = text.trim_start();
    let (program, rest) = match text.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => text.split_once([' ', '\t']).unwrap_or((text, "")),
    };
    let mut arguments = vec![program.replace('\\', "/")];
    arguments.extend(words(rest));
    arguments
}

/// Words as they are read from a file of them.
pub(crate) fn response(arguments: &[OsString]) -> Vec<u8> {
    let mut text = String::from("\u{feff}");
    for argument in arguments {
        text.push('"');
        let mut slashes = 0;
        for character in argument.to_string_lossy().chars() {
            if character == '"' {
                text.push_str(&"\\".repeat(slashes + 1));
            }
            slashes = if character == '\\' { slashes + 1 } else { 0 };
            text.push(character);
        }
        text.push_str(&"\\".repeat(slashes));
        text.push_str("\"\n");
    }
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The errors in `said` as GCC writes them: `file:line:column: error: …` for
/// `file(line,column): error C2065: …`.
pub(crate) fn as_gcc(said: &str) -> String {
    let mut text = String::with_capacity(said.len());
    for line in said.lines() {
        text.push_str(&one_as_gcc(line.trim()).unwrap_or_else(|| line.to_owned()));
        text.push('\n');
    }
    text
}

fn one_as_gcc(line: &str) -> Option<String> {
    let (at, (file, row, column)) = line
        .match_indices("): ")
        .find_map(|(at, _)| Some((at, place(&line[..at])?)))?;
    let said = &line[at + 3..];
    let kind = ["fatal error", "error", "warning", "note"]
        .into_iter()
        .find(|kind| said.starts_with(kind))?;
    let rest = said[kind.len()..].trim_start_matches([':', ' ']);
    // Where a template is used says nothing of what is wrong in it.
    let used = if rest.starts_with("see ") || rest.starts_with("the template instantiation context")
    {
        " requested here"
    } else {
        ""
    };
    Some(format!("{file}:{row}:{column}: {kind}: {rest}{used}"))
}

/// `file(12,3` or `file(12`.
fn place(text: &str) -> Option<(&str, usize, usize)> {
    let (file, place) = text.rsplit_once('(')?;
    let (row, column) = place.split_once(',').unwrap_or((place, "1"));
    Some((file, row.parse().ok()?, column.parse().ok()?))
}

/// The headers `/showIncludes` told of. How it says so is in the language of
/// whoever installed the compiler.
pub(crate) fn included(said: &str) -> impl Iterator<Item = &str> {
    said.lines().filter_map(|line| {
        let drive = line.as_bytes().windows(3).position(|bytes| {
            bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\')
        })?;
        line.get(drive..)
    })
}

/// The numbers Microsoft's compiler left in what an object tells the linker,
/// each `/FAILIFMISMATCH:scv12=1`, and where those words are.
pub(crate) fn marks(directives: &[u8]) -> Vec<(u32, std::ops::Range<usize>)> {
    const WORD: &[u8] = b"/failifmismatch:";
    let mut marks = Vec::new();
    for start in memchr::memchr_iter(b'/', directives) {
        let Some((word, rest)) = directives[start..].split_at_checked(WORD.len()) else {
            break;
        };
        if !word.eq_ignore_ascii_case(WORD) {
            continue;
        }
        let quote = usize::from(rest.first() == Some(&b'"'));
        let Some(number) = rest[quote..].strip_prefix(b"scv") else {
            continue;
        };
        let digits = number.iter().take_while(|byte| byte.is_ascii_digit());
        let digits = digits.count();
        let value = std::str::from_utf8(&number[..digits]).ok();
        let Some(value) = value.and_then(|value| value.parse().ok()) else {
            continue;
        };
        let after = &number[digits..];
        let length = after.iter().position(|byte| matches!(byte, b' ' | 0));
        let end = directives.len() - after.len() + length.unwrap_or(after.len());
        marks.push((value, start..end));
    }
    marks
}

/// What an object says that has no names for its mutants.
pub(crate) const BY_REGION: u32 = u32::MAX;

/// The mutants' place that a symbol is there for: `scv12`, or Microsoft's
/// `?number@?$site@$0M@@__scv@@2HA`.
pub(crate) fn site(symbol: &[u8]) -> Option<u32> {
    if let Some(digits) = symbol.strip_prefix(b"scv") {
        return std::str::from_utf8(digits).ok()?.parse().ok();
    }
    let number = symbol.strip_prefix(b"?number@?$site@$0")?;
    let number = &number[..memchr::memmem::find(number, b"@__scv@@")?];
    match number {
        // One to ten are a digit each.
        [digit @ b'0'..=b'9'] => Some(u32::from(digit - b'0') + 1),
        // The others are in base 16 with letters for digits, and end in `@`.
        [letters @ .., b'@'] => letters.iter().try_fold(0_u32, |value, letter| {
            let digit = letter.checked_sub(b'A').filter(|digit| *digit < 16)?;
            value.checked_mul(16)?.checked_add(digit.into())
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(text: &str) -> Vec<OsString> {
        words(text).into_iter().map(OsString::from).collect()
    }

    #[test]
    fn a_compiler_is_known_by_its_name() {
        let of = |path: &str| Cl::of(Path::new(path));
        assert_eq!(of(r"C:\VC\bin\CL.exe"), Some(Cl::Microsoft));
        assert_eq!(of("C:/LLVM/bin/clang-cl.exe"), Some(Cl::Clang));
        assert_eq!(of("clang-cl-18"), Some(Cl::Clang));
        assert_eq!(of("clang"), None);
        assert_eq!(of("/usr/bin/cc"), None);
        for cl in [Cl::Microsoft, Cl::Clang] {
            assert!(cl.quiet().contains(&"/w") && !cl.precise().is_empty());
        }
    }

    #[test]
    fn options_are_those_of_msbuild_and_ninja() {
        let line = r#"/c /Zi /nologo /D "CMAKE_INTDIR=\"Debug\"" /D part_EXPORTS /I"C:\a b" /Fo"part.dir\Debug\\" /Fd"part.dir\Debug\vc145.pdb" /TC /FC D:\w\lib.c D:\w\odd.inc D:\w\x.lib"#;
        let arguments = given(line);
        let asked = Asked::of(&arguments);
        assert!(asked.compiles);
        let sources = asked
            .sources
            .iter()
            .map(|at| arguments[*at].to_str().unwrap());
        assert_eq!(
            sources.collect::<Vec<_>>(),
            [r"D:\w\lib.c", r"D:\w\odd.inc"]
        );
        assert_eq!(asked.objects.as_deref(), Some(r"part.dir\Debug\"));
        let object = asked
            .object(r"D:\w\lib.c")
            .to_string_lossy()
            .replace('/', "\\");
        assert!(object.ends_with("lib.obj") && object.starts_with(r"part.dir\Debug\"));

        let arguments = given(r"-c /FoCMakeFiles\w.dir\main.cpp.obj -- D:\w\main.cpp");
        let asked = Asked::of(&arguments);
        assert_eq!(asked.sources, [3]);
        let named = asked.object(r"D:\w\main.cpp");
        assert_eq!(named, Path::new(r"CMakeFiles\w.dir\main.cpp.obj"));
        assert_eq!(
            Asked::of(&given("a.cpp")).object("a.cpp"),
            Path::new("a.obj")
        );
        assert_eq!(
            Asked::of(&given("/Fo: out a.cpp")).object("a.cpp"),
            Path::new("out.obj")
        );
        for apart in ["/Tc odd", "/Tcodd", "/Tpodd"] {
            assert_eq!(Asked::of(&given(apart)).sources.len(), 1);
        }
        assert_eq!(
            Asked::of(&given("/Tcodd.x")).object("/Tcodd.x"),
            Path::new("odd.obj")
        );
        let kept = Asked::of(&given(r#"/Yc"a.h" /Fp"a.pch" /TP a.cxx"#));
        assert_eq!(kept.header.as_deref(), Some("a.pch"));
        assert_eq!(
            Asked::of(&given(r#"/Yu"a.h" /Fp"a.pch" a.cxx"#)).header,
            None
        );
        for other in ["/E a.c", "/scanDependencies- a.c", "a.obj /link b.c", "/?"] {
            assert!(!Asked::of(&given(other)).compiles, "{other}");
        }
        for (line, loses) in [
            ("a.c b.c", true),
            ("a.c x/a.c", false),
            ("a.c /Foa.obj", false),
            ("a.c /c", false),
            ("a.c -c", false),
            ("a.obj", false),
            ("", false),
        ] {
            let arguments = given(line);
            let asked = Asked::of(&arguments);
            assert_eq!(asked.loses_its_objects(&arguments), loses, "{line}");
        }
    }

    #[test]
    fn what_gets_in_the_way_is_left_out() {
        for left in [
            "/W4",
            "-Wall",
            "/WX",
            "-WX",
            "/we4996",
            "/GL",
            "/sdl",
            "/Yupch.h",
            "/analyze",
            "-Werror=x",
        ] {
            assert!(is_left_out(OsStr::new(left)), "{left}");
        }
        for kept in ["-Wno-odd", "/wd4996", "/GR", "/EHsc", "a.cpp", "/wea"] {
            assert!(!is_left_out(OsStr::new(kept)), "{kept}");
        }
    }

    #[test]
    fn words_are_read_as_windows_reads_them() {
        assert_eq!(
            words(r#"a "b c" d\e "f\\" \"g "h""i" """#),
            ["a", "b c", r"d\e", r"f\", "\"g", "h\"i", ""]
        );
        assert_eq!(words(r"a\\b c\"), [r"a\\b", r"c\"]);
        assert_eq!(
            command_line(r#""C:\a b\t.exe" "x y" z"#),
            ["C:/a b/t.exe", "x y", "z"]
        );
        assert_eq!(command_line(r"build\t.exe -v"), ["build/t.exe", "-v"]);
        assert_eq!(command_line("t"), ["t"]);
        let odd = [r"a\", "b c", r#"q"r\"s"#, ""].map(OsString::from);
        assert_eq!(given(&decoded(&response(&odd))), odd);
        assert_eq!(decoded(&response(&[])), "");
        assert_eq!(decoded(b"\xef\xbb\xbfa"), "a");
        assert_eq!(decoded(b"a"), "a");
    }

    #[test]
    fn errors_are_put_as_gcc_puts_them() {
        let said = "bad.cpp\r\nC:\\a (1)\\bad.cpp(1,16): error C2065: 'nope': undeclared\r\n  C:\\b.h(7): note: see reference to it\r\nx.c(2,3): fatal error C1003: too many\r\ny.c(4,5): error: use of it\r\nz(1): other\r\n";
        assert_eq!(
            as_gcc(said),
            "bad.cpp\nC:\\a (1)\\bad.cpp:1:16: error: C2065: 'nope': undeclared\nC:\\b.h:7:1: note: see reference to it requested here\nx.c:2:3: fatal error: C1003: too many\ny.c:4:5: error: use of it\nz(1): other\n"
        );
        for said in ["a): error", "a(x): error", "a(1,x): error"] {
            assert_eq!(as_gcc(said), format!("{said}\n"));
        }
        assert_eq!(as_gcc(""), "");
        assert_eq!(
            as_gcc("a.h(7): note: the template instantiation context is"),
            "a.h:7:1: note: the template instantiation context is requested here\n"
        );
        let told =
            "a.c\nNote: including file:  D:\\w\\a.h\nRemarque : inclusion du fichier : C:/x.h\n";
        assert_eq!(included(told).collect::<Vec<_>>(), ["D:\\w\\a.h", "C:/x.h"]);
    }

    #[test]
    fn a_symbol_may_be_there_for_a_mutant() {
        for (symbol, expected) in [
            ("scv12", Some(12)),
            ("scvx", None),
            ("?number@?$site@$0A@@__scv@@2HA", Some(0)),
            ("?number@?$site@$00@__scv@@2HA", Some(1)),
            ("?number@?$site@$09@__scv@@2HA", Some(10)),
            ("?number@?$site@$0L@@__scv@@2HA", Some(11)),
            ("?number@?$site@$0BAA@@__scv@@2HA", Some(256)),
            ("?number@?$site@$0BZ@@__scv@@2HA", None),
            ("?number@?$site@H@other@@2HA", None),
            ("?number@?$site@$0", None),
            ("?number@?$site@$0@__scv@@2HA", None),
            ("?number@?$site@$0PPPPPPPPP@@__scv@@2HA", None),
            ("main", None),
        ] {
            assert_eq!(site(symbol.as_bytes()), expected, "{symbol}");
        }
        assert_eq!(site(b"scv\xff"), None);
    }

    #[test]
    fn marks_are_read_from_what_the_linker_is_told() {
        let text = b"   /DEFAULTLIB:\"MSVCRTD\" /FAILIFMISMATCH:\"_MSC_VER=1900\" /FAILIFMISMATCH:\"scv12=1\" /FAILIFMISMATCH:scv7=1\0/FAIL /failifmismatch:scvx /x";
        let marks = marks(text);
        let numbers = marks.iter().map(|(number, _)| *number).collect::<Vec<_>>();
        assert_eq!(numbers, [12, 7]);
        assert_eq!(&text[marks[0].1.clone()], b"/FAILIFMISMATCH:\"scv12=1\"");
        assert_eq!(&text[marks[1].1.clone()], b"/FAILIFMISMATCH:scv7=1");
        assert!(super::marks(b"").is_empty());
    }
}
