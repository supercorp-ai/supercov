//! Finds what there is to cover in a C or C++ file, and plans the copy of it
//! that records what ran.
//!
//! A probe is one write of a byte, under a number. A number may prove several
//! obligations at once: the first one of a function's body proves the function
//! entered and its first statement run. Two statements share one only where
//! control cannot leave between them, so what is said to have run did: a call
//! may throw, or end the program, and in C++ almost anything may be a call.
//!
//! What an `#if` leaves out of a build is no code of that build. Which of a
//! file's regions a compiler kept is written into what it makes, by a mark
//! behind each declaration (`__SCV_MARK`), and an obligation knows the region
//! it is in.
//!
//! What cannot be observed is said to be so, by a limitation: an obligation
//! without a number is never one that no test covered.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

use tree_sitter::{Node, Parser};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{BranchAlternativeMeta, BranchMeta, DecisionMeta, PointMeta};
use crate::cpp_lex::{Lexed, Lines, Token, TokenKind};
use crate::cpp_macros::{Macros, Masked};
use crate::cpp_mutants::{CppMutant, Mutable};
use crate::cpp_natives::Natives;
use crate::cpp_writer::{
    Condition, Decision, Edit, Flow, Insertion, Next, Piece, Rank, flat, sort,
};
use crate::go_instrumenter::stable_obligation_id;

/// Widest decision whose vector the evidence can hold.
const WIDEST: usize = 24;

/// Most ways through a decision that each get a number.
const MOST_WAYS: usize = 4096;

/// Most ways that are each written out, and most bytes written again for it.
const MOST_WRITTEN: usize = 64;
const MOST_COPIED: usize = 1024;

/// Most numbers that together prove one statement before it gets its own.
const MOST_TOGETHER: usize = 6;

/// A part of a file the preprocessor keeps or drops as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CppRegion {
    /// The region around it. None for the file.
    pub(crate) outer: Option<usize>,
    /// What its mark says when it was compiled.
    pub(crate) number: u32,
    /// Whether there is a mark. Without one it may have been compiled.
    pub(crate) marked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CppPoint {
    pub(crate) meta: PointMeta,
    pub(crate) region: usize,
    /// The numbers any of which proves it. None where it is not observed.
    pub(crate) numbers: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CppArm {
    pub(crate) region: usize,
    pub(crate) numbers: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CppBranch {
    pub(crate) meta: BranchMeta,
    pub(crate) region: usize,
    /// One for each of its alternatives.
    pub(crate) arms: Vec<CppArm>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CppDecision {
    pub(crate) meta: DecisionMeta,
    pub(crate) region: usize,
    /// The branch its outcomes are, true and false.
    pub(crate) branch: usize,
    /// The number of its first way, and what each says.
    pub(crate) first: u32,
    pub(crate) vectors: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CppLimitation {
    pub(crate) value: serde_json::Value,
    pub(crate) region: usize,
}

/// What there is to cover in a file, and how to write its copy. Numbers count
/// from the file's own start.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct CppFile {
    pub(crate) points: Vec<CppPoint>,
    pub(crate) branches: Vec<CppBranch>,
    pub(crate) decisions: Vec<CppDecision>,
    pub(crate) limitations: Vec<CppLimitation>,
    pub(crate) regions: Vec<CppRegion>,
    /// How many numbers it takes.
    pub(crate) taken: u32,
    pub(crate) edits: Vec<Edit>,
    /// Each function by whether it is known to be `constexpr` and the last
    /// part of its name, and where it is.
    pub(crate) functions: Vec<((bool, String), usize, usize)>,
    /// The mutants whose switches the copy has.
    pub(crate) mutants: Vec<CppMutant>,
    /// Where each of `points` is.
    pub(crate) places: Vec<(usize, usize)>,
}

impl CppFile {
    /// Whether nothing says that a region was left out: `marks` is what was
    /// compiled of the file.
    pub(crate) fn is_compiled(&self, region: usize, marks: &BTreeSet<u32>) -> bool {
        let mut around = std::iter::successors(Some(region), |region| self.regions[*region].outer);
        around.all(|region| {
            let region = &self.regions[region];
            !region.marked || marks.contains(&region.number)
        })
    }
}

/// What nothing that runs is in.
const SKIPPED: &[&str] = &[
    "template_parameter_list",
    "template_argument_list",
    "static_assert_declaration",
    "enumerator_list",
    "bitfield_clause",
    "decltype",
    "sizeof_expression",
    "alignof_expression",
    "offsetof_expression",
    "noexcept",
    "requires_clause",
    "requires_expression",
    "concept_definition",
    "attribute_declaration",
    "attribute_specifier",
    "explicit_function_specifier",
    "gnu_asm_expression",
    "using_declaration",
    "alias_declaration",
    "type_definition",
    "optional_parameter_declaration",
    "parameter_list",
    "generic_expression",
    "fold_expression",
    "string_literal",
    "raw_string_literal",
    "concatenated_string",
    "comment",
    "type_descriptor",
    "import_declaration",
    "module_declaration",
];

/// Statements that nothing runs of.
const DECLARED: &[&str] = &[
    "static_assert_declaration",
    "using_declaration",
    "alias_declaration",
    "type_definition",
    "friend_declaration",
    "namespace_alias_definition",
    "comment",
];

const JUMPS: &[&str] = &[
    "return_statement",
    "break_statement",
    "continue_statement",
    "goto_statement",
    "throw_statement",
    "co_return_statement",
    "seh_leave_statement",
];

/// What names a function.
const FUNCTIONS: &[&str] = &[
    "function_declarator",
    "abstract_function_declarator",
    "operator_cast",
];

/// Statements that hold others, and are none themselves.
const AROUND: &[&str] = &[
    "compound_statement",
    "labeled_statement",
    "case_statement",
    "try_statement",
    "seh_try_statement",
    "attributed_statement",
];

/// Where control is once it is past a statement.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    /// It gets here whenever it gets to the statement's start.
    Through,
    /// It got here if one of these was written.
    At(Vec<u32>),
    /// Only a probe can tell.
    Unknown,
    /// It does not get here.
    Never,
}

/// How what is before a statement ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    /// As a statement does, whatever the preprocessor leaves out.
    Settled,
    /// `if (x)`, or a macro that may be as much: what is next may belong to it.
    Open,
    Nothing,
}

/// An `#if` with its `#else`s and its `#endif`, by token.
type Group = Vec<usize>;

struct Region {
    outer: Option<usize>,
    /// The group whose branch it is, and which.
    group: usize,
    place: usize,
    marked: bool,
    /// Whether what its condition asks is asked again behind a declaration in
    /// vain: a macro in it was defined anew.
    known: bool,
}

/// The regions of a file.
struct Regions {
    all: Vec<Region>,
    groups: Vec<Group>,
    /// Where each stretch begins, and the region it is in.
    from: Vec<(usize, usize)>,
    /// The group and the place in it of each line of one, by token.
    places: HashMap<usize, (usize, usize)>,
}

impl Regions {
    fn of(lexed: &Lexed) -> Self {
        let file = Region {
            outer: None,
            group: usize::MAX,
            place: 0,
            marked: false,
            known: true,
        };
        let mut found = Self {
            all: vec![file],
            groups: Vec::new(),
            from: vec![(0, 0)],
            places: HashMap::new(),
        };
        // The group each `#if` still open is, and the region it is in.
        let mut open = Vec::<(usize, usize)>::new();
        for (index, line) in lexed.tokens.iter().enumerate() {
            let begins = match lexed.directive(index) {
                b"if" | b"ifdef" | b"ifndef" => {
                    let around = found.from[found.from.len() - 1].1;
                    open.push((found.groups.len(), around));
                    found.groups.push(Vec::new());
                    true
                }
                b"elif" | b"else" | b"elifdef" | b"elifndef" => true,
                b"endif" => false,
                _ => continue,
            };
            let Some((group, around)) = open.last().copied() else {
                continue;
            };
            let place = found.groups[group].len();
            found.groups[group].push(index);
            found.places.insert(index, (group, place));
            found.from.push((line.start, around));
            if begins {
                found.from.push((line.end, found.all.len()));
                found.all.push(Region {
                    outer: Some(around),
                    group,
                    place,
                    marked: false,
                    known: true,
                });
            } else {
                open.pop();
            }
        }
        found
    }

    fn at(&self, at: usize) -> usize {
        let after = self.from.partition_point(|(from, _)| *from <= at);
        self.from[after - 1].1
    }

    /// A region and those around it, from the inside.
    fn around(&self, region: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(region), |region| self.all[*region].outer)
    }

    /// Whether what is in `inner` is compiled only where what is in `outer` is.
    fn holds(&self, outer: usize, inner: usize) -> bool {
        self.around(inner).any(|region| region == outer)
    }

    /// Whether no compile has both.
    fn exclude(&self, one: usize, other: usize) -> bool {
        let region = |at: usize| (self.all[at].group, self.all[at].place);
        self.around(one).map(region).any(|(group, place)| {
            let mut others = self.around(other).map(region);
            others.any(|other| other.0 == group && other.1 != place)
        })
    }
}

fn overlaps(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    let from = ranges.partition_point(|range| range.1 <= start);
    ranges.get(from).is_some_and(|range| range.0 < end)
}

/// Whether any of `places` is in a range.
fn within(places: &[usize], start: usize, end: usize) -> bool {
    let from = places.partition_point(|place| *place < start);
    places.get(from).is_some_and(|place| *place < end)
}

/// What is between braces that are no namespace's, from one to the other. Of
/// an `#if` with an `#else`, the first part says how deep it leaves off.
fn braces(lexed: &Lexed) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    // Where each that is open begins, or none for a namespace's.
    let mut open = Vec::<Option<usize>>::new();
    let mut conditions = Vec::<(Vec<Option<usize>>, Option<Vec<Option<usize>>>)>::new();
    for (index, token) in lexed.tokens.iter().enumerate() {
        match (lexed.directive(index), lexed.text(index)) {
            (b"if" | b"ifdef" | b"ifndef", _) => conditions.push((open.clone(), None)),
            (b"elif" | b"else" | b"elifdef" | b"elifndef", _) => {
                if let Some((before, first)) = conditions.last_mut() {
                    let left = std::mem::replace(&mut open, before.clone());
                    first.get_or_insert(left);
                }
            }
            (b"endif", _) => {
                if let Some((_, Some(first))) = conditions.pop() {
                    open = first;
                }
            }
            (_, b"{") => {
                let mut before = (0..index).rev().map(|index| (index, lexed.text(index)));
                let mut language = false;
                let namespace = before
                    .by_ref()
                    .take_while(|(_, text)| !matches!(*text, b"{" | b"}" | b";" | b")"))
                    .any(|(index, text)| {
                        let is_text = lexed.tokens[index].kind == TokenKind::Text;
                        let named = language && text == b"extern";
                        language = is_text;
                        text == b"namespace" || named
                    });
                open.push((!namespace).then_some(token.start));
            }
            (_, b"}") => {
                if let Some(Some(start)) = open.pop() {
                    found.push((start, token.start));
                }
            }
            _ => {}
        }
    }
    let end = lexed.tokens.last().map_or(0, |token| token.end);
    found.extend(open.into_iter().flatten().map(|start| (start, end)));
    // Only the outermost say anything.
    found.sort_unstable_by_key(|(start, end)| (*start, std::cmp::Reverse(*end)));
    let mut outer = Vec::<(usize, usize)>::new();
    for (start, end) in found {
        if outer.last().is_none_or(|last| last.1 < start) {
            outer.push((start, end));
        }
    }
    outer
}

/// Whether `at` is between the two ends of one of `ranges`.
fn inside(ranges: &[(usize, usize)], at: usize) -> bool {
    let before = ranges.partition_point(|(start, _)| *start < at);
    ranges[..before].last().is_some_and(|(_, end)| at <= *end)
}

fn text(text: &'static str) -> Piece {
    Piece::Text(Cow::Borrowed(text))
}

fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// The statements of a block, comments left out.
fn statements(block: Node) -> Vec<Node> {
    let mut cursor = block.walk();
    let named = block.named_children(&mut cursor);
    named.filter(|node| node.kind() != "comment").collect()
}

/// Whether this label is that of a `switch` that has no braces. The grammar
/// has none such: it reads the `switch` as an error, and all that follows in
/// the block as this label's.
fn is_of_a_bare_switch(label: Node) -> bool {
    is_behind(label, |before| {
        let begins = before.child(0).is_some_and(|word| word.kind() == "switch");
        before.is_error() && begins && before.child_count() == 2
    })
}

/// Whether this label is what an `if` or a loop without braces runs, behind
/// one more: `if (a) case 1: case 2: b();`. To the grammar the first is all of
/// it.
fn is_of_the_one_before(label: Node) -> bool {
    is_behind(label, |before| {
        let labels = ["case_statement", "labeled_statement"];
        !labels.contains(&before.kind()) && ends_in_a_colon(before)
    })
}

/// Whether what is right before this label, but for labels with nothing behind
/// them, is `such`.
fn is_behind(label: Node, such: fn(Node) -> bool) -> bool {
    label.prev_sibling().is_some_and(|before| {
        let empty = before.kind() == "case_statement" && ends_in_a_colon(before);
        such(before) || empty && is_behind(before, such)
    })
}

fn ends_in_a_colon(node: Node) -> bool {
    std::iter::successors(Some(node), last_child)
        .last()
        .is_some_and(|last| last.kind() == ":")
}

fn last_child<'t>(node: &Node<'t>) -> Option<Node<'t>> {
    let count = node.child_count();
    count.checked_sub(1).and_then(|last| node.child(last))
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node)
        .into_iter()
        .find(|child| child.kind() == kind)
}

fn unparenthesized(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        let inner = statements(node);
        match inner.as_slice() {
            [inner] if inner.kind() != "compound_statement" => node = *inner,
            _ => break,
        }
    }
    node
}

/// Whether a node of `kinds` is in `node`, not in what `within` says to leave.
fn holds(node: Node, kinds: &[&str], leave: &[&str]) -> bool {
    let enters = |next: Node| next.id() == node.id() || !leave.contains(&next.kind());
    read(node, enters).any(|next| kinds.contains(&next.kind()))
}

/// A node and what is in it, first to last, but not in what is not entered.
fn read<'t>(node: Node<'t>, enters: impl Fn(Node) -> bool) -> impl Iterator<Item = Node<'t>> {
    let mut left = vec![node];
    std::iter::from_fn(move || {
        let next = left.pop()?;
        if enters(next) {
            left.extend(children(next).into_iter().rev());
        }
        Some(next)
    })
}

/// What the grammar has in every node of its kind.
fn part<'t>(node: Node<'t>, field: &str) -> Node<'t> {
    let part = node.child_by_field_name(field);
    part.expect("the grammar asks for it")
}

const OWN_CODE: &[&str] = &["lambda_expression", "field_declaration_list"];

/// Whether a loop's body leaves it otherwise than by its condition.
fn breaks(body: Node) -> bool {
    let loops = [
        "for_statement",
        "for_range_loop",
        "while_statement",
        "do_statement",
        "switch_statement",
        "lambda_expression",
        "field_declaration_list",
    ];
    holds(body, &["goto_statement"], OWN_CODE)
        || !loops.contains(&body.kind()) && holds(body, &["break_statement"], &loops)
}

/// What is known where a statement begins.
struct Now {
    /// The numbers any of which shows that control got here.
    numbers: Vec<u32>,
    /// Whether nothing before runs into it.
    dead: bool,
}

struct Switch {
    /// Where others are inside of it.
    inside: Vec<(usize, usize)>,
    /// What each case is called, where it is and its number.
    arms: Vec<(String, usize, u32)>,
    default: bool,
}

/// Where an "and" or an "or" is, whether it is an "and", and the whole of it.
type Connective = ((usize, usize), bool, (usize, usize));

struct Collector<'s> {
    file: &'s str,
    source: &'s [u8],
    cpp: bool,
    macros: &'s Macros,
    masked: &'s Masked,
    lexed: Lexed<'s>,
    lines: Lines,
    regions: Regions,
    /// Where the preprocessor's lines are.
    directives: Vec<(usize, usize)>,
    /// Where the macros are that may leave what they are in, and those that
    /// call something.
    leaving: Vec<usize>,
    calling: Vec<usize>,
    /// What is given to macros that may leave it out.
    left_out: Vec<(usize, usize)>,
    /// Which names of the function being read are numbers or pointers.
    natives: Option<Natives<'s>>,
    /// What is in braces that are no namespace's.
    braces: Vec<(usize, usize)>,
    /// The region each number is written in.
    written: Vec<usize>,
    /// The regions something of the declaration being read is in.
    used: BTreeSet<usize>,
    /// Whether the compiler may run the code being read by itself.
    guarded: bool,
    /// Whether it is in a function declared `constexpr`.
    constant: bool,
    switches: Vec<Switch>,
    out: CppFile,
    edits: Vec<Edit>,
    made: usize,
    mutates: bool,
}

/// Plans the copy of a file.
/// Where it `mutates`, the copy has a switch for each mutant too.
pub(crate) fn instrument(
    file: &str,
    source: &[u8],
    cpp: bool,
    macros: &Macros,
    mutates: bool,
) -> CppFile {
    let masked = macros.mask(source);
    let mut parser = Parser::new();
    let grammar = if cpp {
        tree_sitter_cpp::LANGUAGE
    } else {
        tree_sitter_c::LANGUAGE
    };
    parser
        .set_language(&grammar.into())
        .expect("the grammar fits the library");
    let lexed = Lexed::of(source);
    let tree = parser.parse(lexed.to_parse(&masked.text), None);
    let tree = tree.expect("parsing has no time limit");
    let regions = Regions::of(&lexed);
    let left_out = macros.left_out(&lexed);
    let braces = braces(&lexed);
    let (leaving, calling) = (macros.leaving(&lexed), macros.calling(&lexed));
    let lines = lexed.tokens.iter();
    let lines = lines.filter(|token| token.kind == TokenKind::Directive);
    let directives = lines.map(|line| (line.start, line.end)).collect();
    let mut collector = Collector {
        file,
        source,
        cpp,
        macros,
        masked: &masked,
        lexed,
        lines: Lines::of(source),
        regions,
        directives,
        leaving,
        calling,
        left_out,
        natives: None,
        braces,
        written: Vec::new(),
        used: BTreeSet::new(),
        guarded: false,
        constant: false,
        switches: Vec::new(),
        out: CppFile::default(),
        edits: Vec::new(),
        made: 0,
        mutates,
    };
    collector.declarations(tree.root_node());
    collector.unread();
    let mut tokens = collector.lexed.tokens.iter().rev();
    let last = tokens.find(|token| token.kind != TokenKind::Directive);
    if let Some(last) = last.copied() {
        collector.mark_at(last.end);
    }
    collector.finish()
}

impl<'s> Collector<'s> {
    fn finish(mut self) -> CppFile {
        let mut out = self.out;
        let first = self.written.len() as u32;
        let regions = self.regions.all.iter().zip(first..);
        let regions = regions.map(|(region, number)| CppRegion {
            outer: region.outer,
            number,
            marked: region.marked && region.known,
        });
        out.regions = regions.collect();
        out.taken = first + out.regions.len() as u32;
        // Which were not known when the marks were planned.
        for edit in &mut self.edits {
            if let Edit::Insertion(insertion) = edit
                && insertion.site >= MARKS
            {
                insertion.site = insertion.site - MARKS + first;
                insertion.pieces.iter_mut().for_each(|piece| {
                    if let Piece::Number(number) = piece {
                        *number = *number - MARKS + first;
                    }
                });
            }
        }
        sort(&mut self.edits);
        out.edits = self.edits;
        out
    }

    // Text and places.

    /// Whether a node's text, as it is parsed, is `words` one of.
    fn reads(&self, node: Node, words: &[&str]) -> bool {
        let text = &self.masked.text[node.byte_range()];
        words.iter().any(|word| word.as_bytes() == text)
    }

    fn source_of(&self, node: Node) -> &'s [u8] {
        &self.source[node.byte_range()]
    }

    /// Whether what a node begins with is in the file, not in a macro.
    fn is_written(&self, node: Node) -> bool {
        let end = self.source.len().min(node.start_byte() + 2);
        let range = node.start_byte()..end;
        self.source[range.clone()] == self.masked.text[range]
    }

    /// The first line of what is written there.
    fn first_line(&self, (start, end): (usize, usize)) -> String {
        let line = self.source[start..end].split(|byte| *byte == b'\n').next();
        String::from_utf8_lossy(line.unwrap_or_default())
            .trim()
            .to_owned()
    }

    fn id(&self, kind: &str, (start, end): (usize, usize)) -> String {
        stable_obligation_id("cpp", self.file, kind, start, end)
    }

    fn limitation(&mut self, at: (usize, usize), kind: &str, blocking: bool, reason: &str) {
        let region = self.region(at.0);
        self.limitation_in(region, at, kind, blocking, reason);
    }

    fn limitation_in(
        &mut self,
        region: usize,
        at: (usize, usize),
        kind: &str,
        blocking: bool,
        reason: &str,
    ) {
        let (line, column) = self.lines.position(at.0);
        let mut value = serde_json::json!({
            "id": self.id(kind, at),
            "kind": kind,
            "file": self.file,
            "source": self.first_line(at),
            "line": line,
            "column": column,
            "reason": reason,
        });
        if !blocking {
            value["blocking"] = false.into();
        }
        self.out.limitations.push(CppLimitation { value, region });
    }

    /// The region of something that is to be covered.
    fn region(&mut self, at: usize) -> usize {
        let region = self.regions.at(at);
        self.used.insert(region);
        region
    }

    /// Whether the preprocessor keeps or drops both places together.
    fn together(&self, start: usize, end: usize) -> bool {
        self.regions.at(start) == self.regions.at(end)
    }

    // Obligations.

    fn point(&mut self, at: (usize, usize), kind: PointKind, label: Option<String>, by: &[u32]) {
        let place = if kind == PointKind::Function {
            at.1 - 1
        } else {
            at.0
        };
        let region = self.region(place);
        let (line, column) = self.lines.position(at.0);
        let name = if kind == PointKind::Function {
            "function"
        } else {
            "statement"
        };
        if by.is_empty() {
            self.limitation(
                at,
                &format!("{name}-not-observed"),
                true,
                "no probe can stand here, so whether this ran is not observed",
            );
        }
        self.out.points.push(CppPoint {
            meta: PointMeta {
                id: self.id(name, at),
                kind,
                file: self.file.to_owned(),
                line,
                column,
                source: self.first_line(at),
                label,
            },
            region,
            numbers: by.to_vec(),
        });
        self.out.places.push(at);
    }

    fn branch(
        &mut self,
        at: (usize, usize),
        id: String,
        kind: &str,
        arms: Vec<(String, String, CppArm)>,
    ) {
        let region = self.region(at.0);
        let (line, column) = self.lines.position(at.0);
        let (alternatives, arms) = arms
            .into_iter()
            .map(|(id, label, arm)| (BranchAlternativeMeta { id, label }, arm))
            .unzip();
        self.out.branches.push(CppBranch {
            meta: BranchMeta {
                id,
                kind: kind.to_owned(),
                file: self.file.to_owned(),
                line,
                column,
                source: self.first_line(at),
                alternatives,
            },
            region,
            arms,
        });
    }

    /// A branch of two outcomes, by the numbers that prove each.
    fn two_way(&mut self, at: (usize, usize), kind: &str, outcomes: [(&str, &str, Vec<u32>); 2]) {
        let id = self.id("branch", at);
        let region = self.region(at.0);
        let arms = outcomes.map(|(suffix, label, numbers)| {
            let arm = CppArm { region, numbers };
            (format!("{id}.{suffix}"), label.to_owned(), arm)
        });
        self.branch(at, id, kind, arms.into());
    }

    // Probes.

    /// `count` numbers, written where `at` is, the first of them.
    fn numbers(&mut self, at: usize, count: usize) -> u32 {
        let first = self.written.len();
        let region = self.regions.at(at);
        self.written.resize(first + count, region);
        first as u32
    }

    fn hit(&self, number: u32) -> [Piece; 3] {
        let begin = if self.guarded && self.cpp {
            "__SCV_XK("
        } else {
            "__SCV_X("
        };
        [text(begin), Piece::Number(number), text(");")]
    }

    fn insert(&mut self, at: usize, rank: Rank, site: u32, pieces: Vec<Piece>) {
        self.replace((at, at), rank, site, pieces);
    }

    fn replace(&mut self, (at, end): (usize, usize), rank: Rank, site: u32, pieces: Vec<Piece>) {
        self.made += 1;
        self.edits.push(Edit::Insertion(Insertion {
            at,
            rank,
            site,
            over: end - at,
            pieces,
        }));
    }

    /// Puts something around a statement or an expression. Of two around the
    /// same, the one made first is outside.
    fn wrap(
        &mut self,
        (start, end): (usize, usize),
        site: u32,
        before: Vec<Piece>,
        after: Vec<Piece>,
    ) {
        let length = self.source.len();
        let order = Reverse(self.made);
        self.insert(start, Rank::Opens(length - end), site, before);
        self.insert(end, Rank::Closes(length - start, order), site, after);
    }

    /// Whether a token is one of a macro that is blank to the parser.
    fn is_unseen(&self, token: Token) -> bool {
        self.masked.text[token.start] == b' '
            && !overlaps(&self.masked.unread, token.start, token.end)
    }

    /// How what is before token `index` ends, not looking past token `floor`.
    fn before(&self, mut index: usize, floor: usize) -> Before {
        while index > floor {
            index -= 1;
            let token = self.lexed.tokens[index];
            if token.kind == TokenKind::Directive {
                let Some((group, place)) = self.regions.places.get(&index).copied() else {
                    continue;
                };
                let lines = &self.regions.groups[group];
                if self.lexed.directive(index) == b"endif" {
                    let ends = lines.windows(2);
                    let ends = ends.map(|pair| self.before(pair[1], pair[0] + 1));
                    let ends = ends.collect::<Vec<_>>();
                    if ends.contains(&Before::Open) {
                        return Before::Open;
                    }
                    let always = self.lexed.directive(lines[place - 1]) == b"else";
                    if always && !ends.contains(&Before::Nothing) {
                        return Before::Settled;
                    }
                }
                index = lines[0];
                continue;
            }
            if self.is_unseen(token) {
                continue;
            }
            return match self.lexed.text(index) {
                b";" | b"{" | b"}" | b":" => Before::Settled,
                _ => Before::Open,
            };
        }
        Before::Nothing
    }

    fn token_at(&self, at: usize) -> usize {
        let tokens = &self.lexed.tokens;
        tokens.partition_point(|token| token.start < at)
    }

    /// Whether a statement may be put in front of what is at `at`. After
    /// `LIST_FOREACH(x, y)` it would take the place of what belongs there, and
    /// so it would after an `if (x)` whose body an `#if` may leave out.
    fn is_settled(&self, at: usize) -> bool {
        self.before(self.token_at(at), 0) != Before::Open
    }

    /// The `#pragma` right in front of a statement that is about it, by token.
    fn ruling(&self, node: Node) -> Option<usize> {
        let lines = (0..self.token_at(node.start_byte())).rev();
        let mut lines = lines.take_while(|index| {
            let token = self.lexed.tokens[*index];
            token.kind == TokenKind::Directive || self.is_unseen(token)
        });
        lines.find(|index| {
            let line = self.lexed.tokens[*index];
            is_about_what_follows(&self.source[line.start..line.end])
        })
    }

    /// Where a statement begins with the attributes and macros in front of it.
    /// None where a `#pragma` is about it, and nothing may come between.
    fn leading(&self, node: Node) -> Option<usize> {
        let start = node.start_byte();
        if let Some(line) = self.ruling(node) {
            let mut before = self.lexed.tokens[..line].iter().rev();
            // Behind what is on a line of its own nothing can be written.
            return before
                .find(|token| self.together(token.end, start))
                .filter(|token| token.kind != TokenKind::Directive)
                .map(|token| token.end);
        }
        let seen = self.masked.text[..start].trim_ascii_end().len();
        let line = self.directives.partition_point(|line| line.0 < start);
        let line = line.checked_sub(1).map(|line| self.directives[line].1);
        let from = seen.max(line.unwrap_or_default());
        if self.macros.ends_a_statement(&self.source[from..start]) {
            return Some(start);
        }
        // Behind the end of what is given to a macro: `DEBUG_ONLY(x = 1;)`.
        let mut at = from;
        let mut depth = 0;
        for index in self.token_at(from)..self.token_at(start) {
            depth += i32::from(self.lexed.text(index) == b"(");
            depth -= i32::from(self.lexed.text(index) == b")");
            if depth < 0 {
                depth = 0;
                at = self.lexed.tokens[index].end;
            }
        }
        let first = self.lexed.tokens.get(self.token_at(at));
        Some(first.map_or(start, |token| token.start.min(start)))
    }

    /// The number of a probe in front of a statement, none where none can be.
    fn probe_before(&mut self, node: Node, settled: bool) -> Vec<u32> {
        if !self.stands_alone(node)
            && (!settled || self.together(node.start_byte(), node.end_byte()))
        {
            return Vec::new();
        }
        if settled {
            let Some(at) = self.leading(node) else {
                return Vec::new();
            };
            let number = self.numbers(node.start_byte(), 1);
            let hit = self.hit(number).to_vec();
            self.insert(at, Rank::Between, number, hit);
            return vec![number];
        }
        if self.can_be_enclosed(node) {
            return self.enclose(node, Vec::new());
        }
        Vec::new()
    }

    /// Whether braces around a statement change nothing of what it does: a
    /// declaration's names would end with them.
    fn can_be_enclosed(&self, node: Node) -> bool {
        let whole = match node.kind() {
            // `LOCK_GUARD(m);` may declare something.
            "expression_statement" => {
                let first = node.named_child(0);
                let call = first.filter(|first| first.kind() == "call_expression");
                let name = call.and_then(|call| call.child_by_field_name("function"));
                name.or(first)
                    .is_some_and(|name| !self.macros.is_a_macro(self.source_of(name)))
            }
            kind => kind.ends_with("_statement") || kind == "for_range_loop",
        };
        whole && self.stands_alone(node)
    }

    /// Whether a node is a statement in the file as well as to the parser,
    /// which makes one of anything where it lost its way.
    fn stands_alone(&self, node: Node) -> bool {
        let (start, end) = (node.start_byte(), node.end_byte());
        let first = self.token_at(start);
        // `if (x)`, `else`, or a macro that is as much.
        let before = first.checked_sub(1).map(|before| self.lexed.tokens[before]);
        let follows = before.is_none_or(|before| {
            let word = self.lexed.text(first - 1);
            matches!(word, b")" | b";" | b"{" | b"}" | b":")
                || before.kind == TokenKind::Directive
                || before.kind == TokenKind::Word && !matches!(word, b"return" | b"case" | b"goto")
        });
        let tokens = &self.lexed.tokens[first..self.token_at(end)];
        let begins = tokens.first().map(|token| token.start);
        let ends = tokens.last().map(|token| token.end);
        follows
            && (begins, ends) == (Some(start), Some(end))
            && self.lexed.text(first) != b"else"
            && self.together(start, end)
    }

    /// Braces around a statement, with `first` and a probe in them.
    fn enclose(&mut self, node: Node, first: Vec<Piece>) -> Vec<u32> {
        let number = self.numbers(node.start_byte(), 1);
        let mut before = vec![text("{")];
        before.extend(first);
        before.extend(self.hit(number));
        let around = (node.start_byte(), node.end_byte());
        self.wrap(around, number, before, vec![text("}")]);
        vec![number]
    }

    // What declarations hold.

    /// Reads what is at the level of a file or a namespace, and marks the
    /// regions of each declaration behind it.
    fn declarations(&mut self, node: Node) {
        for child in children(node) {
            match child.kind() {
                "ERROR" | "declaration_list" => {
                    if child.kind() == "ERROR" {
                        self.error(child);
                    }
                    self.declarations(child);
                }
                "namespace_definition" | "linkage_specification"
                    if child_of_kind(child, "declaration_list").is_some() =>
                {
                    self.declarations(child);
                }
                _ => {
                    self.used.clear();
                    self.functions(child);
                    self.mark(child);
                }
            }
        }
    }

    /// Finds the functions in a declaration, those of classes and lambdas
    /// among them.
    fn functions(&mut self, node: Node) {
        let functions = ["function_definition", "lambda_expression"];
        let enters = |node: Node| ![&functions, SKIPPED].concat().contains(&node.kind());
        read(node, enters).for_each(|node| match node.kind() {
            "ERROR" => self.error(node),
            kind if functions.contains(&kind) => self.function(node),
            _ => {}
        });
    }

    /// Says that something was not understood, if there was code in it.
    fn error(&mut self, node: Node) {
        let holds_code = holds(node, &["compound_statement"], &[])
            || matches!(self.source_of(node), text if memchr::memchr2(b'{', b';', text).is_some());
        if holds_code {
            self.limitation(
                (node.start_byte(), node.end_byte()),
                "code-not-understood",
                true,
                "the parser does not understand this, often because of a macro it cannot see, so part of it may not be measured",
            );
        }
    }

    fn has_word(&self, node: Node, words: &[&str]) -> bool {
        let named = |child: &Node| {
            matches!(
                child.kind(),
                "type_qualifier" | "storage_class_specifier" | "virtual" | "inline"
            )
        };
        let mut children = children(node).into_iter();
        children.any(|child| named(&child) && self.reads(child, words))
    }

    /// Whether a function is `constexpr`, by a macro in front of it too.
    fn is_constexpr(&self, function: Node) -> bool {
        if function.kind() == "lambda_expression" {
            let start = function.start_byte();
            let body = function.child_by_field_name("body");
            let body = body.map_or(start, |body| body.start_byte());
            return self.macros.is_constant(&self.source[start..body]);
        }
        let declarator = function.child_by_field_name("declarator");
        let end = self.token_at(declarator.unwrap_or(function).start_byte());
        // A `friend` and a `template <…>` are no part of the function.
        let begin = (0..end).rev().find(|index| {
            self.lexed.tokens[*index].kind == TokenKind::Directive
                || matches!(self.lexed.text(*index), b";" | b"{" | b"}")
        });
        let mut head = begin.map_or(0, |begin| begin + 1)..end;
        self.cpp && head.any(|index| self.macros.is_constant(self.lexed.text(index)))
    }

    /// What a function is called, `A::f`.
    fn name_of(&self, function: Node) -> Option<String> {
        let mut at = function.child_by_field_name("declarator")?;
        while let Some(inner) = at.child_by_field_name("declarator") {
            at = inner;
        }
        let name = String::from_utf8_lossy(self.source_of(at));
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        (function.kind() == "function_definition").then_some(name)
    }

    fn function(&mut self, node: Node) {
        let whole = (node.start_byte(), node.end_byte());
        let declarator = node.child_by_field_name("declarator");
        let takes = |declarator| holds(declarator, FUNCTIONS, &[]);
        if node.kind() == "function_definition" && !declarator.is_some_and(takes) {
            // `class A_MACRO B : public C {`, with what is in it.
            self.error(node);
            children(node)
                .into_iter()
                .for_each(|child| self.functions(child));
            return;
        }
        if self.has_word(node, &["consteval"]) {
            self.limitation(
                whole,
                "consteval-function",
                false,
                "only the compiler runs a `consteval` function, so no test does",
            );
            return;
        }
        let constant = self.is_constexpr(node);
        let guarded = constant || node.kind() == "lambda_expression";
        let outer = (
            std::mem::replace(&mut self.guarded, guarded),
            std::mem::replace(&mut self.constant, constant),
            std::mem::take(&mut self.switches),
        );
        // One in another knows the names of the other.
        let outermost = self.cpp && self.natives.is_none();
        if outermost {
            self.natives = Some(Natives::of(node, self.source));
        }
        let label = self.name_of(node);
        if let Some(name) = label.as_deref() {
            let name = name.rsplit("::").next().unwrap_or(name).to_owned();
            self.out
                .functions
                .push(((constant, name), whole.0, whole.1));
        }
        let tried = child_of_kind(node, "try_statement")
            .or_else(|| child_of_kind(node, "constructor_try_statement"));
        let holder = tried.unwrap_or(node);
        let initializers = tried.map(children).unwrap_or_default();
        let parts = children(node).into_iter().chain(initializers);
        let given = parts.filter(|child| child.kind() == "field_initializer_list");
        given.for_each(|child| self.expressions(child));
        let body = holder.child_by_field_name("body");
        let body = body.or_else(|| child_of_kind(holder, "compound_statement"));
        if let Some(body) = body.filter(|body| body.kind() == "compound_statement") {
            self.body(whole, label, body);
        }
        let clauses = children(holder).into_iter();
        let clauses = clauses.filter(|clause| clause.kind() == "catch_clause");
        clauses.for_each(|clause| self.caught(clause));
        (self.guarded, self.constant, self.switches) = outer;
        if outermost {
            self.natives = None;
        }
    }

    fn body(&mut self, whole: (usize, usize), label: Option<String>, body: Node) {
        let block = statements(body);
        let runs = block.iter().filter(|node| !self.runs_nothing(**node));
        let runs = runs.copied().collect::<Vec<_>>();
        // Before C++14 a `constexpr` function holds nothing but one `return`.
        // An `#if` may choose which.
        if self.constant
            && !runs.is_empty()
            && runs.iter().all(|node| self.is_returnable(*node))
            && self.exclude_each_other(&runs)
        {
            let entries = runs.iter().map(|node| self.returned(*node));
            let entries = entries.collect::<Vec<_>>();
            self.point(whole, PointKind::Function, label, &entries.concat());
            runs.into_iter().zip(entries).for_each(|(node, entry)| {
                self.one(node, entry);
            });
            return;
        }
        let close = body.end_byte() - 1;
        let home = self.regions.at(close);
        let open = body.start_byte();
        let number = self.numbers(close, 1);
        let hit = self.hit(number).to_vec();
        // `#if A`, `int f(int a) {`, `#else`, `int f(void) {`, `#endif`: the
        // probe goes where both are over.
        let at = if self.regions.holds(self.regions.at(open), home) {
            Some(open + 1)
        } else {
            let after = |node: &&Node| self.regions.at(node.start_byte()) == home;
            let first = block.iter().find(after);
            first.map_or(Some(close), |first| self.leading(*first))
        };
        self.insert(at.unwrap_or(close), Rank::Between, number, hit);
        self.point(whole, PointKind::Function, label, &[number]);
        self.block(&block, vec![number], body);
    }

    /// Whether what this `return` returns can hold a probe.
    fn is_returnable(&self, statement: Node) -> bool {
        // `return {1, 2};` is no expression, and a name in parentheses is
        // another type to `decltype(auto)`.
        let function = statement.parent().and_then(|body| body.parent());
        let of = function.and_then(|function| function.child_by_field_name("type"));
        let plain = of.is_some_and(|of| of.kind() == "primitive_type");
        let value = statement.named_child(0).filter(|value| {
            !matches!(value.kind(), "initializer_list" | "comment")
                && (plain || value.kind() != "identifier")
        });
        statement.kind() == "return_statement"
            && value.is_some_and(|value| {
                let (start, end) = (value.start_byte(), statement.end_byte() - 1);
                !value.has_error()
                    && self.source[end] == b';'
                    && self.together(start, end)
                    && !overlaps(&self.masked.whole, start, end)
            })
    }

    /// Whether an `#if` lets only one of these be compiled.
    fn exclude_each_other(&self, nodes: &[Node]) -> bool {
        let at = |node: &Node| self.regions.at(node.start_byte());
        nodes.iter().enumerate().all(|(index, node)| {
            let before = nodes[..index].iter();
            before
                .map(at)
                .all(|other| self.regions.exclude(other, at(node)))
        })
    }

    /// The probe of a function that is one `return`, in what it returns.
    fn returned(&mut self, statement: Node) -> Vec<u32> {
        let value = statement.named_child(0).expect("a value is returned");
        let around = (value.start_byte(), statement.end_byte() - 1);
        let number = self.numbers(around.0, 1);
        let before = vec![text("(__SCV_XE("), Piece::Number(number), text("),")];
        self.wrap(around, number, before, vec![text(")")]);
        vec![number]
    }

    // Statements.

    /// Whether a statement is a declaration of which nothing runs.
    fn runs_nothing(&self, node: Node) -> bool {
        let kind = node.kind();
        // `A_MACRO(x)` without a semicolon reads as a type.
        let a_type = kind.ends_with("_specifier") && kind != "macro_type_specifier";
        if DECLARED.contains(&kind) || a_type || kind.starts_with("preproc") {
            return true;
        }
        if kind == "expression_statement" {
            return node.named_child_count() == 0;
        }
        if kind != "declaration" {
            return false;
        }
        if self.has_word(node, &["extern"]) || !self.cpp && self.has_word(node, &["static"]) {
            return true;
        }
        let mut cursor = node.walk();
        let declarators = node.children_by_field_name("declarator", &mut cursor);
        let declarators = declarators.collect::<Vec<_>>();
        let native = node.child_by_field_name("type").is_none_or(|of| {
            matches!(
                of.kind(),
                "primitive_type" | "sized_type_specifier" | "enum_specifier"
            )
        });
        let runs = |declarator: &Node| match declarator.kind() {
            "init_declarator" => true,
            _ if holds(*declarator, &["call_expression"], &[]) => true,
            _ if !self.cpp || native => false,
            "pointer_declarator" | "reference_declarator" => false,
            // `T a(b);` and `T a(b());` are variables, or functions that take
            // a `b`.
            "function_declarator" => {
                let given = declarator.child_by_field_name("parameters");
                let given = given.map(statements).unwrap_or_default();
                let names = ["type_identifier", "qualified_identifier"];
                let called = ["type_identifier", "qualified_identifier", "template_type"];
                let bare = |one: &Node| match children(*one).as_slice() {
                    [of] => names.contains(&of.kind()),
                    [of, more] => {
                        called.contains(&of.kind()) && more.kind() == "abstract_function_declarator"
                    }
                    _ => false,
                };
                !given.is_empty() && given.iter().all(bare)
            }
            _ => true,
        };
        !declarators.iter().any(runs)
    }

    /// Whether control always gets from the start of an expression or a
    /// declaration to its end.
    fn goes_through(&self, node: Node) -> bool {
        if within(&self.leaving, node.start_byte(), node.end_byte()) || node.has_error() {
            return false;
        }
        if !self.cpp {
            let calls = [
                "call_expression",
                "gnu_asm_expression",
                "compound_statement",
            ];
            return !holds(node, &calls, &[])
                && !within(&self.calling, node.start_byte(), node.end_byte());
        }
        let natives = self.natives.as_ref();
        if natives.is_some_and(|natives| {
            natives.read(node, self.source).is_some() || natives.declares(node, self.source)
        }) {
            return true;
        }
        // Any operator may be a function, and any class has constructors.
        let native = node.child_by_field_name("type");
        let native =
            native.is_some_and(|of| matches!(of.kind(), "primitive_type" | "sized_type_specifier"));
        let plain = |declarator: Node| {
            let value = declarator.child_by_field_name("value");
            value.is_none_or(|value| {
                matches!(
                    value.kind(),
                    "number_literal"
                        | "char_literal"
                        | "true"
                        | "false"
                        | "null"
                        | "string_literal"
                )
            }) && !holds(declarator, &["argument_list", "initializer_list"], &[])
        };
        let mut cursor = node.walk();
        node.kind() == "declaration"
            && native
            && node
                .children_by_field_name("declarator", &mut cursor)
                .all(plain)
    }

    /// Plans the statements of a block, which control reached if one of
    /// `reached` was written.
    fn block(&mut self, block: &[Node], reached: Vec<u32>, holder: Node) -> End {
        let now = Now {
            numbers: reached,
            dead: false,
        };
        let first = block.first().and_then(|first| first.prev_sibling());
        // A macro in front of the first may be a statement as well.
        let begins = if holder.kind() == "compound_statement" {
            holder.start_byte() + 1
        } else {
            first.map_or(holder.start_byte(), |before| before.end_byte())
        };
        self.sequence(block, now, begins, holder)
    }

    fn sequence(&mut self, block: &[Node], mut now: Now, begins: usize, holder: Node) -> End {
        let mut through = true;
        let mut last = begins;
        let mut region = self.regions.at(begins);
        for node in block {
            let start = node.start_byte();
            // A macro the parser does not see may be whole statements, and so
            // is what an `#else` has that is not read.
            if start > last && self.may_hide(last, start) {
                now.numbers.clear();
                now.dead = false;
                through = false;
            }
            last = node.end_byte();
            if self.is_misplaced(*node) {
                // A macro holds the brace that ends the function before.
                self.error(*node);
                self.class(*node);
                now = after(End::Unknown, Vec::new());
                through = false;
                continue;
            }
            if self.runs_nothing(*node) {
                self.classes(*node);
                continue;
            }
            if overlaps(&self.left_out, start, start + 1) {
                self.limitation(
                    (start, last),
                    "code-in-a-macro",
                    false,
                    "the macro that is given this may leave it out of the program, so whether it ran is not observed",
                );
                now = after(End::Unknown, Vec::new());
                through = false;
                continue;
            }
            if now.dead
                && node.kind() == "expression_statement"
                && self.macros.may_hold_a_label(&self.source[start..last])
            {
                self.limitation(
                    (start, last),
                    "code-in-a-macro",
                    false,
                    "only a label inside this macro leads here, so whether it ran is not observed",
                );
                now = after(End::Unknown, Vec::new());
                through = false;
                continue;
            }
            let here = self.regions.at(start);
            if !self.regions.holds(region, here) {
                now.dead = false;
            }
            region = here;
            let written = &self.written;
            let regions = &self.regions;
            let valid = |number: &u32| regions.holds(written[*number as usize], here);
            if !now.numbers.iter().all(valid) {
                now.numbers.clear();
            }
            if node.kind() == "case_statement" {
                let end = self.case(*node, now);
                through = false;
                now = after(end, Vec::new());
                continue;
            }
            let settled = self.is_settled(start);
            if !settled {
                now.numbers.clear();
            }
            let end = if AROUND.contains(&node.kind()) {
                if !settled && node.kind() == "compound_statement" {
                    // What `LIST_FOREACH(x, y)` in front of it runs.
                    self.nested(*node, Vec::new(), Vec::new());
                    End::Unknown
                } else {
                    self.one(*node, now.numbers.clone())
                }
            } else {
                if now.numbers.is_empty() || now.numbers.len() > MOST_TOGETHER {
                    now.numbers = self.probe_before(*node, settled);
                }
                self.one(*node, now.numbers.clone())
            };
            let end = if settled { end } else { End::Unknown };
            through &= end == End::Through;
            now = after(end, now.numbers);
        }
        let end = holder.end_byte();
        if last < end && self.may_hide(last, end) {
            return End::Unknown;
        }
        let home = self.regions.at(end - 1);
        if through {
            End::Through
        } else if now.dead && self.regions.holds(region, home) {
            End::Never
        } else if now.numbers.is_empty() {
            End::Unknown
        } else {
            End::At(now.numbers)
        }
    }

    /// Whether something between statements may run that is not read.
    fn may_hide(&self, from: usize, to: usize) -> bool {
        within(&self.leaving, from, to) || overlaps(&self.masked.unread, from, to)
    }

    /// Whether this is no statement of C++, where a function holds no other.
    fn is_misplaced(&self, node: Node) -> bool {
        let typed = node.child_by_field_name("type").is_some();
        match node.kind() {
            "template_declaration" | "namespace_definition" | "linkage_specification" => true,
            "function_definition" => self.cpp && typed,
            _ => false,
        }
    }

    /// The functions of a class declared among statements.
    fn classes(&mut self, node: Node) {
        if holds(node, &["field_declaration_list"], &["compound_statement"]) {
            self.class(node);
        }
    }

    fn class(&mut self, node: Node) {
        let outer = (
            std::mem::take(&mut self.guarded),
            std::mem::take(&mut self.constant),
        );
        self.functions(node);
        (self.guarded, self.constant) = outer;
    }

    /// Plans what an `if` or a loop runs, with `first` and, where control got
    /// there is not known, a probe in it. Returns also the numbers that show
    /// it did.
    fn nested(&mut self, node: Node, reached: Vec<u32>, first: Vec<Piece>) -> (End, Vec<u32>) {
        let start = node.start_byte();
        let here = self.regions.at(start);
        let valid = |number: &u32| self.regions.holds(self.written[*number as usize], here);
        let reached = if reached.iter().all(valid) {
            reached
        } else {
            Vec::new()
        };
        if node.kind() == "compound_statement" {
            let mut numbers = reached;
            if numbers.is_empty() || !first.is_empty() {
                let number = self.numbers(start, 1);
                let pieces = first.into_iter().chain(self.hit(number)).collect();
                self.insert(start + 1, Rank::Between, number, pieces);
                numbers = vec![number];
            }
            let end = self.block(&statements(node), numbers.clone(), node);
            return (end, numbers);
        }
        // What is put in front of a label's statement would be all that an
        // `if` without braces holds.
        let labeled = node.kind() == "labeled_statement";
        let mut numbers = reached;
        if node.kind() == "case_statement" {
            return (self.case_alone(node), Vec::new());
        }
        if (numbers.is_empty() || labeled || !first.is_empty())
            && node.kind() != "declaration"
            && self.stands_alone(node)
        {
            numbers = self.enclose(node, first);
        }
        if self.runs_nothing(node) {
            return (End::Through, numbers);
        }
        (self.one(node, numbers.clone()), numbers)
    }

    fn statement(&mut self, node: Node, reached: &[u32]) {
        let at = (node.start_byte(), node.end_byte());
        self.point(at, PointKind::Statement, None, reached);
    }

    /// Plans one statement, which control reached if one of `reached` was
    /// written.
    fn one(&mut self, node: Node, reached: Vec<u32>) -> End {
        let at = (node.start_byte(), node.end_byte());
        match node.kind() {
            "compound_statement" => self.block(&statements(node), reached, node),
            "if_statement" => {
                self.statement(node, &reached);
                self.if_statement(node)
            }
            "while_statement" | "do_statement" | "for_statement" => {
                self.statement(node, &reached);
                self.looped(node, reached)
            }
            "for_range_loop" => {
                self.statement(node, &reached);
                self.ranged(node);
                End::Unknown
            }
            "switch_statement" => {
                self.statement(node, &reached);
                self.switch(node);
                End::Unknown
            }
            "try_statement" | "seh_try_statement" => {
                children(node)
                    .into_iter()
                    .for_each(|child| match child.kind() {
                        "compound_statement" => {
                            self.nested(child, reached.clone(), Vec::new());
                        }
                        "catch_clause" | "seh_except_clause" | "seh_finally_clause" => {
                            self.caught(child);
                        }
                        _ => {}
                    });
                End::Unknown
            }
            "labeled_statement" | "attributed_statement" => {
                let inner = statements(node);
                let colon = child_of_kind(node, ":");
                let Some(colon) = colon else {
                    let inner = inner.iter().rev().take(1).copied().collect::<Vec<_>>();
                    return self.block(&inner, reached, node);
                };
                let number = self.numbers(at.0, 1);
                let hit = self.hit(number).to_vec();
                self.insert(colon.end_byte(), Rank::Between, number, hit);
                let after = |inner: &&Node| inner.start_byte() >= colon.end_byte();
                let inner = inner.iter().filter(after).copied().collect::<Vec<_>>();
                self.block(&inner, vec![number], node)
            }
            // `LIST_FOREACH(item, head) { … }` reads as a function without a
            // type.
            "function_definition" => {
                self.statement(node, &reached);
                if let Some(body) = child_of_kind(node, "compound_statement") {
                    self.nested(body, Vec::new(), Vec::new());
                }
                End::Unknown
            }
            "ERROR" => {
                self.error(node);
                End::Unknown
            }
            kind => {
                self.statement(node, &reached);
                let outer = self.guarded;
                if kind == "declaration" {
                    let constant = ["constexpr", "constinit"];
                    let skip = self.has_word(node, &constant);
                    // What initializes a constant may have to be one.
                    self.guarded |= self.has_word(node, &["const", "static"]);
                    if !skip {
                        self.expressions(node);
                    }
                } else {
                    self.expressions(node);
                }
                self.guarded = outer;
                if JUMPS.contains(&kind) || is_a_throw(node) {
                    End::Never
                } else if self.goes_through(node) {
                    End::Through
                } else {
                    End::Unknown
                }
            }
        }
    }

    fn caught(&mut self, clause: Node) {
        let body = child_of_kind(clause, "compound_statement");
        // `CATCH_AND_LOG()` has its body in the macro.
        if let Some(body) = body.filter(|body| self.is_written(*body)) {
            self.nested(body, Vec::new(), Vec::new());
        }
    }

    // Branches.

    /// How `node` ends for one at `from`. If an `#if` may leave it out, other
    /// code may be there instead, which ends as it likes.
    fn as_seen_from(&self, from: usize, node: Node, end: End) -> End {
        let (outer, inner) = (self.regions.at(from), self.regions.at(node.start_byte()));
        if self.regions.holds(inner, outer) {
            end
        } else {
            End::Unknown
        }
    }

    fn if_statement(&mut self, node: Node) -> End {
        let at = (node.start_byte(), node.end_byte());
        let clause = node.child_by_field_name("condition");
        let consequence = part(node, "consequence");
        let alternative = node.child_by_field_name("alternative");
        // Where an `#if` has the `else`, what is behind it may be what the
        // `if` runs.
        let sure = alternative.is_none_or(|clause| self.together(at.0, clause.start_byte()));
        let alternative = alternative.map(|clause| statements(clause).pop().unwrap_or(clause));
        let word = |child: Node, words| self.reads(child, words);
        let mut heads = children(node).into_iter().take(3);
        let consteval = heads.clone().any(|child| word(child, &["consteval"]));
        let constexpr = heads.any(|child| word(child, &["constexpr"]));
        let expression = clause.and_then(|clause| self.condition_of(clause));
        let constant = expression.is_some_and(|expression| self.is_constant(expression));
        if consteval || constant {
            self.limitation(
                at,
                "constant-condition",
                false,
                "what this condition comes to is known before the program runs, so it is no branch",
            );
            self.nested(consequence, Vec::new(), Vec::new());
            if let Some(alternative) = alternative {
                self.nested(alternative, Vec::new(), Vec::new());
            }
            return End::Unknown;
        }
        let expression = expression.filter(|_| !constexpr);
        let Some((clause, expression)) = clause.zip(expression) else {
            // `if (auto x = f())`, or one the compiler decides: what it runs
            // says which way it went.
            let whole = self.together(at.0, consequence.end_byte());
            let (_, yes) = self.nested(consequence, Vec::new(), Vec::new());
            let no = match alternative {
                Some(alternative) => self.nested(alternative, Vec::new(), Vec::new()).1,
                None if whole => {
                    let number = self.numbers(at.0, 1);
                    let mut otherwise = vec![text(" else {")];
                    otherwise.extend(self.hit(number));
                    otherwise.push(text("}"));
                    let rank = Rank::Closes(self.source.len() - at.0, Reverse(self.made));
                    self.insert(consequence.end_byte(), rank, number, otherwise);
                    vec![number]
                }
                None => Vec::new(),
            };
            let no = if sure { no } else { Vec::new() };
            self.observed_two_way(at, "if", yes, no);
            return End::Unknown;
        };
        let [yes, no] = self.decide(at, "if", expression, Some(clause));
        let no = if sure { no } else { Vec::new() };
        let (first, yes) = self.nested(consequence, yes, Vec::new());
        let (second, no) = match alternative {
            Some(alternative) => self.nested(alternative, no, Vec::new()),
            None => (End::Through, no),
        };
        let first = self.as_seen_from(at.0, consequence, first);
        let second = match alternative {
            Some(alternative) if sure => self.as_seen_from(at.0, alternative, second),
            Some(_) => End::Unknown,
            None => second,
        };
        if first == End::Through && second == End::Through && self.goes_through(expression) {
            return End::Through;
        }
        let mut together = Vec::new();
        for (end, reached) in [(first, yes), (second, no)] {
            match end {
                End::Through if !reached.is_empty() => together.extend(reached),
                End::At(numbers) => together.extend(numbers),
                End::Never => continue,
                End::Through | End::Unknown => return End::Unknown,
            }
        }
        if together.is_empty() {
            End::Never
        } else {
            End::At(together)
        }
    }

    /// `two_way` for "true" and "false", or a limitation where one of them has
    /// no number.
    fn observed_two_way(&mut self, at: (usize, usize), kind: &str, yes: Vec<u32>, no: Vec<u32>) {
        if yes.is_empty() || no.is_empty() {
            self.limitation(
                at,
                "condition-not-observed",
                true,
                "an `#if` is in the middle of this, so which way the condition went is not observed",
            );
            return;
        }
        self.two_way(at, kind, [("true", "true", yes), ("false", "false", no)]);
    }

    /// The expression of a condition, none where it declares something.
    fn condition_of<'t>(&mut self, clause: Node<'t>) -> Option<Node<'t>> {
        let value = if clause.kind() == "condition_clause" {
            if let Some(initializer) = clause.child_by_field_name("initializer") {
                self.expressions(initializer);
            }
            part(clause, "value")
        } else {
            clause
        };
        let value = unparenthesized(value);
        if value.kind().ends_with("declaration") || value.kind().ends_with("declarator") {
            self.expressions(value);
            return None;
        }
        Some(value)
    }

    fn is_constant(&self, condition: Node) -> bool {
        matches!(
            unparenthesized(condition).kind(),
            "true" | "false" | "number_literal"
        )
    }

    fn looped(&mut self, node: Node, reached: Vec<u32>) -> End {
        let at = (node.start_byte(), node.end_byte());
        if let Some(initializer) = node.child_by_field_name("initializer") {
            self.expressions(initializer);
        }
        if let Some(update) = node.child_by_field_name("update") {
            self.expressions(update);
        }
        let body = part(node, "body");
        if !self.is_written(node) {
            self.limitation(
                at,
                "loop-in-a-macro",
                false,
                "the condition of this loop is in a macro, so how it ended is not observed; what it runs is",
            );
            self.nested(body, Vec::new(), Vec::new());
            return End::Unknown;
        }
        let first = if node.kind() == "do_statement" {
            reached
        } else {
            Vec::new()
        };
        let clause = node.child_by_field_name("condition");
        let Some(clause) = clause else {
            self.limitation(
                at,
                "loop-without-condition",
                false,
                "a loop without a condition has none to observe, so no branch obligation is recorded for it",
            );
            self.nested(body, first, Vec::new());
            return End::Unknown;
        };
        let expression = self.condition_of(clause);
        if self.ruling(node).is_some() {
            self.limitation(
                at,
                "loop-of-a-pragma",
                true,
                "a `#pragma` is about this loop, which may not be written otherwise, so its condition is not observed",
            );
            self.nested(body, Vec::new(), Vec::new());
            return End::Unknown;
        }
        let Some(expression) = expression else {
            // `while (T *x = next())`: its body says that it held, and what
            // follows that it did not, if nothing else leaves the loop.
            let (_, yes) = self.nested(body, Vec::new(), Vec::new());
            if breaks(body)
                || self.may_hide(body.start_byte(), body.end_byte())
                || !self.together(at.0, at.1)
            {
                self.limitation(
                    at,
                    "condition-declares",
                    true,
                    "this condition declares a variable, and the loop is also left by a `break`, so whether the condition ended it is not observed",
                );
                return End::Unknown;
            }
            let number = self.numbers(at.0, 1);
            let mut after = self.hit(number).to_vec();
            after.push(text("}"));
            self.wrap(at, number, vec![text("{")], after);
            self.two_way(
                at,
                "loop",
                [("true", "true", yes), ("false", "false", vec![number])],
            );
            return End::At(vec![number]);
        };
        if self.is_constant(expression) {
            // `do { … } while (0)` is no loop.
            if node.kind() != "do_statement" || !self.reads(expression, &["0", "false"]) {
                self.limitation(
                    at,
                    "loop-with-constant-condition",
                    false,
                    "a loop whose condition is a constant can only go one way, so no branch obligation is recorded for it",
                );
            }
            self.nested(body, first, Vec::new());
            return End::Unknown;
        }
        let of_a_for = node.kind() == "for_statement";
        let clause = (!of_a_for).then_some(clause);
        let [yes, no] = self.decide(at, "loop", expression, clause);
        let first = if node.kind() == "do_statement" {
            first
        } else {
            yes
        };
        self.nested(body, first, Vec::new());
        if no.is_empty() || breaks(body) || self.may_hide(body.start_byte(), body.end_byte()) {
            End::Unknown
        } else {
            self.as_seen_from(at.0, body, End::At(no))
        }
    }

    /// `for (x : y)`: whether it ran its body at all, by a flag the body sets.
    fn ranged(&mut self, node: Node) {
        let at = (node.start_byte(), node.end_byte());
        for field in ["initializer", "right"] {
            if let Some(child) = node.child_by_field_name(field) {
                self.expressions(child);
            }
        }
        let body = part(node, "body");
        if !self.together(at.0, at.1) || self.ruling(node).is_some() {
            self.nested(body, Vec::new(), Vec::new());
            self.observed_two_way(at, "for", Vec::new(), Vec::new());
            return;
        }
        let zero = self.numbers(at.0, 1);
        let flag = |after: &'static str| [text("__scv_f"), Piece::Number(zero), text(after)];
        let mut before = vec![text("{int ")];
        before.extend(flag("=0;"));
        let mut otherwise = vec![text("if(!")];
        otherwise.extend(flag("){"));
        otherwise.extend(self.hit(zero));
        otherwise.push(text("}}"));
        self.wrap(at, zero, before, otherwise);
        let first = self.edits.len();
        let (_, entered) = self.nested(body, Vec::new(), flag("=1;").to_vec());
        // The flag goes with what sets it.
        self.edits[first..].iter_mut().for_each(|edit| match edit {
            Edit::Insertion(insertion) if entered.contains(&insertion.site) => {
                insertion.site = zero;
            }
            _ => {}
        });
        self.two_way(
            at,
            "for",
            [
                ("zero", "zero iterations", vec![zero]),
                ("entered", "entered", entered),
            ],
        );
    }

    fn switch(&mut self, node: Node) {
        let at = (node.start_byte(), node.end_byte());
        let condition = self.condition_of(part(node, "condition"));
        condition
            .into_iter()
            .for_each(|value| self.expressions(value));
        let body = part(node, "body");
        self.switches.push(Switch {
            inside: Vec::new(),
            arms: Vec::new(),
            default: false,
        });
        let block = body.kind() == "compound_statement";
        if block {
            let inside = statements(body);
            let now = Now {
                numbers: Vec::new(),
                dead: true,
            };
            self.sequence(&inside, now, body.start_byte() + 1, body);
        } else {
            self.nested(body, Vec::new(), Vec::new());
        }
        let switch = self.switches.pop().expect("pushed above");
        if let Some(outer) = self.switches.last_mut() {
            outer.inside.push(at);
        }
        // A `default` in what was not read would be the second.
        let tokens = self.token_at(at.0)..self.token_at(at.1);
        let unread = tokens.into_iter().any(|index| {
            let token = self.lexed.tokens[index];
            let name = self.lexed.text(index);
            let within = |range: &(usize, usize)| range.0 <= token.start && token.end <= range.1;
            let hidden = name == b"default" && self.masked.unread.iter().any(within);
            (hidden || self.macros.has_a_case(name)) && !switch.inside.iter().any(within)
        });
        let guarded = switch.arms.iter().any(|arm| arm.2 == UNOBSERVED);
        if !block || unread || guarded || !self.together(at.0, body.start_byte()) {
            self.limitation(
                at,
                "switch-not-observed",
                true,
                "which case this `switch` chose is not observed, only what each runs",
            );
            return;
        }
        let id = self.id("branch", at);
        let region = self.region(at.0);
        let mut arms = switch.arms.into_iter().enumerate();
        let mut arms = arms
            .by_ref()
            .map(|(place, (label, region, number))| {
                let arm = CppArm {
                    region,
                    numbers: vec![number],
                };
                (format!("{id}.{place}"), label, arm)
            })
            .collect::<Vec<_>>();
        if !switch.default {
            let number = self.numbers(body.start_byte(), 1);
            let mut otherwise = vec![text("default:")];
            otherwise.extend(self.hit(number));
            otherwise.push(text("break;"));
            // At the end it could jump over an initialization.
            self.insert(body.start_byte() + 1, Rank::Between, number, otherwise);
            let arm = CppArm {
                region,
                numbers: vec![number],
            };
            arms.push((format!("{id}.none"), "no case matched".to_owned(), arm));
        }
        self.branch(at, id, "switch", arms);
    }

    /// A `case` with what it runs. Where the one before runs into it, that
    /// one jumps over the probe that says it was chosen.
    fn case(&mut self, node: Node, now: Now) -> End {
        let start = node.start_byte();
        let colon = child_of_kind(node, ":");
        let past = colon.expect("the grammar asks for it").end_byte();
        if is_of_a_bare_switch(node) || is_of_the_one_before(node) {
            return self.case_alone(node);
        }
        let number = self.numbers(start, 1);
        let mut hit = self.hit(number).to_vec();
        let mut chosen = number;
        let mut reached = vec![number];
        if !now.dead {
            if self.constant {
                chosen = UNOBSERVED;
            } else {
                let from = self.falling(start);
                let jump = vec![text("goto __scv_"), Piece::Number(number), text(";")];
                self.insert(from, Rank::Between, number, jump);
                hit.extend([text("__scv_"), Piece::Number(number), text(":;")]);
                if now.numbers.is_empty() {
                    reached.clear();
                } else {
                    reached.extend(now.numbers);
                }
            }
        }
        self.insert(past, Rank::Between, number, hit);
        let default = child_of_kind(node, "default").is_some();
        let region = self.region(start);
        let label = if default {
            "default".to_owned()
        } else {
            self.first_line((start, past - 1))
        };
        if let Some(switch) = self.switches.last_mut() {
            switch.default |= default;
            switch.arms.push((label, region, chosen));
        }
        let inner = statements(node);
        let inner = inner
            .into_iter()
            .filter(|inner| inner.start_byte() >= past)
            .collect::<Vec<_>>();
        self.sequence(
            &inner,
            Now {
                numbers: reached.clone(),
                dead: false,
            },
            past,
            node,
        )
        .or_reached(reached)
    }

    /// A `case` that is all that an `if`, or a `switch` without braces, holds,
    /// with the one statement behind it. The grammar has all that follows in
    /// the block as this one's, so no braces can stand around it.
    fn case_alone(&mut self, node: Node) -> End {
        let start = node.start_byte();
        let colon = child_of_kind(node, ":");
        let past = colon.expect("the grammar asks for it").end_byte();
        if is_of_a_bare_switch(node) {
            self.limitation(
                (start, past),
                "switch-not-observed",
                true,
                "which case a `switch` without braces chose is not observed, only what it runs",
            );
        } else if let Some(switch) = self.switches.last_mut() {
            switch.default |= child_of_kind(node, "default").is_some();
            switch.arms.push((String::new(), 0, UNOBSERVED));
        }
        let inner = statements(node);
        let mut inner = inner.iter().filter(|inner| inner.start_byte() >= past);
        let Some(only) = inner.next() else {
            return End::Unknown;
        };
        self.nested(*only, Vec::new(), Vec::new());
        let rest = inner.copied().collect::<Vec<_>>();
        let now = after(End::Unknown, Vec::new());
        match self.sequence(&rest, now, only.end_byte(), node) {
            End::Through => End::Unknown,
            end => end,
        }
    }

    /// Where a jump into the next `case` goes: in front of what says that it
    /// falls through, which has to be right in front of the `case`.
    fn falling(&self, case: usize) -> usize {
        let mut from = None;
        let before = (0..self.token_at(case)).rev().map_while(|index| {
            let name = self.lexed.text(index);
            let token = self.lexed.tokens[index];
            let word = token.kind == TokenKind::Word;
            let part = match name {
                b"[" | b"(" | b"__attribute__" | b"clang" | b"gnu" => from.is_some(),
                // Of `gnu::fallthrough`, not of a label.
                b":" => {
                    let colon = |index: &usize| self.lexed.text(*index) == b":";
                    from.is_some() && [index.saturating_sub(1), index + 1].iter().any(colon)
                }
                b"]" | b")" | b";" => from.is_none(),
                _ => word && from.is_none() && self.macros.falls_through(name),
            };
            from = from.map(|_| token.start).or(word.then_some(token.start));
            part.then_some(from)
        });
        let from = before.last().flatten();
        from.filter(|from| self.together(*from, case))
            .unwrap_or(case)
    }

    // Decisions.

    /// Plans a condition, and returns the numbers that show that it was true
    /// and that it was false: none where that is not observed.
    fn decide(
        &mut self,
        at: (usize, usize),
        kind: &str,
        expression: Node,
        clause: Option<Node>,
    ) -> [Vec<u32>; 2] {
        let (conditions, flow) = self.conditions(expression);
        let several = conditions.len() > 1;
        let place = (expression.start_byte(), expression.end_byte());
        let whole = self.is_whole(place) && !expression.has_error();
        let count = if conditions.len() > WIDEST {
            usize::MAX
        } else {
            flow.count()
        };
        let read = whole && count <= MOST_WAYS;
        if several && !read {
            let (kind, reason) = if whole {
                (
                    "decision-too-wide",
                    "too many conditions to tell every way through them apart, so only what the decision came to is observed, not whether each condition decided it",
                )
            } else {
                (
                    "decision-not-split",
                    "an `#if` or a macro is in the middle of this decision, so its conditions are not observed one by one",
                )
            };
            self.limitation(place, kind, true, reason);
        }
        if read && several {
            return self.several(at, kind, expression, conditions, flow);
        }
        // As a whole, in the parentheses it has where something is in the
        // middle of it.
        let around = match clause {
            Some(clause) if !whole => {
                let initializer = clause.child_by_field_name("initializer");
                let start = initializer.map_or(clause.start_byte() + 1, |init| init.end_byte());
                (start, clause.end_byte() - 1)
            }
            _ => place,
        };
        let edits = self.inside(&conditions).concat();
        if !whole && clause.is_none() || !self.together(around.0, around.1) {
            if !several {
                self.observed_two_way(at, kind, Vec::new(), Vec::new());
            }
            self.edits.extend(edits);
            return [Vec::new(), Vec::new()];
        }
        let first = self.numbers(around.0, 2);
        self.edits.push(Edit::Decision(Decision {
            start: around.0,
            end: around.1,
            flow: Flow(vec![[Next::End(true), Next::End(false)]]),
            conditions: vec![Condition {
                start: around.0,
                end: around.1,
                edits,
            }],
            number: first,
            guarded: self.guarded && self.cpp,
            written_out: true,
        }));
        let numbers = [vec![first], vec![first + 1]];
        let [yes, no] = numbers.clone();
        self.two_way(at, kind, [("true", "true", yes), ("false", "false", no)]);
        numbers
    }

    /// Whether a range can have something put around it and into it.
    fn is_whole(&self, (start, end): (usize, usize)) -> bool {
        !overlaps(&self.directives, start, end) && !overlaps(&self.masked.whole, start, end)
    }

    /// What is put into each of these expressions.
    fn inside(&mut self, expressions: &[Node]) -> Vec<Vec<Edit>> {
        let outer = std::mem::take(&mut self.edits);
        let inside = expressions.iter().map(|expression| {
            self.expressions(*expression);
            let mut edits = std::mem::take(&mut self.edits);
            sort(&mut edits);
            edits
        });
        let inside = inside.collect();
        self.edits = outer;
        inside
    }

    fn several(
        &mut self,
        at: (usize, usize),
        kind: &str,
        expression: Node,
        conditions: Vec<Node>,
        flow: Flow,
    ) -> [Vec<u32>; 2] {
        let place = (expression.start_byte(), expression.end_byte());
        if self.mutates {
            self.connect(expression);
        }
        let ways = flow.ways();
        let first = self.numbers(place.0, ways.len());
        let inside = self.inside(&conditions);
        let texts = conditions.iter().map(|node| self.source_of(*node));
        let copies = flow.copies();
        let mut copied = 0;
        let mut can = ways.len() <= MOST_WRITTEN;
        for ((text, copies), edits) in texts.zip(&copies).zip(&inside) {
            // What is put in is written again too.
            copied += (copies - 1) * (text.len() + 40 * edits.len());
            can &= *copies == 1 || flat(text).is_some();
        }
        self.edits.push(Edit::Decision(Decision {
            start: place.0,
            end: place.1,
            conditions: conditions
                .iter()
                .zip(inside)
                .map(|(node, edits)| Condition {
                    start: node.start_byte(),
                    end: node.end_byte(),
                    edits,
                })
                .collect(),
            flow,
            number: first,
            guarded: self.guarded && self.cpp,
            written_out: can && copied <= MOST_COPIED,
        }));
        let numbers = [true, false].map(|outcome| {
            let ways = ways.iter().zip(first..);
            let ways = ways.filter(|(way, _)| way.outcome == outcome);
            ways.map(|(_, number)| number).collect::<Vec<_>>()
        });
        let id = self.id("decision", place);
        let branch = format!("{id}:outcome");
        let region = self.region(at.0);
        let arms = ["true", "false"].into_iter().zip(numbers.clone());
        let arms = arms.map(|(label, numbers)| {
            let arm = CppArm { region, numbers };
            (format!("{branch}:{label}"), label.to_owned(), arm)
        });
        let arms = arms.collect();
        self.branch(at, branch, kind, arms);
        let (line, column) = self.lines.position(place.0);
        let region = self.region(place.0);
        let texts = conditions.iter().map(|node| {
            let text = String::from_utf8_lossy(self.source_of(*node));
            text.into_owned()
        });
        self.out.decisions.push(CppDecision {
            meta: DecisionMeta {
                id,
                file: self.file.to_owned(),
                line,
                column,
                source: self.first_line(place),
                conditions: texts.collect(),
                kind: kind.to_owned(),
            },
            region,
            branch: self.out.branches.len() - 1,
            first,
            vectors: ways.iter().map(|way| way.vector).collect(),
        });
        numbers
    }

    /// Whether a node is an "and", or an "or", if either, and its two sides.
    fn connective<'t>(&self, node: Node<'t>) -> Option<(bool, Node<'t>, Node<'t>)> {
        if node.kind() != "binary_expression" {
            return None;
        }
        let operator = part(node, "operator");
        let and = self.reads(operator, &["&&", "and"]);
        let either = and || self.reads(operator, &["||", "or"]);
        either.then(|| (and, part(node, "left"), part(node, "right")))
    }

    /// What a `!` in front of a decision is about: one of a single condition
    /// is part of it.
    fn negated<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        let operator = node.child_by_field_name("operator");
        let not = node.kind() == "unary_expression"
            && operator.is_some_and(|operator| self.reads(operator, &["!", "not"]));
        let mut inner = unparenthesized(node.child_by_field_name("argument").filter(|_| not)?);
        let negated = inner;
        while let Some(argument) = inner
            .child_by_field_name("argument")
            .filter(|_| inner.kind() == "unary_expression")
        {
            inner = unparenthesized(argument);
        }
        self.connective(inner).map(|_| negated)
    }

    /// The conditions of a decision in the order they are evaluated, and where
    /// each one's two values lead. Read from the last to the first: where the
    /// left side of an "and" leads when true is the first of its right side.
    fn conditions<'t>(&self, root: Node<'t>) -> (Vec<Node<'t>>, Flow) {
        let mut lefts = Vec::new();
        let mut backwards = Vec::<(Node, [Next; 2])>::new();
        let mut node = root;
        let mut next = [Next::End(true), Next::End(false)];
        loop {
            let inner = unparenthesized(node);
            if let Some((and, left, right)) = self.connective(inner) {
                lefts.push((left, and, next));
                node = right;
                continue;
            }
            if let Some(negated) = self.negated(inner) {
                node = negated;
                next.reverse();
                continue;
            }
            backwards.push((node, next));
            let last = backwards.len() - 1;
            let Some((left, and, [yes, no])) = lefts.pop() else {
                let forwards = |next| match next {
                    Next::Condition(place) => Next::Condition(last - place),
                    end => end,
                };
                let conditions = backwards.iter().rev();
                let (nodes, flow) = conditions
                    .map(|(node, next)| (*node, next.map(forwards)))
                    .unzip();
                return (nodes, Flow(flow));
            };
            let right = Next::Condition(last);
            node = left;
            next = if and { [right, no] } else { [yes, right] };
        }
    }

    /// Plans the decisions, the lambdas and the classes in an expression.
    fn expressions(&mut self, node: Node) {
        let mut left = Vec::new();
        let mut node = node;
        loop {
            let at = (node.start_byte(), node.end_byte());
            if self.mutates {
                self.mutate(node);
            }
            match node.kind() {
                "lambda_expression" => self.function(node),
                "field_declaration_list" => self.class(node),
                "ERROR" => self.error(node),
                "array_declarator" => {}
                kind if SKIPPED.contains(&kind) => {}
                "compound_statement" => {
                    let of_a_value = node.parent();
                    let of_a_value =
                        of_a_value.filter(|parent| parent.kind() == "parenthesized_expression");
                    if of_a_value.is_some() {
                        // GNU's `({ … })`.
                        self.block(&statements(node), Vec::new(), node);
                    } else if node.named_child_count() > 0 {
                        self.limitation(
                            at,
                            "code-in-a-macro",
                            true,
                            "a macro is given these statements, so which of them ran is not observed",
                        );
                    }
                }
                "call_expression" if self.is_kept(node) => {
                    if self.decides(node) {
                        self.limitation(
                            at,
                            "condition-in-a-macro",
                            false,
                            "the macro keeps the text of what it is given, or wants a constant, so the conditions in it are not observed",
                        );
                    }
                }
                "conditional_expression" => {
                    let condition = part(node, "condition");
                    let consequence = node.child_by_field_name("consequence");
                    if consequence.is_some() && !self.is_constant(condition) {
                        self.decide(at, "ternary", condition, None);
                    } else {
                        left.push(condition);
                    }
                    left.extend(consequence);
                    left.extend(node.child_by_field_name("alternative"));
                }
                _ if self.connective(node).is_some() => {
                    self.decide(at, "value", node, None);
                }
                "declaration" if self.has_word(node, &["constexpr", "constinit"]) => {}
                _ => left.extend(children(node).into_iter().rev()),
            }
            let Some(next) = left.pop() else {
                break;
            };
            node = next;
        }
    }

    // Mutants.

    /// Puts a switch where an operator or a call has mutants.
    fn mutate(&mut self, node: Node) {
        let at = (node.start_byte(), node.end_byte());
        let Some(found) = self.mutable(node) else {
            return;
        };
        let operator = found.operator;
        let operands = ["left", "right", "argument"].iter();
        let operands = operands.filter_map(|field| node.child_by_field_name(field));
        let plain = operands.map(|operand| {
            let text = flat(self.source_of(operand));
            text.and_then(|text| String::from_utf8(text).ok())
        });
        let Some(plain) = plain.collect::<Option<Vec<_>>>() else {
            return;
        };
        let site = self.numbers(at.0, found.mutants.len());
        let region = self.regions.at(at.0);
        let mutants = (site..).zip(found.mutants);
        let mutants = mutants.map(|(number, (mutator, replacement))| CppMutant {
            number,
            site,
            region,
            mutator,
            replacement,
            at: operator,
            whole: at,
        });
        self.out.mutants.extend(mutants);
        let number = |offset: u32| Piece::Number(site + offset);
        let shape = if self.cpp {
            found.shape.in_cpp(&number)
        } else {
            found.shape.in_c(&number, &plain)
        };
        self.wrap(at, site, shape.before, shape.after);
        if let Some(between) = shape.operator {
            self.replace(operator, Rank::Between, site, between);
        }
    }

    /// What mutants an expression has itself, where a switch can stand.
    fn mutable(&self, node: Node) -> Option<Mutable> {
        let at = (node.start_byte(), node.end_byte());
        if !self.is_whole(at) || node.has_error() || !self.is_written(node) {
            return None;
        }
        if node.kind() == "call_expression" {
            let removable = self.is_a_statement(node) && !self.is_of_a_macro(node);
            return removable.then(|| Mutable::call(at));
        }
        let operator = node.child_by_field_name("operator")?;
        let first = operator.start_byte() == at.0;
        let text = std::str::from_utf8(self.source_of(operator)).unwrap_or_default();
        let found = Mutable::of(node.kind(), text, first)?;
        let operands = ["left", "right", "argument"].iter();
        let operands = operands.filter_map(|field| node.child_by_field_name(field));
        let operands = operands.collect::<Vec<_>>();
        let literal = |kinds: &[&str]| operands.iter().any(|node| kinds.contains(&node.kind()));
        // What the compiler knows is no code, and text has no numbers in it.
        let known = |node: &Node| matches!(node.kind(), "number_literal" | "char_literal");
        let is_text = literal(&[
            "string_literal",
            "concatenated_string",
            "raw_string_literal",
        ]);
        if operands.iter().all(known) || is_text {
            return None;
        }
        Some(Mutable {
            operator: (operator.start_byte(), operator.end_byte()),
            ..found
        })
    }

    /// Whether nothing takes what a call gives.
    fn is_a_statement(&self, call: Node) -> bool {
        let statement = call.parent();
        let statement = statement.filter(|parent| parent.kind() == "expression_statement");
        let block = statement.and_then(|statement| statement.parent());
        // The last of GNU's `({ … })` is its value.
        let of_a_value = block
            .and_then(|block| block.parent())
            .is_some_and(|around| around.kind() == "parenthesized_expression");
        block.is_some() && !of_a_value
    }

    /// Whether a macro is what a call calls: what it stands for may be no
    /// expression.
    fn is_of_a_macro(&self, call: Node) -> bool {
        let name = call.child_by_field_name("function");
        name.is_none_or(|name| {
            let name = self.source_of(name);
            self.macros.is_a_macro(name) || crate::cpp_mutants::is_a_macro(name)
        })
    }

    /// Puts a switch for each "and" and "or" of a decision around it: with
    /// one of them on, the decision is the author's text with that one turned
    /// around.
    fn connect(&mut self, decision: Node) {
        let mut connectives = Vec::new();
        let first = self.written.len() as u32;
        let Some(turned) = self.turned(decision, first, &mut connectives) else {
            return;
        };
        let at = (decision.start_byte(), decision.end_byte());
        let count = connectives.len() as u32;
        self.numbers(at.0, connectives.len());
        let region = self.regions.at(at.0);
        let mutants = (first..).zip(connectives);
        let mutants = mutants.map(|(number, (operator, and, whole))| CppMutant {
            number,
            site: first,
            region,
            mutator: "LogicalOperator",
            replacement: if and { "||" } else { "&&" },
            at: operator,
            whole,
        });
        self.out.mutants.extend(mutants);
        let which = if self.cpp {
            let count = format!(", {count}>()?");
            vec![
                text("(::__scv::in<"),
                Piece::Number(first),
                Piece::Text(count.into()),
            ]
        } else {
            let count = format!(", {count})?");
            vec![
                text("(__SCV_IN("),
                Piece::Number(first),
                Piece::Text(count.into()),
            ]
        };
        let before = [which, turned, vec![text(":(")]].concat();
        self.wrap(at, first, before, vec![text("))")]);
    }

    /// `node` as the author wrote it, on one line, with a switch at each "and"
    /// and "or" in it: `a && b` is `!(!a || !b)`, so what turns one into the
    /// other is to turn around what goes in and what comes out.
    fn turned(
        &self,
        node: Node,
        first: u32,
        connectives: &mut Vec<Connective>,
    ) -> Option<Vec<Piece>> {
        let inner = unparenthesized(node);
        if let Some((and, left, right)) = self.connective(inner) {
            let operator = part(inner, "operator");
            let number = Piece::Number(first + connectives.len() as u32);
            connectives.push((
                (operator.start_byte(), operator.end_byte()),
                and,
                (inner.start_byte(), inner.end_byte()),
            ));
            let turn = |value: Vec<Piece>| {
                let before = [text("(__SCV_K("), number.clone(), text(")!=!!(")];
                [before.to_vec(), value, vec![text("))")]].concat()
            };
            let left = self.turned(left, first, connectives);
            let right = self.turned(right, first, connectives);
            let between = vec![text(if and { "&&" } else { "||" })];
            let both = left.zip(right);
            return both.map(|(left, right)| turn([turn(left), between, turn(right)].concat()));
        }
        if let Some(negated) = self.negated(inner) {
            let negated = self.turned(negated, first, connectives);
            return negated.map(|value| [vec![text("!(")], value, vec![text(")")]].concat());
        }
        let plain = flat(self.source_of(node));
        let plain = plain.and_then(|plain| String::from_utf8(plain).ok());
        plain.map(|plain| vec![Piece::Text(plain.into())])
    }

    /// Whether a call is a macro's that keeps the text of its arguments.
    fn is_kept(&self, call: Node) -> bool {
        let name = call.child_by_field_name("function");
        name.is_some_and(|name| self.macros.keeps_text(self.source_of(name)))
    }

    fn decides(&self, node: Node) -> bool {
        read(node, |_| true).any(|node| {
            matches!(node.kind(), "conditional_expression" | "lambda_expression")
                || self.connective(node).is_some()
        })
    }

    // Regions.

    /// Behind a declaration, says which of the regions it is in, and of those
    /// in it, are compiled.
    fn mark(&mut self, node: Node) {
        self.mark_at(node.end_byte());
    }

    fn mark_at(&mut self, mut end: usize) {
        // What the grammar takes for the end of a class may be inside of it.
        if inside(&self.braces, end) {
            return;
        }
        let used = std::mem::take(&mut self.used);
        let used = used.into_iter();
        let missing = used.filter(|region| !self.regions.all[*region].marked);
        let missing = missing.collect::<BTreeSet<_>>();
        if missing.is_empty() {
            return;
        }
        let next = self.lexed.tokens.get(self.token_at(end)).copied();
        if let Some(next) = next.filter(|next| self.source[next.start] == b';') {
            end = next.end;
        }
        let home = self.regions.at(end);
        let around = self.regions.around(home).collect::<BTreeSet<_>>();
        for region in missing.intersection(&around) {
            self.regions.all[*region].marked = true;
            let site = MARKS + *region as u32;
            let mark = vec![text(" __SCV_MARK("), Piece::Number(site), text(")")];
            self.insert(end, Rank::Between, site, mark);
        }
        let mut inside = BTreeSet::new();
        for region in missing.difference(&around) {
            let chain = self.regions.around(*region);
            inside.extend(chain.take_while(|region| !around.contains(region)));
            self.regions.all[*region].marked = true;
        }
        if inside.is_empty() {
            return;
        }
        let changed = inside.iter().copied();
        let changed = changed.filter(|region| self.is_changed(*region, end));
        changed.collect::<Vec<_>>().into_iter().for_each(|region| {
            self.regions.all[region].known = false;
        });
        // Another declaration may be in one that is inside this one only by
        // half, and mark it by itself.
        let site = MARKS + *inside.iter().next().expect("not empty") as u32;
        let mut pieces = Vec::new();
        let roots = inside.iter().filter(|region| {
            let outer = self.regions.all[**region].outer;
            outer.is_some_and(|outer| !inside.contains(&outer))
        });
        let roots = roots.copied().collect::<Vec<_>>();
        self.conditions_again(&roots, &inside, &missing, &mut pieces);
        pieces.extend([
            text("\n#line "),
            Piece::Line(self.line_named(end)),
            text("\n"),
        ]);
        self.insert(end, Rank::Between, site, pieces);
    }

    /// The `#if`s of `regions` once more, with nothing but marks in them.
    fn conditions_again(
        &self,
        regions: &[usize],
        inside: &BTreeSet<usize>,
        missing: &BTreeSet<usize>,
        pieces: &mut Vec<Piece>,
    ) {
        let groups = regions.iter().map(|region| self.regions.all[*region].group);
        for group in groups.collect::<BTreeSet<_>>() {
            let lines = &self.regions.groups[group];
            let begins = |index: &&usize| self.lexed.directive(**index) != b"endif";
            let lines = lines.iter().take_while(begins);
            lines.enumerate().for_each(|(place, index)| {
                let line = self.lexed.tokens[*index];
                pieces.extend([text("\n"), Piece::Source(line.start, line.end)]);
                let region = regions.iter().find(|region| {
                    let region = &self.regions.all[**region];
                    (region.group, region.place) == (group, place)
                });
                let Some(region) = region else {
                    return;
                };
                if missing.contains(region) {
                    let site = MARKS + *region as u32;
                    pieces.extend([text("\n__SCV_MARK("), Piece::Number(site), text(")")]);
                }
                let inner = inside.iter().filter(|inner| {
                    let outer = self.regions.all[**inner].outer;
                    outer == Some(*region)
                });
                let inner = inner.copied().collect::<Vec<_>>();
                self.conditions_again(&inner, inside, missing, pieces);
            });
            pieces.push(text("\n#endif"));
        }
    }

    /// Whether a macro that decides over a region is defined, or no longer,
    /// between its `#if` and `end`.
    fn is_changed(&self, region: usize, end: usize) -> bool {
        let Region { group, place, .. } = self.regions.all[region];
        let lines = &self.regions.groups[group];
        let asked = lines[..=place].iter().map(|line| self.lexed.tokens[*line]);
        let asked = asked.collect::<Vec<_>>();
        let last = self.token_at(end);
        let mut changed = lines[0] + 1..last;
        changed.any(|index| {
            if !matches!(self.lexed.directive(index), b"define" | b"undef") {
                return false;
            }
            let line = self.lexed.tokens[index];
            let words = Lexed::of_a_macro(&self.source[line.start..line.end]);
            let name = words.text(2);
            asked.iter().any(|line| {
                let words = Lexed::of_a_macro(&self.source[line.start..line.end]);
                (0..words.tokens.len()).any(|index| words.text(index) == name)
            })
        })
    }

    /// The number the file's own `#line`s give to the line of a place.
    fn line_named(&self, at: usize) -> usize {
        let line = self.lines.position(at).0;
        let before = self.directives.partition_point(|line| line.0 < at);
        let named = self.directives[..before].iter().rev().find_map(|given| {
            let text = Lexed::of_a_macro(&self.source[given.0..given.1]);
            let number = if text.text(1) == b"line" { 2 } else { 1 };
            let number = std::str::from_utf8(text.text(number)).unwrap_or_default();
            let number = number.parse::<usize>().ok();
            let ends = self.lines.position(given.1).0;
            number.map(|number| number + line - ends - 1)
        });
        named.unwrap_or(line)
    }

    /// What the parse says nothing of: code that an `#if` splits, and code in
    /// macros.
    fn unread(&mut self) {
        let mut last = 0;
        for (start, end) in self.masked.unread.clone() {
            if start < last {
                continue;
            }
            last = end;
            let tokens = self.token_at(start)..self.token_at(end);
            tokens.into_iter().for_each(|index| {
                let of_the_group = self.lexed.directive(index);
                if !matches!(of_the_group, b"else" | b"elif" | b"elifdef" | b"elifndef") {
                    return;
                }
                // Never marked, so what it says is said unless the build is
                // known to leave it out.
                let line = self.lexed.tokens[index];
                self.region(line.start);
                self.limitation_in(
                    self.regions.at(line.end),
                    (line.start, line.end),
                    "if-branch-not-read",
                    true,
                    "an `#if` splits a statement here, and only its first branch is read, so where this one is compiled it is not measured",
                );
            });
        }
        for index in 0..self.lexed.tokens.len() {
            let line = self.lexed.tokens[index];
            if self.lexed.directive(index) == b"define"
                && has_branches(&self.source[line.start..line.end])
            {
                self.limitation(
                    (line.start, line.end),
                    "branches-in-a-macro",
                    false,
                    "the preprocessor puts what a macro stands for where it is used, so its branches are not counted; each use is measured as the statement it is in",
                );
            }
        }
    }
}

impl End {
    /// The end of a `case`, told from what is known behind its label rather
    /// than from the statement before it.
    fn or_reached(self, reached: Vec<u32>) -> Self {
        match self {
            Self::Through if reached.is_empty() => Self::Unknown,
            Self::Through => Self::At(reached),
            other => other,
        }
    }
}

/// What the numbers of marks count from until all others are given.
const MARKS: u32 = 1 << 31;

/// The number of a `case` that a probe cannot tell was chosen.
const UNOBSERVED: u32 = u32::MAX;

/// What is known behind a statement that `reached` showed was reached.
fn after(end: End, reached: Vec<u32>) -> Now {
    let (numbers, dead) = match end {
        End::Through => (reached, false),
        End::At(numbers) => (numbers, false),
        End::Unknown => (Vec::new(), false),
        End::Never => (Vec::new(), true),
    };
    Now { numbers, dead }
}

fn is_a_throw(node: Node) -> bool {
    let thrown = node.named_child(0);
    node.kind() == "expression_statement"
        && thrown.is_some_and(|thrown| thrown.kind() == "throw_expression")
}

/// Whether a `#pragma` is about the statement behind it.
fn is_about_what_follows(line: &[u8]) -> bool {
    let words = Lexed::of_a_macro(line);
    let about: &[&[u8]] = &[b"omp", b"acc", b"unroll", b"ivdep", b"simd", b"vector"];
    words.text(1) == b"pragma"
        && match words.text(2) {
            b"GCC" => matches!(words.text(3), b"ivdep" | b"unroll"),
            b"clang" => words.text(3) == b"loop",
            word => about.contains(&word),
        }
}

/// Whether a `#define` stands for something that goes one way or another.
fn has_branches(line: &[u8]) -> bool {
    let lexed = Lexed::of_a_macro(line);
    let parameters = lexed
        .tokens
        .get(3)
        .is_some_and(|open| lexed.text(3) == b"(" && open.start == lexed.tokens[2].end);
    (3..lexed.tokens.len()).any(|index| match lexed.text(index) {
        b"if" | b"for" | b"switch" | b"?" => true,
        // Not of `do { … } while (0)`.
        b"while" => lexed.before(index) != b"}",
        text @ (b"&" | b"|") => {
            let end = lexed.tokens[index].end;
            let next = lexed.tokens.get(index + 1);
            parameters
                && lexed.text(index + 1) == text
                && next.is_some_and(|next| next.start == end)
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_in_braces_of_no_namespace_is_inside() {
        let source = b"namespace a { int b; }\nextern \"C\" { int c; }\nstruct d {\n#if X\n int e() {\n#else\n int f() {\n#endif\n }\n int g;\n};\nint h;\nBEGIN\nstruct i { int j; ";
        let lexed = Lexed::of(source);
        let braces = braces(&lexed);
        for (name, expected) in [
            ("b;", false),
            ("c;", false),
            ("e()", true),
            ("f()", true),
            ("g;", true),
            ("h;", false),
            ("BEGIN", false),
            ("j;", true),
        ] {
            let at = memchr::memmem::find(source, name.as_bytes()).unwrap();
            assert_eq!(inside(&braces, at), expected, "{name}");
        }
    }

    /// Of each statement: its line and the numbers that say whether it ran.
    fn statements_of(source: &str) -> Vec<(usize, Vec<u32>)> {
        let mut macros = Macros::default();
        macros.collect(source.as_bytes());
        macros.classify();
        let plan = instrument("a.cpp", source.as_bytes(), true, &macros, false);
        let points = plan.points.iter();
        let of = |point: &CppPoint| (point.meta.line, point.numbers.clone());
        points.map(of).collect()
    }

    /// The source as it is compiled, without what is put in front of it.
    fn written(source: &str) -> (String, Vec<String>) {
        let mut macros = Macros::default();
        macros.collect(source.as_bytes());
        macros.classify();
        let plan = instrument("a.c", source.as_bytes(), false, &macros, false);
        let limits = plan
            .limitations
            .iter()
            .map(|limit| limit.value["kind"].to_string());
        let limits = limits.collect();
        let written = crate::cpp_writer::write(source.as_bytes(), &plan.edits, 0, &BTreeSet::new());
        let text = String::from_utf8(written.text).unwrap();
        // One number is as good as another here.
        let mut parts = text.split("__SCV_X(");
        let mut text = parts.next().unwrap().to_owned();
        for part in parts {
            text.push_str("HIT ");
            text.push_str(part.split_once(");").unwrap().1);
        }
        (text, limits)
    }

    #[test]
    fn a_switch_without_braces_takes_in_nothing_that_follows() {
        for (source, expected) in [
            (
                "int f(int v) { switch (v) case 1: v++; return v; }",
                "switch (v) case 1: {HIT v++;} HIT return v; }",
            ),
            (
                "int f(int v) { switch (v) case 1: case 2: v++; return v; }",
                "switch (v) case 1: case 2: {HIT v++;} HIT return v; }",
            ),
            (
                "int f(int v) { while (v) switch (v) default: v--; return v; }",
                "switch (v) default: {HIT v--;} HIT return v; }",
            ),
            (
                "int f(int v) { switch (v) case 1: ; return v; }",
                "switch (v) case 1: {HIT ;} HIT return v; }",
            ),
        ] {
            let (text, limits) = written(source);
            assert!(text.contains(expected), "{text}");
            assert!(limits.iter().all(|kind| kind == "\"switch-not-observed\""));
            assert!(!limits.is_empty());
        }
    }

    #[test]
    fn what_ends_in_one_branch_of_an_if_says_nothing_of_another() {
        let source = "void f(int a) {\nif (a == 0)\n#ifdef X\nreturn;\n#else\na = 3;\n#endif\na++;\n\
                      while (a < 9)\n#ifdef X\na++;\n#else\nbreak;\n#endif\na--;\n}\n";
        let statements = statements_of(source);
        let on = |line: usize| {
            let found = statements.iter().find(|statement| statement.0 == line);
            found.unwrap().1.clone()
        };
        // The condition's two numbers are 1 and 2, the loop's 5 and 6.
        assert_eq!(on(8).len(), 1);
        assert!(!on(2).contains(&on(8)[0]) && !(1..3).contains(&on(8)[0]));
        assert!(on(15).iter().all(|number| on(15).len() == 1 && *number > 5));
    }

    /// What a file is compiled as, each probe as `HIT`, and what is said not
    /// to be observed.
    fn planned(cpp: bool, mutates: bool, source: &str) -> String {
        let source = source.as_bytes();
        let mut macros = Macros::default();
        macros.collect(source);
        macros.classify();
        let plan = instrument("a", source, cpp, &macros, mutates);
        let written = crate::cpp_writer::write(source, &plan.edits, 0, &BTreeSet::new());
        let mut text = String::from_utf8_lossy(&written.text).into_owned();
        for probe in ["__SCV_XK(", "__SCV_X("] {
            let hit = if probe.contains('K') { "KEPT" } else { "HIT" };
            while let Some((before, after)) = text.split_once(probe) {
                text = format!("{before}{hit}{}", after.split_once(");").unwrap().1);
            }
        }
        let limits = plan.limitations.iter();
        let limits = limits.map(|limit| format!(" !{}", limit.value["kind"].as_str().unwrap()));
        format!("{text}{}", limits.collect::<String>())
    }

    /// Whether each case is C++, whether it has mutants, the file and what it
    /// is written as.
    fn cases() -> impl Iterator<Item = (bool, bool, &'static str, &'static str)> {
        let cases = include_str!("cpp_instrumenter_cases.txt");
        cases.split("\n@@ ").skip(1).map(|case| {
            let (language, case) = case.split_once('\n').unwrap();
            let (source, expected) = case.split_once("\n@=\n").unwrap();
            let mutates = language.ends_with("mutants");
            (language.starts_with("C++"), mutates, source, expected)
        })
    }

    #[test]
    fn each_shape_of_code_is_written_as_it_should_be() {
        for (cpp, mutates, source, expected) in cases() {
            let planned = planned(cpp, mutates, source);
            assert_eq!(planned.trim_end(), expected.trim_end(), "{source}");
        }
    }

    #[test]
    fn a_file_that_ends_anywhere_is_read() {
        for (cpp, mutates, source, _) in cases() {
            for end in 0..source.len() {
                planned(cpp, mutates, &source[..end]);
            }
        }
        assert_eq!(planned(false, true, "int a;"), "int a;");
    }

    #[test]
    fn what_no_mark_says_was_left_out_may_have_been_compiled() {
        let region = |outer, number, marked| CppRegion {
            outer,
            number,
            marked,
        };
        let file = CppFile {
            regions: vec![
                region(None, 5, true),
                region(Some(0), 6, true),
                region(Some(1), 7, false),
            ],
            ..CppFile::default()
        };
        let compiled = |region, marks: &[u32]| {
            let marks = marks.iter().copied().collect();
            file.is_compiled(region, &marks)
        };
        assert!(compiled(2, &[5, 6]) && compiled(1, &[5, 6]) && compiled(0, &[5]));
        assert!(!compiled(2, &[5]) && !compiled(1, &[6]));
    }
}
