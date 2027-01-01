// Mouse, keyboard, swipe events and text search on the screen, for a throwaway check of the release app.
import AppKit
import Vision

func shot() -> CGImage {
    let path = NSTemporaryDirectory() + "drive-\(getpid()).png"
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "-m", path]
    try! p.run()
    p.waitUntilExit()
    defer { try? FileManager.default.removeItem(atPath: path) }
    guard let image = NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
        print("no screenshot")
        exit(3)
    }
    return image
}

/// The recognised lines and their boxes in screen points, top-left origin.
func texts() -> [(String, CGRect)] {
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = false
    try! VNImageRequestHandler(cgImage: shot()).perform([request])
    let size = CGDisplayBounds(CGMainDisplayID()).size
    return (request.results ?? []).compactMap { o in
        guard let c = o.topCandidates(1).first else { return nil }
        let b = o.boundingBox
        let r = CGRect(x: b.minX * size.width, y: (1 - b.maxY) * size.height, width: b.width * size.width, height: b.height * size.height)
        return (c.string, r)
    }
}

let source = CGEventSource(stateID: .hidSystemState)
func mouse(_ type: CGEventType, _ at: CGPoint, _ button: CGMouseButton) {
    CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: at, mouseButton: button)!.post(tap: .cghidEventTap)
    usleep(60_000)
}
func click(_ at: CGPoint, _ button: Int = 0) {
    mouse(.mouseMoved, at, .left)
    usleep(200_000)
    let (down, up): (CGEventType, CGEventType) =
        button == 0 ? (.leftMouseDown, .leftMouseUp) : button == 1 ? (.rightMouseDown, .rightMouseUp) : (.otherMouseDown, .otherMouseUp)
    mouse(down, at, CGMouseButton(rawValue: UInt32(button))!)
    mouse(up, at, CGMouseButton(rawValue: UInt32(button))!)
}
func gesture(_ direction: Int64, _ phase: Int64) {
    let e = CGEvent(source: nil)!
    e.setIntegerValueField(CGEventField(rawValue: 55)!, value: 29)  // NSEventTypeGesture
    e.setIntegerValueField(CGEventField(rawValue: 110)!, value: 16)  // kIOHIDEventTypeNavigationSwipe
    e.setIntegerValueField(CGEventField(rawValue: 132)!, value: phase)
    e.setIntegerValueField(CGEventField(rawValue: 115)!, value: direction)
    e.post(tap: .cghidEventTap)
    usleep(50_000)
}

var a = Array(CommandLine.arguments.dropFirst())
switch a.removeFirst() {
case "probe":
    print("accessibility:", AXIsProcessTrusted(), "screen capture:", CGPreflightScreenCaptureAccess(), "post events:", CGPreflightPostEventAccess())
    print("display:", CGDisplayBounds(CGMainDisplayID()), "scale:", NSScreen.main?.backingScaleFactor ?? 0)
case "windows":
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
    for w in list where (w[kCGWindowLayer as String] as? Int ?? 0) < 1000 {
        print(w[kCGWindowOwnerName as String] ?? "", w[kCGWindowLayer as String] ?? "", w[kCGWindowBounds as String] ?? "")
    }
case "texts":
    for (t, r) in texts() { print(Int(r.midX), Int(r.midY), t) }
case "click":
    click(CGPoint(x: Double(a[0])!, y: Double(a[1])!), a.count > 2 ? Int(a[2])! : 0)
case "move":
    mouse(.mouseMoved, CGPoint(x: Double(a[0])!, y: Double(a[1])!), .left)
case "clicktext":
    // clicktext <text> [button] [last]: an exact line first, else one that contains it.
    let all = texts()
    let exact = all.filter { $0.0 == a[0] }
    let found = exact.isEmpty ? all.filter { $0.0.contains(a[0]) } : exact
    guard let hit = a.contains("last") ? found.last : found.first else {
        print("not on screen: \(a[0])")
        exit(4)
    }
    print("click", hit)
    click(CGPoint(x: hit.1.midX, y: hit.1.midY), a.count > 1 ? Int(a[1]) ?? 0 : 0)
case "key":
    // key <code> [cmd] [shift] [alt] [ctrl]
    var flags: CGEventFlags = []
    if a.contains("cmd") { flags.insert(.maskCommand) }
    if a.contains("shift") { flags.insert(.maskShift) }
    if a.contains("alt") { flags.insert(.maskAlternate) }
    if a.contains("ctrl") { flags.insert(.maskControl) }
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(a[0])!, keyDown: down)!
        e.flags = flags
        e.post(tap: .cghidEventTap)
        usleep(50_000)
    }
case "type":
    for c in a[0].utf16 {
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)!
            var u = c
            e.keyboardSetUnicodeString(stringLength: 1, unicodeString: &u)
            e.post(tap: .cghidEventTap)
            usleep(20_000)
        }
    }
case "swipe":
    // swipe left|right [ended]: with `ended` the last event carries the direction too.
    let direction: Int64 = a[0] == "left" ? 4 : 8
    gesture(direction, 1)
    gesture(a.contains("ended") ? direction : 0, 4)
case "scroll":
    // scroll <dx> <dy> [momentum] [shift] [back]: a two-finger scroll gesture, as a trackpad sends it: twelve moves,
    // the lift, and twelve events of momentum if asked. `back`: the last nine moves go the other way.
    let (dx, dy) = (Int32(a[0])!, Int32(a[1])!)
    func wheel(_ x: Int32, _ y: Int32, _ phase: Int64, _ momentum: Int64) {
        let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: y, wheel2: x, wheel3: 0)!
        e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
        e.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
        e.setIntegerValueField(.scrollWheelEventMomentumPhase, value: momentum)
        if a.contains("shift") { e.flags = .maskShift }
        e.post(tap: .cghidEventTap)
        usleep(15_000)
    }
    wheel(0, 0, 128, 0)  // the fingers rest: MayBegin
    wheel(dx, dy, 1, 0)
    for i in 0..<11 { wheel(a.contains("back") && i >= 2 ? -dx / 3 : dx, dy, 2, 0) }
    wheel(0, 0, 4, 0)
    if a.contains("momentum") {
        for i in 0..<12 { wheel(dx, dy, 0, i == 0 ? 1 : 2) }
        wheel(0, 0, 0, 3)
    }
case "wheel":
    // wheel <x>: notches of a horizontal mouse wheel.
    for _ in 0..<12 {
        CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 2, wheel1: 0, wheel2: Int32(a[0])!, wheel3: 0)!.post(tap: .cghidEventTap)
        usleep(15_000)
    }
case "setting":
    print("isSwipeTrackingFromScrollEventsEnabled:", NSEvent.isSwipeTrackingFromScrollEventsEnabled)
case "display":
    // The largest mode up to the given width.
    let modes = (CGDisplayCopyAllDisplayModes(CGMainDisplayID(), nil) as! [CGDisplayMode])
    print("modes:", modes.map { "\($0.width)x\($0.height)" })
    guard let best = modes.filter({ $0.width <= Int(a[0])! }).max(by: { $0.width * $0.height < $1.width * $1.height }) else { exit(5) }
    var config: CGDisplayConfigRef?
    CGBeginDisplayConfiguration(&config)
    CGConfigureDisplayWithDisplayMode(config, CGMainDisplayID(), best, nil)
    print("set:", CGCompleteDisplayConfiguration(config, .forSession).rawValue, CGDisplayBounds(CGMainDisplayID()))
default:
    print("unknown command")
    exit(2)
}
