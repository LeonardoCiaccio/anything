// A hand for a Mac that nobody sits at: moves the pointer and presses the
// mouse button, for the drag test (mac-test.sh).
//
//   hand allowed                      exit 0 if this program may do that
//   hand screen                       "<width> <height>" of the main screen
//   hand click X Y                    a click there
//   hand drag X1 Y1 X2 Y2 [HOLD]      press at the first place, go to the
//                                     second, stay HOLD milliseconds (400),
//                                     let go
//
// Places are counted from the top left of the main screen, in points, as
// the window system counts them. Moving the pointer of somebody else's
// screen takes a permission (Accessibility), which the CI machines have.
import AppKit
import CoreGraphics

let arguments = CommandLine.arguments
func number(_ index: Int) -> Double {
    guard index < arguments.count, let value = Double(arguments[index]) else {
        FileHandle.standardError.write("hand: a number is missing\n".data(using: .utf8)!)
        exit(2)
    }
    return value
}
let source = CGEventSource(stateID: .hidSystemState)
func send(_ kind: CGEventType, _ place: CGPoint) {
    guard let event = CGEvent(mouseEventSource: source, mouseType: kind,
                              mouseCursorPosition: place, mouseButton: .left) else {
        FileHandle.standardError.write("hand: no event could be made\n".data(using: .utf8)!)
        exit(1)
    }
    event.post(tap: .cghidEventTap)
}
func pause(_ milliseconds: Double) { usleep(useconds_t(milliseconds * 1000)) }

guard arguments.count >= 2 else {
    FileHandle.standardError.write("hand: to do what?\n".data(using: .utf8)!)
    exit(2)
}
switch arguments[1] {
case "allowed":
    exit(CGPreflightPostEventAccess() ? 0 : 1)
case "screen":
    let bounds = CGDisplayBounds(CGMainDisplayID())
    print("\(Int(bounds.width)) \(Int(bounds.height))")
case "click":
    let place = CGPoint(x: number(2), y: number(3))
    send(.mouseMoved, place)
    pause(200)
    send(.leftMouseDown, place)
    pause(80)
    send(.leftMouseUp, place)
    pause(200)
case "drag":
    let from = CGPoint(x: number(2), y: number(3))
    let to = CGPoint(x: number(4), y: number(5))
    let hold = arguments.count > 6 ? number(6) : 400
    send(.mouseMoved, from)
    pause(300)
    send(.leftMouseDown, from)
    pause(200)
    let steps = 30
    for step in 1...steps {
        let part = Double(step) / Double(steps)
        send(.leftMouseDragged,
             CGPoint(x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part))
        pause(25)
    }
    // Whoever is under the pointer hears of it once more before the end.
    pause(hold / 2)
    send(.leftMouseDragged, CGPoint(x: to.x + 1, y: to.y + 1))
    pause(hold / 2)
    send(.leftMouseUp, CGPoint(x: to.x + 1, y: to.y + 1))
    pause(300)
default:
    FileHandle.standardError.write("hand: unknown request \(arguments[1])\n".data(using: .utf8)!)
    exit(2)
}
