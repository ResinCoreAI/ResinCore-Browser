// Regular expressions: test, exec with groups, replace with a function, global match.
function bench() {
  var lines = [];
  for (var i = 0; i < 5000; i++) lines.push('user' + i + '@host' + (i % 17) + '.example.com visited /page/' + (i * 3) + '?q=' + (i % 9));
  var text = lines.join('\n');
  var email = /([a-z]+\d+)@([a-z]+\d+)\.example\.com/;
  var n = 0, hosts = 0;
  for (var j = 0; j < lines.length; j++) { var m = email.exec(lines[j]); if (m) { n += m[1].length; if (m[2] === 'host3') hosts++; } }
  var nums = text.match(/\d+/g).length;
  var replaced = text.replace(/q=(\d)/g, function (_, d) { return 'q=' + (d * 2); }).length;
  return n + '|' + hosts + '|' + nums + '|' + replaced;
}
