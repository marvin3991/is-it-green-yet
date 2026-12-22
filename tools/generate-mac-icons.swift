// 產生 macOS 版的圖示：App 圖示（AppIcon.icns）與選單列的模板圖。
// 造型同 Windows 版的「ci」銘牌（tools/generate-icon.ps1 的路徑，設計尺寸 256），改這裡的常數後重跑即可，不手動修圖。
//
//   swift tools/generate-mac-icons.swift
import AppKit

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let assets = root.appendingPathComponent("src/IsItGreenYet.Mac/Assets")
let packaging = root.appendingPathComponent("packaging/macos")

// 顏色同 Themes/Colors.axaml 的深色外觀：Window.Background、Accent、Text.Primary。
let background = CGColor(red: 0x12 / 255, green: 0x17 / 255, blue: 0x1C / 255, alpha: 1)
let accent = CGColor(red: 0x4F / 255, green: 0xC3 / 255, blue: 0xB6 / 255, alpha: 1)
let foreground = CGColor(red: 0xF2 / 255, green: 0xF5 / 255, blue: 0xF7 / 255, alpha: 1)
let black = CGColor(gray: 0, alpha: 1)
let designSize: CGFloat = 256

func polygon(_ points: [(CGFloat, CGFloat)]) -> CGPath {
    let path = CGMutablePath()
    path.addLines(between: points.map { CGPoint(x: $0.0, y: $0.1) })
    path.closeSubpath()
    return path
}

let frame = polygon([
    (120, 0), (64, 0), (0, 48), (0, 256), (192, 256), (256, 208), (256, 0), (224, 0),
    (224, 191), (180, 224), (32, 224), (32, 65), (76, 32), (120, 32),
])
let letterC: CGPath = {
    let path = CGMutablePath()
    path.move(to: CGPoint(x: 136, y: 64))
    path.addLine(to: CGPoint(x: 96, y: 64))
    path.addArc(center: CGPoint(x: 96, y: 104), radius: 40, startAngle: -.pi / 2, endAngle: .pi, clockwise: true)
    path.addLine(to: CGPoint(x: 56, y: 152))
    path.addArc(center: CGPoint(x: 96, y: 152), radius: 40, startAngle: .pi, endAngle: .pi / 2, clockwise: true)
    path.addLine(to: CGPoint(x: 136, y: 192))
    path.addLine(to: CGPoint(x: 136, y: 160))
    path.addLine(to: CGPoint(x: 96, y: 160))
    path.addArc(center: CGPoint(x: 96, y: 152), radius: 8, startAngle: .pi / 2, endAngle: .pi, clockwise: false)
    path.addLine(to: CGPoint(x: 88, y: 104))
    path.addArc(center: CGPoint(x: 96, y: 104), radius: 8, startAngle: .pi, endAngle: -.pi / 2, clockwise: false)
    path.addLine(to: CGPoint(x: 136, y: 96))
    path.closeSubpath()
    return path
}()
let dotOfI = polygon([(160, 16), (192, 16), (192, 48), (160, 48)])
let stemOfI = polygon([(160, 80), (192, 80), (192, 184), (160, 184)])

/// 在 pixels 見方的畫布上畫，座標原點在左上、y 往下（同設計稿）。
func render(pixels: Int, _ draw: (CGContext, CGFloat) -> Void) -> Data {
    let context = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.translateBy(x: 0, y: CGFloat(pixels))
    context.scaleBy(x: 1, y: -1)
    draw(context, CGFloat(pixels))
    return NSBitmapImageRep(cgImage: context.makeImage()!).representation(using: .png, properties: [:])!
}

func fill(_ context: CGContext, _ color: CGColor, _ paths: [CGPath]) {
    context.setFillColor(color)
    for path in paths {
        context.addPath(path)
        context.fillPath()
    }
}

/// App 圖示：macOS 的圖示格線是 1024 裡的 824 見方圓角矩形（圓角約 185），標誌放在中間。
func appIcon(pixels: Int) -> Data {
    render(pixels: pixels) { context, size in
        let unit = size / 1024
        let tile = CGRect(x: 100 * unit, y: 100 * unit, width: 824 * unit, height: 824 * unit)
        context.addPath(CGPath(roundedRect: tile, cornerWidth: 185 * unit, cornerHeight: 185 * unit, transform: nil))
        context.setFillColor(background)
        context.fillPath()

        let emblem = 500 * unit
        context.translateBy(x: (size - emblem) / 2, y: (size - emblem) / 2)
        context.scaleBy(x: emblem / designSize, y: emblem / designSize)
        fill(context, accent, [frame])
        fill(context, foreground, [letterC, dotOfI, stemOfI])
    }
}

/// 選單列模板圖：只看透明度，顏色由 macOS 決定。連線有問題時右下角挖空，放「!」。
func menuBarIcon(pixels: Int, badge: Bool) -> Data {
    render(pixels: pixels) { context, size in
        // 四周留一點空，大小和系統的選單列圖示差不多。
        let inset = size * 0.06
        let scale = (size - inset * 2) / designSize
        context.translateBy(x: inset, y: inset)
        context.scaleBy(x: scale, y: scale)
        fill(context, black, [frame, letterC, dotOfI, stemOfI])
        guard badge else { return }

        context.setBlendMode(.clear)
        context.fillEllipse(in: CGRect(x: 122, y: 122, width: 150, height: 150))
        context.setBlendMode(.normal)
        context.setFillColor(black)
        context.fillEllipse(in: CGRect(x: 140, y: 140, width: 116, height: 116))
        context.setBlendMode(.clear)
        context.fill(CGRect(x: 188, y: 160, width: 20, height: 44))
        context.fillEllipse(in: CGRect(x: 187, y: 214, width: 22, height: 22))
    }
}

let iconset = FileManager.default.temporaryDirectory.appendingPathComponent("IsItGreenYet-\(UUID().uuidString).iconset")
try FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
defer { try? FileManager.default.removeItem(at: iconset) }
for points in [16, 32, 128, 256, 512] {
    try appIcon(pixels: points).write(to: iconset.appendingPathComponent("icon_\(points)x\(points).png"))
    try appIcon(pixels: points * 2).write(to: iconset.appendingPathComponent("icon_\(points)x\(points)@2x.png"))
}
let iconutil = Process()
iconutil.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
iconutil.arguments = ["-c", "icns", iconset.path, "-o", packaging.appendingPathComponent("AppIcon.icns").path]
try iconutil.run()
iconutil.waitUntilExit()
guard iconutil.terminationStatus == 0 else { fatalError("iconutil 失敗") }

// 18 點的 3 倍：Retina 螢幕縮小顯示仍然清楚。
try menuBarIcon(pixels: 54, badge: false).write(to: assets.appendingPathComponent("menubar.png"))
try menuBarIcon(pixels: 54, badge: true).write(to: assets.appendingPathComponent("menubar-badge.png"))
try appIcon(pixels: 1024).write(to: URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/dev/null"))
