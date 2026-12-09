import { addCents, type Cents, formatCents } from "@monorepo/a";

export interface Line {
  name: string;
  price: Cents;
}

/** The total of the lines, formatted. */
export function total(lines: Line[]): string {
  let sum: Cents = 0;
  for (const line of lines) {
    sum = addCents(sum, line.price);
  }
  return formatCents(sum);
}

// TODO: discounts per line.

console.log(total([{ name: "tea", price: 250 }, { name: "cake", price: 399 }]));
