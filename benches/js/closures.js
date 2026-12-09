// Closures, captured variables, higher-order functions.
function counter() { var c = 0; return { inc: function (d) { c += d; return c; }, get: function () { return c; } }; }
function compose(f, g) { return function (x) { return f(g(x)); }; }
function bench() {
  var cs = [];
  for (var i = 0; i < 100; i++) cs.push(counter());
  var add1 = function (x) { return x + 1; }, dbl = function (x) { return x * 2; };
  var f = compose(add1, compose(dbl, add1));
  var s = 0;
  for (var j = 0; j < 300000; j++) { s = (s + cs[j % 100].inc(j % 13) + f(j % 17)) % 1000003; }
  return s;
}
