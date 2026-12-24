import React, { useState } from 'react';
import type { ReactNode } from 'react';
import { Item } from './types';
import Card from './Card.jsx';
import logo from './logo.svg';

const items: Item[] = [
  { id: 1, name: 'Chai', price: 20 },
  { id: 2, name: 'Samosa', price: 15 },
  { id: 3, name: 'Jalebi', price: 40 },
];

function Section({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <section className="section">
      <h2>{title}</h2>
      {children}
    </section>
  );
}

export default function App(): React.JSX.Element {
  const [count, setCount] = useState<number>(0);
  const total = items.reduce((sum, i) => sum + i!.price, 0) as number;
  return (
    <main>
      <header className="top">
        <img src={logo} alt="Dukaan" width="40" />
        <h1>Namoona Dukaan</h1>
      </header>
      {/* The first thing a visitor reads. */}
      <p className="lead" style={{ color: '#444' }}>
        Garam chai &amp; taaza naashta
      </p>
      <Section title="Menu">
        <ul>
          {items.map((item) => (
            <Card key={item.id} {...item} onAdd={() => setCount((c) => c + 1)} />
          ))}
        </ul>
      </Section>
      <p>Total of one each: Rs {total}</p>
      <button type="button" className="buy" disabled={count === 0}>
        Order karein
      </button>
      <output>{count}</output>
    </main>
  );
}
