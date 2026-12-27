// What rewritten sources call. The probes are gone after the compiler's first
// pass, also in a debug build, and what is left is a store.
import Builtin
@_exported public import SupercovRuntime

/// The running test's bytes, in a body with several probes. As methods they cost the compiler a quarter less than
/// functions: it looks for a function among the members of the type around it first, and of all its protocols.
@frozen public struct __SCRun: @unchecked Sendable {
  public let bytes: UnsafeMutablePointer<UInt8>
  @_transparent public init(_ bytes: UnsafeMutablePointer<UInt8>) { self.bytes = bytes }

  /// Code was reached. A probe that is alone in its body calls `__sc_h<number>()`.
  @_transparent public func h(_ at: Int) { bytes[at] = 1 }
  /// A condition came out as `value`. In debug code `Int(value ? 1 : 0)` would jump and a cast would go through memory.
  @_transparent public func c(_ at: Int, _ value: Bool) -> Bool {
    (bytes + at)[Int(Builtin.zext_Int1_Word(value._value))] = 1
    return value
  }
  /// What an optional binding was given: marks whether there was a value.
  @_transparent public func o<T: ~Copyable>(_ at: Int, _ value: consuming T?) -> T? {
    if value == nil { bytes[at] = 1 } else { bytes[at &+ 1] = 1 }
    return value
  }
  /// A condition of a decision whose ways only a variable can tell apart: `ways` has what each of `count` conditions
  /// is on every way through it, and the probes from `at` on are the ways'.
  @_transparent public func m(_ at: Int, _ seen: inout UInt64, _ condition: Int, _ count: Int, _ ways: StaticString, _ value: Bool) -> Bool {
    __sc_way(bytes + at, &seen, Int32(truncatingIfNeeded: condition), Int32(truncatingIfNeeded: count), ways.utf8Start, value)
    return value
  }
  @_transparent public func n<T: ~Copyable>(_ at: Int, _ seen: inout UInt64, _ condition: Int, _ count: Int, _ ways: StaticString, _ value: consuming T?) -> T? {
    if value == nil { _ = m(at, &seen, condition, count, ways, false) } else { _ = m(at, &seen, condition, count, ways, true) }
    return value
  }
}
@_transparent public func __sc_run() -> __SCRun { __SCRun(__sc_here()) }
@_transparent public func __sc_c(_ at: Int, _ value: Bool) -> Bool { __sc_run().c(at, value) }
@_transparent public func __sc_m(_ at: Int, _ seen: inout UInt64, _ condition: Int, _ count: Int, _ ways: StaticString, _ value: Bool) -> Bool { __sc_run().m(at, &seen, condition, count, ways, value) }
@_transparent public func __sc_n<T: ~Copyable>(_ at: Int, _ seen: inout UInt64, _ condition: Int, _ count: Int, _ ways: StaticString, _ value: consuming T?) -> T? { __sc_run().n(at, &seen, condition, count, ways, value) }
@_transparent public func __sc_o<T: ~Copyable>(_ at: Int, _ value: consuming T?) -> T? { __sc_run().o(at, value) }

/// A value, after its code was marked as reached. The last parameter is never given: a type
/// in that place keeps the compiler from looking inside an `any P.Type` and losing it.
@_transparent @discardableResult
public func __sc_v<T>(_ hit: Void, _ value: T, _: UnsafePointer<T>? = nil) -> T { value }
/// The same for a value that may be one that cannot be copied.
@_transparent @discardableResult
public func __sc_w<T: ~Copyable>(_ hit: Void, _ value: consuming T, _: UnsafePointer<T>? = nil) -> T { value }

/// A mutant's code ran; whether the mutant is on.
@_transparent public func __sc_m(_ at: Int) -> Bool { __sc_here()[at] = 1; return __sc_is(at) }
/// The same for `count` mutants of one piece of code.
@_transparent public func __sc_r(_ at: Int, _ count: Int) -> Bool { __sc_here()[at] = 1; return __sc_some(at, count) }
