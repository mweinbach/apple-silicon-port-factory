// Load the exported library in a separate process. The test passes its reported
// function name, the requested buffer slot (or "-"), group dimensions, and
// either one expected word or the DXIL, SPIR-V or OpenGL fixture to check.
import Foundation
import Metal

let args = CommandLine.arguments
let device = MTLCreateSystemDefaultDevice()!
let library = try device.makeLibrary(URL: URL(fileURLWithPath: args[1]))
let function = library.makeFunction(name: args[2])!
let pipeline = try device.makeComputePipelineState(function: function)
let queue = device.makeCommandQueue()!
let command = queue.makeCommandBuffer()!
let buffer = device.makeBuffer(length: 256, options: .storageModeShared)!
let words = buffer.contents().bindMemory(to: UInt32.self, capacity: 64)
words.initialize(repeating: 0, count: 64)
let encoder = command.makeComputeCommandEncoder()!
encoder.setComputePipelineState(pipeline)
if args[3] != "-" && args[6] != "guard" {
    encoder.setBuffer(buffer, offset: 0, index: Int(args[3])!)
}
var expected = [UInt32](repeating: 0, count: 64)
var firstAllocation = 8
if args[6] == "guard" {
    // guard.hlsl reads a key, then conditionally dereferences the input again.
    let input: [UInt32] = [0, 3, 4, 2, 0, 5, 1, 0]
    let src = input.withUnsafeBytes {
        device.makeBuffer(bytes: $0.baseAddress!, length: $0.count, options: .storageModeShared)!
    }
    encoder.useResource(src, usage: .read)
    encoder.useResource(buffer, usage: .write)
    [src.gpuAddress, buffer.gpuAddress].withUnsafeBytes {
        encoder.setBytes($0.baseAddress!, length: $0.count, index: Int(args[3])!)
    }
    for (i, key) in input.enumerated() where key != 0 {
        expected[i * 2] = 1
        let x = input[Int(key)]
        if i % 2 == 1 { expected[i * 2 + 1] = x * x }
    }
} else if args[6] == "spirv" {
    // Reference for the project-owned vulkan_compute.rs fixture. One 4x2
    // group writes two rows with a stride of eight and leaves the rest intact.
    let input = (0..<64).map { UInt32(23 * $0 + 5) }
    var salt: UInt32 = 47
    input.withUnsafeBytes { encoder.setBytes($0.baseAddress!, length: $0.count, index: 2) }
    encoder.setBytes(&salt, length: 4, index: 15)
    for i in [0, 1, 2, 3, 8, 9, 10, 11] {
        let x = input[i]
        expected[i] = (x / 8) ^ (x % 16) ^ UInt32(i * 4) ^ (salt + UInt32(args[7])!)
    }
} else if args[6] == "opengl" {
    // Advertise three writable words. Four lanes exchange values through
    // threadgroup memory. The fourth write must be skipped.
    var addend: UInt32 = 17
    var bytes: UInt32 = 3 * 4
    encoder.setBytes(&addend, length: 4, index: Int(args[7])!)
    encoder.setBytes(&bytes, length: 4, index: Int(args[8])!)
    firstAllocation = 9
    for i in 0..<3 { expected[i] = addend + UInt32((3 - i) * 3) }
} else {
    expected[Int(args[6])!] = UInt32(args[7])!
}
for i in stride(from: firstAllocation, to: args.count, by: 2) {
    encoder.setThreadgroupMemoryLength(Int(args[i + 1])!, index: Int(args[i])!)
}
encoder.dispatchThreadgroups(
    MTLSize(width: 1, height: 1, depth: 1),
    threadsPerThreadgroup: MTLSize(width: Int(args[4])!, height: Int(args[5])!, depth: 1)
)
encoder.endEncoding()
command.commit()
command.waitUntilCompleted()
guard command.status == .completed else { fatalError(String(describing: command.error)) }
for i in 0..<64 {
    precondition(words[i] == expected[i], "word \(i) was \(words[i]), expected \(expected[i])")
}
print(device.name, function.name, "verified")
