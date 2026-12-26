// Supercov's Swift trial: the probes that need Swift's types. They are gone
// after the compiler's first pass, also in a debug build.
@_exported public import SupercovRuntime

/// A value, after its code was marked as reached.
@_transparent @discardableResult
public func __sc_v<T>(_ hit: Void, _ value: T) -> T { value }

/// What an optional binding was given: marks whether there was a value.
@_transparent
public func __sc_o<T>(_ at: UInt32, _ value: T?) -> T? {
  if value == nil { __sc_h(at) } else { __sc_h(at &+ 1) }
  return value
}
@_transparent
public func __sc_or<T>(_ run: UInt, _ at: UInt32, _ value: T?) -> T? {
  if value == nil { __sc_hr(run, at) } else { __sc_hr(run, at &+ 1) }
  return value
}
