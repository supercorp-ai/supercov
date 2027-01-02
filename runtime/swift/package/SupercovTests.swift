// Tells the runtime which test is running.
import Foundation
import SupercovTestSupport
#if canImport(ObjectiveC)
// XCTest is not imported: its module brings AppKit's, and the project's tests would wait for all of it to compile.
private final class Observer: NSObject {
  @objc func testCaseWillStart(_ testCase: NSObject) {
    __sc_test_begin("x:" + String(reflecting: type(of: testCase)) + "|" + (testCase.value(forKey: "name") as? String ?? ""))
  }
  @objc func testCaseDidFinish(_ testCase: NSObject) {
    let run = testCase.value(forKey: "testRun") as? NSObject
    let has = { (what: String) in run?.value(forKey: what) as? Bool == true }
    let how = has("hasBeenSkipped") ? UInt8(ascii: "s") : has("hasSucceeded") ? UInt8(ascii: "p") : UInt8(ascii: "f")
    __sc_test_end(how, run?.value(forKey: "totalDuration") as? Double ?? 0)
  }
  static func install() {
    // Where XCTest is not loaded no test of its runs.
    guard let center = NSClassFromString("XCTestObservationCenter") as? NSObject.Type else { return }
    if let observation = NSProtocolFromString("XCTestObservation") { class_addProtocol(Observer.self, observation) }
    let shared = center.value(forKey: "sharedTestObservationCenter") as? NSObject
    _ = shared?.perform(NSSelectorFromString("addTestObserver:"), with: Observer())
  }
}
#elseif canImport(XCTest)
import XCTest

private final class Observer: NSObject, XCTestObservation {
  func testCaseWillStart(_ testCase: XCTestCase) { __sc_test_begin("x:" + String(reflecting: type(of: testCase)) + "|" + testCase.name) }
  func testCaseDidFinish(_ testCase: XCTestCase) {
    let run = testCase.testRun
    let how = run?.hasBeenSkipped == true ? UInt8(ascii: "s") : run?.hasSucceeded == true ? UInt8(ascii: "p") : UInt8(ascii: "f")
    __sc_test_end(how, run?.totalDuration ?? 0)
  }
  static func install() { XCTestObservationCenter.shared.addTestObserver(Observer()) }
}

#if os(Linux)
// XCTest runs its run loop while a test's async set-up or tear-down works, and the thread that is done tells the loop to
// stop. When the loop has not started yet, Foundation does nothing then, and the test waits 0.1 s for nothing. So this
// stands in for that call, which only XCTest makes, and gives the loop up to 0.05 ms to start.
extension RunLoop {
  @_silgen_name("$s10Foundation7RunLoopC5_stopyyF")
  public func __sc_stop() {
    if !Thread.isMainThread && self === RunLoop.main {
      let since = __sc_now()
      while currentMode == nil && __sc_now() - since < 50_000 {}
    }
    __sc_stop_loop(Unmanaged.passUnretained(self).toOpaque())
  }
}
#endif
#endif
#if canImport(Testing)
import Testing

private let lock = NSLock()
nonisolated(unsafe) private var numbers: [Test.ID: Int32] = [:]
private func current() -> Int32 {
  guard let id = Test.current?.id else { return 0 }
  lock.lock()
  defer { lock.unlock() }
  if let known = numbers[id] { return known }
  let number = __sc_test_index("t:" + String(describing: id))
  numbers[id] = number
  return number
}
#endif

@_cdecl("__sc_install")
public func __sc_install() {
#if canImport(ObjectiveC) || canImport(XCTest)
  Observer.install()
#endif
#if canImport(Testing)
  __sc_resolve_with { current() }
#endif
}
