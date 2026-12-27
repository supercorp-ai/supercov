//! The mutants PIT's `DEFAULTS` group makes of a Java or Kotlin file, in
//! source form, enumerated from the program as written without running PIT.
//!
//! PIT mutates bytecode. Each of its operators is a change to one instruction
//! (a conditional jump, an arithmetic opcode, an `IINC`, a return, a call),
//! and the compiler decides which instructions a line becomes. So the rules
//! here are written in terms of what javac and kotlinc emit for the code as
//! written: a comparison is a jump wherever it is, a boolean variable is a
//! jump only where it is a condition, `i++` on a local `int` is an `IINC`
//! (Increments) and on a field an `IADD` (Math), `return a < b` already
//! returns `false` on one path, and so on. PIT's default filters are applied
//! in the same terms: static initializers, for-loop counters, assertions,
//! logging lines, `switch` on strings and enums, returns that already return
//! the replacement.
//!
//! Where the compiler's choice depends on a type the source does not spell
//! out, the type is inferred from declarations in the file and a project-wide
//! index of method declarations. A guess that names a mutant PIT would not
//! make either fails to compile in the strong copy, and is reported
//! `unviable` there, or is a mutant PIT cannot see (a non-void call removed);
//! `scripts/pit-parity.py` reports both kinds against PIT's own list.
//!
//! # Descriptors
//!
//! An id is `file:startLine:startCol-endLine:endCol:Mutator:descriptor`, with
//! PIT's mutator names less `Mutator`:
//!
//! | Mutator | Descriptor |
//! | --- | --- |
//! | `ConditionalsBoundary` | the new operator: `<=` `<` `>=` `>` |
//! | `NegateConditionals` | `negated` |
//! | `Math` | the new operator: `-` `+` `/` `*` `|` `&` `>>` `<<`, `-=` and the like for a compound assignment, `--` `++` for `x++` on what is not a local `int` |
//! | `Increments` | the new operator: `--` `++` `-=` `+=` |
//! | `InvertNegs` | `removed` |
//! | `VoidMethodCall` | `removed` |
//! | `PrimitiveReturns` | `0` |
//! | `BooleanTrueReturnVals`, `BooleanFalseReturnVals` | `true`, `false` |
//! | `NullReturnVals` | `null` |
//! | `EmptyObjectReturnVals` | the empty value: `""` `0` `emptyList` `emptySet` `emptyMap` `Optional.empty` `Stream.empty` |

use std::collections::{BTreeSet, HashMap};

use tree_sitter::Node;

use crate::jvm_instrumenter::{JvmLanguage, annotated_start};
use crate::kotlin_conditions::{self, Names, NotNull};

/// The mutant set every JVM report names: PIT's version and its group.
pub const MUTANT_SET: &str = "pitest@1.17.1";

/// PIT's mutators in its `DEFAULTS` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mutator {
    ConditionalsBoundary,
    NegateConditionals,
    Math,
    Increments,
    InvertNegs,
    VoidMethodCall,
    EmptyObjectReturnVals,
    BooleanFalseReturnVals,
    BooleanTrueReturnVals,
    NullReturnVals,
    PrimitiveReturns,
}

impl Mutator {
    pub const ALL: [Mutator; 11] = [
        Mutator::ConditionalsBoundary,
        Mutator::NegateConditionals,
        Mutator::Math,
        Mutator::Increments,
        Mutator::InvertNegs,
        Mutator::VoidMethodCall,
        Mutator::EmptyObjectReturnVals,
        Mutator::BooleanFalseReturnVals,
        Mutator::BooleanTrueReturnVals,
        Mutator::NullReturnVals,
        Mutator::PrimitiveReturns,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Mutator::ConditionalsBoundary => "ConditionalsBoundary",
            Mutator::NegateConditionals => "NegateConditionals",
            Mutator::Math => "Math",
            Mutator::Increments => "Increments",
            Mutator::InvertNegs => "InvertNegs",
            Mutator::VoidMethodCall => "VoidMethodCall",
            Mutator::EmptyObjectReturnVals => "EmptyObjectReturnVals",
            Mutator::BooleanFalseReturnVals => "BooleanFalseReturnVals",
            Mutator::BooleanTrueReturnVals => "BooleanTrueReturnVals",
            Mutator::NullReturnVals => "NullReturnVals",
            Mutator::PrimitiveReturns => "PrimitiveReturns",
        }
    }
}

pub type Range = (usize, usize);

/// How a mutant's switch is written into the strong copy: the span it
/// replaces, the parts of it whose own switches are written inside, and the
/// form around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// The source the switch replaces.
    pub span: Range,
    /// The parts of `span` kept, each with the switches inside it.
    pub holes: Vec<Range>,
    pub form: Form,
    /// Of switches on one span, the outer has the lower layer.
    pub layer: u8,
}

/// The shape of a switch (`jvm_schemata` writes each).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    /// A condition negated: holes `[condition]`.
    ///
    /// `bound` for a Java `instanceof` that binds a name (`o instanceof
    /// String s`). The compiler reads the name's scope from the condition as
    /// written, so the switch is on the value it tests, against this class:
    /// holes `[value, the rest]`. `known` for a Kotlin equality that leaves
    /// something not null.
    Negate {
        bound: Option<String>,
        known: Option<NotNull>,
    },
    /// A relational comparison with its boundary moved: holes `[left, right]`.
    Compare(&'static str),
    /// A binary arithmetic or bitwise operator replaced: holes `[left,
    /// right]`; the helper is named for the original operator.
    Arith(&'static str),
    /// `x op= y` written twice: holes `[target, value]`.
    Compound {
        from: &'static str,
        to: &'static str,
        stands: Stands,
    },
    /// `x++` and the like written twice: holes `[target]`.
    Step {
        from: &'static str,
        to: &'static str,
        prefix: bool,
        stands: Stands,
    },
    /// `i += 5` on a local `int`: holes `[target, constant]`.
    StepBy { operator: &'static str },
    /// `-x` with its minus taken away: holes `[operand]`.
    Invert,
    /// A call statement removed: holes `[statement]`. `lambda` where the
    /// call is a lambda's expression body.
    RemoveCall { lambda: bool },
    /// A returned value replaced: holes `[value]`, and the method's declared
    /// return type, where it is written, as the helper's type argument: the
    /// value's own type would add a cast the bytecode mutant does not have.
    /// `cast`: what the value is cast to for a helper to take it, where it
    /// fits a return and not a parameter.
    Return {
        value: ReturnValue,
        witness: Option<String>,
        cast: Option<String>,
    },
}

/// Where an assignment or a step stands, which says what may take its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    AsValue,
    AsStatement,
    /// A Java lambda's body: a value or a statement, as the type the lambda
    /// is given to says.
    AsLambda,
}

impl Stands {
    fn of(node: Node, context: Context) -> Stands {
        if context == Context::Statement {
            Stands::AsStatement
        } else if node
            .parent()
            .is_some_and(|parent| parent.kind() == "lambda_expression")
        {
            Stands::AsLambda
        } else {
            Stands::AsValue
        }
    }
}

/// What a return is replaced with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnValue {
    True,
    False,
    BoxedTrue,
    BoxedFalse,
    Null,
    /// A primitive zero of this type (`int`, `long`, `float`, `double`,
    /// `byte`, `short`, `char`).
    Zero(Prim),
    /// A boxed zero of this type.
    BoxedZero(Prim),
    EmptyString,
    EmptyList,
    EmptySet,
    EmptyMap,
    EmptyOptional,
    EmptyStream,
}

/// One mutant of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JvmMutant {
    pub mutator: Mutator,
    pub descriptor: String,
    /// The mutated code: its byte range, and its 1-based line and column.
    pub range: Range,
    pub start: (u32, u32),
    pub end: (u32, u32),
    /// The mutated code as written, on one line.
    pub original: String,
    /// The code with the mutant in place, as a reader is shown it.
    pub replacement: String,
    /// The operator of a binary mutant and where it is in `original`.
    pub operator: Option<(String, usize)>,
    pub placement: Placement,
    /// The method the mutant is in, as PIT names it (`<init>` for a
    /// constructor and for instance initializers), and the class.
    pub method: String,
    pub class: String,
    /// What PIT's description says of the mutant, for joining with its
    /// report: an arithmetic mutant's operation (`+>-`), a removed call's
    /// method name; empty otherwise.
    pub key: String,
    /// The lines PIT may report the mutant on: the compiler puts an
    /// instruction on the line of the statement or call it belongs to, which
    /// need not be the operator's.
    pub lines: (u32, u32),
    /// The last line of the statement around the mutant: kotlinc may put a
    /// multi-line condition's jumps on its last line.
    pub statement_end: u32,
    /// The weak-mutation probe that records what decides whether the
    /// mutant's value differs, where one can be placed without changing
    /// what compiles (`jvm_strong::probe_edits`).
    pub probe: Option<ValueProbe>,
    /// The innermost lambda around the mutant whose body has no coverage
    /// point of its own (an expression body, or a Kotlin lambda a non-inline
    /// function keeps): its code runs when the lambda is called, not when
    /// the statement that makes it runs.
    pub deferred: Option<Range>,
}

/// What a value probe records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProbeKind {
    /// A relational comparison's operands: `lt`, `eq`, `gt`, `unordered`.
    Compare,
    /// An operation and the mutant's beside it: `same`, `differs`.
    Operation,
    /// A returned value: what it is, as the return mutants replace it.
    Return,
    /// A Kotlin expression body's evaluation: `ran`. It has no statement
    /// point, so this is what says which tests reached the mutants in it
    /// (`kotlin_expression_bodies`); or a statement's, where that has none
    /// (`kotlin_statement_around`).
    Reach,
}

/// A probe around a mutant's code: insertions only, so it composes with the
/// coverage probes; `\u{2}` stands for its slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueProbe {
    pub kind: ProbeKind,
    pub span: Range,
    /// (offset, rank, text), ranked as `jvm_instrumenter`'s edits are.
    pub edits: Vec<(usize, i32, String)>,
}

/// The rank of a probe's opening at its span's start: inside the coverage
/// probes' wrappers (5, 20), and the shorter span inside the longer.
fn opening_rank(span: Range) -> i32 {
    30 + (1_000_000 - (span.1 - span.0).min(999_999) as i32)
}

/// The rank of a returned value's probe's closing: outside the coverage
/// wrappers' parentheses that close there (below 40), inside the braces (60)
/// and `else` arms of statements that end there.
const RETURN_CLOSING_RANK: i32 = 50;

/// Whether a Kotlin expression ends in a construct whose branches the
/// coverage instrumenter braces (`if`, `when`, `try`, a lambda): a probe
/// closing there would close inside the last brace.
fn ends_in_braced_branch(node: Node) -> bool {
    let mut at = node;
    loop {
        if matches!(
            at.kind(),
            "if_expression"
                | "when_expression"
                | "try_expression"
                | "lambda_literal"
                | "annotated_lambda"
                | "anonymous_function"
                | "object_literal"
        ) {
            return true;
        }
        // `at` ends where `node` does, and so does its last child: a node
        // never ends on an extra (tree-sitter moves trailing comments out
        // to the parent).
        let Some(last) = at
            .child_count()
            .checked_sub(1)
            .and_then(|index| at.child(index))
        else {
            return false;
        };
        at = last;
    }
}

/// The runtime class a probe calls.
const PROBES: &str = "com.supercorp.supercov.Supercov";

// --- Types -----------------------------------------------------------------

/// A primitive type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Prim {
    Boolean,
    Byte,
    Short,
    Char,
    Int,
    Long,
    Float,
    Double,
}

impl Prim {
    pub fn java(self) -> &'static str {
        match self {
            Prim::Boolean => "boolean",
            Prim::Byte => "byte",
            Prim::Short => "short",
            Prim::Char => "char",
            Prim::Int => "int",
            Prim::Long => "long",
            Prim::Float => "float",
            Prim::Double => "double",
        }
    }

    fn from_java(name: &str) -> Option<Prim> {
        Some(match name {
            "boolean" => Prim::Boolean,
            "byte" => Prim::Byte,
            "short" => Prim::Short,
            "char" => Prim::Char,
            "int" => Prim::Int,
            "long" => Prim::Long,
            "float" => Prim::Float,
            "double" => Prim::Double,
            _ => return None,
        })
    }

    fn boxed(self) -> &'static str {
        match self {
            Prim::Boolean => "Boolean",
            Prim::Byte => "Byte",
            Prim::Short => "Short",
            Prim::Char => "Character",
            Prim::Int => "Integer",
            Prim::Long => "Long",
            Prim::Float => "Float",
            Prim::Double => "Double",
        }
    }

    fn from_boxed(name: &str) -> Option<Prim> {
        let name = name.strip_prefix("java.lang.").unwrap_or(name);
        [
            Prim::Boolean,
            Prim::Byte,
            Prim::Short,
            Prim::Char,
            Prim::Int,
            Prim::Long,
            Prim::Float,
            Prim::Double,
        ]
        .into_iter()
        .find(|prim| prim.boxed() == name)
    }

    /// Its letter in a JVM descriptor, which ends the name of a helper that
    /// takes this type alone (`wrJ`).
    pub fn letter(self) -> char {
        match self {
            Prim::Boolean => 'Z',
            Prim::Byte => 'B',
            Prim::Short => 'S',
            Prim::Char => 'C',
            Prim::Int => 'I',
            Prim::Long => 'J',
            Prim::Float => 'F',
            Prim::Double => 'D',
        }
    }

    fn from_kotlin(name: &str) -> Option<Prim> {
        Some(match name {
            "Boolean" => Prim::Boolean,
            "Byte" => Prim::Byte,
            "Short" => Prim::Short,
            "Char" => Prim::Char,
            "Int" => Prim::Int,
            "Long" => Prim::Long,
            "Float" => Prim::Float,
            "Double" => Prim::Double,
            _ => return None,
        })
    }

    fn numeric(self) -> bool {
        !matches!(self, Prim::Boolean)
    }

    /// Binary numeric promotion's rank.
    fn rank(self) -> u8 {
        match self {
            Prim::Boolean => 0,
            Prim::Byte | Prim::Short | Prim::Char | Prim::Int => 1,
            Prim::Long => 2,
            Prim::Float => 3,
            Prim::Double => 4,
        }
    }

    /// The type an arithmetic operation of these two is carried out in.
    fn promote(self, other: Prim) -> Prim {
        let rank = self.rank().max(other.rank());
        match rank {
            4 => Prim::Double,
            3 => Prim::Float,
            2 => Prim::Long,
            _ => Prim::Int,
        }
    }
}

/// What the source says of an expression's type: enough to tell which
/// instruction the compiler makes of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ty {
    Prim(Prim),
    /// A boxed primitive (`Integer`, Kotlin's `Int?`).
    Boxed(Prim),
    Str,
    /// Any other reference type, by its simple name without arguments
    /// (`List`, `Foo`, `int[]`).
    Object(String),
    Null,
    Void,
    /// Kotlin's `Nothing`, the type of what never ends with a value: a
    /// `throw`, a jump, a call of a function that always throws.
    Nothing,
    Unknown,
}

impl Ty {
    fn prim(&self) -> Option<Prim> {
        match self {
            Ty::Prim(prim) | Ty::Boxed(prim) => Some(*prim),
            _ => None,
        }
    }

    fn known_reference(&self) -> bool {
        matches!(self, Ty::Str | Ty::Object(_) | Ty::Null)
    }
}

/// A Java type as written (`int`, `Integer`, `List<String>`, `int[]`,
/// `final var`).
fn java_type(text: &str) -> Ty {
    let text = text.trim();
    let base = text.split('<').next().unwrap_or(text).trim();
    if text.ends_with(']') {
        return Ty::Object(text.split_whitespace().collect::<String>());
    }
    let simple = base.rsplit('.').next().unwrap_or(base);
    if let Some(prim) = Prim::from_java(simple) {
        return Ty::Prim(prim);
    }
    if simple == "void" {
        return Ty::Void;
    }
    if simple == "var" {
        return Ty::Unknown;
    }
    if let Some(prim) = Prim::from_boxed(simple) {
        return Ty::Boxed(prim);
    }
    if simple == "String" {
        return Ty::Str;
    }
    Ty::Object(simple.to_owned())
}

/// A Kotlin type as written (`Int`, `Int?`, `List<String>`, `String?`).
fn kotlin_type(text: &str) -> Ty {
    let text = text.trim();
    let nullable = text.ends_with('?');
    let text = text.trim_end_matches('?').trim();
    let text = text
        .strip_prefix('(')
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(text);
    if text.contains("->") {
        return Ty::Object("Function".into());
    }
    let base = text.split('<').next().unwrap_or(text).trim();
    let simple = base.rsplit('.').next().unwrap_or(base);
    if let Some(prim) = Prim::from_kotlin(simple) {
        return if nullable {
            Ty::Boxed(prim)
        } else {
            Ty::Prim(prim)
        };
    }
    match simple {
        "Unit" => Ty::Void,
        // `Nothing?` is `null` alone, which the JVM returns as a `Void`.
        "Nothing" if nullable => Ty::Object("Void".into()),
        "Nothing" => Ty::Nothing,
        "String" => Ty::Str,
        _ => Ty::Object(simple.to_owned()),
    }
}

/// The JDK types PIT's `EMPTY_RETURNS` replaces with an empty value, by the
/// simple name of the declared return type: `java.util.List`,
/// `java.util.Collection` and the rest, which a file names without a package.
fn empty_value(ty: &Ty, language: JvmLanguage) -> Option<ReturnValue> {
    match ty {
        Ty::Str => Some(ReturnValue::EmptyString),
        Ty::Boxed(prim) => match prim {
            Prim::Int | Prim::Short | Prim::Char | Prim::Long | Prim::Float | Prim::Double => {
                Some(ReturnValue::BoxedZero(*prim))
            }
            _ => None,
        },
        Ty::Object(name) => Some(match (name.as_str(), language) {
            ("List" | "Collection" | "Iterable", _) => ReturnValue::EmptyList,
            ("MutableList" | "MutableCollection" | "MutableIterable", JvmLanguage::Kotlin) => {
                ReturnValue::EmptyList
            }
            ("Set", _) | ("MutableSet", JvmLanguage::Kotlin) => ReturnValue::EmptySet,
            ("Map", _) | ("MutableMap", JvmLanguage::Kotlin) => ReturnValue::EmptyMap,
            ("Optional", JvmLanguage::Java) => ReturnValue::EmptyOptional,
            ("Stream", JvmLanguage::Java) => ReturnValue::EmptyStream,
            _ => return None,
        }),
        _ => None,
    }
}

impl ReturnValue {
    pub fn descriptor(self) -> &'static str {
        match self {
            ReturnValue::True | ReturnValue::BoxedTrue => "true",
            ReturnValue::False | ReturnValue::BoxedFalse => "false",
            ReturnValue::Null => "null",
            ReturnValue::Zero(_) => "0",
            ReturnValue::BoxedZero(_) => "0",
            ReturnValue::EmptyString => "\"\"",
            ReturnValue::EmptyList => "emptyList",
            ReturnValue::EmptySet => "emptySet",
            ReturnValue::EmptyMap => "emptyMap",
            ReturnValue::EmptyOptional => "Optional.empty",
            ReturnValue::EmptyStream => "Stream.empty",
        }
    }

    fn mutator(self) -> Mutator {
        match self {
            ReturnValue::True | ReturnValue::BoxedTrue => Mutator::BooleanTrueReturnVals,
            ReturnValue::False | ReturnValue::BoxedFalse => Mutator::BooleanFalseReturnVals,
            ReturnValue::Null => Mutator::NullReturnVals,
            ReturnValue::Zero(_) => Mutator::PrimitiveReturns,
            _ => Mutator::EmptyObjectReturnVals,
        }
    }

    /// The value as the reader is shown it.
    fn shown(self, language: JvmLanguage) -> &'static str {
        match (self, language) {
            (ReturnValue::True | ReturnValue::BoxedTrue, _) => "true",
            (ReturnValue::False | ReturnValue::BoxedFalse, _) => "false",
            (ReturnValue::Null, _) => "null",
            (ReturnValue::Zero(Prim::Long), JvmLanguage::Java)
            | (ReturnValue::BoxedZero(Prim::Long), JvmLanguage::Java) => "0L",
            (ReturnValue::Zero(Prim::Long), _) | (ReturnValue::BoxedZero(Prim::Long), _) => "0L",
            (ReturnValue::Zero(Prim::Float), _) | (ReturnValue::BoxedZero(Prim::Float), _) => {
                "0.0f"
            }
            (ReturnValue::Zero(Prim::Double), _) | (ReturnValue::BoxedZero(Prim::Double), _) => {
                "0.0"
            }
            (ReturnValue::Zero(Prim::Char), JvmLanguage::Java)
            | (ReturnValue::BoxedZero(Prim::Char), JvmLanguage::Java) => "'\\0'",
            (ReturnValue::Zero(Prim::Char), _) | (ReturnValue::BoxedZero(Prim::Char), _) => {
                "'\\u0000'"
            }
            (ReturnValue::Zero(_), _) | (ReturnValue::BoxedZero(_), _) => "0",
            (ReturnValue::EmptyString, _) => "\"\"",
            (ReturnValue::EmptyList, JvmLanguage::Java) => "Collections.emptyList()",
            (ReturnValue::EmptySet, JvmLanguage::Java) => "Collections.emptySet()",
            (ReturnValue::EmptyMap, JvmLanguage::Java) => "Collections.emptyMap()",
            (ReturnValue::EmptyList, JvmLanguage::Kotlin) => "emptyList()",
            (ReturnValue::EmptySet, JvmLanguage::Kotlin) => "emptySet()",
            (ReturnValue::EmptyMap, JvmLanguage::Kotlin) => "emptyMap()",
            (ReturnValue::EmptyOptional, _) => "Optional.empty()",
            (ReturnValue::EmptyStream, _) => "Stream.empty()",
        }
    }
}

// --- The project's declarations ------------------------------------------------

/// What the project's own sources declare, read before any file is
/// enumerated: which methods return nothing, by name and number of
/// parameters, so that a call statement is known to call a `void` method.
#[derive(Debug, Clone, Default)]
pub struct ProjectIndex {
    /// Method name to each declaration: its class's simple name, its
    /// parameter count (`None` for a variable count: varargs, Kotlin
    /// defaults), whether it returns nothing (`void`, `Unit`), and its
    /// parameters' types as written.
    methods: HashMap<String, Vec<Declared>>,
    /// Methods' declared return types by name, where every declaration
    /// agrees.
    returns: HashMap<String, Option<Ty>>,
    /// The classes the project declares, by simple name.
    classes: BTreeSet<String>,
    /// Kotlin properties, locals included, by name.
    properties: HashMap<String, Properties>,
    /// The build compiles for Java 7 or older, which types an argument by
    /// itself: `f(new Box<>(x))` passes a `Box<Object>` whatever `f` returns.
    pub java_7: bool,
}

/// What a project's Kotlin declarations of one property name say.
#[derive(Debug, Clone)]
struct Properties {
    /// Their declared type, where every one names it and they agree.
    ty: Option<Ty>,
    /// Whether any is a `var`.
    var: bool,
    /// Whether any is a number other than an `Int`.
    no_int: bool,
}

#[derive(Debug, Clone)]
struct Declared {
    class: String,
    arity: Option<usize>,
    returns: Ty,
    parameters: Vec<String>,
    /// A Kotlin `inline` function: its call is its body, not a call.
    inline: bool,
}

/// JDK types a call's receiver may be declared as, whose methods' results
/// `known_void` knows: a project method of the same name says nothing of
/// them.
fn jdk_receiver(name: &str) -> bool {
    matches!(
        name,
        "List"
            | "ArrayList"
            | "LinkedList"
            | "Set"
            | "HashSet"
            | "LinkedHashSet"
            | "TreeSet"
            | "Map"
            | "HashMap"
            | "LinkedHashMap"
            | "TreeMap"
            | "Collection"
            | "Deque"
            | "ArrayDeque"
            | "Queue"
            | "StringBuilder"
            | "StringBuffer"
            | "Str"
            | "Iterator"
            | "Optional"
            | "Stream"
            | "MutableList"
            | "MutableSet"
            | "MutableMap"
            | "SortedMap"
            | "SortedSet"
            | "NavigableMap"
            | "EnumMap"
            | "Appendable"
            | "Writer"
            | "PrintStream"
            | "PrintWriter"
            | "OutputStream"
            | "InputStream"
            | "Reader"
    )
}

impl ProjectIndex {
    /// The index of these sources (path, text).
    pub fn of<'s>(sources: impl IntoIterator<Item = (&'s str, &'s str)>) -> ProjectIndex {
        let mut index = ProjectIndex::default();
        for (path, source) in sources {
            let language = if path.ends_with(".kt") || path.ends_with(".kts") {
                JvmLanguage::Kotlin
            } else {
                JvmLanguage::Java
            };
            let Ok(tree) = crate::jvm_instrumenter::parse(source, language) else {
                continue;
            };
            index.add(tree.root_node(), source, language, "");
        }
        index
    }

    fn add(&mut self, node: Node, source: &str, language: JvmLanguage, class: &str) {
        let declaration = match (language, node.kind()) {
            (JvmLanguage::Java, "method_declaration") => {
                let name = node
                    .child_by_field_name("name")
                    .map(|name| text(name, source));
                let ty = node
                    .child_by_field_name("type")
                    .map_or(Ty::Unknown, |ty| java_type(text(ty, source)));
                let parameters = node.child_by_field_name("parameters");
                let arity = parameters.map(|parameters| java_arity(parameters));
                let types = parameters
                    .map(|parameters| {
                        named_children(parameters)
                            .filter_map(|parameter| parameter.child_by_field_name("type"))
                            .map(|ty| text(ty, source).to_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                name.map(|name| (name, arity.unwrap_or(Some(0)), ty, types))
            }
            (JvmLanguage::Kotlin, "function_declaration") => {
                let name = named_children(node)
                    .find(|child| child.kind() == "identifier")
                    .map(|name| text(name, source));
                let parameters =
                    named_children(node).find(|child| child.kind() == "function_value_parameters");
                let list = parameters
                    .map(|parameters| {
                        named_children(parameters)
                            .filter(|child| child.kind() == "parameter")
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                // A parameter with a default may be left out, and a
                // `vararg` takes any number.
                let arity = match parameters {
                    Some(parameters)
                        if text(parameters, source).contains('=')
                            || text(parameters, source).contains("vararg") =>
                    {
                        None
                    }
                    _ => Some(list.len()),
                };
                let types = list
                    .iter()
                    .map(|parameter| {
                        named_children(*parameter)
                            .find(|child| child.kind().ends_with("type"))
                            .map(|ty| text(ty, source).to_owned())
                            .unwrap_or_default()
                    })
                    .collect();
                // `fun fail(why: String) = throw Failure(why)`.
                let ty = match kotlin_expression_body(node, source) {
                    Some(body) if kotlin_never_returns(body, source, "", &Self::default()) => {
                        Ty::Nothing
                    }
                    _ => kotlin_declared_return(node, source),
                };
                name.map(|name| (name, arity, ty, types))
            }
            _ => None,
        };
        let inline = language == JvmLanguage::Kotlin
            && named_children(node)
                .filter(|child| child.kind() == "modifiers")
                .any(|modifiers| {
                    text(modifiers, source)
                        .split_whitespace()
                        .any(|word| word == "inline")
                });
        if let Some((name, arity, ty, parameters)) = declaration {
            let name = name.to_owned();
            self.methods
                .entry(name.clone())
                .or_default()
                .push(Declared {
                    class: class.to_owned(),
                    arity,
                    returns: ty.clone(),
                    parameters,
                    inline,
                });
            match self.returns.get(&name) {
                None => {
                    self.returns.insert(name, Some(ty));
                }
                Some(Some(seen)) if *seen != ty => {
                    self.returns.insert(name, None);
                }
                _ => {}
            }
        }
        if language == JvmLanguage::Kotlin {
            self.add_property(node, source);
        }
        let inner = match node.kind() {
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            // Both grammars give each of these a `name`.
            | "object_declaration" => node
                .child_by_field_name("name")
                .map(|name| text(name, source).to_owned()),
            _ => None,
        };
        if let Some(name) = &inner {
            self.classes.insert(name.clone());
        }
        let class = inner.as_deref().unwrap_or(class);
        for child in named_children(node) {
            self.add(child, source, language, class);
        }
    }

    /// A property a Kotlin declaration names: `val a: T = …`, a local's
    /// too, or a constructor's `val a: T`. A parameter is none.
    fn add_property(&mut self, node: Node, source: &str) {
        let keyword = |word: &str| children(node).find(|child| child.kind() == word);
        let declaration = match node.kind() {
            "property_declaration" => {
                named_children(node).find(|child| child.kind() == "variable_declaration")
            }
            "class_parameter" => Some(node),
            _ => None,
        };
        let var = keyword("var").is_some();
        let Some(declaration) = declaration.filter(|_| var || keyword("val").is_some()) else {
            return;
        };
        let name = named_children(declaration)
            .find(|child| child.kind() == "identifier")
            .map(|name| text(name, source).to_owned())
            .expect("the grammar gives a property its name");
        let ty = named_children(declaration)
            .find(|child| child.kind().ends_with("type"))
            .map(|ty| kotlin_type(text(ty, source)));
        let no_int = matches!(ty, Some(Ty::Prim(prim)) if prim != Prim::Int);
        self.properties
            .entry(name)
            .and_modify(|seen| {
                seen.var |= var;
                seen.no_int |= no_int;
                if seen.ty != ty {
                    seen.ty = None;
                }
            })
            .or_insert(Properties { ty, var, no_int });
    }

    /// The type of `x.name`, where every property of the name in the project
    /// is declared of one reference type. A number says nothing: a library's
    /// property of the name may be of another.
    fn property_type(&self, name: &str) -> Option<Ty> {
        let ty = self.properties.get(name)?.ty.clone()?;
        matches!(ty, Ty::Str | Ty::Object(_)).then_some(ty)
    }

    /// Whether the project has a property of this name that is a number other
    /// than an `Int` (a buffer's `size: Long`).
    fn property_of_no_int(&self, name: &str) -> bool {
        self.properties.get(name).is_some_and(|seen| seen.no_int)
    }

    /// Whether `+=` on a property of this name calls a function
    /// (`plusAssign`, a mutable collection's): every declaration of it is a
    /// `val`, which nothing assigns, and none is a number.
    fn only_assigned_through(&self, name: &str) -> bool {
        self.properties
            .get(name)
            .is_some_and(|seen| !seen.var && seen.ty.as_ref().is_none_or(|ty| ty.prim().is_none()))
    }

    /// Whether a call of `name` with `arguments` arguments, on a receiver of
    /// the type named `receiver` where it is known, returns nothing:
    /// `Some` where the project declares the method, or the JDK's is known.
    fn void_call(&self, name: &str, arguments: usize, receiver: Option<&str>) -> Option<bool> {
        if receiver.is_some_and(jdk_receiver) {
            return known_void(name, arguments);
        }
        let (matching, _) = self.called(name, arguments, receiver);
        if matching.is_empty() {
            return known_void(name, arguments);
        }
        let void = |declared: &&Declared| declared.returns == Ty::Void;
        if matching.iter().all(void) {
            return Some(true);
        }
        if !matching.iter().any(void) {
            return Some(false);
        }
        None
    }

    /// The project's functions a call of `name` with `arguments` arguments
    /// may be one of, and whether they are the receiver's own class's: those,
    /// where it declares the method; any class's otherwise (an inherited
    /// method).
    fn called(
        &self,
        name: &str,
        arguments: usize,
        receiver: Option<&str>,
    ) -> (Vec<&Declared>, bool) {
        let fitting = self
            .methods
            .get(name)
            .into_iter()
            .flatten()
            .filter(|declared| declared.arity.is_none_or(|arity| arity == arguments))
            .collect::<Vec<_>>();
        let own = fitting
            .iter()
            .copied()
            .filter(|declared| receiver.is_some_and(|receiver| declared.class == receiver))
            .collect::<Vec<_>>();
        if own.is_empty() {
            (fitting, false)
        } else {
            (own, true)
        }
    }

    /// Whether a Kotlin call may be one of a function that never returns: a
    /// function of the project's declared so, or, where the call names no
    /// receiver and its class has no function of the name, the standard
    /// library's. A call that only may be counts: its return goes without a
    /// mutant, where a probe around it would not compile.
    fn never_returns(&self, call: &KotlinCall, class: &str) -> bool {
        let standard = matches!(call.name, "error" | "TODO" | "exitProcess");
        let receiver = match call.receiver {
            Some("kotlin" | "kotlin.system") => return standard,
            None | Some("this") => Some(class),
            Some(_) => None,
        };
        let (matching, own) = self.called(call.name, call.arguments, receiver);
        matching
            .iter()
            .any(|declared| declared.returns == Ty::Nothing)
            || (standard && call.receiver.is_none() && !own)
    }

    /// The type a project method of this name declares for its parameter at
    /// `position`, where every declaration of `arguments` parameters agrees.
    fn parameter_type(&self, name: &str, arguments: usize, position: usize) -> Option<&str> {
        let declarations = self.methods.get(name)?;
        let mut found: Option<&str> = None;
        // A lambda goes only where a functional interface is taken: an
        // overload taking a `String` there is not the one called.
        for declared in declarations
            .iter()
            .filter(|declared| declared.arity.is_none_or(|arity| arity == arguments))
        {
            let Some(ty) = declared.parameters.get(position).map(String::as_str) else {
                continue;
            };
            if !names_functional_type(ty) {
                continue;
            }
            match found {
                Some(seen) if seen != ty => return None,
                _ => found = Some(ty),
            }
        }
        found
    }

    /// Whether every project declaration of `name` is a Kotlin `inline`
    /// function.
    fn inline(&self, name: &str) -> bool {
        self.methods
            .get(name)
            .is_some_and(|declarations| declarations.iter().all(|declared| declared.inline))
    }

    fn return_type(&self, name: &str) -> Option<&Ty> {
        self.returns.get(name).and_then(Option::as_ref)
    }
}

/// Of a Java `instanceof` that binds a name, where the value it tests ends
/// and the class it tests it for; None for any other condition.
fn java_binding(node: Node, source: &str) -> Option<(usize, String)> {
    if node.kind() != "instanceof_expression" {
        return None;
    }
    let ty = match node.child_by_field_name("pattern") {
        // `o instanceof Point(int x, int y)`: the record's name comes first.
        Some(record) => named_children(record).next(),
        None => node
            .child_by_field_name("name")
            .and_then(|_| node.child_by_field_name("right")),
    }?;
    let value = node
        .child_by_field_name("left")
        .expect("the grammar gives an `instanceof` its value");
    let name = java_class_name(ty, source);
    let class = match Prim::from_java(&name) {
        Some(prim) => format!("java.lang.{}", prim.boxed()),
        None => name,
    };
    Some((value.end_byte(), class))
}

/// A Java type as its class literal names it: without its type arguments,
/// annotations and comments.
fn java_class_name(ty: Node, source: &str) -> String {
    match ty.kind() {
        "type_arguments" | "annotation" | "marker_annotation" | "line_comment"
        | "block_comment" => String::new(),
        _ if ty.child_count() == 0 => text(ty, source).to_owned(),
        _ => children(ty)
            .map(|child| java_class_name(child, source))
            .collect(),
    }
}

fn java_arity(parameters: Node) -> Option<usize> {
    let mut count = 0;
    for child in named_children(parameters) {
        match child.kind() {
            "formal_parameter" => count += 1,
            "spread_parameter" => return None,
            _ => {}
        }
    }
    Some(count)
}

/// A Kotlin call as written: the function it names, the text of what it calls
/// it on, and how many arguments it gives it, a trailing lambda among them.
struct KotlinCall<'s> {
    name: &'s str,
    receiver: Option<&'s str>,
    arguments: usize,
}

impl<'s> KotlinCall<'s> {
    /// None for a call of a value (`handlers[0](x)`).
    fn of(call: Node, source: &'s str) -> Option<KotlinCall<'s>> {
        let mut arguments = kotlin_arguments(call);
        let mut callee = kotlin_callee(call);
        // `f(x) { … }` parses as a call of the call `f(x)`.
        if callee.kind() == "call_expression" {
            arguments += kotlin_arguments(callee);
            callee = kotlin_callee(callee);
        }
        let (name, receiver) = match callee.kind() {
            "identifier" => (callee, None),
            "navigation_expression" => (
                named_children(callee)
                    .last()
                    .expect("the grammar ends a navigation with a name"),
                named_children(callee).next(),
            ),
            _ => return None,
        };
        Some(KotlinCall {
            name: text(name, source),
            receiver: receiver.map(|receiver| text(receiver, source)),
            arguments,
        })
    }
}

fn kotlin_callee(call: Node) -> Node {
    named_children(call)
        .next()
        .expect("the grammar gives a call its callee")
}

fn kotlin_arguments(call: Node) -> usize {
    named_children(call)
        .map(|child| match child.kind() {
            "value_arguments" => named_children(child).count(),
            "annotated_lambda" => 1,
            _ => 0,
        })
        .sum()
}

/// The expression a Kotlin function's `= expression` body is.
fn kotlin_expression_body<'t>(node: Node<'t>, source: &str) -> Option<Node<'t>> {
    named_children(node)
        .find(|child| child.kind() == "function_body")
        .filter(|body| text(*body, source).trim_start().starts_with('='))
        .and_then(|body| named_children(body).last())
}

/// Whether a Kotlin expression, in the class named `class`, has the type
/// `Nothing`, as far as `index` and the standard library show it. The
/// compiler writes no return for one, so PIT has none to mutate; and as
/// `Nothing` is a subtype of every type, a probe around it would fit each of
/// `Supercov.wr`'s overloads, which the compiler refuses.
fn kotlin_never_returns(node: Node, source: &str, class: &str, index: &ProjectIndex) -> bool {
    let node = strip_parens(node);
    let never = |node: Node| kotlin_never_returns(node, source, class, index);
    let ends_so = |node: Node| named_children(node).last().is_some_and(never);
    match node.kind() {
        "throw_expression" | "return_expression" => true,
        "call_expression" => {
            KotlinCall::of(node, source).is_some_and(|call| index.never_returns(&call, class))
        }
        "block" | "annotated_expression" => ends_so(node),
        // One branch alone is a statement, whose value is `Unit`.
        "if_expression" => {
            let condition = node.child_by_field_name("condition");
            let branches = named_children(node)
                .filter(|child| Some(*child) != condition)
                .collect::<Vec<_>>();
            branches.len() == 2 && branches.into_iter().all(never)
        }
        "when_expression" => {
            let entries = named_children(node)
                .filter(|child| child.kind() == "when_entry")
                .collect::<Vec<_>>();
            !entries.is_empty() && entries.into_iter().all(ends_so)
        }
        // What `finally` ends with is not the value.
        "try_expression" => named_children(node)
            .filter(|child| matches!(child.kind(), "block" | "catch_block"))
            .all(ends_so),
        _ => false,
    }
}

fn kotlin_declared_return(node: Node, source: &str) -> Ty {
    // `fun f(...): T`: the type after the parameters, before the body.
    let mut after_parameters = false;
    children(node)
        .find_map(|child| match child.kind() {
            "function_value_parameters" => {
                after_parameters = true;
                None
            }
            // `= expression` with no type written is not `Unit`.
            "function_body" => Some(if text(child, source).trim_start().starts_with('=') {
                Ty::Unknown
            } else {
                Ty::Void
            }),
            kind if after_parameters
                && matches!(
                    kind,
                    "user_type" | "nullable_type" | "function_type" | "parenthesized_type"
                ) =>
            {
                Some(kotlin_type(text(child, source)))
            }
            _ => None,
        })
        .unwrap_or(Ty::Void)
}

/// Calls of library methods whose result is known: `Some(true)` for one that
/// returns nothing. A statement calling any other method the project does
/// not declare is taken to keep a result it discards: on the validation
/// projects that guess matched PIT more often than the other.
fn known_void(name: &str, arguments: usize) -> Option<bool> {
    const VOID: &[&str] = &[
        "println",
        "print",
        "clear",
        "sort",
        "forEach",
        "forEachOrdered",
        "close",
        "flush",
        "run",
        "start",
        "join",
        "interrupt",
        "wait",
        "notify",
        "notifyAll",
        "accept",
        "putAll",
        "fill",
        "arraycopy",
        "exit",
        "gc",
        "sleep",
        "ensureCapacity",
        "trimToSize",
        "setLength",
        "lock",
        "unlock",
        "countDown",
        "shutdown",
        "execute",
        "checkArgument",
        "checkState",
        "checkElementIndex",
        "checkPositionIndex",
        "checkPositionIndexes",
        "printStackTrace",
        "addSuppressed",
        "setAccessible",
        "setAll",
        "putBoolean",
        "reset",
        "mark",
        "skipNBytes",
        "addListener",
        "removeListener",
        "invokeLater",
        "require",
        "check",
        "assert",
        "error",
        "TODO",
        "repeat",
        "addFirst",
        "addLast",
        "push",
        "setStackTrace",
        "reverse",
        "shuffle",
        "swap",
        "rotate",
        "initCause",
        "setSeed",
        "nextBytes",
        "assertEquals",
        "assertTrue",
        "assertFalse",
        "assertNull",
        "assertNotNull",
        "fail",
        "set",
        "write",
        "writeBytes",
        "writeInt",
        "writeLong",
        "writeShort",
        "writeByte",
        "writeChar",
        "writeUTF",
        "writeObject",
        "readFully",
        "newLine",
        "rewind",
        "removeAll",
        "retainAll",
    ];
    const VALUED: &[&str] = &[
        "append",
        "add",
        "remove",
        "put",
        "poll",
        "offer",
        "pop",
        "computeIfAbsent",
        "computeIfPresent",
        "compute",
        "merge",
        "putIfAbsent",
        "replace",
        "get",
        "apply",
        "requireNonNull",
        "checkNotNull",
        "format",
        "delete",
        "mkdir",
        "mkdirs",
        "createNewFile",
        "renameTo",
        "compareAndSet",
        "incrementAndGet",
        "decrementAndGet",
        "getAndIncrement",
        "getAndDecrement",
        "getAndSet",
        "getAndAdd",
        "addAndGet",
        "submit",
        "invoke",
        "addAll",
        "insert",
        "reverse",
        "deleteCharAt",
        "toString",
        "equals",
        "hashCode",
        "next",
        "read",
        "skip",
        "contains",
        "isEmpty",
        "size",
        "length",
        "trim",
        "substring",
        "matches",
        "find",
        "lookingAt",
        "take",
        "tryLock",
        "also",
        "let",
        "with",
        "takeIf",
        "takeUnless",
        "mapTo",
        "filterTo",
        "toList",
        "toSet",
        "toMap",
        "plus",
        "minus",
        "copyOf",
        "newInstance",
        "orElse",
        "orElseThrow",
        "orElseGet",
        "build",
        "transferTo",
        "setReadable",
        "setWritable",
        "setExecutable",
        "setLastModified",
        "offerFirst",
        "offerLast",
        "pollFirst",
        "pollLast",
        "removeFirst",
        "removeLast",
        "removeIf",
        "replaceAll",
        "trySplit",
    ];
    if name == "set" && arguments == 2 {
        // `List.set(i, e)` returns the element it replaced.
        return Some(false);
    }
    if name == "add" && arguments == 2 {
        // `List.add(i, e)` returns nothing; `Collection.add(e)` a boolean.
        return Some(true);
    }
    if name == "await" && arguments == 0 {
        return Some(true);
    }
    if VOID.contains(&name) {
        return Some(true);
    }
    if VALUED.contains(&name) {
        return Some(false);
    }
    None
}

// --- Tree helpers ---------------------------------------------------------------

fn text<'s>(node: Node, source: &'s str) -> &'s str {
    &source[node.byte_range()]
}

/// What a node is made of. A comment is a child too, wherever it stands, and
/// no part of the code: `return // why` and the value on the next line.
fn children<'t>(node: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    (0..node.child_count())
        .filter_map(move |index| node.child(index))
        .filter(|child| !child.is_extra())
}

fn named_children<'t>(node: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    children(node).filter(Node::is_named)
}

fn one_line(code: &str) -> String {
    code.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 1-based line and column (in characters) of a byte offset.
pub(crate) fn position(source: &str, at: usize) -> (u32, u32) {
    let before = &source[..at];
    let line = before.matches('\n').count() as u32 + 1;
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    let column = source[line_start..at].chars().count() as u32 + 1;
    (line, column)
}

fn strip_parens<'t>(mut node: Node<'t>) -> Node<'t> {
    while node.kind() == "parenthesized_expression" {
        node = named_children(node)
            .next()
            .expect("a parenthesized expression holds one: the grammar requires it");
    }
    node
}

// --- Enumeration -----------------------------------------------------------------

/// A variable in scope: its type, whether it is a method's local (a local
/// `int` is incremented with `IINC`, anything else with arithmetic), and
/// whether it is a compile-time constant (the compiler folds arithmetic and
/// comparisons of constants, and PIT never sees them).
#[derive(Debug, Clone)]
struct Var {
    ty: Ty,
    local: bool,
    constant: Option<Constant>,
}

/// A compile-time constant's value, as far as it matters: whether it is zero
/// and whether it is `true`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Constant {
    Number(f64),
    Bool(bool),
    Text,
}

/// The method a mutant is in.
#[derive(Debug, Clone)]
struct Method {
    /// PIT's name for it.
    name: String,
    /// The declared return type; `None` where it is not known.
    returns: Option<Ty>,
    /// Annotated with something called `NotNull`: PIT leaves its returns
    /// alone for `NULL_RETURNS`.
    not_null: bool,
    /// Code that runs while the class initialises, which PIT does not mutate.
    static_init: bool,
    /// A static field's initializer whose type names a functional
    /// interface: a lambda in it runs later, when called, and PIT mutates it.
    functional_field: bool,
    /// The return type as the declaration writes it, where it does.
    written_returns: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Class {
    name: String,
    fields: HashMap<String, Var>,
    /// Private methods PIT treats as static initialisation: called from the
    /// class's static initializer, or from such a method.
    initializing: BTreeSet<String>,
    lambdas: usize,
}

/// The expression bodies of a Kotlin file's functions and getters
/// (`fun f() = e`, `get() = e`), where a reach probe goes
/// (`jvm_strong::probe_edits`): no statement point is in one. Not a
/// `tailrec` function's, whose recursive call the probe's lambda would take
/// out of tail position, nor a getter's that reads `field`.
pub fn kotlin_expression_bodies(tree: &tree_sitter::Tree, source: &str) -> Vec<Range> {
    let mut found = Vec::new();
    // From the file's own declarations: the file is no function body, and a
    // file that declares nothing has none to read.
    let mut stack = named_children(tree.root_node()).collect::<Vec<_>>();
    while let Some(node) = stack.pop() {
        stack.extend(named_children(node));
        if node.kind() != "function_body" {
            continue;
        }
        let parent = node.parent().expect("a function body has its declaration");
        let Some(body) = named_children(node).find(|child| child.kind() != "block") else {
            continue;
        };
        let declared = &source[parent.start_byte()..node.start_byte()];
        let reads_field = text(body, source)
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == "field");
        let keep = match parent.kind() {
            "function_declaration" => !declared.split_whitespace().any(|word| word == "tailrec"),
            "getter" => !reads_field,
            _ => false,
        };
        if keep {
            found.push((body.start_byte(), body.end_byte()));
        }
    }
    found.sort_unstable();
    found
}

/// The innermost statement of a Kotlin block or lambda around `range`, with
/// no function, lambda or class between them: where it starts, a reach mark
/// says that what `range` is in ran (`jvm_strong::probe_edits`). An `if`'s
/// condition in a getter's block or in a lambda has no other.
pub fn kotlin_statement_around(tree: &tree_sitter::Tree, range: Range) -> Option<Range> {
    let mut node = tree
        .root_node()
        .named_descendant_for_byte_range(range.0, range.1)
        .expect("a mutant's range is in its file");
    loop {
        if matches!(
            node.kind(),
            "function_declaration" | "anonymous_function" | "class_body" | "object_literal"
        ) {
            return None;
        }
        let parent = node.parent()?;
        if matches!(parent.kind(), "block" | "lambda_literal") {
            return Some((annotated_start(node, JvmLanguage::Kotlin), node.end_byte()));
        }
        node = parent;
    }
}

/// Enumerates one file's mutants.
pub fn enumerate(
    source: &str,
    tree: &tree_sitter::Tree,
    language: JvmLanguage,
    index: &ProjectIndex,
) -> Vec<JvmMutant> {
    let mut enumerator = Enumerator {
        source,
        language,
        index,
        mutants: Vec::new(),
        scopes: Vec::new(),
        classes: Vec::new(),
        methods: Vec::new(),
        loggers: BTreeSet::new(),
        logging_lines: BTreeSet::new(),
        package: String::new(),
        deferred: Vec::new(),
        root: tree.root_node(),
        names: match language {
            JvmLanguage::Java => Names::default(),
            JvmLanguage::Kotlin => Names::of(tree.root_node(), source),
        },
        java_7: index.java_7
            && !holds(tree.root_node(), &["lambda_expression", "method_reference"]),
    };
    enumerator.loggers = logger_names(tree.root_node(), source);
    match language {
        JvmLanguage::Java => enumerator.java_node(tree.root_node(), Context::Value),
        JvmLanguage::Kotlin => enumerator.kotlin_file(tree.root_node()),
    }
    let logging = std::mem::take(&mut enumerator.logging_lines);
    let mut mutants = enumerator.mutants;
    // PIT drops every mutant on a line that calls a logging framework.
    mutants.retain(|mutant| !logging.contains(&mutant.start.0));
    in_order(mutants)
}

/// `mutants` in source order, outermost first, each mutant once: two that
/// change the same code the same way are one mutant.
fn in_order(mut mutants: Vec<JvmMutant>) -> Vec<JvmMutant> {
    mutants.sort_by(|a, b| {
        (
            a.range.0,
            std::cmp::Reverse(a.range.1),
            a.placement.layer,
            a.mutator,
        )
            .cmp(&(
                b.range.0,
                std::cmp::Reverse(b.range.1),
                b.placement.layer,
                b.mutator,
            ))
    });
    mutants.dedup_by(|a, b| {
        a.range == b.range && a.mutator == b.mutator && a.descriptor == b.descriptor
    });
    mutants
}

/// Where an expression is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    /// As a value.
    Value,
    /// As a condition the code branches on: a jump.
    Condition,
    /// As a statement, its value discarded.
    Statement,
}

struct Enumerator<'a> {
    source: &'a str,
    language: JvmLanguage,
    index: &'a ProjectIndex,
    mutants: Vec<JvmMutant>,
    scopes: Vec<HashMap<String, Var>>,
    classes: Vec<Class>,
    methods: Vec<Method>,
    /// Names of variables holding a logger from a framework PIT knows.
    loggers: BTreeSet<String>,
    logging_lines: BTreeSet<u32>,
    package: String,
    /// The lambdas being walked whose code runs later (`JvmMutant::deferred`).
    deferred: Vec<Range>,
    /// The file's tree, for the statement around a mutant.
    root: Node<'a>,
    /// A Kotlin file's names, for what its equalities leave not null.
    names: Names,
    /// Built for Java 7 or older (`ProjectIndex::java_7`): a build may name
    /// more than one level, and a file with a lambda is a newer one's.
    java_7: bool,
}

/// Whether `node`'s subtree holds a node of one of `kinds`.
fn holds(node: Node, kinds: &[&str]) -> bool {
    kinds.contains(&node.kind()) || named_children(node).any(|child| holds(child, kinds))
}

/// Whether Java 7 types `value` by what surrounds it, which it does for a
/// returned value and not for an argument: a diamond, or a call whose type
/// arguments are left out.
fn java_7_untyped(value: Node, source: &str) -> bool {
    let value = strip_parens(value);
    match value.kind() {
        "method_invocation" => value.child_by_field_name("type_arguments").is_none(),
        "object_creation_expression" => value
            .child_by_field_name("type")
            .is_some_and(|ty| text(ty, source).ends_with("<>")),
        "ternary_expression" => ["consequence", "alternative"].into_iter().any(|arm| {
            value
                .child_by_field_name(arm)
                .is_some_and(|arm| java_7_untyped(arm, source))
        }),
        _ => false,
    }
}

/// The logging packages PIT's `LoggingCallsFilter` knows by default.
const LOGGING_PACKAGES: &[&str] = &[
    "java.util.logging",
    "org.apache.log4j",
    "org.apache.logging.log4j",
    "org.slf4j",
    "org.apache.commons.logging",
    "org.jboss.logging",
];

/// Variables and fields that hold a logger of a framework PIT knows: declared
/// with a type imported from one, or initialised by one's factory. Java's
/// declarations and Kotlin's have kinds of their own, so one walk reads
/// either language.
fn logger_names(root: Node, source: &str) -> BTreeSet<String> {
    let mut imported = BTreeSet::new();
    let mut names = BTreeSet::new();
    fn walk(
        node: Node,
        source: &str,
        imported: &mut BTreeSet<String>,
        names: &mut BTreeSet<String>,
    ) {
        match node.kind() {
            "import_declaration" | "import" => {
                let path = text(node, source)
                    .trim_start_matches("import")
                    .trim()
                    .trim_end_matches(';')
                    .trim()
                    .to_owned();
                if LOGGING_PACKAGES
                    .iter()
                    .any(|package| path.starts_with(&format!("{package}.")))
                {
                    let simple = path.rsplit('.').next().unwrap_or(&path).to_owned();
                    imported.insert(simple);
                }
            }
            "field_declaration" | "local_variable_declaration" => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|ty| text(ty, source).to_owned())
                    .unwrap_or_default();
                let simple = ty.rsplit('.').next().unwrap_or(&ty).to_owned();
                let qualified = LOGGING_PACKAGES.iter().any(|p| ty.starts_with(p));
                if imported.contains(&simple) || qualified {
                    names.extend(
                        named_children(node)
                            .filter(|child| child.kind() == "variable_declarator")
                            .map(|declarator| {
                                let name = declarator
                                    .child_by_field_name("name")
                                    .expect("a declarator's name: the grammar requires it");
                                text(name, source).to_owned()
                            }),
                    );
                }
            }
            "property_declaration" => {
                let declared = text(node, source);
                let logging = imported.iter().any(|name| {
                    declared.contains(&format!(": {name}"))
                        || declared.contains(&format!("{name}."))
                }) || declared.contains("LoggerFactory.getLogger")
                    || declared.contains("LogManager.getLogger");
                if logging
                    && let Some(variable) =
                        named_children(node).find(|child| child.kind() == "variable_declaration")
                {
                    let name = named_children(variable)
                        .next()
                        .expect("a variable's name: the grammar requires it");
                    names.insert(text(name, source).to_owned());
                }
            }
            _ => {}
        }
        for child in named_children(node) {
            walk(child, source, imported, names);
        }
    }
    walk(root, source, &mut imported, &mut names);
    names
}

impl<'a> Enumerator<'a> {
    fn method(&self) -> Option<&Method> {
        self.methods.last()
    }

    fn suppressed(&self) -> bool {
        self.method().is_none_or(|method| method.static_init)
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        for scope in self.scopes.iter().rev() {
            if let Some(var) = scope.get(name) {
                return Some(var);
            }
        }
        for class in self.classes.iter().rev() {
            if let Some(var) = class.fields.get(name) {
                return Some(var);
            }
        }
        None
    }

    fn declare(&mut self, name: &str, var: Var) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_owned(), var);
        }
    }

    fn class_name(&self) -> String {
        let nested = self
            .classes
            .iter()
            .map(|class| class.name.as_str())
            .collect::<Vec<_>>()
            .join("$");
        if self.package.is_empty() {
            nested
        } else {
            format!("{}.{nested}", self.package)
        }
    }

    /// Records a mutant of `node` (or of `range` within the file).
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        mutator: Mutator,
        descriptor: impl Into<String>,
        range: Range,
        replacement: String,
        operator: Option<(String, usize)>,
        placement: Placement,
        key: String,
        lines: (u32, u32),
    ) {
        if self.suppressed() {
            return;
        }
        let method = self.method().expect("not suppressed").name.clone();
        // PIT's line is the compiler's: kotlinc and javac give an operand on
        // a continuation line its statement's first line.
        let (statement_start, statement_end) = self.statement_lines(range);
        let lines = (lines.0.min(statement_start), lines.1);
        let start = position(self.source, range.0);
        let end = position(self.source, range.1);
        self.mutants.push(JvmMutant {
            mutator,
            descriptor: descriptor.into(),
            range,
            start,
            end,
            original: one_line(&self.source[range.0..range.1]),
            replacement: one_line(&replacement),
            operator,
            placement,
            method,
            class: self.class_name(),
            key,
            lines,
            statement_end,
            probe: None,
            deferred: self.deferred.last().copied(),
        });
    }

    fn line(&self, at: usize) -> u32 {
        position(self.source, at).0
    }

    /// The first line of the statement around `range`: the node whose
    /// parent is a block, a body or a switch group.
    fn statement_lines(&self, range: Range) -> (u32, u32) {
        // A range within the file has a node around it, the root at least,
        // and the walk up ends at the root.
        let mut at = self
            .root
            .descendant_for_byte_range(range.0, range.1)
            .unwrap_or(self.root);
        loop {
            match at.parent() {
                Some(parent)
                    if !matches!(
                        parent.kind(),
                        "block"
                            | "statements"
                            | "class_body"
                            | "function_body"
                            | "switch_block"
                            | "switch_block_statement_group"
                            | "switch_rule"
                            | "lambda_literal"
                            | "enum_class_body"
                            | "program"
                            | "source_file"
                    ) =>
                {
                    at = parent;
                }
                _ => return (self.line(at.start_byte()), self.line(at.end_byte())),
            }
        }
    }

    /// The code of `range` with `[from, to)` replaced by `with`.
    fn spliced(&self, range: Range, from: Range, with: &str) -> String {
        format!(
            "{}{}{}",
            &self.source[range.0..from.0],
            with,
            &self.source[from.1..range.1]
        )
    }
}

/// The helper named for a relational operator.
fn compare_helper(operator: &str) -> Option<(&'static str, &'static str)> {
    Some(match operator {
        "<" => ("lt", "<="),
        "<=" => ("le", "<"),
        ">" => ("gt", ">="),
        ">=" => ("ge", ">"),
        _ => return None,
    })
}

/// PIT's `MATH` replacement of an operator, the helper named for it, and its
/// description's words.
fn math_of(operator: &str) -> Option<(&'static str, &'static str)> {
    Some(match operator {
        "+" => ("-", "add"),
        "-" => ("+", "sub"),
        "*" => ("/", "mul"),
        "/" => ("*", "div"),
        "%" => ("*", "rem"),
        "&" | "and" => ("|", "and"),
        "|" | "or" => ("&", "or"),
        "^" | "xor" => ("&", "xor"),
        "<<" | "shl" => (">>", "shl"),
        ">>" | "shr" => ("<<", "shr"),
        ">>>" | "ushr" => ("<<", "ushr"),
        _ => return None,
    })
}

/// The Kotlin infix function for a Java bitwise operator.
fn kotlin_infix(operator: &str) -> &'static str {
    match operator {
        "|" => "or",
        "&" => "and",
        "<<" => "shl",
        ">>" => "shr",
        _ => "",
    }
}

impl Enumerator<'_> {
    // --- Java -------------------------------------------------------------------

    fn java_children(&mut self, node: Node, context: Context) {
        for child in named_children(node) {
            self.java_node(child, context);
        }
    }

    fn java_node(&mut self, node: Node, context: Context) {
        match node.kind() {
            "package_declaration" => {
                self.package = named_children(node)
                    .find(|child| matches!(child.kind(), "scoped_identifier" | "identifier"))
                    .map(|name| text(name, self.source).to_owned())
                    .unwrap_or_default();
            }
            "import_declaration" | "line_comment" | "block_comment" | "annotation"
            | "marker_annotation" => {}
            "class_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "annotation_type_declaration" => self.java_class(node),
            "object_creation_expression" => {
                // An anonymous class is a class of its own, named `Outer$1`.
                named_children(node).for_each(|child| {
                    if child.kind() == "class_body" {
                        let position = self.classes.last().map_or(0, |class| class.lambdas) + 1;
                        let class = Class {
                            name: position.to_string(),
                            ..Class::default()
                        };
                        let outer_methods = std::mem::take(&mut self.methods);
                        let static_init = outer_methods.last().is_some_and(|m| m.static_init);
                        self.classes.push(class);
                        self.java_class_body(child, static_init);
                        self.classes.pop();
                        self.methods = outer_methods;
                    } else {
                        self.java_node(child, Context::Value);
                    }
                });
            }
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration" => self.java_method(node),
            "lambda_expression" => self.java_lambda(node),
            "local_variable_declaration" => self.java_local(node),
            "block" | "switch_block" | "switch_block_statement_group" | "switch_rule" => {
                self.scopes.push(HashMap::new());
                self.java_children(node, Context::Statement);
                self.scopes.pop();
            }
            "expression_statement" => {
                let expression = named_children(node)
                    .next()
                    .expect("a statement's expression: the grammar requires it");
                self.java_call_statement(node, expression, false);
                self.java_node(expression, Context::Statement);
            }
            "return_statement" => {
                if let Some(value) = named_children(node).next() {
                    // A return from a try-with-resources body is the compiler's
                    // after it closes the resources: PIT's filter leaves it.
                    if !in_resource_try(node) {
                        self.java_return(node, value);
                    }
                    self.java_node(value, Context::Value);
                }
            }
            "if_statement" | "while_statement" | "do_statement" => {
                // javac leaves out what a constant condition never runs.
                let constant = node
                    .child_by_field_name("condition")
                    .and_then(|condition| self.java_constant_value(condition));
                named_children(node).for_each(|child| {
                    let dead = match constant {
                        Some(Constant::Bool(false)) => {
                            node.child_by_field_name("consequence") == Some(child)
                                || (node.kind() == "while_statement"
                                    && node.child_by_field_name("body") == Some(child))
                        }
                        Some(Constant::Bool(true)) => {
                            node.child_by_field_name("alternative") == Some(child)
                        }
                        _ => false,
                    };
                    if dead {
                        return;
                    }
                    let is_condition = node.child_by_field_name("condition") == Some(child);
                    self.java_node(
                        child,
                        if is_condition {
                            Context::Condition
                        } else {
                            Context::Statement
                        },
                    );
                });
                if node.kind() == "while_statement" {
                    self.java_loop_counter(node, None);
                }
            }
            "for_statement" => {
                self.scopes.push(HashMap::new());
                let condition = node.child_by_field_name("condition");
                for child in named_children(node) {
                    let context = if Some(child) == condition {
                        Context::Condition
                    } else {
                        Context::Statement
                    };
                    if node
                        .children_by_field_name("update", &mut node.walk())
                        .any(|update| update == child)
                    {
                        self.java_step(child, Context::Statement);
                        self.java_children(child, Context::Value);
                    } else {
                        self.java_node(child, context);
                    }
                }
                self.java_loop_counter(node, condition);
                self.scopes.pop();
            }
            "enhanced_for_statement" => {
                self.scopes.push(HashMap::new());
                let required = "a for-each loop's name and type: the grammar requires them";
                let name = node.child_by_field_name("name").expect(required);
                let ty = node.child_by_field_name("type").expect(required);
                self.declare(
                    text(name, self.source),
                    Var {
                        ty: java_type(text(ty, self.source)),
                        local: true,
                        constant: None,
                    },
                );
                self.java_children(node, Context::Statement);
                self.scopes.pop();
            }
            // PIT's `AssertFilter`: an assertion's code is the compiler's.
            "assert_statement" => {}
            "switch_expression" | "switch_statement" => {
                // A switch on an int, a string or an enum is a table, not a
                // jump PIT negates; only its body is mutated.
                named_children(node).for_each(|child| {
                    if child.kind() == "parenthesized_expression" {
                        self.java_children(child, Context::Value);
                    } else {
                        self.java_node(child, Context::Statement);
                    }
                });
            }
            "switch_label" => {}
            "catch_clause" => {
                self.scopes.push(HashMap::new());
                self.java_children(node, Context::Statement);
                self.scopes.pop();
            }
            "try_with_resources_statement" => {
                self.scopes.push(HashMap::new());
                self.java_children(node, Context::Statement);
                self.scopes.pop();
            }
            "parenthesized_expression" => self.java_node(strip_parens(node), context),
            "binary_expression" => self.java_binary(node, context),
            "unary_expression" => self.java_unary(node),
            "update_expression" => {
                self.java_step(node, context);
                self.java_children(node, Context::Value);
            }
            "assignment_expression" => {
                self.java_assignment(node, context);
            }
            "ternary_expression" => {
                let condition = node.child_by_field_name("condition");
                named_children(node).for_each(|child| {
                    let inner = if Some(child) == condition || context == Context::Condition {
                        Context::Condition
                    } else {
                        Context::Value
                    };
                    self.java_node(child, inner);
                });
            }
            "method_invocation" => {
                self.note_logging(node);
                // A call is never a constant javac folds.
                if context == Context::Condition {
                    self.negate(node);
                }
                self.java_children(node, Context::Value);
            }
            "instanceof_expression" => {
                if context == Context::Condition {
                    self.negate(node);
                }
                self.java_children(node, Context::Value);
            }
            "identifier" | "field_access" | "array_access" | "cast_expression" => {
                if context == Context::Condition && !self.java_constant(node) {
                    self.negate(node);
                }
                self.java_children(node, Context::Value);
            }
            "true" | "false" => {}
            // Every kind `java_type_of` reads as a `boolean` has its arm
            // above, so nothing here is a condition's jump.
            _ => {
                let inner = if matches!(node.kind(), "program" | "class_body" | "interface_body") {
                    Context::Statement
                } else {
                    Context::Value
                };
                self.java_children(node, inner);
            }
        }
    }

    fn java_class(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|name| text(name, self.source).to_owned())
            .unwrap_or_default();
        let outer_methods = std::mem::take(&mut self.methods);
        self.classes.push(Class {
            name,
            ..Class::default()
        });
        // A `class_body`, `enum_body`, `interface_body` or
        // `annotation_type_body`.
        let body = node
            .child_by_field_name("body")
            .expect("a type declaration's body: the grammar requires it");
        self.java_class_body(body, false);
        self.classes.pop();
        self.methods = outer_methods;
    }

    /// A class body: its fields first, so that a method above a field knows
    /// its type, then which private methods its static initialisation
    /// calls, then everything in order.
    /// The anonymous classes of code PIT leaves alone (a static
    /// initializer), walked as the classes they are: their methods run when
    /// they are called, not as the class initialises.
    fn java_anonymous_classes_in(&mut self, node: Node) {
        for child in named_children(node) {
            match child.kind() {
                "object_creation_expression" => {
                    named_children(child).for_each(|part| {
                        if part.kind() == "class_body" {
                            let position = self.classes.last().map_or(0, |class| class.lambdas) + 1;
                            let outer_methods = std::mem::take(&mut self.methods);
                            self.classes.push(Class {
                                name: position.to_string(),
                                ..Class::default()
                            });
                            self.java_class_body(part, false);
                            self.classes.pop();
                            self.methods = outer_methods;
                        } else {
                            self.java_anonymous_classes_in(part);
                        }
                    });
                }
                "lambda_expression" | "class_declaration" | "class_body" => {}
                _ => self.java_anonymous_classes_in(child),
            }
        }
    }

    fn java_class_body(&mut self, body: Node, static_context: bool) {
        // An enum's declarations after its constants are its body's own
        // members (below), not a body of their own.
        let enumeration = body.kind() == "enum_body";
        let mut members = named_children(body).collect::<Vec<_>>();
        if let Some(declarations) = members
            .iter()
            .find(|member| member.kind() == "enum_body_declarations")
            .copied()
        {
            members.extend(named_children(declarations));
        }
        for member in &members {
            if member.kind() == "field_declaration" || member.kind() == "constant_declaration" {
                let modifiers = modifiers_text(*member, self.source);
                // An interface's or annotation type's fields are all
                // `constant_declaration`s.
                let is_final =
                    modifiers.contains("final") || member.kind() == "constant_declaration";
                let ty = member
                    .child_by_field_name("type")
                    .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source)));
                named_children(*member)
                    .filter(|child| child.kind() == "variable_declarator")
                    .for_each(|declarator| {
                        let name = declarator
                            .child_by_field_name("name")
                            .expect("a declarator's name: the grammar requires it");
                        let constant = if is_final {
                            declarator
                                .child_by_field_name("value")
                                .and_then(|value| self.java_constant_value(value))
                                .filter(|_| matches!(ty, Ty::Prim(_) | Ty::Str))
                        } else {
                            None
                        };
                        let name = text(name, self.source).to_owned();
                        self.classes
                            .last_mut()
                            .expect("a class body is walked inside its class")
                            .fields
                            .insert(
                                name,
                                Var {
                                    ty: ty.clone(),
                                    local: false,
                                    constant,
                                },
                            );
                    });
            }
        }
        // PIT's `StaticInitializerInterceptor`: private methods the static
        // initializer calls, and those they call, are initialisation. An
        // enum's constructor is called from it too.
        let private = members
            .iter()
            .filter(|member| {
                matches!(
                    member.kind(),
                    "method_declaration" | "constructor_declaration"
                ) && (modifiers_text(**member, self.source).contains("private")
                    || (enumeration && member.kind() == "constructor_declaration"))
            })
            .map(|member| {
                let name = if member.kind() == "constructor_declaration" {
                    "<init>".to_owned()
                } else {
                    member
                        .child_by_field_name("name")
                        .map(|name| text(name, self.source).to_owned())
                        .unwrap_or_default()
                };
                let arity = member
                    .child_by_field_name("parameters")
                    .map_or(Some(0), java_arity);
                (declaration_key(&name, arity), *member)
            })
            .collect::<Vec<_>>();
        let mut initializing = BTreeSet::new();
        let mut pending = Vec::new();
        let class_name = self
            .classes
            .last()
            .map(|class| class.name.clone())
            .unwrap_or_default();
        for member in &members {
            let is_static_code = match member.kind() {
                "static_initializer" => true,
                "field_declaration" => modifiers_text(*member, self.source).contains("static"),
                "enum_constant" => true,
                _ => false,
            };
            if is_static_code {
                collect_calls_in(*member, self.source, &class_name, &mut pending);
                if enumeration && member.kind() == "enum_constant" {
                    let arguments = member
                        .child_by_field_name("arguments")
                        .map_or(0, |arguments| named_children(arguments).count());
                    pending.push(format!("<init>/{arguments}"));
                }
            }
        }
        while let Some(name) = pending.pop() {
            let bodies = private
                .iter()
                .filter(|(key, _)| calls_declaration(&name, key) && !initializing.contains(key))
                .collect::<Vec<_>>();
            for (key, body) in bodies {
                initializing.insert(key.clone());
                collect_calls_in(*body, self.source, &class_name, &mut pending);
            }
        }
        self.classes
            .last_mut()
            .expect("a class body is walked inside its class")
            .initializing = initializing;
        for member in members {
            match member.kind() {
                "field_declaration" | "constant_declaration" => {
                    let is_static = modifiers_text(member, self.source).contains("static")
                        || member.kind() == "constant_declaration";
                    self.methods.push(Method {
                        name: if is_static { "<clinit>" } else { "<init>" }.to_owned(),
                        returns: None,
                        not_null: false,
                        static_init: is_static || static_context || enumeration,
                        functional_field: is_static
                            && member
                                .child_by_field_name("type")
                                .is_some_and(|ty| names_functional_type(text(ty, self.source))),
                        written_returns: None,
                    });
                    // An enum's instance fields are set in its constructor,
                    // which the static initializer calls.
                    if enumeration
                        && !is_static
                        && !self.classes.last().is_some_and(|class| {
                            class
                                .initializing
                                .iter()
                                .any(|key| key.starts_with("<init>/"))
                        })
                    {
                        self.methods.last_mut().expect("pushed").static_init = false;
                    }
                    self.scopes.push(HashMap::new());
                    named_children(member)
                        .filter(|child| child.kind() == "variable_declarator")
                        .filter_map(|declarator| declarator.child_by_field_name("value"))
                        .for_each(|value| self.java_node(value, Context::Value));
                    self.scopes.pop();
                    self.methods.pop();
                }
                "static_initializer" => {
                    // Not mutated by PIT, but an anonymous class declared in
                    // it is a class of its own, whose methods are.
                    self.java_anonymous_classes_in(member);
                }
                "block" => {
                    // An instance initializer runs in every constructor.
                    self.methods.push(Method {
                        name: "<init>".into(),
                        returns: Some(Ty::Void),
                        not_null: false,
                        static_init: static_context,
                        functional_field: false,
                        written_returns: None,
                    });
                    self.java_node(member, Context::Statement);
                    self.methods.pop();
                }
                "enum_constant" => {
                    // Arguments are evaluated by the static initializer; a
                    // body is an anonymous class of its own.
                    if let Some(body) = member.child_by_field_name("body") {
                        let position = self.classes.last().map_or(0, |class| class.lambdas) + 1;
                        self.classes.push(Class {
                            name: position.to_string(),
                            ..Class::default()
                        });
                        self.java_class_body(body, false);
                        self.classes.pop();
                    }
                }
                "enum_body_declarations" => {}
                _ => self.java_node(member, Context::Statement),
            }
        }
    }

    fn java_method(&mut self, node: Node) {
        let constructor = node.kind() != "method_declaration";
        let name = if constructor {
            "<init>".to_owned()
        } else {
            node.child_by_field_name("name")
                .map(|name| text(name, self.source).to_owned())
                .unwrap_or_default()
        };
        let modifiers = modifiers_text(node, self.source);
        let returns = if constructor {
            Ty::Void
        } else {
            node.child_by_field_name("type")
                .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source)))
        };
        // A type variable returns its bound's erasure: `<M extends Map<K, V>>
        // M` returns a `Map` to PIT.
        let returns = match &returns {
            Ty::Object(name) => {
                let bound = named_children(node)
                    .filter(|child| child.kind() == "type_parameters")
                    .flat_map(named_children)
                    .find(|parameter| {
                        named_children(*parameter)
                            .next()
                            .is_some_and(|first| text(first, self.source) == name)
                    })
                    .map(|parameter| {
                        named_children(parameter)
                            .find(|child| child.kind() == "type_bound")
                            .and_then(|bound| named_children(bound).next())
                            .map_or(Ty::Object("Object".into()), |bound| {
                                java_type(text(bound, self.source))
                            })
                    });
                bound.unwrap_or(returns)
            }
            _ => returns,
        };
        let key = declaration_key(
            &name,
            node.child_by_field_name("parameters")
                .map_or(Some(0), java_arity),
        );
        let initializing = self
            .classes
            .last()
            .is_some_and(|class| class.initializing.contains(&key));
        let generated = modifiers.contains("@Generated")
            || modifiers.contains("@DoNotMutate")
            || modifiers.contains("@CoverageIgnore");
        self.methods.push(Method {
            name,
            returns: Some(returns),
            not_null: modifiers
                .split(|c: char| !c.is_alphanumeric() && c != '@')
                .any(|word| word == "@NotNull")
                || modifiers.contains(".NotNull"),
            static_init: initializing || generated,
            functional_field: false,
            written_returns: (!constructor)
                .then(|| node.child_by_field_name("type"))
                .flatten()
                .map(|ty| without_annotations(text(ty, self.source))),
        });
        self.scopes.push(HashMap::new());
        if let Some(parameters) = node.child_by_field_name("parameters") {
            self.java_parameters(parameters);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.java_node(body, Context::Statement);
        }
        self.scopes.pop();
        self.methods.pop();
    }

    fn java_parameters(&mut self, parameters: Node) {
        for parameter in named_children(parameters) {
            if !matches!(parameter.kind(), "formal_parameter" | "spread_parameter") {
                if parameter.kind() == "identifier" {
                    self.declare(
                        text(parameter, self.source),
                        Var {
                            ty: Ty::Unknown,
                            local: true,
                            constant: None,
                        },
                    );
                }
                continue;
            }
            let ty = parameter
                .child_by_field_name("type")
                .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source)));
            let name = parameter.child_by_field_name("name").or_else(|| {
                named_children(parameter)
                    .filter(|child| child.kind() == "variable_declarator")
                    .find_map(|declarator| declarator.child_by_field_name("name"))
            });
            let name = name.expect("a parameter's name: the grammar requires it");
            let ty = if parameter.kind() == "spread_parameter" {
                Ty::Object("[]".into())
            } else {
                ty
            };
            self.declare(
                text(name, self.source),
                Var {
                    ty,
                    local: true,
                    constant: None,
                },
            );
        }
    }

    fn java_lambda(&mut self, node: Node) {
        let enclosing = self
            .method()
            .map(|method| method.name.clone())
            .unwrap_or_default();
        // A lambda a static field of a functional type keeps runs when it is
        // called, not as the class initialises: PIT mutates it.
        let functional = self.method().is_some_and(|method| method.functional_field);
        let static_init = self.suppressed() && !functional;
        let enclosing = match enclosing.as_str() {
            "<init>" => "new".to_owned(),
            "<clinit>" => "static".to_owned(),
            other => other.to_owned(),
        };
        let returns = self.java_lambda_returns(node);
        self.methods.push(Method {
            name: format!("lambda${enclosing}$"),
            returns,
            not_null: false,
            static_init,
            functional_field: false,
            written_returns: None,
        });
        self.scopes.push(HashMap::new());
        let parameters = node
            .child_by_field_name("parameters")
            .expect("a lambda's parameters: the grammar requires them");
        match parameters.kind() {
            "identifier" => self.declare(
                text(parameters, self.source),
                Var {
                    ty: Ty::Unknown,
                    local: true,
                    constant: None,
                },
            ),
            _ => self.java_parameters(parameters),
        }
        let body = node
            .child_by_field_name("body")
            .expect("a lambda's body: the grammar requires it");
        if body.kind() == "block" {
            self.java_node(body, Context::Statement);
        } else {
            self.deferred.push((node.start_byte(), node.end_byte()));
            // An expression body is the lambda's return value, or, in a
            // lambda that returns nothing, its statement.
            let returns = self.method().and_then(|method| method.returns.clone());
            if returns == Some(Ty::Void) {
                self.java_call_statement(body, body, true);
                self.java_node(body, Context::Statement);
            } else {
                if returns.is_none() {
                    // Passed where its type is not known (a constructor,
                    // a cast, a returned value): a body calling a method
                    // known to return nothing makes it return nothing.
                    self.java_call_statement(body, body, true);
                }
                self.java_return(body, body);
                self.java_node(body, Context::Value);
            }
            self.deferred.pop();
        }
        self.scopes.pop();
        self.methods.pop();
    }

    /// What a lambda returns, from the method it is passed to or the type it
    /// is assigned to: what javac declares its synthetic method to return.
    fn java_lambda_returns(&self, node: Node) -> Option<Ty> {
        let parent = node.parent().expect("a lambda is inside something");
        let body_ty = || {
            node.child_by_field_name("body")
                .filter(|body| body.kind() != "block")
                .map(|body| self.java_type_of(body))
        };
        match parent.kind() {
            "argument_list" => {
                let call = parent.parent().expect("an argument list is a call's");
                let name = call
                    .child_by_field_name("name")
                    .map(|name| text(name, self.source))?;
                // A project method says what it takes; the JDK's are known.
                let arguments = named_children(parent).collect::<Vec<_>>();
                let position = arguments
                    .iter()
                    .position(|argument| *argument == node)
                    .expect("the lambda is one of its argument list's arguments");
                match self.index.parameter_type(name, arguments.len(), position) {
                    Some(declared) => functional_type_return(declared, body_ty),
                    None => functional_return(name, body_ty),
                }
            }
            "variable_declarator" => {
                // A local's, a field's or a constant's declarator: each
                // declaration writes its type.
                let declaration = parent.parent().expect("a declarator is a declaration's");
                let ty = declaration
                    .child_by_field_name("type")
                    .expect("a declaration's type: the grammar requires it");
                functional_type_return(text(ty, self.source), body_ty)
            }
            _ => None,
        }
    }

    fn java_local(&mut self, node: Node) {
        let declared = node
            .child_by_field_name("type")
            .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source)));
        let is_final = modifiers_text(node, self.source).contains("final");
        named_children(node).for_each(|child| {
            if child.kind() != "variable_declarator" {
                self.java_node(child, Context::Value);
                return;
            }
            let value = child.child_by_field_name("value");
            if let Some(value) = value {
                self.java_node(value, Context::Value);
            }
            let name = child
                .child_by_field_name("name")
                .expect("a declarator's name: the grammar requires it");
            let ty = if declared == Ty::Unknown {
                value.map_or(Ty::Unknown, |value| self.java_type_of(value))
            } else {
                declared.clone()
            };
            let constant = if is_final && matches!(ty, Ty::Prim(_) | Ty::Str) {
                value.and_then(|value| self.java_constant_value(value))
            } else {
                None
            };
            let ty = if child.child_by_field_name("dimensions").is_some() {
                Ty::Object("[]".into())
            } else {
                ty
            };
            self.declare(
                text(name, self.source),
                Var {
                    ty,
                    local: true,
                    constant,
                },
            );
        });
    }

    /// A call statement: PIT's `VOID_METHOD_CALLS` removes a call to a method
    /// that returns nothing. A constructor's `super(...)` is not one.
    fn java_call_statement(&mut self, statement: Node, expression: Node, lambda: bool) {
        if expression.kind() != "method_invocation" {
            return;
        }
        let name = expression
            .child_by_field_name("name")
            .map(|name| text(name, self.source).to_owned())
            .expect("a call's name: the grammar requires it");
        let arguments = expression
            .child_by_field_name("arguments")
            .map_or(0, |arguments| named_children(arguments).count());
        let receiver = match expression.child_by_field_name("object") {
            None => self.classes.last().map(|class| class.name.clone()),
            Some(object) if text(object, self.source) == "this" => {
                self.classes.last().map(|class| class.name.clone())
            }
            Some(object) => match self.java_type_of(object) {
                Ty::Object(name) => Some(name),
                Ty::Str => Some("Str".to_owned()),
                _ => {
                    // A class's own name: a static call.
                    let named = text(object, self.source);
                    self.index.classes.contains(named).then(|| named.to_owned())
                }
            },
        };
        if self.index.void_call(&name, arguments, receiver.as_deref()) != Some(true) {
            return;
        }
        let range = (statement.start_byte(), statement.end_byte());
        let lines = (self.line(range.0), self.line(range.1));
        self.push(
            Mutator::VoidMethodCall,
            "removed",
            range,
            String::new(),
            None,
            Placement {
                span: range,
                holes: vec![range],
                form: Form::RemoveCall { lambda },
                layer: 0,
            },
            name,
            lines,
        );
    }

    fn note_logging(&mut self, call: Node) {
        let Some(object) = call.child_by_field_name("object") else {
            return;
        };
        let receiver = text(object, self.source);
        let simple = receiver.rsplit('.').next().unwrap_or(receiver);
        if self.loggers.contains(simple)
            || matches!(receiver, "LoggerFactory" | "LogManager" | "LogFactory")
        {
            let line = call
                .child_by_field_name("name")
                .map_or(self.line(call.start_byte()), |name| {
                    self.line(name.start_byte())
                });
            self.logging_lines.insert(line);
        }
    }

    /// A value returned from the method in `self.method()`: the return
    /// mutants PIT makes for its type.
    fn java_return(&mut self, statement: Node, value: Node) {
        let Some(method) = self.method() else {
            return;
        };
        let Some(returns) = method.returns.clone() else {
            return;
        };
        let not_null = method.not_null;
        let value = strip_parens(value);
        let tail = self.java_tail(value);
        let range = (value.start_byte(), value.end_byte());
        let lines = (
            self.line(statement.start_byte()),
            self.line(statement.end_byte()),
        );
        let mut replacements = Vec::new();
        match &returns {
            Ty::Void | Ty::Unknown => {}
            Ty::Prim(Prim::Boolean) => {
                if tail != Tail::One {
                    replacements.push(ReturnValue::True);
                }
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::False);
                }
            }
            Ty::Boxed(Prim::Boolean) => {
                if tail != Tail::One {
                    replacements.push(ReturnValue::BoxedTrue);
                }
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::BoxedFalse);
                }
            }
            Ty::Prim(prim) => {
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::Zero(*prim));
                }
            }
            other => {
                if let Some(empty) = empty_value(other, self.language) {
                    if tail != Tail::Empty
                        && !(matches!(empty, ReturnValue::BoxedZero(_)) && tail == Tail::Zero)
                    {
                        replacements.push(empty);
                    }
                } else if tail != Tail::Null && !not_null {
                    replacements.push(ReturnValue::Null);
                }
            }
        }
        let witness = method.written_returns.clone();
        let method_name = method.name.clone();
        let result = match &returns {
            Ty::Prim(prim @ (Prim::Byte | Prim::Short | Prim::Char)) => Some(prim.java()),
            _ => None,
        };
        let cast = match (&returns, &witness) {
            // `Byte f() { return 5; }`: a constant is narrowed where it is
            // returned, and not where a method takes it.
            (Ty::Boxed(prim @ (Prim::Byte | Prim::Short | Prim::Char)), _)
                if matches!(self.java_type_of(value), Ty::Prim(_)) =>
            {
                Some(format!("({})", prim.java()))
            }
            (Ty::Prim(_), _) => None,
            (_, Some(written)) if self.java_7 && java_7_untyped(value, self.source) => {
                Some(format!("({written}) (Object)"))
            }
            _ => None,
        };
        let helper = named_helper("wr", &returns, witness.as_deref(), self.language);
        let probe = return_probe(value, &helper, result, cast.as_deref());
        let before = self.mutants.len();
        for value_replacement in replacements {
            self.push(
                value_replacement.mutator(),
                value_replacement.descriptor(),
                range,
                value_replacement.shown(self.language).to_owned(),
                None,
                Placement {
                    span: range,
                    holes: vec![range],
                    form: Form::Return {
                        value: value_replacement,
                        witness: witness.clone(),
                        cast: cast.clone(),
                    },
                    layer: 0,
                },
                method_name.clone(),
                lines,
            );
        }
        // One probe serves every return mutant of the value (Kotlin's
        // returns are `kotlin_return`'s). None where a constant the source
        // only names (`Byte f() { return LIMIT; }`) may have to be narrowed,
        // as no method takes it for one.
        let narrowed = matches!(&returns, Ty::Boxed(Prim::Byte | Prim::Short | Prim::Char))
            && cast.is_none()
            && matches!(value.kind(), "identifier" | "field_access")
            && !matches!(self.java_type_of(value), Ty::Boxed(_));
        if let Some(first) = self.mutants.get_mut(before)
            && !narrowed
        {
            first.probe = Some(probe);
        }
    }

    /// The constant javac leaves on the stack last for a returned
    /// expression, where it is one PIT's equivalence filter reads: `return
    /// a < b` ends `iconst_0`, as `return false` does.
    fn java_tail(&self, value: Node) -> Tail {
        let value = strip_parens(value);
        match value.kind() {
            "ternary_expression" => value
                .child_by_field_name("alternative")
                .map_or(Tail::Other, |alternative| self.java_tail(alternative)),
            "binary_expression" => {
                let operator = binary_operator(value, self.source);
                if matches!(
                    operator.as_str(),
                    "<" | "<=" | ">" | ">=" | "==" | "!=" | "&&" | "||"
                ) {
                    if self.java_constant(value) {
                        return match self.java_constant_value(value) {
                            Some(Constant::Bool(true)) => Tail::One,
                            _ => Tail::Zero,
                        };
                    }
                    return Tail::Zero;
                }
                self.constant_tail(value)
            }
            "unary_expression"
                if value
                    .child_by_field_name("operator")
                    .is_some_and(|op| text(op, self.source) == "!") =>
            {
                if self.java_constant(value) {
                    return self.constant_tail(value);
                }
                Tail::Zero
            }
            "null_literal" => Tail::Null,
            "field_access" if one_line(text(value, self.source)) == "Boolean.FALSE" => Tail::Zero,
            "field_access" if one_line(text(value, self.source)) == "Boolean.TRUE" => Tail::One,
            "string_literal" if text(value, self.source) == "\"\"" => Tail::Empty,
            "method_invocation" => {
                let call = text(value, self.source)
                    .split_whitespace()
                    .collect::<String>();
                if [
                    "Collections.emptyList()",
                    "Collections.emptySet()",
                    "Collections.emptyMap()",
                    "Optional.empty()",
                    "Stream.empty()",
                    "List.of()",
                    "Set.of()",
                    "Map.of()",
                ]
                .iter()
                .any(|empty| call.ends_with(empty))
                {
                    Tail::Empty
                } else {
                    Tail::Other
                }
            }
            _ => self.constant_tail(value),
        }
    }

    fn constant_tail(&self, value: Node) -> Tail {
        match self.java_constant_value(value) {
            Some(Constant::Number(0.0)) => Tail::Zero,
            Some(Constant::Number(1.0)) => Tail::One,
            Some(Constant::Bool(false)) => Tail::Zero,
            Some(Constant::Bool(true)) => Tail::One,
            _ => Tail::Other,
        }
    }

    fn java_binary(&mut self, node: Node, context: Context) {
        let operator = binary_operator(node, self.source);
        let required = "a binary expression's operands: the grammar requires them";
        let left = node.child_by_field_name("left").expect(required);
        let right = node.child_by_field_name("right").expect(required);
        match operator.as_str() {
            "&&" | "||" => {
                // Short-circuit operators are jumps on their operands, as a
                // condition or as a value.
                self.java_node(left, Context::Condition);
                self.java_node(right, Context::Condition);
            }
            "<" | "<=" | ">" | ">=" | "==" | "!=" => {
                if !self.java_constant(node) {
                    if let Some((helper, to)) = compare_helper(&operator) {
                        self.boundary(node, left, right, &operator, helper, to);
                    }
                    self.negate(node);
                }
                self.java_node(left, Context::Value);
                self.java_node(right, Context::Value);
            }
            _ => {
                let (to, helper) = math_of(&operator)
                    .expect("every other binary operator is arithmetic or bitwise");
                if !self.java_constant(node) && !self.java_concatenates(node, &operator) {
                    self.arith(node, left, right, &operator, to, helper);
                }
                // In a condition the operator is `&`, `|` or `^`: javac
                // takes no other arithmetic as a boolean.
                if context == Context::Condition && !self.java_constant(node) {
                    // A non-short-circuit operator is a value jumped on.
                    self.negate(node);
                }
                self.java_node(left, Context::Value);
                self.java_node(right, Context::Value);
            }
        }
    }

    /// Whether `+` here is string concatenation, which javac compiles to no
    /// arithmetic at all.
    fn java_concatenates(&self, node: Node, operator: &str) -> bool {
        if operator != "+" {
            return false;
        }
        let ty = self.java_type_of(node);
        ty == Ty::Str
    }

    fn java_unary(&mut self, node: Node) {
        let operator = node
            .child_by_field_name("operator")
            .map(|op| text(op, self.source).to_owned())
            .unwrap_or_default();
        let operand = node
            .child_by_field_name("operand")
            .expect("a unary expression's operand: the grammar requires it");
        match operator.as_str() {
            "!" => {
                // `!x` is a jump on `x`, inverted: one jump, PIT's to negate.
                self.java_node(operand, Context::Condition);
            }
            // A number is never a condition javac accepts.
            "-" => {
                if !self.java_constant(node) {
                    self.invert(node, operand);
                }
                self.java_node(operand, Context::Value);
            }
            _ => self.java_node(operand, Context::Value),
        }
    }

    fn java_assignment(&mut self, node: Node, context: Context) {
        let operator = node
            .child_by_field_name("operator")
            .map(|op| text(op, self.source).to_owned())
            .unwrap_or_default();
        let required = "an assignment's sides: the grammar requires them";
        let left = node.child_by_field_name("left").expect(required);
        let right = node.child_by_field_name("right").expect(required);
        if operator != "=" {
            self.java_compound(node, left, right, &operator, context);
        }
        if context == Context::Condition {
            self.negate(node);
        }
        self.java_node(left, Context::Value);
        self.java_node(right, Context::Value);
    }

    /// `x op= y`: an `IINC` on a local `int` by a constant (Increments),
    /// arithmetic otherwise (Math).
    fn java_compound(
        &mut self,
        node: Node,
        left: Node,
        right: Node,
        operator: &str,
        context: Context,
    ) {
        let base = operator.trim_end_matches('=');
        let target = self.java_type_of(left);
        // `+=` on a reference is a string concatenation.
        if base == "+" && target.known_reference() {
            return;
        }
        let local_int = self.local_int(left);
        let step = match self.language {
            JvmLanguage::Java => self.java_constant_value(right),
            JvmLanguage::Kotlin => self.kotlin_constant_value(right),
        };
        let range = (node.start_byte(), node.end_byte());
        let operator_range = node
            .child_by_field_name("operator")
            .map(|op| (op.start_byte(), op.end_byte()))
            .unwrap_or((left.end_byte(), right.start_byte()));
        let lines = (self.line(range.0), self.line(range.1));
        if local_int
            && matches!(base, "+" | "-")
            && let Some(Constant::Number(value)) = step
            && value.fract() == 0.0
            && (-32768.0..=32767.0).contains(&if base == "-" { -value } else { value })
        {
            let to = if base == "+" { "-=" } else { "+=" };
            let delta = if base == "+" { value } else { -value };
            let replacement = self.spliced(range, operator_range, to);
            let statement = context == Context::Statement;
            self.push(
                Mutator::Increments,
                to,
                range,
                replacement,
                Some((operator.to_owned(), operator_range.0 - range.0)),
                Placement {
                    span: range,
                    holes: vec![
                        (left.start_byte(), left.end_byte()),
                        (right.start_byte(), right.end_byte()),
                    ],
                    form: if statement {
                        Form::StepBy {
                            operator: if base == "+" { "+=" } else { "-=" },
                        }
                    } else {
                        Form::Compound {
                            from: if base == "+" { "+=" } else { "-=" },
                            to,
                            stands: Stands::of(node, context),
                        }
                    },
                    layer: 2,
                },
                format!("{}", delta as i64),
                lines,
            );
            return;
        }
        // Every compound assignment Java and Kotlin write, with PIT's
        // `MATH` replacement of its operator.
        const COMPOUND: [(&str, &str); 11] = [
            ("+=", "-="),
            ("-=", "+="),
            ("*=", "/="),
            ("/=", "*="),
            ("%=", "*="),
            ("&=", "|="),
            ("|=", "&="),
            ("^=", "&="),
            ("<<=", ">>="),
            (">>=", "<<="),
            (">>>=", "<<="),
        ];
        let (from_operator, to_operator) = COMPOUND
            .into_iter()
            .find(|(from, _)| *from == operator)
            .expect("a compound assignment's operator is one of the language's");
        let to = to_operator.trim_end_matches('=');
        let replacement = self.spliced(range, operator_range, to_operator);
        self.push(
            Mutator::Math,
            to_operator,
            range,
            replacement,
            Some((operator.to_owned(), operator_range.0 - range.0)),
            Placement {
                span: range,
                holes: vec![
                    (left.start_byte(), left.end_byte()),
                    (right.start_byte(), right.end_byte()),
                ],
                form: Form::Compound {
                    from: from_operator,
                    to: to_operator,
                    stands: Stands::of(node, context),
                },
                layer: 2,
            },
            format!("{base}>{to}"),
            lines,
        );
    }

    /// Whether `node` names a local `int`: what javac increments with `IINC`.
    fn local_int(&self, node: Node) -> bool {
        let node = strip_parens(node);
        node.kind() == "identifier"
            && self
                .lookup(text(node, self.source))
                .is_some_and(|var| var.local && var.ty == Ty::Prim(Prim::Int))
    }

    /// `x++`, `--x` and the like: Increments on a local `int`, Math anywhere
    /// else. A `for` loop's update is a statement.
    fn java_step(&mut self, node: Node, context: Context) {
        if node.kind() != "update_expression" {
            // Only a `for` update is walked here as anything else.
            if node.kind() == "assignment_expression" {
                // A compound assignment in a `for` update is walked with
                // the others; it is a statement.
                let operator = node
                    .child_by_field_name("operator")
                    .map(|op| text(op, self.source).to_owned())
                    .unwrap_or_default();
                if operator != "=" {
                    let required = "an assignment's sides: the grammar requires them";
                    let left = node.child_by_field_name("left").expect(required);
                    let right = node.child_by_field_name("right").expect(required);
                    self.java_compound(node, left, right, &operator, Context::Statement);
                }
            }
            return;
        }
        let text_of = text(node, self.source);
        let prefix = text_of.starts_with("++") || text_of.starts_with("--");
        let increment = text_of.contains("++");
        let target = named_children(node)
            .next()
            .expect("an update's target: the grammar requires it");
        self.step(node, target, prefix, increment, context);
    }

    fn step(&mut self, node: Node, target: Node, prefix: bool, increment: bool, context: Context) {
        let range = (node.start_byte(), node.end_byte());
        let local_int = self.local_int(target);
        let (from, to): (&'static str, &'static str) = if increment {
            ("++", "--")
        } else {
            ("--", "++")
        };
        let operator_at = if prefix {
            0
        } else {
            target.end_byte() - range.0
        };
        let replacement = if prefix {
            format!("{to}{}", text(target, self.source))
        } else {
            format!("{}{to}", text(target, self.source))
        };
        let lines = (self.line(range.0), self.line(range.1));
        let (mutator, key) = if local_int {
            (
                Mutator::Increments,
                if increment { "1" } else { "-1" }.to_owned(),
            )
        } else {
            (
                Mutator::Math,
                if increment { "+>-" } else { "->+" }.to_owned(),
            )
        };
        self.push(
            mutator,
            to,
            range,
            replacement,
            Some((from.to_owned(), operator_at)),
            Placement {
                span: range,
                holes: vec![(target.start_byte(), target.end_byte())],
                form: Form::Step {
                    from,
                    to,
                    prefix,
                    stands: Stands::of(node, context),
                },
                layer: 2,
            },
            key,
            lines,
        );
    }

    /// PIT's `AvoidForLoopCounterFilter`: a loop whose condition starts by
    /// reading a local and whose last update (or body statement, for a
    /// `while`) increments it with `IINC` keeps that increment unmutated.
    fn java_loop_counter(&mut self, node: Node, condition: Option<Node>) {
        let condition = condition.or_else(|| node.child_by_field_name("condition"));
        let Some(condition) = condition else {
            return;
        };
        let Some(counter) = first_read(condition, self.source) else {
            return;
        };
        let last = if node.kind() == "for_statement" {
            node.children_by_field_name("update", &mut node.walk())
                .last()
        } else {
            node.child_by_field_name("body").and_then(|body| {
                if body.kind() == "block" {
                    named_children(body).last().and_then(|statement| {
                        (statement.kind() == "expression_statement")
                            .then(|| named_children(statement).next())
                            .flatten()
                    })
                } else if body.kind() == "expression_statement" {
                    named_children(body).next()
                } else {
                    None
                }
            })
        };
        let Some(last) = last else {
            return;
        };
        let target = match last.kind() {
            "update_expression" => named_children(last).next(),
            "assignment_expression" => last.child_by_field_name("left"),
            _ => None,
        };
        if target.is_some_and(|target| text(target, self.source) == counter) {
            let range = (last.start_byte(), last.end_byte());
            self.mutants
                .retain(|mutant| !(mutant.mutator == Mutator::Increments && mutant.range == range));
        }
    }

    // --- Mutants -----------------------------------------------------------------

    fn negate(&mut self, node: Node) {
        let node = strip_parens(node);
        let range = (node.start_byte(), node.end_byte());
        let lines = (self.line(range.0), self.line(range.1));
        let replacement = format!("!({})", &self.source[range.0..range.1]);
        let (value_end, bound) = java_binding(node, self.source).unzip();
        let known = match self.language {
            JvmLanguage::Java => None,
            JvmLanguage::Kotlin => kotlin_conditions::not_null(node, self.source, &self.names),
        };
        let holes = match value_end {
            Some(end) => vec![(range.0, end), (end, range.1)],
            None => vec![range],
        };
        self.push(
            Mutator::NegateConditionals,
            "negated",
            range,
            replacement,
            None,
            Placement {
                span: range,
                holes,
                form: Form::Negate { bound, known },
                layer: 1,
            },
            String::new(),
            lines,
        );
    }

    fn boundary(
        &mut self,
        node: Node,
        left: Node,
        right: Node,
        operator: &str,
        helper: &'static str,
        to: &'static str,
    ) {
        let range = (node.start_byte(), node.end_byte());
        let operator_range = operator_range(node, left);
        let replacement = self.spliced(range, operator_range, to);
        let lines = (self.line(range.0), self.line(range.1));
        let before = self.mutants.len();
        let probe = self.binary_probe_safe(left, right, operator).then(|| {
            binary_probe(
                ProbeKind::Compare,
                &format!("w{helper}"),
                range,
                left,
                operator_range,
                right,
            )
        });
        self.push(
            Mutator::ConditionalsBoundary,
            to,
            range,
            replacement,
            Some((operator.to_owned(), operator_range.0 - range.0)),
            Placement {
                span: range,
                holes: vec![
                    (left.start_byte(), left.end_byte()),
                    (right.start_byte(), right.end_byte()),
                ],
                form: Form::Compare(helper),
                layer: 2,
            },
            String::new(),
            lines,
        );
        self.attach(before, probe);
    }

    fn arith(
        &mut self,
        node: Node,
        left: Node,
        right: Node,
        operator: &str,
        to: &'static str,
        helper: &'static str,
    ) {
        let range = (node.start_byte(), node.end_byte());
        let operator_range = operator_range(node, left);
        // Kotlin writes a bitwise operator only as its infix function.
        let written_to = if self.language == JvmLanguage::Kotlin && !kotlin_infix(to).is_empty() {
            kotlin_infix(to)
        } else {
            to
        };
        let replacement = self.spliced(range, operator_range, written_to);
        let lines = (self.line(range.0), self.line(range.1));
        let before = self.mutants.len();
        let probe = self.binary_probe_safe(left, right, operator).then(|| {
            binary_probe(
                ProbeKind::Operation,
                &format!("w{helper}"),
                range,
                left,
                operator_range,
                right,
            )
        });
        let from = match operator {
            "and" => "&",
            "or" => "|",
            "xor" => "^",
            "shl" => "<<",
            "shr" => ">>",
            "ushr" => ">>>",
            other => other,
        };
        self.push(
            Mutator::Math,
            written_to,
            range,
            replacement,
            Some((operator.to_owned(), operator_range.0 - range.0)),
            Placement {
                span: range,
                holes: vec![
                    (left.start_byte(), left.end_byte()),
                    (right.start_byte(), right.end_byte()),
                ],
                form: Form::Arith(helper),
                layer: 2,
            },
            format!("{from}>{to}"),
            lines,
        );
        self.attach(before, probe);
    }

    /// Gives the mutant `push` just added its probe.
    fn attach(&mut self, before: usize, probe: Option<ValueProbe>) {
        if let Some(mutant) = self.mutants.get_mut(before) {
            mutant.probe = probe;
        }
    }

    /// Whether a probe call in place of this operator compiles exactly
    /// where the operator did: Java's operators other than `+` take only
    /// numbers (and booleans, which the helpers take too); a `+` and every
    /// Kotlin operator only where both operands' types are known primitives
    /// the helpers take, the same type in Kotlin, which does not widen.
    fn binary_probe_safe(&self, left: Node, right: Node, operator: &str) -> bool {
        match self.language {
            JvmLanguage::Java => {
                operator != "+"
                    || [left, right].iter().all(|side| {
                        self.java_type_of(*side)
                            .prim()
                            .is_some_and(|prim| prim.numeric())
                    })
            }
            JvmLanguage::Kotlin => {
                if ends_in_braced_branch(right) {
                    return false;
                }
                let (Ty::Prim(a), Ty::Prim(b)) =
                    (self.kotlin_type_of(left), self.kotlin_type_of(right))
                else {
                    return false;
                };
                let shift = matches!(operator, "shl" | "shr" | "ushr");
                let logical = matches!(operator, "and" | "or" | "xor");
                let wide = matches!(a, Prim::Int | Prim::Long | Prim::Float | Prim::Double);
                if shift {
                    matches!(a, Prim::Int | Prim::Long) && b == Prim::Int
                } else if logical {
                    a == b && matches!(a, Prim::Int | Prim::Long | Prim::Boolean)
                } else {
                    a == b && wide
                }
            }
        }
    }

    fn invert(&mut self, node: Node, operand: Node) {
        let range = (node.start_byte(), node.end_byte());
        let lines = (self.line(range.0), self.line(range.1));
        let before = self.mutants.len();
        let safe = match self.language {
            JvmLanguage::Java => true,
            JvmLanguage::Kotlin => {
                !ends_in_braced_branch(operand)
                    && matches!(
                        self.kotlin_type_of(operand),
                        Ty::Prim(Prim::Int | Prim::Long | Prim::Float | Prim::Double)
                    )
            }
        };
        let minus = (range.0, operand.start_byte());
        let probe = safe.then(|| ValueProbe {
            kind: ProbeKind::Operation,
            span: range,
            edits: vec![
                (
                    minus.0,
                    opening_rank(range),
                    format!("{PROBES}.wneg(\u{2}, /* "),
                ),
                (minus.1, 10, " */".to_owned()),
                (operand.end_byte(), 10, ")".to_owned()),
            ],
        });
        self.push(
            Mutator::InvertNegs,
            "removed",
            range,
            text(operand, self.source).to_owned(),
            Some(("-".to_owned(), 0)),
            Placement {
                span: range,
                holes: vec![(operand.start_byte(), operand.end_byte())],
                form: Form::Invert,
                layer: 2,
            },
            String::new(),
            lines,
        );
        self.attach(before, probe);
    }
}

/// Whether a statement is in the body of a try-with-resources.
fn in_resource_try(node: Node) -> bool {
    let mut current = node;
    loop {
        let Some(parent) = current.parent() else {
            return false;
        };
        match parent.kind() {
            "try_with_resources_statement" => {
                return parent.child_by_field_name("body") == Some(current);
            }
            "lambda_expression" | "method_declaration" | "class_body" => return false,
            _ => current = parent,
        }
    }
}

/// Whether a type as written names one of the JDK's functional interfaces,
/// anywhere among its arguments: PIT's `StaticInitializerInterceptor` leaves
/// a lambda stored in such a field to be mutated.
fn names_functional_type(ty: &str) -> bool {
    ty.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| {
            matches!(word, "Runnable" | "Callable" | "Comparator")
                || ["Function", "Supplier", "Consumer", "Predicate", "Operator"]
                    .iter()
                    .any(|suffix| word.ends_with(suffix))
        })
}

/// A type as written without its annotations: a type argument may not
/// carry a declaration annotation (`@Nullable String`).
fn without_annotations(ty: &str) -> String {
    let mut out = String::new();
    let mut chars = ty.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '@' {
            // The name, then any arguments in parentheses.
            while chars
                .peek()
                .is_some_and(|c| c.is_alphanumeric() || *c == '.' || *c == '_')
            {
                chars.next();
            }
            if chars.next_if_eq(&'(').is_some() {
                let mut depth = 1;
                for c in chars.by_ref() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A Kotlin function's return type as written, where it is.
fn kotlin_written_return(node: Node, source: &str) -> Option<String> {
    let mut after_parameters = false;
    children(node)
        .find_map(|child| match child.kind() {
            "function_value_parameters" => {
                after_parameters = true;
                None
            }
            "function_body" => Some(None),
            kind if after_parameters
                && matches!(
                    kind,
                    "user_type" | "nullable_type" | "function_type" | "parenthesized_type"
                ) =>
            {
                Some(Some(text(child, source).to_owned()))
            }
            _ => None,
        })
        .flatten()
}

/// A probe in place of a binary operator: `helper(slot, left /* op */,
/// right)`, the operator kept in a comment so that nothing is taken out of the
/// source and the probe composes with the coverage probes' insertions. Kotlin
/// nests comments, and reads `/*/` as the start of two.
fn binary_probe(
    kind: ProbeKind,
    helper: &str,
    range: Range,
    left: Node,
    operator: Range,
    right: Node,
) -> ValueProbe {
    ValueProbe {
        kind,
        span: range,
        edits: vec![
            (
                left.start_byte(),
                opening_rank(range),
                format!("{PROBES}.{helper}(\u{2}, "),
            ),
            (operator.0, opening_rank(range), "/* ".to_owned()),
            (operator.1, 10, " */,".to_owned()),
            (right.end_byte(), 10, ")".to_owned()),
        ],
    }
}

/// The helper that takes a returned value: the one named for the type, where
/// the source writes it (`wrJ` for a `Long`). A value may have its type from
/// where it goes (`5` of a `Long`, `Json.decodeFromString(text)`), and one
/// helper's parameter gives it that type where overloads leave it open. Where
/// no type is written the value has its own, and the overload of it is the
/// helper. So has Java's of a `byte`, `short` or `char`, which takes no `int`
/// constant as an argument, and of a reference.
pub fn named_helper(
    helper: &str,
    returns: &Ty,
    written: Option<&str>,
    language: JvmLanguage,
) -> String {
    let name = match (written, returns, language) {
        (None, ..) | (_, Ty::Prim(Prim::Byte | Prim::Short | Prim::Char), JvmLanguage::Java) => {
            None
        }
        (_, Ty::Prim(prim), _) => Some(prim.letter()),
        (_, _, JvmLanguage::Kotlin) => Some('L'),
        (_, _, JvmLanguage::Java) => None,
    };
    helper.chars().chain(name).collect()
}

/// A probe around a returned value: outside every coverage wrapper of it.
/// `result` is the type the helper's result is cast to, `cast` what the
/// value is cast to for the helper to take it.
fn return_probe(value: Node, helper: &str, result: Option<&str>, cast: Option<&str>) -> ValueProbe {
    let range = (value.start_byte(), value.end_byte());
    let (open, close) = match (result, cast) {
        (Some(result), _) => (
            format!("(({result}) {PROBES}.{helper}(\u{2}, "),
            "))".to_owned(),
        ),
        (None, Some(cast)) => (
            format!("{PROBES}.{helper}(\u{2}, {cast} ("),
            "))".to_owned(),
        ),
        (None, None) => (format!("{PROBES}.{helper}(\u{2}, "), ")".to_owned()),
    };
    ValueProbe {
        kind: ProbeKind::Return,
        span: range,
        edits: vec![(range.0, 1, open), (range.1, RETURN_CLOSING_RANK, close)],
    }
}

/// How a returned value ends, as javac lays it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// `iconst_0` (or a long, float or double zero): `false`, `0`, a
    /// comparison or `&&` compiled to jumps.
    Zero,
    /// `iconst_1`: `true`, `1`.
    One,
    Null,
    /// An empty value PIT's filter knows: `""`, `Collections.emptyList()`.
    Empty,
    Other,
}

fn binary_operator(node: Node, source: &str) -> String {
    node.child_by_field_name("operator")
        .map(|op| text(op, source).to_owned())
        .unwrap_or_default()
}

/// The operator token between a binary expression's operands.
fn operator_range(node: Node, left: Node) -> Range {
    // Kotlin's infix call has no `operator`: its function's name is the
    // first child after the left operand.
    let operator = node
        .child_by_field_name("operator")
        .or_else(|| children(node).find(|child| child.start_byte() >= left.end_byte()))
        .expect("an operator or an infix function between the operands");
    (operator.start_byte(), operator.end_byte())
}

fn modifiers_text(node: Node, source: &str) -> String {
    named_children(node)
        .filter(|child| child.kind() == "modifiers")
        .map(|modifiers| text(modifiers, source).to_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every method a member calls by its simple name, unqualified or on
/// `this`, as `name/arguments`: PIT follows a call to one overload.
fn collect_calls(node: Node, source: &str, out: &mut Vec<String>) {
    collect_calls_in(node, source, "", out);
}

/// `collect_calls` within the class named `class`: a constructor call is
/// its own class's only where it creates one.
fn collect_calls_in(node: Node, source: &str, class: &str, out: &mut Vec<String>) {
    let count = |arguments: Option<Node>| arguments.map_or(0, |a| named_children(a).count());
    if node.kind() == "method_invocation" {
        let qualified = node
            .child_by_field_name("object")
            .is_some_and(|object| !matches!(text(object, source), "this"));
        if !qualified {
            let name = node
                .child_by_field_name("name")
                .expect("a call's name: the grammar requires it");
            out.push(format!(
                "{}/{}",
                text(name, source),
                count(node.child_by_field_name("arguments"))
            ));
        }
    }
    if node.kind() == "object_creation_expression" {
        let created = node
            .child_by_field_name("type")
            .map(|ty| text(ty, source))
            .unwrap_or("");
        let created = created.split('<').next().unwrap_or(created);
        let created = created.rsplit('.').next().unwrap_or(created);
        if created == class {
            out.push(format!(
                "<init>/{}",
                count(node.child_by_field_name("arguments"))
            ));
        }
    }
    let callee = (node.kind() == "call_expression").then(|| {
        named_children(node)
            .next()
            .expect("the grammar gives a call its callee")
    });
    if let Some(callee) = callee.filter(|callee| callee.kind() == "identifier") {
        let arguments = named_children(node)
            .filter(|child| child.kind() == "value_arguments")
            .map(|arguments| named_children(arguments).count())
            .sum::<usize>()
            + named_children(node)
                .filter(|child| child.kind() == "annotated_lambda")
                .count();
        out.push(format!("{}/{arguments}", text(callee, source)));
    }
    for child in named_children(node) {
        collect_calls_in(child, source, class, out);
    }
}

/// Whether a call key (`name/arguments`) calls a declaration's key
/// (`name/parameters`, `name/*` for a variable count).
fn calls_declaration(call: &str, declaration: &str) -> bool {
    let (called, arguments) = call.rsplit_once('/').unwrap_or((call, "*"));
    let (declared, parameters) = declaration.rsplit_once('/').unwrap_or((declaration, "*"));
    called == declared && (parameters == "*" || arguments == parameters)
}

/// A declaration's key: its name and parameter count.
fn declaration_key(name: &str, arity: Option<usize>) -> String {
    match arity {
        Some(arity) => format!("{name}/{arity}"),
        None => format!("{name}/*"),
    }
}

/// The name a condition reads first, where that is a plain name.
fn first_read(condition: Node, source: &str) -> Option<String> {
    let mut node = strip_parens(condition);
    loop {
        match node.kind() {
            "identifier" => return Some(text(node, source).to_owned()),
            "binary_expression" => {
                node = strip_parens(
                    node.child_by_field_name("left")
                        .expect("the grammar gives a binary expression its left operand"),
                )
            }
            "update_expression" => {
                node = named_children(node)
                    .next()
                    .expect("the grammar gives an update its operand")
            }
            _ => return None,
        }
    }
}

/// What a lambda passed to a method of this name returns, by the functional
/// interface the JDK's method takes.
fn functional_return(name: &str, body: impl FnOnce() -> Option<Ty>) -> Option<Ty> {
    Some(match name {
        "filter" | "anyMatch" | "allMatch" | "noneMatch" | "removeIf" | "takeWhile"
        | "dropWhile" | "test" => Ty::Prim(Prim::Boolean),
        "mapToInt" | "comparingInt" | "flatMapToInt" | "sort" | "sorted" | "max" | "min"
        | "thenComparingInt" | "applyAsInt" => Ty::Prim(Prim::Int),
        "mapToLong" | "comparingLong" | "thenComparingLong" => Ty::Prim(Prim::Long),
        "mapToDouble" | "comparingDouble" | "thenComparingDouble" => Ty::Prim(Prim::Double),
        "forEach" | "ifPresent" | "peek" | "forEachOrdered" | "forEachRemaining"
        | "ifPresentOrElse" | "execute" | "submit_runnable" => Ty::Void,
        "map" | "flatMap" | "computeIfAbsent" | "orElseGet" | "mapToObj" | "thenApply"
        | "supplyAsync" | "comparing" | "thenComparing" | "reduce" | "merge"
        | "computeIfPresent" | "compute" | "collect" | "orElseThrow" | "setAll" => {
            return match body() {
                Some(Ty::Prim(prim)) => Some(Ty::Boxed(prim)),
                Some(Ty::Unknown) | None => None,
                other => other,
            };
        }
        _ => return None,
    })
}

/// What a lambda assigned to a variable of this functional type returns.
fn functional_type_return(ty: &str, body: impl FnOnce() -> Option<Ty>) -> Option<Ty> {
    let base = ty.split('<').next().unwrap_or(ty).trim();
    let base = base.rsplit('.').next().unwrap_or(base);
    Some(match base {
        "Predicate" | "BiPredicate" | "IntPredicate" | "LongPredicate" | "DoublePredicate"
        | "BooleanSupplier" => Ty::Prim(Prim::Boolean),
        "Comparator"
        | "IntUnaryOperator"
        | "IntBinaryOperator"
        | "ToIntFunction"
        | "ToIntBiFunction"
        | "IntSupplier"
        | "LongToIntFunction"
        | "DoubleToIntFunction" => Ty::Prim(Prim::Int),
        "LongUnaryOperator" | "LongBinaryOperator" | "ToLongFunction" | "LongSupplier"
        | "IntToLongFunction" => Ty::Prim(Prim::Long),
        "DoubleUnaryOperator"
        | "DoubleBinaryOperator"
        | "ToDoubleFunction"
        | "DoubleSupplier"
        | "IntToDoubleFunction" => Ty::Prim(Prim::Double),
        "Runnable" | "Consumer" | "BiConsumer" | "IntConsumer" | "LongConsumer"
        | "DoubleConsumer" => Ty::Void,
        "Function" | "BiFunction" | "Supplier" | "UnaryOperator" | "BinaryOperator"
        | "Callable" | "IntFunction" => {
            let arguments = ty
                .split_once('<')
                .map(|(_, rest)| rest.trim_end_matches('>'));
            let last = arguments.and_then(|arguments| split_type_arguments(arguments).pop());
            return match last {
                Some(last) => match java_type(&last) {
                    Ty::Object(name) if name == "?" || name.len() == 1 => match body() {
                        Some(Ty::Prim(prim)) => Some(Ty::Boxed(prim)),
                        // A value of the caller's own type variable: what
                        // the interface's is inferred as, erased to Object.
                        Some(Ty::Object(body)) if is_type_variable(&body) => {
                            Some(Ty::Object("Object".into()))
                        }
                        _ => None,
                    },
                    ty => Some(ty),
                },
                None => None,
            };
        }
        _ => return None,
    })
}

/// `T`, `E`: a single capital letter, as type variables are named.
fn is_type_variable(name: &str) -> bool {
    name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase())
}

fn split_type_arguments(arguments: &str) -> Vec<String> {
    let mut depth = 0;
    let mut out = vec![String::new()];
    for c in arguments.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().expect("one").push(c);
    }
    out.into_iter().map(|part| part.trim().to_owned()).collect()
}

/// A numeric literal's value and type, Java's or Kotlin's spelling
/// (`10L`, `0x1F`, `1_000`, `2.5f`, `1e3`, `0b101u`).
fn number_literal(literal: &str) -> Option<(f64, Prim)> {
    let clean = literal.replace('_', "");
    let lower = clean.to_ascii_lowercase();
    let lower = lower.trim_end_matches(['u']);
    let is_hex = lower.starts_with("0x");
    let (body, prim) = if let Some(body) = lower.strip_suffix('l') {
        (body, Prim::Long)
    } else if !is_hex && let Some(body) = lower.strip_suffix('f') {
        (body, Prim::Float)
    } else if !is_hex && let Some(body) = lower.strip_suffix('d') {
        (body, Prim::Double)
    } else if !is_hex && (lower.contains('.') || lower.contains('e')) {
        (lower, Prim::Double)
    } else {
        (lower, Prim::Int)
    };
    let value = if let Some(hex) = body.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()? as f64
    } else if let Some(binary) = body.strip_prefix("0b") {
        u64::from_str_radix(binary, 2).ok()? as f64
    } else if body.len() > 1 && body.starts_with('0') && body.chars().all(|c| c.is_ascii_digit()) {
        u64::from_str_radix(&body[1..], 8).ok()? as f64
    } else {
        body.parse::<f64>().ok()?
    };
    Some((value, prim))
}

impl Enumerator<'_> {
    fn java_constant(&self, node: Node) -> bool {
        self.java_constant_value(node).is_some()
    }

    /// The value of a compile-time constant expression (JLS 15.29), where
    /// the file shows it is one.
    fn java_constant_value(&self, node: Node) -> Option<Constant> {
        let node = strip_parens(node);
        match node.kind() {
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal" => {
                number_literal(text(node, self.source)).map(|(value, _)| Constant::Number(value))
            }
            "character_literal" => {
                let inner = text(node, self.source).trim_matches('\'');
                Some(Constant::Number(if inner == "\\0" {
                    0.0
                } else {
                    inner.chars().next().map_or(0.0, |c| c as u32 as f64)
                }))
            }
            "true" => Some(Constant::Bool(true)),
            "false" => Some(Constant::Bool(false)),
            "string_literal" | "text_block" => Some(Constant::Text),
            "identifier" => self.lookup(text(node, self.source))?.constant,
            "field_access" => {
                // `Outer.CONSTANT` or `this.CONSTANT` of this file's classes.
                let field = node
                    .child_by_field_name("field")
                    .expect("the grammar gives a field access its field");
                let object = node
                    .child_by_field_name("object")
                    .expect("the grammar gives a field access its object");
                let owner = text(object, self.source);
                let known = owner == "this" || self.classes.iter().any(|class| class.name == owner);
                if !known {
                    return None;
                }
                self.lookup(text(field, self.source))?.constant
            }
            "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .expect("the grammar gives a unary expression its operator");
                let operator = text(operator, self.source);
                let operand = node
                    .child_by_field_name("operand")
                    .expect("the grammar gives a unary expression its operand");
                let operand = self.java_constant_value(operand)?;
                match (operator, operand) {
                    ("-", Constant::Number(value)) => Some(Constant::Number(-value)),
                    ("+", number @ Constant::Number(_)) => Some(number),
                    ("~", Constant::Number(value)) => {
                        Some(Constant::Number(!(value as i64) as f64))
                    }
                    ("!", Constant::Bool(value)) => Some(Constant::Bool(!value)),
                    _ => None,
                }
            }
            "binary_expression" => {
                let operator = binary_operator(node, self.source);
                let left = node
                    .child_by_field_name("left")
                    .expect("the grammar gives a binary expression its left operand");
                let right = node
                    .child_by_field_name("right")
                    .expect("the grammar gives a binary expression its right operand");
                let left = self.java_constant_value(left)?;
                let right = self.java_constant_value(right)?;
                Some(match (left, right) {
                    (Constant::Number(a), Constant::Number(b)) => match operator.as_str() {
                        "+" => Constant::Number(a + b),
                        "-" => Constant::Number(a - b),
                        "*" => Constant::Number(a * b),
                        "/" if b != 0.0 => Constant::Number(a / b),
                        "%" if b != 0.0 => Constant::Number(a % b),
                        "<" => Constant::Bool(a < b),
                        "<=" => Constant::Bool(a <= b),
                        ">" => Constant::Bool(a > b),
                        ">=" => Constant::Bool(a >= b),
                        "==" => Constant::Bool(a == b),
                        "!=" => Constant::Bool(a != b),
                        "&" => Constant::Number(((a as i64) & (b as i64)) as f64),
                        "|" => Constant::Number(((a as i64) | (b as i64)) as f64),
                        "^" => Constant::Number(((a as i64) ^ (b as i64)) as f64),
                        "<<" => Constant::Number(((a as i64).wrapping_shl(b as u32)) as f64),
                        ">>" | ">>>" => {
                            Constant::Number(((a as i64).wrapping_shr(b as u32)) as f64)
                        }
                        _ => return None,
                    },
                    (Constant::Bool(a), Constant::Bool(b)) => match operator.as_str() {
                        "&&" | "&" => Constant::Bool(a && b),
                        "||" | "|" => Constant::Bool(a || b),
                        "^" | "!=" => Constant::Bool(a != b),
                        "==" => Constant::Bool(a == b),
                        _ => return None,
                    },
                    (Constant::Text, _) | (_, Constant::Text) if operator == "+" => Constant::Text,
                    _ => return None,
                })
            }
            "ternary_expression" => {
                let part = |field: &str| {
                    node.child_by_field_name(field)
                        .expect("the grammar gives a conditional its condition and both values")
                };
                let condition = self.java_constant_value(part("condition"))?;
                let consequence = self.java_constant_value(part("consequence"))?;
                let alternative = self.java_constant_value(part("alternative"))?;
                Some(if condition == Constant::Bool(true) {
                    consequence
                } else {
                    alternative
                })
            }
            "cast_expression" => {
                let ty = node
                    .child_by_field_name("type")
                    .expect("the grammar gives a cast its type");
                let ty = java_type(text(ty, self.source));
                if !matches!(ty, Ty::Prim(_) | Ty::Str) {
                    return None;
                }
                let value = node
                    .child_by_field_name("value")
                    .expect("the grammar gives a cast its value");
                let value = self.java_constant_value(value)?;
                Some(match (ty, value) {
                    (Ty::Prim(prim), Constant::Number(value))
                        if prim != Prim::Float && prim != Prim::Double =>
                    {
                        Constant::Number(value.trunc())
                    }
                    (_, value) => value,
                })
            }
            _ => None,
        }
    }

    /// The type of an expression, as far as the file shows it.
    fn java_type_of(&self, node: Node) -> Ty {
        let node = strip_parens(node);
        match node.kind() {
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal" => number_literal(text(node, self.source))
                .map_or(Ty::Unknown, |(_, prim)| Ty::Prim(prim)),
            "character_literal" => Ty::Prim(Prim::Char),
            "true" | "false" => Ty::Prim(Prim::Boolean),
            "string_literal" | "text_block" => Ty::Str,
            "null_literal" => Ty::Null,
            "identifier" => self
                .lookup(text(node, self.source))
                .map_or(Ty::Unknown, |var| var.ty.clone()),
            "field_access" => {
                let object = node.child_by_field_name("object");
                let field = node.child_by_field_name("field");
                match (object, field) {
                    (Some(object), Some(field)) if text(object, self.source) == "this" => self
                        .lookup(text(field, self.source))
                        .map_or(Ty::Unknown, |var| var.ty.clone()),
                    (Some(object), Some(field)) if text(field, self.source) == "length" => {
                        match self.java_type_of(object) {
                            Ty::Object(name) if name.ends_with(']') => Ty::Prim(Prim::Int),
                            _ => Ty::Unknown,
                        }
                    }
                    _ => Ty::Unknown,
                }
            }
            "array_access" => {
                let array = node
                    .child_by_field_name("array")
                    .map_or(Ty::Unknown, |array| self.java_type_of(array));
                match array {
                    Ty::Object(name) if name.ends_with("[]") => {
                        java_type(name.strip_suffix("[]").unwrap_or(&name))
                    }
                    _ => Ty::Unknown,
                }
            }
            "cast_expression" => node
                .child_by_field_name("type")
                .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source))),
            "object_creation_expression" => node
                .child_by_field_name("type")
                .map_or(Ty::Unknown, |ty| java_type(text(ty, self.source))),
            "array_creation_expression" => Ty::Object("[]".into()),
            "instanceof_expression" => Ty::Prim(Prim::Boolean),
            "ternary_expression" => {
                let consequence = node
                    .child_by_field_name("consequence")
                    .map_or(Ty::Unknown, |n| self.java_type_of(n));
                let alternative = node
                    .child_by_field_name("alternative")
                    .map_or(Ty::Unknown, |n| self.java_type_of(n));
                match (&consequence, &alternative) {
                    (Ty::Prim(a), Ty::Prim(b)) if a.numeric() && b.numeric() => {
                        Ty::Prim(a.promote(*b))
                    }
                    (Ty::Null, other) | (other, Ty::Null) => other.clone(),
                    _ if consequence == alternative => consequence,
                    (Ty::Unknown, other) | (other, Ty::Unknown) => other.clone(),
                    _ => Ty::Unknown,
                }
            }
            "assignment_expression" => node
                .child_by_field_name("left")
                .map_or(Ty::Unknown, |left| self.java_type_of(left)),
            "update_expression" => named_children(node)
                .next()
                .map_or(Ty::Unknown, |target| self.java_type_of(target)),
            "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map(|op| text(op, self.source))
                    .unwrap_or("");
                if operator == "!" {
                    return Ty::Prim(Prim::Boolean);
                }
                match node
                    .child_by_field_name("operand")
                    .map(|operand| self.java_type_of(operand))
                    .and_then(|ty| ty.prim())
                {
                    Some(prim) => Ty::Prim(prim.promote(Prim::Int)),
                    None => Ty::Unknown,
                }
            }
            "binary_expression" => {
                let operator = binary_operator(node, self.source);
                if matches!(
                    operator.as_str(),
                    "<" | "<=" | ">" | ">=" | "==" | "!=" | "&&" | "||"
                ) {
                    return Ty::Prim(Prim::Boolean);
                }
                let left = node
                    .child_by_field_name("left")
                    .map_or(Ty::Unknown, |n| self.java_type_of(n));
                let right = node
                    .child_by_field_name("right")
                    .map_or(Ty::Unknown, |n| self.java_type_of(n));
                if operator == "+"
                    && (left == Ty::Str
                        || right == Ty::Str
                        || matches!(left, Ty::Object(_) | Ty::Null)
                        || matches!(right, Ty::Object(_) | Ty::Null))
                {
                    return Ty::Str;
                }
                if matches!(operator.as_str(), "<<" | ">>" | ">>>") {
                    return left
                        .prim()
                        .map_or(Ty::Unknown, |prim| Ty::Prim(prim.promote(Prim::Int)));
                }
                match (left.prim(), right.prim()) {
                    (Some(Prim::Boolean), _) | (_, Some(Prim::Boolean)) => Ty::Prim(Prim::Boolean),
                    (Some(a), Some(b)) => Ty::Prim(a.promote(b)),
                    _ => Ty::Unknown,
                }
            }
            "method_invocation" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|name| text(name, self.source))
                    .unwrap_or("");
                let object = node
                    .child_by_field_name("object")
                    .map(|object| text(object, self.source));
                if let Some(known) = known_method_type(object, name) {
                    return known;
                }
                self.index.return_type(name).cloned().unwrap_or(Ty::Unknown)
            }
            "lambda_expression" | "method_reference" => Ty::Object("Function".into()),
            "this" => Ty::Object(
                self.classes
                    .last()
                    .map(|class| class.name.clone())
                    .unwrap_or_default(),
            ),
            _ => Ty::Unknown,
        }
    }
}

/// The JDK methods whose result's type the source names: enough to tell a
/// string concatenation from an addition.
fn known_method_type(object: Option<&str>, name: &str) -> Option<Ty> {
    match (object, name) {
        (Some("String"), "valueOf" | "format" | "join") => Some(Ty::Str),
        (Some("Integer"), "parseInt" | "compare" | "signum" | "bitCount") => {
            Some(Ty::Prim(Prim::Int))
        }
        (Some("Long"), "parseLong") => Some(Ty::Prim(Prim::Long)),
        (Some("Double"), "parseDouble") => Some(Ty::Prim(Prim::Double)),
        (Some("Math"), "abs" | "max" | "min") => None,
        (Some("Math"), "floorDiv" | "floorMod" | "round" | "toIntExact" | "addExact") => None,
        (Some("Math"), _) => Some(Ty::Prim(Prim::Double)),
        (
            _,
            "toString" | "name" | "getName" | "getSimpleName" | "toUpperCase" | "toLowerCase"
            | "trim" | "strip" | "substring" | "getMessage" | "repeat" | "replace" | "replaceAll"
            | "concat" | "toPlainString" | "getKey" | "nextLine",
        ) => {
            if name == "getKey" {
                return None;
            }
            Some(Ty::Str)
        }
        (
            _,
            "size" | "length" | "indexOf" | "lastIndexOf" | "hashCode" | "compareTo" | "ordinal"
            | "intValue" | "nextInt" | "getAsInt" | "available",
        ) => Some(Ty::Prim(Prim::Int)),
        (_, "longValue" | "nanoTime" | "currentTimeMillis" | "getAsLong") => {
            Some(Ty::Prim(Prim::Long))
        }
        (_, "doubleValue" | "nextDouble" | "getAsDouble") => Some(Ty::Prim(Prim::Double)),
        (_, "floatValue") => Some(Ty::Prim(Prim::Float)),
        (_, "charAt") => Some(Ty::Prim(Prim::Char)),
        (
            _,
            "equals" | "isEmpty" | "contains" | "startsWith" | "endsWith" | "hasNext"
            | "containsKey" | "equalsIgnoreCase" | "matches" | "isPresent" | "booleanValue",
        ) => Some(Ty::Prim(Prim::Boolean)),
        _ => None,
    }
}

// --- Kotlin ------------------------------------------------------------------------

/// Whether `name`, declared by `declaration`, is read in a lambda among the
/// statements after it.
fn kotlin_read_in_a_later_lambda(declaration: Node, name: &str, source: &str) -> bool {
    fn names_it(node: Node, name: &str, source: &str, in_lambda: bool) -> bool {
        let in_lambda = in_lambda || node.kind() == "lambda_literal";
        if in_lambda && node.kind() == "identifier" && text(node, source) == name {
            return true;
        }
        // `"$name"`: the grammar leaves a bare template in the string.
        if in_lambda && node.kind().ends_with("string_literal") {
            let template = format!("${name}");
            let string = text(node, source);
            if string.match_indices(&template).any(|(at, _)| {
                !string[at + template.len()..]
                    .starts_with(|c: char| c.is_alphanumeric() || c == '_')
            }) {
                return true;
            }
        }
        named_children(node).any(|child| names_it(child, name, source, in_lambda))
    }
    let mut next = declaration.next_named_sibling();
    while let Some(statement) = next {
        if names_it(statement, name, source, false) {
            return true;
        }
        next = statement.next_named_sibling();
    }
    false
}

/// Kotlin's standard library functions that are `inline`: a call of one is
/// not a call in the bytecode, so PIT has no call to remove.
const KOTLIN_INLINE: &[&str] = &[
    "forEach",
    "forEachIndexed",
    "repeat",
    "require",
    "check",
    "requireNotNull",
    "checkNotNull",
    "run",
    "also",
    "apply",
    "let",
    "with",
    "onEach",
    "synchronized",
    "use",
    "measureTimeMillis",
    "measureNanoTime",
    "assert",
    "takeIf",
    "takeUnless",
    "buildString",
    "buildList",
    "buildMap",
    "buildSet",
    "error",
    "TODO",
    "lazy",
    "map",
    "filter",
    "forEachLine",
    "withLock",
    "runCatching",
    "onSuccess",
    "onFailure",
    "getOrElse",
    "ifEmpty",
    "orEmpty",
    "contract",
];

impl Enumerator<'_> {
    fn kotlin_file(&mut self, root: Node) {
        for child in named_children(root) {
            match child.kind() {
                "package_header" => {
                    self.package = named_children(child)
                        .next()
                        .map(|name| text(name, self.source).to_owned())
                        .unwrap_or_default();
                }
                _ => self.kotlin_declaration(child, false),
            }
        }
    }

    /// A declaration in a file, class or object body. `static_context` for
    /// one whose initialisation runs in a static initializer (an `object`'s,
    /// a companion's, the file's top level).
    fn kotlin_declaration(&mut self, node: Node, static_context: bool) {
        match node.kind() {
            "class_declaration" | "object_declaration" | "companion_object" => {
                let name = named_children(node)
                    .find(|child| child.kind() == "identifier")
                    .map(|name| text(name, self.source).to_owned())
                    .unwrap_or_else(|| "Companion".to_owned());
                let object = node.kind() != "class_declaration";
                let outer_methods = std::mem::take(&mut self.methods);
                self.classes.push(Class {
                    name,
                    ..Class::default()
                });
                // The primary constructor's properties are fields.
                if let Some(constructor) =
                    named_children(node).find(|child| child.kind() == "primary_constructor")
                {
                    self.scopes.push(HashMap::new());
                    for parameter in named_children(constructor)
                        .filter(|child| child.kind() == "class_parameters")
                        .flat_map(named_children)
                        .filter(|child| child.kind() == "class_parameter")
                    {
                        let name = named_children(parameter)
                            .find(|child| child.kind() == "identifier")
                            .map(|name| text(name, self.source).to_owned())
                            .expect("the grammar gives a class parameter its name");
                        let ty = named_children(parameter)
                            .find(|child| child.kind().ends_with("type"))
                            .map_or(Ty::Unknown, |ty| kotlin_type(text(ty, self.source)));
                        self.classes
                            .last_mut()
                            .expect("the class was just pushed")
                            .fields
                            .insert(
                                name,
                                Var {
                                    ty,
                                    local: false,
                                    constant: None,
                                },
                            );
                    }
                    self.scopes.pop();
                }
                // A class's own initialisation is its constructor's, even
                // nested in an object: only an object's or a companion's is
                // a static initializer.
                for body in named_children(node)
                    .filter(|child| matches!(child.kind(), "class_body" | "enum_class_body"))
                {
                    self.kotlin_class_body(body, object);
                }
                self.classes.pop();
                self.methods = outer_methods;
            }
            "function_declaration" => self.kotlin_function(node),
            "property_declaration" => {
                let is_const = modifiers_text(node, self.source).contains("const");
                let ty = self.kotlin_property_type(node);
                let constant = if is_const {
                    named_children(node)
                        .filter(|child| {
                            !matches!(child.kind(), "modifiers" | "variable_declaration")
                        })
                        .last()
                        .and_then(|value| self.kotlin_constant_value(value))
                        .or(Some(Constant::Text))
                } else {
                    None
                };
                let name = named_children(node)
                    .find(|child| child.kind() == "variable_declaration")
                    .and_then(|variable| named_children(variable).next())
                    .map(|name| text(name, self.source).to_owned());
                if let Some(name) = &name {
                    let var = Var {
                        ty: ty.clone(),
                        local: false,
                        constant,
                    };
                    match self.classes.last_mut() {
                        Some(class) => {
                            class.fields.insert(name.clone(), var);
                        }
                        None => {
                            if self.scopes.is_empty() {
                                self.scopes.push(HashMap::new());
                            }
                            self.declare(name, var);
                        }
                    }
                }
                // An initializer runs in the constructor, or in the static
                // initializer for an object's or the file's properties (where
                // a `const` is: kotlinc allows one nowhere else).
                let is_static = static_context || self.classes.is_empty();
                self.methods.push(Method {
                    name: if is_static { "<clinit>" } else { "<init>" }.to_owned(),
                    returns: None,
                    not_null: false,
                    static_init: is_static,
                    functional_field: false,
                    written_returns: None,
                });
                self.scopes.push(HashMap::new());
                // A property always has its variable: never no children.
                named_children(node).for_each(|child| match child.kind() {
                    "modifiers" | "variable_declaration" | "type_constraints" => {}
                    "getter" | "setter" => {
                        self.methods.pop();
                        self.kotlin_accessor(
                            child,
                            name.as_deref().unwrap_or_default(),
                            &ty,
                            kotlin_written_property_type(node, self.source),
                        );
                        self.methods.push(Method {
                            name: "<init>".to_owned(),
                            returns: None,
                            not_null: false,
                            static_init: is_static,
                            functional_field: false,
                            written_returns: None,
                        });
                    }
                    "property_delegate" => {}
                    _ => self.kotlin_node(child, Context::Value),
                });
                self.scopes.pop();
                self.methods.pop();
            }
            "anonymous_initializer" => {
                self.methods.push(Method {
                    name: if static_context { "<clinit>" } else { "<init>" }.to_owned(),
                    returns: Some(Ty::Void),
                    not_null: false,
                    static_init: static_context,
                    functional_field: false,
                    written_returns: None,
                });
                self.kotlin_children(node, Context::Statement);
                self.methods.pop();
            }
            "secondary_constructor" => {
                self.methods.push(Method {
                    name: "<init>".to_owned(),
                    returns: Some(Ty::Void),
                    not_null: false,
                    static_init: static_context,
                    functional_field: false,
                    written_returns: None,
                });
                self.scopes.push(HashMap::new());
                // A constructor always has its parameter list.
                named_children(node).for_each(|child| match child.kind() {
                    "function_value_parameters" => self.kotlin_parameters(child),
                    "block" => self.kotlin_node(child, Context::Statement),
                    "constructor_delegation_call" => self.kotlin_children(child, Context::Value),
                    _ => {}
                });
                self.scopes.pop();
                self.methods.pop();
            }
            _ => {}
        }
    }

    fn kotlin_class_body(&mut self, body: Node, static_context: bool) {
        let members = named_children(body).collect::<Vec<_>>();
        // Fields first, so that a function above a property knows its type.
        for member in &members {
            if member.kind() == "property_declaration" {
                let ty = self.kotlin_property_type(*member);
                if let Some(name) = named_children(*member)
                    .find(|child| child.kind() == "variable_declaration")
                    .and_then(|variable| named_children(variable).next())
                {
                    let name = text(name, self.source).to_owned();
                    self.classes
                        .last_mut()
                        .expect("a class body is walked inside its class")
                        .fields
                        .insert(
                            name,
                            Var {
                                ty,
                                local: false,
                                constant: None,
                            },
                        );
                }
            }
        }
        // Private functions an object's initialisation calls are
        // initialisation too (PIT's `StaticInitializerInterceptor`).
        if static_context {
            let private = members
                .iter()
                .filter(|member| {
                    member.kind() == "function_declaration"
                        && modifiers_text(**member, self.source).contains("private")
                })
                .map(|member| {
                    let name = named_children(*member)
                        .find(|child| child.kind() == "identifier")
                        .expect("the grammar gives a function its name");
                    let parameters = named_children(*member)
                        .find(|child| child.kind() == "function_value_parameters")
                        .expect("the grammar gives a function its parameter list");
                    // A parameter with a default may be left out.
                    let arity = (!text(parameters, self.source).contains('=')).then(|| {
                        named_children(parameters)
                            .filter(|child| child.kind() == "parameter")
                            .count()
                    });
                    (declaration_key(text(name, self.source), arity), *member)
                })
                .collect::<Vec<_>>();
            let mut pending = Vec::new();
            for member in &members {
                if matches!(
                    member.kind(),
                    "property_declaration" | "anonymous_initializer"
                ) {
                    collect_calls(*member, self.source, &mut pending);
                }
            }
            let mut initializing = BTreeSet::new();
            while let Some(name) = pending.pop() {
                let bodies = private
                    .iter()
                    .filter(|(key, _)| calls_declaration(&name, key) && !initializing.contains(key))
                    .collect::<Vec<_>>();
                for (key, body) in bodies {
                    initializing.insert(key.clone());
                    collect_calls(*body, self.source, &mut pending);
                }
            }
            self.classes
                .last_mut()
                .expect("a class body is walked inside its class")
                .initializing = initializing;
        }
        for member in members {
            match member.kind() {
                "enum_entry" => {
                    for body in named_children(member).filter(|child| child.kind() == "class_body")
                    {
                        let position = self.classes.last().map_or(0, |class| class.lambdas) + 1;
                        self.classes.push(Class {
                            name: position.to_string(),
                            ..Class::default()
                        });
                        self.kotlin_class_body(body, false);
                        self.classes.pop();
                    }
                }
                "companion_object" => self.kotlin_declaration(member, true),
                _ => self.kotlin_declaration(member, static_context),
            }
        }
    }

    fn kotlin_property_type(&self, node: Node) -> Ty {
        if let Some(declared) = kotlin_written_property_type(node, self.source) {
            return kotlin_type(declared);
        }
        named_children(node)
            .filter(|child| {
                !matches!(
                    child.kind(),
                    "modifiers"
                        | "variable_declaration"
                        | "getter"
                        | "setter"
                        | "property_delegate"
                )
            })
            .last()
            .map_or(Ty::Unknown, |value| self.kotlin_type_of(value))
    }

    /// A property's `get()` or `set(value)`: the getter returns the
    /// property's type, as the method kotlinc writes for it does.
    fn kotlin_accessor(&mut self, accessor: Node, property: &str, ty: &Ty, written: Option<&str>) {
        let getter = accessor.kind() == "getter";
        // The JVM name kotlinc gives it: `getName`, `setName`, and `isOpen`
        // and `setOpen` for a property named `isOpen`, where what follows
        // `is` is not a lowercase letter (`island` is `getIsland`).
        let is_prefixed = property
            .strip_prefix("is")
            .and_then(|rest| rest.chars().next())
            .is_some_and(|next| !next.is_ascii_lowercase());
        let capitalized = property
            .chars()
            .next()
            .map(|first| {
                first
                    .to_uppercase()
                    .chain(property.chars().skip(1))
                    .collect::<String>()
            })
            .unwrap_or_default();
        let jvm_name = if getter && is_prefixed {
            property.to_owned()
        } else if getter {
            format!("get{capitalized}")
        } else if is_prefixed {
            format!("set{}", &property[2..])
        } else {
            format!("set{capitalized}")
        };
        let returns = if !getter {
            Some(Ty::Void)
        } else if *ty == Ty::Unknown {
            None
        } else {
            Some(ty.clone())
        };
        self.methods.push(Method {
            name: jvm_name,
            returns,
            not_null: !written.is_some_and(|written| written.ends_with('?')),
            static_init: self.suppressed_context(),
            functional_field: false,
            written_returns: written.map(str::to_owned),
        });
        self.scopes.push(HashMap::new());
        // `get() = value`: the value is what it returns.
        if getter
            && let Some(body) =
                named_children(accessor).find(|child| child.kind() == "function_body")
            && text(body, self.source).trim_start().starts_with('=')
        {
            let value = named_children(body)
                .next()
                .expect("the grammar gives `= ` a value");
            self.kotlin_return(value, value);
        }
        self.kotlin_children(accessor, Context::Statement);
        self.scopes.pop();
        self.methods.pop();
    }

    fn suppressed_context(&self) -> bool {
        self.methods.last().is_some_and(|method| method.static_init)
    }

    fn kotlin_function(&mut self, node: Node) {
        let name = named_children(node)
            .find(|child| child.kind() == "identifier")
            .map(|name| text(name, self.source).to_owned())
            .unwrap_or_default();
        let declared = kotlin_declared_return(node, self.source);
        let body = named_children(node).find(|child| child.kind() == "function_body");
        let expression_body = kotlin_expression_body(node, self.source);
        let arity = named_children(node)
            .find(|child| child.kind() == "function_value_parameters")
            .map_or(Some(0), |parameters| {
                if text(parameters, self.source).contains('=') {
                    None
                } else {
                    Some(
                        named_children(parameters)
                            .filter(|child| child.kind() == "parameter")
                            .count(),
                    )
                }
            });
        let key = declaration_key(&name, arity);
        let initializing = self
            .classes
            .last()
            .is_some_and(|class| class.initializing.contains(&key));
        let modifiers = modifiers_text(node, self.source);
        let abstract_or_external = body.is_none();
        // `Any`'s own members return what `Any` declares, whatever the
        // expression body's type reads as here (`hash(a, b)`, a function
        // of the project's or a library's).
        let any_member = match (name.as_str(), arity) {
            ("hashCode", Some(0)) => Some("Int"),
            ("equals", Some(1)) => Some("Boolean"),
            ("toString", Some(0)) => Some("String"),
            _ => None,
        }
        .filter(|_| modifiers.contains("override"));
        self.methods.push(Method {
            name,
            returns: None,
            not_null: false,
            static_init: initializing || abstract_or_external,
            functional_field: false,
            written_returns: kotlin_written_return(node, self.source),
        });
        self.scopes.push(HashMap::new());
        let parameters = named_children(node)
            .find(|child| child.kind() == "function_value_parameters")
            .expect("the grammar gives a function its parameter list");
        self.kotlin_parameters(parameters);
        // An expression body's type is the expression's where none is
        // written; known once the parameters are in scope.
        let returns = match (&declared, expression_body, any_member) {
            (Ty::Unknown, Some(_), Some(declared_by_any)) => kotlin_type(declared_by_any),
            (Ty::Unknown, Some(expression), None) => self.kotlin_type_of(expression),
            _ => declared,
        };
        // Kotlin marks a non-null reference return `@NotNull`, which PIT
        // reads as a promise that `null` is never returned.
        let nullable = kotlin_declared_nullable(node);
        let not_null = !nullable || modifiers.contains("@NotNull");
        {
            let method = self.methods.last_mut().expect("pushed");
            method.returns = Some(returns);
            method.not_null = not_null;
        }
        if let Some(body) = body {
            if let Some(expression) = expression_body {
                self.kotlin_return(expression, expression);
                self.kotlin_value_statement(expression);
            } else {
                self.kotlin_children(body, Context::Statement);
            }
        }
        self.scopes.pop();
        self.methods.pop();
    }

    fn kotlin_parameters(&mut self, parameters: Node) {
        for parameter in named_children(parameters).filter(|child| child.kind() == "parameter") {
            let name = named_children(parameter)
                .find(|child| child.kind() == "identifier")
                .expect("the grammar gives a parameter its name");
            let ty = named_children(parameter)
                .find(|child| child.kind().ends_with("type"))
                .map_or(Ty::Unknown, |ty| kotlin_type(text(ty, self.source)));
            self.declare(
                text(name, self.source),
                Var {
                    ty,
                    local: true,
                    constant: None,
                },
            );
        }
    }

    fn kotlin_children(&mut self, node: Node, context: Context) {
        for child in named_children(node) {
            self.kotlin_node(child, context);
        }
    }

    /// An expression whose value is the function's: walked as a value, and
    /// as a statement where it is a call (a `Unit` function's body).
    fn kotlin_value_statement(&mut self, expression: Node) {
        let returns_unit = self
            .method()
            .and_then(|method| method.returns.clone())
            .is_some_and(|returns| returns == Ty::Void);
        if returns_unit {
            self.kotlin_statement(expression);
        } else {
            self.kotlin_node(expression, Context::Value);
        }
    }

    /// A statement in a block or a lambda: a call statement may be removed.
    fn kotlin_statement(&mut self, node: Node) {
        if node.kind() == "call_expression" {
            self.kotlin_call_statement(node);
        }
        self.kotlin_node(node, Context::Statement);
    }

    fn kotlin_call_statement(&mut self, call: Node) {
        let callee = named_children(call)
            .next()
            .expect("the grammar gives a call its callee");
        let (name, safe) = match callee.kind() {
            "identifier" => (text(callee, self.source).to_owned(), false),
            "navigation_expression" => {
                let name = named_children(callee)
                    .last()
                    .map(|name| text(name, self.source).to_owned())
                    .expect("the grammar ends a navigation with a name");
                let safe = children(callee).any(|child| child.kind() == "?.");
                (name, safe)
            }
            _ => return,
        };
        if KOTLIN_INLINE.contains(&name.as_str()) || self.index.inline(&name) {
            return;
        }
        // A constructor call is not a method call.
        if name.chars().next().is_some_and(char::is_uppercase) {
            return;
        }
        let arguments = kotlin_arguments(call);
        let receiver = match callee.kind() {
            "navigation_expression" => named_children(callee).next().and_then(|object| match self
                .kotlin_type_of(object)
            {
                Ty::Object(name) => Some(name),
                Ty::Str => Some("Str".to_owned()),
                _ => None,
            }),
            // A function held in a parameter or a local is not the project's
            // of that name.
            _ if self.lookup(&name).is_some_and(|var| var.local) => return,
            _ => self.classes.last().map(|class| class.name.clone()),
        };
        // A data class's `copy`, which no source declares, gives a value;
        // another class's of that name may not.
        if name == "copy" && receiver.is_none() {
            return;
        }
        if self.index.void_call(&name, arguments, receiver.as_deref()) != Some(true) {
            return;
        }
        let _ = safe;
        let range = (call.start_byte(), call.end_byte());
        let lines = (self.line(range.0), self.line(range.1));
        self.push(
            Mutator::VoidMethodCall,
            "removed",
            range,
            String::new(),
            None,
            Placement {
                span: range,
                holes: vec![range],
                form: Form::RemoveCall { lambda: false },
                layer: 0,
            },
            name,
            lines,
        );
    }

    fn kotlin_node(&mut self, node: Node, context: Context) {
        match node.kind() {
            "line_comment" | "block_comment" | "annotation" | "modifiers" | "user_type"
            | "nullable_type" | "type_arguments" | "label" => {}
            "class_declaration" | "object_declaration" => {
                self.kotlin_declaration(node, false);
            }
            "function_declaration" => self.kotlin_function(node),
            "object_literal" => {
                let outer_methods = std::mem::take(&mut self.methods);
                let static_init = outer_methods.last().is_some_and(|m| m.static_init);
                let position = self.classes.last().map_or(0, |class| class.lambdas) + 1;
                self.classes.push(Class {
                    name: position.to_string(),
                    ..Class::default()
                });
                let body = named_children(node)
                    .find(|child| child.kind() == "class_body")
                    .expect("the grammar gives an object expression its body");
                self.kotlin_class_body(body, static_init);
                self.classes.pop();
                self.methods = outer_methods;
            }
            "property_declaration" => {
                // A local.
                let ty = self.kotlin_property_type(node);
                named_children(node)
                    .filter(|child| {
                        !matches!(
                            child.kind(),
                            "modifiers" | "variable_declaration" | "multi_variable_declaration"
                        )
                    })
                    .for_each(|child| self.kotlin_node(child, Context::Value));
                if let Some(name) = named_children(node)
                    .find(|child| child.kind() == "variable_declaration")
                    .and_then(|variable| named_children(variable).next())
                {
                    let name = text(name, self.source).to_owned();
                    // A local a lambda reads (inlined or not) is one kotlinc
                    // increments by loading, adding and storing, never with
                    // `IINC`: no local `int` for PIT's `Increments`.
                    let captured = kotlin_read_in_a_later_lambda(node, &name, self.source);
                    self.declare(
                        &name,
                        Var {
                            ty,
                            local: !captured,
                            constant: None,
                        },
                    );
                }
            }
            "block" | "statements" => {
                self.scopes.push(HashMap::new());
                for child in named_children(node) {
                    self.kotlin_statement(child);
                }
                self.scopes.pop();
            }
            "lambda_literal" => {
                // Kotlin's lambdas passed to inline functions are inlined:
                // their code is the enclosing method's. A lambda's last
                // expression is its value.
                self.scopes.push(HashMap::new());
                let enclosing = self
                    .methods
                    .last()
                    .cloned()
                    .expect("a lambda is walked inside the method it is written in");
                let takes_it = node
                    .parent()
                    .and_then(|parent| parent.parent())
                    .and_then(|call| named_children(call).next())
                    .map_or("", |callee| {
                        named_children(callee)
                            .last()
                            .map_or(text(callee, self.source), |name| text(name, self.source))
                    });
                let inline =
                    KOTLIN_INLINE.contains(&takes_it) || kotlin_collection_inline(takes_it);
                let value_used = KOTLIN_USES_THE_VALUE.contains(&takes_it);
                let deferred = !inline;
                if deferred {
                    self.deferred.push((node.start_byte(), node.end_byte()));
                }
                self.methods.push(Method {
                    name: if inline {
                        enclosing.name.clone()
                    } else {
                        format!("{}$lambda", enclosing.name)
                    },
                    returns: None,
                    not_null: true,
                    static_init: enclosing.static_init,
                    functional_field: false,
                    written_returns: None,
                });
                if let Some(parameters) =
                    named_children(node).find(|child| child.kind() == "lambda_parameters")
                {
                    // The grammar gives a parameter list one parameter or more.
                    named_children(parameters).for_each(|parameter| {
                        let name = if parameter.kind() == "variable_declaration" {
                            named_children(parameter)
                                .next()
                                .expect("the grammar gives a lambda parameter its name")
                        } else {
                            parameter
                        };
                        self.declare(
                            text(name, self.source),
                            Var {
                                ty: Ty::Unknown,
                                local: true,
                                constant: None,
                            },
                        );
                    });
                }
                let statements = named_children(node)
                    .filter(|child| child.kind() != "lambda_parameters")
                    .collect::<Vec<_>>();
                let count = statements.len();
                for (position, statement) in statements.into_iter().enumerate() {
                    if position + 1 == count {
                        // The value, which a call of a method that returns
                        // nothing still is a call of; but where the function
                        // uses it (`mapValues { it.value.await() }`), the
                        // call returns one.
                        if statement.kind() == "call_expression" && !value_used {
                            self.kotlin_call_statement(statement);
                        }
                        self.kotlin_node(statement, Context::Value);
                    } else {
                        self.kotlin_statement(statement);
                    }
                }
                self.methods.pop();
                self.scopes.pop();
                if deferred {
                    self.deferred.pop();
                }
            }
            "return_expression" => {
                // `return@label value`: the label is an identifier too.
                let label = node.child_by_field_name("label");
                if let Some(value) = named_children(node).find(|child| Some(*child) != label) {
                    let labelled = text(node, self.source).starts_with("return@");
                    if !labelled {
                        self.kotlin_return(node, value);
                    }
                    self.kotlin_node(value, Context::Value);
                }
            }
            "if_expression" => {
                let condition = node
                    .child_by_field_name("condition")
                    .expect("the grammar gives an if its condition");
                let constant = self.kotlin_constant_value(condition);
                let branches = named_children(node)
                    .filter(|child| *child != condition)
                    .collect::<Vec<_>>();
                self.kotlin_node(condition, Context::Condition);
                for (position, branch) in branches.into_iter().enumerate() {
                    let dead = match constant {
                        Some(Constant::Bool(false)) => position == 0,
                        Some(Constant::Bool(true)) => position == 1,
                        _ => false,
                    };
                    if dead {
                        continue;
                    }
                    if context == Context::Statement {
                        self.kotlin_statement(branch);
                    } else {
                        self.kotlin_node(branch, context);
                    }
                }
            }
            "while_statement" | "do_while_statement" => {
                let condition = node.child_by_field_name("condition");
                // The grammar gives a loop its condition: never no children.
                named_children(node).for_each(|child| {
                    if Some(child) == condition {
                        self.kotlin_node(child, Context::Condition);
                    } else {
                        self.kotlin_statement(child);
                    }
                });
                if node.kind() == "while_statement" {
                    self.kotlin_loop_counter(node);
                }
            }
            "for_statement" => {
                // The compiler's own loop over a range or an iterator: its
                // counter and its condition have no source to negate.
                self.scopes.push(HashMap::new());
                // The grammar gives a loop its variable and what it is over.
                named_children(node).for_each(|child| {
                    match child.kind() {
                        "variable_declaration" | "multi_variable_declaration" => {
                            // A loop over an `Int` range (`0 until n`, `a..b`,
                            // `n downTo 0`, `a..b step 2`) counts in `Int`s.
                            let over_range = named_children(node).any(|part| {
                                part.kind() == "range_expression"
                                    || (part.kind() == "infix_expression"
                                        && named_children(part).any(|word| {
                                            matches!(
                                                text(word, self.source),
                                                "until" | "downTo" | "step"
                                            )
                                        }))
                            });
                            // A destructuring's names are in its own
                            // declarations, not here: only a plain variable's
                            // is declared.
                            for name in named_children(child).filter(|n| n.kind() == "identifier") {
                                let name = text(name, self.source).to_owned();
                                self.declare(
                                    &name,
                                    Var {
                                        ty: if over_range {
                                            Ty::Prim(Prim::Int)
                                        } else {
                                            Ty::Unknown
                                        },
                                        local: false,
                                        constant: None,
                                    },
                                );
                            }
                        }
                        "block" => self.kotlin_node(child, Context::Statement),
                        "range_expression" => named_children(child)
                            .for_each(|bound| self.kotlin_node(bound, Context::Value)),
                        "infix_expression" => {
                            // `0 until n`, `n downTo 0 step 2`
                            named_children(child)
                                .filter(|part| {
                                    part.kind() != "identifier"
                                        || !matches!(
                                            text(*part, self.source),
                                            "until" | "downTo" | "step"
                                        )
                                })
                                .for_each(|part| self.kotlin_node(part, Context::Value));
                        }
                        _ => self.kotlin_statement(child),
                    }
                });
                self.scopes.pop();
            }
            "when_expression" => {
                let subject = named_children(node).find(|child| child.kind() == "when_subject");
                if let Some(subject) = subject {
                    self.kotlin_children(subject, Context::Value);
                }
                for entry in named_children(node).filter(|child| child.kind() == "when_entry") {
                    // The grammar gives an entry its body: never no parts.
                    named_children(entry).for_each(|part| {
                        let is_condition = entry
                            .children_by_field_name("condition", &mut entry.walk())
                            .any(|condition| condition == part);
                        let is_guard = entry.child_by_field_name("guard") == Some(part);
                        if is_condition && subject.is_none() {
                            self.kotlin_node(part, Context::Condition);
                        } else if is_condition || is_guard {
                            // A value the subject is compared with: the
                            // comparison is the compiler's, with no source to
                            // negate.
                            if is_guard {
                                self.kotlin_node(part, Context::Condition);
                            } else {
                                self.kotlin_children_values(part);
                            }
                        } else if context == Context::Statement {
                            self.kotlin_statement(part);
                        } else {
                            self.kotlin_node(part, context);
                        }
                    });
                }
            }
            "parenthesized_expression" => {
                let inner = named_children(node)
                    .next()
                    .expect("the grammar puts an expression in parentheses");
                self.kotlin_node(inner, context);
            }
            "binary_expression" => self.kotlin_binary(node, context),
            "infix_expression" => self.kotlin_infix(node, context),
            "unary_expression" => self.kotlin_unary(node, context),
            "assignment" => self.kotlin_assignment(node, context),
            "is_expression" => {
                if context == Context::Condition {
                    self.negate(node);
                }
                self.kotlin_children(node, Context::Value);
            }
            // `x in names` branched on is a `contains` call's jump; `x in
            // a..b` is two comparisons the source does not write.
            "in_expression"
                if context == Context::Condition
                    && named_children(node).last().is_some_and(|range| {
                        range.kind() != "range_expression"
                            && !text(range, self.source).contains(" until ")
                            && !text(range, self.source).contains(" downTo ")
                    }) =>
            {
                self.negate(node);
                self.kotlin_children(node, Context::Value);
            }
            "call_expression" => {
                self.note_kotlin_logging(node);
                if context == Context::Condition {
                    self.negate(node);
                }
                if let Some(condition) = self.kotlin_checked_compound(node) {
                    self.negate(condition);
                }
                named_children(node).for_each(|child| self.kotlin_node(child, Context::Value));
            }
            "identifier" => {
                let name = text(node, self.source);
                if context == Context::Condition
                    && !matches!(name, "true" | "false" | "null")
                    && self.kotlin_constant_value(node).is_none()
                {
                    self.negate(node);
                }
            }
            "navigation_expression" => {
                // A condition is no `a?.b`: that may be null.
                if context == Context::Condition {
                    self.negate(node);
                }
                let receiver = named_children(node)
                    .next()
                    .expect("the grammar gives a navigation its receiver");
                self.kotlin_node(receiver, Context::Value);
            }
            "index_expression" | "as_expression" | "this_expression" => {
                if context == Context::Condition {
                    self.negate(node);
                }
                self.kotlin_children(node, Context::Value);
            }
            "value_argument"
            | "value_arguments"
            | "annotated_lambda"
            | "string_literal"
            | "interpolation"
            | "multiline_string_literal"
            | "collection_literal"
            | "spread_expression"
            | "range_expression"
            | "callable_reference"
            | "throw_expression"
            | "try_expression"
            | "catch_block"
            | "finally_block"
            | "labeled_expression"
            | "annotated_expression"
            | "in_expression"
            | "jump_expression"
            | "statement" => {
                for child in named_children(node) {
                    let inner = if matches!(
                        node.kind(),
                        "try_expression" | "catch_block" | "finally_block"
                    ) && child.kind() == "block"
                    {
                        Context::Statement
                    } else {
                        Context::Value
                    };
                    self.kotlin_node(child, inner);
                }
            }
            _ => self.kotlin_children(node, Context::Value),
        }
    }

    fn kotlin_children_values(&mut self, node: Node) {
        match node.kind() {
            "range_test" | "type_test" => {
                named_children(node).for_each(|child| self.kotlin_node(child, Context::Value))
            }
            _ => self.kotlin_node(node, Context::Value),
        }
    }

    fn note_kotlin_logging(&mut self, call: Node) {
        let callee = named_children(call)
            .next()
            .expect("the grammar gives a call its callee");
        if callee.kind() != "navigation_expression" {
            return;
        }
        let receiver = named_children(callee)
            .next()
            .expect("the grammar gives a navigation its receiver");
        let receiver = text(receiver, self.source);
        if self.loggers.contains(receiver)
            || matches!(receiver, "LoggerFactory" | "LogManager" | "LogFactory")
        {
            let line = named_children(callee)
                .last()
                .map_or(self.line(call.start_byte()), |name| {
                    self.line(name.start_byte())
                });
            self.logging_lines.insert(line);
        }
    }

    /// `require(a && b)`, `check(a || b, { message })`: the inlined `if
    /// (!value) throw` is a jump of its own on the whole condition, besides
    /// its operands'. A single comparison's is the same mutant as the
    /// comparison's own.
    fn kotlin_checked_compound<'t>(&self, call: Node<'t>) -> Option<Node<'t>> {
        let callee = named_children(call)
            .next()
            .expect("the grammar gives a call its callee");
        if !matches!(text(callee, self.source), "require" | "check") {
            return None;
        }
        let arguments = named_children(call).find(|child| child.kind() == "value_arguments")?;
        let argument = named_children(arguments).next()?;
        let value = named_children(argument)
            .last()
            .expect("the grammar gives an argument its value");
        let value = strip_parens(value);
        (value.kind() == "binary_expression"
            && matches!(binary_operator(value, self.source).as_str(), "&&" | "||"))
        .then_some(value)
    }

    fn kotlin_binary(&mut self, node: Node, context: Context) {
        let operator = binary_operator(node, self.source);
        let left = node
            .child_by_field_name("left")
            .expect("the grammar gives a binary expression its left operand");
        let right = node
            .child_by_field_name("right")
            .expect("the grammar gives a binary expression its right operand");
        match operator.as_str() {
            "&&" | "||" => {
                self.kotlin_node(left, Context::Condition);
                self.kotlin_node(right, Context::Condition);
            }
            "<" | "<=" | ">" | ">=" | "==" | "!=" | "===" | "!==" => {
                let constant = self.kotlin_constant_value(node).is_some();
                if !constant {
                    if let Some((helper, to)) = compare_helper(&operator) {
                        self.boundary(node, left, right, &operator, helper, to);
                    }
                    let jumps = match operator.as_str() {
                        // `a == b` of references is `Intrinsics.areEqual`,
                        // a value; it is a jump where it is a condition.
                        "==" => {
                            context == Context::Condition
                                || self.kotlin_primitive_equality(left, right)
                        }
                        _ => true,
                    };
                    let null_check = matches!(operator.as_str(), "==" | "!=")
                        && [left, right]
                            .iter()
                            .any(|side| text(*side, self.source) == "null");
                    if jumps || null_check {
                        self.negate(node);
                    }
                }
                self.kotlin_node(left, Context::Value);
                self.kotlin_node(right, Context::Value);
            }
            "?:" => {
                // The compiler's null check has no source to negate.
                self.kotlin_node(left, Context::Value);
                self.kotlin_node(right, context);
            }
            _ => {
                let (to, helper) = math_of(&operator)
                    .expect("the grammar's other binary operators are + - * / %, all arithmetic");
                if self.kotlin_constant_value(node).is_none()
                    && !self.kotlin_not_arithmetic(node, left, right, &operator)
                {
                    self.arith(node, left, right, &operator, to, helper);
                }
                if context == Context::Condition {
                    self.negate(node);
                }
                self.kotlin_node(left, Context::Value);
                self.kotlin_node(right, Context::Value);
            }
        }
    }

    /// Whether `+` and the like here is an operator function rather than
    /// arithmetic: a string's or a collection's `plus`, a `BigDecimal`'s.
    fn kotlin_not_arithmetic(&self, node: Node, left: Node, right: Node, operator: &str) -> bool {
        let _ = (node, operator);
        // A side known to be a reference: Kotlin's operators are functions
        // any type may declare (`a + b` of two styles), which PIT does not
        // mutate. Where neither side's type is known the mutant is listed;
        // one whose type has no replacement operator is unviable.
        self.kotlin_operator_function(left) || self.kotlin_operator_function(right)
    }

    /// Whether an operand is known to be no number: a reference, or the
    /// result of an operator with one (`lines[0] + " "`, whatever the first
    /// side is).
    fn kotlin_operator_function(&self, operand: Node) -> bool {
        let operand = strip_parens(operand);
        if matches!(self.kotlin_type_of(operand), Ty::Str | Ty::Object(_)) {
            return true;
        }
        operand.kind() == "binary_expression"
            && math_of(&binary_operator(operand, self.source)).is_some()
            && ["left", "right"].into_iter().any(|side| {
                operand
                    .child_by_field_name(side)
                    .is_some_and(|side| self.kotlin_operator_function(side))
            })
    }

    fn kotlin_primitive_equality(&self, left: Node, right: Node) -> bool {
        let literal = |node: Node| {
            matches!(
                node.kind(),
                "number_literal" | "float_literal" | "character_literal"
            ) || matches!(text(node, self.source), "true" | "false")
        };
        if literal(left) || literal(right) {
            return true;
        }
        matches!(
            (self.kotlin_type_of(left), self.kotlin_type_of(right)),
            (Ty::Prim(_), Ty::Prim(_))
        )
    }

    fn kotlin_infix(&mut self, node: Node, context: Context) {
        // kotlinc folds an operator of constants (`1 shl 3`), and leaves
        // nothing to mutate.
        if self.kotlin_constant_value(node).is_some() {
            return;
        }
        // The grammar's infix call is an expression, the function's name and
        // an expression.
        let parts = named_children(node).collect::<Vec<_>>();
        let (left, name, right) = (parts[0], parts[1], parts[2]);
        let operator = text(name, self.source).to_owned();
        // `and`, `or`, `xor`, `shl`, `shr` and `ushr` are the operators.
        if let Some((to, helper)) = math_of(&operator) {
            let left_ty = self.kotlin_type_of(left);
            if !matches!(left_ty, Ty::Object(_) | Ty::Str) {
                self.arith(node, left, right, &operator, to, helper);
            }
        }
        if context == Context::Condition {
            self.negate(node);
        }
        self.kotlin_node(left, Context::Value);
        self.kotlin_node(right, Context::Value);
    }

    fn kotlin_unary(&mut self, node: Node, context: Context) {
        let operator = node
            .child_by_field_name("operator")
            .map(|op| text(op, self.source).to_owned())
            .unwrap_or_default();
        let operand = node
            .child_by_field_name("argument")
            .expect("the grammar gives a unary expression its operand");
        match operator.as_str() {
            "!" => self.kotlin_node(operand, Context::Condition),
            "-" => {
                if self.kotlin_constant_value(node).is_none()
                    && !matches!(self.kotlin_type_of(operand), Ty::Object(_))
                {
                    self.invert(node, operand);
                }
                if context == Context::Condition {
                    self.negate(node);
                }
                self.kotlin_node(operand, Context::Value);
            }
            "++" | "--" => {
                let prefix = text(node, self.source).starts_with(&operator);
                let ty = self.kotlin_type_of(operand);
                if ty.prim().is_some_and(Prim::numeric) || ty == Ty::Unknown {
                    self.step(node, operand, prefix, operator == "++", context);
                }
                self.kotlin_node(operand, Context::Value);
            }
            // `a` itself may be null, which no condition is.
            "!!" => {
                if context == Context::Condition {
                    self.negate(node);
                }
                self.kotlin_node(operand, Context::Value);
            }
            _ => self.kotlin_node(operand, Context::Value),
        }
    }

    fn kotlin_assignment(&mut self, node: Node, _context: Context) {
        let operator = node
            .child_by_field_name("operator")
            .map(|op| text(op, self.source).to_owned())
            .unwrap_or_default();
        let left = node
            .child_by_field_name("left")
            .expect("the grammar gives an assignment its target");
        let right = node
            .child_by_field_name("right")
            .expect("the grammar gives an assignment its value");
        if operator != "=" {
            let ty = self.kotlin_type_of(left);
            let target = match left.kind() {
                "identifier" => Some(left),
                "navigation_expression" => named_children(left).last(),
                _ => None,
            };
            // `tags += more` of a `val`, and `lines[0] += "x"`: a function's
            // call (`plusAssign`, a string's `plus`), whose `-=` kotlinc
            // refuses, and the whole build with it.
            let function = self.kotlin_operator_function(right)
                || target
                    .is_some_and(|name| self.index.only_assigned_through(text(name, self.source)));
            if ty.prim().is_some_and(Prim::numeric) || ty == Ty::Unknown && !function {
                // An assignment is a statement in Kotlin.
                self.java_compound(node, left, right, &operator, Context::Statement);
            }
        }
        self.kotlin_node(left, Context::Value);
        self.kotlin_node(right, Context::Value);
    }

    fn kotlin_loop_counter(&mut self, node: Node) {
        let condition = node
            .child_by_field_name("condition")
            .expect("the grammar gives a while loop its condition");
        let mut first = strip_parens(condition);
        while first.kind() == "binary_expression" {
            first = strip_parens(
                first
                    .child_by_field_name("left")
                    .expect("the grammar gives a binary expression its left operand"),
            );
        }
        if first.kind() != "identifier" {
            return;
        }
        let counter = text(first, self.source).to_owned();
        // The body follows the condition: a block, or one statement.
        let body = named_children(node)
            .last()
            .filter(|body| *body != condition);
        let last = match body {
            Some(body) if body.kind() == "block" => named_children(body).last(),
            other => other,
        };
        let Some(last) = last else {
            return;
        };
        let target = match last.kind() {
            "unary_expression" => last.child_by_field_name("argument"),
            "assignment" => last.child_by_field_name("left"),
            _ => None,
        };
        if target.is_some_and(|target| text(target, self.source) == counter) {
            let range = (last.start_byte(), last.end_byte());
            self.mutants
                .retain(|mutant| !(mutant.mutator == Mutator::Increments && mutant.range == range));
        }
    }

    fn kotlin_return(&mut self, statement: Node, value: Node) {
        let method = self
            .method()
            .expect("a return is walked inside the method it returns from");
        let Some(returns) = method.returns.clone() else {
            return;
        };
        // `get() = throw E()` returns nothing: the throw is all there is.
        if self.kotlin_type_of(value) == Ty::Nothing {
            return;
        }
        let not_null = method.not_null;
        let tail = self.kotlin_tail(value);
        let value = strip_parens(value);
        let range = (value.start_byte(), value.end_byte());
        // The compiler puts a function's return on the line its value ends.
        let lines = (
            self.line(statement.start_byte()),
            self.line(statement.end_byte()),
        );
        let mut replacements = Vec::new();
        match &returns {
            Ty::Void | Ty::Nothing | Ty::Unknown => {}
            Ty::Prim(Prim::Boolean) => {
                if tail != Tail::One {
                    replacements.push(ReturnValue::True);
                }
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::False);
                }
            }
            Ty::Boxed(Prim::Boolean) => {
                if tail != Tail::One {
                    replacements.push(ReturnValue::BoxedTrue);
                }
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::BoxedFalse);
                }
            }
            Ty::Prim(prim) => {
                if tail != Tail::Zero {
                    replacements.push(ReturnValue::Zero(*prim));
                }
            }
            other => {
                if let Some(empty) = empty_value(other, self.language) {
                    if tail != Tail::Empty
                        && !(matches!(empty, ReturnValue::BoxedZero(_)) && tail == Tail::Zero)
                    {
                        replacements.push(empty);
                    }
                } else if tail != Tail::Null && !not_null {
                    replacements.push(ReturnValue::Null);
                }
            }
        }
        let witness = method.written_returns.clone();
        let method_name = method.name.clone();
        let helper = named_helper("wr", &returns, witness.as_deref(), self.language);
        let probe = return_probe(value, &helper, None, None);
        let before = self.mutants.len();
        for replacement in replacements {
            self.push(
                replacement.mutator(),
                replacement.descriptor(),
                range,
                replacement.shown(self.language).to_owned(),
                None,
                Placement {
                    span: range,
                    holes: vec![range],
                    form: Form::Return {
                        value: replacement,
                        witness: witness.clone(),
                        cast: None,
                    },
                    layer: 0,
                },
                method_name.clone(),
                lines,
            );
        }
        // One probe serves every return mutant of the value.
        if !ends_in_braced_branch(value)
            && let Some(first) = self.mutants.get_mut(before)
        {
            first.probe = Some(probe);
        }
    }

    fn kotlin_tail(&self, value: Node) -> Tail {
        let value = strip_parens(value);
        match value.kind() {
            "if_expression" => {
                let condition = value.child_by_field_name("condition");
                named_children(value)
                    .filter(|child| Some(*child) != condition)
                    .last()
                    .map_or(Tail::Other, |branch| self.kotlin_tail(branch))
            }
            "when_expression" => named_children(value)
                .filter(|child| child.kind() == "when_entry")
                .last()
                .and_then(|entry| named_children(entry).last())
                .map_or(Tail::Other, |branch| self.kotlin_tail(branch)),
            "block" | "statements" => named_children(value)
                .last()
                .map_or(Tail::Other, |last| self.kotlin_tail(last)),
            "binary_expression" => {
                let operator = binary_operator(value, self.source);
                match operator.as_str() {
                    "<" | "<=" | ">" | ">=" | "!=" | "===" | "!==" | "&&" | "||" => Tail::Zero,
                    "==" => {
                        let left = value
                            .child_by_field_name("left")
                            .expect("the grammar gives a binary expression its left operand");
                        let right = value
                            .child_by_field_name("right")
                            .expect("the grammar gives a binary expression its right operand");
                        if self.kotlin_primitive_equality(left, right)
                            || [left, right]
                                .iter()
                                .any(|side| text(*side, self.source) == "null")
                        {
                            Tail::Zero
                        } else {
                            Tail::Other
                        }
                    }
                    _ => self.kotlin_constant_tail(value),
                }
            }
            "unary_expression"
                if value
                    .child_by_field_name("operator")
                    .is_some_and(|op| text(op, self.source) == "!") =>
            {
                Tail::Zero
            }
            "identifier" if text(value, self.source) == "null" => Tail::Null,
            "string_literal" if text(value, self.source) == "\"\"" => Tail::Empty,
            // Kotlin's empty collections are its own objects, not the JDK's
            // that PIT's filter knows.
            _ => self.kotlin_constant_tail(value),
        }
    }

    fn kotlin_constant_tail(&self, value: Node) -> Tail {
        match self.kotlin_constant_value(value) {
            Some(Constant::Number(0.0)) => Tail::Zero,
            Some(Constant::Number(1.0)) => Tail::One,
            Some(Constant::Bool(false)) => Tail::Zero,
            Some(Constant::Bool(true)) => Tail::One,
            _ => Tail::Other,
        }
    }

    fn kotlin_constant_value(&self, node: Node) -> Option<Constant> {
        let node = strip_parens(node);
        match node.kind() {
            "number_literal" | "float_literal" => {
                number_literal(text(node, self.source)).map(|(value, _)| Constant::Number(value))
            }
            "character_literal" => Some(Constant::Number(1.0)),
            "string_literal"
                if !named_children(node).any(|child| child.kind() == "interpolation") =>
            {
                Some(Constant::Text)
            }
            "identifier" => match text(node, self.source) {
                "true" => Some(Constant::Bool(true)),
                "false" => Some(Constant::Bool(false)),
                name => self.lookup(name).and_then(|var| var.constant),
            },
            "unary_expression" => {
                let operator = text(
                    node.child_by_field_name("operator")
                        .expect("the grammar gives a unary expression its operator"),
                    self.source,
                );
                let operand = self.kotlin_constant_value(
                    node.child_by_field_name("argument")
                        .expect("the grammar gives a unary expression its operand"),
                )?;
                match (operator, operand) {
                    // kotlinc folds `+1` as it does `-1`.
                    ("+", Constant::Number(value)) => Some(Constant::Number(value)),
                    ("-", Constant::Number(value)) => Some(Constant::Number(-value)),
                    ("!", Constant::Bool(value)) => Some(Constant::Bool(!value)),
                    _ => None,
                }
            }
            "binary_expression" => {
                let operator = binary_operator(node, self.source);
                let left = self.kotlin_constant_value(
                    node.child_by_field_name("left")
                        .expect("the grammar gives a binary expression its left operand"),
                )?;
                let right = self.kotlin_constant_value(
                    node.child_by_field_name("right")
                        .expect("the grammar gives a binary expression its right operand"),
                )?;
                Some(match (left, right) {
                    (Constant::Number(a), Constant::Number(b)) => match operator.as_str() {
                        "+" => Constant::Number(a + b),
                        "-" => Constant::Number(a - b),
                        "*" => Constant::Number(a * b),
                        "/" if b != 0.0 => Constant::Number((a / b).trunc()),
                        "%" if b != 0.0 => Constant::Number(a % b),
                        "<" => Constant::Bool(a < b),
                        "<=" => Constant::Bool(a <= b),
                        ">" => Constant::Bool(a > b),
                        ">=" => Constant::Bool(a >= b),
                        "==" => Constant::Bool(a == b),
                        "!=" => Constant::Bool(a != b),
                        _ => return None,
                    },
                    (Constant::Bool(a), Constant::Bool(b)) => match operator.as_str() {
                        "&&" => Constant::Bool(a && b),
                        "||" => Constant::Bool(a || b),
                        "==" => Constant::Bool(a == b),
                        "!=" => Constant::Bool(a != b),
                        _ => return None,
                    },
                    (Constant::Text, Constant::Text) if operator == "+" => Constant::Text,
                    _ => return None,
                })
            }
            // `1 shl 4`, `READ or WRITE`: the operators Kotlin spells.
            "infix_expression" => {
                let parts = named_children(node).collect::<Vec<_>>();
                let left = self.kotlin_constant_value(parts[0])?;
                let right = self.kotlin_constant_value(parts[2])?;
                Some(match (left, text(parts[1], self.source), right) {
                    (Constant::Number(a), operator, Constant::Number(b)) => {
                        let (a, b) = (a as i64, b as i64);
                        let value = match operator {
                            "and" => a & b,
                            "or" => a | b,
                            "xor" => a ^ b,
                            "shl" => a.wrapping_shl(b as u32),
                            "shr" | "ushr" => a.wrapping_shr(b as u32),
                            _ => return None,
                        };
                        Constant::Number(value as f64)
                    }
                    (Constant::Bool(a), "and", Constant::Bool(b)) => Constant::Bool(a & b),
                    (Constant::Bool(a), "or", Constant::Bool(b)) => Constant::Bool(a | b),
                    (Constant::Bool(a), "xor", Constant::Bool(b)) => Constant::Bool(a != b),
                    _ => return None,
                })
            }
            _ => None,
        }
    }

    fn kotlin_type_of(&self, node: Node) -> Ty {
        let node = strip_parens(node);
        let class = self.classes.last().map_or("", |class| class.name.as_str());
        if kotlin_never_returns(node, self.source, class, self.index) {
            return Ty::Nothing;
        }
        match node.kind() {
            "number_literal" | "float_literal" => {
                let literal = text(node, self.source);
                let lower = literal.to_ascii_lowercase();
                // The grammar's integer literals have no `.` or exponent.
                if node.kind() == "float_literal" {
                    return if lower.ends_with('f') {
                        Ty::Prim(Prim::Float)
                    } else {
                        Ty::Prim(Prim::Double)
                    };
                }
                number_literal(literal).map_or(Ty::Unknown, |(_, prim)| Ty::Prim(prim))
            }
            "character_literal" => Ty::Prim(Prim::Char),
            "string_literal" | "multiline_string_literal" => Ty::Str,
            "identifier" => match text(node, self.source) {
                "true" | "false" => Ty::Prim(Prim::Boolean),
                "null" => Ty::Null,
                name => self.lookup(name).map_or(Ty::Unknown, |var| var.ty.clone()),
            },
            "is_expression" | "in_expression" => Ty::Prim(Prim::Boolean),
            "as_expression" => named_children(node)
                .last()
                .map_or(Ty::Unknown, |ty| kotlin_type(text(ty, self.source))),
            "if_expression" => {
                let condition = node.child_by_field_name("condition");
                let branches = named_children(node)
                    .filter(|child| Some(*child) != condition)
                    .map(|branch| self.kotlin_type_of(branch))
                    .collect::<Vec<_>>();
                match branches.as_slice() {
                    [a, b] if a == b => a.clone(),
                    [Ty::Prim(a), Ty::Prim(b)] if a.numeric() && b.numeric() => Ty::Unknown,
                    [a, Ty::Nothing] | [Ty::Nothing, a] => a.clone(),
                    [a, Ty::Null] | [Ty::Null, a] => match a {
                        Ty::Prim(prim) => Ty::Boxed(*prim),
                        other => other.clone(),
                    },
                    [a, Ty::Unknown] | [Ty::Unknown, a] if a != &Ty::Void => a.clone(),
                    _ => Ty::Unknown,
                }
            }
            "when_expression" => {
                let types = named_children(node)
                    .filter(|child| child.kind() == "when_entry")
                    .filter_map(|entry| named_children(entry).last())
                    .map(|branch| self.kotlin_type_of(branch))
                    .collect::<Vec<_>>();
                let mut known = types
                    .into_iter()
                    .filter(|ty| !matches!(ty, Ty::Unknown | Ty::Nothing))
                    .collect::<Vec<_>>();
                known.dedup();
                if known.len() == 1 {
                    known[0].clone()
                } else {
                    Ty::Unknown
                }
            }
            "block" | "statements" => named_children(node)
                .last()
                .map_or(Ty::Unknown, |last| self.kotlin_type_of(last)),
            "binary_expression" => {
                let operator = binary_operator(node, self.source);
                if matches!(
                    operator.as_str(),
                    "<" | "<=" | ">" | ">=" | "==" | "!=" | "===" | "!==" | "&&" | "||"
                ) {
                    return Ty::Prim(Prim::Boolean);
                }
                let left = node
                    .child_by_field_name("left")
                    .map_or(Ty::Unknown, |n| self.kotlin_type_of(n));
                let right = node
                    .child_by_field_name("right")
                    .map_or(Ty::Unknown, |n| self.kotlin_type_of(n));
                if operator == "?:" {
                    return match (left, right) {
                        (Ty::Boxed(prim), _) => Ty::Prim(prim),
                        // `x ?: error("no x")` is an `x`, of whatever type.
                        (Ty::Unknown, Ty::Nothing) => Ty::Unknown,
                        (Ty::Unknown, right) => right,
                        (left, _) => left,
                    };
                }
                if operator == "+" && left == Ty::Str {
                    return Ty::Str;
                }
                match (left, right) {
                    (Ty::Prim(a), Ty::Prim(b)) if a.numeric() && b.numeric() => {
                        Ty::Prim(a.promote(b))
                    }
                    _ => Ty::Unknown,
                }
            }
            "infix_expression" => {
                let parts = named_children(node).collect::<Vec<_>>();
                match text(parts[1], self.source) {
                    "and" | "or" | "xor" | "shl" | "shr" | "ushr" => self.kotlin_type_of(parts[0]),
                    "until" | "downTo" | "step" | "to" => Ty::Object("Range".into()),
                    _ => Ty::Unknown,
                }
            }
            "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map(|op| text(op, self.source))
                    .unwrap_or("");
                let operand = node
                    .child_by_field_name("argument")
                    .map_or(Ty::Unknown, |operand| self.kotlin_type_of(operand));
                match operator {
                    "!" => Ty::Prim(Prim::Boolean),
                    "!!" => match operand {
                        Ty::Boxed(prim) => Ty::Prim(prim),
                        other => other,
                    },
                    _ => match operand {
                        Ty::Prim(prim) if prim.numeric() => Ty::Prim(prim.promote(Prim::Int)),
                        other => other,
                    },
                }
            }
            "call_expression" => {
                let callee = named_children(node)
                    .next()
                    .expect("the grammar gives a call its callee");
                let name = match callee.kind() {
                    "identifier" => text(callee, self.source),
                    "navigation_expression" => named_children(callee)
                        .last()
                        .map_or("", |name| text(name, self.source)),
                    _ => "",
                };
                match name {
                    "listOf" | "mutableListOf" | "emptyList" | "arrayListOf" | "toList"
                    | "toMutableList" | "sorted" | "sortedBy" | "filter" | "map" | "mapNotNull"
                    | "flatMap" | "reversed" => Ty::Object("List".into()),
                    "setOf" | "mutableSetOf" | "emptySet" | "toSet" | "hashSetOf" => {
                        Ty::Object("Set".into())
                    }
                    "mapOf" | "mutableMapOf" | "emptyMap" | "toMap" | "hashMapOf" => {
                        Ty::Object("Map".into())
                    }
                    "toInt" | "roundToInt" | "coerceIn" | "compareTo" | "sumOf" => {
                        if name == "coerceIn" || name == "sumOf" {
                            Ty::Unknown
                        } else {
                            Ty::Prim(Prim::Int)
                        }
                    }
                    "toLong" | "roundToLong" => Ty::Prim(Prim::Long),
                    // A string's is a property in Kotlin: a call is a Java
                    // method's, an Int of `CharSequence` or a Long of `File`.
                    "length" => Ty::Unknown,
                    "toDouble" => Ty::Prim(Prim::Double),
                    "toFloat" => Ty::Prim(Prim::Float),
                    "toString"
                    | "trim"
                    | "substring"
                    | "uppercase"
                    | "lowercase"
                    | "format"
                    | "joinToString"
                    | "repeat"
                    | "replace"
                    | "buildString"
                    | "trimIndent"
                    | "trimMargin"
                    | "padStart"
                    | "padEnd"
                    | "removePrefix"
                    | "removeSuffix"
                    | "replaceFirstChar"
                    | "substringBefore"
                    | "substringAfter"
                    | "substringBeforeLast"
                    | "substringAfterLast" => Ty::Str,
                    "isEmpty" | "isNotEmpty" | "contains" | "startsWith" | "endsWith"
                    | "equals" | "any" | "all" | "none" | "isBlank" | "isNotBlank" | "matches" => {
                        Ty::Prim(Prim::Boolean)
                    }
                    _ => {
                        if callee.kind() == "identifier"
                            && name.chars().next().is_some_and(char::is_uppercase)
                        {
                            return Ty::Object(name.to_owned());
                        }
                        self.index.return_type(name).cloned().unwrap_or(Ty::Unknown)
                    }
                }
            }
            "navigation_expression" => {
                let name = named_children(node)
                    .last()
                    .map_or("", |name| text(name, self.source));
                let safe = children(node).any(|child| child.kind() == "?.");
                let ty = match name {
                    "size" | "length" | "lastIndex" | "ordinal" => {
                        if self.index.property_of_no_int(name) {
                            Ty::Unknown
                        } else {
                            Ty::Prim(Prim::Int)
                        }
                    }
                    _ => {
                        let receiver = named_children(node).next();
                        if receiver.is_some_and(|receiver| text(receiver, self.source) == "this") {
                            self.lookup(name).map_or(Ty::Unknown, |var| var.ty.clone())
                        } else {
                            self.index.property_type(name).unwrap_or(Ty::Unknown)
                        }
                    }
                };
                match (ty, safe) {
                    (Ty::Prim(prim), true) => Ty::Boxed(prim),
                    (ty, _) => ty,
                }
            }
            "lambda_literal" | "callable_reference" | "anonymous_function" => {
                Ty::Object("Function".into())
            }
            _ => Ty::Unknown,
        }
    }
}

/// Functions that make their result of what the lambda returns, so its last
/// call returns a value.
const KOTLIN_USES_THE_VALUE: &[&str] = &[
    "map",
    "mapIndexed",
    "mapNotNull",
    "mapKeys",
    "mapValues",
    "mapTo",
    "flatMap",
    "flatMapTo",
    "associate",
    "associateBy",
    "associateWith",
    "groupBy",
    "fold",
    "reduce",
    "zip",
];

/// Collection functions that are `inline`: their lambdas are the caller's
/// code.
fn kotlin_collection_inline(name: &str) -> bool {
    matches!(
        name,
        "filter"
            | "filterNot"
            | "filterIndexed"
            | "filterNotNull"
            | "map"
            | "mapIndexed"
            | "mapNotNull"
            | "flatMap"
            | "forEach"
            | "forEachIndexed"
            | "any"
            | "all"
            | "none"
            | "count"
            | "first"
            | "firstOrNull"
            | "last"
            | "lastOrNull"
            | "find"
            | "findLast"
            | "single"
            | "singleOrNull"
            | "sumOf"
            | "maxOf"
            | "minOf"
            | "maxByOrNull"
            | "minByOrNull"
            | "maxBy"
            | "minBy"
            | "sortedBy"
            | "sortedByDescending"
            | "groupBy"
            | "associate"
            | "associateBy"
            | "associateWith"
            | "partition"
            | "fold"
            | "reduce"
            | "takeWhile"
            | "dropWhile"
            | "indexOfFirst"
            | "indexOfLast"
            | "let"
            | "run"
            | "also"
            | "apply"
            | "with"
            | "takeIf"
            | "takeUnless"
            | "repeat"
            | "use"
            | "synchronized"
            | "buildString"
            | "buildList"
            | "buildMap"
            | "getOrElse"
            | "getOrPut"
            | "require"
            | "check"
            | "requireNotNull"
            | "checkNotNull"
            | "onEach"
            | "mapTo"
            | "filterTo"
            | "flatMapTo"
            | "zip"
            | "distinctBy"
            | "chunked"
            | "windowed"
            | "measureTimeMillis"
            | "withLock"
            | "ifEmpty"
            | "orElse"
            | "runCatching"
            | "fold_"
            | "mapKeys"
            | "mapValues"
            | "filterKeys"
            | "filterValues"
            | "forEachLine"
            | "sumBy"
            | "count_"
    )
}

/// A Kotlin property's type as written, where it is.
fn kotlin_written_property_type<'s>(property: Node, source: &'s str) -> Option<&'s str> {
    named_children(property)
        .find(|child| child.kind() == "variable_declaration")
        .and_then(|variable| named_children(variable).find(|child| child.kind().ends_with("type")))
        .map(|ty| text(ty, source))
}

/// Whether a function declares a nullable return type: the type between
/// its parameters and its body (a receiver's comes before the parameters).
fn kotlin_declared_nullable(node: Node) -> bool {
    children(node)
        .skip_while(|child| child.kind() != "function_value_parameters")
        .take_while(|child| child.kind() != "function_body")
        .find(|child| {
            matches!(
                child.kind(),
                "nullable_type" | "user_type" | "function_type"
            )
        })
        // The grammar reads any trailing `?` as a `nullable_type` around
        // the type it ends.
        .is_some_and(|ty| ty.kind() == "nullable_type")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ids of a file's mutants, enumerated as the run lists them.
    fn ids(file: &str, source: &str) -> Vec<String> {
        let index = ProjectIndex::of([(file, source)]);
        crate::jvm_strong::file_mutants(file, source, &index)
            .expect("parses")
            .mutants
            .iter()
            .map(|mutant| crate::jvm_strong::mutant_id(file, mutant))
            .collect()
    }

    /// An override of `Any`'s `hashCode`, `equals` or `toString` returns
    /// what `Any` declares, whatever its expression body's type reads as
    /// here: PIT mutates its return by that type.
    #[test]
    fn an_override_of_any_s_members_returns_any_s_type() {
        let file = "a/B.kt";
        let source = "class B(val a: Int) {\n    override fun hashCode() = hash(a)\n    override fun equals(other: Any?) = same(other)\n    override fun toString() = describe(a)\n    fun hashCode(x: Int) = hash(x)\n    fun other() = hash(a)\n}\n";
        let listed = ids(file, source);
        let on = |line: u32| {
            listed
                .iter()
                .filter(|id| id.starts_with(&format!("{file}:{line}:")))
                .map(|id| {
                    id.rsplit_once(':')
                        .map_or("", |(rest, _)| rest)
                        .rsplit(':')
                        .next()
                        .unwrap_or("")
                        .to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(on(2), ["PrimitiveReturns"], "{listed:?}");
        assert_eq!(
            on(3),
            ["BooleanFalseReturnVals", "BooleanTrueReturnVals"],
            "{listed:?}"
        );
        assert_eq!(on(4), ["EmptyObjectReturnVals"], "{listed:?}");
        // Not `Any`'s: of a type the source does not say.
        assert!(on(5).is_empty() && on(6).is_empty(), "{listed:?}");
    }

    /// The ids on `line`, each as `Mutator:descriptor`.
    fn on_line(listed: &[String], file: &str, line: u32) -> Vec<String> {
        listed
            .iter()
            .filter(|id| id.starts_with(&format!("{file}:{line}:")))
            .map(|id| {
                let parts = id.rsplitn(3, ':').collect::<Vec<_>>();
                format!("{}:{}", parts[1], parts[0])
            })
            .collect()
    }

    /// Java's forms past the parity fixtures': a `var`, a bounded type
    /// variable, varargs, a block lambda, a C-style array, a catch and a
    /// try-with-resources, conditions that are calls, patterns, fields
    /// and array elements, and constants javac folds.
    #[test]
    fn java_forms_list_the_mutants_pit_makes_of_them() {
        let file = "a/J.java";
        let source = r#"package a;

import java.util.List;
import java.util.Map;

public class J {
    static final int H = 0x1F;
    static final int B = 0b101;
    static final int O = 017;
    static final long SHIFTED = H >>> 2;
    static final int NOT = ~H;
    static final boolean PICK = true ? false : true;
    static final int CAST = (int) 2.7;
    static final double HALF = 0.5;
    boolean ready;
    boolean[] flags = new boolean[2];

    static <T extends Comparable<T>> T max(T a, T b) {
        return a.compareTo(b) > 0 ? a : b;
    }

    static int sum(int... xs) {
        int s = 0;
        for (int x : xs) {
            s += x;
        }
        return s;
    }

    int run(List<String> names, Object o, Map.Entry<String, Integer> e) throws Exception {
        var count = names.size();
        int seen[] = new int[3];
        Runnable r = () -> {
            seen[0]++;
        };
        r.run();
        if (names.isEmpty()) {
            return 0;
        }
        if (o instanceof String) {
            count++;
        }
        if (this.ready && flags[0]) {
            count--;
        }
        try (java.io.StringReader reader = new java.io.StringReader("x")) {
            return reader.read() + count + H * 2 + e.getKey().length();
        } catch (RuntimeException failed) {
            throw failed;
        }
    }
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| {
            let mut found = on_line(&listed, file, line);
            found.sort();
            found
        };
        // Constants javac folds: nothing to mutate.
        for line in 7..=15 {
            assert!(sorted(line).is_empty(), "{line}: {listed:?}");
        }
        assert_eq!(
            sorted(19),
            [
                "ConditionalsBoundary:>=",
                "NegateConditionals:negated",
                "NullReturnVals:null"
            ]
        );
        assert_eq!(sorted(25), ["Math:-="]);
        assert_eq!(sorted(27), ["PrimitiveReturns:0"]);
        assert_eq!(sorted(34), ["Math:--"]);
        assert_eq!(sorted(36), ["VoidMethodCall:removed"]);
        for line in [37, 40] {
            assert_eq!(sorted(line), ["NegateConditionals:negated"], "{line}");
        }
        assert_eq!(sorted(41), ["Increments:--"]);
        assert_eq!(
            sorted(43),
            ["NegateConditionals:negated", "NegateConditionals:negated"]
        );
        // The try-with-resources body's return is the compiler's, and
        // `H * 2` is folded: the three additions alone.
        assert_eq!(sorted(47), ["Math:-", "Math:-", "Math:-"]);
    }

    /// Kotlin's forms past the parity fixture's: an `init` block, a
    /// secondary constructor, an object expression, a lambda that
    /// destructures, a Boolean property set, a logger's line, a float, a
    /// `when` and an `if` as values, ranges, infix shifts, collections a
    /// call makes and a `this.` member.
    #[test]
    fn kotlin_forms_list_the_mutants_pit_makes_of_them() {
        let file = "a/K.kt";
        let source = r#"package a

import org.slf4j.LoggerFactory

class K(var count: Int) {
    private val logger = LoggerFactory.getLogger(K::class.java)
    var isOpen = false
    val ratio = 1.5f

    init {
        count = count + 1
    }

    constructor(text: String) : this(text.length * 2) {
        count = count - 1
    }

    fun pairs(map: Map<String, Int>): Int {
        logger.info("pairs " + (count + 1))
        isOpen = true
        val run = object : Runnable {
            override fun run() {
                count = count * 3
            }
        }
        run.run()
        val sizes = map.entries.map { (key, value) -> key.length + value }
        val small = if (count > 2) 1 else 0
        val kind = when (count) {
            1 -> 10
            else -> 20
        }
        val shifted = count shl 2
        val inside = count in 1..small
        val names = setOf("a") + mapOf("b" to 1).keys
        return sizes.size + small + kind + shifted + this.count + names.size + (if (inside) 1 else 0)
    }
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| {
            let mut found = on_line(&listed, file, line);
            found.sort();
            found
        };
        assert_eq!(sorted(11), ["Math:-"]);
        assert_eq!(sorted(15), ["Math:+"]);
        // A logging line: nothing.
        assert!(sorted(19).is_empty(), "{listed:?}");
        assert_eq!(sorted(23), ["Math:/"]);
        assert_eq!(sorted(14), ["Math:/"]);
        // A call on an object whose type the source does not name: not
        // known to return nothing, so not listed.
        assert!(sorted(26).is_empty(), "{listed:?}");
        assert_eq!(sorted(27), ["Math:-"]);
        assert_eq!(
            sorted(28),
            ["ConditionalsBoundary:>=", "NegateConditionals:negated"]
        );
        assert_eq!(sorted(33), ["Math:shr"]);
        assert_eq!(sorted(36).len(), 8, "{listed:?}");
    }

    /// A body that is a `throw` (`get() = throw E()`) returns nothing: no
    /// return mutant, and no value probe around a value of no type.
    #[test]
    fn a_kotlin_body_that_throws_returns_nothing() {
        let file = "a/T.kt";
        let source = "interface T {\n    var border: Boolean\n        get() = throw UnsupportedOperationException()\n        set(value) {}\n    fun size(): Int = throw IllegalStateException()\n    fun count(): Int = 1 + 2 * size()\n}\n";
        let listed = ids(file, source);
        assert!(on_line(&listed, file, 3).is_empty(), "{listed:?}");
        assert!(on_line(&listed, file, 5).is_empty(), "{listed:?}");
        assert!(!on_line(&listed, file, 6).is_empty(), "{listed:?}");
    }

    // Coverage of package B1: Java's constants and types, the JDK methods'
    // types, Kotlin's lambda reads and the Kotlin forms its walk meets.
    mod inference_and_kotlin_forms {
        use super::*;

        /// What `read` says of `expression`, the initializer of a field of
        /// Java class `M`, as the walk sees it in one of `M`'s methods: `M`'s
        /// field `count` (an `int`) and constant `K` (3) and these locals in
        /// scope: `int i`, `long l`, `byte b`, `boolean flag`, `String s`,
        /// `Foo o`, `int[] ints` and `List list`.
        fn java_reading<R>(expression: &str, read: impl FnOnce(&Enumerator, Node) -> R) -> R {
            let source = format!("class M {{\n    Object v = {expression};\n}}\n");
            let tree = crate::jvm_instrumenter::parse(&source, JvmLanguage::Java).expect("parses");
            let index = ProjectIndex::of([("a/M.java", source.as_str())]);
            let mut enumerator = Enumerator {
                source: &source,
                language: JvmLanguage::Java,
                index: &index,
                mutants: Vec::new(),
                scopes: Vec::new(),
                classes: Vec::new(),
                methods: Vec::new(),
                loggers: BTreeSet::new(),
                logging_lines: BTreeSet::new(),
                package: String::new(),
                deferred: Vec::new(),
                root: tree.root_node(),
                names: Names::default(),
                java_7: false,
            };
            let var = |ty: Ty, constant: Option<Constant>| Var {
                ty,
                local: false,
                constant,
            };
            enumerator.classes.push(Class {
                name: "M".into(),
                fields: HashMap::from([
                    ("count".to_owned(), var(Ty::Prim(Prim::Int), None)),
                    (
                        "K".to_owned(),
                        var(Ty::Prim(Prim::Int), Some(Constant::Number(3.0))),
                    ),
                ]),
                ..Class::default()
            });
            enumerator.scopes.push(HashMap::from([
                ("i".to_owned(), var(Ty::Prim(Prim::Int), None)),
                ("l".to_owned(), var(Ty::Prim(Prim::Long), None)),
                ("b".to_owned(), var(Ty::Prim(Prim::Byte), None)),
                ("flag".to_owned(), var(Ty::Prim(Prim::Boolean), None)),
                ("s".to_owned(), var(Ty::Str, None)),
                ("o".to_owned(), var(Ty::Object("Foo".into()), None)),
                ("ints".to_owned(), var(Ty::Object("int[]".into()), None)),
                ("list".to_owned(), var(Ty::Object("List".into()), None)),
            ]));
            let start = source.find(" = ").expect("an initializer") + 3;
            let node = tree
                .root_node()
                .descendant_for_byte_range(start, start + expression.len())
                .expect("the expression");
            assert_eq!(text(node, &source), expression);
            read(&enumerator, node)
        }

        fn constant(expression: &str) -> Option<Constant> {
            java_reading(expression, |enumerator, node| {
                enumerator.java_constant_value(node)
            })
        }

        fn java_type_of(expression: &str) -> Ty {
            java_reading(expression, |enumerator, node| enumerator.java_type_of(node))
        }

        /// The value javac folds a constant expression to (JLS 15.29), where
        /// the file shows every operand is a constant: literals, `char`s,
        /// this class's constants, unary and binary operators, conditionals
        /// and casts to a primitive type or `String`. Anything else is no
        /// constant, among them an operand the file does not know, a division
        /// by zero (javac refuses to fold it) and operator and operand pairs
        /// javac refuses to compile at all.
        #[test]
        fn java_constants_fold_as_javac_folds_them() {
            use Constant::{Bool, Number, Text};
            let folded = [
                (r"'\0'", Some(Number(0.0))),
                ("'a'", Some(Number(97.0))),
                ("K", Some(Number(3.0))),
                ("M.K", Some(Number(3.0))),
                ("+5", Some(Number(5.0))),
                ("6 / 3", Some(Number(2.0))),
                ("7 % 4", Some(Number(3.0))),
                ("1 < 2", Some(Bool(true))),
                ("2 <= 1", Some(Bool(false))),
                ("2 > 1", Some(Bool(true))),
                ("1 >= 2", Some(Bool(false))),
                ("1 == 1", Some(Bool(true))),
                ("1 != 1", Some(Bool(false))),
                ("6 & 3", Some(Number(2.0))),
                ("6 | 3", Some(Number(7.0))),
                ("6 ^ 3", Some(Number(5.0))),
                ("1 << 4", Some(Number(16.0))),
                ("-16 >> 2", Some(Number(-4.0))),
                ("16 >>> 2", Some(Number(4.0))),
                ("true & true", Some(Bool(true))),
                ("true && false", Some(Bool(false))),
                ("false && true", Some(Bool(false))),
                ("true || false", Some(Bool(true))),
                ("false || true", Some(Bool(true))),
                ("false | false", Some(Bool(false))),
                ("true ^ true", Some(Bool(false))),
                ("true != false", Some(Bool(true))),
                ("true == false", Some(Bool(false))),
                ("\"a\" + 1", Some(Text)),
                ("1 + \"a\"", Some(Text)),
                ("true ? 1 : 2", Some(Number(1.0))),
                ("false ? 1 : 2", Some(Number(2.0))),
                ("(String) \"a\"", Some(Text)),
                ("(int) 2.7", Some(Number(2.0))),
                ("(long) -2.7", Some(Number(-2.0))),
                ("(float) 2.5", Some(Number(2.5))),
                ("(double) 2.5", Some(Number(2.5))),
            ];
            for (expression, value) in folded {
                assert_eq!(constant(expression), value, "{expression}");
            }
            let not_constant = [
                "y",
                "this.zz",
                "Other.K",
                "-y",
                "y + 1",
                "1 + y",
                "1 / 0",
                "7 % 0",
                "\"a\" == \"b\"",
                "y ? 1 : 2",
                "true ? y : 2",
                "true ? 1 : y",
                "(Object) 1",
                "(int) y",
                // javac refuses these: no value to give them.
                "-true",
                "true < false",
                "1 + true",
            ];
            for expression in not_constant {
                assert_eq!(constant(expression), None, "{expression}");
            }
        }

        /// Of an `instanceof` that binds a name, where the value it tests
        /// ends and the class it is tested for, as a class literal names it;
        /// one that binds none, and any other condition, has neither.
        #[test]
        fn a_java_binding_names_its_class_as_a_literal_does() {
            let binding = |condition: &str| {
                let source = format!("class A {{ boolean f() {{ return {condition}; }} }}");
                let tree = crate::jvm_instrumenter::parse(&source, JvmLanguage::Java).unwrap();
                let at = source.find(condition).unwrap();
                let node = tree
                    .root_node()
                    .descendant_for_byte_range(at, at + condition.len())
                    .unwrap();
                java_binding(node, &source).map(|(end, class)| (source[at..end].to_owned(), class))
            };
            for (condition, value, class) in [
                ("o instanceof String s", "o", "String"),
                ("f(o)instanceof final String s", "f(o)", "String"),
                (
                    "o instanceof @A(1) java.util.@B List<?> l",
                    "o",
                    "java.util.List",
                ),
                (
                    "e.get() instanceof Map /* its */ .Entry<String, ?> k",
                    "e.get()",
                    "Map.Entry",
                ),
                ("o instanceof int[] a", "o", "int[]"),
                ("o instanceof List<?>[][] a", "o", "List[][]"),
                ("o instanceof int i", "o", "java.lang.Integer"),
                ("o instanceof Point(int x, var y)", "o", "Point"),
                ("o instanceof Box<String>(var s)", "o", "Box"),
            ] {
                assert_eq!(
                    binding(condition),
                    Some((value.to_owned(), class.to_owned())),
                    "{condition}"
                );
            }
            for condition in ["o instanceof String", "o instanceof List<?>", "o == null"] {
                assert_eq!(binding(condition), None, "{condition}");
            }
        }

        /// The type of an expression as far as the file shows it, as javac
        /// types it: literals, names and `this.` fields, an array's `length`
        /// and elements, creations, conditionals (numeric promotion, `null`
        /// taking the other side's type), assignments, unary and binary
        /// operators (comparisons are `boolean`, `+` with a reference is a
        /// `String`, a shift is its left side's promoted type), calls of the
        /// JDK's known methods, lambdas and method references, and `this`.
        #[test]
        fn java_expressions_have_the_types_javac_gives_them() {
            let int = Ty::Prim(Prim::Int);
            let long = Ty::Prim(Prim::Long);
            let boolean = Ty::Prim(Prim::Boolean);
            let function = Ty::Object("Function".into());
            let typed = [
                ("true", boolean.clone()),
                ("null", Ty::Null),
                ("this.count", int.clone()),
                ("this.zz", Ty::Unknown),
                ("o.zz", Ty::Unknown),
                ("ints.length", int.clone()),
                ("s.length", Ty::Unknown),
                ("list.length", Ty::Unknown),
                ("ints[0]", int.clone()),
                ("list[0]", Ty::Unknown),
                ("y[0]", Ty::Unknown),
                ("new int[3]", Ty::Object("[]".into())),
                ("o instanceof String", boolean.clone()),
                ("flag ? 1 : 2L", long.clone()),
                ("flag ? true : false", boolean.clone()),
                ("flag ? 1 : true", Ty::Unknown),
                ("flag ? null : \"x\"", Ty::Str),
                ("flag ? \"x\" : null", Ty::Str),
                ("flag ? y : \"x\"", Ty::Str),
                ("i = 2", int.clone()),
                ("!flag", boolean.clone()),
                ("-b", int.clone()),
                ("-l", long.clone()),
                ("~i", int.clone()),
                ("-y", Ty::Unknown),
                ("i < 2", boolean.clone()),
                ("flag && flag", boolean.clone()),
                ("1 + \"a\"", Ty::Str),
                ("o + 1", Ty::Str),
                ("1 + o", Ty::Str),
                ("i << 2L", int.clone()),
                ("l >> 1", long.clone()),
                ("y >>> 1", Ty::Unknown),
                ("flag & true", boolean.clone()),
                ("i * 2L", long.clone()),
                ("i * y", Ty::Unknown),
                ("Integer.parseInt(s)", int.clone()),
                ("s.trim()", Ty::Str),
                ("make()", Ty::Unknown),
                ("() -> 1", function.clone()),
                ("String::valueOf", function.clone()),
                ("this", Ty::Object("M".into())),
                ("String.class", Ty::Unknown),
            ];
            for (expression, ty) in typed {
                assert_eq!(java_type_of(expression), ty, "{expression}");
            }
        }

        /// The JDK methods whose results' types the source does not name, by
        /// class and name: `Integer.parseInt` is an `int`, `Math`'s are
        /// `double`s but for those whose type follows their arguments', a
        /// map entry's `getKey` is whatever the map holds.
        #[test]
        fn the_jdk_s_methods_have_their_declared_types() {
            let known = [
                (Some("String"), "valueOf", Some(Ty::Str)),
                (Some("Integer"), "parseInt", Some(Ty::Prim(Prim::Int))),
                (Some("Long"), "parseLong", Some(Ty::Prim(Prim::Long))),
                (Some("Double"), "parseDouble", Some(Ty::Prim(Prim::Double))),
                (Some("Math"), "abs", None),
                (Some("Math"), "floorDiv", None),
                (Some("Math"), "sqrt", Some(Ty::Prim(Prim::Double))),
                (Some("entry"), "getKey", None),
                (None, "trim", Some(Ty::Str)),
                (Some("xs"), "size", Some(Ty::Prim(Prim::Int))),
                (Some("n"), "longValue", Some(Ty::Prim(Prim::Long))),
                (Some("n"), "doubleValue", Some(Ty::Prim(Prim::Double))),
                (Some("n"), "floatValue", Some(Ty::Prim(Prim::Float))),
                (Some("s"), "charAt", Some(Ty::Prim(Prim::Char))),
                (Some("s"), "equals", Some(Ty::Prim(Prim::Boolean))),
                (Some("s"), "frobnicate", None),
            ];
            for (object, name, ty) in known {
                assert_eq!(known_method_type(object, name), ty, "{object:?}.{name}");
            }
        }

        /// Whether `n`, a local declared first in a Kotlin function, is read
        /// in a lambda among the statements after it (`body`).
        fn read_later_in_a_lambda(body: &str) -> bool {
            let source = format!("fun f(xs: List<Int>) {{\n    var n = 0\n{body}}}\n");
            let tree =
                crate::jvm_instrumenter::parse(&source, JvmLanguage::Kotlin).expect("parses");
            let start = source.find("var n").expect("the declaration");
            let declaration = tree
                .root_node()
                .descendant_for_byte_range(start, start + "var n = 0".len())
                .expect("the declaration");
            assert_eq!(declaration.kind(), "property_declaration");
            kotlin_read_in_a_later_lambda(declaration, "n", &source)
        }

        /// A local is read in a later lambda by name or by a string's bare
        /// `$n` template; `$n_` and `$nx` name other variables, and a read
        /// outside a lambda, or no statement after the declaration, is no
        /// such read.
        #[test]
        fn a_kotlin_local_is_read_in_a_later_lambda_by_name_or_template() {
            assert!(read_later_in_a_lambda(
                "    xs.forEach { println(\"$n\") }\n"
            ));
            assert!(read_later_in_a_lambda("    xs.forEach { println(n) }\n"));
            assert!(!read_later_in_a_lambda(
                "    xs.forEach { println(\"$n_\") }\n"
            ));
            assert!(!read_later_in_a_lambda(
                "    xs.forEach { println(\"$nx\") }\n"
            ));
            assert!(!read_later_in_a_lambda("    println(n)\n"));
            assert!(!read_later_in_a_lambda(""));
        }

        /// A Kotlin file's mutants, as `enumerate` lists them.
        fn kotlin_mutants(file: &str, source: &str) -> Vec<JvmMutant> {
            let tree = crate::jvm_instrumenter::parse(source, JvmLanguage::Kotlin).expect("parses");
            let index = ProjectIndex::of([(file, source)]);
            enumerate(source, &tree, JvmLanguage::Kotlin, &index)
        }

        /// `+=` and `+` that call a function have no arithmetic mutant:
        /// kotlinc would refuse its `-`, and the build with it. A `val`'s
        /// `+=`, a string or an object added to what the file does not type,
        /// a property the project declares of one class; and the last call
        /// of a lambda whose value is used returns one. A `var`'s, a
        /// number's and an unknown sum's are arithmetic as before.
        #[test]
        fn a_kotlin_operator_that_is_a_function_has_no_arithmetic_mutant() {
            let source = r#"
class Style(val width: Int)
class Cell(val style: Style?, val size2: Int, var total: Long, override val tags: MutableMap<String, Any>)
class Other { val tags = make(); var both = make(); val both = make() }
fun f(c: Cell, lines: Lines, m: Map<String, CompletableFuture<Int>>) {
    val extras = make()
    var sum = make()
    c.tags += more() // val property
    extras += more() // val local
    lines[0] += " " // string
    lines[1] += Import("a" + lines[2]) // object
    lines[2] = lines[3] + " " + lines[4] // nested
    val name = prefix() + simple().replaceFirstChar { it } // first char
    val merged = base() + c.style // property type
    m.mapValues { it.value.await() } // value
    sum += more() // var local
    c.total += more() // var property
    c.both += more() // either
    c.size2 += more() // number
    lines[5] += more() // unknown
    val added = one() + c.size2 // unknown sum
    latch.apply { await() } // unit
}
"#;
            let listed = by_line("F.kt", source);
            let math = |marker: &str| {
                on(&listed, source, marker)
                    .into_iter()
                    .filter(|name| name.starts_with("Math") || name.starts_with("Void"))
                    .collect::<Vec<_>>()
            };
            for marker in [
                "// val property",
                "// val local",
                "// string",
                "// object",
                "// nested",
                "// first char",
                "// property type",
                "// value",
            ] {
                assert_eq!(math(marker), Vec::<String>::new(), "{marker}");
            }
            for marker in [
                "// var local",
                "// var property",
                "// either",
                "// number",
                "// unknown\n",
            ] {
                assert_eq!(math(marker), ["Math:-="], "{marker}");
            }
            assert_eq!(math("// unknown sum"), ["Math:-"]);
            assert_eq!(math("// unit"), ["VoidMethodCall:removed"]);
        }

        /// The 1-based line of the first line of `source` holding `marker`.
        fn line_of(source: &str, marker: &str) -> u32 {
            let at = source.find(marker).expect("the marker");
            source[..at].matches('\n').count() as u32 + 1
        }

        /// Every mutant as (line, `Mutator:descriptor`), sorted.
        fn by_line(file: &str, source: &str) -> Vec<(u32, String)> {
            let mut listed = kotlin_mutants(file, source)
                .iter()
                .map(|mutant| {
                    (
                        mutant.start.0,
                        format!("{}:{}", mutant.mutator.name(), mutant.descriptor),
                    )
                })
                .collect::<Vec<_>>();
            listed.sort();
            listed
        }

        /// The `Mutator:descriptor`s of the line holding `marker`, sorted.
        fn on(listed: &[(u32, String)], source: &str, marker: &str) -> Vec<String> {
            let line = line_of(source, marker);
            listed
                .iter()
                .filter(|(at, _)| *at == line)
                .map(|(_, mutant)| mutant.clone())
                .collect()
        }

        /// Kotlin's declarations: a class with no body, with an empty
        /// constructor and body, an empty object, an enum's entries, an
        /// object's `init` and properties (its static initializer, which PIT
        /// leaves alone), a class nested in an object (its own constructor,
        /// which PIT mutates), secondary constructors with modifiers and with
        /// no body, and a companion's private functions only its
        /// initialization calls, one with a default argument and one called
        /// twice.
        #[test]
        fn kotlin_declarations_list_the_mutants_pit_makes_of_them() {
            let file = "a/Decl.kt";
            let source = r#"package /* the package */ a

class Plain

class Empty() {}

object Blank {}

enum class Kind { ON, OFF }

object Registry {
    var count = 0
    init {
        count = count + 1
    }
    class Entry(val a: Int) {
        val b = a + 1
    }
}

class Built {
    var total = 0
    private constructor(x: Int) : this() {
        total = x * 2
    }
    constructor()
}

class Shared {
    companion object {
        val limit = 2
        private fun twice(n: Int) = n * 2
        val doubled = twice(limit) + twice(limit)
        private fun pad(n: Int = 1) = n + 1
        val padded = pad()
    }
}
"#;
            let listed = by_line(file, source);
            assert_eq!(
                listed,
                [
                    (line_of(source, "val b = a + 1"), "Math:-".to_owned()),
                    (line_of(source, "total = x * 2"), "Math:/".to_owned()),
                ]
            );
            let mutants = kotlin_mutants(file, source);
            assert_eq!(mutants[0].class, "a.Registry$Entry");
            assert_eq!(mutants[0].method, "<init>");
        }

        /// A property's accessors are named as kotlinc names them: `isShut`
        /// and `setOpen` for properties named `isShut` and `isOpen`,
        /// `getIsland` for `island`. A getter returns the property's type
        /// (none where the source does not show it), a getter with no body
        /// is the compiler's, `@NotNull` keeps `null` from a nullable
        /// return, and a `Unit` function's expression body is a statement.
        #[test]
        fn kotlin_accessors_and_expression_bodies_list_the_mutants_pit_makes() {
            let file = "a/Door.kt";
            let source = r#"package a

import org.jetbrains.annotations.NotNull

class Door(private val helper: Helper) {
    var changes = 0
    var isOpen = false
        set(value) {
            changes++
            field = value
        }
    val isShut: Boolean
        get() = !isOpen
    val island: Boolean
        get() = isOpen
    val size
        get() = helper.compute()
    val width: Int = 3
        get
    @NotNull
    fun label(): Helper? = helper.self()
    fun touch(): Unit = ring()
    fun ring() {}
}
"#;
            let listed = by_line(file, source);
            assert_eq!(
                on(&listed, source, "get() = !isOpen"),
                ["BooleanTrueReturnVals:true", "NegateConditionals:negated"]
            );
            assert_eq!(
                on(&listed, source, "get() = isOpen"),
                ["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"]
            );
            for marker in [
                "get() = helper.compute()",
                "val width",
                "        get\n",
                "fun label",
                "fun ring",
            ] {
                assert!(
                    on(&listed, source, marker).is_empty(),
                    "{marker}: {listed:?}"
                );
            }
            assert_eq!(on(&listed, source, "fun touch"), ["VoidMethodCall:removed"]);
            let mutants = kotlin_mutants(file, source);
            let methods_on = |marker: &str| {
                let line = line_of(source, marker);
                mutants
                    .iter()
                    .filter(|mutant| mutant.start.0 == line)
                    .map(|mutant| mutant.method.as_str())
                    .collect::<BTreeSet<_>>()
            };
            assert_eq!(methods_on("changes++"), BTreeSet::from(["setOpen"]));
            assert_eq!(methods_on("get() = !isOpen"), BTreeSet::from(["isShut"]));
            assert_eq!(methods_on("get() = isOpen"), BTreeSet::from(["getIsland"]));
        }

        /// Call statements: a `String`'s own method is the JDK's, whatever
        /// the project declares of that name; a project `inline` function's
        /// call and a constructor's are no calls to remove; `require` and
        /// `check` are inlined, their whole `&&` condition a jump of its own
        /// with the message passed in parentheses too, a project's `check`
        /// with no condition argument nothing more; a lambda's last
        /// statement is a call to remove like any other; and a collection
        /// function's lambda is the method's own code.
        #[test]
        fn kotlin_calls_list_the_mutants_pit_makes_of_them() {
            let file = "a/Calls.kt";
            let source = r#"package a

class Calls {
    fun trim() {}
    inline fun twice(block: () -> Unit) {
        block()
        block()
    }
    fun log() {}
    fun act(s: String, done: Boolean, n: Int, xs: List<Int>) {
        s.trim()
        twice { }
        Calls()
        check(done && s.isEmpty(), { "not done" })
        require(!done)
        require(n > 0)
        xs.forEach { log(); log() }
        xs.forEach { log() }
        val counted = xs.any { it > n }
        val doubled = xs.map { x -> x * 2 }
    }
}

class Gate {
    fun check(): Boolean = true
    fun check(block: () -> Boolean): Boolean = block()
    fun use(done: Boolean) {
        check()
        check { done }
    }
}
"#;
            let listed = by_line(file, source);
            for marker in [
                "s.trim()",
                "twice { }",
                "Calls()",
                "        check()",
                "check { done }",
                "        block()",
            ] {
                assert!(
                    on(&listed, source, marker).is_empty(),
                    "{marker}: {listed:?}"
                );
            }
            assert_eq!(
                on(&listed, source, "check(done"),
                [
                    "NegateConditionals:negated",
                    "NegateConditionals:negated",
                    "NegateConditionals:negated"
                ]
            );
            assert_eq!(
                on(&listed, source, "require(!done)"),
                ["NegateConditionals:negated"]
            );
            assert_eq!(
                on(&listed, source, "require(n > 0)"),
                ["ConditionalsBoundary:>=", "NegateConditionals:negated"]
            );
            assert_eq!(
                on(&listed, source, "{ log(); log() }"),
                ["VoidMethodCall:removed", "VoidMethodCall:removed"]
            );
            assert_eq!(on(&listed, source, "{ log() }"), ["VoidMethodCall:removed"]);
            assert_eq!(
                on(&listed, source, "xs.any"),
                ["ConditionalsBoundary:>=", "NegateConditionals:negated"]
            );
            assert_eq!(on(&listed, source, "xs.map"), ["Math:/"]);
            let mutants = kotlin_mutants(file, source);
            let any = line_of(source, "xs.any");
            assert!(
                mutants
                    .iter()
                    .filter(|mutant| mutant.start.0 == any)
                    .all(|mutant| mutant.method == "act" && mutant.deferred.is_none()),
                "{mutants:?}"
            );
        }

        /// Kotlin's control flow and conditions: branches a constant leaves
        /// out (a second file-level constant included), an `if` with no
        /// branch, loops destructuring their element and over a stepped
        /// range (`Int`s), a `when` with a guard, with no entries and as a
        /// statement, a `try` as statements, a labelled return's value,
        /// chains led by `!` (one jump each), conditions that are an index,
        /// a `this.` property, a call of an operator function or a Boolean
        /// `and`, constant comparisons and arithmetic (folded), operators of
        /// other types (functions), equality with a literal (a jump), and an
        /// infix shift with a comment in it.
        #[test]
        fn kotlin_control_flow_lists_the_mutants_pit_makes_of_it() {
            let file = "a/Flow.kt";
            let source = r#"package a

const val LIMIT = 3
const val DEBUG = false

class Flow(private val bools: BooleanArray, private val vote: Vote) {
    var flag = false
    fun walk(n: Int, xs: List<Int>, pairs: Map<String, Int>, o: Any, other: Boolean) {
        if (DEBUG) {
            log() // left out
        } else {
            log() // kept
        }
        if (true) log() else log()
        if (n > LIMIT) ;
        for ((key, value) in pairs) { log() }
        for (i in 0..10 step 2) {
            val same = i == n
        }
        for ((a, b) in xs zip xs) { }
        when (o) { is String if o.length > 2 -> log() else -> {} }
        when (n) {}
        when (n) {
            1 -> log()
            else -> {}
        }
        try {
            log() // tried
        } catch (e: Exception) {
            log() // caught
        } finally {
            log() // finally
        }
        val parts = xs.map { return@map it + 1 }
        val v = xs[n.inc()]
        val empty = !xs.isEmpty()
        val off = !this.flag
        val first = !bools[0]
        if (bools[1]) log()
        if (this.flag) log()
        val cast = o as String
        val small = 1 < 2
        val hour = 60 * 60
        if (vote + vote) log()
        val scaled = 2 * vote
        val yes = flag == true
        val one = 1 == n
        val shifted = n shl /* by */ 2
        val both = vote and vote
        if (flag and other) log()
        return
    }
    fun log() {}
}

class Vote(val n: Int) {
    operator fun plus(other: Vote): Boolean = n > other.n
    infix fun and(other: Vote): Vote = this
}

operator fun Int.times(vote: Vote): Vote = vote
"#;
            let listed = by_line(file, source);
            let removed = || vec!["VoidMethodCall:removed".to_owned()];
            let negated = || vec!["NegateConditionals:negated".to_owned()];
            let negated_and_removed = || {
                vec![
                    "NegateConditionals:negated".to_owned(),
                    "VoidMethodCall:removed".to_owned(),
                ]
            };
            let compared = || {
                vec![
                    "ConditionalsBoundary:>=".to_owned(),
                    "NegateConditionals:negated".to_owned(),
                ]
            };
            let expected = [
                ("if (DEBUG)", vec![]),
                ("// left out", vec![]),
                ("// kept", removed()),
                ("if (true)", removed()),
                ("if (n > LIMIT)", compared()),
                ("for ((key, value)", removed()),
                ("for (i in", vec![]),
                ("val same", negated()),
                ("for ((a, b)", vec![]),
                (
                    "when (o)",
                    vec![
                        "ConditionalsBoundary:>=".to_owned(),
                        "NegateConditionals:negated".to_owned(),
                        "VoidMethodCall:removed".to_owned(),
                    ],
                ),
                ("when (n) {}", vec![]),
                ("1 -> log()", removed()),
                ("// tried", removed()),
                ("// caught", removed()),
                ("// finally", removed()),
                ("return@map", vec!["Math:-".to_owned()]),
                ("val v =", vec![]),
                ("val empty", negated()),
                ("val off", negated()),
                ("val first", negated()),
                ("if (bools[1])", negated_and_removed()),
                ("if (this.flag)", negated_and_removed()),
                ("val cast", vec![]),
                ("val small", vec![]),
                ("val hour", vec![]),
                ("if (vote + vote)", negated_and_removed()),
                ("val scaled", vec![]),
                ("val yes", negated()),
                ("val one", negated()),
                ("val shifted", vec!["Math:shr".to_owned()]),
                ("val both", vec![]),
                (
                    "if (flag and other)",
                    vec![
                        "Math:or".to_owned(),
                        "NegateConditionals:negated".to_owned(),
                        "VoidMethodCall:removed".to_owned(),
                    ],
                ),
                ("        return\n", vec![]),
            ];
            for (marker, mutants) in expected {
                assert_eq!(on(&listed, source, marker), mutants, "{marker}: {listed:?}");
            }
        }

        /// Forms kotlinc refuses but the grammar reads, walked all the same:
        /// a class's property that destructures has no name to record, and
        /// its initializer is still the constructor's code.
        #[test]
        fn a_kotlin_class_property_that_destructures_is_still_walked() {
            let file = "a/Split.kt";
            let source = "package a\n\nclass Split(p: Pair<Int, Int>, n: Int) {\n    val (a, b) = make(n + 1)\n}\n";
            assert_eq!(by_line(file, source), [(4, "Math:-".to_owned())]);
        }

        /// Kotlin forms inside a function and a class: a local class and a
        /// local function (methods of their own, which PIT mutates), a local
        /// that destructures, a delegated property (no code of the class's
        /// own here), `x in` a range, `until` or `downTo` branched on (two
        /// comparisons the source does not write) and `x in` a list (a
        /// `contains` call's jump), and an empty file.
        #[test]
        fn kotlin_local_declarations_and_in_conditions_list_the_mutants_pit_makes() {
            let file = "a/Local.kt";
            let source = r#"package a

class Local(private val helper: Helper) {
    val name by lazy { helper.name() }
    fun work(n: Int, p: Pair<Int, Int>, xs: List<Int>, gauge: Gauge?) {
        class Counter {
            fun next(k: Int) = k + 1
        }
        fun twice(k: Int) = k * 2
        val (a, b) = p
        if (n in 1..5) log()
        if (n in 0 until 5) log()
        if (n in 5 downTo 0) log()
        if (n in xs) log()
        if (gauge?.ready!!) log()
    }
    fun log() {}
}
"#;
            let listed = by_line(file, source);
            let removed = vec!["VoidMethodCall:removed".to_owned()];
            let expected = [
                ("val name by", vec![]),
                (
                    "fun next",
                    vec!["Math:-".to_owned(), "PrimitiveReturns:0".to_owned()],
                ),
                (
                    "fun twice",
                    vec!["Math:/".to_owned(), "PrimitiveReturns:0".to_owned()],
                ),
                ("val (a, b)", vec![]),
                ("in 1..5", removed.clone()),
                ("in 0 until 5", removed.clone()),
                ("in 5 downTo 0", removed.clone()),
                (
                    "in xs",
                    vec![
                        "NegateConditionals:negated".to_owned(),
                        "VoidMethodCall:removed".to_owned(),
                    ],
                ),
            ];
            for (marker, mutants) in expected {
                assert_eq!(on(&listed, source, marker), mutants, "{marker}: {listed:?}");
            }
            // The `ifeq` on the value `!!` unboxes.
            assert_eq!(
                on(&listed, source, "gauge?.ready"),
                ["NegateConditionals:negated", "VoidMethodCall:removed"]
            );
            // `!` negates the whole of what follows it, once.
            let source = "package a\n\nfun f(n: Node?) {\n    if (!n!!.has(1)) log()\n    if (!n.a().b) log()\n}\n";
            let negated = kotlin_mutants("a/Not.kt", source)
                .into_iter()
                .filter(|mutant| mutant.mutator == Mutator::NegateConditionals)
                .map(|mutant| (mutant.start, mutant.original))
                .collect::<Vec<_>>();
            assert_eq!(
                negated,
                [
                    ((4, 10), "n!!.has(1)".to_owned()),
                    ((5, 10), "n.a().b".to_owned())
                ]
            );
            assert!(kotlin_mutants("a/Empty.kt", "").is_empty());
        }
    }

    /// Every compound assignment's operator, arithmetic in each numeric
    /// type, constants javac folds through `!`, `^`, `==` and `?:`, a
    /// condition a constant decides, and the types of ternaries, unary
    /// operators, `this`, lambdas and a map entry's key.
    #[test]
    fn java_operators_constants_and_types() {
        let file = "a/M.java";
        let source = r#"package a;

import java.util.Map;
import java.util.function.Supplier;

public class M {
    static final boolean A = true;
    static final boolean B = !A ^ (A == false) != true;
    static final int TERNARY = A ? 1 : 2;
    static final boolean DEBUG = false;

    long run(long l, float f, double d, int i, byte b, Map.Entry<String, Integer> e) {
        i *= 2;
        i |= 1;
        i &= 7;
        i >>= 1;
        i <<= 1;
        i /= 3;
        i %= 5;
        i ^= 4;
        i >>>= 1;
        l = l * 3L;
        f = f - 1.5f;
        d = d / 2.0;
        int n = -b;
        boolean not = !A;
        Supplier<M> self = () -> this;
        Object pick = i > 1 ? null : "x";
        long mixed = i > 2 ? 1 : 2L;
        if (DEBUG) {
            i++;
        } else {
            i--;
        }
        if (A) {
            i += 2;
        }
        return l + (long) f + (long) d + n + e.getKey().length() + e.getValue();
    }

    boolean flag(int i) {
        return i > 0 ? true : false;
    }

    boolean constant() {
        return B;
    }
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| {
            let mut found = on_line(&listed, file, line);
            found.sort();
            found
        };
        for line in 7..=10 {
            assert!(sorted(line).is_empty(), "{line}: {listed:?}");
        }
        let expected = [
            (13, "Math:/="),
            (14, "Math:&="),
            (15, "Math:|="),
            (16, "Math:<<="),
            (17, "Math:>>="),
            (18, "Math:*="),
            (19, "Math:*="),
            (20, "Math:&="),
            (21, "Math:<<="),
            (22, "Math:/"),
            (23, "Math:+"),
            (24, "Math:*"),
        ];
        for (line, mutant) in expected {
            assert_eq!(sorted(line), [mutant], "{line}: {listed:?}");
        }
        assert_eq!(sorted(25), ["InvertNegs:removed"]);
        // `if (DEBUG)` leaves its consequence out, `if (A)` its
        // alternative: only the branch that runs is mutated.
        assert_eq!(sorted(27), ["NullReturnVals:null"]);
        for line in [28, 29] {
            assert_eq!(
                sorted(line),
                ["ConditionalsBoundary:>=", "NegateConditionals:negated"]
            );
        }
        // `if (DEBUG)` leaves its consequence out, `if (A)` its
        // alternative: only the branch that runs is mutated.
        assert!(sorted(31).is_empty(), "{listed:?}");
        assert_eq!(sorted(33), ["Increments:++"]);
        assert_eq!(sorted(36), ["Increments:-="]);
        assert_eq!(sorted(38).len(), 6, "{listed:?}");
        // `? true : false` returns false where it does not return true.
        assert_eq!(
            sorted(42),
            [
                "BooleanTrueReturnVals:true",
                "ConditionalsBoundary:>=",
                "NegateConditionals:negated"
            ]
        );
        // `B` folds to true: only its replacement with false.
        assert_eq!(sorted(46), ["BooleanFalseReturnVals:false"]);
    }

    // Coverage of package B2: Kotlin's unary operators and compound
    // assignments, while-loop counters, returns and their tails, folded
    // constants, inferred types, collection inlines and declared nullability.

    /// The ids on `line` of `listed`, sorted.
    fn sorted_on(listed: &[String], file: &str, line: u32) -> Vec<String> {
        let mut found = on_line(listed, file, line);
        found.sort();
        found
    }

    // Coverage of package A: types, return values, the project index, the
    // enumerator's setup and its Java forms, and the helpers they share.

    /// Two mutants that change the same code the same way are one; the same
    /// code changed by another mutator, or to another replacement, is not.
    #[test]
    fn a_mutant_listed_twice_is_one_mutant() {
        let listed = enumerated(
            "A.java",
            "class A {\n    int f(int a, int b) {\n        return a + b;\n    }\n}\n",
        );
        let math = listed
            .iter()
            .find(|mutant| mutant.mutator == Mutator::Math)
            .expect("a + b has a Math mutant")
            .clone();
        let other_replacement = JvmMutant {
            descriptor: format!("{} again", math.descriptor),
            ..math.clone()
        };
        let other_mutator = JvmMutant {
            mutator: Mutator::ConditionalsBoundary,
            ..math.clone()
        };
        let mut twice = listed.clone();
        twice.extend([
            math.clone(),
            other_replacement.clone(),
            other_mutator.clone(),
        ]);
        let once = in_order(twice);
        assert_eq!(once.iter().filter(|mutant| **mutant == math).count(), 1);
        assert!(once.contains(&other_replacement) && once.contains(&other_mutator));
        assert_eq!(once.len(), listed.len() + 2);
    }

    /// A file's mutants as `enumerate` lists them, the file its own project.
    fn enumerated(file: &str, source: &str) -> Vec<JvmMutant> {
        let language = if file.ends_with(".kt") {
            JvmLanguage::Kotlin
        } else {
            JvmLanguage::Java
        };
        let tree = crate::jvm_instrumenter::parse(source, language).expect("parses");
        let index = ProjectIndex::of([(file, source)]);
        enumerate(source, &tree, language, &index)
    }

    /// The mutants starting on `line`, each as `Mutator:descriptor`, sorted.
    fn listed_on(mutants: &[JvmMutant], line: u32) -> Vec<String> {
        let mut found = mutants
            .iter()
            .filter(|mutant| mutant.start.0 == line)
            .map(|mutant| format!("{}:{}", mutant.mutator.name(), mutant.descriptor))
            .collect::<Vec<_>>();
        found.sort();
        found
    }

    /// `-x`, `x++` and `x += y` are arithmetic only where the operand is a
    /// number or of a type the source does not say: an operator function
    /// (`BigDecimal`'s `-`, `BigInteger`'s `++`, a `-` that returns a
    /// Boolean the code branches on) and a string's `+=` are calls, and
    /// `+x` changes nothing.
    #[test]
    fn kotlin_unary_and_compound_operators_follow_the_operand_s_type() {
        let file = "a/U.kt";
        let source = r#"package a

import java.math.BigDecimal
import java.math.BigInteger

class Flag {
    operator fun unaryMinus(): Boolean = true
}

class Counter(var count: Int)

fun neg(b: BigDecimal): BigDecimal {
    return -b
}

fun flagged(flag: Flag): Int {
    if (-flag) return 1
    return 2
}

fun steps(c: Counter, big: BigInteger, x: Int): String {
    var b = big
    b++
    c.count++
    c.count += 2
    var s = ""
    s += "x"
    val p = +x
    return s + b + p
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| sorted_on(&listed, file, line);
        // `BigDecimal.negate()`, returned where the type is not null.
        assert!(sorted(13).is_empty(), "{listed:?}");
        // A Boolean `-flag` branched on: negated, not inverted.
        assert_eq!(
            sorted(17),
            ["NegateConditionals:negated", "PrimitiveReturns:0"]
        );
        assert!(sorted(23).is_empty(), "{listed:?}");
        // Another object's property: of a type the source does not say.
        assert_eq!(sorted(24), ["Math:--"]);
        assert_eq!(sorted(25), ["Math:-="]);
        assert!(sorted(27).is_empty(), "{listed:?}");
        assert!(sorted(28).is_empty(), "{listed:?}");
        assert_eq!(sorted(29), ["EmptyObjectReturnVals:\"\""]);
    }

    /// PIT's loop-counter filter keeps a `while` loop's last statement
    /// unmutated where it increments the local its condition reads first,
    /// the loop's body a block or one statement; it leaves every other
    /// increment of a local `int`, and a loop whose condition is a call or
    /// whose body is empty has no counter to keep.
    #[test]
    fn kotlin_while_loops_keep_their_counter_s_increment() {
        let file = "a/W.kt";
        let source = r#"package a

fun loops(n: Int, items: MutableList<Int>, running: () -> Boolean): Int {
    var k = 0
    k++
    var i = 0
    while (i < n) i++
    var j = 0
    var total = 0
    while (j < n) {
        total += j
        j += 1
    }
    while (k < 0) {
    }
    while (items.isNotEmpty()) {
        items.removeAt(0)
    }
    while (running()) {
    }
    return total + k
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| sorted_on(&listed, file, line);
        assert_eq!(sorted(5), ["Increments:--"]);
        for line in [7, 10, 14] {
            assert_eq!(
                sorted(line),
                ["ConditionalsBoundary:<=", "NegateConditionals:negated"],
                "{line}: {listed:?}"
            );
        }
        assert_eq!(sorted(11), ["Math:-="]);
        assert!(sorted(12).is_empty(), "{listed:?}");
        for line in [16, 19] {
            assert_eq!(sorted(line), ["NegateConditionals:negated"], "{line}");
        }
        assert_eq!(sorted(21), ["Math:-", "PrimitiveReturns:0"]);
    }

    /// A Kotlin return is mutated by its type as PIT chooses, less what it
    /// already returns: a `Boolean?` ending in `true` or a comparison, `""`,
    /// a boxed `0`, `null`, a block's last value. A receiver's `?` is not the
    /// return type's, and a getter of a type the source does not say has
    /// none to mutate by.
    #[test]
    fn kotlin_returns_leave_out_what_the_value_already_is() {
        let file = "a/R.kt";
        let source = r#"package a

class Foo

interface Resettable {
    fun reset()
}

class Box {
    val owner
        get() = Foo()
}

fun positive(x: Int): Boolean? = x > 0
fun yes(): Boolean? = true
fun same(x: Boolean?): Boolean? = x
fun empty(): String = ""
fun echo(x: String): String = x
fun zero(): Int? = 0
fun boxed(x: Int): Int? = x
fun none(): Foo? = null
fun some(): Foo? = Foo()
fun no(): Boolean = false
fun pick(c: Boolean): Int = if (c) { 1 } else { 0 }
fun pickLast(c: Boolean): Int = if (c) { 0 } else { 1 }
fun owner(): Foo = Foo()
fun String?.blank(): Boolean = this == null
fun String.twice(): String = repeat(2)
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| sorted_on(&listed, file, line);
        for line in [6, 10, 11, 17, 19, 21, 26] {
            assert!(sorted(line).is_empty(), "{line}: {listed:?}");
        }
        let expected: [(u32, &[&str]); 11] = [
            (
                14,
                &[
                    "BooleanTrueReturnVals:true",
                    "ConditionalsBoundary:>=",
                    "NegateConditionals:negated",
                ],
            ),
            (15, &["BooleanFalseReturnVals:false"]),
            (
                16,
                &["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"],
            ),
            (18, &["EmptyObjectReturnVals:\"\""]),
            (20, &["EmptyObjectReturnVals:0"]),
            (22, &["NullReturnVals:null"]),
            (23, &["BooleanTrueReturnVals:true"]),
            (24, &["NegateConditionals:negated"]),
            (25, &["NegateConditionals:negated", "PrimitiveReturns:0"]),
            (
                27,
                &["BooleanTrueReturnVals:true", "NegateConditionals:negated"],
            ),
            (28, &["EmptyObjectReturnVals:\"\""]),
        ];
        for (line, mutants) in expected {
            assert_eq!(sorted(line), mutants, "{line}: {listed:?}");
        }
    }

    /// kotlinc folds constants (`6 / 2`, `+2 - 1`, `true && false`, `"a" +
    /// "b"`), so PIT has nothing to mutate in them and nothing in the branch
    /// a constant condition leaves out; a division by zero, an elvis and an
    /// operator a file declares (`!5`) are not folded.
    #[test]
    fn kotlin_constants_fold_as_kotlinc_folds_them() {
        let file = "a/F.kt";
        let source = r#"package a

operator fun Int.not(): Int = -this

operator fun Boolean.unaryPlus(): Boolean = this

class Folds {
    var n = 0

    fun arithmetic(x: Int): Int {
        val a = 6 + 2
        val b = 6 - 2
        val c = 6 * 2
        val d = 6 / 2
        val e = 6 / 0
        val f = 6 % 4
        val g = 6 % 0
        val h = (2 ?: 3) * x
        val i = +2 - 1
        val left = !5 * 2
        val right = 2 * !5
        return a + b + c + d + e + f + g + h + i + left + right
    }

    fun logic(flag: Boolean) {
        if (true && false) n += 1 else n -= 1
        if (false && true) n += 1 else n -= 1
        if (true && true) n += 1 else n -= 1
        if (true || false) n += 1 else n -= 1
        if (false || false) n += 1 else n -= 1
        if (false || true) n += 1 else n -= 1
        if (true == false) n += 1 else n -= 1
        if (true != false) n += 1 else n -= 1
        if (!false) n += 1 else n -= 1
        if (-1 < 0) n += 1 else n -= 1
        if (+1 > 0) n += 1 else n -= 1
        if (1 <= 2) n += 1 else n -= 1
        if (2 > 3) n += 1 else n -= 1
        if (2 >= 3) n += 1 else n -= 1
        if (1 == 2) n += 1 else n -= 1
        if (1 != 2) n += 1 else n -= 1
        val same = (true ?: false) == flag
        val text = "a" == "b"
        val joined = "a" + "b"
    }

    fun lifted(b: Boolean) = +b
}
"#;
        let listed = ids(file, source);
        let sorted = |line: u32| sorted_on(&listed, file, line);
        assert_eq!(sorted(3), ["InvertNegs:removed", "PrimitiveReturns:0"]);
        assert_eq!(
            sorted(5),
            ["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"]
        );
        for line in [11, 12, 13, 14, 16, 19] {
            assert!(sorted(line).is_empty(), "{line}: {listed:?}");
        }
        for line in [15, 17] {
            assert_eq!(sorted(line), ["Math:*"], "{line}: {listed:?}");
        }
        for line in [18, 20, 21] {
            assert_eq!(sorted(line), ["Math:/"], "{line}: {listed:?}");
        }
        // Only the branch the constant condition takes: `n += 1` where it
        // is true, `n -= 1` where it is false.
        let taken = [
            (26, false),
            (27, false),
            (28, true),
            (29, true),
            (30, false),
            (31, true),
            (32, false),
            (33, true),
            (34, true),
            (35, true),
            (36, true),
            (37, true),
            (38, false),
            (39, false),
            (40, false),
            (41, true),
        ];
        for (line, condition) in taken {
            let branch = if condition { "Math:-=" } else { "Math:+=" };
            assert_eq!(sorted(line), [branch], "{line}: {listed:?}");
        }
        assert_eq!(sorted(42), ["NegateConditionals:negated"]);
        assert!(sorted(43).is_empty(), "{listed:?}");
        assert!(sorted(44).is_empty(), "{listed:?}");
        assert_eq!(
            sorted(47),
            ["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"]
        );
    }

    /// An expression body's return type is the expression's: a literal's,
    /// a cast's, an `if`'s or a `when`'s branches' where they agree (boxed
    /// where one is `null`), an elvis's, a `!!`'s, a negation's, and a
    /// library call's that the walker knows; none where branches disagree.
    #[test]
    fn kotlin_expression_bodies_return_the_expression_s_type() {
        let file = "a/E.kt";
        let source = r#"package a

import java.math.BigDecimal
import kotlin.math.abs

fun ratio() = 1.5
fun letter() = 'a'
fun cast(x: Any) = x as String
fun mixed(c: Boolean, i: Int, l: Long) = if (c) i else l
fun boolOrInt(c: Boolean) = if (c) true else 1
fun intOrBool(c: Boolean) = if (c) 1 else true
fun maybe(c: Boolean) = if (c) 1 else null
fun maybeNot(c: Boolean) = if (c) null else 1
fun maybeText(c: Boolean) = if (c) "x" else null
fun known(c: Boolean, x: Int) = if (c) 1 else abs(x)
fun unit(c: Boolean, x: Any) = if (c) x as Unit else x.hashCode()
fun braced(c: Boolean) = if (c) { 1 } else { 2 }
fun kinds(c: Boolean) = when {
    c -> "a"
    else -> 2
}
fun orZero(x: Int?, y: Int) = x ?: y
fun orText(s: String?, d: String) = s ?: d
fun lookup(m: Map<String, Int>, y: Int) = m["a"] ?: y
fun sure(x: Int?) = x!!
fun sureText(s: String?) = s!!
fun negByte(b: Byte) = -b
fun negBig(b: BigDecimal) = -b
fun table() = mapOf("a" to 1)
fun asDouble(x: Int) = x.toDouble()
fun asFloat(x: Int) = x.toFloat()
fun asText(x: Int) = x.toString()
fun starts(s: String) = s.startsWith("a")
"#;
        let listed = ids(file, source);
        // The return mutants on `line`: what the type decides.
        let returns = |line: u32| {
            let mut found = on_line(&listed, file, line)
                .into_iter()
                .filter(|id| id.contains("Return"))
                .collect::<Vec<_>>();
            found.sort();
            found
        };
        let zero = ["PrimitiveReturns:0"];
        let text = ["EmptyObjectReturnVals:\"\""];
        let boxed_zero = ["EmptyObjectReturnVals:0"];
        for line in [6, 7, 15, 17, 22, 24, 25, 27, 30, 31] {
            assert_eq!(returns(line), zero, "{line}: {listed:?}");
        }
        for line in [8, 14, 23, 26, 32] {
            assert_eq!(returns(line), text, "{line}: {listed:?}");
        }
        for line in [12, 13] {
            assert_eq!(returns(line), boxed_zero, "{line}: {listed:?}");
        }
        for line in [9, 10, 11, 16, 18, 28] {
            assert!(returns(line).is_empty(), "{line}: {listed:?}");
        }
        assert_eq!(returns(29), ["EmptyObjectReturnVals:emptyMap"]);
        assert_eq!(
            returns(33),
            ["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"]
        );
        // `-b` of a `Byte` is an `Int` negated; of a `BigDecimal`, a call.
        assert_eq!(
            on_line(&listed, file, 27)
                .into_iter()
                .filter(|id| id.starts_with("InvertNegs"))
                .count(),
            1
        );
        assert!(on_line(&listed, file, 28).is_empty(), "{listed:?}");
    }

    /// A range is an object (`(0 until n) + 5` is a list's `plus`); an
    /// infix call of another name, a call through a parenthesized value,
    /// `coerceIn` and `sumOf` are of no type the walker knows. A lambda kept
    /// as a value runs later, in a method of its own; one passed to a
    /// collection function kotlinc inlines is the enclosing method's code.
    #[test]
    fn kotlin_ranges_calls_and_lambdas_as_values() {
        let file = "a/L.kt";
        let source = r#"package a

fun ranges(n: Int, a: List<Int>, b: List<Int>, g: () -> Int, x: Int, xs: List<Int>) {
    val listed = (0 until n) + 5
    val commented = 0 /* from */ until n
    val zipped = a zip b
    val called = (g)()
    val low = x.coerceIn(0, 9)
    val total = xs.sumOf { it }
    val square = { y: Int -> y * y }
    val ref = ::ranges
    val big = xs.any { it > 2 }
}
"#;
        let index = ProjectIndex::of([(file, source)]);
        let mutants = crate::jvm_strong::file_mutants(file, source, &index)
            .expect("parses")
            .mutants;
        let on = |line: u32| {
            mutants
                .iter()
                .filter(|mutant| mutant.start.0 == line)
                .collect::<Vec<_>>()
        };
        for line in [4, 5, 6, 7, 8, 11] {
            assert!(on(line).is_empty(), "{line}: {:?}", on(line));
        }
        let square = on(10);
        assert_eq!(square.len(), 1, "{square:?}");
        assert_eq!(square[0].mutator, Mutator::Math);
        assert_eq!(square[0].method, "ranges$lambda");
        assert!(square[0].deferred.is_some());
        let mut inlined = on(12)
            .iter()
            .map(|mutant| (mutant.mutator, mutant.method.as_str(), mutant.deferred))
            .collect::<Vec<_>>();
        inlined.sort_by_key(|(mutator, _, _)| *mutator);
        assert_eq!(
            inlined,
            [
                (Mutator::ConditionalsBoundary, "ranges", None),
                (Mutator::NegateConditionals, "ranges", None),
            ]
        );
    }

    /// Every node of `kind` in `node`'s subtree, in source order.
    fn all_of<'t>(node: Node<'t>, kind: &str, out: &mut Vec<Node<'t>>) {
        if node.kind() == kind {
            out.push(node);
        }
        for child in named_children(node) {
            all_of(child, kind, out);
        }
    }

    /// Each primitive's Java name, Kotlin's names for the small ones, and
    /// that `boolean` is neither numeric nor ranked in numeric promotion.
    #[test]
    fn primitives_by_name_and_by_rank() {
        let all = [
            Prim::Boolean,
            Prim::Byte,
            Prim::Short,
            Prim::Char,
            Prim::Int,
            Prim::Long,
            Prim::Float,
            Prim::Double,
        ];
        assert_eq!(
            all.map(Prim::java),
            [
                "boolean", "byte", "short", "char", "int", "long", "float", "double"
            ]
        );
        for prim in all {
            assert_eq!(Prim::from_java(prim.java()), Some(prim));
        }
        assert_eq!(kotlin_type("Byte"), Ty::Prim(Prim::Byte));
        assert_eq!(kotlin_type("Short?"), Ty::Boxed(Prim::Short));
        assert!(!Prim::Boolean.numeric() && Prim::Char.numeric());
        assert_eq!(Prim::Boolean.rank(), 0);
        assert_eq!(Prim::Boolean.promote(Prim::Byte), Prim::Int);
    }

    /// Kotlin's function types, `Unit` and `Nothing`, and which types are
    /// known references.
    #[test]
    fn kotlin_types_as_written() {
        assert_eq!(kotlin_type("(Int) -> Unit"), Ty::Object("Function".into()));
        assert_eq!(
            kotlin_type("((Int) -> Unit)?"),
            Ty::Object("Function".into())
        );
        assert_eq!(kotlin_type("(String)"), Ty::Str);
        assert_eq!(kotlin_type("Unit"), Ty::Void);
        assert_eq!(kotlin_type("Nothing"), Ty::Nothing);
        assert_eq!(kotlin_type("Nothing?"), Ty::Object("Void".into()));
        assert_eq!(
            kotlin_type("kotlin.collections.List<Int>"),
            Ty::Object("List".into())
        );
        for reference in [Ty::Str, Ty::Object("List".into()), Ty::Null] {
            assert!(reference.known_reference(), "{reference:?}");
        }
        for other in [
            Ty::Boxed(Prim::Int),
            Ty::Prim(Prim::Int),
            Ty::Unknown,
            Ty::Void,
        ] {
            assert!(!other.known_reference(), "{other:?}");
        }
    }

    /// The empty value PIT's `EMPTY_RETURNS` returns for a type: a boxed
    /// number's zero, none for a boxed `Boolean` or `Byte`, a primitive or
    /// `null`, and Kotlin's mutable collections only in Kotlin.
    #[test]
    fn empty_values_by_type_and_language() {
        let java = JvmLanguage::Java;
        let kotlin = JvmLanguage::Kotlin;
        assert_eq!(
            empty_value(&Ty::Boxed(Prim::Int), java),
            Some(ReturnValue::BoxedZero(Prim::Int))
        );
        assert_eq!(empty_value(&Ty::Boxed(Prim::Boolean), java), None);
        assert_eq!(empty_value(&Ty::Boxed(Prim::Byte), java), None);
        assert_eq!(empty_value(&Ty::Prim(Prim::Int), java), None);
        assert_eq!(empty_value(&Ty::Null, java), None);
        assert_eq!(empty_value(&Ty::Str, java), Some(ReturnValue::EmptyString));
        let mutable = Ty::Object("MutableList".into());
        assert_eq!(empty_value(&mutable, kotlin), Some(ReturnValue::EmptyList));
        assert_eq!(empty_value(&mutable, java), None);
        assert_eq!(empty_value(&Ty::Object("Optional".into()), kotlin), None);
    }

    /// Library calls whose result is known: `List.set(i, e)` keeps one,
    /// `set` with another count is a setter, `await()` alone returns
    /// nothing, and a name the lists do not hold is unknown.
    #[test]
    fn library_calls_known_to_return_nothing() {
        assert_eq!(known_void("set", 2), Some(false));
        assert_eq!(known_void("set", 1), Some(true));
        assert_eq!(known_void("add", 2), Some(true));
        assert_eq!(known_void("add", 1), Some(false));
        assert_eq!(known_void("await", 0), Some(true));
        assert_eq!(known_void("await", 1), None);
        assert_eq!(known_void("println", 1), Some(true));
        assert_eq!(known_void("frobnicate", 0), None);
    }

    /// PIT's replacement of each shift, Kotlin's infix names included, and
    /// none for an operator it does not mutate.
    #[test]
    fn math_replacements_of_shifts() {
        assert_eq!(math_of(">>>"), Some(("<<", "ushr")));
        assert_eq!(math_of("ushr"), Some(("<<", "ushr")));
        assert_eq!(math_of(">>"), Some(("<<", "shr")));
        assert_eq!(math_of("&&"), None);
        assert_eq!(compare_helper("=="), None);
    }

    /// Numeric literals in Java's and Kotlin's spellings, and those whose
    /// digits do not fit their base.
    #[test]
    fn numeric_literals_and_their_types() {
        assert_eq!(number_literal("1.5d"), Some((1.5, Prim::Double)));
        assert_eq!(number_literal("2e3"), Some((2000.0, Prim::Double)));
        assert_eq!(number_literal("2.5f"), Some((2.5, Prim::Float)));
        assert_eq!(number_literal("0x1F"), Some((31.0, Prim::Int)));
        assert_eq!(number_literal("0x1fL"), Some((31.0, Prim::Long)));
        assert_eq!(number_literal("0b101u"), Some((5.0, Prim::Int)));
        assert_eq!(number_literal("017"), Some((15.0, Prim::Int)));
        assert_eq!(number_literal("1_000"), Some((1000.0, Prim::Int)));
        for broken in ["0xZZ", "0b12", "09", "1.2.3"] {
            assert_eq!(number_literal(broken), None, "{broken}");
        }
    }

    /// Type arguments split at their top level, and what a type variable's
    /// name looks like.
    #[test]
    fn type_arguments_and_type_variables() {
        assert_eq!(split_type_arguments(""), [""]);
        assert_eq!(
            split_type_arguments("Map<K, V>, String"),
            ["Map<K, V>", "String"]
        );
        assert!(is_type_variable("T"));
        assert!(!is_type_variable("TT"));
        assert!(!is_type_variable("t"));
    }

    /// What a lambda returns by the JDK method it is passed to: `mapToLong`'s
    /// a `long`, `map`'s the body's type boxed, nothing known for a body of
    /// unknown type or a method the JDK list does not hold.
    #[test]
    fn lambda_returns_by_the_method_taking_them() {
        assert_eq!(
            functional_return("mapToLong", || None),
            Some(Ty::Prim(Prim::Long))
        );
        assert_eq!(
            functional_return("thenComparingDouble", || None),
            Some(Ty::Prim(Prim::Double))
        );
        assert_eq!(
            functional_return("map", || Some(Ty::Prim(Prim::Int))),
            Some(Ty::Boxed(Prim::Int))
        );
        assert_eq!(functional_return("map", || Some(Ty::Unknown)), None);
        assert_eq!(functional_return("map", || Some(Ty::Str)), Some(Ty::Str));
        assert_eq!(functional_return("forEach", || None), Some(Ty::Void));
        assert_eq!(functional_return("frobnicate", || None), None);
    }

    /// What a lambda returns by the functional type it is assigned to: the
    /// primitive interfaces', the type argument's, the body's where the
    /// argument is a type variable, and nothing where no argument is
    /// written or the interface is not a functional one.
    #[test]
    fn lambda_returns_by_their_functional_type() {
        let none = || None;
        assert_eq!(
            functional_type_return("LongSupplier", none),
            Some(Ty::Prim(Prim::Long))
        );
        assert_eq!(
            functional_type_return("java.util.function.DoubleSupplier", none),
            Some(Ty::Prim(Prim::Double))
        );
        assert_eq!(functional_type_return("Runnable", none), Some(Ty::Void));
        assert_eq!(functional_type_return("Function", none), None);
        assert_eq!(functional_type_return("Comparable<T>", none), None);
        assert_eq!(
            functional_type_return("Function<String, Integer>", none),
            Some(Ty::Boxed(Prim::Int))
        );
        assert_eq!(
            functional_type_return("BiFunction<A, B, List<String>>", none),
            Some(Ty::Object("List".into()))
        );
        assert_eq!(
            functional_type_return("Supplier<T>", || Some(Ty::Prim(Prim::Int))),
            Some(Ty::Boxed(Prim::Int))
        );
        assert_eq!(
            functional_type_return("Supplier<T>", || Some(Ty::Object("E".into()))),
            Some(Ty::Object("Object".into()))
        );
        assert_eq!(
            functional_type_return("Supplier<T>", || Some(Ty::Object("Foo".into()))),
            None
        );
        assert_eq!(functional_type_return("Supplier<?>", none), None);
    }

    /// A call key matches a declaration of its name and parameter count, or
    /// of any count where the declaration takes a variable number.
    #[test]
    fn calls_match_declarations_by_name_and_count() {
        assert!(calls_declaration("f/1", "f/1"));
        assert!(calls_declaration("f/3", "f/*"));
        assert!(!calls_declaration("f/1", "f/2"));
        assert!(!calls_declaration("g/1", "f/1"));
        assert_eq!(declaration_key("f", None), "f/*");
    }

    /// The JDK's functional interfaces named anywhere in a type, an
    /// underscore being part of a name.
    #[test]
    fn functional_types_by_name() {
        assert!(names_functional_type("Runnable"));
        assert!(names_functional_type("Map<String, My_Supplier>"));
        assert!(names_functional_type("IntBinaryOperator"));
        assert!(!names_functional_type("Supplier_Of"));
        assert!(!names_functional_type("String"));
    }

    /// A type as written, less its annotations and their arguments, nested
    /// parentheses included.
    #[test]
    fn types_without_their_annotations() {
        assert_eq!(without_annotations(""), "");
        assert_eq!(without_annotations("int"), "int");
        assert_eq!(without_annotations("@Nullable String"), "String");
        assert_eq!(without_annotations("@a.b_C String"), "String");
        assert_eq!(
            without_annotations("@Size(max = (2)) List<@NonNull String>"),
            "List< String>"
        );
        assert_eq!(without_annotations("String @"), "String");
        assert_eq!(without_annotations("@A(1"), "");
        assert_eq!(without_annotations("@A("), "");
    }

    /// The name a loop's condition reads first: through an increment and
    /// parentheses, and none where it starts with a call or a field.
    #[test]
    fn the_name_a_condition_reads_first() {
        let source = "class A { void f() { while (i++ < n) {} while ((j) > 0) {} while (check(i)) {} while (a.b < 3) {} } }";
        let tree = crate::jvm_instrumenter::parse(source, JvmLanguage::Java).expect("parses");
        let mut loops = Vec::new();
        all_of(tree.root_node(), "while_statement", &mut loops);
        let read = loops
            .iter()
            .map(|node| {
                first_read(
                    node.child_by_field_name("condition").expect("condition"),
                    source,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            read,
            [Some("i".to_owned()), Some("j".to_owned()), None, None]
        );
    }

    /// A Java method's parameter count: none fixed with varargs, a comment
    /// and a receiver parameter not counted.
    #[test]
    fn java_parameter_counts() {
        let source = "class A { void f(/* c */ int x, int... ys) {} void g(A this, int x) {} }";
        let tree = crate::jvm_instrumenter::parse(source, JvmLanguage::Java).expect("parses");
        let mut methods = Vec::new();
        all_of(tree.root_node(), "method_declaration", &mut methods);
        let arities = methods
            .iter()
            .map(|method| {
                java_arity(
                    method
                        .child_by_field_name("parameters")
                        .expect("parameters"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(arities, [None, Some(1)]);
    }

    /// A Kotlin function's return type as written: none for an abstract one
    /// without a type, or for an expression body without one.
    #[test]
    fn kotlin_written_return_types() {
        let source = "interface I { fun f() }\nfun g(): Int = 1\nfun h() = 1\n";
        let tree = crate::jvm_instrumenter::parse(source, JvmLanguage::Kotlin).expect("parses");
        let mut functions = Vec::new();
        all_of(tree.root_node(), "function_declaration", &mut functions);
        let written = functions
            .iter()
            .map(|function| kotlin_written_return(*function, source))
            .collect::<Vec<_>>();
        assert_eq!(written, [None, Some("Int".to_owned()), None]);
    }

    /// The project index reads Java and Kotlin (a `.kts` script too), skips
    /// a file that does not parse, and answers for overloads: a Kotlin
    /// `vararg` takes any count, an abstract `fun` returns nothing,
    /// declarations that disagree on `void` say nothing, and a lambda's
    /// parameter type is known only where every overload with a functional
    /// type there agrees.
    #[test]
    fn the_project_index_across_files_and_overloads() {
        let empty = ProjectIndex::of(std::iter::empty::<(&str, &str)>());
        assert!(empty.methods.is_empty() && empty.classes.is_empty());
        let index = ProjectIndex::of([
            ("a/Bad.java", "class Bad {"),
            (
                "a/build.gradle.kts",
                "inline fun <T> measure(block: () -> T): T = block()\nfun each(vararg xs: Int) {}\ninterface Resettable { fun reset() }\nobject Registry { fun size(): Int = 0 }\n",
            ),
            (
                "a/A.java",
                "class A { void on(Runnable r) {} void put(String key, Runnable r) {} void run(String name, Runnable... tasks) {} int mixed(int x) { return x; } }",
            ),
            (
                "a/B.java",
                "class B { void on(Runnable r) {} void mixed(int x) {} }",
            ),
            (
                "a/C.java",
                "class C { void on(java.util.function.Supplier<String> s) {} }",
            ),
        ]);
        assert!(!index.classes.contains("Bad"), "{:?}", index.classes);
        for class in ["Registry", "Resettable", "A", "B", "C"] {
            assert!(
                index.classes.contains(class),
                "{class}: {:?}",
                index.classes
            );
        }
        assert!(index.inline("measure"));
        assert!(!index.inline("each"));
        assert_eq!(index.methods["each"][0].arity, None);
        assert_eq!(index.void_call("each", 3, None), Some(true));
        assert_eq!(index.void_call("reset", 0, None), Some(true));
        assert_eq!(index.void_call("mixed", 1, None), None);
        assert_eq!(index.void_call("mixed", 1, Some("B")), Some(true));
        assert_eq!(index.parameter_type("on", 1, 0), None);
        assert_eq!(index.parameter_type("put", 2, 0), None);
        assert_eq!(index.parameter_type("put", 2, 1), Some("Runnable"));
        assert_eq!(index.parameter_type("run", 3, 2), None);
        assert_eq!(index.parameter_type("absent", 1, 0), None);
    }

    /// A Java file of bare statements (a script, which tree-sitter reads as
    /// a program) declares, increments and returns outside any method:
    /// nothing PIT could mutate.
    #[test]
    fn statements_outside_a_class_list_nothing() {
        let listed = enumerated("a/S.java", "int x = 1;\nx++;\nreturn x + 1;\n");
        assert!(listed.is_empty(), "{listed:?}");
    }

    /// A package named under an annotation, a record's compact constructor
    /// (no parameters of its own), a receiver parameter, a `return;` and a
    /// `for (;;);` with nothing in it.
    #[test]
    fn java_declarations_without_the_usual_parts() {
        let source = r#"@Deprecated
package a.b;

record R(int a) {
    R {
        if (a < 0) {
            throw new IllegalArgumentException();
        }
    }
}

class C {
    void g(C this, int x) {
        x++;
        return;
    }

    void spin() {
        for (;;);
    }
}
"#;
        let listed = enumerated("a/b/R.java", source);
        assert_eq!(
            listed_on(&listed, 6),
            ["ConditionalsBoundary:<=", "NegateConditionals:negated"]
        );
        for mutant in listed.iter().filter(|mutant| mutant.start.0 == 6) {
            assert_eq!(
                (mutant.class.as_str(), mutant.method.as_str()),
                ("a.b.R", "<init>")
            );
        }
        // `x` is a local `int` though a receiver parameter comes first.
        assert_eq!(listed_on(&listed, 14), ["Increments:--"]);
        assert_eq!(listed.len(), 3, "{listed:?}");
    }

    /// A logger whose type is written with its package, and a line that
    /// calls a logger factory directly: PIT's logging filter drops both
    /// lines.
    #[test]
    fn java_logging_lines_by_qualified_type_and_by_factory() {
        let source = r#"package a;

import org.slf4j.LoggerFactory;

class L {
    private static final org.slf4j.Logger LOG = LoggerFactory.getLogger(L.class);
    int count;

    void log() {
        LOG.info("n" + (count + 1));
        LoggerFactory.getLogger(L.class).warn("m" + (count - 1));
        count = count * 2;
    }
}
"#;
        let listed = enumerated("a/L.java", source);
        assert!(listed_on(&listed, 10).is_empty(), "{listed:?}");
        assert!(listed_on(&listed, 11).is_empty(), "{listed:?}");
        assert_eq!(listed_on(&listed, 12), ["Math:/"]);
    }

    /// Conditions and assignments: a body a constant `while` never runs, a
    /// non-short-circuit `&` jumped on, a constant one that is not, compound
    /// assignments as values (an `IINC`) and past `IINC`'s range or by a
    /// fraction (arithmetic), a final field boxed (no constant), a final
    /// local that is one, an assignment jumped on, `+=` on references, and
    /// the returns javac folds to a constant.
    #[test]
    fn java_conditions_assignments_and_constant_returns() {
        let source = r#"package a;

class D {
    static final boolean DEBUG = false;
    static final int LIMIT = 3;
    static final Integer BOX = 5;
    boolean ready;

    int run(int i, boolean x, boolean y) {
        while (DEBUG) {
            i++;
        }
        if (x & y) {
            i--;
        }
        if (DEBUG & LIMIT > 2) {
            i++;
        }
        int j = (i += 2) * 3;
        int k = (i -= 3);
        int m = (i -= 40000);
        i += 2.5;
        int unset;
        unset = i + BOX;
        final int twice = LIMIT * 2;
        if (twice > 5) {
            i--;
        }
        boolean b;
        if (b = x) {
            i++;
        }
        Object o = "a";
        o += "b";
        String s = "c";
        s += "d";
        return i + j + k + m + unset;
    }

    boolean big() {
        return LIMIT > 2;
    }

    boolean small() {
        return LIMIT < 2;
    }

    boolean on() {
        return !DEBUG;
    }

    Boolean yes() {
        return Boolean.TRUE;
    }

    boolean isReady() {
        return this.ready;
    }
}
"#;
        let listed = enumerated("a/D.java", source);
        let expected: [(u32, &[&str]); 25] = [
            (10, &[]),
            (11, &[]),
            (13, &["Math:|", "NegateConditionals:negated"]),
            (14, &["Increments:++"]),
            (16, &[]),
            (17, &[]),
            (19, &["Increments:-=", "Math:/"]),
            (20, &["Increments:+="]),
            (21, &["Math:+="]),
            (22, &["Math:-="]),
            (24, &["Math:-"]),
            (25, &[]),
            (26, &[]),
            (27, &["Increments:++"]),
            (30, &["NegateConditionals:negated"]),
            (31, &["Increments:--"]),
            (34, &[]),
            (36, &[]),
            (
                37,
                &["Math:-", "Math:-", "Math:-", "Math:-", "PrimitiveReturns:0"],
            ),
            (41, &["BooleanFalseReturnVals:false"]),
            (45, &["BooleanTrueReturnVals:true"]),
            (49, &["BooleanFalseReturnVals:false"]),
            (53, &["BooleanFalseReturnVals:false"]),
            (
                57,
                &["BooleanFalseReturnVals:false", "BooleanTrueReturnVals:true"],
            ),
            (4, &[]),
        ];
        for (line, mutants) in expected {
            assert_eq!(listed_on(&listed, line), mutants, "{line}: {listed:?}");
        }
        // An `IINC` read as a value is written as a compound assignment.
        let forms = listed
            .iter()
            .filter(|mutant| {
                mutant.mutator == Mutator::Increments && matches!(mutant.start.0, 19 | 20)
            })
            .map(|mutant| mutant.placement.form.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            forms,
            [
                Form::Compound {
                    from: "+=",
                    to: "-=",
                    stands: Stands::AsValue
                },
                Form::Compound {
                    from: "-=",
                    to: "+=",
                    stands: Stands::AsValue
                }
            ]
        );
    }

    /// Static initialisation: an interface's and an annotation type's
    /// constants, an enum's static members and its instance field (set in
    /// a constructor the static initializer calls only where the enum
    /// declares one), a static functional field's lambda (mutated), one in
    /// another static field and one in a static block (not), and the
    /// anonymous classes static code creates (their methods mutated).
    #[test]
    fn java_static_initialisation() {
        let source = r#"package a;

import java.util.function.Function;

interface I {
    int Y = 2;

    default boolean big() {
        return Y > 1;
    }
}

@interface Ann {
    int X = 1 + 2;
}

enum E {
    A, B;
    static int created = 0;
    int weight = created + 1;
    static {
        created++;
    }
}

enum F {
    C(1);
    private final int code;
    int extra = seed() + 2;
    F(int code) {
        this.code = code * 2;
    }
    static int seed() {
        return 4;
    }
}

class S {
    static int base;
    static final Function<Integer, Integer> NEXT = x -> x + 1;
    static final Object HELD = wrap(() -> base * 3);
    static final Runnable TASK = new Runnable() {
        int runs = 1 + base;
        public void run() {
            base = base - 1;
        }
    };
    static {
        Runnable later = () -> { base++; };
        new Thread(new Runnable() {
            public void run() {
                base--;
            }
        }).start();
    }

    static Object wrap(java.util.function.Supplier<Integer> s) {
        return s;
    }
}
"#;
        let listed = enumerated("a/E.java", source);
        let expected: [(u32, &[&str]); 15] = [
            (9, &["BooleanFalseReturnVals:false"]),
            (14, &[]),
            (18, &[]),
            (19, &[]),
            (20, &["Math:-"]),
            (22, &[]),
            (29, &[]),
            (31, &[]),
            (34, &["PrimitiveReturns:0"]),
            (40, &["EmptyObjectReturnVals:0", "Math:-"]),
            (41, &[]),
            (45, &["Math:+"]),
            (49, &[]),
            (52, &["Math:++"]),
            (58, &["NullReturnVals:null"]),
        ];
        for (line, mutants) in expected {
            assert_eq!(listed_on(&listed, line), mutants, "{line}: {listed:?}");
        }
        let method_on = |line: u32| {
            listed
                .iter()
                .filter(|mutant| mutant.start.0 == line)
                .map(|mutant| mutant.method.as_str())
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(method_on(20), BTreeSet::from(["<init>"]));
        assert_eq!(method_on(40), BTreeSet::from(["lambda$static$"]));
        assert_eq!(method_on(45), BTreeSet::from(["run"]));
        assert_eq!(method_on(52), BTreeSet::from(["run"]));
    }

    /// Lambdas the enumeration cannot type from where they are passed (a
    /// constructor's argument, a cast, a returned value), and call
    /// statements on a `String` (the JDK's, whatever the project declares
    /// of the name) and on `this`.
    #[test]
    fn java_lambdas_without_a_known_target_and_call_receivers() {
        let source = r#"package a;

class W {
    int count;

    void work() {
        count++;
    }

    void trim() {
    }

    Runnable task() {
        return () -> { count++; };
    }

    void start(String name) {
        new Thread(() -> work()).start();
        Object held = (Runnable) () -> work();
        name.trim();
        this.trim();
    }
}
"#;
        let listed = enumerated("a/W.java", source);
        assert_eq!(listed_on(&listed, 7), ["Math:--"]);
        assert_eq!(listed_on(&listed, 14), ["Math:--", "NullReturnVals:null"]);
        // A lambda whose body calls a method that returns nothing returns
        // nothing itself: PIT removes the call in its synthetic method.
        assert_eq!(
            listed_on(&listed, 18),
            ["VoidMethodCall:removed", "VoidMethodCall:removed"],
            "{listed:?}"
        );
        assert_eq!(
            listed_on(&listed, 19),
            ["VoidMethodCall:removed"],
            "{listed:?}"
        );
        assert!(listed_on(&listed, 20).is_empty(), "{listed:?}");
        assert_eq!(listed_on(&listed, 21), ["VoidMethodCall:removed"]);
    }

    /// Loop counters PIT's filter keeps or drops: a `for` with no condition
    /// or one that starts with a call keeps its increment; an update that
    /// is an assignment or a call has no `IINC` to drop; a `while` whose
    /// body is one increment drops it, and one whose body is an `if`, an
    /// empty block or a call has nothing to drop.
    #[test]
    fn java_loop_counters() {
        let source = r#"package a;

class Loops {
    void run(int n) {
        for (int i = 0; ; i++) {
            if (i > n) {
                break;
            }
        }
        for (int i = 0; check(i); i++) {
        }
        for (int i = 0; i < n; i = i + 2) {
        }
        for (int i = 0; i < n; next()) {
        }
        int j = 0;
        while (j < n) j++;
        while (j > 7) if (check(j)) break;
        while (j < 3) {
        }
        while (j < 9) {
            j += 2;
        }
        while (j < 12) {
            step();
        }
    }

    boolean check(int i) {
        return i > 0;
    }

    int next() {
        return 1;
    }

    void step() {
    }
}
"#;
        let listed = enumerated("a/Loops.java", source);
        let compare = ["ConditionalsBoundary:<=", "NegateConditionals:negated"];
        let expected: [(u32, &[&str]); 12] = [
            (5, &["Increments:--"]),
            (
                6,
                &["ConditionalsBoundary:>=", "NegateConditionals:negated"],
            ),
            (10, &["Increments:--", "NegateConditionals:negated"]),
            (
                12,
                &[
                    "ConditionalsBoundary:<=",
                    "Math:-",
                    "NegateConditionals:negated",
                ],
            ),
            (14, &compare),
            (17, &compare),
            (
                18,
                &[
                    "ConditionalsBoundary:>=",
                    "NegateConditionals:negated",
                    "NegateConditionals:negated",
                ],
            ),
            (19, &compare),
            (21, &compare),
            (22, &[]),
            (24, &compare),
            (25, &["VoidMethodCall:removed"]),
        ];
        for (line, mutants) in expected {
            assert_eq!(listed_on(&listed, line), mutants, "{line}: {listed:?}");
        }
    }

    /// Methods PIT leaves alone (`@Generated`, `@DoNotMutate`,
    /// `@CoverageIgnore`), `@NotNull` ones by either spelling (no
    /// `NullReturnVals`), a `void` method returning a value, which javac
    /// rejects: no return mutant; an abstract method, a negation returned,
    /// `i -= 3` on a local (an `IINC`) and `i += 2` as a loop's counter.
    #[test]
    fn java_annotated_methods() {
        let source = r#"package a;

abstract class G {
    @Generated
    int gen(int a) {
        return a + 1;
    }

    @DoNotMutate
    int keep(int a) {
        return a + 1;
    }

    @CoverageIgnore
    int skip(int a) {
        return a + 1;
    }

    @NotNull
    Object make() {
        return new Object();
    }

    @org.jetbrains.annotations.NotNull
    Object made() {
        return new Object();
    }

    Object plain() {
        return new Object();
    }

    void nothing(int a) {
        return a + 1;
    }

    abstract int size();

    boolean not(boolean a) {
        return !a;
    }

    void down(int i) {
        i -= 3;
    }

    void each(int n) {
        for (int i = 0; i < n; i += 2) {
        }
    }
}
"#;
        let listed = enumerated("a/G.java", source);
        for line in [6, 11, 16, 21, 26] {
            assert!(listed_on(&listed, line).is_empty(), "{line}: {listed:?}");
        }
        assert_eq!(listed_on(&listed, 30), ["NullReturnVals:null"]);
        assert_eq!(listed_on(&listed, 34), ["Math:-"]);
        // `!a` returns `false` where it does not return `true`.
        assert_eq!(
            listed_on(&listed, 40),
            ["BooleanTrueReturnVals:true", "NegateConditionals:negated"]
        );
        let down = listed
            .iter()
            .filter(|mutant| mutant.start.0 == 44)
            .map(|mutant| (mutant.mutator, mutant.placement.form.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            down,
            [(Mutator::Increments, Form::StepBy { operator: "-=" })]
        );
        // `i += 2` as the `for` update is the counter's `IINC`: dropped.
        assert_eq!(
            listed_on(&listed, 48),
            ["ConditionalsBoundary:<=", "NegateConditionals:negated"]
        );
    }

    /// A private constructor only a static field's `new` calls is static
    /// initialisation, and so is a private method it calls on `this`; the
    /// public constructor is not.
    #[test]
    fn java_singleton_construction_is_static_initialisation() {
        let source = r#"package a;

class Single {
    static final Single INSTANCE = new Single();
    private int seed;

    private Single() {
        this.prepare();
        seed = seed + 1;
    }

    Single(int start) {
        seed = start - 1;
    }

    private void prepare() {
        seed = seed * 2;
    }
}
"#;
        let listed = enumerated("a/Single.java", source);
        for line in [8, 9, 17] {
            assert!(listed_on(&listed, line).is_empty(), "{line}: {listed:?}");
        }
        assert_eq!(listed_on(&listed, 13), ["Math:+"]);
    }

    /// Where a Kotlin operator's probe could not be compiled in its place:
    /// two `Short`s (no helper of theirs), an `Int` and a `Long`, a right
    /// side that ends in an `if`, shifts by a `Long` or of a `Double`,
    /// `and` of mixed or of `Byte`s, and `-` of a `Short` or of an `if`. Two
    /// `Int`s have one. A `length()` is a `Long` of a `File`, whatever a
    /// function of that name here gives.
    #[test]
    fn kotlin_operators_without_a_probe() {
        let source = r#"package a

fun narrow(a: Short, b: Short): Int = a + b
fun mixed(a: Int, b: Long): Long = a + b
fun same(a: Int, b: Int): Int = a + b
fun braced(a: Int, c: Boolean): Int = a + if (c) 1 else 2
fun shiftLong(n: Int, m: Long): Int = n shl m
fun shiftDouble(d: Double, n: Int): Int = d shl n
fun andMixed(n: Int, m: Long): Long = n and m
fun andBytes(p: Byte, q: Byte): Byte = p and q
fun negShort(s: Short): Int = -s
fun negIf(c: Boolean, a: Int, b: Int): Int = -if (c) a else b
fun length(): Int = 1
fun long(f: File, n: Int): Long = f.length() + n
class Buffer(val size: Long, val length: Int)
fun sized(b: Buffer, n: Int): Long = b.size + n
fun long(b: Buffer, n: Int): Int = b.length + n
"#;
        let listed = enumerated("a/P.kt", source);
        let long = listed
            .iter()
            .find(|mutant| mutant.start.0 == 14 && mutant.mutator == Mutator::Math);
        assert!(long.expect("a sum").probe.is_none(), "{long:?}");
        let probed = [16, 17].map(|line| {
            listed
                .iter()
                .find(|mutant| mutant.start.0 == line && mutant.mutator == Mutator::Math)
                .expect("a sum")
                .probe
                .is_some()
        });
        assert_eq!(probed, [false, true]);
        for line in 3..=12 {
            let mutator = if line >= 11 {
                Mutator::InvertNegs
            } else {
                Mutator::Math
            };
            let found = listed
                .iter()
                .filter(|mutant| mutant.start.0 == line && mutant.mutator == mutator)
                .collect::<Vec<_>>();
            assert_eq!(found.len(), 1, "{line}: {listed:?}");
            assert_eq!(
                found[0].probe.is_some(),
                line == 5,
                "{line}: {:?}",
                found[0]
            );
        }
    }

    /// `<` and `>` around a call's type are no comparisons.
    #[test]
    fn a_kotlin_call_with_a_type_argument_is_not_compared() {
        let source = "package a\n\nfun f(n: Int): Any {\n    use(arrayOfNulls<Any>(n))\n    run<App>(*args)\n    x.y<A>(n)\n    return if (n < 2) listOf<String>(\"a\") else n\n}\n";
        let compared = enumerated("a/G.kt", source)
            .into_iter()
            .filter(|mutant| {
                matches!(
                    mutant.mutator,
                    Mutator::ConditionalsBoundary | Mutator::NegateConditionals
                )
            })
            .map(|mutant| mutant.start)
            .collect::<Vec<_>>();
        assert_eq!(compared, [(7, 16), (7, 16)]);
    }

    /// `!` negates a call with a type argument whole.
    #[test]
    fn a_kotlin_call_with_a_type_argument_is_negated_whole() {
        let source = "package a\n\nfun f(x: Node): Boolean {\n    if (!x.has<A>() && !x.any<B> { it.on }) return true\n    return !x.c::class.has<C>()\n}\n";
        let negated = enumerated("a/N.kt", source)
            .into_iter()
            .filter(|mutant| mutant.mutator == Mutator::NegateConditionals)
            .map(|mutant| mutant.original)
            .collect::<Vec<_>>();
        assert_eq!(
            negated,
            ["x.has<A>()", "x.any<B> { it.on }", "x.c::class.has<C>()"]
        );
    }

    /// A call that gives a value, or runs a function held in a parameter, is
    /// not the project's `Unit` function of the same name.
    #[test]
    fn a_kotlin_call_is_not_taken_for_a_unit_function_of_its_name() {
        let source = "package a\n\nclass Task {\n    fun copy(n: Int) {}\n    fun execute(n: Int) {}\n}\n\nfun <R> f(task: Task, execute: (Int) -> R): R {\n    val moved = at().let { place -> place.copy(1) }\n    task.copy(2)\n    task.execute(3)\n    return use { execute(4) }\n}\n";
        let removed = enumerated("a/T.kt", source)
            .into_iter()
            .filter(|mutant| mutant.mutator == Mutator::VoidMethodCall)
            .map(|mutant| mutant.start.0)
            .collect::<Vec<_>>();
        assert_eq!(removed, [10, 11]);
    }

    /// Kotlin loggers PIT's filter knows: a property of an imported logger
    /// type, and properties a factory makes with no import of it; a
    /// destructured factory call is a logging line, not a logger.
    #[test]
    fn kotlin_loggers_by_type_and_by_factory() {
        let source = r#"package a

import org.slf4j.Logger

class Logs {
    private val log: Logger = make()
    private val factory = LoggerFactory.getLogger("f")
    private val manager = LogManager.getLogger("m")
    var count = 0

    fun run() {
        log.info("a" + (count + 1))
        factory.info("b" + (count + 2))
        manager.info("c" + (count + 3))
        val (pair, other) = LoggerFactory.getLogger("p") to 1
        count = count - other
    }
}
"#;
        let listed = enumerated("a/Logs.kt", source);
        for line in 12..=15 {
            assert!(listed_on(&listed, line).is_empty(), "{line}: {listed:?}");
        }
        assert_eq!(listed_on(&listed, 16), ["Math:+"], "{listed:?}");
    }

    /// An object's property initialised by another class's method of the
    /// same name: the object's private method is not initialisation.
    #[test]
    fn kotlin_initialisation_follows_unqualified_calls_only() {
        let source = r#"package a

object Registry {
    private val size = Other.compute()
    var counter = 0

    private fun compute(): Int {
        return counter + 1
    }
}
"#;
        let listed = enumerated("a/Registry.kt", source);
        assert!(
            listed_on(&listed, 8).contains(&"Math:-".to_owned()),
            "{listed:?}"
        );
    }

    /// A Kotlin expression that never ends with a value is of the type
    /// `Nothing`: a throw, a jump, a call of a function that always throws,
    /// declared so or read from its body, and what joins such branches alone.
    #[test]
    fn a_kotlin_expression_that_never_ends_with_a_value_is_nothing() {
        let project = "object Own { fun error(why: String): Int = 1 }\nclass Fails { fun stop(): Nothing = throw E() }\nfun fail(why: String): Nothing = throw E(why)\nfun fail(): Int = 1\nfun refuse(why: String) = throw E(why)\nfun ok(why: String) = 1\n";
        let index = ProjectIndex::of([("a/P.kt", project)]);
        let never = |expression: &str, class: &str| {
            let source = format!("fun probe(x: Int) = {expression}\n");
            let tree = crate::jvm_instrumenter::parse(&source, JvmLanguage::Kotlin)
                .unwrap_or_else(|error| panic!("{error}: {source}"));
            let function = tree.root_node().named_child(0).expect("a function");
            let body = kotlin_expression_body(function, &source).expect("an expression");
            kotlin_never_returns(body, &source, class, &index)
        };
        for (expression, expected) in [
            ("throw E()", true),
            ("(throw E())", true),
            ("return 1", true),
            ("fail(\"no\")", true),
            // The one that takes no reason returns.
            ("fail()", false),
            ("fail(\"no\") { 1 }", false),
            ("refuse(\"no\")", true),
            ("x.stop()", true),
            ("ok(\"no\")", false),
            // The standard library's, and others of the name.
            ("error(\"no\")", true),
            ("TODO()", true),
            ("kotlin.error(\"no\")", true),
            ("kotlin.system.exitProcess(1)", true),
            ("kotlin.fail(\"no\")", false),
            ("log.error(\"no\")", false),
            ("this.error(\"no\")", false),
            ("handlers[0](x)", false),
            ("if (x > 1) fail(\"a\") else throw E()", true),
            (
                "if (x > 1) { ok(\"a\"); fail(\"a\") } else refuse(\"b\")",
                true,
            ),
            ("if (x > 1) fail(\"a\") else x", false),
            ("if (x > 1) x else fail(\"a\")", false),
            ("if (x > 1) fail(\"a\")", false),
            ("when (x) { 1 -> fail(\"a\"); else -> { throw E() } }", true),
            ("when (x) { 1 -> fail(\"a\"); else -> 2 }", false),
            ("when (x) { }", false),
            ("try { fail(\"a\") } catch (e: E) { throw e }", true),
            ("try { fail(\"a\") } catch (e: E) { 1 }", false),
            ("try { fail(\"a\") } finally { ok(\"a\") }", true),
            ("@Suppress(\"X\") fail(\"a\")", true),
            ("x", false),
        ] {
            assert_eq!(never(expression, "Other"), expected, "{expression}");
        }
        // A class's own function of the name is what its code calls.
        assert!(!never("error(\"no\")", "Own"));
        assert!(!never("this.error(\"no\")", "Own"));
        assert!(never("this.stop()", "Fails"));
    }

    /// A call that never returns is no value a mutant could change and no
    /// call one could take away; what it is joined with keeps its own type.
    #[test]
    fn a_call_that_never_returns_leaves_nothing_to_mutate() {
        let source = r#"package a

fun fail(why: String): Nothing = throw IllegalStateException(why)
fun always(x: Int): Int = fail("always")
fun early(x: Int): Int { if (x > 1) { return fail("big") }
    fail("small") }
fun none(): Nothing? = null
fun first(x: Int) = if (x > 1) fail("a") else 3
fun last(x: Int) = if (x > 1) 3 else fail("a")
fun chosen(x: Int) = when (x) { 1 -> fail("a"); else -> "b" }
fun boxed(x: Int?) = x ?: fail("a")
fun some(x: String?) = x ?: fail("a")
fun unknown() = other() ?: fail("a")
fun other(x: Int) = other() ?: x
"#;
        let listed = enumerated("a/N.kt", source);
        let returns = |line: u32| {
            listed_on(&listed, line)
                .into_iter()
                .filter(|mutant| mutant.contains("Return") || mutant.contains("Call"))
                .collect::<Vec<_>>()
        };
        for (line, expected) in [
            (3, &[][..]),
            (4, &[]),
            (5, &[]),
            (6, &[]),
            (7, &[]),
            (8, &["PrimitiveReturns:0"]),
            (9, &["PrimitiveReturns:0"]),
            (10, &["EmptyObjectReturnVals:\"\""]),
            (11, &["PrimitiveReturns:0"]),
            (12, &["EmptyObjectReturnVals:\"\""]),
            (13, &[]),
            (14, &["PrimitiveReturns:0"]),
        ] {
            assert_eq!(returns(line), expected, "{line}");
        }
    }

    /// The text a mutant's probe opens with, on `line`.
    fn opened(listed: &[JvmMutant], line: u32, kind: ProbeKind) -> Vec<String> {
        let mut texts = listed
            .iter()
            .filter(|mutant| mutant.start.0 == line)
            .filter_map(|mutant| mutant.probe.as_ref())
            .filter(|probe| probe.kind == kind)
            .map(|probe| probe.edits[0].2.replace(PROBES, ""))
            .collect::<Vec<_>>();
        texts.dedup();
        texts
    }

    /// A returned value goes to the helper of the type the source writes,
    /// which gives a literal and a generic call the type they had; to the
    /// overload of its own type where none is written. Java's `byte`, `short`
    /// and `char` have no helper a constant could be given to, and a boxed one
    /// of them casts its constant.
    #[test]
    fn a_returned_value_goes_to_the_helper_of_its_written_type() {
        let kotlin = Some(JvmLanguage::Kotlin);
        for (returns, written, language, name) in [
            (Ty::Prim(Prim::Boolean), Some("Boolean"), kotlin, "wrZ"),
            (Ty::Prim(Prim::Byte), Some("Byte"), kotlin, "wrB"),
            (Ty::Prim(Prim::Short), Some("Short"), kotlin, "wrS"),
            (Ty::Prim(Prim::Char), Some("Char"), kotlin, "wrC"),
            (Ty::Prim(Prim::Int), Some("Int"), kotlin, "wrI"),
            (Ty::Prim(Prim::Long), Some("long"), None, "wrJ"),
            (Ty::Prim(Prim::Float), Some("float"), None, "wrF"),
            (Ty::Prim(Prim::Double), Some("double"), None, "wrD"),
            (Ty::Prim(Prim::Byte), Some("byte"), None, "wr"),
            (Ty::Prim(Prim::Short), Some("short"), None, "wr"),
            (Ty::Prim(Prim::Char), Some("char"), None, "wr"),
            (Ty::Prim(Prim::Long), None, kotlin, "wr"),
            (Ty::Boxed(Prim::Int), Some("Int?"), kotlin, "wrL"),
            (Ty::Str, Some("String"), None, "wr"),
        ] {
            let language = language.unwrap_or(JvmLanguage::Java);
            assert_eq!(
                named_helper("wr", &returns, written, language),
                name,
                "{returns:?} {written:?} {language:?}"
            );
        }
        let source = r#"package a
fun long(): Long = 5
fun guessed() = 5
fun decoded(text: String): List<Int> { return Json.decode(text) }
val stored: Long get() = 5
"#;
        let listed = enumerated("a/H.kt", source);
        for (line, open) in [
            (2, ".wrJ(\u{2}, "),
            (3, ".wr(\u{2}, "),
            (4, ".wrL(\u{2}, "),
            (5, ".wrJ(\u{2}, "),
        ] {
            assert_eq!(opened(&listed, line, ProbeKind::Return), [open], "{line}");
        }
        let source = r#"class H {
    Byte constant() { return 5; }
    Character letter(char c) { return c; }
    Short own(Short s) { return s; }
    byte small() { return 5; }
    long wide() { return 5; }
    Integer boxed() { return 5; }
    Byte limit() { return Limits.LEAST; }
    Byte made() { return Limits.least(); }
}
"#;
        let listed = enumerated("H.java", source);
        for (line, open) in [
            (2, ".wr(\u{2}, (byte) ("),
            (3, ".wr(\u{2}, (char) ("),
            (4, ".wr(\u{2}, "),
            (5, "((byte) .wr(\u{2}, "),
            (6, ".wrJ(\u{2}, "),
            (7, ".wr(\u{2}, "),
            (9, ".wr(\u{2}, "),
        ] {
            assert_eq!(opened(&listed, line, ProbeKind::Return), [open], "{line}");
        }
        // A constant of another class may need the narrowing no call gives.
        assert_eq!(listed_on(&listed, 8), ["NullReturnVals:null"]);
        assert_eq!(opened(&listed, 8, ProbeKind::Return), [""; 0]);
    }

    /// An assignment or a step is a statement, a value, or a lambda's body,
    /// which may be either as the type the lambda is given to says.
    #[test]
    fn an_assignment_stands_as_a_statement_a_value_or_a_lambda_s_body() {
        let source = r#"class S {
    int n;
    void f(java.util.List<Integer> xs) {
        n++;
        int a = n++;
        Runnable r = () -> n++;
        take(() -> n++);
        n *= 2;
        int b = (n *= 2);
        for (int i = 0; i < 3; i++, n++) { }
    }
}
"#;
        let listed = enumerated("S.java", source);
        for (line, expected) in [
            (4, Stands::AsStatement),
            (5, Stands::AsValue),
            (6, Stands::AsStatement),
            (7, Stands::AsLambda),
            (8, Stands::AsStatement),
            (9, Stands::AsValue),
            (10, Stands::AsStatement),
        ] {
            let stands = listed
                .iter()
                .filter(|mutant| mutant.start.0 == line)
                .filter_map(|mutant| match mutant.placement.form {
                    Form::Compound { stands, .. } | Form::Step { stands, .. } => Some(stands),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(!stands.is_empty(), "{line}");
            assert!(
                stands.iter().all(|found| *found == expected),
                "{line}: {stands:?}"
            );
        }
    }

    /// kotlinc folds the operators Kotlin spells, of constants: nothing is
    /// left to mutate, and a condition on one goes one way.
    #[test]
    fn kotlin_s_spelled_operators_of_constants_are_folded() {
        let source = r#"package a
fun f(x: Int): Int {
    var n = 0
    if (6 and 3 == 2) n += 1 else n -= 1
    if ((6 and 3) == 2) n += 1 else n -= 1
    if ((4 or 3) == 7) n += 1 else n -= 1
    if ((5 xor 1) == 5) n += 1 else n -= 1
    if ((1 shl 3) == 8) n += 1 else n -= 1
    if ((16 shr 2) == 5) n += 1 else n -= 1
    if ((16 ushr 2) == 4) n += 1 else n -= 1
    if (true and false) n += 1 else n -= 1
    if (true or false) n += 1 else n -= 1
    if (true xor true) n += 1 else n -= 1
    if ((1 max 2) == 2) n += 1 else n -= 1
    if ((true max false) == true) n += 1 else n -= 1
    if ((x shl 3) == 8) n += 1 else n -= 1
    if ((3 shl x) == 8) n += 1 else n -= 1
    return n
}
"#;
        let listed = enumerated("a/I.kt", source);
        const TAKEN: &[&str] = &["Increments:-="];
        const PASSED: &[&str] = &["Increments:+="];
        const OPEN: &[&str] = &[
            "Increments:+=",
            "Increments:-=",
            "NegateConditionals:negated",
        ];
        const SHIFTED: &[&str] = &[
            "Increments:+=",
            "Increments:-=",
            "Math:shr",
            "NegateConditionals:negated",
        ];
        for (line, expected) in [
            (5, TAKEN),
            (6, TAKEN),
            (7, PASSED),
            (8, TAKEN),
            (9, PASSED),
            (10, TAKEN),
            (11, PASSED),
            (12, TAKEN),
            (13, PASSED),
            (14, OPEN),
            (15, OPEN),
            (16, SHIFTED),
            (17, SHIFTED),
        ] {
            assert_eq!(listed_on(&listed, line), expected, "{line}");
        }
    }

    /// A negated condition says what it leaves not null, for the code that
    /// goes on with the name; a comment before a returned value is none of
    /// it; and the operator a probe keeps in a comment opens no other.
    #[test]
    fn a_probe_and_a_switch_leave_the_code_around_them_readable() {
        let source = "fun f(x: String?, a: Int, b: Int): Int {\n    if (x == \"a\") return x.length\n    if (x == \"b\") return 1\n    return // why\n        a / b\n}\n";
        let listed = enumerated("a/K.kt", source);
        let known = |line: u32| {
            listed
                .iter()
                .filter(|mutant| mutant.start.0 == line)
                .find_map(|mutant| match &mutant.placement.form {
                    Form::Negate { known, bound } => {
                        assert_eq!(*bound, None);
                        Some(known.as_ref().map(|known| known.arguments()))
                    }
                    _ => None,
                })
        };
        assert_eq!(known(2), Some(Some("x, \"\", ".to_owned())));
        assert_eq!(known(3), Some(None));
        let probed = |file: &str, source: &str| {
            let listed = enumerated(file, source);
            let edits = listed
                .iter()
                .filter_map(|mutant| mutant.probe.as_ref())
                .flat_map(|probe| probe.edits.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|(at, rank, text)| crate::go_instrumenter::GoEdit { at, rank, text })
                .collect::<Vec<_>>();
            crate::jvm_instrumenter::rewrite_plain(source, &edits).replace(PROBES, "")
        };
        for (file, source) in [
            ("a/K.kt", source),
            (
                "K.java",
                "class K { int f(int a, int b) {\n    return // why\n        a / b;\n} }\n",
            ),
        ] {
            let text = probed(file, source);
            assert!(text.contains("return // why\n"), "{text}");
            assert!(text.contains("(\u{2}, a /* / */, b)"), "{text}");
        }
    }
}
