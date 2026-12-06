//! `--capture-values`: every call of a measured JavaScript function recorded
//! with its arguments, `this`, result or thrown value and the calls it made
//! outside the measured code, read back with `runs <run> values`.

mod common;

use common::Project;
use serde_json::{Value, json};

const LIB: &str = r#"import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";

export function apiKeysOf(headers) {
  const raw = headers["x-api-key"] || process.env.FIXTURE_KEY_LIST || "";
  return raw.split(",").filter(Boolean);
}

export function pair(a, b) {
  return [a, b];
}

export function link(node) {
  node.self = node;
  return node;
}

export async function loadJson(path) {
  const text = await readFile(path, "utf8");
  return JSON.parse(text);
}

export async function missing(path) {
  return await readFile(path, "utf8");
}

export function fail(message) {
  throw new TypeError(message);
}

export function shapes() {
  return {
    n: -0,
    nan: NaN,
    big: 10n,
    u: undefined,
    holes: [1, , 3],
    date: new Date(0),
    re: /a+/gi,
    map: new Map([["k", 1]]),
    set: new Set([2]),
    bytes: Buffer.from("hi"),
  };
}

export function touch(value) {
  return typeof value;
}

export function secret(token) {
  return token.length;
}

export class Counter {
  constructor(start) {
    this.count = start;
  }
  add(n) {
    this.count += n;
    return this.count;
  }
}

export const double = (x) => x * 2;

export const area = ({ w, h = 1 }) => w * h;

export function readConfig() {
  return readFileSync(new URL("../config.txt", import.meta.url), "utf8").trim();
}

export function reader() {
  return readFileSync;
}

export function viaArgument(read, path) {
  return read(path, "utf8");
}

export function relay(logger, emitter) {
  logger.info("relay", emitter.eventNames().length);
  return emitter.listenerCount("x") + logger.level + (emitter.captureRejections ? 1 : 0);
}
"#;

const CLI: &str = r#"import { apiKeysOf } from "./lib.js";
console.log(apiKeysOf({ "x-api-key": process.argv[2] }).length);
"#;

const TESTS: &str = r#"import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { EventEmitter } from "node:events";
import { fileURLToPath } from "node:url";
import * as lib from "../src/lib.js";

test("api keys", () => {
  assert.deepEqual(lib.apiKeysOf({ "x-api-key": "a,b" }), ["a", "b"]);
  assert.deepEqual(lib.apiKeysOf({}), []);
});

test("shared and cyclic", () => {
  const shared = { v: 1 };
  assert.equal(lib.pair(shared, shared)[0], shared);
  const node = lib.link({ name: "n" });
  assert.equal(node.self, node);
});

test("async", async () => {
  const path = fileURLToPath(new URL("../data.json", import.meta.url));
  assert.deepEqual(await lib.loadJson(path), { ok: true });
  await assert.rejects(lib.missing(path + ".absent"), { code: "ENOENT" });
});

test("throws", () => {
  assert.throws(() => lib.fail("nope"), TypeError);
});

test("shapes", () => {
  assert.equal(lib.shapes().map.get("k"), 1);
  assert.equal(lib.readConfig(), "configured");
});

test("functions an import gave", () => {
  const path = fileURLToPath(new URL("../config.txt", import.meta.url));
  assert.equal(lib.viaArgument(lib.reader(), path), "configured\n");
});

test("nothing of the program runs", () => {
  let reads = 0;
  let serialized = 0;
  let traps = 0;
  const watched = {
    get secret() {
      reads += 1;
      return "x";
    },
    toJSON() {
      serialized += 1;
      return {};
    },
  };
  const trap = () => {
    traps += 1;
  };
  const proxy = new Proxy({}, {
    get: trap,
    ownKeys() { trap(); return []; },
    getOwnPropertyDescriptor: trap,
    getPrototypeOf() { trap(); return Object.prototype; },
  });
  assert.equal(lib.touch(watched), "object");
  assert.equal(lib.touch(proxy), "object");
  assert.deepEqual([reads, serialized, traps], [0, 0, 0]);
});

test("redaction", () => {
  const token = process.env.FIXTURE_API_TOKEN;
  assert.equal(lib.secret(token), token.length);
  assert.equal(lib.secret("Bearer abcdefghijklmnop"), 23);
});

test("limits", () => {
  for (let i = 0; i < 10; i += 1) lib.double(i);
  for (let i = 0; i < 5; i += 1) lib.double(1);
});

test("class and arrow parameters", () => {
  const counter = new lib.Counter(1);
  assert.equal(counter.add(2), 3);
  assert.equal(lib.area({ w: 2 }), 2);
  assert.equal(lib.area.length, 1);
});

test("fakes and hosts", () => {
  const logged = [];
  const logger = { info: (...a) => { logged.push(a); return a.length; }, level: 1 };
  assert.equal(lib.relay(logger, new EventEmitter()), 1);
  assert.deepEqual(logged, [["relay", 0]]);
});

test("child process", () => {
  const cli = fileURLToPath(new URL("../src/cli.js", import.meta.url));
  assert.equal(execFileSync(process.execPath, [cli, "c,d,e"], { encoding: "utf8" }).trim(), "3");
});
"#;

const TOKEN: &str = "fixture-token-5b1d2c9e7a";

fn project(label: &str) -> Project {
    let project = Project::empty(label);
    project.write(
        "package.json",
        r#"{ "name": "values", "private": true, "type": "module", "scripts": { "test": "node --test" } }"#,
    );
    project.write("src/lib.js", LIB);
    project.write("src/cli.js", CLI);
    project.write("test/lib.test.js", TESTS);
    project.write("data.json", "{\"ok\":true}\n");
    project.write("config.txt", "configured\n");
    project.write(".gitignore", ".supercov\n");
    project.git(&["init", "-q"]);
    project.commit("values");
    project
}

fn kept_source(project: &Project, relative: &str) -> String {
    let name = project.root.file_name().unwrap();
    let path = project
        .root
        .join(".supercov/workspaces/workspace")
        .join(name)
        .join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn records(project: &Project, filter: &[&str]) -> Vec<Value> {
    let mut args = vec!["runs", "latest", "values"];
    args.extend_from_slice(filter);
    project
        .supercov(&args)
        .succeeds()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {line}")))
        .collect()
}

/// Everything but the test's id, which is a digest of where the test is,
/// and the environment's number, checked on its own.
fn without_test(mut record: Value) -> Value {
    let object = record.as_object_mut().unwrap();
    object
        .remove("env")
        .expect("every record names its environment");
    let test = object.remove("test").expect("every record names its test");
    assert!(test.is_string(), "a record with no test: {record}");
    record
}

fn one(records: &[Value], function: &str) -> Value {
    let found = records
        .iter()
        .filter(|record| record["fn"] == function)
        .collect::<Vec<_>>();
    assert_eq!(found.len(), 1, "records of {function}: {found:?}");
    without_test(found[0].clone())
}

/// Off by default: the instrumented copy has no capture code, the suite
/// passes, and the run has no values to give.
#[test]
fn without_the_option_nothing_is_captured() {
    let project = project("values-off");
    project
        .supercov_with(
            &["--", "node", "--test"],
            &[
                ("SUPERCOV_KEEP_WORKSPACE", "1"),
                ("FIXTURE_API_TOKEN", TOKEN),
            ],
        )
        .succeeds();
    let source = kept_source(&project, "src/lib.js");
    assert!(!source.contains("captureEnter"), "{source}");
    assert!(!source.contains("__scV"), "{source}");
    let refused = project.supercov(&["runs", "latest", "values"]).exits(1);
    assert!(refused.contains("This run recorded no values"), "{refused}");
}

/// With the option, each call is recorded as the program saw it, and the
/// program behaves as it does without: the suite's own checks that no
/// getter, `toJSON` or proxy trap ran pass under capture.
#[test]
fn calls_are_recorded_with_their_values_and_effects() {
    let project = project("values-on");
    project
        .supercov_with(
            &["--capture-values", "--", "node", "--test"],
            &[
                ("SUPERCOV_KEEP_WORKSPACE", "1"),
                ("SUPERCOV_CAPTURE_CALLS", "3"),
                ("FIXTURE_API_TOKEN", TOKEN),
            ],
        )
        .succeeds();
    assert!(kept_source(&project, "src/lib.js").contains("captureEnter"));
    let mut all = records(&project, &[]);
    // The environments first, each once, numbered; then the calls, each
    // naming its environment.
    let environments = all
        .iter()
        .take_while(|record| record["kind"] == "environment")
        .cloned()
        .collect::<Vec<_>>();
    all.drain(..environments.len());
    assert!(!environments.is_empty(), "no environment: {all:?}");
    for (number, environment) in environments.iter().enumerate() {
        assert_eq!(environment["v"], 1, "{environment}");
        assert_eq!(environment["env"], number, "{environment}");
        let values = &environment["values"];
        assert_eq!(
            values["process.platform"],
            std::env::consts::OS
                .replace("macos", "darwin")
                .replace("windows", "win32")
                .as_str(),
            "{environment}"
        );
        assert!(
            values["process.version"]
                .as_str()
                .is_some_and(|v| v.starts_with('v')),
            "{environment}"
        );
        assert!(values["process.cwd()"].is_string(), "{environment}");
        assert!(values["os.EOL"].is_string(), "{environment}");
        assert!(values["path.sep"].is_string(), "{environment}");
        assert_eq!(
            values["process.env"]["FIXTURE_API_TOKEN"],
            json!({"$":"redacted"}),
            "{environment}"
        );
        assert!(
            values["process.env"]
                .get("SUPERCOV_CAPTURE_CALLS")
                .is_none(),
            "{environment}"
        );
    }
    for record in &all {
        assert_eq!(record["v"], 1, "{record}");
        assert_eq!(record["file"], "src/lib.js", "{record}");
        let env = record["env"].as_u64().expect("an environment") as usize;
        assert!(env < environments.len(), "{record}");
    }
    // Filtering keeps the environments.
    let filtered = records(&project, &["--fn", "double"]);
    assert_eq!(filtered[..environments.len()], environments[..]);

    // Arguments snapshot at entry, before the function changes them; the
    // result at exit, its cycle a reference to the id its first occurrence
    // carries. Called off the module's namespace, that is its `this`.
    assert_eq!(
        one(&all, "link"),
        json!({"v":1,"file":"src/lib.js","fn":"link","line":13,"export":"link",
            "this":{"$":"class","name":"Module","props":[]},
            "args":[{"$":"object","props":[["name","n"]]}],
            "result":{"$":"object","id":1,"props":[["name","n"],["self",{"$":"ref","id":1}]]},
            "effects":[]})
    );
    // One object passed twice is one object.
    assert_eq!(
        one(&all, "pair")["args"],
        json!([{"$":"object","id":1,"props":[["v",1]]},{"$":"ref","id":1}])
    );
    // A throw.
    assert_eq!(
        one(&all, "fail")["throw"],
        json!({"$":"error","name":"TypeError","message":"nope","props":[]})
    );
    // An async function's settled value, and the calls it awaited, settled.
    let load = one(&all, "loadJson");
    assert_eq!(load["result"], json!({"$":"object","props":[["ok",true]]}));
    let effects = load["effects"].as_array().unwrap();
    assert_eq!(effects.len(), 2, "{load}");
    assert_eq!(effects[0]["callee"], "node:fs/promises#readFile");
    assert_eq!(effects[0]["args"][1], "utf8");
    assert_eq!(effects[0]["result"], "{\"ok\":true}\n");
    assert_eq!(effects[1]["callee"], "global:JSON.parse");
    assert_eq!(effects[1]["this"], json!({"$":"ext","name":"global:JSON"}));
    assert_eq!(
        effects[1]["result"],
        json!({"$":"object","props":[["ok",true]]})
    );
    // An async function that rejects, and the call it awaited rejected.
    let missing = one(&all, "missing");
    assert_eq!(missing["throw"]["$"], "error", "{missing}");
    assert_eq!(missing["effects"][0]["throw"]["$"], "error", "{missing}");
    // Values of every kind.
    assert_eq!(
        one(&all, "shapes")["result"],
        json!({"$":"object","props":[
            ["n",{"$":"num","v":"-0"}],
            ["nan",{"$":"num","v":"NaN"}],
            ["big",{"$":"bigint","v":"10"}],
            ["u",{"$":"undefined"}],
            ["holes",[1,{"$":"hole"},3]],
            ["date",{"$":"date","v":0}],
            ["re",{"$":"regexp","source":"a+","flags":"gi"}],
            ["map",{"$":"map","entries":[["k",1]]}],
            ["set",{"$":"set","items":[2]}],
            ["bytes",{"$":"bytes","b64":"aGk="}]
        ]})
    );
    // A call of an import, with `new URL` before it.
    let config = one(&all, "readConfig");
    assert_eq!(config["result"], "configured");
    assert_eq!(config["effects"][0]["callee"], "new:global:URL");
    assert_eq!(config["effects"][1]["callee"], "node:fs#readFileSync");
    // A function an import gave is named as its calls are, as a value and
    // when the code calls it through a parameter.
    let named = json!("node:fs#readFileSync");
    assert_eq!(one(&all, "reader")["result"]["callee"], named);
    let through = one(&all, "viaArgument");
    assert_eq!(through["args"][0]["callee"], named);
    assert_eq!(through["effects"][0]["callee"], named);
    assert_eq!(through["effects"][0]["args"][1], "utf8");
    assert_eq!(through["effects"][0]["result"], "configured\n");
    assert_eq!(through["result"], "configured\n");
    // A getter, `toJSON` and a proxy are marked, never run.
    let touched = all
        .iter()
        .filter(|record| record["fn"] == "touch")
        .map(|record| record["args"][0].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        touched,
        [
            json!({"$":"object","props":[["secret",{"$":"accessor"}],["toJSON",touched[0]["props"][1][1].clone()]]}),
            json!({"$":"proxy"})
        ]
    );
    assert_eq!(touched[0]["props"][1][1]["$"], "fn");
    // The test's own function: its calls would be effects, named by its id.
    let fake = &touched[0]["props"][1][1];
    assert_eq!(fake["callee"], format!("fn#{}", fake["id"]), "{fake}");
    // A class's constructor and method, an arrow's destructured parameter
    // passed as the caller gave it; an instance of the class says where the
    // class is defined.
    let line = LIB
        .lines()
        .position(|line| line.contains("class Counter"))
        .expect("the class")
        + 1;
    let counter =
        json!({"$":"class","name":"Counter","file":"src/lib.js","line":line,"props":[["count",1]]});
    assert_eq!(one(&all, "Counter#constructor")["result"], counter);
    let add = one(&all, "Counter#add");
    assert_eq!(add["this"], counter);
    assert_eq!(add["result"], 3);
    // The measured code's own calls of a value it was given: a test's fake
    // is an effect named by its id, a host (an object of a class the code
    // does not define) is a handle whose method calls and reads are effects.
    let relay = one(&all, "relay");
    let info = &relay["args"][0]["props"][0][1];
    let fake = format!("fn#{}", info["id"]);
    assert_eq!(info["callee"], fake, "{relay}");
    let host = relay["args"][1].clone();
    assert_eq!(host["$"], "host", "{relay}");
    assert_eq!(host["class"], "EventEmitter", "{relay}");
    let handle = format!("host#{}", host["id"]);
    assert_eq!(host["callee"], handle, "{relay}");
    let effects = relay["effects"].as_array().expect("effects");
    let named = effects
        .iter()
        .map(|effect| effect["callee"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        named,
        [
            format!("{handle}.eventNames"),
            fake.clone(),
            format!("{handle}.listenerCount"),
            format!("{handle}.get captureRejections"),
        ],
        "{relay}"
    );
    assert_eq!(effects[0]["this"], host, "{relay}");
    assert_eq!(effects[0]["result"], json!([]), "{relay}");
    assert_eq!(effects[1]["args"], json!(["relay", 0]), "{relay}");
    assert_eq!(effects[1]["result"], 2, "{relay}");
    assert_eq!(effects[2]["result"], 0, "{relay}");
    assert_eq!(effects[3]["read"], true, "{relay}");
    assert_eq!(effects[3]["args"], json!([]), "{relay}");
    assert_eq!(relay["result"], 1, "{relay}");
    assert_eq!(add["export"], Value::Null);
    assert_eq!(
        one(&all, "area")["args"],
        json!([{"$":"object","props":[["w",2]]}])
    );
    // The first three distinct calls (SUPERCOV_CAPTURE_CALLS=3).
    let doubled = all
        .iter()
        .filter(|record| record["fn"] == "double")
        .map(|record| record["args"][0].clone())
        .collect::<Vec<_>>();
    assert_eq!(doubled, [json!(0), json!(1), json!(2)]);
    // A credential is never written: the value of an environment variable
    // named for a secret, a bearer token.
    let secrets = project
        .supercov(&["runs", "latest", "values", "--fn", "secret"])
        .succeeds();
    assert!(!secrets.contains(TOKEN), "{secrets}");
    assert!(!secrets.contains("abcdefghijklmnop"), "{secrets}");
    assert_eq!(
        secrets.matches(r#""args":[{"$":"redacted"}]"#).count(),
        2,
        "{secrets}"
    );
    // A read of the environment is a call outside the code.
    let keys = records(&project, &["--fn", "apiKeysOf"])
        .into_iter()
        .filter(|record| record["kind"] != "environment")
        .collect::<Vec<_>>();
    let read = keys
        .iter()
        .flat_map(|record| record["effects"].as_array().unwrap())
        .find(|effect| effect["callee"] == "global:process.env.FIXTURE_KEY_LIST")
        .expect("the read of FIXTURE_KEY_LIST");
    assert_eq!(read["result"], json!({"$":"undefined"}));
    assert_eq!(read["read"], true);
    // A process the test started records its calls under that test.
    let child = keys
        .iter()
        .find(|record| record["args"][0]["props"][0][1] == "c,d,e")
        .expect("the child process's call");
    let parent = keys
        .iter()
        .find(|record| record["args"][0]["props"][0][1] == "a,b")
        .expect("the test's own call");
    assert!(child["test"].is_string(), "{child}");
    assert_ne!(child["test"], parent["test"]);
    // Filters.
    let calls = |filter: &[&str]| {
        records(&project, filter)
            .into_iter()
            .filter(|record| record["kind"] != "environment")
            .collect::<Vec<_>>()
    };
    assert!(calls(&["--file", "src/other.js"]).is_empty());
    let test = parent["test"].as_str().unwrap();
    let of_test = calls(&["--test", test]);
    assert_eq!(of_test.len(), 2, "{of_test:?}");
}
