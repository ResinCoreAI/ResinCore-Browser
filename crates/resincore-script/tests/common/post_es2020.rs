//! Shared by the test262 runners: the features that are out of scope.

/// Features newer than ES2020 (test262 `features.txt`) that the engine does not take on yet.
/// A test using any is out of scope. The ES2021–ES2023 features that production bundles
/// ship (class fields and private names, static blocks, logical assignment, numeric
/// separators, hashbang, `Object.hasOwn`, `.at()`, `findLast`, `Promise.any`, error `cause`,
/// `replaceAll`, `WeakRef`) are in scope since WP-B4 (phase-4 design §21 item 3), and
/// `TypedArray.prototype.at` since WP-B3.
pub const POST_ES2020_FEATURES: &[&str] = &[
    // ES2022
    "top-level-await",
    "regexp-match-indices",
    "arbitrary-module-namespace-names",
    // ES2023
    "change-array-by-copy",
    "symbols-as-weakmap-keys",
    // ES2024
    "regexp-v-flag",
    "arraybuffer-transfer",
    "resizable-arraybuffer",
    "array-grouping",
    "promise-with-resolvers",
    "String.prototype.isWellFormed",
    "String.prototype.toWellFormed",
    "Atomics.waitAsync",
    // ES2025
    "import-attributes",
    "json-modules",
    "regexp-modifiers",
    "regexp-duplicate-named-groups",
    "set-methods",
    "iterator-helpers",
    "Float16Array",
    "promise-try",
    "RegExp.escape",
    // ES2026 and later, proposals
    "explicit-resource-management",
    "Math.sumPrecise",
    "Error.isError",
    "upsert",
    "uint8array-base64",
    "Array.fromAsync",
    "json-parse-with-source",
    "iterator-sequencing",
    "iterator-chunking",
    "iterator-includes",
    "joint-iteration",
    "Atomics.pause",
    "decorators",
    "source-phase-imports",
    "source-phase-imports-module-source",
    "import-defer",
    "export-defer",
    "import-text",
    "import-bytes",
    "immutable-arraybuffer",
    "nonextensible-applies-to-private",
    "await-dictionary",
    "error-stack-accessor",
    "Iterator.prototype.join",
    "ShadowRealm",
    "Temporal",
    "legacy-regexp",
    "canonical-tz",
];
