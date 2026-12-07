const { Ledger } = require('../src/ledger');
const { cents, formatMoney } = require('../src/money');

describe('Ledger', () => {
  it('sums the entries', () => {
    const ledger = new Ledger().record('a', cents(100)).record('b', cents(250));
    expect(ledger.balance()).toBe(350);
  });

  it('counts the entries', () => {
    expect(new Ledger().record('a', 1).count).toBe(1);
  });

  describe('formatting', () => {
    test('formats dollars', () => {
      expect(formatMoney(cents(1999))).toBe('$19.99');
    });

    // FIXME: opt-in failure for the test tree (OPENIDEA_FAIL=1).
    test('fails on request', () => {
      expect(process.env.OPENIDEA_FAIL ? 1 : 2).toBe(2);
    });
  });
});
