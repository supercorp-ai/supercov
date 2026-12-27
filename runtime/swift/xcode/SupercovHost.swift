// Runs tests for one mutant after the other in one process: an app or a simulator takes a second and more to start.
//
// The plan has a line for each mutant and library: the mutant's number, how long its tests may take, `x` for XCTest or
// `t` for Swift Testing, and the tests. The answers have a line when one begins and one that says how it ended. A mutant
// that is killed failed twice, the second time by one test alone, and its tests passed without it in between.
import Foundation
#if canImport(Testing)
import Testing
#endif
#if canImport(XCTest)
import XCTest
#endif

@_silgen_name("__sc_turn") private func turn(_ mutant: UInt32)

private final class Answers: @unchecked Sendable {
  private let file: Int32
  private let lock = NSLock()
  private var count = 0
  init(_ path: String) { file = open(path, O_CREAT | O_WRONLY | O_APPEND, 0o644) }
  func write(_ words: String...) {
    let line = words.joined(separator: "\t") + "\n"
    _ = line.withCString { Foundation.write(file, $0, strlen($0)) }
  }
  /// Ends the process when the tests take too long: the next one goes on with the others.
  func begin(_ number: String, _ limit: Double) {
    lock.lock()
    count += 1
    let mine = count
    lock.unlock()
    write(number, "begin")
    DispatchQueue.global(qos: .userInteractive).asyncAfter(deadline: .now() + limit) { [self] in
      lock.lock()
      if count == mine { write(number, "late"); _exit(75) }
      lock.unlock()
    }
  }
  func end(_ words: String...) {
    lock.lock()
    count += 1
    lock.unlock()
    write(words.joined(separator: "\t"))
  }
}

/// Runs some tests: the first that fails, or nothing where they passed. It is empty where no single one is known.
private enum Tests {
#if canImport(Testing)
  static func testing(_ names: [String]) async -> String? {
    if await passed(names) { return nil }
    if names.count == 1 { return names[0] }
    for name in names where await !passed([name]) { return name }
    return ""
  }
  private static func passed(_ names: [String]) async -> Bool {
    var words = Testing.__CommandLineArguments_v0()
    words.filter = names.map { "^" + NSRegularExpression.escapedPattern(for: String($0.prefix { $0 != "(" })) + "\\(" }
    let code: CInt = await Testing.__swiftPMEntryPoint(passing: words)
    return code == 0
  }
#endif
#if canImport(XCTest)
  @MainActor static func xctest(_ names: [String]) -> String? {
    var last: XCTestCase.Type?
    defer { last?.tearDown() }
    for name in names {
      let parts = name.split(separator: "/").map(String.init)
      guard parts.count == 2, let type = NSClassFromString(parts[0]) as? XCTestCase.Type else { return "" }
      let tests = type.defaultTestSuite.tests
      guard let test = tests.first(where: { $0.name.dropLast().split(separator: " ").last.map(String.init) == parts[1] }) else { return "" }
      if last != type {
        last?.tearDown()
        last = type
        type.setUp()
      }
      test.run()
      if test.testRun?.hasSucceeded != true { return name }
    }
    return nil
  }
#endif
  @MainActor static func run(_ kind: String, _ names: [String]) async -> String? {
#if canImport(Testing)
    if kind == "t" { return await testing(names) }
#endif
#if canImport(XCTest)
    // From the run loop, and not from a job of the main queue: a test that waits for work of the main actor would wait
    // for ever there.
    if kind == "x" {
      return await withCheckedContinuation { done in
        RunLoop.main.perform { MainActor.assumeIsolated { done.resume(returning: xctest(names)) } }
        CFRunLoopWakeUp(CFRunLoopGetMain())
      }
    }
#endif
    return ""
  }
}

@_cdecl("__sc_host")
public func __sc_host() {
  let given = ProcessInfo.processInfo.environment
  guard let plan = given["SUPERCOV_SWIFT_PLAN"], let text = try? String(contentsOfFile: plan, encoding: .utf8) else { exit(70) }
  let answers = Answers(plan + ".answers")
  let once = given["SUPERCOV_SWIFT_ONCE"] != nil
  Task { @MainActor in
    for line in text.split(separator: "\n") {
      let words = line.split(separator: "\t").map(String.init)
      guard words.count > 3, let number = UInt32(words[0]), let limit = Double(words[1]) else { continue }
      let (kind, names) = (words[2], Array(words[3...]))
      answers.begin(words[0], limit)
      turn(number)
      let failed = await Tests.run(kind, names)
      if once {
        answers.end(words[0], failed == nil ? "passed" : "failed", failed ?? "")
        continue
      }
      turn(0)
      if failed == nil {
        answers.end(words[0], "passed", "")
        continue
      }
      let clean = await Tests.run(kind, names) == nil
      turn(number)
      let suspects = failed == "" ? names : [failed!]
      let again = clean ? await Tests.run(kind, suspects) : nil
      turn(0)
      // It is a test by itself that has to fail again.
      answers.end(words[0], (again ?? "").isEmpty ? "unclear" : "killed", again ?? "")
      // Something of it was left behind, or was there already.
      if !clean { _exit(76) }
    }
    exit(0)
  }
}
