// Classes, inheritance, getters, super calls and polymorphic call sites.
class Shape { constructor(n) { this.n = n; } get area() { return 0; } describe() { return this.n; } }
class Rect extends Shape { constructor(w, h) { super('rect'); this.w = w; this.h = h; } get area() { return this.w * this.h; } }
class Circle extends Shape { constructor(r) { super('circle'); this.r = r; } get area() { return 3 * this.r * this.r; } }
class Square extends Rect { constructor(s) { super(s, s); this.n = 'square'; } }
function bench() {
  var shapes = [], total = 0, names = 0;
  for (var i = 0; i < 30000; i++) {
    var k = i % 3;
    shapes.push(k === 0 ? new Rect(i % 5, i % 7) : k === 1 ? new Circle(i % 4) : new Square(i % 6));
  }
  for (var r = 0; r < 5; r++) {
    for (var j = 0; j < shapes.length; j++) { total += shapes[j].area; names += shapes[j].describe().length; }
  }
  return total + '|' + names;
}
