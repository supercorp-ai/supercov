// Writes what the PHP mutation rules know of PHP's own classes: what each
// extends and implements, and its methods that a class below can declare again.
//
//   node scripts/php-classes.mjs <a php-src checkout> > crates/supercov-engine/src/php_mutants/built-in.php
//
// PHP declares its classes in `*.stub.php` files, one method to a line.
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const root = process.argv[2];
const stubs = readdirSync(root, { recursive: true })
  .map((file) => file.replaceAll("\\", "/"))
  .filter((file) => file.endsWith(".stub.php") && !/zend_test|dl_test|skeleton/.test(file))
  .sort();

const namespaces = new Map();
for (const file of stubs) {
  const text = readFileSync(join(root, file), "utf8").replaceAll(/\/\*[\s\S]*?\*\//g, "");
  let namespace = "";
  let methods;
  for (const line of text.split("\n").map((each) => each.trim())) {
    const inside = /^namespace\s*([\w\\]*)/.exec(line);
    if (inside) namespace = inside[1];
    const declared = /^((?:final |abstract |readonly )*)(class|interface|trait|enum) (\w+)(?::\s*\w+)?(.*?)\s*\{?\s*\}?$/.exec(line);
    if (declared) {
      const [, modifiers, kind, name, above] = declared;
      methods = [];
      const final = modifiers.includes("final") || kind === "enum";
      if (!namespaces.has(namespace)) namespaces.set(namespace, new Map());
      const declaration = { kind: kind === "enum" ? "class" : kind, name, above, methods, final };
      if (!namespaces.get(namespace).has(name)) namespaces.get(namespace).set(name, declaration);
      continue;
    }
    // What names no visibility is a function of its own, after the last class.
    const method = /^((?:(?:public|protected|private|static|final|abstract) )+)function &?(\w+)\(/.exec(line);
    if (method && methods) {
      const [, modifiers, name] = method;
      if (/private|final/.test(modifiers)) continue;
      if (name.startsWith("__") && !(name === "__construct" && modifiers.includes("abstract"))) continue;
      methods.push(`${modifiers.includes("protected") ? "protected " : ""}function ${name}();`);
    }
  }
}

// A stub can name PHP's own class without the `\\` that its namespace asks for.
const known = (namespace, name) => namespaces.get(namespace)?.has(name);
for (const [namespace, classes] of namespaces)
  for (const declaration of classes.values())
    declaration.above = declaration.above.replaceAll(/(?<![\\\w])\w+(?![\\\w])/g, (name) =>
      namespace && !known(namespace, name) && known("", name) ? `\\${name}` : name);

let written = "<?php\n// PHP's own classes, written by scripts/php-classes.mjs from php-src's stubs.\n";
for (const [namespace, classes] of [...namespaces].sort(([a], [b]) => (a < b ? -1 : 1))) {
  written += `namespace ${namespace}${namespace ? " " : ""}{\n`;
  for (const { kind, name, above, methods, final } of [...classes.values()].sort((a, b) => (a.name < b.name ? -1 : 1)))
    written += `${kind} ${name}${above} {${final ? "" : methods.join(" ")}}\n`;
  written += "}\n";
}
process.stdout.write(written);
