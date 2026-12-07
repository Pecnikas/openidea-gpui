const { Ledger } = require('./ledger');
const { cents, formatMoney } = require('./money');

const ledger = new Ledger();
ledger.record('coffee', cents(450)).record('book', cents(1999));
const balance = ledger.balance();
console.log(`Balance: ${formatMoney(balance)} in ${ledger.count} entries`);

// Intentional warning: never used.
function unusedHelper() {
  return 0;
}
