/**
 * @param {{ label: string, amount: string }} props
 */
export function Badge({ label, amount }) {
  return (
    <span className="badge">
      {label}: <strong>{amount}</strong>
    </span>
  );
}

/**
 * @param {{ items: { label: string, amount: string }[] }} props
 */
export function BadgeList({ items }) {
  return (
    <ul>
      {items.map((item) => (
        <li key={item.label}>
          <Badge label={item.label} amount={item.amount} />
        </li>
      ))}
    </ul>
  );
}
