import Foundation
import Metal

guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
  fatalError("A physical Metal device is required")
}
let validation = ProcessInfo.processInfo.environment["MTL_SHADER_VALIDATION"] == "1"
let width = 1 << 23
let guardWords = 16
let poison: UInt32 = 0xcdcd_cdcd
let size = (2 * width + guardWords) * 4
let basis = device.makeBuffer(length: size, options: .storageModeShared)!
let output = device.makeBuffer(length: size, options: .storageModeShared)!
let words = basis.contents().bindMemory(to: UInt32.self, capacity: size / 4)
let check = output.contents().bindMemory(to: UInt32.self, capacity: size / 4)

func pipeline(_ library: MTLLibrary, _ function: String) throws -> MTLComputePipelineState {
  let d = MTLComputePipelineDescriptor()
  d.computeFunction = library.makeFunction(name: function)!
  d.shaderValidation = validation ? .enabled : .disabled
  let p = try device.makeComputePipelineState(descriptor: d, options: [], reflection: nil)
  precondition(p.shaderValidation == d.shaderValidation)
  return p
}

func run(_ state: MTLComputePipelineState, _ inputs: [MTLBuffer], _ count: Int, start: Int = 0) {
  let out = inputs.last!
  let data = out.contents().assumingMemoryBound(to: UInt32.self)
  let n = 2 * count
  memset(out.contents(), 0xcd, (n + guardWords) * 4)
  let command = queue.makeCommandBuffer()!
  let encoder = command.makeComputeCommandEncoder()!
  encoder.setComputePipelineState(state)
  for (i, b) in inputs.enumerated() { encoder.setBuffer(b, offset: 0, index: i) }
  if start > 0 {
    var e = UInt32(start)
    encoder.setBytes(&e, length: 4, index: 2)
  }
  encoder.dispatchThreads(
    MTLSize(width: count, height: 1, depth: 1),
    threadsPerThreadgroup: MTLSize(width: state.threadExecutionWidth * 4, height: 1, depth: 1))
  encoder.endEncoding()
  command.commit()
  command.waitUntilCompleted()
  guard command.status == .completed else { fatalError(String(describing: command.error)) }
  for i in n..<(n + guardWords) { precondition(data[i] == poison, "guard overwritten") }
}

// Every pair has a denominator outside the proven reciprocal domain.
let outside: [UInt32] = [
  0, 1, 0x007f_ffff, 0x7e80_0001, 0x7eff_ffff, 0x7f00_0000,
  0x7f7f_ffff, 0x7f80_0000, 0x7fc0_2345, 0x7f80_0001,
]
var pairs: [UInt32] = []
for n in outside + [0x0080_0000, 0x3f80_0000, 0x3f80_0001, 0x7e80_0000] {
  for d in outside {
    for signs: UInt32 in 0..<4 {
      pairs += [n | ((signs & 1) << 31), d | ((signs >> 1) << 31)]
    }
  }
}
let controls = pairs.withUnsafeBytes {
  device.makeBuffer(bytes: $0.baseAddress!, length: $0.count, options: .storageModeShared)!
}
var failed = false
print(device.name, "shader validation", validation)
for mode in 0...1 {
  let library = try device.makeLibrary(URL: URL(fileURLWithPath: "unit-\(mode).metallib"))
  let mantissas = try pipeline(library, "mantissas")
  let powers = try pipeline(library, "powers")
  let edge = try pipeline(library, "outside")
  run(mantissas, [basis], width)
  let data = Data(bytes: words, count: 2 * width * 4)
  try data.write(to: URL(fileURLWithPath: "basis-\(mode).bin"), options: .withoutOverwriting)
  var worst = 0.0, location = 0, inexact = 0, excessive = 0, badProduct = 0
  for i in 0..<width {
    let y = Float(bitPattern: 0x3f80_0000 | UInt32(i))
    let r = Float(bitPattern: words[2 * i])
    // For y in (1, 2), exact 1/y has spacing 2^-24. Binary64 can
    // represent the product of two binary32 significands exactly.
    let residual = abs(Double(y) * Double(r) - 1) * 16_777_216
    if !r.isFinite || residual > Double(y) || (i == 0 && r != 1) { excessive += 1 }
    if residual > worst * Double(y) { worst = residual / Double(y); location = i }
    if r.bitPattern != (1.0 / y).bitPattern { inexact += 1 }
    if words[2 * i + 1] != Float(13.125 * Double(r)).bitPattern { badProduct += 1 }
  }
  var positive = 0, negative = 0, compared = 0, edgeDiff = 0
  var savedFailure = false
  for e in stride(from: 1, through: 253, by: 16) {
    run(powers, [basis, output], width, start: e)
    for i in 0..<width {
      positive += check[2 * i].nonzeroBitCount
      negative += check[2 * i + 1].nonzeroBitCount
    }
    compared += min(16, 253 - e) * width
    if e + 16 > 253 { compared += 1 }
    if !savedFailure && (positive != 0 || negative != 0) {
      savedFailure = true
      try Data(bytes: check, count: 2 * width * 4).write(
        to: URL(fileURLWithPath: "unexpected-\(mode)-\(e).bin"), options: .withoutOverwriting)
    }
  }
  precondition(compared == 252 * width + 1)
  precondition(data.withUnsafeBytes { memcmp(words, $0.baseAddress!, $0.count) == 0 })
  run(edge, [controls, output], pairs.count / 2)
  for i in stride(from: 0, to: pairs.count, by: 2) {
    if check[i] != check[i + 1] || check[i] == poison { edgeDiff += 1 }
  }
  print(mode == 0 ? "strict" : "guarded", "mantissas", width, "worst_ulp", worst, "index", location,
        "different_from_rn", inexact, "over_one_ulp", excessive, "product_diff", badProduct,
        "tested_per_sign", compared, "positive_diff", positive, "negative_diff", negative,
        "controls", pairs.count / 2, "control_diff", edgeDiff)
  if excessive + badProduct + positive + negative + edgeDiff != 0 || (mode == 0 && inexact != 0) {
    failed = true
  }
}
if failed { exit(3) }
