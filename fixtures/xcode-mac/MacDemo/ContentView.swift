import SwiftUI

struct ContentView: View {
    @State private var count = 0

    var body: some View {
        VStack(spacing: 12) {
            Text("Clicked \(count) times")
            Button("Click") {
                count += 1
                print("clicked \(count)")
            }
        }
        .padding(40)
    }
}
