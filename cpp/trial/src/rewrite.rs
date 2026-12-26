//! Plans and writes the probes and the mutant switches of one file.
//!
//! The plan walks the parse of the masked text and gives every probe and mutant a number.
//! Writing walks it again and copies the original text, so a file can be written once more
//! with the sites that do not compile left out, and every number stays.

use crate::lex::{lex, Kind};
use crate::mask::Macros;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Parser, Tree};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Mode {
    pub coverage: bool,
    pub mutants: bool,
}

/// The probes any of which shows that a place ran
pub type Cover = Vec<u32>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mutant {
    pub id: u32,
    pub mutator: String,
    pub line: usize,
    pub column: usize,
    pub hit: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Statement {
    pub line: usize,
    pub column: usize,
    pub cover: Cover,
    /// The marked probe of the `#if` branch it is in: without its mark it was not compiled
    pub region: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Condition {
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub yes: Cover,
    pub no: Cover,
}

/// Every way through a decision: the value of each condition evaluated, and the outcome
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub conditions: Vec<Condition>,
    pub region: Option<u32>,
    /// (probe, values by condition, outcome); empty when there were too many ways
    pub paths: Vec<(u32, Vec<Option<bool>>, bool)>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub mutants: Vec<Mutant>,
    pub statements: Vec<Statement>,
    pub decisions: Vec<Decision>,
    pub functions: Vec<Statement>,
    pub hits: u32,
    pub parse_errors: usize,
}

#[derive(Clone, Copy)]
struct Site {
    hit: u32,
    first: u32,
    count: u32,
    op: &'static str,
    guard: bool,
}

struct Way {
    decision: usize,
    leaves: usize,
    guard: bool,
}

pub struct File<'a> {
    src: &'a [u8],
    masked: Vec<u8>,
    frozen: Vec<(usize, usize)>,
    directives: Vec<(usize, usize)>,
    /// Where `#if`, `#else` and `#endif` lines start
    branches: Vec<usize>,
    /// Where one of them stands inside a statement
    fragile: Vec<usize>,
    region: Option<u32>,
    /// The `constexpr` body whose returns take their probe into their expression
    lone: Option<usize>,
    /// Probes at the top of that body
    entries: Cover,
    constexpr_macros: HashSet<String>,
    tree: Tree,
    cpp: bool,
    mode: Mode,
    first_hit: u32,
    first_mutant: u32,
    next_hit: u32,
    next_mutant: u32,
    /// Inside code the compiler may run: `constexpr` functions, lambdas, constant initializers
    guard: bool,
    pub plan: Plan,
    sites: HashMap<usize, Site>,
    decided: HashMap<usize, Way>,
    before: HashMap<usize, Vec<(String, u32)>>,
    after: HashMap<usize, Vec<(String, u32)>>,
}

const SKIP: &[&str] = &[
    "template_parameter_list", "template_argument_list", "static_assert_declaration", "enumerator_list", "bitfield_clause",
    "decltype", "sizeof_expression", "alignof_expression", "offsetof_expression", "noexcept", "requires_clause",
    "requires_expression", "concept_definition", "attribute_declaration", "attribute_specifier", "explicit_function_specifier",
    "gnu_asm_expression", "using_declaration", "alias_declaration", "type_definition", "optional_parameter_declaration",
    "parameter_list", "generic_expression", "fold_expression", "string_literal", "raw_string_literal", "comment", "type_descriptor",
    "import_declaration", "module_declaration", "ERROR",
];

/// Nothing to run
const TYPES: &[&str] = &["static_assert_declaration", "using_declaration", "alias_declaration", "type_definition", "friend_declaration", "preproc_call"];

/// Copied as they stand: a space inside would change them
const WHOLE: &[&str] = &["char_literal", "string_literal", "raw_string_literal", "user_defined_literal", "number_literal", "operator_name"];

/// Ways through a decision above this are recorded per condition only
const MOST_WAYS: usize = 16;

fn parser(cpp: bool) -> Parser {
    let mut parser = Parser::new();
    let language = if cpp { tree_sitter_cpp::LANGUAGE } else { tree_sitter_c::LANGUAGE };
    parser.set_language(&language.into()).expect("the grammar fits the library");
    parser
}

fn count_errors(node: Node) -> usize {
    if node.is_error() || node.is_missing() {
        return 1;
    }
    if !node.has_error() {
        return 0;
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    children.into_iter().map(count_errors).sum()
}

impl<'a> File<'a> {
    pub fn plan(src: &'a [u8], cpp: bool, macros: &Macros, mode: Mode, first_hit: u32, first_mutant: u32) -> File<'a> {
        let (masked, frozen, fragile) = macros.mask(src);
        let tree = parser(cpp).parse(&masked, None).expect("parsing has no time limit");
        let directives: Vec<(usize, usize)> = lex(src, true).into_iter().filter(|t| t.kind == Kind::Directive).map(|t| (t.start, t.end)).collect();
        let conditional = |d: &&(usize, usize)| {
            let word = String::from_utf8_lossy(&src[d.0 + 1..d.1]).trim_start().to_string();
            word.starts_with("if") || word.starts_with("el") || word.starts_with("endif")
        };
        let branches = directives.iter().filter(conditional).map(|d| d.0).collect();
        let mut file = File {
            src, masked, frozen, directives, branches, fragile, region: None, lone: None, entries: vec![], constexpr_macros: macros.with_word("constexpr"), tree: tree.clone(), cpp, mode,
            first_hit, first_mutant, next_hit: first_hit, next_mutant: first_mutant, guard: false, plan: Plan::default(),
            sites: HashMap::new(), decided: HashMap::new(), before: HashMap::new(), after: HashMap::new(),
        };
        let root = tree.root_node();
        file.plan.parse_errors = count_errors(root);
        if mode.mutants {
            file.mutants(root, false);
        }
        if mode.coverage {
            file.functions(root);
        }
        file.plan.hits = file.next_hit - first_hit;
        file
    }

    fn text(&self, node: Node) -> &str {
        std::str::from_utf8(&self.masked[node.byte_range()]).unwrap_or("")
    }

    fn probe(&self, hit: u32) -> String {
        format!("SC_X{}({hit});", if self.guard && self.cpp { "K" } else { "" })
    }

    fn hit(&mut self) -> u32 {
        self.next_hit += 1;
        self.next_hit - 1
    }

    fn crosses(&self, start: usize, end: usize) -> bool {
        let inside = |ranges: &[(usize, usize)]| {
            let from = ranges.partition_point(|r| r.1 <= start);
            ranges.get(from).is_some_and(|r| r.0 < end)
        };
        inside(&self.directives) || inside(&self.frozen)
    }

    /// One line of source without comments, `None` when a literal spans lines
    fn flat(&self, start: usize, end: usize) -> Option<String> {
        let text = &self.src[start..end];
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for token in lex(text, false) {
            if token.start > last {
                out.push(' ');
            }
            last = token.end;
            if token.kind == Kind::Comment {
                continue;
            }
            let piece = std::str::from_utf8(&text[token.start..token.end]).ok()?;
            if piece.contains('\n') {
                return None;
            }
            out.push_str(piece);
        }
        Some(out)
    }

    fn qualified(&self, node: Node, words: &[&str]) -> bool {
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).any(|c| {
            matches!(c.kind(), "type_qualifier" | "storage_class_specifier" | "virtual" | "inline") && words.contains(&self.text(c))
        });
        found
    }

    // ---- mutants ----

    fn mutants(&mut self, node: Node, code: bool) {
        let kind = node.kind();
        if SKIP.contains(&kind) && kind != "ERROR" {
            return;
        }
        let mut code = code;
        match kind {
            "function_definition" => {
                if self.qualified(node, &["consteval"]) {
                    return;
                }
                let outer = self.guard;
                self.guard = self.is_constexpr(node);
                let mut cursor = node.walk();
                let children: Vec<Node> = node.children(&mut cursor).collect();
                for child in children {
                    if matches!(child.kind(), "compound_statement" | "try_statement" | "field_initializer_list" | "constructor_try_statement") {
                        self.mutants(child, true);
                    }
                }
                self.guard = outer;
                return;
            }
            "lambda_expression" => {
                let outer = std::mem::replace(&mut self.guard, true);
                self.children(node, true);
                self.guard = outer;
                return;
            }
            "declaration" | "field_declaration" => {
                if self.qualified(node, &["constexpr", "constinit"]) || (!self.cpp && (!code || self.qualified(node, &["static"]))) {
                    return;
                }
                if kind == "field_declaration" && self.qualified(node, &["static"]) {
                    return;
                }
                code = self.cpp || code;
                if self.cpp && (!self.within(node) || self.qualified(node, &["const", "static"])) {
                    // The initializer may have to be a constant
                    let outer = std::mem::replace(&mut self.guard, true);
                    self.children(node, code);
                    self.guard = outer;
                    return;
                }
            }
            "array_declarator" => {
                if let Some(inner) = node.child_by_field_name("declarator") {
                    self.mutants(inner, code);
                }
                return;
            }
            "if_statement" if self.is_if_constexpr(node) => {
                for field in ["consequence", "alternative"] {
                    if let Some(child) = node.child_by_field_name(field) {
                        self.mutants(child, code);
                    }
                }
                return;
            }
            "case_statement" => {
                let value = node.child_by_field_name("value").map(|v| v.id());
                let mut cursor = node.walk();
                let children: Vec<Node> = node.children(&mut cursor).collect();
                for child in children {
                    if Some(child.id()) != value {
                        self.mutants(child, code);
                    }
                }
                return;
            }
            "binary_expression" | "unary_expression" | "update_expression" if code => self.mutate(node),
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.mutants(child, code);
        }
    }

    fn children(&mut self, node: Node, code: bool) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.mutants(child, code);
        }
    }

    /// Whether a node is inside a function body
    fn within(&self, node: Node) -> bool {
        let mut at = node.parent();
        while let Some(parent) = at {
            match parent.kind() {
                "compound_statement" => return true,
                "field_declaration_list" | "translation_unit" => return false,
                _ => at = parent.parent(),
            }
        }
        false
    }

    fn is_if_constexpr(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).take(3).any(|c| matches!(self.text(c), "constexpr" | "consteval"));
        found
    }

    fn mutate(&mut self, node: Node) {
        let Some(operator) = node.child_by_field_name("operator") else { return };
        if node.has_error() || self.crosses(node.start_byte(), node.end_byte()) {
            return;
        }
        // The text to parse may hold another operator here, see `comparisons`
        let op = String::from_utf8_lossy(&self.src[operator.byte_range()]).to_string();
        let (op, mutators): (&'static str, &[&str]) = match (node.kind(), op.as_str()) {
            ("binary_expression", "+") => ("add", &["cxx_add_to_sub"]),
            ("binary_expression", "-") => ("sub", &["cxx_sub_to_add"]),
            ("binary_expression", "*") => ("mul", &["cxx_mul_to_div"]),
            ("binary_expression", "/") => ("div", &["cxx_div_to_mul"]),
            ("binary_expression", "%") => ("rem", &["cxx_rem_to_div"]),
            ("binary_expression", "==") => ("eq", &["cxx_eq_to_ne"]),
            ("binary_expression", "!=") => ("ne", &["cxx_ne_to_eq"]),
            ("binary_expression", "<") => ("lt", &["cxx_lt_to_le", "cxx_lt_to_ge"]),
            ("binary_expression", "<=") => ("le", &["cxx_le_to_lt", "cxx_le_to_gt"]),
            ("binary_expression", ">") => ("gt", &["cxx_gt_to_ge", "cxx_gt_to_le"]),
            ("binary_expression", ">=") => ("ge", &["cxx_ge_to_gt", "cxx_ge_to_lt"]),
            ("unary_expression", "-") => ("neg", &["cxx_minus_to_noop"]),
            ("update_expression", "++") if operator.start_byte() == node.start_byte() => ("prei", &["cxx_pre_inc_to_pre_dec"]),
            ("update_expression", "--") if operator.start_byte() == node.start_byte() => ("pred", &["cxx_pre_dec_to_pre_inc"]),
            ("update_expression", "++") => ("posi", &["cxx_post_inc_to_post_dec"]),
            ("update_expression", "--") => ("posd", &["cxx_post_dec_to_post_inc"]),
            _ => return,
        };
        let operands: Vec<Node> = ["left", "right", "argument"].iter().filter_map(|f| node.child_by_field_name(f)).collect();
        let literal = |n: &Node| matches!(n.kind(), "number_literal" | "char_literal");
        if operands.iter().all(literal) || operands.iter().any(|n| matches!(n.kind(), "string_literal" | "concatenated_string" | "raw_string_literal")) {
            return;
        }
        if operands.iter().any(|n| self.flat(n.start_byte(), n.end_byte()).is_none()) {
            return;
        }
        let place = operator.start_position();
        let hit = self.hit();
        let first = self.next_mutant;
        for mutator in mutators {
            self.plan.mutants.push(Mutant { id: self.next_mutant, mutator: mutator.to_string(), line: place.row + 1, column: place.column + 1, hit });
            self.next_mutant += 1;
        }
        self.sites.insert(node.id(), Site { hit, first, count: mutators.len() as u32, op, guard: self.guard && self.cpp });
    }

    /// The expression with each of its mutants, `original` already written
    fn switch(&self, node: Node, site: Site) -> String {
        let flat = |field: &str| node.child_by_field_name(field).and_then(|n| self.flat(n.start_byte(), n.end_byte())).unwrap_or_default();
        let Site { hit, first, count, op, guard } = site;
        let head = format!("(SC_M{}({hit},{first},{count})?", if guard { "K" } else { "" });
        if self.cpp {
            let arguments = if node.kind() == "binary_expression" { format!("({}),({})", flat("left"), flat("right")) } else { format!("({})", flat("argument")) };
            return format!("{head}::__sc::{op}<{first}>({arguments}):(");
        }
        let (l, r, x) = (flat("left"), flat("right"), flat("argument"));
        let (kind, body) = match op {
            "add" => (format!("({l})+({r})"), format!("({l})-({r})")),
            "sub" => (format!("({l})-({r})"), format!("({l})+({r})")),
            "mul" => (String::new(), format!("({l})/({r})")),
            "div" => (String::new(), format!("({l})*({r})")),
            "rem" => (String::new(), format!("({l})/({r})")),
            "eq" => (String::new(), format!("({l})!=({r})")),
            "ne" => (String::new(), format!("({l})==({r})")),
            "lt" => (String::new(), format!("__sc_m=={first}?({l})<=({r}):({l})>=({r})")),
            "le" => (String::new(), format!("__sc_m=={first}?({l})<({r}):({l})>({r})")),
            "gt" => (String::new(), format!("__sc_m=={first}?({l})>=({r}):({l})<=({r})")),
            "ge" => (String::new(), format!("__sc_m=={first}?({l})>({r}):({l})<({r})")),
            "neg" => (String::new(), format!("+({x})")),
            "prei" => (format!("({x})"), format!("--({x})")),
            "pred" => (format!("({x})"), format!("++({x})")),
            "posi" => (format!("({x})"), format!("({x})--")),
            _ => (format!("({x})"), format!("({x})++")),
        };
        let kind = if kind.is_empty() { "0".to_string() } else { kind };
        format!("{head}__extension__({{SC_C({first},{kind});{body};}}):(")
    }

    // ---- coverage ----

    fn functions(&mut self, node: Node) {
        let kind = node.kind();
        if SKIP.contains(&kind) && kind != "ERROR" {
            return;
        }
        if kind == "function_definition" || kind == "lambda_expression" {
            if self.qualified(node, &["consteval"]) {
                return;
            }
            let outer = self.guard;
            self.guard = kind == "lambda_expression" || self.is_constexpr(node);
            let mut cursor = node.walk();
            let children: Vec<Node> = node.children(&mut cursor).collect();
            for child in children {
                match child.kind() {
                    "compound_statement" => self.body(node, child),
                    "try_statement" => {
                        if let Some(body) = child.child_by_field_name("body") {
                            self.body(node, body);
                        }
                    }
                    "field_initializer_list" => self.expressions(child),
                    _ => {}
                }
            }
            self.guard = outer;
            return;
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.functions(child);
        }
    }

    fn put_after(&mut self, node: Node, text: String, hit: u32) {
        self.after.entry(node.id()).or_default().push((text, hit));
    }

    fn put_before(&mut self, node: Node, text: String, hit: u32) {
        self.before.entry(node.id()).or_default().push((text, hit));
    }

    fn is_constexpr(&self, function: Node) -> bool {
        if self.qualified(function, &["constexpr"]) {
            return true;
        }
        // A macro in front of the function, blanked for the parser
        let start = function.start_byte();
        let from = self.masked[..start].iter().rposition(|b| !b.is_ascii_whitespace()).map_or(0, |p| p + 1);
        let end = function.child_by_field_name("declarator").map_or(start, |d| d.start_byte());
        lex(&self.src[from..end], true).iter().any(|t| {
            t.kind == Kind::Ident && self.constexpr_macros.contains(std::str::from_utf8(&self.src[from + t.start..from + t.end]).unwrap_or(""))
        })
    }

    fn body(&mut self, function: Node, body: Node) {
        let mut cursor = body.walk();
        let statements: Vec<Node> = body.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect();
        // Clang counts a function from its brace
        let place = body.start_position();
        let constexpr = function.kind() == "function_definition" && self.is_constexpr(function);
        if constexpr && statements.is_empty() {
            return;
        }
        if constexpr {
            // Before C++14 such a function holds one return statement and nothing else
            self.lone = Some(body.id());
            self.entries.clear();
            self.block(&statements, vec![]);
            self.lone = None;
            let cover = std::mem::take(&mut self.entries);
            if !cover.is_empty() {
                self.plan.functions.push(Statement { line: place.row + 1, column: place.column + 1, cover, region: self.region });
            }
            return;
        }
        let hit = self.hit();
        if let Some(open) = body.child(0) {
            self.put_after(open, self.probe(hit), hit);
        }
        self.plan.functions.push(Statement { line: place.row + 1, column: place.column + 1, cover: vec![hit], region: self.region });
        self.block(&statements, vec![hit]);
    }

    /// `if (x)` and then `#if`: a statement put in would become the body
    fn split(&self, node: Node) -> bool {
        fn held(node: Node, at: usize) -> bool {
            let mut cursor = node.walk();
            let children: Vec<Node> = node.children(&mut cursor).collect();
            children.into_iter().any(|c| (c.start_byte()..c.end_byte()).contains(&at) && (c.kind() == "compound_statement" || held(c, at)))
        }
        let from = self.fragile.partition_point(|f| *f < node.start_byte());
        self.fragile[from..].iter().take_while(|f| **f < node.end_byte()).any(|f| !held(node, *f))
    }

    fn unmeasured(&mut self, node: Node) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children {
            if child.kind().ends_with("_statement") || child.kind() == "declaration" {
                if child.kind() != "compound_statement" {
                    self.statement(child, &vec![]);
                }
                self.unmeasured(child);
            }
        }
    }

    fn expressions_in(&mut self, node: Node) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            if child.kind() == "compound_statement" {
                self.expressions_in(child);
            } else {
                self.expressions(child);
            }
        }
    }

    fn statement(&mut self, node: Node, cover: &Cover) {
        let place = node.start_position();
        self.plan.statements.push(Statement { line: place.row + 1, column: place.column + 1, cover: cover.clone(), region: self.region });
    }

    /// Where a decision came out true or false, or either
    fn outcome(&self, decision: usize, value: Option<bool>) -> Cover {
        let decision = &self.plan.decisions[decision];
        if decision.paths.is_empty() {
            let last = decision.conditions.last().expect("a decision has a condition");
            return match value {
                Some(true) => last.yes.clone(),
                Some(false) => last.no.clone(),
                None => decision.conditions[0].yes.iter().chain(&decision.conditions[0].no).copied().collect(),
            };
        }
        decision.paths.iter().filter(|p| value.is_none_or(|v| p.2 == v)).map(|p| p.0).collect()
    }

    /// Plans statements in order. `reached` holds the probes that show the place ran, and what is
    /// returned those that show its end was reached; empty when only a new probe can tell.
    fn block(&mut self, statements: &[Node], reached: Cover) -> Cover {
        let mut now = reached;
        let outer = self.region;
        let mut last = statements.first().and_then(|s| s.prev_sibling()).map_or(usize::MAX, |s| s.end_byte());
        for statement in statements {
            let next = self.branches.partition_point(|b| *b < last);
            let mut branched = self.branches.get(next).is_some_and(|b| *b < statement.start_byte());
            if TYPES.contains(&statement.kind()) {
                continue;
            }
            last = statement.end_byte();
            let lone = self.lone.is_some() && statement.parent().map(|p| p.id()) == self.lone;
            if lone && (branched || now.is_empty()) {
                let hit = self.hit();
                self.entries.push(hit);
                let probe = if branched { format!("SC_XC({hit})") } else { format!("SC_XK({hit})") };
                self.region = if branched { Some(hit) } else { self.region };
                branched = false;
                now = vec![hit];
                if statement.kind() == "return_statement" {
                    let value = statement.named_child(0).filter(|v| !matches!(v.kind(), "initializer_list" | "identifier" | "comment") && !v.has_error());
                    match value {
                        Some(value) => {
                            self.put_before(value, format!("({probe},"), hit);
                            self.put_after(value, ")".to_string(), hit);
                        }
                        None => {
                            // Nothing may stand here: not measured
                            self.entries.pop();
                            now = vec![];
                        }
                    }
                } else {
                    self.put_before(*statement, format!("{probe};"), hit);
                }
            }
            if branched {
                // The preprocessor may leave this out: its own probe, with a mark that it was compiled
                let hit = self.hit();
                self.put_before(*statement, format!("SC_XC({hit});"), hit);
                self.region = Some(hit);
                now = vec![hit];
            } else if !lone && (now.is_empty() || now.len() > 6) {
                let hit = self.hit();
                self.put_before(*statement, self.probe(hit), hit);
                now = vec![hit];
            }
            now = self.one(*statement, now);
        }
        self.region = outer;
        now
    }

    /// The body of a loop or branch, in braces when it needs a probe of its own
    fn nested(&mut self, node: Node, reached: Cover) -> Cover {
        if node.kind() == "compound_statement" {
            let mut cursor = node.walk();
            let statements: Vec<Node> = node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect();
            if reached.is_empty() {
                let hit = self.hit();
                if let Some(open) = node.child(0) {
                    self.put_after(open, self.probe(hit), hit);
                }
                return self.block(&statements, vec![hit]);
            }
            return self.block(&statements, reached);
        }
        if reached.is_empty() {
            let hit = self.hit();
            self.put_before(node, format!("{{{}", self.probe(hit)), hit);
            self.put_after(node, "}".to_string(), hit);
            return self.one(node, vec![hit]);
        }
        self.one(node, reached)
    }

    fn leaves(node: Node, kinds: &[&str]) -> bool {
        if kinds.contains(&node.kind()) {
            return true;
        }
        if matches!(node.kind(), "lambda_expression" | "function_definition") {
            return false;
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        children.into_iter().any(|c| Self::leaves(c, kinds))
    }

    fn one(&mut self, node: Node, reached: Cover) -> Cover {
        if node.kind() != "compound_statement" && self.split(node) {
            self.statement(node, &reached);
            self.unmeasured(node);
            return vec![];
        }
        match node.kind() {
            "compound_statement" => {
                let mut cursor = node.walk();
                let statements: Vec<Node> = node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect();
                self.block(&statements, reached)
            }
            "if_statement" => {
                self.statement(node, &reached);
                let constexpr = self.is_if_constexpr(node);
                let condition = node.child_by_field_name("condition");
                let decision = if constexpr { None } else { condition.and_then(|c| self.condition(c)) };
                let consequence = node.child_by_field_name("consequence");
                let alternative = node.child_by_field_name("alternative").map(|a| if a.kind() == "else_clause" { a.named_child(a.named_child_count().saturating_sub(1)).unwrap_or(a) } else { a });
                let (yes, no) = match decision {
                    Some(d) => (self.outcome(d, Some(true)), self.outcome(d, Some(false))),
                    None => (vec![], vec![]),
                };
                let declared = !constexpr && decision.is_none() && condition.is_some_and(|c| self.declares(c));
                if declared {
                    if let (Some(condition), Some(consequence)) = (condition, consequence) {
                        return self.declared(node, condition, consequence, alternative);
                    }
                }
                let end_yes = consequence.map_or(vec![], |c| self.nested(c, yes.clone()));
                let jumps = |n: Option<Node>| n.is_some_and(|n| Self::leaves(n, &["return_statement", "break_statement", "continue_statement", "goto_statement", "throw_statement", "co_return_statement"]));
                let end_no = match alternative {
                    Some(a) => self.nested(a, no.clone()),
                    None => no.clone(),
                };
                if !jumps(consequence) && !jumps(alternative) {
                    return reached;
                }
                if decision.is_none() {
                    return vec![];
                }
                let never = |n: Option<Node>| n.is_some_and(Self::never_ends);
                let mut end = Vec::new();
                for (part, cover) in [(consequence, end_yes), (alternative, end_no)] {
                    if part.is_some() && never(part) {
                        continue;
                    }
                    if cover.is_empty() {
                        return vec![];
                    }
                    end.extend(cover);
                }
                end
            }
            "while_statement" | "do_statement" | "for_statement" => {
                self.statement(node, &reached);
                if let Some(initializer) = node.child_by_field_name("initializer") {
                    self.expressions(initializer);
                }
                let condition = node.child_by_field_name("condition");
                let decision = condition.and_then(|c| self.condition(c));
                if let Some(update) = node.child_by_field_name("update") {
                    self.expressions(update);
                }
                let body = node.child_by_field_name("body");
                let cover = match (node.kind(), decision) {
                    ("do_statement", _) => reached.clone(),
                    (_, Some(d)) => self.outcome(d, Some(true)),
                    // `for (;;)` and `while (true)` run their body whenever reached
                    (_, None) if condition.is_none_or(|c| self.is_constant(c)) => reached.clone(),
                    _ => vec![],
                };
                if let Some(body) = body {
                    self.nested(body, cover);
                }
                let breaks = body.is_some_and(|b| Self::leaves(b, &["break_statement", "goto_statement"]));
                match decision {
                    Some(d) if !breaks => self.outcome(d, Some(false)),
                    _ => vec![],
                }
            }
            "for_range_loop" => {
                self.statement(node, &reached);
                if let Some(right) = node.child_by_field_name("right") {
                    self.expressions(right);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.nested(body, vec![]);
                    if !Self::leaves(body, &["return_statement", "goto_statement", "throw_statement", "co_return_statement"]) {
                        return reached;
                    }
                }
                vec![]
            }
            "switch_statement" => {
                self.statement(node, &reached);
                if let Some(condition) = node.child_by_field_name("condition") {
                    self.expressions(condition);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    let mut cursor = body.walk();
                    let children: Vec<Node> = body.named_children(&mut cursor).collect();
                    for child in children {
                        self.one(child, vec![]);
                    }
                }
                vec![]
            }
            "case_statement" => {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.children(&mut cursor).collect();
                let Some(colon) = children.iter().position(|c| c.kind() == ":") else { return vec![] };
                let hit = self.hit();
                self.put_after(children[colon], self.probe(hit), hit);
                let statements: Vec<Node> = children[colon + 1..].iter().copied().filter(|n| n.is_named() && n.kind() != "comment").collect();
                self.block(&statements, vec![hit])
            }
            "try_statement" => {
                if let Some(body) = node.child_by_field_name("body") {
                    self.nested(body, reached);
                }
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).filter(|n| n.kind() == "catch_clause").collect();
                for clause in children {
                    if let Some(body) = clause.child_by_field_name("body") {
                        self.nested(body, vec![]);
                    }
                }
                vec![]
            }
            "labeled_statement" => {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.children(&mut cursor).collect();
                let Some(colon) = children.iter().position(|c| c.kind() == ":") else { return vec![] };
                let hit = self.hit();
                self.put_after(children[colon], self.probe(hit), hit);
                let statements: Vec<Node> = children[colon + 1..].iter().copied().filter(|n| n.is_named() && n.kind() != "comment").collect();
                self.block(&statements, vec![hit])
            }
            "return_statement" | "break_statement" | "continue_statement" | "goto_statement" | "throw_statement" | "co_return_statement" => {
                self.statement(node, &reached);
                self.expressions(node);
                vec![]
            }
            "else_clause" => {
                let inner = node.named_child(node.named_child_count().saturating_sub(1));
                inner.map_or(vec![], |i| self.nested(i, reached))
            }
            "ERROR" | "comment" => reached,
            _ => {
                if node.kind() != "expression_statement" || node.named_child_count() > 0 {
                    self.statement(node, &reached);
                }
                if !(node.kind() == "declaration" && self.qualified(node, &["constexpr", "constinit"])) {
                    let outer = self.guard;
                    self.guard |= node.kind() == "declaration" && self.qualified(node, &["const", "static"]);
                    self.expressions(node);
                    self.guard = outer;
                }
                reached
            }
        }
    }

    fn declares(&self, clause: Node) -> bool {
        let value = if clause.kind() == "condition_clause" { clause.child_by_field_name("value") } else { None };
        value.is_some_and(|v| matches!(v.kind(), "declaration" | "condition_declaration") || v.kind().ends_with("declarator"))
    }

    fn declared(&mut self, node: Node, condition: Node, consequence: Node, alternative: Option<Node>) -> Cover {
        let yes = self.next_hit;
        self.nested(consequence, vec![]);
        let no = self.next_hit;
        match alternative {
            Some(a) => {
                self.nested(a, vec![]);
            }
            None => {
                let hit = self.hit();
                let text = format!(" else {{{}}}", self.probe(hit));
                self.put_after(consequence, text, hit);
            }
        }
        let value = condition.child_by_field_name("value").unwrap_or(condition);
        // Clang names the variable as the condition
        let mut name = value.child_by_field_name("declarator").unwrap_or(value);
        while name.kind().ends_with("declarator") {
            match name.child_by_field_name("declarator").or(name.named_child(0)) {
                Some(inner) => name = inner,
                None => break,
            }
        }
        let (start, end) = (name.start_position(), name.end_position());
        let (line, column, end_line, end_column) = (start.row + 1, start.column + 1, end.row + 1, end.column + 1);
        let only = Condition { line, column, end_line, end_column, yes: vec![yes], no: vec![no] };
        let paths = vec![(yes, vec![Some(true)], true), (no, vec![Some(false)], false)];
        self.plan.decisions.push(Decision { line, column, end_line, end_column, conditions: vec![only], region: self.region, paths });
        let _ = node;
        vec![]
    }

    /// Whether control never leaves a statement at its end
    fn never_ends(node: Node) -> bool {
        match node.kind() {
            "return_statement" | "break_statement" | "continue_statement" | "goto_statement" | "throw_statement" | "co_return_statement" => true,
            "compound_statement" => {
                let mut cursor = node.walk();
                let last = node.named_children(&mut cursor).filter(|n| n.kind() != "comment").last();
                last.is_some_and(Self::never_ends)
            }
            "expression_statement" => node.named_child(0).is_some_and(|c| c.kind() == "throw_expression"),
            _ => false,
        }
    }

    fn is_constant(&self, condition: Node) -> bool {
        let text: String = self.text(condition).chars().filter(|c| !c.is_whitespace() && *c != '(' && *c != ')').collect();
        matches!(text.as_str(), "" | "true" | "false" | "0" | "1")
    }

    /// The decision of an `if` or a loop, none for declarations and constants
    fn condition(&mut self, clause: Node) -> Option<usize> {
        let mut node = clause;
        if node.kind() == "condition_clause" {
            if let Some(initializer) = node.child_by_field_name("initializer") {
                self.expressions(initializer);
            }
            node = node.child_by_field_name("value")?;
        }
        while node.kind() == "parenthesized_expression" {
            let inner = node.named_child(0)?;
            if inner.kind() == "comma_expression" || inner.kind() == "compound_statement" || inner.kind() == "comment" {
                break;
            }
            node = inner;
        }
        if matches!(node.kind(), "declaration" | "condition_declaration" | "ERROR") || node.kind().ends_with("declarator") {
            self.expressions(node);
            return None;
        }
        if self.is_constant(node) {
            return None;
        }
        self.decide(node)
    }

    /// Decisions and lambdas inside an expression
    fn expressions(&mut self, node: Node) {
        let kind = node.kind();
        if SKIP.contains(&kind) {
            return;
        }
        match kind {
            "lambda_expression" => return self.functions(node),
            "compound_statement" if node.parent().is_none_or(|p| p.kind() != "parenthesized_expression") => return self.expressions_in(node),
            "compound_statement" => {
                // A GNU statement expression
                let mut cursor = node.walk();
                let statements: Vec<Node> = node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect();
                self.block(&statements, vec![]);
                return;
            }
            "conditional_expression" => {
                if let Some(condition) = node.child_by_field_name("condition") {
                    if node.child_by_field_name("consequence").is_none() || self.is_constant(condition) || self.decide(condition).is_none() {
                        self.expressions(condition);
                    }
                }
                for field in ["consequence", "alternative"] {
                    if let Some(child) = node.child_by_field_name(field) {
                        self.expressions(child);
                    }
                }
                return;
            }
            "binary_expression" if self.is_logical(node) => {
                if self.decide(node).is_some() {
                    return;
                }
            }
            "declaration" if self.qualified(node, &["constexpr", "constinit"]) || (!self.cpp && self.qualified(node, &["static"])) => return,
            "array_declarator" => return,
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.expressions(child);
        }
    }

    fn is_logical(&self, node: Node) -> bool {
        node.kind() == "binary_expression" && node.child_by_field_name("operator").is_some_and(|o| matches!(self.text(o), "&&" | "||" | "and" | "or"))
    }

    fn formula<'t>(&self, node: Node<'t>, leaves: &mut Vec<Node<'t>>) -> Formula {
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0).filter(|i| node.named_child_count() == 1 && (self.is_logical(*i) || self.is_not(*i) || i.kind() == "parenthesized_expression")) {
                    return self.formula(inner, leaves);
                }
            }
            "binary_expression" if self.is_logical(node) => {
                let (left, right) = (node.child_by_field_name("left"), node.child_by_field_name("right"));
                if let (Some(left), Some(right)) = (left, right) {
                    let and = matches!(self.text(node.child_by_field_name("operator").unwrap()), "&&" | "and");
                    let l = Box::new(self.formula(left, leaves));
                    let r = Box::new(self.formula(right, leaves));
                    return if and { Formula::And(l, r) } else { Formula::Or(l, r) };
                }
            }
            "unary_expression" if self.is_not(node) => {
                let argument = node.child_by_field_name("argument").unwrap();
                let mut inner = argument;
                while inner.kind() == "parenthesized_expression" && inner.named_child_count() == 1 {
                    inner = inner.named_child(0).unwrap();
                }
                // `!x` alone is one condition, `!(a && b)` holds two
                if self.is_logical(inner) {
                    return Formula::Not(Box::new(self.formula(inner, leaves)));
                }
            }
            _ => {}
        }
        leaves.push(node);
        Formula::Leaf(leaves.len() - 1)
    }

    fn is_not(&self, node: Node) -> bool {
        node.kind() == "unary_expression" && node.child_by_field_name("operator").is_some_and(|o| matches!(self.text(o), "!" | "not"))
    }

    fn decide(&mut self, node: Node) -> Option<usize> {
        if node.has_error() || self.crosses(node.start_byte(), node.end_byte()) || SKIP.contains(&node.kind()) {
            return None;
        }
        let mut leaves = Vec::new();
        let formula = self.formula(node, &mut leaves);
        let mut ways = Vec::new();
        formula.ways(&mut vec![None; leaves.len()], &mut |values, outcome| ways.push((values.to_vec(), outcome)));
        let flat = leaves.iter().all(|l| self.flat(l.start_byte(), l.end_byte()).is_some());
        let copies = ways.len() > leaves.len() + 1;
        let whole = ways.len() <= MOST_WAYS && (flat || !copies);
        let place = |n: Node| (n.start_position().row + 1, n.start_position().column + 1, n.end_position().row + 1, n.end_position().column + 1);
        let mut paths = Vec::new();
        let mut conditions: Vec<Condition> = leaves
            .iter()
            .map(|l| {
                let (line, column, end_line, end_column) = place(*l);
                Condition { line, column, end_line, end_column, yes: vec![], no: vec![] }
            })
            .collect();
        if whole {
            for (values, outcome) in ways {
                let hit = self.hit();
                for (condition, value) in conditions.iter_mut().zip(&values) {
                    match value {
                        Some(true) => condition.yes.push(hit),
                        Some(false) => condition.no.push(hit),
                        None => {}
                    }
                }
                paths.push((hit, values, outcome));
            }
        } else {
            for condition in &mut conditions {
                condition.yes.push(self.hit());
                condition.no.push(self.hit());
            }
        }
        let (line, column, end_line, end_column) = place(node);
        self.plan.decisions.push(Decision { line, column, end_line, end_column, conditions, region: self.region, paths });
        let index = self.plan.decisions.len() - 1;
        self.decided.insert(node.id(), Way { decision: index, leaves: leaves.len(), guard: self.guard && self.cpp });
        for leaf in leaves {
            self.expressions(leaf);
        }
        Some(index)
    }

    // ---- writing ----

    /// The rewritten file, and where each site landed: (start, end, hit)
    pub fn write(&self, dropped: &HashSet<u32>) -> (String, Vec<(usize, usize, u32)>) {
        let mut out = Writer { file: self, dropped, text: String::with_capacity(self.src.len() * 2), marks: Vec::new(), copy: false };
        let root = self.tree.root_node();
        out.raw(0, root.start_byte());
        out.node(root);
        out.raw(root.end_byte(), self.src.len());
        (out.text, out.marks)
    }

    pub fn numbers(&self) -> (u32, u32, u32, u32) {
        (self.first_hit, self.next_hit, self.first_mutant, self.next_mutant)
    }
}

enum Formula {
    Leaf(usize),
    Not(Box<Formula>),
    And(Box<Formula>, Box<Formula>),
    Or(Box<Formula>, Box<Formula>),
}

impl Formula {
    /// Calls `done` for every way through, in the order they are written
    fn ways(&self, values: &mut Vec<Option<bool>>, done: &mut dyn FnMut(&[Option<bool>], bool)) {
        self.walk(values, &mut |values, outcome| done(values, outcome));
    }

    fn walk(&self, values: &mut Vec<Option<bool>>, next: &mut dyn FnMut(&mut Vec<Option<bool>>, bool)) {
        match self {
            Formula::Leaf(i) => {
                for value in [true, false] {
                    values[*i] = Some(value);
                    next(values, value);
                }
                values[*i] = None;
            }
            Formula::Not(inner) => inner.walk(values, &mut |values, outcome| next(values, !outcome)),
            Formula::And(l, r) => l.walk(values, &mut |values, outcome| if outcome { r.walk(values, next) } else { next(values, false) }),
            Formula::Or(l, r) => l.walk(values, &mut |values, outcome| if outcome { next(values, true) } else { r.walk(values, next) }),
        }
    }
}

struct Writer<'f, 'a> {
    file: &'f File<'a>,
    dropped: &'f HashSet<u32>,
    text: String,
    marks: Vec<(usize, usize, u32)>,
    /// Writing a second copy of an expression, on one line
    copy: bool,
}

/// Where the compiler may evaluate a condition itself, the way through is a number that a call
/// records. Clang decides whether to run both sides of a `?:` as if in a constant expression,
/// where a guarded store is nothing, and then runs both stores.
const WAY: &str = " ::__sc::way(";

fn ending(hit: u32, outcome: bool, guard: bool) -> String {
    match (guard, outcome) {
        (true, true) => format!("{hit}"),
        (true, false) => format!("~{hit}"),
        (false, true) => format!("SC_T({hit})"),
        (false, false) => format!("SC_F({hit})"),
    }
}

impl<'f, 'a> Writer<'f, 'a> {
    fn raw(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        if self.copy {
            let flat = self.file.flat(start, end).unwrap_or_default();
            self.text.push(' ');
            self.text.push_str(&flat);
            self.text.push(' ');
        } else {
            self.text.push_str(&String::from_utf8_lossy(&self.file.src[start..end]));
        }
    }

    fn extra(&mut self, list: Option<&Vec<(String, u32)>>) {
        for (text, hit) in list.into_iter().flatten() {
            if !self.dropped.contains(hit) {
                let start = self.text.len();
                self.text.push_str(text);
                self.marks.push((start, self.text.len(), *hit));
            }
        }
    }

    fn node(&mut self, node: Node) {
        self.extra(self.file.before.get(&node.id()));
        if WHOLE.contains(&node.kind()) {
            self.raw(node.start_byte(), node.end_byte());
            self.extra(self.file.after.get(&node.id()));
            return;
        }
        if let Some(way) = self.file.decided.get(&node.id()) {
            let hits = &self.file.plan.decisions[way.decision];
            let first = hits.conditions.iter().flat_map(|c| c.yes.iter().chain(&c.no)).min().copied().unwrap_or(0);
            if !self.dropped.contains(&first) {
                self.decision(node, way, first);
                self.extra(self.file.after.get(&node.id()));
                return;
            }
        }
        self.inner(node);
        self.extra(self.file.after.get(&node.id()));
    }

    fn inner(&mut self, node: Node) {
        let site = self.file.sites.get(&node.id()).copied().filter(|s| !self.dropped.contains(&s.hit));
        let start = self.text.len();
        if let Some(site) = site {
            let head = self.file.switch(node, site);
            self.text.push_str(&head);
        }
        let mut at = node.start_byte();
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        for child in children {
            self.raw(at, child.start_byte());
            self.node(child);
            at = child.end_byte();
        }
        self.raw(at, node.end_byte());
        if let Some(site) = site {
            self.text.push_str("))");
            self.marks.push((start, self.text.len(), site.hit));
        }
    }

    fn decision(&mut self, node: Node, way: &Way, first: u32) {
        let start = self.text.len();
        let mut leaves = Vec::new();
        let formula = self.file.formula(node, &mut leaves);
        debug_assert_eq!(leaves.len(), way.leaves);
        let decision = &self.file.plan.decisions[way.decision];
        let copy = self.copy;
        if decision.paths.is_empty() {
            // Each condition by itself, the operators as they are
            let mut at = node.start_byte();
            for (leaf, condition) in leaves.iter().zip(&decision.conditions) {
                self.raw(at, leaf.start_byte());
                self.text.push_str(if way.guard { WAY } else { "" });
                self.text.push_str("((");
                self.inner(*leaf);
                self.text.push_str(&format!(")?{}:{})", ending(condition.yes[0], true, way.guard), ending(condition.no[0], false, way.guard)));
                self.text.push_str(if way.guard { ")" } else { "" });
                at = leaf.end_byte();
            }
            self.raw(at, node.end_byte());
        } else {
            // The last copy of each condition in the text stands where the original did
            let mut uses = vec![0usize; leaves.len()];
            formula.uses(&mut uses, &mut |_, _| {});
            let mut at = node.start_byte();
            let mut paths = decision.paths.iter();
            self.text.push_str(if way.guard { WAY } else { "" });
            self.way(&formula, &leaves, &mut uses, &mut at, copy, &mut |w, outcome| {
                let hit = paths.next().expect("as many ways as planned").0;
                w.text.push_str(&ending(hit, outcome, way.guard));
            });
            self.text.push_str(if way.guard { ")" } else { "" });
            self.copy = copy;
            // Lines after the last condition, closing parentheses mostly
            self.lines(at, node.end_byte());
        }
        self.marks.push((start, self.text.len(), first));
    }

    fn lines(&mut self, start: usize, end: usize) {
        if !self.copy && start < end {
            let count = self.file.src[start..end].iter().filter(|b| **b == b'\n').count();
            for _ in 0..count {
                self.text.push('\n');
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn way(&mut self, formula: &Formula, leaves: &[Node], uses: &mut Vec<usize>, at: &mut usize, copy: bool, next: &mut dyn FnMut(&mut Self, bool)) {
        // Continuations share the bookkeeping, so it travels in cells
        let uses = std::cell::RefCell::new(uses);
        let at = std::cell::RefCell::new(at);
        self.walk(formula, leaves, &uses, &at, copy, next);
    }

    #[allow(clippy::type_complexity)]
    fn walk(
        &mut self, formula: &Formula, leaves: &[Node], uses: &std::cell::RefCell<&mut Vec<usize>>, at: &std::cell::RefCell<&mut usize>, copy: bool,
        next: &mut dyn FnMut(&mut Self, bool),
    ) {
        match formula {
            Formula::Leaf(i) => {
                let left = {
                    let mut uses = uses.borrow_mut();
                    uses[*i] -= 1;
                    uses[*i]
                };
                let leaf = leaves[*i];
                self.copy = copy || left > 0;
                if left == 0 {
                    let from = **at.borrow();
                    self.lines(from, leaf.start_byte());
                    **at.borrow_mut() = leaf.end_byte();
                }
                self.text.push_str("((");
                self.inner(leaf);
                self.text.push_str(")?");
                next(self, true);
                self.text.push(':');
                next(self, false);
                self.text.push(')');
            }
            Formula::Not(inner) => self.walk(inner, leaves, uses, at, copy, &mut |w, outcome| next(w, !outcome)),
            Formula::And(l, r) => self.walk(l, leaves, uses, at, copy, &mut |w, outcome| {
                if outcome { w.walk(r, leaves, uses, at, copy, next) } else { next(w, false) }
            }),
            Formula::Or(l, r) => self.walk(l, leaves, uses, at, copy, &mut |w, outcome| {
                if outcome { next(w, true) } else { w.walk(r, leaves, uses, at, copy, next) }
            }),
        }
    }
}

impl Formula {
    fn uses(&self, uses: &mut Vec<usize>, next: &mut dyn FnMut(&mut Vec<usize>, bool)) {
        match self {
            Formula::Leaf(i) => {
                uses[*i] += 1;
                next(uses, true);
                next(uses, false);
            }
            Formula::Not(inner) => inner.uses(uses, &mut |uses, outcome| next(uses, !outcome)),
            Formula::And(l, r) => l.uses(uses, &mut |uses, outcome| if outcome { r.uses(uses, next) } else { next(uses, false) }),
            Formula::Or(l, r) => l.uses(uses, &mut |uses, outcome| if outcome { next(uses, true) } else { r.uses(uses, next) }),
        }
    }
}
