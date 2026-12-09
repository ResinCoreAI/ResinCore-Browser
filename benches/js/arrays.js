// Array building, sort with a comparator, map/filter/reduce, indexOf.
function bench() {
  var seed = 7, a = [];
  for (var i = 0; i < 50000; i++) { seed = (seed * 1103515245 + 12345) % 2147483648; a.push(seed % 100000); }
  var b = a.slice().sort(function (x, y) { return x - y; });
  var c = a.map(function (x) { return x * 3; }).filter(function (x) { return x % 2 === 0; });
  var sum = c.reduce(function (p, x) { return (p + x) % 1000003; }, 0);
  return b[0] + '|' + b[b.length - 1] + '|' + c.length + '|' + sum + '|' + a.indexOf(b[100]);
}
