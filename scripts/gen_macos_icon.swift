import AppKit
import CoreGraphics
import Foundation

// Hermes Desk application icon: a four-point sparkle star flanked by two
// rising feathered wings, in ice blue on a midnight squircle.
// Pure CoreGraphics Bezier geometry.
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

// Drop shadow under squircle.
ctx.saveGState()
ctx.setShadow(
    offset: CGSize(width: 0, height: -18),
    blur: 36,
    color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.45)
)
ctx.addPath(squircle)
ctx.setFillColor(CGColor(red: 0.05, green: 0.06, blue: 0.09, alpha: 1.0))
ctx.fillPath()
ctx.restoreGState()

// Clipped background inside squircle.
ctx.saveGState()
ctx.addPath(squircle)
ctx.clip()

// Midnight vertical gradient.
let bgColors = [
    CGColor(red: 30.0 / 255.0, green: 33.0 / 255.0, blue: 52.0 / 255.0, alpha: 1.0),
    CGColor(red: 14.0 / 255.0, green: 16.0 / 255.0, blue: 27.0 / 255.0, alpha: 1.0),
    CGColor(red: 8.0 / 255.0, green: 9.0 / 255.0, blue: 15.0 / 255.0, alpha: 1.0),
] as CFArray
if let grad = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 0.55, 1.0]) {
    ctx.drawLinearGradient(
        grad,
        start: CGPoint(x: s * 0.5, y: s - inset),
        end: CGPoint(x: s * 0.5, y: inset),
        options: []
    )
}

// Soft ambient glow behind the emblem.
let glowCenter = P(s * 0.5, s * 0.50)
let glowColors = [
    CGColor(red: 112.0 / 255.0, green: 146.0 / 255.0, blue: 1.0, alpha: 0.42),
    CGColor(red: 100.0 / 255.0, green: 116.0 / 255.0, blue: 245.0 / 255.0, alpha: 0.16),
    CGColor(red: 80.0 / 255.0, green: 90.0 / 255.0, blue: 210.0 / 255.0, alpha: 0.0),
] as CFArray
if let glow = CGGradient(colorsSpace: colorSpace, colors: glowColors, locations: [0.0, 0.48, 1.0]) {
    ctx.drawRadialGradient(
        glow,
        startCenter: glowCenter,
        startRadius: 0,
        endCenter: glowCenter,
        endRadius: s * 0.44,
        options: []
    )
}

// Subtle top-lit inner bevel along the squircle edge.
ctx.saveGState()
ctx.beginTransparencyLayer(auxiliaryInfo: nil)
ctx.addPath(squircle)
ctx.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0))
ctx.setLineWidth(6.0)
ctx.strokePath()
ctx.setBlendMode(.sourceIn)
let bevelColors = [
    CGColor(red: 215.0 / 255.0, green: 232.0 / 255.0, blue: 1.0, alpha: 0.28),
    CGColor(red: 180.0 / 255.0, green: 205.0 / 255.0, blue: 1.0, alpha: 0.08),
    CGColor(red: 140.0 / 255.0, green: 165.0 / 255.0, blue: 1.0, alpha: 0.03),
] as CFArray
if let bevelGrad = CGGradient(colorsSpace: colorSpace, colors: bevelColors, locations: [0.0, 0.40, 1.0]) {
    ctx.drawLinearGradient(
        bevelGrad,
        start: CGPoint(x: s * 0.5, y: s - inset),
        end: CGPoint(x: s * 0.5, y: inset),
        options: []
    )
}
ctx.endTransparencyLayer()
ctx.restoreGState()

ctx.restoreGState()

// --- Emblem geometry (single-contour Bezier wings + sparkle star) ----------
let cx: CGFloat = 512.0
let cy: CGFloat = 574.0

/// Builds a single continuous closed Bezier silhouette for one wing (side = -1 or +1).
/// Uses open, organically flared coves between three upward-sweeping feathers and
/// anchors cleanly on the centerline behind the star.
func buildWing(side: CGFloat) -> CGPath {
    func M(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
        return P(cx + side * x, cy + y)
    }
    let p = CGMutablePath()
    // Start on centerline behind the star.
    p.move(to: M(0, -16))

    // Primary feather: sweeping upper leading edge to tip 1 (x = +-326 -> 652px span).
    p.addCurve(
        to: M(326, -242),
        control1: M(92, -148),
        control2: M(208, -230)
    )
    // Underside of primary feather curving into open cove 1.
    p.addCurve(
        to: M(202, -124),
        control1: M(296, -182),
        control2: M(246, -148)
    )
    // Smooth, open U-fillet in cove 1.
    p.addQuadCurve(
        to: M(214, -104),
        control: M(190, -112)
    )
    // Middle feather: graceful upward sweep to tip 2.
    p.addCurve(
        to: M(294, -116),
        control1: M(244, -104),
        control2: M(274, -110)
    )
    // Underside of middle feather curving into open cove 2.
    p.addCurve(
        to: M(176, -28),
        control1: M(262, -64),
        control2: M(218, -44)
    )
    // Smooth, open U-fillet in cove 2.
    p.addQuadCurve(
        to: M(188, -8),
        control: M(164, -16)
    )
    // Lower feather: upward-sweeping supporting plume to tip 3.
    p.addCurve(
        to: M(252, -12),
        control1: M(212, -6),
        control2: M(234, -8)
    )
    // Lower trailing edge sweeping back to centerline behind the star.
    p.addCurve(
        to: M(0, 82),
        control1: M(194, 58),
        control2: M(96, 86)
    )
    p.closeSubpath()
    return p
}

let wingsPath = CGMutablePath()
wingsPath.addPath(buildWing(side: -1.0))
wingsPath.addPath(buildWing(side: 1.0))

/// Builds the central four-point sparkle star with concave cubic Bezier curves
/// and crisp tapered points matching the geometric language of the wings.
func buildSparkleStar(cx: CGFloat, cy: CGFloat, rx: CGFloat, ry: CGFloat, waist: CGFloat) -> CGPath {
    let p = CGMutablePath()
    let top = P(cx, cy - ry)
    let right = P(cx + rx, cy)
    let bottom = P(cx, cy + ry)
    let left = P(cx - rx, cy)

    p.move(to: top)
    p.addCurve(
        to: right,
        control1: P(cx, cy - ry * waist),
        control2: P(cx + rx * waist, cy)
    )
    p.addCurve(
        to: bottom,
        control1: P(cx + rx * waist, cy),
        control2: P(cx, cy + ry * waist)
    )
    p.addCurve(
        to: left,
        control1: P(cx, cy + ry * waist),
        control2: P(cx - rx * waist, cy)
    )
    p.addCurve(
        to: top,
        control1: P(cx - rx * waist, cy),
        control2: P(cx, cy - ry * waist)
    )
    p.closeSubpath()
    return p
}

let starPath = buildSparkleStar(cx: cx, cy: cy, rx: 148.0, ry: 196.0, waist: 0.39)

/// Fills a shape with a vertical ice-blue gradient, controlled halo/shadow,
/// and a top-fading specular rim highlight that emphasizes upper leading edges
/// without creating harsh lines inside lower coves.
func fillIceShape(
    _ path: CGPath,
    topColor: CGColor,
    midColor: CGColor,
    bottomColor: CGColor,
    gradTopY: CGFloat,
    gradBottomY: CGFloat,
    shadowColor: CGColor,
    shadowBlur: CGFloat,
    shadowOffset: CGSize = .zero,
    rimAlpha: CGFloat,
    rimShiftY: CGFloat = 4.5,
    rimFadeBottomY: CGFloat
) {
    // Soft halo / drop shadow behind the shape.
    ctx.saveGState()
    ctx.setShadow(offset: shadowOffset, blur: shadowBlur, color: shadowColor)
    ctx.addPath(path)
    ctx.setFillColor(midColor)
    ctx.fillPath()
    ctx.restoreGState()

    // Main vertical ice-blue gradient clipped to the shape.
    ctx.saveGState()
    ctx.addPath(path)
    ctx.clip()
    let colors = [topColor, midColor, bottomColor] as CFArray
    if let grad = CGGradient(colorsSpace: colorSpace, colors: colors, locations: [0.0, 0.50, 1.0]) {
        ctx.drawLinearGradient(
            grad,
            start: P(cx, gradTopY),
            end: P(cx, gradBottomY),
            options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
        )
    }

    // Top-facing specular rim highlight, faded smoothly toward lower coves.
    if rimAlpha > 0 {
        ctx.saveGState()
        ctx.beginTransparencyLayer(auxiliaryInfo: nil)
        ctx.addPath(path)
        ctx.setFillColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0))
        ctx.fillPath()
        ctx.setBlendMode(.destinationOut)
        ctx.translateBy(x: 0, y: -rimShiftY)
        ctx.addPath(path)
        ctx.setFillColor(CGColor(red: 0, green: 0, blue: 0, alpha: 1.0))
        ctx.fillPath()
        ctx.setBlendMode(.sourceIn)
        let rimColors = [
            CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: rimAlpha),
            CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: rimAlpha * 0.25),
            CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.0),
        ] as CFArray
        if let rimGrad = CGGradient(colorsSpace: colorSpace, colors: rimColors, locations: [0.0, 0.55, 1.0]) {
            ctx.drawLinearGradient(
                rimGrad,
                start: P(cx, gradTopY),
                end: P(cx, rimFadeBottomY),
                options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
            )
        }
        ctx.endTransparencyLayer()
        ctx.restoreGState()
    }
    ctx.restoreGState()
}

// Draw wings first (behind the star) with a cool ice-blue gradient.
fillIceShape(
    wingsPath,
    topColor: CGColor(red: 242.0 / 255.0, green: 250.0 / 255.0, blue: 1.0, alpha: 1.0),
    midColor: CGColor(red: 168.0 / 255.0, green: 215.0 / 255.0, blue: 1.0, alpha: 1.0),
    bottomColor: CGColor(red: 102.0 / 255.0, green: 163.0 / 255.0, blue: 242.0 / 255.0, alpha: 1.0),
    gradTopY: 325,
    gradBottomY: 665,
    shadowColor: CGColor(red: 108.0 / 255.0, green: 162.0 / 255.0, blue: 1.0, alpha: 0.32),
    shadowBlur: 38,
    rimAlpha: 0.52,
    rimShiftY: 4.5,
    rimFadeBottomY: 540
)

// Draw the central star on top with crisp separation shadow and bright ice finish.
fillIceShape(
    starPath,
    topColor: CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0),
    midColor: CGColor(red: 230.0 / 255.0, green: 245.0 / 255.0, blue: 1.0, alpha: 1.0),
    bottomColor: CGColor(red: 152.0 / 255.0, green: 210.0 / 255.0, blue: 1.0, alpha: 1.0),
    gradTopY: 378,
    gradBottomY: 770,
    shadowColor: CGColor(red: 8.0 / 255.0, green: 16.0 / 255.0, blue: 40.0 / 255.0, alpha: 0.46),
    shadowBlur: 18,
    shadowOffset: CGSize(width: 0, height: -2),
    rimAlpha: 0.65,
    rimShiftY: 4.0,
    rimFadeBottomY: 620
)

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
