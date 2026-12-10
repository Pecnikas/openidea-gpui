/** An amount of money in cents. */
export type Cents = number;

/** Adds two amounts. */
export function addCents(a: Cents, b: Cents): Cents {
  return a + b;
}

/** `1234` → `"12.34"`. */
export function formatCents(value: Cents): string {
  return (value / 100).toFixed(2);
}
