export default function Card({ name, price, onAdd }) {
  return (
    <li className="card">
      <strong>{name}</strong>
      <span>Rs {price}</span>
      <button type="button" onClick={onAdd}>Jodein</button>
    </li>
  );
}
