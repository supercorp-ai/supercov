//! The mutants of C and C++: Mull's of the arithmetic, the comparisons and the
//! steps, and what it has beside them where the source says enough to make it
//! well: "and" for "or", `+=` for `-=`, a `!` left out, a call left out.
//!
//! Each is a switch in the copy the tests run in (`crate::cpp_instrumenter`,
//! `runtime/cpp/scv_mut.h`), so one build has them all. Where the compiler
//! makes nothing of a switch, there is no mutant: an operator of a class, a
//! template nobody uses, what an `#if` leaves out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::coverage_analysis::PointKind;
use crate::cpp_compiler::Compiled;
use crate::cpp_instrumenter::CppFile;
use crate::cpp_lex::Lines;
use crate::cpp_project::{Dropped, PreparedCppProject, State};
use crate::cpp_writer::Piece;
use crate::fault_fs as fs;
use crate::mutant_list::{CandidateMutant, ListedMutants, MutantOperator, MutantsFile};

/// The language name a list gives C and C++ files.
pub const CPP: &str = "cpp";

/// Which mutants a run lists: a stored list of another is not this one's.
pub const MUTANT_SET: &str = "supercov-cpp-1";

/// A mutant with a switch in a file's copy. Its number counts from the file's
/// own start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CppMutant {
    pub(crate) number: u32,
    /// The number its place leaves in the object file.
    pub(crate) site: u32,
    /// The region of its file it is in.
    pub(crate) region: usize,
    pub(crate) mutator: &'static str,
    pub(crate) replacement: &'static str,
    /// The operator, or all of what is mutated where that has none.
    pub(crate) at: (usize, usize),
    pub(crate) whole: (usize, usize),
}

/// What is written where a mutant is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// An operator between two numbers, and what C calls the other one.
    Arithmetic(&'static str, &'static str, &'static str),
    /// A comparison and what is in place of it.
    Comparison(&'static str, &'static [&'static str]),
    /// What changes its left side: `+=`.
    Assignment(&'static str, &'static str),
    /// `++` or `--` in front, or behind, and the other one.
    Step(&'static str, &'static str, bool),
    Minus,
    Not,
    Call,
}

/// What goes around an expression and in place of its operator.
pub(crate) struct Switch {
    pub(crate) before: Vec<Piece>,
    pub(crate) operator: Option<Vec<Piece>>,
    pub(crate) after: Vec<Piece>,
}

/// An expression with mutants: each by its mutator and what it becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mutable {
    pub(crate) operator: (usize, usize),
    pub(crate) shape: Shape,
    pub(crate) mutants: Vec<(&'static str, &'static str)>,
}

/// Macros of the C library that read as calls.
const MACROS: [&[u8]; 7] = [
    b"assert",
    b"static_assert",
    b"va_arg",
    b"va_copy",
    b"va_end",
    b"va_start",
    b"offsetof",
];

/// Whether a name that is no macro of the project's is a macro all the same.
pub(crate) fn is_a_macro(name: &[u8]) -> bool {
    let shouted = name.iter().all(|byte| !byte.is_ascii_lowercase());
    MACROS.contains(&name) || name.starts_with(b"__builtin_") || shouted
}

impl Mutable {
    /// Leaving out the call that is all of a statement.
    pub(crate) fn call(at: (usize, usize)) -> Self {
        Self {
            operator: at,
            shape: Shape::Call,
            mutants: vec![("CallExpression", "removed")],
        }
    }

    /// The mutants of an operator, by the kind of expression it is of.
    pub(crate) fn of(kind: &str, operator: &str, first: bool) -> Option<Self> {
        use Shape::{Arithmetic, Assignment, Comparison, Minus, Not, Step};
        let shape = match (kind, operator) {
            ("binary_expression", "+") => Arithmetic("add", "+", "-"),
            ("binary_expression", "-") => Arithmetic("sub", "-", "+"),
            ("binary_expression", "*") => Arithmetic("mul", "*", "/"),
            ("binary_expression", "/") => Arithmetic("div", "/", "*"),
            ("binary_expression", "%") => Arithmetic("rem", "%", "/"),
            ("binary_expression", "==") => Comparison("eq", &["!="]),
            ("binary_expression", "!=") => Comparison("ne", &["=="]),
            ("binary_expression", "<") => Comparison("lt", &["<=", ">="]),
            ("binary_expression", "<=") => Comparison("le", &["<", ">"]),
            ("binary_expression", ">") => Comparison("gt", &[">=", "<="]),
            ("binary_expression", ">=") => Comparison("ge", &[">", "<"]),
            ("assignment_expression", "+=") => Assignment("added", "-="),
            ("assignment_expression", "-=") => Assignment("subbed", "+="),
            ("assignment_expression", "*=") => Assignment("mulled", "/="),
            ("assignment_expression", "/=") => Assignment("dived", "*="),
            ("update_expression", "++") => Step(if first { "up" } else { "upped" }, "--", first),
            ("update_expression", "--") => Step(if first { "down" } else { "downed" }, "++", first),
            ("unary_expression", "-") => Minus,
            ("unary_expression", "!") => Not,
            _ => return None,
        };
        let mutants = match shape {
            Arithmetic(_, _, other) => vec![("ArithmeticOperator", other)],
            Comparison(_, others) => others
                .iter()
                .map(|other| ("EqualityOperator", *other))
                .collect(),
            Assignment(_, other) => vec![("AssignmentOperator", other)],
            Step(_, other, _) => vec![("UpdateOperator", other)],
            _ => vec![("UnaryOperator", "removed")],
        };
        Some(Self {
            operator: (0, 0),
            shape,
            mutants,
        })
    }
}

fn text(text: &'static str) -> Piece {
    Piece::Text(text.into())
}

impl Shape {
    /// In C++: a call of a template, which knows what it is given.
    pub(crate) fn in_cpp(self, number: &dyn Fn(u32) -> Piece) -> Switch {
        let named = |name: &'static str| {
            vec![
                text("::__scv::"),
                text(name),
                text("<"),
                number(0),
                text(">("),
            ]
        };
        let after = vec![text(")")];
        match self {
            Self::Arithmetic(name, ..) | Self::Comparison(name, _) | Self::Assignment(name, _) => {
                Switch {
                    before: named(name),
                    operator: Some(vec![text(",")]),
                    after,
                }
            }
            Self::Step(name, ..) => Switch {
                before: named(name),
                operator: Some(Vec::new()),
                after,
            },
            Self::Minus => Switch {
                before: named("neg"),
                operator: Some(Vec::new()),
                after,
            },
            Self::Not => Switch {
                before: named("flip"),
                operator: None,
                after,
            },
            Self::Call => Switch {
                before: vec![
                    text("(::__scv::on<"),
                    number(0),
                    text(">()?(void)0:(void)("),
                ],
                operator: None,
                after: vec![text("))")],
            },
        }
    }

    /// In C: the operands as the author wrote them, `plain`, with the other
    /// operator, and then the author's own expression.
    pub(crate) fn in_c(self, number: &dyn Fn(u32) -> Piece, plain: &[String]) -> Switch {
        let one = |index: usize| Piece::Text(format!("({})", plain[index]).into());
        let before = match self {
            Self::Arithmetic(_, operator, other) => vec![
                text("(__SCV_MB("),
                number(0),
                text(","),
                one(0),
                text(","),
                one(1),
                text(")?__SCV_O("),
                text(operator),
                text(","),
                text(other),
                text(","),
                one(0),
                text(","),
                one(1),
                text("):("),
            ],
            Self::Comparison(_, others) => {
                let mut pieces = vec![text("(__SCV_M("), number(0), text(")?")];
                pieces.extend((0..).zip(others).flat_map(|(offset, other)| {
                    let next = [text("__SCV_K("), number(offset), text(")?")];
                    let next = next.into_iter().filter(move |_| offset > 0);
                    next.chain([one(0), text(other), one(1), text(":")])
                }));
                pieces.push(text("("));
                pieces
            }
            Self::Assignment(_, other) => vec![
                text("(__SCV_MB("),
                number(0),
                text(","),
                one(0),
                text(","),
                one(1),
                text(")?"),
                one(0),
                text(other),
                one(1),
                text(":("),
            ],
            Self::Step(_, other, first) => {
                let mut pieces = vec![text("(__SCV_MA("), number(0), text(","), one(0), text(")?")];
                if first {
                    pieces.extend([text(other), one(0)]);
                } else {
                    pieces.extend([one(0), text(other)]);
                }
                pieces.push(text(":("));
                pieces
            }
            Self::Minus => vec![
                text("(__SCV_M("),
                number(0),
                text(")?+"),
                one(0),
                text(":("),
            ],
            Self::Not => vec![text("(__SCV_M("), number(0), text(")!=(")],
            Self::Call => vec![text("(__SCV_M("), number(0), text(")?(void)0:(void)(")],
        };
        Switch {
            before,
            operator: None,
            after: vec![text("))")],
        }
    }
}

/// The mutants of a file as a run lists them, each at the innermost statement
/// and function around it.
pub(crate) fn candidates(file: &CppFile, source: &[u8]) -> Vec<CandidateMutant> {
    let lines = Lines::of(source);
    let position = |at: usize| {
        let (line, column) = lines.position(at);
        (line as u32, column as u32)
    };
    let around = |at: (usize, usize), kind: PointKind| {
        let places = file.places.iter().zip(&file.points);
        let holding = places
            .filter(|(place, point)| point.meta.kind == kind && place.0 <= at.0 && at.1 <= place.1);
        let innermost = holding.min_by_key(|(place, _)| place.1 - place.0);
        innermost.map(|(_, point)| point.meta.id.clone())
    };
    let text =
        |(start, end): (usize, usize)| String::from_utf8_lossy(&source[start..end]).into_owned();
    let mutants = file.mutants.iter().map(|mutant| CandidateMutant {
        id: String::new(),
        mutator: mutant.mutator.to_owned(),
        replacement: mutant.replacement.to_owned(),
        start: position(mutant.at.0),
        end: position(mutant.at.1),
        original: text(mutant.whole),
        operator: (mutant.replacement != "removed").then(|| MutantOperator {
            text: text(mutant.at),
            at: mutant.at.0 - mutant.whole.0,
        }),
        value_used: false,
        effects: false,
        statement: around(mutant.whole, PointKind::Statement),
        function: around(mutant.whole, PointKind::Function),
        statement_inside: false,
        decision: None,
        branch: None,
        chain: None,
        compare: None,
        probe: None,
        arrow: None,
        equivalent: None,
        untestable: None,
        reads: None,
        used_in: None,
        is_static: false,
        unplaceable: None,
        log_only: false,
    });
    mutants.collect()
}

/// A mutant's name in its file, `line:column-line:column:Mutator:what`.
pub(crate) fn name(mutant: &CandidateMutant) -> String {
    format!(
        "{}:{}-{}:{}:{}:{}",
        mutant.start.0,
        mutant.start.1,
        mutant.end.0,
        mutant.end.1,
        mutant.mutator,
        mutant.replacement
    )
}

/// The mutants a build has.
#[derive(Debug, Default)]
pub(crate) struct BuiltMutants {
    /// By file, as a run lists them.
    pub(crate) mutants: BTreeMap<String, Vec<CandidateMutant>>,
    /// The number in the copy of each, by its file and its name in it.
    pub(crate) numbers: BTreeMap<String, BTreeMap<String, u32>>,
}

/// The mutants that a build of `project` has: those whose switch a compiler
/// made something of.
pub(crate) fn of_the_build(
    state: &State,
    project: &PreparedCppProject,
    compiled: &[Compiled],
    dropped: &Dropped,
) -> Result<BuiltMutants, String> {
    let marks_of = |by_region: bool| {
        let mut marks = BTreeMap::<&str, BTreeSet<u32>>::new();
        let objects = compiled.iter();
        let objects = objects.filter(|object| object.by_region == by_region);
        for (file, (digest, numbers)) in objects.flat_map(|object| &object.files) {
            if project.digests.get(file) == Some(digest) {
                marks.entry(file).or_default().extend(numbers);
            }
        }
        marks
    };
    let (marks, regions) = (marks_of(false), marks_of(true));
    let none = BTreeSet::new();
    let of_a_file = |(path, first, file): &(String, u32, CppFile)| {
        let marks = marks.get(path.as_str()).unwrap_or(&none);
        let regions = regions.get(path.as_str());
        let is_there = |mutant: &CppMutant| {
            marks.contains(&mutant.site)
                || regions.is_some_and(|marks| file.is_compiled(mutant.region, marks))
        };
        let refused = dropped.get(path);
        let refused = refused.filter(|(digest, _)| project.digests.get(path) == Some(digest));
        let refused = refused.map_or(&none, |(_, numbers)| numbers);
        // fault-site: cpp-mutants.of-the-build
        let source = fs::read(state.original(path)).map_err(|error| format!("{path}: {error}"))?;
        let listed = candidates(file, &source).into_iter().zip(&file.mutants);
        let built =
            listed.filter(|(_, mutant)| is_there(mutant) && !refused.contains(&mutant.site));
        let built = built.map(|(listed, mutant)| (listed, first + mutant.number));
        Ok::<_, String>((path.clone(), built.collect::<Vec<_>>()))
    };
    let mut built = BuiltMutants::default();
    let files = crate::threads::parallel_map(&project.planned, of_a_file);
    let files = files.into_iter().collect::<Result<Vec<_>, _>>()?;
    let files = files.into_iter();
    let files = files.filter(|(_, mutants)| !mutants.is_empty());
    files.for_each(|(path, mutants)| {
        let numbers = mutants
            .iter()
            .map(|(mutant, number)| (name(mutant), *number));
        built.numbers.insert(path.clone(), numbers.collect());
        let mutants = mutants.into_iter().map(|(mutant, _)| mutant);
        built.mutants.insert(path, mutants.collect());
    });
    Ok(built)
}

/// The mutants of the files in `recorded`, each with the points a run has of
/// it, listed from their sources after the run. Which of them a compiler makes
/// something of only a build with their switches says.
pub(crate) fn list_mutants(
    root: &Path,
    recorded: &BTreeMap<String, BTreeSet<String>>,
) -> ListedMutants {
    let known = crate::cpp_project::discover_cpp_files(root, false).unwrap_or_default();
    let names = known.sources.iter().chain(recorded.keys());
    // A macro of one file may be used in another.
    let names = names.filter(|file| root.join(file).is_file()).cloned();
    let names = names
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let planned = crate::cpp_project::read_and_plan(root, &names, true, None).unwrap_or_default();
    let mut planned = names.into_iter().zip(planned).collect::<BTreeMap<_, _>>();
    let mut mutants = BTreeMap::new();
    let mut changed = Vec::new();
    for (file, points) in recorded {
        let same = planned.remove(file).filter(|(_, plan)| {
            let ids = plan.points.iter().map(|point| point.meta.id.as_str());
            let ids = ids.collect::<BTreeSet<_>>();
            points.iter().all(|point| ids.contains(point.as_str()))
        });
        match same {
            Some((source, plan)) => {
                let listed = candidates(&plan, &source);
                if !listed.is_empty() {
                    mutants.insert(file.clone(), listed);
                }
            }
            None => changed.push(file.clone()),
        }
    }
    ListedMutants {
        mutants: MutantsFile::listed(CPP, MUTANT_SET, mutants),
        changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_macro_is_known_by_its_name() {
        for name in ["assert", "va_end", "__builtin_trap", "CHECK_2"] {
            assert!(is_a_macro(name.as_bytes()), "{name}");
        }
        assert!(!is_a_macro(b"asserts"));
    }

    /// Every way an expression is written with its other operators.
    #[test]
    fn every_operator_has_its_switch() {
        let number = |number: u32| Piece::Text(format!("#{number}").into());
        let said = |pieces: Vec<Piece>| {
            let words = pieces.into_iter().map(|piece| match piece {
                Piece::Text(text) => text.into_owned(),
                other => format!("{other:?}"),
            });
            words.collect::<String>()
        };
        let plain = ["a".to_owned(), "b".to_owned()];
        for (kind, operator, first, cpp, c) in [
            (
                "binary_expression",
                "+",
                false,
                "::__scv::add<#0>(",
                "(__SCV_MB(#0,(a),(b))?__SCV_O(+,-,(a),(b)):(",
            ),
            (
                "binary_expression",
                "-",
                false,
                "::__scv::sub<#0>(",
                "(__SCV_MB(#0,(a),(b))?__SCV_O(-,+,(a),(b)):(",
            ),
            (
                "binary_expression",
                "*",
                false,
                "::__scv::mul<#0>(",
                "(__SCV_MB(#0,(a),(b))?__SCV_O(*,/,(a),(b)):(",
            ),
            (
                "binary_expression",
                "/",
                false,
                "::__scv::div<#0>(",
                "(__SCV_MB(#0,(a),(b))?__SCV_O(/,*,(a),(b)):(",
            ),
            (
                "binary_expression",
                "%",
                false,
                "::__scv::rem<#0>(",
                "(__SCV_MB(#0,(a),(b))?__SCV_O(%,/,(a),(b)):(",
            ),
            (
                "binary_expression",
                "==",
                false,
                "::__scv::eq<#0>(",
                "(__SCV_M(#0)?(a)!=(b):(",
            ),
            (
                "binary_expression",
                "<",
                false,
                "::__scv::lt<#0>(",
                "(__SCV_M(#0)?(a)<=(b):__SCV_K(#1)?(a)>=(b):(",
            ),
            (
                "assignment_expression",
                "+=",
                false,
                "::__scv::added<#0>(",
                "(__SCV_MB(#0,(a),(b))?(a)-=(b):(",
            ),
            (
                "assignment_expression",
                "-=",
                false,
                "::__scv::subbed<#0>(",
                "(__SCV_MB(#0,(a),(b))?(a)+=(b):(",
            ),
            (
                "assignment_expression",
                "*=",
                false,
                "::__scv::mulled<#0>(",
                "(__SCV_MB(#0,(a),(b))?(a)/=(b):(",
            ),
            (
                "assignment_expression",
                "/=",
                false,
                "::__scv::dived<#0>(",
                "(__SCV_MB(#0,(a),(b))?(a)*=(b):(",
            ),
            (
                "unary_expression",
                "-",
                false,
                "::__scv::neg<#0>(",
                "(__SCV_M(#0)?+(a):(",
            ),
            (
                "unary_expression",
                "!",
                false,
                "::__scv::flip<#0>(",
                "(__SCV_M(#0)!=(",
            ),
            (
                "update_expression",
                "++",
                true,
                "::__scv::up<#0>(",
                "(__SCV_MA(#0,(a))?--(a):(",
            ),
            (
                "update_expression",
                "++",
                false,
                "::__scv::upped<#0>(",
                "(__SCV_MA(#0,(a))?(a)--:(",
            ),
            (
                "update_expression",
                "--",
                true,
                "::__scv::down<#0>(",
                "(__SCV_MA(#0,(a))?++(a):(",
            ),
            (
                "update_expression",
                "--",
                false,
                "::__scv::downed<#0>(",
                "(__SCV_MA(#0,(a))?(a)++:(",
            ),
        ] {
            let shape = Mutable::of(kind, operator, first).unwrap().shape;
            let (in_cpp, in_c) = (shape.in_cpp(&number), shape.in_c(&number, &plain));
            let written = (said(in_cpp.before), said(in_c.before));
            assert_eq!(written, (cpp.to_owned(), c.to_owned()));
        }
        assert_eq!(Mutable::of("binary_expression", "<<", false), None);
    }

    /// A file that cannot be read any more, or is not what the run measured,
    /// has no mutants to list.
    #[test]
    fn mutants_are_of_the_files_a_run_measured() {
        let name = format!("supercov-cpp-listed-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.c"), "int a(int b) { return b + 1; }\n").unwrap();
        std::fs::write(root.join("b.c"), "int b(void);\n").unwrap();
        let recorded = |file: &str, point: Option<&str>| {
            let points = point.map(str::to_owned).into_iter().collect();
            list_mutants(&root, &BTreeMap::from([(file.to_owned(), points)]))
        };
        assert_eq!(recorded("a.c", None).mutants.files.len(), 1);
        assert!(recorded("b.c", None).mutants.files.is_empty());
        assert_eq!(recorded("a.c", Some("other")).changed, ["a.c"]);
        assert_eq!(recorded("c.c", None).changed, ["c.c"]);
        assert!(list_mutants(&root, &BTreeMap::new()).changed.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A mutant is one where its place was compiled and not refused, whether
    /// the object says so by the mutant or by the part of the file.
    #[test]
    fn a_build_has_the_mutants_it_compiled() {
        let root = std::env::temp_dir().join(format!("supercov-cpp-built-{}", std::process::id()));
        let state = State(root.clone());
        let source = "int a(int b) {\n#ifdef X\n    b = b - 1;\n#endif\n    return b + 2;\n}\n";
        std::fs::create_dir_all(root.join("original")).unwrap();
        std::fs::write(state.original("a.c"), source).unwrap();
        let built = |marks: &[u32], by_region: bool, refused: &[u32]| {
            let macros = crate::cpp_macros::Macros::default();
            let source = source.as_bytes();
            let file = crate::cpp_instrumenter::instrument("a.c", source, false, &macros, true);
            let project = PreparedCppProject {
                files: crate::cpp_project::CppFiles::default(),
                planned: vec![("a.c".into(), 10, file)],
                digests: [("a.c".into(), "now".into())].into(),
                rewritten: Vec::new(),
            };
            let compiled = Compiled {
                files: [("a.c".into(), ("now".into(), marks.to_vec()))].into(),
                by_region,
                ..Compiled::default()
            };
            let refused = ("now".to_owned(), refused.iter().copied().collect());
            let dropped = Dropped::from([("a.c".to_owned(), refused)]);
            let built = of_the_build(&state, &project, &[compiled], &dropped).unwrap();
            let mutants = built.mutants.values().flatten();
            mutants.map(|mutant| mutant.start.0).collect::<Vec<_>>()
        };
        let macros = crate::cpp_macros::Macros::default();
        let file =
            crate::cpp_instrumenter::instrument("a.c", source.as_bytes(), false, &macros, true);
        let regions = file.regions.iter().map(|region| region.number);
        let regions = regions.collect::<Vec<_>>();
        let sites = file.mutants.iter().map(|mutant| mutant.site);
        let sites = sites.collect::<Vec<_>>();
        assert_eq!(built(&regions, true, &[]), [3, 5]);
        assert_eq!(built(&regions[..1], true, &[]), [5]);
        assert_eq!(built(&sites, false, &[]), [3, 5]);
        assert_eq!(built(&sites, false, &sites[..1]), [5]);
        assert_eq!(built(&[], false, &[]), [0; 0]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
