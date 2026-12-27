//! What a class has from above, so a method is not made less visible than PHP
//! takes: it refuses the whole class then.
//!
//! A project's files say what they declare. The classes they name beside that
//! are PHP's own or are in files Composer's autoloader finds, and those name
//! more.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use mago_syntax::ast::{
    BinaryOperator, ClassLikeMember, Expression, Extends, Identifier, Implements, Literal,
    MaybeTypedUseItem, Modifier, Node, TraitUseAdaptation, TraitUseSpecification, UseItem,
    UseItems,
};

use crate::php_instrumenter::parse;
use crate::php_project::{files_below, json_of, upwards};

/// PHP's own classes, written by `scripts/php-classes.mjs`.
const BUILT_IN: &[u8] = include_bytes!("built-in.php");

/// Who may call a method that not only its own class can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Visibility {
    Protected,
    Public,
}

struct Class {
    /// Neither an interface nor a trait.
    is_class: bool,
    /// The names, in full, of what it has methods from.
    above: Vec<String>,
    methods: HashMap<String, Visibility>,
}

/// Classes by their names in full, in lower case.
pub(super) struct Classes {
    known: HashMap<String, Class>,
}

fn written(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

/// How a file's names are read: its namespace, and what it imports.
#[derive(Default)]
pub(crate) struct Names {
    namespace: String,
    imports: HashMap<String, String>,
}

impl Names {
    /// Takes note of a `namespace` or a `use`.
    pub(crate) fn read(&mut self, node: &Node) {
        match node {
            Node::Namespace(namespace) => {
                self.namespace = namespace
                    .name
                    .as_ref()
                    .map_or_else(String::new, |name| written(name.value()));
                self.imports.clear();
            }
            Node::Use(imported) => match &imported.items {
                UseItems::Sequence(items) => {
                    items.items.iter().for_each(|item| self.import("", item));
                }
                UseItems::MixedList(list) => {
                    let group = written(list.namespace.value()) + "\\";
                    list.items
                        .iter()
                        .filter(|MaybeTypedUseItem { r#type: kind, .. }| kind.is_none())
                        .for_each(|item| self.import(&group, &item.item));
                }
                // Functions and constants.
                UseItems::TypedSequence(_) | UseItems::TypedList(_) => {}
            },
            _ => {}
        }
    }

    fn import(&mut self, group: &str, item: &UseItem) {
        let name = group.to_owned() + &written(item.name.value());
        let name = name.trim_start_matches('\\').to_owned();
        let alias = match &item.alias {
            Some(alias) => written(alias.identifier.value),
            None => name.rsplit('\\').next().unwrap_or_default().to_owned(),
        };
        self.imports.insert(alias.to_ascii_lowercase(), name);
    }

    /// A class's name in full.
    pub(crate) fn full(&self, name: &Identifier) -> String {
        let name = written(name.value());
        if let Some(name) = name.strip_prefix('\\') {
            return name.to_owned();
        }
        let (first, rest) = name.split_at(name.find('\\').unwrap_or(name.len()));
        if first.eq_ignore_ascii_case("namespace") {
            return format!("{}{rest}", self.namespace);
        }
        if let Some(imported) = self.imports.get(&first.to_ascii_lowercase()) {
            return format!("{imported}{rest}");
        }
        self.own(&name)
    }

    /// The name in full of what is declared here.
    fn own(&self, name: &str) -> String {
        if self.namespace.is_empty() {
            name.to_owned()
        } else {
            format!("{}\\{name}", self.namespace)
        }
    }

    /// The names in full of what a class says it is.
    pub(super) fn above(
        &self,
        extends: Option<&Extends>,
        implements: Option<&Implements>,
    ) -> Vec<String> {
        let extends = extends.into_iter().flat_map(|extends| extends.types.iter());
        let implements = implements
            .into_iter()
            .flat_map(|implements| implements.types.iter());
        extends
            .chain(implements)
            .map(|name| self.full(name))
            .collect()
    }
}

/// What a file declares, and the classes it names whose methods or kind
/// matter to its mutants.
#[derive(Default)]
struct Read {
    declared: Vec<(String, Class)>,
    named: Vec<String>,
}

impl Read {
    fn of(file: &str, source: &[u8]) -> Self {
        let arena = bumpalo::Bump::new();
        let mut names = Names::default();
        let mut found = Self::default();
        let mut open = vec![Node::Program(parse(&arena, file, source))];
        loop {
            let Some(node) = open.pop() else {
                return found;
            };
            names.read(&node);
            found.read(&names, &node);
            let from = open.len();
            node.visit_children(|child| open.push(child));
            open[from..].reverse();
        }
    }

    fn read(&mut self, names: &Names, node: &Node) {
        let (name, is_class, mut above, members) = match node {
            Node::Class(class) => (
                &class.name,
                true,
                names.above(class.extends.as_ref(), class.implements.as_ref()),
                class.members.as_slice(),
            ),
            Node::Enum(class) => (
                &class.name,
                true,
                names.above(None, class.implements.as_ref()),
                class.members.as_slice(),
            ),
            Node::Interface(class) => (
                &class.name,
                false,
                names.above(class.extends.as_ref(), None),
                class.members.as_slice(),
            ),
            Node::Trait(class) => (&class.name, false, Vec::new(), class.members.as_slice()),
            Node::AnonymousClass(class) => {
                self.named
                    .extend(names.above(class.extends.as_ref(), class.implements.as_ref()));
                return;
            }
            Node::Binary(binary) => {
                if let (BinaryOperator::Instanceof(_), Expression::Identifier(name)) =
                    (&binary.operator, binary.rhs)
                {
                    self.named.push(names.full(name));
                }
                return;
            }
            _ => return,
        };
        let mut methods = HashMap::new();
        for member in members {
            match member {
                ClassLikeMember::Method(method) => {
                    let name = written(method.name.value).to_ascii_lowercase();
                    let has = |wanted: fn(&Modifier) -> bool| method.modifiers.iter().any(wanted);
                    // Only a constructor that has to be written is one that
                    // PHP compares another with.
                    if !has(|modifier| modifier.is_private())
                        && (name != "__construct" || method.is_abstract())
                    {
                        let visibility = if has(|modifier| modifier.is_protected()) {
                            Visibility::Protected
                        } else {
                            Visibility::Public
                        };
                        methods.insert(name, visibility);
                    }
                }
                ClassLikeMember::TraitUse(used) => {
                    above.extend(used.trait_names.iter().map(|name| names.full(name)));
                    if let TraitUseSpecification::Concrete(specification) = &used.specification {
                        for adaptation in &specification.adaptations {
                            if let TraitUseAdaptation::Alias(adaptation) = adaptation
                                && let Some(alias) = &adaptation.alias
                            {
                                let is_protected = adaptation
                                    .visibility
                                    .as_ref()
                                    .is_some_and(|modifier| modifier.is_protected());
                                let visibility = if is_protected {
                                    Visibility::Protected
                                } else {
                                    Visibility::Public
                                };
                                methods
                                    .insert(written(alias.value).to_ascii_lowercase(), visibility);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.named.extend(above.iter().cloned());
        let class = Class {
            is_class,
            above,
            methods,
        };
        self.declared.push((names.own(&written(name.value)), class));
    }
}

impl Classes {
    /// The classes `files` declare, and those they name, wherever they are.
    pub(super) fn of(root: &Path, files: &[String]) -> Self {
        let mut classes = Self {
            known: HashMap::new(),
        };
        let mut named = classes.add(Read::of("built-in.php", BUILT_IN));
        let read = crate::threads::parallel_map(files, |file| {
            let source = std::fs::read(root.join(file)).unwrap_or_default();
            Read::of(file, &source)
        });
        for file in read {
            named.extend(classes.add(file));
        }
        let composer = Composer::of(root, files);
        let mut asked = HashSet::new();
        let mut lost = Vec::new();
        let mut searched = false;
        loop {
            let Some(name) = named.pop() else {
                if lost.is_empty() || std::mem::replace(&mut searched, true) {
                    return classes;
                }
                let found = elsewhere(root, files, &lost).into_iter();
                named.extend(found.flat_map(|file| classes.add(file)));
                continue;
            };
            let key = name.to_ascii_lowercase();
            if classes.known.contains_key(&key) || !asked.insert(key) {
                continue;
            }
            match composer
                .file_of(&name)
                .and_then(|file| std::fs::read(file).ok())
            {
                Some(source) => named.extend(classes.add(Read::of(&name, &source))),
                None => lost.push(name),
            }
        }
    }

    /// Takes in what a file declares, and gives back what it names.
    fn add(&mut self, read: Read) -> Vec<String> {
        // The first of a name is the one: PHP has no two.
        for (name, class) in read.declared {
            self.known.entry(name.to_ascii_lowercase()).or_insert(class);
        }
        read.named
    }

    /// Whether a name is a class's, not an interface's or a trait's.
    pub(super) fn is_a_class(&self, name: &str) -> bool {
        self.known
            .get(&name.to_ascii_lowercase())
            .is_some_and(|class| class.is_class)
    }

    /// How visible a method of this name has to stay in a class that has
    /// these above it, if they have it at all. `Err` where one of them is not
    /// known.
    pub(super) fn above(&self, names: &[String], method: &str) -> Result<Option<Visibility>, ()> {
        let mut open = names.iter().collect::<Vec<_>>();
        let mut seen = HashSet::new();
        let mut found = None;
        loop {
            let Some(name) = open.pop() else {
                return Ok(found);
            };
            let name = name.to_ascii_lowercase();
            let class = self.known.get(&name).ok_or(())?;
            if seen.insert(name) {
                found = found.max(class.methods.get(method).copied());
                open.extend(&class.above);
            }
        }
    }
}

/// What the project's other files declare that name one of these classes: a
/// file can load another by itself, without an autoloader.
fn elsewhere(root: &Path, files: &[String], lost: &[String]) -> Vec<Read> {
    let read = files.iter().collect::<HashSet<_>>();
    let mut others = files_below(root, "").unwrap_or_default();
    others.retain(|file| file.ends_with(".php") && !read.contains(file));
    let names = lost
        .iter()
        .map(|name| name.rsplit('\\').next().unwrap_or_default())
        .map(|name| memchr::memmem::Finder::new(name.as_bytes()))
        .collect::<Vec<_>>();
    crate::threads::parallel_map(&others, |file| {
        let source = std::fs::read(root.join(file)).unwrap_or_default();
        let named = names.iter().any(|name| name.find(&source).is_some());
        named.then(|| Read::of(file, &source))
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Where Composer's autoloaders look for a class.
#[derive(Default)]
pub(crate) struct Composer {
    /// Where each class is that has a file of its own named for it, by its
    /// name in lower case.
    files: HashMap<String, PathBuf>,
    /// The directories for the names that begin so, and whether the whole
    /// name leads on from there.
    prefixes: Vec<(String, PathBuf, bool)>,
}

impl Composer {
    /// The autoloaders in and above the directories of `files`.
    pub(crate) fn of(root: &Path, files: &[String]) -> Self {
        let mut found = Self::default();
        let directories = files
            .iter()
            .flat_map(|file| upwards(file).skip(1))
            .collect::<BTreeSet<_>>();
        for directory in directories {
            let base = root.join(directory);
            let json = json_of(&base.join("composer.json"));
            let vendor = base.join(json["config"]["vendor-dir"].as_str().unwrap_or("vendor"));
            let mapped = |file: &str| mapped(&base, &vendor, &vendor.join("composer").join(file));
            for (name, path) in mapped("autoload_classmap.php") {
                found.files.insert(name.to_ascii_lowercase(), path);
            }
            for (file, whole) in [
                ("autoload_psr4.php", false),
                ("autoload_namespaces.php", true),
            ] {
                let directories = mapped(file).into_iter();
                found
                    .prefixes
                    .extend(directories.map(|(prefix, path)| (prefix, path, whole)));
            }
        }
        // The longest one that fits is asked first.
        found
            .prefixes
            .sort_by_key(|(prefix, _, _)| std::cmp::Reverse(prefix.len()));
        found
    }

    /// The file a class is in, by its name in full.
    pub(crate) fn file_of(&self, name: &str) -> Option<PathBuf> {
        if let Some(file) = self.files.get(&name.to_ascii_lowercase()) {
            return Some(file.clone());
        }
        self.prefixes.iter().find_map(|(prefix, directory, whole)| {
            let rest = name.strip_prefix(prefix.as_str())?;
            let path = if *whole {
                // An underscore in the class's own name leads on as well.
                let own = name.rfind('\\').map_or(0, |at| at + 1);
                name[..own].replace('\\', "/") + &name[own..].replace('_', "/")
            } else {
                rest.replace('\\', "/")
            };
            Some(directory.join(path + ".php")).filter(|file| file.is_file())
        })
    }
}

/// What one of the files maps that Composer writes for its autoloader:
/// `return array('App\\' => array($baseDir . '/src'));`
fn mapped(base: &Path, vendor: &Path, file: &Path) -> Vec<(String, PathBuf)> {
    let source = std::fs::read(file).unwrap_or_default();
    let arena = bumpalo::Bump::new();
    let mut found = Vec::new();
    let mut key = String::new();
    let mut open = vec![Node::Program(parse(&arena, "autoload.php", &source))];
    let text = |expression: &Expression| match expression {
        Expression::Literal(Literal::String(string)) => string.value.map(written),
        _ => None,
    };
    loop {
        let Some(node) = open.pop() else {
            return found;
        };
        if let Node::KeyValueArrayElement(item) = node
            && let Some(name) = text(item.key)
        {
            key = name;
        }
        if let Node::Binary(binary) = node
            && let Some(name) = super::tree::variable_name(binary.lhs)
            && let Some(path) = text(binary.rhs)
        {
            let from = if name == b"$vendorDir" { vendor } else { base };
            found.push((key.clone(), from.join(path.trim_start_matches('/'))));
        }
        let from = open.len();
        node.visit_children(|child| open.push(child));
        open[from..].reverse();
    }
}
