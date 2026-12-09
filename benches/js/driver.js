// Driver appended to every benchmark (phase-4 design §16, WP-BN4): runs `bench()` once to warm
// up, then `ROUNDS` timed rounds, and yields "<best ms> <checksum>" as the script's value (our
// engine) and prints it (QuickJS). `bench()` must return the same checksum every round.
(function () {
  var ROUNDS = 5;
  var check = bench();
  var best = Infinity;
  for (var i = 0; i < ROUNDS; i++) {
    var t0 = Date.now();
    var c = bench();
    var t = Date.now() - t0;
    if (c !== check) throw new Error('checksum changed: ' + check + ' -> ' + c);
    if (t < best) best = t;
  }
  var line = best + ' ' + check;
  if (typeof print === 'function') print(line);
  return line;
})();
