import AppKit

let folder = URL(filePath: CommandLine.arguments[1])
for points in [16, 32, 128, 256, 512] {
    for scale in 1...2 {
        let size = points * scale
        let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        let context = NSGraphicsContext(bitmapImageRep: bitmap)!
        NSGraphicsContext.current = context
        let cg = context.cgContext
        cg.scaleBy(x: CGFloat(size) / 1024, y: CGFloat(size) / 1024)
        let tile = NSBezierPath(
            roundedRect: NSRect(x: 64, y: 64, width: 896, height: 896), xRadius: 212, yRadius: 212)
        NSGradient(
            starting: NSColor(srgbRed: 0.05, green: 0.11, blue: 0.27, alpha: 1),
            ending: NSColor(srgbRed: 0.11, green: 0.37, blue: 0.62, alpha: 1))!.draw(in: tile, angle: 75)
        // Three folded layers with a triangular aperture.
        for (offset, color) in [NSColor.systemBlue, .cyan, .white].enumerated() {
            let y = CGFloat(204 + offset * 139)
            let face = NSBezierPath()
            face.move(to: NSPoint(x: 180, y: y + 160))
            face.line(to: NSPoint(x: 512, y: y + 332))
            face.line(to: NSPoint(x: 844, y: y + 160))
            face.line(to: NSPoint(x: 512, y: y - 12))
            face.close()
            face.move(to: NSPoint(x: 460, y: y + 240))
            face.line(to: NSPoint(x: 615, y: y + 160))
            face.line(to: NSPoint(x: 460, y: y + 80))
            face.close()
            face.windingRule = .evenOdd
            color.setFill()
            face.fill()
        }
        let suffix = scale == 1 ? "" : "@2x"
        try bitmap.representation(using: .png, properties: [:])!.write(
            to: folder.appending(path: "icon_\(points)x\(points)\(suffix).png"))
    }
}
