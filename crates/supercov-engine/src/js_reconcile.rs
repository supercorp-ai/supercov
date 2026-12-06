//! The instrumented copy as the author's text with Supercov's code inserted.
//!
//! The instrumenter transforms an AST and, until this module, printed it again
//! with oxc's code generator: every byte of the copy was the printer's, and a
//! project's own coverage tools read the author's positions back through a
//! source map that knew where nodes started but rarely where they ended. Jest,
//! Vitest and c8 reported statements, branches and functions a column off, or
//! with no end, on code without a single probe nearby.
//!
//! Here the transformed AST is printed against the source instead. A node the
//! parser made from the author's text (its kind and span recorded before any
//! transformer ran) is copied from the source byte for byte, its changed
//! children spliced in at their own spans. A node Supercov made is printed on
//! one line, so no line moves, with the author's nodes inside it copied in
//! place. Every character the author wrote keeps its own position in the map;
//! what Supercov inserted maps to nothing.
//!
//! A shape this printer does not know is not guessed at: `reconcile` says so,
//! and the file is printed as before. Every result is also checked: the copy is
//! parsed again and must be the program the code generator prints.

// Fx: the maps are keyed by addresses and spans, which hashing for
// resistance to collisions only slowed (a fifth of the reconciler's time).
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use oxc_allocator::{Address, Allocator, GetAddress, UnstableAddress};
use oxc_ast::ast::*;
use oxc_ast::{AstKind, AstType};
use oxc_ast_visit::{Visit, VisitMut, walk_mut};
use oxc_codegen::{Codegen, CodegenOptions, CommentOptions, Context, Gen, GenExpr};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::precedence::Precedence;

/// A node as the parser made it from the author's text: its kind and span.
type NodeKey = (AstType, u32, u32);

/// Every node of the source before any transformer ran, with the nodes
/// directly under each: what is the author's, and what a transformer removed.
#[derive(Default)]
pub(crate) struct OriginalNodes {
    keys: HashSet<NodeKey>,
    children: HashMap<NodeKey, Vec<NodeKey>>,
    parents: HashMap<NodeKey, NodeKey>,
}

struct Recorder<'r> {
    nodes: &'r mut OriginalNodes,
    stack: Vec<NodeKey>,
}

impl<'a> Visit<'a> for Recorder<'_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        let span = kind.span();
        let key = (kind.ty(), span.start, span.end);
        self.nodes.keys.insert(key);
        if let Some(parent) = self.stack.last() {
            self.nodes.children.entry(*parent).or_default().push(key);
            self.nodes.parents.entry(key).or_insert(*parent);
        }
        self.stack.push(key);
    }

    fn leave_node(&mut self, _kind: AstKind<'a>) {
        self.stack.pop();
    }
}

/// What the parser made of the source, recorded before the transformers run.
pub(crate) fn record_original(program: &Program<'_>) -> OriginalNodes {
    // About one node to every four bytes of source: sized once, not grown.
    let expected = program.source_text.len() / 4;
    let mut nodes = OriginalNodes {
        keys: HashSet::with_capacity_and_hasher(expected, Default::default()),
        children: HashMap::with_capacity_and_hasher(expected, Default::default()),
        parents: HashMap::with_capacity_and_hasher(expected, Default::default()),
    };
    Recorder {
        nodes: &mut nodes,
        stack: Vec::new(),
    }
    .visit_program(program);
    nodes
}

/// A node of the transformed AST.
struct TreeNode<'a> {
    kind: AstKind<'a>,
    span: Span,
    /// The author's node, the first time it is met: a transformer that copied
    /// one (a compound assignment's target, read again by its probe) makes
    /// the second a copy of the author's text, which is Supercov's.
    original: bool,
    /// Where its children are listed in the tree's one list of them.
    children: Children,
    parent: Option<usize>,
}

/// A node's children: a run of the tree's list of every node's children, in
/// the order the walk met them.
#[derive(Clone, Copy, Default)]
struct Children {
    start: u32,
    len: u32,
}

impl Children {
    fn of(self, all: &[usize]) -> &[usize] {
        &all[self.start as usize..(self.start + self.len) as usize]
    }
}

/// Each node's children, listed in one run per parent: counted, then placed
/// in the order the walk met them.
fn list_children(nodes: &mut [TreeNode<'_>]) -> Vec<usize> {
    for index in 0..nodes.len() {
        if let Some(parent) = nodes[index].parent {
            nodes[parent].children.len += 1;
        }
    }
    let mut start = 0;
    for node in nodes.iter_mut() {
        node.children.start = start;
        start += node.children.len;
    }
    let mut placed = vec![0u32; nodes.len()];
    let mut all = vec![0; start as usize];
    for index in 0..nodes.len() {
        if let Some(parent) = nodes[index].parent {
            all[(nodes[parent].children.start + placed[parent]) as usize] = index;
            placed[parent] += 1;
        }
    }
    all
}

struct TreeBuilder<'a, 'o> {
    originals: &'o OriginalNodes,
    nodes: Vec<TreeNode<'a>>,
    stack: Vec<usize>,
}

impl<'a> Visit<'a> for TreeBuilder<'a, '_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        let span = kind.span();
        let key = (kind.ty(), span.start, span.end);
        let original = self.originals.keys.contains(&key);
        let index = self.nodes.len();
        self.nodes.push(TreeNode {
            kind,
            span,
            original,
            children: Children::default(),
            parent: self.stack.last().copied(),
        });
        self.stack.push(index);
    }

    fn leave_node(&mut self, _kind: AstKind<'a>) {
        self.stack.pop();
    }
}

/// An author's node a transformer copied (a compound assignment's target,
/// read again by its probe) is met more than once; the one still under the
/// author's own parent is the author's, any other a copy of its text, which is
/// Supercov's. Of several such, the one holding most of the author's nodes;
/// without such a parent, the first met.
fn keep_one_original_each(
    nodes: &mut [TreeNode<'_>],
    children: &[usize],
    originals: &OriginalNodes,
) {
    let key = |node: &TreeNode<'_>| (node.kind.ty(), node.span.start, node.span.end);
    // Where each of the author's nodes was first met; only one met again
    // gets a list.
    let mut first: HashMap<NodeKey, usize> =
        HashMap::with_capacity_and_hasher(originals.keys.len(), Default::default());
    let mut repeated: HashMap<NodeKey, Vec<usize>> = HashMap::default();
    for (index, node) in nodes.iter().enumerate() {
        if node.original {
            let node_key = key(node);
            match first.entry(node_key) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(index);
                }
                std::collections::hash_map::Entry::Occupied(entry) => repeated
                    .entry(node_key)
                    .or_insert_with(|| vec![*entry.get()])
                    .push(index),
            }
        }
    }
    // Outermost first, in source order: a group's choice clears `original`
    // on the copies it does not keep, which an inner group reads to find its
    // own parent. In a map's order the same file was printed one way on one
    // run and fell back to the code generator on the next.
    let mut groups: Vec<(NodeKey, Vec<usize>)> = repeated.into_iter().collect();
    groups.sort_by_key(|((_, start, end), indices)| (*start, std::cmp::Reverse(*end), indices[0]));
    for (node_key, indices) in groups {
        let parent_key = originals.parents.get(&node_key);
        let under_own_parent = |index: &usize| {
            let mut ancestor = nodes[*index].parent;
            while let Some(at) = ancestor {
                if nodes[at].original {
                    return Some(&key(&nodes[at])) == parent_key;
                }
                ancestor = nodes[at].parent;
            }
            parent_key.is_none()
        };
        // Two of the author's nodes at one place, both directly under the
        // author's own parent, are both the author's: a shorthand specifier's
        // name is its local and its exported name (`export { extra }`).
        let direct: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|index| {
                nodes[*index]
                    .parent
                    .is_some_and(|at| nodes[at].original && Some(&key(&nodes[at])) == parent_key)
            })
            .collect();
        // Of the others, the one holding most of the author's nodes: a
        // placeholder a transformer made with the author's span (a mutant's
        // function that is never called) holds Supercov's body, the author's
        // own still holds the author's.
        let authored = |index: usize| {
            let mut count = 0;
            let mut pending = vec![index];
            while let Some(at) = pending.pop() {
                count += usize::from(nodes[at].original);
                pending.extend(nodes[at].children.of(children).iter().copied());
            }
            count
        };
        let keep = if direct.len() > 1 {
            direct
        } else {
            let placed: Vec<usize> = indices.iter().copied().filter(under_own_parent).collect();
            let candidates = if placed.is_empty() { &indices } else { &placed };
            let mut best = candidates[0];
            for &index in &candidates[1..] {
                if authored(index) > authored(best) {
                    best = index;
                }
            }
            vec![best]
        };
        for index in indices {
            if !keep.contains(&index) {
                nodes[index].original = false;
            }
        }
    }
}

/// What the copy is made of, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// The author's text at this range of the source.
    Source(u32, u32),
    /// Supercov's text inside a statement of the author's or around one: a
    /// probe's wrapper, its parentheses, a block's braces.
    Inserted(String),
    /// Supercov's statements of their own: a probe, a temporary's
    /// declaration.
    Statement(String),
}

/// What a node prints as, in order: its own pieces, and each child's print
/// held whole as one item. A child's pieces are moved once, when the
/// program's are laid out, not again at every node above it.
#[derive(Debug, Default)]
struct Pieces(Vec<Item>);

#[derive(Debug)]
enum Item {
    Piece(Piece),
    Nested(Pieces),
}

impl Pieces {
    fn one(piece: Piece) -> Self {
        Pieces(vec![Item::Piece(piece)])
    }

    fn push(&mut self, piece: Piece) {
        self.0.push(Item::Piece(piece));
    }

    /// A child's print, after what is here.
    fn extend(&mut self, child: Pieces) {
        if !child.0.is_empty() {
            self.0.push(Item::Nested(child));
        }
    }

    fn insert_first(&mut self, piece: Piece) {
        self.0.insert(0, Item::Piece(piece));
    }

    /// The first piece, as laid out.
    fn first(&self) -> Option<&Piece> {
        self.0.iter().find_map(|item| match item {
            Item::Piece(piece) => Some(piece),
            Item::Nested(child) => child.first(),
        })
    }

    /// Whether, laid out, this is the one piece given.
    fn is_only(&self, piece: &Piece) -> bool {
        match self.0.as_slice() {
            [Item::Piece(only)] => only == piece,
            [Item::Nested(child)] => child.is_only(piece),
            _ => false,
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn lay_out(self, out: &mut Vec<Piece>) {
        for item in self.0 {
            match item {
                Item::Piece(piece) => out.push(piece),
                Item::Nested(child) => child.lay_out(out),
            }
        }
    }
}

/// A space where Supercov's text meets the author's and the two would run
/// into one token: a word into a word (`delete[1]` whose operand Supercov
/// replaced: `delete __scOS16(…)`), `+` into `+`, `-` into `-`.
fn separate_tokens(source: &str, pieces: Vec<Piece>) -> Vec<Piece> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || !c.is_ascii();
    let joins = |left: char, right: char| {
        (word(left) && word(right))
            || (left == '+' && right == '+')
            || (left == '-' && right == '-')
    };
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    let mut last: Option<(char, bool)> = None;
    for piece in pieces {
        let piece_text = match &piece {
            Piece::Source(start, end) => &source[*start as usize..*end as usize],
            Piece::Inserted(text) | Piece::Statement(text) => text.as_str(),
        };
        let inserted = !matches!(piece, Piece::Source(..));
        if let (Some((left, left_inserted)), Some(right)) = (last, piece_text.chars().next())
            && (left_inserted || inserted)
            && joins(left, right)
        {
            out.push(Piece::Inserted(" ".into()));
        }
        if let Some(c) = piece_text.chars().next_back() {
            last = Some((c, inserted));
        }
        out.push(piece);
    }
    out
}

/// Why a file is printed by the code generator instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unsupported(pub String);

struct Printer<'a, 'o> {
    source: &'a str,
    originals: &'o OriginalNodes,
    nodes: Vec<TreeNode<'a>>,
    /// Every node's children, a run for each (see `Children`).
    children: Vec<usize>,
    by_address: HashMap<Address, usize>,
    /// Per node, where the first of the author's nodes under it starts.
    earliest: Vec<Option<u32>>,
    /// Per node, whether it and everything under it is the author's as
    /// written: its copy is its own text, without a look at each node in it.
    clean: Vec<bool>,
}

/// An edit to an author's node, at a range of its text.
struct Edit {
    start: u32,
    end: u32,
    order: usize,
    pieces: Pieces,
}

/// One of Supercov's top-level statements, printed as the reconciler prints
/// it.
pub(crate) fn print_statement(statement: &Statement<'_>) -> Option<String> {
    let ctx = Context::default();
    let mut text = match statement {
        Statement::ExpressionStatement(node) => printed(|p| node.print(p, ctx)),
        Statement::VariableDeclaration(node) => printed(|p| {
            node.print(p, ctx);
            p.print_str(";");
        }),
        Statement::ImportDeclaration(node) => printed(|p| node.print(p, ctx)),
        Statement::BlockStatement(node) => printed(|p| node.print(p, ctx)),
        Statement::IfStatement(node) => printed(|p| node.print(p, ctx)),
        _ => return None,
    };
    if !text.ends_with(';') && !text.ends_with('}') {
        text.push(';');
    }
    Some(text)
}

/// Any statement of Supercov's, as the reconciler prints it.
pub(crate) fn print_any_statement(statement: &Statement<'_>) -> String {
    printed(|p| statement.print(p, Context::default()))
}

/// A list item's range with the comma that separates it from the next
/// item (and the space after that comma), or from the item before it.
pub(crate) fn with_separator(source: &str, start: u32, end: u32) -> (u32, u32) {
    let bytes = source.as_bytes();
    let mut after = end as usize;
    while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
        after += 1;
    }
    if bytes.get(after) == Some(&b',') {
        let mut through = after + 1;
        while bytes.get(through).is_some_and(u8::is_ascii_whitespace) {
            through += 1;
        }
        return (start, through as u32);
    }
    let mut before = start as usize;
    while before > 0 && bytes[before - 1].is_ascii_whitespace() {
        before -= 1;
    }
    if before > 0 && bytes[before - 1] == b',' {
        return (before as u32 - 1, end);
    }
    (start, end)
}

/// A call's type arguments, as the reconciler prints them.
pub(crate) fn print_type_arguments(arguments: &TSTypeParameterInstantiation<'_>) -> String {
    printed(|p| arguments.print(p, Context::default()))
}

/// A string literal of Supercov's, as the reconciler prints it.
pub(crate) fn print_string(value: &str) -> String {
    let allocator = Allocator::default();
    let ast = oxc_ast::AstBuilder::new(&allocator);
    let literal = ast.string_literal(Span::default(), ast.str(value), None);
    printed(|p| literal.print(p, Context::default()))
}

/// An expression of Supercov's with none of the author's nodes in it, as
/// the reconciler prints it on its own.
pub(crate) fn print_expression(expression: &Expression<'_>) -> String {
    printed(|p| expression.print_expr(p, Precedence::Lowest, Context::default()))
}

/// A type annotation of Supercov's (`: string`) as the copy prints it.
pub(crate) fn print_type_annotation(annotation: &TSTypeAnnotation<'_>) -> String {
    format!(
        ":{}",
        printed(|p| annotation.type_annotation.print(p, Context::default()))
    )
}

fn printed(print: impl FnOnce(&mut Codegen)) -> String {
    let options = CodegenOptions {
        minify: true,
        comments: CommentOptions::disabled(),
        ..CodegenOptions::default()
    };
    let mut codegen = Codegen::new().with_options(options);
    print(&mut codegen);
    codegen.into_source_text()
}

impl<'a> Printer<'a, '_> {
    fn node_of(&self, address: Address) -> Result<usize, Unsupported> {
        self.by_address
            .get(&address)
            .copied()
            .ok_or_else(|| Unsupported("a node the walk did not visit".into()))
    }

    /// Whether the node is the author's, unchanged, with each of the author's
    /// children it had still under it and each of its children clean: its
    /// copy would splice nothing into its text.
    fn is_clean(&self, index: usize, clean: &[bool]) -> bool {
        let node = &self.nodes[index];
        if !node.original
            || !node
                .children
                .of(&self.children)
                .iter()
                .all(|child| clean[*child])
        {
            return false;
        }
        let key = (node.kind.ty(), node.span.start, node.span.end);
        let had = self
            .originals
            .children
            .get(&key)
            .map_or(&[][..], Vec::as_slice);
        had.len() == node.children.of(&self.children).len()
            && node.children.of(&self.children).iter().all(|child| {
                let child = &self.nodes[*child];
                had.contains(&(child.kind.ty(), child.span.start, child.span.end))
            })
            && !self.shape_changed(index)
    }

    /// Whether any of the author's nodes is under this one.
    fn holds_original(&self, index: usize) -> bool {
        self.earliest[index].is_some()
    }

    /// Where the first of the author's nodes under this one starts.
    fn earliest_start(&self, index: usize) -> Option<u32> {
        self.earliest[index]
    }

    /// The author's nodes nearest under this one, and the range they span.
    fn original_range(&self, index: usize) -> Option<(u32, u32)> {
        let mut range: Option<(u32, u32)> = None;
        for child in self.nodes[index].children.of(&self.children) {
            let found = if self.nodes[*child].original {
                Some((self.nodes[*child].span.start, self.nodes[*child].span.end))
            } else {
                self.original_range(*child)
            };
            if let Some((start, end)) = found {
                range = Some(range.map_or((start, end), |(s, e)| (s.min(start), e.max(end))));
            }
        }
        range
    }

    fn nearest_originals(&self, index: usize, into: &mut HashSet<NodeKey>) {
        for child in self.nodes[index].children.of(&self.children) {
            let node = &self.nodes[*child];
            if node.original {
                into.insert((node.kind.ty(), node.span.start, node.span.end));
            } else {
                self.nearest_originals(*child, into);
            }
        }
    }

    fn emit(&self, index: usize) -> Result<Pieces, Unsupported> {
        if self.clean[index] {
            let span = self.nodes[index].span;
            return Ok(Pieces::one(Piece::Source(span.start, span.end)));
        }
        if self.nodes[index].original && !self.shape_changed(index) {
            self.copy(index)
        } else {
            self.generate(index)
        }
    }

    /// An author's node whose own text no longer says what it is: an arrow
    /// whose expression body a probe turned into a block, a list (arguments,
    /// elements) Supercov added an item to or took one from, which its text
    /// has no place or comma for, a chain whose inside Supercov rewrote.
    fn shape_changed(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        let changed = match node.kind {
            // An arrow's expression body a probe turned into a block.
            AstKind::FunctionBody(_) => {
                node.parent.is_some_and(|parent| matches!(self.nodes[parent].kind, AstKind::ArrowFunctionExpression(arrow) if !arrow.expression))
                    && !self.source[node.span.start as usize..].starts_with('{')
            }
            // A specifier Supercov renamed (`{ launch }` to `{ launch as
            // __supercovRawlaunch1 }`) is printed as a whole.
            AstKind::ImportSpecifier(_) => node.children.of(&self.children).iter().any(|child| {
                !self.nodes[*child].original || self.own_token_changed(*child)
            }),
            AstKind::CallExpression(_) | AstKind::NewExpression(_) | AstKind::ArrayExpression(_) => {
                let key = (node.kind.ty(), node.span.start, node.span.end);
                let mut present = HashSet::default();
                self.nearest_originals(index, &mut present);
                let removed = self
                    .originals
                    .children
                    .get(&key)
                    .is_some_and(|children| children.iter().any(|child| !present.contains(child)));
                removed
                    || node
                        .children.of(&self.children)
                        .iter()
                        .any(|child| !self.nodes[*child].original && self.original_range(*child).is_none())
            }
            AstKind::ChainExpression(_) => {
                node.children.of(&self.children).iter().any(|child| !self.nodes[*child].original)
            }
            // A template whose text Supercov changed; an expression in it is
            // spliced in at its own span.
            AstKind::TemplateLiteral(_) => node.children.of(&self.children).iter().any(|child| {
                matches!(self.nodes[*child].kind, AstKind::TemplateElement(_)) && !self.nodes[*child].original
            }),
            _ => false,
        };
        changed
            || self.optional_flag_changed(index)
            || self.own_token_changed(index)
            || node.children.of(&self.children).iter().any(|child| {
                // Supercov moved an author's node out from under its parent
                // (a method probe takes the call's arguments with its receiver).
                !self.nodes[*child].original
                    && self
                        .original_range(*child)
                        .is_some_and(|(start, end)| start < node.span.start || end > node.span.end)
            })
    }

    /// An operator or a literal a mutant changed in place: the node is the
    /// author's, its own token no longer what the author wrote.
    fn own_token_changed(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        let text = |span: Span| &self.source[span.start as usize..span.end as usize];
        // The text between two of the author's operands; an operand of
        // Supercov's is spliced in by an edit, and the operator is not judged.
        let between = |from: Span, to: Span| {
            if from.end > to.start || from.is_empty() || to.is_empty() {
                return None;
            }
            Some(
                self.source[from.end as usize..to.start as usize]
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '(' && *c != ')')
                    .collect::<String>(),
            )
        };
        let differs =
            |text: Option<String>, operator: &str| text.is_some_and(|text| text != operator);
        match node.kind {
            AstKind::BinaryExpression(binary) => differs(
                between(binary.left.span(), binary.right.span()),
                binary.operator.as_str(),
            ),
            AstKind::LogicalExpression(logical) => differs(
                between(logical.left.span(), logical.right.span()),
                logical.operator.as_str(),
            ),
            AstKind::AssignmentExpression(assignment) => differs(
                between(assignment.left.span(), assignment.right.span()),
                assignment.operator.as_str(),
            ),
            AstKind::UnaryExpression(unary) => {
                !text(node.span).starts_with(unary.operator.as_str())
            }
            AstKind::UpdateExpression(update) => {
                !text(node.span).contains(update.operator.as_str())
            }
            AstKind::StringLiteral(literal) => literal
                .raw
                .is_none_or(|raw| raw.as_str() != text(node.span)),
            AstKind::NumericLiteral(literal) => literal
                .raw
                .is_none_or(|raw| raw.as_str() != text(node.span)),
            AstKind::BigIntLiteral(literal) => literal
                .raw
                .is_none_or(|raw| raw.as_str() != text(node.span)),
            AstKind::BooleanLiteral(literal) => {
                text(node.span) != if literal.value { "true" } else { "false" }
            }
            AstKind::RegExpLiteral(literal) => literal
                .raw
                .is_none_or(|raw| raw.as_str() != text(node.span)),
            // A name Supercov changed where the author's stood.
            AstKind::BindingIdentifier(identifier) => identifier.name != text(node.span),
            AstKind::IdentifierReference(identifier) => identifier.name != text(node.span),
            AstKind::IdentifierName(identifier) => identifier.name != text(node.span),
            _ => false,
        }
    }

    /// A member access or call whose `?.` its text has and its node no longer
    /// does, or the other way: an optional chain Supercov spelled out.
    fn optional_flag_changed(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        let between = |from: u32, to: u32| {
            self.source
                .get(from as usize..to as usize)
                .is_some_and(|text| text.contains("?."))
        };
        match node.kind {
            AstKind::StaticMemberExpression(member) => {
                member.optional != between(member.object.span().end, member.property.span.start)
            }
            AstKind::ComputedMemberExpression(member) => {
                member.optional != between(member.object.span().end, member.expression.span().start)
            }
            AstKind::CallExpression(call) => {
                let to = call
                    .arguments
                    .first()
                    .map_or(node.span.end, |argument| argument.span().start);
                call.optional != between(call.callee.span().end, to)
            }
            _ => false,
        }
    }

    /// The author's node, its text copied with its changed children spliced in.
    fn copy(&self, index: usize) -> Result<Pieces, Unsupported> {
        let node = &self.nodes[index];
        let (start, end) = (node.span.start, node.span.end);
        let mut edits: Vec<Edit> = Vec::new();
        let mut pending: Vec<(usize, Pieces)> = Vec::new();
        let mut present = HashSet::default();
        self.nearest_originals(index, &mut present);
        let mut previous_unterminated: Option<u32> = None;
        // Where the last of the author's children before this one ends: a
        // type Supercov gave a binding or a call goes right after it.
        let mut previous_end: Option<u32> = None;
        for (order, child) in node.children.of(&self.children).iter().enumerate() {
            let child_node = &self.nodes[*child];
            // An author's node starts where its first text does: a class's
            // decorators come before `export` (`@decorate export class C`),
            // outside the declaration's own span.
            let leading = if child_node.original {
                // The parent whose own text holds them takes them in.
                self.earliest_start(*child)
                    .filter(|start| *start < child_node.span.start && *start >= node.span.start)
            } else {
                None
            };
            let range = if child_node.original {
                Some((
                    leading.unwrap_or(child_node.span.start),
                    child_node.span.end,
                ))
            } else {
                // Supercov's node whose author's code is inside one of the
                // author's siblings, which keeps it: a name a wrapper imports
                // again (`import { sharedLoader as __original }` beside the
                // author's `export { sharedLoader as loader, extra }`). Its
                // copy of that text is Supercov's, and it goes in as a
                // statement of its own.
                self.original_range(*child).filter(|(start, end)| {
                    !node.children.of(&self.children).iter().any(|sibling| {
                        sibling != child
                            && self.nodes[*sibling].original
                            && self.nodes[*sibling].span.start <= *start
                            && *end <= self.nodes[*sibling].span.end
                    })
                })
            };
            let mut pieces = self.emit(*child)?;
            if let Some(start) = leading {
                pieces.insert_first(Piece::Source(start, child_node.span.start));
            }
            // Supercov's text first: a statement of Supercov's, or one it
            // wrapped around the author's code (`(_optionalCall=0, …)`), which
            // would read as a continuation of a statement without its `;`.
            // Only between statements: a `for`'s declaration has no `;` of
            // its own to be missing.
            let statements = matches!(
                node.kind,
                AstKind::Program(_)
                    | AstKind::BlockStatement(_)
                    | AstKind::FunctionBody(_)
                    | AstKind::StaticBlock(_)
                    | AstKind::SwitchCase(_)
            );
            let opens_with_ours = range.is_none()
                || (statements
                    && matches!(
                        pieces.first(),
                        Some(Piece::Inserted(_) | Piece::Statement(_))
                    ));
            if opens_with_ours && let Some(after) = previous_unterminated.take() {
                // The author's statement before ends where Supercov's begins.
                edits.push(Edit {
                    start: after,
                    end: after,
                    order,
                    pieces: Pieces::one(Piece::Inserted(";".into())),
                });
            }
            if child_node.original && self.unterminated(*child) {
                previous_unterminated = Some(child_node.span.end);
            } else if range.is_some() {
                previous_unterminated = None;
            }
            let follows_previous = matches!(
                child_node.kind,
                AstKind::TSTypeAnnotation(_) | AstKind::TSTypeParameterInstantiation(_)
            );
            if range.is_none()
                && follows_previous
                && let Some(after) = previous_end
            {
                // `retries = 2` typed by Supercov: `retries: number = …`,
                // the annotation after the name, not before the default.
                edits.push(Edit {
                    start: after,
                    end: after,
                    order,
                    pieces,
                });
                continue;
            }
            match range {
                Some((s, e)) => {
                    previous_end = Some(e);
                    for (pending_order, pending_pieces) in pending.drain(..) {
                        edits.push(Edit {
                            start: s,
                            end: s,
                            order: pending_order,
                            pieces: pending_pieces,
                        });
                    }
                    let unchanged =
                        pieces.is_only(&Piece::Source(s, e)) || (s == e && pieces.is_empty());
                    if !unchanged {
                        edits.push(Edit {
                            start: s,
                            end: e,
                            order,
                            pieces,
                        });
                    }
                }
                None => {
                    // A `finally` Supercov added to the author's `try`.
                    let finalizer = matches!(node.kind, AstKind::TryStatement(statement)
                        if statement.finalizer.as_ref().is_some_and(|block| block.unstable_address() == child_node.kind.address()));
                    let pieces = if finalizer {
                        let mut keyword = Pieces::one(Piece::Inserted("finally".into()));
                        keyword.extend(pieces);
                        keyword
                    } else {
                        pieces
                    };
                    pending.push((order, pieces));
                }
            }
        }
        if !pending.is_empty() {
            // After the last of the author's children: before a block's `}`.
            let block_like = matches!(
                node.kind,
                AstKind::BlockStatement(_)
                    | AstKind::FunctionBody(_)
                    | AstKind::StaticBlock(_)
                    | AstKind::ClassBody(_)
            );
            let tail = if block_like
                && end > start
                && self.source.as_bytes().get(end as usize - 1) == Some(&b'}')
            {
                end - 1
            } else {
                end
            };
            for (pending_order, pending_pieces) in pending.drain(..) {
                edits.push(Edit {
                    start: tail,
                    end: tail,
                    order: pending_order,
                    pieces: pending_pieces,
                });
            }
        }
        let key = (node.kind.ty(), start, end);
        if let Some(children) = self.originals.children.get(&key) {
            for removed in children.iter().filter(|child| !present.contains(child)) {
                // An author's child the transformers did not keep is gone
                // from the program (a type-only import, the `export` around a
                // handler that is now exported by a wrapper), all but what is
                // still there of it: its own nodes kept, or what an edit puts
                // in their place.
                if self.is_inside_kept(index, removed) {
                    continue;
                }
                // One of several specifiers goes with its comma: the one after
                // it, or the one before it where it was the last.
                let removed = &if matches!(
                    removed.0,
                    AstType::ExportSpecifier | AstType::ImportSpecifier
                ) {
                    self.with_separator(*removed)
                } else {
                    *removed
                };
                let mut kept: Vec<(u32, u32)> = present
                    .iter()
                    .filter(|(_, s, e)| removed.1 <= *s && *e <= removed.2)
                    .map(|(_, s, e)| (*s, *e))
                    .chain(
                        edits
                            .iter()
                            .filter(|edit| {
                                edit.end > edit.start
                                    && removed.1 <= edit.start
                                    && edit.end <= removed.2
                            })
                            .map(|edit| (edit.start, edit.end)),
                    )
                    .collect();
                kept.sort_unstable();
                let mut from = removed.1;
                for (s, e) in kept {
                    if s > from {
                        edits.push(Edit {
                            start: from,
                            end: s,
                            order: usize::MAX,
                            pieces: Pieces::default(),
                        });
                    }
                    from = from.max(e);
                }
                if from < removed.2 {
                    edits.push(Edit {
                        start: from,
                        end: removed.2,
                        order: usize::MAX,
                        pieces: Pieces::default(),
                    });
                }
            }
        }
        edits.sort_by_key(|edit| (edit.start, edit.end > edit.start, edit.order));
        let mut pieces = Pieces::default();
        let mut cursor = start;
        for edit in edits {
            if edit.start < cursor || edit.end > end {
                let children = node
                    .children
                    .of(&self.children)
                    .iter()
                    .map(|child| {
                        format!(
                            "{:?}{:?}{}",
                            self.nodes[*child].kind.ty(),
                            self.nodes[*child].span,
                            self.nodes[*child].original
                        )
                    })
                    .collect::<Vec<_>>();
                return Err(Unsupported(format!(
                    "overlapping edits in {:?} at {}..{} (from {cursor}, to {end}) {children:?}",
                    node.kind.ty(),
                    edit.start,
                    edit.end
                )));
            }
            if edit.start > cursor {
                pieces.push(Piece::Source(cursor, edit.start));
            }
            pieces.extend(edit.pieces);
            cursor = edit.end;
        }
        if cursor < end {
            pieces.push(Piece::Source(cursor, end));
        }
        Ok(pieces)
    }

    /// A list item's range with the comma that separates it from the next
    /// item (and the space after that comma), or from the item before it.
    fn with_separator(&self, (kind, start, end): NodeKey) -> NodeKey {
        let (start, end) = with_separator(self.source, start, end);
        (kind, start, end)
    }

    /// Whether an author's child missing from the nearest originals still
    /// lies inside one of them (it is then that node's business).
    fn is_inside_kept(&self, index: usize, removed: &NodeKey) -> bool {
        let mut present = HashSet::default();
        self.nearest_originals(index, &mut present);
        present.iter().any(|(_, start, end)| {
            *start <= removed.1 && removed.2 <= *end && (start, end) != (&removed.1, &removed.2)
        })
    }

    /// Supercov's node: printed on one line, the author's nodes in it copied.
    fn generate(&self, index: usize) -> Result<Pieces, Unsupported> {
        let node = &self.nodes[index];
        if !self.holds_original(index) {
            let text = self.print_pure(node.kind)?;
            return Ok(Pieces::one(if Self::is_statement(node.kind) {
                Piece::Statement(text)
            } else {
                Piece::Inserted(text)
            }));
        }
        let mut out = Pieces::default();
        let lit = |out: &mut Pieces, text: &str| out.push(Piece::Inserted(text.to_string()));
        match node.kind {
            AstKind::ExpressionStatement(statement) => {
                out.extend(self.expression(&statement.expression, false)?);
                lit(&mut out, ";");
            }
            AstKind::SequenceExpression(sequence) => {
                lit(&mut out, "(");
                for (position, expression) in sequence.expressions.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    out.extend(self.expression(expression, false)?);
                }
                lit(&mut out, ")");
            }
            AstKind::AssignmentExpression(assignment) => {
                lit(&mut out, "(");
                out.extend(self.target(&assignment.left)?);
                // `x! =` written `x!=` reads as `x != `.
                if matches!(assignment.left, AssignmentTarget::TSNonNullExpression(_)) {
                    lit(&mut out, " ");
                }
                let operator = assignment.operator.as_str();
                let left = self.node_of(assignment.left.address())?;
                let right = self.node_of(assignment.right.address())?;
                match self.operator_between(left, right, operator) {
                    Some(piece) => out.push(piece),
                    None => lit(&mut out, operator),
                }
                out.extend(self.expression(&assignment.right, false)?);
                lit(&mut out, ")");
            }
            AstKind::LogicalExpression(logical) => {
                lit(&mut out, "(");
                out.extend(self.expression(&logical.left, true)?);
                lit(&mut out, logical.operator.as_str());
                out.extend(self.expression(&logical.right, true)?);
                lit(&mut out, ")");
            }
            AstKind::BinaryExpression(binary) => {
                lit(&mut out, "(");
                out.extend(self.expression(&binary.left, true)?);
                lit(&mut out, &format!(" {} ", binary.operator.as_str()));
                out.extend(self.expression(&binary.right, true)?);
                lit(&mut out, ")");
            }
            AstKind::UnaryExpression(unary) => {
                lit(&mut out, "(");
                lit(&mut out, unary.operator.as_str());
                if unary.operator.is_keyword() {
                    lit(&mut out, " ");
                }
                out.extend(self.expression(&unary.argument, true)?);
                lit(&mut out, ")");
            }
            // A mutant's `--` for the author's `++`, around the author's
            // operand.
            AstKind::UpdateExpression(update) => {
                lit(&mut out, "(");
                if update.prefix {
                    lit(&mut out, update.operator.as_str());
                }
                out.extend(self.emit(self.node_of(update.argument.address())?)?);
                if !update.prefix {
                    lit(&mut out, update.operator.as_str());
                }
                lit(&mut out, ")");
            }
            AstKind::ParenthesizedExpression(parenthesized) => {
                lit(&mut out, "(");
                out.extend(self.expression(&parenthesized.expression, false)?);
                lit(&mut out, ")");
            }
            AstKind::ConditionalExpression(conditional) => {
                lit(&mut out, "(");
                out.extend(self.expression(&conditional.test, true)?);
                lit(&mut out, "?");
                out.extend(self.expression(&conditional.consequent, false)?);
                lit(&mut out, ":");
                out.extend(self.expression(&conditional.alternate, false)?);
                lit(&mut out, ")");
            }
            AstKind::CallExpression(call) => {
                out.extend(self.expression(&call.callee, true)?);
                if let Some(arguments) = &call.type_arguments {
                    lit(
                        &mut out,
                        &printed(|p| arguments.print(p, Context::default())),
                    );
                }
                // An author's call keeps its own `(` (or `?.(`) where its
                // source has it: V8's range for an optional call's arguments
                // starts there, and maps to the author's.
                let open = if call.optional { "?.(" } else { "(" };
                // After the author's callee, or the author's code inside a
                // callee Supercov wrapped (`(_optionalCall = 1, a)?.(`).
                let callee = self.node_of(call.callee.address())?;
                let callee_end = if self.nodes[callee].original {
                    Some(self.nodes[callee].span.end)
                } else {
                    self.original_range(callee).map(|(_, end)| end)
                };
                let own_open = callee_end.and_then(|after| self.own_text(index, after, open));
                let opened_own = own_open.is_some();
                match own_open {
                    Some(own) => out.push(own),
                    None => lit(&mut out, open),
                }
                for (position, argument) in call.arguments.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    match argument {
                        Argument::SpreadElement(spread) => {
                            lit(&mut out, "...");
                            out.extend(self.expression(&spread.argument, false)?);
                        }
                        argument => out.extend(self.expression(argument.to_expression(), false)?),
                    }
                }
                // And its own `)`, where V8's range for its arguments ends:
                // the last of its text, copied where its `(` was, so the two
                // stay a pair (`(_optionalCall=1, a)?.(…)` copies neither).
                let end = node.span.end;
                let own_close = opened_own
                    && end > node.span.start
                    && self.source.as_bytes().get(end as usize - 1) == Some(&b')');
                if own_close {
                    out.push(Piece::Source(end - 1, end));
                } else {
                    lit(&mut out, ")");
                }
            }
            AstKind::NewExpression(call) => {
                lit(&mut out, "new ");
                out.extend(self.expression(&call.callee, true)?);
                lit(&mut out, "(");
                for (position, argument) in call.arguments.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    match argument {
                        Argument::SpreadElement(spread) => {
                            lit(&mut out, "...");
                            out.extend(self.expression(&spread.argument, false)?);
                        }
                        argument => out.extend(self.expression(argument.to_expression(), false)?),
                    }
                }
                lit(&mut out, ")");
            }
            AstKind::ArrayExpression(array) => {
                lit(&mut out, "[");
                for (position, element) in array.elements.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    match element {
                        ArrayExpressionElement::SpreadElement(spread) => {
                            lit(&mut out, "...");
                            out.extend(self.expression(&spread.argument, false)?);
                        }
                        ArrayExpressionElement::Elision(_) => {}
                        element => out.extend(self.expression(element.to_expression(), false)?),
                    }
                }
                if matches!(
                    array.elements.last(),
                    Some(ArrayExpressionElement::Elision(_))
                ) {
                    lit(&mut out, ",");
                }
                lit(&mut out, "]");
            }
            AstKind::ChainExpression(chain) => {
                out.extend(self.emit(self.node_of(chain.expression.address())?)?);
            }
            AstKind::ArrowFunctionExpression(arrow) => {
                lit(&mut out, "(");
                if arrow.r#async {
                    lit(&mut out, "async ");
                }
                out.extend(self.emit(self.node_of(arrow.params.unstable_address())?)?);
                lit(&mut out, "=>");
                if arrow.expression
                    && let Some(Statement::ExpressionStatement(statement)) =
                        arrow.body.statements.first()
                {
                    let body = self.expression(&statement.expression, false)?;
                    let object = matches!(
                        statement.expression.without_parentheses(),
                        Expression::ObjectExpression(_)
                    );
                    if object {
                        lit(&mut out, "(");
                    }
                    out.extend(body);
                    if object {
                        lit(&mut out, ")");
                    }
                } else {
                    out.extend(self.emit(self.node_of(arrow.body.unstable_address())?)?);
                }
                lit(&mut out, ")");
            }
            AstKind::FormalParameters(parameters) => {
                lit(&mut out, "(");
                for (position, item) in parameters.items.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    out.extend(self.emit(self.node_of(item.unstable_address())?)?);
                }
                if let Some(rest) = &parameters.rest {
                    if !parameters.items.is_empty() {
                        lit(&mut out, ",");
                    }
                    out.extend(self.emit(self.node_of(rest.unstable_address())?)?);
                }
                lit(&mut out, ")");
            }
            AstKind::TemplateLiteral(template) => {
                lit(&mut out, "`");
                for (position, quasi) in template.quasis.iter().enumerate() {
                    lit(&mut out, quasi.value.raw.as_str());
                    if let Some(expression) = template.expressions.get(position) {
                        lit(&mut out, "${");
                        out.extend(self.expression(expression, false)?);
                        lit(&mut out, "}");
                    }
                }
                lit(&mut out, "`");
            }
            AstKind::BlockStatement(block) => {
                lit(&mut out, "{");
                for statement in &block.body {
                    out.extend(self.statement(statement)?);
                }
                lit(&mut out, "}");
            }
            // An arrow's expression body is the expression, not a block:
            // `() => x` with a body Supercov made again still returns `x`.
            AstKind::FunctionBody(body)
                if node.parent.is_some_and(|parent| {
                    matches!(self.nodes[parent].kind, AstKind::ArrowFunctionExpression(arrow) if arrow.expression)
                }) =>
            {
                let Some(Statement::ExpressionStatement(statement)) = body.statements.first() else {
                    return Err(Unsupported("an expression body without its expression".into()));
                };
                let object = matches!(
                    statement.expression.without_parentheses(),
                    Expression::ObjectExpression(_)
                );
                if object {
                    lit(&mut out, "(");
                }
                out.extend(self.expression(&statement.expression, false)?);
                if object {
                    lit(&mut out, ")");
                }
            }
            AstKind::FunctionBody(body) => {
                lit(&mut out, "{");
                for statement in &body.statements {
                    out.extend(self.statement(statement)?);
                }
                lit(&mut out, "}");
            }
            AstKind::ReturnStatement(statement) => {
                lit(&mut out, "return");
                if let Some(argument) = &statement.argument {
                    lit(&mut out, " ");
                    out.extend(self.expression(argument, false)?);
                }
                lit(&mut out, ";");
            }
            AstKind::IfStatement(statement) => {
                lit(&mut out, "if(");
                out.extend(self.expression(&statement.test, false)?);
                lit(&mut out, ")");
                out.extend(self.statement(&statement.consequent)?);
                if let Some(alternate) = &statement.alternate {
                    lit(&mut out, "else ");
                    out.extend(self.statement(alternate)?);
                }
            }
            AstKind::TryStatement(statement) => {
                lit(&mut out, "try");
                out.extend(self.emit(self.node_of(statement.block.address())?)?);
                if let Some(handler) = &statement.handler {
                    out.extend(self.emit(self.node_of(handler.address())?)?);
                }
                if let Some(finalizer) = &statement.finalizer {
                    lit(&mut out, "finally");
                    out.extend(self.emit(self.node_of(finalizer.address())?)?);
                }
            }
            AstKind::StaticMemberExpression(member) => {
                out.extend(self.member_object(&member.object)?);
                lit(&mut out, if member.optional { "?." } else { "." });
                lit(&mut out, member.property.name.as_str());
            }
            AstKind::ComputedMemberExpression(member) => {
                out.extend(self.member_object(&member.object)?);
                lit(&mut out, if member.optional { "?.[" } else { "[" });
                out.extend(self.expression(&member.expression, false)?);
                lit(&mut out, "]");
            }
            AstKind::TSAsExpression(cast) => {
                lit(&mut out, "(");
                out.extend(self.expression(&cast.expression, true)?);
                lit(&mut out, " as ");
                lit(
                    &mut out,
                    &printed(|p| cast.type_annotation.print(p, Context::default())),
                );
                lit(&mut out, ")");
            }
            AstKind::TSSatisfiesExpression(cast) => {
                lit(&mut out, "(");
                out.extend(self.expression(&cast.expression, true)?);
                lit(&mut out, " satisfies ");
                lit(
                    &mut out,
                    &printed(|p| cast.type_annotation.print(p, Context::default())),
                );
                lit(&mut out, ")");
            }
            AstKind::TSNonNullExpression(assertion) => {
                out.extend(self.member_object(&assertion.expression)?);
                lit(&mut out, "!");
            }
            AstKind::ObjectExpression(object) => {
                lit(&mut out, "({");
                for (position, property) in object.properties.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    match property {
                        ObjectPropertyKind::ObjectProperty(property) => {
                            out.extend(self.emit(self.node_of(property.unstable_address())?)?);
                        }
                        ObjectPropertyKind::SpreadProperty(spread) => {
                            lit(&mut out, "...");
                            out.extend(self.expression(&spread.argument, false)?);
                        }
                    }
                }
                lit(&mut out, "})");
            }
            AstKind::ObjectProperty(property) => {
                match property.kind {
                    PropertyKind::Get => lit(&mut out, "get "),
                    PropertyKind::Set => lit(&mut out, "set "),
                    PropertyKind::Init => {}
                }
                if property.computed {
                    lit(&mut out, "[");
                }
                match &property.key {
                    // A key is never a template: the minifying printer would
                    // pick backticks for a string of Supercov's.
                    PropertyKey::StringLiteral(key)
                        if !self.nodes[self.node_of(property.key.address())?].original =>
                    {
                        lit(
                            &mut out,
                            &serde_json::to_string(key.value.as_str())
                                .expect("a string serializes"),
                        );
                    }
                    key => out.extend(self.emit(self.node_of(key.address())?)?),
                }
                if property.computed {
                    lit(&mut out, "]");
                }
                if property.method || property.kind != PropertyKind::Init {
                    // The function's own text starts at its parameters.
                    out.extend(self.expression(&property.value, false)?);
                } else if !property.shorthand {
                    lit(&mut out, ":");
                    out.extend(self.expression(&property.value, false)?);
                }
            }
            AstKind::ImportSpecifier(specifier) => {
                if specifier.import_kind.is_type() {
                    lit(&mut out, "type ");
                }
                // The imported name as the author wrote it.
                let imported = specifier.imported.span();
                out.push(Piece::Source(imported.start, imported.end));
                lit(&mut out, " as ");
                out.extend(self.emit(self.node_of(specifier.local.unstable_address())?)?);
            }
            // An annotation Supercov made of the author's type: the type
            // a default parameter is asserted to (`e = 'x' as E` → `e: E`).
            AstKind::TSTypeAnnotation(annotation) => {
                lit(&mut out, ":");
                out.extend(self.emit(self.node_of(annotation.type_annotation.address())?)?);
            }
            // A type Supercov named again with the author's name (`E`).
            AstKind::TSTypeReference(reference) => {
                out.extend(self.emit(self.node_of(reference.type_name.address())?)?);
                if let Some(arguments) = &reference.type_arguments {
                    lit(
                        &mut out,
                        &printed(|p| arguments.print(p, Context::default())),
                    );
                }
            }
            // An import of Supercov's that names the author's binding: the
            // original a request-phase wrapper exports under the author's name
            // (`import { sharedLoader as __supercovOriginal } from './shared'`).
            AstKind::ImportDeclaration(import) => {
                if import.with_clause.is_some() || import.phase.is_some() {
                    return Err(Unsupported("Supercov's import with attributes or a phase".into()));
                }
                lit(&mut out, "import ");
                if import.import_kind.is_type() {
                    lit(&mut out, "type ");
                }
                if let Some(specifiers) = &import.specifiers {
                    let mut named = Vec::new();
                    let mut first = true;
                    for specifier in specifiers {
                        match specifier {
                            ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                                named.push(specifier);
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                                if !first {
                                    lit(&mut out, ",");
                                }
                                out.extend(self.emit(self.node_of(specifier.local.unstable_address())?)?);
                                first = false;
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                                if !first {
                                    lit(&mut out, ",");
                                }
                                lit(&mut out, "* as ");
                                out.extend(self.emit(self.node_of(specifier.local.unstable_address())?)?);
                                first = false;
                            }
                        }
                    }
                    if !named.is_empty() || first {
                        if !first {
                            lit(&mut out, ",");
                        }
                        lit(&mut out, "{");
                        for (position, specifier) in named.into_iter().enumerate() {
                            if position > 0 {
                                lit(&mut out, ",");
                            }
                            out.extend(self.emit(self.node_of(specifier.unstable_address())?)?);
                        }
                        lit(&mut out, "}");
                    }
                    lit(&mut out, " from ");
                }
                // A module name is a string, never a template: the minifying
                // printer would pick backticks for one of Supercov's.
                let source = self.node_of(import.source.unstable_address())?;
                if self.nodes[source].original {
                    out.extend(self.emit(source)?);
                } else {
                    lit(
                        &mut out,
                        &serde_json::to_string(import.source.value.as_str())
                            .expect("a string serializes"),
                    );
                }
                lit(&mut out, ";");
            }
            AstKind::VariableDeclaration(declaration) => {
                lit(&mut out, declaration.kind.as_str());
                lit(&mut out, " ");
                for (position, declarator) in declaration.declarations.iter().enumerate() {
                    if position > 0 {
                        lit(&mut out, ",");
                    }
                    out.extend(self.emit(self.node_of(declarator.unstable_address())?)?);
                }
                lit(&mut out, ";");
            }
            AstKind::VariableDeclarator(declarator) => {
                out.extend(self.emit(self.node_of(declarator.id.address())?)?);
                if let Some(init) = &declarator.init {
                    lit(&mut out, "=");
                    out.extend(self.expression(init, false)?);
                }
            }
            kind => {
                return Err(Unsupported(format!(
                    "Supercov's {:?} around the author's code",
                    kind.ty()
                )));
            }
        }
        Ok(out)
    }

    /// Punctuation of an author's node that Supercov prints again, copied
    /// from the source where it follows `after` there, whitespace aside.
    fn own_text(&self, index: usize, after: u32, text: &str) -> Option<Piece> {
        let node = &self.nodes[index];
        if !node.original || after < node.span.start || after > node.span.end {
            return None;
        }
        let rest = &self.source[after as usize..node.span.end as usize];
        let skipped = rest.len() - rest.trim_start().len();
        rest.trim_start().starts_with(text).then(|| {
            let start = after + skipped as u32;
            Piece::Source(start, start + text.len() as u32)
        })
    }

    /// The author's operator between two operands Supercov put back
    /// together (`named &&= value` around a probe of the value): copied from
    /// the source where the left operand is the author's and the operator
    /// follows it there, before anything of the author's in the right one,
    /// with the author's spaces on either side of it.
    fn operator_between(&self, left: usize, right: usize, operator: &str) -> Option<Piece> {
        let left = &self.nodes[left];
        if !left.original {
            return None;
        }
        let after = left.span.end;
        let right_start = if self.nodes[right].original {
            self.nodes[right].span.start
        } else {
            self.original_range(right)
                .map_or(u32::MAX, |(start, _)| start)
        };
        let rest = self.source.get(after as usize..)?;
        let trimmed = rest.trim_start();
        if !trimmed.starts_with(operator) {
            return None;
        }
        let tail = &trimmed[operator.len()..];
        let spaced = tail.len() - tail.trim_start().len();
        let end = after + (rest.len() - tail.len() + spaced) as u32;
        (end <= right_start).then_some(Piece::Source(after, end))
    }

    /// The object of a member access: the author's, unless it binds as
    /// tightly as a member access, in parens.
    fn member_object(&self, object: &Expression<'a>) -> Result<Pieces, Unsupported> {
        self.expression(object, true)
    }

    fn statement(&self, statement: &Statement<'a>) -> Result<Pieces, Unsupported> {
        let index = self.node_of(statement.address())?;
        let mut pieces = self.emit(index)?;
        // An author's statement that relied on automatic semicolon insertion
        // ends here: whatever Supercov puts after it is a statement of its own.
        if self.nodes[index].original && self.unterminated(index) {
            pieces.push(Piece::Inserted(";".into()));
        }
        Ok(pieces)
    }

    fn is_statement(kind: AstKind<'a>) -> bool {
        matches!(
            kind,
            AstKind::ExpressionStatement(_)
                | AstKind::VariableDeclaration(_)
                | AstKind::IfStatement(_)
                | AstKind::BlockStatement(_)
                | AstKind::ReturnStatement(_)
                | AstKind::TryStatement(_)
                | AstKind::EmptyStatement(_)
                | AstKind::ImportDeclaration(_)
                | AstKind::ExportNamedDeclaration(_)
                | AstKind::ExportDefaultDeclaration(_)
        )
    }

    /// An author's statement whose grammar ends in `;` and whose text has none.
    fn unterminated(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        unterminated(node.kind, node.span, self.source)
    }

    fn target(&self, target: &AssignmentTarget<'a>) -> Result<Pieces, Unsupported> {
        self.emit(self.node_of(target.address())?)
    }

    /// An expression in a slot of Supercov's: the author's, when it is not
    /// one that binds tighter than any operator, keeps its meaning in parens.
    /// A slot that takes any assignment expression (an argument, an element,
    /// a sequence item, a right side) passes `operand: false`: parens there
    /// were the author's to write, and around a function the printer keeps
    /// them, as a hint that it is called at once.
    fn expression(
        &self,
        expression: &Expression<'a>,
        operand: bool,
    ) -> Result<Pieces, Unsupported> {
        let index = self.node_of(expression.address())?;
        let pieces = self.emit(index)?;
        let tight = matches!(
            expression,
            Expression::Identifier(_)
                | Expression::BooleanLiteral(_)
                | Expression::NullLiteral(_)
                | Expression::NumericLiteral(_)
                | Expression::BigIntLiteral(_)
                | Expression::StringLiteral(_)
                | Expression::RegExpLiteral(_)
                | Expression::TemplateLiteral(_)
                | Expression::ThisExpression(_)
                | Expression::ParenthesizedExpression(_)
                | Expression::CallExpression(_)
                | Expression::StaticMemberExpression(_)
                | Expression::ComputedMemberExpression(_)
                | Expression::PrivateFieldExpression(_)
                | Expression::ArrayExpression(_)
                | Expression::Super(_)
        );
        // A sequence is the one expression a slot for any assignment
        // expression cannot hold without parens: its commas would read as
        // the slot's own.
        let sequence = matches!(expression, Expression::SequenceExpression(_));
        // A function the author parenthesized, whose parens a transformer
        // dropped (`(() => 3)?.()` taken into a probe's sequence): the
        // printer writes them again, as the hint that it is called at once.
        let invoked = match expression {
            Expression::FunctionExpression(function) => function.pife,
            Expression::ArrowFunctionExpression(arrow) => arrow.pife,
            _ => false,
        };
        if (operand || sequence || invoked) && self.nodes[index].original && !tight {
            let mut wrapped = Pieces::one(Piece::Inserted("(".into()));
            wrapped.extend(pieces);
            wrapped.push(Piece::Inserted(")".into()));
            return Ok(wrapped);
        }
        Ok(pieces)
    }

    /// A node of Supercov's with nothing of the author's in it.
    fn print_pure(&self, kind: AstKind<'a>) -> Result<String, Unsupported> {
        let ctx = Context::default();
        let text = match kind {
            AstKind::ExpressionStatement(node) => printed(|p| node.print(p, ctx)),
            AstKind::VariableDeclaration(node) => printed(|p| {
                node.print(p, ctx);
                p.print_str(";");
            }),
            AstKind::IfStatement(node) => printed(|p| node.print(p, ctx)),
            AstKind::BlockStatement(node) => printed(|p| node.print(p, ctx)),
            AstKind::ReturnStatement(node) => printed(|p| node.print(p, ctx)),
            AstKind::TryStatement(node) => printed(|p| node.print(p, ctx)),
            AstKind::ImportDeclaration(node) => printed(|p| node.print(p, ctx)),
            AstKind::ExportNamedDeclaration(node) => printed(|p| node.print(p, ctx)),
            AstKind::ExportDefaultDeclaration(node) => printed(|p| node.print(p, ctx)),
            AstKind::CallExpression(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::IdentifierReference(node) => node.name.to_string(),
            AstKind::RegExpLiteral(node) => printed(|p| node.print(p, ctx)),
            AstKind::BigIntLiteral(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::UpdateExpression(node) => {
                format!(
                    "({})",
                    printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
                )
            }
            AstKind::ChainExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::NumericLiteral(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::StringLiteral(node) => printed(|p| node.print(p, ctx)),
            AstKind::SequenceExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::AssignmentExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::LogicalExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::BinaryExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::UnaryExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::ConditionalExpression(node) => format!(
                "({})",
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::StaticMemberExpression(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::ComputedMemberExpression(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::IdentifierName(node) => node.name.to_string(),
            AstKind::EmptyStatement(_) => ";".to_string(),
            AstKind::ArrayExpression(node) => printed(|p| node.print(p, ctx)),
            AstKind::ObjectExpression(node) => {
                format!(
                    "({})",
                    printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
                )
            }
            AstKind::ArrowFunctionExpression(node) => {
                format!(
                    "({})",
                    printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
                )
            }
            AstKind::NewExpression(node) => {
                printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
            }
            AstKind::ParenthesizedExpression(node) => format!(
                "({})",
                printed(|p| node.expression.print_expr(p, Precedence::Lowest, ctx))
            ),
            AstKind::TSAsExpression(node) => {
                format!(
                    "({})",
                    printed(|p| node.print_expr(p, Precedence::Lowest, ctx))
                )
            }
            AstKind::NullLiteral(node) => printed(|p| node.print(p, ctx)),
            AstKind::BooleanLiteral(node) => printed(|p| node.print(p, ctx)),
            AstKind::TemplateLiteral(node) => printed(|p| node.print(p, ctx)),
            AstKind::ThisExpression(_) => "this".to_string(),
            AstKind::SpreadElement(node) => printed(|p| node.print(p, ctx)),
            AstKind::ObjectProperty(node) => printed(|p| node.print(p, ctx)),
            // The printer leaves an annotation's colon to its parent.
            AstKind::TSTypeAnnotation(node) => format!(":{}", printed(|p| node.print(p, ctx))),
            AstKind::FormalParameters(node) => format!("({})", printed(|p| node.print(p, ctx))),
            AstKind::FunctionBody(node) => printed(|p| node.print(p, ctx)),
            AstKind::BindingIdentifier(node) => node.name.to_string(),
            kind => {
                return Err(Unsupported(format!(
                    "Supercov's {:?} on its own",
                    kind.ty()
                )));
            }
        };
        let mut text = text.trim_end_matches('\n').to_string();
        // The minifying printer leaves a statement's `;` to the next one,
        // the last statement of an `if` or a loop included.
        let statement = matches!(
            kind,
            AstKind::ExpressionStatement(_)
                | AstKind::VariableDeclaration(_)
                | AstKind::ReturnStatement(_)
                | AstKind::ThrowStatement(_)
                | AstKind::BreakStatement(_)
                | AstKind::ContinueStatement(_)
                | AstKind::IfStatement(_)
                | AstKind::LabeledStatement(_)
                | AstKind::WhileStatement(_)
                | AstKind::ForStatement(_)
                | AstKind::ForInStatement(_)
                | AstKind::ForOfStatement(_)
                | AstKind::ImportDeclaration(_)
                | AstKind::ExportNamedDeclaration(_)
                | AstKind::ExportDefaultDeclaration(_)
        );
        if statement && !text.ends_with(';') && !text.ends_with('}') {
            text.push(';');
        }
        Ok(text)
    }
}

/// An author's statement whose grammar ends in `;` and whose text has none:
/// what Supercov puts after it is a statement of its own only after a `;`.
pub(crate) fn unterminated(kind: AstKind<'_>, span: Span, source: &str) -> bool {
    let terminated_kind = matches!(
        kind,
        AstKind::ExpressionStatement(_)
            | AstKind::Directive(_)
            | AstKind::VariableDeclaration(_)
            | AstKind::ReturnStatement(_)
            | AstKind::ThrowStatement(_)
            | AstKind::BreakStatement(_)
            | AstKind::ContinueStatement(_)
            | AstKind::DebuggerStatement(_)
            | AstKind::DoWhileStatement(_)
            | AstKind::ImportDeclaration(_)
            | AstKind::ExportAllDeclaration(_)
    ) || matches!(kind, AstKind::ExportNamedDeclaration(export) if export.declaration.is_none())
        || matches!(kind, AstKind::ExportDefaultDeclaration(export) if export.declaration.is_expression());
    terminated_kind && !source[span.start as usize..span.end as usize].ends_with(';')
}

/// The copy, and what it is made of.
pub(crate) struct Reconciled {
    pub code: String,
    pub pieces: Vec<Piece>,
}

/// The transformed program as the author's text with Supercov's inserted.
pub(crate) fn reconcile(
    program: &Program<'_>,
    source: &str,
    originals: &OriginalNodes,
) -> Result<Reconciled, Unsupported> {
    let expected = originals.keys.len() * 2;
    let mut builder = TreeBuilder {
        originals,
        nodes: Vec::with_capacity(expected),
        stack: Vec::new(),
    };
    builder.visit_program(program);
    let children = list_children(&mut builder.nodes);
    keep_one_original_each(&mut builder.nodes, &children, originals);
    // Children come after their parent: from the last node back, each
    // child's answer is known before its parent's.
    let mut earliest: Vec<Option<u32>> = vec![None; builder.nodes.len()];
    for index in (0..builder.nodes.len()).rev() {
        earliest[index] = builder.nodes[index]
            .children
            .of(&children)
            .iter()
            .filter_map(|child| {
                let own = builder.nodes[*child]
                    .original
                    .then_some(builder.nodes[*child].span.start);
                [own, earliest[*child]].into_iter().flatten().min()
            })
            .min();
    }
    let mut printer = Printer {
        source,
        originals,
        nodes: builder.nodes,
        children,
        by_address: HashMap::default(),
        earliest,
        clean: Vec::new(),
    };
    // Children come after their parent, so each child is judged first.
    let mut clean = vec![false; printer.nodes.len()];
    for index in (0..printer.nodes.len()).rev() {
        clean[index] = printer.is_clean(index, &clean);
    }
    // A node is looked up by its address only from a node of Supercov's or
    // a changed one, at most three levels above it: under three clean levels
    // it is never asked for.
    let mut by_address = HashMap::with_capacity_and_hasher(printer.nodes.len(), Default::default());
    for (index, node) in printer.nodes.iter().enumerate() {
        let mut ancestor = node.parent;
        let mut asked = true;
        for _ in 0..2 {
            match ancestor {
                Some(at) => ancestor = printer.nodes[at].parent,
                None => break,
            }
        }
        if let Some(at) = ancestor {
            asked = !clean[at];
        }
        if asked {
            by_address.insert(node.kind.address(), index);
        }
    }
    printer.by_address = by_address;
    printer.clean = clean;
    let root = 0;
    if !printer
        .nodes
        .first()
        .is_some_and(|node| matches!(node.kind, AstKind::Program(_)) && node.original)
    {
        return Err(Unsupported("the program is not the author's".into()));
    }
    let span = printer.nodes[root].span;
    let mut emitted = Vec::new();
    printer.emit(root)?.lay_out(&mut emitted);
    Ok(finish(emitted, span, source, program))
}

/// The copy from what the program prints as, between its own span's ends:
/// the text before and after it as written, a space wherever Supercov's text
/// and the author's would run into one token, and Supercov's statements and
/// blocks spaced as a coverage tool reading the map needs them.
pub(crate) fn finish(
    emitted: Vec<Piece>,
    span: Span,
    source: &str,
    program: &Program<'_>,
) -> Reconciled {
    let mut pieces = Vec::new();
    // Before the program's own span: nothing; after it: trailing trivia.
    if span.start > 0 {
        pieces.push(Piece::Source(0, span.start));
    }
    // Once over the whole program: a space Supercov's text needs beside the
    // author's is the same wherever the two meet.
    pieces.extend(separate_tokens(source, emitted));
    // A line comment that ends the program, with no line break after it,
    // would take in Supercov's text after it (`// end __scF7.loaded();`):
    // that text begins a line of its own. The comment is the author's last
    // text, so Supercov's after it is what follows the last author's piece.
    let after_authors = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Source(..)))
        .map_or(0, |at| at + 1);
    if program
        .comments
        .last()
        .is_some_and(|comment| comment.is_line() && comment.span.end == span.end)
        && after_authors < pieces.len()
    {
        pieces.insert(after_authors, Piece::Inserted("\n".into()));
    }
    if (span.end as usize) < source.len() {
        pieces.push(Piece::Source(span.end, source.len() as u32));
    }
    let mut pieces = off_the_line_start(merge(pieces), source, program);
    // A statement of Supercov's that would begin a line begins one column in:
    // the space before it carries the mapping a tool needs to tell where it
    // starts (see `identity_map`).
    let mut line_start = true;
    for piece in &mut pieces {
        match piece {
            Piece::Source(start, end) => {
                if start < end {
                    line_start = source[..*end as usize].ends_with('\n');
                }
            }
            Piece::Inserted(text) => {
                if text.contains('{') {
                    *text = spaced_blocks(text);
                }
                line_start &= text.is_empty();
            }
            Piece::Statement(text) => {
                if text.contains('{') {
                    *text = spaced_blocks(text);
                }
                if line_start {
                    text.insert(0, ' ');
                }
                line_start = false;
            }
        }
    }
    let mut code = String::new();
    for piece in &pieces {
        match piece {
            Piece::Source(start, end) => code.push_str(&source[*start as usize..*end as usize]),
            // Supercov's text is on one line, but where it copies text of the
            // author's that spans lines (a mutant's copy of a template).
            Piece::Inserted(text) | Piece::Statement(text) => code.push_str(text),
        }
    }
    Reconciled { code, pieces }
}

/// A space before each top-level function or class declaration that starts a
/// line. Node's own coverage looks up a range that starts a line on the line
/// before half the time (its search over the map meets the end of the line
/// before and the start of this one at one column, and the file's length
/// decides which it takes): a top-level function was reported a line early,
/// or lost its range and a branch with it. Only such a declaration starts a
/// range at a line's first column; one column in, the declaration's own
/// mapping is the only one there.
fn off_the_line_start(pieces: Vec<Piece>, source: &str, program: &Program<'_>) -> Vec<Piece> {
    let mut starts = Vec::new();
    let mut after_signature = false;
    for statement in &program.body {
        let declares = match statement {
            Statement::FunctionDeclaration(function) => !function.declare,
            Statement::ClassDeclaration(class) => !class.declare,
            _ => false,
        };
        let start = statement.span().start;
        // An overload signature and its implementation stay together.
        if declares
            && !after_signature
            && start > 0
            && source.as_bytes()[start as usize - 1] == b'\n'
        {
            starts.push(start);
        }
        after_signature = matches!(statement, Statement::FunctionDeclaration(function) if function.body.is_none());
    }
    if starts.is_empty() {
        return pieces;
    }
    let mut spaced = Vec::with_capacity(pieces.len() + starts.len() * 2);
    for piece in pieces {
        let Piece::Source(mut from, end) = piece else {
            spaced.push(piece);
            continue;
        };
        let inside: Vec<u32> = starts
            .iter()
            .copied()
            .filter(|start| from < *start && *start < end)
            .collect();
        for start in inside {
            spaced.push(Piece::Source(from, start));
            spaced.push(Piece::Inserted(" ".into()));
            from = start;
        }
        spaced.push(Piece::Source(from, end));
    }
    spaced
}

/// Supercov's `{` followed by a space where text follows it: V8 begins a
/// block's range at the `{`, which maps to nothing, and the statement after it
/// begins past the space, which maps to the author's text before it, so the
/// statement's own start stays unmapped where a tool composes this map with
/// its own (see `open_statement`).
fn spaced_blocks(text: &str) -> String {
    // No string, template or regular expression in it: each brace is code.
    if !text.contains(['\'', '"', '`', '/']) {
        let mut spaced = String::with_capacity(text.len() + 4);
        let mut units = text.chars().peekable();
        while let Some(unit) = units.next() {
            spaced.push(unit);
            if unit == '{'
                && units
                    .peek()
                    .is_some_and(|next| !next.is_whitespace() && *next != '}')
            {
                spaced.push(' ');
            }
        }
        return spaced;
    }
    let units: Vec<char> = text.chars().collect();
    let mut spaced = String::with_capacity(text.len() + 4);
    // Braces opened in code, and whether each opened a template's `${`.
    let mut braces: Vec<bool> = Vec::new();
    // The last character of code that was not whitespace: a `/` after an
    // operand divides, anywhere else it opens a regular expression.
    let mut previous: Option<char> = None;
    let mut word = String::new();
    let mut at = 0;
    // Copies a string, template text or regular expression as it is, from
    // `at` (its opening character) through its closing one.
    let quoted = |at: &mut usize, spaced: &mut String, close: char| {
        let mut class = false;
        spaced.push(units[*at]);
        *at += 1;
        while *at < units.len() {
            let unit = units[*at];
            spaced.push(unit);
            *at += 1;
            if unit == '\\' && *at < units.len() {
                spaced.push(units[*at]);
                *at += 1;
            } else if close == '/' && unit == '[' {
                class = true;
            } else if close == '/' && unit == ']' {
                class = false;
            } else if unit == close && !class {
                return;
            }
        }
    };
    // Template text from `at` (just past its backtick or `}`) to its end or
    // its next `${`, whose brace is pushed.
    let template = |at: &mut usize, spaced: &mut String, braces: &mut Vec<bool>| {
        while *at < units.len() {
            let unit = units[*at];
            spaced.push(unit);
            *at += 1;
            if unit == '\\' && *at < units.len() {
                spaced.push(units[*at]);
                *at += 1;
            } else if unit == '`' {
                return;
            } else if unit == '$' && units.get(*at) == Some(&'{') {
                spaced.push('{');
                *at += 1;
                braces.push(true);
                return;
            }
        }
    };
    while at < units.len() {
        let unit = units[at];
        let is_word = unit.is_alphanumeric() || unit == '_' || unit == '$';
        // A regular expression may follow these words, not a division.
        let after_keyword = unit == '/'
            && matches!(
                word.as_str(),
                "return"
                    | "typeof"
                    | "case"
                    | "void"
                    | "delete"
                    | "in"
                    | "of"
                    | "new"
                    | "instanceof"
                    | "do"
                    | "else"
                    | "throw"
                    | "yield"
                    | "await"
            );
        if !is_word && !unit.is_whitespace() {
            word.clear();
        }
        match unit {
            '\'' | '"' => {
                quoted(&mut at, &mut spaced, unit);
                previous = Some(unit);
                continue;
            }
            '`' => {
                spaced.push(unit);
                at += 1;
                template(&mut at, &mut spaced, &mut braces);
                previous = Some('`');
                continue;
            }
            '/' if !previous.is_some_and(|before| {
                before.is_alphanumeric()
                    || matches!(before, '_' | '$' | ')' | ']' | '}' | '\'' | '"' | '`')
            }) || after_keyword =>
            {
                quoted(&mut at, &mut spaced, '/');
                while at < units.len() && units[at].is_alphabetic() {
                    spaced.push(units[at]);
                    at += 1;
                }
                previous = Some('/');
                word.clear();
                continue;
            }
            '{' => {
                spaced.push(unit);
                at += 1;
                braces.push(false);
                if units
                    .get(at)
                    .is_some_and(|next| !next.is_whitespace() && *next != '}')
                {
                    spaced.push(' ');
                }
                previous = Some('{');
                continue;
            }
            '}' => {
                spaced.push(unit);
                at += 1;
                if braces.pop() == Some(true) {
                    template(&mut at, &mut spaced, &mut braces);
                    previous = Some('`');
                } else {
                    previous = Some('}');
                }
                continue;
            }
            _ => {}
        }
        if is_word {
            let joined = at > 0
                && (units[at - 1].is_alphanumeric()
                    || units[at - 1] == '_'
                    || units[at - 1] == '$');
            if !joined {
                word.clear();
            }
            word.push(unit);
        }
        if !unit.is_whitespace() {
            previous = Some(unit);
        }
        spaced.push(unit);
        at += 1;
    }
    spaced
}

/// Adjacent pieces of one kind as one, but Supercov's statements, which
/// each keep their own start.
fn merge(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match (merged.last_mut(), piece) {
            (Some(Piece::Source(_, end)), Piece::Source(start, next_end)) if *end == start => {
                *end = next_end
            }
            (Some(Piece::Inserted(text)), Piece::Inserted(next)) => text.push_str(&next),
            (_, piece) => merged.push(piece),
        }
    }
    merged
}

/// The author's text the copy holds, in order: exactly the source when nothing
/// of it was left out.
#[cfg(test)]
pub(crate) fn authored_text(source: &str, pieces: &[Piece]) -> String {
    pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Source(start, end) => Some(&source[*start as usize..*end as usize]),
            Piece::Inserted(_) | Piece::Statement(_) => None,
        })
        .collect()
}

/// The program a text is, printed so that two texts print the same exactly
/// when they are the same program: no comments, no parentheses the parser
/// kept, no layout.
pub(crate) fn normalized(text: &str, source_type: SourceType) -> Option<String> {
    let allocator = Allocator::default();
    let options = ParseOptions {
        preserve_parens: false,
        ..ParseOptions::default()
    };
    let mut parsed = Parser::new(&allocator, text, source_type)
        .with_options(options)
        .parse();
    if !parsed.errors.is_empty() {
        return None;
    }
    InfinityAsNumber {
        ast: oxc_ast::AstBuilder::new(&allocator),
    }
    .visit_program(&mut parsed.program);
    LayoutFlagsCleared.visit_program(&mut parsed.program);
    Some(printed(|p| {
        parsed.program.print(p, Context::default());
    }))
}

/// The global `Infinity` read as the number. The code generator prints a
/// literal too large for a double (`1e10000`) as `Infinity`; the copy keeps
/// the author's literal, which the minifying printer writes `1/0`. The two
/// are one program, unless the author shadowed `Infinity`, where the
/// generator's is the one that changed it.
struct InfinityAsNumber<'a> {
    ast: oxc_ast::AstBuilder<'a>,
}

impl<'a> VisitMut<'a> for InfinityAsNumber<'a> {
    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        if let Expression::Identifier(identifier) = expression
            && identifier.name == "Infinity"
        {
            *expression = self.ast.expression_numeric_literal(
                identifier.span,
                f64::INFINITY,
                None,
                NumberBase::Decimal,
            );
            return;
        }
        walk_mut::walk_expression(self, expression);
    }
}

/// A function's parentheses as written: oxc keeps whether one was
/// parenthesized (`pife`) and prints it so; the copy has the author's
/// parentheses, a function the transformers made has none. Layout, not the
/// program.
pub(crate) struct LayoutFlagsCleared;

impl<'a> VisitMut<'a> for LayoutFlagsCleared {
    fn visit_arrow_function_expression(
        &mut self,
        arrow: &mut oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
        arrow.pife = false;
        walk_mut::walk_arrow_function_expression(self, arrow);
    }

    fn visit_function(
        &mut self,
        function: &mut oxc_ast::ast::Function<'a>,
        flags: oxc_syntax::scope::ScopeFlags,
    ) {
        function.pife = false;
        walk_mut::walk_function(self, function, flags);
    }
}

/// The copy's source map: each piece of the author's text maps to itself at
/// every token boundary and line end; what Supercov inserted maps to nothing.
pub(crate) fn identity_map(source: &str, pieces: &[Piece], file: &str) -> oxc_sourcemap::SourceMap {
    let source_lines = LineIndex::new(source);
    // The source position of an offset, counted on from the last one asked
    // (the author's text comes in order): counting each from its line's
    // start was quadratic on a long line.
    let mut cursor = (0u32, 0u32, 0u32);
    let mut position = |at: u32| {
        if at < cursor.0 {
            let (line, column) = source_lines.position(source, at);
            cursor = (at, line, column);
        } else {
            for unit in source[cursor.0 as usize..at as usize].chars() {
                if unit == '\n' {
                    cursor.1 += 1;
                    cursor.2 = 0;
                } else {
                    cursor.2 += unit.len_utf16() as u32;
                }
            }
            cursor.0 = at;
        }
        (cursor.1, cursor.2)
    };
    let mut tokens = Vec::new();
    let (mut line, mut column) = (0u32, 0u32);
    // Each token of Supercov's statements maps to nothing, so a range or a
    // statement that starts anywhere in one (a probe, a probe's own branch)
    // is in no report, whichever way a tool looks for the nearest mapping.
    // Its last character maps where the author's text before it does: a
    // range of the author's that ends just before it (V8's, read at its end
    // less one) stays the author's. Supercov's text that opens around the
    // author's (a wrapper's parentheses, the `{` of a block it made of an
    // arrow's body) maps to where the author's text next begins, which is
    // where the wrapped expression begins without Supercov; text that closes
    // around it has no mapping, so a position there reads as the author's
    // text before it.
    let mut last: Option<(u32, u32)> = None;
    for (index, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Inserted(text) => {
                let units: Vec<char> = text.chars().collect();
                let closing = units
                    .iter()
                    .take_while(|unit| matches!(unit, ')' | ']' | '}' | ';' | ',' | ' '))
                    .count();
                let tail = units
                    .iter()
                    .rposition(|unit| *unit == ';')
                    .map_or(closing, |at| (at + 1).max(closing));
                let statements = units[closing..]
                    .iter()
                    .position(|unit| matches!(unit, ';' | '{' | '}'))
                    .map_or(units.len(), |at| closing + at + 1);
                let wrapper = text[units[..tail]
                    .iter()
                    .map(|unit| unit.len_utf8())
                    .sum::<usize>()..]
                    .starts_with("try");
                let opens = !text.trim_end().ends_with([';', ')', ']', '}']) && !wrapper;
                let next = pieces[index + 1..]
                    .iter()
                    .find_map(|piece| match piece {
                        Piece::Source(start, _) => Some(*start),
                        _ => None,
                    })
                    .filter(|start| {
                        opens
                            && !source[*start as usize..]
                                .starts_with(|unit: char| unit.is_whitespace())
                    })
                    .map(&mut position);
                let mut previous_word = false;
                for (at, unit) in units.iter().enumerate() {
                    let word = unit.is_alphanumeric() || *unit == '_' || *unit == '$';
                    let begins =
                        at == statements || at > 0 && matches!(units[at - 1], ';' | '{' | '}');
                    if at >= statements && at < tail && begins && !unit.is_whitespace() {
                        open_statement(&mut tokens, line, column, last);
                    } else if at >= statements && at < tail && (!word || !previous_word) {
                        tokens.push(supercovs_token(line, column, *unit, last));
                    }
                    if at == tail {
                        if let Some((source_line, source_column)) = next {
                            tokens.push(oxc_sourcemap::Token::new(
                                line,
                                column,
                                source_line,
                                source_column,
                                Some(0),
                                None,
                            ));
                        } else if tail > closing || wrapper {
                            open_statement(&mut tokens, line, column, last);
                        }
                    }
                    previous_word = word;
                    if *unit == '\n' {
                        line += 1;
                        column = 0;
                    } else {
                        column += unit.len_utf16() as u32;
                    }
                }
            }
            Piece::Statement(text) => {
                let mut previous_word = false;
                let count = text.chars().count();
                let leading = text.chars().take_while(|unit| *unit == ' ').count();
                for (at, unit) in text.chars().enumerate() {
                    let word = unit.is_alphanumeric() || unit == '_' || unit == '$';
                    if at + 1 == count {
                        if let Some((source_line, source_column)) = last {
                            tokens.push(oxc_sourcemap::Token::new(
                                line,
                                column,
                                source_line,
                                source_column,
                                Some(0),
                                None,
                            ));
                        } else {
                            tokens.push(oxc_sourcemap::Token::new(line, column, 0, 0, None, None));
                        }
                    } else if at == leading && !after_no_expression(unit) {
                        open_statement(&mut tokens, line, column, last);
                    } else if at == leading || at > leading && (!word || !previous_word) {
                        tokens.push(supercovs_token(line, column, unit, last));
                    }
                    previous_word = word;
                    if unit == '\n' {
                        line += 1;
                        column = 0;
                    } else {
                        column += unit.len_utf16() as u32;
                    }
                }
            }
            Piece::Source(start, end) => {
                let text = &source[*start as usize..*end as usize];
                let mut previous_word = false;
                // The author's text runs on in the copy as in the source: its
                // place there moves with its place here.
                let (mut source_line, mut source_column) = position(*start);
                for unit in text.chars() {
                    let word = unit.is_alphanumeric() || unit == '_' || unit == '$';
                    // A line break has no mapping: without Supercov, a tool
                    // that maps the file through its own map (Vite's) finds
                    // none there either, and reads a range that ends at the
                    // line's end as ending past the last mapped character.
                    // Nor does a line's indentation: c8 takes a range whose
                    // start maps to nothing (Supercov's) to start where the
                    // line's first column maps, and counted Supercov's ranges
                    // as the author's while the indentation mapped.
                    let indentation = unit.is_whitespace()
                        && tokens.last().is_none_or(|token: &oxc_sourcemap::Token| {
                            token.get_dst_line() != line
                        });
                    if (!word || !previous_word) && unit != '\n' && !indentation {
                        last = Some((source_line, source_column));
                        tokens.push(oxc_sourcemap::Token::new(
                            line,
                            column,
                            source_line,
                            source_column,
                            Some(0),
                            None,
                        ));
                    }
                    previous_word = word;
                    if unit == '\n' {
                        line += 1;
                        column = 0;
                        source_line += 1;
                        source_column = 0;
                    } else {
                        column += unit.len_utf16() as u32;
                        source_column += unit.len_utf16() as u32;
                    }
                }
            }
        }
    }
    oxc_sourcemap::SourceMap::new(
        None,
        Vec::<Arc<str>>::new(),
        None,
        vec![Arc::from(file)],
        vec![Some(Arc::from(source))],
        tokens.into_boxed_slice(),
        None,
    )
}

/// A token of Supercov's statement: unmapped where an expression or a
/// statement can begin (a word, a quote, a prefix operator), so that no tool
/// counts one of Supercov's as the author's; mapped where the author's text
/// before it is where none can (`;`, `)`, `{`, `||`, `.`…), so that the
/// unmapped token after it stays apart when a tool composes this map with its
/// own (see `open_statement`), and a range that ends there reads as the
/// author's, as the code generator's copy had it.
fn supercovs_token(
    line: u32,
    column: u32,
    unit: char,
    last: Option<(u32, u32)>,
) -> oxc_sourcemap::Token {
    let (source_line, source_column) = last.unwrap_or((0, 0));
    if after_no_expression(unit) {
        oxc_sourcemap::Token::new(line, column, source_line, source_column, Some(0), None)
    } else {
        oxc_sourcemap::Token::new(line, column, 0, 0, None, None)
    }
}

/// Text no expression or statement begins with, and where no range of V8's
/// begins: V8 begins a block's range at its `{`, a wrapped operand's at its
/// `(`, and the range of the right side of `||`, `&&`, `??` or `? :` at the
/// operator.
fn after_no_expression(unit: char) -> bool {
    matches!(
        unit,
        ' ' | ';' | ',' | ')' | ']' | '}' | '=' | '.' | '*' | '%' | '^' | '>'
    )
}

/// An unmapped token where a statement of Supercov's begins, after a mapped
/// one on the character before it. A tool that composes its own map with this
/// one (Vite) drops an unmapped token that follows another or begins a line;
/// with nothing unmapped at the statement's start, a look to the right would
/// find the author's next token and count Supercov's statement as the
/// author's. The character before maps where the author's text before it does.
fn open_statement(
    tokens: &mut Vec<oxc_sourcemap::Token>,
    line: u32,
    column: u32,
    last: Option<(u32, u32)>,
) {
    let (source_line, source_column) = last.unwrap_or((0, 0));
    let mapped = oxc_sourcemap::Token::new(
        line,
        column.saturating_sub(1),
        source_line,
        source_column,
        Some(0),
        None,
    );
    match tokens.last_mut() {
        Some(token)
            if token.get_dst_line() == line
                && token.get_dst_col() + 1 == column
                && token.get_source_id().is_none() =>
        {
            *token = mapped;
        }
        Some(token) if token.get_dst_line() == line && token.get_source_id().is_some() => {}
        _ if column > 0 => tokens.push(mapped),
        _ => {}
    }
    tokens.push(oxc_sourcemap::Token::new(line, column, 0, 0, None, None));
}

/// Where each line of the source starts, for a byte offset's line and its
/// column in UTF-16 units, as source maps count them.
struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(at, _)| at as u32 + 1));
        Self { starts }
    }

    fn position(&self, source: &str, at: u32) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= at) - 1;
        let start = self.starts[line] as usize;
        let column = source[start..at as usize].encode_utf16().count() as u32;
        (line as u32, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each token of the author's text maps to its own place, wherever
    /// Supercov's insertions moved it on its line; a line break and a line's
    /// indentation map to nothing. Supercov's statement maps to nothing where
    /// an expression can begin and to the author's last character before it
    /// elsewhere; Supercov's text that opens around the author's maps to where
    /// the author's begins.
    #[test]
    fn the_authors_text_maps_to_itself_and_what_was_inserted_to_nothing() {
        let source = "let a = 1\nfoo(a);\n";
        let pieces = [
            Piece::Source(0, 10),
            Piece::Statement("X();".into()),
            Piece::Source(10, 13),
            Piece::Inserted("(".into()),
            Piece::Source(13, 18),
        ];
        let map = identity_map(source, &pieces, "src/a.js");
        let tokens = map
            .get_tokens()
            .map(|token| {
                (
                    token.get_dst_line(),
                    token.get_dst_col(),
                    token
                        .get_source_id()
                        .map(|_| (token.get_src_line(), token.get_src_col())),
                )
            })
            .collect::<Vec<_>>();
        for expected in [
            (0, 0, Some((0, 0))),
            (0, 4, Some((0, 4))),
            (0, 6, Some((0, 6))),
            (0, 8, Some((0, 8))),
            (1, 0, None),
            (1, 1, None),
            (1, 2, Some((0, 8))),
            (1, 3, Some((0, 8))),
            (1, 4, Some((1, 0))),
            (1, 7, Some((1, 3))),
            (1, 8, Some((1, 3))),
            (1, 9, Some((1, 4))),
            (1, 10, Some((1, 5))),
            (1, 11, Some((1, 6))),
        ] {
            assert!(tokens.contains(&expected), "{expected:?} in {tokens:?}");
        }
        for line_break in [(0, 9), (1, 12)] {
            assert!(
                !tokens
                    .iter()
                    .any(|(line, column, _)| (*line, *column) == line_break),
                "{line_break:?} in {tokens:?}"
            );
        }
        assert_eq!(
            map.get_sources().collect::<Vec<_>>(),
            [&Arc::from("src/a.js")]
        );
        assert_eq!(
            map.get_source_contents().collect::<Vec<_>>(),
            [Some(&Arc::from(source))]
        );
    }

    /// Non-ASCII text counts columns in UTF-16 units, as source maps do.
    #[test]
    fn columns_are_counted_in_utf16_units() {
        let source = "const s = '\u{1F600}'; f()\n";
        let pieces = [Piece::Source(0, source.len() as u32)];
        let map = identity_map(source, &pieces, "src/e.js");
        let f = source.find(" f()").unwrap() as u32 + 1;
        assert_eq!(LineIndex::new(source).position(source, f), (0, 16));
        assert!(
            map.get_tokens()
                .any(|token| token.get_dst_col() == 16 && token.get_src_col() == 16)
        );
    }

    /// Only a brace of code gets its space: text inside a string, a template
    /// or a regular expression is the program's, left as it is.
    #[test]
    fn only_a_brace_of_code_is_spaced() {
        for (text, spaced) in [
            ("{a()}", "{ a()}"),
            ("{}", "{}"),
            ("if(x){y()}", "if(x){ y()}"),
            ("{ a()}{\nb()}{{c}}", "{ a()}{\nb()}{ { c}}"),
            (r"/\p{L}+/u.test(s)", r"/\p{L}+/u.test(s)"),
            (r"x=/[{]/;{y()}", r"x=/[{]/;{ y()}"),
            (r"return /a{2}/", r"return /a{2}/"),
            ("a/b;{c()}", "a/b;{ c()}"),
            ("a=`x{y}${z}{w}`;{v()}", "a=`x{y}${z}{w}`;{ v()}"),
            ("a=`${{b:1}}`", "a=`${{ b:1}}`"),
            ("s='{x}';t=\"{y}\";{z()}", "s='{x}';t=\"{y}\";{ z()}"),
            (r"s='\'{';{z()}", r"s='\'{';{ z()}"),
        ] {
            assert_eq!(spaced_blocks(text), spaced, "{text}");
        }
    }

    /// Statements stay apart: each begins with its own unmapped token.
    #[test]
    fn adjacent_pieces_of_one_kind_merge() {
        assert_eq!(
            merge(vec![
                Piece::Source(0, 2),
                Piece::Source(2, 5),
                Piece::Inserted("a".into()),
                Piece::Inserted("b".into()),
                Piece::Source(7, 9),
                Piece::Statement("x;".into()),
                Piece::Statement("y;".into()),
            ]),
            [
                Piece::Source(0, 5),
                Piece::Inserted("ab".into()),
                Piece::Source(7, 9),
                Piece::Statement("x;".into()),
                Piece::Statement("y;".into()),
            ]
        );
    }

    /// A top-level function or class that starts a line starts one column in;
    /// an implementation after its overload signature stays beside it, and a
    /// declaration that only declares is left where it is.
    #[test]
    fn a_top_level_declaration_starts_off_its_line_start() {
        let source = "a();\nfunction f() {}\nclass C {}\nfunction g(): void;\nfunction g() {}\ndeclare function h(): void;\nconst x = 1;\n";
        let allocator = Allocator::default();
        let program = oxc_parser::Parser::new(&allocator, source, SourceType::ts())
            .parse()
            .program;
        let originals = record_original(&program);
        let reconciled = reconcile(&program, source, &originals).unwrap();
        assert_eq!(
            reconciled.code,
            "a();\n function f() {}\n class C {}\n function g(): void;\nfunction g() {}\ndeclare function h(): void;\nconst x = 1;\n"
        );
        // A declaration that opens the file has no line before it.
        let source = "function f() {}\n";
        let program = oxc_parser::Parser::new(&allocator, source, SourceType::mjs())
            .parse()
            .program;
        let originals = record_original(&program);
        assert_eq!(
            reconcile(&program, source, &originals).unwrap().code,
            source
        );
    }

    /// Two texts normalize alike exactly when they are the same program;
    /// text that does not parse normalizes to nothing.
    /// A literal too large for a double is the number the generator prints
    /// as `Infinity`: the copy that keeps the author's literal is the same
    /// program. A different number is not.
    #[test]
    fn an_overflowing_literal_is_the_generators_infinity() {
        let module = SourceType::mjs();
        assert_eq!(
            normalized("x = 10e10000; y = [-1e400]", module),
            normalized("x = Infinity; y = [-Infinity]", module)
        );
        assert_ne!(
            normalized("x = 1e300", module),
            normalized("x = Infinity", module)
        );
        // Where the author shadows `Infinity`, the generator's identifier
        // reads the parameter: its program is the changed one. The copy keeps
        // the author's literal, and is accepted.
        assert_eq!(
            normalized("function f(Infinity) { return 1e10000 }", module),
            normalized("function f(Infinity) { return Infinity }", module)
        );
    }

    #[test]
    fn normalizing_keeps_the_program_and_drops_its_layout() {
        let module = SourceType::mjs();
        assert_eq!(
            normalized("a = (1)\n// c\nf(a)", module),
            normalized("a=1;f(a);", module)
        );
        assert_ne!(
            normalized("a = 1; f(a)", module),
            normalized("a = 1; g(a)", module)
        );
        assert_eq!(normalized("a = (", module), None);
    }
}
