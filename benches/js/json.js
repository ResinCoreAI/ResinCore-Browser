// JSON.stringify and JSON.parse of a nested document.
function bench() {
  var doc = { items: [] };
  for (var i = 0; i < 3000; i++) doc.items.push({ id: i, name: 'item ' + i, tags: ['a', 'b', 'c' + (i % 5)], price: i * 1.25, ok: i % 2 === 0, nested: { x: i, y: [i, i + 1] } });
  var total = 0, len = 0;
  for (var r = 0; r < 5; r++) {
    var text = JSON.stringify(doc);
    len = text.length;
    var back = JSON.parse(text);
    total += back.items[r * 7].nested.y[1] + back.items.length;
  }
  return len + '|' + total;
}
