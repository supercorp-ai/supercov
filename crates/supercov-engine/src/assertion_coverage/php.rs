//! PHP: statements by mago's parser, tests by PHPUnit's and Pest's names.
use super::{Change, Located, Starts, line_of, line_starts};
use crate::php_instrumenter::{executable, parse, range, unparenthesized};
use crate::php_mutants::{Composer, Names};
use mago_syntax::ast::{Argument, Expression, FunctionCall, Literal, Node, Statement};
use std::collections::BTreeSet;
use std::path::Path;

/// Every statement starting on each line, with its change: `if` and `elseif`
/// inverted, `return $x` returning null, the value of an assignment becoming
/// null, a boolean the other one, anything else skipped. Declarations, and
/// what is no code, are not assessed.
pub(super) fn statement_starts(source: &str) -> Starts {
    let starts = line_starts(source);
    let mut out = Starts::new();
    walk(source, |node, _| {
        let (place, change) = match node {
            Node::Statement(statement) => (range(*statement), change(statement)),
            // Coverage records an `elseif` by its condition.
            Node::IfStatementBodyElseIfClause(clause) => {
                (range(clause.condition), Some(Change::Invert))
            }
            Node::IfColonDelimitedBodyElseIfClause(clause) => {
                (range(clause.condition), Some(Change::Invert))
            }
            _ => return,
        };
        let text = String::from_utf8_lossy(&source.as_bytes()[place.0..place.1]);
        let line = out.entry(line_of(&starts, place.0)).or_default();
        line.push((text.into_owned(), change));
    });
    out
}

/// Has `read` see each node, in the order of the file, and what is around it,
/// the nearest last.
fn walk(source: &str, mut read: impl FnMut(&Node, &[Node])) {
    let arena = bumpalo::Bump::new();
    let mut around = Vec::new();
    let mut open = vec![(Node::Program(parse(&arena, "a.php", source.as_bytes())), 0)];
    loop {
        let Some((node, depth)) = open.pop() else {
            return;
        };
        around.truncate(depth);
        read(&node, &around);
        around.push(node);
        let from = open.len();
        node.visit_children(|child| open.push((child, depth + 1)));
        open[from..].reverse();
    }
}

fn change(statement: &Statement) -> Option<Change> {
    // What a value becomes that is none already, or is true or false.
    let of_value = |value: &Expression, change| match unparenthesized(value) {
        Expression::Literal(Literal::Null(_)) => Change::Skip,
        Expression::Literal(Literal::True(_) | Literal::False(_)) => Change::Flip,
        _ => change,
    };
    executable(statement).then(|| match statement {
        Statement::If(_) => Change::Invert,
        Statement::Return(statement) => statement.value.map_or(Change::Skip, |value| {
            of_value(value, Change::ReturnUndefined)
        }),
        Statement::Expression(statement) => match statement.expression {
            Expression::Assignment(assignment) if assignment.operator.is_assign() => {
                of_value(assignment.rhs, Change::ValueUndefined)
            }
            _ => Change::Skip,
        },
        _ => Change::Skip,
    })
}

/// `if ($a) {`, `} elseif ($a):`, or the condition alone -> the condition.
pub(super) fn condition(line: &str) -> String {
    let written = line.trim();
    let Some(after) = ["if", "elseif"].iter().find_map(|word| {
        let after = written.strip_prefix(word)?.trim_start();
        after.strip_prefix('(')
    }) else {
        return written.to_owned();
    };
    let mut depth = 1;
    let mut quote = None;
    let mut skipped = false;
    let end = after.char_indices().find(|(_, each)| {
        if std::mem::take(&mut skipped) {
            return false;
        }
        match (quote, each) {
            (Some(_), '\\') => skipped = true,
            (Some(open), each) if open == *each => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(*each),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    // A condition of several lines ends on another.
    after[..end.map_or(after.len(), |(at, _)| at)]
        .trim()
        .to_owned()
}

/// The words of a test, without which of its data it had.
fn without_data(name: &str) -> &str {
    let data = [" with data set ", " with ("];
    let at = data.iter().filter_map(|words| name.find(words)).min();
    &name[..at.unwrap_or(name.len())]
}

/// `CartTest::testTotal`, `Tests\CartTest::it adds up` -> the method, or the
/// call of Pest's `it` or `test`, and what runs before it.
pub(super) fn locate(source: &str, name: &str) -> Option<Located> {
    let (class, title) = name.split_once("::")?;
    let class = class.rsplit('\\').next().unwrap_or(class);
    let title = without_data(title);
    let starts = line_starts(source);
    let lines =
        |(start, end): (usize, usize)| (line_of(&starts, start) - 1, line_of(&starts, end) - 1);
    let mut found = None;
    let mut before = Vec::new();
    let mut methods = Vec::new();
    walk(source, |node, around| match node {
        Node::Method(method) => {
            let owner = around.iter().rev().find_map(|node| match node {
                Node::Class(owner) => Some(Some((owner.name.value, range(&owner.class).0))),
                Node::Trait(owner) => Some(Some((owner.name.value, range(&owner.r#trait).0))),
                Node::AnonymousClass(_) => Some(None),
                _ => None,
            });
            let Some((owner, at)) = owner.flatten() else {
                return;
            };
            let method_name = String::from_utf8_lossy(method.name.value);
            let is = |word: &str| method_name.eq_ignore_ascii_case(word);
            methods.push((method_name.to_string(), lines(range(*method))));
            if is(title) && owner.eq_ignore_ascii_case(class.as_bytes()) {
                let line = lines((at, at)).0;
                found = Some((lines(range(*method)), vec![line]));
            } else if ["setUp", "setUpBeforeClass"].iter().any(|word| is(word)) {
                before.push(lines(range(*method)));
            }
        }
        Node::FunctionCall(call) => {
            let Some((function, title_here)) = pest(call) else {
                return;
            };
            let statement = around.iter().rev().find_map(|node| match node {
                Node::Statement(statement) => Some(lines(range(*statement))),
                _ => None,
            });
            let statement = statement.expect("a call is in a statement");
            if function == "beforeEach" {
                before.push(statement);
                return;
            }
            let groups = around.iter().filter_map(|node| match node {
                Node::FunctionCall(call) => {
                    let (function, title) = pest(call)?;
                    (function == "describe").then(|| (title, lines(range(*call)).0))
                }
                _ => None,
            });
            let groups = groups.collect::<Vec<_>>();
            let mut whole = String::new();
            for (group, _) in &groups {
                whole.push_str(&format!("`{group}` → "));
            }
            if function == "it" {
                whole.push_str("it ");
            }
            whole.push_str(&title_here);
            if function != "describe" && whole == title {
                found = Some((
                    statement,
                    groups.into_iter().map(|(_, line)| line).collect(),
                ));
            }
        }
        _ => {}
    });
    let ((start, end), mut context) = found?;
    // The comment above a test names what gives it its data.
    let written = source.split('\n').collect::<Vec<_>>();
    let comment = written[..start].iter().rev();
    let comment = comment.take_while(|line| line.trim_start().starts_with(['*', '/']));
    let named = comment.filter_map(|line| {
        line.split_once("@dataProvider ")?
            .1
            .split_whitespace()
            .next()
    });
    let named = named
        .map(|name| name.trim_end_matches("()"))
        .collect::<BTreeSet<_>>();
    let provides = methods
        .into_iter()
        .filter(|(name, _)| named.contains(name.as_str()));
    before.extend(provides.map(|(_, lines)| lines));
    context.extend(before.into_iter().flat_map(|(start, end)| start..=end));
    Some(Located {
        context,
        start,
        end,
    })
}

/// What Pest is asked for by a call of one of its functions, and the words
/// somebody gave it.
fn pest(call: &FunctionCall) -> Option<(String, String)> {
    const FUNCTIONS: [&str; 5] = ["it", "test", "todo", "describe", "beforeEach"];
    let Expression::Identifier(name) = call.function else {
        return None;
    };
    let function = String::from_utf8_lossy(name.value()).into_owned();
    if !FUNCTIONS.contains(&function.as_str()) {
        return None;
    }
    let title = match call.argument_list.arguments.first() {
        Some(Argument::Positional(argument)) => match argument.value {
            Expression::Literal(Literal::String(string)) => string.value.unwrap_or_default(),
            _ => b"",
        },
        _ => b"",
    };
    Some((function, String::from_utf8_lossy(title).into_owned()))
}

/// The files of the project's own that a test's file names a class of, and
/// Pest's file of what all its tests have.
pub(super) fn helpers(root: &Path, from: &str, source: &str, runner: &str) -> Vec<String> {
    let composer = Composer::of(root, &[from.to_owned()]);
    let mut names = Names::default();
    let mut files = Vec::new();
    let mut add = |path: &Path| {
        let within = path.strip_prefix(root).ok().and_then(Path::to_str);
        let within = within.map(|path| path.replace('\\', "/"));
        let own =
            within.filter(|path| path != from && !path.split('/').any(|part| part == "vendor"));
        files.extend(own.filter(|path| !files.contains(path)));
    };
    if runner == "pest" {
        let above = Path::new(from).ancestors().skip(1);
        let shared = above.map(|directory| root.join(directory).join("Pest.php"));
        shared
            .filter(|file| file.is_file())
            .for_each(|file| add(&file));
    }
    walk(source, |node, _| {
        names.read(node);
        if let Node::Identifier(name) = node
            && let Some(file) = composer.file_of(&names.full(name))
        {
            add(&file);
        }
    });
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assertion_coverage::{Language, change_at};

    #[test]
    fn each_statement_has_the_change_that_is_asked_of_it() {
        let source = r#"<?php
namespace App;

use App\Other;

const RATE = 2;

function total(array $items, ?int $most): ?int
{
    static $calls = 0;
    $sum = add($items);
    $empty = false;
    $nothing = null;
    $sum += 1;
    [$first, $rest] = split($items);
    if ($sum > $most) {
        return $sum;
    } elseif ($sum === (1)) {
        return true;
    } else if ($empty) {
        return null;
    }
    if ($first):
        return;
    elseif ($rest):
        throw new Other("a");
    endif;
    foreach ($items as $item) echo $item;
    $this->sum = ($sum);
    log($sum);
}
"#;
        let starts = statement_starts(source);
        let change = |line, text| change_at(&starts, line, text, Language::Php);
        let not_asked = [(2, "namespace App"), (4, "use App"), (8, "function total")];
        for (line, text) in not_asked {
            assert_eq!(change(line, text), None, "{text}");
        }
        for (line, text, expected) in [
            (10, "static $calls = 0;", Change::Skip),
            (11, "$sum = add($items);", Change::ValueUndefined),
            (12, "$empty = false;", Change::Flip),
            (13, "$nothing = null;", Change::Skip),
            (14, "$sum += 1;", Change::Skip),
            (
                15,
                "[$first, $rest] = split($items);",
                Change::ValueUndefined,
            ),
            (16, "if ($sum > $most) {", Change::Invert),
            (17, "return $sum;", Change::ReturnUndefined),
            // Coverage has an `elseif` by its condition.
            (18, "$sum === (1)", Change::Invert),
            (19, "return true;", Change::Flip),
            (20, "if ($empty) {", Change::Invert),
            (21, "return null;", Change::Skip),
            (23, "if ($first):", Change::Invert),
            (24, "return;", Change::Skip),
            (25, "$rest", Change::Invert),
            (26, "throw new Other(\"a\");", Change::Skip),
            (28, "foreach ($items as $item) echo", Change::Skip),
            (28, "echo $item;", Change::Skip),
            (29, "$this->sum = ($sum);", Change::ValueUndefined),
            (30, "log($sum);", Change::Skip),
        ] {
            assert_eq!(change(line, text), Some(expected), "{text}");
        }
    }

    #[test]
    fn a_condition_is_what_its_parentheses_hold() {
        for (line, expected) in [
            ("if ($a) {", "$a"),
            ("if ($a && f($b)) return ($c);", "$a && f($b)"),
            ("elseif (! $a):", "! $a"),
            (
                "if ($a === ')' || $b === \"\\\")\") {",
                "$a === ')' || $b === \"\\\")\"",
            ),
            // It ends on a later line.
            ("if (", ""),
            ("if ($a", "$a"),
            // An `elseif`'s own condition, as coverage has it.
            ("($a) || $b", "($a) || $b"),
            ("$iffy", "$iffy"),
            ("ifs($a)", "ifs($a)"),
        ] {
            assert_eq!(condition(line), expected, "{line}");
        }
    }

    /// The lines a test is shown with, each between `|`.
    fn shown(source: &str, name: &str) -> Option<String> {
        let lines = source.split('\n').collect::<Vec<_>>();
        let located = locate(source, name)?;
        let of = |at: Vec<usize>| {
            let lines = at.into_iter().map(|at| lines[at].trim());
            lines.collect::<Vec<_>>().join("|")
        };
        let test = (located.start..=located.end).collect();
        Some(format!("{} << {}", of(test), of(located.context)))
    }

    #[test]
    fn a_test_of_phpunit_is_its_method_with_what_runs_before_it() {
        let source = r#"<?php
class Other { function testSum() {} }
final class CartTest extends TestCase
{
    protected function setUp(): void { $this->cart = new Cart(); }
    /**
     * @dataProvider sums()
     */
    public function testSum(int $of)
    {
        $of;
    }
    #[DataProvider('sums')]
    public function testAttributes() {}
    public static function sums() { return [[1]]; }
    public function helper() { new class { function testSum() {} }; }
}
trait Shared { function testShared() {} }
"#;
        let before = "final class CartTest extends TestCase|protected function setUp(): void { $this->cart = new Cart(); }";
        let sums = "public static function sums() { return [[1]]; }";
        let sum = format!("public function testSum(int $of)|{{|$of;|}} << {before}|{sums}");
        for name in [
            "CartTest::testSum",
            "Tests\\CartTest::testsum with data set #0",
            "CartTest::testSum with data set \"a::b\" (1)",
        ] {
            assert_eq!(shown(source, name).as_deref(), Some(sum.as_str()), "{name}");
        }
        let attributes = shown(source, "CartTest::testAttributes").unwrap();
        assert!(
            attributes.starts_with("#[DataProvider('sums')]|"),
            "{attributes}"
        );
        assert!(shown(source, "Shared::testShared").is_some());
        // A method of a class above, in another file.
        assert_eq!(shown(source, "CartTest::testAbove"), None);
        assert_eq!(shown(source, "tests/a.phpt"), None);
    }

    #[test]
    fn a_test_of_pest_is_the_call_with_its_words() {
        let source = r#"<?php
beforeEach(fn () => reset());
it('adds up', function () {
    expect(1)->toBe(1);
})->with([[1]]);
test('adds up', fn () => 1);
describe('a cart', function () {
    beforeEach(function () { fill(); });
    describe('empty', function () {
        it("adds up", fn () => 2);
    });
});
test($named, fn () => 3);
test()->group('a');
other('adds up');
$call('adds up');
each(fn () => it('is in another call', fn () => 4));
"#;
        let first = "beforeEach(fn () => reset());|beforeEach(function () { fill(); });";
        for (name, expected) in [
            (
                "Tests\\ATest::it adds up with data set \"(1)\"",
                "it('adds up', function () {|expect(1)->toBe(1);|})->with([[1]]); << ",
            ),
            (
                "Tests\\ATest::it adds up with (1)",
                "it('adds up', function () {|expect(1)->toBe(1);|})->with([[1]]); << ",
            ),
            ("ATest::adds up", "test('adds up', fn () => 1); << "),
            (
                "ATest::it is in another call",
                "each(fn () => it('is in another call', fn () => 4)); << ",
            ),
            (
                "ATest::`a cart` → `empty` → it adds up",
                "it(\"adds up\", fn () => 2); << describe('a cart', function () {|describe('empty', function () {|",
            ),
        ] {
            let expected = format!("{expected}{first}");
            assert_eq!(shown(source, name), Some(expected), "{name}");
        }
        assert_eq!(shown(source, "ATest::a cart"), None);
    }

    #[test]
    fn a_test_s_helpers_are_the_project_s_classes_it_names() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let write = |file: &str, text: &str| {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        };
        write("composer.json", "{}");
        write(
            "vendor/composer/autoload_psr4.php",
            "<?php\n$vendorDir = dirname(__DIR__);\n$baseDir = dirname($vendorDir);\nreturn array(\n    'Tests\\\\' => array($baseDir . '/tests'),\n    'Lib\\\\' => array($vendorDir . '/lib'),\n);\n",
        );
        for file in [
            "tests/Base.php",
            "tests/Pest.php",
            "tests/Unit/ATest.php",
            "tests/Unit/Near.php",
            "vendor/lib/Of.php",
        ] {
            write(file, "<?php\n");
        }
        let source = "<?php\nnamespace Tests\\Unit;\nuse Tests\\Base;\nuse Lib\\Of;\nclass ATest extends Base { function testA() { new Near(new Near(), new ATest(), new Of(), new Gone()); } }\n";
        let helpers = |runner| helpers(root, "tests/Unit/ATest.php", source, runner);
        assert_eq!(
            helpers("phpunit"),
            ["tests/Base.php", "tests/Unit/Near.php"]
        );
        assert_eq!(
            helpers("pest"),
            ["tests/Pest.php", "tests/Base.php", "tests/Unit/Near.php"]
        );
    }
}
