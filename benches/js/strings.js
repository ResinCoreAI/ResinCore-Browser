// String building, slicing, searching, case mapping, split/join, charCodeAt.
function bench() {
  var parts = [];
  for (var i = 0; i < 20000; i++) parts.push('item-' + i + ':' + (i * 7 % 13));
  var s = parts.join(',');
  var count = 0, h = 0;
  var pieces = s.split(',');
  for (var j = 0; j < pieces.length; j++) {
    var p = pieces[j];
    if (p.indexOf('-1') >= 0) count++;
    var u = p.toUpperCase();
    h = (h * 31 + u.charCodeAt(u.length - 1)) % 1000003;
  }
  var t = '';
  for (var k = 0; k < 20000; k++) t += String.fromCharCode(97 + k % 26);
  return count + '|' + h + '|' + t.length + '|' + s.slice(1000, 1010) + '|' + t.lastIndexOf('abc');
}
