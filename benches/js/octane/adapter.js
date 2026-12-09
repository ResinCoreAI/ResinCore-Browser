// Adapter from the Octane suite of this file to benches/js/driver.js (WP-BN4): `bench()` runs
// every benchmark of the suite a fixed number of times and returns how many runs completed.
// Octane's benchmarks check their own results and throw when one is wrong.
// NavierStokes checks its result at frame 15 of the first setup, so it runs at least 16.
var OCTANE_RUNS = { Richards: 40, DeltaBlue: 40, NavierStokes: 16, Crypto: 4 };
function bench() {
  BenchmarkSuite.ResetRNG();
  var runs = 0;
  for (var s = 0; s < BenchmarkSuite.suites.length; s++) {
    var suite = BenchmarkSuite.suites[s];
    var n = OCTANE_RUNS[suite.name] || 1;
    for (var b = 0; b < suite.benchmarks.length; b++) {
      var bm = suite.benchmarks[b];
      bm.Setup();
      for (var i = 0; i < n; i++) {
        bm.run();
        runs++;
      }
      bm.TearDown();
    }
  }
  return runs;
}
