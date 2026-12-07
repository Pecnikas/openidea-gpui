const { addMoney } = require('./money');

/** @typedef {{ label: string, amount: number }} Entry */

class Ledger {
  /** @type {Entry[]} */
  #entries = [];

  /**
   * @param {string} label
   * @param {number} amount in cents
   */
  record(label, amount) {
    this.#entries.push({ label, amount });
    return this;
  }

  get count() {
    return this.#entries.length;
  }

  balance() {
    return this.#entries.reduce((sum, e) => addMoney(sum, e.amount), 0);
  }

  // TODO: group entries by label
  entries() {
    return [...this.#entries];
  }
}

module.exports = { Ledger };
