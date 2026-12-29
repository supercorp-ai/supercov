// Rewrites a package's Swift sources so that they say what of them ran.
//
// usage: rewriter <job.json> <answer.json>
//
// The job names the files, where their rewritten text goes, and the numbers that each file already owns, so that an
// edited file leaves the others as they are. The answer says what was put where.
import Dispatch
import Foundation
import SwiftIfConfig
import SwiftOperators
import SwiftParser
import SwiftSyntax

struct Job: Decodable {
  struct File: Decodable {
    /// Where the file is, and where its rewritten text goes.
    let from: String
    let to: String
    /// Which of the configurations its target has.
    let config: Int
    let base: Int
    let room: Int
    /// The edits that the compiler refused before.
    let skip: [String]
  }
  let files: [File]
  /// Whether to say how decisions came out, and not only what ran.
  let branches: Bool
  /// Whether to put the mutants into the files, and no probes.
  let mutants: Bool
  let configs: [Facts]
  /// What `canImport` may answer yes to.
  let modules: [String]
  /// The project's other files that declare what `files` may use.
  let others: [String]
  /// The files of tests, which stay as they are.
  let tests: [String]
  /// The first number that no file has.
  let next: Int
}

/// What the compiler says of itself and of what it builds for. Swift 6.2 has no type for it.
struct Facts: Decodable {
  struct Version: Decodable { let components: [Int] }
  let customConditions, features, attributes: Set<String>
  let targetOSs, targetArchitectures, targetEnvironments, targetRuntimes: Set<String>
  let targetPointerAuthenticationSchemes, targetObjectFileFormats: Set<String>
  let targetPointerBitWidth: Int
  let targetAtomicBitWidths: [Int]
  let endianness: String
  let languageMode, compilerVersion: Version
}

/// The compiler's own facts, plus which modules it could import.
struct Config: BuildConfiguration {
  let facts: Facts
  let modules: Set<String>
  func isCustomConditionSet(name: String) -> Bool { name.first == "$" ? facts.features.contains(String(name.dropFirst())) : facts.customConditions.contains(name) }
  func hasFeature(name: String) -> Bool { facts.features.contains(name) }
  func hasAttribute(name: String) -> Bool { facts.attributes.contains(name) }
  func canImport(importPath: [(TokenSyntax, String)], version: CanImportVersion) -> Bool { modules.contains(importPath.first?.1 ?? "") }
  func isActiveTargetOS(name: String) -> Bool { facts.targetOSs.contains(name) }
  func isActiveTargetArchitecture(name: String) -> Bool { facts.targetArchitectures.contains(name) }
  func isActiveTargetEnvironment(name: String) -> Bool { facts.targetEnvironments.contains(name) }
  func isActiveTargetRuntime(name: String) -> Bool { facts.targetRuntimes.contains(name) }
  func isActiveTargetPointerAuthentication(name: String) -> Bool { facts.targetPointerAuthenticationSchemes.contains(name) }
  /// By the name that Swift 6.2 has for it, and by that of later ones.
  func isActiveTargetObjectFileFormat(name: String) -> Bool { facts.targetObjectFileFormats.contains(name) }
  func isActiveTargetObjectFormat(name: String) -> Bool { facts.targetObjectFileFormats.contains(name) }
  var targetPointerBitWidth: Int { facts.targetPointerBitWidth }
  var targetAtomicBitWidths: [Int] { facts.targetAtomicBitWidths }
  var endianness: Endianness { Endianness(rawValue: facts.endianness) ?? .little }
  var languageVersion: VersionTuple { VersionTuple(components: facts.languageMode.components) }
  var compilerVersion: VersionTuple { VersionTuple(components: facts.compilerVersion.components) }
}

struct Rewritten: Encodable {
  /// The file's numbers are `room` from `base` on, of which it uses the first `slots`.
  let base, room, slots: Int
  let records: Records
  let mutants: [Mutant]
  /// The edits by name, and where each is in the rewritten text.
  let groups: [String]
  let places: [[Int]]
  /// Whether it declares what other files are rewritten by: only then is it one of a later job's `others`.
  let declares: Bool
}
/// What is to become of one file.
struct Work {
  let edits: Edits
  let slots: Int
  let records: Records
  let mutants: [Mutant]
  let shown: Bool
}
struct Answer: Encodable {
  let next: Int
  let files: [Rewritten]
  /// The methods of each file of tests that XCTest may run.
  let cases: [[Case]]
}

func inParallel<T>(_ count: Int, _ work: @escaping (Int) -> T) -> [T] {
  let results = UnsafeMutablePointer<T?>.allocate(capacity: count)
  results.initialize(repeating: nil, count: count)
  DispatchQueue.concurrentPerform(iterations: count) { results[$0] = work($0) }
  defer { results.deinitialize(count: count); results.deallocate() }
  return (0..<count).map { results[$0]! }
}

func read(_ paths: [String]) throws -> [[UInt8]] { try paths.map { try [UInt8](Data(contentsOf: URL(fileURLWithPath: $0))) } }
func parsed(_ sources: [[UInt8]]) -> [SourceFileSyntax] { inParallel(sources.count) { at in sources[at].withUnsafeBufferPointer { Parser.parse(source: $0) } } }

do {
  let job = try JSONDecoder().decode(Job.self, from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))
  let sources = try read(job.files.map(\.from)), tests = try read(job.tests)
  let trees = parsed(sources), every = trees + parsed(try read(job.others))
  var table = OperatorTable.standardOperators
  let ordering = every.map { tree in ["operator ", "precedencegroup "].contains { tree.description.contains($0) } }
  for (tree, orders) in zip(every, ordering) where orders { table.addSourceFile(tree) { _ in } }
  let surveys = inParallel(every.count) { at in let survey = Survey(); survey.walk(every[at]); return survey.found }
  surveys.forEach { project.add($0) }

  let works: [Work] = inParallel(sources.count) { at in
    let file = job.files[at], source = sources[at]
    let text = String(decoding: source, as: UTF8.self), skip = Set(file.skip)
    let tree = table.foldAll(trees[at], errorHandler: { _ in }), config = Config(facts: job.configs[file.config], modules: Set(job.modules))
    let mutants = Mutants(source: source, config: config, skip: job.mutants ? skip : [])
    mutants.walk(tree)
    mutants.finish()
    if job.mutants { return Work(edits: mutants.edits, slots: mutants.found.count, records: Records(), mutants: mutants.found, shown: mutants.shown) }
    let moves = ["~Copyable", "consuming ", ".take()", "Mutex"].contains { text.contains($0) }
    let visitor = Coverage(config: config, skip: skip, moves: moves, script: file.from.hasSuffix("/main.swift"), branches: job.branches)
    visitor.walk(tree)
    visitor.finish()
    return Work(edits: visitor.edits, slots: visitor.slots, records: visitor.records, mutants: mutants.found, shown: visitor.shown)
  }

  // A file keeps its numbers while they still fit, so that only edited files change.
  var next = job.next
  let numbers: [(base: Int, room: Int)] = zip(job.files, works).map { file, work in
    if work.slots <= file.room { return (file.base, file.room) }
    let room = (work.slots + work.slots / 4 + 15) / 16 * 16
    defer { next += room }
    return (next, room)
  }

  let written: [Result<Rewritten, any Error>] = inParallel(sources.count) { at in
    Result {
      let work = works[at]
      let (body, places) = work.edits.render(sources[at], base: numbers[at].base)
      let head = work.slots == 0 ? [] : Array("\(work.shown || shared(sources[at]) ? "public" : "internal") import SupercovProbes; ".utf8)
      try Data(head + body).write(to: URL(fileURLWithPath: job.files[at].to))
      return Rewritten(base: numbers[at].base, room: numbers[at].room, slots: work.slots, records: work.records, mutants: work.mutants,
                       groups: work.edits.groups, places: places.map { [$0.0 + head.count, $0.1 + head.count] }, declares: ordering[at] || surveys[at] != Project())
    }
  }
  let cases = zip(tests, parsed(tests)).map { source, tree in let finder = Cases(source); finder.walk(tree); return finder.found }
  try JSONEncoder().encode(Answer(next: next, files: written.map { try $0.get() }, cases: cases)).write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
} catch {
  FileHandle.standardError.write(Data("\(error)\n".utf8))
  exit(1)
}
