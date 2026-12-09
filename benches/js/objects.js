// Object literals, property reads and writes, methods on a prototype (shapes and caches).
function Vec(x, y) { this.x = x; this.y = y; }
Vec.prototype.add = function (o) { return new Vec(this.x + o.x, this.y + o.y); };
Vec.prototype.dot = function (o) { return this.x * o.x + this.y * o.y; };
Vec.prototype.scale = function (k) { this.x *= k; this.y *= k; return this; };
function bench() {
  var acc = new Vec(0, 0), s = 0;
  for (var i = 0; i < 200000; i++) {
    var v = new Vec(i % 7, i % 11);
    acc = acc.add(v);
    s = (s + v.dot(acc)) % 1000003;
    if (i % 1000 === 0) acc.scale(0.5);
  }
  return s + '|' + Math.round(acc.x) + '|' + Math.round(acc.y);
}
