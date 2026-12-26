mod coverage;
mod drive;
mod evidence;
mod launcher;
mod lex;
mod mask;
mod parse;
mod project;
mod rewrite;
mod yard;

use std::path::PathBuf;

fn options(arguments: &[String]) -> drive::Options {
    let mut options = drive::Options { generator: "Ninja".into(), jobs: std::thread::available_parallelism().map_or(4, |n| n.get()), ..Default::default() };
    let mut i = 0;
    while i < arguments.len() {
        let value = arguments.get(i + 1).cloned().unwrap_or_default();
        match arguments[i].as_str() {
            "--source" => options.source = PathBuf::from(value),
            "--out" => options.out = PathBuf::from(value),
            "--product" => options.product.push(value),
            "--exclude" => options.exclude.push(value),
            "--cc" => options.cc = value,
            "--cxx" => options.cxx = value,
            "--generator" => options.generator = value,
            "--ctest" => options.ctest.push(value),
            "--jobs" => options.jobs = value.parse().expect("a number of jobs"),
            "--sample" => options.sample = value.parse().expect("a number of mutants"),
            "--" => {
                options.configure = arguments[i + 1..].to_vec();
                break;
            }
            other => panic!("unknown option {other}"),
        }
        i += 2;
    }
    options
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = arguments.split_first().expect("cc, coverage, mutants, parse or rewrite");
    let result = match command.as_str() {
        "cc" => std::process::exit(launcher::run(&PathBuf::from(&rest[0]), &rest[1..])),
        "parse" => return parse::check(rest),
        "rewrite" => return parse::show(rest),
        "survey" => return parse::survey(rest),
        "coverage" => coverage::run(&options(rest)),
        "mutants" => drive::mutants(&options(rest)),
        other => panic!("unknown command {other}"),
    };
    match result {
        Ok(value) => println!("{}", serde_json::to_string_pretty(&value).unwrap()),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
