// A window that takes dropped files and writes down what it was given, for
// the drag test on a Mac (mac-test.sh). It floats above other windows and
// does not come to the front.
//
//   drop-target <file to write to> <x> <y> [nothing]
//
// The place is counted from the top left of the main screen. With "nothing"
// it is a window that takes no drops at all.
//
// Written down, one line each:
//   ready            the window is on the screen
//   over             files are being dragged over the window
//   left             ... and went away again
//   path <path>      a file that was dropped
//   offered <what>   what the one who dragged allows to be done: copy, link, move
import AppKit

let arguments = CommandLine.arguments
guard arguments.count >= 4, let x = Double(arguments[2]), let y = Double(arguments[3]) else {
    FileHandle.standardError.write("drop-target: <file> <x> <y> [nothing]\n".data(using: .utf8)!)
    exit(2)
}
let out = arguments[1]
let takesNothing = arguments.count > 4
let side = 260.0

func note(_ line: String) {
    let data = (line + "\n").data(using: .utf8)!
    if let handle = FileHandle(forWritingAtPath: out) {
        handle.seekToEndOfFile()
        handle.write(data)
        handle.closeFile()
    } else {
        FileManager.default.createFile(atPath: out, contents: data)
    }
}

final class Catcher: NSView {
    override func draw(_ dirty: NSRect) {
        NSColor.systemTeal.setFill()
        bounds.fill()
        ("drop here" as NSString).draw(at: NSPoint(x: 20, y: bounds.midY),
                                       withAttributes: [.font: NSFont.systemFont(ofSize: 24)])
    }
    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        note("over")
        return .copy
    }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { .copy }
    override func draggingExited(_ sender: NSDraggingInfo?) { note("left") }
    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool { true }
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let urls = sender.draggingPasteboard.readObjects(
            forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        for url in urls { note("path " + url.path) }
        let mask = sender.draggingSourceOperationMask
        var offered: [String] = []
        if mask.contains(.copy) { offered.append("copy") }
        if mask.contains(.link) { offered.append("link") }
        if mask.contains(.move) { offered.append("move") }
        if mask.contains(.delete) { offered.append("delete") }
        note("offered " + offered.joined(separator: " "))
        return true
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let high = NSScreen.screens.first?.frame.height ?? 800
let window = NSWindow(
    contentRect: NSRect(x: x, y: high - y - side, width: side, height: side),
    styleMask: [.borderless], backing: .buffered, defer: false)
let catcher = Catcher(frame: NSRect(x: 0, y: 0, width: side, height: side))
if !takesNothing { catcher.registerForDraggedTypes([.fileURL]) }
window.contentView = catcher
window.level = .floating
window.orderFrontRegardless()
note("ready")
app.run()
