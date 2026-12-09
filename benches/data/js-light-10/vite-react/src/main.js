import { StrictMode, useEffect, useState, createElement as h } from 'react';
import { createRoot } from 'react-dom/client';

function Counter() {
  const [count, setCount] = useState(0);
  useEffect(() => {
    document.title = 'Count ' + count;
  }, [count]);
  return h(
    'button',
    { id: 'counter', onClick: () => setCount((c) => c + 1) },
    'count is ' + count
  );
}

function App() {
  const [items] = useState(['alpha', 'beta', 'gamma']);
  return h(
    'main',
    { className: 'app' },
    h('h1', null, 'Vite + React'),
    h(Counter),
    h('ul', null, items.map((t) => h('li', { key: t }, t)))
  );
}

createRoot(document.getElementById('root')).render(h(StrictMode, null, h(App)));
