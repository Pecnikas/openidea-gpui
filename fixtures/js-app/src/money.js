/**
 * Integer cents, to avoid floating point surprises.
 * @param {number} value
 * @returns {number}
 */
function cents(value) {
  if (!Number.isInteger(value)) throw new RangeError(`cents must be an integer, got ${value}`);
  return value;
}

/**
 * @param {number} value amount in cents
 * @param {string} [currency]
 * @returns {string}
 */
function formatMoney(value, currency = 'USD') {
  return new Intl.NumberFormat('en-US', { style: 'currency', currency }).format(value / 100);
}

/**
 * @param {number} a
 * @param {number} b
 * @returns {number}
 */
function addMoney(a, b) {
  return a + b;
}

module.exports = { cents, formatMoney, addMoney };
