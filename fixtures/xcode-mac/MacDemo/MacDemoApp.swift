import SwiftUI

@main
struct MacDemoApp: App {
    init() {
        let arguments = CommandLine.arguments.dropFirst().joined(separator: "|")
        let greeting = ProcessInfo.processInfo.environment["GREETING"] ?? "none"
        print("arguments: \(arguments)")
        print("GREETING: \(greeting)")
        print("folder: \(FileManager.default.currentDirectoryPath)")
        print(Greeter().greet("Mac"))
        print("checksum: \(checksum("Mac"))")
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}
