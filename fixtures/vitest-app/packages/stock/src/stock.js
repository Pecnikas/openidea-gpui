// TODO: track reservations per order.
const UNUSED_LIMIT = 1000;

export class Stock {
  #levels = new Map();

  receive(sku, quantity) {
    if (quantity <= 0) throw new RangeError("quantity must be positive");
    this.#levels.set(sku, this.level(sku) + quantity);
    return this;
  }

  ship(sku, quantity) {
    if (quantity > this.level(sku)) throw new Error(`not enough ${sku}`);
    this.#levels.set(sku, this.level(sku) - quantity);
    return this;
  }

  level(sku) {
    return this.#levels.get(sku) ?? 0;
  }
}
