/// A list of prices with a running total.
public struct Receipt {
    public private(set) var prices: [Int] = []

    public init() {}

    /// Adds a price in cents.
    public mutating func add(price: Int) {
        prices.append(price)
    }

    public var sum: Int { total(prices) }
}
