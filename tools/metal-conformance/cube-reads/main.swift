import Foundation
import Metal

private let probes: [(String, Int, Int)] = [
  ("constant scalar", 0, 0), ("bound scalar", 0, 0),
  ("constant horizontal first", 0, 0), ("constant horizontal second", 1, 0),
  ("bound horizontal first", 0, 0), ("bound horizontal second", 1, 0),
  ("constant vertical first", 0, 0), ("constant vertical second", 0, 1),
  ("bound vertical first", 0, 0), ("bound vertical second", 0, 1),
  ("clamped scalar first", 0, 0), ("clamped scalar second", 1, 0),
  ("interior pair first", 0, 0), ("interior pair second", 1, 0),
]

// Distinct, nonzero, exactly representable values for every face, texel and lane.
func texel(_ face: Int, _ x: Int, _ y: Int, _ c: Int) -> UInt32 {
  let row = face * 4 + min(max(y, 0), 3)
  return Float(1 + 16 * row + 4 * min(max(x, 0), 3) + c).bitPattern
}

guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
  fatalError("A physical Metal device is required")
}
let validate = ProcessInfo.processInfo.environment["MTL_SHADER_VALIDATION"] == "1"
let library = try device.makeLibrary(URL: URL(fileURLWithPath: "cube.metallib"))
let descriptor = MTLComputePipelineDescriptor()
descriptor.computeFunction = library.makeFunction(name: "cube_reads")
descriptor.shaderValidation = validate ? .enabled : .disabled
let state = try device.makeComputePipelineState(
  descriptor: descriptor, options: [], reflection: nil)
precondition(state.shaderValidation == descriptor.shaderValidation)
print(device.name, "shader validation", validate, "SIMD width", state.threadExecutionWidth)

let td = MTLTextureDescriptor.textureCubeDescriptor(
  pixelFormat: .rgba32Float, size: 4, mipmapped: false)
td.storageMode = .shared
td.usage = .shaderRead
let texture = device.makeTexture(descriptor: td)!
for face in 0..<6 {
  let words = (0..<64).map { i in texel(face, (i / 4) % 4, i / 16, i % 4) }
  words.withUnsafeBytes { source in
    texture.replace(
      region: MTLRegionMake2D(0, 0, 4, 4), mipmapLevel: 0, slice: face,
      withBytes: source.baseAddress!, bytesPerRow: 64, bytesPerImage: 256)
  }
}
let sd = MTLSamplerDescriptor()
sd.sAddressMode = .clampToEdge
sd.tAddressMode = .clampToEdge
sd.rAddressMode = .clampToEdge
sd.minFilter = .nearest
sd.magFilter = .nearest
sd.normalizedCoordinates = true
let sampler = device.makeSamplerState(descriptor: sd)!
let threads = 6 * 8 * 8
let count = threads * probes.count * 4
let guardWords = 16
let buffer = device.makeBuffer(length: (count + guardWords) * 4, options: .storageModeShared)!
let data = buffer.contents().bindMemory(to: UInt32.self, capacity: count + guardWords)
var expected: [UInt32] = []
var outside: [Bool] = []
for i in 0..<threads {
  for (_, dx, dy) in probes {
    let x = (i % 8) - 2 + dx
    let y = (i / 8) % 8 - 2 + dy
    outside.append(!(0..<4).contains(x) || !(0..<4).contains(y))
    for c in 0..<4 {
      expected.append(texel(i / 64, x, y, c))
    }
  }
}
precondition(expected.count == count)
try expected.withUnsafeBytes { bytes in
  try Data(bytes).write(to: URL(fileURLWithPath: "expected.bin"))
}
var failed = false
for trial in 0..<3 {
  let poison = 0xcdcd_cdcd - UInt32(trial)
  data.update(repeating: poison, count: count + guardWords)
  let cmd = queue.makeCommandBuffer()!
  let encoder = cmd.makeComputeCommandEncoder()!
  encoder.setComputePipelineState(state)
  encoder.setTexture(texture, index: 0)
  encoder.setSamplerState(sampler, index: 0)
  encoder.setBuffer(buffer, offset: 0, index: 0)
  encoder.dispatchThreads(
    MTLSize(width: threads, height: 1, depth: 1),
    threadsPerThreadgroup: MTLSize(width: state.threadExecutionWidth, height: 1, depth: 1))
  encoder.endEncoding()
  cmd.commit()
  cmd.waitUntilCompleted()
  guard cmd.status == .completed else { fatalError(String(describing: cmd.error)) }
  for i in count..<(count + guardWords) {
    precondition(data[i] == poison, "guard overwritten")
  }
  let file = URL(fileURLWithPath: "trial-\(trial).bin")
  try Data(bytes: data, count: buffer.length).write(to: file)
  var interior = [Int](repeating: 0, count: probes.count)
  var boundary = interior
  var zeros = interior
  for i in 0..<count where data[i] != expected[i] {
    let item = (i / 4) % probes.count
    failed = true
    if outside[i / 4] { boundary[item] += 1 } else { interior[item] += 1 }
    if data[i] == 0 { zeros[item] += 1 }
  }
  for (j, entry) in probes.enumerated() {
    print(trial, entry.0, "interior", interior[j], "outside", boundary[j], "zeros", zeros[j])
  }
}
if failed { exit(3) }
