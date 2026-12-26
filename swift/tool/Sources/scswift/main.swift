// Rewrites Swift sources for coverage or for mutation testing.
//
// usage: scswift <job.json>
//
// The job names the files, where their rewritten copies go, and the numbers
// that each file already owns, so that an edited file leaves the others as
// they are. The answer, on standard output, is the map of what was put where.
import Dispatch
import Foundation
import SwiftIfConfig
import SwiftOperators
import SwiftParser
import SwiftSyntax

struct Job: Codable {
  struct File: Codable {
    let path: String
    let from: String
    let to: String
    var defines: [String]?
    var base: Int?
    var room: Int?
    var skip: [String]?
  }
  let mode: String
  let files: [File]
  let config: StaticBuildConfiguration
  let modules: [String]
  let imports: String
  var operators: [String]?
  /// Files outside `files` whose operators the sources may use.
  var operatorFiles: [String]?
  var next: Int
  let map: String
}

/// The compiler's own facts, plus which modules it could import.
struct Config: BuildConfiguration {
  var facts: StaticBuildConfiguration
  let modules: Set<String>
  func isCustomConditionSet(name: String) throws -> Bool { try facts.isCustomConditionSet(name: name) }
  func hasFeature(name: String) throws -> Bool { try facts.hasFeature(name: name) }
  func hasAttribute(name: String) throws -> Bool { try facts.hasAttribute(name: name) }
  func canImport(importPath: [(TokenSyntax, String)], version: CanImportVersion) throws -> Bool { modules.contains(importPath.first?.1 ?? "") }
  func isActiveTargetOS(name: String) throws -> Bool { try facts.isActiveTargetOS(name: name) }
  func isActiveTargetArchitecture(name: String) throws -> Bool { try facts.isActiveTargetArchitecture(name: name) }
  func isActiveTargetEnvironment(name: String) throws -> Bool { try facts.isActiveTargetEnvironment(name: name) }
  func isActiveTargetRuntime(name: String) throws -> Bool { try facts.isActiveTargetRuntime(name: name) }
  func isActiveTargetPointerAuthentication(name: String) throws -> Bool { try facts.isActiveTargetPointerAuthentication(name: name) }
  func isActiveTargetObjectFormat(name: String) throws -> Bool { try facts.isActiveTargetObjectFormat(name: name) }
  var targetPointerBitWidth: Int { facts.targetPointerBitWidth }
  var targetAtomicBitWidths: [Int] { facts.targetAtomicBitWidths }
  var endianness: Endianness { facts.endianness }
  var languageVersion: VersionTuple { facts.languageVersion }
  var compilerVersion: VersionTuple { facts.compilerVersion }
}

struct Out {
  var edits: Edits
  var slots: Int
  var records: [String]
}

func now() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
let began = now()
let job = try JSONDecoder().decode(Job.self, from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))
let sources = job.files.map { [UInt8](FileManager.default.contents(atPath: $0.from) ?? Data()) }

func inParallel<T>(_ count: Int, _ work: @escaping (Int) -> T) -> [T] {
  let results = UnsafeMutablePointer<T?>.allocate(capacity: count)
  results.initialize(repeating: nil, count: count)
  DispatchQueue.concurrentPerform(iterations: count) { results[$0] = work($0) }
  defer { results.deinitialize(count: count); results.deallocate() }
  return (0..<count).map { results[$0]! }
}

let trees = inParallel(sources.count) { at in sources[at].withUnsafeBufferPointer { Parser.parse(source: $0) } }
var table = OperatorTable.standardOperators
for tree in trees where tree.description.contains("operator ") || tree.description.contains("precedencegroup ") { table.addSourceFile(tree) { _ in } }
for path in job.operatorFiles ?? [] {
  if let text = try? String(contentsOfFile: path, encoding: .utf8) { table.addSourceFile(Parser.parse(source: text)) { _ in } }
}
let read = now()

let operators = Set(job.operators ?? [])
let outs: [Out] = inParallel(sources.count) { at in
  let file = job.files[at], source = sources[at], lines = Lines(source)
  var facts = job.config
  facts.customConditions.formUnion(file.defines ?? [])
  let config = Config(facts: facts, modules: Set(job.modules))
  let skip = Set(file.skip ?? [])
  if skip.contains("file") { return Out(edits: Edits(skip: []), slots: 0, records: []) }
  guard let folded = table.foldAll(trees[at], errorHandler: { _ in }).as(SourceFileSyntax.self) else { return Out(edits: Edits(skip: []), slots: 0, records: []) }
  if job.mode == "coverage" {
    let visitor = Coverage(lines: lines, config: config, skip: skip)
    visitor.walk(folded)
    visitor.finish()
    return Out(edits: visitor.edits, slots: visitor.slots, records: visitor.records)
  }
  let visitor = Mutants(source: source, lines: lines, config: config, names: operators, skip: skip)
  visitor.walk(folded)
  visitor.finish()
  return Out(edits: visitor.edits, slots: visitor.slots, records: visitor.records)
}

// A file keeps its numbers while they still fit, so that only edited files change.
var next = job.next
var bases: [(Int, Int)] = []
for (file, out) in zip(job.files, outs) {
  if let base = file.base, let room = file.room, out.slots <= room { bases.append((base, room)); continue }
  let room = (out.slots + out.slots / 4 + 15) / 16 * 16
  bases.append((next, room))
  next += room
}

struct Placed: Codable {
  let path: String
  let base: Int
  let room: Int
  let slots: Int
  let changed: Bool
  let records: [String]
  let groups: [String]
  let places: [[Int]]
}
struct Answer: Codable {
  let next: Int
  let files: [Placed]
}

let placed: [Placed] = inParallel(sources.count) { at in
  let file = job.files[at], out = outs[at]
  var (text, places) = out.edits.render(sources[at], base: bases[at].0)
  let head = out.slots == 0 ? [] : Array(job.imports.utf8)
  text.insert(contentsOf: head, at: 0)
  let old = FileManager.default.contents(atPath: file.to)
  let changed = old == nil || [UInt8](old!) != text
  if changed { try! Data(text).write(to: URL(fileURLWithPath: file.to)) }
  return Placed(path: file.path, base: bases[at].0, room: bases[at].1, slots: out.slots, changed: changed, records: out.records,
                groups: out.edits.groups, places: places.map { [$0.0 + head.count, $0.1 + head.count] })
}
try JSONEncoder().encode(Answer(next: next, files: placed)).write(to: URL(fileURLWithPath: job.map))
FileHandle.standardError.write(Data(String(format: "scswift: %d files, %d slots, read %.2fs, all %.2fs\n", sources.count, outs.reduce(0) { $0 + $1.slots }, read - began, now() - began).utf8))
