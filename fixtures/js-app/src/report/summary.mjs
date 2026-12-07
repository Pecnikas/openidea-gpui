import { Ledger } from '../ledger.js';
import money from '../money.js';

const ledger = new Ledger().record('rent', money.cents(120000));
console.log(`Report: ${money.formatMoney(ledger.balance())}`);
