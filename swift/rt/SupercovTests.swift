// Supercov's Swift trial: tells the runtime which test is running.
import Foundation
import SupercovRuntime
#if canImport(XCTest)
import XCTest

private final class Observer: NSObject, XCTestObservation {
  func testCaseWillStart(_ testCase: XCTestCase) { __sc_test_begin("x:" + String(reflecting: type(of: testCase)) + "|" + testCase.name) }
  func testCaseDidFinish(_ testCase: XCTestCase) { __sc_test_end() }
}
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
#if canImport(XCTest)
  XCTestObservationCenter.shared.addTestObserver(Observer())
#endif
#if canImport(Testing)
  __sc_resolve_with { current() }
#endif
}
