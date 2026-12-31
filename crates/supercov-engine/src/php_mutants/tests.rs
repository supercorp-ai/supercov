use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::classes::Classes;
use super::schemata::{FileMutants, on_one_line};
use super::*;

/// The PHP files under `directory`, as paths from `root`, sorted.
fn php_files(root: &Path, directory: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut directories = vec![directory.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|extension| extension == "php") {
                let path = path.strip_prefix(root).unwrap().to_string_lossy();
                files.push(path.replace('\\', "/"));
            }
        }
    }
    files.sort();
    files
}

/// Every mutant of the PHP files under `directory`, as
/// `scripts/infection-parity.php` reads them: which bytes of a file each
/// replaces with what.
fn listed_under(root: &Path, directory: &Path, with_ids: bool) -> Vec<Value> {
    let files = php_files(root, directory);
    let classes = Classes::of(root, &files);
    let mut listed = Vec::new();
    for file in files {
        let source = std::fs::read(root.join(&file)).unwrap();
        if build_php_obligations(&file, &source).is_err() || std::str::from_utf8(&source).is_err() {
            continue;
        }
        let (_, mutants) = mutants_of(&file, &source, &classes);
        let described = described(&source, &mutants);
        for (mutant, described) in mutants.iter().zip(described) {
            let line = source[..mutant.at.0]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count()
                + 1;
            let mut item = json!({
                "file": file,
                "line": line,
                "mutator": mutant.mutator,
                "start": mutant.edit.0,
                "end": mutant.edit.1,
                "text": String::from_utf8_lossy(&mutant.text),
                "shown": described.replacement,
            });
            if with_ids {
                // Join each edit to its own verdict in the timed JSONL export.
                item["id"] = Value::String(described.id(&file, mutant.mutator));
            }
            listed.push(item);
        }
    }
    listed
}

/// The project with every construct the list has a rule for, and the
/// mutants of it that Infection makes too: `scripts/infection-parity.php`
/// says so of `mutants.jsonl`, and why each other one is there.
fn fixture() -> (PathBuf, String) {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-assets/php-mutants");
    let listed = std::fs::read_to_string(assets.join("mutants.jsonl")).unwrap();
    (assets.join("fixture"), listed)
}

#[test]
fn the_fixture_s_mutants_are_those_compared_with_infection() {
    let (root, expected) = fixture();
    let listed = listed_under(&root, &root.join("src"), false)
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>();
    let expected = expected.lines().collect::<Vec<_>>();
    for (listed, expected) in listed.iter().zip(&expected) {
        assert_eq!(listed, expected);
    }
    assert_eq!(listed.len(), expected.len());
}

/// A mutant is shown with another operator where its rule is one that puts
/// one in the place of another, and under no other rule.
#[test]
fn the_mutants_with_another_operator_are_those_of_the_rules_that_swap_one() {
    let (root, _) = fixture();
    let files = php_files(&root, &root.join("src"));
    let classes = Classes::of(&root, &files);
    let mut swapped = BTreeSet::new();
    for file in &files {
        let source = std::fs::read(root.join(file)).unwrap();
        for mutant in mutants_of(file, &source, &classes).1 {
            let operator = matches!(mutant.kind, Kind::Operator(..));
            if operator {
                swapped.insert(mutant.mutator);
            }
            assert!(!operator || swaps(mutant.mutator), "{mutant:?}");
        }
    }
    assert_eq!(swapped, BTreeSet::from(SWAPS));
}

/// The mutants of a source, each as it is named and what it makes of it.
fn made(source: &str) -> Vec<String> {
    let nowhere = tempfile::tempdir().unwrap();
    let classes = Classes::of(nowhere.path(), &[]);
    let (_, mutants) = mutants_of("a.php", source.as_bytes(), &classes);
    let made = mutants.iter().map(|mutant| {
        let text = String::from_utf8_lossy(&mutant.text);
        let (start, end) = mutant.edit;
        format!(
            "{} {}{text}{}",
            mutant.mutator,
            &source[..start],
            &source[end..]
        )
    });
    made.collect()
}

/// `f(...)` and `$a->b(...)` are calls where Infection looks for one.
#[test]
fn a_function_taken_as_a_value_is_a_call() {
    let made = made(
        "<?php function a($b) { return ['k' => $b->c(...)]; } function d() { return e(...); }",
    );
    let of = |mutator: &str| made.iter().filter(|made| made.starts_with(mutator)).count();
    assert_eq!((of("ArrayItem "), of("FunctionCall ")), (1, 1), "{made:?}");
}

/// What `yield` is given ends before an `and`, and every place is the file's.
#[test]
fn a_yield_ends_before_a_low_operator() {
    assert_eq!(
        made("<?php function a($b) { $c = yield 'k' => $b and $b; }"),
        [
            "LogicalLowerAnd <?php function a($b) { $c = yield 'k' => $b or $b; }",
            "Yield_ <?php function a($b) { $c = yield 'k' > $b and $b; }",
            "YieldValue <?php function a($b) { $c = yield $b and $b; }",
        ]
    );
}

/// The points a run's manifest names for each of these files.
fn recorded(root: &Path, files: &[String]) -> BTreeMap<String, BTreeSet<String>> {
    let points = |file: &String| {
        let source = std::fs::read(root.join(file)).unwrap();
        let points = build_php_obligations(file, &source).unwrap().manifest;
        let points = points.points.into_iter().map(|point| point.id);
        (file.clone(), points.collect())
    };
    files.iter().map(points).collect()
}

/// Listed after a run, a mutant names the innermost statement and function
/// around it. A file without one is not listed, and one that is another than
/// it was in the run is said to have changed.
#[test]
fn a_run_s_files_are_listed_with_what_is_around_each_mutant() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let write = |file: &str, text: &str| std::fs::write(root.join(file), text).unwrap();
    let source = "<?php\n\nfunction a($b)\n{\n    if ($b) {\n        return static fn ($c) => $c + 1;\n    }\n    do {\n        b();\n    } while ($b < b());\n    b(2);\n}\n";
    write("a.php", source);
    write("calls.php", "<?php\n\na(1);\n");
    write("changed.php", "<?php\n\nfunction b() { return 1; }\n");
    let files = ["a.php", "calls.php", "changed.php"].map(str::to_owned);
    let mut recorded = recorded(root, &files);
    write("changed.php", "<?php\n\n\nfunction b() { return 1; }\n");
    recorded.insert("gone.php".into(), BTreeSet::new());
    let listed = crate::mutant_list::list_from_sources(root, &recorded);
    assert_eq!(listed.changed, ["changed.php", "gone.php"]);
    assert_eq!(listed.mutants.files.keys().collect::<Vec<_>>(), ["a.php"]);
    assert_eq!(
        listed.mutants.sets(),
        BTreeMap::from([(PHP.to_owned(), MUTANT_SET.to_owned())])
    );
    let points = build_php_obligations("a.php", source.as_bytes()).unwrap();
    let line = |id: &Option<String>| {
        let points = &points.manifest.points;
        let point = points.iter().find(|point| Some(&point.id) == id.as_ref());
        point.map(|point| (point.line, point.source.clone()))
    };
    let around = listed.mutants.files["a.php"].iter().map(|mutant| {
        let statement = line(&mutant.statement).unwrap();
        let function = line(&mutant.function).unwrap();
        format!(
            "{}:{} `{}` in {} `{}`, {}",
            mutant.start.0, mutant.start.1, mutant.original, statement.0, statement.1, function.0
        )
    });
    let around = around.collect::<BTreeSet<_>>();
    assert_eq!(
        around.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "10:14 `$b < b()` in 8 `do {`, 3",
            "11:5 `b(2);` in 11 `b(2);`, 3",
            "11:7 `2` in 11 `b(2);`, 3",
            "5:9 `$b` in 5 `if ($b) {`, 3",
            "6:34 `$c + 1` in 6 `$c + 1`, 6",
            "6:39 `1` in 6 `$c + 1`, 6",
            "6:9 `return static fn ($c) => $c + 1;` in 6 `return static fn ($c) => $c + 1;`, 3",
            "9:9 `b();` in 9 `b();`, 3",
        ]
    );
}

/// Every PHP file of a project's directory with all its mutants behind their
/// switches, for `php -l`: one that PHP refuses costs every mutant of a file
/// its verdict.
#[test]
#[ignore = "writes the switched files of the projects SUPERCOV_PHP_SWITCHED names"]
fn the_switched_files_of_named_projects() {
    let Ok(named) = std::env::var("SUPERCOV_PHP_SWITCHED") else {
        return;
    };
    for each in named.split(',') {
        let (project, written) = each.split_once('=').unwrap();
        let project = Path::new(project);
        let files = php_files(project, project);
        let classes = Classes::of(project, &files);
        let counts = crate::threads::parallel_map(&files, |file| {
            let source = std::fs::read(project.join(file)).unwrap();
            if build_php_obligations(file, &source).is_err()
                || std::str::from_utf8(&source).is_err()
            {
                return (0, 0);
            }
            let listed = FileMutants::of(file, &source, &classes);
            let all = (0..listed.ids.len()).collect::<Vec<_>>();
            let switched = listed.switched(&all, 1);
            let to = Path::new(written).join(file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, &switched.code).unwrap();
            (all.len(), switched.numbers.len())
        });
        let counts = counts.into_iter();
        let (all, behind) = counts.fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1));
        eprintln!("{each}: {all} mutants, {behind} behind a switch");
    }
}

/// The mutators' names for a statement in a function, by what each makes.
fn of_statement(statement: &str) -> Vec<String> {
    let source = format!("<?php function a($b) {{ {statement} }}");
    let made = made(&source);
    let made = made.iter().map(|made| {
        let made = made.replacen("<?php function a($b) { ", "", 1);
        made.strip_suffix(" }").unwrap_or(&made).to_owned()
    });
    made.collect()
}

/// Code outside every named function, and what a property's hooks give back.
#[test]
fn what_a_function_is_called_and_gives_back_counts() {
    let casts = |source: &str| {
        let made = made(source).into_iter();
        let made = made.filter(|made| made.starts_with("Cast"));
        made.count()
    };
    let strict = "<?php declare(strict_types=1); ";
    // In strict code a function takes no value of another type.
    let call = "function ($b) { f((int) $b); }";
    assert_eq!(casts(&format!("{strict} $a = {call};")), 1);
    assert_eq!(
        casts(&format!("{strict} function a() {{ return {call}; }}")),
        0
    );
    let hook = |hint: &str, name: &str| {
        let hook = format!("{name} {{ return (int) $b; }}");
        casts(&format!(
            "{strict} class A {{ public {hint} $a {{ {hook} }} }}"
        ))
    };
    assert_eq!((hook("int", "get"), hook("string", "get")), (0, 1));
    assert_eq!((hook("", "get"), hook("int", "set")), (1, 1));
}

/// However a file ends its lines, a switch holds none.
#[test]
fn a_mutant_goes_on_one_line() {
    let line =
        |code: &str| on_one_line(code.as_bytes()).map(|line| String::from_utf8(line).unwrap());
    for end in ["\n", "\r", "\r\n"] {
        let written = line(&format!("f({end}'a{end}b', $c // d{end})")).unwrap();
        assert!(!written.contains(['\n', '\r']), "{written}");
        assert!(!written.contains("//"), "{written}");
    }
    assert_eq!(line("__LINE__"), None);
}

/// A class above that nobody has could forbid a method to be less visible.
#[test]
fn a_method_below_an_unknown_class_stays_as_visible() {
    let below = |above: &str| {
        made(&format!(
            "<?php class A {above} {{ public function b() {{}} }}"
        ))
    };
    assert_eq!(below("extends B"), [""; 0]);
    let protected = "PublicVisibility <?php class A  { protected function b() {} }";
    assert_eq!(below(""), [protected]);
}

/// Two mutants with one name at one place are told apart by a number, and a
/// file that is gone has none.
#[test]
fn a_mutant_s_name_is_its_own() {
    let nowhere = tempfile::tempdir().unwrap();
    let classes = Classes::of(nowhere.path(), &[]);
    let source = b"<?php function a($b) { f($b); }";
    let twice = [0, 1].map(|_| mutants_of("a.php", source, &classes).1);
    let twice = twice.into_iter().flatten().collect::<Vec<_>>();
    let names = described(source, &twice).into_iter();
    let names = names.map(|each| each.id("a.php", "M")).collect::<Vec<_>>();
    assert_eq!(
        names,
        ["a.php:1:24-1:30:M:removed", "a.php:1:24-1:30:M:removed#2"]
    );
    let named = BTreeMap::from([(0, "gone.php:1:1-1:2:M:removed".to_owned())]);
    let gone = BTreeMap::from([("gone.php".to_owned(), named)]);
    assert!(mutated(nowhere.path(), &[], &gone).is_empty());
}

/// What is made of each statement of `statements.txt`: how a mutant is written
/// where the operators around it hold tighter or the words beside it would
/// run into it, and which of a rule's cases it leaves out.
#[test]
fn what_is_made_of_a_statement() {
    let expected = include_str!("../../test-assets/php-mutants/statements.txt");
    let statements = expected.lines().filter(|line| !line.starts_with("    "));
    let made = statements.map(|statement| {
        let made = of_statement(statement).into_iter();
        let made = made.map(|made| format!("    {made}\n"));
        format!("{statement}\n{}", made.collect::<String>())
    });
    assert_eq!(made.collect::<String>(), expected);
}

/// What a project has beside its sources: Composer's maps say where a class
/// is, and the class says who may call a method of what is below it.
#[test]
fn composer_s_maps_lead_to_the_classes_above() {
    let project = tempfile::tempdir().unwrap();
    let write = |file: &str, text: &str| {
        let file = project.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("composer.json", r#"{"config": {"vendor-dir": "libs"}}"#);
    write(
        "libs/composer/autoload_classmap.php",
        "<?php $vendorDir = dirname(__DIR__); $baseDir = dirname($vendorDir);
        return array('Mapped' => $vendorDir . '/mapped.php', 'Gone' => $baseDir . '/gone.php', 1 => 2, f() . 'a', $a . f());",
    );
    write(
        "libs/composer/autoload_psr4.php",
        "<?php return array('Lib\\\\' => array($vendorDir . '/lib/src', $baseDir . '/more'));",
    );
    write(
        "libs/composer/autoload_namespaces.php",
        "<?php return array('Old_' => array($vendorDir . '/old'), 'Older\\\\' => array($vendorDir . '/older'));",
    );
    let class = |name: &str, method: &str| {
        format!("<?php {name} {{ abstract public function {method}(); }}")
    };
    write("libs/mapped.php", &class("abstract class Mapped", "mapped"));
    write(
        "libs/lib/src/Of/It.php",
        &class("namespace Lib\\Of; interface It", "lib"),
    );
    write(
        "more/More.php",
        &class("namespace Lib; interface More", "more"),
    );
    write("libs/old/Old/One.php", &class("interface Old_One", "old"));
    write(
        "libs/older/Older/A/B_C.php",
        "<?php // not the one: an underscore leads on",
    );
    write(
        "libs/older/Older/A/B/C.php",
        &class("namespace Older\\A; interface B_C", "older"),
    );
    // A file that another one loads, which no map leads to.
    write("loaded.php", &class("namespace Its; interface Own", "own"));
    write("other.php", "<?php // Of nobody's.");
    write(
        "src/a.php",
        "<?php
namespace App;
use Lib\\{Of\\It, More, function f, const G};
use Older\\A\\B_C as C;
interface Again extends It, More, namespace\\Nobody\\Knows {}
trait T { protected function theirs() {} private function none() {} abstract protected function __construct(); }
class Above implements namespace\\Nobody\\Knows {}
class A extends \\Mapped implements Its, It, More, \\Old_One, C, \\Its\\Own {
    use T { theirs as public ours; theirs as protected; T::theirs insteadof S; theirs as again; theirs as private own; }
    use U;
}
interface Its extends It {}
final class B extends A {
    use T {}
    public function mapped() {}
    public function lib() {}
    public function more() {}
    public function old() {}
    public function older() {}
    public function own() {}
    public function mine() {}
    protected function mine_too() {}
}
",
    );
    let files = ["src/a.php".to_owned()];
    let classes = Classes::of(project.path(), &files);
    let above = |class: &str, method: &str| {
        let above = classes.above(&[class.to_owned()], method);
        above.map(|found| found.map(|found| format!("{found:?}")))
    };
    let (public, protected) = (Some("Public".to_owned()), Some("Protected".to_owned()));
    assert_eq!(above("\\Gone", "a"), Err(()));
    assert_eq!(above("App\\Above", "a"), Err(()));
    let twice = ["App\\Its", "Lib\\Of\\It"].map(str::to_owned);
    assert_eq!(
        classes.above(&twice, "lib"),
        Ok(Some(classes::Visibility::Public))
    );
    assert_eq!(above("App\\A", "ours"), Err(()), "nobody has U");
    assert_eq!(above("mapped", "mapped"), Ok(public.clone()));
    assert_eq!(above("Lib\\of\\It", "lib"), Ok(public.clone()));
    assert_eq!(above("Lib\\More", "more"), Ok(public.clone()));
    assert_eq!(above("Old_One", "old"), Ok(public.clone()));
    assert_eq!(above("Older\\A\\B_C", "older"), Ok(public.clone()));
    assert_eq!(above("Its\\Own", "own"), Ok(public));
    assert_eq!(above("App\\T", "theirs"), Ok(protected.clone()));
    assert_eq!(above("App\\T", "__construct"), Ok(protected));
    assert_eq!(above("App\\T", "none"), Ok(None));
    assert!(classes.is_a_class("app\\b") && !classes.is_a_class("App\\T"));
}

/// `SUPERCOV_INFECTION_PARITY=<project>:<directory>=<list>[,...]`: writes the
/// mutants of the PHP files in a project's directory, one to a line, for
/// `scripts/infection-parity.php` to compare with Infection's own.
#[test]
#[ignore = "writes the mutants of the projects SUPERCOV_INFECTION_PARITY names"]
fn the_mutants_of_named_projects() {
    // A run of every test, ignored ones too, names none.
    let Ok(named) = std::env::var("SUPERCOV_INFECTION_PARITY") else {
        return;
    };
    for each in named.split(',') {
        let (place, list) = each.split_once('=').unwrap();
        let (project, directory) = place.split_once(':').unwrap();
        let project = PathBuf::from(project);
        let started = std::time::Instant::now();
        let listed = listed_under(&project, &project.join(directory), true);
        eprintln!(
            "{place}: {} mutants in {:?}",
            listed.len(),
            started.elapsed()
        );
        let lines = listed.iter().map(|mutant| format!("{mutant}\n"));
        std::fs::write(list, lines.collect::<String>()).unwrap();
    }
}

/// What PHP counts or warns of as it reads a file is no switch's: how many
/// loops a `break` leaves, and a `continue` in a `switch`.
#[test]
fn a_file_with_its_switches_is_one_that_php_takes() {
    let source = "<?php function a($b) {
        foreach ($b as $c) {
            foreach ($c as $d) { if ($d) { break 2; } if (!$d) { continue 2; } break; }
            switch ($c) { case 1: if ($c) { break; } b(); break; default: b(); }
        }
    }";
    let nowhere = tempfile::tempdir().unwrap();
    let classes = Classes::of(nowhere.path(), &[]);
    let listed = FileMutants::of("a.php", source.as_bytes(), &classes);
    let all = (0..listed.ids.len()).collect::<Vec<_>>();
    let switched = listed.switched(&all, 1);
    let alone = all.iter().filter(|index| switched.alone(**index).is_some());
    let alone = alone.map(|index| listed.ids[*index].as_str());
    assert_eq!(
        alone.collect::<Vec<_>>(),
        [
            "a.php:3:50-3:51:DecrementInteger:1",
            "a.php:3:50-3:51:IncrementInteger:3",
            "a.php:3:75-3:76:DecrementInteger:1",
            "a.php:3:75-3:76:IncrementInteger:3",
            "a.php:4:45-4:51:Break_:continue;",
        ]
    );
}

/// What a program does, as its tree says it: without parentheses, braces and
/// what only counts turns, and of each switch what `active` has it do.
struct Shape<'s> {
    source: &'s [u8],
    active: u32,
    written: String,
}

impl Shape<'_> {
    fn of(source: &[u8], active: u32) -> String {
        Self::each(source, &[active]).remove(0)
    }

    /// What it does with each of `active` on.
    fn each(source: &[u8], active: &[u32]) -> Vec<String> {
        let arena = bumpalo::Bump::new();
        let program = parse(&arena, "a.php", source);
        let text = String::from_utf8_lossy(source);
        assert!(!program.has_errors(), "{:?}\n{text}", program.errors);
        let shapes = active.iter().map(|active| {
            let mut shape = Shape {
                source,
                active: *active,
                written: String::new(),
            };
            shape.read(Node::Program(program));
            shape.written
        });
        shapes.collect()
    }

    fn text(&self, node: &impl mago_span::HasSpan) -> String {
        let (start, end) = range(node);
        String::from_utf8_lossy(&self.source[start..end]).into_owned()
    }

    /// Whether the switch with this condition is on, if it is one.
    fn is_on(&self, condition: &Expression) -> Option<bool> {
        let text = self.text(condition);
        let text = text.replace("\\PHPUnit_Supercov::$m", "$__sm");
        let numbers = text.split("&&").map(|part| {
            let part = part.strip_prefix("$__sm")?;
            let number = part.trim_start_matches(['=', '<', '>']);
            let active = i64::from(self.active) - number.parse::<i64>().unwrap();
            Some(match &part[..part.len() - number.len()] {
                "===" => active == 0,
                ">=" => active >= 0,
                "<=" => active <= 0,
                other => panic!("{other}"),
            })
        });
        numbers
            .collect::<Option<Vec<_>>>()
            .map(|all| !all.contains(&false))
    }

    fn read(&mut self, node: Node) {
        use mago_syntax::ast::{Call, IfBody, Statement};
        match node {
            Node::Conditional(conditional) => {
                if let Some(on) = self.is_on(conditional.condition) {
                    let chosen = if on {
                        conditional.then.unwrap()
                    } else {
                        conditional.r#else
                    };
                    return self.read(Node::Expression(chosen));
                }
            }
            Node::If(statement) => {
                if let (Some(on), IfBody::Statement(body)) =
                    (self.is_on(statement.condition), &statement.body)
                {
                    let otherwise = body.else_clause.as_ref().map(|clause| clause.statement);
                    let chosen = if on { Some(body.statement) } else { otherwise };
                    return self.read(Node::Statement(chosen.unwrap()));
                }
            }
            Node::ExpressionStatement(statement) => {
                let text = self.text(statement);
                if text.starts_with("$__sm=") || text.starts_with("--\\PHPUnit_Supercov") {
                    return;
                }
            }
            Node::Call(Call::StaticMethod(call))
                if self.text(call).starts_with("\\PHPUnit_Super") =>
            {
                let arguments = call.argument_list.arguments.as_slice();
                let Expression::Call(call) = arguments[0].value() else {
                    panic!("only calls are given to it");
                };
                return self.read(Node::Call(call));
            }
            Node::Literal(Literal::String(string)) => {
                self.written.push_str(&format!("{:?}", string.value));
                return;
            }
            Node::Statement(Statement::Noop(_)) | Node::Terminator(_) => return,
            _ => {}
        }
        let mut children = Vec::new();
        node.visit_children(|child| children.push(child));
        if matches!(
            node,
            Node::Expression(_) | Node::Statement(_) | Node::Parenthesized(_) | Node::Block(_)
        ) && (!children.is_empty() || matches!(node, Node::Block(_)))
        {
            children.into_iter().for_each(|child| self.read(child));
            return;
        }
        self.written.push_str(&format!("({:?} ", node.kind()));
        if children.is_empty() {
            // An array with nothing in it but a comment has the comment.
            let text = match node {
                Node::Array(_) => "[]".to_owned(),
                _ => self.text(&node),
            };
            self.written.push_str(&text.replace('\n', "\\n"));
        }
        children.into_iter().for_each(|child| self.read(child));
        self.written.push_str(")\n");
    }
}

/// The first line that two trees do not have in common, with some around it.
fn difference(expected: &str, made: &str) -> Option<String> {
    let lines = |tree: &str| tree.lines().map(str::to_owned).collect::<Vec<_>>();
    let (expected, made) = (lines(expected), lines(made));
    let same = expected.iter().zip(&made).take_while(|(a, b)| a == b);
    let at = same.count();
    let around = |lines: &[String]| {
        let from = at.saturating_sub(8);
        let to = (at + 8).min(lines.len());
        lines[from..to].join(" ")
    };
    (expected != made).then(|| format!("{}\n   {}", around(&expected), around(&made)))
}

/// That each mutant of a file does behind its switch, or in a file of its
/// own, what the changed source does, and that no switch does anything where
/// it is off. Returns how many there are and how many have a file of their
/// own.
fn check_switches(root: &Path, file: &str, classes: &Classes) -> (usize, usize) {
    let source = std::fs::read(root.join(file)).unwrap();
    let (text, mutants) = mutants_of(file, &source, classes);
    let listed = FileMutants::of(file, &source, classes);
    let all = (0..mutants.len()).collect::<Vec<_>>();
    let switched = listed.switched(&all, 7);
    let lines = |code: &[u8]| code.iter().filter(|byte| **byte == b'\n').count();
    assert_eq!(lines(&switched.code), lines(&source), "{file}");
    let on = switched.numbers.iter();
    let (places, on): (Vec<_>, Vec<_>) = on.map(|(index, number)| (*index, *number)).unzip();
    let shapes = Shape::each(&switched.code, &on);
    let shapes = places.into_iter().zip(shapes).collect::<HashMap<_, _>>();
    let off = difference(&Shape::of(&text, 0), &Shape::of(&switched.code, 0));
    let mut wrong = off.into_iter().collect::<Vec<_>>();
    for (index, mutant) in mutants.iter().enumerate() {
        let (start, end) = mutant.read;
        let expected = [&text[..start], &mutant.text, &text[end..]].concat();
        let alone = switched.alone(index).map(|alone| Shape::of(&alone, 0));
        assert_ne!(alone.is_some(), shapes.contains_key(&index), "{mutant:?}");
        let made = alone.as_ref().or_else(|| shapes.get(&index)).unwrap();
        let differs = difference(&Shape::of(&expected, 0), made);
        wrong.extend(differs.map(|differs| format!("{}\n   {differs}", listed.ids[index])));
    }
    assert!(
        wrong.is_empty(),
        "{file}: {}\n{}",
        wrong.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
    (mutants.len(), mutants.len() - switched.numbers.len())
}

/// The places of an array too long to be written for each of its mutants.
fn long(items: usize) -> String {
    let items = (0..items).map(|item| format!("'a{item}' => $a->item{item}"));
    let items = items.collect::<Vec<_>>().join(", ");
    format!("<?php function a($a) {{ return [{items}]; }}")
}

/// Every mutant of what the two directories have, one for each construct the
/// list has a rule for, the other for each place that a switch may not take.
#[test]
fn a_switch_does_what_its_mutant_would() {
    let (root, _) = fixture();
    let switches = root.with_file_name("switches");
    let written = tempfile::tempdir().unwrap();
    std::fs::write(written.path().join("long.php"), long(400)).unwrap();
    for (root, expected) in [
        (root.as_path(), (1819, 108)),
        (switches.as_path(), (257, 29)),
        (written.path(), (402, 401)),
    ] {
        let files = php_files(root, root);
        let classes = Classes::of(root, &files);
        let own = crate::threads::parallel_map(&files, |file| check_switches(root, file, &classes));
        let own = own.into_iter();
        let own = own.fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1));
        assert_eq!(own, expected, "{}", root.display());
    }
}
