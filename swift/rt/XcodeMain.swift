#if canImport(Testing)
/// SwiftPM makes this for its own test bundles, and its helper calls it. Xcode's bundles get it from here.
@_cdecl("main")
public func __sc_main(_ count: Int32, _ words: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> Int32 {
  Task { await Testing.__swiftPMEntryPoint() as Never }
  dispatchMain()
}
#endif
