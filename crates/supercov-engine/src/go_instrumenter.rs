//! Supercov-owned Go parsing and obligation discovery.
//!
//! Go's own `go test -cover` is statement-level and knows nothing about which
//! test reached a line, which branch arm was taken, or whether a condition
//! independently affected its decision. It stays a development oracle, exactly
//! as LLVM does for Rust; the product measures from this tree.
//!
//! The denominator comes from a lossless concrete syntax tree, so every
//! obligation carries the byte range it was discovered at. A line Supercov
//! cannot anchor is not silently dropped: it is either an obligation with a
//! location or it is absent from the manifest entirely.

use std::borrow::Cow;
use std::collections::BTreeMap;

use tree_sitter::{Node, Parser};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoInstrumenterError {
    Parse(String),
}

impl std::fmt::Display for GoInstrumenterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GoInstrumenterError::Parse(detail) => write!(f, "Go parse error: {detail}"),
        }
    }
}

/// Where a probe has to observe, paired with the obligation it answers for.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GoProbeTarget {
    Statement {
        id: String,
    },
    Function {
        id: String,
    },
    /// One arm of a branch: the runtime records which alternative ran.
    ///
    /// Conditions and decision outcomes deliberately have no probe. The
    /// recorded vector already says which conditions were evaluated and what
    /// the decision came to, so a probe beside it would store the same fact
    /// twice and charge for it on the hottest path instrumentation has.
    Alternative {
        branch: String,
        alternative: String,
    },
    /// One way a Go or JVM decision can end, where each of its conditions is
    /// reached by one path only: its packed vector, and the probe of the branch arm it
    /// takes (`owned_evidence::read_ends`).
    End {
        decision: u32,
        vector: u64,
        alternative: u32,
    },
    /// A comparison's operands, for weak mutation: the runtime stores the
    /// relations they were seen in as bits (`lt` 1, `eq` 2, `gt` 4,
    /// `unordered` 8), and the run reads them as the site's outcomes. `site`
    /// is the operator's position, `file:line:column`.
    Comparison {
        site: String,
    },
    /// An integer operation's result beside each of its mutants', for weak
    /// mutation: bits 16 and 32 say the mutant's value was the same or
    /// differed (`<site>#0`, the operator's swap), 64 and 128 the same of a
    /// removed self-assignment (`<site>#1`, `x += y` to `x = y`).
    Operation {
        site: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoProbe {
    pub id: u64,
    pub target: GoProbeTarget,
    /// Byte offset the probe observes, for the rewriter that comes next.
    pub at: usize,
    /// The probes whose stores say this one was reached, where it has none of
    /// its own: any of them (`owned_evidence::read_ends`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GoFileObligations {
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    /// Everything the rewriter must insert to observe these obligations.
    pub edits: Vec<GoEdit>,
    /// Conditions per decision, in the order the runtime indexes them. The
    /// harness passes this to `Arm` so the runtime can size its vectors.
    pub decision_widths: Vec<u8>,
    /// Bytes the rewriter removes: a probed comparison's operator, which
    /// becomes the comma between the probe's arguments.
    pub removed: Vec<(usize, usize)>,
}

/// An obligation's identity, derived from what it is rather than from how many
/// came before it.
///
/// A counter per file collides the moment a project has two of them: every
/// file starts again at 1, two obligations share an id with different
/// metadata, and the reader refuses the whole archive. A counter across the
/// project would be unique but would shift every id after any insertion, so
/// adding one statement would invalidate every acknowledgement below it.
///
/// The file, the kind and the byte range answer both: unique across a project,
/// and unchanged by edits to any other file.
pub(crate) fn stable_obligation_id(
    language: &str,
    file: &str,
    kind: &str,
    start: usize,
    end: usize,
) -> String {
    let encoded = crate::stable_ids::digest(&[file, kind, &start.to_string(), &end.to_string()]);
    format!("{language}:{kind}:{encoded}")
}

/// One parse, with no attempt to read past anything the grammar refuses.
fn parse_exactly(source: &str) -> Result<tree_sitter::Tree, GoInstrumenterError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_go::LANGUAGE.into())
        .expect("the Go grammar is built for this tree-sitter");
    let tree = parser
        .parse(source, None)
        .expect("a parser given its language and no time limit returns a tree");
    if tree.root_node().has_error() {
        return Err(GoInstrumenterError::Parse(parse_failure(&tree, source)));
    }
    Ok(tree)
}

/// The three-byte stand-in written over `new` where its argument is a value.
///
/// Any identifier of the same length would do; the parse never resolves it and
/// the stand-in is never written to disk. Three bytes is the whole point: byte
/// ranges are what every obligation, probe and edit is anchored by, so the
/// tree read from the stand-in has to describe the author's file offset for
/// offset.
const NEW_VALUE_STAND_IN: &str = "nEw";

/// Go 1.26 extended `new` to take a value: `new(x)` is a pointer to a copy of
/// `x`, where before the argument could only be a type.
///
/// tree-sitter-go still models `new` and `make` as a call whose argument list
/// holds a type, so `new("hello")` does not parse -- and a Go file Supercov
/// cannot parse carries no obligations, which is how a package using the
/// construct came to be measured as though it held nothing at all. It is not a
/// rare corner: one codebase this was reported from has 913 call sites across
/// 94 files, and code generators emit it, so a project reintroduces it on
/// every `go generate`.
///
/// The grammar cannot express it, so the parse reads a stand-in: at each call
/// site whose argument is not a type, the three bytes of `new` become another
/// identifier, which makes the call an ordinary one the grammar does accept.
/// Nothing else changes -- not a byte of length, not a token beside it -- so
/// the tree is the author's file in every respect that is measured, and the
/// text every obligation quotes is still sliced from the file itself.
///
/// Per call site rather than per file, because the type forms must be left
/// alone: `new(map[string]int)` parses only while `new` is the builtin, and
/// `new(v)` is a type to the grammar and a value to the compiler without
/// either of them being able to tell from the syntax. Whichever it is, both
/// readings parse, so the stand-in is spent only where the argument is
/// something no type could be.
fn stand_in_for_new_values(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut masked: Option<String> = None;
    let mut at = 0;
    while at < bytes.len() {
        if let Some(past) = skip_literal_or_comment(bytes, at) {
            at = past;
            continue;
        }
        let Some(open) = builtin_new_at(bytes, at) else {
            at += 1;
            continue;
        };
        let Some(close) = closing_parenthesis(bytes, open) else {
            at += 3;
            continue;
        };
        if !parses_as_a_type(&source[open + 1..close]) {
            masked
                .get_or_insert_with(|| source.to_owned())
                .replace_range(at..at + 3, NEW_VALUE_STAND_IN);
        }
        at += 3;
    }
    masked
}

/// Whether `new` starts here as the builtin being called, and where its
/// argument list opens.
///
/// `new` is not a keyword in Go. `pool.new(v)` is somebody's own method and
/// `renewed` is an ordinary identifier, and the grammar reads both perfectly
/// well already; only a bare `new` immediately followed by `(` is the builtin
/// the grammar has a special rule for.
///
/// Read as bytes rather than as text, and the whole scan with it. Go source is
/// UTF-8, and a `&str` sliced part way through a rune does not return a wrong
/// answer, it panics -- which would mean Supercov breaking the suite it was
/// asked to measure over an accent in a comment. Bytes are safe to walk
/// because no byte of a multi-byte rune is ever ASCII, so nothing the scan
/// looks for can be found inside one.
fn builtin_new_at(bytes: &[u8], at: usize) -> Option<usize> {
    if !bytes[at..].starts_with(b"new") {
        return None;
    }
    if at > 0 && (is_identifier_byte(bytes[at - 1]) || bytes[at - 1] == b'.') {
        return None;
    }
    // Go permits whitespace between the callee and its arguments.
    let mut open = at + 3;
    while open < bytes.len() && bytes[open].is_ascii_whitespace() {
        open += 1;
    }
    (bytes.get(open) == Some(&b'(')).then_some(open)
}

fn is_identifier_byte(byte: u8) -> bool {
    // Anything outside ASCII is a continuation or lead byte of a rune, and Go
    // identifiers may hold those; treating them as part of a name is what
    // keeps `naïvenew` from reading as the builtin.
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// The parenthesis that closes the one opened at `open`, counting only what is
/// outside a comment or a literal.
fn closing_parenthesis(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut at = open;
    while at < bytes.len() {
        if let Some(past) = skip_literal_or_comment(bytes, at) {
            at = past;
            continue;
        }
        match bytes[at] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Whether this argument is something Go could name a type by.
///
/// Asked of the grammar rather than guessed at, because the two readings are
/// not distinguishable by shape: `new(int)` and `new(someVar)` are the same
/// syntax, and only the type checker knows which is which. That ambiguity does
/// no harm here -- both readings parse -- so the only question worth asking is
/// whether the argument is something no type could be, which a declaration
/// answers exactly.
fn parses_as_a_type(argument: &str) -> bool {
    // `parse_exactly`, never `parse`: an argument may hold a `new(...)` of its
    // own, and asking the tolerant parser would start again from the top.
    parse_exactly(&format!("package p\n\nvar _ {}\n", argument.trim())).is_ok()
}

/// Just past the comment or literal starting here, or None if one does not.
///
/// Scanning for a construct in Go text means knowing when the text is not
/// code: a `)` inside a string closes nothing, and `// new(` is a remark.
fn skip_literal_or_comment(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = &bytes[at..];
    if rest.starts_with(b"//") {
        return Some(
            bytes[at..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |end| at + end),
        );
    }
    if rest.starts_with(b"/*") {
        return Some(
            bytes[at + 2..]
                .windows(2)
                .position(|pair| pair == b"*/")
                .map_or(bytes.len(), |end| at + 4 + end),
        );
    }
    // A raw string runs to its next backquote and holds no escapes at all.
    if bytes[at] == b'`' {
        return Some(
            bytes[at + 1..]
                .iter()
                .position(|byte| *byte == b'`')
                .map_or(bytes.len(), |end| at + 2 + end),
        );
    }
    let quote = match bytes[at] {
        b'"' | b'\'' => bytes[at],
        _ => return None,
    };
    let mut cursor = at + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            // An escape consumes whatever follows it, so `"\""` is one string
            // and not two.
            b'\\' => cursor += 2,
            // An unterminated literal is not Go; the file will not parse
            // either way, and stopping at the line keeps the scan bounded.
            b'\n' => return Some(cursor),
            byte if byte == quote => return Some(cursor + 1),
            _ => cursor += 1,
        }
    }
    Some(bytes.len())
}

pub fn parse(source: &str) -> Result<tree_sitter::Tree, GoInstrumenterError> {
    let refusal = match parse_exactly(source) {
        Ok(tree) => return Ok(tree),
        Err(refusal) => refusal,
    };
    // Only now, so every file the grammar already reads costs nothing extra
    // and reads exactly as it did before.
    let stand_in = stand_in_for_new_values(source).ok_or_else(|| refusal.clone())?;
    // And the refusal reported is the one about the author's own file: a
    // stand-in that did not help must not put its own name in the message.
    parse_exactly(&stand_in).map_err(|_| refusal)
}

/// Where a parse went wrong, phrased so a reader knows where to look.
///
/// "source does not parse" for a nine-hundred-line file, or a byte offset into
/// it, says only that something is wrong. tree-sitter recovers as it goes, so
/// the outermost error node routinely spans a whole class while the token it
/// actually choked on is deep inside: the innermost one is the one worth
/// naming.
pub(crate) fn parse_failure(tree: &tree_sitter::Tree, source: &str) -> String {
    let mut stack = vec![(0_usize, tree.root_node())];
    let nodes = std::iter::from_fn(|| {
        let (depth, node) = stack.pop()?;
        // Every child, not only those that report an error of their own: an
        // ERROR node holds the tokens it did manage to read, and the one that
        // actually failed is among them.
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor).map(|child| (depth + 1, child)));
        Some((depth, node))
    });
    let deepest = nodes.fold(None, |deepest: Option<(usize, Node)>, (depth, node)| {
        if (node.is_error() || node.is_missing()) && deepest.is_none_or(|(found, _)| depth > found)
        {
            Some((depth, node))
        } else {
            deepest
        }
    });
    let Some((_, node)) = deepest else {
        return "source does not parse".to_owned();
    };
    let start = node.start_position();
    let mut line = source
        .lines()
        .nth(start.row)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if line.chars().count() > 120 {
        line = line.chars().take(117).collect::<String>() + "...";
    }
    let what = if node.is_missing() {
        "missing syntax"
    } else {
        "unexpected syntax"
    };
    // A recovered ERROR node can swallow everything from the construct it
    // opened to the end of it, and the reader needs to know how far that is:
    // "line 174" alone reads as a one-line problem when the parser gave up on
    // four hundred.
    let end = node.end_position().row + 1;
    let through = if end > start.row + 1 {
        format!(" (through line {end})")
    } else {
        String::new()
    };
    format!(
        "{what} at line {}, column {}{through}: {line}",
        start.row + 1,
        start.column + 1,
    )
}

/// Statements Go nests directly inside a block. Declarations that cannot
/// execute -- an import, a type -- carry no coverage question and are absent
/// rather than counted as uncovered.
/// How many ancestors `node` has: a wrapper deeper in the tree goes inside
/// one at the same bytes.
fn depth(node: Node) -> i32 {
    std::iter::successors(node.parent(), Node::parent).count() as i32
}

pub(crate) fn is_statement(kind: &str) -> bool {
    matches!(
        kind,
        "assignment_statement"
            | "break_statement"
            | "const_declaration"
            | "continue_statement"
            | "dec_statement"
            | "defer_statement"
            | "expression_statement"
            | "expression_switch_statement"
            | "fallthrough_statement"
            | "for_statement"
            | "go_statement"
            | "goto_statement"
            | "if_statement"
            | "inc_statement"
            | "labeled_statement"
            | "return_statement"
            | "select_statement"
            | "send_statement"
            | "short_var_declaration"
            | "type_switch_statement"
            | "var_declaration"
    )
}

struct Collector<'a> {
    file: &'a str,
    source: &'a str,
    alias: &'a str,
    next_probe: &'a mut u64,
    edits: Vec<GoEdit>,
    points: Vec<PointMeta>,
    branches: Vec<BranchMeta>,
    decisions: Vec<DecisionMeta>,
    probes: BTreeMap<u64, GoProbe>,
    /// The probes a statement's own store says, by where it starts.
    said_at: std::collections::HashMap<usize, Vec<u64>>,
    limitations: Vec<serde_json::Value>,
    widths: Vec<u8>,
    /// How many decisions the module already numbered before this file. The
    /// runtime holds one decision-state array for the whole module, so an
    /// index that meant "the first decision in this file" would land on every
    /// other file's first decision too.
    decision_base: u32,
    /// Whether this file's Go has generics, which a decision used as a value
    /// needs to keep its type.
    generics: bool,
    /// The conditions of `if` and `for`, unparenthesized: decisions where
    /// they stand, so not decisions as values too.
    conditions: std::collections::HashSet<(usize, usize)>,
    /// Decisions used as values in a file without generics.
    unmeasured_values: Vec<(String, usize, usize, String)>,
    /// Whether comparisons get weak mutation's value probes.
    comparisons: bool,
    /// Whether branches are measured: unless the run left them out
    /// (`--metric lines`), when no branch, loop or switch outcome and no
    /// decision's conditions are probed. A run that lists its mutants judges
    /// them by those probes, so it places them whatever it measures.
    branches_measured: bool,
    removed: Vec<(usize, usize)>,
    /// What the type checker says of each mutated token's expression, by
    /// the token's offset: an operation is probed only where it is an
    /// integer one whose type the file can write.
    facts: Option<&'a std::collections::HashMap<usize, SiteFacts>>,
}

/// The wrapper the condition of a branch needs. A single operand is a loop's,
/// which has no arm for its end: `F` records it. An `if` of one has no use for
/// a wrapper, since its arms say which way it went.
///
/// The condition goes in converted, `bool(c)`: a named boolean type (`type
/// Flag bool`) is not assignable to `bool`, and a condition of one stopped the
/// package compiling. A condition needs only to be a boolean, so the
/// conversion changes nothing it decides.
///
/// A decision whose conditions record its ends themselves needs none.
fn branch_wrapper(alias: &str, arms: &[u64], decision: Observed) -> (String, &'static str) {
    let (when_true, when_false) = (arms[0], arms[1]);
    match decision {
        Observed::Ends => (String::new(), ""),
        Observed::Vector(index, local) => (
            format!("{alias}.BD({when_true}, {when_false}, {index}, &{local}, bool("),
            "))",
        ),
        Observed::Outcome => (format!("{alias}.F({when_false}, bool("), "))"),
    }
}

/// What a branch's condition records by itself.
#[derive(Debug, PartialEq, Eq)]
enum Observed {
    /// Nothing: a single condition, whose value is the branch's outcome.
    Outcome,
    /// The decision's index and the local holding this evaluation's bits.
    Vector(usize, String),
    /// The way it ended, vector and outcome both (`decision_ends`).
    Ends,
}

/// Widest decision whose vector fits the runtime's one word.
const PACKED_WIDTH: usize = 24;

/// Where a packed vector holds its values and its outcome; the conditions
/// evaluated take the bits below the values.
const PACKED_VALUE_SHIFT: u32 = 24;
const PACKED_OUTCOME_SHIFT: u32 = 48;

/// The conditions evaluated on the way to a point in a decision, and their
/// values.
type Path = (u64, u64);

/// The vector each condition ends the decision with, when it is true and
/// when it is false: `None` where the decision goes on. `None` altogether
/// for a decision with a condition several paths reach -- `c` in `(a || b)
/// && c` follows a true `a` and a true `b`: its value does not say which.
fn decision_ends(node: Node, source: &str) -> Option<Vec<[Option<u64>; 2]>> {
    /// The paths on which `node` is true, and on which it is false, given
    /// those that reach it.
    fn walk(
        node: Node,
        source: &str,
        reached: Vec<Path>,
        position: &mut u32,
    ) -> Option<[Vec<Path>; 2]> {
        let node = unparenthesized(node);
        if !is_logical(node, source) {
            let [(evaluated, values)] = reached[..] else {
                return None;
            };
            let bit = 1 << *position;
            *position += 1;
            return Some([
                vec![(evaluated | bit, values | bit)],
                vec![(evaluated | bit, values)],
            ]);
        }
        let and = &source[field(node, "operator").byte_range()] == "&&";
        let [mut yes, mut no] = walk(field(node, "left"), source, reached, position)?;
        let on = std::mem::take(if and { &mut yes } else { &mut no });
        let [right_yes, right_no] = walk(field(node, "right"), source, on, position)?;
        yes.extend(right_yes);
        no.extend(right_no);
        Some([yes, no])
    }
    let mut width = 0;
    let [yes, no] = walk(node, source, vec![(0, 0)], &mut width)?;
    let mut ends = vec![[None; 2]; width as usize];
    // A decision is true on one path at least, and false on one.
    let yes = yes.into_iter().map(|path| (path, 1));
    let no = no.into_iter().map(|path| (path, 0));
    yes.chain(no).for_each(|((evaluated, values), outcome)| {
        // The condition evaluated last ended it.
        let last = evaluated.ilog2();
        ends[last as usize][usize::from(values >> last & 1 == 0)] =
            Some(evaluated | values << PACKED_VALUE_SHIFT | outcome << PACKED_OUTCOME_SHIFT);
    });
    Some(ends)
}

/// Whether a probe may be placed before this node.
///
/// Go has slots that hold a statement but are not statement positions: the
/// init and post clauses of a `for`, and the initialiser of an `if` or a
/// `switch`. A probe there turns `for i := 0; c; i++` into a four-clause loop
/// that does not compile. Every real statement is a child of a `statement_list`,
/// so that is the rule rather than a list of exceptions to remember.
/// The `fallthrough` a case clause ends with, if it ends with one.
fn ending_fallthrough(clause: Node) -> Option<Node> {
    let body = clause
        .children(&mut clause.walk())
        .find(|child| child.kind() == "statement_list")?;
    // A clause has a statement list only when it holds a statement: one of
    // nothing, or of comments, has none.
    let last = body
        .named_child(body.named_child_count() - 1)
        .expect("a statement list holds a statement");
    (last.kind() == "fallthrough_statement").then_some(last)
}

pub(crate) fn in_statement_position(node: Node) -> bool {
    node.parent()
        .is_some_and(|parent| parent.kind() == "statement_list")
}

/// The statement a block or a clause starts with, where that one has a probe
/// of its own: reached exactly when the block is entered.
fn first_probed(holder: Node) -> Option<Node> {
    let list = holder
        .children(&mut holder.walk())
        .find(|child| child.kind() == "statement_list")?;
    list.named_children(&mut list.walk())
        .find(|child| child.kind() != "comment")
        .filter(|first| is_statement(first.kind()))
}

/// The statement that runs after `node` whatever happens, where it has a
/// probe of its own. None for a labeled one, which a `goto` reaches too.
fn next_probed(node: Node) -> Option<Node> {
    std::iter::successors(node.next_named_sibling(), Node::next_named_sibling)
        .find(|next| next.kind() != "comment")
        .filter(|next| is_statement(next.kind()) && next.kind() != "labeled_statement")
}

/// Whether nothing after the block runs once it is entered: it ends by
/// returning or by a jump.
fn always_leaves(block: Node) -> bool {
    block
        .children(&mut block.walk())
        .find(|child| child.kind() == "statement_list")
        .and_then(|list| {
            list.named_children(&mut list.walk())
                .filter(|child| child.kind() != "comment")
                .last()
        })
        .is_some_and(|last| {
            matches!(
                last.kind(),
                "return_statement" | "break_statement" | "continue_statement" | "goto_statement"
            )
        })
}

/// Whether evaluating the expression can only give a value: it calls nothing,
/// waits for nothing and cannot panic.
fn only_a_value(node: Node, source: &str) -> bool {
    let all = |node: Node| {
        node.named_children(&mut node.walk())
            .filter(|child| child.kind() != "comment")
            .all(|child| only_a_value(child, source))
    };
    match node.kind() {
        "identifier"
        | "func_literal"
        | "float_literal"
        | "imaginary_literal"
        | "int_literal"
        | "interpreted_string_literal"
        | "raw_string_literal"
        | "rune_literal"
        | "true"
        | "false"
        | "nil"
        | "iota" => true,
        "expression_list" | "literal_value" | "literal_element" | "parenthesized_expression" => {
            all(node)
        }
        // A keyed one may be a map, whose key can be one Go cannot hash.
        "composite_literal" => only_a_value(field(node, "body"), source),
        "unary_expression" => {
            matches!(
                &source[field(node, "operator").byte_range()],
                "!" | "-" | "+" | "&" | "^"
            ) && only_a_value(field(node, "operand"), source)
        }
        // Two interfaces that hold what Go cannot compare panic, so for `==`
        // one side has to be something else.
        "binary_expression" => {
            let (left, right) = (field(node, "left"), field(node, "right"));
            let constant = |side: Node| {
                side.kind() == "nil"
                    || side.kind().ends_with("_literal") && side.kind() != "composite_literal"
            };
            let compares = match &source[field(node, "operator").byte_range()] {
                "<" | "<=" | ">" | ">=" => true,
                "==" | "!=" => constant(left) || constant(right),
                _ => false,
            };
            compares && only_a_value(left, source) && only_a_value(right, source)
        }
        _ => false,
    }
}

/// Whether what follows the statement runs whenever it does: it gives names
/// their values, and nothing in it can panic, wait or leave.
fn always_goes_on(node: Node, source: &str) -> bool {
    match node.kind() {
        "const_declaration" => true,
        "var_declaration" => {
            let mut stack = vec![node];
            std::iter::from_fn(|| {
                let next = stack.pop()?;
                if next.kind() != "var_spec" {
                    stack.extend(next.named_children(&mut next.walk()));
                }
                Some(next)
            })
            .filter_map(|next| next.child_by_field_name("value"))
            .all(|value| only_a_value(value, source))
        }
        "short_var_declaration" => only_a_value(field(node, "right"), source),
        "assignment_statement" => {
            let left = field(node, "left");
            &source[field(node, "operator").byte_range()] == "="
                && left
                    .named_children(&mut left.walk())
                    .all(|name| name.kind() == "identifier")
                && only_a_value(field(node, "right"), source)
        }
        "inc_statement" | "dec_statement" => node
            .named_child(0)
            .is_some_and(|name| name.kind() == "identifier"),
        _ => false,
    }
}

/// The condition of a `for` loop, when it has one. A `range` clause and a bare
/// `for {}` have none.
/// A `for ... range` loop, as opposed to a bare `for {}`.
fn is_range_loop(node: Node) -> bool {
    node.children(&mut node.walk())
        .any(|child| child.kind() == "range_clause")
}

fn enclosing_function(node: Node<'_>) -> Node<'_> {
    std::iter::successors(Some(node), Node::parent)
        .find(|ancestor| {
            matches!(
                ancestor.kind(),
                "function_declaration" | "method_declaration" | "func_literal" | "source_file"
            )
        })
        .expect("the source file holds every node")
}

/// Whether the function holding `node` has a `goto` anywhere in it.
fn in_function_with_goto(node: Node) -> bool {
    let mut stack = vec![enclosing_function(node)];
    std::iter::from_fn(|| {
        let next = stack.pop()?;
        stack.extend(next.children(&mut next.walk()));
        Some(next)
    })
    .any(|next| next.kind() == "goto_statement")
}

/// The condition a `for` loop tests: written alone (`for x < n {`), which
/// the grammar puts straight under the loop, or as a clause's middle part
/// (`for i := 0; ok; i++ {`). None for a range loop and a bare `for {`.
fn loop_condition<'t>(node: Node<'t>) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let head = node
        .children(&mut cursor)
        .find(|child| child.is_named() && !matches!(child.kind(), "block" | "comment"))?;
    match head.kind() {
        "for_clause" => head.child_by_field_name("condition"),
        "range_clause" => None,
        _ => Some(head),
    }
}

impl<'a> Collector<'a> {
    fn id(&mut self, node: Node, kind: &str) -> String {
        stable_obligation_id("go", self.file, kind, node.start_byte(), node.end_byte())
    }

    /// A limitation's identity. The contract requires one, and requires it to
    /// be unique: a manifest whose limitations cannot be told apart cannot say
    /// which surface each one is about, so the reader refuses the run rather
    /// than present a list nobody can act on.
    fn limitation_id(&mut self, node: Node, kind: &str) -> String {
        self.id(node, kind)
    }

    fn probe(&mut self, target: GoProbeTarget, at: usize) -> u64 {
        *self.next_probe += 1;
        let id = *self.next_probe;
        self.probes.insert(
            id,
            GoProbe {
                id,
                target,
                at,
                by: Vec::new(),
            },
        );
        id
    }

    fn edit(&mut self, at: usize, rank: i32, text: String) {
        self.edits.push(GoEdit { at, rank, text });
    }

    /// Insert a statement-position call. Go allows `a(); b()` on one line, so a
    /// probe never changes which line a statement reports as its own.
    fn call_before(&mut self, at: usize, call: String) {
        self.edit(at, 100, format!("{call}; "));
    }

    /// The store a probe is: into an array of a constant size, not a call that
    /// would have to find it first. One move instruction, and no bounds check
    /// to compile.
    fn store(&self, probe: u64) -> String {
        format!("{}.{HITS_VARIABLE}[{probe}] = 2", self.alias)
    }

    /// Has `probe` say that `holder`, a block or a clause, was entered: by the
    /// store of the statement it starts with, which runs with it, or its own.
    fn enter(&mut self, holder: Node, at: usize, probe: u64) {
        match first_probed(holder) {
            Some(first) => self
                .said_at
                .entry(first.start_byte())
                .or_default()
                .push(probe),
            None => self.call_before(at, self.store(probe)),
        }
    }

    /// Records the arms of an `if` where they start. Without an `else`, the
    /// statement after one whose body always leaves says it was passed by; any
    /// other gains an `else`, on the line its body ends.
    fn enter_arms(&mut self, node: Node, arms: &[u64]) {
        let body = field(node, "consequence");
        self.enter(body, body.start_byte() + 1, arms[0]);
        let passed_by = self.store(arms[1]);
        match node.child_by_field_name("alternative") {
            None => match next_probed(node).filter(|_| always_leaves(body)) {
                Some(next) => self
                    .said_at
                    .entry(next.start_byte())
                    .or_default()
                    .push(arms[1]),
                None => self.edit(body.end_byte(), 100, format!(" else {{ {passed_by} }}")),
            },
            Some(other) if other.kind() == "block" => {
                self.enter(other, other.start_byte() + 1, arms[1]);
            }
            // `else if`: a block of the store and that `if`.
            Some(other) => {
                self.edit(other.start_byte(), 100, format!("{{ {passed_by}; "));
                self.edit(other.end_byte(), 100, " }".to_owned());
            }
        }
    }

    /// Line and column are one-based, matching every other frontend.
    fn position(&self, node: Node) -> (usize, usize) {
        let start = node.start_position();
        (start.row + 1, start.column + 1)
    }

    /// The first line of `node`, which is enough to name a statement.
    fn text(&self, node: Node) -> String {
        let raw = &self.source[node.byte_range()];
        let line = raw.lines().next().unwrap_or("");
        line.trim().to_owned()
    }

    /// All of `node`, however many lines it takes: what a decision is
    /// declared with. The runs that would show each of its conditions are
    /// read from it (`decision_shape`), operators and all.
    fn whole_text(&self, node: Node) -> String {
        self.source[node.byte_range()].trim().to_owned()
    }

    /// `arms` are the probes of an `if`'s arms, where it always gets to one.
    fn add_point(&mut self, node: Node, kind: PointKind, label: Option<String>, arms: &[u64]) {
        let (line, column) = self.position(node);
        let id = self.id(
            node,
            match kind {
                PointKind::Function => "function",
                PointKind::Statement => "statement",
            },
        );
        let target = match kind {
            PointKind::Function => GoProbeTarget::Function { id: id.clone() },
            PointKind::Statement => GoProbeTarget::Statement { id: id.clone() },
        };
        // A function is observed just inside its body, because the declaration
        // itself is not a place a statement may go.
        let at = match kind {
            PointKind::Function => match node.child_by_field_name("body") {
                Some(body) => body.start_byte() + 1,
                None => return,
            },
            PointKind::Statement => node.start_byte(),
        };
        let probe = self.probe(target, at);
        match kind {
            PointKind::Function => self.enter(field(node, "body"), at, probe),
            PointKind::Statement => {
                for said in self.said_at.remove(&at).unwrap_or_default() {
                    self.probes
                        .get_mut(&said)
                        .expect("numbered before the statement")
                        .by
                        .push(probe);
                }
                if !arms.is_empty() {
                    self.probes.get_mut(&probe).expect("just numbered").by = arms.to_vec();
                } else if let Some(next) =
                    next_probed(node).filter(|_| always_goes_on(node, self.source))
                {
                    self.said_at
                        .entry(next.start_byte())
                        .or_default()
                        .push(probe);
                } else {
                    self.call_before(at, self.store(probe));
                }
            }
        }
        self.points.push(PointMeta {
            id,
            kind,
            file: self.file.to_owned(),
            line,
            column,
            source: self.text(node),
            label,
        });
    }

    fn add_branch(&mut self, node: Node, kind: &str, labels: &[&str]) -> Vec<u64> {
        let pairs = labels
            .iter()
            .map(|label| (*label, *label))
            .collect::<Vec<_>>();
        self.add_branch_named(node, kind, &pairs)
    }

    /// `add_branch` with an id suffix of its own for each outcome's label.
    fn add_branch_named(&mut self, node: Node, kind: &str, labels: &[(&str, &str)]) -> Vec<u64> {
        let id = self.id(node, "branch");
        let source = self.text(node);
        self.declare_branch(node, id, ".", kind, source, labels)
    }

    /// The branch `condition` decides, true or false: `node`'s, or, where the
    /// condition is compound, its decision's outcome. That one is named
    /// `<decision id>:outcome` and placed at the decision, as in every other
    /// language: the report makes a branch of that name for a decision
    /// declared without one, and would count both outcomes twice.
    fn add_outcomes(&mut self, node: Node, condition: Node, kind: &str) -> Vec<u64> {
        let mut leaves = Vec::new();
        condition_nodes(condition, self.source, &mut leaves);
        if leaves.len() < 2 {
            return self.add_branch(node, kind, &["true", "false"]);
        }
        let id = format!("{}:outcome", self.id(condition, "decision"));
        let source = self.whole_text(condition);
        let labels = [("true", "true"), ("false", "false")];
        self.declare_branch(condition, id, ":", kind, source, &labels)
    }

    /// Declares the branch `id` at `node`, with an alternative and a probe
    /// for each outcome: `id`, `joint` and the outcome's suffix is its name.
    fn declare_branch(
        &mut self,
        node: Node,
        id: String,
        joint: &str,
        kind: &str,
        source: String,
        labels: &[(&str, &str)],
    ) -> Vec<u64> {
        let (line, column) = self.position(node);
        let mut probes = Vec::new();
        let alternatives = labels
            .iter()
            .map(|(suffix, label)| {
                let alternative = format!("{id}{joint}{suffix}");
                probes.push(self.probe(
                    GoProbeTarget::Alternative {
                        branch: id.clone(),
                        alternative: alternative.clone(),
                    },
                    node.start_byte(),
                ));
                BranchAlternativeMeta {
                    id: alternative,
                    label: (*label).to_owned(),
                }
            })
            .collect();
        self.branches.push(BranchMeta {
            id,
            kind: kind.to_owned(),
            file: self.file.to_owned(),
            line,
            column,
            source,
            alternatives,
        });
        probes
    }

    /// Record a boolean expression as a decision when it has more than one
    /// condition. A single condition needs no MC/DC obligation: its branch
    /// outcomes already say everything independence could.
    /// Returns what the condition then records by itself. `arms` are the
    /// probes of the branch it decides, true and false.
    fn add_decision(&mut self, node: Node, kind: &str, arms: &[u64]) -> Observed {
        let mut leaves = Vec::new();
        condition_nodes(node, self.source, &mut leaves);
        if leaves.len() < 2 {
            return Observed::Outcome;
        }
        self.add_decision_wrapping(node, &leaves, kind, false, arms)
    }

    /// `add_decision` over its two or more `leaves`, with each operand of a
    /// decision used as a value wrapped so it keeps its type: a typed operand
    /// through the generic `CV`, an untyped one (a comparison, `true`) as
    /// `C(...) == true`, which is untyped again.
    ///
    /// Where each condition is reached by one path only, the one that ends
    /// the decision says all of it, so it stores the end it is and the others
    /// store nothing. Observed one by one (`C`), each condition reads and
    /// writes what the one before it wrote, and a loop of a few instructions
    /// waited for that more than it ran.
    fn add_decision_wrapping(
        &mut self,
        node: Node,
        leaves: &[Node],
        kind: &str,
        value: bool,
        arms: &[u64],
    ) -> Observed {
        let conditions = leaves
            .iter()
            .map(|leaf| self.source[leaf.byte_range()].trim().to_owned())
            .collect::<Vec<_>>();
        let (line, column) = self.position(node);
        let id = self.id(node, "decision");
        // The runtime indexes decisions by position across the whole module,
        // so the index a wrapper carries is this decision's place in the
        // module's width table, not in this file's.
        let index_of_decision = self.decision_base as usize + self.widths.len();
        let alias = self.alias.to_owned();
        let ends = (leaves.len() <= PACKED_WIDTH)
            .then(|| decision_ends(node, self.source))
            .flatten();
        // A mixed expression can reach the same operand by several paths.
        // Keep its partial vector in the enclosing call: two goroutines, or
        // a recursive operand, can be partway through it at once. Declare it
        // before any label so a goto cannot jump over the declaration.
        let mut local = String::new();
        if ends.is_none() {
            // The parser also accepts a statement outside a function. In
            // that fragment there is no call in which to keep a vector.
            let Some(body) = enclosing_function(node).child_by_field_name("body") else {
                return Observed::Outcome;
            };
            local = format!("{alias}Vector{index_of_decision}");
            while self.source.contains(&local) {
                local.push('_');
            }
            self.edit(
                body.start_byte() + 1,
                -1,
                format!("var {local} {alias}.Vector; "),
            );
        }
        self.widths.push(leaves.len().min(64) as u8);
        // No probe per condition or outcome. The recorded vector already says
        // which conditions were evaluated and what the decision came to, so a
        // probe beside it would store the same fact twice and charge for it on
        // every evaluation.
        // A decision has a condition at least.
        leaves.iter().enumerate().for_each(|(index, leaf)| {
            // Wrapping an operand keeps short-circuiting intact: Go evaluates a
            // call argument only when the call is reached, so the right-hand
            // wrapper runs exactly when the unwrapped operand would have.
            let (name, slots) = match &ends {
                None => ("C", format!("&{local}, {index}")),
                Some(ends) => {
                    let mut slot = |outcome: usize| {
                        ends[index][outcome].map(|vector| {
                            let target = GoProbeTarget::End {
                                decision: index_of_decision as u32,
                                vector,
                                alternative: arms[usize::from(vector >> PACKED_OUTCOME_SHIFT == 0)]
                                    as u32,
                            };
                            self.probe(target, leaf.start_byte())
                        })
                    };
                    match (slot(0), slot(1)) {
                        (Some(yes), Some(no)) => ("B", format!("{yes}, {no}")),
                        (Some(yes), None) => ("T", yes.to_string()),
                        // A condition ends its decision one way at least.
                        (None, no) => ("F", no.expect("an end").to_string()),
                    }
                }
            };
            let (open, close) = if !value {
                (format!("{alias}.{name}({slots}, bool("), "))")
            } else if untyped_boolean(*leaf, self.source) {
                (format!("({alias}.{name}({slots}, "), ") == true)")
            } else {
                (format!("{alias}.{name}V({slots}, "), ")")
            };
            self.edit(leaf.start_byte(), 20, open);
            self.edit(leaf.end_byte(), 20, close.to_owned());
        });
        self.decisions.push(DecisionMeta {
            id,
            file: self.file.to_owned(),
            line,
            column,
            source: self.whole_text(node),
            conditions,
            kind: kind.to_owned(),
        });
        match ends {
            Some(_) => Observed::Ends,
            None => Observed::Vector(index_of_decision, local),
        }
    }

    /// `a < b` as `(__supercov.Cmp(<slot>, <op>, a, b) == true)`: the
    /// operands evaluated once, in order, and the comparison an untyped
    /// boolean as it was.
    fn probe_comparison(&mut self, node: Node) {
        let operator = field(node, "operator");
        let code = match &self.source[operator.byte_range()] {
            "<" => 0,
            "<=" => 1,
            ">" => 2,
            _ => 3,
        };
        let (line, column) = (
            operator.start_position().row + 1,
            operator.start_position().column + 1,
        );
        let site = format!("{}:{line}:{column}", self.file);
        let slot = self.probe(GoProbeTarget::Comparison { site }, node.start_byte());
        // Inside every wrapper at the same bytes: opened last, closed first.
        let depth = depth(node);
        self.edit(
            node.start_byte(),
            1000 + depth,
            format!("({}.Cmp({slot}, {code}, ", self.alias),
        );
        self.edit(operator.start_byte(), 30, ", ".to_owned());
        self.removed
            .push((operator.start_byte(), operator.end_byte()));
        self.edit(node.end_byte(), -depth, ") == true)".to_owned());
    }

    /// An integer operation the type checker typed: `x + y` as
    /// `__supercov.Arith[T](<slot>, <op>, x, y)`, `-x` as
    /// `__supercov.Unary[T](<slot>, <op>, x)`, `x += y` as `x +=
    /// __supercov.Assign[T](<slot>, <op>, x, y)`; each evaluates its operands
    /// once, in order (`x` of an assignment again, where reading it again
    /// does nothing), and records whether each mutant's value differed.
    fn probe_operation(&mut self, node: Node) {
        let Some(site) = crate::go_mutants::site_of(node, self.source) else {
            return;
        };
        let Some(facts) = self.facts.and_then(|facts| facts.get(&site.token.0)) else {
            return;
        };
        if !facts.integer
            || facts.constant
            || facts.type_name.is_empty()
            || facts.type_name.contains('\0')
            || !in_function_body(node)
        {
            return;
        }
        // The runtime's codes: `Arith`'s and `Assign`'s 0 to 8, `Shift`'s
        // and `AssignShift`'s 0 and 1 for the last two.
        let table = ["+", "-", "*", "/", "%", "&", "|", "^", "&^", "<<", ">>"];
        let code_of = |operator: &str| table.iter().position(|seen| *seen == operator);
        let operator = site.operator.as_str();
        let (line, column) = crate::go_mutants::position(self.source, site.token.0);
        let base = format!("{}:{line}:{column}", self.file);
        let alias = self.alias.to_owned();
        let type_name = facts.type_name.clone();
        let depth = depth(node);
        let (function, code, wrapped, operands) = match (site.kind, operator) {
            (crate::go_mutants::SiteKind::Binary, _) => {
                // A comparison or a logical operator is not an operation.
                let Some(code) = code_of(operator) else {
                    return;
                };
                ("Arith", code, node, None)
            }
            (crate::go_mutants::SiteKind::Unary, "-") => ("Unary", 0, node, None),
            (crate::go_mutants::SiteKind::Unary, "+") => ("Unary", 1, node, None),
            (crate::go_mutants::SiteKind::Assignment, _) => {
                // An assignment with an operator has one operand each side.
                let target = field(node, "left").named_child(0).expect("one operand");
                let value = field(node, "right").named_child(0).expect("one operand");
                if !crate::go_mutants::reads_alike(target, self.source) {
                    return;
                }
                let code =
                    code_of(operator.trim_end_matches('=')).expect("an assignment's operator");
                let target = self.source[target.byte_range()].to_owned();
                ("Assign", code, value, Some(target))
            }
            // `&x`, `^x`, `x++`, `break`: none is an operation's value.
            _ => return,
        };
        let (function, code) = if code >= 9 {
            (
                if function == "Arith" {
                    "Shift"
                } else {
                    "AssignShift"
                },
                code - 9,
            )
        } else {
            (function, code)
        };
        let slot = self.probe(GoProbeTarget::Operation { site: base }, node.start_byte());
        let target = operands.map_or(String::new(), |target| format!("{target}, "));
        self.edit(
            wrapped.start_byte(),
            1000 + depth,
            format!("{alias}.{function}[{type_name}]({slot}, {code}, {target}"),
        );
        if site.kind != crate::go_mutants::SiteKind::Assignment {
            // The operator becomes the comma between the operands, or, of a
            // unary operation, nothing.
            self.removed.push(site.token);
            if site.kind == crate::go_mutants::SiteKind::Binary {
                self.edit(site.token.0, 30, ", ".to_owned());
            }
        }
        self.edit(wrapped.end_byte(), -depth, ")".to_owned());
    }

    fn walk(&mut self, node: Node) {
        let alias = self.alias.to_owned();
        let mut arms = Vec::new();
        if self.comparisons && crate::go_mutants::comparison_probe(node, self.source) {
            self.probe_comparison(node);
        }
        if self.comparisons && self.facts.is_some() {
            self.probe_operation(node);
        }
        match node.kind() {
            "function_declaration" | "method_declaration" | "func_literal" => {
                let label = node
                    .child_by_field_name("name")
                    .map(|name| self.source[name.byte_range()].to_owned());
                self.add_point(node, PointKind::Function, label, &[]);
            }
            // Their own statement point is added below. A condition is still
            // one, so `&&` in it is no value.
            "if_statement"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "select_statement"
                if !self.branches_measured =>
            {
                if let Some(condition) = node.child_by_field_name("condition") {
                    let bare = unparenthesized(condition);
                    self.conditions.insert((bare.start_byte(), bare.end_byte()));
                }
            }
            "if_statement" => {
                let condition = field(node, "condition");
                let bare = unparenthesized(condition);
                self.conditions.insert((bare.start_byte(), bare.end_byte()));
                // An `if` without an else still has two outcomes: the body
                // ran, or control passed it by. The arm that was *not* taken
                // never sets its bit, which is what makes an untested guard
                // visible.
                let probes = self.add_outcomes(node, condition, "if");
                let decision = self.add_decision(condition, "if", &probes);
                if decision == Observed::Outcome {
                    self.enter_arms(node, &probes);
                    let goes_on = node
                        .child_by_field_name("initializer")
                        .is_none_or(|first| always_goes_on(first, self.source));
                    if goes_on && only_a_value(condition, self.source) {
                        arms = probes;
                    }
                } else {
                    let (open, close) = branch_wrapper(&alias, &probes, decision);
                    self.edit(condition.start_byte(), 5, open);
                    self.edit(condition.end_byte(), 5, close.to_owned());
                }
            }
            "for_statement" => {
                // A `for` with a condition branches on it. A `range` loop and a
                // bare `for {}` have no expression to observe, so Supercov
                // records the limitation rather than an obligation it cannot
                // measure.
                match loop_condition(node) {
                    Some(condition) => {
                        let bare = unparenthesized(condition);
                        self.conditions.insert((bare.start_byte(), bare.end_byte()));
                        if self.branches_measured {
                            let probes = self.add_outcomes(node, condition, "loop");
                            let decision = self.add_decision(condition, "loop", &probes);
                            if decision == Observed::Outcome {
                                let body = field(node, "body");
                                self.enter(body, body.start_byte() + 1, probes[0]);
                            }
                            let (open, close) = branch_wrapper(&alias, &probes, decision);
                            self.edit(condition.start_byte(), 5, open);
                            self.edit(condition.end_byte(), 5, close.to_owned());
                        }
                    }
                    None if is_range_loop(node) && !in_function_with_goto(node) => {
                        // A range loop's outcomes are whether it ran at all,
                        // as every other language records them: a flag the
                        // body sets, read after the loop. Declared before a
                        // label, so `continue L` still names the loop; not in
                        // a function with a `goto`, which may not jump over a
                        // declaration.
                        if self.branches_measured {
                            let probes = self.add_branch_named(
                                node,
                                "for",
                                &[("zero", "zero iterations"), ("entered", "entered")],
                            );
                            let flag = format!("_scvRan{}", node.start_byte());
                            let statement = node
                                .parent()
                                .filter(|parent| parent.kind() == "labeled_statement")
                                .unwrap_or(node);
                            self.edit(statement.start_byte(), 90, format!("var {flag} bool; "));
                            let body = field(node, "body");
                            let start = body.start_byte() + 1;
                            self.edit(start, 100, format!(" {flag} = true;"));
                            self.enter(body, start, probes[1]);
                            let none = self.store(probes[0]);
                            self.edit(node.end_byte(), 100, format!("; if !{flag} {{ {none} }}"));
                        }
                    }
                    None => {
                        let (line, column) = self.position(node);
                        let limitation = self.limitation_id(node, "loop-without-condition");
                        self.limitations.push(serde_json::json!({
                            "id": limitation,
                            "kind": "loop-without-condition",
                            "file": self.file,
                            "source": self.text(node),
                            "line": line,
                            "column": column,
                            "reason": "a range or unconditional loop has no condition to observe, so no branch obligation is recorded for it",
                        }));
                    }
                }
            }
            "expression_switch_statement" | "type_switch_statement" | "select_statement" => {
                let kind = match node.kind() {
                    "expression_switch_statement" => "switch",
                    "type_switch_statement" => "type-switch",
                    _ => "select",
                };
                let mut cases = Vec::new();
                let mut has_default = false;
                let mut cursor = node.walk();
                // Its keyword at least.
                node.children(&mut cursor)
                    .for_each(|child| match child.kind() {
                        "expression_case" | "type_case" | "communication_case" => {
                            cases.push((self.text(child), Some(child)))
                        }
                        "default_case" => {
                            has_default = true;
                            cases.push(("default".to_owned(), Some(child)));
                        }
                        _ => {}
                    });
                // A switch with no default can match nothing, which is an
                // outcome a reader has to see, and synthesising the clause is
                // the only way to observe it: an added `default` holding
                // nothing but a probe is the path the program already took.
                //
                // A select is not a switch. Without a default it *blocks*
                // until one of its cases is ready; with one it returns
                // immediately. So there is no "no case matched" outcome to
                // record -- a select always selects -- and adding the clause
                // to observe one would stop it blocking. That is not an
                // instrument changing what is known about a program, it is an
                // instrument changing what the program does: a loop that waited
                // for values spins instead, and the code returns an empty
                // buffer it reports as full.
                if !has_default && node.kind() != "select_statement" {
                    cases.push(("no case matched".to_owned(), None));
                }
                let labels = cases
                    .iter()
                    .map(|(label, _)| label.as_str())
                    .collect::<Vec<_>>();
                let probes = self.add_branch(node, kind, &labels);
                // A case the one before it falls through into runs without its
                // own expression being matched: `case n > 10: ...; fallthrough`
                // runs `case n > 5`'s body for 20, and crediting that case as
                // selected claimed a test of `n > 5` none made. The case before
                // sets a flag as it falls through; the next one records only
                // when the flag is clear, and clears it.
                let fallthroughs = cases
                    .iter()
                    .map(|(_, clause)| clause.and_then(|clause| ending_fallthrough(clause)))
                    .collect::<Vec<_>>();
                let flag = format!("_scvFell{}", node.start_byte());
                if fallthroughs.iter().any(Option::is_some) {
                    // Before a label too, so `break L` still names the switch.
                    let statement = node
                        .parent()
                        .filter(|parent| parent.kind() == "labeled_statement")
                        .unwrap_or(node);
                    self.edit(statement.start_byte(), 90, format!("var {flag} bool; "));
                    fallthroughs.iter().flatten().for_each(|fallthrough| {
                        self.call_before(fallthrough.start_byte(), format!("{flag} = true"));
                    });
                }
                for (index, (probe, (_, clause))) in probes.iter().zip(cases.iter()).enumerate() {
                    let matched = self.store(*probe);
                    match clause {
                        Some(clause) => {
                            let at = clause
                                .children(&mut clause.walk())
                                .find(|child| child.kind() == "statement_list")
                                .map(|body| body.start_byte())
                                .unwrap_or_else(|| clause.end_byte());
                            if index > 0 && fallthroughs[index - 1].is_some() {
                                self.edit(
                                    at,
                                    100,
                                    format!(
                                        "if {flag} {{ {flag} = false }} else {{ {matched} }}; "
                                    ),
                                );
                            } else {
                                self.enter(*clause, at, *probe);
                            }
                        }
                        None => {
                            // Before the switch's closing brace, and on its
                            // line: three lines of its own moved every line
                            // below the switch, so a failure further down
                            // the file was reported three lines late. The
                            // `;` ends whatever the last clause holds when
                            // the switch is written on one line; a switch
                            // with no clause has nothing to end.
                            let at = node.end_byte().saturating_sub(1);
                            let after_a_clause = cases.iter().any(|(_, clause)| clause.is_some());
                            self.edit(
                                at,
                                100,
                                format!(
                                    "{}default: {matched} ",
                                    if after_a_clause { "; " } else { "" }
                                ),
                            );
                        }
                    }
                }
            }
            "binary_expression"
                if (self.branches_measured || !self.generics)
                    && is_logical(node, self.source)
                    && !logical_parent(node, self.source)
                    && !self
                        .conditions
                        .contains(&(node.start_byte(), node.end_byte()))
                    && in_function_body(node) =>
            {
                // `&&` and `||` used as a value are decisions as much as a
                // condition is: MC/DC asks it of every boolean expression of
                // two or more conditions.
                if self.generics {
                    let probes = self.add_outcomes(node, node, "value");
                    let mut leaves = Vec::new();
                    condition_nodes(node, self.source, &mut leaves);
                    let typed = leaves
                        .iter()
                        .any(|leaf| !untyped_boolean(*leaf, self.source));
                    // A logical has an operand on each side: two leaves at
                    // least.
                    // Where its conditions record its ends, the expression
                    // keeps the type they give it.
                    if let Observed::Vector(index, local) =
                        self.add_decision_wrapping(node, &leaves, "value", true, &probes)
                    {
                        let (open, close) = if typed {
                            (
                                format!(
                                    "{alias}.BDV({}, {}, {index}, &{local}, ",
                                    probes[0], probes[1]
                                ),
                                ")",
                            )
                        } else {
                            (
                                format!(
                                    "({alias}.BD({}, {}, {index}, &{local}, ",
                                    probes[0], probes[1]
                                ),
                                ") == true)",
                            )
                        };
                        self.edit(node.start_byte(), 5, open);
                        self.edit(node.end_byte(), 5, close.to_owned());
                    }
                } else {
                    let (line, column) = self.position(node);
                    let id = self.limitation_id(node, "value-decision-before-generics");
                    self.unmeasured_values
                        .push((id, line, column, self.text(node)));
                }
            }
            kind if is_statement(kind) && in_statement_position(node) => {
                self.add_point(node, PointKind::Statement, None, &[]);
            }
            _ => {}
        }
        // `if`, `for` and `switch` are statements too, and their own point is
        // what says the construct was reached at all.
        // Finding a node's parent searches from the root, so its kind is asked
        // first.
        if matches!(
            node.kind(),
            "if_statement"
                | "for_statement"
                | "expression_switch_statement"
                | "type_switch_statement"
                | "select_statement"
        ) && in_statement_position(node)
        {
            self.add_point(node, PointKind::Statement, None, &arms);
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_named() {
                self.walk(child);
            }
        }
    }
}

/// Flatten a boolean expression into its independent conditions.
///
/// `&&` and `||` are the only short-circuiting operators Go has, so they are
/// the only ones that split a decision. `!` negates a condition rather than
/// introducing one, and a parenthesised group is transparent.
fn condition_nodes<'t>(node: Node<'t>, source: &str, out: &mut Vec<Node<'t>>) {
    match node.kind() {
        "binary_expression" => {
            let operator = node
                .child_by_field_name("operator")
                .map(|op| &source[op.byte_range()])
                .unwrap_or("");
            if operator == "&&" || operator == "||" {
                condition_nodes(field(node, "left"), source, out);
                condition_nodes(field(node, "right"), source, out);
                return;
            }
            out.push(node);
        }
        "parenthesized_expression" => {
            // A tree with no error holds an expression in parentheses.
            let mut cursor = node.walk();
            let inner = node
                .children(&mut cursor)
                .find(|child| child.is_named())
                .expect("parentheses hold an expression");
            condition_nodes(inner, source, out);
        }
        _ => out.push(node),
    }
}

fn is_logical(node: Node, source: &str) -> bool {
    node.kind() == "binary_expression"
        && node
            .child_by_field_name("operator")
            .is_some_and(|op| matches!(&source[op.byte_range()], "&&" | "||"))
}

/// Whether the expression is an operand of an enclosing `&&` or `||`,
/// through parentheses, so part of that decision rather than one of its own.
fn logical_parent(node: Node, source: &str) -> bool {
    let mut parent = node.parent();
    while let Some(candidate) =
        parent.filter(|candidate| candidate.kind() == "parenthesized_expression")
    {
        parent = candidate.parent();
    }
    parent.is_some_and(|parent| is_logical(parent, source))
}

/// A field the Go grammar requires of `node`. A tree with any error or
/// missing node is refused before anything reads it (see `parse_exactly`), so
/// in one that was accepted the field is there: an `if` has its condition, a
/// `for` its body, a binary expression both sides.
fn field<'t>(node: Node<'t>, name: &str) -> Node<'t> {
    node.child_by_field_name(name)
        .expect("the Go grammar gives an accepted tree's node every field it requires")
}

fn unparenthesized(node: Node) -> Node {
    if node.kind() == "parenthesized_expression" {
        // The one expression the parentheses hold, in an accepted tree.
        let inner = node
            .named_child(0)
            .expect("the Go grammar puts an expression in parentheses");
        return unparenthesized(inner);
    }
    node
}

/// Inside a function's body: a probe call is allowed there, and the runtime
/// is armed. A constant cannot hold a call at all.
fn in_function_body(node: Node) -> bool {
    let mut current = node.parent();
    while let Some(ancestor) = current {
        match ancestor.kind() {
            "const_declaration" => return false,
            "block" => return true,
            _ => current = ancestor.parent(),
        }
    }
    false
}

/// Whether Go types the expression as an untyped boolean: a comparison,
/// `true` or `false`, or `!`, `&&`, `||` and parentheses over only those.
fn untyped_boolean(node: Node, source: &str) -> bool {
    match node.kind() {
        "true" | "false" => true,
        "parenthesized_expression" => node
            .children(&mut node.walk())
            .find(|child| child.is_named())
            .is_some_and(|inner| untyped_boolean(inner, source)),
        "unary_expression" => {
            node.child_by_field_name("operator")
                .is_some_and(|op| &source[op.byte_range()] == "!")
                && node
                    .child_by_field_name("operand")
                    .is_some_and(|operand| untyped_boolean(operand, source))
        }
        "binary_expression" => match node
            .child_by_field_name("operator")
            .map(|op| &source[op.byte_range()])
        {
            Some("==" | "!=" | "<" | "<=" | ">" | ">=") => true,
            Some("&&" | "||") => {
                node.child_by_field_name("left")
                    .is_some_and(|left| untyped_boolean(left, source))
                    && node
                        .child_by_field_name("right")
                        .is_some_and(|right| untyped_boolean(right, source))
            }
            _ => false,
        },
        _ => false,
    }
}

/// One source edit. Every probe is an insertion at a byte offset; wrapping an
/// expression is two of them, at its start and its end.
///
/// `rank` orders edits landing on the same offset. Applying right to left, the
/// edit inserted last ends up leftmost, so an outer wrapper carries a lower
/// rank than the inner one it encloses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoEdit {
    pub at: usize,
    pub rank: i32,
    pub text: String,
}

/// Apply edits to source, right to left so earlier offsets stay valid.
///
/// What is inserted is followed by a comment that tells Go where the text
/// after it was written, `/*line :4:9*/`. Go reports a compile error, and
/// `go vet` a finding, by line and column, and a probe earlier on the line
/// moved the column: `./crypto.go:4:38: undefined` for `4:15`. With no file
/// named, the comment keeps the name the file already has.
pub fn rewrite(source: &str, edits: &[GoEdit]) -> String {
    rewrite_removing(source, edits, &[])
}

/// `rewrite`, with each of `removed`'s byte ranges taken out first: no edit
/// lands inside one, and an edit at its start goes where it was.
pub fn rewrite_removing(source: &str, edits: &[GoEdit], removed: &[(usize, usize)]) -> String {
    let lines = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
        .collect::<Vec<_>>();
    place(source, edits, removed, |at| {
        let line = lines.partition_point(|start| *start <= at);
        let column = at - lines[line - 1] + 1;
        format!("/*line :{line}:{column}*/")
    })
}

/// `source` with `edits` placed and `removed` taken out, and at each offset
/// that has edits, after them, what `mark` says of it.
pub(crate) fn place(
    source: &str,
    edits: &[GoEdit],
    removed: &[(usize, usize)],
    mark: impl Fn(usize) -> String,
) -> String {
    let mut ordered = edits.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| b.at.cmp(&a.at).then(b.rank.cmp(&a.rank)));
    let mut removals = removed.to_vec();
    removals.sort_unstable();
    // The pieces of the new text from its end to its start, so what is
    // inserted moves nothing: the source from `rest` on is among them.
    let mut pieces = Vec::with_capacity(ordered.len() * 3 + 1);
    let mut rest = source.len();
    let mut placed = None;
    // Every edit is placed at an offset of a node parsed from `source`.
    for edit in ordered {
        // Removals at or after this offset, before anything lands on it.
        while let Some(&(start, end)) = removals.last()
            && start >= edit.at
        {
            pieces.push(Cow::Borrowed(&source[end..rest]));
            rest = start;
            removals.pop();
        }
        if placed != Some(edit.at) {
            placed = Some(edit.at);
            pieces.push(Cow::Borrowed(&source[edit.at..rest]));
            rest = edit.at;
            pieces.push(Cow::Owned(mark(edit.at)));
        }
        pieces.push(Cow::Borrowed(edit.text.as_str()));
    }
    // Each removal has an edit at its start (the operation's own probe),
    // so none is left.
    pieces.push(Cow::Borrowed(&source[..rest]));
    pieces.into_iter().rev().collect()
}

/// The import rewritten source needs, placed straight after the package
/// clause and on its line: a line of its own moved every line below it, and
/// with it every line Go reports, `crypto.go:24` in a panic for line 23. Go
/// rejects an unused import, so this is only added to a file that gained at
/// least one probe.
pub fn import_edit(source: &str, alias: &str, path: &str) -> Option<GoEdit> {
    // The source was read to instrument it, so it parses.
    import_edit_in(
        &parse(source).expect("an instrumented file parses"),
        alias,
        path,
    )
}

/// [`import_edit`] for a file already parsed: the tree it was instrumented
/// from, so it is not parsed a second time.
pub fn import_edit_in(tree: &tree_sitter::Tree, alias: &str, path: &str) -> Option<GoEdit> {
    let mut cursor = tree.root_node().walk();
    let package = tree
        .root_node()
        .children(&mut cursor)
        .find(|child| child.kind() == "package_clause")?;
    Some(GoEdit {
        at: package.end_byte(),
        rank: 0,
        text: format!("; import {alias} \"{path}\""),
    })
}

pub fn build_go_obligations(
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
) -> Result<GoFileObligations, GoInstrumenterError> {
    build_go_obligations_with_alias(file, source, next_probe, next_decision, RUNTIME_ALIAS)
}

/// The name rewritten source calls the runtime by. Deliberately unlikely to
/// collide with an identifier a project already uses.
pub const RUNTIME_ALIAS: &str = "__supercov";

/// The runtime's array every probe stores into, so a probe is a store at a
/// constant index rather than a call.
pub const HITS_VARIABLE: &str = "Hits";

/// The module path the rewritten source imports the runtime from.
pub const RUNTIME_IMPORT: &str = "github.com/supercorp-ai/supercov/runtime/go/supercov";

pub fn build_go_obligations_with_alias(
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
    alias: &str,
) -> Result<GoFileObligations, GoInstrumenterError> {
    build_go_obligations_for(file, source, next_probe, next_decision, alias, true)
}

/// `generics` says whether the file's language version (its module's `go`
/// directive, or an older `//go:build go1.N`) has them; a decision used as
/// a value needs them to keep its type, and is a declared limitation
/// without.
pub fn build_go_obligations_for(
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
    alias: &str,
    generics: bool,
) -> Result<GoFileObligations, GoInstrumenterError> {
    build_go_obligations_probing(
        file,
        source,
        next_probe,
        next_decision,
        alias,
        generics,
        false,
    )
}

/// `build_go_obligations_for`, and with `comparisons` weak mutation's value
/// probe on every comparison `go_mutants::comparison_probe` takes.
pub fn build_go_obligations_probing(
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
    alias: &str,
    generics: bool,
    comparisons: bool,
) -> Result<GoFileObligations, GoInstrumenterError> {
    build_go_obligations_valued(
        file,
        source,
        next_probe,
        next_decision,
        alias,
        generics,
        comparisons,
        None,
    )
}

/// `build_go_obligations_probing`, and with `facts` (the type checker's, by
/// token offset) a value probe on every integer operation a mutant changes.
#[allow(clippy::too_many_arguments)]
pub fn build_go_obligations_valued(
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
    alias: &str,
    generics: bool,
    comparisons: bool,
    facts: Option<&std::collections::HashMap<usize, SiteFacts>>,
) -> Result<GoFileObligations, GoInstrumenterError> {
    Ok(build_go_obligations_in(
        &parse(source)?,
        file,
        source,
        next_probe,
        next_decision,
        alias,
        generics,
        comparisons,
        facts,
    ))
}

/// [`build_go_obligations_valued`] for a file already parsed: a project's
/// files are parsed at once, and numbered one after another.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_go_obligations_in(
    tree: &tree_sitter::Tree,
    file: &str,
    source: &str,
    next_probe: &mut u64,
    next_decision: &mut u32,
    alias: &str,
    generics: bool,
    comparisons: bool,
    facts: Option<&std::collections::HashMap<usize, SiteFacts>>,
) -> GoFileObligations {
    let decision_base = *next_decision;
    let mut collector = Collector {
        file,
        source,
        alias,
        next_probe,
        decision_base,
        edits: Vec::new(),
        points: Vec::new(),
        branches: Vec::new(),
        decisions: Vec::new(),
        probes: BTreeMap::new(),
        said_at: std::collections::HashMap::new(),
        limitations: Vec::new(),
        widths: Vec::new(),
        generics,
        conditions: std::collections::HashSet::new(),
        unmeasured_values: Vec::new(),
        comparisons,
        branches_measured: comparisons || crate::metric_selection::selected().branches,
        removed: Vec::new(),
        facts,
    };
    let mut cursor = tree.root_node().walk();
    for child in tree.root_node().children(&mut cursor) {
        if child.is_named() {
            collector.walk(child);
        }
    }
    // One limitation for the file, at the first such value, naming how many.
    if let Some((id, line, column, source_text)) = collector.unmeasured_values.first().cloned() {
        let count = collector.unmeasured_values.len();
        collector.limitations.push(serde_json::json!({
            "id": id,
            "kind": "value-decision-before-generics",
            "file": file,
            "source": source_text,
            "line": line,
            "column": column,
            "reason": format!("{count} `&&`/`||` used as a value in this file: keeping its type through a probe needs generics, and the module's go directive is older than 1.18"),
        }));
    }
    *next_decision += collector.widths.len() as u32;
    say_the_stores(&mut collector.probes);
    let mut edits = collector.edits;
    // Only for a file that has a probe: Go rejects an unused import.
    let calls_runtime = edits
        .iter()
        .any(|edit| edit.text.contains(&format!("{alias}.")));
    if calls_runtime && let Some(import) = import_edit_in(tree, alias, RUNTIME_IMPORT) {
        edits.push(import);
    }
    GoFileObligations {
        manifest: CoverageManifest {
            metrics: None,
            decisions: collector.decisions,
            points: collector.points,
            branches: collector.branches,
            limitations: collector.limitations,
            unmeasured: Vec::new(),
            scope: None,
            assertion_sites: Vec::new(),
            probe_tables: Default::default(),
        },
        probes: collector.probes,
        edits,
        decision_widths: collector.widths,
        removed: collector.removed,
    }
}

/// Names the probes that store wherever one is said by another that is said
/// itself.
fn say_the_stores(probes: &mut BTreeMap<u64, GoProbe>) {
    // One is said by a probe numbered after it, except an `if` by its arms,
    // numbered just before it and said by what is in them, so after it.
    let mut stores = BTreeMap::<u64, Vec<u64>>::new();
    let by = probes
        .iter()
        .filter(|(_, probe)| !probe.by.is_empty())
        .map(|(id, probe)| (*id, probe.by.clone()))
        .collect::<BTreeMap<_, _>>();
    for (id, said) in by.iter().rev() {
        let mut found = said
            .iter()
            .flat_map(|other| match by.get(other).filter(|_| other < id) {
                Some(inside) => inside.clone(),
                None => vec![*other],
            })
            .flat_map(|other| stores.get(&other).cloned().unwrap_or_else(|| vec![other]))
            .collect::<Vec<_>>();
        found.sort_unstable();
        found.dedup();
        stores.insert(*id, found);
    }
    for (id, by) in stores {
        probes.get_mut(&id).expect("read from it").by = by;
    }
}

// ---------------------------------------------------------------------------
// Strong mode: mutant schemata (docs/design/strong-mutation.md, Go).
//
// Every mutant a strong pass runs is written into its file behind a switch,
// and the file is otherwise left as written: no coverage probe, no
// weak-mutation probe. One mutant is active per test-binary process
// (`SUPERCOV_ACTIVE_MUTANT`), so one build serves the whole pass.
//
// Go type-checks every switch, so a switch has to be a program Go accepts
// whichever way it goes, and the program with the switch off has to be the
// program as written, evaluated exactly as written. The forms:
//
// - `==`, `!=`: `((x == y) != s.On(i))`, an untyped boolean as the original
//   is, its operands evaluated once.
// - `&&`, `||`: `((bool(x) != s.Is(i)) && (bool(y) != s.Is(i))) != s.On(i)`,
//   which is `x && y` with the switch off and `x || y` with it on,
//   short-circuiting as each does.
// - `<`, `<=`, `>`, `>=`, `+`, `-`, `*`, `/`, `%`, unary `-` and `+`: a
//   generic call of the runtime's (`Lss`, `Add`, `Neg`, ...) taking the
//   operands once, instantiated with the expression's own type where the
//   file can write it; a comparison's call is compared with `true`, which
//   makes it the untyped boolean it was.
// - a constant expression (`time.Second * 2`, `1 << 10`): `Pick` among the
//   expression as written and each mutant of it written whole, so the
//   compiler evaluates every one as a constant -- a switch inside it would
//   have made the original a run-time computation, which overflows where
//   the constant does not. Where Go requires a constant (a `const`
//   declaration, an array length) nothing can switch, and the mutant is
//   `unplaceable`.
// - `x += y`, `x++`, `break`: the statement written once per mutant in an
//   `if s.On(i) { ... } else { <original> }`; where a statement cannot
//   stand (a `for` clause's post statement, an `if`'s initializer), the
//   same inside `func() { ... }()`.
//
// A mutant that does not compile alone (`go_mutants`' check) gets no switch:
// it is reported `unviable`. A switch Go still refuses (a type the file
// cannot write, inference that picks another type) is found by building:
// the error's position is in a site's range, and that site's mutants are
// left out and run in builds of their own.
// ---------------------------------------------------------------------------

/// One mutant a strong pass switches: its place in its file's list, the
/// token's bytes and what the token becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrongMutant {
    pub index: usize,
    pub token: (usize, usize),
    pub replacement: String,
    pub mutator: String,
}

/// What the type checker says of the expression a token is the operator
/// of (`go_mutants`' check), by the token's offset.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SiteFacts {
    pub constant: bool,
    pub constant_context: bool,
    pub float: bool,
    pub string: bool,
    /// The expression's type as the file writes it; empty for an untyped
    /// one, and holding a NUL where a package in it is not imported.
    #[serde(rename = "type")]
    pub type_name: String,
    /// The operands' type is an integer one.
    pub integer: bool,
    /// For a constant: the bytes of the largest constant expression around
    /// it, which a switch must hold whole.
    pub root: Option<(usize, usize)>,
    /// That expression's type, written as `type_name` is.
    pub root_type: String,
    /// Whether that expression is a boolean.
    pub root_bool: bool,
}

/// A file rewritten with its switches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrongFile {
    pub text: String,
    /// The mutants that got a switch.
    pub switched: Vec<usize>,
    /// The mutants that could not, and why.
    pub unplaceable: Vec<(usize, String)>,
    /// Each switch's bytes in `text`, and its mutants: where a compile error
    /// there is laid at.
    pub sites: Vec<(usize, usize, Vec<usize>)>,
}

/// The name a file's switch record is read under: one per file, since a
/// package shares its top-level names.
pub fn strong_slot_name(file: &str) -> String {
    format!(
        "__supercovStrong{}",
        &crate::stable_ids::digest(&[file])[..12]
    )
}

struct Schemata<'a> {
    source: &'a str,
    alias: &'a str,
    slot: String,
    /// Each switched site's token offset, and its mutants as
    /// `(index, replacement)`.
    by_token: std::collections::HashMap<usize, Vec<(usize, String)>>,
    facts: &'a std::collections::HashMap<usize, SiteFacts>,
    sites: std::collections::HashMap<usize, crate::go_mutants::GoSite>,
    /// Each site's token offset, by its node's bytes.
    by_node: std::collections::HashMap<(usize, usize), Vec<usize>>,
    /// The largest constant expressions holding a switched mutant, by their
    /// bytes, with the facts of one site in each.
    roots: std::collections::HashMap<(usize, usize), SiteFacts>,
    out: String,
    switched: Vec<usize>,
    unplaceable: Vec<(usize, String)>,
    placed: Vec<(usize, usize, Vec<usize>)>,
}

impl Schemata<'_> {
    fn facts(&self, token: usize) -> SiteFacts {
        self.facts.get(&token).cloned().unwrap_or_default()
    }

    /// The site whose node is exactly `node`, with mutants to switch.
    fn site_at(&self, node: Node) -> Option<crate::go_mutants::GoSite> {
        let site = self
            .by_node
            .get(&(node.start_byte(), node.end_byte()))?
            .iter()
            .map(|token| &self.sites[token])
            .find(|site| node.kind() == site_kind_name(site.kind, node.kind()))?;
        self.by_token
            .contains_key(&site.token.0)
            .then(|| site.clone())
    }

    /// The site at `token` gets no switch: its mutants are unplaceable.
    fn refuse(&mut self, token: usize, reason: &str) {
        let mutants = self.by_token.remove(&token).expect("a site with mutants");
        self.unplaceable.extend(
            mutants
                .into_iter()
                .map(|(index, _)| (index, reason.to_owned())),
        );
    }

    /// The node as written, its sites switched.
    fn emit(&mut self, node: Node) {
        if let Some(facts) = self.roots.remove(&(node.start_byte(), node.end_byte())) {
            let start = self.out.len();
            let indices = self.emit_constant(node, &facts);
            self.switched.extend(indices.iter().copied());
            self.placed.push((start, self.out.len(), indices));
            return;
        }
        // A constant's site is switched only as its root is, whole.
        if let Some(site) = self.site_at(node)
            && !self.facts(site.token.0).constant
            && self.emit_site(node, &site)
        {
            return;
        }
        self.emit_children(node, None);
    }

    /// The node's children, each emitted, with the source between them; the
    /// token at `swap` written as its replacement.
    fn emit_children(&mut self, node: Node, swap: Option<((usize, usize), &str)>) {
        let mut at = node.start_byte();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.out.push_str(&self.source[at..child.start_byte()]);
            match swap {
                Some((token, replacement)) if (child.start_byte(), child.end_byte()) == token => {
                    self.out.push_str(replacement);
                }
                _ => self.emit(child),
            }
            at = child.end_byte();
        }
        self.out.push_str(&self.source[at..node.end_byte()]);
    }

    /// The site's switch, or `false` where it has none and is emitted as
    /// written.
    fn emit_site(&mut self, node: Node, site: &crate::go_mutants::GoSite) -> bool {
        let facts = self.facts(site.token.0);
        let start = self.out.len();
        let mutants = self.by_token[&site.token.0].clone();
        let emitted = match site.kind {
            crate::go_mutants::SiteKind::Binary => self.emit_binary(node, site, &mutants, &facts),
            crate::go_mutants::SiteKind::Unary => self.emit_unary(node, site, &mutants, &facts),
            _ => self.emit_statement(node, site, &mutants),
        };
        if !emitted {
            self.out.truncate(start);
            return false;
        }
        let indices = mutants.iter().map(|(index, _)| *index).collect::<Vec<_>>();
        self.switched.extend(indices.iter().copied());
        self.placed.push((start, self.out.len(), indices));
        true
    }

    /// `index` of mutant with `replacement` at this site, or -2: the
    /// runtime's mark for no switch.
    fn index_of(mutants: &[(usize, String)], replacement: &str, nth: usize) -> String {
        mutants
            .iter()
            .filter(|(_, candidate)| candidate == replacement)
            .nth(nth)
            .map_or("-2".to_owned(), |(index, _)| index.to_string())
    }

    fn operands<'t>(node: Node<'t>) -> (Node<'t>, Node<'t>) {
        (field(node, "left"), field(node, "right"))
    }

    /// `[T]` where the file can write the expression's type.
    fn instantiation(facts: &SiteFacts) -> String {
        if facts.type_name.is_empty() || facts.type_name.contains('\0') {
            String::new()
        } else {
            format!("[{}]", facts.type_name)
        }
    }

    fn emit_binary(
        &mut self,
        node: Node,
        site: &crate::go_mutants::GoSite,
        mutants: &[(usize, String)],
        facts: &SiteFacts,
    ) -> bool {
        let (left, right) = Self::operands(node);
        let slot = self.slot.clone();
        let alias = self.alias.to_owned();
        let operator = site.operator.as_str();
        let call = |name: &str, indices: String| {
            format!(
                "{alias}.{name}{}({slot}, {indices}, ",
                Self::instantiation(facts)
            )
        };
        let (open, close) = match operator {
            "==" | "!=" => {
                let index = Self::index_of(mutants, if operator == "==" { "!=" } else { "==" }, 0);
                self.out.push_str("((");
                self.emit_children(node, None);
                self.out.push_str(&format!(") != {slot}.On({index}))"));
                return true;
            }
            "&&" | "||" => {
                let index = Self::index_of(mutants, if operator == "&&" { "||" } else { "&&" }, 0);
                self.out.push_str("(((bool(");
                self.emit(left);
                self.out
                    .push_str(&format!(") != {slot}.Is({index})) {operator} (bool("));
                self.emit(right);
                self.out
                    .push_str(&format!(") != {slot}.Is({index}))) != {slot}.On({index}))"));
                return true;
            }
            "<" | "<=" | ">" | ">=" => {
                let (name, boundary, negation) = match operator {
                    "<" => ("Lss", "<=", ">="),
                    "<=" => ("Leq", "<", ">"),
                    ">" => ("Gtr", ">=", "<="),
                    _ => ("Geq", ">", "<"),
                };
                let indices = format!(
                    "{}, {}",
                    Self::index_of(mutants, boundary, 0),
                    Self::index_of(mutants, negation, 0)
                );
                // A comparison's own type is a boolean whichever it is:
                // the call is instantiated with its operands' type.
                (
                    format!("({alias}.{name}({slot}, {indices}, "),
                    ") == true)".to_owned(),
                )
            }
            "+" | "-" | "*" | "/" | "%" => {
                let (name, indices) = match operator {
                    "+" => ("Add", Self::index_of(mutants, "-", 0)),
                    "-" => (
                        "Sub",
                        format!(
                            "{}, {}",
                            Self::index_of(mutants, "+", 0),
                            Self::index_of(mutants, "+", 1)
                        ),
                    ),
                    "*" => ("Mul", Self::index_of(mutants, "/", 0)),
                    "/" => ("Quo", Self::index_of(mutants, "*", 0)),
                    _ => ("Rem", Self::index_of(mutants, "*", 0)),
                };
                (call(name, indices), ")".to_owned())
            }
            // `&`, `|`, `^`, `&^`, `<<`, `>>`.
            _ => {
                let (name, replacement) = match operator {
                    "&" => ("And", "|"),
                    "|" => ("Or", "&"),
                    "^" => ("Xor", "&"),
                    "&^" => ("AndNot", "&"),
                    "<<" => ("Shl", ">>"),
                    _ => ("Shr", "<<"),
                };
                (
                    call(name, Self::index_of(mutants, replacement, 0)),
                    ")".to_owned(),
                )
            }
        };
        self.out.push_str(&open);
        self.emit(left);
        self.out.push_str(", ");
        self.emit(right);
        self.out.push_str(&close);
        true
    }

    fn emit_unary(
        &mut self,
        node: Node,
        site: &crate::go_mutants::GoSite,
        mutants: &[(usize, String)],
        facts: &SiteFacts,
    ) -> bool {
        let operand = field(node, "operand");
        let slot = self.slot.clone();
        let (name, indices) = match site.operator.as_str() {
            "-" => (
                "Neg",
                format!(
                    "{}, {}",
                    Self::index_of(mutants, "+", 0),
                    Self::index_of(mutants, "+", 1)
                ),
            ),
            "+" => ("Pos", Self::index_of(mutants, "-", 0)),
            // `^x` to `&x` makes a pointer of a number: no switch holds
            // both. (`&x` to `|x` never compiles.)
            _ => {
                self.refuse(site.token.0, "type-changing");
                return false;
            }
        };
        self.out.push_str(&format!(
            "{}.{name}{}({slot}, {indices}, ",
            self.alias,
            Self::instantiation(facts)
        ));
        self.emit(operand);
        self.out.push(')');
        true
    }

    /// The largest constant expression around switched mutants: `Pick`
    /// among it as written and each of them written whole. Its mutants.
    fn emit_constant(&mut self, node: Node, facts: &SiteFacts) -> Vec<usize> {
        let range = node.start_byte()..node.end_byte();
        let mut inside = self
            .by_token
            .iter()
            .filter(|(at, _)| range.contains(*at))
            .flat_map(|(at, mutants)| {
                mutants
                    .iter()
                    .map(move |(index, replacement)| (*index, *at, replacement.clone()))
            })
            .collect::<Vec<_>>();
        inside.sort_unstable();
        let original = &self.source[range.clone()];
        let values = std::iter::once(original.to_owned())
            .chain(inside.iter().map(|(_, at, replacement)| {
                let token = self.sites[at].token;
                format!(
                    "{}{replacement}{}",
                    &self.source[range.start..token.0],
                    &self.source[token.1..range.end]
                )
            }))
            .collect::<Vec<_>>();
        let indices = inside
            .iter()
            .map(|(index, _, _)| index.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let values = values
            .iter()
            .map(|value| format!("({value})"))
            .collect::<Vec<_>>()
            .join(", ");
        let typed = SiteFacts {
            type_name: facts.root_type.clone(),
            ..SiteFacts::default()
        };
        let call = format!(
            "{}.Pick{}({}, []int32{{{indices}}}, {values})",
            self.alias,
            if facts.root_bool {
                String::new()
            } else {
                Self::instantiation(&typed)
            },
            self.slot
        );
        if facts.root_bool {
            // Compared with `true`, it is the untyped boolean it was.
            self.out.push_str(&format!("({call} == true)"));
        } else {
            self.out.push_str(&call);
        }
        inside.into_iter().map(|(index, _, _)| index).collect()
    }

    /// `x += y`, `x++`, `break`: the statement once per mutant, behind `if`.
    fn emit_statement(
        &mut self,
        node: Node,
        site: &crate::go_mutants::GoSite,
        mutants: &[(usize, String)],
    ) -> bool {
        // A statement is in a statement list (a label's included), or is a
        // `for` clause's, an `if`'s or a `switch`'s own: an `if` cannot
        // stand there, and a closure can. (`break` and `continue` are only
        // ever in a list.)
        let listed = node
            .parent()
            .is_some_and(|parent| matches!(parent.kind(), "statement_list" | "labeled_statement"));
        if !listed {
            self.out.push_str("func() { ");
        }
        mutants.iter().for_each(|(index, replacement)| {
            self.out
                .push_str(&format!("if {}.On({index}) {{ ", self.slot));
            self.emit_children(node, Some((site.token, replacement)));
            self.out.push_str(" } else ");
        });
        self.out.push_str("{ ");
        self.emit_children(node, None);
        self.out.push_str(" }");
        if !listed {
            self.out.push_str(" }()");
        }
        true
    }
}

/// The tree-sitter kind a site of `kind` has, `actual` where several do.
fn site_kind_name(kind: crate::go_mutants::SiteKind, actual: &str) -> &'static str {
    match kind {
        crate::go_mutants::SiteKind::Binary => "binary_expression",
        crate::go_mutants::SiteKind::Unary => "unary_expression",
        crate::go_mutants::SiteKind::Assignment => "assignment_statement",
        crate::go_mutants::SiteKind::IncDec if actual == "dec_statement" => "dec_statement",
        crate::go_mutants::SiteKind::IncDec => "inc_statement",
        crate::go_mutants::SiteKind::Branch if actual == "continue_statement" => {
            "continue_statement"
        }
        crate::go_mutants::SiteKind::Branch => "break_statement",
    }
}

/// `source` (the file mutants.json keys `key`) with a switch for each of
/// `mutants` that can have one. `refused` are token offsets whose sites a
/// build refused: they are left as written, their mutants unplaceable.
/// `language` is the minor version of Go the file is compiled as: below
/// 1.21 (the switches lean on that version's inference of untyped
/// arguments) the file's `//go:build` line gains `go1.21`, which compiles
/// that one file as Go 1.21 -- and no later, so a loop variable keeps the
/// meaning it had before 1.22.
pub fn strong_rewrite(
    key: &str,
    source: &str,
    mutants: &[StrongMutant],
    facts: &std::collections::HashMap<usize, SiteFacts>,
    refused: &std::collections::HashSet<usize>,
    language: u32,
) -> Result<StrongFile, GoInstrumenterError> {
    let tree = parse(source)?;
    let sites = crate::go_mutants::sites(&tree, source)
        .into_iter()
        .map(|site| (site.token.0, site))
        .collect::<std::collections::HashMap<_, _>>();
    let mut by_token = std::collections::HashMap::<usize, Vec<(usize, String)>>::new();
    let mut unplaceable = Vec::new();
    mutants.iter().for_each(|mutant| {
        let found = sites
            .get(&mutant.token.0)
            .is_some_and(|site| site.token == mutant.token);
        match (found, refused.contains(&mutant.token.0)) {
            (false, _) => unplaceable.push((mutant.index, "node-not-found".to_owned())),
            (true, true) => unplaceable.push((mutant.index, "refused-by-compiler".to_owned())),
            (true, false) => by_token
                .entry(mutant.token.0)
                .or_default()
                .push((mutant.index, mutant.replacement.clone())),
        }
    });
    // Constants: switched as the largest constant expression around them,
    // where Go lets a switch stand at all.
    let mut roots = std::collections::HashMap::new();
    by_token
        .iter_mut()
        .filter_map(|(token, mutants)| {
            Some((facts.get(token).filter(|facts| facts.constant)?, mutants))
        })
        .for_each(
            |(site_facts, mutants)| match (site_facts.constant_context, site_facts.root) {
                (false, Some(root)) => {
                    roots.entry(root).or_insert_with(|| site_facts.clone());
                }
                (context, _) => {
                    let reason = if context {
                        "constant-context"
                    } else {
                        "constant-without-root"
                    };
                    unplaceable.extend(
                        mutants
                            .drain(..)
                            .map(|(index, _)| (index, reason.to_owned())),
                    );
                }
            },
        );
    by_token.retain(|_, mutants| !mutants.is_empty());
    let requested = by_token
        .values()
        .flatten()
        .map(|(index, _)| *index)
        .collect::<Vec<_>>();
    let mut by_node = std::collections::HashMap::<(usize, usize), Vec<usize>>::new();
    sites.values().for_each(|site| {
        by_node.entry(site.node).or_default().push(site.token.0);
    });
    let mut schemata = Schemata {
        source,
        alias: RUNTIME_ALIAS,
        roots,
        by_node,
        slot: strong_slot_name(key),
        by_token,
        facts,
        sites,
        out: String::with_capacity(source.len() * 2),
        switched: Vec::new(),
        unplaceable,
        placed: Vec::new(),
    };
    schemata.emit(tree.root_node());
    let Schemata {
        out,
        mut switched,
        mut unplaceable,
        placed,
        slot,
        ..
    } = schemata;
    switched.sort_unstable();
    switched.dedup();
    // A mutant whose site was never reached by the walk (a root no node has
    // the bytes of) or turned down without a reason has no switch either.
    let missing = requested
        .into_iter()
        .filter(|index| switched.binary_search(index).is_err())
        .filter(|index| !unplaceable.iter().any(|(seen, _)| seen == index))
        .map(|index| (index, "no-switch".to_owned()))
        .collect::<Vec<_>>();
    unplaceable.extend(missing);
    unplaceable.sort();
    if switched.is_empty() {
        return Ok(StrongFile {
            text: source.to_owned(),
            switched,
            unplaceable,
            sites: Vec::new(),
        });
    }
    // The record, and the runtime's import on the package clause's line: a
    // line of its own would move every line below it.
    let mut text = out;
    let import = import_edit(&text, RUNTIME_ALIAS, RUNTIME_IMPORT)
        .expect("a parsed file has a package clause");
    let shift = import.text.len();
    text.insert_str(import.at, &import.text);
    // The language version the switches need, for this file alone.
    let lead = if language < 21 {
        upgrade_to_go_1_21(&mut text)
    } else {
        0
    };
    let key_literal = serde_json::to_string(key).expect("a string serializes");
    text.push_str(&format!(
        "\nvar {slot} = {RUNTIME_ALIAS}.StrongSlot({key_literal})\n"
    ));
    let sites = placed
        .into_iter()
        .map(|(start, end, indices)| {
            // Every switch is after the package clause, where the import
            // goes, and after the build line.
            let moved = |at: usize| (at + shift).saturating_add_signed(lead);
            (moved(start), moved(end), indices)
        })
        .collect();
    Ok(StrongFile {
        text,
        switched,
        unplaceable,
        sites,
    })
}

/// Compiles one file as Go 1.21 whatever its module's `go` line says: its
/// `//go:build` line gains `&& go1.21`, or the file gains one. Go 1.21 is
/// the language the generic switches and probes lean on (its inference of
/// untyped arguments), and no later, so a loop variable keeps the meaning
/// it had before 1.22. Returns how many bytes the text grew by before its
/// package clause.
pub fn upgrade_to_go_1_21(text: &mut String) -> isize {
    let header = text.split("\npackage ").next().unwrap_or_default().len();
    // An old `// +build` line must say what `//go:build` says, or `go vet`
    // (which `go test` runs) refuses the file; Go reads only the new line.
    // Each becomes `//`, of the same lines.
    let mut grown = 0;
    while let Some(at) = text[..(header as isize + grown) as usize].find("// +build") {
        let end = text[at..].find('\n').map_or(text.len(), |end| at + end);
        grown -= (end - at - 2) as isize;
        text.replace_range(at..end, "//");
    }
    let header = (header as isize + grown) as usize;
    grown
        + match text[..header].find("//go:build ") {
            Some(at) => {
                let end = text[at..].find('\n').map_or(text.len(), |end| at + end);
                let expression = text[at + "//go:build ".len()..end].trim().to_owned();
                let line = format!("//go:build ({expression}) && go1.21");
                let longer = line.len() as isize - (end - at) as isize;
                text.replace_range(at..end, &line);
                longer
            }
            None => {
                let line = "//go:build go1.21\n\n";
                text.insert_str(0, line);
                line.len() as isize
            }
        }
}

/// The switched site a compile error at byte `at` of a strong file is in:
/// the innermost whose bytes hold it.
pub fn strong_site_at(file: &StrongFile, at: usize) -> Option<&[usize]> {
    file.sites
        .iter()
        .filter(|(start, end, _)| (*start..*end).contains(&at))
        .min_by_key(|(start, end, _)| end - start)
        .map(|(_, _, indices)| indices.as_slice())
}

#[cfg(test)]
mod strong_tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    /// Every listed mutant of `source`, to switch.
    fn every(source: &str) -> Vec<StrongMutant> {
        crate::go_mutants::listed_tokens(source)
            .unwrap()
            .into_iter()
            .enumerate()
            .map(|(index, (token, mutator, replacement))| StrongMutant {
                index,
                token,
                replacement: replacement.to_owned(),
                mutator: mutator.to_owned(),
            })
            .collect()
    }

    fn rewritten(source: &str, facts: &HashMap<usize, SiteFacts>, language: u32) -> StrongFile {
        let file = strong_rewrite(
            "a/b.go",
            source,
            &every(source),
            facts,
            &HashSet::new(),
            language,
        )
        .unwrap();
        parse(&file.text).unwrap_or_else(|error| panic!("{error}\n{}", file.text));
        file
    }

    #[test]
    fn each_operator_gets_the_switch_its_kind_needs() {
        let source = "package p\n\nfunc f(a, b int, ok bool) (int, bool) {\n\tif a < b && ok {\n\t\ta += b\n\t}\n\tfor i := 0; i < b; i++ {\n\t\tif i == a {\n\t\t\tbreak\n\t\t}\n\t}\n\treturn -a * b, a != b\n}\n";
        let file = rewritten(source, &HashMap::new(), 22);
        let slot = strong_slot_name("a/b.go");
        let text = &file.text;
        for expected in [
            format!(
                "(((bool((__supercov.Lss({slot}, 1, 2, a, b) == true)) != {slot}.Is(0)) && (bool(ok) != {slot}.Is(0))) != {slot}.On(0))"
            ),
            format!(
                "if {slot}.On(3) {{ a -= b }} else if {slot}.On(4) {{ a = b }} else {{ a += b }}"
            ),
            format!("func() {{ if {slot}.On(7) {{ i-- }} else {{ i++ }} }}()"),
            format!("((i == a) != {slot}.On(8))"),
            format!("if {slot}.On(9) {{ continue }} else {{ break }}"),
            format!("__supercov.Mul({slot}, 10, __supercov.Neg({slot}, 11, 12, a), b)"),
            format!("var {slot} = __supercov.StrongSlot(\"a/b.go\")"),
            "; import __supercov \"github.com/supercorp-ai/supercov/runtime/go/supercov\""
                .to_owned(),
        ] {
            assert!(text.contains(&expected), "{expected}\nin\n{text}");
        }
        assert_eq!(file.switched.len(), every(source).len());
        assert!(file.unplaceable.is_empty(), "{:?}", file.unplaceable);
        // A compile error inside a switch is laid at its innermost one.
        let at = text.find("__supercov.Neg").unwrap();
        assert_eq!(strong_site_at(&file, at), Some(&[11, 12][..]));
        assert_eq!(strong_site_at(&file, 0), None);
    }

    #[test]
    fn a_constant_is_switched_whole_and_a_required_one_not_at_all() {
        let source = "package p\n\nimport \"time\"\n\nconst n = 1 + 2\n\nfunc f() time.Duration { return time.Second * (2 + 1) }\n";
        let tokens = crate::go_mutants::listed_tokens(source).unwrap();
        let root_start = source.find("time.Second *").unwrap();
        let root = (root_start, source.find("1) }").unwrap() + 2);
        let mut facts = HashMap::new();
        facts.insert(
            tokens[0].0.0,
            SiteFacts {
                constant: true,
                constant_context: true,
                ..SiteFacts::default()
            },
        );
        for (token, _, _) in &tokens[1..] {
            facts.insert(
                token.0,
                SiteFacts {
                    constant: true,
                    root: Some(root),
                    root_type: "time.Duration".into(),
                    ..SiteFacts::default()
                },
            );
        }
        let file = rewritten(source, &facts, 22);
        assert_eq!(file.unplaceable, [(0, "constant-context".to_owned())]);
        let slot = strong_slot_name("a/b.go");
        assert!(
            file.text.contains(&format!("__supercov.Pick[time.Duration]({slot}, []int32{{1, 2}}, (time.Second * (2 + 1)), (time.Second / (2 + 1)), (time.Second * (2 - 1)))")),
            "{}",
            file.text
        );
    }

    #[test]
    fn a_file_of_an_older_go_is_compiled_as_go_1_21() {
        let source = "//go:build linux\n// +build linux\n\npackage p\n\nfunc f(a int) int { return a + 1 }\n";
        let file = rewritten(source, &HashMap::new(), 16);
        assert!(
            file.text.starts_with("//go:build (linux) && go1.21\n//\n"),
            "{}",
            file.text
        );
        let file = rewritten(
            "package p\n\nfunc f(a int) int { return a + 1 }\n",
            &HashMap::new(),
            16,
        );
        assert!(
            file.text.starts_with("//go:build go1.21\n\npackage p"),
            "{}",
            file.text
        );
        // Its switch's bytes moved with what came before them.
        let (start, end, _) = &file.sites[0];
        assert!(
            file.text[*start..*end].starts_with("__supercov.Add("),
            "{}",
            &file.text[*start..*end]
        );
    }

    #[test]
    fn a_comparison_gets_a_value_probe_inside_its_branch_wrapper() {
        let source = "package p\n\nconst k = 1\n\nfunc f(a, b int) bool {\n\tif a<b {\n\t\treturn true\n\t}\n\treturn a >= b && 1 < 2 && a<<1 > b\n}\n";
        let obligations =
            build_go_obligations_probing("p.go", source, &mut 0, &mut 0, "rt", true, true).unwrap();
        let sites = obligations
            .probes
            .values()
            .filter_map(|probe| match &probe.target {
                GoProbeTarget::Comparison { site } => Some(site.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        // Literals on both sides, and a shift whose operand takes its type
        // from the comparison, are left alone.
        assert_eq!(sites, ["p.go:6:6", "p.go:9:11"]);
        let text = rewrite_removing(source, &obligations.edits, &obligations.removed);
        let plain = text
            .split("/*line ")
            .map(|part| part.split_once("*/").map_or(part, |(_, rest)| rest))
            .collect::<String>();
        // Where the condition is, and inside a wrapper, the operator a comma
        // between the operands.
        assert!(
            plain.contains("if (rt.Cmp(5, 0, a, b) == true) {"),
            "{plain}"
        );
        assert!(
            plain.contains("rt.F(10, (rt.Cmp(14, 3, a ,  b) == true))"),
            "{plain}"
        );
        parse(&plain).unwrap();
        // Without probes, nothing is removed.
        let plain = build_go_obligations_probing("p.go", source, &mut 0, &mut 0, "rt", true, false)
            .unwrap();
        assert!(plain.removed.is_empty());
    }

    #[test]
    fn an_integer_operation_gets_a_value_probe_where_its_type_is_known() {
        let source = "package p\n\nfunc f(a, b int, s []int) int {\n\ta += b\n\ts[f(1, 2, s)] -= 1\n\tb = b % 3\n\ta *= 2\n\treturn -a*b + (a << b)\n}\n";
        let integer = |type_name: &str| SiteFacts {
            integer: true,
            type_name: type_name.to_owned(),
            ..SiteFacts::default()
        };
        let mut facts = HashMap::new();
        for (token, _, _) in crate::go_mutants::listed_tokens(source).unwrap() {
            facts.insert(token.0, integer("int"));
        }
        // A constant, and an operand whose type the file cannot write, get
        // none.
        let plus = source.find(" + ").unwrap() + 1;
        facts.insert(
            plus,
            SiteFacts {
                constant: true,
                ..integer("int")
            },
        );
        let shift = source.find("<<").unwrap();
        facts.insert(shift, integer("x.T\0"));
        // A site the type checker said nothing of gets none, nor one whose
        // type it could not name (an untyped one).
        facts.remove(&source.find(" % ").map(|at| at + 1).unwrap());
        facts.insert(source.find("*= 2").unwrap(), integer(""));
        let obligations = build_go_obligations_valued(
            "p.go",
            source,
            &mut 0,
            &mut 0,
            "rt",
            true,
            true,
            Some(&facts),
        )
        .unwrap();
        let text = rewrite_removing(source, &obligations.edits, &obligations.removed);
        let plain = text
            .split("/*line ")
            .map(|part| part.split_once("*/").map_or(part, |(_, rest)| rest))
            .collect::<String>();
        let sites = obligations
            .probes
            .values()
            .filter_map(|probe| match &probe.target {
                GoProbeTarget::Operation { site } => Some(site.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(sites, ["p.go:4:4", "p.go:8:11", "p.go:8:9"], "{plain}");
        assert!(plain.contains("a += rt.Assign[int]("), "{plain}");
        assert!(plain.contains("b = b % 3"), "{plain}");
        assert!(plain.contains("a *= 2"), "{plain}");
        assert!(plain.contains(", 0, a, b)"), "{plain}");
        // `s[f(...)]` is read again by the probe only where reading it does
        // nothing: not here.
        assert!(plain.contains("s[f(1, 2, s)] -= 1"), "{plain}");
        assert!(plain.contains("rt.Arith[int]("), "{plain}");
        assert!(plain.contains("rt.Unary[int]("), "{plain}");
        parse(&plain).unwrap();
    }

    #[test]
    fn an_older_file_s_build_lines_say_go_1_21_and_nothing_else() {
        let mut text = "// +build linux\n//go:build linux\n\npackage p\n".to_owned();
        let grown = upgrade_to_go_1_21(&mut text);
        assert_eq!(text, "//\n//go:build (linux) && go1.21\n\npackage p\n");
        assert_eq!(grown, text.len() as isize - 44);
    }

    #[test]
    fn every_operator_and_statement_has_its_switch() {
        let source = "package p\n\nfunc f(a, b uint, ok bool) (uint, bool) {\n\tx := a/b + a%b - a*b\n\ty := a&b | a^b | a&^b | a<<b | a>>b\n\tz := a <= b || a > b && !(a >= b) || ok != (a == b)\n\tfor i := 0; i < 3; i-- {\n\t\tif i > 1 {\n\t\t\tcontinue\n\t\t}\n\t}\n\tfor x -= 1; x > 9; x *= 2 {\n\t}\n\tif y <<= 1; y > 0 {\n\t}\n\tswitch z = !z; z {\n\t}\nlabel:\n\tx >>= 1\n\t_ = +x\n\t_ = ^x\n\tgoto label\n}\n";
        let mut facts = HashMap::new();
        let tokens = crate::go_mutants::listed_tokens(source).unwrap();
        let caret = source.find("^x").unwrap();
        facts.insert(caret, SiteFacts::default());
        // A type the file cannot write instantiates nothing.
        facts.insert(
            source.find("a%b").unwrap() + 1,
            SiteFacts {
                type_name: "x.T\0".to_owned(),
                ..SiteFacts::default()
            },
        );
        let file = strong_rewrite(
            "a/b.go",
            source,
            &every(source),
            &facts,
            &HashSet::new(),
            22,
        )
        .unwrap();
        parse(&file.text).unwrap_or_else(|error| panic!("{error}\n{}", file.text));
        let slot = strong_slot_name("a/b.go");
        for expected in [
            "__supercov.Quo(",
            "__supercov.Rem(",
            "__supercov.Mul(",
            "__supercov.Add(",
            "__supercov.Sub(",
            "__supercov.And(",
            "__supercov.Or(",
            "__supercov.Xor(",
            "__supercov.AndNot(",
            "__supercov.Shl(",
            "__supercov.Shr(",
            "__supercov.Leq(",
            "__supercov.Gtr(",
            "__supercov.Geq(",
            "__supercov.Pos(",
        ] {
            assert!(file.text.contains(expected), "{expected}\n{}", file.text);
        }
        assert!(
            file.text.contains(&format!(") != {slot}.Is(")),
            "{}",
            file.text
        );
        assert!(file.text.contains("func() { if "), "{}", file.text);
        assert!(file.text.contains("{ i++ } else { i-- }"), "{}", file.text);
        assert!(
            file.text.contains("{ break } else { continue }"),
            "{}",
            file.text
        );
        // `^x` to `&x` is a pointer: no switch holds both.
        let caret_index = tokens
            .iter()
            .position(|(token, _, _)| token.0 == caret)
            .unwrap();
        assert_eq!(
            file.unplaceable,
            [(caret_index, "type-changing".to_owned())]
        );
    }

    #[test]
    fn a_constant_comparison_s_switch_is_an_untyped_boolean_and_one_without_a_root_has_none() {
        let source = "package p\n\nfunc f() (bool, int, int) { return 1 < 2, 3 + 4, 5 * 6 }\n";
        let tokens = crate::go_mutants::listed_tokens(source).unwrap();
        let at = |text: &str| source.find(text).unwrap();
        let mut facts = HashMap::new();
        for (token, _, _) in &tokens {
            let (root, root_bool, root_type) = if token.0 < at("3 +") {
                (Some((at("1 < 2"), at("1 < 2") + 5)), true, "")
            } else if token.0 < at("5 *") {
                (None, false, "")
            } else {
                // A root no node has the bytes of.
                (Some((at("5 *") + 1, at("5 *") + 4)), false, "int")
            };
            facts.insert(
                token.0,
                SiteFacts {
                    constant: true,
                    root,
                    root_bool,
                    root_type: root_type.to_owned(),
                    ..SiteFacts::default()
                },
            );
        }
        let file = strong_rewrite(
            "a/b.go",
            source,
            &every(source),
            &facts,
            &HashSet::new(),
            22,
        )
        .unwrap();
        let slot = strong_slot_name("a/b.go");
        assert!(
            file.text.contains(&format!(
                "(__supercov.Pick({slot}, []int32{{0, 1}}, (1 < 2), (1 <= 2), (1 >= 2)) == true)"
            )),
            "{}",
            file.text
        );
        let reasons = file
            .unplaceable
            .iter()
            .map(|(_, reason)| reason.as_str())
            .collect::<Vec<_>>();
        assert_eq!(reasons, ["constant-without-root", "no-switch"]);
    }

    #[test]
    fn a_file_with_nothing_to_switch_is_left_as_written() {
        let source = "package p\n\nfunc f() {}\n";
        let file =
            strong_rewrite("a/b.go", source, &[], &HashMap::new(), &HashSet::new(), 22).unwrap();
        assert_eq!(file.text, source);
        assert!(
            strong_rewrite(
                "a/b.go",
                "package p\n\nfunc (",
                &[],
                &HashMap::new(),
                &HashSet::new(),
                22
            )
            .is_err()
        );
    }

    #[test]
    fn every_comparison_and_operation_probe() {
        let source = "package p\n\nvar g = 1 + 2\n\nfunc f(a, b int, c float64, s []int) int {\n\t_ = a <= b || a > b || a < b\n\t_ = c >= 1\n\ta <<= 1\n\ta++\n\t_ = &a\n\t_ = +a\n\t_ = a >> 1\n\t_ = c * 2\n\treturn a\n}\n";
        let mut facts = HashMap::new();
        for (token, _, _) in crate::go_mutants::listed_tokens(source).unwrap() {
            facts.insert(
                token.0,
                SiteFacts {
                    integer: true,
                    type_name: "int".into(),
                    ..SiteFacts::default()
                },
            );
        }
        // A float's operation, and one the checker said nothing of.
        facts.insert(
            source.find("c * 2").unwrap() + 2,
            SiteFacts {
                type_name: "float64".into(),
                ..SiteFacts::default()
            },
        );
        facts.remove(&source.find("a >> 1").unwrap());
        let obligations = build_go_obligations_valued(
            "p.go",
            source,
            &mut 0,
            &mut 0,
            "rt",
            true,
            true,
            Some(&facts),
        )
        .unwrap();
        let text = rewrite_removing(source, &obligations.edits, &obligations.removed);
        let plain = text
            .split("/*line ")
            .map(|part| part.split_once("*/").map_or(part, |(_, rest)| rest))
            .collect::<String>();
        for expected in [
            "rt.Cmp(9, 1, a ,  b)",
            "rt.Cmp(10, 2, a ,  b)",
            "rt.Cmp(11, 0, a ,  b)",
            "rt.Cmp(13, 3, c ,  1)",
            "rt.AssignShift[int](",
            "rt.Unary[int](",
            ", 1, a)",
        ] {
            assert!(plain.contains(expected), "{expected}\n{plain}");
        }
        assert!(plain.contains("a++"), "{plain}");
        assert!(plain.contains("var g = 1 + 2"), "{plain}");
        assert!(plain.contains("c * 2"), "{plain}");
        parse(&plain).unwrap();
    }

    #[test]
    fn what_has_no_place_is_said_so() {
        let source = "package p\n\nfunc f(a int) int {\n\tswitch a += 1; a {\n\t}\n\treturn a\n}\n";
        let mut mutants = every(source);
        // A token the list never had.
        mutants.push(StrongMutant {
            index: 9,
            token: (0, 7),
            replacement: "x".into(),
            mutator: "ArithmeticOperator".into(),
        });
        let refused = HashSet::from([mutants[0].token.0]);
        let file =
            strong_rewrite("a/b.go", source, &mutants, &HashMap::new(), &refused, 22).unwrap();
        assert_eq!(
            file.unplaceable,
            [
                (0, "refused-by-compiler".to_owned()),
                (1, "refused-by-compiler".to_owned()),
                (9, "node-not-found".to_owned())
            ]
        );
        assert_eq!(file.text, source);
        assert!(file.switched.is_empty());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Each branch of two outcomes a manifest declares: its kind, place and
    /// text, and whether it is a decision's outcome. That one is named
    /// `<decision id>:outcome` and stands where the decision does, as in
    /// every other language, and every decision has one: for a decision
    /// without, the report makes it, and counts its outcomes again.
    pub(crate) fn branches_and_whose(manifest: &CoverageManifest) -> Vec<(String, bool)> {
        let decisions = manifest
            .decisions
            .iter()
            .map(|decision| (format!("{}:outcome", decision.id), decision))
            .collect::<BTreeMap<_, _>>();
        let mut outcomes = 0;
        let branches = manifest
            .branches
            .iter()
            .map(|branch| {
                let decision = decisions.get(&branch.id);
                if let Some(decision) = decision {
                    assert_eq!(
                        (&branch.kind, branch.line, branch.column, &branch.source),
                        (
                            &decision.kind,
                            decision.line,
                            decision.column,
                            &decision.source
                        )
                    );
                    outcomes += 1;
                }
                let joint = if decision.is_some() { ':' } else { '.' };
                assert_eq!(
                    branch
                        .alternatives
                        .iter()
                        .map(|outcome| (outcome.id.clone(), outcome.label.as_str()))
                        .collect::<Vec<_>>(),
                    ["true", "false"].map(|label| (format!("{}{joint}{label}", branch.id), label))
                );
                (
                    format!(
                        "{} {}:{} {}",
                        branch.kind, branch.line, branch.column, branch.source
                    ),
                    decision.is_some(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(outcomes, decisions.len(), "{:?}", manifest.branches);
        branches
    }

    /// A compound condition's branch is its decision's outcome, with the
    /// condition's whole text however many lines it takes; a single condition
    /// is no decision, and its branch is the statement's.
    #[test]
    fn a_compound_condition_s_branch_is_its_decision_s_outcome() {
        let go = obligations(
            "package p\n\nfunc f(a, b bool, n int) bool {\n\tif a &&\n\t\t(b || n > 1) {\n\t\tn++\n\t}\n\tfor n > 0 && b {\n\t\tn--\n\t}\n\tif a {\n\t\tn++\n\t}\n\tfor n < 9 {\n\t\tn++\n\t}\n\treturn a ||\n\t\tb\n}\n",
        );
        assert_eq!(
            branches_and_whose(&go.manifest),
            [
                ("if 4:5 a &&\n\t\t(b || n > 1)", true),
                ("loop 8:6 n > 0 && b", true),
                ("if 11:2 if a {", false),
                ("loop 14:2 for n < 9 {", false),
                ("value 17:9 a ||\n\t\tb", true),
            ]
            .map(|(branch, outcome)| (branch.to_owned(), outcome))
        );
        // A statement is still named by its first line.
        assert!(
            go.manifest
                .points
                .iter()
                .any(|point| point.line == 17 && point.source == "return a ||"),
            "{:?}",
            go.manifest.points
        );
    }

    /// Go types a comparison, `true`, `false`, and `!`, `&&`, `||` or
    /// parentheses over only those as an untyped boolean; anything with a
    /// name, a call or another operator in it is typed.
    #[test]
    fn untyped_booleans_are_read_as_go_types_them() {
        fn value(node: Node) -> Option<Node> {
            if node.kind() == "expression_list"
                && node.parent().is_some_and(|p| p.kind() == "var_spec")
            {
                return node.named_child(0);
            }
            let mut cursor = node.walk();
            node.children(&mut cursor).find_map(value)
        }
        for (expression, untyped) in [
            ("true", true),
            ("(false)", true),
            ("!true", true),
            ("!x", false),
            ("-y", false),
            ("a == b", true),
            ("true && (a < b)", true),
            ("true && x", false),
            ("x || true", false),
            ("a + b", false),
            ("x", false),
            ("f()", false),
        ] {
            let source = format!("package p\n\nvar v = {expression}\n");
            let tree = parse(&source).unwrap();
            let node = value(tree.root_node()).unwrap_or_else(|| panic!("{expression}"));
            assert_eq!(untyped_boolean(node, &source), untyped, "{expression}");
        }
    }

    /// Every field the coverage index stores for a limitation.
    ///
    /// A limitation missing one of these is written into a run that then
    /// cannot be opened at all -- `invalid coverage index: coverage
    /// limitation`, with no coverage report and nothing naming the file that
    /// caused it. These were writing `detail` where the index reads `reason`,
    /// and none of them wrote `source`, so any run that measured a for-each
    /// loop was unreadable.
    fn assert_indexable(limitations: &[serde_json::Value]) -> Vec<String> {
        assert!(!limitations.is_empty(), "nothing to check");
        for limitation in limitations {
            for field in ["id", "kind", "file", "source", "reason"] {
                assert!(
                    limitation.get(field).and_then(|v| v.as_str()).is_some(),
                    "a limitation needs a string {field}: {limitation}"
                );
            }
            for field in ["line", "column"] {
                assert!(
                    limitation.get(field).and_then(|v| v.as_u64()).is_some(),
                    "a limitation needs a number {field}: {limitation}"
                );
            }
        }
        let mut kinds = limitations
            .iter()
            .filter_map(|limitation| limitation["kind"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    /// A byte offset says a file is broken without saying where to look.
    #[test]
    fn a_file_that_does_not_parse_says_where() {
        let broken = "package main\n\nfunc f() int {\n\treturn 1 )\n}\n";
        let message = parse(broken).expect_err("does not parse").to_string();
        assert!(message.contains("line 4"), "{message}");
        assert!(message.contains("return 1"), "{message}");
        assert!(
            !message.contains("byte"),
            "an offset is not somewhere a reader can look: {message}"
        );
    }

    #[test]
    fn every_limitation_carries_what_the_index_stores() {
        const EVERY: &str = r#"package main

func walk(items []int) int {
	sum := 0
	for _, item := range items {
		sum += item
	}
	for {
		break
	}
	return sum
}
"#;
        let mut next = 0;
        let mut decisions = 0;
        let obligations =
            build_go_obligations("walk.go", EVERY, &mut next, &mut decisions).expect("go");
        assert_eq!(
            assert_indexable(&obligations.manifest.limitations),
            ["loop-without-condition"]
        );
    }

    const SAMPLE: &str = r#"package main

import "fmt"

func classify(a int, b bool) string {
	if a > 10 && b {
		return "big"
	}
	for i := 0; i < a; i++ {
		fmt.Println(i)
	}
	switch {
	case a == 0:
		return "zero"
	default:
		return "small"
	}
}
"#;

    fn obligations(source: &str) -> GoFileObligations {
        let mut next = 0;
        let mut decisions = 0;
        build_go_obligations("main.go", source, &mut next, &mut decisions).expect("obligations")
    }

    /// Rewriting must never produce source Go cannot compile. Re-parsing the
    /// output catches that without a toolchain, on every machine, every run.
    fn rewritten(source: &str) -> String {
        let mut next = 0;
        let mut decisions = 0;
        let go =
            build_go_obligations("x.go", source, &mut next, &mut decisions).expect("obligations");
        let out = rewrite(source, &go.edits);
        parse(&out)
            .unwrap_or_else(|error| panic!("rewritten source does not parse: {error}\n{out}"));
        out
    }

    #[test]
    fn what_follows_an_insertion_is_where_it_was_written() {
        // Go reports a compile error by line and column, and a probe earlier
        // on the line moved the column: `./crypto.go:4:38` for `4:15`.
        const SOURCE: &str =
            "package main\n\nfunc seal(key string) string {\n\treturn key + missing\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_go_obligations("seal.go", SOURCE, &mut next, &mut decisions)
            .expect("obligations");
        let rewritten = rewrite(SOURCE, &obligations.edits);
        // The statement on line 4 begins at column 2, after the tab.
        assert!(
            rewritten.contains("/*line :4:2*/return key + missing"),
            "{rewritten}"
        );
        assert_eq!(
            rewritten.lines().count(),
            SOURCE.lines().count(),
            "{rewritten}"
        );
    }

    #[test]
    fn a_switch_given_a_default_keeps_its_lines() {
        // The `default` Supercov adds to a switch that has none took three
        // lines, so every line below the switch was three further down:
        // go-version's constraint.go grew from 307 lines to 310.
        const SOURCE: &str = "package main\n\nfunc kind(key string) int {\n\tswitch {\n\tcase len(key) == 0:\n\t\treturn 0\n\tcase len(key) < 4:\n\t\treturn 1\n\t}\n\tswitch len(key) { case 4: return 2 }\n\tswitch key {\n\t}\n\treturn 3\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations = build_go_obligations("kind.go", SOURCE, &mut next, &mut decisions)
            .expect("obligations");
        let rewritten = rewrite(SOURCE, &obligations.edits);
        assert_eq!(
            rewritten.lines().count(),
            SOURCE.lines().count(),
            "{rewritten}"
        );
        assert_eq!(rewritten.matches("default: ").count(), 3, "{rewritten}");
        // One that follows a clause ends it; one in an empty switch has
        // nothing to end, and `;` alone is not a clause.
        assert_eq!(rewritten.matches("; default: ").count(), 2, "{rewritten}");
        parse(&rewritten.replace(RUNTIME_IMPORT, "example.com/kind/supercov")).expect("still Go");
    }

    #[test]
    fn a_probe_never_lands_where_go_does_not_allow_a_statement() {
        // `for i := 0; c; i++` has two slots that hold a statement but are not
        // statement positions; a probe there makes a four-clause loop that does
        // not compile. Same for an `if` or `switch` initialiser.
        let out = rewritten(
            "package main\nfunc f(a int) int {\n\tfor i := 0; i < a; i++ {\n\t\ta++\n\t}\n\tif b := a; b > 1 {\n\t\treturn b\n\t}\n\tswitch c := a; c {\n\tcase 1:\n\t\treturn 1\n\t}\n\treturn 0\n}\n",
        );
        assert!(
            !out.contains("for __supercov"),
            "probe in a for-clause init:\n{out}"
        );
        assert!(
            !out.contains("; __supercov.P"),
            "probe in a for-clause post:\n{out}"
        );
        assert!(
            out.contains("if b := a;"),
            "the if initialiser survived intact:\n{out}"
        );
        assert!(
            out.contains("switch c := a;"),
            "the switch initialiser survived intact:\n{out}"
        );
    }

    #[test]
    fn a_mixed_condition_in_a_fragment_has_no_function_frame() {
        let out = rewritten("package demo\nif (a || b) && c { f() }\n");
        assert!(!out.contains(".Vector"), "{out}");
    }

    #[test]
    fn mixed_decisions_keep_their_own_local_in_the_nearest_function() {
        let out = rewritten(
            "package demo\nfunc f(a, b, __supercovVector0 bool) bool {\n goto next\nnext: if (a || b) && __supercovVector0 { return true }\n return func() bool { return (a && b) || __supercovVector0 }()\n}\n",
        );
        let outer = out
            .find("var __supercovVector0_ __supercov.Vector;")
            .unwrap();
        let inner = out
            .find("var __supercovVector1 __supercov.Vector;")
            .unwrap();
        assert!(outer < out.find("goto next").unwrap(), "{out}");
        assert!(inner > out.find("return func()").unwrap(), "{out}");
        assert_eq!(out.matches("&__supercovVector0_").count(), 4, "{out}");
        assert_eq!(out.matches("&__supercovVector1").count(), 4, "{out}");
    }

    #[test]
    fn wrapping_a_condition_preserves_short_circuit_order() {
        // Go evaluates a call argument only when the call is reached, so a
        // wrapped right-hand operand runs exactly when the unwrapped one would
        // have.
        let out = rewritten(
            "package main\nfunc f(a int, b bool) bool {\n\tif a > 10 && b {\n\t\treturn true\n\t}\n\treturn false\n}\n",
        );
        let condition = out
            .lines()
            .find(|line| line.contains("if "))
            .expect("the if survived");
        let first = condition.find(".F(").expect("`a > 10` ends it when false");
        let last = condition.find(".B(").expect("`b` ends it either way");
        assert!(first < last, "{condition}");
        // A condition two paths reach does not say which one ran, so each is
        // observed, and the branch wrapper must enclose them, or the decision
        // would be closed before its operands had been.
        let out = rewritten(
            "package main\nfunc f(a, b, c bool) bool {\n\tif (a || b) && c {\n\t\treturn true\n\t}\n\treturn false\n}\n",
        );
        let condition = out
            .lines()
            .find(|line| line.contains("if "))
            .expect("the if survived");
        let branch = condition.find(".BD(").expect("branch and decision wrapper");
        let first = condition.find(".C(").expect("first condition wrapper");
        assert!(
            branch < first,
            "the branch must enclose its conditions: {condition}"
        );
        assert_eq!(
            condition.matches(".C(").count(),
            3,
            "one wrapper per condition: {condition}"
        );
        assert!(
            condition.contains("&&"),
            "the operator itself is untouched: {condition}"
        );
    }

    /// Each end is the vector and outcome that evaluating the decision as Go
    /// does gives, over every value its conditions can take, and a decision
    /// has ends only where the condition evaluated last says all of it.
    #[test]
    fn a_decisions_ends_are_what_evaluating_it_gives() {
        /// The value of `node`, noting each condition evaluated.
        fn evaluate(node: Node, source: &str, inputs: u64, seen: &mut Path) -> bool {
            let node = unparenthesized(node);
            if is_logical(node, source) {
                let and = &source[field(node, "operator").byte_range()] == "&&";
                let left = evaluate(field(node, "left"), source, inputs, seen);
                return if left == and {
                    evaluate(field(node, "right"), source, inputs, seen)
                } else {
                    left
                };
            }
            let bit = 1 << (source.as_bytes()[node.start_byte()] - b'a');
            seen.0 |= bit;
            seen.1 |= inputs & bit;
            inputs & bit != 0
        }
        for (decision, width, one_path) in [
            ("a && b", 2, true),
            ("a || b", 2, true),
            ("a && b && c && d", 4, true),
            ("a || b || c || d", 4, true),
            ("a || b && c", 3, true),
            ("a || (b && (c || d))", 4, true),
            ("(a && (b)) && c", 3, true),
            ("(a || b) && c", 3, false),
            ("a && b || c", 3, false),
            ("a && (b || c) && d", 4, false),
            ("(a || b) && c && d", 4, false),
        ] {
            let source =
                format!("package p\nfunc f(a, b, c, d bool) bool {{ return {decision} }}\n");
            let tree = parse(&source).unwrap();
            let at = source.find("return ").unwrap() + "return ".len();
            let node = tree
                .root_node()
                .descendant_for_byte_range(at, at + decision.len())
                .unwrap();
            let node = if node.kind() == "expression_list" {
                node.named_child(0).unwrap()
            } else {
                node
            };
            let ends = decision_ends(node, &source);
            assert_eq!(ends.is_some(), one_path, "{decision}");
            let Some(ends) = ends else { continue };
            let mut reached = std::collections::BTreeSet::new();
            for inputs in 0..1 << width {
                let mut seen = (0, 0);
                let outcome = evaluate(node, &source, inputs, &mut seen);
                let last = seen.0.ilog2() as usize;
                let vector = seen.0 | seen.1 << 24 | u64::from(outcome) << 48;
                let when = usize::from(seen.1 >> last & 1 == 0);
                assert_eq!(ends[last][when], Some(vector), "{decision} {inputs:b}");
                reached.insert(vector);
            }
            let named = ends.iter().flatten().flatten().copied().collect();
            assert_eq!(reached, named, "{decision}");
        }
    }

    /// A vector of more conditions than the runtime's word holds is not
    /// recorded, so its decision has no ends to name.
    #[test]
    fn a_decision_too_wide_for_a_vector_has_no_ends() {
        for (width, ends) in [(24, 25), (25, 0)] {
            let decision = vec!["a"; width].join(" && ");
            let go = obligations(&format!(
                "package p\nfunc f(a bool) int {{\n\tif {decision} {{\n\t\treturn 1\n\t}}\n\treturn 0\n}}\n"
            ));
            let named = go
                .probes
                .values()
                .filter(|probe| matches!(probe.target, GoProbeTarget::End { .. }))
                .count();
            assert_eq!(named, ends, "{width} conditions");
        }
    }

    /// Each of a function's probes that stores, and those it says.
    fn stores(source: &str) -> (String, BTreeMap<u64, Vec<u64>>) {
        let go = obligations(source);
        let text = rewrite(source, &go.edits);
        parse(&text).expect("rewritten Go parses");
        let text = text
            .split("/*line ")
            .map(|part| part.split_once("*/").map_or(part, |(_, rest)| rest))
            .collect::<String>()
            .replace("__supercov.Hits", "H");
        let mut said = BTreeMap::<u64, Vec<u64>>::new();
        for (id, probe) in &go.probes {
            let store = text.contains(&format!("H[{id}] = 2"))
                || text.contains(&format!("({id}, "))
                || text.contains(&format!(", {id}, "));
            assert_ne!(store, !probe.by.is_empty(), "probe {id} in {text}");
            for by in &probe.by {
                said.entry(*by).or_default().push(*id);
            }
        }
        (text, said)
    }

    #[test]
    fn what_is_always_reached_together_is_one_store() {
        for (body, expected, said) in [
            // The function with its first statement, the arm with its own; the
            // arm not taken, whose body leaves, with what follows; and an `if`
            // whose condition cannot panic with either arm.
            (
                "if a > 1 {\n\t\treturn 1\n\t}\n\treturn g()",
                "if a > 1 {\n\t\tH[5] = 2; return 1\n\t}\n\tH[6] = 2; return g()",
                &[(5, &[1, 2, 4][..]), (6, &[1, 3, 4])][..],
            ),
            // One that can panic keeps its own.
            (
                "if *p > 1 {\n\t\treturn 1\n\t}\n\treturn g()",
                "H[4] = 2; if *p > 1 {\n\t\tH[5] = 2; return 1\n\t}\n\tH[6] = 2; return g()",
                &[(4, &[1]), (5, &[2]), (6, &[3])],
            ),
            // A body that goes on says nothing of what follows.
            (
                "if a == nil { g() }; g(); return a",
                "if a == nil { H[5] = 2; g() } else { H[3] = 2 }; H[6] = 2; g(); H[7] = 2; return a",
                &[(3, &[1, 4]), (5, &[1, 2, 4])],
            ),
            // An `else`, an empty body, and an `else if`.
            (
                "if g() {} else { g() }; g()",
                "H[4] = 2; if g() {H[2] = 2; } else { H[5] = 2; g() }; H[6] = 2; g()",
                &[(4, &[1]), (5, &[3])],
            ),
            (
                "if g() { g() } else if a > 1 { g() }",
                "H[4] = 2; if g() { H[5] = 2; g() } else { H[3] = 2; if a > 1 { H[8] = 2; g() } else { H[7] = 2 } }",
                &[(4, &[1]), (5, &[2]), (8, &[6])],
            ),
            // Values given to names, with whatever comes after them.
            (
                "x := 1; var y, z int; y = -x; z++; /* so */ g()",
                "x := 1; var y, z int; y = -x; z++; /* so */ H[6] = 2; g()",
                &[(6, &[1, 2, 3, 4, 5])],
            ),
            // A label is reached by a jump too; the last has nothing after it.
            (
                "x := 1\nagain:\n\tx = 2",
                "H[2] = 2; x := 1\nH[3] = 2; again:\n\tx = 2",
                &[(2, &[1])],
            ),
            // A loop's end has no arm: its condition says it.
            (
                "for a < 3 { a++ }",
                "H[4] = 2; for __supercov.F(3, bool(a < 3)) { H[5] = 2; a++ }",
                &[(4, &[1]), (5, &[2])],
            ),
        ] {
            let (text, says) = stores(&format!("package m\n\nfunc f(a, p T) int {{ {body} }}\n"));
            assert!(text.contains(expected), "{expected}\n{text}");
            let said = said
                .iter()
                .map(|(id, said)| (*id, said.to_vec()))
                .collect::<BTreeMap<u64, Vec<u64>>>();
            assert_eq!(says, said, "{text}");
        }
    }

    #[test]
    fn a_statement_that_can_stop_is_not_said_by_the_one_after_it() {
        for (statement, goes_on) in [
            ("const c = 1", true),
            ("var (\n\t\tc = 1\n\t\td int\n\t)", true),
            ("var c = g()", false),
            ("var c, d = 1, a[0]", false),
            ("c := []T{}", true),
            ("c := &T{1, {\"b\", nil}}", true),
            ("c := map[any]int{a: 1}", false),
            ("c := func() { g() }", true),
            ("c, d := (a), !b", true),
            ("c := a / b", false),
            ("c := *a", false),
            ("c := -g()", false),
            ("c := a == T{}", false),
            // A block has no probe of its own to say it.
            ("c := 1\n\t{\n\t\tg()\n\t}", false),
            ("c := <-a", false),
            ("c := a.b", false),
            ("c := a == b", false),
            ("c := a == 1", true),
            ("c := nil != a", true),
            ("c := a < b", true),
            ("c := a < b()", false),
            ("a = b", true),
            ("a += b", false),
            ("a.b = 1", false),
            ("a++", true),
            ("a[0]--", false),
            ("g()", false),
        ] {
            let source = format!("package m\n\nfunc f() {{\n\t{statement}\n\tg()\n}}\n");
            let go = obligations(&source);
            let probe = go
                .probes
                .values()
                .find(|probe| matches!(probe.target, GoProbeTarget::Statement { .. }))
                .expect("it is one");
            assert_eq!(!probe.by.is_empty(), goes_on, "{statement}");
        }
    }

    #[test]
    fn a_switch_without_a_default_gains_one_so_matching_nothing_is_observable() {
        // The outcome exists whether or not the author wrote a clause for it,
        // and it cannot be seen without one.
        let out = rewritten(
            "package main\nfunc f(a int) {\n\tswitch a {\n\tcase 1:\n\t\treturn\n\t}\n}\n",
        );
        assert!(out.contains("default:"), "{out}");

        // A switch that already has one is left alone.
        let existing = rewritten(
            "package main\nfunc f(a int) {\n\tswitch a {\n\tcase 1:\n\t\treturn\n\tdefault:\n\t\treturn\n\t}\n}\n",
        );
        assert_eq!(existing.matches("default:").count(), 1, "{existing}");
    }

    #[test]
    fn a_range_loop_records_whether_it_ran_and_a_bare_loop_a_limitation() {
        // A `range` loop's outcomes are whether it ran at all, as in every
        // other language. A bare `for {}` always enters and has no expression
        // to observe, so it records the limitation instead of an obligation no
        // test could satisfy. A function with a `goto` keeps the limitation
        // too: the flag's declaration may not be jumped over.
        let mut next = 0;
        let mut decisions = 0;
        let go = build_go_obligations(
            "x.go",
            "package main\nfunc f(xs []int) {\n\tfor _, x := range xs {\n\t\t_ = x\n\t}\n\tfor {\n\t\tbreak\n\t}\n}\nfunc g(xs []int) {\n\tfor range xs {\n\t}\n\tgoto end\nend:\n}\n",
            &mut next,
            &mut decisions,
        )
        .unwrap();
        let loops = go
            .manifest
            .branches
            .iter()
            .filter(|b| b.kind == "for")
            .collect::<Vec<_>>();
        assert_eq!(loops.len(), 1, "{:?}", go.manifest.branches);
        assert_eq!(
            loops[0]
                .alternatives
                .iter()
                .map(|a| a.label.as_str())
                .collect::<Vec<_>>(),
            ["zero iterations", "entered"]
        );
        assert_eq!(
            go.manifest.limitations.len(),
            2,
            "{:?}",
            go.manifest.limitations
        );
        assert!(
            go.manifest
                .limitations
                .iter()
                .all(|limitation| limitation["kind"] == "loop-without-condition")
        );
    }

    #[test]
    fn only_a_file_that_gained_a_probe_imports_the_runtime() {
        // Go rejects an unused import, so a file with nothing to observe must
        // not get one.
        let out = rewritten("package main\nfunc f(a int) int {\n\treturn a\n}\n");
        assert!(
            out.contains(RUNTIME_ALIAS),
            "a function is itself an obligation:\n{out}"
        );

        let mut next = 0;
        let mut decisions = 0;
        let bare = build_go_obligations(
            "t.go",
            "package main\n\ntype T struct{}\n",
            &mut next,
            &mut decisions,
        )
        .unwrap();
        assert!(bare.edits.is_empty(), "{:?}", bare.edits);
        assert_eq!(
            rewrite("package main\n\ntype T struct{}\n", &bare.edits),
            "package main\n\ntype T struct{}\n"
        );
    }

    #[test]
    fn a_short_circuiting_operator_splits_a_decision_and_nothing_else_does() {
        // `&&` and `||` are the only operators that let one condition decide
        // the outcome without the other running, which is what MC/DC is about.
        // A comparison is one condition however many operands it reads.
        let go = obligations(SAMPLE);
        let decision = go
            .manifest
            .decisions
            .iter()
            .find(|d| d.kind == "if")
            .expect("the if carries a decision");
        assert_eq!(decision.conditions, ["a > 10", "b"]);

        // A single condition needs no independence obligation: the branch
        // outcomes already say everything it could.
        let simple = obligations(
            "package main\nfunc f(a int) bool {\n\tif a > 1 {\n\t\treturn true\n\t}\n\treturn false\n}\n",
        );
        assert!(
            simple.manifest.decisions.is_empty(),
            "{:?}",
            simple.manifest.decisions
        );
    }

    #[test]
    fn negation_and_parentheses_do_not_invent_conditions() {
        // `!b` is `b` negated, not a second condition, and a parenthesised
        // group is transparent. Counting either as extra would inflate the
        // MC/DC denominator with obligations no test can satisfy separately.
        let go = obligations(
            "package main\nfunc f(a int, b bool, c bool) bool {\n\tif (a > 1 || !b) && c {\n\t\treturn true\n\t}\n\treturn false\n}\n",
        );
        let decision = &go.manifest.decisions[0];
        assert_eq!(decision.conditions, ["a > 1", "!b", "c"]);
    }

    #[test]
    fn every_branching_construct_records_the_outcome_that_was_not_taken() {
        // An `if` with no else, a loop that never runs, and a switch that
        // matches nothing are all outcomes a reader has to see. Recording only
        // the arm that executed would make an untested guard look exercised.
        let go = obligations(SAMPLE);
        let by_kind = |kind: &str| {
            go.manifest
                .branches
                .iter()
                .find(|b| b.kind == kind)
                .map(|b| {
                    b.alternatives
                        .iter()
                        .map(|a| a.label.clone())
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(by_kind("if").unwrap(), ["true", "false"]);
        // A loop's condition is true on every iteration and false when it
        // stops, so the honest labels are the condition's own outcomes rather
        // than "entered" and "skipped".
        assert_eq!(by_kind("loop").unwrap(), ["true", "false"]);
        let switch = by_kind("switch").unwrap();
        assert!(switch.contains(&"default".to_owned()), "{switch:?}");
        assert!(
            !switch.contains(&"no case matched".to_owned()),
            "a default already covers it"
        );

        // Without a default, the fall-through outcome is named explicitly.
        let open = obligations(
            "package main\nfunc f(a int) {\n\tswitch a {\n\tcase 1:\n\t\treturn\n\t}\n}\n",
        );
        let labels = open
            .manifest
            .branches
            .iter()
            .find(|b| b.kind == "switch")
            .unwrap()
            .alternatives
            .iter()
            .map(|a| a.label.clone())
            .collect::<Vec<_>>();
        assert!(labels.contains(&"no case matched".to_owned()), "{labels:?}");
    }

    #[test]
    fn functions_and_statements_are_separate_obligations_with_locations() {
        let go = obligations(SAMPLE);
        let functions = go
            .manifest
            .points
            .iter()
            .filter(|p| p.kind == PointKind::Function)
            .collect::<Vec<_>>();
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].label.as_deref(), Some("classify"));
        assert_eq!(functions[0].line, 5);

        let statements = go
            .manifest
            .points
            .iter()
            .filter(|p| p.kind == PointKind::Statement)
            .count();
        assert!(
            statements >= 6,
            "expected the body's statements, got {statements}"
        );
        // Every obligation is anchored; an unanchorable line is absent rather
        // than counted as uncovered.
        assert!(
            go.manifest
                .points
                .iter()
                .all(|p| p.line > 0 && p.column > 0)
        );
        // Imports and type declarations carry no coverage question.
        assert!(
            !go.manifest
                .points
                .iter()
                .any(|p| p.source.starts_with("import"))
        );
    }

    /// A function declared without a body, its code written in assembly
    /// beside it, has nowhere to be observed and is no obligation.
    #[test]
    fn a_function_without_a_body_is_no_obligation() {
        let go = obligations(
            "package fast\n\nfunc add(a, b int) int\n\nfunc twice(a int) int {\n\treturn add(a, a)\n}\n",
        );
        let functions = go
            .manifest
            .points
            .iter()
            .filter(|p| p.kind == PointKind::Function)
            .filter_map(|p| p.label.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(functions, ["twice"]);
    }

    #[test]
    fn every_obligation_has_a_probe_and_malformed_source_is_refused() {
        let go = obligations(SAMPLE);
        let expected = go.manifest.points.len()
            + go.manifest
                .branches
                .iter()
                .map(|b| b.alternatives.len())
                .sum::<usize>();
        // Points and branch alternatives carry probes, and so does each end of
        // a decision. Conditions and outcomes have none of their own: an end
        // already says which ran and what the decision came to, so a probe
        // would be the same fact stored twice.
        let ends = go
            .probes
            .values()
            .filter(|probe| matches!(probe.target, GoProbeTarget::End { .. }))
            .count();
        assert_eq!(ends, 3 * go.manifest.decisions.len());
        assert_eq!(go.probes.len() - ends, expected);
        // A decision is still an obligation, answered by the width the runtime
        // sizes its vector from rather than by a probe.
        assert_eq!(go.decision_widths.len(), go.manifest.decisions.len());

        // Guessing at a file that does not parse would put obligations on lines
        // that may not exist.
        let mut next = 0;
        let mut decisions = 0;
        assert!(matches!(
            build_go_obligations(
                "broken.go",
                "package main\nfunc f( {",
                &mut next,
                &mut decisions
            ),
            Err(GoInstrumenterError::Parse(_))
        ));
    }

    #[test]
    fn go_1_26_new_of_a_value_is_measured_rather_than_dropped() {
        // Go 1.26 let `new` take a value, not only a type: `new(x)` returns a
        // pointer to a copy of `x`. tree-sitter-go still models new and make
        // as a call whose one argument must be a type, so every file holding
        // one failed to parse -- and a file that does not parse carries no
        // obligations, so a package using the construct was measured as
        // though it held nothing. It appears 913 times in one codebase this
        // was reported from, and code generators emit it, so a project can
        // reintroduce it on every `go generate`.
        let go = obligations(
            "package p\n\nfunc Greeting() *string {\n\treturn new(\"hello\")\n}\n\nfunc Sum(a, b int) *int {\n\treturn new(a + b)\n}\n\nfunc Copy(v int) *int {\n\tif v > 0 {\n\t\treturn new(v)\n\t}\n\treturn new(0)\n}\n",
        );
        assert_eq!(
            go.manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            3,
            "every function in the file is an obligation: {:?}",
            go.manifest.points
        );
        assert_eq!(
            go.manifest.branches.len(),
            1,
            "the `if` beside it is still a branch with both arms to answer for"
        );
        // And the obligation quotes the source the author wrote. The parse
        // reads a stand-in for the construct tree-sitter cannot express; what
        // the manifest records has to be the file itself, or the report shows
        // the reader a line that is not in their repository.
        assert!(
            go.manifest
                .points
                .iter()
                .any(|point| point.source.contains("new(\"hello\")")),
            "{:?}",
            go.manifest.points
        );
        assert!(
            !go.manifest
                .points
                .iter()
                .any(|point| point.source.contains("nEw")),
            "{:?}",
            go.manifest.points
        );
    }

    #[test]
    fn new_of_a_type_is_left_exactly_as_it_was() {
        // Only the value form needs the stand-in. Every type form already
        // parses, and rewriting those would turn `new(map[string]int)` --
        // whose argument is a type and nothing else -- into something that
        // does not parse at all.
        let go = obligations(
            "package p\n\nfunc Types() {\n\t_ = new(int)\n\t_ = new(map[string]int)\n\t_ = new([]byte)\n\t_ = new(chan int)\n\t_ = new(struct{ A int })\n\t_ = new(func(int) error)\n\t_ = new([3]int)\n\t_ = new(interface{})\n}\n",
        );
        assert_eq!(
            go.manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            1
        );
        // The same file gaining one value form must not cost the type forms
        // their parse: the stand-in is chosen per call site, not per file.
        let mixed = obligations(
            "package p\n\nfunc Mixed(v int) {\n\t_ = new(map[string][]chan int)\n\t_ = new(v)\n\t_ = new(\"x\")\n}\n",
        );
        assert_eq!(
            mixed
                .manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            1
        );
    }

    #[test]
    fn a_method_called_new_is_not_the_builtin() {
        // `new` is not a keyword, so `x.new(v)` is an ordinary method call and
        // always parsed. A stand-in written over it would be a rewrite of
        // somebody's own API for no reason -- and the file still has to parse
        // because of the builtin call beside it.
        let go = obligations(
            "package p\n\ntype pool struct{}\n\nfunc (p pool) new(v int) *int {\n\treturn new(v + 1)\n}\n\nfunc use(p pool) *int {\n\treturn p.new(2)\n}\n",
        );
        assert!(
            go.manifest
                .points
                .iter()
                .any(|point| point.source.contains("p.new(2)")),
            "{:?}",
            go.manifest.points
        );
    }

    #[test]
    fn a_file_with_runes_outside_ascii_is_scanned_without_splitting_one() {
        // The scan that finds a `new(` call site walks bytes, and Go source is
        // UTF-8: a comment or a string with a rune in it puts multi-byte
        // sequences between the scanner and the call. Splitting one is not a
        // wrong answer, it is a panic -- Supercov would take down the suite it
        // was asked to measure, on a file whose only crime is a name with an
        // accent in it.
        let go = obligations(
            "package p\n\n// Prüfen: gibt \u{e4}\u{f6}\u{fc} zur\u{fc}ck.\nfunc Gr\u{fc}\u{df}en() *string {\n\tsch\u{f6}n := \"gr\u{fc}\u{df}e \u{2014} \u{fc}ber alles\"\n\treturn new(sch\u{f6}n + \"!\")\n}\n",
        );
        assert_eq!(
            go.manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            1
        );
    }

    /// A name that ends in `new` after a rune outside ASCII is the name's,
    /// not the builtin: `fünew(v + 1)` is left as written while the builtin
    /// beside it takes the stand-in.
    #[test]
    fn new_at_the_end_of_a_name_with_a_rune_is_not_the_builtin() {
        let go = obligations(
            "package p\n\nfunc f\u{fc}new(v int) *int { return &v }\n\nfunc both(v int) (*int, *int) {\n\treturn f\u{fc}new(v + 1), new(v + 1)\n}\n",
        );
        assert!(
            go.manifest
                .points
                .iter()
                .any(|point| point.source == "return f\u{fc}new(v + 1), new(v + 1)"),
            "{:?}",
            go.manifest.points
        );
    }

    #[test]
    fn the_scan_never_mistakes_text_for_code() {
        // The scan that finds a `new(` call site has to know when Go source is
        // not Go: a `)` inside a string closes nothing, `// new(` is a remark,
        // and a backquoted string has no escapes at all. Reading any of them
        // as code finds a call site that is not there, and a stand-in written
        // over one is a rewrite of somebody's string.
        let go = obligations(concat!(
            "package p\n\n",
            "func f(v int) *int {\n",
            // Every one of these holds the text `new(` and none is a call.
            "\t_ = \"new(\\\"x\\\") and an unclosed ( paren\"\n",
            "\t_ = `raw new(\"y\") with ) and \\ backslash`\n",
            "\t_ = '('\n",
            "\t// new(\"comment\") and a stray )\n",
            "\t/* new(\"block\") ) */\n",
            // And this one is.
            "\treturn new(v + 1)\n}\n",
        ));
        assert_eq!(
            go.manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            1
        );

        // The same again where the only `new(` is inside text, so the file
        // parses without the stand-in ever being spent.
        let untouched =
            obligations("package p\n\nfunc g() string {\n\treturn `new(\"only in text\")`\n}\n");
        assert!(
            untouched
                .manifest
                .points
                .iter()
                .any(|point| point.source.contains("new(\"only in text\")")),
            "{:?}",
            untouched.manifest.points
        );
    }

    #[test]
    fn no_shape_of_input_can_make_the_scan_panic() {
        // The scan walks bytes, and every byte position is reachable: a file
        // can end inside a string, inside a comment, inside the argument list
        // of a `new(` that is never closed. A wrong answer there is a file
        // reported as unparseable; a panic is Supercov taking down the suite
        // it was asked to measure. So every truncation of a file holding one
        // of each is parsed, and the only claim made is that it returns.
        let awkward = concat!(
            "package p\n\n",
            "// gr\u{fc}\u{df}e \u{2014} new(\"in a comment\")\n",
            "func f(sch\u{f6}n int) *int {\n",
            "\t_ = \"\u{fc}ber new(\\\"in a string\\\"\"\n",
            "\t_ = `\u{e4}\u{f6}\u{fc} new(\n",
            "\t_ = '\u{fc}'\n",
            "\t/* new(\"unterminated\n",
            "\treturn new(sch\u{f6}n + 1)\n}\n",
        );
        for end in 0..=awkward.len() {
            // Only on a rune boundary: a `&str` cannot hold half a rune, so a
            // split elsewhere is not an input Supercov could ever be given.
            if !awkward.is_char_boundary(end) {
                continue;
            }
            let _ = parse(&awkward[..end]);
            // And the same read from the other end, so a construct that opens
            // before the window is covered too.
            if awkward.is_char_boundary(end) {
                let _ = parse(&awkward[end..]);
            }
        }

        // A `new(` whose argument list never closes, and one at the very end
        // of a file, are the two positions the scan's own bounds depend on.
        for source in [
            "package p\n\nfunc f() {\n\t_ = new(\n",
            "package p\n\nfunc f() {\n\t_ = new",
            "package p\n\nfunc f() {\n\t_ = new(",
            "package p\n\nfunc f() {\n\t_ = new()\n}\n",
            "new",
            "new(",
            "",
        ] {
            let _ = parse(source);
        }
    }

    #[test]
    fn the_scan_reads_new_the_way_go_spells_it() {
        // Every shape of the call site the scanner has to recognise or leave
        // alone, gathered because the measurement said so: the whitespace
        // Go permits between a callee and its arguments was written for and
        // never exercised, and neither was an identifier that merely ends in
        // the word.
        let go = obligations(concat!(
            "package p\n\n",
            "type pool struct{}\n\n",
            "func (p pool) new(v int) *int {\n\treturn &v\n}\n\n",
            "func renew(v string) *string {\n\treturn &v\n}\n\n",
            "func f(p pool, v int) *int {\n",
            // Go allows space, and a newline, between `new` and its argument.
            "\t_ = new (\"spaced\")\n",
            "\t_ = new\t(\"tabbed\")\n",
            // A method of somebody's own, which is not the builtin.
            "\t_ = p.new(2)\n",
            // An identifier that ends in the word, which is not it either.
            "\t_ = renew(\"x\")\n",
            // And an identifier that starts with it.
            "\tnewValue := v\n",
            "\treturn new(newValue)\n}\n",
        ));
        assert_eq!(
            go.manifest
                .points
                .iter()
                .filter(|p| p.kind == PointKind::Function)
                .count(),
            3,
            "{:?}",
            go.manifest.points
        );
        // What the author wrote is what the obligations quote, spacing and all.
        assert!(
            go.manifest
                .points
                .iter()
                .any(|point| point.source.contains("new (\"spaced\")")),
            "{:?}",
            go.manifest.points
        );
        assert!(
            !go.manifest
                .points
                .iter()
                .any(|point| point.source.contains("nEw")),
            "{:?}",
            go.manifest.points
        );
    }

    #[test]
    fn a_file_that_is_simply_broken_still_does_not_parse() {
        // The stand-in must not become a way for any unparseable file to slip
        // through: what it cannot read is still a hole in the denominator, and
        // a hole reported as measured is a wrong number.
        let mut next = 0;
        let mut decisions = 0;
        assert!(matches!(
            build_go_obligations(
                "broken.go",
                "package p\n\nfunc f() {\n\t_ = new(1)\n\tif {\n}\n",
                &mut next,
                &mut decisions
            ),
            Err(GoInstrumenterError::Parse(_))
        ));
    }

    #[test]
    fn decisions_are_numbered_across_the_module_not_within_a_file() {
        // The runtime holds one decision-state array for the whole module, so
        // an index meaning "the first decision in this file" would land on
        // every other file's first decision: two files would share condition
        // state, and the vectors both produced would describe neither.
        let mut next = 0;
        let mut decisions = 0;
        let first = build_go_obligations(
            "a.go",
            "package p\n\nfunc A(x, y bool) bool {\n\tif x && y {\n\t\treturn true\n\t}\n\treturn false\n}\n",
            &mut next,
            &mut decisions,
        )
        .unwrap();
        let second = build_go_obligations(
            "b.go",
            "package p\n\nfunc B(x, y bool) bool {\n\tif x || y {\n\t\treturn true\n\t}\n\treturn false\n}\n",
            &mut next,
            &mut decisions,
        )
        .unwrap();

        let referenced = |obligations: &GoFileObligations| {
            obligations
                .probes
                .values()
                .filter_map(|probe| match probe.target {
                    GoProbeTarget::End { decision, .. } => Some(decision),
                    _ => None,
                })
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(referenced(&first), [0].into());
        assert_eq!(referenced(&second), [1].into());
        assert_eq!(decisions, 2, "the module numbered two decisions in all");
        // And the widths each file reports stay in the order the ids assume,
        // so the concatenated table lines up with the concatenated manifest.
        assert_eq!(first.decision_widths, [2]);
        assert_eq!(second.decision_widths, [2]);
    }

    #[test]
    fn a_loop_that_names_only_its_condition_branches_on_it() {
        // Go's while, `for x < n {`, holds its condition straight under the
        // loop, and a clause's condition need not be an operator. Both were
        // declared loops with no condition, and never measured.
        let source = "package m\n\nfunc f(n int, ok bool) int {\n\tx := 0\n\tfor x < n {\n\t\tx++\n\t}\n\tfor i := 0; ok; i++ {\n\t\tok = i < 2\n\t}\n\tfor /* until told */ {\n\t\tbreak\n\t}\n\treturn x\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations =
            build_go_obligations("m.go", source, &mut next, &mut decisions).expect("go");
        let loops = obligations
            .manifest
            .branches
            .iter()
            .filter(|branch| branch.kind == "loop")
            .map(|branch| branch.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(loops, ["for x < n {", "for i := 0; ok; i++ {"]);
        let rewritten = rewrite(source, &obligations.edits);
        assert!(rewritten.contains("for __supercov.F("), "{rewritten}");
        assert!(rewritten.contains("i := 0; __supercov.F("), "{rewritten}");
        parse(&rewritten).expect("rewritten Go parses");
        // The bare loop, a comment and all, is still one with nothing to test.
        assert_eq!(obligations.manifest.limitations.len(), 1);
    }

    #[test]
    fn new_is_the_builtin_only_where_no_identifier_runs_into_it() {
        let source = "x := new(T)";
        assert_eq!(builtin_new_at(source.as_bytes(), 5), Some(8));
        for (source, at) in [("my_new(1)", 3), ("naïvenew(1)", 6)] {
            assert_eq!(builtin_new_at(source.as_bytes(), at), None, "{source}");
        }
    }

    #[test]
    fn a_logical_value_is_measured_only_inside_a_function_and_with_generics() {
        let source = "package m; var ready = a && b\n\nfunc f(a, b bool) bool {\n\tif (a) {\n\t\treturn true\n\t}\n\treturn a && b\n}\n";
        let build = |generics: bool| {
            let mut next = 0;
            let mut decisions = 0;
            build_go_obligations_for("m.go", source, &mut next, &mut decisions, "rt", generics)
                .expect("go")
        };
        // At package level a probe has nowhere to run.
        let measured = build(true);
        let values = measured
            .manifest
            .decisions
            .iter()
            .map(|decision| decision.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(values, ["a && b"]);
        assert_eq!(measured.manifest.decisions[0].line, 7);
        let rewritten = rewrite(source, &measured.edits);
        assert!(
            rewritten.starts_with("package m; import rt "),
            "{rewritten}"
        );
        assert!(rewritten.contains("if (a) {"), "{rewritten}");
        // Before generics the value is declared once for the file instead.
        let declared = build(false);
        assert!(declared.manifest.decisions.is_empty());
        let [limitation] = &declared.manifest.limitations[..] else {
            panic!("{:?}", declared.manifest.limitations);
        };
        assert_eq!(limitation["kind"], "value-decision-before-generics");
        assert_eq!(limitation["line"], 7);
    }

    /// An empty file, a select with no case, and the scan's helpers at the
    /// ends of what they are given.
    #[test]
    fn nothing_to_read_is_read_as_nothing() {
        let (mut next, mut decisions) = (0, 0);
        let empty = build_go_obligations("m.go", "", &mut next, &mut decisions).expect("go");
        assert!(empty.edits.is_empty());
        let blocking = "package p\n\nfunc f() {\n\tselect {}\n}\n";
        let obligations =
            build_go_obligations("m.go", blocking, &mut next, &mut decisions).expect("go");
        assert!(
            obligations
                .edits
                .iter()
                .all(|edit| !edit.text.contains("default")),
            "{:?}",
            obligations.edits
        );
        assert_eq!(stand_in_for_new_values(""), None);
        assert_eq!(closing_parenthesis(b"(", 1), None);
        assert!(!in_function_body(parse("package p\n").unwrap().root_node()));
        // A constant holds no call, so its logical value is no decision.
        let constant = "package p\n\nconst c = true && false\n";
        let obligations =
            build_go_obligations("m.go", constant, &mut next, &mut decisions).expect("go");
        assert!(
            obligations
                .edits
                .iter()
                .all(|edit| !edit.text.contains(".CV("))
        );
    }

    #[test]
    fn a_file_without_a_package_clause_gains_no_import() {
        // Not Go a build would take, but the grammar reads it.
        let source = "func f(x int) bool {\n\tif x > 1 && x < 5 {\n\t\treturn true\n\t}\n\treturn false\n}\n";
        let mut next = 0;
        let mut decisions = 0;
        let obligations =
            build_go_obligations("m.go", source, &mut next, &mut decisions).expect("go");
        assert!(!obligations.edits.is_empty());
        assert!(
            obligations
                .edits
                .iter()
                .all(|edit| !edit.text.contains("import"))
        );
    }
}
