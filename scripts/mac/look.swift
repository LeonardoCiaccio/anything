// What a person at a Mac would see, for the tests of the window: which
// windows a program has on screen, and which program is in front.
//
//   look list <program>            every window of the program, one per line
//   look count <program>           how many of them can be seen
//   look shown <program>           exit 0 if it has a window that can be seen
//   look wait-shown <program> <s>  wait until it has; exit 1 if not after <s> seconds
//   look wait-hidden <program> <s> wait until it has none
//   look watch <program> <s>       exit 1 if it has one at any time in <s> seconds
//   look menu-bar <program>        exit 0 if it has an icon in the menu bar
//   look front                     the program in front: bundle id, name, process
//   look quit <process id>         ask a program to quit, the way the Dock does
//
// <program> is the name of the process as the window system has it
// ("anything"), in any letter case.
import AppKit
import CoreGraphics

struct Window {
    let layer: Int
    let onScreen: Bool
    let alpha: Double
    let width: Int
    let height: Int
    let x: Int
    let y: Int
    let title: String

    /// A window as people know them: on the level of ordinary windows,
    /// on screen, not see-through, and larger than a button.
    var seen: Bool { layer == 0 && onScreen && alpha > 0.01 && width >= 200 && height >= 100 }
    /// Icons in the menu bar are windows on a level of their own.
    var inMenuBar: Bool { layer == 25 && onScreen }
    var text: String {
        "layer=\(layer) onscreen=\(onScreen) alpha=\(alpha) \(width)x\(height)+\(x)+\(y) \"\(title)\""
    }
}

func windows(of program: String) -> [Window] {
    let all = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
    return all.compactMap { info in
        guard let owner = info[kCGWindowOwnerName as String] as? String,
              owner.lowercased() == program.lowercased() else { return nil }
        let bounds = info[kCGWindowBounds as String] as? [String: Any] ?? [:]
        func number(_ key: String) -> Int { Int((bounds[key] as? NSNumber)?.doubleValue ?? 0) }
        return Window(
            layer: (info[kCGWindowLayer as String] as? NSNumber)?.intValue ?? -1,
            onScreen: (info[kCGWindowIsOnscreen as String] as? NSNumber)?.boolValue ?? false,
            alpha: (info[kCGWindowAlpha as String] as? NSNumber)?.doubleValue ?? -1,
            width: number("Width"), height: number("Height"), x: number("X"), y: number("Y"),
            title: info[kCGWindowName as String] as? String ?? "")
    }
}

func wait(_ seconds: Double, until done: () -> Bool) -> Bool {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        if done() { return true }
        usleep(20_000)
    }
    return done()
}

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
    FileHandle.standardError.write("look: what to look at?\n".data(using: .utf8)!)
    exit(2)
}
let program = arguments.count > 2 ? arguments[2] : ""
let seconds = arguments.count > 3 ? Double(arguments[3]) ?? 5 : 5

switch arguments[1] {
case "list":
    for window in windows(of: program) { print(window.text) }
case "count":
    print(windows(of: program).filter { $0.seen }.count)
case "shown":
    exit(windows(of: program).contains { $0.seen } ? 0 : 1)
case "wait-shown":
    exit(wait(seconds) { windows(of: program).contains { $0.seen } } ? 0 : 1)
case "wait-hidden":
    exit(wait(seconds) { !windows(of: program).contains { $0.seen } } ? 0 : 1)
case "watch":
    let end = Date().addingTimeInterval(seconds)
    var looks = 0
    while Date() < end {
        looks += 1
        if let window = windows(of: program).first(where: { $0.seen }) {
            print("seen after \(looks) looks: \(window.text)")
            exit(1)
        }
        usleep(4_000)
    }
    print("not seen in \(looks) looks")
case "menu-bar":
    exit(windows(of: program).contains { $0.inMenuBar } ? 0 : 1)
case "front":
    if let app = NSWorkspace.shared.frontmostApplication {
        print("\(app.bundleIdentifier ?? "-") \(app.localizedName ?? "-") \(app.processIdentifier)")
    } else {
        print("- - 0")
    }
case "quit":
    let asked = NSRunningApplication(processIdentifier: pid_t(program) ?? 0)?.terminate()
    exit(asked == true ? 0 : 1)
default:
    FileHandle.standardError.write("look: unknown request \(arguments[1])\n".data(using: .utf8)!)
    exit(2)
}
