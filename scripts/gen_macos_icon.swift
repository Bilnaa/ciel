import AppKit
import CoreGraphics
import Foundation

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

// macOS squircle inset (standard ~824x824 inside 1024x1024 canvas)
let inset: CGFloat = 100.0
let rect = CGRect(x: inset, y: inset, width: s - inset * 2, height: s - inset * 2)
let radius: CGFloat = 185.0
let squircle = CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil)

// Subtle drop shadow
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -18), blur: 36, color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.45))
ctx.addPath(squircle)
ctx.setFillColor(CGColor(red: 0.08, green: 0.08, blue: 0.10, alpha: 1.0))
ctx.fillPath()
ctx.restoreGState()

// Clip to squircle for background gradient + glow
ctx.saveGState()
ctx.addPath(squircle)
ctx.clip()

let bgColors = [
    CGColor(red: 0.13, green: 0.13, blue: 0.16, alpha: 1.0),
    CGColor(red: 0.05, green: 0.05, blue: 0.07, alpha: 1.0),
] as CFArray
if let grad = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(grad, start: CGPoint(x: s * 0.2, y: s * 0.9), end: CGPoint(x: s * 0.8, y: s * 0.1), options: [])
}

// Subtle radial indigo accent glow at top-right
let glowColors = [
    CGColor(red: 0.42, green: 0.45, blue: 0.98, alpha: 0.28),
    CGColor(red: 0.42, green: 0.45, blue: 0.98, alpha: 0.0),
] as CFArray
if let glow = CGGradient(colorsSpace: colorSpace, colors: glowColors, locations: [0.0, 1.0]) {
    ctx.drawRadialGradient(
        glow,
        startCenter: CGPoint(x: s * 0.68, y: s * 0.72),
        startRadius: 10,
        endCenter: CGPoint(x: s * 0.68, y: s * 0.72),
        endRadius: 420,
        options: []
    )
}

// Inner rim highlight
ctx.addPath(squircle)
ctx.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.12))
ctx.setLineWidth(6.0)
ctx.strokePath()
ctx.restoreGState()

// Geometric Hermes Desk 'H' mark (two crisp pillars + glowing bridge)
let pillarW: CGFloat = 92.0
let pillarH: CGFloat = 440.0
let pillarY: CGFloat = (s - pillarH) / 2.0
let leftX: CGFloat = 310.0
let rightX: CGFloat = s - leftX - pillarW
let pillarR: CGFloat = 26.0

let leftPillar = CGPath(roundedRect: CGRect(x: leftX, y: pillarY, width: pillarW, height: pillarH), cornerWidth: pillarR, cornerHeight: pillarR, transform: nil)
let rightPillar = CGPath(roundedRect: CGRect(x: rightX, y: pillarY, width: pillarW, height: pillarH), cornerWidth: pillarR, cornerHeight: pillarR, transform: nil)

ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -8), blur: 20, color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.35))
ctx.setFillColor(CGColor(red: 0.96, green: 0.97, blue: 0.99, alpha: 1.0))
ctx.addPath(leftPillar)
ctx.fillPath()
ctx.addPath(rightPillar)
ctx.fillPath()
ctx.restoreGState()

// Glowing indigo-cyan bridge connecting the two pillars
let bridgeH: CGFloat = 76.0
let bridgeX: CGFloat = leftX + pillarW - 16.0
let bridgeW: CGFloat = (rightX + 16.0) - bridgeX
let bridgeY: CGFloat = (s - bridgeH) / 2.0
let bridgePath = CGPath(roundedRect: CGRect(x: bridgeX, y: bridgeY, width: bridgeW, height: bridgeH), cornerWidth: 20.0, cornerHeight: 20.0, transform: nil)

ctx.saveGState()
ctx.addPath(bridgePath)
ctx.clip()
let bridgeColors = [
    CGColor(red: 0.49, green: 0.52, blue: 0.99, alpha: 1.0),
    CGColor(red: 0.35, green: 0.78, blue: 0.98, alpha: 1.0),
] as CFArray
if let bGrad = CGGradient(colorsSpace: colorSpace, colors: bridgeColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(bGrad, start: CGPoint(x: bridgeX, y: bridgeY), end: CGPoint(x: bridgeX + bridgeW, y: bridgeY), options: [])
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
