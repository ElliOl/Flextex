// Draws the Flextex icon (see flextex-icon.svg) at each size and writes PNGs: swift make_icon.swift <out_dir>
import AppKit

func render(_ px: Int) -> Data {
    let s = CGFloat(px) / 1024
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4,
        hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let g = NSGraphicsContext(bitmapImageRep: rep)!
    NSGraphicsContext.current = g
    let c = g.cgContext
    c.scaleBy(x: s, y: s)
    c.translateBy(x: 0, y: 1024); c.scaleBy(x: 1, y: -1) // y down, like the SVG
    let cs = CGColorSpaceCreateDeviceRGB()

    let box = CGRect(x: 100, y: 100, width: 824, height: 824)
    let path = CGPath(roundedRect: box, cornerWidth: 186, cornerHeight: 186, transform: nil)
    // soft drop shadow under the box
    c.saveGState()
    c.setShadow(offset: CGSize(width: 0, height: -14), blur: 28, color: CGColor(gray: 0, alpha: 0.28))
    c.setFillColor(CGColor(gray: 1, alpha: 1))
    c.addPath(path); c.fillPath()
    c.restoreGState()
    // white, very slightly cooler toward the bottom
    c.saveGState()
    c.addPath(path); c.clip()
    let grad = CGGradient(colorsSpace: cs, colors: [CGColor(gray: 1, alpha: 1), CGColor(red: 0.914, green: 0.914, blue: 0.925, alpha: 1)] as CFArray, locations: [0, 1])!
    c.drawLinearGradient(grad, start: CGPoint(x: 0, y: 100), end: CGPoint(x: 0, y: 924), options: [])
    c.restoreGState()
    c.setStrokeColor(CGColor(gray: 1, alpha: 0.9)); c.setLineWidth(1)
    c.addPath(CGPath(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 185.5, cornerHeight: 185.5, transform: nil)); c.strokePath()

    // Lucide "lens": ring, inner arc, highlight dot (24-unit grid, 22x)
    c.translateBy(x: 248, y: 248); c.scaleBy(x: 22, y: 22)
    let ink = CGColor(red: 0.043, green: 0.043, blue: 0.047, alpha: 1)
    c.setStrokeColor(ink); c.setFillColor(ink)
    c.setLineWidth(2.25); c.setLineCap(.round)
    c.strokeEllipse(in: CGRect(x: 2, y: 2, width: 20, height: 20))
    c.addArc(center: CGPoint(x: 12, y: 12), radius: 6, startAngle: .pi, endAngle: 1.5 * .pi, clockwise: false)
    c.strokePath()
    c.fillEllipse(in: CGRect(x: 15.725 - 1.125, y: 7.296 - 1.125, width: 2.25, height: 2.25))
    return rep.representation(using: .png, properties: [:])!
}

let out = URL(fileURLWithPath: CommandLine.arguments[1])
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
for px in [16, 32, 48, 64, 128, 256, 512, 1024] {
    try render(px).write(to: out.appendingPathComponent("icon_\(px).png"))
}
