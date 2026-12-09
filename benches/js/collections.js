// Map and Set with string and number keys.
function bench() {
  var m = new Map(), s = new Set(), hits = 0;
  for (var i = 0; i < 100000; i++) { m.set('k' + (i % 5000), i); s.add(i % 7919); }
  for (var j = 0; j < 100000; j++) { if (m.has('k' + (j % 6000))) hits++; if (s.has(j % 9000)) hits++; }
  var sum = 0;
  m.forEach(function (v) { sum = (sum + v) % 1000003; });
  return m.size + '|' + s.size + '|' + hits + '|' + sum;
}
