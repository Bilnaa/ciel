import AppKit
import CoreGraphics
import Foundation

// Hermes Desk application icon: a four-point star flanked by two rising wings,
// in ice blue on a midnight squircle. Vector geometry, drawn with CoreGraphics.
// Usage: swift scripts/gen_macos_icon.swift [out.png]

let outPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "AppIcon-1024.png"
let size = 1024
let s = CGFloat(size)

let colorSpace = CGColorSpaceCreateDeviceRGB()
guard let ctx = CGContext(
    data: nil,
    width: size,
    height: size,
    bitsPerComponent: 8,
    bytesPerRow: 0,
    space: colorSpace,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
) else {
    fputs("Failed to create CGContext\n", stderr)
    exit(1)
}

ctx.setAllowsAntialiasing(true)
ctx.setShouldAntialias(true)

/// Maps design coordinates (1024 canvas, y growing downward) to CG points.
func P(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
    return CGPoint(x: x, y: s - y)
}

// --- Squircle (macOS inset: 824x824 inside 1024x1024) ----------------------
let inset: CGFloat = 100.0
let rect = CGRect(x: inset, y: inset, width: s - inset * 2, height: s - inset * 2)
let radius: CGFloat = 185.0
let squircle = CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil)

ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -18), blur: 36, color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.45))
ctx.addPath(squircle)
ctx.setFillColor(CGColor(red: 0.06, green: 0.06, blue: 0.08, alpha: 1.0))
ctx.fillPath()
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(squircle)
ctx.clip()

// Night gradient, top to bottom: rgb(26,27,38) -> rgb(9,10,14).
let bgColors = [
    CGColor(red: 26.0 / 255.0, green: 27.0 / 255.0, blue: 38.0 / 255.0, alpha: 1.0),
    CGColor(red: 9.0 / 255.0, green: 10.0 / 255.0, blue: 14.0 / 255.0, alpha: 1.0),
] as CFArray
if let grad = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(
        grad,
        start: CGPoint(x: s * 0.5, y: s * 0.99),
        end: CGPoint(x: s * 0.5, y: s * 0.01),
        options: []
    )
}

// Violet glow behind the emblem: rgb(126,116,255), quadratic falloff.
let glowCenter = P(s * 0.5, s * 0.44)
let glowColors = [
    CGColor(red: 126.0 / 255.0, green: 116.0 / 255.0, blue: 1.0, alpha: 0.55),
    CGColor(red: 126.0 / 255.0, green: 116.0 / 255.0, blue: 1.0, alpha: 0.22),
    CGColor(red: 126.0 / 255.0, green: 116.0 / 255.0, blue: 1.0, alpha: 0.0),
] as CFArray
if let glow = CGGradient(colorsSpace: colorSpace, colors: glowColors, locations: [0.0, 0.5, 1.0]) {
    ctx.drawRadialGradient(glow, startCenter: glowCenter, startRadius: 0, endCenter: glowCenter, endRadius: s * 0.58, options: [])
}
ctx.restoreGState()

// --- Emblem ---------------------------------------------------------------
/// Signed area in CG coordinates; every sub-path is given the same winding so the
/// non-zero fill unions them instead of punching holes where they overlap.
func signedArea(_ pts: [CGPoint]) -> CGFloat {
    var a: CGFloat = 0
    for i in 0..<pts.count {
        let p = pts[i]
        let q = pts[(i + 1) % pts.count]
        a += p.x * q.y - q.x * p.y
    }
    return a / 2
}

/// One feather: a leaf around a quadratic spine, full at the root and tapering to the tip.
func bladePoints(base: CGPoint, tip: CGPoint, bend: CGPoint, halfWidth: CGFloat, steps: Int = 48) -> [CGPoint] {
    let ctrl = CGPoint(
        x: (base.x + tip.x) / 2 + bend.x,
        y: (base.y + tip.y) / 2 + bend.y
    )
    var spine: [CGPoint] = []
    for i in 0...steps {
        let t = CGFloat(i) / CGFloat(steps)
        let u = 1 - t
        spine.append(CGPoint(
            x: u * u * base.x + 2 * u * t * ctrl.x + t * t * tip.x,
            y: u * u * base.y + 2 * u * t * ctrl.y + t * t * tip.y
        ))
    }
    var left: [CGPoint] = []
    var right: [CGPoint] = []
    for (i, p) in spine.enumerated() {
        let a = spine[max(0, i - 1)]
        let b = spine[min(steps, i + 1)]
        let tx = b.x - a.x
        let ty = b.y - a.y
        let len = max(0.0001, (tx * tx + ty * ty).squareRoot())
        let nx = -ty / len
        let ny = tx / len
        let t = CGFloat(i) / CGFloat(steps)
        let w = halfWidth * pow(1 - pow(t, 1.7), 0.60)
        left.append(P(p.x + nx * w, p.y + ny * w))
        right.append(P(p.x - nx * w, p.y - ny * w))
    }
    var pts = Array(left.dropLast()) + Array(right.dropFirst().reversed())
    if signedArea(pts) < 0 { pts.reverse() }
    return pts
}

let mark = CGMutablePath()
func addPolygon(_ pts: [CGPoint]) {
    mark.move(to: pts[0])
    for pt in pts.dropFirst() { mark.addLine(to: pt) }
    mark.closeSubpath()
}
// Rising wing: three feathers fanning upward and outward from a common root.
struct Feather {
    let angle: CGFloat   // degrees above the horizontal
    let length: CGFloat
    let bend: CGPoint
    let halfWidth: CGFloat
    let rootOffset: CGFloat
}
let feathers: [Feather] = [
    Feather(angle: 26, length: 262, bend: CGPoint(x: 0, y: 24), halfWidth: 42, rootOffset: 30),
    Feather(angle: 50, length: 268, bend: CGPoint(x: 4, y: 20), halfWidth: 42, rootOffset: 8),
    Feather(angle: 74, length: 238, bend: CGPoint(x: 6, y: 14), halfWidth: 38, rootOffset: -14),
]
let cx: CGFloat = 512
let cy: CGFloat = 512
for side in [CGFloat(-1), CGFloat(1)] {
    for f in feathers {
        let a = f.angle * .pi / 180
        let base = CGPoint(x: cx + side * 112, y: cy + 34 + f.rootOffset)
        let tip = CGPoint(x: base.x + side * f.length * cos(a), y: base.y - f.length * sin(a))
        let bend = CGPoint(x: side * f.bend.x, y: f.bend.y)
        addPolygon(bladePoints(base: base, tip: tip, bend: bend, halfWidth: f.halfWidth))
    }
}
// Four-point star at the centre.
var star: [CGPoint] = []
for i in 0..<8 {
    let a = (CGFloat(i) * 45 - 90) * .pi / 180
    let r: CGFloat = i % 2 == 0 ? 78 : 26
    star.append(P(cx + cos(a) * r, cy + sin(a) * r))
}
if signedArea(star) < 0 { star.reverse() }
addPolygon(star)

// Ice gradient rgb(253,254,255) -> rgb(158,214,255), top to bottom, with a soft halo.
ctx.saveGState()
ctx.setShadow(offset: .zero, blur: 64, color: CGColor(red: 118.0 / 255.0, green: 168.0 / 255.0, blue: 1.0, alpha: 0.45))
ctx.addPath(mark)
ctx.clip()
let markColors = [
    CGColor(red: 253.0 / 255.0, green: 254.0 / 255.0, blue: 1.0, alpha: 1.0),
    CGColor(red: 158.0 / 255.0, green: 214.0 / 255.0, blue: 1.0, alpha: 1.0),
] as CFArray
if let mg = CGGradient(colorsSpace: colorSpace, colors: markColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(
        mg,
        start: CGPoint(x: s * 0.5, y: s * 0.86),
        end: CGPoint(x: s * 0.5, y: s * 0.14),
        options: []
    )
}
ctx.restoreGState()

guard let img = ctx.makeImage() else {
    fputs("Failed to make CGImage\n", stderr)
    exit(1)
}
let rep = NSBitmapImageRep(cgImage: img)
guard let png = rep.representation(using: .png, properties: [:]) else {
    fputs("Failed to encode PNG\n", stderr)
    exit(1)
}
try png.write(to: URL(fileURLWithPath: outPath))
print("Wrote \(outPath)")
