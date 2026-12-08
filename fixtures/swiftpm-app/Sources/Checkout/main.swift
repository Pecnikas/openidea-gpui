import Tally

var receipt = Receipt()
for argument in CommandLine.arguments.dropFirst() {
    if let price = Int(argument) {
        receipt.add(price: price)
    }
}
let sum = receipt.sum
print("Total: \(sum)")
