import Foundation
import CoreGraphics
import ImageIO
import Vision

let root = URL(fileURLWithPath: CommandLine.arguments[1])
let raw = URL(fileURLWithPath: CommandLine.arguments[2])
var issues: [String] = []
for (folder, width, height) in [("iphone-1206x2622", 1206, 2622), ("iphone-large-1320x2868", 1320, 2868), ("ipad-2064x2752", 2064, 2752)] {
    let backup = raw.appendingPathComponent(folder)
    try FileManager.default.createDirectory(at: backup, withIntermediateDirectories: true)
    let files = try FileManager.default.contentsOfDirectory(at: root.appendingPathComponent(folder), includingPropertiesForKeys: nil).filter { $0.pathExtension == "png" }.sorted { $0.lastPathComponent < $1.lastPathComponent }
    precondition(files.count == 7, "Expected seven screenshots per size")
    for file in files {
        let original = try Data(contentsOf: file)
        let rawFile = backup.appendingPathComponent(file.lastPathComponent)
        if !FileManager.default.fileExists(atPath: rawFile.path) { try original.write(to: rawFile) }
        let source = CGImageSourceCreateWithData(original as CFData, nil)!
        let cg = CGImageSourceCreateImageAtIndex(source, 0, nil)!
        precondition(cg.width == width && cg.height == height, "Incorrect screenshot dimensions")
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        context.draw(cg, in: CGRect(x: 0, y: 0, width: width, height: height))
        let output = context.makeImage()!
        let destination = CGImageDestinationCreateWithURL(file as CFURL, "public.png" as CFString, 1, nil)!
        CGImageDestinationAddImage(destination, output, nil)
        precondition(CGImageDestinationFinalize(destination))
        let reloaded = CGImageSourceCreateImageAtIndex(CGImageSourceCreateWithURL(file as CFURL, nil)!, 0, nil)!
        precondition(reloaded.alphaInfo == .none || reloaded.alphaInfo == .noneSkipLast || reloaded.alphaInfo == .noneSkipFirst, "PNG must not contain an alpha channel")
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.recognitionLanguages = ["en-US"]
        try VNImageRequestHandler(cgImage: output).perform([request])
        let text = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: " | ")
        precondition(text.count > 20, "Screenshot appears blank")
        precondition(!text.contains("Loading preview") && !text.contains("Preview unavailable"), "Preview is not ready")
        let required: [String: [String]] = [
            "01-files.png": ["Files", "Studio", "Documents"],
            "02-organize-folders.png": ["Studio", "Coast poster", "Creative direction"],
            "03-svg-preview.png": ["THE COAST", "FIELD NOTES"],
            "04-pdf-preview.png": ["Make room", "for good ideas"],
            "05-shared-files.png": ["Shared", "Read & write", "Send", "Receive"],
            "06-share-with-contacts.png": ["Share access", "Alex", "Jamie", "Maya"],
            "07-contacts.png": ["Contacts", "Alex", "Jamie", "Maya"],
        ]
        for phrase in required[file.lastPathComponent]! {
            if !text.localizedCaseInsensitiveContains(phrase) { issues.append("\(folder)/\(file.lastPathComponent): OCR did not find \(phrase)") }
        }
        print(folder, file.lastPathComponent, "\(width)x\(height)", "opaque sRGB", text)
    }
}

if !issues.isEmpty { print(issues.joined(separator: "\n")); exit(1) }
